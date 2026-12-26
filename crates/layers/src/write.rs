//! Writing layer properties. Every dictionary and array on the way may be direct or indirect;
//! [`Slot`] edits either in place and writes an indirect one back only when it changed, and not at
//! all when another entry of the configuration shares it.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};

use crate::auto;
use crate::outputs::set_applied;
use crate::owners::RefCounts;
use crate::slot::{DictSlot, Shared, Slot};
use crate::{LayerEdit, LayerError, OutputState, default_config, output_state, require_layer};

/// Change `layer`'s properties. Refused when `layer` is not listed in the catalog's
/// `/OCProperties /OCGs`, a new name is empty, or a print or export state would land past the
/// usage applications readers read (the document is then unchanged); a property already as asked
/// leaves the file as it was.
pub fn set_properties(doc: &mut Document, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    set_properties_all(doc, &[layer], edit)
}

/// [`set_properties`] for each of `layers` in turn, reading the document's references once for
/// all of them. An error leaves the document as it was, whatever layers came before the one that failed.
pub fn set_properties_all(doc: &mut Document, layers: &[ObjRef], edit: &LayerEdit) -> Result<(), LayerError> {
    if edit.name.as_deref().is_some_and(str::is_empty) {
        return Err(LayerError::EmptyName);
    }
    if layers.is_empty() {
        return Ok(());
    }
    // Built on a copy and kept only when every layer's edit succeeds.
    let mut staged = doc.clone();
    let mut counts = RefCounts::of(doc);
    layers.iter().try_for_each(|layer| set_one(&mut staged, *layer, edit, &mut counts))?;
    *doc = staged;
    Ok(())
}

/// One layer's edit. `counts` were read from the document before the run and are kept up to date
/// as edits copy shared arrays' references into their parents.
fn set_one(doc: &mut Document, layer: ObjRef, edit: &LayerEdit, counts: &mut RefCounts) -> Result<(), LayerError> {
    require_layer(doc, layer)?;
    refuse_if_listed_twice(doc, layer)?;
    if edit.sets_outputs() {
        let mut trial = doc.clone();
        apply(&mut trial, layer, edit, &mut counts.clone())?;
        within_reach(&trial, layer, edit)?;
        keeps_others(doc, &trial, layer, edit)?;
    }
    apply(doc, layer, edit, counts)
}

/// A repaired file can list one object under two generations; the group dictionary is written to
/// both, so an edit meant for one row would show in the other.
fn refuse_if_listed_twice(doc: &Document, layer: ObjRef) -> Result<(), LayerError> {
    let listed = crate::oc_properties(doc).and_then(|ocp| ocp.get(b"OCGs").map(|g| doc.resolve(g)));
    let live = |r: ObjRef| !matches!(&*doc.get(r), Object::Null);
    let twice = listed
        .as_deref()
        .and_then(Object::as_array)
        .is_some_and(|a| a.iter().filter_map(Object::as_ref).any(|r| r.num == layer.num && r != layer && live(r) && live(layer)));
    if twice {
        return Err(LayerError::Damaged(format!("layer {} is listed under two generations, so an edit would change both", layer.num)));
    }
    Ok(())
}

/// Whether the print and export states `edit` lists are applied to `layer` in `doc`, as the
/// readers read the usage applications.
fn within_reach(doc: &Document, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    let config = default_config(doc);
    for (state, event) in [(edit.print, "Print"), (edit.export, "Export")] {
        let listed = state.is_some_and(|s| s.state_name().is_some());
        let read = config.as_ref().is_some_and(|c| auto::applies(doc, c, event.as_bytes(), event.as_bytes(), layer, &auto::OUTPUT));
        if listed && !read {
            return Err(LayerError::OutputBeyondReaders(event));
        }
    }
    Ok(())
}

/// Whether every other layer keeps the recommendations readers read for it: listing or unlisting
/// `layer` can push another's usage application past the budget, or free budget for one that was
/// out of reach. Print reads the Print, View and Export categories of a Print application. The
/// edited layer is held to the same except for the state `edit` asks to change.
fn keeps_others(before: &Document, after: &Document, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    let keep_visibility = edit.visible.is_none();
    let (Some(old), Some(new)) = (default_config(before), default_config(after)) else { return Ok(()) };
    let reads: [(&'static str, &[&[u8]]); 2] = [("Print", &[b"Print", b"View", b"Export"]), ("Export", &[b"Export"])];
    for (event, categories) in reads {
        for category in categories {
            let was = auto::applied_groups(before, &old, event.as_bytes(), category, &auto::OUTPUT);
            let now = auto::applied_groups(after, &new, event.as_bytes(), category, &auto::OUTPUT);
            let asked = (event == "Print" && edit.print.is_some()) || (event == "Export" && edit.export.is_some());
            let key = [&category[..], &b"State"[..]].concat();
            let others = |g: &&ObjRef| !(asked && **g == layer);
            // The edited layer is held to what readers would recommend for it, not to being listed.
            let said = |doc: &Document, listed: bool| if listed { recommendation(doc, layer, category, &key) } else { OutputState::WhenVisible };
            let changed = |g: &ObjRef| {
                if *g != layer {
                    return was.contains(g) != now.contains(g);
                }
                // A state the edit itself changes is meant to change.
                let own = match &category[..] {
                    b"Print" => edit.print.is_some(),
                    b"Export" => edit.export.is_some(),
                    _ => edit.visible.is_some(),
                };
                !own && said(before, was.contains(g)) != said(after, now.contains(g))
            };
            if was.iter().chain(now.iter()).filter(others).any(changed) {
                return Err(LayerError::OutputBeyondReaders(event));
            }
        }
    }
    let view = |doc: &Document, config: &Dict| auto::applied_groups(doc, config, b"View", b"View", &auto::VIEW);
    let (was, now) = (view(before, &old), view(after, &new));
    // Dropping an emptied application moves the ones after it up, into or out of the few View reads.
    // The edited layer counts too unless the edit asked for its visibility to change.
    let changed = |g: &&ObjRef| (keep_visibility || **g != layer) && was.contains(*g) != now.contains(*g);
    let shows_by_state = |g: &ObjRef| {
        let group = before.resolve(&Object::Ref(*g));
        let usage = group.as_dict().map(|d| before.resolve(d.get(b"Usage").unwrap_or(&Object::Null)));
        output_state(before, usage.as_ref().and_then(|u| u.as_dict()), b"View", b"ViewState") != OutputState::WhenVisible
    };
    if was.iter().chain(now.iter()).filter(changed).any(shows_by_state) {
        return Err(LayerError::ViewBeyondReaders);
    }
    Ok(())
}

/// The recommendation `layer`'s usage dictionary gives for `category` under `key`.
fn recommendation(doc: &Document, layer: ObjRef, category: &[u8], key: &[u8]) -> OutputState {
    let group = doc.resolve(&Object::Ref(layer));
    let usage = group.as_dict().map(|d| doc.resolve(d.get(b"Usage").unwrap_or(&Object::Null)));
    output_state(doc, usage.as_ref().and_then(|u| u.as_dict()), category, key)
}

fn apply(doc: &mut Document, layer: ObjRef, edit: &LayerEdit, counts: &mut RefCounts) -> Result<(), LayerError> {
    let mut group = DictSlot::indirect(doc, layer);
    edit_group(doc, &mut group.dict, edit, counts)?;
    group.close(doc)?;
    if !edit.touches_config() {
        return Ok(());
    }
    let root = doc.root().ok_or(LayerError::NoCatalog)?;
    let mut catalog = DictSlot::indirect(doc, root);
    let shared = Shared::of_catalog(doc, &catalog.dict, counts);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"), &shared);
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"), &shared);
    edit_default_config(doc, &mut config.dict, layer, edit, &shared)?;
    if config.empty_direct() && ocp.dict.get(b"D").is_none() {
        counts.add_holders(shared.take_copied());
        return Ok(());
    }
    let config = config.close(doc)?;
    ocp.dict.set("D", config);
    let ocp = ocp.close(doc)?;
    catalog.dict.set("OCProperties", ocp);
    catalog.close(doc)?;
    counts.add_holders(shared.take_copied());
    Ok(())
}

/// Add an empty layer named `name` with the properties `edit` gives (its name is ignored); it
/// shows by default unless `edit` says otherwise. It is listed in `/OCGs` and at the end of the
/// default configuration's `/Order`. A file whose `/Order` is missing gets one listing every
/// layer, since readers that build their list from `/Order` would otherwise show only the new
/// one.
pub fn add_layer(doc: &mut Document, name: &str, edit: &LayerEdit) -> Result<ObjRef, LayerError> {
    if name.is_empty() {
        return Err(LayerError::EmptyName);
    }
    let root = doc.root().ok_or(LayerError::NoCatalog)?;
    if doc.get(root).as_dict().is_none() {
        return Err(LayerError::NoCatalog);
    }
    let mut group = Dict::new();
    group.set("Type", Object::name("OCG"));
    group.set("Name", Object::String(PdfString::text(name)));
    // Built on a copy and kept only when the whole addition succeeds.
    let mut staged = doc.clone();
    let layer = staged.add(Object::Dict(group));
    let mut counts = RefCounts::of(doc);
    register(&mut staged, root, layer, &mut counts)?;
    let rest = LayerEdit { name: None, visible: Some(edit.visible.unwrap_or(true)), ..edit.clone() };
    set_one(&mut staged, layer, &rest, &mut counts)?;
    *doc = staged;
    Ok(layer)
}

/// List `layer` in the catalog's `/OCProperties /OCGs` and its default configuration's `/Order`,
/// creating either where missing.
fn register(doc: &mut Document, root: ObjRef, layer: ObjRef, counts: &mut RefCounts) -> Result<(), LayerError> {
    let me = Object::Ref(layer);
    let mut catalog = DictSlot::indirect(doc, root);
    let shared = Shared::of_catalog(doc, &catalog.dict, counts);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"), &shared);
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"), &shared);
    let mut ocgs = Slot::open(doc, ocp.dict.get(b"OCGs"), &shared);
    let earlier = earlier_layers(&ocgs.value);
    push(&mut ocgs.value, me.clone());
    let ocgs = ocgs.close(doc)?;
    ocp.dict.set("OCGs", ocgs);
    // An `/Order` that is missing, empty or not an array lists no layer, so one is made listing
    // them all; otherwise the new layer is the only one a reader building its list from it shows.
    let mut order = Slot::open(doc, config.dict.get(b"Order"), &shared);
    if matches!(&order.value, Object::Array(a) if !a.is_empty()) {
        push(&mut order.value, me);
    } else {
        order.value = Object::Array(earlier.into_iter().chain([me]).collect());
    }
    let order = order.close(doc)?;
    config.dict.set("Order", order);
    let config = config.close(doc)?;
    ocp.dict.set("D", config);
    let ocp = ocp.close(doc)?;
    catalog.dict.set("OCProperties", ocp);
    catalog.close(doc)?;
    counts.add_holders(shared.take_copied());
    Ok(())
}

/// The layers `/OCGs` lists, each once.
fn earlier_layers(ocgs: &Object) -> Vec<Object> {
    let mut seen = HashSet::new();
    match ocgs {
        Object::Array(a) => a.iter().filter(|o| o.as_ref().is_some_and(|r| seen.insert(r))).cloned().collect(),
        _ => Vec::new(),
    }
}

/// Append to an array, replacing anything that is not one.
fn push(list: &mut Object, item: Object) {
    match list {
        Object::Array(a) => a.push(item),
        other => *other = Object::Array(vec![item]),
    }
}

fn edit_group(doc: &mut Document, group: &mut Dict, edit: &LayerEdit, counts: &mut RefCounts) -> Result<(), LayerError> {
    if let Some(name) = &edit.name {
        group.set("Name", Object::String(PdfString::text(name)));
    }
    for (state, category, key) in [(edit.print, "Print", "PrintState"), (edit.export, "Export", "ExportState")] {
        if let Some(state) = state {
            set_usage(doc, group, category, key, state, counts)?;
        }
    }
    // A view auto state would override the default configuration as the file opens, so a
    // `/ViewState` the layer already has follows the new visibility; none is added.
    if let Some(visible) = edit.visible
        && has_view_state(doc, group)
    {
        set_usage(doc, group, "View", "ViewState", if visible { OutputState::Always } else { OutputState::Never }, counts)?;
    }
    Ok(())
}

fn has_view_state(doc: &Document, group: &Dict) -> bool {
    let usage = doc.resolve(group.get(b"Usage").unwrap_or(&Object::Null));
    let view = usage.as_dict().and_then(|u| u.get(b"View")).map(|v| doc.resolve(v));
    view.as_deref().and_then(Object::as_dict).is_some_and(|v| v.get(b"ViewState").is_some())
}

/// Write or remove `/Usage /<category> /<key>`. Removing keeps the category's other entries
/// (such as a print `/Subtype`) and drops only what ends up empty.
fn set_usage(doc: &mut Document, group: &mut Dict, category: &str, key: &str, state: OutputState, counts: &mut RefCounts) -> Result<(), LayerError> {
    let state_name = state.state_name();
    if state_name.is_none() && group.get(b"Usage").is_none() {
        return Ok(());
    }
    // The group's own copy: a usage dictionary another layer points at is not changed with it.
    let own = Shared::everything();
    let mut usage = DictSlot::open(doc, group.get(b"Usage"), &own);
    let mut sub = DictSlot::open(doc, usage.dict.get(category.as_bytes()), &own);
    match state_name {
        Some(v) => sub.dict.set(key, Object::name(v)),
        None => {
            sub.dict.remove(key.as_bytes());
        }
    }
    let drop_sub = sub.empty_direct();
    let sub = sub.close(doc)?;
    if drop_sub {
        usage.dict.remove(category.as_bytes());
    } else {
        usage.dict.set(category, sub);
    }
    let drop_usage = usage.empty_direct();
    let usage = usage.close(doc)?;
    counts.add_holders(own.take_copied());
    if drop_usage {
        group.remove(b"Usage");
    } else {
        group.set("Usage", usage);
    }
    Ok(())
}

/// The default configuration's part of an edit: `/ON`, `/OFF`, `/Locked` and the print and
/// export usage applications in `/AS`.
fn edit_default_config(doc: &mut Document, config: &mut Dict, layer: ObjRef, edit: &LayerEdit, shared: &Shared) -> Result<(), LayerError> {
    if let Some(visible) = edit.visible {
        let base_off = doc.resolve(config.get(b"BaseState").unwrap_or(&Object::Null)).as_name() == Some(b"OFF");
        set_member(doc, config, "ON", layer, visible && base_off, shared)?;
        set_member(doc, config, "OFF", layer, !visible && !base_off, shared)?;
    }
    if let Some(locked) = edit.locked {
        set_member(doc, config, "Locked", layer, locked, shared)?;
    }
    for (state, event) in [(edit.print, "Print"), (edit.export, "Export")] {
        if let Some(state) = state {
            set_applied(doc, config, event, layer, state.state_name().is_some(), shared)?;
        }
    }
    Ok(())
}

/// Put `layer` in the array at `key` once, or take it out; an absent array is created only to
/// add to it, and an array already as asked is left as it is.
fn set_member(doc: &mut Document, config: &mut Dict, key: &str, layer: ObjRef, member: bool, shared: &Shared) -> Result<(), LayerError> {
    let Some(entry) = config.get(key.as_bytes()) else {
        if member {
            config.set(key, Object::Array(vec![Object::Ref(layer)]));
        }
        return Ok(());
    };
    let mut list = Slot::open(doc, Some(entry), shared);
    match &mut list.value {
        Object::Array(a) if member => {
            if !a.iter().any(|o| o.as_ref() == Some(layer)) {
                a.push(Object::Ref(layer));
            }
        }
        Object::Array(a) => a.retain(|o| o.as_ref() != Some(layer)),
        other if member => *other = Object::Array(vec![Object::Ref(layer)]),
        Object::Null => return Ok(()),
        _ => {}
    }
    let list = list.close(doc)?;
    config.set(key, list);
    Ok(())
}
