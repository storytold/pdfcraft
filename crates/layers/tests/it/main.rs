//! Layer properties: each change is read back as the property it set, lands where readers look
//! for it, and leaves the other layers alone.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_layers::{LayerEdit, LayerError, OutputState, add_layer, properties, set_properties};

/// A document with one layer per name, registered in `/OCGs` and `/Order`, and the default
/// configuration `config` (its `/Order` added unless `order` is false).
fn layered(names: &[&str], mut config: Dict, order: bool) -> (Document, Vec<ObjRef>) {
    let mut doc = Document::new_empty();
    let layers: Vec<ObjRef> = names
        .iter()
        .map(|n| {
            let mut g = Dict::new();
            g.set("Type", Object::name("OCG"));
            g.set("Name", Object::String(pdfcraft_cos::PdfString::text(n)));
            doc.add(Object::Dict(g))
        })
        .collect();
    let refs: Vec<Object> = layers.iter().map(|r| Object::Ref(*r)).collect();
    if order {
        config.set("Order", Object::Array(refs.clone()));
    }
    let mut ocp = Dict::new();
    ocp.set("OCGs", Object::Array(refs));
    ocp.set("D", Object::Dict(config));
    let mut catalog = Dict::new();
    catalog.set("Type", Object::name("Catalog"));
    catalog.set("OCProperties", Object::Dict(ocp));
    let root = doc.add(Object::Dict(catalog));
    doc.trailer_mut().set("Root", Object::Ref(root));
    (doc, layers)
}

fn config_entry(doc: &Document, key: &[u8]) -> Object {
    let catalog = doc.get(doc.root().unwrap());
    let ocp = doc.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap());
    let d = doc.resolve(ocp.as_dict().unwrap().get(b"D").unwrap());
    d.as_dict().unwrap().get(key).map_or(Object::Null, |o| Object::clone(&doc.resolve(o)))
}

fn lists(list: &Object, layer: ObjRef) -> bool {
    list.as_array().is_some_and(|a| a.iter().any(|o| o.as_ref() == Some(layer)))
}

/// The groups the `/AS` usage application for `event` applies to.
fn auto_state_groups(doc: &Document, event: &[u8]) -> Vec<ObjRef> {
    let list = config_entry(doc, b"AS");
    let apps = list.as_array().cloned().unwrap_or_default();
    apps.iter()
        .filter_map(|a| doc.resolve(a).as_dict().cloned())
        .filter(|a| a.name(b"Event") == Some(event))
        .flat_map(|a| doc.resolve(a.get(b"OCGs").unwrap()).as_array().cloned().unwrap_or_default())
        .filter_map(|o| o.as_ref())
        .collect()
}

fn edit() -> LayerEdit {
    LayerEdit::default()
}

#[test]
fn hiding_and_showing_by_default_follows_the_base_state() {
    for base in ["ON", "OFF"] {
        let mut config = Dict::new();
        config.set("BaseState", Object::name(base));
        let (mut doc, l) = layered(&["Walls", "Doors"], config, true);
        let before = properties(&doc, l[1]).unwrap().visible;
        set_properties(&mut doc, l[0], &LayerEdit { visible: Some(!before), ..edit() }).unwrap();
        assert_ne!(properties(&doc, l[0]).unwrap().visible, before, "base state {base}: the layer's default changed");
        assert_eq!(properties(&doc, l[1]).unwrap().visible, before, "base state {base}: the other layer kept its default");
        set_properties(&mut doc, l[0], &LayerEdit { visible: Some(before), ..edit() }).unwrap();
        assert_eq!(properties(&doc, l[0]).unwrap().visible, before, "base state {base}: changed back");
        assert!(
            !lists(&config_entry(&doc, b"ON"), l[0]) && !lists(&config_entry(&doc, b"OFF"), l[0]),
            "base state {base}: back at the base state, neither list names the layer"
        );
    }
}

#[test]
fn print_and_export_states_are_applied_through_the_auto_state() {
    let (mut doc, l) = layered(&["Notes", "Plan"], Dict::new(), true);
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), export: Some(OutputState::Always), ..edit() }).unwrap();
    let p = properties(&doc, l[0]).unwrap();
    assert_eq!((p.print, p.export), (OutputState::Never, OutputState::Always));
    assert!(auto_state_groups(&doc, b"Print").contains(&l[0]), "a usage state only applies to groups its event lists");
    assert!(auto_state_groups(&doc, b"Export").contains(&l[0]));

    set_properties(&mut doc, l[1], &LayerEdit { print: Some(OutputState::Always), ..edit() }).unwrap();
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }).unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible);
    assert_eq!(auto_state_groups(&doc, b"Print"), vec![l[1]], "only the other layer is still printed by state");
    assert_eq!(properties(&doc, l[0]).unwrap().export, OutputState::Always, "export is untouched");
}

#[test]
fn printing_when_visible_again_keeps_the_rest_of_the_print_usage() {
    let (mut doc, l) = layered(&["Marks"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("Subtype", Object::name("PrinterMarks"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(print));
    doc.update_dict(l[0], |g| g.set("Usage", Object::Dict(usage))).unwrap();
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }).unwrap();
    let group = doc.get(l[0]);
    let print = group.as_dict().and_then(|g| g.get(b"Usage")).and_then(Object::as_dict).and_then(|u| u.get(b"Print")).and_then(Object::as_dict);
    assert_eq!(print.and_then(|p| p.name(b"Subtype")), Some(&b"PrinterMarks"[..]), "the subtype stays");
}

#[test]
fn rename_and_lock_change_only_the_named_layer() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let other = properties(&doc, l[1]).unwrap();
    set_properties(&mut doc, l[0], &LayerEdit { name: Some("Outer walls".into()), locked: Some(true), ..edit() }).unwrap();
    let p = properties(&doc, l[0]).unwrap();
    assert_eq!(p.name, "Outer walls");
    assert!(p.locked);
    assert_eq!(properties(&doc, l[1]).unwrap(), other);
    set_properties(&mut doc, l[0], &LayerEdit { locked: Some(false), ..edit() }).unwrap();
    assert!(!properties(&doc, l[0]).unwrap().locked);
}

#[test]
fn indirect_arrays_are_edited_where_they_are() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let off = doc.add(Object::Array(Vec::new()));
    let root = doc.root().unwrap();
    let mut catalog = doc.get(root).as_dict().cloned().unwrap();
    let mut ocp = catalog.get(b"OCProperties").and_then(Object::as_dict).cloned().unwrap();
    let mut d = ocp.get(b"D").and_then(Object::as_dict).cloned().unwrap();
    d.set("OFF", Object::Ref(off));
    ocp.set("D", Object::Dict(d));
    catalog.set("OCProperties", Object::Dict(ocp));
    doc.set(root, Object::Dict(catalog));

    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(false), ..edit() }).unwrap();
    assert!(lists(&doc.get(off), l[0]), "the referenced array holds the layer");
    let catalog = doc.get(root);
    let ocp = catalog.as_dict().unwrap().get(b"OCProperties").and_then(Object::as_dict).unwrap();
    let d = ocp.get(b"D").and_then(Object::as_dict).unwrap();
    assert_eq!(d.get(b"OFF"), Some(&Object::Ref(off)), "the configuration still points at it");
}

#[test]
fn a_new_layer_joins_the_list_without_hiding_the_others() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), false);
    let new = add_layer(&mut doc, "Furniture", &LayerEdit { locked: Some(true), ..edit() }).unwrap();
    let p = properties(&doc, new).unwrap();
    assert_eq!(p.name, "Furniture");
    assert!(p.visible && p.locked);
    let order = config_entry(&doc, b"Order");
    assert!(l.iter().chain([&new]).all(|r| lists(&order, *r)), "an order made for the new layer lists every layer: {order:?}");

    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let new = add_layer(&mut doc, "Doors", &LayerEdit { visible: Some(false), ..edit() }).unwrap();
    assert!(!properties(&doc, new).unwrap().visible);
    assert!(properties(&doc, l[0]).unwrap().visible);
    assert!(lists(&config_entry(&doc, b"Order"), new));
}

#[test]
fn a_new_layer_in_a_file_with_none_survives_a_save() {
    let mut doc = Document::new_empty();
    add_layer(&mut doc, "Notes", &edit()).unwrap();
    let bytes = write_full(&doc, &SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(bytes)).unwrap();
    let catalog = reopened.get(reopened.root().unwrap());
    let ocp = reopened.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap());
    let ocgs = reopened.resolve(ocp.as_dict().unwrap().get(b"OCGs").unwrap());
    let layer = ocgs.as_array().unwrap().first().and_then(Object::as_ref).unwrap();
    assert_eq!(properties(&reopened, layer).unwrap().name, "Notes");
}

#[test]
fn edits_are_refused_for_what_is_not_a_layer() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let stray = doc.add(Object::Dict(Dict::new()));
    assert!(matches!(set_properties(&mut doc, stray, &LayerEdit { locked: Some(true), ..edit() }), Err(LayerError::NotALayer(..))));
    assert!(matches!(properties(&doc, ObjRef::new(9999, 0)), Err(LayerError::NotALayer(..))));
    assert!(matches!(set_properties(&mut doc, l[0], &LayerEdit { name: Some(String::new()), ..edit() }), Err(LayerError::EmptyName)));
    assert!(matches!(add_layer(&mut doc, "", &edit()), Err(LayerError::EmptyName)));
    let mut rootless = Document::new_empty();
    rootless.trailer_mut().remove(b"Root");
    assert!(matches!(add_layer(&mut rootless, "Notes", &edit()), Err(LayerError::NoCatalog)));
}

/// Wrongly typed entries on the way are replaced or skipped, never trusted.
#[test]
fn malformed_configurations_are_edited_without_failing() {
    let mut config = Dict::new();
    config.set("OFF", Object::name("Walls"));
    config.set("Locked", Object::Int(3));
    config.set("AS", Object::Dict(Dict::new()));
    config.set("BaseState", Object::Array(Vec::new()));
    let (mut doc, l) = layered(&["Walls"], config, true);
    doc.update_dict(l[0], |g| g.set("Usage", Object::String(pdfcraft_cos::PdfString::text("x")))).unwrap();
    let all =
        LayerEdit { visible: Some(false), locked: Some(true), print: Some(OutputState::Never), export: Some(OutputState::WhenVisible), ..edit() };
    set_properties(&mut doc, l[0], &all).unwrap();
    let p = properties(&doc, l[0]).unwrap();
    assert!(!p.visible && p.locked);
    assert_eq!(p.print, OutputState::Never);
    assert!(auto_state_groups(&doc, b"Print").contains(&l[0]), "an /AS that is not an array is replaced");
}
