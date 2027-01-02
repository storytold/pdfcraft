//! Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
//! Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Pasting an attachment clip into another open document is one undoable edit, and a clip is read
//! from the source without changing it.

use pdfcraft_engine::{Edit, Session};

fn open(session: &mut Session, name: &str) -> pdfcraft_engine::DocId {
    let bytes = session.create_blank(300.0, 400.0, 1).unwrap();
    session.open(name, None, bytes, None).unwrap()
}

fn keys(session: &Session, id: pdfcraft_engine::DocId) -> Vec<String> {
    let doc = session.get(id).unwrap();
    doc.info
        .attachments
        .iter()
        .filter_map(|a| match &a.source {
            pdfcraft_render::AttachmentSource::Document { key } => Some(key.clone()),
            pdfcraft_render::AttachmentSource::Annotation { .. } => None,
        })
        .collect()
}

fn add(session: &mut Session, id: pdfcraft_engine::DocId, name: &str, bytes: &[u8]) {
    let edit = Edit::AddAttachment { name: name.into(), bytes: bytes.to_vec(), description: Some("a note".into()), mime: Some("text/plain".into()) };
    session.apply(id, edit).unwrap();
}

#[test]
fn a_pasted_attachment_is_one_undo_step_and_the_source_keeps_its_file() {
    let mut session = Session::new();
    let (from, to) = (open(&mut session, "from.pdf"), open(&mut session, "to.pdf"));
    add(&mut session, from, "note.txt", b"carried bytes");

    let clip = session.attachment_clip(from, "note.txt").unwrap().unwrap();
    assert_eq!(clip.bytes, b"carried bytes");
    session.apply(to, Edit::PasteAttachment { clip }).unwrap();
    assert_eq!(keys(&session, to), ["note.txt"]);
    assert_eq!(keys(&session, from), ["note.txt"], "copying leaves the source alone");

    session.undo(to).unwrap();
    assert!(keys(&session, to).is_empty(), "one undo removes the pasted file");
    session.redo(to).unwrap();
    assert_eq!(keys(&session, to), ["note.txt"]);
}

#[test]
fn a_clip_of_a_file_the_document_does_not_hold_is_refused_and_nothing_is_pasted() {
    let mut session = Session::new();
    let (from, to) = (open(&mut session, "from.pdf"), open(&mut session, "to.pdf"));
    add(&mut session, from, "note.txt", b"x");
    let refused = session.attachment_clip(from, "other.txt").unwrap();
    assert!(refused.is_err());
    assert!(session.attachment_clip(pdfcraft_engine::DocId(9999), "note.txt").is_none(), "an unknown document has no clip");
    assert!(keys(&session, to).is_empty());
}

#[test]
fn the_undo_wording_of_a_paste_is_one_the_interface_translates() {
    let clip = pdfcraft_organize::AttachmentClip { name: "note.txt".into(), ..Default::default() };
    let label = Edit::PasteAttachment { clip }.label();
    assert!(pdfcraft_engine::EDIT_LABELS.contains(&label.wording), "{}", label.wording);
    assert_eq!(label.to_string(), "Paste attachment note.txt");
}
