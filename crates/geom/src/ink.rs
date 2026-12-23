//! The strokes of an `/InkList` (ISO 32000-2 §12.5.6.13) as a viewer picks them, read by one rule.
//!
//! The inspector and the comment summaries both list ink strokes; they go through [`PickBudget`]
//! so a drawing is picked in the same places however its comment was read.

/// Points of a stroke nearer to the last one kept than this are left out: they tell nothing more
/// about where the stroke is.
const PICK_SPACING: f32 = 0.1;

/// Most the straight lines between a stroke's points may stray from the curve drawn, in user space:
/// well under a screen point at the closest zoom.
const CURVE_ERROR: f32 = 0.05;

/// What a stroke costs besides its points: many short strokes take room too.
const STROKE_COST: usize = 4;

/// What one document's ink strokes may still cost to read and to keep. Many drawings can share one
/// long stroke, so the budget is the document's, not a drawing's. A drawing past it has no strokes
/// listed, and is picked by its frame.
#[derive(Debug)]
pub struct PickBudget {
    /// Coordinates that may still be read.
    reads: usize,
    /// Points that may still be kept.
    points: usize,
}

impl Default for PickBudget {
    fn default() -> Self {
        Self { reads: 8 << 20, points: 1 << 20 }
    }
}

impl PickBudget {
    /// The points in user space a stroke of `len` array `entries` is picked by (`None` for an entry
    /// that is not a number): those of the smooth curve it is drawn as, from its first point to its
    /// last. Entries that are not numbers `f32` can hold are skipped; an odd one at the end is
    /// dropped, and a stroke with no point has none. `None` once a stroke takes more than the budget
    /// has left, which is then spent.
    pub fn stroke<I: IntoIterator<Item = Option<f64>>>(&mut self, len: usize, entries: I) -> Option<Vec<[f32; 2]>> {
        let Some(reads) = self.reads.checked_sub(len.saturating_add(STROKE_COST)) else {
            self.reads = 0;
            return None;
        };
        self.reads = reads;
        let made = self.points.checked_sub(STROKE_COST).and_then(|most| Some((most, curve(&points_of(entries.into_iter().take(len)), most)?)));
        let Some((most, points)) = made else {
            self.reads = 0;
            return None;
        };
        self.points = most - points.len();
        Some(points)
    }
}

fn points_of<I: IntoIterator<Item = Option<f64>>>(entries: I) -> Vec<[f32; 2]> {
    let mut entries = entries.into_iter().flatten().map(|v| v as f32).filter(|v| v.is_finite());
    std::iter::from_fn(|| Some([entries.next()?, entries.next()?])).collect()
}

/// The curve drawn through `points` (`pdfcraft_annot`'s `smooth_segments`: a sixth of the way between
/// a point's neighbours to each control), in as many straight steps as keep to [`CURVE_ERROR`]. Two
/// points are a line. `None` as soon as that takes more than `most` points.
fn curve(points: &[[f32; 2]], most: usize) -> Option<Vec<[f32; 2]>> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    let mut keep = |p: [f32; 2], end: bool| {
        if end || out.last().is_none_or(|l| (p[0] - l[0]).hypot(p[1] - l[1]) >= PICK_SPACING) {
            out.push(p);
        }
        (out.len() <= most).then_some(())
    };
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else { return Some(out) };
    keep(first, true)?;
    for (i, pair) in points.windows(2).enumerate().filter(|_| points.len() > 2) {
        let [p1, p2] = [pair[0], pair[1]];
        let p0 = i.checked_sub(1).and_then(|i| points.get(i)).copied().unwrap_or(first);
        let p3 = points.get(i + 2).copied().unwrap_or(last);
        let a = [0, 1].map(|k| p1[k] + (p2[k] - p0[k]) / 6.0);
        let b = [0, 1].map(|k| p2[k] - (p3[k] - p1[k]) / 6.0);
        // Controls that lie on the line between the points, and between them, bend nothing. (Past an
        // end, the curve runs past it and back.)
        let (dx, dy) = (p2[0] - p1[0], p2[1] - p1[1]);
        let length = dx.hypot(dy);
        let straight = |c: [f32; 2]| {
            let (x, y) = (c[0] - p1[0], c[1] - p1[1]);
            if length < CURVE_ERROR {
                return x.hypot(y) < CURVE_ERROR;
            }
            let along = (x * dx + y * dy) / length;
            ((x * dy - y * dx) / length).abs() < CURVE_ERROR && (-CURVE_ERROR..=length + CURVE_ERROR).contains(&along)
        };
        if !(straight(a) && straight(b)) {
            // A cubic cut in n equal steps strays from its chords by at most 3/4 of its control
            // polygon's largest second difference over n².
            let bend = |x: [f32; 2], y: [f32; 2], z: [f32; 2]| (x[0] - 2.0 * y[0] + z[0]).hypot(x[1] - 2.0 * y[1] + z[1]);
            let steps = (0.75 * bend(p1, a, b).max(bend(a, b, p2)) / CURVE_ERROR).sqrt().ceil().max(1.0);
            if steps > most as f32 {
                return None;
            }
            for step in 1..steps as u32 {
                let t = step as f32 / steps;
                let u = 1.0 - t;
                keep([0, 1].map(|k| u * u * u * p1[k] + 3.0 * u * u * t * a[k] + 3.0 * u * t * t * b[k] + t * t * t * p2[k]), false)?;
            }
        }
        keep(p2, false)?;
    }
    if points.len() > 1 && out.last() != Some(&last) {
        out.push(last);
    }
    (out.len() <= most).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::PickBudget;

    fn picked(v: &[Option<f64>]) -> Vec<[f32; 2]> {
        PickBudget::default().stroke(v.len(), v.iter().copied()).unwrap()
    }

    fn some(v: &[f64]) -> Vec<Option<f64>> {
        v.iter().copied().map(Some).collect()
    }

    #[test]
    fn close_points_are_thinned_and_both_ends_kept() {
        let long: Vec<f64> = (0..=1000).flat_map(|i| [f64::from(i) * 0.01, 5.0]).collect();
        let thinned = picked(&some(&long));
        assert_eq!((thinned.first(), thinned.last()), (Some(&[0.0, 5.0]), Some(&[10.0, 5.0])));
        assert!((10..=102).contains(&thinned.len()), "{thinned:?}");
        assert_eq!(picked(&some(&[1.0, 2.0, 1.02, 2.0])), vec![[1.0, 2.0], [1.02, 2.0]]);
    }

    #[test]
    fn a_dot_stays_and_unusable_entries_are_skipped() {
        assert_eq!(picked(&some(&[3.0, 4.0])), vec![[3.0, 4.0]]);
        assert_eq!(picked(&[Some(3.0), None, Some(4.0), Some(1e300), Some(9.0)]), vec![[3.0, 4.0]]);
        assert!(picked(&some(&[3.0])).is_empty());
    }

    /// The largest distance from the curve `annot` draws through `points` to the line it is picked by.
    fn stray(points: &[[f32; 2]]) -> f32 {
        let line = picked(&points.iter().flatten().map(|v| Some(f64::from(*v))).collect::<Vec<_>>());
        let point = |i: isize| points[i.clamp(0, points.len() as isize - 1) as usize];
        let mut most = 0.0_f32;
        for i in 0..points.len() as isize - 1 {
            let [p0, p1, p2, p3] = [-1, 0, 1, 2].map(|d| point(i + d));
            for step in 0..=257 {
                let t = step as f32 / 257.0;
                let at = |k: usize| {
                    let (a, b) = (p1[k] + (p2[k] - p0[k]) / 6.0, p2[k] - (p3[k] - p1[k]) / 6.0);
                    (1.0 - t).powi(3) * p1[k] + 3.0 * (1.0 - t).powi(2) * t * a + 3.0 * (1.0 - t) * t * t * b + t.powi(3) * p2[k]
                };
                let (x, y) = (at(0), at(1));
                let away = line.windows(2).map(|w| {
                    let (dx, dy) = (w[1][0] - w[0][0], w[1][1] - w[0][1]);
                    let along = (((x - w[0][0]) * dx + (y - w[0][1]) * dy) / (dx * dx + dy * dy).max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
                    (x - w[0][0] - along * dx).hypot(y - w[0][1] - along * dy)
                });
                most = most.max(away.fold(f32::MAX, f32::min));
            }
        }
        most
    }

    #[test]
    fn a_stroke_is_picked_along_the_curve_drawn() {
        let strokes: [&[[f32; 2]]; 6] = [
            &[[30.0, 30.0], [100.0, 110.0], [170.0, 30.0]],
            // Wide bends, a stroke that runs past its end and back, and a point close beside another.
            &[[0.0, 0.0], [1000.0, 2000.0], [2000.0, 0.0]],
            &[[0.0, 0.0], [100.0, 0.0], [101.0, 0.0], [102.0, 0.0]],
            &[[100.0, 100.0], [110.0, 100.0], [1000.0, 100.0]],
            &[[100.0, 100.0], [100.02, 100.0], [1000.0, 100.0]],
            &[[5.0, 5.0], [5.0, 5.0], [40.0, 60.0], [40.0, 60.0], [90.0, 5.0]],
        ];
        for points in strokes {
            assert!(stray(points) < 0.15, "{points:?} strays {}", stray(points));
        }
        assert_eq!(picked(&some(&[0.0, 0.0, 90.0, 0.0])).len(), 2, "two points are a line");
        assert_eq!(picked(&some(&[0.0, 0.0, 30.0, 0.0, 60.0, 0.0])).len(), 3, "a straight stroke needs no more");
    }

    #[test]
    fn many_drawings_sharing_a_long_stroke_run_out_and_stay_out() {
        let mut budget = PickBudget::default();
        let zeros = vec![Some(0.0); 1 << 20];
        let read = (0..1000).take_while(|_| budget.stroke(zeros.len(), zeros.iter().copied()).is_some()).count();
        assert!((1..50).contains(&read), "{read}");
        assert_eq!(budget.stroke(2, [Some(1.0), Some(2.0)]), None);
        // One stroke whose curve would take far more points than it has is given up before they are made.
        let zigzag: Vec<_> = (0..1 << 20).flat_map(|i| [f64::from(i % 2) * 1000.0, f64::from(i / 2 % 2) * 1000.0]).map(Some).collect();
        assert_eq!(PickBudget::default().stroke(zigzag.len(), zigzag), None);
        // One-point strokes keep little each, but not nothing.
        let mut budget = PickBudget::default();
        let read = (0..10_000_000).take_while(|_| budget.stroke(2, [Some(1.0), Some(2.0)]).is_some()).count();
        assert!(read < 1_000_000, "{read}");
        // With reads left but no room for a stroke's own cost, one with no point is past it too.
        assert_eq!(PickBudget { points: super::STROKE_COST - 1, ..PickBudget::default() }.stroke(0, []), None);
    }
}
