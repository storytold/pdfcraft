//! Structure elements whose marked-content reference (`/MCR`) names one of the page's own content
//! streams in `/Stm` (#10934): cleaned with the text they describe, as those without `/Stm` are.

use std::sync::Arc;

use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style, add_annotation, rect_quad};
use pdfcraft_cos::{Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_redact::apply;
use pdfcraft_redact::sanitize::{Hidden, remove_hidden};
use pdfcraft_testkit::{Pdf, stream_obj};

const FONT: &[u8] = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>";
/// Around the word of MCID 0 and nothing else.
const AREA: [f64; 4] = [5.0, 195.0, 90.0, 212.0];

/// Two pages with the same `/Contents`. Object 5 shows a word as MCID 0 in text render mode `mode`,
/// object 6 "Public" as MCID 1; object 7 is only a reference to object 5. Elements 12 (page 1) and
/// 14 (page 2) own MCID 0 and describe it under all four keys, element 13 owns MCID 1 on page 1.
/// The references to MCID 0 name `stm`, the one to MCID 1 names object 6.
fn tagged(contents: &str, mode: u8, stm: &str) -> Vec<u8> {
    let page = format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {contents} /Resources << /Font << /F1 8 0 R >> >> >>");
    let element = |page: u8, texts: &str, stm: &str, mcid: u8| {
        format!("<< /S /P /P 11 0 R /Pg {page} 0 R {texts} /K << /Type /MCR /Pg {page} 0 R /Stm {stm} /MCID {mcid} >> >>").into_bytes()
    };
    Pdf::new()
        .objs(vec![
            b"<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 10 0 R /MarkInfo << /Marked true >> >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            page.clone().into_bytes(),
            page.into_bytes(),
            stream_obj("", format!("/P <</MCID 0>> BDC BT /F1 10 Tf {mode} Tr 10 200 Td (SECRET) Tj ET EMC")),
            stream_obj("", "/P <</MCID 1>> BDC BT /F1 10 Tf 0 Tr 10 100 Td (Public) Tj ET EMC"),
            b"5 0 R".to_vec(),
            FONT.to_vec(),
            b"[6 0 R 5 0 R]".to_vec(),
            b"<< /Type /StructTreeRoot /K 11 0 R >>".to_vec(),
            b"<< /S /Document /P 10 0 R /K [12 0 R 13 0 R 14 0 R] >>".to_vec(),
            element(3, "/ActualText (LEAK_ACTUAL) /Alt (LEAK_ALT) /T (LEAK_TITLE) /E (LEAK_EXPANSION)", stm, 0),
            element(3, "/ActualText (Public)", "6 0 R", 1),
            element(4, "/ActualText (PAGE_TWO)", stm, 0),
        ])
        .build()
}

fn open(bytes: Vec<u8>) -> Document {
    Document::open(Arc::new(bytes)).unwrap()
}

fn mark_first_page(doc: &mut Document) {
    let shape = Shape::Redact { quads: vec![rect_quad(AREA)], overlay: String::new(), look: Default::default() };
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

/// However `/Contents` gives the stream. The elements of an unmarked word, and of the same word on
/// a page that shares the stream and isn't marked, keep theirs.
#[test]
fn an_element_naming_the_pages_own_stream_loses_the_descriptions_of_redacted_text() {
    for (contents, stm) in [
        ("5 0 R", "5 0 R"),
        ("[6 0 R 5 0 R]", "5 0 R"),
        ("9 0 R", "5 0 R"),
        // Through an object that is only a reference to the stream, named at either end.
        ("7 0 R", "5 0 R"),
        ("[6 0 R 7 0 R]", "7 0 R"),
    ] {
        let mut doc = open(tagged(contents, 0, stm));
        assert_eq!(left(&doc).len(), 4, "the fixture must carry the descriptions");
        mark_first_page(&mut doc);
        assert!(apply(&mut doc, None).unwrap().glyphs > 0);
        let at = format!("/Contents {contents}, /Stm {stm}");
        assert!(left(&doc).is_empty(), "{at}: {:?} left in the saved file", left(&doc));
        assert!(describes(&doc, 13), "{at}: the unmarked word lost its description");
        assert!(describes(&doc, 14), "{at}: the unmarked page's word lost its description");
    }
}

/// A repaired file reads one object under two generations (#1143), and `/Stm` may give the other.
#[test]
fn an_element_naming_the_pages_stream_under_its_other_accepted_generation_is_cleaned() {
    let bytes = tagged("5 0 R", 0, "5 1 R");
    let at = bytes.windows(8).position(|w| w == b"\n5 0 obj").unwrap();
    let mut doc = open([&bytes[..at], b"\n5 1 obj", &bytes[at + 8..]].concat());
    assert_eq!(doc.accepted_generations(5).len(), 2);
    mark_first_page(&mut doc);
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
