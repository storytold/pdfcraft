//! Text measurement and line breaking with the standard 14 fonts that stand in for the
//! template's typefaces (no font programs are embedded in dynamic XFA forms, and none are
//! bundled here). Thai is measured as the Thai face shapes it, as it is drawn.

use crate::model::{AdjacentMargins, Font, HAlign, Para, Rect, RichText, Run};
use pdfcraft_fonts::{Std14, shaped_text};

/// The standard-14 family a typeface maps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Family {
    Helvetica,
    Courier,
    Times,
}

impl Family {
    pub fn of(typeface: &str) -> Family {
        let t = typeface.to_ascii_lowercase();
        // Preserve the pitch of common form fonts, including PostScript family
        // names with a style suffix. Both line breaking and drawing use this face.
        let family = t.split_once('-').map_or(t.as_str(), |(name, _)| name);
        if t.contains("courier")
            || t.contains("mono")
            || matches!(family, "consolas" | "lucida console" | "lucidaconsole" | "menlo" | "monaco" | "source code pro" | "sourcecodepro")
        {
            Family::Courier
        } else if t.contains("times")
            || t.contains("georgia")
            || t.contains("garamond")
            || t.contains("minion")
            || matches!(family, "cambria" | "palatino" | "palatino linotype" | "palatinolinotype" | "book antiqua" | "bookantiqua")
            || t.contains("serif") && !t.contains("sans")
        {
            Family::Times
        } else {
            Family::Helvetica
        }
    }

    /// The standard-14 font this family draws in, as `bold` and `italic` ask.
    pub fn std14(self, bold: bool, italic: bool) -> Std14 {
        match (self, bold, italic) {
            (Family::Helvetica, false, false) => Std14::Helvetica,
            (Family::Helvetica, true, false) => Std14::HelveticaBold,
            (Family::Helvetica, false, true) => Std14::HelveticaOblique,
            (Family::Helvetica, true, true) => Std14::HelveticaBoldOblique,
            (Family::Courier, false, false) => Std14::Courier,
            (Family::Courier, true, false) => Std14::CourierBold,
            (Family::Courier, false, true) => Std14::CourierOblique,
            (Family::Courier, true, true) => Std14::CourierBoldOblique,
            (Family::Times, false, false) => Std14::TimesRoman,
            (Family::Times, true, false) => Std14::TimesBold,
            (Family::Times, false, true) => Std14::TimesItalic,
            (Family::Times, true, true) => Std14::TimesBoldItalic,
        }
    }

    /// The PDF base font name for a face.
    pub fn base_font(self, bold: bool, italic: bool) -> &'static str {
        self.std14(bold, italic).base_font()
    }

    /// The resource name used in content streams and `/DA` strings (Acrobat's conventions).
    pub fn resource_name(self, bold: bool, italic: bool) -> &'static str {
        match (self, bold, italic) {
            (Family::Helvetica, false, false) => "Helv",
            (Family::Helvetica, true, false) => "HeBo",
            (Family::Helvetica, false, true) => "HeOb",
            (Family::Helvetica, true, true) => "HeBO",
            (Family::Courier, false, false) => "Cour",
            (Family::Courier, true, false) => "CoBo",
            (Family::Courier, false, true) => "CoOb",
            (Family::Courier, true, true) => "CoBO",
            (Family::Times, false, false) => "TiRo",
            (Family::Times, true, false) => "TiBo",
            (Family::Times, false, true) => "TiIt",
            (Family::Times, true, true) => "TiBI",
        }
    }
}

/// A resolved face: family, weight, posture, size and colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub family: Family,
    pub bold: bool,
    pub italic: bool,
    pub size: f64,
    pub color: [f64; 3],
    pub underline: bool,
    /// Horizontal scale of the glyphs (`fontHorizontalScale`), as a fraction: widths are
    /// measured at it and the text is written with `Tz`.
    pub h_scale: f64,
}

impl Face {
    /// The face a resolved font is drawn in: the standard-14 family its typeface maps to,
    /// with its size and horizontal scale clamped to a drawable range.
    pub fn of(font: &Font) -> Face {
        Face {
            family: Family::of(&font.typeface),
            bold: font.bold,
            italic: font.italic,
            size: font.size.clamp(1.0, 300.0),
            color: font.color.0,
            underline: font.underline,
            h_scale: font.h_scale.clamp(0.01, 10.0),
        }
    }

    /// This face with what a rich-text run sets in place of its own: weight, posture,
    /// underline, size and horizontal scale. The family and color stay.
    pub fn with_run(&self, run: &Run) -> Face {
        Face {
            family: self.family,
            bold: run.bold.unwrap_or(self.bold),
            italic: run.italic.unwrap_or(self.italic),
            size: run.size.unwrap_or(self.size).clamp(1.0, 300.0),
            color: self.color,
            underline: run.underline.unwrap_or(self.underline),
            h_scale: run.h_scale.unwrap_or(self.h_scale).clamp(0.01, 10.0),
        }
    }

    /// This face as designed, without a horizontal scale: field text is drawn by the forms
    /// layer, whose appearances have none, so it is measured that way too.
    pub fn unscaled(self) -> Face {
        Face { h_scale: 1.0, ..self }
    }

    /// The resource name of this face's standard font, as content streams and `/DA` strings
    /// refer to it.
    pub fn resource_name(&self) -> &'static str {
        self.family.resource_name(self.bold, self.italic)
    }

    /// Advance of `s` at this face's size: the standard-14 font it is drawn in, at that font's
    /// own widths (ISO 32000-2 Annex D) and encoded as it is written, then the horizontal scale.
    /// Thai is drawn shaped from the Thai face (see `pdf.rs`), so it is measured that way.
    pub fn width(&self, s: &str) -> f64 {
        #[cfg(test)]
        MEASURED.with(|m| m.set(m.get().saturating_add(s.len() as u64)));
        let std14 = self.family.std14(self.bold, self.italic);
        shaped_text::thai_width(s, self.size, |t, size| std14.text_width(t, size)) * self.h_scale
    }
}

// Bytes of text measured on this thread, for tests that bound layout work.
#[cfg(test)]
thread_local! {
    pub(crate) static MEASURED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Default line height: XFA's font leading for the standard faces.
pub fn line_height(size: f64) -> f64 {
    size * 1.15
}

/// One positioned piece of text, ready to emit.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub x: f64,
    /// Baseline, top-left based (y grows downwards).
    pub baseline: f64,
    pub text: String,
    pub face: Face,
    /// Where the text links to (its run's `<a href>`), as the template writes it, shared with the
    /// link's other spans.
    pub link: Option<std::sync::Arc<str>>,
}

/// A laid-out block of text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub spans: Vec<Span>,
    /// Height used, from the top of the box.
    pub height: f64,
}

#[derive(Clone, Debug)]
struct Word {
    text: String,
    face: Face,
    width: f64,
    /// The link of the run the word came from, shared, not copied, so a long link over many
    /// words costs one address.
    link: Option<std::sync::Arc<str>>,
}

/// The width of `w` without the spaces it ends with: what it takes at the end of a line, where
/// a space is never drawn.
fn ink_width(w: &Word) -> f64 {
    let ink = w.text.trim_end_matches(' ');
    if ink.len() == w.text.len() { w.width } else { w.face.width(ink) }
}

/// Most bytes of embedded field values one text block shows, as much as a text of its own
/// holds: a value embedded over and over is expanded only so far.
pub(crate) const MAX_EMBEDDED: usize = 1 << 20;

/// The longest prefix of `s` at most `max` bytes long that ends on a character boundary.
pub fn prefix(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let end = s.char_indices().map(|(i, _)| i).take_while(|i| *i <= max).last().unwrap_or(0);
    s.get(..end).unwrap_or_default()
}

/// Break the runs of a paragraph into words (spaces stay attached to the word before them).
/// Embedded values take from `embed_left` bytes and are cut when it runs out; `embed` is asked
/// for at most that many bytes of each.
fn words(runs: &[Run], base: &Face, embed: &dyn Fn(&str, usize) -> String, embed_left: &mut usize) -> Vec<Word> {
    let mut out = Vec::new();
    for run in runs {
        let face = base.with_run(run);
        let text: String = match &run.embed {
            Some(_) if *embed_left == 0 => String::new(),
            Some(id) => {
                let mut v = embed(id, *embed_left);
                if v.len() > *embed_left {
                    v = prefix(&v, *embed_left).to_string();
                }
                *embed_left = embed_left.saturating_sub(v.len());
                v
            }
            None => run
                .text
                .chars()
                .filter_map(|c| match c {
                    '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}' | '\u{2009}' | '\u{202F}' | '\u{3000}' => Some(' '),
                    '\u{00AD}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' => None,
                    '\u{2010}'..='\u{2013}' => Some('-'),
                    '\u{2018}' | '\u{2019}' => Some('\''),
                    _ => Some(c),
                })
                .collect(),
        };
        let mut cur = String::new();
        for ch in text.chars() {
            cur.push(ch);
            if ch == ' ' {
                let width = face.width(&cur);
                out.push(Word { text: std::mem::take(&mut cur), face: face.clone(), width, link: run.link.clone() });
            }
        }
        if !cur.is_empty() {
            let width = face.width(&cur);
            out.push(Word { text: cur, face, width, link: run.link.clone() });
        }
    }
    out
}

/// A line of words, `width` wide, its tallest face `size`; `first` when it is its paragraph's
/// first line (and takes the first-line indent).
struct Line {
    words: Vec<Word>,
    width: f64,
    size: f64,
    first: bool,
}

impl Line {
    fn new(size: f64, first: bool) -> Line {
        Line { words: Vec::new(), width: 0.0, size, first }
    }

    fn push(&mut self, w: Word) {
        self.size = self.size.max(w.face.size);
        self.width += w.width;
        self.words.push(w);
    }
}

/// A line as it is drawn: from `x` past the box's left edge, in `room`, `height` tall, after
/// `above` and before `below` (its paragraph's space, on its first and last line). `margins`
/// says which of the two are a rich-text `p`'s own margins (above, below).
struct Placed {
    line: Line,
    x: f64,
    room: f64,
    align: HAlign,
    height: f64,
    above: f64,
    below: f64,
    margins: (bool, bool),
}

/// Lay `rich` out inside `rect` with `para` and `base` face. `embed` resolves embedded fields to
/// their text. Returns the spans (absolute coordinates) and the height the text takes.
pub fn layout(rich: &RichText, rect: Rect, para: &Para, base: &Face, embed: &dyn Fn(&str, usize) -> String) -> Block {
    // Every paragraph's words first, in order, so embedded fields share one text budget as they
    // did paragraph by paragraph.
    let mut embed_left = MAX_EMBEDDED;
    let paragraphs: Vec<Vec<Word>> = rich.paragraphs.iter().map(|p| words(&p.runs, base, embed, &mut embed_left)).collect();
    // The hang depends on the widest glyph of all the text, so every paragraph hangs alike.
    let widest = paragraphs.iter().flatten().map(widest_glyph).fold(1.0, f64::max);
    let mut lines: Vec<Placed> = Vec::new();
    let mut start: Option<(crate::model::ParaSpec, Para)> = None;
    for (pi, (p, ws)) in rich.paragraphs.iter().zip(paragraphs).enumerate() {
        let flow = Flow {
            // The text's first line starts a paragraph, even after a leading `br`.
            starts: pi == 0 || !p.line_break,
            // A `br` goes on with the paragraph: no space between the two.
            goes_on: rich.paragraphs.get(pi + 1).is_some_and(|n| n.line_break),
            keep_blank: pi + 1 < rich.paragraphs.len(),
            margins: (
                p.para.space_above.is_some() || p.para.percents.space_above.is_some() || p.para.ems.space_above.is_some(),
                p.para.space_below.is_some() || p.para.percents.space_below.is_some() || p.para.ems.space_below.is_some(),
            ),
        };
        // Each paragraph is set in the container's `para` as its own style changes it. A line
        // after a `br` in the same style goes on with its paragraph's margins as they were
        // resolved, though its first word (a space's width) may be in another font.
        let resolved = match &start {
            Some((spec, at)) if !flow.starts && *spec == p.para => at.clone(),
            _ => para.apply(&p.para).resolved(rect.w, space_width(&ws, base), base.size),
        };
        if flow.starts || start.is_none() {
            start = Some((p.para.clone(), resolved.clone()));
        }
        let para = resolved;
        lines.extend(place(ws, rect.w, &para, base.size, widest, flow));
    }
    combine_margins(&mut lines, para.adjacent_margins);
    let total: f64 = lines.iter().map(|l| l.above + l.height + l.below).sum();
    let start_y = match para.v_align {
        crate::model::VAlign::Top => rect.y,
        crate::model::VAlign::Middle => rect.y + ((rect.h - total) / 2.0).max(0.0),
        crate::model::VAlign::Bottom => rect.y + (rect.h - total).max(0.0),
    };
    let mut spans = Vec::new();
    let mut y = start_y;
    for placed in lines {
        y += placed.above;
        let (height, below) = (placed.height, placed.below);
        draw(placed, rect.x, y, &mut spans);
        y += height + below;
    }
    Block { spans, height: total }
}

/// One paragraph's `margin-bottom` and the next one's `margin-top`, where they meet, made the
/// space `how` gives. Space from the container's `para` adds whatever `how` says.
fn combine_margins(lines: &mut [Placed], how: AdjacentMargins) {
    for i in 1..lines.len() {
        let Some((done, rest)) = lines.split_at_mut_checked(i) else { break };
        let (Some(prev), Some(next)) = (done.last_mut(), rest.first_mut()) else { continue };
        if prev.margins.1 && next.margins.0 {
            next.above = how.between(prev.below, next.above);
            prev.below = 0.0;
        }
    }
}

/// Where a paragraph sits in the text: `starts` when its first line starts a paragraph (not
/// after a `br`), `goes_on` when a `br` continues it after, `keep_blank` to keep the line of a
/// paragraph with no words. `margins` says which of its space is its `p`'s own margin (above,
/// below).
#[derive(Clone, Copy)]
struct Flow {
    starts: bool,
    goes_on: bool,
    keep_blank: bool,
    margins: (bool, bool),
}

/// The lines of a paragraph whose words are `ws`, in a box `width` wide, set in `para` (the
/// container's with the paragraph's own style applied) at the base font `size`; `widest` is the
/// widest glyph of all the text. A paragraph with no line still takes its space above and below.
fn place(ws: Vec<Word>, width: f64, para: &Para, size: f64, widest: f64, flow: Flow) -> Vec<Placed> {
    // A negative textIndent is a hanging indent: the first line starts left of the others. It
    // never starts left of the box, so the others move in to make room, as other viewers lay
    // such labels out; never so far that a line after the first has no room for the widest
    // glyph, however wide the hang.
    let hang = (-para.text_indent).min((width - para.margin_right - widest).max(0.0));
    let (margin_left, first_indent) = indents(para, hang);
    let avail = (width - margin_left - para.margin_right).max(1.0);
    let above = if flow.starts { para.space_above } else { 0.0 };
    let below = if flow.goes_on { 0.0 } else { para.space_below };
    let plines = wrap(ws, avail, first_indent, Line::new(size, flow.starts), flow.keep_blank);
    if plines.is_empty() {
        return vec![Placed {
            line: Line::new(size, false),
            x: margin_left,
            room: avail,
            align: para.h_align,
            height: 0.0,
            above,
            below,
            margins: flow.margins,
        }];
    }
    let count = plines.len();
    plines
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            let indent = if line.first { first_indent } else { 0.0 };
            Placed {
                x: margin_left + indent,
                room: avail - indent,
                align: para.h_align,
                height: para.line_height.unwrap_or_else(|| line_height(line.size)),
                above: if i == 0 { above } else { 0.0 },
                below: if i + 1 == count { below } else { 0.0 },
                margins: (i == 0 && flow.margins.0, i + 1 == count && flow.margins.1),
                line,
            }
        })
        .collect()
}

/// `ws` broken into lines `avail` wide, starting with `line`; a first line has `first_indent`
/// less room. `keep_blank` keeps the line of a paragraph with no words.
fn wrap(ws: Vec<Word>, avail: f64, first_indent: f64, mut line: Line, keep_blank: bool) -> Vec<Line> {
    let size = line.size;
    let mut out = Vec::new();
    let mut first_in_para = true;
    let room = |first: bool| avail - if first { first_indent } else { 0.0 };
    for w in ws {
        // A word fits when what it draws does: the spaces after it would end the line. Spaces
        // alone draw nothing, so they always stay on the line (keeping their width, so a word
        // after them still starts past them).
        let ink = ink_width(&w);
        let blank = w.text.trim_end_matches(' ').is_empty();
        let fits = blank || line.width + ink <= room(line.first) || line.words.is_empty() && ink <= room(line.first);
        if !fits && !line.words.is_empty() {
            out.push(std::mem::replace(&mut line, Line::new(size, false)));
        }
        first_in_para = false;
        if ink > room(line.first) && line.words.is_empty() {
            // A word longer than a line: break it by character, a Thai vowel or tone mark
            // staying on its letter. The piece's advance grows by each character's (widths add up),
            // so no prefix is measured again.
            let mut piece = String::new();
            let mut advance = 0.0;
            for ch in char_clusters(&w.text) {
                let ch_width = w.face.width(ch);
                piece.push_str(ch);
                advance += ch_width;
                if advance > room(line.first) && piece.len() > ch.len() {
                    piece.truncate(piece.len() - ch.len());
                    let width = w.face.width(&piece);
                    line.push(Word { text: std::mem::take(&mut piece), face: w.face.clone(), width, link: w.link.clone() });
                    out.push(std::mem::replace(&mut line, Line::new(size, false)));
                    piece.push_str(ch);
                    advance = ch_width;
                }
            }
            if !piece.is_empty() {
                let width = w.face.width(&piece);
                line.push(Word { text: piece, face: w.face.clone(), width, link: w.link.clone() });
            }
            continue;
        }
        line.push(w);
    }
    if !line.words.is_empty() || first_in_para && keep_blank {
        out.push(line);
    }
    out
}

/// Add the spans of `placed`, whose top is at `y`, in a box whose left edge is at `left`.
fn draw(placed: Placed, left: f64, y: f64, spans: &mut Vec<Span>) {
    let Placed { line, x: start_x, room, align, height: lh, .. } = placed;
    // Trailing spaces don't count for alignment: those of the last word with ink, and any words
    // of spaces alone after it.
    let mut trailing = 0.0;
    for w in line.words.iter().rev() {
        let ink = ink_width(w);
        trailing += w.width - ink;
        if !w.text.trim_end_matches(' ').is_empty() {
            break;
        }
    }
    let used = (line.width - trailing).max(0.0);
    let mut x = left + start_x;
    x += match align {
        HAlign::Left | HAlign::Justify => 0.0,
        HAlign::Center => ((room - used) / 2.0).max(0.0),
        HAlign::Right => (room - used).max(0.0),
    };
    // Baseline: ascent sits about 0.8 of the size below the line top for these faces.
    let baseline = y + lh - (lh - line.size * 0.8).max(0.0) / 2.0 - line.size * 0.08;
    // Words of one face and one link make one span, so a link's text is a span of its own.
    let mut run: Option<Span> = None;
    for w in line.words {
        match &mut run {
            Some(s) if s.face == w.face && s.link == w.link => s.text.push_str(&w.text),
            _ => {
                if let Some(s) = run.take() {
                    x += s.face.width(&s.text);
                    spans.push(s);
                }
                run = Some(Span { x, baseline, text: w.text, face: w.face, link: w.link });
            }
        }
    }
    if let Some(s) = run.take() {
        spans.push(s);
    }
}

/// The width `rich` takes with no line wrapped (its longest paragraph, with the paragraph's
/// margins and first-line indent): how wide a box without an explicit width grows. A margin or
/// indent in `%` of the box's width is of the width this returns.
pub fn natural_width(rich: &RichText, para: &Para, base: &Face, embed: &dyn Fn(&str, usize) -> String) -> f64 {
    let mut embed_left = MAX_EMBEDDED;
    let paragraphs: Vec<Vec<Word>> = rich.paragraphs.iter().map(|p| words(&p.runs, base, embed, &mut embed_left)).collect();
    fit_width(paragraphs.len(), |box_w| unwrapped_width(rich, &paragraphs, para, base, box_w))
}

/// The width the longest of `rich`'s unwrapped lines (`paragraphs` are their words) takes in a
/// box `box_w` wide. Margins are resolved as [`layout`] resolves them: a line after a `br` in
/// the same style keeps its paragraph's. Unwrapped, every line is a paragraph's first line or a
/// line after a `br`; the hang is as wide as asked, since the box will be as wide as this.
fn unwrapped_width(rich: &RichText, paragraphs: &[Vec<Word>], para: &Para, base: &Face, box_w: f64) -> f64 {
    let mut start: Option<(&crate::model::ParaSpec, Para)> = None;
    let mut widest: f64 = 0.0;
    for (pi, (p, ws)) in rich.paragraphs.iter().zip(paragraphs).enumerate() {
        let starts = pi == 0 || !p.line_break;
        let resolved = match &start {
            Some((spec, at)) if !starts && **spec == p.para => at.clone(),
            _ => para.apply(&p.para).resolved(box_w, space_width(ws, base), base.size),
        };
        if starts || start.is_none() {
            start = Some((&p.para, resolved.clone()));
        }
        let (margin_left, first_indent) = indents(&resolved, -resolved.text_indent);
        let indent = if starts { first_indent } else { 0.0 };
        let width = ws.iter().map(|w| w.width).sum::<f64>();
        widest = widest.max(margin_left + indent + width + resolved.margin_right);
    }
    widest
}

/// Steps [`fit_width`] takes at most per line: each passes at least one kink in `wants`, and a
/// line has at most two (a `%` value and a hang).
const FIT_STEPS_PER_LINE: usize = 2;

/// Steps [`fit_width`] takes at most in all, so very many lines don't make it slow; past them it
/// takes the width the last step asks for.
const MAX_FIT_STEPS: usize = 64;

/// About the least box width `w` that holds what `wants(w)` asks for, never narrower than the
/// width without anything in `%` (`wants(0)`). With margins and indent in `%` adding up to `p`
/// of the box, a line `T` wide with fixed margins `F` needs `(T + F) / (1 - p)`. When the `%` add
/// up to 100 or more no width holds it, and the width without them is taken. `lines` is how many
/// lines `wants` takes the widest of.
fn fit_width(lines: usize, wants: impl Fn(f64) -> f64) -> f64 {
    let bare = wants(0.0).max(0.0);
    let mut w = bare;
    for _ in 0..lines.saturating_mul(FIT_STEPS_PER_LINE).saturating_add(FIT_STEPS_PER_LINE).min(MAX_FIT_STEPS) {
        let need = wants(w);
        if need <= w + 1e-9 {
            return w;
        }
        let slope = wants(w + 1.0) - need;
        let next = w + (need - w) / (1.0 - slope);
        if slope >= 1.0 || slope.is_nan() || !next.is_finite() {
            return bare;
        }
        w = next;
    }
    w.max(wants(w))
}

/// The width of a space in the font of a paragraph whose words are `ws` (its first word's, or
/// `base` when it has none).
fn space_width(ws: &[Word], base: &Face) -> f64 {
    ws.first().map_or(base, |w| &w.face).width(" ")
}

/// The width of the widest glyph `w` draws (spaces draw nothing).
fn widest_glyph(w: &Word) -> f64 {
    char_clusters(&w.text).filter(|c| *c != " ").map(|c| w.face.width(c)).fold(0.0, f64::max)
}

/// `s` split where a line may break inside a word: before each character but a Thai vowel or
/// tone mark drawn on the letter before it ([`shaped_text::joins_previous`]), and not after a
/// Thai leading vowel (U+0E40..U+0E44), which is written before its consonant.
fn char_clusters(s: &str) -> impl Iterator<Item = &str> {
    let mut rest = s;
    std::iter::from_fn(move || {
        let mut chars = rest.char_indices().peekable();
        // Leading vowels stay with the consonant that follows them.
        while chars.next_if(|(_, c)| matches!(u32::from(*c), 0x0E40..=0x0E44)).is_some() {}
        if rest.is_empty() {
            return None;
        }
        chars.next();
        let end = chars.find(|(_, c)| !shaped_text::joins_previous(*c)).map_or(rest.len(), |(i, _)| i);
        let (cluster, tail) = rest.split_at(end);
        rest = tail;
        Some(cluster)
    })
}

/// The left margin of a paragraph's lines and where its first line starts from them, for a
/// hanging indent of `hang` (the negative textIndent, as far as the box allows): the first line
/// never starts left of the box, so the other lines move in to make room.
/// Without a negative textIndent the margins are as given (a negative marginLeft still moves
/// every line left) and the first line's indent is the textIndent, at least 0.
fn indents(para: &Para, hang: f64) -> (f64, f64) {
    if para.text_indent >= 0.0 || para.text_indent.is_nan() {
        return (para.margin_left, para.text_indent.max(0.0));
    }
    let margin_left = para.margin_left.max(hang);
    (margin_left, para.text_indent.max(-margin_left))
}

/// Height `rich` needs at `width` (for boxes without an explicit height).
pub fn measure_height(rich: &RichText, width: f64, para: &Para, base: &Face, embed: &dyn Fn(&str, usize) -> String) -> f64 {
    let p = Para { v_align: crate::model::VAlign::Top, ..para.clone() };
    layout(rich, Rect::new(0.0, 0.0, width.max(1.0), 0.0), &p, base, embed).height
}

/// Plain text as rich text (paragraphs split on line breaks; a carriage return and line feed
/// together are one break, as form data often holds them).
pub fn plain(text: &str) -> RichText {
    RichText {
        paragraphs: text
            .replace("\r\n", "\n")
            .split(['\n', '\r', '\u{2028}', '\u{2029}'])
            .map(|l| crate::model::Paragraph { runs: vec![Run { text: l.to_string(), ..Run::default() }], ..Default::default() })
            .collect(),
    }
}

#[test]
fn fallback_metrics_preserve_columns_and_serif_wrapping() {
    let face = |name: &str| Face::of(&Font { typeface: name.into(), ..Font::default() });
    let height = |name: &str, width| measure_height(&plain("iiii iiii"), width, &Para::default(), &face(name), &|_, _| String::new());
    let sans = face("Arial");
    let fixed = face("Courier");
    let width = (sans.width("iiii iiii") + fixed.width("iiii iiii")) / 2.0;
    for name in ["Consolas", "Lucida Console", "Menlo-Bold", "SourceCodePro-Regular"] {
        assert_eq!(face(name).width("iiii"), face(name).width("WWWW"), "{name}");
        assert!(height(name, width) > height("Arial", width), "{name}");
    }
    let serif_width = (sans.width("iiii iiii") + face("Times").width("iiii iiii")) / 2.0;
    for name in ["Cambria", "Palatino Linotype", "Book Antiqua"] {
        assert!(height(name, serif_width) > height("sans-serif", serif_width), "{name}");
    }
}
