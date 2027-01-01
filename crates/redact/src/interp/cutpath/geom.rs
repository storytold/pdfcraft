// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT
//
// Adapted from pdfcer `crates/pdfce-core/src/redact_vector.rs` (commit
// 194b3a1fc7f1ecb1501e48c8adcadb72a7e0efa7, MIT, same author): Liang-Barsky intervals,
// de Casteljau splitting and Sutherland-Hodgman clipping, here against one convex window.

//! Plane geometry for cutting a path to the kept area, in the path's own user space.

use pdfcraft_content::{Matrix, contains};

pub(super) type P = (f64, f64);

/// Most points one flattened curve may produce (a depth-10 split).
const MAX_SPLIT_DEPTH: u32 = 10;
/// How far a flattened curve may stray from the true one, in page units.
const FLATNESS: f64 = 0.005;
/// How far toward the centre a point is nudged when rounding put it past the edge, as a share of
/// its distance to the centre.
const NUDGES: [f64; 6] = [1e-15, 1e-13, 1e-11, 1e-9, 1e-7, 1e-6];

/// A segment after a subpath's start.
#[derive(Clone, Copy)]
pub(super) enum Seg {
    Line(P),
    Cubic(P, P, P),
}

impl Seg {
    pub(super) fn end(self) -> P {
        match self {
            Seg::Line(p) | Seg::Cubic(_, _, p) => p,
        }
    }
}

/// The kept area as a convex quad in user space, edges counter-clockwise.
pub(super) struct Quad {
    keep: [f64; 4],
    ctm: Matrix,
    /// Per edge: a point on it and its inward unit normal.
    edges: [(P, P); 4],
    centre: P,
}

impl Quad {
    /// `None` when the space has no inverse or the quad is degenerate.
    pub(super) fn new(keep: [f64; 4], ctm: &Matrix) -> Option<Quad> {
        let inverse = ctm.invert()?;
        let page = [(keep[0], keep[1]), (keep[2], keep[1]), (keep[2], keep[3]), (keep[0], keep[3])];
        let mut c = page.map(|(x, y)| inverse.apply(x, y));
        let area: f64 = (0..4).map(|i| c[i].0 * c[(i + 1) % 4].1 - c[(i + 1) % 4].0 * c[i].1).sum();
        if !area.is_finite() || area == 0.0 || c.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
            return None;
        }
        if area < 0.0 {
            c.reverse();
        }
        let mut edges = [((0.0, 0.0), (0.0, 0.0)); 4];
        for (i, e) in edges.iter_mut().enumerate() {
            let (a, b) = (c[i], c[(i + 1) % 4]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = dx.hypot(dy);
            if !len.is_finite() || len <= 0.0 {
                return None;
            }
            *e = (a, (-dy / len, dx / len));
        }
        let centre = (c.iter().map(|p| p.0).sum::<f64>() / 4.0, c.iter().map(|p| p.1).sum::<f64>() / 4.0);
        Some(Quad { keep, ctm: Matrix(ctm.0), edges, centre })
    }

    /// Signed distance of `p` inside edge `i`: not negative when inside.
    fn depth(&self, i: usize, p: P) -> f64 {
        let (a, n) = self.edges.get(i).copied().unwrap_or_default();
        n.0 * (p.0 - a.0) + n.1 * (p.1 - a.1)
    }

    /// Whether `p` is inside, by the same mapping the proof uses.
    pub(super) fn holds(&self, p: P) -> bool {
        let (x, y) = self.ctm.apply(p.0, p.1);
        contains(self.keep, [x, y, x, y], 0.0)
    }

    /// `p`, or `p` moved a hair toward the centre when rounding left it just past the edge;
    /// `None` when it is not inside however it is moved.
    pub(super) fn settle(&self, p: P) -> Option<P> {
        if !p.0.is_finite() || !p.1.is_finite() {
            return None;
        }
        if self.holds(p) {
            return Some(p);
        }
        NUDGES.iter().map(|k| (p.0 + (self.centre.0 - p.0) * k, p.1 + (self.centre.1 - p.1) * k)).find(|q| self.holds(*q))
    }

    /// A point inside, near the centre.
    pub(super) fn anchor(&self) -> Option<P> {
        self.settle(self.centre)
    }

    /// Whether all of `pts` are inside, so a path through them needs no cutting.
    pub(super) fn all_hold(&self, pts: &[P]) -> bool {
        pts.iter().all(|p| self.holds(*p))
    }

    /// Whether all of `pts` lie past one edge, so the hull of a curve through them is outside.
    pub(super) fn all_past_one_edge(&self, pts: &[P]) -> bool {
        (0..4).any(|i| pts.iter().all(|p| self.depth(i, *p) < 0.0))
    }

    /// The part of the segment `a` to `b` inside, as parameters; `None` when none of it is.
    pub(super) fn interval(&self, a: P, b: P) -> Option<(f64, f64)> {
        let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
        for i in 0..4 {
            let (da, db) = (self.depth(i, a), self.depth(i, b));
            if da < 0.0 && db < 0.0 {
                return None;
            }
            if da >= 0.0 && db >= 0.0 {
                continue;
            }
            let t = da / (da - db);
            if da < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
        (t0 <= t1).then_some((t0, t1))
    }

    /// `poly` cut to the quad (Sutherland-Hodgman). Even-odd and nonzero fills keep their meaning
    /// because the winding number of every point inside is unchanged.
    pub(super) fn clip_polygon(&self, poly: Vec<P>) -> Vec<P> {
        let mut pts = poly;
        for i in 0..4 {
            let mut next = Vec::with_capacity(pts.len() + 2);
            for (j, &cur) in pts.iter().enumerate() {
                let prev = pts.get(j.wrapping_sub(1)).copied().or_else(|| pts.last().copied()).unwrap_or(cur);
                let (dp, dc) = (self.depth(i, prev), self.depth(i, cur));
                if (dp >= 0.0) != (dc >= 0.0) {
                    next.push(lerp(prev, cur, dp / (dp - dc)));
                }
                if dc >= 0.0 {
                    next.push(cur);
                }
            }
            pts = next;
            if pts.is_empty() {
                break;
            }
        }
        pts
    }

    /// How coarse a flattened curve may be in user space: `FLATNESS` page units.
    pub(super) fn tolerance(&self) -> f64 {
        let [a, b, c, d, ..] = self.ctm.0;
        let scale = a.hypot(b).max(c.hypot(d));
        if scale.is_finite() && scale > 0.0 { FLATNESS / scale } else { FLATNESS }
    }
}

pub(super) fn lerp(a: P, b: P, t: f64) -> P {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// The cubic `c` split at its middle (de Casteljau).
fn split(c: [P; 4]) -> ([P; 4], [P; 4]) {
    let [p0, p1, p2, p3] = c;
    let (a, b, d) = (lerp(p0, p1, 0.5), lerp(p1, p2, 0.5), lerp(p2, p3, 0.5));
    let (e, f) = (lerp(a, b, 0.5), lerp(b, d, 0.5));
    let m = lerp(e, f, 0.5);
    ([p0, a, e, m], [m, f, d, p3])
}

/// Whether both control points are within `tol` of the chord segment.
fn flat(c: &[P; 4], tol: f64) -> bool {
    let [p0, p1, p2, p3] = *c;
    let (dx, dy) = (p3.0 - p0.0, p3.1 - p0.1);
    let len = dx.hypot(dy);
    // The distance to the chord as a segment: a control point beyond an end, on the chord's line,
    // is a curve that runs past the end and back, not a flat one.
    let off = |p: P| {
        if len * len > 0.0 {
            let t = (((p.0 - p0.0) * dx + (p.1 - p0.1) * dy) / (len * len)).clamp(0.0, 1.0);
            (p.0 - (p0.0 + dx * t)).hypot(p.1 - (p0.1 + dy * t))
        } else {
            (p.0 - p0.0).hypot(p.1 - p0.1)
        }
    };
    off(p1) <= tol && off(p2) <= tol
}

/// The points after the start of the cubic `c`, as chords no further than `tol` from it.
pub(super) fn flatten(c: [P; 4], tol: f64) -> Vec<P> {
    let mut out = Vec::new();
    let mut stack = vec![(c, 0_u32)];
    while let Some((cur, depth)) = stack.pop() {
        if depth >= MAX_SPLIT_DEPTH || flat(&cur, tol) {
            out.push(cur[3]);
            continue;
        }
        let (l, r) = split(cur);
        stack.push((r, depth + 1));
        stack.push((l, depth + 1));
    }
    out
}
