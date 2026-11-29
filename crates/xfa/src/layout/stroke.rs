//! The lines that draw a border's square sides and a `line` draw: dashed, capped, or shaded in
//! two tones (XFA 3.3, "The edge element", `stroke` and `cap`, pp. 687–689).

use super::items::{Dash, Item};
use crate::model::{Cap, Edge, Stroke};

/// A shaded edge's dark and light tones: its colour taken halfway to black, and three quarters
/// of the way to white.
pub(super) fn tones(c: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    (c.map(|v| v * 0.5), c.map(|v| v + (1.0 - v) * 0.75))
}

/// The lines of one square side of a border, `t` wide, whose outer edge runs `from` to `to`;
/// `inward` is the unit vector into the box and `upper` says the side is the top or the left.
///
/// A lowered side is dark at the top and left and light at the bottom and right, a raised one
/// the other way round. An etched side is two half-width bands, the outer one shaded as lowered
/// and the inner one as raised; an embossed side is the reverse. A cap doesn't apply to a closed
/// border, so the sides end square at the box.
pub(super) fn side(e: &Edge, t: f64, from: (f64, f64), to: (f64, f64), inward: (f64, f64), upper: bool) -> Vec<Item> {
    let (dark, light) = tones(e.color.0);
    let (near, far) = if upper { (dark, light) } else { (light, dark) };
    let at = |d: f64| ((from.0 + inward.0 * d, from.1 + inward.1 * d), (to.0 + inward.0 * d, to.1 + inward.1 * d));
    let line =
        |(a, b): ((f64, f64), (f64, f64)), width: f64, color: [f64; 3], dash: Dash| Item::Line { from: a, to: b, width, color, dash, cap: Cap::Butt };
    match e.stroke {
        Stroke::Lowered => vec![line(at(t / 2.0), t, near, Dash::Solid)],
        Stroke::Raised => vec![line(at(t / 2.0), t, far, Dash::Solid)],
        Stroke::Etched => vec![line(at(t / 4.0), t / 2.0, near, Dash::Solid), line(at(t * 0.75), t / 2.0, far, Dash::Solid)],
        Stroke::Embossed => vec![line(at(t / 4.0), t / 2.0, far, Dash::Solid), line(at(t * 0.75), t / 2.0, near, Dash::Solid)],
        s => vec![line(at(t / 2.0), t, e.color.0, Dash::of(s))],
    }
}

/// The lines of a `line` draw from `from` to `to` with edge `e`, `t` wide, finished with the
/// edge's cap. A shaded line is two half-width bands side by side: lowered and etched are dark
/// above (or to the left) and light below, raised and embossed the reverse.
pub(super) fn line(e: &Edge, t: f64, from: (f64, f64), to: (f64, f64)) -> Vec<Item> {
    let one = |color: [f64; 3], dash: Dash| Item::Line { from, to, width: t, color, dash, cap: e.cap };
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len = dx.hypot(dy);
    if !e.stroke.is_3d() {
        return vec![one(e.color.0, Dash::of(e.stroke))];
    }
    let (dark, light) = tones(e.color.0);
    let (above, below) = if matches!(e.stroke, Stroke::Lowered | Stroke::Etched) { (dark, light) } else { (light, dark) };
    if !len.is_finite() || len <= 1e-9 {
        return vec![one(above, Dash::Solid)];
    }
    // The unit normal pointing down (or right, for a vertical line): from the upper band to the
    // lower one.
    let (mut nx, mut ny) = (-dy / len, dx / len);
    if ny < -1e-12 || (ny.abs() <= 1e-12 && nx < 0.0) {
        (nx, ny) = (-nx, -ny);
    }
    let band = |d: f64, color: [f64; 3]| Item::Line {
        from: (from.0 + nx * d, from.1 + ny * d),
        to: (to.0 + nx * d, to.1 + ny * d),
        width: t / 2.0,
        color,
        dash: Dash::Solid,
        cap: e.cap,
    };
    vec![band(-t / 4.0, above), band(t / 4.0, below)]
}
