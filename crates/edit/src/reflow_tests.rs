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
        }],
        ..Default::default()
    };
    text::rewrite_block(&mut doc, 0, 0, None, &style).unwrap();
    assert_eq!(text::text_blocks(&reopen(&doc), 0).unwrap()[0].editor_text, "One\nTwo\nThree\nfour");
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
        }],
        ..Default::default()
    };
    text::rewrite_block(&mut doc, 0, 0, Some(&block.text), &style).unwrap();
    assert_eq!(text::text_blocks(&reopen(&doc), 0).unwrap()[0].editor_text, block.editor_text);
}
