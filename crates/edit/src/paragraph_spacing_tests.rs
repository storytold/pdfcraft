//! The paragraph spacing: no default space between source rows, and a set spacing that
//! replaces the space a paragraph already had instead of adding to it.

use std::sync::Arc;

use pdfcraft_cos::{Document, SaveOptions, write_incremental};

use super::*;

/// One page drawing `content` with Helvetica as /F1.
pub(crate) fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).unwrap()
}

pub(crate) fn reopen(doc: &Document) -> Document {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    Document::open(Arc::new(bytes)).unwrap()
}

/// The steps from each row down to the next, in points.
pub(crate) fn steps(doc: &Document) -> Vec<f64> {
    let b: Vec<f64> = text::text_lines(&reopen(doc), 0).unwrap().iter().map(|l| l.rect[1]).collect();
    b.windows(2).map(|w| w[0] - w[1]).collect()
}

pub(crate) fn close(got: &[f64], want: &[f64]) -> bool {
    got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.5)
}

/// Choosing a family takes the single-style path. Three rows of 10 pt text 12 pt apart (the
/// default 1.2 line step) stay 12 pt apart: no spacing is set, so none is added. Half the size
/// before every row, as before, made the steps 17 and 17.
#[test]
fn choosing_a_family_keeps_row_steps() {
    let mut doc = page("BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj 0 -12 Td (Three) Tj ET");
    let style = text::BlockStyle { family: Some((Family::Times, false, false)), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("One\nTwo\nThree"), &style).unwrap();
    let s = steps(&doc);
    assert!(close(&s, &[12.0, 12.0]), "{s:?}");
}

/// The style that gives all of `draft` the size `size`: on the paragraph, or on a range over all of its text, which is
/// what the editor sends for a paragraph selected whole.
fn sized(draft: &str, size: f64, as_range: bool) -> text::BlockStyle {
    if !as_range {
        return text::BlockStyle { size: Some(size), ..Default::default() };
    }
    let range = text::RangeStyle {
        range: 0..draft.len(),
        family: None,
        resource: None,
        size: Some(size),
        color: None,
        underline: None,
        char_spacing: None,
        scale: None,
        rise: None,
    };
    text::BlockStyle { ranges: vec![range], ..Default::default() }
}

/// A new size with no line spacing chosen scales each row's step with the text, a wider gap between two rows
/// included, however the size is asked for. The same size, or the same edit again, moves nothing.
#[test]
fn a_new_size_scales_the_row_steps() {
    let source = "BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj 0 -16 Td (Three) Tj 0 -12 Td (Four) Tj ET";
    let draft = "One\nTwo\nThree\nFour";
    let before = steps(&page(source));
    for size in [6.0, 10.0, 15.0, 30.0] {
        let want: Vec<f64> = before.iter().map(|step| step * size / 10.0).collect();
        let with_family = text::BlockStyle { family: Some((Family::Times, false, false)), ..sized(draft, size, false) };
        for (name, style) in [("paragraph", sized(draft, size, false)), ("range", sized(draft, size, true)), ("family", with_family)] {
            let mut doc = page(source);
            for time in ["once", "twice"] {
                text::rewrite_block(&mut doc, 0, 0, Some(draft), &style).unwrap();
                doc = reopen(&doc);
                let s = steps(&doc);
                assert!(close(&s, &want), "{size} pt by {name}, {time}: {s:?}, not {want:?}");
            }
        }
    }
}

/// A row's step is scaled by what most of the row is set in: neither a small mark that starts the row nor a large word
/// in it changes how far down it goes.
#[test]
fn a_run_of_another_size_does_not_change_its_rows_step() {
    let mark = ("/F1 5 Tf 4 Ts (a) Tj /F1 10 Tf 0 Ts (Two) Tj", "One\naTwo");
    let large_word = ("/F1 16 Tf (A) Tj /F1 10 Tf (Two) Tj", "One\nATwo");
    for (second_row, draft) in [mark, large_word] {
        let source = format!("BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td {second_row} ET");
        for size in [10.0, 20.0] {
            let mut doc = page(&source);
            assert_eq!(text::text_blocks(&doc, 0).unwrap()[0].editor_text, draft);
            text::rewrite_block(&mut doc, 0, 0, Some(draft), &sized(draft, size, false)).unwrap();
            let lines = text::text_lines(&reopen(&doc), 0).unwrap();
            let baseline = |word: &str| lines.iter().find(|l| l.text.ends_with(word)).map(|l| l.origin_baseline() - l.rise()).unwrap();
            let step = baseline("One") - baseline("Two");
            assert!((step - 1.2 * size).abs() < 0.5, "{draft:?} at {size} pt: {step}");
        }
    }
}

/// A row that wraps at its new size goes as far down as the source's rows do at that size, read off the rows or,
/// for a paragraph of one row, off its leading (`TL`).
#[test]
fn a_row_wrapped_by_a_new_size_takes_the_scaled_step() {
    let two_rows = ("BT /F1 10 Tf 72 700 Td (One two three four five) Tj 0 -12 Td (six seven) Tj ET", "One two three four five\nsix seven");
    let one_row = ("BT /F1 10 Tf 12 TL 72 700 Td (One two three four five) Tj ET", "One two three four five");
    for (source, draft) in [two_rows, one_row] {
        let mut doc = page(source);
        let style = text::BlockStyle { width: Some(120.0), ..sized(draft, 20.0, false) };
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &style).unwrap();
        let s = steps(&doc);
        assert!(s.len() > 1 && s.iter().all(|step| (step - 24.0).abs() < 0.5), "{draft:?}: {s:?}");
    }
}

/// A chosen line spacing is a multiple of the new size, not of the size the text had, also when all of it is selected.
#[test]
fn a_line_spacing_is_a_multiple_of_the_new_size() {
    let draft = "One\nTwo\nThree";
    for as_range in [false, true] {
        let mut doc = page("BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj 0 -12 Td (Three) Tj ET");
        let style = text::BlockStyle { line_spacing: Some(1.1), ..sized(draft, 20.0, as_range) };
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &style).unwrap();
        let s = steps(&doc);
        assert!(close(&s, &[22.0, 22.0]), "as a range {as_range}: {s:?}");
    }
}

/// Rows of 10 pt text at baselines 700, 688, 672 and 660: a 12 pt row step, and a 4 pt gap
/// before the third row (step 16, still one paragraph: a gap of 1.5 rows is the next one). A
/// 10 pt spacing replaces that gap: the third row moves
/// down 6 pt to 666 and the fourth with it to 654, so the steps are 12, 22, 12. Applied again
/// to the result the gap is already 10, so nothing moves. Before, the spacing was added on top
/// of the gap and before every row: 22, 30, 22 the first time, and growing each time after.
/// A 0 pt spacing takes the gap away: 12, 12, 12.
#[test]
fn reapplying_paragraph_spacing_replaces_the_gap() {
    let source = "BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj 0 -16 Td (Three) Tj 0 -12 Td (Four) Tj ET";
    let draft = Some("One\nTwo\nThree\nFour");
    let ten = text::BlockStyle { paragraph_spacing: Some(10.0), ..Default::default() };
    let mut doc = page(source);
    text::rewrite_block(&mut doc, 0, 0, draft, &ten).unwrap();
    let s = steps(&doc);
    assert!(close(&s, &[12.0, 22.0, 12.0]), "first time: {s:?}");
    // The 22 pt step is wider than a row step and a half, so the reopened page reads the third
    // row as the next paragraph: the spacing applied again to the first one changes nothing.
    let mut doc = reopen(&doc);
    let first = text::text_blocks(&doc, 0).unwrap()[0].editor_text.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&first), &ten).unwrap();
    let s = steps(&doc);
    assert!(close(&s, &[12.0, 22.0, 12.0]), "again: {s:?}");
    let mut doc = page(source);
    text::rewrite_block(&mut doc, 0, 0, draft, &text::BlockStyle { paragraph_spacing: Some(0.0), ..Default::default() }).unwrap();
    let s = steps(&doc);
    assert!(close(&s, &[12.0, 12.0, 12.0]), "none: {s:?}");
}

/// A word processor can put each body paragraph in a text object, using extra space
/// between objects or just the short final line of justified text to mark the break.
#[test]
fn separate_body_paragraphs_keep_their_neighbour_when_edited() {
    for (extra, word_spacing) in [(0.0, 0.0), (0.0, 0.6), (3.0, 0.0), (6.0, 0.0)] {
        let lower = 700.0 - 27.0 - extra;
        let mut doc = page(&format!(
            "BT /F1 10 Tf 13.5 TL 72 700 Td {word_spacing} Tw (First body row spans the column.) Tj T* 0 Tw (Short end.) Tj ET \
             BT /F1 10 Tf 13.5 TL 72 {lower} Td {word_spacing} Tw (Other body row spans the column.) Tj T* 0 Tw (Other end.) Tj ET"
        ));
        let blocks = text::text_blocks(&doc, 0).unwrap();
        if extra == 0.0 && word_spacing == 0.0 {
            // A short row without other evidence is common in left-aligned text.
            assert_eq!(blocks.len(), 1);
            continue;
        }
        assert_eq!(blocks.len(), 2, "extra spacing {extra}");
        let neighbour = &blocks[1];
        text::replace_block(&mut doc, 0, 0, "One row\nTwo rows\nThree rows").unwrap();
        let saved = text::text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[1].text, neighbour.text);
        assert_eq!(saved[1].rect, neighbour.rect);
    }
}
