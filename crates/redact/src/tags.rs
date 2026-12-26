//! Redaction and the structure tree: tags must not keep what was removed from the page.
//!
//! Marked content (MCIDs) that applying redactions changed is found by comparing each MCID's
//! operators before and after. Elements owning such content lose their alternate text, actual
//! text, title and expansion (which may spell out the removed words), as do their ancestors;
//! references to marked content that is now empty are dropped from the element.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::RedactError;

/// The marked content of one content stream. Every operator inside some MCID is serialized once
/// into `ops`, and each MCID holds the ranges of `ops` its sequences span (marked-content
/// operators are not written, so a sequence is one range however deeply it nests), with whether
/// anything is drawn inside it. Copying the operators into every enclosing MCID instead would
/// hold `depth` copies of nested content.
#[derive(Default)]
struct Marked {
    ops: Vec<u8>,
    ids: HashMap<i64, (Vec<Range<usize>>, bool)>,
}

impl Marked {
    /// The bytes of `ranges`, which are ranges of `ops`.
    fn bytes<'a>(&'a self, ranges: &'a [Range<usize>]) -> impl Iterator<Item = &'a u8> + 'a {
        ranges.iter().flat_map(|r| self.ops.get(r.clone()).unwrap_or_default())
    }
}

/// Most bytes [`touched`] compares for one stream. Nested sequences share their operators, so the
/// comparisons can add up to the content's size times its nesting depth; past this, the MCIDs
/// left are taken as changed (their descriptions go) rather than compared.
const MAX_COMPARED: usize = 1 << 28;

/// `f` of `o`, or of the object it refers to, without copying a direct one.
fn with_held<R>(doc: &Document, o: &Object, f: impl FnOnce(&Object) -> R) -> R {
    match o {
        Object::Ref(_) => f(&doc.resolve(o)),
        o => f(o),
    }
}

fn by_mcid(doc: &Document, resources: &Dict, data: &[u8]) -> Marked {
    let mut out = Marked::default();
    // Open sequences: the MCID with where its content starts in `ops` and the drawing operators
    // written before it, or `None` for a sequence without one.
    let mut stack: Vec<Option<(i64, usize, usize)>> = Vec::new();
    let (mut open_ids, mut drawn) = (0usize, 0usize);
    let close = |out: &mut Marked, open: Option<(i64, usize, usize)>, drawn: usize| {
        if let Some((id, start, drawn_before)) = open {
            let end = out.ops.len();
            let e = out.ids.entry(id).or_default();
            e.0.push(start..end);
            e.1 |= drawn > drawn_before;
        }
    };
    // The named property lists, read once, and each name's MCID, read once: a stream can name one
    // at every `BDC` of thousands, and reading an object again can parse it again, all of it (the
    // document keeps an object larger than its cache only until it reads another). A direct one
    // is read where it is.
    let held = resources.get(b"Properties").filter(|p| matches!(p, Object::Ref(_))).map(|p| doc.resolve(p));
    let named = held.as_deref().or_else(|| resources.get(b"Properties")).and_then(Object::as_dict);
    let mut mcids: HashMap<Vec<u8>, Option<i64>> = HashMap::new();
    for op in pdfcraft_content::parse(data).ops {
        match op.op.as_slice() {
            b"BDC" => {
                // The property list is the last operand, as the renderer reads it.
                let id = match op.back(0) {
                    Some(Object::Name(n)) => *mcids.entry(n.to_vec()).or_insert_with(|| {
                        let prop = named?.get(n)?;
                        // A named property list may give its MCID by reference.
                        with_held(doc, prop, |prop| prop.as_dict()?.get(b"MCID").and_then(|id| with_held(doc, id, Object::as_int)))
                    }),
                    Some(p) => doc.resolve(p).as_dict().and_then(|d| d.int(b"MCID")),
                    _ => None,
                };
                if let Some(id) = id {
                    out.ids.entry(id).or_default();
                    open_ids += 1;
                }
                stack.push(id.map(|id| (id, out.ops.len(), drawn)));
                continue;
            }
            b"BMC" => {
                stack.push(None);
                continue;
            }
            b"EMC" => {
                if let Some(open) = stack.pop() {
                    open_ids = open_ids.saturating_sub(usize::from(open.is_some()));
                    close(&mut out, open, drawn);
                }
                continue;
            }
            _ => {}
        }
        if open_ids == 0 {
            continue;
        }
        let draws = match op.op.as_slice() {
            b"Tj" | b"'" | b"\"" => op.operands.last().and_then(Object::as_string).is_some_and(|s| !s.bytes.is_empty()),
            b"TJ" => op.back(0).and_then(Object::as_array).is_some_and(|a| a.iter().any(|x| x.as_string().is_some_and(|s| !s.bytes.is_empty()))),
            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"sh" | b"Do" | b"BI" => true,
            _ => false,
        };
        pdfcraft_content::write_op(&op, &mut out.ops);
        drawn += usize::from(draws);
    }
    // Sequences the stream leaves open run to its end.
    while let Some(open) = stack.pop() {
        close(&mut out, open, drawn);
    }
    out
}

/// The MCIDs whose content changed between `before` and `after`, and those left empty.
pub(crate) fn touched(doc: &Document, resources: &Dict, before: &[u8], after: &[u8]) -> (HashSet<i64>, HashSet<i64>) {
    let (b, a) = (by_mcid(doc, resources, before), by_mcid(doc, resources, after));
    let mut changed = HashSet::new();
    let mut empty = HashSet::new();
    let mut budget = MAX_COMPARED;
    let len = |ranges: &[Range<usize>]| ranges.iter().map(Range::len).fold(0usize, usize::saturating_add);
    for (id, (old, _)) in &b.ids {
        match a.ids.get(id) {
            Some((new, draws)) => {
                let n = len(old);
                let same = n == len(new) && n <= budget && {
                    budget -= n;
                    b.bytes(old).eq(a.bytes(new))
                };
                if !same {
                    changed.insert(*id);
                }
                if !draws {
                    empty.insert(*id);
                }
            }
            None => {
                changed.insert(*id);
                empty.insert(*id);
            }
        }
    }
    (changed, empty)
}

/// Whether `a` and `b` read the same object: they are equal, or they give one number under two
/// generations the document accepts for it. In a repaired file whose cross-reference row and object
/// header give different generations, cos reads the object under either (#1143), so the structure
/// tree may name a page or form under the one the redaction didn't use. A generation the document
/// doesn't accept reads as null and names nothing.
fn same_object(doc: &Document, a: ObjRef, b: ObjRef) -> bool {
    a == b
        || (a.num == b.num && {
            let accepted = doc.accepted_generations(a.num);
            accepted.contains(&a.generation) && accepted.contains(&b.generation)
        })
}

/// The most references followed after the first to reach a stream, as `Document::resolve` does.
const MAX_CHAIN: usize = 32;

/// The stream `r` names, through any object that is only a reference, and whether it says it is a
/// form XObject. `None` when `r` names no stream the document can read.
fn stream_of(doc: &Document, mut r: ObjRef) -> Option<(ObjRef, bool)> {
    for _ in 0..=MAX_CHAIN {
        match &*doc.get(r) {
            Object::Ref(next) => r = *next,
            Object::Stream(s) => return Some((r, crate::subtype(doc, &s.dict).as_deref() == Some(b"Form"))),
            _ => return None,
        }
    }
    None
}

/// Tells what an `/MCR /Stm` stands for: the page's own content, or a form's (#10934).
#[derive(Default)]
pub(crate) struct OwnContent {
    /// The page's content streams, before it was rewritten, that say they are forms.
    forms: HashSet<u32>,
    /// [`stream_of`] for each `/Stm` met: many references can name one stream, and reading a large
    /// one again can parse it again.
    known: RefCell<HashMap<ObjRef, Option<(ObjRef, bool)>>>,
}

impl OwnContent {
    /// For a page whose `/Contents` listed `list`.
    pub(crate) fn of(doc: &Document, list: &[Object]) -> Self {
        let forms = list.iter().filter_map(Object::as_ref).filter_map(|r| stream_of(doc, r)).filter(|s| s.1).map(|s| s.0.num).collect();
        Self { forms, known: RefCell::default() }
    }

    /// Whether an `/MCR` on the page whose `/Stm` is `stm` marks the page's own content. It does
    /// unless `stm` is a form other than the page's content: only a form has marked content of its
    /// own. Any other stream was the page's before an edit or redaction replaced it, or is a
    /// mistake, and an element that describes removed text must not keep it for that.
    fn named_by(&self, doc: &Document, stm: ObjRef) -> bool {
        self.stream(doc, stm).is_none_or(|(s, form)| !form || self.forms.contains(&s.num))
    }

    /// Whether `r` names the stream `target`, directly or through objects that are only references.
    fn names(&self, doc: &Document, r: ObjRef, target: ObjRef) -> bool {
        same_object(doc, r, target) || self.stream(doc, r).is_some_and(|(s, _)| same_object(doc, s, target))
    }

    fn stream(&self, doc: &Document, r: ObjRef) -> Option<(ObjRef, bool)> {
        *self.known.borrow_mut().entry(r).or_insert_with(|| stream_of(doc, r))
    }
}

/// The MCID of the kid `o` (of an element on `page`) if it is marked content of the page `target`:
/// of the form `stream` gives as original, or, when `stream` is `None`, of the page's own content.
/// An `/MCR` for the page's own content needs no `/Stm`, but may have one ([`OwnContent`]).
fn mcid_of(doc: &Document, o: &Object, page: Option<ObjRef>, target: ObjRef, own: &OwnContent, stream: Option<(ObjRef, ObjRef)>) -> Option<i64> {
    let on_target = |pg: Option<ObjRef>| pg.is_some_and(|p| same_object(doc, p, target));
    match &*doc.resolve(o) {
        Object::Int(n) if on_target(page) && stream.is_none() => Some(*n),
        Object::Dict(m) if m.name(b"Type") == Some(b"MCR") => {
            let pg = m.get(b"Pg").and_then(Object::as_ref).or(page);
            let in_stream = match (m.get(b"Stm").and_then(Object::as_ref), stream) {
                (None, None) => true,
                (Some(stm), Some((original, _))) => on_target(pg) && own.names(doc, stm, original),
                (Some(stm), None) => on_target(pg) && own.named_by(doc, stm),
                (None, Some(_)) => false,
            };
            (on_target(pg) && in_stream).then(|| m.get(b"MCID").and_then(|id| doc.resolve(id).as_int())).flatten()
        }
        _ => None,
    }
}

/// Clean the elements owning `changed` marked content on `page`; returns how many changed.
/// `own` is the page's content before it was rewritten; for a form's (`stream`) the default will do.
pub(crate) fn clean(
    doc: &mut Document,
    page: ObjRef,
    own: &OwnContent,
    stream: Option<(ObjRef, ObjRef)>,
    changed: &HashSet<i64>,
    empty: &HashSet<i64>,
) -> Result<usize, RedactError> {
    clean_within(doc, page, own, stream, changed, empty, MAX_STRUCT_REFS)
}

/// [`clean`], visiting at most `limit` structure-tree references. Fail-closed (#3302): when the
/// cleanup can't be shown complete, it is [`RedactError::Tags`] and the redaction isn't made. That
/// is a tree too large to walk in full (it could hide an element that repeats the redacted text),
/// an element whose inherited page can't be found (its ancestry too deep, or looping), and an
/// element written in place that would need changing (only the object holding it could be).
pub(crate) fn clean_within(
    doc: &mut Document,
    page: ObjRef,
    own: &OwnContent,
    stream: Option<(ObjRef, ObjRef)>,
    changed: &HashSet<i64>,
    empty: &HashSet<i64>,
    limit: usize,
) -> Result<usize, RedactError> {
    if changed.is_empty() && stream.is_none() {
        return Ok(0);
    }
    let Some(root) = doc
        .root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"StructTreeRoot").map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()))
    else {
        return Ok(0);
    };
    // Indirect elements with the page they inherit. Elements are reached from the root's /K, and
    // also from the parent tree and the ID tree: one listed only there still owns marked content
    // (#3302). The stack pops /K first, so an element reached through /K gets the page it inherits
    // from its ancestors before a tree reaches it without one.
    let mut todo: Vec<(Object, Option<ObjRef>, Above)> =
        [&b"IDTree"[..], b"ParentTree", b"K"].iter().filter_map(|key| root.get(key).cloned()).map(|k| (k, None, Above::default())).collect();
    let mut seen = HashSet::new();
    let mut pages = HashMap::new();
    let mut parents = Parents::new();
    let mut hits: Vec<(ObjRef, Dict, Option<ObjRef>, bool)> = Vec::new();
    // Whether marked content `x` (a kid on page `pg`) is one this cleanup must change. Content that
    // was empty before too is not in `changed`: nothing was removed from it.
    let touches = |doc: &Document, x: &Object, pg: Option<ObjRef>| {
        mcid_of(doc, x, pg, page, own, stream).is_some_and(|m| stream.is_some() || changed.contains(&m))
    };
    let mut steps = 0usize;
    while let Some((k, pg, above)) = todo.pop() {
        if over_budget(&mut steps, todo.len(), limit) {
            return Err(RedactError::Tags);
        }
        match k {
            Object::Array(a) => todo.extend(a.into_iter().map(|x| (x, pg, above))),
            // A number or name tree node written in place.
            Object::Dict(d) if !d.contains(b"S") => todo.extend(tree_node_entries(&d).into_iter().map(|x| (x, pg, above))),
            // An element written in place: its kids are followed, but if it owns marked content
            // this cleanup changes, only rewriting what holds it could change it.
            Object::Dict(d) => {
                let pg = match d.get(b"Pg").and_then(Object::as_ref).or(pg) {
                    Some(p) => Some(p),
                    None => inherited_page(doc, &d, &mut pages)?,
                };
                let kids = kids_of(doc, &d);
                if kids.iter().any(|x| touches(doc, x, pg)) {
                    return Err(RedactError::Tags);
                }
                let above = above.through(&d);
                todo.extend(kids.into_iter().map(|x| (x, pg, above)));
            }
            Object::Ref(r) => {
                parents.record(r, above);
                if !seen.insert(r) {
                    continue;
                }
                if seen.len() > limit {
                    return Err(RedactError::Tags);
                }
                let object = doc.get(r);
                if let Object::Array(a) = &*object {
                    todo.extend(a.iter().cloned().map(|x| (x, pg, above)));
                    continue;
                }
                let Some(d) = object.as_dict().cloned() else { continue };
                if !d.contains(b"S") {
                    // A parent tree or ID tree node: its values may be elements.
                    todo.extend(tree_node_entries(&d).into_iter().map(|x| (x, pg, above)));
                    continue;
                }
                let pg = match d.get(b"Pg").and_then(Object::as_ref).or(pg) {
                    Some(p) => Some(p),
                    None => inherited_page(doc, &d, &mut pages)?,
                };
                let kids = kids_of(doc, &d);
                let sensitive = kids.iter().any(|x| mcid_of(doc, x, pg, page, own, stream).is_some_and(|m| changed.contains(&m)));
                let remap = stream.is_some() && kids.iter().any(|x| mcid_of(doc, x, pg, page, own, stream).is_some());
                if sensitive || remap {
                    hits.push((r, d.clone(), pg, sensitive));
                }
                todo.extend(kids.into_iter().map(|x| (x, pg, Above::element(r))));
            }
            _ => {}
        }
    }
    let sensitive: Vec<ObjRef> = hits.iter().filter(|h| h.3).map(|h| h.0).collect();
    let mut n = 0;
    for (r, d, pg, sensitive) in hits {
        let kids = d.get(b"K").map(|k| doc.resolve(k));
        let array = kids.as_ref().is_some_and(|k| matches!(&**k, Object::Array(_)));
        let list = match kids.as_deref() {
            Some(Object::Array(a)) => a.clone(),
            Some(_) => d.get(b"K").cloned().into_iter().collect(),
            None => Vec::new(),
        };
        let mut keep = Vec::new();
        for mut kid in list {
            let mcid = mcid_of(doc, &kid, pg, page, own, stream);
            if mcid.is_some_and(|m| empty.contains(&m)) {
                continue;
            }
            if let Some((original, replacement)) = stream.filter(|_| mcid.is_some()) {
                // Whether the MCR's `/StmOwn` names the original form.
                let owned = |doc: &Document, m: &Dict| m.get(b"StmOwn").and_then(Object::as_ref).is_some_and(|o| own.names(doc, o, original));
                if let Some(reference) = kid.as_ref() {
                    let own = doc.get(reference).as_dict().is_some_and(|m| owned(doc, m));
                    doc.update_dict(reference, |m| {
                        m.set(b"Stm".to_vec(), Object::Ref(replacement));
                        if own {
                            m.set(b"StmOwn".to_vec(), Object::Ref(replacement));
                        }
                    })?;
                } else if let Object::Dict(m) = &mut kid {
                    let own = owned(doc, m);
                    m.set(b"Stm".to_vec(), Object::Ref(replacement));
                    if own {
                        m.set(b"StmOwn".to_vec(), Object::Ref(replacement));
                    }
                }
            }
            keep.push(kid);
        }
        doc.update_dict(r, |e| {
            if sensitive {
                for key in DESCRIPTIONS {
                    e.remove(key);
                }
            }
            if array {
                e.set(b"K".to_vec(), Object::Array(keep));
            } else if let Some(k) = keep.into_iter().next() {
                e.set(b"K".to_vec(), k);
            } else {
                e.remove(b"K");
            }
        })?;
        n += usize::from(sensitive && doc.get(r).as_dict() != Some(&d));
    }
    // An element above may describe the changed content too (`/ActualText` on a span's parent
    // covers the span, §14.9.4).
    n += clear_ancestors(doc, &sensitive, &parents, limit)?;
    Ok(n)
}

/// Where the walk reached an object from: the nearest element above it that is an object of its
/// own, and whether an element written in place between them carries a description (which only
/// rewriting the object holding it could remove).
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Above {
    element: Option<ObjRef>,
    described_in_place: bool,
}

impl Above {
    fn element(r: ObjRef) -> Self {
        Self { element: Some(r), described_in_place: false }
    }

    /// Below an element written in place.
    fn through(self, d: &Dict) -> Self {
        Self { described_in_place: self.described_in_place || DESCRIPTIONS.iter().any(|k| d.contains(k)), ..self }
    }
}

/// The keys of an element that describe its content, and so may repeat what was removed: one
/// policy for the element that owned it, the elements above it and elements written in place.
/// The title (`/T`) is included, as producers often fill it with the element's text.
const DESCRIPTIONS: [&[u8]; 4] = [b"Alt", b"ActualText", b"T", b"E"];

/// Charges one step of a structure-tree walk visiting at most `limit` references. Kids are queued
/// for every element that lists them, and an indirect `/K` array shared by many elements is
/// listed again for each, so the steps and the queue are bounded too, not only the distinct
/// references: past either the cleanup can't be shown complete, and is refused.
fn over_budget(steps: &mut usize, pending: usize, limit: usize) -> bool {
    *steps += 1;
    *steps > limit.saturating_mul(STEPS_PER_REFERENCE) || pending > limit.saturating_mul(STEPS_PER_REFERENCE)
}

/// Work items a walk may spend per reference it may visit: elements, their marked-content kids and
/// the tree nodes between them, with room to spare for real trees.
const STEPS_PER_REFERENCE: usize = 8;

/// Each element's parents as the walk found them: through `/K`, which `/P` may not agree with.
/// A parent listing the element many times (a shared `/K` array of repeats) is held once.
struct Parents(HashMap<ObjRef, HashSet<Above>>);

impl Parents {
    fn new() -> Self {
        Self(HashMap::new())
    }

    fn record(&mut self, r: ObjRef, above: Above) {
        if above.element.is_some() || above.described_in_place {
            self.0.entry(r).or_default().insert(above);
        }
    }
}

/// Remove the descriptions of every element above `elements`, through both `/P` and the walk's
/// `parents`; returns how many elements changed. [`RedactError::Tags`] when an element written in
/// place above them carries one, or when there are more than `limit` ancestors.
fn clear_ancestors(doc: &mut Document, elements: &[ObjRef], parents: &Parents, limit: usize) -> Result<usize, RedactError> {
    let mut todo: Vec<ObjRef> = elements.to_vec();
    let mut seen: HashSet<ObjRef> = elements.iter().copied().collect();
    let mut cleared = 0;
    while let Some(r) = todo.pop() {
        let mut up: Vec<ObjRef> = doc.get(r).as_dict().and_then(|d| d.get(b"P")).and_then(Object::as_ref).into_iter().collect();
        for above in parents.0.get(&r).into_iter().flatten() {
            if above.described_in_place {
                return Err(RedactError::Tags);
            }
            up.extend(above.element);
        }
        for a in up {
            if !seen.insert(a) {
                continue;
            }
            if seen.len() > limit {
                return Err(RedactError::Tags);
            }
            // The structure tree root (no /S) ends the climb.
            let Some(d) = doc.get(a).as_dict().filter(|d| d.contains(b"S")).cloned() else { continue };
            if DESCRIPTIONS.iter().any(|k| d.contains(k)) {
                doc.update_dict(a, |e| {
                    for key in DESCRIPTIONS {
                        e.remove(key);
                    }
                })?;
                cleared += 1;
            }
            todo.push(a);
        }
    }
    Ok(cleared)
}

/// The page an element inherits (§14.7.4.4): the nearest `/Pg` among its ancestors, following
/// `/P`. `Ok(None)` when none has one; [`RedactError::Tags`] when the lookup gives up (more than
/// [`MAX_PARENTS`] ancestors, or a loop), which isn't the same as having no page. `pages` keeps
/// each ancestor's answer, so siblings don't climb the same chain again.
fn inherited_page(doc: &Document, d: &Dict, pages: &mut HashMap<ObjRef, Option<ObjRef>>) -> Result<Option<ObjRef>, RedactError> {
    let mut chain: Vec<ObjRef> = Vec::new();
    let mut parent = d.get(b"P").and_then(Object::as_ref);
    let found = loop {
        let Some(r) = parent else { break None };
        if let Some(known) = pages.get(&r) {
            break *known;
        }
        if chain.len() >= MAX_PARENTS || chain.contains(&r) {
            return Err(RedactError::Tags);
        }
        chain.push(r);
        let object = doc.get(r);
        let Some(p) = object.as_dict() else { break None };
        if let Some(pg) = p.get(b"Pg").and_then(Object::as_ref) {
            break Some(pg);
        }
        parent = p.get(b"P").and_then(Object::as_ref);
    };
    for r in chain {
        pages.insert(r, found);
    }
    Ok(found)
}

/// An element's kids: its `/K` array, or the one kid it has.
fn kids_of(doc: &Document, d: &Dict) -> Vec<Object> {
    match d.get(b"K").map(|k| doc.resolve(k)) {
        Some(o) => match &*o {
            Object::Array(a) => a.clone(),
            _ => d.get(b"K").cloned().into_iter().collect(),
        },
        None => Vec::new(),
    }
}

/// The most ancestors [`inherited_page`] looks through; deeper trees, and cycles, go unanswered.
const MAX_PARENTS: usize = 256;

/// Whether `o` is an object reference (`/Type /OBJR`, direct or indirect) to one of `gone`.
fn refers_to(doc: &Document, o: &Object, gone: &HashSet<ObjRef>) -> bool {
    doc.resolve(o)
        .as_dict()
        .is_some_and(|d| d.name(b"Type") == Some(b"OBJR") && d.get(b"Obj").and_then(Object::as_ref).is_some_and(|r| gone.contains(&r)))
}

/// What a number or name tree node leads on to: its `/Nums` or `/Names` array (keys and values
/// alike; the walk ignores numbers and strings) and its `/Kids`.
fn tree_node_entries(d: &Dict) -> Vec<Object> {
    [&b"Nums"[..], b"Names", b"Kids"].iter().filter_map(|key| d.get(key).cloned()).collect()
}

/// Drop the structure tree's object references (OBJR) to `gone`, annotations removed from their
/// pages (#2447). A tagged PDF's tree points at each link and comment it tags; left there, the
/// reference keeps the annotation, its URL or text included, in a full rewrite after the page
/// no longer lists it. Returns how many references were dropped.
///
/// Only elements that are objects of their own are edited: changing a structure element written in
/// place (a direct dictionary in a `/K` array or a tree) means rewriting the object that holds it,
/// so when one of those refers to a removed annotation it is [`RedactError::Tags`] (fail-closed).
/// Producers rarely write elements that way.
pub(crate) fn drop_object_refs(doc: &mut Document, gone: &HashSet<ObjRef>) -> Result<usize, RedactError> {
    drop_object_refs_within(doc, gone, MAX_STRUCT_REFS)
}

/// The most structure-tree references [`drop_object_refs`] visits.
const MAX_STRUCT_REFS: usize = 2_000_000;

/// [`drop_object_refs`], visiting at most `limit` references. Fail-closed: a tree too large to
/// walk in full could keep a reference the walk never reached, and an element written in place
/// can only be changed by rewriting what holds it, so either is [`RedactError::Tags`] rather than
/// a cleanup that leaves the annotation reachable (removing only the tree would not: an outline
/// item's `/SE` or a link's `/SD` still reaches its elements).
pub(crate) fn drop_object_refs_within(doc: &mut Document, gone: &HashSet<ObjRef>, limit: usize) -> Result<usize, RedactError> {
    if gone.is_empty() {
        return Ok(0);
    }
    let Some(root) = doc
        .root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"StructTreeRoot").map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()))
    else {
        return Ok(0);
    };
    // Elements are reached from the root's /K, and also from the parent tree and the ID tree:
    // one listed only there (left behind by an editor, say) still points at its annotation.
    let mut todo: Vec<(Object, Above)> =
        [&b"K"[..], b"ParentTree", b"IDTree"].iter().filter_map(|key| root.get(key).cloned()).map(|k| (k, Above::default())).collect();
    let mut seen = HashSet::new();
    let mut parents = Parents::new();
    let mut hits: Vec<ObjRef> = Vec::new();
    let mut steps = 0usize;
    while let Some((k, above)) = todo.pop() {
        if over_budget(&mut steps, todo.len(), limit) {
            return Err(RedactError::Tags);
        }
        match k {
            Object::Array(a) => todo.extend(a.into_iter().map(|x| (x, above))),
            // A structure element written in place: its kids are followed; one that tags a
            // removed annotation can't be changed here (see above).
            Object::Dict(d) if d.contains(b"S") => {
                let kids = kids_of(doc, &d);
                if kids.iter().any(|x| refers_to(doc, x, gone)) {
                    return Err(RedactError::Tags);
                }
                let above = above.through(&d);
                todo.extend(kids.into_iter().map(|x| (x, above)));
            }
            // A number or name tree node written in place (§7.9.6, §7.9.7): its values and kids.
            Object::Dict(d) => todo.extend(tree_node_entries(&d).into_iter().map(|x| (x, above))),
            Object::Ref(r) => {
                parents.record(r, above);
                if !seen.insert(r) {
                    continue;
                }
                if seen.len() > limit {
                    return Err(RedactError::Tags);
                }
                let object = doc.get(r);
                if let Object::Array(a) = &*object {
                    todo.extend(a.iter().cloned().map(|x| (x, above)));
                    continue;
                }
                let Some(d) = object.as_dict() else { continue };
                if !d.contains(b"S") {
                    // A parent tree or ID tree node: its values may be elements.
                    todo.extend(tree_node_entries(d).into_iter().map(|x| (x, above)));
                    continue;
                }
                let kids = kids_of(doc, d);
                if kids.iter().any(|x| refers_to(doc, x, gone)) {
                    hits.push(r);
                }
                todo.extend(kids.into_iter().map(|x| (x, Above::element(r))));
            }
            _ => {}
        }
    }
    let mut n = 0;
    for &r in &hits {
        let Some(d) = doc.get(r).as_dict().cloned() else { continue };
        let kids = d.get(b"K").map(|k| doc.resolve(k));
        let array = kids.as_ref().is_some_and(|k| matches!(&**k, Object::Array(_)));
        let list: Vec<Object> = match kids.as_deref() {
            Some(Object::Array(a)) => a.clone(),
            Some(_) => d.get(b"K").cloned().into_iter().collect(),
            None => Vec::new(),
        };
        let before = list.len();
        let keep: Vec<Object> = list.into_iter().filter(|x| !refers_to(doc, x, gone)).collect();
        n += before - keep.len();
        doc.update_dict(r, |e| {
            if array {
                e.set(b"K".to_vec(), Object::Array(keep.clone()));
            } else if let Some(k) = keep.first().cloned() {
                e.set(b"K".to_vec(), k);
            } else {
                e.remove(b"K");
            }
            // An element that lost an annotation keeps no text describing it, even with other
            // kids left: a link's alternate text often repeats the URL, an annotation's its
            // comment. Elements above it may describe it too.
            for key in DESCRIPTIONS {
                e.remove(key);
            }
        })?;
    }
    clear_ancestors(doc, &hits, &parents, limit)?;
    Ok(n)
}

/// Bytes held for comparing marked content, for tests that bound it.
#[cfg(test)]
pub(crate) fn retained_for_comparison(doc: &Document, resources: &Dict, data: &[u8]) -> usize {
    let marked = by_mcid(doc, resources, data);
    marked.ops.len() + marked.ids.values().map(|(ranges, _)| ranges.len() * std::mem::size_of::<Range<usize>>()).sum::<usize>()
}
