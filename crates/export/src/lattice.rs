//! Tables read from their drawn grid.
//!
//! A table whose every cell is boxed by ruled lines says where its cells are, whatever the text
//! inside does: centred labels share no left edge, which is how the layout detector finds columns.
//! Here the rows are the bands between horizontal rules, the cells of a row the spans between the
//! vertical rules crossing that band, and each block goes to the cell it sits in.

use super::layout::{Block, Cell, MAX_COLS, Table, join_cell};
use super::typo::{RULE_THICK, UPRIGHT};

/// Points within which two rule positions are one.
const TOL: f64 = 2.0;
/// The most rules a page is read with; past it no grid is read.
const MAX_RULES: usize = 4000;
/// A band less tall than this (points) is the gap inside a double rule, not a row.
const MIN_ROW: f64 = 4.0;
/// The most rows one grid table has.
const MAX_ROWS: usize = 500;

/// A horizontal line: its height and its extent across.
#[derive(Clone, Copy, Debug)]
struct HLine {
    y: f64,
    x0: f64,
    x1: f64,
}

/// The tables whose grid `rules` draw, from `blocks`, and per block whether a table took it. A grid
/// is at least two rows of ruled bands, one band of two or more cells, and text in two or more
/// cells; a block that crosses a cell's rule leaves the grid to the layout detector.
pub(crate) fn tables(blocks: &[Block], rules: &[[f64; 4]]) -> (Vec<Table>, Vec<bool>) {
    let mut consumed = vec![false; blocks.len()];
    if rules.len() > MAX_RULES {
        return (Vec::new(), consumed);
    }
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    let lines = joined(rules.iter().filter(|r| finite(r) && r[3] - r[1] <= RULE_THICK && r[2] - r[0] > RULE_THICK).map(|r| HLine {
        y: (r[1] + r[3]) / 2.0,
        x0: r[0],
        x1: r[2],
    }));
    let vertical: Vec<[f64; 3]> = rules
        .iter()
        .filter(|r| finite(r) && r[2] - r[0] <= RULE_THICK && r[3] - r[1] > RULE_THICK)
        .map(|r| [(r[0] + r[2]) / 2.0, r[1], r[3]])
        .collect();
    if lines.len() < 3 || vertical.len() < 2 {
        return (Vec::new(), consumed);
    }
    // Bands between neighbouring lines (top down), each with the vertical rules crossing it.
    let mut bands: Vec<(HLine, HLine, Vec<f64>)> = Vec::new();
    for pair in lines.windows(2) {
        let [top, bottom] = [pair[0], pair[1]];
        // The gap inside a double rule is no row.
        if top.y - bottom.y < MIN_ROW {
            continue;
        }
        let mid = (top.y + bottom.y) / 2.0;
        let mut xs: Vec<f64> = vertical.iter().filter(|v| v[1] <= mid && mid <= v[2]).map(|v| v[0]).collect();
        xs.sort_by(f64::total_cmp);
        xs.dedup_by(|a, b| (*a - *b).abs() <= TOL);
        // A ruled row: closed on both sides, its lines across the whole of it.
        let closed = |l: &HLine, a: f64, z: f64| l.x0 <= a + TOL && l.x1 >= z - TOL;
        let ruled = matches!((xs.first(), xs.last()), (Some(&a), Some(&z)) if xs.len() >= 2 && closed(&top, a, z) && closed(&bottom, a, z));
        bands.push((top, bottom, if ruled { xs } else { Vec::new() }));
    }
    let mut out = Vec::new();
    let mut k = 0;
    while k < bands.len() {
        // A run of ruled bands with one outline is a table.
        let Some((_, _, first)) = bands.get(k).filter(|b| !b.2.is_empty()) else {
            k += 1;
            continue;
        };
        let (a, z) = (first.first().copied().unwrap_or(0.0), first.last().copied().unwrap_or(0.0));
        let same = |xs: &[f64]| xs.first().is_some_and(|x| (x - a).abs() <= TOL) && xs.last().is_some_and(|x| (x - z).abs() <= TOL);
        let mut end = k;
        while bands.get(end).is_some_and(|b| same(&b.2)) && end - k < MAX_ROWS {
            end += 1;
        }
        if let Some(t) = bands.get(k..end).and_then(|run| grid(blocks, run, &mut consumed)) {
            out.push(t);
        }
        k = end.max(k + 1);
    }
    (out, consumed)
}

/// Horizontal lines top down, touching pieces on one height joined.
fn joined(lines: impl Iterator<Item = HLine>) -> Vec<HLine> {
    let mut ls: Vec<HLine> = lines.collect();
    ls.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x0.total_cmp(&b.x0)));
    let mut out: Vec<HLine> = Vec::with_capacity(ls.len());
    for l in ls {
        match out.last_mut() {
            // Pieces sorted by height first may start left of the last: the join takes both ends.
            Some(last) if (last.y - l.y).abs() <= TOL && l.x0 <= last.x1 + TOL && l.x1 >= last.x0 - TOL => {
                last.x0 = last.x0.min(l.x0);
                last.x1 = last.x1.max(l.x1);
            }
            // Another piece at the same height, apart from the last: keep the longer one, as the
            // bands look only at neighbouring heights.
            Some(last) if (last.y - l.y).abs() <= TOL => {
                if l.x1 - l.x0 > last.x1 - last.x0 {
                    *last = l;
                }
            }
            _ => out.push(l),
        }
    }
    out
}

/// The table of the ruled bands `run`, its text taken from `blocks` (and marked in `consumed`),
/// or `None` when it is no table: one row, no row of two cells, text in fewer than two cells, or a
/// block crossing a rule.
fn grid(blocks: &[Block], run: &[(HLine, HLine, Vec<f64>)], consumed: &mut [bool]) -> Option<Table> {
    if run.len() < 2 || run.iter().all(|b| b.2.len() < 3) {
        return None;
    }
    let mut cols: Vec<f64> = run.iter().flat_map(|b| b.2.iter().copied()).collect();
    cols.sort_by(f64::total_cmp);
    cols.dedup_by(|a, b| (*a - *b).abs() <= TOL);
    if cols.len() < 2 || cols.len() - 1 > MAX_COLS {
        return None;
    }
    let (top, bottom) = (run.first()?.0.y, run.last()?.1.y);
    let (left, right) = (*cols.first()?, *cols.last()?);
    let inside = |b: &Block| b.rect[0] >= left - TOL && b.rect[2] <= right + TOL && b.rect[1] >= bottom - TOL && b.rect[3] <= top + TOL;
    // The blocks the grid may take, by the height of their middles: a band looks only at those
    // in it, not at every block of the page for each of its cells.
    let mut candidates: Vec<(f64, usize)> = blocks
        .iter()
        .enumerate()
        .filter(|(i, bl)| !consumed.get(*i).copied().unwrap_or(true) && !bl.text.trim().is_empty() && bl.rotation.abs() <= UPRIGHT && inside(bl))
        .map(|(i, bl)| ((bl.rect[1] + bl.rect[3]) / 2.0, i))
        .filter(|(cy, _)| cy.is_finite())
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut taken: Vec<usize> = Vec::new();
    let mut rows = Vec::with_capacity(run.len());
    let mut filled = 0usize;
    for (t, b, xs) in run {
        let from = candidates.partition_point(|(cy, _)| *cy <= b.y);
        let mut band: Vec<usize> = candidates.iter().skip(from).take_while(|(cy, _)| *cy < t.y).map(|(_, i)| *i).collect();
        band.sort_unstable();
        // Text centred on one of the band's dividers is in neither cell, yet crosses the rule.
        let on_divider = band.iter().filter_map(|&i| blocks.get(i)).any(|bl| {
            let cx = (bl.rect[0] + bl.rect[2]) / 2.0;
            xs.iter().any(|x| (cx - x).abs() <= f64::EPSILON * x.abs().max(1.0) && bl.rect[0] < x - TOL && bl.rect[2] > x + TOL)
        });
        if on_divider {
            return None;
        }
        let mut row = Vec::with_capacity(xs.len());
        for edge in xs.windows(2) {
            let [x0, x1] = [edge[0], edge[1]];
            // The grid columns this cell spans.
            let span = cols.iter().filter(|c| **c > x0 + TOL && **c < x1 - TOL).count() + 1;
            let mut members: Vec<usize> = Vec::new();
            for (i, bl) in band.iter().filter_map(|&i| Some((i, blocks.get(i)?))) {
                super::layout::count_lookup_steps(1);
                let cx = (bl.rect[0] + bl.rect[2]) / 2.0;
                if !(x0 < cx && cx < x1) {
                    continue;
                }
                // Text over a rule belongs to no one cell.
                if bl.rect[0] < x0 - TOL || bl.rect[2] > x1 + TOL || bl.rect[1] < b.y - TOL || bl.rect[3] > t.y + TOL {
                    return None;
                }
                members.push(i);
            }
            members.sort_by(|&p, &q| {
                let (bp, bq) = (&blocks[p], &blocks[q]);
                bq.rect[3].total_cmp(&bp.rect[3]).then(bp.rect[0].total_cmp(&bq.rect[0]))
            });
            let first = members.first().and_then(|&i| blocks.get(i));
            if first.is_some() {
                filled += 1;
            }
            let rect = members.iter().filter_map(|&i| blocks.get(i)).fold(None, |acc: Option<[f64; 4]>, bl| {
                Some(acc.map_or(bl.rect, |r| [r[0].min(bl.rect[0]), r[1].min(bl.rect[1]), r[2].max(bl.rect[2]), r[3].max(bl.rect[3])]))
            });
            let mut cell = Cell {
                text: first.map(|f| f.text.trim().to_string()).unwrap_or_default(),
                size: first.map_or(11.0, |f| f.size),
                bold: first.is_some_and(|f| f.bold),
                italic: first.is_some_and(|f| f.italic),
                color: first.map_or([0.0; 3], |f| f.color),
                span,
                rect: rect.unwrap_or([0.0; 4]),
                font: first.map(|f| f.font.clone()).unwrap_or_default(),
                ..Cell::default()
            };
            for bl in members.iter().skip(1).filter_map(|&i| blocks.get(i)) {
                join_cell(&mut cell, " ", bl);
            }
            row.push(cell);
            taken.extend(members);
        }
        rows.push(row);
    }
    if filled < 2 {
        return None;
    }
    for i in taken {
        if let Some(c) = consumed.get_mut(i) {
            *c = true;
        }
    }
    let edges = cols.get(..cols.len() - 1)?.to_vec();
    Some(Table { rect: [left, bottom, right, top], cols: edges, rows, ruled: Some([true; 4]) })
}
