//! Checkbox squares erased from the image the models read, once the detector has found the
//! words.
//!
//! A form's checkbox — a hollow square about the height of the text beside it, empty or
//! holding a cross or a tick — is nothing the models know: the detector boxes it as a word, or
//! together with the label when the gap is a millimetre, and the recogniser reads its strokes
//! as the nearest letter shapes: `[`, `[]`, `I`, `D]`, `O`, `X`, `XX`, and `ITerrasse`,
//! `[XExploitation` for a box glued to its label (#9560). So the models are not shown one:
//! measured against the median height of the words the detector found, a closed outline of
//! four straight strokes, [`MIN_SIDE`] to [`MAX_SIDE`] word heights on a side, square to within
//! [`SQUARE`], no thicker than [`MAX_THICK`] of a word height, and mostly paper inside, is a
//! checkbox; its outline, and the cross or tick drawn to it, take the paper grey inside it, and
//! the words are read again from the cleaned image, in the boxes already found — each box that
//! held a square shrunk to the ink left in it ([`ink_bounds`]), since the recogniser reads a
//! blank third of a box as a stray `?` — so a label boxed with its checkbox reads as the label
//! alone. Ink in the square that does not touch its outline stays: a letter boxed as a
//! drawing's datum symbol, or a form's keyed option, is the same shape as a checkbox and is
//! read on its own once the frame is gone. Letters are not squares: the bowl of a small letter
//! is seven tenths of a word height at most; a capital O or D bulges past any row that could
//! be its top stroke, where a square's stroke is its edge, with paper beyond it; a filled
//! square (a bullet, a black cell) is not hollow; a table's cells are bounded by rules many
//! word heights long; a bold slab-serif capital that is a closed square (a D with a flat bowl,
//! an E whose serifs close it) has its neighbours at letter spacing, a fifth of a word height,
//! where a checkbox has [`CLEAR_BESIDE`] word heights of paper on each side. A ragged edge, or
//! a tick's tail a few pixels out of the square, goes with the square; a letter against the
//! square, with no paper between, leaves both as they are.
//! Only the models' copy changes: the page, the word boxes and the editing cover see the
//! squares as they are.

/// The shortest side that is a checkbox, in word heights: a 3 mm box beside 10 pt lettering is
/// one and a tenth (the detector's word boxes hug the letters); the bowl of a small letter
/// (an o, a d, a p) is seven tenths or less.
const MIN_SIDE: f32 = 0.85;
/// The longest side that is a checkbox, in word heights: a table cell or a frame is larger.
const MAX_SIDE: f32 = 2.0;
/// The thickest stroke that is a checkbox's, as a share of the word height (a form's 0.8 pt
/// square beside 10 pt lettering is a tenth).
const MAX_THICK: f32 = 0.25;
/// Two sides of a square are within this ratio of each other (four fifths): a capital D or O
/// is narrower than that.
const SQUARE: (usize, usize) = (4, 5);
/// The share of a side's pixels that must be ink for the side to be a straight stroke, in
/// percent: a scan's edges are ragged, an arc is far short of it.
const EDGE_COVER: usize = 90;
/// The most of the inside of a square that may be ink, in percent, for it to be hollow: a
/// cross or a tick is a quarter, a filled square is all of it.
const INSIDE_INK_MAX: usize = 50;
/// The most ink, in percent, on the row or column just past a side (beyond the ragged
/// margin) for the side to be the shape's edge: a letter's bowl bulges past the row where it
/// is widest, a square's stroke is its edge.
const OUTSIDE_INK_MAX: usize = 10;
/// The paper beside a checkbox, on both sides, in word heights: a letter sits at letter
/// spacing from its neighbours, a fifth of a word height or less, where a form's checkbox has a
/// millimetre of paper beside it (a third of a word height beside 10 pt lettering, more beside
/// smaller print). A bold slab-serif capital — a D with a flat bowl, an E whose serifs close
/// it — is a closed square with thin strokes and paper inside, and only its neighbours tell.
const CLEAR_BESIDE: f32 = 0.25;
/// How many pixels a scan's edges stray, which the sides and the corners are allowed.
pub(crate) const RAGGED: usize = 2;
/// Ink is darker than this percentage of the paper's grey (the page's median).
const INK_PERCENT: u32 = 60;

/// A page with its checkbox squares erased: the pixels, the squares, and the grey under which
/// a pixel of the page is ink.
pub(crate) struct Erased {
    pub pixels: Vec<u8>,
    pub squares: Vec<Square>,
    pub threshold: u32,
}

impl Erased {
    /// Whether the box `x0..x1` × `y0..y1` (pixels) holds any of the erased squares.
    pub fn touches(&self, rect: [usize; 4]) -> bool {
        self.squares.iter().any(|s| s.x0 < rect[2] && rect[0] < s.x1 && s.y0 < rect[3] && rect[1] < s.y1)
    }
}

/// Erase the checkbox squares of `pixels` (`width` × `height`, `channels` 1 or 3 bytes a pixel,
/// its words `word_height` pixels tall), or `None` when it has none or the arguments do not
/// describe an image: the common page is read as it is, without a copy.
pub(crate) fn erase_squares(pixels: &[u8], width: u32, height: u32, channels: usize, word_height: f32) -> Option<Erased> {
    let (w, h) = (width as usize, height as usize);
    let area = w.checked_mul(h).filter(|&a| a > 0)?;
    if !matches!(channels, 1 | 3) || pixels.len() != area * channels || !word_height.is_finite() || word_height < 1.0 {
        return None;
    }
    let gray: Vec<u8> = if channels == 1 {
        pixels.to_vec()
    } else {
        pixels
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| ((299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2])) / 1000).min(255) as u8)
            .collect()
    };
    let page = Page { gray: &gray, w, h, threshold: ink_threshold(&gray) };
    let squares = page.squares(&Limits::of(word_height));
    if squares.is_empty() {
        return None;
    }
    let mut out = pixels.to_vec();
    for square in &squares {
        for (i, g) in page.erasure(square) {
            if let Some(px) = out.get_mut(i * channels..(i + 1) * channels) {
                px.fill(g);
            }
        }
    }
    Some(Erased { pixels: out, squares, threshold: page.threshold })
}

/// The box `x0..x1` × `y0..y1` (pixels, clamped to the image) shrunk to the ink in it, keeping
/// [`RAGGED`] pixels around that ink; `None` when the box holds no ink or lies off the image.
/// The page's word boxes are fitted along their own axes in `ocrs.rs`; this page-axis form is
/// what the fixtures check.
#[cfg(test)]
pub(crate) fn ink_bounds(pixels: &[u8], width: u32, channels: usize, threshold: u32, rect: [usize; 4]) -> Option<[usize; 4]> {
    let w = width as usize;
    let h = pixels.len().checked_div(w.checked_mul(channels)?)?;
    let (x0, y0, x1, y1) = (rect[0], rect[1], rect[2].min(w), rect[3].min(h));
    let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
    for (x, y) in ink_pixels(pixels, width, channels, threshold, rect)? {
        (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1));
    }
    (left < right)
        .then(|| [left.saturating_sub(RAGGED).max(x0), top.saturating_sub(RAGGED).max(y0), (right + RAGGED).min(x1), (bottom + RAGGED).min(y1)])
}

/// The ink pixels, `(x, y)`, in the box `x0..x1` × `y0..y1` (pixels, clamped to the image) on
/// `pixels` (`width` wide, `channels` 1 or 3 bytes a pixel, ink under `threshold`); `None` when
/// the box lies off the image.
pub(crate) fn ink_pixels(
    pixels: &[u8],
    width: u32,
    channels: usize,
    threshold: u32,
    rect: [usize; 4],
) -> Option<impl Iterator<Item = (usize, usize)> + '_> {
    let w = width as usize;
    let h = pixels.len().checked_div(w.checked_mul(channels)?)?;
    let (x0, y0, x1, y1) = (rect[0], rect[1], rect[2].min(w), rect[3].min(h));
    if x0 >= x1 || y0 >= y1 || !matches!(channels, 1 | 3) {
        return None;
    }
    let grey = move |x: usize, y: usize| {
        let p = pixels.get((y * w + x) * channels..(y * w + x + 1) * channels)?;
        Some(if channels == 1 { u32::from(p[0]) } else { (299 * u32::from(p[0]) + 587 * u32::from(p[1]) + 114 * u32::from(p[2])) / 1000 })
    };
    Some((y0..y1).flat_map(move |y| (x0..x1).map(move |x| (x, y))).filter(move |&(x, y)| grey(x, y).is_some_and(|g| g < threshold)))
}

/// The side, the stroke and the paper beside it that make a checkbox, in pixels.
struct Limits {
    min_side: usize,
    max_side: usize,
    max_thick: usize,
    /// The columns of paper wanted on each side of the square, from its edge.
    clear: usize,
}

impl Limits {
    fn of(word_height: f32) -> Limits {
        Limits {
            min_side: ((MIN_SIDE * word_height).round() as usize).max(4),
            max_side: ((MAX_SIDE * word_height).round() as usize).max(4),
            max_thick: ((MAX_THICK * word_height).round() as usize).max(1),
            clear: ((CLEAR_BESIDE * word_height).round() as usize).max(RAGGED + 1),
        }
    }
}

/// A checkbox found: its outline's bounding box, `x0..x1` × `y0..y1`, and its stroke.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Square {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
    pub thick: usize,
}

impl Square {
    fn contains(&self, x: usize, y: usize) -> bool {
        (self.x0..self.x1).contains(&x) && (self.y0..self.y1).contains(&y)
    }

    /// Whether (`x`, `y`) is on the square's stroke: in the square, within the stroke's width of
    /// one of the four sides. The ragged edge of a scanned stroke is reached from here, since it
    /// touches the stroke; ink a column of paper away from it is not on the outline.
    fn on_outline(&self, x: usize, y: usize) -> bool {
        let t = self.thick;
        self.contains(x, y) && (x < self.x0 + t || x + t >= self.x1 || y < self.y0 + t || y + t >= self.y1)
    }

    /// Whether (`x`, `y`) is in the square or within its ragged margin: the run on the next
    /// row of a stroke is the same square, a pixel longer or shorter.
    fn contains_about(&self, x: usize, y: usize) -> bool {
        (self.x0.saturating_sub(RAGGED)..self.x1 + RAGGED).contains(&x) && (self.y0.saturating_sub(RAGGED)..self.y1 + RAGGED).contains(&y)
    }
}

/// The page's grey, read as ink and paper.
struct Page<'a> {
    gray: &'a [u8],
    w: usize,
    h: usize,
    /// The grey under which a pixel is ink.
    threshold: u32,
}

impl Page<'_> {
    fn ink(&self, x: usize, y: usize) -> bool {
        x < self.w && y < self.h && self.gray.get(y * self.w + x).is_some_and(|&g| u32::from(g) < self.threshold)
    }

    /// How many of the pixels `x0..x1` on row `y` are ink.
    fn ink_along_row(&self, x0: usize, x1: usize, y: usize) -> usize {
        (x0..x1).filter(|&x| self.ink(x, y)).count()
    }

    /// How far the ink runs down column `x` from row `y`, counted up to `cap`.
    fn ink_down(&self, x: usize, y: usize, cap: usize) -> usize {
        (0..cap).take_while(|&k| self.ink(x, y + k)).count()
    }

    /// How far the ink runs down the columns `x0..x1` together from row `y` (a row counts
    /// while any of them is ink: a scanned stroke wanders a pixel), counted up to `cap`.
    fn ink_down_band(&self, x0: usize, x1: usize, y: usize, cap: usize) -> usize {
        (0..cap).take_while(|&k| (x0..x1).any(|x| self.ink(x, y + k))).count()
    }

    /// How far the ink runs right along row `y` from column `x`, counted up to `cap`.
    fn ink_right(&self, x: usize, y: usize, cap: usize) -> usize {
        (0..cap).take_while(|&k| self.ink(x + k, y)).count()
    }

    /// Every checkbox on the page, top to bottom.
    fn squares(&self, limits: &Limits) -> Vec<Square> {
        let mut found: Vec<Square> = Vec::new();
        for y in 0..self.h {
            let mut x = 0;
            while x < self.w {
                if !self.ink(x, y) {
                    x += 1;
                    continue;
                }
                let start = x;
                while self.ink(x, y) {
                    x += 1;
                }
                let len = x - start;
                if len < limits.min_side || len > limits.max_side || found.iter().any(|s| s.contains_about(start, y)) {
                    continue;
                }
                if let Some(square) = self.square_under(start, x, y, limits) {
                    found.push(square);
                }
            }
        }
        found
    }

    /// The checkbox whose top stroke is the run `x0..x1` on row `y`, if that is what the run
    /// is: a top stroke no thicker than a checkbox's, two sides running down from its ends as
    /// far as it is long (to within [`SQUARE`]), both as thin, a bottom stroke joining them,
    /// paper beyond each of the four and for a while beside it, and paper, or a cross or a
    /// tick, inside.
    fn square_under(&self, x0: usize, x1: usize, y: usize, limits: &Limits) -> Option<Square> {
        let len = x1 - x0;
        let cap = limits.max_thick + RAGGED + 1;
        // The row above the stroke, past the ragged margin, is paper: the run is the top of
        // the shape, not the widest row of a bowl.
        let clear_row = |row: usize| self.ink_along_row(x0, x1, row) * 100 <= len * OUTSIDE_INK_MAX;
        if y > RAGGED && !clear_row(y - RAGGED - 1) {
            return None;
        }
        // The top stroke's thickness: the median of the ink running down from the run, in the
        // middle three fifths of it (the corners carry the sides, a cross its arms).
        let probes = (x0 + len / 5..x1 - len / 5).map(|x| self.ink_down(x, y, cap));
        let thick = median(probes)?;
        if thick > limits.max_thick {
            return None;
        }
        // The sides: the ink running down the stroke's columns at each end of the run.
        let reach = limits.max_side + RAGGED + 1;
        let band = (thick + RAGGED).min(len / 2).max(1);
        let left = self.ink_down_band(x0, x0 + band, y, reach);
        let right = self.ink_down_band(x1 - band, x1, y, reach);
        let side = left.min(right);
        let square = |a: usize, b: usize| a * SQUARE.1 >= b * SQUARE.0 && b * SQUARE.1 >= a * SQUARE.0;
        if side < limits.min_side || side > limits.max_side || !square(side, len) || left.abs_diff(right) > thick + RAGGED {
            return None;
        }
        // The sides are strokes, not the edges of a filled area or a letter's bowl: as thin
        // as the top, and the ink between them is paper for the most part.
        let mid = y + side / 2;
        let inset = |x: usize, step: isize| (0..=RAGGED).map(move |k| x.checked_add_signed(step * k as isize)).map(Option::unwrap_or_default);
        let left_thick = inset(x0, -1).map(|x| self.ink_right(x, mid, cap)).max()?;
        let right_stroke = inset(x1 - 1, 1).map(|x| (0..cap).take_while(|&k| x >= k && self.ink(x - k, mid)).count()).max()?;
        if left_thick > limits.max_thick || right_stroke > limits.max_thick {
            return None;
        }
        // The bottom stroke: a row within the ragged margin of the sides' end that is ink
        // nearly all the way across.
        let y1 = y + side;
        let bottom = (y1.saturating_sub(RAGGED + 1)..y1).rev().find(|&row| self.ink_along_row(x0, x1, row) * 100 >= len * EDGE_COVER)?;
        // Paper below the bottom stroke, past the ragged margin, and beside the sides for
        // `clear` columns: the strokes are the shape's edges, and no letter sits at letter
        // spacing from the square, as the letters of a word sit from a bold capital shaped like
        // one. A column off the page is paper.
        let clear_column = |x: usize| x >= self.w || (y..=bottom).filter(|&row| self.ink(x, row)).count() * 100 <= side * OUTSIDE_INK_MAX;
        if (bottom + RAGGED + 1 < self.h && !clear_row(bottom + RAGGED + 1))
            || !(x0.saturating_sub(limits.clear)..x0).all(clear_column)
            || !(x1..x1 + limits.clear).all(clear_column)
        {
            return None;
        }
        let inside_x = (x0 + thick + 1, x1.saturating_sub(thick + 1));
        let inside_y = (y + thick + 1, bottom.saturating_sub(thick));
        if inside_x.1 <= inside_x.0 || inside_y.1 <= inside_y.0 {
            return None;
        }
        let inside_area = (inside_x.1 - inside_x.0) * (inside_y.1 - inside_y.0);
        let inside_ink: usize = (inside_y.0..inside_y.1).map(|row| self.ink_along_row(inside_x.0, inside_x.1, row)).sum();
        if inside_ink * 100 > inside_area * INSIDE_INK_MAX {
            return None;
        }
        Some(Square { x0, y0: y, x1, y1: bottom + 1, thick })
    }

    /// The pixels a checkbox's erasure paints, with the grey each takes: the square's outline
    /// and the ink joined to it (a cross or a tick drawn to the frame, a ragged edge), the
    /// paper in a margin around it (a scan's halo, lighter than ink), and the ink in that
    /// margin that hangs from the outline (the end of a tick) — unless that ink leads out of
    /// the margin, to a tick drawn well out of the square, which keeps every pixel of its own.
    /// Ink inside the square that does not touch the outline is kept: a letter boxed as a
    /// drawing's datum symbol, or a form's keyed option, is read on its own once its frame is
    /// gone. Touching counts corner to corner, so a tick one pixel thin drawn to the frame goes
    /// with it.
    fn erasure(&self, square: &Square) -> Vec<(usize, u8)> {
        let paper = self.paper_inside(square);
        let margin = square.thick + RAGGED;
        let (bx0, by0) = (square.x0.saturating_sub(margin), square.y0.saturating_sub(margin));
        let (bx1, by1) = ((square.x1 + margin).min(self.w), (square.y1 + margin).min(self.h));
        let mut out = Vec::new();
        for y in by0..by1 {
            for x in bx0..bx1 {
                if !self.ink(x, y) {
                    out.push((y * self.w + x, paper));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for y in square.y0..square.y1 {
            for x in square.x0..square.x1 {
                if square.on_outline(x, y) && self.ink(x, y) && seen.insert((x, y)) {
                    stack.push((x, y));
                }
            }
        }
        let mut hanging = Vec::new();
        let mut escaped = false;
        while let Some((x, y)) = stack.pop() {
            if square.contains(x, y) {
                out.push((y * self.w + x, paper));
            } else {
                hanging.push((y * self.w + x, paper));
            }
            let (left, up) = (x.wrapping_sub(1), y.wrapping_sub(1));
            for (nx, ny) in [(left, up), (x, up), (x + 1, up), (left, y), (x + 1, y), (left, y + 1), (x, y + 1), (x + 1, y + 1)] {
                if !self.ink(nx, ny) || !seen.insert((nx, ny)) {
                    continue;
                }
                if nx < bx0 || ny < by0 || nx >= bx1 || ny >= by1 {
                    // Out of the margin: a stroke drawn well out of the square. It keeps its ink.
                    escaped = true;
                } else {
                    stack.push((nx, ny));
                }
            }
        }
        if !escaped {
            out.extend(hanging);
        }
        out
    }

    /// The paper's grey inside a square: the median of the pixels in it that are not ink;
    /// white when there are none.
    fn paper_inside(&self, square: &Square) -> u8 {
        let samples = (square.y0..square.y1)
            .flat_map(|y| (square.x0..square.x1).map(move |x| (x, y)))
            .filter(|&(x, y)| !self.ink(x, y))
            .filter_map(|(x, y)| self.gray.get(y * self.w + x).copied());
        median(samples.map(usize::from)).map_or(255, |g| g as u8)
    }
}

/// The grey under which a pixel is ink: [`INK_PERCENT`] of the page's median grey, which is
/// the paper on any page that is mostly paper.
fn ink_threshold(gray: &[u8]) -> u32 {
    let mut histogram = [0usize; 256];
    for &g in gray {
        if let Some(n) = histogram.get_mut(usize::from(g)) {
            *n += 1;
        }
    }
    let half = gray.len() / 2;
    let mut seen = 0;
    let paper = histogram.iter().position(|&n| {
        seen += n;
        seen > half
    });
    paper.map_or(0, |p| p as u32) * INK_PERCENT / 100
}

fn median(values: impl Iterator<Item = usize>) -> Option<usize> {
    let mut v: Vec<usize> = values.collect();
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The word height the fixtures are drawn for: a checkbox is 26 to 60 px on a side, its
    /// stroke 8 px or less.
    const WORD: f32 = 30.0;

    fn page(w: u32, h: u32, grey: u8) -> (Vec<u8>, u32, u32) {
        (vec![grey; (w * h) as usize], w, h)
    }

    fn fill(img: &mut (Vec<u8>, u32, u32), x0: u32, y0: u32, w: u32, h: u32, grey: u8) {
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                img.0[(y * img.1 + x) as usize] = grey;
            }
        }
    }

    /// A hollow square, `side` on a side, `t` thick, its top-left corner at (`x`, `y`).
    fn hollow(img: &mut (Vec<u8>, u32, u32), x: u32, y: u32, side: u32, t: u32) {
        fill(img, x, y, side, t, 0);
        fill(img, x, y + side - t, side, t, 0);
        fill(img, x, y, t, side, 0);
        fill(img, x + side - t, y, t, side, 0);
    }

    /// A cross through the square at (`x`, `y`), `side` on a side: two diagonals `t` thick.
    fn cross(img: &mut (Vec<u8>, u32, u32), x: u32, y: u32, side: u32, t: u32) {
        for k in 0..side {
            fill(img, x + k, y + k, t.min(side - k), t.min(side - k), 0);
            fill(img, x + side - 1 - k, y + k, t.min(k + 1), t.min(side - k), 0);
        }
    }

    fn erased(img: &(Vec<u8>, u32, u32), word: f32) -> Option<(Vec<u8>, u32, u32)> {
        erase_squares(&img.0, img.1, img.2, 1, word).map(|e| (e.pixels, img.1, img.2))
    }

    fn ink_in(img: &(Vec<u8>, u32, u32), x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| img.0[(y * img.1 + x) as usize] < 128).count()
    }

    #[test]
    fn hollow_squares_are_erased_and_letters_filled_squares_and_frames_are_kept() {
        let mut img = page(400, 200, 255);
        // An empty checkbox, 30 px, 3 px stroke, and a ticked one a line below.
        hollow(&mut img, 20, 20, 30, 3);
        hollow(&mut img, 20, 80, 30, 3);
        cross(&mut img, 23, 83, 24, 3);
        // A blocky capital D (18 × 30, open bowl), a filled square, a frame of 100 px, and a
        // 60 × 30 rectangle (a cell, not a checkbox).
        fill(&mut img, 80, 20, 3, 30, 0);
        fill(&mut img, 80, 20, 15, 3, 0);
        fill(&mut img, 80, 47, 15, 3, 0);
        fill(&mut img, 95, 23, 3, 24, 0);
        fill(&mut img, 120, 20, 30, 30, 0);
        hollow(&mut img, 180, 20, 100, 3);
        hollow(&mut img, 120, 80, 60, 3);
        let out = erased(&img, WORD).expect("the checkboxes are erased");
        assert_eq!(ink_in(&out, 15, 15, 55, 55), 0, "the empty checkbox");
        assert_eq!(ink_in(&out, 15, 75, 55, 115), 0, "the ticked checkbox and its cross");
        assert_eq!(ink_in(&out, 80, 20, 98, 50), ink_in(&img, 80, 20, 98, 50), "the D");
        assert_eq!(ink_in(&out, 120, 20, 150, 50), 900, "the filled square");
        assert_eq!(ink_in(&out, 180, 20, 280, 120), ink_in(&img, 180, 20, 280, 120), "the frame");
        assert_eq!(ink_in(&out, 120, 80, 180, 110), ink_in(&img, 120, 80, 180, 110), "the rectangle");
    }

    #[test]
    fn a_ticks_end_goes_with_its_square_and_a_touching_letter_leaves_both() {
        let mut img = page(300, 100, 255);
        // A checkbox whose tick runs a few pixels out of its top right corner.
        hollow(&mut img, 20, 30, 30, 3);
        for k in 0..3 {
            fill(&mut img, 48 + k, 29 - k, 2, 2, 0);
        }
        // A checkbox with a letter's stem against its right side (no gap at all).
        hollow(&mut img, 120, 30, 30, 3);
        fill(&mut img, 150, 20, 4, 50, 0);
        let out = erased(&img, WORD).expect("the first checkbox is erased");
        assert_eq!(ink_in(&out, 10, 10, 80, 70), 0, "the first checkbox and the end of its tick");
        assert_eq!(ink_in(&out, 115, 15, 160, 75), ink_in(&img, 115, 15, 160, 75), "the second checkbox and the stem are left as they are");
    }

    #[test]
    fn a_bowl_as_wide_as_a_checkbox_is_not_one() {
        // A capital O: a ring 30 px across with a 4 px stroke, beside a checkbox.
        let mut img = page(200, 100, 255);
        for y in 0..30u32 {
            for x in 0..30u32 {
                let (dx, dy) = (x as f32 - 14.5, y as f32 - 14.5);
                let r = (dx * dx + dy * dy).sqrt();
                if (11.0..=15.0).contains(&r) {
                    fill(&mut img, 30 + x, 30 + y, 1, 1, 0);
                }
            }
        }
        hollow(&mut img, 120, 30, 30, 3);
        let out = erased(&img, WORD).expect("the checkbox is erased");
        assert_eq!(ink_in(&out, 25, 25, 65, 65), ink_in(&img, 25, 25, 65, 65), "the O keeps its ink");
        assert_eq!(ink_in(&out, 115, 25, 155, 65), 0, "the checkbox");
    }

    #[test]
    fn an_erased_square_takes_the_paper_grey_inside_it() {
        let mut img = page(100, 100, 200);
        hollow(&mut img, 30, 30, 30, 3);
        fill(&mut img, 33, 33, 24, 24, 210);
        let out = erased(&img, WORD).unwrap();
        assert!((25..65).flat_map(|y| (25..65).map(move |x| (x, y))).all(|(x, y)| out.0[y * 100 + x] == 210 || out.0[y * 100 + x] == 200));
        assert_eq!(out.0[45 * 100 + 30], 210);
    }

    #[test]
    fn pages_without_a_checkbox_are_left_alone() {
        let blank = page(120, 120, 255);
        assert!(erased(&blank, WORD).is_none());
        let mut letters = page(120, 120, 255);
        fill(&mut letters, 20, 20, 3, 30, 0);
        fill(&mut letters, 20, 20, 20, 3, 0);
        fill(&mut letters, 20, 47, 20, 3, 0);
        fill(&mut letters, 37, 23, 3, 24, 0);
        assert!(erased(&letters, WORD).is_none(), "a D is not a checkbox");
        let mut dark = page(120, 120, 20);
        hollow(&mut dark, 20, 20, 30, 3);
        fill(&mut dark, 20, 20, 30, 30, 15);
        assert!(erased(&dark, WORD).is_none(), "a dark page has no paper to find ink against");
        let mut small = page(120, 120, 255);
        hollow(&mut small, 20, 20, 22, 2);
        assert!(erased(&small, WORD).is_none(), "a square seven tenths of a word high (a small letter's bowl) is not a checkbox");
        let mut rgb = page(120, 120, 255);
        hollow(&mut rgb, 20, 20, 30, 3);
        assert!(erase_squares(&rgb.0, 120, 120, 3, WORD).is_none(), "the wrong channel count describes no image");
        assert!(erase_squares(&rgb.0, 120, 120, 1, f32::NAN).is_none());
    }

    #[test]
    fn a_square_with_a_neighbour_at_letter_spacing_is_a_letter() {
        // A bold slab-serif capital that closes into a 30 px box, with the next letter's stem
        // 4 px away (letter spacing); the same box with the stem 12 px away is a checkbox
        // beside its label.
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 54, 32, 4, 26, 0);
        assert!(erased(&img, WORD).is_none(), "a letter of a word");
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 62, 32, 4, 26, 0);
        let out = erased(&img, WORD).expect("a checkbox before its label");
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 0);
        assert_eq!(ink_in(&out, 60, 20, 70, 70), ink_in(&img, 60, 20, 70, 70));
        // A checkbox at the page's edge has paper there.
        let mut img = page(200, 100, 255);
        hollow(&mut img, 0, 30, 30, 3);
        hollow(&mut img, 170, 30, 30, 3);
        let out = erased(&img, WORD).expect("checkboxes at both edges");
        assert_eq!(ink_in(&out, 0, 20, 200, 70), 0);
    }

    #[test]
    fn a_letter_boxed_in_a_square_is_kept_and_read_on_its_own() {
        // A drawing's datum symbol: a letter's stem (4 × 18) centred in a 30 px square with a
        // 3 px stroke, paper between the two; and a checkbox whose cross is drawn to its frame.
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 33, 36, 4, 18, 0);
        hollow(&mut img, 120, 30, 30, 3);
        cross(&mut img, 123, 33, 24, 3);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("both squares are found");
        assert_eq!(e.squares.len(), 2);
        let out = (e.pixels.clone(), 200, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 72, "the letter alone is left of the boxed letter");
        assert_eq!(ink_in(&out, 110, 20, 160, 70), 0, "the crossed checkbox, cross and all");
        assert_eq!(ink_bounds(&e.pixels, 200, 1, e.threshold, [10, 20, 60, 70]), Some([31, 34, 39, 56]), "the word box shrinks to the letter");
    }

    #[test]
    fn a_letter_a_column_of_paper_from_the_frame_is_kept() {
        // The stem stands one column of paper from the frame's inner edge: within the ragged
        // margin of the stroke, but not touching it. A stem drawn to the frame goes with it.
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 24, 36, 4, 18, 0);
        hollow(&mut img, 120, 30, 30, 3);
        fill(&mut img, 123, 36, 4, 18, 0);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("both squares are found");
        assert_eq!(e.squares.len(), 2);
        let out = (e.pixels, 200, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 72, "the stem a column of paper from the frame is kept");
        assert_eq!(ink_in(&out, 110, 20, 160, 70), 0, "the stem on the frame goes with it");
    }

    #[test]
    fn a_tick_one_pixel_thin_drawn_to_the_frame_is_erased() {
        // A diagonal one pixel thin touches the frame corner to corner only.
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        for k in 0..24 {
            fill(&mut img, 23 + k, 33 + k, 1, 1, 0);
        }
        let e = erase_squares(&img.0, 100, 100, 1, WORD).expect("the square is found");
        assert_eq!(e.squares.len(), 1);
        assert_eq!(ink_in(&(e.pixels, 100, 100), 10, 20, 60, 70), 0, "the frame and the tick");
    }

    #[test]
    fn a_word_box_that_held_a_square_shrinks_to_the_ink_left_in_it() {
        // A checkbox, a gap, and a letter's stem, all in one detector box.
        let mut img = page(200, 80, 255);
        hollow(&mut img, 20, 20, 30, 3);
        fill(&mut img, 70, 22, 4, 26, 0);
        let e = erase_squares(&img.0, 200, 80, 1, WORD).unwrap();
        assert_eq!(e.squares.len(), 1);
        assert!(e.touches([10, 10, 80, 60]) && !e.touches([60, 10, 80, 60]));
        assert_eq!(ink_bounds(&e.pixels, 200, 1, e.threshold, [10, 10, 80, 60]), Some([68, 20, 76, 50]));
        assert_eq!(ink_bounds(&e.pixels, 200, 1, e.threshold, [10, 10, 60, 60]), None, "nothing is left in the square's part");
        assert_eq!(ink_bounds(&e.pixels, 200, 1, e.threshold, [60, 10, 80, 60]), Some([68, 20, 76, 50]));
        assert_eq!(ink_bounds(&e.pixels, 200, 1, e.threshold, [190, 10, 400, 60]), None, "off the image");
    }
}
