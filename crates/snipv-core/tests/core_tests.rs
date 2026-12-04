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
    assert!(parsed.auto_copy_on_edit);
}
