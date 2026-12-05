use snipv_core::{
    Annotation, Color, CropHandle, EditorSession, RectF, RectI, RgbaBuffer, SnipDocument,
    ToolKind, TrimRange, apply_crop_drag, ffmpeg_trim_args, freeform_mask_crop,
    parse_tesseract_tsv, pixelate_region, stage_rect_to_logical,
};

fn blank_doc(w: u32, h: u32) -> SnipDocument {
    SnipDocument::new(RgbaBuffer::new_empty(w, h))
}

#[test]
fn color_from_hex_panics_on_multibyte_unicode_of_6_or_8_bytes() {
    // User-editable settings.json holds *_hex strings. Non-ASCII input whose UTF-8 byte
    // length is 6 or 8 causes `&h[0..2]` to slice mid-codepoint and abort the process.
    assert_eq!(Color::from_hex("#🔥aa"), None);
    assert_eq!(Color::from_hex("#🔥💯"), None);
}

#[test]
fn pixelate_region_panics_on_u32_block_size_overflow() {
    // `pixelate_block_size` is deserialized as `u32` from settings.json, then cast `as i32`.
    let mut buf = RgbaBuffer::new_empty(16, 16);
    pixelate_region(&mut buf, RectI::new(0, 0, 16, 16), 0x8000_0000);
}

#[test]
fn rect_from_points_and_freeform_crop_panic_on_extreme_or_nan_coords() {
    let extreme = RectI::from_points(-2_000_000_000.0, 0.0, 2_000_000_000.0, 10.0);
    assert!(extreme.w > 0);

    let buf = RgbaBuffer::new_empty(32, 32);
    let nan_poly = [(f64::NAN, f64::NAN); 3];
    assert!(freeform_mask_crop(&buf, &nan_poly).is_none());
}

#[test]
fn apply_crop_drag_panics_on_extreme_delta() {
    let crop = apply_crop_drag(
        RectI::new(100, 100, 200, 200),
        CropHandle::E,
        i32::MAX,
        0,
        1000,
        1000,
    );
    assert!(crop.right() <= 1000);
}

#[test]
fn push_annotation_panics_on_u32_max_step_number() {
    let mut doc = blank_doc(100, 100);
    doc.push_annotation(Annotation::StepNumber {
        center: (10.0, 10.0),
        number: u32::MAX,
        color: Color::rgb(1.0, 0.0, 0.0),
        radius: 15.0,
    });
    assert_eq!(doc.next_step, u32::MAX);
}

#[test]
fn set_tool_mid_drag_leaves_ghost_preview_and_blocks_undo() {
    let mut sess = EditorSession::new(blank_doc(400, 300));
    sess.doc.push_annotation(Annotation::Line {
        start: (10.0, 10.0),
        end: (60.0, 10.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });

    sess.set_tool(ToolKind::Rectangle);
    sess.pointer_down((50.0, 50.0), false, 11.0, 8.0, 1);
    sess.pointer_move((120.0, 120.0), false, 8.0);

    // Switching tool before pointer_up (e.g. keyboard shortcut P/V while mouse held)
    sess.set_tool(ToolKind::Select);

    assert!(
        !sess.is_interacting(),
        "stale drag/preview lingered after switching tools"
    );
    let (undid, _, _) = sess.step_history(false);
    assert!(undid, "Ctrl+Z remained permanently blocked by ghost drag");
}

#[test]
fn erase_at_in_drag_without_begin_causes_unrecoverable_data_loss() {
    let mut doc = blank_doc(400, 300);
    doc.push_annotation(Annotation::Line {
        start: (20.0, 50.0),
        end: (200.0, 50.0),
        color: Color::rgb(1.0, 0.0, 0.0),
        width: 4.0,
    });
    assert_eq!(doc.annotations.len(), 1);

    // Triggering erase_at_in_drag without a prior begin_erase_drag (or after restore resets
    // erase_pending = false) must still record an undo snapshot rather than losing the ink.
    assert!(doc.erase_at_in_drag((100.0, 50.0), 8.0));
    assert_eq!(doc.annotations.len(), 0);
    assert!(
        doc.undo(),
        "erased annotation could not be restored with Undo"
    );
    assert_eq!(doc.annotations.len(), 1);
}

#[test]
fn parse_tesseract_tsv_accepts_nan_and_infinity_geometry() {
    let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\tNaN\tNaN\tinf\tNaN\tNaN\tghost";
    let doc = parse_tesseract_tsv(tsv);
    assert!(
        doc.is_empty(),
        "non-finite TSV numbers should be rejected, got: {:?}",
        doc.words
    );
}

#[test]
fn ocr_quick_redact_falsely_blurs_iso_dates_and_merges_rtl_numbers() {
    let tsv_date = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\t20\t20\t70\t18\t95\tMeeting
5\t1\t1\t1\t1\t2\t100\t20\t110\t18\t95\t2026-12-05";
    let doc_date = parse_tesseract_tsv(tsv_date);
    assert!(
        doc_date.detect_sensitive_rects().is_empty(),
        "ISO calendar date was falsely flagged for redaction: {:?}",
        doc_date.detect_sensitive_rects()
    );

    // Reverse X order on same line: x=500 ("2026") followed by x=20 ("1080") gives gap = -520 <= h*1.4
    let tsv_rtl = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\t500\t20\t40\t18\t95\t2026
5\t1\t1\t1\t1\t2\t20\t20\t40\t18\t95\t1080";
    let doc_rtl = parse_tesseract_tsv(tsv_rtl);
    let rects = doc_rtl.detect_sensitive_rects();
    assert!(
        rects.is_empty(),
        "unrelated reversed tokens merged into a huge redaction box: {rects:?}"
    );
}

#[test]
fn trim_range_nan_and_recording_args_validation() {
    let mut tr = TrimRange::full(10.0);
    tr.set_start(f64::NAN);
    assert!(
        tr.start_secs.is_finite(),
        "NaN poisoned TrimRange start_secs: {}",
        tr.start_secs
    );

    let trim = ffmpeg_trim_args("-in.mp4", -2.0, 5.0, "-out.mp4");
    assert!(
        !trim.contains(&"-2.000".to_string()),
        "negative start time forwarded to ffmpeg -ss: {trim:?}"
    );
    assert!(
        trim.last().is_some_and(|o| !o.starts_with('-')),
        "bare leading-dash output filename emitted as ffmpeg flag: {trim:?}"
    );

    let area = stage_rect_to_logical(RectI::new(0, 0, 10, 10), 1.0, 10, 10);
    assert!(
        area.w <= 10 && area.h <= 10,
        "logical recording area ({}x{}) exceeded 10x10 stage",
        area.w,
        area.h
    );
}

#[test]
fn shift_square_near_canvas_edge_breaks_aspect_ratio() {
    let mut sess = EditorSession::new(blank_doc(100, 100));
    sess.set_tool(ToolKind::Rectangle);
    sess.pointer_down((90.0, 50.0), false, 11.0, 8.0, 1);
    sess.pointer_move((95.0, 95.0), true, 8.0);
    assert!(sess.pointer_up().modified);

    match &sess.doc.annotations[0] {
        Annotation::Rectangle {
            rect: RectF { w, h, .. },
            ..
        } => {
            assert!(
                (*w - *h).abs() < 1e-6,
                "Shift-constrained square lost 1:1 ratio near canvas edge: {w}x{h}"
            );
        }
        other => panic!("expected Rectangle, got {other:?}"),
    }
}
