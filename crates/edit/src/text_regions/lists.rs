//! Lists in Edit text (Edit a PDF ▸ Format text ▸ Bulleted list, Numbered list).
//!
//! A list item is ordinary page text: a marker (`•`, or a number and a full stop), one space and
//! the item's text, with the rows it wraps onto set at a hanging indent under that text. The row
//! an item opens with is written inside a `/PCItem` marked-content sequence (ISO 32000-2 §14.6),
//! a private marker in the family of `/PCSoft` and `/PCHard`. It says the paragraph is a list
//! item this app set, so a later edit keeps the hanging indent even for an item of one row, and
//! the item's rows group with the rest of its list ([`super::grouping`]).
//!
//! Text that merely opens with `1.` in a file written elsewhere has no such marker. It takes a
//! hanging indent only where its own rows already show one, so correcting a word in a numbered
//! heading that wraps flush moves none of its rows.
//!
//! No structure is written: the tag tree gets no `L`, `LI`, `Lbl` or `LBody` for the item.

use std::ops::Range;

use super::super::blocks::row_break;
use super::grouping::{break_gap, row_rect};
use super::styled::row_sources;
use super::{EditError, TextBlock, TextLine};

/// The marker a list item opens with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListMarker {
    /// A bullet, `•`.
    Bullet,
    /// A number and a full stop, `3.`.
    Number(u32),
}

/// The largest number an item takes: a marker of more digits is not read as one, so numbering
/// stops counting here rather than write a marker it could not read back.
pub const MAX_LIST_NUMBER: u32 = 999_999;

impl ListMarker {
    /// The marker as it is written, with the space after it.
    pub fn text(self) -> String {
        match self {
            ListMarker::Bullet => "• ".to_owned(),
            ListMarker::Number(n) => format!("{n}. "),
        }
    }
}

/// The list marker `line` opens with, and how many bytes it takes with the white space after it:
/// a bullet, or digits and a full stop, followed by a white-space character or the line's end.
/// `1.5`, `1.Text`, `0.`, `01.` and a line that opens with spaces have none.
pub fn list_marker(line: &str) -> Option<(ListMarker, usize)> {
    let (marker, len) = if line.starts_with('•') {
        (ListMarker::Bullet, '•'.len_utf8())
    } else {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let number = line.get(..digits).filter(|d| (1..=6).contains(&d.len()) && !d.starts_with('0'))?.parse().ok()?;
        if line.as_bytes().get(digits) != Some(&b'.') {
            return None;
        }
        (ListMarker::Number(number), digits + 1)
    };
    match line.get(len..).and_then(|rest| rest.chars().next()) {
        None => Some((marker, len)),
        Some(c) if c.is_whitespace() => Some((marker, len + c.len_utf8())),
        Some(_) => None,
    }
}

/// Why a list is refused: its hanging indent is laid out from the left edge of upright text.
pub(crate) const LIST_REFUSED: &str = "a list needs upright, left-aligned text that reads left to right";

/// The lines of `text` (between `\n`s) as ranges of its characters, with each one's text.
fn draft_lines(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut at = 0;
    text.split('\n')
        .map(|line| {
            let range = at..at + line.chars().count();
            at = range.end + 1;
            (range, line)
        })
        .collect()
}

/// For each line of `draft`, the source row of `block` it starts: row 0 for the first, and for a
/// line after a line break the row after that break, when the break is one of the block's own
/// that the edit left alone. `None` for a line after a break the draft added, and for every line
/// but the first when the block's rows can't be told apart by its line breaks.
fn line_sources(block: &TextBlock, draft: &str, lines: &[(Range<usize>, &str)]) -> Vec<Option<usize>> {
    if !rows_are_lines(block) {
        return (0..lines.len()).map(|i| (i == 0).then_some(0)).collect();
    }
    let ranges: Vec<Range<usize>> = lines.iter().map(|(range, _)| range.clone()).collect();
    let explicit: Vec<bool> = (0..ranges.len()).map(|i| i > 0).collect();
    row_sources(block, draft, &ranges, &explicit)
}

/// Whether the lines of `block`'s editor text are its rows, one each, so a line of a draft can be
/// anchored to the row it was. A row whose text holds a line break of its own breaks this.
fn rows_are_lines(block: &TextBlock) -> bool {
    block.editor_text.chars().filter(|c| *c == '\n').count().saturating_add(1) == block.rows.len()
}

/// For each line of `lines` (a draft of `block`'s editor text), whether the draft added it: it is
/// none of the lines the draft has in common with the editor text from the top and from the
/// bottom, and the draft can be anchored to the rows at all ([`rows_are_lines`]). A line the
/// page has, a list's text that only opens like an item ("5. Mai: Fest") among them, is never one.
fn typed_lines(block: &TextBlock, lines: &[(Range<usize>, &str)], sources: &[Option<usize>]) -> Vec<bool> {
    if !rows_are_lines(block) {
        return vec![false; lines.len()];
    }
    let old: Vec<&str> = block.editor_text.split('\n').collect();
    let new: Vec<&str> = lines.iter().map(|(_, text)| *text).collect();
    let top = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()).saturating_sub(top);
    let bottom = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    (0..new.len()).map(|i| i >= top && i < new.len().saturating_sub(bottom) && sources.get(i).copied().flatten().is_none()).collect()
}

/// `text` with every row break (`\r\n`, `\r`, U+2028 and the others the rewrite breaks rows at)
/// written as `\n`, the one break the list's rules count lines by. Every way a draft comes into
/// them goes through this first, so their lines are the rewrite's lines.
pub fn list_text(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().all(|c| c == '\n' || !row_break(c)) {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(text.replace("\r\n", "\n").chars().map(|c| if row_break(c) { '\n' } else { c }).collect())
}

/// For each line of `draft` (the text between line breaks), whether it continues the line above
/// as a wrap. `Some(gap)`: the break before it is one of the paragraph's own, left alone by the
/// draft, and the page has it as a wrap that took the place of `gap` spaces (as a width change
/// rejoins it, see [`TextBlock::reflow_text`]). `None`: the first line, a break the draft added,
/// and a break the page keeps as a line break. `draft` is a draft of `block`'s
/// [`TextBlock::editor_text`], and `lines` the page's [`super::super::text_lines`].
pub fn draft_wraps(block: &TextBlock, lines: &[TextLine], draft: &str) -> Vec<Option<usize>> {
    let draft = list_text(draft);
    let rows = draft_lines(&draft);
    line_sources(block, &draft, &rows)
        .into_iter()
        .enumerate()
        .map(|(i, source)| source.filter(|_| i > 0).and_then(|row| break_gap(block, lines, row)))
        .collect()
}

/// How many lines the rewrite reads `text` as: it breaks at every row break (`\n`, `\r\n`,
/// U+2028 and the others [`super::super::blocks::row_break`] names). [`BlockStyle::list`] has an
/// entry per such line.
///
/// [`BlockStyle::list`]: super::super::BlockStyle::list
pub fn draft_line_count(text: &str) -> usize {
    draft_lines(&list_text(text)).len()
}

/// For each line of `draft` (a draft of `block`'s editor text), whether the rewrite writes it as
/// a list item without a press: a line the page has as one (`/PCItem`), and a line typed into
/// such a list. The one rule [`list_indents`] lays lines out by, so what the list's numbering
/// counts is what the page then has as items.
pub fn list_items(block: &TextBlock, lines: &[TextLine], draft: &str) -> Vec<bool> {
    let draft = list_text(draft);
    let items = list_indents(block, lines, &draft, &[], |_| Ok(0.0)).ok().flatten().map(|layout| layout.lines.iter().map(|line| line.item).collect());
    items.unwrap_or_else(|| vec![false; draft_lines(&draft).len()])
}

/// Whether `block` has a list item this app set (`/PCItem`): its list goes on with Enter, and
/// Backspace takes an item's marker off. Text that only looks like a list has none.
pub fn has_list_items(block: &TextBlock, lines: &[TextLine]) -> bool {
    block.lines.iter().filter_map(|i| lines.get(*i)).any(|line| line.list_item.is_some())
}

/// Whether rewriting `block` as `draft` keeps one of the list items this app set: a line of the
/// draft the rewrite writes as an item without a press ([`list_items`]). Such a paragraph is a
/// list whatever its rows look like, so it is never taken for a centred title, and an alignment
/// that can't hold a list is refused rather than dropping its items.
pub(crate) fn keeps_list_items(block: &TextBlock, lines: &[TextLine], draft: &str) -> bool {
    has_list_items(block, lines) && list_items(block, lines, draft).contains(&true)
}

/// Where a line of a draft goes in a paragraph that has list items.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LineIndent {
    /// How far right of the paragraph's left edge the line's first row starts, in user space.
    pub first: f64,
    /// And the rows it wraps onto.
    pub rest: f64,
    /// The line opens a list item this app set: its first row is written inside `/PCItem`.
    pub item: bool,
    /// The line is part of a list: an item, or a row one wrapped onto.
    pub listed: bool,
    /// How many characters the line opens with that stay on the row of the word after them: an
    /// item's marker and its space, so a narrow box never leaves a marker alone on its row.
    pub glued: usize,
    /// The line is a row the item above wrapped onto, which the page has as a wrap that took the
    /// place of this many separator characters: it is written as a wrap again (`/PCSoft`), so the
    /// next edit, and the list buttons, still see it as that item's row.
    pub wrap: Option<usize>,
}

impl LineIndent {
    /// The indent of a row of the line: `wrapped` for a row the line wrapped onto.
    pub(crate) fn of(&self, wrapped: bool) -> f64 {
        if wrapped { self.rest } else { self.first }
    }
}

/// How a paragraph that has list items is laid out.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListLayout {
    /// Where each line of the draft goes.
    pub lines: Vec<LineIndent>,
    /// How much wider the paragraph's box gets when the list buttons set its items: the room the
    /// new markers take, so every row that fitted still fits and the paragraph keeps its rows.
    pub grow: f64,
}

/// The paragraph the lines being walked belong to.
#[derive(Clone, Copy)]
enum Above {
    /// A list item whose first row starts at `first` and whose other rows start at `rest`.
    /// `marked`: set by this app (`/PCItem`), as against read from the rows of a list written
    /// elsewhere.
    Item { first: f64, rest: f64, marked: bool },
    /// A paragraph that is no item, starting at `first`. `was_item`: it was one on the page, so
    /// the rows it wrapped onto come back from their hanging indent.
    Plain { first: f64, was_item: bool },
}

/// How a paragraph of `draft` is laid out when it has list items, or `None` when it has none and
/// is laid out as any paragraph.
///
/// A line that opens with a list marker ([`list_marker`]) is an item this app set when `set` says
/// so for it (Format text's list buttons, one entry per line), when the row it starts on the page
/// is one (`/PCItem`), or when it is a new line in a paragraph that has such items. A row the
/// page has as a wrap of an item stays that item's row, whatever it opens with. Its first row stays where it is, and
/// the rows it wraps onto start under its text: right of it by `marker_width`, which measures the
/// marker and the space after it (a range of the draft's characters). An item of a list written
/// elsewhere hangs by what its own rows show, and not at all when they show nothing. A line
/// without a marker continues the paragraph above it when the page has the break before it as a
/// wrap.
pub(crate) fn list_indents(
    block: &TextBlock,
    lines: &[TextLine],
    draft: &str,
    set: &[bool],
    mut marker_width: impl FnMut(Range<usize>) -> Result<f64, EditError>,
) -> Result<Option<ListLayout>, EditError> {
    let rows = draft_lines(draft);
    // The styled path's prepared characters keep the carriage return of a Windows line break, so
    // its markers are measured where they are. The page's rows are matched to the lines without
    // it: an `\r\n` draft has the lines and sources an `\n` draft has.
    let plain = list_text(draft);
    let plain_rows = draft_lines(&plain);
    debug_assert_eq!(rows.len(), plain_rows.len(), "the draft's only row breaks are `\\n` and `\\r\\n`");
    let sources = line_sources(block, &plain, &plain_rows);
    let typed_here = typed_lines(block, &plain_rows, &sources);
    let first_run = |row: usize| block.rows.get(row).and_then(|r| r.first()).and_then(|i| lines.get(*i));
    let left = |row: usize| block.rows.get(row).and_then(|r| row_rect(r, lines)).map(|r| r[0] - block.rect[0]);
    let source_left = |line: usize| sources.get(line).copied().flatten().and_then(left);
    // The separators the wrap before line `line` took the place of, when the page has that break
    // as a wrap the draft left alone.
    let wrap_gap = |line: usize| sources.get(line).copied().flatten().filter(|row| *row > 0).and_then(|row| break_gap(block, lines, row));
    let wrapped = |line: usize| wrap_gap(line).is_some();
    // How far in the text after the marker starts in source row `row`, when that row opens with one.
    let old_hang = |row: usize| {
        let run = first_run(row)?;
        list_marker(run.text.trim_start())?;
        let words: Vec<[f64; 4]> = block.rows.get(row)?.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ink.iter().copied()).collect();
        Some(words.get(1).map_or(f64::INFINITY, |word| word[0] - words[0][0]))
    };
    let had_items = has_list_items(block, lines);
    // The page's rows as the editor shows them, one line each (when they are, [`rows_are_lines`]).
    let old_lines: Vec<&str> = block.editor_text.split('\n').collect();
    let mut out: Vec<LineIndent> = Vec::with_capacity(rows.len());
    let mut grow = 0.0_f64;
    let mut above: Option<Above> = None;
    for (i, (range, text)) in rows.iter().enumerate() {
        // The line's text without a Windows line break's carriage return, which is no part of it;
        // `range` stays in the draft's characters, where the marker is measured.
        let text = plain_rows.get(i).map_or(*text, |(_, line)| *line);
        let source = sources.get(i).copied().flatten();
        let plain = |first: f64| LineIndent { first, rest: first, item: false, listed: false, glued: 0, wrap: None };
        // A row this app wrote as a wrap of the row above (`/PCSoft`) continues the paragraph
        // above, item or not, even when it opens like an item ("3. Oktober" carried onto the next
        // row). Only such a wrap says so for a row that opens like one: a short item under a full
        // one can look like a wrap.
        let soft = source.and_then(first_run).is_some_and(|run| run.soft_break);
        let set_here = set.get(i).copied().unwrap_or(false);
        let Some((_, marker)) = list_marker(text).filter(|_| !(above.is_some() && soft && wrapped(i))) else {
            // A row the paragraph above wrapped onto: under an item's text, and back at the edge
            // of a paragraph that was an item. Any other paragraph's rows stay where they are. It
            // stays a wrap, so taking the list off and setting it again leaves it the row it was.
            let continues = above.is_some() && wrapped(i);
            let indent = match above.filter(|_| wrapped(i)) {
                Some(Above::Item { rest, .. }) => {
                    out.push(LineIndent { first: rest, rest, item: false, listed: true, glued: 0, wrap: wrap_gap(i) });
                    continue;
                }
                Some(Above::Plain { first, was_item: true }) => first,
                Some(Above::Plain { .. }) => source_left(i).unwrap_or(0.0),
                None => {
                    // A row hanging under an item of a list written elsewhere, whose break the
                    // page doesn't have as a wrap, is still that item's row.
                    if let Some(Above::Item { first, rest, marked: false }) = above
                        && source.is_some_and(|row| row > 0)
                        && source_left(i).is_some_and(|l| l - first > 0.5)
                    {
                        out.push(LineIndent { first: rest, rest, item: false, listed: true, glued: 0, wrap: None });
                        continue;
                    }
                    let first = source_left(i).unwrap_or(0.0);
                    let was_item = source.is_some_and(|row| first_run(row).is_some_and(|run| run.list_item.is_some()) || old_hang(row).is_some());
                    above = Some(Above::Plain { first, was_item });
                    first
                }
            };
            out.push(LineIndent { wrap: wrap_gap(i).filter(|_| continues), ..plain(indent) });
            continue;
        };
        let glued = text.get(..marker).map_or(0, |m| m.chars().count());
        // An item the page has stays one, unless the draft took its marker off: the line is that
        // row's text without its marker ("1. 3. Oktober" taken off reads "3. Oktober", which still
        // opens like an item but is the date it was).
        let taken_off = source.is_some_and(|row| {
            rows_are_lines(block)
                && old_lines.get(row).and_then(|old| list_marker(old).and_then(|(_, len)| old.get(len..))).is_some_and(|rest| rest == text)
        });
        let on_page = !taken_off && source.and_then(first_run).is_some_and(|line| line.list_item.is_some());
        // The item above a line the draft added: the new line starts where it starts.
        let typed = source.is_none();
        let under = match above {
            Some(Above::Item { first, rest, marked }) if typed => Some((first, rest, marked)),
            _ => None,
        };
        let first = source_left(i).or(under.map(|(first, ..)| first)).unwrap_or(0.0);
        // A line the draft added under a list is an item of it (as Enter makes one).
        let typed_item = had_items && typed_here.get(i).copied().unwrap_or(false);
        let item = if set_here || on_page || typed_item {
            let hang = marker_width(range.start..range.start.saturating_add(glued))?;
            if !hang.is_finite() {
                return Err(EditError::Invalid("the list marker's width can't be measured".into()));
            }
            let hang = hang.max(0.0);
            if set_here && let Some(row) = source {
                grow = grow.max(hang - old_hang(row).unwrap_or(0.0));
            }
            Some(Above::Item { first, rest: first + hang, marked: true })
        } else if let Some((above_first, above_rest, _)) = under {
            // A new line under an item of a list written elsewhere hangs as that item does.
            Some(Above::Item { first, rest: first + (above_rest - above_first), marked: false })
        } else if taken_off {
            // An item whose marker was taken off is a paragraph again: the rows it wraps onto come
            // back to its edge, though its text still opens like an item.
            None
        } else {
            // What the row after it shows, when that row is not another item.
            plain_rows
                .get(i + 1)
                .filter(|(_, next)| list_marker(next).is_none() && sources.get(i + 1).copied().flatten().is_some_and(|row| row > 0))
                .and_then(|_| source_left(i + 1))
                .filter(|l| l - first > 0.5)
                .map(|l| Above::Item { first, rest: l, marked: false })
        };
        match item {
            Some(Above::Item { first, rest, marked }) => out.push(LineIndent { first, rest, item: marked, listed: true, glued, wrap: None }),
            _ => out.push(plain(first)),
        }
        above = item.or(Some(Above::Plain { first, was_item: taken_off }));
    }
    // A paragraph that had items and has none now is laid out here too: its rows come back from
    // their hanging indents.
    Ok((set.iter().any(|on| *on) || had_items || out.iter().any(|line| line.listed)).then_some(ListLayout { lines: out, grow: grow.max(0.0) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_is_a_bullet_or_a_number_with_a_full_stop_then_white_space() {
        assert_eq!(list_marker("• Item"), Some((ListMarker::Bullet, 4)));
        assert_eq!(list_marker("•"), Some((ListMarker::Bullet, 3)));
        assert_eq!(list_marker("12. Item"), Some((ListMarker::Number(12), 4)));
        assert_eq!(list_marker("7."), Some((ListMarker::Number(7), 2)));
        // A tab or a no-break space after the marker, as other writers set it.
        assert_eq!(list_marker("3.\tItem"), Some((ListMarker::Number(3), 3)));
        assert_eq!(list_marker("•\u{a0}Item"), Some((ListMarker::Bullet, 5)));
        // Prose that opens with a number, text set against the marker, an indented line, and a
        // number of more digits than a marker has.
        for prose in
            ["1.5 litres", "1.Text", "•Item", " • Item", "1) Item", "a. Item", "- Item", "1234567. Item", ". Item", "", "0. Null", "01. Eins"]
        {
            assert_eq!(list_marker(prose), None, "{prose:?}");
        }
        // Every marker reads back as written.
        for marker in [ListMarker::Bullet, ListMarker::Number(1), ListMarker::Number(MAX_LIST_NUMBER)] {
            let text = marker.text();
            assert_eq!(list_marker(&text), Some((marker, text.len())));
        }
    }
}
