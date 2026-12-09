use std::sync::Arc;

use pdfcraft_cos::{Document, Object, SaveOptions, write_incremental};

use crate::EditError;
use crate::transform_page_content;

/// A document whose objects are given in order, like the PDF bytes they stand for.
fn document(objs: Vec<Vec<u8>>) -> Document {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Document::open(Arc::new(out)).expect("opens")
}

/// Save incrementally and reopen, so every check runs against what a reader would see.
fn reopen(doc: &Document) -> Document {
    let bytes = write_incremental(doc, &SaveOptions::default()).expect("writes");
    Document::open(Arc::new(bytes)).expect("reopens")
}

/// The decoded content streams of a page, in drawing order.
fn streams(doc: &Document, page: usize) -> Vec<String> {
    let p = pdfcraft_model::pages(doc).swap_remove(page);
    let refs: Vec<Object> = match p.dict.get(b"Contents") {
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            other => vec![other.clone()],
        },
        None => Vec::new(),
    };
    refs.iter()
        .filter_map(|o| match &*doc.resolve(o) {
            Object::Stream(s) => s.decoded().ok(),
            _ => None,
        })
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

/// The `/Rect` of the first annotation on page 0.
fn annotation_rect(doc: &Document) -> Vec<f64> {
    let p = pdfcraft_model::pages(doc).swap_remove(0);
    let list = p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let d = doc.resolve(&list[0]);
    d.as_dict().expect("a dictionary").get(b"Rect").expect("a /Rect").as_array().expect("an array").iter().map(|o| o.as_f64().expect("a number")).collect()
}

/// A one-page document drawing `body` and holding the annotation `annot`.
fn drawing_page(body: &str, annot: &str) -> Document {
    document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 4 0 R >> >> /Annots [6 0 R] >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
        annot.as_bytes().to_vec(),
    ])
}

#[test]
fn a_quarter_turn_wraps_the_page_and_its_comment() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] /C [1 0 0] >>");
    assert!(transform_page_content(&mut doc, 0, [0.0, 1.0, -1.0, 0.0, 0.0, 0.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s.len(), 1, "{s:?}");
    assert!(s[0].starts_with("q\n0 1 -1 0 0 0 cm\n"), "{:?}", s[0]);
    assert!(s[0].trim_end().ends_with('Q'), "{:?}", s[0]);
    // What the page displays changes; what it is does not.
    assert_eq!(pdfcraft_model::pages(&doc)[0].crop(&doc), [0.0, 0.0, 200.0, 300.0]);
    assert_eq!(annotation_rect(&doc), [-60.0, 10.0, -10.0, 60.0]);
}

#[test]
fn a_page_with_nothing_to_wrap_is_left_alone() {
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R >>".to_vec(),
    ]);
    assert!(!doc.is_modified());
    assert!(!transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).unwrap());
    assert!(!doc.is_modified(), "the page has no content, so nothing is written");
}

#[test]
fn the_wrapper_opens_in_the_first_stream_and_closes_in_the_last() {
    let body = ["BT /F1 18 Tf 20 220 Td (One) Tj ET", "BT /F1 18 Tf 20 40 Td (Two) Tj ET"];
    let mut doc = document(vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents [5 0 R 6 0 R] /Resources << /Font << /F1 4 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", body[0].len(), body[0]).into_bytes(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", body[1].len(), body[1]).into_bytes(),
    ]);
    assert!(transform_page_content(&mut doc, 0, [1.0, 0.0, 0.0, 1.0, 10.0, 20.0]).unwrap());
    let doc = reopen(&doc);
    let s = streams(&doc, 0);
    assert_eq!(s.len(), 2, "{s:?}");
    assert!(s[0].starts_with("q\n1 0 0 1 10 20 cm\n"), "{:?}", s[0]);
    assert!(!s[0].trim_end().ends_with('Q'), "the restore goes in the last stream: {:?}", s[0]);
    assert!(s[1].trim_end().ends_with('Q'), "{:?}", s[1]);
    assert!(!s[1].starts_with('q'), "the matrix is opened once: {:?}", s[1]);
}

#[test]
fn a_matrix_that_places_nothing_is_refused() {
    let mut doc = drawing_page("BT /F1 24 Tf 20 150 Td (Page 1) Tj ET", "<< /Type /Annot /Subtype /Square /Rect [10 10 60 60] >>");
    for m in [[0.0; 6], [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0], [1.0, 0.0, 0.0, f64::INFINITY, 0.0, 0.0]] {
        assert!(matches!(transform_page_content(&mut doc, 0, m), Err(EditError::Invalid(_))), "{m:?}");
    }
    assert!(!doc.is_modified(), "a refused matrix writes nothing");
}
