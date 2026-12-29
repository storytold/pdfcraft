//! A redaction mark's kept box against the strips it is drawn with.

/// How far a strip may differ from the one the kept box implies, in points, and the further
/// share of the largest coordinate involved (a mark's quads are stored in single precision).
const TOLERANCE: f64 = 0.5;
const RELATIVE: f64 = 1e-6;
/// The most the relative share adds, so a far-out strip can't loosen the check.
const MAX_RELATIVE: f64 = 16.0;

/// Whether `rects` (the mark's quads as rectangles) are the strips around `keep` that
/// [`pdfcraft_annot::outside_quads`] draws, for some outer box. A kept box that doesn't belong
/// to what the mark shows would remove content under no visible mark.
pub(crate) fn matches_strips(keep: [f64; 4], rects: &[[f64; 4]], page: [f64; 4]) -> bool {
    let [kx0, ky0, kx1, ky1] = [keep[0].min(keep[2]), keep[1].min(keep[3]), keep[0].max(keep[2]), keep[1].max(keep[3])];
    let outer = rects.iter().fold([kx0, ky0, kx1, ky1], |o, r| [o[0].min(r[0]), o[1].min(r[1]), o[2].max(r[2]), o[3].max(r[3])]);
    let expected: Vec<[f64; 4]> = pdfcraft_annot::outside_quads(keep, outer)
        .iter()
        .map(|q| {
            let (xs, ys) = ([q[0], q[2], q[4], q[6]], [q[1], q[3], q[5], q[7]]);
            [
                xs.iter().copied().fold(f64::MAX, f64::min),
                ys.iter().copied().fold(f64::MAX, f64::min),
                xs.iter().copied().fold(f64::MIN, f64::max),
                ys.iter().copied().fold(f64::MIN, f64::max),
            ]
        })
        .collect();
    let reach = rects.iter().flatten().chain(&keep).fold(0.0_f64, |m, v| m.max(v.abs()));
    let tolerance = TOLERANCE + (reach * RELATIVE).min(MAX_RELATIVE);
    let close = |a: &[f64; 4], b: &[f64; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tolerance);
    let [px0, py0, px1, py1] = [page[0].min(page[2]), page[1].min(page[3]), page[0].max(page[2]), page[1].max(page[3])];
    let covers = outer[0] <= px0 + tolerance && outer[1] <= py0 + tolerance && outer[2] >= px1 - tolerance && outer[3] >= py1 - tolerance;
    covers && expected.len() == rects.len() && expected.iter().all(|e| rects.iter().any(|r| close(e, r)))
}
