// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Reading order for auto-tagging: a page set in columns is read down each column, left to right.
//!
//! Only the order of the columns is inferred. Inside one column, and on any page without clear
//! columns, text keeps content order.
//!
//! - **Pieces.** Single-line text objects on one baseline, closer than [`PIECE_GAP_EM`], are one
//!   piece of a line, so a superscript, a bullet or a title drawn word by word is placed with its
//!   line.
//! - **Rows of cells.** Lines of two or more pieces that the page draws row by row are labels and
//!   values rather than columns when one side holds short text ([`reads_across`]). A block of
//!   them moves as one unit, and a page where they are at least half the rows keeps content order;
//!   there, fewer than [`MIN_PROSE_ROWS`] of them need not hold short text. The lines of paragraphs
//!   drawn whole and side by side count as rows of the page too ([`stacked_lines`]). Rows set far
//!   apart are judged as a group: it ends at a row of one run, at a block that reads across, or at
//!   a closely set block of three or more rows that does not, which is judged alone. Lists side by
//!   side, every run opening with an item number or bullet, are not labels and values.
//!   Rows of [`MIN_TABLE_RUNS`] runs or more with short cells are a table however its cells are
//!   drawn ([`tabular`]), and a line under one cell of such a row is that cell's next line.
//! - **Gutters.** A gutter is a vertical band at least [`GUTTER_EM`] wide that at most a fifth of
//!   the lines cross ([`LOW_SHARE`]). A shorter column standing in such a band has a gutter on
//!   each side of its own.
//! - **Columns.** A column needs [`MIN_COLUMN_LINES`] lines, a width of [`MIN_COLUMN_EM`], and
//!   must sit beside its neighbour for at least half the shorter one's height ([`BESIDE_SHARE`]);
//!   a gutter that fails is dropped and the rest are checked again.
//! - **Spanners.** Text that overlaps two columns, such as a title, splits the page into bands and
//!   keeps its place between them, together with anything else on its line. So does a running head
//!   or foot: one or two lines of small text over one column, set apart from the rest
//!   ([`HEAD_GAP_EM`]).
//!
//! A page whose columns are already drawn one after the other, in either direction, keeps content
//! order; one or two lines set apart ([`APART_EM`]) at its top or bottom do not count against that.
//! So does a page with any text whose position is not known.

use crate::autotag_roles::Evidence;
use crate::autotag_tables::{Candidate, NARROW_CELL_CHARS, ROW_GAP_EM, is_marker};

/// Two text objects on one line this many font sizes apart or more are separate pieces. Wider than
/// a word space (about a quarter to a third of an em), and under a gutter so that a long line does
/// not join the one across it.
const PIECE_GAP_EM: f64 = 0.8;
/// A bullet or item number belongs to text up to this many font sizes after it.
const MARKER_GAP_EM: f64 = 3.0;
/// Baselines this many font sizes apart or less are one line, superscripts included.
const LINE_EM: f64 = 0.5;
/// Gutter width in body ems: wider than any word space, so the gaps between words drawn as
/// separate objects never line up into one.
const GUTTER_EM: f64 = 1.0;
/// The most lines that may cross a gutter, as a share of the lines at the busiest x: room for a
/// title, a caption or a rule of text over the columns, but not for a paragraph's ragged edge.
const LOW_SHARE: i64 = 5;
/// A column holds at least this many lines; fewer is a label or a note.
const MIN_COLUMN_LINES: i64 = 3;
/// Fewer rows of cells than this are not told apart from lines of two columns.
const MIN_CELL_ROWS: usize = 3;
/// A colon, plain or full-width, that sets a label off from its value.
const COLONS: [char; 2] = [':', '\u{FF1A}'];
/// A row of this many runs or more is a row of a table rather than a label and its value.
const MIN_TABLE_RUNS: usize = 3;
/// Fewer lines than this, drawn row by row across a gutter, are as likely wordy labels and values
/// as columns.
const MIN_PROSE_ROWS: usize = 6;
/// The one or two outermost lines, further than this many body ems from everything else, do not
/// say in which order the columns are drawn.
const APART_EM: f64 = 2.0;
/// Such lines are a running head or foot when they are further than this many body ems away, more
/// than a blank line between paragraphs, and hold body-size text or smaller over one column only.
const HEAD_GAP_EM: f64 = 3.0;
/// A column is at least this many body ems wide: a few words a line. Narrower runs are lists of
/// labels or numbers whose content order is as good as any.
const MIN_COLUMN_EM: f64 = 8.0;
/// Two neighbouring columns overlap vertically by at least this share of the shorter one, so the
/// gutter runs most of the text's height rather than being the gap beside one indented block.
const BESIDE_SHARE: f64 = 0.5;
/// More candidate gutters than this is not a page of columns but scattered labels, as on a chart;
/// it also bounds the work of checking them.
const MAX_GUTTERS: usize = 8;

/// What is placed as a whole: a piece of a line, a text object of several lines, one table, or a
/// block of labels and values.
#[derive(Clone)]
struct Unit {
    members: Vec<usize>,
    x0: f64,
    x1: f64,
    /// Lowest and highest baseline.
    low: f64,
    high: f64,
    lines: i64,
    /// The largest font size.
    size: f64,
    /// Only a bullet or an item number.
    marker: bool,
}

impl Unit {
    fn absorb(&mut self, other: Unit) {
        self.members.extend(other.members);
        (self.x0, self.x1) = (self.x0.min(other.x0), self.x1.max(other.x1));
        (self.low, self.high) = (self.low.min(other.low), self.high.max(other.high));
        self.size = self.size.max(other.size);
        self.marker = false;
    }

    /// How many font sizes away the next text on the line may be and still join.
    fn gap(&self) -> f64 {
        if self.marker { MARKER_GAP_EM } else { PIECE_GAP_EM }
    }

    /// The unit's first text object in content order.
    fn first(&self) -> usize {
        self.members.iter().copied().min().unwrap_or(usize::MAX)
    }
}

/// The page's text objects, by index, in reading order; `None` keeps content order.
pub(crate) fn reading_order(objects: &[Evidence], tables: &[Candidate]) -> Option<Vec<usize>> {
    let em = body_size(objects)?;
    let (mut units, singles) = units(objects, tables)?;
    let pieces = pieces(singles, stacked_lines(&units, objects), &units, objects)?;
    units.extend(pieces);
    let columns = columns(&units, em)?;
    let tolerance = em * LINE_EM;
    units.sort_by_key(Unit::first);
    let up = |u: &Unit| u.high;
    let down = |u: &Unit| -u.low;
    let within = |u: &Unit| column_of(&columns, u, tolerance);
    let running = |outer: &[&Unit]| outer.iter().all(|u| u.size <= em && within(u) == outer.first().and_then(|f| within(f)));
    let (head, foot) = (outermost(&units, em, HEAD_GAP_EM, up, running), outermost(&units, em, HEAD_GAP_EM, down, running));
    let (top, bottom) = (outermost(&units, em, APART_EM, up, |_| true), outermost(&units, em, APART_EM, down, |_| true));
    let placed: Vec<(Option<usize>, &Unit)> = units.iter().map(|u| (within(u).filter(|_| up(u) < head && down(u) < foot), u)).collect();
    let drawn = || placed.iter().filter(|(_, u)| up(u) < top && down(u) < bottom).filter_map(|p| p.0);
    if drawn().is_sorted() || drawn().is_sorted_by(|a, b| a >= b) {
        return None;
    }
    let mut spanners: Vec<f64> = placed.iter().filter(|p| p.0.is_none()).map(|p| p.1.high).collect();
    spanners.sort_by(|a, b| b.total_cmp(a));
    let mut keys: Vec<Option<(usize, usize)>> = vec![None; objects.len()];
    for (column, unit) in placed {
        let band = spanners.partition_point(|&s| s > unit.high + tolerance);
        let on_spanner = spanners.get(band).is_some_and(|&s| s >= unit.high - tolerance);
        let key = (band, column.filter(|_| !on_spanner).unwrap_or(columns.len()));
        for &i in &unit.members {
            *keys.get_mut(i)? = Some(key);
        }
    }
    // An object with no text goes with the one drawn before it, or at the start with the one after.
    let mut last = keys.iter().copied().flatten().next()?;
    let mut order: Vec<((usize, usize), usize)> = Vec::with_capacity(keys.len());
    for (i, key) in keys.into_iter().enumerate() {
        last = key.unwrap_or(last);
        order.push((last, i));
    }
    order.sort_unstable();
    Some(order.into_iter().map(|(_, i)| i).collect())
}

/// How far out along `at` the page's one or two outermost lines start, when they are more than
/// `gap` ems from everything else and `fits` accepts them; infinite otherwise.
fn outermost(units: &[Unit], em: f64, gap: f64, at: impl Fn(&Unit) -> f64, fits: impl Fn(&[&Unit]) -> bool) -> f64 {
    let mut sorted: Vec<&Unit> = units.iter().collect();
    sorted.sort_by(|a, b| at(b).total_cmp(&at(a)));
    let mut lines = 1i64;
    for (i, pair) in sorted.windows(2).enumerate() {
        let [outer, next] = pair else { break };
        let step = at(outer) - at(next);
        if step > gap * em {
            let accepted = sorted.get(..=i).is_some_and(|run| run.iter().all(|u| u.lines == 1) && fits(run));
            return if accepted { at(outer) } else { f64::INFINITY };
        }
        lines = lines.saturating_add(i64::from(step > LINE_EM * em));
        if lines >= MIN_COLUMN_LINES {
            break;
        }
    }
    f64::INFINITY
}

/// Whether `order` lists each of `0..len` once.
pub(crate) fn is_permutation(order: &[usize], len: usize) -> bool {
    let mut seen = vec![false; len];
    order.len() == len && order.iter().all(|&i| seen.get_mut(i).is_some_and(|s| !std::mem::replace(s, true)))
}

/// The page's tables and text objects of several lines, and apart from them its single lines.
/// Objects with no text are left out. `None` when text sits where it cannot be placed.
fn units(objects: &[Evidence], tables: &[Candidate]) -> Option<(Vec<Unit>, Vec<Unit>)> {
    let unit = |i: usize| {
        let e = objects.get(i)?;
        let [x0, low, x1, high] = e.place.filter(|p| p.iter().all(|v| v.is_finite()))?;
        let lines = i64::try_from(e.lines.max(1)).unwrap_or(i64::MAX);
        Some(Unit { members: vec![i], x0, x1, low, high, lines, size: e.size, marker: is_marker(&e.text) })
    };
    let mut tabled = vec![false; objects.len()];
    let (mut whole, mut singles) = (Vec::new(), Vec::new());
    for candidate in tables {
        let Ok(grid) = &candidate.outcome else { continue };
        let mut table: Option<Unit> = None;
        for &i in grid.rows.iter().flatten().flatten() {
            *tabled.get_mut(i)? = true;
            match &mut table {
                Some(t) => t.absorb(unit(i)?),
                None => table = unit(i),
            }
        }
        let mut table = table?;
        table.lines = i64::try_from(candidate.rows).unwrap_or(i64::MAX);
        whole.push(table);
    }
    for (i, (e, tabled)) in objects.iter().zip(tabled).enumerate() {
        if !tabled && (e.chars > 0 || e.unmapped) {
            if e.lines > 1 { &mut whole } else { &mut singles }.push(unit(i)?);
        }
    }
    Some((whole, singles))
}

/// The lines of paragraphs drawn as whole text objects side by side, counted on the side with
/// fewer. A block with nothing beside it, or with lines too short for prose, such as an address,
/// says nothing about columns; blanks are not counted in the length of a line here.
fn stacked_lines(units: &[Unit], objects: &[Evidence]) -> usize {
    let prose = |e: &Evidence| e.lines > 1 && e.chars > NARROW_CELL_CHARS.saturating_mul(e.lines);
    let whole = |u: &&Unit| matches!(u.members.as_slice(), &[i] if objects.get(i).is_some_and(prose));
    let mut text: Vec<&Unit> = units.iter().filter(whole).collect();
    text.sort_by(|a, b| b.high.total_cmp(&a.high));
    let mut lowest = f64::INFINITY;
    // Runs of paragraphs that overlap in height.
    let mut bands: Vec<Vec<&Unit>> = Vec::new();
    for unit in text {
        match bands.last_mut() {
            Some(band) if unit.high >= lowest => band.push(unit),
            _ => {
                bands.push(vec![unit]);
                lowest = f64::INFINITY;
            }
        }
        lowest = lowest.min(unit.low);
    }
    let fewer = |band: &Vec<&Unit>| {
        let split = band.iter().map(|u| u.x1).fold(f64::INFINITY, f64::min);
        let (left, right) =
            band.iter().fold((0i64, 0i64), |(l, r), u| if u.x0 < split { (l.saturating_add(u.lines), r) } else { (l, r.saturating_add(u.lines)) });
        left.min(right)
    };
    usize::try_from(bands.iter().map(fewer).fold(0i64, i64::saturating_add)).unwrap_or(0)
}

/// Single lines joined into pieces, with each block of labels and values as one unit. `None` when
/// the page, with its `stacked` lines in text objects of several, is mostly labels and values.
/// Rows set apart are never grouped across one of the `whole` units, tables and paragraphs.
fn pieces(singles: Vec<Unit>, stacked: usize, whole: &[Unit], objects: &[Evidence]) -> Option<Vec<Unit>> {
    let rows = rows(singles);
    let all = rows.len().saturating_add(stacked);
    let (mut out, mut loose): (Vec<Unit>, Vec<Vec<Unit>>) = (Vec::new(), Vec::new());
    let (mut block, mut spread): (Vec<Vec<Unit>>, Vec<Vec<Unit>>) = (Vec::new(), Vec::new());
    let mut prev: Option<f64> = None;
    for row in rows {
        let high = row.first().map_or(f64::NAN, |r| r.high);
        if prev.is_some_and(|a| whole.iter().any(|w| w.high < a && w.low > high)) {
            settle(&mut block, &mut spread, objects, &mut out, &mut loose);
            flush(&mut spread, objects, &mut out, &mut loose);
        }
        prev = Some(high);
        let single = runs(&row).nth(1).is_none();
        if single && block.last_mut().is_some_and(|above| wrapped_under(above, &row)) {
            continue;
        }
        let near = block.last().and_then(|above| above.first()).zip(row.first());
        if single || near.is_some_and(|(above, r)| above.high - r.high > ROW_GAP_EM * above.size.max(r.size)) {
            settle(&mut block, &mut spread, objects, &mut out, &mut loose);
        }
        if single {
            flush(&mut spread, objects, &mut out, &mut loose);
            out.extend(row);
        } else {
            block.push(row);
        }
    }
    settle(&mut block, &mut spread, objects, &mut out, &mut loose);
    flush(&mut spread, objects, &mut out, &mut loose);
    // Rows that make no block of their own still say what the page is when most lines are such rows.
    let few = loose.len() < MIN_PROSE_ROWS
        && drawn_across(&loose)
        && listed_rows(&loose.iter().map(Vec::as_slice).collect::<Vec<_>>(), objects).saturating_mul(2) <= loose.len();
    if loose.len().saturating_mul(2) >= all && (few || reads_across(&loose, objects)) {
        return None;
    }
    out.extend(loose.into_iter().flatten());
    Some(out)
}

/// Moves `block` to `out` as one unit when it reads across, after judging the `spread` rows before
/// it, and otherwise adds its rows to `loose` when there are enough to judge alone, else to `spread`.
fn settle(block: &mut Vec<Vec<Unit>>, spread: &mut Vec<Vec<Unit>>, objects: &[Evidence], out: &mut Vec<Unit>, loose: &mut Vec<Vec<Unit>>) {
    if reads_across(block, objects) {
        flush(spread, objects, out, loose);
        join(block, out);
    } else if tabular(block, objects) {
        // Only the rows from the first to the last of the table's: lines above or below it that
        // are not its rows are judged on their own, so they are still read down their columns.
        let (mut above, mut below) = beside_table(block, objects);
        settle(&mut above, spread, objects, out, loose);
        flush(spread, objects, out, loose);
        join(block, out);
        settle(&mut below, spread, objects, out, loose);
    } else if block.len() >= MIN_CELL_ROWS {
        // Enough rows to be judged alone: they end the group of rows set apart, not join it.
        flush(spread, objects, out, loose);
        loose.append(block);
    } else {
        spread.append(block);
    }
}

/// Takes from `block` the rows above its first row of [`MIN_TABLE_RUNS`] runs and below its last,
/// and returns them: those above, then those below. A row of two short runs right against those
/// rows stays: it is the table's title or total, not prose.
fn beside_table(block: &mut Vec<Vec<Unit>>, objects: &[Evidence]) -> (Vec<Vec<Unit>>, Vec<Vec<Unit>>) {
    let wide = |row: &Vec<Unit>| runs(row).count() >= MIN_TABLE_RUNS;
    // A title or total row is two runs, each short: more runs are a row of the table, and wider ones are prose.
    let title_like = |row: &Vec<Unit>| {
        let short = |run: &[Unit]| {
            run.iter().flat_map(|p| &p.members).filter_map(|&i| objects.get(i)).fold(0usize, |n, e| n.saturating_add(e.chars)) <= NARROW_CELL_CHARS
        };
        runs(row).count() == 2 && runs(row).all(short)
    };
    let mut first = block.iter().position(wide).unwrap_or(0).min(block.len());
    if first.checked_sub(1).and_then(|k| block.get(k)).is_some_and(title_like) {
        first = first.saturating_sub(1);
    }
    let mut end = block.iter().rposition(wide).map_or(block.len(), |i| i.saturating_add(1)).min(block.len());
    if block.get(end).is_some_and(title_like) {
        end = end.saturating_add(1);
    }
    let below = block.split_off(end);
    let above = block.drain(..first).collect();
    (above, below)
}

/// Judges the rows of blocks set too far apart to join as a group: they are one unit when together
/// they read across, and otherwise `loose`.
fn flush(spread: &mut Vec<Vec<Unit>>, objects: &[Evidence], out: &mut Vec<Unit>, loose: &mut Vec<Vec<Unit>>) {
    if reads_across(spread, objects) || tabular(spread, objects) {
        join(spread, out);
    } else {
        loose.append(spread);
    }
}

/// Drains `rows` into one unit of `out`.
fn join(rows: &mut Vec<Vec<Unit>>, out: &mut Vec<Unit>) {
    let lines = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let mut cells = rows.drain(..).flatten();
    if let Some(mut unit) = cells.next() {
        cells.for_each(|c| unit.absorb(c));
        out.push(Unit { lines, ..unit });
    }
}

/// Whether `row`, a single run, is the next line of one cell of `above`, a row of a table: it
/// lies under that cell, within a row gap, and under no other. The line is then part of the cell.
fn wrapped_under(above: &mut [Unit], row: &[Unit]) -> bool {
    if runs(above).count() < MIN_TABLE_RUNS {
        return false;
    }
    let Some(mut under) = row.first().cloned() else { return false };
    for piece in row.iter().skip(1) {
        under.absorb(piece.clone());
    }
    let beside = |p: &Unit| under.x0 < p.x1 && p.x0 < under.x1;
    // Under one run, however many pieces of it, and under no other.
    let mut over = above.chunk_by_mut(joined).filter(|run| run.iter().any(beside));
    let (Some(run), None) = (over.next(), over.next()) else { return false };
    let Some(cell) = run.iter_mut().find(|p| beside(p)) else { return false };
    if cell.low - under.high > ROW_GAP_EM * cell.size.max(under.size) {
        return false;
    }
    let lines = cell.lines.saturating_add(under.lines);
    cell.absorb(under);
    cell.lines = lines;
    true
}

/// Lines top to bottom, each split into pieces, left to right, at gaps of
/// [`PIECE_GAP_EM`], or of [`MARKER_GAP_EM`] after a bullet or item number.
fn rows(mut singles: Vec<Unit>) -> Vec<Vec<Unit>> {
    singles.sort_by(|a, b| b.high.total_cmp(&a.high).then(a.x0.total_cmp(&b.x0)));
    let mut lines: Vec<Vec<Unit>> = Vec::new();
    for unit in singles {
        match lines.last_mut() {
            Some(line) if on_line(line, &unit) => line.push(unit),
            _ => lines.push(vec![unit]),
        }
    }
    for line in &mut lines {
        line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let mut joined: Vec<Unit> = Vec::with_capacity(line.len());
        for unit in line.drain(..) {
            match joined.last_mut() {
                Some(piece) if unit.x0 - piece.x1 < piece.gap() * piece.size.max(unit.size) => piece.absorb(unit),
                _ => joined.push(unit),
            }
        }
        *line = joined;
    }
    lines
}

/// Whether `unit` shares the baseline of the largest text on `line`, or is a mark raised or lowered
/// from it. A mark stands clear of the text it belongs to; a smaller line under a title does not.
fn on_line(line: &[Unit], unit: &Unit) -> bool {
    line.iter().rev().max_by(|a, b| a.size.total_cmp(&b.size)).is_some_and(|base| {
        let (away, small) = ((base.high - unit.high).abs(), LINE_EM * base.size.min(unit.size));
        let clear = unit.x0.max(base.x0) >= unit.x1.min(base.x1) - small;
        away <= small || (clear && away <= LINE_EM * base.size.max(unit.size))
    })
}

/// Whether at least three in four of `rows` are drawn left to right and after the row above.
fn drawn_across(rows: &[Vec<Unit>]) -> bool {
    let (mut in_turn, mut before) = (0usize, None);
    for row in rows {
        let mut ordered = true;
        for piece in row {
            let at = Some(piece.first());
            ordered &= at > before;
            before = at;
        }
        in_turn = in_turn.saturating_add(usize::from(ordered));
    }
    rows.len() >= MIN_CELL_ROWS && in_turn.saturating_mul(4) >= rows.len().saturating_mul(3)
}

/// The pieces of a line in runs, a new one after each gap of at least a gutter: a narrower gap is
/// between words, not between a label and its value.
fn runs(row: &[Unit]) -> impl Iterator<Item = &[Unit]> {
    row.chunk_by(joined)
}

/// Whether `b`, the next piece of a line after `a`, is in the same run.
fn joined(a: &Unit, b: &Unit) -> bool {
    b.x0 - a.x1 < GUTTER_EM * a.size.max(b.size)
}

/// Whether `rows` are labels and values, whose content order already reads across: they are
/// [`drawn_across`], and either the [`runs`] at one place in the row average no more than
/// [`NARROW_CELL_CHARS`] characters, too short for a line of prose, or most rows open with a label
/// ending in a colon. Rows whose every run opens with an item number or bullet are lists side by
/// side, not labels and values, however short their items.
fn reads_across(rows: &[Vec<Unit>], objects: &[Evidence]) -> bool {
    drawn_across(rows) && labelled_or_short(&rows.iter().map(Vec::as_slice).collect::<Vec<_>>(), objects)
}

/// Whether `rows` are the rows of a table of at least [`MIN_TABLE_RUNS`] columns, its cells drawn
/// in any order: at least half of them have that many runs, and the labels or short cells that
/// [`reads_across`] looks for stand among those.
fn tabular(rows: &[Vec<Unit>], objects: &[Evidence]) -> bool {
    let wide: Vec<&[Unit]> = rows.iter().map(Vec::as_slice).filter(|r| runs(r).count() >= MIN_TABLE_RUNS).collect();
    wide.len() >= MIN_CELL_ROWS && wide.len().saturating_mul(2) >= rows.len() && labelled_or_short(&wide, objects)
}

/// Whether `rows` have short cells or labels, and are not mostly lists side by side.
fn labelled_or_short(rows: &[&[Unit]], objects: &[Evidence]) -> bool {
    let mut labels = 0usize;
    // The characters and the number of the runs at each place in a row.
    let mut places: Vec<(usize, usize)> = Vec::new();
    for &row in rows {
        places.resize(places.len().max(runs(row).count()), (0, 0));
        for (run, place) in runs(row).zip(&mut places) {
            let shown = run.iter().flat_map(|p| &p.members).filter_map(|&i| objects.get(i));
            *place = (shown.fold(place.0, |n, e| n.saturating_add(e.chars)), place.1.saturating_add(1));
        }
        // Any member of the first run may be the label: its value may stand closer than a gutter.
        let mut ends = runs(row).next().into_iter().flatten().flat_map(|p| &p.members).filter_map(|&i| objects.get(i));
        // Or the colon opens the value: `Currency` then `: INR`, in another run or set closer in
        // the first, after its first object.
        let mut opens =
            runs(row).enumerate().flat_map(|(k, run)| run.iter().flat_map(|p| &p.members).skip(usize::from(k == 0))).filter_map(|&i| objects.get(i));
        let labelled = ends.any(|e| e.text.trim_end().ends_with(COLONS)) || opens.any(|e| e.text.trim_start().starts_with(COLONS));
        labels = labels.saturating_add(usize::from(labelled));
    }
    let short = |&(chars, cells): &(usize, usize)| cells.saturating_mul(2) >= rows.len() && chars <= NARROW_CELL_CHARS.saturating_mul(cells);
    listed_rows(rows, objects).saturating_mul(2) <= rows.len() && (places.iter().any(short) || labels.saturating_mul(2) > rows.len())
}

/// How many of `rows` have two or more runs that each open with an item number or bullet.
fn listed_rows(rows: &[&[Unit]], objects: &[Evidence]) -> usize {
    let opens_listed = |run: &[Unit]| {
        run.iter()
            .flat_map(|p| &p.members)
            .next()
            .and_then(|&i| objects.get(i))
            .is_some_and(|e| e.text.split_whitespace().next().is_some_and(is_marker))
    };
    rows.iter().filter(|&&row| runs(row).count() >= 2 && runs(row).all(opens_listed)).count()
}

/// The size carrying the median character: the body text's em.
fn body_size(objects: &[Evidence]) -> Option<f64> {
    let mut sizes: Vec<(f64, usize)> = objects.iter().filter(|e| e.chars > 0 && e.size > 0.0).map(|e| (e.size, e.chars)).collect();
    sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = sizes.iter().fold(0usize, |sum, s| sum.saturating_add(s.1)) / 2;
    let mut seen = 0usize;
    sizes
        .into_iter()
        .find(|s| {
            seen = seen.saturating_add(s.1);
            seen > half
        })
        .map(|s| s.0)
        .filter(|s| s.is_finite())
}

/// The columns' x-intervals, left to right, when there are two or more.
fn columns(units: &[Unit], em: f64) -> Option<Vec<(f64, f64)>> {
    let mut gutters = gutters(units, em);
    if gutters.len() > MAX_GUTTERS {
        return None;
    }
    let left = units.iter().map(|u| u.x0).fold(f64::INFINITY, f64::min);
    let right = units.iter().map(|u| u.x1).fold(f64::NEG_INFINITY, f64::max);
    while !gutters.is_empty() {
        let mut columns = Vec::with_capacity(gutters.len().saturating_add(1));
        let mut start = left;
        for &(a, b) in &gutters {
            columns.push((start, a));
            start = b;
        }
        columns.push((start, right));
        let mut held: Vec<Vec<&Unit>> = vec![Vec::new(); columns.len()];
        for unit in units {
            if let Some(column) = column_of(&columns, unit, em * LINE_EM).and_then(|c| held.get_mut(c)) {
                column.push(unit);
            }
        }
        let weak = held.iter().zip(&columns).position(|(inside, &(a, b))| {
            b - a < MIN_COLUMN_EM * em || inside.iter().fold(0i64, |n, u| n.saturating_add(u.lines)) < MIN_COLUMN_LINES
        });
        let apart = held.windows(2).position(|pair| match pair {
            [l, r] => !beside(l, r),
            _ => false,
        });
        match weak.map(|c| nearer_gutter(&gutters, c)).or(apart) {
            Some(g) if g < gutters.len() => {
                gutters.remove(g);
            }
            _ => return Some(columns),
        }
    }
    None
}

/// The narrower of the gutters on either side of column `c`.
fn nearer_gutter(gutters: &[(f64, f64)], c: usize) -> usize {
    let width = |g: usize| gutters.get(g).map_or(f64::INFINITY, |&(a, b)| b - a);
    match c.checked_sub(1) {
        Some(before) if width(before) <= width(c) => before,
        _ => c,
    }
}

/// The column `unit` is in: the one it overlaps, or the nearest when it lies inside a gutter.
/// `None` when it overlaps two or more by more than `tolerance`.
fn column_of(columns: &[(f64, f64)], unit: &Unit, tolerance: f64) -> Option<usize> {
    // Negative in a gutter: the distance to the column.
    let overlaps = || columns.iter().map(|&(a, b)| unit.x1.min(b) - unit.x0.max(a));
    if overlaps().filter(|&o| o > tolerance).count() > 1 {
        return None;
    }
    overlaps().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(c, _)| c)
}

/// Whether two columns overlap vertically for at least [`BESIDE_SHARE`] of the shorter one.
fn beside(left: &[&Unit], right: &[&Unit]) -> bool {
    let extent = |units: &[&Unit]| {
        let low = units.iter().map(|u| u.low).fold(f64::INFINITY, f64::min);
        let high = units.iter().map(|u| u.high).fold(f64::NEG_INFINITY, f64::max);
        (low, high)
    };
    let ((l0, l1), (r0, r1)) = (extent(left), extent(right));
    let shorter = (l1 - l0).min(r1 - r0);
    let shared = l1.min(r1) - l0.max(r0);
    shared.is_finite() && shared > 0.0 && shared >= BESIDE_SHARE * shorter
}

/// The gutters: x-bands between text that few enough lines cross, at least [`GUTTER_EM`] wide.
fn gutters(units: &[Unit], em: f64) -> Vec<(f64, f64)> {
    let mut edges: Vec<(f64, i64)> = units.iter().flat_map(|u| [(u.x0, u.lines), (u.x1, u.lines.saturating_neg())]).collect();
    // Ends before starts at one x, so objects that only touch leave a zero-width gap, not an overlap.
    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut level = 0i64;
    let mut runs: Vec<(f64, f64, i64)> = Vec::with_capacity(edges.len());
    for pair in edges.windows(2) {
        if let [(x, change), (next, _)] = pair {
            level = level.saturating_add(*change);
            runs.push((*x, *next, level));
        }
    }
    let low = runs.iter().map(|r| r.2).max().unwrap_or(0) / LOW_SHARE;
    // The low bands, each with whether it has text on its left and on its right.
    let mut bands: Vec<Band> = Vec::new();
    let (mut open, mut text_left): (Option<(f64, f64)>, bool) = (None, false);
    for &(a, b, level) in &runs {
        if level <= low {
            open = Some(open.map_or((a, b), |(start, _)| (start, b)));
            continue;
        }
        if let Some((x0, x1)) = open.take() {
            bands.push(Band { x0, x1, text_left, text_right: true });
        }
        text_left = true;
    }
    if let Some((x0, x1)) = open {
        bands.push(Band { x0, x1, text_left, text_right: false });
    }
    let wide = GUTTER_EM * em;
    bands.retain(|b| b.x1 - b.x0 >= wide);
    if bands.len() > MAX_GUTTERS {
        return bands.into_iter().map(|b| (b.x0, b.x1)).collect();
    }
    bands.iter().flat_map(|b| b.gutters(units, wide)).collect()
}

/// An x-band that few lines cross.
struct Band {
    x0: f64,
    x1: f64,
    text_left: bool,
    text_right: bool,
}

impl Band {
    /// The gaps at least `wide` across that separate the text on either side of the band from the
    /// short columns standing inside it, and those from each other.
    fn gutters(&self, units: &[Unit], wide: f64) -> Vec<(f64, f64)> {
        let mut inside: Vec<(f64, f64, i64)> = units.iter().filter(|u| u.x0 >= self.x0 && u.x1 <= self.x1).map(|u| (u.x0, u.x1, u.lines)).collect();
        inside.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut short: Vec<(f64, f64, i64)> = Vec::new();
        for (a, b, lines) in inside {
            match short.last_mut() {
                Some(c) if a - c.1 < wide => (c.1, c.2) = (c.1.max(b), c.2.saturating_add(lines)),
                _ => short.push((a, b, lines)),
            }
        }
        let mut out = Vec::new();
        let mut from = self.text_left.then_some(self.x0);
        for (a, b, _) in short.into_iter().filter(|c| c.2 >= MIN_COLUMN_LINES) {
            out.extend(from.map(|x| (x, a)));
            from = Some(b);
        }
        out.extend(from.filter(|_| self.text_right).map(|x| (x, self.x1)));
        out.retain(|(a, b)| b - a >= wide);
        out
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_cos::{Document, Object};

    use crate::tests::{pdf, stream};
    use crate::{autotag_text, tag_content, tags};

    /// One text object at `(x, y)` in Helvetica (`F1`) or Helvetica-Bold (`F2`).
    fn line(font: &str, size: f64, x: f64, y: f64, text: &str) -> String {
        format!("BT /{font} {size} Tf {x} {y} Td ({text}) Tj ET ")
    }

    /// A one-page document drawing `content`, with `extra` in the page dictionary, in Helvetica
    /// (`F1`), Helvetica-Bold (`F2`) and a two-byte font with no Unicode mapping (`F3`).
    fn page_with(content: &str, extra: &str) -> Document {
        pdf(
            &[
                "<< /Type /Catalog /Pages 2 0 R >>".into(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
                format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R {extra} /Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >> >> >>"),
                stream(content),
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".into(),
                "<< /Type /Font /Subtype /Type0 /BaseFont /House /Encoding /Identity-H /DescendantFonts [8 0 R] >>".into(),
                "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /House /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>".into(),
            ],
            "",
        )
    }

    fn page(content: &str) -> Document {
        page_with(content, "")
    }

    /// The tagged text in the order the structure tree reads it.
    fn read(content: &str) -> Vec<String> {
        read_with(content, "")
    }

    fn read_with(content: &str, extra: &str) -> Vec<String> {
        let mut doc = page_with(content, extra);
        autotag_text(&mut doc).unwrap();
        tags(&doc)
            .into_iter()
            .filter(|t| t.kind != "Document")
            .map(|t| tag_content(&doc, t.object).unwrap().into_iter().map(|c| c.text).collect::<String>())
            .collect()
    }

    /// The marked-content IDs each parent-tree entry's element owns, in parent-tree order.
    fn parent_tree_owners(doc: &Document) -> Vec<i64> {
        let follow = |o: Option<&Object>| doc.resolve(o.unwrap()).as_dict().unwrap().clone();
        let catalog = doc.get(doc.root().unwrap()).as_dict().unwrap().clone();
        let tree = follow(follow(catalog.get(b"StructTreeRoot")).get(b"ParentTree"));
        let Some(Object::Array(nums)) = tree.get(b"Nums") else { panic!("a number tree") };
        let Some(Object::Array(parents)) = nums.get(1) else { panic!("one page's parents") };
        parents.iter().map(|p| follow(Some(p)).get(b"K").and_then(Object::as_int).unwrap()).collect()
    }

    /// Prose for line `n` of column `name`, about two hundred units wide in 10 pt Helvetica.
    fn prose(name: &str, n: usize) -> String {
        format!("{name} {n} carries a full line of running prose")
    }

    fn column(name: &str, rows: usize) -> Vec<String> {
        (1..=rows).map(|n| prose(name, n)).collect()
    }

    /// Two columns of `rows` lines, drawn row by row: each left line, then the right one beside it.
    fn interleaved(rows: usize) -> String {
        (1..=rows)
            .map(|n| {
                [
                    line("F1", 10.0, 72.0, 720.0 - 14.0 * n as f64, &prose("Left", n)),
                    line("F1", 10.0, 320.0, 720.0 - 14.0 * n as f64, &prose("Right", n)),
                ]
                .concat()
            })
            .collect()
    }

    #[test]
    fn a_table_across_both_columns_is_read_as_one_unit_after_them() {
        // The table's two cells per row sit one under each column, so reading down each column
        // would split it.
        let cells = [("Apple", "12"), ("Pear", "7"), ("Plum", "30")];
        let mut content = interleaved(15);
        for (i, (name, count)) in cells.iter().enumerate() {
            let y = 400.0 - 14.0 * i as f64;
            content.push_str(&line("F1", 10.0, 72.0, y, name));
            content.push_str(&line("F1", 10.0, 330.0, y, count));
        }
        let mut doc = page(&content);
        autotag_text(&mut doc).unwrap();
        let kinds: Vec<_> = tags(&doc).into_iter().filter(|t| t.kind == "P" || t.kind == "TD").collect();
        let order: Vec<String> = kinds.iter().map(|t| tag_content(&doc, t.object).unwrap().into_iter().map(|c| c.text).collect::<String>()).collect();
        let table: Vec<String> = cells.iter().flat_map(|(a, b)| [a.to_string(), b.to_string()]).collect();
        assert_eq!(order, [column("Left", 15), column("Right", 15), table].concat());
    }

    #[test]
    fn two_columns_drawn_row_by_row_read_down_the_left_column_first() {
        let order = read(&interleaved(6));
        assert_eq!(order, [column("Left", 6), column("Right", 6)].concat());
        // Marked content keeps its content-order IDs, and the parent tree still finds each one's tag.
        let mut doc = page(&interleaved(6));
        autotag_text(&mut doc).unwrap();
        assert_eq!(parent_tree_owners(&doc), (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn a_title_and_a_footnote_across_both_columns_keep_their_places() {
        let title = "A title set right across both of the columns";
        let note = "A closing note that also runs across both of the columns below";
        let content = [line("F1", 10.0, 72.0, 500.0, note), interleaved(10), line("F2", 18.0, 72.0, 740.0, title)].concat();
        let expected = [vec![title.to_string()], column("Left", 10), column("Right", 10), vec![note.to_string()]].concat();
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn a_sidebar_drawn_inside_the_main_text_is_read_after_it() {
        let main = |n: usize| line("F1", 10.0, 72.0, 720.0 - 14.0 * n as f64, &prose("Main", n));
        let side = |n: usize| line("F1", 10.0, 400.0, 692.0 - 14.0 * n as f64, &format!("Side {n} is a short note"));
        let content = [main(1), main(2), side(1), side(2), side(3), main(3), main(4), main(5), main(6)].concat();
        let expected = [column("Main", 6), (1..=3).map(|n| format!("Side {n} is a short note")).collect()].concat();
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn a_single_column_keeps_content_order_even_when_drawn_out_of_place() {
        let ys = [700.0, 658.0, 686.0, 672.0];
        let content: String = ys.iter().enumerate().map(|(n, &y)| line("F1", 10.0, 72.0, y, &prose("Only", n))).collect();
        assert_eq!(read(&content), (0..4).map(|n| prose("Only", n)).collect::<Vec<_>>());
    }

    #[test]
    fn blocks_that_do_not_sit_beside_each_other_keep_content_order() {
        // The lower block is drawn first, and indented: its left edge leaves a gap under the upper
        // block's right edge, but the two never share a height, so the gap is not a gutter.
        let lower: String = (1..=3).map(|n| line("F1", 10.0, 320.0, 600.0 - 14.0 * n as f64, &prose("Lower", n))).collect();
        let upper: String = (1..=3).map(|n| line("F1", 10.0, 72.0, 720.0 - 14.0 * n as f64, &prose("Upper", n))).collect();
        assert_eq!(read(&[lower, upper].concat()), [column("Lower", 3), column("Upper", 3)].concat());
    }

    #[test]
    fn three_columns_read_left_to_right() {
        let at =
            |x: f64, name: &str, n: usize| line("F1", 7.0, x, 720.0 - 10.0 * n as f64, &format!("{name} {n} holds a longer line of running prose"));
        let content: String = (1..=6).map(|n| [at(72.0, "West", n), at(240.0, "Mid", n), at(408.0, "East", n)].concat()).collect();
        let names = |name: &str| (1..=6).map(|n| format!("{name} {n} holds a longer line of running prose")).collect::<Vec<_>>();
        assert_eq!(read(&content), [names("West"), names("Mid"), names("East")].concat());
    }

    #[test]
    fn heading_levels_follow_the_reading_order_and_never_skip() {
        // The right column's larger heading is drawn first; read left column first, the left one's
        // smaller heading comes first and must not open the tree at a second level.
        let heading = |font_size: f64, x: f64, text: &str| line("F2", font_size, x, 720.0, text);
        let content = [heading(18.0, 320.0, "East news"), heading(14.0, 72.0, "West news"), interleaved(6)].concat();
        let mut doc = page(&content);
        autotag_text(&mut doc).unwrap();
        let read: Vec<(String, String)> = tags(&doc)
            .into_iter()
            .filter(|t| t.kind != "Document")
            .map(|t| (t.kind.clone(), tag_content(&doc, t.object).unwrap().into_iter().map(|c| c.text).collect()))
            .collect();
        assert_eq!(read.first().map(|r| r.1.as_str()), Some("West news"), "{read:?}");
        let levels: Vec<u32> = read.iter().filter_map(|(k, _)| k.strip_prefix('H')?.parse().ok()).collect();
        assert_eq!(levels.len(), 2, "{read:?}");
        let mut previous = 0;
        for level in levels {
            assert!(level <= previous + 1, "{read:?}");
            previous = level;
        }
    }

    #[test]
    fn text_without_a_place_or_on_a_rotated_page_keeps_content_order() {
        let expected: Vec<String> = (1..=6).flat_map(|n| [prose("Left", n), prose("Right", n)]).collect();
        assert_eq!(read_with(&interleaved(6), "/Rotate 90"), expected);
        // Glyphs with no Unicode mapping paint where their text is unknown.
        let unplaced = [interleaved(6), "BT /F3 10 Tf 72 400 Td <00410042> Tj ET ".to_string()].concat();
        let order = read(&unplaced);
        assert_eq!(order.get(..12), Some(&expected[..]));
    }

    #[test]
    fn scattered_labels_at_the_object_limit_keep_content_order() {
        use crate::autotag_roles::Evidence;
        // One short label every three ems along a line: each gap between them could be a gutter.
        let labels: Vec<Evidence> = (0..4_096)
            .map(|i| {
                let x = 30.0 * f64::from(i);
                Evidence { size: 10.0, lines: 1, chars: 2, letters: true, place: Some([x, 0.0, x + 11.0, 0.0]), ..Evidence::default() }
            })
            .collect();
        assert_eq!(super::reading_order(&labels, &[]), None);
    }

    fn strings(texts: &[&str]) -> Vec<String> {
        texts.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn lines_that_only_overhang_the_gutter_stay_in_their_column() {
        // Lines 10 and 11 are one digit longer than the others, so they end beyond the gutter's start.
        assert_eq!(read(&interleaved(11)), [column("Left", 11), column("Right", 11)].concat());
    }

    #[test]
    fn a_mark_in_the_gutter_is_read_with_the_line_nearer_to_it() {
        let y = 720.0 - 14.0 * 7.0;
        // Too close to its line to be apart, or clear of both columns and nearer to the right one.
        for (x, mark) in [(303.0, "-"), (306.0, "7")] {
            let item = [line("F1", 10.0, 72.0, y, &prose("Left", 7)), line("F1", 10.0, x, y, mark), line("F1", 10.0, 320.0, y, &prose("Right", 7))];
            let expected = [column("Left", 7), column("Right", 6), strings(&[mark, &prose("Right", 7)])].concat();
            assert_eq!(read(&[interleaved(6), item.concat()].concat()), expected);
        }
    }

    #[test]
    fn bulleted_lines_in_two_columns_are_not_labels_and_values() {
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            let item = |x: f64, name: &str| [line("F1", 10.0, x, y, "-"), line("F1", 10.0, x + 18.0, y, &prose(name, n))].concat();
            [item(54.0, "Left"), item(302.0, "Right")].concat()
        };
        let items = |name: &str| (1..=6).flat_map(|n| ["-".to_string(), prose(name, n)]).collect::<Vec<_>>();
        assert_eq!(read(&(1..=6).map(row).collect::<String>()), [items("Left"), items("Right")].concat());
    }

    #[test]
    fn numbered_lists_side_by_side_are_read_one_after_the_other_however_short_their_items() {
        let list = |first: usize| -> Vec<String> { (first..first + 8).map(|n| format!("{n}. Goods line {n} for spring")).collect() };
        let content: String = (0..8)
            .map(|n| {
                let y = 700.0 - 14.0 * n as f64;
                [line("F1", 10.0, 72.0, y, &list(1)[n]), line("F1", 10.0, 330.0, y, &list(9)[n])].concat()
            })
            .collect();
        assert_eq!(read(&content), [list(1), list(9)].concat());
    }

    /// `rows` lines of two numbered lists drawn row by row, each item ending in `tail`.
    fn lists_drawn_across(rows: usize, tail: &str) -> (String, Vec<String>) {
        let list = |first: usize| -> Vec<String> { (first..first + rows).map(|n| format!("{n}. Goods line {n} for spring{tail}")).collect() };
        let (left, right) = (list(1), list(9));
        let content = (0..rows)
            .map(|n| {
                [line("F1", 10.0, 72.0, 700.0 - 14.0 * n as f64, &left[n]), line("F1", 10.0, 330.0, 700.0 - 14.0 * n as f64, &right[n])].concat()
            })
            .collect();
        (content, [left, right].concat())
    }

    #[test]
    fn numbered_lists_whose_items_end_in_a_colon_are_still_read_one_after_the_other() {
        let (content, expected) = lists_drawn_across(8, ":");
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn three_rows_of_numbered_lists_side_by_side_are_read_one_after_the_other() {
        let (content, expected) = lists_drawn_across(3, "");
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn spaced_rows_above_and_below_a_pair_of_paragraphs_are_not_one_group() {
        let pair = |rows: std::ops::RangeInclusive<usize>| {
            let (left, left_text) = whole(72.0, "Left", rows.clone());
            let (right, right_text) = whole(320.0, "Right", rows);
            (left + &right, [left_text, right_text])
        };
        let ((first, first_text), (second, second_text)) = (pair(1..=14), pair(24..=37));
        let content = [first, sheet(&DETAILS, 500.0, 40.0), second, sheet(&DETAILS, 170.0, 40.0)].concat();
        let expected = [first_text.to_vec(), across(&DETAILS), second_text.to_vec(), across(&DETAILS)].concat();
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn a_colon_opening_the_value_makes_the_row_a_label_and_its_value() {
        let rows = [
            ("Purchase order number for goods", ":8101363972-ABCDEF-0001 of the supplier"),
            ("Currency of the payment stated", ": INR as agreed in the contract"),
            ("Delivery terms as agreed to", ": OTH as set out in the schedule"),
            ("Contact person at the depot", ":Maria Anne Lopez of the Springfield depot"),
        ];
        let content = [interleaved(16), sheet(&rows, 420.0, 14.0)].concat();
        assert_eq!(read(&content), [column("Left", 16), column("Right", 16), across(&rows)].concat());
    }

    #[test]
    fn a_colon_opening_a_value_set_close_to_its_label_is_still_a_label() {
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            // Helvetica advances "Name" by 26.67, so the value 5 points on joins it as one piece.
            let value = format!(": {}", prose("Left", n));
            [line("F1", 10.0, 72.0, y, "Name"), line("F1", 10.0, 103.67, y, &value), line("F1", 10.0, 330.0, y, &prose("Right", n))].concat()
        };
        let expected: Vec<_> = (1..=6).flat_map(|n| ["Name".to_string(), format!(": {}", prose("Left", n)), prose("Right", n)]).collect();
        assert_eq!(read(&(1..=6).map(row).collect::<String>()), expected);
    }

    #[test]
    fn a_raised_or_lowered_mark_is_read_inside_its_line() {
        let marked = |x: f64, y: f64| {
            [
                line("F1", 10.0, x, y, "Pure water is H"),
                line("F1", 6.0, x + 70.0, y - 3.0, "2"),
                line("F1", 10.0, x + 74.0, y, "O, as is all ice"),
                line("F1", 6.0, x + 146.0, y + 4.0, "7"),
            ]
            .concat()
        };
        let content = [interleaved(8), marked(72.0, 594.0), marked(320.0, 594.0)].concat();
        let marks = strings(&["Pure water is H", "2", "O, as is all ice", "7"]);
        assert_eq!(read(&content), [column("Left", 8), marks.clone(), column("Right", 8), marks].concat());
    }

    #[test]
    fn a_title_drawn_word_by_word_is_read_whole_with_the_text_beside_it() {
        let words = [
            (72.0, "The"),
            (109.0, "quarterly"),
            (191.0, "report"),
            (248.0, "from"),
            (293.0, "every"),
            (345.0, "member"),
            (420.0, "of"),
            (442.0, "our"),
            (476.0, "club"),
        ];
        let title: String = words.iter().map(|&(x, word)| line("F2", 18.0, x, 740.0, word)).collect();
        let content = [title, line("F1", 10.0, 540.0, 740.0, "May"), interleaved(6)].concat();
        let title: Vec<String> = words.iter().map(|w| w.1.to_string()).collect();
        assert_eq!(read(&content), [title, strings(&["May"]), column("Left", 6), column("Right", 6)].concat());
    }

    /// Line `n` of a 7 pt column at `x`.
    fn small(x: f64, name: &str, n: usize) -> String {
        line("F1", 7.0, x, 720.0 - 10.0 * n as f64, &prose(name, n))
    }

    #[test]
    fn a_short_outer_column_is_not_mixed_with_its_neighbour() {
        let expected = [column("West", 30), column("Mid", 30), column("East", 5)].concat();
        let set = |x: f64, name: &str, rows: usize| (1..=rows).map(|n| small(x, name, n)).collect::<String>();
        assert_eq!(read(&[set(72.0, "West", 30), set(240.0, "Mid", 30), set(408.0, "East", 5)].concat()), expected);
        let row = |n: usize| [small(72.0, "West", n), small(240.0, "Mid", n), if n <= 5 { small(408.0, "East", n) } else { String::new() }].concat();
        assert_eq!(read(&(1..=30).map(row).collect::<String>()), expected);
    }

    #[test]
    fn a_short_middle_column_has_a_gutter_on_each_side() {
        let row = |n: usize| [small(72.0, "West", n), if n <= 5 { small(240.0, "Mid", n) } else { String::new() }, small(408.0, "East", n)].concat();
        let expected = [column("West", 30), column("Mid", 5), column("East", 30)].concat();
        assert_eq!(read(&(1..=30).map(row).collect::<String>()), expected);
    }

    #[test]
    fn a_sidebar_much_shorter_than_the_main_text_is_read_after_it() {
        let main = |n: usize| line("F1", 10.0, 72.0, 720.0 - 14.0 * n as f64, &prose("Main", n));
        let side: String = (1..=6).map(|n| line("F1", 10.0, 400.0, 587.0 - 14.0 * n as f64, &format!("Side {n} is a short note"))).collect();
        let title = "A title that is set right across both the text and the sidebar";
        let content = [line("F2", 14.0, 72.0, 740.0, title), (1..=20).map(main).collect(), side, (21..=40).map(main).collect()].concat();
        let expected = [strings(&[title]), column("Main", 40), (1..=6).map(|n| format!("Side {n} is a short note")).collect()].concat();
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn a_column_too_narrow_to_stand_alone_joins_the_one_nearer_to_it() {
        // Page numbers beside the left column's titles, with a wide gutter before the prose.
        let left = |n: usize| [prose("Left", n), format!("{n}{n}")];
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            let [text, number] = left(n);
            [line("F1", 10.0, 72.0, y, &text), line("F1", 10.0, 285.0, y - 6.0, &number), line("F1", 10.0, 340.0, y, &prose("Right", n))].concat()
        };
        let expected = [(1..=6).flat_map(left).collect(), column("Right", 6)].concat();
        assert_eq!(read(&(1..=6).map(row).collect::<String>()), expected);
    }

    /// Labels and values drawn row by row, `step` apart from `top`.
    fn sheet(rows: &[(&str, &str)], top: f64, step: f64) -> String {
        let row = |(n, (label, value)): (usize, &(&str, &str))| {
            let y = top - step * n as f64;
            [line("F1", 10.0, 72.0, y, label), line("F1", 10.0, 330.0, y, value)].concat()
        };
        rows.iter().enumerate().map(row).collect()
    }

    fn across(rows: &[(&str, &str)]) -> Vec<String> {
        rows.iter().flat_map(|&(a, b)| [a.to_string(), b.to_string()]).collect()
    }

    const DETAILS: [(&str, &str); 3] = [
        ("Full legal name", "Maria Anne Lopez"),
        ("Current home address", "12 Long Street, Springfield"),
        ("Daytime telephone number", "555 0100 ext 12"),
    ];

    #[test]
    fn labels_and_values_drawn_row_by_row_keep_each_value_with_its_label() {
        assert_eq!(read(&sheet(&DETAILS, 700.0, 14.0)), across(&DETAILS));
        // Too far apart to be one block.
        let spread = [DETAILS, DETAILS].concat();
        assert_eq!(read(&sheet(&spread, 700.0, 40.0)), across(&spread));
        // Under columns of prose.
        let content = [interleaved(16), sheet(&DETAILS, 420.0, 14.0)].concat();
        assert_eq!(read(&content), [column("Left", 16), column("Right", 16), across(&DETAILS)].concat());
    }

    #[test]
    fn a_few_single_lines_under_paragraphs_drawn_whole_are_read_in_their_columns() {
        let paragraph = |x: f64, name: &str, rows: std::ops::RangeInclusive<usize>| {
            let y = 720.0 - 14.0 * *rows.start() as f64;
            let lines: String = rows.map(|n| format!("({}) Tj T* ", prose(name, n))).collect();
            format!("BT /F1 10 Tf 14 TL {x} {y} Td {lines}ET ")
        };
        let both = |rows: std::ops::RangeInclusive<usize>| [paragraph(72.0, "Left", rows.clone()), paragraph(320.0, "Right", rows)].concat();
        let last: String = (13..=15).flat_map(|n| both(n..=n).chars().collect::<Vec<_>>()).collect();
        let text = read(&[both(1..=6), both(7..=12), last].concat()).join(" ");
        let at: Vec<_> =
            ["Left 1 ", "Left 7 ", "Left 13 ", "Left 14 ", "Left 15 ", "Right 1 ", "Right 7 ", "Right 13 "].map(|t| text.find(t)).to_vec();
        assert!(at.iter().all(Option::is_some) && at.is_sorted(), "{at:?}");
        // Short paragraphs beside a long one count for as long as any before them reaches down.
        let last: String = (7..=11).flat_map(|n| both(n..=n).chars().collect::<Vec<_>>()).collect();
        let set = [(72.0, "Left", 1..=2), (320.0, "Right", 1..=6), (72.0, "Left", 3..=4), (72.0, "Left", 5..=6)];
        let set: String = set.into_iter().map(|(x, name, rows)| paragraph(x, name, rows)).collect();
        let text = read(&[set, last].concat()).join(" ");
        let at = ["Left 1 ", "Left 11 ", "Right 1 ", "Right 11 "].map(|t| text.find(t));
        assert!(at.iter().all(Option::is_some) && at.is_sorted(), "{at:?}");
    }

    #[test]
    fn a_few_wordy_labels_under_addresses_keep_their_values() {
        let rows = [
            ("Primary contact at the supplier", "Maria Anne Lopez, Springfield office"),
            ("Delivery address for the goods", "12 Long Street, Springfield, floor 2"),
            ("Person who signs for the delivery", "Any staff member at the front desk"),
            ("Place where the van can be left", "Behind the shop, beside the loading bay"),
        ];
        let address = |x: f64| {
            let lines = ["Springfield Parts", "The Old Mill", "12 Long Street", "Springfield", "Second floor", "By the river"];
            format!("BT /F1 10 Tf 14 TL {x} 780 Td {}ET ", lines.map(|l| format!("({l}) Tj T* ")).concat())
        };
        let paragraph = format!("BT /F1 10 Tf 14 TL 72 780 Td {}ET ", (1..=6).map(|n| format!("({}) Tj T* ", prose("Note", n))).collect::<String>());
        for above in [address(72.0), [address(72.0), address(330.0)].concat(), paragraph] {
            let order = read(&[above, sheet(&rows, 680.0, 14.0)].concat());
            assert!(order.ends_with(&across(&rows)), "{order:?}");
        }
    }

    #[test]
    fn a_label_with_a_colon_close_to_its_value_is_still_a_label() {
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            // Helvetica advances "Name:" by 28.89, so the gap is 9 points: under a gutter.
            [line("F1", 10.0, 72.0, y, "Name:"), line("F1", 10.0, 109.89, y, &prose("Left", n)), line("F1", 10.0, 330.0, y, &prose("Right", n))]
                .concat()
        };
        let expected: Vec<_> = (1..=6).flat_map(|n| ["Name:".to_string(), prose("Left", n), prose("Right", n)]).collect();
        assert_eq!(read(&(1..=6).map(row).collect::<String>()), expected);
    }

    /// A paragraph of `rows` lines drawn as one text object, and the text its tag holds.
    fn whole(x: f64, name: &str, rows: std::ops::RangeInclusive<usize>) -> (String, String) {
        let y = 720.0 - 14.0 * *rows.start() as f64;
        let lines: Vec<String> = rows.map(|n| prose(name, n)).collect();
        let shown: String = lines.iter().map(|l| format!("({l}) Tj T* ")).collect();
        (format!("BT /F1 10 Tf 14 TL {x} {y} Td {shown}ET "), lines.join(" "))
    }

    #[test]
    fn widely_spaced_labels_and_values_under_paragraphs_keep_each_value_with_its_label() {
        let (left, left_text) = whole(72.0, "Left", 1..=6);
        let (right, right_text) = whole(320.0, "Right", 1..=6);
        let order = read(&[left, right, sheet(&DETAILS, 560.0, 40.0)].concat());
        assert_eq!(order, [vec![left_text, right_text], across(&DETAILS)].concat());
        let content = [interleaved(16), sheet(&DETAILS, 420.0, 40.0)].concat();
        assert_eq!(read(&content), [column("Left", 16), column("Right", 16), across(&DETAILS)].concat());
    }

    #[test]
    fn a_row_of_one_run_is_a_single_line_even_when_its_first_word_is_set_apart() {
        let (left, left_text) = whole(72.0, "Left", 1..=4);
        let (right, right_text) = whole(320.0, "Right", 1..=4);
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            [line("F1", 10.0, 72.0, y, "a"), line("F1", 10.0, 86.56, y, &prose("Left", n))].concat()
        };
        let lines: Vec<String> = (5..=8).flat_map(|n| ["a".to_string(), prose("Left", n)]).collect();
        let order = read(&[left, right, (5..=8).map(row).collect::<String>()].concat());
        assert_eq!(order, [vec![left_text], lines, vec![right_text]].concat());
    }

    #[test]
    fn short_cells_are_measured_without_their_spaces() {
        // 22 letters in five words: 26 characters as printed.
        let word = |c: char| [4, 4, 4, 5, 5].map(|n| c.to_string().repeat(n)).join(" ");
        let rows: Vec<(String, String)> = ('a'..='f').map(|c| (word(c), word(c.to_ascii_uppercase()))).collect();
        let rows: Vec<(&str, &str)> = rows.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(read(&sheet(&rows, 700.0, 14.0)), across(&rows));
    }

    #[test]
    fn a_label_with_a_colon_set_closer_than_a_gutter_to_its_value_is_still_a_label() {
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            // 5 points after "Name:": the two join as one piece.
            [line("F1", 10.0, 72.0, y, "Name:"), line("F1", 10.0, 105.89, y, &prose("Left", n)), line("F1", 10.0, 330.0, y, &prose("Right", n))]
                .concat()
        };
        let expected: Vec<_> = (1..=6).flat_map(|n| ["Name:".to_string(), prose("Left", n), prose("Right", n)]).collect();
        assert_eq!(read(&(1..=6).map(row).collect::<String>()), expected);
    }

    #[test]
    fn a_first_word_set_a_little_apart_is_not_a_label() {
        let row = |n: usize| {
            let y = 720.0 - 14.0 * n as f64;
            // Helvetica advances "a" by 5.56, so the gap is 9 points: under a gutter.
            [line("F1", 10.0, 72.0, y, "a"), line("F1", 10.0, 86.56, y, &prose("Left", n)), line("F1", 10.0, 320.0, y, &prose("Right", n))].concat()
        };
        let left = (1..=6).flat_map(|n| ["a".to_string(), prose("Left", n)]).collect();
        assert_eq!(read(&(1..=6).map(row).collect::<String>()), [left, column("Right", 6)].concat());
    }

    #[test]
    fn six_rows_of_short_lines_drawn_row_by_row_keep_content_order() {
        // Nothing tells these from labels and values without colons.
        let rows = [
            ("we go down to the sea", "at six we eat our tea"),
            ("in a red van we hired", "on a mat by the water"),
            ("for a day in the sun", "and it is hot all day"),
            ("with a hat for each", "so we sit in the shade"),
            ("and a bag of bread", "of a tree on the hill"),
            ("to eat by the rocks", "until it is time to go"),
        ];
        assert_eq!(read(&sheet(&rows, 700.0, 14.0)), across(&rows));
    }

    #[test]
    fn long_labels_that_end_in_a_colon_keep_their_values() {
        let rows = [
            ("Name of the person who fills in this form:", "Maria Anne Lopez of the Springfield office"),
            ("Address where the goods are to be delivered:", "12 Long Street, Springfield, second floor"),
            ("Name of the person who will sign for them:", "Any member of the staff at the front desk"),
        ];
        let rows = [rows, rows].concat();
        assert_eq!(read(&sheet(&rows, 700.0, 14.0)), across(&rows));
    }

    #[test]
    fn columns_already_drawn_one_after_the_other_keep_content_order() {
        // The heading covers the first two columns only, and the third starts above it.
        let heading = "One heading set over the first two of three";
        let set = |x: f64, name: &str, rows: std::ops::RangeInclusive<usize>| rows.map(|n| small(x, name, n)).collect::<String>();
        let content =
            [line("F2", 14.0, 72.0, 695.0, heading), set(72.0, "West", 5..=12), set(240.0, "Mid", 5..=12), set(408.0, "East", 1..=12)].concat();
        let lines = |name: &str| (5..=12).map(|n| prose(name, n)).collect::<Vec<_>>();
        assert_eq!(read(&content), [strings(&[heading]), lines("West"), lines("Mid"), column("East", 12)].concat());
    }

    #[test]
    fn a_few_wordy_labels_drawn_row_by_row_keep_their_values() {
        let rows = [
            ("Primary contact at the supplier", "Maria Anne Lopez, Springfield office"),
            ("Delivery address for the goods", "12 Long Street, Springfield, floor 2"),
            ("Person who signs for the delivery", "Any staff member at the front desk"),
        ];
        assert_eq!(read(&sheet(&rows, 700.0, 14.0)), across(&rows));
    }

    #[test]
    fn a_running_head_or_foot_over_one_column_keeps_its_place() {
        let set = |x: f64, name: &str| (1..=8).map(|n| line("F1", 10.0, x, 720.0 - 14.0 * n as f64, &prose(name, n))).collect::<String>();
        let (left, right) = (set(72.0, "Left"), set(320.0, "Right"));
        let (head, foot) = (line("F1", 9.0, 400.0, 740.0, "The Springfield News"), line("F1", 9.0, 72.0, 560.0, "Page 12"));
        let expected = [strings(&["The Springfield News"]), column("Left", 8), column("Right", 8), strings(&["Page 12"])].concat();
        // Drawn column by column, and row by row with the foot first.
        assert_eq!(read(&[head.clone(), left, right, foot.clone()].concat()), expected);
        assert_eq!(read(&[foot, head, interleaved(8)].concat()), expected);
    }

    #[test]
    fn lines_set_apart_do_not_count_against_columns_drawn_in_turn() {
        let set = |x: f64, name: &str| (1..=8).map(|n| line("F1", 10.0, x, 720.0 - 14.0 * n as f64, &prose(name, n))).collect::<String>();
        let columns = [set(72.0, "Left"), set(320.0, "Right")].concat();
        let body = [column("Left", 8), column("Right", 8)].concat();
        // A head larger than the body, and one no further away than a paragraph.
        for (size, y) in [(12.0, 750.0), (9.0, 728.0)] {
            let content = [line("F1", size, 400.0, y, "The News"), columns.clone()].concat();
            assert_eq!(read(&content), [strings(&["The News"]), body.clone()].concat());
        }
        let foot = [line("F1", 9.0, 72.0, 560.0, "Printed in Springfield"), line("F1", 9.0, 72.0, 548.0, "Page 12")].concat();
        assert_eq!(read(&[columns, foot].concat()), [body, strings(&["Printed in Springfield", "Page 12"])].concat());
    }

    #[test]
    fn first_lines_set_apart_in_both_columns_stay_in_them() {
        let first = [line("F1", 10.0, 72.0, 740.0, &prose("Left", 0)), line("F1", 10.0, 320.0, 740.0, &prose("Right", 0))].concat();
        let expected = [vec![prose("Left", 0)], column("Left", 8), vec![prose("Right", 0)], column("Right", 8)].concat();
        assert_eq!(read(&[first, interleaved(8)].concat()), expected);
    }

    #[test]
    fn columns_drawn_right_to_left_keep_content_order() {
        let set = |x: f64, name: &str| (1..=8).map(|n| line("F1", 10.0, x, 720.0 - 14.0 * n as f64, &prose(name, n))).collect::<String>();
        assert_eq!(read(&[set(320.0, "First"), set(72.0, "Second")].concat()), [column("First", 8), column("Second", 8)].concat());
    }

    #[test]
    fn a_large_heading_close_above_its_column_is_not_on_the_first_line() {
        // The first lines are less than half the heading's size below it.
        let heading = line("F2", 28.0, 72.0, 719.0, "West news");
        assert_eq!(read(&[interleaved(6), heading].concat()), [column("Left", 6), strings(&["West news"]), column("Right", 6)].concat());
        let title = "A title over both columns here";
        let content = [line("F2", 28.0, 72.0, 719.0, title), interleaved(6)].concat();
        assert_eq!(read(&content), [strings(&[title]), column("Left", 6), column("Right", 6)].concat());
    }

    #[test]
    fn a_caption_across_the_page_close_above_a_table_is_read_before_it() {
        let rows = [("Apple", "12"), ("Pear", "7"), ("Plum", "30")];
        let cells: String = rows
            .iter()
            .enumerate()
            .map(|(n, (name, count))| {
                let y = 500.0 - 14.0 * n as f64;
                [line("F1", 10.0, 72.0, y, name), line("F1", 10.0, 200.0, y, count)].concat()
            })
            .collect();
        let caption = "Table 1. Fruit sold in May at every one of the shops in the town and the villages near it";
        // The caption is drawn after the table.
        let content = [interleaved(8), cells, line("F1", 8.0, 72.0, 509.0, caption)].concat();
        // The table's own elements hold no text.
        let order: Vec<String> = read(&content).into_iter().filter(|t| !t.is_empty()).collect();
        assert_eq!(order, [column("Left", 8), column("Right", 8), strings(&[caption]), across(&rows)].concat());
    }

    /// X of the five columns of a ruled item table: number, description, quantity, price, amount.
    const ITEM_COLUMNS: [f64; 5] = [40.0, 90.0, 380.0, 440.0, 510.0];

    /// The lines of item `n`'s description, one to three, each a separate text object.
    fn description(n: usize) -> Vec<String> {
        let mut lines = vec![format!("Item {n} cotton fabric in a long run of colours")];
        if n % 2 == 1 {
            lines.push(format!("and widths, packed in rolls (batch {n})"));
        }
        if n.is_multiple_of(3) {
            lines.push("delivered to the warehouse".to_string());
        }
        lines
    }

    /// The cells of item `n` in the order they are drawn: one row across, then the description's
    /// wrapped lines under its first one.
    fn item_cells(n: usize) -> Vec<(f64, f64, String)> {
        let y = 700.0 - 46.0 * n as f64;
        let wrapped = description(n);
        let mut cells = vec![(ITEM_COLUMNS[0], y, n.to_string()), (ITEM_COLUMNS[1], y, wrapped[0].clone())];
        cells.extend([
            (ITEM_COLUMNS[2], y, format!("{}", n * 10)),
            (ITEM_COLUMNS[3], y, format!("{n}.50")),
            (ITEM_COLUMNS[4], y, format!("{}.00", n * 15)),
        ]);
        cells.extend(wrapped.iter().enumerate().skip(1).map(|(k, text)| (ITEM_COLUMNS[1], y - 10.0 * k as f64, text.clone())));
        cells
    }

    /// A table ruled with lines whose rows are drawn one after the other, cells across.
    fn ruled_items(rows: usize) -> (String, Vec<String>) {
        let cells: Vec<_> = (1..=rows).flat_map(item_cells).collect();
        let mut content = String::new();
        for n in 0..=rows {
            let y = 712.0 - 46.0 * n as f64;
            content.push_str(&format!("0.5 w 36 {y} m 570 {y} l S "));
        }
        content.push_str(&cells.iter().map(|(x, y, text)| line("F1", 9.0, *x, *y, text)).collect::<String>());
        (content, cells.into_iter().map(|c| c.2).collect())
    }

    #[test]
    fn a_ruled_table_with_wrapped_description_cells_is_read_across_its_rows() {
        // Under a sheet of labels and values, so the table is only part of the page.
        let (table, cells) = ruled_items(8);
        let content = [sheet(&DETAILS, 770.0, 14.0), table].concat();
        assert_eq!(read(&content), [across(&DETAILS), cells].concat());
    }

    #[test]
    fn a_ruled_table_drawn_cell_by_cell_in_bands_is_read_band_by_band() {
        // Each band is a row: its cells are drawn one column after the other, each cell line by line.
        let xs = [40.0, 150.0, 330.0, 500.0];
        let (mut content, mut expected) = (String::new(), Vec::new());
        for band in 0..4 {
            for (c, &x) in xs.iter().enumerate() {
                let top = 700.0 - 80.0 * band as f64;
                let height = if c == 1 { 3 } else { 2 };
                for k in 0..height {
                    let text = if c == 0 { format!("Entry {band}{k}") } else { format!("Cell {band}-{c} line {k} of the register") };
                    content.push_str(&line("F1", 7.0, x, top - 10.0 * k as f64, &text));
                    expected.push(text);
                }
            }
        }
        assert_eq!(read(&content), expected);
    }

    #[test]
    fn two_columns_with_aligned_baselines_and_ragged_ends_still_read_down_each_column() {
        // Paragraphs of different lengths: the shorter side ends first, so some rows have one run.
        let (left, right): (Vec<usize>, Vec<usize>) = ((1..=11).collect(), (1..=9).collect());
        let content: String = (0..11)
            .map(|n| {
                let y = 720.0 - 14.0 * n as f64;
                let side = |x: f64, name: &str, rows: &[usize]| rows.get(n).map(|&m| line("F1", 10.0, x, y, &prose(name, m))).unwrap_or_default();
                [side(72.0, "Left", &left), side(320.0, "Right", &right)].concat()
            })
            .collect();
        assert_eq!(read(&content), [column("Left", 11), column("Right", 9)].concat());
    }

    #[test]
    fn three_prose_columns_with_ragged_ends_still_read_down_each_column() {
        // The longer columns end under rows of three runs: a line there is not a wrapped cell.
        let rows = [9usize, 8, 6];
        let text = |name: &str, n: usize| format!("{name} {n} holds a longer line of running prose");
        let content: String = (1..=9)
            .map(|n| {
                let y = 720.0 - 10.0 * n as f64;
                let side = |x: f64, name: &str, count: usize| if n <= count { line("F1", 7.0, x, y, &text(name, n)) } else { String::new() };
                [side(72.0, "West", rows[0]), side(240.0, "Mid", rows[1]), side(408.0, "East", rows[2])].concat()
            })
            .collect();
        let names = |name: &str, count: usize| (1..=count).map(|n| text(name, n)).collect::<Vec<_>>();
        assert_eq!(read(&content), [names("West", 9), names("Mid", 8), names("East", 6)].concat());
    }

    #[test]
    fn a_wrapped_line_under_a_cell_of_two_pieces_stays_in_that_cell() {
        // The first cell is two pieces 9 points apart, under a gutter: one run. The table spans both
        // columns of prose, so cells read down the page's columns would not be read with their rows.
        let row = |n: usize| {
            let y = 180.0 - 20.0 * n as f64;
            let cells = [(72.0, format!("Cotton {n}")), (119.0, "twill".to_string()), (190.0, format!("Weave {n}")), (340.0, format!("Qty {n}0"))];
            let wrapped = line("F1", 10.0, 72.0, y - 10.0, &format!("and heavy warp {n}"));
            [cells.iter().map(|(x, text)| line("F1", 10.0, *x, y, text)).collect::<String>(), wrapped].concat()
        };
        let expected: Vec<_> = (0..8)
            .flat_map(|n| [format!("Cotton {n}"), "twill".to_string(), format!("Weave {n}"), format!("Qty {n}0"), format!("and heavy warp {n}")])
            .collect();
        let content = [interleaved(36), (0..8).map(row).collect()].concat();
        assert_eq!(read(&content), [column("Left", 36), column("Right", 36), expected].concat());
    }

    #[test]
    fn a_table_with_a_two_column_title_and_total_row_is_read_in_the_order_it_is_drawn() {
        // A guard, not a regression proof: rows at the table's edges have two runs, not three, and
        // are read in the order they are drawn, as they were before prose was set apart from tables.
        let at = |y: f64, cells: &[(f64, String)]| cells.iter().map(|(x, text)| line("F1", 10.0, *x, y, text)).collect::<String>();
        let three = |n: usize| {
            let y = 190.0 - 14.0 * n as f64;
            at(y, &[(72.0, format!("Item {n}")), (190.0, format!("Cotton twill {n}")), (340.0, format!("Qty {n}0"))])
        };
        let title = at(190.0, &[(72.0, "Supplies".to_string()), (340.0, "Quarter".to_string())]);
        let total = at(120.0, &[(72.0, "Total".to_string()), (340.0, "1,234".to_string())]);
        let content = [interleaved(36), title, (1..=4).map(three).collect(), total].concat();
        let expected: Vec<_> = ["Supplies", "Quarter"]
            .map(String::from)
            .into_iter()
            .chain((1..=4).flat_map(|n| [format!("Item {n}"), format!("Cotton twill {n}"), format!("Qty {n}0")]))
            .chain(["Total", "1,234"].map(String::from))
            .collect();
        assert_eq!(read(&content), [column("Left", 36), column("Right", 36), expected].concat());
    }

    #[test]
    fn a_two_run_title_and_total_stay_with_a_table_drawn_column_by_column() {
        // The body is read as it is drawn, down each column. The title and total rows, drawn before and
        // after it, stay in the table's place instead of falling between the prose columns.
        let at = |y: f64, cells: &[(f64, String)]| cells.iter().map(|(x, text)| line("F1", 10.0, *x, y, text)).collect::<String>();
        let down =
            |x: f64, text: &dyn Fn(usize) -> String| (1..=4).map(|n| line("F1", 10.0, x, 190.0 - 14.0 * n as f64, &text(n))).collect::<String>();
        let title = at(190.0, &[(72.0, "Supplies".to_string()), (340.0, "Quarter".to_string())]);
        let total = at(120.0, &[(72.0, "Total".to_string()), (340.0, "1,234".to_string())]);
        let body =
            [down(72.0, &|n| format!("Item {n}")), down(190.0, &|n| format!("Cotton twill {n}")), down(340.0, &|n| format!("Qty {n}0"))].concat();
        let content = [interleaved(36), title, body, total].concat();
        let expected: Vec<_> = ["Supplies", "Quarter"]
            .map(String::from)
            .into_iter()
            .chain((1..=4).map(|n| format!("Item {n}")))
            .chain((1..=4).map(|n| format!("Cotton twill {n}")))
            .chain((1..=4).map(|n| format!("Qty {n}0")))
            .chain(["Total", "1,234"].map(String::from))
            .collect();
        assert_eq!(read(&content), [column("Left", 36), column("Right", 36), expected].concat());
    }

    #[test]
    fn prose_above_a_table_drawn_column_by_column_is_still_read_down_its_columns() {
        // The table's rows are not drawn in turn, so only its own rows make it one: not the prose
        // joined to them by their spacing.
        let table = |x: f64, text: &dyn Fn(usize) -> String| {
            (0..8).map(|n| (line("F1", 10.0, x, 594.0 - 14.0 * n as f64, &text(n)), text(n))).collect::<Vec<_>>()
        };
        let cells = [
            table(72.0, &|n| format!("Item {}", char::from(b'A' + n as u8))),
            table(125.0, &|n| format!("Cotton twill {n}")),
            table(230.0, &|n| format!("Qty {n}0")),
        ]
        .concat();
        let content = [interleaved(8), cells.iter().map(|c| c.0.as_str()).collect()].concat();
        let expected = [column("Left", 8), cells.iter().map(|c| c.1.clone()).collect(), column("Right", 8)].concat();
        assert_eq!(read(&content), expected);
    }
}
