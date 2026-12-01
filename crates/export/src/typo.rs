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

/// A stroke or a filled area at most this thick (points) is a rule, a line drawn across the text
/// or around cells, and not a filled box. Rules in print are hairlines to about 2 pt; a box or a
/// band holds a line of text, so it is several points taller than the thickest rule. The value is
/// in points because a rule is drawn at a weight of its own, not at the size of the text beside it.
pub(crate) const RULE_THICK: f64 = 3.0;

/// A gap between two runs wider than this (as a fraction of the text size) is a word space the
/// text left out. A word space in a justified or tight line shrinks to about a third of an em
/// less its shrink (TeX's interword glue for a 10 pt face: 3.33 pt, shrinking by 1.11 pt), so
/// any gap past an eighth of an em is a space; kerning and letter spacing are far smaller. It is
/// the gap the reading-block grouping uses for the same purpose.
pub(crate) const WORD_GAP: f64 = 0.12;

/// A natural word space, as a fraction of the text size: the space a face sets between words
/// before a line is stretched or shrunk to fit. Text faces draw it about a quarter of an em wide
/// (Times 0.25 em, Helvetica 0.278 em; TeX's interword glue for a 10 pt face is 3.33 pt). A word
/// that wraps needed this much room besides its own width, and lines that end together within it
/// end at one measure: they differ by side bearings and hyphens, not by a word.
pub(crate) const WORD_SPACE: f64 = 0.25;

/// How wide (points) the first word of a row of text is: its box, when the page's words on the
/// row are known (`words`, the row's of [`crate::layout::Block::row_words`]); otherwise the share
/// of the row's width (`row`, its box) that the first word of `text` takes of the characters of
/// `line`, the row's text. `None` when the row has no characters to share its width.
pub(crate) fn first_word_width(words: Option<&[[f64; 4]]>, text: &str, line: &str, row: [f64; 4]) -> Option<f64> {
    if let Some(width) = words.and_then(<[[f64; 4]]>::first).map(|w| w[2] - w[0]).filter(|w| w.is_finite() && *w >= 0.0) {
        return Some(width);
    }
    let chars = line.chars().count();
    if chars == 0 {
        return None;
    }
    let first = text.split_whitespace().next().map_or(0, |w| w.chars().count());
    Some((row[2] - row[0]).max(0.0) * first as f64 / chars as f64)
}

/// Whether the next line's first word (`next_first_word` wide, points) would fit on a line that
/// ends at `line_end`, before the right edge of its measure (`measure_right`). Text that runs on
/// breaks a line only where its next word doesn't fit, so a line that leaves room for the next
/// line's first word ended there by choice.
pub(crate) fn would_fit_next_word(line_end: f64, measure_right: f64, next_first_word: f64) -> bool {
    line_end + next_first_word <= measure_right
}

/// How far (as a fraction of the text size) cells set at one tab stop may stand apart and still
/// line up on it. A tab aligns the cells' edges exactly; the edges read from their glyphs differ by
/// the side bearings of the first or last glyph, a few hundredths of an em, and by the advance of
/// a narrower figure in a column of figures set flush right. An eighth of an em covers both and
/// stays well under the width of any word, so cells that merely start near one another don't.
pub(crate) const ALIGN: f64 = 0.12;

/// Text turned by no more than this (degrees) is upright: a writer sets it on a level line. A
/// baseline read from the page's text matrix is level to within rounding, which stays far below
/// a tenth of a degree; text set turned on purpose is turned by whole degrees or more.
pub(crate) const UPRIGHT: f64 = 0.1;

/// A colour whose sRGB components (0 to 1) are each at least this is the paper's white: a box
/// filled with it covers nothing. Producers write white as 1, or rounded from 255/255 or a
/// profile's white, which stays within a hundredth of it.
pub(crate) const PAPER_WHITE: f64 = 0.99;

/// A line pitch is read as one between these multiples of the text size; outside them it is two
/// lines' worth of a paragraph whose rows were misread, or lines that overlap (a superscript set
/// on a line of its own). Text set solid has a pitch of its ascender plus descender, about an em,
/// and tightened text a little less; past three em there is room for two lines between.
pub(crate) const MIN_PITCH: f64 = 0.8;
pub(crate) const MAX_PITCH: f64 = 3.0;

/// The leading of lines set one after another at text size `size`, from the steps between
/// successive lines (points, the higher line's position less the lower one's): the smallest step
/// that is a line pitch ([`MIN_PITCH`], [`MAX_PITCH`]). Lines of one paragraph or list stand a
/// leading apart, and a larger step is that leading plus space set between entries or groups of
/// them, so the smallest step is the leading and every larger one keeps its extra as space. A
/// median would be the space between groups wherever most lines are set apart, and the lines set
/// closer would drift.
pub(crate) fn leading(steps: impl IntoIterator<Item = f64>, size: f64) -> Option<f64> {
    if !(size.is_finite() && size > 0.0) {
        return None;
    }
    steps.into_iter().filter(|s| s.is_finite() && (MIN_PITCH * size..=MAX_PITCH * size).contains(s)).reduce(f64::min)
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

    /// The leading is the step of lines set one after another, whatever share of the steps has
    /// space added between entries, at any size and pitch; overlapping or misread steps are not
    /// pitches.
    #[test]
    fn leading_is_the_step_without_added_space() {
        for size in [6.0, 9.0, 12.0, 30.0] {
            for pitch in [0.9, 1.15, 1.5, 2.2] {
                for spaced in [0usize, 1, 3, 7] {
                    // Of every eight steps, `spaced` carry half a line of space more.
                    let steps: Vec<f64> = (0..24).map(|k| if k % 8 < spaced { (pitch + 0.5) * size } else { pitch * size }).collect();
                    let l = leading(steps.iter().copied(), size);
                    assert!(l.is_some_and(|l| (l - pitch * size).abs() < 1e-9), "{size} {pitch} {spaced}: {l:?}");
                }
                // A superscript line or two lines read as one are no pitch.
                let odd = [0.3 * size, pitch * size, 7.0 * size, f64::NAN];
                assert!(leading(odd, size).is_some_and(|l| (l - pitch * size).abs() < 1e-9), "{size} {pitch}");
            }
        }
        assert_eq!(leading([10.0], f64::NAN), None);
        assert_eq!(leading([0.1, 100.0], 10.0), None);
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
