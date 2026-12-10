//! Which side of a soft wrap a caret is on, for the canvas text editors' hosts.
//!
//! At a soft wrap one char offset is both the end of a row and the start of the next. The editor names the side
//! with a [`CaretAffinity`]: `Upstream` is the row ending there (a click past a row's end, End), `Downstream` the
//! row starting there (everything else).

use std::ops::Range;

use craft::text::ui::editor::CaretAffinity;

/// The row of `rows` holding `offset` on the side `affinity` names. Without a shared wrap there, the row `fallback`
/// gives: each host keeps its own rule for which row an offset belongs to.
pub(crate) fn row_at(rows: &[Range<usize>], offset: usize, affinity: CaretAffinity, fallback: impl FnOnce() -> usize) -> usize {
    if affinity == CaretAffinity::Upstream
        && let Some(row) = rows.windows(2).position(|pair| pair[0].end == offset && pair[1].start == offset)
    {
        return row;
    }
    fallback()
}

/// The side of a wrap that puts `offset` on row `row`: `Upstream` when the row ends where the next one starts,
/// at `offset`.
pub(crate) fn affinity_on(rows: &[Range<usize>], offset: usize, row: usize) -> CaretAffinity {
    let ends_here = rows.get(row).is_some_and(|r| r.end == offset);
    let next_starts_here = rows.get(row + 1).is_some_and(|r| r.start == offset);
    if ends_here && next_starts_here { CaretAffinity::Upstream } else { CaretAffinity::Downstream }
}

/// Whether `offset` is a soft wrap of `rows`: the end of one row and the start of the next.
pub(crate) fn at_wrap(rows: &[Range<usize>], offset: usize) -> bool {
    rows.windows(2).any(|pair| pair[0].end == offset && pair[1].start == offset)
}
