//! Bulleted and numbered lists as text (Edit a PDF ▸ Format text): what the list buttons, Enter
//! and Backspace do to the text of a paragraph being edited.
//!
//! A list item is a paragraph that opens with a marker, `•` or a number and a full stop, and a
//! space ([`list_marker`]), and that the page has as an item or a press makes one; a line that
//! only opens like one ("3. Oktober") is left as it is. These functions put the markers on, take
//! them off and keep the numbers
//! counting; [`crate::BlockStyle::list`] then has the rewrite lay the items out with a hanging
//! indent (`pdfcraft_edit`'s `text_regions/lists.rs`). The text is a paragraph's editor text: its
//! lines are the rows the page shows, so a paragraph of the text (an item, with the rows it wraps
//! onto) can be several lines. [`PageLines`] says which lines continue the one above and which are list items
//! already.
//!
//! One level only: an item has no items of its own. Offsets are UTF-8 bytes of the text.

use std::ops::Range;

pub use pdfcraft_edit::text::{ListMarker, MAX_LIST_NUMBER, draft_line_count, draft_wraps, has_list_items, list_items, list_marker};

/// A kind of list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    /// Each item opens with `•`.
    Bulleted,
    /// Each item opens with its number and a full stop.
    Numbered,
}

/// The lines of a text and which of them start a paragraph.
struct Rows<'a> {
    lines: Vec<&'a str>,
    /// Where each line starts, in bytes of the text.
    starts: Vec<usize>,
    wraps: &'a [Option<usize>],
}

impl<'a> Rows<'a> {
    fn new(text: &'a str, wraps: &'a [Option<usize>]) -> Self {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut at = 0usize;
        let starts = lines
            .iter()
            .map(|line| {
                let start = at;
                at = at.saturating_add(line.len()).saturating_add(1);
                start
            })
            .collect();
        Rows { lines, starts, wraps }
    }

    /// Whether line `line` continues the line above as a wrap.
    fn wrapped(&self, line: usize) -> bool {
        line > 0 && self.wraps.get(line).copied().flatten().is_some()
    }

    /// The paragraphs, each a range of lines: a line and the lines that continue it.
    fn paragraphs(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = Vec::new();
        for line in 0..self.lines.len() {
            match out.last_mut() {
                Some(last) if self.wrapped(line) => last.end = line.saturating_add(1),
                _ => out.push(line..line.saturating_add(1)),
            }
        }
        out
    }

    /// The bytes of the text the lines `paragraph` take, without the line break after them.
    fn bytes(&self, paragraph: &Range<usize>) -> Range<usize> {
        let start = self.starts.get(paragraph.start).copied().unwrap_or(0);
        let last = paragraph.end.saturating_sub(1);
        let end = self.starts.get(last).copied().unwrap_or(0).saturating_add(self.lines.get(last).map_or(0, |line| line.len()));
        start..end
    }

    /// The line byte `at` of the text is on.
    fn line_at(&self, at: usize) -> usize {
        self.starts.iter().rposition(|start| *start <= at).unwrap_or(0)
    }

    /// The line that starts the paragraph line `line` is in.
    fn paragraph_start(&self, mut line: usize) -> usize {
        while self.wrapped(line) {
            line -= 1;
        }
        line
    }

    /// Which lines continue the one above as a wrap.
    fn all_wrapped(&self) -> Vec<bool> {
        (0..self.lines.len()).map(|line| self.wrapped(line)).collect()
    }
}

/// `range` (UTF-8 bytes of `text`) clamped to it and to whole characters, its ends in order.
fn span(text: &str, range: &Range<usize>) -> Range<usize> {
    let clamp = |at: usize| {
        let mut at = at.min(text.len());
        while !text.is_char_boundary(at) {
            at = at.saturating_sub(1);
        }
        at
    };
    let (a, b) = (clamp(range.start), clamp(range.end));
    a.min(b)..a.max(b)
}

/// Which paragraphs `range` touches: all of them with no range, the one a caret is in, and the
/// ones a selection reaches into (one that only ends at a paragraph's start does not touch it).
fn touched(rows: &Rows<'_>, paragraphs: &[Range<usize>], text: &str, range: Option<&Range<usize>>) -> Vec<bool> {
    let Some(range) = range.map(|r| span(text, r)) else { return vec![true; paragraphs.len()] };
    paragraphs
        .iter()
        .map(|paragraph| {
            let bytes = rows.bytes(paragraph);
            if range.is_empty() {
                bytes.start <= range.start && range.start <= bytes.end
            } else {
                bytes.start < range.end && range.start <= bytes.end
            }
        })
        .collect()
}

/// The number after `n`, which stops counting at [`MAX_LIST_NUMBER`].
fn next(n: u32) -> u32 {
    n.saturating_add(1).min(MAX_LIST_NUMBER)
}

/// `line` with its list marker replaced by `marker` (taken off for `None`).
fn remarked(line: &str, marker: Option<ListMarker>) -> String {
    let body = list_marker(line).and_then(|(_, len)| line.get(len..)).unwrap_or(line);
    format!("{}{body}", marker.map(ListMarker::text).unwrap_or_default())
}

/// What the page says about the lines of a paragraph's editor text. Only the lines it names as
/// items, and the lines a press touches, are list items: only they are renumbered and written as
/// items. Every other line keeps its text, also when it opens like an item ("3. Oktober: Tagung").
#[derive(Clone, Copy, Debug, Default)]
pub struct PageLines<'a> {
    /// For each line, whether it continues the line above as a wrap ([`draft_wraps`]); a line it
    /// has no entry for starts a paragraph.
    pub wraps: &'a [Option<usize>],
    /// For each line, whether it is a list item without a press: one the page has as one
    /// (`/PCItem`), or one typed into such a list in this draft ([`list_items`], the rule the
    /// rewrite follows). A line it has no entry for is none.
    pub items: &'a [bool],
}

impl PageLines<'_> {
    /// Whether line `line` is a list item without a press.
    fn item(&self, line: usize) -> bool {
        self.items.get(line).copied().unwrap_or(false)
    }

    /// [`Self::item`] for every line of `rows`.
    fn all_items(&self, rows: &Rows<'_>) -> Vec<bool> {
        (0..rows.lines.len()).map(|line| self.item(line)).collect()
    }
}

/// The kind of list the paragraphs of `text` that `range` touches are (see [`set`] for `range`):
/// `None` when one of them is no item, or they are of both kinds. Blank paragraphs don't count.
pub fn kind_in(text: &str, page: PageLines<'_>, range: Option<&Range<usize>>) -> Option<ListKind> {
    let rows = Rows::new(text, page.wraps);
    let paragraphs = rows.paragraphs();
    let mut kinds = paragraphs
        .iter()
        .zip(touched(&rows, &paragraphs, text, range))
        .filter(|(_, touched)| *touched)
        .filter_map(|(paragraph, _)| rows.lines.get(paragraph.start).copied())
        .filter(|line| !line.trim().is_empty())
        .map(|line| match list_marker(line) {
            Some((ListMarker::Bullet, _)) => Some(ListKind::Bulleted),
            Some((ListMarker::Number(_), _)) => Some(ListKind::Numbered),
            None => None,
        });
    let first = kinds.next()??;
    kinds.all(|kind| kind == Some(first)).then_some(first)
}

/// Makes the paragraphs of `text` that `range` touches items of a `kind` of list, or takes their
/// markers off for `None`. `range` is UTF-8 bytes of `text`: an empty one is a caret, in one
/// paragraph; with none, every paragraph is touched. Only the line a paragraph opens with
/// changes: the rows it wraps onto stay its rows, and the rewrite moves them to the hanging
/// indent or back. Numbers go on from a numbered item right above, and the numbered items right
/// below go on from the touched ones, also when those leave the numbering; a line that is no
/// item ([`PageLines::items`]) ends the numbering and keeps its text. Blank paragraphs stay blank.
/// Returns the new text and, for each of its lines, whether the press set it (what the rewrite
/// writes as a list item besides the page's own, [`crate::BlockStyle::list`]); `None` when
/// nothing changes.
pub fn set(text: &str, page: PageLines<'_>, range: Option<&Range<usize>>, kind: Option<ListKind>) -> Option<(String, Vec<bool>)> {
    let rows = Rows::new(text, page.wraps);
    let paragraphs = rows.paragraphs();
    let touched = touched(&rows, &paragraphs, text, range);
    let mut out: Vec<String> = Vec::with_capacity(rows.lines.len());
    let mut pressed = vec![false; rows.lines.len()];
    // The number of the numbered item right above, and whether the items above changed their
    // place in the numbering, so the numbered items that follow them count on from there.
    let mut above: Option<u32> = None;
    let mut renumber = false;
    for (paragraph, touched) in paragraphs.iter().zip(touched) {
        let first = rows.lines.get(paragraph.start).copied().unwrap_or_default();
        let number = match list_marker(first) {
            Some((ListMarker::Number(n), _)) => Some(n),
            _ => None,
        };
        let rest = rows.lines.get(paragraph.start.saturating_add(1)..paragraph.end).unwrap_or_default().iter().map(|line| (*line).to_owned());
        if touched && paragraph.len() == 1 && first.trim().is_empty() {
            out.push(first.to_owned());
            continue;
        }
        if touched {
            let marker = kind.map(|kind| match kind {
                ListKind::Bulleted => ListMarker::Bullet,
                ListKind::Numbered => ListMarker::Number(above.map_or(1, next)),
            });
            renumber |= number.is_some() || kind == Some(ListKind::Numbered);
            if let Some(ListMarker::Number(n)) = marker {
                above = Some(n);
            }
            if let Some(line) = pressed.get_mut(out.len()) {
                *line = true;
            }
            out.push(remarked(first, marker));
        } else {
            match number.filter(|_| page.item(paragraph.start)) {
                Some(_) if renumber => {
                    let n = above.map_or(1, next);
                    above = Some(n);
                    out.push(remarked(first, Some(ListMarker::Number(n))));
                }
                Some(n) => {
                    above = Some(n);
                    out.push(first.to_owned());
                }
                // A paragraph that is no numbered item ends the numbering above it, and keeps its
                // text: a blank one, a bulleted item, plain text, and text that only opens like
                // an item.
                None => {
                    (above, renumber) = (None, false);
                    out.push(first.to_owned());
                }
            }
        }
        out.extend(rest);
    }
    let new = out.join("\n");
    (new != text).then_some((new, pressed))
}

/// The list buttons: the touched paragraphs become items of `kind`, or plain paragraphs again
/// when every one of them already is such an item ([`kind_in`], [`set`]).
pub fn toggle(text: &str, page: PageLines<'_>, range: Option<&Range<usize>>, kind: ListKind) -> Option<(String, Vec<bool>)> {
    let on = kind_in(text, page, range) != Some(kind);
    set(text, page, range, on.then_some(kind))
}

/// The numbered items after line `after` of `lines`, numbered on from `n`: up to the first
/// paragraph that is no numbered item. `wrapped` says which lines continue the one above, `items`
/// which are items ([`PageLines::items`]).
fn renumber_after(lines: &mut [String], wrapped: &[bool], items: &[bool], after: usize, mut n: u32) {
    for line in after.saturating_add(1)..lines.len() {
        if wrapped.get(line).copied().unwrap_or(false) {
            continue;
        }
        let Some(text) = lines.get_mut(line) else { break };
        if !items.get(line).copied().unwrap_or(false) || !matches!(list_marker(text), Some((ListMarker::Number(_), _))) {
            break;
        }
        *text = remarked(text, Some(ListMarker::Number(n)));
        n = next(n);
    }
}

/// Enter at byte `caret` of `text`, in a list item: the text with the next item started there, and
/// where the caret goes. The text after the caret moves into the new item, and the numbered items
/// below count on. In an item that is nothing but its marker, the marker goes instead: the list
/// ends there, and the items below take its number. `None` where Enter is an ordinary line break:
/// outside an item ([`PageLines::items`]), or inside an item's marker.
pub fn enter(text: &str, page: PageLines<'_>, caret: usize) -> Option<(String, usize)> {
    let caret = span(text, &(caret..caret)).start;
    let rows = Rows::new(text, page.wraps);
    let line = rows.line_at(caret);
    let item = rows.paragraph_start(line);
    let first = rows.lines.get(item).copied()?;
    let start = rows.starts.get(item).copied()?;
    let (marker, len) = list_marker(first)?;
    if caret < start.saturating_add(len) || !page.item(item) {
        return None;
    }
    let mut lines: Vec<String> = rows.lines.iter().map(|line| (*line).to_owned()).collect();
    let mut wrapped = rows.all_wrapped();
    let mut items = page.all_items(&rows);
    let alone = !wrapped.get(item.saturating_add(1)).copied().unwrap_or(false);
    if alone && first.get(len..).is_some_and(|body| body.trim().is_empty()) {
        *lines.get_mut(item)? = String::new();
        if let ListMarker::Number(n) = marker {
            renumber_after(&mut lines, &wrapped, &items, item, n);
        }
        return Some((lines.join("\n"), start));
    }
    let marker = match marker {
        ListMarker::Bullet => ListMarker::Bullet,
        ListMarker::Number(n) => ListMarker::Number(next(n)),
    };
    let at = caret.checked_sub(rows.starts.get(line).copied()?)?;
    let tail = lines.get_mut(line)?.split_off(at);
    let opened = marker.text();
    let caret = caret.saturating_add(1).saturating_add(opened.len());
    lines.insert(line.saturating_add(1), format!("{opened}{tail}"));
    wrapped.insert(line.saturating_add(1), false);
    items.insert(line.saturating_add(1), true);
    if let ListMarker::Number(n) = marker {
        renumber_after(&mut lines, &wrapped, &items, line.saturating_add(1), next(n));
    }
    Some((lines.join("\n"), caret))
}

/// Backspace at byte `caret` of `text`, right after a list item's marker: the text with the
/// marker taken off, the numbered items below taking its number, and where the caret goes (the
/// line's start). `None` anywhere else, and in a line that is no item ([`PageLines::items`]),
/// where Backspace deletes a character.
pub fn backspace(text: &str, page: PageLines<'_>, caret: usize) -> Option<(String, usize)> {
    let caret = span(text, &(caret..caret)).start;
    let rows = Rows::new(text, page.wraps);
    let line = rows.line_at(caret);
    if rows.wrapped(line) || !page.item(line) {
        return None;
    }
    let start = rows.starts.get(line).copied()?;
    let (marker, len) = list_marker(rows.lines.get(line).copied()?)?;
    if caret != start.saturating_add(len) {
        return None;
    }
    let mut lines: Vec<String> = rows.lines.iter().map(|line| (*line).to_owned()).collect();
    let wrapped = rows.all_wrapped();
    let items = page.all_items(&rows);
    let item = lines.get_mut(line)?;
    *item = remarked(item, None);
    if let ListMarker::Number(n) = marker {
        renumber_after(&mut lines, &wrapped, &items, line, n);
    }
    Some((lines.join("\n"), start))
}

/// The number of the numbered paragraph byte `at` of `text` is in, if it is in one.
fn number_at(text: &str, wraps: &[Option<usize>], at: usize) -> Option<u32> {
    let at = span(text, &(at..at)).start;
    let rows = Rows::new(text, wraps);
    match list_marker(rows.lines.get(rows.paragraph_start(rows.line_at(at))).copied()?)? {
        (ListMarker::Number(n), _) => Some(n),
        (ListMarker::Bullet, _) => None,
    }
}

/// A deletion (Backspace, Delete, Cut) at byte `caret` turned `before` (with its line wraps) into
/// `text`: the numbered items count on again, the one the caret is in from a numbered item right
/// above it, or from the number the paragraph the deletion started in had, and the ones below
/// from it. Only a deletion that took a line break with it (a row or an item deleted, two joined)
/// renumbers, and only items ([`PageLines::items`]): a digit deleted inside a marker is a
/// correction of it. Returns the text and where the caret is in it, or `None` when nothing
/// changes.
pub fn renumber_after_delete(before: (&str, &[Option<usize>]), text: &str, page: PageLines<'_>, caret: usize) -> Option<(String, usize)> {
    let (old, old_wraps) = before;
    if old.matches('\n').count() <= text.matches('\n').count() {
        return None;
    }
    let caret = span(text, &(caret..caret)).start;
    let rows = Rows::new(text, page.wraps);
    let item = rows.paragraph_start(rows.line_at(caret));
    let first_line = rows.lines.get(item).copied()?;
    let start = rows.starts.get(item).copied()?;
    let (ListMarker::Number(own), len) = list_marker(first_line)? else { return None };
    if !page.item(item) {
        return None;
    }
    let above = item
        .checked_sub(1)
        .map(|line| rows.paragraph_start(line))
        .filter(|line| page.item(*line))
        .and_then(|line| rows.lines.get(line))
        .and_then(|line| list_marker(line));
    let n = match above {
        Some((ListMarker::Number(above), _)) => next(above),
        _ => number_at(old, old_wraps, caret).unwrap_or(own),
    };
    let mut lines: Vec<String> = rows.lines.iter().map(|line| (*line).to_owned()).collect();
    let renumbered = remarked(first_line, Some(ListMarker::Number(n)));
    // A caret past the marker moves with the text after it; one in the marker stays in the line.
    let caret = if caret >= start.saturating_add(len) {
        caret.saturating_add(renumbered.len()).saturating_sub(first_line.len())
    } else {
        caret.min(start.saturating_add(renumbered.len()))
    };
    *lines.get_mut(item)? = renumbered;
    renumber_after(&mut lines, &rows.all_wrapped(), &page.all_items(&rows), item, next(n));
    let new = lines.join("\n");
    (new != text).then_some((new, caret))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The items of `text` as a page that set every marked line as one would have them.
    fn marked(text: &str, wraps: &[Option<usize>]) -> Vec<bool> {
        let rows = Rows::new(text, wraps);
        (0..rows.lines.len()).map(|line| !rows.wrapped(line) && rows.lines.get(line).is_some_and(|l| list_marker(l).is_some())).collect()
    }

    /// [`super::set`]'s text, on a page that has every marked line as an item.
    fn set(text: &str, wraps: &[Option<usize>], range: Option<&Range<usize>>, kind: Option<ListKind>) -> Option<String> {
        super::set(text, PageLines { wraps, items: &marked(text, wraps) }, range, kind).map(|(text, _)| text)
    }

    /// [`super::toggle`]'s text, on a page that has every marked line as an item.
    fn toggle(text: &str, wraps: &[Option<usize>], range: Option<&Range<usize>>, kind: ListKind) -> Option<String> {
        super::toggle(text, PageLines { wraps, items: &marked(text, wraps) }, range, kind).map(|(text, _)| text)
    }

    /// `text` with a `|` where the caret is, as the text and the caret's byte.
    fn at(marked: &str) -> (String, usize) {
        let caret = marked.find('|').unwrap();
        (marked.replacen('|', "", 1), caret)
    }

    /// `(text, caret)` with a `|` put back where the caret is.
    fn shown((text, caret): (String, usize)) -> String {
        format!("{}|{}", &text[..caret], &text[caret..])
    }

    /// `edit` at the `|` of `marked`, on a page that has every marked line as an item.
    fn keyed(edit: fn(&str, PageLines<'_>, usize) -> Option<(String, usize)>, marked_text: &str, wraps: &[Option<usize>]) -> Option<String> {
        let (text, caret) = at(marked_text);
        edit(&text, PageLines { wraps, items: &marked(&text, wraps) }, caret).map(shown)
    }

    #[test]
    fn a_kind_goes_on_every_paragraph_in_place_of_the_other_and_comes_off_again() {
        let plain = "Apples\nPears\n\nPlums";
        let bullets = set(plain, &[], None, Some(ListKind::Bulleted)).unwrap();
        assert_eq!(bullets, "• Apples\n• Pears\n\n• Plums");
        assert_eq!(kind_in(&bullets, PageLines::default(), None), Some(ListKind::Bulleted));
        // The other kind replaces the markers, and counts on past the blank paragraph.
        let numbers = set(&bullets, &[], None, Some(ListKind::Numbered)).unwrap();
        assert_eq!(numbers, "1. Apples\n2. Pears\n\n3. Plums");
        assert_eq!(set(&numbers, &[], None, None).as_deref(), Some(plain));
        // Nothing to change is no change.
        assert_eq!(set(&numbers, &[], None, Some(ListKind::Numbered)), None);
        assert_eq!(set(plain, &[], None, None), None);
        // The buttons: on, the other kind, off.
        assert_eq!(toggle(plain, &[], None, ListKind::Bulleted).as_deref(), Some(bullets.as_str()));
        assert_eq!(toggle(&bullets, &[], None, ListKind::Numbered).as_deref(), Some(numbers.as_str()));
        assert_eq!(toggle(&numbers, &[], None, ListKind::Numbered).as_deref(), Some(plain));
    }

    #[test]
    fn a_caret_or_a_selection_names_the_paragraphs_and_wrapped_rows_stay_rows() {
        // Rows 1 and 2 are wraps of the paragraph row 0 starts.
        let text = "A paragraph that\nwraps onto a\nthird row\nAnother one";
        let wraps = [None, Some(1), Some(1), None];
        // A caret in a wrapped row is in its paragraph: the row the paragraph opens with is marked,
        // and it is the one line the press sets.
        let caret = text.find("onto").unwrap();
        let (one, pressed) = super::set(text, PageLines { wraps: &wraps, items: &[] }, Some(&(caret..caret)), Some(ListKind::Bulleted)).unwrap();
        assert_eq!((one.as_str(), pressed), ("• A paragraph that\nwraps onto a\nthird row\nAnother one", vec![true, false, false, false]));
        // A selection that ends where the next paragraph starts does not touch that paragraph.
        let ends = text.find("Another").unwrap();
        assert_eq!(set(text, &wraps, Some(&(0..ends)), Some(ListKind::Bulleted)).as_deref(), Some(one.as_str()));
        // One that reaches into it does.
        let both = set(text, &wraps, Some(&(caret..ends + 1)), Some(ListKind::Numbered)).unwrap();
        assert_eq!(both, "1. A paragraph that\nwraps onto a\nthird row\n2. Another one");
        // Its wrapped rows don't count as paragraphs of their own, with or without the kind.
        assert_eq!(kind_in(&both, PageLines { wraps: &wraps, items: &[] }, None), Some(ListKind::Numbered));
        assert_eq!(set(&both, &wraps, None, None).as_deref(), Some(text));
    }

    #[test]
    fn numbers_count_on_from_the_item_above_and_the_items_below_follow() {
        let text = "1. One\nTwo\n2. Three\n\n7. Unrelated";
        let caret = text.find("Two").unwrap();
        let numbered = set(text, &[], Some(&(caret..caret)), Some(ListKind::Numbered)).unwrap();
        // The list after the blank paragraph is another list: it keeps its numbers.
        assert_eq!(numbered, "1. One\n2. Two\n3. Three\n\n7. Unrelated");
        // An item taken out of the numbering: the ones below close the gap.
        let caret = numbered.find("Two").unwrap();
        assert_eq!(set(&numbered, &[], Some(&(caret..caret)), None).as_deref(), Some("1. One\nTwo\n2. Three\n\n7. Unrelated"));
        assert_eq!(set(&numbered, &[], Some(&(caret..caret)), Some(ListKind::Bulleted)).as_deref(), Some("1. One\n• Two\n2. Three\n\n7. Unrelated"));
        // Bullets on a plain paragraph above a numbered list leave that list's numbers alone.
        let above = "Heading\n4. Four\n5. Five";
        assert_eq!(set(above, &[], Some(&(0..0)), Some(ListKind::Bulleted)).as_deref(), Some("• Heading\n4. Four\n5. Five"));
    }

    /// Lines that are no items keep their text byte for byte, whatever they open with: a press,
    /// Enter, Backspace and a deletion renumber only items.
    #[test]
    fn a_line_that_is_no_item_keeps_its_text() {
        let page = |items: &'static [bool]| PageLines { wraps: &[], items };
        // A number under a plain paragraph: the press numbers the paragraph, not the date.
        let set = |text: &str, items, line: &str, kind| {
            let caret = text.find(line).unwrap();
            super::set(text, page(items), Some(&(caret..caret)), Some(kind))
        };
        assert_eq!(set("Apples\n1. Pears", &[false, false], "Apples", ListKind::Numbered), Some(("1. Apples\n1. Pears".into(), vec![true, false])));
        let numbered = set("1. Einleitung\nText\n2. Oktober: Tagung", &[true, false, false], "Text", ListKind::Numbered);
        assert_eq!(numbered.map(|(text, _)| text).as_deref(), Some("1. Einleitung\n2. Text\n2. Oktober: Tagung"));
        // Enter goes on with the items, up to the date.
        let (text, caret) = at("1. A|\n2. B\n5. Mai: Fest");
        assert_eq!(enter(&text, page(&[true, true, false]), caret).map(shown).as_deref(), Some("1. A\n2. |\n3. B\n5. Mai: Fest"));
        // Enter and Backspace in a line that only looks like an item are ordinary keys.
        let (text, caret) = at("3. Oktober|");
        assert_eq!(enter(&text, page(&[false]), caret), None);
        let (text, caret) = at("3. |Oktober");
        assert_eq!(backspace(&text, page(&[false]), caret), None);
        // A plain line deleted between the list and a date: the date keeps its number.
        let (text, caret) = at("1. A\n2. B|\n7. Juli: Fest");
        assert_eq!(renumber_after_delete(("1. A\n2. B\nPlain\n7. Juli: Fest", &[]), &text, page(&[true, true, false]), caret), None);
    }

    #[test]
    fn enter_starts_the_next_item_and_ends_the_list_in_an_empty_one() {
        assert_eq!(keyed(enter, "• One|", &[]).as_deref(), Some("• One\n• |"));
        // The text after the caret moves into the new item, and the numbers below count on.
        assert_eq!(keyed(enter, "1. On|e\n2. Two\nplain\n2. Other", &[]).as_deref(), Some("1. On\n2. |e\n3. Two\nplain\n2. Other"));
        // In a row the item wrapped onto, the new item starts there, in the same list.
        assert_eq!(keyed(enter, "1. One that\nwraps| on\n2. Two", &[None, Some(1), None]).as_deref(), Some("1. One that\nwraps\n2. | on\n3. Two"));
        // An item that is nothing but its marker ends the list; the items below take its number.
        assert_eq!(keyed(enter, "1. One\n2. |\n3. Three", &[]).as_deref(), Some("1. One\n|\n2. Three"));
        assert_eq!(keyed(enter, "• |", &[]).as_deref(), Some("|"));
        // An ordinary line break: outside an item, inside its marker, and in a row that is no
        // wrap of the item above it.
        for plain in ["One|", "1|. One", "|• One", "• One\nTwo|"] {
            assert_eq!(keyed(enter, plain, &[]), None, "{plain}");
        }
    }

    #[test]
    fn backspace_after_the_marker_takes_it_off_and_the_items_below_take_its_number() {
        assert_eq!(keyed(backspace, "1. One\n2. |Two\n3. Three", &[]).as_deref(), Some("1. One\n|Two\n2. Three"));
        assert_eq!(keyed(backspace, "• |One", &[]).as_deref(), Some("|One"));
        // Anywhere else Backspace deletes a character: in the text, in the marker, at the line's
        // start, and in a wrapped row that happens to open like an item.
        for plain in ["1. O|ne", "1.| One", "|1. One", "One|"] {
            assert_eq!(keyed(backspace, plain, &[]), None, "{plain}");
        }
        assert_eq!(keyed(backspace, "• One that\n2. |wraps", &[None, Some(1)]), None);
    }

    #[test]
    fn deleting_or_joining_items_closes_the_gap_in_the_numbers() {
        let delete = |before: &str, after: &str| {
            let (text, caret) = at(after);
            renumber_after_delete((before, &[]), &text, PageLines { wraps: &[], items: &marked(&text, &[]) }, caret).map(shown)
        };
        // Item 2 deleted with its line break: the caret is at the start of what was item 3.
        assert_eq!(delete("1. One\n2. Two\n3. Three\n4. Four", "1. One\n|3. Three\n4. Four").as_deref(), Some("1. One\n|2. Three\n3. Four"));
        // Item 2's line break deleted: it joined item 1, and item 3 follows.
        assert_eq!(delete("1. One\n2. Two\n3. Three", "1. One|2. Two\n3. Three").as_deref(), Some("1. One|2. Two\n2. Three"));
        // A caret after a marker that gets shorter stays with its text.
        assert_eq!(delete("9. Nine\n10. Ten\n11. Eleven", "9. Nine\n11. El|even").as_deref(), Some("9. Nine\n10. El|even"));
        // Item 1 deleted with its line break: the list still starts at 1.
        assert_eq!(delete("1. One\n2. Two\n3. Three", "|2. Two\n3. Three").as_deref(), Some("|1. Two\n2. Three"));
        // Backspace inside "10." is a correction of the number: it stays as typed.
        assert_eq!(delete("9. Nine\n10. Ten", "9. Nine\n1|. Ten"), None);
    }

    #[test]
    fn hostile_offsets_and_numbers_are_clamped() {
        let page = PageLines { wraps: &[], items: &[true, true] };
        // Byte 1 is inside the bullet: a caret there is at its start, so in the marker.
        assert_eq!(enter("• One", page, 1), None);
        assert_eq!(enter("• One", page, usize::MAX).map(|(text, _)| text).as_deref(), Some("• One\n• "));
        assert_eq!(backspace("• One", page, usize::MAX), None);
        let backwards = Range { start: 9, end: 2 };
        assert_eq!(set("One\nTwo", &[], Some(&backwards), Some(ListKind::Bulleted)).as_deref(), Some("• One\n• Two"));
        // Wraps and items for lines the text doesn't have, and a wrap on the first line, are ignored.
        let extra = PageLines { wraps: &[Some(3), Some(1), None], items: &[false, true, true] };
        assert_eq!(super::set("One", extra, None, Some(ListKind::Bulleted)).map(|(text, _)| text).as_deref(), Some("• One"));
        // The numbers stop counting where a marker would no longer read back as one.
        let last = format!("{MAX_LIST_NUMBER}. Last");
        let (text, _) = enter(&last, page, last.len()).unwrap();
        assert!(text.lines().all(|line| list_marker(line).is_some()), "{text}");
        assert_eq!(set("", &[], None, Some(ListKind::Numbered)), None);
        assert_eq!(kind_in("", PageLines::default(), None), None);
    }
}
