//! Lists in Edit text (`text_regions/lists.rs`): an item's rows wrap under its text, a list this
//! app set stays one paragraph and keeps its hanging indent across saves, and text that only
//! looks like a list in a file written elsewhere is laid out as it was.

use std::sync::Arc;

use pdfcraft_cos::{Document, SaveOptions, write_incremental};

use crate::text::{self, BlockStyle, RangeStyle, TextBlock, TextLine};

/// One page drawing `content`, with Helvetica as `/F1` and, as `/F2`, a subset of Arial that has
/// glyphs for `a` and `b` only: no bullet, digit, full stop or space.
fn page(content: &str) -> Document {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Arial /FirstChar 97 /LastChar 99 /Widths [500 520 0] /Encoding /WinAnsiEncoding >>"
            .into(),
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

fn reopen(doc: &Document) -> Document {
    let bytes = write_incremental(doc, &SaveOptions::default()).unwrap();
    Document::open(Arc::new(bytes)).unwrap()
}

/// The page's paragraphs and lines as a saved and reopened file has them.
fn read(doc: &Document) -> (Vec<TextBlock>, Vec<TextLine>) {
    let doc = reopen(doc);
    (text::text_blocks(&doc, 0).unwrap(), text::text_lines(&doc, 0).unwrap())
}

/// Where each row of `block` starts and ends, left to right.
fn edges(block: &TextBlock, lines: &[TextLine]) -> Vec<[f64; 2]> {
    block
        .rows
        .iter()
        .map(|row| {
            let rects = || row.iter().map(|i| lines[*i].rect);
            [rects().map(|r| r[0]).fold(f64::INFINITY, f64::min), rects().map(|r| r[2]).fold(f64::NEG_INFINITY, f64::max)]
        })
        .collect()
}

/// Where the text after the marker starts in the row `row` of `block`: the second word it draws.
fn text_start(block: &TextBlock, lines: &[TextLine], row: usize) -> f64 {
    let words: Vec<[f64; 4]> = block.rows[row].iter().flat_map(|i| lines[*i].ink.iter().copied()).collect();
    words[1][0]
}

/// Every paragraph's rows with where each starts, for a failed assertion's message.
fn shown(blocks: &[TextBlock], lines: &[TextLine]) -> Vec<Vec<(String, f64, f64)>> {
    let row = |row: &Vec<usize>| {
        let text: Vec<&str> = row.iter().map(|i| lines[*i].text.as_str()).collect();
        (text.join("|"), lines[row[0]].rect[0], lines[row[0]].baseline()[1])
    };
    blocks.iter().map(|block| block.rows.iter().map(row).collect()).collect()
}

/// Whether two lists of positions are the same, to a hundredth of a point.
fn near(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
}

/// What Format text's list buttons send.
fn listed() -> BlockStyle {
    with_list(BlockStyle::default())
}

/// `style` with the list buttons pressed on every line of the drafts here.
fn with_list(style: BlockStyle) -> BlockStyle {
    BlockStyle { list: vec![true; 16], ..style }
}

/// A style that takes the single-style path even for a draft with line breaks: a draft with one,
/// and no family or bold of its own, takes the styled path (`text_regions/styled.rs`).
fn single_style() -> BlockStyle {
    BlockStyle { bold: Some(false), ..Default::default() }
}

/// A colour for the paragraph's first two characters: a range style takes the styled path
/// (`text_regions/styled.rs`) for text the single-style path would otherwise write.
fn ranged() -> BlockStyle {
    let range = RangeStyle {
        range: 0..2,
        family: None,
        bold: None,
        italic: None,
        resource: None,
        size: None,
        color: Some([0.5, 0.0, 0.0]),
        underline: None,
        char_spacing: None,
        scale: None,
        rise: None,
    };
    BlockStyle { ranges: vec![range], ..Default::default() }
}

const THREE_ROWS: &str = "BT /F1 10 Tf 72 700 Td (First entry) Tj 0 -12 Td (Second entry, the longest of the three rows) Tj 0 -12 Td (Third) Tj ET";
const THREE_ITEMS: &str = "• First entry\n• Second entry, the longest of the three rows, with more words than its box holds\n• Third";

/// Three rows become three items, the second with more words than the paragraph's box holds.
/// Saved and reopened, the list is still one paragraph (each item its own paragraph would leave
/// the next ones behind when numbers change). Every item starts on the paragraph's left edge; the
/// row the second one wraps onto starts under that item's text, right of the marker, and ends
/// inside the box: it has the hanging indent less room.
#[test]
fn a_list_stays_one_paragraph_whose_items_wrap_under_their_text() {
    let mut doc = page(THREE_ROWS);
    let right = text::text_blocks(&doc, 0).unwrap()[0].rect[2];
    text::rewrite_block(&mut doc, 0, 0, Some(THREE_ITEMS), &listed()).unwrap();
    let (blocks, lines) = read(&doc);
    assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
    let block = &blocks[0];
    assert_eq!(block.text, THREE_ITEMS.replace('\n', " "));
    let rows: Vec<&str> = block.editor_text.split('\n').collect();
    let items: Vec<usize> = (0..rows.len()).filter(|r| rows[*r].starts_with('•')).collect();
    assert_eq!(items.len(), 3, "{rows:?}");
    let edges = edges(block, &lines);
    let wrapped: Vec<usize> = (0..rows.len()).filter(|r| !items.contains(r)).collect();
    assert!(!wrapped.is_empty() && wrapped.iter().all(|r| *r > items[1] && *r < items[2]), "{rows:?}");
    let under = text_start(block, &lines, items[1]);
    assert_eq!(edges.len(), rows.len());
    for (r, &[left, end]) in edges.iter().enumerate() {
        if items.contains(&r) {
            assert!((left - 72.0).abs() < 0.01, "item row {r} starts at {left}");
        } else {
            assert!((left - under).abs() < 0.01 && left > 73.0, "wrapped row {r} starts at {left}, the item's text at {under}");
        }
        assert!(end <= right + 0.5, "row {r} ends at {end}, past the box's {right}");
    }
    // The page has the wrapped rows as wraps, and nothing else: a line typed under them is none.
    let draft = format!("{}\nmore", block.editor_text);
    let wraps = text::draft_wraps(block, &lines, &draft);
    assert_eq!(wraps.iter().map(Option::is_some).collect::<Vec<_>>(), (0..=rows.len()).map(|r| wrapped.contains(&r)).collect::<Vec<_>>());
}

/// An item of one row has no row that shows its hanging indent. Set, saved and reopened, it is
/// made longer by an edit that asks for no list: the rows it wraps onto still start under its
/// text, on both rewrite paths. The page's `/PCItem` marker is all that says so.
#[test]
fn an_item_of_one_row_wraps_under_its_text_in_a_later_edit() {
    for (path, style) in [("single-style", single_style()), ("styled", ranged())] {
        let mut doc = page("BT /F1 10 Tf 72 700 Td (Short entry) Tj ET");
        text::rewrite_block(&mut doc, 0, 0, Some("1. Short entry"), &listed()).unwrap();
        let mut doc = reopen(&doc);
        let longer = format!("1. Short entry{}", " and more words".repeat(12));
        text::rewrite_block(&mut doc, 0, 0, Some(&longer), &style).unwrap();
        let (blocks, lines) = read(&doc);
        assert_eq!(blocks.len(), 1, "{path}");
        let edges = edges(&blocks[0], &lines);
        let under = text_start(&blocks[0], &lines, 0);
        assert!(edges.len() > 1 && under > edges[0][0] + 1.0, "{path}: {edges:?}");
        assert!(edges[1..].iter().all(|[left, _]| (left - under).abs() < 0.01), "{path}: rows {edges:?}, the item's text at {under}");
    }
}

/// An item whose marker has more than one space after it, with a first word wider than the paragraph's box, keeps the
/// marker on that word's row on both rewrite paths, as it does with one space.
#[test]
fn a_marker_with_more_than_one_space_after_it_stays_with_its_first_word() {
    let item = format!("1.  {}", "W".repeat(30));
    for (path, style) in [("single-style", with_list(single_style())), ("styled", with_list(ranged()))] {
        let mut doc = page(THREE_ROWS);
        text::rewrite_block(&mut doc, 0, 0, Some(&item), &style).unwrap();
        let (blocks, _) = read(&doc);
        let rows: Vec<&str> = blocks[0].editor_text.split('\n').collect();
        assert!(rows[0].contains('W'), "{path}: the marker is alone on its row: {rows:?}");
    }
}

/// A numbered paragraph in a file written elsewhere, its second row flush with its first.
/// Correcting a word moves no row, and a row it grows starts flush too: text that opens with
/// `1.` is not laid out as a list item unless its own rows hang or this app set it as one.
#[test]
fn a_numbered_paragraph_written_elsewhere_keeps_wrapping_flush() {
    let source = "BT /F1 10 Tf 72 700 Td (1. Introduction to the terms of this agreement) Tj 0 -12 Td (and what its wraps look like) Tj ET";
    for (path, style) in [("plain", BlockStyle::default()), ("ranged", ranged())] {
        let mut doc = page(source);
        let draft = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replace("wraps", "wrap");
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
        let mut doc = reopen(&doc);
        let grown = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replace("terms", "terms and all of the conditions");
        text::rewrite_block(&mut doc, 0, 0, Some(&grown), &style).unwrap();
        let (blocks, lines) = read(&doc);
        let edges = edges(&blocks[0], &lines);
        assert!(edges.len() > 2 && edges.iter().all(|[left, _]| (left - 72.0).abs() < 0.01), "{path}: {edges:?}");
    }
    // One row, grown until it wraps: the single-style path.
    let mut doc = page("BT /F1 10 Tf 72 700 Td (1. Introduction) Tj ET");
    let longer = format!("1. Introduction{}", " to all of the terms".repeat(10));
    text::rewrite_block(&mut doc, 0, 0, Some(&longer), &BlockStyle::default()).unwrap();
    let (blocks, lines) = read(&doc);
    let edges = edges(&blocks[0], &lines);
    assert!(edges.len() > 1 && edges.iter().all(|[left, _]| (left - 72.0).abs() < 0.01), "{edges:?}");
}

/// A list item as word processors write it: the bullet in a text object of its own, the text
/// at a hanging indent 14 pt to its right, wrapped onto a second row. With more words in its
/// first row, the new row and the row below it start at that indent. Before, rows took the
/// place of the source row with their number, so the row pushed down went to the bullet's edge.
#[test]
fn a_hanging_item_written_elsewhere_wraps_new_rows_onto_its_own_indent() {
    let mut doc = page(
        "BT /F1 12 Tf 1 0 0 1 72 700 Tm (\\225) Tj ET \
         BT /F1 12 Tf 14.4 TL 1 0 0 1 86 700 Tm (First item of the list that wraps) Tj T* (onto a second row.) Tj ET",
    );
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.len(), 1);
    let draft = blocks[0].editor_text.replace("that wraps", "that wraps once a few more words are typed into it");
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &BlockStyle::default()).unwrap();
    let (blocks, lines) = read(&doc);
    // The rows, whichever paragraphs they are read as: text set from the bullet's row is
    // stretched to that row's width (its tab is no space), which groups its new rows apart.
    let edges: Vec<[f64; 2]> = blocks.iter().flat_map(|block| edges(block, &lines)).collect();
    assert!(edges.len() > 2 && (edges[0][0] - 72.0).abs() < 0.01, "{:?}", shown(&blocks, &lines));
    assert!(edges[1..].iter().all(|[left, _]| (left - 86.0).abs() < 0.01), "{:?}", shown(&blocks, &lines));
}

/// The list buttons mark the row each paragraph opens with and leave every row a row. The box
/// grows by the room the marker takes, so a row that filled it still fits beside its marker, and
/// the rows stay on their baselines. Numbers in place of the bullets, which are wider, keep
/// the rows too.
#[test]
fn setting_a_list_keeps_the_rows_of_a_paragraph_that_fitted() {
    let mut doc = page(THREE_ROWS);
    let baselines = |doc: &Document| -> Vec<f64> {
        let (blocks, lines) = read(doc);
        assert_eq!(blocks.len(), 1, "{:?}", shown(&blocks, &lines));
        blocks[0].rows.iter().map(|row| lines[row[0]].baseline()[1]).collect()
    };
    let before = baselines(&doc);
    for marked in [
        "• First entry\n• Second entry, the longest of the three rows\n• Third",
        "1. First entry\n2. Second entry, the longest of the three rows\n3. Third",
    ] {
        text::rewrite_block(&mut doc, 0, 0, Some(marked), &listed()).unwrap();
        doc = reopen(&doc);
        assert_eq!(text::text_blocks(&doc, 0).unwrap()[0].editor_text, marked);
        let after = baselines(&doc);
        assert!(near(&after, &before), "{marked:?}: rows at {after:?}, were at {before:?}");
    }
}

/// An item typed under a list (Enter gives the text its marker; no list is asked for) is a
/// list item like the ones above it: it follows at their row step, not half a size further
/// down as a new paragraph does, and it stays in the list's paragraph. It is wider than the
/// list's box, which holds two short items: its marker stays on the row of its word.
#[test]
fn an_item_typed_under_a_list_follows_at_the_row_step_in_the_same_paragraph() {
    for (path, style) in [("styled", BlockStyle::default()), ("single-style", BlockStyle { bold: Some(false), ..Default::default() })] {
        let mut doc = page("BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj ET");
        text::rewrite_block(&mut doc, 0, 0, Some("• One\n• Two"), &listed()).unwrap();
        let mut doc = reopen(&doc);
        text::rewrite_block(&mut doc, 0, 0, Some("• One\n• Two\n• Three"), &style).unwrap();
        let (blocks, lines) = read(&doc);
        assert_eq!(blocks.len(), 1, "{path}: {:?}", shown(&blocks, &lines));
        let baselines: Vec<f64> = blocks[0].rows.iter().map(|row| lines[row[0]].baseline()[1]).collect();
        let steps: Vec<f64> = baselines.windows(2).map(|w| w[0] - w[1]).collect();
        assert!(steps.len() == 2 && (steps[0] - steps[1]).abs() < 0.5, "{path}: {steps:?} {:?}", shown(&blocks, &lines));
    }
}

/// Taking the list off (the markers gone from the rows the items open with, as the list buttons
/// send it) brings the rows the items wrapped onto back to the paragraph's left edge, every row
/// on the baseline it had. A later edit then wraps flush again.
#[test]
fn a_list_taken_off_brings_its_wrapped_rows_back_to_the_left_edge() {
    let mut doc = page(THREE_ROWS);
    text::rewrite_block(&mut doc, 0, 0, Some(THREE_ITEMS), &listed()).unwrap();
    let mut doc = reopen(&doc);
    let listed_rows = text::text_blocks(&doc, 0).unwrap()[0].clone();
    let baselines = |doc: &Document| -> Vec<f64> {
        let (blocks, lines) = read(doc);
        assert_eq!(blocks.len(), 1, "{:?}", shown(&blocks, &lines));
        blocks[0].rows.iter().map(|row| lines[row[0]].baseline()[1]).collect()
    };
    let before = baselines(&doc);
    let plain = listed_rows.editor_text.replace("• ", "");
    text::rewrite_block(&mut doc, 0, 0, Some(&plain), &listed()).unwrap();
    let mut doc = reopen(&doc);
    let after = baselines(&doc);
    assert!(near(&after, &before), "rows at {after:?}, were at {before:?}");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks[0].editor_text, plain);
    let grown = plain.replace("First entry", "First entry that an edit makes long enough to wrap as well");
    text::rewrite_block(&mut doc, 0, 0, Some(&grown), &BlockStyle::default()).unwrap();
    let (blocks, lines) = read(&doc);
    let edges = edges(&blocks[0], &lines);
    assert!(edges.len() > 4 && edges.iter().all(|[left, _]| (left - 72.0).abs() < 0.01), "{:?}", shown(&blocks, &lines));
}

/// The paragraph's font is a subset with neither a bullet nor a digit. The marker is drawn in a
/// substitute, which the edit reports; the words keep the paragraph's own font, and the item
/// reads back whole. One row takes the single-style path, two rows the styled one.
#[test]
fn a_marker_the_font_lacks_is_substituted_and_the_words_keep_their_font() {
    for (source, draft) in [
        ("BT /F2 10 Tf 72 600 Td (ab) Tj ET", "• ab"),
        ("BT /F2 10 Tf 72 600 Td (ab) Tj ET", "1. ab"),
        ("BT /F2 10 Tf 72 600 Td (ab) Tj 0 -12 Td (ba) Tj ET", "• ab\n• ba"),
        ("BT /F2 10 Tf 72 600 Td (ab) Tj 0 -12 Td (ba) Tj ET", "1. ab\n2. ba"),
    ] {
        let mut doc = page(source);
        let edit = text::rewrite_block(&mut doc, 0, 0, Some(draft), &listed()).unwrap();
        assert!(edit.substituted.is_some(), "{draft:?}");
        let (blocks, lines) = read(&doc);
        assert_eq!(blocks.iter().map(|b| b.editor_text.as_str()).collect::<Vec<_>>(), [draft]);
        // Each row's words are still in the subset: the row is read in the font of its words.
        for row in &blocks[0].rows {
            let fonts: Vec<&str> = row.iter().map(|i| lines[*i].font.as_str()).collect();
            assert!(fonts.contains(&"F2"), "{draft:?}: a row in {fonts:?}: {:?}", shown(&blocks, &lines));
        }
    }
}

/// A list is laid out from the left edge of upright text. Asked for in centred or right-to-left
/// text it is refused, and the page is left as it was.
#[test]
fn a_list_is_refused_where_it_cannot_be_laid_out() {
    let source = "BT /F1 10 Tf 72 700 Td (One) Tj 0 -12 Td (Two) Tj ET";
    let centred = BlockStyle { align: Some(crate::added::Align::Center), ..listed() };
    for (draft, style) in
        [("• One\n• Two", centred.clone()), ("• One", centred), ("• \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}", listed())]
    {
        let mut doc = page(source);
        let before = text::text_lines(&doc, 0).unwrap();
        let refused = text::rewrite_block(&mut doc, 0, 0, Some(draft), &style);
        assert!(matches!(&refused, Err(crate::EditError::Invalid(why)) if why.contains("list")), "{draft:?}: {refused:?}");
        assert_eq!(text::text_lines(&doc, 0).unwrap(), before, "{draft:?}");
    }
}

/// A list item this app set (`/PCItem`) whose two rows happen to share a centre: [72, 195] and
/// [83, 182] at size 10, the second at the item's hanging indent. Its rows are no centred title:
/// an ordinary edit keeps the item and every row where it was, on both rewrite paths.
#[test]
fn a_wrapped_item_whose_rows_share_a_centre_stays_an_item() {
    const ITEM: &str = "BT /F1 10 Tf 72 700 Td /PCItem BMC (1. Lorem ipsum dolor sit am) Tj EMC 11.12 -12 Td (consectetur adipiscing) Tj ET";
    for (path, style) in [("single-style", single_style()), ("styled", ranged())] {
        let mut doc = page(ITEM);
        let (blocks, lines) = (text::text_blocks(&doc, 0).unwrap(), text::text_lines(&doc, 0).unwrap());
        assert_eq!(blocks.len(), 1, "{path}: {:?}", shown(&blocks, &lines));
        let before = edges(&blocks[0], &lines);
        // The rows' left edges differ and their centres agree: what a centred paragraph shows.
        let centre = (blocks[0].rect[0] + blocks[0].rect[2]) / 2.0;
        assert!(before[1][0] - before[0][0] > 5.0 && before.iter().all(|[l, r]| ((l + r) / 2.0 - centre).abs() < 10.0), "{path}: {before:?}");
        let draft = blocks[0].editor_text.replace("Lorem", "Lorum");
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
        let (blocks, lines) = read(&doc);
        assert_eq!(blocks.len(), 1, "{path}: {:?}", shown(&blocks, &lines));
        assert!(text::has_list_items(&blocks[0], &lines), "{path}: the item was dropped: {:?}", shown(&blocks, &lines));
        let lefts = |e: &[[f64; 2]]| e.iter().map(|[l, _]| *l).collect::<Vec<_>>();
        let after = edges(&blocks[0], &lines);
        assert!(near(&lefts(&after), &lefts(&before)), "{path}: rows start at {after:?}, started at {before:?}");
    }
}

/// An alignment a list can't be laid out in (right or centred), asked for on a paragraph that
/// keeps its items, is refused and the page left as it was: writing it would drop the items and
/// their hanging indents while their markers stay. With the markers taken off, it is a plain
/// paragraph and takes the alignment.
#[test]
fn an_alignment_a_list_cannot_take_is_refused_while_it_keeps_its_items() {
    // The styled path's colour covers the bullet and its space: a range may not split the bullet.
    let mut styled = ranged();
    styled.ranges[0].range = 0.."• ".len();
    for (path, style) in [("single-style", single_style()), ("styled", styled)] {
        for align in [crate::added::Align::Right, crate::added::Align::Center] {
            let mut doc = page(THREE_ROWS);
            text::rewrite_block(&mut doc, 0, 0, Some(THREE_ITEMS), &listed()).unwrap();
            let mut doc = reopen(&doc);
            let block = text::text_blocks(&doc, 0).unwrap()[0].clone();
            let aligned = BlockStyle { align: Some(align), ..style.clone() };
            let before = text::text_lines(&doc, 0).unwrap();
            let refused = text::rewrite_block(&mut doc, 0, 0, Some(&block.editor_text), &aligned);
            assert!(matches!(&refused, Err(crate::EditError::Invalid(why)) if why.contains("list")), "{path} {align:?}: {refused:?}");
            assert_eq!(text::text_lines(&doc, 0).unwrap(), before, "{path} {align:?}");
            let plain = block.editor_text.replace("• ", "");
            text::rewrite_block(&mut doc, 0, 0, Some(&plain), &aligned).unwrap();
            let (blocks, lines) = read(&doc);
            assert!(!blocks.iter().any(|b| text::has_list_items(b, &lines)), "{path} {align:?}: {:?}", shown(&blocks, &lines));
        }
    }
}

/// Taking the marker off an item whose text opens like one ("1. 3. Oktober" to "3. Oktober")
/// leaves no item there: the rewrite writes the date as plain text, and the item below stays one,
/// on both rewrite paths, also after a Windows line break.
#[test]
fn an_item_whose_marker_is_taken_off_is_no_item_though_it_opens_like_one() {
    for (path, style) in [("single-style", single_style()), ("styled", ranged())] {
        for draft in ["3. Oktober\n2. 5. Mai", "3. Oktober\r\n2. 5. Mai"] {
            let mut doc = page("BT /F1 10 Tf 72 700 Td (Erster Termin im Oktober) Tj 0 -12 Td (Zweiter Termin im Mai) Tj ET");
            text::rewrite_block(&mut doc, 0, 0, Some("1. 3. Oktober\n2. 5. Mai"), &listed()).unwrap();
            let mut doc = reopen(&doc);
            text::rewrite_block(&mut doc, 0, 0, Some(draft), &style).unwrap();
            let (blocks, lines) = read(&doc);
            let rows: Vec<(String, bool)> = blocks
                .iter()
                .flat_map(|block| block.editor_text.split('\n').map(str::to_owned).zip(block.rows.iter().map(|row| lines[row[0]].is_list_item())))
                .collect();
            assert_eq!(rows, [("3. Oktober".to_owned(), false), ("2. 5. Mai".to_owned(), true)], "{path} {draft:?}: {:?}", shown(&blocks, &lines));
        }
    }
}

/// An item whose marker is taken off in the same edit that adds an item below it stays plain, on
/// both rewrite paths and after a Windows line break: the added line doesn't keep the rows above
/// it from being matched to the page's.
#[test]
fn an_item_whose_marker_is_taken_off_stays_plain_when_an_item_is_added_below_it() {
    for (path, style) in [("single-style", single_style()), ("styled", BlockStyle::default())] {
        for newline in ["\n", "\r\n"] {
            let mut doc = page("BT /F1 10 Tf 72 700 Td (Anfang der Liste) Tj 0 -12 Td (Erster Termin im Herbst) Tj 0 -12 Td (Ende der Liste) Tj ET");
            text::rewrite_block(&mut doc, 0, 0, Some("• Anfang\n• 3. Oktober\n• Ende"), &listed()).unwrap();
            let mut doc = reopen(&doc);
            let draft = ["• Anfang", "3. Oktober", "• Neu", "• Ende"].join(newline);
            text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style).unwrap();
            let (blocks, lines) = read(&doc);
            // One row for each line, so each line is paired with its own row's item state.
            assert!(blocks.iter().all(|block| block.editor_text.split('\n').count() == block.rows.len()), "{path}: {:?}", shown(&blocks, &lines));
            let rows: Vec<(String, bool)> = blocks
                .iter()
                .flat_map(|block| block.editor_text.split('\n').map(str::to_owned).zip(block.rows.iter().map(|row| lines[row[0]].is_list_item())))
                .collect();
            let expected = [("• Anfang", true), ("3. Oktober", false), ("• Neu", true), ("• Ende", true)].map(|(text, item)| (text.to_owned(), item));
            assert_eq!(rows, expected, "{path} {draft:?}: {:?}", shown(&blocks, &lines));
        }
    }
}

/// An item that wraps, whose marker is taken off while its text still opens like one, is a
/// paragraph again: the rows it wrapped onto come back from the hanging indent to its edge, on
/// both rewrite paths.
#[test]
fn the_rows_of_an_item_whose_marker_is_taken_off_come_back_to_its_edge() {
    let draft = "1. 3. Oktober, mit einer Beschreibung, die auf weitere Zeilen umbricht\n2. 5. Mai";
    for (path, style) in [("single-style", single_style()), ("styled", ranged())] {
        let mut doc = page("BT /F1 10 Tf 72 700 Td (Erster Termin) Tj 0 -12 Td (Zweiter) Tj ET");
        text::rewrite_block(&mut doc, 0, 0, Some(draft), &BlockStyle { width: Some(120.0), ..listed() }).unwrap();
        let mut doc = reopen(&doc);
        let block = text::text_blocks(&doc, 0).unwrap()[0].clone();
        assert!(block.rows.len() > 2, "{path}: {:?}", block.editor_text);
        let plain = block.editor_text.replacen("1. ", "", 1);
        text::rewrite_block(&mut doc, 0, 0, Some(&plain), &style).unwrap();
        let (blocks, lines) = read(&doc);
        let lefts: Vec<f64> = blocks.iter().flat_map(|block| edges(block, &lines)).map(|[left, _]| left).collect();
        assert!(lefts.len() > 2 && lefts.iter().all(|left| (left - 72.0).abs() < 0.5), "{path}: {:?}", shown(&blocks, &lines));
    }
}

/// Right-to-left text in a paragraph that keeps its items is refused and the page left as it
/// was: a list can't be laid out in it, and writing it would drop the items while their markers
/// stay.
#[test]
fn right_to_left_text_is_refused_while_the_paragraph_keeps_its_items() {
    // The styled path's colour covers the bullet and its space: a range may not split the bullet.
    let mut styled = ranged();
    styled.ranges[0].range = 0.."• ".len();
    // Hebrew takes the single-style path; Arabic, which is shaped, takes the styled one with a range.
    let hebrew = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}\u{5d5}\u{5dc}\u{5dd}";
    let arabic = "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{643}\u{645}";
    for (path, style, words) in [("single-style", single_style(), hebrew), ("styled", styled, arabic)] {
        let mut doc = page(THREE_ROWS);
        text::rewrite_block(&mut doc, 0, 0, Some(THREE_ITEMS), &listed()).unwrap();
        let mut doc = reopen(&doc);
        let block = text::text_blocks(&doc, 0).unwrap()[0].clone();
        // Every row right to left, its marker kept.
        let rows: Vec<String> =
            block.editor_text.split('\n').map(|row| if row.starts_with("• ") { format!("• {words}") } else { words.to_owned() }).collect();
        let draft = rows.join("\n");
        let before = text::text_lines(&doc, 0).unwrap();
        let refused = text::rewrite_block(&mut doc, 0, 0, Some(&draft), &style);
        assert!(matches!(&refused, Err(crate::EditError::Invalid(why)) if why.contains("list")), "{path}: {refused:?}");
        assert_eq!(text::text_lines(&doc, 0).unwrap(), before, "{path}");
    }
}

/// A style-only edit that sends no text keeps the paragraph's own: a list keeps its rows, so its
/// items stay three items rather than running together into one line.
#[test]
fn a_style_change_without_text_keeps_the_items_apart() {
    let mut doc = page(THREE_ROWS);
    text::rewrite_block(&mut doc, 0, 0, Some(THREE_ITEMS), &listed()).unwrap();
    let mut doc = reopen(&doc);
    text::rewrite_block(&mut doc, 0, 0, None, &BlockStyle { bold: Some(true), ..Default::default() }).unwrap();
    let (blocks, lines) = read(&doc);
    assert_eq!(blocks.len(), 1, "{:?}", shown(&blocks, &lines));
    let items = blocks[0].rows.iter().filter(|row| lines[row[0]].is_list_item()).count();
    let opening: Vec<&str> = blocks[0].editor_text.split('\n').filter(|row| row.starts_with('•')).collect();
    assert_eq!((items, opening.len()), (3, 3), "{:?}", shown(&blocks, &lines));
}

/// An item that wraps onto more rows than the grouping looks back over (64) still has the next
/// item join its list: the list's edge is where its first item starts, however far up that is.
#[test]
fn the_item_after_a_very_long_one_stays_in_its_list() {
    let source = "BT /F1 10 Tf 72 790 Td (First) Tj 0 -11 Td (Second) Tj 0 -11 Td (Third) Tj ET";
    let draft = format!("1. abcde\n2.{}\n3. Thirdlongword", " abcde".repeat(68));
    let mut doc = page(source);
    text::rewrite_block(&mut doc, 0, 0, Some(&draft), &BlockStyle { width: Some(40.0), ..listed() }).unwrap();
    let (blocks, _) = read(&doc);
    let rows = blocks.iter().map(|b| b.rows.len()).sum::<usize>();
    assert!(rows > 66, "the long item wraps onto {rows} rows in all");
    assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| b.rows.len()).collect::<Vec<_>>());
}

/// The width of the page's first paragraph box.
fn box_width(doc: &Document) -> f64 {
    let block = &text::text_blocks(doc, 0).unwrap()[0];
    block.rect[2] - block.rect[0]
}

/// The page's first paragraph with a bullet on every row that is no wrap the page has, as the
/// list buttons set it.
fn bulleted(doc: &Document) -> String {
    let (block, lines) = (text::text_blocks(doc, 0).unwrap().remove(0), text::text_lines(doc, 0).unwrap());
    let wraps = text::draft_wraps(&block, &lines, &block.editor_text);
    let rows = block.editor_text.split('\n').enumerate();
    rows.map(|(i, row)| if wraps.get(i).copied().flatten().is_some() { row.to_owned() } else { format!("• {row}") }).collect::<Vec<_>>().join("\n")
}

/// The list set and taken off again and again: off, the box is as wide as it was before the list,
/// with the same rows; on, it is as wide each time, with the same rows, and a row an item wraps
/// onto never gets a bullet of its own. A box of several rows, one of one row, and one whose
/// second item wraps.
#[test]
fn setting_and_taking_off_a_list_again_and_again_keeps_the_box_and_its_rows() {
    // The third starts with a list whose second item wraps, taken off again.
    for (source, wrapping) in [(THREE_ROWS, false), ("BT /F1 10 Tf 72 700 Td (Short entry) Tj ET", false), (THREE_ROWS, true)] {
        let mut doc = page(source);
        if wrapping {
            text::rewrite_block(&mut doc, 0, 0, Some(THREE_ITEMS), &listed()).unwrap();
            let plain = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replace("• ", "");
            text::rewrite_block(&mut doc, 0, 0, Some(&plain), &listed()).unwrap();
        }
        doc = reopen(&doc);
        let plain = text::text_blocks(&doc, 0).unwrap()[0].editor_text.clone();
        let bare = box_width(&doc);
        let mut on = Vec::new();
        for _ in 0..3 {
            let marked = bulleted(&doc);
            text::rewrite_block(&mut doc, 0, 0, Some(&marked), &listed()).unwrap();
            doc = reopen(&doc);
            on.push((box_width(&doc), text::text_blocks(&doc, 0).unwrap()[0].editor_text.clone()));
            let off = text::text_blocks(&doc, 0).unwrap()[0].editor_text.replace("• ", "");
            text::rewrite_block(&mut doc, 0, 0, Some(&off), &listed()).unwrap();
            doc = reopen(&doc);
            assert!((box_width(&doc) - bare).abs() < 0.5, "{source}: off, {} wide, was {bare}", box_width(&doc));
            assert_eq!(text::text_blocks(&doc, 0).unwrap()[0].editor_text, plain, "{source}");
        }
        assert!(on.iter().all(|(w, rows)| (w - on[0].0).abs() < 0.5 && *rows == on[0].1), "{source}: on, {on:?}");
    }
}

/// A wrap marker (`/PCSoft`) left at the end of one text object says nothing about the next: a
/// bullet row of its own there stays a paragraph of its own (#2564), not a wrap of the row above.
#[test]
fn a_wrap_marker_does_not_reach_into_the_next_text_object() {
    let doc = page("BT /F1 10 Tf 72 700 Td (Intro text) Tj /PCSoft BMC EMC ET BT /F1 10 Tf 72 688 Td (\\225 Item) Tj ET");
    let blocks = text::text_blocks(&doc, 0).unwrap();
    assert_eq!(blocks.iter().map(|block| block.text.as_str()).collect::<Vec<_>>(), ["Intro text", "• Item"]);
}

/// The list's line count is the rewrite's: a line break other than `\n` (U+2028 here) starts a
/// line for both, so a mask counted by [`text::draft_line_count`] names the line it means.
#[test]
fn a_list_mask_counts_lines_at_every_row_break() {
    let mut doc = page("BT /F1 10 Tf 72 700 Td (Apples) Tj ET");
    let draft = "Apples\u{2028}• Pears";
    let mut list = vec![false; text::draft_line_count(draft)];
    if let Some(last) = list.last_mut() {
        *last = true;
    }
    text::rewrite_block(&mut doc, 0, 0, Some(draft), &BlockStyle { list, ..Default::default() }).unwrap();
    let (_, lines) = read(&doc);
    let item = |text: &str| lines.iter().find(|line| line.text.contains(text)).map(TextLine::is_list_item);
    assert_eq!((item("Apples"), item("Pears")), (Some(false), Some(true)));
}
