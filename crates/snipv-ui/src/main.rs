mod canvas;
mod capture_overlay;
mod editor_window;
mod icons;
mod recorder;
mod render;
mod shell;
mod theme;

use capture_overlay::{
    CaptureOutcome, build_overlay_preview_widget, build_video_overlay_preview_widget,
    show_capture_overlay,
};
use editor_window::{EditorWindow, sample_annotated_document};
use gtk::prelude::*;
use gtk::{gio, glib, gsk};
use recorder::{
    RecordingHandle, build_recording_bar_preview, default_video_dir, show_recording_bar,
    start_recording,
};
use render::{generate_sample_desktop_rgba, generate_setup_notice_rgba, load_rgba_from_file};
use shell::ShellBridge;
use snipv_core::{
    CaptureKind, RecordingAudio, RectI, RgbaBuffer, SnipDocument, SnipSettings, ToolKind,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use theme::{
    EDITOR_H, EDITOR_W, apply_theme_classes, dynamic_css, load_css, resolve_is_dark,
};

const APP_ID: &str = "local.snipv.ui";

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if let Some(pos) = args.iter().position(|a| a == "--render-preview") {
        let Some(out_path) = args.get(pos + 1).cloned() else {
            eprintln!("usage: --render-preview <png-path> [--dark|--light] [--overlay|--crop|--editor]");
            return glib::ExitCode::FAILURE;
        };
        let is_dark = !args.iter().any(|a| a == "--light");
        let overlay_mode = args.iter().any(|a| a == "--overlay");
        let video_overlay_mode = args.iter().any(|a| a == "--video-overlay");
        let recording_bar_mode = args.iter().any(|a| a == "--recording-bar");
        let crop_mode = args.iter().any(|a| a == "--crop");
        let text_actions_mode = args.iter().any(|a| a == "--text-actions");
        // `--menu pen|highlighter|shapes|hide|eraser|more` also opens that menu in the picture
        let menu = args
            .iter()
            .position(|a| a == "--menu")
            .and_then(|i| args.get(i + 1))
            .cloned();
        // `--tool <letter>` picks a tool first (same letters as the keyboard shortcuts)
        let tool = args
            .iter()
            .position(|a| a == "--tool")
            .and_then(|i| args.get(i + 1))
            .cloned();
        return render_preview_png(
            &out_path,
            is_dark,
            overlay_mode,
            video_overlay_mode,
            recording_bar_mode,
            crop_mode,
            text_actions_mode,
            menu,
            tool,
        );
    }

    let background = args.iter().any(|a| a == "--background");
    let open_path = args
        .iter()
        .position(|a| a == "--open")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let capture_arg = args.iter().any(|a| a == "--capture");
    let capture_video_arg = args.iter().any(|a| a == "--capture-video");

    // `--open` and `--capture-video` forward to the primary instance via GApplication.
    if !background
        && !capture_video_arg
        && open_path.is_none()
        && activate_running(APP_ID, capture_arg, None)
    {
        return glib::ExitCode::SUCCESS;
    }

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    let state: Rc<RefCell<Option<Rc<SnipVApp>>>> = Rc::new(RefCell::new(None));

    {
        let st = Rc::clone(&state);
        app.connect_startup(move |app| {
            if let Some(s) = gtk::Settings::default() {
                s.set_gtk_error_bell(false);
            }
            *st.borrow_mut() = Some(SnipVApp::new(app));
            std::mem::forget(app.hold());
        });
    }

    {
        let st = Rc::clone(&state);
        app.connect_activate(move |_| {
            if let Some(ui) = st.borrow().as_ref() {
                ui.start_capture(false, CaptureKind::Photo);
            }
        });
    }

    {
        let st = Rc::clone(&state);
        app.connect_command_line(move |_app, cmd| {
            let cmd_args: Vec<String> = cmd
                .arguments()
                .into_iter()
                .skip(1)
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
            if let Some(ui) = st.borrow().as_ref() {
                if let Some(pos) = cmd_args.iter().position(|a| a == "--open") {
                    if let Some(path) = cmd_args.get(pos + 1) {
                        // Relative paths are relative to where the command was typed.
                        let mut full = PathBuf::from(path);
                        if full.is_relative() {
                            if let Some(cwd) = cmd.cwd() {
                                full = cwd.join(full);
                            }
                        }
                        ui.open_file(&full.to_string_lossy());
                        return glib::ExitCode::SUCCESS;
                    }
                }
                if cmd_args.iter().any(|a| a == "--capture-video") {
                    ui.start_capture(false, CaptureKind::Video);
                } else if !cmd_args.iter().any(|a| a == "--background") {
                    ui.start_capture(false, CaptureKind::Photo);
                }
            }
            glib::ExitCode::SUCCESS
        });
    }

    app.run()
}

fn activate_running(app_id: &str, capture: bool, open_path: Option<&str>) -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    let obj_path = format!("/{}", app_id.replace('.', "/"));
    let has_owner = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(app_id,).to_variant()),
            Some(glib::VariantTy::new("(b)").unwrap()),
            gio::DBusCallFlags::NONE,
            400,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.get::<(bool,)>())
        .map(|(b,)| b)
        .unwrap_or(false);
    if !has_owner {
        return false;
    }

    if let Some(path) = open_path {
        let _ = bus.call_sync(
            Some(app_id),
            &obj_path,
            "org.freedesktop.Application",
            "Open",
            Some(&(vec![path.to_string()], "").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            600,
            gio::Cancellable::NONE,
        );
        return true;
    }

    if capture || open_path.is_none() {
        let empty: std::collections::HashMap<String, glib::Variant> =
            std::collections::HashMap::new();
        let _ = bus.call_sync(
            Some(app_id),
            &obj_path,
            "org.freedesktop.Application",
            "Activate",
            Some(&(empty,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            600,
            gio::Cancellable::NONE,
        );
        return true;
    }
    false
}

struct SnipVApp {
    app: gtk::Application,
    shell: ShellBridge,
    settings: Rc<RefCell<SnipSettings>>,
    dyn_css: gtk::CssProvider,
    editor: RefCell<Option<Rc<EditorWindow>>>,
    capturing: Rc<RefCell<bool>>,
    /// Set while the screen is being recorded.
    recording: RefCell<Option<RecordingHandle>>,
}

impl SnipVApp {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let settings = Rc::new(RefCell::new(SnipSettings::load()));
        let is_dark = resolve_is_dark(settings.borrow().theme);
        let dyn_css = load_css(&dynamic_css(&settings.borrow(), is_dark));
        let shell = ShellBridge::new(app);
        recorder::sweep_stale_recording_files();
        editor_window::sweep_stale_share_files();

        Rc::new(Self {
            app: app.clone(),
            shell,
            settings,
            dyn_css,
            editor: RefCell::new(None),
            capturing: Rc::new(RefCell::new(false)),
            recording: RefCell::new(None),
        })
    }

    fn ensure_editor(self: &Rc<Self>, initial_doc: SnipDocument) -> Rc<EditorWindow> {
        if let Some(ed) = self.editor.borrow().as_ref() {
            return Rc::clone(ed);
        }
        let weak_self = Rc::downgrade(self);
        let ed = EditorWindow::new(
            Some(&self.app),
            self.shell.clone(),
            Rc::clone(&self.settings),
            self.dyn_css.clone(),
            initial_doc,
            Rc::new(move || {
                if let Some(me) = weak_self.upgrade() {
                    me.start_capture(true, CaptureKind::Photo);
                }
            }),
        );
        *self.editor.borrow_mut() = Some(Rc::clone(&ed));
        ed
    }

    /// Tells the user something in plain words: as a toast when the editor is on screen,
    /// otherwise as a normal desktop notification (so a failure is never silent).
    fn tell(&self, msg: &str) {
        let editor = self.editor.borrow().clone();
        if let Some(ed) = editor.filter(|ed| ed.win.is_visible()) {
            ed.show_toast(msg);
            return;
        }
        let note = gio::Notification::new("Snippit");
        note.set_body(Some(msg));
        self.app.send_notification(Some("snippit-status"), &note);
    }

    fn open_file(self: &Rc<Self>, path: &str) {
        let p = std::path::Path::new(path);
        let is_video = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mp4" | "webm" | "mkv" | "mov"));
        if is_video {
            let placeholder = RgbaBuffer::new_empty(64, 64);
            let ed = self.ensure_editor(SnipDocument::new(placeholder));
            ed.load_video(p);
            return;
        }
        match load_rgba_from_file(p) {
            Ok(buf) => {
                let ed = self.ensure_editor(SnipDocument::new(buf.clone()));
                ed.load_picture(buf);
            }
            Err(e) => eprintln!("snipv --open error: {e}"),
        }
    }

    /// `use_delay`: true for the editor's New button (honours the chosen delay, so a menu can
    /// be opened first); false for the Win+Shift+S / Win+Shift+R hotkey, which is always instant.
    fn start_capture(self: &Rc<Self>, use_delay: bool, kind: CaptureKind) {
        // Win+Shift+R while recording = stop and save (the same key starts and stops).
        if kind == CaptureKind::Video {
            let running = self.recording.borrow().clone();
            if let Some(handle) = running {
                handle.stop_and_save();
                return;
            }
        }
        if *self.capturing.borrow() {
            return;
        }
        *self.capturing.borrow_mut() = true;

        // Hide existing editor temporarily so it doesn't appear inside the stage capture
        let editor_was_visible = self
            .editor
            .borrow()
            .as_ref()
            .is_some_and(|ed| ed.win.is_visible());
        if editor_was_visible {
            if let Some(ed) = self.editor.borrow().as_ref() {
                ed.win.set_visible(false);
            }
        }

        let me = Rc::clone(self);
        let delay = if use_delay {
            self.settings.borrow().delay_secs
        } else {
            0
        };
        let run = move || {
            let Some(cap) = me.shell.capture_stage() else {
                *me.capturing.borrow_mut() = false;
                // No fake screenshot: if a picture is already open, keep it; otherwise show
                // a plain notice. Neither is copied or saved.
                if let Some(ed) = me.editor.borrow().as_ref() {
                    ed.present();
                    ed.show_toast("Could not grab the screen · log out and in once to finish setup");
                    return;
                }
                let notice =
                    generate_setup_notice_rgba(resolve_is_dark(me.settings.borrow().theme));
                let ed = me.ensure_editor(SnipDocument::new(notice.clone()));
                ed.load_picture(notice);
                return;
            };

            let stage_path = PathBuf::from(&cap.png_path);
            let loaded = load_rgba_from_file(&stage_path);
            let _ = std::fs::remove_file(&stage_path);
            let Ok(stage_buf) = loaded else {
                *me.capturing.borrow_mut() = false;
                return;
            };

            let (is_dark, mode, delay_secs, init_audio) = {
                let s = me.settings.borrow();
                (
                    resolve_is_dark(s.theme),
                    s.last_capture_mode,
                    s.delay_secs,
                    RecordingAudio {
                        system: s.record_system_audio,
                        mic: s.record_mic_audio,
                    },
                )
            };
            let me_done = Rc::clone(&me);
            show_capture_overlay(
                &me.app,
                stage_buf,
                cap.windows,
                cap.scale,
                kind,
                mode,
                delay_secs,
                init_audio,
                is_dark,
                Rc::new(move |outcome, chosen_mode, _chosen_delay, chosen_audio| {
                    *me_done.capturing.borrow_mut() = false;
                    {
                        let mut s = me_done.settings.borrow_mut();
                        s.last_capture_mode = chosen_mode;
                        s.record_system_audio = chosen_audio.system;
                        s.record_mic_audio = chosen_audio.mic;
                        let _ = s.save();
                    }
                    match outcome {
                        Some(CaptureOutcome::Photo(buf)) => {
                            let ed = me_done.ensure_editor(SnipDocument::new(buf.clone()));
                            ed.load_capture(buf);
                        }
                        Some(CaptureOutcome::Video { area, audio }) => {
                            let dest_dir =
                                default_video_dir(&me_done.settings.borrow().video_save_dir);
                            me_done.shell.set_recording_area(area);
                            match start_recording(&me_done.shell, area, audio, dest_dir) {
                                Ok(rec) => {
                                    let me_rec = Rc::clone(&me_done);
                                    let handle = show_recording_bar(
                                        &me_done.app,
                                        rec,
                                        is_dark,
                                        move |path, err| {
                                            *me_rec.recording.borrow_mut() = None;
                                            if let Some(p) = path {
                                                // The picture pane stays empty behind the
                                                // video; never a made-up screenshot.
                                                let blank = snipv_core::RgbaBuffer::new_empty(64, 36);
                                                let ed =
                                                    me_rec.ensure_editor(SnipDocument::new(blank));
                                                ed.load_video(&p);
                                            } else if let Some(msg) = err {
                                                me_rec.tell(&msg);
                                            } else if editor_was_visible {
                                                if let Some(ed) = me_rec.editor.borrow().as_ref() {
                                                    ed.present();
                                                }
                                            }
                                        },
                                    );
                                    *me_done.recording.borrow_mut() = Some(handle);
                                }
                                Err(msg) => {
                                    eprintln!("snipv start recording failed: {msg}");
                                    if editor_was_visible {
                                        if let Some(ed) = me_done.editor.borrow().as_ref() {
                                            ed.present();
                                        }
                                    }
                                    me_done.tell("The screen recording could not start");
                                }
                            }
                        }
                        None => {
                            if editor_was_visible {
                                if let Some(ed) = me_done.editor.borrow().as_ref() {
                                    ed.present();
                                }
                            }
                        }
                    }
                }),
            );
        };

        if delay > 0 {
            glib::timeout_add_local_once(Duration::from_secs(delay as u64), run);
        } else {
            glib::timeout_add_local_once(Duration::from_millis(80), run);
        }
    }
}

fn render_preview_png(
    out_path: &str,
    is_dark: bool,
    overlay_mode: bool,
    video_overlay_mode: bool,
    recording_bar_mode: bool,
    crop_mode: bool,
    text_actions_mode: bool,
    menu: Option<String>,
    tool: Option<String>,
) -> glib::ExitCode {
    if let Err(e) = gtk::init() {
        eprintln!("gtk::init failed: {e}");
        return glib::ExitCode::FAILURE;
    }
    let settings = Rc::new(RefCell::new(SnipSettings::default()));
    let dyn_css = load_css(&dynamic_css(&settings.borrow(), is_dark));

    let (win_w, win_h) = if recording_bar_mode {
        (460, 120)
    } else {
        (EDITOR_W + 48, EDITOR_H + 48)
    };
    let win = gtk::Window::builder()
        .decorated(false)
        .default_width(win_w)
        .default_height(win_h)
        .build();
    apply_theme_classes(&win, is_dark);

    let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
    backdrop.add_css_class("snipv-preview-backdrop");
    backdrop.set_hexpand(true);
    backdrop.set_vexpand(true);

    let mut menu_button: Option<gtk::MenuButton> = None;
    let content_widget: gtk::Widget = if recording_bar_mode {
        let bar = build_recording_bar_preview(is_dark);
        bar.set_halign(gtk::Align::Center);
        bar.set_valign(gtk::Align::Center);
        bar.set_margin_top(20);
        bar.set_margin_bottom(20);
        bar.set_margin_start(20);
        bar.set_margin_end(20);
        bar.upcast()
    } else if overlay_mode || video_overlay_mode {
        let stage = generate_sample_desktop_rgba(1280, 800, is_dark);
        let ov = if video_overlay_mode {
            build_video_overlay_preview_widget(stage, RectI::new(160, 120, 740, 480), is_dark)
        } else {
            build_overlay_preview_widget(stage, RectI::new(160, 120, 740, 480), is_dark)
        };
        ov.set_size_request(EDITOR_W, EDITOR_H);
        ov.set_margin_top(24);
        ov.set_margin_bottom(24);
        ov.set_margin_start(24);
        ov.set_margin_end(24);
        ov.upcast()
    } else {
        let (doc, crop_rect) = sample_annotated_document(is_dark, crop_mode);
        let ed = EditorWindow::new(
            None,
            ShellBridge::disconnected(),
            settings,
            dyn_css,
            doc,
            Rc::new(|| {}),
        );
        if crop_mode {
            ed.select_tool(ToolKind::Crop);
            if let Some(cr) = crop_rect {
                ed.set_crop_rect(cr);
            }
        }
        if text_actions_mode {
            ed.show_sample_text_actions();
        }
        match tool.as_deref() {
            Some("v") => {
                ed.select_tool(ToolKind::Select);
                // Show the arrow selected, with its grab-handles
                let mut s = ed.canvas.state.borrow_mut();
                s.session.doc.selected = s
                    .session
                    .doc
                    .annotations
                    .iter()
                    .position(|a| matches!(a, snipv_core::Annotation::Arrow { .. }));
            }
            Some("a") => ed.select_tool(ToolKind::Arrow),
            Some("h") => ed.select_tool(ToolKind::Highlighter),
            Some("b") => ed.select_tool(ToolKind::Blur),
            Some("t") => ed.select_tool(ToolKind::Text),
            _ => {}
        }
        menu_button = match menu.as_deref() {
            Some("pen") => Some(ed.pen_menu.clone()),
            Some("highlighter") => Some(ed.hl_menu.clone()),
            Some("shapes") => Some(ed.shapes_menu.clone()),
            Some("hide") => Some(ed.redact_menu.clone()),
            Some("eraser") => Some(ed.eraser_menu.clone()),
            Some("more") => Some(ed.settings_menu.clone()),
            _ => None,
        };
        ed.win.set_child(gtk::Widget::NONE);
        ed.frame.add_css_class("preview-shadow");
        ed.frame.set_size_request(EDITOR_W, EDITOR_H);
        ed.frame.set_margin_top(24);
        ed.frame.set_margin_bottom(24);
        ed.frame.set_margin_start(24);
        ed.frame.set_margin_end(24);
        ed.frame.clone().upcast()
    };

    backdrop.append(&content_widget);
    win.set_child(Some(&backdrop));
    win.present();

    let ctx = glib::MainContext::default();
    let max_wait = std::time::Instant::now() + Duration::from_millis(1200);
    while std::time::Instant::now() < max_wait {
        while ctx.pending() {
            ctx.iteration(false);
        }
        if backdrop.width() > 0 && backdrop.height() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    let settle = std::time::Instant::now() + Duration::from_millis(90);
    while std::time::Instant::now() < settle {
        while ctx.pending() {
            ctx.iteration(false);
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let paintable = gtk::WidgetPaintable::new(Some(&backdrop));
    let snapshot = gtk::Snapshot::new();

    // Open the requested menu and let it lay out before taking the picture
    let mut open_menu: Option<(gtk::Popover, f32, f32)> = None;
    if let Some(mb) = &menu_button {
        mb.popup();
        let settle = std::time::Instant::now() + Duration::from_millis(350);
        while std::time::Instant::now() < settle {
            while ctx.pending() {
                ctx.iteration(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let (Some(pop), Some(b)) = (mb.popover(), mb.compute_bounds(&backdrop)) {
            let x = (b.x() + b.width() * 0.5 - pop.width() as f32 * 0.5)
                .clamp(8.0, (backdrop.width() - pop.width() - 8).max(8) as f32);
            open_menu = Some((pop, x, b.y() + b.height()));
        }
    }
    paintable.snapshot(&snapshot, backdrop.width() as f64, backdrop.height() as f64);
    if let Some((pop, x, y)) = &open_menu {
        snapshot.translate(&gtk::graphene::Point::new(*x, *y));
        let pp = gtk::WidgetPaintable::new(Some(pop));
        pp.snapshot(&snapshot, pop.width() as f64, pop.height() as f64);
    }

    let result = (|| -> Result<(), String> {
        let node = snapshot.to_node().ok_or("snapshot produced no render node")?;
        let surface = win.surface().ok_or("window has no GDK surface")?;
        let renderer =
            gsk::Renderer::for_surface(&surface).ok_or("could not create GSK renderer")?;
        let texture = renderer.render_texture(&node, None);
        texture
            .save_to_png(out_path)
            .map_err(|e| format!("save_to_png: {e}"))?;
        Ok(())
    })();

    win.close();
    if let Err(e) = result {
        eprintln!("render-preview failed: {e}");
        return glib::ExitCode::FAILURE;
    }
    glib::ExitCode::SUCCESS
}
