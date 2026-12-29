//! Streams a unit may draw but does not walk, found from resources alone: forms and patterns,
//! soft-mask groups (ISO 32000-1 §11.6.5.2) and Type 3 glyphs (§9.6.5). A stream with no
//! `/Resources` uses the ones it inherits (§7.8.3), so what it reaches depends on them: it is
//! listed once per distinct inherited resources, a stream with its own once. A Type 3 font with no
//! `/Resources` has its glyphs listed under the page's resources (§9.6.5) and under its caller's,
//! which some readers use instead: listing more only refuses more.
//!
//! Work is capped per unit: each listing started and each resource entry and glyph met counts,
//! repeats included, and past [`MAX_REACHED`] the unit may draw any stream, which is a doubt on it.

use std::collections::BTreeSet;
use std::rc::Rc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::content::dict_at;
use super::units::Unit;

/// Listings started and entries met for one unit; past this the unit may draw any stream.
const MAX_REACHED: usize = 4096;
/// Inherited resources told apart by value; past this each is taken as new.
const MAX_CONTEXTS: usize = 64;

/// Resources a listed stream inherits and which of them those are.
type Context = (Rc<Dict>, usize);
/// A stream to list, the resources it inherits and which of them those are.
type Item = (ObjRef, Rc<Dict>, usize);

/// What one unit has listed so far.
pub(super) struct Reach {
    /// Streams with their own resources, listed.
    owned: BTreeSet<ObjRef>,
    /// Type 3 fonts with their own resources, their glyphs listed.
    fonts: BTreeSet<ObjRef>,
    /// Type 3 fonts without their own resources, their glyphs listed under these resources.
    bare: BTreeSet<(ObjRef, usize)>,
    /// Streams without their own resources, listed under these inherited resources.
    seen: BTreeSet<(ObjRef, usize)>,
    /// Resources whose entries are listed.
    expanded: BTreeSet<usize>,
    contexts: Vec<(Rc<Dict>, usize)>,
    /// The page's resources, which a Type 3 font without its own uses (§9.6.5).
    page: Context,
    next: usize,
    work: usize,
}

impl Reach {
    /// A unit whose page has resources `page`.
    pub(super) fn new(page: &Dict) -> Self {
        let page = (Rc::new(page.clone()), 0);
        Reach {
            owned: BTreeSet::new(),
            fonts: BTreeSet::new(),
            bare: BTreeSet::new(),
            seen: BTreeSet::new(),
            expanded: BTreeSet::new(),
            contexts: vec![page.clone()],
            page,
            next: 0,
            work: 0,
        }
    }

    /// List every stream `at` may draw, inheriting `outer`, as streams `unit` did not walk.
    pub(super) fn run(&mut self, doc: &Document, unit: &mut Unit, at: ObjRef, outer: &Dict) {
        // A stream with its own resources draws the same whatever it inherits.
        if unit.unbounded || self.owned.contains(&at) {
            return;
        }
        let ctx = self.context(outer);
        let mut todo = Vec::new();
        if self.edge(unit, &mut todo, Some(at), &ctx) {
            self.drain(doc, unit, todo);
        }
    }

    /// Whether Type 3 font `at` has its own resources and its glyphs are listed already.
    pub(super) fn listed_font(&self, at: ObjRef) -> bool {
        self.fonts.contains(&at)
    }

    /// List the glyphs of Type 3 font `font` (object `at`, if indirect), selected by a stream
    /// whose resources are `outer`.
    pub(super) fn font(&mut self, doc: &Document, unit: &mut Unit, at: Option<ObjRef>, font: &Dict, outer: &Dict) {
        if unit.unbounded || at.is_some_and(|at| self.listed_font(at)) || !self.charge(unit, at) {
            return;
        }
        let caller = self.context(outer);
        let mut todo = Vec::new();
        if self.glyphs(doc, unit, &mut todo, at, font, caller) {
            self.drain(doc, unit, todo);
        }
    }

    /// A font's own resources as a new context, noting the font as listed; `None` when it has none.
    fn font_context(&mut self, doc: &Document, at: Option<ObjRef>, font: &Dict) -> Option<Context> {
        let own = font.get(b"Resources")?;
        if let Some(at) = at {
            self.fonts.insert(at);
        }
        Some((Rc::new(dict_at(doc, Some(own))), self.fresh()))
    }

    /// Queue Type 3 font `font`'s glyphs under its own resources, or else under the page's and
    /// `caller`'s, each pair once per indirect font; `false` once past the cap.
    fn glyphs(&mut self, doc: &Document, unit: &mut Unit, todo: &mut Vec<Item>, at: Option<ObjRef>, font: &Dict, caller: Context) -> bool {
        let ctxs = match self.font_context(doc, at, font) {
            Some(own) => vec![own],
            None => {
                let mut ctxs: Vec<Context> = Vec::with_capacity(2);
                for c in [caller, self.page.clone()] {
                    if !ctxs.iter().any(|d| d.1 == c.1) && at.is_none_or(|at| self.bare.insert((at, c.1))) {
                        ctxs.push(c);
                    }
                }
                ctxs
            }
        };
        // Listed already under every resources it takes: a repeat costs only its one charge.
        if ctxs.is_empty() {
            return true;
        }
        let held = font.get(b"CharProcs").map(|o| doc.resolve(o));
        for g in values(held.as_deref()) {
            for c in &ctxs {
                if !self.edge(unit, todo, g.as_ref(), c) {
                    return false;
                }
            }
        }
        true
    }

    /// List the queued streams and every stream they may draw.
    fn drain(&mut self, doc: &Document, unit: &mut Unit, mut todo: Vec<Item>) {
        while let Some((at, inherited, ctx)) = todo.pop() {
            unit.unresolved.insert(at);
            let Object::Stream(s) = &*doc.get(at) else { continue };
            let ctx = match s.dict.get(b"Resources") {
                Some(o) if self.owned.insert(at) => (Rc::new(dict_at(doc, Some(o))), self.fresh()),
                Some(_) => continue,
                None if self.seen.insert((at, ctx)) => (inherited, ctx),
                None => continue,
            };
            if !self.expand(doc, unit, &mut todo, &ctx) {
                return;
            }
        }
    }

    /// Count one entry met and queue the stream it names, unless listed already; `false` once the
    /// unit's work is past the cap.
    fn edge(&mut self, unit: &mut Unit, todo: &mut Vec<Item>, at: Option<ObjRef>, ctx: &Context) -> bool {
        if !self.charge(unit, at) {
            return false;
        }
        if let Some(at) = at
            && !self.owned.contains(&at)
            && !self.seen.contains(&(at, ctx.1))
        {
            todo.push((at, Rc::clone(&ctx.0), ctx.1));
        }
        true
    }

    /// Count one step of work; past the cap the unit may draw any stream, so converting it would
    /// be unsafe.
    fn charge(&mut self, unit: &mut Unit, at: Option<ObjRef>) -> bool {
        self.work = self.work.saturating_add(1);
        if self.work <= MAX_REACHED {
            return true;
        }
        unit.unbounded = true;
        let why = "it may draw more streams through forms, patterns, soft masks or Type 3 glyphs than can be listed";
        unit.doubts.push((at, why.into()));
        false
    }

    /// The id of resources equal to `res`, or a new one.
    fn context(&mut self, res: &Dict) -> Context {
        if let Some((d, id)) = self.contexts.iter().find(|(d, _)| **d == *res) {
            return (Rc::clone(d), *id);
        }
        let new = (Rc::new(res.clone()), self.fresh());
        if self.contexts.len() < MAX_CONTEXTS {
            self.contexts.push((Rc::clone(&new.0), new.1));
        }
        new
    }

    fn fresh(&mut self) -> usize {
        self.next = self.next.saturating_add(1);
        self.next
    }

    /// Queue the streams resources `ctx` let a stream draw, each inheriting them, once per
    /// resources; `false` once past the cap.
    fn expand(&mut self, doc: &Document, unit: &mut Unit, todo: &mut Vec<Item>, ctx: &Context) -> bool {
        if !self.expanded.insert(ctx.1) {
            return true;
        }
        for kind in [b"XObject".as_slice(), b"Pattern"] {
            let held = ctx.0.get(kind).map(|o| doc.resolve(o));
            for v in values(held.as_deref()) {
                if !self.edge(unit, todo, v.as_ref(), ctx) {
                    return false;
                }
            }
        }
        let held = ctx.0.get(b"Font").map(|o| doc.resolve(o));
        for f in values(held.as_deref()) {
            if !self.charge(unit, f.as_ref()) || !self.font_glyphs(doc, unit, todo, f, ctx) {
                return false;
            }
        }
        let held = ctx.0.get(b"ExtGState").map(|o| doc.resolve(o));
        for gs in values(held.as_deref()) {
            if !self.charge(unit, gs.as_ref()) {
                return false;
            }
            let gs = dict_at(doc, Some(gs));
            if let Some(g) = smask_group(doc, &gs)
                && !self.edge(unit, todo, Some(g), ctx)
            {
                return false;
            }
            if let Some(f) = gs_font(doc, &gs)
                && !self.font_glyphs(doc, unit, todo, &f, ctx)
            {
                return false;
            }
        }
        true
    }

    /// Queue `font`'s glyphs when it is a Type 3 font not listed already; `false` once past the cap.
    fn font_glyphs(&mut self, doc: &Document, unit: &mut Unit, todo: &mut Vec<Item>, font: &Object, ctx: &Context) -> bool {
        let at = font.as_ref();
        if at.is_some_and(|at| self.listed_font(at)) {
            return true;
        }
        let held = doc.resolve(font);
        let Some(d) = held.as_dict().filter(|d| is_type3(d)) else { return true };
        self.glyphs(doc, unit, todo, at, d, ctx.clone())
    }
}

/// The values of a dictionary, or none.
fn values(o: Option<&Object>) -> impl Iterator<Item = &Object> {
    o.and_then(Object::as_dict).into_iter().flat_map(|d| d.iter().map(|(_, v)| v))
}

/// The transparency group of an ExtGState's soft mask.
pub(super) fn smask_group(doc: &Document, gs: &Dict) -> Option<ObjRef> {
    let mask = doc.resolve(gs.get(b"SMask")?);
    mask.as_dict()?.get(b"G").and_then(Object::as_ref)
}

/// The font an ExtGState's `/Font [font size]` selects (§8.4.5, Table 57).
pub(super) fn gs_font(doc: &Document, gs: &Dict) -> Option<Object> {
    gs.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_array().and_then(|a| a.first().cloned()))
}

/// Whether a font dictionary is a Type 3 font's.
pub(super) fn is_type3(font: &Dict) -> bool {
    font.name(b"Subtype") == Some(b"Type3")
}
