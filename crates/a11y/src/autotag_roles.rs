//! Heading roles for auto-tagged text objects, from the size and weight of the text each shows.
//!
//! The body style is the size (to the half point) carrying the most characters in the document,
//! and whether most of those characters are bold. A text object is a heading when it shows at most
//! three lines and 200 characters, including a letter, and is either 15% larger than the body or,
//! where the body is not bold, bold at no less than 90% of the body size on at most two lines.
//! Levels rank the heading styles (size, then bold) over the whole document, largest first, capped
//! at 6, and never skip a level after the heading before (the `heading-nesting` check).
//!
//! Text in table cells is no evidence of the body style. Where a document has at most
//! [`MAX_CHARS`] characters outside its tables, that text need not hold any body text, so it is
//! compared with the cells' style too.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pdfcraft_content::{Matrix, Op};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_fonts::pdf::Metrics;

/// A line this much larger than body text reads as a heading.
pub(crate) const HEADING_SIZE_RATIO: f64 = 1.15;
/// Bold text this much of the body size or more can be a heading by weight.
const WEIGHT_SIZE_RATIO: f64 = 0.9;
/// With little text outside the tables, text this much larger than their cells is a heading.
const CELL_SIZE_RATIO: f64 = 1.35;
const MAX_LINES: usize = 3;
const MAX_WEIGHT_LINES: usize = 2;
const MAX_CHARS: usize = 200;
/// Saved graphics states followed; deeper `q` nesting keeps the current state.
const MAX_SAVED: usize = 64;
/// Distinct fonts measured per document; text in any further font counts as unstyled.
const MAX_FONTS: usize = 256;
/// Shown strings this many font sizes apart or more on one line are separate words.
pub(crate) const WORD_GAP_EM: f64 = 0.2;
/// Text raised or lowered by at most this many of its object's font sizes is a superscript or
/// subscript on the line, not text placed elsewhere.
const MAX_RISE_EM: f64 = 0.7;
/// Text larger than this, in user space units, is not measured.
const MAX_SIZE: f64 = 1e6;
/// Characters of an object's text kept for finding running headers and footers; longer text is
/// body text.
pub(crate) const MAX_KEPT_CHARS: usize = 256;

/// What one text object shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Evidence {
    /// The size, in user space, carrying the most of the object's characters.
    pub size: f64,
    /// Most of the object's characters are in a bold font.
    pub bold: bool,
    pub lines: usize,
    /// Characters shown, whitespace excluded.
    pub chars: usize,
    pub letters: bool,
    /// The text shown, at most [`MAX_KEPT_CHARS`] characters, with a space at each line move and
    /// where a gap of [`WORD_GAP_EM`] font sizes separates two shown strings.
    pub text: String,
    /// `[x0, y0, x1, y1]` in user space around each shown string's run from its origin to where
    /// it advances to, and from its baseline to one font size above. `None` when any of it is in
    /// glyphs whose widths the font does not declare ([`Metrics::width_declared`]) or that have no
    /// Unicode mapping, or in a font that writes vertically.
    pub extent: Option<[f64; 4]>,
    /// `[x0, y0, x1, y1]` in user space: the left and right ends of the text's advance and the
    /// lowest and highest baseline. `None` unless all of it runs left to right along the x axis
    /// in glyphs whose widths the font declares ([`Metrics::width_declared`]) and that have a
    /// Unicode mapping, in a font that writes horizontally. The baseline is the line's: text
    /// raised or lowered by up to [`MAX_RISE_EM`] font sizes is on it, and further has no place.
    pub place: Option<[f64; 4]>,
    /// Some of it is in glyphs without a Unicode mapping, or in a font past [`MAX_FONTS`]: it
    /// paints, but what it says is not known.
    pub unmapped: bool,
    /// Some of it is at a size past [`MAX_SIZE`]: it paints, but is neither read nor measured.
    pub oversized: bool,
}

impl Evidence {
    /// Whether the object paints text, known or not.
    pub(crate) fn paints(&self) -> bool {
        self.chars > 0 || self.unmapped || self.oversized
    }
}

/// The structure type for each text object, in document order: `H1`–`H6` or `P`.
pub(crate) fn roles(objects: &[Evidence]) -> Vec<&'static str> {
    roles_beside(objects, &[])
}

/// [`roles`] for the text objects outside a document's tables, whose cells are `cells`.
pub(crate) fn roles_beside(objects: &[Evidence], cells: &[Evidence]) -> Vec<&'static str> {
    const HEADINGS: [&str; 6] = ["H1", "H2", "H3", "H4", "H5", "H6"];
    let Some((body, body_bold)) = body_style(objects) else { return vec!["P"; objects.len()] };
    let little = objects.iter().fold(0usize, |n, e| n.saturating_add(e.chars)) <= MAX_CHARS;
    let cell_style = body_style(cells).filter(|_| little);
    // A style is compared with the tables' cells only when no text set in it reads as a sentence or a
    // paragraph, so that no line of an introduction becomes a heading.
    let style = |e: &Evidence| (half_points(e.size), e.bold);
    let running: HashSet<(i64, bool)> = objects.iter().filter(|e| e.chars > 0 && !title_like(e)).map(style).collect();
    let candidate = |e: &Evidence| {
        let fits = e.lines >= 1 && e.lines <= MAX_LINES && e.chars <= MAX_CHARS && e.letters;
        let by_size = e.size >= body * HEADING_SIZE_RATIO;
        let by_weight = e.bold && !body_bold && e.lines <= MAX_WEIGHT_LINES && e.size >= body * WEIGHT_SIZE_RATIO;
        let over_cells = cell_style.filter(|_| !running.contains(&style(e))).is_some_and(|(cell, cell_bold)| {
            let by_weight = e.bold && !cell_bold && e.lines <= MAX_WEIGHT_LINES && e.size >= cell * WEIGHT_SIZE_RATIO;
            e.size >= cell * CELL_SIZE_RATIO || by_weight
        });
        fits && (by_size || by_weight || over_cells)
    };
    let mut styles: Vec<(i64, bool)> = objects.iter().filter(|e| candidate(e)).map(style).collect();
    styles.sort_by(|a, b| b.cmp(a));
    styles.dedup();
    let ranks: HashMap<(i64, bool), usize> = styles.into_iter().enumerate().map(|(rank, style)| (style, rank)).collect();
    let mut previous = 0usize;
    objects
        .iter()
        .map(|e| {
            if !candidate(e) {
                return "P";
            }
            let rank = ranks.get(&style(e)).copied().unwrap_or(0);
            let level = rank.saturating_add(1).min(previous.saturating_add(1)).min(HEADINGS.len());
            previous = level;
            HEADINGS.get(level.saturating_sub(1)).copied().unwrap_or("P")
        })
        .collect()
}

/// Whether an object's text could be a title: one or two lines that do not end as a sentence does.
/// A colon, semicolon or comma ends one too: it leads into the table.
fn title_like(e: &Evidence) -> bool {
    const ENDS: &str = ".?!:;,\u{2026}\u{3002}\u{FF0E}\u{FF01}\u{FF1F}\u{FF1A}\u{FF1B}\u{FF0C}\u{3001}\u{61F}\u{6D4}\u{964}";
    let text = e.text.trim_end_matches(|c: char| c.is_whitespace() || ")]\"'\u{2019}\u{201D}\u{300D}\u{FF09}".contains(c));
    e.lines <= MAX_WEIGHT_LINES && !text.ends_with(|c: char| ENDS.contains(c))
}

fn half_points(size: f64) -> i64 {
    // Sizes are finite and bounded by `evidence`; `as` saturates in any case.
    (size * 2.0).round() as i64
}

/// The body text size: the size carrying the most characters.
pub(crate) fn body_size<'a>(objects: impl IntoIterator<Item = &'a Evidence>) -> Option<f64> {
    body_style(objects).map(|(size, _)| size)
}

/// The size carrying the most characters, and whether most of them are bold.
fn body_style<'a>(objects: impl IntoIterator<Item = &'a Evidence>) -> Option<(f64, bool)> {
    let mut by_size: HashMap<i64, (usize, usize)> = HashMap::new();
    for e in objects.into_iter().filter(|e| e.chars > 0) {
        let entry = by_size.entry(half_points(e.size)).or_default();
        entry.0 = entry.0.saturating_add(e.chars);
        if e.bold {
            entry.1 = entry.1.saturating_add(e.chars);
        }
    }
    let (size, (chars, bold)) = by_size.into_iter().filter(|&(s, _)| s > 0).max_by_key(|&(s, (n, _))| (n, s))?;
    Some((size as f64 / 2.0, bold.saturating_mul(2) > chars))
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    tm: Matrix,
    tlm: Matrix,
    size: f64,
    leading: f64,
    /// `Ts`, in unscaled text space units.
    rise: f64,
    /// `Tc`, `Tw` and `Tz` / 100.
    spacing: [f64; 3],
    /// Text render mode 3 or 7: shown text that paints nothing, such as an OCR layer or a
    /// clip-only object.
    invisible: bool,
    metrics: Option<Rc<Metrics>>,
    /// The font writes vertically, which the extents do not measure.
    vertical: bool,
}

/// Font metrics for a whole document, measured once per font object and capped at
/// [`MAX_FONTS`].
#[derive(Default)]
pub(crate) struct Fonts {
    by_ref: HashMap<ObjRef, Option<Rc<Metrics>>>,
    measured: usize,
}

impl Fonts {
    fn get(&mut self, doc: &Document, font: &Object) -> Option<Rc<Metrics>> {
        let key = match font {
            Object::Ref(r) => Some(*r),
            _ => None,
        };
        if let Some(found) = key.and_then(|r| self.by_ref.get(&r)) {
            return found.clone();
        }
        if self.measured >= MAX_FONTS {
            return None;
        }
        self.measured = self.measured.saturating_add(1);
        let metrics = doc.resolve(font).as_dict().map(|d| Rc::new(Metrics::from_dict(doc, d)));
        if let Some(r) = key {
            self.by_ref.insert(r, metrics.clone());
        }
        metrics
    }
}

#[derive(Default)]
struct Shown {
    by_size: HashMap<i64, (usize, usize)>,
    lines: usize,
    shown: bool,
    moved: bool,
    letters: bool,
    text: String,
    kept: usize,
    extent: Option<[f64; 4]>,
    /// Text shown whose run is not known: in glyphs without a declared width or a Unicode mapping,
    /// in a vertical font, or out of range.
    unbounded: bool,
    place: Option<[f64; 4]>,
    /// Text shown other than left to right along the x axis, in glyphs without a declared width
    /// or a Unicode mapping, or in a vertical font.
    unplaced: bool,
    unmapped: bool,
    oversized: bool,
    /// The furthest any placed text is raised or lowered, in user space.
    rise: f64,
    /// The largest size text is shown at, in user space.
    largest: f64,
    /// Where the last shown string advanced to, in user space.
    end: Option<(f64, f64)>,
}

impl Shown {
    fn show(&mut self, state: &State, bytes: &[u8]) {
        let [a, b, c, d, e, f] = state.tm.then(&state.ctm).0;
        let size = (state.size * c.hypot(d)).abs();
        // Text of no size draws nothing, whatever its font, so it is not text the object shows.
        if size <= 0.0 {
            return;
        }
        // A vertical font's glyphs advance down the page, invisible or not, so the text after
        // them is placed where the extents do not follow.
        self.unbounded |= state.vertical;
        self.unplaced |= state.vertical;
        let Some(metrics) = state.metrics.as_ref().filter(|_| !state.invisible) else {
            self.unbounded |= state.metrics.is_none();
            self.unplaced |= state.metrics.is_none();
            // Text in a font past the measuring cap still paints: what it says is not known.
            self.unmapped |= state.metrics.is_none() && !state.invisible && !bytes.is_empty();
            return;
        };
        // Codes without a Unicode mapping still paint glyphs: the text's extent is not known.
        let unmapped = metrics.codes(bytes).iter().any(|&(code, _)| metrics.text_of(code).is_none());
        self.unbounded |= unmapped;
        self.unplaced |= unmapped;
        self.unmapped |= unmapped;
        let text = metrics.decode(bytes);
        let chars = text.chars().filter(|c| !c.is_whitespace()).count();
        if chars == 0 {
            return;
        }
        self.letters |= text.chars().any(char::is_alphabetic);
        if !self.shown {
            (self.shown, self.lines) = (true, 1);
        } else if self.moved {
            self.lines = self.lines.saturating_add(1);
            self.keep(" ");
        }
        self.moved = false;
        if !size.is_finite() || size > MAX_SIZE {
            (self.oversized, self.unbounded, self.unplaced) = (true, true, true);
            return;
        }
        self.largest = self.largest.max(size);
        // The gap, along the line, since the string before: a producer may space words by moving.
        let along = a.hypot(b);
        let gap = self.end.map_or(0.0, |(x, y)| ((e - x) * a + (f - y) * b) / along);
        if gap >= WORD_GAP_EM * size && !self.text.ends_with(' ') && !text.starts_with(' ') {
            self.keep(" ");
        }
        self.keep(&text);
        let run = advance(state, metrics, bytes);
        self.unbounded |= !run.declared;
        let end = e + run.width * a;
        self.end = Some((end, f + run.width * b));
        // A negative `Tz` mirrors the glyphs and runs the text right to left, and a negative font
        // size turns it upside down as well.
        let level = state.size > 0.0 && a > 0.0 && d > 0.0 && b.abs() <= a * 1e-3 && c.abs() <= d * 1e-3 && state.spacing[2] > 0.0;
        if level && run.declared && state.rise.is_finite() && end.is_finite() && f.is_finite() {
            let [x0, y0, x1, y1] = self.place.unwrap_or([e, f, e, f]);
            self.place = Some([x0.min(e).min(end), y0.min(f), x1.max(e).max(end), y1.max(f)]);
            self.rise = self.rise.max((state.rise * d).abs());
        } else {
            self.unplaced = true;
        }
        let (low, high) = (state.rise, state.rise + state.size);
        for along in run.span {
            let (x, y) = (e + along * a, f + along * b);
            self.reach(x + low * c, y + low * d);
            self.reach(x + high * c, y + high * d);
        }
        let entry = self.by_size.entry(half_points(size)).or_default();
        entry.0 = entry.0.saturating_add(chars);
        if metrics.bold {
            entry.1 = entry.1.saturating_add(chars);
        }
    }

    fn keep(&mut self, text: &str) {
        for ch in text.chars().take(MAX_KEPT_CHARS.saturating_sub(self.kept)) {
            self.text.push(ch);
            self.kept = self.kept.saturating_add(1);
        }
    }

    fn reach(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            self.unbounded = true;
            return;
        }
        let [x0, y0, x1, y1] = self.extent.unwrap_or([x, y, x, y]);
        self.extent = Some([x0.min(x), y0.min(y), x1.max(x), y1.max(y)]);
    }

    /// A line move counts once text is shown after it, so blank lines and trailing moves do not.
    fn new_line(&mut self) {
        self.moved = self.shown;
    }

    fn finish(self) -> Evidence {
        let raised = self.rise > MAX_RISE_EM * self.largest;
        let chars = self.by_size.values().fold(0usize, |n, v| n.saturating_add(v.0));
        let Some((size, (count, bold))) = self.by_size.into_iter().max_by_key(|&(s, (n, _))| (n, s)) else {
            return Evidence { unmapped: self.unmapped, oversized: self.oversized, ..Evidence::default() };
        };
        Evidence {
            size: size as f64 / 2.0,
            bold: bold.saturating_mul(2) > count,
            lines: self.lines,
            chars,
            letters: self.letters,
            text: self.text,
            extent: self.extent.filter(|_| !self.unbounded),
            place: self.place.filter(|_| !self.unplaced && !raised),
            unmapped: self.unmapped,
            oversized: self.oversized,
        }
    }
}

/// How far a string's glyphs move and reach along the text line, in unscaled text space (§9.4.4).
struct Run {
    /// The advance past the string.
    width: f64,
    /// The lowest and highest points any glyph or the advance reaches: negative spacing can
    /// pull glyphs back over each other, so the ends of the run alone do not bound them.
    /// Non-finite when the spacing or size is.
    span: [f64; 2],
    /// Whether the font declares every glyph's width.
    declared: bool,
}

fn advance(state: &State, metrics: &Metrics, bytes: &[u8]) -> Run {
    let [char_spacing, word_spacing, scale] = state.spacing;
    let (mut at, mut low, mut high, mut declared) = (0.0f64, 0.0f64, 0.0f64, true);
    for (code, len) in metrics.codes(bytes) {
        let glyph = metrics.width(code) * state.size;
        (low, high) = (low.min(at).min(at + glyph), high.max(at).max(at + glyph));
        let word = if metrics.is_space(code, len) { word_spacing } else { 0.0 };
        at += glyph + char_spacing + word;
        declared &= metrics.width_declared(code);
    }
    // `min` and `max` drop a NaN, but once `at` is not finite it stays so: pass it on instead.
    let span = if at.is_finite() { [low.min(at), high.max(at)] } else { [at, at] };
    Run { width: at * scale, span: span.map(|v| v * scale), declared }
}

/// Whether `font` writes vertically: a Type 0 font whose `/Encoding` is a predefined CMap name
/// ending in `-V`, or an embedded CMap whose `/WMode` is 1 (§9.7.5).
fn vertical(doc: &Document, font: &Object) -> bool {
    let font = doc.resolve(font);
    let Some(font) = font.as_dict() else { return false };
    if font.get(b"Subtype").map(|s| doc.resolve(s)).as_deref().and_then(Object::as_name) != Some(b"Type0".as_slice()) {
        return false;
    }
    match font.get(b"Encoding").map(|e| doc.resolve(e)).as_deref() {
        Some(Object::Name(n)) => n.ends_with(b"-V"),
        Some(Object::Stream(s)) => s.dict.int(b"WMode") == Some(1),
        _ => false,
    }
}

/// Shows `bytes` in `object`, if any, then moves the text matrix past them.
fn show(state: &mut State, object: Option<&mut Shown>, bytes: &[u8]) {
    if let Some(o) = object {
        o.show(state, bytes);
    }
    let moved = state.metrics.as_ref().map_or(0.0, |m| advance(state, m, bytes).width);
    state.tm = Matrix::translate(moved, 0.0).then(&state.tm);
}

/// The text state and text-showing operators other than `Tf`.
fn text_op(state: &mut State, object: Option<&mut Shown>, op: &Op) {
    match op.op.as_slice() {
        b"TL" => state.leading = op.num(0).unwrap_or(state.leading),
        b"Ts" => state.rise = op.num(0).unwrap_or(state.rise),
        b"Tr" => state.invisible = matches!(op.num(0), Some(m) if m == 3.0 || m == 7.0),
        b"Tc" => state.spacing[0] = op.num(0).unwrap_or(state.spacing[0]),
        b"Tw" => state.spacing[1] = op.num(0).unwrap_or(state.spacing[1]),
        b"Tz" => state.spacing[2] = op.num(0).map_or(state.spacing[2], |z| z / 100.0),
        b"Td" | b"TD" => {
            if let Some([x, y]) = op.nums::<2>() {
                if op.op == b"TD" {
                    state.leading = -y;
                }
                state.tlm = Matrix::translate(x, y).then(&state.tlm);
                state.tm = state.tlm;
                if y != 0.0
                    && let Some(o) = object
                {
                    o.new_line();
                }
            }
        }
        b"Tm" => {
            if let Some(m) = op.nums::<6>() {
                let moved = m[5] != state.tlm.0[5];
                (state.tm, state.tlm) = (Matrix(m), Matrix(m));
                if moved && let Some(o) = object {
                    o.new_line();
                }
            }
        }
        b"T*" | b"'" | b"\"" => {
            if op.op == b"\""
                && let (Some(word), Some(char)) = (op.num(0), op.num(1))
            {
                state.spacing = [char, word, state.spacing[2]];
            }
            state.tlm = Matrix::translate(0.0, -state.leading).then(&state.tlm);
            state.tm = state.tlm;
            let mut object = object;
            if let Some(o) = object.as_deref_mut() {
                o.new_line();
            }
            if op.op != b"T*"
                && let Some(Object::String(s)) = op.operands.last()
            {
                show(state, object, &s.bytes);
            }
        }
        b"Tj" => {
            if let Some(Object::String(s)) = op.operands.first() {
                show(state, object, &s.bytes);
            }
        }
        b"TJ" => {
            if let Some(Object::Array(items)) = op.operands.first() {
                let mut object = object;
                for item in items {
                    match item {
                        Object::String(s) => show(state, object.as_deref_mut(), &s.bytes),
                        other => {
                            let n = other.as_f64().unwrap_or(0.0);
                            let moved = -n / 1000.0 * state.size * state.spacing[2];
                            state.tm = Matrix::translate(moved, 0.0).then(&state.tm);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// The evidence for each `(BT, ET)` operator span of a page, in order. `resources` is the page's
/// `/Font` resource dictionary; `fonts` is shared by the document's pages.
pub(crate) fn evidence(doc: &Document, fonts: &mut Fonts, resources: &Dict, ops: &[Op], spans: &[(usize, usize)]) -> Vec<Evidence> {
    let mut by_name: HashMap<Vec<u8>, (Option<Rc<Metrics>>, bool)> = HashMap::new();
    let mut state = State {
        ctm: Matrix::IDENTITY,
        tm: Matrix::IDENTITY,
        tlm: Matrix::IDENTITY,
        size: 0.0,
        leading: 0.0,
        rise: 0.0,
        spacing: [0.0, 0.0, 1.0],
        invisible: false,
        metrics: None,
        vertical: false,
    };
    let (mut saved, mut unsaved) = (Vec::new(), 0usize);
    let mut out = Vec::with_capacity(spans.len());
    let mut spans = spans.iter().peekable();
    let mut current: Option<(usize, Shown)> = None;
    for (at, op) in ops.iter().enumerate() {
        if current.is_none() && spans.peek().is_some_and(|s| s.0 == at) {
            current = spans.next().map(|s| (s.1, Shown::default()));
        }
        let object = current.as_mut().map(|c| &mut c.1);
        match op.op.as_slice() {
            b"q" if saved.len() < MAX_SAVED => saved.push(state.clone()),
            b"q" => unsaved = unsaved.saturating_add(1),
            b"Q" if unsaved > 0 => unsaved -= 1,
            b"Q" => {
                if let Some(s) = saved.pop() {
                    state = s;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    state.ctm = Matrix(m).then(&state.ctm);
                }
            }
            b"BT" => (state.tm, state.tlm) = (Matrix::IDENTITY, Matrix::IDENTITY),
            b"Tf" => {
                state.size = op.num(1).unwrap_or(state.size);
                (state.metrics, state.vertical) = op.name(0).map_or((None, false), |name| {
                    let font = || resources.get(name);
                    by_name
                        .entry(name.to_vec())
                        .or_insert_with(|| (font().and_then(|f| fonts.get(doc, f)), font().is_some_and(|f| vertical(doc, f))))
                        .clone()
                });
            }
            _ => text_op(&mut state, object, op),
        }
        if current.as_ref().is_some_and(|c| c.0 == at)
            && let Some((_, o)) = current.take()
        {
            out.push(o.finish());
        }
    }
    out.resize(spans.len().saturating_add(out.len()), Evidence::default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(size: f64, chars: usize) -> Evidence {
        Evidence { size, bold: false, lines: 1, chars, letters: true, ..Evidence::default() }
    }

    fn bold(e: Evidence) -> Evidence {
        Evidence { bold: true, ..e }
    }

    #[test]
    fn a_line_larger_than_the_body_is_a_heading_and_body_text_is_not() {
        let objects = [text(20.0, 10), text(12.0, 400), text(12.0, 300)];
        assert_eq!(roles(&objects), ["H1", "P", "P"]);
    }

    #[test]
    fn the_body_is_the_size_with_the_most_characters_not_the_most_objects() {
        // Ten short 9 pt captions and three 12 pt body lines: the body lines hold more characters,
        // so 12 pt is the body. Counting objects would make 9 pt the body and the body lines headings.
        let mut objects = vec![text(12.0, 150); 3];
        objects.extend(std::iter::repeat_n(text(9.0, 5), 10));
        assert!(roles(&objects).iter().all(|r| *r == "P"));
    }

    #[test]
    fn bold_at_body_size_is_a_heading_only_where_the_body_is_not_bold() {
        let plain_body = [bold(text(12.0, 15)), text(12.0, 500)];
        assert_eq!(roles(&plain_body), ["H1", "P"]);
        let bold_body = [bold(text(12.0, 15)), bold(text(12.0, 500))];
        assert_eq!(roles(&bold_body), ["P", "P"]);
    }

    #[test]
    fn long_text_numbers_alone_and_four_lines_stay_paragraphs() {
        let long = text(20.0, MAX_CHARS + 1);
        let number = Evidence { letters: false, ..text(20.0, 2) };
        let four_lines = Evidence { lines: 4, ..text(20.0, 40) };
        let two_bold_lines = Evidence { lines: 3, ..bold(text(12.0, 40)) };
        assert_eq!(roles(&[long, number, four_lines, two_bold_lines, text(12.0, 2_000)]), ["P"; 5]);
    }

    #[test]
    fn levels_rank_styles_largest_first_and_never_skip_a_level() {
        // Styles: 24 pt, 18 pt, bold 12 pt. The first heading met is 18 pt, ranked second, which
        // would skip H1: it becomes H1, and the bold heading after it H2, not H3.
        let objects = [text(18.0, 10), bold(text(12.0, 10)), text(24.0, 10), text(18.0, 10), bold(text(12.0, 10)), text(12.0, 3_000)];
        assert_eq!(roles(&objects), ["H1", "H2", "H1", "H2", "H3", "P"]);
    }

    #[test]
    fn levels_stop_at_six() {
        let mut objects: Vec<Evidence> = (0..8).map(|i| text(40.0 - f64::from(i) * 2.0, 10)).collect();
        objects.push(text(12.0, 5_000));
        assert_eq!(roles(&objects), ["H1", "H2", "H3", "H4", "H5", "H6", "H6", "H6", "P"]);
    }

    #[test]
    fn a_document_without_text_has_only_paragraphs() {
        assert_eq!(roles(&[Evidence::default(), Evidence::default()]), ["P", "P"]);
        assert!(roles(&[]).is_empty());
    }

    /// The evidence for each `BT`..`ET` of `content`, drawn in Helvetica-Bold as `/F1`, a font
    /// with no widths whose name is no standard face as `/F2`, and one whose `/Widths` covers
    /// only `a` as `/F3`.
    fn walk(content: &[u8]) -> Vec<Evidence> {
        walk_with(content, &mut Fonts::default())
    }

    /// [`walk`] with `fonts` carrying what earlier pages measured.
    fn walk_with(content: &[u8], fonts: &mut Fonts) -> Vec<Evidence> {
        let doc = Document::new_empty();
        let mut resources = Dict::new();
        for (name, base, widths) in [("F1", "Helvetica-Bold", None), ("F2", "HouseFont", None), ("F3", "HouseFont", Some(500))] {
            let mut font = Dict::new();
            font.set(b"Type".to_vec(), Object::name("Font"));
            font.set(b"Subtype".to_vec(), Object::name("Type1"));
            font.set(b"BaseFont".to_vec(), Object::name(base));
            if let Some(w) = widths {
                font.set(b"FirstChar".to_vec(), Object::Int(97));
                font.set(b"Widths".to_vec(), Object::Array(vec![Object::Int(w)]));
            }
            resources.set(name.as_bytes().to_vec(), Object::Dict(font));
        }
        let ops = pdfcraft_content::parse(content).ops;
        let at = |name: &[u8]| -> Vec<usize> { ops.iter().enumerate().filter(|(_, o)| o.op == name).map(|(i, _)| i).collect() };
        let spans: Vec<(usize, usize)> = at(b"BT").into_iter().zip(at(b"ET")).collect();
        evidence(&doc, fonts, &resources, &ops, &spans)
    }

    #[test]
    fn text_in_a_font_past_the_measuring_cap_paints_unless_invisible() {
        let mut fonts = Fonts { measured: MAX_FONTS, ..Fonts::default() };
        let found = walk_with(b"BT /F1 10 Tf 72 700 Td (Cell) Tj ET BT /F1 10 Tf 3 Tr 72 700 Td (Cell) Tj ET", &mut fonts);
        assert_eq!(found[0], Evidence { unmapped: true, ..Evidence::default() }, "it paints, though it is not measured");
        assert_eq!(found[1], Evidence::default(), "render mode 3 paints nothing");
    }

    #[test]
    fn size_comes_from_the_font_size_the_text_matrix_and_the_ctm() {
        let found = walk(
            b"q 2 0 0 2 0 0 cm BT /F1 1 Tf 9 0 0 9 10 10 Tm (Title) Tj ET Q BT /F1 12 Tf 10 50 Td (one) Tj T* (two) ' 0 -14 Td (three) Tj ET BT ET",
        );
        assert_eq!(found[0], Evidence { size: 18.0, bold: true, lines: 1, chars: 5, letters: true, ..found[0].clone() });
        assert_eq!(found[1], Evidence { size: 12.0, bold: true, lines: 3, chars: 11, letters: true, ..found[1].clone() });
        assert_eq!(found[0].text, "Title");
        // "Title" is 2.056 em wide in Helvetica-Bold, at 18 units from x 20.
        assert_eq!(rounded(found[0].extent), Some([20.0, 20.0, 57.008, 38.0]), "the run and one font size above it, through Tm and cm");
        assert_eq!(found[1].text, "one two three");
        assert_eq!(rounded(found[0].place), Some([20.0, 20.0, 57.008, 20.0]));
        assert_eq!(rounded(found[1].place), Some([10.0, 36.0, 39.34, 50.0]));
        assert_eq!(found[2], Evidence::default());
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn the_place_spans_the_advance_with_character_word_and_horizontal_spacing() {
        let found = walk(b"q BT /F1 10 Tf 2 Tc 3 Tw 50 Tz 0 0 Td (a b) Tj ET Q BT /F1 10 Tf [(a) -1000 (b)] TJ ET BT /F1 10 Tf 5 0 (a b) \" ET");
        // a, space and b are 0.556, 0.278 and 0.611 em: 14.45 at size 10, plus 2 after each of
        // the three glyphs and 3 after the space, at half width. Q restores the spacing.
        assert_eq!(rounded(found[0].place), Some([0.0, 0.0, 11.725, 0.0]));
        assert_eq!(rounded(found[1].place), Some([0.0, 0.0, 21.67, 0.0]), "a TJ number moves the next glyph");
        assert_eq!(rounded(found[2].place), Some([0.0, 0.0, 19.45, 0.0]), "\" sets the word spacing first");
    }

    #[test]
    fn text_that_is_turned_or_in_an_unknown_font_has_no_place() {
        let found = walk(b"BT /F1 10 Tf 0 1 -1 0 50 50 Tm (a) Tj ET BT /F1 10 Tf (a) Tj /F9 10 Tf (b) Tj ET BT /F1 10 Tf -1 0 0 1 50 0 Tm (a) Tj ET");
        assert_eq!(found[0].place, None, "vertical");
        assert_eq!(found[1].place, None, "part of it has no widths");
        assert_eq!(found[2].place, None, "right to left");
    }

    #[test]
    fn text_mirrored_by_tz_or_in_widths_the_font_does_not_declare_has_no_place() {
        let found = walk(b"q BT /F1 10 Tf -100 Tz 50 0 Td (a) Tj ET Q BT /F2 10 Tf (a) Tj ET BT /F3 10 Tf (ab) Tj ET BT /F3 10 Tf (a) Tj ET");
        assert_eq!(found[0].place, None, "a negative Tz runs right to left");
        assert_eq!(found[1].place, None, "no /Widths, and Helvetica only a guess");
        assert_eq!(found[2].place, None, "b is past /Widths");
        assert_eq!(rounded(found[3].place), Some([0.0, 0.0, 5.0, 0.0]), "a is in /Widths");
    }

    #[test]
    fn text_rise_moves_the_extent() {
        // Ts is text space, so a 2x Tm doubles it; it outlives BT and is undone by Q.
        let found = walk(b"q BT /F1 10 Tf 2 0 0 2 72 760 Tm -180 Ts (Body) Tj ET BT /F1 10 Tf 1 0 0 1 72 760 Tm (Still) Tj ET Q BT /F1 10 Tf 1 0 0 1 72 760 Tm (Back) Tj ET");
        // Body, Still and Back are 2.5, 1.834 and 2.39 em wide in Helvetica-Bold.
        assert_eq!(rounded(found[0].extent), Some([72.0, 400.0, 122.0, 420.0]));
        assert_eq!(rounded(found[1].extent), Some([72.0, 580.0, 90.34, 590.0]));
        assert_eq!(rounded(found[2].extent), Some([72.0, 760.0, 95.9, 770.0]));
    }

    #[test]
    fn a_rise_of_a_superscript_keeps_the_lines_place_and_a_further_one_has_none() {
        let found = walk(b"BT /F1 10 Tf 0 0 Td (a) Tj /F1 6 Tf 4 Ts (a) Tj ET BT /F1 6 Tf (a) Tj ET BT /F1 10 Tf 8 Ts (a) Tj ET");
        // "a" is 0.556 em wide in Helvetica-Bold.
        assert_eq!(rounded(found[0].place), Some([0.0, 0.0, 8.896, 0.0]), "the baseline is the line's");
        assert_eq!(rounded(found[1].place), Some([0.0, 0.0, 3.336, 0.0]), "a superscript alone in its object");
        assert_eq!(found[2].place, None);
    }

    #[test]
    fn the_rise_limit_follows_the_size_as_drawn_not_its_half_point() {
        let placed = |size: f64, rise: f64| walk(format!("BT /F1 {size} Tf {rise} Ts (a) Tj ET").as_bytes())[0].place.is_some();
        assert!(placed(10.1, 7.05), "the limit is 7.07");
        assert!(!placed(9.9, 6.98), "the limit is 6.93");
    }

    #[test]
    fn a_negative_font_size_has_no_place() {
        let found = walk(b"BT /F1 -10 Tf 200 400 Td (A) Tj ET BT /F1 10 Tf 200 400 Td (A) Tj ET");
        assert_eq!((found[0].text.as_str(), found[0].place), ("A", None));
        assert!(found[1].place.is_some());
    }

    #[test]
    fn oversized_text_takes_the_place_and_extent_of_its_whole_object() {
        let found = walk(b"BT /F1 10 Tf 72 700 Td (Cell) Tj /F1 2000000 Tf (Huge) Tj ET");
        assert_eq!((found[0].text.as_str(), found[0].place, found[0].extent, found[0].oversized), ("Cell", None, None, true));
    }

    #[test]
    fn a_gap_between_shown_strings_separates_words_and_kerning_does_not() {
        let found = walk(b"BT /F1 10 Tf [(the) -300 (quick) 40 (ly) -300 ( fox)] TJ ET BT /F1 10 Tf (one) Tj 40 0 Td (two) Tj ET");
        assert_eq!(found[0].text, "the quickly fox");
        assert_eq!(found[1].text, "one two");
    }

    fn rounded(extent: Option<[f64; 4]>) -> Option<[f64; 4]> {
        extent.map(|p| p.map(|v| (v * 1000.0).round() / 1000.0))
    }

    #[test]
    fn the_extent_follows_the_run_in_any_direction_with_spacing() {
        // Turned to run down the page, "Body" reaches 30 units below its origin; one font size
        // up is to the right. Tc 1 adds 4, TJ -500 adds 6, and Tz 50 halves the whole run.
        let found = walk(b"q BT /F1 12 Tf 0 -1 1 0 72 760 Tm (Body) Tj ET BT /F1 12 Tf 1 Tc 50 Tz 1 0 0 1 72 700 Tm [(Bo) -500 (dy)] TJ ET Q");
        assert_eq!(rounded(found[0].extent), Some([72.0, 730.0, 84.0, 760.0]));
        assert_eq!(rounded(found[1].extent), Some([72.0, 700.0, 92.0, 712.0]));
    }

    #[test]
    fn text_in_widths_the_font_does_not_declare_has_no_extent() {
        let found = walk(b"BT /F2 10 Tf (a) Tj ET BT /F3 10 Tf (ab) Tj ET BT /F3 10 Tf (a) Tj ET BT /F1 10 Tf (a) Tj /F9 10 Tf (b) Tj ET");
        assert_eq!(found[0].extent, None, "no /Widths, and Helvetica only a guess");
        assert_eq!(found[1].extent, None, "b is past /Widths");
        assert_eq!(rounded(found[2].extent), Some([0.0, 0.0, 5.0, 10.0]), "a is in /Widths");
        assert_eq!(found[3].extent, None, "part of it has no font");
    }

    #[test]
    fn an_origin_past_f64_leaves_no_extent() {
        // Two translations near f64::MAX add up to infinity; the text is kept, its position is not.
        let far = format!("{}.0", "9".repeat(308));
        let found = walk(format!("q 1 0 0 1 {far} 0 cm BT /F1 10 Tf 1 0 0 1 {far} 0 Tm (far) Tj ET Q").as_bytes());
        assert_eq!((found[0].text.as_str(), found[0].extent), ("far", None));
    }

    #[test]
    fn line_moves_leading_invisible_text_and_absurd_sizes() {
        let found = walk(
            b"BT /F1 10 Tf 1 0 0 1 0 90 Tm (a) Tj 1 0 0 1 40 90 Tm (b) Tj 1 0 0 1 0 70 Tm (c) Tj ET               BT /F1 10 Tf 14 TL 0 0 Td (a) Tj 0 0 (b) \" 0 -12 TD (c) Tj T* (d) Tj ET               BT /F1 10 Tf 3 Tr (hidden) Tj 7 Tr (clip) Tj 0 Tr (shown) Tj ET               BT /F1 2000000 Tf (huge) Tj ET",
        );
        assert_eq!(found[0].lines, 2, "a Tm on the same baseline is not a new line");
        assert_eq!(found[1].lines, 4, "\" and TD each start a line, and T* uses TD's leading");
        assert_eq!(found[2].chars, 5, "render mode 3 and 7 text is not counted");
        assert_eq!(found[3], Evidence { oversized: true, ..Evidence::default() }, "a size past 1e6 is not measured, but it paints");
    }

    /// The evidence for each `BT`..`ET` of `content` in two-byte Type 0 fonts declaring every
    /// width as 1000: `/H` and `/V` map their codes to Unicode and write horizontally and
    /// vertically, and `/U` has no Unicode mapping; with `/F1` as in [`walk`].
    fn walk_type0(content: &[u8]) -> Vec<Evidence> {
        let cmap = "begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <0020> <007E> <0020> endbfrange endcmap";
        let type0 = |encoding: &str, unicode: &str| {
            format!("<< /Type /Font /Subtype /Type0 /BaseFont /House /Encoding /{encoding} /DescendantFonts [2 0 R] {unicode} >>")
        };
        let doc = crate::tests::pdf(
            &[
                "<< /Type /Catalog >>".into(),
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /House /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>".into(),
                crate::tests::stream(cmap),
                type0("Identity-H", "/ToUnicode 3 0 R"),
                type0("Identity-V", "/ToUnicode 3 0 R"),
                type0("Identity-H", ""),
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".into(),
            ],
            "",
        );
        let mut resources = Dict::new();
        for (name, n) in [("H", 4), ("V", 5), ("U", 6), ("F1", 7)] {
            resources.set(name.as_bytes().to_vec(), Object::Ref(ObjRef::new(n, 0)));
        }
        let ops = pdfcraft_content::parse(content).ops;
        let at = |name: &[u8]| -> Vec<usize> { ops.iter().enumerate().filter(|(_, o)| o.op == name).map(|(i, _)| i).collect() };
        let spans: Vec<(usize, usize)> = at(b"BT").into_iter().zip(at(b"ET")).collect();
        evidence(&doc, &mut Fonts::default(), &resources, &ops, &spans)
    }

    #[test]
    fn text_in_glyphs_without_a_unicode_mapping_has_no_place() {
        let found = walk_type0(b"BT /F1 12 Tf 72 760 Td (Cell) Tj /U 12 Tf 0 -360 Td <00410042> Tj ET BT /U 12 Tf <00410042> Tj ET BT /H 12 Tf 72 760 Td <00410042> Tj ET");
        assert_eq!((found[0].chars, found[0].place, found[0].unmapped), (4, None, true));
        assert_eq!(found[1], Evidence { unmapped: true, ..Evidence::default() }, "nothing mapped, but it paints");
        assert_eq!((rounded(found[2].place), found[2].unmapped), (Some([72.0, 760.0, 96.0, 760.0]), false));
    }

    #[test]
    fn text_of_no_size_leaves_its_object_as_it_was() {
        let found = walk_type0(b"BT /F1 12 Tf 72 760 Td (Cell) Tj ET BT /F1 12 Tf 72 760 Td (Cell) Tj /U 0 Tf 0 -360 Td <00410042> Tj /V 0 Tf <00410042> Tj ET BT /None 0 Tf (x) Tj ET");
        assert!(found[0].place.is_some());
        assert_eq!(found[1], found[0]);
        assert_eq!(found[2], Evidence::default(), "a font that cannot be read");
    }

    #[test]
    fn text_in_a_vertical_font_has_no_place() {
        let found = walk_type0(b"BT /V 12 Tf 72 760 Td <00410042> Tj ET BT /H 12 Tf 72 760 Td <00410042> Tj ET");
        assert_eq!((found[0].chars, found[0].place), (2, None));
        assert_eq!(rounded(found[1].place), Some([72.0, 760.0, 96.0, 760.0]));
    }

    #[test]
    fn text_in_glyphs_without_a_unicode_mapping_has_no_extent() {
        // A mapped header and, in the same object, unmapped glyphs further down the page: the
        // object reaches the body, though its text is only the header's.
        let found = walk_type0(b"BT /F1 12 Tf 72 760 Td (Header) Tj /U 12 Tf 0 -360 Td <00410042> Tj ET BT /H 12 Tf 72 760 Td <00410042> Tj ET");
        assert_eq!((found[0].text.as_str(), found[0].extent), ("Header", None));
        assert_eq!(rounded(found[1].extent), Some([72.0, 760.0, 96.0, 772.0]), "mapped Type 0 text keeps its extent");
    }

    #[test]
    fn text_after_invisible_vertical_text_has_no_extent() {
        // The invisible glyph moves the text 360 units down the page before "Body" is shown.
        let found = walk_type0(b"BT /V 360 Tf 3 Tr 72 760 Td <0041> Tj /F1 12 Tf 0 Tr (Body) Tj ET BT /F1 12 Tf 72 760 Td (Body) Tj ET");
        assert_eq!((found[0].text.as_str(), found[0].extent), ("Body", None));
        assert!(found[1].extent.is_some());
    }

    #[test]
    fn spacing_past_f64_leaves_no_extent() {
        // Tc and Tw near f64::MAX each overflow to infinity and cancel to NaN on the first space.
        let big = format!("1.0e{}", 999);
        let found =
            walk(format!("BT /F1 10 Tf {big} Tc -{big} Tw 72 760 Td ( Body) Tj ET BT /F1 10 Tf 0 Tc 0 Tw 72 760 Td ( Body) Tj ET").as_bytes());
        assert_eq!((found[0].text.as_str(), found[0].extent), (" Body", None));
        assert!(found[1].extent.is_some());
    }

    #[test]
    fn text_in_a_vertical_font_has_no_extent() {
        // Thirty glyphs at 12 run 360 units down the page in a vertical font, not along x.
        let glyphs = format!("<{}>", "0041".repeat(30));
        let found = walk_type0(format!("BT /V 12 Tf 72 760 Td {glyphs} Tj ET BT /H 12 Tf 72 760 Td {glyphs} Tj ET").as_bytes());
        assert_eq!((found[0].chars, found[0].extent), (30, None));
        assert_eq!(rounded(found[1].extent), Some([72.0, 760.0, 432.0, 772.0]));
    }

    #[test]
    fn text_that_ends_as_a_sentence_in_any_script_is_not_a_title() {
        let ends = |text: &str| !title_like(&Evidence { text: text.into(), lines: 1, ..Evidence::default() });
        for text in [
            "In stock.",
            "In stock?",
            "In stock!",
            "In stock:",
            "In stock;",
            "In stock,",
            "In stock\u{2026}",
            "\u{54C1}\u{3002}",
            "\u{54C1}\u{FF0E}",
            "\u{54C1}\u{FF01}",
            "\u{54C1}\u{FF1F}",
            "\u{54C1}\u{FF1A}",
            "\u{54C1}\u{FF1B}",
            "\u{54C1}\u{FF0C}",
            "\u{54C1}\u{3001}",
            "\u{645}\u{61F}",
            "\u{645}\u{6D4}",
            "\u{915}\u{964}",
            "(see below.) ",
            "\u{201C}Sold.\u{201D}",
        ] {
            assert!(ends(text), "{text}");
        }
        for text in ["In stock", "Parts (in stock)", "\u{201C}Sold\u{201D}", "\u{54C1}"] {
            assert!(!ends(text), "{text}");
        }
    }
}
