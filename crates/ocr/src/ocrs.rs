//! The pure-Rust engine: the ocrs crate with its pre-trained models, wrapped as a
//! [`Recognizer`] (`OcrsRecognizer`). Reading is offline and local; the models do not report a
//! confidence, so its words have `confidence: None`.

use std::path::{Path, PathBuf};

use rten_imageproc::{BoundingRect, RectF, RotatedRect};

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

/// Drop the words a line read in a gap between its own word boxes (`lines`: each line's words and
/// the boxes it was found from) that words other lines read over their own boxes cover at least
/// half of. ocrs extends a
/// line to the nearest word on its right however far away, so a line can reach over another
/// line's words: a dimension's value and the end of a line of text beside it, with the start of
/// that text in between. The recogniser reads a line from the strip of page under it, so the words
/// in between were read twice, once in each line (#8748). Words a line read over its own boxes, or
/// in a gap that other lines' words leave mostly bare, are kept.
fn drop_rereads(lines: &mut [(Vec<Word>, Vec<RectF>)]) {
    let own = |boxes: &[RectF], w: &Word| {
        let x = (w.rect[0] + w.rect[2]) / 2.0;
        boxes.iter().any(|b| b.left() <= x && x <= b.right())
    };
    // The words read over their own line's boxes, with their line, by left edge.
    let mut owned: Vec<([f32; 4], usize)> =
        lines.iter().enumerate().flat_map(|(i, (words, boxes))| words.iter().filter(|w| own(boxes, w)).map(move |w| (w.rect, i))).collect();
    owned.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
    for (i, (words, boxes)) in lines.iter_mut().enumerate() {
        words.retain(|w| {
            if own(boxes, w) {
                return true;
            }
            // Where two other lines' words cover the same part of this one, it counts once.
            let parts: Vec<[f32; 4]> =
                owned.iter().take_while(|(r, _)| r[0] < w.rect[2]).filter(|(_, j)| *j != i).filter_map(|(r, _)| clip_to(r, &w.rect)).collect();
            union_area(&parts) < 0.5 * (w.rect[2] - w.rect[0]) * (w.rect[3] - w.rect[1])
        });
    }
}

/// The area boxes `a` and `b` ([left, top, right, bottom]) share.
fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    clip_to(a, b).map_or(0.0, |c| (c[2] - c[0]) * (c[3] - c[1]))
}

/// The part of box `a` inside box `b` ([left, top, right, bottom]), if any.
fn clip_to(a: &[f32; 4], b: &[f32; 4]) -> Option<[f32; 4]> {
    let c = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (c[0] < c[2] && c[1] < c[3]).then_some(c)
}

/// The area the union of `boxes` ([left, top, right, bottom]) covers: slab by slab between the
/// boxes' left and right edges, the merged extent of the boxes spanning each slab.
fn union_area(boxes: &[[f32; 4]]) -> f32 {
    let mut xs: Vec<f32> = boxes.iter().flat_map(|b| [b[0], b[2]]).collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup();
    let mut area = 0.0;
    for slab in xs.windows(2) {
        let (x0, x1) = (slab[0], slab[1]);
        let mut spans: Vec<(f32, f32)> = boxes.iter().filter(|b| b[0] <= x0 && x1 <= b[2]).map(|b| (b[1], b[3])).collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut covered = 0.0;
        let mut open: Option<(f32, f32)> = None;
        for (t, b) in spans {
            open = match open {
                Some((ot, ob)) if t <= ob => Some((ot, ob.max(b))),
                Some((ot, ob)) => {
                    covered += ob - ot;
                    Some((t, b))
                }
                None => Some((t, b)),
            };
        }
        if let Some((ot, ob)) = open {
            covered += ob - ot;
        }
        area += covered * (x1 - x0);
    }
    area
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
        let boxes: Vec<Vec<RectF>> = lines.iter().map(|l| l.iter().map(BoundingRect::bounding_rect).collect()).collect();
        let before: Vec<Option<RectF>> = lines.iter_mut().map(|l| pad_line(l)).collect();
        let read = self.engine.recognize_text(&input, &lines).map_err(|e| err(&e))?;
        use ocrs::TextItem;
        let mut read: Vec<(Vec<Word>, Vec<RectF>)> = read
            .into_iter()
            .zip(before)
            .zip(boxes)
            .filter_map(|((line, before), boxes)| line.map(|l| (l, before, boxes)))
            .map(|(line, before, boxes)| {
                let words = line
                    .words()
                    .map(|w| {
                        let r = w.bounding_rect();
                        Word::new(w.to_string(), clip([r.left() as f32, r.top() as f32, r.right() as f32, r.bottom() as f32], before), "ocrs")
                    })
                    .filter(|w| !w.text.trim().is_empty())
                    .collect();
                (words, boxes)
            })
            .collect();
        drop_rereads(&mut read);
        Ok(read.into_iter().map(|(words, _)| Line { words }).filter(|l| !l.words.is_empty()).collect())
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
        for (t, tile) in tiles.iter().enumerate() {
            let pixels = crate::tiles::crop(rgb, width, channels, tile.crop)
                .ok_or_else(|| OcrError::Recognize("a detection tile lies outside the page".into()))?;
            let source = ocrs::ImageSource::from_bytes(&pixels, (tile.width(), tile.height())).map_err(|e| err(&e))?;
            let input = self.engine.prepare_input(source).map_err(|e| err(&e))?;
            let (dx, dy) = (tile.crop[0] as f32, tile.crop[1] as f32);
            for word in self.engine.detect_words(&input).map_err(|e| err(&e))? {
                let centre = word.center();
                let (x, y) = (centre.x + dx, centre.y + dy);
                if tile.owns(x, y) {
                    words.push((RotatedRect::new(rten_imageproc::PointF::from_yx(y, x), word.up_axis(), word.width(), word.height()), t));
                }
            }
        }
        Ok(drop_cut_fragments(words))
    }
}

/// `words` (each with the tile it was found in) without the pieces of words cut by a tile's edge.
/// A word across a cut is whole in the tile that reaches past the cut and cut off in the other,
/// and the piece's centre can lie in the other tile's core: both were kept, and the word was read
/// twice, whole and as its end (`Abstandsregelungen` and `tandsregelungen`, #8748). A word half of
/// whose box a larger word from another tile covers is that larger word's piece. The words are
/// judged largest first, against the words already kept, so a piece goes only for a word that
/// stays.
fn drop_cut_fragments(words: Vec<(RotatedRect, usize)>) -> Vec<RotatedRect> {
    let boxes: Vec<[f32; 4]> = words
        .iter()
        .map(|(r, _)| {
            let b = r.bounding_rect();
            [b.left(), b.top(), b.right(), b.bottom()]
        })
        .collect();
    let area = |b: &[f32; 4]| (b[2] - b[0]) * (b[3] - b[1]);
    let mut order: Vec<usize> = (0..words.len()).collect();
    order.sort_by(|&a, &b| area(&boxes[b]).total_cmp(&area(&boxes[a])));
    let mut keep = vec![false; words.len()];
    let mut kept: Vec<usize> = Vec::new();
    for i in order {
        let piece = kept.iter().any(|&j| words[j].1 != words[i].1 && overlap(&boxes[j], &boxes[i]) >= 0.5 * area(&boxes[i]));
        if !piece {
            keep[i] = true;
            kept.push(i);
        }
    }
    words.into_iter().zip(keep).filter(|(_, k)| *k).map(|((r, _), _)| r).collect()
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

    /// A word across a tile's cut, whole in one tile and cut off in the other, is kept once,
    /// whole (#8748). Words of one tile, and words of two tiles that only touch, all stay.
    #[test]
    fn a_word_cut_by_a_tiles_edge_is_kept_whole_once() {
        let word = |l: f32, r: f32| RotatedRect::from_rect(RectF::from_tlbr(1000.0, l, 1040.0, r));
        let lefts = |words: Vec<RotatedRect>| -> Vec<i32> {
            let mut l: Vec<i32> = words.iter().map(|r| r.bounding_rect().left() as i32).collect();
            l.sort_unstable();
            l
        };
        // `Abstandsregelungen` whole from the left tile, `tandsregelungen` from the right one.
        assert_eq!(
            lefts(drop_cut_fragments(vec![(word(1060.0, 1460.0), 0), (word(1130.0, 1450.0), 1), (word(1500.0, 1600.0), 1)])),
            vec![1060, 1500]
        );
        // The same two boxes from one tile are two words, as the detector found them.
        assert_eq!(lefts(drop_cut_fragments(vec![(word(1060.0, 1460.0), 0), (word(1130.0, 1450.0), 0)])), vec![1060, 1130]);
        // Words of two tiles that only touch at their ends stay.
        assert_eq!(lefts(drop_cut_fragments(vec![(word(1060.0, 1460.0), 0), (word(1440.0, 1700.0), 1)])), vec![1060, 1440]);
        assert!(drop_cut_fragments(Vec::new()).is_empty());
        // A piece goes only for a word that stays (review on #8754): B covers half of A, C half of
        // B, but C only a fifth of A. B goes for C; A stays, as nothing kept covers half of it.
        let rect = |l: f32, t: f32, r: f32, b: f32| RotatedRect::from_rect(RectF::from_tlbr(t, l, b, r));
        let chain =
            drop_cut_fragments(vec![(rect(0.0, 0.0, 100.0, 100.0), 0), (rect(30.0, 20.0, 230.0, 140.0), 1), (rect(80.0, 0.0, 480.0, 100.0), 0)]);
        assert_eq!(lefts(chain), vec![0, 80]);
    }

    /// A line ocrs extended over another line's words read them again; that second reading goes
    /// (#8748): a dimension's value and the end of a text line beside it, the text's start between
    /// them read by its own line too. A word a line read in its gap where no other line read
    /// anything stays, and so does everything read over a line's own boxes.
    #[test]
    fn a_word_read_again_by_a_line_reaching_over_it_is_dropped() {
        let word = |t: &str, l: f32, r: f32| Word::new(t, [l, 1876.0, r, 1928.0], "ocrs");
        let found = |l: f32, r: f32| RectF::from_tlbr(1876.0, l, 1928.0, r);
        let reaching = (
            vec![
                word("-2.710", 1040.0, 1280.0),
                word("MATERA", 1880.0, 2184.0),
                word("1018", 2207.0, 2331.0),
                word("QTY:", 2521.0, 2649.0),
                word("4", 2673.0, 2700.0),
            ],
            vec![found(1040.0, 1280.0), found(2519.0, 2700.0)],
        );
        let between = (vec![word("MATERIAL:", 1880.0, 2186.0), word("1018", 2207.0, 2329.0)], vec![found(1880.0, 2186.0), found(2207.0, 2329.0)]);
        let texts = |lines: &[(Vec<Word>, Vec<RectF>)]| -> Vec<Vec<String>> {
            lines.iter().map(|(w, _)| w.iter().map(|w| w.text.clone()).collect()).collect()
        };
        let mut lines = vec![reaching.clone(), between];
        drop_rereads(&mut lines);
        assert_eq!(texts(&lines), vec![vec!["-2.710", "QTY:", "4"], vec!["MATERIAL:", "1018"]]);
        // A wide word read across a gap stays when another line's word covers only a corner of it.
        let mut wide = vec![
            (
                vec![word("-2.710", 1040.0, 1280.0), word("WIDE", 1300.0, 2400.0), word("QTY:", 2521.0, 2649.0)],
                vec![found(1040.0, 1280.0), found(2519.0, 2700.0)],
            ),
            (vec![word("A", 1880.0, 1940.0)], vec![found(1880.0, 1940.0)]),
        ];
        drop_rereads(&mut wide);
        assert_eq!(texts(&wide), vec![vec!["-2.710", "WIDE", "QTY:"], vec!["A"]]);
        // Alone, the reaching line keeps what it read in its gap.
        let mut alone = vec![reaching];
        drop_rereads(&mut alone);
        assert_eq!(texts(&alone), vec![vec!["-2.710", "MATERA", "1018", "QTY:", "4"]]);
        drop_rereads(&mut []);
        // Two other lines covering the same 30 % of a gap word cover 30 %, not 60 %: the word stays
        // (review on #8754).
        let mut twice = vec![
            (
                vec![word("-2.710", 1040.0, 1280.0), word("WIDE", 1300.0, 2300.0), word("QTY:", 2521.0, 2649.0)],
                vec![found(1040.0, 1280.0), found(2519.0, 2700.0)],
            ),
            (vec![word("A", 1300.0, 1600.0)], vec![found(1300.0, 1600.0)]),
            (vec![word("B", 1300.0, 1600.0)], vec![found(1300.0, 1600.0)]),
        ];
        drop_rereads(&mut twice);
        assert_eq!(texts(&twice), vec![vec!["-2.710", "WIDE", "QTY:"], vec!["A"], vec!["B"]]);
    }

    /// The union of boxes counts each covered point once.
    #[test]
    fn a_union_of_boxes_counts_an_overlap_once() {
        assert_eq!(union_area(&[]), 0.0);
        assert_eq!(union_area(&[[0.0, 0.0, 10.0, 10.0]]), 100.0);
        assert_eq!(union_area(&[[0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 10.0, 10.0]]), 100.0);
        assert_eq!(union_area(&[[0.0, 0.0, 10.0, 10.0], [5.0, 5.0, 15.0, 15.0]]), 175.0);
        assert_eq!(union_area(&[[0.0, 0.0, 10.0, 10.0], [20.0, 0.0, 30.0, 10.0]]), 200.0);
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
