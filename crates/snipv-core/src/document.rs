use crate::annotations::{Annotation, RectF};
use crate::pixel_ops::{RectI, RgbaBuffer, crop_rgba};

/// Full undoable document snapshot (supports restoring pre-crop base pixels + annotations).
#[derive(Debug, Clone, PartialEq)]
pub struct DocSnapshot {
    pub base: RgbaBuffer,
    pub annotations: Vec<Annotation>,
    pub next_step: u32,
}

/// Active screenshot document in SnipV's editor.
#[derive(Debug, Clone)]
pub struct SnipDocument {
    pub base: RgbaBuffer,
    pub annotations: Vec<Annotation>,
    pub selected: Option<usize>,
    pub next_step: u32,
    undo_stack: Vec<DocSnapshot>,
    redo_stack: Vec<DocSnapshot>,
}

const MAX_UNDO_HISTORY: usize = 64;

impl SnipDocument {
    pub fn new(base: RgbaBuffer) -> Self {
        Self {
            base,
            annotations: Vec::new(),
            selected: None,
            next_step: 1,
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

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn snapshot(&self) -> DocSnapshot {
        DocSnapshot {
            base: self.base.clone(),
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
        self.annotations = snap.annotations;
        self.next_step = snap.next_step;
        self.selected = None;
    }

    pub fn push_annotation(&mut self, ann: Annotation) {
        self.push_undo();
        if let Annotation::StepNumber { number, .. } = &ann {
            self.next_step = (*number + 1).max(self.next_step);
        }
        self.annotations.push(ann);
        self.selected = Some(self.annotations.len() - 1);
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
        true
    }

    pub fn erase_all_ink(&mut self) -> bool {
        if !self.annotations.iter().any(|a| a.is_ink()) {
            return false;
        }
        self.push_undo();
        self.annotations.retain(|a| !a.is_ink());
        self.selected = None;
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
        true
    }

    /// Begins a move operation by pushing an undo snapshot once, then caller translates.
    pub fn begin_move_selected(&mut self) -> bool {
        if self.selected.is_some_and(|i| i < self.annotations.len()) {
            self.push_undo();
            true
        } else {
            false
        }
    }

    pub fn translate_selected(&mut self, dx: f64, dy: f64) {
        if let Some(idx) = self.selected {
            if let Some(ann) = self.annotations.get_mut(idx) {
                ann.translate(dx, dy);
            }
        }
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
        self.base = crop_rgba(&self.base, r);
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
