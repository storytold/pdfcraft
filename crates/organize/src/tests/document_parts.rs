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

/// Object `num` of `doc` becomes what `body` reads as.
fn set_object(doc: &mut Document, num: u32, body: &str) {
    let mut bodies: Vec<String> = vec!["null".to_string(); (num - 1) as usize];
    bodies[0] = "<< /Type /Catalog >>".into();
    bodies.push(body.into());
    let parsed = open(build(&bodies, "/Root 1 0 R"));
    doc.set(ObjRef::new(num, 0), (*parsed.get(ObjRef::new(num, 0))).clone());
}

/// The `/Tag` of the page a part's `key` names; `Some(None)` when it names no page.
fn endpoint(doc: &Document, part: u32, key: &[u8]) -> Option<Option<i64>> {
    let held = doc.get(ObjRef::new(part, 0));
    held.as_dict().expect("a part").get(key).map(|o| doc.resolve(o).as_dict().and_then(|p| p.int(b"Tag")))
}

/// What a part's `/DParts` holds, by value.
fn listed(doc: &Document, part: u32) -> Vec<Object> {
    let held = doc.get(ObjRef::new(part, 0));
    held.as_dict().and_then(|p| p.get(b"DParts")).map(|l| doc.resolve(l)).and_then(|l| l.as_array().cloned()).expect("/DParts")
}

/// A dictionary in a list of parts that says it is something else is not a part: its `/Start`
/// and `/End` are its own business, and it stays in the list when the pages they name go. A
/// dictionary with no `/Type` is still read as a part.
#[test]
fn an_entry_whose_type_is_not_a_part_is_left_as_it_is() {
    let other = "<< /Type /Vendor /Parent 14 0 R /Start 5 0 R /End 7 0 R /DPM << /Name (A2) >> >>";
    // Its first page goes, then every page it names.
    for deleted in [&[2][..], &[2, 3, 4]] {
        let mut doc = book();
        set_object(&mut doc, 17, other);
        let mut doc = save_and_reopen(&doc);
        let before = doc.get(ObjRef::new(17, 0));
        delete_pages(&mut doc, deleted).unwrap();
        assert_eq!(doc.get(ObjRef::new(17, 0)), before, "{deleted:?}: the entry is as it was");
        assert!(!doc.is_edited(17), "{deleted:?}: and was not written again");
        let children = doc.get(ObjRef::new(15, 0)).as_array().cloned();
        assert_eq!(
            children,
            Some(vec![Object::Array(vec![Object::Ref(ObjRef::new(16, 0)), Object::Ref(ObjRef::new(17, 0))])]),
            "{deleted:?}: still listed"
        );
        for (how, saved) in [("incremental save", save_and_reopen(&doc)), ("full save", full_roundtrip(&doc))] {
            let kept = saved.scan_objects().filter(|(_, o)| o.as_dict().is_some_and(|d| d.name(b"Type") == Some(b"Vendor"))).count();
            assert_eq!(kept, 1, "{deleted:?}, {how}");
        }
    }

    let mut doc = book();
    set_object(&mut doc, 21, "<< /Parent 13 0 R /Start 9 0 R /End 10 0 R /DPM << /Name (C) >> >>");
    delete_pages(&mut doc, &[6]).unwrap();
    assert_eq!((endpoint(&doc, 21, b"Start"), endpoint(&doc, 21, b"End")), (Some(Some(7)), Some(Some(7))), "no /Type: read as a part");
}

/// An array of children held as an object and listed more than once is one array: when its
/// last part goes it leaves the list every time it is listed, and nothing that stays leads to
/// the part that went. Listed twice or five thousand times, it is read once.
#[test]
fn an_array_listed_more_than_once_leaves_the_list_every_time() {
    for times in [2, 5000] {
        let mut doc = book();
        set_object(
            &mut doc,
            13,
            &format!("<< /Type /DPart /Parent 12 0 R /DParts [[14 0 R 18 0 R] {}] /DPM << /Name (Book) >> >>", "20 0 R ".repeat(times)),
        );
        let mut doc = save_and_reopen(&doc);
        delete_pages(&mut doc, &[6, 7]).unwrap();
        // With C gone from every place, the tree is one a reader can follow again.
        let expected = leaves(&[("A1", &[0, 1]), ("A2", &[2, 3, 4]), ("B", &[5])]);
        assert_eq!(checked_parts(&doc, "C deleted"), expected, "{times} times");
        for (how, saved) in [("incremental save", save_and_reopen(&doc)), ("full save", full_roundtrip(&doc))] {
            assert_eq!(checked_parts(&saved, how), expected, "{times} times, {how}");
        }
    }

    // One of its two parts goes: the array is written once, where it is, and stays listed.
    let mut doc = book();
    set_object(&mut doc, 15, "[23 0 R 23 0 R]");
    let pair = doc.add(Object::Array(vec![Object::Ref(ObjRef::new(16, 0)), Object::Ref(ObjRef::new(17, 0))]));
    assert_eq!(pair, ObjRef::new(23, 0));
    delete_pages(&mut doc, &[0, 1]).unwrap();
    assert_eq!(doc.get(pair).as_array().cloned(), Some(vec![Object::Ref(ObjRef::new(17, 0))]));
    assert_eq!(listed(&doc, 14), [Object::Ref(pair), Object::Ref(pair)], "what was listed twice before still is");

    // A whole list two parts share: when its parts go, both parents go.
    let mut doc = book();
    let twin = doc.add(Object::Null);
    set_object(&mut doc, twin.num, "<< /Type /DPart /Parent 13 0 R /DParts 15 0 R /DPM << /Name (Twin) >> >>");
    set_object(&mut doc, 13, &format!("<< /Type /DPart /Parent 12 0 R /DParts [[14 0 R 18 0 R {} 0 R] 20 0 R] /DPM << /Name (Book) >> >>", twin.num));
    delete_pages(&mut doc, &[0, 1, 2, 3, 4]).unwrap();
    let expected = leaves(&[("B", &[5]), ("C", &[6, 7])]);
    assert_eq!(checked_parts(&doc, "chapter A deleted"), expected);
    assert_eq!(checked_parts(&full_roundtrip(&doc), "chapter A deleted, full save"), expected);
}

/// An array of children that lists a part whose own list leads back to that array: the walk
/// ends, the part that lost its pages leaves the array, and the part that closes the ring stays.
#[test]
fn an_array_reached_again_while_it_is_read_is_left_where_it_is_reached() {
    let mut doc = book();
    let ring = doc.add(Object::Null);
    set_object(&mut doc, ring.num, "<< /Type /DPart /Parent 13 0 R /DParts [20 0 R] /DPM << /Name (Ring) >> >>");
    set_object(&mut doc, 20, &format!("[21 0 R {} 0 R]", ring.num));
    let mut doc = save_and_reopen(&doc);
    let before = doc.get(ring);
    delete_pages(&mut doc, &[6, 7]).unwrap();
    assert_eq!(doc.get(ObjRef::new(20, 0)).as_array().cloned(), Some(vec![Object::Ref(ring)]), "C went, the ring's part stays");
    assert_eq!(doc.get(ring), before);
    assert_eq!(listed(&doc, 13).len(), 2, "the array still has a part, so the list keeps it");
    assert_eq!(page_count(&doc).unwrap(), 7);
}

/// An `/End` that is there and is no page (an earlier deletion left it so) is not an `/End`
/// left out: how far the part goes is not known. The pages that still name the part keep it,
/// its start moves to the first of them when its first page goes, and the part goes only when
/// no page that names it is left. A full save writes such an `/End` as null, and it is read the
/// same way after one.
#[test]
fn a_part_whose_end_is_no_page_keeps_the_pages_that_name_it() {
    let broken = "<< /Type /DPart /Parent 14 0 R /Start 5 0 R /End 99 0 R /DPM << /Name (A2) >> >>";
    let names_a2 = |doc: &Document| -> Vec<i64> {
        pages(doc)
            .unwrap()
            .iter()
            .filter_map(|p| doc.get(p.obj).as_dict().cloned())
            .filter(|p| p.get(b"DPart").is_some_and(|part| name_of(doc.resolve(part).as_dict().expect("a part")) == "A2"))
            .filter_map(|p| p.int(b"Tag"))
            .collect()
    };
    let a2 = |doc: &Document| doc.scan_objects().find(|(_, o)| o.as_dict().is_some_and(|d| name_of(d) == "A2")).map(|(at, _)| at.num);
    let with_broken_end = || {
        let mut doc = book();
        set_object(&mut doc, 17, broken);
        save_and_reopen(&doc)
    };

    // The first page goes: the two that are left still name the part, and it starts on the first.
    // The same on the file as a full save writes it, where the `/End` is a null.
    for (as_saved, mut doc) in [("a reference to no object", with_broken_end()), ("a null", full_roundtrip(&with_broken_end()))] {
        delete_pages(&mut doc, &[2]).unwrap();
        for (how, saved) in [("in memory", doc.clone()), ("incremental save", save_and_reopen(&doc)), ("full save", full_roundtrip(&doc))] {
            let how = format!("/End is {as_saved}, {how}");
            let part = a2(&saved).unwrap_or_else(|| panic!("{how}: A2 is gone"));
            assert_eq!(names_a2(&saved), [3, 4], "{how}: the surviving pages keep their part");
            assert_eq!(endpoint(&saved, part, b"Start"), Some(Some(3)), "{how}");
            assert_eq!(endpoint(&saved, part, b"End"), Some(None), "{how}: the end is not made up");
            let chapter =
                saved.scan_objects().find(|(_, o)| o.as_dict().is_some_and(|d| name_of(d) == "Chapter A")).map(|(at, _)| at.num).expect("Chapter A");
            let children = saved.resolve(&listed(&saved, chapter)[0]).as_array().cloned().expect("an array of children");
            assert_eq!(children.len(), 2, "{how}: A2 is still listed beside A1");
        }
    }

    // A page that is not its first goes: nothing of the part is written.
    let mut doc = with_broken_end();
    delete_pages(&mut doc, &[3]).unwrap();
    assert!(!doc.is_edited(17));
    assert_eq!(names_a2(&doc), [2, 4]);

    // Every page that names it goes: the part has none left and leaves the tree.
    let mut doc = with_broken_end();
    delete_pages(&mut doc, &[2, 3, 4]).unwrap();
    let expected = leaves(&[("A1", &[0, 1]), ("B", &[5]), ("C", &[6, 7])]);
    assert_eq!(checked_parts(&doc, "A2's pages deleted"), expected);
    assert_eq!(checked_parts(&full_roundtrip(&doc), "A2's pages deleted, full save"), expected);

    // No page names it back at all, and its start goes: it goes too.
    let mut doc = book();
    set_object(&mut doc, 21, "<< /Type /DPart /Parent 13 0 R /Start 9 0 R /End null /DPM << /Name (C) >> >>");
    for page in [9, 10] {
        doc.update_dict(ObjRef::new(page, 0), |p| {
            p.remove(b"DPart");
        })
        .unwrap();
    }
    delete_pages(&mut doc, &[6]).unwrap();
    assert_eq!(checked_parts(&doc, "C's start deleted"), leaves(&[("A1", &[0, 1]), ("A2", &[2, 3, 4]), ("B", &[5])]));
}
