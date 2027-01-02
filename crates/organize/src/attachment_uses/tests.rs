use std::sync::Arc;

use pdfcraft_cos::Document;

use super::uses_within;
use crate::add_attachment;

const ONE_PAGE: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";

#[test]
fn a_document_with_more_objects_than_the_cap_is_refused_not_passed() {
    let mut doc = Document::open(Arc::new(ONE_PAGE.to_vec())).unwrap();
    add_attachment(&mut doc, "note.txt", b"bytes", None, None, None).unwrap();
    assert_eq!(uses_within(&doc, "note.txt", 1_000).unwrap(), []);
    let why = uses_within(&doc, "note.txt", 3).unwrap_err().to_string();
    assert!(why.contains("could not check") && why.contains("too many objects"), "{why}");
}
