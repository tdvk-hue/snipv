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
