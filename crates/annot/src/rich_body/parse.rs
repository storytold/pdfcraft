//! Reading a comment body's `/RC`: the XHTML subset of ISO 32000-2 §12.7.4.3, as XFA rich text
//! writes it, into runs.

use std::collections::HashMap;

use super::{MAX_CHARS, MAX_RC_BYTES, MAX_RUNS, Run, SIZE_RANGE, Script};
use crate::types::Rgb;

#[derive(Clone, Default)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    script: Script,
    color: Option<Rgb>,
    size: Option<f64>,
    /// Inside an XFA space run (`xfa-spacerun:yes`), whose spaces are each shown.
    space_run: bool,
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
                "xfa-spacerun" => self.space_run = value == "yes",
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

/// The runs of a rich-text string, and which of their characters (counted across all runs) are
/// spaces of a space run, which XFA shows each of.
#[derive(Default)]
pub(super) struct Parsed {
    pub runs: Vec<Run>,
    pub kept_spaces: Vec<usize>,
}

struct ParseOut {
    runs: Vec<Run>,
    kept_spaces: Vec<usize>,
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
        // A space run may write a no-break space for a space (Acrobat alternates them).
        let text = if look.space_run { text.replace('\u{a0}', " ") } else { text };
        let lead = if self.runs.is_empty() { self.pending_breaks } else { 0 };
        let add = text.chars().count();
        let start = self.chars.saturating_add(lead);
        if !self.take(lead.saturating_add(add)) {
            return;
        }
        if look.space_run {
            self.kept_spaces.extend(text.chars().enumerate().filter(|(_, c)| *c == ' ').map(|(i, _)| start + i));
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

/// The index of the `>` that ends a tag, past any `>` inside a quoted attribute value.
fn tag_end(after: &str) -> Option<usize> {
    let mut quote = None;
    let mut after_equals = false;
    for (i, c) in after.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => continue,
            (None, '>') => return Some(i),
            (None, '"' | '\'') if after_equals => quote = Some(c),
            (None, '=') => {
                after_equals = true;
                continue;
            }
            (None, c) if c.is_whitespace() => continue,
            _ => {}
        }
        after_equals = false;
    }
    None
}

/// The runs of an XHTML rich-text string. Unknown tags are skipped, their text kept.
/// Over-budget input yields no runs, so a matching `/Contents` still refuses the body.
pub(super) fn parse_rich(rc: &str) -> Parsed {
    if rc.len() > MAX_RC_BYTES {
        return Parsed::default();
    }
    let mut rest = rc;
    // Each open element with the look inside it; a closing tag closes its own element and the
    // ones left open inside it, and one with no open element (`</br>`) closes nothing.
    let mut stack: Vec<(String, Look)> = vec![(String::new(), Look::default())];
    let mut open_elements: HashMap<String, usize> = HashMap::new();
    let mut out = ParseOut { runs: Vec::new(), kept_spaces: Vec::new(), pending_breaks: 0, chars: 0, over: false };
    let mut break_before = false;
    while !rest.is_empty() {
        if out.over {
            break;
        }
        let look = stack.last().map(|(_, look)| look.clone()).unwrap_or_default();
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
        // A CDATA section is text as written, up to its own terminator.
        if let Some(body) = after.strip_prefix("![CDATA[") {
            let Some(at) = body.find("]]>") else { break };
            out.push(&look, body.get(..at).unwrap_or_default().to_string());
            rest = body.get(at + 3..).unwrap_or_default();
            continue;
        }
        // A comment or processing instruction ends at its own terminator, whatever `>` or quote
        // it holds.
        if let Some((body, end)) = after.strip_prefix("!--").map(|b| (b, "-->")).or_else(|| after.strip_prefix('?').map(|b| (b, "?>"))) {
            let Some(at) = body.find(end) else { break };
            rest = body.get(at + end.len()..).unwrap_or_default();
            continue;
        }
        let Some(close) = tag_end(after) else { break };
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
            if open_elements.get(&name).is_some_and(|n| *n > 0) {
                while stack.len() > 1
                    && let Some((closed, _)) = stack.pop()
                {
                    if let Some(n) = open_elements.get_mut(&closed) {
                        *n = n.saturating_sub(1);
                    }
                    if closed == name {
                        break;
                    }
                }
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
        *open_elements.entry(name.clone()).or_default() += 1;
        stack.push((name, next));
    }
    if out.over {
        return Parsed::default();
    }
    Parsed { runs: out.runs, kept_spaces: out.kept_spaces }
}
