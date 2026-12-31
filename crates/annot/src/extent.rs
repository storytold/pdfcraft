//! The smallest box or segment a comment may have: one the file still tells apart from nothing.

/// Content streams write numbers to three decimals (`modify::n`), so a span below this reads as
/// zero there.
pub(crate) const MIN_SPAN: f64 = pdfcraft_geom::MIN_ANNOTATION_SPAN;

/// Whether `a` and `b` differ by a span the file keeps. Writing is exact (`Object::Real` is `f64`),
/// but readers, this crate and the inspector included, hold `/Rect`, `/BBox` and `/L` as `f32`,
/// whose step grows with the coordinate (about 0.001 near 14,400), so the two values must also
/// stay different as `f32`. NaN and infinity are not apart.
pub(crate) fn apart(a: f64, b: f64) -> bool {
    (a - b).abs() >= MIN_SPAN && (a as f32) != (b as f32)
}

/// Whether `r` runs from low to high with a kept span on both axes.
pub(crate) fn boxed(r: [f64; 4]) -> bool {
    r[0] < r[2] && r[1] < r[3] && apart(r[0], r[2]) && apart(r[1], r[3])
}

/// Whether `r` (normalised) has a kept span on at least one axis.
pub(crate) fn spans_either(r: [f64; 4]) -> bool {
    apart(r[0], r[2]) || apart(r[1], r[3])
}

/// The half-extent of the `lo..hi` span a stroke `w` wide may be inset by: half the width, but
/// never past the middle, so a border wider than its box leaves a line, not an inverted box.
pub(crate) fn inset_within(lo: f64, hi: f64, w: f64) -> f64 {
    (w / 2.0).min(((hi - lo) / 2.0).max(0.0))
}

/// `w` and `h` are both at least [`MIN_SPAN`] (false for NaN).
pub(crate) fn spans(w: f64, h: f64) -> bool {
    w >= MIN_SPAN && h >= MIN_SPAN
}
