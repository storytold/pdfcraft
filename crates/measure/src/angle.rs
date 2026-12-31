//! Angle measurements: the angle at an apex between two arms, saved as a polyline that draws the
//! arms and a dimension arc between them.
//!
//! An angle does not change with the drawing's scale (30° on a 1:50 plan is 30°), so the scale's
//! factors and units never touch it; only its decimal mark is used. ISO 32000-2 §12.5.6.9 names no
//! angle intent, so the annotation carries no `/IT` and is recognised by `/PCMeasureKind /Angle`. It
//! carries no `/Measure` either; read back, it takes its decimal mark from the scale at its first point.
use crate::{Kind, Point, Reading, Result, Scale, check_points, distance, invalid};

/// The arc is drawn in steps of this many degrees, so its chord error stays bounded whatever the
/// sweep (at a 200-point radius about 0.07 pt) and a half turn costs at most 60 segments.
const ARC_STEP_DEGREES: f64 = 3.0;
/// Without a fourth point, the arc sits at this fraction of the shorter arm.
pub const DEFAULT_ARC_FRACTION: f64 = 0.5;
/// The smallest default arc radius, in user units, so short arms still get a visible arc.
pub const MIN_ARC_RADIUS: f64 = 20.0;
/// The smallest angle `add` accepts: half the label's last digit, since anything smaller is
/// labelled 0.0°. Saved angles below it are still read.
pub const MIN_DEGREES: f64 = 0.05;
/// Points closer than this are the same point.
const SAME: f64 = 1e-6;
/// The private key that marks a polyline as an angle measurement, and its value.
pub const KIND_KEY: &[u8] = b"PCMeasureKind";
pub const KIND_VALUE: &str = "Angle";

/// The unit direction from `from` to `to`, or `None` when they are the same point.
fn unit(from: Point, to: Point) -> Option<Point> {
    let len = distance(from, to);
    (len.is_finite() && len >= SAME).then(|| [(to[0] - from[0]) / len, (to[1] - from[1]) / len])
}

/// The arms' unit directions for `[a, apex, b, ..]`.
pub(crate) fn arms(points: &[Point]) -> Result<(Point, Point, Point)> {
    let [a, apex, b, ..] = points else { return Err(invalid("an angle needs three points: arm, apex, arm")) };
    let da = unit(*apex, *a).ok_or_else(|| invalid("an angle's arms must not have zero length"))?;
    let db = unit(*apex, *b).ok_or_else(|| invalid("an angle's arms must not have zero length"))?;
    Ok((*apex, da, db))
}

/// Degrees between the rays apex→a and apex→b, from 0 to 180.
pub fn degrees(points: &[Point]) -> Result<f64> {
    let (_, da, db) = arms(points)?;
    let dot = da[0].mul_add(db[0], da[1] * db[1]).clamp(-1.0, 1.0);
    Ok(dot.acos().to_degrees())
}

/// The arc as `(start, sweep)` in radians: from `dir_a`, the short way to `dir_b`, the sweep in
/// (-π, π]. Each `atan2` is in (-π, π], so each loop runs at most once.
pub fn arc(dir_a: Point, dir_b: Point) -> (f64, f64) {
    let a0 = dir_a[1].atan2(dir_a[0]);
    let mut sweep = dir_b[1].atan2(dir_b[0]) - a0;
    while sweep > std::f64::consts::PI {
        sweep -= std::f64::consts::TAU;
    }
    while sweep <= -std::f64::consts::PI {
        sweep += std::f64::consts::TAU;
    }
    (a0, sweep)
}

/// `degrees` with one decimal and the scale's decimal mark, then a degree sign. The precision is
/// fixed: angular precision and degree-minute-second display are not offered yet.
pub fn label(degrees: f64, scale: &Scale) -> String {
    let text = format!("{degrees:.1}");
    // Only the last unit displays a decimal remainder. For a nondecimal final unit, keep
    // the existing mark from the first unit (the angular label still always uses decimals).
    let mark = scale
        .formats
        .as_ref()
        .and_then(|f| f.distance.last().filter(|last| last.remainder == crate::number_format::Remainder::Decimal).or_else(|| f.distance.first()))
        .map(|f| f.decimal.as_str())
        .filter(|m| !m.is_empty());
    let text = match mark {
        Some(m) => text.replacen('.', m, 1),
        None => text,
    };
    format!("{text}\u{b0}")
}

/// The reading for `[a, apex, b, ..]`: the angle in degrees. Deltas, length and area are zero.
pub(crate) fn reading(points: &[Point], scale: &Scale) -> Result<Reading> {
    let value = degrees(points)?;
    Ok(Reading {
        kind: Kind::Angle,
        value,
        unit: "\u{b0}".into(),
        label: label(value, scale),
        delta_x: 0.0,
        delta_y: 0.0,
        angle: value,
        length: 0.0,
        area: 0.0,
        circle: None,
    })
}

/// Checks an angle's points: `[a, apex, b]`, or a fourth point that sets the arc radius.
pub(crate) fn validate(points: &[Point]) -> Result<()> {
    check_points(points)?;
    if !(3..=4).contains(&points.len()) {
        return Err(invalid("an angle needs arm, apex and arm points, and at most one point for its arc"));
    }
    // Arms along each other read 0° and `add` refuses a zero value; an arc point on the apex is
    // refused by `radius`.
    arms(points).map(|_| ())
}

/// The arc radius: the fourth point's distance from the apex (the arc stays in the smaller
/// wedge, so it meets that point only when the point lies inside it), else half the shorter arm and at least
/// [`MIN_ARC_RADIUS`].
pub fn radius(points: &[Point]) -> Result<f64> {
    let [a, apex, b, rest @ ..] = points else { return Err(invalid("an angle needs three points: arm, apex, arm")) };
    let r = match rest.first() {
        Some(through) => distance(*apex, *through),
        None => (distance(*apex, *a).min(distance(*apex, *b)) * DEFAULT_ARC_FRACTION).max(MIN_ARC_RADIUS),
    };
    if !(r.is_finite() && r >= SAME) {
        return Err(invalid("an angle's arc radius must be positive"));
    }
    Ok(r)
}

/// The polyline drawn for `[a, apex, b, (radius point)]`: arm a, the apex, arm b, out (or back) along
/// arm b to the arc, the arc back to arm a, then out along arm a when the arc lies beyond it.
/// The first three vertices are always the measured points, which is how a saved angle is read.
pub fn path(points: &[Point]) -> Result<Vec<Point>> {
    validate(points)?;
    let (apex, da, db) = arms(points)?;
    let r = radius(points)?;
    let (a0, sweep) = arc(da, db);
    let step = ARC_STEP_DEGREES.to_radians();
    let steps = (sweep.abs() / step).ceil().clamp(1.0, 60.0);
    let mut out: Vec<Point> = points.iter().take(3).copied().collect();
    let mut i = steps;
    while i >= 0.0 {
        let angle = (i / steps).mul_add(sweep, a0);
        push_distinct(&mut out, [angle.cos().mul_add(r, apex[0]), angle.sin().mul_add(r, apex[1])]);
        i -= 1.0;
    }
    if let Some(a) = points.first()
        && r > distance(apex, *a)
    {
        push_distinct(&mut out, *a);
    }
    check_points(&out)?;
    Ok(out)
}

fn push_distinct(out: &mut Vec<Point>, p: Point) {
    if out.last().is_none_or(|q| distance(*q, p) >= SAME) {
        out.push(p);
    }
}
