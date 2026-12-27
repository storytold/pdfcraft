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
        bold: None,
        italic: None,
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
/// in it changes how far down it goes, nor does a colour that splits the row into shorter runs.
#[test]
fn a_run_of_another_size_does_not_change_its_rows_step() {
    let mark = ("/F1 5 Tf 4 Ts (a) Tj /F1 10 Tf 0 Ts (Two) Tj", "One\naTwo");
    let large_word = ("/F1 16 Tf (A) Tj /F1 10 Tf (Two) Tj", "One\nATwo");
    let two_colours = ("/F1 14 Tf (Large) Tj /F1 10 Tf (then) Tj 1 0 0 rg (Two) Tj", "One\nLargethenTwo");
    for (second_row, draft) in [mark, large_word, two_colours] {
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
/// for a paragraph of one row, off its leading (`TL`), or without one 1.2 times the size.
#[test]
fn a_row_wrapped_by_a_new_size_takes_the_scaled_step() {
    let two_rows = ("BT /F1 10 Tf 72 700 Td (One two three four five) Tj 0 -12 Td (six seven) Tj ET", "One two three four five\nsix seven");
    let one_row = ("BT /F1 10 Tf 12 TL 72 700 Td (One two three four five) Tj ET", "One two three four five");
    let large_word = ("BT /F1 16 Tf 72 700 Td (One ) Tj /F1 10 Tf (two three four five) Tj ET", "One two three four five");
    for (source, draft) in [two_rows, one_row, large_word] {
        for as_range in [false, true] {
            let mut doc = page(source);
            let style = text::BlockStyle { width: Some(120.0), ..sized(draft, 20.0, as_range) };
            text::rewrite_block(&mut doc, 0, 0, Some(draft), &style).unwrap();
            // Runs of one row are 0 apart.
            let s: Vec<f64> = steps(&doc).into_iter().filter(|step| step.abs() > 0.5).collect();
            assert!(s.len() > 1 && s.iter().all(|step| (step - 24.0).abs() < 0.5), "{source:?}, as a range {as_range}: {s:?}");
        }
    }
}

/// A row resized first and wrapped by a later width takes the step it takes when both are chosen at once. The
/// leading saved for that is the paragraph's alone: text after it that moves down by `TL` stays where it was.
#[test]
fn a_new_size_is_kept_for_a_later_wrap_and_moves_no_text_after_it() {
    let draft = "One two three four five";
    for next_row in ["T* (Next) Tj", "(Next) '", "0 0 (Next) \""] {
        for before in ["", "(Before) Tj 0 -100 Td "] {
            let source = format!("BT /F1 10 Tf 12 TL 72 700 Td {before}({draft}) Tj /F1 30 Tf T* T* T* T* T* T* T* {next_row} ET");
            let next = |doc: &Document| {
                let lines = text::text_lines(doc, 0).unwrap();
                lines.iter().find(|line| line.text == "Next").map(|line| line.baseline()).unwrap()
            };
            for as_range in [false, true] {
                for (line_spacing, step) in [(None, 24.0), (Some(1.5), 30.0)] {
                    let mut doc = page(&source);
                    let place = next(&doc);
                    let block = usize::from(!before.is_empty());
                    let style = text::BlockStyle { line_spacing, ..sized(draft, 20.0, as_range) };
                    text::rewrite_block(&mut doc, 0, block, Some(draft), &style).unwrap();
                    doc = reopen(&doc);
                    let block = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.text == draft).unwrap();
                    text::rewrite_block(&mut doc, 0, block, None, &text::BlockStyle { width: Some(120.0), ..Default::default() }).unwrap();
                    doc = reopen(&doc);
                    let name = format!("{next_row} after {before:?}, as a range {as_range}, spacing {line_spacing:?}");
                    let rows: Vec<f64> = text::text_lines(&doc, 0).unwrap().iter().filter(|l| l.size == 20.0).map(|l| l.baseline()[1]).collect();
                    assert!(rows.len() > 1 && rows.windows(2).all(|w| (w[0] - w[1] - step).abs() < 0.5), "{name}: {rows:?}");
                    assert_eq!(next(&doc), place, "{name}");
                }
            }
        }
    }
}

/// A one-row paragraph of several colours, resized and then wrapped by a width alone (as the width handle sends it, with
/// the text), takes the step the resize saved: its `TL` scaled, or without one 1.2 times the new size.
#[test]
fn a_width_alone_wraps_a_resized_row_of_several_runs_at_the_saved_step() {
    let draft = "One two three four five";
    for tl in ["12 TL ", ""] {
        let source = format!("BT /F1 10 Tf {tl}72 700 Td (One two ) Tj 1 0 0 rg (three four five) Tj ET");
        let mut doc = page(&source);
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &sized(draft, 20.0, false)).unwrap();
        doc = reopen(&doc);
        let width = text::BlockStyle { width: Some(120.0), ..Default::default() };
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &width).unwrap();
        let s: Vec<f64> = steps(&doc).into_iter().filter(|step| step.abs() > 0.5).collect();
        assert!(s.len() > 1 && s.iter().all(|step| (step - 24.0).abs() < 0.5), "{tl:?}: {s:?}");
    }
}

/// A chosen line spacing is saved with the text, with or without a new size and a `TL` of its own, so a width set later
/// wraps the row at it. Text placed after the paragraph from its own `TL` stays where it was.
#[test]
fn a_later_width_wraps_at_the_chosen_line_spacing() {
    let draft = "One two three four five six seven";
    for (tl, colour, size) in
        [("", "1 0 0 rg ", 20.0), ("12 TL ", "1 0 0 rg ", 20.0), ("", "", 20.0), ("12 TL ", "", 20.0), ("", "1 0 0 rg ", 10.0), ("", "", 10.0)]
    {
        let source = format!("BT /F1 10 Tf {tl}72 700 Td (One two ) Tj {colour}(three four five six seven) Tj 0 -300 Td (after) Tj T* (last) Tj ET");
        let mut doc = page(&source);
        let after = |doc: &Document| {
            let lines = text::text_lines(doc, 0).unwrap();
            lines.iter().filter(|line| ["after", "last", "afterlast"].contains(&line.text.trim())).map(|line| line.rect).collect::<Vec<_>>()
        };
        let before = after(&doc);
        assert!(!before.is_empty());
        let chosen = text::BlockStyle { size: (size != 10.0).then_some(size), line_spacing: Some(1.5), ..Default::default() };
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &chosen).unwrap();
        doc = reopen(&doc);
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &text::BlockStyle { width: Some(size * 6.0), ..Default::default() }).unwrap();
        doc = reopen(&doc);
        assert_eq!(after(&doc), before, "{tl:?} {colour:?} {size}");
        let block = &text::text_blocks(&doc, 0).unwrap()[0];
        let mut rows: Vec<f64> = block.lines.iter().map(|i| text::text_lines(&doc, 0).unwrap()[*i].rect[1]).collect();
        rows.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        assert!(rows.len() > 2 && rows.windows(2).all(|pair| (pair[0] - pair[1] - 1.5 * size).abs() < 0.5), "{tl:?} {colour:?} {size}: {rows:?}");
    }
}

/// An OCR phrase is written in one size, so a chosen line spacing is a multiple of that one, not of its first word's.
#[test]
fn a_line_spacing_of_an_ocr_phrase_is_a_multiple_of_the_size_it_is_drawn_in() {
    let source = "BT 3 Tr /F1 8 Tf 15 TL 72 700 Td (One ) Tj /F1 10 Tf (two ) Tj (three ) Tj (four five six seven) Tj ET";
    let spaced = |width: Option<f64>| text::BlockStyle { line_spacing: Some(1.5), width, ..Default::default() };
    let narrower = text::BlockStyle { width: Some(60.0), ..Default::default() };
    for styles in [vec![spaced(None), narrower], vec![spaced(Some(60.0))]] {
        let mut doc = page(source);
        for style in &styles {
            text::rewrite_block(&mut doc, 0, 0, Some("One two three four five six seven"), style).unwrap();
            doc = reopen(&doc);
        }
        let mut rows: Vec<f64> = text::text_lines(&doc, 0).unwrap().iter().map(|line| line.rect[1]).collect();
        rows.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        assert!(rows.len() > 2 && rows.windows(2).all(|pair| (pair[0] - pair[1] - 15.0).abs() < 0.5), "{} edits: {rows:?}", styles.len());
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

/// A chosen line spacing replaces the row step alone: the 4 pt more that a row already had above it stays 4 pt.
#[test]
fn a_line_spacing_with_a_new_size_keeps_the_gap_between_paragraphs() {
    let mut doc = page("BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj 0 -16 Td (Three) Tj 0 -12 Td (Four) Tj ET");
    let family = Some((Family::Times, false, false));
    let style = text::BlockStyle { size: Some(20.0), line_spacing: Some(1.1), family, ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("One\nTwo\nThree\nFour"), &style).unwrap();
    let s = steps(&doc);
    assert!(close(&s, &[22.0, 26.0, 22.0]), "{s:?}");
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

/// A line spacing saved with a one-row paragraph widens the join limit the reader uses for the row below it (1.5 times the
/// leading), so the paragraph is marked: a row 30 pt below it, apart at the 12 pt leading it had, stays another paragraph
/// after 3 times spacing is saved, and an edit of the first leaves it as it was.
#[test]
fn a_saved_line_spacing_does_not_join_the_row_below() {
    let source = "BT /F1 10 Tf 12 TL 72 700 Td (One) Tj ET BT /F1 10 Tf 12 TL 72 670 Td (Two) Tj ET";
    let mut doc = page(source);
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    let neighbour = blocks[1].clone();
    let style = text::BlockStyle { line_spacing: Some(3.0), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("One"), &style).unwrap();
    let mut doc = reopen(&doc);
    let saved = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(saved.len(), 2, "{saved:?}");
    assert_eq!(saved[1].text, neighbour.text);
    text::replace_block(&mut doc, 0, 0, "One\nTwo rows").unwrap();
    let later = text::text_blocks(&reopen(&doc), 0).unwrap();
    assert_eq!(later.len(), 2, "{later:?}");
    assert_eq!(later[1].text, neighbour.text);
    assert_eq!(later[1].rect, neighbour.rect);
}
