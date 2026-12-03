//! Tables set without ruled lines: a grid of text whose columns only space keeps apart.
//!
//! A typesetter sets each row of such a table on one baseline and each column at a tab stop, so
//! the space between two columns stays empty from row to row, and the cells of one column line up
//! on their left or their right edges. Running text does neither: its lines wrap where the measure
//! ends, and any gap down a column of it (a river) moves from line to line. A page set in columns
//! keeps one gutter empty too, but its lines are long and wrap at the gutter, where a grid's cells
//! are short and end where their text does.
//!
//! Here the rows are the lines the page's rows of text share ([`same_line`]); a row of a paragraph
//! of several rows (a column of figures set as one block) is a line of its own. A gap wider than a
//! justified word space ([`JUSTIFIED_GAP`]) separates two cells. Three or more lines in a row with
//! two or more cells, whose gaps leave the same columns empty in every line, whose columns each line
//! up three cells on one edge, and whose columns do not wrap as running text does, are a table.

use super::flow::{is_bullet, is_item_label, is_note_mark};
use super::layout::{Block, Cell, JUSTIFIED_GAP, MAX_COLS, Table, join_cell};
use super::typo::{ALIGN, MAX_PITCH, UPRIGHT, WORD_GAP, first_word_width, one_line, same_line, would_fit_next_word};

/// The fewest rows a table without rules has, and the fewest cells each of its columns lines up on
/// one edge. Two rows of two cells side by side are as often a pair of labels and values, or two
/// lines that happen to share a gap, as a table; a third row whose cells keep the same columns
/// and line up with the two above is a grid set by design. Without rules, the rows are all the
/// evidence there is, so it takes three.
const MIN_ROWS: usize = 3;
/// The fewest columns: one column of lines is a list.
const MIN_COLS: usize = 2;
/// The most rows of text one page is read for such tables; past it there are none, so a hostile
/// page of many tiny runs stays quick (every step below is linear or n log n in them).
const MAX_PIECES: usize = 20_000;
/// The widest gap (as a multiple of the size) between a list's label and its text: a hanging
/// indent's tab. Farther apart, a row number and the text are a table's cells.
const LABEL_GAP: f64 = 6.0;

/// One row of a block: a line of text on the page, as a table's cell would hold it.
struct Piece {
    block: usize,
    rect: [f64; 4],
    text: String,
    size: f64,
    /// How wide (points) its first word is.
    first_word: f64,
    /// A list's label or bullet: it hangs before the text it labels, which it joins.
    label: bool,
}

/// The cells of one line: pieces (indices into the page's pieces) less than a justified word space
/// apart, left to right.
struct LineCell {
    x0: f64,
    x1: f64,
    size: f64,
    pieces: Vec<usize>,
}

/// The tables set without rules among `blocks`, and per block whether a table took it. The page's
/// rules (`_rules`) come with the call, as every table detector takes them (`layout::in_rest`),
/// and are not read: the ruled tables were found before this runs, and these are found by their
/// text alone, whatever lines a page draws near them (a rule under a header row, a box around
/// the page).
pub(crate) fn tables(blocks: &[Block], _rules: &[[f64; 4]]) -> (Vec<Table>, Vec<bool>) {
    let mut consumed = vec![false; blocks.len()];
    let Some((pieces, obstacles)) = pieces(blocks) else { return (Vec::new(), consumed) };
    if pieces.len() < MIN_ROWS * MIN_COLS {
        return (Vec::new(), consumed);
    }
    let lines = lines(&pieces);
    // A line a block of rows that can't be told apart reaches into can't be a table's row. The
    // blocks by their bottoms, with the highest top among each and those before it: whether one
    // spans a height is one search, however many there are.
    let mut obstacles = obstacles;
    obstacles.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let tops: Vec<f64> = obstacles
        .iter()
        .scan(f64::NEG_INFINITY, |hi, o| {
            *hi = hi.max(o[3]);
            Some(*hi)
        })
        .collect();
    let spanned = |mid: f64| {
        crate::layout::count_lookup_steps(1);
        let below = obstacles.partition_point(|o| o[1] <= mid);
        below.checked_sub(1).and_then(|k| tops.get(k)).is_some_and(|hi| mid <= *hi)
    };
    let broken: Vec<bool> = lines
        .iter()
        .map(|cells| {
            let (lo, hi) = cells
                .iter()
                .flat_map(|c| &c.pieces)
                .filter_map(|&p| pieces.get(p))
                .fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.rect[1]), hi.max(p.rect[3])));
            spanned((lo + hi) / 2.0)
        })
        .collect();
    let top = |l: usize| {
        lines.get(l).into_iter().flatten().flat_map(|c| &c.pieces).filter_map(|&p| pieces.get(p)).map(|p| p.rect[3]).fold(f64::MIN, f64::max)
    };
    let size = |l: usize| lines.get(l).into_iter().flatten().map(|c| c.size).fold(0.0, f64::max);
    // Each piece's line, so a block's other rows are found.
    let mut line_of = vec![0usize; pieces.len()];
    for (l, cells) in lines.iter().enumerate() {
        for &p in cells.iter().flat_map(|c| &c.pieces) {
            if let Some(slot) = line_of.get_mut(p) {
                *slot = l;
            }
        }
    }
    // The lines each block's rows are on, first to last, and the lines the blocks of each line reach.
    let mut block_span: Vec<Option<[usize; 2]>> = vec![None; blocks.len()];
    for (p, piece) in pieces.iter().enumerate() {
        if let (Some(span), Some(&l)) = (block_span.get_mut(piece.block), line_of.get(p)) {
            *span = Some(span.map_or([l, l + 1], |[a, z]| [a.min(l), z.max(l + 1)]));
        }
    }
    let reach: Vec<[usize; 2]> = lines
        .iter()
        .enumerate()
        .map(|(l, cells)| {
            cells
                .iter()
                .flat_map(|c| &c.pieces)
                .filter_map(|&p| pieces.get(p))
                .filter_map(|p| block_span.get(p.block).copied().flatten())
                .fold([l, l + 1], |[a, z], [lo, hi]| [a.min(lo), z.max(hi)])
        })
        .collect();
    let candidate = |l: usize| !broken.get(l).copied().unwrap_or(true) && lines.get(l).is_some_and(|c| c.len() >= MIN_COLS);
    let mut used = vec![false; lines.len()];
    let mut out = Vec::new();
    let mut l = 0;
    while l < lines.len() {
        if !candidate(l) {
            l += 1;
            continue;
        }
        // The lines that follow one another at a line's pitch or less, each with two cells or more.
        let start = l;
        l += 1;
        while l < lines.len() && candidate(l) && top(l - 1) - top(l) <= MAX_PITCH * size(l - 1).max(size(l)) {
            l += 1;
        }
        let core = [start, l];
        if core[1] - core[0] < MIN_ROWS {
            continue;
        }
        let Some(span) = whole_blocks(core, &reach, &broken, &used) else { continue };
        let Some(table) = grid(core, span, &lines, &pieces, blocks) else { continue };
        for k in span[0]..span[1] {
            if let Some(u) = used.get_mut(k) {
                *u = true;
            }
            for &p in lines.get(k).into_iter().flatten().flat_map(|c| &c.pieces) {
                if let Some(c) = pieces.get(p).and_then(|p| consumed.get_mut(p.block)) {
                    *c = true;
                }
            }
        }
        out.push(table);
        l = l.max(span[1]);
    }
    (out, consumed)
}

/// The rows of `blocks` as pieces, and the boxes of the blocks whose rows can't be told apart.
/// `None` past [`MAX_PIECES`].
fn pieces(blocks: &[Block]) -> Option<(Vec<Piece>, Vec<[f64; 4]>)> {
    let mut pieces = Vec::new();
    let mut obstacles = Vec::new();
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[0] <= r[2] && r[1] <= r[3];
    for (i, b) in blocks.iter().enumerate() {
        if b.text.trim().is_empty() || !finite(&b.rect) {
            continue;
        }
        if b.rotation.abs() > UPRIGHT || !(b.size.is_finite() && b.size > 0.0) {
            obstacles.push(b.rect);
            continue;
        }
        let n = b.row_boxes.len();
        let texts: Vec<String> = if n >= 2 {
            if b.rows.len() == n {
                b.rows.iter().map(|r| r.text.clone()).collect()
            } else if b.text.split('\n').count() == n {
                b.text.split('\n').map(str::to_string).collect()
            } else {
                obstacles.push(b.rect);
                continue;
            }
        } else if one_line(b.rect[3] - b.rect[1], b.size) {
            vec![b.text.clone()]
        } else {
            obstacles.push(b.rect);
            continue;
        };
        let boxes: Vec<[f64; 4]> = if n >= 2 { b.row_boxes.clone() } else { vec![b.rect] };
        if boxes.iter().any(|r| !finite(r)) {
            obstacles.push(b.rect);
            continue;
        }
        let label = is_bullet(b) || is_note_mark(b) || is_item_label(&b.text);
        for (k, (text, rect)) in texts.into_iter().zip(boxes).enumerate() {
            let text = text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            // A row whose words stand further apart than a justified word space holds several
            // cells, as rows of separate blocks that far apart do ([`lines`]): a table whose
            // rows the page sets as one run each, its columns kept apart by space alone.
            for (n, (text, rect, words)) in cells_of(&text, rect, b.row_words.get(k).map(Vec::as_slice), b.size).into_iter().enumerate() {
                if pieces.len() >= MAX_PIECES {
                    return None;
                }
                let word = first_word_width(words, &text, &text, rect);
                pieces.push(Piece { block: i, rect, text, size: b.size, first_word: word.unwrap_or(0.0), label: label && n == 0 });
            }
        }
    }
    Some((pieces, obstacles))
}

/// A stretch of a row that stands apart as a cell: its text, its box, and its words' boxes.
type RowCell<'w> = (String, [f64; 4], Option<&'w [[f64; 4]]>);

/// A row's `text` (in box `rect`, its words' boxes `words`, at `size`) split where its words stand
/// more than a justified word space ([`JUSTIFIED_GAP`]) apart: each stretch's text, box and words.
/// The whole row when its words' boxes aren't known one for each of its words, or none stands
/// apart.
fn cells_of<'w>(text: &str, rect: [f64; 4], words: Option<&'w [[f64; 4]]>, size: f64) -> Vec<RowCell<'w>> {
    let whole = || vec![(text.to_string(), rect, words)];
    let texts: Vec<&str> = text.split_whitespace().collect();
    let Some(boxes) = words.filter(|w| w.len() >= 2 && w.len() == texts.len()) else { return whole() };
    if boxes.iter().any(|w| !w.iter().all(|v| v.is_finite())) {
        return whole();
    }
    let mut cells: Vec<RowCell<'w>> = Vec::new();
    let mut start = 0;
    for j in 1..=boxes.len() {
        let apart = match (boxes.get(j - 1), boxes.get(j)) {
            (Some(a), Some(b)) => b[0] - a[2] > JUSTIFIED_GAP * size,
            _ => true,
        };
        if !apart {
            continue;
        }
        let (Some(group), Some(stretch)) = (boxes.get(start..j), texts.get(start..j)) else { return whole() };
        let x0 = group.iter().map(|w| w[0]).fold(f64::INFINITY, f64::min);
        let x1 = group.iter().map(|w| w[2]).fold(f64::NEG_INFINITY, f64::max);
        cells.push((stretch.join(" "), [x0, rect[1], x1, rect[3]], Some(group)));
        start = j;
    }
    if cells.len() < 2 { whole() } else { cells }
}

/// The page's lines, top down, each as its cells left to right: pieces on one line ([`same_line`])
/// with a gap of at most a justified word space ([`JUSTIFIED_GAP`]) are one cell, and a list's
/// label joins the text after it.
fn lines(pieces: &[Piece]) -> Vec<Vec<LineCell>> {
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&pieces[a].rect, &pieces[b].rect);
        b[3].total_cmp(&a[3]).then(a[0].total_cmp(&b[0]))
    });
    let mut grouped: Vec<Vec<usize>> = Vec::new();
    for p in order {
        let Some(piece) = pieces.get(p) else { continue };
        match grouped.last_mut() {
            Some(line) if line.first().and_then(|&f| pieces.get(f)).is_some_and(|f| same_line(f.rect, piece.rect)) => line.push(p),
            _ => grouped.push(vec![p]),
        }
    }
    grouped
        .into_iter()
        .map(|mut line| {
            line.sort_by(|&a, &b| pieces[a].rect[0].total_cmp(&pieces[b].rect[0]));
            let mut cells: Vec<LineCell> = Vec::new();
            for p in line {
                let Some(piece) = pieces.get(p) else { continue };
                let joins = cells.last().is_some_and(|c| {
                    let labelled = c.pieces.iter().all(|&q| pieces.get(q).is_some_and(|q| q.label));
                    let gap = piece.rect[0] - c.x1;
                    (labelled && gap <= LABEL_GAP * c.size.max(piece.size)) || gap <= JUSTIFIED_GAP * c.size.max(piece.size)
                });
                match cells.last_mut() {
                    Some(c) if joins => {
                        c.x1 = c.x1.max(piece.rect[2]);
                        c.size = c.size.max(piece.size);
                        c.pieces.push(p);
                    }
                    _ => cells.push(LineCell { x0: piece.rect[0], x1: piece.rect[2], size: piece.size, pieces: vec![p] }),
                }
            }
            cells
        })
        .collect()
}

/// The lines `core` widened to take every row of each block it has a row of: a paragraph of two
/// rows whose second row is a table's first is the table's header. `None` when a block's rows
/// reach past a line that can't join (broken, or another table's).
fn whole_blocks(core: [usize; 2], reach: &[[usize; 2]], broken: &[bool], used: &[bool]) -> Option<[usize; 2]> {
    let [mut a, mut z] = core;
    // The lines looked at so far, `[a, z)` once all of them are: each line is looked at once.
    let [mut seen_a, mut seen_z] = [a, a];
    while seen_a > a || seen_z < z {
        let k = if seen_z < z {
            seen_z += 1;
            seen_z - 1
        } else {
            seen_a -= 1;
            seen_a
        };
        if broken.get(k).copied().unwrap_or(true) || used.get(k).copied().unwrap_or(true) {
            return None;
        }
        let [lo, hi] = reach.get(k).copied()?;
        a = a.min(lo);
        z = z.max(hi);
    }
    Some([a, z])
}

/// The table the lines `span` (holding the lines `core`) make, when they make one: the columns are
/// the stretches their cells cover, kept apart by gaps wider than a justified word space that are
/// empty on every line; every line of `core` has cells in two columns or more; each column lines
/// up at least [`MIN_ROWS`] cells on their left or their right edges, give or take an eighth of an
/// em ([`ALIGN`]); and no column wraps as running text does ([`runs_on`]).
fn grid(core: [usize; 2], span: [usize; 2], lines: &[Vec<LineCell>], pieces: &[Piece], blocks: &[Block]) -> Option<Table> {
    let rows = lines.get(span[0]..span[1])?;
    let mut cells: Vec<&LineCell> = rows.iter().flatten().collect();
    cells.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    // The columns: the cells' stretches, merged where they overlap or stand a word space apart.
    let mut cols: Vec<[f64; 3]> = Vec::new(); // [x0, x1, size]
    for c in &cells {
        match cols.last_mut() {
            Some(col) if c.x0 - col[1] <= JUSTIFIED_GAP * col[2].max(c.size) => {
                col[1] = col[1].max(c.x1);
                col[2] = col[2].max(c.size);
            }
            _ => cols.push([c.x0, c.x1, c.size]),
        }
    }
    if !(MIN_COLS..=MAX_COLS).contains(&cols.len()) {
        return None;
    }
    let column = |x: f64| cols.iter().position(|c| c[0] <= x && x <= c[1]);
    let occupied = |cells: &[LineCell]| {
        let mut cs: Vec<usize> = cells.iter().filter_map(|c| column(c.x0)).collect();
        cs.dedup();
        cs.len()
    };
    if lines.get(core[0]..core[1])?.iter().any(|l| occupied(l) < MIN_COLS) {
        return None;
    }
    for (ci, col) in cols.iter().enumerate() {
        let mine: Vec<&LineCell> = cells.iter().copied().filter(|c| column(c.x0) == Some(ci)).collect();
        let tol = ALIGN * col[2];
        let lefts: Vec<f64> = mine.iter().map(|c| c.x0).collect();
        let rights: Vec<f64> = mine.iter().map(|c| c.x1).collect();
        if aligned(lefts, tol).max(aligned(rights, tol)) < MIN_ROWS {
            return None;
        }
        if runs_on(rows, &column, ci, col, pieces) {
            return None;
        }
    }
    // The table: a row per line, a cell per column.
    let mut out_rows = Vec::with_capacity(rows.len());
    let (mut y0, mut y1) = (f64::MAX, f64::MIN);
    for line in rows {
        let mut row: Vec<Option<Cell>> = vec![None; cols.len()];
        let mut line_size = 0.0f64;
        for c in line {
            let slot = column(c.x0).and_then(|ci| row.get_mut(ci))?;
            for &p in &c.pieces {
                let Some(piece) = pieces.get(p) else { continue };
                let Some(b) = blocks.get(piece.block) else { continue };
                y0 = y0.min(piece.rect[1]);
                y1 = y1.max(piece.rect[3]);
                line_size = line_size.max(piece.size);
                let part = Block {
                    text: piece.text.clone(),
                    rect: piece.rect,
                    size: b.size,
                    bold: b.bold,
                    italic: b.italic,
                    color: b.color,
                    font: b.font.clone(),
                    ..Block::default()
                };
                match slot {
                    Some(cell) => {
                        join_cell(cell, " ", &part);
                        cell.rect = [
                            cell.rect[0].min(part.rect[0]),
                            cell.rect[1].min(part.rect[1]),
                            cell.rect[2].max(part.rect[2]),
                            cell.rect[3].max(part.rect[3]),
                        ];
                    }
                    None => {
                        *slot = Some(Cell {
                            text: part.text.clone(),
                            size: part.size,
                            bold: part.bold,
                            italic: part.italic,
                            color: part.color,
                            span: 1,
                            rect: part.rect,
                            font: part.font.clone(),
                            ..Cell::default()
                        })
                    }
                }
            }
        }
        let size = if line_size > 0.0 { line_size } else { cols.first().map_or(0.0, |c| c[2]) };
        out_rows.push(row.into_iter().map(|c| c.unwrap_or(Cell { text: String::new(), size, span: 1, ..Cell::default() })).collect());
    }
    let (Some(first), Some(last)) = (cols.first(), cols.last()) else { return None };
    Some(Table { rect: [first[0], y0, last[1], y1], cols: cols.iter().map(|c| c[0]).collect(), rows: out_rows, ruled: None })
}

/// The most of `edges` within `tol` of one another.
fn aligned(mut edges: Vec<f64>, tol: f64) -> usize {
    edges.sort_by(f64::total_cmp);
    let mut best = 0;
    let mut i = 0;
    for j in 0..edges.len() {
        while edges.get(j).zip(edges.get(i)).is_some_and(|(b, a)| b - a > tol) {
            i += 1;
        }
        best = best.max((j + 1).saturating_sub(i));
    }
    best
}

/// Whether column `ci` (`col`: its stretch and text size) of `rows` wraps as running text: most
/// of the breaks between its cells on successive lines are wraps, a line of two words or more that
/// leaves the next line's first word no room before the column's edge, as a measure filled by
/// wrapping does. A cell of one word is set by itself, not wrapped: it is as wide wherever its line
/// would end, so a column of figures doesn't wrap however narrow it is. A grid's cells end where
/// their text does, with room to spare; only a header may wrap.
fn runs_on(rows: &[Vec<LineCell>], column: &dyn Fn(f64) -> Option<usize>, ci: usize, col: &[f64; 3], pieces: &[Piece]) -> bool {
    let (mut breaks, mut wraps) = (0usize, 0usize);
    for pair in rows.windows(2) {
        let [a, b] = [&pair[0], &pair[1]];
        let (Some(prev), Some(next)) = (a.iter().rfind(|c| column(c.x0) == Some(ci)), b.iter().find(|c| column(c.x0) == Some(ci))) else { continue };
        let words: usize = prev.pieces.iter().filter_map(|&p| pieces.get(p)).map(|p| p.text.split_whitespace().count()).sum();
        let first = next.pieces.first().and_then(|&p| pieces.get(p)).map_or(0.0, |p| p.first_word);
        breaks += 1;
        if words >= 2 && !would_fit_next_word(prev.x1 + WORD_GAP * col[2], col[1], first) {
            wraps += 1;
        }
    }
    wraps * 2 > breaks
}

#[cfg(test)]
mod tests {
    use super::super::layout::{CellTag, Row, tables};
    use super::*;

    /// A block of `rows` set one under another at `x`, the first row's top at `top`, `pitch`
    /// apart, each row `widths[k]` wide.
    fn column(rows: &[&str], widths: &[f64], x: f64, top: f64, size: f64, pitch: f64) -> Block {
        let boxes: Vec<[f64; 4]> = (0..rows.len())
            .map(|k| {
                let y1 = top - k as f64 * pitch;
                [x, y1 - size, x + widths.get(k).copied().unwrap_or(10.0), y1]
            })
            .collect();
        let rect =
            boxes.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |r, b| [r[0].min(b[0]), r[1].min(b[1]), r[2].max(b[2]), r[3].max(b[3])]);
        Block {
            text: rows.join(" "),
            rect,
            size,
            rows: rows.iter().map(|t| Row { text: (*t).into(), wrap: None }).collect(),
            row_boxes: if rows.len() > 1 { boxes } else { Vec::new() },
            ..Block::default()
        }
    }

    /// A table set without rules whose columns are each one paragraph of several rows (the ages
    /// and the amounts of a tax worksheet's table), under a header of one-line labels, beside a
    /// title: rows by their shared lines, columns by the gaps empty on every line.
    fn worksheet_table() -> Vec<Block> {
        let (size, pitch) = (8.0, 9.6);
        vec![
            column(&["Table 1 for Line 3"], &[70.0], 120.0, 340.0, size, pitch),
            column(&["IF the age at annuity starting", "date was..."], &[110.0, 40.0], 66.0, 320.0, size, pitch),
            column(&["enter on line 3..."], &[55.0], 256.0, 310.4, size, pitch),
            column(
                &["55 or under", "56\u{2013}60", "61\u{2013}65", "66\u{2013}70", "71 or older"],
                &[38.0, 22.0, 22.0, 22.0, 40.0],
                95.0,
                300.8,
                size,
                pitch,
            ),
            column(&["300", "260", "240", "170", "120"], &[14.0; 5], 299.0, 300.8, size, pitch),
        ]
    }

    #[test]
    fn a_column_of_figures_set_as_one_paragraph_is_a_table() {
        let blocks = worksheet_table();
        let (found, consumed) = tables(&blocks, &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        let t = &found[0];
        let texts: Vec<Vec<&str>> = t.rows.iter().map(|r| r.iter().map(|c| c.text.as_str()).collect()).collect();
        assert_eq!(
            texts,
            [
                vec!["IF the age at annuity starting", ""],
                vec!["date was...", "enter on line 3..."],
                vec!["55 or under", "300"],
                vec!["56\u{2013}60", "260"],
                vec!["61\u{2013}65", "240"],
                vec!["66\u{2013}70", "170"],
                vec!["71 or older", "120"],
            ]
        );
        assert_eq!(consumed, [false, true, true, true, true], "the title stays a paragraph");
        assert!(t.ruled.is_none());
    }

    /// On a tagged page the tags say where the tagged tables are; text they leave untagged is
    /// still read for tables set without rules.
    #[test]
    fn untagged_grid_on_a_tagged_page_is_a_table() {
        let mut blocks = worksheet_table();
        let tag = CellTag { table: 1, row: 1, cell: 1, header: false, row_span: 1, col_span: 1 };
        let mut heading = column(&["Worksheet"], &[60.0], 66.0, 700.0, 10.0, 12.0);
        heading.cell = Some(tag);
        blocks.push(heading);
        let (found, consumed) = tables(&blocks, &[]);
        assert!(found.iter().any(|t| t.rows.len() == 7 && t.cols.len() == 2), "{found:?}");
        assert!(consumed.get(4).copied().unwrap_or(false));
    }

    /// A table whose rows the page sets as one run each, its columns kept apart by space alone
    /// (a paper's table of figures): each row is one block of one row, its words' boxes standing
    /// far apart between the columns. The words that stand apart are its cells.
    #[test]
    fn rows_set_as_one_run_each_are_a_table() {
        let (size, pitch) = (9.0, 10.0);
        // Each column's left edge and its cells, a word wide each, 5 pt a character.
        let cols = [72.0, 180.0, 240.0, 300.0];
        let rows = [
            ["3d-cube", "25", "27", "2.20x"],
            ["3d-morph", "5", "8", "2.86x"],
            ["crypto-aes", "50", "72", "1.64x"],
            ["regexp-dna", "2", "2", "4.21x"],
        ];
        let blocks: Vec<Block> = rows
            .iter()
            .enumerate()
            .map(|(k, cells)| {
                let top = 700.0 - k as f64 * pitch;
                let words: Vec<[f64; 4]> = cells.iter().zip(cols).map(|(c, x)| [x, top - size, x + 5.0 * c.len() as f64, top]).collect();
                let x1 = words.last().map_or(0.0, |w| w[2]);
                Block { text: cells.join(" "), rect: [72.0, top - size, x1, top], size, row_words: vec![words], ..Block::default() }
            })
            .collect();
        let (found, consumed) = tables(&blocks, &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        let texts: Vec<Vec<&str>> = found[0].rows.iter().map(|r| r.iter().map(|c| c.text.as_str()).collect()).collect();
        assert_eq!(texts, rows.iter().map(|r| r.to_vec()).collect::<Vec<_>>());
        assert!(consumed.iter().all(|c| *c));
    }

    /// A justified line whose word spaces stretch no wider than a justified line's stays one cell:
    /// lines of running text are no table.
    #[test]
    fn a_justified_line_stays_one_cell() {
        let words = [[72.0, 0.0, 100.0, 9.0], [106.0, 0.0, 130.0, 9.0], [137.0, 0.0, 160.0, 9.0]];
        let cells = cells_of("one two three", [72.0, 0.0, 160.0, 9.0], Some(&words), 9.0);
        assert_eq!(cells.len(), 1);
        // Words whose boxes don't match the text's words keep the row whole.
        assert_eq!(cells_of("one two", [72.0, 0.0, 160.0, 9.0], Some(&words), 9.0).len(), 1);
        let apart = [[72.0, 0.0, 100.0, 9.0], [140.0, 0.0, 150.0, 9.0]];
        assert_eq!(cells_of("name 25", [72.0, 0.0, 150.0, 9.0], Some(&apart), 9.0).len(), 2);
    }

    /// Two columns of running text side by side share their lines and keep a gutter empty, but
    /// their lines are full and wrap at the gutter: no table.
    #[test]
    fn page_columns_of_wrapped_text_are_no_table() {
        let row = "words that run on and fill the measure";
        let rows = [row; 6];
        let widths = [200.0, 199.0, 200.0, 198.0, 200.0, 120.0];
        let blocks = vec![column(&rows, &widths, 72.0, 700.0, 10.0, 12.0), column(&rows, &widths, 320.0, 700.0, 10.0, 12.0)];
        let (found, consumed) = tables(&blocks, &[]);
        assert!(found.is_empty(), "{found:?}");
        assert!(consumed.iter().all(|c| !c));
    }

    /// Lines with two cells whose edges don't line up (prose with a wide gap here and there) are
    /// no table.
    #[test]
    fn cells_that_line_up_on_no_edge_are_no_table() {
        let blocks = vec![
            column(&["a", "b", "c"], &[30.0, 50.0, 20.0], 72.0, 700.0, 10.0, 12.0),
            column(&["one two", "three four five", "six"], &[40.0, 70.0, 20.0], 200.0, 700.0, 10.0, 12.0),
        ];
        // Shift each row of the second block so that neither its left nor its right edges agree.
        let mut blocks = blocks;
        if let Some(b) = blocks.get_mut(1) {
            for (k, r) in b.row_boxes.iter_mut().enumerate() {
                r[0] += 13.0 * k as f64;
                r[2] += 29.0 * k as f64;
            }
        }
        assert!(tables(&blocks, &[]).0.is_empty());
    }

    /// Hostile input: boxes that are not numbers, sizes of zero, more rows than are read, and rows
    /// that don't match their texts end without a table and without a panic.
    #[test]
    fn hostile_blocks_end_quietly() {
        let mut odd = column(&["1", "2", "3"], &[5.0; 3], 0.0, 100.0, 10.0, 12.0);
        odd.row_boxes.truncate(2);
        odd.text = "1".into();
        let mut nan = column(&["x"], &[5.0], 50.0, 100.0, 10.0, 12.0);
        nan.rect = [f64::NAN, 0.0, f64::INFINITY, 1.0];
        let mut zero = column(&["y"], &[5.0], 90.0, 100.0, 0.0, 12.0);
        zero.size = 0.0;
        assert!(tables(&[odd, nan, zero], &[]).0.is_empty());
        let many: Vec<Block> =
            (0..=MAX_PIECES).map(|k| column(&["7"], &[5.0], (k % 50) as f64 * 12.0, 700.0 - (k / 50) as f64 * 12.0, 10.0, 12.0)).collect();
        let (found, _) = super::tables(&many, &[]);
        assert!(found.is_empty());
    }
}
