//! The strokes of an `/InkList` (ISO 32000-2 §12.5.6.13) as a viewer picks them, read by one rule.
//!
//! The inspector and the comment summaries both list ink strokes; they go through [`pick_stroke`]
//! so a drawing is picked in the same places however its comment was read.

/// Points of a stroke nearer to the last one kept than this are left out: a pen reports far more
/// points than finding the stroke under the pointer needs.
const PICK_SPACING: f32 = 1.0;

/// One stroke's points in user space, given the entries of its array in order (`None` for an entry
/// that is not a number): its first and last point and those between at least a point apart. Entries
/// that are not numbers `f32` can hold are skipped; an odd one at the end is dropped.
pub fn pick_stroke<I: IntoIterator<Item = Option<f64>>>(entries: I) -> Vec<[f32; 2]> {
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

#[cfg(test)]
mod tests {
    use super::pick_stroke;

    fn some(v: &[f64]) -> Vec<Option<f64>> {
        v.iter().copied().map(Some).collect()
    }

    #[test]
    fn close_points_are_thinned_and_both_ends_kept() {
        let long: Vec<f64> = (0..=100).flat_map(|i| [f64::from(i) * 0.1, 5.0]).collect();
        let thinned = pick_stroke(some(&long));
        assert_eq!((thinned.first(), thinned.last()), (Some(&[0.0, 5.0]), Some(&[10.0, 5.0])));
        assert!(thinned.len() <= 12, "{thinned:?}");
        assert_eq!(pick_stroke(some(&[1.0, 2.0, 1.2, 2.0])), vec![[1.0, 2.0], [1.2, 2.0]]);
    }

    #[test]
    fn a_dot_stays_and_unusable_entries_are_skipped() {
        assert_eq!(pick_stroke(some(&[3.0, 4.0])), vec![[3.0, 4.0]]);
        assert_eq!(pick_stroke([Some(3.0), None, Some(4.0), Some(1e300), Some(9.0)]), vec![[3.0, 4.0]]);
        assert!(pick_stroke(some(&[3.0])).is_empty());
    }
}
