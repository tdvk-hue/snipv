use serde::{Deserialize, Serialize};

use crate::pixel_ops::RectI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureKind {
    Photo,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordArea {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RecordingAudio {
    pub system: bool,
    pub mic: bool,
}

/// Converts stage pixel coordinates (e.g. from a 4K screenshot at 125% scaling)
/// into GNOME ScreencastArea logical coordinates with even width/height >= 16 px.
pub fn stage_rect_to_logical(
    rect: RectI,
    stage_scale: f64,
    stage_w: u32,
    stage_h: u32,
) -> RecordArea {
    let scale = if stage_scale.is_finite() {
        stage_scale.max(0.25)
    } else {
        1.0
    };
    let max_lw = ((stage_w as f64) / scale)
        .floor()
        .clamp(2.0, i32::MAX as f64) as i32;
    let max_lh = ((stage_h as f64) / scale)
        .floor()
        .clamp(2.0, i32::MAX as f64) as i32;
    let min_w = 16.min(max_lw);
    let min_h = 16.min(max_lh);

    let lx = ((rect.x as f64) / scale)
        .floor()
        .clamp(0.0, (max_lw - min_w) as f64) as i32;
    let ly = ((rect.y as f64) / scale)
        .floor()
        .clamp(0.0, (max_lh - min_h) as f64) as i32;
    let raw_w = ((rect.w as f64) / scale).round().clamp(0.0, max_lw as f64) as i32;
    let raw_h = ((rect.h as f64) / scale).round().clamp(0.0, max_lh as f64) as i32;

    let avail_w = (max_lw - lx).max(min_w);
    let avail_h = (max_lh - ly).max(min_h);
    let mut w = raw_w.clamp(min_w, avail_w);
    let mut h = raw_h.clamp(min_h, avail_h);
    // H.264 / VAAPI encoders require even dimensions
    if w > 2 && w % 2 != 0 {
        w -= 1;
    }
    if h > 2 && h % 2 != 0 {
        h -= 1;
    }

    RecordArea {
        x: lx,
        y: ly,
        w,
        h,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrimRange {
    pub start_secs: f64,
    pub end_secs: f64,
    pub duration_secs: f64,
}

impl TrimRange {
    pub fn full(duration_secs: f64) -> Self {
        let d = if duration_secs.is_finite() {
            duration_secs.max(0.2)
        } else {
            10.0
        };
        Self {
            start_secs: 0.0,
            end_secs: d,
            duration_secs: d,
        }
    }

    pub fn set_start(&mut self, s: f64) {
        if !s.is_finite() {
            return;
        }
        self.start_secs = s.clamp(0.0, (self.end_secs - 0.2).max(0.0));
    }

    pub fn set_end(&mut self, e: f64) {
        if !e.is_finite() {
            return;
        }
        self.end_secs = e.clamp((self.start_secs + 0.2).min(self.duration_secs), self.duration_secs);
    }

    pub fn span(&self) -> f64 {
        (self.end_secs - self.start_secs).max(0.2)
    }
}

pub fn format_mmss(secs: u64) -> String {
    let m = secs / 60;
    let s = secs % 60;
    format!("{m:02}:{s:02}")
}

pub fn format_mmss_tenths(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "00:00.0".to_string();
    }
    let clamped = secs.min(359_999.9);
    let total_tenths = (clamped * 10.0).round() as u64;
    let m = total_tenths / 600;
    let s = (total_tenths / 10) % 60;
    let t = total_tenths % 10;
    format!("{m:02}:{s:02}.{t}")
}

/// One recorded sound track and how many seconds after the video it started. Sound capture
/// starts a moment after the picture, so without this offset the sound would play early.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioTrack {
    pub path: String,
    pub start_offset_secs: f64,
}

impl AudioTrack {
    pub fn new(path: impl Into<String>, start_offset_secs: f64) -> Self {
        Self {
            path: path.into(),
            // Guard against clock oddities: never negative, never absurd.
            start_offset_secs: if start_offset_secs.is_finite() {
                start_offset_secs.clamp(0.0, 5.0)
            } else {
                0.0
            },
        }
    }
}

pub fn safe_ffmpeg_path(path: &str) -> String {
    let has_scheme_in_first_segment = path.split('/').next().is_some_and(|first| first.contains(':'));
    if path.starts_with('-') || (!path.starts_with('/') && has_scheme_in_first_segment) {
        format!("./{path}")
    } else {
        path.to_string()
    }
}

/// Builds `ffmpeg` arguments to add the recorded sound (system and/or microphone) to the
/// silent screen video. The picture is copied untouched; sound is encoded with `audio_codec`
/// (`"aac"` for MP4, `"libopus"` for WebM) and shifted by each track's start offset.
pub fn ffmpeg_mux_tracks(
    video_path: &str,
    tracks: &[AudioTrack],
    out_path: &str,
    audio_codec: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-y".into(), "-i".into(), safe_ffmpeg_path(video_path)];
    for t in tracks.iter().take(2) {
        let offset = if t.start_offset_secs.is_finite() {
            t.start_offset_secs.clamp(0.0, 5.0)
        } else {
            0.0
        };
        args.extend([
            "-itsoffset".into(),
            format!("{offset:.3}"),
            "-i".into(),
            safe_ffmpeg_path(&t.path),
        ]);
    }
    match tracks.len().min(2) {
        2 => args.extend([
            "-filter_complex".into(),
            "[1:a][2:a]amix=inputs=2:duration=longest:normalize=0[aout]".into(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "[aout]".into(),
        ]),
        1 => args.extend(["-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into()]),
        _ => {}
    }
    if tracks.is_empty() {
        args.extend(["-c".into(), "copy".into()]);
    } else {
        args.extend([
            "-c:v".into(),
            "copy".into(),
            "-c:a".into(),
            audio_codec.into(),
            "-b:a".into(),
            "160k".into(),
            "-shortest".into(),
        ]);
    }
    if out_path.ends_with(".mp4") {
        args.extend(["-movflags".into(), "+faststart".into()]);
    }
    args.push(safe_ffmpeg_path(out_path));
    args
}

/// Builds `ffmpeg` arguments to mux a silent MP4 screen recording with optional system and/or
/// microphone WAV tracks into a single MP4 with AAC audio.
pub fn ffmpeg_mux_args(
    video_path: &str,
    sys_wav: Option<&str>,
    mic_wav: Option<&str>,
    out_mp4: &str,
) -> Vec<String> {
    let tracks: Vec<AudioTrack> = [sys_wav, mic_wav]
        .into_iter()
        .flatten()
        .map(|p| AudioTrack::new(p, 0.0))
        .collect();
    ffmpeg_mux_tracks(video_path, &tracks, out_mp4, "aac")
}

/// Picks a file name in `existing` style that does not collide: `stem.ext`, then
/// `stem-2.ext`, `stem-3.ext`, … `taken` says whether a candidate is already used.
pub fn unique_file_name(stem: &str, ext: &str, taken: impl Fn(&str) -> bool) -> String {
    let first = format!("{stem}.{ext}");
    if !taken(&first) {
        return first;
    }
    if let Some(c) = (2..10_000)
        .map(|n| format!("{stem}-{n}.{ext}"))
        .find(|c| !taken(c))
    {
        return c;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(10_000);
    format!("{stem}-{nanos}.{ext}")
}

fn sanitize_trim_bounds(start_secs: f64, end_secs: f64) -> (f64, f64) {
    let start = if start_secs.is_finite() {
        start_secs.max(0.0)
    } else {
        0.0
    };
    let end = if end_secs.is_finite() {
        end_secs.max(start)
    } else {
        start
    };
    (start, (end - start).max(0.2))
}

/// Builds `ffmpeg` arguments to trim `src_mp4` cleanly to `[start_secs, end_secs]`.
pub fn ffmpeg_trim_args(
    src_mp4: &str,
    start_secs: f64,
    end_secs: f64,
    out_mp4: &str,
) -> Vec<String> {
    let (start, dur) = sanitize_trim_bounds(start_secs, end_secs);
    vec![
        "-y".into(),
        "-ss".into(),
        format!("{start:.3}"),
        "-i".into(),
        safe_ffmpeg_path(src_mp4),
        "-t".into(),
        format!("{dur:.3}"),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "veryfast".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-c:a".into(),
        "aac".into(),
        "-movflags".into(),
        "+faststart".into(),
        safe_ffmpeg_path(out_mp4),
    ]
}

/// Builds `ffmpeg` arguments for a crisp 15fps animated GIF using a 2-pass palette filter.
pub fn ffmpeg_gif_args(
    src_mp4: &str,
    start_secs: f64,
    end_secs: f64,
    out_gif: &str,
) -> Vec<String> {
    let (start, dur) = sanitize_trim_bounds(start_secs, end_secs);
    vec![
        "-y".into(),
        "-ss".into(),
        format!("{start:.3}"),
        "-t".into(),
        format!("{dur:.3}"),
        "-i".into(),
        safe_ffmpeg_path(src_mp4),
        "-vf".into(),
        "fps=15,scale=min(1280\\,iw):-1:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3".into(),
        "-loop".into(),
        "0".into(),
        safe_ffmpeg_path(out_gif),
    ]
}
