//! Deleting pages keeps the document's parts (`/DPartRoot`, ISO 32000-2 §14.12) naming pages
//! that exist, as one undo step, through saving both ways and reopening.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, SaveOptions, write_full};
use pdfcraft_engine::{DocId, Edit, Session};

fn dict(entries: Vec<(&str, Object)>) -> Dict {
    let mut out = Dict::new();
    for (key, value) in entries {
        out.set(key.as_bytes().to_vec(), value);
    }
    out
}

/// Six pages, each numbered in `/Tag`. Part `A` has the first three and `B` the next two, both
/// under one root part; the last page is in no part. Every page of a part names it back.
fn book(session: &Session) -> Arc<Vec<u8>> {
    let mut doc = Document::open(session.create_blank(300.0, 400.0, 6).unwrap()).unwrap();
    let pages: Vec<ObjRef> = pdfcraft_organize::pages(&doc).unwrap().into_iter().map(|p| p.obj).collect();
    let tree = doc.add(Object::Null);
    let root = doc.add(Object::Null);
    let leaf = |doc: &mut Document, name: &str, first: usize, last: usize| {
        let named = dict(vec![("Name", Object::String(PdfString { bytes: name.as_bytes().to_vec(), hex: false }))]);
        doc.add(Object::Dict(dict(vec![
            ("Type", Object::name("DPart")),
            ("Parent", Object::Ref(root)),
            ("Start", Object::Ref(pages[first])),
            ("End", Object::Ref(pages[last])),
            ("DPM", Object::Dict(named)),
        ])))
    };
    let a = leaf(&mut doc, "A", 0, 2);
    let b = leaf(&mut doc, "B", 3, 4);
    let children = Object::Array(vec![Object::Array(vec![Object::Ref(a), Object::Ref(b)])]);
    doc.set(root, Object::Dict(dict(vec![("Type", Object::name("DPart")), ("Parent", Object::Ref(tree)), ("DParts", children)])));
    doc.set(tree, Object::Dict(dict(vec![("Type", Object::name("DPartRoot")), ("DPartRootNode", Object::Ref(root))])));
    for (index, page) in pages.iter().enumerate() {
        let part = [a, a, a, b, b].get(index).copied();
        doc.update_dict(*page, |p| {
            p.set(b"Tag".to_vec(), Object::Int(index as i64));
            if let Some(part) = part {
                p.set(b"DPart".to_vec(), Object::Ref(part));
            }
        })
        .unwrap();
    }
    doc.update_dict(doc.root().unwrap(), |c| c.set(b"DPartRoot".to_vec(), Object::Ref(tree))).unwrap();
    let mut bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    // Document parts belong to PDF 2.0.
    let header = bytes.get_mut(..8).expect("a header");
    assert!(header.starts_with(b"%PDF-1."));
    header.copy_from_slice(b"%PDF-2.0");
    Arc::new(bytes)
}

/// The leaf parts under the catalog's tree, each with the `/Tag`s of the pages it spans. Fails
/// when a range does not start and end on pages of the document, in order, or when a page and
/// its part do not name each other.
fn parts(bytes: &Arc<Vec<u8>>, what: &str) -> Vec<(String, Vec<i64>)> {
    let doc = Document::open(bytes.clone()).unwrap();
    let pages: Vec<ObjRef> = pdfcraft_organize::pages(&doc).unwrap().into_iter().map(|p| p.obj).collect();
    let tag = |page: ObjRef| doc.get(page).as_dict().and_then(|p| p.int(b"Tag")).unwrap_or_else(|| panic!("{what}: an untagged page"));
    let catalog = doc.get(doc.root().unwrap());
    let mut leaves = Vec::new();
    let mut owner = std::collections::HashMap::new();
    if let Some(tree) = catalog.as_dict().unwrap().get(b"DPartRoot") {
        let tree = doc.resolve(tree);
        let root = tree.as_dict().and_then(|t| t.reference(b"DPartRootNode")).unwrap_or_else(|| panic!("{what}: no root part"));
        let held = doc.get(root);
        let lists = held.as_dict().and_then(|r| r.get(b"DParts")).and_then(Object::as_array).unwrap_or_else(|| panic!("{what}: no /DParts"));
        assert!(!lists.is_empty(), "{what}: an empty /DParts");
        for list in lists {
            let list = list.as_array().unwrap_or_else(|| panic!("{what}: /DParts holds {list:?}"));
            assert!(!list.is_empty(), "{what}: an empty array in /DParts");
            for entry in list {
                let at = entry.as_ref().unwrap_or_else(|| panic!("{what}: a part that is no reference"));
                let part = doc.get(at);
                let part = part.as_dict().unwrap_or_else(|| panic!("{what}: {at:?} is no part"));
                assert_eq!(part.reference(b"Parent"), Some(root), "{what}");
                let position = |key: &[u8]| {
                    let page = part.reference(key).unwrap_or_else(|| panic!("{what}: no /{}", String::from_utf8_lossy(key)));
                    pages
                        .iter()
                        .position(|p| *p == page)
                        .unwrap_or_else(|| panic!("{what}: /{} is {:?}, no page of the document", String::from_utf8_lossy(key), doc.get(page)))
                };
                let (start, end) = (position(b"Start"), position(b"End"));
                assert!(start <= end, "{what}: a range written backwards");
                let name =
                    part.get(b"DPM").and_then(Object::as_dict).and_then(|m| m.get(b"Name")).and_then(Object::as_string).map(PdfString::to_text);
                for page in &pages[start..=end] {
                    assert!(owner.insert(*page, at).is_none(), "{what}: a page in two parts");
                }
                leaves.push((name.unwrap_or_else(|| panic!("{what}: /DPM lost")), pages[start..=end].iter().map(|p| tag(*p)).collect()));
            }
        }
    }
    for page in &pages {
        let back = doc.get(*page).as_dict().and_then(|p| p.reference(b"DPart"));
        assert_eq!(back, owner.get(page).copied(), "{what}: /DPart of page {}", tag(*page));
    }
    leaves
}

fn both_saves(session: &Session, id: DocId, what: &str) -> [(String, Arc<Vec<u8>>); 2] {
    [(format!("{what}, incremental save"), session.save_bytes(id).unwrap()), (format!("{what}, full save"), session.save_full_bytes(id).unwrap())]
}

#[test]
fn deleting_pages_keeps_the_document_parts_true_through_undo_redo_and_both_kinds_of_save() {
    let leaves = |expected: &[(&str, &[i64])]| expected.iter().map(|(name, tags)| ((*name).to_string(), tags.to_vec())).collect::<Vec<_>>();
    let whole = leaves(&[("A", &[0, 1, 2]), ("B", &[3, 4])]);
    let mut session = Session::new();
    session.set_javascript(false);
    let bytes = book(&session);
    assert_eq!(parts(&bytes, "as built"), whole);
    let id = session.open("Book.pdf", None, bytes, None).unwrap();

    // The first page of A and both pages of B go: A starts on the page it has left, B is gone.
    session.apply(id, Edit::DeletePages { pages: vec![0, 3, 4] }).unwrap();
    let repaired = leaves(&[("A", &[1, 2])]);
    for (what, bytes) in both_saves(&session, id, "deleted") {
        assert_eq!(parts(&bytes, &what), repaired, "{what}");
        // Reopened from the saved bytes alone, the parts follow further deletions too.
        let mut reopened = Session::new();
        reopened.set_javascript(false);
        let again = reopened.open("Book.pdf", None, bytes, None).unwrap();
        reopened.apply(again, Edit::DeletePages { pages: vec![1] }).unwrap();
        for (what, bytes) in both_saves(&reopened, again, &format!("{what}, reopened, last page of A deleted")) {
            assert_eq!(parts(&bytes, &what), leaves(&[("A", &[1])]), "{what}");
        }
    }

    // One step back brings the pages and the parts as they were; one forward repairs them again.
    session.undo(id).unwrap();
    for (what, bytes) in both_saves(&session, id, "undone") {
        assert_eq!(parts(&bytes, &what), whole, "{what}");
    }
    session.redo(id).unwrap();
    for (what, bytes) in both_saves(&session, id, "redone") {
        assert_eq!(parts(&bytes, &what), repaired, "{what}");
    }
}

/// The names of the parts the root part lists, in order and as often as listed; the `/Tag` of
/// the page part `A` starts on; and the tags of the pages that name `A` back.
fn listed_start_and_pages_of_a(bytes: &Arc<Vec<u8>>, what: &str) -> (Vec<String>, Option<i64>, Vec<i64>) {
    let doc = Document::open(bytes.clone()).unwrap();
    let name =
        |part: &Dict| part.get(b"DPM").and_then(Object::as_dict).and_then(|m| m.get(b"Name")).and_then(Object::as_string).map(PdfString::to_text);
    let tag = |page: &Object| doc.resolve(page).as_dict().and_then(|p| p.int(b"Tag"));
    let catalog = doc.get(doc.root().unwrap());
    let tree = doc.resolve(catalog.as_dict().unwrap().get(b"DPartRoot").unwrap_or_else(|| panic!("{what}: no part tree")));
    let root = doc.resolve(tree.as_dict().and_then(|t| t.get(b"DPartRootNode")).unwrap_or_else(|| panic!("{what}: no root part")));
    let lists = doc.resolve(root.as_dict().and_then(|r| r.get(b"DParts")).unwrap_or_else(|| panic!("{what}: no /DParts")));
    let mut listed = Vec::new();
    let mut start = None;
    for list in lists.as_array().unwrap_or_else(|| panic!("{what}: /DParts is no array")) {
        let list = doc.resolve(list);
        for entry in list.as_array().unwrap_or_else(|| panic!("{what}: /DParts holds {list:?}")) {
            let part = doc.resolve(entry);
            let part = part.as_dict().unwrap_or_else(|| panic!("{what}: {entry:?} is no part"));
            let name = name(part).unwrap_or_else(|| panic!("{what}: /DPM lost"));
            if name == "A" {
                start = part.get(b"Start").and_then(tag);
            }
            listed.push(name);
        }
    }
    let naming = pdfcraft_organize::pages(&doc)
        .unwrap()
        .into_iter()
        .filter_map(|p| doc.get(p.obj).as_dict().cloned())
        .filter(|p| p.get(b"DPart").is_some_and(|part| doc.resolve(part).as_dict().and_then(name).as_deref() == Some("A")))
        .filter_map(|p| p.int(b"Tag"))
        .collect();
    (listed, start, naming)
}

/// Two shapes a file can have that a writer would not choose, through the engine: `B` in an
/// array of its own that is an object and is listed twice, and `A` with an `/End` that leads to
/// no page. Deleting the first page of `A` and all of `B` takes `B` out both times, moves the
/// start of `A` to the first page it has left and keeps the pages of `A` naming it; undo and
/// redo give each state back, in both kinds of save.
#[test]
fn a_twice_listed_array_and_an_end_that_is_no_page_follow_undo_redo_and_both_kinds_of_save() {
    let mut session = Session::new();
    session.set_javascript(false);
    let mut doc = Document::open(book(&session)).unwrap();
    let tree = doc.get(doc.root().unwrap()).as_dict().and_then(|c| c.reference(b"DPartRoot")).expect("a part tree");
    let root = doc.get(tree).as_dict().and_then(|t| t.reference(b"DPartRootNode")).expect("a root part");
    let children =
        doc.get(root).as_dict().and_then(|r| r.get(b"DParts")).and_then(Object::as_array).and_then(|l| l[0].as_array()).cloned().expect("children");
    let (a, b) = (children[0].as_ref().expect("A"), children[1].as_ref().expect("B"));
    let own = doc.add(Object::Array(vec![Object::Ref(b)]));
    let lists = Object::Array(vec![Object::Array(vec![Object::Ref(a)]), Object::Ref(own), Object::Ref(own)]);
    doc.update_dict(root, |r| r.set(b"DParts".to_vec(), lists)).unwrap();
    let nowhere = doc.add(Object::Null);
    doc.update_dict(a, |p| p.set(b"End".to_vec(), Object::Ref(nowhere))).unwrap();
    let bytes = Arc::new(write_full(&doc, &SaveOptions::default()).unwrap());

    let names = |listed: &[&str]| listed.iter().map(|name| (*name).to_string()).collect::<Vec<_>>();
    let whole = (names(&["A", "B", "B"]), Some(0), vec![0, 1, 2]);
    let repaired = (names(&["A"]), Some(1), vec![1, 2]);
    assert_eq!(listed_start_and_pages_of_a(&bytes, "as built"), whole);
    let id = session.open("Book.pdf", None, bytes, None).unwrap();

    session.apply(id, Edit::DeletePages { pages: vec![0, 3, 4] }).unwrap();
    for (what, bytes) in both_saves(&session, id, "deleted") {
        assert_eq!(listed_start_and_pages_of_a(&bytes, &what), repaired, "{what}");
    }
    session.undo(id).unwrap();
    for (what, bytes) in both_saves(&session, id, "undone") {
        assert_eq!(listed_start_and_pages_of_a(&bytes, &what), whole, "{what}");
    }
    session.redo(id).unwrap();
    for (what, bytes) in both_saves(&session, id, "redone") {
        assert_eq!(listed_start_and_pages_of_a(&bytes, &what), repaired, "{what}");
    }
}
