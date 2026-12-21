//! Formatting inside a comment's body (#3737, #5929): bold, italic, underline, superscript,
//! subscript, text colour and font size on stretches of the text a comment's pop-up and the
//! Comments panel show. The plain text stays in `/Contents`, which every viewer reads; the
//! formatting goes in `/RC`, the rich-text string of ISO 32000-2 §12.7.4.3 (an XHTML subset), and
//! is read back from it, so it survives saving and reopening.
//!
//! Text boxes (`/FreeText`) keep their own `/DS` and `/RC` ([`super::modify`]) and are refused.

mod parse;

use super::lookup::{annot_ref, annots, is_comment_dict, page_refs};
use super::modify::touch;
use super::types::{Meta, Rgb};
use super::{AnnotError, Dict, Document, ObjRef, Object, PdfString};
use parse::parse_rich;
use std::collections::HashMap;

/// The most runs one body takes.
pub const MAX_RUNS: usize = 2_000;
/// The most characters one body takes.
pub const MAX_CHARS: usize = 100_000;
/// `/RC` read past this many bytes is not read (it bounds the work of a hostile file).
const MAX_RC_BYTES: usize = 1 << 20;
/// An `/RC` of more bytes than this gives more than `MAX_RC_BYTES` of text (UTF-16 takes at most
/// two bytes for each byte UTF-8 writes, plus its byte order mark), so it is refused unconverted.
const MAX_RC_RAW_BYTES: usize = 2 * MAX_RC_BYTES + 2;
/// The font size range a run may have, in points.
pub const SIZE_RANGE: std::ops::RangeInclusive<f64> = 1.0..=400.0;

/// Raised or lowered text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Script {
    #[default]
    Normal,
    Super,
    Sub,
}

/// A stretch of a comment's text with one formatting. Colour and size are `None` where the
/// comment's own apply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub script: Script,
    pub color: Option<Rgb>,
    pub size: Option<f64>,
}

impl Run {
    pub fn plain(text: &str) -> Run {
        Run { text: text.to_string(), ..Run::default() }
    }

    fn same_look(&self, other: &Run) -> bool {
        self.bold == other.bold
            && self.italic == other.italic
            && self.underline == other.underline
            && self.script == other.script
            && self.color == other.color
            && self.size == other.size
    }
}

/// Give a comment the formatted body `runs`: `/Contents` becomes their text, `/RC` their look.
/// A body without text clears the comment's text, as `set_contents` with "" does. Refused for a
/// text box, and for a body that is too long or has a size outside `SIZE_RANGE` (the comment is
/// left as it is).
pub fn set_rich_contents(doc: &mut Document, page: usize, index: usize, runs: &[Run], meta: &Meta) -> Result<(), AnnotError> {
    // Everything that can be refused is checked before `annot_ref`, which rewrites `/Annots` to
    // make an inline comment an object of its own.
    let entry = BodyReader::new(0).entry(doc, page, index)?;
    let is_text_box = match doc.resolve(&entry).as_dict() {
        Some(d) if is_comment_dict(d) => d.name(b"Subtype") == Some(b"FreeText"),
        _ => return Err(AnnotError::NoSuchAnnotation { page, index }),
    };
    if is_text_box {
        return Err(AnnotError::Unsupported("text box".into()));
    }
    let rc = rich_string(runs)?;
    let (_, r) = annot_ref(doc, page, index)?;
    let plain: String = runs.iter().map(|run| run.text.as_str()).collect();
    doc.update_dict(r, |d| {
        if plain.is_empty() {
            d.remove(b"Contents");
            d.remove(b"RC");
        } else {
            d.set(b"Contents".to_vec(), PdfString::text(&plain));
            d.set(b"RC".to_vec(), PdfString::text(&rc));
        }
        touch(d, meta);
    })?;
    Ok(())
}

/// The formatted body of the comment at `(page, index)`: the runs of its `/RC`, or `None` when it
/// has no rich text, or its rich text does not give the plain text in `/Contents` (another
/// program changed one of them). A text box keeps its own `/RC`, which `set_rich_contents` refuses
/// to write, so it has no body here either.
pub fn rich_contents(doc: &Document, page: usize, index: usize) -> Result<Option<Vec<Run>>, AnnotError> {
    // One body never reads past `MAX_RC_RAW_BYTES`, so this allowance never runs out.
    Ok(match BodyReader::new(MAX_RC_RAW_BYTES).read(doc, page, index)? {
        Body::Formatted(runs) => Some(runs),
        Body::Plain | Body::Unread => None,
    })
}

/// What [`BodyReader::read`] found in a comment's body.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// No formatting: no rich text, rich text that does not give `/Contents`, or a text box.
    Plain,
    Formatted(Vec<Run>),
    /// Rich text left unread: reading it would pass the reader's allowance.
    Unread,
}

/// Reads the formatted bodies of many comments within one allowance of rich-text bytes, so a file
/// whose comments all point at one large `/RC` stream, or many large ones, cannot multiply the
/// work of listing them.
///
/// A reader reads one unchanged document: it keeps the page list and each page's `/Annots` it has
/// read, so listing comments walks the page tree once and copies each page's list once, however
/// replies and their comments are spread over pages.
pub struct BodyReader {
    left: usize,
    pages: Option<Vec<ObjRef>>,
    page_annots: HashMap<usize, Vec<Object>>,
}

impl BodyReader {
    pub fn new(bytes: usize) -> BodyReader {
        BodyReader { left: bytes, pages: None, page_annots: HashMap::new() }
    }

    /// The body of the comment at `(page, index)`, as [`rich_contents`] reads it.
    pub fn read(&mut self, doc: &Document, page: usize, index: usize) -> Result<Body, AnnotError> {
        let entry = self.entry(doc, page, index)?;
        let obj = doc.resolve(&entry);
        let d = obj.as_dict().filter(|d| is_comment_dict(d)).ok_or(AnnotError::NoSuchAnnotation { page, index })?;
        if d.name(b"Subtype") == Some(b"FreeText") {
            return Ok(Body::Plain);
        }
        Ok(match self.rc_text(doc, d) {
            Err(Unread) => Body::Unread,
            Ok(rc) => rc.and_then(|rc| runs_of(doc, d, &rc)).map_or(Body::Plain, Body::Formatted),
        })
    }

    /// The `/Annots` entry at `(page, index)`, from the kept page list and annotation lists.
    fn entry(&mut self, doc: &Document, page: usize, index: usize) -> Result<Object, AnnotError> {
        if !self.page_annots.contains_key(&page) {
            let pages = match &self.pages {
                Some(pages) => pages,
                None => self.pages.insert(page_refs(doc)?),
            };
            let p = *pages.get(page).ok_or(AnnotError::NoSuchPage(page))?;
            self.page_annots.insert(page, annots(doc, p));
        }
        self.page_annots.get(&page).and_then(|list| list.get(index)).cloned().ok_or(AnnotError::NoSuchAnnotation { page, index })
    }

    /// The text of `/RC`, a text string or a text stream (ISO 32000-2 §12.7.4.3), or `None` when it
    /// is neither or too long to read. What is read is charged to the allowance.
    fn rc_text(&mut self, doc: &Document, d: &Dict) -> Result<Option<String>, Unread> {
        let Some(rc) = d.get(b"RC") else { return Ok(None) };
        match &*doc.resolve(rc) {
            Object::String(s) if s.bytes.len() > MAX_RC_RAW_BYTES => Ok(None),
            Object::String(s) if s.bytes.len() > self.left => Err(Unread),
            Object::String(s) => {
                self.left -= s.bytes.len();
                Ok(Some(s.to_text()))
            }
            Object::Stream(s) => {
                let limit = MAX_RC_RAW_BYTES.min(self.left);
                match s.decoded_within(limit).ok().filter(|b| b.len() <= limit) {
                    Some(bytes) => {
                        self.left -= bytes.len();
                        Ok(Some(PdfString::literal(bytes).to_text()))
                    }
                    // Decoding stopped at what is left: whether the whole would have been readable
                    // is unknown, and nothing more is read.
                    None if limit < MAX_RC_RAW_BYTES => {
                        self.left = 0;
                        Err(Unread)
                    }
                    None => {
                        self.left -= limit;
                        Ok(None)
                    }
                }
            }
            _ => Ok(None),
        }
    }
}

struct Unread;

fn runs_of(doc: &Document, d: &Dict, rc: &str) -> Option<Vec<Run>> {
    let parsed = parse_rich(rc);
    if parsed.runs.is_empty() {
        return None;
    }
    let plain: String = parsed.runs.iter().map(|run| run.text.as_str()).collect();
    let contents = d.get(b"Contents").and_then(|o| doc.resolve(o).as_string().map(PdfString::to_text)).unwrap_or_default();
    shows_the_same(&shown(&plain, &parsed.kept_spaces), &shown(&contents, &[])).then_some(parsed.runs)
}

/// `text` as XFA rich text shows it, each character with whether it is a space of a space run
/// (`kept_spaces`, ascending character indices). `/RC` cannot hold what XML cannot write, which
/// `/Contents` keeps; line breaks are LF; a tab or no-break space is a space; trailing white space
/// is dropped.
fn shown(text: &str, kept_spaces: &[usize]) -> Vec<(char, bool)> {
    let mut out = Vec::with_capacity(text.len());
    let mut kept = kept_spaces.iter().copied().peekable();
    let mut chars = text.chars().enumerate().peekable();
    while let Some((i, c)) = chars.next() {
        while kept.next_if(|&k| k < i).is_some() {}
        let is_kept = kept.next_if_eq(&i).is_some();
        let c = match c {
            '\r' if chars.peek().is_some_and(|(_, next)| *next == '\n') => continue,
            '\r' => '\n',
            '\t' | '\u{a0}' => ' ',
            c if xml_unwritable(c) => continue,
            c => c,
        };
        out.push((c, is_kept));
    }
    while out.last().is_some_and(|(c, _)| c.is_whitespace()) {
        out.pop();
    }
    out
}

/// Whether rich text shows as `contents` does. Spaces compare a stretch at a time: a stretch of
/// space-run spaces shows each of them, so `contents` needs that many; a stretch with other spaces
/// shows them as one, so `contents` may have any number (as other writers keep repeated spaces in
/// `/Contents` without a space run), but no fewer than it shows: the space-run spaces among them
/// plus one for the other spaces.
fn shows_the_same(rich: &[(char, bool)], contents: &[(char, bool)]) -> bool {
    let (mut i, mut j) = (0, 0);
    loop {
        match (rich.get(i), contents.get(j)) {
            (None, None) => return true,
            (Some((' ', _)), Some((' ', _))) => {
                let (mut collapsible, mut kept) = (false, 0);
                while let Some((' ', is_kept)) = rich.get(i) {
                    if *is_kept {
                        kept += 1;
                    } else {
                        collapsible = true;
                    }
                    i += 1;
                }
                let mut spaces = 0;
                while let Some((' ', _)) = contents.get(j) {
                    spaces += 1;
                    j += 1;
                }
                if if collapsible { spaces < kept + 1 } else { spaces != kept } {
                    return false;
                }
            }
            (Some((a, _)), Some((b, _))) if a == b && *a != ' ' => {
                i += 1;
                j += 1;
            }
            _ => return false,
        }
    }
}

/// XML 1.0 has no way to write the C0 controls other than tab, LF and CR, or U+FFFE and U+FFFF,
/// not even as character references (`Char`, §2.2), so `/RC` leaves them out.
fn xml_unwritable(c: char) -> bool {
    matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

/// `s` as XML character data or an attribute value: markup characters as entities, and what XML
/// cannot write left out.
pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().filter(|c| !xml_unwritable(*c)) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// XFA rich text shows repeated spaces as one unless they are a space run (`xfa-spacerun:yes`),
/// so repeated spaces are written as one, as `/Contents` keeps them.
fn space_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut spaces = 0;
    let flush = |out: &mut String, spaces: usize| match spaces {
        0 => {}
        1 => out.push(' '),
        n => out.push_str(&format!("<span style=\"xfa-spacerun:yes\">{}</span>", " ".repeat(n))),
    };
    for c in text.chars() {
        if c == ' ' {
            spaces += 1;
        } else {
            flush(&mut out, spaces);
            spaces = 0;
            out.push(c);
        }
    }
    flush(&mut out, spaces);
    out
}

fn hex(c: Rgb) -> String {
    // Clamped to 0..=1 first, so the product is 0..=255 and the cast exact.
    let [r, g, b] = c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn rich_string(runs: &[Run]) -> Result<String, AnnotError> {
    if runs.len() > MAX_RUNS {
        return Err(AnnotError::Invalid(format!("a comment takes at most {MAX_RUNS} formatted runs; {} were given", runs.len())));
    }
    let chars: usize = runs.iter().map(|run| run.text.chars().count()).sum();
    if chars > MAX_CHARS {
        return Err(AnnotError::Invalid(format!("a comment takes at most {MAX_CHARS} characters; {chars} were given")));
    }
    if let Some(size) = runs.iter().filter_map(|run| run.size).find(|s| !s.is_finite() || !SIZE_RANGE.contains(s)) {
        return Err(AnnotError::Invalid(format!("a run's font size must be {}–{} pt, not {size}", SIZE_RANGE.start(), SIZE_RANGE.end())));
    }
    let mut body = String::from("<p dir=\"ltr\">");
    let mut ends_in_cr = false;
    for run in runs {
        // A CR ending one run and an LF starting the next are one line break, as `/Contents` reads.
        let text = if ends_in_cr { run.text.strip_prefix('\n').unwrap_or(&run.text) } else { &run.text };
        if !run.text.is_empty() {
            ends_in_cr = run.text.ends_with('\r');
        }
        let mut style = Vec::new();
        if run.bold {
            style.push("font-weight:bold".to_string());
        }
        if run.italic {
            style.push("font-style:italic".to_string());
        }
        if run.underline {
            style.push("text-decoration:underline".to_string());
        }
        if let Some(color) = run.color {
            style.push(format!("color:{}", hex(color)));
        }
        if let Some(size) = run.size {
            style.push(format!("font-size:{}pt", super::n(size)));
        }
        let (open, close) = match run.script {
            Script::Normal => ("", ""),
            Script::Super => ("<sup>", "</sup>"),
            Script::Sub => ("<sub>", "</sub>"),
        };
        for (i, line) in text.replace("\r\n", "\n").replace('\r', "\n").split('\n').enumerate() {
            if i > 0 {
                body.push_str("</p><p dir=\"ltr\">");
            }
            if line.is_empty() {
                continue;
            }
            let text = space_runs(&escape(line));
            // The size goes outside a superscript or subscript, which XFA rich text takes no size in.
            if style.is_empty() {
                body.push_str(&format!("{open}{text}{close}"));
            } else {
                body.push_str(&format!("<span style=\"{}\">{open}{text}{close}</span>", style.join(";")));
            }
        }
    }
    body.push_str("</p>");
    let out = format!(
        "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\" xfa:spec=\"2.0.2\">{body}</body>"
    );
    if out.len() > MAX_RC_BYTES {
        return Err(AnnotError::Invalid(format!("a comment's rich text takes at most {MAX_RC_BYTES} bytes; the formatted body needs {}", out.len())));
    }
    Ok(out)
}
