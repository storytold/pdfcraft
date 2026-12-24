// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Rich text field values: the XHTML `/RV` and the CSS `/DS` of a text field (ISO 32000-1
//! §12.7.3.4, Tables 223–225), read into styled runs, written back, flattened to the plain `/V`,
//! carried across a plain-text edit ([`restyle`]) and drawn in the field's appearance.
//!
//! Only the Table 223 elements (`body`, `p`, `span`, `b`, `i`) and Table 225 properties are
//! modelled. Other markup keeps its text and is listed in [`RichText::ignored`].

mod draw;
mod edit;
mod write;

pub use draw::RichStylePrecedence;
pub(crate) use draw::{Area, RichLayout, draw_field};
pub use edit::{FlatText, flat_text, restyle};
pub(crate) use edit::{RvWrite, rv_after};
pub use write::to_xhtml;

use pdfcraft_cos::{Document, Object, PdfString};

use crate::{Field, FieldKind};

/// The deepest element nesting a rich value may have.
pub const MAX_RICH_DEPTH: usize = 32;
/// The largest rich value read, in bytes.
pub const MAX_RICH_BYTES: usize = 1 << 20;
/// The most runs one rich value may hold; more is refused, so drawing it stays bounded.
pub const MAX_RICH_RUNS: usize = 4096;
/// The most bytes of `font-family` names the runs of one rich value may hold between them, each run
/// holding its own copy of the style it inherits.
pub const MAX_RICH_STYLE_BYTES: usize = 1 << 20;
/// The most `font-family` names one declaration keeps, and the most characters of each.
const MAX_FAMILY_NAMES: usize = 16;
const MAX_FAMILY_NAME_CHARS: usize = 64;
/// The longest `/DS` read, in bytes; a longer one is not applied.
pub const MAX_DS_BYTES: usize = 16 * 1024;
/// The most entries [`RichText::ignored`] keeps.
const MAX_IGNORED: usize = 64;

/// Table 225 `text-align`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Table 225 `font-stretch`, narrowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stretch {
    UltraCondensed,
    ExtraCondensed,
    Condensed,
    SemiCondensed,
    Normal,
    SemiExpanded,
    Expanded,
    ExtraExpanded,
    UltraExpanded,
}

/// The Table 225 properties set on a run; `None` (or an empty family) is unset and inherits.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Style {
    pub align: Option<Align>,
    /// `vertical-align` in points, positive raising the text.
    pub baseline_shift_pt: Option<f64>,
    pub size_pt: Option<f64>,
    pub italic: Option<bool>,
    /// 100..=900 in steps of 100.
    pub weight: Option<u16>,
    /// `font-family` names in preference order, unquoted.
    pub family: Vec<String>,
    /// DeviceRGB, each 0..=1.
    pub color: Option<[f64; 3]>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub stretch: Option<Stretch>,
}

impl Style {
    /// Set every property `other` sets.
    pub fn overlay(&mut self, other: &Self) {
        fn take<T: Clone>(slot: &mut Option<T>, v: &Option<T>) {
            if v.is_some() {
                slot.clone_from(v);
            }
        }
        take(&mut self.align, &other.align);
        take(&mut self.baseline_shift_pt, &other.baseline_shift_pt);
        take(&mut self.size_pt, &other.size_pt);
        take(&mut self.italic, &other.italic);
        take(&mut self.weight, &other.weight);
        if !other.family.is_empty() {
            self.family.clone_from(&other.family);
        }
        take(&mut self.color, &other.color);
        take(&mut self.underline, &other.underline);
        take(&mut self.strikethrough, &other.strikethrough);
        take(&mut self.stretch, &other.stretch);
    }
}

/// Text in one style, in paragraph `paragraph` (0-based, one per `<p>`).
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub style: Style,
    pub paragraph: usize,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum RichTextError {
    #[error("the rich text value is not well-formed XML: {0}")]
    MalformedXml(String),
    #[error("the rich text value's root element is {found:?}, not <body>")]
    RootNotBody { found: String },
    #[error("the rich text value nests elements deeper than {limit} levels")]
    TooDeep { limit: usize },
    #[error("the rich text value is {len} bytes, over the {limit}-byte limit")]
    TooLarge { len: usize, limit: usize },
    #[error("the rich text value has more than {limit} styled runs")]
    TooManyRuns { limit: usize },
    #[error("the rich text value's runs hold more than {limit} bytes of font names between them")]
    StyleTooLarge { limit: usize },
}

/// A parsed rich value: its runs, and the markup and properties read but not modelled.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct RichText {
    pub runs: Vec<Run>,
    /// Unknown elements as `<name>`, unknown properties by name, unreadable ones as `name: value`;
    /// the first 64.
    pub ignored: Vec<String>,
}

/// The runs of rich value `rv`, cascaded over the default style `ds` (a `/DS` declaration list).
pub fn parse(rv: &str, ds: Option<&str>) -> Result<Vec<Run>, RichTextError> {
    parse_noting(rv, ds).map(|rt| rt.runs)
}

/// [`parse`], keeping what was read but not modelled.
///
/// Runs come in document order with empty ones dropped, except that a last paragraph with no
/// text is one empty run (`<p>a</p><p></p>` is two lines). Whitespace-only text directly inside
/// `<body>` (indentation between paragraphs) is not content.
pub fn parse_noting(rv: &str, ds: Option<&str>) -> Result<RichText, RichTextError> {
    parse_with(rv, ds, craft_xml::UnknownEntity::Literal, false)
}

/// [`parse_noting`] for a value being filled in: an entity XML does not define (`&nbsp;`) is an
/// error naming it, and a second root element or text after the root is refused, where reading a
/// file keeps the entity as literal text and stops at the first root.
pub fn parse_filled(rv: &str, ds: Option<&str>) -> Result<RichText, RichTextError> {
    parse_with(rv, ds, craft_xml::UnknownEntity::Error, true)
}

fn parse_with(rv: &str, ds: Option<&str>, unknown: craft_xml::UnknownEntity, whole: bool) -> Result<RichText, RichTextError> {
    if rv.len() > MAX_RICH_BYTES {
        return Err(RichTextError::TooLarge { len: rv.len(), limit: MAX_RICH_BYTES });
    }
    let mut options = craft_xml::Options { strict_end_tags: true, strict: whole, unknown_entity: unknown, ..craft_xml::Options::local() };
    // One above ours, so a too-deep value is reported as such rather than as malformed XML.
    options.limits.max_depth = MAX_RICH_DEPTH.saturating_add(2);
    options.limits.max_input = MAX_RICH_BYTES;
    let root = options.parse(rv.as_bytes()).map_err(|e| RichTextError::MalformedXml(e.to_string()))?;
    if root.local() != "body" {
        return Err(RichTextError::RootNotBody { found: root.name.clone() });
    }
    let mut ignored = Vec::new();
    if ds.is_some_and(|d| d.len() > MAX_DS_BYTES) {
        note(&mut ignored, "default style: too long".into());
    }
    let mut base = ds.filter(|d| d.len() <= MAX_DS_BYTES).map(|d| parse_declarations(d, &mut ignored)).unwrap_or_default();
    // The root's own `style` sits between the defaults and everything inside it.
    if let Some(decl) = root.attr("style") {
        base.overlay(&parse_declarations(decl, &mut ignored));
    }
    let mut w = Walk { paragraph: 0, started: false, last_p_style: base.clone(), runs: Vec::new(), style_bytes: 0, ignored };
    w.walk(&root, &base, 0)?;
    let last_text = w.runs.iter().rev().find(|r| !r.text.is_empty());
    let trailing_blank = w.started && last_text.is_none_or(|r| r.paragraph < w.paragraph);
    w.runs.retain(|r| !r.text.is_empty());
    if trailing_blank {
        let style = w.last_p_style.clone();
        w.charge(&style)?;
        w.runs.push(Run { text: String::new(), style, paragraph: w.paragraph });
    }
    Ok(RichText { runs: w.runs, ignored: w.ignored })
}

/// A `/DS` declaration list as a style.
pub fn parse_style(ds: &str) -> Style {
    if ds.len() > MAX_DS_BYTES {
        return Style::default();
    }
    parse_declarations(ds, &mut Vec::new())
}

fn note(ignored: &mut Vec<String>, what: String) {
    if ignored.len() < MAX_IGNORED && !ignored.contains(&what) {
        ignored.push(what);
    }
}

struct Walk {
    paragraph: usize,
    started: bool,
    last_p_style: Style,
    runs: Vec<Run>,
    /// The `font-family` bytes of the runs so far.
    style_bytes: usize,
    ignored: Vec<String>,
}

impl Walk {
    fn walk(&mut self, el: &craft_xml::El, inherited: &Style, depth: usize) -> Result<(), RichTextError> {
        if depth > MAX_RICH_DEPTH {
            return Err(RichTextError::TooDeep { limit: MAX_RICH_DEPTH });
        }
        for node in &el.children {
            match node {
                craft_xml::Node::Text(t) | craft_xml::Node::CData(t) => {
                    if depth == 0 && t.trim().is_empty() {
                        continue;
                    }
                    self.started = true;
                    // A carriage return (`&#xD;`) is a line break: the text after it is a new paragraph.
                    for (n, part) in t.replace("\r\n", "\r").split('\r').enumerate() {
                        if n > 0 {
                            self.paragraph = self.paragraph.saturating_add(1);
                        }
                        if !part.is_empty() {
                            self.push_run(part, inherited)?;
                        }
                    }
                }
                craft_xml::Node::El(child) => self.element(child, inherited, depth)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Count one more run in `style` against the run and style-size limits.
    fn charge(&mut self, style: &Style) -> Result<(), RichTextError> {
        if self.runs.len() >= MAX_RICH_RUNS {
            return Err(RichTextError::TooManyRuns { limit: MAX_RICH_RUNS });
        }
        let family_bytes: usize = style.family.iter().map(String::len).sum();
        self.style_bytes = self.style_bytes.saturating_add(family_bytes);
        if self.style_bytes > MAX_RICH_STYLE_BYTES {
            return Err(RichTextError::StyleTooLarge { limit: MAX_RICH_STYLE_BYTES });
        }
        Ok(())
    }

    fn push_run(&mut self, text: &str, style: &Style) -> Result<(), RichTextError> {
        self.charge(style)?;
        self.runs.push(Run { text: text.to_owned(), style: style.clone(), paragraph: self.paragraph });
        Ok(())
    }

    fn element(&mut self, child: &craft_xml::El, inherited: &Style, depth: usize) -> Result<(), RichTextError> {
        let name = child.local();
        // A `<p>` after any text or `<p>` starts a paragraph, so a leading empty `<p></p>` counts.
        if name == "p" && self.started {
            self.paragraph = self.paragraph.saturating_add(1);
        }
        // The element's own meaning first, then its `style`, so the nearer declaration wins.
        let mut style = inherited.clone();
        match name {
            "b" => style.weight = Some(700),
            "i" => style.italic = Some(true),
            "body" | "p" | "span" => {}
            // A line break inside a paragraph: what follows is a new paragraph.
            "br" => {
                self.started = true;
                self.paragraph = self.paragraph.saturating_add(1);
            }
            other => note(&mut self.ignored, format!("<{other}>")),
        }
        if let Some(decl) = child.attr("style") {
            style.overlay(&parse_declarations(decl, &mut self.ignored));
        }
        if name == "p" {
            self.started = true;
            self.last_p_style = style.clone();
        }
        self.walk(child, &style, depth.saturating_add(1))
    }
}

fn parse_declarations(s: &str, ignored: &mut Vec<String>) -> Style {
    let mut style = Style::default();
    for decl in s.split(';') {
        let Some((name, value)) = decl.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let read = match name.as_str() {
            "text-align" => set(&mut style.align, parse_align(value)),
            "vertical-align" => set(&mut style.baseline_shift_pt, parse_pt(value)),
            "font-size" => set(&mut style.size_pt, parse_pt(value).filter(|v| *v > 0.0)),
            "font-style" => set(&mut style.italic, parse_italic(value)),
            "font-weight" => set(&mut style.weight, parse_weight(value)),
            "font-family" => {
                style.family = parse_family(value);
                true
            }
            "font" => {
                apply_font_shorthand(value, &mut style);
                true
            }
            "color" => set(&mut style.color, parse_color(value)),
            "text-decoration" => apply_text_decoration(value, &mut style),
            "font-stretch" => set(&mut style.stretch, parse_stretch(value)),
            _ => {
                note(ignored, name);
                continue;
            }
        };
        if !read {
            note(ignored, format!("{name}: {value}"));
        }
    }
    style
}

fn set<T>(slot: &mut Option<T>, value: Option<T>) -> bool {
    let read = value.is_some();
    // An unreadable declaration is dropped, as CSS does: an earlier readable one stands.
    if read {
        *slot = value;
    }
    read
}

fn parse_align(v: &str) -> Option<Align> {
    match v.to_ascii_lowercase().as_str() {
        "left" => Some(Align::Left),
        "center" => Some(Align::Center),
        "right" => Some(Align::Right),
        _ => None,
    }
}

/// A length in points, the `pt` unit optional.
fn parse_pt(v: &str) -> Option<f64> {
    let t = v.trim();
    let num = t.strip_suffix("pt").unwrap_or(t).trim();
    num.parse::<f64>().ok().filter(|f| f.is_finite())
}

fn parse_italic(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "italic" => Some(true),
        "normal" => Some(false),
        _ => None,
    }
}

fn parse_weight(v: &str) -> Option<u16> {
    match v.to_ascii_lowercase().as_str() {
        "normal" => Some(400),
        "bold" => Some(700),
        n => n.parse::<u16>().ok().filter(|w| (100..=900).contains(w) && w % 100 == 0),
    }
}

fn parse_family(v: &str) -> Vec<String> {
    v.split(',')
        .map(|f| f.trim().trim_matches(['"', '\'']).trim().chars().take(MAX_FAMILY_NAME_CHARS).collect::<String>())
        .filter(|f| !f.is_empty())
        .take(MAX_FAMILY_NAMES)
        .collect()
}

/// `font: [style] [weight] [size] family…`: the style and weight keywords lead; a size (`14pt`,
/// or `14pt/16pt`) is read wherever it stands, before or after the family; the other tokens are
/// the family list.
fn apply_font_shorthand(v: &str, style: &mut Style) {
    let mut family = String::new();
    for tok in v.split_whitespace() {
        let size = tok.split('/').next().unwrap_or(tok);
        if family.is_empty() {
            if let Some(i) = parse_italic(tok) {
                style.italic = Some(i);
                continue;
            }
            if let Some(w) = parse_weight(tok) {
                style.weight = Some(w);
                continue;
            }
        }
        let sized = size.strip_suffix("pt").is_some() || family.is_empty();
        if let Some(p) = sized.then_some(size).and_then(parse_pt).filter(|p| *p > 0.0) {
            style.size_pt = Some(p);
            continue;
        }
        if !family.is_empty() {
            family.push(' ');
        }
        family.push_str(tok);
    }
    let names = parse_family(&family);
    if !names.is_empty() {
        style.family = names;
    }
}

fn apply_text_decoration(v: &str, style: &mut Style) -> bool {
    let mut all_read = true;
    for tok in v.split_whitespace() {
        match tok.to_ascii_lowercase().as_str() {
            "underline" => style.underline = Some(true),
            "line-through" => style.strikethrough = Some(true),
            "none" => {
                style.underline = Some(false);
                style.strikethrough = Some(false);
            }
            _ => all_read = false,
        }
    }
    all_read
}

fn parse_stretch(v: &str) -> Option<Stretch> {
    Some(match v.to_ascii_lowercase().as_str() {
        "ultra-condensed" => Stretch::UltraCondensed,
        "extra-condensed" => Stretch::ExtraCondensed,
        "condensed" => Stretch::Condensed,
        "semi-condensed" => Stretch::SemiCondensed,
        "normal" => Stretch::Normal,
        "semi-expanded" => Stretch::SemiExpanded,
        "expanded" => Stretch::Expanded,
        "extra-expanded" => Stretch::ExtraExpanded,
        "ultra-expanded" => Stretch::UltraExpanded,
        _ => return None,
    })
}

/// `#rrggbb` or `rgb(r, g, b)` (0..=255 each) as DeviceRGB.
fn parse_color(v: &str) -> Option<[f64; 3]> {
    let t = v.trim();
    if let Some(hex) = t.strip_prefix('#') {
        if hex.len() != 6 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let c = |i: usize| hex.get(i..i.saturating_add(2)).and_then(|h| u8::from_str_radix(h, 16).ok()).map(|b| f64::from(b) / 255.0);
        return Some([c(0)?, c(2)?, c(4)?]);
    }
    let lower = t.to_ascii_lowercase();
    let inner = lower.strip_prefix("rgb(")?.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').collect();
    let [r, g, b] = parts.as_slice() else {
        return None;
    };
    let c = |p: &str| p.trim().parse::<u8>().ok().map(|b| f64::from(b) / 255.0);
    Some([c(r)?, c(g)?, c(b)?])
}

/// A field's stored rich value: `/RV` and `/DS` decoded as text strings (a stream `/RV`
/// through its filters).
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRichValue {
    pub rv: String,
    pub ds: Option<String>,
}

/// The rich value text field `f` holds, if any: read whether or not the RichText flag is set,
/// as a value written beside a cleared flag still says how the text looks. `None` for other
/// kinds, no `/RV`, or a stream `/RV` that won't decode.
pub fn field_rich_value(doc: &Document, f: &Field) -> Option<FieldRichValue> {
    if f.kind != FieldKind::Text {
        return None;
    }
    let field = doc.get(f.obj);
    let d = field.as_dict()?;
    let rv = text_of(doc, d.get(b"RV")?, MAX_RICH_BYTES)?;
    let ds = d.get(b"DS").and_then(|o| text_of(doc, o, MAX_DS_BYTES));
    Some(FieldRichValue { rv, ds })
}

/// A string or stream as a text string (UTF-16BE or UTF-8 with a byte order mark, else
/// PDFDocEncoding).
fn text_of(doc: &Document, o: &Object, limit: usize) -> Option<String> {
    match &*doc.resolve(o) {
        Object::String(s) => Some(s.to_text()).filter(|t| t.len() <= limit),
        Object::Stream(s) => s.decoded_within(limit).ok().map(|b| PdfString::literal(b).to_text()),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
