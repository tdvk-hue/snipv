use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use snipv_core::RecordArea;
use std::cell::RefCell;
use std::process::Command;
use std::rc::Rc;

const BUS: &str = "local.SnipV.Shell";
const PATH: &str = "/local/SnipV/Shell";
const SCREENCAST_BUS: &str = "org.gnome.Shell.Screencast";
const SCREENCAST_PATH: &str = "/org/gnome/Shell/Screencast";

/// Hyprland (Omarchy) has no GNOME Shell bridge. There the capture screen is Omarchy's own
/// area picker (run by the `snipv-hypr-capture` script, which hands the result back with
/// `--shell-snip` / `--shell-record` / `--shell-cancel` exactly as the GNOME bridge does),
/// pictures are grabbed with `grim` and the screen is recorded with `gpu-screen-recorder`.
pub fn on_hyprland() -> bool {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

/// The running `gpu-screen-recorder` on Hyprland (one recording at a time).
static HYPR_RECORDER: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

/// The capture script sits next to the program; `PATH` is the fallback.
fn hypr_capture_script() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("snipv-hypr-capture")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| std::path::PathBuf::from("snipv-hypr-capture"))
}

/// Name of the monitor the user is on, from Hyprland.
fn hypr_focused_monitor() -> Option<String> {
    let out = Command::new("hyprctl").args(["monitors", "-j"]).output().ok()?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let list = json.as_array()?;
    list.iter()
        .find(|m| m["focused"].as_bool() == Some(true))
        .or_else(|| list.first())
        .and_then(|m| m["name"].as_str())
        .map(str::to_string)
}

fn hypr_begin_capture(kind: &str) -> bool {
    match Command::new(hypr_capture_script()).arg(kind).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(e) => {
            eprintln!("snipv: could not start the capture picker: {e}");
            false
        }
    }
}

fn hypr_capture_stage() -> Option<String> {
    let dir = runtime_dir().join("stage");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("full-{}.png", glib::monotonic_time()));
    let mut cmd = Command::new("grim");
    if let Some(mon) = hypr_focused_monitor() {
        cmd.args(["-o", &mon]);
    }
    let ok = cmd.arg(&path).status().map(|s| s.success()).unwrap_or(false);
    (ok && path.exists()).then(|| path.to_string_lossy().into_owned())
}

fn hypr_start_screencast(area: Option<RecordArea>, file_template: &str) -> Result<String, String> {
    let mut slot = HYPR_RECORDER.lock().map_err(|_| "Recorder state is broken".to_string())?;
    if slot.is_some() {
        return Err("A recording is already running".to_string());
    }
    let file = format!("{file_template}.mp4");
    // Dies with the app, like the sound recorders (see recorder.rs).
    let mut cmd = if std::path::Path::new("/usr/bin/setpriv").exists() {
        let mut c = Command::new("/usr/bin/setpriv");
        c.args(["--pdeathsig", "INT", "gpu-screen-recorder"]);
        c
    } else {
        Command::new("gpu-screen-recorder")
    };
    match area {
        // Logical pixels, the same space the picker reports; the recorder scales it itself.
        Some(r) => {
            cmd.args(["-w", "region", "-region", &format!("{}x{}+{}+{}", r.w, r.h, r.x, r.y)]);
        }
        None => {
            let mon = hypr_focused_monitor().ok_or_else(|| "No monitor found".to_string())?;
            cmd.args(["-w", &mon]);
        }
    }
    cmd.args([
        "-k", "auto", "-f", "60", "-fm", "cfr", "-cursor", "yes",
        "-fallback-cpu-encoding", "yes", "-o", &file,
    ]);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start gpu-screen-recorder: {e}"))?;
    // A recorder that cannot capture quits at once; catch that here, not when saving.
    std::thread::sleep(std::time::Duration::from_millis(400));
    if let Ok(Some(status)) = child.try_wait() {
        return Err(format!("gpu-screen-recorder stopped right away ({status})"));
    }
    *slot = Some(child);
    Ok(file)
}

fn hypr_stop_screencast() -> bool {
    let Some(mut child) = HYPR_RECORDER.lock().ok().and_then(|mut s| s.take()) else {
        return false;
    };
    // Ctrl+C makes it finish the file properly.
    let _ = Command::new("kill").args(["-INT", &child.id().to_string()]).status();
    for _ in 0..100 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    true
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

    pub fn set_glass_sync(&self, panes: &[(f64, f64, f64, f64, f64, f64)]) {
        let Some(bus) = &self.bus else {
            return;
        };
        let _ = bus.call_sync(
            Some(BUS),
            PATH,
            BUS,
            "SetGlass",
            Some(&(panes.to_vec(),).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            300,
            gio::Cancellable::NONE,
        );
    }

    pub fn has_shell_bridge(&self) -> bool {
        let Some(bus) = &self.bus else {
            return false;
        };
        bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(BUS,).to_variant()),
            Some(glib::VariantTy::new("(b)").unwrap()),
            gio::DBusCallFlags::NONE,
            300,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|v| v.get::<(bool,)>())
        .map(|(b,)| b)
        .unwrap_or(false)
    }

    pub fn extension_version(&self) -> Option<u32> {
        let bus = self.bus.as_ref()?;
        let reply = bus
            .call_sync(
                Some(BUS),
                PATH,
                BUS,
                "ExtensionVersion",
                None,
                Some(glib::VariantTy::new("(u)").unwrap()),
                gio::DBusCallFlags::NO_AUTO_START,
                300,
                gio::Cancellable::NONE,
            )
            .ok()?;
        reply.get::<(u32,)>().map(|(v,)| v)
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

    /// Asks the Shell to show its capture layer (`kind`: "photo" or "video"). Returns false
    /// if the Shell helper is not there to ask.
    pub fn begin_capture(&self, kind: &str) -> bool {
        if on_hyprland() {
            return hypr_begin_capture(kind);
        }
        let Some(bus) = &self.bus else { return false };
        bus.call_sync(
            Some(BUS),
            PATH,
            BUS,
            "BeginCapture",
            Some(&(kind,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1500,
            gio::Cancellable::NONE,
        )
        .is_ok()
    }

    /// Asks the Shell to grab the full stage immediately (used when "Full screen" mode is
    /// chosen in the editor's area selector before clicking + New).
    pub fn capture_stage(&self) -> Option<String> {
        if on_hyprland() {
            return hypr_capture_stage();
        }
        let bus = self
            .bus
            .clone()
            .or_else(|| gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok())?;
        let reply = bus
            .call_sync(
                Some(BUS),
                PATH,
                BUS,
                "CaptureStage",
                None,
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                3000,
                gio::Cancellable::NONE,
            )
            .ok()?;
        let (png_path, _scale, _wins): (String, f64, Vec<(i32, i32, i32, i32, String, String)>) =
            reply.get()?;
        Some(png_path)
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
        if on_hyprland() {
            return hypr_start_screencast(area, file_template);
        }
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
        if on_hyprland() {
            return hypr_stop_screencast();
        }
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

/// Keeps the GNOME extension's capture-mode key in sync when the user changes it in the
/// editor toolbar, without ever panicking if the schema isn't installed in a test sandbox.
pub fn sync_capture_mode_gsettings(mode: snipv_core::CaptureMode) {
    let Some(val) = (match mode {
        snipv_core::CaptureMode::Rectangle => Some("rectangle"),
        snipv_core::CaptureMode::Window => Some("window"),
        snipv_core::CaptureMode::Freeform => Some("freeform"),
        snipv_core::CaptureMode::Fullscreen => None,
    }) else {
        return;
    };
    if let Some(src) = gio::SettingsSchemaSource::default() {
        if src.lookup("org.gnome.shell.extensions.snipv", true).is_some() {
            let s = gio::Settings::new("org.gnome.shell.extensions.snipv");
            let _ = s.set_string("capture-mode", val);
        }
    }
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
        self.pane.remove_css_class("glass");
        self.shell.set_glass_sync(&[]);
    }
}
