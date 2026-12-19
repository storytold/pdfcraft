//! The resolving getters (`pdfcraft_cos::read`, #7791): what a value given by reference reads as,
//! and that "absent" and "can't be read" stay apart.

use std::sync::Arc;

use pdfcraft_cos::read::{MAX_REFERENCES, Read, Unread};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// A file of `objects` (number, generation, body); object 1 is the catalog. An object written as
/// `None` gets an xref row that points into the header, where no object can be read.
fn file(objects: &[(u32, u16, Option<&str>)]) -> Document {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut rows = Vec::new();
    for (num, generation, body) in objects {
        let offset = match body {
            Some(body) => {
                let at = bytes.len();
                bytes.extend_from_slice(format!("{num} {generation} obj\n{body}\nendobj\n").as_bytes());
                at
            }
            None => 1,
        };
        rows.push((*num, offset, *generation));
    }
    rows.sort_unstable();
    let size = rows.last().map_or(1, |(num, _, _)| num + 1);
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
    for num in 0..size {
        match rows.iter().find(|(n, _, _)| *n == num) {
            Some((_, offset, generation)) => bytes.extend_from_slice(format!("{offset:010} {generation:05} n \n").as_bytes()),
            None => bytes.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    Document::open(Arc::new(bytes)).expect("the fixture opens")
}

/// The dictionary `body` read from a file with `others` beside it: it is the catalog, and object 90
/// its empty page tree.
fn dict_in(body: &str, others: &[(u32, u16, Option<&str>)]) -> (Document, Dict) {
    let catalog = body.replacen("<<", "<< /Type /Catalog /Pages 90 0 R", 1);
    let mut objects = vec![(1, 0, Some(catalog.as_str())), (90, 0, Some("<< /Type /Pages /Kids [] /Count 0 >>"))];
    objects.extend_from_slice(others);
    let doc = file(&objects);
    // The fixture is read through its own cross-reference table, not rebuilt from object headers.
    assert!(!doc.reconstructed(), "{:?}", doc.repair_log());
    let d = doc.get(ObjRef::new(1, 0)).as_dict().cloned().expect("object 1 is a dictionary");
    (doc, d)
}

#[test]
fn a_name_by_reference_reads_as_the_same_name_written_in_place() {
    let (doc, d) = dict_in("<< /Direct /Form /ByRef 2 0 R >>", &[(2, 0, Some("/Form"))]);
    let direct = doc.name_of(&d, b"Direct").unwrap().unwrap();
    let by_ref = doc.name_of(&d, b"ByRef").unwrap().unwrap();
    assert_eq!(&*by_ref, &*direct);
    assert!(by_ref.hops() > direct.hops(), "a reference counts as a hop, a value in place doesn't");
    // The direct read the getter replaces misses it.
    assert!(d.name(b"ByRef").is_none());
}

#[test]
fn a_chain_of_two_references_is_followed_and_counted() {
    let (doc, d) = dict_in("<< /One 2 0 R /Two 3 0 R >>", &[(2, 0, Some("/Image")), (3, 0, Some("2 0 R"))]);
    let one = doc.name_of(&d, b"One").unwrap().unwrap();
    let two = doc.name_of(&d, b"Two").unwrap().unwrap();
    assert_eq!(&*two, &*one);
    assert!(two.hops() > one.hops(), "a reference to a reference is one hop more, so a placing read can refuse it");
    assert_eq!(doc.target_of(&d, b"Two").unwrap(), Some(ObjRef::new(2, 0)), "the identity is the object the chain reaches");
}

#[test]
fn a_cycle_of_references_is_an_error_not_an_absent_value() {
    let (doc, d) = dict_in("<< /Loop 2 0 R /Self 4 0 R >>", &[(2, 0, Some("3 0 R")), (3, 0, Some("2 0 R")), (4, 0, Some("4 0 R"))]);
    for key in [b"Loop".as_slice(), b"Self"] {
        assert!(matches!(doc.name_of(&d, key), Err(Unread::Cycle(_))));
        assert!(matches!(doc.target_of(&d, key), Err(Unread::Cycle(_))));
    }
}

#[test]
fn a_chain_past_the_limit_is_an_error() {
    // Objects 2 to MAX_REFERENCES + 2 each refer to the next; the last is a name.
    let last = u32::try_from(MAX_REFERENCES).unwrap() + 2;
    let bodies: Vec<(u32, String)> = (2..=last).map(|n| (n, if n == last { "/Form".to_owned() } else { format!("{} 0 R", n + 1) })).collect();
    let mut others: Vec<(u32, u16, Option<&str>)> = bodies.iter().map(|(n, b)| (*n, 0, Some(b.as_str()))).collect();
    // `/Near` starts close enough to the end to reach it.
    let near = format!("{} 0 R", last - 1);
    others.push((last + 1, 0, Some(near.as_str())));
    let (doc, d) = dict_in(&format!("<< /Far 2 0 R /Near {} 0 R >>", last + 1), &others);
    assert!(matches!(doc.name_of(&d, b"Far"), Err(Unread::TooDeep)));
    assert!(doc.name_of(&d, b"Near").unwrap().is_some());
}

#[test]
fn a_ring_as_long_as_the_limit_is_a_cycle_not_too_deep() {
    // Objects 2 to `len + 1` each refer to the next, and the last back to object 2: the limit's own
    // length and one less, so the last reference read is the one that closes the ring.
    let max = u32::try_from(MAX_REFERENCES).unwrap();
    for len in [max - 1, max] {
        let last = len + 1;
        let bodies: Vec<(u32, String)> = (2..=last).map(|n| (n, format!("{} 0 R", if n == last { 2 } else { n + 1 }))).collect();
        let others: Vec<(u32, u16, Option<&str>)> = bodies.iter().map(|(n, b)| (*n, 0, Some(b.as_str()))).collect();
        let (doc, d) = dict_in("<< /Ring 2 0 R >>", &others);
        assert!(matches!(doc.name_of(&d, b"Ring"), Err(Unread::Cycle(_))), "a ring of {len}: {:?}", doc.name_of(&d, b"Ring"));
        assert!(matches!(doc.target_of(&d, b"Ring"), Err(Unread::Cycle(_))), "a ring of {len}");
    }
}

#[test]
fn a_reference_of_another_generation_reads_as_null_as_document_get_reads_it() {
    let (doc, d) = dict_in("<< /Stale 2 0 R /Current 2 1 R >>", &[(2, 1, Some("/Form"))]);
    assert!(doc.name_of(&d, b"Current").unwrap().is_some());
    assert!(doc.name_of(&d, b"Stale").unwrap().is_none());
    assert_eq!(doc.target_of(&d, b"Stale").unwrap(), None);
    assert!(matches!(*doc.get(ObjRef::new(2, 0)), Object::Null), "the getter agrees with Document::get");
}

#[test]
fn null_and_absent_read_as_none_directly_and_by_reference() {
    let (doc, d) = dict_in("<< /Null null /NullRef 2 0 R /Nowhere 9 0 R >>", &[(2, 0, Some("null"))]);
    for key in [b"Null".as_slice(), b"NullRef", b"Nowhere", b"Absent"] {
        assert!(doc.value_of(&d, key).unwrap().is_none(), "{}", String::from_utf8_lossy(key));
        assert!(doc.name_of(&d, key).unwrap().is_none());
        assert!(doc.nums_of(&d, key, 6).unwrap().is_none());
    }
}

#[test]
fn an_unloadable_reference_is_an_error_where_resolve_reads_null() {
    let (doc, d) = dict_in("<< /Broken 2 0 R /Behind 3 0 R >>", &[(2, 0, None), (3, 0, Some("2 0 R"))]);
    assert!(matches!(*doc.resolve(d.get(b"Broken").unwrap()), Object::Null), "resolve can't tell it from absent");
    for key in [b"Broken".as_slice(), b"Behind"] {
        assert_eq!(doc.name_of(&d, key).map(|n| n.is_some()), Err(Unread::Unloadable(ObjRef::new(2, 0))));
        assert_eq!(doc.int_of(&d, key), Err(Unread::Unloadable(ObjRef::new(2, 0))));
        assert_eq!(doc.target_of(&d, key), Err(Unread::Unloadable(ObjRef::new(2, 0))));
    }
}

#[test]
fn a_value_of_the_wrong_type_is_an_error_not_an_absent_value() {
    let (doc, d) = dict_in("<< /Int 2 0 R /Name /Form /Arr [1 2 0 R /X] /Dict << >> /Direct << /A 1 >> >>", &[(2, 0, Some("7"))]);
    assert_eq!(doc.int_of(&d, b"Int"), Ok(Some(7)));
    assert!(matches!(doc.name_of(&d, b"Int"), Err(Unread::WrongType)));
    assert_eq!(doc.int_of(&d, b"Name"), Err(Unread::WrongType));
    assert!(matches!(doc.dict_of(&d, b"Name"), Err(Unread::WrongType)));
    assert!(matches!(doc.array_of(&d, b"Dict"), Err(Unread::WrongType)));
    // Every entry of a list of numbers is read, and one that isn't a number fails the list.
    assert_eq!(doc.nums_of(&d, b"Arr", 6), Err(Unread::WrongType));
    // A value written in place has no identity to compare.
    assert_eq!(doc.target_of(&d, b"Direct"), Err(Unread::WrongType));
}

#[test]
fn numbers_given_by_reference_are_read_and_their_hops_counted() {
    let (doc, d) = dict_in(
        "<< /Direct [1 0 0 1 5 6] /Entry [1 0 0 1 2 0 R 6] /Deep 3 0 R >>",
        &[(2, 0, Some("5")), (3, 0, Some("4 0 R")), (4, 0, Some("[1 0 0 1 5 6]"))],
    );
    let direct = doc.nums_of(&d, b"Direct", 6).unwrap().unwrap();
    let entry = doc.nums_of(&d, b"Entry", 6).unwrap().unwrap();
    let deep = doc.nums_of(&d, b"Deep", 6).unwrap().unwrap();
    assert_eq!(&*entry, &*direct);
    assert_eq!(&*deep, &*direct);
    assert!(direct.hops() < entry.hops() && entry.hops() < deep.hops(), "the one-hop rule can tell each apart");
}

#[test]
fn numbers_past_the_bound_are_refused_before_any_entry_is_read() {
    // The seventh entry can't be loaded: read, it would be that error.
    let (doc, d) = dict_in("<< /Seven [1 0 0 1 5 6 2 0 R] >>", &[(2, 0, None)]);
    assert_eq!(doc.nums_of(&d, b"Seven", 7), Err(Unread::Unloadable(ObjRef::new(2, 0))), "within the bound every entry is read");
    assert_eq!(doc.nums_of(&d, b"Seven", 6), Err(Unread::WrongType), "past it, none is");
}

#[test]
fn an_entry_and_a_key_that_reach_one_object_have_the_same_identity() {
    // `/Annots [6 0 R]`, where object 6 is `7 0 R`, and a reply's `/IRT 6 0 R`: both name object 7.
    let (doc, d) = dict_in("<< /Annots [2 0 R] /IRT 2 0 R /Direct [<< >>] >>", &[(2, 0, Some("3 0 R")), (3, 0, Some("<< /Subtype /Text >>"))]);
    let entry = doc.array_of(&d, b"Annots").unwrap().unwrap();
    let first = entry.first().unwrap();
    assert_eq!(doc.target(first).unwrap(), doc.target_of(&d, b"IRT").unwrap());
    assert_ne!(first.as_ref(), doc.target_of(&d, b"IRT").unwrap(), "the entry's first reference is another identity");
    let direct = doc.array_of(&d, b"Direct").unwrap().unwrap();
    assert_eq!(doc.target(direct.first().unwrap()), Err(Unread::WrongType), "a value written in place has none");
}

#[test]
fn a_dictionary_written_in_place_is_borrowed_and_one_by_reference_is_the_documents() {
    let (doc, d) = dict_in("<< /In << /Subtype /Form >> /Out 2 0 R >>", &[(2, 0, Some("<< /Subtype /Form >>"))]);
    let inner = doc.dict_of(&d, b"In").unwrap().unwrap();
    let outer = doc.dict_of(&d, b"Out").unwrap().unwrap();
    assert!(std::ptr::eq(&*inner, d.get(b"In").and_then(Object::as_dict).unwrap()), "no copy of a direct value");
    assert_eq!(doc.name_of(&inner, b"Subtype").unwrap().as_deref(), doc.name_of(&outer, b"Subtype").unwrap().as_deref());
}
