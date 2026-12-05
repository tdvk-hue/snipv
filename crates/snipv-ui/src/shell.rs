use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use snipv_core::{RecordArea, WindowRect};
use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;

const BUS: &str = "local.SnipV.Shell";
const PATH: &str = "/local/SnipV/Shell";
const SCREENCAST_BUS: &str = "org.gnome.Shell.Screencast";
const SCREENCAST_PATH: &str = "/org/gnome/Shell/Screencast";

#[derive(Debug, Clone)]
pub struct StageCapture {
    pub png_path: String,
    pub scale: f64,
    pub windows: Vec<WindowRect>,
}

#[derive(Clone)]
pub struct ShellBridge {
    bus: Option<gio::DBusConnection>,
}

impl ShellBridge {
    pub fn new(app: &gtk::Application) -> Self {
        Self {
            bus: app.dbus_connection(),
        }
    }

    pub fn disconnected() -> Self {
        Self { bus: None }
    }

    /// Asks the GNOME Shell 50/51 bridge to capture the compositor stage silently
    /// (zero portal dialog, zero orange recording indicator) and list open windows.
    pub fn capture_stage(&self) -> Option<StageCapture> {
        let bus = self.bus.as_ref()?;
        let reply = bus
            .call_sync(
                Some(BUS),
                PATH,
                BUS,
                "CaptureStage",
                None,
                Some(glib::VariantTy::new("(sda(iiiiss))").unwrap()),
                gio::DBusCallFlags::NO_AUTO_START,
                2500,
                gio::Cancellable::NONE,
            )
            .ok()?;
        let (png_path, scale, raw_windows): (
            String,
            f64,
            Vec<(i32, i32, i32, i32, String, String)>,
        ) = reply.get()?;
        let windows = raw_windows
            .into_iter()
            .map(|(x, y, w, h, title, app_id)| WindowRect {
                x,
                y,
                w,
                h,
                title,
                app_id,
            })
            .collect();
        Some(StageCapture {
            png_path,
            scale: if scale > 0.1 { scale } else { 1.0 },
            windows,
        })
    }

    pub fn set_glass(
        &self,
        panes: &[(f64, f64, f64, f64, f64, f64)],
        done: impl FnOnce(bool) + 'static,
    ) {
        let Some(bus) = &self.bus else {
            done(false);
            return;
        };
        bus.call(
            Some(BUS),
            PATH,
            BUS,
            "SetGlass",
            Some(&(panes.to_vec(),).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            600,
            gio::Cancellable::NONE,
            move |r| done(r.is_ok()),
        );
    }

    /// Copies a PNG file to the Wayland clipboard cleanly via GNOME Shell bridge
    /// (ensuring ClipV sees the single final image without double-copying),
    /// falling back to `wl-copy` / GDK clipboard if the extension isn't active yet.
    pub fn copy_png_bytes(&self, png_bytes: &[u8]) -> bool {
        let tmp_dir = runtime_dir().join("outgoing");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let tmp_path = tmp_dir.join(format!("snip-{}.png", glib::monotonic_time()));
        if std::fs::write(&tmp_path, png_bytes).is_ok() {
            if let Some(bus) = &self.bus {
                let path_str = tmp_path.to_string_lossy().into_owned();
                if bus
                    .call_sync(
                        Some(BUS),
                        PATH,
                        BUS,
                        "CopyImage",
                        Some(&(path_str,).to_variant()),
                        None,
                        gio::DBusCallFlags::NO_AUTO_START,
                        800,
                        gio::Cancellable::NONE,
                    )
                    .is_ok()
                {
                    let _ = std::fs::remove_file(&tmp_path);
                    return true;
                }
            }
            let _ = std::fs::remove_file(&tmp_path);
        }
        copy_bytes_fallback("image/png", png_bytes)
    }

    pub fn copy_text(&self, text: &str) -> bool {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
        }
        copy_bytes_fallback("text/plain;charset=utf-8", text.as_bytes())
    }

    /// Tells the Shell bridge which part of the screen is about to be recorded (logical
    /// pixels; `None` = whole screen) so it can park the recording bar outside that area.
    pub fn set_recording_area(&self, area: Option<RecordArea>) {
        let Some(bus) = &self.bus else { return };
        let (x, y, w, h) = area.map(|a| (a.x, a.y, a.w, a.h)).unwrap_or((0, 0, 0, 0));
        let _ = bus.call_sync(
            Some(BUS),
            PATH,
            BUS,
            "SetRecordingArea",
            Some(&(x, y, w, h).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            400,
            gio::Cancellable::NONE,
        );
    }

    pub fn start_screencast(
        &self,
        area: Option<RecordArea>,
        file_template: &str,
    ) -> Result<String, String> {
        let bus = self
            .bus
            .clone()
            .or_else(|| gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok())
            .ok_or_else(|| "No session D-Bus connection available".to_string())?;
        let dict = glib::VariantDict::new(None);
        dict.insert("draw-cursor", true);
        dict.insert("framerate", 60i32);
        let opts = dict.end();
        let reply_ty = glib::VariantTy::new("(bs)").unwrap();
        let reply = if let Some(r) = area {
            bus.call_sync(
                Some(SCREENCAST_BUS),
                SCREENCAST_PATH,
                SCREENCAST_BUS,
                "ScreencastArea",
                // Built by hand: `(…, opts).to_variant()` would wrap the options as a plain
                // variant ("v") and GNOME rejects the call; it must be a dictionary ("a{sv}").
                Some(&glib::Variant::tuple_from_iter([
                    r.x.to_variant(),
                    r.y.to_variant(),
                    r.w.to_variant(),
                    r.h.to_variant(),
                    file_template.to_variant(),
                    opts,
                ])),
                Some(reply_ty),
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
        } else {
            bus.call_sync(
                Some(SCREENCAST_BUS),
                SCREENCAST_PATH,
                SCREENCAST_BUS,
                "Screencast",
                Some(&glib::Variant::tuple_from_iter([file_template.to_variant(), opts])),
                Some(reply_ty),
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            )
        }
        .map_err(|e| format!("Screencast D-Bus failed: {e}"))?;
        let (ok, filename): (bool, String) = reply
            .get()
            .ok_or_else(|| "Unexpected Screencast reply".to_string())?;
        if ok && !filename.is_empty() {
            Ok(filename)
        } else {
            Err("GNOME Shell could not start screen recording".to_string())
        }
    }

    pub fn stop_screencast(&self) -> bool {
        let Some(bus) = self
            .bus
            .clone()
            .or_else(|| gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok())
        else {
            return false;
        };
        bus.call_sync(
            Some(SCREENCAST_BUS),
            SCREENCAST_PATH,
            SCREENCAST_BUS,
            "StopScreencast",
            None,
            Some(glib::VariantTy::new("(b)").unwrap()),
            gio::DBusCallFlags::NONE,
            4000,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.get::<(bool,)>())
        .map(|(ok,)| ok)
        .unwrap_or(false)
    }
}

fn copy_bytes_fallback(mime: &str, bytes: &[u8]) -> bool {
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", mime])
        .stdin(std::process::Stdio::piped())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            if stdin.write_all(bytes).is_ok() {
                drop(stdin);
                let _ = child.wait();
                return true;
            }
        }
    }
    false
}

pub fn runtime_dir() -> std::path::PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"));
    base.join("snipv")
}

pub struct GlassTracker {
    shell: ShellBridge,
    window: gtk::Window,
    pane: gtk::Widget,
    radius: f64,
    sent: Rc<RefCell<Vec<(f64, f64, f64, f64, f64, f64)>>>,
    painted: RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>,
}

impl GlassTracker {
    pub fn new(
        shell: ShellBridge,
        window: &impl IsA<gtk::Window>,
        pane: &impl IsA<gtk::Widget>,
        radius: f64,
    ) -> Rc<Self> {
        Rc::new(Self {
            shell,
            window: window.clone().upcast(),
            pane: pane.clone().upcast(),
            radius,
            sent: Rc::default(),
            painted: RefCell::default(),
        })
    }

    fn current_rects(&self) -> Vec<(f64, f64, f64, f64, f64, f64)> {
        if !self.pane.is_visible() || self.pane.opacity() < 0.5 {
            return Vec::new();
        }
        let Some(b) = self.pane.compute_bounds(&self.window) else {
            return Vec::new();
        };
        let (ox, oy) = self.window.surface_transform();
        vec![(
            b.x() as f64 + ox,
            b.y() as f64 + oy,
            b.width() as f64,
            b.height() as f64,
            self.radius,
            1.0,
        )]
    }

    fn send(self: &Rc<Self>, rects: Vec<(f64, f64, f64, f64, f64, f64)>) {
        let same = {
            let prev = self.sent.borrow();
            prev.len() == rects.len()
                && prev.iter().zip(&rects).all(|(a, b)| {
                    (a.0 - b.0).abs() < 0.5
                        && (a.1 - b.1).abs() < 0.5
                        && (a.2 - b.2).abs() < 0.5
                        && (a.3 - b.3).abs() < 0.5
                        && (a.4 - b.4).abs() < 0.5
                        && (a.5 - b.5).abs() < 0.015
                })
        };
        if same {
            return;
        }
        *self.sent.borrow_mut() = rects.clone();
        let pane = self.pane.clone();
        self.shell.set_glass(&rects, move |ok| {
            if ok {
                pane.add_css_class("glass");
            } else {
                pane.remove_css_class("glass");
            }
        });
    }

    pub fn start(self: &Rc<Self>) {
        self.sent.borrow_mut().clear();
        let r = self.current_rects();
        if !r.is_empty() {
            self.send(r);
        }
        if self.painted.borrow().is_some() {
            return;
        }
        if let Some(clock) = self.window.frame_clock() {
            let weak = Rc::downgrade(self);
            let id = clock.connect_after_paint(move |_| {
                if let Some(me) = weak.upgrade() {
                    let r = me.current_rects();
                    me.send(r);
                }
            });
            *self.painted.borrow_mut() = Some((clock, id));
        }
    }

    pub fn stop(&self) {
        if let Some((clock, id)) = self.painted.borrow_mut().take() {
            clock.disconnect(id);
        }
        self.sent.borrow_mut().clear();
        self.shell.set_glass(&[], |_| {});
    }
}
