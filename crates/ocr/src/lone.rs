//! Characters that stand alone, which the detector does not see.
//!
//! The detection model was made to find words. On a page read whole it gives a digit on its own
//! next to nothing: the `1` of `1 120,00`, where a space separates the thousands, or a quantity
//! alone in its cell. The recogniser is never shown it, so the amount reads `120,00` and the cell
//! is empty.
//!
//! So a character's worth of ink that no word's box touches, on the row of a word that was found
//! and of about its height, gets a box of its own. The box then joins the line like any other.
//! Rules, dots, dashes, bullets, tick boxes and ditto marks do not have the shape of a character.

use rten_imageproc::{BoundingRect, RectF, RotatedRect};

/// A character's width, as fractions of its height. Narrower ink is a bar; ink about as wide as it
/// is tall is a bullet or a tick box more often than a wide letter.
const WIDTH: (f32, f32) = (0.2, 0.8);
/// A character's height, as fractions of the height of a word's box on its row.
const HEIGHT: (f32, f32) = (0.5, 1.4);
/// How much of a character's height must lie within the word's box for them to share a row.
const ON_ROW: f32 = 0.7;
/// The least height of a character, in pixels: smaller ink is dust, or too small to read.
const MIN_HEIGHT: u32 = 12;
/// How many times the usual width of its strokes a character is on its widest row: the bar of a
/// `7`, the foot or the flag of a `1`. A stroke that is about as wide all along is a bar, a slash
/// or half a ditto mark.
const WIDEST: f32 = 1.5;
/// Ink this near a word's box, in pixels, is the word's own.
const NEAR: f32 = 2.0;
/// The detector grows its boxes by this many pixels on each side; these are grown the same.
const GROW: f32 = 3.0;
/// How many times the pixels of the page the shapes of its pieces may be read in all. Characters
/// hardly overlap; shapes drawn one inside the other do, and past this no more get a box.
const MAX_READS: usize = 2;
/// Ink is darker than this percentage of the paper's grey (the image's median). On a pale print it
/// is what is darker than halfway between the paper and the ink of the words found, up to
/// [`PALE_PERCENT`] of the paper's grey.
const INK_PERCENT: u32 = 60;
const PALE_PERCENT: u32 = 85;
/// One pixel in this many of a word's box is taken for its ink: the strokes fill more of it.
const INK_SHARE: usize = 20;

/// A connected piece of ink: its bounds in pixels, right and bottom exclusive.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl Piece {
    fn join(&mut self, other: Piece) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
    }

    /// The pixels within its bounds.
    fn pixels(&self) -> usize {
        self.right.saturating_sub(self.left) as usize * self.bottom.saturating_sub(self.top) as usize
    }

    /// Whether its size alone lets it be a character.
    fn is_character(&self) -> bool {
        let (w, h) = (self.right.saturating_sub(self.left), self.bottom.saturating_sub(self.top));
        h >= MIN_HEIGHT && (WIDTH.0 * h as f32..=WIDTH.1 * h as f32).contains(&(w as f32))
    }
}

/// Add to `words`, the boxes found in `pixels` (`width` × `height`, 1 or 3 bytes per pixel), a box
/// for each character standing alone on a row of them. A box that lies within such a character
/// covers only a part of it and is replaced. Pixels that are not that size change nothing.
pub(crate) fn add_lone_characters(words: &mut Vec<RotatedRect>, pixels: &[u8], width: u32, height: u32) {
    if words.is_empty() {
        return;
    }
    let boxes: Vec<RectF> = words.iter().map(|w| w.bounding_rect()).collect();
    let Some(channels) = channels(pixels, width, height) else { return };
    let (usual, pale) = ink_thresholds(pixels, channels, width as usize, &boxes);
    let mut pieces: Vec<(Piece, u32)> = characters(pixels, channels, width, pale).into_iter().map(|p| (p, pale)).collect();
    // Paler ink can join a character to a grey rule beside it, which the usual limit leaves out.
    if usual < pale {
        pieces.extend(characters(pixels, channels, width, usual).into_iter().map(|p| (p, usual)));
    }
    // The boxes by their tops: a piece is compared only with those that can reach its rows.
    let mut by_top: Vec<(usize, &RectF)> = boxes.iter().enumerate().collect();
    by_top.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
    let tallest = boxes.iter().map(|w| w.bottom() - w.top()).fold(0.0, f32::max);
    // The same budget as the other comparisons of words. Past it, no more characters get a box.
    let mut comparisons_left = crate::merge::ROVER_MAX_COMPARISONS;
    let mut replaced = vec![false; words.len()];
    let mut added: Vec<RectF> = Vec::new();
    // Where a pale print's own limit gave a box, for each pixel: the usual limit finds that ink again.
    let mut given = vec![false; if usual < pale { width as usize * height as usize } else { 0 }];
    let at = |x: u32, y: u32| y as usize * width as usize + x as usize;
    let mut reads_left = (width as usize * height as usize).saturating_mul(MAX_READS);
    for (piece, threshold) in pieces {
        let (l, t, r, b) = (piece.left as f32, piece.top as f32, piece.right as f32, piece.bottom as f32);
        let h = b - t;
        // The detector's boxes are grown, so one over a part of the character can reach past its ink.
        let within = |w: &RectF| w.left() >= l - GROW && w.right() <= r + GROW && w.top() >= t - GROW && w.bottom() <= b + GROW;
        let touches = |w: &RectF| l < w.right() + NEAR && r > w.left() - NEAR && t < w.bottom() + NEAR && b > w.top() - NEAR;
        let shares_row = |w: &RectF| {
            let tall = w.bottom() - w.top();
            // A box taller than wide is a word on its side, or no word.
            w.right() - w.left() > tall && (HEIGHT.0 * tall..=HEIGHT.1 * tall).contains(&h) && w.bottom().min(b) - w.top().max(t) >= ON_ROW * h
        };
        let first = by_top.partition_point(|(_, w)| w.top() < t - tallest - GROW);
        let near = by_top.get(first..).unwrap_or_default();
        let near = near.get(..near.partition_point(|(_, w)| w.top() <= b + GROW)).unwrap_or_default();
        let Some(left) = comparisons_left.checked_sub(near.len()) else { break };
        comparisons_left = left;
        let mut on_row = false;
        let mut taken = false;
        for (_, w) in near {
            if !within(w) {
                taken |= touches(w);
                on_row |= shares_row(w);
            }
        }
        let corners = [at(piece.left, piece.top), at(piece.right - 1, piece.bottom - 1)];
        let has_box = threshold < pale && corners.iter().all(|&i| given.get(i).copied().unwrap_or(false));
        if taken || !on_row || has_box {
            continue;
        }
        let inside: Vec<&RectF> = near.iter().map(|(_, w)| *w).filter(|w| within(w)).collect();
        let reads = if inside.is_empty() { 1 } else { 2 };
        let Some(left) = reads_left.checked_sub(piece.pixels().saturating_mul(reads)) else { break };
        reads_left = left;
        if is_stroke(&piece, pixels, width, height, threshold) || !holds_ink_of(&piece, &inside, pixels, width as usize, channels, threshold) {
            continue;
        }
        for (i, _) in near.iter().filter(|(_, w)| within(w)) {
            if let Some(replaced) = replaced.get_mut(*i) {
                *replaced = true;
            }
        }
        if threshold == pale {
            for y in piece.top..piece.bottom {
                if let Some(row) = given.get_mut(at(piece.left, y)..at(piece.right, y)) {
                    row.fill(true);
                }
            }
        }
        added.push(RectF::from_tlbr(t - GROW, l - GROW, b + GROW, r + GROW));
    }
    let mut replaced = replaced.into_iter();
    words.retain(|_| !replaced.next().unwrap_or(false));
    words.extend(added.into_iter().map(RotatedRect::from_rect));
}

/// Whether at least half of the ink in each of `boxes`, which lie within `piece`, is of the piece
/// itself. The rule around a table cell holds a digit that is no part of it.
fn holds_ink_of(piece: &Piece, boxes: &[&RectF], pixels: &[u8], width: usize, channels: usize, threshold: u32) -> bool {
    if boxes.is_empty() {
        return true;
    }
    let (w, h) = ((piece.right - piece.left) as usize, (piece.bottom - piece.top) as usize);
    let ink: Vec<bool> = pixels
        .chunks_exact((width * channels).max(1))
        .skip(piece.top as usize)
        .take(h)
        .filter_map(|row| row.get(piece.left as usize * channels..piece.right as usize * channels))
        .flat_map(|row| row.chunks_exact(channels).map(|px| grey(px) < threshold))
        .collect();
    // Of the shapes that reach the left edge, the piece is the one that reaches the others too.
    let mut seen = vec![false; ink.len()];
    for y in 0..h {
        let start = y * w;
        if !ink.get(start).copied().unwrap_or(false) || seen[start] {
            continue;
        }
        seen[start] = true;
        let mut shape = vec![start];
        let mut next = 0;
        let (mut right, mut top, mut bottom) = (0, h, 0);
        while let Some(&at) = shape.get(next) {
            next += 1;
            let (x, y) = (at % w, at / w);
            (right, top, bottom) = (right.max(x + 1), top.min(y), bottom.max(y + 1));
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let near = ny * w + nx;
                    if ink.get(near).copied().unwrap_or(false) && !seen[near] {
                        seen[near] = true;
                        shape.push(near);
                    }
                }
            }
        }
        if (right, top, bottom) != (w, 0, h) {
            continue;
        }
        let mut own = vec![false; ink.len()];
        for at in shape {
            own[at] = true;
        }
        return boxes.iter().all(|b| {
            let side = |v: f32, from: u32, len: usize| (v - from as f32).clamp(0.0, len as f32) as usize;
            let (l, r) = (side(b.left(), piece.left, w), side(b.right(), piece.left, w));
            let rows = side(b.top(), piece.top, h)..side(b.bottom(), piece.top, h);
            let count = |of: &[bool]| rows.clone().filter_map(|y| of.get(y * w + l..y * w + r)).flatten().filter(|i| **i).count();
            2 * count(&own) >= count(&ink)
        });
    }
    false
}

/// Whether `piece` is a single stroke of one width, and so no character ([`WIDEST`]).
fn is_stroke(piece: &Piece, pixels: &[u8], width: u32, height: u32, threshold: u32) -> bool {
    let channels = pixels.len() / (width as usize * height as usize).max(1);
    let row_bytes = width as usize * channels;
    let across = piece.left as usize * channels..piece.right as usize * channels;
    // The longest run of ink on each row.
    let mut widths: Vec<usize> = pixels
        .chunks_exact(row_bytes.max(1))
        .skip(piece.top as usize)
        .take((piece.bottom - piece.top) as usize)
        .filter_map(|row| row.get(across.clone()))
        .map(|row| {
            let (mut run, mut longest) = (0, 0);
            for px in row.chunks_exact(channels.max(1)) {
                run = if grey(px) < threshold { run + 1 } else { 0 };
                longest = longest.max(run);
            }
            longest
        })
        .collect();
    widths.sort_unstable();
    let (Some(&usual), Some(&widest)) = (widths.get(widths.len() / 2), widths.last()) else { return true };
    widest as f32 <= WIDEST * usual as f32
}

/// The bytes per pixel of `pixels`, or `None` when it is not a `width` × `height` image.
fn channels(pixels: &[u8], width: u32, height: u32) -> Option<usize> {
    let area = (width as usize).checked_mul(height as usize).filter(|&a| a > 0)?;
    [1, 3].into_iter().find(|c| area.checked_mul(*c) == Some(pixels.len()))
}

/// The connected pieces of ink, darker than `threshold`, that have the size of a character. Reads
/// the page row by row and keeps only the pieces the row above reached, so a photo or a noisy scan
/// costs little memory.
fn characters(pixels: &[u8], channels: usize, width: u32, threshold: u32) -> Vec<Piece> {
    let mut found = Vec::new();
    // The runs of ink of the row above, as (first pixel, one past the last, index in `live`).
    let mut above: Vec<(u32, u32, usize)> = Vec::new();
    let mut live: Vec<Piece> = Vec::new();
    for (y, row) in (0u32..).zip(pixels.chunks_exact(width as usize * channels)) {
        let mut parent: Vec<usize> = (0..live.len()).collect();
        let mut runs = Vec::new();
        let mut first_above = 0;
        let mut start = None;
        // One blank pixel past the end closes a run that reaches the edge.
        let inked = row.chunks_exact(channels).map(|px| grey(px) < threshold).chain(std::iter::once(false));
        for (x, ink) in (0u32..).zip(inked) {
            match (start, ink) {
                (None, true) => start = Some(x),
                (Some(left), false) => {
                    start = None;
                    let run = live.len();
                    live.push(Piece { left, top: y, right: x, bottom: y + 1 });
                    parent.push(run);
                    // Pixels that meet at a corner are connected.
                    while above.get(first_above).is_some_and(|a| a.1 < left) {
                        first_above += 1;
                    }
                    for &(_, _, piece) in above.iter().skip(first_above).take_while(|a| a.0 <= x) {
                        let (ours, theirs) = (root(&parent, run), root(&parent, piece));
                        if ours != theirs {
                            // The run joins the first piece it meets and the others join that one,
                            // which keeps the way to a root short.
                            let (from, to) = if ours == run { (ours, theirs) } else { (theirs, ours) };
                            let joined = live[from];
                            live[to].join(joined);
                            parent[from] = to;
                        }
                    }
                    runs.push((left, x, run));
                }
                _ => {}
            }
        }
        // A piece with no run on this row is complete.
        let mut kept: Vec<Piece> = Vec::new();
        let mut place: Vec<Option<usize>> = vec![None; live.len()];
        for run in &mut runs {
            let piece = root(&parent, run.2);
            run.2 = *place[piece].get_or_insert_with(|| {
                kept.push(live[piece]);
                kept.len() - 1
            });
        }
        found.extend((0..live.len()).filter(|&i| parent[i] == i && place[i].is_none()).map(|i| live[i]).filter(Piece::is_character));
        live = kept;
        above = runs;
    }
    found.extend(live.into_iter().filter(Piece::is_character));
    found
}

/// The piece that `piece` was joined to, or itself.
fn root(parent: &[usize], mut piece: usize) -> usize {
    while parent[piece] != piece {
        piece = parent[piece];
    }
    piece
}

/// The grey under which a pixel is ink, as a rule and on a pale print, from the paper's grey, which
/// is the median of the image, and the ink of `words`. The two are equal when the print is dark.
/// See [`INK_PERCENT`].
fn ink_thresholds(pixels: &[u8], channels: usize, width: usize, words: &[RectF]) -> (u32, u32) {
    let mut page = [0usize; 256];
    for px in pixels.chunks_exact(channels) {
        page[grey(px).min(255) as usize] += 1;
    }
    let paper = darkest(&page, 2);
    let mut in_words = [0usize; 256];
    // Boxes that lie over each other are read again, up to the page's size in all.
    let mut left = pixels.len() / channels;
    for w in words {
        let across = w.left().max(0.0) as usize..(w.right().max(0.0) as usize).min(width);
        for y in w.top().max(0.0) as usize..w.bottom().max(0.0) as usize {
            let Some(row) = pixels.get((y * width + across.start) * channels..(y * width + across.end) * channels) else { break };
            let Some(rest) = left.checked_sub(across.len()) else { break };
            left = rest;
            for px in row.chunks_exact(channels) {
                in_words[grey(px).min(255) as usize] += 1;
            }
        }
    }
    let halfway = (paper + darkest(&in_words, INK_SHARE)) / 2;
    let usual = paper * INK_PERCENT / 100;
    (usual, halfway.clamp(usual, paper * PALE_PERCENT / 100))
}

/// The grey that one in `share` of the pixels counted in `histogram` is at least as dark as.
fn darkest(histogram: &[usize; 256], share: usize) -> u32 {
    let all: usize = histogram.iter().sum();
    let mut seen = 0;
    (0u32..)
        .zip(histogram)
        .find(|&(_, n)| {
            seen += n;
            seen * share >= all
        })
        .map_or(255, |(grey, _)| grey)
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
    use super::*;

    /// A white 400 × 200 RGB page with `ink` rectangles, [left, top, right, bottom].
    fn page(ink: &[[u32; 4]]) -> Vec<u8> {
        let mut px = vec![255u8; 400 * 200 * 3];
        for &[l, t, r, b] in ink {
            for y in t..b {
                let row = (y * 400) as usize * 3;
                px[row + l as usize * 3..row + r as usize * 3].fill(0);
            }
        }
        px
    }

    fn boxed([l, t, r, b]: [f32; 4]) -> RotatedRect {
        RotatedRect::from_rect(RectF::from_tlbr(t, l, b, r))
    }

    /// The boxes of `words` once the characters standing alone in `ink` are added, left to right.
    fn with_lone(words: &[[f32; 4]], ink: &[[u32; 4]]) -> Vec<[f32; 4]> {
        let mut words: Vec<RotatedRect> = words.iter().copied().map(boxed).collect();
        add_lone_characters(&mut words, &page(ink), 400, 200);
        let mut found: Vec<[f32; 4]> =
            words.iter().map(|w| w.bounding_rect()).map(|r| [r.left(), r.top(), r.right(), r.bottom()].map(f32::round)).collect();
        found.sort_by(|a, b| a[0].total_cmp(&b[0]));
        found
    }

    /// The word the detector found on the row, and its ink: 24 pixels tall.
    const WORD: [f32; 4] = [100.0, 50.0, 180.0, 80.0];
    const WORD_INK: [u32; 4] = [103, 53, 177, 77];

    /// The ink of a `1` that fills these bounds: a stem and a foot.
    fn one([l, t, r, b]: [u32; 4]) -> Vec<[u32; 4]> {
        let stem = (r - l) / 3;
        vec![[l + stem, t, r - stem, b], [l, b - 3, r, b]]
    }

    #[test]
    fn a_digit_alone_on_a_words_row_gets_a_box() {
        // The `1` of `1 120`, a thousands space before the word; then a digit alone in a cell, its
        // rules around it.
        let cell = [[280, 40, 340, 42], [280, 88, 340, 90], [280, 40, 282, 90], [338, 40, 340, 90]];
        let ink = [vec![WORD_INK], one([75, 53, 85, 77]), one([303, 53, 317, 77]), cell.to_vec()].concat();
        assert_eq!(with_lone(&[WORD], &ink), vec![[72.0, 50.0, 88.0, 80.0], WORD, [300.0, 50.0, 320.0, 80.0]]);
    }

    #[test]
    fn two_digits_side_by_side_get_a_box_each() {
        let ink = [vec![WORD_INK], one([303, 53, 317, 77]), one([320, 53, 334, 77])].concat();
        assert_eq!(with_lone(&[WORD], &ink), vec![WORD, [300.0, 50.0, 320.0, 80.0], [317.0, 50.0, 337.0, 80.0]]);
    }

    /// A pale print is above the usual limit for ink: its own words say how dark it is.
    #[test]
    fn a_digit_alone_in_a_pale_print_gets_a_box() {
        for ink in [0u8, 100, 170] {
            let pixels: Vec<u8> = page(&[vec![WORD_INK], one([303, 53, 317, 77])].concat()).iter().map(|&v| if v == 0 { ink } else { 250 }).collect();
            let mut words = vec![boxed(WORD)];
            add_lone_characters(&mut words, &pixels, 400, 200);
            assert_eq!(words.len(), 2, "ink at {ink}");
        }
        // A grey rule at the foot of a black digit is ink beside grey words, and is not part of it. Nor
        // is the digit beside it.
        let digits = [one([303, 53, 317, 77]), one([320, 53, 334, 77])];
        for (rule, black) in [([280, 77, 340, 79], &digits[..1]), ([320, 77, 380, 79], &digits[..])] {
            let mut pixels = vec![255u8; 400 * 200 * 3];
            for (ink, shade) in [(vec![WORD_INK], 170), (vec![rule], 180), (black.concat(), 0)] {
                for (px, mark) in pixels.iter_mut().zip(page(&ink)) {
                    *px = (*px).min(mark.max(shade));
                }
            }
            let mut words = vec![boxed(WORD)];
            add_lone_characters(&mut words, &pixels, 400, 200);
            assert_eq!(words.len(), 1 + black.len(), "digits beside a grey rule");
        }
        // What is much paler than the print, such as what shows through from the back, is not ink.
        let mut pixels = page(&[WORD_INK]);
        for (px, mark) in pixels.iter_mut().zip(page(&one([303, 53, 317, 77]))) {
            *px = (*px).min(mark.max(200));
        }
        let mut words = vec![boxed(WORD)];
        add_lone_characters(&mut words, &pixels, 400, 200);
        assert_eq!(words.len(), 1, "a pale mark beside black print");
    }

    #[test]
    fn a_box_over_a_part_of_a_digit_gives_way_to_the_whole() {
        let part = [306.0, 58.0, 313.0, 70.0];
        let digit = one([303, 53, 317, 77]);
        assert_eq!(with_lone(&[WORD, part], &[vec![WORD_INK], digit.clone()].concat()), vec![WORD, [300.0, 50.0, 320.0, 80.0]]);
        // The detector grows its boxes: one over the top of the digit starts above its ink.
        let top = [304.0, 50.0, 316.0, 73.0];
        assert_eq!(with_lone(&[WORD, top], &[vec![WORD_INK], digit.clone()].concat()), vec![WORD, [300.0, 50.0, 320.0, 80.0]]);
        // A rule around a digit is not the digit.
        let rule = [[294, 44, 326, 46], [294, 84, 326, 86], [294, 44, 296, 86], [324, 44, 326, 86]];
        let seen = [300.0, 50.0, 320.0, 80.0];
        assert_eq!(with_lone(&[WORD, seen], &[&[WORD_INK, [307, 53, 313, 77]][..], &rule].concat()), vec![WORD, seen]);
        // A part alone is no word: nothing says that a row of text runs there.
        assert_eq!(with_lone(&[part], &digit), vec![part]);
    }

    #[test]
    fn ink_that_is_no_character_gets_no_box() {
        for (what, ink) in [
            ("a dot", vec![[303, 71, 309, 77]]),
            ("a dash", vec![[303, 62, 317, 66]]),
            ("a bar", vec![[303, 53, 306, 77]]),
            ("a thick bar", vec![[303, 53, 310, 77]]),
            ("a thin line with a foot", one([303, 53, 307, 77])),
            ("a rule", one([303, 0, 317, 200])),
            ("a bullet", vec![[303, 57, 319, 73]]),
            ("a cross", vec![[310, 57, 312, 73], [303, 64, 319, 66]]),
            // Two slanted strokes, a pixel wider here and there as handwriting is.
            ("a ditto mark", [303, 313].iter().flat_map(|&l| (0..8).map(move |i| [l + 7 - i, 53 + i * 2, l + 10 - i + i % 2, 55 + i * 2])).collect()),
            ("a tick box", vec![[303, 53, 327, 55], [303, 75, 327, 77], [303, 53, 305, 77], [325, 53, 327, 77]]),
            ("ink on another row", one([303, 103, 317, 127])),
            ("ink half off the row", one([303, 66, 317, 90])),
            ("a small mark", one([303, 60, 310, 73])),
            ("the word's own ink", one([181, 53, 190, 77])),
        ] {
            let ink = [&[WORD_INK][..], &ink[..]].concat();
            assert_eq!(with_lone(&[WORD], &ink), vec![WORD], "{what}");
        }
        // Dust can be as tall as very small print.
        let small = [100.0, 50.0, 140.0, 66.0];
        assert_eq!(with_lone(&[small], &one([303, 53, 309, 63])), vec![small]);
        // Beside a word on its side, a row runs down the page.
        let sideways = [100.0, 40.0, 130.0, 120.0];
        assert_eq!(with_lone(&[sideways], &one([303, 60, 320, 100])), vec![sideways]);
    }

    /// The strokes of a character are one piece wherever they meet: at its foot, on its last row,
    /// or corner to corner.
    #[test]
    fn strokes_that_meet_are_one_piece() {
        let whole = Piece { left: 20, top: 20, right: 34, bottom: 44 };
        for (what, ink) in [
            ("U", vec![[20, 20, 23, 44], [31, 20, 34, 44], [20, 41, 34, 44]]),
            ("two bridges", vec![[20, 20, 23, 44], [26, 20, 28, 44], [31, 20, 34, 44], [20, 30, 28, 32], [26, 38, 34, 40]]),
            ("O", vec![[20, 20, 34, 23], [20, 20, 23, 44], [31, 20, 34, 44], [20, 41, 34, 44]]),
            ("corners", vec![[27, 20, 34, 32], [20, 32, 27, 44]]),
        ] {
            assert_eq!(characters(&page(&ink), 3, 400, 128), vec![whole], "{what}");
        }
        let at_the_edge = [[386, 176, 400, 200]];
        let last = Piece { left: 386, top: 176, right: 400, bottom: 200 };
        assert_eq!(characters(&page(&at_the_edge), 3, 400, 128), vec![last]);
    }

    /// Rings drawn one inside the other are read a bounded number of times: the inner ones, which
    /// come first, get a box and the outer ones none once the page's share is used.
    #[test]
    fn nested_shapes_are_read_within_a_budget() {
        let ring = |i: u32| {
            let [l, t, r, b] = [200 + i * 2, 10 + i * 2, 340 - i * 2, 190 - i * 2];
            [[l, t, r, t + 1], [l, b - 1, r, b], [l, t, l + 1, b], [r - 1, t, r, b]]
        };
        let ink: Vec<[u32; 4]> = (0..30).flat_map(ring).collect();
        let word = [5.0, 12.0, 195.0, 188.0];
        let found = with_lone(&[word], &ink);
        // One ring alone would get its box.
        let outer = [197.0, 7.0, 343.0, 193.0];
        assert_eq!(with_lone(&[word], &ring(0)), vec![word, outer]);
        let pixels: u32 = (0..30).map(|i| (140 - i * 4) * (180 - i * 4)).sum();
        assert!(pixels > 2 * 400 * 200, "the rings are more than the page's share");
        assert!(found.len() > 1 && !found.contains(&outer), "{found:?}");
    }

    /// The letters of the words found don't use up the page's share of comparisons.
    #[test]
    fn a_digit_alone_on_a_dense_page_gets_a_box() {
        let (width, height) = (1600u32, 1400u32);
        let mut px = vec![255u8; (width * height) as usize];
        let mut ink = |[l, t, r, b]: [u32; 4]| {
            for y in t..b {
                px[(y * width + l) as usize..(y * width + r) as usize].fill(0);
            }
        };
        // The digit and the word of its row are at the foot of the page, read last.
        ink([103, 1353, 177, 1377]);
        one([303, 1353, 317, 1377]).into_iter().for_each(&mut ink);
        let mut words = vec![boxed([100.0, 1350.0, 180.0, 1380.0])];
        let mut letters = 0;
        for y in (0..1200).step_by(16) {
            for x in (0..width).step_by(16) {
                ink([x + 2, y + 2, x + 7, y + 14]);
                ink([x + 10, y + 2, x + 15, y + 14]);
                words.push(boxed([x, y, x + 16, y + 16].map(|v| v as f32)));
                letters += 2;
            }
        }
        let found = words.len();
        assert!(letters * found > crate::merge::ROVER_MAX_COMPARISONS, "{letters} letters, {found} words");
        add_lone_characters(&mut words, &px, width, height);
        assert_eq!(words.len(), found + 1);
        let r = words.last().unwrap().bounding_rect();
        assert_eq!([r.left(), r.top(), r.right(), r.bottom()].map(f32::round), [300.0, 1350.0, 320.0, 1380.0]);
    }

    #[test]
    fn odd_input_changes_nothing() {
        let word = || vec![boxed(WORD)];
        let ink = page(&[vec![WORD_INK], one([303, 53, 317, 77])].concat());
        for (pixels, w, h) in [(&ink[..], 0, 200), (&ink[..], 400, 0), (&ink[..], 401, 200), (&ink[..], u32::MAX, u32::MAX), (&[][..], 400, 200)] {
            let mut words = word();
            add_lone_characters(&mut words, pixels, w, h);
            assert_eq!(words.len(), 1, "{w} × {h}");
        }
        let mut none = Vec::new();
        add_lone_characters(&mut none, &ink, 400, 200);
        assert!(none.is_empty());
        // A grey page is read as well, and a black one holds no ink.
        let grey: Vec<u8> = ink.as_chunks::<3>().0.iter().map(|px| px[0]).collect();
        let mut words = word();
        add_lone_characters(&mut words, &grey, 400, 200);
        assert_eq!(words.len(), 2);
        let mut words = word();
        add_lone_characters(&mut words, &[0; 400 * 200], 400, 200);
        assert_eq!(words.len(), 1);
    }
}
