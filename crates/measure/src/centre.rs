// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Centre lines and centre marks: drafting construction geometry drawn as annotations.
//!
//! Neither measures anything, so neither carries `/IT`, `/Measure` or a label: ISO 32000-2
//! §12.5.6.7 names only arrow and dimension line intents. A centre line is a plain Line whose
//! long-short dash is fitted to its length; a centre mark is an Ink cross (§12.5.6.13, one
//! `/InkList` array per stroke), optionally with four extension lines past the rim. Both are
//! recognised by the private key `/PCMeasureKind` (`/CentreLine`, `/CentreMark`).
use crate::{MAX_ANNOTATIONS, Point, Result, annot, check_points, distance, invalid};
use pdfcraft_annot::{LineEnding, Meta, NewAnnotation, Shape, Style};
use pdfcraft_cos::{Dict, Document, Object};
use serde::Serialize;

/// The private key that marks an annotation as centre geometry, and its values.
pub const KIND_KEY: &[u8] = crate::angle::KIND_KEY;
pub const LINE_KIND: &str = "CentreLine";
pub const MARK_KIND: &str = "CentreMark";
/// `/Contents`, the annotation's alternate description (§12.5.2).
const LINE_CONTENTS: &str = "Centre line";
const MARK_CONTENTS: &str = "Centre mark";

/// How far a centre line runs past the overlap of its two lines, in points (1/8 in). This,
/// the parallel tolerance and the mark size below are design defaults, not derived from any
/// viewer's output.
pub const DEFAULT_OVERSHOOT: f64 = 9.0;
/// Two lines within this many degrees are parallel. A judgement, so callers may change it.
pub const DEFAULT_PARALLEL_DEGREES: f64 = 0.5;
/// The lettering height a centre mark's size may be a fraction of, in points.
pub const DEFAULT_TEXT_HEIGHT: f64 = 10.0;
/// The stroke width of both kinds, in points.
pub const DEFAULT_WIDTH: f64 = 0.75;
/// Widest stroke, largest line-type scale and largest text height accepted, so every dash
/// run stays finite.
const MAX_WIDTH: f64 = 100.0;
const MAX_SCALE: f64 = 1000.0;
/// Most dashes one line-font extension line is cut into; a longer one is drawn solid.
const MAX_PIECES: usize = 512;
/// Shortest dash cycle drawn, in points; a finer one would read as a solid grey line.
pub const MIN_DASH_CYCLE: f64 = 1.0;

/// The drafting standard a centre line's dash follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Standard {
    #[default]
    Ansi,
    Iso,
}

impl Standard {
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "ansi" => Some(Self::Ansi),
            "iso" => Some(Self::Iso),
            _ => None,
        }
    }
    /// The nominal long-short-long centre-line dash, in points, for a line `width` wide at
    /// line-type `scale`. ANSI does not specify one; `ansi` is a 3/4 in long dash, then a 1/8 in
    /// gap, short dash and gap: the long dash six short dashes long, the shape of the usual CAD
    /// centre-line type. ISO: ISO 128 type 04 (long-dash-dot) proportions to the width,
    /// `[24w 3w w 3w]`, its 0.5w dot widened to w so it stays visible; the dot is not scaled.
    /// Neither is measured from any viewer's output. Empty (solid) for a width or scale that is
    /// not finite and positive.
    pub fn centre_dash(self, width: f64, scale: f64) -> Vec<f64> {
        if !(width.is_finite() && width > 0.0 && scale.is_finite() && scale > 0.0) {
            return Vec::new();
        }
        match self {
            Self::Ansi => [54.0, 9.0, 9.0, 9.0].iter().map(|r| r * scale).collect(),
            Self::Iso => vec![24.0 * width * scale, 3.0 * width * scale, width, 3.0 * width * scale],
        }
    }
}

/// How a dash pattern was laid along the line it was fitted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DashFit {
    /// Whole cycles fitted exactly.
    Nominal,
    /// Every run scaled by one factor so a long dash ends each end.
    Stretched,
    /// Too short for one cycle and a closing long dash, or for a cycle of the minimum length:
    /// drawn solid.
    SolidTooShort,
}

/// `nominal` fitted to `length`: a whole number of cycles plus a closing first run, every run
/// scaled by one factor, so the line starts and ends on its first (long) dash. An odd-length
/// pattern is doubled first, as §8.4.3.6 repeats it. Empty runs mean solid, as they are when the
/// fitted cycle would be shorter than `min_cycle`.
pub fn fit_dash(nominal: &[f64], length: f64, min_cycle: f64) -> (Vec<f64>, DashFit) {
    let Some(&first) = nominal.first() else { return (Vec::new(), DashFit::Nominal) };
    let runs: Vec<f64> = if nominal.len() % 2 == 1 { nominal.iter().chain(nominal).copied().collect() } else { nominal.to_vec() };
    let cycle: f64 = runs.iter().sum();
    let cycles = ((length - first) / cycle).round();
    if !(cycles >= 1.0 && length.is_finite() && cycle > 0.0) {
        return (Vec::new(), DashFit::SolidTooShort);
    }
    let k = length / cycles.mul_add(cycle, first);
    if cycle * k < min_cycle {
        return (Vec::new(), DashFit::SolidTooShort);
    }
    let fit = if (k - 1.0).abs() <= 1e-9 { DashFit::Nominal } else { DashFit::Stretched };
    (runs.iter().map(|r| r * k).collect(), fit)
}

/// A line picked on the page: its ends, and where on it the pick landed (which side of an
/// apex it means).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickedLine {
    pub start: Point,
    pub end: Point,
    pub pick: Point,
}

impl PickedLine {
    /// A picked line; without a pick point, picked at its midpoint.
    pub fn new(start: Point, end: Point, pick: Option<Point>) -> Self {
        let mid = [f64::midpoint(start[0], end[0]), f64::midpoint(start[1], end[1])];
        Self { start, end, pick: pick.unwrap_or(mid) }
    }
    fn length(&self) -> f64 {
        distance(self.start, self.end)
    }
    /// The point on this line (extended) nearest `p`: where a pick off the line meant.
    fn foot(&self, p: Point) -> Point {
        let v = sub(self.end, self.start);
        let len_sq = dot(v, v);
        let t = if len_sq <= f64::EPSILON { 0.0 } else { dot(sub(p, self.start), v) / len_sq };
        [v[0].mul_add(t, self.start[0]), v[1].mul_add(t, self.start[1])]
    }
    /// Unit direction start→end, `None` for a line with no length.
    fn direction(&self) -> Option<Point> {
        let len = self.length();
        (len.is_finite() && len > f64::EPSILON).then(|| [(self.end[0] - self.start[0]) / len, (self.end[1] - self.start[1]) / len])
    }
    /// Unit direction along this line from `apex`, a point on it, toward its farther end;
    /// start→end when the ends are equally far.
    fn longer_side(&self, apex: Point) -> Option<Point> {
        let d = self.direction()?;
        let (start, end) = (distance(self.start, apex), distance(self.end, apex));
        Some(if start - end > self.length() * 1e-9 { [-d[0], -d[1]] } else { d })
    }
}

/// When two lines count as parallel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParallelPolicy {
    /// Lines within this many degrees are parallel.
    pub epsilon_degrees: f64,
    /// Treat the lines as parallel whatever their angle.
    pub force_parallel: bool,
}

impl Default for ParallelPolicy {
    fn default() -> Self {
        Self { epsilon_degrees: DEFAULT_PARALLEL_DEGREES, force_parallel: false }
    }
}

/// What two picked lines are to each other.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "relation", rename_all = "lowercase")]
pub enum Relation {
    Parallel {
        distance: f64,
    },
    Collinear,
    /// Crossing at `apex`; `degrees` is the angle on the picked sides. `apex_is_real` when it
    /// lies on both segments, not only on their extensions.
    Angled {
        degrees: f64,
        apex: Point,
        apex_is_real: bool,
    },
}

/// Why a centre line was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the two lines lie on one line, so there is nothing between them to centre")]
    Collinear,
    #[error("a centre line or mark needs lines with length and a circle with a radius")]
    Degenerate,
    #[error("the two lines do not overlap along the centre line")]
    NoOverlap,
    #[error("the overshoot must be a finite number of points, zero or more")]
    BadOvershoot,
    #[error("the centre-line dash would repeat in under 1 point; raise the width or line_type_scale")]
    DashTooFine,
}

fn sub(p: Point, q: Point) -> Point {
    [p[0] - q[0], p[1] - q[1]]
}
fn dot(p: Point, q: Point) -> f64 {
    p[0].mul_add(q[0], p[1] * q[1])
}
fn unit(v: Point) -> Option<Point> {
    let len = v[0].hypot(v[1]);
    (len.is_finite() && len > f64::EPSILON).then(|| [v[0] / len, v[1] / len])
}

/// The angle between the two infinite lines, folded into 0–90 degrees; `None` if either has
/// no length.
pub fn measured_angle_degrees(a: &PickedLine, b: &PickedLine) -> Option<f64> {
    let (u, v) = (a.direction()?, b.direction()?);
    let cross = u[0].mul_add(v[1], -(u[1] * v[0])).abs();
    Some(cross.atan2(dot(u, v).abs()).to_degrees())
}

/// Classify two picked lines. The angle of crossing lines is the one on the side of each line
/// where it was picked: each is oriented from the apex toward its pick. `None` if either line
/// has no length.
pub fn classify(a: &PickedLine, b: &PickedLine, policy: ParallelPolicy) -> Option<Relation> {
    let (u, v) = (a.direction()?, b.direction()?);
    let between = measured_angle_degrees(a, b)?;
    // An explicit choice outranks the measurement, whatever the threshold.
    if policy.force_parallel || between <= policy.epsilon_degrees {
        // Measured from line B itself: a pick a little off it must not move the result.
        let d = sub(b.foot(b.pick), a.start);
        let distance = d[0].mul_add(u[1], -(d[1] * u[0])).abs();
        // "Apart" is relative to the lines, not a fixed length.
        if distance <= a.length().max(b.length()).max(1.0) * 1e-6 {
            return Some(Relation::Collinear);
        }
        return Some(Relation::Parallel { distance });
    }
    let apex = intersection(a, u, b, v)?;
    let apex_is_real = on_segment(a, apex) && on_segment(b, apex);
    // A pick on the apex offers no side: the smaller angle, rather than a refusal.
    let degrees = match (pick_side(a, apex), pick_side(b, apex)) {
        (Some(p), Some(q)) => dot(p, q).clamp(-1.0, 1.0).acos().to_degrees(),
        _ => between,
    };
    Some(Relation::Angled { degrees, apex, apex_is_real })
}

/// The unit direction from `apex` to the foot of `l`'s pick on the line, so a pick a little off
/// the line does not tilt it; `None` for a pick on the apex, to within
/// rounding relative to the line's length.
fn pick_side(l: &PickedLine, apex: Point) -> Option<Point> {
    let d = sub(l.foot(l.pick), apex);
    (d[0].hypot(d[1]) > l.length().max(1.0) * 1e-9).then(|| unit(d)).flatten()
}

/// Where the two infinite lines cross.
fn intersection(a: &PickedLine, u: Point, b: &PickedLine, v: Point) -> Option<Point> {
    let denom = u[0].mul_add(v[1], -(u[1] * v[0]));
    if denom.abs() <= f64::EPSILON {
        return None;
    }
    let d = sub(b.start, a.start);
    let t = d[0].mul_add(v[1], -(d[1] * v[0])) / denom;
    Some([u[0].mul_add(t, a.start[0]), u[1].mul_add(t, a.start[1])])
}

/// Whether `p` lies on the picked segment itself.
fn on_segment(line: &PickedLine, p: Point) -> bool {
    let (s, e) = (line.start, line.end);
    let v = sub(e, s);
    let len_sq = dot(v, v);
    let t = if len_sq <= f64::EPSILON { 0.0 } else { (dot(sub(p, s), v) / len_sq).clamp(0.0, 1.0) };
    let closest = [v[0].mul_add(t, s[0]), v[1].mul_add(t, s[1])];
    distance(p, closest) <= line.length().max(1.0) * 1e-9
}

/// A centre line between two picked lines, and what was found on the way.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct CentreLineFit {
    pub from: Point,
    pub to: Point,
    #[serde(flatten)]
    pub relation: Relation,
    /// The angle between the lines even when they were forced parallel.
    pub measured_angle_degrees: Option<f64>,
    pub forced_parallel: bool,
    /// Length of the stretch both lines cover, before the overshoot.
    pub overlap: f64,
}

/// The centre line of two picked lines: midway between parallel lines, on the bisector of
/// crossing ones (of the angle on the picked sides). It spans the stretch both lines cover,
/// plus `overshoot` past each end; from crossing lines it never runs back past the apex.
pub fn centre_line(a: &PickedLine, b: &PickedLine, policy: ParallelPolicy, overshoot: f64) -> std::result::Result<CentreLineFit, Refusal> {
    if !(overshoot.is_finite() && overshoot >= 0.0) {
        return Err(Refusal::BadOvershoot);
    }
    let relation = classify(a, b, policy).ok_or(Refusal::Degenerate)?;
    let u = a.direction().ok_or(Refusal::Degenerate)?;
    let (origin, dir) = match relation {
        Relation::Collinear => return Err(Refusal::Collinear),
        Relation::Parallel { .. } => {
            let n = [-u[1], u[0]];
            let half = dot(sub(b.foot(b.pick), a.start), n) / 2.0;
            ([n[0].mul_add(half, a.start[0]), n[1].mul_add(half, a.start[1])], u)
        }
        Relation::Angled { apex, .. } => (apex, bisector(apex, a, b).ok_or(Refusal::Degenerate)?),
    };
    let span = |l: &PickedLine| {
        let (s, e) = (dot(sub(l.start, origin), dir), dot(sub(l.end, origin), dir));
        (s.min(e), s.max(e))
    };
    let ((a_lo, a_hi), (b_lo, b_hi)) = (span(a), span(b));
    let angled = matches!(relation, Relation::Angled { .. });
    // From crossing lines only the picked side of the apex counts.
    let lo = if angled { a_lo.max(b_lo).max(0.0) } else { a_lo.max(b_lo) };
    let hi = a_hi.min(b_hi);
    if (hi - lo).partial_cmp(&(a.length().max(b.length()).max(1.0) * 1e-6)) != Some(std::cmp::Ordering::Greater) {
        return Err(Refusal::NoOverlap);
    }
    let at = |t: f64| [dir[0].mul_add(t, origin[0]), dir[1].mul_add(t, origin[1])];
    let floor = if angled { 0.0 } else { f64::NEG_INFINITY };
    Ok(CentreLineFit {
        from: at((lo - overshoot).max(floor)),
        to: at(hi + overshoot),
        relation,
        measured_angle_degrees: measured_angle_degrees(a, b),
        forced_parallel: policy.force_parallel,
        overlap: hi - lo,
    })
}

/// Unit bisector of the wedge from `apex` toward each line's pick. A pick on the apex falls
/// back to that line's longer side, turned if need be so the wedge is the smaller angle, as
/// [`classify`] reports it; a pick off the apex is kept as picked.
fn bisector(apex: Point, a: &PickedLine, b: &PickedLine) -> Option<Point> {
    let (pa, pb) = (pick_side(a, apex), pick_side(b, apex));
    let (mut p, mut q) = (pa.or_else(|| a.longer_side(apex))?, pb.or_else(|| b.longer_side(apex))?);
    if dot(p, q) < -1e-9 {
        if pb.is_none() {
            q = [-q[0], -q[1]];
        } else if pa.is_none() {
            p = [-p[0], -p[1]];
        }
    }
    let s = [p[0] + q[0], p[1] + q[1]];
    let len = s[0].hypot(s[1]);
    (len > 1e-9).then(|| [s[0] / len, s[1] / len])
}

/// The size of a centre mark: how far one cross arm reaches from the centre, either relative
/// to the lettering height or fixed, as both ANSI and ISO practice state it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "unit", content = "value", rename_all = "snake_case")]
pub enum MarkSize {
    /// This multiple of the text height.
    TextHeight(f64),
    /// This many points.
    Fixed(f64),
}

impl Default for MarkSize {
    /// Half the text height: a 10 pt text height gets a 10 pt cross.
    fn default() -> Self {
        Self::TextHeight(0.5)
    }
}

impl MarkSize {
    /// The length in points for `text_height`.
    pub fn arm(self, text_height: f64) -> f64 {
        match self {
            Self::TextHeight(k) => k * text_height,
            Self::Fixed(pt) => pt,
        }
    }
    /// Finite and positive.
    pub fn is_valid(self) -> bool {
        let (Self::TextHeight(v) | Self::Fixed(v)) = self;
        v.is_finite() && v > 0.0
    }
    /// `text:<factor>` or `fixed:<points>`; `None` for anything else or an undrawable value.
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, value) = s.split_once(':')?;
        let v: f64 = value.trim().parse().ok()?;
        let size = match kind.trim().to_ascii_lowercase().as_str() {
            "text" => Self::TextHeight(v),
            "fixed" => Self::Fixed(v),
            _ => return None,
        };
        size.is_valid().then_some(size)
    }
    /// The spelling [`Self::parse`] reads.
    pub fn token(self) -> String {
        match self {
            Self::TextHeight(v) => format!("text:{v}"),
            Self::Fixed(v) => format!("fixed:{v}"),
        }
    }
}

/// A centre mark on a circle.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Mark {
    pub centre: Point,
    pub radius: f64,
    /// Direction of the first arm, degrees counter-clockwise from user-space +x; the second
    /// arm is 90° on.
    pub angle: f64,
    pub size: MarkSize,
    /// Draw four extension lines from past the cross out beyond the rim. Off by default: the
    /// bare cross is what both ANSI and ISO practice draw unless asked.
    pub extension_lines: bool,
    /// Gap between an arm's end and its extension line; `None`: the arm length.
    pub gap: Option<MarkSize>,
    /// How far an extension line runs past the rim; `None`: the arm length.
    pub extension: Option<MarkSize>,
    /// Dash each extension line in the centre-line pattern (the arms stay solid).
    pub line_font: bool,
}

impl Mark {
    /// A bare cross of the default size on the circle at `centre`.
    pub fn new(centre: Point, radius: f64) -> Self {
        Self { centre, radius, angle: 0.0, size: MarkSize::default(), extension_lines: false, gap: None, extension: None, line_font: false }
    }
    /// This mark with its arms turned `degrees` counter-clockwise.
    pub fn turned(self, degrees: f64) -> Self {
        Self { angle: (self.angle + degrees).rem_euclid(360.0), ..self }
    }
    /// How far from the centre each extension line starts and ends; `None` when they are not
    /// asked for or there is no room for them.
    fn extension_span(&self, text_height: f64) -> Option<(f64, f64)> {
        let arm = self.size.arm(text_height);
        let from = arm + self.gap.map_or(arm, |g| g.arm(text_height));
        let to = self.radius + self.extension.map_or(arm, |g| g.arm(text_height));
        (self.extension_lines && to > from).then_some((from, to))
    }
    /// The cross's two arms, then, when asked for and when there is room between the gap and
    /// the rim plus extension, the four extension lines.
    pub fn segments(&self, text_height: f64) -> Vec<(Point, Point)> {
        let arm = self.size.arm(text_height);
        let c = self.centre;
        let ray = |deg: f64, r: f64| {
            let (s, co) = deg.to_radians().sin_cos();
            [co.mul_add(r, c[0]), s.mul_add(r, c[1])]
        };
        let a = self.angle;
        let mut out = vec![(ray(a, arm), ray(a + 180.0, arm)), (ray(a + 90.0, arm), ray(a + 270.0, arm))];
        if let Some((from, to)) = self.extension_span(text_height) {
            for q in [0.0, 90.0, 180.0, 270.0] {
                out.push((ray(a + q, from), ray(a + q, to)));
            }
        }
        out
    }
}

/// What a new centre annotation draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Line { from: Point, to: Point },
    Mark(Mark),
}

/// A centre line or mark to add to page `page` (0-based).
#[derive(Clone, Debug, PartialEq)]
pub struct NewCentre {
    pub page: usize,
    pub geometry: Geometry,
    /// The standard the centre-line dash follows.
    pub standard: Standard,
    /// Multiplies every dash run except the ISO dot.
    pub line_type_scale: f64,
    /// What a [`MarkSize::TextHeight`] is a fraction of.
    pub text_height: f64,
    pub style: Style,
    pub author: String,
    /// Points in one user-space unit: the page's `/UserUnit`. Every length here is in user
    /// space; the ANSI dash and the 1-point minimum cycle, set in points, are converted with it.
    pub user_unit: f64,
}

impl NewCentre {
    pub fn new(page: usize, geometry: Geometry) -> Self {
        Self {
            page,
            geometry,
            standard: Standard::default(),
            line_type_scale: 1.0,
            text_height: DEFAULT_TEXT_HEIGHT,
            style: Style { color: [0.0, 0.0, 0.0], width: DEFAULT_WIDTH, ..Style::default() },
            author: String::new(),
            user_unit: 1.0,
        }
    }
    /// The nominal dash in user space: the ISO dash follows the width, already in user space;
    /// the ANSI one is in points.
    pub fn nominal_dash(&self) -> Vec<f64> {
        let scale = match self.standard {
            Standard::Ansi => self.line_type_scale / self.user_unit,
            Standard::Iso => self.line_type_scale,
        };
        self.standard.centre_dash(self.style.width, scale)
    }
    /// The nominal dash fitted to `length` user-space units, solid under a 1-point cycle.
    pub fn fitted_dash(&self, length: f64) -> (Vec<f64>, DashFit) {
        fit_dash(&self.nominal_dash(), length, MIN_DASH_CYCLE / self.user_unit)
    }
}

fn in_range(v: f64, max: f64) -> bool {
    v.is_finite() && v > 0.0 && v <= max
}

/// The strokes of a mark: with the line font, each extension line cut into its dashes.
fn mark_strokes(m: &Mark, new: &NewCentre) -> Result<Vec<Vec<Point>>> {
    if !(in_range(m.radius, crate::MAX_COORD) && m.angle.is_finite() && m.size.is_valid())
        || m.gap.is_some_and(|g| !g.is_valid())
        || m.extension.is_some_and(|g| !g.is_valid())
    {
        return Err(Refusal::Degenerate.into());
    }
    let segments = m.segments(new.text_height);
    let ends: Vec<Point> = segments.iter().flat_map(|(p, q)| [*p, *q]).collect();
    check_points(&ends)?;
    let mut strokes = Vec::new();
    for (i, (p, q)) in segments.into_iter().enumerate() {
        if m.line_font && i >= 2 {
            strokes.extend(dashes(p, q, new));
        } else {
            strokes.push(vec![p, q]);
        }
    }
    Ok(strokes)
}

/// The drawn pieces of `p`–`q` in `new`'s dash fitted to its length; the whole line when the
/// pattern is solid, too long for it or would cut it into more than [`MAX_PIECES`].
fn dashes(p: Point, q: Point, new: &NewCentre) -> Vec<Vec<Point>> {
    let length = distance(p, q);
    let (runs, _) = new.fitted_dash(length);
    let Some(dir) = unit(sub(q, p)).filter(|_| !runs.is_empty()) else { return vec![vec![p, q]] };
    let at = |t: f64| [dir[0].mul_add(t, p[0]), dir[1].mul_add(t, p[1])];
    let mut out = Vec::new();
    let mut t = 0.0;
    for (i, run) in runs.iter().cycle().enumerate().take(MAX_PIECES.saturating_mul(2)) {
        let end = (t + run).min(length);
        if i % 2 == 0 && end > t {
            out.push(vec![at(t), at(end)]);
        }
        t = end;
        if t >= length {
            return out;
        }
    }
    vec![vec![p, q]]
}

fn check(new: &NewCentre) -> Result<()> {
    if !(new.user_unit.is_finite() && new.user_unit > 0.0) {
        return Err(invalid("the user unit must be finite and positive"));
    }
    // The width and text height limits are in points, whatever the page's /UserUnit.
    let (width, text_height) = (new.style.width * new.user_unit, new.text_height * new.user_unit);
    if !(in_range(width, MAX_WIDTH) && in_range(new.line_type_scale, MAX_SCALE) && in_range(text_height, MAX_SCALE)) {
        return Err(invalid(
            "a centre line or mark needs a width up to 100 points, a line-type scale up to 1000 and a text height up to 1000 points",
        ));
    }
    if new.author.len() > 512 {
        return Err(invalid("author must be at most 512 bytes"));
    }
    let dashed = match &new.geometry {
        Geometry::Line { .. } => true,
        // Only extension lines that will be drawn carry the dash.
        Geometry::Mark(m) => m.line_font && m.extension_span(new.text_height).is_some(),
    };
    if dashed && new.nominal_dash().iter().sum::<f64>() * new.user_unit < MIN_DASH_CYCLE {
        return Err(Refusal::DashTooFine.into());
    }
    Ok(())
}

/// Add a centre line or mark; returns its index in the page's `/Annots`.
pub fn add(doc: &mut Document, new: &NewCentre, meta: &Meta) -> Result<usize> {
    check(new)?;
    let (shape, kind, contents) = match &new.geometry {
        Geometry::Line { from, to } => {
            check_points(&[*from, *to])?;
            if distance(*from, *to).partial_cmp(&1e-6) != Some(std::cmp::Ordering::Greater) {
                return Err(Refusal::Degenerate.into());
            }
            (Shape::Line { from: *from, to: *to, start: LineEnding::None, end: LineEnding::None }, LINE_KIND, LINE_CONTENTS)
        }
        Geometry::Mark(m) => (Shape::Ink { strokes: mark_strokes(m, new)? }, MARK_KIND, MARK_CONTENTS),
    };
    let index = pdfcraft_annot::add_annotation(
        doc,
        &NewAnnotation { page: new.page, shape, style: new.style.clone(), contents: contents.into(), author: new.author.clone() },
        meta,
    )?;
    let (r, mut d) = annot(doc, new.page, index)?;
    d.set(KIND_KEY.to_vec(), Object::name(kind));
    if let Geometry::Line { from, to } = new.geometry {
        let (runs, _) = new.fitted_dash(distance(from, to));
        if !runs.is_empty() {
            let mut bs = Dict::new();
            bs.set(b"W".to_vec(), Object::Real(new.style.width));
            bs.set(b"S".to_vec(), Object::name("D"));
            bs.set(b"D".to_vec(), Object::Array(runs.into_iter().map(Object::Real).collect()));
            d.set(b"BS".to_vec(), Object::Dict(bs));
        }
    }
    doc.update_dict(r, |target| *target = d).map_err(|e| invalid(&e.to_string()))?;
    pdfcraft_annot::set_appearance(doc, r)?;
    Ok(index)
}

/// Which centre annotation a saved one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    CentreLine,
    CentreMark,
}

/// A saved centre line (its two ends) or centre mark (its centre, arm length and first arm's
/// angle, read from the cross's first stroke).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Saved {
    pub page: usize,
    pub index: usize,
    pub kind: Kind,
    pub points: Vec<Point>,
    pub arm: Option<f64>,
    pub angle: Option<f64>,
}

/// Every centre line and mark, in page order; `true` when the list stopped at its bound.
pub fn list(doc: &Document) -> (Vec<Saved>, bool) {
    let mut out = Vec::new();
    let mut count = 0usize;
    let mut seen = std::collections::HashSet::new();
    for (page, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        let Some(o) = p.dict.get(b"Annots") else { continue };
        let o = doc.resolve(o);
        let Some(arr) = o.as_array() else { continue };
        for (index, a) in arr.iter().enumerate() {
            count = count.saturating_add(1);
            if count > MAX_ANNOTATIONS {
                return (out, true);
            }
            if let Some(r) = a.as_ref()
                && !seen.insert(r)
            {
                continue;
            }
            let o = doc.resolve(a);
            if let Some(saved) = o.as_dict().and_then(|d| read(doc, d, page, index)) {
                out.push(saved);
            }
        }
    }
    (out, false)
}

/// The first `n` numbers of array `key`, none of them past [`crate::MAX_COORD`].
fn numbers(doc: &Document, o: Option<&Object>, n: usize) -> Option<Vec<f64>> {
    let o = doc.resolve(o?);
    let v: Vec<f64> = o.as_array()?.iter().take(n).map(|x| doc.resolve(x).as_f64()).collect::<Option<_>>()?;
    (v.len() == n && v.iter().all(|x| x.abs() <= crate::MAX_COORD)).then_some(v)
}

fn read(doc: &Document, d: &Dict, page: usize, index: usize) -> Option<Saved> {
    let kind = d.get(KIND_KEY).map(|o| doc.resolve(o));
    let kind = match kind.as_deref().and_then(Object::as_name)? {
        k if k == LINE_KIND.as_bytes() => Kind::CentreLine,
        k if k == MARK_KIND.as_bytes() => Kind::CentreMark,
        _ => return None,
    };
    if kind == Kind::CentreLine {
        let l = numbers(doc, d.get(b"L"), 4)?;
        let points = vec![[*l.first()?, *l.get(1)?], [*l.get(2)?, *l.get(3)?]];
        return Some(Saved { page, index, kind, points, arm: None, angle: None });
    }
    let ink = doc.resolve(d.get(b"InkList")?);
    let s = numbers(doc, ink.as_array()?.first(), 4)?;
    let (p, q) = ([*s.first()?, *s.get(1)?], [*s.get(2)?, *s.get(3)?]);
    let centre = [f64::midpoint(p[0], q[0]), f64::midpoint(p[1], q[1])];
    let angle = (p[1] - centre[1]).atan2(p[0] - centre[0]).to_degrees().rem_euclid(360.0);
    Some(Saved { page, index, kind, points: vec![centre], arm: Some(distance(p, q) / 2.0), angle: Some(angle) })
}

#[cfg(test)]
#[path = "centre_tests.rs"]
mod tests;
