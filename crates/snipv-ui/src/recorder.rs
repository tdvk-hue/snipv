use crate::icons::{Icon, IconView};
use crate::shell::{ShellBridge, runtime_dir};
use crate::theme::apply_theme_classes;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use snipv_core::{
    RecordArea, RecordingAudio, TrimRange, ffmpeg_gif_args, ffmpeg_mux_args, ffmpeg_trim_args,
    format_mmss, format_mmss_tenths,
};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub fn default_video_dir(configured: &Path) -> PathBuf {
    if !configured.as_os_str().is_empty() {
        return configured.to_path_buf();
    }
    glib::user_special_dir(glib::UserDirectory::Videos)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join("Videos")
        })
        .join("Screencasts")
}

fn timestamp_stem() -> String {
    glib::DateTime::now_local()
        .ok()
        .and_then(|d| d.format("%Y-%m-%d-%H-%M-%S").ok())
        .map(|g| format!("Snippit-{g}"))
        .unwrap_or_else(|| format!("Snippit-{}", glib::monotonic_time()))
}

pub struct ActiveRecording {
    shell: ShellBridge,
    raw_video: PathBuf,
    sys_wav: Option<PathBuf>,
    mic_wav: Option<PathBuf>,
    sys_child: Option<Child>,
    mic_child: Option<Child>,
    pub audio: RecordingAudio,
    started: Instant,
    dest_dir: PathBuf,
}

pub fn start_recording(
    shell: &ShellBridge,
    area: Option<RecordArea>,
    audio: RecordingAudio,
    dest_dir: PathBuf,
) -> Result<ActiveRecording, String> {
    let rec_dir = runtime_dir().join("rec");
    std::fs::create_dir_all(&rec_dir)
        .map_err(|e| format!("Could not prepare recording temp folder: {e}"))?;
    let stamp = glib::monotonic_time();
    let template = rec_dir.join(format!("raw-{stamp}"));
    let raw_str = shell.start_screencast(area, &template.to_string_lossy())?;
    let raw_video = PathBuf::from(raw_str);

    let (sys_wav, sys_child) = if audio.system {
        spawn_system_audio(&rec_dir, stamp)
    } else {
        (None, None)
    };
    let (mic_wav, mic_child) = if audio.mic {
        spawn_mic_audio(&rec_dir, stamp)
    } else {
        (None, None)
    };

    Ok(ActiveRecording {
        shell: shell.clone(),
        raw_video,
        sys_wav,
        mic_wav,
        sys_child,
        mic_child,
        audio,
        started: Instant::now(),
        dest_dir,
    })
}

fn default_sink_monitor() -> Option<String> {
    let out = Command::new("pactl").arg("get-default-sink").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let sink = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sink.is_empty() {
        None
    } else {
        Some(format!("{sink}.monitor"))
    }
}

fn spawn_system_audio(rec_dir: &Path, stamp: i64) -> (Option<PathBuf>, Option<Child>) {
    let Some(monitor) = default_sink_monitor() else {
        return (None, None);
    };
    let wav = rec_dir.join(format!("sys-{stamp}.wav"));
    let child = Command::new("pw-record")
        .args(["--target", &monitor, "--format", "s16", "--rate", "48000", "--channels", "2"])
        .arg(&wav)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok();
    if let Some(c) = child {
        (Some(wav), Some(c))
    } else {
        (None, None)
    }
}

fn spawn_mic_audio(rec_dir: &Path, stamp: i64) -> (Option<PathBuf>, Option<Child>) {
    let wav = rec_dir.join(format!("mic-{stamp}.wav"));
    let child = Command::new("pw-record")
        .args(["--format", "s16", "--rate", "48000", "--channels", "1"])
        .arg(&wav)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok();
    if let Some(c) = child {
        (Some(wav), Some(c))
    } else {
        (None, None)
    }
}

fn stop_audio_child(child: Option<Child>) {
    let Some(mut c) = child else { return };
    let pid = c.id().to_string();
    let _ = Command::new("kill")
        .args(["-INT", &pid])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    for _ in 0..25 {
        if let Ok(Some(_)) = c.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = c.kill();
    let _ = c.wait();
}

fn non_empty_file(path: &Option<PathBuf>) -> Option<String> {
    let p = path.as_ref()?;
    let meta = std::fs::metadata(p).ok()?;
    if meta.len() > 256 {
        Some(p.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn move_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst)?;
    let _ = std::fs::remove_file(src);
    Ok(())
}

impl ActiveRecording {
    pub fn elapsed_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    pub fn discard(mut self) {
        let sys_child = self.sys_child.take();
        let mic_child = self.mic_child.take();
        let _ = self.shell.stop_screencast();
        let raw = self.raw_video.clone();
        let sys_w = self.sys_wav.clone();
        let mic_w = self.mic_wav.clone();
        std::thread::spawn(move || {
            stop_audio_child(sys_child);
            stop_audio_child(mic_child);
            let _ = std::fs::remove_file(raw);
            if let Some(p) = sys_w {
                let _ = std::fs::remove_file(p);
            }
            if let Some(p) = mic_w {
                let _ = std::fs::remove_file(p);
            }
        });
    }

    pub fn stop_and_finalize(mut self, on_done: impl FnOnce(Result<PathBuf, String>) + 'static) {
        let sys_child = self.sys_child.take();
        let mic_child = self.mic_child.take();
        let _ = self.shell.stop_screencast();

        let raw_video = self.raw_video.clone();
        let sys_wav = self.sys_wav.clone();
        let mic_wav = self.mic_wav.clone();
        let dest_dir = self.dest_dir.clone();
        let stem = timestamp_stem();

        let (tx, rx) = mpsc::channel::<Result<PathBuf, String>>();
        std::thread::spawn(move || {
            stop_audio_child(sys_child);
            stop_audio_child(mic_child);

            let res = finalize_recording_files(&raw_video, &sys_wav, &mic_wav, &dest_dir, &stem);
            if let Some(p) = sys_wav {
                let _ = std::fs::remove_file(p);
            }
            if let Some(p) = mic_wav {
                let _ = std::fs::remove_file(p);
            }
            let _ = tx.send(res);
        });

        let cb = RefCell::new(Some(on_done));
        glib::timeout_add_local(Duration::from_millis(40), move || match rx.try_recv() {
            Ok(result) => {
                if let Some(f) = cb.borrow_mut().take() {
                    f(result);
                }
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(f) = cb.borrow_mut().take() {
                    f(Err("Recording worker stopped unexpectedly".to_string()));
                }
                glib::ControlFlow::Break
            }
        });
    }
}

fn finalize_recording_files(
    raw_video: &Path,
    sys_wav: &Option<PathBuf>,
    mic_wav: &Option<PathBuf>,
    dest_dir: &Path,
    stem: &str,
) -> Result<PathBuf, String> {
    if !raw_video.exists() {
        return Err("Screencast video file was not written by GNOME Shell".to_string());
    }
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Could not create Videos folder: {e}"))?;

    let ext = raw_video
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .unwrap_or("mp4");
    let sys = non_empty_file(sys_wav);
    let mic = non_empty_file(mic_wav);

    if sys.is_none() && mic.is_none() {
        let out = dest_dir.join(format!("{stem}.{ext}"));
        move_or_copy(raw_video, &out).map_err(|e| format!("Could not save recording: {e}"))?;
        return Ok(out);
    }

    let raw_str = raw_video.to_string_lossy();
    let out_mp4 = dest_dir.join(format!("{stem}.mp4"));
    let args = ffmpeg_mux_args(
        &raw_str,
        sys.as_deref(),
        mic.as_deref(),
        &out_mp4.to_string_lossy(),
    );
    let ok = Command::new("ffmpeg")
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok && out_mp4.exists() {
        let _ = std::fs::remove_file(raw_video);
        return Ok(out_mp4);
    }
    let _ = std::fs::remove_file(&out_mp4);

    // Fallback for WebM/VP8 containers that cannot stream-copy into MP4 with AAC.
    if ext.eq_ignore_ascii_case("webm") {
        let out_webm = dest_dir.join(format!("{stem}.webm"));
        let mut wargs = vec!["-y".into(), "-i".into(), raw_str.to_string()];
        match (sys.as_deref(), mic.as_deref()) {
            (Some(s), Some(m)) => wargs.extend([
                "-i".into(),
                s.into(),
                "-i".into(),
                m.into(),
                "-filter_complex".into(),
                "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[aout]".into(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "[aout]".into(),
                "-c:v".into(),
                "copy".into(),
                "-c:a".into(),
                "libopus".into(),
                "-b:a".into(),
                "160k".into(),
                "-shortest".into(),
            ]),
            (Some(a), None) | (None, Some(a)) => wargs.extend([
                "-i".into(),
                a.into(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "1:a:0".into(),
                "-c:v".into(),
                "copy".into(),
                "-c:a".into(),
                "libopus".into(),
                "-b:a".into(),
                "160k".into(),
                "-shortest".into(),
            ]),
            (None, None) => {}
        }
        wargs.push(out_webm.to_string_lossy().into_owned());
        let wok = Command::new("ffmpeg")
            .args(&wargs)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if wok && out_webm.exists() {
            let _ = std::fs::remove_file(raw_video);
            return Ok(out_webm);
        }
        let _ = std::fs::remove_file(&out_webm);
    }

    // Last resort: keep the raw video so the user never loses the capture.
    let fallback = dest_dir.join(format!("{stem}.{ext}"));
    move_or_copy(raw_video, &fallback).map_err(|e| format!("Could not save recording: {e}"))?;
    Ok(fallback)
}

fn build_recording_pill(
    timer_label: &gtk::Label,
    audio: RecordingAudio,
    on_stop: Option<Rc<dyn Fn()>>,
    on_discard: Option<Rc<dyn Fn()>>,
) -> gtk::Box {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    pill.add_css_class("rec-bar");
    pill.set_valign(gtk::Align::Center);
    pill.set_halign(gtk::Align::Center);

    let dot = IconView::new(Icon::RecordDot);
    dot.widget.set_margin_start(4);
    pill.append(&dot.widget);

    timer_label.add_css_class("rec-timer");
    pill.append(timer_label);

    if audio.system {
        let sys_ic = IconView::new(Icon::Speaker);
        sys_ic.widget.set_opacity(0.8);
        sys_ic.widget.set_tooltip_text(Some("System audio active"));
        pill.append(&sys_ic.widget);
    }
    if audio.mic {
        let mic_ic = IconView::new(Icon::Mic);
        mic_ic.widget.set_opacity(0.8);
        mic_ic.widget.set_tooltip_text(Some("Microphone active"));
        pill.append(&mic_ic.widget);
    }

    let stop_btn = gtk::Button::new();
    stop_btn.add_css_class("sv-btn");
    stop_btn.add_css_class("danger");
    stop_btn.set_focusable(false);
    let stop_row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    stop_row.set_halign(gtk::Align::Center);
    stop_row.append(&IconView::new(Icon::Stop).widget);
    stop_row.append(&gtk::Label::new(Some("Stop")));
    stop_btn.set_child(Some(&stop_row));
    if let Some(cb) = on_stop {
        stop_btn.connect_clicked(move |_| cb());
    }
    pill.append(&stop_btn);

    let trash_btn = gtk::Button::new();
    trash_btn.add_css_class("sv-btn");
    trash_btn.add_css_class("icon-only");
    trash_btn.set_focusable(false);
    trash_btn.set_tooltip_text(Some("Discard recording (Esc)"));
    trash_btn.set_child(Some(&IconView::new(Icon::Trash).widget));
    if let Some(cb) = on_discard {
        trash_btn.connect_clicked(move |_| cb());
    }
    pill.append(&trash_btn);

    pill
}

pub fn build_recording_bar_preview(is_dark: bool) -> gtk::Box {
    let wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrap.add_css_class("capture-bg");
    apply_theme_classes(&wrap, is_dark);
    let timer = gtk::Label::new(Some("00:14"));
    let pill = build_recording_pill(
        &timer,
        RecordingAudio {
            system: true,
            mic: true,
        },
        None,
        None,
    );
    pill.set_margin_top(12);
    pill.set_margin_bottom(12);
    wrap.append(&pill);
    wrap
}

pub fn show_recording_bar(
    app: &gtk::Application,
    recording: ActiveRecording,
    is_dark: bool,
    on_finished: impl Fn(Option<PathBuf>, Option<String>) + 'static,
) {
    let win = gtk::Window::builder()
        .application(app)
        .title("Snippit Recording")
        .decorated(false)
        .resizable(false)
        .default_width(280)
        .default_height(56)
        .build();
    win.add_css_class("sv-backdrop");
    apply_theme_classes(&win, is_dark);

    let audio = recording.audio;
    let rec_cell = Rc::new(RefCell::new(Some(recording)));
    let timer = gtk::Label::new(Some("00:00"));
    let on_done_rc = Rc::new(on_finished);
    let closed_early = Rc::new(Cell::new(false));

    let stop_fn: Rc<dyn Fn()> = {
        let rec_cell = rec_cell.clone();
        let win = win.clone();
        let on_done = on_done_rc.clone();
        let closed = closed_early.clone();
        Rc::new(move || {
            if let Some(rec) = rec_cell.borrow_mut().take() {
                closed.set(true);
                win.close();
                let on_done2 = on_done.clone();
                rec.stop_and_finalize(move |res| match res {
                    Ok(path) => on_done2(Some(path), None),
                    Err(err) => on_done2(None, Some(err)),
                });
            }
        })
    };

    let discard_fn: Rc<dyn Fn()> = {
        let rec_cell = rec_cell.clone();
        let win = win.clone();
        let on_done = on_done_rc.clone();
        let closed = closed_early.clone();
        Rc::new(move || {
            if let Some(rec) = rec_cell.borrow_mut().take() {
                closed.set(true);
                rec.discard();
                win.close();
                on_done(None, None);
            }
        })
    };

    let pill = build_recording_pill(&timer, audio, Some(stop_fn.clone()), Some(discard_fn.clone()));
    win.set_child(Some(&pill));

    let tick_rec = Rc::downgrade(&rec_cell);
    let tick_lbl = timer.clone();
    let tick_win = win.clone();
    glib::timeout_add_local(Duration::from_millis(250), move || {
        if !tick_win.is_visible() {
            return glib::ControlFlow::Break;
        }
        let Some(rc) = tick_rec.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let borrow = rc.borrow();
        if let Some(r) = borrow.as_ref() {
            tick_lbl.set_text(&format_mmss(r.elapsed_secs()));
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });

    let key = gtk::EventControllerKey::new();
    let discard_esc = discard_fn.clone();
    let stop_enter = stop_fn.clone();
    key.connect_key_pressed(move |_, k, _, _| match k {
        gdk::Key::Escape => {
            discard_esc();
            glib::Propagation::Stop
        }
        gdk::Key::Return | gdk::Key::KP_Enter => {
            stop_enter();
            glib::Propagation::Stop
        }
        _ => glib::Propagation::Proceed,
    });
    win.add_controller(key);

    win.connect_close_request(move |_| {
        if !closed_early.get() {
            if let Some(rec) = rec_cell.borrow_mut().take() {
                rec.discard();
                on_done_rc(None, None);
            }
        }
        glib::Propagation::Proceed
    });

    win.present();
}

fn probe_duration_secs(path: &Path) -> f64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            if let Ok(val) = String::from_utf8_lossy(&o.stdout).trim().parse::<f64>() {
                if val.is_finite() && val > 0.2 {
                    return val;
                }
            }
        }
    }
    10.0
}

pub fn copy_video_uri(path: &Path) -> bool {
    let uri = format!("file://{}\r\n", path.to_string_lossy());
    if let Some(display) = gdk::Display::default() {
        display.clipboard().set_text(&path.to_string_lossy());
    }
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", "text/uri-list"])
        .stdin(Stdio::piped())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            if stdin.write_all(uri.as_bytes()).is_ok() {
                drop(stdin);
                return child.wait().map(|s| s.success()).unwrap_or(false);
            }
        }
    }
    false
}

#[derive(Clone)]
pub struct VideoReviewBox {
    pub root: gtk::Box,
    video: gtk::Video,
    path: Rc<RefCell<Option<PathBuf>>>,
    trim: Rc<RefCell<TrimRange>>,
    start_scale: gtk::Scale,
    end_scale: gtk::Scale,
    start_lbl: gtk::Label,
    end_lbl: gtk::Label,
    len_lbl: gtk::Label,
    syncing: Rc<Cell<bool>>,
    notify: Rc<dyn Fn(&str)>,
}

impl VideoReviewBox {
    pub fn new(host_win: &gtk::Window, on_notify: impl Fn(&str) + 'static) -> Rc<Self> {
        let notify: Rc<dyn Fn(&str)> = Rc::new(on_notify);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("video-review-stage");
        root.set_hexpand(true);
        root.set_vexpand(true);

        let video = gtk::Video::new();
        video.set_autoplay(false);
        video.set_loop(false);
        video.set_hexpand(true);
        video.set_vexpand(true);
        root.append(&video);

        let trim_bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
        trim_bar.add_css_class("video-trim-bar");

        let sliders_row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let cut_ic = IconView::new(Icon::Scissors);
        sliders_row.append(&cut_ic.widget);

        let start_lbl = gtk::Label::new(Some("Start 00:00.0"));
        start_lbl.add_css_class("sv-status-label");
        let start_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 10.0, 0.1);
        start_scale.set_draw_value(false);
        start_scale.set_hexpand(true);

        let end_lbl = gtk::Label::new(Some("End 00:10.0"));
        end_lbl.add_css_class("sv-status-label");
        let end_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 10.0, 0.1);
        end_scale.set_draw_value(false);
        end_scale.set_hexpand(true);

        let len_lbl = gtk::Label::new(Some("10.0s"));
        len_lbl.add_css_class("rec-timer");

        sliders_row.append(&start_lbl);
        sliders_row.append(&start_scale);
        sliders_row.append(&end_lbl);
        sliders_row.append(&end_scale);
        sliders_row.append(&len_lbl);
        trim_bar.append(&sliders_row);

        let actions_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions_row.set_halign(gtk::Align::End);

        let btn_save_trim = make_action_btn(Icon::Save, "Save trimmed MP4");
        let btn_gif = make_action_btn(Icon::Image, "Export GIF");
        let btn_copy = make_action_btn(Icon::Copy, "Copy video");
        let btn_folder = make_action_btn(Icon::Folder, "Show in folder");
        let btn_share = make_action_btn(Icon::Share, "Share");

        actions_row.append(&btn_save_trim);
        actions_row.append(&btn_gif);
        actions_row.append(&btn_copy);
        actions_row.append(&btn_folder);
        actions_row.append(&btn_share);
        trim_bar.append(&actions_row);

        root.append(&trim_bar);

        let me = Rc::new(Self {
            root,
            video,
            path: Rc::new(RefCell::new(None)),
            trim: Rc::new(RefCell::new(TrimRange::full(10.0))),
            start_scale,
            end_scale,
            start_lbl,
            end_lbl,
            len_lbl,
            syncing: Rc::new(Cell::new(false)),
            notify,
        });

        {
            let m = me.clone();
            me.start_scale.connect_value_changed(move |s| {
                if m.syncing.get() {
                    return;
                }
                m.trim.borrow_mut().set_start(s.value());
                m.sync_labels();
            });
        }
        {
            let m = me.clone();
            me.end_scale.connect_value_changed(move |s| {
                if m.syncing.get() {
                    return;
                }
                m.trim.borrow_mut().set_end(s.value());
                m.sync_labels();
            });
        }
        {
            let m = me.clone();
            btn_save_trim.connect_clicked(move |_| m.run_export(false));
        }
        {
            let m = me.clone();
            btn_gif.connect_clicked(move |_| m.run_export(true));
        }
        {
            let m = me.clone();
            btn_copy.connect_clicked(move |_| {
                if let Some(p) = m.path.borrow().as_ref() {
                    copy_video_uri(p);
                    (m.notify)("Copied video file link");
                }
            });
        }
        {
            let m = me.clone();
            btn_folder.connect_clicked(move |_| {
                if let Some(p) = m.path.borrow().as_ref() {
                    let dir = p.parent().unwrap_or(p);
                    let uri = gio::File::for_path(dir).uri();
                    let _ = gio::AppInfo::launch_default_for_uri(&uri, gio::AppLaunchContext::NONE);
                }
            });
        }
        {
            let m = me.clone();
            let win = host_win.clone();
            btn_share.connect_clicked(move |_| {
                if let Some(p) = m.path.borrow().as_ref() {
                    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(p)));
                    launcher.set_always_ask(true);
                    let n = m.notify.clone();
                    launcher.launch(Some(&win), gio::Cancellable::NONE, move |res| {
                        if res.is_err() {
                            n("Share cancelled");
                        }
                    });
                }
            });
        }

        me
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }

    pub fn load_file(&self, path: &Path) {
        *self.path.borrow_mut() = Some(path.to_path_buf());
        let file = gio::File::for_path(path);
        self.video.set_file(Some(&file));
        let dur = probe_duration_secs(path);
        *self.trim.borrow_mut() = TrimRange::full(dur);
        self.syncing.set(true);
        self.start_scale.set_range(0.0, dur);
        self.end_scale.set_range(0.0, dur);
        self.syncing.set(false);
        self.sync_labels();
    }

    fn sync_labels(&self) {
        let tr = *self.trim.borrow();
        self.syncing.set(true);
        self.start_scale.set_value(tr.start_secs);
        self.end_scale.set_value(tr.end_secs);
        self.syncing.set(false);
        self.start_lbl
            .set_text(&format!("Start {}", format_mmss_tenths(tr.start_secs)));
        self.end_lbl
            .set_text(&format!("End {}", format_mmss_tenths(tr.end_secs)));
        self.len_lbl.set_text(&format!("{:.1}s", tr.span()));
    }

    fn run_export(self: &Rc<Self>, as_gif: bool) {
        let Some(src) = self.path.borrow().clone() else {
            return;
        };
        let tr = *self.trim.borrow();
        let parent = src.parent().unwrap_or_else(|| Path::new("."));
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Snippit-clip");
        let out = if as_gif {
            parent.join(format!("{stem}.gif"))
        } else {
            parent.join(format!("{stem}-trimmed.mp4"))
        };
        let src_s = src.to_string_lossy().into_owned();
        let out_s = out.to_string_lossy().into_owned();
        let args = if as_gif {
            ffmpeg_gif_args(&src_s, tr.start_secs, tr.end_secs, &out_s)
        } else {
            ffmpeg_trim_args(&src_s, tr.start_secs, tr.end_secs, &out_s)
        };
        (self.notify)(if as_gif {
            "Exporting GIF…"
        } else {
            "Saving trimmed clip…"
        });

        let (tx, rx) = mpsc::channel::<bool>();
        std::thread::spawn(move || {
            let ok = Command::new("ffmpeg")
                .args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            let _ = tx.send(ok);
        });

        let weak = Rc::downgrade(self);
        let out_clone = out.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
            Ok(ok) => {
                if let Some(me) = weak.upgrade() {
                    if ok {
                        let name = out_clone
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("clip");
                        (me.notify)(&format!("Saved {name}"));
                    } else {
                        (me.notify)("Export failed — check ffmpeg");
                    }
                }
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    }
}

fn make_action_btn(icon: Icon, text: &str) -> gtk::Button {
    let btn = gtk::Button::new();
    btn.add_css_class("sv-btn");
    btn.set_focusable(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_halign(gtk::Align::Center);
    row.append(&IconView::new(icon).widget);
    row.append(&gtk::Label::new(Some(text)));
    btn.set_child(Some(&row));
    btn
}
