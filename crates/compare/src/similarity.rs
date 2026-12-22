//! Structural similarity (SSIM) of two renderings of a page: how alike they look, from 1 for
//! the same picture down toward 0 (or below, for an inverted one).
//!
//! The measure is Wang, Bovik, Sheikh and Simoncelli's (IEEE Transactions on Image Processing
//! 13(4), 2004) on BT.601 luma: an 11 × 11 Gaussian window (sigma 1.5), K1 = 0.01, K2 = 0.03
//! for 8-bit samples, averaged over every window wholly inside the image. An image narrower or
//! shorter than the window is scored as one window with equal weights.

use std::collections::VecDeque;

const WINDOW: usize = 11;
const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

/// The SSIM of RGBA image `b` against RGBA image `a`, both `(pixels, width, height)`, scored on
/// luma (alpha is ignored). `None` when the sizes differ, either image is empty, or a buffer is
/// shorter than its size says.
pub fn structural_similarity(a: (&[u8], u32, u32), b: (&[u8], u32, u32)) -> Option<f64> {
    let ((pa, w, h), (pb, wb, hb)) = (a, b);
    if (w, h) != (wb, hb) {
        return None;
    }
    let (w, h) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let len = w.checked_mul(h)?.checked_mul(4)?;
    if len == 0 || pa.len() < len || pb.len() < len {
        return None;
    }
    let (la, lb) = (luma(pa.get(..len)?), luma(pb.get(..len)?));
    sample_similarity(&la, &lb, (u32::try_from(w).ok()?, u32::try_from(h).ok()?), 1)
}

/// The SSIM of 8-bit image `b` against `a`, both `width` × `height` with `components`
/// interleaved samples a pixel: one component scored directly, three (RGB) on BT.601 luma, any
/// other count as the lowest score of its components, so each must pass. `None` when the size is
/// empty or either buffer's length isn't the size.
pub fn sample_similarity(a: &[u8], b: &[u8], (width, height): (u32, u32), components: usize) -> Option<f64> {
    let (w, h) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let len = w.checked_mul(h)?.checked_mul(components)?;
    if len == 0 || a.len() != len || b.len() != len {
        return None;
    }
    let score = |pa: &[u8], pb: &[u8]| if w < WINDOW || h < WINDOW { global_window(pa, pb).0 } else { windowed_ssim(pa, pb, w) };
    match components {
        1 => Some(score(a, b)),
        3 => Some(score(&luma_rgb(a), &luma_rgb(b))),
        n => (0..n)
            .map(|c| {
                let plane = |s: &[u8]| s.iter().skip(c).step_by(n).copied().collect::<Vec<_>>();
                score(&plane(a), &plane(b))
            })
            .reduce(f64::min),
    }
}

/// A window of the original whose luma variance (its squared spread, 0 to 16256) is above this
/// holds ink: a stroke or an edge. Paper, even with scanner grain, sits far below it.
const INK_VARIANCE: f64 = 200.0;
/// The share of the ink windows, worst first, that [`InkSimilarity::low`] is the edge of.
const WORST_SHARE: f64 = 0.05;
/// Buckets between -1 and 1 for the worst-share search: the value is found to 0.001, below.
const BINS: usize = 2048;

/// How alike two renderings are where the original has something to lose.
///
/// A page that is mostly blank scores near 1 as a whole whatever happens to its text, because
/// every blank window does: [`InkSimilarity::overall`] hides the damage. The other fields look
/// only at the windows of the original that hold ink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkSimilarity {
    /// The mean index over every window, as [`sample_similarity`] gives it.
    pub overall: f64,
    /// The mean index over the windows holding ink; `None` when the original has none.
    pub ink_mean: Option<f64>,
    /// The index the worst 5% of the ink windows stay at or above (found to 0.001, rounded
    /// down); `None` when the original has no ink.
    pub ink_low: Option<f64>,
    /// The share of windows that hold ink, 0 to 1.
    pub ink_share: f64,
}

impl InkSimilarity {
    /// The score a keep-if-similar target is held to: the lower of the ink windows' mean and
    /// their worst 5%, or [`overall`](Self::overall) when the original holds no ink at all.
    pub fn score(&self) -> f64 {
        match (self.ink_mean, self.ink_low) {
            (Some(mean), Some(low)) if mean.is_finite() && low.is_finite() => mean.min(low),
            _ => self.overall,
        }
    }
}

/// Running totals over the windows of one plane.
struct Tally {
    all: f64,
    windows: usize,
    ink: f64,
    ink_windows: usize,
    bins: Vec<usize>,
}

impl Tally {
    fn new() -> Self {
        Tally { all: 0.0, windows: 0, ink: 0.0, ink_windows: 0, bins: vec![0; BINS] }
    }

    fn add(&mut self, index: f64, variance_of_original: f64) {
        self.all += index;
        self.windows += 1;
        if variance_of_original > INK_VARIANCE {
            self.ink += index;
            self.ink_windows += 1;
            // A score that isn't a number is the worst there is.
            let at = if index.is_finite() { (index.clamp(-1.0, 1.0) + 1.0) / 2.0 * (BINS - 1) as f64 } else { 0.0 };
            if let Some(bin) = self.bins.get_mut(at as usize) {
                *bin += 1;
            }
        }
    }

    fn finish(self) -> InkSimilarity {
        let windows = self.windows.max(1) as f64;
        let overall = self.all / windows;
        if self.ink_windows == 0 {
            return InkSimilarity { overall, ink_mean: None, ink_low: None, ink_share: 0.0 };
        }
        let ink = self.ink_windows as f64;
        let worst = ((ink * WORST_SHARE).ceil() as usize).max(1);
        let (mut seen, mut low) = (0usize, -1.0);
        for (i, count) in self.bins.iter().enumerate() {
            seen += count;
            if seen >= worst {
                low = i as f64 / (BINS - 1) as f64 * 2.0 - 1.0;
                break;
            }
        }
        InkSimilarity { overall, ink_mean: Some(self.ink / ink), ink_low: Some(low), ink_share: ink / windows }
    }
}

fn plane_ink(a: &[u8], b: &[u8], w: usize, h: usize) -> InkSimilarity {
    let mut tally = Tally::new();
    if w < WINDOW || h < WINDOW {
        let (index, variance) = global_window(a, b);
        tally.add(index, variance);
    } else {
        for_each_window(a, b, w, |index, variance| tally.add(index, variance));
    }
    tally.finish()
}

/// [`sample_similarity`] with the ink-only scores beside it; components are handled the same
/// way, a plane count other than 1 or 3 taking the lowest of each field over its planes (the
/// ink share, the highest). `None` for the same inputs as [`sample_similarity`].
pub fn sample_ink_similarity(a: &[u8], b: &[u8], (width, height): (u32, u32), components: usize) -> Option<InkSimilarity> {
    let (w, h) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let len = w.checked_mul(h)?.checked_mul(components)?;
    if len == 0 || a.len() != len || b.len() != len {
        return None;
    }
    match components {
        1 => Some(plane_ink(a, b, w, h)),
        3 => Some(plane_ink(&luma_rgb(a), &luma_rgb(b), w, h)),
        n => (0..n)
            .map(|c| {
                let plane = |s: &[u8]| s.iter().skip(c).step_by(n).copied().collect::<Vec<_>>();
                plane_ink(&plane(a), &plane(b), w, h)
            })
            .reduce(|x, y| InkSimilarity {
                overall: x.overall.min(y.overall),
                ink_mean: lower(x.ink_mean, y.ink_mean),
                ink_low: lower(x.ink_low, y.ink_low),
                ink_share: x.ink_share.max(y.ink_share),
            }),
    }
}

/// The lower of two optional scores; one that is there beats one that isn't.
fn lower(x: Option<f64>, y: Option<f64>) -> Option<f64> {
    match (x, y) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

/// BT.601 luma of one pixel.
fn luma_of(r: u8, g: u8, b: u8) -> u8 {
    // 0 to 255 by construction.
    (0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)).round() as u8
}

/// BT.601 luma of each RGBA pixel.
fn luma(rgba: &[u8]) -> Vec<u8> {
    rgba.as_chunks::<4>().0.iter().map(|&[r, g, b, _]| luma_of(r, g, b)).collect()
}

/// BT.601 luma of each RGB pixel.
fn luma_rgb(rgb: &[u8]) -> Vec<u8> {
    rgb.as_chunks::<3>().0.iter().map(|&[r, g, b]| luma_of(r, g, b)).collect()
}

/// The normalised 11-tap Gaussian, sigma 1.5.
fn kernel() -> [f64; WINDOW] {
    let mut k = [0.0; WINDOW];
    for (i, v) in k.iter_mut().enumerate() {
        let d = i as f64 - 5.0;
        *v = (-(d * d) / (2.0 * 1.5 * 1.5)).exp();
    }
    let sum: f64 = k.iter().sum();
    k.map(|v| v / sum)
}

/// Windowed means of x, y, x², y² and xy.
type Moments = [f64; 5];

fn index_of([mx, my, xx, yy, xy]: Moments) -> f64 {
    let (vx, vy, cxy) = (xx - mx * mx, yy - my * my, xy - mx * my);
    ((2.0 * mx * my + C1) * (2.0 * cxy + C2)) / ((mx * mx + my * my + C1) * (vx + vy + C2))
}

fn add_weighted(sum: &mut Moments, k: f64, (p, q): (f64, f64)) {
    for (s, v) in sum.iter_mut().zip([p, q, p * p, q * q, p * q]) {
        *s += k * v;
    }
}

/// The horizontal moments of every window along one row.
fn row_moments(k: &[f64; WINDOW], a: &[u8], b: &[u8]) -> Vec<Moments> {
    a.windows(WINDOW)
        .zip(b.windows(WINDOW))
        .map(|(wa, wb)| {
            let mut m = [0.0; 5];
            for ((kt, p), q) in k.iter().zip(wa).zip(wb) {
                add_weighted(&mut m, *kt, (f64::from(*p), f64::from(*q)));
            }
            m
        })
        .collect()
}

/// Calls `visit(index, variance_of_a)` for every full window, in order. The Gaussian is
/// separable, so rows are filtered once and the last 11 are kept: memory is 11 rows of moments,
/// not the image.
fn for_each_window(a: &[u8], b: &[u8], w: usize, mut visit: impl FnMut(f64, f64)) {
    let k = kernel();
    let mut lines = a.chunks_exact(w).zip(b.chunks_exact(w)).map(|(ra, rb)| row_moments(&k, ra, rb));
    let mut rows: VecDeque<Vec<Moments>> = lines.by_ref().take(WINDOW).collect();
    loop {
        let mut column = vec![[0.0; 5]; w.saturating_sub(WINDOW - 1)];
        for (row, kt) in rows.iter().zip(&k) {
            for (sum, m) in column.iter_mut().zip(row) {
                for (s, v) in sum.iter_mut().zip(m) {
                    *s += kt * v;
                }
            }
        }
        for m in &column {
            visit(index_of(*m), m[2] - m[0] * m[0]);
        }
        let Some(next) = lines.next() else { break };
        rows.pop_front();
        rows.push_back(next);
    }
}

/// The mean index over every full window.
fn windowed_ssim(a: &[u8], b: &[u8], w: usize) -> f64 {
    let (mut total, mut count) = (0.0, 0usize);
    for_each_window(a, b, w, |index, _| {
        total += index;
        count += 1;
    });
    total / count.max(1) as f64
}

/// One equal-weight window over the whole image: its index and the variance of `a`.
fn global_window(a: &[u8], b: &[u8]) -> (f64, f64) {
    let mut m = [0.0; 5];
    for (p, q) in a.iter().zip(b) {
        add_weighted(&mut m, 1.0, (f64::from(*p), f64::from(*q)));
    }
    let n = a.len().max(1) as f64;
    let m = m.map(|v| v / n);
    (index_of(m), m[2] - m[0] * m[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `w` × `h` RGBA picture with detail everywhere, each pixel moved by `noise(i)`.
    fn picture(w: u32, h: u32, noise: impl Fn(usize) -> i16) -> Vec<u8> {
        (0..(w * h) as usize)
            .flat_map(|i| {
                let (x, y) = (i % w as usize, i / w as usize);
                let v = ((x * 7 + y * 13) % 200) as i16 + 28 + noise(i);
                let v = v.clamp(0, 255) as u8;
                [v, v, v, 255]
            })
            .collect()
    }

    #[test]
    fn identical_pictures_score_highest_and_more_damage_scores_lower() {
        for (w, h) in [(40, 30), (5, 7)] {
            let a = picture(w, h, |_| 0);
            let same = structural_similarity((&a, w, h), (&a, w, h)).unwrap_or(0.0);
            let flip = |amp: i16| move |i: usize| if i.is_multiple_of(2) { amp } else { -amp };
            let light = picture(w, h, flip(4));
            let heavy = picture(w, h, flip(40));
            let light = structural_similarity((&a, w, h), (&light, w, h)).unwrap_or(1.0);
            let heavy = structural_similarity((&a, w, h), (&heavy, w, h)).unwrap_or(1.0);
            assert!(same > light && light > heavy, "{w}x{h}: {same} {light} {heavy}");
        }
    }

    #[test]
    fn samples_are_scored_by_their_components() {
        let (w, h) = (16u32, 12u32);
        let grey: Vec<u8> = (0..w * h).map(|i| ((i * 37) % 200) as u8 + 20).collect();
        let rgb: Vec<u8> = grey.iter().flat_map(|&v| [v, v, v]).collect();
        assert_eq!(sample_similarity(&grey, &grey, (w, h), 1), Some(1.0));
        assert_eq!(sample_similarity(&rgb, &rgb, (w, h), 3), Some(1.0));
        let damaged: Vec<u8> = grey.iter().enumerate().map(|(i, &v)| if i % 2 == 0 { v.saturating_add(40) } else { v.saturating_sub(40) }).collect();
        let low = sample_similarity(&grey, &damaged, (w, h), 1).unwrap_or(1.0);
        assert!(low < 0.9, "{low}");
        // Two components: one damaged plane fails the pair.
        let pair: Vec<u8> = grey.iter().flat_map(|&v| [v, v]).collect();
        let one_bad: Vec<u8> = grey.iter().zip(&damaged).flat_map(|(&v, &d)| [v, d]).collect();
        assert_eq!(sample_similarity(&pair, &one_bad, (w, h), 2), Some(low));
        // RGB is scored on luma: red up 38 and blue down 100 keeps BT.601 luma within rounding,
        // so the pair passes, though the red plane alone, shifted throughout, scores lower.
        let before: Vec<u8> = grey.iter().flat_map(|&v| [v / 2, v, 150]).collect();
        let after: Vec<u8> = grey.iter().flat_map(|&v| [v / 2 + 38, v, 50]).collect();
        let rgb_score = sample_similarity(&before, &after, (w, h), 3).unwrap_or(0.0);
        let red = |px: &[u8]| px.iter().step_by(3).copied().collect::<Vec<_>>();
        let red_score = sample_similarity(&red(&before), &red(&after), (w, h), 1).unwrap_or(1.0);
        assert!(rgb_score > 0.99 && red_score < 0.95, "{rgb_score} {red_score}");
        assert_eq!(sample_similarity(&grey, &grey[1..], (w, h), 1), None, "short");
        assert_eq!(sample_similarity(&[], &[], (0, 0), 1), None, "empty");
        assert_eq!(sample_similarity(&grey, &grey, (u32::MAX, u32::MAX), 7), None, "absurd size");
    }

    #[test]
    fn pictures_that_cannot_be_compared_have_no_score() {
        let a = picture(20, 20, |_| 0);
        assert_eq!(structural_similarity((&a, 20, 20), (&a, 20, 19)), None, "sizes differ");
        assert_eq!(structural_similarity((&a, 20, 20), (&a[..40], 20, 20)), None, "buffer short");
        assert_eq!(structural_similarity((&[], 0, 0), (&[], 0, 0)), None, "empty");
        assert_eq!(structural_similarity((&a, u32::MAX, u32::MAX), (&a, u32::MAX, u32::MAX)), None, "absurd size");
    }

    /// A white `w` × `h` page with rows of thin text-like strokes: 2-pixel stems, 9 tall.
    fn text_page(w: usize, h: usize) -> Vec<u8> {
        let mut px = vec![255u8; w * h];
        for top in (12..h.saturating_sub(20)).step_by(60) {
            for x in (10..w.saturating_sub(10)).step_by(24) {
                for y in top..top + 9 {
                    for dx in 0..2 {
                        px[y * w + x + dx] = 20;
                    }
                }
            }
        }
        px
    }

    /// `px` with each sample the mean of its 5 × 5 neighbourhood: strokes smeared pale.
    fn smeared(px: &[u8], w: usize, h: usize) -> Vec<u8> {
        (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as isize, (i / w) as isize);
                let (mut sum, mut n) = (0u32, 0u32);
                for (nx, ny) in (-2..=2).flat_map(|dy| (-2..=2).map(move |dx| (x + dx, y + dy))) {
                    if (0..w as isize).contains(&nx) && (0..h as isize).contains(&ny) {
                        sum += u32::from(px[ny as usize * w + nx as usize]);
                        n += 1;
                    }
                }
                (sum / n) as u8
            })
            .collect()
    }

    #[test]
    fn a_smeared_white_page_scores_high_overall_and_low_on_its_ink() {
        let (w, h) = (240usize, 200usize);
        let page = text_page(w, h);
        let smear = smeared(&page, w, h);
        let size = (w as u32, h as u32);
        let overall = sample_similarity(&page, &smear, size, 1).unwrap_or(0.0);
        let ink = sample_ink_similarity(&page, &smear, size, 1).unwrap();
        assert_eq!(ink.overall, overall, "the overall score is the one sample_similarity gives");
        assert!(overall >= 0.9, "the blank paper hides the damage: {overall}");
        assert!(ink.ink_share > 0.0 && ink.ink_share < 0.5, "{}", ink.ink_share);
        assert!(ink.score() < 0.8, "{ink:?}");
        assert!(ink.ink_low.unwrap_or(1.0) <= ink.ink_mean.unwrap_or(0.0), "{ink:?}");
    }

    #[test]
    fn a_page_with_no_ink_is_scored_as_a_whole() {
        let (w, h) = (60usize, 40usize);
        let blank = vec![255u8; w * h];
        let grain: Vec<u8> = (0..w * h).map(|i| 250 + (i % 3) as u8).collect();
        let ink = sample_ink_similarity(&blank, &grain, (w as u32, h as u32), 1).unwrap();
        assert_eq!((ink.ink_mean, ink.ink_low, ink.ink_share), (None, None, 0.0));
        assert_eq!(ink.score(), ink.overall);
        let same = sample_ink_similarity(&grain, &grain, (w as u32, h as u32), 1).unwrap();
        assert_eq!((same.ink_mean, same.score()), (None, 1.0), "faint grain isn't ink");
    }

    #[test]
    fn ink_scores_follow_the_same_input_rules_and_components() {
        let (w, h) = (240usize, 200usize);
        let page = text_page(w, h);
        let size = (w as u32, h as u32);
        let same = sample_ink_similarity(&page, &page, size, 1).unwrap();
        assert!(same.score() > 0.999, "{same:?}");
        let rgb: Vec<u8> = page.iter().flat_map(|&v| [v, v, v]).collect();
        assert_eq!(sample_ink_similarity(&rgb, &rgb, size, 3), Some(same));
        let bad: Vec<u8> = smeared(&page, w, h);
        let pair: Vec<u8> = page.iter().flat_map(|&v| [v, v]).collect();
        let one_bad: Vec<u8> = page.iter().zip(&bad).flat_map(|(&v, &d)| [v, d]).collect();
        let worst = sample_ink_similarity(&page, &bad, size, 1).unwrap();
        assert_eq!(sample_ink_similarity(&pair, &one_bad, size, 2).map(|s| s.score()), Some(worst.score()), "one damaged plane fails the pair");
        assert_eq!(sample_ink_similarity(&page, &page[1..], size, 1), None, "short");
        assert_eq!(sample_ink_similarity(&[], &[], (0, 0), 1), None, "empty");
        assert_eq!(sample_ink_similarity(&page, &page, (u32::MAX, u32::MAX), 7), None, "absurd size");
        // Narrower than a window: one window over the whole image.
        let tiny = [0u8, 255, 0, 255, 0, 255];
        assert!(sample_ink_similarity(&tiny, &tiny, (3, 2), 1).is_some_and(|s| s.ink_mean == Some(1.0) && s.ink_low.is_some()));
    }
}
