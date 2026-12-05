use crate::render::{
    BorderStyle, bake_redactions, paint_annotation, paint_border, paint_text,
    rgba_to_cairo_surface, trace_rounded_rect,
};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use snipv_core::{
    Annotation, Color, CropHandle, EditorSession, OcrDocument, RectF, RectI, RgbaBuffer,
    SnipDocument, ToolKind, ViewportTransform, box_blur_region, crop_rgba, format_hex,
    hit_test_crop_handle, pixelate_region, sample_pixel, tool_edits_shapes,
};
use std::cell::{Cell, RefCell};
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextEditTarget {
    New,
    Edit(usize),
}

pub struct ActiveTextEdit {
    pub target: TextEditTarget,
    pub pos: (f64, f64),
    pub color: Color,
    pub font_size: f64,
    pub pill_bg: bool,
    pub text: String,
    pub cursor_char: usize,
    pub selection: Option<(usize, usize)>,
    pub caret_visible: bool,
}

pub struct CanvasState {
    pub session: EditorSession,
    pub zoom: f64,
    pub pan: (f64, f64),
    pub hover_img_pt: Option<(f64, f64)>,
    pub border: Option<BorderStyle>,
    pub ocr: Option<OcrOverlayState>,
    pub active_text: Option<ActiveTextEdit>,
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
            active_text: None,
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

pub struct EditorCanvas {
    pub overlay: gtk::Overlay,
    pub da: gtk::DrawingArea,
    pub state: Rc<RefCell<CanvasState>>,
    commit_text_fn: Rc<dyn Fn()>,
    text_view: gtk::TextView,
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

        // Hidden single-widget IME / multi-line keyboard engine; all visuals (text,
        // selection highlight, blinking caret) are painted directly onto the picture.
        let text_view = gtk::TextView::new();
        text_view.add_css_class("hidden-text-input");
        text_view.set_opacity(0.0);
        text_view.set_can_target(false);
        text_view.set_focusable(true);
        text_view.set_size_request(1, 1);
        text_view.set_halign(gtk::Align::Start);
        text_view.set_valign(gtk::Align::Start);
        text_view.set_visible(false);
        let text_buf = text_view.buffer();
        text_buf.set_enable_undo(true);
        overlay.add_overlay(&text_view);

        let suppress_sync = Rc::new(Cell::new(false));
        let blink_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

        let stop_blink = {
            let bt = Rc::clone(&blink_timer);
            Rc::new(move || {
                if let Some(id) = bt.borrow_mut().take() {
                    id.remove();
                }
            })
        };
        let start_blink = {
            let bt = Rc::clone(&blink_timer);
            let st = Rc::clone(&state);
            let da_weak = da.downgrade();
            Rc::new(move || {
                if let Some(id) = bt.borrow_mut().take() {
                    id.remove();
                }
                let bt_inner = Rc::clone(&bt);
                let st_inner = Rc::clone(&st);
                let da_w = da_weak.clone();
                let id = glib::timeout_add_local(std::time::Duration::from_millis(530), move || {
                    let Some(da_up) = da_w.upgrade() else {
                        *bt_inner.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    };
                    let keep_going = {
                        let mut s = st_inner.borrow_mut();
                        if let Some(edit) = s.active_text.as_mut() {
                            edit.caret_visible = !edit.caret_visible;
                            true
                        } else {
                            false
                        }
                    };
                    if keep_going {
                        da_up.queue_draw();
                        glib::ControlFlow::Continue
                    } else {
                        *bt_inner.borrow_mut() = None;
                        glib::ControlFlow::Break
                    }
                });
                *bt.borrow_mut() = Some(id);
            })
        };

        {
            let sb = Rc::clone(&stop_blink);
            da.connect_destroy(move |_| sb());
        }

        // Sync live TextBuffer edits / cursor moves / selections directly into ActiveTextEdit.
        let sync_from_buf = {
            let st = Rc::clone(&state);
            let tb = text_buf.clone();
            let da_ref = da.clone();
            let sup = Rc::clone(&suppress_sync);
            Rc::new(move || {
                if sup.get() {
                    return;
                }
                let txt = tb.text(&tb.start_iter(), &tb.end_iter(), false).to_string();
                let ins = tb.get_insert();
                let cursor_char = tb.iter_at_mark(&ins).offset().max(0) as usize;
                let selection = tb.selection_bounds().map(|(a, b)| {
                    let oa = a.offset().max(0) as usize;
                    let ob = b.offset().max(0) as usize;
                    (oa.min(ob), oa.max(ob))
                });
                let drew = {
                    let mut s = st.borrow_mut();
                    if let Some(edit) = s.active_text.as_mut() {
                        edit.text = txt;
                        edit.cursor_char = cursor_char;
                        edit.selection = selection;
                        edit.caret_visible = true;
                        true
                    } else {
                        false
                    }
                };
                if drew {
                    da_ref.queue_draw();
                }
            })
        };
        {
            let sf = Rc::clone(&sync_from_buf);
            text_buf.connect_changed(move |_| sf());
            let sf2 = Rc::clone(&sync_from_buf);
            text_buf.connect_mark_set(move |_, _, _| sf2());
        }

        // Commit helper (never holds state borrow across callbacks)
        let commit_text_fn: Rc<dyn Fn()> = {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let sup = Rc::clone(&suppress_sync);
            let sb = Rc::clone(&stop_blink);
            let cb = callbacks.clone();
            Rc::new(move || {
                sb();
                let edit = st.borrow_mut().active_text.take();
                sup.set(true);
                tb_ref.set_text("");
                sup.set(false);
                tv_ref.set_visible(false);
                let Some(edit) = edit else {
                    return;
                };
                let changed = {
                    let mut s = st.borrow_mut();
                    match edit.target {
                        TextEditTarget::New => {
                            if edit.text.trim().is_empty() {
                                false
                            } else {
                                s.session.doc.push_annotation(Annotation::Text {
                                    pos: edit.pos,
                                    text: edit.text,
                                    color: edit.color,
                                    font_size: edit.font_size,
                                    pill_bg: edit.pill_bg,
                                });
                                true
                            }
                        }
                        TextEditTarget::Edit(idx) => s.session.doc.update_text_with_style(
                            idx,
                            edit.text,
                            edit.color,
                            edit.font_size,
                            edit.pill_bg,
                        ),
                    }
                };
                da_ref.queue_draw();
                if changed {
                    (cb.on_state_changed)(true);
                }
            })
        };

        // Capture-phase Enter (commit) / Shift+Enter (newline) / Esc (cancel) on hidden TextView.
        {
            let ek = gtk::EventControllerKey::new();
            ek.set_propagation_phase(gtk::PropagationPhase::Capture);
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let sup = Rc::clone(&suppress_sync);
            let sb = Rc::clone(&stop_blink);
            let c_fn = Rc::clone(&commit_text_fn);
            ek.connect_key_pressed(move |_, key, _, mods| {
                if !st.borrow().active_text.is_some() {
                    return glib::Propagation::Proceed;
                }
                let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                if (key == gdk::Key::Return || key == gdk::Key::KP_Enter) && !shift {
                    c_fn();
                    da_ref.grab_focus();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Escape {
                    sb();
                    st.borrow_mut().active_text = None;
                    sup.set(true);
                    tb_ref.set_text("");
                    sup.set(false);
                    tv_ref.set_visible(false);
                    da_ref.grab_focus();
                    da_ref.queue_draw();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            text_view.add_controller(ek);
        }

        let canvas = Rc::new(Self {
            overlay,
            da: da.clone(),
            state: Rc::clone(&state),
            commit_text_fn: Rc::clone(&commit_text_fn),
            text_view: text_view.clone(),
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
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let sup = Rc::clone(&suppress_sync);
            let sb = Rc::clone(&start_blink);
            let commit_fn = Rc::clone(&commit_text_fn);
            let cb = callbacks.clone();

            drag.connect_drag_begin(move |g, x, y| {
                // Commit any active live text before handling the new click.
                let was_editing = st.borrow().active_text.is_some();
                if was_editing {
                    commit_fn();
                }
                da_ref.grab_focus();
                *w_start.borrow_mut() = (x, y);
                let shift = g
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let n_press = *cc.borrow();

                let (res, is_select_tool, color_picker_override, text_edit_init, ocr_handled) = {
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
                            None,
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
                        // If the user clicked on empty space just to finish typing, stop cleanly
                        // instead of immediately opening a new empty cursor there.
                        if was_editing
                            && s.session.tool == ToolKind::Text
                            && res.edit_text_at.is_none()
                        {
                            res.open_text_at = None;
                        }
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

                        let init_edit = if let Some((idx, pos, existing)) = res.edit_text_at.take() {
                            let (c, f, p) = match s.session.doc.annotations.get(idx) {
                                Some(Annotation::Text { color, font_size, pill_bg, .. }) => {
                                    (*color, *font_size, *pill_bg)
                                }
                                _ => (s.session.pen_color, s.session.font_size, s.session.text_pill_bg),
                            };
                            s.session.pen_color = c;
                            s.session.font_size = f;
                            s.session.text_pill_bg = p;
                            let char_len = existing.chars().count();
                            let wpos = vp.image_to_widget(pos);
                            s.active_text = Some(ActiveTextEdit {
                                target: TextEditTarget::Edit(idx),
                                pos,
                                color: c,
                                font_size: f,
                                pill_bg: p,
                                text: existing.clone(),
                                cursor_char: char_len,
                                selection: None,
                                caret_visible: true,
                            });
                            res.needs_redraw = true;
                            Some((existing, wpos))
                        } else if let Some(pt) = res.open_text_at.take() {
                            let f = s.session.font_size;
                            let c = s.session.pen_color;
                            let p = s.session.text_pill_bg;
                            let pos = (pt.0, (pt.1 - f * 0.45).max(0.0));
                            let wpos = vp.image_to_widget(pos);
                            s.active_text = Some(ActiveTextEdit {
                                target: TextEditTarget::New,
                                pos,
                                color: c,
                                font_size: f,
                                pill_bg: p,
                                text: String::new(),
                                cursor_char: 0,
                                selection: None,
                                caret_visible: true,
                            });
                            res.needs_redraw = true;
                            Some((String::new(), wpos))
                        } else {
                            None
                        };

                        (res, s.session.tool == ToolKind::Select, picked, init_edit, false)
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
                if let Some((initial, wpos)) = text_edit_init {
                    tv_ref.set_margin_start(
                        (wpos.0 as i32).clamp(4, (da_ref.width() - 8).max(4)),
                    );
                    tv_ref.set_margin_top(
                        (wpos.1 as i32).clamp(4, (da_ref.height() - 8).max(4)),
                    );
                    sup.set(true);
                    tb_ref.set_text(&initial);
                    let end = tb_ref.end_iter();
                    tb_ref.place_cursor(&end);
                    sup.set(false);
                    tv_ref.set_visible(true);
                    tv_ref.grab_focus();
                    sb();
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

    pub fn update_active_text_style(&self) {
        let updated = {
            let mut s = self.state.borrow_mut();
            let c = s.session.pen_color;
            let f = s.session.font_size;
            let p = s.session.text_pill_bg;
            if let Some(edit) = s.active_text.as_mut() {
                edit.color = c;
                edit.font_size = f;
                edit.pill_bg = p;
                true
            } else {
                false
            }
        };
        if updated {
            self.da.queue_draw();
        }
    }

    pub fn refocus_active_text(&self) {
        if self.state.borrow().active_text.is_some() {
            self.text_view.grab_focus();
        }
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
            if matches!(&s.active_text, Some(edit) if edit.target == TextEditTarget::Edit(idx)) {
                continue;
            }
            let show_sel = s.session.tool == ToolKind::Select
                && s.session.doc.selected == Some(idx)
                && ann.handles().is_empty();
            let _ = paint_annotation(cr, ann, show_sel, Some(baked));
        }
        if let Some(prev) = &s.session.preview {
            let _ = paint_annotation(cr, prev, false, Some(baked));
        }
        if let Some(edit) = &s.active_text {
            draw_live_text_overlay(cr, edit, vp.scale);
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

fn line_char_advance(cr: &cairo::Context, line: &str, char_count: usize) -> f64 {
    if char_count == 0 || line.is_empty() {
        return 0.0;
    }
    let prefix: String = line.chars().take(char_count).collect();
    cr.text_extents(&prefix)
        .map(|e| e.x_advance())
        .unwrap_or(0.0)
}

fn draw_live_text_overlay(cr: &cairo::Context, edit: &ActiveTextEdit, vp_scale: f64) {
    let _ = cr.save();
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(edit.font_size);
    let line_h = edit.font_size * 1.32;
    let inv = 1.0 / vp_scale.max(0.25);

    // Paint text selection highlight per line before the glyphs so ink stays crisp on top.
    if let Some((sa, sb)) = edit.selection {
        if sa < sb {
            let mut offset = 0usize;
            for (i, line) in edit.text.split('\n').enumerate() {
                let len = line.chars().count();
                let line_start = offset;
                let line_end = offset + len;
                if sb > line_start && sa <= line_end {
                    let a = sa.saturating_sub(line_start).min(len);
                    let b = (sb.saturating_sub(line_start)).min(len);
                    let x0 = edit.pos.0 + line_char_advance(cr, line, a);
                    let mut x1 = edit.pos.0 + line_char_advance(cr, line, b);
                    if sb > line_end {
                        x1 = x1.max(x0 + edit.font_size * 0.35);
                    }
                    if x1 > x0 {
                        let y0 = edit.pos.1 + (i as f64) * line_h + edit.font_size * 0.06;
                        trace_rounded_rect(cr, x0, y0, x1 - x0, edit.font_size * 1.12, 3.0);
                        cr.set_source_rgba(0.24, 0.53, 0.98, 0.32);
                        let _ = cr.fill();
                    }
                }
                offset = line_end + 1;
            }
        }
    }

    paint_text(
        cr,
        edit.pos,
        &edit.text,
        edit.color,
        edit.font_size,
        edit.pill_bg,
    );

    if edit.caret_visible {
        let mut offset = 0usize;
        for (i, line) in edit.text.split('\n').enumerate() {
            let len = line.chars().count();
            let line_start = offset;
            let line_end = offset + len;
            if edit.cursor_char >= line_start && edit.cursor_char <= line_end {
                let cx = edit.pos.0 + line_char_advance(cr, line, edit.cursor_char - line_start);
                let top = edit.pos.1 + (i as f64) * line_h + edit.font_size * 0.08;
                let bot = top + edit.font_size * 1.05;
                let lum = 0.299 * edit.color.r + 0.587 * edit.color.g + 0.114 * edit.color.b;
                let halo = if lum < 0.22 {
                    (1.0, 1.0, 1.0, 0.5)
                } else {
                    (0.0, 0.0, 0.0, 0.45)
                };
                cr.set_line_cap(cairo::LineCap::Round);
                cr.set_line_width((3.4 * inv).max(2.0));
                cr.set_source_rgba(halo.0, halo.1, halo.2, halo.3);
                cr.move_to(cx, top);
                cr.line_to(cx, bot);
                let _ = cr.stroke();

                cr.set_line_width((1.8 * inv).max(1.2));
                cr.set_source_rgba(edit.color.r, edit.color.g, edit.color.b, 1.0);
                cr.move_to(cx, top);
                cr.line_to(cx, bot);
                let _ = cr.stroke();
                break;
            }
            offset = line_end + 1;
        }
    }
    let _ = cr.restore();
}
