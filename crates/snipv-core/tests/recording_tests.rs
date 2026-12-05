use snipv_core::{
    RectI, TrimRange, ffmpeg_gif_args, ffmpeg_mux_args, ffmpeg_trim_args, format_mmss,
    format_mmss_tenths, stage_rect_to_logical,
};

#[test]
fn converts_4k_stage_rect_at_125_scaling_to_even_logical_rect() {
    // 4K 3840x2160 at 1.25 scale -> logical 3072x1728
    let area = stage_rect_to_logical(RectI::new(125, 250, 1001, 627), 1.25, 3840, 2160);
    assert_eq!(area.x, 100);
    assert_eq!(area.y, 200);
    assert_eq!(area.w % 2, 0);
    assert_eq!(area.h % 2, 0);
    assert!(area.w >= 800 && area.h >= 500);
}

#[test]
fn trim_range_clamping_and_ffmpeg_args_work() {
    let mut tr = TrimRange::full(12.4);
    tr.set_start(3.5);
    tr.set_end(9.0);
    assert!((tr.span() - 5.5).abs() < 1e-6);
    tr.set_start(20.0);
    assert!(tr.end_secs - tr.start_secs >= 0.19);

    assert_eq!(format_mmss(65), "01:05");
    assert_eq!(format_mmss_tenths(12.34), "00:12.3");

    let mux = ffmpeg_mux_args("v.mp4", Some("sys.wav"), Some("mic.wav"), "out.mp4");
    assert!(mux.iter().any(|a| a.contains("amix=inputs=2:duration=longest:normalize=0[aout]")));
    assert!(mux.contains(&"out.mp4".to_string()));

    let trim = ffmpeg_trim_args("in.mp4", 1.5, 5.5, "trim.mp4");
    assert!(trim.contains(&"1.500".to_string()));
    assert!(trim.contains(&"4.000".to_string()));

    let gif = ffmpeg_gif_args("in.mp4", 0.0, 3.0, "out.gif");
    assert!(gif.iter().any(|a| a.contains("palettegen")));
}

#[test]
fn sound_tracks_are_shifted_to_line_up_with_the_picture() {
    use snipv_core::{AudioTrack, ffmpeg_mux_tracks};
    let one = ffmpeg_mux_tracks("v.mp4", &[AudioTrack::new("sys.wav", 0.137)], "out.mp4", "aac");
    let pos = one.iter().position(|a| a == "-itsoffset").unwrap();
    assert_eq!(one[pos + 1], "0.137");
    assert_eq!(one[pos + 3], "sys.wav");
    assert!(one.windows(2).any(|w| w == ["-c:v", "copy"]));
    assert!(one.contains(&"+faststart".to_string()));
    assert_eq!(one.last().unwrap(), "out.mp4");

    let two = ffmpeg_mux_tracks(
        "v.webm",
        &[AudioTrack::new("sys.wav", 0.1), AudioTrack::new("mic.wav", 0.25)],
        "out.webm",
        "libopus",
    );
    assert_eq!(two.iter().filter(|a| *a == "-itsoffset").count(), 2);
    assert!(two.iter().any(|a| a.contains("amix=inputs=2")));
    assert!(two.contains(&"libopus".to_string()));
    assert!(!two.contains(&"+faststart".to_string()));

    let none = ffmpeg_mux_tracks("v.mp4", &[], "out.mp4", "aac");
    assert!(none.windows(2).any(|w| w == ["-c", "copy"]));

    // Offsets are sanitised: never negative, NaN or huge.
    assert_eq!(AudioTrack::new("a", -3.0).start_offset_secs, 0.0);
    assert_eq!(AudioTrack::new("a", f64::NAN).start_offset_secs, 0.0);
    assert_eq!(AudioTrack::new("a", 99.0).start_offset_secs, 5.0);
}

#[test]
fn exports_never_overwrite_an_earlier_file() {
    use snipv_core::unique_file_name;
    let taken = ["clip-trimmed.mp4", "clip-trimmed-2.mp4"];
    assert_eq!(unique_file_name("clip", "gif", |n| taken.contains(&n)), "clip.gif");
    assert_eq!(
        unique_file_name("clip-trimmed", "mp4", |n| taken.contains(&n)),
        "clip-trimmed-3.mp4"
    );
}

#[test]
fn very_short_video_trim_range_and_args_never_panic_or_invert() {
    for secs in [0.06, 0.15, 0.2, 0.3] {
        let mut tr = TrimRange::full(secs);
        assert!(tr.duration_secs >= 0.2);
        assert!(tr.end_secs >= tr.start_secs);
        tr.set_start(-5.0);
        tr.set_end(99.0);
        tr.set_start(secs * 0.8);
        tr.set_end(0.0);
        assert!(tr.end_secs >= tr.start_secs);
        assert!(tr.span() >= 0.2);

        let trim = ffmpeg_trim_args("short.mp4", tr.start_secs, tr.end_secs, "short-trim.mp4");
        let t_idx = trim.iter().position(|a| a == "-t").unwrap();
        let dur: f64 = trim[t_idx + 1].parse().unwrap();
        assert!(dur.is_finite() && dur >= 0.2);

        let gif = ffmpeg_gif_args("short.mp4", tr.start_secs, tr.end_secs, "short.gif");
        let g_idx = gif.iter().position(|a| a == "-t").unwrap();
        let gdur: f64 = gif[g_idx + 1].parse().unwrap();
        assert!(gdur.is_finite() && gdur >= 0.2);
    }
}
