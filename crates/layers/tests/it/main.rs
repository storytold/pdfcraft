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
fn indirect_auto_state_and_usage_are_edited_where_they_are() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let list = doc.add(Object::Array(vec![usage_application("View", "View", l[0])]));
    set_config(&mut doc, "AS", Object::Ref(list));
    let usage = doc.add(Object::Dict(Dict::new()));
    set_usage(&mut doc, l[0], Object::Ref(usage));

    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert_eq!(raw_config_entry(&doc, b"AS"), Some(Object::Ref(list)), "the configuration still points at the list");
    assert!(auto_state_groups(&doc, b"Print").contains(&l[0]), "the referenced list gained a print application");
    assert!(doc.get(usage).as_dict().is_some_and(|u| u.get(b"Print").is_some()), "the referenced usage holds the print state");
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

fn usage_with(category: &str, key: &str, state: &str) -> Object {
    let mut sub = Dict::new();
    sub.set(key, Object::name(state));
    let mut usage = Dict::new();
    usage.set(category, Object::Dict(sub));
    Object::Dict(usage)
}

fn refs(layers: &[ObjRef]) -> Object {
    Object::Array(layers.iter().map(|l| Object::Ref(*l)).collect())
}

#[test]
fn off_outranks_on_when_a_layer_is_in_both_lists() {
    let mut config = Dict::new();
    config.set("BaseState", Object::name("OFF"));
    let (mut doc, l) = layered(&["Walls", "Doors"], config, true);
    set_config(&mut doc, "ON", refs(&l));
    set_config(&mut doc, "OFF", refs(&l[..1]));
    assert!(!properties(&doc, l[0]).unwrap().visible, "listed off wins, as the layer panel reads it");
    assert!(properties(&doc, l[1]).unwrap().visible);
}

#[test]
fn a_print_or_export_state_counts_only_where_an_application_applies_it() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let mut usage = usage_with("Print", "PrintState", "OFF");
    if let Object::Dict(u) = &mut usage {
        u.set("Export", usage_with("Export", "ExportState", "ON").as_dict().and_then(|d| d.get(b"Export")).cloned().unwrap());
    }
    set_usage(&mut doc, l[0], usage);
    let p = properties(&doc, l[0]).unwrap();
    assert_eq!((p.print, p.export), (OutputState::WhenVisible, OutputState::WhenVisible), "no application applies them");
    // An application for the right event but another category does not apply it either.
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "View", l[0])]));
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::WhenVisible);
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Print", l[0]), usage_application("Export", "Export", l[0])]));
    let p = properties(&doc, l[0]).unwrap();
    assert_eq!((p.print, p.export), (OutputState::Never, OutputState::Always));
}

#[test]
fn a_print_state_is_applied_through_an_application_of_its_own_category() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "View", l[0])]));
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never, "it is read back as the file applies it");
    let apps = config_entry(&doc, b"AS");
    assert_eq!(apps.as_array().unwrap().len(), 2, "the View-category application is kept and a Print one added");
    // Back to as it shows: the Print application lets go of the layer, the other stays.
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }).unwrap();
    assert_eq!(config_entry(&doc, b"AS").as_array().unwrap().len(), 1);
    assert!(auto_state_groups(&doc, b"Print").contains(&l[0]));
}

#[test]
fn the_view_auto_state_reads_no_more_groups_than_the_renderer_does() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    set_usage(&mut doc, l[0], usage_with("View", "ViewState", "OFF"));
    let filler = doc.add(Object::Dict(Dict::new()));
    let mut groups: Vec<ObjRef> = vec![filler; 4096];
    groups.push(l[0]);
    let mut app = Dict::new();
    app.set("Event", Object::name("View"));
    app.set("Category", Object::Array(vec![Object::name("View")]));
    app.set("OCGs", refs(&groups));
    set_config(&mut doc, "AS", Object::Array(vec![Object::Dict(app)]));
    assert!(properties(&doc, l[0]).unwrap().visible, "listed past the cap: the list state stands");
}

#[test]
fn a_usage_dictionary_two_layers_share_is_not_written_through() {
    let (mut doc, l) = layered(&["Walls", "Doors"], Dict::new(), true);
    let shared = doc.add(usage_with("Print", "PrintState", "ON"));
    set_usage(&mut doc, l[0], Object::Ref(shared));
    set_usage(&mut doc, l[1], Object::Ref(shared));
    set_config(&mut doc, "AS", Object::Array(vec![usage_application("Print", "Print", l[0])]));
    set_config(
        &mut doc,
        "AS",
        Object::Array(vec![Object::Dict({
            let mut app = Dict::new();
            app.set("Event", Object::name("Print"));
            app.set("Category", Object::Array(vec![Object::name("Print")]));
            app.set("OCGs", refs(&l));
            app
        })]),
    );
    assert_eq!((properties(&doc, l[0]).unwrap().print, properties(&doc, l[1]).unwrap().print), (OutputState::Always, OutputState::Always));
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), ..edit() }).unwrap();
    assert_eq!(properties(&doc, l[0]).unwrap().print, OutputState::Never);
    assert_eq!(properties(&doc, l[1]).unwrap().print, OutputState::Always, "the other layer keeps what it had");
    assert!(doc.get(shared).as_dict().is_some_and(|u| u.get(b"Print").is_some()), "the shared object is as it was");
}

#[test]
fn a_print_state_is_refused_when_its_application_would_pass_the_limit_the_print_path_reads() {
    let (mut doc, l) = layered(&["Walls"], Dict::new(), true);
    let views = vec![usage_application("View", "View", l[0]); 1024];
    set_config(&mut doc, "AS", Object::Array(views));
    let before = doc.get(l[0]);
    let refused = set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::Never), locked: Some(true), ..edit() });
    assert_eq!(refused, Err(LayerError::TooManyApplications));
    assert_eq!(doc.get(l[0]), before, "nothing was written");
    assert!(!properties(&doc, l[0]).unwrap().locked);
    // Print as it shows needs no application, so it is still allowed.
    set_properties(&mut doc, l[0], &LayerEdit { print: Some(OutputState::WhenVisible), ..edit() }).unwrap();
}
