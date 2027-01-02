// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Merging layers (ISO 32000-2 §8.11): everything that named a merged layer names the surviving
//! layer, and the merged layers leave the catalog.

use std::collections::BTreeSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;
use crate::config::{Change, change_array, edit_dict_entry, edit_entry_in, edit_object, forget_in_catalog};
use crate::require_layer;
use crate::scan::{Plan, scan};
use crate::slot::Shared;

/// What a merge changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeOutcome {
    /// Layers merged away.
    pub layers: usize,
    /// Resource bindings of marked content that now name the surviving layer.
    pub bindings: usize,
    /// Annotations, forms, images and patterns moved onto the surviving layer.
    pub objects: usize,
    /// Visibility rules that now name the surviving layer where they named a merged one.
    pub rules: usize,
}

/// Merge `merged` into `target`: the marked content, annotations, forms, images, patterns and
/// visibility rules that named a merged layer name `target`, and the merged layers leave
/// `/OCProperties`. What shows afterwards follows `target`'s own visibility, lock and print and
/// export states, not the merged layers'. The merged layers' own objects stay in the file,
/// unreferenced.
///
/// Refused, with the document unchanged, when `target` or a merged layer is not one of the
/// document's layers, no layer other than `target` is given, a rule is written inside a page's own
/// dictionaries, a `SetOCGState` action names a merged layer, an annotation written directly in a
/// page's `/Annots` is on one, the pages name a layer under two generations of one object, a
/// page's resources can't be traced, a stream is drawn with the layers bound to different names in
/// different places, or the document is larger or more deeply nested than the scan's limits allow.
pub fn merge_layers(doc: &mut Document, target: ObjRef, merged: &[ObjRef]) -> Result<MergeOutcome, LayerError> {
    require_layer(doc, target)?;
    let mut set = BTreeSet::new();
    for layer in merged.iter().filter(|m| **m != target) {
        require_layer(doc, *layer)?;
        set.insert(*layer);
    }
    if set.is_empty() {
        return Err(LayerError::NothingToMerge);
    }
    let mut staged = doc.clone();
    let outcome = apply(&mut staged, target, &set)?;
    *doc = staged;
    Ok(outcome)
}

fn apply(doc: &mut Document, target: ObjRef, merged: &BTreeSet<ObjRef>) -> Result<MergeOutcome, LayerError> {
    let plan = scan(doc, merged)?;
    let bindings = retarget_bindings(doc, &plan, target, merged)?;
    let objects = retarget_objects(doc, &plan, target, merged)?;
    for rule in &plan.rules {
        edit_object(doc, *rule, |doc, d| retarget_rule(doc, d, target, merged))?;
    }
    forget_in_catalog(doc, merged)?;
    Ok(MergeOutcome { layers: merged.len(), bindings, objects, rules: plan.rules.len() })
}

/// Point the `/Properties` entries that hold a merged layer at `target`.
fn retarget_bindings(doc: &mut Document, plan: &Plan, target: ObjRef, merged: &BTreeSet<ObjRef>) -> Result<usize, LayerError> {
    let mut moved = 0usize;
    for (owner, names) in plan.owners.iter().filter(|(_, n)| !n.props.is_empty()) {
        edit_object(doc, *owner, |doc, holder| {
            edit_dict_entry(doc, holder, "Resources", |doc, resources| {
                edit_dict_entry(doc, resources, "Properties", |_, props| {
                    for name in &names.props {
                        moved = moved.saturating_add(usize::from(retarget_entry(props, name, target, merged)));
                    }
                    Ok(())
                })
            })
        })?;
    }
    Ok(moved)
}

/// Point `dict`'s entry `key` at `target` when it holds a merged layer; whether it did.
fn retarget_entry(dict: &mut Dict, key: &[u8], target: ObjRef, merged: &BTreeSet<ObjRef>) -> bool {
    match dict.get(key).and_then(Object::as_ref) {
        Some(r) if merged.contains(&r) => {
            dict.set(key.to_vec(), Object::Ref(target));
            true
        }
        _ => false,
    }
}

/// Move the annotations, forms, images and patterns that sit on a merged layer onto `target`.
fn retarget_objects(doc: &mut Document, plan: &Plan, target: ObjRef, merged: &BTreeSet<ObjRef>) -> Result<usize, LayerError> {
    let holders: BTreeSet<ObjRef> = plan.oc_objects.iter().copied().chain(plan.annots.iter().map(|(_, a)| *a)).collect();
    let mut moved = 0usize;
    for holder in holders {
        edit_object(doc, holder, |_, d| {
            moved = moved.saturating_add(usize::from(retarget_entry(d, b"OC", target, merged)));
            Ok(())
        })?;
    }
    Ok(moved)
}

/// Point a visibility rule's `/OCGs` and `/VE` at `target` where they name a merged layer.
fn retarget_rule(doc: &mut Document, rule: &mut Dict, target: ObjRef, merged: &BTreeSet<ObjRef>) -> Result<(), LayerError> {
    retarget_entry(rule, b"OCGs", target, merged);
    let change = Change::Retarget(merged, target);
    for key in ["OCGs", "VE"] {
        let mut budget = 65_536usize;
        // The rule's arrays are its own: one the configuration names too is copied, not rewritten.
        edit_entry_in(doc, rule, key, &Shared::everything(), |doc, v| {
            change_array(doc, v, change, &Shared::everything(), 0, &mut budget).map(|()| true)
        })?;
    }
    Ok(())
}
