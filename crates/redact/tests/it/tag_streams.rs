//! Structure elements whose marked-content reference (`/MCR`) names one of the page's own content
//! streams in `/Stm` (#10934): cleaned with the text they describe, as those without `/Stm` are.

use std::sync::Arc;

use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style, add_annotation, rect_quad};
use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_edit::{replace_line, text_lines};
use pdfcraft_redact::sanitize::{Hidden, remove_hidden};
use pdfcraft_redact::{RedactError, apply};
use pdfcraft_testkit::{Pdf, stream_obj};

const FONT: &[u8] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
/// Around the word of MCID 0 and nothing else.
const AREA: [f64; 4] = [5.0, 195.0, 90.0, 212.0];
/// Around the word of MCID 2 and nothing else.
const OTHER_AREA: [f64; 4] = [5.0, 145.0, 90.0, 162.0];

/// Two pages with the same `/Contents`. Object 5 shows a word as MCID 0 in text render mode `mode`
/// and another as MCID 2, object 6 "Public" as MCID 1; object 7 is only a reference to object 5.
/// Object 16 shows what object 5 does and says it is a form; object 17 is only a reference to it.
/// Elements 12 (page 1) and 14 (page 2) own MCID 0, the first describing it under all four keys,
/// and element 13 owns MCID 1 on page 1. Their references name `stm`, or object 6 for MCID 1.
/// Element 18 owns MCID 0 of the form 15, on page 1. Objects 20 to 51 are each only a reference to
/// the next, and the last to object 16: the longest chain `Document::resolve` follows to its end.
fn tagged(contents: &str, mode: u8, stm: &str) -> Vec<u8> {
    tagged_with(contents, mode, stm, "")
}

/// [`tagged`], with the element `in_place` written into the document element's `/K`. Object 5 ends
/// with MCID 3, a sequence with nothing in it.
fn tagged_with(contents: &str, mode: u8, stm: &str, in_place: &str) -> Vec<u8> {
    let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {contents} /Resources << /Font << /F1 8 0 R >> >> >>");
    let element = |page: u8, texts: &str, stm: &str, mcid: u8| {
        format!("<< /S /P /P 11 0 R /Pg {page} 0 R {texts} /K << /Type /MCR /Pg {page} 0 R /Stm {stm} /MCID {mcid} >> >>").into_bytes()
    };
    let words = format!(
        "/P <</MCID 0>> BDC BT /F1 10 Tf {mode} Tr 10 200 Td (SECRET) Tj ET EMC /P <</MCID 2>> BDC BT /F1 10 Tf 0 Tr 10 150 Td (Other) Tj ET EMC /P <</MCID 3>> BDC EMC"
    );
    let chain = (20..=51).map(|n| format!("{} 0 R", if n == 51 { 16 } else { n + 1 }).into_bytes());
    Pdf::new()
        .objs(vec![
            b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R /MarkInfo << /Marked true >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page.clone().into_bytes(),
            page.into_bytes(),
            stream_obj("", &words),
            stream_obj("", "/P <</MCID 1>> BDC BT /F1 10 Tf 0 Tr 10 100 Td (Public) Tj ET EMC"),
            b"5 0 R".to_vec(),
            FONT.to_vec(),
            b"[6 0 R 5 0 R]".to_vec(),
            b"<< /Type /StructTreeRoot /K 11 0 R >>".to_vec(),
            format!("<< /S /Document /P 10 0 R /K [12 0 R 13 0 R 14 0 R 18 0 R {in_place}] >>").into_bytes(),
            element(3, "/ActualText (LEAK_ACTUAL) /Alt (LEAK_ALT) /T (LEAK_TITLE) /E (LEAK_EXPANSION)", stm, 0),
            element(3, "/ActualText (Public)", "6 0 R", 1),
            element(4, "/ActualText (PAGE_TWO)", stm, 0),
            stream_obj("/Type /XObject /Subtype 19 0 R /BBox [0 0 300 300]", "/P <</MCID 0>> BDC EMC"),
            stream_obj("/Type /XObject /Subtype /Form /BBox [0 0 300 300]", &words),
            b"16 0 R".to_vec(),
            element(3, "/ActualText (IN_A_FORM)", "15 0 R", 0),
            b"/Form".to_vec(),
        ])
        .objs(chain)
        .build()
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(Arc::new(bytes)).unwrap()
}

fn mark_first_page(doc: &mut Document, area: [f64; 4]) {
    let shape = Shape::Redact { quads: vec![rect_quad(area)], overlay: String::new(), look: Default::default() };
    let style = Style::default_for(&shape);
    add_annotation(doc, &NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Synthetic test".into() }, &Meta::default())
        .unwrap();
}

/// The descriptions a full save still holds, in its bytes or in a decoded stream (an object stream
/// included).
fn left(doc: &Document) -> Vec<&'static str> {
    let bytes = write_full(doc, &SaveOptions::default()).unwrap();
    let mut held = vec![bytes.clone()];
    held.extend(open(bytes).scan_objects().filter_map(|(_, o)| match &*o {
        Object::Stream(s) => Some(s.decoded().unwrap()),
        _ => None,
    }));
    ["LEAK_ACTUAL", "LEAK_ALT", "LEAK_TITLE", "LEAK_EXPANSION"]
        .into_iter()
        .filter(|text| held.iter().any(|data| data.windows(text.len()).any(|w| w == text.as_bytes())))
        .collect()
}

fn describes(doc: &Document, element: u32) -> bool {
    doc.get(ObjRef::new(element, 0)).as_dict().unwrap().contains(b"ActualText")
}

/// However `/Contents` gives the stream, and also when `/Stm` names one the page doesn't draw: what
/// an edit that replaced the page's content leaves behind. The elements of an unmarked word, of the
/// same word on a page that shares the stream and isn't marked, and of the same MCID in a form keep
/// theirs.
#[test]
fn an_element_naming_the_pages_own_stream_loses_the_descriptions_of_redacted_text() {
    for (contents, stm) in [
        ("5 0 R", "5 0 R"),
        ("[6 0 R 5 0 R]", "5 0 R"),
        ("9 0 R", "5 0 R"),
        // Through an object that is only a reference to the stream, named at either end.
        ("7 0 R", "5 0 R"),
        ("[6 0 R 7 0 R]", "7 0 R"),
        ("5 0 R", "7 0 R"),
        // A content stream that says it is a form is still the page's own.
        ("16 0 R", "17 0 R"),
        ("20 0 R", "16 0 R"),
        // Another stream, and an object the file doesn't have.
        ("5 0 R", "6 0 R"),
        ("5 0 R", "99 0 R"),
    ] {
        let mut doc = open(tagged(contents, 0, stm));
        assert_eq!(left(&doc).len(), 4, "the fixture must carry the descriptions");
        mark_first_page(&mut doc, AREA);
        assert!(apply(&mut doc, None).unwrap().glyphs > 0);
        let at = format!("/Contents {contents}, /Stm {stm}");
        assert!(left(&doc).is_empty(), "{at}: {:?} left in the saved file", left(&doc));
        assert!(describes(&doc, 13), "{at}: the unmarked word lost its description");
        assert!(describes(&doc, 14), "{at}: the unmarked page's word lost its description");
        assert!(describes(&doc, 18), "{at}: the form's content lost its description");
    }
}

/// The first redaction gives the page a new stream, and the element of a word it left still names
/// the old one. A second redaction, of that word, cleans it all the same.
#[test]
fn a_second_redaction_cleans_an_element_naming_the_stream_the_first_replaced() {
    let mut doc = open(tagged("5 0 R", 0, "5 0 R"));
    mark_first_page(&mut doc, OTHER_AREA);
    apply(&mut doc, None).unwrap();
    assert_eq!(left(&doc).len(), 4, "the first redaction isn't of the described word");
    mark_first_page(&mut doc, AREA);
    apply(&mut doc, None).unwrap();
    assert!(left(&doc).is_empty(), "{:?} left in the saved file", left(&doc));
}

/// Editing a line gives the page a new stream too, and changes no `/Stm`.
#[test]
fn redacting_after_a_text_edit_cleans_an_element_naming_the_stream_the_edit_replaced() {
    let mut doc = open(tagged("5 0 R", 0, "5 0 R"));
    let line = text_lines(&doc, 0).unwrap().iter().position(|l| l.text == "Other").unwrap();
    replace_line(&mut doc, 0, line, "Edited").unwrap();
    assert_eq!(left(&doc).len(), 4, "the edit isn't of the described word");
    mark_first_page(&mut doc, AREA);
    apply(&mut doc, None).unwrap();
    assert!(left(&doc).is_empty(), "{:?} left in the saved file", left(&doc));
}

/// A repaired file reads one object under two generations (#1143), and `/Stm` may give the other.
#[test]
fn an_element_naming_the_pages_stream_under_its_other_accepted_generation_is_cleaned() {
    let bytes = tagged("5 0 R", 0, "5 1 R");
    let at = bytes.windows(8).position(|w| w == b"\n5 0 obj").unwrap();
    let mut doc = open([&bytes[..at], b"\n5 1 obj", &bytes[at + 8..]].concat());
    assert_eq!(doc.accepted_generations(5).len(), 2);
    mark_first_page(&mut doc, AREA);
    apply(&mut doc, None).unwrap();
    assert!(left(&doc).is_empty(), "{:?} left in the saved file", left(&doc));
}

/// Remove Hidden Information takes invisible text off the page the same way.
#[test]
fn removing_hidden_text_cleans_an_element_naming_the_pages_own_stream() {
    let mut doc = open(tagged("[6 0 R 5 0 R]", 3, "5 0 R"));
    let done = remove_hidden(&mut doc, &[Hidden::HiddenText]).unwrap();
    assert!(done.iter().any(|&(kind, n)| kind == Hidden::HiddenText && n > 0), "{done:?}");
    assert!(left(&doc).is_empty(), "{:?} left in the saved file", left(&doc));
    assert!(describes(&doc, 13), "the visible word lost its description");
}

/// An element written in place can't be changed, so one that owns removed content refuses the
/// redaction, with `/Stm` or without. One whose own content was empty before it owns none.
#[test]
fn an_element_written_in_place_refuses_the_redaction_only_when_its_own_content_changed() {
    for stm in ["", "/Stm 5 0 R"] {
        let redact = |mcid: u8| {
            let element = format!("<< /S /P /P 11 0 R /K << /Type /MCR /Pg 3 0 R {stm} /MCID {mcid} >> >>");
            let mut doc = open(tagged_with("5 0 R", 0, "5 0 R", &element));
            mark_first_page(&mut doc, AREA);
            apply(&mut doc, None).map(|_| left(&doc))
        };
        assert!(matches!(redact(0), Err(RedactError::Tags)), "{stm}: it owns the redacted word");
        assert!(redact(3).unwrap().is_empty(), "{stm}: its content was empty before");
    }
}
