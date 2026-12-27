// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Borderless tables among auto-tagged text objects, found from where their text sits.
//!
//! Single-line text objects on one baseline form a row; within a row, objects closer than one font
//! size join one chunk, and a wider gap separates two. Three or more consecutive rows of at least
//! two chunks, each at most [`ROW_GAP_EM`] font sizes below the one before and with a chunk that
//! overlaps or nearly touches a chunk of any row above it in the block, are a candidate; a row that
//! shares no column with the block starts another. A candidate's chunks' horizontal spans, merged
//! where they overlap or, from different rows, nearly touch, are its columns. A candidate is a
//! table when it has at least two columns, no row has two chunks in one column, every column holds
//! text in at least two rows, in each column at least two cells and at least half of them share a
//! left edge, a right edge or a centre to within [`ALIGN_EM`] font sizes, each column's cells
//! average at most [`MAX_MEAN_CELL_CHARS`] characters, and no other text lies among its rows: wrapped
//! text inside their bounds, or at their heights and drawn between its cells, wrapped texts that
//! each stand at one row's baseline for at least half of the rows, or text whose
//! place is unknown drawn between its cells. Otherwise it is not tagged as a table and is reported
//! for review (as is a wordy column, below). A column of prose lines set on the rows' baselines beside
//! a table therefore keeps the whole block from being a table. Prose lines short enough to stay within the
//! limit and left-aligned on those baselines look like cells, so a column whose cells average
//! [`SENTENCE_WORDS`] words or more is skipped as possible prose and reported for review, unless
//! the first row is a bold header and the cells under it average fewer words in some column: bold
//! subheadings over columns of prose are no header. Columns averaging under [`SENTENCE_WORDS`]
//! words are unaffected. Scripts that do not space words are counted by their characters.
//! Two columns, one holding only bullets or item numbers, are a list, as are columns that are all
//! lists side by side, and lines of text in columns set less than [`NARROW_GUTTER_EM`] font sizes
//! apart, in two or more columns, are columns of prose; none is tagged as a table.
//! Columns that may be two tables on shared baselines are reported too: the first row repeats the
//! same labels, or the columns on the left are drawn row by row before any on the right.
//! The first row is a header row when it is bold and the others are not, or when it is set apart
//! by a gap at least [`APART_RATIO`] times every other row gap. Ruling lines are not read, and
//! cells that span rows or columns are not recognised.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::autotag_roles::{Evidence, WORD_GAP_EM};

const MIN_ROWS: usize = 3;
/// A gap between two text objects on one line this many font sizes wide separates two cells.
const GUTTER_EM: f64 = 1.0;
/// Rows further apart than this many font sizes end a table.
pub(crate) const ROW_GAP_EM: f64 = 2.5;
/// Cell edges this many font sizes apart or less are aligned.
pub(crate) const ALIGN_EM: f64 = 0.25;
/// How far a column of wrapped cells may stand from the rows, as a multiple of the widest gap between
/// two cells of a row: a narrower cell than usual leaves a wider gap.
const WRAPPED_GAPS: f64 = 1.5;
/// Text this many font sizes or less from the rows is near them however tight their columns are.
const WRAPPED_EM: f64 = 6.0;
/// A column whose cells average more characters than this is prose.
pub(crate) const MAX_MEAN_CELL_CHARS: usize = 30;
/// Columns of lines set closer together than this many font sizes, with spaces in their text,
/// are columns of prose.
const NARROW_GUTTER_EM: f64 = 1.75;
/// A cell with more printed characters than this, spaces included, is a line of text when the
/// columns are [`NARROW_GUTTER_EM`] apart, in at least two columns.
const NARROW_CELL_CHARS: usize = 24;
/// A column whose filled cells (at least [`MIN_ROWS`]) average this many words or more may be prose
/// set beside a table, not cells.
const SENTENCE_WORDS: f64 = 2.5;
/// An item number is at most four characters in brackets with a full stop.
const MAX_MARKER_PIECES: usize = 7;
/// Text this many font sizes of the largest text on a line, up or down, is on the line.
const LINE_EM: f64 = 0.5;
const MAX_COLUMNS: usize = 32;
const MAX_ROWS: usize = 500;
/// A first row whose gap to the second is this many times every other gap is set apart.
pub(crate) const APART_RATIO: f64 = 1.5;

/// One detected table: rows top to bottom, each row's cells left to right, each cell the indices
/// of its text objects in the page's order (possibly none).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Grid {
    pub rows: Vec<Vec<Vec<usize>>>,
    pub header: bool,
}

/// A block of aligned rows: a table, or the reason it is not one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Candidate {
    /// `[x0, y0, x1, y1]` in user space around the rows' text.
    pub rect: [f64; 4],
    pub rows: usize,
    pub outcome: Result<Grid, &'static str>,
}

#[derive(Clone, Copy)]
struct Item<'a> {
    text: &'a str,
    index: usize,
    x0: f64,
    x1: f64,
    y: f64,
    size: f64,
    chars: usize,
    /// Characters shown, spaces included.
    printed: usize,
    bold: bool,
}

struct Chunk<'a> {
    x0: f64,
    x1: f64,
    items: Vec<Item<'a>>,
}

impl Chunk<'_> {
    fn sum(&self, of: fn(&Item) -> usize) -> usize {
        self.items.iter().fold(0, |n, i| n.saturating_add(of(i)))
    }

    /// Its text, with a space where a gap between two text objects separates words.
    fn text(&self) -> String {
        let mut text = String::new();
        let mut end = f64::INFINITY;
        for item in &self.items {
            if item.x0 - end >= WORD_GAP_EM * item.size {
                text.push(' ');
            }
            text.push_str(item.text);
            end = item.x1;
        }
        text
    }

    /// Whether it is an item of a list with its bullet or number: `1. Bolt`, or `1.` and `Bolt`
    /// set close together.
    fn listed(&self) -> bool {
        let text = self.text();
        let mut words = text.split_whitespace();
        (words.next().is_some_and(is_marker) && words.next().is_some()) || self.starts_with_marker()
    }

    /// Whether its first few text objects make up a bullet or an item number and others follow.
    fn starts_with_marker(&self) -> bool {
        let mut start = String::new();
        let before_last = self.items.len().saturating_sub(1);
        self.items.iter().zip(self.items.iter().skip(1)).take(before_last.min(MAX_MARKER_PIECES)).any(|(item, next)| {
            start.push_str(item.text);
            // `1`, `.` and `25` drawn touching are a decimal, not an item number and its text;
            // `a.` and `25 bolts` are.
            let whole = start.strip_suffix('.').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
            let decimal = whole && next.text.starts_with(|c: char| c.is_ascii_digit()) && next.x0 - item.x1 < WORD_GAP_EM * next.size;
            is_marker(&start) && !decimal
        })
    }

    /// Whether it is only a bullet or an item number, drawn whole or in pieces.
    fn marker(&self) -> bool {
        is_marker(&self.text()) || self.items.iter().all(|i| is_marker(i.text))
    }

    /// Its words in lower case: the same for a label however it is drawn in pieces, and different
    /// for `A B` and `AB`.
    fn label(&self) -> String {
        self.text().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }
}

struct Row<'a> {
    y: f64,
    size: f64,
    chunks: Vec<Chunk<'a>>,
}

/// What one column's filled cells hold.
#[derive(Clone)]
struct Column {
    /// Each filled cell's left and right edge.
    edges: Vec<(f64, f64)>,
    chars: usize,
    printed: usize,
    words: usize,
    /// Words, and filled cells, below the first row.
    under: (usize, usize),
    /// Every cell is only a bullet or an item number.
    markers: bool,
    /// Every cell is a whole item of a list.
    listed: bool,
}

impl Column {
    const EMPTY: Self = Self { edges: Vec::new(), chars: 0, printed: 0, words: 0, under: (0, 0), markers: true, listed: true };

    fn add(&mut self, chunk: &Chunk, first_row: bool) {
        let words = words(&chunk.text());
        self.edges.push((chunk.x0, chunk.x1));
        self.chars = self.chars.saturating_add(chunk.sum(|i| i.chars));
        self.printed = self.printed.saturating_add(chunk.sum(|i| i.printed));
        self.words = self.words.saturating_add(words);
        if !first_row {
            self.under = (self.under.0.saturating_add(words), self.under.1.saturating_add(1));
        }
        self.markers &= chunk.marker();
        self.listed &= chunk.listed();
    }
}

impl Row<'_> {
    fn span(&self) -> (f64, f64) {
        self.chunks.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), c| (lo.min(c.x0), hi.max(c.x1)))
    }
}

/// The table candidates among one page's text objects, top to bottom.
pub(crate) fn find<'a>(objects: impl IntoIterator<Item = &'a Evidence>) -> Vec<Candidate> {
    let (mut items, mut others) = (Vec::new(), Vec::new());
    for (index, e) in objects.into_iter().enumerate().filter(|(_, e)| e.paints()) {
        match e.place.filter(|_| e.lines == 1 && e.size > 0.0) {
            Some([x0, y, x1, _]) => items.push(Item {
                text: &e.text,
                index,
                x0,
                x1,
                y,
                size: e.size,
                chars: e.chars,
                printed: e.text.trim().chars().count(),
                bold: e.bold,
            }),
            None => others.push((index, e.place)),
        }
    }
    let rows = rows(items);
    let mut out = Vec::new();
    let mut block: Vec<&Row> = Vec::new();
    for row in &rows {
        let tabular = row.chunks.len() >= 2;
        let joins =
            tabular && block.last().is_none_or(|above| above.y - row.y <= ROW_GAP_EM * above.size.max(row.size) && shares_column(&block, row));
        if !joins {
            flush(&mut block, &others, &mut out);
        }
        if tabular {
            block.push(row);
        }
    }
    flush(&mut block, &others, &mut out);
    out
}

/// The words in `text`. In scripts written without spaces between words, three ideographs or kana,
/// or six letters of a South-East Asian script, count as one.
fn words(text: &str) -> usize {
    let sixths = |c: char| match c {
        '\u{3005}'..='\u{3007}' | '\u{3041}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' => 2,
        '\u{F900}'..='\u{FAFF}' | '\u{FF66}'..='\u{FF9F}' | '\u{20000}'..='\u{3FFFF}' => 2,
        '\u{E00}'..='\u{EFF}' | '\u{1000}'..='\u{109F}' | '\u{1780}'..='\u{17FF}' => 1,
        _ => 0usize,
    };
    text.split_whitespace().fold(0usize, |n, word| {
        let unspaced = word.chars().fold(0usize, |n, c| n.saturating_add(sixths(c)));
        n.saturating_add((unspaced.saturating_add(3) / 6).max(1))
    })
}

/// Whether `text` is only a bullet or an item number such as `1.`, `a)` or `(iv)`. A `#` or `No.`
/// heading is not.
fn is_marker(text: &str) -> bool {
    const BULLETS: &str = "\u{2022}\u{25E6}\u{25AA}\u{25AB}\u{2023}\u{2043}\u{25CF}\u{25CB}\u{25A0}\u{25A1}\u{25BA}\u{25B6}\u{2013}\u{2014}\u{B7}-*";
    let t = text.trim();
    let mut chars = t.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return BULLETS.contains(c);
    }
    let body = t.trim_start_matches('(').trim_end_matches(['.', ')']);
    let letter = body.chars().count() == 1 && body.chars().all(char::is_alphabetic);
    let roman = body.chars().all(|c| "ivxIVX".contains(c));
    t != body && (1..=4).contains(&body.chars().count()) && (body.chars().all(|c| c.is_ascii_digit()) || letter || roman)
}

/// Whether a chunk of `row` overlaps a chunk of `block`, or comes within a gutter of one: a row
/// group in other columns is another table, not the same one with empty cells.
fn shares_column(block: &[&Row], row: &Row) -> bool {
    let gutter = GUTTER_EM * row.size;
    row.chunks.iter().any(|c| block.iter().flat_map(|r| &r.chunks).any(|o| c.x0 < o.x1 + gutter && o.x0 < c.x1 + gutter))
}

/// Whether `item` shares the baseline of the largest text on `line`, or is a mark raised or lowered
/// from it: a mark stands clear of the text it belongs to, so is compared with the larger size.
fn on_line(line: &[Item], item: &Item) -> bool {
    line.iter().rev().max_by(|a, b| a.size.total_cmp(&b.size)).is_some_and(|base| {
        let (away, small) = ((base.y - item.y).abs(), LINE_EM * base.size.min(item.size));
        let clear = item.x0.max(base.x0) >= item.x1.min(base.x1) - small;
        away <= small || (clear && away <= LINE_EM * base.size.max(item.size))
    })
}

/// Text lines top to bottom, each split into chunks at gaps of a gutter's width.
fn rows(mut items: Vec<Item<'_>>) -> Vec<Row<'_>> {
    items.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x0.total_cmp(&b.x0)));
    let mut lines: Vec<Vec<Item>> = Vec::new();
    for item in items {
        match lines.last_mut() {
            Some(line) if on_line(line, &item) => line.push(item),
            _ => lines.push(vec![item]),
        }
    }
    lines
        .into_iter()
        .map(|mut line| {
            line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let size = line.iter().map(|i| i.size).fold(0.0, f64::max);
            let y = line.first().map_or(0.0, |i| i.y);
            let mut chunks: Vec<Chunk> = Vec::new();
            for item in line {
                match chunks.last_mut() {
                    Some(c) if item.x0 - c.x1 < GUTTER_EM * item.size => {
                        c.x1 = c.x1.max(item.x1);
                        c.items.push(item);
                    }
                    _ => chunks.push(Chunk { x0: item.x0, x1: item.x1, items: vec![item] }),
                }
            }
            Row { y, size, chunks }
        })
        .collect()
}

/// Records `block` as a candidate when it has enough rows. `others` are the page's text objects
/// that are not one placed line, by index and place if known.
fn flush(block: &mut Vec<&Row>, others: &[(usize, Option<[f64; 4]>)], out: &mut Vec<Candidate>) {
    if block.len() >= MIN_ROWS {
        let rect = block.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |[x0, y0, x1, y1], r| {
            let (lo, hi) = r.span();
            [x0.min(lo), y0.min(r.y), x1.max(hi), y1.max(r.y + r.size)]
        });
        let outcome = if block.len() > MAX_ROWS {
            Err("it has more than 500 rows")
        } else if intruded(block, rect, others) {
            Err("other text lies among its rows")
        } else {
            grid(block)
        };
        out.push(Candidate { rect, rows: block.len(), outcome });
    }
    block.clear();
}

/// Whether text that is not a cell would be read out of place. That is a wrapped text object inside
/// the rows' bounds, or at their heights and drawn between the first and last cell; text whose place
/// is unknown, drawn between the first and last cell; or a column of wrapped cells beside the rows.
/// Such a column is wrapped objects that each stand at one row's baseline, for at least half of the
/// rows, no further from them than [`WRAPPED_GAPS`] times their widest gap or [`WRAPPED_EM`], whichever is more.
fn intruded(block: &[&Row], [x0, y0, x1, y1]: [f64; 4], others: &[(usize, Option<[f64; 4]>)]) -> bool {
    let indices = || block.iter().flat_map(|r| r.chunks.iter().flat_map(|c| c.items.iter().map(|i| i.index)));
    let (Some(first), Some(last)) = (indices().min(), indices().max()) else { return false };
    let between = |index: usize| index > first && index < last;
    let among = others.iter().any(|&(index, place)| match place {
        Some([a0, b0, a1, b1]) => b1 >= y0 && b0 <= y1 && (between(index) || (a1 > x0 && a0 < x1)),
        None => between(index),
    });
    // The one row whose baseline the object stands at; a paragraph beside several rows, or none, has none.
    let gap = block.iter().flat_map(|r| r.chunks.windows(2)).filter_map(|w| w.split_first()?.1.first().zip(w.first()));
    let near = block.iter().map(|r| WRAPPED_EM * r.size).fold(0.0, f64::max);
    let reach = gap.map(|(right, left)| WRAPPED_GAPS * (right.x0 - left.x1)).fold(near, f64::max);
    let beside = |&(_, place): &(usize, Option<[f64; 4]>)| {
        let [_, b0, _, b1] = place.filter(|&[a0, _, a1, _]| a0 <= x1 + reach && a1 >= x0 - reach)?;
        let mut at = block.iter().enumerate().filter(|(_, r)| r.y >= b0 - ALIGN_EM * r.size && r.y <= b1 + ALIGN_EM * r.size);
        at.next().filter(|_| at.next().is_none()).map(|(i, _)| i)
    };
    let wrapped = others.iter().filter_map(beside).collect::<HashSet<_>>().len();
    among || wrapped.saturating_mul(2) >= block.len()
}

/// The block's columns and cells, or why it is not a table.
fn grid(rows: &[&Row]) -> Result<Grid, &'static str> {
    let mut sizes: Vec<f64> = rows.iter().map(|r| r.size).collect();
    sizes.sort_by(f64::total_cmp);
    let median = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
    let gutter = GUTTER_EM * median;
    let mut spans: Vec<(f64, f64, usize)> = rows.iter().enumerate().flat_map(|(at, r)| r.chunks.iter().map(move |c| (c.x0, c.x1, at))).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    // A span joins the column it overlaps, or one it nearly touches where its row has no cell yet:
    // two cells of one row are two columns.
    let mut columns: Vec<(f64, f64, HashSet<usize>)> = Vec::new();
    for (a, b, row) in spans {
        match columns.last_mut() {
            Some(c) if a < c.1 || (a < c.1 + gutter && !c.2.contains(&row)) => {
                c.1 = c.1.max(b);
                c.2.insert(row);
            }
            _ => columns.push((a, b, HashSet::from([row]))),
        }
    }
    if columns.len() < 2 {
        return Err("its columns do not line up from row to row");
    }
    if columns.len() > MAX_COLUMNS {
        return Err("it has more than 32 columns");
    }
    let mut cells = vec![vec![Vec::new(); columns.len()]; rows.len()];
    let mut held = vec![Column::EMPTY; columns.len()];
    for (at, (row, out)) in rows.iter().zip(cells.iter_mut()).enumerate() {
        for chunk in &row.chunks {
            let column = columns.iter().position(|c| chunk.x0 >= c.0 && chunk.x1 <= c.1).ok_or("a cell crosses two columns")?;
            let (Some(cell), Some(held)) = (out.get_mut(column), held.get_mut(column)) else {
                return Err("a cell crosses two columns");
            };
            if !cell.is_empty() {
                // A wider cell in another row spans both: cells that span columns are not read.
                return Err("a row has two cells in one column");
            }
            cell.extend(chunk.items.iter().map(|i| i.index));
            held.add(chunk, at == 0);
        }
    }
    let extents: Vec<(f64, f64)> = columns.iter().map(|c| (c.0, c.1)).collect();
    match not_a_table(rows, &cells, &extents, &held, median) {
        Some(reason) => Err(reason),
        None => Ok(Grid { rows: cells, header: header(rows) }),
    }
}

/// Why rows whose cells fall into `columns`, between `extents`, are not one table, if they are not.
fn not_a_table(rows: &[&Row], cells: &[Vec<Vec<usize>>], extents: &[(f64, f64)], columns: &[Column], median: f64) -> Option<&'static str> {
    if columns.iter().any(|c| c.edges.len() < 2) {
        return Some("a column has text in only one row");
    }
    if !columns.iter().all(|c| aligned(&c.edges, ALIGN_EM * median)) {
        return Some("its columns do not line up from row to row");
    }
    if columns.iter().any(|c| c.chars > MAX_MEAN_CELL_CHARS.saturating_mul(c.edges.len())) {
        return Some("its cells hold running text");
    }
    if columns.len() == 2 && columns.iter().any(|c| c.markers) {
        return Some("a column of bullets or item numbers beside one of text is a list");
    }
    if lists(columns) {
        return Some("its columns are lists set side by side");
    }
    if narrow_prose(extents, columns, median) {
        return Some("its columns are lines of text set close together");
    }
    if wordy(columns, bold_header(rows)) {
        return Some("a column of sentence-like lines may be prose beside the table");
    }
    if repeats_labels(rows, columns.len()) || drawn_in_halves(cells, columns.len()) {
        return Some("it may be two tables side by side");
    }
    None
}

/// Whether the columns are all lists: each holds whole items, or bullets or item numbers with the
/// items' text in the column after it.
fn lists(columns: &[Column]) -> bool {
    let mut rest = columns;
    loop {
        rest = match rest {
            [] => return true,
            [mark, text, after @ ..] if mark.markers && !text.markers => after,
            [items, after @ ..] if items.listed => after,
            _ => return false,
        };
    }
}

/// Whether a column may be prose: its cells average [`SENTENCE_WORDS`] words. Under a bold first
/// row only when every column's do.
fn wordy(columns: &[Column], bold_header: bool) -> bool {
    let sentences = |words: usize, cells: usize| words as f64 >= SENTENCE_WORDS * cells as f64;
    if bold_header {
        return columns.iter().all(|c| c.under.1 > 0 && sentences(c.under.0, c.under.1));
    }
    columns.iter().any(|c| c.edges.len() >= MIN_ROWS && sentences(c.words, c.edges.len()))
}

/// Whether the first row fills every column and says the same two or more labels over again, as
/// two tables with the same columns do.
fn repeats_labels(rows: &[&Row], columns: usize) -> bool {
    let Some(first) = rows.first().filter(|r| r.chunks.len() == columns) else { return false };
    let labels: Vec<String> = first.chunks.iter().map(Chunk::label).collect();
    let worded = labels.iter().any(|l| l.chars().any(char::is_alphabetic));
    worded && (2..=columns / 2).any(|n| columns.is_multiple_of(n) && labels.iter().zip(labels.iter().skip(n)).all(|(a, b)| a == b))
}

/// Whether the text of some two or more columns on the left is all drawn before the text of the
/// two or more to their right, though the left ones are not drawn column by column: one table is
/// drawn row by row across, or column by column throughout.
fn drawn_in_halves(cells: &[Vec<Vec<usize>>], columns: usize) -> bool {
    // The first and last text object of each column.
    let mut drawn = vec![(usize::MAX, 0usize); columns];
    for row in cells {
        for (span, cell) in drawn.iter_mut().zip(row) {
            for &index in cell {
                *span = (span.0.min(index), span.1.max(index));
            }
        }
    }
    let before = |left: &[(usize, usize)], right: &[(usize, usize)]| left.iter().map(|s| s.1).max() < right.iter().map(|s| s.0).min();
    (2..columns.saturating_sub(1)).any(|at| {
        let Some((left, right)) = drawn.split_at_checked(at) else { return false };
        before(left, right) && !left.windows(2).all(|w| w.split_at_checked(1).is_some_and(|(a, b)| before(a, b)))
    })
}

/// Whether every gutter between neighbouring columns, measured between the widest line of each, is
/// under [`NARROW_GUTTER_EM`] font sizes and at least two columns' cells average more than
/// [`NARROW_CELL_CHARS`] printed characters: lines of prose in columns, not cells. Short last lines
/// of paragraphs do not widen a gutter.
fn narrow_prose(extents: &[(f64, f64)], columns: &[Column], median: f64) -> bool {
    let limit = NARROW_GUTTER_EM * median;
    let gaps_narrow = extents.windows(2).all(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| b.0 - a.1 < limit));
    gaps_narrow && columns.iter().filter(|c| c.printed > NARROW_CELL_CHARS.saturating_mul(c.edges.len())).count() >= 2
}

/// Whether at least two of a column's cells, and at least half of them, share a left edge, a
/// right edge or a centre to within `tolerance`.
fn aligned(cells: &[(f64, f64)], tolerance: f64) -> bool {
    let edges: [fn((f64, f64)) -> f64; 3] = [|(a, _)| a, |(_, b)| b, |(a, b)| (a + b) / 2.0];
    let most = edges
        .into_iter()
        .map(|edge| {
            let mut at: Vec<f64> = cells.iter().map(|&c| edge(c)).collect();
            at.sort_by(f64::total_cmp);
            let (mut start, mut most) = (0usize, 0usize);
            for (end, &x) in at.iter().enumerate() {
                while at.get(start).is_some_and(|&first| x - first > tolerance) {
                    start = start.saturating_add(1);
                }
                most = most.max(end.saturating_add(1).saturating_sub(start));
            }
            most
        })
        .max()
        .unwrap_or(0);
    most >= 2 && most.saturating_mul(2) >= cells.len()
}

/// Whether the first row heads the table: bold over text that is not, or set apart by its gap.
fn header(rows: &[&Row]) -> bool {
    if bold_header(rows) {
        return true;
    }
    let gaps: Vec<f64> = rows.windows(2).filter_map(|w| Some(w.first()?.y - w.get(1)?.y)).collect();
    let Some((&under, others)) = gaps.split_first() else { return false };
    !others.is_empty() && others.iter().all(|&g| under >= APART_RATIO * g)
}

/// Whether the first row is bold and the others are not.
fn bold_header(rows: &[&Row]) -> bool {
    let bold_share = |rows: &[&Row]| {
        let (mut all, mut bold) = (0usize, 0usize);
        for item in rows.iter().flat_map(|r| r.chunks.iter().flat_map(|c| &c.items)) {
            all = all.saturating_add(item.chars);
            if item.bold {
                bold = bold.saturating_add(item.chars);
            }
        }
        (all > 0).then_some(bold as f64 / all as f64)
    };
    let (first, rest) = (rows.get(..1).unwrap_or_default(), rows.get(1..).unwrap_or_default());
    if let (Some(f), Some(r)) = (bold_share(first), bold_share(rest))
        && f >= 0.6
        && r < 0.3
    {
        return true;
    }
    false
}

/// The text objects, by index on the page, that the page's tables take as cells.
pub(crate) fn tabled(candidates: &[Candidate]) -> HashSet<usize> {
    candidates.iter().filter_map(|c| c.outcome.as_ref().ok()).flat_map(|g| g.rows.iter().flatten().flatten().copied()).collect()
}

/// Each table by its text object that comes first on the page, where its structure is written.
pub(crate) fn first_cells<'a>(grids: &[&'a Grid]) -> HashMap<usize, &'a Grid> {
    grids.iter().filter_map(|&g| g.rows.iter().flatten().flatten().min().map(|&first| (first, g))).collect()
}

/// The structure elements [`write`] made for one table.
pub(crate) struct Written {
    pub table: ObjRef,
    /// Each text object of the table, by index into the page's, with the cell that holds it and
    /// that cell's type.
    pub cells: Vec<(usize, ObjRef, &'static str)>,
}

fn element(kind: &str, parent: ObjRef) -> Dict {
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("StructElem"));
    d.set(b"S".to_vec(), Object::name(kind));
    d.set(b"P".to_vec(), Object::Ref(parent));
    d
}

/// Writes `Table` › `TR` › `TH`/`TD` under `parent` for `grid` on `page`. A cell's `/K` is the
/// marked-content ID of its text object, which is the object's index on the page, or an array of
/// them; an empty cell has none and is a `TD`, in the header row too. Header cells carry
/// `/Scope /Column`.
pub(crate) fn write(next: &mut Document, parent: ObjRef, page: ObjRef, grid: &Grid) -> Result<Written, crate::AutoTagError> {
    let mcid = |i: usize| i64::try_from(i).map(Object::Int).map_err(|_| crate::AutoTagError::TooManyPages);
    let table = next.add(Object::Null);
    let (mut rows, mut cells) = (Vec::with_capacity(grid.rows.len()), Vec::new());
    for (at, row) in grid.rows.iter().enumerate() {
        let tr = next.add(Object::Null);
        let mut kids = Vec::with_capacity(row.len());
        for objects in row {
            // A missing cell is an empty `TD`, in the header row too.
            let kind = if grid.header && at == 0 && !objects.is_empty() { "TH" } else { "TD" };
            let mut cell = element(kind, tr);
            cell.set(b"Pg".to_vec(), Object::Ref(page));
            match objects.as_slice() {
                [] => {}
                [one] => cell.set(b"K".to_vec(), mcid(*one)?),
                many => cell.set(b"K".to_vec(), Object::Array(many.iter().map(|&i| mcid(i)).collect::<Result<_, _>>()?)),
            }
            if kind == "TH" {
                let mut attributes = Dict::new();
                attributes.set(b"O".to_vec(), Object::name("Table"));
                attributes.set(b"Scope".to_vec(), Object::name("Column"));
                cell.set(b"A".to_vec(), Object::Dict(attributes));
            }
            let cell = next.add(cell);
            kids.push(Object::Ref(cell));
            cells.extend(objects.iter().map(|&i| (i, cell, kind)));
        }
        let mut tr_element = element("TR", table);
        tr_element.set(b"K".to_vec(), Object::Array(kids));
        next.set(tr, tr_element);
        rows.push(Object::Ref(tr));
    }
    let mut table_element = element("Table", parent);
    table_element.set(b"Pg".to_vec(), Object::Ref(page));
    table_element.set(b"K".to_vec(), Object::Array(rows));
    next.set(table, table_element);
    Ok(Written { table, cells })
}

#[cfg(test)]
mod tests {
    use super::{Item, on_line};
    use pdfcraft_cos::{Document, ObjRef, Object};

    use crate::tests::{pdf, stream};
    use crate::{AutoTagResult, Options, Rule, Status, autotag_text, check, table_candidates, tag_content, tags};

    /// One text object at `(x, y)` in 10 pt Helvetica (`F1`) or Helvetica-Bold (`F2`).
    fn cell(font: &str, x: f64, y: f64, text: &str) -> String {
        format!("BT /{font} 10 Tf {x} {y} Td ({text}) Tj ET ")
    }

    /// A row of cells at `y` with left edges at `xs`; an empty string leaves the cell out.
    fn row(font: &str, y: f64, xs: &[f64], texts: &[&str]) -> String {
        xs.iter().zip(texts).filter(|(_, t)| !t.is_empty()).map(|(&x, t)| cell(font, x, y, t)).collect()
    }

    /// A one-page document drawing `content`, with `extra` added to the page dictionary, in
    /// Helvetica (`F1`), Helvetica-Bold (`F2`) and a two-byte Type 0 font with no Unicode mapping
    /// (`F3`).
    fn page(content: &str, extra: &str) -> Document {
        pdf(
            &[
                "<< /Type /Catalog /Pages 2 0 R >>".into(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {extra} /Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >> >> >>"
                ),
                stream(content),
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".into(),
                "<< /Type /Font /Subtype /Type0 /BaseFont /House /Encoding /Identity-H /DescendantFonts [8 0 R] >>".into(),
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /House /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>".into(),
            ],
            "",
        )
    }

    const XS: [f64; 3] = [72.0, 200.0, 330.0];

    fn kinds(doc: &Document) -> Vec<String> {
        tags(doc).iter().map(|t| t.kind.clone()).collect()
    }

    /// The tagged-content and table rules that do not pass.
    fn not_passed(doc: &Document) -> Vec<(Rule, Status)> {
        let rules = [Rule::TaggedContent, Rule::TableRows, Rule::TableCells, Rule::TableHeaders, Rule::TableRegularity];
        let report = check(doc, &Options { rules: rules.into(), pages: None });
        rules.iter().filter_map(|&r| report.result(r).map(|x| (r, x.status))).filter(|(_, s)| *s != Status::Passed).collect()
    }

    /// The tag kinds of a document holding one table of three columns with these cells.
    fn table(cells: &[&str]) -> Vec<String> {
        let mut out = vec!["Document".to_string(), "Table".to_string()];
        for row in cells.chunks(3) {
            out.push("TR".into());
            out.extend(row.iter().map(|s| (*s).to_string()));
        }
        out
    }

    fn marked_content(doc: &Document) -> String {
        let page = pdfcraft_model::pages(doc).into_iter().next().unwrap();
        let contents = doc.resolve(page.dict.get(b"Contents").unwrap());
        let Object::Stream(s) = &*contents else { panic!("page content") };
        String::from_utf8(s.decoded_strict().unwrap()).unwrap()
    }

    #[test]
    fn three_rows_in_three_aligned_columns_are_a_table() {
        let content = [
            row("F1", 700.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 686.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].rows, found[0].columns, found[0].header, found[0].not_a_table), (3, 3, false, None));
        let mut doc = page(&content, "");
        assert_eq!(autotag_text(&mut doc).unwrap(), AutoTagResult { pages: 1, paragraphs: 0, headings: 0, headers: 0, footers: 0 });
        assert_eq!(kinds(&doc), table(&["TD"; 9]));
        // Without a header row the table fails only the header rule.
        assert_eq!(not_passed(&doc), [(Rule::TableHeaders, Status::Failed)]);
    }

    #[test]
    fn a_bold_first_row_becomes_column_headers_and_the_table_rules_pass() {
        let content = [
            row("F2", 700.0, &XS, &["Fruit", "Count", "Colour"]),
            row("F1", 686.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 672.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 658.0, &XS, &["Plums", "30", "Purple"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        let mut expected = vec!["TH"; 3];
        expected.extend(["TD"; 9]);
        assert_eq!(kinds(&doc), table(&expected));
        let scopes: Vec<_> = tags(&doc).into_iter().filter(|t| t.kind == "TH").map(|t| t.scope).collect();
        assert_eq!(scopes, vec![Some("Column".to_string()); 3]);
        assert_eq!(not_passed(&doc), []);
        let text = marked_content(&doc);
        assert!(text.contains("/TH <</MCID 0>> BDC") && text.contains("/TD <</MCID 3>> BDC"), "{text}");
    }

    #[test]
    fn a_first_row_set_apart_by_a_wider_gap_is_a_header_row() {
        let content = [
            row("F1", 700.0, &XS, &["Fruit", "Count", "Colour"]),
            row("F1", 680.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 668.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 656.0, &XS, &["Plums", "30", "Purple"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert_eq!(kinds(&doc)[2..6], ["TR", "TH", "TH", "TH"]);
        assert_eq!(not_passed(&doc), []);
    }

    #[test]
    fn an_empty_cell_keeps_every_row_the_same_width() {
        let content = [
            row("F2", 700.0, &XS, &["Fruit", "Count", "Colour"]),
            row("F1", 686.0, &XS, &["Apples", "", "Red"]),
            row("F1", 672.0, &XS, &["Pears", "7", "Green"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert_eq!(kinds(&doc), table(&["TH", "TH", "TH", "TD", "TD", "TD", "TD", "TD", "TD"]));
        assert_eq!(not_passed(&doc), []);
    }

    #[test]
    fn a_ragged_label_and_value_list_stays_paragraphs_and_is_flagged() {
        // Each value follows its label at a gutter's width, so the values start where the labels
        // end, at a different place in each row.
        let content = [
            cell("F1", 72.0, 700.0, "Name:"),
            cell("F1", 112.0, 700.0, "Ada Lovelace"),
            cell("F1", 72.0, 686.0, "Address:"),
            cell("F1", 126.0, 686.0, "12 Hill Street"),
            cell("F1", 72.0, 672.0, "Telephone number:"),
            cell("F1", 172.0, 672.0, "555 0100"),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].not_a_table, Some("its columns do not line up from row to row"));
        let mut doc = page(&content, "");
        assert_eq!(autotag_text(&mut doc).unwrap().paragraphs, 6);
        assert!(!kinds(&doc).iter().any(|k| k == "Table"));
    }

    #[test]
    fn paragraphs_above_and_below_a_table_stay_paragraphs() {
        let prose = "BT /F1 10 Tf 12 TL 72 740 Td (A paragraph of running text that goes on) Tj T* (to a second line above the table.) Tj ET ";
        let content = [
            prose.to_string(),
            row("F2", 700.0, &XS, &["Fruit", "Count", "Colour"]),
            row("F1", 686.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 672.0, &XS, &["Pears", "7", "Green"]),
            cell("F1", 72.0, 660.0, "A note set just under the table."),
        ]
        .concat();
        let mut doc = page(&content, "");
        assert_eq!(autotag_text(&mut doc).unwrap().paragraphs, 2);
        let mut expected = vec!["Document", "P", "Table"];
        for kind in ["TH", "TD", "TD"] {
            expected.extend(["TR", kind, kind, kind]);
        }
        expected.push("P");
        assert_eq!(kinds(&doc), expected);
        assert_eq!(not_passed(&doc), []);
    }

    #[test]
    fn a_table_in_smaller_type_than_the_prose_leaves_the_prose_as_paragraphs() {
        // The table's cells hold more characters than the 12 pt line; were they counted, 10 pt
        // would be the body size and the line a heading.
        let content = [
            "BT /F1 12 Tf 72 740 Td (A line of body text above the table.) Tj ET ".to_string(),
            row("F1", 700.0, &XS, &["Apples and pears", "12 crates", "Red/green"]),
            row("F1", 686.0, &XS, &["Pears", "7 crates", "Green/yellow"]),
            row("F1", 672.0, &XS, &["Plums", "30 crates", "Purple/red"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        assert_eq!(autotag_text(&mut doc).unwrap(), AutoTagResult { pages: 1, paragraphs: 1, headings: 0, headers: 0, footers: 0 });
        assert_eq!(kinds(&doc)[..3], ["Document", "P", "Table"]);
    }

    #[test]
    fn a_table_whose_third_column_averages_three_words_is_refused_and_listed_for_review() {
        // Pins the conservative trade-off: a real table whose cells in one column average 2.5
        // words or more, with no bold header row, is reported and not tagged as a table.
        let content = [
            "BT /F1 12 Tf 72 740 Td (A line of body text above the table.) Tj ET ".to_string(),
            row("F1", 700.0, &XS, &["Apples and pears", "12 crates", "Red and green"]),
            row("F1", 686.0, &XS, &["Pears", "7 crates", "Green and yellow"]),
            row("F1", 672.0, &XS, &["Plums", "30 crates", "Purple or red"]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("a column of sentence-like lines may be prose beside the table"));
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert!(!kinds(&doc).iter().any(|k| k == "Table"));
    }

    #[test]
    fn a_paragraph_whose_words_line_up_is_not_a_table() {
        // Each word is its own text object and the lines are set alike, so the words line up in
        // columns, but they are a word space apart, not a gutter.
        let words = ["The", "quick", "brown", "fox"];
        let xs = [72.0, 92.0, 121.0, 154.0];
        let content: String = [700.0, 688.0, 676.0, 664.0].iter().map(|&y| row("F1", y, &xs, &words)).collect();
        assert_eq!(table_candidates(&page(&content, "")).unwrap(), []);
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert!(kinds(&doc).iter().skip(1).all(|k| k == "P"));
    }

    #[test]
    fn prose_in_two_columns_is_not_a_table() {
        let left = "This column holds a sentence of prose text";
        let right = "and so does this one, set beside it here.";
        let content: String = [700.0, 688.0, 676.0].iter().map(|&y| row("F1", y, &[72.0, 320.0], &[left, right])).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("its cells hold running text"));
    }

    #[test]
    fn a_bulleted_or_numbered_list_is_not_a_table() {
        let items = ["First item here", "Second item here", "Third item here"];
        for marks in [["-"; 3], ["1.", "2.", "3."]] {
            let content: String =
                [700.0, 686.0, 672.0].iter().zip(marks.iter().zip(items)).map(|(&y, (m, t))| row("F1", y, &[72.0, 92.0], &[m, t])).collect();
            let found = table_candidates(&page(&content, "")).unwrap();
            assert_eq!(found.first().and_then(|f| f.not_a_table), Some("a column of bullets or item numbers beside one of text is a list"));
            let mut doc = page(&content, "");
            autotag_text(&mut doc).unwrap();
            assert!(!kinds(&doc).iter().any(|k| k == "Table"));
        }
    }

    #[test]
    fn narrow_columns_of_text_lines_are_not_a_table() {
        // 32 printed characters a line, 27 without spaces, and a gutter of 12 to 16 pt between columns.
        let (a, b, c) = ("the quick brown fox jumps over it", "a lazy dog sleeps by the old oak", "and then the rain came down hard");
        let xs = [72.0, 230.0, 388.0];
        let content: String = [700.0, 688.0, 676.0].iter().map(|&y| row("F1", y, &xs, &[a, b, c])).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("its columns are lines of text set close together"));
    }

    #[test]
    fn narrow_columns_with_short_last_lines_are_not_a_table() {
        // Ragged lines in three columns with a gutter of 12 to 16 pt: a short last line leaves a
        // wide gap in its own row, but the widest lines are what set the gutter.
        let (a, b, c) = ("the quick brown fox jumps over it", "a lazy dog sleeps by the old oak", "and then the rain came down hard");
        let (xs, short) = ([72.0, 230.0, 388.0], "and then rain");
        let mut content: String = [700.0, 688.0].iter().map(|&y| row("F1", y, &xs, &[a, b, c])).collect();
        content.push_str(&row("F1", 676.0, &xs, &[short, short, short]));
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("its columns are lines of text set close together"));
    }

    #[test]
    fn numbered_rows_and_tight_gutters_of_real_tables_stay_tables() {
        // A `#` heading over `1.`, `2.`, `3.` with a name column and a number column.
        let xs = [72.0, 100.0, 300.0];
        let content = [
            row("F2", 700.0, &xs, &["#", "Name", "Count"]),
            row("F1", 686.0, &xs, &["1.", "Alexander Hamilton", "12"]),
            row("F1", 672.0, &xs, &["2.", "Margaret Thatcher", "7"]),
            row("F1", 658.0, &xs, &["3.", "Winston Churchill", "30"]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().map(|f| (f.columns, f.not_a_table)), Some((3, None)));
        // Names of 17 to 18 characters in columns about 11 pt apart: one such column is not prose.
        let xs = [72.0, 176.0, 300.0];
        let content: String = [700.0, 686.0, 672.0].iter().map(|&y| row("F1", y, &xs, &["Alexander Hamilton", "Margaret Thatcher", "30"])).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), None);
    }

    #[test]
    fn prose_beside_a_table_on_its_baselines_is_not_a_table() {
        let prose = "This column holds a sentence of prose text";
        let rows = [(700.0, "12", "Red"), (686.0, "7", "Green"), (672.0, "30", "Purple")];
        let content: String = rows.iter().map(|&(y, n, c)| row("F1", y, &[72.0, 330.0, 440.0], &[prose, n, c])).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("its cells hold running text"));
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert!(!kinds(&doc).iter().any(|k| k == "Table"));
    }

    #[test]
    fn short_prose_beside_a_table_is_left_for_review_but_short_text_cells_stay_a_table() {
        // Each prose line is under 30 characters, so the running-text limit does not catch it.
        let prose = ["This is a short", "paragraph beside", "the nearby table."];
        let ys = [700.0, 686.0, 672.0];
        let nums = ["12", "7", "30"];
        let content: String = (0..3).map(|i| row("F1", ys[i], &[72.0, 330.0, 440.0], &[prose[i], nums[i], "Red"])).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("a column of sentence-like lines may be prose beside the table"));
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert!(!kinds(&doc).iter().any(|k| k == "Table"));
        // The same shape with one- and two-word cells is a table.
        let cells = ["Red apple", "Green pear", "Plum"];
        let content: String = (0..3).map(|i| row("F1", ys[i], &[72.0, 330.0, 440.0], &[cells[i], nums[i], "Red"])).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().map(|f| (f.columns, f.not_a_table)), Some((3, None)));
    }

    #[test]
    fn a_bold_header_keeps_a_table_with_a_wordy_column() {
        // Every cell of the first column is four words, past the sentence limit, but the bold
        // first row says this is a table.
        let cells = ["Red and green apple", "Green and sweet pear", "Dark purple winter plum"];
        let nums = ["12", "7", "30"];
        let mut content = row("F2", 700.0, &[72.0, 330.0, 440.0], &["Description", "Count", "Colour"]);
        for i in 0..3 {
            content.push_str(&row("F1", 686.0 - 14.0 * i as f64, &[72.0, 330.0, 440.0], &[cells[i], nums[i], "Red"]));
        }
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().map(|f| (f.columns, f.not_a_table)), Some((3, None)));
    }

    #[test]
    fn values_that_drift_from_row_to_row_are_not_a_column() {
        // Each value starts 20 units right of the one above: the spans overlap into one column,
        // but no two share an edge.
        let rows = [(700.0, "Name", 200.0), (686.0, "Size", 220.0), (672.0, "Kind", 240.0)];
        let content: String = rows.iter().map(|&(y, label, x)| [cell("F1", 72.0, y, label), cell("F1", x, y, "Value")].concat()).collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("its columns do not line up from row to row"));
    }

    #[test]
    fn right_aligned_and_centred_columns_line_up() {
        // Digits are 5.56 units wide at 10 pt in Helvetica, so the numbers end at x 250. Red,
        // Green and Purple are 18.34, 27.79 and 28.9 wide, centred on x 400.
        let rows = [(700.0, "Apples", "7", "Red", 18.34), (686.0, "Pears", "12", "Green", 27.79), (672.0, "Plums", "130", "Purple", 28.9)];
        let content: String = rows
            .iter()
            .map(|&(y, fruit, n, colour, width)| {
                let digits = n.len() as f64;
                [cell("F1", 72.0, y, fruit), cell("F1", 250.0 - 5.56 * digits, y, n), cell("F1", 400.0 - width / 2.0, y, colour)].concat()
            })
            .collect();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().map(|f| (f.columns, f.not_a_table)), Some((3, None)));
    }

    #[test]
    fn a_column_with_text_in_one_row_is_not_a_table() {
        let content = [
            row("F1", 700.0, &XS, &["Apples", "12", "an aside"]),
            row("F1", 686.0, &XS, &["Pears", "7", ""]),
            row("F1", 672.0, &XS, &["Plums", "30", ""]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("a column has text in only one row"));
    }

    #[test]
    fn rows_too_far_apart_or_on_a_rotated_page_are_not_read_as_tables() {
        let spread: String = [700.0, 650.0, 600.0].iter().map(|&y| row("F1", y, &XS, &["Apples", "12", "Red"])).collect();
        assert_eq!(table_candidates(&page(&spread, "")).unwrap(), []);
        let close: String = [700.0, 686.0, 672.0].iter().map(|&y| row("F1", y, &XS, &["Apples", "12", "Red"])).collect();
        assert_eq!(table_candidates(&page(&close, "")).unwrap().len(), 1);
        assert_eq!(table_candidates(&page(&close, "/Rotate 90")).unwrap(), []);
    }

    /// The structure element the parent tree names for a marked-content ID on the first page.
    fn parent_of(doc: &Document, mcid: usize) -> Option<ObjRef> {
        let tree = crate::alt::tree_root(doc)?.get(b"ParentTree").and_then(Object::as_ref)?;
        let nums = doc.get(tree).as_dict()?.get(b"Nums")?.as_array()?.clone();
        let parents = doc.resolve(nums.get(1)?).as_array()?.clone();
        parents.get(mcid)?.as_ref()
    }

    #[test]
    fn a_cell_of_two_text_objects_lists_both_and_survives_save_and_reopen() {
        // "Apples" and "and pears" are two text objects a word space apart: one cell.
        let content = [
            row("F2", 700.0, &XS, &["Fruit", "Count", "Colour"]),
            cell("F1", 72.0, 686.0, "Apples"),
            cell("F1", 106.0, 686.0, "and pears"),
            row("F1", 686.0, &XS[1..], &["12", "Red"]),
            row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        let bytes = pdfcraft_cos::write_incremental(&doc, &pdfcraft_cos::SaveOptions::default()).unwrap();
        let doc = Document::open(std::sync::Arc::new(bytes)).unwrap();
        assert_eq!(kinds(&doc), table(&["TH", "TH", "TH", "TD", "TD", "TD", "TD", "TD", "TD"]));
        let found = tags(&doc);
        assert!(found.iter().filter(|t| t.kind == "TH" || t.kind == "TD").all(|t| t.page == Some(0)), "{found:?}");
        // Objects 3 and 4 are the two halves of the first data cell.
        let joined = found.iter().find(|t| t.kind == "TD").unwrap().object;
        let mcids: Vec<i64> = tag_content(&doc, joined).unwrap().iter().map(|c| c.mcid).collect();
        assert_eq!(mcids, [3, 4]);
        assert_eq!((parent_of(&doc, 3), parent_of(&doc, 4)), (Some(joined), Some(joined)));
        let header = doc.get(found.iter().find(|t| t.kind == "TH").unwrap().object);
        let attributes = header.as_dict().unwrap().get(b"A").unwrap().as_dict().unwrap().clone();
        let names = (attributes.get(b"O").and_then(Object::as_name), attributes.get(b"Scope").and_then(Object::as_name));
        assert_eq!(names, (Some(&b"Table"[..]), Some(&b"Column"[..])));
        assert_eq!(not_passed(&doc), []);
    }

    #[test]
    fn a_wrapped_or_turned_text_object_among_the_rows_keeps_them_paragraphs() {
        let rows = [
            row("F1", 700.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 686.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
        ];
        // A cell wrapped onto two lines in one text object, in the middle column of the last rows.
        let wrapped = "BT /F1 10 Tf 6 TL 200 680 Td (wrapped) Tj T* (cell) Tj ET ";
        let content = [rows[0].clone(), wrapped.to_string(), rows[1].clone(), rows[2].clone()].concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("other text lies among its rows"));
        // Turned text has no place; drawn between the cells, it is taken to be among them.
        let turned = "BT /F1 10 Tf 0 1 -1 0 460 672 Tm (note) Tj ET ";
        let content = [rows[0].clone(), turned.to_string(), rows[1].clone(), rows[2].clone()].concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("other text lies among its rows"));
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert!(!kinds(&doc).iter().any(|k| k == "Table"));
        // After the last cell it is not.
        let content = [rows.concat(), turned.to_string()].concat();
        assert_eq!(table_candidates(&page(&content, "")).unwrap().first().map(|f| f.not_a_table), Some(None));
    }

    #[test]
    fn too_many_columns_or_rows_are_not_a_table() {
        let xs: Vec<f64> = (0..33).map(|i| 10.0 + f64::from(i) * 18.0).collect();
        let wide: String = [700.0, 686.0, 672.0].iter().map(|&y| row("F1", y, &xs, &["a"; 33])).collect();
        let found = table_candidates(&page(&wide, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("it has more than 32 columns"));
        let tall: String =
            (0..501).map(|i| format!("BT /F1 1 Tf 72 {y} Td (a) Tj ET BT /F1 1 Tf 90 {y} Td (b) Tj ET ", y = 760.0 - f64::from(i) * 1.5)).collect();
        let found = table_candidates(&page(&tall, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("it has more than 500 rows"));
    }

    #[test]
    fn text_without_a_unicode_mapping_among_the_rows_keeps_them_paragraphs() {
        let rows = [
            row("F1", 700.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 686.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
        ];
        let unmapped = "BT /F3 10 Tf 460 693 Td <00410042> Tj ET ";
        let content = [rows[0].clone(), unmapped.to_string(), rows[1].clone(), rows[2].clone()].concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("other text lies among its rows"));
        let sizeless = unmapped.replace(" 10 Tf", " 0 Tf");
        let content = [rows[0].clone(), sizeless, rows[1].clone(), rows[2].clone()].concat();
        assert_eq!(table_candidates(&page(&content, "")).unwrap().first().map(|f| f.not_a_table), Some(None), "no size");
        // In an invisible render mode it is not text the table would hide.
        let hidden = "BT /F3 10 Tf 3 Tr 460 693 Td <00410042> Tj 0 Tr ET ";
        let content = [rows[0].clone(), hidden.to_string(), rows[1].clone(), rows[2].clone()].concat();
        assert_eq!(table_candidates(&page(&content, "")).unwrap().first().map(|f| f.not_a_table), Some(None));
    }

    #[test]
    fn a_missing_cell_beside_a_wider_one_keeps_its_column() {
        // "a" is 5.56 units wide, "aaaaaa" 33.36: the middle row's first cell ends 6.64 units
        // before the middle column starts, within a gutter, but the other rows have cells in both.
        let xs = [72.0, 112.0, 172.0];
        let content =
            [row("F1", 700.0, &xs, &["a", "b", "c"]), row("F1", 686.0, &xs, &["aaaaaa", "", "c"]), row("F1", 672.0, &xs, &["a", "b", "c"])].concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().map(|f| (f.columns, f.not_a_table)), Some((3, None)));
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        assert_eq!(kinds(&doc), table(&["TD"; 9]));
    }

    #[test]
    fn row_groups_in_different_columns_are_two_tables() {
        // The rows are evenly spaced, but the last three share no column with the first three.
        let (left, right) = ([72.0, 200.0], [330.0, 440.0]);
        let content = [
            row("F1", 700.0, &left, &["a", "b"]),
            row("F1", 686.0, &left, &["a", "b"]),
            row("F1", 672.0, &left, &["a", "b"]),
            row("F1", 658.0, &right, &["c", "d"]),
            row("F1", 644.0, &right, &["c", "d"]),
            row("F1", 630.0, &right, &["c", "d"]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        let shapes: Vec<_> = found.iter().map(|f| (f.rows, f.columns, f.not_a_table)).collect();
        assert_eq!(shapes, [(3, 2, None), (3, 2, None)]);
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        let mut expected = vec!["Document".to_string()];
        for _ in 0..2 {
            expected.push("Table".into());
            for _ in 0..3 {
                expected.extend(["TR", "TD", "TD"].map(String::from));
            }
        }
        assert_eq!(kinds(&doc), expected);
    }

    #[test]
    fn rows_whose_cells_step_across_the_columns_stay_one_table() {
        // No row fills every column, but each shares a column with the rows above it.
        let xs = [72.0, 200.0, 330.0, 440.0];
        let content = [
            row("F2", 700.0, &xs, &["a", "b", "c", "d"]),
            row("F1", 686.0, &xs, &["a", "b", "", ""]),
            row("F1", 672.0, &xs, &["", "b", "c", ""]),
            row("F1", 658.0, &xs, &["", "", "c", "d"]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        let shapes: Vec<_> = found.iter().map(|f| (f.rows, f.columns, f.header, f.not_a_table)).collect();
        assert_eq!(shapes, [(4, 4, true, None)]);
    }

    #[test]
    fn a_cell_spanning_two_columns_is_not_read_as_a_table() {
        // The first row's cell covers both cells below it; merging them would write two as one.
        let content = [
            row("F1", 700.0, &[72.0, 250.0], &["aaaaaaaaaaaaaaaaaaaa", "c"]),
            row("F1", 686.0, &[72.0, 112.0, 250.0], &["a", "b", "c"]),
            row("F1", 672.0, &[72.0, 112.0, 250.0], &["a", "b", "c"]),
        ]
        .concat();
        let found = table_candidates(&page(&content, "")).unwrap();
        assert_eq!(found.first().and_then(|f| f.not_a_table), Some("a row has two cells in one column"));
    }

    #[test]
    fn a_missing_header_cell_is_an_empty_data_cell() {
        let content = [
            row("F2", 700.0, &XS, &["Fruit", "", "Colour"]),
            row("F1", 686.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 672.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 658.0, &XS, &["Plums", "30", "Purple"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        let mut expected = vec!["TH", "TD", "TH"];
        expected.extend(["TD"; 9]);
        assert_eq!(kinds(&doc), table(&expected));
        let scopes: Vec<_> = tags(&doc).into_iter().filter(|t| t.kind == "TH").map(|t| t.scope).collect();
        assert_eq!(scopes, vec![Some("Column".to_string()); 2]);
    }

    /// The reason the only candidate block on a page drawing `content` is not a table; applying
    /// auto-tag must write no table either.
    fn refusal(mut doc: Document) -> Option<&'static str> {
        let found = table_candidates(&doc).unwrap();
        assert_eq!(found.len(), 1, "one block is listed");
        autotag_text(&mut doc).unwrap();
        assert_eq!(kinds(&doc).iter().any(|k| k == "Table"), found[0].not_a_table.is_none());
        found[0].not_a_table
    }

    const WORDY: Option<&str> = Some("a column of sentence-like lines may be prose beside the table");
    const LISTS: Option<&str> = Some("its columns are lists set side by side");
    const HALVES: Option<&str> = Some("it may be two tables side by side");

    #[test]
    fn prose_whose_words_are_spaced_by_moving_the_text_is_not_a_table() {
        let tj = |x: f64, y: f64| format!("BT /F1 10 Tf {x} {y} Td [(the) -300 (quick) -300 (brown) -300 (fox) -300 (ran)] TJ ET ");
        let td = |x: f64, y: f64| format!("BT /F1 10 Tf {x} {y} Td (the) Tj 17 0 Td (quick) Tj 28 0 Td (brown) Tj 30 0 Td (fox) Tj ET ");
        for line in [&tj as &dyn Fn(f64, f64) -> String, &td] {
            let content: String = (0..5).map(|n| 700.0 - 14.0 * f64::from(n)).map(|y| [line(72.0, y), line(230.0, y)].concat()).collect();
            assert_eq!(refusal(page(&content, "")), WORDY);
        }
    }

    #[test]
    fn prose_in_a_script_without_word_spaces_is_not_a_table_but_its_short_labels_are_cells() {
        let cmap = "begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfrange <4E00> <4EFF> <4E00> endbfrange endcmap";
        let columns = |ideographs: usize| {
            let text: String = (0..ideographs).map(|i| format!("{:04X}", 0x4E00 + i)).collect();
            let line = |x: f64, y: f64| format!("BT /F1 10 Tf {x} {y} Td <{text}> Tj ET ");
            let content: String = (0..5).map(|n| 700.0 - 14.0 * f64::from(n)).map(|y| [line(72.0, y), line(292.0, y)].concat()).collect();
            pdf(
                &[
                    "<< /Type /Catalog /Pages 2 0 R >>".into(),
                    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
                    stream(&content),
                    "<< /Type /Font /Subtype /Type0 /BaseFont /House /Encoding /Identity-H /DescendantFonts [6 0 R] /ToUnicode 7 0 R >>".into(),
                    "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /House /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>".into(),
                    stream(cmap),
                ],
                "",
            )
        };
        assert_eq!(refusal(columns(20)), WORDY);
        assert_eq!(refusal(columns(4)), None);
    }

    #[test]
    fn bold_subheadings_over_two_columns_of_prose_are_not_a_header_row() {
        let mut content = row("F2", 714.0, &[72.0, 250.0], &["Introduction", "Methods"]);
        for n in 0..5 {
            content += &row("F1", 700.0 - 14.0 * f64::from(n), &[72.0, 250.0], &["a short line of prose here", "and one more line of it now"]);
        }
        assert_eq!(refusal(page(&content, "")), WORDY);
    }

    #[test]
    fn lists_side_by_side_are_not_a_table_but_numbered_rows_of_data_are() {
        let rows = |xs: &[f64], rows: [&[&str]; 3]| -> Document {
            let content: String = [700.0, 686.0, 672.0].iter().zip(rows).map(|(&y, texts)| row("F1", y, xs, texts)).collect();
            page(&content, "")
        };
        let apart = [72.0, 95.0, 300.0, 323.0];
        let numbers = rows(&apart, [&["1.", "Alpha", "4.", "Delta"], &["2.", "Beta", "5.", "Eta"], &["3.", "Gamma", "6.", "Zeta"]]);
        assert_eq!(refusal(numbers), LISTS);
        let whole = rows(&[72.0, 300.0], [&["1. Alpha", "4. Delta"], &["2. Beta", "5. Eta"], &["3. Gamma", "6. Zeta"]]);
        assert_eq!(refusal(whole), LISTS, "each item one text object");
        let data = rows(&apart, [&["1.", "Bolt", "12", "Zinc"], &["2.", "Nut", "7", "Steel"], &["3.", "Pin", "30", "Brass"]]);
        assert_eq!(refusal(data), None);
    }

    #[test]
    fn lists_side_by_side_whose_numbers_are_drawn_in_pieces_are_not_a_table() {
        // Helvetica advances a digit by 5.56 and a full stop by 2.78.
        let lists = |gap: f64| {
            let item = |x: f64, y: f64, n: &str, text: &str| row("F1", y, &[x, x + 5.56, x + 8.34 + gap], &[n, ".", text]);
            let rows = [("1", "Alpha", "4", "Delta"), ("2", "Beta", "5", "Eta"), ("3", "Gamma", "6", "Zeta")];
            let line = |(y, (a, left, b, right)): (f64, (&str, &str, &str, &str))| [item(72.0, y, a, left), item(300.0, y, b, right)].concat();
            refusal(page(&[700.0, 686.0, 672.0].into_iter().zip(rows).map(line).collect::<String>(), ""))
        };
        assert_eq!(lists(2.78), LISTS, "each number beside its item");
        assert_eq!(lists(0.5), LISTS, "each number tight against its item");
        assert_eq!(lists(20.0), LISTS, "each number in a column of its own");
    }

    #[test]
    fn lettered_lists_side_by_side_whose_items_open_with_a_digit_are_not_a_table() {
        // Helvetica advances a letter by 5.56 and a full stop by 2.78: `a.` then `25 bolts` 0.5 on.
        let item = |x: f64, y: f64, marker: &str, text: &str| row("F1", y, &[x, x + 8.34 + 0.5], &[marker, text]);
        let rows = [("a.", "d."), ("b.", "e."), ("c.", "f.")];
        let line = |(y, (left, right)): (f64, (&str, &str))| [item(72.0, y, left, "25 bolts"), item(300.0, y, right, "30 nuts")].concat();
        let content: String = [700.0, 686.0, 672.0].into_iter().zip(rows).map(line).collect();
        assert_eq!(refusal(page(&content, "")), LISTS);
    }

    #[test]
    fn a_column_of_wrapped_cells_beside_the_others_keeps_the_rows_together() {
        let y = |n: usize| 700.0 - 24.0 * n as f64;
        let cells = |n: usize| row("F1", y(n), &[162.0, 250.0], &[["Bolt", "Nut", "Washer"][n % 3], ["12", "7", "30"][n % 3]]);
        let wrapped = |x: f64, y: f64| format!("BT /F1 10 Tf 12 TL {x} {y} Td (Zinc plated) Tj T* (outdoor use) Tj ET ");
        let refused = |parts: &[String]| refusal(page(&parts.concat(), ""));
        let intruded = Some("other text lies among its rows");
        let drawn_first: Vec<String> = (0..3).map(cells).collect();
        let with = |after: &[String]| refused(&[&drawn_first[..], after].concat());
        let by_row: Vec<String> = (0..3).flat_map(|n| [cells(n), wrapped(340.0, y(n))]).collect();
        assert_eq!(refused(&by_row), intruded);
        let column = |x: f64, up: f64| -> Vec<String> { (0..3).map(|n| wrapped(x, y(n) + up)).collect() };
        assert_eq!(with(&column(340.0, 0.0)), intruded, "drawn after every other cell");
        assert_eq!(with(&column(72.0, 0.0)), intruded, "the first column");
        assert_eq!(with(&column(340.0, 6.0)), intruded, "centred on their rows");
        assert_eq!(refused(&[cells(0), wrapped(340.0, y(0)), cells(1), cells(2)]), intruded, "one wrapped cell, drawn with its row");
        // Paragraphs beside the rows, drawn after them, are not a column of cells.
        assert_eq!(with(&[wrapped(340.0, y(1))]), None);
        let long = |y: f64| format!("BT /F1 10 Tf 12 TL 340 {y} Td (A note) Tj T* (beside) Tj T* (the) Tj T* (rows) Tj ET ");
        assert_eq!(with(&[long(y(0)), long(y(1))]), None, "each beside several rows");
        let many: Vec<String> = (0..5).map(cells).chain([wrapped(340.0, y(0)), wrapped(340.0, y(3))]).collect();
        assert_eq!(refused(&many), None, "beside under half of the rows");
    }

    #[test]
    fn a_table_and_its_rows_name_their_page() {
        let rows: String = [700.0, 686.0, 672.0].map(|y| row("F1", y, &XS, &["Apples", "12", "Red"])).concat();
        let mut doc = page(&rows, "");
        autotag_text(&mut doc).unwrap();
        let placed: Vec<_> = tags(&doc).iter().filter(|t| t.kind == "Table" || t.kind == "TR").map(|t| t.page).collect();
        assert_eq!(placed, [Some(0); 4]);
    }

    #[test]
    fn wrapped_notes_refuse_a_table_only_when_near_it() {
        let y = |n: usize| 700.0 - 24.0 * n as f64;
        let outcome = |second: f64, notes: f64| {
            let note = |n: usize| format!("BT /F1 10 Tf 12 TL {notes} {} Td (See the) Tj T* (appendix) Tj ET ", y(n));
            let cells: String = (0..3).map(|n| row("F1", y(n), &[72.0, second], &[["Bolt", "Nut", "Washer"][n], ["12", "17", "30"][n]])).collect();
            refusal(page(&[note(0), note(1), cells].concat(), ""))
        };
        let refused = Some("other text lies among its rows");
        // The widest gap is 113 points, so near is up to 170 points from the right edge at 211.
        assert_eq!([370.0, 392.0].map(|x| outcome(200.0, x)), [refused, None]);
        // The widest gap is 33 points: six font sizes, 60 points, from the right edge at 131.
        assert_eq!([180.0, 200.0].map(|x| outcome(120.0, x)), [refused, None]);
    }

    #[test]
    fn a_word_drawn_in_pieces_is_one_word() {
        let table = |pieces: [f64; 3]| {
            let rows = (0..3).map(|n| {
                let y = 700.0 - 14.0 * n as f64;
                row("F1", y, &[72.0, pieces[1], pieces[2], 200.0], &["A", "pp", "le", "12"]).replace("(12)", &format!("({n})"))
            });
            refusal(page(&rows.collect::<String>(), ""))
        };
        // Helvetica advances "A" by 6.67 and "pp" by 11.12.
        assert_eq!(table([72.0, 78.67, 89.79]), None);
        assert_eq!(table([72.0, 82.0, 96.0]), Some("a column of sentence-like lines may be prose beside the table"));
    }

    #[test]
    fn cells_of_only_dots_or_brackets_are_not_item_numbers() {
        for empty in ["...", "()"] {
            let rows: String =
                [("Apple", 700.0), ("Pear", 686.0), ("Plum", 672.0)].map(|(name, y)| row("F1", y, &[72.0, 200.0], &[empty, name])).concat();
            assert_eq!(refusal(page(&rows, "")), None, "{empty}");
        }
    }

    #[test]
    fn a_short_introduction_over_a_table_in_small_type_is_a_paragraph() {
        let rows: String = [("Apple", 700.0), ("Pear", 688.0), ("Plum", 676.0)].map(|(name, y)| row("F1", y, &[72.0, 200.0], &[name, "12"])).concat();
        let headings = |above: &str| {
            let mut doc = page(&[above, &rows.replace("/F1 10 Tf", "/F1 8 Tf")].concat(), "");
            autotag_text(&mut doc).unwrap();
            kinds(&doc).into_iter().filter(|k| k.starts_with('H')).count()
        };
        let intro = "BT /F1 11 Tf 72 740 Td 13 TL (These are the parts in stock, with) Tj T* (the number of each.) Tj ET ";
        let by_line = "BT /F1 11 Tf 72 740 Td (These are the parts in stock, with) Tj ET BT /F1 11 Tf 72 727 Td (the number of each.) Tj ET ";
        assert_eq!(headings(intro), 0);
        assert_eq!(headings(by_line), 0, "one text object for each line");
        assert_eq!(headings(&["BT /F1 18 Tf 72 765 Td (Price list) Tj ET ", intro].concat()), 1, "only the title");
        let line = |style: &str, y: f64, text: &str| format!("BT /{style} Tf 72 {y} Td ({text}) Tj ET ");
        let two = [line("F2 18", 765.0, "Annual report"), line("F2 14", 740.0, "Parts in stock")].concat();
        assert_eq!(headings(&two), 2, "a title and a second one below it");
        let alone = |text: &str| headings(&line("F1 11", 740.0, text));
        assert_eq!(["Parts \\(in stock\\)", "Parts"].map(alone), [1, 1]);
        assert_eq!(["\\(see below.\\)", "In stock:", "Is it in stock?"].map(alone), [0, 0, 0]);
    }

    #[test]
    fn words_are_counted_by_letters_in_scripts_without_word_spaces() {
        // Twelve letters of Thai, Lao, Khmer and Myanmar.
        for first in ['\u{E01}', '\u{E81}', '\u{1780}', '\u{1000}'] {
            assert!(super::words(&first.to_string().repeat(12)) > super::words(&"a".repeat(12)), "{first}");
        }
    }

    #[test]
    fn a_title_over_a_table_with_little_other_text_is_a_heading() {
        let rows: String = [("Apple", "12"), ("Pear", "7"), ("Plum", "30")]
            .iter()
            .zip([700.0, 686.0, 672.0])
            .map(|((a, b), y)| row("F1", y, &[72.0, 200.0], &[a, b]))
            .collect();
        let first = |title: &str| {
            let mut doc = page(&[title, &rows].concat(), "");
            autotag_text(&mut doc).unwrap();
            kinds(&doc).swap_remove(1)
        };
        assert_eq!(first("BT /F1 18 Tf 72 740 Td (Price list) Tj ET "), "H1", "larger than the cells");
        assert_eq!(first("BT /F2 10 Tf 72 740 Td (Price list) Tj ET "), "H1", "bold over cells that are not");
        assert_eq!(first("BT /F1 10 Tf 72 740 Td (Price list) Tj ET "), "P", "set like the cells");
        // With enough other text to tell the body style by, the cells are not compared.
        let small = rows.replace("/F1 10 Tf", "/F1 8 Tf");
        let prose: String =
            (0..6).map(|n| row("F1", 600.0 - 18.0 * f64::from(n), &[72.0], &["A full line of the body text, larger than the cells."])).collect();
        let mut doc = page(&(small.clone() + &prose.replace("/F1 10 Tf", "/F1 14 Tf")), "");
        autotag_text(&mut doc).unwrap();
        assert!(!kinds(&doc).iter().any(|k| k.starts_with('H')));
    }

    #[test]
    fn a_superscript_leaves_its_cell_in_the_table() {
        let marked = |rise: f64| {
            let content = [
                row("F1", 700.0, &XS, &["Apples", "12", "Red"]),
                format!("BT /F1 10 Tf 72 686 Td (Pears) Tj /F1 6 Tf {rise} Ts (1) Tj 0 Ts ET "),
                row("F1", 686.0, &XS[1..], &["7", "Green"]),
                row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
            ];
            refusal(page(&content.concat(), ""))
        };
        assert_eq!(marked(4.0), None);
        assert_eq!(marked(-2.0), None, "a subscript");
        assert_eq!(marked(14.0), Some("other text lies among its rows"), "raised to the line above");
    }

    #[test]
    fn text_too_large_to_measure_drawn_among_the_rows_keeps_them_from_being_a_table() {
        let rows = [
            row("F1", 700.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 686.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
        ];
        let with = |text: &str| refusal(page(&[&rows[0], text, &rows[1], &rows[2]].concat(), ""));
        assert_eq!(with("BT /F1 2000000 Tf 72 400 Td (Huge) Tj ET "), Some("other text lies among its rows"));
        assert_eq!(with("BT /F1 2000000 Tf 3 Tr 72 400 Td (Huge) Tj 0 Tr ET "), None, "invisible");
        assert_eq!(with("BT /F1 0 Tf 72 400 Td (None) Tj ET "), None, "no size");
    }

    #[test]
    fn two_tables_on_shared_baselines_are_refused_and_listed_for_review() {
        let xs = [72.0, 200.0, 330.0, 440.0];
        let ys = [700.0, 686.0, 672.0];
        let same: String = ys.iter().map(|&y| row("F1", y, &xs, &["Cell"; 4])).collect();
        assert_eq!(refusal(page(&same, "")), HALVES, "the same labels twice");
        let headed = [
            row("F2", 714.0, &xs, &["Item", "Qty", "Item", "Qty"]),
            row("F1", 700.0, &xs, &["Bolt", "1", "Pin", "4"]),
            row("F1", 686.0, &xs, &["Nut", "2", "Cap", "5"]),
        ];
        assert_eq!(refusal(page(&headed.concat(), "")), HALVES, "the same header twice");
        // Helvetica advances "C" by 7.22 and "e" by 5.56.
        let pieces = row("F1", 700.0, &[72.0, 79.22, 84.78, 200.0, 330.0, 440.0], &["C", "e", "ll", "1", "Cell", "1"]);
        let whole = [row("F1", 686.0, &xs, &["Bolt", "1", "Pin", "4"]), row("F1", 672.0, &xs, &["Nut", "2", "Cap", "5"])];
        assert_eq!(refusal(page(&[pieces, whole.concat()].concat(), "")), HALVES, "one label drawn in pieces");
        let left = [["Bolt", "1"], ["Nut", "2"], ["Pin", "3"]];
        let right = [["Red", "4"], ["Blue", "5"], ["Green", "6"]];
        let half = |xs: &[f64], cells: &[[&str; 2]; 3]| -> String { ys.iter().zip(cells).map(|(&y, texts)| row("F1", y, xs, texts)).collect() };
        assert_eq!(refusal(page(&[half(&xs[..2], &left), half(&xs[2..], &right)].concat(), "")), HALVES, "one drawn after the other");
    }

    #[test]
    fn a_raised_mark_drawn_as_its_own_object_does_not_cut_a_table_off_from_its_header() {
        // A 6.5 pt mark 3.5 above the first data row's baseline, beside its first cell.
        let mark = "BT /F1 6.5 Tf 104 703.5 Td (1) Tj ET ";
        let content = [
            row("F2", 714.0, &XS, &["Fruit", "Count", "Colour"]),
            mark.to_string(),
            row("F1", 700.0, &XS, &["Apples", "12", "Red"]),
            row("F1", 686.0, &XS, &["Pears", "7", "Green"]),
            row("F1", 672.0, &XS, &["Plums", "30", "Purple"]),
        ]
        .concat();
        let mut doc = page(&content, "");
        autotag_text(&mut doc).unwrap();
        let mut expected = vec!["TH"; 3];
        expected.extend(["TD"; 9]);
        assert_eq!(kinds(&doc), table(&expected));
    }

    #[test]
    fn a_line_is_measured_from_its_first_largest_text_so_a_stepped_baseline_does_not_chain() {
        let item = |x: f64, y: f64| Item { text: "a", index: 0, x0: x, x1: x + 5.0, y, size: 10.0, chars: 1, printed: 1, bold: false };
        let line = [item(72.0, 700.0), item(200.0, 696.0)];
        assert!(on_line(&line, &item(330.0, 696.0)));
        assert!(!on_line(&line, &item(330.0, 692.0)), "8 below the first item, though 4 below the last");
    }

    #[test]
    fn decimals_drawn_in_pieces_are_not_list_numbers() {
        // Helvetica advances a digit by 5.56 and a full stop by 2.78: the pieces touch.
        let value = |x: f64, y: f64, whole: &str, fraction: &str| row("F1", y, &[x, x + 5.56, x + 8.34], &[whole, ".", fraction]);
        let line = |(y, (a, b, c, d)): (f64, (&str, &str, &str, &str))| [value(72.0, y, a, b), value(300.0, y, c, d)].concat();
        let rows = [("1", "25", "4", "50"), ("2", "50", "5", "75"), ("3", "75", "6", "25")];
        assert_eq!(refusal(page(&[700.0, 686.0, 672.0].into_iter().zip(rows).map(line).collect::<String>(), "")), None);
    }

    #[test]
    fn labels_that_differ_only_in_a_space_are_not_repeated_labels() {
        let xs = [72.0, 200.0, 330.0, 440.0];
        let content = [
            row("F1", 700.0, &xs, &["A B", "1", "AB", "1"]),
            row("F1", 686.0, &xs, &["Bolt", "2", "Pin", "4"]),
            row("F1", 672.0, &xs, &["Nut", "3", "Cap", "5"]),
        ]
        .concat();
        assert_eq!(refusal(page(&content, "")), None);
    }

    #[test]
    fn four_columns_with_a_wide_gap_in_the_middle_are_one_table() {
        let xs = [72.0, 120.0, 400.0, 460.0];
        let cells = [["Bolt", "1", "Red", "4"], ["Nut", "2", "Blue", "5"], ["Pin", "3", "Green", "6"]];
        let ys = [700.0, 686.0, 672.0];
        let by_row: String = ys.iter().zip(&cells).map(|(&y, texts)| row("F1", y, &xs, texts)).collect();
        assert_eq!(refusal(page(&by_row, "")), None);
        let by_column: String = (0..4).flat_map(|c| (0..3).map(move |r| cell("F1", xs[c], ys[r], cells[r][c]))).collect();
        assert_eq!(refusal(page(&by_column, "")), None, "drawn column by column");
    }
}
