//! Deleting pages keeps the document part tree (ISO 32000-2 §14.12) true: each part that
//! survives spans the pages it had that survive, a part that loses every page leaves the tree,
//! and nothing in the tree is left pointing at a deleted page.

use std::collections::HashMap;

use super::*;

/// Nine pages, each tagged with its original index (`/Tag`), under a part tree three levels
/// deep. Page 8 belongs to no part.
///
/// ```text
/// Book ─┬─ Chapter A ─┬─ A1  pages 0–1
///       │             └─ A2  pages 2–4   (with /AF and a key of its own)
///       ├─ B              page 5        (no /End; /Start through a reference to a reference)
///       └─ C              pages 6–7     (in a second array of children, held by reference)
/// ```
fn book() -> Document {
    let page = |tag: usize, part: Option<u32>| {
        let part = part.map(|p| format!(" /DPart {p} 0 R")).unwrap_or_default();
        format!("<< /Type /Page /Parent 2 0 R /Tag {tag}{part} >>")
    };
    let bodies: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /DPartRoot 12 0 R >>".into(), // 1
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R] /Count 9 /MediaBox [0 0 200 200] >>".into(), // 2
        page(0, Some(16)),                                            // 3
        page(1, Some(16)),                                            // 4
        page(2, Some(17)),                                            // 5
        page(3, Some(17)),                                            // 6
        page(4, Some(17)),                                            // 7
        page(5, Some(18)),                                            // 8
        page(6, Some(21)),                                            // 9
        page(7, Some(21)),                                            // 10
        page(8, None),                                                // 11
        "<< /Type /DPartRoot /DPartRootNode 13 0 R /NodeNameList [/Book /Chapter /Section] /RecordLevel 1 >>".into(), // 12
        "<< /Type /DPart /Parent 12 0 R /DParts [[14 0 R 18 0 R] 20 0 R] /DPM << /Name (Book) >> >>".into(), // 13
        "<< /Type /DPart /Parent 13 0 R /DParts 15 0 R /DPM << /Name (Chapter A) /Edition 2 >> >>".into(), // 14
        "[[16 0 R 17 0 R]]".into(),                                   // 15
        "<< /Type /DPart /Parent 14 0 R /Start 3 0 R /End 4 0 R /DPM << /Name (A1) >> >>".into(), // 16
        "<< /Type /DPart /Parent 14 0 R /Start 5 0 R /End 7 0 R /DPM << /Name (A2) /Recipient << /Zip (20100) >> >> /AF [22 0 R] /Custom /Kept >>"
            .into(), // 17
        "<< /Type /DPart /Parent 13 0 R /Start 19 0 R /DPM << /Name (B) >> >>".into(), // 18
        "8 0 R".into(),                                               // 19
        "[21 0 R]".into(),                                            // 20
        "<< /Type /DPart /Parent 13 0 R /Start 9 0 R /End 10 0 R /DPM << /Name (C) >> >>".into(), // 21
        "<< /Type /Filespec /F (a2.xml) >>".into(),                   // 22
    ];
    let mut bytes = build(&bodies, "/Root 1 0 R");
    bytes[..8].copy_from_slice(b"%PDF-2.0");
    open(bytes)
}

/// Where a reference leads, through objects that are only a reference.
fn follow(doc: &Document, o: &Object) -> ObjRef {
    let mut at = o.as_ref().unwrap_or_else(|| panic!("{o:?} is not a reference"));
    while let Object::Ref(next) = &*doc.get(at) {
        at = *next;
    }
    at
}

fn name_of(part: &Dict) -> String {
    part.get(b"DPM").and_then(Object::as_dict).and_then(|m| m.get(b"Name")).and_then(Object::as_string).map(PdfString::to_text).unwrap_or_default()
}

/// The leaf parts in tree order, each with the tags of the pages in its range, after checking
/// that the tree is one a reader can follow: every node is a part whose `/Parent` is the node
/// that lists it, every list of children and every array in it has entries, every `/Start` and
/// `/End` is a page of the document with the start not after the end, the ranges go up the
/// document without overlapping, and exactly the pages in a range point back at its part.
fn checked_parts(doc: &Document, what: &str) -> Vec<(String, Vec<i64>)> {
    struct Check<'a> {
        doc: &'a Document,
        what: &'a str,
        pages: Vec<ObjRef>,
        next_free: usize,
        owner: HashMap<ObjRef, ObjRef>,
        leaves: Vec<(String, Vec<i64>)>,
    }
    impl Check<'_> {
        fn page(&self, o: &Object, key: &str, part: &str) -> usize {
            let at = follow(self.doc, o);
            let what = self.what;
            self.pages
                .iter()
                .position(|p| *p == at)
                .unwrap_or_else(|| panic!("{what}: /{key} of {part} is {:?}, not a page of the document", self.doc.get(at)))
        }
        fn node(&mut self, node: ObjRef, parent: ObjRef) {
            let (doc, what) = (self.doc, self.what);
            let held = doc.get(node);
            let part = held.as_dict().unwrap_or_else(|| panic!("{what}: {node} in the part tree is {held:?}"));
            let name = name_of(part);
            assert_eq!(part.name(b"Type"), Some(&b"DPart"[..]), "{what}: {name}");
            assert_eq!(part.reference(b"Parent"), Some(parent), "{what}: /Parent of {name}");
            if let Some(children) = part.get(b"DParts") {
                assert!(!part.contains(b"Start") && !part.contains(b"End"), "{what}: {name} has children and a range");
                let outer = doc.resolve(children).as_array().cloned().unwrap_or_else(|| panic!("{what}: /DParts of {name} is not an array"));
                assert!(!outer.is_empty(), "{what}: {name} has an empty /DParts");
                for inner in outer {
                    let inner = doc.resolve(&inner).as_array().cloned().unwrap_or_else(|| panic!("{what}: /DParts of {name} holds {inner:?}"));
                    assert!(!inner.is_empty(), "{what}: /DParts of {name} holds an empty array");
                    for child in inner {
                        self.node(child.as_ref().unwrap_or_else(|| panic!("{what}: a child of {name} is {child:?}")), node);
                    }
                }
                return;
            }
            let start = self.page(part.get(b"Start").unwrap_or_else(|| panic!("{what}: {name} has no /Start")), "Start", &name);
            let end = part.get(b"End").map_or(start, |end| self.page(end, "End", &name));
            assert!(start <= end, "{what}: {name} ends on page {end}, before it starts on page {start}");
            assert!(start >= self.next_free, "{what}: {name} starts on page {start}, inside or before the part ahead of it");
            self.next_free = end + 1;
            let mut tags = Vec::new();
            for page in &self.pages[start..=end] {
                self.owner.insert(*page, node);
                tags.push(doc.get(*page).as_dict().and_then(|p| p.int(b"Tag")).expect("a tagged page"));
            }
            self.leaves.push((name, tags));
        }
    }
    let pages: Vec<ObjRef> = pages(doc).unwrap().iter().map(|p| p.obj).collect();
    let mut check = Check { doc, what, pages, next_free: 0, owner: HashMap::new(), leaves: Vec::new() };
    if let Some(root) = catalog(doc).get(b"DPartRoot") {
        let root = follow(doc, root);
        let held = doc.get(root);
        let tree = held.as_dict().unwrap_or_else(|| panic!("{what}: /DPartRoot is {held:?}"));
        assert_eq!(tree.name(b"Type"), Some(&b"DPartRoot"[..]), "{what}");
        check.node(tree.reference(b"DPartRootNode").unwrap_or_else(|| panic!("{what}: no /DPartRootNode")), root);
    }
    for page in &check.pages {
        let back = doc.get(*page).as_dict().and_then(|p| p.get(b"DPart").cloned()).map(|part| follow(doc, &part));
        assert_eq!(
            back,
            check.owner.get(page).copied(),
            "{what}: /DPart of the page tagged {:?}",
            doc.get(*page).as_dict().and_then(|p| p.int(b"Tag"))
        );
    }
    check.leaves
}

/// Each part by name, without the entries a deletion may rewrite: what must come through as it was.
fn kept_entries(doc: &Document) -> HashMap<String, Dict> {
    let mut out = HashMap::new();
    for (_, o) in doc.scan_objects() {
        let Some(part) = o.as_dict().filter(|d| d.name(b"Type") == Some(b"DPart")) else { continue };
        let mut rest = part.clone();
        for key in [&b"Start"[..], b"End", b"DParts"] {
            rest.remove(key);
        }
        out.insert(name_of(part), rest);
    }
    out
}

fn leaves(expected: &[(&str, &[i64])]) -> Vec<(String, Vec<i64>)> {
    expected.iter().map(|(name, tags)| ((*name).to_string(), tags.to_vec())).collect()
}

#[test]
fn the_fixture_is_a_valid_part_tree() {
    let expected = leaves(&[("A1", &[0, 1]), ("A2", &[2, 3, 4]), ("B", &[5]), ("C", &[6, 7])]);
    assert_eq!(checked_parts(&book(), "as built"), expected);
    assert_eq!(checked_parts(&full_roundtrip(&book()), "after a full save"), expected);
}

/// The defect: `/Start` and `/End` went on naming a deleted page, which is no object any more.
#[test]
fn a_part_whose_first_or_last_page_is_deleted_spans_the_pages_it_has_left() {
    let mut doc = book();
    delete_pages(&mut doc, &[2]).unwrap();
    assert_eq!(checked_parts(&doc, "first page of A2 deleted"), leaves(&[("A1", &[0, 1]), ("A2", &[3, 4]), ("B", &[5]), ("C", &[6, 7])]));

    let mut doc = book();
    delete_pages(&mut doc, &[4]).unwrap();
    assert_eq!(checked_parts(&doc, "last page of A2 deleted"), leaves(&[("A1", &[0, 1]), ("A2", &[2, 3]), ("B", &[5]), ("C", &[6, 7])]));
}

/// Every shape of deletion, in memory and after each kind of save: the ranges are the original
/// pages that survive, a part with none left is gone from its parent's list (and the list and
/// the parent with it, when it was the last), and the parts that stay keep what they carried.
#[test]
fn deleting_pages_keeps_every_part_range_true_through_both_kinds_of_save() {
    let all: [(&str, &[i64]); 4] = [("A1", &[0, 1]), ("A2", &[2, 3, 4]), ("B", &[5]), ("C", &[6, 7])];
    let cases: [(&str, &[usize]); 11] = [
        ("the first page of a part", &[0]),
        ("the last page of a part", &[7]),
        ("a page inside a part", &[3]),
        ("pages of several parts at once", &[0, 2, 4, 7]),
        ("all but one page of a part", &[2, 3]),
        ("a whole part", &[0, 1]),
        ("a whole part of one page", &[5]),
        ("the only part of an array of children", &[6, 7]),
        ("every part of a chapter", &[0, 1, 2, 3, 4]),
        ("a page of no part", &[8]),
        ("every page of every part", &[0, 1, 2, 3, 4, 5, 6, 7]),
    ];
    for (what, deleted) in cases {
        let expected: Vec<(String, Vec<i64>)> = all
            .iter()
            .map(|(name, tags)| ((*name).to_string(), tags.iter().copied().filter(|t| !deleted.contains(&(*t as usize))).collect::<Vec<_>>()))
            .filter(|(_, tags)| !tags.is_empty())
            .collect();
        let before = kept_entries(&book());
        let mut doc = book();
        delete_pages(&mut doc, deleted).unwrap();
        assert_eq!(checked_parts(&doc, what), expected, "{what}");
        assert_eq!(catalog(&doc).contains(b"DPartRoot"), !expected.is_empty(), "{what}: a tree with no part left is not written");

        // What the surviving parts carried is theirs still: metadata, associated files, own keys, parent.
        let chapter_left = expected.iter().any(|(name, _)| name.starts_with('A'));
        let mut staying: Vec<&str> = expected.iter().map(|(name, _)| name.as_str()).collect();
        staying.extend(chapter_left.then_some("Chapter A"));
        staying.extend((!expected.is_empty()).then_some("Book"));
        let after = kept_entries(&doc);
        for name in staying {
            assert_eq!(after.get(name), before.get(name), "{what}: {name}");
        }

        for (how, saved) in [("incremental save", save_and_reopen(&doc)), ("full save", full_roundtrip(&doc))] {
            let label = format!("{what}, {how}");
            assert_eq!(checked_parts(&saved, &label), expected, "{label}");
            // A part that went is out of the tree (checked above); one that stays has what it had.
            if expected.iter().any(|(name, _)| name == "A2") {
                let a2 = kept_entries(&saved).remove("A2").unwrap_or_else(|| panic!("{label}: A2 is not in the saved file"));
                let file = saved.resolve(&saved.resolve(a2.get(b"AF").expect("/AF kept")).as_array().expect("/AF is an array")[0]);
                assert_eq!(
                    file.as_dict().and_then(|f| f.get(b"F")).and_then(Object::as_string).map(PdfString::to_text).as_deref(),
                    Some("a2.xml"),
                    "{label}"
                );
                assert_eq!(a2.get(b"DPM"), before["A2"].get(b"DPM"), "{label}");
                assert_eq!(a2.name(b"Custom"), Some(&b"Kept"[..]), "{label}");
            }
        }
    }
}

/// A page outside every part costs the tree nothing: no part object is written again.
#[test]
fn a_deletion_that_touches_no_part_rewrites_no_part() {
    let mut doc = book();
    delete_pages(&mut doc, &[8]).unwrap();
    for num in 12..=22 {
        assert!(!doc.is_edited(num), "object {num} of the part tree was rewritten");
    }
}

/// Trees a reader would not write: a part that lists its own ancestor, a part listed twice,
/// entries that are no parts, a range written backwards, a `/Start` that is no page. The walk
/// ends, the parts it can read are repaired, and what it cannot read is left as it was.
#[test]
fn malformed_and_cyclic_part_trees_are_walked_once_and_left_where_unreadable() {
    let set = |doc: &mut Document, num: u32, body: &str| {
        let mut bodies: Vec<String> = vec!["null".to_string(); (num - 1) as usize];
        bodies[0] = "<< /Type /Catalog >>".into();
        bodies.push(body.into());
        let parsed = open(build(&bodies, "/Root 1 0 R"));
        doc.set(ObjRef::new(num, 0), (*parsed.get(ObjRef::new(num, 0))).clone());
    };
    let range = |doc: &Document, num: u32| {
        let held = doc.get(ObjRef::new(num, 0));
        let part = held.as_dict().expect("a part");
        let tag = |key: &[u8]| part.get(key).map(|o| doc.get(follow(doc, o)).as_dict().and_then(|p| p.int(b"Tag")));
        (tag(b"Start"), tag(b"End"))
    };

    // A chapter that lists the root again, and a part listed twice among entries that are no parts.
    let mut doc = book();
    set(&mut doc, 15, "[[16 0 R 17 0 R 13 0 R]]");
    set(&mut doc, 13, "<< /Type /DPart /Parent 12 0 R /DParts [[14 0 R 18 0 R null 18 0 R 7] 20 0 R 3] /DPM << /Name (Book) >> >>");
    // The last page is in no part and names B all the same.
    doc.update_dict(ObjRef::new(11, 0), |p| p.set(b"DPart".to_vec(), Object::Ref(ObjRef::new(18, 0)))).unwrap();
    delete_pages(&mut doc, &[2, 5]).unwrap();
    assert!(!doc.get(ObjRef::new(11, 0)).as_dict().expect("a page").contains(b"DPart"), "a page does not go on naming a part that went");
    assert_eq!(range(&doc, 17), (Some(Some(3)), Some(Some(4))), "A2 starts on the page it has left");
    let book_part = doc.get(ObjRef::new(13, 0));
    let listed = book_part.as_dict().and_then(|p| p.get(b"DParts")).and_then(Object::as_array).cloned().expect("/DParts");
    assert_eq!(
        listed,
        [Object::Array(vec![Object::Ref(ObjRef::new(14, 0)), Object::Null, Object::Int(7)]), Object::Ref(ObjRef::new(20, 0)), Object::Int(3)],
        "B went both times it was listed; what is no part stays"
    );
    assert_eq!(doc.get(ObjRef::new(15, 0)).as_array().map(Vec::len), Some(1), "the array that leads back to the root is kept");

    // A range written backwards is the same pages; a /Start that is no page is left alone.
    let mut doc = book();
    set(&mut doc, 17, "<< /Type /DPart /Parent 14 0 R /Start 7 0 R /End 5 0 R /DPM << /Name (A2) >> >>");
    set(&mut doc, 21, "<< /Type /DPart /Parent 13 0 R /Start 1 0 R /End 10 0 R /DPM << /Name (C) >> >>");
    let unreadable = doc.get(ObjRef::new(21, 0));
    delete_pages(&mut doc, &[4, 7]).unwrap();
    assert_eq!(range(&doc, 17), (Some(Some(2)), Some(Some(3))));
    assert_eq!(doc.get(ObjRef::new(21, 0)), unreadable);

    // Parts nested deeper than any real tree: refused before anything changes.
    let mut doc = book();
    let mut parent = ObjRef::new(13, 0);
    let mut chain = Vec::new();
    for _ in 0..200 {
        let node = doc.add(Object::Null);
        chain.push((node, parent));
        parent = node;
    }
    for (i, (node, parent)) in chain.iter().enumerate() {
        let child = chain.get(i + 1).map_or(ObjRef::new(21, 0), |(next, _)| *next);
        let mut part = Dict::new();
        part.set(b"Type".to_vec(), Object::name("DPart"));
        part.set(b"Parent".to_vec(), Object::Ref(*parent));
        part.set(b"DParts".to_vec(), Object::Array(vec![Object::Array(vec![Object::Ref(child)])]));
        doc.set(*node, part);
    }
    set(&mut doc, 20, &format!("[{} 0 R]", chain[0].0.num));
    let mut doc = save_and_reopen(&doc);
    let refused = delete_pages(&mut doc, &[6]);
    assert!(matches!(&refused, Err(OrganizeError::Invalid(m)) if m.contains("part")), "{refused:?}");
    assert!(!doc.is_modified(), "a refused deletion changes nothing");
    assert_eq!(page_count(&doc).unwrap(), 9);
}
