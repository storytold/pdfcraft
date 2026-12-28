// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! What an `/OC` value hides as [`super::flatten_layers`] reads it: a layer by its state, and a
//! membership dictionary (`/Type /OCMD`) by its `/P` policy over its `/OCGs` (ISO 32000-2
//! §8.11.2.2). Null and deleted entries are ignored, and a membership with no layer left has no
//! effect. A visibility expression (`/VE`), an unknown policy, more than [`MAX_MEMBERS`] entries,
//! an entry that is neither null nor a listed layer, or a deleted entry that Remove Hidden
//! Information's page pass (which counts it as on) would read differently, is refused. One written
//! directly in a page's content or its `/Properties`, whose block that pass removes as hidden,
//! is evaluated there, as Remove Hidden Information evaluates it, and is not refused.
//!
//! A layer's state is the default configuration's lists, then its View usage rules, then,
//! printed, its Print usage rules over those, as a viewer prints (ISO 32000-2 §8.11.4.5). Usage
//! changes a state only through a rule (`/AS`) that names the layer (§8.11.4.4).

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::FlattenAs;
use crate::RedactError;
use crate::sanitize::{ListedStates, Usage, listed_states, usage_states};

/// The most entries a membership's `/OCGs` may hold.
pub(super) const MAX_MEMBERS: usize = 4096;

/// The layers' states as flattening reads them.
pub(super) struct States {
    /// The layers hidden.
    pub hidden: HashSet<ObjRef>,
    /// The layers `/OCGs` lists.
    pub listed: HashSet<ObjRef>,
    /// The memberships held as objects of their own that hide what they mark.
    pub hidden_memberships: HashSet<ObjRef>,
}

/// A membership's visibility policy (`/P`).
enum Policy {
    AllOn,
    AnyOn,
    AnyOff,
    AllOff,
}

impl Policy {
    /// `/P`, `AnyOn` when absent; `None` for anything else.
    fn read(doc: &Document, d: &Dict) -> Option<Self> {
        let Some(p) = d.get(b"P") else { return Some(Policy::AnyOn) };
        match doc.resolve(p).as_name()? {
            b"AllOn" => Some(Policy::AllOn),
            b"AnyOn" => Some(Policy::AnyOn),
            b"AnyOff" => Some(Policy::AnyOff),
            b"AllOff" => Some(Policy::AllOff),
            _ => None,
        }
    }

    /// Whether content shows when `on` of `n` member layers are on; with none it always shows.
    fn shows(&self, on: usize, n: usize) -> bool {
        n == 0
            || match self {
                Policy::AllOn => on == n,
                Policy::AnyOn => on > 0,
                Policy::AnyOff => on < n,
                Policy::AllOff => on == 0,
            }
    }
}

/// A membership's entries: layers on, layers, and deleted entries.
#[derive(Default)]
struct Members {
    on: usize,
    layers: usize,
    deleted: usize,
}

impl States {
    /// The states as the document opens, or prints from there (`how`), of the layers `oc`, its
    /// `/OCProperties`, lists.
    pub(super) fn at_open(doc: &Document, oc: &Dict, how: FlattenAs) -> Self {
        let listed =
            oc.get(b"OCGs").and_then(|g| doc.resolve(g).as_array().map(|a| a.iter().filter_map(Object::as_ref).collect())).unwrap_or_default();
        States { hidden: hidden_at_open(doc, how), listed, hidden_memberships: HashSet::new() }
    }

    /// Whether the `/OC` value `o` hides what it marks.
    pub(super) fn hides(&self, doc: &Document, o: &Object) -> Result<bool, RedactError> {
        if !is_type(doc, o, b"OCMD") {
            return Ok(o.as_ref().is_some_and(|r| self.hidden.contains(&r)));
        }
        // The page pass reads a membership one reference deep.
        match &*doc.resolve(o) {
            Object::Dict(d) => self.membership_hides(doc, d),
            _ => Err(RedactError::LayerMembership),
        }
    }

    /// Evaluates every membership held as an object of its own before anything changes, so one
    /// that can't be evaluated is refused even where the page pass would remove its content, and
    /// records those that hide.
    pub(super) fn read_memberships(&mut self, doc: &Document) -> Result<(), RedactError> {
        for n in doc.object_numbers() {
            let r = ObjRef::new(n, doc.generation(n));
            let o = doc.get(r);
            if let Object::Dict(d) = &*o
                && is_type(doc, &o, b"OCMD")
                && self.membership_hides(doc, d)?
            {
                self.hidden_memberships.insert(r);
            }
        }
        Ok(())
    }

    fn membership_hides(&self, doc: &Document, d: &Dict) -> Result<bool, RedactError> {
        if d.contains(b"VE") {
            return Err(RedactError::LayerMembership);
        }
        let policy = Policy::read(doc, d).ok_or(RedactError::LayerMembership)?;
        let m = self.members(doc, d).ok_or(RedactError::LayerMembership)?;
        let shows = policy.shows(m.on, m.layers);
        let on_there = m.on.saturating_add(m.deleted);
        if shows != policy.shows(on_there, m.layers.saturating_add(m.deleted)) {
            return Err(RedactError::LayerMembership);
        }
        Ok(!shows)
    }

    /// `/OCGs` counted, or `None` for an entry this can't read.
    fn members(&self, doc: &Document, d: &Dict) -> Option<Members> {
        let Some(g) = d.get(b"OCGs") else { return Some(Members::default()) };
        let held = doc.resolve(g);
        let entries = match &*held {
            Object::Null if g.as_ref().is_none() => return Some(Members::default()),
            Object::Null | Object::Dict(_) if g.as_ref().is_some() => std::slice::from_ref(g),
            Object::Array(a) if a.len() <= MAX_MEMBERS => a.as_slice(),
            _ => return None,
        };
        let mut m = Members::default();
        for e in entries {
            match e {
                Object::Null => {}
                Object::Ref(r) if self.listed.contains(r) => {
                    m.layers = m.layers.saturating_add(1);
                    m.on = m.on.saturating_add(usize::from(!self.hidden.contains(r)));
                }
                Object::Ref(r) if matches!(*doc.get(*r), Object::Null) => m.deleted = m.deleted.saturating_add(1),
                _ => return None,
            }
        }
        Some(m)
    }
}

/// The layers hidden as the document opens: those the lists leave off, then each one a View
/// usage rule names takes its ViewState, then, printed, each one a Print usage rule names its
/// PrintState.
fn hidden_at_open(doc: &Document, how: FlattenAs) -> HashSet<ObjRef> {
    let Some(ListedStates { all, hidden, d }) = listed_states(doc) else { return HashSet::new() };
    let mut hidden: HashSet<ObjRef> = hidden.into_iter().collect();
    let mut rules = usage_states(doc, &d, &all, Usage::View, |_| true);
    if how == FlattenAs::Printed {
        rules.extend(usage_states(doc, &d, &all, Usage::Print, |_| true));
    }
    for (g, on) in rules {
        if on {
            hidden.remove(&g);
        } else {
            hidden.insert(g);
        }
    }
    hidden
}

/// The names of the layers in `kept` that the Print usage rules turn off (a rule for the Print
/// event names them in a category, Print, View or Export, whose state in their `/Usage` is OFF),
/// sorted.
pub(super) fn not_printing(doc: &Document, kept: impl Iterator<Item = ObjRef>) -> Vec<String> {
    let Some(ListedStates { all, d, .. }) = listed_states(doc) else { return Vec::new() };
    let off: HashSet<ObjRef> = usage_states(doc, &d, &all, Usage::Print, |_| true).into_iter().filter(|(_, on)| !on).map(|(g, _)| g).collect();
    let mut out: Vec<String> = kept
        .filter(|g| off.contains(g))
        .map(|g| {
            let name = doc.get(g).as_dict().and_then(|l| l.get(b"Name").cloned());
            match name.as_ref().map(|n| doc.resolve(n)).as_deref() {
                Some(Object::String(s)) => crate::metadata::text_string(s),
                _ => String::new(),
            }
        })
        .collect();
    out.sort();
    out
}

/// Is `o`, followed through references, a dictionary whose `/Type` is `name`?
pub(super) fn is_type(doc: &Document, o: &Object, name: &[u8]) -> bool {
    let o = crate::resolve_chain(doc, o);
    match &*o {
        Object::Dict(d) => has_name(doc, d, b"Type", name),
        Object::Stream(s) => has_name(doc, &s.dict, b"Type", name),
        _ => false,
    }
}

/// Is `d`'s `key`, followed through references, the name `name`?
pub(super) fn has_name(doc: &Document, d: &Dict, key: &[u8], name: &[u8]) -> bool {
    d.get(key).is_some_and(|t| crate::resolve_chain(doc, t).as_name() == Some(name))
}
