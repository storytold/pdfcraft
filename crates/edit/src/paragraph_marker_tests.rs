//! The `/P` marker a rewrite puts around a paragraph it only partly rewrites: it nests with the
//! marked content the page already has, and holds nothing but the paragraph's own rows.

use pdfcraft_cos::Document;

use super::paragraph_spacing_tests::{close, page, reopen, steps};
use super::*;

fn blocks(doc: &Document) -> Vec<String> {
    text::text_blocks(doc, 0).unwrap().into_iter().map(|b| b.editor_text).collect()
}

/// Replaces `from` in the one paragraph that has it, saves and reopens.
fn edited(doc: &Document, from: &str, to: &str) -> Document {
    let mut doc = reopen(doc);
    let (index, draft) = blocks(&doc).into_iter().enumerate().find(|(_, t)| t.contains(from)).unwrap();
    text::rewrite_block(&mut doc, 0, index, Some(&draft.replacen(from, to, 1)), &text::BlockStyle::default()).unwrap();
    reopen(&doc)
}

/// What each `/MCID` holds, checking on the way that every sequence nests: it opens and closes in
/// a text object or does both outside, and no `/MCID` is inside another one.
fn tagged_text(doc: &Document) -> Vec<(i64, String)> {
    let content = super::tests::page_content(doc);
    let ops = pdfcraft_content::parse(content.as_bytes()).ops;
    let (mut out, mut open, mut text) = (Vec::<(i64, String)>::new(), Vec::new(), false);
    for op in &ops {
        match op.op.as_slice() {
            b"BT" => text = true,
            b"ET" => text = false,
            b"BMC" | b"BDC" => {
                let id = op.operands.get(1).and_then(Object::as_dict).and_then(|d| d.get(b"MCID")).and_then(Object::as_int);
                assert!(id.is_none() || open.iter().all(|(id, _): &(Option<i64>, bool)| id.is_none()), "an MCID inside another: {content}");
                if let Some(id) = id {
                    out.push((id, String::new()));
                }
                open.push((id, text));
            }
            b"EMC" => {
                let (_, opened) = open.pop().unwrap_or_else(|| panic!("nothing to close: {content}"));
                assert_eq!(opened, text, "a sequence crosses a text object: {content}");
            }
            b"Tj" => {
                if let Some(id) = open.iter().find_map(|(id, _)| *id)
                    && let Some(Object::String(shown)) = op.operands.first()
                {
                    out.iter_mut().rfind(|(at, _)| *at == id).unwrap().1.push_str(&String::from_utf8_lossy(&shown.bytes));
                }
            }
            _ => {}
        }
    }
    assert!(open.is_empty(), "left open: {content}");
    out
}

const ROWS: [&str; 3] = ["The quick brown fox jumps over", "the lazy dog and runs away to", "the end of the long road."];

/// `rows`, 12 pt apart from `y` down, each in a text object of its own between `open` and `close`.
/// A `#` in `open` stands for the row's number.
fn rows(y: usize, rows: &[&str], open: &str, close: &str) -> String {
    let row =
        |(i, t): (usize, &&str)| format!("{} q 0 g BT 72 {} Td /F1 10 Tf ({t}) Tj ET Q {close}\n", open.replace('#', &i.to_string()), y - 12 * i);
    rows.iter().enumerate().map(row).collect()
}

/// Edits each row of the paragraph in turn, then the first one again as a later session would.
/// The page keeps its paragraphs each time, and says what it said but for the edit.
fn stays_whole(name: &str, source: &str) -> Vec<Document> {
    let before = blocks(&page(source));
    assert_eq!(before.iter().filter(|t| **t == ROWS.join("\n")).count(), 1, "{name}: {before:?}");
    let edit = |(from, to): (&str, &str)| {
        let once = edited(&page(source), from, to);
        let want: Vec<_> = before.iter().map(|t| t.replacen(from, to, 1)).collect();
        assert_eq!(blocks(&once), want, "{name}: {from}");
        let twice = edited(&once, "fox", "fax");
        assert_eq!(blocks(&twice), want.iter().map(|t| t.replacen("fox", "fax", 1)).collect::<Vec<_>>(), "{name}: {from}, then fox");
        [once, twice]
    };
    [("brown", "brawn"), ("lazy", "lozy"), ("the end", "tha end")].into_iter().flat_map(edit).collect()
}

/// LibreOffice puts each row in a `/Span` with an `/MCID` of its own. The marker opened inside the
/// first one, so that row's `EMC` closed the marker: the paragraph came back as two or more, and
/// the other rows' `/MCID`s were left inside the first one.
#[test]
fn rows_in_spans_of_their_own_stay_one_paragraph() {
    let spans = |y, text: &[&str], first: usize| rows(y, text, &format!("/Span <</MCID {first}#>> BDC"), "EMC");
    let separate = [spans(740, &["Bravo before."], 1), spans(700, &ROWS, 2), spans(640, &["Bravo after."], 3)].concat();
    let shared = "BT /F1 10 Tf 12 TL 72 740 Td /Span <</MCID 10>> BDC (Bravo before.) Tj EMC \
                  0 -40 Td /Span <</MCID 20>> BDC (The quick brown fox jumps over) Tj EMC \
                  T* /Span <</MCID 21>> BDC (the lazy dog and runs away to) Tj EMC \
                  T* /Span <</MCID 22>> BDC (the end of the long road.) Tj EMC \
                  0 -36 Td /Span <</MCID 30>> BDC (Bravo after.) Tj EMC ET";
    for (name, source) in [("a text object per row", separate.as_str()), ("one text object", shared)] {
        for doc in stays_whole(name, source) {
            let tagged = tagged_text(&doc);
            assert_eq!(tagged.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [10, 20, 21, 22, 30], "{name}");
            assert_eq!(
                tagged.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>(),
                blocks(&doc).iter().flat_map(|t| t.split('\n')).collect::<Vec<_>>(),
                "{name}"
            );
            assert!(super::tests::page_content(&doc).contains("/P BMC"), "{name}: no marker");
        }
    }
}

/// The same for other sequences: a layer named for each row, spans inside a tagged paragraph, and
/// one span over the first two rows.
#[test]
fn a_marker_goes_around_every_kind_of_sequence() {
    let after = rows(640, &["Bravo after."], "", "");
    let layers = rows(700, &ROWS, "/OC /L1 BDC", "EMC") + &after;
    let tagged = format!("/P <</MCID 7>> BDC {} {after} EMC", rows(700, &ROWS, "/Span BMC", "EMC"));
    let two =
        format!("/Span <</MCID 0>> BDC {} EMC {} {after}", rows(700, &ROWS[..2], "", ""), rows(676, &ROWS[2..], "/Span <</MCID 1>> BDC", "EMC"));
    for (name, source) in [("layers", layers), ("spans in a tagged paragraph", tagged), ("a span over two rows", two)] {
        for doc in stays_whole(name, &source) {
            tagged_text(&doc);
            assert!(super::tests::page_content(&doc).contains("/P BMC"), "{name}: no marker");
        }
    }
}

/// The `EMC` of a row's `/ActualText` comes after its `ET`. The marker took the next `ET` for the
/// paragraph's own, so it went around the next paragraph too, or to the end of the page. It also
/// crossed the first row's sequence, which then held all of that text: only the first row was
/// still read, and the next edit removed the rest from the page.
#[test]
fn the_next_paragraph_stays_out_of_a_marker_around_actual_text() {
    let row = |(i, t): (usize, &&str)| rows(700 - 12 * i, &[t], &format!("/Span <</ActualText ({t})>> BDC"), "EMC");
    let source = ROWS.iter().enumerate().map(row).collect::<String>() + &rows(640, &["Bravo after."], "", "");
    for doc in stays_whole("actual text", &source) {
        tagged_text(&doc);
    }
    let last = ROWS.iter().enumerate().map(row).collect::<String>() + "5 w 72 600 m 300 600 l S";
    for doc in stays_whole("actual text at the end", &last) {
        tagged_text(&doc);
        let content = super::tests::page_content(&doc);
        assert!(content.contains("/P BMC") && content.trim_end().ends_with("l S"), "the marker holds the rule under the text: {content}");
    }
}

/// Where a marker can't nest, or would hold another paragraph's text, there is none, and the
/// rows are grouped as they were before the edit.
#[test]
fn no_marker_goes_where_it_cannot_nest() {
    let bare = |y, text: &[&str]| rows(y, text, "", "");
    let (before, after) = (bare(740, &["Bravo before."]), bare(640, &["Bravo after."]));
    let (head, tail) = (bare(700, &ROWS[..1]), bare(688, &ROWS[1..]));
    let marked = |doc: &Document| super::tests::page_content(doc).contains("/P BMC");
    for (name, source) in [
        ("an EMC with nothing to close", format!("{head} EMC {tail} {after}")),
        ("a sequence that never closes", format!("{head} /Span BMC {tail} {after}")),
        ("a sequence that starts in the paragraph before", format!("/Span BMC {before} {head} EMC {tail}")),
        ("a sequence that ends in the paragraph after", format!("{head} /Span BMC {tail} {after} EMC")),
    ] {
        assert!(!stays_whole(name, &source).iter().any(marked), "{name}");
    }
    // The last row is in one text object with the next paragraph, or in one that never ends. A
    // later edit that rewrites that row gives it a text object of its own, and then a marker fits.
    let two = bare(700, &ROWS[..2]);
    let last = format!("BT /F1 10 Tf 72 676 Td ({}) Tj", ROWS[2]);
    for (name, source) in [("a shared text object", format!("{two} {last} 0 -36 Td (Bravo after.) Tj ET")), ("no ET", format!("{two} {last}"))] {
        let docs = stays_whole(name, &source);
        assert!(!marked(&docs[0]), "{name}");
        docs.iter().for_each(|doc| assert!(tagged_text(doc).is_empty(), "{name}"));
    }
    // The same rows with nothing in the way do get one.
    assert!(stays_whole("plain rows", &[head, tail, after].concat()).iter().all(marked));
}

/// A word with a colour of its own is drawn from a copy of its row, which has that row's
/// operators. The copy is not another paragraph, so the marker stays: the row added by the same
/// edit lands right above the next paragraph, and only the marker keeps the two apart.
#[test]
fn a_word_with_a_style_of_its_own_is_not_another_paragraph() {
    let spans = |y, text: &[&str], first: usize| rows(y, text, &format!("/Span <</MCID {first}#>> BDC"), "EMC");
    let bare = rows(700, &ROWS, "", "") + &rows(652, &["Bravo after."], "", "");
    for (name, source) in [("bare rows", bare), ("a span for each row", spans(700, &ROWS, 1) + &spans(652, &["Bravo after."], 2))] {
        let mut doc = page(&source);
        let before = ROWS.join("\n");
        assert_eq!(blocks(&doc), [before.as_str(), "Bravo after."], "{name}");
        let draft = before.replacen("dog", "dog that never once got up", 1);
        let at = draft.find("lazy").unwrap();
        let red = text::RangeStyle {
            range: at..at + "lazy".len(),
            family: None,
            bold: None,
            italic: None,
            resource: None,
            size: None,
            color: Some([1.0, 0.0, 0.0]),
            underline: None,
            char_spacing: None,
            scale: None,
            rise: None,
        };
        text::rewrite_block(&mut doc, 0, 0, Some(&draft), &text::BlockStyle { ranges: vec![red], ..Default::default() }).unwrap();
        let once = reopen(&doc);
        for (doc, want) in [(&once, draft.clone()), (&edited(&once, "fox", "fax"), draft.replacen("fox", "fax", 1))] {
            let got: Vec<_> = blocks(doc).iter().map(|t| t.replace('\n', " ")).collect();
            assert_eq!(got, [want.replace('\n', " ").as_str(), "Bravo after."], "{name}");
            // Five rows 12 pt apart: the added one took the space above the next paragraph.
            let down: Vec<_> = steps(doc).into_iter().filter(|step| *step > 0.5).collect();
            assert!(close(&down, &[12.0; 4]), "{name}: {down:?}");
            tagged_text(doc);
        }
    }
}
