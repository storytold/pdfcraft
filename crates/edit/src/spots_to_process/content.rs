//! The content side: `cs`/`CS` and `sc`/`scn`/`SC`/`SCN` under a converted space become `k`/`K`,
//! through page content, forms, tiling patterns and annotation appearances, and paints whose
//! overprint does not survive are reported (ISO 32000-1 §8.6.7).
//!
//! A form is drawn with its caller's graphics state (§8.10.1), so a form drawn under different
//! colour states is not converted (see `units`). A page's content streams are parsed as the one
//! stream they are (§7.8.2). Only the operators that change are replaced: the rest of each stream
//! keeps its bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use pdfcraft_content::{Op, Parsed, Pieces, parse, serialize_ops};
use pdfcraft_cos::{Dict, ObjRef, Object, Stream};

use super::reach::{Reach, gs_font, is_type3, smask_group};
use super::units::{Unit, settle};
use super::{Painted, Spaces, SpotsConverted, Work, real, shading_key};
use crate::page_list;

/// Forms, patterns and appearances nest at most this deep.
const MAX_DEPTH: usize = 32;
/// Streams walked for one page and its appearances, counting a form once per time it is drawn.
const MAX_VISITS: usize = 4096;
/// `q` nesting tracked.
const MAX_SAVES: usize = 512;

/// The graphics state this rewrite tracks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct GState {
    /// The converted fill space, by index into `Spaces::conversions`.
    fill: Option<usize>,
    stroke: Option<usize>,
    /// `/OP`.
    op_stroke: bool,
    /// `/op`, or `/OP` when `/op` is absent (§8.6.7).
    op_fill: bool,
    /// The text rendering mode, `Tr` (§9.3.6).
    text_mode: u8,
    /// The `Tf` font is a Type 3 font, whose glyphs may set colours in the caller's space.
    type3: bool,
    /// The fill's shading pattern, when its shading is in a converted space.
    fill_shade: Option<Shade>,
    stroke_shade: Option<Shade>,
}

/// A shading pattern whose shading is in a converted space: the shading's index in
/// `Marks::shades`, and the overprint its own ExtGState sets (§8.7.4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shade {
    index: usize,
    over: Overprint,
}

/// The `/OP` and `/op` an ExtGState sets, `/op` taking `/OP` when absent (§8.6.7); `None` leaves
/// the current one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Overprint {
    stroke: Option<bool>,
    fill: Option<bool>,
}

impl Overprint {
    fn read(doc: &pdfcraft_cos::Document, d: &Dict) -> Self {
        let flag = |k: &[u8]| match d.get(k).map(|o| doc.resolve(o)).as_deref() {
            Some(Object::Bool(b)) => Some(*b),
            _ => None,
        };
        let stroke = flag(b"OP");
        Overprint { stroke, fill: flag(b"op").or(stroke) }
    }
}

struct Rewriter<'a, 'd> {
    spaces: &'a mut Spaces<'d>,
    report: &'a mut SpotsConverted,
    active: Vec<ObjRef>,
    /// Streams walked in the current unit, counting a form once per time it is drawn.
    visits: usize,
    unit: Unit,
    /// Streams listed for the current unit without being walked.
    reach: Reach,
    /// The distinct rewrites kept so far for each stream, which units share instead of copying.
    kept: BTreeMap<ObjRef, Vec<Arc<Vec<u8>>>>,
    marks: Marks,
    /// Each distinct shading in a converted space, by its key, as its index in `Marks::shades`.
    shade_ids: BTreeMap<Vec<u8>, usize>,
    /// What each indirect pattern paints, and the shading index of each indirect shading, met,
    /// so a repeat is not read again.
    pattern_shades: BTreeMap<ObjRef, Option<Shade>>,
    shading_refs: BTreeMap<ObjRef, Option<usize>>,
}

/// An image, or a shading by its index in [`Marks::shades`], painted with overprint on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    Image(ObjRef),
    Shade(usize),
}

/// Images and shadings painted in a converted space with overprint on, and the stream painting
/// each; reported once the object is converted.
#[derive(Default)]
pub(super) struct Marks {
    /// The key of each shading a mark names.
    shades: Vec<Vec<u8>>,
    painted: BTreeSet<(Mark, ObjRef)>,
}

impl Marks {
    /// The streams that painted something now in `done`, in mark order.
    pub(super) fn converted(self, done: &BTreeSet<Painted>) -> Vec<ObjRef> {
        let shade_done: Vec<bool> = self.shades.into_iter().map(|k| done.contains(&Painted::Shading(k))).collect();
        let hit = |m: &Mark| match *m {
            Mark::Image(x) => done.contains(&Painted::Image(x)),
            Mark::Shade(i) => shade_done.get(i).copied().unwrap_or(false),
        };
        self.painted.iter().filter(|(m, _)| hit(m)).map(|&(_, at)| at).collect()
    }
}

/// Distinct rewrites kept for one stream: past two the units drawing it disagree whichever is
/// kept, so the bytes of later ones need not be.
const MAX_KEPT: usize = 2;

/// Rewrite every page's content and its annotations' appearances; the images and shadings that
/// streams paint with overprint on, for reporting once they are converted.
pub(super) fn rewrite_pages(spaces: &mut Spaces<'_>, work: &mut Work<'_>, report: &mut SpotsConverted) -> Marks {
    let doc = spaces.doc;
    let mut r = Rewriter {
        spaces,
        report,
        active: Vec::new(),
        visits: 0,
        unit: Unit::default(),
        reach: Reach::new(&Dict::new()),
        kept: BTreeMap::new(),
        marks: Marks::default(),
        shade_ids: BTreeMap::new(),
        pattern_shades: BTreeMap::new(),
        shading_refs: BTreeMap::new(),
    };
    let mut units = Vec::new();
    for page in page_list(doc) {
        r.unit = Unit { page: Some(page.obj), ..Unit::default() };
        r.visits = 0;
        let resources = dict_at(doc, page.dict.get(b"Resources"));
        r.reach = Reach::new(&resources);
        r.page(&page.dict, &resources);
        for ap in appearances(doc, &page.dict) {
            r.form(ap, &Dict::new(), GState::default(), 0);
        }
        units.push(std::mem::take(&mut r.unit));
    }
    for (at, (bytes, paints)) in settle(units, &mut r.spaces.used, r.report) {
        r.report.paints += paints;
        let Object::Stream(s) = work.current(at) else { continue };
        let mut dict = s.dict;
        for k in [&b"Length"[..], b"Filter", b"DecodeParms", b"DL"] {
            dict.remove(k);
        }
        work.objects.insert(at, Object::Stream(Stream::flate(dict, &bytes)));
    }
    r.marks
}

pub(super) fn dict_at(doc: &pdfcraft_cos::Document, o: Option<&Object>) -> Dict {
    o.map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default()
}

/// Every appearance stream of a page's annotations: `/N`, `/R` and `/D`, and their states.
fn appearances(doc: &pdfcraft_cos::Document, page: &Dict) -> Vec<ObjRef> {
    let annots = page.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let mut out = Vec::new();
    for a in annots {
        let annot = doc.resolve(&a);
        let ap = dict_at(doc, annot.as_dict().and_then(|d| d.get(b"AP")));
        for (_, v) in ap.iter() {
            match &*doc.resolve(v) {
                Object::Stream(_) => out.extend(v.as_ref()),
                Object::Dict(states) => out.extend(states.iter().filter_map(|(_, s)| s.as_ref())),
                _ => {}
            }
        }
    }
    out
}

/// The entry `name` of resource category `kind`.
fn resource(doc: &pdfcraft_cos::Document, resources: &Dict, kind: &[u8], name: &[u8]) -> Option<Object> {
    match resources.get(kind)? {
        Object::Dict(d) => d.get(name).cloned(),
        o => doc.resolve(o).as_dict().and_then(|d| d.get(name).cloned()),
    }
}

/// A stream's content, decoded; `None` when it is not a stream or can't be read.
fn decoded(doc: &pdfcraft_cos::Document, at: ObjRef) -> Option<(Dict, Vec<u8>)> {
    match &*doc.get(at) {
        Object::Stream(s) => s.decoded().ok().map(|d| (s.dict.clone(), d)),
        _ => None,
    }
}

impl Rewriter<'_, '_> {
    /// A page's content streams, parsed as one: an operator's operands may end one stream and
    /// its keyword start the next.
    fn page(&mut self, page: &Dict, resources: &Dict) {
        let doc = self.spaces.doc;
        let refs: Vec<Object> = match page.get(b"Contents").map(|c| doc.resolve(c)) {
            None => Vec::new(),
            Some(c) => match &*c {
                Object::Array(a) => a.clone(),
                _ => page.get(b"Contents").cloned().into_iter().collect(),
            },
        };
        let (mut ats, mut datas) = (Vec::new(), Vec::new());
        for o in &refs {
            let Some((at, (_, data))) = o.as_ref().and_then(|at| decoded(doc, at).map(|d| (at, d))) else {
                // The rest is still walked, so the page is refused if it would change.
                self.doubt(o.as_ref(), "a page's content cannot be read".into());
                continue;
            };
            ats.push(at);
            datas.push(data);
        }
        let Some(&first) = ats.first() else { return };
        let pieces = Pieces::join(&datas);
        let parsed = pieces.parse();
        let owner = |op: &Op| ats.get(pieces.piece_of(op.span.start)).copied().unwrap_or(first);
        let edits = self.walk(&owner, &parsed, resources, &mut vec![GState::default()], 0);
        let mut counts = vec![0usize; ats.len()];
        for (range, _) in &edits {
            if let Some(c) = counts.get_mut(pieces.piece_of(range.start)) {
                *c += 1;
            }
        }
        if edits.is_empty() {
            for at in ats {
                self.record(at, None);
            }
            return;
        }
        let new = pieces.splice(edits);
        for (((at, old), new), count) in ats.iter().zip(&datas).zip(new).zip(counts) {
            self.record(*at, (new != *old).then_some((new, count)));
        }
    }

    /// Something that makes converting the current unit unsafe.
    fn doubt(&mut self, at: Option<ObjRef>, why: String) {
        let doubt = (at, why);
        if !self.unit.doubts.contains(&doubt) {
            self.unit.doubts.push(doubt);
        }
    }

    /// Keep a stream's rewrite; a different one for the same stream is a doubt.
    fn record(&mut self, at: ObjRef, bytes: Option<(Vec<u8>, usize)>) {
        let bytes = bytes.map(|(new, count)| (self.share(at, new), count));
        match self.unit.streams.get(&at) {
            None => {
                self.unit.streams.insert(at, bytes);
            }
            Some(first) if *first != bytes => self.doubt(Some(at), "it is drawn under different colour states".into()),
            Some(_) => {}
        }
    }

    /// `new` as kept for `at`: an equal rewrite kept before, or these bytes, kept.
    fn share(&mut self, at: ObjRef, new: Vec<u8>) -> Arc<Vec<u8>> {
        let kept = self.kept.entry(at).or_default();
        if let Some(same) = kept.iter().find(|k| ***k == new) {
            return Arc::clone(same);
        }
        let new = Arc::new(new);
        if kept.len() < MAX_KEPT {
            kept.push(Arc::clone(&new));
            return new;
        }
        // Two different rewrites are kept already, so this stream's units disagree.
        kept.last().map_or(new, Arc::clone)
    }

    /// A form, tiling pattern or appearance, drawn with `caller`'s state.
    fn form(&mut self, at: ObjRef, outer: &Dict, caller: GState, depth: usize) {
        if self.active.contains(&at) {
            return;
        }
        if depth >= MAX_DEPTH {
            self.doubt(Some(at), format!("forms are drawn more than {MAX_DEPTH} deep"));
            self.reach.run(self.spaces.doc, &mut self.unit, at, outer);
            return;
        }
        self.visits += 1;
        if self.visits > MAX_VISITS {
            self.doubt(Some(at), format!("the page draws more than {MAX_VISITS} nested streams"));
            self.reach.run(self.spaces.doc, &mut self.unit, at, outer);
            return;
        }
        let doc = self.spaces.doc;
        let Some((dict, data)) = decoded(doc, at) else {
            self.doubt(Some(at), "its content cannot be read".into());
            self.unit.unresolved.insert(at);
            return;
        };
        let own = dict.get(b"Resources").map(|o| dict_at(doc, Some(o)));
        self.active.push(at);
        let parsed = parse(&data);
        let edits = self.walk(&|_| at, &parsed, own.as_ref().unwrap_or(outer), &mut vec![caller], depth);
        self.active.pop();
        let count = edits.len();
        self.record(at, (count > 0).then(|| (splice(&data, &edits), count)));
    }

    /// Walk one parsed stream; the replacements of the operators that change. `owner` gives the
    /// stream each operator is in.
    fn walk(&mut self, owner: &dyn Fn(&Op) -> ObjRef, parsed: &Parsed, resources: &Dict, stack: &mut Vec<GState>, depth: usize) -> Edits {
        let mut edits = Edits::new();
        for op in &parsed.ops {
            let at = owner(op);
            if let Some((params, _)) = &op.inline {
                self.inline_image(at, params, resources, stack.last().copied().unwrap_or_default());
                continue;
            }
            match op.op.as_slice() {
                b"q" => {
                    let top = stack.last().copied().unwrap_or_default();
                    if stack.len() < MAX_SAVES {
                        stack.push(top);
                    } else {
                        self.doubt(Some(at), format!("its graphics state is saved more than {MAX_SAVES} deep, so its colours can't be followed"));
                    }
                }
                b"Q" if stack.len() > 1 => {
                    stack.pop();
                }
                _ => {
                    let mut state = stack.last().copied().unwrap_or_default();
                    if let Some(new) = self.operator(at, op, resources, &mut state, depth) {
                        edits.push((op.span.clone(), padded(&new)));
                    }
                    match stack.last_mut() {
                        Some(top) => *top = state,
                        None => stack.push(state),
                    }
                }
            }
        }
        if parsed.ambiguous_images > 0
            && let Some(op) = parsed.ops.first()
        {
            let why = "an inline image in its content can't be read with certainty, so where its operators end is a guess";
            self.doubt(Some(owner(op)), why.into());
        }
        edits
    }

    /// One operator other than `q`/`Q`: update `state`, and return its replacement when it is
    /// rewritten.
    fn operator(&mut self, at: ObjRef, op: &Op, resources: &Dict, state: &mut GState, depth: usize) -> Option<Op> {
        match op.op.as_slice() {
            b"cs" | b"CS" => {
                let stroke = op.is("CS");
                let hit = self.set_space(at, op, resources);
                *if stroke { &mut state.stroke } else { &mut state.fill } = hit;
                *if stroke { &mut state.stroke_shade } else { &mut state.fill_shade } = None;
                let c = hit?;
                let cmyk = self.spaces.conversions.get(c)?.initial()?;
                self.unit.uses.insert(c);
                Some(cmyk_op(cmyk, stroke))
            }
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                let stroke = op.op.first() == Some(&b'S');
                match if stroke { state.stroke } else { state.fill } {
                    Some(c) => {
                        let replaced = self.set_colour(at, op, c, stroke);
                        if replaced.is_some() {
                            self.unit.uses.insert(c);
                        }
                        replaced
                    }
                    None => {
                        let shade = self.pattern(op, resources, depth);
                        *if stroke { &mut state.stroke_shade } else { &mut state.fill_shade } = shade;
                        None
                    }
                }
            }
            b"g" | b"rg" | b"k" => {
                state.fill = None;
                state.fill_shade = None;
                None
            }
            b"G" | b"RG" | b"K" => {
                state.stroke = None;
                state.stroke_shade = None;
                None
            }
            b"gs" => {
                self.ext_gstate(op, resources, state);
                None
            }
            b"Tr" => {
                state.text_mode = op.num(0).filter(|m| (0.0..=7.0).contains(m)).map_or(0, |m| m as u8);
                None
            }
            b"Tf" => {
                let doc = self.spaces.doc;
                let font = op.name(0).and_then(|n| resource(doc, resources, b"Font", n));
                state.type3 = font.is_some_and(|f| self.select_font(&f, resources));
                None
            }
            b"Do" => {
                self.xobject(at, op, resources, *state, depth);
                None
            }
            b"sh" => {
                self.shading(at, op, resources, *state);
                None
            }
            _ => {
                self.paint(at, op, *state);
                None
            }
        }
    }

    /// `cs`/`CS`: the converted space it selects, if any.
    fn set_space(&mut self, at: ObjRef, op: &Op, resources: &Dict) -> Option<usize> {
        let doc = self.spaces.doc;
        let object = resource(doc, resources, b"ColorSpace", op.name(0)?)?;
        let resolved = doc.resolve(&object);
        if let Some(items) = resolved.as_array()
            && items.first().map(|h| doc.resolve(h)).and_then(|h| h.as_name().map(<[u8]>::to_vec)).as_deref() == Some(b"Pattern")
        {
            if let Some(base) = items.get(1)
                && let Some(c) = self.spaces.lookup(base, Some(at), self.report)
            {
                let ink = self.spaces.conversions.get(c).map(|v| v.ink().to_vec()).unwrap_or_default();
                self.report.refuse(Some(at), &ink, "an uncoloured pattern paints in it".into());
            }
            return None;
        }
        self.spaces.lookup(&object, Some(at), self.report)
    }

    /// `sc`/`scn` under converted space `c`.
    fn set_colour(&mut self, at: ObjRef, op: &Op, c: usize, stroke: bool) -> Option<Op> {
        let conv = self.spaces.conversions.get(c)?;
        let tints: Vec<f64> = op.operands.iter().filter_map(Object::as_f64).collect();
        match conv.cmyk(&tints).filter(|_| tints.len() == op.operands.len()) {
            Some(cmyk) => Some(cmyk_op(cmyk, stroke)),
            None => {
                let ink = conv.ink().to_vec();
                let initial = conv.initial()?;
                let why = format!("a colour operator has {} operands it cannot use; it was given the initial colour", op.operands.len());
                self.report.refuse(Some(at), &ink, why);
                Some(cmyk_op(initial, stroke))
            }
        }
    }

    fn ext_gstate(&mut self, op: &Op, resources: &Dict, state: &mut GState) {
        let doc = self.spaces.doc;
        let Some(entry) = op.name(0).and_then(|n| resource(doc, resources, b"ExtGState", n)) else {
            return;
        };
        let held = doc.resolve(&entry);
        let Some(d) = held.as_dict() else { return };
        let over = Overprint::read(doc, d);
        state.op_stroke = over.stroke.unwrap_or(state.op_stroke);
        state.op_fill = over.fill.unwrap_or(state.op_fill);
        if let Some(font) = gs_font(doc, d) {
            state.type3 = self.select_font(&font, resources);
        }
        // The soft mask's group is drawn too, though not walked (§11.6.5.2).
        if let Some(g) = smask_group(doc, d) {
            self.reach.run(doc, &mut self.unit, g, resources);
        }
    }

    /// Whether `font` is a Type 3 font. Its glyphs are drawn, though not walked: they are listed
    /// with the font's resources, or else the page's and the caller's (§9.6.5).
    fn select_font(&mut self, font: &Object, resources: &Dict) -> bool {
        let at = font.as_ref();
        if at.is_some_and(|at| self.reach.listed_font(at)) {
            return true;
        }
        let doc = self.spaces.doc;
        let held = doc.resolve(font);
        let Some(d) = held.as_dict().filter(|d| is_type3(d)) else { return false };
        self.reach.font(doc, &mut self.unit, at, d, resources);
        true
    }

    /// Note a fill or stroke that overprints in a converted colour, and doubt Type 3 text shown
    /// while a converted space is set: its glyphs may set colours in that space.
    fn paint(&mut self, at: ObjRef, op: &Op, state: GState) {
        let name = op.op.as_slice();
        let text = matches!(name, b"Tj" | b"TJ" | b"'" | b"\"");
        let (fills, strokes) = if text {
            (matches!(state.text_mode, 0 | 2 | 4 | 6), matches!(state.text_mode, 1 | 2 | 5 | 6))
        } else {
            (matches!(name, b"f" | b"F" | b"f*" | b"b" | b"b*" | b"B" | b"B*"), matches!(name, b"S" | b"s" | b"b" | b"b*" | b"B" | b"B*"))
        };
        let lost = (fills && state.fill.is_some() && state.op_fill) || (strokes && state.stroke.is_some() && state.op_stroke);
        if lost && !self.unit.overprinted.contains(&at) {
            self.unit.overprinted.push(at);
        }
        // A shading pattern's paint is reported as `sh`'s is, once its shading is converted, under
        // the overprint its own ExtGState sets, or else the caller's.
        let fill = state.fill_shade.filter(|s| fills && s.over.fill.unwrap_or(state.op_fill));
        let stroke = state.stroke_shade.filter(|s| strokes && s.over.stroke.unwrap_or(state.op_stroke));
        for s in [fill, stroke].into_iter().flatten() {
            self.marks.painted.insert((Mark::Shade(s.index), at));
        }
        if text && state.type3 && (state.fill.is_some() || state.stroke.is_some()) {
            self.doubt(Some(at), "text in a Type 3 font is shown in a converted colour, and its glyphs may set colours in that space".into());
        }
    }

    /// A stencil mask in `at` paints the current fill colour (§8.9.6.2): note it as `paint` does a fill.
    fn fill_overprinted(&mut self, at: ObjRef, state: GState) {
        if state.fill.is_some() && state.op_fill && !self.unit.overprinted.contains(&at) {
            self.unit.overprinted.push(at);
        }
        if let Some(s) = state.fill_shade.filter(|s| s.over.fill.unwrap_or(state.op_fill)) {
            self.marks.painted.insert((Mark::Shade(s.index), at));
        }
    }

    fn xobject(&mut self, at: ObjRef, op: &Op, resources: &Dict, state: GState, depth: usize) {
        let doc = self.spaces.doc;
        let Some(x) = op.name(0).and_then(|n| resource(doc, resources, b"XObject", n)).and_then(|o| o.as_ref()) else {
            return;
        };
        let (subtype, cs, mask) = match &*doc.get(x) {
            Object::Stream(s) => {
                (s.dict.name(b"Subtype").map(<[u8]>::to_vec), s.dict.get(b"ColorSpace").cloned(), stencil(doc, &s.dict, b"ImageMask"))
            }
            _ => return,
        };
        match subtype.as_deref() {
            Some(b"Form") => self.form(x, resources, state, depth + 1),
            Some(b"Image") if mask => self.fill_overprinted(at, state),
            Some(b"Image") => {
                if let Some(cs) = cs
                    && let Some(held) = self.image_space_holder(x, &cs)
                    && state.op_fill
                {
                    self.marks.painted.insert((Mark::Image(held), at));
                }
            }
            _ => {}
        }
    }

    /// The object that holds the colour space `cs` of image `x` once it is converted: the image
    /// itself for a spot space, the space's own object (or the image, when direct) for an `Indexed`
    /// space over one; `None` for any other space.
    fn image_space_holder(&mut self, x: ObjRef, cs: &Object) -> Option<ObjRef> {
        let doc = self.spaces.doc;
        if self.spaces.lookup(cs, Some(x), self.report).is_some() {
            return Some(x);
        }
        let resolved = doc.resolve(cs);
        let items = resolved.as_array()?;
        if doc.resolve(items.first()?).as_name() != Some(b"Indexed") {
            return None;
        }
        self.spaces.lookup(items.get(1)?, Some(x), self.report)?;
        Some(cs.as_ref().unwrap_or(x))
    }

    fn shading(&mut self, at: ObjRef, op: &Op, resources: &Dict, state: GState) {
        let doc = self.spaces.doc;
        let Some(s) = op.name(0).and_then(|n| resource(doc, resources, b"Shading", n)) else {
            return;
        };
        if let Some(i) = self.shade_of(Some(&s)).filter(|_| state.op_fill) {
            self.marks.painted.insert((Mark::Shade(i), at));
        }
    }

    /// [`Self::shade_index`] of shading `s`, found once per indirect shading.
    fn shade_of(&mut self, s: Option<&Object>) -> Option<usize> {
        let doc = self.spaces.doc;
        let Some(r) = s.and_then(Object::as_ref) else {
            return self.shade_index(&dict_at(doc, s));
        };
        if let Some(&hit) = self.shading_refs.get(&r) {
            return hit;
        }
        let hit = self.shade_index(&dict_at(doc, s));
        self.shading_refs.insert(r, hit);
        hit
    }

    /// The index of shading `d` in `Marks::shades` when its space is converted: the one place a
    /// shading is keyed, met once per indirect pattern or shading.
    fn shade_index(&mut self, d: &Dict) -> Option<usize> {
        self.spaces.lookup(d.get(b"ColorSpace")?, None, self.report)?;
        let key = shading_key(d);
        if let Some(&i) = self.shade_ids.get(&key) {
            return Some(i);
        }
        let i = self.marks.shades.len();
        self.marks.shades.push(key.clone());
        self.shade_ids.insert(key, i);
        Some(i)
    }

    /// `scn` naming a pattern: walk a tiling pattern's cell. A shading pattern whose shading is in
    /// a converted space gives that shading and the overprint the pattern sets (§8.7.4.3).
    fn pattern(&mut self, op: &Op, resources: &Dict, depth: usize) -> Option<Shade> {
        let doc = self.spaces.doc;
        let p = op.last_name().and_then(|n| resource(doc, resources, b"Pattern", n))?;
        if let Some(at) = p.as_ref()
            && matches!(&*doc.get(at), Object::Stream(_))
        {
            self.form(at, resources, GState::default(), depth + 1);
            return None;
        }
        if let Some(&hit) = p.as_ref().and_then(|r| self.pattern_shades.get(&r)) {
            return hit;
        }
        let d = dict_at(doc, Some(&p));
        let over = Overprint::read(doc, &dict_at(doc, d.get(b"ExtGState")));
        let hit = self.shade_of(d.get(b"Shading")).map(|index| Shade { index, over });
        if let Some(r) = p.as_ref() {
            self.pattern_shades.insert(r, hit);
        }
        hit
    }

    /// An inline image in a converted space is refused: its samples are part of the content.
    fn inline_image(&mut self, at: ObjRef, params: &Dict, resources: &Dict, state: GState) {
        let doc = self.spaces.doc;
        if stencil(doc, params, b"IM") || stencil(doc, params, b"ImageMask") {
            self.fill_overprinted(at, state);
            return;
        }
        let Some(cs) = params.get(b"CS").or(params.get(b"ColorSpace")) else {
            return;
        };
        let object = match cs.as_name() {
            Some(n) => resource(doc, resources, b"ColorSpace", n),
            None => Some(cs.clone()),
        };
        if let Some(c) = object.and_then(|o| self.spaces.lookup(&o, Some(at), self.report)) {
            let ink = self.spaces.conversions.get(c).map(|v| v.ink().to_vec()).unwrap_or_default();
            self.report.refuse(Some(at), &ink, "an inline image paints in it; its samples were not converted".into());
        }
    }
}

/// Whether `key` of an image dictionary is `true`: the image is a stencil mask.
fn stencil(doc: &pdfcraft_cos::Document, d: &Dict, key: &[u8]) -> bool {
    matches!(d.get(key).map(|o| doc.resolve(o)).as_deref(), Some(Object::Bool(true)))
}

/// `c m y k k`, or `K` for a stroke.
fn cmyk_op(cmyk: [f64; 4], stroke: bool) -> Op {
    Op::new(if stroke { "K" } else { "k" }, cmyk.iter().map(|v| real(*v)).collect())
}

/// `op` written between spaces, so it can't run into the tokens around it.
fn padded(op: &Op) -> Vec<u8> {
    let text = serialize_ops(std::slice::from_ref(op));
    let mut out = Vec::with_capacity(text.len() + 2);
    out.push(b' ');
    out.extend_from_slice(text.trim_ascii());
    out.push(b' ');
    out
}

/// Replacements of byte ranges, in stream order.
type Edits = Vec<(Range<usize>, Vec<u8>)>;

/// `data` with each range replaced; `edits` are in stream order and don't overlap.
fn splice(data: &[u8], edits: &[(Range<usize>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().saturating_add(edits.len().saturating_mul(16)));
    let mut at = 0usize;
    for (range, text) in edits {
        if range.start < at {
            continue;
        }
        out.extend_from_slice(data.get(at..range.start).unwrap_or_default());
        out.extend_from_slice(text);
        at = range.end;
    }
    out.extend_from_slice(data.get(at..).unwrap_or_default());
    out
}
