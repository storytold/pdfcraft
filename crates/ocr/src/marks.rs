//! A drawing's lines read into a number.
//!
//! On a drawing, a dimension's value sits in a gap of its dimension line or at the end of a short
//! leader, with an arrowhead beside it. The detector boxes the value with the line's or the
//! arrowhead's ink that touches its row, and the recogniser reads that ink as the nearest mark:
//! `-0.250in`, `2.125-`, `1.063in -` (#8750). A minus sign, a range's dash or an underscore that
//! belongs to the text is a short stroke on its own; a line or an arrowhead runs on out of the
//! word's box. So a mark at either end of a word that holds a digit, or a word that is only marks,
//! goes when the mark's own ink, the outermost ink at that end in the middle of the word's height
//! (an underline below it does not count), joins ink that reaches past the box by [`REACH`] of the
//! word's height.

use crate::{Line, OcrImage};

/// The characters a line's or an arrowhead's ink is read as.
const MARKS: [char; 4] = ['-', '=', '~', '_'];
/// How far into the word the ink of an end is taken from, in word heights: about one character.
const ZONE: f32 = 0.6;
/// The share of the word's height at its top and at its bottom that seeds no ink: an underline
/// or an overline is not the line a value sits on.
const BAND: f32 = 0.25;
/// How far past the word's box the ink must reach, in word heights, to be a line's: a minus sign
/// pressed against its box can stick out a little.
const REACH: f32 = 0.3;
/// How far around the word the ink is followed, in word heights.
const WINDOW: f32 = 4.0;
/// Ink is darker than this percentage of the paper's grey (the image's median).
const INK_PERCENT: u32 = 60;

/// Strip from `lines` (read from `image`, in its pixels) the marks that are a line's or an
/// arrowhead's ink, and drop the words that are nothing else.
pub(crate) fn strip_line_marks(lines: &mut [Line], image: &OcrImage) {
    let is_mark = |c: char| MARKS.contains(&c);
    let wanted = |t: &str| {
        !t.is_empty() && (t.chars().all(is_mark) || (t.chars().any(|c| c.is_ascii_digit()) && (t.starts_with(is_mark) || t.ends_with(is_mark))))
    };
    if !lines.iter().flat_map(|l| &l.words).any(|w| wanted(w.text.trim())) {
        return;
    }
    let page = Page { image, threshold: ink_threshold(image) };
    for line in lines.iter_mut() {
        line.words.retain_mut(|w| {
            let text = w.text.trim();
            if !wanted(text) {
                return true;
            }
            if text.chars().all(is_mark) {
                return !page.runs_out(w.rect, Part::Whole);
            }
            let mut text = text.to_string();
            if text.starts_with(is_mark) && page.runs_out(w.rect, Part::Start) {
                text = text.trim_start_matches(is_mark).trim_start().to_string();
            }
            if text.ends_with(is_mark) && page.runs_out(w.rect, Part::End) {
                text = text.trim_end_matches(is_mark).trim_end().to_string();
            }
            w.text = text;
            !w.text.is_empty()
        });
    }
}

/// Which part of a word's box the ink is taken from.
#[derive(Clone, Copy)]
enum Part {
    Start,
    End,
    Whole,
}

struct Page<'a> {
    image: &'a OcrImage,
    /// The grey under which a pixel is ink.
    threshold: u32,
}

impl Page<'_> {
    fn ink(&self, x: i64, y: i64) -> bool {
        x >= 0
            && y >= 0
            && x < i64::from(self.image.width())
            && y < i64::from(self.image.height())
            && self.image.gray(x, y).is_some_and(|g| u32::from(g) < self.threshold)
    }

    /// Whether the mark at `end` of the word boxed by `rect` ([left, top, right, bottom], pixels)
    /// joins ink that reaches past the box by [`REACH`] of its height. The mark is the outermost
    /// column of ink at that end, in the middle of the word's height: the rest of the end's zone
    /// can hold a digit, whose own ink (down to an underline, say) says nothing of the mark's
    /// (review on #8761). The ink is followed, pixel to pixel in all eight directions (a thin
    /// diagonal leader touches only at corners), through the end's own columns and outside the
    /// box, never through the rest of the word (whose letters can touch anything), within
    /// [`WINDOW`] heights of the box.
    fn runs_out(&self, rect: [f32; 4], end: Part) -> bool {
        let [l, t, r, b] = rect;
        if !(l.is_finite() && t.is_finite() && r.is_finite() && b.is_finite()) || r <= l || b <= t {
            return false;
        }
        let h = b - t;
        let (l, t, r, b) = (l.floor() as i64, t.floor() as i64, r.ceil() as i64, b.ceil() as i64);
        let zone = (h * ZONE).ceil() as i64;
        let (z0, z1) = match end {
            Part::Start => (l, (l + zone).min(r)),
            Part::End => ((r - zone).max(l), r),
            Part::Whole => (l, r),
        };
        let band = (h * BAND).floor() as i64;
        let reach = (h * REACH).ceil() as i64;
        let win = (h * WINDOW).ceil() as i64;
        let (wx0, wy0) = ((l - win).max(0), (t - win).max(0));
        let (wx1, wy1) = ((r + win).min(i64::from(self.image.width())), (b + win).min(i64::from(self.image.height())));
        if wx1 <= wx0 || wy1 <= wy0 {
            return false;
        }
        let ww = (wx1 - wx0) as usize;
        let mut seen = vec![false; ww * (wy1 - wy0) as usize];
        // The ink the search may step on: the end's own columns, and anything outside the box.
        let open = |x: i64, y: i64| x >= wx0 && x < wx1 && y >= wy0 && y < wy1 && ((z0..z1).contains(&x) || x < l || x >= r || y < t || y >= b);
        let mut queue: Vec<(i64, i64)> = Vec::new();
        let mut step = |x: i64, y: i64, queue: &mut Vec<(i64, i64)>| {
            if !open(x, y) {
                return;
            }
            let i = (y - wy0) as usize * ww + (x - wx0) as usize;
            if seen.get(i) == Some(&false) && self.ink(x, y) {
                if let Some(s) = seen.get_mut(i) {
                    *s = true;
                }
                queue.push((x, y));
            }
        };
        let rows = (t + band)..(b - band).max(t + band + 1);
        let inked = |x: i64| rows.clone().any(|y| self.ink(x, y));
        // The mark's own column: the outermost inked one at the end (every column of a lone mark).
        let seeds: Vec<i64> = match end {
            Part::Start => (z0..z1).find(|&x| inked(x)).into_iter().collect(),
            Part::End => (z0..z1).rev().find(|&x| inked(x)).into_iter().collect(),
            Part::Whole => (z0..z1).collect(),
        };
        for x in seeds {
            for y in rows.clone() {
                step(x, y, &mut queue);
            }
        }
        while let Some((x, y)) = queue.pop() {
            if x < l - reach || x >= r + reach || y < t - reach || y >= b + reach {
                return true;
            }
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                step(x + dx, y + dy, &mut queue);
            }
        }
        false
    }
}

/// The grey under which a pixel is ink: [`INK_PERCENT`] of the image's median grey, which is the
/// paper on any page that is mostly paper.
fn ink_threshold(image: &OcrImage) -> u32 {
    let mut histogram = [0usize; 256];
    for px in image.rgba().as_chunks::<4>().0 {
        let g = (299 * u32::from(px[0]) + 587 * u32::from(px[1]) + 114 * u32::from(px[2])) / 1000;
        if let Some(n) = histogram.get_mut(g.min(255) as usize) {
            *n += 1;
        }
    }
    let half = (image.width() as usize * image.height() as usize) / 2;
    let mut seen = 0;
    let median = histogram.iter().position(|&n| {
        seen += n;
        seen > half
    });
    median.map_or(128, |m| m as u32 * INK_PERCENT / 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Word;

    /// A white page `w` × `h` with black boxes ([left, top, right, bottom], pixels) on it.
    fn page(w: u32, h: u32, ink: &[[u32; 4]]) -> OcrImage {
        let mut px = vec![255u8; (w * h * 4) as usize];
        for &[l, t, r, b] in ink {
            for y in t..b {
                for x in l..r {
                    let o = ((y * w + x) * 4) as usize;
                    px[o..o + 3].fill(0);
                }
            }
        }
        OcrImage::new(w, h, px).unwrap()
    }

    fn read(lines: Vec<Vec<(&str, [f32; 4])>>, image: &OcrImage) -> Vec<Vec<String>> {
        let mut lines: Vec<Line> = lines.into_iter().map(|l| Line { words: l.into_iter().map(|(t, r)| Word::new(t, r, "ocrs")).collect() }).collect();
        strip_line_marks(&mut lines, image);
        lines.into_iter().map(|l| l.words.into_iter().map(|w| w.text).collect()).collect()
    }

    /// A value 40 px tall at x 200–400 on a 1000 × 400 page: its digits are blocks, and the
    /// marks the tests draw beside them stand for a dimension line, a leader and an arrowhead.
    const VALUE: [f32; 4] = [200.0, 180.0, 400.0, 220.0];
    fn digits() -> Vec<[u32; 4]> {
        vec![[230, 182, 250, 218], [270, 182, 290, 218], [310, 182, 330, 218], [350, 182, 370, 218]]
    }

    /// A dimension line through the word's end, read as a trailing `-`, goes; so does one read
    /// at its start, and a line's piece read as a word of its own (#8750).
    #[test]
    fn a_dimension_line_read_into_a_value_is_stripped() {
        let mut ink = digits();
        ink.push([380, 199, 600, 202]); // the line from the last digit's side out to the right
        ink.push([0, 199, 215, 202]); // and from the left into the box
        let image = page(1000, 400, &ink);
        assert_eq!(read(vec![vec![("-2.710-", VALUE)]], &image), vec![vec!["2.710"]]);
        // A piece of the line read on its own, in a box of its own on the line.
        assert_eq!(
            read(vec![vec![("2.710", VALUE), ("-", [420.0, 190.0, 460.0, 210.0])]], &page(1000, 400, &[[230, 182, 370, 218], [405, 199, 600, 202]])),
            vec![vec!["2.710"]]
        );
    }

    /// A short leader bent off an arrow's line: the stub at the value's middle height runs into
    /// the arrow's line, which runs on above the word.
    #[test]
    fn a_leader_bent_up_from_a_value_is_stripped() {
        let mut ink = digits();
        ink.push([205, 199, 222, 202]); // the stub, inside the box
        ink.push([205, 40, 208, 202]); // the arrow's line, up out of it
        assert_eq!(read(vec![vec![("-0.250in", VALUE)]], &page(1000, 400, &ink)), vec![vec!["0.250in"]]);
    }

    /// A thin diagonal leader, touching pixel to pixel only at corners, is followed out of the box
    /// (review on #8761).
    #[test]
    fn a_thin_diagonal_leader_is_followed() {
        let mut ink = digits();
        for k in 0..=40 {
            ink.push([210 - k, 200 - k, 211 - k, 201 - k]);
        }
        assert_eq!(read(vec![vec![("-0.250in", VALUE)]], &page(1000, 400, &ink)), vec![vec!["0.250in"]]);
    }

    /// Marks that are the text's own stay: a minus sign, a range's dash between two values, an
    /// underscore under a value that an underline runs on from, a hyphen in a word with no digit.
    #[test]
    fn a_minus_sign_or_a_dash_of_the_text_stays() {
        let mut ink = digits();
        ink.push([206, 199, 222, 202]); // a minus sign: a short stroke on its own
        let image = page(1000, 400, &ink);
        assert_eq!(read(vec![vec![("-0.005", VALUE)]], &image), vec![vec!["-0.005"]]);
        assert_eq!(
            read(
                vec![vec![(".015", [100.0, 180.0, 180.0, 220.0]), ("-", [200.0, 180.0, 230.0, 220.0]), (".025", [250.0, 180.0, 330.0, 220.0])]],
                &page(1000, 400, &[[205, 199, 222, 202]])
            ),
            vec![vec![".015", "-", ".025"]]
        );
        // An underline under the value, running on out of the box, starts nothing: it lies in the
        // bottom of the box, where no ink is taken from.
        let mut under = digits();
        under.push([150, 216, 600, 219]);
        assert_eq!(read(vec![vec![("0.250_", VALUE)]], &page(1000, 400, &under)), vec![vec!["0.250_"]]);
        // A minus sign beside a digit that an underline runs on from: the digit's ink reaches out,
        // the minus sign's does not, and the minus sign stays (review on #8761).
        let short = [200.0, 180.0, 240.0, 220.0];
        assert_eq!(
            read(vec![vec![("-1", short)]], &page(1000, 400, &[[202, 199, 210, 202], [216, 182, 234, 218], [180, 216, 300, 219]])),
            vec![vec!["-1"]]
        );
        // No digit: a word's hyphen is never looked at.
        let mut line = digits();
        line.push([380, 199, 600, 202]);
        assert_eq!(read(vec![vec![("SEE-", VALUE)]], &page(1000, 400, &line)), vec![vec!["SEE-"]]);
    }

    /// Boxes outside the image, empty or not finite, cost nothing and change nothing.
    #[test]
    fn odd_boxes_change_nothing() {
        let image = page(100, 100, &[[0, 40, 100, 43]]);
        for rect in [[-50.0, -50.0, -10.0, -10.0], [10.0, 10.0, 10.0, 10.0], [f32::NAN, 0.0, 5.0, 5.0], [200.0, 200.0, 300.0, 300.0]] {
            assert_eq!(read(vec![vec![("-1", rect)]], &image), vec![vec!["-1"]], "{rect:?}");
        }
        assert!(read(Vec::new(), &image).is_empty());
    }
}
