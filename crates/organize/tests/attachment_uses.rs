//! What else in a document still uses an attachment's file.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_organize::{AttachmentUse, add_attachment, attachment_uses, describe_uses};

const ONE_PAGE: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
const PAGE: ObjRef = ObjRef { num: 3, generation: 0 };

fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dict {
    let mut out = Dict::new();
    for (key, value) in entries {
        out.set(key.as_bytes().to_vec(), value);
    }
    out
}

/// A one-page document holding `note.txt`, with the file specification and its stream.
fn attached() -> (Document, ObjRef, ObjRef) {
    let mut doc = Document::open(Arc::new(ONE_PAGE.to_vec())).unwrap();
    add_attachment(&mut doc, "note.txt", b"bytes", None, None, None).unwrap();
    let root = doc.root().unwrap();
    let catalog = doc.get(root);
    let names = doc.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    let tree = doc.resolve(names.as_dict().unwrap().get(b"EmbeddedFiles").unwrap());
    let list = doc.resolve(tree.as_dict().unwrap().get(b"Names").unwrap());
    let Object::Ref(spec) = list.as_array().unwrap()[1] else { panic!("indirect specification") };
    let ef = doc.resolve(doc.get(spec).as_dict().unwrap().get(b"EF").unwrap());
    let Object::Ref(stream) = *ef.as_dict().unwrap().get(b"F").unwrap() else { panic!("indirect stream") };
    (doc, spec, stream)
}

fn uses(doc: &Document) -> Vec<AttachmentUse> {
    attachment_uses(doc, "note.txt").unwrap()
}

fn set(doc: &mut Document, object: ObjRef, key: &str, value: Object) {
    doc.update_dict(object, |d| d.set(key.as_bytes().to_vec(), value)).unwrap();
}

#[test]
fn a_file_nothing_else_refers_to_has_no_uses() {
    let (doc, _, _) = attached();
    assert_eq!(uses(&doc), []);
}

#[test]
fn the_catalogs_af_is_a_use_direct_or_in_an_indirect_array() {
    let (mut doc, spec, _) = attached();
    let root = doc.root().unwrap();
    set(&mut doc, root, "AF", Object::Array(vec![Object::Ref(spec)]));
    assert_eq!(uses(&doc), [AttachmentUse::Catalog]);
    let list = doc.add(Object::Array(vec![Object::Ref(spec)]));
    set(&mut doc, root, "AF", Object::Ref(list));
    assert_eq!(uses(&doc), [AttachmentUse::Catalog]);
}

#[test]
fn a_pages_af_is_named_by_its_page_direct_or_in_an_indirect_array() {
    let (mut doc, spec, _) = attached();
    set(&mut doc, PAGE, "AF", Object::Ref(spec));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)]);
    let list = doc.add(Object::Array(vec![Object::Ref(spec)]));
    set(&mut doc, PAGE, "AF", Object::Ref(list));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)]);
}

#[test]
fn an_annotation_is_named_by_its_page_whether_it_lists_the_file_or_attaches_it() {
    let (mut doc, spec, _) = attached();
    let annot = doc.add(dict([("Type", Object::name("Annot")), ("Subtype", Object::name("FileAttachment")), ("FS", Object::Ref(spec))]));
    set(&mut doc, PAGE, "Annots", Object::Array(vec![Object::Ref(annot)]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }]);
    set(&mut doc, annot, "FS", Object::Null);
    let list = doc.add(Object::Array(vec![Object::Ref(spec)]));
    set(&mut doc, annot, "AF", Object::Ref(list));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }]);
}

#[test]
fn other_objects_are_named_by_number() {
    let (mut doc, spec, _) = attached();
    let properties = doc.add(dict([("MC0", Object::Dict(dict([("AF", Object::Ref(spec))])))]));
    set(&mut doc, PAGE, "Resources", Object::Dict(dict([("Properties", Object::Ref(properties))])));
    assert_eq!(uses(&doc), [AttachmentUse::Other(properties.num)]);
}

#[test]
fn a_second_entry_for_the_same_file_is_a_use() {
    let (mut doc, spec, stream) = attached();
    let other = doc.add(dict([("Type", Object::name("Filespec")), ("EF", Object::Dict(dict([("F", Object::Ref(stream))])))]));
    let root = doc.root().unwrap();
    let names = doc.get(root).as_dict().unwrap().get(b"Names").cloned().unwrap();
    let Object::Dict(names) = names else { panic!("direct names") };
    let Some(Object::Ref(tree)) = names.get(b"EmbeddedFiles").cloned() else { panic!("tree") };
    let key = |s: &str| Object::String(pdfcraft_cos::PdfString::literal(s.as_bytes().to_vec()));
    set(&mut doc, tree, "Names", Object::Array(vec![key("a"), Object::Ref(spec), key("note.txt"), Object::Ref(spec), key("z"), Object::Ref(other)]));
    assert_eq!(attachment_uses(&doc, "note.txt").unwrap(), [AttachmentUse::Attachment("a".into()), AttachmentUse::Attachment("z".into())]);
}

#[test]
fn a_specification_that_shares_the_stream_is_a_use() {
    let (mut doc, _, stream) = attached();
    let twin = doc.add(dict([("Type", Object::name("Filespec")), ("EF", Object::Dict(dict([("F", Object::Ref(stream))])))]));
    let root = doc.root().unwrap();
    set(&mut doc, root, "Extra", Object::Ref(twin));
    assert_eq!(uses(&doc), [AttachmentUse::Other(twin.num)]);
}

#[test]
fn a_specification_written_in_the_name_tree_itself_can_only_share_its_stream() {
    let (mut doc, spec, stream) = attached();
    let direct = doc.get(spec).as_dict().unwrap().clone();
    let root = doc.root().unwrap();
    let names = doc.get(root).as_dict().unwrap().get(b"Names").cloned().unwrap();
    let Object::Dict(names) = names else { panic!("direct names") };
    let Some(Object::Ref(tree)) = names.get(b"EmbeddedFiles").cloned() else { panic!("tree") };
    let key = Object::String(pdfcraft_cos::PdfString::literal(b"note.txt".to_vec()));
    set(&mut doc, tree, "Names", Object::Array(vec![key, Object::Dict(direct)]));
    assert_eq!(uses(&doc), []);
    let twin = doc.add(dict([("Type", Object::name("Filespec")), ("EF", Object::Dict(dict([("F", Object::Ref(stream))])))]));
    set(&mut doc, PAGE, "AF", Object::Ref(twin));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)]);
}

#[test]
fn an_object_nothing_reaches_is_not_a_use() {
    let (mut doc, spec, _) = attached();
    doc.add(dict([("AF", Object::Array(vec![Object::Ref(spec)]))]));
    assert_eq!(uses(&doc), [], "a leftover object is not the document using the file");
}

#[test]
fn removing_the_association_lets_the_cut_through() {
    let (mut doc, spec, _) = attached();
    set(&mut doc, PAGE, "AF", Object::Ref(spec));
    assert!(!uses(&doc).is_empty());
    set(&mut doc, PAGE, "AF", Object::Null);
    assert_eq!(uses(&doc), []);
}

#[test]
fn a_document_with_an_unreadable_reachable_object_is_refused_not_passed() {
    let bytes = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R /Extra 4 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\n4 0 obj << /A [ << /B ( >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
    let mut doc = Document::open(Arc::new(bytes.to_vec())).unwrap();
    add_attachment(&mut doc, "note.txt", b"bytes", None, None, None).unwrap();
    let why = attachment_uses(&doc, "note.txt").unwrap_err().to_string();
    assert!(why.contains("could not check") && why.contains("object 4"), "{why}");
}

#[test]
fn the_list_names_the_first_few_and_counts_the_rest() {
    let many: Vec<AttachmentUse> = (1..=8).map(AttachmentUse::Page).collect();
    let text = describe_uses(&many);
    assert!(text.contains("page 1") && text.contains("page 5") && !text.contains("page 6"), "{text}");
    assert!(text.ends_with("and 3 more"), "{text}");
    assert_eq!(describe_uses(&many[..2]), "page 1, page 2");
}

/// The attachments name tree of `doc`, resolved.
fn tree(doc: &Document) -> Dict {
    let catalog = doc.get(doc.root().unwrap());
    let names = doc.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    doc.resolve(names.as_dict().unwrap().get(b"EmbeddedFiles").unwrap()).as_dict().unwrap().clone()
}

#[test]
fn an_attachments_own_tree_and_ef_are_not_uses_however_they_are_stored() {
    let (mut doc, spec, _) = attached();
    let root = doc.root().unwrap();
    let list = doc.resolve(tree(&doc).get(b"Names").unwrap()).as_ref().clone();

    let indirect = doc.add(list.clone());
    set(&mut doc, root, "Names", Object::Dict(dict([("EmbeddedFiles", Object::Dict(dict([("Names", Object::Ref(indirect))])))])));
    assert_eq!(uses(&doc), [], "an indirect entry array under a direct tree root");

    let leaf = doc.add(Object::Dict(dict([("Names", list)])));
    let kids = doc.add(Object::Array(vec![Object::Ref(leaf)]));
    set(&mut doc, root, "Names", Object::Dict(dict([("EmbeddedFiles", Object::Dict(dict([("Kids", Object::Ref(kids))])))])));
    assert_eq!(uses(&doc), [], "an indirect kid under a direct tree root");

    let ef = doc.resolve(doc.get(spec).as_dict().unwrap().get(b"EF").unwrap()).as_ref().clone();
    let ef = doc.add(ef);
    set(&mut doc, spec, "EF", Object::Ref(ef));
    assert_eq!(uses(&doc), [], "an indirect /EF");

    let other = doc.add(Object::Dict(dict([("Type", Object::name("Filespec")), ("EF", Object::Ref(ef))])));
    set(&mut doc, PAGE, "AF", Object::Ref(other));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)], "another specification shares the /EF");
}

#[test]
fn a_stream_shared_through_either_ef_entry_is_a_use() {
    let (mut doc, spec, stream) = attached();
    let wide = doc.add(doc.get(stream).as_ref().clone());
    set(&mut doc, spec, "EF", Object::Dict(dict([("F", Object::Ref(stream)), ("UF", Object::Ref(wide))])));
    assert_eq!(uses(&doc), []);
    let other = doc.add(Object::Dict(dict([("EF", Object::Dict(dict([("F", Object::Ref(stream))])))])));
    set(&mut doc, PAGE, "AF", Object::Ref(other));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)]);
}
