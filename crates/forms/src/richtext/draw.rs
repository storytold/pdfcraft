// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! A rich text field's appearance: its runs drawn in their own standard-14 faces, sizes,
//! colours and decorations, paragraph by paragraph (ISO 32000-1 §12.7.3.3 and §12.7.3.4).

use pdfcraft_cos::{Dict, Document, Object};
use pdfcraft_fonts::{Std14, Std14Match, literal, win_ansi};

use super::{Align, Run, Stretch, Style, edit, field_rich_value, parse_noting, parse_style};
use crate::appearance::{Overflow, ParsedDa, auto_text_size_by, fmt};
use crate::{Field, FieldKind, acroform, flags};

/// Which of `/DS` and `/DA` styles a run that sets neither font, size nor colour itself. The
/// standard does not order them; [`StyleFirst`](Self::StyleFirst), the default, follows the
/// rich value's own default style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum RichStylePrecedence {
    /// `/DS`, then `/DA`.
    #[default]
    StyleFirst,
    /// `/DA`, then `/DS`, for family, size and colour; the rest always comes from `/DS`.
    DefaultAppearanceFirst,
}

/// The widget box a rich value is laid out in, in form space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Area {
    pub width: f64,
    pub height: f64,
    /// Inset from the edges to the text.
    pub pad: f64,
    /// Border width; text below it is cut off.
    pub border: f64,
    /// `/Q`: 0 left, 1 centred, 2 right.
    pub quadding: i64,
}

/// The text operators (`BT` … `ET` and decoration fills), their font resources and how the text
/// overflows the box.
pub(crate) struct Drawn {
    pub body: Vec<u8>,
    pub fonts: Dict,
    pub overflow: Option<Overflow>,
}

/// The most blank paragraphs drawn for one field.
const MAX_BLANK_LINES: usize = 4096;
/// Wrapped lines kept: a field shows far fewer, and an oversized word makes a line a character.
const MAX_LINES: usize = 8192;
/// The smallest size drawn, so every line moves down and every word has width.
const MIN_SIZE: f64 = 0.5;
/// Line spacing, as a multiple of the line's largest size, as plain text fields are drawn.
const LEADING: f64 = 1.15;
/// How far glyphs reach below the baseline and above it, in multiples of the size.
const DESCENT: f64 = 0.207;
const ASCENT: f64 = 0.718;

/// Draw text field `f` from its rich value when that value says `text` (the same words; line
/// breaks and spacing aside) and every character is one the standard fonts hold. `None` draws
/// `text` plain: no rich value, one that won't parse or says something else (a Format script's
/// output), a password or comb field, or characters only the plain appearance's fallback faces
/// draw.
pub(crate) fn draw_field(doc: &Document, f: &Field, text: &str, da: &ParsedDa, area: &Area, precedence: RichStylePrecedence) -> Option<Drawn> {
    RichLayout::new(doc, f, text, da, area, precedence)?.draw()
}

/// A text field's runs and what they are drawn with, for drawing them and for asking whether
/// another text still fits the box in the same styles.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RichLayout {
    runs: Vec<Run>,
    fallback: Fallback,
    area: Area,
    multiline: bool,
}

impl RichLayout {
    /// The layout of `f`'s rich value, when it is drawn rich (see [`draw_field`]).
    pub(crate) fn new(doc: &Document, f: &Field, text: &str, da: &ParsedDa, area: &Area, precedence: RichStylePrecedence) -> Option<Self> {
        if f.kind != FieldKind::Text || f.has(flags::PASSWORD) || f.is_comb() || pdfcraft_fonts::first_undrawable(text).is_some() {
            return None;
        }
        let rich = field_rich_value(doc, f)?;
        let runs = parse_noting(&rich.rv, None).ok()?.runs;
        let flat = edit::flat_text(&runs, edit::FlatText::ParagraphLines);
        if !flat.split_whitespace().eq(text.split_whitespace()) {
            return None;
        }
        let fallback = Fallback {
            ds: rich.ds.as_deref().map(parse_style).unwrap_or_default(),
            da_face: da_face(doc, &da.font),
            da_size: Some(da.size).filter(|s| *s > 0.0),
            auto_size: 12.0,
            da_color: da.color.clone(),
            precedence,
        };
        let mut layout = Self { runs, fallback, area: *area, multiline: f.has(flags::MULTILINE) };
        layout.spans()?;
        if layout.fallback.da_size.is_none() {
            layout.fallback.auto_size = layout.auto_size();
        }
        Some(layout)
    }

    fn inner_w(&self) -> f64 {
        (self.area.width - 2.0 * self.area.pad).max(1.0)
    }

    fn spans(&self) -> Option<Vec<Span>> {
        self.runs.iter().map(|r| self.fallback.span(r)).collect()
    }

    /// The wrapped lines, and whether the layout limits left some of the text out.
    fn lines_cut(&self, spans: &[Span]) -> (Vec<Line>, bool) {
        if self.multiline { wrap(spans, self.inner_w()) } else { (one_line(spans), false) }
    }

    fn lines(&self, spans: &[Span]) -> Vec<Line> {
        self.lines_cut(spans).0
    }

    /// The automatic size: the runs that take it are measured as they are drawn, in their own
    /// faces, at a trial size.
    fn auto_size(&self) -> f64 {
        let at = |size: f64| Self { fallback: Fallback { auto_size: size, ..self.fallback.clone() }, ..self.clone() };
        let line_width = |size: f64| {
            let t = at(size);
            t.spans().map_or(f64::INFINITY, |spans| one_line(&spans).iter().map(|l| l.width).fold(0.0, f64::max))
        };
        let height = |size: f64| {
            let t = at(size);
            t.spans().map_or(f64::INFINITY, |spans| t.lines(&spans).iter().map(|l| l.size(&spans) * LEADING).sum())
        };
        auto_text_size_by(self.inner_w(), self.area.height - 2.0 * self.area.pad, self.multiline, line_width, height)
    }

    fn draw(&self) -> Option<Drawn> {
        let spans = self.spans()?;
        let (lines, cut) = self.lines_cut(&spans);
        Some(emit(&spans, &lines, cut, &self.area, self.inner_w(), self.multiline))
    }

    /// Whether `text`, its characters styled as the runs' (see [`restyle`](super::restyle)), is
    /// drawn without running past the box. An automatic size counts as full only at its smallest.
    pub(crate) fn fits(&self, text: &str) -> bool {
        let Some(runs) = edit::restyle(&self.runs, text) else { return false };
        let mut fallback = self.fallback.clone();
        if fallback.da_size.is_none() {
            fallback.auto_size = 4.0;
        }
        let edited = Self { runs, fallback, ..self.clone() };
        edited.draw().is_some_and(|d| d.overflow.is_none())
    }
}

/// What a run that leaves a property unset is drawn with.
#[derive(Debug, Clone, PartialEq)]
struct Fallback {
    ds: Style,
    /// `None` when the `/DA` font is not a standard one, which these appearances can't use.
    da_face: Option<Std14>,
    /// `None` for an automatic `/DA` size.
    da_size: Option<f64>,
    /// The size a run that takes the automatic one is drawn at.
    auto_size: f64,
    da_color: String,
    precedence: RichStylePrecedence,
}

/// A run ready to draw.
struct Span {
    text: String,
    face: Std14,
    size: f64,
    color: String,
    underline: bool,
    strike: bool,
    rise: f64,
    /// Horizontal scale, percent.
    scale: f64,
    paragraph: usize,
    align: Option<Align>,
}

impl Span {
    fn width(&self, text: &str) -> f64 {
        self.face.text_width(text, self.size) * self.scale / 100.0
    }
}

impl Fallback {
    /// `None` when the run would take the `/DA` font and that font is not a standard one.
    fn span(&self, run: &Run) -> Option<Span> {
        let own = &run.style;
        let mut style = self.ds.clone();
        style.overlay(own);
        let ds_face = || family_of(&self.ds.family);
        let (face, size, color) = match self.precedence {
            RichStylePrecedence::StyleFirst => (
                family_of(&own.family).or_else(ds_face).or(self.da_face)?,
                own.size_pt.or(self.ds.size_pt).or(self.da_size).unwrap_or(self.auto_size),
                own.color.or(self.ds.color).map_or_else(|| self.da_color.clone(), rgb),
            ),
            RichStylePrecedence::DefaultAppearanceFirst => (
                family_of(&own.family).or(self.da_face).or_else(ds_face)?,
                own.size_pt.or(self.da_size).or(self.ds.size_pt).unwrap_or(self.auto_size),
                own.color.map_or_else(|| self.da_color.clone(), rgb),
            ),
        };
        // What the run leaves unset stays as the chosen face has it.
        let (face_bold, face_italic) = face_traits(face);
        let bold = style.weight.map_or(face_bold, |w| w >= 600);
        let italic = style.italic.unwrap_or(face_italic);
        Some(Span {
            text: run.text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect(),
            face: styled(face, bold, italic),
            size: size.clamp(MIN_SIZE, 300.0),
            color,
            underline: style.underline == Some(true),
            strike: style.strikethrough == Some(true),
            rise: style.baseline_shift_pt.unwrap_or(0.0).clamp(-300.0, 300.0),
            scale: style.stretch.map_or(100.0, stretch_percent),
            paragraph: run.paragraph,
            align: style.align,
        })
    }
}

fn rgb([r, g, b]: [f64; 3]) -> String {
    format!("{} {} {} rg", fmt(r), fmt(g), fmt(b))
}

/// CSS's `font-stretch` keywords as percentages, drawn as horizontal scaling.
fn stretch_percent(s: Stretch) -> f64 {
    match s {
        Stretch::UltraCondensed => 50.0,
        Stretch::ExtraCondensed => 62.5,
        Stretch::Condensed => 75.0,
        Stretch::SemiCondensed => 87.5,
        Stretch::Normal => 100.0,
        Stretch::SemiExpanded => 112.5,
        Stretch::Expanded => 125.0,
        Stretch::ExtraExpanded => 150.0,
        Stretch::UltraExpanded => 200.0,
    }
}

/// The standard-14 text face the `/DA` font names through the form's `/DR`; Helvetica when
/// `/DR` has no such font. `None` for a font the form carries itself (an embedded program, or
/// any font that is not Type 1) or whose name only hints at a standard face.
fn da_face(doc: &Document, name: &[u8]) -> Option<Std14> {
    let dr_font = || {
        let af = acroform(doc)?;
        let dr = doc.resolve(af.get(b"DR")?);
        let fonts = doc.resolve(dr.as_dict()?.get(b"Font")?);
        Some(doc.resolve(fonts.as_dict()?.get(name)?))
    };
    let Some(font) = dr_font() else { return Some(Std14::Helvetica) };
    let font = font.as_dict()?;
    if font.name(b"Subtype") != Some(b"Type1".as_slice()) {
        return None;
    }
    if let Some(desc) = font.get(b"FontDescriptor").map(|o| doc.resolve(o))
        && desc.as_dict().is_some_and(|d| [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"].iter().any(|k| d.contains(k)))
    {
        return None;
    }
    let base = String::from_utf8_lossy(font.name(b"BaseFont")?).into_owned();
    standard_face(&base)
}

/// The standard-14 text face `base` names, not one it only hints at.
fn standard_face(base: &str) -> Option<Std14> {
    match Std14::recognise(base)? {
        (face, Std14Match::Alias) => text_face(face),
        (_, Std14Match::FamilyHint) => None,
    }
}

/// The first family in `list` a standard-14 text face stands for.
fn family_of(list: &[String]) -> Option<Std14> {
    list.iter().find_map(|name| family_face(name))
}

fn family_face(name: &str) -> Option<Std14> {
    let key: String = name.chars().filter(|c| !matches!(c, ' ' | '-' | '\'' | '"')).flat_map(char::to_lowercase).collect();
    match key.as_str() {
        "helvetica" | "sansserif" | "arial" | "arialmt" => Some(Std14::Helvetica),
        "times" | "timesroman" | "serif" | "timesnewroman" | "timesnewromanpsmt" => Some(Std14::TimesRoman),
        "courier" | "monospace" | "couriernew" | "couriernewpsmt" => Some(Std14::Courier),
        _ => standard_face(&key),
    }
}

/// `face` unless it is a symbol face, which can't draw WinAnsi text.
fn text_face(face: Std14) -> Option<Std14> {
    (!matches!(face, Std14::Symbol | Std14::ZapfDingbats)).then_some(face)
}

/// Whether `face` is a bold member of its family, and whether an oblique or italic one.
fn face_traits(face: Std14) -> (bool, bool) {
    use Std14::{
        CourierBold, CourierBoldOblique, CourierOblique, HelveticaBold, HelveticaBoldOblique, HelveticaOblique, TimesBold, TimesBoldItalic,
        TimesItalic,
    };
    let bold = matches!(face, HelveticaBold | HelveticaBoldOblique | TimesBold | TimesBoldItalic | CourierBold | CourierBoldOblique);
    let italic = matches!(face, HelveticaOblique | HelveticaBoldOblique | TimesItalic | TimesBoldItalic | CourierOblique | CourierBoldOblique);
    (bold, italic)
}

/// `face`'s family in the wanted weight and slant.
fn styled(face: Std14, bold: bool, italic: bool) -> Std14 {
    use Std14::{
        Courier, CourierBold, CourierBoldOblique, CourierOblique, Helvetica, HelveticaBold, HelveticaBoldOblique, HelveticaOblique, TimesBold,
        TimesBoldItalic, TimesItalic, TimesRoman,
    };
    let family = match face {
        Helvetica | HelveticaBold | HelveticaOblique | HelveticaBoldOblique => [Helvetica, HelveticaBold, HelveticaOblique, HelveticaBoldOblique],
        TimesRoman | TimesBold | TimesItalic | TimesBoldItalic => [TimesRoman, TimesBold, TimesItalic, TimesBoldItalic],
        Courier | CourierBold | CourierOblique | CourierBoldOblique => [Courier, CourierBold, CourierOblique, CourierBoldOblique],
        other => return other,
    };
    let [regular, b, i, bi] = family;
    match (bold, italic) {
        (false, false) => regular,
        (true, false) => b,
        (false, true) => i,
        (true, true) => bi,
    }
}

/// A line to draw: pieces of spans (span index, text) and the paragraph it belongs to.
#[derive(Default)]
struct Line {
    pieces: Vec<(usize, String)>,
    paragraph: usize,
    /// The size of a line with no pieces (a blank paragraph).
    blank_size: f64,
    /// Wrapped from the line before, in the same paragraph.
    continued: bool,
    /// The pieces' width, kept as they are pushed.
    width: f64,
    /// Whether a piece has more than spaces.
    texted: bool,
}

impl Line {
    fn measure(&self, spans: &[Span]) -> f64 {
        self.pieces.iter().filter_map(|(i, t)| spans.get(*i).map(|s| s.width(t))).sum()
    }

    fn size(&self, spans: &[Span]) -> f64 {
        self.pieces.iter().filter_map(|(i, _)| spans.get(*i).map(|s| s.size)).fold(self.blank_size, f64::max)
    }

    /// How far the line's glyphs reach above and below its baseline, text rise included.
    fn extent(&self, spans: &[Span]) -> (f64, f64) {
        let blank = self.blank_size;
        self.pieces
            .iter()
            .filter_map(|(i, _)| spans.get(*i))
            .fold((ASCENT * blank, -DESCENT * blank), |(top, bottom), s| (top.max(s.rise + ASCENT * s.size), bottom.min(s.rise - DESCENT * s.size)))
    }

    fn push(&mut self, spans: &[Span], span: usize, text: &str) {
        self.width += spans.get(span).map_or(0.0, |s| s.width(text));
        self.texted |= !text.trim().is_empty();
        match self.pieces.last_mut() {
            Some((i, t)) if *i == span => t.push_str(text),
            _ => self.pieces.push((span, text.to_owned())),
        }
    }

    fn trim_end(&mut self, spans: &[Span]) {
        while let Some((_, t)) = self.pieces.last_mut() {
            let kept = t.trim_end().len();
            t.truncate(kept);
            if !t.is_empty() {
                break;
            }
            self.pieces.pop();
        }
        self.width = self.measure(spans);
    }
}

/// Every span on one line, paragraphs joined by a space.
fn one_line(spans: &[Span]) -> Vec<Line> {
    let mut line = Line::default();
    let mut last = spans.first().map_or(0, |s| s.paragraph);
    for (i, s) in spans.iter().enumerate() {
        if s.paragraph != last && line.texted {
            line.push(spans, i, " ");
        }
        last = s.paragraph;
        line.push(spans, i, &s.text);
        line.blank_size = line.blank_size.max(s.size);
    }
    vec![line]
}

/// A piece of a paragraph's text: spaces, or a word as the (span, text) pieces between spaces, so
/// a word whose style changes mid-way stays whole.
enum Token<'a> {
    Space(usize, &'a str),
    Word(Vec<(usize, &'a str)>),
}

/// The tokens of `spans[from..to]`, one paragraph.
fn tokens(spans: &[Span], from: usize, to: usize) -> Vec<Token<'_>> {
    let mut out: Vec<Token<'_>> = Vec::new();
    let mut open = false;
    for (i, s) in spans.iter().enumerate().take(to).skip(from) {
        for piece in words(&s.text) {
            if piece.trim().is_empty() {
                out.push(Token::Space(i, piece));
                open = false;
            } else if let (true, Some(Token::Word(parts))) = (open, out.last_mut()) {
                parts.push((i, piece));
            } else {
                out.push(Token::Word(vec![(i, piece)]));
                open = true;
            }
        }
    }
    out
}

/// The spans wrapped at word boundaries to `width`, a paragraph starting a line and a skipped
/// paragraph a blank line; with whether the line limits left text out.
fn wrap(spans: &[Span], width: f64) -> (Vec<Line>, bool) {
    let mut lines: Vec<Line> = Vec::new();
    let mut blanks_left = MAX_BLANK_LINES;
    let mut next_paragraph = 0usize;
    let mut offset = 0usize;
    let mut cut = false;
    for group in spans.chunk_by(|a, b| a.paragraph == b.paragraph) {
        let from = offset;
        offset = offset.saturating_add(group.len());
        let Some(head) = group.first() else { continue };
        if lines.len() >= MAX_LINES {
            break;
        }
        let wanted = head.paragraph.saturating_sub(next_paragraph);
        let blanks = wanted.min(blanks_left);
        cut |= blanks < wanted;
        blanks_left = blanks_left.saturating_sub(blanks);
        for k in 0..blanks {
            lines.push(Line { paragraph: next_paragraph.saturating_add(k), blank_size: head.size, ..Line::default() });
        }
        next_paragraph = head.paragraph.saturating_add(1);
        let mut l = Line { paragraph: head.paragraph, blank_size: head.size, ..Line::default() };
        for token in tokens(spans, from, offset) {
            if lines.len() >= MAX_LINES {
                break;
            }
            place(&mut lines, &mut l, token, spans, width);
        }
        l.trim_end(spans);
        lines.push(l);
    }
    let cut = cut || spans.len() > offset || lines.len() >= MAX_LINES;
    (lines, cut)
}

/// Put `token` on line `l`, starting a new line first when it does not fit.
fn place(lines: &mut Vec<Line>, l: &mut Line, token: Token<'_>, spans: &[Span], width: f64) {
    match token {
        // A wrapped line starts at its first word.
        Token::Space(..) if l.continued && l.pieces.is_empty() => {}
        Token::Space(i, text) => l.push(spans, i, text),
        Token::Word(parts) => {
            let w: f64 = parts.iter().filter_map(|(i, t)| spans.get(*i).map(|s| s.width(t))).sum();
            if l.texted && l.width + w > width + 0.01 {
                break_line(lines, l, spans);
            }
            if w <= width + 0.01 {
                for (i, t) in parts {
                    l.push(spans, i, t);
                }
                return;
            }
            // A word wider than the line is split between characters.
            for (i, t) in parts {
                for ch in t.chars() {
                    if lines.len() >= MAX_LINES {
                        return;
                    }
                    let piece = ch.to_string();
                    let cw = spans.get(i).map_or(0.0, |s| s.width(&piece));
                    if l.texted && l.width + cw > width + 0.01 {
                        break_line(lines, l, spans);
                    }
                    l.push(spans, i, &piece);
                }
            }
        }
    }
}

/// Finish line `l` and start the next one of its paragraph.
fn break_line(lines: &mut Vec<Line>, l: &mut Line, spans: &[Span]) {
    l.trim_end(spans);
    let paragraph = l.paragraph;
    lines.push(std::mem::replace(l, Line { paragraph, continued: true, ..Line::default() }));
}

/// `text` as alternating runs of spaces and of other characters.
fn words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<bool> = None;
    for (i, c) in text.char_indices() {
        let space = c == ' ';
        if prev.is_some_and(|p| p != space) {
            out.extend(text.get(start..i));
            start = i;
        }
        prev = Some(space);
    }
    out.extend(text.get(start..).filter(|t| !t.is_empty()));
    out
}

/// The operators for `lines` in `area`, top to bottom; the overflow as plain fields report it.
fn emit(spans: &[Span], lines: &[Line], cut: bool, area: &Area, inner_w: f64, multiline: bool) -> Drawn {
    let mut body = b"BT\n".to_vec();
    let mut marks = String::new();
    let mut fonts = Dict::new();
    let mut overflow = None;
    let mut room = 0usize;
    let first = lines.first().map_or(0.0, |l| l.size(spans));
    let first_extent = lines.first().map_or((0.0, 0.0), |l| l.extent(spans));
    let mut y = if multiline {
        area.height - area.pad - 0.85 * first
    } else {
        let ink = first_extent.0 - first_extent.1;
        let room_h = area.height - 2.0 * area.border;
        if ink > room_h + 0.01 {
            overflow = Some(Overflow::High { height: ink, room: room_h, size: first });
        }
        (area.height - ink) / 2.0 - first_extent.1
    };
    let mut prev_size = first;
    for (n, line) in lines.iter().enumerate() {
        let size = line.size(spans);
        if n > 0 {
            // From the line above's descent to this line's ascent, plus the leading.
            y -= size * (LEADING - DESCENT) + prev_size * DESCENT;
        }
        prev_size = size;
        if y < -size {
            break;
        }
        let (top, bottom) = line.extent(spans);
        if y + bottom >= area.border - 0.01 && (!multiline || y + top <= area.height - area.border + 0.01) {
            room = room.saturating_add(1);
        }
        let lw = line.width;
        if overflow.is_none() && lw > inner_w + 0.01 {
            overflow = Some(Overflow::Wide { width: lw, room: inner_w, size });
        }
        let align = line.pieces.first().and_then(|(i, _)| spans.get(*i)).and_then(|s| s.align);
        let mut x = match (align, area.quadding) {
            (Some(Align::Center), _) | (None, 1) => area.pad + (inner_w - lw) / 2.0,
            (Some(Align::Right), _) | (None, 2) => area.width - area.pad - lw,
            _ => area.pad,
        };
        for (i, text) in &line.pieces {
            let Some(s) = spans.get(*i) else { continue };
            let name = font_resource(&mut fonts, s.face);
            body.extend(
                format!("/{name} {} Tf\n{}\n{} Tz\n{} Ts\n1 0 0 1 {} {} Tm\n", fmt(s.size), s.color, fmt(s.scale), fmt(s.rise), fmt(x), fmt(y))
                    .into_bytes(),
            );
            body.extend(literal(&win_ansi(text)));
            body.extend_from_slice(b" Tj\n");
            let w = s.width(text);
            let thick = (0.05 * s.size).max(0.5);
            for (on, dy) in [(s.underline, -0.12), (s.strike, 0.25)] {
                if on && !text.trim().is_empty() {
                    let ly = y + s.rise + dy * s.size;
                    marks.push_str(&format!("{}\n{} {} {} {} re f\n", s.color, fmt(x), fmt(ly), fmt(w), fmt(thick)));
                }
            }
            x += w;
        }
    }
    body.extend_from_slice(b"ET\n");
    body.extend(marks.into_bytes());
    if multiline && (room < lines.len() || (cut && overflow.is_none())) {
        let size = lines.iter().map(|l| l.size(spans)).fold(0.0, f64::max);
        // Text left out by the layout limits is at least one more line.
        let total = lines.len().saturating_add(usize::from(cut && room >= lines.len()));
        overflow = Some(Overflow::Tall { lines: total, room, size });
    }
    Drawn { body, fonts, overflow }
}

/// The resource name for `face` in `fonts`, adding its WinAnsi Type 1 dictionary.
fn font_resource(fonts: &mut Dict, face: Std14) -> String {
    let name: String = face.base_font().chars().filter(|c| *c != '-').collect();
    if !fonts.contains(name.as_bytes()) {
        let mut f = Dict::new();
        f.set(b"Type".to_vec(), Object::name("Font"));
        f.set(b"Subtype".to_vec(), Object::name("Type1"));
        f.set(b"BaseFont".to_vec(), Object::name(face.base_font()));
        f.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        fonts.set(name.as_bytes().to_vec(), Object::Dict(f));
    }
    name
}
