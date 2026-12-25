// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Deleting a layer (ISO 32000-2 §8.11): its marked content stays on the page without the layer or
//! goes with it, and the layer leaves the catalog's lists and configurations.

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_cos::{DecodeBudget, Document, ObjRef, Object, Stream};

use crate::LayerError;
use crate::config::{edit_dict_entry, edit_entry, edit_object, forget_in_catalog};
use crate::require_layer;
use crate::scan::{Plan, scan};
use crate::scrub::{Names, Refusal, Scrubbed, scrub};

/// Most decoded content bytes read in one delete.
const MAX_DECODED: usize = 256 << 20;

/// What becomes of what the layer drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentPolicy {
    /// It stays on the page, on no layer.
    KeepUnlayered,
    /// It goes: the marked content's drawing, and the annotations and objects on the layer.
    RemoveContent,
}

/// What a delete changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeleteOutcome {
    /// Marked content sections whose markers were taken out.
    pub sections: usize,
    /// Content streams rewritten.
    pub streams: usize,
    /// Annotations taken off the layer (kept) or removed.
    pub annotations: usize,
    /// Forms, images and patterns taken off the layer.
    pub xobjects: usize,
    /// Drawing operators removed with the layer's content.
    pub paints: usize,
    /// Calls of objects on the layer removed.
    pub calls: usize,
}

/// Delete `layer`: it leaves `/OCProperties` (`/OCGs`, `/D` and the alternate configurations:
/// `/ON`, `/OFF`, `/Locked`, `/Order`, `/RBGroups`, `/AS`), the resource bindings and `/OC`
/// entries that named it go, and what it drew stays on the page (`KeepUnlayered`) or goes with
/// it (`RemoveContent`). The layer's own object stays in the file, unreferenced.
///
/// Refused, with the document unchanged, when `layer` is not one of the document's layers; a
/// visibility rule names it with other layers or in a way that is not the layer alone; with
/// `RemoveContent`, a form field widget sits on it or a content stream can't be rewritten without
/// moving what stays. With `KeepUnlayered`, a stream whose marked content can't be taken out is
/// left as it is: its markers then name nothing, and what they mark shows as it always did.
pub fn delete_layer(doc: &mut Document, layer: ObjRef, policy: ContentPolicy) -> Result<DeleteOutcome, LayerError> {
    require_layer(doc, layer)?;
    let mut staged = doc.clone();
    let outcome = apply(&mut staged, layer, policy)?;
    *doc = staged;
    Ok(outcome)
}

fn apply(doc: &mut Document, layer: ObjRef, policy: ContentPolicy) -> Result<DeleteOutcome, LayerError> {
    let remove = policy == ContentPolicy::RemoveContent;
    let layers = BTreeSet::from([layer]);
    let plan = scan(doc, &layers)?;
    for rule in &plan.rules {
        if !is_alias(doc, *rule, layer) {
            return Err(LayerError::InMembership(rule.num, rule.generation));
        }
    }
    let mut out = DeleteOutcome::default();
    let (streams, done) = rewrite_streams(doc, &plan, remove)?;
    out.streams = streams;
    out.sections = done.sections;
    out.paints = done.paints;
    out.calls = done.calls;
    strip_bindings(doc, &plan)?;
    out.xobjects = strip_oc(doc, &plan)?;
    out.annotations = handle_annotations(doc, &plan, remove)?;
    forget_in_catalog(doc, &layers)?;
    Ok(out)
}

/// Whether the visibility rule `rule` shows exactly what `layer` shows: it names that one layer,
/// with the default policy and no expression.
fn is_alias(doc: &Document, rule: ObjRef, layer: ObjRef) -> bool {
    let object = doc.get(rule);
    let Some(dict) = object.as_dict() else { return false };
    if dict.contains(b"VE") || !matches!(dict.name(b"P"), None | Some(b"AnyOn" | b"AllOn")) {
        return false;
    }
    let groups: Vec<ObjRef> = match dict.get(b"OCGs").map(|g| doc.resolve(g)).as_deref() {
        Some(Object::Array(items)) => items.iter().filter_map(Object::as_ref).collect(),
        _ => dict.get(b"OCGs").and_then(Object::as_ref).into_iter().collect(),
    };
    !groups.is_empty() && groups.iter().all(|g| *g == layer)
}

/// Rewrite the content streams that use the layer's names; returns how many changed.
fn rewrite_streams(doc: &mut Document, plan: &Plan, remove: bool) -> Result<(usize, Scrubbed), LayerError> {
    let mut budget = DecodeBudget::new(MAX_DECODED, 0);
    let mut changed = 0usize;
    let mut total = Scrubbed::default();
    for (stream, names) in &plan.streams {
        if names.is_empty() {
            continue;
        }
        match scrub_stream(doc, &mut budget, *stream, names, remove) {
            Ok(Some((new, done))) => {
                doc.set_existing(*stream, new).map_err(|e| LayerError::Damaged(e.to_string()))?;
                changed = changed.saturating_add(1);
                total.sections = total.sections.saturating_add(done.sections);
                total.paints = total.paints.saturating_add(done.paints);
                total.calls = total.calls.saturating_add(done.calls);
            }
            Ok(None) => {}
            Err(why) if remove => return Err(LayerError::ContentNotRewritable(stream.num, stream.generation, why)),
            Err(_) => {}
        }
    }
    Ok((changed, total))
}

fn scrub_stream(doc: &Document, budget: &mut DecodeBudget, at: ObjRef, names: &Names, remove: bool) -> Result<Option<(Stream, Scrubbed)>, Refusal> {
    let object = doc.get(at);
    let Object::Stream(stream) = &*object else { return Ok(None) };
    if stream.dict.contains(b"F") {
        return Err("it is stored outside the file");
    }
    let data = budget.decode_strict(doc, stream).map_err(|_| "it can't be decoded")?;
    let Some((new, done)) = scrub(&data, names, remove)? else { return Ok(None) };
    let mut dict = stream.dict.clone();
    dict.remove(b"DL");
    Ok(Some((Stream::flate(dict, &new), done)))
}

/// Take the layer's names out of the resource dictionaries' `/Properties`.
fn strip_bindings(doc: &mut Document, plan: &Plan) -> Result<(), LayerError> {
    for (owner, names) in plan.owners.iter().filter(|(_, n)| !n.props.is_empty()) {
        edit_object(doc, *owner, |doc, holder| {
            edit_dict_entry(doc, holder, "Resources", |doc, resources| {
                edit_dict_entry(doc, resources, "Properties", |_, props| {
                    names.props.iter().for_each(|n| {
                        props.remove(n);
                    });
                    Ok(())
                })
            })
        })?;
    }
    Ok(())
}

/// Take the `/OC` entry off the forms, images and patterns that sit on the layer.
fn strip_oc(doc: &mut Document, plan: &Plan) -> Result<usize, LayerError> {
    for object in &plan.oc_objects {
        edit_object(doc, *object, |_, d| {
            d.remove(b"OC");
            Ok(())
        })?;
    }
    Ok(plan.oc_objects.len())
}

/// Keep the layer's annotations on no layer, or remove them (and their pop-ups) from their pages.
fn handle_annotations(doc: &mut Document, plan: &Plan, remove: bool) -> Result<usize, LayerError> {
    let mut gone: BTreeMap<ObjRef, BTreeSet<ObjRef>> = BTreeMap::new();
    for (page, annot) in &plan.annots {
        if !remove {
            edit_object(doc, *annot, |_, d| {
                d.remove(b"OC");
                Ok(())
            })?;
            continue;
        }
        let object = doc.get(*annot);
        let dict = object.as_dict();
        if dict.is_some_and(|d| d.name(b"Subtype") == Some(b"Widget")) {
            return Err(LayerError::HasWidget(annot.num, annot.generation));
        }
        let entry = gone.entry(*page).or_default();
        entry.insert(*annot);
        entry.extend(dict.and_then(|d| d.get(b"Popup")).and_then(Object::as_ref));
    }
    for (page, annots) in &gone {
        edit_object(doc, *page, |doc, holder| {
            edit_entry(doc, holder, "Annots", |_, list| {
                if let Object::Array(items) = list {
                    items.retain(|x| x.as_ref().is_none_or(|r| !annots.contains(&r)));
                }
                Ok(true)
            })
        })?;
    }
    Ok(plan.annots.len())
}
