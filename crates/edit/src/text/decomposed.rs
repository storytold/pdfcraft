//! Drafts typed with their accents as separate characters (`e` + U+0301): written with each letter
//! composed, or as typed where only that keeps the text's own font.

use std::collections::BTreeSet;
use std::ops::Range;

use super::rewrite::page_font;
use super::{BlockStyle, Document, EditError, LineEdit, TextLine};

/// A draft with its accented letters composed, and what each composed letter took the place of.
pub(super) struct ComposedDraft {
    pub text: String,
    /// The bytes replaced in the draft as typed, and the letter written there.
    letters: Vec<(Range<usize>, String)>,
}

impl ComposedDraft {
    /// `draft` composed, or `None` when nothing in it composes. A letter that `source`, the text on
    /// the page (read only when needed), already spells the same way is left so: its font draws it.
    pub fn of(draft: &str, source: impl FnOnce() -> String) -> Option<Self> {
        let mut found = pdfcraft_fonts::compositions(draft).peekable();
        found.peek()?;
        let source = source();
        let mut text = String::with_capacity(draft.len());
        let mut letters = Vec::new();
        let mut copied = 0;
        for (typed, letter) in found {
            if draft.get(typed.clone()).is_none_or(|spelling| source.contains(spelling)) {
                continue;
            }
            text.push_str(draft.get(copied..typed.start).unwrap_or_default());
            text.push_str(&letter);
            copied = typed.end;
            letters.push((typed, letter));
        }
        text.push_str(draft.get(copied..).unwrap_or_default());
        (!letters.is_empty()).then_some(Self { text, letters })
    }

    /// `style` with its byte ranges of the draft as typed moved to the composed text. A letter goes
    /// with its base: a range that held only the marks is empty, and is left out.
    pub fn style(&self, style: &BlockStyle) -> BlockStyle {
        let mut style = style.clone();
        let mut at = self.positions();
        for range in &mut style.ranges {
            range.range = at(range.range.start)..at(range.range.end);
        }
        style.ranges.retain(|range| !range.range.is_empty());
        for (range, _) in &mut style.sources {
            *range = at(range.start)..at(range.end);
        }
        style.sources.retain(|(range, _)| !range.is_empty());
        style
    }

    /// Whether the font of one of `lines` has a code for a composed letter and no outline: a subset
    /// may list the widths of glyphs it emptied, and would show nothing there.
    pub fn is_blank_in<'a>(&self, doc: &Document, page: usize, lines: impl IntoIterator<Item = &'a TextLine>) -> bool {
        let fonts: BTreeSet<&str> = lines.into_iter().map(|line| line.font.as_str()).collect();
        fonts.into_iter().filter_map(|name| page_font(doc, page, name)).any(|font| {
            let empty = |letter: &String| {
                font.encode(letter).is_some_and(|bytes| font.codes(&bytes).iter().any(|(code, _)| font.has_outline(*code) == Some(false)))
            };
            self.letters.iter().any(|(_, letter)| empty(letter))
        })
    }

    /// Where a byte of the draft as typed is in the composed text; the end of the letter for one
    /// between a letter and its marks.
    fn positions(&self) -> impl FnMut(usize) -> usize + '_ {
        // Bytes the letters up to each one took away.
        let mut removed = 0;
        let shifts: Vec<usize> = self
            .letters
            .iter()
            .map(|(typed, letter)| {
                removed += typed.len().saturating_sub(letter.len());
                removed
            })
            .collect();
        move |byte| {
            let started = self.letters.partition_point(|(typed, _)| typed.start < byte);
            let Some(last) = started.checked_sub(1) else { return byte };
            let end = self.letters.get(last).map_or(0, |(typed, _)| typed.end);
            byte.max(end).saturating_sub(shifts.get(last).copied().unwrap_or(0))
        }
    }
}

/// Writes a draft with `composed`, or with `as_typed` when only that spelling is drawn in the text's own
/// font, which may have the accent apart and not the letter, or have it `blank`. Each works on a copy, and `doc` is
/// only changed by the one that is kept.
pub(super) fn write_composed_or_typed(
    doc: &mut Document,
    blank: bool,
    composed: impl FnOnce(&mut Document) -> Result<LineEdit, EditError>,
    as_typed: impl FnOnce(&mut Document) -> Result<LineEdit, EditError>,
) -> Result<LineEdit, EditError> {
    let keeps_font = |edit: &Result<LineEdit, EditError>| edit.as_ref().is_ok_and(|edit| edit.substituted.is_none());
    let mut composed_doc = doc.clone();
    let composed = composed(&mut composed_doc);
    if blank || !keeps_font(&composed) {
        let mut typed_doc = doc.clone();
        let typed = as_typed(&mut typed_doc);
        if keeps_font(&typed) || composed.is_err() && typed.is_ok() {
            *doc = typed_doc;
            return typed;
        }
    }
    if composed.is_ok() {
        *doc = composed_doc;
    }
    composed
}

#[cfg(test)]
mod tests {
    use super::super::RangeStyle;
    use super::*;

    fn bold(range: Range<usize>) -> RangeStyle {
        RangeStyle {
            range,
            family: None,
            bold: Some(true),
            italic: None,
            resource: None,
            size: None,
            color: None,
            underline: None,
            char_spacing: None,
            scale: None,
            rise: None,
        }
    }

    #[test]
    fn ranges_follow_their_letters_into_the_composed_text() {
        // "aé bü cí", whose í is spelled as the page spells it.
        let typed = "ae\u{301} bu\u{308} ci\u{301}";
        let draft = ComposedDraft::of(typed, || "fi\u{301}n".into()).unwrap();
        assert_eq!(draft.text, "aé bü ci\u{301}");
        let covered = |from: usize, to: usize| {
            let range = from..to;
            let style = BlockStyle { ranges: vec![bold(range.clone())], sources: vec![(range, 3)], ..Default::default() };
            let style = draft.style(&style);
            assert_eq!(style.ranges.first().map(|r| &r.range), style.sources.first().map(|(r, _)| r));
            style.sources.first().map(|(r, _)| draft.text[r.clone()].to_string())
        };
        let at = |s: &str| typed.find(s).unwrap();
        for (range, text) in [
            ((0, typed.len()), Some(draft.text.as_str())),
            ((0, 1), Some("a")),
            ((1, 4), Some("é")),
            // Only the base letter, which the marks go with.
            ((1, 2), Some("é")),
            ((2, 4), None),
            ((2, at("b") + 1), Some(" b")),
            ((at("b"), at(" c")), Some("bü")),
            ((at("c"), typed.len()), Some("ci\u{301}")),
        ] {
            assert_eq!(covered(range.0, range.1).as_deref(), text, "{range:?}");
        }
        assert!(ComposedDraft::of("Café i\u{307}", || panic!("nothing to look up")).is_none());
    }
}
