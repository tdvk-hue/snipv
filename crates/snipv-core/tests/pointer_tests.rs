use snipv_core::{
    Annotation, Color, CropHandle, EditorSession, RectI, RgbaBuffer, SnipDocument, ToolKind,
    hit_test_crop_handle,
};

fn blank_doc(w: u32, h: u32) -> SnipDocument {
    let mut buf = RgbaBuffer::new_empty(w, h);
    for y in 0..h {
        for x in 0..w {
            buf.set_pixel(x, y, [30, 60, 120, 255]);
        }
    }
    SnipDocument::new(buf)
}

#[test]
fn freehand_pen_and_shift_ruler_never_wipes_freehand_mid_stroke() {
    let mut sess = EditorSession::new(blank_doc(400, 300));
    sess.set_tool(ToolKind::Pen);

    // Freehand stroke started WITHOUT Shift
    sess.pointer_down((20.0, 20.0), false, 11.0, 8.0, 1);
    sess.pointer_move((40.0, 50.0), false, 8.0);
    sess.pointer_move((65.0, 30.0), false, 8.0);
    // Pressing Shift mid-freehand must NOT erase the curved points already drawn
    sess.pointer_move((90.0, 60.0), true, 8.0);
    let up = sess.pointer_up();
    assert!(up.modified);
    assert_eq!(sess.doc.annotations.len(), 1);
    match &sess.doc.annotations[0] {
        Annotation::Pen { points, .. } => assert_eq!(points.len(), 4),
        other => panic!("expected Pen, got {other:?}"),
    }

    // Straight Shift stroke started WITH Shift held at pointer_down
    sess.pointer_down((50.0, 100.0), true, 11.0, 8.0, 1);
    sess.pointer_move((150.0, 104.0), true, 8.0);
    sess.pointer_up();
    assert_eq!(sess.doc.annotations.len(), 2);
    match &sess.doc.annotations[1] {
        Annotation::Pen { points, .. } => {
            assert_eq!(points.len(), 2);
            assert!((points[1].1 - 100.0).abs() < 1e-6);
        }
        other => panic!("expected straight Pen, got {other:?}"),
    }
}

#[test]
fn arrow_draw_reshape_handle_and_single_undo_step() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    sess.set_tool(ToolKind::Arrow);

    // Draw arrow from (40, 40) to (180, 100)
    sess.pointer_down((40.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((180.0, 100.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 1);

    // Clicking on the end handle (180, 100) in Arrow tool reshapes instead of drawing a new arrow
    sess.pointer_down((181.0, 99.0), false, 11.0, 8.0, 1);
    sess.pointer_move((240.0, 120.0), false, 8.0);
    sess.pointer_move((280.0, 140.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 1);
    match &sess.doc.annotations[0] {
        Annotation::Arrow { start, end, .. } => {
            assert_eq!(*start, (40.0, 40.0));
            assert_eq!(*end, (280.0, 140.0));
        }
        other => panic!("unexpected: {other:?}"),
    }

    // One single Ctrl+Z reverts the entire reshape back to (180, 100)
    assert!(sess.step_history(false).0);
    match &sess.doc.annotations[0] {
        Annotation::Arrow { end, .. } => assert_eq!(*end, (180.0, 100.0)),
        other => panic!("unexpected: {other:?}"),
    }
    // Redo puts it back to (280, 140)
    assert!(sess.step_history(true).0);
    match &sess.doc.annotations[0] {
        Annotation::Arrow { end, .. } => assert_eq!(*end, (280.0, 140.0)),
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn multi_stroke_eraser_drag_is_one_single_undo_step() {
    let mut sess = EditorSession::new(blank_doc(400, 300));
    sess.set_tool(ToolKind::Pen);
    for y in [40.0, 80.0, 120.0] {
        sess.pointer_down((20.0, y), false, 11.0, 8.0, 1);
        sess.pointer_move((200.0, y), false, 8.0);
        sess.pointer_up();
    }
    assert_eq!(sess.doc.annotations.len(), 3);

    // One continuous eraser drag down across all 3 strokes
    sess.set_tool(ToolKind::Eraser);
    sess.pointer_down((100.0, 30.0), false, 11.0, 10.0, 1);
    sess.pointer_move((100.0, 40.0), false, 10.0);
    sess.pointer_move((100.0, 80.0), false, 10.0);
    sess.pointer_move((100.0, 120.0), false, 10.0);
    sess.pointer_up();
    assert_eq!(sess.doc.annotations.len(), 0);

    // ONE Ctrl+Z must restore ALL 3 strokes!
    assert!(sess.step_history(false).0);
    assert_eq!(sess.doc.annotations.len(), 3);
}

#[test]
fn undo_ignored_mid_drag_and_delete_ignores_hidden_selection() {
    let mut sess = EditorSession::new(blank_doc(400, 300));
    sess.set_tool(ToolKind::Pen);
    sess.pointer_down((20.0, 20.0), false, 11.0, 8.0, 1);
    sess.pointer_move((100.0, 40.0), false, 8.0);
    // Mid-stroke Ctrl+Z must do nothing
    assert_eq!(sess.step_history(false), (false, false, false));
    sess.pointer_up();
    assert_eq!(sess.doc.annotations.len(), 1);

    // Switching from Pen to Arrow hides selection on Pen (Pen has no handles) -> Delete must NOT remove it!
    sess.set_tool(ToolKind::Arrow);
    assert!(!sess.has_visible_selection());
    assert!(!sess.delete_visible_selection());
    assert_eq!(sess.doc.annotations.len(), 1);

    // Selecting it in Select mode makes selection visible -> Delete removes it
    sess.set_tool(ToolKind::Select);
    sess.pointer_down((60.0, 30.0), false, 11.0, 12.0, 1);
    sess.pointer_up();
    assert!(sess.has_visible_selection());
    assert!(sess.delete_visible_selection());
    assert_eq!(sess.doc.annotations.len(), 0);
}

#[test]
fn crop_edge_grab_and_undo_vs_redo_behavior() {
    let mut sess = EditorSession::new(blank_doc(400, 300));
    sess.set_tool(ToolKind::Line);
    sess.pointer_down((50.0, 50.0), false, 11.0, 8.0, 1);
    sess.pointer_move((150.0, 150.0), false, 8.0);
    sess.pointer_up();

    // Enter Crop mode
    sess.set_tool(ToolKind::Crop);
    let full = sess.crop_rect.unwrap();
    // Can grab along the top border edge away from center (e.g. x=80, y=0)
    assert_eq!(
        hit_test_crop_handle(full, (80.0, 1.0), 10.0),
        CropHandle::N
    );

    // Drag top edge down by 40 px
    sess.pointer_down((80.0, 1.0), false, 12.0, 8.0, 1);
    let mv = sess.pointer_move((80.0, 41.0), false, 8.0);
    assert_eq!(mv.crop_changed, Some(RectI::new(0, 40, 400, 260)));
    sess.pointer_up();

    // Ctrl+Y (redo) while crop frame is adjusted must NOT reset the crop frame
    assert_eq!(sess.step_history(true), (false, false, false));
    assert!(sess.crop_is_adjusted());

    // First Ctrl+Z resets the adjusted crop frame without leaving Crop mode
    assert_eq!(sess.step_history(false), (true, false, true));
    assert!(!sess.crop_is_adjusted());
    assert_eq!(sess.tool, ToolKind::Crop);

    // Re-adjust and apply crop
    sess.pointer_down((80.0, 1.0), false, 12.0, 8.0, 1);
    sess.pointer_move((80.0, 41.0), false, 8.0);
    sess.pointer_up();
    assert!(sess.apply_active_crop());
    assert_eq!(sess.doc.width(), 400);
    assert_eq!(sess.doc.height(), 260);
    match &sess.doc.annotations[0] {
        Annotation::Line { start, .. } => assert_eq!(*start, (50.0, 10.0)),
        other => panic!("unexpected: {other:?}"),
    }

    // Undo crop restores 400x300 and original (50, 50)
    let (changed, base_changed, _) = sess.step_history(false);
    assert!(changed && base_changed);
    assert_eq!(sess.doc.height(), 300);
}

#[test]
fn style_update_and_color_picker_clamp_and_shift_clamp() {
    let mut sess = EditorSession::new(blank_doc(200, 150));
    sess.set_tool(ToolKind::Rectangle);
    sess.pointer_down((20.0, 20.0), false, 11.0, 8.0, 1);
    // Shift-constrained drag way outside image bounds stays clamped inside 200x150
    sess.pointer_move((500.0, 240.0), true, 8.0);
    sess.pointer_up();
    match &sess.doc.annotations[0] {
        Annotation::Rectangle { rect, .. } => {
            assert!(rect.right() <= 200.0 && rect.bottom() <= 150.0);
        }
        other => panic!("unexpected: {other:?}"),
    }

    // Updating selected shape style adds 1 undo step
    assert!(sess.doc.update_selected_style(
        Some(Color::rgb(0.0, 1.0, 0.0)),
        Some(8.0),
        Some(Some(Color::rgb(1.0, 1.0, 0.0))),
    ));
    match &sess.doc.annotations[0] {
        Annotation::Rectangle { color, width, fill, .. } => {
            assert_eq!(*color, Color::rgb(0.0, 1.0, 0.0));
            assert_eq!(*width, 8.0);
            assert_eq!(*fill, Some(Color::rgb(1.0, 1.0, 0.0)));
        }
        other => panic!("unexpected: {other:?}"),
    }

    // ColorPicker at exact bottom-right edge (200.0, 150.0) clamps to (199, 149) and picks color
    sess.set_tool(ToolKind::ColorPicker);
    let pick = sess.pointer_down((200.0, 150.0), false, 11.0, 8.0, 1);
    assert_eq!(pick.picked_color.as_deref(), Some("#1E3C78"));
}

#[test]
fn clicking_an_existing_label_edits_it_instead_of_stacking_a_new_one() {
    let mut sess = EditorSession::new(blank_doc(400, 300));
    sess.doc.push_annotation(Annotation::Text {
        pos: (100.0, 100.0),
        text: "abc".to_string(),
        color: Color::rgb(1.0, 0.0, 0.0),
        font_size: 20.0,
        pill_bg: true,
    });

    // Text tool: one click on the label edits it (regression: it used to open an empty
    // box and put a second label on top).
    sess.set_tool(ToolKind::Text);
    let hit = sess.pointer_down((110.0, 112.0), false, 11.0, 8.0, 1);
    assert_eq!(hit.edit_text_at.as_ref().map(|e| (e.0, e.2.as_str())), Some((0, "abc")));
    assert!(hit.open_text_at.is_none());
    sess.pointer_up();

    // Text tool: a click on empty picture still starts a new label.
    let miss = sess.pointer_down((300.0, 250.0), false, 11.0, 8.0, 1);
    assert!(miss.edit_text_at.is_none());
    assert_eq!(miss.open_text_at, Some((300.0, 250.0)));
    sess.pointer_up();

    // Select tool: a single click only selects (so it can be moved), a double-click edits.
    sess.set_tool(ToolKind::Select);
    let single = sess.pointer_down((110.0, 112.0), false, 11.0, 8.0, 1);
    assert!(single.edit_text_at.is_none());
    sess.pointer_up();
    let double = sess.pointer_down((110.0, 112.0), false, 11.0, 8.0, 2);
    assert!(double.edit_text_at.is_some());
    sess.pointer_up();

    // Saving the edit is one undo step; emptying the box removes the label.
    assert!(sess.doc.update_text(0, "abcd".to_string()));
    assert!(!sess.doc.update_text(0, "abcd".to_string()));
    assert!(sess.doc.undo());
    assert!(matches!(&sess.doc.annotations[0], Annotation::Text { text, .. } if text == "abc"));
    assert!(sess.doc.update_text(0, "  ".to_string()));
    assert!(sess.doc.annotations.is_empty());
}

#[test]
fn clicking_elsewhere_or_clearing_dismisses_blur_and_shape_handles() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    sess.set_tool(ToolKind::Blur);

    // Draw a Blur area -> it is selected and shows 4 resize handles.
    sess.pointer_down((40.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((140.0, 120.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 1);
    assert_eq!(sess.doc.selected, Some(0));
    assert_eq!(sess.visible_handles().len(), 4);

    // Grabbing the bottom-right handle reshapes it and keeps handles visible.
    let down_h = sess.pointer_down((140.0, 120.0), false, 11.0, 8.0, 1);
    assert!(down_h.needs_redraw == false); // Reshaping started cleanly
    sess.pointer_move((180.0, 150.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.selected, Some(0));
    assert_eq!(sess.visible_handles().len(), 4);

    // Clicking somewhere else (without dragging) finishes resizing and hides handles
    // without adding a second blur area.
    let down_away = sess.pointer_down((320.0, 260.0), false, 11.0, 8.0, 1);
    assert!(down_away.needs_redraw);
    let up_away = sess.pointer_up();
    assert!(!up_away.modified);
    assert_eq!(sess.doc.annotations.len(), 1);
    assert_eq!(sess.doc.selected, None);
    assert!(sess.visible_handles().is_empty());

    // Dragging a second Blur area still draws and selects it; clear_selection() (Enter/Esc) hides handles.
    sess.pointer_down((220.0, 180.0), false, 11.0, 8.0, 1);
    sess.pointer_move((300.0, 250.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 2);
    assert_eq!(sess.doc.selected, Some(1));
    assert!(sess.clear_selection());
    assert!(sess.visible_handles().is_empty());
    assert!(!sess.clear_selection());

    // Same for Rectangle: clicking outside finishes resizing without creating a dot/box.
    sess.set_tool(ToolKind::Rectangle);
    sess.pointer_down((50.0, 200.0), false, 11.0, 8.0, 1);
    sess.pointer_move((150.0, 280.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.selected, Some(2));
    sess.pointer_down((380.0, 320.0), false, 11.0, 8.0, 1);
    assert!(!sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 3);
    assert!(sess.visible_handles().is_empty());
}

#[test]
fn text_style_update_and_multiline_bounds() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    let single = Annotation::Text {
        pos: (40.0, 60.0),
        text: "line1".into(),
        color: Color::rgb(0.9, 0.2, 0.2),
        font_size: 24.0,
        pill_bg: false,
    };
    let two_lines = Annotation::Text {
        pos: (40.0, 60.0),
        text: "line1\nline2".into(),
        color: Color::rgb(0.9, 0.2, 0.2),
        font_size: 24.0,
        pill_bg: false,
    };
    let trailing_nl = Annotation::Text {
        pos: (40.0, 60.0),
        text: "line1\n".into(),
        color: Color::rgb(0.9, 0.2, 0.2),
        font_size: 24.0,
        pill_bg: false,
    };

    assert!(two_lines.bounding_box().h > single.bounding_box().h);
    assert!((trailing_nl.bounding_box().h - two_lines.bounding_box().h).abs() < 1e-6);

    sess.doc.push_annotation(two_lines);
    let new_color = Color::rgb(0.1, 0.4, 0.9);
    assert!(sess.doc.update_text_with_style(
        0,
        "line1\nline2".into(),
        new_color,
        36.0,
        true
    ));
    assert!(!sess.doc.update_text_with_style(
        0,
        "line1\nline2".into(),
        new_color,
        36.0,
        true
    ));
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Text { color, font_size, pill_bg, .. }
            if *color == new_color && (*font_size - 36.0).abs() < 1e-6 && *pill_bg
    ));
    assert!(sess.doc.undo());
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Text { font_size, pill_bg, .. }
            if (*font_size - 24.0).abs() < 1e-6 && !*pill_bg
    ));
}

#[test]
fn text_full_update_moves_resizes_and_undoes_in_one_step() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    sess.doc.push_annotation(Annotation::Text {
        pos: (50.0, 80.0),
        text: "hello".into(),
        color: Color::rgb(0.9, 0.2, 0.2),
        font_size: 24.0,
        pill_bg: false,
    });

    let c2 = Color::rgb(0.2, 0.5, 0.9);
    assert!(sess.doc.update_text_full(0, (140.0, 160.0), "hello world".into(), c2, 42.0, true));
    assert!(!sess.doc.update_text_full(0, (140.0, 160.0), "hello world".into(), c2, 42.0, true));
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Text { pos, text, color, font_size, pill_bg }
            if (*pos == (140.0, 160.0)) && text == "hello world" && *color == c2 && (*font_size - 42.0).abs() < 1e-6 && *pill_bg
    ));

    // Resizing via Select corner uses one undo step via begin_move_selected/resize_selected_text.
    assert!(sess.doc.begin_move_selected());
    assert!(sess.doc.resize_selected_text((130.0, 150.0), 54.0));
    assert!(sess.doc.resize_selected_text((120.0, 140.0), 60.0));
    sess.doc.end_move_selected();
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Text { pos, font_size, .. }
            if *pos == (120.0, 140.0) && (*font_size - 60.0).abs() < 1e-6
    ));

    assert!(sess.doc.undo());
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Text { pos, font_size, .. }
            if *pos == (140.0, 160.0) && (*font_size - 42.0).abs() < 1e-6
    ));

    assert!(sess.doc.undo());
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Text { pos, text, font_size, pill_bg, .. }
            if *pos == (50.0, 80.0) && text == "hello" && (*font_size - 24.0).abs() < 1e-6 && !*pill_bg
    ));
}

#[test]
fn straight_highlighter_snaps_near_horizontal_and_allows_freehand_mode() {
    let mut sess = EditorSession::new(blank_doc(600, 400));
    assert!(sess.highlighter_straight);
    sess.set_tool(ToolKind::Highlighter);

    // Slight vertical hand wobble -> snaps cleanly flat along y = 100.
    sess.pointer_down((40.0, 100.0), false, 11.0, 8.0, 1);
    sess.pointer_move((240.0, 112.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert!(matches!(
        &sess.doc.annotations[0],
        Annotation::Highlighter { points, .. }
            if points.len() == 2 && points[0] == (40.0, 100.0) && points[1] == (240.0, 100.0)
    ));

    // Slight horizontal wobble on vertical highlight -> snaps cleanly to x = 300.
    sess.pointer_down((300.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((308.0, 260.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert!(matches!(
        &sess.doc.annotations[1],
        Annotation::Highlighter { points, .. }
            if points.len() == 2 && points[1] == (300.0, 260.0)
    ));

    // Freehand toggle off -> collects curved path when Shift is not held.
    sess.highlighter_straight = false;
    sess.pointer_down((20.0, 300.0), false, 11.0, 8.0, 1);
    sess.pointer_move((60.0, 306.0), false, 8.0);
    sess.pointer_move((100.0, 314.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert!(matches!(
        &sess.doc.annotations[2],
        Annotation::Highlighter { points, .. } if points.len() == 3
    ));
}

#[test]
fn active_redaction_drag_index_tracks_blur_and_pixelate_drags() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    sess.set_tool(ToolKind::Blur);
    sess.pointer_down((40.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((160.0, 120.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.active_redaction_drag_index(), None);

    // Grabbing bottom-right handle puts the blur box into partial-redaction drag mode.
    sess.pointer_down((160.0, 120.0), false, 11.0, 8.0, 1);
    assert_eq!(sess.active_redaction_drag_index(), Some(0));
    sess.pointer_move((200.0, 150.0), false, 8.0);
    assert_eq!(sess.active_redaction_drag_index(), Some(0));
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.active_redaction_drag_index(), None);
}

#[test]
fn arrow_uses_arrow_width_independently_of_pen_width() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    sess.pen_width = 3.0;
    sess.arrow_width = 14.0;
    sess.set_tool(ToolKind::Arrow);

    sess.pointer_down((40.0, 80.0), false, 11.0, 8.0, 1);
    sess.pointer_move((240.0, 80.0), false, 8.0);
    assert!(sess.pointer_up().modified);

    match &sess.doc.annotations[0] {
        Annotation::Arrow { width, .. } => assert_eq!(*width, 14.0),
        other => panic!("expected Arrow, got {other:?}"),
    }

    // Pen still uses pen_width unchanged.
    sess.set_tool(ToolKind::Pen);
    sess.pointer_down((40.0, 140.0), false, 11.0, 8.0, 1);
    sess.pointer_move((180.0, 140.0), false, 8.0);
    assert!(sess.pointer_up().modified);

    match &sess.doc.annotations[1] {
        Annotation::Pen { width, .. } => assert_eq!(*width, 3.0),
        other => panic!("expected Pen, got {other:?}"),
    }
}

#[test]
fn clicking_existing_arrow_in_arrow_mode_selects_moves_and_reshapes_it() {
    let mut sess = EditorSession::new(blank_doc(500, 400));
    sess.set_tool(ToolKind::Arrow);

    // Draw Arrow #1 and Arrow #2 in Arrow mode.
    sess.pointer_down((40.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((180.0, 40.0), false, 8.0);
    assert!(sess.pointer_up().modified);

    sess.pointer_down((40.0, 140.0), false, 11.0, 8.0, 1);
    sess.pointer_move((180.0, 140.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 2);
    assert_eq!(sess.doc.selected, Some(1));

    // Clicking unselected Arrow #1's shaft selects it cleanly without creating a 3rd arrow or undo step.
    let down_sel = sess.pointer_down((110.0, 40.0), false, 11.0, 8.0, 1);
    assert!(down_sel.needs_redraw);
    assert!(!sess.pointer_up().modified);
    assert_eq!(sess.doc.selected, Some(0));
    assert_eq!(sess.visible_handles().len(), 2);
    assert_eq!(sess.doc.annotations.len(), 2);

    // Dragging Arrow #1's shaft moves the whole arrow in one undo step.
    sess.pointer_down((110.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((120.0, 50.0), false, 8.0);
    sess.pointer_move((130.0, 60.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    match &sess.doc.annotations[0] {
        Annotation::Arrow { start, end, .. } => {
            assert_eq!(*start, (60.0, 60.0));
            assert_eq!(*end, (200.0, 60.0));
        }
        other => panic!("expected Arrow #1, got {other:?}"),
    }

    // Grabbing unselected Arrow #2's tip directly in one drag selects & reshapes it.
    let down_tip = sess.pointer_down((180.0, 140.0), false, 11.0, 8.0, 1);
    assert!(down_tip.needs_redraw);
    assert_eq!(sess.doc.selected, Some(1));
    sess.pointer_move((240.0, 160.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 2);
    match &sess.doc.annotations[1] {
        Annotation::Arrow { start, end, .. } => {
            assert_eq!(*start, (40.0, 140.0));
            assert_eq!(*end, (240.0, 160.0));
        }
        other => panic!("expected Arrow #2, got {other:?}"),
    }

    // Tapping empty canvas clears selection and hides handles without creating an arrow.
    sess.pointer_down((350.0, 300.0), false, 11.0, 8.0, 1);
    assert!(!sess.pointer_up().modified);
    assert_eq!(sess.doc.selected, None);
    assert!(sess.visible_handles().is_empty());

    // Dragging on empty canvas still draws a new Arrow #3.
    sess.pointer_down((300.0, 220.0), false, 11.0, 8.0, 1);
    sess.pointer_move((380.0, 280.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 3);

    // Undo chain reverses Arrow #3 draw -> Arrow #2 reshape -> Arrow #1 move cleanly.
    assert!(sess.step_history(false).0);
    assert_eq!(sess.doc.annotations.len(), 2);
    assert!(sess.step_history(false).0);
    match &sess.doc.annotations[1] {
        Annotation::Arrow { end, .. } => assert_eq!(*end, (180.0, 140.0)),
        other => panic!("expected Arrow #2 reverted, got {other:?}"),
    }
    assert!(sess.step_history(false).0);
    match &sess.doc.annotations[0] {
        Annotation::Arrow { start, end, .. } => {
            assert_eq!(*start, (40.0, 40.0));
            assert_eq!(*end, (180.0, 40.0));
        }
        other => panic!("expected Arrow #1 reverted, got {other:?}"),
    }
}

#[test]
fn shape_tool_adjusts_matching_shapes_without_hijacking_other_types() {
    let mut sess = EditorSession::new(blank_doc(500, 400));

    // Blur box (#0) and hollow Rectangle (#1)
    sess.set_tool(ToolKind::Blur);
    sess.pointer_down((40.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((180.0, 140.0), false, 8.0);
    assert!(sess.pointer_up().modified);

    sess.set_tool(ToolKind::Rectangle);
    sess.pointer_down((220.0, 40.0), false, 11.0, 8.0, 1);
    sess.pointer_move((360.0, 160.0), false, 8.0);
    assert!(sess.pointer_up().modified);

    // Drawing in Arrow mode starting inside the Blur box must draw a new Arrow, not move Blur.
    sess.set_tool(ToolKind::Arrow);
    sess.pointer_down((80.0, 80.0), false, 11.0, 8.0, 1);
    sess.pointer_move((320.0, 100.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.doc.annotations.len(), 3);
    assert!(matches!(sess.doc.annotations[2], Annotation::Arrow { .. }));

    // In Rectangle mode, dragging inside the hollow interior draws a box; clicking its border moves it.
    sess.set_tool(ToolKind::Rectangle);
    sess.pointer_down((290.0, 100.0), false, 11.0, 8.0, 1);
    assert!(!sess.pointer_up().modified);
    assert_eq!(sess.doc.selected, None);

    sess.pointer_down((220.0, 100.0), false, 11.0, 8.0, 1);
    assert_eq!(sess.doc.selected, Some(1));
    sess.pointer_move((240.0, 120.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    match &sess.doc.annotations[1] {
        Annotation::Rectangle { rect, .. } => assert_eq!(rect.x, 240.0),
        other => panic!("expected moved Rectangle, got {other:?}"),
    }

    // In Blur mode, grabbing unselected Blur #0 selects it and tracks active_redaction_drag_index.
    sess.set_tool(ToolKind::Blur);
    sess.clear_selection();
    sess.pointer_down((100.0, 90.0), false, 11.0, 8.0, 1);
    assert_eq!(sess.doc.selected, Some(0));
    assert_eq!(sess.active_redaction_drag_index(), Some(0));
    sess.pointer_move((115.0, 105.0), false, 8.0);
    assert!(sess.pointer_up().modified);
    assert_eq!(sess.active_redaction_drag_index(), None);
}
