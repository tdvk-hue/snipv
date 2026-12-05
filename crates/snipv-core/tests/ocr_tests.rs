use snipv_core::{RectF, parse_tesseract_tsv};

#[test]
fn parses_tesseract_tsv_reconstructs_text_and_detects_sensitive_items() {
    let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
4\t1\t1\t1\t1\t0\t10\t10\t300\t20\t-1\t
5\t1\t1\t1\t1\t1\t10\t10\t60\t18\t96.0\tKontakt
5\t1\t1\t1\t1\t2\t78\t10\t140\t18\t95.0\tola@eksempel.no,
5\t1\t1\t1\t2\t1\t10\t40\t36\t18\t94.0\t+47
5\t1\t1\t1\t2\t2\t52\t40\t30\t18\t93.0\t412
5\t1\t1\t1\t2\t3\t88\t40\t22\t18\t95.0\t34
5\t1\t1\t1\t2\t4\t116\t40\t30\t18\t92.0\t567
5\t1\t1\t2\t1\t1\t10\t80\t50\t18\t90.0\tHei
5\t1\t1\t2\t1\t2\t66\t80\t40\t18\t8.0\tNOISE
";

    let doc = parse_tesseract_tsv(tsv);
    // Low-confidence 'NOISE' filtered out
    assert_eq!(doc.words.len(), 7);
    assert_eq!(
        doc.all_text(),
        "Kontakt ola@eksempel.no,\n+47 412 34 567\n\nHei"
    );

    // Drag selection across line 2 only
    let sub = doc.words_in_rect(RectF {
        x: 5.0,
        y: 35.0,
        w: 160.0,
        h: 25.0,
    });
    assert_eq!(doc.text_for_indices(&sub), "+47 412 34 567");

    // Quick redact detects both email and multi-token Norwegian phone number
    let sensitive = doc.detect_sensitive_rects();
    assert_eq!(sensitive.len(), 2);
    assert!(sensitive[0].x <= 78.0 && sensitive[0].right() >= 218.0);
    assert!(sensitive[1].x <= 10.0 && sensitive[1].right() >= 146.0);
}

fn one_line_doc(words: &[&str]) -> snipv_core::OcrDocument {
    let mut tsv = String::from(
        "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
    );
    let mut x = 10;
    for (i, w) in words.iter().enumerate() {
        let width = 9 * w.chars().count() as i32;
        tsv.push_str(&format!("5\t1\t1\t1\t1\t{}\t{x}\t20\t{width}\t18\t95\t{w}\n", i + 1));
        x += width + 8;
    }
    snipv_core::parse_tesseract_tsv(&tsv)
}

#[test]
fn quick_redact_catches_real_phone_numbers_but_not_dates_or_addresses() {
    // Phone numbers as people really write them (Norwegian and international).
    for phone in [
        &["Ring", "22", "33", "44", "55"][..],
        &["Mobil:", "912", "34", "567"],
        &["+47", "912", "34", "567"],
        &["Tlf", "22.33.44.55"],
        &["(+47)", "91234567"],
        &["+1", "415-555-0132"],
        &["0047", "22334455"],
    ] {
        let rects = one_line_doc(phone).detect_sensitive_rects();
        assert_eq!(rects.len(), 1, "phone number not hidden: {phone:?} -> {rects:?}");
    }
    // Things that only look a bit like phone numbers.
    for not_phone in [
        &["Dato", "05.12.2026"][..],
        &["2026-12-05"],
        &["Server", "192.168.1.10"],
        &["Side", "12", "av", "40"],
        &["kr", "1", "250"],
    ] {
        let rects = one_line_doc(not_phone).detect_sensitive_rects();
        assert!(rects.is_empty(), "wrongly hidden: {not_phone:?} -> {rects:?}");
    }
    // A date next to a phone number: only the number is hidden.
    let rects = one_line_doc(&["05.12.2026", "912", "34", "567"]).detect_sensitive_rects();
    assert_eq!(rects.len(), 1);
    assert!(rects[0].x > 90.0, "the date was swallowed into the hidden area: {rects:?}");
}
