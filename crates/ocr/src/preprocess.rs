//! Preprocessing: a pure function between the page raster and recognition, in fixed order —
//! (a) orientation, (b) DPI normalization, (c) deskew, (d) denoise, (e) binarization. All but
//! (b) are opt-in, and denoise takes single specks off right after (a), at the scan's own
//! resolution. Normalization exists for those steps (their windows and thresholds are
//! calibrated for 300 dpi), so it runs only when at least one of them is on: with every step
//! off the raster is handed to the engines exactly as it was rendered. (Enlarging a render
//! on its own changes what the models read: a 72 dpi scan of "due: €250" read as "ue: ?250"
//! after a 4× bilinear enlargement.) Everything is plain Rust on the RGBA raster: no
//! Leptonica, no process, no new dependencies.
//!
//! Every geometric step records its inverse; the result carries one exact
//! [`InverseTransform`] (an affine map, composed in f64), and callers map every word box
//! through it back to the *original* raster coordinates before placing the words.
//!
//! The heuristics are deliberately conservative and panic-free: an image too small to judge,
//! a blank page, or a score without a clear margin is a no-op, never a guess.

use crate::{MAX_PIXELS, MAX_SIDE, OcrError, OcrImage};
use std::ops::Range;

/// The four opt-in steps. All off by default: a scan is passed through as rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreprocessOptions {
    /// Detect pages scanned at 90°/180°/270° and turn them upright.
    pub auto_rotate: bool,
    /// Straighten skewed text lines.
    pub deskew: bool,
    /// Remove scan noise: a 3×3 median filter on a noisy page; on a page with a few specks all over,
    /// those of up to 2×2 pixels, with the median too where they are hard to tell from the parts of
    /// letters; and on a clean one isolated pixels only, at 300 dpi or more (under that, a full stop
    /// can be a single pixel, and stays).
    pub denoise: bool,
    /// Sauvola binarization (window 8, k 0.34); a page already in black and white, blended
    /// edges included, is left alone.
    pub binarize: bool,
}

impl PreprocessOptions {
    /// Whether any step is on (and so the raster is normalized to 300 dpi first).
    pub fn any(&self) -> bool {
        self.auto_rotate || self.deskew || self.denoise || self.binarize
    }
}

/// A preprocessed raster: the image to recognize, the exact way back to the input raster, and
/// the resolution the image now stands for.
#[derive(Debug)]
pub struct Preprocessed {
    pub image: OcrImage,
    /// Maps pixel coordinates in [`Preprocessed::image`] back to the input raster's.
    pub inverse_transform: InverseTransform,
    /// The image's resolution in dots per inch: 300 after normalization (only when a step is
    /// on), or the source's own
    /// when it already rendered at 300 or more.
    pub dpi: f32,
}

/// Preprocess `image` (rendered at `source_dpi`) per `options`, in the fixed order. The image
/// is consumed: the common path (every step off, or a no-op) hands the raster back without
/// copying it, and a step that rewrites pixels replaces it.
pub fn preprocess(image: OcrImage, source_dpi: f32, options: &PreprocessOptions) -> Result<Preprocessed, OcrError> {
    let mut current = image;
    let mut inverse = InverseTransform::identity();
    // A broken dpi (zero, negative, NaN) counts as 300.
    let mut dpi = if source_dpi.is_finite() && source_dpi >= 1.0 { source_dpi } else { 300.0 };
    // 300 dpi worked out in f32 from the page's size can come out as 299.99997.
    if (dpi - 300.0).abs() < 0.01 {
        dpi = 300.0;
    }
    // What the page needs is judged on the pixels as scanned: enlarging turns the hard edges of
    // a black-and-white page grey and smooths noise.
    let binarize = options.binarize && !is_bilevel(&grayscale(&current), current.width as usize, current.height as usize);
    let options = PreprocessOptions { binarize, ..*options };
    // How much a scan under 300 dpi is enlarged for the steps that need letter-sized strokes.
    let scale = f64::from(300.0 / dpi);
    // (a) Orientation: turn 90/180/270 scans upright (opt-in, skipped for small images). It comes
    // before the specks go: a decimal point is told from dust by the strokes beside and below it.
    if options.auto_rotate {
        let (w, h) = (current.width, current.height);
        let turns = if dpi < 300.0 { detect_orientation(&resize_bilinear(&current, scale)?) } else { detect_orientation(&current) };
        if turns != 0 {
            current = rotate_quarter_turns(&current, turns);
            inverse = compose(&inverse, &inverse_quarter_turns(turns, w, h));
        }
    }
    let (w, h) = (current.width as usize, current.height as usize);
    let gray = if options.denoise { grayscale(&current) } else { Vec::new() };
    let noisy = options.denoise && is_noisy(&gray, w, h);
    let dust = if options.denoise && !noisy { find_dust(&gray, w, h) } else { None };
    let mut median = noisy;
    if options.denoise && !noisy {
        current = match dust {
            // At 300 dpi ordinary type is larger than dust, and dense dust would spoil the letters more
            // than taking the end pixels of thin strokes does.
            Some(kind) if kind == Dust::Dense || (kind == Dust::Fine && dpi >= 300.0) => median3(&current, |x, y| is_speck(&gray, w, h, x, y, 1)),
            Some(Dust::Coarse) if dpi >= 300.0 => median3(&current, |x, y| is_speck(&gray, w, h, x, y, 1) || in_small_group(&gray, w, h, x, y, 2)),
            // Under 300 dpi decimal points, dots and broken strokes are as small as dust.
            // The marks of 8 point type are a single pixel at 150 dpi and more at 200.
            Some(Dust::Fine) => median3(&current, |x, y| is_fine_dust(&gray, w, h, x, y, dpi < 175.0)),
            // The specks clear of the type go, and the median smooths what is left.
            Some(_) => {
                median = true;
                median3(&current, |x, y| stands_clear(&gray, w, h, x, y))
            }
            None if dpi >= 300.0 => median3(&current, |x, y| is_speck(&gray, w, h, x, y, 0)),
            // Under 300 dpi a lone pixel can be a decimal point or the dot of an "i", so it stays.
            None => current,
        };
    }
    drop(gray);
    // (b) DPI normalization: for the steps below, a scan under 300 dpi is enlarged by 300/src so
    // they see letter-sized strokes. With every step off nothing is resampled.
    if options.any() && dpi < 300.0 {
        current = resize_bilinear(&current, scale)?;
        inverse = compose(&inverse, &InverseTransform::scale(1.0 / scale));
        dpi = 300.0;
    }
    // (c) Deskew: straighten skewed lines (opt-in; no-op under 64 px, blank, or without a
    // clear margin or below 0.1°).
    if options.deskew
        && let Some(angle) = estimate_skew(&current)
    {
        let (straightened, back) = deskew_rotate(&current, angle);
        current = straightened;
        inverse = compose(&inverse, &back);
    }
    // (d) Denoise: 3×3 median with edge clamping (opt-in; dimensions never change). Any other
    // page only lost its specks, above: a median erases strokes one pixel wide.
    if median {
        current = median3(&current, |_, _| true);
    }
    // (e) Binarize: Sauvola (window 8, k 0.34) via an integral image (opt-in); dark ink stays
    // dark and paper stays light. A no-op on a page that is already black and white.
    if options.binarize {
        current = sauvola(&current);
    }
    Ok(Preprocessed { image: current, inverse_transform: inverse, dpi })
}

/// An affine map `(x, y) → (a·x + c·y + e, b·x + d·y + f)`, composed in f64 so mapping a
/// word box back is exact up to float rounding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InverseTransform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl InverseTransform {
    pub fn identity() -> InverseTransform {
        InverseTransform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 }
    }

    fn scale(s: f64) -> InverseTransform {
        InverseTransform { a: s, b: 0.0, c: 0.0, d: s, e: 0.0, f: 0.0 }
    }

    /// `compose(outer, inner)` maps `p` to `outer(inner(p))`: the accumulated inverse of the
    /// earlier steps is the outer map (their spaces come later in the round trip), so each
    /// step calls `compose(&inverse, &this_step_inverse)`. The scale step, for instance,
    /// happens first, so its inverse is applied last: `scale⁻¹(rotate⁻¹(p))`.
    fn compose_(outer: &InverseTransform, inner: &InverseTransform) -> InverseTransform {
        InverseTransform {
            a: outer.a * inner.a + outer.c * inner.b,
            b: outer.b * inner.a + outer.d * inner.b,
            c: outer.a * inner.c + outer.c * inner.d,
            d: outer.b * inner.c + outer.d * inner.d,
            e: outer.a * inner.e + outer.c * inner.f + outer.e,
            f: outer.b * inner.e + outer.d * inner.f + outer.f,
        }
    }

    /// Map a point from the processed image back to the input raster.
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    /// Map a word box `[left, top, right, bottom]` back to the input raster: the four corners
    /// go through [`Self::apply`] and their bounding box is rounded outward to whole pixels.
    /// A box with no finite corners comes back unchanged (garbage in, garbage out — never a
    /// panic).
    pub fn map_rect(&self, rect: [f32; 4]) -> [f32; 4] {
        let corners = [(rect[0], rect[1]), (rect[2], rect[1]), (rect[0], rect[3]), (rect[2], rect[3])];
        let mut lo = (f64::INFINITY, f64::INFINITY);
        let mut hi = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut finite = false;
        for (x, y) in corners {
            if !(x.is_finite() && y.is_finite()) {
                continue;
            }
            let (mx, my) = self.apply(f64::from(x), f64::from(y));
            if mx.is_finite() && my.is_finite() {
                finite = true;
                lo = (lo.0.min(mx), lo.1.min(my));
                hi = (hi.0.max(mx), hi.1.max(my));
            }
        }
        if !finite {
            return rect;
        }
        [lo.0.floor() as f32, lo.1.floor() as f32, hi.0.ceil() as f32, hi.1.ceil() as f32]
    }
}

/// The step inverses compose in pipeline order: each new step's inverse is applied *after*
/// the inverses accumulated so far.
fn compose(outer: &InverseTransform, inner: &InverseTransform) -> InverseTransform {
    InverseTransform::compose_(outer, inner)
}

/// The size `width` x `height` becomes under `scale`, refused (before any buffer exists) when
/// a side is under one pixel or over [`MAX_SIDE`], or the area is over [`MAX_PIXELS`]: two
/// sides under the side cap can still ask for hundreds of megabytes, which `OcrImage::new`
/// would only refuse after they were allocated.
fn scaled_size(width: u32, height: u32, scale: f64) -> Result<(u32, u32), OcrError> {
    let new_w = (f64::from(width) * scale).ceil();
    let new_h = (f64::from(height) * scale).ceil();
    if !(1.0..=f64::from(MAX_SIDE)).contains(&new_w) || !(1.0..=f64::from(MAX_SIDE)).contains(&new_h) {
        return Err(OcrError::ImageTooLarge);
    }
    let (nw, nh) = (new_w as u32, new_h as u32);
    if (nw as usize).checked_mul(nh as usize).is_none_or(|pixels| pixels > MAX_PIXELS as usize) {
        return Err(OcrError::ImageTooLarge);
    }
    Ok((nw, nh))
}

/// Bilinear resize by `scale`, clamped at the edges; the result stays inside [`scaled_size`]'s
/// limits (the side cap and the area cap).
fn resize_bilinear(image: &OcrImage, scale: f64) -> Result<OcrImage, OcrError> {
    let (nw, nh) = scaled_size(image.width, image.height, scale)?;
    let mut out = vec![255u8; (nw as usize).checked_mul(nh as usize).and_then(|p| p.checked_mul(4)).ok_or(OcrError::ImageTooLarge)?];
    for (y, row) in out.chunks_exact_mut(4 * nw as usize).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            // The source position of the destination pixel's centre, and the four
            // neighbours bilinear interpolation blends (positions clamp at the edges).
            let sx = (x as f64 + 0.5) / scale - 0.5;
            let sy = (y as f64 + 0.5) / scale - 0.5;
            let (x0, y0) = (sx.floor().max(0.0), sy.floor().max(0.0));
            let (fx, fy) = (sx - x0, sy - y0);
            for (ch, o) in px.iter_mut().enumerate() {
                let blend = |dx: f64, dy: f64| f64::from(image.byte(x0 + dx, y0 + dy, ch));
                let v = blend(0.0, 0.0) * (1.0 - fx) * (1.0 - fy)
                    + blend(1.0, 0.0) * fx * (1.0 - fy)
                    + blend(0.0, 1.0) * (1.0 - fx) * fy
                    + blend(1.0, 1.0) * fx * fy;
                *o = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    OcrImage::new(nw, nh, out)
}

/// Grayscale (Rec.601 luma) of every pixel.
fn grayscale(image: &OcrImage) -> Vec<u8> {
    image.rgba.as_chunks::<4>().0.iter().map(|p| ((299 * p[0] as u32 + 587 * p[1] as u32 + 114 * p[2] as u32) / 1000).min(255) as u8).collect()
}

/// How the page must be turned (quarter turns, clockwise) to read upright.
type QuarterTurns = u32;

/// Detect the correction for pages scanned sideways or upside down. Method (documented,
/// panic-free, no OCR): ink is everything darker than the midpoint between the darkest and
/// lightest pixel; for each candidate correction (0/90/180/270 clockwise) the ink's row
/// profile is taken and scored by how sharply it bands (Σ Δ², the projection-profile score:
/// upright text lines band sharply, turned text does not). The best-banding axis wins when it
/// beats the other axis by a factor of 1.3; within the winning axis the line bands'
/// bottom-heaviness (real text carries more ink below each line's middle — baselines and
/// descenders) picks the quarter turn, with a 15%-of-ink margin. Anything less clear is a
/// no-op (`0`), and images under 32 px are never judged.
fn detect_orientation(image: &OcrImage) -> QuarterTurns {
    if image.min_side() < 32 {
        return 0;
    }
    let gray = grayscale(image);
    let (Some(lo), Some(hi)) = (gray.iter().min(), gray.iter().max()) else { return 0 };
    let t = (*lo as u32 + *hi as u32) / 2;
    let ink: Vec<bool> = gray.iter().map(|&g| (g as u32) < t).collect();
    let (w, h) = (image.width as usize, image.height as usize);
    let total: u64 = ink.iter().filter(|i| **i).count() as u64;
    if total == 0 {
        return 0;
    }
    // The ink grid rotated by k quarter turns (clockwise), as row profiles.
    let mut scores = [0.0f64; 4];
    let mut asyms = [0.0f64; 4];
    for k in 0u32..4 {
        let k = k as usize;
        let profile = rotated_row_profile(&ink, w, h, k as u32);
        scores[k] = profile.windows(2).map(|p| (p[1] as f64 - p[0] as f64).powi(2)).sum();
        asyms[k] = band_bottom_heaviness(&profile);
    }
    // 0 and 180 share one profile shape (reversed), as do 90 and 270: pick the axis first.
    let (vertical_pair, horizontal_pair) = ((scores[0], scores[2]), (scores[1], scores[3]));
    let row_axis = vertical_pair.0.max(vertical_pair.1);
    let column_axis = horizontal_pair.0.max(horizontal_pair.1);
    if row_axis >= column_axis {
        if row_axis < column_axis * 1.3 {
            return 0; // the axes are too close to call
        }
        if asyms[0] > 0.15 * total as f64 {
            0
        } else if asyms[2] > 0.15 * total as f64 {
            2
        } else {
            0 // the bands are not clearly bottom-heavy either way: no-op
        }
    } else {
        if column_axis < row_axis * 1.3 {
            return 0;
        }
        if asyms[1] > 0.15 * total as f64 {
            1
        } else if asyms[3] > 0.15 * total as f64 {
            3
        } else {
            0
        }
    }
}

/// The row profile of the ink grid after `k` quarter turns clockwise.
fn rotated_row_profile(ink: &[bool], w: usize, h: usize, k: u32) -> Vec<u64> {
    // The rotated image is `w` pixels tall for odd k and `h` for even k; its row index is
    // always the new y of the source pixel.
    let len = if k.is_multiple_of(2) { h } else { w };
    let mut profile = vec![0u64; len];
    for (y, row) in ink.chunks_exact(w).enumerate() {
        for (x, on) in row.iter().enumerate() {
            if !on {
                continue;
            }
            // Where does (x, y) land after k quarter turns clockwise?
            let ny = match k {
                1 => x,
                2 => h - 1 - y,
                3 => w - 1 - x,
                _ => y,
            };
            if let Some(p) = profile.get_mut(ny) {
                *p += 1;
            }
        }
    }
    profile
}

/// Sum over text-line bands of (ink in the band's lower half − ink in its upper half):
/// positive when the bands carry more ink near their bottoms, as real text does.
fn band_bottom_heaviness(profile: &[u64]) -> f64 {
    let mut asym = 0.0;
    let mut start: Option<usize> = None;
    for (i, &p) in profile.iter().chain(std::iter::once(&0)).enumerate() {
        match (start, p > 0) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                let mid = (s + i) / 2;
                let lower: u64 = profile.get(s..i).map_or(0, |b| b[mid.saturating_sub(s)..].iter().sum());
                let upper: u64 = profile.get(s..i).map_or(0, |b| b[..mid.saturating_sub(s)].iter().sum());
                asym += lower as f64 - upper as f64; // signed: a top-heavy band scores below zero
                start = None;
            }
            _ => {}
        }
    }
    asym
}

/// Rotate the raster `k` quarter turns clockwise (an exact pixel permutation).
fn rotate_quarter_turns(image: &OcrImage, k: QuarterTurns) -> OcrImage {
    let (w, h) = (image.width as usize, image.height as usize);
    let (nw, nh) = if k.is_multiple_of(2) { (image.width, image.height) } else { (image.height, image.width) };
    let mut out = vec![255u8; nw as usize * nh as usize * 4];
    for (y, row) in image.rgba.chunks_exact(w * 4).enumerate() {
        for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
            let (nx, ny) = match k {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                3 => (y, w - 1 - x),
                _ => (x, y),
            };
            if let Some(dst) = out.get_mut((ny * nw as usize + nx) * 4..(ny * nw as usize + nx) * 4 + 4) {
                dst.copy_from_slice(px);
            }
        }
    }
    OcrImage::new(nw, nh, out).unwrap_or_else(|_| image.clone())
}

/// The inverse of a `k`-quarter-turn correction: where each corrected pixel came from.
fn inverse_quarter_turns(k: QuarterTurns, old_w: u32, old_h: u32) -> InverseTransform {
    let (w, h) = (f64::from(old_w), f64::from(old_h));
    match k {
        // Forward (content moves): (x, y) ↦ (h−1−y, x) for one turn clockwise.
        1 => InverseTransform { a: 0.0, b: -1.0, c: 1.0, d: 0.0, e: 0.0, f: h - 1.0 },
        2 => InverseTransform { a: -1.0, b: 0.0, c: 0.0, d: -1.0, e: w - 1.0, f: h - 1.0 },
        3 => InverseTransform { a: 0.0, b: 1.0, c: -1.0, d: 0.0, e: w - 1.0, f: 0.0 },
        _ => InverseTransform::identity(),
    }
}

/// Estimate the skew of the text lines, in degrees (−5…5, positive: lines run downhill to the
/// right). Method (documented, panic-free): for each candidate angle the ink is sheared into a
/// row profile (`r = y − (x − cx)·tan φ`); the projection-profile score (Σ profile²) peaks
/// where the shear realigns the lines. `None` — leave the page alone — when the image is under
/// 64 px on a side, blank, the winner is under 0.1°, or the winner does not clearly beat
/// leaving the page as is (score < 1.02 × the 0° score).
fn estimate_skew(image: &OcrImage) -> Option<f64> {
    if image.min_side() < 64 {
        return None;
    }
    let gray = grayscale(image);
    let (Some(lo), Some(hi)) = (gray.iter().min(), gray.iter().max()) else { return None };
    let t = (*lo as u32 + *hi as u32) / 2;
    let ink: Vec<bool> = gray.iter().map(|&g| (g as u32) < t).collect();
    if !ink.iter().any(|i| *i) {
        return None; // a blank page has no skew
    }
    let (w, h) = (image.width, image.height);
    let cx = f64::from(w) / 2.0;
    let max_shift = (f64::from(w) / 2.0 * 5f64.to_radians().tan()).ceil() as i64 + 2;
    let score = |phi_deg: f64| -> f64 {
        let slope = phi_deg.to_radians().tan();
        let mut profile = vec![0u64; (h as i64 + 2 * max_shift + 1) as usize];
        for (y, row) in ink.chunks_exact(w as usize).enumerate() {
            for (x, on) in row.iter().enumerate() {
                if !on {
                    continue;
                }
                let r = y as f64 - (x as f64 - cx) * slope;
                let idx = r.round() as i64 + max_shift;
                if let Some(p) = profile.get_mut(idx as usize) {
                    *p += 1;
                }
            }
        }
        profile.iter().map(|p| (*p as f64).powi(2)).sum()
    };
    let mut best = (0.0f64, score(0.0));
    let mut phi = -5.0;
    while phi <= 5.0 + 1e-9 {
        let s = score(phi);
        if s > best.1 {
            best = (phi, s);
        }
        phi += 0.25;
    }
    let (angle, best_score) = best;
    if angle.abs() < 0.1 || best_score < 1.02 * score(0.0) {
        return None; // straight enough, or no clear winner: no-op
    }
    Some(angle)
}

/// Rotate the content by `−angle` about the centre (the deskew correction), nearest-neighbour
/// with white fill; also returns the exact dest→src map (the correction's inverse).
fn deskew_rotate(image: &OcrImage, angle_deg: f64) -> (OcrImage, InverseTransform) {
    let phi = angle_deg.to_radians();
    let (cos, sin) = (phi.cos(), phi.sin());
    let (w, h) = (image.width, image.height);
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let back = InverseTransform { a: cos, b: sin, c: -sin, d: cos, e: cx - cos * cx + sin * cy, f: cy - sin * cx - cos * cy };
    let mut out = vec![255u8; w as usize * h as usize * 4];
    for (y, row) in out.chunks_exact_mut(w as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (sx, sy) = back.apply(x as f64, y as f64);
            let (xi, yi) = (sx.round() as i64, sy.round() as i64);
            if xi < 0 || yi < 0 || xi >= w as i64 || yi >= h as i64 {
                continue; // outside the scan: white fill
            }
            if let Some(src) = image.rgba.get((yi as usize * w as usize + xi as usize) * 4..(yi as usize * w as usize + xi as usize) * 4 + 4) {
                px.copy_from_slice(src);
            }
        }
    }
    (OcrImage::new(w, h, out).unwrap_or_else(|_| image.clone()), back)
}

/// Whether a page is already black and white: nearly every pixel is near black or near white
/// (within an eighth of the range) or lies on the edge between the two, touching both. Rendering
/// a 1-bit scan blends such edges. The other greys, a pale stroke for instance, may be at most
/// one for every 20 black pixels (blended hairlines); counting them against the ink and not the
/// page keeps wide margins from hiding them. In the last row and column a render blends ink with
/// the white outside the page, so there touching black is enough.
fn is_bilevel(gray: &[u8], w: usize, h: usize) -> bool {
    let (mut black, mut stray) = (0usize, 0usize);
    for (y, row) in gray.chunks_exact(w.max(1)).enumerate() {
        for (x, &g) in row.iter().enumerate() {
            if g < 32 {
                black += 1;
            } else if g < 224 {
                let last = x + 1 == w || y + 1 == h;
                let near = |ink: bool| neighbours(gray, w, h, x, y).any(|v| if ink { v < 32 } else { v >= 224 });
                stray += usize::from(!(near(true) && (last || near(false))));
            }
        }
    }
    stray * 20 <= black
}

/// The pixels around `x`, `y`: eight, fewer at the edges of the page.
fn neighbours(gray: &[u8], w: usize, h: usize, x: usize, y: usize) -> impl Iterator<Item = u8> {
    (y.saturating_sub(1)..(y + 2).min(h))
        .flat_map(move |ny| (x.saturating_sub(1)..(x + 2).min(w)).map(move |nx| (nx, ny)))
        .filter(move |&at| at != (x, y))
        .filter_map(move |(nx, ny)| gray.get(ny * w + nx).copied())
}

/// Whether a page is noisy all over, with grain or with salt and pepper.
///
/// Grain: at least half of the horizontally adjacent pixels differ by more than 8 levels. Most
/// of a page is flat paper, so the median difference measures the grain and not the text;
/// Gaussian noise of standard deviation σ gives about 0.95 σ, and grain under 8 levels is too
/// faint next to ink to be worth the thin strokes a median costs.
///
/// Salt and pepper leaves most neighbours equal, so it is measured by its specks: at least 3
/// pixels in 100 isolated, or, where the noise is dense enough for specks to touch, 7 in 100 with
/// at most one neighbour like them. Black pixels scattered over 5% to 30% of a page exceed that;
/// small type at a low resolution stays under both.
fn is_noisy(gray: &[u8], w: usize, h: usize) -> bool {
    let (mut rough, mut pairs) = (0usize, 0usize);
    for row in gray.chunks_exact(w.max(1)) {
        pairs += row.len() - 1;
        rough += row.iter().zip(row.iter().skip(1)).filter(|(a, b)| a.abs_diff(**b) > 8).count();
    }
    if pairs > 0 && rough * 2 >= pairs {
        return true;
    }
    let specks = |alike: usize| (0..h).map(|y| (0..w).filter(|&x| is_speck(gray, w, h, x, y, alike)).count()).sum::<usize>();
    specks(0) * 100 >= gray.len() * 3 || specks(1) * 100 >= gray.len() * 7
}

/// Specks spread all over a page, by what tells them from the parts of its letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dust {
    /// Nearly all of one or two pixels.
    Fine,
    /// The same, with one on 50 pixels or more: so close that many touch and pass for strokes.
    Dense,
    /// Many of three or four pixels too, which take the dots of small letters with them.
    Coarse,
    /// Some larger than 2×2 pixels, or the type itself has parts as small as the specks.
    Mixed,
}

/// The specks of a page that has too few for [`is_noisy`] but has them all over, as a scan has dust.
/// A speck is a group of dark pixels that fits in 3×3 ([`in_small_group`]).
///
/// Counting them is not enough: small type full of decimal points has more of them than a lightly
/// speckled page. But points stay with the type, and dust also falls on the bare paper. So the page
/// is cut into squares of 32 pixels, those with more strokes than specks are left out, and half of
/// the others must hold specks; on a clean page few do. Fewer than 8 such squares, a small crop for
/// instance, prove nothing. Nor does a single speck in a square beside one with strokes, which can be
/// a decimal point, nor do the dots of dotted lines and screens ([`in_line`]): a square counts when
/// at least one speck in six is not one.
fn find_dust(gray: &[u8], w: usize, h: usize) -> Option<Dust> {
    const SIDE: usize = 32;
    let small: Vec<bool> = (0..h).flat_map(|y| (0..w).map(move |x| in_small_group(gray, w, h, x, y, 3))).collect();
    let is_small = |x: usize, y: usize| x < w && small.get(y * w + x) == Some(&true);
    // Each speck is counted once, at its first pixel: the pixels before it are not in it.
    let is_first = |x: usize, y: usize| {
        let before = |x: Option<usize>, y: Option<usize>| x.zip(y).is_some_and(|(x, y)| is_small(x, y));
        let (left, up) = (x.checked_sub(1), y.checked_sub(1));
        is_small(x, y) && !(before(left, Some(y)) || before(left, up) || before(Some(x), up) || before(Some(x + 1), up))
    };
    let first: Vec<bool> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| is_first(x, y)).collect();
    // How far to look for the next dot of a line. The denser the specks, the sooner some lie in line
    // by chance, so the reach shrinks with them; it still spans the gaps of a screen that dense.
    let count = first.iter().filter(|&&f| f).count();
    let reach = (0.3 * first.len() as f64 / count.max(1) as f64).min(32.0) as isize;
    let (across, down) = (w.div_ceil(SIDE), h.div_ceil(SIDE));
    // Each square: whether it has more strokes than specks, its pixels of paper and its specks.
    let squares: Vec<_> = (0..across * down)
        .map(|i| {
            let (left, top) = (i % across * SIDE, i / across * SIDE);
            let pixels = || (top..(top + SIDE).min(h)).flat_map(move |y| (left..(left + SIDE).min(w)).map(move |x| (x, y)));
            let grey = |(x, y): (usize, usize)| gray.get(y * w + x).copied().unwrap_or(255);
            let paper = pixels().map(grey).max().unwrap_or(255);
            let ink = pixels().filter(|&at| paper - grey(at) >= 64).count();
            let in_specks = pixels().filter(|&(x, y)| is_small(x, y)).count();
            let specks: Vec<(usize, usize)> = pixels().filter(|&(x, y)| first.get(y * w + x) == Some(&true)).collect();
            (in_specks * 2 < ink, pixels().count() - ink, specks)
        })
        .collect();
    let strokes: Vec<u8> = squares.iter().map(|square| u8::from(square.0)).collect();
    let (mut bare, mut speckled) = (0usize, 0usize);
    for (i, (_, _, specks)) in squares.iter().enumerate().filter(|(_, square)| !square.0) {
        if specks.len() == 1 && neighbours(&strokes, across, down, i % across, i / across).any(|s| s == 1) {
            continue;
        }
        bare += 1;
        let enough = specks.len().div_ceil(6);
        let dust = specks.iter().filter(|&&(x, y)| !in_line(&first, w, reach, x, y)).take(enough).count();
        speckled += usize::from(enough > 0 && dust == enough);
    }
    if speckled < 8 || speckled * 2 < bare {
        return None;
    }
    // Specks and paper of the squares with strokes, or of the others.
    let sum = |with_strokes: bool| {
        let some = squares.iter().filter(|square| square.0 == with_strokes);
        some.fold((0usize, 0usize), |(specks, paper), square| (specks + square.2.len(), paper + square.1))
    };
    let ((among_type, type_paper), (on_paper, bare_paper)) = (sum(true), sum(false));
    // Dust falls evenly, so where the paper between letters holds more, the letters have parts as small.
    let broken_type = among_type as f64 * bare_paper as f64 > on_paper as f64 * type_paper as f64;
    // Single pixels scattered over a page seldom touch three together; one speck in ten that large
    // is dust of that size.
    let area = |x: usize, y: usize| {
        let around = (y..y + 2).flat_map(|ny| (x.saturating_sub(1)..x + 2).map(move |nx| (nx, ny)));
        around.filter(|&(nx, ny)| is_small(nx, ny)).count()
    };
    let on_bare = || squares.iter().filter(|square| !square.0).flat_map(|square| square.2.iter().copied());
    let fits = |x: usize, y: usize| in_small_group(gray, w, h, x, y, 2);
    let many = |specks: usize| specks * 10 >= on_paper;
    Some(if broken_type || many(on_bare().filter(|&(x, y)| !fits(x, y)).count()) {
        Dust::Mixed
    } else if many(on_bare().filter(|&(x, y)| area(x, y) >= 3).count()) {
        Dust::Coarse
    } else if count * 50 >= gray.len() {
        Dust::Dense
    } else {
        Dust::Fine
    })
}

/// Whether the pixel at `x`, `y` belongs to a speck of up to 2×2 pixels with no stroke near: five
/// pixels to each side, where the digits around a decimal point would be, three above, and five below,
/// where the stem of an "i" would be. Other specks nearby don't count.
fn stands_clear(gray: &[u8], w: usize, h: usize, x: usize, y: usize) -> bool {
    in_small_group(gray, w, h, x, y, 2) && !has_stroke(gray, w, (x, y), x.saturating_sub(5)..(x + 6).min(w), y.saturating_sub(3)..(y + 6).min(h))
}

/// Whether the pixel at `x`, `y` is fine dust: in a speck of two pixels that stands clear, or a single
/// pixel, but not where a decimal point would be: with strokes within five pixels to its left and
/// right, and none reaching below it. With `tiny` marks, which can be a single pixel each, a stroke on
/// one side is enough, for a full stop, and so is a mark that stays right below, for a colon.
fn is_fine_dust(gray: &[u8], w: usize, h: usize, x: usize, y: usize, tiny: bool) -> bool {
    let needed = if tiny { 1 } else { 2 };
    let goes = |x: usize, y: usize| {
        if !in_small_group(gray, w, h, x, y, 1) {
            return is_speck(gray, w, h, x, y, 1) && stands_clear(gray, w, h, x, y);
        }
        let beside = |columns: Range<usize>| usize::from(has_stroke(gray, w, (x, y), columns, y.saturating_sub(5)..y + 1));
        let sides = beside(x.saturating_sub(5)..x) + beside(x + 1..(x + 6).min(w));
        sides < needed || has_stroke(gray, w, (x, y), x.saturating_sub(5)..(x + 6).min(w), y + 1..(y + 5).min(h))
    };
    let stays = |x: usize, y: usize| in_small_group(gray, w, h, x, y, 2) && !goes(x, y);
    let above_a_mark = || (y + 3..y + 9).any(|ny| (x.saturating_sub(1)..(x + 2).min(w)).any(|nx| stays(nx, ny)));
    goes(x, y) && !(tiny && in_small_group(gray, w, h, x, y, 1) && above_a_mark())
}

/// Whether a pixel in these columns and rows belongs to a stroke: about as dark as the speck at `at`,
/// or darker, and in no speck of up to 2×2 pixels.
fn has_stroke(gray: &[u8], w: usize, at: (usize, usize), columns: Range<usize>, mut rows: Range<usize>) -> bool {
    let h = gray.len() / w.max(1);
    let Some(&g) = gray.get(at.1 * w + at.0) else { return false };
    let is_stroke = |x: usize, y: usize| gray.get(y * w + x).is_some_and(|v| v.saturating_sub(g) < 64) && !in_small_group(gray, w, h, x, y, 2);
    rows.any(|y| columns.clone().any(|x| is_stroke(x, y)))
}

/// Whether the pixel at `x`, `y` is dark and belongs to a group of pixels that fits in a square of
/// `side` pixels: around one of the squares that hold it, everything is lighter than it by a quarter
/// of the range.
fn in_small_group(gray: &[u8], w: usize, h: usize, x: usize, y: usize, side: isize) -> bool {
    let Some(&g) = gray.get(y * w + x) else { return false };
    if g >= 192 {
        return false; // nothing is that much lighter
    }
    // Outside the page counts as paper.
    let lighter = |dx: isize, dy: isize| match (x.checked_add_signed(dx), y.checked_add_signed(dy)) {
        (Some(nx), Some(ny)) if nx < w && ny < h => gray.get(ny * w + nx).is_none_or(|v| v.saturating_sub(g) >= 64),
        _ => true,
    };
    // `left` and `top` are the square's first column and row, from the pixel's.
    (1 - side..=0).any(|top| {
        (1 - side..=0).any(|left| {
            let inside = |dx: isize, dy: isize| (left..left + side).contains(&dx) && (top..top + side).contains(&dy);
            (top - 1..=top + side).all(|dy| (left - 1..=left + side).all(|dx| inside(dx, dy) || lighter(dx, dy)))
        })
    })
}

/// Whether the speck whose first pixel is at `x`, `y` is a dot of a dotted line or a screen: another lies
/// within `reach` pixels, and one more just as far on the opposite side, give or take a pixel, since
/// the dots of a slanted or curved line are not evenly spaced.
fn in_line(first: &[bool], w: usize, reach: isize, x: usize, y: usize) -> bool {
    let at = |dx: isize, dy: isize| match (x.checked_add_signed(dx), y.checked_add_signed(dy)) {
        (Some(nx), Some(ny)) => nx < w && first.get(ny * w + nx) == Some(&true),
        _ => false,
    };
    let offsets = (-reach..=reach).flat_map(|dy| (-reach..=reach).map(move |dx| (dx, dy)));
    offsets
        .filter(|&offset| offset != (0, 0))
        .any(|(dx, dy)| at(dx, dy) && [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|(ex, ey)| at(ex - dx, ey - dy)))
}

/// Whether the pixel at `x`, `y` is a speck: darker than its neighbours, or lighter than them, by
/// a quarter of the range, all but `alike` of them (none or one). A pixel of a stroke has neighbours
/// like it.
fn is_speck(gray: &[u8], w: usize, h: usize, x: usize, y: usize, alike: usize) -> bool {
    let Some(&g) = gray.get(y * w + x) else { return false };
    // Flat paper, most of a page: like both the pixel before it and the one after, it is no speck.
    let like = |i: usize| gray.get(i).is_some_and(|v| v.abs_diff(g) < 64);
    if x > 0 && x + 1 < w && like(y * w + x - 1) && like(y * w + x + 1) {
        return false;
    }
    let (mut around, mut lighter, mut darker) = (0usize, 0usize, 0usize);
    for v in neighbours(gray, w, h, x, y) {
        around += 1;
        lighter += usize::from(v.saturating_sub(g) >= 64);
        darker += usize::from(g.saturating_sub(v) >= 64);
    }
    lighter.max(darker) + alike >= around
}

/// 3×3 median filter on each colour channel of the pixels `at` selects, edges clamped (border
/// pixels replicate); dimensions and alpha are unchanged.
fn median3(image: &OcrImage, at: impl Fn(usize, usize) -> bool) -> OcrImage {
    let (w, h) = (image.width as usize, image.height as usize);
    let mut out = image.rgba.clone();
    for (i, dst) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        if !at(x, y) {
            continue;
        }
        let mut rgba = [255u8; 3];
        for (ch, v) in rgba.iter_mut().enumerate() {
            let mut window = [0u8; 9];
            for (n, (dx, dy)) in [(-1i64, -1i64), (0, -1), (1, -1), (-1, 0), (0, 0), (1, 0), (-1, 1), (0, 1), (1, 1)].iter().enumerate() {
                let nx = ((x as i64) + dx).clamp(0, w as i64 - 1) as usize;
                let ny = ((y as i64) + dy).clamp(0, h as i64 - 1) as usize;
                window[n] = image.byte(nx as f64, ny as f64, ch);
            }
            window.sort_unstable();
            *v = window[4];
        }
        let alpha = dst[3];
        dst.copy_from_slice(&[rgba[0], rgba[1], rgba[2], alpha]);
    }
    OcrImage::new(image.width, image.height, out).unwrap_or_else(|_| image.clone())
}

/// The Sauvola ink masks, `(ink, faint)`: local thresholding with the documented window — 8
/// pixels wide, the 8 pixels from −4 to +3 (the end is exclusive, so `x0..x1` is exactly
/// `x−4..=x+3`), k 0.34 — through an integral image. A pixel is ink when its grey is at or
/// under the local threshold. It is faint when it is no lighter than its window's mean: next to
/// ink that holds for the rest of the stroke and never for flat paper, whose window the ink
/// darkens. "No lighter" and not "darker", because in the middle of a stroke as wide as the
/// window every pixel equals the mean.
fn sauvola_masks(image: &OcrImage) -> (Vec<bool>, Vec<bool>) {
    let (w, h) = (image.width as usize, image.height as usize);
    let gray = grayscale(image);
    // Integral sums and square sums, (w+1)×(h+1), so any window sum is four lookups.
    let stride = w + 1;
    let mut sums = vec![0u64; stride * (h + 1)];
    let mut squares = vec![0u64; stride * (h + 1)];
    for (y, row) in gray.chunks_exact(w).enumerate() {
        let (mut row_sum, mut row_sq) = (0u64, 0u64);
        for (x, &g) in row.iter().enumerate() {
            row_sum += u64::from(g);
            row_sq += u64::from(g) * u64::from(g);
            let above = sums.get(y * stride + x + 1).copied().unwrap_or(0);
            let above_sq = squares.get(y * stride + x + 1).copied().unwrap_or(0);
            if let (Some(s), Some(sq)) = (sums.get_mut((y + 1) * stride + x + 1), squares.get_mut((y + 1) * stride + x + 1)) {
                *s = above + row_sum;
                *sq = above_sq + row_sq;
            }
        }
    }
    let (k, r) = (0.34f64, 128.0f64);
    let half = 4usize;
    let mut ink = vec![false; w * h];
    let mut faint = vec![false; w * h];
    for (y, (row, faint_row)) in ink.chunks_exact_mut(w).zip(faint.chunks_exact_mut(w)).enumerate() {
        for (x, (dst, faint_dst)) in row.iter_mut().zip(faint_row).enumerate() {
            let (x0, y0) = (x.saturating_sub(half), y.saturating_sub(half));
            // Exclusive end: the window covers −4..=+3, 8 pixels on a side (an end of
            // `x + half + 1` would make it 9 and disagree with the documented window).
            let (x1, y1) = ((x + half).min(w), (y + half).min(h));
            let n = ((x1 - x0) * (y1 - y0)) as f64;
            let sum = rect_sum(&sums, stride, x0, y0, x1, y1);
            let sq = rect_sum(&squares, stride, x0, y0, x1, y1);
            let mean = sum / n;
            let deviation = (sq / n - mean * mean).max(0.0).sqrt();
            let threshold = mean * (1.0 + k * (deviation / r - 1.0));
            let g = gray.get(y * w + x).copied().map_or(255.0, f64::from);
            *dst = g <= threshold;
            *faint_dst = g <= mean;
        }
    }
    (ink, faint)
}

/// Sauvola binarization through [`sauvola_masks`], followed by a one-pixel growth of the ink
/// into faint pixels: ink goes to black, paper to white, alpha preserved.
fn sauvola(image: &OcrImage) -> OcrImage {
    let (w, h) = (image.width as usize, image.height as usize);
    // The growth keeps faint strokes whole: a pixel the threshold dropped rejoins its stroke.
    // Growing into paper as well would close the gaps between letters and words.
    let (ink, faint) = sauvola_masks(image);
    let ink = grow1(&ink, &faint, w, h);
    let mut out = image.rgba.clone();
    for (i, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = if ink.get(i).copied().unwrap_or(false) { 0u8 } else { 255u8 };
        if let Some(dst) = px.get_mut(..3) {
            dst.copy_from_slice(&[v, v, v]);
        }
    }
    OcrImage::new(image.width, image.height, out).unwrap_or_else(|_| image.clone())
}

/// Grow the ink mask by one pixel into the pixels of `into` (8-neighbourhood, edges clamped by
/// the bounds checks).
fn grow1(ink: &[bool], into: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut out = ink.to_vec();
    for y in 0..h {
        for x in 0..w {
            if !ink.get(y * w + x).copied().unwrap_or(false) {
                continue;
            }
            for dy in [-1isize, 0, 1] {
                for dx in [-1isize, 0, 1] {
                    let (nx, ny) = (x as isize + dx, y as isize + dy);
                    if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                        continue;
                    }
                    let n = ny as usize * w + nx as usize;
                    if let (Some(o), Some(true)) = (out.get_mut(n), into.get(n)) {
                        *o = true;
                    }
                }
            }
        }
    }
    out
}

fn rect_sum(table: &[u64], stride: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> f64 {
    let a = table.get(y1 * stride + x1).copied().unwrap_or(0);
    let b = table.get(y0 * stride + x1).copied().unwrap_or(0);
    let c = table.get(y1 * stride + x0).copied().unwrap_or(0);
    let d = table.get(y0 * stride + x0).copied().unwrap_or(0);
    (a + d - b - c) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sides under MAX_SIDE whose area passes MAX_PIXELS (9500 × 9500, 90 MP) are refused
    /// when the size is worked out, before the 360 MB buffer is allocated rather than after.
    #[test]
    fn an_upscale_over_the_area_cap_is_refused_before_allocating() {
        assert!(matches!(scaled_size(1000, 1000, 9.5), Err(OcrError::ImageTooLarge)));
        assert_eq!(scaled_size(1000, 1000, 2.0).unwrap(), (2000, 2000), "under the caps it still scales");
        assert_eq!(scaled_size(8000, 8000, 1.0).unwrap(), (8000, 8000), "exactly 64 MP is allowed");
        assert!(matches!(scaled_size(8001, 8000, 1.0), Err(OcrError::ImageTooLarge)), "one row over is not");
        assert!(matches!(scaled_size(1000, 1000, 10.5), Err(OcrError::ImageTooLarge)), "a side over MAX_SIDE");
        assert!(matches!(scaled_size(1000, 1000, 0.0), Err(OcrError::ImageTooLarge)), "a side under one pixel");
        assert!(matches!(scaled_size(1000, 1000, f64::NAN), Err(OcrError::ImageTooLarge)));
        let small = OcrImage::new(100, 100, vec![255; 100 * 100 * 4]).unwrap();
        assert!(matches!(resize_bilinear(&small, 100.5), Err(OcrError::ImageTooLarge)));
        assert_eq!(resize_bilinear(&small, 2.0).unwrap().width, 200);
    }

    fn white(w: u32, h: u32) -> OcrImage {
        OcrImage::new(w, h, vec![255; (w * h * 4) as usize]).unwrap()
    }

    /// Ink bounding box of a raster (None when blank).
    fn ink_bbox(image: &OcrImage) -> Option<[f32; 4]> {
        let gray = grayscale(image);
        let (Some(lo), Some(hi)) = (gray.iter().min(), gray.iter().max()) else { return None };
        let t = (*lo as u32 + *hi as u32) / 2;
        let (mut l, mut tp, mut r, mut b) = (u32::MAX, u32::MAX, 0u32, 0u32);
        let mut any = false;
        for (i, &g) in gray.iter().enumerate() {
            if (g as u32) >= t {
                continue;
            }
            any = true;
            let (x, y) = ((i as u32) % image.width, (i as u32) / image.width);
            l = l.min(x);
            r = r.max(x);
            tp = tp.min(y);
            b = b.max(y);
        }
        any.then_some([l as f32, tp as f32, r as f32, b as f32])
    }

    /// A horizontal line of three bottom-heavy block glyphs (L shapes) on white — the fixture
    /// for orientation detection (240 × 64 at 300 dpi).
    fn l_line() -> OcrImage {
        let (w, h) = (240u32, 64u32);
        let mut img = white(w, h);
        for gx in [20u32, 100, 180] {
            fill(&mut img, gx, 12, 12, 40);
            fill(&mut img, gx, 40, 36, 12);
        }
        img
    }

    fn fill(img: &mut OcrImage, x0: u32, y0: u32, w: u32, h: u32) {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                let o = ((y * img.width + x) * 4) as usize;
                if let Some(p) = img.rgba.get_mut(o..o + 3) {
                    p.copy_from_slice(&[0, 0, 0]);
                }
            }
        }
    }

    /// The same fixture pre-rotated by k quarter turns clockwise, built independently of the
    /// crate's rotation (so the test cannot pass by a shared bug).
    fn rotated(k: u32) -> OcrImage {
        let src = l_line();
        let (w, h) = (src.width as usize, src.height as usize);
        let (nw, nh) = if k.is_multiple_of(2) { (src.width, src.height) } else { (src.height, src.width) };
        let mut out = white(nw, nh);
        for (y, row) in src.rgba.chunks_exact(w * 4).enumerate() {
            for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                if px[0] != 0 {
                    continue;
                }
                let (nx, ny) = match k {
                    1 => (h - 1 - y, x),
                    2 => (w - 1 - x, h - 1 - y),
                    3 => (y, w - 1 - x),
                    _ => (x, y),
                };
                fill(&mut out, nx as u32, ny as u32, 1, 1);
            }
        }
        out
    }

    /// A ruled fixture sheared by `degrees` (lines running downhill to the right for positive
    /// angles): four 8-px bars across a 300 × 120 page.
    fn sheared(degrees: f64) -> OcrImage {
        let (w, h) = (300u32, 120u32);
        let mut img = white(w, h);
        let slope = degrees.to_radians().tan();
        for (base, height) in [(20u32, 8u32), (45, 8), (70, 8), (95, 8)] {
            for x in 20..280u32 {
                let y = (base as f64 + (x as f64 - 150.0) * slope).round().clamp(0.0, f64::from(h - height - 1)) as u32;
                fill(&mut img, x, y, 1, height);
            }
        }
        img
    }

    /// With the four opt-in flags off and a dpi at or above 300, the raster passes through
    /// untouched and the inverse transform is exact.
    #[test]
    fn flags_off_and_adequate_dpi_is_an_identity_pass_through() {
        let src = l_line();
        let p = preprocess(src.clone(), 300.0, &PreprocessOptions::default()).unwrap();
        assert_eq!(p.image.rgba, src.rgba);
        assert_eq!(p.dpi, 300.0);
        assert_eq!(p.inverse_transform, InverseTransform::identity());
        assert_eq!(p.inverse_transform.map_rect([3.0, 7.0, 41.0, 19.0]), [3.0, 7.0, 41.0, 19.0]);
    }

    /// With a step on, a scan below 300 dpi is enlarged by 300/src first, and its boxes map
    /// back to the original raster.
    #[test]
    fn low_dpi_scans_are_upscaled_for_the_steps_and_boxes_map_back() {
        let src = white(100, 50);
        let on = PreprocessOptions { denoise: true, ..Default::default() };
        let p = preprocess(src.clone(), 150.0, &on).unwrap();
        assert_eq!((p.image.width, p.image.height), (200, 100));
        assert_eq!(p.dpi, 300.0);
        assert_eq!(p.inverse_transform.map_rect([0.0, 0.0, 200.0, 100.0]), [0.0, 0.0, 100.0, 50.0]);
        assert_eq!(p.inverse_transform.apply(2.0, 4.0), (1.0, 2.0));
        // 300 and 600 dpi are not resampled; a broken dpi is left alone.
        assert_eq!(preprocess(src.clone(), 600.0, &on).unwrap().image.width, 100);
        assert_eq!(preprocess(src, f32::NAN, &on).unwrap().image.width, 100);
    }

    /// With every step off a low-dpi render is read exactly as rendered: not resampled, with
    /// the identity as its way back. (Reading a 72 dpi scan through a 4x enlargement changed
    /// what the models read: "due: \€250" came back as "ue: ?250".)
    #[test]
    fn with_every_step_off_a_low_dpi_render_is_not_resampled() {
        let src = l_line();
        let p = preprocess(src.clone(), 72.0, &PreprocessOptions::default()).unwrap();
        assert_eq!(p.image.rgba, src.rgba);
        assert_eq!((p.image.width, p.image.height), (src.width, src.height));
        assert_eq!(p.dpi, 72.0, "the render's own resolution");
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// The upscale refuses to break the side cap.
    #[test]
    fn upscaling_respects_the_side_cap() {
        let src = white(9999, 10);
        let r = preprocess(src, 72.0, &PreprocessOptions { denoise: true, ..Default::default() });
        assert!(matches!(r, Err(OcrError::ImageTooLarge)), "upscale past the cap: {r:?}");
    }

    /// An upright page is left alone by the orientation detector.
    #[test]
    fn upright_pages_are_not_rotated() {
        let p = preprocess(l_line(), 300.0, &PreprocessOptions { auto_rotate: true, ..Default::default() }).unwrap();
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// Pages scanned at 90/180/270 are detected, turned upright, and their word boxes map back
    /// onto the scanned raster's ink.
    #[test]
    fn quarter_turns_are_detected_corrected_and_mapped_back() {
        for k in 1..=3 {
            let scanned = rotated(k);
            let p = preprocess(scanned.clone(), 300.0, &PreprocessOptions { auto_rotate: true, ..Default::default() }).unwrap();
            let corrected = ink_bbox(&p.image).unwrap_or_else(|| panic!("k={k}: the corrected page still has ink"));
            // The corrected reading is a horizontal line again: wider than tall.
            assert!(corrected[2] - corrected[0] > corrected[3] - corrected[1], "k={k}: {corrected:?}");
            // And the box maps back onto the scanned raster's own ink box.
            let back = p.inverse_transform.map_rect(corrected);
            let original = ink_bbox(&scanned).unwrap();
            for i in 0..4 {
                assert!((back[i] - original[i]).abs() <= 2.0, "k={k}: {back:?} vs {original:?}");
            }
        }
    }

    /// Images under 32 px on a side are never judged; the step is a no-op.
    #[test]
    fn tiny_images_skip_orientation() {
        let src = white(31, 31);
        let p = preprocess(src, 300.0, &PreprocessOptions { auto_rotate: true, ..Default::default() }).unwrap();
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// Blank pages are inconclusive: every step leaves them alone.
    #[test]
    fn blank_pages_are_a_noop() {
        let src = white(200, 200);
        let p = preprocess(src, 300.0, &PreprocessOptions { auto_rotate: true, deskew: true, denoise: true, binarize: true }).unwrap();
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// The skew estimator sees a 3° shear (either direction) and leaves a straight page alone.
    #[test]
    fn skew_is_estimated_and_straight_pages_are_left_alone() {
        for degrees in [3.0, -3.0] {
            let angle = estimate_skew(&sheared(degrees)).unwrap_or_else(|| panic!("{degrees}° should be found"));
            assert!((angle - degrees).abs() <= 0.5, "{degrees}°: got {angle}");
        }
        assert!(estimate_skew(&sheared(0.0)).is_none(), "a straight page is a no-op");
        assert!(estimate_skew(&l_line()).is_none(), "glyph lines without a shear are a no-op");
    }

    /// Deskew straightens ±3° lines (the vertical span tightens) and the centre maps back to
    /// itself.
    #[test]
    fn deskew_corrects_plus_and_minus_three_degrees() {
        for degrees in [3.0, -3.0] {
            let src = sheared(degrees);
            let before = ink_bbox(&src).unwrap();
            let p = preprocess(src.clone(), 300.0, &PreprocessOptions { deskew: true, ..Default::default() }).unwrap();
            let after = ink_bbox(&p.image).unwrap();
            assert!(after[3] - after[1] < before[3] - before[1], "{degrees}°: {before:?} → {after:?}");
            // The exact inverse maps the corrected centre back to the scanned centre.
            let (cx, cy) = (f64::from(src.width) / 2.0, f64::from(src.height) / 2.0);
            let (bx, by) = p.inverse_transform.apply(cx, cy);
            assert!((bx - cx).abs() < 1.0 && (by - cy).abs() < 1.0, "{degrees}°: ({bx}, {by})");
        }
    }

    /// Deskew no-ops on small images (under 64 px) — the detector is never consulted.
    #[test]
    fn small_images_skip_deskew() {
        let src = white(63, 63);
        let p = preprocess(src, 300.0, &PreprocessOptions { deskew: true, ..Default::default() }).unwrap();
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// The median filter removes isolated specks, keeps solid strokes, and never changes the
    /// dimensions.
    #[test]
    fn denoise_removes_specks_and_keeps_dimensions() {
        let mut src = white(32, 32);
        fill(&mut src, 15, 15, 1, 1); // salt
        fill(&mut src, 4, 4, 5, 5); // a solid stroke
        let p = preprocess(src, 300.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert_eq!((p.image.width, p.image.height), (32, 32));
        assert_eq!(p.image.byte(15.0, 15.0, 0), 255, "an isolated speck is gone");
        assert_eq!(p.image.byte(6.0, 6.0, 0), 0, "the inside of a solid block stays");
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// Sauvola keeps the polarity (dark ink stays dark, paper stays light) and the metadata.
    /// The fixture is a thin grey stroke: its windows mix ink and paper, so the local
    /// threshold separates them (a perfectly flat mid-tone area has no contrast and whitens,
    /// which is Sauvola working as designed).
    #[test]
    fn binarize_keeps_polarity_and_metadata() {
        let (w, h) = (64u32, 64u32);
        let mut src = white(w, h);
        for y in 26..30 {
            for x in 8..56 {
                let o = ((y * w + x) * 4) as usize;
                if let Some(p) = src.rgba.get_mut(o..o + 3) {
                    p.copy_from_slice(&[70, 70, 70]); // a grey scan's ink, far below paper
                }
            }
        }
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert_eq!((p.image.width, p.image.height), (w, h));
        assert_eq!(p.dpi, 300.0);
        assert_eq!(p.image.byte(30.0, 28.0, 0), 0, "ink stays dark");
        assert_eq!(p.image.byte(2.0, 2.0, 0), 255, "paper stays light");
        for px in p.image.rgba.as_chunks::<4>().0.iter() {
            assert!((px[0] == 0 || px[0] == 255) && px[0] == px[1] && px[1] == px[2], "{px:?}");
        }
    }

    /// The inverse transform composes: an upscaled, turned, deskewed page maps corrected
    /// points back inside the original raster.
    #[test]
    fn inverse_transform_maps_points_back_through_every_step() {
        let scanned = rotated(1); // a page photographed on its side
        let p = preprocess(scanned.clone(), 150.0, &PreprocessOptions { auto_rotate: true, deskew: true, ..Default::default() }).unwrap();
        let (w, h) = (f64::from(p.image.width), f64::from(p.image.height));
        for (x, y) in [(0.0, 0.0), (w - 1.0, 0.0), (0.0, h - 1.0), (w - 1.0, h - 1.0), (w / 2.0, h / 2.0)] {
            let (bx, by) = p.inverse_transform.apply(x, y);
            assert!((-2.0..=f64::from(scanned.width) + 2.0).contains(&bx), "x {x} → {bx}");
            assert!((-2.0..=f64::from(scanned.height) + 2.0).contains(&by), "y {y} → {by}");
        }
        // The scale step, alone, is exact.
        assert_eq!(InverseTransform::scale(0.5).apply(4.0, 10.0), (2.0, 5.0));
    }

    /// A realistic letter page (one line of type on white, at 300 dpi) reads as upright: the
    /// row axis bands decisively sharper than the column axis, and the near-balanced
    /// bottom-heaviness of real mixed-case text is below the 15% flip bar, so the page is left
    /// alone rather than risk flipping a good scan upside down.
    #[test]
    fn realistic_letter_pages_are_left_upright() {
        let (w, h) = (1200u32, 1650u32);
        let mut img = white(w, h);
        let mut x = 120u32;
        let base = 300u32;
        let mut seed = 7u64;
        let mut rnd = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        while x < 1000 {
            let word = rnd() % 5 + 2;
            for _ in 0..word {
                let kind = rnd() % 4;
                let wl = rnd() % 8 + 3;
                match kind {
                    0 => fill(&mut img, x, base - 20, wl, 20), // x-height
                    1 => fill(&mut img, x, base - 34, wl, 34), // ascender
                    2 => fill(&mut img, x, base - 20, wl, 28), // descender
                    _ => {
                        fill(&mut img, x, base - 20, 2, 20);
                        fill(&mut img, x + 3, base - 14, 2, 14); // stems
                    }
                }
                x += wl + 2;
            }
            x += 12; // space
        }
        assert_eq!(detect_orientation(&img), 0);
        let p = preprocess(img, 300.0, &PreprocessOptions { auto_rotate: true, ..Default::default() }).unwrap();
        assert_eq!(p.inverse_transform, InverseTransform::identity());
    }

    /// Hostile inputs are errors or no-ops, never panics: 1×1 rasters, all-black pages, NaN
    /// boxes through the inverse map.
    #[test]
    fn hostile_inputs_never_panic() {
        let tiny = white(1, 1);
        let all = PreprocessOptions { auto_rotate: true, deskew: true, denoise: true, binarize: true };
        let p = preprocess(tiny, 300.0, &all).unwrap();
        assert_eq!((p.image.width, p.image.height), (1, 1));
        // All-black: no paper, nothing to judge.
        let mut black = white(80, 80);
        for px in black.rgba.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[0, 0, 0, 255]);
        }
        let p = preprocess(black, 300.0, &all).unwrap();
        assert_eq!(p.inverse_transform, InverseTransform::identity(), "all-black is inconclusive");
        // NaN boxes never poison downstream math: the finite corners bound the mapped box,
        // and a box with no finite corners comes back unchanged.
        let mapped = p.inverse_transform.map_rect([f32::NAN, 0.0, 5.0, 5.0]);
        assert!(mapped.iter().all(|v| v.is_finite()), "{mapped:?}");
        let unchanged = InverseTransform::identity().map_rect([f32::NAN; 4]);
        assert!(unchanged.iter().all(|v| v.is_nan()), "{unchanged:?}");
    }

    fn gray_at(img: &mut OcrImage, x: u32, y: u32, v: u8) {
        let o = ((y * img.width + x) * 4) as usize;
        if let Some(p) = img.rgba.get_mut(o..o + 3) {
            p.copy_from_slice(&[v, v, v]);
        }
    }

    /// On a clean page denoising takes the isolated specks and leaves strokes one pixel wide
    /// (the crossbar of an "e" on a 1-bit scan), which a median over the whole page erases.
    #[test]
    fn denoise_keeps_thin_strokes_on_a_clean_page() {
        let mut src = white(64, 64);
        fill(&mut src, 10, 20, 30, 1);
        let bar = src.clone();
        fill(&mut src, 50, 50, 1, 1);
        let p = preprocess(src, 300.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(p.image.rgba == bar.rgba, "the speck is gone and the bar is whole");
    }

    /// Under 300 dpi a full stop can be a single pixel: denoising must not turn "2.5" into "25".
    #[test]
    fn denoise_keeps_a_one_pixel_decimal_point_on_a_low_dpi_scan() {
        let mut src = white(30, 30);
        fill(&mut src, 8, 8, 2, 12); // a digit's stem
        fill(&mut src, 13, 19, 1, 1); // the point after it
        let p = preprocess(src, 100.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert_eq!(p.image.width, 90);
        assert!(p.image.byte(40.0, 58.0, 0) < 128, "the point is still dark");
    }

    /// Points in a small crop, away from their digits, do not make a speckled page either.
    #[test]
    fn denoise_keeps_a_one_pixel_point_in_a_small_low_dpi_crop() {
        let mut src = white(96, 32);
        fill(&mut src, 20, 8, 2, 12);
        fill(&mut src, 40, 19, 1, 1);
        fill(&mut src, 80, 19, 1, 1);
        let p = preprocess(src, 100.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!([121.0, 241.0].iter().all(|&x| p.image.byte(x, 58.0, 0) < 128), "the points are still dark");
    }

    /// Nor is a column of digits with their points in the squares next to them.
    #[test]
    fn denoise_keeps_a_column_of_points_beside_their_digits() {
        for (side, dpi) in [(1, 100.0f32), (2, 150.0), (2, 300.0)] {
            let mut src = white(64, 320);
            for i in 0..10u32 {
                fill(&mut src, 20, 8 + 32 * i, 2, 12);
                fill(&mut src, 38 + i * 5 % 9, 15 + 32 * i + i * 7 % 11, side, side);
            }
            let p = preprocess(src.clone(), dpi, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            assert!(p.image.rgba == resize_bilinear(&src, f64::from(300.0 / dpi)).unwrap().rgba, "side: {side}, dpi: {dpi}");
        }
    }

    /// A few points far from any stroke do not make a clean page under 300 dpi a speckled one.
    #[test]
    fn denoise_keeps_a_few_scattered_points_on_a_low_dpi_scan() {
        let mut src = white(200, 240);
        let points = || (0..12u32).map(|i| (10 + i * 53 % 180, 15 + i * 18));
        for (x, y) in points() {
            fill(&mut src, x, y, 1, 1);
        }
        let p = preprocess(src, 100.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(points().all(|(x, y)| p.image.byte(f64::from(x * 3 + 1), f64::from(y * 3 + 1), 0) < 128));
    }

    /// A clean table ruled all over in dotted lines, straight or on a slant, the dots close or far
    /// apart, is only enlarged.
    #[test]
    fn denoise_leaves_a_table_in_dotted_lines_alone_on_a_low_dpi_scan() {
        for (gap, slant, side) in [(4, 0, 1), (4, 1, 1), (12, 0, 1), (12, 1, 1), (12, 1, 2)] {
            let mut src = white(320, 400);
            for along in (0..300u32).step_by(gap) {
                for across in (20..380u32).step_by(20) {
                    fill(&mut src, 10 + along, across + slant * along / 20, side, side);
                }
            }
            for y in (28..380).step_by(60) {
                for x in (30..90).step_by(6) {
                    fill(&mut src, x, y, 1, 8); // letters
                    fill(&mut src, x, y + 4, 3, 1);
                }
            }
            let p = preprocess(src.clone(), 100.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            assert!(p.image.rgba == resize_bilinear(&src, 3.0).unwrap().rgba, "gap: {gap}, slant: {slant}, side: {side}");
        }
    }

    /// Nor does the same kind of table scanned askew count as speckled, rows and columns both turned:
    /// rounding to whole pixels moves its dots a little out of line.
    #[test]
    fn denoise_leaves_a_dotted_table_scanned_askew_alone() {
        let mut src = white(340, 420);
        let mut dot = |x: u32, y: u32| fill(&mut src, 30 + x - y / 37, 10 + y + x / 37, 1, 1);
        for along in (0..380u32).step_by(11) {
            (0..380).step_by(20).filter(|_| along < 300).for_each(|y| dot(along, y));
            (0..300).step_by(60).for_each(|x| dot(x, along));
        }
        let p = preprocess(src.clone(), 100.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(p.image.rgba == resize_bilinear(&src, 3.0).unwrap().rgba);
    }

    /// A black-and-white scan under 300 dpi with a few specks all over loses them, touching ones
    /// included, and keeps a stroke one pixel wide but for the pixel at each end. A point of 2×2
    /// pixels stays, since none of the specks is that large.
    #[test]
    fn denoise_clears_a_lightly_speckled_low_dpi_scan() {
        for per_mille in [3, 10] {
            let mut src = white(200, 240);
            fill(&mut src, 20, 10, 160, 1);
            fill(&mut src, 100, 14, 2, 2);
            let mut seed = 7u64;
            for y in 20..240 {
                for x in 0..200 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    if (seed >> 33) % 1000 < per_mille {
                        fill(&mut src, x, y, 1, 1);
                    }
                }
            }
            // Dark pixels under the stroke.
            let dark = |img: &OcrImage, top: u32| grayscale(img).iter().skip((img.width * top) as usize).filter(|&&g| g < 128).count();
            let p = preprocess(src.clone(), 200.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            assert!(dark(&p.image, 30) * 10 < dark(&src, 20), "{per_mille}: {} from {}", dark(&p.image, 30), dark(&src, 20));
            // The stroke is 30..270 once enlarged.
            assert!((32..268).all(|x| p.image.byte(f64::from(x), 15.0, 0) < 128), "{per_mille}: the stroke is unbroken");
            assert!(p.image.byte(151.0, 22.0, 0) < 128, "{per_mille}: the point is still dark");
        }
    }

    /// Dust of one to four pixels goes too, on a page at 300 dpi as under it.
    #[test]
    fn denoise_clears_dust_of_one_to_four_pixels() {
        for dpi in [200.0, 300.0] {
            let mut src = white(600, 600);
            let mut seed = 7u64;
            for _ in 0..1000 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let at = (seed >> 33) as u32;
                fill(&mut src, at % 599, at / 599 % 599, 1 + (seed >> 62) as u32 % 2, 1 + (seed >> 63) as u32);
            }
            let dark = |img: &OcrImage| grayscale(img).iter().filter(|&&g| g < 128).count();
            let p = preprocess(src.clone(), dpi, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            assert!(dark(&p.image) * 10 < dark(&src), "{dpi} dpi: {} from {}", dark(&p.image), dark(&src));
        }
    }

    /// Under 300 dpi the dots of ordinary type are as small as dust of up to 2×2 pixels, and finer dust
    /// is like the parts of broken letters, or of any at 100 dpi: they stay, and the dust away from them
    /// goes.
    #[test]
    fn denoise_keeps_the_small_parts_of_letters_on_a_dusty_low_dpi_scan() {
        // The dust's largest side, one letter in how many has a dot, and how much 300 dpi enlarges.
        for (side, every, scale) in [(2u32, 4usize, 2u32), (1, 1, 2), (1, 4, 3)] {
            let mut src = white(600, 600);
            let letters = || (0..20u32).flat_map(|row| (0..40u32).map(move |i| (20 + i * 7, 20 + row * 14)));
            for (x, y) in letters() {
                fill(&mut src, x, y + 4, 1, 5);
            }
            for (x, y) in letters().step_by(every) {
                fill(&mut src, x, y, 2, side);
            }
            let mut seed = 7u64;
            for _ in 0..700 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let at = (seed >> 33) as u32;
                fill(&mut src, at % 599, 300 + at / 599 % 299, 1 + (seed >> 62) as u32 % side, 1 + (seed >> 63) as u32 % side);
            }
            let dark = |img: &OcrImage, top: u32| grayscale(img).iter().skip((img.width * top) as usize).filter(|&&g| g < 128).count();
            let p = preprocess(src.clone(), 300.0 / scale as f32, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            let kept = letters().step_by(every).all(|(x, y)| p.image.byte(f64::from(x * scale + 1), f64::from(y * scale + 1), 0) < 128);
            assert!(kept, "side {side}, scale {scale}: the dots are still dark");
            let (before, after) = (dark(&src, 320) * (scale * scale) as usize, dark(&p.image, 320 * scale));
            assert!(after * 10 < before, "side {side}, scale {scale}: {after} from {before}");
        }
    }

    /// A page of numbers, each a pair of stems with a point of `side` pixels a side between them, `apart`
    /// pixels from both, and dust as large as the points below them. Returns the points too.
    fn dusty_numbers(side: u32, apart: u32) -> (OcrImage, Vec<(u32, u32)>) {
        let mut src = white(600, 600);
        let mut points = Vec::new();
        for i in 0..400u32 {
            let (x, y) = (20 + i % 20 * 28, 20 + i / 20 * 14);
            fill(&mut src, x, y, 2, 10);
            fill(&mut src, x + side + 2 * apart, y, 2, 10);
            fill(&mut src, x + 1 + apart, y + 10 - side, side, side);
            points.push((x + 1 + apart, y + 10 - side));
        }
        let mut seed = 7u64;
        for _ in 0..700 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let at = (seed >> 33) as u32;
            fill(&mut src, at % 599, 310 + at / 599 % 289, 1 + (seed >> 62) as u32 % side, 1 + (seed >> 63) as u32 % side);
        }
        (src, points)
    }

    /// A decimal point stands by itself between two digits, a few pixels from both: "23.20" must not
    /// turn into "23 20", on a page with coarse dust or with fine dust.
    #[test]
    fn denoise_keeps_decimal_points_on_a_dusty_150_dpi_scan() {
        for (side, apart) in [(2, 4), (2, 5), (1, 4), (1, 5)] {
            let (src, points) = dusty_numbers(side, apart);
            let p = preprocess(src, 150.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            let kept = points.iter().filter(|&&(x, y)| p.image.byte(f64::from(x * 2 + 1), f64::from(y * 2 + 1), 0) < 128).count();
            assert_eq!(kept, points.len(), "side {side}, {apart} pixels apart");
        }
    }

    /// Which way is up is found before the dust goes. On a sideways scan the digit after a decimal point
    /// lies below it, where a stroke marks the point as dust.
    #[test]
    fn denoise_keeps_decimal_points_on_a_dusty_sideways_scan() {
        let on = PreprocessOptions { auto_rotate: true, denoise: true, ..Default::default() };
        for (side, apart) in [(1, 4), (1, 5), (2, 4)] {
            let (mut src, points) = dusty_numbers(side, apart);
            // Feet on both digits: the detector knows upright type by its heavier bottom.
            for &(x, y) in &points {
                let foot = y + side - 2;
                fill(&mut src, x - apart - 7, foot, 8, 2);
                fill(&mut src, x + side + apart, foot, 8, 2);
            }
            let upright = preprocess(src.clone(), 150.0, &on).unwrap();
            assert_eq!(upright.inverse_transform.apply(2.0, 4.0), (1.0, 2.0), "an upright page is not turned");
            let kept = |image: &OcrImage| points.iter().filter(|&&(x, y)| image.byte(f64::from(x * 2 + 1), f64::from(y * 2 + 1), 0) < 128).count();
            assert_eq!(kept(&upright.image), points.len(), "side {side}, {apart} pixels apart");
            for turns in 1..=3 {
                let turned = preprocess(rotate_quarter_turns(&src, turns), 150.0, &on).unwrap();
                assert_eq!(kept(&turned.image), points.len(), "side {side}, {apart} pixels apart, {turns} quarter turns");
                assert!(turned.image.rgba == upright.image.rgba, "side {side}, {apart} pixels apart, {turns} quarter turns");
            }
        }
    }

    /// The full stops and colons of small type are single pixels at 150 dpi, with a letter on one side
    /// only: "12:30" must not turn into "1230".
    #[test]
    fn denoise_keeps_full_stops_and_colons_on_a_dusty_150_dpi_scan() {
        let mut src = white(600, 600);
        let mut marks = Vec::new();
        for i in (0..400u32).filter(|i| i % 4 < 3) {
            let (x, y) = (20 + i % 20 * 28, 20 + i / 20 * 14);
            fill(&mut src, x, y, 2, 10);
            marks.push((x + 4, y + 9));
            if i % 4 == 0 {
                marks.push((x + 4, y + 4));
            }
        }
        for &(x, y) in &marks {
            fill(&mut src, x, y, 1, 1);
        }
        let mut seed = 7u64;
        for _ in 0..700 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let at = (seed >> 33) as u32;
            fill(&mut src, at % 599, 310 + at / 599 % 289, 1, 1);
        }
        let p = preprocess(src, 150.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(marks.iter().all(|&(x, y)| p.image.byte(f64::from(x * 2 + 1), f64::from(y * 2 + 1), 0) < 128));
    }

    /// A single pixel of dust beside a digit is too near to be taken as a speck: the median after that
    /// wipes it out.
    #[test]
    fn denoise_smooths_the_specks_left_beside_strokes() {
        let (mut src, points) = dusty_numbers(2, 5);
        let beside = || points.iter().step_by(3).map(|&(x, y)| (x - 9, y - 4));
        for (x, y) in beside() {
            fill(&mut src, x, y, 1, 1);
        }
        let p = preprocess(src, 150.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        let dark = |x: u32, y: u32| (0..2).any(|dy| (0..2).any(|dx| p.image.byte(f64::from(x * 2 + dx), f64::from(y * 2 + dy), 0) < 128));
        assert!(beside().all(|(x, y)| !dark(x, y)));
    }

    /// Dust with specks of up to three pixels a side is seen too, and loses its smaller specks.
    #[test]
    fn denoise_clears_the_small_specks_of_larger_dust() {
        let mut src = white(640, 640);
        let mut small = Vec::new();
        // One speck in three squares of 32 pixels in five, out of line with the others.
        for i in (0..400u32).filter(|i| i * 7 % 25 >= 10) {
            let (x, y) = (i % 20 * 32 + 1 + i * i * 7 % 29, i / 20 * 32 + 1 + i * i * 11 % 28);
            let (across, down) = (1 + i % 3, 1 + i / 3 % 3);
            fill(&mut src, x, y, across, down);
            if across < 3 && down < 3 {
                small.push((x, y));
            }
        }
        let p = preprocess(src, 200.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(small.iter().all(|&(x, y)| p.image.byte(((f64::from(x) + 0.5) * 1.5).floor(), ((f64::from(y) + 0.5) * 1.5).floor(), 0) == 255));
    }

    /// Specks can miss many squares of bare paper, as they do between lines of dense type, and
    /// still be taken: here they miss 11 squares in 25.
    #[test]
    fn denoise_clears_specks_that_miss_some_squares_of_a_low_dpi_scan() {
        let mut src = white(320, 320);
        let mut seed = 7u64;
        for square in (0..100u32).filter(|i| i * 7 % 25 >= 11) {
            for _ in 0..3 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let at = (seed >> 33) as u32;
                fill(&mut src, square % 10 * 32 + 1 + at % 30, square / 10 * 32 + 1 + at / 30 % 30, 1, 1);
            }
        }
        let dark = |img: &OcrImage| grayscale(img).iter().filter(|&&g| g < 128).count();
        let p = preprocess(src.clone(), 200.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(dark(&p.image) * 10 < dark(&src), "{} from {}", dark(&p.image), dark(&src));
    }

    /// The search around each speck is bounded, so a large page full of them is cleaned like a small
    /// one. One pixel in 100 is where that search has the most to do.
    #[test]
    fn denoise_clears_a_large_speckled_page() {
        let mut src = white(1500, 1500);
        let mut seed = 7u64;
        for y in 0..1500 {
            for x in 0..1500 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                if (seed >> 33).is_multiple_of(100) {
                    fill(&mut src, x, y, 1, 1);
                }
            }
        }
        let dark = |img: &OcrImage| grayscale(img).iter().filter(|&&g| g < 128).count();
        let p = preprocess(src.clone(), 300.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(dark(&p.image) * 10 < dark(&src), "{} from {}", dark(&p.image), dark(&src));
    }

    /// Under 100 dpi a lightly speckled page keeps the ends of strokes one pixel wide, which taking
    /// its specks would eat. A 100 dpi scan whose page box was rounded up still loses its specks.
    #[test]
    fn denoise_keeps_the_ends_of_thin_strokes_on_a_speckled_72_dpi_scan() {
        let mut src = white(200, 240);
        for x in (20..180).step_by(10) {
            fill(&mut src, x, 6, 1, 8);
        }
        let mut seed = 7u64;
        for y in 20..240 {
            for x in 0..200 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                if (seed >> 33) % 1000 < 3 {
                    fill(&mut src, x, y, 1, 1);
                }
            }
        }
        let read = |dpi: f32| preprocess(src.clone(), dpi, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap().image;
        let low = read(72.0);
        // The middle of a source pixel once enlarged.
        let mid = |i: u32| ((f64::from(i) + 0.5) * 300.0 / 72.0).floor();
        assert!((20..180).step_by(10).all(|x| low.byte(mid(x), mid(6), 0) < 128 && low.byte(mid(x), mid(13), 0) < 128));
        let dark = |img: &OcrImage, top: u32| grayscale(img).iter().skip((img.width * top) as usize).filter(|&&g| g < 128).count();
        assert!(dark(&read(99.9), 60) * 10 < dark(&src, 20));
    }

    /// 300 dpi short by a rounding error is still 300 dpi: specks go and nothing is enlarged.
    #[test]
    fn denoise_takes_a_rounded_300_dpi_for_300() {
        let mut src = white(32, 32);
        fill(&mut src, 15, 15, 1, 1);
        let p = preprocess(src, 299.99997, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        assert!(p.image.rgba == white(32, 32).rgba);
    }

    /// Black pixels scattered over a white page are noise, touching ones included.
    #[test]
    fn denoise_clears_salt_and_pepper() {
        for percent in [10, 25] {
            let mut src = white(64, 64);
            let mut seed = 7u64;
            for y in 0..64 {
                for x in 0..64 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    if (seed >> 33) % 100 < percent {
                        gray_at(&mut src, x, y, 0);
                    }
                }
            }
            let black = |img: &OcrImage| grayscale(img).iter().filter(|&&g| g < 128).count();
            let p = preprocess(src.clone(), 300.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
            assert!(black(&p.image) * 3 < black(&src), "{percent}%: {} from {}", black(&p.image), black(&src));
        }
    }

    /// A page that is noisy all over is still smoothed by the median.
    #[test]
    fn denoise_smooths_a_noisy_grey_page() {
        let src = noisy_page();
        let p = preprocess(src.clone(), 300.0, &PreprocessOptions { denoise: true, ..Default::default() }).unwrap();
        // The paper above the bar.
        let spread = |img: &OcrImage| {
            let paper: Vec<i32> = grayscale(img).iter().take(64 * 16).map(|&g| i32::from(g)).collect();
            paper.iter().map(|g| (g - 190).abs()).sum::<i32>()
        };
        assert!(spread(&p.image) * 3 < spread(&src) * 2, "{} from {}", spread(&p.image), spread(&src));
    }

    /// Grey paper (190 ± 40, from a fixed generator) with a bar of dark ink across it.
    fn noisy_page() -> OcrImage {
        let mut img = white(64, 64);
        let mut seed = 7u64;
        for y in 0..64 {
            for x in 0..64 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let noise = ((seed >> 33) % 81) as u8;
                let paper = if (28..34).contains(&y) { 10 } else { 150 };
                gray_at(&mut img, x, y, paper + noise);
            }
        }
        img
    }

    /// A page that is already black and white is read as scanned: binarizing neither thickens
    /// its strokes nor enlarges it.
    #[test]
    fn binarize_leaves_a_bilevel_page_alone() {
        let src = l_line();
        let p = preprocess(src.clone(), 200.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert_eq!((p.image.width, p.image.height), (src.width, src.height));
        assert!(p.image.rgba == src.rgba);
    }

    /// A 1-bit scan drawn a hair smaller has grey edges, and is still black and white.
    #[test]
    fn binarize_leaves_a_bilevel_page_with_blended_edges_alone() {
        let mut src = white(64, 64);
        for y in 10..54 {
            for (x, v) in [(20, 128), (21, 0), (22, 0), (23, 0), (24, 128)] {
                gray_at(&mut src, x, y, v);
            }
        }
        let p = preprocess(src.clone(), 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert!(p.image.rgba == src.rgba);
    }

    /// White margins do not turn a grey stroke into a black-and-white page.
    #[test]
    fn binarize_inks_a_grey_stroke_whatever_the_margins() {
        let mut src = white(300, 300);
        for y in 150..152 {
            for x in 100..144 {
                gray_at(&mut src, x, y, 70);
            }
        }
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert!((100..144).all(|x| p.image.byte(f64::from(x), 150.0, 0) == 0));
    }

    /// A grey stroke in the last column or row, as a region crop can leave one, is inked like any
    /// other.
    #[test]
    fn binarize_inks_a_grey_stroke_on_the_last_column_or_row() {
        for down in [true, false] {
            let at = |i: u32| if down { (63, i) } else { (i, 63) };
            let mut src = white(64, 64);
            for (x, y) in (10..54).map(at) {
                gray_at(&mut src, x, y, 70);
            }
            let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
            assert!((10..54).map(at).all(|(x, y)| p.image.byte(f64::from(x), f64::from(y), 0) == 0), "down: {down}");
        }
    }

    /// Black running off the right and bottom of the page, its last column and row blended with the
    /// white outside, is still black and white.
    #[test]
    fn binarize_leaves_black_blended_with_the_outside_of_the_page_alone() {
        let mut src = white(64, 64);
        for y in 40..64 {
            for x in 40..64 {
                gray_at(&mut src, x, y, if x == 63 || y == 63 { 128 } else { 0 });
            }
        }
        let p = preprocess(src.clone(), 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert!(p.image.rgba == src.rgba);
    }

    /// Binarizing clean grey type keeps the gap between two strokes open.
    #[test]
    fn binarize_keeps_a_narrow_gap_between_strokes_open() {
        let mut src = white(64, 64);
        for y in 10..50 {
            for x in (20..24).chain(26..30) {
                gray_at(&mut src, x, y, 40);
            }
        }
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert_eq!([22.0, 24.0, 25.0, 27.0].map(|x| p.image.byte(x, 30.0, 0)), [0, 255, 255, 0]);
    }

    /// Black type on a dark band (pure red has a grey of 76) of a white page stays readable: the
    /// band around the letters turns white, not black.
    #[test]
    fn binarize_keeps_black_type_on_a_dark_band_readable() {
        let mut src = white(80, 80);
        for y in 15..65 {
            for x in 10..70 {
                gray_at(&mut src, x, y, 76);
            }
        }
        fill(&mut src, 30, 25, 4, 25);
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        for y in 25..50u32 {
            let row = |x: u32| p.image.byte(f64::from(x), f64::from(y), 0);
            assert!((30..34).all(|x| row(x) == 0), "the stem is ink at y={y}");
            assert!((24..29).chain(35..40).all(|x| row(x) == 255), "the band beside it is white at y={y}");
        }
    }

    /// A pale stroke on grey paper is not broken along its length, and the paper stays white.
    #[test]
    fn binarize_keeps_a_pale_stroke_unbroken() {
        let mut src = white(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let stroke = (10..50).contains(&y) && (18..23).contains(&x);
                let ink = if y % 2 == 0 { 127 } else { 133 };
                gray_at(&mut src, x, y, if stroke { ink } else { 210 });
            }
        }
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        for y in 10..50u32 {
            let row = |x: u32| p.image.byte(f64::from(x), f64::from(y), 0);
            assert!((18..23).any(|x| row(x) == 0), "the stroke is broken at y={y}");
            assert!((0..18).chain(23..64).all(|x| row(x) == 255), "the paper is inked at y={y}");
        }
    }

    /// A stroke as wide as the window has no paper in the window of its middle pixels; they stay
    /// ink with the rest.
    #[test]
    fn binarize_does_not_hollow_a_stroke_as_wide_as_the_window() {
        let mut src = white(64, 64);
        for y in 10..54 {
            for x in 20..28 {
                gray_at(&mut src, x, y, 40);
            }
        }
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        assert!((20..28).all(|x| p.image.byte(f64::from(x), 30.0, 0) == 0));
    }

    /// Denoised and binarized, a noisy grey page comes out as black ink on white paper.
    #[test]
    fn a_noisy_grey_page_is_cleaned() {
        let options = PreprocessOptions { denoise: true, binarize: true, ..Default::default() };
        let gray = grayscale(&preprocess(noisy_page(), 300.0, &options).unwrap().image);
        let inked = |rows: std::ops::Range<usize>| gray.iter().skip(rows.start * 64).take(rows.len() * 64).filter(|&&g| g == 0).count();
        assert!(inked(29..33) * 10 > 9 * 4 * 64, "the bar is solid");
        assert_eq!(inked(0..26) + inked(36..64), 0, "the paper is white");
    }

    /// The one-pixel growth is load-bearing, pinned with a fixture that fragments without
    /// it: a thin anti-aliased-looking stroke on a grey scan (alternating dark and light
    /// pixels) — the raw Sauvola mask drops the light runs (the local window sits on a grey
    /// page, so the threshold falls below them), while the binarized image keeps the stroke
    /// whole.
    #[test]
    fn binarize_without_the_dilation_the_stroke_fragments_and_with_it_stays_whole() {
        let (w, h) = (64u32, 64u32);
        let mut src = white(w, h);
        let set = |img: &mut OcrImage, x: u32, y: u32, v: u8| {
            let o = ((y * w + x) * 4) as usize;
            if let Some(p) = img.rgba.get_mut(o..o + 3) {
                p.copy_from_slice(&[v, v, v]);
            }
        };
        for px in src.rgba.as_chunks_mut::<4>().0.iter_mut() {
            px[..3].copy_from_slice(&[210, 210, 210]); // a grey scan's paper
        }
        // The stroke: one pixel tall, alternating dark (reads as ink) and light (an
        // anti-aliased shoulder the threshold alone drops) in runs of two.
        for x in 8..56u32 {
            let v = if (x / 2) % 2 == 0 { 110 } else { 170 };
            set(&mut src, x, 32, v);
        }
        let (mask, _) = sauvola_masks(&src);
        let at = |x: u32, y: u32| mask[y as usize * w as usize + x as usize];
        let dropped: Vec<u32> = (12..52).filter(|&x| !at(x, 32)).collect();
        assert!(!dropped.is_empty(), "without the dilation the stroke fragments: these stroke pixels fall under the threshold at {dropped:?}");
        let p = preprocess(src, 300.0, &PreprocessOptions { binarize: true, ..Default::default() }).unwrap();
        // With the growth the stroke is whole, and the paper beside it stays white.
        assert!((12..52).all(|x| p.image.byte(f64::from(x), 32.0, 0) == 0), "the light runs rejoin the stroke");
        assert!((12..52).all(|x| p.image.byte(f64::from(x), 33.0, 0) == 255), "the paper is not inked");
        for x in 12..=51u32 {
            let ink_near = (-1i32..=1).any(|dy| {
                (-1i32..=1).any(|dx| {
                    let (nx, ny) = (x as i32 + dx, 32 + dy);
                    p.image.byte(f64::from(nx), f64::from(ny), 0) == 0
                })
            });
            assert!(ink_near, "the stroke is broken at x={x}");
        }
    }

    /// The deskew inverse, checked at OFF-CENTRE points (the centre maps to itself under any
    /// rotation, so it cannot catch a wrong sign): a point on a straightened line maps back
    /// onto the sheared source line, uphill and downhill.
    #[test]
    fn deskew_inverse_maps_off_centre_points_back_onto_the_source_line() {
        for degrees in [3.0, -3.0] {
            let src = sheared(degrees);
            let p = preprocess(src, 300.0, &PreprocessOptions { deskew: true, ..Default::default() }).unwrap();
            let slope = degrees.to_radians().tan();
            // The corrected first line sits at y = 20 (the fixture's base); the same ink was
            // at 20 + (x − 150)·slope in the source. Well off centre on purpose. The
            // rotation moves x a little too (it mixes in y: at most sin(5°)·40 ≈ 3.5 px
            // here), so the line is checked at the mapped x — a wrong sign still misses it
            // by ±(x−150)·slope, 6+ px at these offsets.
            for x in [30.0f64, 150.0, 270.0] {
                let (sx, sy) = p.inverse_transform.apply(x, 20.0);
                assert!((sx - x).abs() < 4.0, "{degrees}° x={x}: mapped to ({sx}, {sy})");
                let expected = 20.0 + (sx - 150.0) * slope;
                assert!((sy - expected).abs() < 2.0, "{degrees}° x={x}: ({sx}, {sy}), the source line is at {expected}");
            }
        }
    }
}
