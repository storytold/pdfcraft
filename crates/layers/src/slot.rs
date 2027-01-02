//! Editing values that may be direct or indirect. [`Slot`] edits either in place and writes an
//! indirect one back only when it changed, unless another owner shares it ([`Shared`]).

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::LayerError;
use crate::owners::{RefCounts, refs_in};

/// Most references followed from one entry to its value, as [`Document::resolve`] follows them.
const MAX_REF_HOPS: usize = 32;

/// The object an entry's value lives in, following a chain of references to the last one, as far
/// as [`Document::resolve`] follows it. `None` for a dangling reference; an error for a chain that
/// goes on past that, whose end an edit must not take for absent.
pub(crate) fn chase(doc: &Document, head: ObjRef) -> Result<Option<(ObjRef, Arc<Object>)>, LayerError> {
    let mut at = head;
    let mut object = doc.get(at);
    for _ in 0..MAX_REF_HOPS {
        let Object::Ref(next) = &*object else { break };
        at = *next;
        object = doc.get(at);
    }
    match &*object {
        Object::Ref(_) => Err(LayerError::Damaged("a chain of references is too long to follow".into())),
        Object::Null => Ok(None),
        _ => Ok(Some((at, object))),
    }
}

/// The objects that hold the values of more than one of the entries describing a configuration
/// (`/OCGs`, `/Order`, `/ON`, `/OFF`, `/Locked`, `/AS` and the usage applications in it), or that
/// anything else in the document names too, so a change to one of them must not show through the
/// others: an edit to such an array is written to the parent instead. Everything is shared in
/// [`Self::everything`].
pub(crate) struct Shared {
    all: bool,
    objects: HashSet<ObjRef>,
    /// Objects another part of the document (a page's membership dictionary, say) holds too.
    outside: HashSet<ObjRef>,
    /// Ownership outside the configuration could not be shown for any object.
    outside_all: bool,
    /// References that edits through this value copied into a parent entry: the array they came
    /// from still holds them, so each has one more holder than the counts say.
    copied: Rc<Cell<Vec<ObjRef>>>,
}

impl Shared {
    pub(crate) fn nothing() -> Self {
        Self { all: false, objects: HashSet::new(), outside: HashSet::new(), outside_all: false, copied: Rc::default() }
    }

    /// Nothing is written in place: for dictionaries that describe one layer, where an object
    /// that looks private may be another layer's too.
    pub(crate) fn everything() -> Self {
        Self { all: true, objects: HashSet::new(), outside: HashSet::new(), outside_all: false, copied: Rc::default() }
    }

    /// [`Self::of`] for the `/OCProperties` of `catalog`. When that is an object something else
    /// names too, it and everything it holds count as held elsewhere, so closing a slot opened
    /// with this writes a copy of it into the catalog and leaves the other holder's as it was.
    pub(crate) fn of_catalog(doc: &Document, catalog: &Dict, counts: &RefCounts) -> Self {
        let entry = catalog.get(b"OCProperties");
        let ocp = entry.map(|e| doc.resolve(e));
        let ocp = ocp.as_deref().and_then(Object::as_dict).cloned().unwrap_or_default();
        let held = matches!(entry, Some(Object::Ref(head)) if !counts.lone(doc, *head));
        let mut shared = Self::of(doc, &ocp, held, counts);
        if held
            && let Some(Object::Ref(head)) = entry
            && let Ok(Some((at, _))) = chase(doc, *head)
        {
            shared.outside.insert(at);
        }
        shared
    }

    /// The objects named more than once by `ocp` (the catalog's `/OCProperties`), its default
    /// configuration `/D` and its alternate configurations in `/Configs`, the configurations
    /// themselves included. `held` is whether `ocp` is held by another holder, which then holds
    /// all it names. When `/Order` is too large or too deep to read whole, or the
    /// entries to read run past one budget for all the configurations, everything counts as
    /// shared.
    fn of(doc: &Document, ocp: &Dict, held: bool, counts: &RefCounts) -> Self {
        let mut seen = HashSet::new();
        let mut shared = HashSet::new();
        let mut outside = HashSet::new();
        // `held` is whether a holder of the value the entry sits in is not alone in holding it: what
        // such a value names is reachable from the other holder too.
        let mut note = |entry: Option<&Object>, held: bool| {
            if let Some(Object::Ref(head)) = entry
                && let Ok(Some((at, _))) = chase(doc, *head)
            {
                if !seen.insert(at) {
                    shared.insert(at);
                }
                if held || !counts.lone(doc, *head) {
                    outside.insert(at);
                }
            }
        };
        let mut whole = true;
        let mut budget = MAX_ORDER_ENTRIES;
        note(ocp.get(b"OCGs"), held);
        note(ocp.get(b"D"), held);
        if let Some(config) = ocp.get(b"D").map(|d| doc.resolve(d))
            && let Some(config) = config.as_dict()
        {
            let held = held || matches!(ocp.get(b"D"), Some(Object::Ref(head)) if !counts.lone(doc, *head));
            whole &= note_config(doc, config, held, counts, &mut note, &mut budget);
        }
        // The alternate configurations name lists the default one may name too.
        let alternates = ocp.get(b"Configs").map(|c| doc.resolve(c));
        let alternates = alternates.as_deref().and_then(Object::as_array).map_or(&[][..], Vec::as_slice);
        whole &= alternates.len() <= MAX_CONFIGS;
        for alternate in alternates.iter().take(MAX_CONFIGS) {
            note(Some(alternate), held);
            let held = held || matches!(alternate, Object::Ref(head) if !counts.lone(doc, *head));
            if let Some(alternate) = doc.resolve(alternate).as_dict() {
                whole &= note_config(doc, alternate, held, counts, &mut note, &mut budget);
            }
        }
        Self { all: !whole, objects: shared, outside, outside_all: !counts.complete(), copied: Rc::default() }
    }

    /// The references copied into a parent entry by edits so far, which are then taken off.
    pub(crate) fn take_copied(&self) -> Vec<ObjRef> {
        self.copied.take()
    }

    /// Whether another entry of the configuration holds `object` too.
    pub(crate) fn holds(&self, object: ObjRef) -> bool {
        self.all || self.objects.contains(&object)
    }

    /// Whether something outside the configuration may hold `object` too, or that can't be ruled out.
    pub(crate) fn held_elsewhere(&self, object: ObjRef) -> bool {
        self.outside_all || self.outside.contains(&object)
    }
}

/// Notes the objects one configuration's entries, the arrays nested in its `/Order`, its radio
/// button groups and its usage applications' groups and categories name, spending `budget` on the
/// entries it reads. Whether all of it was read.
/// `held` is whether the configuration itself is held by another holder, which then holds all it names.
fn note_config(
    doc: &Document,
    config: &Dict,
    held: bool,
    counts: &RefCounts,
    note: &mut impl FnMut(Option<&Object>, bool),
    budget: &mut usize,
) -> bool {
    let lone = |entry: Option<&Object>| !held && !matches!(entry, Some(Object::Ref(head)) if !counts.lone(doc, *head));
    for key in [&b"Order"[..], b"ON", b"OFF", b"Locked", b"AS", b"RBGroups"] {
        note(config.get(key), held);
    }
    // An indirect array nested anywhere in `/Order` is a list too: `/ON` or `/OFF` may name it.
    let (nested, whole) = order_arrays(doc, config.get(b"Order"), budget);
    let held = held || !lone(config.get(b"Order")) || nested.iter().any(|n| !lone(Some(n)));
    for nested in nested {
        note(Some(&nested), held);
    }
    for key in [&b"RBGroups"[..], b"AS"] {
        let entries = config.get(key).map(|a| doc.resolve(a));
        let list_held = !lone(config.get(key));
        for entry in entries.as_deref().and_then(Object::as_array).into_iter().flatten() {
            let Some(rest) = budget.checked_sub(1) else { return false };
            *budget = rest;
            note(Some(entry), list_held);
            if key == b"AS"
                && let Some(application) = doc.resolve(entry).as_dict()
            {
                let held = list_held || !lone(Some(entry));
                note(application.get(b"OCGs"), held);
                note(application.get(b"Category"), held);
            }
        }
    }
    whole
}

/// Most entries read from `/Order`, and how deep its arrays nest.
const MAX_ORDER_ENTRIES: usize = 65_536;
const MAX_ORDER_DEPTH: usize = 32;
/// Most alternate configurations looked at.
const MAX_CONFIGS: usize = 1024;

/// The references to arrays that `order` (the `/Order` entry) holds at any depth of nesting, and
/// whether all of `/Order` was read (not stopped by the entry or depth limit).
fn order_arrays(doc: &Document, order: Option<&Object>, budget: &mut usize) -> (Vec<Object>, bool) {
    let mut whole = true;
    let mut found = Vec::new();
    let mut pending: Vec<(Arc<Object>, usize)> = order.map(|o| (doc.resolve(o), 0)).into_iter().collect();
    while let Some((array, depth)) = pending.pop() {
        for item in array.as_array().into_iter().flatten() {
            let Some(rest) = budget.checked_sub(1) else { return (found, false) };
            *budget = rest;
            let inner = doc.resolve(item);
            if inner.as_array().is_none() {
                continue;
            }
            if matches!(item, Object::Ref(_)) {
                found.push(item.clone());
            }
            if depth < MAX_ORDER_DEPTH {
                pending.push((inner, depth + 1));
            } else {
                whole = false;
            }
        }
    }
    (found, whole)
}

/// Where an indirect entry's value lives: `head` is the reference the entry holds, `at` the
/// object at the end of its chain, `before` what that object held.
struct Target {
    head: ObjRef,
    at: ObjRef,
    before: Arc<Object>,
    shared: bool,
    copied: Rc<Cell<Vec<ObjRef>>>,
}

impl Target {
    /// Whether `value` goes into the parent directly instead of into the object: it is not the
    /// kind of thing the object holds (the object is left alone), or the object is shared and
    /// the value differs from it.
    fn detaches(&self, value: &Object) -> bool {
        std::mem::discriminant(&*self.before) != std::mem::discriminant(value) || (self.shared && *self.before != *value)
    }
}

/// A value taken out of a dictionary entry for editing.
pub(crate) struct Slot {
    target: Option<Target>,
    pub(crate) value: Object,
}

impl Slot {
    /// A dangling reference counts as absent, so the edit puts a direct value in its place.
    /// An error when the entry is a chain of references too long to follow.
    pub(crate) fn open(doc: &Document, entry: Option<&Object>, shared: &Shared) -> Result<Self, LayerError> {
        Ok(match entry {
            Some(Object::Ref(head)) => match chase(doc, *head)? {
                Some((at, before)) => {
                    let target = Target {
                        head: *head,
                        at,
                        shared: shared.holds(at) || shared.held_elsewhere(at),
                        before: before.clone(),
                        copied: shared.copied.clone(),
                    };
                    Self { value: Object::clone(&before), target: Some(target) }
                }
                None => Self { target: None, value: Object::Null },
            },
            Some(o) => Self { target: None, value: o.clone() },
            None => Self { target: None, value: Object::Null },
        })
    }

    /// The value as a dictionary to edit; a null or other non-dictionary value is replaced by an
    /// empty one. A stream is refused: writing it back as a dictionary would drop its data.
    pub(crate) fn into_dict(self) -> Result<DictSlot, LayerError> {
        let dict = match self.value {
            Object::Dict(d) => d,
            Object::Stream(_) => return Err(LayerError::Damaged("a stream is where a dictionary would be edited".into())),
            _ => Dict::new(),
        };
        Ok(DictSlot { target: self.target, dict })
    }

    /// What the parent entry should hold afterwards: the reference it held (its object written
    /// back if the value changed), or the edited direct value.
    pub(crate) fn close(self, doc: &mut Document) -> Result<Object, LayerError> {
        let Some(target) = self.target else { return Ok(self.value) };
        if target.detaches(&self.value) {
            let mut copied = target.copied.take();
            copied.extend(refs_in(&self.value));
            target.copied.set(copied);
            return Ok(self.value);
        }
        if *target.before != self.value {
            doc.set_existing(target.at, self.value).map_err(|e| LayerError::Damaged(e.to_string()))?;
        }
        Ok(Object::Ref(target.head))
    }

    /// Whether the entry is a reference to an object of the kind it holds.
    pub(crate) fn is_indirect(&self) -> bool {
        self.target.as_ref().is_some_and(|t| !t.detaches(&self.value))
    }
}

/// A [`Slot`] known to hold a dictionary.
pub(crate) struct DictSlot {
    target: Option<Target>,
    pub(crate) dict: Dict,
}

impl DictSlot {
    pub(crate) fn open(doc: &Document, entry: Option<&Object>, shared: &Shared) -> Result<Self, LayerError> {
        Slot::open(doc, entry, shared)?.into_dict()
    }

    pub(crate) fn indirect(doc: &Document, r: ObjRef) -> Result<Self, LayerError> {
        Slot::open(doc, Some(&Object::Ref(r)), &Shared::nothing())?.into_dict()
    }

    pub(crate) fn close(self, doc: &mut Document) -> Result<Object, LayerError> {
        Slot { target: self.target, value: Object::Dict(self.dict) }.close(doc)
    }

    /// Whether this is a dictionary that ends up direct and empty, which its parent can drop.
    pub(crate) fn empty_direct(&self) -> bool {
        let value = Object::Dict(self.dict.clone());
        self.dict.is_empty() && self.target.as_ref().is_none_or(|t| t.detaches(&value))
    }
}
