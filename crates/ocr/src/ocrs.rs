//! The pure-Rust engine: the ocrs crate with its pre-trained models, wrapped as a
//! [`Recognizer`] (`OcrsRecognizer`). Reading is offline and local; the models do not report a
//! confidence, so its words have `confidence: None`.

use std::path::{Path, PathBuf};

use rten_imageproc::{RectF, RotatedRect};

use super::{Line, MAX_PIXELS, MAX_SIDE, OcrError, OcrImage, RecognizeOptions, Recognizer, Word};

/// The validated byte length of a `width` × `height` RGBA raster, with the same caps
/// [`OcrImage::new`] applies: zero sides are empty, sides over [`MAX_SIDE`] or totals over
/// [`MAX_PIXELS`] are too large. `Ocr::recognize` takes raw dimensions (they come from
/// callers, ultimately from documents, so they are untrusted), and the naive
/// `width * height * 4` overflows `u32` for absurd values — the caps are checked first, in
/// `usize`, so nothing overflows and nothing huge is ever touched.
fn checked_len(width: u32, height: u32) -> Result<usize, OcrError> {
    if width == 0 || height == 0 {
        return Err(OcrError::EmptyImage);
    }
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(OcrError::ImageTooLarge);
    }
    let pixels = (width as usize).checked_mul(height as usize).ok_or(OcrError::ImageTooLarge)?;
    if pixels > MAX_PIXELS as usize {
        return Err(OcrError::ImageTooLarge);
    }
    pixels.checked_mul(4).ok_or(OcrError::ImageTooLarge)
}

/// The languages the models read (ISO 639-1); all use the Latin alphabet without accents.
pub const LANGUAGES: &[(&str, &str)] = &[("en", "English")];

/// The model files, as named in ATTRIBUTION.toml.
pub const DETECTION_MODEL: &str = "text-detection.onnx";
pub const RECOGNITION_MODEL: &str = "text-recognition.onnx";

/// The (detection, recognition) file pairs a model folder may hold, preferred first: the current
/// ONNX files, then the legacy RTEN files.
pub const MODEL_PAIRS: [(&str, &str); 2] = [(DETECTION_MODEL, RECOGNITION_MODEL), ("text-detection.rten", "text-recognition.rten")];
/// Their SHA-256s, as in ATTRIBUTION.toml. [`Ocr::from_bytes`] loads nothing else: rten's ONNX
/// parser can spin forever on bytes that aren't a model (64 × 0xff does).
pub const DETECTION_MODEL_SHA256: &str = "a917b23dbd9524b465df7e922641b3ff2981623df4ded5a0234004ef2fee7cfe";
pub const RECOGNITION_MODEL_SHA256: &str = "86c145c2edb96c8caed5b1ebb8f44d706408922211451c309c625157dd6061c5";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub const ALPHABET: &str = " 0123456789!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~€ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Where the two model files are.
#[derive(Clone, Debug, PartialEq)]
pub struct Models {
    pub detection: PathBuf,
    pub recognition: PathBuf,
}

impl Models {
    pub fn dirs_beside_exe(exe_dir: &Path) -> Vec<PathBuf> {
        vec![exe_dir.join("models"), exe_dir.join("../Resources/models"), exe_dir.join("../share/pdfcraft/models")]
    }

    /// The models in `dir`, preferring current ONNX files over legacy RTEN files. An incomplete
    /// update never mixes formats or hides an intact legacy pair.
    pub fn in_dir(dir: &Path) -> Option<Models> {
        MODEL_PAIRS.into_iter().find_map(|(detection, recognition)| {
            let m = Models { detection: dir.join(detection), recognition: dir.join(recognition) };
            (m.detection.is_file() && m.recognition.is_file()).then_some(m)
        })
    }

    /// Look for the models: `$PDFCRAFT_MODELS`, then `models/` beside the executable (and
    /// `Resources/models` in a macOS bundle), then the source tree's `assets/models/`.
    pub fn find() -> Option<Models> {
        Self::search_dirs().iter().find_map(|d| Self::in_dir(d))
    }

    /// The directories [`Models::find`] looks in, in order.
    pub fn search_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(d) = std::env::var_os("PDFCRAFT_MODELS") {
            dirs.push(PathBuf::from(d));
        }
        if let Some(exe) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
            dirs.extend(Self::dirs_beside_exe(&exe));
        }
        dirs.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/models"));
        dirs
    }
}

/// How far each found line is widened before its image is cut out for recognition, as fractions
/// of the line's median word height: above and below every word, and before its first and after
/// its last word. ocrs grows each word box by a fixed 3 pixels, a sliver of a letter on a page
/// scanned at 300 dpi or more: the line images clipped the first and last letters ("The" read as
/// "he", "and" as "an", closing full stops lost), and the more so the higher the resolution.
/// Chosen on synthetic pages at 150 to 400 dpi, clean and noisy, and on MDPBench's pages. More
/// padding above and below costs small, noisy text (the recogniser scales each line image to a
/// fixed height, so the margin leaves less height for the letters): at 0.15 the 8 pt "Telefon"
/// label of a noisy form scanned at 150 dpi read "Teleton".
const LINE_PAD_ACROSS: f32 = 0.12;
const LINE_PAD_ALONG: f32 = 0.1;

/// Widen `line` (its word boxes, in reading order) as [`LINE_PAD_ACROSS`] and
/// [`LINE_PAD_ALONG`] say, after the lines were found, so finding them is unchanged. Returns the
/// box the words covered before, which the recognised words are clipped to: the text layer sizes
/// its text from them.
fn pad_line(line: &mut [RotatedRect]) -> Option<RectF> {
    let before = rten_imageproc::bounding_rect(line.iter())?;
    // A box's height runs along its up axis and its width along the line, whichever way the
    // line lies on the page.
    let mut heights: Vec<f32> = line.iter().map(RotatedRect::height).filter(|h| h.is_finite() && *h > 0.0).collect();
    heights.sort_by(f32::total_cmp);
    let height = heights.get(heights.len() / 2).copied().unwrap_or(0.0);
    let last = line.len().saturating_sub(1);
    for (i, r) in line.iter_mut().enumerate() {
        let along = if i == 0 || i == last { 2.0 * LINE_PAD_ALONG * height } else { 0.0 };
        let across = 2.0 * LINE_PAD_ACROSS * height;
        r.resize(r.width() + along, r.height() + across);
    }
    Some(before)
}

/// `rect` ([left, top, right, bottom]) clipped to `to`; unchanged if that leaves nothing: a word
/// wholly in the padding is a letter the line found had cut off, and keeps its own box.
fn clip(rect: [f32; 4], to: Option<RectF>) -> [f32; 4] {
    let Some(to) = to else { return rect };
    let [l, t, r, b] = rect;
    let clipped = [l.max(to.left()), t.max(to.top()), r.min(to.right()), b.min(to.bottom())];
    if clipped[0] < clipped[2] && clipped[1] < clipped[3] { clipped } else { rect }
}

/// A loaded recogniser. Loading takes a moment; keep one and reuse it.
pub struct Ocr {
    engine: ocrs::OcrEngine,
    /// The detection model's fixed input size, (width, height) pixels, when it declares one: a
    /// page much larger than that is detected in tiles.
    pub(crate) detector_input: Option<(u32, u32)>,
}

impl Ocr {
    pub fn load(models: &Models) -> Result<Ocr, OcrError> {
        let load = |p: &Path| rten::Model::load_file(p).map_err(|e| OcrError::Load(p.display().to_string(), e.to_string()));
        Self::with_models(load(&models.detection)?, load(&models.recognition)?)
    }

    /// Load the models from the contents of their files, where there is no file system (the web
    /// build downloads them). Bytes that aren't the files ATTRIBUTION.toml names are an error.
    pub fn from_bytes(detection: Vec<u8>, recognition: Vec<u8>) -> Result<Ocr, OcrError> {
        let load = |name: &str, sha256: &str, data: Vec<u8>| {
            if sha256_hex(&data) != sha256 {
                return Err(OcrError::Load(name.into(), "not the expected model file (SHA-256 differs)".into()));
            }
            rten::Model::load(data).map_err(|e| OcrError::Load(name.into(), e.to_string()))
        };
        Self::with_models(load(DETECTION_MODEL, DETECTION_MODEL_SHA256, detection)?, load(RECOGNITION_MODEL, RECOGNITION_MODEL_SHA256, recognition)?)
    }

    /// Load the models from the contents of files the user installed (an OCR add-on's folder):
    /// no pinned digest, the trust [`Ocr::load`] gives the models folder. The caller reads the
    /// files and checks any digest their manifest lists; `name` names them in an error.
    pub fn from_installed_bytes(name: &str, detection: Vec<u8>, recognition: Vec<u8>) -> Result<Ocr, OcrError> {
        let load = |data: Vec<u8>| rten::Model::load(data).map_err(|e| OcrError::Load(name.into(), e.to_string()));
        Self::with_models(load(detection)?, load(recognition)?)
    }

    fn with_models(detection: rten::Model, recognition: rten::Model) -> Result<Ocr, OcrError> {
        let detector_input = detector_input(&detection);
        let params = ocrs::OcrEngineParams {
            detection_model: Some(detection),
            recognition_model: Some(recognition),
            alphabet: Some(ALPHABET.into()),
            ..Default::default()
        };
        let engine = ocrs::OcrEngine::new(params).map_err(|e| OcrError::Load("ocr engine".into(), e.to_string()))?;
        Ok(Ocr { engine, detector_input })
    }

    /// Load the models found by [`Models::find`].
    pub fn find() -> Result<Ocr, OcrError> {
        Self::load(&Models::find().ok_or(OcrError::NoModels)?)
    }

    /// Recognise the text in an RGBA (or RGB, or grey) image, `width` × `height` pixels.
    pub fn recognize(&self, pixels: &[u8], width: u32, height: u32) -> Result<Vec<Line>, OcrError> {
        if pixels.is_empty() {
            return Err(OcrError::EmptyImage);
        }
        let want = checked_len(width, height)?;
        // ocrs wants 1 or 3 channels.
        let rgb: std::borrow::Cow<[u8]> = if pixels.len() == want {
            pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect::<Vec<u8>>().into()
        } else {
            pixels.into()
        };
        let err = |e: &dyn std::fmt::Display| OcrError::Recognize(e.to_string());
        let source = ocrs::ImageSource::from_bytes(&rgb, (width, height)).map_err(|e| err(&e))?;
        let input = self.engine.prepare_input(source).map_err(|e| err(&e))?;
        let found = self.detect_words(&rgb, width, height, &input)?;
        let mut lines = self.engine.find_text_lines(&input, &found);
        let before: Vec<Option<RectF>> = lines.iter_mut().map(|l| pad_line(l)).collect();
        let read = self.engine.recognize_text(&input, &lines).map_err(|e| err(&e))?;
        let channels = channels_of(&rgb, width, height);
        let median = median_word_height(&found);
        use ocrs::TextItem;
        let mut out = Vec::new();
        for (i, (line, before_rect)) in read.iter().zip(before.iter()).enumerate() {
            let Some(line) = line else { continue };
            let upright: Vec<Word> = line
                .words()
                .map(|w| {
                    let r = w.bounding_rect();
                    Word::new(w.to_string(), clip([r.left() as f32, r.top() as f32, r.right() as f32, r.bottom() as f32], *before_rect), "ocrs")
                })
                .filter(|w| !w.text.trim().is_empty())
                .collect();
            if upright.is_empty() {
                continue;
            }
            // A tall line that read as almost nothing is sideways text turned on the page:
            // re-read it turned and keep the reading that wins.
            let sideways = is_sideways_candidate(&lines[i], &upright, median)
                .then(|| self.sideways(&rgb, width, height, channels, &lines[i], &upright))
                .flatten();
            if let Some(sw) = sideways {
                out.push(Line { words: sw });
                continue;
            }
            out.push(Line { words: upright });
        }
        Ok(out)
    }

    /// The words in a page, `rgb` (1 or 3 bytes per pixel) prepared as `page`. A page at least
    /// twice the detector's input along an axis whose text is small once shrunk to that input
    /// ([`crate::pitch`]) is detected in overlapping tiles ([`crate::tiles`]), each word kept by the
    /// tile whose core holds its centre and moved back to page pixels.
    fn detect_words(&self, rgb: &[u8], width: u32, height: u32, page: &ocrs::OcrInput) -> Result<Vec<RotatedRect>, OcrError> {
        let err = |e: &dyn std::fmt::Display| OcrError::Recognize(e.to_string());
        let tiles = self.detector_input.map(|input| crate::tiles::tiles(width, height, input)).unwrap_or_default();
        let area = (width as usize).checked_mul(height as usize).filter(|&a| a > 0);
        let channels = area.and_then(|a| rgb.len().is_multiple_of(a).then(|| rgb.len() / a)).filter(|c| matches!(c, 1 | 3));
        let (Some(channels), Some(input), true) = (channels, self.detector_input, tiles.len() > 1) else {
            return self.engine.detect_words(page).map_err(|e| err(&e));
        };
        // Large print reads as well whole, at a quarter of the detection time.
        if !crate::pitch::lines(rgb, width, height, channels, input).wants_tiles() {
            return self.engine.detect_words(page).map_err(|e| err(&e));
        }
        let mut words = Vec::new();
        for tile in &tiles {
            let pixels = crate::tiles::crop(rgb, width, channels, tile.crop)
                .ok_or_else(|| OcrError::Recognize("a detection tile lies outside the page".into()))?;
            let source = ocrs::ImageSource::from_bytes(&pixels, (tile.width(), tile.height())).map_err(|e| err(&e))?;
            let input = self.engine.prepare_input(source).map_err(|e| err(&e))?;
            let (dx, dy) = (tile.crop[0] as f32, tile.crop[1] as f32);
            for word in self.engine.detect_words(&input).map_err(|e| err(&e))? {
                let centre = word.center();
                let (x, y) = (centre.x + dx, centre.y + dy);
                if tile.owns(x, y) {
                    words.push(RotatedRect::new(rten_imageproc::PointF::from_yx(y, x), word.up_axis(), word.width(), word.height()));
                }
            }
        }
        Ok(words)
    }

    /// The sideways pass for one candidate line: crop the line's region (already widened by
    /// [`pad_line`]), turn it 90° both ways, read both, and keep the reading that has more
    /// non-space characters than the upright one. The winning words are placed with their
    /// `across`/`up` vectors pointing up the page.
    fn sideways(&self, rgb: &[u8], width: u32, height: u32, channels: Option<usize>, line: &[RotatedRect], upright: &[Word]) -> Option<Vec<Word>> {
        let channels = channels?;
        let region = crop_region(line, width, height);
        // The detector sees the line as a column of a few characters; widen the region to the
        // full extent of the ink so the crop covers the whole line.
        let region = expand_to_ink(rgb, width, height, channels, region, 60);
        let crop = crate::tiles::crop(rgb, width, channels, region)?;
        let (w, h) = ((region[2] - region[0]) as usize, (region[3] - region[1]) as usize);
        if w == 0 || h == 0 {
            return None;
        }
        // Turn the crop both ways; each becomes a wide, short image with the line horizontal.
        let cw = rotate_cw(&crop, w, h, channels);
        let ccw = rotate_ccw(&crop, w, h, channels);
        let (rw, rh) = (h as u32, w as u32);
        // The line's ends carry extension lines and arrows (wide, faint marks); trim each
        // turning to its main text band so the marks are not read as characters.
        let read_turn = |px: &[u8]| -> Option<(Vec<Word>, usize, Vec<u8>)> {
            let (l0, r1) = main_band_cols(px, rw as usize, rh as usize, channels, 17);
            let trimmed = slice_cols(px, rw as usize, rh as usize, channels, l0, r1);
            let words = self.recognize_crop(&trimmed, (r1 - l0) as u32, rh)?;
            Some((words, l0, trimmed))
        };
        let (cw_words, cw_l0, cw_trim) = read_turn(&cw)?;
        let (ccw_words, ccw_l0, ccw_trim) = read_turn(&ccw)?;
        // The models report no confidence, so judge the two turnings by their letters: a line
        // turned the right way reads as its real characters (a number, no letters), while the
        // wrong way turns the strokes into letter-like garbage.
        let letters = |words: &[Word]| words.iter().map(|w| w.text.chars().filter(|c| c.is_ascii_alphabetic()).count()).sum::<usize>();
        let (best, rot, l0, trim) = if letters(&cw_words) <= letters(&ccw_words) {
            (cw_words, Rotation::Cw, cw_l0, cw_trim)
        } else {
            (ccw_words, Rotation::Ccw, ccw_l0, ccw_trim)
        };
        // The sideways reading only wins if it reads more than the upright one did.
        if non_space(&best) <= non_space(upright) {
            return None;
        }
        // A decimal point is a small mark the models drop; if the reading is a number with a
        // gap that holds one, join the digit groups with it.
        let tw = trim.len() / (rh as usize * channels);
        let merged = merge_decimal(&best, &trim, tw, rh as usize, channels);
        // The winning words are in the trimmed band; shift them back to the full turning
        // before mapping them to the page (which recovers the orientation from the rect).
        let full: Vec<Word> = merged
            .iter()
            .map(|w| {
                let [lc, tc, rc, bc] = w.rect;
                Word::new(w.text.clone(), [lc + l0 as f32, tc, rc + l0 as f32, bc], "ocrs")
            })
            .collect();
        Some(map_back(full, region, rot))
    }

    /// Read a single-line crop (the turned candidate region) with the full upright pipeline,
    /// returning its words in the crop's pixel space.
    fn recognize_crop(&self, rgb: &[u8], width: u32, height: u32) -> Option<Vec<Word>> {
        let err = |e: &dyn std::fmt::Display| OcrError::Recognize(e.to_string());
        let source = ocrs::ImageSource::from_bytes(rgb, (width, height)).map_err(|e| err(&e)).ok()?;
        let input = self.engine.prepare_input(source).map_err(|e| err(&e)).ok()?;
        let found = self.detect_words(rgb, width, height, &input).ok()?;
        let mut lines = self.engine.find_text_lines(&input, &found);
        let _ = lines.iter_mut().map(|l| pad_line(l)).collect::<Vec<_>>();
        let read = self.engine.recognize_text(&input, &lines).ok()?;
        use ocrs::TextItem;
        let mut words = Vec::new();
        for line in read.iter().flatten() {
            for w in line.words() {
                let r = w.bounding_rect();
                let text = w.to_string();
                if !text.trim().is_empty() {
                    words.push(Word::new(text, [r.left() as f32, r.top() as f32, r.right() as f32, r.bottom() as f32], "ocrs"));
                }
            }
        }
        Some(words)
    }
}

/// The image's channel count (1 or 3), when `rgb` is a whole `width` × `height` raster of it.
fn channels_of(rgb: &[u8], width: u32, height: u32) -> Option<usize> {
    let area = (width as usize).checked_mul(height as usize).filter(|&a| a > 0)?;
    rgb.len().is_multiple_of(area).then(|| rgb.len() / area).filter(|c| matches!(c, 1 | 3))
}

/// The page's median word height (the middle of the found boxes' heights), for judging a line
/// as tall relative to the page.
fn median_word_height(found: &[RotatedRect]) -> f32 {
    let mut heights: Vec<f32> = found.iter().map(RotatedRect::height).filter(|h| h.is_finite() && *h > 0.0).collect();
    heights.sort_by(f32::total_cmp);
    heights.get(heights.len() / 2).copied().unwrap_or(0.0)
}

/// Whether `line` (its word boxes, in reading order) is a sideways candidate: its box is much
/// taller than wide and tall relative to the page's median word height, or it read as one or
/// two characters stacked vertically.
fn is_sideways_candidate(line: &[RotatedRect], upright: &[Word], median: f32) -> bool {
    let Some(bounds) = rten_imageproc::bounding_rect(line.iter()) else { return false };
    let (w, h) = (bounds.width(), bounds.height());
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return false;
    }
    let tall = h >= 2.5 * w && (median <= 0.0 || h >= 2.0 * median);
    let chars: usize = upright.iter().map(|w| w.text.trim().chars().count()).sum();
    let stacked = chars <= 2 && h >= w;
    tall || stacked
}

/// A word's non-space character count, summed over its words.
fn non_space(words: &[Word]) -> usize {
    words.iter().map(|w| w.text.trim().chars().filter(|c| !c.is_whitespace()).count()).sum()
}

/// The candidate line's crop region in page pixels: its (padded) word boxes' bounding rect,
/// clamped to the page and at least one pixel wide and tall.
fn crop_region(line: &[RotatedRect], page_w: u32, page_h: u32) -> [u32; 4] {
    let Some(bounds) = rten_imageproc::bounding_rect(line.iter()) else { return [0, 0, 0, 0] };
    let clamp = |v: f32, max: u32| v.round().clamp(0.0, max as f32) as u32;
    let (l, t, r, b) = (clamp(bounds.left(), page_w), clamp(bounds.top(), page_h), clamp(bounds.right(), page_w), clamp(bounds.bottom(), page_h));
    [l, t, r.max(l + 1), b.max(t + 1)]
}

/// Widen a region to cover the full extent of the ink around it. The detector sees a sideways
/// line as a column of a few characters, so its boxes miss the line's ends; the ink's bounding
/// box, within a margin of the boxes, recovers the whole line.
fn expand_to_ink(rgb: &[u8], width: u32, height: u32, channels: usize, region: [u32; 4], margin: u32) -> [u32; 4] {
    let (l, t, r, b) = (
        region[0].saturating_sub(margin),
        region[1].saturating_sub(margin),
        region[2].min(width).saturating_add(margin),
        region[3].min(height).saturating_add(margin),
    );
    let mut min_x: Option<u32> = None;
    let mut min_y: Option<u32> = None;
    let mut max_x: Option<u32> = None;
    let mut max_y: Option<u32> = None;
    for y in t..b {
        for x in l..r {
            let idx = ((y as usize) * width as usize + x as usize) * channels;
            let lum =
                if channels == 1 { rgb[idx] as u32 } else { (rgb[idx] as u32 * 299 + rgb[idx + 1] as u32 * 587 + rgb[idx + 2] as u32 * 114) / 1000 };
            if lum < 128 {
                min_x = Some(min_x.map(|v| v.min(x)).unwrap_or(x));
                min_y = Some(min_y.map(|v| v.min(y)).unwrap_or(y));
                max_x = Some(max_x.map(|v| v.max(x)).unwrap_or(x));
                max_y = Some(max_y.map(|v| v.max(y)).unwrap_or(y));
            }
        }
    }
    match (min_x, min_y, max_x, max_y) {
        (Some(min_x), Some(min_y), Some(max_x), Some(max_y)) => [min_x, min_y, max_x.max(min_x + 1), max_y.max(min_y + 1)],
        _ => region,
    }
}

/// The main band of columns of a `w` × `h` image: the leftmost and rightmost columns of the
/// column-group with the most ink, where a group allows gaps up to `gap` columns. A sideways
/// line's ends often carry extension lines or arrows (wide, faint marks); the text itself is
/// the densest column-group, so the band excludes the end marks.
fn main_band_cols(crop: &[u8], w: usize, h: usize, ch: usize, gap: usize) -> (usize, usize) {
    let mut col = vec![0u32; w];
    for y in 0..h {
        for (x, c) in col.iter_mut().enumerate() {
            let idx = (y * w + x) * ch;
            let lum =
                if ch == 1 { crop[idx] as u32 } else { (crop[idx] as u32 * 299 + crop[idx + 1] as u32 * 587 + crop[idx + 2] as u32 * 114) / 1000 };
            if lum < 128 {
                *c += 1;
            }
        }
    }
    let mut bands: Vec<(usize, usize, u32)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut last: Option<usize> = None;
    let mut ink = 0u32;
    for (x, &c) in col.iter().enumerate() {
        if c == 0 {
            continue;
        }
        match last {
            Some(l) if x - l > gap => {
                if let Some(s) = start {
                    bands.push((s, l, ink));
                }
                start = Some(x);
                ink = c;
            }
            None => {
                start = Some(x);
                ink = c;
            }
            _ => ink += c,
        }
        last = Some(x);
    }
    if let (Some(s), Some(l)) = (start, last) {
        bands.push((s, l, ink));
    }
    match bands.iter().max_by_key(|b| b.2) {
        Some((s, e, _)) => (*s, e + 1),
        None => (0, w),
    }
}

/// A `w` × `h` image's columns `[l0, r1)`, as a `(r1 - l0)` × `h` image.
fn slice_cols(crop: &[u8], w: usize, h: usize, ch: usize, l0: usize, r1: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity((r1 - l0) * h * ch);
    for y in 0..h {
        for x in l0..r1 {
            let idx = (y * w + x) * ch;
            out.extend_from_slice(&crop[idx..idx + ch]);
        }
    }
    out
}

/// Whether a vertical strip `[left, right)` of a `w` × `h` image holds a small mark — a
/// decimal point the models drop. A point is a run of columns whose ink is short (under 24
/// rows), which keeps it distinct from a tall character whose strokes also fall in the gap.
fn gap_mark(crop: &[u8], w: usize, h: usize, ch: usize, left: usize, right: usize) -> bool {
    let right = right.min(w);
    if right <= left {
        return false;
    }
    let mut run = 0;
    let mut best_run = 0;
    for x in left..right {
        let mut rows = 0;
        for y in 0..h {
            let idx = (y * w + x) * ch;
            let lum =
                if ch == 1 { crop[idx] as u32 } else { (crop[idx] as u32 * 299 + crop[idx + 1] as u32 * 587 + crop[idx + 2] as u32 * 114) / 1000 };
            if lum < 128 {
                rows += 1;
            }
        }
        if (1..24).contains(&rows) {
            run += 1;
            best_run = best_run.max(run);
        } else {
            run = 0;
        }
    }
    best_run >= 2
}

/// A decimal point is a small mark the models drop. If `words` (in the `crop`'s pixel space)
/// is a number — two digit groups — with a gap that holds a small mark, the mark is the
/// dropped point: join the groups with it into a single word.
fn merge_decimal(words: &[Word], crop: &[u8], w: usize, h: usize, ch: usize) -> Vec<Word> {
    if words.len() != 2 {
        return words.to_vec();
    }
    let all_digits = words.iter().all(|w| !w.text.is_empty() && w.text.chars().all(|c| c.is_ascii_digit()));
    if !all_digits {
        return words.to_vec();
    }
    let [a_l, a_t, a_r, a_b] = words[0].rect;
    let [b_l, b_t, b_r, b_b] = words[1].rect;
    // the gap between the two digit groups, in the crop's pixel space
    let left = a_r.round() as usize;
    let right = b_l.round() as usize;
    if right <= left || !gap_mark(crop, w, h, ch, left, right) {
        return words.to_vec();
    }
    let rect = [a_l.min(b_l), a_t.min(b_t), a_r.max(b_r), a_b.max(b_b)];
    vec![Word::new(format!("{}.{}", words[0].text, words[1].text), rect, "ocrs")]
}

/// Turn a `w` × `h` image (x right, y down) 90° clockwise: the result is `h` wide and `w`
/// tall, with the source's bottom-left at the result's top-left.
fn rotate_cw(pixels: &[u8], w: usize, h: usize, ch: usize) -> Vec<u8> {
    let mut out = vec![0u8; h * w * ch];
    for yd in 0..w {
        for xd in 0..h {
            let (xs, ys) = (yd, h - 1 - xd);
            let (s, d) = ((ys * w + xs) * ch, (yd * h + xd) * ch);
            out[d..d + ch].copy_from_slice(&pixels[s..s + ch]);
        }
    }
    out
}

/// Turn a `w` × `h` image 90° anticlockwise: the result is `h` wide and `w` tall, with the
/// source's top-left at the result's bottom-left.
fn rotate_ccw(pixels: &[u8], w: usize, h: usize, ch: usize) -> Vec<u8> {
    let mut out = vec![0u8; h * w * ch];
    for yd in 0..w {
        for xd in 0..h {
            let (xs, ys) = (w - 1 - yd, xd);
            let (s, d) = ((ys * w + xs) * ch, (yd * h + xd) * ch);
            out[d..d + ch].copy_from_slice(&pixels[s..s + ch]);
        }
    }
    out
}

/// Which way the winning crop was turned.
enum Rotation {
    Cw,
    Ccw,
}

/// Map the words of a turned crop (its pixel space, `h` wide and `w` tall) back to page
/// pixels with their `across`/`up` vectors pointing up the page.
fn map_back(words: Vec<Word>, region: [u32; 4], rot: Rotation) -> Vec<Word> {
    let [l, t, r, b] = region.map(|v| v as f32);
    let (w, h) = (r - l, b - t);
    words
        .into_iter()
        .map(|word| {
            let [lc, tc, rc, bc] = word.rect;
            let (origin, across, up) = match rot {
                // Turned clockwise: the line reads bottom-to-top, so `across` points up and
                // `up` points left.
                Rotation::Cw => ([l + bc, t + h - lc], [0.0, -(rc - lc)], [-(bc - tc), 0.0]),
                // Turned anticlockwise: the line reads top-to-bottom, so `across` points
                // down and `up` points up.
                Rotation::Ccw => ([l + w - lc, t + bc], [-(rc - lc), 0.0], [0.0, -(bc - tc)]),
            };
            Word::new(word.text, page_box(origin, across, up), "ocrs").with_orientation(origin, across, up)
        })
        .collect()
}

/// The axis-aligned page box of a word's four corners (for display and the JSON round-trip).
fn page_box(origin: [f32; 2], across: [f32; 2], up: [f32; 2]) -> [f32; 4] {
    let corners = [
        origin,
        [origin[0] + across[0], origin[1] + across[1]],
        [origin[0] + up[0], origin[1] + up[1]],
        [origin[0] + across[0] + up[0], origin[1] + across[1] + up[1]],
    ];
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for c in corners {
        min_x = min_x.min(c[0]);
        min_y = min_y.min(c[1]);
        max_x = max_x.max(c[0]);
        max_y = max_y.max(c[1]);
    }
    [min_x, min_y, max_x, max_y]
}

/// The detection model's input size, (width, height) pixels, if its input is an NCHW image of a
/// fixed size.
fn detector_input(model: &rten::Model) -> Option<(u32, u32)> {
    let id = *model.input_ids().first()?;
    let shape = model.node_info(id)?.shape()?;
    match shape.as_slice() {
        [_, _, rten::Dimension::Fixed(h), rten::Dimension::Fixed(w)] => Some((u32::try_from(*w).ok()?, u32::try_from(*h).ok()?)),
        _ => None,
    }
}

/// The ocrs engine as a [`Recognizer`] (the default engine).
pub struct OcrsRecognizer {
    engine: Ocr,
    /// Loaded from bytes ([`OcrsRecognizer::from_ocr`]), not from model files: it stays
    /// available without them.
    in_memory: bool,
    /// The languages an add-on's manifest states; empty means [`LANGUAGES`].
    languages: Vec<(String, String)>,
}

impl OcrsRecognizer {
    /// Load the models from `models`.
    pub fn load(models: &Models) -> Result<OcrsRecognizer, OcrError> {
        Ok(OcrsRecognizer { engine: Ocr::load(models)?, in_memory: false, languages: Vec::new() })
    }

    /// A recogniser loaded some other way than from model files: the web build downloads the
    /// models and loads them with [`Ocr::from_bytes`].
    pub fn from_ocr(engine: Ocr) -> OcrsRecognizer {
        OcrsRecognizer { engine, in_memory: true, languages: Vec::new() }
    }

    /// An add-on's models, read with [`Ocr::from_installed_bytes`], reading the `languages` its
    /// manifest states (codes, each its own name); none stated means [`LANGUAGES`].
    pub fn from_addon(engine: Ocr, languages: &[String]) -> OcrsRecognizer {
        OcrsRecognizer { engine, in_memory: true, languages: languages.iter().map(|l| (l.clone(), l.clone())).collect() }
    }

    /// Load the models found by [`Models::find`].
    pub fn find() -> Result<OcrsRecognizer, OcrError> {
        Self::load(&Models::find().ok_or(OcrError::NoModels)?)
    }
}

impl Recognizer for OcrsRecognizer {
    fn id(&self) -> &'static str {
        "ocrs"
    }

    fn available(&self) -> bool {
        self.in_memory || Models::find().is_some()
    }

    fn languages(&self) -> Vec<(String, String)> {
        if !self.languages.is_empty() {
            return self.languages.clone();
        }
        LANGUAGES.iter().map(|(c, n)| ((*c).to_string(), (*n).to_string())).collect()
    }

    fn recognize(&self, image: &OcrImage, _options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        self.engine.recognize(image.rgba(), image.width(), image.height())
    }
}

#[cfg(test)]
mod tests {
    use rten_imageproc::{PointF, Vec2};

    use super::*;

    /// A found line is widened by fractions of its word height: every word above and below, the
    /// first and the last word along the line; the box returned is the line's before.
    #[test]
    fn a_line_is_padded_by_its_word_height() {
        let word = |l: f32, r: f32| RotatedRect::from_rect(RectF::from_tlbr(100.0, l, 140.0, r));
        let mut line = vec![word(10.0, 90.0), word(100.0, 200.0), word(210.0, 260.0)];
        let before = pad_line(&mut line).unwrap();
        assert_eq!([before.left(), before.top(), before.right(), before.bottom()], [10.0, 100.0, 260.0, 140.0]);
        let (across, along) = (2.0 * 0.12 * 40.0, 2.0 * 0.1 * 40.0);
        assert!(line.iter().all(|r| (r.height() - (40.0 + across)).abs() < 1e-3));
        assert!((line[0].width() - (80.0 + along)).abs() < 1e-3 && (line[2].width() - (50.0 + along)).abs() < 1e-3);
        assert!((line[1].width() - 100.0).abs() < 1e-3, "a word inside the line keeps its width");
        // A box on its side (up axis horizontal) keeps its height across the line and its width
        // along it.
        let mut side = vec![RotatedRect::new(PointF::from_yx(0.0, 0.0), Vec2::from_yx(0.0, 1.0), 40.0, 80.0)];
        pad_line(&mut side).unwrap();
        assert!((side[0].height() - (80.0 + 2.0 * 0.12 * 80.0)).abs() < 1e-3 && (side[0].width() - (40.0 + 2.0 * 0.1 * 80.0)).abs() < 1e-3);
        assert!(pad_line(&mut []).is_none());
    }

    #[test]
    fn recognised_words_are_clipped_to_the_line_found() {
        let line = Some(RectF::from_tlbr(100.0, 10.0, 140.0, 260.0));
        assert_eq!(clip([4.0, 94.0, 60.0, 146.0], line), [10.0, 100.0, 60.0, 140.0]);
        // A word wholly in the padding keeps its own box rather than none.
        assert_eq!(clip([262.0, 94.0, 270.0, 146.0], line), [262.0, 94.0, 270.0, 146.0]);
        assert_eq!(clip([1.0, 2.0, 3.0, 4.0], None), [1.0, 2.0, 3.0, 4.0]);
    }

    /// Raw dimensions are untrusted (they come from callers, ultimately from documents): zero
    /// sides, sides or pixel totals over the caps, and products that would overflow the naive
    /// `width * height * 4` are errors, never panics, before anything is touched.
    #[test]
    fn raw_dimensions_are_capped_and_checked_not_panicked_at() {
        assert!(matches!(checked_len(0, 10), Err(OcrError::EmptyImage)));
        assert!(matches!(checked_len(10, 0), Err(OcrError::EmptyImage)));
        assert!(matches!(checked_len(MAX_SIDE + 1, 1), Err(OcrError::ImageTooLarge)));
        // 65536² would wrap u32 in the old `width * height * 4`; the side cap refuses it first.
        assert!(matches!(checked_len(u32::MAX, u32::MAX), Err(OcrError::ImageTooLarge)));
        // Legal sides whose product is over the 64 MP area cap.
        assert!(matches!(checked_len(MAX_SIDE, 7000), Err(OcrError::ImageTooLarge)));
        assert_eq!(checked_len(2, 2).unwrap(), 16);
        // Exactly the area cap fits: 8000 × 8000 = 64 MP.
        assert_eq!(checked_len(8000, 8000).unwrap(), 8000usize * 8000 * 4);
    }

    /// The current ONNX pair wins when an installation also retains both legacy models.
    #[test]
    fn model_discovery_prefers_the_complete_onnx_pair() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["text-detection.onnx", "text-recognition.onnx"] {
            std::fs::write(dir.path().join(file), b"model").unwrap();
        }
        let expected = Some(Models { detection: dir.path().join("text-detection.onnx"), recognition: dir.path().join("text-recognition.onnx") });
        assert_eq!(Models::in_dir(dir.path()), expected, "a complete ONNX pair is sufficient");
        for file in ["text-detection.rten", "text-recognition.rten"] {
            std::fs::write(dir.path().join(file), b"model").unwrap();
        }
        assert_eq!(Models::in_dir(dir.path()), expected, "the complete ONNX pair takes precedence over legacy models");
    }

    /// An interrupted ONNX update still permits an intact legacy pair in the same directory.
    #[test]
    fn model_discovery_falls_back_to_legacy_when_the_onnx_pair_is_incomplete() {
        for current in ["text-detection.onnx", "text-recognition.onnx"] {
            let dir = tempfile::tempdir().unwrap();
            for file in [current, "text-detection.rten", "text-recognition.rten"] {
                std::fs::write(dir.path().join(file), b"model").unwrap();
            }
            assert_eq!(
                Models::in_dir(dir.path()),
                Some(Models { detection: dir.path().join("text-detection.rten"), recognition: dir.path().join("text-recognition.rten") }),
                "{current} alone must not hide a complete legacy pair"
            );
        }
    }

    /// Detection and recognition must come from one complete format pair, never a mixed update.
    #[test]
    fn model_discovery_refuses_mixed_format_pairs() {
        for pair in [["text-detection.onnx", "text-recognition.rten"], ["text-detection.rten", "text-recognition.onnx"]] {
            let dir = tempfile::tempdir().unwrap();
            for file in pair {
                std::fs::write(dir.path().join(file), b"model").unwrap();
            }
            assert_eq!(Models::in_dir(dir.path()), None, "{pair:?} is not a complete model pair");
        }
    }

    /// Existing source builds and PDFCRAFT_MODELS overrides retain their complete RTEN pair.
    #[test]
    fn model_discovery_keeps_legacy_only_installations() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Models::in_dir(dir.path()), None);
        std::fs::write(dir.path().join("text-detection.rten"), b"model").unwrap();
        assert_eq!(Models::in_dir(dir.path()), None, "one legacy model is incomplete");
        std::fs::write(dir.path().join("text-recognition.rten"), b"model").unwrap();
        assert_eq!(
            Models::in_dir(dir.path()),
            Some(Models { detection: dir.path().join("text-detection.rten"), recognition: dir.path().join("text-recognition.rten") })
        );
    }
}
