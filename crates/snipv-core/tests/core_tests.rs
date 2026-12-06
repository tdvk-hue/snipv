use snipv_core::{
    Annotation, Color, CropHandle, RectF, RectI, RgbaBuffer, SnipDocument, SnipSettings,
    ThemeMode, ViewportTransform, WindowRect, apply_crop_drag, box_blur_region,
    constrain_shift_line, constrain_shift_rect, crop_rgba, format_hex, freeform_mask_crop,
    hit_test_crop_handle, hit_test_window, pixelate_region, sample_pixel,
};

fn make_gradient_buffer(w: u32, h: u32) -> RgbaBuffer {
    let mut buf = RgbaBuffer::new_empty(w, h);
    for y in 0..h {
        for x in 0..w {
            buf.set_pixel(x, y, [(x % 256) as u8, (y % 256) as u8, 128, 255]);
        }
    }
    buf
}

#[test]
fn crop_transforms_active_photo_and_shifts_annotations_with_full_undo() {
    let buf = make_gradient_buffer(200, 160);
    let mut doc = SnipDocument::new(buf);

    // Annotation inside crop (100, 80) -> after crop (50, 40) becomes (50, 40)
    doc.push_annotation(Annotation::Line {
        start: (100.0, 80.0),
        end: (140.0, 90.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });
    // Annotation completely outside crop (5..20, 5..20)
    doc.push_annotation(Annotation::Rectangle {
        rect: RectF {
            x: 5.0,
            y: 5.0,
            w: 15.0,
            h: 15.0,
        },
        color: Color::rgb(0.0, 1.0, 0.0),
        width: 2.0,
        fill: None,
        radius: 0.0,
    });

    assert_eq!(doc.annotations.len(), 2);
    assert!(doc.apply_crop(RectI::new(50, 40, 110, 90)));

    assert_eq!(doc.width(), 110);
    assert_eq!(doc.height(), 90);
    assert_eq!(doc.base.pixel(0, 0), [50, 40, 128, 255]);
    assert_eq!(doc.annotations.len(), 1);
    match &doc.annotations[0] {
        Annotation::Line { start, end, .. } => {
            assert_eq!(*start, (50.0, 40.0));
            assert_eq!(*end, (90.0, 50.0));
        }
        other => panic!("unexpected annotation: {other:?}"),
    }

    // Undo must restore full 200x160 image and both unshifted annotations
    assert!(doc.undo());
    assert_eq!(doc.width(), 200);
    assert_eq!(doc.height(), 160);
    assert_eq!(doc.annotations.len(), 2);
    match &doc.annotations[0] {
        Annotation::Line { start, .. } => assert_eq!(*start, (100.0, 80.0)),
        other => panic!("unexpected annotation: {other:?}"),
    }

    // Redo re-applies crop cleanly
    assert!(doc.redo());
    assert_eq!(doc.width(), 110);
    assert_eq!(doc.height(), 90);
    assert_eq!(doc.annotations.len(), 1);
}

#[test]
fn freeform_mask_crop_masks_outside_pixels_transparent() {
    let buf = make_gradient_buffer(100, 100);
    // Diamond polygon centered at (50, 50)
    let poly = vec![(50.0, 20.0), (80.0, 50.0), (50.0, 80.0), (20.0, 50.0)];
    let (cropped, rect) = freeform_mask_crop(&buf, &poly).expect("diamond crop");
    assert_eq!(rect, RectI::new(20, 20, 60, 60));
    assert_eq!(cropped.width, 60);
    assert_eq!(cropped.height, 60);
    // Corner (0, 0) of bounding box is outside diamond -> transparent
    assert_eq!(cropped.pixel(0, 0)[3], 0);
    // Center (30, 30) -> (50, 50) in source -> opaque
    assert_eq!(cropped.pixel(30, 30)[3], 255);
}

#[test]
fn blur_and_pixelate_modify_only_target_rect() {
    let mut buf = RgbaBuffer::new_empty(40, 40);
    for y in 0..40 {
        for x in 0..40 {
            let v = if (x + y) % 2 == 0 { 240 } else { 20 };
            buf.set_pixel(x, y, [v, v, v, 255]);
        }
    }
    let before_outside = buf.pixel(0, 0);
    box_blur_region(&mut buf, RectI::new(10, 10, 16, 16), 4);
    assert_eq!(buf.pixel(0, 0), before_outside);
    let blurred_mid = buf.pixel(18, 18);
    assert!(blurred_mid[0] > 60 && blurred_mid[0] < 200);

    pixelate_region(&mut buf, RectI::new(28, 28, 8, 8), 8);
    let p0 = buf.pixel(28, 28);
    let p1 = buf.pixel(35, 35);
    assert_eq!(p0, p1);
    assert_eq!(buf.pixel(0, 0), before_outside);
}

#[test]
fn stroke_eraser_and_erase_all_ink_work() {
    let buf = make_gradient_buffer(100, 100);
    let mut doc = SnipDocument::new(buf);
    doc.push_annotation(Annotation::Pen {
        points: vec![(10.0, 10.0), (50.0, 50.0)],
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });
    doc.push_annotation(Annotation::Text {
        pos: (60.0, 60.0),
        text: "Keep me".to_string(),
        color: Color::rgb(1.0, 1.0, 1.0),
        font_size: 16.0,
        pill_bg: true,
    });

    assert!(!doc.erase_at((90.0, 10.0), 6.0));
    assert!(doc.erase_at((30.0, 30.0), 6.0));
    assert_eq!(doc.annotations.len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.annotations.len(), 2);

    assert!(doc.erase_all_ink());
    assert_eq!(doc.annotations.len(), 1);
    assert!(matches!(doc.annotations[0], Annotation::Text { .. }));
}

#[test]
fn crop_handles_and_bounds_clamping() {
    let crop = RectI::new(100, 100, 200, 150);
    assert_eq!(
        hit_test_crop_handle(crop, (101.0, 102.0), 8.0),
        CropHandle::Nw
    );
    assert_eq!(
        hit_test_crop_handle(crop, (300.0, 250.0), 8.0),
        CropHandle::Se
    );
    assert_eq!(
        hit_test_crop_handle(crop, (200.0, 175.0), 8.0),
        CropHandle::Move
    );

    let dragged = apply_crop_drag(crop, CropHandle::Nw, -200, -200, 500, 400);
    assert_eq!(dragged, RectI::new(0, 0, 300, 250));

    let tiny = apply_crop_drag(crop, CropHandle::Se, -500, -500, 500, 400);
    assert_eq!(tiny.w, 16);
    assert_eq!(tiny.h, 16);
}

#[test]
fn window_hit_test_and_shift_constraints_and_viewport() {
    let windows = vec![
        WindowRect {
            x: 100,
            y: 100,
            w: 400,
            h: 300,
            title: "Top".into(),
            app_id: "app.top".into(),
        },
        WindowRect {
            x: 50,
            y: 50,
            w: 800,
            h: 600,
            title: "Back".into(),
            app_id: "app.back".into(),
        },
    ];
    assert_eq!(hit_test_window(&windows, 200.0, 200.0), Some(0));
    assert_eq!(hit_test_window(&windows, 60.0, 60.0), Some(1));
    assert_eq!(hit_test_window(&windows, 10.0, 10.0), None);

    let snapped_line = constrain_shift_line((0.0, 0.0), (100.0, 4.0));
    assert!((snapped_line.1).abs() < 1e-6);

    let snapped_sq = constrain_shift_rect((10.0, 10.0), (60.0, 30.0));
    assert_eq!(snapped_sq, (60.0, 60.0));

    let vp = ViewportTransform::compute(1920, 1080, 960.0, 540.0, 0.0, 1.0, (0.0, 0.0));
    let p = vp.image_to_widget((960.0, 540.0));
    let back = vp.widget_to_image(p);
    assert!((back.0 - 960.0).abs() < 1e-6);
    assert!((back.1 - 540.0).abs() < 1e-6);

    let buf = make_gradient_buffer(10, 10);
    let (r, g, b, _) = sample_pixel(&buf, 9, 8).unwrap();
    assert_eq!(format_hex(r, g, b), "#090880");
    assert_eq!(crop_rgba(&buf, RectI::new(2, 2, 4, 4)).width, 4);

    let mut s = SnipSettings::default();
    s.theme = ThemeMode::Dark;
    let json = serde_json::to_string(&s).unwrap();
    let parsed: SnipSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.theme, ThemeMode::Dark);
    assert!(!parsed.auto_copy_on_edit);
}

#[test]
fn clicking_without_moving_adds_no_undo_step_and_moves_undo_in_one_step() {
    let mut doc = SnipDocument::new(RgbaBuffer::new_empty(40, 40));
    doc.push_annotation(Annotation::Line {
        start: (5.0, 5.0),
        end: (30.0, 5.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });
    assert!(doc.undo());
    assert!(!doc.can_undo());
    assert!(doc.redo());

    // Click only: selects, but Ctrl+Z must still undo the line itself.
    assert!(doc.select_at((10.0, 5.0), 4.0).is_some());
    assert!(doc.begin_move_selected());
    assert!(!doc.translate_selected(0.0, 0.0));
    assert!(doc.undo());
    assert!(doc.annotations.is_empty());
    assert!(doc.redo());

    // A real drag made of many small steps is one single undo step.
    assert!(doc.select_at((10.0, 5.0), 4.0).is_some());
    assert!(doc.begin_move_selected());
    for _ in 0..5 {
        assert!(doc.translate_selected(2.0, 1.0));
    }
    assert!(doc.undo());
    assert_eq!(
        doc.annotations[0],
        Annotation::Line {
            start: (5.0, 5.0),
            end: (30.0, 5.0),
            color: Color::rgb(1.0, 0.0, 0.0),
            width: 4.0,
        }
    );
}

#[test]
fn crop_becomes_working_photo_and_undo_redo_round_trips() {
    let mut doc = SnipDocument::new(RgbaBuffer::new_empty(100, 80));
    let full_rev = doc.base_rev();
    doc.push_annotation(Annotation::Line {
        start: (20.0, 20.0),
        end: (60.0, 20.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });
    // Ink added before the crop shares the screenshot pixels instead of copying them.
    assert!(doc.apply_crop(RectI::new(10, 10, 60, 40)));
    assert_eq!((doc.width(), doc.height()), (60, 40));
    let cropped_rev = doc.base_rev();
    assert_ne!(cropped_rev, full_rev);

    // Keep working on the cropped photo…
    doc.push_annotation(Annotation::Line {
        start: (1.0, 1.0),
        end: (9.0, 9.0),
        color: Color::rgb(0.0, 0.0, 1.0),
        width: 2.0,
    });
    // …then walk all the way back: ink on crop, the crop itself, the first line.
    assert!(doc.undo());
    assert_eq!((doc.width(), doc.height()), (60, 40));
    assert_eq!(doc.base_rev(), cropped_rev);
    assert!(doc.undo());
    assert_eq!((doc.width(), doc.height()), (100, 80));
    assert_eq!(doc.base_rev(), full_rev);
    assert_eq!(doc.annotations.len(), 1);
    assert!(doc.undo());
    assert!(doc.annotations.is_empty());
    assert!(!doc.can_undo());

    // And forward again.
    assert!(doc.redo());
    assert!(doc.redo());
    assert_eq!((doc.width(), doc.height()), (60, 40));
    assert_eq!(doc.base_rev(), cropped_rev);
    assert!(doc.redo());
    assert_eq!(doc.annotations.len(), 2);
    assert!(!doc.can_redo());
}

#[test]
fn reshaping_an_arrow_or_box_is_one_undo_step_and_keeps_the_anchor() {
    let mut doc = SnipDocument::new(RgbaBuffer::new_empty(200, 200));
    doc.push_annotation(Annotation::Arrow {
        start: (10.0, 10.0),
        end: (100.0, 10.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });
    let anchor = doc.annotations[0].handle_anchor(1).unwrap();
    assert_eq!(anchor, (10.0, 10.0));
    assert!(doc.begin_move_selected());
    assert!(doc.reshape_selected(1, anchor, (120.0, 60.0)));
    assert!(doc.reshape_selected(1, anchor, (150.0, 90.0)));
    // Dropping the tip onto the tail is refused instead of making a broken arrow.
    assert!(!doc.reshape_selected(1, anchor, (10.5, 10.5)));
    match &doc.annotations[0] {
        Annotation::Arrow { start, end, .. } => {
            assert_eq!(*start, (10.0, 10.0));
            assert_eq!(*end, (150.0, 90.0));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(doc.undo());
    match &doc.annotations[0] {
        Annotation::Arrow { end, .. } => assert_eq!(*end, (100.0, 10.0)),
        other => panic!("unexpected {other:?}"),
    }

    // Box: drag the bottom-right corner past the top-left one; it flips cleanly.
    doc.push_annotation(Annotation::Rectangle {
        rect: RectF { x: 50.0, y: 50.0, w: 40.0, h: 30.0 },
        color: Color::rgb(0.0, 0.0, 1.0),
        width: 3.0,
        fill: None,
        radius: 4.0,
    });
    let anchor = doc.annotations[1].handle_anchor(2).unwrap();
    assert_eq!(anchor, (50.0, 50.0));
    assert!(doc.begin_move_selected());
    assert!(doc.reshape_selected(2, anchor, (20.0, 30.0)));
    match &doc.annotations[1] {
        Annotation::Rectangle { rect, .. } => {
            assert_eq!(*rect, RectF { x: 20.0, y: 30.0, w: 30.0, h: 20.0 });
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn short_arrows_and_tiny_crops_never_panic() {
    use snipv_core::{arrow_head_len, clamp_safe};
    // Regression: a 1–25 px arrow used to abort the app (`clamp` with min > max).
    for len in [0.0, 0.5, 1.5, 5.0, 23.0, 25.4, 26.0, 400.0] {
        for width in [1.0, 4.0, 20.0] {
            let head = arrow_head_len(width, len);
            assert!(head >= 0.0 && head <= (len * 0.55).max(0.0) + 1e-9, "{width} {len} {head}");
        }
    }
    assert_eq!(arrow_head_len(4.0, 400.0), 15.2);
    assert_eq!(clamp_safe(5, 10, 3), 10);
    assert_eq!(clamp_safe(5.0, 0.0, 3.0), 3.0);

    // Crop frame on a picture smaller than the minimum crop size, and on a frame that is
    // already narrower than the minimum, dragged hard in every direction.
    for (img_w, img_h, start) in [
        (6u32, 6u32, RectI::new(0, 0, 6, 6)),
        (40, 40, RectI::new(10, 10, 4, 4)),
        (1, 1, RectI::new(0, 0, 1, 1)),
    ] {
        for h in [
            CropHandle::Nw, CropHandle::N, CropHandle::Ne, CropHandle::E, CropHandle::Se,
            CropHandle::S, CropHandle::Sw, CropHandle::W, CropHandle::Move,
        ] {
            for (dx, dy) in [(-500, -500), (500, 500), (-3, 7), (0, 0)] {
                let r = apply_crop_drag(start, h, dx, dy, img_w, img_h);
                assert!(r.w >= 0 && r.h >= 0);
            }
        }
    }
}

#[test]
fn window_hugs_image_aspect_ratio_without_wasted_space() {
    use snipv_core::fit_window_for_image;
    let (pad, chrome_h) = (58, 96);

    // Wide short banner (1400x180 at 125% scaling on 4K logical 3072x1728): stays short instead of 600px+
    let (bw, bh) = fit_window_for_image(1400, 180, 1.25, 3072, 1728, 780, 300, pad, chrome_h);
    assert!(bh <= 340, "expected compact height for wide banner, got {bh}");
    assert!(bw >= 1100 && bw <= 1220, "unexpected width for banner: {bw}");

    // Tall / large 4:3 screenshot (3200x2400 at 125% -> logical 2560x1920): shrinks BOTH width & height
    let (lw, lh) = fit_window_for_image(3200, 2400, 1.25, 3072, 1728, 780, 300, pad, chrome_h);
    assert!(lw < 2100, "4:3 image should shrink width to avoid empty sidebars, got {lw}x{lh}");

    // Cropping from large (1400x900) down to smaller (900x320) shrinks window cleanly
    let (full_w, full_h) = fit_window_for_image(1400, 900, 1.0, 1920, 1080, 780, 300, pad, chrome_h);
    let (crop_w, crop_h) = fit_window_for_image(900, 320, 1.0, 1920, 1080, 780, 300, pad, chrome_h);
    assert!(crop_w < full_w && crop_h < full_h);

    // Tiny image and NaN scale never panic and respect toolbar minimums
    let (tw, th) = fit_window_for_image(0, 0, f64::NAN, 1920, 1080, 780, 300, pad, chrome_h);
    assert!(tw >= 780 && th >= 300);
}

#[test]
fn all_eight_crop_handles_and_move_work_and_clamp() {
    use snipv_core::geometry::MIN_CROP_SIZE;

    let crop = RectI::new(100, 100, 400, 300);
    let tol = 10.0;
    let cases = [
        (CropHandle::Nw, (100.0, 100.0), (20, 30), RectI::new(120, 130, 380, 270)),
        (CropHandle::N, (300.0, 100.0), (15, 25), RectI::new(100, 125, 400, 275)),
        (CropHandle::Ne, (500.0, 100.0), (-30, 20), RectI::new(100, 120, 370, 280)),
        (CropHandle::E, (500.0, 250.0), (-40, 10), RectI::new(100, 100, 360, 300)),
        (CropHandle::Se, (500.0, 400.0), (-20, -30), RectI::new(100, 100, 380, 270)),
        (CropHandle::S, (300.0, 400.0), (10, -50), RectI::new(100, 100, 400, 250)),
        (CropHandle::Sw, (100.0, 400.0), (25, -40), RectI::new(125, 100, 375, 260)),
        (CropHandle::W, (100.0, 250.0), (35, -15), RectI::new(135, 100, 365, 300)),
        (CropHandle::Move, (300.0, 250.0), (-200, 500), RectI::new(0, 300, 400, 300)),
    ];
    for (expected_h, pt, (dx, dy), expected_rect) in cases {
        let h = hit_test_crop_handle(crop, pt, tol);
        assert_eq!(h, expected_h, "hit_test mismatch at {pt:?}");
        let got = apply_crop_drag(crop, h, dx, dy, 800, 600);
        assert_eq!(got, expected_rect, "apply_crop_drag mismatch for {h:?}");
    }

    // Bottom-middle handle pushed all the way past the top must clamp to MIN_CROP_SIZE.
    let min_s = apply_crop_drag(crop, CropHandle::S, 0, -500, 800, 600);
    assert_eq!(min_s, RectI::new(100, 100, 400, MIN_CROP_SIZE));
}

#[test]
fn thick_arrow_bounding_box_and_hit_test_cover_head_wings() {
    use snipv_core::arrow_head_len;

    for width in [22.0, 36.0] {
        let start = (100.0, 200.0);
        let end = (400.0, 200.0);
        let ann = Annotation::Arrow {
            start,
            end,
            color: Color::rgb(1.0, 0.0, 0.0),
            width,
        };
        let bb = ann.bounding_box();
        let head_len = arrow_head_len(width, 300.0);
        let head_half_w = head_len * 0.52;
        let wing_top = (end.0 - head_len, end.1 - head_half_w);
        let wing_bot = (end.0 - head_len, end.1 + head_half_w);

        assert!(
            bb.x <= wing_top.0
                && bb.right() >= wing_top.0
                && bb.y <= wing_top.1
                && bb.bottom() >= wing_bot.1,
            "bounding box {bb:?} must contain wings {wing_top:?} / {wing_bot:?} for width {width}"
        );

        // Wing tip is well off the center shaft line (head_half_w > width * 0.5),
        // yet clicking the arrowhead wing must hit the arrow.
        assert!(
            ann.hit_test((end.0 - head_len * 0.9, end.1 - head_half_w * 0.8), 2.0),
            "hit_test should hit arrowhead top wing for width {width}"
        );
        assert!(
            ann.hit_test((end.0 - head_len * 0.9, end.1 + head_half_w * 0.8), 2.0),
            "hit_test should hit arrowhead bottom wing for width {width}"
        );
    }

    // Zero-length and short arrows must never panic during bounding_box or hit_test.
    for end in [(100.0, 200.0), (102.0, 200.0)] {
        let short = Annotation::Arrow {
            start: (100.0, 200.0),
            end,
            color: Color::rgb(1.0, 0.0, 0.0),
            width: 36.0,
        };
        let bb = short.bounding_box();
        assert!(bb.w.is_finite() && bb.h.is_finite());
        let _ = short.hit_test((101.0, 200.0), 4.0);
    }
}

#[test]
fn lanczos3_downscale_preserves_solid_colors_sharp_edges_and_alpha() {
    use snipv_core::resample_rgba_lanczos3;

    // 0x0 and truncated buffers reject cleanly.
    assert!(resample_rgba_lanczos3(&RgbaBuffer::new_empty(0, 10), 10, 10).is_none());
    assert!(resample_rgba_lanczos3(&RgbaBuffer::new_empty(10, 10), 0, 10).is_none());
    let truncated = RgbaBuffer {
        width: 10,
        height: 10,
        data: vec![0; 12],
    };
    assert!(resample_rgba_lanczos3(&truncated, 5, 5).is_none());

    // Solid color remains exact after arbitrary non-integer downscaling.
    let mut solid = RgbaBuffer::new_empty(200, 120);
    for y in 0..120 {
        for x in 0..200 {
            solid.set_pixel(x, y, [37, 148, 219, 255]);
        }
    }
    let same = resample_rgba_lanczos3(&solid, 200, 120).unwrap();
    assert_eq!(same, solid);

    let down = resample_rgba_lanczos3(&solid, 137, 83).unwrap();
    assert_eq!((down.width, down.height), (137, 83));
    for y in 0..83 {
        for x in 0..137 {
            assert_eq!(down.pixel(x, y), [37, 148, 219, 255]);
        }
    }

    // Sharp black/white vertical edge stays crisp well away from boundary.
    let mut split = RgbaBuffer::new_empty(200, 80);
    for y in 0..80 {
        for x in 0..200 {
            let v = if x < 100 { 0 } else { 255 };
            split.set_pixel(x, y, [v, v, v, 255]);
        }
    }
    let split_down = resample_rgba_lanczos3(&split, 120, 48).unwrap();
    assert!(split_down.pixel(30, 24)[0] < 5);
    assert!(split_down.pixel(90, 24)[0] > 250);

    // Premultiplied alpha: semi-edge between pure red and empty transparent has no dark halo.
    let mut edge = RgbaBuffer::new_empty(100, 40);
    for y in 0..40 {
        for x in 0..50 {
            edge.set_pixel(x, y, [255, 0, 0, 255]);
        }
    }
    let edge_down = resample_rgba_lanczos3(&edge, 60, 24).unwrap();
    for x in 0..60 {
        let p = edge_down.pixel(x, 12);
        if p[3] > 20 {
            assert_eq!(p[1], 0, "unexpected dark/green bleed at x={x}: {p:?}");
            assert_eq!(p[2], 0, "unexpected dark/blue bleed at x={x}: {p:?}");
        }
    }

    // Dark-mode 1px light stroke downscaled 2:1 in linear light preserves stroke luminance
    // (brighter than broken sRGB averaging ~180 vs ~128) and avoids halo ringing on background.
    let mut stroke = RgbaBuffer::new_empty(100, 20);
    for y in 0..20 {
        for x in 0..100 {
            stroke.set_pixel(x, y, [24, 24, 24, 255]);
        }
        stroke.set_pixel(50, y, [245, 245, 245, 255]);
    }
    let stroke_down = resample_rgba_lanczos3(&stroke, 50, 10).unwrap();
    assert_eq!(stroke_down.pixel(10, 5), [24, 24, 24, 255]);
    let stroke_peak = (0..50).map(|x| stroke_down.pixel(x, 5)[0]).max().unwrap();
    assert!(
        stroke_peak >= 140,
        "linear-light stroke peak too dim/muddy: {stroke_peak}"
    );

    // Solid colors across dark/mid/bright sRGB values round-trip cleanly through LUTs.
    for &(r, g, b) in &[(24u8, 24u8, 24u8), (55, 58, 64), (128, 128, 128), (200, 175, 140), (255, 255, 255)] {
        let mut patch = RgbaBuffer::new_empty(40, 20);
        for y in 0..20 {
            for x in 0..40 {
                patch.set_pixel(x, y, [r, g, b, 255]);
            }
        }
        let patch_down = resample_rgba_lanczos3(&patch, 20, 10).unwrap();
        let px = patch_down.pixel(10, 5);
        assert!(
            px[0].abs_diff(r) <= 1 && px[1].abs_diff(g) <= 1 && px[2].abs_diff(b) <= 1 && px[3] == 255,
            "solid LUT round-trip mismatch for ({r},{g},{b}): got {px:?}"
        );
    }
}
