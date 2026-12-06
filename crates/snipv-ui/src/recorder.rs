use crate::icons::{Icon, IconView};
use crate::shell::{ShellBridge, runtime_dir};
use crate::theme::apply_theme_classes;
use gtk::prelude::*;
use gtk::{gio, glib};
use snipv_core::{
    AudioTrack, RecordArea, RecordingAudio, TrimRange, ffmpeg_gif_args, ffmpeg_mux_tracks,
    ffmpeg_trim_args, format_mmss, format_mmss_tenths, safe_ffmpeg_path, unique_file_name,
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
    if let Ok(Some(_)) = c.try_wait() {
        return;
    }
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

/// How long the video is, or `None` if it cannot be read (broken or empty file).
fn probe_duration_secs(path: &Path) -> Option<f64> {
    let safe = safe_ffmpeg_path(&path.to_string_lossy());
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(&safe)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.05)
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

/// The screen shown after a recording: the video, one trim track with two handles, and the
/// things you can do with the clip.
pub struct VideoReviewBox {
    pub root: gtk::Box,
    video: gtk::Video,
    track: gtk::DrawingArea,
    readout: gtk::Label,
    save_trim_btn: gtk::Button,
    save_gif_btn: gtk::Button,
    path: RefCell<Option<PathBuf>>,
    trim: Cell<TrimRange>,
    load_gen: Cell<u64>,
    /// False until the video's real length is known; the trim bar is locked meanwhile.
    duration_known: Cell<bool>,
    load_failed: Cell<bool>,
    probe_failed: Cell<bool>,
    probe_failed_ticks: Cell<u8>,
    exporting: Cell<bool>,
    /// Which end is being dragged: 0 = start, 1 = end, 2 = just scrubbing the playhead.
    grabbed: Cell<u8>,
    drag_origin_x: Cell<f64>,
    dragging: Cell<bool>,
    notify: Rc<dyn Fn(&str)>,
}

const TRACK_PAD: f64 = 12.0;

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
        video.add_css_class("video-frame");
        video.set_overflow(gtk::Overflow::Hidden);
        root.append(&video);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("video-trim-bar");

        let trim_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let cut_ic = IconView::new(Icon::Scissors);
        cut_ic.widget.set_tooltip_text(Some("Trim: drag the two ends to cut the start or the end"));
        cut_ic.widget.set_can_target(true);
        trim_row.append(&cut_ic.widget);

        let track = gtk::DrawingArea::new();
        track.set_content_height(30);
        track.set_hexpand(true);
        track.add_css_class("trim-track");
        track.set_widget_name("trim-track");
        track.set_cursor_from_name(Some("pointer"));
        trim_row.append(&track);

        let readout = gtk::Label::new(Some(""));
        readout.add_css_class("sv-status-label");
        readout.set_widget_name("video-readout");
        readout.set_width_chars(27);
        readout.set_xalign(1.0);
        trim_row.append(&readout);
        card.append(&trim_row);

        let actions_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        actions_row.set_halign(gtk::Align::End);
        let btn_save_trim = make_action_btn(
            Icon::Save,
            "Save trimmed copy",
            "Saves only the part between the two handles as a new video",
        );
        btn_save_trim.add_css_class("sv-secondary");
        btn_save_trim.add_css_class("compact");
        btn_save_trim.remove_css_class("sv-btn");
        let btn_gif = make_action_btn(
            Icon::Image,
            "Save as GIF",
            "Saves the selected part as an animated picture (no sound)",
        );
        let btn_copy = make_action_btn(Icon::Copy, "Copy", "Copy the video file (Ctrl+C)");
        let btn_folder = make_action_btn(Icon::Folder, "Show in folder", "Open the folder it was saved in");
        let btn_share = make_action_btn(Icon::Share, "Share", "Send the video with another app");
        actions_row.append(&btn_gif);
        actions_row.append(&btn_copy);
        actions_row.append(&btn_folder);
        actions_row.append(&btn_share);
        actions_row.append(&btn_save_trim);
        card.append(&actions_row);
        root.append(&card);

        let me = Rc::new(Self {
            root,
            video,
            track,
            readout,
            save_trim_btn: btn_save_trim.clone(),
            save_gif_btn: btn_gif.clone(),
            path: RefCell::new(None),
            trim: Cell::new(TrimRange::full(10.0)),
            load_gen: Cell::new(0),
            duration_known: Cell::new(false),
            load_failed: Cell::new(false),
            probe_failed: Cell::new(false),
            probe_failed_ticks: Cell::new(0),
            exporting: Cell::new(false),
            grabbed: Cell::new(2),
            drag_origin_x: Cell::new(0.0),
            dragging: Cell::new(false),
            notify,
        });

        {
            let weak = Rc::downgrade(&me);
            me.track.set_draw_func(move |da, cr, w, h| {
                if let Some(m) = weak.upgrade() {
                    m.draw_track(da, cr, w as f64, h as f64);
                }
            });
        }
        {
            let drag = gtk::GestureDrag::new();
            let m = me.clone();
            drag.connect_drag_begin(move |_, x, _| {
                m.dragging.set(m.duration_known.get());
                if !m.dragging.get() {
                    return;
                }
                let tr = m.trim.get();
                let w = m.track.width() as f64;
                let (sx, ex) = (m.time_to_x(tr.start_secs, w), m.time_to_x(tr.end_secs, w));
                let (ds, de) = ((x - sx).abs(), (x - ex).abs());
                let near = 16.0;
                // Where the two handles sit on top of each other, the side you press on wins.
                let which = if ds <= near && (ds < de || (ds == de && x < sx)) {
                    0
                } else if de <= near {
                    1
                } else {
                    2
                };
                m.grabbed.set(which);
                m.drag_origin_x.set(x);
                m.pause();
                m.drag_to(x);
            });
            let m = me.clone();
            drag.connect_drag_update(move |_, dx, _| {
                if m.dragging.get() {
                    m.drag_to(m.drag_origin_x.get() + dx);
                }
            });
            let m = me.clone();
            drag.connect_drag_end(move |_, _, _| m.dragging.set(false));
            me.track.add_controller(drag);
        }
        {
            // Keeps the playhead moving and makes Play preview exactly the part that is kept.
            let weak = Rc::downgrade(&me);
            glib::timeout_add_local(Duration::from_millis(80), move || {
                let Some(m) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if m.root.is_mapped() {
                    if let Some(stream) = m.video.media_stream() {
                        // Fallback when the file's length could not be read up front: take it
                        // from the player once it has opened the video.
                        if !m.duration_known.get() && !m.load_failed.get() {
                            if stream.error().is_some() {
                                m.set_load_failed();
                            } else if stream.is_prepared() {
                                let d = stream.duration() as f64 / 1_000_000.0;
                                if d > 0.05 {
                                    m.set_duration(d);
                                } else if m.probe_failed.get() {
                                    m.set_load_failed();
                                }
                            } else if m.probe_failed.get() {
                                let ticks = m.probe_failed_ticks.get().saturating_add(1);
                                m.probe_failed_ticks.set(ticks);
                                if ticks >= 25 {
                                    // ~2 s after ffprobe already failed and the player still has no duration
                                    m.set_load_failed();
                                }
                            }
                        }
                        if stream.is_playing() {
                            if m.duration_known.get() {
                                let tr = m.trim.get();
                                let now = stream.timestamp() as f64 / 1_000_000.0;
                                if now >= tr.end_secs - 0.02 {
                                    stream.pause();
                                    stream.seek((tr.start_secs * 1_000_000.0) as i64);
                                } else if now < tr.start_secs - 0.05 {
                                    stream.seek((tr.start_secs * 1_000_000.0) as i64);
                                }
                            }
                            m.track.queue_draw();
                        }
                    }
                }
                glib::ControlFlow::Continue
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
            btn_copy.connect_clicked(move |_| m.copy_file());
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
                    launcher.launch(Some(&win), gio::Cancellable::NONE, |_| {});
                }
            });
        }

        me
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.path.borrow().clone()
    }

    pub fn readout_text(&self) -> String {
        self.readout.text().to_string()
    }

    pub fn copy_file(&self) {
        let path = self.path.borrow().clone();
        if let Some(p) = path {
            if copy_video_uri(&p) {
                (self.notify)("Copied the video file");
            } else {
                (self.notify)("Could not copy the video");
            }
        }
    }

    pub fn toggle_play(&self) {
        if let Some(stream) = self.video.media_stream() {
            if stream.is_playing() {
                stream.pause();
            } else {
                stream.play();
            }
        }
    }

    /// Stops playback (used when the window is closed or another capture starts).
    pub fn pause(&self) {
        if let Some(stream) = self.video.media_stream() {
            if stream.is_playing() {
                stream.pause();
            }
        }
    }

    pub fn load_file(self: &Rc<Self>, path: &Path) {
        let next_gen = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(next_gen);
        *self.path.borrow_mut() = Some(path.to_path_buf());
        self.video.set_file(Some(&gio::File::for_path(path)));
        // Until the real length is known the trim bar is locked: a handle dragged against
        // a guessed length would jump (or be thrown away) when the real one arrives.
        self.duration_known.set(false);
        self.load_failed.set(false);
        self.probe_failed.set(false);
        self.probe_failed_ticks.set(0);
        self.trim.set(TrimRange::full(1.0));
        self.sync();

        let probe_path = path.to_path_buf();
        let (tx, rx) = mpsc::channel::<Option<f64>>();
        std::thread::spawn(move || {
            let _ = tx.send(probe_duration_secs(&probe_path));
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(30), move || match rx.try_recv() {
            Ok(dur) => {
                if let Some(me) = weak.upgrade() {
                    // Only for the video still on screen, and only if nothing else (the
                    // player itself) has supplied the length in the meantime.
                    if me.load_gen.get() == next_gen && !me.duration_known.get() {
                        if let Some(d) = dur {
                            me.set_duration(d);
                        } else {
                            me.probe_failed.set(true);
                            let empty_or_missing = me
                                .path
                                .borrow()
                                .as_ref()
                                .is_none_or(|p| std::fs::metadata(p).map(|m| m.len() == 0).unwrap_or(true));
                            if empty_or_missing {
                                me.set_load_failed();
                            }
                        }
                    }
                }
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    }

    fn set_duration(&self, secs: f64) {
        self.load_failed.set(false);
        self.trim.set(TrimRange::full(secs));
        self.duration_known.set(true);
        self.sync();
    }

    fn set_load_failed(&self) {
        self.duration_known.set(false);
        self.load_failed.set(true);
        self.sync();
    }

    fn time_to_x(&self, secs: f64, width: f64) -> f64 {
        let dur = self.trim.get().duration_secs.max(0.2);
        TRACK_PAD + (secs / dur).clamp(0.0, 1.0) * (width - TRACK_PAD * 2.0).max(1.0)
    }

    fn x_to_time(&self, x: f64, width: f64) -> f64 {
        let dur = self.trim.get().duration_secs.max(0.2);
        ((x - TRACK_PAD) / (width - TRACK_PAD * 2.0).max(1.0)).clamp(0.0, 1.0) * dur
    }

    fn drag_to(&self, x: f64) {
        let t = self.x_to_time(x, self.track.width() as f64);
        let mut tr = self.trim.get();
        let shown = match self.grabbed.get() {
            0 => {
                tr.set_start(t);
                tr.start_secs
            }
            1 => {
                tr.set_end(t);
                tr.end_secs
            }
            _ => t,
        };
        self.trim.set(tr);
        // Show the exact frame under the handle while dragging.
        if let Some(stream) = self.video.media_stream() {
            if stream.is_prepared() {
                stream.seek((shown * 1_000_000.0) as i64);
            }
        }
        self.sync();
    }

    fn sync(&self) {
        if self.load_failed.get() {
            self.readout.set_text("This video could not be opened");
            self.save_trim_btn.set_sensitive(false);
            self.save_gif_btn.set_sensitive(false);
            self.track.queue_draw();
            return;
        }
        if !self.duration_known.get() {
            self.readout.set_text("Reading the video…");
            self.save_trim_btn.set_sensitive(false);
            self.save_gif_btn.set_sensitive(false);
            self.track.queue_draw();
            return;
        }
        let tr = self.trim.get();
        let trimmed = tr.start_secs > 0.05 || tr.end_secs < tr.duration_secs - 0.05;
        self.readout.set_text(&if trimmed {
            format!(
                "{} – {}  ·  keeps {:.1} s",
                format_mmss_tenths(tr.start_secs),
                format_mmss_tenths(tr.end_secs),
                tr.span()
            )
        } else {
            format!("Whole video  ·  {:.1} s", tr.span())
        });
        self.save_gif_btn.set_sensitive(true);
        self.save_trim_btn.set_sensitive(trimmed);
        self.track.queue_draw();
    }

    fn draw_track(&self, da: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: f64, h: f64) {
        if w <= TRACK_PAD * 2.0 + 1.0 {
            return;
        }
        use std::f64::consts::{FRAC_PI_2, PI};
        let pill = |cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64| {
            let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
            cr.new_sub_path();
            cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
            cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
            cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
            cr.arc(x + r, y + r, r, PI, PI + FRAC_PI_2);
            cr.close_path();
        };
        // Accent colour comes from the theme (`.trim-track { color: var(--sv-accent) }`),
        // the neutral track from the readout label's text colour.
        let accent = da.color();
        let neutral = self.readout.color();
        let tr = self.trim.get();
        let (sx, ex) = (self.time_to_x(tr.start_secs, w), self.time_to_x(tr.end_secs, w));
        let mid = h * 0.5;

        pill(cr, TRACK_PAD, mid - 3.0, w - TRACK_PAD * 2.0, 6.0, 3.0);
        cr.set_source_rgba(
            neutral.red() as f64,
            neutral.green() as f64,
            neutral.blue() as f64,
            0.30,
        );
        let _ = cr.fill();

        if self.duration_known.get() {
            pill(cr, sx, mid - 3.0, (ex - sx).max(1.0), 6.0, 3.0);
        } else {
            cr.new_path();
        }
        cr.set_source_rgba(
            accent.red() as f64,
            accent.green() as f64,
            accent.blue() as f64,
            1.0,
        );
        let _ = cr.fill();

        // Playhead
        if let Some(stream) = self.video.media_stream() {
            let now = stream.timestamp() as f64 / 1_000_000.0;
            if now > 0.0 {
                let px = self.time_to_x(now, w);
                cr.set_line_width(2.0);
                cr.set_source_rgba(
                    neutral.red() as f64,
                    neutral.green() as f64,
                    neutral.blue() as f64,
                    0.95,
                );
                cr.move_to(px, mid - 9.0);
                cr.line_to(px, mid + 9.0);
                let _ = cr.stroke();
            }
        }

        if !self.duration_known.get() {
            return; // no handles until the length is known
        }
        for hx in [sx, ex] {
            pill(cr, hx - 6.5, mid - 11.5 + 1.0, 13.0, 23.0, 5.0);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
            let _ = cr.fill();
            pill(cr, hx - 6.0, mid - 11.0, 12.0, 22.0, 4.5);
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.5);
            cr.set_source_rgba(
                accent.red() as f64,
                accent.green() as f64,
                accent.blue() as f64,
                1.0,
            );
            let _ = cr.stroke();
            // Grip line
            cr.set_line_width(1.5);
            cr.move_to(hx, mid - 4.5);
            cr.line_to(hx, mid + 4.5);
            let _ = cr.stroke();
        }
    }

    fn run_export(self: &Rc<Self>, as_gif: bool) {
        if self.exporting.get() {
            (self.notify)("Still saving the previous clip…");
            return;
        }
        let Some(src) = self.path.borrow().clone() else {
            return;
        };
        if self.load_failed.get() {
            (self.notify)("This video could not be opened");
            return;
        }
        if !self.duration_known.get() {
            (self.notify)("The video is still loading");
            return;
        }
        self.exporting.set(true);
        let tr = self.trim.get();
        let parent = src.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
        let stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Snippit-clip")
            .to_string();
        // Never overwrite something saved earlier.
        let out = if as_gif {
            unique_path(&parent, &stem, "gif")
        } else {
            unique_path(&parent, &format!("{stem}-trimmed"), "mp4")
        };
        let src_s = src.to_string_lossy().into_owned();
        let out_s = out.to_string_lossy().into_owned();
        let args = if as_gif {
            ffmpeg_gif_args(&src_s, tr.start_secs, tr.end_secs, &out_s)
        } else {
            ffmpeg_trim_args(&src_s, tr.start_secs, tr.end_secs, &out_s)
        };
        (self.notify)(if as_gif {
            "Making the GIF…"
        } else {
            "Saving the trimmed copy…"
        });

        let (tx, rx) = mpsc::channel::<bool>();
        let out_thread = out.clone();
        std::thread::spawn(move || {
            let ok = run_ffmpeg(&args) && out_thread.exists();
            if !ok {
                let _ = std::fs::remove_file(&out_thread);
            }
            let _ = tx.send(ok);
        });

        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(50), move || match rx.try_recv() {
            Ok(ok) => {
                if let Some(me) = weak.upgrade() {
                    me.exporting.set(false);
                    if ok {
                        let name = out.file_name().and_then(|s| s.to_str()).unwrap_or("clip");
                        (me.notify)(&format!("Saved {name}"));
                    } else if as_gif {
                        (me.notify)("The GIF could not be made");
                    } else {
                        (me.notify)("The trimmed copy could not be saved");
                    }
                }
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(me) = weak.upgrade() {
                    me.exporting.set(false);
                }
                glib::ControlFlow::Break
            }
        });
    }
}

fn make_action_btn(icon: Icon, text: &str, tooltip: &str) -> gtk::Button {
    let btn = gtk::Button::new();
    btn.add_css_class("sv-btn");
    btn.add_css_class("labelled");
    btn.set_focusable(false);
    btn.set_tooltip_text(Some(tooltip));
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_halign(gtk::Align::Center);
    row.append(&IconView::new(icon).widget);
    row.append(&gtk::Label::new(Some(text)));
    btn.set_child(Some(&row));
    btn
}
