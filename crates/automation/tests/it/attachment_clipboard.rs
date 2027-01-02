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

#[test]
fn a_cut_from_a_document_that_forbids_changes_is_refused_before_the_paste() {
    let (dir, mut auto, a, b) = pair();
    tool(&mut auto, "doc_save", json!({ "doc": a, "path": "source.pdf" }));
    let mut cos = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.path().join("source.pdf")).unwrap())).unwrap();
    cos.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 8,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    std::fs::write(dir.path().join("locked.pdf"), pdfcraft_cos::write_full(&cos, &Default::default()).unwrap()).unwrap();
    let locked = tool(&mut auto, "doc_open", json!({ "path": "locked.pdf" }))["doc"].as_u64().unwrap();
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": locked, "name": "note.txt", "cut": true }));
    assert!(why.contains("changes") && !why.contains("was pasted"), "{why}");
    assert!(attachments(&mut auto, b).is_empty(), "nothing was pasted");
    assert_eq!(attachments(&mut auto, locked).len(), 1, "the source keeps its file");
    tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": locked, "name": "note.txt" }));
    assert_eq!(attachments(&mut auto, b).len(), 1, "a copy from it is still allowed");
}

/// Save document `doc` as `name`, then rewrite that file with the catalog's `/AF` naming the
/// attachment (when `listed`) and the specification carrying `/AFRelationship /Source`.
fn associate(auto: &mut Automation, dir: &std::path::Path, doc: u64, name: &str, listed: bool) -> u64 {
    use pdfcraft_cos::{Object, SaveOptions, write_full};
    tool(auto, "doc_save", json!({ "doc": doc, "path": name }));
    let mut d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
    let root = d.root().unwrap();
    let find = |d: &pdfcraft_cos::Document| {
        let catalog = d.resolve(&Object::Ref(root));
        let names = d.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
        let embedded = d.resolve(names.as_dict().unwrap().get(b"EmbeddedFiles").unwrap());
        let list = d.resolve(embedded.as_dict().unwrap().get(b"Names").unwrap());
        match list.as_array().unwrap()[1] {
            Object::Ref(r) => r,
            _ => panic!("indirect specification"),
        }
    };
    let spec = find(&d);
    d.update_dict(spec, |s| s.set(b"AFRelationship".to_vec(), Object::name("Source"))).unwrap();
    if listed {
        d.update_dict(root, |c| c.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(spec)]))).unwrap();
    }
    std::fs::write(dir.join(name), write_full(&d, &SaveOptions::default()).unwrap()).unwrap();
    tool(auto, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap()
}

fn warnings(out: &Value) -> String {
    out.get("warnings").map(Value::to_string).unwrap_or_default()
}

#[test]
fn a_file_the_catalog_lists_as_associated_warns_that_the_association_is_not_carried() {
    let (dir, mut auto, a, b) = pair();
    let listed = associate(&mut auto, dir.path(), a, "listed.pdf", true);
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": listed, "name": "note.txt" }));
    assert!(warnings(&out).contains("association"), "{out}");
    assert!(warnings(&out).contains("Source"), "{out}");
}

#[test]
fn a_relationship_entry_the_catalog_does_not_list_gives_no_association_warning() {
    let (dir, mut auto, a, b) = pair();
    let unlisted = associate(&mut auto, dir.path(), a, "unlisted.pdf", false);
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": unlisted, "name": "note.txt" }));
    assert!(!warnings(&out).contains("association"), "{out}");
    let plain = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": a, "name": "note.txt" }));
    assert!(!warnings(&plain).contains("association"), "{plain}");
}

#[test]
fn a_cut_whose_paste_is_refused_leaves_the_file_in_the_source() {
    let (dir, mut auto, a, _) = pair();
    // A target that forbids changes: the clip can be taken, the paste is refused.
    let locked = tool(&mut auto, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    tool(&mut auto, "doc_protect", json!({ "doc": locked, "open_password": "open", "permissions_password": "boss", "changes": "comment-fill-sign" }));
    tool(&mut auto, "doc_save", json!({ "doc": locked, "path": "locked.pdf" }));
    let target = tool(&mut auto, "doc_open", json!({ "path": "locked.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": target, "from": a, "name": "note.txt", "cut": true }));
    assert!(!why.is_empty());
    assert_eq!(attachments(&mut auto, a).len(), 1, "a refused paste removes nothing from the source");
    assert!(attachments(&mut auto, target).is_empty());
    drop(dir);
}

#[test]
fn a_cut_of_a_file_the_catalog_lists_as_associated_is_refused_and_changes_nothing() {
    let (dir, mut auto, a, b) = pair();
    let listed = associate(&mut auto, dir.path(), a, "listed.pdf", true);
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": listed, "name": "note.txt", "cut": true }));
    assert!(why.contains("the catalog (/AF)") && why.contains("copy it instead"), "{why}");
    assert_eq!(attachments(&mut auto, listed).len(), 1, "the source keeps its file");
    assert!(attachments(&mut auto, b).is_empty(), "nothing was pasted");
}

/// Save document `doc` as `name`, then rewrite that file with page 1's `/AF` naming the attachment
/// (when `used`) and an annotation on that page attaching the same specification (when `annot`).
fn use_on_page(auto: &mut Automation, dir: &std::path::Path, doc: u64, name: &str, used: bool, annot: bool) -> u64 {
    use pdfcraft_cos::{Object, SaveOptions, write_full};
    tool(auto, "doc_save", json!({ "doc": doc, "path": name }));
    let mut d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
    let root = d.root().unwrap();
    let catalog = d.resolve(&Object::Ref(root));
    let names = d.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    let embedded = d.resolve(names.as_dict().unwrap().get(b"EmbeddedFiles").unwrap());
    let list = d.resolve(embedded.as_dict().unwrap().get(b"Names").unwrap());
    let Object::Ref(spec) = list.as_array().unwrap()[1] else { panic!("indirect specification") };
    let page = pdfcraft_model::pages(&d)[0].obj;
    if used {
        d.update_dict(page, |p| p.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(spec)]))).unwrap();
    }
    if annot {
        let mut a = pdfcraft_cos::Dict::new();
        a.set(b"Subtype".to_vec(), Object::name("FileAttachment"));
        a.set(b"FS".to_vec(), Object::Ref(spec));
        let a = d.add(a);
        d.update_dict(page, |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(a)]))).unwrap();
    }
    std::fs::write(dir.join(name), write_full(&d, &SaveOptions::default()).unwrap()).unwrap();
    tool(auto, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap()
}

#[test]
fn a_cut_of_a_file_a_page_or_annotation_still_uses_names_each_use_and_changes_nothing() {
    let (dir, mut auto, a, b) = pair();
    let used = use_on_page(&mut auto, dir.path(), a, "used.pdf", true, true);
    // The annotation shows in the listing too, beside the document attachment.
    let before = attachments(&mut auto, used).len();
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": used, "name": "note.txt", "cut": true }));
    assert!(why.contains("page 1") && why.contains("an annotation on page 1") && why.contains("copy it instead"), "{why}");
    assert_eq!(attachments(&mut auto, used).len(), before, "the source keeps its file");
    assert!(attachments(&mut auto, b).is_empty(), "nothing was pasted");
    let copy = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": used, "name": "note.txt" }));
    assert_eq!(copy["cut"], false, "a plain copy is not held back: {copy}");
}

#[test]
fn a_cut_goes_through_once_nothing_uses_the_file() {
    let (dir, mut auto, a, b) = pair();
    let used = use_on_page(&mut auto, dir.path(), a, "used.pdf", true, false);
    fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": used, "name": "note.txt", "cut": true }));
    let clear = use_on_page(&mut auto, dir.path(), a, "clear.pdf", false, false);
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": clear, "name": "note.txt", "cut": true }));
    assert_eq!(out["cut"], true, "{out}");
    assert!(attachments(&mut auto, clear).is_empty());
}

/// `doc` saved as `name` with 4096 attachment keys of 4096 bytes, all sorting before `note.txt`:
/// together they use up the listing's whole text budget.
fn crowd(auto: &mut Automation, dir: &std::path::Path, doc: u64, name: &str) -> u64 {
    use pdfcraft_cos::{Dict, Object, PdfString, SaveOptions, write_full};
    tool(auto, "doc_save", json!({ "doc": doc, "path": name }));
    let mut d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
    let mut spec = Dict::new();
    spec.set(b"Type".to_vec(), Object::name("Filespec"));
    let spec = d.add(Object::Dict(spec));
    let mut pairs = Vec::new();
    for i in 0..4096 {
        pairs.push(Object::String(PdfString::text(&format!("{i:0>4096}"))));
        pairs.push(Object::Ref(spec));
    }
    let mut tree = Dict::new();
    tree.set(b"Names".to_vec(), Object::Array(pairs));
    let mut names = Dict::new();
    names.set(b"EmbeddedFiles".to_vec(), Object::Dict(tree));
    let root = d.root().unwrap();
    d.update_dict(root, |c| c.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
    std::fs::write(dir.join(name), write_full(&d, &SaveOptions::default()).unwrap()).unwrap();
    tool(auto, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap()
}

#[test]
fn the_pasted_key_is_returned_when_the_target_listing_leaves_it_out() {
    let (dir, mut auto, a, b) = pair();
    let crowded = crowd(&mut auto, dir.path(), b, "crowded.pdf");
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": crowded, "from": a, "name": "note.txt" }));
    assert_eq!(out["name"], "note.txt", "{out}");
}

/// `doc` saved as `name` with a second name-tree entry under the same key as the first, its file
/// specification showing the name `other.txt` (a malformed tree).
fn share_key(auto: &mut Automation, dir: &std::path::Path, doc: u64, name: &str) -> u64 {
    use pdfcraft_cos::{Object, PdfString, SaveOptions, write_full};
    tool(auto, "doc_save", json!({ "doc": doc, "path": name }));
    let mut d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
    let root = d.root().unwrap();
    let catalog = d.resolve(&Object::Ref(root));
    let names = d.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    let embedded = d.resolve(names.as_dict().unwrap().get(b"EmbeddedFiles").unwrap());
    let list = d.resolve(embedded.as_dict().unwrap().get(b"Names").unwrap());
    let (key, first) = (list.as_array().unwrap()[0].clone(), list.as_array().unwrap()[1].clone());
    let Object::Ref(first) = first else { panic!("indirect specification") };
    let mut spec = d.resolve(&Object::Ref(first)).as_dict().unwrap().clone();
    spec.set(b"UF".to_vec(), Object::String(PdfString::text("other.txt")));
    spec.set(b"F".to_vec(), Object::String(PdfString::text("other.txt")));
    let second = d.add(Object::Dict(spec));
    let Some(tree) = names.as_dict().and_then(|n| n.get(b"EmbeddedFiles")).cloned() else { panic!("tree") };
    let pairs = vec![key.clone(), Object::Ref(first), key, Object::Ref(second)];
    let mut leaf = embedded.as_dict().unwrap().clone();
    leaf.set(b"Names".to_vec(), Object::Array(pairs));
    match tree {
        Object::Ref(r) => d.update_dict(r, |t| *t = leaf).unwrap(),
        _ => {
            let mut n = names.as_dict().unwrap().clone();
            n.set(b"EmbeddedFiles".to_vec(), Object::Dict(leaf));
            match catalog.as_dict().unwrap().get(b"Names").unwrap() {
                Object::Ref(r) => d.update_dict(*r, |t| *t = n).unwrap(),
                _ => d.update_dict(root, |c| c.set(b"Names".to_vec(), Object::Dict(n))).unwrap(),
            }
        }
    }
    std::fs::write(dir.join(name), write_full(&d, &SaveOptions::default()).unwrap()).unwrap();
    tool(auto, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap()
}

#[test]
fn a_key_two_attachments_share_is_refused_by_name_or_key_for_copy_and_cut_and_changes_nothing() {
    let (dir, mut auto, a, b) = pair();
    let shared = share_key(&mut auto, dir.path(), a, "shared.pdf");
    assert_eq!(attachments(&mut auto, shared).len(), 2, "both entries are listed");
    for args in [
        json!({ "name": "other.txt" }),
        json!({ "key": "note.txt" }),
        json!({ "name": "other.txt", "cut": true }),
        json!({ "key": "note.txt", "cut": true }),
    ] {
        let mut args = args;
        args["doc"] = json!(b);
        args["from"] = json!(shared);
        let why = fails(&mut auto, "attachment_copy", args.clone());
        let want = if args.get("key").is_some() {
            "2 document attachments share the key \"note.txt\", so one cannot be picked out"
        } else {
            "attachment note.txt is the key of more than one attachment, so one cannot be picked out safely"
        };
        assert!(why.contains(want), "{args}: {why}");
        assert_eq!(attachments(&mut auto, shared).len(), 2, "the source keeps both files after {args}");
        assert!(attachments(&mut auto, b).is_empty(), "nothing was pasted after {args}");
    }
}

#[test]
fn a_name_that_picks_out_one_attachment_of_a_unique_key_still_copies() {
    let (dir, mut auto, a, b) = pair();
    let out = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": a, "name": "note.txt", "cut": true }));
    assert_eq!(out["name"], "note.txt", "{out}");
    assert!(attachments(&mut auto, a).is_empty());
    drop(dir);
}

/// `doc` saved as `name` after `edit` changed it, reopened: `edit` gets the document, the
/// attachment's specification and the first page.
fn reopened_with(
    auto: &mut Automation,
    dir: &std::path::Path,
    doc: u64,
    name: &str,
    edit: impl FnOnce(&mut pdfcraft_cos::Document, pdfcraft_cos::ObjRef, pdfcraft_cos::ObjRef),
) -> u64 {
    use pdfcraft_cos::{Object, SaveOptions, write_full};
    tool(auto, "doc_save", json!({ "doc": doc, "path": name }));
    let mut d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
    let catalog = d.resolve(&Object::Ref(d.root().unwrap()));
    let names = d.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    let embedded = d.resolve(names.as_dict().unwrap().get(b"EmbeddedFiles").unwrap());
    let list = d.resolve(embedded.as_dict().unwrap().get(b"Names").unwrap());
    let Object::Ref(spec) = list.as_array().unwrap()[1] else { panic!("indirect specification") };
    let page = pdfcraft_model::pages(&d)[0].obj;
    edit(&mut d, spec, page);
    std::fs::write(dir.join(name), write_full(&d, &SaveOptions::default()).unwrap()).unwrap();
    tool(auto, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap()
}

#[test]
fn a_link_that_opens_the_attachment_by_name_keeps_a_cut_from_breaking_it() {
    use pdfcraft_cos::{Dict, Object, PdfString};
    let (dir, mut auto, a, b) = pair();
    std::fs::copy(dir.path().join("b.pdf"), dir.path().join("inner.pdf")).unwrap();
    tool(&mut auto, "attachment_add", json!({ "doc": a, "path": "inner.pdf" }));
    let linked = reopened_with(&mut auto, dir.path(), a, "linked.pdf", |d, _, page| {
        let mut target = Dict::new();
        target.set(b"R".to_vec(), Object::name("C"));
        target.set(b"N".to_vec(), Object::String(PdfString::literal(b"inner.pdf".to_vec())));
        let mut action = Dict::new();
        action.set(b"S".to_vec(), Object::name("GoToE"));
        action.set(b"D".to_vec(), Object::Array(vec![Object::Int(0), Object::name("Fit")]));
        action.set(b"T".to_vec(), Object::Dict(target));
        let mut annot = Dict::new();
        annot.set(b"Subtype".to_vec(), Object::name("Link"));
        annot.set(b"Rect".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(50), Object::Int(50)]));
        annot.set(b"A".to_vec(), Object::Dict(action));
        let annot = d.add(annot);
        d.update_dict(page, |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annot)]))).unwrap();
    });
    let opened = tool(&mut auto, "link_open", json!({ "doc": linked, "page": 1, "index": 1 }));
    assert_eq!(opened["embedded_file"], "inner.pdf", "the link works before the cut: {opened}");
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": linked, "name": "inner.pdf", "cut": true }));
    assert!(why.contains("an annotation on page 1") && why.contains("copy it instead"), "{why}");
    assert!(attachments(&mut auto, b).is_empty(), "nothing was pasted");
    tool(&mut auto, "link_open", json!({ "doc": linked, "page": 1, "index": 1 }));
    let copy = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": linked, "name": "inner.pdf" }));
    assert_eq!(copy["cut"], false, "{copy}");
}

#[test]
fn a_file_with_related_files_is_not_cut_and_a_copy_says_they_were_not_carried() {
    use pdfcraft_cos::{Dict, Object, PdfString};
    let (dir, mut auto, a, b) = pair();
    let related = reopened_with(&mut auto, dir.path(), a, "related.pdf", |d, spec, _| {
        let Some(Object::Dict(ef)) = d.get(spec).as_dict().and_then(|s| s.get(b"EF")).cloned() else { panic!("direct /EF") };
        let stream = ef.get(b"F").cloned().unwrap();
        let mut files = Dict::new();
        files.set(b"F".to_vec(), Object::Array(vec![Object::String(PdfString::literal(b"extra.txt".to_vec())), stream]));
        d.update_dict(spec, |s| s.set(b"RF".to_vec(), Object::Dict(files))).unwrap();
    });
    let why = fails(&mut auto, "attachment_copy", json!({ "doc": b, "from": related, "name": "note.txt", "cut": true }));
    assert!(why.contains("related files") && why.contains("copy it instead") && !why.contains("object"), "{why}");
    assert!(attachments(&mut auto, b).is_empty(), "nothing was pasted");
    assert_eq!(attachments(&mut auto, related).len(), 1, "the source keeps its file");
    let copy = tool(&mut auto, "attachment_copy", json!({ "doc": b, "from": related, "name": "note.txt" }));
    assert!(warnings(&copy).contains("related files"), "{copy}");
}
