//! Drafts typed with their accents as separate characters (`e` + U+0301): written with each letter
//! composed, or as typed where only that keeps the text's own font.

use std::ops::Range;

use super::rewrite::page_font;
use super::{BlockStyle, Document, EditError, LineEdit, Metrics, TextLine, text_lines};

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

    /// Whether the edit wrote one of the letters in a font that has no outline for it: a subset may
    /// list the widths of glyphs it emptied, and draws nothing there. `others` are the lines the page
    /// had beside the edited ones, which may show such glyphs already.
    fn is_blank_on(&self, doc: &Document, page: usize, others: &[TextLine]) -> bool {
        let blank = |lines: &[TextLine]| lines.iter().filter(|line| self.is_blank_in(doc, page, line)).count();
        blank(&text_lines(doc, page).unwrap_or_default()) > blank(others)
    }

    /// Whether `line` shows one of the letters as an empty glyph.
    fn is_blank_in(&self, doc: &Document, page: usize, line: &TextLine) -> bool {
        font_runs(line).any(|(text, font)| {
            let mut letters = self.letters.iter().map(|(_, letter)| letter.as_str()).filter(|letter| text.contains(letter)).peekable();
            letters.peek().is_some() && page_font(doc, page, font).is_some_and(|font| letters.any(|letter| has_empty_glyph(&font, letter)))
        })
    }

    /// Where a byte of the draft as typed is in the composed text; the end of the letter for one
    /// between a letter and its marks.
    fn positions(&self) -> impl FnMut(usize) -> usize + '_ {
        // For each letter, where it ends in the draft as typed and in the composed text.
        let mut ends = (0, 0);
        let ends: Vec<(usize, usize)> = self
            .letters
            .iter()
            .map(|(typed, letter)| {
                ends = (typed.end, ends.1 + typed.start.saturating_sub(ends.0) + letter.len());
                ends
            })
            .collect();
        move |byte| {
            let started = self.letters.partition_point(|(typed, _)| typed.start < byte);
            let Some(&(typed, composed)) = started.checked_sub(1).and_then(|last| ends.get(last)) else { return byte };
            composed + byte.saturating_sub(typed)
        }
    }
}

/// Whether `font` has a code for `letter` that draws nothing.
fn has_empty_glyph(font: &Metrics, letter: &str) -> bool {
    font.encode(letter).is_some_and(|bytes| font.codes(&bytes).iter().any(|(code, _)| font.has_outline(*code) == Some(false)))
}

/// The texts of a line, each with the font resource it is shown in.
fn font_runs(line: &TextLine) -> impl Iterator<Item = (&str, &str)> {
    let whole = line.runs.is_empty().then_some((line.text.as_str(), line.font.as_str()));
    line.runs.iter().map(|(text, _, _, font)| (text.as_str(), font.as_str())).chain(whole)
}

/// Writes `draft` with `composed`, or with `as_typed` when only that spelling is drawn in the text's own
/// font, which may have the accent apart and not the letter, or have it empty. Each works on a copy,
/// and `doc` is only changed by the one that is kept. `others` are the page's lines that are not edited.
pub(super) fn write_composed_or_typed(
    doc: &mut Document,
    page: usize,
    draft: &ComposedDraft,
    others: &[TextLine],
    composed: impl FnOnce(&mut Document) -> Result<LineEdit, EditError>,
    as_typed: impl FnOnce(&mut Document) -> Result<LineEdit, EditError>,
) -> Result<LineEdit, EditError> {
    let keeps_font = |edit: &Result<LineEdit, EditError>| edit.as_ref().is_ok_and(|edit| edit.substituted.is_none());
    let mut composed_doc = doc.clone();
    let composed = composed(&mut composed_doc);
    let shown = composed.is_ok() && !draft.is_blank_on(&composed_doc, page, others);
    if !shown || !keeps_font(&composed) {
        let mut typed_doc = doc.clone();
        let typed = as_typed(&mut typed_doc);
        if typed.is_ok() && (!shown || keeps_font(&typed)) {
            *doc = typed_doc;
            return typed;
        }
        // A letter that shows nothing is refused with the reason the spelling as typed was.
        if composed.is_ok() && !shown {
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
        // `ẹ` and U+0301 take a byte more than `é` and U+0323.
        let longer = ComposedDraft::of("\u{e9}\u{323} b", String::new).unwrap();
        let style = longer.style(&BlockStyle { ranges: vec![bold(0..4), bold(5..6)], ..Default::default() });
        assert_eq!(style.ranges.iter().map(|r| &longer.text[r.range.clone()]).collect::<Vec<_>>(), ["ẹ\u{301}", "b"]);
    }
}
