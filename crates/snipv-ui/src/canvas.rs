use crate::icons::{Icon, icon_button};
use crate::render::{
    BorderStyle, bake_redactions, paint_annotation, paint_border, rgba_to_cairo_surface,
    trace_rounded_rect,
};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use snipv_core::{
    Annotation, CropHandle, EditorSession, OcrDocument, RectF, RectI, RgbaBuffer, SnipDocument,
    ToolKind, ViewportTransform, box_blur_region, crop_rgba, format_hex, hit_test_crop_handle,
    pixelate_region, sample_pixel, tool_edits_shapes,
};
use std::cell::RefCell;
use std::rc::Rc;

pub const CANVAS_PADDING: f64 = 28.0;
/// How far a small picture may be enlarged to fill the window.
pub const FILL_MAX_UPSCALE: f64 = 4.0;
const HANDLE_GRAB_PX: f64 = 11.0;

#[derive(Debug, Clone)]
pub struct OcrOverlayState {
    pub doc: OcrDocument,
    pub selected: Vec<usize>,
    pub drag_origin: Option<(f64, f64)>,
    pub drag_rect: Option<RectF>,
}

impl OcrOverlayState {
    pub fn new(doc: OcrDocument) -> Self {
        Self {
            doc,
            selected: Vec::new(),
            drag_origin: None,
            drag_rect: None,
        }
    }

    pub fn selected_text(&self) -> String {
        self.doc.text_for_indices(&self.selected)
    }
}

pub struct CanvasState {
    pub session: EditorSession,
    pub zoom: f64,
    pub pan: (f64, f64),
    pub hover_img_pt: Option<(f64, f64)>,
    pub border: Option<BorderStyle>,
    pub ocr: Option<OcrOverlayState>,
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
            session: EditorSession::new(doc),
            zoom: 1.0,
            pan: (0.0, 0.0),
            hover_img_pt: None,
            border: None,
            ocr: None,
            device_scale: 1.0,
            bake_cache: RefCell::new(None),
        }
    }

    /// Returns the screenshot with all committed blur/pixelate areas applied, reusing the
    /// previous result unless the picture or those areas actually changed.
    pub fn baked(&self) -> Option<(Rc<RgbaBuffer>, cairo::ImageSurface)> {
        let keys = redaction_keys(&self.session.doc.annotations);
        let mut cache = self.bake_cache.borrow_mut();
        if let Some(c) = cache.as_ref() {
            if c.base_rev == self.session.doc.base_rev() && c.redactions == keys {
                return Some((Rc::clone(&c.baked), c.surface.clone()));
            }
        }
        let baked = Rc::new(bake_redactions(
            &self.session.doc.base,
            &self.session.doc.annotations,
            None,
        ));
        let surface = rgba_to_cairo_surface(&baked).ok()?;
        *cache = Some(BakeCache {
            base_rev: self.session.doc.base_rev(),
            redactions: keys,
            baked: Rc::clone(&baked),
            surface: surface.clone(),
        });
        Some((baked, surface))
    }

    pub fn viewport(&self, widget_w: f64, widget_h: f64) -> ViewportTransform {
        let ds = self.device_scale.max(0.25);
        let mut vp = ViewportTransform::compute_with_max_fit(
            self.session.doc.width(),
            self.session.doc.height(),
            widget_w.max(1.0),
            widget_h.max(1.0),
            CANVAS_PADDING,
            self.zoom,
            self.pan,
            // The picture fills the window like in Windows Snipping Tool: a small snip or
            // crop is enlarged (up to FILL_MAX_UPSCALE), a large one is shrunk to fit.
            FILL_MAX_UPSCALE / ds,
        );
        // Nearly true size anyway (within 8 %)? Then show exactly 100 %: perfectly sharp
        // beats a hair bigger.
        let filling = (self.zoom - 1.0).abs() < 1e-6;
        if filling && vp.scale * ds > 1.0 && vp.scale * ds < 1.08 {
            vp = ViewportTransform::compute_with_max_fit(
                self.session.doc.width(),
                self.session.doc.height(),
                widget_w.max(1.0),
                widget_h.max(1.0),
                CANVAS_PADDING,
                self.zoom,
                self.pan,
                1.0 / ds,
            );
        }
        // Snap to the physical pixel grid so a 100 % view is not softened.
        vp.offset_x = (vp.offset_x * ds).round() / ds;
        vp.offset_y = (vp.offset_y * ds).round() / ds;
        vp
    }

    /// Switches between "fill the window" and true size (one picture pixel per screen pixel).
    pub fn toggle_fill_or_actual_size(&mut self, widget_w: f64, widget_h: f64) {
        let filling = (self.zoom - 1.0).abs() < 1e-6;
        self.reset_view();
        if filling {
            let fill_scale = self.viewport(widget_w, widget_h).scale;
            let actual = 1.0 / self.device_scale.max(0.25);
            // Already at true size when filling (picture is as big as the window allows).
            if (fill_scale - actual).abs() > 1e-3 {
                self.zoom = (actual / fill_scale).clamp(MIN_ZOOM, MAX_ZOOM);
            }
        }
    }

    /// True zoom in percent, where 100 means one screenshot pixel per screen pixel.
    pub fn zoom_percent(&self, widget_w: f64, widget_h: f64) -> i32 {
        (self.viewport(widget_w, widget_h).scale * self.device_scale * 100.0).round() as i32
    }

    pub fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        // The picture just changed size or place; the remembered pointer spot no longer
        // matches, so the pen tip must not be drawn there until the pointer moves again.
        self.hover_img_pt = None;
    }

    pub fn is_drawing(&self) -> bool {
        self.session.is_interacting()
    }

    pub fn apply_active_crop(&mut self) -> bool {
        let changed = self.session.apply_active_crop();
        if changed {
            self.reset_view();
        }
        changed
    }
}

#[derive(Clone)]
pub struct CanvasCallbacks {
    pub on_state_changed: Rc<dyn Fn(bool)>,
    pub on_color_picked: Rc<dyn Fn(String)>,
    pub on_crop_changed: Rc<dyn Fn(Option<RectI>)>,
}

enum PendingTextTarget {
    New((f64, f64)),
    Edit(usize),
}

pub struct EditorCanvas {
    pub overlay: gtk::Overlay,
    pub da: gtk::DrawingArea,
    pub state: Rc<RefCell<CanvasState>>,
    commit_text_fn: Rc<dyn Fn()>,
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

        let pending_text: Rc<RefCell<Option<PendingTextTarget>>> = Rc::new(RefCell::new(None));

        // Commit helper (never holds state borrow across callbacks)
        let commit_text_fn: Rc<dyn Fn()> = {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let box_ref = inline_text_box.clone();
            let entry_ref = inline_entry.clone();
            let pending_ref = Rc::clone(&pending_text);
            let cb = callbacks.clone();
            Rc::new(move || {
                let target = pending_ref.borrow_mut().take();
                let txt = entry_ref.text().to_string();
                box_ref.set_visible(false);
                let Some(target) = target else {
                    return;
                };
                let changed = {
                    let mut s = st.borrow_mut();
                    match target {
                        PendingTextTarget::New(pt) => {
                            if txt.trim().is_empty() {
                                false
                            } else {
                                let color = s.session.pen_color;
                                let font_size = s.session.font_size;
                                s.session.doc.push_annotation(Annotation::Text {
                                    pos: pt,
                                    text: txt,
                                    color,
                                    font_size,
                                    pill_bg: true,
                                });
                                true
                            }
                        }
                        PendingTextTarget::Edit(idx) => s.session.doc.update_text(idx, txt),
                    }
                };
                if changed {
                    da_ref.queue_draw();
                    (cb.on_state_changed)(true);
                }
            })
        };

        // Wire inline text actions
        {
            let c1 = Rc::clone(&commit_text_fn);
            inline_entry.connect_activate(move |_| c1());
            let c2 = Rc::clone(&commit_text_fn);
            inline_ok.connect_clicked(move |_| c2());
            let box_cancel = inline_text_box.clone();
            let pending_cancel = Rc::clone(&pending_text);
            let da_cancel = da.clone();
            inline_cancel.connect_clicked(move |_| {
                *pending_cancel.borrow_mut() = None;
                box_cancel.set_visible(false);
                da_cancel.grab_focus();
            });
            let box_esc = inline_text_box.clone();
            let pending_esc = Rc::clone(&pending_text);
            let da_esc = da.clone();
            let ek = gtk::EventControllerKey::new();
            ek.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    *pending_esc.borrow_mut() = None;
                    box_esc.set_visible(false);
                    da_esc.grab_focus();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            inline_entry.add_controller(ek);
        }

        let canvas = Rc::new(Self {
            overlay,
            da: da.clone(),
            state: Rc::clone(&state),
            commit_text_fn: Rc::clone(&commit_text_fn),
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

        // Motion tracking (for ColorPicker loupe, pen tip, shape & crop cursor hints)
        let motion = gtk::EventControllerMotion::new();
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            motion.connect_motion(move |_, x, y| {
                let (cursor_name, redraw) = {
                    let mut s = st.borrow_mut();
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((x, y));
                    s.hover_img_pt = Some(img_pt);

                    if s.session.tool == ToolKind::Crop {
                        let cursor = s.session.crop_rect.map(|crop| {
                            let h = hit_test_crop_handle(crop, img_pt, 10.0 / vp.scale);
                            cursor_for_handle(h)
                        });
                        (cursor, false)
                    } else if matches!(
                        s.session.tool,
                        ToolKind::ColorPicker | ToolKind::Pen | ToolKind::Highlighter
                    ) {
                        (None, true)
                    } else if tool_edits_shapes(s.session.tool) {
                        let over = s
                            .session
                            .hit_selected_handle(img_pt, HANDLE_GRAB_PX / vp.scale)
                            .is_some();
                        let c = if over {
                            "move"
                        } else {
                            cursor_for_tool(s.session.tool)
                        };
                        (Some(c), false)
                    } else {
                        (None, false)
                    }
                };
                if let Some(name) = cursor_name {
                    da_ref.set_cursor_from_name(Some(name));
                }
                if redraw {
                    da_ref.queue_draw();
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

        // Primary drag interaction (delegated to EditorSession; borrows always dropped before GTK calls)
        let drag_start_widget: Rc<RefCell<(f64, f64)>> = Rc::new(RefCell::new((0.0, 0.0)));
        let drag_click_count: Rc<RefCell<i32>> = Rc::new(RefCell::new(1));
        let click_tracker = gtk::GestureClick::new();
        click_tracker.set_button(gdk::BUTTON_PRIMARY);
        {
            let cc = Rc::clone(&drag_click_count);
            click_tracker.connect_pressed(move |_, n_press, _, _| {
                *cc.borrow_mut() = n_press;
            });
        }
        da.add_controller(click_tracker);

        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let w_start = Rc::clone(&drag_start_widget);
            let cc = Rc::clone(&drag_click_count);
            let box_ref = inline_text_box.clone();
            let entry_ref = inline_entry.clone();
            let pending_ref = Rc::clone(&pending_text);
            let commit_fn = Rc::clone(&commit_text_fn);
            let cb = callbacks.clone();

            drag.connect_drag_begin(move |g, x, y| {
                // Commit any open text box before handling the new click
                if pending_ref.borrow().is_some() {
                    commit_fn();
                }
                da_ref.grab_focus();
                *w_start.borrow_mut() = (x, y);
                let shift = g
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let n_press = *cc.borrow();

                let (res, is_select_tool, color_picker_override, box_pos, ocr_handled) = {
                    let mut s = st.borrow_mut();
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((x, y));
                    let clamped = s.session.clamp_pt(img_pt);

                    if let Some(ocr) = s.ocr.as_mut() {
                        ocr.drag_origin = Some(clamped);
                        ocr.drag_rect = None;
                        ocr.selected = ocr.doc.word_at(clamped).into_iter().collect();
                        (
                            snipv_core::PointerEventResult {
                                needs_redraw: true,
                                ..Default::default()
                            },
                            false,
                            None,
                            (x, y),
                            true,
                        )
                    } else {
                        let handle_tol = if s.session.tool == ToolKind::Crop {
                            12.0 / vp.scale
                        } else {
                            HANDLE_GRAB_PX / vp.scale
                        };
                        let hit_tol = 8.0 / vp.scale;
                        let mut res = s
                            .session
                            .pointer_down(img_pt, shift, handle_tol, hit_tol, n_press);
                        // For ColorPicker privacy, sample from the baked (blurred/pixelated) buffer
                        let mut picked = None;
                        if s.session.tool == ToolKind::ColorPicker
                            && s.session.doc.width() > 0
                            && s.session.doc.height() > 0
                        {
                            let sx = (clamped.0.floor() as i32)
                                .clamp(0, s.session.doc.width() as i32 - 1);
                            let sy = (clamped.1.floor() as i32)
                                .clamp(0, s.session.doc.height() as i32 - 1);
                            if let Some((baked, _)) = s.baked() {
                                if let Some((r, g, b, _)) = sample_pixel(&baked, sx, sy) {
                                    picked = Some(format_hex(r, g, b));
                                }
                            }
                            res.picked_color = None;
                        }
                        let wx_pos = if let Some((_, pos, _)) = &res.edit_text_at {
                            vp.image_to_widget(*pos)
                        } else {
                            (x, y)
                        };
                        (res, s.session.tool == ToolKind::Select, picked, wx_pos, false)
                    }
                };

                if ocr_handled {
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return;
                }

                if let Some(hex) = color_picker_override {
                    (cb.on_color_picked)(hex);
                } else if let Some(hex) = res.picked_color {
                    (cb.on_color_picked)(hex);
                }
                if let Some((idx, _pos, existing)) = res.edit_text_at {
                    *pending_ref.borrow_mut() = Some(PendingTextTarget::Edit(idx));
                    box_ref.set_margin_start(
                        (box_pos.0 as i32).clamp(8, (da_ref.width() - 260).max(8)),
                    );
                    box_ref.set_margin_top(
                        (box_pos.1 as i32).clamp(8, (da_ref.height() - 48).max(8)),
                    );
                    entry_ref.set_text(&existing);
                    box_ref.set_visible(true);
                    entry_ref.grab_focus();
                    // Continue typing at the end instead of replacing the whole label.
                    entry_ref.select_region(-1, -1);
                } else if let Some(pt) = res.open_text_at {
                    *pending_ref.borrow_mut() = Some(PendingTextTarget::New(pt));
                    box_ref.set_margin_start(
                        (x as i32).clamp(8, (da_ref.width() - 260).max(8)),
                    );
                    box_ref.set_margin_top(
                        (y as i32).clamp(8, (da_ref.height() - 48).max(8)),
                    );
                    entry_ref.set_text("");
                    box_ref.set_visible(true);
                    entry_ref.grab_focus();
                }
                if res.needs_redraw {
                    da_ref.queue_draw();
                }
                if res.modified || is_select_tool {
                    (cb.on_state_changed)(res.modified);
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let w_start = Rc::clone(&drag_start_widget);
            let cb = callbacks.clone();

            drag.connect_drag_update(move |g, dx, dy| {
                let shift = g
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let (wx, wy) = {
                    let s = *w_start.borrow();
                    (s.0 + dx, s.1 + dy)
                };
                let (res, ocr_updated) = {
                    let mut s = st.borrow_mut();
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((wx, wy));
                    let clamped = s.session.clamp_pt(img_pt);
                    s.hover_img_pt = Some(clamped);
                    if let Some(ocr) = s.ocr.as_mut() {
                        if let Some(orig) = ocr.drag_origin {
                            let r = RectF::from_points(orig.0, orig.1, clamped.0, clamped.1);
                            ocr.drag_rect = Some(r);
                            ocr.selected = ocr.doc.words_in_rect(r);
                        }
                        (snipv_core::PointerEventResult::default(), true)
                    } else {
                        let hit_tol = 8.0 / vp.scale;
                        (s.session.pointer_move(img_pt, shift, hit_tol), false)
                    }
                };
                if ocr_updated {
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return;
                }
                if res.needs_redraw {
                    da_ref.queue_draw();
                }
                if let Some(crop) = res.crop_changed {
                    (cb.on_crop_changed)(Some(crop));
                }
                if res.modified {
                    (cb.on_state_changed)(true);
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let cb = callbacks.clone();

            drag.connect_drag_end(move |_, _, _| {
                let (res, ocr_done) = {
                    let mut s = st.borrow_mut();
                    if let Some(ocr) = s.ocr.as_mut() {
                        ocr.drag_origin = None;
                        ocr.drag_rect = None;
                        (snipv_core::PointerEventResult::default(), true)
                    } else {
                        (s.session.pointer_up(), false)
                    }
                };
                if ocr_done {
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return;
                }
                if res.needs_redraw {
                    da_ref.queue_draw();
                }
                if res.modified {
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

        // Ctrl+Scroll zoom & plain scroll pan
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let cb = callbacks.clone();
            scroll.connect_scroll(move |ctrl, _dx, dy| {
                let mods = ctrl.current_event_state();
                if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                    {
                        let mut s = st.borrow_mut();
                        let factor = if dy < 0.0 { 1.12 } else { 1.0 / 1.12 };
                        s.zoom = (s.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
                        if s.zoom <= 1.0 {
                            s.pan = (0.0, 0.0);
                        }
                    }
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return glib::Propagation::Stop;
                }
                let pan_moved = {
                    let mut s = st.borrow_mut();
                    if s.zoom > 1.0 {
                        let step = 48.0;
                        if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                            s.pan.0 -= dy * step;
                        } else {
                            s.pan.0 -= _dx * step;
                            s.pan.1 -= dy * step;
                        }
                        true
                    } else {
                        false
                    }
                };
                if pan_moved {
                    da_ref.queue_draw();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        da.add_controller(scroll);

        canvas
    }

    pub fn commit_pending_text(&self) {
        (self.commit_text_fn)();
    }

    pub fn set_tool(&self, tool: ToolKind) {
        self.commit_pending_text();
        self.state.borrow_mut().session.set_tool(tool);
        self.da.set_cursor_from_name(Some(cursor_for_tool(tool)));
        self.da.queue_draw();
    }

    pub fn queue_draw(&self) {
        self.da.queue_draw();
    }

    pub fn zoom_by(&self, factor: f64) {
        {
            let mut s = self.state.borrow_mut();
            s.zoom = (s.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
            if s.zoom <= 1.0 {
                s.pan = (0.0, 0.0);
            }
        }
        self.da.queue_draw();
    }

    pub fn zoom_percent(&self) -> i32 {
        self.state
            .borrow()
            .zoom_percent(self.da.width() as f64, self.da.height() as f64)
    }
}

fn cursor_for_tool(tool: ToolKind) -> &'static str {
    match tool {
        ToolKind::Select => "default",
        ToolKind::Text => "text",
        ToolKind::Eraser => "cell",
        ToolKind::Pen | ToolKind::Highlighter => "none",
        _ => "crosshair",
    }
}

const MIN_ZOOM: f64 = 0.2;
const MAX_ZOOM: f64 = 8.0;

fn viewport_for(s: &CanvasState, da: &gtk::DrawingArea) -> ViewportTransform {
    s.viewport(da.width() as f64, da.height() as f64)
}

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

    // Soft drop shadow behind the photo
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
    draw_checkerboard(cr, ix, iy, iw, ih, 10.0);

    let baked_pair = s.baked();
    if let Some((baked, surf)) = &baked_pair {
        let _ = cr.save();
        cr.translate(ix, iy);
        cr.scale(vp.scale, vp.scale);
        let _ = cr.set_source_surface(surf, 0.0, 0.0);
        if vp.scale * s.device_scale > 4.0 {
            // Zoomed far in: show honest, sharp pixels instead of a smeared picture.
            cr.source().set_filter(cairo::Filter::Nearest);
        }
        let _ = cr.paint();
        if let Some(prev) = &s.session.preview {
            if let Some((patch, r)) = live_redaction_patch(baked, prev) {
                if let Ok(psurf) = rgba_to_cairo_surface(&patch) {
                    let _ = cr.set_source_surface(&psurf, r.x as f64, r.y as f64);
                    cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                    let _ = cr.fill();
                }
                cr.set_line_width(1.0 / vp.scale);
                cr.set_dash(&[4.0 / vp.scale, 3.0 / vp.scale], 0.0);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
                cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
            }
        }
        for (idx, ann) in s.session.doc.annotations.iter().enumerate() {
            let show_sel = s.session.tool == ToolKind::Select
                && s.session.doc.selected == Some(idx)
                && ann.handles().is_empty();
            let _ = paint_annotation(cr, ann, show_sel, Some(baked));
        }
        if let Some(prev) = &s.session.preview {
            let _ = paint_annotation(cr, prev, false, Some(baked));
        }
        if let Some(border) = s.border {
            paint_border(
                cr,
                s.session.doc.width() as f64,
                s.session.doc.height() as f64,
                border,
            );
        }
        if let Some(ocr) = &s.ocr {
            for (i, w) in ocr.doc.words.iter().enumerate() {
                let is_sel = ocr.selected.contains(&i);
                trace_rounded_rect(
                    cr,
                    w.rect.x - 2.0,
                    w.rect.y - 2.0,
                    w.rect.w + 4.0,
                    w.rect.h + 4.0,
                    4.0,
                );
                if is_sel {
                    cr.set_source_rgba(0.24, 0.49, 0.94, 0.36);
                    let _ = cr.fill_preserve();
                    cr.set_line_width(1.5 / vp.scale.max(0.5));
                    cr.set_source_rgba(0.24, 0.49, 0.94, 0.92);
                    let _ = cr.stroke();
                } else {
                    cr.set_source_rgba(0.24, 0.49, 0.94, 0.14);
                    let _ = cr.fill_preserve();
                    cr.set_line_width(1.0 / vp.scale.max(0.5));
                    cr.set_source_rgba(0.24, 0.49, 0.94, 0.42);
                    let _ = cr.stroke();
                }
            }
            if let Some(dr) = ocr.drag_rect {
                cr.set_source_rgba(0.24, 0.49, 0.94, 0.14);
                cr.rectangle(dr.x, dr.y, dr.w, dr.h);
                let _ = cr.fill_preserve();
                cr.set_line_width(1.5 / vp.scale.max(0.5));
                cr.set_source_rgba(0.24, 0.49, 0.94, 0.85);
                let _ = cr.stroke();
            }
        }
        let _ = cr.restore();
    }
    let _ = cr.restore();

    // Hairline around the photo
    cr.set_line_width(1.0);
    cr.set_source_rgba(0.5, 0.5, 0.55, 0.35);
    cr.rectangle(ix - 0.5, iy - 0.5, iw + 1.0, ih + 1.0);
    let _ = cr.stroke();

    // Grab-handles on the selected shape
    for (hx, hy) in s.session.visible_handles() {
        let (wx, wy) = vp.image_to_widget((hx, hy));
        cr.arc(wx, wy, 5.5, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        cr.set_line_width(2.0);
        cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
        let _ = cr.stroke();
    }

    // Pen / highlighter tip
    if matches!(s.session.tool, ToolKind::Pen | ToolKind::Highlighter) {
        if let Some(pt) = s.hover_img_pt {
            let (wx, wy) = vp.image_to_widget(pt);
            let (color, width, alpha) = if s.session.tool == ToolKind::Pen {
                (s.session.pen_color, s.session.pen_width, 1.0)
            } else {
                (s.session.highlighter_color, s.session.highlighter_width, 0.55)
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

    // Active crop overlay with 8 Windows-style handles & crisp rule-of-thirds guides
    if s.session.tool == ToolKind::Crop {
        if let Some(crop) = s.session.crop_rect {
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

            // Rule-of-thirds dashed guides (dark halo + light line = crisp on white AND dark pictures)
            for (lw, rgba) in [(2.0, (0.0, 0.0, 0.0, 0.24)), (1.0, (1.0, 1.0, 1.0, 0.58))] {
                cr.set_line_width(lw);
                cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
                cr.set_dash(&[4.0, 4.0], 0.0);
                for k in [1.0 / 3.0, 2.0 / 3.0] {
                    cr.move_to(cx0 + cw * k, cy0);
                    cr.line_to(cx0 + cw * k, cy1);
                    cr.move_to(cx0, cy0 + ch * k);
                    cr.line_to(cx1, cy0 + ch * k);
                }
                let _ = cr.stroke();
            }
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

    // Color picker magnified loupe (sampled from baked pixels so hidden areas stay hidden)
    if s.session.tool == ToolKind::ColorPicker {
        if let Some(pt) = s.hover_img_pt {
            if s.session.doc.width() > 0 && s.session.doc.height() > 0 {
                let ix_p = (pt.0.floor() as i32).clamp(0, s.session.doc.width() as i32 - 1);
                let iy_p = (pt.1.floor() as i32).clamp(0, s.session.doc.height() as i32 - 1);
                let sample = baked_pair
                    .as_ref()
                    .and_then(|(b, _)| sample_pixel(b, ix_p, iy_p))
                    .or_else(|| sample_pixel(&s.session.doc.base, ix_p, iy_p));
                if let Some((r, g, b, _)) = sample {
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

                    cr.select_font_face(
                        "Monospace",
                        cairo::FontSlant::Normal,
                        cairo::FontWeight::Bold,
                    );
                    cr.set_font_size(11.5);
                    cr.move_to(px + 28.0, py + 18.0);
                    cr.set_source_rgb(0.96, 0.97, 0.99);
                    let _ = cr.show_text(&hex);
                }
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
