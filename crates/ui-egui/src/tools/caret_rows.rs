//! The side of a soft wrap a caret is on, for the text editor hosts: which laid-out row a caret's
//! [`CaretAffinity`] names, and which affinity keeps a caret on the row it was placed on.

use std::ops::Range;

use craft::text::ui::editor::{CaretAffinity, HostRun};

/// The editor needs each directional run in logical order, with advances in document units.
/// Adjacent logical carets can be on opposite sides of a number in a right-to-left line.
pub(crate) fn host_runs(text: &str, row: &egui::epaint::text::Row, scale: f32) -> Vec<HostRun> {
    let mut runs: Vec<HostRun> = Vec::new();
    for ((byte, c), glyph) in text.char_indices().zip(&row.glyphs) {
        if runs.last().is_none_or(|run| run.rtl != glyph.is_rtl()) {
            runs.push(HostRun::new(byte..byte, glyph.is_rtl(), Vec::new(), Vec::new()));
        }
        if let Some(run) = runs.last_mut() {
            run.bytes.end = byte + c.len_utf8();
            run.positions.push(glyph.pos.x * scale);
            run.widths.push(glyph.advance_width * scale);
        }
    }
    if runs.is_empty() {
        runs.push(HostRun::new(0..0, false, Vec::new(), Vec::new()));
    }
    runs
}

/// The row holding char `at`, from each row's chars (line breaks excluded). At a soft wrap two rows
/// share (one ends where the next starts), `Upstream` names the row the wrap ends and `Downstream`
/// the row it starts.
pub(crate) fn row_at(rows: &[Range<usize>], at: usize, affinity: CaretAffinity) -> usize {
    if affinity == CaretAffinity::Upstream
        && let Some(row) = rows.windows(2).position(|pair| pair[0].end == at && pair[1].start == at)
    {
        return row;
    }
    rows.iter().rposition(|row| row.start <= at).unwrap_or(0)
}

/// The affinity that keeps a caret at `at` on `row`: upstream only when `at` ends that row at a soft
/// wrap, downstream everywhere else.
pub(crate) fn affinity_on(rows: &[Range<usize>], at: usize, row: usize) -> CaretAffinity {
    let ends_at_wrap = rows.get(row).is_some_and(|r| r.end == at) && rows.get(row + 1).is_some_and(|next| next.start == at);
    if ends_at_wrap { CaretAffinity::Upstream } else { CaretAffinity::Downstream }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "abc def" wrapped after "abc " (a soft wrap at 4), then a hard break, then "gh".
    const ROWS: [Range<usize>; 3] = [0..4, 4..7, 8..10];

    #[test]
    fn a_soft_wrap_belongs_to_the_row_its_affinity_names() {
        assert_eq!(row_at(&ROWS, 4, CaretAffinity::Downstream), 1);
        assert_eq!(row_at(&ROWS, 4, CaretAffinity::Upstream), 0);
        for affinity in [CaretAffinity::Downstream, CaretAffinity::Upstream] {
            assert_eq!(row_at(&ROWS, 2, affinity), 0);
            // A hard line break is not shared: the end of a row before one stays on that row.
            assert_eq!(row_at(&ROWS, 7, affinity), 1);
            assert_eq!(row_at(&ROWS, 9, affinity), 2);
        }
        assert_eq!(row_at(&[], 3, CaretAffinity::Upstream), 0);
    }

    #[test]
    fn only_the_end_of_a_wrapped_row_is_upstream() {
        assert_eq!(affinity_on(&ROWS, 4, 0), CaretAffinity::Upstream);
        assert_eq!(affinity_on(&ROWS, 4, 1), CaretAffinity::Downstream);
        assert_eq!(affinity_on(&ROWS, 7, 1), CaretAffinity::Downstream);
        assert_eq!(affinity_on(&ROWS, 10, 2), CaretAffinity::Downstream);
        for (at, row) in [(4, 0), (4, 1), (7, 1), (0, 0)] {
            assert_eq!(row_at(&ROWS, at, affinity_on(&ROWS, at, row)), row);
        }
    }
}
