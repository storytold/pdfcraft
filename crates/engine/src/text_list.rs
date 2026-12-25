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

pub use pdfcraft_edit::text::{ListMarker, MAX_LIST_NUMBER, draft_line_count, draft_wraps, has_list_items, list_items, list_marker, list_text};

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

/// Of the page's paragraph boxes `blocks` after a press was applied, the one that holds the lines
/// it set: `pressed` names them among the lines of `text`, the text the press sent, and `rect`
/// is where the paragraph was. A list set on rows under a paragraph's first row is read back as a
/// box of its own (an item joins only a box with items of its list, #2564). The box that has every
/// pressed line among its rows, inside `rect`, else one inside it that has list items.
pub fn pressed_box(
    blocks: &[pdfcraft_edit::TextBlock],
    lines: &[pdfcraft_edit::TextLine],
    rect: [f64; 4],
    text: &str,
    pressed: &[bool],
) -> Option<usize> {
    let inside = |r: [f64; 4]| r[0] < rect[2] && rect[0] < r[2] && r[1] < rect[3] && rect[1] < r[3];
    let wanted: Vec<&str> = text.split('\n').zip(pressed).filter(|(_, on)| **on).map(|(line, _)| line).collect();
    let with_items = |block: &&pdfcraft_edit::TextBlock| has_list_items(block, lines) && inside(block.rect);
    let holds =
        |block: &pdfcraft_edit::TextBlock| !wanted.is_empty() && wanted.iter().all(|line| block.editor_text.split('\n').any(|row| row == *line));
    blocks.iter().position(|block| with_items(&block) && holds(block)).or_else(|| blocks.iter().position(|block| with_items(&block)))
}

/// The kind of list the paragraphs of `text` that `range` touches are (see [`set`] for `range`):
/// `None` when one of them is no item ([`PageLines::items`]: text that only opens like one is
/// none), or they are of both kinds. Blank paragraphs don't count.
pub fn kind_in(text: &str, page: PageLines<'_>, range: Option<&Range<usize>>) -> Option<ListKind> {
    let rows = Rows::new(text, page.wraps);
    let paragraphs = rows.paragraphs();
    let mut kinds = paragraphs
        .iter()
        .zip(touched(&rows, &paragraphs, text, range))
        .filter(|(_, touched)| *touched)
        .filter_map(|(paragraph, _)| rows.lines.get(paragraph.start).map(|line| (paragraph.start, *line)))
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(start, line)| match list_marker(line).filter(|_| page.item(start)) {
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
///
/// Marker text on a line that is no item is the line's own: a press keeps it. A line that already
/// reads as the press would write it ("1. A" pressed as the first number) becomes an item as it
/// is; any other gets the new marker in front ("1. 3. Oktober: Tagung"); `None` takes markers off
/// items only. Returns the new text and, for each of its lines, whether the press set it (what
/// the rewrite writes as a list item besides the page's own, [`crate::BlockStyle::list`]); `None`
/// when nothing changes, neither the text nor which lines are items.
pub fn set(text: &str, page: PageLines<'_>, range: Option<&Range<usize>>, kind: Option<ListKind>) -> Option<(String, Vec<bool>)> {
    let rows = Rows::new(text, page.wraps);
    let paragraphs = rows.paragraphs();
    let touched = touched(&rows, &paragraphs, text, range);
    let mut out: Vec<String> = Vec::with_capacity(rows.lines.len());
    let mut pressed = vec![false; rows.lines.len()];
    // Items the press takes off: no items any more, so the numbering below leaves their text alone.
    let mut removed = vec![false; rows.lines.len()];
    // The number of the numbered item right above: a numbered press counts on from it.
    let mut above: Option<u32> = None;
    // A line the press makes an item that was none: a change even where the text stays.
    let mut gains = false;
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
        let item = page.item(paragraph.start);
        if touched {
            let Some(kind) = kind else {
                // Off: an item loses its marker; text that is no item's keeps it.
                above = None;
                if let Some(line) = removed.get_mut(paragraph.start).filter(|_| item) {
                    *line = true;
                }
                out.push(if item { remarked(first, None) } else { first.to_owned() });
                out.extend(rest);
                continue;
            };
            let marker = match kind {
                ListKind::Bulleted => ListMarker::Bullet,
                ListKind::Numbered => ListMarker::Number(above.map_or(1, next)),
            };
            above = match marker {
                ListMarker::Number(n) => Some(n),
                ListMarker::Bullet => None,
            };
            if let Some(line) = pressed.get_mut(out.len()) {
                *line = true;
            }
            gains |= !item;
            out.push(if item {
                remarked(first, Some(marker))
            } else if list_marker(first).is_some_and(|(own, _)| own == marker) {
                first.to_owned()
            } else {
                format!("{}{first}", marker.text())
            });
        } else {
            // A numbered item goes on with the numbering; any other paragraph ends it.
            above = number.filter(|_| item);
            out.push(first.to_owned());
        }
        out.extend(rest);
    }
    let new = out.join("\n");
    // The numbering runs over the page's items the press left items and the ones it set.
    let set_here = |slots: &[bool], line: usize| slots.get(line).copied().unwrap_or(false);
    let items: Vec<bool> = (0..pressed.len()).map(|line| (page.item(line) && !set_here(&removed, line)) || set_here(&pressed, line)).collect();
    let new = renumber(&new, PageLines { wraps: page.wraps, items: &items }).unwrap_or(new);
    (new != text || gains).then_some((new, pressed))
}

/// The numbered items of `text` numbered one after another, as a word processor numbers its
/// lists: in each run of numbered items (paragraphs that are items, [`PageLines::items`], one
/// right under the other), the first keeps its number and every one after it takes the number
/// after the one above. A paragraph that is no numbered item ends the run: a bulleted item, a
/// blank or plain one, and text that only opens like an item ("7. Juli: Fest"), which is never
/// changed. The rows a paragraph wraps onto are no paragraphs, so joining one changes no number.
/// After every edit of a list (a press, Enter, Backspace, Delete, cut, paste, joining rows) the
/// numbers are this again. `None` when they already are.
pub fn renumber(text: &str, page: PageLines<'_>) -> Option<String> {
    let rows = Rows::new(text, page.wraps);
    let mut lines: Vec<String> = rows.lines.iter().map(|line| (*line).to_owned()).collect();
    let mut above: Option<u32> = None;
    for paragraph in rows.paragraphs() {
        let Some(line) = lines.get_mut(paragraph.start) else { continue };
        above = match list_marker(line).filter(|_| page.item(paragraph.start)) {
            Some((ListMarker::Number(own), _)) => {
                let n = above.map_or(own, next);
                if n != own {
                    *line = remarked(line, Some(ListMarker::Number(n)));
                }
                Some(n)
            }
            _ => None,
        };
    }
    let new = lines.join("\n");
    (new != text).then_some(new)
}

/// The list buttons: the touched paragraphs become items of `kind`, or plain paragraphs again
/// when every one of them already is such an item ([`kind_in`], [`set`]).
pub fn toggle(text: &str, page: PageLines<'_>, range: Option<&Range<usize>>, kind: ListKind) -> Option<(String, Vec<bool>)> {
    let on = kind_in(text, page, range) != Some(kind);
    set(text, page, range, on.then_some(kind))
}

/// Enter at byte `caret` of `text`, in a list item: the text with the next item started there, and
/// where the caret goes. The text after the caret moves into the new item, and the numbers count
/// on ([`renumber`]). In an item that is nothing but its marker, the marker goes instead: the list
/// ends there. `None` where Enter is an ordinary line break:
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
    let mut wraps: Vec<Option<usize>> = (0..rows.lines.len()).map(|line| rows.wrapped(line).then_some(1)).collect();
    let mut items = page.all_items(&rows);
    let alone = !rows.wrapped(item.saturating_add(1));
    if alone && first.get(len..).is_some_and(|body| body.trim().is_empty()) {
        *lines.get_mut(item)? = String::new();
        if let Some(slot) = items.get_mut(item) {
            *slot = false;
        }
        let text = lines.join("\n");
        let text = renumber(&text, PageLines { wraps: &wraps, items: &items }).unwrap_or(text);
        return Some((text, start));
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
    wraps.insert(line.saturating_add(1), None);
    items.insert(line.saturating_add(1), true);
    let text = lines.join("\n");
    Some((renumber(&text, PageLines { wraps: &wraps, items: &items }).unwrap_or(text), caret))
}

/// Backspace at byte `caret` of `text`, right after a list item's marker: the text with the
/// marker taken off, and where the caret goes (the line's start). The paragraph is no numbered
/// item then, so the items below start a run of their own ([`renumber`]). `None` anywhere else,
/// and in a line that is no item ([`PageLines::items`]), where Backspace deletes a character.
pub fn backspace(text: &str, page: PageLines<'_>, caret: usize) -> Option<(String, usize)> {
    let caret = span(text, &(caret..caret)).start;
    let rows = Rows::new(text, page.wraps);
    let line = rows.line_at(caret);
    if rows.wrapped(line) || !page.item(line) {
        return None;
    }
    let start = rows.starts.get(line).copied()?;
    let (_, len) = list_marker(rows.lines.get(line).copied()?)?;
    if caret != start.saturating_add(len) {
        return None;
    }
    let mut lines: Vec<String> = rows.lines.iter().map(|line| (*line).to_owned()).collect();
    let item = lines.get_mut(line)?;
    *item = remarked(item, None);
    Some((lines.join("\n"), start))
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
        assert_eq!(kind_in(&bullets, PageLines { wraps: &[], items: &marked(&bullets, &[]) }, None), Some(ListKind::Bulleted));
        // Markers the page has as no items' are no list.
        assert_eq!(kind_in(&bullets, PageLines::default(), None), None);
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
        assert_eq!(kind_in(&both, PageLines { wraps: &wraps, items: &marked(&both, &wraps) }, None), Some(ListKind::Numbered));
        assert_eq!(set(&both, &wraps, None, None).as_deref(), Some(text));
    }

    #[test]
    fn numbers_count_on_from_the_item_above_and_the_items_below_follow() {
        let text = "1. One\nTwo\n2. Three\n\n7. Unrelated";
        let caret = text.find("Two").unwrap();
        let numbered = set(text, &[], Some(&(caret..caret)), Some(ListKind::Numbered)).unwrap();
        // The list after the blank paragraph is another list: it keeps its numbers.
        assert_eq!(numbered, "1. One\n2. Two\n3. Three\n\n7. Unrelated");
        // An item taken out of the numbering ends its run: the item below starts one of its own,
        // with the number it has.
        let caret = numbered.find("Two").unwrap();
        assert_eq!(set(&numbered, &[], Some(&(caret..caret)), None).as_deref(), Some("1. One\nTwo\n3. Three\n\n7. Unrelated"));
        assert_eq!(set(&numbered, &[], Some(&(caret..caret)), Some(ListKind::Bulleted)).as_deref(), Some("1. One\n• Two\n3. Three\n\n7. Unrelated"));
        // Bullets on a plain paragraph above a numbered list leave that list's numbers alone.
        let above = "Heading\n4. Four\n5. Five";
        assert_eq!(set(above, &[], Some(&(0..0)), Some(ListKind::Bulleted)).as_deref(), Some("• Heading\n4. Four\n5. Five"));
    }

    /// Lines that are no items keep their text byte for byte, whatever they open with: a press
    /// and Enter renumber only items, Enter and Backspace are ordinary keys outside them, and a
    /// press never strips or replaces marker text that is no item's.
    #[test]
    fn a_line_that_is_no_item_keeps_its_text() {
        let page = |items: &'static [bool]| PageLines { wraps: &[], items };
        let press = |text: &str, items, line: &str, kind| {
            let caret = text.find(line).unwrap();
            super::set(text, page(items), Some(&(caret..caret)), kind)
        };
        // A number under a plain paragraph, and one under a list's own items: the press numbers
        // the paragraph pressed on, not the date.
        assert_eq!(
            press("Apples\n1. Pears", &[false, false], "Apples", Some(ListKind::Numbered)),
            Some(("1. Apples\n1. Pears".into(), vec![true, false]))
        );
        let numbered = press("1. Einleitung\nText\n2. Oktober: Tagung", &[true, false, false], "Text", Some(ListKind::Numbered));
        assert_eq!(numbered.map(|(text, _)| text).as_deref(), Some("1. Einleitung\n2. Text\n2. Oktober: Tagung"));
        // Pressed on: a date gets the marker in front, never in place of its number.
        let date = "3. Oktober: Tagung";
        assert_eq!(press(date, &[false], date, Some(ListKind::Numbered)), Some(("1. 3. Oktober: Tagung".into(), vec![true])));
        assert_eq!(press(date, &[false], date, Some(ListKind::Bulleted)).map(|(text, _)| text).as_deref(), Some("• 3. Oktober: Tagung"));
        assert_eq!(press(date, &[false], date, None), None);
        // Items taken off are no items: their text stays as it reads without the marker, and a
        // date in it keeps its number.
        let dates = "1. 3. Oktober\n2. 5. Mai";
        assert_eq!(super::set(dates, page(&[true, true]), None, None), Some(("3. Oktober\n5. Mai".into(), vec![false, false])));
        assert_eq!(press(dates, &[true, true], "3. Okt", None).map(|(text, _)| text).as_deref(), Some("3. Oktober\n2. 5. Mai"));
        // A list written elsewhere that already reads as the press writes it becomes items as it is.
        let foreign = "1. A\n2. B";
        assert_eq!(super::set(foreign, page(&[false, false]), None, Some(ListKind::Numbered)), Some((foreign.into(), vec![true, true])));
        assert_eq!(super::toggle(foreign, page(&[false, false]), None, ListKind::Numbered).map(|(text, _)| text).as_deref(), Some(foreign));
        // Enter goes on with the items, up to the date.
        let (text, caret) = at("1. A|\n2. B\n5. Mai: Fest");
        assert_eq!(enter(&text, page(&[true, true, false]), caret).map(shown).as_deref(), Some("1. A\n2. |\n3. B\n5. Mai: Fest"));
        // Enter and Backspace in a line that only looks like an item are ordinary keys.
        let (text, caret) = at("3. Oktober|");
        assert_eq!(enter(&text, page(&[false]), caret), None);
        let (text, caret) = at("3. |Oktober");
        assert_eq!(backspace(&text, page(&[false]), caret), None);
    }

    #[test]
    fn enter_starts_the_next_item_and_ends_the_list_in_an_empty_one() {
        assert_eq!(keyed(enter, "• One|", &[]).as_deref(), Some("• One\n• |"));
        // The text after the caret moves into the new item, and the numbers below count on.
        assert_eq!(keyed(enter, "1. On|e\n2. Two\nplain\n2. Other", &[]).as_deref(), Some("1. On\n2. |e\n3. Two\nplain\n2. Other"));
        // In a row the item wrapped onto, the new item starts there, in the same list.
        assert_eq!(keyed(enter, "1. One that\nwraps| on\n2. Two", &[None, Some(1), None]).as_deref(), Some("1. One that\nwraps\n2. | on\n3. Two"));
        // An item that is nothing but its marker ends the list; the items below start a run of
        // their own.
        assert_eq!(keyed(enter, "1. One\n2. |\n3. Three", &[]).as_deref(), Some("1. One\n|\n3. Three"));
        assert_eq!(keyed(enter, "• |", &[]).as_deref(), Some("|"));
        // An ordinary line break: outside an item, inside its marker, and in a row that is no
        // wrap of the item above it.
        for plain in ["One|", "1|. One", "|• One", "• One\nTwo|"] {
            assert_eq!(keyed(enter, plain, &[]), None, "{plain}");
        }
    }

    #[test]
    fn backspace_after_the_marker_takes_it_off_and_renumbers_nothing() {
        assert_eq!(keyed(backspace, "1. One\n2. |Two\n3. Three", &[]).as_deref(), Some("1. One\n|Two\n3. Three"));
        assert_eq!(keyed(backspace, "• |One", &[]).as_deref(), Some("|One"));
        // Anywhere else Backspace deletes a character: in the text, in the marker, at the line's
        // start, and in a wrapped row that happens to open like an item.
        for plain in ["1. O|ne", "1.| One", "|1. One", "One|"] {
            assert_eq!(keyed(backspace, plain, &[]), None, "{plain}");
        }
        assert_eq!(keyed(backspace, "• One that\n2. |wraps", &[None, Some(1)]), None);
    }

    /// After any edit, a run of numbered items numbers one after another from its first item,
    /// and nothing else changes: a deleted item closes its gap, a digit deleted inside a marker
    /// is counted back, a line that is no item ("7. Juli: Fest") is never renumbered, and a row an
    /// item wraps onto is no item, also when it opens like one or is joined to it.
    #[test]
    fn a_run_of_items_numbers_one_after_another_and_nothing_else() {
        let run = |text: &str, wraps: &[Option<usize>], items: &[bool]| renumber(text, PageLines { wraps, items });
        let gap = "1. One\n3. Three\n4. Four";
        assert_eq!(run(gap, &[], &marked(gap, &[])).as_deref(), Some("1. One\n2. Three\n3. Four"));
        assert_eq!(run("9. Nine\n1. Ten", &[], &[true, true]).as_deref(), Some("9. Nine\n10. Ten"));
        assert_eq!(run("5. Five\n9. Nine", &[], &[true, true]).as_deref(), Some("5. Five\n6. Nine"));
        assert_eq!(run("1. A\n2. B\n7. Juli: Fest", &[], &[true, true, false]), None);
        assert_eq!(run("1. One that\n3. Oktober\n2. Two", &[None, Some(1), None], &[true, false, true]), None);
        assert_eq!(run("1. One that 3. Oktober\n2. Two", &[], &[true, true]), None);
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
