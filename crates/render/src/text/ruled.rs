//! Place native glyphs into table grids in displayed page coordinates: closed, fully ruled grids drawn on the page,
//! and grids a table structure model recognized ([`VisionTable`]). Both give the same cell membership as PDF tags.

use kurbo::{Affine, BezPath, PathEl, Rect};

use super::{
    RegionKind, TextGlyph,
    device::Drawn,
    graph::Zone,
    structure::{CellAddress, MODEL_TABLE_ZONE_BASE, Tag},
};
use crate::vision::VisionTable;

const JOIN: f64 = 0.75;
pub(super) const MAX_RULES: usize = 512;
const MAX_PATH_ELEMENTS: usize = 32_768;
const MAX_GRID_GLYPH_CHECKS: usize = 100_000;
/// Glyphs drawn one after another on one baseline closer than this many heights are one word, placed in one cell.
const WORD_JOIN: f32 = 0.25;
/// How far outside a recognized grid, in median row heights, a glyph's centre may lie and still be in its edge cells:
/// the model's boxes are estimates, the glyphs' are exact.
const EDGE_REACH: f32 = 0.25;

#[derive(Clone, Copy)]
struct Rule {
    at: f64,
    start: f64,
    end: f64,
}

#[derive(Default)]
pub(super) struct Rules {
    horizontal: Vec<Rule>,
    vertical: Vec<Rule>,
    overflow: bool,
    elements: usize,
}

impl Rules {
    pub(super) fn stroke(&mut self, path: &BezPath, transform: Affine, clip: Rect) {
        self.elements = self.elements.saturating_add(path.elements().len());
        self.overflow |= self.elements > MAX_PATH_ELEMENTS;
        if self.overflow {
            return;
        }
        let mut first = None;
        let mut previous = None;
        for element in path.elements() {
            let at = match *element {
                PathEl::MoveTo(p) => {
                    first = Some(p);
                    previous = first;
                    continue;
                }
                PathEl::LineTo(p) => Some(p),
                PathEl::ClosePath => first,
                PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => {
                    previous = Some(p);
                    continue;
                }
            };
            if let Some((from, to)) = previous.zip(at) {
                let [a, b] = [transform * from, transform * to];
                if a.is_finite() && b.is_finite() {
                    let rect = Rect::from_points(a, b);
                    self.add(rect, clip);
                    if self.overflow {
                        return;
                    }
                }
            }
            previous = at;
        }
    }

    fn add(&mut self, rect: Rect, clip: Rect) {
        let (w, h) = (rect.width(), rect.height());
        let (rule, rules) = if w >= 8.0 && h <= JOIN {
            let at = rect.center().y;
            if !(clip.y0..=clip.y1).contains(&at) {
                return;
            }
            (Rule { at, start: rect.x0.max(clip.x0), end: rect.x1.min(clip.x1) }, &mut self.horizontal)
        } else if h >= 8.0 && w <= JOIN {
            let at = rect.center().x;
            if !(clip.x0..=clip.x1).contains(&at) {
                return;
            }
            (Rule { at, start: rect.y0.max(clip.y0), end: rect.y1.min(clip.y1) }, &mut self.vertical)
        } else {
            return;
        };
        if rule.end - rule.start >= 8.0 {
            rules.push(rule);
            self.overflow = self.horizontal.len() + self.vertical.len() > MAX_RULES;
        }
    }

    pub(super) fn assign(self, glyphs: &[Drawn], tags: &mut Vec<Option<Tag>>) {
        if self.overflow || self.horizontal.len() < 3 || self.vertical.len() < 3 {
            return;
        }
        let horizontal = join(self.horizontal);
        let vertical = join(self.vertical);
        let first_vertical = horizontal.len();
        let mut parent: Vec<_> = (0..first_vertical + vertical.len()).collect();
        for (i, h) in horizontal.iter().enumerate() {
            for (j, v) in vertical.iter().enumerate() {
                if h.crosses(*v) {
                    let a = root(&mut parent, i);
                    let b = root(&mut parent, first_vertical + j);
                    parent[b] = a;
                }
            }
        }
        for i in 0..parent.len() {
            parent[i] = root(&mut parent, i);
        }
        let mut budget = MAX_GRID_GLYPH_CHECKS;
        for (i, representative) in parent.iter().enumerate().take(first_vertical) {
            if i != *representative {
                continue;
            }
            let h: Vec<_> = horizontal.iter().zip(&parent).filter_map(|(r, &p)| (p == i).then_some(*r)).collect();
            let v: Vec<_> = vertical.iter().zip(&parent[first_vertical..]).filter_map(|(r, &p)| (p == i).then_some(*r)).collect();
            let Some(grid) = Grid::new(&h, &v) else { continue };
            let Some(remaining) = budget.checked_sub(glyphs.len()) else { break };
            budget = remaining;
            if let Some(membership) = grid.cells(glyphs, tags) {
                tags.resize(glyphs.len(), None);
                let zone = Zone { id: super::structure::RULE_ZONE_BASE + i, kind: RegionKind::Table, body: false };
                for (id, cell) in membership {
                    tags[id] = Some(Tag { zone, cell: Some(cell) });
                }
            }
        }
    }
}

impl Rule {
    fn crosses(self, other: Self) -> bool {
        (self.start - JOIN..=self.end + JOIN).contains(&other.at) && (other.start - JOIN..=other.end + JOIN).contains(&self.at)
    }
}

fn join(mut rules: Vec<Rule>) -> Vec<Rule> {
    rules.sort_unstable_by(|a, b| a.at.total_cmp(&b.at).then(a.start.total_cmp(&b.start)));
    let mut out: Vec<Rule> = Vec::new();
    let mut remaining = rules.as_slice();
    while let Some(first) = remaining.first() {
        let at = first.at;
        let end = remaining.partition_point(|r| r.at - at <= JOIN);
        let mut spans = remaining[..end].to_vec();
        remaining = &remaining[end..];
        spans.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
        for span in spans {
            match out.last_mut() {
                Some(held) if held.at == at && span.start <= held.end + JOIN => held.end = held.end.max(span.end),
                _ => out.push(Rule { at, ..span }),
            }
        }
    }
    out
}

fn root(parent: &mut [usize], mut at: usize) -> usize {
    while parent[at] != at {
        parent[at] = parent[parent[at]];
        at = parent[at];
    }
    at
}

struct Grid {
    x: Vec<f64>,
    y: Vec<f64>,
}

impl Grid {
    fn new(horizontal: &[Rule], vertical: &[Rule]) -> Option<Self> {
        if !(3..=129).contains(&horizontal.len()) || !(3..=65).contains(&vertical.len()) {
            return None;
        }
        if horizontal.windows(2).chain(vertical.windows(2)).any(|w| w[1].at - w[0].at < 8.0)
            || !horizontal.iter().all(|h| {
                h.crosses(vertical[0])
                    && h.crosses(vertical[vertical.len() - 1])
                    && (h.start - vertical[0].at).abs() <= JOIN
                    && (h.end - vertical[vertical.len() - 1].at).abs() <= JOIN
            })
            || !vertical.iter().all(|v| {
                v.crosses(horizontal[0])
                    && v.crosses(horizontal[horizontal.len() - 1])
                    && (v.start - horizontal[0].at).abs() <= JOIN
                    && (v.end - horizontal[horizontal.len() - 1].at).abs() <= JOIN
            })
        {
            return None;
        }
        Some(Self { x: vertical.iter().map(|r| r.at).collect(), y: horizontal.iter().map(|r| r.at).collect() })
    }

    fn cells(&self, glyphs: &[Drawn], tags: &[Option<Tag>]) -> Option<Vec<(usize, CellAddress)>> {
        let [rows, columns] = [self.y.len() - 1, self.x.len() - 1];
        let mut out = Vec::new();
        let mut occupied = std::collections::BTreeSet::new();
        for (id, (quarter, direction, glyph, _)) in glyphs.iter().enumerate() {
            let [x0, y0, x1, y1] = glyph.rect.map(f64::from);
            if x1 <= self.x[0] || x0 >= self.x[columns] || y1 <= self.y[0] || y0 >= self.y[rows] {
                continue;
            }
            // Native tags take precedence. Also reject an overprinted chart label or
            // a glyph which crosses a ruling, where its cell would be ambiguous.
            if tags.get(id).is_some_and(Option::is_some) || *quarter != 0 || direction[1].abs() > 0.05 {
                return None;
            }
            let row = slot(&self.y, y0, y1)?;
            let column = slot(&self.x, x0, x1)?;
            if !glyph.text.trim().is_empty() {
                occupied.insert((row, column));
            }
            let cell = CellAddress { row, column, row_span: 1, column_span: 1, header: false, grid_size: Some([rows, columns]) };
            out.push((id, cell));
        }
        let first = *occupied.first()?;
        (occupied.len() >= 4 && occupied.iter().any(|&(row, _)| row != first.0) && occupied.iter().any(|&(_, column)| column != first.1))
            .then_some(out)
    }
}

fn slot(dividers: &[f64], start: f64, end: f64) -> Option<usize> {
    let before = dividers.partition_point(|&at| at <= (start + end) / 2.0).checked_sub(1)?;
    (start + JOIN >= dividers[before] && end <= *dividers.get(before + 1)? + JOIN).then_some(before)
}

/// Place native glyphs into recognized grids, as tags place them in a tagged table. A grid over glyphs that tags or
/// rulings already placed, or over turned text, is left to that evidence.
pub(super) fn assign_recognized(glyphs: &[Drawn], tables: &[VisionTable], tags: &mut Vec<Option<Tag>>) {
    let mut budget = MAX_GRID_GLYPH_CHECKS;
    for (t, table) in tables.iter().enumerate() {
        let Some(remaining) = budget.checked_sub(glyphs.len()) else { break };
        budget = remaining;
        if let Some(membership) = recognized_cells(glyphs, table, tags) {
            tags.resize(glyphs.len(), None);
            let zone = Zone { id: MODEL_TABLE_ZONE_BASE + t, kind: RegionKind::Table, body: false };
            for (id, cell) in membership {
                tags[id] = Some(Tag { zone, cell: Some(cell) });
            }
        }
    }
}

/// The cell of each glyph inside `table`. A word, the glyphs drawn one after another on its baseline without a gap,
/// goes whole to the cell it overlaps most, so a column boundary the model drew through a word cannot part it. At least
/// four cells must hold text, over two rows and two columns.
fn recognized_cells(glyphs: &[Drawn], table: &VisionTable, tags: &[Option<Tag>]) -> Option<Vec<(usize, CellAddress)>> {
    let spans = table.span_map()?;
    let (xs, ys) = (&table.columns, &table.rows);
    // At least one row and one column, so every boundary lookup below has a band to land in.
    let [rows, columns] = [ys.len().checked_sub(1).filter(|&n| n > 0)?, xs.len().checked_sub(1).filter(|&n| n > 0)?];
    let mut heights: Vec<f32> = ys.windows(2).map(|w| w[1] - w[0]).collect();
    heights.sort_by(f32::total_cmp);
    let reach = EDGE_REACH * *heights.get(heights.len() / 2)?;
    let [x0, y0, x1, y1] = table.bounds();
    let centre = |g: &TextGlyph| [(g.rect[0] + g.rect[2]) * 0.5, (g.rect[1] + g.rect[3]) * 0.5];
    let inside = |g: &TextGlyph| {
        let [cx, cy] = centre(g);
        // The crop already includes the header margin. Extending it upwards again
        // can assign the preceding caption to several unrelated header cells.
        (x0 - reach..=x1 + reach).contains(&cx) && (y0..=y1 + reach).contains(&cy)
    };
    let band = |lines: &[f32], at: f32| lines.partition_point(|&line| line <= at).saturating_sub(1).min(lines.len() - 2);
    let mut out = Vec::new();
    let mut occupied = std::collections::BTreeSet::new();
    let mut i = 0;
    while let Some((quarter, direction, glyph, _)) = glyphs.get(i) {
        if !inside(glyph) {
            i += 1;
            continue;
        }
        if tags.get(i).is_some_and(Option::is_some) || *quarter != 0 || direction[1].abs() > 0.05 {
            return None;
        }
        let h = (glyph.rect[3] - glyph.rect[1]).max(0.1);
        let mut end = i + 1;
        while let Some((q, d, next, _)) = glyphs.get(end) {
            let previous = &glyphs[end - 1].2;
            let gap = next.rect[0] - previous.rect[2];
            let level = (centre(next)[1] - centre(previous)[1]).abs() < 0.5 * h;
            if *q != 0
                || d[1].abs() > 0.05
                || !inside(next)
                || tags.get(end).is_some_and(Option::is_some)
                || !level
                || next.text.starts_with(char::is_whitespace)
                || previous.text.ends_with(char::is_whitespace)
                || !(-0.5 * h..WORD_JOIN * h).contains(&gap)
            {
                break;
            }
            end += 1;
        }
        // The cell the word's glyphs overlap most; a word wholly in the edge reach takes the edge cell at its centre.
        let mut word = glyph.rect;
        for (_, _, g, _) in &glyphs[i + 1..end] {
            super::union(&mut word, &g.rect);
        }
        let (rows_hit, columns_hit) = (band(ys, word[1])..=band(ys, word[3]), band(xs, word[0])..=band(xs, word[2]));
        let mut best = ((band(ys, centre(glyph)[1]), band(xs, centre(glyph)[0])), 0.0_f32);
        // Score a merged cell once, at the first slot of it touched by the word.
        let first = (*rows_hit.start(), *columns_hit.start());
        for row in rows_hit {
            for column in columns_hit.clone() {
                let (top, left, bottom, right) = if let Some(span) = spans[row * columns + column] {
                    if (row, column) != (span.rows.start.max(first.0), span.columns.start.max(first.1)) {
                        continue;
                    }
                    (span.rows.start, span.columns.start, span.rows.end, span.columns.end)
                } else {
                    (row, column, row + 1, column + 1)
                };
                let area: f32 = glyphs[i..end]
                    .iter()
                    .map(|(_, _, g, _)| {
                        let w = g.rect[2].min(xs[right]) - g.rect[0].max(xs[left]);
                        let h = g.rect[3].min(ys[bottom]) - g.rect[1].max(ys[top]);
                        w.max(0.0) * h.max(0.0)
                    })
                    .sum();
                if area > best.1 {
                    best = ((row, column), area);
                }
            }
        }
        let ((row, column), _) = best;
        let cell = address(table, row, column, [rows, columns], spans[row * columns + column]);
        for (id, (_, _, g, _)) in glyphs.iter().enumerate().take(end).skip(i) {
            if !g.text.trim().is_empty() {
                occupied.insert((cell.row, cell.column));
            }
            out.push((id, cell));
        }
        i = end;
    }
    let first = *occupied.first()?;
    (occupied.len() >= 4 && occupied.iter().any(|&(row, _)| row != first.0) && occupied.iter().any(|&(_, column)| column != first.1)).then_some(out)
}

/// The cell at grid row `row` and column `column`: the merged cell covering it, or that grid cell alone.
fn address(table: &VisionTable, row: usize, column: usize, grid: [usize; 2], span: Option<&crate::vision::TableSpan>) -> CellAddress {
    let header = |rows: std::ops::Range<usize>| rows.into_iter().all(|r| table.header.get(r).copied().unwrap_or(false));
    match span {
        Some(span) => CellAddress {
            row: span.rows.start,
            column: span.columns.start,
            row_span: span.rows.len(),
            column_span: span.columns.len(),
            header: header(span.rows.clone()),
            grid_size: Some(grid),
        },
        None => CellAddress { row, column, row_span: 1, column_span: 1, header: header(row..row + 1), grid_size: Some(grid) },
    }
}
