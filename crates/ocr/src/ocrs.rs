//! The pure-Rust engine: the ocrs crate with its pre-trained models, wrapped as a
//! [`Recognizer`] (`OcrsRecognizer`). Reading is offline and local; the models do not report a
//! confidence, so its words have `confidence: None`.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

/// The languages recognition offers. English uses the ocrs model. Chinese and the accented
/// Latin languages use a PP-OCR model on the same detector when that model is installed.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("zh", "Chinese (Simplified) and English"),
    ("la", "Latin (accented)"),
    ("fr", "French"),
    ("de", "German"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("da", "Danish"),
    ("no", "Norwegian"),
    ("sv", "Swedish"),
    ("is", "Icelandic"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("pl", "Polish"),
];

pub const CHINESE_MODEL: &str = "chinese-recognition.onnx";
pub const CHINESE_DICTIONARY: &str = "chinese-keys.txt";
pub const LATIN_MODEL: &str = "latin-recognition.onnx";
pub const LATIN_DICTIONARY: &str = "latin-keys.txt";

/// `(code, model file, dictionary file, output classes)`. The class count is CTC blank plus
/// one dictionary line plus the appended space, so a truncated dictionary fails at load.
const PP_OCR: &[(&str, &str, &str, usize)] = &[
    ("zh", CHINESE_MODEL, CHINESE_DICTIONARY, 6625),
    ("la", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("fr", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("de", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("es", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("pt", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("it", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("nl", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("da", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("no", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("sv", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("is", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("fi", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("cs", LATIN_MODEL, LATIN_DICTIONARY, 504),
    ("pl", LATIN_MODEL, LATIN_DICTIONARY, 504),
];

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
        Self::find_for("en")
    }

    /// English is the ocrs pair. Another offered language is that detector plus its own
    /// recognition model (the dictionary sits beside it).
    pub fn find_for(language: &str) -> Option<Models> {
        Self::find_for_in(&Self::search_dirs(), language)
    }

    /// [`Models::find_for`] over `dirs`: the one rule both reading and availability use.
    fn find_for_in(dirs: &[PathBuf], language: &str) -> Option<Models> {
        let Some((model, dictionary, _)) = pp_ocr_spec(language) else {
            return dirs.iter().find_map(|d| Self::in_dir(d));
        };
        dirs.iter().find_map(|dir| {
            let detection = [DETECTION_MODEL, "text-detection.rten"].into_iter().map(|name| dir.join(name)).find(|path| path.is_file())?;
            if !dir.join(model).is_file() || dictionary_file(dir, dictionary).is_none() {
                return None;
            }
            Some(Models { detection, recognition: dir.join(model) })
        })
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

    /// The detector alone, for a language another model reads (PP-OCR): English recognition
    /// is then not available from this engine.
    fn load_detector(detection: &Path) -> Result<Ocr, OcrError> {
        let model = rten::Model::load_file(detection).map_err(|e| OcrError::Load(detection.display().to_string(), e.to_string()))?;
        Self::with_engine(model, None)
    }

    /// Load the models from the contents of files the user installed (an OCR add-on's folder):
    /// no pinned digest, the trust [`Ocr::load`] gives the models folder. The caller reads the
    /// files and checks any digest their manifest lists; `name` names them in an error.
    pub fn from_installed_bytes(name: &str, detection: Vec<u8>, recognition: Vec<u8>) -> Result<Ocr, OcrError> {
        let load = |data: Vec<u8>| rten::Model::load(data).map_err(|e| OcrError::Load(name.into(), e.to_string()));
        Self::with_models(load(detection)?, load(recognition)?)
    }

    fn with_models(detection: rten::Model, recognition: rten::Model) -> Result<Ocr, OcrError> {
        Self::with_engine(detection, Some(recognition))
    }

    fn with_engine(detection: rten::Model, recognition: Option<rten::Model>) -> Result<Ocr, OcrError> {
        let detector_input = detector_input(&detection);
        let params = ocrs::OcrEngineParams {
            detection_model: Some(detection),
            recognition_model: recognition,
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
        self.recognize_reading(pixels, width, height, None, "")
    }

    /// The same as [`Self::recognize`]. When `ppocr` is set, detection still uses this engine
    /// and each line is read by that model instead of the English recogniser.
    fn recognize_reading(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        ppocr: Option<&crate::ppocr::PpOcr>,
        preferred: &str,
    ) -> Result<Vec<Line>, OcrError> {
        if pixels.is_empty() {
            return Err(OcrError::EmptyImage);
        }
        let want = checked_len(width, height)?;
        // ocrs wants 1 or 3 channels. PP-OCR wants three.
        let mut rgb: std::borrow::Cow<[u8]> = if pixels.len() == want {
            pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect::<Vec<u8>>().into()
        } else {
            pixels.into()
        };
        let count = (width as usize).saturating_mul(height as usize).max(1);
        if ppocr.is_some() && rgb.len() / count == 1 {
            rgb = rgb.iter().flat_map(|p| [*p, *p, *p]).collect::<Vec<_>>().into();
        }
        let err = |e: &dyn std::fmt::Display| OcrError::Recognize(e.to_string());
        let source = ocrs::ImageSource::from_bytes(&rgb, (width, height)).map_err(|e| err(&e))?;
        let input = self.engine.prepare_input(source).map_err(|e| err(&e))?;
        let found = self.detect_words(&rgb, width, height, &input)?;
        let mut lines = self.engine.find_text_lines(&input, &found);
        if let Some(ppocr) = ppocr {
            let mut result = Vec::new();
            for line in lines {
                // The line is cut out along its own direction, so a slanted line reaches the model
                // level; its word boxes are measured in that frame and come back as page boxes.
                let frame = crate::ppocr::Frame::from_up_axes(line.iter().map(|r| [r.up_axis().x, r.up_axis().y]));
                let words: Vec<[f32; 4]> = line.iter().map(|r| frame.bounds(r.corners().map(|c| [c.x, c.y]))).collect();
                let word_height = median_height(&words);
                let mut read = Vec::new();
                for piece in line_pieces(&words) {
                    let crop = pad_piece(piece, word_height);
                    let breaks = piece_breaks(&words, piece, word_height);
                    let piece_to_read = crate::ppocr::Piece { rect: crop, breaks: &breaks };
                    for (text, rect) in ppocr.words(&rgb, width, height, frame, piece_to_read, preferred)? {
                        read.push(Word::new(text, frame.page_bounds(fit_to_found(rect, &words, piece)), "ppocr"));
                    }
                }
                if !read.is_empty() {
                    result.push(Line { words: read });
                }
            }
            return Ok(result);
        }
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
    /// Loaded with the English recognition model; without it the engine only detects, for the
    /// languages a PP-OCR model reads.
    reads_english: bool,
    /// Where the PP-OCR models are looked for ([`Models::search_dirs`] when it was loaded).
    dirs: Vec<PathBuf>,
    /// PP-OCR models loaded on first use, keyed by model file name so French and German share one.
    extra: Mutex<Vec<(&'static str, Arc<crate::ppocr::PpOcr>)>>,
    /// The languages an add-on's manifest states; empty means [`LANGUAGES`].
    languages: Vec<(String, String)>,
    /// An add-on's models: they read every language it offers, and no PP-OCR model is looked up.
    addon: bool,
}

impl OcrsRecognizer {
    fn new(engine: Ocr, in_memory: bool, reads_english: bool, dirs: Vec<PathBuf>) -> OcrsRecognizer {
        OcrsRecognizer { engine, in_memory, reads_english, dirs, extra: Mutex::new(Vec::new()), languages: Vec::new(), addon: false }
    }

    /// Load the models from `models`.
    pub fn load(models: &Models) -> Result<OcrsRecognizer, OcrError> {
        Ok(Self::new(Ocr::load(models)?, false, true, Models::search_dirs()))
    }

    /// A recogniser loaded some other way than from model files: the web build downloads the
    /// models and loads them with [`Ocr::from_bytes`].
    pub fn from_ocr(engine: Ocr) -> OcrsRecognizer {
        Self::new(engine, true, true, Models::search_dirs())
    }

    /// An add-on's models, read with [`Ocr::from_installed_bytes`], reading the `languages` its
    /// manifest states (codes, each its own name); none stated means [`LANGUAGES`].
    pub fn from_addon(engine: Ocr, languages: &[String]) -> OcrsRecognizer {
        OcrsRecognizer {
            languages: languages.iter().map(|l| (l.clone(), l.clone())).collect(),
            addon: true,
            ..Self::new(engine, true, true, Vec::new())
        }
    }

    /// Load the models found by [`Models::find`].
    pub fn find() -> Result<OcrsRecognizer, OcrError> {
        Self::load(&Models::find().ok_or(OcrError::NoModels)?)
    }

    /// A recogniser that reads `language`, from the same files [`models_installed`] counts: the
    /// English pair when it is installed (its detector serves every language), otherwise, for a
    /// language a PP-OCR model reads, the detector beside that model.
    pub fn find_for(language: &str) -> Result<OcrsRecognizer, OcrError> {
        Self::find_for_in(Models::search_dirs(), language)
    }

    fn find_for_in(dirs: Vec<PathBuf>, language: &str) -> Result<OcrsRecognizer, OcrError> {
        if let Some(pair) = Models::find_for_in(&dirs, "en") {
            return Ok(Self::new(Ocr::load(&pair)?, false, true, dirs));
        }
        if pp_ocr_spec(language).is_none() {
            return Err(OcrError::NoModels);
        }
        let models = Models::find_for_in(&dirs, language).ok_or(OcrError::NoModels)?;
        Ok(Self::new(Ocr::load_detector(&models.detection)?, false, false, dirs))
    }

    /// Whether this recogniser can read `language` with the files it has now.
    pub fn reads(&self, language: &str) -> bool {
        if self.addon {
            return self.languages().iter().any(|(code, _)| code == language);
        }
        match pp_ocr_spec(language) {
            Some(_) => Models::find_for_in(&self.dirs, language).is_some(),
            None => self.reads_english && LANGUAGES.iter().any(|(code, _)| *code == language),
        }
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

    fn recognize(&self, image: &OcrImage, options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        if self.addon || pp_ocr_spec(&options.language).is_none() {
            if !self.reads_english {
                return Err(OcrError::NoModels);
            }
            return self.engine.recognize(image.rgba(), image.width(), image.height());
        }
        let reader = self.ppocr_for(&options.language)?;
        self.engine.recognize_reading(image.rgba(), image.width(), image.height(), Some(&reader), preferred_letters(&options.language))
    }
}

impl OcrsRecognizer {
    /// The PP-OCR model for `language`, found by the same rule as [`models_installed`] and
    /// loaded once. The load runs outside the lock, so another language's reading is not held up.
    fn ppocr_for(&self, language: &str) -> Result<Arc<crate::ppocr::PpOcr>, OcrError> {
        let (model, dictionary, classes) = pp_ocr_spec(language).ok_or(OcrError::NoModels)?;
        let cached = |slot: &[(&'static str, Arc<crate::ppocr::PpOcr>)]| slot.iter().find(|(name, _)| *name == model).map(|(_, m)| Arc::clone(m));
        if let Some(loaded) = cached(&self.extra.lock().unwrap_or_else(|e| e.into_inner())) {
            return Ok(loaded);
        }
        let models = Models::find_for_in(&self.dirs, language).ok_or(OcrError::NoModels)?;
        let dict = dictionary_beside(&models.recognition, dictionary).ok_or(OcrError::NoModels)?;
        let loaded = Arc::new(crate::ppocr::PpOcr::load(&models.recognition, &dict, classes)?);
        let mut slot = self.extra.lock().unwrap_or_else(|e| e.into_inner());
        // Another thread may have loaded the same model meanwhile; keep the first.
        if let Some(first) = cached(&slot) {
            return Ok(first);
        }
        slot.push((model, Arc::clone(&loaded)));
        Ok(loaded)
    }
}

fn pp_ocr_spec(language: &str) -> Option<(&'static str, &'static str, usize)> {
    PP_OCR.iter().find(|(code, ..)| *code == language).map(|(_, model, dictionary, classes)| (*model, *dictionary, *classes))
}

/// Letters a document language prefers when two readings are close. Empty means no preference.
pub fn preferred_letters(language: &str) -> &'static str {
    match language {
        "fr" => "àâæçéèêëîïôœùûüÿÀÂÆÇÉÈÊËÎÏÔŒÙÛÜŸ",
        "de" => "äöüßÄÖÜẞ",
        "es" => "áéíñóúü¿¡ÁÉÍÑÓÚÜ",
        "pt" => "áàâãçéêíóôõúÁÀÂÃÇÉÊÍÓÔÕÚ",
        "it" => "àèéìíîòóùÀÈÉÌÍÎÒÓÙ",
        "nl" => "áéíóúëïöüÁÉÍÓÚËÏÖÜ",
        "da" | "no" => "åæøÅÆØ",
        "sv" | "fi" => "åäöÅÄÖ",
        "is" => "áðéíóúýþæöÁÐÉÍÓÚÝÞÆÖ",
        "cs" => "áčďéěíňóřšťúůýžÁČĎÉĚÍŇÓŘŠŤÚŮÝŽ",
        "pl" => "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ",
        _ => "",
    }
}

/// Whether `language` can be read from the installed model files. English is the ocrs pair.
/// The other offered languages need the detector plus their recognition model and dictionary.
pub fn models_installed(language: &str) -> bool {
    LANGUAGES.iter().any(|(code, _)| *code == language) && Models::find_for(language).is_some()
}

/// Whether a PP-OCR model reads `language` (every offered language but English).
pub fn reads_with_ppocr(language: &str) -> bool {
    pp_ocr_spec(language).is_some()
}

/// `latin-keys.txt` is the attributed name. A checkout that still has `latin-dict.txt` (the
/// same one-character-per-line dictionary) is accepted so recognition can start.
pub(crate) fn dictionary_beside(model: &Path, name: &str) -> Option<PathBuf> {
    dictionary_file(model.parent()?, name)
}

fn dictionary_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let primary = dir.join(name);
    if primary.is_file() {
        return Some(primary);
    }
    if name == LATIN_DICTIONARY {
        let alt = dir.join("latin-dict.txt");
        if alt.is_file() {
            return Some(alt);
        }
    }
    None
}

const PIECE_ASPECT: f32 = 40.0;

/// How far a PP-OCR crop reaches past the piece of a line the detector found, as fractions of
/// the line's median word height: above and below, and before and after. The found boxes clip
/// the first and last letters and the dots of a capital umlaut, as [`LINE_PAD_ACROSS`] describes
/// for English; PaddleOCR, too, cuts its line images from widened detector boxes. Chosen on the
/// generated German letter scans (200 and 300 dpi, rotated, blurred, noised, JPEG) and the
/// named-language tests (`latin_ocr_keeps_*`): more padding reads some German scans a little
/// better but flips letters in the single-line Polish, Czech or Icelandic tests; of the values
/// tried, these kept every one of those tests and read the German scans best.
const PIECE_PAD_ACROSS: f32 = 0.03;
const PIECE_PAD_ALONG: f32 = 0.1;

/// A word's box from the recogniser's columns (`rect`) fitted to the boxes the detector found on
/// its line (`found`), all in the line's frame: its height is theirs where it overlaps them, so it
/// is as tall as its own ink, not as the whole piece; along the line it stays within them. A word
/// over no found box keeps `rect` within `piece`.
fn fit_to_found(rect: [f32; 4], found: &[[f32; 4]], piece: [f32; 4]) -> [f32; 4] {
    let [l, _, r, _] = rect;
    let over = found
        .iter()
        .filter(|f| f[2].min(r) - f[0].max(l) > 0.0)
        .copied()
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let Some(ink) = over else {
        return clip(rect, Some(RectF::from_tlbr(piece[1], piece[0], piece[3], piece[2])));
    };
    let (x0, x1) = (l.max(ink[0]), r.min(ink[2]));
    if x0 < x1 { [x0, ink[1], x1, ink[3]] } else { [l, ink[1], r, ink[3]] }
}

/// The median height of a line's word boxes ([left, top, right, bottom]).
fn median_height(words: &[[f32; 4]]) -> f32 {
    let mut heights: Vec<f32> = words.iter().map(|w| w[3] - w[1]).filter(|h| h.is_finite() && *h > 0.0).collect();
    heights.sort_by(f32::total_cmp);
    heights.get(heights.len() / 2).copied().unwrap_or(0.0)
}

/// The crop a piece of a line is read from: the piece widened by [`PIECE_PAD_ACROSS`] and
/// [`PIECE_PAD_ALONG`] of `height`, the line's word height.
fn pad_piece(piece: [f32; 4], height: f32) -> [f32; 4] {
    let (across, along) = (PIECE_PAD_ACROSS * height, PIECE_PAD_ALONG * height);
    let [l, t, r, b] = piece;
    [l - along, t - across, r + along, b + across]
}

/// How wide a gap between two words the detector found on a line must be, in the line's word
/// heights, to end a word whatever the Latin model reads across it. A space between words is a
/// fraction of a height; a checkbox between form labels or a tab stop leaves several, and the
/// model reads no space across those (`CréationModificationDémolition` on the French test sheet
/// of #9318, with about 4 heights between a label and the next box).
const BREAK_GAP: f32 = 1.0;

/// The places along a line, in its frame, where a word in `piece` ends whatever the model reads:
/// the middle of each gap between the detector's words in the piece that is at least
/// [`BREAK_GAP`] times `height` wide.
fn piece_breaks(words: &[[f32; 4]], piece: [f32; 4], height: f32) -> Vec<f32> {
    let mut inside: Vec<[f32; 4]> =
        words.iter().copied().filter(|w| w.iter().all(|v| v.is_finite()) && w[0] >= piece[0] && w[2] <= piece[2]).collect();
    inside.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut breaks = Vec::new();
    let mut reach: Option<f32> = None;
    for w in inside {
        if let Some(end) = reach
            && w[0] - end >= BREAK_GAP * height
        {
            breaks.push((end + w[0]) / 2.0);
        }
        reach = Some(reach.map_or(w[2], |end| end.max(w[2])));
    }
    breaks
}

/// Gather word boxes into pieces no wider than [`PIECE_ASPECT`] heights. A single word that is
/// already wider stays one piece, so one long line cannot fail the page.
fn line_pieces(words: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let union = |a: [f32; 4], b: [f32; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    let aspect = |r: [f32; 4]| (r[2] - r[0]) / (r[3] - r[1]).max(1.0);
    let mut pieces = Vec::new();
    let mut current: Option<[f32; 4]> = None;
    for w in words.iter().copied().filter(|w| w.iter().all(|v| v.is_finite())) {
        current = Some(match current {
            Some(c) if aspect(union(c, w)) > PIECE_ASPECT => {
                pieces.push(c);
                w
            }
            Some(c) => union(c, w),
            None => w,
        });
    }
    pieces.extend(current);
    pieces
}

#[cfg(test)]
mod tests {
    use rten_imageproc::{PointF, Vec2};

    use super::*;

    /// A gap of a word height or more between two of the detector's words in a piece is a place
    /// where a word ends; an ordinary space between words, a word that overlaps the one before and
    /// a word outside the piece are none.
    #[test]
    fn only_a_gap_of_a_word_height_or_more_inside_the_piece_ends_a_word() {
        let h = 10.0;
        // Box, label, wide gap, box, label; the second label overlaps its box; a word past the piece.
        let words = [[0.0, 0.0, 9.0, h], [12.0, 0.0, 50.0, h], [90.0, 0.0, 99.0, h], [98.0, 0.0, 150.0, h], [300.0, 0.0, 340.0, h]];
        let piece = [0.0, 0.0, 150.0, h];
        let breaks = piece_breaks(&words, piece, h);
        assert_eq!(breaks.len(), 1, "{breaks:?}");
        assert!(breaks[0] > 50.0 && breaks[0] < 90.0, "the break lies in the wide gap: {breaks:?}");
        let spaced = [[0.0, 0.0, 40.0, h], [43.0, 0.0, 80.0, h], [83.0, 0.0, 120.0, h]];
        assert!(piece_breaks(&spaced, [0.0, 0.0, 120.0, h], h).is_empty(), "ordinary spaces end no word");
    }

    /// A language counts as installed exactly when a recogniser for it loads from the same
    /// folders: the English pair, or the detector beside a PP-OCR model and its dictionary, even
    /// without English's recognition model. Skipped without the installed models to copy.
    #[test]
    fn a_language_is_available_exactly_when_it_can_be_read() {
        // The installed files, wherever and under whichever names they were found: the detector and
        // Latin model with its dictionary, and English's recognition model when there is one.
        let latin = Models::find_for("de");
        let dictionary = latin.as_ref().and_then(|m| dictionary_beside(&m.recognition, LATIN_DICTIONARY));
        let english = Models::find().map(|m| m.recognition);
        let Some((latin, dictionary)) = latin.zip(dictionary) else {
            eprintln!("skipped: Latin OCR models not installed");
            return;
        };
        let (detector, latin_model) = (Some(latin.detection), Some(latin.recognition));
        let layouts: [&[&Option<PathBuf>]; 5] = [
            &[&detector],
            &[&detector, &latin_model],
            &[&latin_model, &Some(dictionary.clone())],
            &[&detector, &latin_model, &Some(dictionary.clone())],
            &[&detector, &english],
        ];
        for files in layouts {
            let Some(files) = files.iter().map(|f| (*f).clone()).collect::<Option<Vec<PathBuf>>>() else {
                eprintln!("skipped a layout: English's recognition model is not installed");
                continue;
            };
            let dir = tempfile::tempdir().unwrap();
            for from in &files {
                let to = dir.path().join(from.file_name().unwrap());
                std::fs::hard_link(from, &to).or_else(|_| std::fs::copy(from, &to).map(|_| ())).unwrap();
            }
            let dirs = vec![dir.path().to_path_buf()];
            for language in ["en", "de"] {
                let available = Models::find_for_in(&dirs, language).is_some();
                let reader = OcrsRecognizer::find_for_in(dirs.clone(), language);
                let reads = reader.as_ref().is_ok_and(|r| r.reads(language));
                assert_eq!(available, reads, "{files:?}, {language}: available {available}, reads {reads}");
                if reads {
                    let blank = OcrImage::new(64, 32, vec![255; 64 * 32 * 4]).unwrap();
                    let options = RecognizeOptions { language: language.into() };
                    let read = reader.unwrap().recognize(&blank, &options);
                    assert!(read.is_ok(), "{files:?}, {language}: {read:?}");
                }
            }
        }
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
