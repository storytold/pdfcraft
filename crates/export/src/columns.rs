//! Text columns on a page: the gutters between them, and the full-width bands above and below.
//!
//! A page set in columns (a paper, a newsletter, a three-column instruction booklet) flows in Word
//! as a section with as many columns, so editing one column reflows it instead of leaving
//! positioned text. Only the simple case is taken: text across a gutter only above and below the
//! columns. Anything else (a table or text across a gutter between column text, label and value
//! pairs) is `None`, and the page flows as before.
use super::layout::{Block, Page, body_size, first_row, last_row, level};
use super::typo::{RULE_THICK, UPRIGHT, WORD_GAP, leading, same_line};

/// A page split at its gutters. Each part is the page with only that part's blocks and pictures;
/// its fills and rules are the page's.
#[derive(Debug)]
pub(crate) struct Split {
    /// What spans the page above the columns (a title, the authors, an abstract).
    pub(crate) top: Page,
    /// The columns, left to right: two or more.
    pub(crate) columns: Vec<Page>,
    /// What spans the page below them (a full-width footnote).
    pub(crate) bottom: Page,
    /// Between each column and the next, where the one's text ends and the next's begins (points
    /// from the left): one fewer than the columns.
    pub(crate) gutters: Vec<[f64; 2]>,
    /// The columns are a list of entries (an index, a table of contents), each column ended where
    /// the list's setter divided it, not filled as running text is.
    pub(crate) entries: bool,
}

/// For two columns the gutter is looked for in this middle share of the text's width; for more,
/// each gutter in a share as much narrower as the columns are, around its place.
const MIDDLE: [f64; 2] = [0.3, 0.7];
/// The most columns a page is split into.
const MAX_COLUMNS: usize = 4;
/// At least this share of the page's characters sits in the columns. A paper's page can give its
/// upper half or more to full-width listings and captions and set only the text below them in
/// columns; a few lines side by side under a page of one column are not columns.
const IN_COLUMNS: f64 = 0.4;
/// Every column but the last holds at least this share of the column characters when there are
/// two, and as much less as there are more of them. The last holds what is left, however little.
const PER_COLUMN: f64 = 0.15;
/// Column text fills its column: its blocks are, weighted by characters, at least this share of
/// the column's width. Labels and values beside each other are not.
const FILLS_COLUMN: f64 = 0.6;
/// A piece of a band that stands in one column and fills its measure ([`FILLS_COLUMN`]) is at
/// most this many ems of the body tall, two lines (one line box, [`ONE_LINE`](crate::typo::ONE_LINE),
/// and a pitch of up to 1.3 em), unless it is a heading by the rule the export sets headings with
/// (`layout::level`): a column's paragraph is longer, a heading beside the band's text may be as
/// tall as that text. A narrower piece (a figure's label) is no column paragraph, however tall.
const MAX_BAND_PIECE: f64 = 3.0;
/// A gutter is more than this many of the page's natural word spaces wide ([`word_space`]).
/// Justifying a line stretches its spaces to about twice their natural width before the line reads
/// as loose,
/// so a gap of a row's spaces, or a river of them down several rows, is two spaces or less; a
/// gutter is set wider, typically an em, which is three or four spaces.
const GUTTER_SPACES: f64 = 2.5;
/// A gutter is at least this many ems wide whatever the word spaces: below half an em (an en
/// space), a gap is within the spacing of a line set tight.
const MIN_GUTTER: f64 = 0.5;
/// When the page's word spaces are not known, a gutter is at least this many ems wide: three
/// word spaces of a quarter em and a little more.
const UNMEASURED_GUTTER: f64 = 0.8;
/// At most this many word spaces are measured on a page.
const MAX_SPACES: usize = 100_000;
/// Each column is at least this many ems wide.
const MIN_COLUMN: f64 = 8.0;
/// The most bins the width is measured in.
const MAX_BINS: usize = 4096;
/// The most blocks a page is looked at with; past it the page keeps one column.
const MAX_BLOCKS: usize = 20_000;

/// The columns of `page`, or `None` when it is not set in columns. Two columns are tried first,
/// then more: a page that splits in two keeps that split.
pub(crate) fn columns(page: &Page) -> Option<Split> {
    if page.blocks.len() > MAX_BLOCKS || page.blocks.len() < 4 {
        return None;
    }
    let text: Vec<&Block> = page.blocks.iter().filter(|b| finite(&b.rect) && !b.text.trim().is_empty()).collect();
    if text.len() < 4 || text.iter().any(|b| b.rotation.abs() > UPRIGHT) {
        return None;
    }
    // The tables whose grid the page's rules draw: a grid is one object, which stands across the
    // columns when it crosses a gutter, as a band's text does.
    let grids: Vec<[f64; 4]> = super::lattice::tables(&page.blocks, &page.rules).0.into_iter().map(|t| t.rect).filter(finite).collect();
    (2..=MAX_COLUMNS).find_map(|n| split(page, &text, &grids, n, &[]))
}

/// Whether `r` is a box with a place: finite, and wider than nothing.
fn finite(r: &[f64; 4]) -> bool {
    r.iter().all(|v| v.is_finite()) && r[2] > r[0]
}

/// `page` split into `n` columns, from its `text` (the blocks with text and a place), the boxes
/// of its ruled tables (`grids`) and those of the tagged tables found standing across a gutter
/// (`tagged`, [`tagged_across`]), which stand across the columns as a ruled table across one does.
fn split(page: &Page, text: &[&Block], grids: &[[f64; 4]], n: usize, tagged: &[[f64; 4]]) -> Option<Split> {
    let left = text.iter().map(|b| b.rect[0]).fold(f64::INFINITY, f64::min);
    let right = text.iter().map(|b| b.rect[2]).fold(f64::NEG_INFINITY, f64::max);
    let width = right - left;
    let em = body_size(std::slice::from_ref(page)).max(1.0);
    if !(width.is_finite() && width > 4.0 * em) {
        return None;
    }
    let gutters = gutters(text, grids, left, width, em, n)?;
    // A ruled table across a gutter, and the text in its cells, stand across the columns.
    let across: Vec<&[f64; 4]> = grids.iter().filter(|g| gutters.iter().any(|e| g[0] < e[0] && g[2] > e[1])).chain(tagged).collect();
    // The column a box stands in, `None` across a gutter.
    let side = |r: &[f64; 4]| {
        let k = gutters.partition_point(|g| r[0] >= g[1] - 0.5);
        (gutters.get(k).is_none_or(|g| r[2] <= g[0] + 0.5) && !centred_in(r, &across)).then_some(k)
    };
    let (top_cut, bottom_cut) = bands(text, &side);
    let bottom_cut = bottom_cut.map(|cut| band_head(text, &side, top_cut, cut, em));
    let part_of = |r: &[f64; 4]| {
        if top_cut.is_some_and(|t| in_top(r, t)) {
            Some(Part::Top)
        } else if bottom_cut.is_some_and(|c| in_bottom(r, c)) {
            Some(Part::Bottom)
        } else {
            side(r).map(Part::Column)
        }
    };
    // How wide column `k` is: from the gutter before it (or the text's left) to the one after it.
    let span = |k: usize| {
        let from = k.checked_sub(1).and_then(|j| gutters.get(j)).map_or(left, |g| g[1]);
        gutters.get(k).map_or(right, |g| g[0]) - from
    };
    // Column text: its characters and fill in each column, and its extent: `edges[j]` is where
    // the text of column `j` ends and that of column `j + 1` begins.
    let (mut chars, mut fill) = (vec![0usize; n], vec![0f64; n]);
    // The same for the paragraphs that wrap, which are set to the column's measure.
    let (mut wrapped_chars, mut wrapped_fill) = (vec![0usize; n], vec![0f64; n]);
    let mut edges = gutters.clone();
    for b in text {
        let count = b.text.chars().count();
        let k = match part_of(&b.rect) {
            Some(Part::Column(k)) => k,
            // Text across a gutter between the columns: not columns.
            None => return None,
            // A band holds what spans the page and short pieces beside each other (the authors
            // under a title, a figure's labels), or a title set large beside its text, not a
            // column's paragraphs, which fill their column's measure ([`FILLS_COLUMN`]).
            Some(_)
                if side(&b.rect).is_some_and(|k| (b.rect[2] - b.rect[0]) / span(k).max(1.0) > FILLS_COLUMN - f64::EPSILON)
                    && b.rect[3] - b.rect[1] > MAX_BAND_PIECE * em
                    && level(b, em, false) == 0 =>
            {
                return None;
            }
            Some(_) => continue,
        };
        if let Some(c) = chars.get_mut(k) {
            *c = c.saturating_add(count);
        }
        let filled = count as f64 * ((b.rect[2] - b.rect[0]) / span(k).max(1.0)).min(1.0);
        if let Some(f) = fill.get_mut(k) {
            *f += filled;
        }
        if b.row_boxes.len() > 1 {
            if let Some(c) = wrapped_chars.get_mut(k) {
                *c = c.saturating_add(count);
            }
            if let Some(f) = wrapped_fill.get_mut(k) {
                *f += filled;
            }
        }
        if let Some(e) = edges.get_mut(k) {
            e[0] = e[0].max(b.rect[2]);
        }
        if let Some(e) = k.checked_sub(1).and_then(|j| edges.get_mut(j)) {
            e[1] = e[1].min(b.rect[0]);
        }
    }
    // A table across a gutter in a band (a ruled one, or a tagged one with a row whose cells
    // stand on both sides of one) is one object across the columns, as a picture is: its cells'
    // text is neither a column's nor running text set across the page, and says nothing about
    // whether the page's text is set in columns. The share is of the rest.
    let rows = tagged_rows(text);
    let tables: std::collections::BTreeSet<u32> =
        rows.iter().filter(|(_, r)| r.3 && gutters.iter().any(|e| r.0 < e[0] && r.1 > e[1])).map(|((t, _), _)| *t).collect();
    let in_table = |b: &Block| match b.cell {
        Some(c) => tables.contains(&c.table),
        None => centred_in(&b.rect, &across),
    };
    let all = text
        .iter()
        .filter(|b| !(matches!(part_of(&b.rect), Some(Part::Top | Part::Bottom)) && in_table(b)))
        .map(|b| b.text.chars().count())
        .fold(0usize, usize::saturating_add);
    let in_columns = chars.iter().copied().fold(0usize, usize::saturating_add);
    let share = |n: usize, of: usize| n as f64 / of.max(1) as f64;
    let per_column = PER_COLUMN * 2.0 / n as f64;
    // Columns fill in order: the last holds what is left where the text ends, however little.
    let last = chars.len().saturating_sub(1);
    let thin = |(k, c): (usize, &usize)| if k == last { *c == 0 } else { share(*c, in_columns) < per_column };
    if share(in_columns, all) < IN_COLUMNS || chars.iter().enumerate().any(thin) {
        return None;
    }
    let column_of = |r: &[f64; 4]| match part_of(r) {
        Some(Part::Column(k)) => Some(k),
        _ => None,
    };
    // Lines that don't fill their columns are a table's cells, or the entries of an index; the
    // entries of a table of contents fill theirs with leaders.
    let fills = |f: &[f64], c: &[usize]| f.iter().zip(c).all(|(f, c)| *c > 0 && f / *c as f64 > FILLS_COLUMN - f64::EPSILON);
    let short_lines = !fills(&fill, &chars);
    let entries = entries_in_columns(text, &column_of, n, em);
    // Short pieces beside paragraphs that wrap at the column's measure (a flow chart's answers
    // beside its questions) are the column's own, unless the rows pair across the gutter as a
    // table's cells do.
    let own_pieces = short_lines && !entries && fills(&wrapped_fill, &wrapped_chars) && aligned_rows(text, &column_of, em) <= PAIRED;
    if short_lines && !entries && !own_pieces {
        return None;
    }
    // A tagged table row (ISO 32000-2 §14.8.4.8.2, `TR`) whose cells stand side by side across a
    // gutter, on one line, is a table, not columns. A table whose rows each stand in one column,
    // or whose cell carries on in the next column as a column's text does, flows through the
    // columns; one in a band (a title beside an introduction) flows there, in one column. An index
    // the tags set as one table is still its columns of entries.
    let mut cells: Vec<(u32, u32, usize, [f64; 4])> = text
        .iter()
        .filter_map(|b| match part_of(&b.rect) {
            Some(Part::Column(k)) => b.cell.map(|c| (c.table, c.row, k, first_row(b))),
            _ => None,
        })
        .collect();
    cells.sort_by_key(|c| (c.0, c.1, c.2));
    if !entries && row_across(&cells) {
        // A table whose row stands across a gutter is one object across the columns, as a ruled
        // table across one is: the page is columns when it stands above or below them, in a
        // band, as text across a gutter may. Looked at once, with those tables across.
        return match tagged_across(text, &cells, &side) {
            Some(boxes) if tagged.is_empty() && !boxes.is_empty() => split(page, text, grids, n, &boxes),
            _ => None,
        };
    }
    // Columns are wide enough for running text.
    let starts = std::iter::once(left).chain(edges.iter().map(|e| e[1]));
    let ends = edges.iter().map(|e| e[0]).chain(std::iter::once(right));
    if starts.zip(ends).any(|(a, z)| z - a < MIN_COLUMN * em) {
        return None;
    }
    // A rule or a filled box across a gutter between the columns' text joins the two sides:
    // they are a table's cells, not columns.
    let column_y = text
        .iter()
        .filter(|b| matches!(part_of(&b.rect), Some(Part::Column(_))))
        .fold(None, |acc: Option<[f64; 2]>, b| Some(acc.map_or([b.rect[1], b.rect[3]], |[l, h]| [l.min(b.rect[1]), h.max(b.rect[3])])));
    // The top of the columns' running text: the highest of their blocks that is no heading (by
    // the rule the export sets headings with, `layout::level`). A rule or a box above it, with at
    // most a heading over it, is a title's (its underline, its band) over the columns.
    let body_top = text
        .iter()
        .filter(|b| matches!(part_of(&b.rect), Some(Part::Column(_))) && level(b, em, false) == 0)
        .map(|b| b.rect[3])
        .fold(f64::NEG_INFINITY, f64::max);
    let over_body = |r: &[f64; 4]| body_top.is_finite() && r[1] >= body_top - 0.5;
    // Columns start together, under what stands above them: a rule across every gutter with the
    // columns' text above it in at most one column, whichever it is, is the foot of the band
    // above, though that column's text goes on above it (a title and an introduction set over
    // one column, as an index's title is over the first, or over the last in right-to-left text).
    let mut column_tops = vec![f64::NEG_INFINITY; n];
    for b in text {
        if let Some(Part::Column(k)) = part_of(&b.rect)
            && let Some(t) = column_tops.get_mut(k)
        {
            *t = t.max(b.rect[3]);
        }
    }
    let heads_columns = |r: &[f64; 4]| n > 1 && column_tops.iter().filter(|t| t.is_finite() && **t > r[1] + 0.5).count() <= 1;
    let first_gutter = edges.first().map_or(f64::INFINITY, |e| e[0]);
    let last_gutter = edges.last().map_or(f64::NEG_INFINITY, |e| e[1]);
    let across = |r: &&[f64; 4]| r.iter().all(|v| v.is_finite()) && r[3] - r[1] <= RULE_THICK && r[0] < first_gutter && r[2] > last_gutter;
    let joins = |r: &[f64; 4]| {
        r.iter().all(|v| v.is_finite())
            && edges.iter().any(|e| r[0] < e[0] && r[2] > e[1])
            && column_y.is_some_and(|[l, h]| r[3] >= l - 0.5 && r[1] <= h + 0.5)
            && !over_body(r)
    };
    // A rule across an index's columns (under its title, set among the first entries) parts
    // nothing.
    if (!entries && page.rules.iter().any(|r| joins(r) && !(across(&r) && heads_columns(r)))) || page.fills.iter().any(|f| joins(&f.rect)) {
        return None;
    }
    // A picture across a gutter between the columns is not columns. (A table across one has
    // cells that don't fill their column, [`FILLS_COLUMN`]; the lines of columns side by side can
    // look like a table's rows, so table detection is no test.)
    if page.images.iter().any(|im| finite(&im.rect) && part_of(&im.rect).is_none()) {
        return None;
    }
    // An index's title stands over its first column, above a rule across all of them: it is the
    // band above, as the rule is its underline and the columns start under it.
    // Under some of the column text (below the highest bottom of a column's block): not a rule
    // over the page.
    let highest_bottom =
        text.iter().filter(|b| entries && matches!(part_of(&b.rect), Some(Part::Column(_)))).map(|b| b.rect[1]).fold(f64::NEG_INFINITY, f64::max);
    let title_rule = page.rules.iter().filter(|_| entries).filter(across).map(|r| r[1]).filter(|y| *y <= highest_bottom).reduce(f64::max);
    // Any page's title over its columns, above a rule across all of them and the columns' running
    // text, or above one that all the columns but one start under, is the band above: the lowest
    // such rule ends it.
    let title_rule =
        title_rule.or_else(|| page.rules.iter().filter(across).filter(|r| over_body(r) || heads_columns(r)).map(|r| r[1]).reduce(f64::min));
    let place = |r: &[f64; 4]| if title_rule.is_some_and(|y| r[1] >= y - 0.5) { Some(Part::Top) } else { part_of(r) };
    // A block with a place but in no part (text across a gutter has none here; a block with no
    // text may) goes with the top band, where it does no harm.
    let block_parts = block_parts(&page.blocks, &|b: &Block| finite(&b.rect).then(|| place(&b.rect).unwrap_or(Part::Top)));
    let part = |want: Part| Page {
        blocks: page.blocks.iter().zip(&block_parts).filter(|(_, p)| **p == want).map(|(b, _)| b.clone()).collect(),
        images: page.images.iter().filter(|im| finite(&im.rect).then(|| place(&im.rect)).flatten().unwrap_or(Part::Top) == want).cloned().collect(),
        ..page.clone()
    };
    let mut columns: Vec<Page> = (0..n).map(|k| part(Part::Column(k))).collect();
    if entries {
        for column in &mut columns {
            run_on_entries(&mut column.blocks, em);
        }
    }
    Some(Split { top: part(Part::Top), columns, bottom: part(Part::Bottom), gutters: edges, entries })
}

/// What a block belongs to in a Tagged PDF's structure (ISO 32000-2 §14.8.4.8.2): its cell, its
/// paragraph, its table row and its table, nearest first.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Holder {
    Cell(u32, u32, u32),
    Element(u32),
    Row(u32, u32),
    Table(u32),
}

/// The holders of `b`, nearest first ([`Holder`]).
fn holders(b: &Block) -> impl Iterator<Item = Holder> {
    let cell = b.cell.map(|c| [Holder::Cell(c.table, c.row, c.cell), Holder::Row(c.table, c.row), Holder::Table(c.table)]);
    let [cell, row, table] = cell.map_or([None; 3], |h| h.map(Some));
    [cell, b.element.map(Holder::Element), row, table].into_iter().flatten()
}

/// The part of the page each of `blocks` goes to, `placed` giving the part of a block with a place
/// of its own, `None` for one with no extent (a zero-size mark, a box that isn't finite), which
/// has no place to tell its part by: it goes where the content it reads with does, that of its
/// nearest holder in the tagged structure that has a place ([`holders`]), else that of the block
/// before it in the content's order, else the one after; with none, the band above.
fn block_parts(blocks: &[Block], placed: &dyn Fn(&Block) -> Option<Part>) -> Vec<Part> {
    let own: Vec<Option<Part>> = blocks.iter().map(placed).collect();
    let mut held: std::collections::HashMap<Holder, Part> = std::collections::HashMap::new();
    for (b, p) in blocks.iter().zip(&own) {
        if let Some(p) = p {
            for h in holders(b) {
                held.entry(h).or_insert(*p);
            }
        }
    }
    let before: Vec<Option<Part>> = own.iter().scan(None, |last, p| Some(std::mem::replace(last, p.or(*last)))).collect();
    let mut after: Vec<Option<Part>> = own.iter().rev().scan(None, |next, p| Some(std::mem::replace(next, p.or(*next)))).collect();
    after.reverse();
    blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let near = || before.get(i).copied().flatten().or_else(|| after.get(i).copied().flatten());
            own.get(i).copied().flatten().or_else(|| holders(b).find_map(|h| held.get(&h).copied())).or_else(near).unwrap_or(Part::Top)
        })
        .collect()
}

/// An index or a list of short entries in columns has at least this many lines in each column.
const MIN_ENTRIES: usize = 12;
/// An entry starts at its column's left edge, or a sub-entry at most this many ems in from it.
const ENTRY_INDENT: f64 = 2.5;
/// A line that starts more than this many ems right of the line before it is indented under it
/// (a sub-entry, or an entry's runover line): the left edges of lines set flush differ by far
/// less, and an indent is an em or more.
const RUNOVER_INDENT: f64 = 0.5;
/// At least this share of a column's entries start at its left edge ([`ENTRY_INDENT`]) with a
/// letter: entries are words, not the figures of a table's rows.
const AT_EDGE: f64 = 0.85;
/// At least this share of a column's entries end in a page reference (a figure): an index entry's.
const REFERENCES: f64 = 0.5;
/// A word this many ems or more past the text before it on its line starts another entry beside
/// it: the line is in two columns.
const ENTRY_GAP: f64 = 2.0;
/// The leading of the columns differs by at most this ratio: entries set alike in each.
const PITCH_SPREAD: f64 = 1.2;

/// Whether the column text of `text` (`column_of` gives a block's column of `n`, `None` for a
/// band's) is an index, a table of contents or a list of short entries in columns: each column
/// holds many lines ([`MIN_ENTRIES`]), nearly all its entries starting at the column's left edge
/// with a word and half or more ending in a page reference, and the columns are set with about
/// the same leading. A form's labels and values, a table's rows of figures and a few lines side
/// by side are not.
fn entries_in_columns(text: &[&Block], column_of: &dyn Fn(&[f64; 4]) -> Option<usize>, n: usize, em: f64) -> bool {
    let mut pitches = Vec::with_capacity(n);
    for k in 0..n {
        let mut blocks: Vec<&Block> = text.iter().copied().filter(|b| column_of(&b.rect) == Some(k)).collect();
        let mid = |b: &Block| (b.rect[1] + b.rect[3]) / 2.0;
        blocks.sort_by(|a, b| mid(b).total_cmp(&mid(a)));
        // The column's lines, top down: the blocks on the first one's line.
        let mut lines: Vec<Vec<&Block>> = Vec::new();
        for b in blocks {
            match lines.last_mut() {
                Some(line) if line.first().is_some_and(|a| same_line(a.rect, b.rect)) => line.push(b),
                _ => lines.push(vec![b]),
            }
        }
        // A line set as a heading by the rule the export sets headings with (`layout::level`) is
        // the head of the entries under it (a column's head, an index's letter), not an entry.
        lines.retain(|line| !line.iter().all(|b| level(b, em, false) > 0));
        if lines.len() < MIN_ENTRIES {
            return false;
        }
        // Two entries side by side on a line are two columns, not one.
        let side_by_side = |line: &mut Vec<&Block>| {
            line.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
            line.windows(2)
                .any(|w| matches!(w, [a, b] if b.rect[0] - a.rect[2] > ENTRY_GAP * em && b.text.trim_start().starts_with(char::is_alphabetic)))
        };
        if lines.iter_mut().any(side_by_side) {
            return false;
        }
        let left = lines.iter().flatten().map(|b| b.rect[0]).fold(f64::INFINITY, f64::min);
        let starts_entry = |line: &[&Block]| {
            line.iter()
                .min_by(|a, b| a.rect[0].total_cmp(&b.rect[0]))
                .is_some_and(|b| b.rect[0] - left <= ENTRY_INDENT * em && b.text.trim_start().starts_with(char::is_alphabetic))
        };
        let ends_in_reference =
            |line: &[&Block]| line.iter().max_by(|a, b| a.rect[2].total_cmp(&b.rect[2])).is_some_and(|b| super::flow::ends_in_reference(&b.text));
        // An entry's runover lines, indented under its first while it has not reached its
        // reference, carry the entry on: the entry is from its first line to its last.
        let start = |line: &[&Block]| line.iter().map(|b| b.rect[0]).fold(f64::INFINITY, f64::min);
        let mut entries: Vec<(&[&Block], &[&Block])> = Vec::new();
        for line in &lines {
            match entries.last_mut() {
                Some((_, last)) if !ends_in_reference(last) && start(line) - start(last) > RUNOVER_INDENT * em => *last = line,
                _ => entries.push((line, line)),
            }
        }
        let at_edge = entries.iter().filter(|(first, _)| starts_entry(first)).count();
        let referenced = entries.iter().filter(|(_, last)| ends_in_reference(last)).count();
        let share = |m: usize| m as f64 / entries.len().max(1) as f64;
        if share(at_edge) < AT_EDGE || share(referenced) < REFERENCES {
            return false;
        }
        // The leading ([`leading`]), which leaves out the space set between entries or groups of
        // them, as a column may space its entries out to fill its height.
        let steps = lines.windows(2).filter_map(|w| Some(mid(w.first()?.first()?) - mid(w.get(1)?.first()?)));
        let Some(pitch) = leading(steps, em) else { return false };
        pitches.push(pitch);
    }
    let (low, high) = pitches.iter().fold((f64::INFINITY, 0.0f64), |(l, h), p| (l.min(*p), h.max(*p)));
    low > 0.0 && high <= low * PITCH_SPREAD
}

/// In the `blocks` of a column of index entries, each page reference set a little after the
/// entry it follows on its line (more than a word space, up to [`ENTRY_GAP`] `em`) moves up to
/// where that text ends, so it runs on in the entry's paragraph ("Alimony paid 95") instead of
/// standing in a column of a table of its own. A reference that opens with a figure or a
/// bracket keeps a word space before it. A Tagged PDF may set each column of an index as a table,
/// an entry and its references a row: the entries are lines that flow in their column, and they
/// lose their cells.
fn run_on_entries(blocks: &mut [Block], em: f64) {
    for b in blocks.iter_mut() {
        b.cell = None;
    }
    let mid = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    let mut order: Vec<usize> = (0..blocks.len()).filter(|&i| blocks.get(i).is_some_and(|b| finite(&b.rect))).collect();
    let rect = |i: usize| blocks.get(i).map_or([0.0; 4], |b| b.rect);
    order.sort_by(|&a, &b| mid(&rect(b)).total_cmp(&mid(&rect(a))));
    let mut lines: Vec<Vec<usize>> = Vec::new();
    for i in order {
        match lines.last_mut() {
            Some(line) if line.first().is_some_and(|&a| same_line(rect(a), rect(i))) => line.push(i),
            _ => lines.push(vec![i]),
        }
    }
    for mut line in lines {
        line.sort_by(|&a, &b| first_row_of(blocks, a)[0].total_cmp(&first_row_of(blocks, b)[0]));
        for pair in line.windows(2) {
            let [a, b] = pair else { continue };
            let end = blocks.get(*a).map_or(f64::NAN, |x| last_row(x)[2]);
            let Some(next) = blocks.get_mut(*b) else { continue };
            let gap = first_row(next)[0] - end;
            let reference = next.text.trim_start().starts_with(|c: char| !c.is_alphabetic());
            if reference && gap > 0.0 && gap <= ENTRY_GAP * em {
                next.space_around[0] |= next.text.trim_start().starts_with(|c: char| c.is_ascii_digit() || c == '(');
                if let Some(r) = next.row_boxes.first_mut() {
                    r[0] = end;
                }
                if next.row_boxes.len() <= 1 {
                    next.rect[0] = end;
                }
            }
        }
    }
}

/// The first row of block `i` of `blocks` ([`first_row`]); nowhere when there is no such block.
fn first_row_of(blocks: &[Block], i: usize) -> [f64; 4] {
    blocks.get(i).map_or([f64::NAN; 4], first_row)
}

/// The most pairs of cells of one row compared in [`row_across`]; past it the row is taken to
/// stand across a gutter, as the page keeps one column.
const ROW_BUDGET: usize = 1_000_000;

/// Whether a tagged table row of `cells` (each its table, row, column and first row's box,
/// sorted by table, row and column) has text in two columns on one line.
fn row_across(cells: &[(u32, u32, usize, [f64; 4])]) -> bool {
    rows_across(cells).is_none_or(|tables| !tables.is_empty())
}

/// The tables of `cells` (as [`row_across`] takes them, sorted by table) with a row across a
/// gutter, each once; `None` past [`ROW_BUDGET`].
fn rows_across(cells: &[(u32, u32, usize, [f64; 4])]) -> Option<Vec<u32>> {
    let mut budget = ROW_BUDGET;
    let mut tables: Vec<u32> = Vec::new();
    for (i, a) in cells.iter().enumerate() {
        for b in cells.iter().skip(i + 1).take_while(|b| (b.0, b.1) == (a.0, a.1)) {
            budget = budget.saturating_sub(1);
            if budget == 0 {
                return None;
            }
            if b.2 != a.2 && same_line(a.3, b.3) && tables.last() != Some(&a.0) {
                tables.push(a.0);
            }
        }
    }
    Some(tables)
}

/// The box of each tagged table of `text`, by its number: that of all its cells' text.
fn tagged_tables(text: &[&Block]) -> std::collections::BTreeMap<u32, [f64; 4]> {
    let mut boxes = std::collections::BTreeMap::new();
    for b in text {
        let (Some(c), r) = (b.cell, b.rect) else { continue };
        boxes.entry(c.table).and_modify(|a: &mut [f64; 4]| *a = [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])]).or_insert(r);
    }
    boxes
}

/// The boxes of the tagged tables of `text` with a row across a gutter ([`rows_across`] of
/// `cells`) that stand above all the text in a column or below all of it (`side` gives a box's
/// column, `None` across a gutter), where a band may. A table with column text above and below it
/// stands between the columns' text, and the page is not columns. `None` past [`ROW_BUDGET`].
fn tagged_across(text: &[&Block], cells: &[(u32, u32, usize, [f64; 4])], side: &dyn Fn(&[f64; 4]) -> Option<usize>) -> Option<Vec<[f64; 4]>> {
    let tables = rows_across(cells)?;
    if tables.len().saturating_mul(text.len()) > ROW_BUDGET {
        return None;
    }
    let boxes = tagged_tables(text);
    let in_table = |b: &Block, t: u32| b.cell.is_some_and(|c| c.table == t);
    let across = tables.iter().filter_map(|&t| {
        let table = *boxes.get(&t)?;
        // Whether all the column text is above the table, and whether all of it is below.
        let column = text.iter().filter(|b| !in_table(b, t) && side(&b.rect).is_some());
        let (over, under) = column.fold((true, true), |(o, u), b| (o && b.rect[1] >= table[3] - 0.5, u && b.rect[3] <= table[1] + 0.5));
        (over || under).then_some(table)
    });
    Some(across.collect())
}

/// Rows on two sides of a gutter whose bottoms are at most this many ems apart stand on one
/// baseline, as the cells of a table's row do. The bottom of a row's box is its baseline less the
/// descent of its face, 0.2 to 0.3 em in text faces (ISO 32000-2 §9.8.1, `Descent`), so rows on
/// one baseline in two faces differ by a tenth of an em or less, and the lines of a paragraph
/// are a pitch, an em or more, apart.
const ON_BASELINE: f64 = 0.15;

/// A table pairs most of its rows across a gutter: more than this share of them
/// ([`aligned_rows`]). Columns set each on its own pair a row only where their lines happen to
/// meet, about twice [`ON_BASELINE`] in a pitch, a quarter of their rows; on a page set to one
/// baseline grid, more, which leaves such pages to the other tests.
const PAIRED: f64 = 0.5;

/// The share of the rows of the column text of `text` (`column_of` gives a block's column, `None`
/// for a band's) that stand on one baseline ([`ON_BASELINE`]) with a row in another column.
fn aligned_rows(text: &[&Block], column_of: &dyn Fn(&[f64; 4]) -> Option<usize>, em: f64) -> f64 {
    let mut rows: Vec<(f64, usize)> = Vec::new();
    for b in text {
        let Some(k) = column_of(&b.rect) else { continue };
        if b.row_boxes.is_empty() {
            rows.push((b.rect[1], k));
        } else {
            rows.extend(b.row_boxes.iter().map(|r| (r[1], k)));
        }
    }
    rows.retain(|(y, _)| y.is_finite());
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    let tol = ON_BASELINE * em;
    // Rows are sorted by their bottoms: those within the tolerance of row `i` are its neighbours.
    let paired = (0..rows.len())
        .filter(|&i| {
            let Some(&(y, k)) = rows.get(i) else { return false };
            let from = rows.partition_point(|(z, _)| *z < y - tol);
            rows.iter().skip(from).take_while(|(z, _)| *z <= y + tol).any(|(_, c)| *c != k)
        })
        .count();
    paired as f64 / rows.len().max(1) as f64
}

/// The most pairs of a band split and a column block weighed in choosing the bands; past it the
/// bands split at the middle of the text.
const BAND_BUDGET: usize = 4_000_000;

/// Where the bands above and below the columns end: the bottom of the band above (the lowest
/// bottom edge of the text across a gutter that belongs to it) and the top of the band below,
/// from the page's `text` and the column each block stands in (`None` across a gutter).
///
/// The text across a gutter splits into the band above and the band below at one height. The
/// split is the one that leaves the most column characters between the bands: a page whose
/// full-width figures and captions fill its upper two thirds sets its columns below them, and a
/// split at the middle of the text would put the captions low on the page, and the columns under
/// them, in the band below. On a tie the middle of the text decides.
fn bands(text: &[&Block], side: &dyn Fn(&[f64; 4]) -> Option<usize>) -> (Option<f64>, Option<f64>) {
    let (high, low) = text.iter().fold((f64::NEG_INFINITY, f64::INFINITY), |(h, l), b| (h.max(b.rect[3]), l.min(b.rect[1])));
    let middle = (high + low) / 2.0;
    let centre = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    // Across a gutter, highest first; the column blocks with their characters.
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
            .filter(|(r, _)| !top.is_some_and(|c| in_top(r, c)) && !bottom.is_some_and(|c| in_bottom(r, c)))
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

/// Where the band below the columns starts, given that it starts at `cut` (from [`bands`]): at a
/// heading set at the foot of a column, under all the columns' running text, nearer the band than
/// that text, when there is one. A heading is set closer to the text it heads than to the text
/// before it; under the last of the columns' text, what it heads is the band below (a chart's
/// title over the chart set across the page under the columns), not a column's text, which it
/// would interrupt where one column carries on into the next. `side` gives a box's column (`None`
/// across a gutter), `top` where the band above ends; `em` is the body size the export sets
/// headings by (`layout::level`).
fn band_head(text: &[&Block], side: &dyn Fn(&[f64; 4]) -> Option<usize>, top: Option<f64>, cut: f64, em: f64) -> f64 {
    let in_columns = |r: &[f64; 4]| side(r).is_some() && !top.is_some_and(|t| in_top(r, t)) && !in_bottom(r, cut);
    let column: Vec<&Block> = text.iter().copied().filter(|b| in_columns(&b.rect)).collect();
    // The lowest bottom of the columns' running text.
    let lowest = column.iter().filter(|b| level(b, em, false) == 0).map(|b| b.rect[1]).fold(f64::INFINITY, f64::min);
    column
        .iter()
        .filter(|b| level(b, em, false) > 0 && b.rect[3] <= lowest + 0.5 && b.rect[1] - cut < lowest - b.rect[3])
        .map(|b| b.rect[3])
        .fold(cut, f64::max)
}

/// Whether box `r` belongs to the band above the columns, which ends at `cut`: it stands above
/// the cut, or beside the band's lowest text with most of its height above it (a title in the
/// first column that reaches a little lower than the text across the other columns beside it).
fn in_top(r: &[f64; 4], cut: f64) -> bool {
    r[1] >= cut - 0.5 || (r[1] + r[3]) / 2.0 > cut
}

/// Whether box `r` belongs to the band below the columns, which starts at `cut`: as [`in_top`].
fn in_bottom(r: &[f64; 4], cut: f64) -> bool {
    r[3] <= cut + 0.5 || (r[1] + r[3]) / 2.0 < cut
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Top,
    /// The column of this number, from the left.
    Column(usize),
    Bottom,
}

/// Where gutter `j` (from 0) of `n` columns is looked for, as shares of the text's width: the
/// [`MIDDLE`] for two columns; for more, a share as much narrower around the gutter's place.
fn window(j: usize, n: usize) -> [f64; 2] {
    if n <= 2 {
        return MIDDLE;
    }
    let n = n as f64;
    let (centre, half) = ((j as f64 + 1.0) / n, (MIDDLE[1] - MIDDLE[0]) / n);
    [centre - half, centre + half]
}

/// Whether the middle of box `r` lies in one of `grids`: a block in a ruled table's cells.
fn centred_in(r: &[f64; 4], grids: &[&[f64; 4]]) -> bool {
    let (x, y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    grids.iter().any(|g| (g[0]..=g[2]).contains(&x) && (g[1]..=g[3]).contains(&y))
}

/// The blocks of `text` (from `left`, `width` wide) in which the gutters of `n` columns are looked
/// for: those of the stretch of the page between two blocks that span every place a gutter may be
/// ([`window`]; a title, a full-width caption) that holds the most characters. A block across all
/// of them doesn't tell where a gutter is; one that reaches only part of the way across, as a
/// listing set full width above the columns does, would hide the gutter between columns set below
/// it. A block in the cells of a ruled table (`grids`) that spans them all is part of one object
/// across them, as a block that spans them is, and so, with `tagged`, is one in a tagged table
/// whose row stands across them all ([`tagged_spanning`]).
fn slab<'a>(text: &[&'a Block], grids: &[[f64; 4]], left: f64, width: f64, n: usize, tagged: bool) -> Vec<&'a Block> {
    let (from, to) = (left + window(0, n)[0] * width, left + window(n.saturating_sub(2), n)[1] * width);
    let tagged = if tagged { tagged_spanning(text, from, to) } else { Vec::new() };
    let wide: Vec<&[f64; 4]> = grids.iter().chain(&tagged).filter(|g| g[0] <= from && g[2] >= to).collect();
    let spans = |b: &Block| (b.rect[0] <= from && b.rect[2] >= to) || centred_in(&b.rect, &wide);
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

/// The boxes ([`tagged_tables`]) of the tagged tables of `text` with a row (ISO 32000-2
/// §14.8.4.8.2, `TR`) whose cells stand side by side from `from` or before it to `to` or past it:
/// a table across every place a gutter may be, one object, as a ruled table across them is. A
/// table whose rows each stand in one column (an index's entries, a column's own table) is not.
fn tagged_spanning(text: &[&Block], from: f64, to: f64) -> Vec<[f64; 4]> {
    let rows = tagged_rows(text);
    let mut spanning: Vec<u32> = rows.iter().filter(|(_, r)| r.3 && r.0 <= from && r.1 >= to).map(|((t, _), _)| *t).collect();
    spanning.dedup();
    let boxes = tagged_tables(text);
    spanning.iter().filter_map(|t| boxes.get(t).copied()).collect()
}

/// The rows of the tagged tables of `text`, by table and row number: how far left and right their
/// cells' text reaches, the first cell's number, and whether the row has another cell (side by
/// side with it, or under it).
type TaggedRows = std::collections::BTreeMap<(u32, u32), (f64, f64, u32, bool)>;

/// The [`TaggedRows`] of `text`.
fn tagged_rows(text: &[&Block]) -> TaggedRows {
    let mut rows = TaggedRows::new();
    for b in text {
        let Some(c) = b.cell else { continue };
        rows.entry((c.table, c.row))
            .and_modify(|r| *r = (r.0.min(b.rect[0]), r.1.max(b.rect[2]), r.2, r.3 || r.2 != c.cell))
            .or_insert((b.rect[0], b.rect[2], c.cell, false));
    }
    rows
}

/// The page's natural word space (points): the median gap between the words of the last rows of
/// the paragraphs of `text` that wrap, wider than a left-out space ([`WORD_GAP`]: the letter gaps
/// of text set a glyph at a time are not word spaces). A justified paragraph stretches the spaces
/// of every row but its last, which is set at the face's natural spacing (and ragged), so those
/// rows tell the space that [`GUTTER_SPACES`] counts in. A page with no such row (lines set one
/// to a block) gives the median over all its rows. `None` when no row's words are known.
fn word_space(text: &[&Block]) -> Option<f64> {
    let (mut natural, mut all): (Vec<f64>, Vec<f64>) = (Vec::new(), Vec::new());
    'rows: for b in text {
        let last = b.row_words.len().saturating_sub(1);
        for (k, row) in b.row_words.iter().enumerate() {
            for w in row.windows(2) {
                if all.len() >= MAX_SPACES {
                    break 'rows;
                }
                if let [a, z] = w {
                    let gap = z[0] - a[2];
                    if gap.is_finite() && gap > WORD_GAP * b.size {
                        all.push(gap);
                        if k == last && last > 0 {
                            natural.push(gap);
                        }
                    }
                }
            }
        }
    }
    let mut spaces = if natural.is_empty() { all } else { natural };
    spaces.sort_by(f64::total_cmp);
    spaces.get(spaces.len() / 2).copied()
}

/// The gutters of `n` columns in `text` (from `left`, `width` wide), left to right, as
/// `[start, end]`: in each gutter's [`window`], the widest strip that the fewest characters
/// cross, at least [`GUTTER_SPACES`] of the page's word spaces wide (and [`MIN_GUTTER`] `em`, or
/// [`UNMEASURED_GUTTER`] `em` when the spaces are not known). `None` when one has no such strip
/// or two strips meet. The text of ruled tables (`grids`) is weighed as [`slab`] says.
///
/// Where the text shows no gutters, they are looked for again with each tagged table whose row
/// stands across every place a gutter may be taken as one object, as a ruled table is: its cells,
/// set where the table's columns fall, cover the gutters of the page's columns beside it (a
/// booklet's table under the last lines of a chapter). A table whose rows' cells each stand in
/// one column hides no gutter; it is looked past only when there is none to find otherwise, as
/// the tags may set an index's lines across its columns as rows of one table.
fn gutters(text: &[&Block], grids: &[[f64; 4]], left: f64, width: f64, em: f64, n: usize) -> Option<Vec<[f64; 2]>> {
    gutters_in(text, grids, left, width, em, n, false).or_else(|| gutters_in(text, grids, left, width, em, n, true))
}

/// The gutters of [`gutters`], looked for past the tagged tables across the page when `tagged`.
fn gutters_in(text: &[&Block], grids: &[[f64; 4]], left: f64, width: f64, em: f64, n: usize, tagged: bool) -> Option<Vec<[f64; 2]>> {
    let narrowest = word_space(text).map_or(UNMEASURED_GUTTER * em, |s| (GUTTER_SPACES * s).max(MIN_GUTTER * em));
    let bins = (width.ceil() as usize).clamp(1, MAX_BINS);
    let step = width / bins as f64;
    let bin = |x: f64| (((x - left) / step).floor().max(0.0) as usize).min(bins);
    // A block covers every bin it reaches into: its end rounds up.
    let end_bin = |x: f64| (((x - left) / step).ceil().max(0.0) as usize).min(bins);
    // Characters over each bin, by a difference array.
    let mut diff = vec![0i64; bins + 1];
    for b in slab(text, grids, left, width, n, tagged) {
        let count = i64::try_from(b.text.chars().count()).unwrap_or(i64::MAX / 4);
        let (a, z) = (bin(b.rect[0]), end_bin(b.rect[2]));
        if let Some(d) = diff.get_mut(a) {
            *d = d.saturating_add(count);
        }
        if let Some(d) = diff.get_mut(z) {
            *d = d.saturating_sub(count);
        }
    }
    let mut cover = Vec::with_capacity(bins);
    let mut run = 0i64;
    for d in diff.iter().take(bins) {
        run = run.saturating_add(*d);
        cover.push(run);
    }
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(n.saturating_sub(1));
    for j in 0..n.saturating_sub(1) {
        let [lo, hi] = window(j, n);
        let strip = strip(&cover, bin(left + lo * width), bin(left + hi * width))?;
        let strip = [left + strip[0] as f64 * step, left + (strip[1] + 1) as f64 * step];
        // The strip's ends are whole bins inside the gap: it may be a bin narrower at either end.
        if strip[1] - strip[0] + 2.0 * step < narrowest || out.last().is_some_and(|g| g[1] > strip[0]) {
            return None;
        }
        out.push(strip);
    }
    Some(out)
}

/// The longest run of bins at the lowest `cover` in `from..to`, followed out beyond it, as the
/// first and last bin.
fn strip(cover: &[i64], from: usize, to: usize) -> Option<[usize; 2]> {
    let low = *cover.get(from..to)?.iter().min()?;
    let mut best: Option<[usize; 2]> = None;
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
        if best.is_none_or(|[ba, bz]| z - a > bz - ba) {
            best = Some([a, z]);
        }
        k = z + 1;
    }
    best
}
