//! #6839: user text is NFC-normalised before it is drawn or checked, so an NFD form (`e` +
//! U+0301, the combining acute accent) is stored and rendered as the composed character the
//! fonts cover — never refused by the drawability check, never written loose, and found by
//! search. Identifiers are left exactly as typed.
use std::sync::Arc;

use pdfcraft_engine::{AddedContent, AddedText, Edit, Session};

fn blank() -> (Session, pdfcraft_engine::DocId) {
    let mut session = Session::new();
    let bytes: Arc<Vec<u8>> = session.create_blank(300.0, 400.0, 1).unwrap();
    let id = session.open_new("nfc.pdf", bytes).unwrap();
    (session, id)
}

/// "café" in NFD: `c a f e` + U+0301 (combining acute accent) — five code points.
const NFD: &str = "cafe\u{301}";
/// "café" in NFC: `c a f` + U+00E9 (the composed é) — four code points.
const NFC: &str = "caf\u{e9}";

fn added_text(session: &Session, id: pdfcraft_engine::DocId, index: usize) -> String {
    let content = &session.get(id).unwrap().added()[index].content;
    match content {
        AddedContent::Text(t) => t.text.clone(),
        other => panic!("expected added text, found {other:?}"),
    }
}

fn rect(left: f64) -> AddedText {
    AddedText { text: String::new(), rect: [left, 300.0, left + 100.0, 330.0], ..Default::default() }
}

/// `page_add_text` with an NFD form is accepted (not refused) and stored as the composed NFC é.
#[test]
fn added_text_is_stored_nfc_normalised() {
    let (mut session, id) = blank();
    let mut text = rect(20.0);
    text.text = NFD.into();
    session.apply(id, Edit::AddText { page: 0, text }).unwrap();
    assert_eq!(added_text(&session, id, 0), NFC, "the NFD form is stored as the composed é");
    assert_eq!(session.get(id).unwrap().added()[0].content.rect()[0], 20.0, "the geometry is untouched");
}

/// Retyping an NFD form also lands as NFC.
#[test]
fn retype_is_stored_nfc_normalised() {
    let (mut session, id) = blank();
    let mut first = rect(20.0);
    first.text = "hello".into();
    session.apply(id, Edit::AddText { page: 0, text: first }).unwrap();
    let mut retype = rect(20.0);
    retype.text = NFD.into();
    session
        .apply(id, Edit::UpdateContent { page: 0, index: 0, content: AddedContent::Text(retype) })
        .unwrap();
    assert_eq!(added_text(&session, id, 0), NFC, "the retype is stored as the composed é");
}

/// Already-composed text is left alone (normalisation is idempotent on NFC input).
#[test]
fn composed_text_is_unchanged() {
    let (mut session, id) = blank();
    let mut text = rect(20.0);
    text.text = NFC.into();
    session.apply(id, Edit::AddText { page: 0, text }).unwrap();
    assert_eq!(added_text(&session, id, 0), NFC, "an already-NFC é stays exactly as typed");
}

/// A word whose only difference is NFD vs NFC composes: "résumé" in NFD becomes the composed
/// é's, and is drawn as six characters, not eight.
#[test]
fn several_composed_characters_are_normalised() {
    let (mut session, id) = blank();
    let nfd = ["r", "e", "\u{301}", "s", "u", "m", "e", "\u{301}"].concat(); // "résumé" in NFD, 8 code points
    let mut text = rect(20.0);
    text.text = nfd;
    session.apply(id, Edit::AddText { page: 0, text }).unwrap();
    let stored = added_text(&session, id, 0);
    assert_eq!(stored, "r\u{e9}sum\u{e9}", "each NFD pair composes to one character");
    assert_eq!(stored.chars().count(), 6, "résumé is six characters, not eight");
}
