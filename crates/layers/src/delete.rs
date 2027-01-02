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
use crate::scrub::{self, Carry, Names, Refusal, Scrubbed, scrub};

/// Most decoded content bytes read in one delete.
const MAX_DECODED: usize = 256 << 20;

/// Most saved graphics states kept, in all, between the streams of the whole document (each
/// stream's copy counts).
const MAX_RETAINED: usize = 4 << 20;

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
/// moving what stays (including text that follows removed text across a page's content streams).
/// Also refused, in both modes, when a rule is written inside a page's own dictionaries, a
/// `SetOCGState` action names the layer, an annotation written directly in a page's `/Annots` is
/// on it, the pages name the layer under two generations of one object, a page's resources can't
/// be traced, or the document is larger or more deeply nested than the scan's limits allow. With
/// `KeepUnlayered`, a stream whose marked content can't be taken out is left as it is: its markers
/// then name nothing, and what they mark shows as it always did.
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
    // `/P` may be written as a reference; anything but an absent entry or one of these two names refuses.
    let policy = dict.get(b"P").map(|p| doc.resolve(p));
    let default_policy = policy.as_deref().is_none_or(|p| p.as_name().is_some_and(|n| matches!(n, b"AnyOn" | b"AllOn")));
    if dict.contains(b"VE") || !default_policy {
        return false;
    }
    let groups: Vec<ObjRef> = match dict.get(b"OCGs").map(|g| doc.resolve(g)).as_deref() {
        Some(Object::Array(items)) => items.iter().filter_map(Object::as_ref).collect(),
        _ => dict.get(b"OCGs").and_then(Object::as_ref).into_iter().collect(),
    };
    !groups.is_empty() && groups.iter().all(|g| *g == layer)
}

/// Rewrite the content streams that use the layer's names; returns how many changed. With
/// `remove`, a page's streams go through in reading order, each given what the one before left.
fn rewrite_streams(doc: &mut Document, plan: &Plan, remove: bool) -> Result<(usize, Scrubbed), LayerError> {
    let mut run = Run { budget: DecodeBudget::new(MAX_DECODED, 0), changed: 0, total: Scrubbed::default() };
    let mut after: BTreeMap<ObjRef, (Option<ObjRef>, Carry)> = BTreeMap::new();
    let mut retained = 0usize;
    // A form is drawn in the graphics state of its call, which the streams that call it may leave
    // with text adding to the clipping path; a form's text is then not taken out.
    let in_page: BTreeSet<ObjRef> = plan.sequences.iter().flatten().copied().collect();
    let forms_to_clean = plan.streams.iter().any(|(s, n)| !n.is_empty() && !in_page.contains(s));
    let form_carry = if remove && forms_to_clean && calls_under_clip(doc, plan) { Carry::clipping() } else { Carry::default() };
    if remove {
        for sequence in &plan.sequences {
            let mut carry = Carry::default();
            let mut before = None;
            for stream in sequence {
                let names = plan.streams.get(stream).filter(|n| !n.is_empty());
                // `scan` gives every stream of a page the same names, so a page's streams are all named or none is.
                let Some(names) = names else { break };
                // A stream drawn after different streams on different pages would need two rewrites.
                if let Some((known, left)) = after.get(stream) {
                    if *known != before {
                        return Err(LayerError::ContentNotRewritable(
                            stream.num,
                            stream.generation,
                            "it follows different content on different pages",
                        ));
                    }
                    carry = left.clone();
                } else {
                    run.one(doc, *stream, names, true, &mut carry)?;
                    retained = retained.saturating_add(carry.depth()).saturating_add(1);
                    if retained > MAX_RETAINED {
                        return Err(LayerError::ContentNotRewritable(
                            stream.num,
                            stream.generation,
                            "the graphics states its streams leave for each other are too many to keep",
                        ));
                    }
                    after.insert(*stream, (before, carry.clone()));
                }
                before = Some(*stream);
            }
        }
    }
    for (stream, names) in plan.streams.iter().filter(|(s, n)| !n.is_empty() && !after.contains_key(*s)) {
        let mut carry = if in_page.contains(stream) { Carry::default() } else { form_carry.clone() };
        run.one(doc, *stream, names, remove, &mut carry)?;
    }
    Ok((run.changed, run.total))
}

/// Whether any stream of the plan calls an object under a clipping text mode; a stream that can't
/// be decoded is taken to.
fn calls_under_clip(doc: &Document, plan: &Plan) -> bool {
    let mut budget = DecodeBudget::new(MAX_DECODED, 0);
    // A page's streams are one content stream: the mode and saved states go from each to the next.
    let in_page: BTreeSet<ObjRef> = plan.sequences.iter().flatten().copied().collect();
    let loose = plan.streams.keys().filter(|s| !in_page.contains(s)).map(|s| vec![*s]);
    for sequence in plan.sequences.iter().cloned().chain(loose) {
        let mut state = scrub::ClipScan::default();
        for stream in &sequence {
            let object = doc.get(*stream);
            let Object::Stream(s) = &*object else { continue };
            let Ok(data) = budget.decode_strict(doc, s) else { return true };
            if scrub::calls_under_clip(&data, &mut state) {
                return true;
            }
        }
    }
    false
}

struct Run {
    budget: DecodeBudget,
    changed: usize,
    total: Scrubbed,
}

impl Run {
    /// Rewrite one stream. A stream that can't be (and `remove` is set) refuses the delete; with
    /// `KeepUnlayered` it is left as it is.
    fn one(&mut self, doc: &mut Document, stream: ObjRef, names: &Names, remove: bool, carry: &mut Carry) -> Result<(), LayerError> {
        match scrub_stream(doc, &mut self.budget, stream, names, remove, carry) {
            Ok(Some((new, done))) => {
                doc.set_existing(stream, new).map_err(|e| LayerError::Damaged(e.to_string()))?;
                self.changed = self.changed.saturating_add(1);
                self.total.sections = self.total.sections.saturating_add(done.sections);
                self.total.paints = self.total.paints.saturating_add(done.paints);
                self.total.calls = self.total.calls.saturating_add(done.calls);
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(why) if remove => Err(LayerError::ContentNotRewritable(stream.num, stream.generation, why)),
            Err(_) => Ok(()),
        }
    }
}

fn scrub_stream(
    doc: &Document,
    budget: &mut DecodeBudget,
    at: ObjRef,
    names: &Names,
    remove: bool,
    carry: &mut Carry,
) -> Result<Option<(Stream, Scrubbed)>, Refusal> {
    let object = doc.get(at);
    let Object::Stream(stream) = &*object else { return Ok(None) };
    if stream.dict.contains(b"F") {
        return Err("it is stored outside the file");
    }
    let data = budget.decode_strict(doc, stream).map_err(|_| "it can't be decoded")?;
    let Some((new, done)) = scrub(&data, names, remove, carry)? else { return Ok(None) };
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
            // An annotation listed only for its appearance keeps its own `/OC` (another layer).
            if plan.own_oc.contains(annot) {
                edit_object(doc, *annot, |_, d| {
                    d.remove(b"OC");
                    Ok(())
                })?;
            }
            continue;
        }
        let object = doc.get(*annot);
        let dict = object.as_dict();
        if dict.is_some_and(|d| d.name(b"Subtype") == Some(b"Widget")) {
            return Err(LayerError::HasWidget(annot.num, annot.generation));
        }
        if plan.mixed.contains(annot) {
            return Err(LayerError::MixedAppearances(annot.num, annot.generation));
        }
        let entry = gone.entry(*page).or_default();
        entry.insert(*annot);
        entry.extend(dict.and_then(|d| d.get(b"Popup")).and_then(Object::as_ref));
    }
    let mut released: BTreeSet<ObjRef> = BTreeSet::new();
    for (page, annots) in &mut gone {
        released.extend(add_replies(doc, *page, annots));
    }
    for member in &released {
        edit_object(doc, *member, |_, d| {
            d.remove(b"IRT");
            d.remove(b"RT");
            Ok(())
        })?;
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

/// Add to `gone` the annotations on `page` that answer one of them through `/IRT` (and theirs in
/// turn), with their pop-ups, as deleting a comment does. A member of a group (`/RT /Group`) is
/// not removed: it is returned, to lose its `/IRT` and stand alone.
fn add_replies(doc: &Document, page: ObjRef, gone: &mut BTreeSet<ObjRef>) -> Vec<ObjRef> {
    let mut released = Vec::new();
    let page_object = doc.get(page);
    let Some(list) = page_object.as_dict().and_then(|d| d.get(b"Annots")).map(|a| doc.resolve(a)) else { return released };
    let Some(items) = list.as_array() else { return released };
    // Each annotation on the page that answers another, keyed by the one it answers.
    let mut answers: BTreeMap<ObjRef, Vec<(ObjRef, bool, Option<ObjRef>)>> = BTreeMap::new();
    for annot in items.iter().filter_map(Object::as_ref) {
        let object = doc.get(annot);
        let Some(d) = object.as_dict() else { continue };
        if let Some(to) = d.get(b"IRT").and_then(Object::as_ref) {
            let group = d.name(b"RT") == Some(b"Group");
            answers.entry(to).or_default().push((annot, group, d.get(b"Popup").and_then(Object::as_ref)));
        }
    }
    let mut queue: Vec<ObjRef> = gone.iter().copied().collect();
    while let Some(parent) = queue.pop() {
        for (reply, group, popup) in answers.get(&parent).into_iter().flatten() {
            if *group {
                released.push(*reply);
            } else if gone.insert(*reply) {
                gone.extend(popup.iter().copied());
                queue.push(*reply);
            }
        }
    }
    released
}
