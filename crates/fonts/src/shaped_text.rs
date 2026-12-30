//! Shaped text written into a PDF: each distinct shaped cluster (a letter with its marks, and the
//! text it stands for) becomes one glyph of a Type 3 font drawn from the craft-fonts face's
//! outlines, with a `/ToUnicode` map so copy and search get each character once. No font file is
//! embedded. Add text writes Arabic, Hebrew and Thai with it; text boxes, Fill & Sign text, form
//! fields, headers, footers and watermarks write Thai with it, beside the standard font that
//! draws the rest ([`thai_pieces`]).

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

use crate::{GlyphError, GlyphOutline, ShapedCluster, ShapedScript, cjk_has, latin_has, literal, shape_cjk, shape_latin, shape_thai, shaped_glyph};

/// Most glyphs in one Type 3 font: its codes are single bytes, 1–240. Text gets one such font per
/// 240 distinct clusters it needs.
pub const GLYPHS_PER_FONT: usize = 240;

/// The Thai block (U+0E00–U+0E7F): letters, vowels, tone marks, digits and signs.
pub fn is_thai(c: char) -> bool {
    matches!(u32::from(c), 0x0E00..=0x0E7F)
}

/// Han, kana, hangul and other wide CJK characters (see [`crate::is_cjk_wide`]).
pub fn is_cjk(c: char) -> bool {
    crate::is_cjk_wide(c)
}

/// Whether a generated appearance draws `c` from the document CJK face rather than the standard
/// font: a wide CJK character that the face has.
pub fn cjk_fallback(c: char) -> bool {
    is_cjk(c) && cjk_has(c)
}

/// Thai vowel signs and tone marks drawn on the consonant before them, and Sara Am, which the
/// face splits over it: a line never breaks before one, so a mark stays on its letter.
pub fn joins_previous(c: char) -> bool {
    matches!(u32::from(c), 0x0E31 | 0x0E33..=0x0E3A | 0x0E47..=0x0E4E)
}

/// Why Thai text can't be drawn, for a message an agent or user can act on.
pub fn thai_message(e: GlyphError, text: &str) -> String {
    match e {
        GlyphError::NoFont => "Thai text needs a Thai font, and this build has none; rebuild with CRAFT_FONTS_DIR pointing to a craft-fonts \
                               checkout with a Thai face"
            .into(),
        GlyphError::Missing => format!("the Thai font can't show \"{text}\""),
        GlyphError::TooComplex => "the Thai glyphs are too complex; use shorter text".into(),
    }
}

/// Whether a generated appearance draws `c` from the bundled Inter face rather than the standard
/// font: a Latin, Greek or Cyrillic character WinAnsiEncoding lacks (`Γ`, `ř`, `ж`) that the face
/// has. Line breaks and Thai never are.
pub fn latin_fallback(c: char) -> bool {
    !matches!(c, '\n' | '\r') && !is_thai(c) && !is_cjk(c) && !crate::win_ansi_encodable(c) && latin_has(c)
}

/// Why the bundled Inter face can't draw `text`, for a message an agent or user can act on.
pub fn latin_message(e: GlyphError, text: &str) -> String {
    match e {
        GlyphError::NoFont | GlyphError::Missing => format!("the bundled Inter face can't show \"{text}\""),
        GlyphError::TooComplex => format!("the bundled Inter face's glyphs for \"{text}\" are too complex"),
    }
}

/// Why CJK text can't be drawn, for a message an agent or user can act on.
pub fn cjk_message(e: GlyphError, text: &str) -> String {
    match e {
        GlyphError::NoFont => "Chinese and Japanese text need a CJK font, and this build has none; rebuild with CRAFT_FONTS_DIR \
                                pointing to a craft-fonts checkout with a Chinese or Japanese face"
            .into(),
        GlyphError::Missing => format!("the CJK font can't show \"{text}\""),
        GlyphError::TooComplex => "the CJK glyphs are too complex; use shorter text".into(),
    }
}

/// `line` split as a generated appearance draws it, in typing order: with `thai`, its Thai runs
/// shaped with the Thai face; with `cjk`, its CJK runs shaped with the document CJK face; with
/// `latin`, its runs of [`latin_fallback`] characters shaped with the bundled Inter face; and the
/// text between them, left to the standard font. An error when a run can't be shaped (no face, a
/// missing character).
fn shape_cjk_char(c: char, cjk: bool, gate: Option<&dyn Fn(char) -> bool>) -> bool {
    if !cjk_fallback(c) {
        return false;
    }
    match gate {
        Some(g) => cjk && g(c),
        None => cjk,
    }
}

/// Han and related wide characters drawn from the document CJK face in a FreeText appearance:
/// WinAnsi holds them in the standard font slot, so only the gap is shaped.
fn appearance_cjk_gate(c: char) -> bool {
    cjk_fallback(c) && !crate::win_ansi_encodable(c)
}

pub fn fallback_pieces(line: &str, thai: bool, latin: bool, cjk: bool, cjk_gate: Option<&dyn Fn(char) -> bool>) -> Result<Vec<Piece>, GlyphError> {
    #[derive(Clone, Copy, PartialEq)]
    enum Run {
        Thai,
        Cjk,
        Latin,
        Standard,
    }
    let kind = |c: char| {
        if thai && is_thai(c) {
            Run::Thai
        } else if shape_cjk_char(c, cjk, cjk_gate) {
            Run::Cjk
        } else if latin && latin_fallback(c) {
            Run::Latin
        } else {
            Run::Standard
        }
    };
    let mut runs: Vec<(Run, String)> = Vec::new();
    for c in line.chars() {
        let k = kind(c);
        // A combining mark the standard font lacks is drawn on its letter by the bundled face:
        // the letter moves from the standard font's run into a run of the face's.
        if k == Run::Latin
            && is_mark(c)
            && let Some((Run::Standard, s)) = runs.last_mut()
            && let Some(base) = s.chars().last().filter(|b| latin_has(*b) && !matches!(b, '\n' | '\r'))
        {
            s.pop();
            if s.is_empty() {
                runs.pop();
            }
            match runs.last_mut() {
                Some((Run::Latin, s)) => s.extend([base, c]),
                _ => runs.push((Run::Latin, [base, c].into_iter().collect())),
            }
            continue;
        }
        match runs.last_mut() {
            Some((run, s)) if *run == k => s.push(c),
            _ => runs.push((k, c.to_string())),
        }
    }
    runs.into_iter()
        .map(|(run, s)| match run {
            Run::Thai => shape_thai(&s).map(Piece::Shaped),
            Run::Cjk => shape_cjk(&s).map(Piece::Shaped),
            Run::Latin => shape_latin(&s).map(Piece::Shaped),
            Run::Standard => Ok(Piece::Latin(s)),
        })
        .collect()
}

/// A combining diacritical mark (U+0300–U+036F), drawn on the letter before it.
fn is_mark(c: char) -> bool {
    matches!(u32::from(c), 0x0300..=0x036F)
}

/// The width of `text` at `size` as [`fallback_pieces`] splits it, the standard font's pieces
/// measured by `standard`. Text with nothing for the fallback faces, or that they can't shape, is
/// measured by `standard` as a whole (drawing then reports why).
pub fn fallback_width(
    text: &str,
    size: f64,
    thai: bool,
    latin: bool,
    cjk: bool,
    cjk_gate: Option<&dyn Fn(char) -> bool>,
    standard: impl Fn(&str, f64) -> f64,
) -> f64 {
    if !text.chars().any(|c| (thai && is_thai(c)) || shape_cjk_char(c, cjk, cjk_gate) || (latin && latin_fallback(c))) {
        return standard(text, size);
    }
    match fallback_pieces(text, thai, latin, cjk, cjk_gate) {
        Ok(pieces) => pieces_width(&pieces, size, 0.0, standard),
        Err(_) => standard(text, size),
    }
}

/// A piece of a line of shaped text, in drawing order.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    /// Shown in the text's own standard font.
    Latin(String),
    Shaped(Vec<ShapedCluster>),
}

/// `line` split into its Thai runs, shaped with the Thai face, and the text between them, left to
/// the standard font. Thai runs left to right, so the pieces are in typing order.
/// [`GlyphError::NoFont`] when there's Thai and this build has no Thai face.
pub fn thai_pieces(line: &str) -> Result<Vec<Piece>, GlyphError> {
    let mut runs: Vec<(bool, String)> = Vec::new();
    for c in line.chars() {
        match runs.last_mut() {
            Some((thai, s)) if *thai == is_thai(c) => s.push(c),
            _ => runs.push((is_thai(c), c.to_string())),
        }
    }
    runs.into_iter().map(|(thai, s)| if thai { shape_thai(&s).map(Piece::Shaped) } else { Ok(Piece::Latin(s)) }).collect()
}

/// The width of `text` at `size`: its Thai shaped, the rest measured by `latin`. Text the Thai
/// face can't shape is measured by `latin` as a whole (drawing then reports why).
pub fn thai_width(text: &str, size: f64, latin: impl Fn(&str, f64) -> f64) -> f64 {
    if !text.chars().any(is_thai) {
        return latin(text, size);
    }
    // As `pieces_width` sums `thai_pieces`: each run in order, a Thai run cluster by cluster. Its clusters' advances
    // come from `thai_advances`, so a run measured before isn't shaped again.
    let mut runs: Vec<(bool, &str)> = Vec::new();
    let mut start = 0;
    for (at, c) in text.char_indices() {
        if at > start && is_thai(c) != runs_thai(text, start) {
            runs.push((runs_thai(text, start), &text[start..at]));
            start = at;
        }
    }
    runs.push((runs_thai(text, start), &text[start..]));
    let mut width = 0.0;
    for (thai, run) in runs {
        width += if thai {
            let Some(advances) = thai_advances(run) else { return latin(text, size) };
            advances.iter().map(|a| a * size + 0.0).sum::<f64>()
        } else {
            latin(run, size)
        };
    }
    width
}

/// Whether the character at byte `at` of `text` is Thai.
fn runs_thai(text: &str, at: usize) -> bool {
    text[at..].chars().next().is_some_and(is_thai)
}

/// Thai runs up to this many bytes have their advances remembered; a longer one is shaped each time it is measured.
const MAX_REMEMBERED_RUN: usize = 64;
/// At most this many runs are remembered per thread; past it the list starts again.
const MAX_REMEMBERED_RUNS: usize = 4096;

thread_local! {
    /// The per-em advance of each shaped cluster of the Thai runs measured on this thread, `None` for a run the Thai
    /// face can't shape. Layout measures the same letters again and again (each letter of a word to find its widest
    /// glyph or where a long word breaks), and shaping one costs far more than a Latin letter's width (#10396).
    static THAI_ADVANCES: std::cell::RefCell<HashMap<String, Option<std::rc::Rc<[f64]>>>> = std::cell::RefCell::new(HashMap::new());
}

/// The per-em advances of the shaped clusters of Thai run `run`, in order; `None` when the Thai face can't shape it.
fn thai_advances(run: &str) -> Option<std::rc::Rc<[f64]>> {
    let shape = |run: &str| -> Option<std::rc::Rc<[f64]>> {
        #[cfg(test)]
        SHAPED_FOR_WIDTH.with(|n| n.set(n.get() + 1));
        shape_thai(run).ok().map(|clusters| clusters.iter().map(|c| c.advance).collect())
    };
    if run.len() > MAX_REMEMBERED_RUN {
        return shape(run);
    }
    THAI_ADVANCES.with(|cache| {
        if let Some(known) = cache.borrow().get(run) {
            return known.clone();
        }
        let advances = shape(run);
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_REMEMBERED_RUNS {
            cache.clear();
        }
        cache.insert(run.to_string(), advances.clone());
        advances
    })
}

// Thai runs shaped by `thai_width` on this thread, for the test that it remembers them.
#[cfg(test)]
thread_local! {
    static SHAPED_FOR_WIDTH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The width of `pieces` at `size`, with `spacing` after each shaped cluster (as `Tc` moves the
/// pen; the caller measures it into `latin`'s widths).
pub fn pieces_width(pieces: &[Piece], size: f64, spacing: f64, latin: impl Fn(&str, f64) -> f64) -> f64 {
    pieces
        .iter()
        .map(|p| match p {
            Piece::Latin(s) => latin(s, size),
            // Each cluster is shown on its own, so the spacing follows each once.
            Piece::Shaped(clusters) => clusters.iter().map(|c| c.advance * size + spacing).sum::<f64>(),
        })
        .sum()
}

/// The shaped clusters of `lines`' pieces, for [`ShapedFonts::new`].
pub fn clusters<'a>(lines: impl IntoIterator<Item = &'a [Piece]>) -> impl Iterator<Item = &'a ShapedCluster> {
    lines.into_iter().flatten().flat_map(|p| match p {
        Piece::Shaped(clusters) => clusters.as_slice(),
        Piece::Latin(_) => &[],
    })
}

/// What makes two clusters the same Type 3 glyph: text, glyphs, offsets and advance (bit for bit;
/// equal clusters come from the same font units).
type ClusterKey = (ShapedScript, String, Vec<(u32, u64, u64)>, u64);

fn cluster_key(c: &ShapedCluster) -> ClusterKey {
    (c.script, c.text.clone(), c.glyphs.iter().map(|(id, [x, y])| (*id, x.to_bits(), y.to_bits())).collect(), c.advance.to_bits())
}

/// The Type 3 fonts that draw a set of shaped clusters, one glyph per distinct cluster. The
/// default has none (for text with nothing shaped).
#[derive(Default)]
pub struct ShapedFonts {
    index: HashMap<ClusterKey, usize>,
    /// Each font's resource name.
    names: Vec<String>,
}

impl ShapedFonts {
    /// Build the fonts for `clusters` into `fonts`, under names starting `prefix` that neither
    /// `taken` (the page's fonts) nor `fonts` already has. `outline` gives a glyph's outline in its
    /// script's face (the craft-fonts faces, or a stand-in in tests). `store` keeps each new
    /// object and returns what refers to it: `doc.add` as a reference, or the object itself for
    /// an appearance that isn't in a document yet, whose streams [`store_streams`] then moves in.
    ///
    /// Every outline is read before anything is stored, so a failure (and the cluster it came
    /// from) leaves the document as it was.
    pub fn new<'a>(
        clusters: impl IntoIterator<Item = &'a ShapedCluster>,
        outline: impl Fn(ShapedScript, u32) -> Result<GlyphOutline, GlyphError>,
        taken: &Dict,
        fonts: &mut Dict,
        prefix: &str,
        store: &mut dyn FnMut(Object) -> Object,
    ) -> Result<Self, (GlyphError, &'a ShapedCluster)> {
        let mut keys: Vec<&ShapedCluster> = Vec::new();
        let mut index: HashMap<ClusterKey, usize> = HashMap::new();
        for c in clusters {
            index.entry(cluster_key(c)).or_insert_with(|| {
                keys.push(c);
                keys.len() - 1
            });
        }
        let mut outlines = HashMap::new();
        for c in &keys {
            for (id, _) in &c.glyphs {
                if let std::collections::hash_map::Entry::Vacant(entry) = outlines.entry((c.script, *id)) {
                    entry.insert(outline(c.script, *id).map_err(|e| (e, *c))?);
                }
            }
        }
        // A name no font on the page has, so items never replace each other's fonts (object
        // numbers alone don't do: a full save renumbers objects but keeps resource names).
        let mut taken_names: HashSet<Vec<u8>> = taken.iter().chain(fonts.iter()).map(|(name, _)| name.clone()).collect();
        let mut names = Vec::new();
        for (i, chunk) in keys.chunks(GLYPHS_PER_FONT).enumerate() {
            let font = type3_font(chunk, &outlines, store);
            let font = store(Object::Dict(font));
            let number = font.as_ref().map_or(i + 1, |r| r.num as usize);
            let mut name = format!("{prefix}{number}");
            let mut suffix = 0usize;
            while taken_names.contains(name.as_bytes()) {
                suffix = suffix.saturating_add(1);
                name = format!("{prefix}{number}_{suffix}");
            }
            taken_names.insert(name.clone().into_bytes());
            fonts.set(name.clone().into_bytes(), font);
            names.push(name);
        }
        Ok(ShapedFonts { index, names })
    }

    /// The font resource name and code that show `c`, if it was one of the clusters.
    pub fn code(&self, c: &ShapedCluster) -> Option<(&str, u8)> {
        let &k = self.index.get(&cluster_key(c))?;
        let name = self.names.get(k / GLYPHS_PER_FONT)?;
        // Codes start at 1; k % 240 + 1 is at most 240.
        Some((name.as_str(), u8::try_from(k % GLYPHS_PER_FONT + 1).ok()?))
    }

    /// Show `clusters` inside `BT … ET` from `pen` on baseline `y` at `size`, each placed with its
    /// own `Tm`, `spacing` after each and `word_spacing` more after a space. `current` is the
    /// shaped font the text state has selected (`None` after another font); returns the pen
    /// after the clusters.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &self,
        out: &mut Vec<u8>,
        clusters: &[ShapedCluster],
        mut pen: f64,
        y: f64,
        size: f64,
        spacing: f64,
        word_spacing: f64,
        current: &mut Option<usize>,
    ) -> f64 {
        for c in clusters {
            let Some(&k) = self.index.get(&cluster_key(c)) else { continue };
            let Some(name) = self.names.get(k / GLYPHS_PER_FONT) else { continue };
            let code = u8::try_from(k % GLYPHS_PER_FONT + 1).unwrap_or(1);
            if *current != Some(k / GLYPHS_PER_FONT) {
                out.extend(format!("/{name} {} Tf ", size_n(size)).bytes());
                *current = Some(k / GLYPHS_PER_FONT);
            }
            out.extend(format!("1 0 0 1 {} {} Tm ", n(pen), n(y)).bytes());
            out.extend(literal(&[code]));
            out.extend_from_slice(b" Tj\n");
            pen += c.advance * size + spacing + if c.text == " " { word_spacing } else { 0.0 };
        }
        pen
    }

    /// Show a line's `pieces` inside `BT … ET` from `x` on baseline `y` at `size`: shaped clusters
    /// in their Type 3 fonts, the rest in the font `latin` (which the text state has selected when
    /// `current` is `None`), written by `encode` and `measure`d. `current` is as for [`Self::show`].
    #[allow(clippy::too_many_arguments)]
    pub fn show_line(
        &self,
        out: &mut Vec<u8>,
        pieces: &[Piece],
        x: f64,
        y: f64,
        size: f64,
        latin: &str,
        encode: impl Fn(&str) -> Vec<u8>,
        measure: impl Fn(&str) -> f64,
        current: &mut Option<usize>,
    ) {
        let mut pen = x;
        for p in pieces {
            match p {
                Piece::Latin(s) => {
                    if current.take().is_some() {
                        out.extend(format!("/{latin} {} Tf ", size_n(size)).bytes());
                    }
                    out.extend(format!("1 0 0 1 {} {} Tm ", n(pen), n(y)).bytes());
                    out.extend(literal(&encode(s)));
                    out.extend_from_slice(b" Tj\n");
                    pen += measure(s);
                }
                Piece::Shaped(clusters) => pen = self.show(out, clusters, pen, y, size, 0.0, 0.0, current),
            }
        }
    }
}

/// `lines` as a generated FreeText appearance not yet in a document draws them: each line's pieces,
/// its Thai and CJK runs shaped, and the Type 3 fonts built into `fonts` as direct objects, whose
/// streams [`store_streams`] moves into the document with the appearance. Characters no fallback
/// face can draw are left to the standard font, whose encoder writes `?` for them;
/// [`appearance_first_undrawable`] reports that.
pub fn appearance_lines(lines: &[String], fonts: &mut Dict) -> (Vec<Vec<Piece>>, ShapedFonts) {
    fallback_appearance_lines(lines, true, false, true, fonts, Some(&appearance_cjk_gate))
}

/// The width of `text` at `size` as [`appearance_lines`] splits it (Thai and CJK shaped, the rest
/// measured by `standard`).
pub fn appearance_width(text: &str, size: f64, standard: impl Fn(&str, f64) -> f64) -> f64 {
    if text.chars().any(appearance_cjk_gate) {
        fallback_width(text, size, true, false, true, Some(&appearance_cjk_gate), standard)
    } else {
        thai_width(text, size, standard)
    }
}

/// [`appearance_lines`] with the pieces [`fallback_pieces`] splits each line into: its Thai with
/// `thai`, and with `latin` the Latin, Greek and Cyrillic characters the standard fonts lack, drawn
/// from the bundled Inter face. Their Type 3 fonts are named `PCTh…` when Thai is drawn, `PCCj…`
/// when CJK is drawn, else `PCLa…`. A line whose runs can't be shaped, and every line when a glyph
/// can't be read, is left to the standard font, which writes `?` for what it lacks; the caller
/// reports that.
pub fn fallback_appearance_lines(
    lines: &[String],
    thai: bool,
    latin: bool,
    cjk: bool,
    fonts: &mut Dict,
    cjk_gate: Option<&dyn Fn(char) -> bool>,
) -> (Vec<Vec<Piece>>, ShapedFonts) {
    let plain = |l: &String| vec![Piece::Latin(l.clone())];
    let needs = |c: char| (thai && is_thai(c)) || shape_cjk_char(c, cjk, cjk_gate) || (latin && latin_fallback(c));
    let pieces: Vec<Vec<Piece>> = lines
        .iter()
        .map(|l| if l.chars().any(needs) { fallback_pieces(l, thai, latin, cjk, cjk_gate).unwrap_or_else(|_| plain(l)) } else { plain(l) })
        .collect();
    let has_script = |s: ShapedScript| clusters(pieces.iter().map(Vec::as_slice)).any(|c| c.script == s);
    let prefix = if thai && has_script(ShapedScript::Thai) {
        "PCTh"
    } else if cjk && has_script(ShapedScript::Cjk) {
        "PCCj"
    } else {
        "PCLa"
    };
    match ShapedFonts::new(clusters(pieces.iter().map(Vec::as_slice)), shaped_glyph, &Dict::new(), fonts, prefix, &mut |o| o).map_err(|(e, _)| e) {
        Ok(shaped) => (pieces, shaped),
        Err(_) => (lines.iter().map(plain).collect(), ShapedFonts::default()),
    }
}

/// How far the Thai glyphs of `line` reach below and above its baseline, in em units; `None`
/// without Thai, or with Thai the face can't draw.
pub fn thai_reach(line: &str) -> Option<[f64; 2]> {
    if !line.chars().any(is_thai) {
        return None;
    }
    pieces_reach(&thai_pieces(line).ok()?)
}

/// How far shaped Thai or CJK glyphs of `line` reach below and above its baseline, in em units;
/// `None` without them, or when they can't be drawn.
pub fn appearance_reach(line: &str) -> Option<[f64; 2]> {
    if !line.chars().any(|c| is_thai(c) || appearance_cjk_gate(c)) {
        return None;
    }
    pieces_reach(&fallback_pieces(line, true, false, true, Some(&appearance_cjk_gate)).ok()?)
}

fn pieces_reach(pieces: &[Piece]) -> Option<[f64; 2]> {
    let mut reach: Option<[f64; 2]> = None;
    for c in clusters([pieces]) {
        for (id, [_, dy]) in &c.glyphs {
            let g = shaped_glyph(c.script, *id).ok()?;
            if !g.contours.is_empty() {
                let b = [g.bbox[1] + dy, g.bbox[3] + dy];
                reach = Some(reach.map_or(b, |r| [r[0].min(b[0]), r[1].max(b[1])]));
            }
        }
    }
    reach
}

/// `line` split into its CJK runs, shaped with the document CJK face, and the text between them.
pub fn cjk_pieces(line: &str) -> Result<Vec<Piece>, GlyphError> {
    let mut runs: Vec<(bool, String)> = Vec::new();
    for c in line.chars() {
        match runs.last_mut() {
            Some((cjk, s)) if *cjk == is_cjk(c) => s.push(c),
            _ => runs.push((is_cjk(c), c.to_string())),
        }
    }
    runs.into_iter().map(|(cjk, s)| if cjk { shape_cjk(&s).map(Piece::Shaped) } else { Ok(Piece::Latin(s)) }).collect()
}

/// The first character of `s` a generated appearance would draw as `?`: one the standard fonts
/// (WinAnsiEncoding) can't draw and that isn't Thai, or Thai on a line the Thai face can't draw
/// (this build has none, or it lacks a character). Line breaks don't count.
pub fn first_undrawable(s: &str) -> Option<char> {
    s.split(['\n', '\r']).find_map(first_undrawable_in_line)
}

/// [`first_undrawable`] for one line drawn as it is: a line break in it counts.
pub fn first_undrawable_in_line(line: &str) -> Option<char> {
    let thai_fails = line.chars().any(is_thai) && thai_pieces(line).is_err();
    line.chars().find(|c| if is_thai(*c) { thai_fails } else { !crate::win_ansi_encodable(*c) })
}

/// The first character of `s` a FreeText appearance ([`appearance_lines`]) would draw as `?`: one
/// neither the standard fonts (WinAnsiEncoding), the Thai face, nor the document CJK face can draw.
/// Line breaks don't count.
pub fn appearance_first_undrawable(s: &str) -> Option<char> {
    s.split(['\n', '\r']).find_map(appearance_first_undrawable_in_line)
}

/// Whether `s` draws in a FreeText appearance ([`appearance_lines`]) without `?` in any line.
pub fn appearance_drawable(s: &str) -> bool {
    appearance_first_undrawable(s).is_none()
}

fn appearance_first_undrawable_in_line(line: &str) -> Option<char> {
    let cjk_shape = |c: char| shape_cjk_char(c, true, Some(&appearance_cjk_gate));
    let fallback_fails =
        line.chars().any(|c| is_thai(c) || cjk_shape(c)) && fallback_pieces(line, true, false, true, Some(&appearance_cjk_gate)).is_err();
    line.chars().find(|&c| if is_thai(c) || cjk_shape(c) { fallback_fails } else { !crate::win_ansi_encodable(c) })
}

/// Why the Thai in `text` can't be drawn ([`thai_message`]): this build has no Thai face, or the
/// face lacks a character. For tools that refuse such text rather than write `?`; `None` when all
/// of its Thai draws, or it has none.
pub fn thai_refusal(text: &str) -> Option<String> {
    text.split(['\n', '\r']).filter(|l| l.chars().any(is_thai)).find_map(|l| thai_pieces(l).err().map(|e| thai_message(e, l)))
}

/// Why the CJK in `text` can't be drawn ([`cjk_message`]): this build has no CJK face, or the face
/// lacks a character. For tools that refuse such text rather than write `?`; `None` when all of its
/// CJK draws, or it has none.
pub fn cjk_refusal(text: &str) -> Option<String> {
    text.split(['\n', '\r']).filter(|l| l.chars().any(is_cjk)).find_map(|l| cjk_pieces(l).err().map(|e| cjk_message(e, l)))
}

/// [`type3_font`] written into `doc`, with its glyphs, descriptor and ToUnicode as objects of their
/// own: for content that draws `clusters` (at most [`GLYPHS_PER_FONT`]) as codes 1… directly.
pub fn add_type3_font(
    doc: &mut Document,
    clusters: &[&ShapedCluster],
    outlines: &HashMap<(ShapedScript, u32), GlyphOutline>,
) -> pdfcraft_cos::ObjRef {
    let font = type3_font(clusters, outlines, &mut |o| Object::Ref(doc.add(o)));
    doc.add(Object::Dict(font))
}

/// A Type 3 font with `clusters` as codes 1…, each drawn from its script face's glyph `outlines`.
fn type3_font(clusters: &[&ShapedCluster], outlines: &HashMap<(ShapedScript, u32), GlyphOutline>, store: &mut dyn FnMut(Object) -> Object) -> Dict {
    let mut charprocs = Dict::new();
    let mut differences = vec![Object::Int(1)];
    let mut widths = Vec::with_capacity(clusters.len());
    let mut bbox = [0.0f64; 4];
    let mut to_unicode = Vec::new();
    for (i, c) in clusters.iter().enumerate() {
        let code = i + 1;
        // Glyph space is 1000 units per em.
        let mut paths = Vec::new();
        let mut ink: Option<[f64; 4]> = None;
        for (id, [dx, dy]) in &c.glyphs {
            let Some(g) = outlines.get(&(c.script, *id)) else { continue };
            for contour in &g.contours {
                for (j, p) in contour.iter().enumerate() {
                    paths.extend(format!("{} {} {}\n", n((p[0] + dx) * 1000.0), n((p[1] + dy) * 1000.0), if j == 0 { "m" } else { "l" }).bytes());
                }
                paths.extend_from_slice(b"h\n");
                let b = [g.bbox[0] + dx, g.bbox[1] + dy, g.bbox[2] + dx, g.bbox[3] + dy];
                ink = Some(ink.map_or(b, |a| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]));
            }
        }
        // Rounded outwards so no ink is clipped.
        let [x0, y0, x1, y1] =
            ink.map_or([0.0; 4], |b| [(b[0] * 1000.0).floor(), (b[1] * 1000.0).floor(), (b[2] * 1000.0).ceil(), (b[3] * 1000.0).ceil()]);
        bbox = [bbox[0].min(x0), bbox[1].min(y0), bbox[2].max(x1), bbox[3].max(y1)];
        let mut proc = format!("{} 0 {} {} {} {} d1\n", n(c.advance * 1000.0), n(x0), n(y0), n(x1), n(y1)).into_bytes();
        if !paths.is_empty() {
            proc.extend(paths);
            proc.extend_from_slice(b"f\n");
        }
        let glyph = format!("g{code:02X}");
        charprocs.set(glyph.clone().into_bytes(), store(Object::Stream(Stream::flate(Dict::new(), &proc))));
        differences.push(Object::name(&glyph));
        widths.push(Object::Real((c.advance * 1000.0).round()));
        if !c.text.is_empty() {
            let hex: String = c.text.encode_utf16().map(|u| format!("{u:04X}")).collect();
            to_unicode.push(format!("<{code:02X}> <{hex}>\n"));
        }
    }
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapType 2 def\n1 begincodespacerange\n<01> <FF>\nendcodespacerange\n",
    );
    // A CMap block holds at most 100 entries.
    for block in to_unicode.chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n{}endbfchar\n", block.len(), block.concat()));
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let cmap = store(Object::Stream(Stream::flate(Dict::new(), cmap.as_bytes())));
    // The face's family when every glyph comes from one script; without the face, the script's
    // name (as Arabic items were always named).
    let family = match clusters.first().map(|c| c.script).filter(|s| clusters.iter().all(|c| c.script == *s)) {
        Some(script) => script.font().map_or(
            match script {
                ShapedScript::Arabic => "Arabic",
                ShapedScript::Hebrew => "Hebrew",
                ShapedScript::Thai => "Thai",
                ShapedScript::Latin => "Inter",
                ShapedScript::Cjk => "CJK",
            },
            |f| f.family,
        ),
        None => "PdfCraft Shaped Text",
    };
    let mut descriptor = Dict::new();
    descriptor.set(b"Type".to_vec(), Object::name("FontDescriptor"));
    descriptor.set(b"FontName".to_vec(), Object::name(&family.replace(' ', "")));
    descriptor.set(b"FontFamily".to_vec(), Object::String(PdfString::literal(family.as_bytes().to_vec())));
    descriptor.set(b"Flags".to_vec(), Object::Int(4));
    descriptor.set(b"ItalicAngle".to_vec(), Object::Int(0));
    let mut encoding = Dict::new();
    encoding.set(b"Type".to_vec(), Object::name("Encoding"));
    encoding.set(b"Differences".to_vec(), Object::Array(differences));
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type3"));
    font.set(b"FontDescriptor".to_vec(), store(Object::Dict(descriptor)));
    font.set(b"FontBBox".to_vec(), Object::Array(bbox.iter().map(|v| Object::Real(*v)).collect()));
    font.set(
        b"FontMatrix".to_vec(),
        Object::Array(vec![Object::Real(0.001), Object::Int(0), Object::Int(0), Object::Real(0.001), Object::Int(0), Object::Int(0)]),
    );
    font.set(b"FirstChar".to_vec(), Object::Int(1));
    font.set(b"LastChar".to_vec(), Object::Int(clusters.len() as i64));
    font.set(b"Widths".to_vec(), Object::Array(widths));
    font.set(b"Encoding".to_vec(), Object::Dict(encoding));
    font.set(b"CharProcs".to_vec(), Object::Dict(charprocs));
    font.set(b"ToUnicode".to_vec(), cmap);
    font
}

/// Most levels of dictionaries and arrays [`store_streams`] looks into: a Type 3 font in a form's
/// resources is four deep (`/Font` → font → `/CharProcs` → glyph).
const STREAM_DEPTH: usize = 8;

/// Move the streams written into `d` (the fonts [`ShapedFonts::new`] built for an appearance not
/// yet in a document) into `doc` as objects of their own, leaving references: a stream is never a
/// direct object (ISO 32000-2 §7.3.8).
pub fn store_streams(doc: &mut Document, d: &mut Dict) {
    fn walk(doc: &mut Document, o: &mut Object, depth: usize) {
        if depth > STREAM_DEPTH {
            return;
        }
        match o {
            Object::Stream(_) => {
                let Object::Stream(mut s) = std::mem::replace(o, Object::Null) else { return };
                walk_dict(doc, &mut s.dict, depth + 1);
                *o = Object::Ref(doc.add(Object::Stream(s)));
            }
            Object::Dict(d) => walk_dict(doc, d, depth + 1),
            Object::Array(a) => a.iter_mut().for_each(|o| walk(doc, o, depth + 1)),
            _ => {}
        }
    }
    fn walk_dict(doc: &mut Document, d: &mut Dict, depth: usize) {
        let keys: Vec<Vec<u8>> =
            d.iter().filter(|(_, v)| matches!(v, Object::Stream(_) | Object::Dict(_) | Object::Array(_))).map(|(k, _)| k.clone()).collect();
        for k in keys {
            if let Some(v) = d.get_mut(&k) {
                walk(doc, v, depth);
            }
        }
    }
    walk_dict(doc, d, 0);
}

/// Format a font size for `Tf`: like [`n`] from 1 up, but a smaller size keeps six significant
/// digits, so one that `/UserUnit` made tiny (1 pt on a page whose unit is 4096 is 0.000244 user
/// units) is not rounded to 0, which readers take as "no size".
fn size_n(v: f64) -> String {
    if !v.is_finite() || v >= 1.0 {
        return n(v);
    }
    if v <= 0.0 {
        return n(0.0);
    }
    // At most 12 decimals keeps six digits down to sizes of 1e-7, far below any page's 1 pt.
    let decimals = (5 - v.log10().floor() as i64).clamp(3, 12) as usize;
    let s = format!("{v:.decimals$}");
    s.trim_end_matches('0').trim_end_matches('.').into()
}

/// Format a number for content streams (up to three decimals).
fn n(v: f64) -> String {
    let s = format!("{:.3}", if v.abs() < 5e-4 { 0.0 } else { v });
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(width: f64) -> GlyphOutline {
        GlyphOutline { contours: vec![vec![[0.0, -0.4], [width, -0.4], [width, 1.1], [0.0, 1.1]]], width, bbox: [0.0, -0.4, width, 1.1] }
    }

    fn cluster(text: &str, id: u32) -> ShapedCluster {
        ShapedCluster { script: ShapedScript::Thai, glyphs: vec![(id, [0.0, 0.0])], advance: 0.5, text: text.into() }
    }

    #[test]
    fn appearance_fonts_keep_their_streams_until_stored_then_refer_to_them() {
        let clusters = [cluster("น้ำ", 1), cluster("ก", 2), cluster("น้ำ", 1)];
        let mut fonts = Dict::new();
        let made = ShapedFonts::new(&clusters, |_, _| Ok(boxed(0.5)), &Dict::new(), &mut fonts, "PCTh", &mut |o| o).unwrap();
        assert_eq!(made.code(&clusters[0]), Some(("PCTh1", 1)));
        assert_eq!(made.code(&clusters[1]), Some(("PCTh1", 2)), "a repeated cluster is one glyph");
        let mut line = Vec::new();
        let pieces = [Piece::Latin("a".into()), Piece::Shaped(clusters[..1].to_vec()), Piece::Latin("b".into())];
        made.show_line(&mut line, &pieces, 0.0, 0.0, 10.0, "Helv", |s| s.as_bytes().to_vec(), |_| 1.0, &mut None);
        let shown = String::from_utf8_lossy(&line).into_owned();
        assert_eq!(shown, "1 0 0 1 0 0 Tm (a) Tj\n/PCTh1 10 Tf 1 0 0 1 1 0 Tm (\u{1}) Tj\n/Helv 10 Tf 1 0 0 1 6 0 Tm (b) Tj\n");
        let mut out = Vec::new();
        let mut current = None;
        let pen = made.show(&mut out, &clusters, 10.0, 20.0, 10.0, 0.0, 0.0, &mut current);
        assert_eq!(pen, 25.0);
        assert_eq!(String::from_utf8_lossy(&out).matches(" Tf").count(), 1, "one font selection for one font");
        let mut doc = Document::new_empty();
        let mut res = Dict::new();
        res.set(b"Font".to_vec(), Object::Dict(fonts));
        store_streams(&mut doc, &mut res);
        let font = res.get(b"Font").and_then(Object::as_dict).and_then(|f| f.get(b"PCTh1")).and_then(Object::as_dict).unwrap();
        assert!(matches!(font.get(b"ToUnicode"), Some(Object::Ref(_))));
        let procs = font.get(b"CharProcs").and_then(Object::as_dict).unwrap();
        assert!(procs.iter().count() == 2 && procs.iter().all(|(_, v)| matches!(v, Object::Ref(_))));
    }

    /// A size `/UserUnit` made tiny (1 pt on a page whose unit is 4096) is kept by both font
    /// selections of a mixed Thai and Latin line, not rounded to 0 ("no size" to readers).
    #[test]
    fn a_tiny_size_survives_the_font_switches_of_a_mixed_line() {
        let clusters = [cluster("ก", 2)];
        let mut fonts = Dict::new();
        let made = ShapedFonts::new(&clusters, |_, _| Ok(boxed(0.5)), &Dict::new(), &mut fonts, "PCTh", &mut |o| o).unwrap();
        let size = 1.0 / 4096.0;
        let mut line = Vec::new();
        let pieces = [Piece::Latin("a".into()), Piece::Shaped(clusters.to_vec()), Piece::Latin("b".into())];
        made.show_line(&mut line, &pieces, 0.0, 0.0, size, "Helv", |s| s.as_bytes().to_vec(), |_| 0.0, &mut None);
        let shown = String::from_utf8_lossy(&line).into_owned();
        assert_eq!(shown.matches(" Tf").count(), 2, "{shown}");
        assert!(!shown.contains(" 0 Tf"), "{shown}");
        assert!(shown.contains("/PCTh1 0.000244141 Tf") && shown.contains("/Helv 0.000244141 Tf"), "{shown}");
    }

    #[test]
    fn a_missing_glyph_names_its_cluster_and_writes_nothing() {
        let clusters = [cluster("ก", 2)];
        let mut fonts = Dict::new();
        let mut stored = 0;
        let made = ShapedFonts::new(&clusters, |_, _| Err(GlyphError::Missing), &Dict::new(), &mut fonts, "PCTh", &mut |o| {
            stored += 1;
            o
        });
        assert!(matches!(made, Err((GlyphError::Missing, c)) if c.text == "ก"));
        assert_eq!((stored, fonts.iter().count()), (0, 0));
    }

    /// #6822: Greek, and the Latin and Cyrillic letters WinAnsiEncoding lacks, are shaped with the
    /// bundled Inter face, which every build has; what WinAnsi holds stays the standard font's.
    #[test]
    fn letters_the_standard_fonts_lack_are_shaped_with_the_bundled_face() {
        assert!(latin_fallback('Γ') && latin_fallback('ř') && latin_fallback('ж'));
        assert!(!latin_fallback('é') && !latin_fallback('a') && !latin_fallback('\n') && !latin_fallback('北') && !latin_fallback('ก'));
        // Text WinAnsi holds is one piece for the standard font, measured by it.
        assert_eq!(fallback_pieces("Café (±)", false, true, false, None).unwrap(), [Piece::Latin("Café (±)".into())]);
        assert_eq!(fallback_width("Café", 10.0, false, true, false, None, |s, size| s.chars().count() as f64 * size), 40.0);
        // Greek words, with the standard font's space between them.
        let pieces = fallback_pieces("Γειά σου", false, true, false, None).unwrap();
        assert!(
            matches!(&pieces[..], [Piece::Shaped(a), Piece::Latin(sp), Piece::Shaped(b)] if sp == " " && a.len() == 4 && b.len() == 3),
            "{pieces:?}"
        );
        let text: String = clusters([pieces.as_slice()]).map(|c| c.text.as_str()).collect();
        assert_eq!(text, "Γειάσου", "each character copies once");
        assert!(clusters([pieces.as_slice()]).all(|c| c.script == ShapedScript::Latin && c.advance > 0.0));
        assert!(fallback_width("Γειά", 10.0, false, true, false, None, |_, _| 0.0) > 0.0);
        // Mixed: the Latin stays the standard font's.
        let mixed = fallback_pieces("Name: Γειά ok", false, true, false, None).unwrap();
        assert!(matches!(&mixed[..], [Piece::Latin(a), Piece::Shaped(_), Piece::Latin(b)] if a == "Name: " && b == " ok"), "{mixed:?}");
        // A combining accent the standard font lacks takes its letter with it.
        let accent = fallback_pieces("Cafe\u{301}!", false, true, false, None).unwrap();
        assert!(
            matches!(&accent[..], [Piece::Latin(a), Piece::Shaped(c), Piece::Latin(b)] if a == "Caf" && b == "!" && c.iter().map(|c| c.text.as_str()).collect::<String>() == "e\u{301}"),
            "{accent:?}"
        );
        // Without `latin`, nothing changes.
        assert_eq!(fallback_pieces("Γειά", false, false, false, None).unwrap(), [Piece::Latin("Γειά".into())]);
        // The fonts are built under PCLa names, and a character no face here has stays `?`.
        let mut fonts = Dict::new();
        let (lines, shaped) = fallback_appearance_lines(&["Γειά 北".to_string()], false, true, false, &mut fonts, None);
        assert!(fonts.iter().any(|(k, _)| k.starts_with(b"PCLa")));
        assert!(matches!(&lines[0][..], [Piece::Shaped(c), Piece::Latin(rest)] if shaped.code(&c[0]).is_some() && rest == " 北"), "{lines:?}");
        assert_eq!(first_undrawable_in_line(" 北"), Some('北'));
    }

    #[test]
    fn cjk_type3_fallback_appearance_uses_pccj_with_to_unicode() {
        if crate::document_cjk_font().is_none() {
            assert!(!cjk_fallback('张'));
            assert_eq!(fallback_pieces("Name: 张三", false, false, true, None).unwrap(), [Piece::Latin("Name: 张三".into())]);
            assert!(cjk_refusal("张三").is_some_and(|m| m.contains("CRAFT_FONTS_DIR")));
            return;
        }
        assert!(cjk_fallback('张') && cjk_fallback('令') && !cjk_fallback('a'));
        assert!(fallback_width("张三", 10.0, false, false, true, None, |_, _| 0.0) > 0.0);

        let mut fonts = Dict::new();
        let (lines, shaped) = fallback_appearance_lines(&["Name: 张三".to_string()], false, false, true, &mut fonts, None);
        assert!(fonts.iter().any(|(name, _)| name.starts_with(b"PCCj")), "{fonts:?}");
        assert!(matches!(&lines[0][..], [Piece::Latin(prefix), Piece::Shaped(cjk)] if prefix == "Name: " && cjk.len() == 2));
        let Piece::Shaped(cjk) = &lines[0][1] else { panic!("{lines:?}") };
        assert!(cjk.iter().all(|c| c.script == ShapedScript::Cjk && c.advance > 0.0 && shaped.code(c).is_some()));

        let mut doc = Document::new_empty();
        let mut res = Dict::new();
        res.set(b"Font".to_vec(), Object::Dict(fonts));
        store_streams(&mut doc, &mut res);
        let font = res.get(b"Font").and_then(Object::as_dict).and_then(|f| f.get(b"PCCj1")).and_then(Object::as_dict).unwrap();
        assert_eq!(font.name(b"Subtype"), Some(&b"Type3"[..]));
        let Object::Stream(cmap) = &*doc.get(font.reference(b"ToUnicode").unwrap()) else { panic!("ToUnicode is a stream object") };
        let cmap = String::from_utf8_lossy(&cmap.decoded().unwrap()).into_owned();
        assert!(cmap.contains("<5F20>") && cmap.contains("<4E09>"), "{cmap}");
        let procs = font.get(b"CharProcs").and_then(Object::as_dict).unwrap();
        assert!(procs.iter().count() == 2 && procs.iter().all(|(_, v)| matches!(v, Object::Ref(_))));

        // A wide character the CJK face lacks (Hangul) stays with the standard font rather than
        // dropping the shaped CJK beside it.
        if !crate::cjk_has('한') {
            let mixed = fallback_pieces("张三 한글", false, false, true, None).unwrap();
            assert!(matches!(&mixed[..], [Piece::Shaped(cjk), Piece::Latin(rest)] if cjk.len() == 2 && rest == " 한글"), "{mixed:?}");
        }
    }

    #[test]
    fn cjk_gate_without_cjk_flag_leaves_runs_with_the_standard_font() {
        if crate::document_cjk_font().is_none() {
            return;
        }
        let gate = |c: char| c == '三';
        assert_eq!(fallback_pieces("三", false, false, false, Some(&gate)).unwrap(), [Piece::Latin("三".into())]);
    }

    #[test]
    fn cjk_gate_shapes_only_characters_it_selects() {
        if crate::document_cjk_font().is_none() {
            return;
        }
        let only_missing = |c: char| c == '三';
        let pieces = fallback_pieces("张三", false, false, true, Some(&only_missing)).unwrap();
        assert!(
            matches!(&pieces[..], [Piece::Latin(prefix), Piece::Shaped(run)] if prefix == "张" && run.len() == 1 && run[0].text == "三"),
            "{pieces:?}"
        );
    }

    #[test]
    fn freetext_appearance_lines_draw_cjk_with_pccj() {
        if crate::document_cjk_font().is_none() {
            assert!(!cjk_fallback('我'));
            assert_eq!(appearance_first_undrawable("ok\n我"), Some('我'));
            assert_eq!(appearance_width("我", 10.0, |s, size| s.chars().count() as f64 * size), 10.0);
            return;
        }
        assert_eq!(appearance_first_undrawable("我测试一下，你好！\nOK 123"), None);
        assert_eq!(appearance_first_undrawable("你好 ☺"), Some('☺'));
        assert!(appearance_width("我测试", 10.0, |_, _| 0.0) > 20.0);
        assert!(appearance_reach("我测试").is_some());
        let mut fonts = Dict::new();
        let (lines, shaped) = appearance_lines(&["Hi 我 12".to_string()], &mut fonts);
        assert!(fonts.iter().any(|(k, _)| k.starts_with(b"PCCj")), "{fonts:?}");
        assert!(
            matches!(&lines[0][..], [Piece::Latin(a), Piece::Shaped(c), Piece::Latin(b)] if a == "Hi " && b == " 12" && shaped.code(&c[0]).is_some()),
            "{lines:?}"
        );
    }

    #[test]
    fn thai_runs_are_shaped_and_the_rest_left_to_the_standard_font() {
        assert_eq!(thai_pieces("Hello").unwrap(), [Piece::Latin("Hello".into())]);
        assert!(joins_previous('\u{0E49}') && joins_previous('\u{0E33}') && !joins_previous('ก') && !joins_previous('a'));
        assert_eq!((first_undrawable("Café\nпривет"), thai_refusal("Café"), thai_reach("Hg")), (Some('п'), None, None));
        if crate::document_thai_font().is_none() {
            assert_eq!(thai_pieces("น้ำ 1"), Err(GlyphError::NoFont));
            assert!(thai_message(GlyphError::NoFont, "").contains("this build has none"));
            assert_eq!(thai_width("น้ำ", 10.0, |s, size| s.chars().count() as f64 * size), 30.0, "measured by the standard font");
            assert_eq!(first_undrawable("ok\nชื่อ น้ำ"), Some('ช'));
            assert!(thai_refusal("ok\nน้ำ").is_some_and(|m| m.contains("CRAFT_FONTS_DIR")));
            return;
        }
        assert_eq!((first_undrawable("ชื่อ: น้ำ\nOK"), thai_refusal("ชื่อ: น้ำ")), (None, None));
        assert_eq!(first_undrawable("น้ำ ☃"), Some('☃'));
        // Stacked marks reach above the em box's 0.9, a descender below its 0.3.
        let [_, top] = thai_reach("น้ำ").unwrap();
        let [bottom, _] = thai_reach("ฎู").unwrap();
        assert!(top > 0.95 && bottom < -0.35, "{top} {bottom}");
        let pieces = thai_pieces("ชื่อ: บุญฤทธิ์ 12").unwrap();
        assert!(matches!(&pieces[..], [Piece::Shaped(_), Piece::Latin(a), Piece::Shaped(_), Piece::Latin(b)] if a == ": " && b == " 12"));
        let text: String = clusters([pieces.as_slice()]).map(|c| c.text.as_str()).collect();
        assert_eq!(text, "ชื่อบุญฤทธิ์");
        assert!(thai_width("น้ำ", 10.0, |_, _| 0.0) > 0.0);
    }

    /// #10396: a Thai run measured again is not shaped again, and measures the same as `thai_pieces` and `pieces_width`
    /// give, at any size.
    #[test]
    fn a_thai_run_measured_again_is_not_shaped_again() {
        let latin = |s: &str, size: f64| s.chars().count() as f64 * size * 0.5;
        let text = "ชื่อ: บุญฤทธิ์ 12";
        let shaped = || SHAPED_FOR_WIDTH.with(std::cell::Cell::get);
        let first = thai_width(text, 10.0, latin);
        let after_first = shaped();
        for size in [10.0, 7.5, 31.0] {
            let expected = match thai_pieces(text) {
                Ok(pieces) => pieces_width(&pieces, size, 0.0, latin),
                Err(_) => latin(text, size),
            };
            assert_eq!(thai_width(text, size, latin).to_bits(), expected.to_bits(), "at {size}");
        }
        assert_eq!(shaped(), after_first, "the runs were shaped once, by the first measuring");
        assert_eq!(thai_width(text, 10.0, latin).to_bits(), first.to_bits());
    }
}
