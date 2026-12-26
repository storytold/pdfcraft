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
//! alone. Ink in the square that does not touch its outline stays when it stands upright
//! ([`UPRIGHT_SHARE`] of it in vertical or horizontal runs): a letter boxed as a drawing's
//! datum symbol, or a form's keyed option, is the same shape as a checkbox and is read on its
//! own once the frame is gone; a tick or a typed X that stops short of the frame is a mark,
//! and goes with it. A square whose frame is touched by a digit or a letter is not a checkbox
//! at all and is left whole: a drawing's support number or revision index sits in a square
//! frame drawn through the glyph's extremes, so erasing what touches the frame would erase the
//! glyph. Such ink is told from a cross or a tick drawn to the frame by where and how it
//! meets it: a glyph stands upright, meets a side in its middle half ([`MID_SIDE`]) and keeps
//! within the frame, with more of its ink upright than on diagonals, where a cross runs to the
//! corners on diagonals ([`DIAGONAL_SHARE`] of its pixels in diagonal runs, [`DIAGONAL_RUN`])
//! and a tick drawn to the frame runs out of it, on a diagonal, or on a slant with little of it
//! upright. Letters are not squares: the bowl of a small letter
//! is seven tenths of a word height at most; a capital O or D bulges past any row that could
//! be its top stroke, where a square's stroke is its edge, with paper beyond it; a filled
//! square (a bullet, a black cell) is not hollow; a table's cells are bounded by rules many
//! word heights long; a bold slab-serif capital that is a closed square (a D with a flat bowl,
//! an E whose serifs close it) has its neighbours at letter spacing, a fifth of a word height,
//! where a checkbox has [`CLEAR_BESIDE`] word heights of paper on each side. A ragged edge, or
//! a tick's tail a few pixels out of the square, goes with the square; a letter against the
//! square, with no paper between, leaves both as they are, unless its stroke is no wider than
//! the ragged margin and no taller than the side, which a scanned frame's own faint outer
//! column also looks like: that stroke is taken for the frame's edge and goes with it.
//! A shadowed checkbox, a thick top and right edge with a thin left and bottom (one of the
//! checkbox glyphs a word processor offers), is a checkbox too. Where its top-left corner
//! tapers, the runs on the stroke's first rows stop short of the left side, and the first run
//! whose end reaches it lies two or three rows into the stroke, so the rows above a run that
//! are ink over [`STROKE_ROW`] of it, and run no further than it past the ragged margin, are
//! the same stroke, and the top is found by walking up through them: the test for paper
//! above, the stroke's thickness, the sides and the square itself are taken from the stroke's
//! own top row. A row that runs on past the run, a rule or a neighbour the box is glued to,
//! stops the walk, so the run is the top as before, and the test for paper above it decides:
//! a rule thicker than the ragged margin fails it and that box is left, a rule within the
//! margin passes it and the box is erased, the rule left where it leads out of the margin
//! (the ink of a rule is not the box's). The paper beside the square is counted
//! over the rows between the strokes, since a thick top's corner overshoots the side by a
//! column on every row of the stroke. Where the right side or the bottom is thicker than the
//! frame's rim (the top's stroke plus the ragged margin), its deep ink is the side's shadow
//! and not a glyph when it runs to the same depth from corner to corner, the side solid at
//! both corners, with nothing leaving it ([`Page::shadows`]): a glyph's stem is left by its
//! bars or bowl, a label's stem glued to a side leaves a corner open, and a stem shorter than
//! the side is missing under the top stroke. The shadow goes with the frame. The top's
//! thickness is the frame's own and the left side carries no shadow, so a bold glyph's stem
//! flush with the left side is deep ink still; a bold stem flush with the right side and as
//! tall as the inside, or a reversed L in the bottom-right corner, is the shadowed box's own
//! shape and goes with the frame, an accepted exposure. A shadow that starts below the top corner or
//! right of the left one, as the classic glyph draws its offset shadow, is no band from corner
//! to corner, and that box is left as it is.
//! A typed X over the frame, the bold serif X a form filler types into the box (the
//! synthesized IRS forms of NIST Special Database 2 at 300 dpi), overlaps it: its serifs stand
//! flush under the top stroke and over the bottom one, or past them, and past a side on the
//! rows between the strokes, by up to a fifth of a word height; its arms are as thick as two
//! strokes; and it fills half the inside. Such a box is a checkbox still. A probe of the top's
//! thickness that runs to its cap is on an arm or the serif joined to it, not on the stroke,
//! and is left out; a side that reads thicker than a stroke on the middle row, where the X's
//! arm or crossing joins it, is a stroke of its own where its median reading over the rows
//! between the strokes is one. A
//! cross is told by two runs of ink, one down each diagonal, each spanning the inside and each
//! still a diagonal stroke a quarter of the way out from the crossing, at least two steps and
//! more than the ragged margin in pixels ([`Page::crossed`]),
//! which no glyph but an X has, whatever the upright share of its serifs (a K's arms meet at
//! its stem, which is upright that far out; a bold K's arms pass the probes, and its inside,
//! mostly upright, is no cross's). Over a crossed square the ink past the frame
//! within [`CROSS_REACH`] of it (the serifs above, below or beside), a side running longer
//! than the other by that reach and the ragged margin, the paper beside counted over the
//! rows between the serifs, and an inside up to [`INSIDE_INK_CROSSED`] ink are allowed, and
//! the erasure reaches that far and the ragged margin past it, as far as the overhang may
//! run. A glyph flush against
//! a crossed square's side over the middle rows is a neighbour at no spacing still, and
//! leaves both as they are; ink no wider than the reach flush against the side on the
//! serifs' rows (a serif, or a mark the size of one) goes with the frame. A serif past a side
//! on the top stroke's own rows widens the top run by that much (the bottom's rows are not
//! tested, and a serif past a side there goes with the frame within the margin): within the
//! ragged margin the side's edge is still found and the serif goes with the frame; wider than
//! that but narrower than the side probe's band (the stroke plus the ragged margin) the edge
//! defaults to the run's end, as it has since #9600, and the bottom's cover decides (the
//! square, if found, is reported that much too wide); wider still, the side reads short and
//! the box is left whole, X and all. How many of SD2's boxes stand so is unmeasured: the 40
//! box tokens the 200-page sample still reads after this change were not traced by cause.
//! Only the models' copy changes: the page raster and the editing cover are untouched; the
//! word boxes come from recognition on the adjusted lines, so a box that held a square and
//! its label shrinks to the label, and one that held the square alone goes (CodeRabbit on
//! #10008, of a line that came in with #9600).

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
/// The most of the inside of a crossed square ([`Page::crossed`]) that may be ink, in percent:
/// a bold serif typed X over a 36 to 45 px frame fills 49 to 63 % of the inside past a 4 to
/// 6 px stroke (NIST Special Database 2 at 300 dpi, three boxes), where a plain cross is a
/// quarter.
const INSIDE_INK_CROSSED: usize = 65;
/// The most of a crossed square's inside ink that may lie on upright runs, in percent, by
/// [`Page::strokes`]: a typed X is drawn in diagonal strokes (35 to 56 % upright on the 43 of
/// the 67 traced NIST SD2 sites whose arms pass the probes, the 1:1 slants reading a bold
/// arm's rows as often as its slope, and 66 % on a narrow X with heavy serifs beside a 2106
/// page's `Yes`, 132 of 199 inside pixels upright and 16 diagonal, found on the 200-page
/// sample), a K is a stem and two thin arms (82 % on the review's bold K, whose arm root
/// passes the arm probes; 69 % on the 5 px K, which its stem's run keeps; about 70 % or more
/// on a K with a 9 to 10 px stem whose probes pass). The classifier knows only the 45 degree
/// slants, so an X narrower or steeper than SD2's 58 degrees reads more upright, up to the 63
/// of [`ARM_SLOPES`]: at 65 the narrow SD2 X was lost, so the limit stands 9 points above it
/// and 7 under the bold K, the margin given to the X, which is on every page of the forms,
/// rather than to a framed K with a 9 to 10 px stem and arms that pass the probes, which none
/// of the sets measured holds (a K between 70 and 75 % would go as a cross). Measured Dec 13,
/// 2026.
const UPRIGHT_CROSS_MAX: usize = 75;
/// How far a cross drawn over a checkbox reaches past its frame, in word heights: a typed
/// serif X's serifs stand 1 to 6 px past a 34 to 45 px frame beside 32 to 37 px words (NIST
/// Special Database 2 at 300 dpi, nine boxes), a fifth of a word height at most.
const CROSS_REACH: f32 = 0.2;
/// The slopes an arm of a cross may run on, as columns and rows a step, from two columns a
/// row to two rows a column (27 to 63 degrees from the row): a typed X's arms run at 51 to 58
/// degrees (NIST Special Database 2, five boxes), a cross hand-drawn corner to corner of a
/// cell wider than tall is flatter than the diagonal.
const ARM_SLOPES: [(usize, usize); 5] = [(1, 1), (2, 3), (1, 2), (3, 2), (2, 1)];
/// The most ink, in percent, on the row or column just past a side (beyond the ragged
/// margin) for the side to be the shape's edge: a letter's bowl bulges past the row where it
/// is widest, a square's stroke is its edge.
const OUTSIDE_INK_MAX: usize = 10;
/// The least ink, in percent of a top run's columns, on a row above the run for that row to be
/// the same stroke, which the run then lies inside: on a shadowed checkbox's thick top the
/// corner tapers a column a row, so the rows above the first run whose end reaches the left
/// side are 89 to 100 % ink over it and the faint row above the stroke 27 to 35 % (Wilboc85's
/// CERFA scan at 300 dpi on #9600, eight boxes of 26 to 27 px).
const STROKE_ROW: usize = 80;
/// The paper beside a checkbox, on both sides, in word heights: a letter sits at letter
/// spacing from its neighbours, a fifth of a word height or less, where a form's checkbox has a
/// millimetre of paper beside it (a third of a word height beside 10 pt lettering, more beside
/// smaller print). A bold slab-serif capital — a D with a flat bowl, an E whose serifs close
/// it — is a closed square with thin strokes and paper inside, and only its neighbours tell.
const CLEAR_BESIDE: f32 = 0.25;
/// How many pixels a scan's edges stray, which the sides and the corners are allowed.
pub(crate) const RAGGED: usize = 2;
/// A pixel lies on a diagonal stroke when the ink running through it along a diagonal is at
/// least this ratio (three to two) of the ink running through it along the row or the column:
/// a stroke within some sixteen degrees of a diagonal. A cross's arms are diagonals; a
/// digit's stems, bars and bowls, and a 7's leg, are not.
const DIAGONAL_RUN: (usize, usize) = (3, 2);
/// The share of the ink touching a frame, in percent, that lies on diagonal strokes for the ink
/// to be a mark (a cross, a tick drawn to the frame) and not a glyph: a cross measures 85 or
/// more on scans, a framed digit or letter 22 or less.
const DIAGONAL_SHARE: usize = 50;
/// The share of the ink floating inside a checkbox, in percent, that lies on vertical or
/// horizontal strokes (longer along the row or the column than along a diagonal) for the ink
/// to be a glyph that is kept: a letter measures 58 or more on scans, a tick or a typed X 24
/// or less.
const UPRIGHT_SHARE: usize = 50;
/// The middle half of a side, from a quarter to three quarters of its length: a glyph framed
/// through its extremes meets a side there, a cross meets the sides at the corners.
const MID_SIDE: (usize, usize) = (1, 4);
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

/// Whether a pixel lies on one edge of a square's rim.
type OnEdge<'a> = Box<dyn Fn(usize, usize) -> bool + 'a>;

/// The ink joined to a square's frame ([`Page::joined`]): its pixels; the set of them plus the
/// first layer of ink beyond the margin box, which the flood takes before it stops (for telling
/// the ink that floats inside the square, and for the walk that finds the escaping pieces); and
/// those of them outside the square that belong to a piece leading out of the margin.
struct Joined {
    pixels: Vec<(usize, usize)>,
    seen: std::collections::HashSet<(usize, usize)>,
    escaping: std::collections::HashSet<(usize, usize)>,
}

impl Joined {
    /// Whether any of the ink joined to the frame leads out of the margin.
    fn escaped(&self) -> bool {
        !self.escaping.is_empty()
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
    /// How far a cross drawn over the square reaches past its frame.
    reach: usize,
}

impl Limits {
    fn of(word_height: f32) -> Limits {
        Limits {
            min_side: ((MIN_SIDE * word_height).round() as usize).max(4),
            max_side: ((MAX_SIDE * word_height).round() as usize).max(4),
            max_thick: ((MAX_THICK * word_height).round() as usize).max(1),
            clear: ((CLEAR_BESIDE * word_height).round() as usize).max(RAGGED + 1),
            reach: ((CROSS_REACH * word_height).round() as usize).max(RAGGED + 1),
        }
    }
}

/// A checkbox found: its outline's bounding box, `x0..x1` × `y0..y1`, its stroke, and how far
/// around it the ink joined to its frame goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Square {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
    pub thick: usize,
    /// The margin around the square within which ink joined to the frame is the square's: a
    /// ragged edge or a tick's tail within `thick` + [`RAGGED`], a cross's serifs within its
    /// reach plus [`RAGGED`], as far as an overhang may run ([`Page::overhang`]) and a side
    /// may run past the other. Under a word height of about 40 px a crossed square's margin
    /// stands a pixel or two past the paper wanted beside it (a fifth of the word height plus
    /// two against a quarter): the margin box then reaches a label's first column, where the
    /// erasure repaints the paper and the fringe pixels lighter than the threshold and leaves
    /// the label's ink alone, since nothing there is joined to the frame.
    pub margin: usize,
    /// Whether a cross drawn over the frame ([`Page::crossed`]) is what made the square a
    /// checkbox: it failed a test for what stands outside it, or for the ink inside, by no
    /// more than the cross accounts for.
    pub crossed: bool,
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

    /// Whether (`x`, `y`) is inside the square past a `rim` of pixels from each side: beyond
    /// the stroke and its ragged edge, where ink is the frame's content, not the frame.
    fn inner(&self, x: usize, y: usize, rim: usize) -> bool {
        x >= self.x0 + rim && x + rim < self.x1 && y >= self.y0 + rim && y + rim < self.y1
    }

    /// Whether more than half of the run `x0..x1` on row `y` lies in the square or its ragged
    /// margin: the run on the next row of a stroke is the same square, a pixel longer or
    /// shorter, or a few columns longer where a thick top's corner spreads; a run that only
    /// touches the margin is a neighbour's. A hairline frame glued under the square, or a row
    /// of paper below it, offset by less than half its width, is taken for the bottom's next
    /// row too and lost: traded away, as it was when the same columns were the test.
    fn holds_most_of(&self, x0: usize, x1: usize, y: usize) -> bool {
        let (left, right) = (x0.max(self.x0.saturating_sub(RAGGED)), x1.min(self.x1 + RAGGED));
        (self.y0.saturating_sub(RAGGED)..self.y1 + RAGGED).contains(&y) && right.saturating_sub(left) * 2 > x1 - x0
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

    /// The ink running through (`x`, `y`) along (`dx`, `dy`), both ways, counted up to `cap`
    /// each way.
    fn run_through(&self, x: usize, y: usize, dx: isize, dy: isize, cap: usize) -> usize {
        let mut n = 1;
        for sign in [1isize, -1] {
            for k in 1..=cap as isize {
                let (Some(nx), Some(ny)) = (x.checked_add_signed(sign * k * dx), y.checked_add_signed(sign * k * dy)) else { break };
                if !self.ink(nx, ny) {
                    break;
                }
                n += 1;
            }
        }
        n
    }

    /// How many of `pixels` lie on diagonal strokes ([`DIAGONAL_RUN`]) and how many on upright
    /// ones (longer along the row or the column than along either diagonal), runs counted up
    /// to `cap`.
    fn strokes(&self, pixels: &[(usize, usize)], cap: usize) -> (usize, usize) {
        let (mut diagonal, mut upright) = (0, 0);
        for &(x, y) in pixels {
            let straight = self.run_through(x, y, 1, 0, cap).max(self.run_through(x, y, 0, 1, cap));
            let slant = self.run_through(x, y, 1, 1, cap).max(self.run_through(x, y, 1, -1, cap));
            if slant * DIAGONAL_RUN.1 >= straight * DIAGONAL_RUN.0 {
                diagonal += 1;
            }
            if straight > slant {
                upright += 1;
            }
        }
        (diagonal, upright)
    }

    /// The ink joined to a square's frame: every ink pixel reached from the stroke through
    /// eight neighbours — the stroke itself, its ragged edge, a cross or a tick drawn to it, a
    /// glyph the frame runs through — within the square and its `margin` around it, and
    /// which of that ink leads out of the margin (a stroke drawn well out of the square): the
    /// pixels outside the square are taken by connected piece, the ink joined to each other
    /// without passing through the square, and a piece is escaping when one of its pixels
    /// touches ink beyond the margin. One flag for the whole flood let a rule the frame is
    /// glued to, which leads out, keep a serif or a tail hanging from the frame elsewhere,
    /// which does not (CodeRabbit on #10008). Touching counts corner to corner, so a tick one
    /// pixel thin drawn to the frame is joined to it.
    fn joined(&self, square: &Square) -> Joined {
        let margin = square.margin;
        let (bx0, by0) = (square.x0.saturating_sub(margin), square.y0.saturating_sub(margin));
        let (bx1, by1) = ((square.x1 + margin).min(self.w), (square.y1 + margin).min(self.h));
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for y in square.y0..square.y1 {
            for x in square.x0..square.x1 {
                if square.on_outline(x, y) && self.ink(x, y) && seen.insert((x, y)) {
                    stack.push((x, y));
                }
            }
        }
        let neighbours = |x: usize, y: usize| {
            let (left, up) = (x.wrapping_sub(1), y.wrapping_sub(1));
            [(left, up), (x, up), (x + 1, up), (left, y), (x + 1, y), (left, y + 1), (x, y + 1), (x + 1, y + 1)]
        };
        let mut pixels = Vec::new();
        // The pixels outside the square that touch ink beyond the margin, recorded at the first
        // touch of each pixel beyond: `seen` takes that pixel before the margin-box test, so the
        // first layer of ink beyond the margin sits in `seen`, and the walk below, over `seen`,
        // reaches a second piece touching the same pixel beyond through that layer.
        let mut exits: Vec<(usize, usize)> = Vec::new();
        while let Some((x, y)) = stack.pop() {
            pixels.push((x, y));
            for (nx, ny) in neighbours(x, y) {
                if !self.ink(nx, ny) || !seen.insert((nx, ny)) {
                    continue;
                }
                if nx < bx0 || ny < by0 || nx >= bx1 || ny >= by1 {
                    if !square.contains(x, y) {
                        exits.push((x, y));
                    }
                } else {
                    stack.push((nx, ny));
                }
            }
        }
        // The escaping pieces: the joined ink outside the square reached from an exit over
        // `seen`, the layer beyond the margin included, without passing through the square.
        let mut escaping = std::collections::HashSet::new();
        let mut stack: Vec<(usize, usize)> = exits.into_iter().filter(|&p| escaping.insert(p)).collect();
        while let Some((x, y)) = stack.pop() {
            for (nx, ny) in neighbours(x, y) {
                if seen.contains(&(nx, ny)) && !square.contains(nx, ny) && escaping.insert((nx, ny)) {
                    stack.push((nx, ny));
                }
            }
        }
        Joined { pixels, seen, escaping }
    }

    /// Whether the ink joined to a square's frame is a digit or a letter the frame runs
    /// through (a drawing's support number, revision index or datum letter in a tight frame),
    /// which makes the square no checkbox: the ink past the frame's ragged rim meets a side in
    /// its middle half ([`MID_SIDE`]), stays within the margin, and runs upright rather than on
    /// diagonals: fewer than [`DIAGONAL_SHARE`] of its pixels lie on diagonal strokes and no more
    /// of them than on upright ones. A cross meets the frame at the corners on diagonals; a tick
    /// drawn to the frame is a diagonal or a slant with a short upright share, or runs out of
    /// the square. Measured on the #9600 pages at 150 to 300 dpi, a digit or letter in a tight
    /// frame has 0 to 22 % of its ink past the rim on diagonals and 53 to 100 % upright; a tick
    /// 41 to 77 % on diagonals and 13 to 24 % upright; a cross 85 to 100 % on diagonals. A
    /// right side's or the bottom's own thickening past the rim, a shadowed checkbox's shadow
    /// ([`Page::shadows`]), is the frame's and is taken out before the ink is judged. A cross
    /// drawn over the frame ([`Page::crossed`]) is a mark whatever its shares: a bold serif
    /// typed X's serifs, and the waist where its arms cross, measure 36 to 40 % upright against
    /// 28 to 33 % on diagonals (NIST Special Database 2 at 300 dpi, two boxes), which the
    /// shares alone read as a glyph.
    fn frames_a_glyph(&self, square: &Square, joined: &Joined) -> bool {
        // A square the eraser found crossed is no glyph's frame: a shortcut past the shares,
        // which `self.crossed` below would end the same way.
        if joined.escaped() || square.crossed {
            return false;
        }
        let rim = square.thick + RAGGED;
        let deep: Vec<(usize, usize)> = joined.pixels.iter().copied().filter(|&(x, y)| square.inner(x, y, rim)).collect();
        if deep.is_empty() {
            return false;
        }
        let shadows = self.shadows(square, rim);
        let deep: Vec<(usize, usize)> = deep.into_iter().filter(|p| !shadows.contains(p)).collect();
        if deep.is_empty() || self.crossed(square) {
            return false;
        }
        // Where the deep ink meets the rim: its pixels on the rim's inner edge, as runs along
        // each side, one of which must centre in the side's middle half.
        let (w, h) = (square.x1 - square.x0, square.y1 - square.y0);
        let sides: [(OnEdge<'_>, usize); 4] = [
            (Box::new(|_, y| y == square.y0 + rim), w),
            (Box::new(|_, y| y + rim + 1 == square.y1), w),
            (Box::new(|x, _| x == square.x0 + rim), h),
            (Box::new(|x, _| x + rim + 1 == square.x1), h),
        ];
        let mid = sides.iter().enumerate().any(|(i, (on_edge, len))| {
            let mut along: Vec<usize> =
                deep.iter().filter(|&&(x, y)| on_edge(x, y)).map(|&(x, y)| if i < 2 { x - square.x0 } else { y - square.y0 }).collect();
            along.sort_unstable();
            along.dedup();
            let mut runs: Vec<(usize, usize)> = Vec::new();
            for a in along {
                match runs.last_mut() {
                    Some(r) if a <= r.1 + 1 => r.1 = a,
                    _ => runs.push((a, a)),
                }
            }
            // The run's centre, doubled, against the side's length: in [len/2, 3 len/2].
            runs.iter()
                .any(|&(a, b)| (a + b + 1) * MID_SIDE.1 >= len * 2 * MID_SIDE.0 && (a + b + 1) * MID_SIDE.1 <= len * 2 * (MID_SIDE.1 - MID_SIDE.0))
        });
        if !mid {
            return false;
        }
        let (diagonal, upright) = self.strokes(&deep, w.max(h));
        diagonal * 100 < deep.len() * DIAGONAL_SHARE && upright >= diagonal
    }

    /// The deep ink against a square's sides that is a side's own thickening and not a glyph
    /// the frame runs through: the shadow of a shadowed checkbox glyph (a thick right and
    /// bottom edge, or top and right, over a thin frame) where it is thicker than the frame's
    /// rim. Along the right side, over every row between the top and bottom strokes (along the
    /// bottom, every column between the left and right sides), ink runs inward from the
    /// rim's inner edge to the same depth to within [`RAGGED`], the [`RAGGED`] rows at each
    /// end allowed thinner but not bare, a ragged corner, and never deeper than the band by
    /// more than [`RAGGED`]; the rows at the far end, those and the next, are allowed deeper
    /// where this side's shadow runs into the other's, over no more than that side's own
    /// depth. The band's first rows sit in the other stroke's rim (under the top stroke for
    /// the right band, against the left side for the bottom), and a scan's fillet there
    /// deeper than the band plus the margin fails the band and keeps the box, where a bound
    /// on the start rows is what tells a glyph's stem from a ragged corner: a trade-off,
    /// measured as absent on Wilboc85's scan (its seven shadowed boxes still go), the #9600
    /// test pages (three form pages and three drawings at three resolutions), the #9560
    /// pages, the SD2 sample and the shop sweep. The side is solid at both corners, with ink
    /// in its outer [`RAGGED`] + 1 columns on every row of the top stroke and of the bottom
    /// stroke; and none of the band lies on a diagonal stroke. A glyph's stem against a side
    /// is deeper on the rows where its bars, bowl or flag leave it, a stem shorter than the
    /// side is missing from the rows under the top stroke or over the bottom one, a label's
    /// stem glued to a side leaves the corner above or below it open, and a cross or a tick
    /// meets a side over part of its length (a glyph in its middle half,
    /// [`Page::frames_a_glyph`]), where a side's thickening is the same from corner to
    /// corner. Only the right side and the bottom carry a shadow, the
    /// sides the glyphs in use thicken: the top's thickness is the frame's own, measured as
    /// `thick`, and a bold stem flush with the left side is a glyph. The exposure this leaves
    /// is the glyph that is the shadowed box's own shape: a bold stem flush with the right
    /// side and as tall as the inside (a sans-serif I or l), or a reversed L in the corner,
    /// its bar flush with the bottom, goes with the frame, where before it was kept; it is
    /// accepted, since nothing in the pixels tells the two apart, and it needs the stem flush
    /// and full height (datum letters skip I under ASME Y14.5). The band's depth is the
    /// median over its rows; the rows at either end may be thinner than the band, a ragged
    /// corner, but not bare, since a shadow reaches both strokes where a stem that stops
    /// short of a corner is a glyph (CodeRabbit on #9805). Measured on
    /// Wilboc85's CERFA scan at 300 dpi (#9600): a 5 px right edge over a top measured at 2 px
    /// (a rim of 4) ran 16 deep pixels, one deep, down all 16 rows of the side's inner length,
    /// every one upright, and the glyph rule took them for a digit's stem.
    fn shadows(&self, square: &Square, rim: usize) -> std::collections::HashSet<(usize, usize)> {
        let (w, h) = (square.x1 - square.x0, square.y1 - square.y0);
        let thick = square.thick;
        let (inner_w, inner_h) = (w.saturating_sub(2 * rim), h.saturating_sub(2 * rim));
        // Side `i` (0 the bottom, 1 the right side): the pixel `d` deep from the rim's inner
        // edge, `a` along the side from the first column (row) past the stroke at its start.
        let at = |i: usize, a: usize, d: usize| match i {
            0 => (square.x0 + thick + a, square.y1 - 1 - rim - d),
            _ => (square.x1 - 1 - rim - d, square.y0 + thick + a),
        };
        let depths: Vec<Vec<usize>> = (0..2)
            .map(|i| {
                let (along, across) = if i == 0 { (w.saturating_sub(2 * thick), inner_h) } else { (h.saturating_sub(2 * thick), inner_w) };
                (0..along)
                    .map(|a| {
                        (0..across)
                            .take_while(|&d| {
                                let (x, y) = at(i, a, d);
                                self.ink(x, y)
                            })
                            .count()
                    })
                    .collect()
            })
            .collect();
        let band: Vec<usize> = depths.iter().map(|d| median(d.iter().copied()).unwrap_or(0)).collect();
        // Whether side `i` is solid at the corner where the stroke `k` along it (0 the first,
        // 1 the last) meets it: ink in the side's outer columns on every row of that stroke.
        let solid_corner = |i: usize, k: usize| {
            let outer = 0..=RAGGED;
            let stroke = |len: usize| if k == 0 { 0..thick.min(len) } else { len.saturating_sub(thick)..len };
            match i {
                0 => stroke(w).all(|c| outer.clone().any(|r| self.ink(square.x0 + c, square.y1 - 1 - r))),
                _ => stroke(h).all(|r| outer.clone().any(|c| self.ink(square.x1 - 1 - c, square.y0 + r))),
            }
        };
        let mut out = std::collections::HashSet::new();
        // A side's far end is the corner where it meets the other side.
        for (i, rows) in depths.iter().enumerate() {
            let (depth, other) = (band[i], band[1 - i]);
            if depth == 0 || !solid_corner(i, 0) || !solid_corner(i, 1) {
                continue;
            }
            let uniform = rows.iter().enumerate().all(|(a, &d)| {
                let from_end = rows.len() - 1 - a;
                (d > 0 && d <= depth + RAGGED && (a < RAGGED || from_end < RAGGED))
                    || (d > 0 && d.abs_diff(depth) <= RAGGED)
                    || (d >= depth && from_end < other + RAGGED)
            });
            if !uniform {
                continue;
            }
            let pixels: Vec<(usize, usize)> =
                rows.iter().enumerate().flat_map(|(a, &d)| (0..d.min(depth + RAGGED)).map(move |k| at(i, a, k))).collect();
            if self.strokes(&pixels, w.max(h)).0 == 0 {
                out.extend(pixels);
            }
        }
        out
    }

    /// Whether a cross is drawn over the square: two strokes crossing inside it, each running
    /// from one side to the other on a slope between two columns a row and two rows a column
    /// ([`ARM_SLOPES`]). At the crossing, a pixel in the middle three fifths of the inside's rows
    /// (an X typed low in its box, 20 rows of a 30 row inside on SD2, crosses two thirds of the
    /// way down), a run
    /// of ink down one slope and a run down the other each span the inside past the strokes
    /// (a run through an arm goes on through the strokes the arm is drawn to, and the serifs
    /// past them), and each arm is still a diagonal stroke inside the rim (longer along its
    /// slope than along the row or the column) a quarter of that span out from the pixel both
    /// ways, at least two steps and more than [`RAGGED`] pixels out, so that a probe landing on
    /// the frame's own stroke, on a stem flush with it, or in the crossing's own blob counts
    /// for no arm, and a slope whose quarter span is shorter is no cross. Then
    /// the inside's ink must be drawn in diagonal strokes, no more than [`UPRIGHT_CROSS_MAX`] of
    /// it on upright runs: the arm probes pass on the review's bold K, whose 10 px stem one probe
    /// lands in (the slope through the stem runs on into an arm), and on a bold sans I of odd
    /// height flush with the strokes, through which a 1:2 run weighs a pixel more than the
    /// column run (38 against 37 through a 37 px frame), and no local run near a crossing
    /// tells that stem from the blob a bold typed X makes in a small box (on SD2 a column
    /// through the crossing runs 15 to 20 px of 18 to 28 rows), where the whole inside
    /// does (35 to 66 % upright against 82 %). A shadowed box's deep side, where it reaches
    /// past the rim into the inside, counts as upright ink in that share, so a bold X in a
    /// shadowed box may read over the limit and the box be kept whole, as before this change,
    /// a miss and not a wrong erasure: SD2's forms hold no shadowed box, and whether the #9600
    /// scan's shadowed boxes hold a bold X is unmeasured. A glyph with
    /// one diagonal (an N, a Z, a 4, a 7) has such a run down one slope only; a V's, an A's or
    /// an M's strokes meet at the top or the bottom, not in the middle; a Y's legs meet above
    /// its stem, so the run on through either is the stem's width; a K's legs meet at its stem,
    /// where a quarter of the way out from the meeting the ink is the stem, upright; an X is a
    /// cross, and goes with the frame as before. Measured on NIST Special Database 2 at 300
    /// dpi: a bold serif typed X, its arms 6 to 11 px thick at 51 to 58 degrees from the row
    /// (typed in a cell taller than wide), runs 36 to 52 px down one diagonal and 23 to 27 down
    /// the other against an inside of 25 to 35 px, so the diagonal alone misses it; the X drawn
    /// off its box, overlapping the left side, 30 and 27 against 31. The probes stand a quarter
    /// of the span out, not a third, so that an X typed smaller than its box (20 to 23 rows in
    /// a 30 row inside on three boxes, its serifs on one stroke) is still sampled on its arms.
    fn crossed(&self, square: &Square) -> bool {
        let rim = square.thick + RAGGED;
        let (w, h) = (square.x1 - square.x0, square.y1 - square.y0);
        let (inner_w, inner_h) = (w.saturating_sub(2 * square.thick), h.saturating_sub(2 * square.thick));
        let cap = w.max(h);
        let rows = square.y0 + rim..square.y1.saturating_sub(rim);
        // How many steps down a slope span the inside.
        let span = |dx: usize, dy: usize| (inner_w / dx).min(inner_h / dy);
        let at = |x: usize, y: usize, k: isize, dx: isize, dy: isize| x.checked_add_signed(k * dx).zip(y.checked_add_signed(k * dy));
        // A pixel on a diagonal stroke inside the rim: the ink runs farther through it along
        // the slope (in steps, each a column or a row or more) than along the row or the column.
        // A pixel on the frame's own stroke, or on a stem flush with it, runs as far along its
        // column as the frame is tall and is no arm. A filled area (a bold sans I filling a
        // tight frame) is not kept by this test: the 1:1 slope through it runs no farther than
        // its longer side, but a 1:2 or 2:1 run through an area H rows tall (the strokes it
        // is flush with counted in) is (H + 1) / 2 pixels on odd H, which the test weighs by
        // the two rows a step, H + 1, past the column run, so the probes read it diagonal; the
        // upright share of the inside's ink keeps it ([`UPRIGHT_CROSS_MAX`], from the fourth
        // review). The arms of a serif X run 30 to
        // 36 px against serifs 10 to 14 px wide and a crossing up to 24 px tall, so the test
        // is the plain one, not [`DIAGONAL_RUN`]'s 3:2, which lost three of the SD2 boxes at
        // their serifs.
        let diagonal = |x: usize, y: usize, dx: isize, dy: isize| {
            square.inner(x, y, rim)
                && self.run_through(x, y, dx, dy, cap) * dx.unsigned_abs().max(dy.unsigned_abs())
                    > self.run_through(x, y, 1, 0, cap).max(self.run_through(x, y, 0, 1, cap))
        };
        let arm = |x: usize, y: usize, sign: isize| {
            ARM_SLOPES.iter().any(|&(dx, dy)| {
                let (span, dx, dy) = (span(dx, dy), dx as isize, sign * dy as isize);
                // The probes stand a quarter of the span out, at least two steps along the
                // slope and more than the ragged margin in pixels along the longer axis:
                // within the margin of the crossing every pixel is the crossing's own, and
                // a probe one step out is the next pixel of whatever stroke the crossing is
                // on. On the reviewer's kit at 150 dpi (9 pt digits in tight frames of 14 to
                // 21 px, insides of 8 to 17 px) the steep slopes span 2 to 5 steps and the
                // quarter 0 to 1, where a digit's curve, an A's leg and the 9 and 6 of a 96
                // passed as arms, their runs going on through the frame's own strokes. A
                // slope whose quarter span is that short is no cross. On the SD2 boxes the
                // quarter is 2 to 8 steps, 6 to 8 px, on every slope, and a typed X standing
                // low in its box, 20 rows of 30, still has its arms there (three steps out on
                // a steep slope was its serif).
                let out = span / 4;
                let on = |k: isize| at(x, y, k, dx, dy).is_some_and(|(x, y)| self.ink(x, y) && diagonal(x, y, dx, dy));
                out >= 2
                    && out * dx.unsigned_abs().max(dy.unsigned_abs()) > RAGGED
                    && self.run_through(x, y, dx, dy, cap) >= span
                    && on(out as isize)
                    && on(-(out as isize))
            })
        };
        // The middle three fifths: the crossing of an X typed low in its box (20 rows of a 30
        // row inside on SD2) lies two thirds of the way down.
        let middle = rows.start + rows.len() / 5..rows.end - rows.len() / 5;
        let crossing = middle
            .flat_map(|y| (square.x0 + rim..square.x1.saturating_sub(rim)).map(move |x| (x, y)))
            .any(|(x, y)| self.ink(x, y) && arm(x, y, 1) && arm(x, y, -1));
        if !crossing {
            return false;
        }
        // A cross is drawn in diagonal strokes; a glyph whose arms pass the probes is not (the
        // review's bold K: its arms meet at a 10 px stem, the slope through the stem runs on
        // into an arm, so the probe in the stem reads as a diagonal stroke, as every local run
        // near the crossing of a bold typed X also does). The inside's ink decides, by the
        // stroke classifier of the glyph test ([`UPRIGHT_CROSS_MAX`]).
        let inside: Vec<(usize, usize)> =
            rows.flat_map(|y| (square.x0 + rim..square.x1.saturating_sub(rim)).map(move |x| (x, y))).filter(|&(x, y)| self.ink(x, y)).collect();
        let (_, upright) = self.strokes(&inside, cap);
        upright * 100 <= inside.len() * UPRIGHT_CROSS_MAX
    }

    /// Whether what stands past row `edge` of a square (above it when `up`, below it
    /// otherwise) is a cross's overhang: the rows from the one next to `edge` outward that are
    /// ink over [`OUTSIDE_INK_MAX`] of the columns `x0..x1`, at least one of them (ink that
    /// starts a row or two out, a rule or a neighbour at that spacing, is no serif joined to
    /// the stroke), at most `reach` + [`RAGGED`] of them, none of them ink `reach` + 1 columns
    /// before `x0` or `reach` columns past `x1` (a rule or a neighbour the square is glued to
    /// runs on), and the row beyond them paper or off the page. `x0..x1` are the sides' outer
    /// edges where they are known (below the bottom), as the paper beside the square and the
    /// erasure's margin are measured from them; above the top the edges are not yet found and
    /// the top run's ends stand in, which may fall short of an edge by the ragged margin, so
    /// the guard there stands that much nearer the frame (from the fourth review).
    fn overhang(&self, edge: usize, up: bool, x0: usize, x1: usize, reach: usize) -> bool {
        let row = |k: usize| if up { edge.checked_sub(k) } else { Some(edge + k).filter(|&r| r < self.h) };
        let mut k = 1;
        while let Some(r) = row(k) {
            if self.ink_along_row(x0, x1, r) * 100 <= (x1 - x0) * OUTSIDE_INK_MAX {
                return k > 1;
            }
            if k > reach + RAGGED || x0.checked_sub(reach + 1).is_some_and(|x| self.ink(x, r)) || self.ink(x1 + reach, r) {
                return false;
            }
            k += 1;
        }
        true
    }

    /// Every checkbox on the page, in the order of the rows their top runs were found on
    /// (a walked-up top may lie a few rows above the one found before it).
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
                // A run that lies mostly inside a found square's padded box (the stroke's
                // lower rows, the bottom stroke, a thick top's row overshooting the corner by
                // a few columns) is one of that square's own rows and is skipped; a run that
                // only touches the margin is a neighbour's top and is tried (CodeRabbit on
                // #9805, two frames three columns apart, the second's top rows reaching into
                // the first's margin). A test on the run's two ends alone let a row that
                // overshot the corner by more than the margin find the same box again, three
                // columns wider. A frame whose top lies on the square's bottom rows, glued
                // under a hairline bottom or a row of paper below it, and offset by less than
                // half its width, is skipped as that bottom's next row: a staircase of
                // hairline frames is traded away, as it was by the test on the same columns.
                // The squares are found top to bottom and each is at most
                // `max_side` tall, so only the last few can reach this row: the scan back
                // stops at the first whose bottom lies above it (CodeRabbit on #9805: a page
                // of thousands of boxes made the scan quadratic). The walk up a thick top
                // puts a square's top at most a stroke and the ragged margin above the run it
                // was found on, so the stop allows that much more, and a row to spare.
                let reaches = |s: &Square| s.y0 + limits.max_side + limits.max_thick + 2 * RAGGED + 1 > y;
                if len < limits.min_side
                    || len > limits.max_side
                    || found.iter().rev().take_while(|s| reaches(s)).any(|s| s.holds_most_of(start, x, y))
                {
                    continue;
                }
                if let Some(square) = self.square_under(start, x, y, limits)
                    && !self.frames_a_glyph(&square, &self.joined(&square))
                {
                    found.push(square);
                }
            }
        }
        found
    }

    /// The checkbox whose top stroke holds the run `x0..x1` on row `y`, if that is what the
    /// run is: a top stroke no thicker than a checkbox's, two sides running down from its ends
    /// as far as it is long (to within [`SQUARE`]), both as thin, a bottom stroke joining them,
    /// paper beyond each of the four and for a while beside it, and paper, or a cross or a
    /// tick, inside. The run is the stroke's top row where the row above it is paper; where
    /// that row is still the stroke, the top is found by walking up through it. A square that
    /// fails one of the tests for what stands outside it, or for the ink inside it, by no more
    /// than a cross drawn over the frame accounts for is a checkbox when it is crossed
    /// ([`Page::crossed`]).
    fn square_under(&self, x0: usize, x1: usize, y: usize, limits: &Limits) -> Option<Square> {
        let len = x1 - x0;
        let cap = limits.max_thick + RAGGED + 1;
        let clear_row = |row: usize| self.ink_along_row(x0, x1, row) * 100 <= len * OUTSIDE_INK_MAX;
        // The stroke's top row. The runs on a stroke's rows are tried top to bottom, so the
        // run is the first whose band of columns at each end reaches a side; on a shadowed
        // checkbox's thick top the corner tapers a column a row and that run lies two or three
        // rows into the stroke (Wilboc85's scan on #9600), so where the rows above the run are
        // ink over [`STROKE_ROW`] of its columns, and run no further than it past the ragged
        // margin, they are the same stroke, and the top is the first of them, at most the
        // thickest stroke plus the ragged margin up. Where the row above is paper or a ragged
        // edge, the run is the top; where it runs on, a rule or a neighbour the box is glued
        // to, the run is the top too, as before, and the test for paper above decides: a rule
        // thicker than the ragged margin fails it, a thinner one lies within the margin and the
        // box is erased with the rule left (CodeRabbit on #9805).
        let stroke_row = |row: usize| {
            self.ink_along_row(x0, x1, row) * 100 >= len * STROKE_ROW
                && !x0.checked_sub(RAGGED + 1).is_some_and(|x| self.ink(x, row))
                && !self.ink(x1 + RAGGED, row)
        };
        let top = y - (1..cap).take_while(|&k| k <= y && stroke_row(y - k)).count();
        // A square that fails a test below within a cross's reach is a checkbox only when a
        // cross is drawn over its frame.
        let mut crossed_only = false;
        // The row above the stroke, past the ragged margin, is paper: the top is the top of
        // the shape, not the widest row of a bowl. Where it is not, the ink may be a typed X's
        // serifs standing above the top (3 rows on an SD2 box, 61 % of the run): an overhang
        // within the cross's reach, with paper beyond it.
        if top > RAGGED && !clear_row(top - RAGGED - 1) {
            if !self.overhang(top, true, x0, x1, limits.reach) {
                return None;
            }
            crossed_only = true;
        }
        // The top stroke's thickness: the median of the ink running down from the top, in the
        // middle three fifths of the run (the corners carry the sides, a cross its arms). A
        // probe that runs to the cap is on no stroke of its own: a cross's arm or the serif
        // joined to it (a typed X's serifs stand under the top over half its width, so the
        // median ran 8 to 11 px on 4 to 5 px strokes of the SD2 boxes) or a glyph hanging from
        // the stroke; it is left out, and a top with no probe short of the cap is thicker than
        // any checkbox's.
        let probes = (x0 + len / 5..x1 - len / 5).map(|x| self.ink_down(x, top, cap)).filter(|&d| d < cap);
        // A walked-to top row is ink over [`STROKE_ROW`] of the run, not all of it, and the
        // probes under two wide serifs are left out, so the probes left may stand on its gaps
        // and read nothing; a thickness of nothing is no stroke.
        let thick = median(probes).filter(|&t| t >= 1)?;
        if thick > limits.max_thick {
            return None;
        }
        // The sides: the ink running down the stroke's columns at each end of the run, from
        // the run's own row, plus the rows walked up to the top. A walked-to top row may lack
        // a fifth of the run at one end (the taper, or a faint corner on a plain square whose
        // first full row lies below it), more than the band of columns probed, so the run,
        // which has ink at both ends, is where the probe starts, as it was before the walk.
        let side_cap = limits.max_side + RAGGED + 1;
        let band = (thick + RAGGED).min(len / 2).max(1);
        let up = y - top;
        let left = self.ink_down_band(x0, x0 + band, y, side_cap.saturating_sub(up)) + up;
        let right = self.ink_down_band(x1 - band, x1, y, side_cap.saturating_sub(up)) + up;
        let side = left.min(right);
        let square = |a: usize, b: usize| a * SQUARE.1 >= b * SQUARE.0 && b * SQUARE.1 >= a * SQUARE.0;
        if side < limits.min_side || side > limits.max_side || !square(side, len) {
            return None;
        }
        // The sides run as far as each other, to within the frame's rim; a typed X's serif
        // hanging below the bottom stroke at one corner (6 rows on an SD2 box) runs one band
        // on, as far as an overhang may run and a crossed square's margin reaches, the reach
        // plus the ragged margin. Ink running on further is no serif the erasure would take
        // (a thin tail under [`OUTSIDE_INK_MAX`] of the run passes the paper test below the
        // bottom unseen, so the overhang test is never asked), and the box is left whole.
        // The sides are measured against each other, not the bottom: a side overrunning the
        // bottom by a ragged corner while the other carries a 10-row tail stands within the
        // slack (8 against 8 at a 30 px word height), the tail's last two rows lead out of
        // the margin, the flood escapes, and the frame and the X go while the tail stands
        // outside the square, as a tick drawn well out of it does. Accepted: no set measured
        // holds a tail under a tenth of the run beside a corner the other side overruns.
        if left.abs_diff(right) > thick + RAGGED {
            if left.abs_diff(right) > (limits.reach + RAGGED).max(thick + RAGGED) {
                return None;
            }
            crossed_only = true;
        }
        // The sides' outer edges, the farthest their ink reaches over the rows between the
        // top and bottom strokes, within the ragged margin either side of the top run's ends:
        // the run overshoots the sides where a cross's arm thickens a corner and falls short
        // where a side's outer column is faint at the corner (on a scanned form the corner is
        // faint through the whole stroke, so the outer column is told by nothing but its place).
        // In each row the edge is reached from the side's own ink under the run's end, column by
        // column outward for at most the ragged margin, never across paper: a stroke a column off
        // the side is a neighbour for the clear test below to judge, where a stroke against the
        // side, no wider than the margin and no taller than the side, is taken for the side's own
        // ragged edge (see the module doc). The sides are the shape's width: the bottom stroke is measured across
        // them, and the paper beside the square from them.
        let between = top + thick + 1..(top + side).saturating_sub(thick + 1);
        let left_edge_on = |row: usize| {
            let start = (x0..=x0 + RAGGED).find(|&x| self.ink(x, row))?;
            Some((start.saturating_sub(RAGGED)..start).rev().take_while(|&x| self.ink(x, row)).last().unwrap_or(start))
        };
        let right_edge_on = |row: usize| {
            let start = (x1.saturating_sub(RAGGED + 1)..x1).rev().find(|&x| self.ink(x, row))?;
            Some((start + 1..start + 1 + RAGGED).take_while(|&x| self.ink(x, row)).last().unwrap_or(start) + 1)
        };
        let left_edge = between.clone().filter_map(left_edge_on).min().unwrap_or(x0);
        let right_edge = between.clone().filter_map(right_edge_on).max().unwrap_or(x1);
        let span = right_edge - left_edge;
        // The sides are strokes, not the edges of a filled area or a letter's bowl: as thin
        // as the top, and the ink between them is paper for the most part. Each side's
        // thickness is the ink running inward along the middle row from that row's own edge,
        // or from the ragged margin outward of it where the edge's reach stopped short of the
        // ink. The widest edge stands outward of the row's own where another row bulges, and
        // probes from there landed on paper and counted nothing (eliets2 on #9600).
        // A typed X drawn off the box's centre joins a side along the middle row: an arm
        // running down the side from its corner serif (6 of 26 rows on an SD2 box whose X
        // stands 8 px right of centre, reading 12 px on a 4 px stroke), or the crossing itself
        // (12 of 25 rows on one 6 px off, 11 px on 6, the rows above reading nothing from an
        // outer edge another row's bulge set a column out). A side that reads thicker than a
        // checkbox's there is a stroke of its own where its median reading over the rows
        // between the top and bottom strokes is thin enough, and the square is a checkbox only
        // when crossed. A label's stem flush against the side and joined to the top stroke is
        // taken into the side's band and reads with it on every row down to its end: where
        // that reaches the middle row, as before, it reaches the median too, and the square is
        // kept with the stem. An arm that runs alongside the side for most of the rows (14 of
        // 27 and 17 of 26 on two SD2 boxes) is past this rule.
        let inset = |x: usize, step: isize| (0..=RAGGED).map(move |k| x.checked_add_signed(step * k as isize)).map(Option::unwrap_or_default);
        let left_thick_on = |row: usize| inset(left_edge_on(row).unwrap_or(left_edge), -1).map(|x| self.ink_right(x, row, cap)).max().unwrap_or(0);
        let right_stroke_on = |row: usize| {
            inset(right_edge_on(row).unwrap_or(right_edge) - 1, 1)
                .map(|x| (0..cap).take_while(|&k| x >= k && self.ink(x - k, row)).count())
                .max()
                .unwrap_or(0)
        };
        let mid = top + side / 2;
        if left_thick_on(mid) > limits.max_thick || right_stroke_on(mid) > limits.max_thick {
            let typical = |thick_on: &dyn Fn(usize) -> usize| median(between.clone().map(thick_on)).unwrap_or(usize::MAX);
            if typical(&left_thick_on) > limits.max_thick || typical(&right_stroke_on) > limits.max_thick {
                return None;
            }
            crossed_only = true;
        }
        // The bottom stroke: a row within the ragged margin of the sides' end that is ink over
        // half its length itself and nearly all the way across once the ragged rows above it
        // fill its corners, which a faint outer column or a cross's arm leaves a pixel short.
        let y1 = top + side;
        let across = |row: usize| (left_edge..right_edge).filter(|&x| (row.saturating_sub(RAGGED)..=row).any(|r| self.ink(x, r))).count();
        let bottom = (y1.saturating_sub(RAGGED + 1)..y1)
            .rev()
            .find(|&row| self.ink_along_row(left_edge, right_edge, row) * 2 >= span && across(row) * 100 >= span * EDGE_COVER)?;
        // Paper below the bottom stroke, past the ragged margin, and beside the sides for
        // `clear` columns: the strokes are the shape's edges, and no letter sits at letter
        // spacing from the square, as the letters of a word sit from a bold capital shaped like
        // one. The paper beside is counted over the rows between the strokes, where a
        // neighbour stands: the top stroke's corner overshoots the side by a column, over
        // every row of a thick stroke (4 of 26 on a shadowed box of Wilboc85's scan, #9600),
        // as a cross's arm does. A column off the page is paper. A typed X's serifs hang below
        // the bottom (6 rows on an SD2 box) and stand past a side on the rows next to the top
        // and bottom strokes (3 to 6 columns over 3 to 4 rows): below, an overhang within the
        // cross's reach, measured from the sides' outer edges as the paper beside and the
        // margin are (measured from the top run's ends, on a scanned frame whose top row fell
        // short of a side by a ragged corner the guard stood two columns in, and a serif ending
        // the reach past the edge, within the margin and the paper test beside, read as a
        // neighbour the box is glued to; from the fourth review). The ink on those rows is
        // counted over the same columns, the sides' span: on the one SD2 box this moved (a
        // Schedule F's typed X three rows above a rule, read as a lone `2` before), the bottom
        // stroke's ragged fringe runs two rows, four specks on the second, a tenth of the span's
        // 40 columns and more than a tenth of the run's 36, so the fringe is now the overhang
        // and ends before the rule, where before the walk went on into the rule and refused the
        // box; the frame and the X go, and the rule, whose ink leads out of the margin, stays
        // whole. Beside, the paper is counted
        // over the rows between, a reach in from each stroke, where a neighbour at letter
        // spacing still stands, and on the serifs' rows from a reach out, so that the ink
        // admitted there is no wider than a serif.
        if bottom + RAGGED + 1 < self.h && !clear_row(bottom + RAGGED + 1) {
            if !self.overhang(bottom, false, left_edge, right_edge, limits.reach) {
                return None;
            }
            crossed_only = true;
        }
        let clear_column = |rows: &std::ops::Range<usize>, x: usize| {
            x >= self.w || rows.clone().filter(|&row| self.ink(x, row)).count() * 100 <= rows.len() * OUTSIDE_INK_MAX
        };
        let clear_beside = |rows: &std::ops::Range<usize>, from: usize| {
            (left_edge.saturating_sub(limits.clear)..left_edge.saturating_sub(from)).all(|x| clear_column(rows, x))
                && (right_edge + from..right_edge + limits.clear).all(|x| clear_column(rows, x))
        };
        if !clear_beside(&between, 0) {
            let middle = between.start + limits.reach..between.end.saturating_sub(limits.reach);
            if middle.is_empty() || !clear_beside(&middle, 0) || !clear_beside(&between, limits.reach) {
                return None;
            }
            crossed_only = true;
        }
        let inside_x = (left_edge + thick + 1, right_edge.saturating_sub(thick + 1));
        let inside_y = (top + thick + 1, bottom.saturating_sub(thick));
        if inside_x.1 <= inside_x.0 || inside_y.1 <= inside_y.0 {
            return None;
        }
        let inside_area = (inside_x.1 - inside_x.0) * (inside_y.1 - inside_y.0);
        let inside_ink: usize = (inside_y.0..inside_y.1).map(|row| self.ink_along_row(inside_x.0, inside_x.1, row)).sum();
        // Mostly paper inside, or, for a crossed square, no more than a bold serif X fills.
        if inside_ink * 100 > inside_area * INSIDE_INK_MAX {
            if inside_ink * 100 > inside_area * INSIDE_INK_CROSSED {
                return None;
            }
            crossed_only = true;
        }
        let square = Square { x0: left_edge, y0: top, x1: right_edge, y1: bottom + 1, thick, margin: thick + RAGGED, crossed: false };
        if !crossed_only {
            return Some(square);
        }
        // The margin reaches as far as an overhang may run, the reach plus the ragged margin
        // ([`Page::overhang`]): a serif hanging past the margin would lead the ink joined to
        // the frame out of it, and the erasure would stop at the frame (from the review).
        self.crossed(&square).then_some(Square { margin: square.margin.max(limits.reach + RAGGED), crossed: true, ..square })
    }

    /// The pixels a checkbox's erasure paints, with the grey each takes: the square's outline
    /// and the ink joined to it (a cross or a tick drawn to the frame, a ragged edge), the
    /// paper in a margin around it (a scan's halo, lighter than ink), and the ink in that
    /// margin that hangs from the outline (the end of a tick) — unless that ink leads out of
    /// the margin, to a tick drawn well out of the square, which keeps every pixel of its own
    /// outside the square: the part inside goes with the frame, since the frame is painted
    /// out whatever hangs from it, and a stub of the tick left inside would be a stray slash
    /// (CodeRabbit on #9805). The ink outside the square is judged by connected piece: a rule
    /// or a label the frame is glued to, leading out of the margin, is kept whole, and a serif
    /// or a tail hanging from the frame elsewhere, which does not lead out, goes with the
    /// frame, as it would with no rule there (CodeRabbit on #10008: one flag for the whole
    /// flood kept the tail with the rule). The margin is the stroke's thickness plus the
    /// ragged margin, or over a crossed square the cross's reach plus it ([`CROSS_REACH`]:
    /// 8 px at a 30 px word height against 5 or 6), so a text line 7 or 8 px above or below a
    /// crossed box has the anti-aliased fringe of its letters, the grey that is not ink,
    /// flattened to paper before recognition; no ink goes with it (accepted, from the fourth
    /// review).
    /// Ink inside the square that does not touch the outline is kept when it stands upright
    /// ([`UPRIGHT_SHARE`]): a letter boxed as a drawing's datum symbol, or a form's keyed
    /// option, is read on its own once its frame is gone; a tick or a typed X that stops short
    /// of the frame is a mark and goes with it.
    fn erasure(&self, square: &Square) -> Vec<(usize, u8)> {
        let paper = self.paper_inside(square);
        let margin = square.margin;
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
        let joined = self.joined(square);
        for &(x, y) in &joined.pixels {
            if square.contains(x, y) || !joined.escaping.contains(&(x, y)) {
                out.push((y * self.w + x, paper));
            }
        }
        let floating: Vec<(usize, usize)> = (square.y0..square.y1)
            .flat_map(|y| (square.x0..square.x1).map(move |x| (x, y)))
            .filter(|&(x, y)| self.ink(x, y) && !joined.seen.contains(&(x, y)))
            .collect();
        let (_, upright) = self.strokes(&floating, (square.x1 - square.x0).max(square.y1 - square.y0));
        if upright * 100 < floating.len() * UPRIGHT_SHARE {
            out.extend(floating.iter().map(|&(x, y)| (y * self.w + x, paper)));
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

    /// Draws `rows` of `#` (ink) and `.` (paper) with their top-left corner at (`x`, `y`).
    fn ascii(img: &mut (Vec<u8>, u32, u32), x: u32, y: u32, rows: &[&str]) {
        for (r, row) in rows.iter().enumerate() {
            for (c, ch) in row.chars().enumerate() {
                if ch == '#' {
                    fill(img, x + c as u32, y + r as u32, 1, 1, 0);
                }
            }
        }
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

    /// A stroke a column of paper away from a side is a neighbour, not the side's ragged edge
    /// (CodeRabbit on #9600): the side's edge is found by following its own ink outward from
    /// the top run, never across paper. Here the stem stands one column off the right side and
    /// is as tall as a label; the square fails the clear-beside test and both stay (at 4a30e8fa6
    /// the window took the stem for the edge and the erasure, seeded on it, took the stem).
    #[test]
    fn a_stem_a_column_off_the_side_is_not_its_edge() {
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 51, 36, 1, 18, 0);
        assert!(erase_squares(&img.0, 200, 100, 1, WORD).is_none(), "the square is no checkbox while a stroke stands a column off its side");
        // Two columns off, the same.
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 52, 36, 1, 18, 0);
        assert!(erase_squares(&img.0, 200, 100, 1, WORD).is_none());
    }

    /// A label whose first stem stands against the square's side with no paper between
    /// (CodeRabbit on #9600, from #9560): a 4 px stem 26 px tall at the side. The square is
    /// left whole with the stem, as the README says: the paper beside a square is the one
    /// test that tells a checkbox from a bold capital shaped like one, which stands at letter
    /// spacing from its neighbours, and a label at no spacing at all looks the same from here.
    #[test]
    fn a_label_stem_against_the_side_leaves_the_square_and_the_label() {
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 50, 32, 4, 26, 0);
        assert!(erase_squares(&img.0, 200, 100, 1, WORD).is_none(), "the square is no checkbox while the label touches it");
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
    fn a_grid_of_checkboxes_is_found_once_each() {
        // 36 boxes on a 50 px pitch: each is found from its top run alone, not again from
        // the stroke's lower rows or the bottom stroke, and the scan back over the found
        // squares stops at the rows above (the bound that keeps the search linear).
        let mut img = page(400, 400, 255);
        for row in 0..6 {
            for col in 0..6 {
                hollow(&mut img, 30 + col * 50, 30 + row * 50, 30, 3);
            }
        }
        let out = erase_squares(&img.0, img.1, img.2, 1, WORD).expect("the grid is erased");
        assert_eq!(out.squares.len(), 36, "each box once");
        assert_eq!(ink_in(&(out.pixels, img.1, img.2), 0, 0, 400, 400), 0, "the grid is gone");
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
        // margin of the stroke, but not touching it; the frame goes, the stem stays. A stem
        // standing on the frame, mid-side and upright, is a glyph the frame was drawn through:
        // that square is no checkbox and is left whole, frame and all.
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        fill(&mut img, 24, 36, 4, 18, 0);
        hollow(&mut img, 120, 30, 30, 3);
        fill(&mut img, 123, 36, 4, 18, 0);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("the first square is found");
        assert_eq!(e.squares.len(), 1);
        let out = (e.pixels, 200, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 72, "the stem a column of paper from the frame is kept");
        assert_eq!(ink_in(&out, 110, 20, 160, 70), ink_in(&img, 110, 20, 160, 70), "the stem on the frame keeps the frame");
    }

    /// A drawing's support number sits in a square frame drawn through the digit's extremes
    /// (#9600): the glyph touches the frame, mid-side and upright, so the square is no checkbox
    /// and is left whole. A cross drawn corner to corner, a tick drawn on a diagonal to the
    /// middle of a side, and a tick whose long arm slants up to the bottom stroke's middle,
    /// are marks: those squares go, marks and all.
    #[test]
    fn a_digit_touching_its_tight_frame_keeps_the_frame() {
        let mut img = page(400, 100, 255);
        // A 7: its bar is the frame's top stroke; its leg runs steeply from the top stroke at
        // two thirds of the side down to the bottom stroke at two fifths, 3 px wide.
        hollow(&mut img, 20, 30, 30, 3);
        for r in 0..24u32 {
            fill(&mut img, 40 - (r * 9 + 12) / 24, 33 + r, 3, 1, 0);
        }
        // A crossed checkbox.
        hollow(&mut img, 120, 30, 30, 3);
        cross(&mut img, 123, 33, 24, 3);
        // A checkbox with a tick drawn from the middle of its left side on a diagonal.
        hollow(&mut img, 220, 30, 30, 3);
        for k in 0..12u32 {
            fill(&mut img, 223 + k, 44 + k, 2, 2, 0);
        }
        // A checkbox with a hand-drawn tick whose vertex meets the bottom stroke in its middle:
        // a short arm down on the diagonal, a long arm 20 rows up at 63°, neither upright nor
        // diagonal, all of it within the frame.
        hollow(&mut img, 320, 30, 30, 3);
        for k in 0..6u32 {
            fill(&mut img, 327 + k, 50 + k, 2, 2, 0);
        }
        for r in 0..20u32 {
            fill(&mut img, 333 + r / 2, 56 - r, 2, 1, 0);
        }
        let e = erase_squares(&img.0, 400, 100, 1, WORD).expect("the three checkboxes are found");
        assert_eq!(e.squares.len(), 3, "{:?}", e.squares);
        assert!(e.squares.iter().all(|s| s.x0 >= 100), "the framed digit is no checkbox: {:?}", e.squares);
        let out = (e.pixels, 400, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), ink_in(&img, 10, 20, 60, 70), "the digit and its frame are left as they are");
        assert_eq!(ink_in(&out, 110, 20, 160, 70), 0, "the crossed checkbox");
        assert_eq!(ink_in(&out, 210, 20, 260, 70), 0, "the ticked checkbox");
        assert_eq!(ink_in(&out, 310, 20, 360, 70), 0, "the checkbox with the slanted tick");
    }

    /// Ink inside a checkbox that stops short of the frame goes with the frame when it is a
    /// mark — a tick (#9600's `Burea` beside a ticked box), a typed X (a filled form field) —
    /// and stays when it stands upright, a letter boxed as a datum symbol.
    #[test]
    fn a_floating_mark_goes_with_its_checkbox_and_a_floating_letter_stays() {
        let mut img = page(300, 100, 255);
        // A tick: a short arm down to the right, a long arm up to the right at 56°, neither
        // reaching the frame.
        hollow(&mut img, 20, 30, 30, 3);
        for k in 0..7u32 {
            fill(&mut img, 27 + k, 47 + k, 2, 2, 0);
        }
        for k in 0..17u32 {
            fill(&mut img, 33 + (k * 11 + 8) / 16, 53 - k, 2, 1, 0);
        }
        // A typed X, two pixels short of the frame at every corner.
        hollow(&mut img, 120, 30, 30, 3);
        for k in 0..19u32 {
            fill(&mut img, 125 + k, 35 + k, 2, 2, 0);
            fill(&mut img, 144 - k, 35 + k, 2, 2, 0);
        }
        // A letter's stem, centred.
        hollow(&mut img, 220, 30, 30, 3);
        fill(&mut img, 233, 36, 4, 18, 0);
        let e = erase_squares(&img.0, 300, 100, 1, WORD).expect("the squares are found");
        assert_eq!(e.squares.len(), 3, "{:?}", e.squares);
        let out = (e.pixels, 300, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 0, "the tick goes with its box");
        assert_eq!(ink_in(&out, 110, 20, 160, 70), 0, "the typed X goes with its box");
        assert_eq!(ink_in(&out, 210, 20, 260, 70), 72, "the stem is kept");
    }

    /// A cross's arms thicken the frame's corners on a scan, so every row of the top stroke
    /// overshoots the sides by a pixel; the paper wanted beside a checkbox is counted from the
    /// sides, not from the run's ends, or a crossed box a millimetre before its label is not
    /// found and reads glued to it (#9600's `XDivision`).
    #[test]
    fn a_crossed_box_with_bulging_corners_is_found_beside_its_label() {
        let mut img = page(200, 100, 255);
        hollow(&mut img, 20, 30, 30, 3);
        cross(&mut img, 23, 33, 24, 3);
        fill(&mut img, 19, 30, 1, 3, 0);
        fill(&mut img, 50, 30, 1, 3, 0);
        // The label's first stem, `clear` (8 px) of paper from the right side.
        fill(&mut img, 58, 32, 4, 26, 0);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("the checkbox is found");
        assert_eq!(e.squares.len(), 1);
        let out = (e.pixels, 200, 100);
        assert_eq!(ink_in(&out, 10, 20, 56, 70), 0, "the checkbox and its cross");
        assert_eq!(ink_in(&out, 56, 20, 70, 70), 104, "the label's stem");
    }

    /// A side's thickness is measured on the middle row from that row's own edge (eliets2 on
    /// #9600): the widest edge over all rows stands outward of it where another row bulges on
    /// a scan, and probes stepping outward from there landed on paper and counted nothing, so
    /// a hollow shape with sides too thick passed for a checkbox once a side had a ragged pixel.
    /// The sides are a pixel over the limit, so they lie within the frame's rim (`thick` +
    /// [`RAGGED`]) and the thickness check alone must tell them (a thicker side is deep ink,
    /// which `frames_a_glyph` rejects on its own, unless it is a shadow band on the right or
    /// the bottom, `Page::shadows`); the fixture is drawn beside 12 px words to keep it small,
    /// a 10 to 24 px box with a 3 px stroke.
    #[test]
    fn thick_sides_are_told_from_a_ragged_edge() {
        // A 20 px hollow shape, 3 px top and bottom, 4 px sides: no checkbox, with straight
        // sides and with a pixel bulging out of each side on a row of its own.
        let word = 12.0;
        let mut img = page(60, 60, 255);
        fill(&mut img, 20, 20, 20, 3, 0);
        fill(&mut img, 20, 37, 20, 3, 0);
        fill(&mut img, 20, 20, 4, 20, 0);
        fill(&mut img, 36, 20, 4, 20, 0);
        assert!(erase_squares(&img.0, 60, 60, 1, word).is_none(), "straight thick sides");
        fill(&mut img, 19, 26, 1, 1, 0);
        fill(&mut img, 40, 34, 1, 1, 0);
        assert!(erase_squares(&img.0, 60, 60, 1, word).is_none(), "thick sides with a ragged pixel each");
        // A checkbox with the same ragged pixels is still erased, the pixels with it.
        let mut img = page(60, 60, 255);
        hollow(&mut img, 20, 20, 20, 2);
        fill(&mut img, 19, 26, 1, 1, 0);
        fill(&mut img, 40, 34, 1, 1, 0);
        let out = erased(&img, word).expect("the ragged checkbox is erased");
        assert_eq!(ink_in(&out, 10, 10, 50, 50), 0);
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

    /// A shadowed checkbox glyph, a thick top and right edge over a thin left and bottom
    /// (Wilboc85's CERFA scan on #9600, 27 px boxes at 300 dpi with a 4 to 5 px top and right
    /// and a 2 to 3 px left and bottom): the top-left corner tapers a column a row, so the
    /// runs on the stroke's first rows stop short of the left side, the first run whose end
    /// reaches it lies three rows into the top stroke, and the rows above it are the stroke,
    /// not paper; the top is found by walking up through them. The
    /// top stroke also overshoots the right side by a column on every one of its rows, as
    /// one box's did, which is no neighbour at letter spacing: the paper beside the square is
    /// counted over the rows between the strokes. At 46bc21b21 the runs on the stroke's first
    /// rows missed the left side and the later ones failed the test for paper above them, so
    /// the box was left and read as a letter.
    #[test]
    fn a_shadowed_box_with_a_tapered_thick_top_is_found_from_the_strokes_top() {
        let mut img = page(200, 100, 255);
        // A 30 px box at (20, 30): left and bottom 2 px, right 5 px, top 5 px starting four
        // columns in on its first row and reaching the left side on its last, and reaching a
        // column past the right side on every row.
        fill(&mut img, 20, 30, 2, 30, 0);
        fill(&mut img, 20, 58, 30, 2, 0);
        fill(&mut img, 45, 30, 5, 30, 0);
        for (k, start) in [24u32, 23, 22, 21, 20].into_iter().enumerate() {
            fill(&mut img, start, 30 + k as u32, 51 - start, 1, 0);
        }
        // The label's first stem, `clear` (8 px) of paper from the right side.
        fill(&mut img, 58, 32, 4, 26, 0);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("the shadowed box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 50, y1: 60, thick: 5, margin: 7, crossed: false }]);
        let out = (e.pixels, 200, 100);
        assert_eq!(ink_in(&out, 10, 20, 56, 70), 0, "the box, its thick top and right edge and the taper");
        assert_eq!(ink_in(&out, 56, 20, 70, 70), 104, "the label's stem");
    }

    /// A side thicker than the frame's rim (the stroke the top measures plus the ragged
    /// margin) is deep upright ink meeting the side along its whole length, which the glyph
    /// rule took for a digit's stem (one box of Wilboc85's scan on #9600: a 5 px right edge
    /// over a top measured at 2 px, 16 deep pixels down all 16 rows of the side's inner
    /// length). A band of the same depth from corner to corner, with the side solid at both
    /// corners, is the side's own thickening and goes with the frame; a stem that a bar leaves
    /// is a glyph still, and that square is left whole. At 46bc21b21 both squares were left.
    #[test]
    fn a_sides_shadow_thicker_than_the_rim_goes_with_the_frame() {
        let mut img = page(300, 100, 255);
        // A 30 px box with a 2 px top, left and bottom and a 6 px right side (rim 4).
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 44, 30, 6, 30, 0);
        // The same, with a 4 px bar from the right side into the square at mid-height.
        hollow(&mut img, 120, 30, 30, 2);
        fill(&mut img, 144, 30, 6, 30, 0);
        fill(&mut img, 132, 43, 12, 4, 0);
        let e = erase_squares(&img.0, 300, 100, 1, WORD).expect("the shadowed box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 50, y1: 60, thick: 2, margin: 4, crossed: false }], "{:?}", e.squares);
        let out = (e.pixels, 300, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 0, "the box and its shadow");
        assert_eq!(ink_in(&out, 110, 20, 160, 70), ink_in(&img, 110, 20, 160, 70), "the framed glyph is left as it is");
    }

    /// A bold L in a tight frame, its stem flush with the left side and its bar flush with the
    /// bottom, both a pixel deeper than the rim: the bottom's band begins past the left
    /// stroke, at x = 22, so it is deep over three of the stem's five columns (22, 23, 24),
    /// one more than the two ragged start columns may be, and deeper there than the band's
    /// depth plus the ragged margin, so the band is not uniform, the bar is deep ink and the
    /// square is kept, as it was at 46bc21b21. With a corner exception at both ends
    /// of a band, the stem's columns excused the bar's band and the bar's rows the stem's, and
    /// the glyph went with the frame; a stem as wide as the rim is the case below.
    #[test]
    fn a_bold_l_flush_with_the_left_side_and_the_bottom_is_kept() {
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 20, 30, 5, 30, 0);
        fill(&mut img, 20, 55, 30, 5, 0);
        assert!(erase_squares(&img.0, 100, 100, 1, WORD).is_none(), "the framed L is a glyph");
    }

    /// A bold stem flush with a side and as tall as the inside, a pixel deeper than the rim.
    /// Flush with the left side it is a glyph and the square is kept: the left side carries no
    /// shadow. Flush with the right side it is the shadowed box's own shape, a right edge
    /// thicker than the rim from corner to corner, and goes with the frame: the accepted
    /// exposure (`Page::shadows`), where 46bc21b21 kept it as a glyph.
    #[test]
    fn a_bold_stem_flush_with_the_left_side_is_a_glyph_and_flush_with_the_right_a_shadow() {
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 20, 30, 5, 30, 0);
        assert!(erase_squares(&img.0, 100, 100, 1, WORD).is_none(), "the stem flush left is a glyph");
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 45, 30, 5, 30, 0);
        let out = erased(&img, WORD).expect("the stem flush right is the frame's shadow");
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 0);
    }

    /// A bold stem flush with the right side that stops two rows short of each corner, 22 of
    /// the 26 inner rows: the band's end rows are bare, so it is not the frame's shadow but a
    /// glyph, and the box is kept (CodeRabbit on #9805), where the full-height stem above
    /// goes with the frame.
    #[test]
    fn a_stem_that_stops_short_of_the_corners_is_a_glyph() {
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 45, 34, 5, 22, 0);
        assert!(erase_squares(&img.0, 100, 100, 1, WORD).is_none(), "the short stem is a glyph");
    }

    /// A plain 2 px square whose top row lacks its left five columns at a faint corner: the
    /// first run long enough lies on the second row, and the row above it is 83 % ink over
    /// the run and runs no further, so the walk takes it for the top. The sides are probed
    /// from the run's own row, which has ink at both ends, plus the rows walked: probed from
    /// the walked-to row, the band of columns under the run's left end (`thick` + `RAGGED`,
    /// 4 px) found paper there and the box was missed, where 46bc21b21 found it.
    #[test]
    fn a_box_whose_top_row_is_short_at_a_corner_is_found_from_the_run_below() {
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 20, 30, 5, 1, 255);
        let e = erase_squares(&img.0, 100, 100, 1, WORD).expect("the faint-cornered box is a checkbox");
        assert_eq!(e.squares.len(), 1);
        assert_eq!(ink_in(&(e.pixels, 100, 100), 10, 20, 60, 70), 0, "the box, its short top row included");
    }

    /// A bold L whose stem is as wide as the rim (the top's 2 px and the ragged margin), its
    /// bar flush with the bottom: the bottom's band is deep on its first two columns only,
    /// the stem's, which the allowance for a band's ragged end rows covered at any depth, so
    /// the band passed as the bottom's shadow, the bar's deep row was taken out with it, and
    /// the box went with the letter (eliets2 and CodeRabbit on #9805). A row at the band's
    /// start may be thinner than the band, not deeper than it by more than the ragged margin,
    /// so the stem's columns fail the band, the bar is deep ink and the square is kept. The
    /// far end still takes the other side's shadow at any depth, so the mirrored L, its stem
    /// flush with the right side and its bar flush with the bottom, goes with the frame: the
    /// accepted exposure, the shadowed box's own shape.
    #[test]
    fn a_bold_l_with_a_rim_wide_stem_is_kept() {
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 30, 30, 2);
        fill(&mut img, 20, 30, 4, 30, 0);
        fill(&mut img, 20, 55, 30, 5, 0);
        assert!(erase_squares(&img.0, 100, 100, 1, WORD).is_none(), "the framed L is a glyph");
    }

    /// Two 20 px frames three columns apart beside 12 px words, the second's top two rows
    /// reaching two columns past the first frame, one of them in its margin: the second's top
    /// runs start inside the first square's padded box and were skipped as the first's own
    /// lower rows, so only one frame was found (CodeRabbit on #9805). A run is a square's own
    /// row only when most of it lies in the square; this one overlaps by one column of 22 and
    /// is a neighbour's top.
    #[test]
    fn a_frame_whose_top_reaches_into_a_neighbours_margin_is_found_too() {
        let word = 12.0;
        let mut img = page(100, 60, 255);
        hollow(&mut img, 20, 20, 20, 2);
        hollow(&mut img, 43, 20, 20, 2);
        fill(&mut img, 41, 20, 2, 2, 0);
        let e = erase_squares(&img.0, 100, 60, 1, word).expect("both frames are checkboxes");
        assert_eq!(e.squares.len(), 2, "{:?}", e.squares);
        assert_eq!(ink_in(&(e.pixels, 100, 60), 10, 10, 70, 50), 0, "both frames and the overlap");
    }

    /// The tapered-top fixture with a 3 px right side and the top stroke's last row running
    /// three columns past it, to x = 52: the box is found from the row above as before, and
    /// that row's run, which ends one column outside the square's padded box, is one of its
    /// own stroke rows, since 32 of its 33 columns lie inside, and is skipped. A test on the
    /// run's two ends alone tried it again, walked up to the same top, took the run's end for
    /// the right edge where the rows between the strokes showed no ink out there, and pushed
    /// the same box a second time, three columns wider (a review of #9805). Two things hid
    /// that on the fixture as drawn: the 5 px right side put a column
    /// of deep ink inside the wider box's rim, which the glyph test rejected, and the label
    /// at letter spacing fell within the wider box's clearance; a side thinner than that rim
    /// allows and a label further off, or none, let it through.
    #[test]
    fn a_thick_tops_row_overshooting_the_square_is_not_a_second_square() {
        let mut img = page(200, 100, 255);
        fill(&mut img, 20, 30, 2, 30, 0);
        fill(&mut img, 20, 58, 30, 2, 0);
        fill(&mut img, 47, 30, 3, 30, 0);
        for (k, start) in [24u32, 23, 22, 21].into_iter().enumerate() {
            fill(&mut img, start, 30 + k as u32, 51 - start, 1, 0);
        }
        fill(&mut img, 20, 34, 33, 1, 0);
        fill(&mut img, 66, 32, 4, 26, 0);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("the shadowed box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 50, y1: 60, thick: 5, margin: 7, crossed: false }], "{:?}", e.squares);
        let out = (e.pixels, 200, 100);
        assert_eq!(ink_in(&out, 10, 20, 60, 70), 0, "the box and the overshooting row");
        assert_eq!(ink_in(&out, 60, 20, 80, 70), 104, "the label's stem");
    }

    /// A tick drawn well out of the square, from inside the frame across its corner and on
    /// past the margin: the frame goes, and with it the tick's pixels inside the square, while
    /// every pixel outside the square is kept (CodeRabbit on #9805 asked for the inside piece
    /// to stay; it would be a stray slash in an erased box, so the cut at the frame is the
    /// behaviour pinned here).
    #[test]
    fn a_tick_that_escapes_the_margin_keeps_its_pixels_outside_the_square() {
        let mut img = page(100, 100, 255);
        hollow(&mut img, 20, 40, 30, 3);
        for x in 43..=60u32 {
            fill(&mut img, x, 90 - x, 1, 1, 0);
        }
        let e = erase_squares(&img.0, 100, 100, 1, WORD).expect("the square is found");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 40, x1: 50, y1: 70, thick: 3, margin: 5, crossed: false }]);
        let out = (e.pixels, 100, 100);
        assert_eq!(ink_in(&out, 10, 35, 50, 75), 0, "the frame and the tick inside it");
        assert!((50..=60).all(|x| ink_in(&out, x, 90 - x, x + 1, 91 - x) == 1), "the tick outside the square");
    }

    /// A checkbox glued under a one-row rule: the rule stops the walk, so the run is the
    /// top, and the test for paper above it, past the ragged margin, reads paper over the
    /// rule, so the box is erased and the rule, which leads out of the margin, is left whole
    /// (CodeRabbit on #9805 asked for the box to be rejected; the rule is not the box's ink,
    /// and the three-row rule below is rejected by the paper test as before).
    #[test]
    fn a_box_glued_under_a_thin_rule_is_erased_and_the_rule_left() {
        let mut img = page(200, 100, 255);
        fill(&mut img, 0, 39, 200, 1, 0);
        hollow(&mut img, 20, 40, 30, 3);
        let e = erase_squares(&img.0, 200, 100, 1, WORD).expect("the box under the thin rule is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 40, x1: 50, y1: 70, thick: 3, margin: 5, crossed: false }]);
        let out = (e.pixels, 200, 100);
        assert_eq!(ink_in(&out, 10, 40, 60, 80), 0, "the box");
        assert_eq!(ink_in(&out, 0, 39, 200, 40), 200, "the rule is left whole");
    }

    /// A checkbox glued under a horizontal rule: the rule's rows are ink over the whole top
    /// run, and walking up through them would take the rule for the box's top (a 6 px stroke
    /// within the limit), after which the flood escapes along the rule and the box and a
    /// stretch of the rule are painted out. A row that runs on past the run beyond the ragged
    /// margin is not the stroke, so the run is the top, the rule is the ink above it, and the
    /// box is left as it was at 46bc21b21.
    #[test]
    fn a_box_glued_under_a_rule_is_left_as_before() {
        let mut img = page(200, 100, 255);
        fill(&mut img, 0, 37, 200, 3, 0);
        hollow(&mut img, 20, 40, 30, 3);
        assert!(erase_squares(&img.0, 200, 100, 1, WORD).is_none(), "the box under the rule is left");
    }

    /// A typed serif X filling the rectangle `w` × `h` at (`x`, `y`): a serif `serif` wide and
    /// tall at each corner, and two arms `arm` wide from corner to corner.
    fn typed_x(img: &mut (Vec<u8>, u32, u32), x: u32, y: u32, w: u32, h: u32, arm: u32, serif: (u32, u32)) {
        let (serif_w, serif_h) = serif;
        for (sx, sy) in [(x, y), (x + w - serif_w, y), (x, y + h - serif_h), (x + w - serif_w, y + h - serif_h)] {
            fill(img, sx, sy, serif_w, serif_h, 0);
        }
        for r in 0..h {
            let run = (r * (w - arm)) / (h - 1);
            fill(img, x + run, y + r, arm, 1, 0);
            fill(img, x + w - arm - run, y + r, arm, 1, 0);
        }
    }

    /// A typed X whose serifs stand on the frame (NIST Special Database 2, IRS forms typed at
    /// 300 dpi: 34 to 45 px boxes with 4 to 6 px strokes, the X's serifs 10 to 14 px wide over
    /// 3 to 6 rows flush under the top stroke and over the bottom one, its arms 6 to 11 px
    /// thick, filling 49 to 63 % of the inside). Drawn at the fixtures' scale: a 36 px box with
    /// a 4 px stroke, a 26 × 30 X with 8 × 3 serifs and 8 px arms, 54 % of the inside. The
    /// probes under the serifs run down the arms to the cap and are left out, so the top reads
    /// 4 px (at d37af3b8b they were counted and the top read 11 px, over the limit); the inside
    /// is over [`INSIDE_INK_MAX`] but under [`INSIDE_INK_CROSSED`] (at 50 the box would be no
    /// checkbox), and the X is a cross (`Page::crossed`), so the square goes, X and all, and the
    /// label at letter spacing stays.
    #[test]
    fn a_typed_serif_x_flush_with_the_frame_goes_with_it() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 8, (8, 3));
        // The label's first stem, `clear` (8 px) of paper from the right side.
        fill(&mut img, 64, 32, 4, 26, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 56, y1: 66, thick: 4, margin: 8, crossed: true }], "{:?}", e.squares);
        let out = (e.pixels, 120, 100);
        assert_eq!(ink_in(&out, 10, 20, 62, 76), 0, "the box and the X");
        assert_eq!(ink_in(&out, 62, 20, 70, 76), 104, "the label's stem");
    }

    /// The same X with 7 px arms fills 49 % of the inside, under [`INSIDE_INK_MAX`], so the
    /// square passes every test of `square_under` as a plain checkbox and the X reaches
    /// [`Page::frames_a_glyph`], whose shares read a serif X as a glyph (36 to 40 % upright on
    /// SD2); there the cross test leaves it to the eraser.
    #[test]
    fn a_thin_typed_x_flush_with_the_frame_goes_with_it() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 7, (8, 3));
        fill(&mut img, 64, 32, 4, 26, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 56, y1: 66, thick: 4, margin: 6, crossed: false }], "{:?}", e.squares);
        let out = (e.pixels, 120, 100);
        assert_eq!(ink_in(&out, 10, 20, 62, 76), 0, "the box and the X");
        assert_eq!(ink_in(&out, 62, 20, 70, 76), 104, "the label's stem");
    }

    /// A typed X drawn a little off its box (SD2: serifs 3 rows above the top stroke over 61 %
    /// of its run on one box, 6 rows below the bottom at one corner on another, 3 to 6 columns
    /// past a side over 3 to 4 rows on others; all within [`CROSS_REACH`] of the frame, 6 px at
    /// this scale). The row above the top is not paper, one side runs 6 rows longer than the
    /// other, the row below the bottom is not paper and the paper beside the left side is
    /// broken on the serif's rows: each by an overhang within the reach, so the square is a
    /// checkbox once the X is found to be a cross, and the erasure reaches the serifs. At
    /// d37af3b8b the ink above the top ended it.
    #[test]
    fn a_typed_x_reaching_past_the_frame_goes_with_it() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 3);
        // The X, 26 × 30 with 7 px arms, seven rows above and three columns left of the flush
        // fixture's, so its top serifs stand 3 rows above the top stroke and its bottom
        // serifs end 6 rows above the bottom stroke; its top-left serif runs 6 columns past
        // the left side; its bottom-right serif hangs 6 rows below the bottom.
        typed_x(&mut img, 22, 27, 26, 30, 7, (8, 3));
        fill(&mut img, 14, 33, 8, 4, 0);
        fill(&mut img, 44, 66, 8, 6, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box is a checkbox");
        assert_eq!(e.squares.len(), 1, "{:?}", e.squares);
        let s = e.squares[0];
        // The left edge reads two columns into the serif on its rows, the ragged margin's
        // reach from the side's own ink; the margin is the reach plus the ragged margin.
        assert_eq!((s.x0, s.x1, s.y0, s.y1, s.thick, s.margin), (18, 56, 30, 66, 3, 8), "{s:?}");
        assert_eq!(ink_in(&(e.pixels, 120, 100), 5, 15, 70, 85), 0, "the box, the X and every serif past the frame");
    }

    /// A serif hanging as far as the overhang admits, the reach plus the ragged margin (8 rows
    /// at this scale): the margin reaches as far, so the ink joined to the frame stays within
    /// it and the erasure takes the whole serif. At 46c5fb67a the margin was the reach alone,
    /// the flood out of it set the ink aside as a mark of its own, and the serif's 8 × 8 px
    /// stayed on the page for the recogniser (from the review). One row more is a rule or a
    /// neighbour the box is glued to.
    #[test]
    fn a_serif_hanging_the_whole_overhang_is_erased() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 3);
        typed_x(&mut img, 22, 27, 26, 30, 7, (8, 3));
        fill(&mut img, 14, 33, 8, 4, 0);
        fill(&mut img, 44, 66, 8, 8, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box is a checkbox");
        assert_eq!(e.squares.len(), 1, "{:?}", e.squares);
        assert_eq!(ink_in(&(e.pixels, 120, 100), 5, 15, 70, 85), 0, "the box, the X and the serif hanging 8 rows");
        fill(&mut img, 44, 74, 8, 1, 0);
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "a serif past the overhang");
    }

    /// The overhang below the bottom is measured from the sides' outer edges, as the paper
    /// beside the square and the erasure's margin are, not from the top run's ends: on a
    /// scanned frame whose top row falls short of its right side by two columns (the corner
    /// faint through the stroke), a serif hanging below the bottom and ending five columns
    /// past the right edge, one short of the reach, stands within the margin and the paper
    /// test beside, and goes with the frame. At e55e3f676 the guard stood at the run's end
    /// plus the reach, on the serif's last column, two columns nearer the frame than the
    /// edge's guard, and read the serif as a neighbour the box is glued to, so the box was
    /// kept whole, where the same serif at the left side, whose edge the run met, went with
    /// the frame (from the fourth review).
    #[test]
    fn a_serif_past_a_side_the_top_run_falls_short_of_goes_with_the_frame() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 4);
        // The top stroke's rows stop two columns short of the right side's outer edge at 56.
        fill(&mut img, 54, 30, 2, 4, 255);
        typed_x(&mut img, 25, 34, 26, 30, 8, (8, 3));
        // The bottom-right serif, four rows below the bottom, from inside the frame to column
        // 60, five past the right edge.
        fill(&mut img, 44, 66, 17, 4, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 56, y1: 66, thick: 4, margin: 8, crossed: true }], "{:?}", e.squares);
        assert_eq!(ink_in(&(e.pixels, 120, 100), 10, 20, 70, 80), 0, "the box, the X and the serif past the side");
    }

    /// A thin tail running down from a crossed box's corner (3 px, under [`OUTSIDE_INK_MAX`] of
    /// the run, so the paper test below the bottom passes and the overhang test is never
    /// asked) makes that side run past the other. As far as the margin reaches, the reach plus
    /// the ragged margin (8 rows here), the tail goes with the box; 10 rows is past the margin,
    /// and the box is left whole, tail, X and all. At b0fef8740 a side could run past the other
    /// by the reach more than the frame's rim (12 rows on this 4 px frame), so the 10-row tail
    /// made a crossed square whose joined ink escaped the margin, and the erasure took the box
    /// and the X and left the tail standing (from the third review).
    #[test]
    fn a_tail_past_the_margin_leaves_a_crossed_box_whole() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 8, (8, 3));
        fill(&mut img, 64, 32, 4, 26, 0);
        fill(&mut img, 20, 66, 3, 8, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box is a checkbox");
        assert_eq!(e.squares.len(), 1, "{:?}", e.squares);
        let out = (e.pixels, 120, 100);
        assert_eq!(ink_in(&out, 10, 20, 62, 90), 0, "the box, the X and the tail of 8 rows");
        assert_eq!(ink_in(&out, 62, 20, 70, 76), 104, "the label's stem");
        fill(&mut img, 20, 74, 3, 2, 0);
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "a tail of 10 rows leaves the box whole");
    }

    /// The tail fixture under a one-row rule glued to the top stroke (CodeRabbit on #10008):
    /// the rule stops the walk up, the paper test above reads paper over it, and the box is
    /// the crossed square it was. The rule leads out of the margin and is kept whole; the
    /// 8-row tail under the left corner does not, and goes with the frame as it does with no
    /// rule there. At 231afc7b4 one flag for the whole flood kept the tail's 24 pixels with
    /// the rule.
    #[test]
    fn a_rule_that_escapes_keeps_only_its_own_ink_outside_a_crossed_box() {
        let mut img = page(120, 100, 255);
        fill(&mut img, 0, 29, 120, 1, 0);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 8, (8, 3));
        fill(&mut img, 64, 32, 4, 26, 0);
        fill(&mut img, 20, 66, 3, 8, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box under the rule is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 56, y1: 66, thick: 4, margin: 8, crossed: true }], "{:?}", e.squares);
        let out = (e.pixels, 120, 100);
        assert_eq!(ink_in(&out, 10, 30, 62, 90), 0, "the box, the X and the tail of 8 rows");
        assert_eq!(ink_in(&out, 0, 29, 120, 30), 120, "the rule is left whole");
        assert_eq!(ink_in(&out, 62, 30, 70, 76), 104, "the label's stem");
    }

    /// A typed X joins a side on the middle rows: on SD2 an X typed low in its box stood its
    /// top-right serif against the right side over 6 of the 26 rows between the strokes, the
    /// middle row among them, so the side read 12 px there on a 4 px stroke; the crossing of an
    /// X 6 px right of centre ran into the side over 12 of 25 rows, 11 px on 6. The side's own
    /// thickness is its median reading over the rows between. Here a 38 px box with a 5 px
    /// stroke holds a 26 × 20 X with 7 px arms and 10 × 6 serifs, its top serifs on the middle
    /// rows and the right one against the side, its bottom serifs on the bottom stroke; at
    /// d37af3b8b the middle row's reading ended it.
    #[test]
    fn a_typed_x_joining_a_side_on_the_middle_rows_goes_with_it() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 38, 5);
        typed_x(&mut img, 32, 44, 26, 20, 7, (10, 6));
        fill(&mut img, 66, 32, 4, 30, 0);
        let e = erase_squares(&img.0, 120, 100, 1, WORD).expect("the crossed box is a checkbox");
        assert_eq!(e.squares, vec![Square { x0: 20, y0: 30, x1: 58, y1: 68, thick: 5, margin: 8, crossed: true }], "{:?}", e.squares);
        let out = (e.pixels, 120, 100);
        assert_eq!(ink_in(&out, 10, 20, 64, 78), 0, "the box and the X");
        assert_eq!(ink_in(&out, 64, 20, 72, 78), 120, "the label's stem");
    }

    /// The allowances for a cross are allowances for a cross only: a glyph flush against a
    /// crossed square (a label's stem at no spacing at all) still leaves both, as the README
    /// says, and a crossed square glued under a rule is left as before. As at d37af3b8b. The
    /// stem is 5 px on a 4 px stroke: a stem that joins the top stroke is taken into the side's
    /// band, and one no thicker than a checkbox's stroke with the side ([`MAX_THICK`], 8 px
    /// here) has passed for the side's own thickening since the thickness test was written.
    #[test]
    fn a_glyph_flush_against_a_crossed_square_leaves_both() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 7, (8, 3));
        fill(&mut img, 56, 32, 5, 26, 0);
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the stem against the side keeps the square");
        // The stem joined to the top stroke and ending past the middle row: taken into the
        // side's band, it reads with the side over most of the rows between the strokes.
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 7, (8, 3));
        fill(&mut img, 56, 32, 5, 20, 0);
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the stem down to past the middle keeps the square");
        let mut img = page(120, 100, 255);
        fill(&mut img, 0, 27, 120, 3, 0);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 7, (8, 3));
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the rule above the square keeps it");
        // A rule two rows above the top (from the review): the row the paper test looks at is
        // ink, but the rows next to the top are paper, so it is no serif joined to the stroke.
        let mut img = page(120, 100, 255);
        fill(&mut img, 0, 26, 120, 2, 0);
        hollow(&mut img, 20, 30, 36, 4);
        typed_x(&mut img, 25, 34, 26, 30, 7, (8, 3));
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the rule two rows above the square keeps it");
    }

    /// The reviewer's kit at 150 dpi, pixel for pixel from the page at the engine's threshold:
    /// a 9 pt 3 in a tight 14 px frame (an inside of 8 px) and a 9 pt 96 in a tight 21 px frame
    /// (17 px), beside 16 px words. On the steep slopes the span is 2 to 5 steps and a probe a
    /// quarter of it out was the next pixel, where the digits' curves passed as two arms, their
    /// runs going on through the frame's own strokes, and the frame went with the digits (the
    /// kit then read the row as one word; its tight-framed A went the same way). The probes
    /// stand at least two steps and more than the ragged margin out, and a slope whose quarter
    /// span is shorter is no cross, so the frames are kept with their digits as at d37af3b8b.
    #[test]
    fn a_small_tight_frame_around_a_curved_glyph_is_kept() {
        let mut img = page(60, 50, 255);
        ascii(
            &mut img,
            20,
            15,
            &[
                "##############",
                "##############",
                "#..###.####..#",
                "#..##....##..#",
                "#........##..#",
                "#........##..#",
                "#......###...#",
                "#.....###....#",
                "#.......###..#",
                "#........##..#",
                "#..#.....##..#",
                "#..##....##..#",
                "#..###..###..#",
                "#..#########.#",
                "##############",
            ],
        );
        assert!(erase_squares(&img.0, 60, 50, 1, 16.23).is_none(), "the framed 3 is a glyph");
        let mut img = page(60, 50, 255);
        ascii(
            &mut img,
            18,
            14,
            &[
                ".###################.",
                "#####################",
                "##.................##",
                "##.................##",
                "########......#######",
                "#####.###...###..####",
                "####...###..##.....##",
                "###.....##..##.....##",
                "###.....##.###.###.##",
                "####....##.##########",
                "####...###.###....###",
                "##########.###....###",
                "##......##..##....###",
                "##......##..##....###",
                "###....##...##....###",
                "########.....########",
                "##.####.......####.##",
                "##.................##",
                "##.................##",
                "#####################",
                ".###################.",
            ],
        );
        assert!(erase_squares(&img.0, 60, 50, 1, 16.23).is_none(), "the framed 96 is a glyph");
    }

    /// Diagonals in a tight frame that are not a cross: an N, one diagonal between two stems a
    /// column off the sides, and a K, two arms meeting at its stem, each running from the
    /// stem to a corner on a slope of three columns to two rows, so that a run through the
    /// meeting spans the inside once it goes on through the stem. Neither is a cross: the N
    /// has a run down one slope only, and a quarter of a span out from the K's meeting the ink
    /// is its stem, upright. The same K with its stem flush with the left side (from the
    /// review: the probe lands on the side, which runs as far along its slope as the frame is
    /// tall), a bold K whose 10 px stem is what the probe lands in (its inside mostly upright
    /// ink), are no crosses either, nor is a bold sans I filling 62 % of a tight frame (its
    /// arm probes pass: a 1:2 run through a bar of odd height flush with the strokes weighs a
    /// pixel more than the column run through them; its inside is all upright ink; the next
    /// test). All are kept as glyphs, as at d37af3b8b.
    #[test]
    fn a_glyph_with_diagonals_in_its_tight_frame_is_kept() {
        // The N in a 44 px box with a 3 px stroke: 5 px stems at x 25 and 54, the diagonal
        // 5 px wide from the left stem's top to the right stem's bottom.
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 44, 3);
        fill(&mut img, 25, 33, 5, 38, 0);
        fill(&mut img, 54, 33, 5, 38, 0);
        for r in 0..38u32 {
            fill(&mut img, 30 + (r * 24) / 37, 33 + r, 5, 1, 0);
        }
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the framed N is a glyph");
        // The K in the same box: the stem at x 25, the arms 4 px wide from the stem's right
        // edge on the middle row to the right side's top and bottom, three columns every two
        // rows.
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 44, 3);
        fill(&mut img, 25, 33, 5, 38, 0);
        for j in 0..=10u32 {
            fill(&mut img, 30 + 3 * j, 51 - 2 * j, 4, 2, 0);
            fill(&mut img, 30 + 3 * j, 51 + 2 * j, 4, 2, 0);
        }
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the framed K is a glyph");
        // The K with its 5 px stem flush with the 3 px side (8 px together, the thickness
        // limit) and its arms drawn to the right side.
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 44, 3);
        fill(&mut img, 23, 33, 5, 38, 0);
        for j in 0..=10u32 {
            fill(&mut img, 28 + 3 * j, 51 - 2 * j, 4, 2, 0);
            fill(&mut img, 28 + 3 * j, 51 + 2 * j, 4, 2, 0);
        }
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the framed K flush with the side is a glyph");
        // A bold K (from the review): a 10 px stem stopping two rows short of each stroke, its
        // arms 4 px wide from the stem's right edge on the middle row to the right side, three
        // columns every two rows. A quarter of a span out from the meeting the probe lands in
        // the stem, and the slope through the stem runs on into the arm, so the probe read as
        // a diagonal stroke and the K went as a cross; its inside is 82 % upright ink, where a
        // typed X's is at most 66 %, and the K is kept.
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 44, 3);
        fill(&mut img, 25, 35, 10, 34, 0);
        for j in 0..=8u32 {
            fill(&mut img, 35 + 3 * j, 51 - 2 * j, 4, 2, 0);
            fill(&mut img, 35 + 3 * j, 51 + 2 * j, 4, 2, 0);
        }
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the framed bold K is a glyph");
    }

    /// A bold sans I: an 18 × 31 px bar between the top and bottom strokes of a 37 px frame,
    /// 62 % of the inside, flush with both strokes, so the runs through it go on through them.
    /// Its height is odd so that the arm probes pass: a 1:2 run through the bar and the
    /// strokes is 19 pixels on the bar's even rows, 38 weighed by the two rows a step, against
    /// the column run of 37 through the strokes (17 and 34 on the odd rows); through the
    /// 18 × 30 bar of the earlier 36 px fixture the run was 18 pixels, 36 against 36, and the
    /// probes failed by that equality, never reaching the share. The upright share of the
    /// inside is what keeps it: at [`UPRIGHT_CROSS_MAX`] 100 the bar goes as a cross, as the
    /// bold K above does (from the fourth review).
    #[test]
    fn a_bold_sans_i_filling_its_tight_frame_is_kept() {
        let mut img = page(120, 100, 255);
        hollow(&mut img, 20, 30, 37, 3);
        fill(&mut img, 29, 33, 18, 31, 0);
        assert!(erase_squares(&img.0, 120, 100, 1, WORD).is_none(), "the framed bar is a glyph");
    }
}
