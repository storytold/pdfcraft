// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Taking layers out of the optional content configuration (ISO 32000-2 §8.11.4.3) and
//! pointing the arrays that name layers at others. Every value on the way may be direct or
//! indirect, and a value shared by several entries is edited where it lives: a layer that goes
//! should go from every entry that names it.

use std::collections::BTreeSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;
use crate::slot::{DictSlot, Shared, Slot};

/// Most array entries read from one configuration, `/Order` and the arrays nested in it included.
const MAX_ENTRIES: usize = 65_536;
/// How deep arrays nest in `/Order` and `/RBGroups`.
const MAX_DEPTH: usize = 32;
/// Most alternate configurations looked at.
const MAX_CONFIGS: usize = 1024;

/// What to do with each reference to a layer in an array.
#[derive(Clone, Copy)]
pub(crate) enum Change<'a> {
    /// Remove it.
    Forget(&'a BTreeSet<ObjRef>),
    /// Point it at this layer.
    Retarget(&'a BTreeSet<ObjRef>, ObjRef),
}

impl Change<'_> {
    fn set(&self) -> &BTreeSet<ObjRef> {
        match self {
            Self::Forget(set) | Self::Retarget(set, _) => set,
        }
    }

    fn names(&self, item: &Object) -> bool {
        item.as_ref().is_some_and(|r| self.set().contains(&r))
    }
}

/// Apply `change` to `value` if it is an array, and to every array nested in it, directly or
/// through references (an indirect one that `shared` holds is detached, not written in place),
/// down to [`MAX_DEPTH`] and `budget` entries. A file that goes past those
/// limits is refused, so nothing naming the layer is left behind unseen.
pub(crate) fn change_array(
    doc: &mut Document,
    value: &mut Object,
    change: Change<'_>,
    shared: &Shared,
    depth: usize,
    budget: &mut usize,
) -> Result<(), LayerError> {
    let Object::Array(items) = value else { return Ok(()) };
    for item in items.iter() {
        if let Some(r) = item.as_ref() {
            crate::scan::names_layer(doc, change.set(), r)?;
        }
    }
    match change {
        Change::Forget(_) => items.retain(|x| !change.names(x)),
        Change::Retarget(_, to) => {
            for item in items.iter_mut().filter(|x| change.names(x)) {
                *item = Object::Ref(to);
            }
        }
    }
    for item in items.iter_mut() {
        let Some(rest) = budget.checked_sub(1) else { return Err(too_big()) };
        *budget = rest;
        let nested = match item {
            Object::Array(_) => true,
            Object::Ref(_) => doc.resolve(item).as_array().is_some(),
            _ => false,
        };
        if nested {
            if depth >= MAX_DEPTH {
                return Err(too_big());
            }
            let mut slot = Slot::open(doc, Some(item), shared);
            change_array(doc, &mut slot.value, change, shared, depth.saturating_add(1), budget)?;
            *item = slot.close(doc)?;
        }
    }
    Ok(())
}

fn too_big() -> LayerError {
    LayerError::Damaged("the optional content configuration is too large or too deeply nested to edit".into())
}

/// Edit the value `parent`'s entry `key` holds (in place when it is indirect), leaving an absent
/// or dangling entry alone. `edit` returns whether the entry should stay; when it does not, the
/// entry is removed.
pub(crate) fn edit_entry(
    doc: &mut Document,
    parent: &mut Dict,
    key: &str,
    edit: impl FnOnce(&mut Document, &mut Object) -> Result<bool, LayerError>,
) -> Result<(), LayerError> {
    edit_entry_in(doc, parent, key, &Shared::nothing(), edit)
}

/// [`edit_entry`] where the objects `shared` holds are not written in place.
pub(crate) fn edit_entry_in(
    doc: &mut Document,
    parent: &mut Dict,
    key: &str,
    shared: &Shared,
    edit: impl FnOnce(&mut Document, &mut Object) -> Result<bool, LayerError>,
) -> Result<(), LayerError> {
    let Some(entry) = parent.get(key.as_bytes()).cloned() else { return Ok(()) };
    let mut slot = Slot::open(doc, Some(&entry), shared);
    if matches!(slot.value, Object::Null) {
        return Ok(());
    }
    let keep = edit(doc, &mut slot.value)?;
    let now = slot.close(doc)?;
    if !keep {
        parent.remove(key.as_bytes());
    } else if now != entry {
        parent.set(key, now);
    }
    Ok(())
}

/// [`edit_entry`] for a value that is a dictionary.
pub(crate) fn edit_dict_entry(
    doc: &mut Document,
    parent: &mut Dict,
    key: &str,
    edit: impl FnOnce(&mut Document, &mut Dict) -> Result<(), LayerError>,
) -> Result<(), LayerError> {
    let Some(entry) = parent.get(key.as_bytes()).cloned() else { return Ok(()) };
    let mut slot = DictSlot::open(doc, Some(&entry), &Shared::nothing());
    if doc.resolve(&entry).as_dict().is_none() {
        return Ok(());
    }
    edit(doc, &mut slot.dict)?;
    let now = slot.close(doc)?;
    if now != entry {
        parent.set(key, now);
    }
    Ok(())
}

/// Edit the dictionary of the object `at` (a dictionary or a stream's dictionary), writing it
/// back only when it changed. An object that is neither is left alone.
pub(crate) fn edit_object(
    doc: &mut Document,
    at: ObjRef,
    edit: impl FnOnce(&mut Document, &mut Dict) -> Result<(), LayerError>,
) -> Result<(), LayerError> {
    let before = doc.get(at);
    let mut object = Object::clone(&before);
    let Some(dict) = object.as_dict_mut() else { return Ok(()) };
    edit(doc, dict)?;
    if object != *before {
        doc.set_existing(at, object).map_err(|e| LayerError::Damaged(e.to_string()))?;
    }
    Ok(())
}

/// Apply `change` to the layers an entry lists: `/ON`, `/OFF`, `/Locked`, and `/Order` at any
/// depth.
fn change_lists(doc: &mut Document, config: &mut Dict, change: Change<'_>) -> Result<(), LayerError> {
    for key in ["ON", "OFF", "Locked", "Order"] {
        let mut budget = MAX_ENTRIES;
        edit_entry(doc, config, key, |doc, v| match change {
            // The array after a layer in `/Order` holds its children: they stay in the list.
            Change::Forget(gone) if key == "Order" => crate::order_forget::forget_in_order(doc, v, gone, 0, &mut budget).map(|_| true),
            _ => change_array(doc, v, change, &Shared::nothing(), 0, &mut budget).map(|()| true),
        })?;
    }
    Ok(())
}

/// Remove the layers from a configuration: its lists, its radio button groups (dropping a group
/// left empty) and its usage applications (dropping one left with no layers).
pub(crate) fn forget_in_config(doc: &mut Document, config: &mut Dict, gone: &BTreeSet<ObjRef>) -> Result<(), LayerError> {
    let change = Change::Forget(gone);
    change_lists(doc, config, change)?;
    let mut budget = MAX_ENTRIES;
    edit_entry(doc, config, "RBGroups", |doc, v| {
        change_array(doc, v, change, &Shared::nothing(), 0, &mut budget)?;
        drop_empty(doc, v)?;
        Ok(true)
    })?;
    edit_entry(doc, config, "AS", |doc, v| forget_in_applications(doc, v, gone))
}

/// Take the empty arrays out of the array `value`.
fn drop_empty(doc: &Document, value: &mut Object) -> Result<(), LayerError> {
    if let Object::Array(items) = value {
        items.retain(|x| doc.resolve(x).as_array().is_none_or(|a| !a.is_empty()));
    }
    Ok(())
}

/// Remove the layers from the `/OCGs` of every usage application in `value` (the `/AS` array)
/// and drop the applications left with none.
fn forget_in_applications(doc: &mut Document, value: &mut Object, gone: &BTreeSet<ObjRef>) -> Result<bool, LayerError> {
    let Object::Array(entries) = value else { return Ok(true) };
    if entries.len() > MAX_ENTRIES {
        return Err(too_big());
    }
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries.iter() {
        let mut budget = MAX_ENTRIES;
        let mut slot = DictSlot::open(doc, Some(entry), &Shared::nothing());
        if doc.resolve(entry).as_dict().is_none() {
            kept.push(entry.clone());
            continue;
        }
        edit_entry(doc, &mut slot.dict, "OCGs", |doc, v| {
            change_array(doc, v, Change::Forget(gone), &Shared::nothing(), 0, &mut budget).map(|()| true)
        })?;
        let empty = slot.dict.get(b"OCGs").is_some_and(|o| doc.resolve(o).as_array().is_some_and(Vec::is_empty));
        let now = slot.close(doc)?;
        if !empty {
            kept.push(now);
        }
    }
    *entries = kept;
    Ok(true)
}

/// Remove the layers from `/OCGs`, the default configuration and the alternate configurations.
pub(crate) fn forget_in_catalog(doc: &mut Document, gone: &BTreeSet<ObjRef>) -> Result<(), LayerError> {
    edit_properties(doc, |doc, ocp| {
        let mut budget = MAX_ENTRIES;
        edit_entry(doc, ocp, "OCGs", |doc, v| change_array(doc, v, Change::Forget(gone), &Shared::nothing(), 0, &mut budget).map(|()| true))?;
        edit_dict_entry(doc, ocp, "D", |doc, d| forget_in_config(doc, d, gone))?;
        edit_entry(doc, ocp, "Configs", |doc, v| {
            let Object::Array(configs) = v else { return Ok(true) };
            if configs.len() > MAX_CONFIGS {
                return Err(too_big());
            }
            for config in configs.iter_mut() {
                let mut slot = DictSlot::open(doc, Some(config), &Shared::nothing());
                if doc.resolve(config).as_dict().is_none() {
                    continue;
                }
                forget_in_config(doc, &mut slot.dict, gone)?;
                *config = slot.close(doc)?;
            }
            Ok(true)
        })
    })
}

/// Edit the catalog's `/OCProperties` dictionary.
pub(crate) fn edit_properties(doc: &mut Document, edit: impl FnOnce(&mut Document, &mut Dict) -> Result<(), LayerError>) -> Result<(), LayerError> {
    let root = doc.root().ok_or(LayerError::NoCatalog)?;
    edit_object(doc, root, |doc, catalog| edit_dict_entry(doc, catalog, "OCProperties", edit))
}
