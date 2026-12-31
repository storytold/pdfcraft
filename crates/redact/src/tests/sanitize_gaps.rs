//! Hidden information that the removal categories must reach: template pages, the embedded
//! assets of multimedia annotations, and an XFA form's scripts and datasets.

use super::*;
use crate::sanitize::sanitize;

/// The bytes a full save writes for `doc`, with its streams and dictionaries as they are written.
fn saved_bytes(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions { object_streams: false, ..SaveOptions::default() }).unwrap()
}

/// A hidden template page (`/Names /Templates`) is not one of the document's pages, but it still
/// holds its content: full removal (Sanitize Document) takes it out of the saved file.
#[test]
fn a_hidden_template_page_goes_with_sanitize() {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Templates << /Names [(t) 5 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>".to_vec(),
        stream("", b"BT ET"),
        b"<< /Type /Page /MediaBox [0 0 300 300] /Contents 6 0 R >>".to_vec(),
        stream("", b"BT /F1 10 Tf 10 100 Td (TEMPLATE-SECRET) Tj ET"),
    ];
    let mut doc = pdf(objs);
    assert!(saved_bytes(&doc).windows(15).any(|w| w == b"TEMPLATE-SECRET"), "the template page is in the file before");
    sanitize(&mut doc).unwrap();
    let bytes = saved_bytes(&doc);
    assert!(!bytes.windows(15).any(|w| w == b"TEMPLATE-SECRET"), "the hidden template page survived sanitize");
    Document::open(Arc::new(bytes)).expect("the sanitized file reads back");
}
