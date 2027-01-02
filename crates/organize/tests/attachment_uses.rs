//! What else in a document still uses an attachment's file.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use pdfcraft_organize::{AttachmentUse, add_attachment, attachment_uses, describe_uses};

const ONE_PAGE: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
const TWO_PAGES: &[u8] = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\n4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
const PAGE: ObjRef = ObjRef { num: 3, generation: 0 };
const PAGE_TWO: ObjRef = ObjRef { num: 4, generation: 0 };

fn dict<const N: usize>(entries: [(&str, Object); N]) -> Dict {
    let mut out = Dict::new();
    for (key, value) in entries {
        out.set(key.as_bytes().to_vec(), value);
    }
    out
}

/// A one-page document holding `note.txt`, with the file specification and its stream.
fn attached() -> (Document, ObjRef, ObjRef) {
    attached_in(ONE_PAGE)
}

fn attached_in(bytes: &[u8]) -> (Document, ObjRef, ObjRef) {
    let mut doc = Document::open(Arc::new(bytes.to_vec())).unwrap();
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

fn text(s: &str) -> Object {
    Object::String(PdfString::literal(s.as_bytes().to_vec()))
}

/// The attachments name tree's node (the tree root, held indirectly by `attached`).
fn tree_ref(doc: &Document) -> ObjRef {
    let catalog = doc.get(doc.root().unwrap());
    let names = doc.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    let Some(Object::Ref(tree)) = names.as_dict().unwrap().get(b"EmbeddedFiles").cloned() else { panic!("indirect tree") };
    tree
}

/// A twin specification whose `/EF` names `stream`.
fn twin(doc: &mut Document, stream: ObjRef) -> ObjRef {
    doc.add(dict([("Type", Object::name("Filespec")), ("EF", Object::Dict(dict([("F", Object::Ref(stream))])))]))
}

/// An embedded go-to action for the child file `name`.
fn goto_e(name: Object) -> Object {
    let target = dict([("R", Object::name("C")), ("N", name)]);
    Object::Dict(dict([("S", Object::name("GoToE")), ("D", Object::Array(vec![Object::Int(0), Object::name("Fit")])), ("T", Object::Dict(target))]))
}

fn link(action: Object) -> Object {
    Object::Dict(dict([("Subtype", Object::name("Link")), ("A", action)]))
}

#[test]
fn a_link_that_opens_the_file_by_its_key_is_a_use_however_the_annotation_and_action_are_stored() {
    let (mut doc, _, _) = attached();
    set(&mut doc, PAGE, "Annots", Object::Array(vec![link(goto_e(text("note.txt")))]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }], "direct annotation, direct action");
    let hex = Object::String(PdfString { bytes: b"note.txt".to_vec(), hex: true });
    set(&mut doc, PAGE, "Annots", Object::Array(vec![link(goto_e(hex))]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }], "the key as a hex string");
    let action = doc.add(goto_e(text("note.txt")));
    let annot = doc.add(link(Object::Ref(action)));
    set(&mut doc, PAGE, "Annots", Object::Array(vec![Object::Ref(annot)]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }], "indirect annotation, indirect action");
}

#[test]
fn an_embedded_go_to_that_does_not_name_this_file_as_a_child_is_not_a_use() {
    let (mut doc, _, _) = attached();
    let mut not_a_use = Vec::new();
    not_a_use.push(goto_e(text("other.pdf")));
    let Object::Dict(mut parent) = goto_e(text("note.txt")) else { panic!("dict") };
    parent.set(b"T".to_vec(), Object::Dict(dict([("R", Object::name("P")), ("N", text("note.txt"))])));
    not_a_use.push(Object::Dict(parent));
    let Object::Dict(mut other_root) = goto_e(text("note.txt")) else { panic!("dict") };
    other_root.set(b"F".to_vec(), text("elsewhere.pdf"));
    not_a_use.push(Object::Dict(other_root));
    set(&mut doc, PAGE, "Annots", Object::Array(not_a_use.into_iter().map(link).collect()));
    assert_eq!(uses(&doc), []);
}

#[test]
fn a_null_file_entry_counts_as_no_file_entry() {
    let (mut doc, _, _) = attached();
    let (to_null, missing) = (doc.add(Object::Null), ObjRef { num: 9_999, generation: 0 });
    for (what, f) in
        [("direct null", Object::Null), ("reference to null", Object::Ref(to_null)), ("reference to a missing object", Object::Ref(missing))]
    {
        let Object::Dict(mut action) = goto_e(text("note.txt")) else { panic!("dict") };
        action.set(b"F".to_vec(), f);
        set(&mut doc, PAGE, "Annots", Object::Array(vec![link(Object::Dict(action))]));
        assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }], "{what}");
    }
}

#[test]
fn a_bookmark_that_opens_the_file_is_named_by_its_object_and_a_portfolio_initial_file_by_the_catalog() {
    let (mut doc, _, _) = attached();
    let item = doc.add(dict([("Title", text("go")), ("A", goto_e(text("note.txt")))]));
    let outlines = doc.add(dict([("Type", Object::name("Outlines")), ("First", Object::Ref(item)), ("Last", Object::Ref(item))]));
    let root = doc.root().unwrap();
    set(&mut doc, root, "Outlines", Object::Ref(outlines));
    assert_eq!(uses(&doc), [AttachmentUse::Other(item.num)]);
    set(&mut doc, root, "Outlines", Object::Null);
    set(&mut doc, root, "Collection", Object::Dict(dict([("D", text("note.txt"))])));
    assert_eq!(uses(&doc), [AttachmentUse::Catalog]);
    assert!(!describe_uses(&uses(&doc)).contains("/AF"), "the catalog has no /AF here");
    set(&mut doc, root, "Collection", Object::Dict(dict([("D", text("other.txt"))])));
    assert_eq!(uses(&doc), []);
}

#[test]
fn a_related_file_list_of_another_specification_that_names_the_stream_is_a_use() {
    let (mut doc, _, stream) = attached();
    let related = Object::Dict(dict([("F", Object::Array(vec![text("note.txt"), Object::Ref(stream)]))]));
    let direct = Object::Dict(dict([("Type", Object::name("Filespec")), ("RF", related.clone())]));
    let indirect = doc.add(dict([("Type", Object::name("Filespec")), ("RF", related)]));
    let tree = tree_ref(&doc);
    let names_entry = doc.get(tree).as_dict().unwrap().get(b"Names").cloned().unwrap();
    let Some(list) = doc.resolve(&names_entry).as_array().cloned() else { panic!("array") };
    let own = [list[0].clone(), list[1].clone()];
    let names = |extra: [Object; 2]| Object::Array(own.iter().cloned().chain(extra).collect());
    set(&mut doc, tree, "Names", names([text("z"), direct]));
    assert_eq!(uses(&doc), [AttachmentUse::Attachment("z".into())], "a specification written in the tree");
    set(&mut doc, tree, "Names", names([text("z"), Object::Ref(indirect)]));
    assert_eq!(uses(&doc), [AttachmentUse::Attachment("z".into())], "an indirect specification");
}

#[test]
fn what_only_the_attachments_own_specification_reaches_is_not_a_use_but_a_second_way_in_is() {
    let (mut doc, spec, stream) = attached();
    let files = doc.add(Object::Array(vec![text("note.txt"), Object::Ref(stream)]));
    let related = doc.add(dict([("F", Object::Ref(files))]));
    set(&mut doc, spec, "RF", Object::Ref(related));
    assert_eq!(uses(&doc), [], "an indirect /RF dictionary and array of the attachment's own specification");
    let shared = doc.add(dict([("Type", Object::name("Filespec")), ("RF", Object::Ref(related))]));
    set(&mut doc, PAGE, "AF", Object::Ref(shared));
    assert_eq!(uses(&doc), [AttachmentUse::Other(files.num)], "the same list reached from a page too");
}

#[test]
fn a_specification_written_in_the_tree_does_not_make_what_it_reaches_a_use_either() {
    let (mut doc, spec, stream) = attached();
    let files = doc.add(Object::Array(vec![text("note.txt"), Object::Ref(stream)]));
    set(&mut doc, spec, "RF", Object::Dict(dict([("F", Object::Ref(files))])));
    let direct = doc.get(spec).as_dict().unwrap().clone();
    let tree = tree_ref(&doc);
    set(&mut doc, tree, "Names", Object::Array(vec![text("note.txt"), Object::Dict(direct)]));
    assert_eq!(uses(&doc), []);
    set(&mut doc, PAGE, "AF", Object::Array(vec![Object::Ref(files)]));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)]);
}

/// A file whose xref row says generation 0 for object 5 while its header and every reference to
/// the page say 2 (cos reads either).
fn damaged_generation() -> Document {
    let objects = [
        (1, 0, "<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(note.txt) 5 0 R] >> >> >>"),
        (2, 0, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
        (3, 0, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /AF [5 2 R] >>"),
        (5, 2, "<< /Type /Filespec /F (note.txt) /EF << /F 6 0 R >> >>"),
        (6, 0, "<< /Type /EmbeddedFile /Length 5 >>\nstream\nbytes\nendstream"),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut rows = std::collections::BTreeMap::new();
    for (num, generation, body) in objects {
        rows.insert(num, bytes.len());
        bytes.extend_from_slice(format!("{num} {generation} obj\n{body}\nendobj\n").as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 7\n0000000000 65535 f \n");
    for num in 1..7 {
        match rows.get(&num) {
            Some(offset) => bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes()),
            None => bytes.extend_from_slice(b"0000000000 00000 f \n"),
        }
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    Document::open(Arc::new(bytes)).unwrap()
}

#[test]
fn objects_are_matched_by_number_not_by_number_and_generation() {
    let doc = damaged_generation();
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)]);
}

#[test]
fn an_object_that_is_only_a_reference_leads_to_the_file_along_every_step() {
    let (mut doc, spec, stream) = attached();
    let hop = doc.add(Object::Ref(spec));
    let key = text("note.txt");
    let tree = tree_ref(&doc);
    set(&mut doc, tree, "Names", Object::Array(vec![key, Object::Ref(hop)]));
    assert_eq!(uses(&doc), [], "the entry's own chain is not a use");
    set(&mut doc, PAGE, "AF", Object::Ref(spec));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)], "the specification itself");
    set(&mut doc, PAGE, "AF", Object::Ref(hop));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)], "the hop in the chain");
    set(&mut doc, PAGE, "AF", Object::Null);
    let stream_hop = doc.add(Object::Ref(stream));
    set(&mut doc, spec, "EF", Object::Dict(dict([("F", Object::Ref(stream_hop))])));
    assert_eq!(uses(&doc), [], "a stream behind a hop");
    let other = twin(&mut doc, stream);
    set(&mut doc, PAGE, "AF", Object::Ref(other));
    assert_eq!(uses(&doc), [AttachmentUse::Page(1)], "a specification sharing the stream behind the hop");
}

#[test]
fn a_use_is_named_by_the_page_it_is_on() {
    let (mut doc, spec, _) = attached_in(TWO_PAGES);
    set(&mut doc, PAGE_TWO, "AF", Object::Array(vec![Object::Ref(spec)]));
    assert_eq!(uses(&doc), [AttachmentUse::Page(2)]);
    set(&mut doc, PAGE_TWO, "AF", Object::Null);
    let annot = doc.add(dict([("Subtype", Object::name("FileAttachment")), ("FS", Object::Ref(spec))]));
    set(&mut doc, PAGE_TWO, "Annots", Object::Array(vec![Object::Ref(annot)]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 2 }]);
}

#[test]
fn a_second_specification_that_shares_the_stream_is_named_by_the_page_or_annotation_that_lists_it() {
    let (mut doc, _, stream) = attached_in(TWO_PAGES);
    let second = twin(&mut doc, stream);
    set(&mut doc, PAGE_TWO, "AF", Object::Array(vec![Object::Ref(second)]));
    assert_eq!(uses(&doc), [AttachmentUse::Page(2)], "in a page's /AF");
    set(&mut doc, PAGE_TWO, "AF", Object::Null);
    let annot = doc.add(dict([("Subtype", Object::name("FileAttachment")), ("FS", Object::Ref(second))]));
    set(&mut doc, PAGE, "Annots", Object::Array(vec![Object::Ref(annot)]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }], "as an annotation's /FS");
}

#[test]
fn a_direct_annotation_is_named_as_an_annotation_and_a_shared_annots_array_by_its_first_page() {
    let (mut doc, spec, _) = attached_in(TWO_PAGES);
    let direct = Object::Dict(dict([("Subtype", Object::name("FileAttachment")), ("FS", Object::Ref(spec))]));
    set(&mut doc, PAGE_TWO, "Annots", Object::Array(vec![direct.clone()]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 2 }], "direct in the page");
    set(&mut doc, PAGE_TWO, "Annots", Object::Null);
    let shared = doc.add(Object::Array(vec![direct]));
    set(&mut doc, PAGE, "Annots", Object::Ref(shared));
    set(&mut doc, PAGE_TWO, "Annots", Object::Ref(shared));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }], "direct in an array two pages share");
}

#[test]
fn a_link_that_goes_through_the_file_to_one_inside_it_is_a_use() {
    let (mut doc, _, _) = attached();
    let Object::Dict(mut action) = goto_e(text("note.txt")) else { panic!("dict") };
    let mut target = action.get(b"T").and_then(Object::as_dict).unwrap().clone();
    target.set(b"T".to_vec(), Object::Dict(dict([("R", Object::name("C")), ("N", text("inside.pdf"))])));
    action.set(b"T".to_vec(), Object::Dict(target));
    set(&mut doc, PAGE, "Annots", Object::Array(vec![link(Object::Dict(action))]));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }]);
}

#[test]
fn links_that_share_a_target_or_its_name_are_each_answered_by_it() {
    let (mut doc, _, _) = attached_in(TWO_PAGES);
    let (name, other) = (doc.add(text("note.txt")), doc.add(text("other.pdf")));
    let child = |name: ObjRef| dict([("R", Object::name("C")), ("N", Object::Ref(name))]);
    let (target, elsewhere) = (doc.add(child(name)), doc.add(child(other)));
    let action = |target: ObjRef| link(Object::Dict(dict([("S", Object::name("GoToE")), ("T", Object::Ref(target))])));
    set(&mut doc, PAGE, "Annots", Object::Array(vec![action(elsewhere), action(elsewhere)]));
    assert_eq!(uses(&doc), []);
    for page in [PAGE, PAGE_TWO] {
        set(&mut doc, page, "Annots", Object::Array(vec![action(elsewhere), action(target)]));
    }
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }, AttachmentUse::Annotation { page: 2 }]);
}

#[test]
fn an_annots_entry_that_is_one_annotation_instead_of_a_list_is_still_read() {
    let (mut doc, spec, _) = attached();
    let annot = doc.add(dict([("Subtype", Object::name("FileAttachment")), ("FS", Object::Ref(spec))]));
    set(&mut doc, PAGE, "Annots", Object::Ref(annot));
    assert_eq!(uses(&doc), [AttachmentUse::Annotation { page: 1 }]);
}

#[test]
fn a_tree_behind_a_reference_or_with_kids_written_in_place_is_not_a_use() {
    let (mut doc, _, _) = attached();
    let root = tree(&doc);
    let list = doc.add(root.get(b"Names").cloned().map(|n| (*doc.resolve(&n)).clone()).unwrap());
    let kid = Object::Dict(dict([("Names", Object::Ref(list)), ("Limits", Object::Array(vec![text("note.txt"), text("note.txt")]))]));
    let top = doc.add(dict([("Kids", Object::Array(vec![kid]))]));
    let hop = doc.add(Object::Ref(top));
    let catalog = doc.root().unwrap();
    set(&mut doc, catalog, "Names", Object::Dict(dict([("EmbeddedFiles", Object::Ref(top))])));
    assert_eq!(uses(&doc), [], "kids written in place");
    set(&mut doc, catalog, "Names", Object::Dict(dict([("EmbeddedFiles", Object::Ref(hop))])));
    assert_eq!(uses(&doc), [], "a tree behind a reference");
}
