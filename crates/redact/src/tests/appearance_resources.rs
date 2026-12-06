//! Annotation appearances and the Type 3 cleanup: an appearance a kept annotation still shows
//! keeps the glyphs it draws, and one a removed annotation showed keeps nothing in the file.

use super::surviving_references::{full_save_holds, refused_for, saved_first_page_lists_font, type3_abc};
use super::*;

/// (a) Two annotations show glyphs of one Type 3 font that only their appearances' resources
/// list. The one under the mark goes, and with it the glyph program only it showed; the glyph the
/// kept annotation shows stays.
#[test]
fn a_type3_font_only_appearances_list_loses_the_removed_annotations_glyph() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R] >>".to_vec(),
        stream("", b""),
        b"<< /Type /Annot /Subtype /FreeText /Rect [20 20 120 40] /DA (/T3 10 Tf 0 g) /AP << /N 7 0 R >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /DA (/T3 10 Tf 0 g) /AP << /N 8 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 9 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (A) Tj ET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 9 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (B) Tj ET"),
        type3_abc(10),
        stream("", b"% REMOVED_ANNOTATION_GLYPH_A"),
        stream("", b"% KEPT_ANNOTATION_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[10.0, 10.0, 130.0, 50.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().annotations, 1);
    assert!(!full_save_holds(&doc, b"REMOVED_ANNOTATION_GLYPH_A"), "the removed annotation's glyph program survived");
    assert!(full_save_holds(&doc, b"KEPT_ANNOTATION_GLYPH_B"), "the glyph the kept annotation shows was unlinked");
}

/// (c) `/AP /N` names an object that is itself only a reference to the appearance stream, which
/// shows glyph B: the renderer follows the chain, so B stays.
#[test]
fn a_type3_glyph_an_appearance_given_through_a_reference_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [7 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R >> >>".to_vec(),
        type3_abc(10),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /DA (/T3 10 Tf 0 g) /AP << /N 8 0 R >> >>".to_vec(),
        b"9 0 R".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 6 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (B) Tj ET"),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% APPEARANCE_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_B"), "the glyph the appearance shows was unlinked");
}

/// (c) The same chain to an appearance without resources of its own, which selects the page's
/// `/T4`: the rewritten page still lists it.
#[test]
fn a_page_font_an_appearance_given_through_a_reference_selects_stays_on_the_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources 5 0 R /Annots [8 0 R] >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AC) Tj ET"),
        b"<< /Font << /T3 6 0 R /T4 7 0 R >> >>".to_vec(),
        type3_abc(11),
        type3_abc(14),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /DA (/T4 10 Tf 0 g) /AP << /N 9 0 R >> >>".to_vec(),
        b"10 0 R".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20]", b"BT /T4 10 Tf 2 5 Td (B) Tj ET"),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_B"),
        stream("", b"% PAGE_GLYPH_C"),
        stream("", b"% UNUSED_T4_GLYPH_A"),
        stream("", b"% APPEARANCE_GLYPH_B"),
        stream("", b"% UNUSED_T4_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(saved_first_page_lists_font(&doc, b"T4"), "the page no longer lists the font the appearance selects");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_B"), "the glyph the appearance shows was unlinked");
}

/// A page with an annotation whose appearance writes a Type 3 font in its own resources, as
/// PdfCraft writes the Thai it draws in a comment or field, and `resources` for that appearance.
fn with_appearance_font(resources: &[u8], extra: Vec<Vec<u8>>) -> Document {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> >>";
    let with_font = |o: &[u8]| String::from_utf8_lossy(o).replace("FONT", &String::from_utf8_lossy(font));
    let resources = with_font(resources);
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 8 0 R >> >> /Annots [5 0 R] >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (Secret) Tj ET"),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /DA (/F1 10 Tf 0 g) /AP << /N 6 0 R >> >>".to_vec(),
        stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources {resources}"), b"BT /PCTh1 10 Tf 2 5 Td (A) Tj ET"),
        stream("", b"% APPEARANCE_GLYPH_A"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    objs.extend(extra.iter().map(|o| with_font(o).into_bytes()));
    pdf(objs)
}

/// A Type 3 font written in an appearance's own resources, not as an object of its own, belongs to
/// that appearance alone: the redaction goes through, and the glyph the appearance shows stays.
#[test]
fn a_type3_font_written_in_an_appearance_s_own_resources_is_passed_over() {
    let mut doc = with_appearance_font(b"<< /Font << /PCTh1 FONT >> >>", vec![]);
    mark(&mut doc, 0, &[[9.0, 95.0, 40.0, 110.0]], "");
    apply(&mut doc, None).unwrap();
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_A"), "the glyph the appearance shows was unlinked");
}

/// What the Type 3 cleanup refuses a font written in place with.
const DIRECT: &str = "a Type 3 font is written inside a resource dictionary, not as an object of its own";

/// The same font in a resource dictionary given by reference, which other appearances can share:
/// its glyph programs can't be cleaned, and the redaction is refused rather than leave them.
#[test]
fn a_type3_font_written_in_shared_appearance_resources_is_refused() {
    let mut doc = with_appearance_font(b"9 0 R", vec![b"<< /Font << /PCTh1 FONT >> >>".to_vec()]);
    mark(&mut doc, 0, &[[9.0, 95.0, 40.0, 110.0]], "");
    assert!(refused_for(&apply(&mut doc, None), None, DIRECT), "a direct Type 3 font other appearances can reach was not refused");
    let mut doc = with_appearance_font(b"<< /Font 9 0 R >>", vec![b"<< /PCTh1 FONT >>".to_vec()]);
    mark(&mut doc, 0, &[[9.0, 95.0, 40.0, 110.0]], "");
    assert!(refused_for(&apply(&mut doc, None), None, DIRECT), "a direct Type 3 font in a shared /Font dictionary was not refused");
}

/// A glyph a kept appearance shows draws, through its font's `/Resources`, glyph C of a second
/// Type 3 font that the appearances list too but never select. C is in use, so its program stays;
/// the second font's other glyphs, which nothing shows, still go.
#[test]
fn a_type3_glyph_a_surviving_glyph_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << >> /Annots [5 0 R 6 0 R] >>".to_vec(),
        stream("", b""),
        b"<< /Type /Annot /Subtype /FreeText /Rect [20 20 120 40] /DA (/T3 10 Tf 0 g) /AP << /N 7 0 R >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /DA (/T3 10 Tf 0 g) /AP << /N 8 0 R >> >>".to_vec(),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 9 0 R /T4 13 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (A) Tj ET"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /T3 9 0 R /T4 13 0 R >> >>", b"BT /T3 10 Tf 2 5 Td (B) Tj ET"),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 67 /Widths [500 500 500] /Encoding << /Differences [65 /A /B /C] >> /CharProcs << /A 10 0 R /B 11 0 R /C 12 0 R >> /Resources << /Font << /T4 13 0 R >> >> >>".to_vec(),
        stream("", b"% REMOVED_ANNOTATION_GLYPH_A"),
        stream("", b"BT /T4 1000 Tf (C) Tj ET % KEPT_ANNOTATION_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
        type3_abc(14),
        stream("", b"% UNUSED_NESTED_GLYPH_A"),
        stream("", b"% UNUSED_NESTED_GLYPH_B"),
        stream("", b"% NESTED_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[10.0, 10.0, 130.0, 50.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().annotations, 1);
    assert!(full_save_holds(&doc, b"KEPT_ANNOTATION_GLYPH_B"), "the glyph the kept annotation shows was unlinked");
    assert!(full_save_holds(&doc, b"NESTED_GLYPH_C"), "the glyph a surviving glyph shows was unlinked");
    assert!(!full_save_holds(&doc, b"REMOVED_ANNOTATION_GLYPH_A"), "the removed annotation's glyph program survived");
    assert!(!full_save_holds(&doc, b"UNUSED_NESTED_GLYPH_A"), "a glyph nothing shows survived");
    assert!(!full_save_holds(&doc, b"UNUSED_NESTED_GLYPH_B"), "a glyph nothing shows survived");
}

/// A page showing glyph A of `fonts` Type 3 fonts that all list one glyph program (object 5),
/// which shows glyph C of the font `/N` (object 7, which the page lists but never selects) through
/// `resources`: the fonts' `/Resources` entry, empty for none. Object 6 is a resource dictionary
/// naming `/N`.
fn fonts_sharing_a_glyph(fonts: usize, resources: &str) -> Document {
    let names: String = (0..fonts).map(|i| format!("/T{i} {} 0 R ", 11 + i)).collect();
    let shows: String = (0..fonts).map(|i| format!("/T{i} 10 Tf (A) Tj ")).collect();
    let mut objs = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << {names}/N 7 0 R >> >> >>").into_bytes(),
        stream("", format!("BT 10 100 Td {shows}ET").as_bytes()),
        stream("", b"BT /N 1000 Tf (C) Tj ET % SHARED_GLYPH"),
        b"<< /Font << /N 7 0 R >> >>".to_vec(),
        type3_abc(8),
        stream("", b"% UNUSED_NESTED_GLYPH_A"),
        stream("", b"% UNUSED_NESTED_GLYPH_B"),
        stream("", b"% NESTED_GLYPH_C"),
    ];
    objs.extend((0..fonts).map(|_| {
        format!("<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [0] /Encoding << /Differences [65 /A] >> /CharProcs << /A 5 0 R >> {resources}>>")
            .into_bytes()
    }));
    let mut doc = pdf(objs);
    // The glyphs are drawn at x 10 with no width, so a mark away from them leaves them all.
    mark(&mut doc, 0, &[[200.0, 200.0, 250.0, 250.0]], "");
    doc
}

/// How many content streams the Type 3 scan reads to redact `doc`.
fn scans_to_redact(mut doc: Document) -> usize {
    let before = crate::type3::stream_scans();
    apply(&mut doc, None).unwrap();
    crate::type3::stream_scans() - before
}

/// Following the glyphs that surviving glyphs show reads a glyph program that many Type 3 fonts
/// share once for all of them when they have the same resources (none, or one object), not once
/// per font; what it shows through those resources is still kept.
#[test]
fn a_glyph_program_fonts_share_is_followed_once() {
    for resources in ["", "/Resources 6 0 R "] {
        let one = scans_to_redact(fonts_sharing_a_glyph(1, resources));
        assert_eq!(scans_to_redact(fonts_sharing_a_glyph(40, resources)), one, "resources {resources:?}");
    }
    for resources in ["", "/Resources 6 0 R "] {
        let mut doc = fonts_sharing_a_glyph(40, resources);
        apply(&mut doc, None).unwrap();
        assert!(full_save_holds(&doc, b"NESTED_GLYPH_C"), "the glyph the shared program shows was unlinked, resources {resources:?}");
        assert!(!full_save_holds(&doc, b"UNUSED_NESTED_GLYPH_A"), "a glyph nothing shows survived, resources {resources:?}");
    }
}

/// The page's Type 3 font `/T3` (object 5): glyph A (object 6) and glyph B (object 7) draw
/// `a_draws` and `b_draws` with the font `/T4` (object 8, whose programs are objects 9 to 11),
/// which only `/T3`'s `/Resources` list. The page shows A and B, and A goes under the mark.
fn nested_type3(a_draws: &str, b_draws: &str) -> Document {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /T3 5 0 R >> >> >>".to_vec(),
        stream("", b"BT /T3 10 Tf 10 100 Td (AB) Tj ET"),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 66 /Widths [500 500] /Encoding << /Differences [65 /A /B] >> /CharProcs << /A 6 0 R /B 7 0 R >> /Resources << /Font << /T4 8 0 R >> >> >>".to_vec(),
        stream("", format!("{a_draws} % REDACTED_GLYPH_A").as_bytes()),
        stream("", format!("{b_draws} % KEPT_GLYPH_B").as_bytes()),
        type3_abc(9),
        stream("", b"% NESTED_GLYPH_A"),
        stream("", b"% NESTED_GLYPH_B"),
        stream("", b"% NESTED_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    doc
}

/// A Type 3 font that only another Type 3 font's `/Resources` list is cleaned too: the glyph
/// only the redacted glyph showed leaves the file, and the one a kept glyph shows stays.
#[test]
fn a_type3_font_only_a_type3_font_lists_is_cleaned() {
    let mut doc = nested_type3("BT /T4 1000 Tf (A) Tj ET", "BT /T4 1000 Tf (B) Tj ET");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(!full_save_holds(&doc, b"NESTED_GLYPH_A"), "the glyph only the redacted glyph showed survived");
    assert!(!full_save_holds(&doc, b"NESTED_GLYPH_C"), "a glyph nothing shows survived");
    assert!(full_save_holds(&doc, b"KEPT_GLYPH_B"), "the kept glyph was unlinked");
    assert!(full_save_holds(&doc, b"NESTED_GLYPH_B"), "the glyph a kept glyph shows was unlinked");
}

/// When a kept glyph still selects such a font but shows none of its glyphs, the font keeps an
/// empty `/CharProcs`, which a Type 3 font requires, and none of its glyph programs.
#[test]
fn a_type3_font_only_a_type3_font_lists_keeps_an_empty_charprocs() {
    let mut doc = nested_type3("BT /T4 1000 Tf (A) Tj ET", "BT /T4 1000 Tf ET");
    apply(&mut doc, None).unwrap();
    assert!(!full_save_holds(&doc, b"NESTED_GLYPH_A"), "the glyph only the redacted glyph showed survived");
    let font = doc.get(ObjRef::new(8, 0));
    let procs = font.as_dict().and_then(|f| f.get(b"CharProcs")).and_then(Object::as_dict).cloned();
    assert_eq!(procs.map(|p| p.iter().count()), Some(0), "the font lost its /CharProcs");
}

/// A kept appearance writes a Type 3 font in its own resources, whose glyph draws glyph B of the
/// page's Type 3 font `/T4` through that font's `/Resources`. The page's A goes under the mark;
/// B, which the appearance still draws, stays.
#[test]
fn a_type3_glyph_a_font_written_in_an_appearance_shows_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /T4 8 0 R >> >> /Annots [5 0 R] >>".to_vec(),
        stream("", b"BT /T4 10 Tf 10 100 Td (A) Tj ET"),
        b"<< /Type /Annot /Subtype /FreeText /Rect [150 200 250 220] /DA (/T4 10 Tf 0 g) /AP << /N 6 0 R >> >>".to_vec(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /PCTh1 << /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> /Resources << /Font << /T4 8 0 R >> >> >> >> >>",
            b"BT /PCTh1 10 Tf 2 5 Td (A) Tj ET",
        ),
        stream("", b"BT /T4 1000 Tf (B) Tj ET % APPEARANCE_GLYPH_A"),
        type3_abc(9),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% DRAWN_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(full_save_holds(&doc, b"APPEARANCE_GLYPH_A"), "the appearance's own glyph was unlinked");
    assert!(full_save_holds(&doc, b"DRAWN_GLYPH_B"), "the glyph the appearance's font draws was unlinked");
}

/// The page's Type 3 font `/F1` has no `/Resources`, so its glyph A, which the page keeps showing,
/// selects `/F2` through the page's resources (ISO 32000-2 §9.6.4 d) and draws `/F2`'s glyph B.
/// The page's own `/F2` A goes under the mark; B, which the kept glyph still draws, stays.
#[test]
fn a_type3_glyph_a_font_without_resources_shows_through_the_page_is_kept() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".to_vec(),
        stream("", b"BT /F2 10 Tf 10 100 Td (A) Tj /F1 10 Tf 100 0 Td (A) Tj ET"),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> >>".to_vec(),
        type3_abc(8),
        stream("", b"BT /F2 1000 Tf (B) Tj ET % KEPT_GLYPH_A"),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% NESTED_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(!full_save_holds(&doc, b"UNUSED_GLYPH_C"), "a glyph nothing shows survived");
    assert!(full_save_holds(&doc, b"KEPT_GLYPH_A"), "the kept glyph was unlinked");
    assert!(full_save_holds(&doc, b"NESTED_GLYPH_B"), "the glyph the kept glyph shows through the page was unlinked");
    assert!(saved_first_page_lists_font(&doc, b"F2"), "the page no longer lists the font the kept glyph selects");
}

/// The same `/F1`, on a page whose content never selects `/F2` itself: the mark takes the page's
/// glyph of `/F3`, and the rewritten page still lists `/F2`, which the kept glyph selects through
/// it, so B stays and still draws.
#[test]
fn a_page_font_only_a_font_without_resources_selects_stays_on_the_rewritten_page() {
    let mut doc = pdf(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 11 0 R >> >> >>".to_vec(),
        stream("", b"BT /F3 10 Tf 10 100 Td (A) Tj /F1 10 Tf 100 0 Td (A) Tj ET"),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 -200 1000 800] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 7 0 R >> >>".to_vec(),
        type3_abc(8),
        stream("", b"BT /F2 1000 Tf (B) Tj ET % KEPT_GLYPH_A"),
        stream("", b"% UNUSED_GLYPH_A"),
        stream("", b"% NESTED_GLYPH_B"),
        stream("", b"% UNUSED_GLYPH_C"),
        type3_abc(12),
        stream("", b"% REDACTED_GLYPH_A"),
        stream("", b"% UNUSED_F3_GLYPH_B"),
        stream("", b"% UNUSED_F3_GLYPH_C"),
    ]);
    mark(&mut doc, 0, &[[9.0, 95.0, 14.9, 110.0]], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
    assert!(saved_first_page_lists_font(&doc, b"F2"), "the page no longer lists the font the kept glyph selects");
    assert!(full_save_holds(&doc, b"KEPT_GLYPH_A"), "the kept glyph was unlinked");
    assert!(full_save_holds(&doc, b"NESTED_GLYPH_B"), "the glyph the kept glyph shows through the page was unlinked");
    assert!(!full_save_holds(&doc, b"REDACTED_GLYPH_A"), "the redacted glyph program survived");
    assert!(!full_save_holds(&doc, b"UNUSED_GLYPH_A"), "a glyph nothing shows survived");
    assert!(!full_save_holds(&doc, b"UNUSED_GLYPH_C"), "a glyph nothing shows survived");
}
