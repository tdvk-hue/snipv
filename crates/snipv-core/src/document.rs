use crate::annotations::{Annotation, Color, RectF};
use crate::pixel_ops::{RectI, RgbaBuffer, crop_rgba};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_BASE_REV: AtomicU64 = AtomicU64::new(1);

fn next_base_rev() -> u64 {
    NEXT_BASE_REV.fetch_add(1, Ordering::Relaxed)
}

/// Full undoable document snapshot (supports restoring pre-crop base pixels + annotations).
#[derive(Debug, Clone, PartialEq)]
pub struct DocSnapshot {
    /// Shared with the live document and other snapshots, so an undo step for a pen
    /// stroke costs a few bytes instead of a full copy of the screenshot.
    pub base: Arc<RgbaBuffer>,
    pub base_rev: u64,
    pub annotations: Vec<Annotation>,
    pub next_step: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchUndo {
    Inactive,
    Pending,
    Recorded,
}

/// Active screenshot document in SnipV's editor.
#[derive(Debug, Clone)]
pub struct SnipDocument {
    pub base: Arc<RgbaBuffer>,
    pub annotations: Vec<Annotation>,
    pub selected: Option<usize>,
    pub next_step: u32,
    /// Changes every time the base pixels are replaced (new snip, crop, undo/redo),
    /// so the UI can cache expensive per-image work between redraws.
    base_rev: u64,
    /// Incremented whenever `annotations` changes, so UI layers cache rendered ink cleanly.
    annotations_rev: u64,
    /// Multi-event move/reshape batch undo state.
    move_batch: BatchUndo,
    /// Continuous eraser drag batch undo state.
    erase_batch: BatchUndo,
    undo_stack: Vec<DocSnapshot>,
    redo_stack: Vec<DocSnapshot>,
}

const MAX_UNDO_HISTORY: usize = 64;

impl SnipDocument {
    pub fn new(base: RgbaBuffer) -> Self {
        Self {
            base: Arc::new(base),
            annotations: Vec::new(),
            selected: None,
            next_step: 1,
            base_rev: next_base_rev(),
            annotations_rev: 1,
            move_batch: BatchUndo::Inactive,
            erase_batch: BatchUndo::Inactive,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn width(&self) -> u32 {
        self.base.width
    }

    pub fn height(&self) -> u32 {
        self.base.height
    }

    pub fn base_rev(&self) -> u64 {
        self.base_rev
    }

    pub fn annotations_rev(&self) -> u64 {
        self.annotations_rev
    }

    fn bump_annotations_rev(&mut self) {
        self.annotations_rev = self.annotations_rev.wrapping_add(1);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn snapshot(&self) -> DocSnapshot {
        DocSnapshot {
            base: Arc::clone(&self.base),
            base_rev: self.base_rev,
            annotations: self.annotations.clone(),
            next_step: self.next_step,
        }
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.snapshot());
        self.redo_stack.clear();
    }

    fn restore(&mut self, snap: DocSnapshot) {
        self.base = snap.base;
        self.base_rev = snap.base_rev;
        self.move_batch = BatchUndo::Inactive;
        self.erase_batch = BatchUndo::Inactive;
        self.annotations = snap.annotations;
        self.next_step = snap.next_step;
        self.selected = None;
        self.bump_annotations_rev();
    }

    pub fn push_annotation(&mut self, ann: Annotation) {
        self.push_undo();
        if let Annotation::StepNumber { number, .. } = &ann {
            self.next_step = number.saturating_add(1).max(self.next_step);
        }
        self.annotations.push(ann);
        self.selected = Some(self.annotations.len() - 1);
        self.bump_annotations_rev();
    }

    pub fn push_annotations_batch(&mut self, items: Vec<Annotation>) -> bool {
        if items.is_empty() {
            return false;
        }
        self.push_undo();
        for ann in items {
            if let Annotation::StepNumber { number, .. } = &ann {
                self.next_step = number.saturating_add(1).max(self.next_step);
            }
            self.annotations.push(ann);
        }
        self.selected = None;
        self.bump_annotations_rev();
        true
    }

    /// Windows Ink stroke eraser: removes the topmost annotation intersecting `pt`.
    pub fn erase_at(&mut self, pt: (f64, f64), tolerance: f64) -> bool {
        let Some(idx) = self
            .annotations
            .iter()
            .rposition(|a| a.hit_test(pt, tolerance))
        else {
            return false;
        };
        self.push_undo();
        self.annotations.remove(idx);
        self.selected = None;
        self.bump_annotations_rev();
        true
    }

    pub fn begin_erase_drag(&mut self) {
        self.erase_batch = BatchUndo::Pending;
    }

    /// Erases during a continuous drag, grouping all removed items into ONE undo step.
    /// If called without `begin_erase_drag`, still records an undo snapshot cleanly.
    pub fn erase_at_in_drag(&mut self, pt: (f64, f64), tolerance: f64) -> bool {
        let Some(idx) = self
            .annotations
            .iter()
            .rposition(|a| a.hit_test(pt, tolerance))
        else {
            return false;
        };
        match self.erase_batch {
            BatchUndo::Pending => {
                self.erase_batch = BatchUndo::Recorded;
                self.push_undo();
            }
            BatchUndo::Inactive => {
                self.push_undo();
            }
            BatchUndo::Recorded => {}
        }
        self.annotations.remove(idx);
        self.selected = None;
        self.bump_annotations_rev();
        true
    }

    pub fn end_erase_drag(&mut self) {
        self.erase_batch = BatchUndo::Inactive;
    }

    pub fn erase_all_ink(&mut self) -> bool {
        if !self.annotations.iter().any(|a| a.is_ink()) {
            return false;
        }
        self.push_undo();
        self.annotations.retain(|a| !a.is_ink());
        self.selected = None;
        self.bump_annotations_rev();
        true
    }

    pub fn select_at(&mut self, pt: (f64, f64), tolerance: f64) -> Option<usize> {
        self.selected = self
            .annotations
            .iter()
            .rposition(|a| a.hit_test(pt, tolerance));
        self.selected
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(idx) = self.selected else {
            return false;
        };
        if idx >= self.annotations.len() {
            self.selected = None;
            return false;
        }
        self.push_undo();
        self.annotations.remove(idx);
        self.selected = None;
        self.bump_annotations_rev();
        true
    }

    /// Begins a move of the selected item. The undo step is only recorded once the item
    /// really moves, so simply clicking something never adds an empty step to Ctrl+Z.
    pub fn begin_move_selected(&mut self) -> bool {
        let valid = self.selected.is_some_and(|i| i < self.annotations.len());
        self.move_batch = if valid {
            BatchUndo::Pending
        } else {
            BatchUndo::Inactive
        };
        valid
    }

    pub fn end_move_selected(&mut self) {
        self.move_batch = BatchUndo::Inactive;
    }

    /// Returns `true` if the selected item moved.
    pub fn translate_selected(&mut self, dx: f64, dy: f64) -> bool {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return false;
        }
        let Some(idx) = self.selected.filter(|i| *i < self.annotations.len()) else {
            return false;
        };
        match self.move_batch {
            BatchUndo::Pending => {
                self.move_batch = BatchUndo::Recorded;
                self.push_undo();
            }
            BatchUndo::Inactive => self.push_undo(),
            BatchUndo::Recorded => {}
        }
        self.annotations[idx].translate(dx, dy);
        self.bump_annotations_rev();
        true
    }

    /// Adjusts the selected shape by one of its handles. Like moving, the whole drag is a
    /// single undo step, recorded only once something really changes.
    pub fn reshape_selected(&mut self, handle: usize, anchor: (f64, f64), to: (f64, f64)) -> bool {
        let Some(idx) = self.selected.filter(|i| *i < self.annotations.len()) else {
            return false;
        };
        let mut next = self.annotations[idx].clone();
        if !next.reshape(handle, anchor, to) || next == self.annotations[idx] {
            return false;
        }
        match self.move_batch {
            BatchUndo::Pending => {
                self.move_batch = BatchUndo::Recorded;
                self.push_undo();
            }
            BatchUndo::Inactive => self.push_undo(),
            BatchUndo::Recorded => {}
        }
        self.annotations[idx] = next;
        self.bump_annotations_rev();
        true
    }

    /// Resizes and repositions a selected text layer as one undo step via `begin_move_selected`.
    pub fn resize_selected_text(&mut self, new_pos: (f64, f64), new_font_size: f64) -> bool {
        if !new_pos.0.is_finite()
            || !new_pos.1.is_finite()
            || !new_font_size.is_finite()
            || new_font_size <= 0.0
        {
            return false;
        }
        let Some(idx) = self.selected.filter(|i| *i < self.annotations.len()) else {
            return false;
        };
        let Annotation::Text {
            pos,
            font_size,
            ..
        } = &self.annotations[idx]
        else {
            return false;
        };
        if (pos.0 - new_pos.0).abs() < 1e-6 && (pos.1 - new_pos.1).abs() < 1e-6 && (*font_size - new_font_size).abs() < 1e-6 {
            return false;
        }
        match self.move_batch {
            BatchUndo::Pending => {
                self.move_batch = BatchUndo::Recorded;
                self.push_undo();
            }
            BatchUndo::Inactive => self.push_undo(),
            BatchUndo::Recorded => {}
        }
        if let Some(Annotation::Text { pos, font_size, .. }) = self.annotations.get_mut(idx) {
            *pos = new_pos;
            *font_size = new_font_size;
        }
        self.bump_annotations_rev();
        true
    }

    /// Updates colour, thickness, and/or fill on the currently selected annotation as one undo step.
    pub fn update_selected_style(
        &mut self,
        new_color: Option<Color>,
        new_width: Option<f64>,
        new_fill: Option<Option<Color>>,
    ) -> bool {
        if let Some(w) = new_width {
            if !w.is_finite() || w <= 0.0 {
                return false;
            }
        }
        let Some(idx) = self.selected.filter(|i| *i < self.annotations.len()) else {
            return false;
        };
        let mut next = self.annotations[idx].clone();
        match &mut next {
            Annotation::Pen { color, width, .. }
            | Annotation::Line { color, width, .. }
            | Annotation::Arrow { color, width, .. } => {
                if let Some(c) = new_color {
                    *color = c;
                }
                if let Some(w) = new_width {
                    *width = w;
                }
            }
            Annotation::Highlighter { color, width, .. } => {
                if let Some(c) = new_color {
                    *color = c;
                }
                if let Some(w) = new_width {
                    *width = w;
                }
            }
            Annotation::Rectangle {
                color, width, fill, ..
            }
            | Annotation::Ellipse {
                color, width, fill, ..
            } => {
                if let Some(c) = new_color {
                    *color = c;
                }
                if let Some(w) = new_width {
                    *width = w;
                }
                if let Some(f) = new_fill {
                    *fill = f;
                }
            }
            Annotation::Text { color, .. } | Annotation::StepNumber { color, .. } => {
                if let Some(c) = new_color {
                    *color = c;
                }
            }
            Annotation::Blur { .. } | Annotation::Pixelate { .. } => {}
        }
        if next == self.annotations[idx] {
            return false;
        }
        self.push_undo();
        self.annotations[idx] = next;
        self.bump_annotations_rev();
        true
    }

    /// Updates an existing text label's content in one undo step (deletes if empty).
    pub fn update_text(&mut self, idx: usize, new_text: String) -> bool {
        let Some(Annotation::Text { color, font_size, pill_bg, .. }) = self.annotations.get(idx) else {
            return false;
        };
        let (c, f, p) = (*color, *font_size, *pill_bg);
        self.update_text_with_style(idx, new_text, c, f, p)
    }

    /// Updates an existing text label's text and style in one undo step (deletes if empty).
    pub fn update_text_with_style(
        &mut self,
        idx: usize,
        new_text: String,
        new_color: Color,
        new_font_size: f64,
        new_pill_bg: bool,
    ) -> bool {
        let Some(Annotation::Text { pos, .. }) = self.annotations.get(idx) else {
            return false;
        };
        let pos = *pos;
        self.update_text_full(idx, pos, new_text, new_color, new_font_size, new_pill_bg)
    }

    /// Updates an existing text label's position, text and style in one undo step (deletes if empty).
    pub fn update_text_full(
        &mut self,
        idx: usize,
        new_pos: (f64, f64),
        new_text: String,
        new_color: Color,
        new_font_size: f64,
        new_pill_bg: bool,
    ) -> bool {
        let Some(Annotation::Text {
            pos,
            text,
            color,
            font_size,
            pill_bg,
        }) = self.annotations.get(idx)
        else {
            return false;
        };
        if new_text.trim().is_empty() {
            self.push_undo();
            self.annotations.remove(idx);
            self.selected = match self.selected {
                Some(s) if s == idx => None,
                Some(s) if s > idx => Some(s - 1),
                other => other,
            };
            self.bump_annotations_rev();
            return true;
        }
        if !new_pos.0.is_finite()
            || !new_pos.1.is_finite()
            || !new_font_size.is_finite()
            || new_font_size <= 0.0
        {
            return false;
        }
        if (pos.0 - new_pos.0).abs() < 1e-6
            && (pos.1 - new_pos.1).abs() < 1e-6
            && *text == new_text
            && *color == new_color
            && (*font_size - new_font_size).abs() < 1e-6
            && *pill_bg == new_pill_bg
        {
            return false;
        }
        self.push_undo();
        if let Some(Annotation::Text {
            pos,
            text,
            color,
            font_size,
            pill_bg,
        }) = self.annotations.get_mut(idx)
        {
            *pos = new_pos;
            *text = new_text;
            *color = new_color;
            *font_size = new_font_size;
            *pill_bg = new_pill_bg;
        }
        self.selected = Some(idx);
        self.bump_annotations_rev();
        true
    }

    /// Byte-for-byte Windows 11 Snipping Tool crop behavior:
    /// Crops the active photo to `crop`, shifts all annotations into the cropped photo's
    /// coordinate frame, drops annotations completely outside the crop, and saves the
    /// full uncropped state on `undo_stack` so Undo restores everything cleanly.
    pub fn apply_crop(&mut self, crop: RectI) -> bool {
        let r = crop.clamp_to(self.base.width, self.base.height);
        if r.w < 2 || r.h < 2 {
            return false;
        }
        if r.x == 0
            && r.y == 0
            && r.w == self.base.width as i32
            && r.h == self.base.height as i32
        {
            return false;
        }
        self.push_undo();
        self.base = Arc::new(crop_rgba(&self.base, r));
        self.base_rev = next_base_rev();
        let crop_f = RectF {
            x: r.x as f64,
            y: r.y as f64,
            w: r.w as f64,
            h: r.h as f64,
        };
        let mut kept = Vec::with_capacity(self.annotations.len());
        for mut ann in self.annotations.drain(..) {
            if ann.intersects_rect(crop_f) {
                ann.offset_for_crop(crop_f.x, crop_f.y);
                kept.push(ann);
            }
        }
        self.annotations = kept;
        self.selected = None;
        self.bump_annotations_rev();
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(self.snapshot());
        self.restore(prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(self.snapshot());
        self.restore(next);
        true
    }
}
