//! Writing layer properties. Every dictionary and array on the way may be direct or indirect;
//! [`Slot`] edits either in place and writes an indirect one back only when it changed.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};

use crate::{LayerEdit, LayerError, OutputState, require_layer};

/// A value taken out of a dictionary entry for editing: `at` is the object it came from when the
/// entry was a reference to an existing object, and `before` what that object held.
struct Slot {
    at: Option<(ObjRef, Arc<Object>)>,
    value: Object,
}

impl Slot {
    /// A dangling reference counts as absent, so the edit puts a direct value in its place.
    fn open(doc: &Document, entry: Option<&Object>) -> Self {
        match entry {
            Some(Object::Ref(r)) => {
                let before = doc.get(*r);
                if matches!(*before, Object::Null) {
                    Self { at: None, value: Object::Null }
                } else {
                    Self { value: Object::clone(&before), at: Some((*r, before)) }
                }
            }
            Some(o) => Self { at: None, value: o.clone() },
            None => Self { at: None, value: Object::Null },
        }
    }

    /// The value as a dictionary to edit; anything else is replaced by an empty one.
    fn into_dict(self) -> DictSlot {
        let dict = match self.value {
            Object::Dict(d) => d,
            _ => Dict::new(),
        };
        DictSlot { at: self.at, dict }
    }

    /// What the parent entry should hold afterwards: the same reference (its object written back
    /// if it changed), or the edited direct value. A referenced object of the wrong kind (an
    /// array where a dictionary belongs) is left alone and the new value put in directly.
    fn close(self, doc: &mut Document) -> Result<Object, LayerError> {
        match self.at {
            Some((_, before)) if std::mem::discriminant(&*before) != std::mem::discriminant(&self.value) => Ok(self.value),
            Some((r, before)) => {
                if *before != self.value {
                    doc.set_existing(r, self.value).map_err(|e| LayerError::Damaged(e.to_string()))?;
                }
                Ok(Object::Ref(r))
            }
            None => Ok(self.value),
        }
    }

    fn is_direct(&self) -> bool {
        self.at.is_none()
    }
}

/// A [`Slot`] known to hold a dictionary.
struct DictSlot {
    at: Option<(ObjRef, Arc<Object>)>,
    dict: Dict,
}

impl DictSlot {
    fn open(doc: &Document, entry: Option<&Object>) -> Self {
        Slot::open(doc, entry).into_dict()
    }

    fn indirect(doc: &Document, r: ObjRef) -> Self {
        Slot::open(doc, Some(&Object::Ref(r))).into_dict()
    }

    fn close(self, doc: &mut Document) -> Result<Object, LayerError> {
        Slot { at: self.at, value: Object::Dict(self.dict) }.close(doc)
    }

    /// Whether this is a direct dictionary left empty, which its parent can drop.
    fn empty_direct(&self) -> bool {
        self.at.is_none() && self.dict.is_empty()
    }
}

/// Change `layer`'s properties. Refused when `layer` is not listed in the catalog's
/// `/OCProperties /OCGs` or a new name is empty; a property already as asked leaves the file as
/// it was.
pub fn set_properties(doc: &mut Document, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    if edit.name.as_deref().is_some_and(str::is_empty) {
        return Err(LayerError::EmptyName);
    }
    require_layer(doc, layer)?;
    let mut group = DictSlot::indirect(doc, layer);
    edit_group(doc, &mut group.dict, edit)?;
    group.close(doc)?;
    if !edit.touches_config() {
        return Ok(());
    }
    let root = doc.root().ok_or(LayerError::NoCatalog)?;
    let mut catalog = DictSlot::indirect(doc, root);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"));
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"));
    edit_default_config(doc, &mut config.dict, layer, edit)?;
    if config.empty_direct() && ocp.dict.get(b"D").is_none() {
        return Ok(());
    }
    let config = config.close(doc)?;
    ocp.dict.set("D", config);
    let ocp = ocp.close(doc)?;
    catalog.dict.set("OCProperties", ocp);
    catalog.close(doc)?;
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
    let layer = doc.add(Object::Dict(group));
    register(doc, root, layer)?;
    let rest = LayerEdit { name: None, visible: Some(edit.visible.unwrap_or(true)), ..edit.clone() };
    set_properties(doc, layer, &rest)?;
    Ok(layer)
}

/// List `layer` in the catalog's `/OCProperties /OCGs` and its default configuration's `/Order`,
/// creating either where missing.
fn register(doc: &mut Document, root: ObjRef, layer: ObjRef) -> Result<(), LayerError> {
    let me = Object::Ref(layer);
    let mut catalog = DictSlot::indirect(doc, root);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"));
    let mut ocgs = Slot::open(doc, ocp.dict.get(b"OCGs"));
    let earlier: Vec<Object> = match &ocgs.value {
        Object::Array(a) => a.iter().filter(|o| o.as_ref().is_some()).cloned().collect(),
        _ => Vec::new(),
    };
    push(&mut ocgs.value, me.clone());
    let ocgs = ocgs.close(doc)?;
    ocp.dict.set("OCGs", ocgs);
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"));
    let order = match config.dict.get(b"Order") {
        Some(entry) => {
            let mut order = Slot::open(doc, Some(entry));
            push(&mut order.value, me);
            order.close(doc)?
        }
        None => Object::Array(earlier.into_iter().chain([me]).collect()),
    };
    config.dict.set("Order", order);
    let config = config.close(doc)?;
    ocp.dict.set("D", config);
    let ocp = ocp.close(doc)?;
    catalog.dict.set("OCProperties", ocp);
    catalog.close(doc)?;
    Ok(())
}

/// Append to an array, replacing anything that is not one.
fn push(list: &mut Object, item: Object) {
    match list {
        Object::Array(a) => a.push(item),
        other => *other = Object::Array(vec![item]),
    }
}

fn edit_group(doc: &mut Document, group: &mut Dict, edit: &LayerEdit) -> Result<(), LayerError> {
    if let Some(name) = &edit.name {
        group.set("Name", Object::String(PdfString::text(name)));
    }
    for (state, category, key) in [(edit.print, "Print", "PrintState"), (edit.export, "Export", "ExportState")] {
        if let Some(state) = state {
            set_usage(doc, group, category, key, state)?;
        }
    }
    // A view auto state would override the default configuration as the file opens, so a
    // `/ViewState` the layer already has follows the new visibility; none is added.
    if let Some(visible) = edit.visible
        && has_view_state(doc, group)
    {
        set_usage(doc, group, "View", "ViewState", if visible { OutputState::Always } else { OutputState::Never })?;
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
fn set_usage(doc: &mut Document, group: &mut Dict, category: &str, key: &str, state: OutputState) -> Result<(), LayerError> {
    let state_name = state.state_name();
    if state_name.is_none() && group.get(b"Usage").is_none() {
        return Ok(());
    }
    let mut usage = DictSlot::open(doc, group.get(b"Usage"));
    let mut sub = DictSlot::open(doc, usage.dict.get(category.as_bytes()));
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
    if drop_usage {
        group.remove(b"Usage");
    } else {
        group.set("Usage", usage);
    }
    Ok(())
}

/// The default configuration's part of an edit: `/ON`, `/OFF`, `/Locked` and the print and
/// export usage applications in `/AS`.
fn edit_default_config(doc: &mut Document, config: &mut Dict, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    if let Some(visible) = edit.visible {
        let base_off = doc.resolve(config.get(b"BaseState").unwrap_or(&Object::Null)).as_name() == Some(b"OFF");
        set_member(doc, config, "ON", layer, visible && base_off)?;
        set_member(doc, config, "OFF", layer, !visible && !base_off)?;
    }
    if let Some(locked) = edit.locked {
        set_member(doc, config, "Locked", layer, locked)?;
    }
    for (state, event) in [(edit.print, "Print"), (edit.export, "Export")] {
        if let Some(state) = state {
            set_auto_state(doc, config, event, layer, state.state_name().is_some())?;
        }
    }
    Ok(())
}

/// Put `layer` in the array at `key` once, or take it out; an absent array is created only to
/// add to it.
fn set_member(doc: &mut Document, config: &mut Dict, key: &str, layer: ObjRef, member: bool) -> Result<(), LayerError> {
    let Some(entry) = config.get(key.as_bytes()) else {
        if member {
            config.set(key, Object::Array(vec![Object::Ref(layer)]));
        }
        return Ok(());
    };
    let mut list = Slot::open(doc, Some(entry));
    match &mut list.value {
        Object::Array(a) => {
            a.retain(|o| o.as_ref() != Some(layer));
            if member {
                a.push(Object::Ref(layer));
            }
        }
        other if member => *other = Object::Array(vec![Object::Ref(layer)]),
        _ => {}
    }
    let list = list.close(doc)?;
    config.set(key, list);
    Ok(())
}

/// List `layer` in each `/AS` usage application for `event` (creating one if there is none), or
/// take it out of each, dropping a direct application left with no groups and an `/AS` left empty.
fn set_auto_state(doc: &mut Document, config: &mut Dict, event: &str, layer: ObjRef, listed: bool) -> Result<(), LayerError> {
    let Some(entry) = config.get(b"AS") else {
        if listed {
            config.set("AS", Object::Array(vec![usage_application(event, layer)]));
        }
        return Ok(());
    };
    let mut list = Slot::open(doc, Some(entry));
    let Object::Array(entries) = &mut list.value else {
        if listed {
            list.value = Object::Array(vec![usage_application(event, layer)]);
            let list = list.close(doc)?;
            config.set("AS", list);
        }
        return Ok(());
    };
    let mut found = false;
    let mut kept = Vec::with_capacity(entries.len().saturating_add(1));
    for entry in std::mem::take(entries) {
        let mut app = Slot::open(doc, Some(&entry));
        let keep = match &mut app.value {
            Object::Dict(d) if doc.resolve(d.get(b"Event").unwrap_or(&Object::Null)).as_name() == Some(event.as_bytes()) => {
                found = true;
                let mut groups = Slot::open(doc, d.get(b"OCGs"));
                let empty = match &mut groups.value {
                    Object::Array(a) => {
                        let present = a.iter().any(|o| o.as_ref() == Some(layer));
                        if !listed {
                            a.retain(|o| o.as_ref() != Some(layer));
                        } else if !present {
                            a.push(Object::Ref(layer));
                        }
                        a.is_empty()
                    }
                    other if listed => {
                        *other = Object::Array(vec![Object::Ref(layer)]);
                        false
                    }
                    _ => false,
                };
                let groups = groups.close(doc)?;
                d.set("OCGs", groups);
                !empty
            }
            _ => true,
        };
        let indirect = !app.is_direct();
        let app = app.close(doc)?;
        if keep || indirect {
            kept.push(app);
        }
    }
    if listed && !found {
        kept.push(usage_application(event, layer));
    }
    *entries = kept;
    let drop_list = list.is_direct() && matches!(&list.value, Object::Array(a) if a.is_empty());
    let list = list.close(doc)?;
    if drop_list {
        config.remove(b"AS");
    } else {
        config.set("AS", list);
    }
    Ok(())
}

/// A usage application (§8.11.4.4) applying `event`'s usage entry to `layer`.
fn usage_application(event: &str, layer: ObjRef) -> Object {
    let mut d = Dict::new();
    d.set("Event", Object::name(event));
    d.set("OCGs", Object::Array(vec![Object::Ref(layer)]));
    d.set("Category", Object::Array(vec![Object::name(event)]));
    Object::Dict(d)
}
