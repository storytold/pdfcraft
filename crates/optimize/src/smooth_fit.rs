// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Fitting cubic Béziers to a polyline within a tolerance: Schneider's least-squares fit
//! ("An Algorithm for Automatically Fitting Digitized Curves", Graphics Gems, 1990) with Newton
//! reparameterisation, accepted only when the two-way deviation between the polyline and the
//! curve is within the tolerance.
//!
//! Every input coordinate must be finite and at most [`MAX_COORD`] in magnitude (the caller
//! checks), which keeps every product here finite. The work is bounded: recursion stops at
//! [`MAX_DEPTH`], and a shared [`Work`] allowance turns what is left into straight segments.

use std::cell::Cell;

/// Coordinates beyond this (page units) are not fitted: squares and products stay far from
/// overflow below it.
pub(crate) const MAX_COORD: f64 = 1.0e7;
/// Recursion depth past which a range stays as its original lines.
const MAX_DEPTH: u32 = 24;
/// Chords per cubic when measuring the curve against the polyline.
const FLATTEN: usize = 48;
/// Rounding in the cosine of a turn of exactly 30 degrees, which stays a corner.
const CORNER_SLACK: f64 = 1e-12;
/// Newton passes before a range is split.
const NEWTON_PASSES: usize = 4;

/// A point on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pt {
    pub x: f64,
    pub y: f64,
}

impl Pt {
    pub(crate) const fn new(x: f64, y: f64) -> Self {
        Pt { x, y }
    }

    fn add(self, o: Pt) -> Pt {
        Pt::new(self.x + o.x, self.y + o.y)
    }

    fn sub(self, o: Pt) -> Pt {
        Pt::new(self.x - o.x, self.y - o.y)
    }

    fn scale(self, k: f64) -> Pt {
        Pt::new(self.x * k, self.y * k)
    }

    fn dot(self, o: Pt) -> f64 {
        self.x * o.x + self.y * o.y
    }

    pub(crate) fn distance(self, o: Pt) -> f64 {
        let d = self.sub(o);
        d.x.hypot(d.y)
    }

    /// The unit vector, or `None` for a zero or non-finite one.
    fn unit(self) -> Option<Pt> {
        let len = self.x.hypot(self.y);
        (len > 0.0 && len.is_finite()).then(|| self.scale(1.0 / len))
    }
}

/// One fitted piece, ending at polyline vertex `end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Piece {
    /// A straight segment.
    Line { end: usize },
    /// A cubic with these two control points.
    Curve { c1: Pt, c2: Pt, end: usize },
}

impl Piece {
    /// The polyline vertex this piece ends at.
    pub(crate) const fn end(self) -> usize {
        match self {
            Self::Line { end } | Self::Curve { end, .. } => end,
        }
    }
}

/// What a page may spend on fitting, in distance tests (one point against one chord).
#[derive(Debug)]
pub(crate) struct Work {
    left: Cell<u64>,
}

impl Work {
    pub(crate) fn new(units: u64) -> Self {
        Work { left: Cell::new(units) }
    }

    /// Spend `units`; false once the allowance is gone.
    fn spend(&self, units: u64) -> bool {
        let left = self.left.get();
        self.left.set(left.saturating_sub(units));
        left >= units
    }

    fn spent(&self) -> bool {
        self.left.get() == 0
    }
}

fn cubic_at(p: [Pt; 4], t: f64) -> Pt {
    let s = 1.0 - t;
    let (b0, b1, b2, b3) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
    p[0].scale(b0).add(p[1].scale(b1)).add(p[2].scale(b2)).add(p[3].scale(b3))
}

/// Squared distance from `p` to the segment `a`–`b`.
fn dist_sq_point_segment(p: Pt, a: Pt, b: Pt) -> f64 {
    let ab = b.sub(a);
    let len_sq = ab.dot(ab);
    let t = if len_sq > 0.0 { (p.sub(a).dot(ab) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
    let d = p.sub(a.add(ab.scale(t)));
    d.dot(d)
}

/// The largest distance either way between the polyline `poly` and the cubic `bez`: from each
/// vertex to the curve, and from the curve to the polyline, the curve taken as [`FLATTEN`]
/// chords. `None` when `work` runs out first.
pub(crate) fn deviation(poly: &[Pt], bez: [Pt; 4], work: &Work) -> Option<f64> {
    let cost = (poly.len() as u64).saturating_add(FLATTEN as u64 + 1).saturating_mul(FLATTEN as u64).saturating_mul(2);
    if !work.spend(cost) {
        return None;
    }
    let samples: Vec<Pt> = (0..=FLATTEN).map(|i| cubic_at(bez, i as f64 / FLATTEN as f64)).collect();
    let farthest = |from: &[Pt], to: &[Pt]| {
        from.iter()
            .map(|&p| to.windows(2).filter_map(|w| Some(dist_sq_point_segment(p, *w.first()?, *w.get(1)?))).fold(f64::INFINITY, f64::min))
            .fold(0.0, f64::max)
    };
    let worst = farthest(poly, &samples).max(farthest(&samples, poly));
    // The chords lie inside the curve by at most this much, which the measure above cannot see.
    let second = |a: Pt, b: Pt, c: Pt| c.sub(b.scale(2.0)).add(a).dot(c.sub(b.scale(2.0)).add(a)).sqrt();
    let [p0, p1, p2, p3] = bez;
    let sag = 6.0 * second(p0, p1, p2).max(second(p1, p2, p3)) / (8.0 * (FLATTEN * FLATTEN) as f64);
    // A non-finite measure is not a fit.
    Some(if worst.is_finite() && sag.is_finite() { worst.sqrt() + sag } else { f64::INFINITY })
}

/// The straight cubic from `a` to `b`.
pub(crate) fn straight(a: Pt, b: Pt) -> [Pt; 4] {
    let third = b.sub(a).scale(1.0 / 3.0);
    [a, a.add(third), b.sub(third), b]
}

/// Whether the turn at `b` between `a` and `c` is a corner: its cosine at most `corner_cos`, with
/// room for the rounding in a turn of exactly that size.
fn is_corner(a: Pt, b: Pt, c: Pt, corner_cos: f64) -> bool {
    match (b.sub(a).unit(), c.sub(b).unit()) {
        (Some(i), Some(o)) => i.dot(o) <= corner_cos + CORNER_SLACK,
        _ => true,
    }
}

/// Fit `points` (no two consecutive equal, at least two) with pieces whose deviation from their
/// stretch of the polyline is at most `tol`. Each corner sharper than `corner_cos` (the cosine
/// of the turn) starts a fresh fit, so it stays a corner. What `work` cannot pay for stays
/// straight segments.
pub(crate) fn fit(points: &[Pt], tol: f64, corner_cos: f64, work: &Work) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut start = 0;
    for k in 1..points.len() {
        let corner = match (points.get(k - 1), points.get(k), points.get(k + 1)) {
            (Some(&a), Some(&b), Some(&c)) => is_corner(a, b, c, corner_cos),
            _ => true,
        };
        if corner {
            fit_piece(points, start, k, tol, work, &mut out);
            start = k;
        }
    }
    out
}

/// The direction a curve leaves `a` in, towards `b` then `c`: the slope at `a` of the parabola
/// through the three (parameters by chord length), which follows a curve's own end tangent far
/// more closely than the first chord does. The first chord when there is no third point or the
/// parabola is degenerate.
fn leaving(a: Pt, b: Pt, c: Option<Pt>) -> Option<Pt> {
    let chord = b.sub(a).unit()?;
    let Some(c) = c else { return Some(chord) };
    let (h1, h2) = (b.distance(a), c.distance(b));
    let (wa, wb, wc) = (-(2.0 * h1 + h2) / (h1 * (h1 + h2)), (h1 + h2) / (h1 * h2), -h1 / (h2 * (h1 + h2)));
    let slope = a.scale(wa).add(b.scale(wb)).add(c.scale(wc));
    // A parabola that turns back on itself is no tangent.
    slope.unit().filter(|t| t.dot(chord) > 0.5).or(Some(chord))
}

/// Fit the corner-free stretch `first..=last`.
fn fit_piece(points: &[Pt], first: usize, last: usize, tol: f64, work: &Work, out: &mut Vec<Piece>) {
    let at = |i: usize| points.get(i).copied();
    let third = |i: Option<usize>| i.filter(|i| (first..=last).contains(i)).and_then(at);
    let tangents = match (at(first), at(first + 1), at(last.wrapping_sub(1)), at(last)) {
        (Some(a), Some(b), Some(c), Some(d)) => leaving(a, b, third(Some(first + 2))).zip(leaving(d, c, third(last.checked_sub(2)))),
        _ => None,
    };
    match tangents {
        Some((t1, t2)) => Fitter { points, tol, work }.range(first, last, t1, t2, 0, out),
        None => out.extend((first + 1..=last).map(|end| Piece::Line { end })),
    }
}

struct Fitter<'a> {
    points: &'a [Pt],
    tol: f64,
    work: &'a Work,
}

impl Fitter<'_> {
    fn at(&self, i: usize) -> Pt {
        self.points.get(i).copied().unwrap_or(Pt::new(0.0, 0.0))
    }

    fn lines(first: usize, last: usize, out: &mut Vec<Piece>) {
        out.extend((first + 1..=last).map(|end| Piece::Line { end }));
    }

    fn fits(&self, first: usize, last: usize, bez: [Pt; 4]) -> bool {
        let stretch = self.points.get(first..=last).unwrap_or(&[]);
        deviation(stretch, bez, self.work).is_some_and(|d| d <= self.tol)
    }

    fn range(&self, first: usize, last: usize, t1: Pt, t2: Pt, depth: u32, out: &mut Vec<Piece>) {
        if last <= first + 1 || self.fits(first, last, straight(self.at(first), self.at(last))) {
            out.push(Piece::Line { end: last });
            return;
        }
        if self.work.spent() {
            Self::lines(first, last, out);
            return;
        }
        let mut u = self.chord_params(first, last);
        let mut bez = self.generate(first, last, &u, t1, t2);
        let (mut err, mut split) = self.max_error(first, last, &bez, &u);
        for pass in 0..=NEWTON_PASSES {
            if err <= self.tol && self.fits(first, last, bez) {
                out.push(Piece::Curve { c1: bez[1], c2: bez[2], end: last });
                return;
            }
            if err > 4.0 * self.tol || pass == NEWTON_PASSES || self.work.spent() {
                break;
            }
            u = self.reparameterise(first, &bez, &u);
            bez = self.generate(first, last, &u, t1, t2);
            (err, split) = self.max_error(first, last, &bez, &u);
        }
        if depth >= MAX_DEPTH || self.work.spent() {
            Self::lines(first, last, out);
            return;
        }
        let split = split.clamp(first + 1, last - 1);
        let centre = self.at(split - 1).sub(self.at(split + 1)).unit().or_else(|| self.at(split - 1).sub(self.at(split)).unit()).unwrap_or(t2);
        self.range(first, split, t1, centre, depth + 1, out);
        self.range(split, last, centre.scale(-1.0), t2, depth + 1, out);
    }

    /// Chord-length parameters of `first..=last`, from 0 to 1.
    fn chord_params(&self, first: usize, last: usize) -> Vec<f64> {
        let mut u = vec![0.0];
        let mut total = 0.0;
        for i in first + 1..=last {
            total += self.at(i).distance(self.at(i - 1));
            u.push(total);
        }
        if total > 0.0 {
            u.iter_mut().for_each(|v| *v /= total);
        }
        u
    }

    /// The least-squares cubic with end tangents `t1` and `t2` (Schneider's `GenerateBezier`),
    /// falling back to a third of the chord when the solve is degenerate.
    fn generate(&self, first: usize, last: usize, u: &[f64], t1: Pt, t2: Pt) -> [Pt; 4] {
        self.work.spend(u.len() as u64);
        let (p0, p3) = (self.at(first), self.at(last));
        let (mut c00, mut c01, mut c11, mut x0, mut x1) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (k, &t) in u.iter().enumerate() {
            let s = 1.0 - t;
            let (b0, b1, b2, b3) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
            let a0 = t1.scale(b1);
            let a1 = t2.scale(b2);
            c00 += a0.dot(a0);
            c01 += a0.dot(a1);
            c11 += a1.dot(a1);
            let base = p0.scale(b0 + b1).add(p3.scale(b2 + b3));
            let tmp = self.at(first + k).sub(base);
            x0 += a0.dot(tmp);
            x1 += a1.dot(tmp);
        }
        let det = c00 * c11 - c01 * c01;
        let (mut al, mut ar) = if det.abs() > f64::EPSILON { ((x0 * c11 - x1 * c01) / det, (c00 * x1 - c01 * x0) / det) } else { (0.0, 0.0) };
        let chord = p0.distance(p3);
        if !(al.is_finite() && ar.is_finite()) || al < 1e-6 * chord || ar < 1e-6 * chord {
            (al, ar) = (chord / 3.0, chord / 3.0);
        }
        [p0, p0.add(t1.scale(al)), p3.add(t2.scale(ar)), p3]
    }

    /// The largest distance from a vertex to the curve at its parameter, and the vertex where
    /// it falls.
    fn max_error(&self, first: usize, last: usize, bez: &[Pt; 4], u: &[f64]) -> (f64, usize) {
        self.work.spend(u.len() as u64);
        let mut worst = (0.0, usize::midpoint(first, last));
        for (k, &t) in u.iter().enumerate().take(u.len().saturating_sub(1)).skip(1) {
            let d = cubic_at(*bez, t).distance(self.at(first + k));
            if d > worst.0 {
                worst = (d, first + k);
            }
        }
        worst
    }

    /// One Newton step per parameter towards the curve's nearest point.
    fn reparameterise(&self, first: usize, bez: &[Pt; 4], u: &[f64]) -> Vec<f64> {
        self.work.spend(u.len() as u64);
        let [p0, p1, p2, p3] = *bez;
        let d1 = [p1.sub(p0).scale(3.0), p2.sub(p1).scale(3.0), p3.sub(p2).scale(3.0)];
        let d2 = [d1[1].sub(d1[0]).scale(2.0), d1[2].sub(d1[1]).scale(2.0)];
        u.iter()
            .enumerate()
            .map(|(k, &t)| {
                let s = 1.0 - t;
                let q = cubic_at(*bez, t);
                let q1 = d1[0].scale(s * s).add(d1[1].scale(2.0 * s * t)).add(d1[2].scale(t * t));
                let q2 = d2[0].scale(s).add(d2[1].scale(t));
                let diff = q.sub(self.at(first + k));
                let den = q1.dot(q1) + diff.dot(q2);
                let step = diff.dot(q1) / den;
                if den.abs() > f64::EPSILON && step.is_finite() { (t - step).clamp(0.0, 1.0) } else { t }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORNER: f64 = 0.866_025_403_784_438_6;

    fn arc(n: usize, radius: f64, sweep: f64) -> Vec<Pt> {
        (0..=n)
            .map(|i| {
                let a = sweep * i as f64 / n as f64;
                Pt::new(radius * a.cos(), radius * a.sin())
            })
            .collect()
    }

    #[test]
    fn a_quarter_circle_of_forty_chords_is_one_cubic() {
        let pts = arc(40, 100.0, std::f64::consts::FRAC_PI_2);
        let pieces = fit(&pts, 0.25, CORNER, &Work::new(100_000_000));
        assert!(matches!(pieces.as_slice(), [Piece::Curve { end: 40, .. }]), "{pieces:?}");
    }

    #[test]
    fn a_turn_of_exactly_thirty_degrees_is_a_corner() {
        let t = std::f64::consts::FRAC_PI_6;
        let d = |x: f64| Pt::new(x.cos(), x.sin());
        for k in 0..5000 {
            let a = f64::from(k) * 0.0731;
            let (l1, l2) = (1.0 + f64::from(k % 7), 1.0 + f64::from(k % 5));
            let b = d(a).scale(l1);
            let c = b.add(d(a + t).scale(l2));
            assert!(is_corner(Pt::new(0.0, 0.0), b, c, CORNER), "turn {k}");
        }
    }

    #[test]
    fn the_deviation_counts_how_far_the_chords_lie_inside_the_curve() {
        let k = 0.552_284_749_8 * 1000.0;
        let bez = [Pt::new(1000.0, 0.0), Pt::new(1000.0, k), Pt::new(k, 1000.0), Pt::new(0.0, 1000.0)];
        let on = |i: f64| cubic_at(bez, i / FLATTEN as f64);
        let mut poly: Vec<Pt> = (0..=20).map(|i| on(f64::from(i))).collect();
        // A vertex d inside the chord from sample 20 to 21, at its middle.
        let (a, b) = (on(20.0), on(21.0));
        let mid = a.add(b).scale(0.5);
        let inward = Pt::new(-mid.x, -mid.y).unit().unwrap_or(mid);
        poly.push(mid.add(inward.scale(0.3)));
        poly.extend((21..=FLATTEN).map(|i| on(i as f64)));
        let measured = deviation(&poly, bez, &Work::new(100_000_000)).unwrap_or(f64::NAN);
        // The vertex is about 0.3 inside the chords and so 0.3 plus the sag inside the curve.
        assert!(measured >= 0.3 + 0.12, "{measured}");
    }

    #[test]
    fn a_straight_run_is_one_line() {
        let pts: Vec<Pt> = (0..=10).map(|i| Pt::new(f64::from(i), 2.0 * f64::from(i))).collect();
        assert_eq!(fit(&pts, 0.01, CORNER, &Work::new(1_000_000)), [Piece::Line { end: 10 }]);
    }

    #[test]
    fn a_right_angle_stays_a_corner() {
        let mut pts: Vec<Pt> = (0..=8).map(|i| Pt::new(f64::from(i), 0.0)).collect();
        pts.extend((1..=8).map(|i| Pt::new(8.0, f64::from(i))));
        let pieces = fit(&pts, 0.01, CORNER, &Work::new(1_000_000));
        assert!(pieces.iter().any(|p| p.end() == 8), "the corner vertex ends a piece: {pieces:?}");
    }

    #[test]
    fn a_spent_allowance_leaves_straight_segments() {
        let pts = arc(40, 100.0, std::f64::consts::FRAC_PI_2);
        let pieces = fit(&pts, 0.05, CORNER, &Work::new(0));
        assert!(pieces.iter().all(|p| matches!(p, Piece::Line { .. })), "{pieces:?}");
        assert_eq!(pieces.last().map(|p| p.end()), Some(40));
    }

    #[test]
    fn a_zigzag_terminates_within_the_allowance() {
        let pts: Vec<Pt> = (0..4000).map(|i| Pt::new(f64::from(i), if i % 2 == 0 { 0.0 } else { 3.0 })).collect();
        let pieces = fit(&pts, 0.01, CORNER, &Work::new(20_000_000));
        assert_eq!(pieces.last().map(|p| p.end()), Some(3999));
    }
}
