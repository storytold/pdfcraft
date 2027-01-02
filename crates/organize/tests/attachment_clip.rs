//! Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
//! Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//!
//! Copying an attachment out of one document and pasting it into another.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, Object, PdfString, SaveOptions, Stream, write_full};
use pdfcraft_organize::{AttachmentClip, add_attachment, attachment_keys, copy_attachment, delete_attachment, paste_attachment};

const PLAIN: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [] /Count 0 >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";

fn plain() -> Document {
    Document::open(Arc::new(PLAIN.to_vec())).unwrap()
}

fn reopened(doc: &Document) -> Document {
    Document::open(Arc::new(write_full(doc, &SaveOptions::default()).unwrap())).unwrap()
}

fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dict {
    let mut out = Dict::new();
    for (key, value) in entries {
        out.set(key.as_bytes().to_vec(), value);
    }
    out
}

fn text(s: &str) -> Object {
    Object::String(PdfString::text(s))
}

/// A document with one attachment filed under `key`, whose embedded stream is `stream` and whose
/// file specification carries `extra` beside its name and description.
fn attached(key: &str, stream: Stream, extra: &[(&str, Object)]) -> Document {
    let mut doc = plain();
    let file = doc.add(Object::Stream(stream));
    let mut spec = dict([
        ("Type", Object::name("Filespec")),
        ("F", text("notes.txt")),
        ("UF", text("notes.txt")),
        ("Desc", text("Revision C notes")),
        ("EF", Object::Dict(dict([("F", Object::Ref(file))]))),
    ]);
    for (k, v) in extra {
        spec.set(k.as_bytes().to_vec(), v.clone());
    }
    let spec = doc.add(spec);
    let names = dict([("EmbeddedFiles", Object::Dict(dict([("Names", Object::Array(vec![text(key), Object::Ref(spec)]))])))]);
    let root = doc.root().unwrap();
    doc.update_dict(root, |c| c.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
    doc
}

fn stored(bytes: &[u8]) -> Stream {
    let params = dict([("CreationDate", text("D:20250102030405Z")), ("ModDate", text("D:20260102030405Z"))]);
    Stream::from_raw(
        dict([("Type", Object::name("EmbeddedFile")), ("Subtype", Object::name("text/plain")), ("Params", Object::Dict(params))]),
        bytes.to_vec(),
    )
}

#[test]
fn a_copy_carries_the_file_with_its_details_and_leaves_the_source_alone() {
    let source = attached("notes.txt", stored(b"the revision C notes"), &[("AFRelationship", Object::name("Data"))]);
    let before = write_full(&source, &SaveOptions::default()).unwrap();

    let clip = copy_attachment(&source, "notes.txt").unwrap();
    assert_eq!(clip.bytes, b"the revision C notes");
    assert_eq!(clip.name, "notes.txt");
    assert_eq!(clip.description.as_deref(), Some("Revision C notes"));
    assert_eq!(clip.mime.as_deref(), Some("text/plain"));
    assert_eq!(clip.created.as_deref(), Some("D:20250102030405Z"));
    assert_eq!(clip.modified.as_deref(), Some("D:20260102030405Z"));
    assert_eq!(clip.relationship.as_deref(), Some("Data"));
    assert_eq!(attachment_keys(&source), ["notes.txt"], "a copy is not a move");
    assert_eq!(write_full(&source, &SaveOptions::default()).unwrap(), before, "the source is not touched");
}

#[test]
fn a_compressed_file_is_carried_decoded_and_survives_a_save_in_the_other_document() {
    let mut source = plain();
    add_attachment(&mut source, "table.csv", b"a,b\n1,2\n", Some("a table"), Some("text/csv"), Some("D:20260101000000Z")).unwrap();
    let clip = copy_attachment(&source, "table.csv").unwrap();
    assert_eq!(clip.bytes, b"a,b\n1,2\n");

    let mut destination = plain();
    let key = paste_attachment(&mut destination, &clip).unwrap();
    assert_eq!(key, "table.csv");

    let back = reopened(&destination);
    assert_eq!(attachment_keys(&back), ["table.csv"]);
    let again = copy_attachment(&back, "table.csv").unwrap();
    assert_eq!(again.bytes, clip.bytes, "the bytes arrived, not only the entry");
    assert_eq!(again.description, clip.description);
    assert_eq!(again.mime, clip.mime);
    assert_eq!(again.modified, clip.modified);
}

#[test]
fn pasting_keeps_both_dates_and_does_not_write_the_association() {
    let source = attached("notes.txt", stored(b"x"), &[("AFRelationship", Object::name("Source"))]);
    let clip = copy_attachment(&source, "notes.txt").unwrap();
    let mut destination = plain();
    paste_attachment(&mut destination, &clip).unwrap();

    let landed = copy_attachment(&reopened(&destination), "notes.txt").unwrap();
    assert_eq!(landed.created, clip.created);
    assert_eq!(landed.modified, clip.modified);
    assert_eq!(landed.relationship, None, "pasting makes a plain attachment");
}

#[test]
fn a_name_the_destination_already_holds_gets_a_number_and_both_files_survive() {
    let source = attached("notes.txt", stored(b"from the source"), &[]);
    let clip = copy_attachment(&source, "notes.txt").unwrap();
    let mut destination = attached("notes.txt", stored(b"already here"), &[]);

    let key = paste_attachment(&mut destination, &clip).unwrap();
    assert_eq!(key, "notes.txt (2)");
    let back = reopened(&destination);
    assert_eq!(copy_attachment(&back, "notes.txt").unwrap().bytes, b"already here");
    assert_eq!(copy_attachment(&back, "notes.txt (2)").unwrap().bytes, b"from the source");
}

#[test]
fn a_clip_can_be_pasted_into_the_document_it_came_from() {
    let mut doc = attached("notes.txt", stored(b"twice"), &[]);
    let clip = copy_attachment(&doc, "notes.txt").unwrap();
    paste_attachment(&mut doc, &clip).unwrap();
    assert_eq!(attachment_keys(&doc), ["notes.txt", "notes.txt (2)"]);
}

#[test]
fn an_attachment_that_is_not_there_is_refused_by_name() {
    let doc = attached("notes.txt", stored(b"x"), &[]);
    assert!(copy_attachment(&doc, "other.txt").is_err());
    assert!(copy_attachment(&plain(), "notes.txt").is_err());
}

#[test]
fn a_file_stored_with_an_image_codec_is_refused_so_a_cut_would_remove_nothing() {
    let mut stream = stored(b"\xFF\xD8\xFF\xE0 not really a picture");
    stream.dict.set(b"Filter".to_vec(), Object::name("DCTDecode"));
    let mut doc = attached("photo.jpg", stream, &[]);
    assert!(copy_attachment(&doc, "photo.jpg").is_err());
    assert_eq!(attachment_keys(&doc), ["photo.jpg"], "the failed copy left it in place");
    // The cut the caller would have run: copy first, detach only on success.
    if copy_attachment(&doc, "photo.jpg").is_ok() {
        delete_attachment(&mut doc, "photo.jpg").unwrap();
    }
    assert_eq!(attachment_keys(&doc), ["photo.jpg"]);
}

#[test]
fn a_file_that_is_not_embedded_is_refused() {
    let mut doc = attached("link.txt", stored(b"x"), &[]);
    let root = doc.root().unwrap();
    let names = doc.get(root).as_dict().and_then(|c| c.get(b"Names").cloned()).unwrap();
    let Object::Dict(names) = names else { panic!("names") };
    let tree = names.get(b"EmbeddedFiles").and_then(Object::as_dict).unwrap();
    let Some(Object::Array(pair)) = tree.get(b"Names") else { panic!("pair") };
    let Object::Ref(spec) = pair[1] else { panic!("spec") };
    doc.update_dict(spec, |s| {
        s.remove(b"EF");
    })
    .unwrap();
    let why = copy_attachment(&doc, "link.txt").unwrap_err().to_string();
    assert!(why.contains("not an embedded file"), "{why}");
}

#[test]
fn an_empty_file_is_carried_as_an_empty_file() {
    let source = attached("marker", stored(b""), &[]);
    let clip = copy_attachment(&source, "marker").unwrap();
    assert!(clip.bytes.is_empty());
    let mut destination = plain();
    paste_attachment(&mut destination, &clip).unwrap();
    assert!(copy_attachment(&reopened(&destination), "notes.txt").unwrap().bytes.is_empty());
}

#[test]
fn a_clip_with_no_name_is_refused_on_paste() {
    let clip = AttachmentClip { bytes: vec![1], ..AttachmentClip::default() };
    let mut destination = plain();
    assert!(paste_attachment(&mut destination, &clip).is_err());
    assert!(attachment_keys(&destination).is_empty());
}

/// `doc` with its catalog's `/AF` naming the file specification filed in the name tree.
fn list_as_associated(mut doc: Document) -> Document {
    let root = doc.root().unwrap();
    let names = doc.resolve(&Object::Ref(root));
    let names = names.as_dict().and_then(|c| c.get(b"Names")).map(|n| doc.resolve(n)).unwrap();
    let embedded = names.as_dict().and_then(|n| n.get(b"EmbeddedFiles")).map(|e| doc.resolve(e)).unwrap();
    let spec = match embedded.as_dict().and_then(|e| e.get(b"Names")).map(|n| doc.resolve(n)).unwrap().as_array().unwrap()[1] {
        Object::Ref(r) => r,
        _ => panic!("the file specification is indirect"),
    };
    doc.update_dict(root, |c| c.set(b"AF".to_vec(), Object::Array(vec![Object::Ref(spec)]))).unwrap();
    doc
}

#[test]
fn a_file_the_catalog_lists_as_associated_is_marked_so_in_its_clip() {
    let listed = list_as_associated(attached("notes.txt", stored(b"x"), &[("AFRelationship", Object::name("Source"))]));
    let clip = copy_attachment(&listed, "notes.txt").unwrap();
    assert!(clip.associated);
    assert_eq!(clip.relationship.as_deref(), Some("Source"));
    // Listed without a relationship entry (the default is Unspecified): still associated.
    let bare = list_as_associated(attached("notes.txt", stored(b"x"), &[]));
    assert!(copy_attachment(&bare, "notes.txt").unwrap().associated);
}

#[test]
fn a_relationship_entry_the_catalog_does_not_list_is_not_an_association() {
    let doc = attached("notes.txt", stored(b"x"), &[("AFRelationship", Object::name("Data"))]);
    let clip = copy_attachment(&doc, "notes.txt").unwrap();
    assert!(!clip.associated, "/AFRelationship means something only for a file the /AF array lists");
    assert_eq!(clip.relationship.as_deref(), Some("Data"));
}

/// A document filing `stream` under `notes.txt`, the stream made by `make` once the document can
/// hand out the indirect objects it names.
fn attached_with(make: impl FnOnce(&mut Document) -> Stream, spec_desc: Option<&str>) -> Document {
    let mut doc = plain();
    let stream = make(&mut doc);
    let file = doc.add(Object::Stream(stream));
    let mut spec = dict([
        ("Type", Object::name("Filespec")),
        ("F", text("notes.txt")),
        ("UF", text("notes.txt")),
        ("EF", Object::Dict(dict([("F", Object::Ref(file))]))),
    ]);
    if let Some(d) = spec_desc {
        spec.set(b"Desc".to_vec(), Object::String(PdfString::literal(d.as_bytes().to_vec())));
    }
    let spec = doc.add(spec);
    let names = dict([("EmbeddedFiles", Object::Dict(dict([("Names", Object::Array(vec![text("notes.txt"), Object::Ref(spec)]))])))]);
    let root = doc.root().unwrap();
    doc.update_dict(root, |c| c.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
    doc
}

#[test]
fn a_stream_whose_decode_parameters_are_an_indirect_object_is_copied_decoded() {
    // Four-byte rows, each led by the PNG "None" row type: a decoder that never reads the
    // parameters hands back the row-type bytes too.
    let source = attached_with(
        |doc| {
            let parms = doc.add(Object::Dict(dict([("Predictor", Object::Int(12)), ("Columns", Object::Int(4))])));
            let mut stream = Stream::flate(dict([("Type", Object::name("EmbeddedFile"))]), b"\x00abcd\x00efgh");
            stream.dict.set(b"DecodeParms".to_vec(), Object::Ref(parms));
            stream
        },
        None,
    );
    let clip = copy_attachment(&source, "notes.txt").unwrap();
    assert_eq!(clip.bytes, b"abcdefgh");
}

#[test]
fn a_media_type_given_by_reference_is_carried() {
    let source = attached_with(
        |doc| {
            let subtype = doc.add(Object::name("text/plain"));
            Stream::from_raw(dict([("Type", Object::name("EmbeddedFile")), ("Subtype", Object::Ref(subtype))]), b"x".to_vec())
        },
        None,
    );
    let clip = copy_attachment(&source, "notes.txt").unwrap();
    assert_eq!(clip.mime.as_deref(), Some("text/plain"));
    let mut destination = plain();
    paste_attachment(&mut destination, &clip).unwrap();
    assert_eq!(copy_attachment(&reopened(&destination), "notes.txt").unwrap().mime.as_deref(), Some("text/plain"));
}

#[test]
fn a_description_is_pasted_exactly_as_written() {
    for description in ["  notes  ", "   "] {
        let source = attached_with(|_| stored(b"x"), Some(description));
        let clip = copy_attachment(&source, "notes.txt").unwrap();
        assert_eq!(clip.description.as_deref(), Some(description));
        let mut destination = plain();
        paste_attachment(&mut destination, &clip).unwrap();
        let landed = copy_attachment(&reopened(&destination), "notes.txt").unwrap();
        assert_eq!(landed.description.as_deref(), Some(description));
    }
}

#[test]
fn adding_an_attachment_still_trims_its_description() {
    let mut doc = plain();
    add_attachment(&mut doc, "a.txt", b"x", Some("  padded  "), None, None).unwrap();
    add_attachment(&mut doc, "b.txt", b"x", Some("   "), None, None).unwrap();
    assert_eq!(copy_attachment(&doc, "a.txt").unwrap().description.as_deref(), Some("padded"));
    assert_eq!(copy_attachment(&doc, "b.txt").unwrap().description, None);
}

#[test]
fn a_key_that_two_entries_carry_is_refused_so_neither_is_taken_for_the_other() {
    let mut doc = attached("notes.txt", stored(b"x"), &[]);
    let second = doc.add(Object::Stream(stored(b"y")));
    let spec =
        doc.add(dict([("Type", Object::name("Filespec")), ("UF", text("other.txt")), ("EF", Object::Dict(dict([("F", Object::Ref(second))])))]));
    let root = doc.root().unwrap();
    let catalog = doc.get(root).as_dict().cloned().unwrap();
    let names = doc.resolve(catalog.get(b"Names").unwrap()).as_dict().cloned().unwrap();
    let tree = doc.resolve(names.get(b"EmbeddedFiles").unwrap()).as_dict().cloned().unwrap();
    let Some(Object::Array(mut pairs)) = tree.get(b"Names").cloned() else { panic!("names") };
    pairs.extend([text("notes.txt"), Object::Ref(spec)]);
    let mut tree = tree;
    tree.set(b"Names".to_vec(), Object::Array(pairs));
    let mut names = names;
    names.set(b"EmbeddedFiles".to_vec(), Object::Dict(tree));
    doc.update_dict(root, |c| c.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
    assert!(copy_attachment(&doc, "notes.txt").is_err());
    assert_eq!(attachment_keys(&doc), ["notes.txt", "notes.txt"]);
}

/// Whether the clip of an attachment whose specification has `related` as its `/RF` says it lists
/// related files. Object 6 of the document is a file and object 7 can't be read.
fn says_related(related: &str) -> bool {
    let bytes = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(note.txt) 4 0 R] >> >> >> endobj\n\
         2 0 obj << /Type /Pages /Kids [] /Count 0 >> endobj\n\
         4 0 obj << /Type /Filespec /F (note.txt) /EF << /F 6 0 R >> /RF {related} >> endobj\n\
         6 0 obj << /Type /EmbeddedFile /Length 5 >>\nstream\nbytes\nendstream endobj\n\
         7 0 obj << /A [ << /B ( >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF"
    );
    let doc = Document::open(Arc::new(bytes.into_bytes())).unwrap();
    copy_attachment(&doc, "note.txt").unwrap().related_files
}

#[test]
fn related_files_that_are_malformed_or_unreadable_count_and_an_empty_list_does_not() {
    for listing in ["<< /F [(a) 6 0 R] >>", "[(a) 6 0 R]", "7 0 R", "<< /F 7 0 R >>"] {
        assert!(says_related(listing), "{listing}");
    }
    for empty in ["<< >>", "<< /F [] >>", "null", "99 0 R"] {
        assert!(!says_related(empty), "{empty}");
    }
}
