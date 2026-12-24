//! pdfcraft-ocr — Scan & OCR ▸ Recognize text (L4).
//!
//! The caller renders a page to pixels ([`OcrImage`]) and hands it to a [`Recognizer`].
//! Generic OCR engines and raster processing live in `craft-ocr` (re-exported here):
//! - `OcrsRecognizer` (pure-Rust ocrs, MIT/Apache-2.0, with CC-BY-SA-4.0 models fetched by `cargo xtask models`; see `ATTRIBUTION.toml`)
//! - `TesseractCli` (off the web, driving an installed `tesseract` binary as an external process)
//! - `os_recognizer()` (native OS OCR such as `Windows.Media.Ocr` on Windows)
//! `merge` combines two engines' readings (ROVER), `preprocess` cleans the raster between rendering
//! and recognition, and [`text_layer`] turns words placed in PDF user space into page content:
//! invisible text (rendering mode 3) over each word, so the page becomes a searchable image
//! (Acrobat's "Searchable Image (Exact)": the image is left untouched).
//!
//! Visible editable output uses [`pdfcraft_fonts::TextPlan`] and optional craft-fonts glyph
//! outlines; unsupported visible characters become `?` and are counted. The engine's invisible
//! searchable layer uses empty Type3 programs and ToUnicode maps, preserving Unicode without
//! display fonts. WinAnsi-only invisible text keeps the standard Helvetica layout here.
//!
//! The ocrs models read English (unaccented Latin); `TesseractCli` and the OS recognizer (off the
//! web build) read whatever their installed language packs cover.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod addon_manifest;
#[cfg(not(target_arch = "wasm32"))]
pub mod addons;

pub use craft_ocr::*;

pub use pdfcraft_fonts::TextPlan;
pub use pdfcraft_fonts::helvetica_width;

/// PdfCraft's own source-tree model directory (`assets/models/`), passed to
/// `craft_ocr::Models::search_dirs_with_extra` so `cargo xtask models` works alongside `craft-ocr`.
pub fn model_search_dirs() -> Vec<std::path::PathBuf> {
    let extra = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/models");
    Models::search_dirs_with_extra(&[extra])
}

/// Find OCR models using `$PDFCRAFT_MODELS`, packaged executable directories, and PdfCraft's
/// `assets/models/` directory.
pub fn find_models() -> Option<Models> {
    let extra = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/models");
    Models::find_with_extra(&[extra])
}

/// A word placed on a page, in PDF user space: where its baseline starts (`origin`), the
/// vector along the baseline (`across`) and the vector to the letters' tops (`up`). The last
/// two span the word's box, whichever way the word is turned ([`WordDirection`]).
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedWord {
    pub text: String,
    /// The corner of the box where the baseline starts.
    pub origin: [f64; 2],
    /// From `origin` along the baseline to the box's next corner.
    pub across: [f64; 2],
    /// From `origin` toward the letters' tops, to the box's other neighbouring corner.
    pub up: [f64; 2],
    /// Confidence 0–100, when the engine reported one.
    pub confidence: Option<f32>,
    /// Which engine read this word (see [`Word::source`]).
    pub source: String,
}

impl PlacedWord {
    /// Place a pixel-space word with `to_user`, which maps an image pixel (x right, y down) to
    /// user space. The word's [`WordDirection`] picks the corner its baseline starts at and
    /// the edge it runs along, so a word read sideways stays sideways (#7254).
    pub fn place(word: &Word, to_user: impl Fn(f32, f32) -> [f64; 2]) -> PlacedWord {
        let [l, t, r, b] = word.rect;
        // The baseline's start and end, and the top of the first letter, in pixels.
        let (start, end, top) = match word.direction {
            WordDirection::Across => ((l, b), (r, b), (l, t)),
            WordDirection::Down => ((l, t), (l, b), (r, t)),
            WordDirection::Up => ((r, b), (r, t), (l, b)),
        };
        let o = to_user(start.0, start.1);
        let end = to_user(end.0, end.1);
        let top = to_user(top.0, top.1);
        PlacedWord {
            text: word.text.clone(),
            origin: o,
            across: [end[0] - o[0], end[1] - o[1]],
            up: [top[0] - o[0], top[1] - o[1]],
            confidence: word.confidence,
            source: word.source.clone(),
        }
    }
}

/// Helvetica's ascender and descender (em fractions): a word box spans about this much.
const BOX_EM: f64 = 0.93;
const DESCENT: f64 = 0.21;
/// Helvetica's cap height and x-height (em fractions).
const CAP_HEIGHT: f64 = 0.718;
const X_HEIGHT: f64 = 0.523;

/// How far `text`'s ink reaches above and below the baseline, in em fractions: a word box is
/// tight around the ink, so "DT" spans the cap height only, "sun" the x-height, and "gap" reaches
/// down to the descender. Text without letters or digits keeps the full ascender-descender span.
fn ink_extent(text: &str) -> (f64, f64) {
    if !text.chars().any(char::is_alphanumeric) {
        return (BOX_EM - DESCENT, -DESCENT);
    }
    let tall = text
        .chars()
        .any(|c| c.is_uppercase() || c.is_ascii_digit() || "bdfhijklt!?/\\()[]{}|'\"#$%&@".contains(c) || (c.is_alphabetic() && !c.is_ascii()));
    let low = text.chars().any(|c| "gjpqy()[]{}|_".contains(c));
    (if tall { CAP_HEIGHT } else { X_HEIGHT }, if low { -DESCENT } else { 0.0 })
}

fn num(v: f64) -> String {
    let s = format!("{:.4}", if v.abs() < 1e-9 { 0.0 } else { v });
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// One run of a word's planned characters in one Type3 font: the resource name, the codes to
/// show (one byte per character), and the run's start as an offset in em units from the word's
/// origin (the accumulated advances of the runs before it).
struct PlannedRun {
    font: String,
    codes: Vec<u8>,
    start: f64,
}

/// The planned runs of word `i` (the same index [`pdfcraft_fonts::TextPlan::for_words`] planned
/// the words with), or `None` when the word is drawn in Helvetica: every character has a
/// WinAnsi code, or nothing could be planned/registered for it (the pre-Unicode output).
fn planned_runs(plan: &pdfcraft_fonts::TextPlan, word: usize) -> Option<(Vec<PlannedRun>, f64)> {
    let enc = plan.encoding(word);
    if enc.is_empty() || !plan.registered(enc) {
        return None;
    }
    let mut runs: Vec<PlannedRun> = Vec::new();
    let mut total = 0.0;
    for &(f, code) in enc {
        let font = plan.fonts[f].name.as_str();
        match runs.last_mut() {
            Some(last) if last.font == font => last.codes.push(code),
            _ => runs.push(PlannedRun { font: font.to_string(), codes: vec![code], start: total }),
        }
        total += plan.advance(f, code);
    }
    (total.is_finite() && total > 0.0).then_some((runs, total))
}

/// Page content that writes `words` as VISIBLE text at their original boxes: the
/// editable-text output's page content. WinAnsi words are set in `/PCHelv` (standard
/// Helvetica); words with characters beyond WinAnsi are set in the plan's Type3 fonts, one run
/// per font. Each word fills its box — the font size comes from the box height and the
/// horizontal scaling is computed from the real advances of the font that draws the word
/// (Helvetica's approximated, the Type3 faces' exact) and emitted as an explicit `Tz`
/// percentage. Words whose box is empty (or whose text has no measurable width) are skipped; a
/// page that ends up with nothing simply shows nothing.
pub fn visible_text_layer(words: &[PlacedWord], plan: &pdfcraft_fonts::TextPlan) -> Vec<u8> {
    visible_text_layer_at(words, plan, 0)
}

/// Visible text for words starting at `word_offset` in a shared document plan.
pub fn visible_text_layer_at(words: &[PlacedWord], plan: &pdfcraft_fonts::TextPlan, word_offset: usize) -> Vec<u8> {
    // The rendering mode and the font are graphics state, which `ET` doesn't reset: without
    // `q … Q` they would stay set for every later content stream on the page, so text added
    // after OCR (a header or footer) drew invisibly (#3029).
    let mut out = b"/OCR BMC\nq\nBT\n0 Tr\n/PCHelv 1 Tf\n".to_vec();
    // The font and size the text state is set in, so a Tf is written only when they change.
    // (The header's size-1 Helvetica covers layers of WinAnsi words only.)
    let mut current: Option<(String, f64)> = Some(("PCHelv".to_string(), 1.0));
    for (i, w) in words.iter().enumerate() {
        let height = w.up[0].hypot(w.up[1]);
        let across = w.across[0].hypot(w.across[1]);
        let (ux, uy) = (w.across[0] / across, w.across[1] / across);
        let (vx, vy) = (w.up[0] / height, w.up[1] / height);
        if !across.is_finite()
            || !height.is_finite()
            || across <= 0.0
            || height <= 0.0
            || !ux.is_finite()
            || !vx.is_finite()
            || !w.origin.iter().all(|v| v.is_finite())
        {
            continue;
        }
        let size = height / BOX_EM;
        let runs = planned_runs(plan, word_offset.saturating_add(i));
        // The word's natural advance at this size: Helvetica's approximation, or the exact sum
        // of the planned glyphs' widths.
        let natural = runs.as_ref().map_or_else(|| helvetica_width(&w.text, size), |(_, total)| total * size);
        if natural.is_nan() || natural <= 0.0 {
            continue;
        }
        // Horizontal scaling as a percentage of the natural advance at this size, so the word
        // lands exactly on its box (100 = no scaling; a long box on a short word stretches it).
        let tz = (across / natural * 100.0).max(1.0);
        // The baseline sits above the box's bottom edge by the descender depth.
        let o = [w.origin[0] + vx * DESCENT * size, w.origin[1] + vy * DESCENT * size];
        out.extend_from_slice(format!("{} Tz ", num(tz)).as_bytes());
        match &runs {
            None => {
                if current.as_ref().is_some_and(|(f, s)| f != "PCHelv" || *s != size) {
                    out.extend_from_slice(format!("/PCHelv {} Tf ", num(size)).as_bytes());
                    current = Some(("PCHelv".to_string(), size));
                }
                out.extend_from_slice(format!("{} {} {} {} {} {} Tm ", num(ux), num(uy), num(vx), num(vy), num(o[0]), num(o[1])).as_bytes());
                out.extend(pdfcraft_fonts::literal(&pdfcraft_fonts::win_ansi(&w.text)));
                out.extend_from_slice(b" Tj\n");
            }
            Some((planned, total)) => {
                for run in planned {
                    if current.as_ref().is_some_and(|(f, s)| *f != run.font || *s != size) {
                        out.extend_from_slice(format!("/{} {} Tf ", run.font, num(size)).as_bytes());
                        current = Some((run.font.clone(), size));
                    }
                    // The run's origin: the word's baseline plus the across vector scaled by
                    // the advances before this run (the stretch applies to runs alike).
                    let frac = run.start / total;
                    out.extend_from_slice(
                        format!(
                            "{} {} {} {} {} {} Tm ",
                            num(ux),
                            num(uy),
                            num(vx),
                            num(vy),
                            num(o[0] + w.across[0] * frac),
                            num(o[1] + w.across[1] * frac)
                        )
                        .as_bytes(),
                    );
                    out.extend(pdfcraft_fonts::literal(&run.codes));
                    out.extend_from_slice(b" Tj\n");
                }
            }
        }
    }
    out.extend_from_slice(b"ET\nQ\nEMC\n");
    out
}

/// Page content that writes `words` as invisible text (rendering mode 3), each word stretched
/// to its box so selection and search highlight the right place. WinAnsi words are set in
/// `/PCHelv` (standard Helvetica); words with characters beyond WinAnsi are set in the plan's
/// Type3 fonts, one run per font, with the same exact box fit. Marked content `/OCR` so it can
/// be told apart from the page's own text.
pub fn text_layer(words: &[PlacedWord], plan: &pdfcraft_fonts::TextPlan) -> Vec<u8> {
    // `3 Tr` and the font are graphics state, which `ET` doesn't reset: without `q … Q` they
    // would stay set for every later content stream on the page, so text added after OCR (a
    // header or footer) drew invisibly (#3029).
    let mut out = b"/OCR BMC\nq\nBT\n3 Tr\n/PCHelv 1 Tf\n".to_vec();
    let mut current: Option<(String, f64)> = Some(("PCHelv".to_string(), 1.0));
    for (i, w) in words.iter().enumerate() {
        let runs = planned_runs(plan, i);
        let width = runs.as_ref().map_or_else(|| helvetica_width(&w.text, 1.0), |(_, total)| *total);
        let height = w.up[0].hypot(w.up[1]);
        let across = w.across[0].hypot(w.across[1]);
        // Only positive, finite geometry reaches the content stream: a zero-sized box cannot
        // be drawn, and a NaN or infinite one would put non-finite numbers on the page. (NaN
        // fails every comparison, so the positivity checks already refuse it; the finiteness
        // checks keep that property explicit.)
        if width <= 0.0 || !(height > 0.0 && height.is_finite()) || !(across > 0.0 && across.is_finite()) || !w.origin.iter().all(|v| v.is_finite()) {
            continue;
        }
        // The em square. Helvetica words: the word's own ink (cap height or x-height,
        // descenders or not) spans the box, so the text is as tall as the scanned word. Planned
        // (Type3) words: those Helvetica letter heights do not describe the face, so the box spans
        // the ascender-descender height. Either way the width is stretched to fit the word.
        let (top, bottom) = if runs.is_some() { (BOX_EM - DESCENT, -DESCENT) } else { ink_extent(&w.text) };
        let em = [w.up[0] / (top - bottom), w.up[1] / (top - bottom)];
        let o = [w.origin[0] - em[0] * bottom, w.origin[1] - em[1] * bottom];
        match &runs {
            None => {
                let ax = [w.across[0] / width, w.across[1] / width];
                if current.as_ref().is_some_and(|(f, s)| f != "PCHelv" || *s != 1.0) {
                    out.extend_from_slice(b"/PCHelv 1 Tf ");
                    current = Some(("PCHelv".to_string(), 1.0));
                }
                let m = [ax[0], ax[1], em[0], em[1], o[0], o[1]];
                let nums: Vec<String> = m.iter().map(|v| num(*v)).collect();
                out.extend_from_slice(nums.join(" ").as_bytes());
                out.extend_from_slice(b" Tm ");
                out.extend(pdfcraft_fonts::literal(&pdfcraft_fonts::win_ansi(&w.text)));
                out.extend_from_slice(b" Tj\n");
            }
            Some((planned, total)) => {
                for run in planned {
                    if current.as_ref().is_some_and(|(f, s)| *f != run.font || *s != 1.0) {
                        out.extend_from_slice(format!("/{} 1 Tf ", run.font).as_bytes());
                        current = Some((run.font.clone(), 1.0));
                    }
                    let m = [
                        w.across[0] / total,
                        w.across[1] / total,
                        em[0],
                        em[1],
                        o[0] + w.across[0] * run.start / total,
                        o[1] + w.across[1] * run.start / total,
                    ];
                    let nums: Vec<String> = m.iter().map(|v| num(*v)).collect();
                    out.extend_from_slice(nums.join(" ").as_bytes());
                    out.extend_from_slice(b" Tm ");
                    out.extend(pdfcraft_fonts::literal(&run.codes));
                    out.extend_from_slice(b" Tj\n");
                }
            }
        }
    }
    out.extend_from_slice(b"ET\nQ\nEMC\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_words_through_the_mapping() {
        // 2 pixels per point, page 612 × 792, y flipped.
        let to_user = |x: f32, y: f32| [x as f64 / 2.0, 792.0 - y as f64 / 2.0];
        let w = PlacedWord::place(&Word::new("Hello", [100.0, 200.0, 300.0, 240.0], "ocrs"), to_user);
        assert_eq!(w.origin, [50.0, 672.0]);
        assert_eq!(w.across, [100.0, 0.0]);
        assert_eq!(w.up, [0.0, 20.0]);
        assert_eq!(w.source, "ocrs");
        assert_eq!(w.confidence, None);
    }

    /// Confidence and source survive placement.
    #[test]
    fn placed_words_carry_confidence_and_source() {
        let to_user = |x: f32, y: f32| [x as f64, y as f64];
        let w = Word::new("Hi", [1.0, 2.0, 3.0, 4.0], "tesseract").with_confidence(87.5);
        let p = PlacedWord::place(&w, to_user);
        assert_eq!(p.confidence, Some(87.5));
        assert_eq!(p.source, "tesseract");
    }

    /// #7254: a word read sideways runs along its box's long edge, its letters' tops on the
    /// side the turn puts them; an upright word is placed as before.
    #[test]
    fn sideways_words_run_along_their_long_edge() {
        let to_user = |x: f32, y: f32| [x as f64, y as f64];
        let down = Word::new("ALPHA", [10.0, 20.0, 22.0, 100.0], "tesseract").with_direction(WordDirection::Down);
        let w = PlacedWord::place(&down, to_user);
        assert_eq!((w.origin, w.across, w.up), ([10.0, 20.0], [0.0, 80.0], [12.0, 0.0]));
        let w = PlacedWord::place(&down.with_direction(WordDirection::Up), to_user);
        assert_eq!((w.origin, w.across, w.up), ([22.0, 100.0], [0.0, -80.0], [-12.0, 0.0]));
        let w = PlacedWord::place(&Word::new("ALPHA", [10.0, 20.0, 90.0, 32.0], "ocrs"), to_user);
        assert_eq!((w.origin, w.across, w.up), ([10.0, 32.0], [80.0, 0.0], [0.0, -12.0]));
    }

    /// The text layer is Helvetica in WinAnsiEncoding: every character the model can recognise
    /// must be one it can hold, or recognised text would be saved as `?`. A model with a wider
    /// alphabet (Chinese, for example) needs a text layer in another font first.
    #[test]
    fn the_model_alphabet_fits_the_text_layer_font() {
        assert_eq!(pdfcraft_fonts::first_undrawable(ALPHABET), None);
    }

    /// `with_confidence` is clamped to the documented 0–100 scale: negatives (and −inf) are 0,
    /// anything over 100 (and +inf) is 100, in-scale values pass through, and NaN means no
    /// confidence was reported — the same `None` unknown the unreporting engines carry.
    #[test]
    fn with_confidence_clamps_and_treats_nan_as_unknown() {
        let c = |v: f32| Word::new("w", [0.0; 4], "ocrs").with_confidence(v).confidence;
        assert_eq!(c(0.0), Some(0.0));
        assert_eq!(c(50.0), Some(50.0));
        assert_eq!(c(100.0), Some(100.0));
        assert_eq!(c(-1.0), Some(0.0), "negatives clamp to 0");
        assert_eq!(c(f32::NEG_INFINITY), Some(0.0));
        assert_eq!(c(150.0), Some(100.0), "over 100 clamps to 100");
        assert_eq!(c(f32::INFINITY), Some(100.0));
        assert_eq!(c(f32::NAN), None, "NaN is unknown, not a confidence");
        assert_eq!(c(f32::EPSILON), Some(f32::EPSILON), "in-scale values are untouched");
    }

    #[test]
    fn text_layer_is_invisible_text_fitted_to_each_box() {
        let w = PlacedWord { text: "Hi".into(), origin: [10.0, 20.0], across: [30.0, 0.0], up: [0.0, 9.3], confidence: None, source: "ocrs".into() };
        let s = String::from_utf8(text_layer(&[w], &TextPlan::default())).unwrap();
        assert!(s.contains("3 Tr") && s.contains("/PCHelv 1 Tf"), "{s}");
        let width = helvetica_width("Hi", 1.0);
        // "Hi" has no descender: its box spans the cap height, from the baseline up.
        assert!(s.contains(&format!("{} 0 0 {} 10 20 Tm (Hi) Tj", num(30.0 / width), num(9.3 / CAP_HEIGHT))), "{s}");
        assert!(s.starts_with("/OCR BMC") && s.ends_with("EMC\n"));
    }

    /// #3029: the layer's invisible rendering mode and font end with the layer. Every operator
    /// that sets them sits inside a `q … Q` pair that the layer closes itself, so content drawn
    /// after it on the page starts from the graphics state it had before.
    #[test]
    fn the_layer_restores_the_graphics_state_it_changes() {
        let w = PlacedWord { text: "Hi".into(), origin: [10.0, 20.0], across: [30.0, 0.0], up: [0.0, 9.3], confidence: None, source: "ocrs".into() };
        let s = String::from_utf8(text_layer(&[w], &TextPlan::default())).unwrap();
        let mut depth = 0_i32;
        for token in s.split_ascii_whitespace() {
            match token {
                "q" => depth += 1,
                "Q" => depth -= 1,
                "Tr" | "Tf" | "Tm" => assert!(depth > 0, "`{token}` outside q … Q in {s:?}"),
                _ => {}
            }
            assert!(depth >= 0, "unbalanced Q in {s:?}");
        }
        assert_eq!(depth, 0, "the layer leaves a q open: {s:?}");
    }

    /// A word box is tight around the ink, so the text's size and baseline come from the letters:
    /// capitals, lowercase without ascenders, descenders.
    #[test]
    fn the_text_is_as_tall_as_the_scanned_word() {
        assert_eq!(ink_extent("DT"), (CAP_HEIGHT, 0.0));
        assert_eq!(ink_extent("402337"), (CAP_HEIGHT, 0.0));
        assert_eq!(ink_extent("sun"), (X_HEIGHT, 0.0));
        assert_eq!(ink_extent("gap"), (X_HEIGHT, -DESCENT));
        assert_eq!(ink_extent("Gallus.Ze@camtel.cm"), (CAP_HEIGHT, 0.0));
        assert_eq!(ink_extent("Corporation"), (CAP_HEIGHT, -DESCENT));
        assert_eq!(ink_extent("--"), (BOX_EM - DESCENT, -DESCENT));
        let w = PlacedWord { text: "gap".into(), origin: [0.0, 100.0], across: [20.0, 0.0], up: [0.0, 7.3], confidence: None, source: "ocrs".into() };
        let s = String::from_utf8(text_layer(&[w], &TextPlan::default())).unwrap();
        let em = 7.3 / (X_HEIGHT + DESCENT);
        assert!(s.contains(&format!(" 0 0 {} 0 {} Tm (gap) Tj", num(em), num(100.0 + em * DESCENT))), "{s}");
    }

    /// A word whose box is not positive, finite geometry never reaches the content stream:
    /// NaN, infinite and zero-sized boxes are dropped, so the layer never carries non-finite
    /// numbers.
    #[test]
    fn text_layer_refuses_non_finite_and_degenerate_boxes() {
        let word = |across: [f64; 2], up: [f64; 2], origin: [f64; 2]| PlacedWord {
            text: "Hi".into(),
            origin,
            across,
            up,
            confidence: Some(90.0),
            source: "tesseract".into(),
        };
        for (why, w) in [
            ("NaN across", word([f64::NAN, 0.0], [0.0, 9.3], [0.0; 2])),
            ("NaN up", word([30.0, 0.0], [f64::NAN, 1.0], [0.0; 2])),
            ("inf up", word([30.0, 0.0], [0.0, f64::INFINITY], [0.0; 2])),
            ("inf origin", word([30.0, 0.0], [0.0, 9.3], [0.0, f64::INFINITY])),
            ("zero across", word([0.0, 0.0], [0.0, 9.3], [0.0; 2])),
            ("NaN origin", word([30.0, 0.0], [0.0, 9.3], [0.0, f64::NAN])),
        ] {
            let s = String::from_utf8(text_layer(&[w], &TextPlan::default())).unwrap();
            assert_eq!(s, "/OCR BMC\nq\nBT\n3 Tr\n/PCHelv 1 Tf\nET\nQ\nEMC\n", "{why}: {s}");
            assert!(!s.contains("NaN") && !s.contains("inf"), "{why}: {s}");
        }
    }

    /// The editable-text layer draws visible text whose horizontal scaling is an explicit
    /// percentage computed from real Helvetica metrics: `Tz` × natural advance = box width.
    #[test]
    fn visible_text_layer_scales_by_a_percentage_of_real_metrics() {
        let w = PlacedWord { text: "Hi".into(), origin: [10.0, 20.0], across: [40.0, 0.0], up: [0.0, 9.3], confidence: None, source: "ocrs".into() };
        let s = String::from_utf8(visible_text_layer(&[w], &TextPlan::default())).unwrap();
        assert!(s.contains("0 Tr"), "visible, not invisible: {s}");
        let size = 9.3 / BOX_EM;
        let natural = helvetica_width("Hi", size);
        let tz = 40.0 / natural * 100.0;
        assert!(s.contains(&format!("{} Tz", num(tz))), "{s}");
        assert!(s.contains("(Hi) Tj"), "{s}");
        assert!(s.starts_with("/OCR BMC") && s.ends_with("EMC\n"));
    }

    /// Degenerate boxes and words with no measurable width are skipped, never divide by zero.
    #[test]
    fn visible_text_layer_skips_degenerate_words() {
        let word = |across: [f64; 2], up: [f64; 2], text: &str| PlacedWord {
            text: text.into(),
            origin: [0.0; 2],
            across,
            up,
            confidence: None,
            source: "ocrs".into(),
        };
        let words = vec![
            word([0.0, 0.0], [0.0, 9.0], "flat"),
            word([10.0, 0.0], [0.0, 0.0], "short"),
            word([f64::NAN, 0.0], [0.0, 9.0], "nan"),
            word([10.0, 0.0], [0.0, 9.0], ""),
            word([10.0, 0.0], [0.0, 9.0], "Hi"),
        ];
        let s = String::from_utf8(visible_text_layer(&words, &TextPlan::default())).unwrap();
        assert_eq!(s.matches("Tj").count(), 1, "only the one drawable word is written: {s}");
    }

    /// A word whose ORIGIN is not finite never reaches the visible layer either: a NaN or
    /// infinite origin would put "NaN"/"inf" into the content stream.
    #[test]
    fn visible_text_layer_refuses_non_finite_origins() {
        let word =
            |origin: [f64; 2]| PlacedWord { text: "Hi".into(), origin, across: [10.0, 0.0], up: [0.0, 9.0], confidence: None, source: "ocrs".into() };
        for (why, origin) in [("NaN x", [f64::NAN, 100.0]), ("inf y", [10.0, f64::INFINITY]), ("NaN both", [f64::NAN; 2])] {
            let s = String::from_utf8(visible_text_layer(&[word(origin)], &TextPlan::default())).unwrap();
            assert!(!s.contains("NaN") && !s.contains("inf"), "{why}: {s}");
            assert_eq!(s.matches("Tj").count(), 0, "{why}: {s}");
        }
    }

    /// After a Type3 word the text state goes back to Helvetica: the Latin words around a
    /// planned word must not inherit its font.
    #[test]
    fn helvetica_is_restored_after_a_planned_word() {
        if pdfcraft_fonts::CRAFT_FONTS.is_empty() {
            eprintln!("skipping: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
            return;
        }
        let word = |text: &str| PlacedWord {
            text: text.into(),
            origin: [10.0, 20.0],
            across: [60.0, 0.0],
            up: [0.0, 9.3],
            confidence: None,
            source: "ocrs".into(),
        };
        let words = [word("Hi"), word("日本"), word("Ho")];
        let mut plan = TextPlan::for_words(["Hi", "日本", "Ho"]);
        for (i, font) in plan.fonts.iter_mut().enumerate() {
            font.name = format!("PCOcr{i}");
        }
        let s = String::from_utf8(text_layer(&words, &plan)).unwrap();
        assert!(s.contains("/PCOcr0 1 Tf"), "{s}");
        // The last Helvetica selection comes after the Type3 run, and the Latin word after it
        // is drawn in Helvetica, not left in the planned font.
        assert!(s.rfind("/PCOcr0 1 Tf").unwrap_or(0) < s.rfind("/PCHelv 1 Tf").unwrap_or(usize::MAX), "{s}");
        // The `Q` closes the `q … Q` scope that keeps `3 Tr` from leaking into later content.
        assert!(s.ends_with("Tm (Ho) Tj\nET\nQ\nEMC\n"), "{s}");
        // The visible layer restores Helvetica with the word's size.
        let v = String::from_utf8(visible_text_layer(&words, &plan)).unwrap();
        assert!(v.rfind("/PCOcr0").unwrap_or(0) < v.rfind("/PCHelv").unwrap_or(usize::MAX), "{v}");
        assert!(v.contains("(Ho) Tj"), "{v}");
    }

    /// Words with characters beyond WinAnsi draw in the plan's Type3 font, one run, with the
    /// same exact box fit as the Helvetica words (the matrix x-axis spans across / advance).
    #[test]
    fn planned_words_draw_in_their_font_with_the_same_exact_fit() {
        if pdfcraft_fonts::CRAFT_FONTS.is_empty() {
            eprintln!("skipping: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
            return;
        }
        let w =
            PlacedWord { text: "日本".into(), origin: [10.0, 20.0], across: [60.0, 0.0], up: [0.0, 9.3], confidence: None, source: "ocrs".into() };
        let mut plan = TextPlan::for_words(["日本"]);
        // The names the registrar (pdfcraft_edit::add_type3_fonts) fills in — this crate
        // cannot reach it, so the test sets them where it reads them.
        for (i, font) in plan.fonts.iter_mut().enumerate() {
            font.name = format!("PCOcr{i}");
        }
        let codes: Vec<u8> = plan.encoding(0).iter().map(|&(_, c)| c).collect();
        assert_eq!(codes.len(), 2, "{codes:?}");
        let total = plan.advance_of(plan.encoding(0));
        let s = String::from_utf8(text_layer(std::slice::from_ref(&w), &plan)).unwrap();
        assert!(s.contains("/PCOcr0 1 Tf"), "{s}");
        assert!(s.contains(&format!("{} 0 0 10 10 22.1 Tm ", num(60.0 / total))), "{s}");
        assert!(s.contains(&format!("Tm {} Tj\n", String::from_utf8_lossy(&pdfcraft_fonts::literal(&codes)))), "{s}");
        // The visible layer: size from the box height, Tz from the Type3's own advance.
        let v = String::from_utf8(visible_text_layer(std::slice::from_ref(&w), &plan)).unwrap();
        let size = 9.3 / BOX_EM;
        assert!(v.contains(&format!("/PCOcr0 {} Tf ", num(size))), "{v}");
        assert!(v.contains(&format!("{} Tz", num(60.0 / (total * size) * 100.0))), "{v}");
    }

    /// Without planned characters (an empty plan: built without craft-fonts, or before the
    /// fonts are registered) the WinAnsi path stands, '?' included.
    #[test]
    fn unplanned_words_fall_back_to_win_ansi_question_marks() {
        let w =
            PlacedWord { text: "日本".into(), origin: [10.0, 20.0], across: [60.0, 0.0], up: [0.0, 9.3], confidence: None, source: "ocrs".into() };
        let s = String::from_utf8(text_layer(&[w], &TextPlan::default())).unwrap();
        assert!(s.contains("(??) Tj"), "{s}");
        assert!(!s.contains("PCOcr"), "{s}");
    }

    /// A character no face has a glyph for becomes the font's '?', still in the run, counted
    /// by the plan.
    #[test]
    fn substitutions_are_written_as_the_font_s_question_mark() {
        if pdfcraft_fonts::CRAFT_FONTS.is_empty() {
            eprintln!("skipping: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
            return;
        }
        let w = PlacedWord {
            text: "日\u{1f4a9}語".into(),
            origin: [0.0, 0.0],
            across: [60.0, 0.0],
            up: [0.0, 9.3],
            confidence: None,
            source: "ocrs".into(),
        };
        let mut plan = TextPlan::for_words(["日\u{1f4a9}語"]);
        for (i, font) in plan.fonts.iter_mut().enumerate() {
            font.name = format!("PCOcr{i}");
        }
        assert_eq!(plan.missing(), 1, "the emoji has no glyph anywhere");
        assert_eq!(plan.encoding(0).len(), 3, "it still gets an encoding: the font's ?");
        let codes: Vec<u8> = plan.encoding(0).iter().map(|&(_, c)| c).collect();
        let s = String::from_utf8(text_layer(&[w], &plan)).unwrap();
        assert!(s.contains(&format!("Tm {} Tj\n", String::from_utf8_lossy(&pdfcraft_fonts::literal(&codes)))), "{s}");
    }

    #[test]
    fn rotated_pages_keep_the_reading_direction() {
        // A page turned 90°: image x runs up the page.
        let to_user = |x: f32, y: f32| [y as f64, x as f64];
        let w = PlacedWord::place(&Word::new("Up", [0.0, 0.0, 50.0, 10.0], "ocrs"), to_user);
        assert_eq!(w.across, [0.0, 50.0]);
        assert_eq!(w.up, [-10.0, 0.0]);
    }

    /// The hashes [`Ocr::from_bytes`] checks are the ones `cargo xtask models` verifies.
    #[test]
    fn model_hashes_match_attribution() {
        let manifest = include_str!("../../../ATTRIBUTION.toml");
        for (file, sha256) in [(DETECTION_MODEL, DETECTION_MODEL_SHA256), (RECOGNITION_MODEL, RECOGNITION_MODEL_SHA256)] {
            let entry = manifest
                .split("[[fetched]]")
                .find(|e| e.contains(&format!("file = \"{file}\"")))
                .unwrap_or_else(|| panic!("{file} is not in ATTRIBUTION.toml"));
            assert!(entry.lines().any(|l| l == format!("sha256 = \"{sha256}\"")), "{file}: SHA-256 differs from ATTRIBUTION.toml");
        }
    }

    #[test]
    fn german_and_arabic_words_build_valid_text_layers() {
        let words = [
            PlacedWord {
                text: "Grüße".into(),
                origin: [10.0, 20.0],
                across: [40.0, 0.0],
                up: [0.0, 12.0],
                confidence: Some(95.0),
                source: "windows-ocr".into(),
            },
            PlacedWord {
                text: "العربية".into(),
                origin: [60.0, 20.0],
                across: [50.0, 0.0],
                up: [0.0, 12.0],
                confidence: Some(90.0),
                source: "windows-ocr".into(),
            },
        ];
        let plan = TextPlan::for_words(words.iter().map(|w| w.text.as_str()));
        let invisible = text_layer(&words, &plan);
        let visible = visible_text_layer(&words, &plan);
        assert!(invisible.starts_with(b"/OCR BMC\nq\nBT\n3 Tr\n"));
        assert!(invisible.ends_with(b"ET\nQ\nEMC\n"));
        assert!(visible.starts_with(b"/OCR BMC\nq\nBT\n0 Tr\n"));
        assert!(visible.ends_with(b"ET\nQ\nEMC\n"));
    }
}
