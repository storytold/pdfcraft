//! Two text columns on a page: the gutter between them, and the full-width bands above and below.
//!
//! A page set in two columns (a paper, a newsletter) flows in Word as a section with two columns,
//! so editing one column reflows it instead of leaving positioned text. Only the simple case is
//! taken: one gutter, text across it only above and below the columns. Anything else (three
//! columns, a table across the gutter, text across it between column text, label and value pairs)
//! is `None`, and the page flows as before.

use super::layout::{Block, Page, body_size};

/// A page split at its gutter. Each part is the page with only that part's blocks and pictures;
/// its fills and rules are the page's.
#[derive(Debug)]
pub(crate) struct Split {
    /// What spans the page above the columns (a title, the authors, an abstract).
    pub(crate) top: Page,
    pub(crate) left: Page,
    pub(crate) right: Page,
    /// What spans the page below them (a full-width footnote).
    pub(crate) bottom: Page,
    /// Where the left column's text ends and the right column's begins (points from the left).
    pub(crate) gutter: [f64; 2],
}

/// The gutter is looked for in this middle share of the text's width.
const MIDDLE: [f64; 2] = [0.3, 0.7];
/// At least this share of the page's characters sits in the columns. A paper's page can give its
/// upper half or more to full-width listings and captions and set only the text below them in
/// columns; a few lines side by side under a page of one column are not columns.
const IN_COLUMNS: f64 = 0.4;
/// Each column holds at least this share of the column characters.
const PER_COLUMN: f64 = 0.15;
/// Column text fills its column: its blocks are, weighted by characters, at least this share of
/// the column's width. Labels and values beside each other are not.
const FILLS_COLUMN: f64 = 0.6;
/// A piece of a band that stands in one column is at most this many ems tall.
const MAX_BAND_PIECE: f64 = 3.0;
/// Each column is at least this many ems wide.
const MIN_COLUMN: f64 = 8.0;
/// The most bins the width is measured in.
const MAX_BINS: usize = 4096;
/// The most blocks a page is looked at with; past it the page keeps one column.
const MAX_BLOCKS: usize = 20_000;

/// The two columns of `page`, or `None` when it is not set in two.
pub(crate) fn columns(page: &Page) -> Option<Split> {
    if page.blocks.len() > MAX_BLOCKS || page.blocks.len() < 4 {
        return None;
    }
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[2] > r[0];
    let text: Vec<&Block> = page.blocks.iter().filter(|b| finite(&b.rect) && !b.text.trim().is_empty()).collect();
    if text.len() < 4 || text.iter().any(|b| b.rotation.abs() > 0.1) {
        return None;
    }
    let left = text.iter().map(|b| b.rect[0]).fold(f64::INFINITY, f64::min);
    let right = text.iter().map(|b| b.rect[2]).fold(f64::NEG_INFINITY, f64::max);
    let width = right - left;
    let em = body_size(std::slice::from_ref(page)).max(1.0);
    if !(width.is_finite() && width > 4.0 * em) {
        return None;
    }
    let gutter = gutter(&text, left, width, em)?;
    let side = |r: &[f64; 4]| {
        if r[2] <= gutter[0] + 0.5 {
            Some(Side::Left)
        } else if r[0] >= gutter[1] - 0.5 {
            Some(Side::Right)
        } else {
            None
        }
    };
    let (top_cut, bottom_cut) = bands(&text, &side);
    let band = |r: &[f64; 4]| {
        if top_cut.is_some_and(|t| r[1] >= t - 0.5) {
            Some(Band::Top)
        } else if bottom_cut.is_some_and(|c| r[3] <= c + 0.5) {
            Some(Band::Bottom)
        } else {
            None
        }
    };
    let part_of = |r: &[f64; 4]| match (band(r), side(r)) {
        (Some(Band::Top), _) => Some(Part::Top),
        (Some(Band::Bottom), _) => Some(Part::Bottom),
        (None, Some(Side::Left)) => Some(Part::Left),
        (None, Some(Side::Right)) => Some(Part::Right),
        (None, None) => None,
    };
    // Column text: its extent and characters on each side.
    let (mut chars, mut fill) = ([0usize; 2], [0f64; 2]);
    let (mut l_edge, mut r_edge) = (gutter[0], gutter[1]);
    for b in &text {
        let n = b.text.chars().count();
        let k = match part_of(&b.rect) {
            Some(Part::Left) => 0,
            Some(Part::Right) => 1,
            // Text across the gutter between the columns: not two columns.
            None => return None,
            // A band holds what spans the page and short pieces beside each other (the authors
            // under a title), not a column's paragraphs.
            Some(_) if side(&b.rect).is_some() && b.rect[3] - b.rect[1] > MAX_BAND_PIECE * em => return None,
            Some(_) => continue,
        };
        if let Some(c) = chars.get_mut(k) {
            *c = c.saturating_add(n);
        }
        let col = if k == 0 { gutter[0] - left } else { right - gutter[1] };
        if let Some(f) = fill.get_mut(k) {
            *f += n as f64 * ((b.rect[2] - b.rect[0]) / col.max(1.0)).min(1.0);
        }
        if k == 0 {
            l_edge = l_edge.max(b.rect[2]);
        } else {
            r_edge = r_edge.min(b.rect[0]);
        }
    }
    let all: usize = text.iter().map(|b| b.text.chars().count()).sum();
    let both = chars[0].saturating_add(chars[1]);
    let share = |n: usize, of: usize| n as f64 / of.max(1) as f64;
    if share(both, all) < IN_COLUMNS || chars.iter().any(|c| share(*c, both) < PER_COLUMN) {
        return None;
    }
    if fill.iter().zip(chars).any(|(f, c)| f / c.max(1) as f64 <= FILLS_COLUMN - f64::EPSILON) {
        return None;
    }
    // A tagged table with cells on both sides of the gutter is a table, not two columns.
    let mut sides: Vec<(u32, Side)> = text.iter().filter_map(|b| Some((b.cell?.table, side(&b.rect)?))).collect();
    sides.sort_unstable_by_key(|(t, s)| (*t, *s as u8));
    sides.dedup();
    if sides.windows(2).any(|w| matches!(w, [(a, _), (b, _)] if a == b)) {
        return None;
    }
    // Columns are wide enough for running text.
    if l_edge - left < MIN_COLUMN * em || right - r_edge < MIN_COLUMN * em {
        return None;
    }
    // A rule or a filled box across the gutter between the columns' text joins the two sides:
    // they are a table's cells, not columns.
    let column_y = text
        .iter()
        .filter(|b| matches!(part_of(&b.rect), Some(Part::Left | Part::Right)))
        .fold(None, |acc: Option<[f64; 2]>, b| Some(acc.map_or([b.rect[1], b.rect[3]], |[l, h]| [l.min(b.rect[1]), h.max(b.rect[3])])));
    let joins = |r: &[f64; 4]| {
        r.iter().all(|v| v.is_finite()) && r[0] < l_edge && r[2] > r_edge && column_y.is_some_and(|[l, h]| r[3] >= l - 0.5 && r[1] <= h + 0.5)
    };
    if page.rules.iter().any(joins) || page.fills.iter().any(|f| joins(&f.rect)) {
        return None;
    }
    // A picture across the gutter between the columns is not two columns. (A table across it has
    // cells that don't fill their column, [`FILLS_COLUMN`]; the lines of two columns side by side
    // can look like a table's rows, so table detection is no test.)
    if page.images.iter().any(|im| finite(&im.rect) && part_of(&im.rect).is_none()) {
        return None;
    }
    let part = |want: Part| Page {
        // Blocks with no text or no place go with the top band, where they do no harm.
        blocks: page.blocks.iter().filter(|b| finite(&b.rect).then(|| part_of(&b.rect)).flatten().unwrap_or(Part::Top) == want).cloned().collect(),
        images: page.images.iter().filter(|im| finite(&im.rect).then(|| part_of(&im.rect)).flatten().unwrap_or(Part::Top) == want).cloned().collect(),
        ..page.clone()
    };
    Some(Split { top: part(Part::Top), left: part(Part::Left), right: part(Part::Right), bottom: part(Part::Bottom), gutter: [l_edge, r_edge] })
}

/// The most pairs of a band split and a column block weighed in choosing the bands; past it the
/// bands split at the middle of the text.
const BAND_BUDGET: usize = 4_000_000;

/// Where the bands above and below the columns end: the bottom of the band above (the lowest
/// bottom edge of the text across the gutter that belongs to it) and the top of the band below,
/// from the page's `text` and the side of the gutter each block is on (`None` across it).
///
/// The text across the gutter splits into the band above and the band below at one height. The
/// split is the one that leaves the most column characters between the bands: a page whose
/// full-width figures and captions fill its upper two thirds sets its columns below them, and a
/// split at the middle of the text would put the captions low on the page, and the columns under
/// them, in the band below. On a tie the middle of the text decides.
fn bands(text: &[&Block], side: &dyn Fn(&[f64; 4]) -> Option<Side>) -> (Option<f64>, Option<f64>) {
    let (high, low) = text.iter().fold((f64::NEG_INFINITY, f64::INFINITY), |(h, l), b| (h.max(b.rect[3]), l.min(b.rect[1])));
    let middle = (high + low) / 2.0;
    let centre = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    // Across the gutter, highest first; the column blocks with their characters.
    let mut across: Vec<[f64; 4]> = text.iter().map(|b| b.rect).filter(|r| side(r).is_none()).collect();
    across.sort_by(|a, b| centre(b).total_cmp(&centre(a)));
    let column: Vec<([f64; 4], usize)> = text.iter().filter(|b| side(&b.rect).is_some()).map(|b| (b.rect, b.text.chars().count())).collect();
    // With the first `t` across blocks above: the band above ends at the lowest bottom of those,
    // the band below at the highest top of the rest.
    let mut top_cuts = vec![None];
    for r in &across {
        let last = top_cuts.last().copied().flatten();
        top_cuts.push(Some(last.map_or(r[1], |c: f64| c.min(r[1]))));
    }
    let mut bottom_cuts = vec![None; across.len() + 1];
    for (t, r) in across.iter().enumerate().rev() {
        let below = bottom_cuts.get(t + 1).copied().flatten();
        if let Some(slot) = bottom_cuts.get_mut(t) {
            *slot = Some(below.map_or(r[3], |c: f64| c.max(r[3])));
        }
    }
    let cuts = |t: usize| (top_cuts.get(t).copied().flatten(), bottom_cuts.get(t).copied().flatten());
    let at_middle = across.iter().take_while(|r| centre(r) >= middle).count();
    if across.len().saturating_add(1).saturating_mul(column.len()) > BAND_BUDGET {
        return cuts(at_middle);
    }
    let between = |t: usize| {
        let (top, bottom) = cuts(t);
        column
            .iter()
            .filter(|(r, _)| !top.is_some_and(|c| r[1] >= c - 0.5) && !bottom.is_some_and(|c| r[3] <= c + 0.5))
            .map(|(_, n)| *n)
            .fold(0usize, usize::saturating_add)
    };
    let mut best = (between(at_middle), at_middle);
    for t in 0..=across.len() {
        let n = between(t);
        if n > best.0 {
            best = (n, t);
        }
    }
    cuts(best.1)
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left = 0,
    Right = 1,
}

#[derive(Clone, Copy, PartialEq)]
enum Band {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Top,
    Left,
    Right,
    Bottom,
}

/// The blocks of `text` (from `left`, `width` wide) in which a gutter is looked for: those of the
/// stretch of the page between two blocks that span the [`MIDDLE`] of the text (a title, a
/// full-width caption) that holds the most characters. A block across the whole middle crosses
/// every place a gutter may be, so it doesn't tell where one is; one that reaches only part of the
/// way across, as a listing set full width above the columns does, would hide the gutter between
/// columns set below it.
fn slab<'a>(text: &[&'a Block], left: f64, width: f64) -> Vec<&'a Block> {
    let (from, to) = (left + MIDDLE[0] * width, left + MIDDLE[1] * width);
    let spans = |b: &Block| b.rect[0] <= from && b.rect[2] >= to;
    let centre = |b: &Block| (b.rect[1] + b.rect[3]) / 2.0;
    let mut across: Vec<f64> = text.iter().filter(|b| spans(b)).map(|b| centre(b)).collect();
    across.sort_by(|a, b| b.total_cmp(a));
    // A block's stretch: how many spanning blocks lie above it.
    let stretch = |b: &Block| across.partition_point(|c| *c > centre(b));
    let mut chars: Vec<usize> = Vec::new();
    for b in text.iter().filter(|b| !spans(b)) {
        let k = stretch(b);
        if chars.len() <= k {
            chars.resize(k + 1, 0);
        }
        if let Some(c) = chars.get_mut(k) {
            *c = c.saturating_add(b.text.chars().count());
        }
    }
    let best = chars.iter().enumerate().max_by_key(|(k, c)| (**c, std::cmp::Reverse(*k))).map_or(0, |(k, _)| k);
    text.iter().copied().filter(|b| !spans(b) && stretch(b) == best).collect()
}

/// The widest strip, at least `em` wide, in the [`MIDDLE`] of the text (from `left`, `width`
/// wide) that the fewest characters cross, as `[start, end]`.
fn gutter(text: &[&Block], left: f64, width: f64, em: f64) -> Option<[f64; 2]> {
    let bins = (width.ceil() as usize).clamp(1, MAX_BINS);
    let step = width / bins as f64;
    let bin = |x: f64| (((x - left) / step).floor().max(0.0) as usize).min(bins);
    // A block covers every bin it reaches into: its end rounds up.
    let end_bin = |x: f64| (((x - left) / step).ceil().max(0.0) as usize).min(bins);
    // Characters over each bin, by a difference array.
    let mut diff = vec![0i64; bins + 1];
    for b in slab(text, left, width) {
        let n = i64::try_from(b.text.chars().count()).unwrap_or(i64::MAX / 4);
        let (a, z) = (bin(b.rect[0]), end_bin(b.rect[2]));
        if let Some(d) = diff.get_mut(a) {
            *d = d.saturating_add(n);
        }
        if let Some(d) = diff.get_mut(z) {
            *d = d.saturating_sub(n);
        }
    }
    let mut cover = Vec::with_capacity(bins);
    let mut run = 0i64;
    for d in diff.iter().take(bins) {
        run = run.saturating_add(*d);
        cover.push(run);
    }
    let (from, to) = (bin(left + MIDDLE[0] * width), bin(left + MIDDLE[1] * width));
    let low = *cover.get(from..to)?.iter().min()?;
    // The longest run at the lowest cover that touches the middle, followed out beyond it.
    let mut best: Option<(usize, usize)> = None;
    let mut k = from;
    while k < to {
        if cover.get(k) != Some(&low) {
            k += 1;
            continue;
        }
        let (mut a, mut z) = (k, k);
        while a > 0 && cover.get(a - 1) == Some(&low) {
            a -= 1;
        }
        while cover.get(z + 1) == Some(&low) {
            z += 1;
        }
        if best.is_none_or(|(ba, bz)| z - a > bz - ba) {
            best = Some((a, z));
        }
        k = z + 1;
    }
    let (a, z) = best?;
    let strip = [left + a as f64 * step, left + (z + 1) as f64 * step];
    (strip[1] - strip[0] >= em).then_some(strip)
}
