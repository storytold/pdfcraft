//! Glyphs are placed with the whole text state, wherever it was set.

use super::*;

const SECRET_AT_10_100: [f64; 4] = [5.0, 95.0, 45.0, 110.0];

#[test]
fn a_font_set_by_an_extgstate_places_its_glyphs() {
    let mut doc = one_page(b"BT /GS1 gs 10 100 Td (SECRET) Tj ET", "/ExtGState << /GS1 << /Type /ExtGState /Font [5 0 R 10] >> >>", vec![]);
    // "ET" spans x 30–40.
    assert_eq!(under(&mut doc, 0, &[[30.0, 95.0, 40.0, 110.0]]), 2);
    mark(&mut doc, 0, &[SECRET_AT_10_100], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 6);
    assert!(!content(&doc, 0).contains("SECRET"));
}

#[test]
fn a_form_inherits_the_text_state_of_the_page_that_draws_it() {
    // The form shows text with the font, size and spacing the page set before `Do`.
    let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", b"BT 10 100 Td (SECRET) Tj ET");
    let mut doc = one_page(b"/F1 10 Tf 1 Tc /Fm Do", "/XObject << /Fm 7 0 R >>", vec![form]);
    // Glyphs 5 pt wide, 1 pt apart: the last one spans x 40–45.
    assert_eq!(under(&mut doc, 0, &[[40.0, 95.0, 46.0, 110.0]]), 1);
    mark(&mut doc, 0, &[SECRET_AT_10_100], "");
    let r = apply(&mut doc, None).unwrap();
    assert_eq!((r.glyphs, r.forms_rewritten), (6, 1), "{r:?}");
}

/// A Type 3 font whose matrix moves its glyphs right 5 pt (at 10 pt): the renderer draws the `A`
/// from x 15, but the box from the matrix's scale alone put it at x 10–15, so a mark over the
/// drawn glyph neither removed it nor saw it left behind.
#[test]
fn a_type3_glyph_is_placed_with_its_whole_font_matrix() {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0.5 0] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 8 0 R >> >>";
    let mut doc = one_page(b"BT /T3 10 Tf 10 100 Td (A) Tj ET", "/Font << /T3 7 0 R >>", vec![font.to_vec(), stream("", b"0 0 1000 1000 re f")]);
    let right = [18.0, 95.0, 30.0, 115.0];
    assert_eq!(under(&mut doc, 0, &[right]), 1, "the verifier sees the drawn glyph");
    mark(&mut doc, 0, &[right], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 1);
}

/// The metrics' box already holds a matrix's vertical translation: the glyph here is drawn at
/// y 105–115, so a mark wholly above it does not touch it.
#[test]
fn a_type3_vertical_translation_is_not_applied_twice() {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0.5] /FirstChar 65 /LastChar 65 /Widths [500] /Encoding << /Differences [65 /A] >> /CharProcs << /A 8 0 R >> >>";
    let mut doc = one_page(b"BT /T3 10 Tf 10 100 Td (A) Tj ET", "/Font << /T3 7 0 R >>", vec![font.to_vec(), stream("", b"0 0 1000 1000 re f")]);
    assert_eq!(under(&mut doc, 0, &[[5.0, 116.5, 20.0, 125.0]]), 0);
}

/// A Type 3 font's `/FontBBox` can be a whole em wide while its glyphs are narrow: a mark beside a
/// narrow glyph, past its advance, does not touch it.
#[test]
fn a_type3_font_bbox_does_not_widen_a_narrow_glyph() {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /FirstChar 65 /LastChar 65 /Widths [200] /Encoding << /Differences [65 /A] >> /CharProcs << /A 8 0 R >> >>";
    let mut doc = one_page(b"BT /T3 10 Tf 10 100 Td (A) Tj ET", "/Font << /T3 7 0 R >>", vec![font.to_vec(), stream("", b"0 0 200 1000 re f")]);
    assert_eq!(under(&mut doc, 0, &[[15.0, 95.0, 40.0, 115.0]]), 0);
}

/// `1 50 Ts` raises text by 50, the operand before the operator, as the renderer reads it; the
/// surplus `1` before it is ignored. Reading the first operand put the glyphs 49 pt too low, so a
/// mark over the text the page shows missed it.
#[test]
fn surplus_text_state_operands_do_not_move_the_glyphs() {
    let mut doc = one_page(b"BT /F1 10 Tf 1 50 Ts 10 100 Td (SECRET) Tj ET", "", vec![]);
    assert_eq!(under(&mut doc, 0, &[SECRET_AT_10_100]), 0, "nothing is drawn at y 100");
    let raised = [5.0, 145.0, 45.0, 160.0];
    assert_eq!(under(&mut doc, 0, &[raised]), 6);
    mark(&mut doc, 0, &[raised], "");
    assert_eq!(apply(&mut doc, None).unwrap().glyphs, 6);
    assert!(!content(&doc, 0).contains("SECRET"));
}
