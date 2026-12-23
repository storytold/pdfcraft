//! Writing layer properties. Every dictionary and array on the way may be direct or indirect;
//! [`Slot`] edits either in place and writes an indirect one back only when it changed. An
//! indirect object that something else also points at is never written through: the edit goes
//! into a direct copy held by the entry being changed, so only that entry sees it.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};

use crate::{LayerEdit, LayerError, MAX_PRINT_APPLICATIONS, OutputState, PRINT_READS, default_config, has_category, lists, require_layer};

/// The most objects, and the most values in all of them, [`is_shared`] reads before it gives up.
const SHARE_SCAN_OBJECTS: usize = 500_000;
const SHARE_SCAN_VALUES: usize = 20_000_000;

/// Whether more than one entry of the document points at `target`. A document too large to scan
/// within the limits counts as shared, so the caller copies the object instead of writing through.
fn is_shared(doc: &Document, target: ObjRef) -> bool {
    let mut found = usize::from(doc.trailer().iter().any(|(_, o)| o.as_ref() == Some(target)));
    let mut values = 0usize;
    for (seen, (_, read)) in doc.scan_objects_checked().enumerate() {
        // An object that cannot be read may hold a second reference; assume it does.
        let Ok(object) = read else { return true };
        if seen >= SHARE_SCAN_OBJECTS {
            return true;
        }
        let mut pending = vec![&*object];
        while let Some(object) = pending.pop() {
            values = values.saturating_add(1);
            if values > SHARE_SCAN_VALUES {
                return true;
            }
            match object {
                Object::Ref(r) if *r == target => {
                    found += 1;
                    if found > 1 {
                        return true;
                    }
                }
                Object::Array(items) => pending.extend(items),
                Object::Dict(d) => pending.extend(d.iter().map(|(_, v)| v)),
                Object::Stream(s) => pending.extend(s.dict.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
    }
    false
}

/// A value taken out of a dictionary entry for editing: `at` is the object it came from when the
/// entry was a reference to an existing object, and `before` what that object held. `detached`
/// when the value is a copy of something shared, which it and everything below it must not write
/// back.
struct Slot {
    at: Option<(ObjRef, Arc<Object>)>,
    value: Object,
    detached: bool,
}

impl Slot {
    /// A dangling reference counts as absent, so the edit puts a direct value in its place.
    /// `inherit`: the entry lies inside a copy of something shared.
    fn open(doc: &Document, entry: Option<&Object>, inherit: bool) -> Self {
        match entry {
            Some(Object::Ref(r)) => {
                let before = doc.get(*r);
                if matches!(*before, Object::Null) {
                    Self { at: None, value: Object::Null, detached: inherit }
                } else if inherit || is_shared(doc, *r) {
                    Self { at: None, value: Object::clone(&before), detached: true }
                } else {
                    Self { value: Object::clone(&before), at: Some((*r, before)), detached: false }
                }
            }
            Some(o) => Self { at: None, value: o.clone(), detached: inherit },
            None => Self { at: None, value: Object::Null, detached: inherit },
        }
    }

    /// An object the edit owns outright, such as the layer's own group: written in place whoever
    /// else points at it.
    fn owned(doc: &Document, r: ObjRef) -> Self {
        let before = doc.get(r);
        if matches!(*before, Object::Null) {
            Self { at: None, value: Object::Null, detached: false }
        } else {
            Self { value: Object::clone(&before), at: Some((r, before)), detached: false }
        }
    }

    /// The value as a dictionary to edit; anything else is replaced by an empty one.
    fn into_dict(self) -> DictSlot {
        let dict = match self.value {
            Object::Dict(d) => d,
            _ => Dict::new(),
        };
        DictSlot { at: self.at, dict, detached: self.detached }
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
    detached: bool,
}

impl DictSlot {
    fn open(doc: &Document, entry: Option<&Object>, inherit: bool) -> Self {
        Slot::open(doc, entry, inherit).into_dict()
    }

    fn owned(doc: &Document, r: ObjRef) -> Self {
        Slot::owned(doc, r).into_dict()
    }

    fn close(self, doc: &mut Document) -> Result<Object, LayerError> {
        Slot { at: self.at, value: Object::Dict(self.dict), detached: self.detached }.close(doc)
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
    check_room(doc, layer, edit)?;
    let mut group = DictSlot::owned(doc, layer);
    edit_group(doc, &mut group.dict, edit)?;
    group.close(doc)?;
    if !edit.touches_config() {
        return Ok(());
    }
    let root = doc.root().ok_or(LayerError::NoCatalog)?;
    let mut catalog = DictSlot::owned(doc, root);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"), false);
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"), ocp.detached);
    edit_default_config(doc, &mut config, layer, edit)?;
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
    let mut catalog = DictSlot::owned(doc, root);
    let mut ocp = DictSlot::open(doc, catalog.dict.get(b"OCProperties"), false);
    let mut ocgs = Slot::open(doc, ocp.dict.get(b"OCGs"), ocp.detached);
    let earlier: Vec<Object> = match &ocgs.value {
        Object::Array(a) => a.iter().filter(|o| o.as_ref().is_some()).cloned().collect(),
        _ => Vec::new(),
    };
    push(&mut ocgs.value, me.clone());
    let ocgs = ocgs.close(doc)?;
    ocp.dict.set("OCGs", ocgs);
    let mut config = DictSlot::open(doc, ocp.dict.get(b"D"), ocp.detached);
    let order = match config.dict.get(b"Order") {
        Some(entry) => {
            let mut order = Slot::open(doc, Some(entry), config.detached);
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
    let mut usage = DictSlot::open(doc, group.get(b"Usage"), false);
    let mut sub = DictSlot::open(doc, usage.dict.get(category.as_bytes()), usage.detached);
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
fn edit_default_config(doc: &mut Document, slot: &mut DictSlot, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    let (config, detached) = (&mut slot.dict, slot.detached);
    if let Some(visible) = edit.visible {
        let base_off = doc.resolve(config.get(b"BaseState").unwrap_or(&Object::Null)).as_name() == Some(b"OFF");
        set_member(doc, config, detached, "ON", layer, visible && base_off)?;
        set_member(doc, config, detached, "OFF", layer, !visible && !base_off)?;
    }
    if let Some(locked) = edit.locked {
        set_member(doc, config, detached, "Locked", layer, locked)?;
    }
    for (state, event) in [(edit.print, "Print"), (edit.export, "Export")] {
        if let Some(state) = state {
            set_auto_state(doc, config, detached, event, layer, state.state_name().is_some())?;
        }
    }
    Ok(())
}

/// Put `layer` in the array at `key` once, or take it out; an absent array is created only to
/// add to it.
fn set_member(doc: &mut Document, config: &mut Dict, detached: bool, key: &str, layer: ObjRef, member: bool) -> Result<(), LayerError> {
    let Some(entry) = config.get(key.as_bytes()) else {
        if member {
            config.set(key, Object::Array(vec![Object::Ref(layer)]));
        }
        return Ok(());
    };
    let mut list = Slot::open(doc, Some(entry), detached);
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

/// What an `/AS` usage application is to an edit of `event`'s usage entry: it is for `event` and
/// names `event` as a category (`only` when that is its one category), and `listed` when it
/// applies to `layer`.
struct Application {
    only: bool,
    listed: bool,
}

fn application_of(doc: &Document, entry: &Object, event: &str, layer: ObjRef) -> Option<Application> {
    let app = doc.resolve(entry);
    let app = app.as_dict()?;
    if !has_category(doc, app, event, &PRINT_READS) {
        return None;
    }
    let only = match &*doc.resolve(app.get(b"Category")?) {
        Object::Array(names) => names.len() == 1,
        _ => true,
    };
    Some(Application { only, listed: lists(doc, app.get(b"OCGs"), layer) })
}

/// Where an edit that applies `event`'s usage to `layer` puts it.
enum Placement {
    /// An application read by the consumers already lists it.
    Listed,
    /// The application at this position in `/AS`, which has no other category, takes it.
    Join(usize),
    /// A new application is added.
    New,
}

fn place(doc: &Document, entries: &[Object], event: &str, layer: ObjRef) -> Placement {
    let mut join = None;
    for (at, entry) in entries.iter().take(MAX_PRINT_APPLICATIONS).enumerate() {
        match application_of(doc, entry, event, layer) {
            Some(Application { listed: true, .. }) => return Placement::Listed,
            Some(Application { only: true, .. }) if join.is_none() => join = Some(at),
            _ => {}
        }
    }
    join.map_or(Placement::New, Placement::Join)
}

/// Refuse, before anything is written, an edit whose print or export state could only be applied
/// by a usage application added past the number the print path reads.
pub(crate) fn check_room(doc: &Document, layer: ObjRef, edit: &LayerEdit) -> Result<(), LayerError> {
    let config = default_config(doc);
    let entries = config.as_ref().and_then(|c| c.get(b"AS")).map(|a| doc.resolve(a));
    let entries: &[Object] = entries.as_deref().and_then(Object::as_array).map_or(&[], Vec::as_slice);
    let mut added = 0;
    for (state, event) in [(edit.print, "Print"), (edit.export, "Export")] {
        if state.is_some_and(|s| s.state_name().is_some()) && matches!(place(doc, entries, event, layer), Placement::New) {
            added += 1;
            if entries.len().saturating_add(added) > MAX_PRINT_APPLICATIONS {
                return Err(LayerError::TooManyApplications);
            }
        }
    }
    Ok(())
}

/// Apply `event`'s usage to `layer` (`listed`), through an application that names `event` as a
/// category (joining one or adding one), or stop applying it: take the layer out of each
/// application whose only category is `event`, dropping a direct application left with no groups
/// and an `/AS` left empty. An application with other categories keeps listing the layer, so the
/// layer's other states still apply; with no `event` state in its usage it recommends nothing.
fn set_auto_state(doc: &mut Document, config: &mut Dict, detached: bool, event: &str, layer: ObjRef, listed: bool) -> Result<(), LayerError> {
    let Some(entry) = config.get(b"AS") else {
        if listed {
            config.set("AS", Object::Array(vec![usage_application(event, layer)]));
        }
        return Ok(());
    };
    let mut list = Slot::open(doc, Some(entry), detached);
    let Object::Array(entries) = &mut list.value else {
        if listed {
            list.value = Object::Array(vec![usage_application(event, layer)]);
            let list = list.close(doc)?;
            config.set("AS", list);
        }
        return Ok(());
    };
    let mut kept = std::mem::take(entries);
    if listed {
        match place(doc, &kept, event, layer) {
            Placement::Listed => {}
            Placement::Join(at) => {
                let (entry, _) = edit_groups(doc, &kept[at], layer, true, list.detached)?;
                kept[at] = entry;
            }
            Placement::New => kept.push(usage_application(event, layer)),
        }
    } else {
        let mut rest = Vec::with_capacity(kept.len());
        for entry in kept {
            let takes = application_of(doc, &entry, event, layer).is_some_and(|a| a.only && a.listed);
            if !takes {
                rest.push(entry);
                continue;
            }
            let (app, drop) = edit_groups(doc, &entry, layer, false, list.detached)?;
            if !drop {
                rest.push(app);
            }
        }
        kept = rest;
    }
    list.value = Object::Array(kept);
    let drop_list = list.is_direct() && matches!(&list.value, Object::Array(a) if a.is_empty());
    let list = list.close(doc)?;
    if drop_list {
        config.remove(b"AS");
    } else {
        config.set("AS", list);
    }
    Ok(())
}

/// List `layer` in (or take it out of) the `/OCGs` of the usage application `entry`; the entry to
/// keep in `/AS`, and whether to drop it: a direct application left with no groups.
fn edit_groups(doc: &mut Document, entry: &Object, layer: ObjRef, add: bool, inherit: bool) -> Result<(Object, bool), LayerError> {
    let mut app = Slot::open(doc, Some(entry), inherit);
    let Object::Dict(d) = &mut app.value else { return Ok((entry.clone(), false)) };
    let mut groups = Slot::open(doc, d.get(b"OCGs"), app.detached);
    let mut empty = false;
    match &mut groups.value {
        Object::Array(a) => {
            a.retain(|o| o.as_ref() != Some(layer));
            if add {
                a.push(Object::Ref(layer));
            }
            empty = a.is_empty();
        }
        other if add => *other = Object::Array(vec![Object::Ref(layer)]),
        _ => {}
    }
    let groups = groups.close(doc)?;
    d.set("OCGs", groups);
    let direct = app.is_direct();
    let app = app.close(doc)?;
    Ok((app, empty && direct))
}

/// A usage application (§8.11.4.4) applying `event`'s usage entry to `layer`.
fn usage_application(event: &str, layer: ObjRef) -> Object {
    let mut d = Dict::new();
    d.set("Event", Object::name(event));
    d.set("OCGs", Object::Array(vec![Object::Ref(layer)]));
    d.set("Category", Object::Array(vec![Object::name(event)]));
    Object::Dict(d)
}
