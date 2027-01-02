//! Regression tests: a styled paragraph reflows when its box width changes.

use super::*;

#[test]
fn resizing_a_mixed_style_paragraph_reflows_its_text_without_hard_row_breaks() {
    let mut doc = mixed_region_page();
    let source = text::text_blocks(&doc, 0).unwrap()[1].clone();
    assert_eq!(source.rows.len(), 3);
    // A caller that passes the paragraph's own text (rows joined with spaces) with a new width gets
    // it reflowed, not the old rows kept as hard breaks.
    let style = BlockStyle { width: Some(600.0), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 1, Some(&source.text), &style).unwrap();
    let reopened = reopen(&doc);
    let after = text::text_blocks(&reopened, 0).unwrap()[1].clone();
    assert_eq!(after.rows.len(), 1, "widening joins the old rows: {:?}", after.editor_text);
    assert_eq!(after.text, source.text);
    let lines = text::text_lines(&reopened, 0).unwrap();
    let bold = lines.iter().find(|l| l.text == "bold").unwrap();
    assert_eq!(bold.base_font, source.base_font, "the styled run keeps its face");
    let italic = lines.iter().find(|l| l.text == "Italic footer").unwrap();
    assert_eq!((italic.base_font.as_str(), italic.size), ("Courier-Oblique", 8.0));
}

/// A width change keeps a typed line break.
#[test]
fn a_width_change_keeps_a_typed_break() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td (One) Tj ET");
    text::replace_block(&mut doc, 0, 0, "One\nTwo\nThree\nfour").unwrap();
    let block = text::text_blocks(&doc, 0).unwrap().into_iter().next().unwrap();
    let width = (block.rect[2] - block.rect[0]) * 6.0;
    // A style range takes the styled path, which reflows the text it is handed.
    let style = text::BlockStyle {
        width: Some(width.max(180.0)),
        ranges: vec![text::RangeStyle {
            range: 0..3,
            family: None,
            resource: None,
            size: Some(12.0),
            color: None,
            underline: None,
            char_spacing: None,
            scale: None,
            rise: None,
            bold: None,
            italic: None,
        }],
        ..Default::default()
    };
    text::rewrite_block(&mut doc, 0, 0, None, &style).unwrap();
    assert_eq!(text::text_blocks(&reopen(&doc), 0).unwrap()[0].editor_text, "One\nTwo\nThree\nfour");
}

/// Replace the fixture's F5 font, which has no `/BaseFont`, with Times-Roman so a test can mix
/// Helvetica 12 pt with a Times 9 pt word in the same paragraph.
fn times_f5(mut doc: Document) -> Document {
    let mut f = Dict::new();
    f.set(b"Type".to_vec(), Object::name("Font"));
    f.set(b"Subtype".to_vec(), Object::name("Type1"));
    f.set(b"BaseFont".to_vec(), Object::name("Times-Roman"));
    f.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    let font = doc.add(Object::Dict(f));
    let page = pdfcraft_model::pages(&doc)[0].clone();
    let mut resources = doc.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let mut fonts = doc.resolve(resources.get(b"Font").unwrap()).as_dict().unwrap().clone();
    fonts.set(b"F5".to_vec(), Object::Ref(font));
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources))).unwrap();
    doc
}

/// A narrowed multi-row 12 pt paragraph whose 9 pt word of another family lands alone on a row,
/// with rows above and below it, stays one paragraph: its rows are wrapped in one `/P` region, so
/// the row-family and size difference does not split it into three paragraphs.
#[test]
fn a_narrowed_mixed_paragraph_keeps_a_small_word_row_in_one_paragraph() {
    let mut doc = times_f5(text_page(
        "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Wonderful paragraph) Tj T* (Wonderful ) Tj /F5 9 Tf (tiny) Tj /F1 12 Tf ( Wonderful paragraph) Tj ET",
    ));
    let source = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(source.len(), 1, "the multi-row mixed paragraph is one block: {source:?}");
    assert_eq!(source[0].rows.len(), 2, "the source paragraph has two rows: {source:?}");
    // At 70 pt the 9 pt Times word cannot share a row with either long Helvetica word beside it.
    let style = BlockStyle { width: Some(70.0), ..Default::default() };
    text::rewrite_block(&mut doc, 0, 0, Some(&source[0].text), &style).unwrap();
    let reopened = reopen(&doc);
    let after = text::text_blocks(&reopened, 0).unwrap();
    assert_eq!(after.len(), 1, "the small word's row stays in the paragraph: {:?}", after.iter().map(|b| b.editor_text.clone()).collect::<Vec<_>>());
    let lines = text::text_lines(&reopened, 0).unwrap();
    let tiny_row = after[0]
        .rows
        .iter()
        .position(|row| row.iter().filter_map(|i| lines.get(*i)).any(|line| line.text.trim() == "tiny"))
        .expect("the tiny word has its own row");
    assert!(tiny_row > 0 && tiny_row + 1 < after[0].rows.len(), "the tiny row has rows above and below: {:?}", after[0].editor_text);
    let tiny = lines.iter().find(|line| line.text.trim() == "tiny").unwrap();
    assert!((tiny.size - 9.0).abs() < 0.01, "the tiny row stays 9 pt: {}", tiny.size);
}

/// A producer's `/P` marked-content region with incompatible row styles and no rewrite break
/// markers must keep its rows as two paragraphs. Only the rewrite markers relax the row-style
/// check; without them two rows in one `/P` scope would join into one paragraph.
#[test]
fn producer_marked_rows_with_incompatible_styles_stay_two_paragraphs() {
    let doc = times_f5(text_page(
        "/P << /MCID 0 >> BDC \
         BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha row) Tj ET \
         BT /F5 12 Tf 14.4 TL 1 0 0 1 72 685.6 Tm (Beta row) Tj ET \
         EMC",
    ));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(
        blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(),
        vec!["Alpha row", "Beta row"],
        "rows in a producer's /P scope with incompatible styles stay separate: {blocks:?}"
    );
}

/// A style-only change handed the paragraph's own joined text (what `text_edit` sends with no
/// `text` or `width`) keeps its rows and typed breaks.
#[test]
fn a_style_only_change_with_the_paragraphs_own_text_keeps_its_rows() {
    let mut doc = text_page("BT /F1 12 Tf 72 700 Td (One) Tj ET");
    // The first rows are short enough to share a row if the text were reflowed into the box,
    // so losing the breaks changes the rows.
    text::replace_block(&mut doc, 0, 0, "Hi\nYo\nThis row is long").unwrap();
    let block = text::text_blocks(&doc, 0).unwrap().into_iter().next().unwrap();
    let style = text::BlockStyle {
        ranges: vec![text::RangeStyle {
            range: 0..2,
            family: None,
            resource: None,
            size: Some(12.0),
            color: None,
            underline: None,
            char_spacing: None,
            scale: None,
            rise: None,
            bold: None,
            italic: None,
        }],
        ..Default::default()
    };
    text::rewrite_block(&mut doc, 0, 0, Some(&block.text), &style).unwrap();
    assert_eq!(text::text_blocks(&reopen(&doc), 0).unwrap()[0].editor_text, block.editor_text);
}

/// An align-only edit of a one-row mixed paragraph keeps its own editor rows when the joined
/// paragraph text differs from them (here a trailing space the joined text trims):
/// the alignment width added for layout must not switch the draft to the joined text.
#[test]
fn an_align_only_edit_of_a_one_row_mixed_paragraph_keeps_its_editor_text() {
    let mut doc = times_f5(text_page(
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm (Hello ) Tj /F5 9 Tf (world ) Tj ET          BT /F1 10 Tf 12 TL 1 0 0 1 72 650 Tm (A body row that sets a lazy column wide enough) Tj T* (More body text here.) Tj ET",
    ));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    let index = blocks.iter().position(|b| b.text == "Hello world").expect("the title is a block");
    let block = blocks[index].clone();
    assert_eq!(block.rows.len(), 1, "one visual row: {block:?}");
    assert_ne!(block.text, block.editor_text, "the joined text differs from the editor text: {block:?}");
    let style = text::BlockStyle { align: Some(added::Align::Right), ..Default::default() };
    text::rewrite_block(&mut doc, 0, index, Some(&block.text), &style).unwrap();
    let after = text::text_blocks(&reopen(&doc), 0).unwrap();
    let edited = after.iter().find(|b| b.text.starts_with("Hello world")).expect("the edited title is listed");
    assert_eq!(edited.editor_text, block.editor_text, "the editor text draft is kept, not the joined text");
}

/// A reflow can isolate a larger run on the first row before a typed break. Smaller rows at a
/// leading of their own under it must not read as a heading over its body: the marked rewrite
/// stays one paragraph, as an unmarked heading over its body would not.
#[test]
fn a_marked_rewrite_with_a_larger_first_row_over_smaller_rows_stays_one_paragraph() {
    let doc = times_f5(text_page(
        "/P BMC BT /F1 16 Tf 1 0 0 1 72 700 Tm (Big row) Tj ET /PCHard BMC EMC \
         BT /F1 10 Tf 12 TL 1 0 0 1 72 680 Tm (Small row one) Tj T* (Small row two) Tj ET EMC",
    ));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "the marked rewrite rows stay one paragraph: {blocks:?}");
    assert_eq!(blocks[0].rows.len(), 3, "all three rows are kept: {blocks:?}");
}

/// A row of a marked rewrite that starts with a smaller run stays in its paragraph even when its
/// vertical gap is smaller than the usual size-based row gap.
#[test]
fn a_marked_rewrite_row_starting_with_a_smaller_run_stays_one_paragraph() {
    let doc = times_f5(text_page(
        "/P BMC BT /F1 12 Tf 1 0 0 1 72 700 Tm (Big row) Tj ET /PCHard BMC EMC \
         BT /F5 9 Tf 1 0 0 1 72 693 Tm (tiny) Tj /F1 12 Tf ( row) Tj ET EMC",
    ));
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1, "the marked rewrite rows stay one paragraph: {blocks:?}");
    assert_eq!(blocks[0].rows.len(), 2, "both rows are kept: {blocks:?}");
}

/// Markers can come from any file, so they alone must not join rows with no real step between
/// them: an edit of one paragraph would delete the other row's text.
#[test]
fn marked_rows_without_a_real_step_stay_separate_and_keep_their_text() {
    let mut failures = Vec::new();
    for marker in ["/PCHard BMC", "/PCSoft << /N 1 >> BDC"] {
        // The last case is drawn on Alpha's baseline by a text rise from 5 pt below it.
        for (beta_y, rise) in [(701, 0), (700, 0), (699, 0), (697, 0), (695, 5)] {
            let content = format!(
                "/P BMC BT /F1 10 Tf 1 0 0 1 72 700 Tm (Alpha row) Tj ET {marker} EMC \
                 BT /F1 10 Tf {rise} Ts 1 0 0 1 72 {beta_y} Tm (Beta words) Tj ET EMC"
            );
            let blocks = text::text_blocks(&text_page(&content), 0).unwrap();
            if blocks.len() != 2 {
                failures.push(format!("{marker} at {beta_y} rise {rise}: {} blocks, not 2", blocks.len()));
            }
            for (edited, kept) in [("Alpha row", "Beta words"), ("Beta words", "Alpha row")] {
                let mut doc = text_page(&content);
                let index = text::text_blocks(&doc, 0).unwrap().iter().position(|b| b.text.contains(edited)).unwrap();
                text::rewrite_block(&mut doc, 0, index, Some("Gamma"), &text::BlockStyle::default()).unwrap();
                let lines = text::text_lines(&reopen(&doc), 0).unwrap();
                let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
                if !texts.iter().any(|t| t.contains("Gamma")) || !texts.iter().any(|t| t.contains(kept)) {
                    failures.push(format!("{marker} at {beta_y} rise {rise}, editing {edited:?}: {texts:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The tightest line spacing the writer sets, half the size, still reads back as one marked
/// paragraph, with one style for the block, a chosen family and a range style.
#[test]
fn rows_rewritten_at_the_tightest_line_spacing_regroup() {
    let source = "/P BMC BT /F1 10 Tf 12 TL 1 0 0 1 72 700 Tm (One) Tj T* (Two) Tj T* (Three) Tj ET EMC";
    let range = text::RangeStyle {
        range: 0..3,
        family: None,
        bold: None,
        italic: None,
        resource: None,
        size: None,
        color: None,
        underline: None,
        char_spacing: None,
        scale: None,
        rise: None,
    };
    let base = text::BlockStyle { line_spacing: Some(0.5), ..Default::default() };
    let family = text::BlockStyle { family: Some((crate::Family::Times, false, false)), ..base.clone() };
    let ranged = text::BlockStyle { ranges: vec![range], ..base.clone() };
    for style in [base, family, ranged] {
        let mut doc = text_page(source);
        text::rewrite_block(&mut doc, 0, 0, Some("Uno\nTwo\nThree"), &style).unwrap();
        let blocks = text::text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(blocks.len(), 1, "{style:?}: {blocks:?}");
        assert_eq!(blocks[0].rows.len(), 3, "{style:?}: {blocks:?}");
    }
}

/// Widening can join the rows whose step made a later typed break's wider step ordinary. The
/// break keeps its source step, so a marked region must still read back as one paragraph;
/// without the markers, or far past any plausible step, the rows stay apart.
#[test]
fn a_typed_break_stays_in_its_paragraph_after_the_rows_above_join() {
    let page = |soft: &str, hard: &str, last: i32| {
        format!(
            "/P BMC BT /F1 12 Tf 18 TL 0 g 72 700 Td (aa aa) Tj {soft} 1 0 0 rg 0 -24 Td (bb bb) Tj \
             {hard} 0 g 0 -30 Td (cc cc) Tj {hard} 1 0 0 rg 0 -{last} Td (dd dd) Tj ET EMC"
        )
    };
    for last in [18, 30] {
        let mut doc = text_page(&page("/PCSoft << /N 1 >> BDC EMC", "/PCHard BMC EMC", last));
        assert_eq!(text::text_blocks(&doc, 0).unwrap().len(), 1, "source, last step {last}");
        text::rewrite_block(&mut doc, 0, 0, None, &text::BlockStyle { width: Some(300.0), ..Default::default() }).unwrap();
        let blocks = text::text_blocks(&reopen(&doc), 0).unwrap();
        assert_eq!(blocks.len(), 1, "last step {last}: {blocks:?}");
        assert_eq!(blocks[0].editor_text, "aa aa bb bb\ncc cc\ndd dd", "last step {last}");
    }
    let joined = |marker: &str, step: i32| {
        let content = format!("/P BMC BT /F1 12 Tf 18 TL 72 700 Td (aa aa bb bb) Tj {marker} 0 -{step} Td (cc cc) Tj ET EMC");
        text::text_blocks(&text_page(&content), 0).unwrap().len()
    };
    assert_eq!(joined("", 30), 2, "unmarked rows keep the ordinary bound");
    assert_eq!(joined("/PCSoft << /N 1 >> BDC EMC", 30), 2, "only a typed break is given more room");
    assert_eq!(joined("/PCHard BMC EMC", 40), 2, "the bound stays finite");
}
