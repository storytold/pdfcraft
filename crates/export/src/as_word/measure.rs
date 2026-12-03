//! What a paragraph's lines measure on the page: the distance from one baseline to the next, where
//! its first and last lines sit, its indents, and whether it is justified. Word gets these as exact
//! line spacing, space before, indents and alignment, so the paragraph takes the room it takes in
//! the PDF and a full PDF page fills one Word page.

use crate::layout::{Block, Run};
use crate::typo::{WORD_SPACE, one_line, same_line};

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
    /// How tall its first line's box is: its glyphs' height, from the font's ascent to its descent.
    pub(super) first_height: f64,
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
        // More rows than are measured: the paragraph's bottom would be a row's above it.
        if b.row_boxes.len() > MAX_LINES {
            return None;
        }
        return b.row_boxes.iter().all(finite).then(|| b.row_boxes.clone());
    }
    let wraps: Vec<_> = b.rows.iter().filter_map(|r| r.wrap).take(MAX_LINES.saturating_add(1)).collect();
    if wraps.len() >= MAX_LINES {
        return None;
    }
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
        if seen.contains(&ptr) {
            continue;
        }
        seen.push(ptr);
        // Without the rows the page drew, a block's last row ends where the block does.
        guessed_end |= r.block.row_boxes.is_empty() && r.block.rows.iter().any(|row| row.wrap.is_some());
        boxes.extend(rows(r.block)?);
        // The paragraph's rows, all of its blocks', are measured up to [`MAX_LINES`]; past it
        // none are, and Word spaces the paragraph as one it can't measure.
        if boxes.len() > MAX_LINES {
            return None;
        }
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
        first_height: first[3] - first[1],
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
/// Where most of the wrapped lines (at least [`MIN_EDGE_LINES`]) end together, within a word space
/// of the text ([`WORD_SPACE`] of its size) of each other, the text is justified and the edge is
/// where they end: the ends of justified lines differ only by side bearings and hyphens, well
/// under a space, while ragged ends differ by whole words. A line that ends further right is one
/// the setter could not break within the measure and let stick out past it (TeX's overfull box),
/// not the measure. Otherwise the lines end ragged, and the edge is the furthest any ends. `None`
/// when no paragraph wraps.
pub(super) fn text_edge<'r, 'a: 'r>(paras: impl Iterator<Item = &'r [Run<'a>]>) -> Option<f64> {
    let wrapped: Vec<(f64, Option<f64>)> = paras
        .filter_map(|runs| Some((line_boxes(runs)?, text_size(runs))))
        .flat_map(|((lines, _), size)| {
            let wrapped = lines.len().saturating_sub(1);
            lines.into_iter().take(wrapped).map(move |l| (l[2], size))
        })
        .filter(|(x, _)| x.is_finite())
        .take(MAX_EDGE_LINES)
        .collect();
    let mut ends: Vec<f64> = wrapped.iter().map(|(x, _)| *x).collect();
    ends.sort_by(f64::total_cmp);
    let furthest = ends.last().copied()?;
    // One word space of the wrapped lines' text: the median of their sizes.
    let mut sizes: Vec<f64> = wrapped.iter().filter_map(|(_, size)| *size).collect();
    sizes.sort_by(f64::total_cmp);
    let Some(space) = sizes.get(sizes.len() / 2).map(|size| WORD_SPACE * size) else {
        return Some(furthest);
    };
    // The most lines that end within a space of each other, and where the furthest of them ends.
    let mut together: Option<(usize, f64)> = None;
    let mut lo = 0;
    for (hi, end) in ends.iter().enumerate() {
        while ends.get(lo).is_some_and(|start| end - start > space) {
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

/// The size (points) of the paragraph `runs`' text: that of the run with the most characters, so
/// a superscript or a drop cap does not stand for it. `None` when no run has a usable size.
fn text_size(runs: &[Run]) -> Option<f64> {
    runs.iter().filter(|r| r.block.size.is_finite() && r.block.size > 0.0).max_by_key(|r| r.text.chars().count()).map(|r| r.block.size)
}

/// Whether the paragraph `runs` wraps: it has a line before its last ([`lines`]).
pub(super) fn wraps(runs: &[Run]) -> bool {
    line_boxes(runs).is_some_and(|(lines, _)| lines.len() > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A paragraph of more rows than are measured, in one block or over several, is not
    /// measured: its bottom would be a row's above its own.
    #[test]
    fn a_paragraph_past_the_line_budget_is_not_measured() {
        let rows = |n: usize, top: f64| (0..n).map(|k| [72.0, top - 12.0 * k as f64 - 10.0, 300.0, top - 12.0 * k as f64]).collect::<Vec<_>>();
        let one = Block { size: 10.0, row_boxes: rows(MAX_LINES + 1, 0.0), ..Block::default() };
        assert!(lines(&[crate::layout::Run { block: &one, text: String::new() }]).is_none());
        let half = MAX_LINES / 2 + 1;
        let (a, b) = (
            Block { size: 10.0, row_boxes: rows(half, 0.0), ..Block::default() },
            Block { size: 10.0, row_boxes: rows(half, -1e6), ..Block::default() },
        );
        let runs = [crate::layout::Run { block: &a, text: String::new() }, crate::layout::Run { block: &b, text: String::new() }];
        assert!(lines(&runs).is_none());
        let fits = Block { size: 10.0, row_boxes: rows(3, 0.0), ..Block::default() };
        assert_eq!(lines(&[crate::layout::Run { block: &fits, text: String::new() }]).map(|l| l.count), Some(3));
    }

    /// Paragraphs at `size` whose first lines end at `ends` and wrap onto a short last line.
    fn paragraphs(size: f64, ends: &[f64]) -> Vec<Block> {
        ends.iter()
            .enumerate()
            .map(|(k, end)| {
                let top = 700.0 - 4.0 * size * k as f64;
                let rows = vec![[72.0, top - size, *end, top], [72.0, top - 2.2 * size, 150.0, top - 1.2 * size]];
                Block { text: format!("paragraph {k}"), rect: [72.0, top - 2.2 * size, *end, top], size, row_boxes: rows, ..Block::default() }
            })
            .collect()
    }

    fn edge(blocks: &[Block]) -> Option<f64> {
        let paras: Vec<Vec<Run>> = blocks.iter().map(|b| vec![Run { block: b, text: b.text.clone() }]).collect();
        text_edge(paras.iter().map(Vec::as_slice))
    }

    /// Justified lines end within a word space of each other at any size: in large type their
    /// side bearings and hyphens set their ends several points apart, and a line that sticks out
    /// past them half an em is overfull, not the measure.
    #[test]
    fn justified_ends_are_found_within_a_word_space_at_any_size() {
        for size in [6.0, 10.0, 24.0, 36.0] {
            let measure = 300.0;
            let mut ends: Vec<f64> = [0.0, 0.05, 0.1, 0.15, 0.2].iter().map(|em| measure - em * size).collect();
            ends.push(measure + 0.5 * size);
            let found = edge(&paragraphs(size, &ends));
            assert!(found.is_some_and(|e| (e - measure).abs() < 1e-9), "{size}: {found:?}");
        }
    }
}
