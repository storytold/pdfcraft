// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! A page subpath as the fewest DXF entities that draw it: a closed run of four circular
//! cubics is a CIRCLE, a circular cubic an ARC, another cubic a SPLINE (or, where the version
//! has no SPLINE, chords), and each run of straight segments one LWPOLYLINE.

use craft_dxf::model::{EntityKind, LwPolyline, LwVertex, Spline};

use super::DxfOutcome;

/// A point in display space, in PDF points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pt {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

/// One piece of a subpath, from the end of the piece before it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Seg {
    Line(Pt),
    Cubic(Pt, Pt, Pt),
}

/// A subpath: a start, its pieces, and whether it closes back to the start.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Subpath {
    pub(crate) start: Pt,
    pub(crate) segs: Vec<Seg>,
    pub(crate) closed: bool,
}

/// Where display space lands in the drawing.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement {
    /// Scale from PDF points to drawing units.
    pub(crate) scale: f64,
    /// Where display space's origin lands, in drawing units.
    pub(crate) origin: [f64; 2],
}

impl Placement {
    pub(crate) fn at(&self, p: Pt) -> [f64; 2] {
        let [x, y] = self.origin;
        [p.x * self.scale + x, p.y * self.scale + y]
    }

    pub(crate) fn finite(&self, p: Pt) -> bool {
        self.at(p).iter().all(|v| v.is_finite())
    }

    fn at3(&self, p: Pt) -> [f64; 3] {
        let [x, y] = self.at(p);
        [x, y, 0.0]
    }

    /// Whether a circle or arc about `c` of radius `r` is finite in the drawing.
    fn finite_arc(&self, c: Pt, r: f64) -> bool {
        self.finite(c) && (r * self.scale).is_finite()
    }
}

/// How a subpath is turned into entities.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fit {
    pub(crate) placed: Placement,
    pub(crate) fit_arcs: bool,
    /// Largest distance (PDF points) a curve may stray from the arc or chords that replace it,
    /// and an open subpath end from its start and still be written closed.
    pub(crate) tolerance: f64,
    /// The version writes SPLINE; without it a cubic that is not an arc becomes chords.
    pub(crate) splines: bool,
}

/// Samples (plus the start) along a cubic when testing it against a circle.
const ARC_SAMPLES: u32 = 10;

/// The entities written so far, their counts, and the points left for more.
#[derive(Debug)]
pub(crate) struct Out {
    pub(crate) kinds: Vec<EntityKind>,
    pub(crate) outcome: DxfOutcome,
    /// Points written: vertices, centres and control points, and one more for each entity.
    points: usize,
    max_points: usize,
    /// The point cap was reached: nothing more is written.
    pub(crate) full: bool,
}

impl Out {
    pub(crate) fn new(outcome: DxfOutcome, max_points: usize) -> Self {
        Self { kinds: Vec::new(), outcome, points: 0, max_points, full: false }
    }

    /// Whether an entity of `points` points still fits under the cap. When it does not, the
    /// output is full and marked truncated.
    fn room(&mut self, points: usize) -> bool {
        let total = self.points.saturating_add(points).saturating_add(1);
        if self.full || total > self.max_points {
            self.full = true;
            self.outcome.truncated = true;
            return false;
        }
        self.points = total;
        true
    }

    /// `kind`, of `points` points, unless the output is full.
    fn push(&mut self, kind: EntityKind, points: usize) -> bool {
        let fits = self.room(points);
        if fits {
            self.kinds.push(kind);
        }
        fits
    }
}

/// The entities of one subpath, appended to `out`.
pub(crate) fn subpath(sp: &Subpath, fit: &Fit, out: &mut Out) {
    if sp.segs.is_empty() || out.full {
        return;
    }
    if fit.fit_arcs
        && let Some((c, r)) = circle_fit(sp, fit.tolerance).filter(|(c, r)| fit.placed.finite_arc(*c, *r))
    {
        if out.push(EntityKind::Circle { center: fit.placed.at3(c), radius: r * fit.placed.scale }, 1) {
            out.outcome.circles = out.outcome.circles.saturating_add(1);
        }
        return;
    }
    let mut run = vec![sp.start];
    let mut at = sp.start;
    // A curve written as its own entity splits the subpath: the last run no longer starts at
    // the subpath's start, so the closing edge is drawn to it instead of by the close flag.
    let mut split = false;
    for seg in &sp.segs {
        match *seg {
            Seg::Line(to) => run.push(to),
            Seg::Cubic(c1, c2, to) => split |= curve([at, c1, c2, to], fit, &mut run, out),
        }
        if out.full {
            return;
        }
        at = end_of(*seg);
    }
    if split {
        if sp.closed && run.last() != Some(&sp.start) {
            run.push(sp.start);
        }
        flush(&mut run, false, &fit.placed, out);
    } else {
        let closed = close_run(&mut run, sp.closed, fit.tolerance);
        flush(&mut run, closed, &fit.placed, out);
    }
}

/// Whether the straight run of a whole subpath, `closed` or not by the path itself, is written
/// closed. An open run that ends within `tol` of its start is, if it encloses something: a line
/// drawn out and back stays open. A last point that repeats the first is dropped, as the close
/// flag draws the edge to it.
fn close_run(run: &mut Vec<Pt>, closed: bool, tol: f64) -> bool {
    let (Some(&first), Some(&last)) = (run.first(), run.last()) else { return closed };
    let ends = if closed { first == last } else { dist(first, last) <= tol && encloses(run, first, tol) };
    // Three points left are the fewest a closed polyline needs.
    if !ends || run.len() < 4 {
        return closed;
    }
    run.pop();
    true
}

/// Whether some point of `run` is more than `tol` off the line from `first` to the point
/// farthest from it.
fn encloses(run: &[Pt], first: Pt, tol: f64) -> bool {
    let far = run.iter().copied().max_by(|a, b| dist(*a, first).total_cmp(&dist(*b, first))).unwrap_or(first);
    let (along, length) = (sub(far, first), dist(far, first));
    run.iter().any(|p| cross(along, sub(*p, first)).abs() > tol * length)
}

fn end_of(seg: Seg) -> Pt {
    match seg {
        Seg::Line(to) | Seg::Cubic(_, _, to) => to,
    }
}

/// One cubic: an ARC or SPLINE of its own (ending the straight run before it), or chords added
/// to the run. `true` when it was written as its own entity.
fn curve(q: [Pt; 4], fit: &Fit, run: &mut Vec<Pt>, out: &mut Out) -> bool {
    let arc = if fit.fit_arcs { arc_fit(q, fit.tolerance) } else { None };
    // A shallow arc's centre can lie far outside its points: an arc that does not scale to
    // finite numbers is written as a spline or chords instead.
    let arc = arc.filter(|(c, r, ..)| fit.placed.finite_arc(*c, *r));
    if let Some((c, r, a0, a1)) = arc {
        flush(run, false, &fit.placed, out);
        let arc = EntityKind::Arc { center: fit.placed.at3(c), radius: r * fit.placed.scale, start_angle: a0, end_angle: a1 };
        if !out.push(arc, 1) {
            return true;
        }
        out.outcome.arcs = out.outcome.arcs.saturating_add(1);
    } else if fit.splines {
        flush(run, false, &fit.placed, out);
        if !out.push(EntityKind::Spline(spline(q, &fit.placed)), 4) {
            return true;
        }
        out.outcome.splines = out.outcome.splines.saturating_add(1);
    } else {
        // `flush` left the run empty or `run` ends at q[0]: the chords continue it.
        if run.is_empty() {
            run.push(q[0]);
        }
        // The run is written as one polyline. When the chords the tolerance needs would take
        // it past the cap, the run so far, which fits, is written and the output ends there:
        // the tolerance is never loosened to fit.
        let room = out.max_points.saturating_sub(out.points).saturating_sub(run.len()).saturating_sub(1);
        let Some(chords) = flatten(q, fit.tolerance, room) else {
            flush(run, false, &fit.placed, out);
            out.full = true;
            out.outcome.truncated = true;
            return false;
        };
        run.extend(chords);
        out.outcome.splines_flattened = out.outcome.splines_flattened.saturating_add(1);
        return false;
    }
    run.push(q[3]);
    true
}

/// A straight run of at least two points as one LWPOLYLINE, closed by its flag (the first
/// point is not repeated). The run is emptied either way.
fn flush(run: &mut Vec<Pt>, closed: bool, placed: &Placement, out: &mut Out) {
    if run.len() >= 2 && out.room(run.len()) {
        let vertices = run
            .iter()
            .map(|p| {
                let [x, y] = placed.at(*p);
                LwVertex { x, y, ..LwVertex::default() }
            })
            .collect();
        out.kinds.push(EntityKind::LwPolyline(LwPolyline { vertices, closed, plinegen: false, const_width: 0.0, elevation: 0.0 }));
        out.outcome.polylines = out.outcome.polylines.saturating_add(1);
    }
    run.clear();
}

/// A cubic Bézier as the degree-3 NURBS it is: its four control points on a clamped knot
/// vector, so nothing is lost.
fn spline(q: [Pt; 4], placed: &Placement) -> Spline {
    Spline {
        degree: 3,
        flags: 8,
        knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        control: q.iter().map(|p| placed.at3(*p)).collect(),
        weights: Vec::new(),
        fit: Vec::new(),
        start_tangent: None,
        end_tangent: None,
        fit_tolerance: 0.0,
    }
}

/// The cubic's points at `t = 1/n … 1`, `n` from Wang's bound so the chords stay within
/// `tol`; `None` when that takes more than `max` points, or `tol` is not above zero.
pub(crate) fn flatten(q: [Pt; 4], tol: f64, max: usize) -> Option<Vec<Pt>> {
    if tol.is_nan() || tol <= 0.0 {
        return None;
    }
    let dd = |a: Pt, b: Pt, c: Pt| (a.x - 2.0 * b.x + c.x).hypot(a.y - 2.0 * b.y + c.y);
    // Each bound is checked on its own: `f64::max` would hide a NaN behind the other value.
    let (m0, m1) = (dd(q[0], q[1], q[2]), dd(q[1], q[2], q[3]));
    let raw = (0.75 * m0.max(m1) / tol).sqrt().ceil();
    if !(m0.is_finite() && m1.is_finite() && raw.is_finite()) {
        return None;
    }
    let need = raw.max(1.0);
    let max = u32::try_from(max).unwrap_or(u32::MAX);
    // A whole number from 1 to `max`, so the cast is exact.
    if need > f64::from(max) {
        return None;
    }
    let n = need as u32;
    Some((1..=n).map(|i| cubic_at(q, f64::from(i) / f64::from(n))).collect())
}

/// The cubic read as a circular arc: `(centre, radius, start°, end°)`, counter-clockwise as
/// DXF draws an ARC. `None` when any sample strays more than `tol` from the circle.
pub(crate) fn arc_fit(q: [Pt; 4], tol: f64) -> Option<(Pt, f64, f64, f64)> {
    let centre = normals_meet(q)?;
    let r = dist(centre, q[0]);
    if !r.is_finite() || r <= f64::EPSILON || (dist(centre, q[3]) - r).abs() > tol {
        return None;
    }
    // The samples catch a curve that only touches the circle at its ends.
    for i in 1..ARC_SAMPLES {
        let p = cubic_at(q, f64::from(i) / f64::from(ARC_SAMPLES));
        if (dist(centre, p) - r).abs() > tol {
            return None;
        }
    }
    let angle = |p: Pt| (p.y - centre.y).atan2(p.x - centre.x).to_degrees().rem_euclid(360.0);
    let (a0, a1) = (angle(q[0]), angle(q[3]));
    // The curve must go one way round, and the arc DXF would draw between the two end angles
    // must be the swept one, not the rest of the circle.
    let sweep = signed_sweep(q, centre)?;
    let drawn = if sweep >= 0.0 { (a1 - a0).rem_euclid(360.0) } else { (a0 - a1).rem_euclid(360.0) };
    if (drawn - sweep.abs()).abs() > 1.0 {
        return None;
    }
    // A clockwise arc is the same arc drawn from its end: in the drawn order DXF would draw the
    // rest of the circle instead.
    Some(if sweep >= 0.0 { (centre, r, a0, a1) } else { (centre, r, a1, a0) })
}

/// The angle the cubic sweeps about `centre`, counter-clockwise positive, summed over its
/// samples. `None` when it doubles back or a step is half a turn or more.
fn signed_sweep(q: [Pt; 4], centre: Pt) -> Option<f64> {
    let at = |t: f64| {
        let p = cubic_at(q, t);
        (p.y - centre.y).atan2(p.x - centre.x).to_degrees()
    };
    let mut prev = at(0.0);
    let mut steps = Vec::with_capacity(ARC_SAMPLES as usize);
    for i in 1..=ARC_SAMPLES {
        let a = at(f64::from(i) / f64::from(ARC_SAMPLES));
        let step = (a - prev + 180.0).rem_euclid(360.0) - 180.0;
        if !step.is_finite() || step.abs() >= 180.0 {
            return None;
        }
        steps.push(step);
        prev = a;
    }
    let total: f64 = steps.iter().sum();
    let one_way = steps.iter().all(|s| s * total.signum() >= -1e-9);
    (one_way && total != 0.0).then_some(total)
}

/// A subpath of circular cubics that share one centre and radius and end on their start (a
/// circle is whole then, closed by the path or not), as `(centre, radius)`.
fn circle_fit(sp: &Subpath, tol: f64) -> Option<(Pt, f64)> {
    let mut at = sp.start;
    let mut circle: Option<(Pt, f64)> = None;
    let mut sweep = 0.0;
    for seg in &sp.segs {
        let Seg::Cubic(c1, c2, to) = *seg else { return None };
        let q = [at, c1, c2, to];
        let (c, r, _, _) = arc_fit(q, tol)?;
        match circle {
            None => circle = Some((c, r)),
            // A rounded rectangle has four arcs too, about four centres.
            Some((pc, pr)) if dist(pc, c) > tol || (pr - r).abs() > tol => return None,
            Some(_) => {}
        }
        // Signed, so arcs that turn back (out and back over a quarter) cancel, not add up.
        sweep += signed_sweep(q, c)?;
        at = to;
    }
    // The arcs go once round, either way, ending where they began.
    let round = (sweep.abs() - 360.0).abs() <= 1.0;
    circle.filter(|_| round && dist(at, sp.start) <= tol)
}

fn sub(a: Pt, b: Pt) -> Pt {
    Pt { x: a.x - b.x, y: a.y - b.y }
}

fn cross(a: Pt, b: Pt) -> f64 {
    a.x * b.y - a.y * b.x
}

fn dist(a: Pt, b: Pt) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn cubic_at(q: [Pt; 4], t: f64) -> Pt {
    let u = 1.0 - t;
    let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    Pt { x: a * q[0].x + b * q[1].x + c * q[2].x + d * q[3].x, y: a * q[0].y + b * q[1].y + c * q[2].y + d * q[3].y }
}

/// Where the normals at the cubic's two ends meet: the centre of the circle with those
/// tangents. The tangent at a control point that coincides with its end is the next one's.
fn normals_meet(q: [Pt; 4]) -> Option<Pt> {
    let d1 = if dist(q[1], q[0]) > f64::EPSILON { sub(q[1], q[0]) } else { sub(q[2], q[0]) };
    let d2 = if dist(q[3], q[2]) > f64::EPSILON { sub(q[3], q[2]) } else { sub(q[3], q[1]) };
    let det = cross(d1, d2);
    let scale = (d1.x.hypot(d1.y) * d2.x.hypot(d2.y)).max(f64::MIN_POSITIVE);
    // Parallel tangents: a straight curve, or a half circle or more, which one cubic can't
    // draw to any useful tolerance.
    let ratio = det.abs() / scale;
    if ratio.is_nan() || ratio <= 1e-9 {
        return None;
    }
    let k1 = d1.x * q[0].x + d1.y * q[0].y;
    let k2 = d2.x * q[3].x + d2.y * q[3].y;
    let p = Pt { x: (k1 * d2.y - d1.y * k2) / det, y: (d1.x * k2 - k1 * d2.x) / det };
    (p.x.is_finite() && p.y.is_finite()).then_some(p)
}
