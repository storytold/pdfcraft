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

/// Three rows justified to 151.2 pt with extra word space (about 7, 1 and 0.4 % of the row), and
/// a short last one.
const JUSTIFIED: &str = "BT /F1 10 Tf 72 700 Td [(The)-200( quick)-200( brown)-200( fox)-200( jumps)-200( over)] TJ 0 -12 Td [(the)-23( lazy)-23( dog)-23( and)-23( runs)-23( away)-23( to)-23( the)] TJ 0 -12 Td [(end)-10( of)-10( the)-10( long)-10( and)-10( windy)-10( road)] TJ 0 -12 Td (by the sea.) Tj ET";

/// [`JUSTIFIED`] with a letter of the first row and then one of the second replaced by another
/// that is as wide, saved and reopened after each edit, as separate editing sessions would.
fn edited_justified() -> Document {
    let mut doc = page(JUSTIFIED);
    for (from, to) in [("jumps over", "jumps ovar"), ("the lazy", "tha lazy")] {
        let blocks = text::text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 1, "before {from} -> {to}");
        let draft = blocks[0].editor_text.replacen(from, to, 1);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
        doc = reopen(&doc);
        assert!(text::text_blocks(&doc, 0).unwrap()[0].editor_text.contains(to), "{from} -> {to}");
    }
    doc
}

/// The page's rows after `style` is chosen for the whole paragraph, with their widths.
fn restyled_rows(mut doc: Document, style: &text::BlockStyle) -> Vec<(String, f64)> {
    let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.clone();
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), style).unwrap();
    let doc = reopen(&doc);
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 1);
    text::text_lines(&doc, 0).unwrap().iter().map(|l| (l.text.replace("ovar", "over").replace("tha ", "the "), l.rect[2] - l.rect[0])).collect()
}

fn same_rows(got: &[(String, f64)], want: &[(String, f64)]) -> bool {
    got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.0 == w.0 && (g.1 - w.1).abs() < 0.5)
}

/// A justified row's extra word space becomes horizontal scale when the row is edited (about 7 %
/// here), and the paragraph is still one. A new colour for all of it then leaves every row as
/// wide as it was.
#[test]
fn an_edited_justified_paragraph_stays_one_paragraph() {
    let source: Vec<_> = text::text_lines(&page(JUSTIFIED), 0).unwrap().iter().map(|l| (l.text.clone(), l.rect[2] - l.rect[0])).collect();
    let blue = text::BlockStyle { color: Some([0.0, 0.0, 1.0]), ..Default::default() };
    let rows = restyled_rows(edited_justified(), &blue);
    assert!(same_rows(&rows, &source), "{source:?} {rows:?}");
}

/// A family or bold for the whole paragraph sets every row in one scale. The first row's 7 %
/// would stretch the others too and wrap one more word than in the unedited paragraph.
#[test]
fn a_new_face_for_an_edited_justified_paragraph_wraps_as_without_the_edit() {
    let family = text::BlockStyle { family: Some((Family::Times, false, false)), ..Default::default() };
    let bold = text::BlockStyle { bold: Some(true), ..Default::default() };
    for style in [family, bold] {
        let unedited = restyled_rows(page(JUSTIFIED), &style);
        let edited = restyled_rows(edited_justified(), &style);
        assert!(same_rows(&edited, &unedited), "{unedited:?} {edited:?}");
    }
}

/// A rewrite gives each row the horizontal scale that keeps its kerned source width, so the rows
/// of an edited paragraph end up with slightly different scales. They are still one paragraph:
/// before, each row read back as its own.
#[test]
fn an_edited_paragraph_with_kerned_rows_stays_one_paragraph() {
    let source = "BT /F1 10 Tf 72 700 Td [(The quick )20(brown fox )15(jumps over)] TJ 0 -12 Td [(the lazy )-10(dog and runs far away)] TJ 0 -12 Td [(to the )30(end of )25(the long road.)] TJ ET";
    for (from, to) in [("quick", "quack"), ("lazy", "hazy"), ("end", "and"), ("quick", "very very quick")] {
        let mut doc = page(source);
        let blocks = text::text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 1);
        let draft = blocks[0].editor_text.replacen(from, to, 1);
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle::default()).unwrap();
        let after = text::text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(after.len(), 1, "{from} -> {to}: {:?}", after.iter().map(|b| &b.text).collect::<Vec<_>>());
        assert!(after[0].editor_text.replace('\n', " ").contains(to), "{from} -> {to}: {:?}", after[0].editor_text);
    }
}

/// The one scale a new family sets a paragraph in is the least of its rows' own. A narrow note
/// inside a row doesn't count: before, its 50 % would have squeezed the whole paragraph. For
/// mirrored text, whose scale is negative, the least is the one nearest to 0.
#[test]
fn a_new_family_takes_the_least_scale_of_the_rows() {
    let style = text::BlockStyle { family: Some((Family::Times, false, false)), ..Default::default() };
    for (source, scale) in [
        ("BT /F1 12 Tf 105 Tz 72 700 Td (The quick brown fox) Tj 0 -14 Td 100 Tz (jumps over the dog) Tj ET", 100.0),
        ("BT /F1 12 Tf 72 700 Td (The quick brown fox ) Tj /F1 10 Tf 50 Tz (note) Tj 0 -14 Td /F1 12 Tf 100 Tz (jumps over the dog) Tj ET", 100.0),
        ("BT /F1 12 Tf -100 Tz 300 700 Td (The quick brown fox) Tj 0 -14 Td -105 Tz (jumps over the dog) Tj ET", -100.0),
    ] {
        let mut doc = page(source);
        let blocks = text::text_blocks(&doc, 0).unwrap();
        assert_eq!(blocks.len(), 1, "{source}");
        text::rewrite_block(&mut doc, 0, 0, Some(&blocks[0].editor_text), &style).unwrap();
        let content = super::tests::page_content(&doc);
        let shown = content.split("Tj").next().unwrap();
        let used: Vec<f64> =
            shown.split_whitespace().collect::<Vec<_>>().windows(2).filter(|w| w[1] == "Tz").map(|w| w[0].parse().unwrap()).collect();
        assert_eq!(used.last(), Some(&scale), "{source}\n{content}");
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
