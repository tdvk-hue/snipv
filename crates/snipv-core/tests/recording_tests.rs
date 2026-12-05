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
