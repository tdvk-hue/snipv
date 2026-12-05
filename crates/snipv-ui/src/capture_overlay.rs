use crate::icons::{Icon, icon_button, icon_label_box};
use crate::render::{rgba_to_cairo_surface, trace_rounded_rect};
use crate::theme::apply_theme_classes;
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use snipv_core::{
    CaptureKind, CaptureMode, RecordArea, RecordingAudio, RectI, RgbaBuffer, WindowRect,
    crop_rgba, freeform_mask_crop, hit_test_window, stage_rect_to_logical,
};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub enum CaptureOutcome {
    Photo(RgbaBuffer),
    Video {
        area: Option<RecordArea>,
        audio: RecordingAudio,
    },
}

/// Shows the fullscreen frozen-stage capture overlay (Windows 11 Win+Shift+S / Win+Shift+R style)
/// and invokes `on_captured(Some(outcome), ...)` or `on_captured(None, ...)` on Escape/Close.
pub fn show_capture_overlay(
    app: &gtk::Application,
    stage: RgbaBuffer,
    windows: Vec<WindowRect>,
    stage_scale: f64,
    initial_kind: CaptureKind,
    initial_mode: CaptureMode,
    initial_delay_secs: u32,
    initial_audio: RecordingAudio,
    is_dark: bool,
    on_captured: Rc<dyn Fn(Option<CaptureOutcome>, CaptureMode, u32, RecordingAudio)>,
) {
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .decorated(false)
        .title("Snippit Capture")
        .build();
    win.add_css_class("snipv-overlay");
    apply_theme_classes(&win, is_dark);

    let root = gtk::Overlay::new();
    let effective_mode = if initial_kind == CaptureKind::Video && initial_mode == CaptureMode::Freeform
    {
        CaptureMode::Rectangle
    } else {
        initial_mode
    };
    let stage_surf = match rgba_to_cairo_surface(&stage) {
        Ok(s) => Rc::new(s),
        Err(e) => {
            eprintln!("snipv capture surface failed: {e}");
            on_captured(None, effective_mode, initial_delay_secs, initial_audio);
            return;
        }
    };

    let state = Rc::new(RefCell::new(CaptureState {
        kind: initial_kind,
        mode: effective_mode,
        delay_secs: initial_delay_secs,
        audio: initial_audio,
        stage,
        stage_scale,
        windows,
        dragging: false,
        drag_start: (0.0, 0.0),
        drag_curr: (0.0, 0.0),
        freeform_pts: Vec::new(),
        hovered_win: None,
        finished: false,
    }));

    let da = gtk::DrawingArea::new();
    da.set_hexpand(true);
    da.set_vexpand(true);
    da.set_cursor_from_name(Some(match effective_mode {
        CaptureMode::Window | CaptureMode::Fullscreen => "pointer",
        _ => "crosshair",
    }));

    let st_draw = Rc::clone(&state);
    let surf_draw = Rc::clone(&stage_surf);
    da.set_draw_func(move |_da, cr, width, height| {
        let s = st_draw.borrow();
        draw_overlay_scene(cr, &surf_draw, &s, width as f64, height as f64, None);
    });
    root.set_child(Some(&da));

    // Top-center frosted-glass Windows 11 capture bar
    let cp = build_capture_pill(initial_kind, effective_mode, initial_audio);
    root.add_overlay(&cp.root);
    let mode_btns = cp.mode_btns.clone();
    let close_btn = cp.close_btn.clone();
    let hint = cp.hint.clone();
    let pill_root = cp.root.clone();

    // Wire Photo / Video toggle
    {
        let st = Rc::clone(&state);
        let p_btn = cp.photo_btn.clone();
        let v_btn = cp.video_btn.clone();
        let abox = cp.audio_box.clone();
        let btns = mode_btns.clone();
        let da_ref = da.clone();
        let hint_ref = hint.clone();
        let switch_kind = move |k: CaptureKind| {
            let new_mode = {
                let mut s = st.borrow_mut();
                s.kind = k;
                s.dragging = false;
                s.freeform_pts.clear();
                if k == CaptureKind::Video && s.mode == CaptureMode::Freeform {
                    s.mode = CaptureMode::Rectangle;
                }
                s.mode
            };
            if k == CaptureKind::Photo {
                p_btn.add_css_class("active");
                v_btn.remove_css_class("active");
                abox.set_visible(false);
            } else {
                v_btn.add_css_class("active");
                p_btn.remove_css_class("active");
                abox.set_visible(true);
            }
            for (bm, b) in btns.iter() {
                if *bm == CaptureMode::Freeform {
                    b.set_visible(k == CaptureKind::Photo);
                }
                if *bm == new_mode {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            hint_ref.set_text(pill_hint(k, new_mode));
            da_ref.set_cursor_from_name(Some(match new_mode {
                CaptureMode::Window | CaptureMode::Fullscreen => "pointer",
                _ => "crosshair",
            }));
            da_ref.queue_draw();
        };
        let sk_p = switch_kind.clone();
        cp.photo_btn.connect_clicked(move |_| sk_p(CaptureKind::Photo));
        cp.video_btn.connect_clicked(move |_| switch_kind(CaptureKind::Video));
    }

    // Wire System Audio / Mic toggles
    {
        let st = Rc::clone(&state);
        let btn = cp.sys_audio_btn.clone();
        cp.sys_audio_btn.connect_clicked(move |_| {
            let mut s = st.borrow_mut();
            s.audio.system = !s.audio.system;
            if s.audio.system {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        });
    }
    {
        let st = Rc::clone(&state);
        let btn = cp.mic_audio_btn.clone();
        cp.mic_audio_btn.connect_clicked(move |_| {
            let mut s = st.borrow_mut();
            s.audio.mic = !s.audio.mic;
            if s.audio.mic {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        });
    }

    // Wire mode buttons
    for (mode, btn) in mode_btns.iter() {
        let m = *mode;
        let st = Rc::clone(&state);
        let btns = mode_btns.clone();
        let da_ref = da.clone();
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        let hint_ref = hint.clone();
        btn.connect_clicked(move |_| {
            let kind = {
                let mut s = st.borrow_mut();
                s.mode = m;
                s.dragging = false;
                s.freeform_pts.clear();
                s.kind
            };
            hint_ref.set_text(pill_hint(kind, m));
            for (bm, b) in btns.iter() {
                if *bm == m {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            if m == CaptureMode::Fullscreen {
                let (outcome, delay, audio) = {
                    let mut s = st.borrow_mut();
                    if s.finished {
                        return;
                    }
                    s.finished = true;
                    let out = match s.kind {
                        CaptureKind::Photo => CaptureOutcome::Photo(s.stage.clone()),
                        CaptureKind::Video => CaptureOutcome::Video {
                            area: None,
                            audio: s.audio,
                        },
                    };
                    (out, s.delay_secs, s.audio)
                };
                win_ref.close();
                cb(Some(outcome), CaptureMode::Fullscreen, delay, audio);
            } else {
                da_ref.set_cursor_from_name(Some(match m {
                    CaptureMode::Window | CaptureMode::Fullscreen => "pointer",
                    _ => "crosshair",
                }));
                da_ref.queue_draw();
            }
        });
    }

    // Wire close button
    {
        let st = Rc::clone(&state);
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        close_btn.connect_clicked(move |_| {
            let (m, d, a) = {
                let mut s = st.borrow_mut();
                if s.finished {
                    return;
                }
                s.finished = true;
                (s.mode, s.delay_secs, s.audio)
            };
            win_ref.close();
            cb(None, m, d, a);
        });
    }

    // Pointer motion (for Window hover highlight)
    let motion = gtk::EventControllerMotion::new();
    {
        let st = Rc::clone(&state);
        let da_ref = da.clone();
        motion.connect_motion(move |_, x, y| {
            let mut s = st.borrow_mut();
            if s.mode == CaptureMode::Window && !s.dragging {
                let (sx, sy) = widget_to_stage_px(
                    &s,
                    x,
                    y,
                    da_ref.width() as f64,
                    da_ref.height() as f64,
                );
                let idx = hit_test_window(&s.windows, sx, sy);
                if idx != s.hovered_win {
                    s.hovered_win = idx;
                    da_ref.queue_draw();
                }
            }
        });
    }
    da.add_controller(motion);

    // Drag gesture for Rectangle / Freeform / Window click
    let drag = gtk::GestureDrag::new();
    drag.set_button(gdk::BUTTON_PRIMARY);
    {
        let st = Rc::clone(&state);
        let da_ref = da.clone();
        let pill_drag = pill_root.clone();
        drag.connect_drag_begin(move |_, x, y| {
            let mut s = st.borrow_mut();
            let (sx, sy) =
                widget_to_stage_px(&s, x, y, da_ref.width() as f64, da_ref.height() as f64);
            pill_drag.set_opacity(0.0);
            pill_drag.set_can_target(false);
            s.dragging = true;
            s.drag_start = (sx, sy);
            s.drag_curr = (sx, sy);
            if s.mode == CaptureMode::Freeform {
                s.freeform_pts.clear();
                s.freeform_pts.push((sx, sy));
            }
            da_ref.queue_draw();
        });
    }
    {
        let st = Rc::clone(&state);
        let da_ref = da.clone();
        drag.connect_drag_update(move |_, dx, dy| {
            let mut s = st.borrow_mut();
            if !s.dragging {
                return;
            }
            let w_w = da_ref.width().max(1) as f64;
            let w_h = da_ref.height().max(1) as f64;
            let scale_x = s.stage.width as f64 / w_w;
            let scale_y = s.stage.height as f64 / w_h;
            let start = s.drag_start;
            let nx = (start.0 + dx * scale_x).clamp(0.0, s.stage.width as f64);
            let ny = (start.1 + dy * scale_y).clamp(0.0, s.stage.height as f64);
            s.drag_curr = (nx, ny);
            if s.mode == CaptureMode::Freeform {
                if let Some(&last) = s.freeform_pts.last() {
                    if ((nx - last.0).powi(2) + (ny - last.1).powi(2)) >= 9.0 {
                        s.freeform_pts.push((nx, ny));
                    }
                }
            }
            da_ref.queue_draw();
        });
    }
    {
        let st = Rc::clone(&state);
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        let pill_end = pill_root.clone();
        let da_end = da.clone();
        drag.connect_drag_end(move |_, _, _| {
            let outcome = {
                let mut s = st.borrow_mut();
                if !s.dragging || s.finished {
                    return;
                }
                s.dragging = false;
                let res: Option<CaptureOutcome> = match s.kind {
                    CaptureKind::Photo => match s.mode {
                        CaptureMode::Rectangle => {
                            let r = RectI::from_points(
                                s.drag_start.0,
                                s.drag_start.1,
                                s.drag_curr.0,
                                s.drag_curr.1,
                            )
                            .clamp_to(s.stage.width, s.stage.height);
                            if r.w >= 6 && r.h >= 6 {
                                Some(CaptureOutcome::Photo(crop_rgba(&s.stage, r)))
                            } else {
                                None
                            }
                        }
                        CaptureMode::Freeform => {
                            freeform_mask_crop(&s.stage, &s.freeform_pts)
                                .map(|(b, _)| CaptureOutcome::Photo(b))
                        }
                        CaptureMode::Window => {
                            let idx = hit_test_window(&s.windows, s.drag_curr.0, s.drag_curr.1)
                                .or(s.hovered_win);
                            idx.map(|i| {
                                let wr = &s.windows[i];
                                let r = wr.to_rect_i().clamp_to(s.stage.width, s.stage.height);
                                CaptureOutcome::Photo(crop_rgba(&s.stage, r))
                            })
                        }
                        CaptureMode::Fullscreen => Some(CaptureOutcome::Photo(s.stage.clone())),
                    },
                    CaptureKind::Video => match s.mode {
                        CaptureMode::Rectangle | CaptureMode::Freeform => {
                            let r = RectI::from_points(
                                s.drag_start.0,
                                s.drag_start.1,
                                s.drag_curr.0,
                                s.drag_curr.1,
                            )
                            .clamp_to(s.stage.width, s.stage.height);
                            if r.w >= 16 && r.h >= 16 {
                                let area = stage_rect_to_logical(
                                    r,
                                    s.stage_scale,
                                    s.stage.width,
                                    s.stage.height,
                                );
                                Some(CaptureOutcome::Video {
                                    area: Some(area),
                                    audio: s.audio,
                                })
                            } else {
                                None
                            }
                        }
                        CaptureMode::Window => {
                            let idx = hit_test_window(&s.windows, s.drag_curr.0, s.drag_curr.1)
                                .or(s.hovered_win);
                            idx.map(|i| {
                                let wr = &s.windows[i];
                                let r = wr.to_rect_i().clamp_to(s.stage.width, s.stage.height);
                                let area = stage_rect_to_logical(
                                    r,
                                    s.stage_scale,
                                    s.stage.width,
                                    s.stage.height,
                                );
                                CaptureOutcome::Video {
                                    area: Some(area),
                                    audio: s.audio,
                                }
                            })
                        }
                        CaptureMode::Fullscreen => Some(CaptureOutcome::Video {
                            area: None,
                            audio: s.audio,
                        }),
                    },
                };
                if res.is_some() {
                    s.finished = true;
                }
                res.map(|out| (out, s.mode, s.delay_secs, s.audio))
            };
            if let Some((out, m, d, a)) = outcome {
                win_ref.close();
                cb(Some(out), m, d, a);
            } else {
                // Too small / nothing hit: bring the bar back and let the user try again.
                pill_end.set_opacity(1.0);
                pill_end.set_can_target(true);
                da_end.queue_draw();
            }
        });
    }
    da.add_controller(drag);

    // Escape cancels overlay; Enter in Fullscreen captures immediately
    let keys = gtk::EventControllerKey::new();
    {
        let st = Rc::clone(&state);
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                let (m, d, a) = {
                    let mut s = st.borrow_mut();
                    if s.finished {
                        return glib::Propagation::Stop;
                    }
                    s.finished = true;
                    (s.mode, s.delay_secs, s.audio)
                };
                win_ref.close();
                cb(None, m, d, a);
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
                let cap = {
                    let mut s = st.borrow_mut();
                    if s.finished || s.mode != CaptureMode::Fullscreen {
                        return glib::Propagation::Proceed;
                    }
                    s.finished = true;
                    let out = match s.kind {
                        CaptureKind::Photo => CaptureOutcome::Photo(s.stage.clone()),
                        CaptureKind::Video => CaptureOutcome::Video {
                            area: None,
                            audio: s.audio,
                        },
                    };
                    (out, s.mode, s.delay_secs, s.audio)
                };
                win_ref.close();
                cb(Some(cap.0), cap.1, cap.2, cap.3);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    win.add_controller(keys);

    // Ensure compositor/Alt+F4 close also resets capturing state cleanly
    {
        let st = Rc::clone(&state);
        let cb = Rc::clone(&on_captured);
        win.connect_close_request(move |_| {
            let outcome = {
                let mut s = st.borrow_mut();
                if s.finished {
                    None
                } else {
                    s.finished = true;
                    Some((s.mode, s.delay_secs, s.audio))
                }
            };
            if let Some((m, d, a)) = outcome {
                cb(None, m, d, a);
            }
            glib::Propagation::Proceed
        });
    }

    win.set_child(Some(&root));
    win.fullscreen();
    win.present();
    publish_capture_layout_for_tests(&win, pill_root.upcast_ref());
}

/// Test runs only (`SNIPV_TEST_LAYOUT=<file>`): publishes the mapped controls on the capture
/// overlay pill so scenarios can click `Full screen`, `Window`, `Freeform`, etc. by name.
fn publish_capture_layout_for_tests(win: &gtk::ApplicationWindow, pill_root: &gtk::Widget) {
    let Some(base_path) = std::env::var_os("SNIPV_TEST_LAYOUT") else {
        return;
    };
    let mut cap_path = std::path::PathBuf::from(&base_path);
    cap_path.set_extension("capture.json");
    let win_weak = win.downgrade();
    let pill_weak = pill_root.downgrade();
    glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
        let (Some(w), Some(pill)) = (win_weak.upgrade(), pill_weak.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        if !w.is_visible() {
            return glib::ControlFlow::Break;
        }
        if !w.is_mapped() {
            return glib::ControlFlow::Continue;
        }
        let mut items = Vec::new();
        let mut stack: Vec<gtk::Widget> = vec![pill];
        while let Some(node) = stack.pop() {
            if !node.is_mapped() {
                continue;
            }
            let mut child = node.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                stack.push(c);
            }
            let name = node
                .tooltip_text()
                .map(|t| t.to_string())
                .or_else(|| {
                    node.downcast_ref::<gtk::Button>().and_then(|b| {
                        b.label()
                            .map(|l| l.to_string())
                            .or_else(|| first_label_text(b.upcast_ref()))
                    })
                })
                .or_else(|| {
                    let n = node.widget_name().to_string();
                    (!n.starts_with("Gtk") && !n.is_empty()).then_some(n)
                });
            let Some(name) = name.filter(|n| !n.is_empty()) else {
                continue;
            };
            if let Some(b) = node.compute_bounds(&w) {
                items.push(serde_json::json!({
                    "name": name, "x": b.x(), "y": b.y(), "w": b.width(), "h": b.height(),
                    "sensitive": node.is_sensitive(),
                }));
            }
        }
        let doc = serde_json::json!({
            "window": { "w": w.width(), "h": w.height(), "maximized": w.is_maximized() },
            "items": items,
        });
        let tmp = cap_path.with_extension("capture.tmp");
        if std::fs::write(&tmp, doc.to_string()).is_ok() {
            let _ = std::fs::rename(&tmp, &cap_path);
        }
        glib::ControlFlow::Continue
    });
}

fn first_label_text(root: &gtk::Widget) -> Option<String> {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if let Some(lbl) = node.downcast_ref::<gtk::Label>() {
            let txt = lbl.text().to_string();
            if !txt.is_empty() {
                return Some(txt);
            }
        }
        let mut child = node.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
    None
}

/// Builds a headless preview widget of the Capture Overlay for `--render-preview --overlay`.
pub fn build_overlay_preview_widget(
    stage: RgbaBuffer,
    selection: RectI,
    is_dark: bool,
) -> gtk::Overlay {
    build_overlay_preview_with_kind(stage, selection, CaptureKind::Photo, is_dark)
}

/// Builds a headless preview widget of Video recording selection for `--render-preview --video-overlay`.
pub fn build_video_overlay_preview_widget(
    stage: RgbaBuffer,
    selection: RectI,
    is_dark: bool,
) -> gtk::Overlay {
    build_overlay_preview_with_kind(stage, selection, CaptureKind::Video, is_dark)
}

fn build_overlay_preview_with_kind(
    stage: RgbaBuffer,
    selection: RectI,
    kind: CaptureKind,
    is_dark: bool,
) -> gtk::Overlay {
    let audio = RecordingAudio {
        system: true,
        mic: false,
    };
    let root = gtk::Overlay::new();
    let surf = Rc::new(rgba_to_cairo_surface(&stage).expect("overlay preview surface"));
    let state = CaptureState {
        kind,
        mode: CaptureMode::Rectangle,
        delay_secs: 0,
        audio,
        stage,
        stage_scale: 1.0,
        windows: Vec::new(),
        dragging: true,
        drag_start: (selection.x as f64, selection.y as f64),
        drag_curr: (selection.right() as f64, selection.bottom() as f64),
        freeform_pts: Vec::new(),
        hovered_win: None,
        finished: false,
    };

    let da = gtk::DrawingArea::new();
    da.set_hexpand(true);
    da.set_vexpand(true);
    da.set_draw_func(move |_, cr, w, h| {
        draw_overlay_scene(cr, &surf, &state, w as f64, h as f64, Some(selection));
    });
    root.set_child(Some(&da));

    let cp = build_capture_pill(kind, CaptureMode::Rectangle, audio);
    let _ = (is_dark, &cp.pill);
    root.add_overlay(&cp.root);
    root
}

struct CaptureState {
    kind: CaptureKind,
    mode: CaptureMode,
    delay_secs: u32,
    audio: RecordingAudio,
    stage: RgbaBuffer,
    stage_scale: f64,
    windows: Vec<WindowRect>,
    dragging: bool,
    drag_start: (f64, f64),
    drag_curr: (f64, f64),
    freeform_pts: Vec<(f64, f64)>,
    hovered_win: Option<usize>,
    finished: bool,
}

fn widget_to_stage_px(s: &CaptureState, wx: f64, wy: f64, w_w: f64, w_h: f64) -> (f64, f64) {
    let sx = (wx / w_w.max(1.0)) * (s.stage.width as f64);
    let sy = (wy / w_h.max(1.0)) * (s.stage.height as f64);
    (
        sx.clamp(0.0, s.stage.width as f64),
        sy.clamp(0.0, s.stage.height as f64),
    )
}

fn pill_hint(kind: CaptureKind, mode: CaptureMode) -> &'static str {
    match kind {
        CaptureKind::Photo => match mode {
            CaptureMode::Rectangle => "Drag to select an area · Esc to cancel",
            CaptureMode::Window => "Click a window to capture it · Esc to cancel",
            CaptureMode::Fullscreen => {
                "Click anywhere or press Enter for full screen · Esc to cancel"
            }
            CaptureMode::Freeform => "Draw around what you want · Esc to cancel",
        },
        CaptureKind::Video => match mode {
            CaptureMode::Rectangle | CaptureMode::Freeform => {
                "Drag to record an area · Esc to cancel"
            }
            CaptureMode::Window => "Click a window to record it · Esc to cancel",
            CaptureMode::Fullscreen => {
                "Click anywhere or press Enter to record full screen · Esc to cancel"
            }
        },
    }
}

struct CapturePill {
    /// Pill + hint, stacked.
    root: gtk::Box,
    pill: gtk::Box,
    hint: gtk::Label,
    photo_btn: gtk::Button,
    video_btn: gtk::Button,
    mode_btns: Vec<(CaptureMode, gtk::Button)>,
    audio_box: gtk::Box,
    sys_audio_btn: gtk::Button,
    mic_audio_btn: gtk::Button,
    close_btn: gtk::Button,
}

/// Same layout as Windows 11 Snipping Tool capture bar: Photo/Video toggle · Modes · Audio · Close.
fn build_capture_pill(
    active_kind: CaptureKind,
    active_mode: CaptureMode,
    active_audio: RecordingAudio,
) -> CapturePill {
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.set_halign(gtk::Align::Center);
    root.set_valign(gtk::Align::Start);
    root.set_margin_top(14);

    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    pill.add_css_class("capture-pill");
    pill.add_css_class("glass");
    pill.set_halign(gtk::Align::Center);

    let kind_seg = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    kind_seg.add_css_class("sv-seg-mini");
    kind_seg.set_valign(gtk::Align::Center);
    let photo_btn = icon_button(Icon::Camera, "Capture screenshot");
    photo_btn.add_css_class("sv-btn");
    photo_btn.add_css_class("icon-only");
    let video_btn = icon_button(Icon::Video, "Record screen video (Win+Shift+R)");
    video_btn.add_css_class("sv-btn");
    video_btn.add_css_class("icon-only");
    if active_kind == CaptureKind::Photo {
        photo_btn.add_css_class("active");
    } else {
        video_btn.add_css_class("active");
    }
    kind_seg.append(&photo_btn);
    kind_seg.append(&video_btn);
    pill.append(&kind_seg);

    let sep1 = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep1.add_css_class("sv-sep");
    pill.append(&sep1);

    let modes = [
        (CaptureMode::Rectangle, Icon::ModeRect, "Rectangle"),
        (CaptureMode::Window, Icon::ModeWindow, "Window"),
        (CaptureMode::Fullscreen, Icon::ModeFullscreen, "Full screen"),
        (CaptureMode::Freeform, Icon::ModeFreeform, "Freeform"),
    ];
    let mut mode_btns = Vec::new();
    for (mode, ic, label) in modes {
        let btn = gtk::Button::new();
        btn.set_child(Some(&icon_label_box(ic, label)));
        btn.add_css_class("sv-btn");
        if mode == active_mode {
            btn.add_css_class("active");
        }
        if mode == CaptureMode::Freeform && active_kind == CaptureKind::Video {
            btn.set_visible(false);
        }
        pill.append(&btn);
        mode_btns.push((mode, btn));
    }

    let audio_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    let sep_aud = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep_aud.add_css_class("sv-sep");
    audio_box.append(&sep_aud);
    let sys_audio_btn = icon_button(Icon::Speaker, "Record system audio");
    sys_audio_btn.add_css_class("sv-btn");
    sys_audio_btn.add_css_class("icon-only");
    if active_audio.system {
        sys_audio_btn.add_css_class("active");
    }
    let mic_audio_btn = icon_button(Icon::Mic, "Record microphone");
    mic_audio_btn.add_css_class("sv-btn");
    mic_audio_btn.add_css_class("icon-only");
    if active_audio.mic {
        mic_audio_btn.add_css_class("active");
    }
    audio_box.append(&sys_audio_btn);
    audio_box.append(&mic_audio_btn);
    audio_box.set_visible(active_kind == CaptureKind::Video);
    pill.append(&audio_box);

    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.add_css_class("sv-sep");
    pill.append(&sep);

    let close_btn = icon_button(Icon::Close, "Cancel (Esc)");
    close_btn.add_css_class("sv-btn");
    close_btn.add_css_class("icon-only");
    pill.append(&close_btn);

    let hint = gtk::Label::new(Some(pill_hint(active_kind, active_mode)));
    hint.add_css_class("capture-hint");
    hint.set_halign(gtk::Align::Center);
    hint.set_can_target(false);

    root.append(&pill);
    root.append(&hint);

    CapturePill {
        root,
        pill,
        hint,
        photo_btn,
        video_btn,
        mode_btns,
        audio_box,
        sys_audio_btn,
        mic_audio_btn,
        close_btn,
    }
}

fn draw_overlay_scene(
    cr: &cairo::Context,
    stage_surf: &cairo::ImageSurface,
    s: &CaptureState,
    widget_w: f64,
    widget_h: f64,
    override_rect: Option<RectI>,
) {
    let img_w = (s.stage.width as f64).max(1.0);
    let img_h = (s.stage.height as f64).max(1.0);
    let sx = widget_w / img_w;
    let sy = widget_h / img_h;

    // 1. Draw full frozen desktop crisp at 1:1
    let _ = cr.save();
    cr.scale(sx, sy);
    let _ = cr.set_source_surface(stage_surf, 0.0, 0.0);
    let _ = cr.paint();
    let _ = cr.restore();

    // 2. Dim whole backdrop
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.44);
    cr.rectangle(0.0, 0.0, widget_w, widget_h);
    let _ = cr.fill();

    // 3. Determine active cutout in image px
    let active_rect = override_rect.or_else(|| {
        if s.mode == CaptureMode::Rectangle && s.dragging {
            Some(RectI::from_points(
                s.drag_start.0,
                s.drag_start.1,
                s.drag_curr.0,
                s.drag_curr.1,
            ))
        } else if s.mode == CaptureMode::Window {
            s.hovered_win.map(|i| {
                s.windows[i]
                    .to_rect_i()
                    .clamp_to(s.stage.width, s.stage.height)
            })
        } else {
            None
        }
    });

    if let Some(r) = active_rect {
        if r.w > 1 && r.h > 1 {
            let rx = r.x as f64 * sx;
            let ry = r.y as f64 * sy;
            let rw = r.w as f64 * sx;
            let rh = r.h as f64 * sy;

            let _ = cr.save();
            cr.rectangle(rx, ry, rw, rh);
            cr.clip();
            cr.scale(sx, sy);
            let _ = cr.set_source_surface(stage_surf, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();

            // Dark halo + white line: visible on both light and dark screens
            cr.set_line_width(3.0);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.26);
            cr.rectangle(rx, ry, rw, rh);
            let _ = cr.stroke();
            cr.set_line_width(1.5);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
            cr.rectangle(rx, ry, rw, rh);
            let _ = cr.stroke();

            // Dimension pill
            draw_size_badge(cr, rx + rw, ry + rh, r.w, r.h, widget_w, widget_h);
        }
    } else if s.mode == CaptureMode::Freeform && s.dragging && s.freeform_pts.len() >= 2 {
        let _ = cr.save();
        cr.move_to(s.freeform_pts[0].0 * sx, s.freeform_pts[0].1 * sy);
        for &(px, py) in &s.freeform_pts[1..] {
            cr.line_to(px * sx, py * sy);
        }
        cr.close_path();
        cr.clip_preserve();
        cr.scale(sx, sy);
        let _ = cr.set_source_surface(stage_surf, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();

        for (lw, rgba) in [(3.5, (0.0, 0.0, 0.0, 0.38)), (1.5, (1.0, 1.0, 1.0, 0.98))] {
            cr.set_line_width(lw);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
            cr.move_to(s.freeform_pts[0].0 * sx, s.freeform_pts[0].1 * sy);
            for &(px, py) in &s.freeform_pts[1..] {
                cr.line_to(px * sx, py * sy);
            }
            let _ = cr.stroke();
        }
    }
}

fn draw_size_badge(
    cr: &cairo::Context,
    right: f64,
    bottom: f64,
    w: i32,
    h: i32,
    max_w: f64,
    max_h: f64,
) {
    let text = format!("{w} × {h}");
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(12.0);
    let ext = cr.text_extents(&text).ok();
    let tw = ext.as_ref().map(|e| e.width()).unwrap_or(72.0);
    let th = ext.as_ref().map(|e| e.height()).unwrap_or(14.0);
    let bw = tw + 18.0;
    let bh = th + 12.0;
    let bx = (right - bw).clamp(8.0, (max_w - bw - 8.0).max(8.0));
    let by = if bottom + bh + 10.0 < max_h {
        bottom + 8.0
    } else {
        (bottom - bh - 8.0).max(8.0)
    };
    trace_rounded_rect(cr, bx, by, bw, bh, 7.0);
    cr.set_source_rgba(0.08, 0.09, 0.13, 0.88);
    let _ = cr.fill_preserve();
    cr.set_line_width(1.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.18);
    let _ = cr.stroke();

    cr.move_to(bx + 9.0, by + bh - 6.0);
    cr.set_source_rgba(0.96, 0.97, 0.99, 0.98);
    let _ = cr.show_text(&text);
}
