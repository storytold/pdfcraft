// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Taking layers out of a configuration's `/Order` (ISO 32000-2 §8.11.4.3). An array that follows
//! a layer there holds that layer's children, and one that starts with a text string is headed
//! by a label, so a layer that goes takes its place for its children and a group left with no
//! layer goes too.

use std::collections::{BTreeSet, VecDeque};

use pdfcraft_cos::{Document, ObjRef, Object};

use crate::LayerError;
use crate::slot::{Shared, Slot};

/// How deep arrays nest in `/Order`.
const MAX_DEPTH: usize = 32;

/// Remove the layers `gone` from the `/Order` array `value`, at any depth. The children of a
/// layer that goes (the array after it) take its place, and an array the removal leaves empty or
/// holding only a label goes. Refused when `/Order` is too deep, or has more than `budget`
/// entries. Whether anything was removed from `value`.
pub(crate) fn forget_in_order(
    doc: &mut Document,
    value: &mut Object,
    gone: &BTreeSet<ObjRef>,
    depth: usize,
    budget: &mut usize,
) -> Result<bool, LayerError> {
    let Object::Array(items) = value else { return Ok(false) };
    let mut changed = false;
    let mut queue: VecDeque<Object> = std::mem::take(items).into();
    let mut kept: Vec<Object> = Vec::new();
    let mut promoted: BTreeSet<ObjRef> = BTreeSet::new();
    while let Some(item) = queue.pop_front() {
        let Some(rest) = budget.checked_sub(1) else { return Err(too_big()) };
        *budget = rest;
        if let Some(r) = item.as_ref() {
            crate::scan::names_layer(doc, gone, r)?;
        }
        if !item.as_ref().is_some_and(|r| gone.contains(&r)) {
            kept.push(item);
            continue;
        }
        changed = true;
        if let Some(children) = promoted_children(doc, queue.front(), &mut promoted, budget)? {
            queue.pop_front();
            // The children are read again where the layer stood, so one that goes too is dealt with the same way.
            for child in children.into_iter().rev() {
                queue.push_front(child);
            }
        }
    }
    let mut at = 0usize;
    while let Some(item) = kept.get(at).cloned() {
        let nested = match &item {
            Object::Array(_) => true,
            Object::Ref(_) => doc.resolve(&item).as_array().is_some(),
            _ => false,
        };
        if !nested {
            at = at.saturating_add(1);
            continue;
        }
        if depth >= MAX_DEPTH {
            return Err(too_big());
        }
        let mut slot = Slot::open(doc, Some(&item), &Shared::nothing());
        let inner = forget_in_order(doc, &mut slot.value, gone, depth.saturating_add(1), budget)?;
        if inner && only_a_label(doc, &slot.value) {
            kept.remove(at);
            changed = true;
            continue;
        }
        changed |= inner;
        if let Some(entry) = kept.get_mut(at) {
            *entry = slot.close(doc)?;
        }
        at = at.saturating_add(1);
    }
    *value = Object::Array(kept);
    Ok(changed)
}

/// The children `next`, the entry after a layer that goes, hands up: the entries of an array, charged
/// to `budget` before they are copied. `None` when `next` is not an array, or is a group with a label,
/// which stays whole. An array reached by reference is taken once; coming back to it is a cycle.
fn promoted_children(
    doc: &Document,
    next: Option<&Object>,
    promoted: &mut BTreeSet<ObjRef>,
    budget: &mut usize,
) -> Result<Option<Vec<Object>>, LayerError> {
    let Some(next) = next else { return Ok(None) };
    let resolved = doc.resolve(next);
    let Some(children) = resolved.as_array() else { return Ok(None) };
    if children.first().is_some_and(|first| matches!(&*doc.resolve(first), Object::String(_))) {
        return Ok(None);
    }
    if let Some(r) = next.as_ref()
        && !promoted.insert(r)
    {
        return Err(LayerError::Damaged("the optional content configuration's order hands the same group up again and again".into()));
    }
    let Some(rest) = budget.checked_sub(children.len()) else { return Err(too_big()) };
    *budget = rest;
    Ok(Some(children.to_vec()))
}

/// Whether `value` is an array with no layer left in it: empty, or only text.
fn only_a_label(doc: &Document, value: &Object) -> bool {
    value.as_array().is_some_and(|a| a.iter().all(|x| matches!(&*doc.resolve(x), Object::String(_))))
}

fn too_big() -> LayerError {
    LayerError::Damaged("the optional content configuration is too large or too deeply nested to edit".into())
}
