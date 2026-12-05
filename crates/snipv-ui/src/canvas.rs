use crate::icons::{Icon, icon_button};
use crate::render::{bake_redactions, paint_annotation, rgba_to_cairo_surface, trace_rounded_rect};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use snipv_core::{
    Annotation, Color, CropHandle, RectF, RectI, RgbaBuffer, SnipDocument, ToolKind,
    ViewportTransform, apply_crop_drag, box_blur_region, constrain_shift_line,
    constrain_shift_rect, crop_rgba, format_hex, hit_test_crop_handle, pixelate_region,
    sample_pixel,
};
use std::cell::RefCell;
use std::rc::Rc;

pub const CANVAS_PADDING: f64 = 28.0;
const HANDLE_GRAB_PX: f64 = 11.0;

pub struct CanvasState {
    pub doc: SnipDocument,
    pub tool: ToolKind,
    pub pen_color: Color,
    pub pen_width: f64,
    pub highlighter_color: Color,
    pub highlighter_width: f64,
    pub blur_radius: u32,
    pub pixelate_block_size: u32,
    pub font_size: f64,
    pub zoom: f64,
    pub pan: (f64, f64),
    pub crop_rect: Option<RectI>,
    pub active_crop_handle: CropHandle,
    pub crop_drag_start_rect: Option<RectI>,
    pub preview: Option<Annotation>,
    pub hover_img_pt: Option<(f64, f64)>,
    pub shift_held: bool,
    /// Physical pixels per logical pixel (1.25 on a display scaled to 125 %).
    pub device_scale: f64,
    /// Screenshot with blur/pixelate applied, kept between redraws so drawing stays smooth
    /// even on a 4K capture.
    bake_cache: RefCell<Option<BakeCache>>,
}

/// One blur/pixelate area: (is_pixelate, x, y, w, h, strength).
type RedactionKey = (bool, i32, i32, i32, i32, u32);

struct BakeCache {
    base_rev: u64,
    redactions: Vec<RedactionKey>,
    baked: Rc<RgbaBuffer>,
    surface: cairo::ImageSurface,
}

fn redaction_keys(annotations: &[Annotation]) -> Vec<RedactionKey> {
    annotations
        .iter()
        .filter_map(|a| match a {
            Annotation::Blur { rect, radius } => {
                let r = rect.to_rect_i();
                Some((false, r.x, r.y, r.w, r.h, *radius))
            }
            Annotation::Pixelate { rect, block_size } => {
                let r = rect.to_rect_i();
                Some((true, r.x, r.y, r.w, r.h, *block_size))
            }
            _ => None,
        })
        .collect()
}

impl CanvasState {
    pub fn new(doc: SnipDocument) -> Self {
        Self {
            doc,
            tool: ToolKind::Pen,
            pen_color: Color::rgb(0.937, 0.267, 0.267),
            pen_width: 4.0,
            highlighter_color: Color::rgba(1.0, 0.92, 0.23, 0.48),
            highlighter_width: 24.0,
            blur_radius: 14,
            pixelate_block_size: 16,
            font_size: 20.0,
            zoom: 1.0,
            pan: (0.0, 0.0),
            crop_rect: None,
            active_crop_handle: CropHandle::None,
            crop_drag_start_rect: None,
            preview: None,
            hover_img_pt: None,
            shift_held: false,
            device_scale: 1.0,
            bake_cache: RefCell::new(None),
        }
    }

    /// Returns the screenshot with all committed blur/pixelate areas applied, reusing the
    /// previous result unless the picture or those areas actually changed.
    fn baked(&self) -> Option<(Rc<RgbaBuffer>, cairo::ImageSurface)> {
        let keys = redaction_keys(&self.doc.annotations);
        let mut cache = self.bake_cache.borrow_mut();
        if let Some(c) = cache.as_ref() {
            if c.base_rev == self.doc.base_rev() && c.redactions == keys {
                return Some((Rc::clone(&c.baked), c.surface.clone()));
            }
        }
        let baked = Rc::new(bake_redactions(&self.doc.base, &self.doc.annotations, None));
        let surface = rgba_to_cairo_surface(&baked).ok()?;
        *cache = Some(BakeCache {
            base_rev: self.doc.base_rev(),
            redactions: keys,
            baked: Rc::clone(&baked),
            surface: surface.clone(),
        });
        Some((baked, surface))
    }

    pub fn viewport(&self, widget_w: f64, widget_h: f64) -> ViewportTransform {
        let ds = self.device_scale.max(0.25);
        let mut vp = ViewportTransform::compute_with_max_fit(
            self.doc.width(),
            self.doc.height(),
            widget_w.max(1.0),
            widget_h.max(1.0),
            CANVAS_PADDING,
            self.zoom,
            self.pan,
            1.0 / ds,
        );
        // Snap to the physical pixel grid so a 100 % view is not softened.
        vp.offset_x = (vp.offset_x * ds).round() / ds;
        vp.offset_y = (vp.offset_y * ds).round() / ds;
        vp
    }

    /// True zoom in percent, where 100 means one screenshot pixel per screen pixel.
    pub fn zoom_percent(&self, widget_w: f64, widget_h: f64) -> i32 {
        (self.viewport(widget_w, widget_h).scale * self.device_scale * 100.0).round() as i32
    }

    pub fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
    }

    /// Is the user in the middle of drawing something right now?
    pub fn is_drawing(&self) -> bool {
        self.preview.is_some() || self.active_crop_handle != CropHandle::None
    }

    pub fn crop_is_adjusted(&self) -> bool {
        self.crop_rect.is_some_and(|r| {
            r.x != 0
                || r.y != 0
                || r.w != self.doc.width() as i32
                || r.h != self.doc.height() as i32
        })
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
        self.active_crop_handle = CropHandle::None;
        self.crop_drag_start_rect = None;
    }

    pub fn apply_active_crop(&mut self) -> bool {
        let Some(crop) = self.crop_rect.take() else {
            return false;
        };
        self.active_crop_handle = CropHandle::None;
        self.crop_drag_start_rect = None;
        let changed = self.doc.apply_crop(crop);
        self.pan = (0.0, 0.0);
        changed
    }
}

#[derive(Clone)]
pub struct CanvasCallbacks {
    pub on_state_changed: Rc<dyn Fn(bool)>,
    pub on_color_picked: Rc<dyn Fn(String)>,
    pub on_crop_changed: Rc<dyn Fn(Option<RectI>)>,
}

pub struct EditorCanvas {
    pub overlay: gtk::Overlay,
    pub da: gtk::DrawingArea,
    pub state: Rc<RefCell<CanvasState>>,
}

impl EditorCanvas {
    pub fn new(doc: SnipDocument, callbacks: CanvasCallbacks) -> Rc<Self> {
        let state = Rc::new(RefCell::new(CanvasState::new(doc)));
        let overlay = gtk::Overlay::new();
        overlay.add_css_class("canvas-well");
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        let da = gtk::DrawingArea::new();
        da.set_hexpand(true);
        da.set_vexpand(true);
        da.set_focusable(true);
        da.set_cursor_from_name(Some("crosshair"));
        overlay.set_child(Some(&da));

        // Inline floating text input for the Text tool
        let inline_text_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        inline_text_box.add_css_class("inline-text-box");
        inline_text_box.set_halign(gtk::Align::Start);
        inline_text_box.set_valign(gtk::Align::Start);
        inline_text_box.set_visible(false);

        let inline_entry = gtk::Entry::new();
        inline_entry.set_placeholder_text(Some("Type, then press Enter"));
        inline_entry.set_width_chars(24);
        let inline_ok = icon_button(Icon::Check, "Add text (Enter)");
        inline_ok.add_css_class("sv-btn");
        inline_ok.add_css_class("small");
        inline_ok.add_css_class("active");
        let inline_cancel = icon_button(Icon::Close, "Cancel (Esc)");
        inline_cancel.add_css_class("sv-btn");
        inline_cancel.add_css_class("small");
        inline_text_box.append(&inline_entry);
        inline_text_box.append(&inline_ok);
        inline_text_box.append(&inline_cancel);
        overlay.add_overlay(&inline_text_box);

        let pending_text_pos = Rc::new(RefCell::new(None));

        let canvas = Rc::new(Self {
            overlay,
            da: da.clone(),
            state: Rc::clone(&state),
        });

        // Draw callback
        {
            let st = Rc::clone(&state);
            da.set_draw_func(move |da, cr, w, h| {
                let ds = da
                    .native()
                    .and_then(|n| n.surface())
                    .map(|surf| surf.scale())
                    .unwrap_or(1.0);
                if let Ok(mut s) = st.try_borrow_mut() {
                    s.device_scale = ds;
                }
                let s = st.borrow();
                draw_canvas(cr, &s, w as f64, h as f64);
            });
        }
        {
            let cb = callbacks.clone();
            da.connect_resize(move |_, _, _| (cb.on_state_changed)(false));
        }

        // Inline text commit/cancel
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let box_ref = inline_text_box.clone();
            let entry_ref = inline_entry.clone();
            let pos_ref = Rc::clone(&pending_text_pos);
            let cb = callbacks.clone();
            let commit_fn = Rc::new(move || {
                let txt = entry_ref.text().to_string();
                box_ref.set_visible(false);
                if let Some(pt) = pos_ref.borrow_mut().take() {
                    if !txt.trim().is_empty() {
                        let mut s = st.borrow_mut();
                        let color = s.pen_color;
                        let font_size = s.font_size;
                        s.doc.push_annotation(Annotation::Text {
                            pos: pt,
                            text: txt,
                            color,
                            font_size,
                            pill_bg: true,
                        });
                        drop(s);
                        da_ref.queue_draw();
                        (cb.on_state_changed)(true);
                    }
                }
            });
            let c1 = Rc::clone(&commit_fn);
            inline_entry.connect_activate(move |_| c1());
            let c2 = Rc::clone(&commit_fn);
            inline_ok.connect_clicked(move |_| c2());
            let box_cancel = inline_text_box.clone();
            let pos_cancel = Rc::clone(&pending_text_pos);
            inline_cancel.connect_clicked(move |_| {
                *pos_cancel.borrow_mut() = None;
                box_cancel.set_visible(false);
            });
            let box_esc = inline_text_box.clone();
            let pos_esc = Rc::clone(&pending_text_pos);
            let ek = gtk::EventControllerKey::new();
            ek.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    *pos_esc.borrow_mut() = None;
                    box_esc.set_visible(false);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            inline_entry.add_controller(ek);
        }

        // Motion tracking (for ColorPicker loupe & crop cursor hints)
        let motion = gtk::EventControllerMotion::new();
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            motion.connect_motion(move |_, x, y| {
                let mut s = st.borrow_mut();
                let vp = viewport_for(&s, &da_ref);
                let img_pt = vp.widget_to_image((x, y));
                s.hover_img_pt = Some(img_pt);

                if s.tool == ToolKind::Crop {
                    if let Some(crop) = s.crop_rect {
                        let handle = hit_test_crop_handle(crop, img_pt, 10.0 / vp.scale);
                        da_ref.set_cursor_from_name(Some(cursor_for_handle(handle)));
                    }
                } else if matches!(
                    s.tool,
                    ToolKind::ColorPicker | ToolKind::Pen | ToolKind::Highlighter
                ) {
                    da_ref.queue_draw();
                } else if tool_edits_shapes(s.tool) {
                    let over = hit_selected_handle(&s, img_pt, HANDLE_GRAB_PX / vp.scale).is_some();
                    da_ref.set_cursor_from_name(Some(if over {
                        "move"
                    } else {
                        cursor_for_tool(s.tool)
                    }));
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            motion.connect_leave(move |_| {
                st.borrow_mut().hover_img_pt = None;
                da_ref.queue_draw();
            });
        }
        da.add_controller(motion);

        // Primary drag interaction (drawing, erasing, cropping, selecting, color picking)
        let drag_origin: Rc<RefCell<(f64, f64)>> = Rc::new(RefCell::new((0.0, 0.0)));
        let drag_moving_selected: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        let drag_last_img: Rc<RefCell<(f64, f64)>> = Rc::new(RefCell::new((0.0, 0.0)));
        let drag_did_move: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        // (handle index, fixed anchor) while a shape handle is being dragged
        let drag_reshape: Rc<RefCell<Option<(usize, (f64, f64))>>> = Rc::new(RefCell::new(None));

        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let orig = Rc::clone(&drag_origin);
            let moving = Rc::clone(&drag_moving_selected);
            let moved = Rc::clone(&drag_did_move);
            let reshape = Rc::clone(&drag_reshape);
            let last_pt = Rc::clone(&drag_last_img);
            let box_ref = inline_text_box.clone();
            let entry_ref = inline_entry.clone();
            let pos_ref = Rc::clone(&pending_text_pos);
            let cb = callbacks.clone();

            drag.connect_drag_begin(move |g, x, y| {
                da_ref.grab_focus();
                let mod_state = g.current_event_state();
                let mut s = st.borrow_mut();
                s.shift_held = mod_state.contains(gdk::ModifierType::SHIFT_MASK);
                let vp = viewport_for(&s, &da_ref);
                let img_pt = vp.widget_to_image((x, y));
                let clamped = (
                    img_pt.0.clamp(0.0, s.doc.width() as f64),
                    img_pt.1.clamp(0.0, s.doc.height() as f64),
                );
                *orig.borrow_mut() = clamped;
                *last_pt.borrow_mut() = clamped;
                *moving.borrow_mut() = false;
                *moved.borrow_mut() = false;
                *reshape.borrow_mut() = None;

                // Grabbing a handle of the shape that was just drawn (or selected) adjusts it
                // instead of starting a new one.
                if let Some(grab) = hit_selected_handle(&s, img_pt, HANDLE_GRAB_PX / vp.scale) {
                    s.doc.begin_move_selected();
                    *reshape.borrow_mut() = Some(grab);
                    return;
                }

                match s.tool {
                    ToolKind::ColorPicker => {
                        if let Some((r, g, b, _)) = sample_pixel(
                            &s.doc.base,
                            clamped.0.floor() as i32,
                            clamped.1.floor() as i32,
                        ) {
                            let hex = format_hex(r, g, b);
                            drop(s);
                            (cb.on_color_picked)(hex);
                        }
                    }
                    ToolKind::Text => {
                        *pos_ref.borrow_mut() = Some(clamped);
                        box_ref.set_margin_start((x as i32).clamp(8, (da_ref.width() - 260).max(8)));
                        box_ref.set_margin_top((y as i32).clamp(8, (da_ref.height() - 48).max(8)));
                        entry_ref.set_text("");
                        box_ref.set_visible(true);
                        entry_ref.grab_focus();
                    }
                    ToolKind::StepNumber => {
                        let num = s.doc.next_step;
                        let color = s.pen_color;
                        s.doc.push_annotation(Annotation::StepNumber {
                            center: clamped,
                            number: num,
                            color,
                            radius: 15.0,
                        });
                        drop(s);
                        da_ref.queue_draw();
                        (cb.on_state_changed)(true);
                    }
                    ToolKind::Eraser => {
                        let tol = 8.0 / vp.scale;
                        let erased = s.doc.erase_at(clamped, tol);
                        drop(s);
                        if erased {
                            da_ref.queue_draw();
                            (cb.on_state_changed)(true);
                        }
                    }
                    ToolKind::Select => {
                        let tol = 8.0 / vp.scale;
                        if s.doc.select_at(clamped, tol).is_some() {
                            *moving.borrow_mut() = s.doc.begin_move_selected();
                        }
                        drop(s);
                        da_ref.queue_draw();
                        (cb.on_state_changed)(false);
                    }
                    ToolKind::Crop => {
                        if let Some(crop) = s.crop_rect {
                            let h = hit_test_crop_handle(crop, img_pt, 12.0 / vp.scale);
                            s.active_crop_handle = h;
                            s.crop_drag_start_rect = Some(crop);
                        }
                    }
                    ToolKind::Pen => {
                        let color = s.pen_color;
                        let width = s.pen_width;
                        s.preview = Some(Annotation::Pen {
                            points: vec![clamped],
                            color,
                            width,
                        });
                    }
                    ToolKind::Highlighter => {
                        let color = s.highlighter_color;
                        let width = s.highlighter_width;
                        s.preview = Some(Annotation::Highlighter {
                            points: vec![clamped],
                            color,
                            width,
                        });
                    }
                    ToolKind::Line => {
                        let color = s.pen_color;
                        let width = s.pen_width;
                        s.preview = Some(Annotation::Line {
                            start: clamped,
                            end: clamped,
                            color,
                            width,
                        });
                    }
                    ToolKind::Arrow => {
                        let color = s.pen_color;
                        let width = s.pen_width;
                        s.preview = Some(Annotation::Arrow {
                            start: clamped,
                            end: clamped,
                            color,
                            width,
                        });
                    }
                    ToolKind::Rectangle => {
                        let color = s.pen_color;
                        let width = s.pen_width;
                        s.preview = Some(Annotation::Rectangle {
                            rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                            color,
                            width,
                            fill: None,
                            radius: 4.0,
                        });
                    }
                    ToolKind::Ellipse => {
                        let color = s.pen_color;
                        let width = s.pen_width;
                        s.preview = Some(Annotation::Ellipse {
                            rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                            color,
                            width,
                            fill: None,
                        });
                    }
                    ToolKind::Blur => {
                        let radius = s.blur_radius;
                        s.preview = Some(Annotation::Blur {
                            rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                            radius,
                        });
                    }
                    ToolKind::Pixelate => {
                        let block_size = s.pixelate_block_size;
                        s.preview = Some(Annotation::Pixelate {
                            rect: RectF::from_points(clamped.0, clamped.1, clamped.0, clamped.1),
                            block_size,
                        });
                    }
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let orig = Rc::clone(&drag_origin);
            let moving = Rc::clone(&drag_moving_selected);
            let last_pt = Rc::clone(&drag_last_img);
            let moved = Rc::clone(&drag_did_move);
            let reshape = Rc::clone(&drag_reshape);
            let cb = callbacks.clone();

            drag.connect_drag_update(move |g, dx, dy| {
                let mod_state = g.current_event_state();
                let mut s = st.borrow_mut();
                s.shift_held = mod_state.contains(gdk::ModifierType::SHIFT_MASK);
                let vp = viewport_for(&s, &da_ref);
                let start_img = *orig.borrow();
                let curr_img = (
                    (start_img.0 + dx / vp.scale).clamp(0.0, s.doc.width() as f64),
                    (start_img.1 + dy / vp.scale).clamp(0.0, s.doc.height() as f64),
                );
                s.hover_img_pt = Some(curr_img);

                if let Some((handle, anchor)) = *reshape.borrow() {
                    let is_line = s
                        .doc
                        .selected
                        .and_then(|i| s.doc.annotations.get(i))
                        .is_some_and(|a| a.handles().len() == 2);
                    let to = match (s.shift_held, is_line) {
                        (true, true) => constrain_shift_line(anchor, curr_img),
                        (true, false) => constrain_shift_rect(anchor, curr_img),
                        (false, _) => curr_img,
                    };
                    if s.doc.reshape_selected(handle, anchor, to) {
                        *moved.borrow_mut() = true;
                    }
                    drop(s);
                    da_ref.queue_draw();
                    return;
                }

                if s.tool == ToolKind::Crop {
                    if let (Some(start_rect), h) = (s.crop_drag_start_rect, s.active_crop_handle) {
                        if h != CropHandle::None {
                            let idx = (dx / vp.scale).round() as i32;
                            let idy = (dy / vp.scale).round() as i32;
                            let new_rect = apply_crop_drag(
                                start_rect,
                                h,
                                idx,
                                idy,
                                s.doc.width(),
                                s.doc.height(),
                            );
                            s.crop_rect = Some(new_rect);
                            drop(s);
                            da_ref.queue_draw();
                            (cb.on_crop_changed)(Some(new_rect));
                            return;
                        }
                    }
                } else if s.tool == ToolKind::Select {
                    if *moving.borrow() {
                        let prev = *last_pt.borrow();
                        if s.doc.translate_selected(curr_img.0 - prev.0, curr_img.1 - prev.1) {
                            *moved.borrow_mut() = true;
                        }
                        *last_pt.borrow_mut() = curr_img;
                        da_ref.queue_draw();
                    }
                    return;
                } else if s.tool == ToolKind::Eraser {
                    let tol = 8.0 / vp.scale;
                    if s.doc.erase_at(curr_img, tol) {
                        drop(s);
                        da_ref.queue_draw();
                        (cb.on_state_changed)(true);
                        return;
                    }
                }

                let shift = s.shift_held;
                if let Some(prev) = s.preview.as_mut() {
                    match prev {
                        Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
                            if shift {
                                // Shift = ruler: a perfectly straight stroke from where it began.
                                *points = vec![start_img, constrain_shift_line(start_img, curr_img)];
                            } else if let Some(&last) = points.last() {
                                if (curr_img.0 - last.0).powi(2) + (curr_img.1 - last.1).powi(2) >= 2.25 {
                                    points.push(curr_img);
                                }
                            }
                        }
                        Annotation::Line { start, end, .. }
                        | Annotation::Arrow { start, end, .. } => {
                            *end = if shift {
                                constrain_shift_line(*start, curr_img)
                            } else {
                                curr_img
                            };
                        }
                        Annotation::Rectangle { rect, .. }
                        | Annotation::Ellipse { rect, .. }
                        | Annotation::Blur { rect, .. }
                        | Annotation::Pixelate { rect, .. } => {
                            let target = if shift {
                                constrain_shift_rect(start_img, curr_img)
                            } else {
                                curr_img
                            };
                            *rect = RectF::from_points(start_img.0, start_img.1, target.0, target.1);
                        }
                        _ => {}
                    }
                }
                da_ref.queue_draw();
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let moving = Rc::clone(&drag_moving_selected);
            let moved = Rc::clone(&drag_did_move);
            let reshape = Rc::clone(&drag_reshape);
            let cb = callbacks.clone();

            drag.connect_drag_end(move |_, _, _| {
                let mut committed = false;
                {
                    let mut s = st.borrow_mut();
                    s.active_crop_handle = CropHandle::None;
                    s.crop_drag_start_rect = None;
                    *moving.borrow_mut() = false;
                    *reshape.borrow_mut() = None;
                    if moved.replace(false) {
                        committed = true;
                    }
                    if let Some(ann) = s.preview.take() {
                        let valid = match &ann {
                            Annotation::Pen { points, .. }
                            | Annotation::Highlighter { points, .. } => !points.is_empty(),
                            Annotation::Line { start, end, .. }
                            | Annotation::Arrow { start, end, .. } => {
                                ((end.0 - start.0).powi(2) + (end.1 - start.1).powi(2)) >= 9.0
                            }
                            Annotation::Rectangle { rect, .. }
                            | Annotation::Ellipse { rect, .. }
                            | Annotation::Blur { rect, .. }
                            | Annotation::Pixelate { rect, .. } => rect.w >= 4.0 && rect.h >= 4.0,
                            _ => true,
                        };
                        if valid {
                            s.doc.push_annotation(ann);
                            committed = true;
                        }
                    }
                }
                da_ref.queue_draw();
                if committed {
                    (cb.on_state_changed)(true);
                }
            });
        }
        da.add_controller(drag);

        // Middle-click drag panning
        let pan_start = Rc::new(RefCell::new((0.0, 0.0)));
        let pan_drag = gtk::GestureDrag::new();
        pan_drag.set_button(gdk::BUTTON_MIDDLE);
        {
            let st = Rc::clone(&state);
            let ps = Rc::clone(&pan_start);
            pan_drag.connect_drag_begin(move |_, _, _| {
                *ps.borrow_mut() = st.borrow().pan;
            });
        }
        {
            let st = Rc::clone(&state);
            let ps = Rc::clone(&pan_start);
            let da_ref = da.clone();
            pan_drag.connect_drag_update(move |_, dx, dy| {
                let orig = *ps.borrow();
                st.borrow_mut().pan = (orig.0 + dx, orig.1 + dy);
                da_ref.queue_draw();
            });
        }
        da.add_controller(pan_drag);

        // Ctrl+Scroll zoom
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let cb = callbacks.clone();
            scroll.connect_scroll(move |ctrl, _dx, dy| {
                let mods = ctrl.current_event_state();
                if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                    let mut s = st.borrow_mut();
                    let factor = if dy < 0.0 { 1.12 } else { 1.0 / 1.12 };
                    s.zoom = (s.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
                    if s.zoom <= 1.0 {
                        s.pan = (0.0, 0.0);
                    }
                    drop(s);
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return glib::Propagation::Stop;
                }
                // Plain scrolling moves around a zoomed-in picture.
                let mut s = st.borrow_mut();
                if s.zoom > 1.0 {
                    let step = 48.0;
                    if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                        s.pan.0 -= dy * step;
                    } else {
                        s.pan.0 -= _dx * step;
                        s.pan.1 -= dy * step;
                    }
                    drop(s);
                    da_ref.queue_draw();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        da.add_controller(scroll);

        canvas
    }

    pub fn set_tool(&self, tool: ToolKind) {
        let mut s = self.state.borrow_mut();
        if s.tool == ToolKind::Crop && tool != ToolKind::Crop {
            s.cancel_crop_mode();
        }
        s.tool = tool;
        if tool == ToolKind::Crop {
            s.start_crop_mode();
        }
        if !tool_edits_shapes(tool) {
            s.doc.selected = None;
        }
        drop(s);
        self.da.set_cursor_from_name(Some(cursor_for_tool(tool)));
        self.da.queue_draw();
    }

    pub fn queue_draw(&self) {
        self.da.queue_draw();
    }

    pub fn zoom_by(&self, factor: f64) {
        let mut s = self.state.borrow_mut();
        s.zoom = (s.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if s.zoom <= 1.0 {
            s.pan = (0.0, 0.0);
        }
        drop(s);
        self.da.queue_draw();
    }

    pub fn zoom_percent(&self) -> i32 {
        self.state
            .borrow()
            .zoom_percent(self.da.width() as f64, self.da.height() as f64)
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

/// Handles of the currently selected shape (image coordinates), if they should be shown.
fn visible_handles(s: &CanvasState) -> Vec<(f64, f64)> {
    if !tool_edits_shapes(s.tool) || s.preview.is_some() {
        return Vec::new();
    }
    s.doc
        .selected
        .and_then(|i| s.doc.annotations.get(i))
        .map(|a| a.handles())
        .unwrap_or_default()
}

/// Which handle (index, fixed anchor point) is under `img_pt`?
fn hit_selected_handle(
    s: &CanvasState,
    img_pt: (f64, f64),
    tol: f64,
) -> Option<(usize, (f64, f64))> {
    let handles = visible_handles(s);
    let ann = s.doc.selected.and_then(|i| s.doc.annotations.get(i))?;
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

fn cursor_for_tool(tool: ToolKind) -> &'static str {
    match tool {
        ToolKind::Select => "default",
        ToolKind::Text => "text",
        ToolKind::Eraser => "cell",
        // The pen and highlighter draw their own tip (true size and colour) instead.
        ToolKind::Pen | ToolKind::Highlighter => "none",
        _ => "crosshair",
    }
}

const MIN_ZOOM: f64 = 0.2;
const MAX_ZOOM: f64 = 8.0;

fn viewport_for(s: &CanvasState, da: &gtk::DrawingArea) -> ViewportTransform {
    s.viewport(da.width() as f64, da.height() as f64)
}

/// Blurs/pixelates just the area being dragged right now, so the live preview costs only
/// as much as that small area instead of the whole screenshot.
fn live_redaction_patch(baked: &RgbaBuffer, ann: &Annotation) -> Option<(RgbaBuffer, RectI)> {
    let (rect, is_pixelate, strength) = match ann {
        Annotation::Blur { rect, radius } => (rect.to_rect_i(), false, *radius),
        Annotation::Pixelate { rect, block_size } => (rect.to_rect_i(), true, *block_size),
        _ => return None,
    };
    let r = rect.clamp_to(baked.width, baked.height);
    if r.w < 1 || r.h < 1 {
        return None;
    }
    let mut patch = crop_rgba(baked, r);
    let local = RectI::new(0, 0, r.w, r.h);
    if is_pixelate {
        pixelate_region(&mut patch, local, strength);
    } else {
        box_blur_region(&mut patch, local, strength);
    }
    Some((patch, r))
}

fn cursor_for_handle(h: CropHandle) -> &'static str {
    match h {
        CropHandle::Nw => "nw-resize",
        CropHandle::N => "n-resize",
        CropHandle::Ne => "ne-resize",
        CropHandle::E => "e-resize",
        CropHandle::Se => "se-resize",
        CropHandle::S => "s-resize",
        CropHandle::Sw => "sw-resize",
        CropHandle::W => "w-resize",
        CropHandle::Move => "grab",
        CropHandle::None => "crosshair",
    }
}

pub fn draw_canvas(cr: &cairo::Context, s: &CanvasState, widget_w: f64, widget_h: f64) {
    let vp = s.viewport(widget_w, widget_h);
    let (ix, iy, iw, ih) = vp.image_rect_on_widget();

    // Soft drop shadow behind the photo (many faint layers = smooth falloff, no banding)
    for i in 1..=12 {
        let grow = i as f64 * 1.5;
        trace_rounded_rect(
            cr,
            ix - grow,
            iy - grow + 3.0 + grow * 0.25,
            iw + grow * 2.0,
            ih + grow * 2.0,
            grow + 1.0,
        );
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.016);
        let _ = cr.fill();
    }

    let _ = cr.save();
    cr.rectangle(ix, iy, iw, ih);
    cr.clip();
    // Checkerboard shows through see-through areas (freeform snips)
    draw_checkerboard(cr, ix, iy, iw, ih, 10.0);

    if let Some((baked, surf)) = s.baked() {
        let _ = cr.save();
        cr.translate(ix, iy);
        cr.scale(vp.scale, vp.scale);
        let _ = cr.set_source_surface(&surf, 0.0, 0.0);
        if vp.scale > 1.6 {
            // Zoomed far in: show honest, sharp pixels instead of a smeared picture.
            cr.source().set_filter(cairo::Filter::Nearest);
        }
        let _ = cr.paint();
        if let Some(prev) = &s.preview {
            if let Some((patch, r)) = live_redaction_patch(&baked, prev) {
                if let Ok(psurf) = rgba_to_cairo_surface(&patch) {
                    let _ = cr.set_source_surface(&psurf, r.x as f64, r.y as f64);
                    cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                    let _ = cr.fill();
                }
                // Thin outline so the area is visible while dragging on flat backgrounds
                cr.set_line_width(1.0 / vp.scale);
                cr.set_dash(&[4.0 / vp.scale, 3.0 / vp.scale], 0.0);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
                cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
            }
        }
        for (idx, ann) in s.doc.annotations.iter().enumerate() {
            let show_sel = s.tool == ToolKind::Select
                && s.doc.selected == Some(idx)
                && ann.handles().is_empty();
            let _ = paint_annotation(cr, ann, show_sel, Some(&baked));
        }
        if let Some(prev) = &s.preview {
            let _ = paint_annotation(cr, prev, false, Some(&baked));
        }
        let _ = cr.restore();
    }
    let _ = cr.restore();

    // Hairline around the photo so light screenshots do not melt into a light background
    cr.set_line_width(1.0);
    cr.set_source_rgba(0.5, 0.5, 0.55, 0.35);
    cr.rectangle(ix - 0.5, iy - 0.5, iw + 1.0, ih + 1.0);
    let _ = cr.stroke();

    // Grab-handles on the selected shape
    for (hx, hy) in visible_handles(s) {
        let (wx, wy) = vp.image_to_widget((hx, hy));
        cr.arc(wx, wy, 5.5, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        cr.set_line_width(2.0);
        cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
        let _ = cr.stroke();
    }

    // Pen / highlighter tip: shows the real size and colour before you draw
    if matches!(s.tool, ToolKind::Pen | ToolKind::Highlighter) {
        if let Some(pt) = s.hover_img_pt {
            let (wx, wy) = vp.image_to_widget(pt);
            let (color, width, alpha) = if s.tool == ToolKind::Pen {
                (s.pen_color, s.pen_width, 1.0)
            } else {
                (s.highlighter_color, s.highlighter_width, 0.55)
            };
            let r = (width * vp.scale * 0.5).max(2.0);
            cr.arc(wx, wy, r, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(color.r, color.g, color.b, alpha);
            let _ = cr.fill_preserve();
            cr.set_line_width(2.5);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
            let _ = cr.stroke_preserve();
            cr.set_line_width(1.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
            let _ = cr.stroke();
        }
    }

    // Active crop overlay with 8 Windows-style handles & rule-of-thirds guides
    if s.tool == ToolKind::Crop {
        if let Some(crop) = s.crop_rect {
            let (cx0, cy0) = vp.image_to_widget((crop.x as f64, crop.y as f64));
            let (cx1, cy1) = vp.image_to_widget((crop.right() as f64, crop.bottom() as f64));
            let cw = cx1 - cx0;
            let ch = cy1 - cy0;

            // Dim outside crop rectangle
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.52);
            cr.rectangle(ix, iy, iw, (cy0 - iy).max(0.0));
            cr.rectangle(ix, cy1, iw, (iy + ih - cy1).max(0.0));
            cr.rectangle(ix, cy0, (cx0 - ix).max(0.0), ch);
            cr.rectangle(cx1, cy0, (ix + iw - cx1).max(0.0), ch);
            let _ = cr.fill();

            // Rule-of-thirds dashed guides
            cr.set_line_width(1.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.35);
            cr.set_dash(&[4.0, 4.0], 0.0);
            for k in [1.0 / 3.0, 2.0 / 3.0] {
                cr.move_to(cx0 + cw * k, cy0);
                cr.line_to(cx0 + cw * k, cy1);
                cr.move_to(cx0, cy0 + ch * k);
                cr.line_to(cx1, cy0 + ch * k);
            }
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);

            // Crisp crop border
            cr.set_line_width(2.0);
            cr.set_source_rgba(0.38, 0.65, 0.98, 0.98);
            cr.rectangle(cx0, cy0, cw, ch);
            let _ = cr.stroke();

            // 8 white/blue circular handles
            let xm = cx0 + cw * 0.5;
            let ym = cy0 + ch * 0.5;
            for (hx, hy) in [
                (cx0, cy0),
                (xm, cy0),
                (cx1, cy0),
                (cx1, ym),
                (cx1, cy1),
                (xm, cy1),
                (cx0, cy1),
                (cx0, ym),
            ] {
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                cr.arc(hx, hy, 5.5, 0.0, std::f64::consts::TAU);
                let _ = cr.fill_preserve();
                cr.set_line_width(2.0);
                cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
                let _ = cr.stroke();
            }
        }
    }

    // Color picker magnified loupe
    if s.tool == ToolKind::ColorPicker {
        if let Some(pt) = s.hover_img_pt {
            let ix_p = pt.0.floor() as i32;
            let iy_p = pt.1.floor() as i32;
            if let Some((r, g, b, _)) = sample_pixel(&s.doc.base, ix_p, iy_p) {
                let (wx, wy) = vp.image_to_widget(pt);
                let hex = format_hex(r, g, b);
                let px = (wx + 18.0).min(widget_w - 110.0);
                let py = (wy - 38.0).max(10.0);
                trace_rounded_rect(cr, px, py, 98.0, 28.0, 8.0);
                cr.set_source_rgba(0.08, 0.09, 0.13, 0.92);
                let _ = cr.fill_preserve();
                cr.set_line_width(1.0);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.2);
                let _ = cr.stroke();

                cr.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
                cr.arc(px + 15.0, py + 14.0, 7.0, 0.0, std::f64::consts::TAU);
                let _ = cr.fill_preserve();
                cr.set_line_width(1.2);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
                let _ = cr.stroke();

                cr.select_font_face("Monospace", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
                cr.set_font_size(11.5);
                cr.move_to(px + 28.0, py + 18.0);
                cr.set_source_rgb(0.96, 0.97, 0.99);
                let _ = cr.show_text(&hex);
            }
        }
    }
}

fn draw_checkerboard(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, cell: f64) {
    cr.set_source_rgb(0.16, 0.17, 0.21);
    cr.rectangle(x, y, w, h);
    let _ = cr.fill();
    cr.set_source_rgb(0.22, 0.23, 0.28);
    let cols = (w / cell).ceil() as i32;
    let rows = (h / cell).ceil() as i32;
    for r in 0..rows {
        for c in 0..cols {
            if (r + c) % 2 == 0 {
                cr.rectangle(x + c as f64 * cell, y + r as f64 * cell, cell, cell);
            }
        }
    }
    let _ = cr.fill();
}
