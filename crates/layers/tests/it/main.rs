//! Layer properties: each change is read back as the property it set, lands where readers look
//! for it, and leaves the other layers alone.

mod bot_fixes;
mod delete_merge;
mod delete_safety;
mod review_fixes;
mod thread_fixes;

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, write_full};
use pdfcraft_layers::{LayerEdit, LayerError, OutputState, add_layer, properties, set_properties, set_properties_all};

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

/// Set `key` in the default configuration of a document made by [`layered`].
fn set_config(doc: &mut Document, key: &str, value: Object) {
    let root = doc.root().unwrap();
    let mut catalog = doc.get(root).as_dict().cloned().unwrap();
    let mut ocp = catalog.get(b"OCProperties").and_then(Object::as_dict).cloned().unwrap();
    let mut d = ocp.get(b"D").and_then(Object::as_dict).cloned().unwrap();
    d.set(key, value);
    ocp.set("D", Object::Dict(d));
    catalog.set("OCProperties", Object::Dict(ocp));
    doc.set(root, Object::Dict(catalog));
}

/// Raw (unresolved) entry `key` of the default configuration.
fn raw_config_entry(doc: &Document, key: &[u8]) -> Option<Object> {
    let catalog = doc.get(doc.root().unwrap());
    let ocp = catalog.as_dict().unwrap().get(b"OCProperties").and_then(Object::as_dict).cloned().unwrap();
    ocp.get(b"D").and_then(Object::as_dict).and_then(|d| d.get(key).cloned())
}

fn usage_application(event: &str, category: &str, layer: ObjRef) -> Object {
    let mut app = Dict::new();
    app.set("Event", Object::name(event));
    app.set("Category", Object::Array(vec![Object::name(category)]));
    app.set("OCGs", Object::Array(vec![Object::Ref(layer)]));
    Object::Dict(app)
}

fn set_usage(doc: &mut Document, layer: ObjRef, usage: Object) {
    let mut group = doc.get(layer).as_dict().cloned().unwrap();
    group.set("Usage", usage);
    doc.set(layer, Object::Dict(group));
}

fn view_state(doc: &Document, layer: ObjRef) -> Option<Vec<u8>> {
    let group = doc.get(layer);
    let usage = doc.resolve(group.as_dict()?.get(b"Usage")?);
    let view = doc.resolve(usage.as_dict()?.get(b"View")?);
    view.as_dict()?.name(b"ViewState").map(<[u8]>::to_vec)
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

#[test]
fn the_view_auto_state_decides_visibility_and_follows_a_change() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    for layer in [l[0], l[1]] {
        let mut view = Dict::new();
        view.set("ViewState", Object::name("OFF"));
        let mut usage = Dict::new();
        usage.set("View", Object::Dict(view));
        set_usage(&mut doc, layer, Object::Dict(usage));
    }
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("View", "View", l[0])]));
    assert!(!properties(&doc, l[0]).unwrap().visible, "the auto state hides it as the file opens");
    assert!(properties(&doc, l[1]).unwrap().visible, "a layer the auto state does not list follows /OFF");

    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().visible);
    assert_ne!(view_state(&doc, l[0]).as_deref(), Some(&b"OFF"[..]), "the view state no longer hides it");
    assert_eq!(view_state(&doc, l[1]).as_deref(), Some(&b"OFF"[..]), "the other layer's usage is untouched");
}

#[test]
fn an_indirect_auto_state_is_edited_where_it_is_and_a_usage_is_copied() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let list = doc.add(Object::Array(vec![usage_application("View", "View", l[0])]));
    set_config(&mut doc, "AS", Object::Ref(list));
    let usage = doc.add(Object::Dict(Dict::new()));
    set_usage(&mut doc, l[0], Object::Ref(usage));

    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert_eq!(raw_config_entry(&doc, b"AS"), Some(Object::Ref(list)), "the configuration still points at the list");
    assert!(auto_state_groups(&doc, b"Print").contains(&l[0]), "the referenced list gained a print application");
    assert_eq!(*doc.get(usage), Object::Dict(Dict::new()), "a usage dictionary is the layer's own copy, the object it pointed at is not written");
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never);
}

#[test]
fn a_dangling_or_wrong_kind_reference_is_replaced_not_written_through() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    set_config(&mut doc, "OFF", Object::Ref(ObjRef::new(9999, 0)));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(false), ..edit() }).unwrap();
    assert!(!properties(&doc, l[0]).unwrap().visible);

    let number = doc.add(Object::Int(7));
    set_config(&mut doc, "Locked", Object::Ref(number));
    set_properties(&mut doc, l[0], &LayerEdit { locked: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().locked);
    assert_eq!(*doc.get(number), Object::Int(7), "the object the entry pointed at is left alone");
}

/// Replace entry `key` of the catalog's `/OCProperties` with `value`.
fn set_ocp(doc: &mut Document, key: &str, value: Object) {
    let root = doc.root().unwrap();
    let mut catalog = doc.get(root).as_dict().cloned().unwrap();
    let mut ocp = catalog.get(b"OCProperties").and_then(Object::as_dict).cloned().unwrap();
    ocp.set(key, value);
    catalog.set("OCProperties", Object::Dict(ocp));
    doc.set(root, Object::Dict(catalog));
}

fn refs(layers: &[ObjRef]) -> Object {
    Object::Array(layers.iter().map(|r| Object::Ref(*r)).collect())
}

fn count(list: &Object, layer: ObjRef) -> usize {
    list.as_array().map_or(0, |a| a.iter().filter(|o| o.as_ref() == Some(layer)).count())
}

#[test]
fn a_reference_to_a_reference_is_followed_to_the_object_it_ends_at() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let off = doc.add(refs(&[l[1]]));
    let off_chain = doc.add(Object::Ref(off));
    set_config(&mut doc, "OFF", Object::Ref(off_chain));
    set_ocp(&mut doc, "OCGs", refs(&l));
    let root = doc.root().unwrap();
    let real = doc.get(root).as_dict().and_then(|c| c.get(b"OCProperties").cloned()).unwrap();
    let inner = doc.add(real);
    let outer = doc.add(Object::Ref(inner));
    let mut catalog = doc.get(root).as_dict().cloned().unwrap();
    catalog.set("OCProperties", Object::Ref(outer));
    doc.set(root, Object::Dict(catalog));

    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(false), locked: Some(true), ..edit() }).unwrap();
    assert!(!properties(&doc, l[0]).unwrap().visible && properties(&doc, l[0]).unwrap().locked);
    assert!(!properties(&doc, l[1]).unwrap().visible, "the other layer the chained list named is still in it");
    assert!(lists(&doc.get(off), l[0]) && lists(&doc.get(off), l[1]), "the list at the end of the chain was edited");
    assert_eq!(*doc.get(off_chain), Object::Ref(off), "the links of the chain are kept");
    assert_eq!(*doc.get(outer), Object::Ref(inner));
}

#[test]
fn off_decides_a_layer_that_both_lists_name() {
    for base in ["ON", "OFF"] {
        let mut config = Dict::new();
        config.set("BaseState", Object::name(base));
        let (mut doc, l) = layered(&["Walls"], config, true);
        set_config(&mut doc, "ON", refs(&l));
        set_config(&mut doc, "OFF", refs(&l));
        assert!(!properties(&doc, l[0]).unwrap().visible, "base state {base}: /OFF is read before /ON, as the renderer reads it");
    }
}

/// A `/ViewState /OFF` layer in a View application at `position` among all the groups the
/// applications list, the earlier groups being `filler`.
fn view_state_at(position: usize, applications: usize) -> bool {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    let mut view = Dict::new();
    view.set("ViewState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("View", Object::Dict(view));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    let mut groups = vec![Object::Ref(l[1]); position];
    groups.push(Object::Ref(l[0]));
    let per = groups.len().div_ceil(applications);
    let apps: Vec<Object> = groups
        .chunks(per)
        .map(|chunk| {
            let mut app = Dict::new();
            app.set("Event", Object::name("View"));
            app.set("Category", Object::Array(vec![Object::name("View")]));
            app.set("OCGs", Object::Array(chunk.to_vec()));
            Object::Dict(app)
        })
        .collect();
    set_config(&mut doc, "AS", Object::Array(apps));
    properties(&doc, l[0]).unwrap().visible
}

#[test]
fn the_view_auto_state_reads_a_group_budget_shared_by_all_the_applications() {
    assert!(!view_state_at(4095, 1), "the last group inside the budget is read");
    assert!(view_state_at(4096, 1), "the next one is not");
    assert!(view_state_at(4096, 4), "the budget is over all the applications, not each");
    assert!(!view_state_at(100, 4));
}

#[test]
fn a_list_shared_by_two_entries_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let shared = doc.add(refs(&l[..1]));
    set_ocp(&mut doc, "OCGs", Object::Ref(shared));
    set_config(&mut doc, "OFF", Object::Ref(shared));
    assert!(!properties(&doc, l[0]).unwrap().visible, "in /OFF as the fixture is made");
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().visible, "and shown, and still one of the document's layers");
    assert!(lists(&doc.get(shared), l[0]), "the registry the other entry named is untouched");

    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let shared = doc.add(refs(&l));
    set_ocp(&mut doc, "OCGs", Object::Ref(shared));
    set_config(&mut doc, "Order", Object::Ref(shared));
    let new = add_layer(&mut doc, "Doors", &edit()).unwrap();
    assert_eq!(count(&config_entry(&doc, b"Order"), new), 1, "listed once in /Order");
    let catalog = doc.get(doc.root().unwrap());
    let ocgs = doc.resolve(doc.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap()).as_dict().unwrap().get(b"OCGs").unwrap());
    assert_eq!(count(&ocgs, new), 1, "and once in /OCGs");
}

/// The Print-event applications of `doc`: their categories and groups.
fn print_applications(doc: &Document) -> Vec<(Vec<Vec<u8>>, Vec<ObjRef>)> {
    let list = config_entry(doc, b"AS");
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| doc.resolve(a).as_dict().cloned())
        .filter(|a| a.name(b"Event") == Some(&b"Print"[..]))
        .map(|a| {
            let cats =
                doc.resolve(a.get(b"Category").unwrap()).as_array().map(|c| c.iter().filter_map(|n| n.as_name().map(<[u8]>::to_vec)).collect());
            let groups = doc.resolve(a.get(b"OCGs").unwrap()).as_array().map(|g| g.iter().filter_map(Object::as_ref).collect());
            (cats.unwrap_or_default(), groups.unwrap_or_default())
        })
        .collect()
}

#[test]
fn a_print_state_is_applied_by_an_application_of_its_own() {
    for state in [OutputState::Always, OutputState::Never] {
        let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
        let mut zoom = usage_application("Print", "Zoom", l[0]);
        let mut mixed = usage_application("Print", "Print", l[0]);
        let mut view = Dict::new();
        view.set("ViewState", Object::name("OFF"));
        let mut usage = Dict::new();
        usage.set("View", Object::Dict(view));
        set_usage(&mut doc, l[0], Object::Dict(usage));
        if let Object::Dict(d) = &mut mixed {
            d.set("Category", Object::Array(vec![Object::name("Print"), Object::name("View")]));
        }
        if let Object::Dict(d) = &mut zoom {
            d.set("Category", Object::name("Zoom"));
        }
        set_config(&mut doc, "AS", Object::Array(vec![zoom, mixed]));
        set_properties(&mut doc, l[0], &LayerEdit { print: Some(state), ..edit() }).unwrap();
        let apps = print_applications(&doc);
        let own = |cats: &[Vec<u8>]| cats.iter().all(|c| c == b"Print") && !cats.is_empty();
        assert!(apps.iter().any(|(c, g)| own(c) && g.contains(&l[0])), "{state:?}: an application of the Print category alone lists it: {apps:?}");
        assert!(
            apps.iter().all(|(c, g)| own(c) || !g.contains(&l[0]) || !c.iter().any(|n| n == b"View")),
            "{state:?}: no application that also recommends a view state lists it: {apps:?}"
        );
        assert_eq!(properties(&doc, l[0]).unwrap().print, state);
    }
}

#[test]
fn print_and_export_are_read_only_where_an_application_applies_them() {
    let (mut doc, l) = layered(&["Notes"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("PrintState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(print));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible, "a state no application applies is not in effect");
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Print", l[0])]));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never);
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Export", "Print", l[0])]));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible, "the application is for another event");
}

#[test]
fn a_usage_dictionary_two_layers_share_is_not_written_through() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("PrintState", Object::name("ON"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(print));
    let shared = doc.add(Object::Dict(usage));
    for layer in &l {
        set_usage(&mut doc, *layer, Object::Ref(shared));
    }
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Print", l[1])]));
    let before = doc.get(shared);
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert_eq!(doc.get(shared), before, "the shared object is as it was");
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never);
    assert_eq!(properties(&doc, l[1]).unwrap().print, OutputState::Always, "the other layer prints as it did");
}

#[test]
fn a_property_already_as_asked_leaves_the_file_alone() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let off = doc.add(refs(&l));
    set_config(&mut doc, "OFF", Object::Ref(off));
    let before = doc.get(off);
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(false), ..edit() }).unwrap();
    assert_eq!(doc.get(off), before, "a layer already in the list stays where it is");
}

#[test]
fn edits_do_not_write_nulls_for_what_is_not_there() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let dangling = Object::Ref(ObjRef::new(9999, 0));
    set_config(&mut doc, "OFF", dangling.clone());
    set_config(&mut doc, "Locked", dangling.clone());
    let mut app = Dict::new();
    app.set("Event", Object::name("Print"));
    set_config(&mut doc, "AS", Object::Array(vec![Object::Dict(app.clone())]));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), locked: Some(false), print: Some(OutputState::WhenVisible), ..edit() }).unwrap();
    assert_eq!(raw_config_entry(&doc, b"OFF"), Some(dangling.clone()));
    assert_eq!(raw_config_entry(&doc, b"Locked"), Some(dangling));
    assert_eq!(raw_config_entry(&doc, b"AS"), Some(Object::Array(vec![Object::Dict(app)])), "an application without groups is as it was");
}

#[test]
fn a_new_layer_makes_an_order_when_the_one_there_lists_nothing() {
    for order in [Object::Array(Vec::new()), Object::Int(4), Object::name("x")] {
        let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
        set_ocp(&mut doc, "OCGs", refs(&[l[0], l[1], l[0]]));
        set_config(&mut doc, "Order", order.clone());
        let new = add_layer(&mut doc, "Notes", &edit()).unwrap();
        let listed = config_entry(&doc, b"Order");
        assert!(l.iter().chain([&new]).all(|r| count(&listed, *r) == 1), "{order:?}: every layer once: {listed:?}");
    }
}

#[test]
fn a_layer_without_a_name_is_called_layer() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    doc.update_dict(l[0], |g| {
        g.remove(b"Name");
    })
    .unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().name, "Layer");
}

/// A Print-state `/OFF` layer listed by a Print application of its own, after a Print application
/// that recommends only a view state and lists `filler` groups.
fn print_state_after_a_view_application(filler: usize) -> OutputState {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("PrintState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(print));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    let mut earlier = usage_application("Print", "View", l[1]);
    if let Object::Dict(d) = &mut earlier {
        d.set("OCGs", Object::Array(vec![Object::Ref(l[1]); filler]));
    }
    set_config(&mut doc, "AS", Object::Array(vec![earlier, usage_application("Print", "Print", l[0])]));
    properties(&doc, l[0]).unwrap().print
}

#[test]
fn a_print_application_for_a_view_state_uses_up_the_budget_printing_reads() {
    // 65,536 items: the earlier application's category, its groups, then the next one's category and group.
    assert_eq!(print_state_after_a_view_application(65_533), OutputState::Never, "the last group inside the budget is read");
    assert_eq!(print_state_after_a_view_application(65_534), OutputState::WhenVisible, "the next one is not");
}

/// A document with `applications` as its `/AS`, asked to print layer 0 never.
fn print_never_after(applications: Vec<Object>) -> (Document, ObjRef, Result<(), LayerError>) {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    set_config(&mut doc, "AS", Object::Array(applications));
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    (doc, l[0], result)
}

#[test]
fn a_print_state_past_the_applications_readers_read_is_refused_and_changes_nothing() {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    let views: Vec<Object> = (0..1024).map(|_| usage_application("View", "View", l[1])).collect();
    set_config(&mut doc, "AS", Object::Array(views.clone()));
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before, "nothing was written");

    let (doc, layer, result) = print_never_after(views[..1023].to_vec());
    assert_eq!(result, Ok(()), "the last application readers read takes it");
    assert_eq!(properties(&doc, layer).unwrap().print, OutputState::Never);
}

#[test]
fn a_print_state_past_the_group_budget_is_refused_where_the_layer_is_added_to_an_application() {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    let mut own = usage_application("Print", "Print", l[1]);
    if let Object::Dict(d) = &mut own {
        d.set("OCGs", Object::Array(vec![Object::Ref(l[1]); 65_535]));
    }
    set_config(&mut doc, "AS", Object::Array(vec![own]));
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible);
}

#[test]
fn an_indirect_list_nested_in_the_order_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let inner = doc.add(refs(&l));
    set_config(&mut doc, "Order", Object::Array(vec![Object::Array(vec![Object::Ref(inner)])]));
    set_config(&mut doc, "OFF", Object::Ref(inner));
    assert!(!properties(&doc, l[0]).unwrap().visible);
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().visible);
    assert!(lists(&doc.get(inner), l[0]), "the list the order names is untouched");
}

#[test]
fn an_order_too_large_to_read_makes_every_list_count_as_shared() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let inner = doc.add(refs(&l));
    let mut order: Vec<Object> = vec![Object::Ref(l[0]); 65_536];
    order.push(Object::Array(vec![Object::Ref(inner)]));
    set_config(&mut doc, "Order", Object::Array(order));
    set_config(&mut doc, "OFF", Object::Ref(inner));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(lists(&doc.get(inner), l[0]), "a list the order may name is copied, not written through");
}

#[test]
fn an_order_nested_too_deep_makes_every_list_count_as_shared() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let inner = doc.add(refs(&l));
    let mut nested = Object::Array(vec![Object::Ref(inner)]);
    for _ in 0..40 {
        // deeper than the 32 levels read
        nested = Object::Array(vec![nested]);
    }
    set_config(&mut doc, "Order", Object::Array(vec![nested]));
    set_config(&mut doc, "OFF", Object::Ref(inner));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(lists(&doc.get(inner), l[0]));
}

#[test]
fn a_list_an_alternate_configuration_names_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let off = doc.add(refs(&l));
    set_config(&mut doc, "OFF", Object::Ref(off));
    let mut alternate = Dict::new();
    alternate.set("OFF", Object::Ref(off));
    set_ocp(&mut doc, "Configs", Object::Array(vec![Object::Dict(alternate)]));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().visible);
    assert!(lists(&doc.get(off), l[0]), "the alternate configuration still hides the layer");
}

#[test]
fn a_refused_new_layer_leaves_the_document_as_it_was() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let views: Vec<Object> = (0..1024).map(|_| usage_application("View", "View", l[0])).collect();
    set_config(&mut doc, "AS", Object::Array(views));
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = add_layer(&mut doc, "Doors", &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

#[test]
fn an_edit_that_pushes_another_layers_print_state_past_the_budget_is_refused() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Filler"], Dict::new(), true);
    let mut first = usage_application("Print", "Print", l[2]);
    if let Object::Dict(d) = &mut first {
        d.set("OCGs", Object::Array(vec![Object::Ref(l[2]); 65_533]));
    }
    let mut second = usage_application("Print", "Print", l[1]);
    if let Object::Dict(d) = &mut second {
        d.set("OCGs", Object::Array(vec![Object::Ref(l[1])]));
    }
    set_config(&mut doc, "AS", Object::Array(vec![first, second]));
    assert_eq!(auto_state_groups_for(&doc, l[1]), 1, "Doors is read before the edit");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

fn auto_state_groups_for(doc: &Document, layer: ObjRef) -> usize {
    print_applications(doc).iter().flat_map(|(_, groups)| groups).filter(|g| **g == layer).count()
}

#[test]
fn lists_an_alternate_configurations_order_and_applications_name_are_copied_too() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let off = doc.add(refs(&l));
    let nested = doc.add(refs(&l));
    set_config(&mut doc, "OFF", Object::Ref(off));
    set_config(&mut doc, "ON", Object::Ref(nested));
    let mut alternate = Dict::new();
    alternate.set("Order", Object::Array(vec![Object::Ref(off)]));
    set_ocp(&mut doc, "Configs", Object::Array(vec![Object::Dict(alternate)]));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(lists(&doc.get(off), l[0]), "the alternate's order names the list");

    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let groups = doc.add(refs(&l));
    let mut app = usage_application("Print", "Print", l[0]);
    if let Object::Dict(d) = &mut app {
        d.set("OCGs", Object::Ref(groups));
    }
    set_config(&mut doc, "AS", Object::Array(vec![app.clone()]));
    let mut alternate = Dict::new();
    alternate.set("AS", Object::Array(vec![app]));
    set_ocp(&mut doc, "Configs", Object::Array(vec![Object::Dict(alternate)]));
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }).unwrap();
    assert!(lists(&doc.get(groups), l[0]), "the alternate's application still lists the layer");
}

#[test]
fn more_alternate_configurations_than_are_read_make_every_list_count_as_shared() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let off = doc.add(refs(&l));
    set_config(&mut doc, "OFF", Object::Ref(off));
    let mut alternate = Dict::new();
    alternate.set("OFF", Object::Ref(off));
    let mut configs = vec![Object::Null; 1024];
    configs.push(Object::Dict(alternate));
    set_ocp(&mut doc, "Configs", Object::Array(configs));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(lists(&doc.get(off), l[0]));
}

#[test]
fn an_export_state_that_pushes_other_layers_past_the_budget_is_refused() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Windows", "Filler"], Dict::new(), true);
    let mut first = usage_application("Export", "Export", l[3]);
    let mut second = usage_application("Export", "Export", l[1]);
    if let (Object::Dict(a), Object::Dict(b)) = (&mut first, &mut second) {
        a.set("OCGs", Object::Array(vec![Object::Ref(l[3]); 65_533]));
        b.set("OCGs", Object::Array(vec![Object::Ref(l[1]), Object::Ref(l[2])]));
    }
    set_config(&mut doc, "AS", Object::Array(vec![first, second]));
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { export: Some(OutputState::Always), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Export")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

/// A Print-event application for `category` listing `groups`.
fn print_application(category: &str, groups: Vec<ObjRef>) -> Object {
    let mut app = usage_application("Print", category, groups[0]);
    if let Object::Dict(d) = &mut app {
        d.set("OCGs", refs(&groups));
    }
    app
}

/// Layer `l[1]` is visible by default with a view state of OFF: printing it reads that state only
/// while a Print application for the View category lists it within the budget.
fn view_state_off(doc: &mut Document, layer: ObjRef) {
    let mut view = Dict::new();
    view.set("ViewState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("View", Object::Dict(view));
    set_usage(doc, layer, Object::Dict(usage));
}

#[test]
fn an_edit_that_pushes_a_view_recommendation_past_the_budget_is_refused() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Filler"], Dict::new(), true);
    view_state_off(&mut doc, l[1]);
    // 65,534 items, then the view application's category and its group: the budget to the last.
    let first = print_application("Print", vec![l[2]; 65_533]);
    set_config(&mut doc, "AS", Object::Array(vec![first, print_application("View", vec![l[1]])]));
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

#[test]
fn an_edit_that_makes_another_layers_recommendation_readable_is_refused() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Filler"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("PrintState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(print));
    set_usage(&mut doc, l[1], Object::Dict(usage));
    // Walls' own application is cut from the view one it is in, which frees the budget for Doors'.
    let first = print_application("Print", vec![l[2]]);
    let second = print_application("View", vec![l[0]; 65_533]);
    set_config(&mut doc, "AS", Object::Array(vec![first, second, print_application("Print", vec![l[1]])]));
    assert_eq!(properties(&doc, l[1]).unwrap().print, OutputState::WhenVisible, "Doors is out of reach");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

#[test]
fn printing_when_visible_is_checked_against_the_other_layers_too() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Filler"], Dict::new(), true);
    let mut groups = vec![l[0]];
    groups.extend(vec![l[2]; 65_533]);
    let first = print_application("Print", groups);
    set_config(&mut doc, "AS", Object::Array(vec![first, print_application("Print", vec![l[1]])]));
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")), "taking Walls out frees budget Doors' state would then use");
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

/// Walls' export application leads 1,023 empty entries and then its print application, which is
/// out of the reader's 1,024 applications until clearing the export state drops the first.
fn export_state_off_then_print_out_of_reach(print_state: Option<&str>) -> (Document, Vec<ObjRef>) {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut usage = Dict::new();
    let mut export = Dict::new();
    export.set("ExportState", Object::name("OFF"));
    usage.set("Export", Object::Dict(export));
    if let Some(name) = print_state {
        let mut print = Dict::new();
        print.set("PrintState", Object::name(name));
        usage.set("Print", Object::Dict(print));
    }
    set_usage(&mut doc, l[0], Object::Dict(usage));
    let mut list = vec![usage_application("Export", "Export", l[0])];
    list.extend(vec![Object::Null; 1023]);
    list.push(usage_application("Print", "Print", l[0]));
    set_config(&mut doc, "AS", Object::Array(list));
    (doc, l)
}

#[test]
fn an_export_edit_is_not_refused_for_a_print_listing_that_recommends_nothing() {
    let (mut doc, l) = export_state_off_then_print_out_of_reach(None);
    let result = set_properties(&mut doc, l[0], &LayerEdit { export: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Ok(()), "Walls has no print state, so reaching its print application changes nothing printed");
}

#[test]
fn an_export_edit_is_still_refused_when_a_print_state_would_become_readable() {
    let (mut doc, l) = export_state_off_then_print_out_of_reach(Some("OFF"));
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { export: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

#[test]
fn an_export_edit_is_not_refused_for_the_export_state_it_changes_itself() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut usage = Dict::new();
    let mut export = Dict::new();
    export.set("ExportState", Object::name("OFF"));
    usage.set("Export", Object::Dict(export));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    // A Print event that also reads the Export category lists the layer, and the edit changes its state.
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Export", l[0])]));
    let result = set_properties(&mut doc, l[0], &LayerEdit { export: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Ok(()), "the export state is what the edit was asked to change");
}

#[test]
fn a_layer_an_application_of_its_own_lists_is_not_added_to_the_others() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Filler"], Dict::new(), true);
    view_state_off(&mut doc, l[1]);
    // 65,536 items in all: 2, then 65,532, then the view application's category and group.
    let first = print_application("Print", vec![l[0]]);
    let second = print_application("Print", vec![l[2]; 65_531]);
    set_config(&mut doc, "AS", Object::Array(vec![first, second, print_application("View", vec![l[1]])]));
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Always), ..edit() }).unwrap();
    let apps = print_applications(&doc);
    assert!(apps[0].1.contains(&l[0]), "the first lists it");
    assert!(!apps[1].1.contains(&l[0]), "the second is left as it was");
}

#[test]
fn the_default_configuration_an_alternate_also_names_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let shared = doc.add(Object::Dict(Dict::new()));
    set_ocp(&mut doc, "D", Object::Ref(shared));
    set_ocp(&mut doc, "Configs", Object::Array(vec![Object::Ref(shared)]));
    set_properties(&mut doc, l[0], &LayerEdit { locked: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().locked);
    assert!(doc.get(shared).as_dict().is_some_and(Dict::is_empty), "the alternate is not locked with it");
    let added = add_layer(&mut doc, "Doors", &edit()).unwrap();
    assert!(lists(&config_entry(&doc, b"Order"), added));
    assert!(doc.get(shared).as_dict().is_some_and(Dict::is_empty), "nor does it gain the new layer");
}

#[test]
fn a_list_a_radio_button_group_names_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let list = doc.add(refs(&l));
    set_config(&mut doc, "OFF", Object::Ref(list));
    set_config(&mut doc, "RBGroups", Object::Array(vec![Object::Ref(list)]));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().visible);
    assert!(lists(&doc.get(list), l[0]), "the radio button group is as it was");
}

#[test]
fn the_entries_read_for_all_the_alternates_share_one_budget() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let off = doc.add(refs(&l));
    set_config(&mut doc, "OFF", Object::Ref(off));
    let mut alternate = Dict::new();
    alternate.set("AS", Object::Array(vec![Object::Null; 100]));
    set_ocp(&mut doc, "Configs", Object::Array(vec![Object::Dict(alternate); 700]));
    set_properties(&mut doc, l[0], &LayerEdit { visible: Some(true), ..edit() }).unwrap();
    assert!(lists(&doc.get(off), l[0]), "70,000 entries are more than are read, so every list counts as shared");
}

#[test]
fn a_layer_listed_only_past_the_budget_does_not_stop_the_readable_application_taking_it() {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    // 1 + 65,533 + 1 = 65,535 items read of the second, so Walls (the 65,536th item's group) is past it.
    let first = print_application("Print", vec![l[1]]);
    let mut groups = vec![l[1]; 65_533];
    groups.push(l[0]);
    let second = print_application("Print", groups);
    set_config(&mut doc, "AS", Object::Array(vec![first, second]));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible, "second is out of reach");
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert!(print_applications(&doc)[0].1.contains(&l[0]), "the readable application gains it");
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never);
}

#[test]
fn an_edit_that_moves_a_view_state_into_the_few_applications_readers_read_is_refused() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    view_state_off(&mut doc, l[1]);
    // Walls' own Print application is application 0; Doors' view one is the 257th, out of the 256 read.
    let mut apps = vec![print_application("Print", vec![l[0]])];
    apps.extend((0..255).map(|_| Object::Null));
    apps.push(usage_application("View", "View", l[1]));
    set_config(&mut doc, "AS", Object::Array(apps));
    assert!(properties(&doc, l[1]).unwrap().visible, "Doors' view state is out of reach");
    let before = write_full(&doc, &SaveOptions::default()).unwrap();
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Err(LayerError::ViewBeyondReaders));
    assert_eq!(write_full(&doc, &SaveOptions::default()).unwrap(), before);
}

#[test]
fn a_shift_in_the_view_applications_is_allowed_for_a_layer_with_no_view_state() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut apps = vec![print_application("Print", vec![l[0]])];
    apps.extend((0..255).map(|_| Object::Null));
    apps.push(usage_application("View", "View", l[1]));
    set_config(&mut doc, "AS", Object::Array(apps));
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Ok(()), "Doors has no view state for the shift to change");
}

#[test]
fn an_application_naming_the_layer_many_times_is_classified_once() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    // 16,384 category names and as many references to Walls: within the 65,536-item budget.
    let mut app = Dict::new();
    app.set("Event", Object::name("Print"));
    app.set("Category", Object::Array(vec![Object::name("Print"); 16_384]));
    app.set("OCGs", Object::Array(vec![Object::Ref(l[0]); 16_384]));
    set_config(&mut doc, "AS", Object::Array(vec![Object::Dict(app)]));
    let started = std::time::Instant::now();
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert!(started.elapsed().as_secs() < 5, "took {:?}", started.elapsed());
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never);
}

#[test]
fn an_output_edit_that_shifts_the_edited_layers_own_view_state_into_reach_is_refused() {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    // Walls is shown by default; its view state is OFF, read only while a View application is among the first 256.
    view_state_off(&mut doc, l[0]);
    let mut apps = vec![print_application("View", vec![l[0]]), print_application("Print", vec![l[1]])];
    apps.extend((0..254).map(|_| Object::Null));
    apps.push(usage_application("View", "View", l[0]));
    let mut groups = vec![l[1]; 65_533];
    groups.push(l[0]);
    apps.push(print_application("Print", groups));
    set_config(&mut doc, "AS", Object::Array(apps));
    assert!(properties(&doc, l[0]).unwrap().visible);
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() });
    assert_eq!(result, Err(LayerError::ViewBeyondReaders));
}

#[test]
fn a_view_group_that_is_a_reference_to_a_reference_still_counts_for_its_state() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let mut view = Dict::new();
    view.set("ViewState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("View", Object::Dict(view));
    let mut real = doc.get(l[1]).as_dict().cloned().unwrap();
    real.set("Usage", Object::Dict(usage));
    let real = doc.add(Object::Dict(real));
    doc.set(l[1], Object::Ref(real));
    let mut apps = vec![print_application("Print", vec![l[0]])];
    apps.extend((0..255).map(|_| Object::Null));
    apps.push(usage_application("View", "View", l[1]));
    set_config(&mut doc, "AS", Object::Array(apps));
    let result = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Err(LayerError::ViewBeyondReaders));
}

/// A page's optional content membership dictionary holding `groups` as an indirect array.
fn membership_over(doc: &mut Document, array: ObjRef) -> ObjRef {
    let mut ocmd = Dict::new();
    ocmd.set("Type", Object::name("OCMD"));
    ocmd.set("OCGs", Object::Ref(array));
    ocmd.set("P", Object::name("AllOn"));
    doc.add(Object::Dict(ocmd))
}

#[test]
fn a_list_a_membership_dictionary_also_names_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let locked = doc.add(refs(&l));
    set_config(&mut doc, "Locked", Object::Ref(locked));
    membership_over(&mut doc, locked);
    set_properties(&mut doc, l[0], &LayerEdit { locked: Some(false), ..edit() }).unwrap();
    assert!(!properties(&doc, l[0]).unwrap().locked);
    assert_eq!(*doc.get(locked), refs(&l), "the array the membership dictionary names is untouched");

    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let registry = doc.add(refs(&l));
    set_ocp(&mut doc, "OCGs", Object::Ref(registry));
    membership_over(&mut doc, registry);
    let new = add_layer(&mut doc, "Doors", &edit()).unwrap();
    assert_eq!(*doc.get(registry), refs(&l), "the registry the membership dictionary names is untouched");
    assert!(properties(&doc, new).is_ok(), "and the new layer is registered");

    // Held by one entry only, an array is still written where it is.
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let locked = doc.add(refs(&l));
    set_config(&mut doc, "Locked", Object::Ref(locked));
    set_properties(&mut doc, l[0], &LayerEdit { locked: Some(false), ..edit() }).unwrap();
    assert_eq!(*doc.get(locked), refs(&l[1..]));
}

#[test]
fn a_view_category_written_as_a_reference_is_not_read_as_view() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let name = doc.add(Object::name("View"));
    let mut view = Dict::new();
    view.set("ViewState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("View", Object::Dict(view));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    let mut app = Dict::new();
    app.set("Event", Object::name("View"));
    app.set("Category", Object::Array(vec![Object::Ref(name)]));
    app.set("OCGs", refs(&l));
    set_config(&mut doc, "AS", Object::Array(vec![Object::Dict(app)]));
    assert!(properties(&doc, l[0]).unwrap().visible, "the renderer's inspector reads only a direct name, so the layer shows by default");
}

#[test]
fn an_output_edit_does_not_change_the_edited_layers_other_output_state() {
    let (mut doc, l) = layered(&["Walls", "Filler"], Dict::new(), true);
    let mut print = Dict::new();
    print.set("PrintState", Object::name("OFF"));
    let mut usage = Dict::new();
    usage.set("Print", Object::Dict(print));
    set_usage(&mut doc, l[0], Object::Dict(usage));
    // Dropping the emptied Export application moves the Print one into the 1024 readers read.
    let mut apps = vec![usage_application("Export", "Export", l[0])];
    apps.extend((0..1023).map(|_| Object::Null));
    apps.push(usage_application("Print", "Print", l[0]));
    set_config(&mut doc, "AS", Object::Array(apps));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible, "past the applications read");
    let result = set_properties(&mut doc, l[0], &LayerEdit { export: Some(OutputState::WhenVisible), ..edit() });
    assert_eq!(result, Err(LayerError::OutputBeyondReaders("Print")));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible);
}

fn print_app(groups: Object) -> Dict {
    let mut app = Dict::new();
    app.set("Event", Object::name("Print"));
    app.set("Category", Object::Array(vec![Object::name("Print")]));
    app.set("OCGs", groups);
    app
}

fn prints_when_visible() -> LayerEdit {
    LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }
}

#[test]
fn a_run_over_a_list_other_holders_share_never_writes_through_to_what_it_names() {
    // The first layer's edit empties a direct application and so copies the shared `/AS` list; the
    // second layer's edit then reaches the application the list names, which the copy and the
    // original list both hold now.
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let groups = doc.add(refs(&l[1..]));
    let app = doc.add(Object::Dict(print_app(Object::Ref(groups))));
    let direct = Object::Dict(print_app(refs(&l[..1])));
    let list = doc.add(Object::Array(vec![Object::Ref(app), direct]));
    set_config(&mut doc, "AS", Object::Ref(list));
    membership_over(&mut doc, list);
    let (app_before, groups_before) = (doc.get(app), doc.get(groups));
    set_properties_all(&mut doc, &l, &prints_when_visible()).unwrap();
    assert_eq!(doc.get(app), app_before, "the application the shared list names is untouched");
    assert_eq!(doc.get(groups), groups_before, "and so is the list of groups it holds");
    assert!(auto_state_groups(&doc, b"Print").is_empty(), "both layers left the print applications of the file");
}

#[test]
fn a_run_over_a_nested_order_list_other_holders_share_leaves_what_it_names_alone() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Floors"], Dict::new(), false);
    let off = doc.add(refs(&l[..1]));
    let nested = doc.add(Object::Array(vec![Object::Ref(off)]));
    let order = doc.add(Object::Array(vec![Object::Ref(nested), Object::Ref(l[2])]));
    set_config(&mut doc, "Order", Object::Ref(order));
    set_config(&mut doc, "OFF", Object::Ref(off));
    membership_over(&mut doc, order);
    let (order_before, nested_before) = (doc.get(order), doc.get(nested));
    let hide = LayerEdit { visible: Some(false), ..edit() };
    set_properties_all(&mut doc, &l[1..], &hide).unwrap();
    assert_eq!(doc.get(order), order_before);
    assert_eq!(doc.get(nested), nested_before);
    assert!(!properties(&doc, l[1]).unwrap().visible && !properties(&doc, l[2]).unwrap().visible);
}

#[test]
fn a_run_over_radio_button_groups_other_holders_share_leaves_them_alone() {
    let (mut doc, l) = layered(&["Walls", "Doors", "Floors"], Dict::new(), true);
    let group = doc.add(refs(&l[..2]));
    let groups = doc.add(Object::Array(vec![Object::Ref(group)]));
    set_config(&mut doc, "RBGroups", Object::Ref(groups));
    set_config(&mut doc, "OFF", Object::Ref(group));
    membership_over(&mut doc, groups);
    let (group_before, groups_before) = (doc.get(group), doc.get(groups));
    let hide = LayerEdit { visible: Some(false), ..edit() };
    set_properties_all(&mut doc, &l, &hide).unwrap();
    assert_eq!(doc.get(group), group_before);
    assert_eq!(doc.get(groups), groups_before);
    assert!(l.iter().all(|r| !properties(&doc, *r).unwrap().visible));
}

#[test]
fn a_new_layer_beside_lists_other_holders_share_leaves_them_alone() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), false);
    let off = doc.add(refs(&l[..1]));
    let nested = doc.add(Object::Array(vec![Object::Ref(off)]));
    let order = doc.add(Object::Array(vec![Object::Ref(nested), Object::Ref(l[1])]));
    set_config(&mut doc, "Order", Object::Ref(order));
    set_config(&mut doc, "OFF", Object::Ref(off));
    membership_over(&mut doc, order);
    let (order_before, nested_before, off_before) = (doc.get(order), doc.get(nested), doc.get(off));
    let new = add_layer(&mut doc, "Floors", &LayerEdit { visible: Some(false), ..edit() }).unwrap();
    assert_eq!(doc.get(order), order_before);
    assert_eq!(doc.get(nested), nested_before);
    assert_eq!(doc.get(off), off_before, "the list the order names is another entry's too");
    assert!(!properties(&doc, new).unwrap().visible);
}

#[test]
fn a_run_that_fails_on_a_later_layer_leaves_the_document_as_it_was() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let missing = ObjRef::new(9999, 0);
    let before = doc.clone();
    let hide = LayerEdit { visible: Some(false), ..edit() };
    assert!(set_properties_all(&mut doc, &[l[0], missing], &hide).is_err());
    assert!(properties(&doc, l[0]).unwrap().visible, "the first layer's edit was not kept");
    assert_eq!(doc.get(doc.root().unwrap()), before.get(before.root().unwrap()));
    assert!(set_properties_all(&mut doc, &[], &hide).is_ok(), "no layers is no work");
}

#[test]
fn a_run_over_a_default_configuration_other_holders_share_never_writes_through_to_its_lists() {
    // The first layer's lock copies the shared configuration, which still names the `/OFF` list;
    // the second layer's hiding then reaches that list, which the copy and the original hold.
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let off = doc.add(refs(&l[..1]));
    let mut config = Dict::new();
    config.set("Order", refs(&l));
    config.set("OFF", Object::Ref(off));
    config.set("Locked", Object::Array(vec![]));
    let config = doc.add(Object::Dict(config));
    set_ocp(&mut doc, "D", Object::Ref(config));
    let mut holder = Dict::new();
    holder.set("Config", Object::Ref(config));
    doc.add(Object::Dict(holder));
    let (config_before, off_before) = (doc.get(config), doc.get(off));
    let both = LayerEdit { visible: Some(false), locked: Some(true), ..edit() };
    set_properties_all(&mut doc, &l, &both).unwrap();
    assert_eq!(doc.get(config), config_before, "the configuration another entry names is untouched");
    assert_eq!(doc.get(off), off_before, "and so is the list it names");
    assert!(l.iter().all(|r| {
        let p = properties(&doc, *r).unwrap();
        !p.visible && p.locked
    }));
}

#[test]
fn an_edit_to_a_default_configuration_other_holders_share_never_writes_through_to_its_lists() {
    // The first layer is not yet in `/OFF`: hiding it changes the list, which the shared
    // configuration's other holder names too.
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let off = doc.add(refs(&l[1..]));
    let mut config = Dict::new();
    config.set("Order", refs(&l));
    config.set("OFF", Object::Ref(off));
    let config = doc.add(Object::Dict(config));
    set_ocp(&mut doc, "D", Object::Ref(config));
    let mut holder = Dict::new();
    holder.set("Config", Object::Ref(config));
    doc.add(Object::Dict(holder));
    let (config_before, off_before) = (doc.get(config), doc.get(off));
    set_properties_all(&mut doc, &l[..1], &LayerEdit { visible: Some(false), ..edit() }).unwrap();
    assert_eq!(doc.get(config), config_before, "the configuration another entry names is untouched");
    assert_eq!(doc.get(off), off_before, "and so is the list it names");
    assert!(!properties(&doc, l[0]).unwrap().visible);
}

/// The catalog's `/OCProperties` made an object of its own that a second dictionary names too.
fn ocp_another_holder_names(doc: &mut Document) -> (ObjRef, Object) {
    let root = doc.root().unwrap();
    let mut catalog = doc.get(root).as_dict().cloned().unwrap();
    let ocp = doc.add(catalog.get(b"OCProperties").cloned().unwrap());
    catalog.set("OCProperties", Object::Ref(ocp));
    doc.set(root, Object::Dict(catalog));
    let mut other = Dict::new();
    other.set("Properties", Object::Ref(ocp));
    doc.add(Object::Dict(other));
    (ocp, Object::clone(&doc.get(ocp)))
}

#[test]
fn an_optional_content_dictionary_another_holder_names_is_copied_before_it_changes() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let (ocp, before) = ocp_another_holder_names(&mut doc);
    set_properties(&mut doc, l[0], &LayerEdit { locked: Some(true), ..edit() }).unwrap();
    assert!(properties(&doc, l[0]).unwrap().locked, "locked where the catalog reads it");
    assert_eq!(*doc.get(ocp), before, "the dictionary the other holder names is as it was");
    let added = add_layer(&mut doc, "Windows", &edit()).unwrap();
    assert!(lists(&config_entry(&doc, b"Order"), added), "and the new layer is listed where the catalog reads it");
    assert_eq!(*doc.get(ocp), before, "still as it was");
}
