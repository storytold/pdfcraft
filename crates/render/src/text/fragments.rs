//! Bounded local comparisons for line fragments, paragraphs and their reading precedence.

use std::collections::{BTreeSet, VecDeque};

use super::{
    HashMap, PageText, TextGlyph, WORD_GAP,
    layout::union,
    order::{Run, Seg, is_script_on},
};

// A row of unusually dense fragments keeps its unjoined fragments. They still
// take part in the subsequent block order and no glyph is dropped.
pub(super) const FRAGMENT_NEIGHBORS: usize = 48;
const BLOCK_NEIGHBORS: usize = 96;
const FRAGMENT_GAP: f32 = 1.2;

pub(super) fn join_fragments(glyphs: &[&TextGlyph], segs: Vec<Seg>, labels: &HashMap<usize, usize>) -> Vec<Seg> {
    // Indices drawn together may straddle body text. In that case check each index
    // against the host, bounding the extra scans for pathological runs.
    let fits = |host: &Seg, script: &Seg| {
        let clear = |[x0, _, x1, _]: [f32; 4]| host.covered(glyphs, x0, x1) <= (x1 - x0) * 0.5;
        clear(script.bbox)
            || script.ink.is_finite()
                && script
                    .runs()
                    .flat_map(|r| r.start..r.end)
                    .enumerate()
                    .all(|(i, k)| i < FRAGMENT_NEIGHBORS && (glyphs[k].text.trim().is_empty() || clear(glyphs[k].rect)))
    };
    let mut groups: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, seg) in segs.iter().enumerate() {
        groups.entry(seg.region).or_default().push(i);
    }
    let mut slots: Vec<Option<Seg>> = segs.into_iter().map(Some).collect();
    for mut group in groups.into_values() {
        let coords = |i: usize| slots[i].as_ref().map_or([0.0, 0.0], |s| [s.cy(), s.bbox[0]]);
        group.sort_by(|&a, &b| {
            let (a, b) = (coords(a), coords(b));
            a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1]))
        });
        let mut active: BTreeSet<usize> = (0..group.len()).collect();
        for rank in 0..group.len() {
            if !active.contains(&rank) {
                continue;
            }
            // Re-evaluate the host after each merge. The cap also bounds wide rows
            // of touching fragments whose boxes expand after each comparison.
            let i = group[rank];
            for _ in 0..FRAGMENT_NEIGHBORS {
                let Some(host) = slots[i].as_ref() else { break };
                let neighbor = neighbors(&active, rank).find(|&j| {
                    let Some(other) = slots[group[j]].as_ref() else { return false };
                    let h = host.h.min(other.h);
                    let gap = horizontal_gap(host, other);
                    let close = gap < FRAGMENT_GAP * h
                        || host.padded_towards(other, h)
                        || other.padded_towards(host, h)
                        || labels.get(&host.first.start) == Some(&other.first.start)
                        || labels.get(&other.first.start) == Some(&host.first.start);
                    host.barcode == other.barcode && (host.cy() - other.cy()).abs() < 0.3 * h && (host.h / other.h - 1.0).abs() < 0.35 && close
                });
                let Some(other) = neighbor else { break };
                merge_between(&mut slots, i, group[other], Seg::merge);
                active.remove(&other);
            }
        }

        for rank in 0..group.len() {
            let Some(script) = slots[group[rank]].as_ref() else { continue };
            let host = neighbors(&active, rank)
                .filter_map(|j| {
                    let host = slots[group[j]].as_ref()?;
                    let width = |s: &Seg| s.bbox[2] - s.bbox[0];
                    (width(host) > width(script)
                        && horizontal_gap(host, script) < host.h * 1.2
                        && host.barcode == script.barcode
                        && is_script_on(&host.bbox, host.h, &script.bbox, script.h)
                        && fits(host, script))
                    .then(|| (j, (host.cy() - script.cy()).abs()))
                })
                .min_by(|&(a, d), &(b, e)| d.total_cmp(&e).then_with(|| group[a].cmp(&group[b])));
            if let Some((host, _)) = host {
                merge_between(&mut slots, group[host], group[rank], Seg::attach);
                active.remove(&rank);
            }
        }
    }
    slots.into_iter().flatten().collect()
}

/// Consecutive rows of cells that line up, at least this many, are a grid ...
const GRID_ROWS: usize = 3;
/// ... of at least this many columns: two columns of short lines are as often two lists, or labels beside values,
/// as a table, and keep the order the blocks give them (a drag across them still selects rows).
const GRID_COLUMNS: usize = 3;
/// ... the rows evenly spaced, each pitch within this fraction of the one before: a paragraph gap is no table row.
const GRID_EVEN: f32 = 0.25;
/// ... their cells' left edges, right edges or middles within this many line heights of the row above's ...
const GRID_ALIGN: f32 = 0.65;
/// ... each row at most this many line heights below the one above it.
const GRID_PITCH: f32 = 3.0;
/// A column of cells this many line heights wide (median) is running text, as `xycut.rs` measures columns.
const GRID_PROSE: f32 = 8.0;
/// Segments of one region a grid is looked for among, at most.
const GRID_SEGMENTS: usize = 50_000;
/// Height ratio used to group cells set in the same size, including rounding noise.
const GRID_SIZE_RATIO: f32 = 1.08;

/// The rows of a grid read across: the cells of each row, separate segments on one baseline in one region, join one
/// segment, its line. Their columns stack into blocks of their own otherwise, and a table set tighter than a paragraph
/// gap would read column by column. A grid is [`GRID_ROWS`] evenly spaced rows or more, each with the same number of
/// cells ([`GRID_COLUMNS`] or more), each cell lining up with the one above it. Not a grid: rows whose every column is
/// running text (columns of prose the cut did not part), and rows beside lines of a running-text column that goes on
/// above or below them (notes in the margin of a column).
pub(super) fn join_grid_rows(glyphs: &[&TextGlyph], segs: Vec<Seg>) -> Vec<Seg> {
    let mut regions: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, seg) in segs.iter().enumerate().filter(|(_, s)| !s.barcode) {
        regions.entry(seg.region).or_default().push(i);
    }
    let mut joined: Vec<Vec<usize>> = Vec::new();
    let mut used = vec![false; segs.len()];
    for ids in regions.values_mut().filter(|ids| ids.len() <= GRID_SEGMENTS) {
        ids.sort_by(|&a, &b| segs[a].h.total_cmp(&segs[b].h));
        let mut sized = ids.as_slice();
        while let Some(&first) = sized.first() {
            let end = sized.partition_point(|&i| segs[i].h <= segs[first].h * GRID_SIZE_RATIO);
            let mut family = sized[..end].to_vec();
            sized = &sized[end..];
            // Try intact baselines first. A short label can leave a much wider gap than
            // the other entries in its column. Only split off unrelated side lanes afterwards.
            let rows = grid_baselines(&segs, &mut family, false);
            collect_grid_rows(glyphs, &segs, &rows, GRID_ROWS, &mut used, &mut joined);
            family.retain(|&i| !used[i]);
            let mut rows = grid_baselines(&segs, &mut family, true);
            // Several aligned rows of like-sized text establish a grid even when the map or
            // sidebar beside it has unrelated text on the same baseline.
            // Check each horizontal lane in baseline order. A pair of distant
            // labels on alternating rows must not interrupt a table beside it.
            rows.sort_by(|a, b| segs[a[0]].bbox[0].total_cmp(&segs[b[0]].bbox[0]));
            let mut pending = rows.as_mut_slice();
            while let Some(first) = pending.first() {
                let mut right = segs[first[0]].bbox[2];
                let count = pending
                    .iter()
                    .take_while(|row| {
                        if segs[row[0]].bbox[0] > right {
                            return false;
                        }
                        right = right.max(segs[row[row.len() - 1]].bbox[2]);
                        true
                    })
                    .count()
                    .max(1);
                let (lane, rest) = pending.split_at_mut(count);
                lane.sort_by(|a, b| baseline(&segs[a[0]]).total_cmp(&baseline(&segs[b[0]])));
                collect_grid_rows(glyphs, &segs, lane, 5, &mut used, &mut joined);
                pending = rest;
            }
        }
        let mut remaining: Vec<_> = ids.iter().copied().filter(|&i| !used[i]).collect();
        let rows = grid_baselines(&segs, &mut remaining, false);
        collect_grid_rows(glyphs, &segs, &rows, GRID_ROWS, &mut used, &mut joined);
        join_padded_rows(glyphs, &segs, &rows, &used, &mut joined);
        let rows = grid_baselines(&segs, ids, false);
        continue_grids(glyphs, &segs, &rows, &used, &mut joined);
    }
    let mut slots: Vec<Option<Seg>> = segs.into_iter().map(Some).collect();
    for row in joined {
        if let Some((&host, rest)) = row.split_first() {
            for &other in rest {
                merge_between(&mut slots, host, other, Seg::merge);
            }
        }
    }
    slots.into_iter().flatten().collect()
}

/// A short entry in fixed-pitch text can put just one gap over the run
/// break threshold. Rejoin it only where the writer drew the row in order,
/// leaving whole character positions blank, and an intact row agrees.
fn join_padded_rows(glyphs: &[&TextGlyph], segs: &[Seg], rows: &[Vec<usize>], used: &[bool], joined: &mut Vec<Vec<usize>>) {
    if !rows.iter().any(|row| row.len() > 1 && !used[row[0]]) {
        return;
    }
    let lines = rows.iter().map(|row| {
        let std::ops::Range { start, end } = drawn_in_order(segs, row);
        if start == end || row.iter().any(|&i| used[i]) {
            return 0..0;
        }
        let x = glyphs[start].rect[0];
        let pitch = glyphs[start].rect[2] - x;
        let aligned = |g: &&TextGlyph| {
            let offset = (g.rect[0] - x) / pitch;
            (offset - offset.round()).abs() < 0.02 && ((g.rect[2] - g.rect[0]) / pitch - 1.).abs() < 0.02
        };
        if pitch > 0. && glyphs[start..end].iter().all(aligned) { start..end } else { 0..0 }
    });
    join_aligned_lines(glyphs, rows, lines, |run, _, _| run.iter().any(|row| row.len() == 1), used, joined);
}

/// A long or absent value can leave a row short of a segment. Inspect the runs in
/// baseline order even if the writer finished each column before starting the next.
/// Only references are reordered here. The original segments still own the glyphs.
fn continue_grids(glyphs: &[&TextGlyph], segs: &[Seg], rows: &[Vec<usize>], used: &[bool], joined: &mut Vec<Vec<usize>>) {
    let in_grid = |row: &[usize]| row.iter().all(|&i| used[i]);
    if !rows.iter().any(|row| row.len() >= GRID_COLUMNS) || !rows.iter().any(|row| row.len() > 1 && !in_grid(row)) {
        return;
    }
    let mut ordered = Vec::new();
    let lines: Vec<_> = rows
        .iter()
        .map(|row| {
            let start = ordered.len();
            for run in row.iter().flat_map(|&i| segs[i].runs()) {
                ordered.extend_from_slice(&glyphs[run.start..run.end]);
            }
            start..ordered.len()
        })
        .collect();
    // A word gap inside a wide field can line up across rows. The template
    // needs an independent segment for each column, and the first column
    // must stay separate even on rows with a missing or long middle value.
    let confirmed = |run: &[Vec<usize>], columns, recovered: &[bool]| {
        let interrupted = recovered.contains(&true);
        let template = run
            .iter()
            .zip(recovered)
            .find_map(|(row, &repaired)| (!repaired && row.len() == columns && (interrupted || in_grid(row))).then_some(row));
        let Some(row) = template else { return false };
        let second = segs[row[1]].bbox[0];
        run.iter().all(|row| segs[row[0]].ink <= second) && run.iter().any(|row| row.len() + 1 == columns && !in_grid(row))
    };
    join_aligned_lines(&ordered, rows, lines.into_iter(), confirmed, used, joined);
}

/// The glyphs of a row whose segments were drawn one after the other, or an empty range.
fn drawn_in_order(segs: &[Seg], row: &[usize]) -> std::ops::Range<usize> {
    let start = segs[row[0]].first.start;
    let mut end = start;
    for &i in row {
        let s = &segs[i];
        if s.first.start != end || s.runs().nth(1).is_some() {
            return 0..0;
        }
        end = s.first.end;
    }
    start..end
}

/// Part each of `lines`, one per row, into cells and join the rows that line up as a grid,
/// if the original segments confirm the inferred columns.
fn join_aligned_lines(
    glyphs: &[&TextGlyph],
    rows: &[Vec<usize>],
    lines: impl Iterator<Item = std::ops::Range<usize>>,
    evidence: impl Fn(&[Vec<usize>], usize, &[bool]) -> bool,
    used: &[bool],
    joined: &mut Vec<Vec<usize>>,
) {
    let GridCells { cells, rows: split, recovered } = grid_cells(glyphs, lines, None);
    let mut k = 0;
    while k < split.len() {
        let (end, _) = aligned_rows(&cells, &split, k);
        if split[k].len() >= GRID_COLUMNS
            && end - k >= GRID_ROWS
            && evidence(&rows[k..end], split[k].len(), &recovered[k..end])
            && !running_text(glyphs, &cells, &split, k..end)
        {
            joined.extend(rows[k..end].iter().filter(|row| row.len() > 1 && !row.iter().any(|&i| used[i])).cloned());
            k = end;
        } else {
            k = (k + 1).max(end - 1);
        }
    }
}

fn grid_baselines(segs: &[Seg], ids: &mut [usize], separate_lanes: bool) -> Vec<Vec<usize>> {
    ids.sort_by(|&a, &b| baseline(&segs[a]).total_cmp(&baseline(&segs[b])).then(segs[a].bbox[0].total_cmp(&segs[b].bbox[0])));
    let mut rows = Vec::new();
    let mut start = 0;
    while let Some(&first) = ids.get(start) {
        let h0 = segs[first].h.max(0.1);
        let same =
            |&&i: &&usize| (baseline(&segs[i]) - baseline(&segs[first])).abs() < 0.2 * h0.min(segs[i].h) && (segs[i].h / h0 - 1.0).abs() < 0.35;
        let end = start + ids[start..].iter().take_while(same).count().max(1);
        let mut row = ids[start..end].to_vec();
        row.sort_by(|&a, &b| segs[a].bbox[0].total_cmp(&segs[b].bbox[0]));
        if separate_lanes {
            // A gap larger than a prose line separates distant objects on the same baseline.
            rows.extend(row.chunk_by(|&a, &b| horizontal_gap(&segs[a], &segs[b]) <= 12.0 * h0).filter(|r| r.len() >= 2).map(<[_]>::to_vec));
        } else {
            rows.push(row);
        }
        start = end;
    }
    rows
}

fn aligned_rows(segs: &[Seg], rows: &[Vec<usize>], start: usize) -> (usize, Option<f32>) {
    let mut end = start + 1;
    let mut pitch: Option<f32> = None;
    while let Some(next) = rows.get(end).filter(|next| lined_up(segs, &rows[end - 1], next)) {
        let step = baseline(&segs[next[0]]) - baseline(&segs[rows[end - 1][0]]);
        if pitch.is_some_and(|p| (step - p).abs() > GRID_EVEN * p) {
            break;
        }
        pitch = Some(step);
        end += 1;
    }
    (end, pitch)
}

/// Glyph intervals in row order, including cells drawn together in a single run.
pub(super) struct Grid {
    /// Horizontal ink envelope of each column, over the aligned rows.
    pub lanes: Vec<[f32; 2]>,
    pub cells: Vec<std::ops::Range<usize>>,
}

/// PDF word spacing advances the pen by the same extra distance after
/// each single space in the line. A run of words set that way can line
/// up across rows without any of the spaces being a column gutter.
pub(super) fn spaced_words(glyphs: &[&TextGlyph]) -> bool {
    let mut extra: Option<f32> = None;
    let mut repeated = false;
    let mut letters = false;
    for pair in glyphs.windows(2) {
        let (g, next) = (pair[0], pair[1]);
        if g.text != " " {
            letters |= g.text.chars().any(char::is_alphabetic);
            continue;
        }
        let advance = next.rect[0] - g.rect[2];
        if !letters || advance <= 0. || next.rect[0].next_up() < g.rect[0] + FRAGMENT_GAP * (g.rect[3] - g.rect[1]) {
            return false;
        }
        if let Some(first) = extra {
            if (advance - first).abs() > 0.02 * (g.rect[3] - g.rect[1]) {
                return false;
            }
            repeated = true;
        }
        extra = Some(advance);
        letters = false;
    }
    repeated && (letters || glyphs.last().is_some_and(|g| g.text.chars().any(char::is_alphabetic)))
}

#[derive(Default)]
struct GridCells {
    cells: Vec<Seg>,
    rows: Vec<Vec<usize>>,
    recovered: Vec<bool>,
}

/// Before layout, position alone separates adjacent ink. After layout,
/// respect the word boundaries inferred when placing the glyphs.
fn grid_cells(glyphs: &[&TextGlyph], lines: impl Iterator<Item = std::ops::Range<usize>>, spaces: Option<&[bool]>) -> GridCells {
    let mut cells = Vec::new();
    let mut rows = Vec::new();
    for line in lines {
        let mut row = Vec::new();
        let run = &glyphs[line.clone()];
        let mut ink = line.filter(|&i| !glyphs[i].text.trim().is_empty());
        if let Some(mut start) = ink.next()
            && glyphs[start].direction[0] > 0.
            && glyphs[start].direction[1].abs() <= WORD_GAP
        {
            let mut end = start + 1;
            let mut bounds = glyphs[start].rect;
            for i in ink {
                let next = glyphs[i].rect;
                let h = bounds[3] - bounds[1];
                // A gutter can be inferred or filled with drawn spaces. Measure it
                // between ink edges; ordinary spaces inside a cell stay in its run.
                // At the exact threshold, separately positioned edges can
                // round one float apart (two Courier spaces at 11 pt).
                if next[0].next_up() >= bounds[2] + FRAGMENT_GAP * h && (i != end || spaces.is_none_or(|s| s.get(i) == Some(&true))) {
                    row.push(cells.len());
                    cells.push(Seg::new(Run { start, end }, bounds, h, bounds[2]));
                    start = i;
                    bounds = next;
                } else {
                    union(&mut bounds, &next);
                }
                end = i + 1;
            }
            // Even a single line can show that a neighbouring column is
            // running text. Only complete rows can form a grid below.
            let keep = if row.is_empty() { spaces.is_none() } else { !spaced_words(run) };
            if keep {
                row.push(cells.len());
                cells.push(Seg::new(Run { start, end }, bounds, bounds[3] - bounds[1], bounds[2]));
            } else {
                cells.truncate(cells.len() - row.len());
                row.clear();
            }
        }
        if cells.len() > GRID_SEGMENTS {
            return GridCells::default();
        }
        rows.push(row);
    }
    // Three intact rows establish the columns. Check consecutive short rows
    // together, so a neighbouring section cannot lose just its first line.
    let mut recovered = vec![false; rows.len()];
    let mut end = 0;
    while end < rows.len() {
        let start = end;
        let columns = rows[start].len() + 1;
        end += 1;
        if columns < GRID_COLUMNS {
            continue;
        }
        while end < rows.len() && rows[end].len() + 1 == columns {
            let prev = &cells[rows[end - 1][0]];
            if baseline(&cells[rows[end][0]]) - baseline(prev) > GRID_PITCH * prev.h {
                break;
            }
            end += 1;
        }
        // The intact rows may precede, follow or straddle the short ones.
        // Never use a repaired row as the template for another repair.
        for first in start.saturating_sub(GRID_ROWS)..=start {
            let last = end + GRID_ROWS - (start - first);
            if last > rows.len()
                || recovered[first..start].contains(&true)
                || !rows[first..start].iter().chain(&rows[end..last]).all(|r| r.len() == columns)
            {
                continue;
            }
            let reference = &rows[if first == start { end } else { start - 1 }];
            let saved = cells.len();
            let mut trial = rows[first..last].to_vec();
            for row in &mut trial[start - first..end - first] {
                let Some((col, left, cell)) = recover_cell(glyphs, spaces, &cells, row, reference) else { break };
                if let Some(left) = left {
                    row[col - 1] = cells.len();
                    cells.push(left);
                }
                row.insert(col, cells.len());
                cells.push(cell);
                if cells.len() > GRID_SEGMENTS {
                    return GridCells::default();
                }
            }
            if aligned_rows(&cells, &trial, 0).0 == trial.len() {
                rows[first..last].swap_with_slice(&mut trial);
                recovered[start..end].fill(true);
                break;
            }
            cells.truncate(saved);
        }
    }
    // Single lines and pairs are only context while deciding what to join.
    // On the finished page keep the original three-column selection rule.
    if spaces.is_some() {
        for row in &mut rows {
            if row.len() < GRID_COLUMNS {
                row.clear();
            }
        }
    }
    GridCells { cells, rows, recovered }
}

/// Locate the one missing start in an otherwise left-aligned row. An empty
/// interior slot has no glyphs. A value reaching into the next column can
/// only be split at a word boundary at that column's established start.
fn recover_cell(
    glyphs: &[&TextGlyph],
    spaces: Option<&[bool]>,
    cells: &[Seg],
    row: &[usize],
    reference: &[usize],
) -> Option<(usize, Option<Seg>, Seg)> {
    let h = cells[row[0]].h;
    let at = |i: usize, col: usize| (cells[i].bbox[0] - cells[reference[col]].bbox[0]).abs() <= WORD_GAP * h;
    let col = row.iter().enumerate().take_while(|&(c, &i)| at(i, c)).count();
    if col == 0 || !row.iter().enumerate().skip(col).all(|(c, &i)| at(i, c + 1)) {
        return None;
    }
    let x = cells[reference[col]].bbox[0];
    let left = &cells[row[col - 1]];
    if left.bbox[2] < x {
        let start = cells[*row.get(col)?].first.start;
        let empty = Seg::new(Run { start, end: start }, [x, left.bbox[1], x, left.bbox[3]], h, f32::NEG_INFINITY);
        return Some((col, None, empty));
    }
    // Keep an ambiguous first field intact. A close pair needs a separate
    // leading cell to establish the column the drag can stay in.
    if col == 1 {
        return None;
    }
    let Run { start, end } = left.first;
    let right = (start + 1..end).find(|&i| !glyphs[i].text.trim().is_empty() && (glyphs[i].rect[0] - x).abs() <= WORD_GAP * h)?;
    let last = (start..right).rev().find(|&i| !glyphs[i].text.trim().is_empty())?;
    if glyphs[right].rect[0] - glyphs[last].rect[2] <= WORD_GAP * h || (last + 1 == right && spaces.is_some_and(|s| s.get(right) != Some(&true))) {
        return None;
    }
    let part = |start: usize, end: usize| {
        let mut bounds = glyphs[start].rect;
        for g in &glyphs[start + 1..end] {
            union(&mut bounds, &g.rect);
        }
        Seg::new(Run { start, end }, bounds, bounds[3] - bounds[1], bounds[2])
    };
    Some((col, Some(part(start, last + 1)), part(right, end)))
}

/// The text layer has already joined table rows for reading. Recover their
/// cells once for hit testing, using the same alignment and pitch as layout.
pub(super) fn joined_grids(text: &PageText, lines: impl Iterator<Item = std::ops::Range<usize>>) -> Vec<Grid> {
    let glyphs: Vec<_> = text.glyphs.iter().collect();
    let GridCells { cells, rows, .. } = grid_cells(&glyphs, lines, Some(&text.space_before));
    let mut grids = Vec::new();
    if cells.is_empty() {
        return grids;
    }
    let mut k = 0;
    while k < rows.len() {
        let (end, _) = aligned_rows(&cells, &rows, k);
        // Aligned operators and comment markers belong to the expression
        // on their left. A column drag would discard the rest of each line.
        let continuation = |&i: &usize| {
            let run = cells[i].first;
            if run.start == run.end {
                return true;
            }
            let mut ink = (run.start..run.end).skip_while(|&j| text.glyphs[j].text.chars().all(|c| c.is_ascii_punctuation()));
            ink.next().is_some_and(|j| j > run.start && (text.glyphs[j].text.trim().is_empty() || text.space_before.get(j) == Some(&true)))
        };
        if rows[k].len() >= GRID_COLUMNS
            && end - k >= GRID_ROWS
            && !rows[k..end].iter().all(|row| row[1..].iter().all(continuation))
            && !running_text(&glyphs, &cells, &rows, k..end)
        {
            let mut lanes = vec![[f32::INFINITY, f32::NEG_INFINITY]; rows[k].len()];
            let mut ranges = Vec::new();
            for row in &rows[k..end] {
                for (lane, &i) in lanes.iter_mut().zip(row) {
                    let cell = &cells[i];
                    if cell.first.start != cell.first.end {
                        lane[0] = lane[0].min(cell.bbox[0]);
                        lane[1] = lane[1].max(cell.bbox[2]);
                    }
                    ranges.push(cell.first.start..cell.first.end);
                }
            }
            grids.push(Grid { lanes, cells: ranges });
            k = end;
        } else {
            k = (k + 1).max(end - 1);
        }
    }
    grids
}

fn collect_grid_rows(glyphs: &[&TextGlyph], segs: &[Seg], rows: &[Vec<usize>], min_rows: usize, used: &mut [bool], joined: &mut Vec<Vec<usize>>) {
    let mut k = 0;
    while k < rows.len() {
        let (end, pitch) = aligned_rows(segs, rows, k);
        // A single draw run can already contain several cells.
        let multiple = |&i: &usize| {
            let s = &segs[i];
            s.runs().any(|r| glyphs[r.start..r.end].windows(2).any(|p| p[1].rect[0] - p[0].rect[2] >= 1.8 * s.h))
        };
        // Grouping by size can hide a smaller label drawn immediately
        // above each value. When draw order and geometry agree on each
        // vertical pair, leave them together for group_blocks.
        let labelled = |&i: &usize| {
            let Some(label) = i.checked_sub(1).and_then(|j| segs.get(j)) else { return false };
            let value = &segs[i];
            label.region == value.region
                && label.h * GRID_SIZE_RATIO < value.h
                && (0.0..value.h).contains(&(value.bbox[1] - label.bbox[3]))
                && shared_width(&label.bbox, &value.bbox)
        };
        let accepted = end - k >= min_rows
            && (rows[k].len() >= GRID_COLUMNS || rows[k..end].iter().all(|row| row.iter().any(multiple)))
            && !rows[k..end].iter().any(|row| row.iter().all(labelled))
            && !running_text(glyphs, segs, rows, k..end);
        if accepted {
            let mut top = k;
            // A multiline header can occupy fewer columns than the body. Project nearby
            // lines onto the body columns before they get ordered as independent blocks.
            if let Some(pitch) = pitch.filter(|_| end - k >= 5) {
                let body = &rows[k..end];
                let lane: Vec<_> = (0..rows[k].len())
                    .filter_map(|column| {
                        body.iter().map(|row| segs[row[column]].bbox).reduce(|mut bounds, other| {
                            union(&mut bounds, &other);
                            bounds
                        })
                    })
                    .collect();
                for before in (k.saturating_sub(4)..k).rev() {
                    let cells = &rows[before];
                    let step = baseline(&segs[rows[top][0]]) - baseline(&segs[cells[0]]);
                    let mut columns = lane.iter();
                    let aligned = cells.iter().all(|&id| {
                        let s = &segs[id];
                        columns.any(|&bounds| {
                            let mid = (s.bbox[0] + s.bbox[2]) * 0.5;
                            (bounds[0] - s.h..=bounds[2] + s.h).contains(&mid)
                        })
                    });
                    if !aligned || !(0.5 * pitch..=2.1 * pitch).contains(&step) || cells.iter().any(|&i| used[i]) {
                        break;
                    }
                    top = before;
                }
            }
            for row in &rows[top..end] {
                for &i in row {
                    used[i] = true;
                }
                joined.push(row.clone());
            }
        }
        // A rejected run can end on the first row at the new pitch.
        k = if !accepted && end > k + 1 { end - 1 } else { end };
    }
}

/// A segment's baseline, a fifth of its em box above its bottom, as [`super::order::same_line`] takes it.
fn baseline(s: &Seg) -> f32 {
    s.bbox[3] - 0.2 * s.h
}

/// Whether row `below` goes on the grid of row `above`: as many cells (two or more), close below it, each lining up.
fn lined_up(segs: &[Seg], above: &[usize], below: &[usize]) -> bool {
    let (Some(&a), Some(&b)) = (above.first(), below.first()) else { return false };
    let h = segs[a].h.max(segs[b].h).max(0.1);
    let pitch = baseline(&segs[b]) - baseline(&segs[a]);
    above.len() == below.len()
        && above.len() >= 2
        && pitch > 0.0
        && pitch <= GRID_PITCH * h
        && above.iter().zip(below).all(|(&p, &q)| {
            let (p, q) = (&segs[p].bbox, &segs[q].bbox);
            let tol = GRID_ALIGN * h;
            (p[0] - q[0]).abs() <= tol || (p[2] - q[2]).abs() <= tol || ((p[0] + p[2]) - (q[0] + q[2])).abs() <= 2.0 * tol
        })
}

/// Whether the grid rows `rows[run]` are running text rather than a grid's cells: every column of them as wide as a
/// column of prose, or one such column going on above or below them in lines as wide.
fn running_text(glyphs: &[&TextGlyph], segs: &[Seg], rows: &[Vec<usize>], run: std::ops::Range<usize>) -> bool {
    let Some(columns) = rows.get(run.start).map(Vec::len) else { return true };
    let wide = |s: &Seg| s.bbox[2] - s.bbox[0] >= GRID_PROSE * s.h.max(0.1);
    let prose: Vec<bool> = (0..columns)
        .map(|c| {
            let words = rows[run.clone()].iter().filter(|row| {
                let s = &segs[row[c]];
                wide(s) && s.runs().any(|r| glyphs[r.start..r.end].iter().any(|g| g.text.chars().any(char::is_alphabetic)))
            });
            words.count() * 2 >= run.len()
        })
        .collect();
    if prose.iter().all(|&p| p) {
        return true;
    }
    // The rows just above and below the run: a running-text line there, lined up with a prose column of the run,
    // is that column going on.
    let goes_on = |row: Option<&Vec<usize>>, toward: &[usize]| {
        row.into_iter().flatten().any(|&i| {
            let s = &segs[i];
            wide(s)
                && toward.iter().zip(&prose).any(|(&t, &p)| {
                    let t = &segs[t];
                    p && (s.bbox[0] - t.bbox[0]).abs() <= GRID_ALIGN * s.h.max(t.h) && (baseline(s) - baseline(t)).abs() <= GRID_PITCH * s.h.max(t.h)
                })
        })
    };
    let (first, last) = (&rows[run.start], &rows[run.end - 1]);
    goes_on(run.start.checked_sub(1).and_then(|k| rows.get(k)), first) || goes_on(rows.get(run.end), last)
}

fn neighbors(active: &BTreeSet<usize>, rank: usize) -> impl Iterator<Item = usize> + '_ {
    let before = active.range(..rank).rev().take(FRAGMENT_NEIGHBORS);
    let after = active.range((rank + 1)..).take(FRAGMENT_NEIGHBORS);
    before.chain(after).copied()
}

fn horizontal_gap(a: &Seg, b: &Seg) -> f32 {
    (b.bbox[0] - a.bbox[2]).max(a.bbox[0] - b.bbox[2])
}

fn merge_between(slots: &mut [Option<Seg>], host: usize, other: usize, join: fn(&mut Seg, Seg)) {
    if let Some(source) = slots[other].take()
        && let Some(target) = slots[host].as_mut()
    {
        join(target, source);
    }
}

pub(super) struct Block {
    pub(super) lines: Vec<usize>,
    bounds: [f32; 4],
    // This block received a separate note beside a paragraph.
    note: bool,
}

pub(super) fn group_blocks(segs: &[Seg]) -> Vec<Block> {
    let mut by_top: Vec<usize> = (0..segs.len()).collect();
    by_top.sort_by(|&a, &b| segs[a].bbox[1].total_cmp(&segs[b].bbox[1]));
    let mut blocks: Vec<Block> = Vec::new();
    let mut active: HashMap<u32, VecDeque<usize>> = HashMap::new();
    for i in by_top {
        let seg = &segs[i];
        let nearby = active.entry(seg.region).or_default();
        let (mut first, mut aligned) = (blocks.len(), blocks.len());
        let (mut starts_note, mut continues_note) = (false, false);
        for &b in nearby.iter() {
            let block = &blocks[b];
            let Some(&last) = block.lines.last() else { continue };
            let last = &segs[last];
            let gap = seg.bbox[1] - last.bbox[3];
            let fits = gap > -last.h * 0.5
                && gap < last.h.max(seg.h) * 1.1
                && shared_width(&block.bounds, &seg.bbox)
                && (last.h / seg.h - 1.0).abs() < 0.6
                && last.ink.is_finite() == seg.ink.is_finite()
                && last.barcode == seg.barcode;
            if !fits {
                continue;
            }
            if interrupts_column(segs, block, i) {
                starts_note = true;
                continue;
            }
            if shared_width(&last.bbox, &seg.bbox) {
                aligned = aligned.min(b);
                continues_note |= block.note;
            } else if block.note {
                continue;
            }
            first = first.min(b);
        }
        // Only a continuation of a separate note needs the narrower overlap
        // check. A full-width line can still resume the earlier paragraph.
        let b = if continues_note { aligned } else { first };
        if let Some(block) = blocks.get_mut(b) {
            block.note |= starts_note;
            block.lines.push(i);
            union(&mut block.bounds, &seg.bbox);
            nearby.retain(|&other| other != b);
        } else {
            blocks.push(Block { lines: vec![i], bounds: seg.bbox, note: starts_note });
        }
        nearby.push_back(b);
        if nearby.len() > BLOCK_NEIGHBORS {
            nearby.pop_front();
        }
    }
    blocks
}

/// A paragraph can narrow around a note, or resume with a short line after
/// a blank. A spanning heading alone is no reason to reorder staggered rows.
fn interrupts_column(segs: &[Seg], block: &Block, i: usize) -> bool {
    let &[.., before, last] = block.lines.as_slice() else { return false };
    let Some(next) = segs.get(last + 1).filter(|_| before + 1 == last) else { return false };
    let (a, b, seg) = (&segs[before], &segs[last], &segs[i]);
    let wide = |s: &Seg| s.bbox[2] - s.bbox[0] >= GRID_PROSE * s.h;
    let same_size = |s: &Seg| s.h.max(b.h) <= GRID_SIZE_RATIO * s.h.min(b.h);
    // At the same height as the next line, keep the normal row order.
    if next.region != seg.region
        || baseline(next) - baseline(seg) < 0.2 * next.h.min(seg.h)
        || next.bbox[1] - seg.bbox[3] >= seg.h.max(next.h) * 1.1
        || !wide(a)
        || !wide(b)
        || !same_size(a)
        || !same_size(next)
        || !next.ink.is_finite()
        || !shared_width(&a.bbox, &b.bbox)
        || !shared_width(&b.bbox, &next.bbox)
    {
        return false;
    }
    // An inset starts where the preceding line of this paragraph extended.
    let inset = seg.h * GRID_SIZE_RATIO < b.h && shared_width(&a.bbox, &seg.bbox);
    let after_blank = !wide(next) && seg.bbox[1] >= b.bbox[3] && next.bbox[1] >= seg.bbox[3];
    if !inset && !after_blank {
        return false;
    }
    // The competing run must itself be painted down a separate column.
    let separate = |s: &Seg| s.region == seg.region && horizontal_gap(s, b).min(horizontal_gap(s, next)) >= super::xycut::GUTTER * b.h;
    let stacked = |w: &[Seg]| {
        let step = baseline(&w[1]) - baseline(&w[0]);
        step > 0. && step <= GRID_PITCH * w[0].h && shared_width(&w[0].bbox, &w[1].bbox)
    };
    segs[i.saturating_sub(GRID_ROWS - 1)..(i + GRID_ROWS).min(segs.len())]
        .windows(GRID_ROWS)
        .any(|run| run.iter().all(separate) && run.windows(2).all(stacked))
}

fn shared_width(a: &[f32; 4], b: &[f32; 4]) -> bool {
    let overlap = a[2].min(b[2]) - a[0].max(b[0]);
    let minw = (a[2] - a[0]).min(b[2] - b[0]).max(1.0);
    overlap > minw * 0.3
}

fn beside_left(a: &[f32; 4], b: &[f32; 4]) -> bool {
    let overlap = b[3].min(a[3]) - b[1].max(a[1]);
    b[2] <= a[0] + 1.0 && overlap > 0.5 * (b[3] - b[1]).min(a[3] - a[1])
}

/// Resolve conflicting row and column continuations inside each region. Candidate
/// edges are generated within a bounded frontier in stable top order. Once a block
/// is emitted, it is removed from the frontier, so cycles cannot force a retry.
pub(super) fn order_blocks(segs: &[Seg], blocks: &[Block]) -> Vec<usize> {
    let first = |b: usize| blocks[b].lines.first().and_then(|&s| segs.get(s));
    let (mut text, barcodes): (Vec<usize>, Vec<usize>) = (0..blocks.len()).partition(|&b| first(b).is_none_or(|s| !s.barcode));
    let region_of = |b: usize| first(b).map_or(0, |s| s.region);
    text.sort_by_key(|&b| region_of(b));
    let mut order = Vec::with_capacity(blocks.len());
    let first_line = |b: usize| first(b).map_or(blocks[b].bounds, |s| s.bbox);
    let top_index = |y: f32| blocks.partition_point(|block| block.bounds[1] < y);
    for region in text.chunk_by(|&a, &b| region_of(a) == region_of(b)) {
        // Blocks have already been created in stable top order.
        let mut remaining: BTreeSet<usize> = region.iter().copied().collect();
        let mut previous: Option<usize> = None;
        while let Some(&top) = remaining.first() {
            let frontier = || remaining.iter().copied().take(BLOCK_NEIGHBORS);
            let continuing = previous.and_then(|prev| {
                let pb = blocks[prev].bounds;
                let pl = blocks[prev].lines.last().and_then(|&s| segs.get(s)).map_or(pb, |s| s.bbox);
                let tol = (pl[3] - pl[1]).max(0.1) * 0.5;
                // Seek to the continuation's vertical band. Unread text in a parallel
                // flow can accumulate far above it and fill the head of the queue.
                let band = top_index(pb[3] - tol)..top_index(pb[3] + tol * 5.0);
                let near = || remaining.range(band.clone()).copied().take(BLOCK_NEIGHBORS);
                let c = near().find(|&c| {
                    let cb = blocks[c].bounds;
                    shared_width(&cb, &pb)
                })?;
                let cb = blocks[c].bounds;
                let cl = first_line(c);
                let blocked = frontier().chain(near()).filter(|&r| r != c).any(|r| {
                    let rb = blocks[r].bounds;
                    let rl = first_line(r);
                    let overlap = rl[3].min(cl[3]) - rl[1].max(cl[1]);
                    let row = overlap > 0.3 * (rl[3] - rl[1]).max(cl[3] - cl[1]);
                    (rb[1] < cb[1] && rb[2].min(cb[2]) > rb[0].max(cb[0])) || beside_left(&cb, &rb) || row
                });
                (!blocked).then_some(c)
            });
            let pick = continuing.unwrap_or_else(|| {
                let tb = blocks[top].bounds;
                frontier()
                    .filter(|&b| beside_left(&tb, &blocks[b].bounds))
                    .min_by(|&a, &b| blocks[a].bounds[0].total_cmp(&blocks[b].bounds[0]))
                    .unwrap_or(top)
            });
            remaining.remove(&pick);
            order.push(pick);
            previous = Some(pick);
        }
    }
    order.extend(barcodes);
    order
}
