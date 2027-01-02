//! The page references in an answer: `[p. 3]`, `[Lecture 04.pdf, p. 3-5]`, `(p. 3)`, `page 3`.

use std::ops::Range;

/// One reference to a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageRef {
    /// Where it is in the text, in bytes, with its brackets.
    pub range: Range<usize>,
    /// The file it names, if it names one.
    pub file: Option<String>,
    /// The page, counted from 1; the first one of a range.
    pub page: usize,
    /// The last page of a range.
    pub last: Option<usize>,
}

impl PageRef {
    /// How the reference reads as a chip.
    pub fn label(&self) -> String {
        let page = match self.last {
            Some(last) => crate::i18n::fmt(tl!("p. {first} to {last}"), &[("first", &self.page.to_string()), ("last", &last.to_string())]),
            None => crate::i18n::fmt(tl!("p. {page}"), &[("page", &self.page.to_string())]),
        };
        match &self.file {
            Some(file) => format!("{file}, {page}"),
            None => page,
        }
    }
}

/// The words a reference starts with; the bare-letter ones need a dot.
const WORDS: [&str; 4] = ["pages", "page", "pp.", "p."];

/// Every reference in `text`, in order. The caller blanks out what is code.
pub fn find(text: &str) -> Vec<PageRef> {
    let mut found: Vec<PageRef> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let free = found.last().map_or(0, |r| r.range.end);
        match reference_at(text, at, free) {
            Some(reference) => {
                at = reference.range.end;
                found.push(reference);
            }
            None => at += text[at..].chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

/// The reference whose page word starts at `at`. Its brackets and file name are looked for back to `free`.
fn reference_at(text: &str, at: usize, free: usize) -> Option<PageRef> {
    let rest = &text[at..];
    let word = WORDS.into_iter().find(|w| rest.get(..w.len()).is_some_and(|head| head.eq_ignore_ascii_case(w)))?;
    if text[..at].chars().next_back().is_some_and(char::is_alphanumeric) {
        return None;
    }
    let after_word = &rest[word.len()..];
    let digits = after_word.trim_start_matches([' ', '\u{a0}']);
    if !word.ends_with('.') && digits.len() == after_word.len() {
        return None;
    }
    let (page, mut tail) = number(digits)?;
    let mut last = None;
    let dash = tail.trim_start_matches(' ');
    let after_dash = dash.strip_prefix(['-', '–', '—']).or_else(|| dash.strip_prefix("to "));
    if let Some((end, rest)) = after_dash.and_then(|t| number(t.trim_start_matches(' ')))
        && end > page
    {
        (last, tail) = (Some(end), rest);
    }
    let mut next = tail.chars();
    let (first, second) = (next.next(), next.next());
    if page == 0 || first.is_some_and(char::is_alphanumeric) || (first == Some('.') && second.is_some_and(|c| c.is_ascii_digit())) {
        return None;
    }
    let mut reference = PageRef { range: at..text.len() - tail.len(), file: None, page, last };
    // The brackets go with the reference when nothing but a file name is in them with it.
    let before = &text[free..at];
    if let Some(open) = before.rfind(['[', '(']) {
        let close = if before[open..].starts_with('[') { ']' } else { ')' };
        let inside = before[open + 1..].trim();
        let name = inside.strip_suffix([',', ':']).unwrap_or(inside).trim();
        if let Some(end) = tail.trim_start().strip_prefix(close)
            && (name.is_empty() || is_file_name(name))
        {
            reference.range = free + open..text.len() - end.len();
            reference.file = (!name.is_empty()).then(|| name.to_owned());
        }
    }
    Some(reference)
}

/// The number at the start of `text` and what follows it.
fn number(text: &str) -> Option<(usize, &str)> {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    Some((text[..end].parse().ok()?, &text[end..]))
}

fn is_file_name(name: &str) -> bool {
    !name.contains('\n')
        && name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && (1..=5).contains(&ext.len()) && ext.chars().all(char::is_alphanumeric))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each reference as (the text it covers, file, page, last page).
    fn refs(text: &str) -> Vec<(&str, Option<String>, usize, Option<usize>)> {
        find(text).into_iter().map(|r| (&text[r.range.clone()], r.file, r.page, r.last)).collect()
    }

    #[test]
    fn each_form_is_found() {
        assert_eq!(refs("so [p. 3]."), [("[p. 3]", None, 3, None)]);
        assert_eq!(refs("so [p. 3-5] and (p. 7)"), [("[p. 3-5]", None, 3, Some(5)), ("(p. 7)", None, 7, None)]);
        assert_eq!(refs("see p. 3, pp. 3–5 and Page 12."), [("p. 3", None, 3, None), ("pp. 3–5", None, 3, Some(5)), ("Page 12", None, 12, None)]);
        assert_eq!(refs("[p. 3, p. 5]"), [("p. 3", None, 3, None), ("p. 5", None, 5, None)]);
        assert_eq!(refs("(see p. 4)"), [("p. 4", None, 4, None)]);
    }

    #[test]
    fn a_file_name_may_have_spaces_and_dots() {
        assert_eq!(refs("[Lecture 04.v2.pdf, p. 3]"), [("[Lecture 04.v2.pdf, p. 3]", Some("Lecture 04.v2.pdf".into()), 3, None)]);
        assert_eq!(refs("a [x] b [CARLA.pdf, p. 2-4]"), [("[CARLA.pdf, p. 2-4]", Some("CARLA.pdf".into()), 2, Some(4))]);
    }

    #[test]
    fn other_words_and_numbers_are_not_pages() {
        for text in ["app. 3", "p. 0", "p. x", "p 3", "page3", "homepage 3", "p. 3rd", "p. 3.5", "[1]", "p."] {
            assert_eq!(refs(text), [], "{text}");
        }
    }

    #[test]
    fn text_before_a_reference_may_be_multi_byte() {
        assert_eq!(refs("Đây là “ý chính” [p. 3] – xem p. 4"), [("[p. 3]", None, 3, None), ("p. 4", None, 4, None)]);
    }
}
