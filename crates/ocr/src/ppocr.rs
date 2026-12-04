//! PP-OCR recognition (Chinese, accented Latin) on the local RTen runtime: CTC decoding of a
//! mobile recognition model over line crops. The detector and reading-order analysis are
//! shared with the English recogniser (ocrs).

use std::io::Read;
use std::path::Path;

use rten_tensor::{NdTensor, Tensor, prelude::*};

use crate::OcrError;

const HEIGHT: usize = 48;
const MAX_WIDTH: usize = 4096;

pub(crate) struct PpOcr {
    model: rten::Model,
    alphabet: Vec<char>,
}

impl PpOcr {
    /// Load `model` with its `dictionary`. `classes` is the model's output class count
    /// (CTC blank + one per dictionary line + the appended space); a mismatch means the
    /// wrong dictionary is installed, so fail before the model is ever used.
    pub fn load(model: &Path, dictionary: &Path, classes: usize) -> Result<Self, OcrError> {
        let load = |p: &Path, e: &dyn std::fmt::Display| OcrError::Load(p.display().to_string(), e.to_string());
        let mut bytes = Vec::new();
        std::fs::File::open(dictionary)
            .map_err(|e| load(dictionary, &e))?
            .take(128 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| load(dictionary, &e))?;
        if bytes.len() > 128 * 1024 {
            return Err(load(dictionary, &"character dictionary exceeds 128 KiB"));
        }
        let text = std::str::from_utf8(&bytes).map_err(|e| load(dictionary, &e))?;
        let mut alphabet = vec!['\0']; // CTC blank, not a printable character.
        for line in text.lines() {
            let mut chars = line.chars();
            let c = chars.next().filter(|c| !c.is_control()).ok_or_else(|| load(dictionary, &"invalid character entry"))?;
            if chars.next().is_some() {
                return Err(load(dictionary, &"dictionary entries must contain one character"));
            }
            alphabet.push(c);
        }
        alphabet.push(' '); // PP-OCR's use_space_char option.
        if alphabet.len() != classes {
            return Err(load(dictionary, &format!("the model has {classes} output classes but the dictionary gives {}", alphabet.len())));
        }
        let model = rten::Model::load_file(model).map_err(|e| load(model, &e))?;
        Ok(Self { model, alphabet })
    }

    /// The text in `rect` (page pixels, [left, top, right, bottom]), its words joined by spaces.
    #[cfg(test)]
    pub fn recognize(&self, rgb: &[u8], width: u32, height: u32, rect: [f32; 4], preferred: &str) -> Result<String, OcrError> {
        Ok(self.words(rgb, width, height, rect, preferred)?.into_iter().map(|(text, _)| text).collect::<Vec<_>>().join(" "))
    }

    /// The words in `rect` (page pixels, [left, top, right, bottom]), each with its box: from the
    /// output column of its first letter to the one after its last, across the height of `rect`.
    /// Words split where the model reads a space, so a piece of a line comes back as the words a
    /// second engine finds too.
    pub fn words(&self, rgb: &[u8], width: u32, height: u32, rect: [f32; 4], preferred: &str) -> Result<Vec<(String, [f32; 4])>, OcrError> {
        let Some(read) = self.scores(rgb, width, height, rect)? else { return Ok(Vec::new()) };
        let letters = decode_steps(&read.values, &self.alphabet, preferred)?;
        let columns = read.values.len() / self.alphabet.len();
        Ok(word_boxes(split_words(&letters), &read, columns, rect))
    }

    /// The model's scores for the crop `rect`, with where the crop lies on the page; `None` for an
    /// empty crop.
    fn scores(&self, rgb: &[u8], width: u32, height: u32, rect: [f32; 4]) -> Result<Option<Scores>, OcrError> {
        let [left, top, right, bottom] = rect;
        if !rect.iter().all(|x| x.is_finite()) {
            return Err(OcrError::Recognize("non-finite text box".into()));
        }
        let left = (left.floor() - 2.0).max(0.0) as usize;
        let top = (top.floor() - 2.0).max(0.0) as usize;
        let right = (right.ceil() + 2.0).clamp(0.0, width as f32) as usize;
        let bottom = (bottom.ceil() + 2.0).clamp(0.0, height as f32) as usize;
        let (cw, ch) = (right.saturating_sub(left), bottom.saturating_sub(top));
        if cw == 0 || ch == 0 {
            return Ok(None);
        }
        let resized = input_width(cw, ch);
        let tensor_width = resized.max(320);
        let plane = HEIGHT * tensor_width;
        let mut data = vec![0.0; 3 * plane];
        for y in 0..HEIGHT {
            let sy = top as f64 + ((y as f64 + 0.5) * ch as f64 / HEIGHT as f64 - 0.5).max(0.0);
            for x in 0..resized {
                let sx = left as f64 + ((x as f64 + 0.5) * cw as f64 / resized as f64 - 0.5).max(0.0);
                let (x0, y0) = (sx.floor() as usize, sy.floor() as usize);
                let (fx, fy) = ((sx - x0 as f64) as f32, (sy - y0 as f64) as f32);
                // PaddleOCR's models read OpenCV images, blue first: the planes are B, G, R, as
                // RapidOCR feeds them (its LoadImage turns RGB input into BGR).
                for (out, channel) in [2usize, 1, 0].into_iter().enumerate() {
                    let sample = |xx: usize, yy: usize| {
                        let offset = (yy.min(bottom - 1) * width as usize + xx.min(right - 1)) * 3 + channel;
                        rgb.get(offset).copied().unwrap_or(255) as f32
                    };
                    let a = sample(x0, y0) * (1.0 - fx) + sample(x0 + 1, y0) * fx;
                    let b = sample(x0, y0 + 1) * (1.0 - fx) + sample(x0 + 1, y0 + 1) * fx;
                    data[out * plane + y * tensor_width + x] = (a * (1.0 - fy) + b * fy) / 127.5 - 1.0;
                }
            }
        }
        let input = NdTensor::from_data([1, 3, HEIGHT, tensor_width], data);
        let output: Tensor<f32> = self
            .model
            .run_one(input.into(), None)
            .map_err(|e| OcrError::Recognize(e.to_string()))?
            .try_into()
            .map_err(|e| OcrError::Recognize(format!("unexpected recognition output: {e}")))?;
        let shape = output.shape();
        if shape.len() != 3 || shape.first() != Some(&1) || shape.get(2) != Some(&self.alphabet.len()) {
            return Err(OcrError::Recognize("PP-OCR output has an unexpected shape".into()));
        }
        Ok(Some(Scores { values: output.iter().copied().collect(), crop_left: left, crop_width: cw, resized, tensor_width }))
    }
}

/// The model's output for one crop (a score per class for every column) and where the crop was.
struct Scores {
    values: Vec<f32>,
    crop_left: usize,
    crop_width: usize,
    resized: usize,
    tensor_width: usize,
}

/// Letters into words at the spaces: each word's text, the column of its first letter and the
/// column after its last.
fn split_words(letters: &[(char, usize)]) -> Vec<(String, usize, usize)> {
    let mut words = Vec::new();
    let mut current: Option<(String, usize, usize)> = None;
    for &(c, column) in letters {
        if c.is_whitespace() {
            words.extend(current.take());
            continue;
        }
        match &mut current {
            Some((text, _, end)) => {
                text.push(c);
                *end = column + 1;
            }
            None => current = Some((c.to_string(), column, column + 1)),
        }
    }
    words.extend(current);
    words
}

/// Each word's box on the page: its columns mapped back through the crop, within `rect`. The
/// model fires a letter a column early or late, so the first word starts at `rect`'s left and
/// the last ends at its right, where the detector measured the ink.
fn word_boxes(words: Vec<(String, usize, usize)>, read: &Scores, columns: usize, rect: [f32; 4]) -> Vec<(String, [f32; 4])> {
    let [left, top, right, bottom] = rect;
    // One output column covers this many crop pixels: the tensor is `tensor_width` wide, its first
    // `resized` columns the crop scaled to the model's height.
    let column = read.tensor_width as f32 / columns.max(1) as f32 * read.crop_width as f32 / read.resized.max(1) as f32;
    let at = |c: usize| (read.crop_left as f32 + c as f32 * column).clamp(left, right);
    let last = words.len().saturating_sub(1);
    words
        .into_iter()
        .enumerate()
        .map(|(i, (text, first, end))| {
            let x0 = if i == 0 { left } else { at(first) };
            let x1 = if i == last { right } else { at(end).max(x0) };
            (text, [x0, top, x1, bottom])
        })
        .collect()
}

/// The width a `cw` x `ch` crop is scaled to at the recogniser's height: its own aspect ratio,
/// squeezed to [`MAX_WIDTH`] when it is longer. Lines are split at word gaps before they get
/// here; a single word that is still too long is read squeezed rather than refused, so one
/// line cannot fail the page.
fn input_width(cw: usize, ch: usize) -> usize {
    let scaled = (cw as f64 * HEIGHT as f64 / ch.max(1) as f64).ceil();
    if scaled.is_finite() { (scaled.min(MAX_WIDTH as f64) as usize).max(1) } else { MAX_WIDTH }
}

/// How close a preferred letter has to be, on the model's softmax probability, before it
/// replaces the winner. A lead larger than this stays, including a letter from another language.
const PREFERENCE_MARGIN: f32 = 0.1;

/// The letters a CTC reading spells, each with the output column it was read in: a column's
/// class is a letter when it is not the blank and differs from the column before.
fn decode_steps(values: &[f32], alphabet: &[char], preferred: &str) -> Result<Vec<(char, usize)>, OcrError> {
    if alphabet.is_empty() || !values.len().is_multiple_of(alphabet.len()) {
        return Err(OcrError::Recognize("invalid CTC output".into()));
    }
    let mut letters = Vec::new();
    let mut previous = 0;
    for (column, row) in values.chunks_exact(alphabet.len()).enumerate() {
        if !row.iter().all(|v| v.is_finite()) {
            return Err(OcrError::Recognize("non-finite recognition scores".into()));
        }
        let best = row.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i);
        let best = preferred_near(row, alphabet, preferred, best);
        if best != 0
            && best != previous
            && let Some(c) = alphabet.get(best)
        {
            letters.push((*c, column));
        }
        previous = best;
    }
    Ok(letters)
}

/// The text a CTC reading spells, trimmed.
#[cfg(test)]
fn decode(values: &[f32], alphabet: &[char], preferred: &str) -> Result<String, OcrError> {
    Ok(decode_steps(values, alphabet, preferred)?.into_iter().map(|(c, _)| c).collect::<String>().trim().to_string())
}

/// If a letter this language writes scores within [`PREFERENCE_MARGIN`] of the winner, use the
/// strongest such letter. A winner that is already preferred, or that leads by more than the
/// margin, is unchanged, so a name from another language is kept.
fn preferred_near(row: &[f32], alphabet: &[char], preferred: &str, best: usize) -> usize {
    if preferred.is_empty() {
        return best;
    }
    let liked = |i: usize| alphabet.get(i).is_some_and(|c| c.is_ascii_alphabetic() || preferred.contains(*c));
    // A space, digit or mark that won stays. The preference only separates close letters
    // (Danish å against à), it does not turn a gap into a letter.
    if liked(best) || !alphabet.get(best).is_some_and(|c| c.is_alphabetic()) {
        return best;
    }
    let Some(best_v) = row.get(best).copied() else { return best };
    let mut chosen = None;
    let mut chosen_v = f32::NEG_INFINITY;
    for (i, v) in row.iter().copied().enumerate() {
        if liked(i) && best_v - v <= PREFERENCE_MARGIN && v > chosen_v {
            chosen = Some(i);
            chosen_v = v;
        }
    }
    chosen.unwrap_or(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crop longer than the recogniser takes is squeezed to its widest input, not refused.
    #[test]
    fn an_overlong_crop_is_squeezed_not_refused() {
        // A crop keeps its aspect ratio at the model's height while it fits...
        let fits = input_width(480, 48);
        assert!(fits > input_width(240, 48) && fits < MAX_WIDTH, "{fits}");
        // ...and a longer one is squeezed into the widest input rather than refused.
        for (cw, ch) in [(4097, 48), (30_000, 30), (usize::MAX, 1)] {
            let w = input_width(cw, ch);
            assert!((1..=MAX_WIDTH).contains(&w), "{cw}x{ch} -> {w}");
            assert!(w >= input_width(4096, 48), "a longer crop is never narrower: {cw}x{ch} -> {w}");
        }
        // Degenerate crops still give a usable width.
        for (cw, ch) in [(10, 0), (1, 1000), (0, 48)] {
            assert!((1..=MAX_WIDTH).contains(&input_width(cw, ch)), "{cw}x{ch}");
        }
    }

    /// Letters split into words at the spaces the model reads; each word's box lies within the
    /// piece, after the word before it, and the first and last reach the piece's ends.
    #[test]
    fn a_piece_comes_back_as_words_in_order_within_its_box() {
        let alphabet = ['\0', 'a', 'b', ' '];
        // Columns: a a _ b _ ' ' _ b a _ _ ' ' a
        let classes = [1, 1, 0, 2, 0, 3, 0, 2, 1, 0, 0, 3, 1];
        let mut scores = Vec::new();
        for class in classes {
            let mut row = [0.0; 4];
            row[class] = 1.0;
            scores.extend(row);
        }
        let letters = decode_steps(&scores, &alphabet, "").unwrap();
        let words = split_words(&letters);
        assert_eq!(words.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["ab", "ba", "a"]);
        let read = Scores { values: scores, crop_left: 100, crop_width: 260, resized: 260, tensor_width: 260 };
        let rect = [100.0, 10.0, 360.0, 30.0];
        let boxes = word_boxes(words, &read, classes.len(), rect);
        assert_eq!(boxes.first().map(|b| b.1[0]), Some(rect[0]), "the first word starts where the piece does");
        assert_eq!(boxes.last().map(|b| b.1[2]), Some(rect[2]), "the last word ends where the piece does");
        for pair in boxes.windows(2) {
            let (a, b) = (pair[0].1, pair[1].1);
            assert!(a[2] <= b[0], "{:?} overlaps {:?}", pair[0], pair[1]);
        }
        for (text, b) in &boxes {
            assert!(b[0] < b[2] && b[0] >= rect[0] && b[2] <= rect[2], "{text}: {b:?}");
            assert_eq!((b[1], b[3]), (rect[1], rect[3]), "{text} spans the piece's height");
        }
    }

    /// The model accepts a crop that used to be refused, including one exactly at the old limit.
    /// Skipped when the Latin model has not been fetched.
    #[test]
    fn an_overlong_crop_is_read_instead_of_refused() {
        let Some(models) = crate::Models::find_for("la") else {
            eprintln!("skipped: Latin OCR models not installed");
            return;
        };
        let Some(dict) = crate::ocrs::dictionary_beside(&models.recognition, crate::ocrs::LATIN_DICTIONARY) else {
            eprintln!("skipped: Latin dictionary not installed");
            return;
        };
        let ocr = PpOcr::load(&models.recognition, &dict, 504).unwrap();
        let (w, h) = (6000u32, 40u32);
        let rgb = vec![255u8; (w * h * 3) as usize];
        let wide = ocr.recognize(&rgb, w, h, [0.0, 0.0, w as f32, h as f32], "");
        assert!(wide.is_ok(), "an over-wide crop must not fail the page: {wide:?}");
        let at_limit = ocr.recognize(&rgb, w, h, [0.0, 0.0, 4096.0, 40.0], "");
        assert!(at_limit.is_ok(), "{at_limit:?}");
        let err = ocr.recognize(&rgb, w, h, [f32::NAN, 0.0, 10.0, 10.0], "");
        assert!(err.as_ref().is_err_and(|e| e.to_string().contains("non-finite")), "{err:?}");
    }

    #[test]
    fn ctc_keeps_chinese_and_repetitions_separated_by_blank() {
        let alphabet = ['\0', '中', '文', 'A'];
        let mut scores = Vec::new();
        for i in [1, 1, 0, 1, 2, 0, 3] {
            let mut row = [0.0; 4];
            row[i] = 1.0;
            scores.extend(row);
        }
        assert_eq!(decode(&scores, &alphabet, "").unwrap(), "中中文A");
        assert!(decode(&[f32::NAN; 4], &alphabet, "").is_err());
    }

    /// A close preferred letter replaces the winner. A letter that leads by more than the margin stays.
    /// Scores are the model's softmax probabilities.
    #[test]
    fn a_close_preferred_letter_wins_and_a_clear_other_letter_stays() {
        let alphabet = ['\0', 'à', 'å'];
        let close = [0.0, 0.50, 0.45];
        assert_eq!(decode(&close, &alphabet, "å").unwrap(), "å");
        let clear = [0.0, 0.50, 0.30];
        assert_eq!(decode(&clear, &alphabet, "å").unwrap(), "à");
        assert_eq!(decode(&close, &alphabet, "").unwrap(), "à");
        // A winning space is a gap, not a letter the language can replace.
        let gap = [0.0, 0.80, 0.10, 0.05];
        assert_eq!(preferred_near(&gap, &['\0', ' ', 'à', 'å'], "å", 1), 1);
        // A foreign letter that leads clearly stays. The old margin of 1.0 replaced ä (0.99) with é (0.001).
        let foreign = [0.0, 0.99, 0.001];
        assert_eq!(decode(&foreign, &['\0', 'ä', 'é'], "é").unwrap(), "ä");
    }

    /// The Latin model's class scores are softmax probabilities, so the preference margin is on
    /// that scale. Skipped when the model has not been fetched.
    #[test]
    fn the_latin_recogniser_emits_a_probability_per_class() {
        let Some(models) = crate::Models::find_for("la") else {
            eprintln!("skipped: Latin OCR models not installed");
            return;
        };
        let Some(dict) = crate::ocrs::dictionary_beside(&models.recognition, crate::ocrs::LATIN_DICTIONARY) else {
            eprintln!("skipped: Latin dictionary not installed");
            return;
        };
        let ocr = PpOcr::load(&models.recognition, &dict, 504).unwrap();
        let (w, h) = (120u32, 40u32);
        let mut rgb = vec![255u8; (w * h * 3) as usize];
        for x in 8..100 {
            for y in 12..28 {
                if x % 7 < 3 {
                    let i = ((y * w + x) * 3) as usize;
                    rgb[i] = 0;
                    rgb[i + 1] = 0;
                    rgb[i + 2] = 0;
                }
            }
        }
        let values = ocr.scores(&rgb, w, h, [0.0, 0.0, w as f32, h as f32]).unwrap().unwrap().values;
        assert!(values.len() >= ocr.alphabet.len() && values.len().is_multiple_of(ocr.alphabet.len()), "{}", values.len());
        let row = &values[..ocr.alphabet.len()];
        let sum: f32 = row.iter().sum();
        let max = row.iter().copied().fold(f32::MIN, f32::max);
        assert!((sum - 1.0).abs() < 0.02, "a class row sums to {sum}, max {max}");
        assert!((0.0..=1.0).contains(&max), "{max}");
    }

    #[test]
    fn dictionary_must_match_the_models_class_count() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-ppocr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dict = dir.join("keys.txt");
        std::fs::write(&dict, "a\nb\n").unwrap(); // blank + a + b + space = 4 classes.
        // The dictionary is validated before the model is opened, so a missing model is fine here.
        let Err(err) = PpOcr::load(&dir.join("missing.onnx"), &dict, 5) else { panic!("a 5-class model must reject a 4-class dictionary") };
        assert!(matches!(&err, OcrError::Load(p, m) if p.ends_with("keys.txt") && m.contains("5 output classes")), "{err:?}");
        let Err(err) = PpOcr::load(&dir.join("missing.onnx"), &dict, 4) else { panic!("a missing model must fail to load") };
        assert!(matches!(&err, OcrError::Load(p, _) if p.ends_with("missing.onnx")), "{err:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
