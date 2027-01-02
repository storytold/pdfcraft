//! The pure-Rust engine: the ocrs crate with its pre-trained models, wrapped as a
//! [`Recognizer`] (`OcrsRecognizer`). Reading is offline and local; the models do not report a
//! confidence, so its words have `confidence: None`.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use rten_imageproc::{BoundingRect, PointF, RectF, RotatedRect};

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

/// Both boxes must substantially overlap along each axis for a fragment to be the same ink.
fn overlaps_fragment(a: &[f32; 4], b: &[f32; 4]) -> bool {
    (0..2).all(|axis| {
        let size = (a[axis + 2] - a[axis]).min(b[axis + 2] - b[axis]);
        let overlap = a[axis + 2].min(b[axis + 2]) - a[axis].max(b[axis]);
        size > 0.0 && overlap >= size * 0.6
    })
}

/// The detector can find the same ink in two different lines. A matching fragment needs both
/// substantial geometric overlap and a prefix/suffix of the fuller reading. Different text,
/// repeats on a single line and neighboring lines have no such evidence of duplication.
fn duplicate_of(word: &Word, len: usize, fuller: &Word, fuller_len: usize) -> bool {
    if !word.rect.iter().chain(&fuller.rect).all(|v| v.is_finite()) {
        return false;
    }
    if len == fuller_len {
        crate::merge::iou(&word.rect, &fuller.rect) >= 0.5 && word.text == fuller.text
    } else {
        len >= 3
            && len >= fuller_len.div_ceil(2)
            && overlaps_fragment(&word.rect, &fuller.rect)
            && (fuller.text.starts_with(&word.text) || fuller.text.ends_with(&word.text))
    }
}

/// Prefer the complete reading, then the line with more context. Only already retained words
/// can displace another one. Keep the surviving lines and their words in the detector's order.
fn remove_duplicate_detections(mut lines: Vec<Line>) -> Vec<Line> {
    let count = lines.iter().fold(0usize, |n, line| n.saturating_add(line.words.len()));
    // Match the existing comparison budget for merging OCR readings. Keep the original reading
    // if automatic deduplication would require too much work.
    if count.saturating_mul(count) > crate::merge::ROVER_MAX_COMPARISONS {
        return lines;
    }
    let mut candidates: Vec<_> = lines
        .iter()
        .enumerate()
        .flat_map(|(li, line)| line.words.iter().enumerate().map(move |(wi, word)| (li, wi, word.text.chars().count())))
        .collect();
    candidates.sort_by_key(|&(li, wi, len)| (std::cmp::Reverse(len), std::cmp::Reverse(lines[li].words.len()), li, wi));
    let mut accepted: Vec<(usize, usize, usize)> = Vec::new();
    let mut keep: Vec<Vec<bool>> = lines.iter().map(|line| vec![true; line.words.len()]).collect();
    for (li, wi, len) in candidates {
        let word = &lines[li].words[wi];
        if accepted
            .iter()
            .any(|&(other_li, other_wi, other_len)| other_li != li && duplicate_of(word, len, &lines[other_li].words[other_wi], other_len))
        {
            keep[li][wi] = false;
        } else {
            accepted.push((li, wi, len));
        }
    }
    for (line, keep) in lines.iter_mut().zip(keep) {
        let mut keep = keep.into_iter();
        line.words.retain(|_| keep.next().unwrap_or(true));
    }
    lines.retain(|line| !line.words.is_empty());
    lines
}

/// The largest model file [`Ocr::load`] reads; the bundled models are far smaller.
const MAX_MODEL_BYTES: u64 = 512 << 20;

/// A loaded recogniser. Loading takes a moment; keep one and reuse it.
pub struct Ocr {
    engine: ocrs::OcrEngine,
    /// The detection model's fixed input size, (width, height) pixels, when it declares one: a
    /// page much larger than that is detected in tiles.
    pub(crate) detector_input: Option<(u32, u32)>,
}

impl Ocr {
    pub fn load(models: &Models) -> Result<Ocr, OcrError> {
        // Read within a ceiling and load from memory: a model file may name external data files,
        // and `load_file` would map them (and allocate for their declared sizes) before any check.
        let load = |p: &Path| {
            let fail = |m: String| OcrError::Load(p.display().to_string(), m);
            let mut bytes = Vec::new();
            std::fs::File::open(p)
                .and_then(|f| {
                    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                    // One spare byte lets `read_to_end` reach EOF without growing the buffer.
                    bytes.reserve_exact(len.min(MAX_MODEL_BYTES + 1) as usize + 1);
                    std::io::Read::take(f, MAX_MODEL_BYTES + 1).read_to_end(&mut bytes)
                })
                .map_err(|e| fail(e.to_string()))?;
            if bytes.len() as u64 > MAX_MODEL_BYTES {
                return Err(fail("the model file is too large".into()));
            }
            rten::Model::load(bytes).map_err(|e| fail(e.to_string()))
        };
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
        let (input, found, blank) = self.without_squares(&rgb, width, height, input, found)?;
        let mut lines = self.engine.find_text_lines(&input, &found);
        strip_blank(&mut lines, &blank);
        let before: Vec<Option<RectF>> = lines.iter_mut().map(|l| pad_line(l)).collect();
        let read = self.engine.recognize_text(&input, &lines).map_err(|e| err(&e))?;
        use ocrs::TextItem;
        let lines = read
            .into_iter()
            .zip(before)
            .filter_map(|(line, before)| line.map(|l| (l, before)))
            .map(|(line, before)| Line {
                words: line
                    .words()
                    .map(|w| {
                        let r = w.bounding_rect();
                        Word::new(w.to_string(), clip([r.left() as f32, r.top() as f32, r.right() as f32, r.bottom() as f32], before), "ocrs")
                    })
                    .filter(|w| !w.text.trim().is_empty())
                    .collect(),
            })
            .filter(|l| !l.words.is_empty())
            .collect();
        Ok(remove_duplicate_detections(lines))
    }

    /// The page without its checkbox squares, prepared again, with the word boxes found — each
    /// box that held a square shrunk to the ink left in it — and the boxes that held a square
    /// and nothing else (`blank`); or the page and the boxes as they are, and no blank boxes,
    /// when it has no squares (or no words): a square is read as a letter otherwise, and glued
    /// to the label beside it (`crate::squares`). The squares are measured against the median
    /// height of the words found, and the words are read again from this input in the boxes
    /// already found: finding them again would cost a second detection for boxes that differ
    /// little. A blank box stays among the boxes while the lines are grouped and leaves them
    /// before the words are read ([`strip_blank`]): the recogniser reads a blank box as a
    /// stray `?`, and a box that is gone no longer parts the words either side of it.
    fn without_squares(
        &self,
        rgb: &[u8],
        width: u32,
        height: u32,
        page: ocrs::OcrInput,
        found: Vec<RotatedRect>,
    ) -> Result<(ocrs::OcrInput, Vec<RotatedRect>, Vec<RotatedRect>), OcrError> {
        let mut heights: Vec<f32> = found.iter().map(RotatedRect::height).filter(|h| h.is_finite() && *h > 0.0).collect();
        heights.sort_by(f32::total_cmp);
        let Some(&word_height) = heights.get(heights.len() / 2) else { return Ok((page, found, Vec::new())) };
        let area = (width as usize).checked_mul(height as usize).filter(|&a| a > 0);
        let channels = area.and_then(|a| rgb.len().is_multiple_of(a).then(|| rgb.len() / a)).unwrap_or(0);
        let Some(erased) = crate::squares::erase_squares(rgb, width, height, channels, word_height) else { return Ok((page, found, Vec::new())) };
        let pixel = |v: f32| v.max(0.0).round() as usize;
        // A box that held a square shrinks to the ink left in it; a box that held nothing
        // else is blank.
        let mut blank = Vec::new();
        let found = found
            .into_iter()
            .map(|word| {
                let r = word.bounding_rect();
                let rect = [pixel(r.left()), pixel(r.top()), pixel(r.right()), pixel(r.bottom())];
                if !erased.touches(rect) {
                    return word;
                }
                match crate::squares::ink_pixels(&erased.pixels, width, channels, erased.threshold, rect).and_then(|ink| shrink_to_ink(&word, ink)) {
                    Some(shrunk) => shrunk,
                    None => {
                        blank.push(word);
                        word
                    }
                }
            })
            .collect();
        let err = |e: &dyn std::fmt::Display| OcrError::Recognize(e.to_string());
        let source = ocrs::ImageSource::from_bytes(&erased.pixels, (width, height)).map_err(|e| err(&e))?;
        Ok((self.engine.prepare_input(source).map_err(|e| err(&e))?, found, blank))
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

/// Takes the blank boxes (the ones that held a checkbox square and nothing else) out of the
/// lines grouped with them, and drops a line left empty. The boxes are grouped into lines with
/// the blank ones among them, as the page reads, because the boxes set the gaps: ocrs chains a
/// word to the next on its right whatever the gap between them unless a column break lies
/// between, and a column break is an empty rectangle at least three times the median word gap
/// wide. With a checkbox a millimetre before every label the median gap is that millimetre, and
/// the column gaps of a form count as breaks; without the blank boxes the only gaps left are
/// the column gaps themselves, no break is wide enough, and the labels of a row chain into one
/// line across the page, so the recogniser reads the paper between them: on a three-column
/// form at 150 dpi, 20 lines of 15,900 px in place of 60 lines of 6,400 px, two and a half
/// times the recogniser's work, and a stray mark where a line crosses a gap.
fn strip_blank(lines: &mut Vec<Vec<RotatedRect>>, blank: &[RotatedRect]) {
    if blank.is_empty() {
        return;
    }
    let same = |a: &RotatedRect, b: &RotatedRect| {
        let (ca, cb) = (a.center(), b.center());
        (ca.x - cb.x).abs() < 0.5 && (ca.y - cb.y).abs() < 0.5 && (a.width() - b.width()).abs() < 0.5 && (a.height() - b.height()).abs() < 0.5
    };
    for line in lines.iter_mut() {
        line.retain(|word| !blank.iter().any(|b| same(b, word)));
    }
    lines.retain(|line| !line.is_empty());
}

/// `word` shrunk to the ink pixels (`x`, `y`) of `ink` that lie in it, measured along the
/// word's own axes so a turned word keeps its length, with [`squares::RAGGED`](crate::squares::RAGGED)
/// pixels around that ink and no larger than `word`; `None` when none of the ink lies in it.
fn shrink_to_ink(word: &RotatedRect, ink: impl Iterator<Item = (usize, usize)>) -> Option<RotatedRect> {
    let (centre, up) = (word.center(), word.up_axis());
    let across = up.perpendicular();
    let (mut along, mut over) = ((f32::MAX, f32::MIN), (f32::MAX, f32::MIN));
    for (x, y) in ink {
        let p = PointF::from_yx(y as f32 + 0.5, x as f32 + 0.5);
        if !word.contains(p) {
            continue;
        }
        let d = centre.vec_to(p);
        let (a, o) = (d.dot(up), d.dot(across));
        along = (along.0.min(a), along.1.max(a));
        over = (over.0.min(o), over.1.max(o));
    }
    if along.0 > along.1 {
        return None;
    }
    let pad = crate::squares::RAGGED as f32 + 0.5;
    let (half_h, half_w) = (word.height() / 2.0, word.width() / 2.0);
    let along = ((along.0 - pad).max(-half_h), (along.1 + pad).min(half_h));
    let over = ((over.0 - pad).max(-half_w), (over.1 + pad).min(half_w));
    let mid = centre.to_vec() + up * ((along.0 + along.1) / 2.0) + across * ((over.0 + over.1) / 2.0);
    Some(RotatedRect::new(PointF::from_yx(mid.y, mid.x), up, over.1 - over.0, along.1 - along.0))
}

#[cfg(test)]
mod tests {
    use rten_imageproc::Vec2;

    use super::*;

    /// A blank box (a checkbox square erased with nothing left) leaves the line it was grouped
    /// in before the words are read, the other words of the line stay, and a line of blank boxes
    /// alone goes. (That the blank boxes keep the lines apart while they are grouped is ocrs's
    /// doing, through the median word gap; see `strip_blank`.)
    #[test]
    fn a_blank_box_leaves_the_line_it_was_grouped_in() {
        let up = Vec2::from_xy(0.0, -1.0);
        let word = |x: f32, y: f32| RotatedRect::new(PointF::from_yx(y, x), up, 60.0, 16.0);
        let square = |x: f32, y: f32| RotatedRect::new(PointF::from_yx(y, x), up, 18.0, 18.0);
        let (label, box_before, label2, lone) = (word(100.0, 50.0), square(200.0, 51.0), word(260.0, 50.0), square(400.0, 120.0));
        // The lines ocrs grouped with the blank boxes among the words.
        let mut lines = vec![vec![label], vec![box_before, label2], vec![lone]];
        strip_blank(&mut lines, &[box_before, lone]);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0].len(), 1);
        assert_eq!(lines[1].len(), 1);
        assert!((lines[1][0].center().x - 260.0).abs() < 0.01);
        // Nothing blank: the lines stand.
        let mut same = vec![vec![label, label2]];
        strip_blank(&mut same, &[]);
        assert_eq!(same[0].len(), 2);
    }

    /// A word box shrinks to the ink left in it along its own axes: a word turned 90°, 40 px long
    /// and 6 px high, keeps its length; the same ink upright gives the same box turned.
    #[test]
    fn a_shrunk_word_box_is_fitted_on_the_words_own_axes() {
        // A page-axis strip 6 wide and 40 tall at x 47..53, y 30..70.
        let strip = || (47..53).flat_map(|x| (30..70).map(move |y| (x, y)));
        let centre = PointF::from_yx(50.0, 50.0);
        // Read upward: up is +x on the page; the word's height lies along x and its width along y.
        let turned = RotatedRect::new(centre, Vec2::from_xy(1.0, 0.0), 60.0, 20.0);
        let fit = shrink_to_ink(&turned, strip()).unwrap();
        assert_eq!(fit.up_axis(), Vec2::from_xy(1.0, 0.0));
        assert!((fit.width() - 44.0).abs() < 0.01 && (fit.height() - 10.0).abs() < 0.01, "{} × {}", fit.width(), fit.height());
        assert!((fit.center().x - 50.0).abs() < 0.01 && (fit.center().y - 50.0).abs() < 0.01);
        // Upright over the same strip: page-axis extents, as `ink_bounds` would give.
        let upright = RotatedRect::new(centre, Vec2::from_xy(0.0, -1.0), 20.0, 60.0);
        let fit = shrink_to_ink(&upright, strip()).unwrap();
        assert!((fit.width() - 10.0).abs() < 0.01 && (fit.height() - 44.0).abs() < 0.01, "{} × {}", fit.width(), fit.height());
        // Ink off to one side moves the centre; ink outside the word does not count.
        let fit = shrink_to_ink(&upright, (47..53).flat_map(|x| (30..40).map(move |y| (x, y))).chain([(5usize, 5usize)])).unwrap();
        assert!((fit.center().y - 35.0).abs() < 0.01 && (fit.height() - 14.0).abs() < 0.01, "{} at y {}", fit.height(), fit.center().y);
        // A box shrinks no further than its own edge, and holds nothing when the ink is elsewhere.
        let fit = shrink_to_ink(&upright, (40..60).flat_map(|x| (20..80).map(move |y| (x, y)))).unwrap();
        assert!((fit.width() - 20.0).abs() < 0.01 && (fit.height() - 60.0).abs() < 0.01);
        assert!(shrink_to_ink(&upright, [(5usize, 5usize)].into_iter()).is_none());
    }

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

    #[test]
    fn overlapping_duplicate_lines_keep_a_complete_reading_in_its_original_line() {
        let word = |text, x0, y0, x1, y1| Word::new(text, [x0, y0, x1, y1], "ocrs");
        let lines = vec![
            // A detector may report a fragment first, in its own line.
            Line { words: vec![word("rderband.", 209.4, 25.0, 275.3, 35.0)] },
            Line {
                words: vec![
                    word("mit", 164.3, 25.0, 181.9, 35.0),
                    word("Förderband.", 189.4, 25.0, 245.8, 35.0),
                    word("Mit", 284.9, 25.0, 300.0, 35.0),
                ],
            },
            // Keep distinct ink nearby, even when it has the same spelling or overlaps in x.
            Line { words: vec![word("Förderband.", 189.4, 40.0, 245.8, 50.0)] },
            Line { words: vec![word("Mit", 302.0, 25.0, 318.0, 35.0)] },
            // A second reading of the exact same word, with a slightly different box.
            Line { words: vec![word("Mit", 285.5, 25.5, 300.5, 35.0)] },
            // A different reading is insufficient evidence to delete either word.
            Line { words: vec![word("anderes", 189.4, 25.0, 245.8, 35.0)] },
        ];
        let kept = remove_duplicate_detections(lines);
        let readings: Vec<Vec<&str>> = kept.iter().map(|line| line.words.iter().map(|w| w.text.as_str()).collect()).collect();
        assert_eq!(readings, vec![vec!["mit", "Förderband.", "Mit"], vec!["Förderband."], vec!["Mit"], vec!["anderes"]]);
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

    /// A checkbox before a word reads as the word alone: the square (and the cross in it) is
    /// erased, measured against the words found, before the words are read again. With the
    /// square in the image the models read, it is read as a word of its own (`[`, `O`, `X`,
    /// `[X`) or glued to the word beside it. The blocky letters' `D` reads `O` with or
    /// without the square, so only the first word's text is claimed. Needs the models.
    #[test]
    fn a_checkbox_beside_a_word_is_not_read_as_a_letter() {
        let Some(models) = Models::find() else {
            eprintln!("skipped: OCR models not installed");
            return;
        };
        let ocr = Ocr::load(&models).unwrap();
        let (w, h, dot) = (400u32, 160u32, 4u32);
        let (x0, y0) = (90u32, 66u32);
        let mut px = crate::tests::test_image::hello_on(w, h, dot, &[(x0, y0)]);
        let mut fill = |x: u32, y: u32, fw: u32, fh: u32| {
            for yy in y..y + fh {
                for xx in x..x + fw {
                    px[((yy * w + xx) * 4) as usize..((yy * w + xx) * 4 + 3) as usize].fill(0);
                }
            }
        };
        // A ticked checkbox the letters' height (28 px), 3 px stroke, 10 px before the H: a
        // millimetre and a quarter at 200 dpi.
        let (bx, by, side, t) = (x0 - 10 - 28, y0, 28u32, 3u32);
        fill(bx, by, side, t);
        fill(bx, by + side - t, side, t);
        fill(bx, by, t, side);
        fill(bx + side - t, by, t, side);
        for k in 0..side - 2 * t {
            fill(bx + t + k, by + t + k, 2, 2);
            fill(bx + side - t - 2 - k, by + t + k, 2, 2);
        }
        let words: Vec<String> = ocr.recognize(&px, w, h).unwrap().iter().flat_map(|l| l.words.iter().map(|w| w.text.clone())).collect();
        assert_eq!(words.len(), 2, "{words:?}");
        assert_eq!(words.first().map(String::as_str), Some("HELLO"), "{words:?}");
    }

    /// A drawing's datum feature symbol — a letter in a square frame the size of a checkbox —
    /// keeps its letter when the frame is erased, and the letter is read on its own.
    #[test]
    fn a_letter_boxed_like_a_checkbox_is_read_as_the_letter() {
        let Some(models) = Models::find() else {
            eprintln!("skipped: OCR models not installed");
            return;
        };
        let ocr = Ocr::load(&models).unwrap();
        let (w, h, dot) = (400u32, 160u32, 4u32);
        let mut px = crate::tests::test_image::hello_on(w, h, dot, &[(90, 66)]);
        let mut fill = |x: u32, y: u32, fw: u32, fh: u32| {
            for yy in y..y + fh {
                for xx in x..x + fw {
                    px[((yy * w + xx) * 4) as usize..((yy * w + xx) * 4 + 3) as usize].fill(0);
                }
            }
        };
        // A blocky H (20 × 28, the letters' size) centred in a 44 px square with a 3 px stroke,
        // standing alone above the words, as a datum symbol stands on a drawing.
        let (bx, by, side, t) = (90u32, 8u32, 44u32, 3u32);
        fill(bx, by, side, t);
        fill(bx, by + side - t, side, t);
        fill(bx, by, t, side);
        fill(bx + side - t, by, t, side);
        let (hx, hy) = (bx + 12, by + 8);
        fill(hx, hy, dot, 7 * dot);
        fill(hx + 4 * dot, hy, dot, 7 * dot);
        fill(hx, hy + 3 * dot, 5 * dot, dot);
        let words: Vec<String> = ocr.recognize(&px, w, h).unwrap().iter().flat_map(|l| l.words.iter().map(|w| w.text.clone())).collect();
        // The blocky WORLD is read as WORLO with or without the square, so it is not asserted.
        assert_eq!(words.len(), 3, "{words:?}");
        assert_eq!(words.first().map(String::as_str), Some("H"), "{words:?}");
        assert_eq!(words.get(1).map(String::as_str), Some("HELLO"), "{words:?}");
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
