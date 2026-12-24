//! A page edited, then redacted, whose tags name the content stream the edit replaced (#10953).
//! Each test edits with the crate the app edits with, and reads the saved bytes back.

use std::sync::Arc;

use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style, add_annotation, rect_quad};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_edit::{BlockStyle, ConvertColours, EditError, ObjectKind, ObjectTarget};
use pdfcraft_redact::sanitize::{Hidden, remove_hidden};
use pdfcraft_redact::{RedactError, apply};
use pdfcraft_testkit::{Pdf, stream_obj};

const SECRET: &str = "ALPHASECRET";
/// Around the line [`line`] draws at 600.
const AREA: [f64; 4] = [60.0, 590.0, 400.0, 630.0];
/// The object number of the first content stream of [`tagged`]; its pages come after the last.
const FIRST_STREAM: usize = 5;

/// `text` as marked content `mcid`, at height `y`.
fn line(mcid: usize, y: u32, text: &str) -> String {
    format!("/P << /MCID {mcid} >> BDC BT /F1 24 Tf 72 {y} Td ({text}) Tj ET EMC\n")
}

/// Where the page of a marked-content reference is given.
#[derive(Clone, Copy, Debug)]
enum Pg {
    Reference,
    Element,
    /// Nowhere: the reference can't be told from one for a redacted page.
    Missing,
}

/// A tagged document of `streams` (dictionary entries and content) and `pages` (the streams each
/// lists in `/Contents`; the first stream is their `/Fm` if it is a form), with an element for each of `tags`: a page, and the stream and MCID its
/// marked-content reference names.
fn tagged(streams: &[(&str, String)], pages: &[&[usize]], tags: &[(usize, usize, usize)], pg: Pg) -> Document {
    let first_page = FIRST_STREAM + streams.len();
    let first_element = first_page + pages.len();
    let refs = |first: usize, n: usize| (first..first + n).map(|i| format!("{i} 0 R")).collect::<Vec<_>>().join(" ");
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 4 0 R >>")
        .obj(format!("<< /Type /Pages /Kids [{}] /Count {} >>", refs(first_page, pages.len()), pages.len()))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")
        .obj(format!("<< /Type /StructTreeRoot /K [{}] >>", refs(first_element, tags.len())))
        .objs(streams.iter().map(|(dict, data)| stream_obj(dict, data)));
    let form = if streams[0].0.contains("/Form") { format!("/XObject << /Fm {FIRST_STREAM} 0 R >>") } else { String::new() };
    for contents in pages {
        let contents: Vec<_> = contents.iter().map(|s| format!("{} 0 R", FIRST_STREAM + s)).collect();
        pdf = pdf.obj(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [{}] /Resources << /Font << /F1 3 0 R >> {form} >> >>",
            contents.join(" ")
        ));
    }
    for (page, stream, mcid) in tags {
        let page = format!("/Pg {} 0 R", first_page + page);
        let (element, reference) = match pg {
            Pg::Reference => ("", page.as_str()),
            Pg::Element => (page.as_str(), ""),
            Pg::Missing => ("", ""),
        };
        let stream = FIRST_STREAM + stream;
        pdf = pdf.obj(format!("<< /S /P /P 4 0 R {element} /K << /Type /MCR {reference} /Stm {stream} 0 R /MCID {mcid} >> >>"));
    }
    Document::open(Arc::new(pdf.build())).unwrap()
}

fn mark(doc: &mut Document, page: usize) {
    let shape = Shape::Redact { quads: vec![rect_quad(AREA)], overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    add_annotation(doc, &NewAnnotation { page, shape, style, contents: String::new(), author: "Synthetic test".into() }, &Meta::default()).unwrap();
}

fn saved(doc: &Document) -> Document {
    Document::open(Arc::new(write_full(doc, &SaveOptions::default()).unwrap())).unwrap()
}

/// How many streams of the file `doc` is saved as hold `text`.
fn streams_holding(doc: &Document, text: &str) -> usize {
    let doc = saved(doc);
    let holds = |o: &Object| matches!(o, Object::Stream(s) if String::from_utf8_lossy(&s.decoded().unwrap_or_default()).contains(text));
    doc.object_numbers().into_iter().filter(|&num| holds(&doc.try_get(num).unwrap())).count()
}

/// Whether page `page` draws `text`. An edit may write a string in another form than the file had.
fn shows(doc: &Document, page: usize, text: &str) -> bool {
    pdfcraft_edit::text_lines(doc, page).unwrap().iter().any(|l| l.text.contains(text))
}

/// The marked-content reference of each element, in order: none for one whose content a mark took
/// whole, if Apply dropped it.
fn references(doc: &Document) -> Vec<Option<Dict>> {
    let root = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"StructTreeRoot").unwrap();
    let elements = doc.get(root).as_dict().unwrap().get(b"K").unwrap().as_array().unwrap().clone();
    let reference = |e: &Object| doc.resolve(doc.resolve(e).as_dict().unwrap().get(b"K")?).as_dict().cloned();
    elements.iter().map(reference).collect()
}

/// Whether every reference names a stream that holds [`SECRET`] and that the first page, whose
/// references they are, no longer lists.
fn names_old_content(doc: &Document) -> bool {
    let page = pdfcraft_model::pages(doc).swap_remove(0);
    let listed = page.dict.get(b"Contents").unwrap();
    let listed = doc.resolve(listed).as_array().cloned().unwrap_or(vec![listed.clone()]);
    references(doc).iter().map(|m| m.as_ref().unwrap().get(b"Stm").unwrap()).all(|stm| {
        let holds = matches!(&*doc.resolve(stm), Object::Stream(s) if String::from_utf8_lossy(&s.decoded().unwrap()).contains(SECRET));
        holds && !listed.contains(stm)
    })
}

/// Changes the first line of `page`, as Replace text does.
fn replace(doc: &mut Document, page: usize, text: &str) {
    pdfcraft_edit::replace_line(doc, page, 0, text).unwrap();
}

/// Every kind of edit that writes a page's content again keeps the old stream named by the tags.
#[test]
fn a_redacted_word_leaves_the_content_an_earlier_edit_replaced() {
    type Edit = fn(&mut Document) -> Result<(), EditError>;
    let edits: [(&str, Edit); 6] = [
        ("replace a line", |d| pdfcraft_edit::replace_line(d, 0, 0, "KEEPNEW").map(drop)),
        ("delete a paragraph", |d| pdfcraft_edit::replace_block(d, 0, 0, "").map(drop)),
        ("clear a paragraph", |d| pdfcraft_edit::clear_block(d, 0, 0)),
        ("restyle a paragraph", |d| pdfcraft_edit::rewrite_block(d, 0, 0, None, &BlockStyle { size: Some(18.0), ..BlockStyle::default() }).map(drop)),
        ("move a paragraph", |d| pdfcraft_edit::move_objects(d, 0, &[ObjectTarget { kind: ObjectKind::Text, index: 0 }], [5.0, 5.0])),
        ("convert colours", |d| pdfcraft_edit::convert_colours(d, &[0], &ConvertColours::default(), &mut |_, _, _| None).map(drop)),
    ];
    let content = format!("1 0 0 rg\n{}{}{}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET), line(2, 500, "KEEPEND"));
    let mut leaks = Vec::new();
    for (name, edit) in edits {
        for reopened in [false, true] {
            for pg in [Pg::Reference, Pg::Element, Pg::Missing] {
                let case = format!("{name}, reopened: {reopened}, page given by: {pg:?}");
                let mut doc = tagged(&[("", content.clone())], &[&[0]], &[(0, 0, 0), (0, 0, 1), (0, 0, 2)], pg);
                edit(&mut doc).unwrap();
                if reopened {
                    doc = saved(&doc);
                }
                assert!(names_old_content(&doc), "{case}: the tags name a stream the page no longer lists");
                mark(&mut doc, 0);
                apply(&mut doc, None).unwrap();
                if streams_holding(&doc, SECRET) > 0 {
                    leaks.push(case);
                    continue;
                }
                assert!(shows(&saved(&doc), 0, "KEEPEND"), "{case}: the page lost text no mark covers");
                assert!(references(&doc).iter().flatten().all(|m| !m.contains(b"Stm")), "{case}: a reference still names an old stream");
            }
        }
    }
    assert!(leaks.is_empty(), "the redacted word is still in the saved file: {leaks:#?}");
}

/// The tag that says whose content the old stream was may go with the word, and something else can
/// still name the stream.
#[test]
fn an_old_stream_a_private_key_names_too_leaves() {
    let streams = [("", format!("{}{}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET)))];
    let mut doc = tagged(&streams, &[&[0]], &[(0, 0, 1)], Pg::Reference);
    replace(&mut doc, 0, "KEEPNEW");
    let old = references(&doc)[0].as_ref().unwrap().get(b"Stm").unwrap().clone();
    doc.update_dict(doc.root().unwrap(), |d| d.set(b"Private".to_vec(), old)).unwrap();
    mark(&mut doc, 0);
    apply(&mut doc, None).unwrap();
    assert_eq!(streams_holding(&doc, SECRET), 0);
}

/// Two streams, each replaced by an edit of its own.
#[test]
fn every_old_stream_the_tags_name_leaves() {
    let streams = [("", line(0, 700, "KEEPTOP")), ("", format!("{}{}", line(1, 600, SECRET), line(2, 500, "KEEPEND")))];
    let mut doc = tagged(&streams, &[&[0, 1]], &[(0, 0, 0), (0, 1, 1), (0, 1, 2)], Pg::Reference);
    replace(&mut doc, 0, "FIRSTNEW");
    pdfcraft_edit::replace_line(&mut doc, 0, 2, "LASTNEW").unwrap();
    mark(&mut doc, 0);
    apply(&mut doc, None).unwrap();
    for gone in [SECRET, "KEEPTOP", "KEEPEND"] {
        assert_eq!(streams_holding(&doc, gone), 0, "{gone} is still in an old stream");
    }
}

/// The old stream of a page that isn't redacted stays, and so do the tags naming it.
#[test]
fn an_unmarked_pages_tags_and_old_stream_are_left_alone() {
    let streams = [("", format!("{}{}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET))), ("", line(0, 700, "OTHERPAGE"))];
    for pg in [Pg::Reference, Pg::Element] {
        let mut doc = tagged(&streams, &[&[0], &[1]], &[(0, 0, 1), (1, 1, 0)], pg);
        replace(&mut doc, 0, "KEEPNEW");
        replace(&mut doc, 1, "OTHERNEW");
        let before = references(&doc);
        mark(&mut doc, 0);
        apply(&mut doc, None).unwrap();
        assert_eq!(streams_holding(&doc, SECRET), 0);
        let after = references(&doc);
        assert!(after[0].as_ref().is_none_or(|m| !m.contains(b"Stm")));
        assert_eq!(after[1], before[1], "{pg:?}");
        assert_eq!(streams_holding(&doc, "OTHERPAGE"), 1, "{pg:?}: the unmarked page's old stream");
    }
}

/// Both pages drew the old stream and no page does now: it goes, though a tag of the page that
/// isn't redacted names it too.
#[test]
fn an_old_stream_two_pages_shared_leaves_when_neither_draws_it() {
    let streams = [("", format!("{}{}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET)))];
    let mut doc = tagged(&streams, &[&[0], &[0]], &[(0, 0, 1), (1, 0, 1)], Pg::Reference);
    replace(&mut doc, 0, "KEEPNEW");
    pdfcraft_edit::replace_line(&mut doc, 1, 1, "OTHERNEW").unwrap();
    mark(&mut doc, 0);
    apply(&mut doc, None).unwrap();
    assert_eq!(streams_holding(&doc, SECRET), 0);
    assert!(shows(&saved(&doc), 1, "OTHERNEW"));
}

/// The page that isn't redacted still draws the stream the other page's edit replaced.
#[test]
fn an_old_stream_another_page_still_draws_stays() {
    let streams = [("", format!("{}{}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET)))];
    let mut doc = tagged(&streams, &[&[0], &[0]], &[(0, 0, 1), (1, 0, 1)], Pg::Reference);
    replace(&mut doc, 0, "KEEPNEW");
    let before = references(&doc);
    mark(&mut doc, 0);
    apply(&mut doc, None).unwrap();
    assert!(!shows(&saved(&doc), 0, SECRET));
    assert!(shows(&saved(&doc), 1, SECRET), "the unmarked page lost text it draws");
    assert_eq!(references(&doc)[1], before[1], "the unmarked page's tag");
}

/// `/Stm` is meant for a form, which is no page's old content, drawn or not.
#[test]
fn a_form_a_tag_names_stays() {
    for drawn in [true, false] {
        let form = ("/Type /XObject /Subtype /Form /BBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >>", line(0, 400, "FORMTEXT"));
        let draw = if drawn { "/Fm Do\n" } else { "" };
        let page = ("", format!("{}{}{draw}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET)));
        let mut doc = tagged(&[form, page], &[&[1]], &[(0, 1, 1), (0, 0, 0)], Pg::Reference);
        replace(&mut doc, 0, "KEEPNEW");
        let before = references(&doc);
        mark(&mut doc, 0);
        apply(&mut doc, None).unwrap();
        assert_eq!(streams_holding(&doc, SECRET), 0, "drawn: {drawn}");
        assert_eq!(references(&doc)[1], before[1], "drawn: {drawn}: the tag of the form");
        assert_eq!(streams_holding(&doc, "FORMTEXT"), 1, "drawn: {drawn}: the form");
    }
}

/// The old stream is also a glyph procedure of a Type 3 font the page selects, and what a font's
/// glyphs show isn't followed: refused, as for a stream Apply replaces itself, and nothing changes.
#[test]
fn an_old_stream_that_is_also_a_glyph_refuses_the_redaction() {
    let streams = [("", format!("{}{}", line(0, 700, "KEEPTOP"), line(1, 600, SECRET)))];
    let mut doc = tagged(&streams, &[&[0]], &[(0, 0, 1)], Pg::Reference);
    let old = Object::Ref(ObjRef::new(u32::try_from(FIRST_STREAM).unwrap(), 0));
    replace(&mut doc, 0, "KEEPNEW");
    let dict = |entries: Vec<(&str, Object)>| Object::Dict(entries.into_iter().map(|(k, v)| (k.as_bytes().to_vec(), v)).collect());
    let numbers = |n: &[i64]| Object::Array(n.iter().map(|n| Object::Int(*n)).collect());
    let font = doc.add(dict(vec![
        ("Type", Object::name("Font")),
        ("Subtype", Object::name("Type3")),
        ("FontBBox", numbers(&[0, 0, 1000, 1000])),
        ("FontMatrix", Object::Array(["0.001", "0", "0", "0.001", "0", "0"].iter().map(|n| Object::Real(n.parse().unwrap())).collect())),
        ("FirstChar", Object::Int(65)),
        ("LastChar", Object::Int(65)),
        ("Widths", numbers(&[500])),
        ("Encoding", dict(vec![("Differences", Object::Array(vec![Object::Int(65), Object::name("A")]))])),
        ("CharProcs", dict(vec![("A", old)])),
    ]));
    let select = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(Dict::new(), b"BT /T3 10 Tf 500 100 Td (A) Tj ET\n")));
    let page = pdfcraft_model::pages(&doc).swap_remove(0);
    let first = page.dict.get(b"Contents").unwrap().clone();
    let first = first.as_array().cloned().unwrap_or(vec![first]);
    let fonts = dict(vec![("F1", Object::Ref(ObjRef::new(3, 0))), ("T3", Object::Ref(font))]);
    doc.update_dict(page.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Array(first.into_iter().chain([Object::Ref(select)]).collect()));
        d.set(b"Resources".to_vec(), dict(vec![("Font", fonts)]));
    })
    .unwrap();
    mark(&mut doc, 0);
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let error = apply(&mut doc, None).unwrap_err();
    assert!(matches!(error, RedactError::Refused(_)), "{error}");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

/// Removing hidden text writes the page's content again too, and the tags name the old stream.
#[test]
fn hidden_text_leaves_the_content_its_removal_replaced() {
    let hidden = line(1, 600, SECRET).replace("BT", "BT 3 Tr");
    let streams = [("", format!("{}{hidden}{}", line(0, 700, "KEEPTOP"), line(2, 500, "0 Tr")))];
    for edited in [false, true] {
        let mut doc = tagged(&streams, &[&[0]], &[(0, 0, 0), (0, 0, 1)], Pg::Reference);
        if edited {
            replace(&mut doc, 0, "KEEPNEW");
        }
        remove_hidden(&mut doc, &[Hidden::HiddenText]).unwrap();
        assert_eq!(streams_holding(&doc, SECRET), 0, "edited first: {edited}");
        assert!(shows(&saved(&doc), 0, "KEEP"), "edited first: {edited}");
    }
}
