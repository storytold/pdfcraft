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

/// A piece of a line to read: the crop, and the spaces between the boxes the detector found on
/// it. The crop is in the line's frame ([start, top, end, bottom] along and across it); a space
/// is `[start, end]` along it.
pub(crate) struct Piece {
    pub rect: [f32; 4],
    pub gaps: Vec<[f32; 2]>,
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
        let piece = Piece { rect, gaps: Vec::new() };
        Ok(self.words(rgb, width, height, Frame::PAGE, &piece, preferred)?.into_iter().map(|(text, _)| text).collect::<Vec<_>>().join(" "))
    }

    /// The words in `piece`, each with its box in the line's frame: from the output column of its
    /// first letter to the one after its last, across the height of the piece. Words split where
    /// the model reads a space, so a piece of a line comes back as the words a second engine finds
    /// too, and where the detector found a space the model ran together, so they come back apart.
    pub fn words(
        &self,
        rgb: &[u8],
        width: u32,
        height: u32,
        frame: Frame,
        piece: &Piece,
        preferred: &str,
    ) -> Result<Vec<(String, [f32; 4])>, OcrError> {
        let Some(read) = self.scores(rgb, width, height, frame, piece.rect)? else { return Ok(Vec::new()) };
        let letters = decode_steps(&read.values, &self.alphabet, preferred)?;
        let columns = read.values.len() / self.alphabet.len();
        let words = split_at_gaps(split_words(&letters), &read, columns, &piece.gaps);
        Ok(word_boxes(words, &read, columns, piece.rect))
    }

    /// The model's scores for the crop `rect` (in `frame`'s coordinates), with where the crop lies
    /// along the line; `None` for an empty crop. The crop is cut along the line, so a slanted line
    /// reaches the model level, as PaddleOCR rotates its line crops before reading them.
    fn scores(&self, rgb: &[u8], width: u32, height: u32, frame: Frame, rect: [f32; 4]) -> Result<Option<Scores>, OcrError> {
        if !rect.iter().all(|x| x.is_finite()) {
            return Err(OcrError::Recognize("non-finite text box".into()));
        }
        let [start, top, end, bottom] = rect;
        let (start, top) = ((start - 2.0).floor(), (top - 2.0).floor());
        let (cw, ch) = ((end + 2.0).ceil() - start, (bottom + 2.0).ceil() - top);
        if !(cw >= 1.0 && ch >= 1.0) {
            return Ok(None);
        }
        let resized = input_width(cw as usize, ch as usize);
        let tensor_width = resized.max(320);
        let plane = HEIGHT * tensor_width;
        let mut data = vec![0.0; 3 * plane];
        let mut pixel = [0.0f32; 3];
        for y in 0..HEIGHT {
            let t = top + (y as f32 + 0.5) * ch / HEIGHT as f32;
            for x in 0..resized {
                let s = start + (x as f32 + 0.5) * cw / resized as f32;
                let [px, py] = frame.to_page(s, t);
                sample(rgb, width, height, px, py, &mut pixel);
                // PaddleOCR's models read OpenCV images, blue first: the planes are B, G, R, as
                // RapidOCR feeds them (its LoadImage turns RGB input into BGR).
                for (out, channel) in [2usize, 1, 0].into_iter().enumerate() {
                    data[out * plane + y * tensor_width + x] = pixel[channel] / 127.5 - 1.0;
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
        Ok(Some(Scores { values: output.iter().copied().collect(), crop_start: start, crop_length: cw, resized, tensor_width }))
    }
}

/// How far a line may slant (radians, 1 degree) and still be read level: the detector's boxes on
/// a straight page lean by a fraction of a degree, and cutting those lines along that lean only
/// resamples them.
const LEVEL: f32 = 0.017_453_3;

/// A line's own axes on the page: `along` runs with its text, `across` down through its letters.
/// Coordinates in a frame are (s, t) = (distance along, distance across) from the page origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    along: [f32; 2],
    across: [f32; 2],
}

impl Frame {
    /// The page's own axes: a level line.
    pub const PAGE: Frame = Frame { along: [1.0, 0.0], across: [0.0, 1.0] };

    /// The frame of a line whose words point up along `ups` ([x, y] on the page, y down): their
    /// median slant, so one odd box (a short word, a symbol) does not tilt the line. A line within
    /// [`LEVEL`] of level, or with no usable direction, is read level, exactly as the page lies.
    pub fn from_up_axes(ups: impl IntoIterator<Item = [f32; 2]>) -> Frame {
        let mut slants: Vec<f32> = ups
            .into_iter()
            .filter_map(|[x, y]| {
                let length = x.hypot(y);
                if !(length.is_finite() && length > 0.0) {
                    return None;
                }
                let (mut x, mut y) = (x / length, y / length);
                // A found box may name any of its sides as up. Text reads left to right on lines
                // no steeper than 45 degrees, as the line finding assumes: the side nearest the
                // page vertical is up, pointing up the page.
                if x.abs() > y.abs() {
                    (x, y) = (y, -x);
                }
                if y > 0.0 {
                    (x, y) = (-x, -y);
                }
                // Clockwise slant of the line, radians.
                Some(x.atan2(-y))
            })
            .collect();
        slants.sort_by(f32::total_cmp);
        let Some(&slant) = slants.get(slants.len() / 2) else { return Frame::PAGE };
        if slant.abs() < LEVEL {
            return Frame::PAGE;
        }
        let (sin, cos) = slant.sin_cos();
        Frame { along: [cos, sin], across: [-sin, cos] }
    }

    /// The page point at (`s`, `t`).
    pub fn to_page(self, s: f32, t: f32) -> [f32; 2] {
        [self.along[0] * s + self.across[0] * t, self.along[1] * s + self.across[1] * t]
    }

    /// The bounds, [start, top, end, bottom] in this frame, of page `points`.
    pub fn bounds(&self, points: impl IntoIterator<Item = [f32; 2]>) -> [f32; 4] {
        let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for [x, y] in points {
            let (s, t) = (self.along[0] * x + self.along[1] * y, self.across[0] * x + self.across[1] * y);
            b = [b[0].min(s), b[1].min(t), b[2].max(s), b[3].max(t)];
        }
        b
    }

    /// The page box ([left, top, right, bottom]) around `rect`, given in this frame.
    pub fn page_bounds(&self, rect: [f32; 4]) -> [f32; 4] {
        let [s0, t0, s1, t1] = rect;
        let corners = [self.to_page(s0, t0), self.to_page(s1, t0), self.to_page(s1, t1), self.to_page(s0, t1)];
        Frame::PAGE.bounds(corners)
    }
}

/// The luminance at page point (`x`, `y`) of an RGB image: 0 is ink, 255 is paper. The nearest
/// pixel, not a blend: this asks whether a spot carries ink at all, and a stroke is several
/// pixels wide. Paper white outside the image.
pub(crate) fn luminance_at(rgb: &[u8], width: u32, height: u32, x: f32, y: f32) -> f32 {
    if !(x.is_finite() && y.is_finite()) {
        return 255.0;
    }
    let xi = x.round();
    let yi = y.round();
    if xi < 0.0 || yi < 0.0 || xi >= width as f32 || yi >= height as f32 {
        return 255.0;
    }
    let offset = ((yi as usize) * width as usize + xi as usize) * 3;
    let channel = |i: usize| rgb.get(offset + i).copied().unwrap_or(255) as f32;
    (channel(0) + channel(1) + channel(2)) / 3.0
}

/// The colour at page point (`x`, `y`) of an RGB image, bilinear between pixel centres; paper
/// white outside the image.
fn sample(rgb: &[u8], width: u32, height: u32, x: f32, y: f32, out: &mut [f32; 3]) {
    let (x, y) = (x - 0.5, y - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |xx: f32, yy: f32, c: usize| -> f32 {
        if xx < 0.0 || yy < 0.0 || xx >= width as f32 || yy >= height as f32 {
            return 255.0;
        }
        let offset = ((yy as usize) * width as usize + xx as usize) * 3 + c;
        rgb.get(offset).copied().map_or(255.0, f32::from)
    };
    for (c, value) in out.iter_mut().enumerate() {
        let a = at(x0, y0, c) * (1.0 - fx) + at(x0 + 1.0, y0, c) * fx;
        let b = at(x0, y0 + 1.0, c) * (1.0 - fx) + at(x0 + 1.0, y0 + 1.0, c) * fx;
        *value = a * (1.0 - fy) + b * fy;
    }
}

/// The model's output for one crop (a score per class for every column) and where the crop lies
/// along its line.
struct Scores {
    values: Vec<f32>,
    crop_start: f32,
    crop_length: f32,
    resized: usize,
    tensor_width: usize,
}

/// A word the model read: its text, the column of its first letter, the column after its last,
/// and the letters with their columns, so a word that runs across a gap can be cut in two.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadWord {
    text: String,
    first: usize,
    end: usize,
    letters: Vec<(char, usize)>,
}

/// Letters into words at the spaces: each word's text, the column of its first letter and the
/// column after its last.
fn split_words(letters: &[(char, usize)]) -> Vec<ReadWord> {
    let mut words = Vec::new();
    let mut current: Option<ReadWord> = None;
    for &(c, column) in letters {
        if c.is_whitespace() {
            words.extend(current.take());
            continue;
        }
        match &mut current {
            Some(word) => {
                word.text.push(c);
                word.end = column + 1;
                word.letters.push((c, column));
            }
            None => {
                current = Some(ReadWord { text: c.to_string(), first: column, end: column + 1, letters: vec![(c, column)] });
            }
        }
    }
    words.extend(current);
    words
}

/// How many crop pixels one output column covers: the tensor is `tensor_width` wide, its first
/// `resized` columns the crop scaled to the model's height.
fn column_width(read: &Scores, columns: usize) -> f32 {
    read.tensor_width as f32 / columns.max(1) as f32 * read.crop_length / read.resized.max(1) as f32
}

/// The words that run across a gap between two of the detector's boxes, cut in two at the gap.
/// The model reads a line in one piece and can run two words together; the detector found them
/// apart, so the reading is cut where they are apart.
///
/// The cut falls at the first letter at or after the gap's start: the gap begins where the
/// previous word's ink ends, so the letters before it are that word's and the letters after it
/// are the next one's. A gap that falls outside a word leaves it alone, and a gap the model
/// already read as a space is between two words, not inside one.
fn split_at_gaps(words: Vec<ReadWord>, read: &Scores, columns: usize, gaps: &[[f32; 2]]) -> Vec<ReadWord> {
    if gaps.is_empty() {
        return words;
    }
    let column = column_width(read, columns);
    let at = |c: usize| read.crop_start + c as f32 * column;
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        let mut cuts: Vec<usize> = Vec::new();
        for gap in gaps {
            // The first letter at or after the gap: the word is cut in front of it.
            let Some(k) = word.letters.iter().position(|(_, c)| at(*c) >= gap[0]) else { continue };
            if k > 0 {
                cuts.push(k);
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        out.extend(cut_word(word, &cuts));
    }
    out
}

/// The parts of `word` at the given letter boundaries, in order.
fn cut_word(word: ReadWord, cuts: &[usize]) -> Vec<ReadWord> {
    let mut out = Vec::with_capacity(cuts.len() + 1);
    let mut start = 0;
    for &k in cuts {
        if k <= start || k >= word.letters.len() {
            continue;
        }
        if let Some(part) = read_word(&word.letters[start..k]) {
            out.push(part);
        }
        start = k;
    }
    if let Some(part) = read_word(&word.letters[start..]) {
        out.push(part);
    }
    out
}

/// A word from its letters: its text, the column of its first letter and the column after its
/// last.
fn read_word(letters: &[(char, usize)]) -> Option<ReadWord> {
    let (first, last) = (letters.first()?, letters.last()?);
    Some(ReadWord { text: letters.iter().map(|(c, _)| *c).collect(), first: first.1, end: last.1 + 1, letters: letters.to_vec() })
}

/// Each word's box: its columns mapped back through the crop, within `rect` (along the line). The
/// model fires a letter a column early or late, so the first word starts at `rect`'s start and
/// the last ends at its end, where the detector measured the ink.
fn word_boxes(words: Vec<ReadWord>, read: &Scores, columns: usize, rect: [f32; 4]) -> Vec<(String, [f32; 4])> {
    let [left, top, right, bottom] = rect;
    let column = column_width(read, columns);
    let at = |c: usize| (read.crop_start + c as f32 * column).clamp(left, right);
    let last = words.len().saturating_sub(1);
    words
        .into_iter()
        .enumerate()
        .map(|(i, word)| {
            let x0 = if i == 0 { left } else { at(word.first) };
            let x1 = if i == last { right } else { at(word.end).max(x0) };
            (word.text, [x0, top, x1, bottom])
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

    /// A slanted word is level in its line's frame: its box there is as tall as the word, while
    /// on the page it spans more; reading runs left to right and the letters' tops are up the page.
    #[test]
    fn a_slanted_word_is_level_in_its_lines_frame() {
        let angle = 20f32.to_radians();
        let (along, up) = ([angle.cos(), angle.sin()], [angle.sin(), -angle.cos()]);
        let (w, h, centre) = (200.0f32, 30.0f32, [400.0f32, 300.0f32]);
        let corner = |a: f32, u: f32| [centre[0] + along[0] * a + up[0] * u, centre[1] + along[1] * a + up[1] * u];
        let corners = [corner(-w / 2.0, h / 2.0), corner(w / 2.0, h / 2.0), corner(w / 2.0, -h / 2.0), corner(-w / 2.0, -h / 2.0)];
        let frame = Frame::from_up_axes([up, up]);
        // The same box named with another side up, or upside down, gives the same frame.
        for other in [[up[1], -up[0]], [-up[1], up[0]], [-up[0], -up[1]]] {
            let same = Frame::from_up_axes([other]);
            assert!(same.along.iter().zip(frame.along).all(|(a, b)| (a - b).abs() < 1e-4), "{other:?}: {same:?} != {frame:?}");
        }
        let b = frame.bounds(corners);
        assert!(((b[2] - b[0]) - w).abs() < 0.01 && ((b[3] - b[1]) - h).abs() < 0.01, "level in its frame: {b:?}");
        let page = Frame::PAGE.bounds(corners);
        assert!(page[3] - page[1] > 2.0 * h, "on the page the word spans more height: {page:?}");
        let (start, end) = (frame.to_page(b[0], b[1]), frame.to_page(b[2], b[1]));
        assert!(end[0] > start[0], "reading runs left to right");
        let (top, bottom) = (frame.to_page(b[0], b[1]), frame.to_page(b[0], b[3]));
        assert!(top[1] < bottom[1], "the letters' tops are up the page");
        let back = frame.page_bounds(b);
        assert!(back.iter().zip(page).all(|(a, b)| (a - b).abs() < 0.01), "{back:?} != {page:?}");
        assert_eq!(Frame::from_up_axes([]), Frame::PAGE, "no direction is a level line");
        // One odd box among the words does not tilt the line; a slight lean reads level.
        let odd = [-(40f32.to_radians().sin()), -(40f32.to_radians().cos())];
        let mixed = Frame::from_up_axes([up, up, odd, up, up]);
        assert!(mixed.along.iter().zip(frame.along).all(|(a, b)| (a - b).abs() < 1e-4), "{mixed:?} != {frame:?}");
        let lean = 0.3f32.to_radians();
        assert_eq!(Frame::from_up_axes([[lean.sin(), -lean.cos()]]), Frame::PAGE);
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
        assert_eq!(words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["ab", "ba", "a"]);
        let read = Scores { values: scores, crop_start: 100.0, crop_length: 260.0, resized: 260, tensor_width: 260 };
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

    /// A word that runs across a gap between two of the detector's boxes is cut in two there: the
    /// model reads a line in one piece and can run two words together, and the words the detector
    /// found apart come back apart. The cut falls at the first letter at or after the gap's start,
    /// where the previous word's ink ended. A gap outside the word leaves it alone, and a gap the
    /// model already read as a space is between two words, not inside one.
    #[test]
    fn a_word_that_runs_across_a_gap_is_cut_in_two() {
        // One column per letter, ten letters, the crop from 100 to 210: a column is 11 pixels.
        let alphabet = ['\0', 'a', 'b', 'c'];
        let classes = [1, 2, 3, 1, 2, 3, 1, 2, 3, 1];
        let mut scores = Vec::new();
        for class in classes {
            let mut row = [0.0; 4];
            row[class] = 1.0;
            scores.extend(row);
        }
        let letters = decode_steps(&scores, &alphabet, "").unwrap();
        let words = split_words(&letters);
        assert_eq!(words.len(), 1, "the model read one word: {words:?}");
        let read = Scores { values: scores, crop_start: 100.0, crop_length: 110.0, resized: 110, tensor_width: 110 };
        // A gap that starts at the fourth letter's column (144): the cut is in front of it.
        let gap = [[144.0, 175.0]];
        let cut = split_at_gaps(words, &read, classes.len(), &gap);
        assert_eq!(cut.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["abca", "bcabca"], "{cut:?}");
        // The parts keep their columns, so their boxes follow the letters.
        assert_eq!(cut[0].first, 0);
        assert_eq!(cut[1].first, 4);
        // A gap before the word or after it leaves it whole.
        for outside in [[0.0, 20.0], [300.0, 320.0]] {
            let whole = split_at_gaps(split_words(&letters), &read, classes.len(), &[outside]);
            assert_eq!(whole.len(), 1, "{outside:?} leaves the word alone: {whole:?}");
        }
        // Two gaps cut the word in three.
        let two = split_at_gaps(split_words(&letters), &read, classes.len(), &[[122.0, 130.0], [166.0, 174.0]]);
        assert_eq!(two.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["ab", "cabc", "abca"], "{two:?}");
    }

    /// The whole path from the detector's boxes to the cut reading, without a model: a synthetic
    /// page, synthetic detector boxes and the letters the model would have read.
    ///
    /// The detector's boxes do not always end where the words are: a box can end in the middle of
    /// a word, and the rest of that word then falls in the gap to the next box. Such a gap holds
    /// ink, so it is not a space between two words, and the reading stays whole. A gap of blank
    /// paper is a space, and the reading is cut there — the case the labels of a form are.
    #[test]
    fn a_reading_is_cut_only_where_the_detector_found_blank_paper() {
        // A page 100 × 20 pixels: the ink of two words, and the gap between the detector's boxes
        // at [45, 55]. With `inked`, that gap holds ink too: the rest of a word the detector's
        // first box cut off.
        let page = |inked: bool| {
            let (w, h) = (100u32, 20u32);
            let mut rgb = vec![255u8; (w * h * 3) as usize];
            let mut bar = |from: u32, to: u32| {
                for x in from..to {
                    for y in 0..h {
                        let i = ((y * w + x) * 3) as usize;
                        rgb[i] = 0;
                        rgb[i + 1] = 0;
                        rgb[i + 2] = 0;
                    }
                }
            };
            bar(10, 40);
            bar(60, 90);
            if inked {
                bar(45, 55);
            }
            (rgb, w, h)
        };
        // The detector's two boxes, with the gap between them.
        let boxes = [[0.0, 0.0, 45.0, 20.0], [55.0, 0.0, 100.0, 20.0]];
        let crop = [0.0, 0.0, 100.0, 20.0];
        let frame = Frame::PAGE;
        // The letters the model read, one per column, ten columns over the crop: the word spans
        // the gap.
        let word: Vec<(char, usize)> = "Förderband".chars().enumerate().map(|(i, c)| (c, i)).collect();
        let read = Scores { values: Vec::new(), crop_start: 0.0, crop_length: 100.0, resized: 100, tensor_width: 100 };
        let cut = |inked: bool| {
            let (rgb, w, h) = page(inked);
            let spaces = crate::ocrs::spaces(&rgb, w, h, &frame, crop, &boxes, 20.0);
            let words = split_at_gaps(split_words(&word), &read, word.len(), &spaces);
            (spaces, words.iter().map(|w| w.text.clone()).collect::<Vec<_>>())
        };
        // Blank paper between the boxes: a space, and the reading is cut there.
        let (spaces, words) = cut(false);
        assert_eq!(spaces, [[45.0, 55.0]], "the gap of blank paper is a space: {spaces:?}");
        assert_eq!(words, ["Förde", "rband"], "{words:?}");
        // Ink in the gap: not a space, so the reading is not cut and the word stays whole.
        let (spaces, words) = cut(true);
        assert!(spaces.is_empty(), "a gap that holds ink is not a space: {spaces:?}");
        assert_eq!(words, ["Förderband"], "{words:?}");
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
        let values = ocr.scores(&rgb, w, h, Frame::PAGE, [0.0, 0.0, w as f32, h as f32]).unwrap().unwrap().values;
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
