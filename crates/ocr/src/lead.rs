//! A word's box from the detector can start past a narrow first character set a little apart
//! from the rest, such as the `1.` of `1.250`. That character is a small
//! region of its own in the detector's mask, which the detector drops, and the recogniser, given
//! the box, never sees it: `1.250` reads `250` (#8768).
//!
//! So before the lines are formed, a word's box is widened to its left over ink beside it: small
//! pieces of ink, each a connected region of the page that lies within the word's height and
//! begins no more than [`GAP`] word heights from the box or from the piece before it, up to
//! [`REACH`] word heights in all, clear of every other word's box by [`CLEAR`] of a height. At least one piece must cross
//! the middle of the word's height, as a digit or a minus sign does, so a lone dot or comma
//! widens nothing. Ink that runs on out of that reach (a rule, a leader, an underline), a letter
//! of a word the detector found, and a list's bullet widen nothing either.

use rten_imageproc::{PointF, RotatedRect};

/// How far left of a word's box its pieces of ink may reach, in word heights.
const REACH: f32 = 1.2;
/// The widest gap, in word heights, between a piece and the box or the piece before it.
const GAP: f32 = 0.5;
/// How far above and below the box a piece may reach, in word heights.
const SLACK: f32 = 0.25;
/// The middle of a word's height that a piece must cross: this fraction off its top and bottom.
const BAND: f32 = 0.25;
/// A bullet is at least this many word heights tall, and its ink fills at least this much of its
/// box (a disc fills 0.79 of it).
const BULLET_SIZE: f32 = 0.2;
const BULLET_FILL: f32 = 0.65;
/// How far, in word heights, a widened box keeps clear of another word's box.
const CLEAR: f32 = 0.15;
/// Ink is darker than this percentage of the paper's grey (the image's median).
const INK_PERCENT: u32 = 60;

/// Widen the boxes of `words`, found in `pixels` (`width` × `height`, 1 or 3 bytes per pixel),
/// over the narrow first characters the detector left out of them. Boxes that are not upright,
/// and images that are not that size, are left as they are.
pub(crate) fn widen_to_lead(words: &mut [RotatedRect], pixels: &[u8], width: u32, height: u32) {
    let Some(page) = Page::new(pixels, width, height) else { return };
    // Every other box keeps its ink, whichever way it lies: the detector fits a small word's box
    // at any angle.
    let bounds: Vec<Option<[f32; 4]>> = words.iter().map(extent).collect();
    for (i, word) in words.iter_mut().enumerate() {
        let Some(own) = upright_bounds(word) else { continue };
        let others = bounds.iter().enumerate().filter(|&(j, _)| j != i).filter_map(|(_, b)| *b);
        let Some(left) = page.lead(own, &others.collect::<Vec<_>>()) else { continue };
        let grow = own[0] - left;
        if grow > 0.0 {
            // The detector's boxes face any of four ways: grow whichever side runs across the page.
            // The centre moves straight across, so the ends of a box a few degrees askew move up
            // or down by up to grow / 2 · sin: within REACH and the 0.1 sin `upright_bounds`
            // allows, 0.06 of the box's upright height. `pad_line` pads each box above and below
            // by 0.12 of the line's median word height (`LINE_PAD_ACROSS`), so that covers the
            // drift while the box stands no more than twice the median tall, as a word on its own
            // line or among words of its size does; most widened boxes are tilted far less than
            // the limit and drift far less. Past twice the median, a tilted box can lose a sliver
            // of ink at an end. Growing
            // along the box's own axis instead doubles that at the new end, and a small word's
            // box is often askew on a level line: it put that end over the next line on dense
            // pages, which were then read twice.
            let c = word.center();
            let (w, h) = if word.up_axis().y.abs() > word.up_axis().x.abs() {
                (word.width() + grow, word.height())
            } else {
                (word.width(), word.height() + grow)
            };
            *word = RotatedRect::new(PointF::from_yx(c.y, c.x - grow / 2.0), word.up_axis(), w, h);
        }
    }
}

/// The box [left, top, right, bottom] of a word whose box is square to the page (within about
/// 6°), or `None`. The detector fits each box to its region whichever way round, so its up axis
/// can point along any of the page's four directions.
fn upright_bounds(word: &RotatedRect) -> Option<[f32; 4]> {
    let up = word.up_axis();
    let side = word.width().min(word.height());
    let square = up.x.abs() < 0.1 || up.y.abs() < 0.1;
    if !square || side.is_nan() || side < 4.0 {
        return None;
    }
    extent(word)
}

/// The box [left, top, right, bottom] that holds `word`'s box, whichever way it lies.
fn extent(word: &RotatedRect) -> Option<[f32; 4]> {
    let corners = word.corners();
    let xs = corners.iter().map(|p| p.x);
    let ys = corners.iter().map(|p| p.y);
    let b = [
        xs.clone().fold(f32::INFINITY, f32::min),
        ys.clone().fold(f32::INFINITY, f32::min),
        xs.fold(f32::NEG_INFINITY, f32::max),
        ys.fold(f32::NEG_INFINITY, f32::max),
    ];
    b.iter().all(|v| v.is_finite()).then_some(b)
}

struct Page<'a> {
    pixels: &'a [u8],
    width: i64,
    height: i64,
    channels: usize,
    /// The grey under which a pixel is ink.
    threshold: u32,
}

/// A connected piece of ink left of a word, in the window searched.
struct Piece {
    left: i64,
    right: i64,
    /// It reaches the window's left, top or bottom edge: it runs on beyond what may be taken.
    runs_out: bool,
    /// It holds ink in the middle of the word's height.
    middle: bool,
    /// It holds ink within the word's height.
    within: bool,
    top: i64,
    bottom: i64,
    /// Its pixels.
    ink: usize,
}

impl Piece {
    /// A list's bullet: a solid round or square blob across the middle of the word's height `h`,
    /// which the recogniser reads as `?`. A `1` is narrow, a minus sign flat, a dot below the
    /// middle, and a letter's strokes leave most of its box blank.
    fn is_bullet(&self, h: f32) -> bool {
        let (w, tall) = ((self.right - self.left + 1) as f32, (self.bottom - self.top + 1) as f32);
        self.middle && tall >= BULLET_SIZE * h && (0.6..=1.67).contains(&(w / tall)) && self.ink as f32 >= BULLET_FILL * w * tall
    }
}

impl Page<'_> {
    fn new(pixels: &[u8], width: u32, height: u32) -> Option<Page<'_>> {
        let area = (width as usize).checked_mul(height as usize).filter(|&a| a > 0)?;
        let channels = pixels.len().checked_div(area).filter(|c| matches!(c, 1 | 3) && c * area == pixels.len())?;
        let mut histogram = [0usize; 256];
        for px in pixels.chunks_exact(channels) {
            if let Some(n) = histogram.get_mut(grey(px) as usize) {
                *n += 1;
            }
        }
        let mut seen = 0;
        let median = histogram.iter().position(|&n| {
            seen += n;
            seen * 2 >= area
        })?;
        Some(Page { pixels, width: i64::from(width), height: i64::from(height), channels, threshold: median as u32 * INK_PERCENT / 100 })
    }

    fn ink(&self, x: i64, y: i64) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let at = (y * self.width + x) as usize * self.channels;
        self.pixels.get(at..at + self.channels).is_some_and(|px| grey(px) < self.threshold)
    }

    /// The new left edge of the word boxed by `own`, taking in the pieces of ink beside it, or
    /// `None` when there are none to take. `others` are the other words' boxes.
    fn lead(&self, own: [f32; 4], others: &[[f32; 4]]) -> Option<f32> {
        let [l, t, _, b] = own;
        let h = b - t;
        let x1 = l.floor() as i64; // the window's columns end before the box's first
        let x0 = (l - REACH * h).floor() as i64;
        let (y0, y1) = ((t - SLACK * h).floor() as i64, (b + SLACK * h).ceil() as i64);
        let (w, rows) = (x1 - x0, y1 - y0);
        if w < 2 || rows < 2 || w * rows > 1 << 22 {
            return None;
        }
        let (band_top, band_bottom) = (t + BAND * h, b - BAND * h);
        let mut seen = vec![false; (w * rows) as usize];
        let mut pieces = Vec::new();
        let mut stack = Vec::new();
        for sx in x0..x1 {
            for sy in y0..y1 {
                let at = ((sy - y0) * w + (sx - x0)) as usize;
                if seen.get(at).copied().unwrap_or(true) || !self.ink(sx, sy) {
                    continue;
                }
                if let Some(s) = seen.get_mut(at) {
                    *s = true;
                }
                let mut piece = Piece { left: sx, right: sx, runs_out: false, middle: false, within: false, top: sy, bottom: sy, ink: 0 };
                stack.push((sx, sy));
                while let Some((x, y)) = stack.pop() {
                    piece.left = piece.left.min(x);
                    piece.ink += 1;
                    piece.right = piece.right.max(x);
                    piece.top = piece.top.min(y);
                    piece.bottom = piece.bottom.max(y);
                    let yc = y as f32 + 0.5;
                    piece.within |= yc >= t && yc <= b;
                    piece.middle |= yc >= band_top && yc <= band_bottom;
                    // The window's edges count only inside the page: a character at the page's
                    // edge is not cut off by it.
                    piece.runs_out |= (x == x0 && x > 0) || (y == y0 && y > 0) || (y == y1 - 1 && y < self.height - 1);
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < x0 || nx >= x1 || ny < y0 || ny >= y1 {
                            continue;
                        }
                        let at = ((ny - y0) * w + (nx - x0)) as usize;
                        if seen.get(at).copied().unwrap_or(true) || !self.ink(nx, ny) {
                            continue;
                        }
                        if let Some(s) = seen.get_mut(at) {
                            *s = true;
                        }
                        stack.push((nx, ny));
                    }
                }
                pieces.push(piece);
            }
        }
        // Another word's box is kept clear by a margin: a box fits its word's ink loosely, and the
        // tail of a letter just outside it is still that word's. A box grown up to or over its
        // neighbour on the row is read again as a line of its own. The margin holds above and
        // below as well as to the sides.
        let margin = (CLEAR * h).max(2.0);
        let touches = |p: &Piece| {
            others.iter().any(|o| {
                (p.left as f32) < o[2] + margin
                    && (p.right as f32 + 1.0) > o[0] - margin
                    && (p.top as f32) < o[3] + margin
                    && (p.bottom as f32 + 1.0) > o[1] - margin
            })
        };
        let fence =
            others.iter().filter(|o| o[1] < b + margin && o[3] > t - margin && o[2] <= l).map(|o| o[2] + margin).fold(f32::NEG_INFINITY, f32::max);
        // A piece against the box is the word's own ink, sticking out of it: taken, but it is not
        // a character the box left out.
        let own_ink = |p: &Piece| p.right == x1 - 1;
        let mut usable: Vec<&Piece> =
            pieces.iter().filter(|p| p.within && !p.runs_out && !touches(p) && ((p.right - p.left + 1) as f32) <= h).collect();
        usable.sort_by_key(|p| std::cmp::Reverse(p.right));
        let (mut left, mut middle) = (l, false);
        for p in usable {
            if ((p.right + 1) as f32) < left - GAP * h || (p.left as f32) < fence || p.is_bullet(h) {
                break;
            }
            left = left.min(p.left as f32);
            middle |= p.middle && !own_ink(p);
        }
        (middle && left < l).then_some(left)
    }
}

fn grey(px: &[u8]) -> u32 {
    match px {
        [g] => u32::from(*g),
        [r, g, b] => (299 * u32::from(*r) + 587 * u32::from(*g) + 114 * u32::from(*b)) / 1000,
        _ => 255,
    }
}

#[cfg(test)]
mod tests {
    use rten_imageproc::Vec2;

    use super::*;

    /// A white grey page `w` × `h` with black rectangles [left, top, right, bottom) on it.
    fn page(w: u32, h: u32, ink: &[[u32; 4]]) -> Vec<u8> {
        let mut px = vec![255u8; (w * h) as usize];
        for &[l, t, r, b] in ink {
            for y in t..b {
                for x in l..r {
                    px[(y * w + x) as usize] = 0;
                }
            }
        }
        px
    }

    /// An upright word box from its [left, top, right, bottom].
    fn word([l, t, r, b]: [f32; 4]) -> RotatedRect {
        RotatedRect::new(PointF::from_yx((t + b) / 2.0, (l + r) / 2.0), Vec2::from_yx(-1.0, 0.0), r - l, b - t)
    }

    fn left(words: &[RotatedRect]) -> Vec<f32> {
        words.iter().map(|w| (upright_bounds(w).unwrap()[0] * 10.0).round() / 10.0).collect()
    }

    /// Three digits of a word boxed from x = 200, 40 px high.
    const DIGITS: [[u32; 4]; 3] = [[202, 100, 222, 140], [228, 100, 248, 140], [254, 100, 274, 140]];
    const BOX: [f32; 4] = [200.0, 100.0, 276.0, 140.0];

    fn widened(extra: &[[u32; 4]], words: &[[f32; 4]]) -> Vec<f32> {
        let mut ink = DIGITS.to_vec();
        ink.extend_from_slice(extra);
        let px = page(600, 300, &ink);
        let mut words: Vec<RotatedRect> = words.iter().map(|&b| word(b)).collect();
        widen_to_lead(&mut words, &px, 600, 300);
        left(&words)
    }

    /// The `1.` of `1.250` left out of the box (#8768): a stroke the word's height and a dot on its
    /// baseline, a little apart; the box takes in both.
    #[test]
    fn a_leading_one_left_out_of_the_box_is_taken_in() {
        assert_eq!(widened(&[[176, 100, 182, 140], [188, 134, 194, 140]], &[BOX]), vec![176.0]);
    }

    /// A box the detector fitted the other way round (its up axis along the page) is widened the
    /// same.
    #[test]
    fn a_box_fitted_a_quarter_turn_round_is_widened_across_the_page() {
        let mut ink = DIGITS.to_vec();
        ink.extend_from_slice(&[[180, 118, 194, 122]]);
        let px = page(600, 300, &ink);
        let turned = RotatedRect::new(PointF::from_yx(120.0, 238.0), Vec2::from_yx(0.0, 1.0), 40.0, 76.0);
        let mut words = vec![turned];
        widen_to_lead(&mut words, &px, 600, 300);
        assert_eq!(left(&words), vec![180.0]);
        assert_eq!(upright_bounds(&words[0]).map(|b| b.map(f32::round)), Some([180.0, 100.0, 276.0, 140.0]));
    }

    /// A minus sign left out of the box, at the middle of the word's height.
    #[test]
    fn a_leading_minus_sign_left_out_of_the_box_is_taken_in() {
        assert_eq!(widened(&[[180, 118, 194, 122]], &[BOX]), vec![180.0]);
    }

    /// What stays out: a dot or comma alone (nothing in the middle of the height), ink too far off,
    /// a rule or underline running on beyond the reach, ink another word's box holds or nearly
    /// touches, a list's bullet, and a glyph taller than the word.
    #[test]
    fn ink_that_is_no_first_character_is_left_out() {
        // A dot alone.
        assert_eq!(widened(&[[188, 134, 194, 140]], &[BOX]), vec![200.0]);
        // A stroke more than half a height off.
        assert_eq!(widened(&[[170, 100, 176, 140]], &[BOX]), vec![200.0]);
        // A table's rule beside the value, up and down past the word.
        assert_eq!(widened(&[[190, 40, 193, 220]], &[BOX]), vec![200.0]);
        // A leader running in from the left at mid-height.
        assert_eq!(widened(&[[100, 119, 196, 121]], &[BOX]), vec![200.0]);
        // The end of a word the detector found: its box touches the ink.
        assert_eq!(widened(&[[186, 100, 194, 140], [150, 100, 180, 140]], &[BOX, [150.0, 100.0, 195.0, 140.0]]), vec![200.0, 150.0]);
        // A short word before, whose box the detector fitted askew.
        let mut ink = DIGITS.to_vec();
        ink.push([180, 112, 192, 140]);
        let px = page(600, 300, &ink);
        let askew = RotatedRect::new(PointF::from_yx(126.0, 186.0), Vec2::from_yx(-0.95, 0.31), 14.0, 30.0);
        let mut words = vec![word(BOX), askew];
        widen_to_lead(&mut words, &px, 600, 300);
        assert_eq!(left(&words[..1]), vec![200.0]);
        // The tail of the word before, just outside that word's box.
        assert_eq!(widened(&[[150, 100, 186, 140], [186, 115, 192, 125]], &[BOX, [150.0, 100.0, 186.0, 140.0]]), vec![200.0, 150.0]);
        // A minus sign the box could take, but close against the box of the word before.
        assert_eq!(widened(&[[150, 100, 176, 140], [180, 118, 194, 122]], &[BOX, [150.0, 100.0, 178.0, 140.0]]), vec![200.0, 150.0]);
        // A list's bullet, a solid disc or square across the middle, before the word.
        assert_eq!(widened(&[[180, 112, 194, 126]], &[BOX]), vec![200.0]);
        // A bracket or bar much taller than the word.
        assert_eq!(widened(&[[190, 88, 194, 152]], &[BOX]), vec![200.0]);
    }

    /// Ink of the word's own first digit sticking out of the box widens it over that ink only, and
    /// alone takes in nothing more.
    #[test]
    fn the_words_own_ink_alone_changes_nothing() {
        assert_eq!(widened(&[[196, 100, 202, 140]], &[BOX]), vec![200.0]);
        // But it doesn't stop a minus sign before it from being taken in.
        assert_eq!(widened(&[[196, 100, 202, 140], [180, 118, 192, 122]], &[BOX]), vec![180.0]);
    }

    /// A box as askew as is widened at all (about 5°) is taken over the `1.`, and its old right
    /// end moves up or down by well under the 0.12 heights the line is padded by before it is
    /// read, so no ink along its edges falls out of it.
    #[test]
    fn a_box_a_little_askew_keeps_its_edges_within_the_lines_padding() {
        let px = page(600, 300, &[[176, 100, 182, 140], DIGITS[0], DIGITS[1], DIGITS[2]]);
        let askew = RotatedRect::new(PointF::from_yx(120.0, 238.0), Vec2::from_yx(-0.996, 0.09).normalized(), 76.0, 40.0);
        let right_end = |w: &RotatedRect| {
            let mut c = w.corners().to_vec();
            c.sort_by(|a, b| b.x.total_cmp(&a.x));
            let mut c: Vec<(f32, f32)> = c[..2].iter().map(|p| (p.x, p.y)).collect();
            c.sort_by(|a, b| a.1.total_cmp(&b.1));
            c
        };
        let mut words = vec![askew];
        widen_to_lead(&mut words, &px, 600, 300);
        assert_eq!(left(&words), vec![176.0]);
        for (a, b) in right_end(&askew).iter().zip(right_end(&words[0])) {
            assert!((a.1 - b.1).abs() < 0.06 * 40.0, "right end moved: {a:?} -> {b:?}");
        }
    }

    /// A box on the line above keeps the same clearance as one beside the word: a first character
    /// that would bring the word within it is not taken in.
    #[test]
    fn the_clearance_holds_above_and_below() {
        let one = [176, 100, 182, 140];
        assert_eq!(widened(&[one], &[BOX, [170.0, 80.0, 194.0, 98.0]]), vec![200.0, 170.0]);
        assert_eq!(widened(&[one], &[BOX, [170.0, 142.0, 194.0, 160.0]]), vec![200.0, 170.0]);
        // A clearance of 0.15 heights (6 px) is enough.
        assert_eq!(widened(&[one], &[BOX, [170.0, 76.0, 194.0, 94.0]]), vec![176.0, 170.0]);
        assert_eq!(widened(&[one], &[BOX, [170.0, 146.0, 194.0, 164.0]]), vec![176.0, 170.0]);
    }

    /// Boxes that are not upright, odd images and boxes off the page change nothing.
    #[test]
    fn odd_input_changes_nothing() {
        let px = page(600, 300, &[[176, 100, 182, 140], DIGITS[0], DIGITS[1], DIGITS[2]]);
        let tilted = RotatedRect::new(PointF::from_yx(120.0, 238.0), Vec2::from_yx(-0.9, 0.4), 76.0, 40.0);
        let mut words = vec![tilted];
        widen_to_lead(&mut words, &px, 600, 300);
        assert_eq!((words[0].center().x, words[0].width()), (tilted.center().x, tilted.width()));
        let mut words = vec![word(BOX)];
        widen_to_lead(&mut words, &px[1..], 600, 300);
        widen_to_lead(&mut words, &[], 0, 0);
        assert_eq!(left(&words), vec![200.0]);
        let mut words = vec![word([-50.0, -20.0, 10.0, 10.0]), word([590.0, 290.0, 700.0, 400.0]), word([f32::NAN, 0.0, 1.0, 1.0])];
        widen_to_lead(&mut words, &px, 600, 300);
    }
}
