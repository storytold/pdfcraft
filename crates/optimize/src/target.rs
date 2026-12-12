//! Optimize to a size: find the sharpest settings whose result fits a byte budget.
//!
//! Nothing in the optimizer's settings says how large the result will be, so getting a deck under
//! an email limit meant trying settings by hand. [`optimize_to_target`] does the trying:
//!
//! 1. It validates compatibility and runs all rung-independent clean-ups (fragment merging,
//!    configured discards, link clean-up, LZW-to-Flate and unencoded-stream compression) **once**.
//! 2. It runs the caller's `base` settings first. If the result already fits `target_bytes`, it
//!    returns immediately with every configured discard and clean-up honoured.
//! 3. Otherwise, it filters [`LADDER`] to rungs that actually tighten `base` for this document,
//!    and searches them by bisection (at most `ceil(log2(N + 1))` = 5 trials), reusing a bounded
//!    [`crate::flatten::RenderCache`] so tiled slides are rendered at most once across trials.

use pdfcraft_cos::{Document, SaveOptions, write_full};

use crate::flatten::RenderCache;
use crate::{Compression, OptimizeError, Report, Settings, Stage, TargetReport, prepare_for_target, run_rung_passes};

/// One step on the target-size optimization ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rung {
    /// Maximum pixels along any image's (or flattened slide's) longer side.
    pub max_dimension: u32,
    /// Maximum effective resolution in pixels per inch for colour/grayscale downsampling.
    pub max_ppi: u32,
    /// Maximum JPEG quality (1–100) for lossy images and flattened slides.
    pub quality: u8,
}

/// Settings from sharpest to smallest: every component (`max_dimension`, `max_ppi`, `quality`) is
/// monotonically non-increasing along the ladder, with at least one strictly decreasing at every
/// step, so smaller images and larger images alike shrink monotonically down the ladder.
pub const LADDER: [Rung; 18] = [
    Rung { max_dimension: 2048, max_ppi: 150, quality: 75 },
    Rung { max_dimension: 1920, max_ppi: 144, quality: 70 },
    Rung { max_dimension: 1920, max_ppi: 120, quality: 62 },
    Rung { max_dimension: 1600, max_ppi: 110, quality: 58 },
    Rung { max_dimension: 1600, max_ppi: 100, quality: 52 },
    Rung { max_dimension: 1440, max_ppi: 96, quality: 48 },
    Rung { max_dimension: 1280, max_ppi: 90, quality: 45 },
    Rung { max_dimension: 1280, max_ppi: 80, quality: 40 },
    Rung { max_dimension: 1152, max_ppi: 72, quality: 38 },
    Rung { max_dimension: 1024, max_ppi: 72, quality: 35 },
    Rung { max_dimension: 960, max_ppi: 64, quality: 32 },
    Rung { max_dimension: 800, max_ppi: 54, quality: 28 },
    Rung { max_dimension: 720, max_ppi: 48, quality: 25 },
    Rung { max_dimension: 640, max_ppi: 42, quality: 22 },
    Rung { max_dimension: 560, max_ppi: 36, quality: 18 },
    Rung { max_dimension: 480, max_ppi: 36, quality: 15 },
    Rung { max_dimension: 400, max_ppi: 28, quality: 12 },
    Rung { max_dimension: 320, max_ppi: 24, quality: 10 },
];

/// One rung tried during target-size optimization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trial {
    pub max_dimension: u32,
    pub max_ppi: u32,
    pub quality: u8,
    /// Size of the saved file in bytes.
    pub bytes: usize,
}

/// The result of [`optimize_to_target`].
pub struct TargetOutcome {
    /// The optimized document, for the caller to save.
    pub doc: Document,
    /// The settings that produced it.
    pub settings: Settings,
    pub report: Report,
    /// Every ladder rung tried after the base pass, in the order tried.
    pub trials: Vec<Trial>,
    /// Size of the saved file in bytes.
    pub bytes: usize,
    /// Whether `bytes` is within the target: false when even the smallest rung is not.
    pub fits: bool,
}

/// `base` tightened by rung `r` without ever widening any caller ceiling:
/// - `max_image_dimension` keeps the smaller of the caller's cap and `r.max_dimension` (when the
///   document actually has images larger than `r.max_dimension`, or the caller set a cap);
/// - `flatten_tiles` keeps the smaller of the caller's dimension/quality and the rung's (only when
///   flattening is enabled);
/// - `color` and `gray` tighten `target_ppi`/`above_ppi` (enabling downsampling) and, for callers
///   using JPEG, tighten quality; lossless (`Flate` / `Retain`) callers keep their compression.
fn apply_rung(base: &Settings, r: Rung, max_doc_dim: u32) -> Settings {
    let mut s = base.clone();
    s.target_bytes = None;
    let dim = base.max_image_dimension.map_or(r.max_dimension, |b| b.min(r.max_dimension));
    // Omit a no-op dimension cap when the caller didn't set one and no image exceeds `dim`.
    if base.max_image_dimension.is_some() || dim < max_doc_dim {
        s.max_image_dimension = Some(dim);
    }
    if s.flatten_tiles.enabled {
        s.flatten_tiles.max_dimension = base.flatten_tiles.max_dimension.min(dim);
        s.flatten_tiles.quality = base.flatten_tiles.quality.min(r.quality);
    }
    let ppi = f64::from(r.max_ppi);
    for image in [&mut s.color, &mut s.gray] {
        image.downsample = true;
        image.target_ppi = image.target_ppi.min(ppi);
        image.above_ppi = image.above_ppi.min(ppi * 1.5).max(image.target_ppi);
        if let Compression::Jpeg(q) = image.compression {
            image.compression = Compression::Jpeg(q.min(r.quality));
        }
    }
    s
}

/// Whether `base` uses lossy JPEG compression for images or slide flattening.
fn uses_jpeg(base: &Settings) -> bool {
    matches!(base.color.compression, Compression::Jpeg(_))
        || matches!(base.gray.compression, Compression::Jpeg(_))
        || base.flatten_tiles.enabled
}

/// Optimize a copy of `doc` with `base` toward `target_bytes`, measuring each candidate with a
/// standard full save (`write_full`).
pub fn optimize_to_target(
    doc: &Document,
    base: &Settings,
    target_bytes: u64,
    progress: &mut dyn FnMut(Stage) -> bool,
) -> Result<TargetOutcome, OptimizeError> {
    let (outcome, _) = optimize_to_target_with(doc, base, target_bytes, progress, &mut |d, s| {
        let opts = SaveOptions { object_streams: s.effective_object_streams(), ..SaveOptions::default() };
        Ok((write_full(d, &opts)?.len(), ()))
    })?;
    Ok(outcome)
}

/// [`optimize_to_target`] with a caller-supplied `measure` hook (for example, the engine runs
/// resource deduplication and writes with its `SaveOptions` so every trial measures the exact
/// final byte count and returns the winning payload without serializing again).
pub fn optimize_to_target_with<M>(
    doc: &Document,
    base: &Settings,
    target_bytes: u64,
    progress: &mut dyn FnMut(Stage) -> bool,
    measure: &mut dyn FnMut(&mut Document, &Settings) -> Result<(usize, M), OptimizeError>,
) -> Result<(TargetOutcome, M), OptimizeError> {
    let mut base_no_target = base.clone();
    base_no_target.target_bytes = None;

    // 1. Validate compatibility and run all rung-independent clean-ups once.
    let mut clean_base = doc.clone();
    let (pages, base_cleanup_report) = prepare_for_target(&mut clean_base, &base_no_target, progress)?;

    let mut render_cache = base_no_target.flatten_tiles.enabled.then(RenderCache::default);
    let lossy = uses_jpeg(&base_no_target);

    // 2. Run the caller's base settings first (attempt 1).
    let mut base_doc = clean_base.clone();
    let mut base_report = base_cleanup_report.clone();
    run_rung_passes(&mut base_doc, &pages, &base_no_target, &mut base_report, progress, render_cache.as_mut())?;
    let (base_bytes, base_measured) = measure(&mut base_doc, &base_no_target)?;
    if base_bytes as u64 <= target_bytes {
        base_report.target = Some(TargetReport {
            target_bytes,
            reached: true,
            attempts: 1,
            step: 0,
            max_dimension: None,
            max_ppi: None,
            max_jpeg_quality: None,
        });
        return Ok((
            TargetOutcome {
                doc: base_doc,
                settings: base_no_target,
                report: base_report,
                trials: Vec::new(),
                bytes: base_bytes,
                fits: true,
            },
            base_measured,
        ));
    }

    // 3. Build the deduplicated candidate ladder tailored to what can still shrink this document.
    let max_doc_dim = crate::images::max_image_longest_side(&base_doc);
    let mut candidates: Vec<(usize, Rung, Settings)> = Vec::with_capacity(LADDER.len());
    for (idx, &r) in LADDER.iter().enumerate() {
        let s = apply_rung(&base_no_target, r, max_doc_dim);
        if s == base_no_target || candidates.last().is_some_and(|(_, _, prev)| *prev == s) {
            continue;
        }
        candidates.push((idx + 1, r, s));
    }
    if candidates.is_empty() {
        base_report.target = Some(TargetReport {
            target_bytes,
            reached: false,
            attempts: 1,
            step: 0,
            max_dimension: None,
            max_ppi: None,
            max_jpeg_quality: None,
        });
        return Ok((
            TargetOutcome {
                doc: base_doc,
                settings: base_no_target,
                report: base_report,
                trials: Vec::new(),
                bytes: base_bytes,
                fits: false,
            },
            base_measured,
        ));
    }

    // 4. Binary search over the monotonic candidate ladder (at most ceil(log2(N + 1)) trials).
    let of = candidates.len();
    let max_trials = (usize::BITS - of.leading_zeros()) as usize;
    let mut trials = Vec::with_capacity(max_trials);

    struct Chosen<M> {
        step: usize,
        rung: Option<Rung>,
        doc: Document,
        settings: Settings,
        report: Report,
        bytes: usize,
        measured: M,
    }

    let mut best_fit: Option<Chosen<M>> = None;
    let mut smallest = Chosen {
        step: 0,
        rung: None,
        doc: base_doc,
        settings: base_no_target,
        report: base_report,
        bytes: base_bytes,
        measured: base_measured,
    };

    let (mut lo, mut hi) = (0usize, of - 1);
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let Some((step, r, settings)) = candidates.get(mid).cloned() else { break };
        let trial_num = trials.len() + 1;
        if !progress(Stage::Trial { n: trial_num, of: max_trials }) {
            return Err(OptimizeError::Cancelled);
        }
        let mut copy = clean_base.clone();
        let mut report = base_cleanup_report.clone();
        let mut trial_progress = |_| progress(Stage::Trial { n: trial_num, of: max_trials });
        run_rung_passes(&mut copy, &pages, &settings, &mut report, &mut trial_progress, render_cache.as_mut())?;
        let (bytes, measured) = measure(&mut copy, &settings)?;
        trials.push(Trial { max_dimension: r.max_dimension, max_ppi: r.max_ppi, quality: r.quality, bytes });

        let candidate = Chosen { step, rung: Some(r), doc: copy, settings, report, bytes, measured };
        if bytes as u64 <= target_bytes {
            best_fit = Some(candidate);
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        } else {
            if candidate.bytes < smallest.bytes {
                smallest = candidate;
            }
            lo = mid + 1;
        }
    }

    let attempts = 1 + trials.len();
    let (fits, mut chosen) = match best_fit {
        Some(b) => (true, b),
        None => (false, smallest),
    };
    chosen.report.target = Some(TargetReport {
        target_bytes,
        reached: fits,
        attempts,
        step: chosen.step,
        max_dimension: chosen.rung.map(|r| r.max_dimension),
        max_ppi: chosen.rung.map(|r| r.max_ppi),
        max_jpeg_quality: chosen.rung.filter(|_| lossy).map(|r| r.quality),
    });

    Ok((
        TargetOutcome {
            doc: chosen.doc,
            settings: chosen.settings,
            report: chosen.report,
            trials,
            bytes: chosen.bytes,
            fits,
        },
        chosen.measured,
    ))
}

#[cfg(test)]
mod tests {
    use pdfcraft_cos::{Dict, Object, Stream};

    use super::*;

    /// Every component of [`LADDER`] is monotonically non-increasing and at least one component
    /// strictly decreases at every step, guaranteeing monotonic behavior for images of any size.
    #[test]
    fn ladder_is_strictly_componentwise_monotonic() {
        for w in LADDER.windows(2) {
            let (a, b) = (w[0], w[1]);
            assert!(b.max_dimension <= a.max_dimension, "dimension rose: {a:?} -> {b:?}");
            assert!(b.max_ppi <= a.max_ppi, "ppi rose: {a:?} -> {b:?}");
            assert!(b.quality <= a.quality, "quality rose: {a:?} -> {b:?}");
            assert!(
                b.max_dimension < a.max_dimension || b.max_ppi < a.max_ppi || b.quality < a.quality,
                "duplicate rung: {a:?} -> {b:?}"
            );
        }
    }

    #[test]
    fn apply_rung_sets_every_place_the_size_is_decided_without_widening_ceilings() {
        let mut base = crate::Preset::Presentation.settings();
        base.max_image_dimension = Some(1024);
        base.flatten_tiles.max_dimension = 800;
        base.flatten_tiles.quality = 60;

        // A large rung must never widen caller ceilings.
        let wide = apply_rung(&base, Rung { max_dimension: 2048, max_ppi: 150, quality: 75 }, 4000);
        assert_eq!(wide.max_image_dimension, Some(1024));
        assert_eq!(wide.flatten_tiles.max_dimension, 800);
        assert_eq!(wide.flatten_tiles.quality, 60);
        assert_eq!(wide.color.compression, Compression::Jpeg(60));

        // Even when max_image_dimension is None, an explicit flatten_tiles.max_dimension is never widened.
        let mut base_no_cap = crate::Preset::Presentation.settings();
        base_no_cap.max_image_dimension = None;
        base_no_cap.flatten_tiles.max_dimension = 800;
        let s_flat = apply_rung(&base_no_cap, Rung { max_dimension: 1920, max_ppi: 144, quality: 70 }, 4000);
        assert_eq!(s_flat.flatten_tiles.max_dimension, 800);

        // Tighter rung narrows everything.
        let tight = apply_rung(&base, Rung { max_dimension: 640, max_ppi: 48, quality: 25 }, 4000);
        assert_eq!(tight.max_image_dimension, Some(640));
        assert_eq!(tight.flatten_tiles.max_dimension, 640);
        assert_eq!(tight.flatten_tiles.quality, 25);
        assert_eq!(tight.color.compression, Compression::Jpeg(25));
        assert_eq!(tight.gray.compression, Compression::Jpeg(25));

        // Lossless Flate compression stays lossless; only ppi and dimension tighten.
        let mut lossless = Settings::default();
        lossless.color.compression = Compression::Flate;
        let s_lossless = apply_rung(&lossless, Rung { max_dimension: 800, max_ppi: 54, quality: 28 }, 2000);
        assert_eq!(s_lossless.color.compression, Compression::Flate);
        assert_eq!(s_lossless.color.target_ppi, 54.0);
    }

    #[test]
    fn already_fitting_document_still_applies_discards_and_compatibility() {
        let mut doc = Document::new_empty();
        let thumb = doc.add(Object::Stream(Stream::from_raw(Dict::new(), vec![1, 2, 3, 4])));
        let pages_ref = doc.add(Object::Dict(Dict::new()));
        let mut page = Dict::new();
        page.set(b"Type".to_vec(), Object::name("Page"));
        page.set(b"Parent".to_vec(), Object::Ref(pages_ref));
        page.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 200.into(), 200.into()]));
        page.set(b"Thumb".to_vec(), Object::Ref(thumb));
        let page_ref = doc.add(Object::Dict(page));

        let mut pages = Dict::new();
        pages.set(b"Type".to_vec(), Object::name("Pages"));
        pages.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page_ref)]));
        pages.set(b"Count".to_vec(), Object::Int(1));
        doc.set(pages_ref, Object::Dict(pages));

        let mut cat = Dict::new();
        cat.set(b"Type".to_vec(), Object::name("Catalog"));
        cat.set(b"Pages".to_vec(), Object::Ref(pages_ref));
        let cat_ref = doc.add(Object::Dict(cat));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(cat_ref));

        let mut settings = Settings::default();
        settings.discard_thumbnails = true;
        settings.compatibility = crate::Compatibility::Pdf1_4;
        settings.target_bytes = Some(50 * 1024 * 1024);

        let report = crate::optimize(&mut doc, &settings).unwrap();
        assert_eq!(report.thumbnails, 1, "configured discards must run even when doc already fits target");
        assert_eq!(doc.version(), "1.4", "configured compatibility version must apply even when doc already fits target");
        assert!(doc.get(page_ref).as_dict().unwrap().get(b"Thumb").is_none());
        let tr = report.target.unwrap();
        assert!(tr.reached && tr.attempts == 1 && tr.step == 0);
    }
}
