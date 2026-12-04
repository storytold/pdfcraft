//! Lists in Edit text, end to end: the list buttons' text rules (`text_list`), the rewrite and the
//! page read back agree on which lines are list items. Only those are renumbered and written as
//! items (`/PCItem`); every other line keeps its text, whatever it opens with.

use std::sync::Arc;

use pdfcraft_engine::text_list::{ListKind, PageLines, draft_wraps, list_items, list_marker, set};
use pdfcraft_engine::{BlockStyle, DocId, Edit, Session};

/// A one-page PDF drawing `content` with Helvetica as `/F1`.
fn pdf(content: &str) -> Arc<Vec<u8>> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Arc::new(out)
}

/// The page's paragraph boxes, as the editor shows them: one line per row.
fn boxes(session: &Session, id: DocId) -> Vec<String> {
    session.get(id).unwrap().text_blocks(0).into_iter().map(|block| block.editor_text).collect()
}

/// Every row of the page, with whether the page has it as a list item.
fn rows(session: &Session, id: DocId) -> Vec<(String, bool)> {
    session.get(id).unwrap().text_lines(0).into_iter().map(|line| (line.text.trim().to_owned(), line.is_list_item())).collect()
}

/// Saved and opened again.
fn reopen(session: &mut Session, id: DocId) -> DocId {
    let bytes = session.save_bytes(id).unwrap();
    session.open("reopened.pdf", None, bytes, None).unwrap()
}

/// A list button pressed on the box that holds `from`, on every paragraph from the one `from` is in, with
/// the text rules and the rewrite the app uses; `base` picks the rewrite path.
fn press(session: &mut Session, id: DocId, from: &str, kind: Option<ListKind>, base: &BlockStyle) {
    let doc = session.get(id).unwrap();
    let (blocks, lines) = (doc.text_blocks(0), doc.text_lines(0));
    let index = blocks.iter().position(|block| block.editor_text.contains(from)).unwrap();
    let block = &blocks[index];
    let text = block.editor_text.clone();
    let (wraps, items) = (draft_wraps(block, &lines, &text), list_items(block, &lines, &text));
    let start = text.find(from).unwrap();
    let (listed, pressed) = set(&text, PageLines { wraps: &wraps, items: &items }, Some(&(start..text.len())), kind).unwrap();
    let style = BlockStyle { list: pressed, ..base.clone() };
    session.apply(id, Edit::EditTextBlock { page: 0, block: index, text: listed, style }).unwrap();
}

/// The text of `line` without its list marker.
fn unmarked(line: &str) -> &str {
    list_marker(line).and_then(|(_, len)| line.get(len..)).unwrap_or(line)
}

/// A box of an intro row, three paragraphs (the second wrapped onto a row that opens like an item,
/// "3. Oktober"), then a plain paragraph and a date that opens like an item, each a box of its own.
fn page(session: &mut Session) -> DocId {
    let source = "BT /F1 10 Tf 72 700 Td (Intro) Tj 0 -12 Td (Apples) Tj 0 -12 Td (Placeholder) Tj 0 -12 Td (Pears) Tj ET \
                  BT /F1 10 Tf 72 600 Td (Plain line) Tj ET BT /F1 10 Tf 72 560 Td (7. Juli: Fest) Tj ET";
    let text = "Intro\nApples\nDie Tagung der Arbeitsgruppe beginnt am 3. Oktober in Berlin\nPears";
    for width in 100..400 {
        let id = session.open("list.pdf", None, pdf(source), None).unwrap();
        // No space between the paragraphs: they stay one box.
        let style = BlockStyle { width: Some(f64::from(width)), paragraph_spacing: Some(0.0), ..Default::default() };
        if session.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: text.into(), style }).is_ok() {
            let id = reopen(session, id);
            if boxes(session, id).first().is_some_and(|rows| rows.split('\n').any(|row| row.starts_with("3. Oktober"))) {
                return id;
            }
        }
    }
    panic!("no width wraps the paragraph right before \"3. Oktober\"");
}

/// A list set on the paragraphs under the intro row, taken off and set again, as bullets and as
/// numbers, on both rewrite paths. Only the paragraphs pressed on become items, and they are the
/// same on both paths; the intro row, the wrapped "3. Oktober" row, the plain paragraph and the
/// date keep their text byte for byte; the list reads back as a box of its own under the intro
/// (an item joins only a box with items, #2564); and taking the list off gives the rows back as
/// they were.
#[test]
fn a_list_changes_only_the_lines_pressed_on_and_its_own_items() {
    let mut session = Session::new();
    let mut items_by_path: Vec<(ListKind, Vec<(String, bool)>)> = Vec::new();
    for (path, base) in [("styled", BlockStyle::default()), ("single-style", BlockStyle { bold: Some(false), ..Default::default() })] {
        for kind in [ListKind::Bulleted, ListKind::Numbered] {
            let mut id = page(&mut session);
            let before = boxes(&session, id);
            let rows_before: Vec<String> = before.iter().flat_map(|b| b.split('\n').map(str::to_owned).collect::<Vec<_>>()).collect();
            assert_eq!(before.len(), 3, "{before:?}");
            for round in 0..2 {
                press(&mut session, id, "Apples", Some(kind), &base);
                id = reopen(&mut session, id);
                let on = boxes(&session, id);
                let at = format!("{path}, {kind:?}, round {round}");
                // The intro and the boxes under the list are as they were; the list is a box of its own.
                assert_eq!(on.len(), 4, "{at}: {on:?}");
                assert_eq!((on[0].as_str(), &on[2..]), ("Intro", &before[1..]), "{at}: {on:?}");
                // Every row of the list is the row it was; the rows the paragraphs open with have a
                // marker, the rows they wrap onto (the "3. Oktober" row too) none.
                let list: Vec<&str> = on[1].split('\n').collect();
                let plain: Vec<&str> = before[0].split('\n').skip(1).collect();
                let opens = |row: &str| ["Apples", "Die Tagung", "Pears"].iter().any(|start| row.starts_with(start));
                assert_eq!(list.len(), plain.len(), "{at}: {list:?}");
                let mut markers = Vec::new();
                for (row, was) in list.iter().zip(&plain) {
                    if opens(was) {
                        assert_eq!(unmarked(row), *was, "{at}: {list:?}");
                        markers.extend(list_marker(row).map(|(marker, _)| marker.text()));
                    } else {
                        assert_eq!(row, was, "{at}: the row it wraps onto is as it was");
                    }
                }
                // Numbers count 1, 2, 3 over the items, past the wrapped row.
                let expected = match kind {
                    ListKind::Numbered => ["1. ", "2. ", "3. "],
                    ListKind::Bulleted => ["• ", "• ", "• "],
                };
                assert_eq!(markers, expected, "{at}: {list:?}");
                let flags = rows(&session, id);
                let items: Vec<&str> = flags.iter().filter(|(_, item)| *item).map(|(text, _)| unmarked(text)).collect();
                assert!(items.len() == 3 && items.iter().all(|row| opens(row)), "{at}: {flags:?}");
                if round == 0 {
                    items_by_path.push((kind, flags));
                }
                // Off again: every row is back as it was, in one reading order.
                press(&mut session, id, "Apples", None, &base);
                id = reopen(&mut session, id);
                let off = boxes(&session, id);
                let rows_off: Vec<String> = off.iter().flat_map(|b| b.split('\n').map(str::to_owned).collect::<Vec<_>>()).collect();
                assert_eq!(rows_off, rows_before, "{at}: {off:?}");
                assert!(rows(&session, id).iter().all(|(_, item)| !item), "{at}");
            }
        }
    }
    // The two rewrite paths write the same items.
    for kind in [ListKind::Bulleted, ListKind::Numbered] {
        let of: Vec<&Vec<(String, bool)>> = items_by_path.iter().filter(|(k, _)| *k == kind).map(|(_, flags)| flags).collect();
        let items = |flags: &Vec<(String, bool)>| flags.iter().map(|(text, item)| (unmarked(text).to_owned(), *item)).collect::<Vec<_>>();
        assert_eq!(items(of[0]), items(of[1]), "{kind:?}");
    }
}

/// Lines typed under a list in the same box, a plain one and a date that opens like an item, are
/// no items when the press doesn't touch them: they keep their text, also when numbers are set
/// above them.
#[test]
fn lines_typed_under_a_list_keep_their_text_when_the_press_does_not_touch_them() {
    let mut session = Session::new();
    for (path, base) in [("styled", BlockStyle::default()), ("single-style", BlockStyle { bold: Some(false), ..Default::default() })] {
        let id = session.open("typed.pdf", None, pdf("BT /F1 10 Tf 72 700 Td (Apples) Tj 0 -12 Td (Pears) Tj ET"), None).unwrap();
        let doc = session.get(id).unwrap();
        let (blocks, lines) = (doc.text_blocks(0), doc.text_lines(0));
        let text = "Apples\nPears\nPlain line\n7. Juli: Fest";
        let (wraps, items) = (draft_wraps(&blocks[0], &lines, text), list_items(&blocks[0], &lines, text));
        let caret = text.find("Plain").unwrap() - 1;
        let (listed, pressed) = set(text, PageLines { wraps: &wraps, items: &items }, Some(&(0..caret)), Some(ListKind::Numbered)).unwrap();
        assert_eq!(listed, "1. Apples\n2. Pears\nPlain line\n7. Juli: Fest", "{path}");
        session.apply(id, Edit::EditTextBlock { page: 0, block: 0, text: listed, style: BlockStyle { list: pressed, ..base } }).unwrap();
        let id = reopen(&mut session, id);
        let flags = rows(&session, id);
        let typed = |text: &str| text.contains("Juli") || text.contains("Fest") || text.contains("Plain");
        assert!(flags.iter().all(|(text, item)| *item != typed(text)), "{path}: {flags:?}");
        let rows: Vec<String> = boxes(&session, id).iter().flat_map(|b| b.split('\n').map(str::to_owned).collect::<Vec<_>>()).collect();
        assert_eq!(rows[2..].join(" "), "Plain line 7. Juli: Fest", "{path}: {rows:?}");
    }
}
