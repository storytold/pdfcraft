//! A value behind a chain of references is edited where the chain ends, as far as the document's
//! own `resolve` follows it. Past that, and in a cycle, the edit is refused and the document is
//! left as it was; it never takes the end of a chain it can't reach for an absent value.

use super::*;

/// References `resolve` follows from an entry to its value.
const HOPS: usize = 32;

fn written(doc: &Document) -> Vec<u8> {
    write_full(doc, &SaveOptions::default()).unwrap()
}

/// A reference that reaches `end` through `links` reference objects.
fn chain(doc: &mut Document, end: ObjRef, links: usize) -> ObjRef {
    (0..links).fold(end, |at, _| doc.add(Object::Ref(at)))
}

fn damaged(error: &LayerError) -> bool {
    matches!(error, LayerError::Damaged(_))
}

/// The lengths either side of the limit, and at it.
fn lengths() -> [usize; 4] {
    [1, HOPS - 1, HOPS, HOPS + 1]
}

#[test]
fn a_list_behind_a_chain_is_edited_where_it_ends_or_the_edit_is_refused() {
    for links in lengths() {
        let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
        let off = doc.add(refs(&[l[1]]));
        let head = chain(&mut doc, off, links);
        assert_eq!(doc.resolve(&Object::Ref(head)).as_array().is_some(), links <= HOPS, "{links}: the reader's limit");
        set_config(&mut doc, "OFF", Object::Ref(head));
        let before = written(&doc);
        let result = set_properties(&mut doc, l[0], &LayerEdit { visible: Some(false), ..edit() });
        if links <= HOPS {
            result.unwrap();
            assert!(lists(&doc.get(off), l[0]) && lists(&doc.get(off), l[1]), "{links}: the other layer stays in the list");
            assert!(!properties(&doc, l[1]).unwrap().visible, "{links}");
        } else {
            assert!(damaged(&result.unwrap_err()), "{links}");
            assert_eq!(written(&doc), before, "{links}");
            assert_eq!(*doc.get(off), refs(&[l[1]]), "{links}");
        }
    }
}

#[test]
fn a_configuration_behind_a_chain_keeps_what_it_holds_or_the_edit_is_refused() {
    for links in lengths() {
        let mut config = Dict::new();
        config.set("BaseState", Object::name("OFF"));
        let (mut doc, l) = layered(&["Walls", "Doors"], config.clone(), true);
        let end = doc.add(Object::Dict(config));
        let head = chain(&mut doc, end, links);
        set_ocp(&mut doc, "D", Object::Ref(head));
        let before = written(&doc);
        let result = set_properties(&mut doc, l[0], &LayerEdit { locked: Some(true), ..edit() });
        if links <= HOPS {
            result.unwrap();
            let kept = doc.get(end);
            assert_eq!(kept.as_dict().and_then(|d| d.name(b"BaseState")), Some(&b"OFF"[..]), "{links}: /BaseState survives");
            assert!(properties(&doc, l[0]).unwrap().locked && !properties(&doc, l[0]).unwrap().visible, "{links}");
        } else {
            assert!(damaged(&result.unwrap_err()), "{links}");
            assert_eq!(written(&doc), before, "{links}");
        }
    }
}

#[test]
fn an_oc_properties_behind_a_chain_is_refused_past_the_limit() {
    for links in lengths() {
        let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
        let root = doc.root().unwrap();
        let mut catalog = doc.get(root).as_dict().cloned().unwrap();
        let end = doc.add(catalog.get(b"OCProperties").cloned().unwrap());
        let head = chain(&mut doc, end, links);
        catalog.set("OCProperties", Object::Ref(head));
        doc.set(root, Object::Dict(catalog));
        let before = written(&doc);
        let result = add_layer(&mut doc, "New", &edit());
        if links <= HOPS {
            let added = result.unwrap();
            assert!(lists(&doc.get(end).as_dict().and_then(|d| d.get(b"OCGs")).cloned().unwrap(), added), "{links}");
            assert!(lists(&doc.get(end).as_dict().and_then(|d| d.get(b"OCGs")).cloned().unwrap(), l[0]), "{links}: the others stay");
        } else {
            assert!(damaged(&result.unwrap_err()), "{links}");
            assert_eq!(written(&doc), before, "{links}");
        }
    }
}

#[test]
fn a_reference_cycle_is_refused_and_the_document_is_left_as_it_was() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let one = doc.add(Object::Null);
    let two = doc.add(Object::Ref(one));
    doc.set(one, Object::Ref(two));
    let itself = doc.add(Object::Null);
    doc.set(itself, Object::Ref(itself));
    for (key, cycle) in [("OFF", one), ("Locked", itself)] {
        set_config(&mut doc, key, Object::Ref(cycle));
    }
    let before = written(&doc);
    for change in [LayerEdit { visible: Some(false), ..edit() }, LayerEdit { locked: Some(true), ..edit() }] {
        assert!(damaged(&set_properties(&mut doc, l[0], &change).unwrap_err()), "{change:?}");
        assert_eq!(written(&doc), before, "{change:?}");
    }
    set_ocp(&mut doc, "D", Object::Ref(itself));
    let before = written(&doc);
    assert!(damaged(&set_properties(&mut doc, l[0], &LayerEdit { locked: Some(true), ..edit() }).unwrap_err()));
    assert_eq!(written(&doc), before);
    set_properties(&mut doc, l[0], &LayerEdit { name: Some("Renamed".into()), ..edit() }).unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().name, "Renamed", "an edit that leaves the cycle alone still works");
}

#[test]
fn a_chain_that_ends_at_a_missing_object_gets_a_fresh_list() {
    for links in [0, 5, HOPS] {
        let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
        let head = chain(&mut doc, ObjRef::new(9999, 0), links);
        set_config(&mut doc, "OFF", Object::Ref(head));
        set_properties(&mut doc, l[0], &LayerEdit { visible: Some(false), ..edit() }).unwrap();
        assert!(!properties(&doc, l[0]).unwrap().visible, "{links}");
    }
}
