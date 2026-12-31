// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT
//
// Adapted from pdfcer `crates/pdfce-core/src/redact_vector.rs` (`cut_path`, commit
// 194b3a1fc7f1ecb1501e48c8adcadb72a7e0efa7, MIT, same author), narrowed from subtracting a region
// to intersecting with the one kept rectangle.

//! Cutting a painted path to the kept area, so the part inside stays and nothing outside does.
//!
//! The work is done in the path's own user space against the area's quad there, so a rotated or
//! skewed matrix needs nothing special. Fills are clipped polygon by polygon (exact for nonzero and
//! even-odd). Strokes are cut at the centreline: lines at the crossing, curves flattened first
//! unless they lie wholly inside. Every point of the path's own operators outside the area leaves
//! the file, including a lone `m`, the points of an operator that has no current point, and those
//! of a path that only clips.
//!
//! Not carried over: the ink of a stroke whose centreline is outside the edge but whose width
//! reaches in (it is dropped), the shape of a join or cap at the cut (a round cap's points are
//! not added), a dash pattern's phase (it starts afresh at each cut), and the pairing of a fill
//! and a stroke from one `B`/`b` (they are written as an `f` and an `S`). A path that can't be
//! cut safely is given back as `None` to be removed. The flattened points one page may cost are
//! counted across all its paths and forms, through the budget the caller passes.

mod geom;

use geom::{P, Quad, Seg, flatten};
use pdfcraft_content::{Matrix, Op};
use pdfcraft_cos::Object;

/// Coordinates beyond this are not cut, they are removed.
const LIMIT: f64 = 1e12;
/// Most operators one path may have, and most points its flattened subpaths may have.
const MAX_OPS: usize = 50_000;
const MAX_POINTS: usize = 200_000;

/// What cutting a path gave.
pub(super) struct Cut {
    pub(super) ops: Vec<Op>,
    /// Whether anything had to be cut; if not, the original path stays as it was.
    pub(super) changed: bool,
    /// Whether a fill, and a stroke, survive in `ops`.
    pub(super) fills: bool,
    pub(super) strokes: bool,
}

/// What a path's operators describe: its subpaths with something to paint, and the points that
/// have nothing to paint (a lone `m`, a move closed at once, a segment with no current point).
struct Parsed {
    subs: Vec<Sub>,
    stray: Vec<P>,
    /// The index in `subs` of the subpath still open when the path ends: the one `s`, `b` and
    /// `b*` close. `None` when it was closed already or has nothing to paint.
    current: Option<usize>,
}

struct Sub {
    start: P,
    segs: Vec<Seg>,
    closed: bool,
}

/// A paint operator taken apart.
struct Paint {
    /// Filled, and whether with the even-odd rule.
    fill: Option<bool>,
    stroke: bool,
    /// Whether the subpaths are closed first.
    close: bool,
}

fn paint_of(op: &Op) -> Option<Paint> {
    let (fill, stroke, close) = match op.op.as_slice() {
        b"n" => (None, false, false),
        b"f" | b"F" => (Some(false), false, false),
        b"f*" => (Some(true), false, false),
        b"S" => (None, true, false),
        b"s" => (None, true, true),
        b"B" => (Some(false), true, false),
        b"B*" => (Some(true), true, false),
        b"b" => (Some(false), true, true),
        b"b*" => (Some(true), true, true),
        _ => return None,
    };
    Some(Paint { fill, stroke, close })
}

fn operand(op: &Op, i: usize) -> Option<f64> {
    op.num(i).filter(|v| v.is_finite() && v.abs() <= LIMIT)
}

fn point(op: &Op, i: usize) -> Option<P> {
    Some((operand(op, i)?, operand(op, i + 1)?))
}

/// The segment `op` draws from `cur`.
fn segment(op: &Op, cur: P) -> Option<Seg> {
    let want = match op.op.as_slice() {
        b"l" => 2,
        b"v" | b"y" => 4,
        _ => 6,
    };
    if op.operands.len() != want {
        return None;
    }
    Some(match op.op.as_slice() {
        b"l" => Seg::Line(point(op, 0)?),
        b"c" => Seg::Cubic(point(op, 0)?, point(op, 2)?, point(op, 4)?),
        b"v" => Seg::Cubic(cur, point(op, 0)?, point(op, 2)?),
        _ => {
            let end = point(op, 2)?;
            Seg::Cubic(point(op, 0)?, end, end)
        }
    })
}

fn flush(parsed: &mut Parsed, open: &mut Option<Sub>) {
    if let Some(s) = open.take() {
        if s.segs.is_empty() {
            parsed.stray.push(s.start);
        } else {
            parsed.subs.push(s);
        }
    }
}

/// Every point an operator names, for one that is dropped.
fn all_points(op: &Op) -> Option<Vec<P>> {
    if !op.operands.len().is_multiple_of(2) {
        return None;
    }
    (0..op.operands.len()).step_by(2).map(|i| point(op, i)).collect()
}

/// The path's subpaths; `None` for anything that is not plain path construction.
fn parse(body: &[Op]) -> Option<Parsed> {
    if body.len() > MAX_OPS {
        return None;
    }
    let mut parsed = Parsed { subs: Vec::new(), stray: Vec::new(), current: None };
    let (mut open, mut cur) = (None::<Sub>, None::<P>);
    for op in body {
        match op.op.as_slice() {
            b"m" => {
                flush(&mut parsed, &mut open);
                if op.operands.len() != 2 {
                    return None;
                }
                let at = point(op, 0)?;
                cur = Some(at);
                open = Some(Sub { start: at, segs: Vec::new(), closed: false });
            }
            b"l" | b"c" | b"v" | b"y" => {
                let Some(from) = cur else {
                    // With no current point there is nothing to draw from, and drawing from the
                    // origin would add ink.
                    parsed.stray.extend(all_points(op)?);
                    continue;
                };
                let seg = segment(op, from)?;
                cur = Some(seg.end());
                open.get_or_insert_with(|| Sub { start: from, segs: Vec::new(), closed: false }).segs.push(seg);
            }
            b"h" => {
                if let Some(mut s) = open.take() {
                    cur = Some(s.start);
                    if s.segs.is_empty() {
                        parsed.stray.push(s.start);
                    } else {
                        s.closed = true;
                        parsed.subs.push(s);
                    }
                }
            }
            b"re" => {
                flush(&mut parsed, &mut open);
                if op.operands.len() != 4 {
                    return None;
                }
                let (x, y, w, h) = (operand(op, 0)?, operand(op, 1)?, operand(op, 2)?, operand(op, 3)?);
                let segs = vec![Seg::Line((x + w, y)), Seg::Line((x + w, y + h)), Seg::Line((x, y + h))];
                parsed.subs.push(Sub { start: (x, y), segs, closed: true });
                cur = Some((x, y));
            }
            b"W" | b"W*" => {}
            _ => return None,
        }
    }
    let before = parsed.subs.len();
    flush(&mut parsed, &mut open);
    parsed.current = (parsed.subs.len() > before).then_some(before);
    Some(parsed)
}

fn real(p: P) -> Vec<Object> {
    // Not rounded: rounding could move a point on the edge to just outside it.
    vec![Object::Real(p.0), Object::Real(p.1)]
}

fn ctrl_points(s: &Sub) -> Vec<P> {
    let mut pts = vec![s.start];
    for seg in &s.segs {
        match *seg {
            Seg::Line(p) => pts.push(p),
            Seg::Cubic(a, b, c) => pts.extend([a, b, c]),
        }
    }
    pts
}

/// The subpath as it is, closed or not.
fn emit_exact(out: &mut Vec<Op>, s: &Sub, close: bool) {
    emit_chain(out, s.start, &s.segs, close);
}

fn emit_chain(out: &mut Vec<Op>, start: P, segs: &[Seg], close: bool) {
    out.push(Op::new("m", real(start)));
    for seg in segs {
        match *seg {
            Seg::Line(p) => out.push(Op::new("l", real(p))),
            Seg::Cubic(a, b, c) => out.push(Op::new("c", [a, b, c].into_iter().flat_map(real).collect())),
        }
    }
    if close {
        out.push(Op::new("h", vec![]));
    }
}

/// One open run of a stroke that is inside.
struct Chain {
    start: P,
    segs: Vec<Seg>,
}

impl Chain {
    fn end(&self) -> P {
        self.segs.last().map_or(self.start, |s| s.end())
    }
}

#[derive(Default)]
struct Chains {
    done: Vec<Chain>,
    cur: Option<Chain>,
}

impl Chains {
    fn flush(&mut self) {
        if let Some(c) = self.cur.take().filter(|c| !c.segs.is_empty()) {
            self.done.push(c);
        }
    }

    fn begin(&mut self, p: P) {
        self.flush();
        self.cur = Some(Chain { start: p, segs: Vec::new() });
    }

    fn push(&mut self, s: Seg) {
        if let Some(c) = &mut self.cur {
            c.segs.push(s);
        }
    }
}

struct Ctx {
    q: Quad,
    tol: f64,
    changed: bool,
    points: usize,
}

impl Ctx {
    /// The subpath's outline as straight chords.
    fn flatten_sub(&mut self, s: &Sub) -> Option<Vec<P>> {
        let mut pts = vec![s.start];
        for seg in &s.segs {
            match *seg {
                Seg::Line(p) => pts.push(p),
                Seg::Cubic(a, b, c) => pts.extend(flatten([pts.last().copied().unwrap_or(s.start), a, b, c], self.tol)),
            }
            if pts.len() > MAX_POINTS {
                return None;
            }
        }
        self.points = self.points.checked_add(pts.len())?;
        (self.points <= MAX_POINTS).then_some(pts)
    }

    /// The part of the subpath's area inside, as a closed subpath.
    fn fill_sub(&mut self, s: &Sub, out: &mut Vec<Op>) -> Option<()> {
        if self.q.all_hold(&ctrl_points(s)) {
            emit_exact(out, s, true);
            return Some(());
        }
        self.changed = true;
        let poly = self.flatten_sub(s)?;
        let clipped = self.q.clip_polygon(poly);
        self.points = self.points.checked_add(clipped.len())?;
        if self.points > MAX_POINTS {
            return None;
        }
        if clipped.len() < 3 {
            return Some(());
        }
        let settled = clipped.into_iter().map(|p| self.q.settle(p)).collect::<Option<Vec<P>>>()?;
        let mut it = settled.into_iter();
        let first = it.next()?;
        let segs: Vec<Seg> = it.map(Seg::Line).collect();
        emit_chain(out, first, &segs, true);
        Some(())
    }

    /// One straight stretch `a` to `b` of a stroke, kept where it is inside.
    fn line(&mut self, a: P, b: P, chains: &mut Chains) -> Option<()> {
        let Some((t0, t1)) = self.q.interval(a, b) else {
            chains.flush();
            return Some(());
        };
        let from = if t0 <= 0.0 { self.q.settle(a)? } else { self.q.settle(geom::lerp(a, b, t0))? };
        let to = if t1 >= 1.0 { self.q.settle(b)? } else { self.q.settle(geom::lerp(a, b, t1))? };
        if t0 > 0.0 || chains.cur.is_none() {
            chains.begin(from);
        }
        if to != chains.cur.as_ref().map_or(from, Chain::end) {
            chains.push(Seg::Line(to));
        }
        if t1 < 1.0 {
            chains.flush();
        }
        Some(())
    }

    /// A curve of a stroke: kept as it is inside, dropped outside, flattened where it crosses.
    fn curve(&mut self, ctrl: [P; 4], chains: &mut Chains) -> Option<()> {
        if self.q.all_hold(&ctrl) {
            if chains.cur.is_none() {
                chains.begin(ctrl[0]);
            }
            chains.push(Seg::Cubic(ctrl[1], ctrl[2], ctrl[3]));
            return Some(());
        }
        if self.q.all_past_one_edge(&ctrl) {
            chains.flush();
            return Some(());
        }
        let mut prev = ctrl[0];
        let flat = flatten(ctrl, self.tol);
        self.points = self.points.checked_add(flat.len())?;
        if self.points > MAX_POINTS {
            return None;
        }
        for p in flat {
            self.line(prev, p, chains)?;
            prev = p;
        }
        Some(())
    }

    /// The part of the subpath's stroke inside, as open runs (one closed run if all of it is).
    fn stroke_sub(&mut self, s: &Sub, close: bool, out: &mut Vec<Op>) -> Option<()> {
        let closed = s.closed || close;
        if self.q.all_hold(&ctrl_points(s)) {
            emit_exact(out, s, closed);
            return Some(());
        }
        self.changed = true;
        let mut segs = s.segs.clone();
        if closed && segs.last().map(|g| g.end()) != Some(s.start) {
            segs.push(Seg::Line(s.start));
        }
        let (mut at, mut chains) = (s.start, Chains::default());
        for seg in segs {
            match seg {
                Seg::Line(b) => self.line(at, b, &mut chains)?,
                Seg::Cubic(c1, c2, b) => self.curve([at, c1, c2, b], &mut chains)?,
            }
            at = seg.end();
            self.points = self.points.checked_add(1)?;
            if self.points > MAX_POINTS {
                return None;
            }
        }
        chains.flush();
        let mut done = chains.done;
        let joined = closed && done.first().is_some_and(|c| c.start == s.start) && done.last().is_some_and(|c| c.end() == s.start);
        let whole = joined && done.len() == 1;
        if joined && done.len() > 1 {
            let first = done.remove(0);
            if let Some(last) = done.last_mut() {
                last.segs.extend(first.segs);
            }
        }
        for c in &done {
            emit_chain(out, c.start, &c.segs, whole);
        }
        Some(())
    }
}

/// Writes `path` and `paint`; whether anything was written.
fn paint_ops(out: &mut Vec<Op>, path: Vec<Op>, paint: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    out.extend(path);
    out.push(Op::new(paint, vec![]));
    true
}

/// The clip to `keep`, in the user space of `ctm`, with each corner inside it; `None` when the
/// space has no inverse.
pub(super) fn clip_ops(keep: [f64; 4], ctm: &Matrix) -> Option<Vec<Op>> {
    let q = Quad::new(keep, ctm)?;
    let inverse = ctm.invert()?;
    let corners = [(keep[0], keep[1]), (keep[2], keep[1]), (keep[2], keep[3]), (keep[0], keep[3])];
    let mut ops = Vec::new();
    for (i, (x, y)) in corners.iter().enumerate() {
        ops.push(Op::new(if i == 0 { "m" } else { "l" }, real(q.settle(inverse.apply(*x, *y))?)));
    }
    ops.extend(["h", "W", "n"].map(|o| Op::new(o, vec![])));
    Some(ops)
}

/// A one-point path inside the area: a clip made of it has no area.
pub(super) fn anchor(keep: [f64; 4], ctm: &Matrix) -> Option<Op> {
    Some(Op::new("m", real(Quad::new(keep, ctm)?.anchor()?)))
}

/// `body` painted by `op`, cut to `keep` (page space, with `ctm` mapping the path's space to it).
/// `points` is what the page has spent of its flattened-point allowance, and is updated.
/// `None` when it can't be cut safely.
pub(super) fn cut(keep: [f64; 4], ctm: &Matrix, body: &[Op], op: &Op, clips: bool, points: &mut usize) -> Option<Cut> {
    let q = Quad::new(keep, ctm)?;
    let mut ctx = Ctx { tol: q.tolerance(), q, changed: false, points: *points };
    let result = cut_in(&mut ctx, keep, ctm, body, op, clips);
    *points = ctx.points;
    result
}

fn cut_in(ctx: &mut Ctx, keep: [f64; 4], ctm: &Matrix, body: &[Op], op: &Op, clips: bool) -> Option<Cut> {
    let paint = paint_of(op)?;
    let Parsed { subs, stray, current } = parse(body)?;
    ctx.changed = stray.iter().any(|p| !ctx.q.holds(*p));
    let (mut ops, mut fills, mut strokes) = (Vec::new(), false, false);
    if paint.fill.is_none() && !paint.stroke && !clips {
        // A path that paints and clips nothing has no effect; none of it is kept.
        return Some(Cut { ops, changed: true, fills, strokes });
    }
    if let Some(even_odd) = paint.fill {
        let mut path = Vec::new();
        for s in &subs {
            ctx.fill_sub(s, &mut path)?;
        }
        fills = paint_ops(&mut ops, path, if even_odd { "f*" } else { "f" });
    }
    if paint.stroke {
        let mut path = Vec::new();
        for (i, s) in subs.iter().enumerate() {
            ctx.stroke_sub(s, paint.close && current == Some(i), &mut path)?;
        }
        strokes = paint_ops(&mut ops, path, "S");
    }
    if clips {
        let mut path = Vec::new();
        for s in &subs {
            ctx.fill_sub(s, &mut path)?;
        }
        if path.is_empty() {
            // Moving without drawing gives the clip no area.
            path.push(anchor(keep, ctm)?);
        }
        let rule = if body.iter().any(|o| o.is("W*")) { "W*" } else { "W" };
        ops.extend(path);
        ops.push(Op::new(rule, vec![]));
        ops.push(Op::new("n", vec![]));
    }
    Some(Cut { ops, changed: ctx.changed, fills, strokes })
}
