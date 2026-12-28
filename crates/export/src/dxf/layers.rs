// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Optional content: the groups the file's default configuration switches off, and whether a
//! group or membership dictionary (`/OC`) hides what it marks, by its visibility expression
//! (`/VE`) or its groups (`/OCGs`) and policy (`/P`). Without `/OCProperties` the file's
//! optional content is ignored and everything shows (ISO 32000-2 8.11.4.2). The `/AS` auto
//! states a viewer applies for the View event are not applied: a group they switch off is drawn.
//!
//! One [`Layers`] serves a whole export. Answers for a reference are cached. Direct values are
//! borrowed, not copied, and all the work on entries, group arrays and expression nodes of an
//! export, direct or not, shares one budget, so a hostile file cannot make each use of an `/OC`
//! cost the whole of it again. Past the budget, an entry not judged yet is unreadable.

use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

/// Most entries read from one array of the configuration or of a membership dictionary.
const MAX_GROUPS: usize = 100_000;
/// Deepest nesting of a visibility expression.
const MAX_VE_DEPTH: usize = 32;
/// Most nodes (arrays and their operands) one visibility expression may visit.
const MAX_VE_NODES: usize = 4096;
/// Entries and expression nodes all the evaluations of one export may visit.
const MAX_WORK: usize = 1_000_000;

/// Whether what an `/OC` entry marks is drawn, and whether the entry could be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Verdict {
    pub(crate) hidden: bool,
    /// The entry, or its visibility expression, was malformed or past a cap or the budget. A
    /// malformed expression is replaced by its `/OCGs` and `/P`; any other entry counts as shown.
    pub(crate) unreadable: bool,
}

impl Verdict {
    const SHOWN: Self = Self { hidden: false, unreadable: false };
    const HIDDEN: Self = Self { hidden: true, unreadable: false };
    const UNREADABLE: Self = Self { hidden: false, unreadable: true };
}

#[derive(Debug)]
pub(crate) struct Layers {
    /// The catalog has `/OCProperties`.
    present: bool,
    /// The groups off in the default configuration.
    off: HashSet<ObjRef>,
    /// The groups `/OCProperties` `/OCGs` lists: the only groups an expression may name.
    known: HashSet<ObjRef>,
    /// An array of the configuration was longer than [`MAX_GROUPS`].
    cut: bool,
    cache: HashMap<ObjRef, Verdict>,
    work: usize,
}

/// An object seen through at most one reference: a direct value is borrowed, never copied.
pub(super) enum Seen<'a> {
    Direct(&'a Object),
    Shared(Arc<Object>),
}

impl Deref for Seen<'_> {
    type Target = Object;
    fn deref(&self) -> &Object {
        match self {
            Self::Direct(o) => o,
            Self::Shared(o) => o,
        }
    }
}

/// `o` itself when it is a direct value, what it names when it is a reference.
pub(super) fn see<'a>(doc: &Document, o: &'a Object) -> Seen<'a> {
    match o {
        Object::Ref(_) => Seen::Shared(doc.resolve(o)),
        _ => Seen::Direct(o),
    }
}

/// The name under `key`, read through a reference.
pub(super) fn name(doc: &Document, d: &Dict, key: &[u8]) -> Option<Vec<u8>> {
    d.get(key).and_then(|o| see(doc, o).as_name().map(<[u8]>::to_vec))
}

impl Layers {
    /// The default configuration: `/BaseState` (OFF switches off every listed group), then
    /// `/ON`, then `/OFF`, so a group in both is off. Nothing is off when there is no
    /// `/OCProperties` or `/D`.
    pub(crate) fn read(doc: &Document) -> Self {
        let mut layers = Self { present: false, off: HashSet::new(), known: HashSet::new(), cut: false, cache: HashMap::new(), work: MAX_WORK };
        let root = doc.trailer().get(b"Root").map(|r| doc.resolve(r));
        let props = root.as_ref().and_then(|r| r.as_dict()).and_then(|d| d.get(b"OCProperties")).map(|p| doc.resolve(p));
        let Some(props) = props.as_ref().and_then(|p| p.as_dict()) else { return layers };
        layers.present = true;
        let config = props.get(b"D").map(|d| doc.resolve(d));
        let Some(config) = config.as_ref().and_then(|c| c.as_dict()) else { return layers };
        let mut cut = false;
        let mut refs = |d: &Dict, key: &[u8]| -> Vec<ObjRef> {
            let a = d.get(key).map(|o| doc.resolve(o));
            let Some(a) = a.as_ref().and_then(|a| a.as_array()) else { return Vec::new() };
            cut |= a.len() > MAX_GROUPS;
            a.iter().take(MAX_GROUPS).filter_map(Object::as_ref).collect()
        };
        let all = refs(props, b"OCGs");
        let on: HashSet<ObjRef> = refs(config, b"ON").into_iter().collect();
        let off = refs(config, b"OFF");
        let base_off = name(doc, config, b"BaseState").is_some_and(|b| b == b"OFF");
        if base_off {
            layers.off = all.iter().filter(|g| !on.contains(g)).copied().collect();
        }
        layers.off.extend(off);
        layers.known = all.into_iter().collect();
        layers.cut = cut;
        layers
    }

    /// Whether a configuration array was longer than the cap and read only in part.
    pub(crate) fn cut(&self) -> bool {
        self.cut
    }

    /// Whether what `oc` marks is shown. `oc` is a group (by reference) or a membership
    /// dictionary; a membership dictionary's `/VE` expression, when it has one that can be
    /// read, decides before its `/OCGs` and `/P` (ISO 32000-2 8.11.2.2).
    pub(crate) fn visibility(&mut self, doc: &Document, oc: &Object) -> Verdict {
        if !self.present {
            return Verdict::SHOWN;
        }
        let key = oc.as_ref();
        if let Some(r) = key {
            if self.off.contains(&r) {
                return Verdict::HIDDEN;
            }
            if let Some(v) = self.cache.get(&r) {
                return *v;
            }
        }
        if self.work == 0 {
            return Verdict::UNREADABLE;
        }
        let verdict = self.evaluate(doc, oc);
        if let Some(r) = key {
            self.cache.insert(r, verdict);
        }
        verdict
    }

    fn evaluate(&mut self, doc: &Document, oc: &Object) -> Verdict {
        if !self.spend(1) {
            return Verdict::UNREADABLE;
        }
        let d = see(doc, oc);
        let d = match &*d {
            Object::Null => return Verdict::SHOWN,
            Object::Dict(d) => d,
            _ => return Verdict::UNREADABLE,
        };
        match name(doc, d, b"Type").as_deref() {
            Some(b"OCG") => return Verdict::SHOWN,
            Some(b"OCMD") => {}
            _ => return Verdict::UNREADABLE,
        }
        let mut unreadable = false;
        if let Some(ve) = d.get(b"VE").filter(|v| !matches!(&*see(doc, v), Object::Null)) {
            let mut nodes = MAX_VE_NODES;
            match self.expression(doc, ve, 0, &mut nodes) {
                Some(visible) => return Verdict { hidden: !visible, unreadable: false },
                None => unreadable = true,
            }
        }
        let Some(groups) = self.members(doc, d) else { return Verdict::UNREADABLE };
        let hidden = if groups.is_empty() {
            false
        } else {
            let on = |g: &ObjRef| !self.off.contains(g);
            let shown = match name(doc, d, b"P").as_deref() {
                Some(b"AllOn") => groups.iter().all(on),
                Some(b"AnyOff") => !groups.iter().all(on),
                Some(b"AllOff") => !groups.iter().any(on),
                _ => groups.iter().any(on),
            };
            !shown
        };
        Verdict { hidden, unreadable }
    }

    /// Takes `n` from the budget; `false`, with the budget emptied, when there is not enough.
    fn spend(&mut self, n: usize) -> bool {
        match self.work.checked_sub(n) {
            Some(left) => {
                self.work = left;
                true
            }
            None => {
                self.work = 0;
                false
            }
        }
    }

    /// One more node of an expression, within its own cap and the budget.
    fn node(&mut self, nodes: &mut usize) -> bool {
        *nodes = match nodes.checked_sub(1) {
            Some(left) => left,
            None => return false,
        };
        self.spend(1)
    }

    /// The groups a membership dictionary's `/OCGs` names (one group, or an array of them);
    /// null and dangling entries name nothing. `None` when the array is past [`MAX_GROUPS`] or
    /// the budget.
    fn members(&mut self, doc: &Document, d: &Dict) -> Option<Vec<ObjRef>> {
        let Some(o) = d.get(b"OCGs") else { return Some(Vec::new()) };
        let named = |r: &Object| r.as_ref().filter(|_| doc.resolve(r).as_dict().is_some());
        match &*see(doc, o) {
            Object::Array(a) => {
                if !self.spend(a.len()) || a.len() > MAX_GROUPS {
                    return None;
                }
                Some(a.iter().filter_map(named).collect())
            }
            _ => Some(named(o).into_iter().collect()),
        }
    }

    /// A visibility expression: an array of `/And` or `/Or` with one or more operands, or
    /// `/Not` with exactly one, each operand a nested array written in place or a reference to a
    /// group that `/OCProperties` lists and that exists; an operand that is a reference to a
    /// nested array is malformed, as it is to the page renderer. `None` when it is malformed,
    /// nests deeper than [`MAX_VE_DEPTH`], has more than [`MAX_VE_NODES`] nodes or is past the budget.
    fn expression(&mut self, doc: &Document, expr: &Object, depth: usize, nodes: &mut usize) -> Option<bool> {
        if depth > MAX_VE_DEPTH || !self.node(nodes) {
            return None;
        }
        let resolved = see(doc, expr);
        let [op, rest @ ..] = resolved.as_array()?.as_slice() else { return None };
        let op = see(doc, op).as_name().map(<[u8]>::to_vec)?;
        let (mut all, mut any) = (true, false);
        for operand in rest {
            if !self.node(nodes) {
                return None;
            }
            let value = match operand {
                Object::Array(_) => self.expression(doc, operand, depth + 1, nodes)?,
                Object::Ref(r) if self.known.contains(r) && doc.resolve(operand).as_dict().is_some() => !self.off.contains(r),
                _ => return None,
            };
            all &= value;
            any |= value;
        }
        match (op.as_slice(), rest.len()) {
            (b"And", 1..) => Some(all),
            (b"Or", 1..) => Some(any),
            (b"Not", 1) => Some(!all),
            _ => None,
        }
    }
}
