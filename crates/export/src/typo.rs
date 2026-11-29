//! Typographic measures that every pass of the export shares, so that a block is one line, or two
//! boxes share a line, by the same rule wherever the question is asked. Distances are relative to
//! the text size, where text is concerned, so that the rules hold at any size and on any page.

/// A box no taller than this many times its text size holds one line of text. One line of a
/// face is as tall as its ascender plus its descender, which is 1.0 to 1.25 em for text faces
/// (ISO 32000 §9.8.1, `Ascent` and `Descent`); a superscript or an accent adds a little. Two lines
/// are one line plus a line pitch, and a pitch is at least 0.8 em even in text set tight, so two
/// lines are at least about 1.9 em tall. The threshold sits between the two.
pub(crate) const ONE_LINE: f64 = 1.7;

/// Whether a box `height` tall holds one line of text set at `size` (see [`ONE_LINE`]).
pub(crate) fn one_line(height: f64, size: f64) -> bool {
    height <= ONE_LINE * size
}

/// Whether two boxes ([x0, y0, x1, y1]) share a line: they overlap vertically by more than half
/// the shorter one. Two lines of one paragraph overlap by at most the part of a line box that the
/// pitch leaves (none at a pitch of a line's height or more), and runs of one line in different
/// sizes or fonts overlap by most of the shorter run.
pub(crate) fn same_line(a: [f64; 4], b: [f64; 4]) -> bool {
    a[3].min(b[3]) - a[1].max(b[1]) > 0.5 * (a[3] - a[1]).min(b[3] - b[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_scales_with_the_size() {
        for size in [6.0, 9.0, 11.0, 24.0, 72.0] {
            // A line box, ascender plus descender, and two lines set solid and set loose.
            assert!(one_line(1.2 * size, size), "{size}");
            assert!(!one_line(size + 0.9 * size, size), "{size}");
            assert!(!one_line(size + 1.5 * size, size), "{size}");
        }
    }

    #[test]
    fn same_line_holds_at_any_size_and_pitch() {
        for size in [6.0, 10.0, 18.0, 48.0] {
            for pitch in [1.0, 1.2, 1.5, 2.0] {
                let line = |top: f64, s: f64| [0.0, top - s, 100.0, top];
                let a = line(700.0, size);
                // The next line of a paragraph is not on this line.
                assert!(!same_line(a, line(700.0 - pitch * size, size)), "{size} {pitch}");
                // A smaller run on the same baseline is.
                let small = [100.0, 700.0 - size, 140.0, 700.0 - 0.3 * size];
                assert!(same_line(a, small), "{size} {pitch}");
            }
        }
    }
}
