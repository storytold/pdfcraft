//! Web viewing: a linearized save is a full rewrite that reopens as the same document, and
//! later saves do not claim to be linearized.

use std::sync::Arc;

use crate::tests::{fixture, pdf_of, protected, signed_field_named};
use crate::{DocId, Edit, EditError, Session, export};

/// The length a linearized file declares in its first object (`/L`, ISO 32000-2 F.3.3), when the
/// first 1024 bytes hold a linearization dictionary.
fn declared_length(bytes: &[u8]) -> Option<usize> {
    let head = &bytes[..bytes.len().min(1024)];
    let at = head.windows(11).position(|w| w == b"/Linearized")?;
    let rest = &head[at..];
    let l = rest.windows(3).position(|w| w == b"/L ")?;
    let digits: Vec<u8> = rest[l + 3..].iter().copied().skip_while(|b| *b == b' ').take_while(u8::is_ascii_digit).collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

/// A file that is linearized as written: its declared length is its length.
fn is_linearized(bytes: &[u8]) -> bool {
    declared_length(bytes) == Some(bytes.len())
}

fn page_text(s: &Session, id: DocId, pages: usize) -> String {
    let all: Vec<usize> = (0..pages).collect();
    export::Exporter::new(s.get(id).unwrap()).text_of(&all).unwrap()
}

fn open(bytes: Arc<Vec<u8>>) -> (Session, DocId) {
    let mut s = Session::new();
    let id = s.open("doc.pdf", None, bytes, None).unwrap();
    (s, id)
}

#[test]
fn a_linearized_save_reopens_with_the_same_pages_and_text() {
    let (s, id) = open(Arc::new(fixture(3)));
    let before = page_text(&s, id, 3);
    let bytes = s.save_linearized_bytes(id).unwrap();
    assert!(is_linearized(&bytes), "declares its own length: {:?}", declared_length(&bytes));
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).into_owned();
    assert!(head.contains("/N 3"), "names its page count: {head}");
    s.check_save(id, &bytes).unwrap();
    let (again, id2) = open(bytes);
    assert_eq!(again.get(id2).unwrap().info.pages.len(), 3);
    assert_eq!(page_text(&again, id2, 3), before);
    assert_eq!(before, "Page 1\n\u{c}Page 2\n\u{c}Page 3\n");
}

#[test]
fn an_ordinary_full_save_is_not_linearized() {
    let (s, id) = open(Arc::new(fixture(3)));
    assert!(!is_linearized(&s.save_full_bytes(id).unwrap()));
}

#[test]
fn a_one_page_file_is_linearized_and_reopens() {
    let (s, id) = open(Arc::new(fixture(1)));
    let bytes = s.save_linearized_bytes(id).unwrap();
    assert!(is_linearized(&bytes));
    s.check_save(id, &bytes).unwrap();
    let (again, id2) = open(bytes);
    assert_eq!(page_text(&again, id2, 1), "Page 1\n");
}

#[test]
fn unsaved_edits_are_in_the_linearized_file() {
    let (mut s, id) = open(Arc::new(fixture(3)));
    s.apply(id, Edit::RotatePages { pages: vec![1], degrees: 90 }).unwrap();
    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Report".into() }).unwrap();
    let bytes = s.save_linearized_bytes(id).unwrap();
    assert!(is_linearized(&bytes));
    let (again, id2) = open(bytes);
    let doc = again.get(id2).unwrap();
    assert_eq!(doc.info.pages.iter().map(|p| p.rotation).collect::<Vec<_>>(), [0, 90, 0]);
    assert_eq!(doc.info.title.as_deref(), Some("Report"));
}

#[test]
fn an_encrypted_document_stays_encrypted_when_linearized() {
    let mut s = Session::new();
    let id = s.open("x.pdf", None, protected("pw", "owner", -1), Some("pw")).unwrap();
    let bytes = s.save_linearized_bytes(id).unwrap();
    assert!(is_linearized(&bytes));
    s.check_save(id, &bytes).unwrap();
    assert!(pdfcraft_cos::Document::open(bytes.clone()).is_err(), "still protected");
    let mut again = Session::new();
    let id2 = again.open("x.pdf", None, bytes, Some("pw")).unwrap();
    assert_eq!(page_text(&again, id2, 2), "Page 1\n\u{c}Page 2\n");
}

#[test]
fn the_web_copy_command_is_enabled_only_for_a_document_that_can_be_rewritten() {
    let enabled = |s: &Session, id| crate::commands::is_enabled(crate::commands::command("file.save_linearized").unwrap(), s, Some(id));
    let (mut s, plain) = open(Arc::new(fixture(1)));
    assert!(enabled(&s, plain));
    s.doc_mut(plain).unwrap().editor = None;
    assert!(!enabled(&s, plain), "a document opened read-only can't be rewritten");
    let (s, signed) = open(Arc::new(signed_field_named(4)));
    assert!(!enabled(&s, signed), "a signed document would lose its signature");
}

#[test]
fn a_signed_document_is_not_rewritten() {
    let (s, id) = open(Arc::new(signed_field_named(4)));
    assert!(s.get(id).unwrap().is_signed());
    assert_eq!(s.save_linearized_bytes(id).unwrap_err(), EditError::Signed);
}

#[test]
fn a_page_tree_the_writer_refuses_gives_an_error_and_changes_nothing() {
    // The same page listed twice (the writer refuses it, ISO 32000-2 7.7.3.3).
    let bytes = Arc::new(pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 3 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>".into(),
    ]));
    let (s, id) = open(bytes.clone());
    assert!(matches!(s.save_linearized_bytes(id), Err(EditError::Write(_))));
    assert_eq!(s.get(id).unwrap().file_bytes(), bytes, "the document's file is untouched");
    assert!(!s.get(id).unwrap().dirty);
}

#[test]
fn a_later_save_appends_to_the_linearized_file_and_is_not_linearized() {
    let (mut s, id) = open(Arc::new(fixture(3)));
    let linear = s.save_linearized_bytes(id).unwrap();
    s.mark_saved(id, linear.clone(), Some("fast.pdf".into())).unwrap();
    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Edited".into() }).unwrap();
    let updated = s.save_bytes(id).unwrap();
    assert!(updated.starts_with(&linear), "an incremental update keeps the saved file as its prefix");
    assert!(updated.len() > linear.len());
    assert_eq!(declared_length(&updated), Some(linear.len()), "the first object still names the old length");
    assert!(!is_linearized(&updated), "the update does not claim to be linearized");
    s.check_save(id, &updated).unwrap();
    let (again, id2) = open(updated);
    assert_eq!(again.get(id2).unwrap().info.title.as_deref(), Some("Edited"));
    assert_eq!(page_text(&again, id2, 3), "Page 1\n\u{c}Page 2\n\u{c}Page 3\n");
}

#[test]
fn a_linearized_file_can_be_linearized_again() {
    let (mut s, id) = open(Arc::new(fixture(3)));
    let first = s.save_linearized_bytes(id).unwrap();
    s.mark_saved(id, first, Some("fast.pdf".into())).unwrap();
    s.apply(id, Edit::SetInfo { key: "Title".into(), value: "Edited".into() }).unwrap();
    let again = s.save_linearized_bytes(id).unwrap();
    assert!(is_linearized(&again));
    s.check_save(id, &again).unwrap();
}
