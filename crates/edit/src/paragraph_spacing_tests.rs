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
        // The neighbour keeps its box, moved down under the grown paragraph (#9923).
        let (was, now) = (neighbour.rect, saved[1].rect);
        assert!((now[0] - was[0]).abs() < 0.01 && (now[2] - was[2]).abs() < 0.01, "{was:?} -> {now:?}");
        assert!(((now[3] - now[1]) - (was[3] - was[1])).abs() < 0.01, "{was:?} -> {now:?}");
        assert!(now[1] < was[1], "the neighbour stayed under the grown paragraph: {was:?} -> {now:?}");
        let (gap_was, gap_now) = (blocks[0].rect[1] - was[3], saved[0].rect[1] - now[3]);
        assert!((gap_now - gap_was).abs() < 0.5, "the gap between them was {gap_was} and is {gap_now}");
    }
}

/// Two body paragraphs, each its own text object, with `extra` points more than a row step
/// (13.5) between them; `word_spacing` justifies the first row of each.
fn two_paragraphs(extra: f64, word_spacing: f64) -> Document {
    let lower = 700.0 - 27.0 - extra;
    page(&format!(
        "BT /F1 10 Tf 13.5 TL 72 700 Td {word_spacing} Tw (First body row spans the column.) Tj T* 0 Tw (Short end.) Tj ET \
         BT /F1 10 Tf 13.5 TL 72 {lower} Td {word_spacing} Tw (Other body row spans the column.) Tj T* 0 Tw (Other end.) Tj ET"
    ))
}

/// Typing more words into the first paragraph: they wrap onto a third row, a row step below.
fn grow_first(doc: &mut Document) {
    text::replace_block(doc, 0, 0, "First body row spans the column. Now a second row spans it. Short end.").unwrap();
}

/// A row's text and box.
type Row = (String, [f64; 4]);

/// The saved page's rows: the first paragraph's boxes, and the second's text and boxes.
fn saved_rows(doc: &Document) -> (Vec<[f64; 4]>, Vec<Row>) {
    let (mut first, mut second) = (Vec::new(), Vec::new());
    for line in text::text_lines(&reopen(doc), 0).unwrap() {
        if line.text.starts_with("Other") {
            second.push((line.text, line.rect));
        } else {
            first.push(line.rect);
        }
    }
    (first, second)
}

fn bottom(rows: &[[f64; 4]]) -> f64 {
    rows.iter().map(|r| r[1]).fold(f64::INFINITY, f64::min)
}

fn top(rows: &[Row]) -> f64 {
    rows.iter().map(|(_, r)| r[3]).fold(f64::NEG_INFINITY, f64::max)
}

/// A paragraph that gains a row moves the paragraph under it down when they are less than a row
/// apart (#9923): the new row would otherwise be drawn over the neighbour's first row.
#[test]
fn growing_a_paragraph_pushes_a_close_neighbour_down() {
    for (extra, word_spacing) in [(0.0, 0.6), (3.0, 0.0), (6.0, 0.0)] {
        let mut doc = two_paragraphs(extra, word_spacing);
        assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 2, "extra spacing {extra}");
        let (was, neighbour) = saved_rows(&doc);
        grow_first(&mut doc);
        let (grown, moved) = saved_rows(&doc);
        assert!(grown.len() > was.len(), "the first paragraph gained a row: extra spacing {extra}");
        let text = |rows: &[Row]| rows.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
        assert_eq!(text(&moved), text(&neighbour));
        assert!(bottom(&grown) > top(&moved), "the grown paragraph reaches its neighbour: extra spacing {extra}");
        let (gap_was, gap_now) = (bottom(&was) - top(&neighbour), bottom(&grown) - top(&moved));
        assert!((gap_now - gap_was).abs() < 0.5, "extra spacing {extra}: the gap was {gap_was} and is {gap_now}");
    }
}

/// Moving a paragraph down without growing it moves only that paragraph, as moving it on the
/// page does: the move is asked for, it is not a row the edit added.
#[test]
fn moving_a_paragraph_down_leaves_the_neighbour() {
    let mut doc = two_paragraphs(3.0, 0.0);
    let (_, neighbour) = saved_rows(&doc);
    // Far enough that its box now reaches the neighbour's.
    let down = text::BlockStyle { offset: Some([0.0, -10.0]), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, None, &down).unwrap();
    let (_, kept) = saved_rows(&doc);
    assert_eq!(kept, neighbour);
}

/// A paragraph moved down that also gains a row pushes its neighbour by the growth only: the gap
/// between them shrinks by the move and no more.
#[test]
fn a_moved_paragraph_that_grows_pushes_by_its_growth() {
    let mut doc = two_paragraphs(3.0, 0.0);
    let (was, neighbour) = saved_rows(&doc);
    let down = text::BlockStyle { offset: Some([0.0, -5.0]), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some("First body row spans the column. Now a second row spans it. Short end."), &down).unwrap();
    let (grown, moved) = saved_rows(&doc);
    assert!(grown.len() > was.len(), "the first paragraph gained a row");
    let (gap_was, gap_now) = (bottom(&was) - top(&neighbour), bottom(&grown) - top(&moved));
    assert!((gap_now - (gap_was - 5.0)).abs() < 0.5, "the gap was {gap_was} and is {gap_now}");
}

/// Paragraphs a row or more apart keep their place: the new row fits in the space between them.
#[test]
fn growing_a_paragraph_into_a_wide_gap_leaves_the_neighbour() {
    for extra in [13.5, 20.0] {
        let mut doc = two_paragraphs(extra, 0.0);
        let (was, neighbour) = saved_rows(&doc);
        grow_first(&mut doc);
        let (grown, kept) = saved_rows(&doc);
        assert!(grown.len() > was.len(), "the first paragraph gained a row: extra spacing {extra}");
        assert_eq!(kept, neighbour, "extra spacing {extra}");
        assert!(bottom(&grown) > top(&kept), "extra spacing {extra}");
    }
}

/// A paragraph moved down can reach the one under it in turn: that one moves too, so no row of
/// the three is drawn over another.
#[test]
fn a_pushed_paragraph_pushes_the_next_one() {
    let mut doc = page(
        "BT /F1 10 Tf 13.5 TL 72 700 Td (First body row spans the column.) Tj T* (Short end.) Tj ET \
         BT /F1 10 Tf 13.5 TL 72 670 Td (Other body row spans the column.) Tj T* (Other end.) Tj ET \
         BT /F1 10 Tf 13.5 TL 72 640 Td (Third body row spans the column.) Tj T* (Third end.) Tj ET",
    );
    assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 3);
    // Each paragraph's top and bottom.
    let extents = |doc: &Document| {
        let mut out = [[f64::NEG_INFINITY, f64::INFINITY]; 3];
        for line in text::text_lines(&reopen(doc), 0).unwrap() {
            let at = usize::from(line.text.starts_with("Other")) + 2 * usize::from(line.text.starts_with("Third"));
            out[at] = [out[at][0].max(line.rect[3]), out[at][1].min(line.rect[1])];
        }
        out
    };
    let was = extents(&doc);
    grow_first(&mut doc);
    let rows: Vec<[f64; 4]> = text::text_lines(&reopen(&doc), 0).unwrap().iter().map(|l| l.rect).collect();
    assert_eq!(rows.len(), 7, "{rows:?}");
    for (i, a) in rows.iter().enumerate() {
        for b in &rows[i + 1..] {
            assert!(a[1] >= b[3] || b[1] >= a[3], "{a:?} and {b:?} overlap");
        }
    }
    // Both moved paragraphs keep the gap above them.
    let now = extents(&doc);
    for i in 1..3 {
        let (gap_was, gap_now) = (was[i - 1][1] - was[i][0], now[i - 1][1] - now[i][0]);
        assert!((gap_now - gap_was).abs() < 0.5, "paragraph {}: the gap was {gap_was} and is {gap_now}", i + 1);
    }
}

/// Moving is all or none: when a paragraph that would be pushed can't move (here text drawn as a
/// clip), the one above it that could stays too, rather than being pushed onto it.
#[test]
fn a_paragraph_that_cannot_move_keeps_the_others_in_place() {
    let mut doc = page(
        "BT /F1 10 Tf 13.5 TL 72 700 Td (First body row spans the column.) Tj T* (Short end.) Tj ET \
         BT /F1 10 Tf 13.5 TL 72 670 Td (Other body row spans the column.) Tj T* (Other end.) Tj ET \
         BT /F1 10 Tf 13.5 TL 4 Tr 72 640 Td (Third body row spans the column.) Tj T* (Third end.) Tj ET",
    );
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert!(blocks.len() == 3 && blocks[2].clips, "{blocks:?}");
    let (_, second) = saved_rows(&doc);
    grow_first(&mut doc);
    let (_, kept) = saved_rows(&doc);
    assert_eq!(kept, second);
}

/// A paragraph that would be pushed past the page's bottom keeps its place, and so does the rest.
#[test]
fn a_paragraph_is_not_pushed_off_the_page() {
    let mut doc = page(
        "BT /F1 10 Tf 13.5 TL 72 50 Td (First body row spans the column.) Tj T* (Short end.) Tj ET \
         BT /F1 10 Tf 13.5 TL 72 20 Td (Other body row spans the column.) Tj T* (Other end.) Tj ET",
    );
    let (_, second) = saved_rows(&doc);
    grow_first(&mut doc);
    let (_, kept) = saved_rows(&doc);
    assert_eq!(kept, second);
}

/// Emptying a paragraph while moving it down leaves the neighbour its moved box now overlaps:
/// the neighbour isn't the edited paragraph grown, and nothing grew to push it.
#[test]
fn emptying_a_moved_paragraph_leaves_the_neighbour() {
    for family in [None, Some((crate::added::Family::Helvetica, false, false))] {
        let mut doc = two_paragraphs(3.0, 0.0);
        let (_, neighbour) = saved_rows(&doc);
        let down = text::BlockStyle { offset: Some([0.0, -20.0]), family, ..Default::default() };
        text::rewrite_block(&mut doc, 0, 0, Some(""), &down).unwrap();
        let (_, kept) = saved_rows(&doc);
        assert_eq!(kept, neighbour, "{family:?}");
    }
}

/// Paragraphs as a word processor that writes each row, or part of one, as its own text object
/// writes them: placed with `Tm`, kerned with `TJ` offsets, rows 11.52 apart, and 6 pt more
/// between the two paragraphs. The first paragraph has three rows, the second two.
fn kerned_rows() -> Document {
    let label = text::text_lines(&page("BT /F1 10 Tf 1 0 0 1 72 700 Tm [([one] )]TJ ET"), 0).unwrap()[0].rect[2];
    let row = |x: f64, y: f64, shown: &str| format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm 0 g [{shown}]TJ ET ");
    let lower = 700.0 - 2.0 * 11.52 - 17.52;
    page(
        &[
            row(72.0, 700.0, "([one] )"),
            row(label, 700.0, "(Lo)3(rem ipsum dolor )-2(sit amet, cons)"),
            row(72.0, 700.0 - 11.52, "(ectetur adi)4(piscing elit, sed do)"),
            row(72.0, 700.0 - 2.0 * 11.52, "(eius)2(mod tempor.)"),
            row(72.0, lower, "([two] )"),
            row(label, lower, "(Lo)3(rem ipsum dolor )-2(sit amet, cons)"),
            row(72.0, lower - 11.52, "(ectetur e)3(nd.)"),
        ]
        .concat(),
    )
}

/// Replaces `[label] Lo` in paragraph `k` with longer text, as find and replace does: the
/// replacement takes the run of the text it replaces.
fn replace_label(doc: &mut Document, k: usize, label: &str) {
    let block = text::text_blocks(doc, 0).unwrap().swap_remove(k);
    let find = format!("[{label}] Lo");
    let start = block.editor_text.find(&find).unwrap();
    let found = start..start + find.len();
    let with = format!("[{label}] Lorem ipsum dolor sit amet sed Lo");
    let (draft, sources) = block.replaced(std::slice::from_ref(&found), &with).unwrap();
    text::rewrite_block(doc, 0, k, Some(&draft), &text::BlockStyle { sources, ..Default::default() }).unwrap();
}

/// Find and replace keeps each row it doesn't change in the run it was drawn with. With kerned
/// rows, the edited paragraph can then read back as more than one paragraph (#9767), and the row
/// it gained still pushes the paragraph under it down (#9923), whether or not that paragraph is
/// replaced in too (the lower one first, as find and replace does).
#[test]
fn replacing_words_in_kerned_rows_pushes_the_neighbour_down() {
    for both in [false, true] {
        let mut doc = kerned_rows();
        assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 2);
        let rows = |doc: &Document| text::text_lines(&reopen(doc), 0).unwrap();
        let first_baseline = |doc: &Document| rows(doc).iter().find(|l| l.text.starts_with("[two]")).map(|l| l.origin_baseline()).unwrap();
        let (was, count) = (first_baseline(&doc), rows(&doc).len());
        if both {
            replace_label(&mut doc, 1, "two");
        }
        replace_label(&mut doc, 0, "one");
        let now: Vec<[f64; 4]> = rows(&doc).iter().map(|l| l.rect).collect();
        assert!(now.len() > count, "the first paragraph gained a row: {now:?}");
        assert!(first_baseline(&doc) < was, "the neighbour moved down: both {both}");
        for (i, a) in now.iter().enumerate() {
            for b in &now[i + 1..] {
                let apart = a[1] >= b[3] - 0.01 || b[1] >= a[3] - 0.01 || a[2] <= b[0] + 0.01 || b[2] <= a[0] + 0.01;
                assert!(apart, "both {both}: {a:?} and {b:?} overlap");
            }
        }
    }
}
