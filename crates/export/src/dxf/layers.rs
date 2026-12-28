// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Optional content: the groups the file's default configuration switches off, and whether a
//! group or membership dictionary (`/OC`) hides what it marks, by its policy (`/P`) or its
//! visibility expression (`/VE`). What cannot be evaluated is reported as [`Visibility::Unreadable`].

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most groups read from the configuration's arrays.
const MAX_GROUPS: usize = 100_000;
/// Deepest nesting of a visibility expression.
const MAX_VE_DEPTH: usize = 16;
/// Most nodes one visibility expression may visit.
const MAX_VE_NODES: usize = 4096;

#[derive(Debug, Default)]
pub(crate) struct Layers {
    off: HashSet<ObjRef>,
}

impl Layers {
    /// The groups off in the default configuration (`/BaseState` and the `/ON` and `/OFF`
    /// arrays); none when the file has no optional content.
    pub(crate) fn read(doc: &Document) -> Self {
        let mut layers = Self::default();
        let root = doc.trailer().get(b"Root").map(|r| doc.resolve(r));
        let props = root.as_ref().and_then(|r| r.as_dict()).and_then(|d| d.get(b"OCProperties")).map(|p| doc.resolve(p));
        let Some(props) = props.as_ref().and_then(|p| p.as_dict()) else { return layers };
        let config = props.get(b"D").map(|d| doc.resolve(d));
        let Some(config) = config.as_ref().and_then(|c| c.as_dict()) else { return layers };
        let refs = |d: &Dict, key: &[u8]| -> Vec<ObjRef> {
            let a = d.get(key).map(|o| doc.resolve(o));
            a.as_ref().and_then(|a| a.as_array()).map(|a| a.iter().take(MAX_GROUPS).filter_map(Object::as_ref).collect()).unwrap_or_default()
        };
        let base_off = config.get(b"BaseState").map(|b| doc.resolve(b)).is_some_and(|b| b.as_name() == Some(b"OFF".as_slice()));
        if base_off {
            let on: HashSet<ObjRef> = refs(config, b"ON").into_iter().collect();
            layers.off = refs(props, b"OCGs").into_iter().filter(|g| !on.contains(g)).collect();
        } else {
            layers.off = refs(config, b"OFF").into_iter().collect();
        }
        layers
    }

    /// Whether what `oc` marks is shown. `oc` is a group (by reference) or a membership
    /// dictionary; a membership dictionary's `/VE` expression, when it has one, decides before
    /// its `/OCGs` and `/P` (ISO 32000-2 8.11.2.2).
    pub(crate) fn visibility(&self, doc: &Document, oc: &Object) -> Visibility {
        if oc.as_ref().is_some_and(|r| self.off.contains(&r)) {
            return Visibility::Hidden;
        }
        let d = doc.resolve(oc);
        let d = match &*d {
            Object::Null => return Visibility::Shown,
            Object::Dict(d) => d,
            _ => return Visibility::Unreadable,
        };
        match d.name(b"Type") {
            Some(b"OCG") => return Visibility::Shown,
            Some(b"OCMD") => {}
            _ => return Visibility::Unreadable,
        }
        if let Some(ve) = d.get(b"VE").filter(|v| !matches!(&*doc.resolve(v), Object::Null)) {
            let mut budget = MAX_VE_NODES;
            return match self.expression(doc, ve, 0, &mut budget) {
                Some(true) => Visibility::Shown,
                Some(false) => Visibility::Hidden,
                None => Visibility::Unreadable,
            };
        }
        let groups = self.members(doc, d);
        if groups.is_empty() {
            return Visibility::Shown;
        }
        let on = |g: &ObjRef| !self.off.contains(g);
        let shown = match d.name(b"P") {
            Some(b"AllOn") => groups.iter().all(on),
            Some(b"AnyOff") => !groups.iter().all(on),
            Some(b"AllOff") => !groups.iter().any(on),
            _ => groups.iter().any(on),
        };
        if shown { Visibility::Shown } else { Visibility::Hidden }
    }

    /// The groups a membership dictionary's `/OCGs` names (one group, or an array of them);
    /// null and dangling entries name nothing.
    fn members(&self, doc: &Document, d: &Dict) -> Vec<ObjRef> {
        let Some(o) = d.get(b"OCGs") else { return Vec::new() };
        let named = |r: &Object| r.as_ref().filter(|_| doc.resolve(r).as_dict().is_some());
        match &*doc.resolve(o) {
            Object::Array(a) => a.iter().take(MAX_GROUPS).filter_map(named).collect(),
            _ => named(o).into_iter().collect(),
        }
    }

    /// A visibility expression: a group (shown unless off) or an array of `/And` or `/Or` with
    /// one or more operands, or `/Not` with exactly one. `None` when it is malformed, nests
    /// deeper than [`MAX_VE_DEPTH`] or has more nodes than `budget` allows.
    fn expression(&self, doc: &Document, expr: &Object, depth: usize, budget: &mut usize) -> Option<bool> {
        if depth > MAX_VE_DEPTH || *budget == 0 {
            return None;
        }
        *budget -= 1;
        if depth > 0 && expr.as_ref().is_some_and(|r| self.off.contains(&r)) {
            return Some(false);
        }
        match &*doc.resolve(expr) {
            Object::Dict(g) if depth > 0 && g.name(b"Type") == Some(b"OCG") => Some(true),
            Object::Array(a) => {
                let [op, rest @ ..] = a.as_slice() else { return None };
                let name = doc.resolve(op).as_name().map(<[u8]>::to_vec)?;
                let mut values = rest.iter().map(|o| self.expression(doc, o, depth + 1, budget));
                match (name.as_slice(), rest.len()) {
                    (b"Not", 1) => values.next()?.map(|v| !v),
                    (b"And", 1..) => values.try_fold(true, |acc, v| Some(acc & v?)),
                    (b"Or", 1..) => values.try_fold(false, |acc, v| Some(acc | v?)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// Whether what an `/OC` entry marks is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Visibility {
    Shown,
    Hidden,
    /// The entry or its visibility expression is malformed or past a cap; it is taken as shown.
    Unreadable,
}
