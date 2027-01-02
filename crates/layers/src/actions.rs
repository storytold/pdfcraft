// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Finding the actions that show or hide a layer (`/S /SetOCGState`, ISO 32000-2 §12.6.4.12) in
//! the places that run them: annotations and pages, bookmarks, the catalog. They name their
//! layers in `/State`, which the edits do not rewrite, so one that names a layer refuses the edit.
//! Not read: scripts (`/JavaScript` actions and the document's script tree), and the `/AA` of fields
//! that are not widgets themselves. A script that sets a layer's state is not seen.

use std::collections::BTreeSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;

/// How far a chain of `/Next` actions, or a bookmark tree, is followed.
const MAX_DEPTH: usize = 32;
/// Most actions and bookmarks read in all.
pub(crate) const MAX_READ: usize = 1 << 20;

/// Refuse when `action` (a reference to an action dictionary, or one written directly) or an
/// action that follows it (`/Next`) is a `SetOCGState` that names one of `layers`.
pub(crate) fn check(doc: &Document, layers: &BTreeSet<ObjRef>, action: Option<&Object>, budget: &mut usize) -> Result<(), LayerError> {
    check_at(doc, layers, action, 0, budget)
}

/// [`check`] for each action of an additional-actions dictionary (`/AA`).
pub(crate) fn check_all(doc: &Document, layers: &BTreeSet<ObjRef>, actions: Option<&Object>, budget: &mut usize) -> Result<(), LayerError> {
    let Some(actions) = actions else { return Ok(()) };
    let resolved = doc.resolve(actions);
    for (_, action) in resolved.as_dict().into_iter().flat_map(Dict::iter) {
        check_at(doc, layers, Some(action), 0, budget)?;
    }
    Ok(())
}

fn check_at(doc: &Document, layers: &BTreeSet<ObjRef>, action: Option<&Object>, depth: usize, budget: &mut usize) -> Result<(), LayerError> {
    let Some(action) = action else { return Ok(()) };
    let Some(rest) = budget.checked_sub(1) else { return Err(too_much()) };
    *budget = rest;
    if depth > MAX_DEPTH {
        return Err(too_much());
    }
    let resolved = doc.resolve(action);
    match &*resolved {
        Object::Array(items) => {
            for item in items {
                check_at(doc, layers, Some(item), depth.saturating_add(1), budget)?;
            }
            Ok(())
        }
        Object::Dict(d) => {
            if d.name(b"S") == Some(b"SetOCGState") {
                let state = d.get(b"State").map(|s| doc.resolve(s));
                for item in state.as_deref().and_then(Object::as_array).into_iter().flatten() {
                    let Some(rest) = budget.checked_sub(1) else { return Err(too_much()) };
                    *budget = rest;
                    if let Some(r) = item.as_ref()
                        && crate::scan::names_layer(doc, layers, r)?
                    {
                        return Err(LayerError::Damaged(
                            "an action that shows or hides the layer (SetOCGState) names it, and the edit does not rewrite actions".into(),
                        ));
                    }
                }
            }
            check_at(doc, layers, d.get(b"Next"), depth.saturating_add(1), budget)
        }
        _ => Ok(()),
    }
}

/// The catalog's actions (`/OpenAction`, `/AA`) and the bookmarks'.
pub(crate) fn check_document(doc: &Document, layers: &BTreeSet<ObjRef>, budget: &mut usize) -> Result<(), LayerError> {
    let Some(root) = doc.root() else { return Ok(()) };
    let catalog = doc.get(root);
    let Some(catalog) = catalog.as_dict() else { return Ok(()) };
    // An open action may also be a destination array: `check` ignores what is not an action.
    check(doc, layers, catalog.get(b"OpenAction"), budget)?;
    check_all(doc, layers, catalog.get(b"AA"), budget)?;
    let first = catalog.get(b"Outlines").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().and_then(|d| d.get(b"First").cloned()));
    bookmarks(doc, layers, first, budget)
}

/// The bookmark at `first`, the ones after it, and their children.
fn bookmarks(doc: &Document, layers: &BTreeSet<ObjRef>, first: Option<Object>, budget: &mut usize) -> Result<(), LayerError> {
    let mut pending: Vec<(Object, usize)> = first.into_iter().map(|f| (f, 0)).collect();
    while let Some((at, depth)) = pending.pop() {
        let Some(rest) = budget.checked_sub(1) else { return Err(too_much()) };
        *budget = rest;
        if depth > MAX_DEPTH {
            return Err(too_much());
        }
        let item = doc.resolve(&at);
        let Some(item) = item.as_dict() else { continue };
        check(doc, layers, item.get(b"A"), budget)?;
        pending.extend(item.get(b"Next").cloned().map(|n| (n, depth)));
        pending.extend(item.get(b"First").cloned().map(|c| (c, depth.saturating_add(1))));
    }
    Ok(())
}

fn too_much() -> LayerError {
    LayerError::Damaged("the actions or bookmarks are too many or too deep to read".into())
}
