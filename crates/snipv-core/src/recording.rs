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
    let scale = stage_scale.max(0.25);
    let max_lw = ((stage_w as f64) / scale).floor().max(16.0) as i32;
    let max_lh = ((stage_h as f64) / scale).floor().max(16.0) as i32;

    let lx = ((rect.x as f64) / scale).floor().clamp(0.0, (max_lw - 16) as f64) as i32;
    let ly = ((rect.y as f64) / scale).floor().clamp(0.0, (max_lh - 16) as f64) as i32;
    let raw_w = ((rect.w as f64) / scale).round() as i32;
    let raw_h = ((rect.h as f64) / scale).round() as i32;

    let avail_w = (max_lw - lx).max(16);
    let avail_h = (max_lh - ly).max(16);
    let mut w = raw_w.clamp(16, avail_w);
    let mut h = raw_h.clamp(16, avail_h);
    // H.264 / VAAPI encoders require even dimensions
    if w > 16 && w % 2 != 0 {
        w -= 1;
    }
    if h > 16 && h % 2 != 0 {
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
        let d = duration_secs.max(0.2);
        Self {
            start_secs: 0.0,
            end_secs: d,
            duration_secs: d,
        }
    }

    pub fn set_start(&mut self, s: f64) {
        self.start_secs = s.clamp(0.0, (self.end_secs - 0.2).max(0.0));
    }

    pub fn set_end(&mut self, e: f64) {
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
    let clamped = secs.max(0.0);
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

/// Builds `ffmpeg` arguments to add the recorded sound (system and/or microphone) to the
/// silent screen video. The picture is copied untouched; sound is encoded with `audio_codec`
/// (`"aac"` for MP4, `"libopus"` for WebM) and shifted by each track's start offset.
pub fn ffmpeg_mux_tracks(
    video_path: &str,
    tracks: &[AudioTrack],
    out_path: &str,
    audio_codec: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-y".into(), "-i".into(), video_path.into()];
    for t in tracks.iter().take(2) {
        args.extend([
            "-itsoffset".into(),
            format!("{:.3}", t.start_offset_secs),
            "-i".into(),
            t.path.clone(),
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
    args.push(out_path.into());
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
    (2..10_000)
        .map(|n| format!("{stem}-{n}.{ext}"))
        .find(|c| !taken(c))
        .unwrap_or(first)
}

/// Builds `ffmpeg` arguments to trim `src_mp4` cleanly to `[start_secs, end_secs]`.
pub fn ffmpeg_trim_args(
    src_mp4: &str,
    start_secs: f64,
    end_secs: f64,
    out_mp4: &str,
) -> Vec<String> {
    let dur = (end_secs - start_secs).max(0.2);
    vec![
        "-y".into(),
        "-ss".into(),
        format!("{start_secs:.3}"),
        "-i".into(),
        src_mp4.into(),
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
        out_mp4.into(),
    ]
}

/// Builds `ffmpeg` arguments for a crisp 15fps animated GIF using a 2-pass palette filter.
pub fn ffmpeg_gif_args(
    src_mp4: &str,
    start_secs: f64,
    end_secs: f64,
    out_gif: &str,
) -> Vec<String> {
    let dur = (end_secs - start_secs).max(0.2);
    vec![
        "-y".into(),
        "-ss".into(),
        format!("{start_secs:.3}"),
        "-t".into(),
        format!("{dur:.3}"),
        "-i".into(),
        src_mp4.into(),
        "-vf".into(),
        "fps=15,scale=min(1280\\,iw):-1:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3".into(),
        "-loop".into(),
        "0".into(),
        out_gif.into(),
    ]
}
