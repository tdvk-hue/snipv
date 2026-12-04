mod canvas;
mod capture_overlay;
mod editor_window;
mod render;
mod shell;
mod theme;

use capture_overlay::{build_overlay_preview_widget, show_capture_overlay};
use editor_window::{EditorWindow, sample_annotated_document};
use gtk::prelude::*;
use gtk::{gio, glib, gsk};
use render::{generate_sample_desktop_rgba, load_rgba_from_file};
use shell::ShellBridge;
use snipv_core::{RectI, SnipDocument, SnipSettings, ToolKind};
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
        let out_path = args
            .get(pos + 1)
            .expect("usage: --render-preview <png-path> [--dark|--light] [--overlay|--crop|--editor]")
            .clone();
        let is_dark = !args.iter().any(|a| a == "--light");
        let overlay_mode = args.iter().any(|a| a == "--overlay");
        let crop_mode = args.iter().any(|a| a == "--crop");
        return render_preview_png(&out_path, is_dark, overlay_mode, crop_mode);
    }

    let background = args.iter().any(|a| a == "--background");
    let open_path = args
        .iter()
        .position(|a| a == "--open")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let capture_arg = args.iter().any(|a| a == "--capture");

    if !background && activate_running(APP_ID, capture_arg, open_path.as_deref()) {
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
                ui.start_capture();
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
                        ui.open_file(path);
                        return glib::ExitCode::SUCCESS;
                    }
                }
                if !cmd_args.iter().any(|a| a == "--background") {
                    ui.start_capture();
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
}

impl SnipVApp {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let settings = Rc::new(RefCell::new(SnipSettings::load()));
        let is_dark = resolve_is_dark(settings.borrow().theme);
        let dyn_css = load_css(&dynamic_css(&settings.borrow(), is_dark));
        let shell = ShellBridge::new(app);

        Rc::new(Self {
            app: app.clone(),
            shell,
            settings,
            dyn_css,
            editor: RefCell::new(None),
            capturing: Rc::new(RefCell::new(false)),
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
                    me.start_capture();
                }
            }),
        );
        *self.editor.borrow_mut() = Some(Rc::clone(&ed));
        ed
    }

    fn open_file(self: &Rc<Self>, path: &str) {
        match load_rgba_from_file(std::path::Path::new(path)) {
            Ok(buf) => {
                let ed = self.ensure_editor(SnipDocument::new(buf.clone()));
                ed.load_capture(buf);
            }
            Err(e) => eprintln!("snipv --open error: {e}"),
        }
    }

    fn start_capture(self: &Rc<Self>) {
        if *self.capturing.borrow() {
            return;
        }
        *self.capturing.borrow_mut() = true;

        // Hide existing editor temporarily so it doesn't appear inside the stage capture
        if let Some(ed) = self.editor.borrow().as_ref() {
            ed.win.set_visible(false);
        }

        let me = Rc::clone(self);
        let delay = self.settings.borrow().delay_secs;
        let run = move || {
            let Some(cap) = me.shell.capture_stage() else {
                *me.capturing.borrow_mut() = false;
                let fallback = generate_sample_desktop_rgba(
                    1280,
                    720,
                    resolve_is_dark(me.settings.borrow().theme),
                );
                let ed = me.ensure_editor(SnipDocument::new(fallback.clone()));
                ed.load_capture(fallback);
                ed.show_toast("Log out & in once to enable instant screen freeze");
                return;
            };

            let stage_path = PathBuf::from(&cap.png_path);
            let loaded = load_rgba_from_file(&stage_path);
            let _ = std::fs::remove_file(&stage_path);
            let Ok(stage_buf) = loaded else {
                *me.capturing.borrow_mut() = false;
                return;
            };

            let is_dark = resolve_is_dark(me.settings.borrow().theme);
            let mode = me.settings.borrow().last_capture_mode;
            let me_done = Rc::clone(&me);
            show_capture_overlay(
                &me.app,
                stage_buf,
                cap.windows,
                cap.scale,
                mode,
                me.settings.borrow().delay_secs,
                is_dark,
                Rc::new(move |captured, chosen_mode, chosen_delay| {
                    *me_done.capturing.borrow_mut() = false;
                    {
                        let mut s = me_done.settings.borrow_mut();
                        s.last_capture_mode = chosen_mode;
                        s.delay_secs = chosen_delay;
                        let _ = s.save();
                    }
                    if let Some(buf) = captured {
                        let ed = me_done.ensure_editor(SnipDocument::new(buf.clone()));
                        ed.load_capture(buf);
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
    crop_mode: bool,
) -> glib::ExitCode {
    if let Err(e) = gtk::init() {
        eprintln!("gtk::init failed: {e}");
        return glib::ExitCode::FAILURE;
    }
    let settings = Rc::new(RefCell::new(SnipSettings::default()));
    let dyn_css = load_css(&dynamic_css(&settings.borrow(), is_dark));

    let win = gtk::Window::builder()
        .decorated(false)
        .default_width(EDITOR_W + 48)
        .default_height(EDITOR_H + 48)
        .build();
    apply_theme_classes(&win, is_dark);

    let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
    backdrop.add_css_class("snipv-preview-backdrop");
    backdrop.set_hexpand(true);
    backdrop.set_vexpand(true);

    let content_widget: gtk::Widget = if overlay_mode {
        let stage = generate_sample_desktop_rgba(1280, 800, is_dark);
        let ov = build_overlay_preview_widget(stage, RectI::new(160, 120, 740, 480), is_dark);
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
        ed.win.set_child(gtk::Widget::NONE);
        ed.frame.add_css_class("glass");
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
    paintable.snapshot(&snapshot, backdrop.width() as f64, backdrop.height() as f64);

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
