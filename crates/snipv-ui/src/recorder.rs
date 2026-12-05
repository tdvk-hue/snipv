use crate::icons::{Icon, IconView};
use crate::shell::{ShellBridge, runtime_dir};
use crate::theme::apply_theme_classes;
use gtk::prelude::*;
use gtk::{gio, glib};
use snipv_core::{
    AudioTrack, RecordArea, RecordingAudio, TrimRange, ffmpeg_gif_args, ffmpeg_mux_tracks,
    ffmpeg_trim_args, format_mmss, format_mmss_tenths, unique_file_name,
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
    /// Seconds after the picture started that each sound capture began.
    sys_offset: f64,
    mic_offset: f64,
    /// What the user asked for (the live state is `live_audio()`).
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
    let started = Instant::now();

    let (sys_wav, sys_child) = if audio.system {
        spawn_system_audio(&rec_dir, stamp)
    } else {
        (None, None)
    };
    let sys_offset = started.elapsed().as_secs_f64();
    let (mic_wav, mic_child) = if audio.mic {
        spawn_mic_audio(&rec_dir, stamp)
    } else {
        (None, None)
    };
    let mic_offset = started.elapsed().as_secs_f64();

    Ok(ActiveRecording {
        shell: shell.clone(),
        raw_video,
        sys_wav,
        mic_wav,
        sys_child,
        mic_child,
        sys_offset,
        mic_offset,
        audio,
        started,
        dest_dir,
    })
}

/// `pw-record`, tied to this app's life: if Snippit is closed or crashes mid-recording, the
/// sound capture is told to stop too instead of running on forever and filling memory.
fn sound_recorder() -> Command {
    if Path::new("/usr/bin/setpriv").exists() {
        let mut c = Command::new("/usr/bin/setpriv");
        c.args(["--pdeathsig", "INT", "pw-record"]);
        c
    } else {
        Command::new("pw-record")
    }
}

/// Removes temporary recording pieces left behind by an earlier run that ended abruptly.
/// Only files older than ten minutes are touched, so a recording in progress is safe.
pub fn sweep_stale_recording_files() {
    let Ok(entries) = std::fs::read_dir(runtime_dir().join("rec")) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(600));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Records what the PC is playing. PipeWire has no ".monitor" device names (that was the
/// old PulseAudio way and makes `pw-record` quit at once); instead the stream asks to listen
/// in on the default output with `stream.capture.sink`.
fn spawn_system_audio(rec_dir: &Path, stamp: i64) -> (Option<PathBuf>, Option<Child>) {
    let wav = rec_dir.join(format!("sys-{stamp}.wav"));
    let child = sound_recorder()
        .args([
            "-P",
            "{ stream.capture.sink = true }",
            "--format",
            "s16",
            "--rate",
            "48000",
            "--channels",
            "2",
        ])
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
    let child = sound_recorder()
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

    /// Which sound sources are really being captured right now. A source that was asked for
    /// but is missing (for example no microphone plugged in) makes its recorder quit at once.
    pub fn live_audio(&mut self) -> RecordingAudio {
        let alive = |c: &mut Option<Child>| {
            c.as_mut()
                .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
        };
        RecordingAudio {
            system: alive(&mut self.sys_child),
            mic: alive(&mut self.mic_child),
        }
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
        let (sys_offset, mic_offset) = (self.sys_offset, self.mic_offset);

        let (tx, rx) = mpsc::channel::<Result<PathBuf, String>>();
        std::thread::spawn(move || {
            stop_audio_child(sys_child);
            stop_audio_child(mic_child);

            let res = finalize_recording_files(
                &raw_video,
                &sys_wav,
                &mic_wav,
                (sys_offset, mic_offset),
                &dest_dir,
                &stem,
            );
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
                    f(Err("The recording could not be saved".to_string()));
                }
                glib::ControlFlow::Break
            }
        });
    }
}

fn run_ffmpeg(args: &[String]) -> bool {
    Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    dir.join(unique_file_name(stem, ext, |name| dir.join(name).exists()))
}

fn finalize_recording_files(
    raw_video: &Path,
    sys_wav: &Option<PathBuf>,
    mic_wav: &Option<PathBuf>,
    offsets: (f64, f64),
    dest_dir: &Path,
    stem: &str,
) -> Result<PathBuf, String> {
    if !raw_video.exists() {
        return Err("The screen recording was not written".to_string());
    }
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Could not create the Videos folder: {e}"))?;

    let ext = raw_video
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .unwrap_or("mp4")
        .to_string();
    let tracks: Vec<AudioTrack> = [(sys_wav, offsets.0), (mic_wav, offsets.1)]
        .into_iter()
        .filter_map(|(wav, off)| non_empty_file(wav).map(|p| AudioTrack::new(p, off)))
        .collect();

    if !tracks.is_empty() {
        let raw_str = raw_video.to_string_lossy();
        // MP4 with AAC sound first; WebM recordings (software fallback) get Opus instead.
        let attempts: &[(&str, &str)] = if ext.eq_ignore_ascii_case("webm") {
            &[("webm", "libopus")]
        } else {
            &[("mp4", "aac"), ("mkv", "aac")]
        };
        for (out_ext, codec) in attempts {
            let out = unique_path(dest_dir, stem, out_ext);
            let args = ffmpeg_mux_tracks(&raw_str, &tracks, &out.to_string_lossy(), codec);
            if run_ffmpeg(&args) && out.exists() {
                let _ = std::fs::remove_file(raw_video);
                return Ok(out);
            }
            let _ = std::fs::remove_file(&out);
        }
    }

    // No sound, or adding it failed: keep the picture so the capture is never lost.
    let out = unique_path(dest_dir, stem, &ext);
    move_or_copy(raw_video, &out).map_err(|e| format!("Could not save the recording: {e}"))?;
    Ok(out)
}

struct RecordingPill {
    root: gtk::Box,
    sys_icon: gtk::DrawingArea,
    mic_icon: gtk::DrawingArea,
    stop_btn: gtk::Button,
    trash_btn: gtk::Button,
    trash_label: gtk::Label,
}

fn build_recording_pill(timer_label: &gtk::Label, audio: RecordingAudio) -> RecordingPill {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    pill.add_css_class("rec-bar");
    pill.set_valign(gtk::Align::Center);
    pill.set_halign(gtk::Align::Center);

    let dot = IconView::new(Icon::RecordDot);
    dot.widget.set_margin_start(6);
    pill.append(&dot.widget);

    timer_label.add_css_class("rec-timer");
    pill.append(timer_label);

    let sys_icon = IconView::new(Icon::Speaker).widget;
    sys_icon.add_css_class("rec-source");
    sys_icon.set_can_target(true);
    sys_icon.set_tooltip_text(Some("Recording the PC's sound"));
    sys_icon.set_visible(audio.system);
    pill.append(&sys_icon);
    let mic_icon = IconView::new(Icon::Mic).widget;
    mic_icon.add_css_class("rec-source");
    mic_icon.set_can_target(true);
    mic_icon.set_tooltip_text(Some("Recording the microphone"));
    mic_icon.set_visible(audio.mic);
    pill.append(&mic_icon);

    let stop_btn = gtk::Button::new();
    stop_btn.add_css_class("sv-btn");
    stop_btn.add_css_class("danger");
    stop_btn.set_focusable(false);
    stop_btn.set_tooltip_text(Some("Stop and save (Win+Shift+R)"));
    let stop_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    stop_row.set_halign(gtk::Align::Center);
    stop_row.append(&IconView::new(Icon::Stop).widget);
    stop_row.append(&gtk::Label::new(Some("Stop")));
    stop_btn.set_child(Some(&stop_row));
    pill.append(&stop_btn);

    // Throwing a recording away takes two clicks, so a slip never loses it.
    let trash_btn = gtk::Button::new();
    trash_btn.add_css_class("sv-btn");
    trash_btn.add_css_class("rec-discard");
    trash_btn.set_focusable(false);
    trash_btn.set_tooltip_text(Some("Throw this recording away"));
    let trash_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    trash_row.set_halign(gtk::Align::Center);
    trash_row.append(&IconView::new(Icon::Trash).widget);
    let trash_label = gtk::Label::new(Some("Discard?"));
    trash_label.set_visible(false);
    trash_row.append(&trash_label);
    trash_btn.set_child(Some(&trash_row));
    pill.append(&trash_btn);

    RecordingPill {
        root: pill,
        sys_icon,
        mic_icon,
        stop_btn,
        trash_btn,
        trash_label,
    }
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
    );
    pill.root.set_margin_top(12);
    pill.root.set_margin_bottom(12);
    wrap.append(&pill.root);
    wrap
}

/// Lets the app stop a running recording from outside the bar (Win+Shift+R pressed again).
#[derive(Clone)]
pub struct RecordingHandle {
    stop: Rc<dyn Fn()>,
}

impl RecordingHandle {
    pub fn stop_and_save(&self) {
        (self.stop)();
    }
}

/// Shows the small floating bar for a running recording.
///
/// The bar never reacts to the keyboard: it may hold keyboard focus right after it appears,
/// and a stray Enter or Esc typed for the app being recorded must not end the recording.
/// `on_finished(path, error)`: saved file, or an error text, or neither when discarded.
pub fn show_recording_bar(
    app: &gtk::Application,
    recording: ActiveRecording,
    is_dark: bool,
    on_finished: impl Fn(Option<PathBuf>, Option<String>) + 'static,
) -> RecordingHandle {
    let win = gtk::Window::builder()
        .application(app)
        .title("Snippit Recording")
        .decorated(false)
        .resizable(false)
        .focus_visible(false)
        .build();
    win.add_css_class("snipv-recbar");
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
            let taken = rec_cell.borrow_mut().take();
            if let Some(rec) = taken {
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
            let taken = rec_cell.borrow_mut().take();
            if let Some(rec) = taken {
                closed.set(true);
                rec.discard();
                win.close();
                on_done(None, None);
            }
        })
    };

    let pill = build_recording_pill(&timer, audio);
    {
        let stop = stop_fn.clone();
        pill.stop_btn.connect_clicked(move |_| stop());
    }
    {
        // First click arms ("Discard?"), second click within 3 s really discards.
        let armed = Rc::new(Cell::new(0u32));
        let discard = discard_fn.clone();
        let label = pill.trash_label.clone();
        pill.trash_btn.connect_clicked(move |btn| {
            if label.is_visible() {
                discard();
                return;
            }
            let generation = armed.get().wrapping_add(1);
            armed.set(generation);
            label.set_visible(true);
            btn.add_css_class("armed");
            let (armed, label, btn) = (armed.clone(), label.clone(), btn.clone());
            glib::timeout_add_local_once(Duration::from_secs(3), move || {
                if armed.get() == generation {
                    label.set_visible(false);
                    btn.remove_css_class("armed");
                }
            });
        });
    }
    win.set_child(Some(&pill.root));

    let tick_rec = Rc::downgrade(&rec_cell);
    let tick_lbl = timer.clone();
    let tick_win = win.clone();
    let (sys_icon, mic_icon) = (pill.sys_icon.clone(), pill.mic_icon.clone());
    glib::timeout_add_local(Duration::from_millis(250), move || {
        if !tick_win.is_visible() {
            return glib::ControlFlow::Break;
        }
        let Some(rc) = tick_rec.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let state = rc
            .borrow_mut()
            .as_mut()
            .map(|r| (r.elapsed_secs(), r.live_audio()));
        match state {
            Some((secs, live)) => {
                tick_lbl.set_text(&format_mmss(secs));
                // Only show a sound source while it is really being captured.
                sys_icon.set_visible(live.system);
                mic_icon.set_visible(live.mic);
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        }
    });

    win.connect_close_request(move |_| {
        if !closed_early.get() {
            // Closed by the system (not by our buttons): keep the recording, never lose it.
            let taken = rec_cell.borrow_mut().take();
            if let Some(rec) = taken {
                closed_early.set(true);
                let on_done = on_done_rc.clone();
                rec.stop_and_finalize(move |res| match res {
                    Ok(path) => on_done(Some(path), None),
                    Err(err) => on_done(None, Some(err)),
                });
            }
        }
        glib::Propagation::Proceed
    });

    win.present();
    RecordingHandle { stop: stop_fn }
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

/// Puts the video *file* on the clipboard, so it can be pasted into a chat, mail or folder.
pub fn copy_video_uri(path: &Path) -> bool {
    let uri = format!("{}\r\n", gio::File::for_path(path).uri());
    if let Ok(mut child) = Command::new("wl-copy")
        .args(["--type", "text/uri-list"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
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
