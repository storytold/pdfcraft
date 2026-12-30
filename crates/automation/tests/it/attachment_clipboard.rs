//! Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
//! Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! `attachment_copy` copies or cuts a document attachment into another open document, and the
//! result survives a save and reopen.

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

fn fails(a: &mut Automation, name: &str, args: Value) -> String {
    match a.call(name, &args) {
        Ok(out) => panic!("expected an error, got {out:?}"),
        Err(e) => e.to_string(),
    }
}

/// Two open documents, the first holding `note.txt` with a description.
fn pair() -> (tempfile::TempDir, Automation, u64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let session = pdfcraft_engine::Session::new();
    for name in ["a.pdf", "b.pdf"] {
        std::fs::write(dir.path().join(name), session.create_blank(300.0, 400.0, 1).unwrap().as_slice()).unwrap();
    }
    std::fs::write(dir.path().join("note.txt"), b"bytes that travel").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let a = tool(&mut auto, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let b = tool(&mut auto, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    tool(&mut auto, "attachment_add", json!({ "doc": a, "path": "note.txt", "description": "carried" }));
    (dir, auto, a, b)
}

fn attachments(a: &mut Automation, doc: u64) -> Vec<Value> {
    tool(a, "doc_info", json!({ "doc": doc }))["attachments"].as_array().cloned().unwrap_or_default()
}

#[test]
fn a_copied_attachment_arrives_with_its_description_and_survives_a_save() {
    let (dir, mut auto, a, b) = pair();
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": a, "name": "note.txt" }));
    assert_eq!(out["name"], "note.txt", "{out}");
    assert_eq!(attachments(&mut auto, a).len(), 1, "the source keeps its file");

    tool(&mut auto, "doc_save", json!({ "doc": b, "path": "out.pdf" }));
    let again = tool(&mut auto, "doc_open", json!({ "path": "out.pdf" }))["doc"].as_u64().unwrap();
    let held = attachments(&mut auto, again);
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0]["description"], "carried", "{held:?}");
    let d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.path().join("out.pdf")).unwrap())).unwrap();
    let clip = pdfcraft_organize::copy_attachment(&d, "note.txt").unwrap();
    assert_eq!(clip.bytes, b"bytes that travel");
}

#[test]
fn a_cut_moves_the_file_and_one_undo_in_each_document_brings_it_back() {
    let (_dir, mut auto, a, b) = pair();
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": a, "name": "note.txt", "cut": true }));
    assert_eq!(out["cut"], true, "{out}");
    assert!(attachments(&mut auto, a).is_empty(), "the source no longer holds it");
    assert_eq!(attachments(&mut auto, b).len(), 1);
    tool(&mut auto, "edit_undo", json!({ "doc": a }));
    assert_eq!(attachments(&mut auto, a).len(), 1, "undoing the removal restores the source");
}

#[test]
fn a_name_the_target_already_holds_is_numbered_and_both_files_stay() {
    let (_dir, mut auto, a, b) = pair();
    tool(&mut auto, "attachment_add", json!({ "doc": b, "path": "note.txt" }));
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": a, "name": "note.txt" }));
    assert_eq!(out["name"], "note.txt (2)", "{out}");
    assert_eq!(attachments(&mut auto, b).len(), 2);
}

#[test]
fn a_missing_attachment_and_a_cut_into_the_same_document_are_refused_and_change_nothing() {
    let (_dir, mut auto, a, b) = pair();
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": a, "name": "nope.txt" }));
    assert!(why.contains("nope.txt"), "{why}");
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": a, "from": a, "name": "note.txt", "cut": true }));
    assert!(why.contains("differ"), "{why}");
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": a }));
    assert!(why.contains("exactly one"), "{why}");
    assert_eq!(attachments(&mut auto, a).len(), 1);
    assert!(attachments(&mut auto, b).is_empty());
}
