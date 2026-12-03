//! Soft-wrap sides for PdfCraft's canvas text hosts ([`TextEditorHost`]).
//!
//! The shared editor names the side of a soft wrap with a [`CaretAffinity`]: at a char offset where one laid-out
//! line ends and the next begins, `Upstream` is the line that ends there and `Downstream` the one that starts there.
//! The hosts lay their text out by line, so these helpers turn an affinity into a line and back.
//!
//! [`TextEditorHost`]: craft::text::ui::editor::TextEditorHost

use craft::text::ui::editor::{CaretAffinity, HostLine, TextReplacement, TextSelection};

/// Whether `at` is a soft wrap: line `line` ends there and the next line starts there.
fn wraps_after(lines: &[HostLine], at: usize, line: usize) -> bool {
    lines.get(line).is_some_and(|row| row.chars.end == at) && lines.get(line + 1).is_some_and(|next| next.chars.start == at)
}

/// The line the caret at `at` is drawn on, when `at` is a soft wrap; `None` elsewhere, where only one line holds it.
pub(crate) fn wrap_line(lines: &[HostLine], at: usize, affinity: CaretAffinity) -> Option<usize> {
    let ending = (0..lines.len()).find(|&line| wraps_after(lines, at, line))?;
    Some(if affinity == CaretAffinity::Upstream { ending } else { ending + 1 })
}

/// The line holding `at` on `affinity`'s side of a soft wrap.
pub(crate) fn line_of(lines: &[HostLine], at: usize, affinity: CaretAffinity) -> usize {
    wrap_line(lines, at, affinity)
        .or_else(|| lines.iter().position(|row| row.chars.start <= at && at <= row.chars.end))
        .unwrap_or_else(|| lines.len().saturating_sub(1))
}

/// The side of a soft wrap that keeps a caret at `at` on line `line`.
pub(crate) fn affinity_on(lines: &[HostLine], at: usize, line: usize) -> CaretAffinity {
    if wraps_after(lines, at, line) { CaretAffinity::Upstream } else { CaretAffinity::Downstream }
}

/// The line `lines` lines from `line`, within the text's `count` lines.
pub(crate) fn stepped(line: usize, lines: i32, count: usize) -> usize {
    (line as i64 + i64::from(lines)).clamp(0, count.saturating_sub(1) as i64) as usize
}

/// A replacement at `start` that kept `inserted` chars, with the caret after them.
pub(crate) fn replaced(start: usize, inserted: usize) -> TextReplacement {
    TextReplacement::new(start..start + inserted, TextSelection::caret_at(start + inserted))
}
