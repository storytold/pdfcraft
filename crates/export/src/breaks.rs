//! Wraps and typed line breaks. A PDF draws a paragraph's lines without saying which ends are
//! wraps and which were typed (Shift+Enter in Word, a field label above its value). A line ended
//! by a wrap had no room for the next word; a line ended on purpose had room. The room is the
//! container's: the text column, the cell the text sits in (up to the next cell or a vertical
//! rule), or the filled box around it. [`settle_breaks`] decides each break of a page that way,
//! so every writer gets a paragraph that rewraps at its own width and keeps the breaks typed.

use super::flow::Words;
use super::layout::{Block, Page, Row, Wrap};
use super::typo::{RULE_THICK, UPRIGHT, WORD_SPACE, same_line};

/// A neighbour that starts within this many times the font size of a row's end continues the
/// line (a link, a bold word), a word space or so away; farther away it is the next column or
/// cell, whose padding and gutter are wider.
const NEIGHBOUR_GAP: f64 = 0.6;

/// The room a column or cell keeps between its text and its edge, as a fraction of the size,
/// when the edge is the next text over.
const GUTTER: f64 = 0.5;

/// Rows whose starts lie within this many times the size of each other start at one edge: a
/// quarter em, less than the narrowest word, more than the side bearings and optical margin
/// adjustments that move a row's first glyph.
const SAME_START: f64 = 0.25;

/// How many neighbour comparisons one page may spend; past it the remaining blocks keep the text
/// they came with, so a hostile page of many rows stays quick.
const BUDGET: usize = 4_000_000;

/// Decides every unmarked break of `page`'s blocks from the room its row had (see the module
/// documentation), and rewrites their `text`: a wrap joins with its space, a typed break is a
/// newline. Blocks without rows, and turned ones, keep their text.
pub fn settle_breaks(page: &mut Page) {
    let words = Words::of(std::slice::from_ref(page));
    settle_with(page, &words);
}

/// [`settle_breaks`] for every page of a document, with the words of all of them: a hyphen that
/// ends a row is told from a word broken there by the words the whole document sets
/// ([`Words`]).
pub fn settle_document_breaks(pages: &mut [Page]) {
    let words = Words::of(pages);
    for page in pages {
        settle_with(page, &words);
    }
}

/// [`settle_breaks`], with the document's `words`.
fn settle_with(page: &mut Page, words: &Words) {
    let upright = |b: &Block| b.rotation.abs() <= UPRIGHT && b.rect.iter().all(|v| v.is_finite());
    let column = page
        .blocks
        .iter()
        .filter(|b| upright(b))
        .fold(None, |acc: Option<[f64; 2]>, b| Some(acc.map_or([b.rect[0], b.rect[2]], |[l, r]| [l.min(b.rect[0]), r.max(b.rect[2])])));
    let Some(column) = column else { return };
    // The page's gutters, when it is set in columns: each column's text ends at one.
    let gutters = super::columns::columns(page).map(|s| s.gutters).unwrap_or_default();
    let mut budget = BUDGET;
    let mut texts: Vec<Option<String>> = vec![None; page.blocks.len()];
    for (i, b) in page.blocks.iter().enumerate() {
        if b.rows.len() < 2 || !upright(b) || b.rows.iter().skip(1).any(|r| r.wrap.is_none()) {
            continue;
        }
        let mut out = String::new();
        let edges = Edges::of(b);
        for (k, row) in b.rows.iter().enumerate() {
            if let (true, Some(w)) = (k > 0, row.wrap) {
                // A marked wrap is a wrap. A break marked as typed, or unmarked, is a wrap when the
                // next word had no room: at the page's width a typed break there draws exactly as
                // a wrap does, and as a wrap the paragraph rewraps at any other width. (Edit Text
                // used to mark wraps of ragged lines as typed.)
                let wrapped = w.marked == Some(false)
                    || match room(page, i, b, &edges, &w, column, &gutters, &mut budget) {
                        Some(room) => w.next_word[2] - w.next_word[0] + WORD_SPACE * b.size > room,
                        // Out of budget: the text it came with.
                        None => {
                            out.clear();
                            break;
                        }
                    };
                if !wrapped {
                    out.push('\n');
                } else if out.ends_with('-') {
                    super::flow::soften_wrap_hyphen(&mut out, &row.text, &b.font, words);
                } else if out.ends_with(' ') || row.text.starts_with(' ') {
                    // A row that keeps its word space at either side of the wrap: the wrap is
                    // that one space, not it and another ("check or  money order").
                    out.truncate(out.trim_end_matches(' ').len());
                    out.push(' ');
                    out.push_str(row.text.trim_start_matches(' '));
                    continue;
                } else if !out.ends_with(char::is_whitespace) {
                    out.push_str(&" ".repeat(w.gap.min(8)));
                }
            }
            out.push_str(&row.text);
        }
        if !out.trim().is_empty()
            && let Some(slot) = texts.get_mut(i)
        {
            *slot = Some(out);
        }
    }
    for (b, text) in page.blocks.iter_mut().zip(texts) {
        if let Some(text) = text {
            b.text = text;
        }
    }
}

/// Where a block's rows start and end, read once for all its breaks ([`room`]).
struct Edges {
    /// The leftmost start of the rows that end at the block's right edge, and how many do.
    flush_left: f64,
    flush: usize,
    /// Where the last row starts.
    last_left: f64,
    /// The leftmost and rightmost start of the rows after a break and the rows before one.
    first_start: f64,
    last_start: f64,
}

impl Edges {
    fn of(b: &Block) -> Self {
        let wraps = || {
            b.rows.iter().filter_map(|r| {
                super::layout::count_lookup_steps(1);
                r.wrap
            })
        };
        let flush_left = wraps().filter(|w| w.before[2] >= b.rect[2] - 1.0).map(|w| w.before[0]).fold(f64::INFINITY, f64::min);
        let flush = wraps().filter(|w| w.before[2] >= b.rect[2] - 1.0).count();
        let last_left = b.rows.iter().rev().find_map(|r| r.wrap).map_or(f64::INFINITY, |w| w.next_word[0]);
        let starts = wraps().flat_map(|w| [w.before[0], w.next_word[0]]);
        let (first_start, last_start) = starts.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| (lo.min(x), hi.max(x)));
        Edges { flush_left, flush, last_left, first_start, last_start }
    }
}

/// The room the row before `w` had left: from its end to the right edge of its container, and,
/// for a centred row, the room on its left as well. `None` when `budget` ran out.
#[allow(clippy::too_many_arguments)]
fn room(page: &Page, i: usize, b: &Block, edges: &Edges, w: &Wrap, column: [f64; 2], gutters: &[[f64; 2]], budget: &mut usize) -> Option<f64> {
    let row = w.before;
    let size = b.size.max(1.0);
    let on_row = |r: [f64; 4]| same_line(r, row);
    let (mut left, mut right) = (column[0], column[1]);
    // Where the row's line really ends: runs that continue it on the same line count.
    let mut end = row[2];
    // Text beside the whole block (the next column, the next cell) bounds every row of it,
    // whether or not a row of that text shares this row's line.
    let span = b.rect;
    // Beside means on some of the block's lines: overlapping its box by more than half a line
    // (half its size). The line above or below overlaps a block's box only by the bit of its
    // ascenders and descenders that the pitch leaves, and is no neighbour.
    let beside = |r: [f64; 4]| r[3].min(span[3]) - r[1].max(span[1]) > 0.5 * size;
    // On a page set in columns, a row ends at its column's edge, whatever stands beside it in the
    // next column (text, a figure, nothing).
    for g in gutters {
        if g[0] >= span[2] - 0.5 {
            right = right.min(g[0]);
        } else if g[1] <= span[0] + 0.5 {
            left = left.max(g[1]);
        }
    }
    let mut neighbours: Vec<[f64; 4]> = Vec::new();
    for (j, o) in page.blocks.iter().enumerate() {
        *budget = budget.checked_sub(1)?;
        if j == i || o.rotation.abs() > UPRIGHT {
            continue;
        }
        if on_row(o.rect) {
            neighbours.push(o.rect);
        } else if beside(o.rect) {
            if o.rect[0] >= span[2] + NEIGHBOUR_GAP * size {
                right = right.min(o.rect[0] - GUTTER * size);
            } else if o.rect[2] <= span[0] - NEIGHBOUR_GAP * size {
                left = left.max(o.rect[2] + GUTTER * size);
            }
        }
    }
    neighbours.sort_by(|a, c| a[0].total_cmp(&c[0]));
    for o in &neighbours {
        if o[0] >= end - 0.5 && o[0] - end <= NEIGHBOUR_GAP * size {
            end = end.max(o[2]);
        } else if o[0] >= end {
            right = right.min(o[0] - GUTTER * size);
        } else if o[2] <= row[0] + 0.5 {
            left = left.max(o[2] + GUTTER * size);
        }
    }
    for r in page.rules.iter().filter(|r| r[2] - r[0] <= RULE_THICK && (on_row(**r) || beside(**r))) {
        *budget = budget.checked_sub(1)?;
        if r[0] >= end.max(if on_row(*r) { end } else { span[2] }) {
            right = right.min(r[0]);
        } else if r[2] <= row[0].min(if on_row(*r) { row[0] } else { span[0] }) {
            left = left.max(r[2]);
        }
    }
    // A filled box narrower than the column holds the text with the same room on both sides.
    if let Some(f) = page
        .fills
        .iter()
        .map(|f| f.rect)
        .filter(|f| {
            f[0] <= row[0] + 0.5 && f[2] >= end - 0.5 && f[1] <= row[1] + 0.5 && f[3] >= row[3] - 0.5 && f[2] - f[0] < column[1] - column[0] - 1.0
        })
        .min_by(|a, c| (a[2] - a[0]).total_cmp(&(c[2] - c[0])))
    {
        let inset = (b.rect[0] - f[0]).max(0.0);
        left = left.max(f[0] + inset);
        right = right.min(f[2] - inset);
    }
    // Rows that all end at one edge (justified text) show the measure itself: the margin is
    // there, not somewhere in the gutter before the next column. Justified text's last row
    // starts where they do; centred rows that happen to be as wide as each other have a last row
    // that starts further in.
    if edges.flush >= 2 && edges.last_left <= edges.flush_left + 1.0 {
        right = right.min(b.rect[2]);
    }
    let (before, after) = ((row[0] - left).max(0.0), (right - end).max(0.0));
    // A centred row has its room on both sides. Rows that all start at one left edge are set
    // flush left, however evenly a row's room happens to fall on its two sides; centred rows of
    // different widths start at different places.
    let flush_left = edges.last_start - edges.first_start <= SAME_START * size;
    let centred = !flush_left && before > size && (before - after).abs() < 0.75 * size;
    Some(if centred { before + after } else { after })
}

/// The rows of a block that `rows` (each row's text) and `wraps` (the break before each row
/// after the first) describe, or none when they don't match.
pub fn rows(texts: impl IntoIterator<Item = String>, wraps: &[Wrap]) -> Vec<Row> {
    let texts: Vec<String> = texts.into_iter().collect();
    if texts.len() != wraps.len() + 1 {
        return Vec::new();
    }
    texts.into_iter().enumerate().map(|(k, text)| Row { text, wrap: k.checked_sub(1).and_then(|k| wraps.get(k).copied()) }).collect()
}
