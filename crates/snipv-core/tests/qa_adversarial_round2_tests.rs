use snipv_core::{
    Annotation, AudioTrack, Color, RectI, RgbaBuffer, SnipDocument, SnipSettings,
    ViewportTransform, ffmpeg_mux_tracks, ffmpeg_trim_args, fit_window_for_image,
    format_mmss_tenths, freeform_mask_crop, parse_tesseract_tsv,
};

fn blank_doc(w: u32, h: u32) -> SnipDocument {
    SnipDocument::new(RgbaBuffer::new_empty(w, h))
}

#[test]
fn rect_i_intersect_overflows_on_extreme_disjoint_rects() {
    let a = RectI::new(i32::MIN, 0, 10, 10);
    let b = RectI::new(i32::MAX, 0, 10, 10);
    let inter = a.intersect(b);
    assert_eq!((inter.w, inter.h), (0, 0));
}

#[test]
fn fit_window_for_image_overflows_on_extreme_chrome_height() {
    let (w, h) = fit_window_for_image(1920, 1080, 1.0, 1920, 1080, 320, 260, 0, i32::MIN);
    assert!(w > 0 && w <= 1920);
    assert!(h > 0 && h <= 1080);
}

#[test]
fn ocr_quick_redact_drops_phone_number_adjacent_to_another_number() {
    let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\t10\t20\t80\t18\t95\t+47412345
5\t1\t1\t1\t1\t2\t98\t20\t70\t18\t95\t20260123";
    let rects = parse_tesseract_tsv(tsv).detect_sensitive_rects();
    assert!(
        rects.iter().any(|r| r.x <= 15.0 && r.x + r.w >= 85.0),
        "valid +47412345 phone number was leaked unredacted when sitting near another number: {rects:?}"
    );
}

#[test]
fn ocr_quick_redact_misses_phone_with_unicode_en_dash() {
    let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\t20\t20\t120\t18\t95\t412\u{2013}34\u{2013}567";
    let rects = parse_tesseract_tsv(tsv).detect_sensitive_rects();
    assert!(
        !rects.is_empty(),
        "phone number with Unicode en-dash was missed by quick redact"
    );
}

#[test]
fn document_mutations_accept_nan_and_negative_font_size() {
    let mut doc = blank_doc(400, 300);
    let red = Color::rgb(1.0, 0.0, 0.0);
    doc.push_annotation(Annotation::Text {
        pos: (40.0, 40.0),
        text: "hello".to_string(),
        color: red,
        font_size: 24.0,
        pill_bg: true,
    });
    doc.selected = Some(0);

    assert!(
        !doc.translate_selected(f64::NAN, 0.0),
        "translate_selected must reject NaN deltas"
    );
    assert!(
        !doc.resize_selected_text((f64::NAN, 40.0), -12.0),
        "resize_selected_text must reject NaN coordinates and negative font sizes"
    );
    assert!(
        !doc.update_text_full(0, (40.0, 40.0), "hi".to_string(), red, f64::NAN, true),
        "update_text_full must reject NaN font_size"
    );

    if let Annotation::Text { pos, font_size, .. } = &doc.annotations[0] {
        assert!(pos.0.is_finite() && pos.1.is_finite(), "pos poisoned: {pos:?}");
        assert!(
            font_size.is_finite() && *font_size > 0.0,
            "font_size corrupted: {font_size}"
        );
    }
}

#[test]
fn annotation_line_reshape_accepts_nan_endpoint() {
    let mut line = Annotation::Line {
        start: (10.0, 10.0),
        end: (60.0, 60.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    };
    let changed = line.reshape(1, (10.0, 10.0), (f64::NAN, f64::NAN));
    assert!(!changed, "reshape must reject NaN endpoints");
    if let Annotation::Line { end, .. } = line {
        assert!(end.0.is_finite() && end.1.is_finite(), "end poisoned: {end:?}");
    }
}

#[test]
fn freeform_mask_crop_corrupted_by_mixed_nan_vertex() {
    let mut buf = RgbaBuffer::new_empty(40, 40);
    buf.data.fill(255);
    let poly = [
        (5.0, 5.0),
        (35.0, 5.0),
        (35.0, 20.0),
        (f64::NAN, f64::NAN),
        (35.0, 35.0),
        (5.0, 35.0),
    ];
    if let Some((cropped, _)) = freeform_mask_crop(&buf, &poly) {
        let cx = cropped.width / 2;
        let cy = (cropped.height * 3) / 4;
        let idx = ((cy * cropped.width + cx) * 4 + 3) as usize;
        assert_eq!(
            cropped.data[idx], 255,
            "interior of square polygon was wiped transparent due to unfiltered NaN vertex"
        );
    }
}

#[test]
fn ffmpeg_args_allow_protocol_injection_and_nonfinite_offsets() {
    let track = AudioTrack {
        path: "a.wav".to_string(),
        start_offset_secs: f64::NAN,
    };
    let mux = ffmpeg_mux_tracks("video.mp4", &[track], "out.mp4", "aac");
    assert!(
        !mux.iter().any(|a| a.contains("NaN") || a.contains("inf")),
        "non-finite -itsoffset emitted to ffmpeg: {mux:?}"
    );

    let trim = ffmpeg_trim_args("clip_14:30:00.mp4", 0.0, 2.0, "out_14:30:00.mp4");
    assert!(
        trim.iter()
            .any(|a| a == "./clip_14:30:00.mp4" || a == "file:clip_14:30:00.mp4"),
        "relative colon filename passed without protocol prefix guard: {trim:?}"
    );

    let formatted = format_mmss_tenths(f64::INFINITY);
    assert_eq!(
        formatted, "00:00.0",
        "non-finite duration formatted as garbage: {formatted}"
    );
}

#[test]
fn viewport_compute_with_nan_zoom_or_pan_produces_nan_transform() {
    let vp = ViewportTransform::compute(800, 600, 800.0, 600.0, 0.0, 1.0, (f64::NAN, 0.0));
    assert!(
        vp.scale.is_finite() && vp.offset_x.is_finite() && vp.offset_y.is_finite(),
        "NaN pan poisoned ViewportTransform: scale={}, offset=({}, {})",
        vp.scale,
        vp.offset_x,
        vp.offset_y
    );
}

#[test]
fn settings_load_does_not_clamp_delay_secs_or_empty_save_dir() {
    struct EnvCleanup {
        prev: Option<std::ffi::OsString>,
        dir: std::path::PathBuf,
    }
    impl Drop for EnvCleanup {
        fn drop(&mut self) {
            unsafe {
                match &self.prev {
                    Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                    None => std::env::remove_var("XDG_CONFIG_HOME"),
                }
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    let tmp = std::env::temp_dir().join(format!("snipv_qa_env_{}", std::process::id()));
    let cfg_dir = tmp.join("snipv");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("settings.json"),
        r#"{"settings_version":2,"delay_secs":4294967295,"save_dir":""}"#,
    )
    .unwrap();

    let prev = std::env::var_os("XDG_CONFIG_HOME");
    let _guard = EnvCleanup {
        prev,
        dir: tmp.clone(),
    };
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &tmp);
    }

    let loaded = SnipSettings::load();
    assert!(
        loaded.delay_secs <= 60,
        "unclamped delay_secs accepted: {}",
        loaded.delay_secs
    );
    assert!(
        !loaded.save_dir.as_os_str().is_empty(),
        "empty save_dir accepted"
    );
}
