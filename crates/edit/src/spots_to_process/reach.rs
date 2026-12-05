//! Streams a unit may draw but does not walk, found from resources alone: forms and patterns,
//! soft-mask groups (ISO 32000-1 §11.6.5.2) and Type 3 glyphs (§9.6.5). A stream with no
//! `/Resources` uses the ones it inherits (§7.8.3), so what it reaches depends on them: it is
//! listed once per distinct inherited resources, a stream with its own once.
//!
//! Work is capped per unit: each listing started and each stream queued counts, and past
//! [`MAX_REACHED`] the unit may draw any stream, which is a doubt on it.

use std::collections::BTreeSet;
use std::rc::Rc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::content::dict_at;
use super::units::Unit;

/// Listings started and streams queued for one unit; past this the unit may draw any stream.
const MAX_REACHED: usize = 4096;
/// Inherited resources told apart by value; past this each is taken as new.
const MAX_CONTEXTS: usize = 64;

/// Resources a listed stream inherits and which of them those are.
type Context = (Rc<Dict>, usize);
/// A stream to list, the resources it inherits and which of them those are.
type Item = (ObjRef, Rc<Dict>, usize);

/// What one unit has listed so far.
#[derive(Default)]
pub(super) struct Reach {
    /// Streams with their own resources, listed.
    owned: BTreeSet<ObjRef>,
    /// Type 3 fonts with their own resources, their glyphs listed.
    fonts: BTreeSet<ObjRef>,
    /// Streams without their own resources, listed under these inherited resources.
    seen: BTreeSet<(ObjRef, usize)>,
    contexts: Vec<(Rc<Dict>, usize)>,
    next: usize,
    work: usize,
}

impl Reach {
    /// List every stream `at` may draw, inheriting `outer`, as streams `unit` did not walk.
    pub(super) fn run(&mut self, doc: &Document, unit: &mut Unit, at: ObjRef, outer: &Dict) {
        // A stream with its own resources draws the same whatever it inherits.
        if unit.unbounded || self.owned.contains(&at) || !self.charge(unit, Some(at)) {
            return;
        }
        let ctx = self.context(outer);
        self.list(doc, unit, [at], ctx);
    }

    /// Whether Type 3 font `at` has its own resources and its glyphs are listed already.
    pub(super) fn listed_font(&self, at: ObjRef) -> bool {
        self.fonts.contains(&at)
    }

    /// List the glyphs of Type 3 font `font` (object `at`, if indirect) with its own resources,
    /// or else `outer` (§9.6.5).
    pub(super) fn font(&mut self, doc: &Document, unit: &mut Unit, at: Option<ObjRef>, font: &Dict, outer: &Dict) {
        if unit.unbounded || at.is_some_and(|at| self.listed_font(at)) || !self.charge(unit, at) {
            return;
        }
        let ctx = match self.font_context(doc, at, font) {
            Some(ctx) => ctx,
            None => self.context(outer),
        };
        self.list(doc, unit, glyphs(doc, font), ctx);
    }

    /// A font's own resources as a new context, noting the font as listed; `None` when it has none.
    fn font_context(&mut self, doc: &Document, at: Option<ObjRef>, font: &Dict) -> Option<Context> {
        let own = font.get(b"Resources")?;
        if let Some(at) = at {
            self.fonts.insert(at);
        }
        Some((Rc::new(dict_at(doc, Some(own))), self.fresh()))
    }

    fn list(&mut self, doc: &Document, unit: &mut Unit, roots: impl IntoIterator<Item = ObjRef>, ctx: Context) {
        let mut todo = Vec::new();
        for at in roots {
            if !self.push(unit, &mut todo, (at, Rc::clone(&ctx.0), ctx.1)) {
                return;
            }
        }
        while let Some((at, inherited, ctx)) = todo.pop() {
            unit.unresolved.insert(at);
            let Object::Stream(s) = &*doc.get(at) else { continue };
            let (res, ctx) = match s.dict.get(b"Resources") {
                Some(o) if self.owned.insert(at) => (Rc::new(dict_at(doc, Some(o))), self.fresh()),
                Some(_) => continue,
                None if self.seen.insert((at, ctx)) => (inherited, ctx),
                None => continue,
            };
            for item in self.drawn_from(doc, &res, ctx) {
                if !self.push(unit, &mut todo, item) {
                    return;
                }
            }
        }
    }

    /// Queue a stream not listed yet; `false` once the unit's work is past the cap.
    fn push(&mut self, unit: &mut Unit, todo: &mut Vec<Item>, item: Item) -> bool {
        if self.owned.contains(&item.0) || self.seen.contains(&(item.0, item.2)) {
            return true;
        }
        if !self.charge(unit, Some(item.0)) {
            return false;
        }
        todo.push(item);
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

    /// The streams `res` lets a stream draw, each with the resources it inherits.
    fn drawn_from(&mut self, doc: &Document, res: &Rc<Dict>, ctx: usize) -> Vec<Item> {
        let mut out = Vec::new();
        for kind in [b"XObject".as_slice(), b"Pattern"] {
            out.extend(dict_at(doc, res.get(kind)).iter().filter_map(|(_, v)| v.as_ref()).map(|r| (r, Rc::clone(res), ctx)));
        }
        let mut fonts: Vec<Object> = dict_at(doc, res.get(b"Font")).iter().map(|(_, v)| v.clone()).collect();
        for (_, gs) in dict_at(doc, res.get(b"ExtGState")).iter() {
            let gs = dict_at(doc, Some(gs));
            out.extend(smask_group(doc, &gs).map(|g| (g, Rc::clone(res), ctx)));
            fonts.extend(gs_font(doc, &gs));
        }
        for font in fonts {
            let at = font.as_ref();
            if at.is_some_and(|at| self.listed_font(at)) {
                continue;
            }
            let Some(d) = type3(doc, &font) else { continue };
            let (fres, fctx) = self.font_context(doc, at, &d).unwrap_or_else(|| (Rc::clone(res), ctx));
            out.extend(glyphs(doc, &d).into_iter().map(|g| (g, Rc::clone(&fres), fctx)));
        }
        out
    }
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

/// `font`'s dictionary when it is a Type 3 font.
fn type3(doc: &Document, font: &Object) -> Option<Dict> {
    Some(dict_at(doc, Some(font))).filter(is_type3)
}

/// A Type 3 font's glyph streams, `/CharProcs`.
fn glyphs(doc: &Document, font: &Dict) -> Vec<ObjRef> {
    dict_at(doc, font.get(b"CharProcs")).iter().filter_map(|(_, v)| v.as_ref()).collect()
}
