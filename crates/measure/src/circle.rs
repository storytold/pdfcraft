//! Radius and diameter from points picked on a circle: a best-fit circle (Taubin's algebraic fit,
//! refined geometrically), written as a line dimension along a radius or a diameter so any viewer
//! that reads the line's `/Measure` shows the same value (ISO 32000-2 §12.5.6.7, §12.9).
use crate::{Kind, MAX_COORD, Point, Reading, Result, Scale, distance, format_value, invalid};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use serde::Serialize;

/// Newton steps for the root of Taubin's characteristic cubic.
const NEWTON_ITERS: usize = 40;
/// Gauss-Newton steps of the geometric refinement.
const REFINE_ITERS: usize = 20;
const MIN_POINTS: usize = 3;
/// How far a saved leader's ends may sit from the ones its points fit, in user units, and still be
/// read as that radius or diameter.
const LEADER_TOLERANCE: f64 = 1e-3;
/// A determinant this small next to the size of its terms is singular: the points lie on one line
/// to within rounding, whatever their scale.
const SINGULAR: f64 = 1e-12;

#[cfg(test)]
thread_local! {
    /// Circle fits run on this thread.
    pub(crate) static FITS_RUN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The work [`fit`] is charged for `n` points by a listing: an upper bound on its passes over them.
pub(crate) fn fit_work(n: usize) -> usize {
    n.saturating_mul(NEWTON_ITERS + REFINE_ITERS)
}

/// A best-fit circle in PDF user space.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Circle {
    pub center: Point,
    pub radius: f64,
    /// Root-mean-square distance of the points from the circle, in user units.
    pub residual: f64,
}

/// The circle through `points`, or `None` for fewer than three finite points, points on one line,
/// or a circle that does not fit within the coordinate bound (its centre plus or minus its
/// radius). Non-finite points are skipped.
pub fn fit(points: &[Point]) -> Option<Circle> {
    #[cfg(test)]
    FITS_RUN.with(|n| n.set(n.get() + 1));
    let (center, radius) = taubin(points)?;
    let base = Circle { center, radius, residual: rms(points, center, radius)? };
    let best = match refine(points, center, radius).and_then(|(center, radius)| Some((center, radius, rms(points, center, radius)?))) {
        Some((center, radius, residual)) if residual <= base.residual => Circle { center, radius, residual },
        _ => base,
    };
    within_bounds(&best).then_some(best)
}

/// Whether the whole circle, and so any radius or diameter drawn on it, lies within the bound.
fn within_bounds(c: &Circle) -> bool {
    let [x, y] = c.center;
    [x - c.radius, x + c.radius, y - c.radius, y + c.radius].iter().all(|v| v.is_finite() && v.abs() <= MAX_COORD)
}

fn finite(points: &[Point]) -> impl Iterator<Item = &Point> {
    points.iter().filter(|p| p[0].is_finite() && p[1].is_finite())
}

/// Second and third moments of the points about their centroid.
#[derive(Clone, Copy)]
struct Moments {
    mean: Point,
    uu: f64,
    vv: f64,
    uv: f64,
    uz: f64,
    vz: f64,
    zz: f64,
}

fn moments(points: &[Point]) -> Option<Moments> {
    let (mut n, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for p in finite(points) {
        n += 1.0;
        sx += p[0];
        sy += p[1];
    }
    if n < MIN_POINTS as f64 {
        return None;
    }
    let mean = [sx / n, sy / n];
    let mut m = Moments { mean, uu: 0.0, vv: 0.0, uv: 0.0, uz: 0.0, vz: 0.0, zz: 0.0 };
    for p in finite(points) {
        let (u, v) = (p[0] - mean[0], p[1] - mean[1]);
        let z = u * u + v * v;
        m.uu += u * u;
        m.vv += v * v;
        m.uv += u * v;
        m.uz += u * z;
        m.vz += v * z;
        m.zz += z * z;
    }
    let m = Moments { uu: m.uu / n, vv: m.vv / n, uv: m.uv / n, uz: m.uz / n, vz: m.vz / n, zz: m.zz / n, ..m };
    [m.mean[0], m.mean[1], m.uu, m.vv, m.uv, m.uz, m.vz, m.zz].iter().all(|v| v.is_finite()).then_some(m)
}

/// Taubin's fit in Chernov's closed form: Newton's method from zero on the characteristic cubic,
/// then the centre from the 2×2 system.
fn taubin(points: &[Point]) -> Option<(Point, f64)> {
    let m = moments(points)?;
    let mz = m.uu + m.vv;
    let cov = m.uu * m.vv - m.uv * m.uv;
    let var_z = m.zz - mz * mz;
    let a3 = 4.0 * mz;
    let a2 = -3.0 * mz * mz - m.zz;
    let a1 = var_z * mz + 4.0 * cov * mz - m.uz * m.uz - m.vz * m.vz;
    let a0 = m.uz * (m.uz * m.vv - m.vz * m.uv) + m.vz * (m.vz * m.uu - m.uz * m.uv) - var_z * cov;
    let (mut x, mut y) = (0.0f64, a0);
    for _ in 0..NEWTON_ITERS {
        let dy = a1 + x * (2.0 * a2 + x * 3.0 * a3);
        if dy == 0.0 || !dy.is_finite() {
            break;
        }
        let next = x - y / dy;
        if !next.is_finite() {
            return None;
        }
        if (next - x).abs() < f64::EPSILON * (1.0 + next.abs()) {
            x = next;
            break;
        }
        let y_next = a0 + next * (a1 + next * (a2 + next * a3));
        if y_next.abs() > y.abs() {
            break;
        }
        (x, y) = (next, y_next);
    }
    let det = x * x - x * mz + cov;
    if !det.is_finite() || det.abs() <= SINGULAR * mz * mz {
        return None;
    }
    let uc = (m.uz * (m.vv - x) - m.vz * m.uv) / det / 2.0;
    let vc = (m.vz * (m.uu - x) - m.uz * m.uv) / det / 2.0;
    let radius = (uc * uc + vc * vc + mz).sqrt();
    let center = [uc + m.mean[0], vc + m.mean[1]];
    (center[0].is_finite() && center[1].is_finite() && radius.is_finite()).then_some((center, radius))
}

/// A symmetric 3×3 system `a x = b`, entries named by row and column.
#[derive(Default)]
struct Normal {
    a00: f64,
    a01: f64,
    a02: f64,
    a11: f64,
    a12: f64,
    a22: f64,
    b: [f64; 3],
}

impl Normal {
    fn add(&mut self, j: [f64; 3], f: f64) {
        let [j0, j1, j2] = j;
        self.a00 += j0 * j0;
        self.a01 += j0 * j1;
        self.a02 += j0 * j2;
        self.a11 += j1 * j1;
        self.a12 += j1 * j2;
        self.a22 += j2 * j2;
        let [b0, b1, b2] = self.b;
        self.b = [b0 + j0 * f, b1 + j1 * f, b2 + j2 * f];
    }
    /// Cramer's rule, or `None` for a singular or overflowing system.
    fn solve(&self) -> Option<[f64; 3]> {
        let det3 = |c0: [f64; 3], c1: [f64; 3], c2: [f64; 3]| {
            c0[0] * (c1[1] * c2[2] - c2[1] * c1[2]) - c1[0] * (c0[1] * c2[2] - c2[1] * c0[2]) + c2[0] * (c0[1] * c1[2] - c1[1] * c0[2])
        };
        let c0 = [self.a00, self.a01, self.a02];
        let c1 = [self.a01, self.a11, self.a12];
        let c2 = [self.a02, self.a12, self.a22];
        let det = det3(c0, c1, c2);
        if !det.is_finite() || det.abs() <= SINGULAR * self.a00 * self.a11 * self.a22 {
            return None;
        }
        let x = [det3(self.b, c1, c2) / det, det3(c0, self.b, c2) / det, det3(c0, c1, self.b) / det];
        x.iter().all(|v| v.is_finite()).then_some(x)
    }
}

/// Gauss-Newton on the geometric distances from the circle, from the algebraic fit.
fn refine(points: &[Point], center: Point, radius: f64) -> Option<(Point, f64)> {
    let [mut cx, mut cy] = center;
    let mut r = radius;
    for _ in 0..REFINE_ITERS {
        let mut normal = Normal::default();
        let mut count = 0usize;
        for p in finite(points) {
            let (dx, dy) = (p[0] - cx, p[1] - cy);
            let d = dx.hypot(dy);
            if d <= f64::EPSILON {
                continue;
            }
            normal.add([-dx / d, -dy / d, -1.0], d - r);
            count += 1;
        }
        if count < MIN_POINTS {
            return None;
        }
        let [d0, d1, d2] = normal.solve()?;
        (cx, cy, r) = (cx - d0, cy - d1, r - d2);
        if !(cx.is_finite() && cy.is_finite() && r.is_finite()) {
            return None;
        }
        if d0.abs().max(d1.abs()).max(d2.abs()) < 1e-12 {
            break;
        }
    }
    (r >= 0.0).then_some(([cx, cy], r))
}

fn rms(points: &[Point], center: Point, radius: f64) -> Option<f64> {
    let (mut sum, mut n) = (0.0, 0usize);
    for p in finite(points) {
        let d = distance(*p, center) - radius;
        sum += d * d;
        n += 1;
    }
    let rms = (sum / n as f64).sqrt();
    (n >= MIN_POINTS && rms.is_finite()).then_some(rms)
}

pub(crate) fn is_circular(kind: Kind) -> bool {
    matches!(kind, Kind::Radius | Kind::Diameter)
}

/// The circle the points of a radius or diameter fit, or why they don't.
pub(crate) fn fit_or_err(points: &[Point]) -> Result<Circle> {
    fit(points).filter(|c| c.radius > 0.0).ok_or_else(|| invalid("a radius or diameter needs at least three points on a circle, not all on one line"))
}

/// The drawn line: centre to rim for a radius, rim to rim through the centre for a diameter, along
/// the +x axis of user space.
pub(crate) fn leader(kind: Kind, c: &Circle) -> (Point, Point) {
    let [x, y] = c.center;
    let rim = [x + c.radius, y];
    if kind == Kind::Diameter { ([x - c.radius, y], rim) } else { (c.center, rim) }
}

/// A radius or diameter reading. A circle measures in one unit only, so the scale's X and Y must
/// agree.
pub(crate) fn reading(kind: Kind, points: &[Point], scale: &Scale) -> Result<Reading> {
    if (scale.x - scale.y).abs() > 1e-9 * scale.x.abs().max(scale.y.abs()) {
        return Err(invalid("a radius or diameter needs the same scale along X and Y"));
    }
    let circle = fit_or_err(points)?;
    let factor = if kind == Kind::Diameter { 2.0 } else { 1.0 };
    let value = circle.radius * factor * scale.x * scale.distance_factor;
    if !value.is_finite() {
        return Err(invalid("measurement overflows its scale"));
    }
    let prefix = if kind == Kind::Diameter { "\u{d8} " } else { "R " };
    let label = format!("{prefix}{}", format_value(scale, value, false));
    Ok(Reading {
        kind,
        value,
        unit: scale.unit.clone(),
        label,
        delta_x: value,
        delta_y: 0.0,
        angle: 0.0,
        length: value,
        area: 0.0,
        circle: Some(circle),
    })
}

/// Circles one listing has fitted, by the indirect `/PCMeasurePoints` array: points shared by many
/// annotations are fitted once, failures included.
pub(crate) type Fits = std::collections::HashMap<ObjRef, Option<Circle>>;

/// The radius or diameter a saved line dimension is, read from its subject and the points it was
/// fitted to (`/PCMeasurePoints`), when its `/L` still runs where those points put it. A moved or
/// foreign line reads as a plain distance. Each fit run is charged to `work` before it runs, and
/// none runs once `work` would pass `limit`.
pub(crate) fn saved_kind(doc: &Document, d: &Dict, fits: &mut Fits, work: &mut usize, limit: usize) -> Option<Kind> {
    saved_circle(doc, d, fits, work, limit).map(|(kind, _)| kind)
}

/// [`saved_kind`] with the circle the points fit.
pub(crate) fn saved_circle(doc: &Document, d: &Dict, fits: &mut Fits, work: &mut usize, limit: usize) -> Option<(Kind, Circle)> {
    let subject = d.get(b"Subj").and_then(|o| doc.resolve(o).as_string().map(|s| s.to_text()))?;
    let kind = Kind::from_name(&subject).filter(|k| is_circular(*k))?;
    let raw = d.get(b"PCMeasurePoints")?;
    let circle = match raw.as_ref().and_then(|r| fits.get(&r).copied()) {
        Some(cached) => cached,
        None => {
            let held = doc.resolve(raw);
            let n = held.as_array().map_or(0, |a| a.len() / 2).min(crate::MAX_POINTS);
            *work = work.saturating_add(fit_work(n.max(1)));
            if *work > limit {
                return None;
            }
            let circle = points_of(doc, &held).and_then(|p| fit(&p));
            if let Some(r) = raw.as_ref() {
                fits.insert(r, circle);
            }
            circle
        }
    }?;
    let line = numbers(doc, d, b"L")?;
    let [from, to] = line.as_slice() else { return None };
    let (a, b) = leader(kind, &circle);
    (distance(a, *from) <= LEADER_TOLERANCE && distance(b, *to) <= LEADER_TOLERANCE).then_some((kind, circle))
}

fn numbers(doc: &Document, d: &Dict, key: &[u8]) -> Option<Vec<Point>> {
    points_of(doc, &doc.resolve(d.get(key)?))
}

/// The points of a flat number array, or `None` for an odd, oversized or non-numeric one.
fn points_of(doc: &Document, o: &Object) -> Option<Vec<Point>> {
    let a = o.as_array()?;
    if a.len() % 2 != 0 || a.len() > crate::MAX_POINTS * 2 {
        return None;
    }
    let v: Vec<f64> = a.iter().map(|n| doc.resolve(n).as_f64()).collect::<Option<_>>()?;
    Some(v.as_chunks::<2>().0.to_vec())
}

/// The picked points, flattened for `/PCMeasurePoints`.
pub(crate) fn points_object(points: &[Point]) -> Object {
    Object::Array(points.iter().flatten().copied().map(Object::Real).collect())
}

#[cfg(test)]
#[path = "circle_tests.rs"]
mod tests;
