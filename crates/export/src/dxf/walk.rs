// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! A page's painted paths, read from its content streams and the forms they draw, in display
//! space. Bounded: decoded bytes and form entries by the page [`DecodeBudget`], form nesting
//! by [`MAX_DEPTH`], the graphics-state stack by [`MAX_STACK`], segments by the caller's cap.

use std::collections::HashSet;

use pdfcraft_content::{Matrix, Op, ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};

use super::fit::{Pt, Seg, Subpath};
use super::layers::{Layers, see};

/// Deepest form-within-form a walk enters.
const MAX_DEPTH: usize = 32;
/// Deepest `q` nesting a walk follows.
const MAX_STACK: usize = 256;

/// What a walk found.
#[derive(Debug, Default)]
pub(crate) struct Walked {
    /// Painted subpaths, in drawing order.
    pub(crate) subpaths: Vec<Subpath>,
    /// Segments across `subpaths`.
    pub(crate) segments: usize,
    /// Text objects (`BT`) drawn.
    pub(crate) text_objects: usize,
    /// Images drawn (image XObjects and inline images).
    pub(crate) images: usize,
    /// A bound stopped the walk; what was found before it is kept.
    pub(crate) truncated: bool,
    /// Content streams that could not be decoded and were skipped, and those damaged partway,
    /// of which what decoded before the damage was read.
    pub(crate) unreadable: usize,
    /// Paths, shadings, forms, images and text objects in switched-off layers, left out.
    pub(crate) hidden: usize,
    /// `sh` operators drawn outside switched-off layers.
    pub(crate) shadings: usize,
    /// Painting operators whose fill or stroke colour is a pattern, outside switched-off layers.
    pub(crate) patterns: usize,
    /// Annotations that would show, set by the caller (see `annots`).
    pub(crate) annotations: usize,
    /// `/OC` entries, visibility expressions and `BDC` property lists that were malformed, not
    /// found or past a cap, taken as shown.
    pub(crate) unreadable_visibility: usize,
}

/// The painted paths of the content `contents` (a page's `/Contents`), starting from `initial`
/// (user space to display space), keeping at most `max_segments` segments and decoding within
/// `budget` ([`DecodeBudget::page`] for a page), judging optional content by `layers`.
pub(crate) fn walk(
    doc: &Document,
    contents: &Object,
    resources: &Dict,
    initial: Matrix,
    max_segments: usize,
    budget: DecodeBudget,
    layers: &mut Layers,
) -> Walked {
    let mut w = Walker { doc, layers, budget, seen: HashSet::new(), out: Walked::default(), max_segments, held: 0, inherited: [false; 2] };
    w.contents(contents, resources, initial, 0);
    w.out
}

struct Walker<'a> {
    doc: &'a Document,
    layers: &'a mut Layers,
    budget: DecodeBudget,
    /// Forms being drawn, so a form that draws itself is not entered again.
    seen: HashSet<ObjRef>,
    out: Walked,
    max_segments: usize,
    /// Segments of the unpainted paths of the content streams that drew the form being read.
    held: usize,
    /// Fill and stroke pattern flags a form starts with: the graphics state it is drawn in.
    inherited: [bool; 2],
}

/// The path being built and the graphics state it is built under.
struct State {
    m: Matrix,
    stack: Vec<(Matrix, [bool; 2])>,
    /// Whether the fill and the stroke colour are a pattern.
    pattern: [bool; 2],
    /// The flags the stream started with, restored by a `Q` with nothing to pop.
    base: [bool; 2],
    /// Finished subpaths of the current path.
    path: Vec<Subpath>,
    /// The subpath being built.
    cur: Option<Subpath>,
    /// The current point, in display space.
    point: Option<Pt>,
    /// Segments in `path` and `cur`.
    pending: usize,
    /// Open marked-content sections, each whether a switched-off layer opened it.
    marked: Vec<bool>,
    /// How many of `marked` are off.
    hidden: usize,
}

impl Walker<'_> {
    /// A content stream drawn. When the budget refused part of it, what decoded before is still
    /// read, and the walk ends after it.
    fn contents(&mut self, o: &Object, resources: &Dict, m: Matrix, depth: usize) {
        let refused = self.budget.refused();
        let data = self.decode(o);
        self.ops(&data, resources, m, depth);
        if self.budget.refused() > refused {
            self.out.truncated = true;
        }
    }

    /// A content stream, or an array of them joined as one, decoded within the budget, with
    /// parameters given by reference read in the document. A part the budget refuses ends it; a
    /// part that fails to decode otherwise is counted and skipped; one damaged partway is read as
    /// far as it decodes and counted.
    fn decode(&mut self, o: &Object) -> Vec<u8> {
        let resolved = self.doc.resolve(o);
        let parts: Vec<Object> = match &*resolved {
            Object::Array(a) => a.clone(),
            _ => vec![o.clone()],
        };
        let mut joined = Vec::new();
        for part in &parts {
            let s = self.doc.resolve(part);
            let Object::Stream(s) = &*s else { continue };
            let refused = self.budget.refused();
            match self.budget.decode_with_damage(self.doc, s, self.budget.remaining()) {
                Ok((data, damaged)) => {
                    self.out.unreadable = self.out.unreadable.saturating_add(usize::from(damaged));
                    joined.extend(data);
                    // A space, so an operator at the end of one part and the start of the next
                    // stay two.
                    joined.push(b' ');
                }
                Err(_) if self.budget.refused() > refused => break,
                Err(_) => self.out.unreadable = self.out.unreadable.saturating_add(1),
            }
        }
        joined
    }

    fn ops(&mut self, data: &[u8], resources: &Dict, initial: Matrix, depth: usize) {
        let base = self.inherited;
        let mut st = State {
            m: initial,
            stack: Vec::new(),
            pattern: base,
            base,
            path: Vec::new(),
            cur: None,
            point: None,
            pending: 0,
            marked: Vec::new(),
            hidden: 0,
        };
        for op in ops(data) {
            if self.out.truncated {
                break;
            }
            match op.op.as_slice() {
                b"q" | b"Q" | b"cm" => {
                    if !st.graphics(&op, initial) {
                        self.out.truncated = true;
                    }
                }
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                    st.build(&op);
                    // Painted, held by the streams that drew this form, and this path's own.
                    if self.out.segments.saturating_add(self.held).saturating_add(st.pending) > self.max_segments {
                        self.out.truncated = true;
                    }
                }
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => self.paint(&mut st, &op.op),
                b"n" => st.discard(),
                b"cs" | b"CS" | b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" | b"sc" | b"SC" | b"scn" | b"SCN" => st.colour(&op),
                b"sh" if st.hidden > 0 => self.out.hidden = self.out.hidden.saturating_add(1),
                b"sh" => self.out.shadings = self.out.shadings.saturating_add(1),
                b"BMC" | b"BDC" | b"EMC" => self.marked_content(&mut st, &op, resources),
                b"BT" if st.hidden > 0 => self.out.hidden = self.out.hidden.saturating_add(1),
                b"BI" if st.hidden > 0 => self.out.hidden = self.out.hidden.saturating_add(1),
                b"Do" if st.hidden > 0 => self.out.hidden = self.out.hidden.saturating_add(1),
                b"BT" => self.out.text_objects = self.out.text_objects.saturating_add(1),
                b"BI" => self.out.images = self.out.images.saturating_add(1),
                b"Do" => {
                    if let Some(name) = op.last_name() {
                        self.held = self.held.saturating_add(st.pending);
                        let outer = std::mem::replace(&mut self.inherited, st.pattern);
                        self.xobject(name, resources, st.m, depth);
                        self.inherited = outer;
                        self.held = self.held.saturating_sub(st.pending);
                    }
                }
                _ => {}
            }
        }
    }

    /// `BMC`, `BDC` and `EMC`: a section opened with an `/OC` property that is off hides what
    /// it holds, nested sections included.
    fn marked_content(&mut self, st: &mut State, op: &Op, resources: &Dict) {
        if op.op.as_slice() == b"EMC" {
            if st.marked.pop() == Some(true) {
                st.hidden = st.hidden.saturating_sub(1);
            }
            return;
        }
        let off = op.op.as_slice() == b"BDC" && op.name_back(1) == Some(b"OC".as_slice()) && self.property_off(op, resources);
        if st.marked.len() >= MAX_STACK {
            self.out.truncated = true;
            return;
        }
        st.marked.push(off);
        st.hidden += usize::from(off);
    }

    /// Whether the property list of a `BDC` (a name in `/Properties`) is a layer that is off. A
    /// property list that is not a name found there cannot be judged: it is counted and drawn.
    fn property_off(&mut self, op: &Op, resources: &Dict) -> bool {
        let props = resources.get(b"Properties").map(|o| see(self.doc, o));
        let oc = op.name_back(0).and_then(|name| props.as_ref()?.as_dict()?.get(name));
        let Some(oc) = oc else {
            self.out.unreadable_visibility = self.out.unreadable_visibility.saturating_add(1);
            return false;
        };
        self.hides(oc)
    }

    /// Whether the `/OC` entry `oc` switches its content off; one that cannot be read is
    /// counted, and a membership dictionary's unreadable expression is replaced by its groups
    /// and policy.
    fn hides(&mut self, oc: &Object) -> bool {
        let verdict = self.layers.visibility(self.doc, oc);
        self.out.unreadable_visibility = self.out.unreadable_visibility.saturating_add(usize::from(verdict.unreadable));
        verdict.hidden
    }

    /// Paint the current path: its subpaths join the output, each closed when the operator
    /// closes it or fills (a fill closes every subpath).
    fn paint(&mut self, st: &mut State, op: &[u8]) {
        if matches!(op, b"s" | b"b" | b"b*") {
            st.close();
        }
        st.finish();
        if st.hidden > 0 {
            st.discard();
            self.out.hidden = self.out.hidden.saturating_add(1);
            return;
        }
        let fills = matches!(op, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*");
        let strokes = matches!(op, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
        if (fills && st.pattern[0]) || (strokes && st.pattern[1]) {
            self.out.patterns = self.out.patterns.saturating_add(1);
        }
        for mut sp in st.path.drain(..) {
            sp.closed |= fills;
            self.out.segments = self.out.segments.saturating_add(sp.segs.len());
            self.out.subpaths.push(sp);
        }
        st.pending = 0;
        st.point = None;
    }

    /// `Do`: an image is counted, a form is drawn under its matrix and resources.
    fn xobject(&mut self, name: &[u8], resources: &Dict, m: Matrix, depth: usize) {
        let Some(xobjects) = resources.get(b"XObject").map(|o| see(self.doc, o)) else { return };
        let Some(o) = xobjects.as_dict().and_then(|d| d.get(name)).cloned() else { return };
        let r = o.as_ref();
        let form = self.doc.resolve(&o);
        let Object::Stream(s) = &*form else { return };
        if s.dict.get(b"OC").is_some_and(|oc| self.hides(oc)) {
            self.out.hidden = self.out.hidden.saturating_add(1);
            return;
        }
        match s.dict.name(b"Subtype") {
            Some(b"Image") => self.out.images = self.out.images.saturating_add(1),
            Some(b"Form") => {
                // A form already being drawn is skipped before any limit is spent on it, so a
                // cycle never reads as a limit reached.
                if r.is_some_and(|r| self.seen.contains(&r)) {
                    return;
                }
                if depth >= MAX_DEPTH || !self.budget.enter_form() {
                    self.out.truncated = true;
                    return;
                }
                if let Some(r) = r {
                    self.seen.insert(r);
                }
                let fm = s.dict.get(b"Matrix").map(|o| self.doc.resolve(o));
                let fm = fm.as_ref().and_then(|o| o.as_array()).and_then(|a| Matrix::from_operands(a)).unwrap_or_default();
                let own = s.dict.get(b"Resources").map(|o| self.doc.resolve(o));
                let res = own.as_ref().and_then(|o| o.as_dict()).unwrap_or(resources);
                self.contents(&o, res, fm.then(&m), depth + 1);
                if let Some(r) = r {
                    self.seen.remove(&r);
                }
            }
            _ => {}
        }
    }
}

impl State {
    /// `q`, `Q` and `cm`. `false` when `q` nests past [`MAX_STACK`].
    fn graphics(&mut self, op: &Op, initial: Matrix) -> bool {
        match op.op.as_slice() {
            b"q" if self.stack.len() >= MAX_STACK => return false,
            b"q" => self.stack.push((self.m, self.pattern)),
            b"Q" => (self.m, self.pattern) = self.stack.pop().unwrap_or((initial, self.base)),
            _ => {
                if let Some(c) = op.nums::<6>().map(Matrix).filter(|c| c.0.iter().all(|v| v.is_finite())) {
                    self.m = c.then(&self.m);
                }
            }
        }
        true
    }

    /// A colour operator: `scn` or `SCN` ending in a name selects a pattern; any other sets a
    /// plain colour.
    fn colour(&mut self, op: &Op) {
        let stroke = op.op.first().is_some_and(u8::is_ascii_uppercase);
        let pattern = matches!(op.op.as_slice(), b"scn" | b"SCN") && matches!(op.operands.last(), Some(Object::Name(_)));
        self.pattern[usize::from(stroke)] = pattern;
    }

    fn at(&self, x: f64, y: f64) -> Option<Pt> {
        let (x, y) = self.m.apply(x, y);
        (x.is_finite() && y.is_finite()).then_some(Pt { x, y })
    }

    /// A path construction operator; one with missing or non-finite operands is skipped.
    fn build(&mut self, op: &Op) {
        match op.op.as_slice() {
            b"m" => {
                if let Some(p) = op.nums::<2>().and_then(|[x, y]| self.at(x, y)) {
                    self.finish();
                    self.cur = Some(Subpath { start: p, segs: Vec::new(), closed: false });
                    self.point = Some(p);
                }
            }
            b"l" => {
                if let Some(p) = op.nums::<2>().and_then(|[x, y]| self.at(x, y)) {
                    self.push(Seg::Line(p), p);
                }
            }
            b"c" | b"v" | b"y" => self.curve(op),
            b"h" => self.close(),
            _ => self.rect(op),
        }
    }

    fn curve(&mut self, op: &Op) {
        let Some(here) = self.point else { return };
        let pts = match op.op.as_slice() {
            b"c" => op.nums::<6>().and_then(|[a, b, c, d, e, f]| Some([self.at(a, b)?, self.at(c, d)?, self.at(e, f)?])),
            b"v" => op.nums::<4>().and_then(|[c, d, e, f]| Some([here, self.at(c, d)?, self.at(e, f)?])),
            _ => op.nums::<4>().and_then(|[a, b, e, f]| {
                let end = self.at(e, f)?;
                Some([self.at(a, b)?, end, end])
            }),
        };
        if let Some([c1, c2, to]) = pts {
            self.push(Seg::Cubic(c1, c2, to), to);
        }
    }

    /// `re`: a closed subpath of its own.
    fn rect(&mut self, op: &Op) {
        let Some([x, y, w, h]) = op.nums::<4>() else { return };
        let corners = [self.at(x, y), self.at(x + w, y), self.at(x + w, y + h), self.at(x, y + h)];
        let [Some(a), Some(b), Some(c), Some(d)] = corners else { return };
        self.finish();
        self.path.push(Subpath { start: a, segs: vec![Seg::Line(b), Seg::Line(c), Seg::Line(d)], closed: true });
        self.pending = self.pending.saturating_add(3);
        self.point = Some(a);
    }

    /// A segment to `to`. After `h` the current point is the closed subpath's start, and a
    /// segment from it starts a new subpath there.
    fn push(&mut self, seg: Seg, to: Pt) {
        if self.cur.is_none() {
            let Some(start) = self.point else { return };
            self.cur = Some(Subpath { start, segs: Vec::new(), closed: false });
        }
        if let Some(cur) = self.cur.as_mut() {
            cur.segs.push(seg);
            self.pending = self.pending.saturating_add(1);
            self.point = Some(to);
        }
    }

    /// `h`: the subpath closes, and the current point returns to its start.
    fn close(&mut self) {
        if let Some(cur) = self.cur.as_mut() {
            cur.closed = true;
            self.point = Some(cur.start);
        }
        self.finish();
    }

    /// The subpath being built joins the path, unless it has no segments.
    fn finish(&mut self) {
        if let Some(mut cur) = self.cur.take()
            && !cur.segs.is_empty()
        {
            // Exact size: a one-segment subpath would otherwise hold room for four.
            cur.segs.shrink_to_fit();
            self.path.push(cur);
        }
    }

    fn discard(&mut self) {
        self.cur = None;
        self.path.clear();
        self.pending = 0;
        self.point = None;
    }
}
