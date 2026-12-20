//! Formatting inside a comment's body (#3737, #5929): bold, italic, underline, superscript,
//! subscript, text colour and font size on stretches of the text a comment's pop-up and the
//! Comments panel show. The plain text stays in `/Contents`, which every viewer reads; the
//! formatting goes in `/RC`, the rich-text string of ISO 32000-2 §12.7.4.3 (an XHTML subset), and
//! is read back from it, so it survives saving and reopening.
//!
//! Text boxes (`/FreeText`) keep their own `/DS` and `/RC` ([`super::modify`]) and are refused.

use super::lookup::{annot_dict, annot_ref, annots, is_comment_dict, page_ref};
use super::modify::touch;
use super::types::{Meta, Rgb};
use super::{AnnotError, Dict, Document, Object, PdfString};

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
    let (_, r) = annot_ref(doc, page, index)?;
    if annot_dict(doc, r).name(b"Subtype") == Some(b"FreeText") {
        return Err(AnnotError::Unsupported("text box".into()));
    }
    let rc = rich_string(runs)?;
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
    let p = page_ref(doc, page)?;
    let entry = annots(doc, p).get(index).cloned().ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    let obj = doc.resolve(&entry);
    let d = obj.as_dict().filter(|d| is_comment_dict(d)).ok_or(AnnotError::NoSuchAnnotation { page, index })?;
    if d.name(b"Subtype") == Some(b"FreeText") {
        return Ok(None);
    }
    Ok(runs_of(doc, d))
}

/// The text of `/RC`, a text string or a text stream (ISO 32000-2 §12.7.4.3), or `None` when it is
/// neither or too long to read.
fn rc_text(doc: &Document, d: &Dict) -> Option<String> {
    match &*doc.resolve(d.get(b"RC")?) {
        Object::String(s) if s.bytes.len() <= MAX_RC_RAW_BYTES => Some(s.to_text()),
        Object::Stream(s) => {
            let bytes = s.decoded_within(MAX_RC_RAW_BYTES).ok().filter(|b| b.len() <= MAX_RC_RAW_BYTES)?;
            Some(PdfString::literal(bytes).to_text())
        }
        _ => None,
    }
}

fn runs_of(doc: &Document, d: &Dict) -> Option<Vec<Run>> {
    let rc = rc_text(doc, d)?;
    let runs = parse_rich(&rc);
    let plain: String = runs.iter().map(|run| run.text.as_str()).collect();
    let contents = d.get(b"Contents").and_then(|o| doc.resolve(o).as_string().map(PdfString::to_text)).unwrap_or_default();
    // `/RC` cannot hold what XML cannot write, which `/Contents` keeps; and spaces compare as XFA
    // rich text shows them: repeated ones as one, a tab or no-break space (a space run's) as a space.
    let same = |s: &str| {
        let mut out = String::with_capacity(s.len());
        for c in s.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| !xml_unwritable(*c)) {
            let c = if matches!(c, '\t' | '\u{a0}') { ' ' } else { c };
            if !(c == ' ' && out.ends_with(' ')) {
                out.push(c);
            }
        }
        out.trim_end().to_string()
    };
    (!runs.is_empty() && same(&plain) == same(&contents)).then_some(runs)
}

/// XML 1.0 has no way to write the C0 controls other than tab, LF and CR, or U+FFFE and U+FFFF,
/// not even as character references (`Char`, §2.2), so `/RC` leaves them out.
fn xml_unwritable(c: char) -> bool {
    matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}

fn escape(s: &str) -> String {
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

// ── reading ─────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    script: Script,
    color: Option<Rgb>,
    size: Option<f64>,
}

impl Look {
    fn run(&self, text: String) -> Run {
        Run { text, bold: self.bold, italic: self.italic, underline: self.underline, script: self.script, color: self.color, size: self.size }
    }

    fn apply_tag(&mut self, tag: &str, style: Option<&str>) {
        match tag {
            "b" | "strong" => self.bold = true,
            "i" | "em" => self.italic = true,
            "u" => self.underline = true,
            "sup" => self.script = Script::Super,
            "sub" => self.script = Script::Sub,
            _ => {}
        }
        for decl in style.unwrap_or_default().split(';') {
            let Some((prop, value)) = decl.split_once(':') else { continue };
            let value = value.trim().to_ascii_lowercase();
            match prop.trim().to_ascii_lowercase().as_str() {
                "font-weight" => self.bold = value == "bold" || value.parse::<u32>().is_ok_and(|w| w >= 600),
                "font-style" => self.italic = value == "italic" || value == "oblique",
                "text-decoration" => self.underline = value.contains("underline"),
                "vertical-align" => {
                    // A signed offset in points raises or lowers the text as `super` and `sub` do.
                    self.script = match value.as_str() {
                        "super" => Script::Super,
                        "sub" => Script::Sub,
                        other => match other.strip_suffix("pt").unwrap_or(other).trim().parse::<f64>() {
                            Ok(offset) if offset > 0.0 => Script::Super,
                            Ok(offset) if offset < 0.0 => Script::Sub,
                            _ => Script::Normal,
                        },
                    }
                }
                "color" => {
                    if let Some(c) = css_color(&value) {
                        self.color = Some(c);
                    }
                }
                "font-size" => {
                    if let Some(size) = value.strip_suffix("pt").and_then(|v| v.trim().parse::<f64>().ok()).filter(|s| SIZE_RANGE.contains(s)) {
                        self.size = Some(size);
                    }
                }
                _ => {}
            }
        }
    }
}

/// A CSS colour as `#RRGGBB`, `#RGB` or `rgb(R,G,B)` with 0–255 components.
fn css_color(value: &str) -> Option<Rgb> {
    let Some(args) = value.strip_prefix("rgb(").and_then(|v| v.strip_suffix(')')) else { return css_hex(value) };
    let parts: Vec<f64> = args.split(',').map(|p| p.trim().parse::<u8>().ok().map(|v| f64::from(v) / 255.0)).collect::<Option<_>>()?;
    match parts[..] {
        [r, g, b] => Some([r, g, b]),
        _ => None,
    }
}

fn css_hex(value: &str) -> Option<Rgb> {
    let digits = value.strip_prefix('#')?;
    let byte = |s: Option<&str>| s.and_then(|s| u8::from_str_radix(s, 16).ok()).map(|v| f64::from(v) / 255.0);
    match digits.len() {
        6 => Some([byte(digits.get(0..2))?, byte(digits.get(2..4))?, byte(digits.get(4..6))?]),
        3 => {
            let one = |at: usize| byte(digits.get(at..at + 1).map(|d| format!("{d}{d}")).as_deref());
            Some([one(0)?, one(1)?, one(2)?])
        }
        _ => None,
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at).unwrap_or_default());
        let after = rest.get(at + 1..).unwrap_or_default();
        // Only the supported entity length is searched, so a long run of bare `&` stays linear.
        // Floor the window to a char boundary: byte 11 can sit inside a following non-ASCII
        // character, and `str::get` would then return None and leave the entity literal.
        let prefix = after.get(..after.floor_char_boundary(after.len().min(11))).unwrap_or_default();
        let entity = prefix.find(';').filter(|&semi| semi <= 10).and_then(|semi| after.get(..semi).map(|name| (name, semi)));
        let decoded = entity.and_then(|(name, _)| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (decoded, entity) {
            (Some(c), Some((_, end))) => {
                out.push(c);
                rest = after.get(end + 1..).unwrap_or_default();
            }
            _ => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The attribute `name` of a tag's text (`span style="…"`), its value in double or single quotes
/// and space allowed around `=`. Only a whole attribute name matches: `data-style` is not `style`.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag.get(tag.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(tag.len())..)?;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '=' || c == '/').unwrap_or(rest.len());
        let key = rest.get(..end)?;
        rest = rest.get(end..)?.trim_start();
        let value = match rest.strip_prefix('=').map(str::trim_start) {
            None => "",
            Some(after) => match after.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    let quoted = after.get(1..)?;
                    let close = quoted.find(quote)?;
                    rest = quoted.get(close + 1..)?;
                    quoted.get(..close)?
                }
                _ => {
                    let end = after.find(char::is_whitespace).unwrap_or(after.len());
                    rest = after.get(end..)?;
                    after.get(..end)?
                }
            },
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
    }
}

struct ParseOut {
    runs: Vec<Run>,
    pending_breaks: usize,
    chars: usize,
    over: bool,
}

impl ParseOut {
    fn take(&mut self, n: usize) -> bool {
        if self.over || self.chars.saturating_add(n) > MAX_CHARS {
            self.over = true;
            false
        } else {
            self.chars += n;
            true
        }
    }

    fn newline(&mut self) {
        if self.runs.is_empty() {
            self.pending_breaks = self.pending_breaks.saturating_add(1);
        } else if self.take(1)
            && let Some(last) = self.runs.last_mut()
        {
            last.text.push('\n');
        }
    }

    fn push(&mut self, look: &Look, text: String) {
        if self.over || text.is_empty() {
            return;
        }
        let lead = if self.runs.is_empty() { self.pending_breaks } else { 0 };
        let add = text.chars().count();
        if !self.take(lead.saturating_add(add)) {
            return;
        }
        let text = if lead > 0 {
            self.pending_breaks = 0;
            format!("{}{text}", "\n".repeat(lead))
        } else {
            text
        };
        let run = look.run(text);
        // Text that continues the last run's look adds no run, so it never counts against MAX_RUNS:
        // a run split by a line break is written as two pieces of markup but read back as one.
        let at_limit = self.runs.len() >= MAX_RUNS;
        match self.runs.last_mut() {
            Some(last) if last.same_look(&run) => last.text.push_str(&run.text),
            _ if at_limit => self.over = true,
            _ => self.runs.push(run),
        }
    }
}

/// The runs of an XHTML rich-text string. Unknown tags are skipped, their text kept.
/// Over-budget input yields no runs, so a matching `/Contents` still refuses the body.
fn parse_rich(rc: &str) -> Vec<Run> {
    let end = rc.char_indices().map(|(i, _)| i).find(|i| *i >= MAX_RC_BYTES).unwrap_or(rc.len());
    let mut rest = rc.get(..end).unwrap_or_default();
    let mut stack = vec![Look::default()];
    let mut out = ParseOut { runs: Vec::new(), pending_breaks: 0, chars: 0, over: false };
    let mut break_before = false;
    while !rest.is_empty() {
        if out.over {
            break;
        }
        let look = stack.last().cloned().unwrap_or_default();
        let Some(open) = rest.find('<') else {
            out.push(&look, unescape(rest));
            break;
        };
        let text = unescape(rest.get(..open).unwrap_or_default());
        // Indentation between tags is not text.
        if !(text.trim().is_empty() && text.contains('\n')) {
            out.push(&look, text);
        }
        let after = rest.get(open + 1..).unwrap_or_default();
        let Some(close) = after.find('>') else { break };
        let tag = after.get(..close).unwrap_or_default();
        rest = after.get(close + 1..).unwrap_or_default();
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default().to_ascii_lowercase();
        let name = name.rsplit(':').next().unwrap_or_default().to_string();
        if tag.starts_with('/') {
            if name == "p" {
                break_before = true;
            }
            if stack.len() > 1 {
                stack.pop();
            }
            continue;
        }
        if name == "br" {
            out.newline();
            continue;
        }
        if name == "p" && break_before {
            break_before = false;
            out.newline();
        }
        if tag.ends_with('/') {
            continue;
        }
        let mut next = look;
        next.apply_tag(&name, attribute(tag, "style"));
        stack.push(next);
    }
    if out.over {
        return Vec::new();
    }
    out.runs
}
