use crate::annotations::{Annotation, Color, RectF, ToolKind};
use crate::document::SnipDocument;
use crate::geometry::{
    CropHandle, apply_crop_drag, constrain_shift_line, constrain_shift_rect,
    hit_test_crop_handle,
};
use crate::pixel_ops::{RectI, format_hex, sample_pixel};
use crate::settings::DEFAULT_ARROW_WIDTH;

#[derive(Debug, Clone, PartialEq)]
pub enum DragState {
    None,
    Drawing,
    Moving { last_pt: (f64, f64) },
    Reshaping { handle: usize, anchor: (f64, f64) },
    Erasing,
    Cropping { handle: CropHandle, start_rect: RectI },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PointerEventResult {
    pub needs_redraw: bool,
    pub modified: bool,
    pub crop_changed: Option<RectI>,
    pub picked_color: Option<String>,
    pub open_text_at: Option<(f64, f64)>,
    pub edit_text_at: Option<(usize, (f64, f64), String)>,
}

/// Pure-Rust editor interaction state machine (zero GTK dependencies).
/// All pointer drags, handle reshaping, crop adjustments, stroke erasing, and
/// undo/redo rules live here so they can be thoroughly unit-tested without a display.
#[derive(Debug, Clone)]
pub struct EditorSession {
    pub doc: SnipDocument,
    pub tool: ToolKind,
    pub tool_before_crop: ToolKind,
    pub pen_color: Color,
    pub pen_width: f64,
    pub arrow_width: f64,
    pub shape_fill: Option<Color>,
    pub highlighter_color: Color,
    pub highlighter_width: f64,
    pub highlighter_straight: bool,
    pub blur_radius: u32,
    pub pixelate_block_size: u32,
    pub font_size: f64,
    pub text_pill_bg: bool,
    pub crop_rect: Option<RectI>,
    pub preview: Option<Annotation>,
    pub drag: DragState,
    pub drag_origin: (f64, f64),
    pub did_mutate: bool,
    pub shift_straight_latched: bool,
    pub freehand_started_free: bool,
}

impl EditorSession {
    pub fn new(doc: SnipDocument) -> Self {
        Self {
            doc,
            tool: ToolKind::Pen,
            tool_before_crop: ToolKind::Pen,
            pen_color: Color::rgb(0.937, 0.267, 0.267),
            pen_width: 4.0,
            arrow_width: DEFAULT_ARROW_WIDTH,
            shape_fill: None,
            highlighter_color: Color::rgba(1.0, 0.92, 0.23, 0.48),
            highlighter_width: 24.0,
            highlighter_straight: true,
            blur_radius: 14,
            pixelate_block_size: 16,
            font_size: 24.0,
            text_pill_bg: false,
            crop_rect: None,
            preview: None,
            drag: DragState::None,
            drag_origin: (0.0, 0.0),
            did_mutate: false,
            shift_straight_latched: false,
            freehand_started_free: false,
        }
    }

    pub fn is_interacting(&self) -> bool {
        !matches!(self.drag, DragState::None) || self.preview.is_some()
    }

    /// Returns the index of a committed `Blur` or `Pixelate` annotation currently being moved
    /// or resized, so the UI can blur only that box until the drag finishes.
    pub fn active_redaction_drag_index(&self) -> Option<usize> {
        if !matches!(
            self.drag,
            DragState::Moving { .. } | DragState::Reshaping { .. }
        ) {
            return None;
        }
        let idx = self.doc.selected?;
        matches!(
            self.doc.annotations.get(idx),
            Some(Annotation::Blur { .. } | Annotation::Pixelate { .. })
        )
        .then_some(idx)
    }

    pub fn has_visible_selection(&self) -> bool {
        let Some(idx) = self.doc.selected else {
            return false;
        };
        let Some(ann) = self.doc.annotations.get(idx) else {
            return false;
        };
        if self.tool == ToolKind::Select {
            return true;
        }
        tool_edits_shapes(self.tool) && !ann.handles().is_empty()
    }

    pub fn clear_selection(&mut self) -> bool {
        self.doc.selected.take().is_some()
    }

    pub fn set_tool(&mut self, tool: ToolKind) {
        if matches!(self.drag, DragState::Erasing) {
            self.doc.end_erase_drag();
        } else if matches!(self.drag, DragState::Moving { .. } | DragState::Reshaping { .. }) {
            self.doc.end_move_selected();
        }
        self.drag = DragState::None;
        self.preview = None;
        self.did_mutate = false;
        self.shift_straight_latched = false;
        self.freehand_started_free = false;

        if self.tool == ToolKind::Crop && tool != ToolKind::Crop {
            self.cancel_crop_mode();
        }
        if tool == ToolKind::Crop && self.tool != ToolKind::Crop {
            self.tool_before_crop = self.tool;
            self.start_crop_mode();
        } else {
            self.tool = tool;
        }
        if !self.has_visible_selection() {
            self.doc.selected = None;
        }
    }

    pub fn start_crop_mode(&mut self) {
        self.tool = ToolKind::Crop;
        self.crop_rect = Some(RectI::new(
            0,
            0,
            self.doc.width() as i32,
            self.doc.height() as i32,
        ));
    }

    pub fn cancel_crop_mode(&mut self) {
        self.crop_rect = None;
        if matches!(self.drag, DragState::Cropping { .. }) {
            self.drag = DragState::None;
        }
    }

    pub fn crop_is_adjusted(&self) -> bool {
        self.crop_rect.is_some_and(|r| {
            r.x != 0
                || r.y != 0
                || r.w != self.doc.width() as i32
                || r.h != self.doc.height() as i32
        })
    }

    pub fn apply_active_crop(&mut self) -> bool {
        let Some(crop) = self.crop_rect.take() else {
            return false;
        };
        self.drag = DragState::None;
        self.doc.apply_crop(crop)
    }

    pub fn visible_handles(&self) -> Vec<(f64, f64)> {
        if !tool_edits_shapes(self.tool) || self.preview.is_some() {
            return Vec::new();
        }
        self.doc
            .selected
            .and_then(|i| self.doc.annotations.get(i))
            .map(|a| a.handles())
            .unwrap_or_default()
    }

    pub fn hit_selected_handle(&self, img_pt: (f64, f64), tol: f64) -> Option<(usize, (f64, f64))> {
        let handles = self.visible_handles();
        let ann = self.doc.selected.and_then(|i| self.doc.annotations.get(i))?;
        handles
            .iter()
            .enumerate()
            .filter(|(_, h)| (h.0 - img_pt.0).hypot(h.1 - img_pt.1) <= tol)
            .min_by(|a, b| {
                let da = (a.1.0 - img_pt.0).hypot(a.1.1 - img_pt.1);
                let db = (b.1.0 - img_pt.0).hypot(b.1.1 - img_pt.1);
                da.total_cmp(&db)
            })
            .and_then(|(i, _)| ann.handle_anchor(i).map(|anchor| (i, anchor)))
    }

    /// Finds the topmost existing annotation matching the active shape tool whose handle is within
    /// `tol`, returning `(ann_idx, handle_idx, anchor)` so shapes can be reshaped without switching
    /// to Select mode.
    pub fn hit_matching_shape_handle(
        &self,
        img_pt: (f64, f64),
        tol: f64,
    ) -> Option<(usize, usize, (f64, f64))> {
        if !tool_edits_shapes(self.tool) || self.tool == ToolKind::Select || self.preview.is_some()
        {
            return None;
        }
        for (idx, ann) in self.doc.annotations.iter().enumerate().rev() {
            if !annotation_matches_shape_tool(self.tool, ann) {
                continue;
            }
            if let Some((h_idx, _)) = ann
                .handles()
                .iter()
                .enumerate()
                .filter(|(_, h)| (h.0 - img_pt.0).hypot(h.1 - img_pt.1) <= tol)
                .min_by(|a, b| {
                    let da = (a.1.0 - img_pt.0).hypot(a.1.1 - img_pt.1);
                    let db = (b.1.0 - img_pt.0).hypot(b.1.1 - img_pt.1);
                    da.total_cmp(&db)
                })
            {
                if let Some(anchor) = ann.handle_anchor(h_idx) {
                    return Some((idx, h_idx, anchor));
                }
            }
        }
        None
    }

    /// Finds the topmost existing annotation matching the active shape tool at `img_pt`.
    pub fn hit_matching_shape(&self, img_pt: (f64, f64), tol: f64) -> Option<usize> {
        if !tool_edits_shapes(self.tool) || self.tool == ToolKind::Select || self.preview.is_some()
        {
            return None;
        }
        self.doc
            .annotations
            .iter()
            .enumerate()
            .rev()
            .find(|(_, ann)| {
                annotation_matches_shape_tool(self.tool, ann) && ann.hit_test(img_pt, tol)
            })
            .map(|(idx, _)| idx)
    }

    pub fn clamp_pt(&self, pt: (f64, f64)) -> (f64, f64) {
        let x = if pt.0.is_finite() { pt.0 } else { 0.0 };
        let y = if pt.1.is_finite() { pt.1 } else { 0.0 };
        (
            x.clamp(0.0, self.doc.width() as f64),
            y.clamp(0.0, self.doc.height() as f64),
        )
    }

    /// Handles pointer press at `img_pt` (image coordinates).
    /// `handle_tol` and `hit_tol` should be widget pixel tolerances divided by viewport scale.
    pub fn pointer_down(
        &mut self,
        img_pt: (f64, f64),
        shift_held: bool,
        handle_tol: f64,
        hit_tol: f64,
        click_count: i32,
    ) -> PointerEventResult {
        if matches!(self.drag, DragState::Erasing) {
            self.doc.end_erase_drag();
        } else if matches!(self.drag, DragState::Moving { .. } | DragState::Reshaping { .. }) {
            self.doc.end_move_selected();
        }
        let mut out = PointerEventResult::default();
        let clamped = self.clamp_pt(img_pt);
        self.drag_origin = clamped;
        self.drag = DragState::None;
        self.preview = None;
        self.did_mutate = false;
        self.shift_straight_latched = false;
        self.freehand_started_free = false;

        // Editing an existing text label: with the Text tool a single click on it is enough
        // (a click there must never stack a second label on top of the first; and a
        // double-click cannot work, because the first click already opens the text box
        // under the pointer). With the Select tool a click selects, a double-click edits.
        let wants_edit = match self.tool {
            ToolKind::Text => true,
            ToolKind::Select => click_count >= 2,
            _ => false,
        };
        if wants_edit {
            if let Some(idx) = self
                .doc
                .annotations
                .iter()
                .rposition(|a| matches!(a, Annotation::Text { .. }) && a.hit_test(clamped, hit_tol))
            {
                if let Annotation::Text { pos, text, .. } = &self.doc.annotations[idx] {
                    self.doc.selected = Some(idx);
                    out.edit_text_at = Some((idx, *pos, text.clone()));
                    out.needs_redraw = true;
                    return out;
                }
            }
        }

        // Grabbing a handle on the currently selected shape adjusts it instead of starting a new one
        if let Some((handle, anchor)) = self.hit_selected_handle(img_pt, handle_tol) {
            self.doc.begin_move_selected();
            self.drag = DragState::Reshaping { handle, anchor };
            return out;
        }

        // Grabbing any existing matching shape (handle or body) while in a shape tool lets you
        // select, move, or reshape it directly without switching to the Select tool.
        if tool_edits_shapes(self.tool) && self.tool != ToolKind::Select {
            if let Some((idx, handle, anchor)) = self.hit_matching_shape_handle(img_pt, handle_tol)
            {
                self.doc.selected = Some(idx);
                self.doc.begin_move_selected();
                self.drag = DragState::Reshaping { handle, anchor };
                out.needs_redraw = true;
                return out;
            }
            if let Some(idx) = self.hit_matching_shape(clamped, hit_tol) {
                self.doc.selected = Some(idx);
                self.doc.begin_move_selected();
                self.drag = DragState::Moving { last_pt: clamped };
                out.needs_redraw = true;
                return out;
            }
        }

        match self.tool {
            ToolKind::ColorPicker => {
                if self.doc.width() > 0 && self.doc.height() > 0 {
                    let sx = (clamped.0.floor() as i32).clamp(0, self.doc.width() as i32 - 1);
                    let sy = (clamped.1.floor() as i32).clamp(0, self.doc.height() as i32 - 1);
                    if let Some((r, g, b, _)) = sample_pixel(&self.doc.base, sx, sy) {
                        out.picked_color = Some(format_hex(r, g, b));
                    }
                }
            }
            ToolKind::Text => {
                out.open_text_at = Some(clamped);
            }
            ToolKind::StepNumber => {
                let num = self.doc.next_step;
                let color = self.pen_color;
                self.doc.push_annotation(Annotation::StepNumber {
                    center: clamped,
                    number: num,
                    color,
                    radius: 15.0,
                });
                out.needs_redraw = true;
                out.modified = true;
            }
            ToolKind::Eraser => {
                self.doc.begin_erase_drag();
                self.drag = DragState::Erasing;
                if self.doc.erase_at_in_drag(clamped, hit_tol) {
                    self.did_mutate = true;
                    out.needs_redraw = true;
                    out.modified = true;
                }
            }
            ToolKind::Select => {
                if self.doc.select_at(clamped, hit_tol).is_some() {
                    if self.doc.begin_move_selected() {
                        self.drag = DragState::Moving { last_pt: clamped };
                    }
                }
                out.needs_redraw = true;
            }
            ToolKind::Crop => {
                if let Some(crop) = self.crop_rect {
                    let h = hit_test_crop_handle(crop, img_pt, handle_tol);
                    if h != CropHandle::None {
                        self.drag = DragState::Cropping {
                            handle: h,
                            start_rect: crop,
                        };
                    }
                }
            }
            ToolKind::Pen => {
                self.shift_straight_latched = shift_held;
                self.freehand_started_free = !shift_held;
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Pen {
                    points: vec![clamped],
                    color: self.pen_color,
                    width: self.pen_width,
                });
                out.needs_redraw = true;
            }
            ToolKind::Highlighter => {
                self.shift_straight_latched = shift_held || self.highlighter_straight;
                self.freehand_started_free = !self.shift_straight_latched;
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Highlighter {
                    points: vec![clamped],
                    color: self.highlighter_color,
                    width: self.highlighter_width,
                });
                out.needs_redraw = true;
            }
            ToolKind::Line => {
                if self.doc.selected.take().is_some() {
                    out.needs_redraw = true;
                }
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Line {
                    start: clamped,
                    end: clamped,
                    color: self.pen_color,
                    width: self.pen_width,
                });
                out.needs_redraw = true;
            }
            ToolKind::Arrow => {
                if self.doc.selected.take().is_some() {
                    out.needs_redraw = true;
                }
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Arrow {
                    start: clamped,
                    end: clamped,
                    color: self.pen_color,
                    width: self.arrow_width,
                });
                out.needs_redraw = true;
            }
            ToolKind::Rectangle => {
                if self.doc.selected.take().is_some() {
                    out.needs_redraw = true;
                }
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Rectangle {
                    rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                    color: self.pen_color,
                    width: self.pen_width,
                    fill: self.shape_fill,
                    radius: 4.0,
                });
                out.needs_redraw = true;
            }
            ToolKind::Ellipse => {
                if self.doc.selected.take().is_some() {
                    out.needs_redraw = true;
                }
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Ellipse {
                    rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                    color: self.pen_color,
                    width: self.pen_width,
                    fill: self.shape_fill,
                });
                out.needs_redraw = true;
            }
            ToolKind::Blur => {
                if self.doc.selected.take().is_some() {
                    out.needs_redraw = true;
                }
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Blur {
                    rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                    radius: self.blur_radius,
                });
                out.needs_redraw = true;
            }
            ToolKind::Pixelate => {
                if self.doc.selected.take().is_some() {
                    out.needs_redraw = true;
                }
                self.drag = DragState::Drawing;
                self.preview = Some(Annotation::Pixelate {
                    rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                    block_size: self.pixelate_block_size,
                });
                out.needs_redraw = true;
            }
        }
        out
    }

    pub fn pointer_move(
        &mut self,
        img_pt: (f64, f64),
        shift_held: bool,
        hit_tol: f64,
    ) -> PointerEventResult {
        let mut out = PointerEventResult::default();
        let curr_img = self.clamp_pt(img_pt);

        let max_w = self.doc.width() as f64;
        let max_h = self.doc.height() as f64;

        match self.drag {
            DragState::Reshaping { handle, anchor } => {
                let is_line = self
                    .doc
                    .selected
                    .and_then(|i| self.doc.annotations.get(i))
                    .is_some_and(|a| a.handles().len() == 2);
                let to = match (shift_held, is_line) {
                    (true, true) => self.clamp_pt(constrain_shift_line(anchor, curr_img)),
                    (true, false) => constrain_shift_rect_in_bounds(anchor, curr_img, max_w, max_h),
                    (false, _) => curr_img,
                };
                if self.doc.reshape_selected(handle, anchor, to) {
                    self.did_mutate = true;
                    out.needs_redraw = true;
                }
                return out;
            }
            DragState::Cropping { handle, start_rect } => {
                let idx = (curr_img.0 - self.drag_origin.0).round() as i32;
                let idy = (curr_img.1 - self.drag_origin.1).round() as i32;
                let new_rect = apply_crop_drag(
                    start_rect,
                    handle,
                    idx,
                    idy,
                    self.doc.width(),
                    self.doc.height(),
                );
                self.crop_rect = Some(new_rect);
                out.needs_redraw = true;
                out.crop_changed = Some(new_rect);
                return out;
            }
            DragState::Moving { last_pt } => {
                if self
                    .doc
                    .translate_selected(curr_img.0 - last_pt.0, curr_img.1 - last_pt.1)
                {
                    self.did_mutate = true;
                    out.needs_redraw = true;
                }
                self.drag = DragState::Moving { last_pt: curr_img };
                return out;
            }
            DragState::Erasing => {
                if self.doc.erase_at_in_drag(curr_img, hit_tol) {
                    self.did_mutate = true;
                    out.needs_redraw = true;
                }
                return out;
            }
            DragState::Drawing => {}
            DragState::None => return out,
        }

        let start_img = self.drag_origin;
        let straight_ink =
            self.shift_straight_latched || (!self.freehand_started_free && shift_held);
        let max_w = self.doc.width() as f64;
        let max_h = self.doc.height() as f64;
        if let Some(prev) = self.preview.as_mut() {
            match prev {
                Annotation::Pen { points, .. } => {
                    if straight_ink {
                        let end = constrain_shift_line(start_img, curr_img);
                        *points = vec![
                            start_img,
                            (end.0.clamp(0.0, max_w), end.1.clamp(0.0, max_h)),
                        ];
                    } else if let Some(&last) = points.last() {
                        if (curr_img.0 - last.0).powi(2) + (curr_img.1 - last.1).powi(2) >= 2.25 {
                            points.push(curr_img);
                        }
                    }
                }
                Annotation::Highlighter { points, .. } => {
                    if shift_held {
                        let end = constrain_shift_line(start_img, curr_img);
                        *points = vec![
                            start_img,
                            (end.0.clamp(0.0, max_w), end.1.clamp(0.0, max_h)),
                        ];
                    } else if straight_ink {
                        let end = constrain_straight_highlighter(start_img, curr_img);
                        *points = vec![
                            start_img,
                            (end.0.clamp(0.0, max_w), end.1.clamp(0.0, max_h)),
                        ];
                    } else if let Some(&last) = points.last() {
                        if (curr_img.0 - last.0).powi(2) + (curr_img.1 - last.1).powi(2) >= 2.25 {
                            points.push(curr_img);
                        }
                    }
                }
                Annotation::Line { start, end, .. } | Annotation::Arrow { start, end, .. } => {
                    let target = if shift_held {
                        constrain_shift_line(*start, curr_img)
                    } else {
                        curr_img
                    };
                    *end = (target.0.clamp(0.0, max_w), target.1.clamp(0.0, max_h));
                }
                Annotation::Rectangle { rect, .. }
                | Annotation::Ellipse { rect, .. }
                | Annotation::Blur { rect, .. }
                | Annotation::Pixelate { rect, .. } => {
                    let target = if shift_held {
                        constrain_shift_rect_in_bounds(start_img, curr_img, max_w, max_h)
                    } else {
                        curr_img
                    };
                    *rect = RectF::from_points(start_img.0, start_img.1, target.0, target.1);
                }
                _ => {}
            }
            out.needs_redraw = true;
        }
        out
    }

    pub fn pointer_up(&mut self) -> PointerEventResult {
        let mut out = PointerEventResult::default();
        if matches!(self.drag, DragState::Erasing) {
            self.doc.end_erase_drag();
        } else if matches!(self.drag, DragState::Moving { .. } | DragState::Reshaping { .. }) {
            self.doc.end_move_selected();
        }
        self.drag = DragState::None;
        self.shift_straight_latched = false;
        self.freehand_started_free = false;
        if self.did_mutate {
            self.did_mutate = false;
            out.modified = true;
        }
        if let Some(ann) = self.preview.take() {
            let valid = match &ann {
                Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
                    !points.is_empty()
                }
                Annotation::Line { start, end, .. } | Annotation::Arrow { start, end, .. } => {
                    ((end.0 - start.0).powi(2) + (end.1 - start.1).powi(2)) >= 9.0
                }
                Annotation::Rectangle { rect, .. }
                | Annotation::Ellipse { rect, .. }
                | Annotation::Blur { rect, .. }
                | Annotation::Pixelate { rect, .. } => rect.w >= 4.0 && rect.h >= 4.0,
                _ => true,
            };
            if valid {
                self.doc.push_annotation(ann);
                out.modified = true;
            }
            out.needs_redraw = true;
        }
        out
    }

    pub fn delete_visible_selection(&mut self) -> bool {
        if self.is_interacting() || !self.has_visible_selection() {
            return false;
        }
        self.doc.delete_selected()
    }

    /// Unified Ctrl+Z / Ctrl+Y history step matching `docs/ARCHITECTURE.md` rules.
    /// Returns `(changed, base_changed, exited_crop_only)`.
    pub fn step_history(&mut self, forward: bool) -> (bool, bool, bool) {
        if self.is_interacting() {
            return (false, false, false);
        }
        if self.tool == ToolKind::Crop {
            if forward {
                return (false, false, false);
            }
            if self.crop_is_adjusted() {
                self.start_crop_mode();
                return (true, false, true);
            }
            self.cancel_crop_mode();
            self.tool = self.tool_before_crop;
        }
        let rev = self.doc.base_rev();
        let changed = if forward {
            self.doc.redo()
        } else {
            self.doc.undo()
        };
        let base_changed = self.doc.base_rev() != rev;
        (changed, base_changed, false)
    }
}

fn constrain_shift_rect_in_bounds(
    anchor: (f64, f64),
    curr: (f64, f64),
    max_w: f64,
    max_h: f64,
) -> (f64, f64) {
    let raw = constrain_shift_rect(anchor, curr);
    let dx = raw.0 - anchor.0;
    let dy = raw.1 - anchor.1;
    let sx = if dx >= 0.0 { 1.0 } else { -1.0 };
    let sy = if dy >= 0.0 { 1.0 } else { -1.0 };
    let avail_x = if sx > 0.0 {
        (max_w - anchor.0).max(0.0)
    } else {
        anchor.0.max(0.0)
    };
    let avail_y = if sy > 0.0 {
        (max_h - anchor.1).max(0.0)
    } else {
        anchor.1.max(0.0)
    };
    let side = dx.abs().max(dy.abs()).min(avail_x).min(avail_y);
    (anchor.0 + side * sx, anchor.1 + side * sy)
}

/// Keeps highlighter lines straight while forgiving slight hand tremor: strokes within ±12° of
/// horizontal or vertical snap flat along that axis; steeper strokes draw a clean straight diagonal.
pub fn constrain_straight_highlighter(start: (f64, f64), curr: (f64, f64)) -> (f64, f64) {
    let dx = curr.0 - start.0;
    let dy = curr.1 - start.1;
    if dx.hypot(dy) <= 4.0 {
        return curr;
    }
    const TAN_12_DEG: f64 = 0.2126;
    if dy.abs() <= dx.abs() * TAN_12_DEG {
        (curr.0, start.1)
    } else if dx.abs() <= dy.abs() * TAN_12_DEG {
        (start.0, curr.1)
    } else {
        curr
    }
}

/// Tools in which the handles of the selected shape can be grabbed to adjust it.
pub fn tool_edits_shapes(tool: ToolKind) -> bool {
    matches!(
        tool,
        ToolKind::Select
            | ToolKind::Arrow
            | ToolKind::Line
            | ToolKind::Rectangle
            | ToolKind::Ellipse
            | ToolKind::Blur
            | ToolKind::Pixelate
    )
}

/// Whether `ann` belongs to the active shape-drawing tool so clicking it adjusts the existing
/// annotation directly instead of hijacking clicks on unrelated overlays.
pub fn annotation_matches_shape_tool(tool: ToolKind, ann: &Annotation) -> bool {
    matches!(
        (tool, ann),
        (ToolKind::Arrow, Annotation::Arrow { .. })
            | (ToolKind::Line, Annotation::Line { .. })
            | (ToolKind::Rectangle, Annotation::Rectangle { .. })
            | (ToolKind::Ellipse, Annotation::Ellipse { .. })
            | (ToolKind::Blur, Annotation::Blur { .. })
            | (ToolKind::Pixelate, Annotation::Pixelate { .. })
    )
}
