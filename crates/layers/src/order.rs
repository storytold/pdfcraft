// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! The Layers panel's arrangement: the default configuration's `/Order` (ISO 32000-2 §8.11.4.3,
//! Table 99) read as rows, and the editable tree behind them.
//!
//! A row is a layer or a folder (a nested array whose first element is a text string). A layer's
//! sublayers follow it as an unlabelled nested array; a folder's entries follow its label inside
//! its own array. Rows are numbered from 0 in panel order, as `doc_info` lists `layer_order`.
//! Entries that are neither (a number, a dangling reference, a stray string) show no row and are
//! kept as they are.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_cos::{Document, ObjRef, Object};

use crate::owners::RefCounts;
use crate::slot::{Shared, chase};
use crate::{default_config, oc_properties};

/// Deepest nesting of arrays read from `/Order`.
pub(crate) const MAX_DEPTH: usize = 32;
/// Most elements read from `/Order`, over all its arrays.
const MAX_ELEMENTS: usize = 65_536;
/// Most rows the panel presents; beyond them nothing is listed, so nothing is edited.
pub(crate) const MAX_ROWS: usize = 4096;
/// Why `/Order` can't be edited when it lists more than [`MAX_ROWS`] rows.
pub(crate) const TOO_MANY_ROWS: &str = "it has more rows than the Layers panel lists";
/// Most characters of a folder's label.
pub const MAX_LABEL_CHARS: usize = 256;

/// What a row presents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderItem {
    Layer(ObjRef),
    /// A folder, by its label.
    Folder(String),
}

/// One row of the Layers panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderRow {
    /// Nesting level, 0 at the top.
    pub depth: usize,
    pub item: OrderItem,
}

/// Where a row goes, or a new folder: counted in the rows as they are before the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// After everything, at the top level.
    End,
    /// Just before this row, at its level.
    Before(usize),
    /// After the last entry of this folder.
    EndOf(usize),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum OrderError {
    #[error("the document has no layers")]
    NoLayers,
    #[error("there is no row {} in the Layers panel", .0.saturating_add(1))]
    NoSuchRow(usize),
    #[error("row {} is a layer, not a folder", .0.saturating_add(1))]
    NotAFolder(usize),
    #[error("a folder's name can't be empty")]
    EmptyLabel,
    #[error("a folder's name can't be longer than {MAX_LABEL_CHARS} characters")]
    LabelTooLong,
    #[error("a row can't be moved into itself or into a folder it holds")]
    IntoItself,
    #[error("the layer order can't be edited: {0}")]
    NotEditable(&'static str),
    #[error("the change would not read back as asked, so the layer order is left as it was")]
    Inexpressible,
    #[error("the document's objects are damaged: {0}")]
    Damaged(String),
}

/// One `/Order` element, with the arrays reached through references loaded, so the arrangement
/// can be edited as a whole and written back.
#[derive(Clone, Debug)]
pub(crate) enum Raw {
    /// A layer reference, a label, or anything else, kept as it is.
    Item(Object),
    Array {
        /// The reference the parent holds and the object its chain ends at, when indirect.
        link: Option<(ObjRef, ObjRef)>,
        /// Something outside the arrangement may hold the object too, so a change goes to a new
        /// object and the one it came from stays as it is.
        detach: bool,
        items: Vec<Raw>,
        /// The text a leading string element gives.
        label: Option<String>,
    },
}

impl Raw {
    pub(crate) fn plain(items: Vec<Raw>) -> Self {
        Raw::Array { link: None, detach: false, items, label: None }
    }

    /// A folder holding `items` after its label.
    pub(crate) fn folder(label: &str, mut items: Vec<Raw>) -> Self {
        items.insert(0, Raw::Item(Object::String(pdfcraft_cos::PdfString::text(label))));
        Raw::Array { link: None, detach: false, items, label: Some(label.to_string()) }
    }

    /// The elements of the array at `path` (indices from the root).
    pub(crate) fn items_at(&mut self, path: &[usize]) -> Option<&mut Vec<Raw>> {
        let Raw::Array { items, .. } = self else { return None };
        match path.split_first() {
            None => Some(items),
            Some((&i, rest)) => items.get_mut(i)?.items_at(rest),
        }
    }

    fn is_empty_plain(&self) -> bool {
        matches!(self, Raw::Array { items, label: None, .. } if items.is_empty())
    }
}

/// `/Order` as loaded, with what it was read under.
pub(crate) struct Loaded {
    pub(crate) root: Raw,
    /// The layers `/OCGs` lists.
    pub(crate) layers: HashSet<ObjRef>,
}

/// The layers `/OCGs` lists whose objects are dictionaries, each once, as the panel lists them.
fn registered(doc: &Document, ocgs: Option<&Object>) -> Vec<ObjRef> {
    let mut seen = HashSet::new();
    let list = ocgs.map(|o| doc.resolve(o));
    let list = list.as_deref().and_then(Object::as_array).map_or(&[][..], Vec::as_slice);
    list.iter().filter_map(Object::as_ref).filter(|r| doc.resolve(&Object::Ref(*r)).as_dict().is_some() && seen.insert(*r)).collect()
}

/// Load the default configuration's `/Order`. A missing or empty one is taken to list every layer
/// when `make_up` is set (so a file without one can be arranged), and refused otherwise by
/// loading as empty.
pub(crate) fn load(doc: &Document, make_up: bool, counts: &RefCounts) -> Result<Loaded, OrderError> {
    load_with(doc, make_up, Some(counts))
}

/// [`load`] without counting who holds what: the arrangement's shape only, for a question that
/// does not depend on ownership of the arrays. Who else holds an array is not counted.
pub(crate) fn load_shape(doc: &Document) -> Result<Loaded, OrderError> {
    load_with(doc, false, None)
}

fn load_with(doc: &Document, make_up: bool, counts: Option<&RefCounts>) -> Result<Loaded, OrderError> {
    let ocp = oc_properties(doc).ok_or(OrderError::NoLayers)?;
    let listed = registered(doc, ocp.get(b"OCGs"));
    if listed.is_empty() {
        return Err(OrderError::NoLayers);
    }
    let catalog = doc.root().map(|r| doc.get(r)).and_then(|c| c.as_dict().cloned()).ok_or(OrderError::NoLayers)?;
    let shared = counts.map_or_else(Shared::nothing, |c| Shared::of_catalog(doc, &catalog, c));
    let layers: HashSet<ObjRef> = listed.iter().copied().collect();
    let entry = default_config(doc).and_then(|c| c.get(b"Order").cloned());
    let mut walk = Walk { seen: HashSet::new(), budget: MAX_ELEMENTS, labels: HashMap::new() };
    let root = match &entry {
        None | Some(Object::Null) => None,
        Some(o) => {
            let (at, v) = match o {
                Object::Ref(r) => match chase(doc, *r) {
                    Some((at, v)) => (Some(at), v),
                    None => (None, Arc::new(Object::Null)),
                },
                other => (None, Arc::new(other.clone())),
            };
            match &*v {
                Object::Array(_) => {
                    if let Some(at) = at {
                        walk.seen.insert(at);
                    }
                    Some(load_array(doc, &v, (None, false), 0, &mut walk, &shared)?)
                }
                Object::Null => None,
                _ => return Err(OrderError::NotEditable("/Order is not an array")),
            }
        }
    };
    let root = match root {
        Some(Raw::Array { items, .. }) if !items.is_empty() => Raw::plain(items),
        _ if make_up => Raw::plain(listed.iter().map(|r| Raw::Item(Object::Ref(*r))).collect()),
        _ => Raw::plain(Vec::new()),
    };
    Ok(Loaded { root, layers })
}

/// What loading `/Order` has met: the arrays visited, the entries still allowed, and the folder
/// names decoded so far (by the string's object, so a string many arrays name is decoded once).
struct Walk {
    seen: HashSet<ObjRef>,
    budget: usize,
    labels: HashMap<ObjRef, String>,
}

/// A folder's name from its first entry: cut at the limit while it is decoded, and kept by the
/// string object a chain of references ends at, so aliases of one string decode it once.
fn label_of(doc: &Document, first: &Object, labels: &mut HashMap<ObjRef, String>) -> Option<String> {
    let decode = |s: &pdfcraft_cos::PdfString| {
        #[cfg(test)]
        DECODES.with(|n| n.set(n.get() + 1));
        s.text_chars().take(MAX_LABEL_CHARS).collect::<String>()
    };
    let Object::Ref(head) = first else {
        return match first {
            Object::String(s) => Some(decode(s)),
            _ => None,
        };
    };
    let (at, value) = chase(doc, *head)?;
    if let Some(known) = labels.get(&at) {
        return Some(known.clone());
    }
    let Object::String(s) = &*value else { return None };
    let text = decode(s);
    labels.insert(at, text.clone());
    Some(text)
}

#[cfg(test)]
thread_local! {
    /// Folder names decoded on this thread, for tests of how often a load decodes.
    static DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn load_array(
    doc: &Document,
    value: &Object,
    (link, detach): (Option<(ObjRef, ObjRef)>, bool),
    depth: usize,
    walk: &mut Walk,
    shared: &Shared,
) -> Result<Raw, OrderError> {
    let Object::Array(elements) = value else { return Ok(Raw::Item(value.clone())) };
    if depth > MAX_DEPTH {
        return Err(OrderError::NotEditable("it nests deeper than readers read"));
    }
    let mut items = Vec::with_capacity(elements.len().min(1024));
    for element in elements {
        walk.budget = walk.budget.checked_sub(1).ok_or(OrderError::NotEditable("it has more entries than readers read"))?;
        items.push(load_element(doc, element, depth, walk, shared)?);
    }
    let label = match items.first() {
        Some(Raw::Item(o)) => label_of(doc, o, &mut walk.labels),
        _ => None,
    };
    Ok(Raw::Array { link, detach, items, label })
}

fn load_element(doc: &Document, element: &Object, depth: usize, walk: &mut Walk, shared: &Shared) -> Result<Raw, OrderError> {
    let (head, at, value) = match element {
        Object::Ref(r) => match chase(doc, *r) {
            Some((at, v)) => (Some(*r), Some(at), v),
            None => return Ok(Raw::Item(element.clone())),
        },
        other => (None, None, Arc::new(other.clone())),
    };
    if !matches!(&*value, Object::Array(_)) {
        return Ok(Raw::Item(element.clone()));
    }
    let link = head.zip(at);
    if let Some(at) = at {
        if !walk.seen.insert(at) {
            return Err(OrderError::NotEditable("an array in it is shared or cyclic"));
        }
        if shared.holds(at) {
            return Err(OrderError::NotEditable("an array in it is shared with another entry of the configuration"));
        }
    }
    let detach = at.is_some_and(|at| shared.held_elsewhere(at));
    load_array(doc, &value, (link, detach), depth.saturating_add(1), walk, shared)
}

/// A row with where it sits in the raw arrays.
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub(crate) row: OrderRow,
    /// The element's index path from the root: the container's, then its index in it.
    pub(crate) at: Vec<usize>,
    /// The last index in the same container that belongs to the row (a layer's sublayer array).
    pub(crate) end: usize,
    /// Rows from this one to the last one inside it.
    pub(crate) rows: usize,
}

/// The rows `root` presents, refused when it presents more than the panel lists.
pub(crate) fn scan(root: &Raw, layers: &HashSet<ObjRef>) -> Result<Vec<Placed>, OrderError> {
    let mut out = Vec::new();
    if let Raw::Array { items, .. } = root {
        walk(items, 0, &mut Vec::new(), 0, layers, &mut out)?;
    }
    Ok(out)
}

fn walk(items: &[Raw], first: usize, path: &mut Vec<usize>, depth: usize, layers: &HashSet<ObjRef>, out: &mut Vec<Placed>) -> Result<(), OrderError> {
    let mut i = first;
    while i < items.len() {
        let here = |path: &[usize], i: usize| [path, &[i]].concat();
        match &items[i] {
            Raw::Item(Object::Ref(r)) if layers.contains(r) => {
                let start = out.len();
                out.push(Placed { row: OrderRow { depth, item: OrderItem::Layer(*r) }, at: here(path, i), end: i, rows: 1 });
                if let Some(Raw::Array { items: sub, label: None, .. }) = items.get(i.saturating_add(1)) {
                    i = i.saturating_add(1);
                    path.push(i);
                    walk(sub, 0, path, depth.saturating_add(1), layers, out)?;
                    path.pop();
                    out[start].end = i;
                }
                out[start].rows = out.len() - start;
            }
            Raw::Array { items: sub, label: Some(label), .. } => {
                let start = out.len();
                out.push(Placed { row: OrderRow { depth, item: OrderItem::Folder(label.clone()) }, at: here(path, i), end: i, rows: 1 });
                path.push(i);
                walk(sub, 1, path, depth.saturating_add(1), layers, out)?;
                path.pop();
                out[start].rows = out.len() - start;
            }
            Raw::Array { items: sub, label: None, .. } => {
                path.push(i);
                walk(sub, 0, path, depth.saturating_add(1), layers, out)?;
                path.pop();
            }
            Raw::Item(_) => {}
        }
        if out.len() > MAX_ROWS {
            return Err(OrderError::NotEditable(TOO_MANY_ROWS));
        }
        i = i.saturating_add(1);
    }
    Ok(())
}

/// Remove, from the innermost outwards, unlabelled arrays on `container`'s path that were left
/// empty: an empty sublayer array presents nothing. Returns the container and index where the
/// last one stood, which is where two entries that were apart now meet.
pub(crate) fn prune(root: &mut Raw, container: &[usize]) -> Option<(Vec<usize>, usize)> {
    let mut path = container.to_vec();
    let mut gap = None;
    while let Some((&last, parent)) = path.split_last() {
        let empty = root.items_at(parent).and_then(|v| v.get(last)).is_some_and(Raw::is_empty_plain);
        if !empty {
            break;
        }
        if let Some(items) = root.items_at(parent) {
            items.remove(last);
        }
        gap = Some((parent.to_vec(), last));
        path.pop();
    }
    gap
}

/// The rows the Layers panel presents for the default configuration's `/Order`: none when the
/// file has none.
pub fn order_rows(doc: &Document) -> Result<Vec<OrderRow>, OrderError> {
    order_rows_counted(doc, &RefCounts::of(doc))
}

/// [`order_rows`] under counts of who holds what that an edit already made.
pub(crate) fn order_rows_counted(doc: &Document, counts: &RefCounts) -> Result<Vec<OrderRow>, OrderError> {
    let loaded = load(doc, false, counts)?;
    Ok(scan(&loaded.root, &loaded.layers)?.into_iter().map(|p| p.row).collect())
}

#[cfg(test)]
mod tests {
    use pdfcraft_cos::{Dict, PdfString};

    use super::*;

    #[test]
    fn a_name_many_folders_share_is_decoded_once() {
        let mut doc = Document::new_empty();
        let layer = {
            let mut g = Dict::new();
            g.set("Type", Object::name("OCG"));
            g.set("Name", Object::String(PdfString::text("L")));
            doc.add(Object::Dict(g))
        };
        let label = doc.add(Object::String(PdfString::text(&"x".repeat(100_000))));
        let folders: Vec<Object> = (0..50).map(|_| Object::Array(vec![Object::Ref(label)])).collect();
        let mut config = Dict::new();
        config.set("Order", Object::Array(folders));
        let mut ocp = Dict::new();
        ocp.set("OCGs", Object::Array(vec![Object::Ref(layer)]));
        ocp.set("D", Object::Dict(config));
        let mut catalog = Dict::new();
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("OCProperties", Object::Dict(ocp));
        let root = doc.add(Object::Dict(catalog));
        doc.trailer_mut().set("Root", Object::Ref(root));
        DECODES.with(|n| n.set(0));
        let rows = order_rows(&doc).unwrap();
        assert_eq!(rows.len(), 50);
        assert!(rows.iter().all(|r| r.item == OrderItem::Folder("x".repeat(MAX_LABEL_CHARS))));
        assert_eq!(DECODES.with(std::cell::Cell::get), 1, "one decode for fifty folders naming the same string");
    }

    #[test]
    fn aliases_of_one_name_string_are_decoded_once() {
        let mut doc = Document::new_empty();
        let layer = {
            let mut g = Dict::new();
            g.set("Type", Object::name("OCG"));
            g.set("Name", Object::String(PdfString::text("L")));
            doc.add(Object::Dict(g))
        };
        let label = doc.add(Object::String(PdfString::text(&"x".repeat(100_000))));
        let folders: Vec<Object> = (0..50).map(|_| Object::Array(vec![Object::Ref(doc.add(Object::Ref(label)))])).collect();
        let mut config = Dict::new();
        config.set("Order", Object::Array(folders));
        let mut ocp = Dict::new();
        ocp.set("OCGs", Object::Array(vec![Object::Ref(layer)]));
        ocp.set("D", Object::Dict(config));
        let mut catalog = Dict::new();
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("OCProperties", Object::Dict(ocp));
        let root = doc.add(Object::Dict(catalog));
        doc.trailer_mut().set("Root", Object::Ref(root));
        DECODES.with(|n| n.set(0));
        let rows = order_rows(&doc).unwrap();
        assert_eq!(rows.len(), 50);
        assert_eq!(DECODES.with(std::cell::Cell::get), 1, "fifty alias objects of one string decode it once");
    }
}
