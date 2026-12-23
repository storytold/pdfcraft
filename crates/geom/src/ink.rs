//! The strokes of an `/InkList` (ISO 32000-2 §12.5.6.13) as a viewer picks them, read by one rule.
//!
//! The inspector and the comment summaries both list ink strokes; they go through [`PickBudget`]
//! so a drawing is picked in the same places however its comment was read.

/// Points of a stroke nearer to the last one kept than this are left out: a pen reports far more
/// points than finding the stroke under the pointer needs.
const PICK_SPACING: f32 = 1.0;

/// Points farther apart than this get points of the curve drawn between them.
const CURVE_SPACING: f32 = 4.0;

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
    /// that is not a number): its first and last point and those between at least a point apart, with
    /// points of the smooth curve it is drawn as where they are far apart. Entries that are not
    /// numbers `f32` can hold are skipped; an odd one at the end is dropped. `None` once the budget
    /// is spent, which it then stays.
    pub fn stroke<I: IntoIterator<Item = Option<f64>>>(&mut self, len: usize, entries: I) -> Option<Vec<[f32; 2]>> {
        let Some(reads) = self.reads.checked_sub(len.saturating_add(STROKE_COST)) else {
            self.reads = 0;
            return None;
        };
        self.reads = reads;
        let points = curve(thinned(entries.into_iter().take(len)));
        let Some(left) = self.points.checked_sub(points.len() + STROKE_COST) else {
            self.reads = 0;
            return None;
        };
        self.points = left;
        Some(points)
    }
}

fn thinned<I: IntoIterator<Item = Option<f64>>>(entries: I) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    let mut skipped = None;
    let mut entries = entries.into_iter().flatten().map(|v| v as f32).filter(|v| v.is_finite());
    while let (Some(x), Some(y)) = (entries.next(), entries.next()) {
        if out.last().is_some_and(|[a, b]| (x - a).hypot(y - b) < PICK_SPACING) {
            skipped = Some([x, y]);
        } else {
            out.push([x, y]);
            skipped = None;
        }
    }
    out.extend(skipped);
    out
}

/// `points` with the curve drawn through them (`pdfcraft_annot`'s `smooth_segments`: a sixth of the
/// way between a point's neighbours to each control) where two are far apart. Two points are a line.
fn curve(points: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    let [first, _, .., last] = points[..] else { return points };
    let mut out = Vec::with_capacity(points.len());
    for (i, pair) in points.windows(2).enumerate() {
        let [p1, p2] = [pair[0], pair[1]];
        out.push(p1);
        if (p2[0] - p1[0]).hypot(p2[1] - p1[1]) <= CURVE_SPACING {
            continue;
        }
        let p0 = i.checked_sub(1).and_then(|i| points.get(i)).copied().unwrap_or(first);
        let p3 = points.get(i + 2).copied().unwrap_or(last);
        for t in [0.25_f32, 0.5, 0.75] {
            let u = 1.0 - t;
            let at = |k: usize| {
                let (a, b) = (p1[k] + (p2[k] - p0[k]) / 6.0, p2[k] - (p3[k] - p1[k]) / 6.0);
                u * u * u * p1[k] + 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t * p2[k]
            };
            out.push([at(0), at(1)]);
        }
    }
    out.push(last);
    out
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
        let long: Vec<f64> = (0..=100).flat_map(|i| [f64::from(i) * 0.1, 5.0]).collect();
        let thinned = picked(&some(&long));
        assert_eq!((thinned.first(), thinned.last()), (Some(&[0.0, 5.0]), Some(&[10.0, 5.0])));
        assert!(thinned.len() <= 12, "{thinned:?}");
        assert_eq!(picked(&some(&[1.0, 2.0, 1.2, 2.0])), vec![[1.0, 2.0], [1.2, 2.0]]);
    }

    #[test]
    fn a_dot_stays_and_unusable_entries_are_skipped() {
        assert_eq!(picked(&some(&[3.0, 4.0])), vec![[3.0, 4.0]]);
        assert_eq!(picked(&[Some(3.0), None, Some(4.0), Some(1e300), Some(9.0)]), vec![[3.0, 4.0]]);
        assert!(picked(&some(&[3.0])).is_empty());
    }

    #[test]
    fn points_far_apart_follow_the_curve_drawn_through_them() {
        let arch = picked(&some(&[30.0, 30.0, 100.0, 110.0, 170.0, 30.0]));
        // Halfway along the first curve: well above the straight line between its ends.
        assert!(arch.iter().any(|p| (p[0] - 60.625).abs() < 0.01 && (p[1] - 75.0).abs() < 0.01), "{arch:?}");
        assert_eq!(picked(&some(&[0.0, 0.0, 90.0, 0.0])).len(), 2, "two points are a line");
    }

    #[test]
    fn many_drawings_sharing_a_long_stroke_run_out_and_stay_out() {
        let mut budget = PickBudget::default();
        let zeros = vec![Some(0.0); 1 << 20];
        let read = (0..1000).take_while(|_| budget.stroke(zeros.len(), zeros.iter().copied()).is_some()).count();
        assert!((1..50).contains(&read), "{read}");
        assert_eq!(budget.stroke(2, [Some(1.0), Some(2.0)]), None);
        // One-point strokes keep little each, but not nothing.
        let mut budget = PickBudget::default();
        let read = (0..10_000_000).take_while(|_| budget.stroke(2, [Some(1.0), Some(2.0)]).is_some()).count();
        assert!(read < 1_000_000, "{read}");
    }
}
