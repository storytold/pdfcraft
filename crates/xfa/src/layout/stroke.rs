// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! The lines that draw a border's sides and a `line` draw, dashed and capped, and the grey bevel
//! of a shaded (3-D) edge (XFA 3.3, "The edge element", `stroke` and `cap`, pp. 687–689).
//!
//! The spec gives a 3-D stroke's look only as an intent. The bevel's greys and band layout follow
//! PDFium's rendering: an outer step (a black ring, or a full-width bevel for etched and
//! embossed) and an inner half-width bevel, its upper-left and lower-right halves split on the
//! box's diagonals. The edge's own colour is not used.

use super::Rect;
use super::items::{Dash, Item};
use crate::model::{Cap, Edge, Stroke};

const BLACK: [f64; 3] = [0.0; 3];
const WHITE: [f64; 3] = [1.0; 3];
const GREY: [f64; 3] = [128.0 / 255.0; 3];
const LIGHT: [f64; 3] = [192.0 / 255.0; 3];

/// The line of one square side of a border, `t` wide, whose outer edge runs `from` to `to`;
/// `inward` is the unit vector into the box. A cap doesn't apply to a closed border, so the side
/// ends square at the box. A 3-D side here (one on a border whose first edge isn't 3-D) is drawn
/// solid in its colour.
pub(super) fn side(e: &Edge, t: f64, from: (f64, f64), to: (f64, f64), inward: (f64, f64)) -> Item {
    let at = |p: (f64, f64)| (p.0 + inward.0 * t / 2.0, p.1 + inward.1 * t / 2.0);
    Item::Line { from: at(from), to: at(to), width: t, color: e.color.0, dash: Dash::of(e.stroke), cap: Cap::Butt }
}

/// The line of a `line` draw from `from` to `to` with edge `e`, `t` wide, finished with the
/// edge's cap. A 3-D line is drawn solid in its colour: the bevel is a box's.
pub(super) fn line(e: &Edge, t: f64, from: (f64, f64), to: (f64, f64)) -> Item {
    Item::Line { from, to, width: t, color: e.color.0, dash: Dash::of(e.stroke), cap: e.cap }
}

/// The upper-left and lower-right greys of a 3-D stroke's inner bevel, or `None` for a stroke that
/// isn't 3-D. A rounded box's 3-D edge strokes its inner half in these two, split on its diagonal.
pub(super) fn inner_pair(kind: Stroke) -> Option<([f64; 3], [f64; 3])> {
    match kind {
        Stroke::Lowered => Some((GREY, LIGHT)),
        Stroke::Raised | Stroke::Etched => Some((WHITE, GREY)),
        Stroke::Embossed => Some((BLACK, GREY)),
        _ => None,
    }
}

/// The upper-left and lower-right greys of a 3-D stroke's outer step, as [`bevel`] draws it on a
/// square box: black for lowered and raised, the outer bevel for etched and embossed. `None` for a
/// stroke that isn't 3-D.
pub(super) fn outer_pair(kind: Stroke) -> Option<([f64; 3], [f64; 3])> {
    match kind {
        Stroke::Lowered | Stroke::Raised => Some((BLACK, BLACK)),
        Stroke::Etched => Some((GREY, WHITE)),
        Stroke::Embossed => Some((GREY, BLACK)),
        _ => None,
    }
}

/// The 3-D edge `kind`, `t` wide, inside `r`: an outer step (a black ring half `t` wide for
/// lowered and raised, a full-width bevel for etched and embossed) and a half-width bevel inside
/// it. Nothing for a stroke that isn't 3-D.
pub(super) fn bevel(r: Rect, kind: Stroke, t: f64) -> Vec<Item> {
    let Some((tl, br)) = inner_pair(kind) else { return Vec::new() };
    let h = t / 2.0;
    let mut out = match kind {
        Stroke::Etched => bands(r, t, GREY, WHITE),
        Stroke::Embossed => bands(r, t, GREY, BLACK),
        _ => ring(r, h),
    };
    out.extend(bands(deflate(r, h), h, tl, br));
    out
}

/// A black band `w` wide just inside `r`, as four fills.
fn ring(r: Rect, w: f64) -> Vec<Item> {
    if !(r.w > 0.0 && r.h > 0.0 && w > 0.0) {
        return Vec::new();
    }
    let w = w.min(r.w / 2.0).min(r.h / 2.0);
    let side_h = r.h - 2.0 * w;
    let mut rects = vec![Rect::new(r.x, r.y, r.w, w), Rect::new(r.x, r.bottom() - w, r.w, w)];
    if side_h > 0.0 {
        rects.push(Rect::new(r.x, r.y + w, w, side_h));
        rects.push(Rect::new(r.right() - w, r.y + w, w, side_h));
    }
    rects.into_iter().map(|rect| Item::Fill { rect, color: BLACK }).collect()
}

/// Bands `w` wide inside `r`: `tl` over the top and left, `br` over the bottom and right, split on
/// the top-right and bottom-left diagonals.
fn bands(r: Rect, w: f64, tl: [f64; 3], br: [f64; 3]) -> Vec<Item> {
    if !(r.w > 0.0 && r.h > 0.0 && w > 0.0) {
        return Vec::new();
    }
    let w = w.min(r.w / 2.0).min(r.h / 2.0);
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    let upper = vec![(x0, y0), (x1, y0), (x1 - w, y0 + w), (x0 + w, y0 + w), (x0 + w, y1 - w), (x0, y1)];
    let lower = vec![(x1, y0), (x1, y1), (x0, y1), (x0 + w, y1 - w), (x1 - w, y1 - w), (x1 - w, y0 + w)];
    vec![Item::Polygon { points: upper, color: tl }, Item::Polygon { points: lower, color: br }]
}

fn deflate(r: Rect, d: f64) -> Rect {
    Rect::new(r.x + d, r.y + d, r.w - 2.0 * d, r.h - 2.0 * d)
}

/// The part of polygon `points` above `cut` (`above`) or below it, by Sutherland–Hodgman against
/// the level line. Empty when no part of it is on that side.
pub(super) fn clip_polygon(points: &[(f64, f64)], cut: f64, above: bool) -> Vec<(f64, f64)> {
    let inside = |p: (f64, f64)| if above { p.1 <= cut } else { p.1 >= cut };
    let mut out = Vec::with_capacity(points.len().saturating_add(2));
    let Some(&last) = points.last() else { return out };
    let mut prev = last;
    for &p in points {
        if inside(p) != inside(prev) {
            // The two lie either side of the cut, so their heights differ.
            let t = (cut - prev.1) / (p.1 - prev.1);
            out.push((prev.0 + (p.0 - prev.0) * t, cut));
        }
        if inside(p) {
            out.push(p);
        }
        prev = p;
    }
    if out.len() < 3 { Vec::new() } else { out }
}

#[cfg(test)]
mod tests {
    use super::super::common::divide;
    use super::*;

    /// Twice the signed area of polygon `p`.
    fn area(p: &[(f64, f64)]) -> f64 {
        let n = p.len();
        (0..n).map(|i| p[i].0 * p[(i + 1) % n].1 - p[(i + 1) % n].0 * p[i].1).sum::<f64>().abs() / 2.0
    }

    /// A polygon a page break crosses is cut at the break: each part on its side of it, the two
    /// together the whole.
    #[test]
    fn a_polygon_crossing_a_cut_is_cut_in_two() {
        let whole = bands(Rect::new(0.0, 0.0, 10.0, 10.0), 2.0, BLACK, WHITE);
        for item in whole {
            let Item::Polygon { points, .. } = &item else { panic!("{item:?}") };
            let total = area(points);
            let (Some(Item::Polygon { points: a, .. }), Some(Item::Polygon { points: b, .. })) = divide(item.clone(), 4.0) else {
                panic!("cut in two")
            };
            assert!(a.iter().all(|p| p.1 <= 4.0) && b.iter().all(|p| p.1 >= 4.0), "{a:?} {b:?}");
            assert!((area(&a) + area(&b) - total).abs() < 1e-9 && area(&a) > 0.0 && area(&b) > 0.0);
        }
        let above = Item::Polygon { points: vec![(0.0, 0.0), (5.0, 0.0), (0.0, 3.0)], color: BLACK };
        assert!(matches!(divide(above, 4.0), (Some(_), None)));
    }

    /// The part of a shaded rounded box above a page break, moved onto its page, splits its greys
    /// on the whole box's diagonal, not its own.
    #[test]
    fn the_parts_of_a_cut_rounded_box_keep_its_diagonal() {
        use super::super::common::moved;
        use super::super::items::{Rounded, Tones};
        use crate::pdf::edge_tests::{inside, path_points};
        let rect = Rect::new(0.0, 0.0, 100.0, 100.0);
        let whole = Rounded {
            rect,
            radii: [20.0; 4],
            inverted: [false; 4],
            fill: None,
            edge: Some((2.0, BLACK, Dash::Solid)),
            tones: Some(Tones { upper: BLACK, lower: WHITE, outer: (BLACK, BLACK), frame: rect }),
            open_top: false,
            open_bottom: false,
        };
        let (Some(upper), Some(_)) = divide(Item::Rounded(Box::new(whole)), 50.0) else { panic!("cut in two") };
        let Item::Rounded(part) = moved(upper, 10.0, 20.0) else { panic!("a rounded part") };
        // The whole box's diagonal, moved by (10, 20), runs from (110, 20) to (10, 120), and the
        // part's own from (110, 20) to (10, 70). Between the two, (60, 60) is above the first and
        // below the second; (80, 60) is below both.
        let ops = crate::pdf::rounded(&part, 792.0);
        let clips: Vec<Vec<(f64, f64)>> = ops.lines().filter_map(|l| l.split_once("W n")).map(|(clip, _)| path_points(clip)).collect();
        assert_eq!(clips.len(), 4, "two passes, each in two tones: {ops}");
        for tones in clips.chunks(2) {
            let sides = |x: f64, y: f64| [inside(&tones[0], (x, 792.0 - y)), inside(&tones[1], (x, 792.0 - y))];
            assert_eq!(sides(60.0, 60.0), [true, false], "{ops}");
            assert_eq!(sides(80.0, 60.0), [false, true], "{ops}");
        }
    }
}
