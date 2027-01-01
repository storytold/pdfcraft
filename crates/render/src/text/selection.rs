//! Spatial queries and native glyph geometry for pointer selection.

use super::{PageText, TextGlyph, fragments, layout::union, quad_contains};
use std::collections::HashMap;
use std::ops::Range;

/// A quadrilateral in page view space, winding around its perimeter like a glyph quad.
pub type TextQuad = [[f32; 2]; 4];

/// One resolved focus during a pointer drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DragHit {
    pub glyph: usize,
    pub flow: usize,
}

/// What a pointer selection covers on one page, as indices into its text layer's glyphs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selected {
    /// Reading order from the anchor to the focus, both included.
    Range(Range<usize>),
    /// Reading order in pieces, skipping interruptions in the endpoint flows (a margin
    /// note between two of a column's lines).
    Flow(Vec<Range<usize>>),
    /// Visual rows, as a drag across a table's cells takes them ([`PageText::visual_between`]).
    Rows(Vec<usize>),
}

impl Selected {
    /// Apply the user's footer margin to the original indices, including disjoint runs.
    pub fn retain_above(&mut self, text: &PageText, bottom: f32) {
        let keep = |i: usize| text.glyphs.get(i).is_some_and(|g| g.above(bottom));
        let clip = |parts: &mut Vec<Range<usize>>| {
            let mut kept = Vec::<Range<usize>>::new();
            for run in parts.drain(..) {
                let start = run.start;
                for i in run.filter(|&i| keep(i)) {
                    if let Some(last) = kept.last_mut().filter(|r| i != start && r.end == i) {
                        last.end += 1;
                    } else {
                        kept.push(i..i + 1);
                    }
                }
            }
            *parts = kept;
        };
        match self {
            Self::Range(range) => {
                let mut parts = Vec::from([range.clone()]);
                clip(&mut parts);
                *self = Self::Flow(parts);
            }
            Self::Flow(parts) => clip(parts),
            Self::Rows(ids) => ids.retain(|&i| keep(i)),
        }
    }

    /// The selected glyphs, in copy order.
    pub fn glyphs(&self) -> Vec<usize> {
        match self {
            Self::Range(range) => range.clone().collect(),
            Self::Flow(parts) => parts.iter().cloned().flatten().collect(),
            Self::Rows(glyphs) => glyphs.clone(),
        }
    }

    /// The same glyphs as oriented pieces of ink for painting and PDF markup.
    pub fn quads(&self, text: &PageText) -> Vec<TextQuad> {
        match self {
            Self::Range(range) => text.selection_quads(range.clone()),
            Self::Flow(parts) => text.selection_quads(parts.iter().cloned().flatten()),
            Self::Rows(glyphs) => text.selection_quads(glyphs.iter().copied()),
        }
    }

    /// Copy the same glyphs as the highlight in reading or visual row order.
    pub fn text(&self, text: &PageText) -> String {
        match self {
            Self::Range(range) => text.text_of(range.clone()),
            Self::Flow(parts) => text.text_for_glyphs(parts.iter().cloned().flatten(), f32::INFINITY),
            Self::Rows(glyphs) => text.column_text(glyphs),
        }
    }
}

/// A page's immutable hit-test index, built with its text layer.
pub struct SelectionLayout {
    lines: Vec<Line>,
    grids: Vec<fragments::Grid>,
    glyphs: Vec<usize>,
    tree: Option<Box<Node>>,
    flows: HashMap<usize, Flow>,
}

struct Flow {
    direction: [f32; 2],
    rows: Vec<Row>,
    runs: Vec<Range<usize>>,
    /// Running text: a drag holds to it until the pointer enters another flow's glyphs. Table
    /// cells, labels and other short lines select by visual rows instead.
    prose: bool,
}

/// Lines of running text are at least this many line heights long (the measure `xycut.rs` uses
/// for the columns it parts) ...
const PROSE_EMS: f32 = 8.0;
/// ... and a flow of running text has this many such lines, or is that long a line itself.
const PROSE_LINES: usize = 3;

struct Row {
    cross: f32,
    along: Vec<(f32, usize)>,
}

struct Node {
    bounds: [f32; 4],
    content: NodeContent,
}

enum NodeContent {
    Leaf(Range<usize>),
    Split(Box<Node>, Box<Node>),
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn center(g: &TextGlyph) -> [f32; 2] {
    [g.quad.iter().map(|p| p[0]).sum::<f32>() * 0.25, g.quad.iter().map(|p| p[1]).sum::<f32>() * 0.25]
}

fn box_center(bounds: [f32; 4]) -> [f32; 2] {
    [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5]
}

fn box_contains(b: [f32; 4], at: [f32; 2]) -> bool {
    b[0] <= at[0] && at[0] <= b[2] && b[1] <= at[1] && at[1] <= b[3]
}

/// A line box's length along its writing direction and its height across it.
fn extent(b: [f32; 4], direction: [f32; 2]) -> [f32; 2] {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    if direction[0].abs() >= direction[1].abs() { [w, h] } else { [h, w] }
}

impl Node {
    fn build(text: &PageText, ids: &mut [usize], first: usize) -> Option<Box<Self>> {
        let (&id, tail) = ids.split_first()?;
        let mut bounds = text.glyphs[id].rect;
        for &id in tail {
            super::union(&mut bounds, &text.glyphs[id].rect);
        }
        let content = if ids.len() <= 12 {
            NodeContent::Leaf(first..first + ids.len())
        } else {
            let axis = usize::from(bounds[3] - bounds[1] > bounds[2] - bounds[0]);
            let mid = ids.len() / 2;
            ids.select_nth_unstable_by(mid, |a, b| center(&text.glyphs[*a])[axis].total_cmp(&center(&text.glyphs[*b])[axis]));
            let (left, right) = ids.split_at_mut(mid);
            NodeContent::Split(Self::build(text, left, first)?, Self::build(text, right, first + mid)?)
        };
        Some(Box::new(Self { bounds, content }))
    }

    fn visit(&self, at: [f32; 2], ids: &[usize], visit: &mut impl FnMut(usize)) {
        if !box_contains(self.bounds, at) {
            return;
        }
        match &self.content {
            NodeContent::Leaf(range) => ids[range.clone()].iter().copied().for_each(visit),
            NodeContent::Split(a, b) => {
                a.visit(at, ids, visit);
                b.visit(at, ids, visit);
            }
        }
    }
}

impl SelectionLayout {
    pub fn new(text: &PageText) -> Self {
        let lines = flow_lines(text);
        let mut flows: HashMap<usize, Flow> = HashMap::new();
        // Per flow: its lines, and how many of them are a running-text line long.
        let mut long: HashMap<usize, (usize, usize)> = HashMap::new();
        for line in &lines {
            let Some(glyph) = text.glyphs.get(line.glyphs.start) else { continue };
            let flow =
                flows.entry(line.flow).or_insert_with(|| Flow { direction: glyph.direction, rows: Vec::new(), runs: Vec::new(), prose: false });
            let [x, y] = flow.direction;
            let cross = dot(box_center(line.bounds), [-y, x]);
            let mut along: Vec<_> = line.glyphs.clone().map(|i| (dot(center(&text.glyphs[i]), flow.direction), i)).collect();
            along.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let [w, h] = extent(line.bounds, flow.direction);
            let counts = long.entry(line.flow).or_default();
            counts.0 += 1;
            counts.1 += usize::from(w >= PROSE_EMS * h.max(0.1));
            flow.rows.push(Row { cross, along });
            match flow.runs.last_mut() {
                Some(last) if last.end == line.glyphs.start => last.end = line.glyphs.end,
                _ => flow.runs.push(line.glyphs.clone()),
            }
        }
        for (id, flow) in &mut flows {
            flow.rows.sort_by(|a, b| a.cross.total_cmp(&b.cross));
            let (lines, long) = long.get(id).copied().unwrap_or_default();
            // A continuous column keeps its short list entries. Across interruptions,
            // require most lines to be prose so a few headers interspersed with
            // short table cells cannot take the whole column out of row selection.
            flow.prose = long >= PROSE_LINES.min(lines) && (flow.runs.len() == 1 || long > lines - long);
        }
        let mut glyphs: Vec<_> = (0..text.glyphs.len()).filter(|&i| text.glyphs[i].rect.iter().all(|v| v.is_finite())).collect();
        let tree = Node::build(text, &mut glyphs, 0);
        let grids = fragments::joined_grids(text, lines.iter().map(|line| line.glyphs.clone()));
        Self { lines, grids, glyphs, tree, flows }
    }

    /// Hit actual glyph shapes, even when rotated glyphs' bounding boxes overlap.
    pub fn inside(&self, text: &PageText, at: [f32; 2], bottom: f32) -> Option<usize> {
        let mut closest: Option<(usize, f32)> = None;
        self.tree.as_ref()?.visit(at, &self.glyphs, &mut |i| {
            let g = &text.glyphs[i];
            if g.above(bottom) && quad_contains(&g.quad, at[0], at[1]) {
                let delta = sub(center(g), at);
                let distance = dot(delta, delta);
                if closest.is_none_or(|(j, d)| distance.total_cmp(&d).then(i.cmp(&j)).is_lt()) {
                    closest = Some((i, distance));
                }
            }
        });
        closest.map(|(i, _)| i)
    }

    fn line(&self, glyph: usize) -> Option<&Line> {
        let i = self.lines.partition_point(|line| line.glyphs.end <= glyph);
        self.lines.get(i)
    }

    pub fn flow_of(&self, glyph: usize) -> Option<usize> {
        self.line(glyph).map(|line| line.flow)
    }

    /// One horizontal keyboard step can cross a note inserted between two
    /// runs of the same paragraph. Do not skip past the ends of the flow.
    pub fn skip_interruption(&self, anchor: usize, from: usize, to: usize) -> Option<usize> {
        let id = self.flow_of(anchor)?;
        let flow = self.flows.get(&id)?;
        if !flow.prose || self.flow_of(from)? != id || self.flow_of(to)? == id {
            return None;
        }
        let next = flow.runs.partition_point(|run| run.end <= to);
        if to < from { flow.runs.get(next.checked_sub(1)?).map(|r| r.end - 1) } else { flow.runs.get(next).map(|r| r.start) }
    }

    /// An excluded footer cannot be used to enter another column.
    pub fn last_above(&self, text: &PageText, flow: usize, bottom: f32) -> Option<usize> {
        let flow = self.flows.get(&flow).filter(|flow| flow.prose)?;
        flow.runs.iter().rev().find_map(|r| r.clone().rfind(|&i| text.glyphs[i].above(bottom)))
    }

    /// Anchor to the hit glyph (or nearest above the footer), including the edge of
    /// a short table cell if the pointer is over drawn padding inside its column.
    pub fn press(&self, text: &PageText, at: [f32; 2], bottom: f32) -> Option<usize> {
        let glyph = self.inside(text, at, bottom).or_else(|| text.nearest_above(at[0], at[1], bottom))?;
        Some(self.padded_cell_edge(text, glyph, at, bottom).unwrap_or(glyph))
    }

    fn grid_at(&self, glyph: usize) -> Option<&fragments::Grid> {
        let i = self.grids.partition_point(|g| g.cells[0].start <= glyph);
        self.grids.get(i.checked_sub(1)?)
    }

    // A drawn separator sometimes starts inside a column: a value in this row is
    // shorter than its neighbours above or below. Only its unambiguous in-column
    // part takes the cell's edge. The actual gutter keeps ordinary pointer hits.
    fn padded_cell_edge(&self, text: &PageText, glyph: usize, at: [f32; 2], bottom: f32) -> Option<usize> {
        if !text.glyphs[glyph].text.trim().is_empty() {
            return None;
        }
        let grid = self.grid_at(glyph)?;
        let right = grid.cells.partition_point(|cell| cell.end <= glyph);
        let col = right % grid.lanes.len();
        if col == 0 || glyph >= grid.cells.get(right)?.start || grid.cells[right].is_empty() || grid.cells[right - 1].is_empty() {
            return None;
        }
        let within = |[lo, hi]: [f32; 2]| (lo..=hi).contains(&at[0]);
        let i = match (within(grid.lanes[col - 1]), within(grid.lanes[col])) {
            (true, false) => grid.cells[right - 1].end - 1,
            (false, true) => grid.cells[right].start,
            _ => return None,
        };
        let g = &text.glyphs[i];
        (g.above(bottom) && (g.rect[1]..=g.rect[3]).contains(&at[1])).then_some(i)
    }

    /// Where a drag from glyph `anchor` reaches with the pointer at view-space point `at`, and
    /// what it selects. `active` is the flow the drag reached last (`None` at its start); the
    /// caller keeps it from move to move.
    ///
    /// Running text holds the drag: in white space beside or below its column the selection
    /// ends at the nearest glyph of the flow the drag is in, and crossing into another column
    /// takes reading order on from the anchor once the pointer is over that column's glyphs.
    /// From a table, a form or other short lines the drag selects by visual rows where reading
    /// order would not follow them, as their cells are read column by column.
    pub fn drag(&self, text: &PageText, anchor: usize, at: [f32; 2], active: Option<usize>) -> Option<(DragHit, Selected)> {
        let anchor_flow = self.flow_of(anchor)?;
        let range = |head: usize| anchor.min(head)..anchor.max(head).saturating_add(1);
        let by_rows = |head: usize| {
            self.in_grid(range(head))
                .or_else(|| self.split_column(text, anchor, head, true))
                .or_else(|| text.visual_between(anchor, head, Some(at[0])).map(Selected::Rows))
                .unwrap_or_else(|| Selected::Range(range(head)))
        };
        if !self.flows.get(&anchor_flow).is_some_and(|flow| flow.prose) {
            let glyph = self.press(text, at, f32::INFINITY)?;
            return Some((DragHit { glyph, flow: self.flow_of(glyph)? }, by_rows(glyph)));
        }
        let mut hit = self.focus(text, at, active.unwrap_or(anchor_flow))?;
        hit.glyph = self.padded_cell_edge(text, hit.glyph, at, f32::INFINITY).unwrap_or(hit.glyph);
        let selected = if self.flows.get(&hit.flow).is_some_and(|flow| flow.prose) {
            let whole = range(hit.glyph);
            self.split_column(text, anchor, hit.glyph, false).or_else(|| self.interrupted(whole.clone())).unwrap_or(Selected::Range(whole))
        } else {
            by_rows(hit.glyph)
        };
        Some((hit, selected))
    }

    // Two neighbouring lines in a column can land far apart or backwards in
    // reading order. Clip the two lines only when no third one lies between.
    fn split_column(&self, text: &PageText, anchor: usize, head: usize, by_rows: bool) -> Option<Selected> {
        let (p, q) = (self.line(anchor)?, self.line(head)?);
        if p.flow == q.flow && self.flows.get(&p.flow)?.prose {
            return None;
        }
        let (upper, lower, start, end) = if continuation(p, q) {
            (p, q, anchor, head)
        } else if continuation(q, p) {
            (q, p, head, anchor)
        } else {
            return None;
        };
        let (a, b) = (frame(upper), frame(lower));
        // A tall mark can enclose the other line vertically and reverse the
        // order of their centres. Only override reading order if both edges agree.
        if upper.glyphs.end == lower.glyphs.start || a[1] >= b[1] || a[3] >= b[3] {
            return None;
        }
        if self.lines.iter().any(|line| {
            let r = frame(line);
            r[0] < a[2].min(b[2])
                && r[2] > a[0].max(b[0])
                && r[1] + r[3] > a[1] + a[3]
                && r[1] + r[3] < b[1] + b[3]
                && text.glyphs.get(line.glyphs.clone()).is_some_and(|glyphs| glyphs.iter().any(|g| !g.text.trim().is_empty()))
        }) {
            // The ends already line up in a column. A gap inside a longer
            // intervening line need not be a crossing into another column.
            return text.visual_rows(anchor, head, None, true).map(Selected::Rows);
        }
        // One table row may have been joined while the other still has
        // separate cells. Keep both rows when the diagonal reaches a cell
        // across from the other endpoint, outside its line.
        let [x0, y0] = center(text.glyphs.get(start)?);
        let [x1, y1] = center(text.glyphs.get(end)?);
        if (x1 > upper.bounds[2] || x0 < lower.bounds[0])
            && let Some(rows) = text.visual_between(start, end, None)
            && text.cell_rows(&rows) == (2, 2)
            && rows.iter().any(|&i| {
                let r = text.glyphs[i].rect;
                (x1 > upper.bounds[2] && box_contains(r, [x1, y0])) || (x0 < lower.bounds[0] && box_contains(r, [x0, y1]))
            })
        {
            return Some(Selected::Rows(rows));
        }
        let first = start..upper.glyphs.end;
        let last = lower.glyphs.start..end + 1;
        Some(if by_rows { Selected::Rows(first.chain(last).collect()) } else { Selected::Flow(vec![first, last]) })
    }

    // Both endpoints must belong to the same grid. Crossing cells reads
    // across rows. Staying in one column clips only its first and last cells.
    fn in_grid(&self, range: Range<usize>) -> Option<Selected> {
        let grid = self.grid_at(range.start)?;
        if range.is_empty() {
            return None;
        }
        // An explicitly drawn separator between cell runs belongs to neither cell.
        let cell_of = |glyph| {
            let i = grid.cells.partition_point(|cell| cell.end <= glyph);
            grid.cells.get(i)?.contains(&glyph).then_some(i)
        };
        let (first, last) = (cell_of(range.start)?, cell_of(range.end - 1)?);
        if first == last {
            return None;
        }
        if first % grid.lanes.len() != last % grid.lanes.len() {
            return Some(Selected::Rows(range.collect()));
        }
        let column = grid.cells[first..=last].iter().step_by(grid.lanes.len()).filter(|cell| !cell.is_empty());
        Some(Selected::Flow(column.map(|cell| cell.start.max(range.start)..cell.end.min(range.end)).collect()))
    }

    /// Keep a drag or keyboard extension in one table column or uninterrupted body text.
    /// Crossing a gutter keeps the tail and head of the endpoint flows, plus everything
    /// between those flows. When they interleave, use ordinary reading order.
    pub fn interrupted(&self, range: Range<usize>) -> Option<Selected> {
        if let Some(selected) = self.in_grid(range.clone()) {
            return Some(selected);
        }
        let start = self.flow_of(range.start)?;
        let end = self.flow_of(range.end.checked_sub(1)?)?;
        let first = self.flows.get(&start)?;
        let last = self.flows.get(&end)?;
        if !first.prose || !last.prose || (first.runs.len() == 1 && last.runs.len() == 1) {
            return None;
        }
        let mut parts = Self::flow_ranges(first, range.clone());
        if start != end {
            let left = first.runs.last()?.end;
            let right = last.runs.first()?.start;
            if left > right {
                return None;
            }
            if left < right {
                parts.push(left..right);
            }
            parts.extend(Self::flow_ranges(last, range.clone()));
        }
        (parts.iter().map(Range::len).sum::<usize>() < range.len()).then_some(Selected::Flow(parts))
    }

    /// Resolve within a flow in nearby whitespace. A parallel neighbour takes focus only after
    /// the pointer moves into its glyphs. Once entered, the same rule applies on the way back.
    fn focus(&self, text: &PageText, at: [f32; 2], active: usize) -> Option<DragHit> {
        let flow = self.flows.get(&active)?;
        let near = Self::near_in_flow(flow, at);
        if let Some(glyph) = self.inside(text, at, f32::INFINITY) {
            let target = self.flow_of(glyph)?;
            if target == active || near.is_none_or(|n| self.entered(text, n, glyph, at)) {
                return Some(DragHit { glyph, flow: target });
            }
        }
        near.map(|glyph| DragHit { glyph, flow: active })
    }

    fn near_in_flow(flow: &Flow, at: [f32; 2]) -> Option<usize> {
        let [x, y] = flow.direction;
        let cross = dot(at, [-y, x]);
        let split = flow.rows.partition_point(|row| row.cross < cross);
        let start = split.saturating_sub(1);
        let end = (split + 1).min(flow.rows.len());
        let row = flow.rows[start..end].iter().min_by(|a, b| (a.cross - cross).abs().total_cmp(&(b.cross - cross).abs()))?;
        let along = dot(at, flow.direction);
        let split = row.along.partition_point(|glyph| glyph.0 < along);
        let start = split.saturating_sub(1);
        let end = (split + 1).min(row.along.len());
        row.along[start..end].iter().min_by(|a, b| (a.0 - along).abs().total_cmp(&(b.0 - along).abs()).then(a.1.cmp(&b.1))).map(|(_, i)| *i)
    }

    fn entered(&self, text: &PageText, from: usize, to: usize, at: [f32; 2]) -> bool {
        let (source, target) = (&text.glyphs[from], &text.glyphs[to]);
        let direction = source.direction;
        let delta = sub(at, center(target));
        let distance = sub(at, center(source));
        let along = dot(distance, direction);
        let cross = dot(distance, [-direction[1], direction[0]]);
        let same_direction = dot(direction, target.direction).abs() >= 0.8;
        if !same_direction {
            // A turned glyph in the gutter can overlap both columns; require a press to start
            // such a region while a drag remains close to a line in the original direction.
            let height = dot(sub(source.quad[0], source.quad[3]), [-direction[1], direction[0]]).abs();
            return cross.abs() > height;
        }
        let width = dot(sub(target.quad[1], target.quad[0]), direction).abs();
        let toward = sub(center(target), center(source));
        // Along the writing direction, stay inside the new region through small edge jitters.
        // A reflow of successive paragraphs in the perpendicular direction does not have a
        // shared column edge, so no sideways dead band is needed there.
        cross.abs() > along.abs() || dot(delta, direction) * dot(toward, direction).signum() >= -width * 0.3
    }

    /// Reading-order glyph ranges in the anchor's flow. Other regions may occur between
    /// these ranges in the PDF, for example margin notes between successive lines.
    fn flow_ranges(flow: &Flow, range: Range<usize>) -> Vec<Range<usize>> {
        let start = flow.runs.partition_point(|piece| piece.end <= range.start);
        flow.runs[start..]
            .iter()
            .take_while(|piece| piece.start < range.end)
            .map(|piece| range.start.max(piece.start)..range.end.min(piece.end))
            .collect()
    }
}

impl PageText {
    /// Native glyph quads in glyph order, coalescing adjacent glyphs that share their long edges.
    /// A break in geometry or in the selected glyph sequence always starts a separate quad.
    pub(super) fn selection_quads(&self, selected: impl IntoIterator<Item = usize>) -> Vec<TextQuad> {
        let mut result = Vec::new();
        let mut run: Option<(usize, TextQuad)> = None;
        for i in selected {
            let Some(glyph) = self.glyphs.get(i) else { continue };
            let quad = glyph.quad;
            if !quad.iter().flatten().all(|v| v.is_finite()) {
                continue;
            }
            if let Some((last, span)) = &mut run
                && last.checked_add(1) == Some(i)
                && self.line_of.get(*last) == self.line_of.get(i)
                && extend(span, quad)
            {
                *last = i;
            } else if let Some((_, previous)) = run.replace((i, quad)) {
                result.push(previous);
            }
        }
        result.extend(run.map(|(_, quad)| quad));
        result
    }
}

fn extend(span: &mut TextQuad, next: TextQuad) -> bool {
    let writing = sub(span[1], span[0]);
    let length = dot(writing, writing).sqrt();
    if length <= f32::EPSILON {
        return false;
    }
    let along = writing.map(|v| v / length);
    let across = [-along[1], along[0]];
    let height = dot(sub(span[0], span[3]), across).abs();
    // Never cut a corner off a raised or lowered glyph when coalescing highlight quads.
    let slack = f32::EPSILON * height;
    let forwards = dot(sub(next[1], next[0]), along);
    let gap = dot(sub(next[0], span[1]), along).max(dot(sub(span[0], next[1]), along));
    if forwards <= 0.0
        || gap > height * 0.8
        || [sub(next[0], span[1]), sub(next[1], span[1]), sub(next[2], span[2]), sub(next[3], span[2])]
            .into_iter()
            .any(|d| dot(d, across).abs() > slack)
    {
        return false;
    }
    // With different shears the farther bottom corner can belong to the shorter glyph.
    let right = dot(sub(next[1], span[1]), along);
    let left = dot(sub(next[0], span[0]), along);
    if (right > 0.0) != (dot(sub(next[2], span[2]), along) > 0.0) || (left < 0.0) != (dot(sub(next[3], span[3]), along) < 0.0) {
        return false;
    }
    if right > 0.0 {
        span[1] = next[1];
        span[2] = next[2];
    }
    if left < 0.0 {
        span[0] = next[0];
        span[3] = next[3];
    }
    true
}

struct Line {
    glyphs: Range<usize>,
    bounds: [f32; 4],
    direction: [f32; 2],
    flow: usize,
}

// Keep the native line order. Link a continuation past a note only when the
// intervening text is outside the strip common to the two lines.
fn flow_lines(text: &PageText) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for (index, glyph) in text.glyphs.iter().enumerate() {
        if index == 0 || text.line_of.get(index - 1) != text.line_of.get(index) {
            lines.push(Line { glyphs: index..index + 1, bounds: glyph.rect, direction: glyph.direction, flow: lines.len() });
        } else if let Some(line) = lines.last_mut() {
            line.glyphs.end = index + 1;
            union(&mut line.bounds, &glyph.rect);
        }
    }
    // A dropped initial can cover several baselines. Measure the row across
    // the rest of its text, retaining the initial for hits, copy and markup.
    for line in &mut lines {
        let run = &text.glyphs[line.glyphs.clone()];
        let axis = usize::from(line.direction[0].abs() >= line.direction[1].abs());
        let height = |r: [f32; 4]| r[axis + 2] - r[axis];
        if let [initial, next, rest @ ..] = run
            && height(initial.rect) >= 2. * height(next.rect)
        {
            let mut body = next.rect;
            for g in rest {
                union(&mut body, &g.rect);
            }
            if height(body) > 0.
                && height(initial.rect) >= 2. * height(body)
                && initial.rect[axis] <= body[axis]
                && initial.rect[axis + 2] >= body[axis + 2]
            {
                line.bounds[axis] = body[axis];
                line.bounds[axis + 2] = body[axis + 2];
            }
        }
    }
    const NEARBY_LINES: usize = 24;
    for i in 1..lines.len() {
        let next = &lines[i];
        let earlier = &lines[..i];
        let prev = (i.saturating_sub(NEARBY_LINES)..i).rev().find(|&j| {
            let previous = &earlier[j];
            if !continuation(previous, next) {
                return false;
            }
            if j + 1 == i {
                return true;
            }
            let a = frame(previous);
            let b = frame(next);
            (a[2] - a[0]).max(b[2] - b[0]) >= PROSE_EMS * (a[3] - a[1]).max(b[3] - b[1])
                && earlier[j + 1..].iter().all(|other| {
                    // A flow can only continue from its last line. A shared
                    // heading must not connect the tops of adjacent columns.
                    if other.flow == previous.flow {
                        return false;
                    }
                    let parallel = dot(next.direction, other.direction).abs() > 0.9;
                    let mid = box_center(other.bounds);
                    let [x, y] = next.direction;
                    let along = if x.abs() >= y.abs() { mid[0] * x.signum() } else { mid[1] * y.signum() };
                    !parallel || along < a[0].max(b[0]) || along > a[2].min(b[2])
                })
        });
        if let Some(j) = prev {
            lines[i].flow = lines[j].flow;
        }
    }
    resume_columns(&mut lines);
    lines
}

/// A band across two columns can follow one column and lead into the other.
/// Link the two pairs only where the same gutter resumes below the insert.
/// This leaves the text layer in reading order and the insert selectable.
fn resume_columns(lines: &mut [Line]) {
    use super::xycut::{BAND_GAP, GUTTER, HEADING_SPACE};
    let height = |r: [f32; 4]| (r[3] - r[1]).max(0.1);
    let runs = lines.chunk_by(|a, b| {
        let (p, q) = (frame(a), frame(b));
        a.flow == b.flow && q[1] - p[3] < BAND_GAP * height(p).min(height(q))
    });
    let mut start = 0;
    let mut blocks = Vec::new();
    for run in runs {
        let end = start + run.len();
        let mut bounds = frame(&run[0]);
        for line in &run[1..] {
            union(&mut bounds, &frame(line));
        }
        blocks.push((start..end, bounds));
        start = end;
    }
    for group in blocks.windows(5) {
        let [(left, a), (right, b), (insert, q), (next_left, c), (next_right, d)] = group else { continue };
        let h = height(frame(&lines[left.start]));
        let parallel = |r: &Range<usize>| r.len() >= PROSE_LINES && dot(lines[r.start].direction, lines[insert.start].direction) > 0.9;
        if ![left, right, next_left, next_right].into_iter().all(parallel) {
            continue;
        }
        let (lo, hi) = (a[2].max(c[2]), b[0].min(d[0]));
        let above = q[1] - a[3].max(b[3]);
        let below = c[1].min(d[1]) - q[3];
        let aligned = |p: &[f32; 4], r: &[f32; 4]| (p[0] - r[0]).abs() < GUTTER * h && (p[2] - r[2]).abs() < GUTTER * h;
        let beside = |p: &[f32; 4], r: &[f32; 4]| p[1].max(r[1]) < p[3].min(r[3]) && (p[2] - p[0]).min(r[2] - r[0]) >= PROSE_EMS * h;
        if !beside(a, b)
            || !beside(c, d)
            || hi - lo < GUTTER * h
            || q[0] >= lo
            || q[2] <= hi
            || !aligned(a, c)
            || !aligned(b, d)
            || above.min(below) < BAND_GAP * h
            || above >= HEADING_SPACE * below
        {
            continue;
        }
        let (l, r) = (lines[left.start].flow, lines[right.start].flow);
        for (range, flow) in [(insert, insert.start), (next_left, l), (next_right, r)] {
            for line in &mut lines[range.clone()] {
                line.flow = flow;
            }
        }
    }
}

/// Project a line's bounds on its nearest writing axis and on the next-line axis.
fn frame(line: &Line) -> [f32; 4] {
    let [x, y] = line.direction;
    let [x0, y0, x1, y1] = line.bounds;
    if x.abs() >= y.abs() {
        if x >= 0.0 { line.bounds } else { [-x1, -y1, -x0, -y0] }
    } else if y >= 0.0 {
        [y0, -x1, y1, -x0]
    } else {
        [-y1, x0, -y0, x1]
    }
}

/// Same lane, in writing order, allowing a paragraph break.
fn continuation(previous: &Line, next: &Line) -> bool {
    let dot = previous.direction[0] * next.direction[0] + previous.direction[1] * next.direction[1];
    if dot < 0.9 {
        return false;
    }
    let a = frame(previous);
    let b = frame(next);
    let h = (a[3] - a[1]).max(b[3] - b[1]).max(0.1);
    let narrow = (a[2] - a[0]).min(b[2] - b[0]);
    let overlap = a[2].min(b[2]) - a[0].max(b[0]);
    let gutter = b[1] - a[3];
    let aligned = (b[0] - a[0]).abs() <= 2.0 * h || (b[2] - a[2]).abs() <= 2.0 * h;
    b[1] + b[3] > a[1] + a[3] && (-0.65 * h..5.0 * h).contains(&gutter) && overlap > narrow * 0.35 && aligned
}
