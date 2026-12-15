//! Spatial queries and native glyph geometry for pointer selection.

use super::{PageLayout, PageText, RegionKind, TextGlyph, quad_contains};
use std::collections::{HashMap, HashSet};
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
    /// The anchor's reading flow only, in pieces: other text is read between them (a margin
    /// note between two of a column's lines).
    Flow(Vec<Range<usize>>),
    /// Visual rows, as a drag across a table's cells takes them ([`PageText::visual_between`]).
    Rows(Vec<usize>),
    /// Cells in their structure order. Each cell can have several native glyph runs.
    Table(Vec<SelectedTableRow>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedTableRow {
    /// Each selected cell's first grid column and its glyph runs.
    cells: Vec<(usize, Vec<Range<usize>>)>,
    trailing_fields: usize,
}

impl Selected {
    /// Apply the user's footer margin to the original indices, including disjoint table cells.
    pub fn retain_above(&mut self, text: &PageText, bottom: f32) {
        let keep = |i: usize| text.glyphs.get(i).is_some_and(|g| g.above(bottom));
        let clip = |parts: &mut Vec<Range<usize>>| {
            let mut kept = Vec::<Range<usize>>::new();
            for run in parts.drain(..) {
                // Adjacent runs can be separate native lines in the same cell.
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
            Self::Table(rows) => {
                let has_text = |row: &SelectedTableRow| row.cells.iter().any(|(_, runs)| !runs.is_empty());
                rows.retain_mut(|row| {
                    let blank = !has_text(row);
                    for (i, (_, runs)) in row.cells.iter_mut().rev().enumerate() {
                        if i == 0 && row.trailing_fields > 0 && runs.iter().cloned().flatten().any(|g| !keep(g)) {
                            row.trailing_fields = 0;
                        }
                        clip(runs);
                    }
                    blank || has_text(row)
                });
                // Keep structural blanks only between the surviving endpoints.
                rows.truncate(rows.iter().rposition(has_text).map_or(0, |i| i + 1));
                rows.drain(..rows.iter().position(has_text).unwrap_or(0));
            }
        }
    }

    /// The selected glyphs, in copy order.
    pub fn glyphs(&self) -> Vec<usize> {
        match self {
            Self::Range(range) => range.clone().collect(),
            Self::Flow(parts) => parts.iter().cloned().flatten().collect(),
            Self::Rows(glyphs) => glyphs.clone(),
            Self::Table(rows) => rows.iter().flat_map(|row| row.cells.iter().flat_map(|(_, runs)| runs.iter().cloned().flatten())).collect(),
        }
    }

    /// The same glyphs as oriented pieces of ink for painting and PDF markup.
    pub fn quads(&self, text: &PageText) -> Vec<TextQuad> {
        match self {
            Self::Range(range) => text.selection_quads(range.clone()),
            Self::Flow(parts) => text.selection_quads(parts.iter().cloned().flatten()),
            Self::Rows(glyphs) => text.selection_quads(glyphs.iter().copied()),
            Self::Table(_) => {
                let mut glyphs = self.glyphs();
                glyphs.sort_unstable();
                text.selection_quads(glyphs)
            }
        }
    }

    /// The text Copy gives for the selection: rows with their cells tab-separated. A merged cell is followed by an
    /// empty field for each further column it covers, and a row continuing below a merged cell starts at its column,
    /// so a pasted table keeps its columns.
    pub fn text(&self, text: &PageText) -> String {
        match self {
            Self::Range(range) => text.text_of(range.clone()),
            Self::Flow(parts) => text.text_for_glyphs(parts.iter().cloned().flatten(), f32::INFINITY),
            Self::Rows(glyphs) => text.column_text(glyphs),
            Self::Table(rows) => rows
                .iter()
                .map(|row| {
                    let mut line = String::new();
                    // All rows of a multi-row paste share the same column origin.
                    let mut column = if rows.len() == 1 { row.cells.first().map_or(0, |(c, _)| *c) } else { 0 };
                    for (k, (at, runs)) in row.cells.iter().enumerate() {
                        let fields = at.saturating_sub(column) + usize::from(k > 0 && *at <= column);
                        line.extend(std::iter::repeat_n('\t', fields));
                        line.push_str(&runs.iter().cloned().map(|part| text.text_of(part)).collect::<Vec<_>>().join(" "));
                        column = *at;
                    }
                    line.extend(std::iter::repeat_n('\t', row.trailing_fields));
                    line
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

/// A page's immutable hit-test index, built with its text layer.
pub struct SelectionLayout {
    graph: PageLayout,
    glyphs: Vec<usize>,
    tree: Option<Box<Node>>,
    flows: HashMap<usize, Flow>,
    joined_clusters: Vec<Range<usize>>,
    cells: Vec<CellRun>,
}

struct CellRun {
    glyphs: Range<usize>,
    table: usize,
    row: usize,
    cell: usize,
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
    pub fn preserves_native_tables(&self, text: &PageText, native: &Self, original: &PageText) -> bool {
        self.graph.preserves_native_tables(text, &native.graph, original)
    }

    /// Whether a layout model could change how the page `text` of this index reads ([`PageLayout::needs_layout_evidence`]).
    pub fn needs_layout_evidence(&self, text: &PageText) -> bool {
        self.graph.needs_layout_evidence(text)
    }

    pub fn new(text: &PageText) -> Self {
        Self::from_graph(text, text.layout_graph())
    }

    /// Build a hit index for a page's already reconstructed graph.
    pub fn from_graph(text: &PageText, graph: PageLayout) -> Self {
        let mut flows: HashMap<usize, Flow> = HashMap::new();
        // Per flow: its lines, and how many of them are a running-text line long.
        let mut long: HashMap<usize, (usize, usize)> = HashMap::new();
        for line in graph.lines() {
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
        let tabular: HashSet<usize> = graph
            .lines()
            .iter()
            .filter(|line| matches!(graph.regions().get(line.region).map(|r| r.kind), Some(RegionKind::Table | RegionKind::Contents)))
            .map(|line| line.flow)
            .collect();
        for (id, flow) in &mut flows {
            flow.rows.sort_by(|a, b| a.cross.total_cmp(&b.cross));
            let (lines, long) = long.get(id).copied().unwrap_or_default();
            flow.prose = long >= PROSE_LINES.min(lines) && long > 0 && !tabular.contains(id);
        }
        let mut glyphs: Vec<_> = (0..text.glyphs.len()).filter(|&i| text.glyphs[i].rect.iter().all(|v| v.is_finite())).collect();
        let tree = Node::build(text, &mut glyphs, 0);
        let mut joined_clusters: Vec<Range<usize>> = Vec::new();
        for cluster in text.text_clusters().into_iter().map(|cluster| cluster.glyphs).filter(|glyphs| glyphs.len() > 1) {
            match joined_clusters.last_mut() {
                Some(previous) if cluster.start < previous.end => previous.end = previous.end.max(cluster.end),
                _ => joined_clusters.push(cluster),
            }
        }
        let mut cells = Vec::new();
        for (table, body) in graph.tables().iter().enumerate() {
            let first = cells.len();
            for (row, body) in body.rows.iter().enumerate() {
                for (cell, body) in body.cells.iter().enumerate() {
                    cells.extend(body.glyphs.iter().cloned().map(|glyphs| CellRun { glyphs, table, row, cell }));
                }
            }
            // Malformed tags may put parts of a grapheme in different cells. Keep
            // the table region and use its visual rows for selection in that case.
            if !joined_clusters.is_empty()
                && cells[first..].iter().any(|run| {
                    [run.glyphs.start, run.glyphs.end].into_iter().any(|boundary| {
                        let i = joined_clusters.partition_point(|cluster| cluster.end <= boundary);
                        joined_clusters.get(i).is_some_and(|cluster| cluster.start < boundary && boundary < cluster.end)
                    })
                })
            {
                cells.truncate(first);
            }
        }
        cells.sort_unstable_by_key(|run| run.glyphs.start);
        Self { graph, glyphs, tree, flows, joined_clusters, cells }
    }

    /// Keep a glyph range's endpoints on whole grapheme clusters.
    pub fn whole_clusters(&self, range: Range<usize>) -> Range<usize> {
        if range.is_empty() {
            return range;
        }
        let start = self.cluster_at(range.start).map_or(range.start, |cluster| cluster.start);
        let end = self.cluster_at(range.end - 1).map_or(range.end, |cluster| cluster.end);
        start..end
    }

    fn cluster_at(&self, glyph: usize) -> Option<&Range<usize>> {
        let next = self.joined_clusters.partition_point(|cluster| cluster.end <= glyph);
        self.joined_clusters.get(next).filter(|cluster| cluster.contains(&glyph))
    }

    /// Resolve sorted visual-row glyphs to include every touched grapheme.
    pub fn whole_cluster_rows(&self, mut glyphs: Vec<usize>) -> Selected {
        if self.joined_clusters.is_empty() || glyphs.is_empty() {
            return Selected::Rows(glyphs);
        }
        let mut extra = Vec::new();
        let first = self.joined_clusters.partition_point(|cluster| cluster.end <= glyphs[0]);
        let last = *glyphs.last().unwrap_or(&glyphs[0]);
        for cluster in self.joined_clusters[first..].iter().take_while(|cluster| cluster.start <= last) {
            let at = glyphs.partition_point(|&glyph| glyph < cluster.start);
            if glyphs.get(at).is_some_and(|glyph| cluster.contains(glyph))
                && glyphs.get(at..at + cluster.len()).is_none_or(|present| !present.iter().copied().eq(cluster.clone()))
            {
                extra.extend(cluster.clone());
            }
        }
        if !extra.is_empty() {
            glyphs.extend(extra);
            glyphs.sort_unstable();
            glyphs.dedup();
        }
        Selected::Rows(glyphs)
    }

    /// Hit actual glyph shapes, even when rotated glyphs' bounding boxes overlap.
    pub fn inside(&self, text: &PageText, at: [f32; 2]) -> Option<usize> {
        let mut closest: Option<(usize, f32)> = None;
        self.tree.as_ref()?.visit(at, &self.glyphs, &mut |i| {
            let g = &text.glyphs[i];
            if quad_contains(&g.quad, at[0], at[1]) {
                let delta = sub(center(g), at);
                let distance = dot(delta, delta);
                if closest.is_none_or(|(j, d)| distance.total_cmp(&d).then(i.cmp(&j)).is_lt()) {
                    closest = Some((i, distance));
                }
            }
        });
        closest.map(|(i, _)| i)
    }

    pub fn flow_of(&self, glyph: usize) -> Option<usize> {
        self.graph.flow_of(glyph)
    }

    pub fn table_line_starts(&self) -> Vec<usize> {
        self.graph.table_line_starts()
    }

    pub fn is_table_at(&self, glyph: usize) -> bool {
        self.graph.is_table_at(glyph)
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

    /// The glyph a press at a view-space point anchors a selection on: the one under it, else
    /// the nearest one ([`PageText::nearest`]).
    pub fn press(&self, text: &PageText, at: [f32; 2]) -> Option<usize> {
        self.inside(text, at).or_else(|| text.nearest(at[0], at[1]))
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
        let range = |head: usize| self.whole_clusters(anchor.min(head)..anchor.max(head).saturating_add(1));
        let anchor_table = self.graph.table_region(anchor);
        let by_rows = |head: usize| {
            let head_table = self.graph.table_region(head);
            if let Some(cells) = self.table_cells(anchor, head) {
                return cells;
            }
            if let Some(region) = anchor_table.filter(|&region| head_table == Some(region)) {
                return self.whole_cluster_rows(self.table_selection(text, region, anchor, head));
            }
            if anchor_table.is_some() || head_table.is_some() {
                // Incomplete native tables can leave one of their cells outside the
                // inferred region. A drag along that baseline can still enter the row.
                let a = &text.glyphs[anchor];
                let b = &text.glyphs[head];
                let same_baseline = (center(a)[1] - center(b)[1]).abs() <= 0.5 * (a.rect[3] - a.rect[1]).min(b.rect[3] - b.rect[1]);
                if !same_baseline || anchor_table.is_some() && head_table.is_some() {
                    return Selected::Range(range(head));
                }
            }
            text.visual_between(anchor, head, Some(at[0])).map_or_else(|| Selected::Range(range(head)), |rows| self.whole_cluster_rows(rows))
        };
        if !self.flows.get(&anchor_flow).is_some_and(|flow| flow.prose) {
            let glyph = self.press(text, at)?;
            return Some((DragHit { glyph, flow: self.flow_of(glyph)? }, by_rows(glyph)));
        }
        let hit = self.focus(text, at, active.unwrap_or(anchor_flow))?;
        if hit.flow == anchor_flow {
            let whole = range(hit.glyph);
            let parts = self.flow_ranges(hit.flow, whole.clone());
            let selected = if parts.as_slice() == [whole.clone()] { Selected::Range(whole) } else { Selected::Flow(parts) };
            return Some((hit, selected));
        }
        // Across flows, preserve reading order unless the endpoint belongs to the same physical table row.
        let prose = self.flows.get(&hit.flow).is_some_and(|flow| flow.prose);
        Some((hit, if prose { Selected::Range(range(hit.glyph)) } else { by_rows(hit.glyph) }))
    }

    fn cell_at(&self, glyph: usize) -> Option<&CellRun> {
        let next = self.cells.partition_point(|run| run.glyphs.end <= glyph);
        self.cells.get(next).filter(|run| run.glyphs.contains(&glyph))
    }

    /// Resolve two inclusive endpoints in the same table, including word-snapped drags.
    pub fn table_cells(&self, anchor: usize, head: usize) -> Option<Selected> {
        let a = self.cell_at(anchor)?;
        let b = self.cell_at(head)?;
        if a.table != b.table {
            return None;
        }
        let (start, end) = if (a.row, a.cell, anchor) <= (b.row, b.cell, head) { (anchor, head) } else { (head, anchor) };
        let (first, last) = (self.cell_at(start)?, self.cell_at(end)?);
        let rows = &self.graph.tables()[a.table].rows;
        let mut selected = Vec::new();
        let endpoints = self.whole_clusters(start.min(end)..start.max(end) + 1);
        // An endpoint can be shared by multiple Unicode graphemes painted by one glyph.
        // The global glyph order need not match the structural order of the cells.
        let cluster_start = self.cluster_at(start).map_or(start, |cluster| cluster.start);
        let cluster_end = self.cluster_at(end).map_or(end + 1, |cluster| cluster.end);
        if first.row == last.row && first.cell == last.cell {
            let cell = &rows[first.row].cells[first.cell];
            let runs: Vec<_> = cell
                .glyphs
                .iter()
                .filter_map(|run| {
                    let span = run.start.max(endpoints.start)..run.end.min(endpoints.end);
                    (!span.is_empty()).then_some(span)
                })
                .collect();
            let trailing_fields = if runs == cell.glyphs { cell.column_span - 1 } else { 0 };
            return Some(Selected::Table(vec![SelectedTableRow { cells: vec![(cell.column, runs)], trailing_fields }]));
        }
        for (row, body) in rows.iter().enumerate().take(last.row + 1).skip(first.row) {
            let from = if row == first.row { first.cell } else { 0 };
            let to = if row == last.row { last.cell + 1 } else { body.cells.len() };
            let mut cells = Vec::new();
            for (cell, body) in body.cells.iter().enumerate().take(to).skip(from) {
                let runs = body
                    .glyphs
                    .iter()
                    .filter_map(|run| {
                        let mut span = run.clone();
                        if (row, cell) == (first.row, first.cell) {
                            span.start = span.start.max(cluster_start);
                        }
                        if (row, cell) == (last.row, last.cell) {
                            span.end = span.end.min(cluster_end);
                        }
                        (!span.is_empty()).then_some(span)
                    })
                    .collect();
                cells.push((body.column, runs));
            }
            let trailing_fields = if row == last.row {
                let cell = &body.cells[last.cell];
                if cells.last().is_some_and(|(_, runs)| *runs == cell.glyphs) { cell.column_span - 1 } else { 0 }
            } else {
                self.graph.tables()[a.table].columns.saturating_sub(cells.last().map_or(1, |(column, _)| column + 1))
            };
            selected.push(SelectedTableRow { cells, trailing_fields });
        }
        Some(Selected::Table(selected))
    }

    fn table_selection(&self, text: &PageText, region: usize, anchor: usize, head: usize) -> Vec<usize> {
        let range = anchor.min(head)..=anchor.max(head);
        let (a, b) = (&text.glyphs[anchor], &text.glyphs[head]);
        if self.graph.row_of(anchor) == self.graph.row_of(head) || a.direction[0] < 0.9 || b.direction[0] < 0.9 {
            return range.collect();
        }
        let [ax, ay] = center(a);
        let [bx, by] = center(b);
        let same_row = (ay - by).abs() <= 0.5 * (a.rect[3] - a.rect[1]).min(b.rect[3] - b.rect[1]);
        let (upper, lower) = if (same_row && ax > bx) || (!same_row && ay > by) { (b, a) } else { (a, b) };
        let [x0, top, _, top_end] = upper.rect;
        let [_, bottom_start, x1, bottom] = lower.rect;
        self.graph
            .region_lines(region)
            .iter()
            .flat_map(|line| line.glyphs.clone())
            .filter(|&i| {
                let [x, y] = center(&text.glyphs[i]);
                (top..=bottom).contains(&y) && (y > top_end || x >= x0) && (y < bottom_start || x <= x1)
            })
            .collect()
    }

    /// Resolve within a flow in nearby whitespace. A parallel neighbour takes focus only after
    /// the pointer moves into its glyphs. Once entered, the same rule applies on the way back.
    pub fn focus(&self, text: &PageText, at: [f32; 2], active: usize) -> Option<DragHit> {
        let flow = self.flows.get(&active)?;
        let near = Self::near_in_flow(flow, at);
        if let Some(glyph) = self.inside(text, at) {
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
    pub fn flow_ranges(&self, flow: usize, range: Range<usize>) -> Vec<Range<usize>> {
        let Some(flow) = self.flows.get(&flow) else { return vec![range] };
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
    pub fn selection_quads(&self, selected: impl IntoIterator<Item = usize>) -> Vec<TextQuad> {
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
