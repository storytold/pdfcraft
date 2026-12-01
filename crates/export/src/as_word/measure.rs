//! What a paragraph's lines measure on the page: the distance from one baseline to the next, where
//! its first and last lines sit, its indents, and whether it is justified. Word gets these as exact
//! line spacing, space before, indents and alignment, so the paragraph takes the room it takes in
//! the PDF and a full PDF page fills one Word page.

use crate::layout::{Block, Run};
use crate::typo::{one_line, same_line};

/// The most lines one paragraph is measured over.
const MAX_LINES: usize = 10_000;

/// Justified lines end this close (points) to each other.
const FLUSH: f64 = 2.0;
/// ... and this close to the column's right edge.
const NEAR_EDGE: f64 = 12.0;
/// The fewest wrapped lines that, ending together, show where a text block's justified edge is.
const MIN_EDGE_LINES: usize = 3;
/// The most wrapped lines the text block's edge is looked for in.
const MAX_EDGE_LINES: usize = 20_000;

/// A paragraph's lines on the page (points, y up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Lines {
    /// How many lines it has.
    pub(super) count: usize,
    /// The median distance from one line's bottom to the next one's; `None` for one line.
    pub(super) pitch: Option<f64>,
    /// The bottom of its first line and of its last.
    pub(super) first_bottom: f64,
    pub(super) last_bottom: f64,
    /// Where its lines start: the first line, and the others (the first's for one line).
    pub(super) first_left: f64,
    pub(super) left: f64,
    /// Where the lines but the last end, the furthest right; `None` for one line.
    pub(super) wrapped_right: Option<[f64; 2]>,
    /// Where the line that ends furthest right ends.
    pub(super) right: f64,
    /// How far apart (points) the lines' centres are, the furthest left and the furthest right:
    /// about nothing for centred lines. A last line whose end is not known is left out.
    pub(super) centre_spread: f64,
}

impl Lines {
    /// Whether the lines but the last all end together near `right`, the column's right edge: within
    /// [`FLUSH`] of each other, and of the edge when there is only one such line to go by.
    /// (The edge is the margins measured over the page; a column may end a little inside it.)
    pub(super) fn justified(&self, right: f64) -> bool {
        self.wrapped_right.is_some_and(|[lo, hi]| {
            let together = hi - lo <= FLUSH && hi >= right - NEAR_EDGE;
            together && (self.count >= 3 || hi >= right - FLUSH)
        })
    }
}

/// The boxes of the rows `b` draws: the row before each break the PDF made, and the last row from
/// its first word to the block's end; the block's box for a block of one row. `None` when the
/// block has several rows and they are not known.
fn rows(b: &Block) -> Option<Vec<[f64; 4]>> {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[3] >= r[1];
    // The rows the page drew, when the reader gives them.
    if !b.row_boxes.is_empty() {
        let rows: Vec<[f64; 4]> = b.row_boxes.iter().take(MAX_LINES).copied().collect();
        return rows.iter().all(finite).then_some(rows);
    }
    let wraps: Vec<_> = b.rows.iter().filter_map(|r| r.wrap).take(MAX_LINES).collect();
    let Some(last) = wraps.last() else {
        // One row: no taller than one line of its size.
        return (finite(&b.rect) && one_line(b.rect[3] - b.rect[1], b.size.max(1.0))).then(|| vec![b.rect]);
    };
    let mut out: Vec<[f64; 4]> = wraps.iter().map(|w| w.before).collect();
    let n = last.next_word;
    out.push([n[0], n[1], b.rect[2].max(n[2]), n[3]]);
    out.iter().all(finite).then_some(out)
}

/// The boxes of the lines of the paragraph `runs`, top down ([`lines`]), and whether the last
/// one's end is guessed. `None` when a block's rows are not known.
fn line_boxes(runs: &[Run]) -> Option<(Vec<[f64; 4]>, bool)> {
    let mut boxes: Vec<[f64; 4]> = Vec::new();
    let mut seen: Vec<*const Block> = Vec::new();
    let mut guessed_end = false;
    for r in runs {
        let ptr: *const Block = r.block;
        if seen.contains(&ptr) || seen.len() >= MAX_LINES {
            continue;
        }
        seen.push(ptr);
        // Without the rows the page drew, a block's last row ends where the block does.
        guessed_end |= r.block.row_boxes.is_empty() && r.block.rows.iter().any(|row| row.wrap.is_some());
        boxes.extend(rows(r.block)?);
    }
    boxes.sort_by(|a, b| b[3].total_cmp(&a[3]));
    let mut merged: Vec<[f64; 4]> = Vec::with_capacity(boxes.len());
    for b in boxes {
        if let Some(l) = merged.last_mut()
            && same_line(*l, b)
        {
            *l = [l[0].min(b[0]), l[1].min(b[1]), l[2].max(b[2]), l[3].max(b[3])];
            continue;
        }
        merged.push(b);
    }
    Some((merged, guessed_end))
}

/// The lines of the paragraph `runs`: the rows of its blocks, those that share a line (a link, an
/// italic word) joined. `None` when a block's rows are not known.
pub(super) fn lines(runs: &[Run]) -> Option<Lines> {
    let (merged, guessed_end) = line_boxes(runs)?;
    let (first, last) = (merged.first()?, merged.last()?);
    let mut steps: Vec<f64> = merged.windows(2).map(|w| w[0][1] - w[1][1]).filter(|d| d.is_finite() && *d > 0.0).collect();
    steps.sort_by(f64::total_cmp);
    let pitch = steps.get(steps.len() / 2).copied();
    let rest = merged.get(1..).unwrap_or_default();
    let left = rest.iter().map(|l| l[0]).reduce(f64::min).unwrap_or(first[0]);
    let wrapped = merged.get(..merged.len() - 1).unwrap_or_default();
    let wrapped_right = (!wrapped.is_empty())
        .then(|| [wrapped.iter().map(|l| l[2]).fold(f64::INFINITY, f64::min), wrapped.iter().map(|l| l[2]).fold(f64::NEG_INFINITY, f64::max)]);
    let right = merged.iter().map(|l| l[2]).fold(f64::NEG_INFINITY, f64::max);
    // The lines whose ends are known: the last one's may be guessed.
    let known = if guessed_end { wrapped } else { merged.as_slice() };
    let centres = known.iter().map(|l| (l[0] + l[2]) / 2.0);
    let centre_spread = centres.clone().fold(f64::NEG_INFINITY, f64::max) - centres.fold(f64::INFINITY, f64::min);
    Some(Lines {
        count: merged.len(),
        pitch,
        first_bottom: first[1],
        last_bottom: last[1],
        first_left: first[0],
        left,
        wrapped_right,
        right,
        centre_spread,
    })
}

/// The right edge of the text block that the paragraphs `paras` are set in: where their wrapped
/// lines (each but a paragraph's last) end. A line wraps because the next word would not fit
/// before that edge, so the lines that wrap show it; a line that does not wrap (a heading, a
/// running head, a page number, a stray mark) ends where its text ends and says nothing about it.
/// Where most of the wrapped lines (at least [`MIN_EDGE_LINES`]) end together, within [`FLUSH`]
/// of each other, the text is justified and the edge is where they end: a line that ends further
/// right is one the setter could not break within the measure and let stick out past it (TeX's
/// overfull box), not the measure. Otherwise the lines end ragged, and the edge is the furthest
/// any ends. `None` when no paragraph wraps.
pub(super) fn text_edge<'r, 'a: 'r>(paras: impl Iterator<Item = &'r [Run<'a>]>) -> Option<f64> {
    let mut ends: Vec<f64> = paras
        .filter_map(line_boxes)
        .flat_map(|(lines, _)| {
            let wrapped = lines.len().saturating_sub(1);
            lines.into_iter().take(wrapped).map(|l| l[2])
        })
        .filter(|x| x.is_finite())
        .take(MAX_EDGE_LINES)
        .collect();
    ends.sort_by(f64::total_cmp);
    let furthest = ends.last().copied()?;
    // The most lines that end within FLUSH of each other, and where the furthest of them ends.
    let mut together: Option<(usize, f64)> = None;
    let mut lo = 0;
    for (hi, end) in ends.iter().enumerate() {
        while ends.get(lo).is_some_and(|start| end - start > FLUSH) {
            lo += 1;
        }
        let count = (hi + 1).saturating_sub(lo);
        if together.is_none_or(|(most, _)| count >= most) {
            together = Some((count, *end));
        }
    }
    match together {
        Some((count, end)) if count >= MIN_EDGE_LINES && count.saturating_mul(2) > ends.len() => Some(end),
        _ => Some(furthest),
    }
}

/// Whether the paragraph `runs` wraps: it has a line before its last ([`lines`]).
pub(super) fn wraps(runs: &[Run]) -> bool {
    line_boxes(runs).is_some_and(|(lines, _)| lines.len() > 1)
}
