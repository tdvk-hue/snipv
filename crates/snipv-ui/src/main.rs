mod canvas;
mod editor_window;
mod icons;
mod recorder;
mod render;
mod shell;
mod theme;

use editor_window::{EditorWindow, sample_annotated_document};
use gtk::prelude::*;
use gtk::{gio, glib, gsk};
use recorder::{
    RecordingHandle, build_recording_bar_preview, default_video_dir, show_recording_bar,
    start_recording,
};
use render::{generate_setup_notice_rgba, load_rgba_from_file};
use shell::{ShellBridge, runtime_dir, sync_capture_mode_gsettings};
use snipv_core::{
    CaptureKind, CaptureMode, RecordArea, RecordingAudio, RectI, SnipDocument, SnipSettings,
    ToolKind, freeform_mask_crop, stage_rect_to_logical,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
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
            eprintln!("usage: --render-preview <png-path> [--dark|--light] [--home|--crop|--text-actions|--recording-bar]");
            return glib::ExitCode::FAILURE;
        };
        let is_dark = !args.iter().any(|a| a == "--light");
        let overlay_mode = args.iter().any(|a| a == "--overlay");
        let video_overlay_mode = args.iter().any(|a| a == "--video-overlay");
        let recording_bar_mode = args.iter().any(|a| a == "--recording-bar");
        let home_mode = args.iter().any(|a| a == "--home");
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
            home_mode,
            crop_mode,
            text_actions_mode,
            menu,
            tool,
        );
    }

    let background = args.iter().any(|a| a == "--background");
    // A plain launch (no arguments) opens the compact Home window (like Windows Snipping Tool).
    if !background && args.is_empty() && activate_running(APP_ID) {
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
                ui.show_home_or_present();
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
                // What the Shell's capture layer hands back (see extension/overlay.js).
                let arg_after = |flag: &str| {
                    cmd_args
                        .iter()
                        .position(|a| a == flag)
                        .and_then(|i| cmd_args.get(i + 1))
                        .cloned()
                };
                if let Some(png) = arg_after("--shell-snip") {
                    ui.snip_from_shell(&png, arg_after("--shell-polygon").as_deref());
                    return glib::ExitCode::SUCCESS;
                }
                if let Some(pos) = cmd_args.iter().position(|a| a == "--shell-record") {
                    let nums: Vec<i32> = cmd_args[pos + 1..]
                        .iter()
                        .take(8)
                        .filter_map(|a| a.parse().ok())
                        .collect();
                    if let [x, y, w, h, sys, mic, stage_w, stage_h] = nums[..] {
                        ui.record_from_shell((x, y, w, h), sys != 0, mic != 0, (stage_w, stage_h));
                    }
                    return glib::ExitCode::SUCCESS;
                }
                if cmd_args.iter().any(|a| a == "--shell-cancel") {
                    ui.capture_cancelled();
                    return glib::ExitCode::SUCCESS;
                }
                if cmd_args.iter().any(|a| a == "--tuck-away") {
                    ui.tuck_away();
                    return glib::ExitCode::SUCCESS;
                }
                if cmd_args.iter().any(|a| a == "--home") {
                    ui.show_home_or_present();
                } else if cmd_args.iter().any(|a| a == "--capture-video") {
                    ui.start_capture(false, CaptureKind::Video, None);
                } else if cmd_args.iter().any(|a| a == "--capture") {
                    ui.start_capture(false, CaptureKind::Photo, None);
                } else if !cmd_args.iter().any(|a| a == "--background") {
                    ui.show_home_or_present();
                }
            }
            glib::ExitCode::SUCCESS
        });
    }

    app.run()
}

fn activate_running(app_id: &str) -> bool {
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
    true
}

struct SnipVApp {
    app: gtk::Application,
    shell: ShellBridge,
    settings: Rc<RefCell<SnipSettings>>,
    dyn_css: gtk::CssProvider,
    editor: RefCell<Option<Rc<EditorWindow>>>,
    /// The editor was hidden so it would not be in the picture; bring it back on cancel.
    editor_hidden_for_capture: std::cell::Cell<bool>,
    /// Generation counter so a shortcut press cancels any pending delayed `New` capture.
    capture_delay_gen: std::cell::Cell<u64>,
    /// The editor was put out of the way because the user clicked another window
    /// (`--tuck-away`); opening Snippit again brings the same picture back.
    editor_tucked_away: std::cell::Cell<bool>,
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
        sweep_stale_stage_files();

        let me = Rc::new(Self {
            app: app.clone(),
            shell,
            settings,
            dyn_css,
            editor: RefCell::new(None),
            editor_hidden_for_capture: std::cell::Cell::new(false),
            capture_delay_gen: std::cell::Cell::new(0),
            editor_tucked_away: std::cell::Cell::new(false),
            recording: RefCell::new(None),
        });
        me.register_actions();
        me
    }

    /// Registers `org.gtk.Actions` handlers so the Shell can deliver capture results directly
    /// over D-Bus without spawning a subprocess on every snip or cancel.
    fn register_actions(self: &Rc<Self>) {
        let snip = gio::SimpleAction::new("shell-snip", Some(glib::VariantTy::STRING));
        {
            let me = Rc::downgrade(self);
            snip.connect_activate(move |_, param| {
                let Some(ui) = me.upgrade() else { return };
                let Some(payload) = param.and_then(|v| v.str()) else { return };
                let (png, poly) = match payload.split_once('\n') {
                    Some((p, j)) => (p, Some(j)),
                    None => (payload, None),
                };
                ui.snip_from_shell(png, poly);
            });
        }
        self.app.add_action(&snip);

        let record = gio::SimpleAction::new("shell-record", Some(glib::VariantTy::STRING));
        {
            let me = Rc::downgrade(self);
            record.connect_activate(move |_, param| {
                let Some(ui) = me.upgrade() else { return };
                let Some(payload) = param.and_then(|v| v.str()) else { return };
                let nums: Vec<i32> = payload.split(',').filter_map(|s| s.parse().ok()).collect();
                if let [x, y, w, h, sys, mic, sw, sh] = nums[..] {
                    ui.record_from_shell((x, y, w, h), sys != 0, mic != 0, (sw, sh));
                }
            });
        }
        self.app.add_action(&record);

        let cancel = gio::SimpleAction::new("shell-cancel", None);
        {
            let me = Rc::downgrade(self);
            cancel.connect_activate(move |_, _| {
                if let Some(ui) = me.upgrade() {
                    ui.capture_cancelled();
                }
            });
        }
        self.app.add_action(&cancel);

        let stop_rec = gio::SimpleAction::new("stop-recording", None);
        {
            let me = Rc::downgrade(self);
            stop_rec.connect_activate(move |_, _| {
                if let Some(ui) = me.upgrade() {
                    ui.stop_recording();
                }
            });
        }
        self.app.add_action(&stop_rec);
    }

    fn stop_recording(&self) {
        let running = self.recording.borrow().clone();
        if let Some(handle) = running {
            handle.stop_and_save();
        }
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
            Rc::new(move |kind, mode| {
                if let Some(me) = weak_self.upgrade() {
                    me.start_capture(true, kind, Some(mode));
                }
            }),
        );
        *self.editor.borrow_mut() = Some(Rc::clone(&ed));
        ed
    }

    /// The user clicked another window: the editor steps aside (hidden, nothing lost).
    /// Not while a capture is being picked, and never the Home window's first start.
    fn tuck_away(&self) {
        if self.editor_hidden_for_capture.get() {
            return;
        }
        if let Some(ed) = self.editor.borrow().as_ref().filter(|ed| ed.win.is_visible()) {
            ed.tuck_away();
            self.editor_tucked_away.set(true);
        }
    }

    fn show_home_or_present(self: &Rc<Self>) {
        if self.editor_tucked_away.replace(false) {
            if let Some(ed) = self.editor.borrow().as_ref().filter(|ed| !ed.win.is_visible()) {
                ed.present();
                return;
            }
        }
        if let Some(ed) = self.editor.borrow().as_ref() {
            if ed.win.is_visible() && !ed.is_home() {
                ed.present();
            } else {
                ed.show_home();
            }
            return;
        }
        let blank = snipv_core::RgbaBuffer::new_empty(64, 36);
        let ed = self.ensure_editor(SnipDocument::new(blank));
        ed.show_home();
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
            let placeholder = snipv_core::RgbaBuffer::new_empty(64, 64);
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

    /// Asks the Shell to show its capture layer (see `extension/overlay.js`). The capture
    /// screen is not a window of ours: only the compositor can float above everything.
    ///
    /// `use_delay`: true for the editor's New button (honours the chosen delay, so a menu can
    /// be opened first); false for a hotkey or command, which is always instant.
    fn start_capture(
        self: &Rc<Self>,
        use_delay: bool,
        kind: CaptureKind,
        explicit_mode: Option<CaptureMode>,
    ) {
        if let Some(mode) = explicit_mode {
            sync_capture_mode_gsettings(mode);
        }
        // Win+Shift+R while recording = stop and save (the same key starts and stops).
        if kind == CaptureKind::Video {
            let running = self.recording.borrow().clone();
            if let Some(handle) = running {
                handle.stop_and_save();
                return;
            }
        }

        let seq = self.capture_delay_gen.get().wrapping_add(1);
        self.capture_delay_gen.set(seq);

        // Keep the editor (and its frosted glass pane) out of the picture.
        let mut hid_editor = false;
        let editor = self.editor.borrow().clone();
        if let Some(ed) = editor.filter(|ed| ed.win.is_visible()) {
            ed.hide_for_capture();
            self.editor_hidden_for_capture.set(true);
            hid_editor = true;
            let ed_unmap = Rc::clone(&ed);
            let me_unmap = Rc::clone(self);
            glib::timeout_add_local_once(Duration::from_millis(45), move || {
                if me_unmap.capture_delay_gen.get() == seq && me_unmap.editor_hidden_for_capture.get()
                {
                    ed_unmap.win.set_visible(false);
                }
            });
        }

        let me = Rc::clone(self);
        let delay = if use_delay {
            self.settings.borrow().delay_secs
        } else {
            0
        };
        let run = move || {
            if me.capture_delay_gen.get() != seq {
                return;
            }
            if kind == CaptureKind::Photo && explicit_mode == Some(CaptureMode::Fullscreen) {
                if let Some(png) = me.shell.capture_stage() {
                    me.snip_from_shell(&png, None);
                    return;
                }
            }
            let freeze_pref = me.settings.borrow().freeze_on_capture;
            let kind_name = if kind == CaptureKind::Video {
                "video"
            } else if delay > 0 || freeze_pref {
                "photo-freeze"
            } else {
                "photo"
            };
            if me.shell.begin_capture(kind_name) {
                return;
            }
            // The Shell helper is not loaded (first install, before logging out and in).
            // No fake screenshot: keep the current picture, or show a plain notice.
            me.editor_hidden_for_capture.set(false);
            if let Some(ed) = me.editor.borrow().as_ref() {
                ed.present();
                ed.show_toast("Could not grab the screen · log out and in once to finish setup");
                return;
            }
            let notice = generate_setup_notice_rgba(resolve_is_dark(me.settings.borrow().theme));
            let ed = me.ensure_editor(SnipDocument::new(notice.clone()));
            ed.load_picture(notice);
        };

        if delay > 0 {
            glib::timeout_add_local_once(Duration::from_secs(delay as u64), run);
        } else if hid_editor {
            // Opacity hits 0 synchronously, unmap commits at 45 ms, then GNOME finishes any fade.
            glib::timeout_add_local_once(Duration::from_millis(220), run);
        } else {
            run();
        }
    }

    /// The capture layer was closed without choosing anything.
    fn capture_cancelled(&self) {
        self.capture_delay_gen.set(self.capture_delay_gen.get().wrapping_add(1));
        if self.editor_hidden_for_capture.replace(false) {
            if let Some(ed) = self.editor.borrow().as_ref() {
                ed.present();
            }
        }
    }

    /// The Shell cut the chosen area out of the frozen screen and saved it as `png`
    /// (and, for a freeform snip, the outline as a list of points in `polygon_json`).
    fn snip_from_shell(self: &Rc<Self>, png: &str, polygon_json: Option<&str>) {
        self.capture_delay_gen.set(self.capture_delay_gen.get().wrapping_add(1));
        self.editor_hidden_for_capture.set(false);
        let png_path = PathBuf::from(png);
        if !is_safe_stage_file(&png_path) {
            eprintln!("snipv: rejected unsafe shell-snip png path: {}", png_path.display());
            self.tell("The snip could not be read");
            return;
        }
        let loaded = load_rgba_from_file(&png_path);
        let _ = std::fs::remove_file(&png_path);
        let polygon: Option<Vec<(f64, f64)>> = polygon_json.and_then(|file| {
            let poly_path = Path::new(file);
            if !is_safe_stage_file(poly_path) {
                eprintln!(
                    "snipv: rejected unsafe shell-snip polygon path: {}",
                    poly_path.display()
                );
                return None;
            }
            let text = std::fs::read_to_string(poly_path).ok();
            let _ = std::fs::remove_file(poly_path);
            serde_json::from_str(&text?).ok()
        });
        let Ok(mut buf) = loaded else {
            self.tell("The snip could not be read");
            return;
        };
        if let Some(points) = polygon.filter(|p| p.len() >= 3) {
            // Everything outside the drawn outline becomes see-through.
            if let Some((masked, _)) = freeform_mask_crop(&buf, &points) {
                buf = masked;
            }
        }
        let ed = self.ensure_editor(SnipDocument::new(buf.clone()));
        ed.load_capture(buf);
    }

    /// The Shell reports the area to record (logical pixels; all zero = the whole screen).
    fn record_from_shell(
        self: &Rc<Self>,
        (x, y, w, h): (i32, i32, i32, i32),
        system: bool,
        mic: bool,
        (stage_w, stage_h): (i32, i32),
    ) {
        self.capture_delay_gen.set(self.capture_delay_gen.get().wrapping_add(1));
        let mut editor_was_visible = self.editor_hidden_for_capture.replace(false);
        if self.recording.borrow().is_some() {
            return;
        }
        if let Some(ed) = self
            .editor
            .borrow()
            .as_ref()
            .filter(|ed| ed.win.is_visible())
        {
            ed.stop_glass();
            ed.win.set_visible(false);
            editor_was_visible = true;
        }
        let area: Option<RecordArea> = (w > 0 && h > 0).then(|| {
            // Already logical pixels: this only tidies it (inside the screen, even size).
            stage_rect_to_logical(
                RectI::new(x, y, w, h),
                1.0,
                stage_w.max(1) as u32,
                stage_h.max(1) as u32,
            )
        });
        let audio = RecordingAudio { system, mic };
        let is_dark = resolve_is_dark(self.settings.borrow().theme);
        let dest_dir = default_video_dir(&self.settings.borrow().video_save_dir);
        self.shell.set_recording_area(area);
        match start_recording(&self.shell, area, audio, dest_dir) {
            Ok(rec) => {
                let me_rec = Rc::clone(self);
                let handle = show_recording_bar(&self.app, rec, is_dark, move |path, err| {
                    *me_rec.recording.borrow_mut() = None;
                    if let Some(p) = path {
                        // The picture pane stays empty behind the video; never a made-up
                        // screenshot.
                        let blank = snipv_core::RgbaBuffer::new_empty(64, 36);
                        let ed = me_rec.ensure_editor(SnipDocument::new(blank));
                        ed.load_video(&p);
                    } else if let Some(msg) = err {
                        me_rec.tell(&msg);
                    } else if editor_was_visible {
                        if let Some(ed) = me_rec.editor.borrow().as_ref() {
                            ed.present();
                        }
                    }
                });
                *self.recording.borrow_mut() = Some(handle);
            }
            Err(msg) => {
                eprintln!("snipv start recording failed: {msg}");
                if editor_was_visible {
                    if let Some(ed) = self.editor.borrow().as_ref() {
                        ed.present();
                    }
                }
                self.tell("The screen recording could not start");
            }
        }
    }
}

fn render_preview_png(
    out_path: &str,
    is_dark: bool,
    overlay_mode: bool,
    video_overlay_mode: bool,
    recording_bar_mode: bool,
    home_mode: bool,
    crop_mode: bool,
    text_actions_mode: bool,
    menu: Option<String>,
    tool: Option<String>,
) -> glib::ExitCode {
    if overlay_mode || video_overlay_mode {
        eprintln!(
            "The capture screen is drawn by the Shell now (extension/overlay.js), not by this \
             app. See it with: tools/headless/run.sh python3 tools/headless/scenario_capture_layer.py"
        );
        return glib::ExitCode::FAILURE;
    }
    if let Err(e) = gtk::init() {
        eprintln!("gtk::init failed: {e}");
        return glib::ExitCode::FAILURE;
    }
    let settings = Rc::new(RefCell::new(SnipSettings::default()));
    let dyn_css = load_css(&dynamic_css(&settings.borrow(), is_dark));

    let (win_w, win_h) = if recording_bar_mode {
        (460, 120)
    } else if home_mode {
        (600, 320)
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
    } else {
        let (doc, crop_rect) = sample_annotated_document(is_dark, crop_mode);
        let ed = EditorWindow::new(
            None,
            ShellBridge::disconnected(),
            settings,
            dyn_css,
            doc,
            Rc::new(|_, _| {}),
        );
        if home_mode {
            ed.show_home();
        } else {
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
        }
        menu_button = match menu.as_deref() {
            Some("pen") => Some(ed.pen_menu.clone()),
            Some("highlighter") => Some(ed.hl_menu.clone()),
            Some("shapes") => Some(ed.shapes_menu.clone()),
            Some("arrow") => Some(ed.arrow_menu_btn.clone()),
            Some("hide") => Some(ed.redact_menu.clone()),
            Some("eraser") => Some(ed.eraser_menu.clone()),
            Some("more") => Some(ed.settings_menu.clone()),
            _ => None,
        };
        ed.win.set_child(gtk::Widget::NONE);
        ed.frame.add_css_class("preview-shadow");
        if home_mode {
            ed.frame.set_size_request(552, 272);
        } else {
            ed.frame.set_size_request(EDITOR_W, EDITOR_H);
        }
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

/// Only allows regular (non-symlink) files inside `$XDG_RUNTIME_DIR/snipv/stage` to be loaded
/// or removed by `--shell-snip` / `org.gtk.Actions` IPC.
fn is_safe_stage_file(path: &Path) -> bool {
    let stage_dir = runtime_dir().join("stage");
    let Ok(stage_canon) = std::fs::canonicalize(&stage_dir) else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return false;
    }
    let Ok(canon) = std::fs::canonicalize(path) else {
        return false;
    };
    canon.starts_with(&stage_canon) && canon != stage_canon
}

/// Removes stale Shell capture files left behind if the app or session ended mid-handover.
fn sweep_stale_stage_files() {
    let Ok(entries) = std::fs::read_dir(runtime_dir().join("stage")) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(3600));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
