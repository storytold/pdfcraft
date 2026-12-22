//! Keep-if-similar JPEG: the lowest JPEG quality, up to the one the settings ask for, whose
//! decoded samples still score at least a structural similarity (SSIM) target against the samples
//! being written ([`pdfcraft_compare::sample_similarity`]).
//!
//! Quality is bisected on the assumption that SSIM rises with it, near enough; that bounds the
//! work to about eight encodes and decodes an image. Each trial JPEG is paid from the run's image
//! allowance; a search the allowance cuts short gives no verdict, and the image is refused.

use pdfcraft_cos::ImageBudget;

use crate::{JpegSimilarity, WhenMissed};

/// The outcome of a search for one image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    /// Write the JPEG at this quality.
    Quality(u8),
    /// No quality up to the ceiling reached the target and the settings keep the image as it is.
    Keep,
}

/// What the search found: the pick, and whether the target was missed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    pub pick: Pick,
    pub missed: bool,
}

/// The lowest quality in `1..=ceiling` whose `score` reaches `target`, by bisection; `score(q)`
/// is `None` when the trial couldn't be made. A ceiling that scores below `target` is `missed`,
/// and then `when_missed` says what to do; a ceiling that can't be scored at all has no verdict
/// ([`Unsearched::Unscored`]). A failed trial below the ceiling counts as not passing.
pub(crate) fn search(ceiling: u8, target: f64, when_missed: WhenMissed, mut score: impl FnMut(u8) -> Option<f64>) -> Result<Found, Unsearched> {
    let ceiling = ceiling.clamp(1, 100);
    let passes = |s: Option<f64>| s.is_some_and(|s| s >= target);
    let top = score(ceiling).ok_or(Unsearched::Unscored)?;
    if top < target {
        let pick = match when_missed {
            WhenMissed::KeepImage => Pick::Keep,
            WhenMissed::WriteAtQuality => Pick::Quality(ceiling),
        };
        return Ok(Found { pick, missed: true });
    }
    let (mut lo, mut hi) = (1u8, ceiling);
    while lo < hi {
        // lo < hi <= 100: no overflow.
        let mid = lo + (hi - lo) / 2;
        if passes(score(mid)) {
            hi = mid;
        } else {
            lo = mid.saturating_add(1);
        }
    }
    Ok(Found { pick: Pick::Quality(hi), missed: false })
}

/// The quality to write `px` (8-bit, `n` components, `w` × `h`) at, searched below `ceiling`
/// for `similarity`; [`Unsearched::Invalid`] when the target isn't a fraction above 0 and at most
/// 1, [`Unsearched::Unscored`] when the ceiling trial can't be made (both: the ceiling is written
/// as without a target), [`Unsearched::Interrupted`] when the allowance cut the search short (no
/// verdict, so no replacement).
pub(crate) fn jpeg_quality(
    px: &[u8],
    (n, w, h): (usize, u32, u32),
    ceiling: u8,
    similarity: JpegSimilarity,
    budget: &mut ImageBudget,
) -> Result<Found, Unsearched> {
    let target = similarity.target;
    if !(target.is_finite() && target > 0.0 && target <= 1.0) {
        return Err(Unsearched::Invalid);
    }
    let bytes = u64::try_from(px.len()).map_err(|_| Unsearched::Invalid)?;
    let mut refused = false;
    let score = |q: u8| {
        if refused {
            return None;
        }
        let data = crate::images::jpeg(px, n, w, h, q)?;
        if !budget.pay_jpeg(bytes, &data) {
            refused = true;
            return None;
        }
        let back = crate::images::jpeg_samples(&data, usize::try_from(w).ok()?, usize::try_from(h).ok()?, n, n == 3)?;
        pdfcraft_compare::sample_similarity(px, &back, (w, h), n)
    };
    let found = search(ceiling, target, similarity.when_missed, score);
    // A search the allowance cut short has no verdict: the image is refused, not dissimilar.
    if refused { Err(Unsearched::Interrupted) } else { found }
}

/// Why [`jpeg_quality`] has no verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unsearched {
    /// The target isn't a fraction above 0 and at most 1.
    Invalid,
    /// The allowance ran out part-way through the trials.
    Interrupted,
    /// The ceiling trial couldn't be encoded, decoded or scored: similarity was never measured.
    Unscored,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear(q: u8) -> Option<f64> {
        Some(f64::from(q) / 100.0)
    }

    #[test]
    fn the_search_finds_the_lowest_passing_quality() {
        let mut trials = 0;
        let found = search(100, 0.95, WhenMissed::KeepImage, |q| {
            trials += 1;
            linear(q)
        });
        assert_eq!(found, Ok(Found { pick: Pick::Quality(95), missed: false }));
        assert!(trials <= 8, "{trials}");
    }

    #[test]
    fn a_missed_target_keeps_the_image_or_writes_the_ceiling() {
        assert_eq!(search(60, 0.99, WhenMissed::KeepImage, linear), Ok(Found { pick: Pick::Keep, missed: true }));
        assert_eq!(search(60, 0.99, WhenMissed::WriteAtQuality, linear), Ok(Found { pick: Pick::Quality(60), missed: true }));
    }

    #[test]
    fn a_ceiling_that_cannot_be_scored_is_no_verdict_not_a_miss() {
        assert_eq!(search(60, 0.5, WhenMissed::KeepImage, |_| None), Err(Unsearched::Unscored));
        assert_eq!(search(60, 0.5, WhenMissed::WriteAtQuality, |_| None), Err(Unsearched::Unscored));
    }

    #[test]
    fn a_wide_image_the_encoder_rejects_is_not_dissimilar() {
        // 70000 wide: past the JPEG codec's 65535 side limit, so no trial can be made; a codec
        // that lifts the limit makes this test stale, not the code wrong.
        let px = vec![128u8; 70_000 * 64];
        let s = JpegSimilarity { target: 0.9, when_missed: WhenMissed::KeepImage };
        let mut budget = ImageBudget::with_work(u64::MAX);
        assert_eq!(jpeg_quality(&px, (1, 70_000, 64), 60, s, &mut budget), Err(Unsearched::Unscored));
    }

    #[test]
    fn a_target_met_only_at_the_ceiling_picks_the_ceiling() {
        assert_eq!(search(60, 0.6, WhenMissed::KeepImage, linear), Ok(Found { pick: Pick::Quality(60), missed: false }));
        assert_eq!(search(1, 0.01, WhenMissed::KeepImage, linear), Ok(Found { pick: Pick::Quality(1), missed: false }));
    }

    #[test]
    fn a_target_that_is_not_a_fraction_searches_nothing() {
        let px = vec![128u8; 64 * 64];
        let mut budget = ImageBudget::with_work(u64::MAX);
        for target in [0.0, -0.5, 1.5, f64::NAN, f64::INFINITY] {
            let s = JpegSimilarity { target, when_missed: WhenMissed::KeepImage };
            assert_eq!(jpeg_quality(&px, (1, 64, 64), 60, s, &mut budget), Err(Unsearched::Invalid), "{target}");
        }
    }

    #[test]
    fn trials_are_paid_from_the_allowance() {
        let px: Vec<u8> = (0..64 * 64).map(|i| (i * 7 % 251) as u8).collect();
        let s = JpegSimilarity { target: 0.5, when_missed: WhenMissed::KeepImage };
        let mut spent = ImageBudget::with_work(0);
        assert_eq!(jpeg_quality(&px, (1, 64, 64), 60, s, &mut spent), Err(Unsearched::Interrupted), "refused, not dissimilar");
        let mut ample = ImageBudget::with_work(u64::MAX);
        assert!(matches!(jpeg_quality(&px, (1, 64, 64), 60, s, &mut ample), Ok(Found { pick: Pick::Quality(_), missed: false })));
    }
}
