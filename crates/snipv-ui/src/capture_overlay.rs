use crate::render::{rgba_to_cairo_surface, trace_rounded_rect};
use crate::theme::apply_theme_classes;
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use snipv_core::{
    CaptureMode, RectI, RgbaBuffer, WindowRect, crop_rgba, freeform_mask_crop, hit_test_window,
};
use std::cell::RefCell;
use std::rc::Rc;

/// Shows the fullscreen frozen-stage capture overlay (Windows 11 Win+Shift+S style)
/// and invokes `on_captured(Some(cropped_rgba))` or `on_captured(None)` on Escape/Close.
pub fn show_capture_overlay(
    app: &gtk::Application,
    stage: RgbaBuffer,
    windows: Vec<WindowRect>,
    stage_scale: f64,
    initial_mode: CaptureMode,
    initial_delay_secs: u32,
    is_dark: bool,
    on_captured: Rc<dyn Fn(Option<RgbaBuffer>, CaptureMode, u32)>,
) {
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .decorated(false)
        .title("SnipV Capture")
        .build();
    win.add_css_class("snipv-overlay");
    apply_theme_classes(&win, is_dark);

    let root = gtk::Overlay::new();
    let stage_surf = match rgba_to_cairo_surface(&stage) {
        Ok(s) => Rc::new(s),
        Err(e) => {
            eprintln!("snipv capture surface failed: {e}");
            on_captured(None, initial_mode, initial_delay_secs);
            return;
        }
    };

    let state = Rc::new(RefCell::new(CaptureState {
        mode: initial_mode,
        delay_secs: initial_delay_secs,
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
    da.set_cursor_from_name(Some("crosshair"));

    let st_draw = Rc::clone(&state);
    let surf_draw = Rc::clone(&stage_surf);
    da.set_draw_func(move |_da, cr, width, height| {
        let s = st_draw.borrow();
        draw_overlay_scene(cr, &surf_draw, &s, width as f64, height as f64, None);
    });
    root.set_child(Some(&da));

    // Top-center frosted-glass Windows 11 capture mode pill
    let (pill, mode_btns, delay_btn, close_btn) = build_capture_pill(initial_mode, initial_delay_secs);
    pill.set_halign(gtk::Align::Center);
    pill.set_valign(gtk::Align::Start);
    pill.set_margin_top(18);
    root.add_overlay(&pill);

    // Wire mode buttons
    for (mode, btn) in mode_btns.iter() {
        let m = *mode;
        let st = Rc::clone(&state);
        let btns = mode_btns.clone();
        let da_ref = da.clone();
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        btn.connect_clicked(move |_| {
            for (bm, b) in btns.iter() {
                if *bm == m {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            {
                let mut s = st.borrow_mut();
                s.mode = m;
                s.dragging = false;
                s.freeform_pts.clear();
            }
            if m == CaptureMode::Fullscreen {
                let (full, delay) = {
                    let mut s = st.borrow_mut();
                    if s.finished {
                        return;
                    }
                    s.finished = true;
                    (s.stage.clone(), s.delay_secs)
                };
                win_ref.close();
                cb(Some(full), CaptureMode::Fullscreen, delay);
            } else {
                da_ref.set_cursor_from_name(Some(if m == CaptureMode::Window {
                    "pointer"
                } else {
                    "crosshair"
                }));
                da_ref.queue_draw();
            }
        });
    }

    // Wire delay toggle button (cycles 0s -> 3s -> 5s -> 10s -> 0s)
    {
        let st = Rc::clone(&state);
        let dbtn = delay_btn.clone();
        delay_btn.connect_clicked(move |_| {
            let mut s = st.borrow_mut();
            s.delay_secs = match s.delay_secs {
                0 => 3,
                3 => 5,
                5 => 10,
                _ => 0,
            };
            dbtn.set_label(&delay_label(s.delay_secs));
        });
    }

    // Wire close button
    {
        let st = Rc::clone(&state);
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        close_btn.connect_clicked(move |_| {
            let (m, d) = {
                let mut s = st.borrow_mut();
                if s.finished {
                    return;
                }
                s.finished = true;
                (s.mode, s.delay_secs)
            };
            win_ref.close();
            cb(None, m, d);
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
        drag.connect_drag_begin(move |_, x, y| {
            let mut s = st.borrow_mut();
            let (sx, sy) =
                widget_to_stage_px(&s, x, y, da_ref.width() as f64, da_ref.height() as f64);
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
        drag.connect_drag_end(move |_, _, _| {
            let outcome = {
                let mut s = st.borrow_mut();
                if !s.dragging || s.finished {
                    return;
                }
                s.dragging = false;
                let res = match s.mode {
                    CaptureMode::Rectangle => {
                        let r = RectI::from_points(
                            s.drag_start.0,
                            s.drag_start.1,
                            s.drag_curr.0,
                            s.drag_curr.1,
                        )
                        .clamp_to(s.stage.width, s.stage.height);
                        if r.w >= 6 && r.h >= 6 {
                            Some(crop_rgba(&s.stage, r))
                        } else {
                            None
                        }
                    }
                    CaptureMode::Freeform => {
                        freeform_mask_crop(&s.stage, &s.freeform_pts).map(|(b, _)| b)
                    }
                    CaptureMode::Window => {
                        let idx = hit_test_window(&s.windows, s.drag_curr.0, s.drag_curr.1)
                            .or(s.hovered_win);
                        idx.map(|i| {
                            let wr = &s.windows[i];
                            crop_rgba(&s.stage, wr.to_rect_i())
                        })
                    }
                    CaptureMode::Fullscreen => Some(s.stage.clone()),
                };
                if res.is_some() {
                    s.finished = true;
                }
                res.map(|b| (b, s.mode, s.delay_secs))
            };
            if let Some((buf, m, d)) = outcome {
                win_ref.close();
                cb(Some(buf), m, d);
            }
        });
    }
    da.add_controller(drag);

    // Escape cancels overlay
    let keys = gtk::EventControllerKey::new();
    {
        let st = Rc::clone(&state);
        let win_ref = win.clone();
        let cb = Rc::clone(&on_captured);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                let (m, d) = {
                    let mut s = st.borrow_mut();
                    if s.finished {
                        return glib::Propagation::Stop;
                    }
                    s.finished = true;
                    (s.mode, s.delay_secs)
                };
                win_ref.close();
                cb(None, m, d);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
    }
    win.add_controller(keys);

    win.set_child(Some(&root));
    win.fullscreen();
    win.present();
}

/// Builds a headless preview widget of the Capture Overlay for `--render-preview --overlay`.
pub fn build_overlay_preview_widget(
    stage: RgbaBuffer,
    selection: RectI,
    is_dark: bool,
) -> gtk::Overlay {
    let root = gtk::Overlay::new();
    let surf = Rc::new(rgba_to_cairo_surface(&stage).expect("overlay preview surface"));
    let state = CaptureState {
        mode: CaptureMode::Rectangle,
        delay_secs: 0,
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

    let (pill, _, _, _) = build_capture_pill(CaptureMode::Rectangle, 0);
    pill.set_halign(gtk::Align::Center);
    pill.set_valign(gtk::Align::Start);
    pill.set_margin_top(18);
    if is_dark {
        pill.add_css_class("glass");
    }
    root.add_overlay(&pill);
    root
}

struct CaptureState {
    mode: CaptureMode,
    delay_secs: u32,
    stage: RgbaBuffer,
    #[allow(dead_code)]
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

fn delay_label(secs: u32) -> String {
    if secs == 0 {
        "⏱ No delay".to_string()
    } else {
        format!("⏱ {secs}s")
    }
}

fn build_capture_pill(
    active_mode: CaptureMode,
    delay_secs: u32,
) -> (
    gtk::Box,
    Vec<(CaptureMode, gtk::Button)>,
    gtk::Button,
    gtk::Button,
) {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    pill.add_css_class("capture-pill");
    pill.add_css_class("glass");

    let modes = [
        (CaptureMode::Rectangle, "▭ Rectangle"),
        (CaptureMode::Window, "❐ Window"),
        (CaptureMode::Fullscreen, "⛶ Fullscreen"),
        (CaptureMode::Freeform, "✎ Freeform"),
    ];
    let mut mode_btns = Vec::new();
    for (mode, label) in modes {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("tool-btn");
        if mode == active_mode {
            btn.add_css_class("active");
        }
        pill.append(&btn);
        mode_btns.push((mode, btn));
    }

    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.add_css_class("snipv-sep");
    pill.append(&sep);

    let delay_btn = gtk::Button::with_label(&delay_label(delay_secs));
    delay_btn.add_css_class("action-btn");
    delay_btn.set_tooltip_text(Some("Click to cycle snip delay (0s / 3s / 5s / 10s)"));
    pill.append(&delay_btn);

    let close_btn = gtk::Button::with_label("✕");
    close_btn.add_css_class("action-btn");
    close_btn.set_tooltip_text(Some("Cancel snip (Esc)"));
    pill.append(&close_btn);

    (pill, mode_btns, delay_btn, close_btn)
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
            s.hovered_win.map(|i| s.windows[i].to_rect_i())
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

            cr.set_line_width(2.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
            cr.rectangle(rx + 0.5, ry + 0.5, rw - 1.0, rh - 1.0);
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

        cr.set_line_width(2.2);
        cr.set_source_rgba(0.38, 0.65, 0.98, 0.95);
        cr.move_to(s.freeform_pts[0].0 * sx, s.freeform_pts[0].1 * sy);
        for &(px, py) in &s.freeform_pts[1..] {
            cr.line_to(px * sx, py * sy);
        }
        let _ = cr.stroke();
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
    let text = format!("{w} × {h} px");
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
