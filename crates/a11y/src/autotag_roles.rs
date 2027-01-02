//! Heading roles for auto-tagged text objects, from the size and weight of the text each shows.
//!
//! The body style is the size (to the half point) carrying the most characters in the document,
//! and whether most of those characters are bold. A text object is a heading when it shows at most
//! three lines and 200 characters, including a letter, and is either 15% larger than the body or,
//! where the body is not bold, bold at no less than 90% of the body size on at most two lines.
//! Levels rank the heading styles (size, then bold) over the whole document, largest first, capped
//! at 6, and never skip a level after the heading before (the `heading-nesting` check).

use std::collections::HashMap;
use std::rc::Rc;

use pdfcraft_content::{Matrix, Op};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_fonts::pdf::Metrics;

use crate::autotag_lists::{self, Marker};

/// A line this much larger than body text reads as a heading.
pub(crate) const HEADING_SIZE_RATIO: f64 = 1.15;
/// Bold text this much of the body size or more can be a heading by weight.
const WEIGHT_SIZE_RATIO: f64 = 0.9;
const MAX_LINES: usize = 3;
const MAX_WEIGHT_LINES: usize = 2;
const MAX_CHARS: usize = 200;
/// Saved graphics states followed; deeper `q` nesting keeps the current state.
const MAX_SAVED: usize = 64;
/// Distinct fonts measured per document; text in any further font counts as unstyled.
const MAX_FONTS: usize = 256;
/// Characters of an object's text kept for finding running headers and footers; longer text is
/// body text.
pub(crate) const MAX_KEPT_CHARS: usize = 256;
/// Characters of an object's text kept to find a list marker: enough for `(viii)` and the space
/// after it, and to tell a marker alone from one followed by text.
const MAX_PREFIX: usize = 16;
/// A `TJ` adjustment at least this far right, in thousandths of the text size, reads as a space
/// between words (`[(1.)-250(Apples)] TJ`).
const WORD_GAP: f64 = 150.0;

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
    /// The text shown, at most [`MAX_KEPT_CHARS`] characters, with a space at each line move.
    pub text: String,
    /// `[x0, y0, x1, y1]` in user space around each shown string's run from its origin to where
    /// it advances to, and from its baseline to one font size above. `None` when any of it is in
    /// glyphs whose widths the font does not declare ([`Metrics::width_declared`]) or that have no
    /// Unicode mapping, or in a font that writes vertically.
    pub extent: Option<[f64; 4]>,
    /// The list marker the text starts with ([`crate::autotag_lists`]).
    pub marker: Option<Marker>,
    /// The operator that shows only the object's list marker, when more text follows in later
    /// show operators of the same object: that part can be tagged apart as the item's label.
    pub label_op: Option<usize>,
    /// Where the first shown glyph starts, in default user space.
    pub x: f64,
    pub y: f64,
    /// Where the object's last line ends, and the furthest any of its lines ends, in default user
    /// space: whether a line is full, so the text after it is its wrapped continuation.
    pub end: f64,
    pub right: f64,
    /// How wide the first word of the object's text is, in default user space, or 0 when unknown:
    /// whether it would have fitted at the end of the line before, which then did not wrap.
    pub word: f64,
    /// The baseline of the object's last line, in default user space: the next line is measured
    /// from there.
    pub last_y: f64,
}

/// The structure type for each text object, in document order: `H1`–`H6` or `P`.
pub(crate) fn roles(objects: &[Evidence]) -> Vec<&'static str> {
    const HEADINGS: [&str; 6] = ["H1", "H2", "H3", "H4", "H5", "H6"];
    let Some((body, body_bold)) = body_style(objects) else { return vec!["P"; objects.len()] };
    let candidate = |e: &Evidence| {
        let fits = e.lines >= 1 && e.lines <= MAX_LINES && e.chars <= MAX_CHARS && e.letters;
        let by_size = e.size >= body * HEADING_SIZE_RATIO;
        let by_weight = e.bold && !body_bold && e.lines <= MAX_WEIGHT_LINES && e.size >= body * WEIGHT_SIZE_RATIO;
        fits && (by_size || by_weight)
    };
    let mut styles: Vec<(i64, bool)> = objects.iter().filter(|e| candidate(e)).map(|e| (half_points(e.size), e.bold)).collect();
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
            let rank = ranks.get(&(half_points(e.size), e.bold)).copied().unwrap_or(0);
            let level = rank.saturating_add(1).min(previous.saturating_add(1)).min(HEADINGS.len());
            previous = level;
            HEADINGS.get(level.saturating_sub(1)).copied().unwrap_or("P")
        })
        .collect()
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
    /// The start of the text, without leading white space, up to [`MAX_PREFIX`] characters.
    prefix: String,
    /// Text past [`MAX_PREFIX`] was left out of `prefix`, so a marker there is not alone.
    prefix_cut: bool,
    /// The start of the current line after the first, kept the same way, and where that line
    /// starts.
    line: Option<(String, f64)>,
    /// A line after the first starts at the same indent with the marker that would follow the
    /// first line's: the object holds a list of its own.
    later_marker: bool,
    /// The next text shown is a separate word: since the last text, the text was moved, a space
    /// was shown, or `TJ` adjustments added up to [`WORD_GAP`]. Shows that follow each other
    /// directly join (`(1) Tj (.) Tj` is `1.`).
    gap: bool,
    start: Option<(f64, f64)>,
    /// Where the current line's text ends so far, and the furthest any line ended.
    end: f64,
    right: f64,
    /// The first operator that shows something, the start of what it shows, and whether text past
    /// that start was left out.
    first_show: Option<(usize, String, bool)>,
    /// A later operator shows something too.
    shown_after: bool,
    /// Where the first word of the first line ends, once it has started, and whether it has ended.
    word_end: Option<f64>,
    word_done: bool,
    /// The baseline of the last line shown so far.
    last_y: f64,
}

impl Shown {
    /// `bytes` shown by operator `at`.
    fn show(&mut self, state: &State, at: usize, bytes: &[u8]) {
        // A vertical font's glyphs advance down the page, invisible or not, so the text after
        // them is placed where the extents do not follow.
        self.unbounded |= state.vertical;
        let Some(metrics) = state.metrics.as_ref().filter(|_| !state.invisible) else {
            self.unbounded |= state.metrics.is_none();
            return;
        };
        // Codes without a Unicode mapping still paint glyphs: the text's extent is not known.
        let unmapped = metrics.codes(bytes).iter().any(|&(code, _)| metrics.text_of(code).is_none());
        self.unbounded |= unmapped;
        let text = metrics.decode(bytes);
        let chars = text.chars().filter(|c| !c.is_whitespace()).count();
        if chars == 0 {
            // A shown space still separates words (`[(1.)( )(Apples)] TJ`).
            self.gap |= !text.is_empty();
            return;
        }
        self.letters |= text.chars().any(char::is_alphabetic);
        let run = advance(state, metrics, bytes);
        // Where the first glyph other than a space is drawn.
        let lead: f64 = metrics
            .codes(bytes)
            .into_iter()
            .take_while(|&(code, len)| blank(metrics, code, len))
            .map(|(code, len)| glyph_advance(state, metrics, code, len))
            .sum();
        let [.., x, y] = Matrix::translate(lead, 0.0).then(&state.tm).then(&state.ctm).0;
        if self.start.is_none() {
            self.start = Some((x, y));
            (self.end, self.right) = (x, x);
        }
        self.last_y = y;
        if self.shown && self.moved {
            self.close_line();
            self.line = Some((String::new(), x));
            self.end = x;
        }
        // A line move sets `gap` too.
        self.word_done |= self.word_end.is_some() && self.gap;
        if !self.word_done {
            self.first_word(state, metrics, bytes);
        }
        let ends = Matrix::translate(run.width, 0.0).then(&state.tm).then(&state.ctm).0[4];
        if ends.is_finite() {
            self.end = self.end.max(ends);
            self.right = self.right.max(self.end);
        }
        let gap = std::mem::take(&mut self.gap);
        self.prefix_cut |= keep_start(&mut self.prefix, &text, gap);
        if let Some((line, _)) = self.line.as_mut() {
            keep_start(line, &text, gap);
        }
        match &mut self.first_show {
            None => {
                let mut start = String::new();
                let cut = keep_start(&mut start, &text, false);
                self.first_show = Some((at, start, cut));
            }
            Some((first, start, cut)) if *first == at => *cut |= keep_start(start, &text, false),
            Some(_) => self.shown_after = true,
        }
        if !self.shown {
            (self.shown, self.lines) = (true, 1);
        } else if self.moved {
            self.lines = self.lines.saturating_add(1);
            self.keep(" ");
        }
        self.moved = false;
        let [a, b, c, d, e, f] = state.tm.then(&state.ctm).0;
        let size = (state.size * c.hypot(d)).abs();
        if !size.is_finite() || size <= 0.0 || size > 1e6 {
            return;
        }
        self.keep(&text);
        self.unbounded |= !run.declared;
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
        self.gap = true;
    }

    /// Follow the first word of the first line through `bytes`, shown at the text position.
    fn first_word(&mut self, state: &State, metrics: &Metrics, bytes: &[u8]) {
        let mut at = 0.0;
        for (code, len) in metrics.codes(bytes) {
            if blank(metrics, code, len) {
                self.word_done |= self.word_end.is_some();
            } else if !self.word_done {
                let ends = Matrix::translate(at + glyph_advance(state, metrics, code, len), 0.0).then(&state.tm).then(&state.ctm).0[4];
                self.word_end = Some(ends).filter(|e| e.is_finite()).or(self.word_end);
            }
            if self.word_done {
                return;
            }
            at += glyph_advance(state, metrics, code, len);
        }
    }

    /// A wrapped line that only looks like a marker (`A. Smith` after `1. Written by`, or text at
    /// a hanging indent) does not count.
    fn close_line(&mut self) {
        let Some((line, x)) = self.line.take() else { return };
        let (Some(first), Some(next), Some((start, _))) = (autotag_lists::marker(&self.prefix), autotag_lists::marker(&line), self.start) else {
            return;
        };
        if first.followed_by(&next) && (x - start).abs() <= autotag_lists::INDENT_TOLERANCE {
            self.later_marker = true;
        }
    }

    fn finish(mut self) -> Evidence {
        self.close_line();
        let chars = self.by_size.values().fold(0usize, |n, v| n.saturating_add(v.0));
        let Some((size, (count, bold))) = self.by_size.into_iter().max_by_key(|&(s, (n, _))| (n, s)) else {
            return Evidence::default();
        };
        let (x, y) = self.start.unwrap_or_default();
        let (end, right) = (self.end, self.right.max(self.end));
        Evidence {
            size: size as f64 / 2.0,
            bold: bold.saturating_mul(2) > count,
            lines: self.lines,
            chars,
            letters: self.letters,
            text: self.text,
            extent: self.extent.filter(|_| !self.unbounded),
            // An object of several marked lines is a list drawn as one object, which stays a paragraph.
            marker: autotag_lists::marker(&self.prefix).filter(|_| !self.later_marker).map(|m| Marker { alone: m.alone && !self.prefix_cut, ..m }),
            label_op: self
                .first_show
                .filter(|(_, text, cut)| self.shown_after && !cut && autotag_lists::marker(text).is_some_and(|m| m.alone))
                .map(|(at, ..)| at),
            x,
            y,
            end,
            right,
            word: self.word_end.map_or(0.0, |w| (w - x).max(0.0)),
            last_y: self.last_y,
        }
    }
}

/// Whether `code` shows white space: by its text, or, without one, a single-byte space. Word spacing
/// still follows the byte (§9.3.3), but a font whose code 32 draws a glyph shows no space there, and
/// a two-byte font's space is not code 32.
fn blank(metrics: &Metrics, code: u32, len: usize) -> bool {
    match metrics.text_of(code) {
        Some(text) if !text.is_empty() => text.chars().all(char::is_whitespace),
        _ => metrics.is_space(code, len),
    }
}

/// How far one glyph moves the text position, in text space.
fn glyph_advance(state: &State, metrics: &Metrics, code: u32, len: usize) -> f64 {
    let [char_spacing, word_spacing, scale] = state.spacing;
    let spacing = char_spacing + if metrics.is_space(code, len) { word_spacing } else { 0.0 };
    (metrics.width(code) * state.size + spacing) * scale
}

/// Add `text` to `kept`, up to [`MAX_PREFIX`] characters: without leading white space when `kept`
/// is empty, and after a space when `gap` separates it from what `kept` holds. Whether text other
/// than white space was left out.
fn keep_start(kept: &mut String, text: &str, gap: bool) -> bool {
    let text = if kept.is_empty() { text.trim_start() } else { text };
    let count = kept.chars().count();
    if count < MAX_PREFIX && gap && !kept.is_empty() && !kept.ends_with(char::is_whitespace) && !text.starts_with(char::is_whitespace) {
        kept.push(' ');
    }
    let room = MAX_PREFIX.saturating_sub(kept.chars().count());
    kept.extend(text.chars().take(room));
    text.chars().skip(room).any(|c| !c.is_whitespace())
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
fn show(state: &mut State, object: Option<&mut Shown>, at: usize, bytes: &[u8]) {
    if let Some(o) = object {
        o.show(state, at, bytes);
    }
    let moved = state.metrics.as_ref().map_or(0.0, |m| advance(state, m, bytes).width);
    state.tm = Matrix::translate(moved, 0.0).then(&state.tm);
}

/// The text state and text-showing operators other than `Tf`.
fn text_op(state: &mut State, object: Option<&mut Shown>, at: usize, op: &Op) {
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
                if let Some(o) = object {
                    o.gap = true;
                    if y != 0.0 {
                        o.new_line();
                    }
                }
            }
        }
        b"Tm" => {
            if let Some(m) = op.nums::<6>() {
                let moved = m[5] != state.tlm.0[5];
                (state.tm, state.tlm) = (Matrix(m), Matrix(m));
                if let Some(o) = object {
                    o.gap = true;
                    if moved {
                        o.new_line();
                    }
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
                show(state, object, at, &s.bytes);
            }
        }
        b"Tj" => {
            if let Some(Object::String(s)) = op.operands.first() {
                show(state, object, at, &s.bytes);
            }
        }
        b"TJ" => {
            if let Some(Object::Array(items)) = op.operands.first() {
                let mut object = object;
                // The adjustments between two strings add up: `-250 250` leaves no gap.
                let mut adjusted = 0.0;
                for item in items {
                    match item {
                        // An empty string shows nothing, so the adjustments around it add up.
                        Object::String(s) if s.bytes.is_empty() => {}
                        Object::String(s) => {
                            if let Some(o) = object.as_deref_mut() {
                                o.gap |= adjusted <= -WORD_GAP;
                            }
                            adjusted = 0.0;
                            show(state, object.as_deref_mut(), at, &s.bytes);
                        }
                        other => {
                            let n = other.as_f64().unwrap_or(0.0);
                            if n.is_finite() {
                                adjusted += n;
                            }
                            let moved = -n / 1000.0 * state.size * state.spacing[2];
                            state.tm = Matrix::translate(moved, 0.0).then(&state.tm);
                        }
                    }
                }
                // A gap after the last string separates it from the next show (`[(1.) -300] TJ`).
                if let Some(o) = object {
                    o.gap |= adjusted <= -WORD_GAP;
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
            _ => text_op(&mut state, object, at, op),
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
        evidence(&doc, &mut Fonts::default(), &resources, &ops, &spans)
    }

    #[test]
    fn size_comes_from_the_font_size_the_text_matrix_and_the_ctm() {
        let found = walk(
            b"q 2 0 0 2 0 0 cm BT /F1 1 Tf 9 0 0 9 10 10 Tm (Title) Tj ET Q BT /F1 12 Tf 10 50 Td (one) Tj T* (two) ' 0 -14 Td (three) Tj ET BT ET",
        );
        assert_eq!(found[0], Evidence { size: 18.0, bold: true, lines: 1, chars: 5, letters: true, ..found[0].clone() });
        assert_eq!(found[1], Evidence { size: 12.0, bold: true, lines: 3, chars: 11, letters: true, ..found[1].clone() });
        let style = |e: &Evidence| (e.marker, e.label_op, e.x, e.y);
        assert_eq!(style(&found[0]), (None, None, 20.0, 20.0));
        assert_eq!(style(&found[1]), (None, None, 10.0, 50.0));
        assert_eq!(found[0].text, "Title");
        // "Title" is 2.056 em wide in Helvetica-Bold, at 18 units from x 20.
        assert_eq!(rounded(found[0].extent), Some([20.0, 20.0, 57.008, 38.0]), "the run and one font size above it, through Tm and cm");
        assert_eq!(found[1].text, "one two three");
        assert_eq!(found[2], Evidence::default());
        assert_eq!(found.len(), 3);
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
        assert_eq!(found[3], Evidence::default(), "a size past 1e6 is dropped");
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
    fn a_list_marker_is_read_across_kerning_split_shows_and_leading_space_and_its_own_show_is_found() {
        let found = walk(
            b"BT /F1 12 Tf [(1)-15(.)-250(Apples)] TJ ET \
              BT /F1 12 Tf (                    2. Pears) Tj ET \
              BT /F1 12 Tf (3.) Tj 14 0 Td (Plums) Tj ET \
              BT /F1 12 Tf [(4.)-250(Figs)] TJ ET \
              BT /F1 12 Tf [(5.)( )(Kiwis)] TJ ET \
              BT /F1 12 Tf (6) Tj (.) Tj ( Limes) Tj ET \
              BT /F1 12 Tf (7. A long item) Tj 0 -14 Td (that wraps) Tj ET \
              BT /F1 12 Tf (8. One) Tj 0 -14 Td (9. Two) Tj ET \
              BT /F1 12 Tf (10.              Pears) Tj ET \
              BT /F1 12 Tf [(11.) -250 250 (Ugli)] TJ ET \
              BT /F1 12 Tf [(12.) -300] TJ (Dates) Tj ET \
              BT /F1 12 Tf [(13.) -100 () -100 (Yuzu)] TJ ET \
              BT /F1 12 Tf (14.              Apples) Tj (more) Tj ET",
        );
        let markers: Vec<Option<u32>> = found.iter().map(|e| e.marker.filter(|m| !m.alone).map(|m| m.value)).collect();
        // `8.` holds two marked lines, a list of its own: it is not one item. `10.` and `14.` have
        // their text past the kept start. `11.` is drawn against `Ugli`: the adjustments cancel.
        // `12.` is followed by a gap at the end of its `TJ`; `13.` by one split by an empty string.
        let expected = [Some(1), Some(2), Some(3), Some(4), Some(5), Some(6), Some(7), None, Some(10), None, Some(12), Some(13), Some(14)];
        assert_eq!(markers, expected);
        // Only the marker shown by an operator of its own can be tagged apart: the `(3.) Tj`.
        let labels: Vec<bool> = found.iter().map(|e| e.label_op.is_some()).collect();
        // `12.` is its own show too. `14.` is not: text past its kept start was left out.
        let shown_apart: Vec<usize> = labels.iter().enumerate().filter(|(_, l)| **l).map(|(i, _)| i).collect();
        assert_eq!(shown_apart, [2, 10]);
    }

    #[test]
    fn a_wrapped_line_that_only_looks_like_a_marker_keeps_the_item() {
        let found = walk(
            b"BT /F1 12 Tf 20 100 Td (1. Written by John) Tj 12 -14 Td (A. Smith and others) Tj ET \
              BT /F1 12 Tf 20 70 Td (2. Decided in Roe) Tj 12 -14 Td (v. Wade, 1973) Tj ET \
              BT /F1 12 Tf 20 40 Td (3. Built) Tj 0 -14 Td (c. 1900 by) Tj ET \
              BT /F1 12 Tf 20 10 Td (4. One) Tj 0 -14 Td (5. Two) Tj ET \
              BT /F1 12 Tf 20 -20 Td (6. One) Tj 0 -14 Td [-1000 (7. example)] TJ ET",
        );
        let markers: Vec<Option<u32>> = found.iter().map(|e| e.marker.map(|m| m.value)).collect();
        // Only `4.` continues its first line's marker at the same indent. `7.` is moved 12 pt
        // right by its `TJ` adjustment, so it is a wrapped line, not a second item.
        assert_eq!(markers, [Some(1), Some(2), Some(3), None, Some(6)]);
    }

    #[test]
    fn a_line_ends_where_its_glyphs_end() {
        let found = walk(
            b"BT /F1 12 Tf 20 100 Td (Apples) Tj ET \
              BT /F1 12 Tf 20 80 Td (Apples) Tj (Pears) Tj ET \
              BT /F1 12 Tf 20 60 Td (Apples) Tj 0 -14 Td (Pears) Tj ET",
        );
        assert!(found[0].end > found[0].x, "{found:?}");
        // A second show continues after the first.
        assert!(found[1].end > found[0].end, "{found:?}");
        // The last line ends where its own text does; the furthest line end is kept apart.
        assert!(found[2].end < found[2].right && found[2].right == found[0].end, "{found:?}");
        // The last line's baseline is kept apart from the first's.
        assert!(found[2].last_y < found[2].y && found[1].last_y == found[1].y, "{found:?}");
        // Left of the page origin, a line still ends right of where it starts.
        let left = walk(b"BT /F1 12 Tf -200 100 Td (Apples) Tj ET");
        assert!(left[0].right > left[0].x && left[0].right < 0.0, "{left:?}");
    }

    #[test]
    fn the_first_word_is_measured_across_shows_up_to_a_space_or_a_move() {
        let found = walk(
            b"BT /F1 12 Tf 20 100 Td (Apples and pears) Tj ET \
              BT /F1 12 Tf 20 80 Td (  App) Tj (les) Tj ( and) Tj ET \
              BT /F1 12 Tf 20 60 Td (Apples) Tj 0 -14 Td (and pears) Tj ET \
              BT /F1 12 Tf 20 40 Td [(Apples) -300 (and)] TJ ET \
              BT /F1 12 Tf 20 20 Td (Apples) Tj ET",
        );
        let whole = found[4].end - found[4].x;
        // The word ends at the space, joins shows that follow each other, and ends at a line move
        // or a word gap.
        for e in &found[..4] {
            assert!((e.word - whole).abs() < 1e-6, "{found:?}");
        }
        assert!(whole > 0.0);
    }

    #[test]
    fn spacing_scales_where_text_starts_and_ends_and_a_tm_on_the_line_parts_a_marker_from_its_text() {
        let found = walk(
            b"BT /F1 12 Tf 20 80 Td (  Apples and) Tj ET \
              BT /F1 12 Tf 2 Tc 5 Tw 50 Tz 20 60 Td (  Apples and) Tj ET \
              BT /F1 12 Tf 1 0 0 1 20 40 Tm (3.) Tj 1 0 0 1 40 40 Tm (Plums) Tj ET",
        );
        // Tc adds 2 after each glyph and Tw 5 more after each space, and Tz halves the whole
        // advance (9.4.4): two leading spaces, six glyphs of the first word, twelve glyphs and
        // three spaces in all.
        let (plain, spaced) = (&found[0], &found[1]);
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(near(spaced.x - 20.0, (plain.x - 20.0 + 14.0) / 2.0), "{found:?}");
        assert!(near(spaced.word, (plain.word + 12.0) / 2.0), "{found:?}");
        assert!(near(spaced.end - 20.0, (plain.end - 20.0 + 39.0) / 2.0), "{found:?}");
        assert!(plain.x > 20.0 && plain.word > 0.0);
        // A `Tm` that stays on the baseline still parts `3.` from `Plums`.
        assert_eq!(found[2].marker.map(|m| (m.value, m.alone)), Some((3, false)));
    }

    #[test]
    fn a_tj_adjustment_before_the_first_glyph_moves_where_the_text_starts() {
        let found = walk(b"BT /F1 12 Tf 20 100 Td [0 (1. Apples)] TJ ET BT /F1 12 Tf 20 85 Td [-1000 (2. Pears)] TJ ET");
        assert!(found[1].x > found[0].x, "{found:?}");
        assert_eq!(found[0].x, 20.0);
    }
}
