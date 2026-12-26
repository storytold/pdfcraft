//! Rich runs to plain text (the `/V` beside an `/RV`), and a plain-text edit carried back onto
//! the runs so the formatting survives it.

use pdfcraft_cos::Document;

use super::{MAX_RICH_BYTES, MAX_RICH_RUNS, MAX_RICH_STYLE_BYTES, Run, field_rich_value, parse, to_xhtml};
use crate::Field;

/// How [`flat_text`] joins paragraphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum FlatText {
    /// A line feed between paragraphs. The default.
    #[default]
    ParagraphLines,
    /// The character data with nothing added between paragraphs.
    Concatenated,
}

/// The plain text of `runs`. Under [`FlatText::ParagraphLines`] each paragraph index advanced is
/// one line feed, so empty paragraphs stay blank lines.
pub fn flat_text(runs: &[Run], mode: FlatText) -> String {
    let mut out = String::new();
    // Bounds the line feeds a hostile index can ask for.
    let mut breaks_left = MAX_RICH_BYTES;
    let mut last = 0;
    for run in runs {
        if mode == FlatText::ParagraphLines {
            // A decrease starts a new paragraph.
            let breaks = run.paragraph.checked_sub(last).unwrap_or(1).min(breaks_left);
            breaks_left = breaks_left.saturating_sub(breaks);
            out.extend(std::iter::repeat_n('\n', breaks));
            last = run.paragraph;
        }
        out.push_str(&run.text);
    }
    out
}

/// `text` with `\r\n` and `\r` as `\n`, the paragraph break [`flat_text`] writes.
pub(crate) fn normalise_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `runs` edited to say `text`, keeping the formatting: the characters `text` shares with the
/// runs' plain text at its start and end keep their styles, and the characters between take the
/// style of the character before them (the first character's when the edit is at the start). A
/// line break in `text` is a paragraph break. `None` when `text` is over [`MAX_RICH_BYTES`], or the runs it needs are more than
/// [`MAX_RICH_RUNS`] or hold more than [`MAX_RICH_STYLE_BYTES`] of font names between them (checked
/// before each run is built).
pub fn restyle(runs: &[Run], text: &str) -> Option<Vec<Run>> {
    if text.len() > MAX_RICH_BYTES {
        return None;
    }
    let text = normalise_breaks(text);
    let old = styled_chars(runs);
    let new: Vec<char> = text.chars().collect();
    let prefix = old.iter().zip(&new).take_while(|((a, _), b)| a == *b).count();
    let room = old.len().min(new.len()).saturating_sub(prefix);
    let suffix = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|((a, _), b)| a == *b).count();
    // Typed text takes the style before it; at a paragraph's start, that paragraph's.
    let before = prefix.checked_sub(1).and_then(|i| old.get(i)).filter(|(c, _)| *c != '\n');
    // With no character at all, the value's last (empty) run still carries a style.
    let inserted = before.or_else(|| old.get(prefix)).or_else(|| old.last()).map(|(_, s)| *s).or_else(|| runs.len().checked_sub(1));
    let tail_start = new.len().saturating_sub(suffix);
    let old_tail_start = old.len().saturating_sub(suffix);
    let style_at = |i: usize| -> Option<usize> {
        if i < prefix {
            old.get(i).map(|(_, s)| *s)
        } else if i >= tail_start {
            old.get(old_tail_start.saturating_add(i - tail_start)).map(|(_, s)| *s)
        } else {
            inserted
        }
    };
    let style_of = |s: Option<usize>| s.and_then(|i| runs.get(i)).map(|r| r.style.clone()).unwrap_or_default();
    let mut out: Vec<Run> = Vec::new();
    let mut style_bytes = 0usize;
    // Charged before a run's style is cloned, so an edit past the limits builds nothing more.
    let mut charge = |style: &Option<usize>, out: &Vec<Run>| -> bool {
        let family: usize = style.and_then(|i| runs.get(i)).map_or(0, |r| r.style.family.iter().map(String::len).sum());
        style_bytes = style_bytes.saturating_add(family);
        out.len() < MAX_RICH_RUNS && style_bytes <= MAX_RICH_STYLE_BYTES
    };
    let mut paragraph = 0usize;
    let mut current: Option<Option<usize>> = None;
    let mut break_style = runs.first().map(|_| 0);
    for (i, ch) in new.iter().enumerate() {
        let s = style_at(i);
        if *ch == '\n' {
            paragraph = paragraph.saturating_add(1);
            current = None;
            break_style = s;
            continue;
        }
        match out.last_mut() {
            Some(run) if current == Some(s) => run.text.push(*ch),
            _ => {
                if !charge(&s, &out) {
                    return None;
                }
                out.push(Run { text: ch.to_string(), style: style_of(s), paragraph });
                current = Some(s);
            }
        }
    }
    // A last paragraph with no text is one empty run, as `parse` reads it.
    if out.last().is_none_or(|r| r.paragraph < paragraph) {
        if !charge(&break_style, &out) {
            return None;
        }
        out.push(Run { text: String::new(), style: style_of(break_style), paragraph });
    }
    Some(out)
}

/// The characters of `flat_text(runs)`, each with the index of the run it belongs to (a
/// paragraph break, the run after it).
fn styled_chars(runs: &[Run]) -> Vec<(char, usize)> {
    let mut out = Vec::new();
    let mut breaks_left = MAX_RICH_BYTES;
    let mut last = 0;
    for (i, run) in runs.iter().enumerate() {
        let breaks = run.paragraph.checked_sub(last).unwrap_or(1).min(breaks_left);
        breaks_left = breaks_left.saturating_sub(breaks);
        out.extend(std::iter::repeat_n(('\n', i), breaks));
        last = run.paragraph;
        out.extend(run.text.chars().map(|c| (c, i)));
    }
    out
}

/// What a value write does to a text field's `/RV`.
#[derive(Debug, PartialEq)]
pub(crate) enum RvWrite {
    /// No rich value, or one that can't follow the new text: none is kept.
    Remove,
    /// The rich value already says the new text.
    Keep,
    Set(String),
}

/// The `/RV` for field `f` once its `/V` is `text`: `given` (the rich value being filled) when it
/// still says `text`, else the field's own rich value, restyled onto `text` when it says something
/// else, so a plain edit keeps the formatting around it.
pub(crate) fn rv_after(doc: &Document, f: &Field, given: Option<&str>, text: &str) -> RvWrite {
    let source = match given {
        Some(rv) => Some((rv.to_owned(), true)),
        None => field_rich_value(doc, f).map(|r| (r.rv, false)),
    };
    let Some((rv, is_given)) = source else { return RvWrite::Remove };
    // XML cannot hold these characters, so the `/RV` could not say what `/V` does.
    if text.chars().any(xml_forbidden) {
        return RvWrite::Remove;
    }
    let Ok(runs) = parse(&rv, None) else { return RvWrite::Remove };
    if normalise_breaks(&flat_text(&runs, FlatText::ParagraphLines)) == normalise_breaks(text) {
        return if is_given { RvWrite::Set(rv) } else { RvWrite::Keep };
    }
    match restyle(&runs, text).map(|runs| to_xhtml(&runs)) {
        // A value the reader would refuse, or that it reads as other text than `/V` (the writer
        // caps the blank paragraphs it writes), is no rich value.
        Some(xhtml) if xhtml.len() <= MAX_RICH_BYTES && says(&xhtml, text) => RvWrite::Set(xhtml),
        _ => RvWrite::Remove,
    }
}

/// Whether rich value `rv` reads back as `text`.
fn says(rv: &str, text: &str) -> bool {
    parse(rv, None).is_ok_and(|runs| normalise_breaks(&flat_text(&runs, FlatText::ParagraphLines)) == normalise_breaks(text))
}

/// A character XML 1.0 does not allow, even as a character reference.
fn xml_forbidden(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}')
}
