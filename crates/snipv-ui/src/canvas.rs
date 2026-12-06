use crate::render::{
    BorderStyle, TEXT_PAD_X, TEXT_PAD_Y, bake_redactions, measure_text_box_detached,
    paint_annotation, paint_border, paint_text, rgba_to_cairo_surface, text_char_index_at,
    trace_rounded_rect, word_bounds_at,
};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use snipv_core::{
    Annotation, Color, CropHandle, EditorSession, OcrDocument, RectF, RectI, RgbaBuffer,
    SnipDocument, ToolKind, ViewportTransform, box_blur_region, clamp_safe, crop_rgba, format_hex,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextBoxZone {
    Outside,
    Inside,
    Border,
    Corner(usize),
}

#[derive(Clone, Copy)]
enum TextBoxDrag {
    None,
    Moving {
        start_img_pt: (f64, f64),
        start_pos: (f64, f64),
    },
    Resizing {
        corner: usize,
        start_frame: RectF,
        start_font_size: f64,
    },
    Selecting {
        anchor_char: usize,
    },
    SelectResizingText {
        idx: usize,
        corner: usize,
        start_frame: RectF,
        start_font_size: f64,
        pushed_undo: bool,
    },
}

pub struct CanvasState {
    pub session: EditorSession,
    pub zoom: f64,
    pub pan: (f64, f64),
    pub hover_img_pt: Option<(f64, f64)>,
    pub border: Option<BorderStyle>,
    pub ocr: Option<OcrOverlayState>,
    pub active_text: Option<ActiveTextEdit>,
    hovered_text_idx: Option<usize>,
    text_drag: TextBoxDrag,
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
            hovered_text_idx: None,
            text_drag: TextBoxDrag::None,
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
                let edit = {
                    let mut s = st.borrow_mut();
                    s.text_drag = TextBoxDrag::None;
                    s.hovered_text_idx = None;
                    s.active_text.take()
                };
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
                        TextEditTarget::Edit(idx) => s.session.doc.update_text_full(
                            idx,
                            edit.pos,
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
                    {
                        let mut s = st.borrow_mut();
                        s.active_text = None;
                        s.text_drag = TextBoxDrag::None;
                    }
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

        // Motion tracking (for ColorPicker loupe, pen tip, shape, text layer & crop cursor hints)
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

                    let prev_hover = s.hovered_text_idx;
                    let mut next_hover = None;

                    let cursor = if !matches!(s.text_drag, TextBoxDrag::None) {
                        None
                    } else if let Some(edit) = &s.active_text {
                        let frame = measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
                        let zone = hit_text_frame(frame, img_pt, vp.scale);
                        Some(match zone {
                            TextBoxZone::Outside => {
                                if let Some(idx) = hit_dormant_text(
                                    &s.session.doc.annotations,
                                    img_pt,
                                    4.0 / vp.scale,
                                ) {
                                    if !matches!(edit.target, TextEditTarget::Edit(ei) if ei == idx)
                                    {
                                        next_hover = Some(idx);
                                    }
                                }
                                if next_hover.is_some() {
                                    "text"
                                } else {
                                    "default"
                                }
                            }
                            _ => cursor_for_text_zone(zone, "text"),
                        })
                    } else if s.ocr.is_some() {
                        None
                    } else if s.session.tool == ToolKind::Crop {
                        s.session.crop_rect.map(|crop| {
                            let h = hit_test_crop_handle(crop, img_pt, 10.0 / vp.scale);
                            cursor_for_handle(h)
                        })
                    } else if matches!(
                        s.session.tool,
                        ToolKind::ColorPicker | ToolKind::Pen | ToolKind::Highlighter
                    ) {
                        None
                    } else if s.session.tool == ToolKind::Text {
                        next_hover =
                            hit_dormant_text(&s.session.doc.annotations, img_pt, 4.0 / vp.scale);
                        Some("text")
                    } else if s.session.tool == ToolKind::Select {
                        let corner_cursor = s.session.doc.selected.and_then(|idx| {
                            match s.session.doc.annotations.get(idx) {
                                Some(Annotation::Text { pos, text, font_size, .. }) => {
                                    let frame = measure_text_box_detached(*pos, text, *font_size);
                                    match hit_text_frame(frame, img_pt, vp.scale) {
                                        TextBoxZone::Corner(c) => {
                                            Some(cursor_for_text_zone(TextBoxZone::Corner(c), "grab"))
                                        }
                                        TextBoxZone::Border | TextBoxZone::Inside => Some("grab"),
                                        TextBoxZone::Outside => None,
                                    }
                                }
                                _ => None,
                            }
                        });
                        if let Some(c) = corner_cursor {
                            Some(c)
                        } else {
                            next_hover =
                                hit_dormant_text(&s.session.doc.annotations, img_pt, 4.0 / vp.scale);
                            let over_shape = s
                                .session
                                .hit_selected_handle(img_pt, HANDLE_GRAB_PX / vp.scale)
                                .is_some();
                            if over_shape {
                                Some("move")
                            } else if next_hover.is_some() {
                                Some("grab")
                            } else {
                                Some(cursor_for_tool(ToolKind::Select))
                            }
                        }
                    } else if tool_edits_shapes(s.session.tool) {
                        let over = s
                            .session
                            .hit_selected_handle(img_pt, HANDLE_GRAB_PX / vp.scale)
                            .is_some();
                        Some(if over {
                            "move"
                        } else {
                            cursor_for_tool(s.session.tool)
                        })
                    } else {
                        None
                    };

                    s.hovered_text_idx = next_hover;
                    let need_redraw = prev_hover != next_hover
                        || matches!(
                            s.session.tool,
                            ToolKind::ColorPicker | ToolKind::Pen | ToolKind::Highlighter
                        );
                    (cursor, need_redraw)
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
                {
                    let mut s = st.borrow_mut();
                    s.hover_img_pt = None;
                    s.hovered_text_idx = None;
                }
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
                *w_start.borrow_mut() = (x, y);
                let shift = g
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let n_press = *cc.borrow();

                // First: if an active text layer is open, check its corners, border/grip, or interior.
                let mut was_editing = false;
                let active_outcome: Option<(TextBeginAction, Option<&'static str>)> = {
                    let mut s = st.borrow_mut();
                    if s.active_text.is_some() {
                        let vp = viewport_for(&s, &da_ref);
                        let img_pt = vp.widget_to_image((x, y));
                        let clamped = s.session.clamp_pt(img_pt);
                        let (pos, text, font_size) = {
                            let edit = s.active_text.as_ref().unwrap();
                            (edit.pos, edit.text.clone(), edit.font_size)
                        };
                        let frame = measure_text_box_detached(pos, &text, font_size);
                        match hit_text_frame(frame, img_pt, vp.scale) {
                            TextBoxZone::Corner(c) => {
                                s.text_drag = TextBoxDrag::Resizing {
                                    corner: c,
                                    start_frame: frame,
                                    start_font_size: font_size,
                                };
                                Some((
                                    TextBeginAction::None,
                                    Some(cursor_for_text_zone(TextBoxZone::Corner(c), "text")),
                                ))
                            }
                            TextBoxZone::Border => {
                                s.text_drag = TextBoxDrag::Moving {
                                    start_img_pt: clamped,
                                    start_pos: pos,
                                };
                                Some((TextBeginAction::None, Some("grabbing")))
                            }
                            TextBoxZone::Inside => {
                                let char_idx = text_char_index_at(pos, &text, font_size, img_pt);
                                if let Some(edit) = s.active_text.as_mut() {
                                    edit.caret_visible = true;
                                }
                                let action = if n_press >= 3 {
                                    s.text_drag = TextBoxDrag::None;
                                    TextBeginAction::SelectRange(0, text.chars().count())
                                } else if n_press == 2 {
                                    s.text_drag = TextBoxDrag::None;
                                    let (a, b) = word_bounds_at(&text, char_idx);
                                    TextBeginAction::SelectRange(a, b)
                                } else if shift {
                                    s.text_drag = TextBoxDrag::None;
                                    TextBeginAction::ExtendTo(char_idx)
                                } else {
                                    s.text_drag = TextBoxDrag::Selecting {
                                        anchor_char: char_idx,
                                    };
                                    TextBeginAction::MoveCaret { pos_char: char_idx }
                                };
                                Some((action, Some("text")))
                            }
                            TextBoxZone::Outside => {
                                was_editing = true;
                                None
                            }
                        }
                    } else {
                        None
                    }
                };

                if let Some((action, cursor_opt)) = active_outcome {
                    if let Some(c) = cursor_opt {
                        da_ref.set_cursor_from_name(Some(c));
                    }
                    match action {
                        TextBeginAction::None => {}
                        TextBeginAction::MoveCaret { pos_char } => {
                            let iter = tb_ref.iter_at_offset(pos_char as i32);
                            tb_ref.place_cursor(&iter);
                        }
                        TextBeginAction::SelectRange(a, b) => {
                            let ia = tb_ref.iter_at_offset(a as i32);
                            let ib = tb_ref.iter_at_offset(b as i32);
                            tb_ref.select_range(&ia, &ib);
                        }
                        TextBeginAction::ExtendTo(pos_char) => {
                            let b = tb_ref.iter_at_mark(&tb_ref.selection_bound());
                            let ia = tb_ref.iter_at_offset(pos_char as i32);
                            tb_ref.select_range(&ia, &b);
                        }
                    }
                    tv_ref.grab_focus();
                    sb();
                    da_ref.queue_draw();
                    return;
                }

                if was_editing {
                    commit_fn();
                }
                da_ref.grab_focus();

                let (res, is_select_tool, color_picker_override, text_edit_init, new_cursor, ocr_handled) = {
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
                            None,
                            true,
                        )
                    } else if s.session.tool == ToolKind::Select {
                        let select_corner = s.session.doc.selected.and_then(|idx| {
                            if let Some(Annotation::Text { pos, text, font_size, .. }) =
                                s.session.doc.annotations.get(idx)
                            {
                                let frame = measure_text_box_detached(*pos, text, *font_size);
                                if let TextBoxZone::Corner(c) =
                                    hit_text_frame(frame, img_pt, vp.scale)
                                {
                                    return Some((idx, c, frame, *font_size));
                                }
                            }
                            None
                        });
                        if let Some((idx, corner, start_frame, start_font_size)) = select_corner {
                            s.text_drag = TextBoxDrag::SelectResizingText {
                                idx,
                                corner,
                                start_frame,
                                start_font_size,
                                pushed_undo: false,
                            };
                            (
                                snipv_core::PointerEventResult::default(),
                                false,
                                None,
                                None,
                                Some(cursor_for_text_zone(TextBoxZone::Corner(corner), "grab")),
                                false,
                            )
                        } else if n_press >= 2 {
                            if let Some(idx) =
                                hit_dormant_text(&s.session.doc.annotations, img_pt, 6.0 / vp.scale)
                            {
                                let wake = wake_dormant_text(&mut s, idx, img_pt, &vp);
                                (
                                    snipv_core::PointerEventResult {
                                        needs_redraw: true,
                                        ..Default::default()
                                    },
                                    false,
                                    None,
                                    wake,
                                    Some("text"),
                                    false,
                                )
                            } else {
                                let hit_tol = 8.0 / vp.scale;
                                let res = s.session.pointer_down(
                                    img_pt,
                                    shift,
                                    HANDLE_GRAB_PX / vp.scale,
                                    hit_tol,
                                    n_press,
                                );
                                (res, true, None, None, None, false)
                            }
                        } else {
                            let hit_tol = 8.0 / vp.scale;
                            let res = s.session.pointer_down(
                                img_pt,
                                shift,
                                HANDLE_GRAB_PX / vp.scale,
                                hit_tol,
                                n_press,
                            );
                            (res, true, None, None, None, false)
                        }
                    } else if s.session.tool == ToolKind::Text {
                        if let Some(idx) =
                            hit_dormant_text(&s.session.doc.annotations, img_pt, 4.0 / vp.scale)
                        {
                            let wake = wake_dormant_text(&mut s, idx, img_pt, &vp);
                            (
                                snipv_core::PointerEventResult {
                                    needs_redraw: true,
                                    ..Default::default()
                                },
                                false,
                                None,
                                wake,
                                Some("text"),
                                false,
                            )
                        } else if was_editing {
                            // Clicking empty space lays the active text layer dormant without starting another.
                            (
                                snipv_core::PointerEventResult {
                                    needs_redraw: true,
                                    ..Default::default()
                                },
                                false,
                                None,
                                None,
                                Some("text"),
                                false,
                            )
                        } else {
                            let f = s.session.font_size;
                            let c = s.session.pen_color;
                            let p = s.session.text_pill_bg;
                            let pos = (
                                clamp_safe(
                                    clamped.0,
                                    0.0,
                                    (s.session.doc.width() as f64 - 8.0).max(0.0),
                                ),
                                clamp_safe(
                                    (clamped.1 - f * 0.45).max(0.0),
                                    0.0,
                                    (s.session.doc.height() as f64 - 8.0).max(0.0),
                                ),
                            );
                            let wpos = vp.image_to_widget(pos);
                            s.hovered_text_idx = None;
                            s.text_drag = TextBoxDrag::None;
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
                            (
                                snipv_core::PointerEventResult {
                                    needs_redraw: true,
                                    ..Default::default()
                                },
                                false,
                                None,
                                Some((String::new(), 0usize, wpos)),
                                Some("text"),
                                false,
                            )
                        }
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
                        (res, false, picked, None, None, false)
                    }
                };

                if ocr_handled {
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return;
                }
                if let Some(c) = new_cursor {
                    da_ref.set_cursor_from_name(Some(c));
                }
                if let Some(hex) = color_picker_override {
                    (cb.on_color_picked)(hex);
                } else if let Some(hex) = res.picked_color {
                    (cb.on_color_picked)(hex);
                }
                if let Some((initial, cursor_char, wpos)) = text_edit_init {
                    tv_ref.set_margin_start(
                        (wpos.0 as i32).clamp(4, (da_ref.width() - 8).max(4)),
                    );
                    tv_ref.set_margin_top(
                        (wpos.1 as i32).clamp(4, (da_ref.height() - 8).max(4)),
                    );
                    sup.set(true);
                    tb_ref.set_text(&initial);
                    let iter = tb_ref.iter_at_offset(cursor_char as i32);
                    tb_ref.place_cursor(&iter);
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
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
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
                enum DragUpdateOutcome {
                    TextMargins((f64, f64)),
                    TextSelectChars(usize, usize),
                    SelectResizedText,
                    Ocr,
                    Core(snipv_core::PointerEventResult),
                }
                let outcome = {
                    let mut s = st.borrow_mut();
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((wx, wy));
                    let clamped = s.session.clamp_pt(img_pt);
                    s.hover_img_pt = Some(clamped);
                    let doc_w = s.session.doc.width() as f64;
                    let doc_h = s.session.doc.height() as f64;

                    match s.text_drag {
                        TextBoxDrag::Moving {
                            start_img_pt,
                            start_pos,
                        } => {
                            let new_pos = (
                                clamp_safe(
                                    start_pos.0 + (clamped.0 - start_img_pt.0),
                                    0.0,
                                    (doc_w - 8.0).max(0.0),
                                ),
                                clamp_safe(
                                    start_pos.1 + (clamped.1 - start_img_pt.1),
                                    0.0,
                                    (doc_h - 8.0).max(0.0),
                                ),
                            );
                            if let Some(edit) = s.active_text.as_mut() {
                                edit.pos = new_pos;
                            }
                            DragUpdateOutcome::TextMargins(vp.image_to_widget(new_pos))
                        }
                        TextBoxDrag::Resizing {
                            corner,
                            start_frame,
                            start_font_size,
                        } => {
                            let cur_text = s
                                .active_text
                                .as_ref()
                                .map(|e| e.text.clone())
                                .unwrap_or_default();
                            let (new_pos, new_font) = resize_text_from_corner(
                                corner,
                                start_frame,
                                start_font_size,
                                &cur_text,
                                clamped,
                                doc_w,
                                doc_h,
                            );
                            if let Some(edit) = s.active_text.as_mut() {
                                edit.pos = new_pos;
                                edit.font_size = new_font;
                            }
                            s.session.font_size = new_font;
                            DragUpdateOutcome::TextMargins(vp.image_to_widget(new_pos))
                        }
                        TextBoxDrag::Selecting { anchor_char } => {
                            let cur = s
                                .active_text
                                .as_ref()
                                .map(|e| text_char_index_at(e.pos, &e.text, e.font_size, img_pt))
                                .unwrap_or(anchor_char);
                            DragUpdateOutcome::TextSelectChars(anchor_char, cur)
                        }
                        TextBoxDrag::SelectResizingText {
                            idx,
                            corner,
                            start_frame,
                            start_font_size,
                            mut pushed_undo,
                        } => {
                            let text_str = match s.session.doc.annotations.get(idx) {
                                Some(Annotation::Text { text, .. }) => Some(text.clone()),
                                _ => None,
                            };
                            if let Some(text) = text_str {
                                let (new_pos, new_font) = resize_text_from_corner(
                                    corner,
                                    start_frame,
                                    start_font_size,
                                    &text,
                                    clamped,
                                    doc_w,
                                    doc_h,
                                );
                                if !pushed_undo {
                                    s.session.doc.begin_move_selected();
                                    pushed_undo = true;
                                }
                                let _ = s.session.doc.resize_selected_text(new_pos, new_font);
                                s.text_drag = TextBoxDrag::SelectResizingText {
                                    idx,
                                    corner,
                                    start_frame,
                                    start_font_size,
                                    pushed_undo,
                                };
                            }
                            DragUpdateOutcome::SelectResizedText
                        }
                        TextBoxDrag::None => {
                            if let Some(ocr) = s.ocr.as_mut() {
                                if let Some(orig) = ocr.drag_origin {
                                    let r = RectF::from_points(orig.0, orig.1, clamped.0, clamped.1);
                                    ocr.drag_rect = Some(r);
                                    ocr.selected = ocr.doc.words_in_rect(r);
                                }
                                DragUpdateOutcome::Ocr
                            } else {
                                let hit_tol = 8.0 / vp.scale;
                                DragUpdateOutcome::Core(s.session.pointer_move(img_pt, shift, hit_tol))
                            }
                        }
                    }
                };
                match outcome {
                    DragUpdateOutcome::TextMargins(wpos) => {
                        tv_ref.set_margin_start(
                            (wpos.0 as i32).clamp(4, (da_ref.width() - 8).max(4)),
                        );
                        tv_ref.set_margin_top(
                            (wpos.1 as i32).clamp(4, (da_ref.height() - 8).max(4)),
                        );
                        da_ref.queue_draw();
                    }
                    DragUpdateOutcome::TextSelectChars(a, b) => {
                        let ia = tb_ref.iter_at_offset(a as i32);
                        let ib = tb_ref.iter_at_offset(b as i32);
                        tb_ref.select_range(&ib, &ia);
                    }
                    DragUpdateOutcome::SelectResizedText => {
                        da_ref.queue_draw();
                    }
                    DragUpdateOutcome::Ocr => {
                        da_ref.queue_draw();
                        (cb.on_state_changed)(false);
                    }
                    DragUpdateOutcome::Core(res) => {
                        if res.needs_redraw {
                            da_ref.queue_draw();
                        }
                        if let Some(crop) = res.crop_changed {
                            (cb.on_crop_changed)(Some(crop));
                        }
                        if res.modified {
                            (cb.on_state_changed)(true);
                        }
                    }
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let cb = callbacks.clone();

            drag.connect_drag_end(move |_, _, _| {
                enum DragEndOutcome {
                    ActiveTextEnded(Option<&'static str>),
                    SelectResizeEnded(bool, Option<&'static str>),
                    Ocr,
                    Core(snipv_core::PointerEventResult),
                }
                let outcome = {
                    let mut s = st.borrow_mut();
                    let finished = std::mem::replace(&mut s.text_drag, TextBoxDrag::None);
                    match finished {
                        TextBoxDrag::Moving { .. }
                        | TextBoxDrag::Resizing { .. }
                        | TextBoxDrag::Selecting { .. } => {
                            let cursor = s.active_text.as_ref().zip(s.hover_img_pt).map(|(edit, pt)| {
                                let vp = viewport_for(&s, &da_ref);
                                let frame =
                                    measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
                                cursor_for_text_zone(hit_text_frame(frame, pt, vp.scale), "text")
                            });
                            DragEndOutcome::ActiveTextEnded(cursor)
                        }
                        TextBoxDrag::SelectResizingText { pushed_undo, .. } => {
                            s.session.doc.end_move_selected();
                            DragEndOutcome::SelectResizeEnded(pushed_undo, Some("default"))
                        }
                        TextBoxDrag::None => {
                            if let Some(ocr) = s.ocr.as_mut() {
                                ocr.drag_origin = None;
                                ocr.drag_rect = None;
                                DragEndOutcome::Ocr
                            } else {
                                DragEndOutcome::Core(s.session.pointer_up())
                            }
                        }
                    }
                };
                match outcome {
                    DragEndOutcome::ActiveTextEnded(c) => {
                        if let Some(name) = c {
                            da_ref.set_cursor_from_name(Some(name));
                        }
                        tv_ref.grab_focus();
                        da_ref.queue_draw();
                    }
                    DragEndOutcome::SelectResizeEnded(modified, c) => {
                        if let Some(name) = c {
                            da_ref.set_cursor_from_name(Some(name));
                        }
                        da_ref.queue_draw();
                        if modified {
                            (cb.on_state_changed)(true);
                        }
                    }
                    DragEndOutcome::Ocr => {
                        da_ref.queue_draw();
                        (cb.on_state_changed)(false);
                    }
                    DragEndOutcome::Core(res) => {
                        if res.needs_redraw {
                            da_ref.queue_draw();
                        }
                        if res.modified {
                            (cb.on_state_changed)(true);
                        }
                    }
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
                && ann.handles().is_empty()
                && !matches!(ann, Annotation::Text { .. });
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

    // Active / selected / hovered text layer frame & handles (widget coordinates)
    if let Some(edit) = &s.active_text {
        let frame = measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
        draw_text_frame_widget(cr, &vp, frame, true, true);
    } else if s.session.tool == ToolKind::Select {
        if let Some(idx) = s.session.doc.selected {
            if let Some(Annotation::Text { pos, text, font_size, .. }) =
                s.session.doc.annotations.get(idx)
            {
                let frame = measure_text_box_detached(*pos, text, *font_size);
                draw_text_frame_widget(cr, &vp, frame, true, false);
            }
        }
    }
    if let Some(hidx) = s.hovered_text_idx {
        let editing_this =
            matches!(&s.active_text, Some(edit) if edit.target == TextEditTarget::Edit(hidx));
        let selected_this =
            s.session.tool == ToolKind::Select && s.session.doc.selected == Some(hidx);
        if !editing_this && !selected_this {
            if let Some(Annotation::Text { pos, text, font_size, .. }) =
                s.session.doc.annotations.get(hidx)
            {
                let frame = measure_text_box_detached(*pos, text, *font_size);
                draw_text_hover_outline(cr, &vp, frame);
            }
        }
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

enum TextBeginAction {
    None,
    MoveCaret {
        pos_char: usize,
    },
    SelectRange(usize, usize),
    ExtendTo(usize),
}

fn wake_dormant_text(
    s: &mut CanvasState,
    idx: usize,
    img_pt: (f64, f64),
    vp: &ViewportTransform,
) -> Option<(String, usize, (f64, f64))> {
    let Some(Annotation::Text {
        pos,
        text,
        color,
        font_size,
        pill_bg,
    }) = s.session.doc.annotations.get(idx).cloned()
    else {
        return None;
    };
    let cursor_char = text_char_index_at(pos, &text, font_size, img_pt);
    s.session.doc.selected = Some(idx);
    s.session.pen_color = color;
    s.session.font_size = font_size;
    s.session.text_pill_bg = pill_bg;
    s.hovered_text_idx = None;
    s.text_drag = TextBoxDrag::Selecting {
        anchor_char: cursor_char,
    };
    let wpos = vp.image_to_widget(pos);
    s.active_text = Some(ActiveTextEdit {
        target: TextEditTarget::Edit(idx),
        pos,
        color,
        font_size,
        pill_bg,
        text: text.clone(),
        cursor_char,
        selection: None,
        caret_visible: true,
    });
    Some((text, cursor_char, wpos))
}

fn hit_dormant_text(annotations: &[Annotation], img_pt: (f64, f64), pad: f64) -> Option<usize> {
    annotations.iter().rposition(|a| {
        if let Annotation::Text { pos, text, font_size, .. } = a {
            let r = measure_text_box_detached(*pos, text, *font_size);
            img_pt.0 >= r.x - pad
                && img_pt.0 <= r.x + r.w + pad
                && img_pt.1 >= r.y - pad
                && img_pt.1 <= r.y + r.h + pad
        } else {
            false
        }
    })
}

fn hit_text_frame(frame: RectF, img_pt: (f64, f64), vp_scale: f64) -> TextBoxZone {
    let scale = vp_scale.max(0.25);
    let corner_tol = 11.0 / scale;
    let corners = [
        (frame.x, frame.y),
        (frame.x + frame.w, frame.y),
        (frame.x + frame.w, frame.y + frame.h),
        (frame.x, frame.y + frame.h),
    ];
    let mut best_corner: Option<(usize, f64)> = None;
    for (i, &(cx, cy)) in corners.iter().enumerate() {
        let d = (img_pt.0 - cx).hypot(img_pt.1 - cy);
        if d <= corner_tol && best_corner.is_none_or(|(_, bd)| d < bd) {
            best_corner = Some((i, d));
        }
    }
    if let Some((i, _)) = best_corner {
        return TextBoxZone::Corner(i);
    }

    // Centered top move grip pill sits at (frame.x + frame.w / 2, frame.y).
    let grip_x = frame.x + frame.w * 0.5;
    let grip_y = frame.y;
    if (img_pt.0 - grip_x).abs() <= 18.0 / scale && (img_pt.1 - grip_y).abs() <= 9.0 / scale {
        return TextBoxZone::Border;
    }

    let outer = 8.0 / scale;
    let in_outer = img_pt.0 >= frame.x - outer
        && img_pt.0 <= frame.x + frame.w + outer
        && img_pt.1 >= frame.y - outer
        && img_pt.1 <= frame.y + frame.h + outer;
    if !in_outer {
        return TextBoxZone::Outside;
    }

    let inset = (5.0 / scale).min(frame.w * 0.22).min(frame.h * 0.22);
    let in_inner = img_pt.0 >= frame.x + inset
        && img_pt.0 <= frame.x + frame.w - inset
        && img_pt.1 >= frame.y + inset
        && img_pt.1 <= frame.y + frame.h - inset;
    if in_inner {
        TextBoxZone::Inside
    } else {
        TextBoxZone::Border
    }
}

fn cursor_for_text_zone(zone: TextBoxZone, inside_cursor: &'static str) -> &'static str {
    match zone {
        TextBoxZone::Corner(0 | 2) => "nwse-resize",
        TextBoxZone::Corner(_) => "nesw-resize",
        TextBoxZone::Border => "grab",
        TextBoxZone::Inside | TextBoxZone::Outside => inside_cursor,
    }
}

fn resize_text_from_corner(
    corner: usize,
    start_frame: RectF,
    start_font_size: f64,
    text: &str,
    img_pt: (f64, f64),
    doc_w: f64,
    doc_h: f64,
) -> ((f64, f64), f64) {
    let anchor = match corner {
        0 => (start_frame.x + start_frame.w, start_frame.y + start_frame.h),
        1 => (start_frame.x, start_frame.y + start_frame.h),
        2 => (start_frame.x, start_frame.y),
        _ => (start_frame.x + start_frame.w, start_frame.y),
    };
    let sx = match corner {
        0 | 3 => (anchor.0 - img_pt.0) / start_frame.w.max(1.0),
        _ => (img_pt.0 - anchor.0) / start_frame.w.max(1.0),
    };
    let sy = match corner {
        0 | 1 => (anchor.1 - img_pt.1) / start_frame.h.max(1.0),
        _ => (img_pt.1 - anchor.1) / start_frame.h.max(1.0),
    };
    let ratio = sx.max(sy).clamp(0.25, 6.0);
    let new_font = (start_font_size * ratio).clamp(12.0, 96.0).round();
    let new_box = measure_text_box_detached((0.0, 0.0), text, new_font);
    let frame_x = match corner {
        0 | 3 => anchor.0 - new_box.w,
        _ => anchor.0,
    };
    let frame_y = match corner {
        0 | 1 => anchor.1 - new_box.h,
        _ => anchor.1,
    };
    let pos_x = clamp_safe(frame_x + TEXT_PAD_X, 0.0, (doc_w - 8.0).max(0.0));
    let pos_y = clamp_safe(frame_y + TEXT_PAD_Y, 0.0, (doc_h - 8.0).max(0.0));
    ((pos_x, pos_y), new_font)
}

fn draw_text_frame_widget(
    cr: &cairo::Context,
    vp: &ViewportTransform,
    frame: RectF,
    show_corners: bool,
    show_top_grip: bool,
) {
    let (wx0, wy0) = vp.image_to_widget((frame.x, frame.y));
    let (wx1, wy1) = vp.image_to_widget((frame.x + frame.w, frame.y + frame.h));
    let ww = (wx1 - wx0).max(16.0);
    let wh = (wy1 - wy0).max(16.0);

    let _ = cr.save();
    // Contrast halo so frame stays sharp on both bright white and dark captures
    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(3.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
    let _ = cr.stroke();

    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(1.5);
    cr.set_source_rgba(0.23, 0.51, 0.96, 0.95);
    let _ = cr.stroke();

    if show_top_grip {
        let gw = 24.0;
        let gh = 6.0;
        let gx = wx0 + ww * 0.5 - gw * 0.5;
        let gy = wy0 - gh * 0.5;
        trace_rounded_rect(cr, gx, gy, gw, gh, 3.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.6);
        cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
        let _ = cr.stroke();
    }

    if show_corners {
        for (hx, hy) in [(wx0, wy0), (wx0 + ww, wy0), (wx0 + ww, wy0 + wh), (wx0, wy0 + wh)] {
            cr.arc(hx, hy, 5.0, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            let _ = cr.fill_preserve();
            cr.set_line_width(2.0);
            cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
            let _ = cr.stroke();
        }
    }
    let _ = cr.restore();
}

fn draw_text_hover_outline(cr: &cairo::Context, vp: &ViewportTransform, frame: RectF) {
    let (wx0, wy0) = vp.image_to_widget((frame.x, frame.y));
    let (wx1, wy1) = vp.image_to_widget((frame.x + frame.w, frame.y + frame.h));
    let ww = (wx1 - wx0).max(16.0);
    let wh = (wy1 - wy0).max(16.0);

    let _ = cr.save();
    cr.set_dash(&[4.0, 4.0], 0.0);
    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(2.2);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
    let _ = cr.stroke();

    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(1.2);
    cr.set_source_rgba(0.23, 0.51, 0.96, 0.60);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    let _ = cr.restore();
}
