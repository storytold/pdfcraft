//! Spatial queries and native glyph geometry for pointer selection.

use super::{PageLayout, PageText, RegionKind, TextGlyph, quad_contains};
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
    /// The anchor's reading flow only, in pieces: other text is read between them (a margin
    /// note between two of a column's lines).
    Flow(Vec<Range<usize>>),
    /// Visual rows, as a drag across a table's cells takes them ([`PageText::visual_between`]).
    Rows(Vec<usize>),
}

impl Selected {
    /// The selected glyphs, in copy order.
    pub fn glyphs(&self) -> Vec<usize> {
        match self {
            Self::Range(range) => range.clone().collect(),
            Self::Flow(parts) => parts.iter().cloned().flatten().collect(),
            Self::Rows(glyphs) => glyphs.clone(),
        }
    }

    /// The text Copy gives for the selection: rows with their cells tab-separated.
    pub fn text(&self, text: &PageText) -> String {
        match self {
            Self::Range(range) => text.text_of(range.clone()),
            Self::Flow(parts) => parts.iter().cloned().map(|part| text.text_of(part)).collect::<Vec<_>>().join("\n"),
            Self::Rows(glyphs) => text.column_text(glyphs),
        }
    }
}

/// A page's immutable hit-test index, built with its text layer.
pub struct SelectionLayout {
    graph: PageLayout,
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
        let tabular: Vec<usize> = graph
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
        Self { graph, glyphs, tree, flows }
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

    pub fn is_table_at(&self, glyph: usize) -> bool {
        self.graph.is_table_at(glyph)
    }

    /// The glyphs of the table `glyph` is in, if the graph knows one there ([`PageLayout::table_glyphs`]).
    pub fn table_glyphs(&self, glyph: usize) -> Option<Range<usize>> {
        self.graph.table_glyphs(glyph)
    }

    /// The text Copy gives for `selected` ([`Selected::text`]), with the cells of the tables the graph knows: rows
    /// tab-separate them however narrow the gap between two cells is. Rows elsewhere (a model's table whose cells are
    /// not known) are parted by their geometry alone.
    pub fn text(&self, text: &PageText, selected: &Selected) -> String {
        match selected {
            Selected::Rows(glyphs) => text.cell_text(glyphs, |i| self.graph.cell_of(i)),
            _ => selected.text(text),
        }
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
        let range = |head: usize| anchor.min(head)..anchor.max(head).saturating_add(1);
        // In a table, reading order is row by row and its glyphs are still rows: Copy tab-separates their cells.
        let table = self.table_glyphs(anchor);
        let by_rows = |head: usize| {
            let rows = match &table {
                Some(glyphs) => text.table_rows(anchor, head, Some(at[0]), glyphs.clone()),
                None => text.visual_between(anchor, head, Some(at[0])),
            };
            rows.map_or_else(|| if table.is_some() { Selected::Rows(range(head).collect()) } else { Selected::Range(range(head)) }, Selected::Rows)
        };
        if !self.flows.get(&anchor_flow).is_some_and(|flow| flow.prose) {
            let glyph = self.press(text, at)?;
            let flow = self.flow_of(glyph)?;
            // From a table out into running text beside it, reading order carries on into the text, as from running
            // text into another column: rows would read each of the text's lines beside a row of the table.
            let into_prose = table.as_ref().is_some_and(|t| !t.contains(&glyph)) && self.flows.get(&flow).is_some_and(|f| f.prose);
            let selected = if into_prose { Selected::Range(range(glyph)) } else { by_rows(glyph) };
            return Some((DragHit { glyph, flow }, selected));
        }
        let hit = self.focus(text, at, active.unwrap_or(anchor_flow))?;
        if hit.flow == anchor_flow {
            let whole = range(hit.glyph);
            let parts = self.flow_ranges(hit.flow, whole.clone());
            let selected = if parts.as_slice() == [whole.clone()] { Selected::Range(whole) } else { Selected::Flow(parts) };
            return Some((hit, selected));
        }
        // Into another flow: on through reading order into running text, by rows into a table.
        let prose = self.flows.get(&hit.flow).is_some_and(|flow| flow.prose);
        Some((hit, if prose { Selected::Range(range(hit.glyph)) } else { by_rows(hit.glyph) }))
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
    let slack = 0.08 * height;
    let forwards = dot(sub(next[1], next[0]), along);
    let gap = dot(sub(next[0], span[1]), along).max(dot(sub(span[0], next[1]), along));
    let offsets = [sub(next[0], span[1]), sub(next[1], span[1]), sub(next[2], span[2]), sub(next[3], span[2])].map(|d| dot(d, across).abs());
    if forwards <= 0.0 || gap > height * 0.8 || offsets.iter().any(|&d| d > slack) {
        return false;
    }
    // How far each side edge leans along the writing: a glyph sheared unlike the span can't take over its edge.
    let lean = |q: &TextQuad, a: usize, b: usize| dot(sub(q[b], q[a]), along);
    let same_shear =
        (lean(span, 1, 2) - lean(&next, 1, 2)).abs() <= ALIGNED * height && (lean(span, 0, 3) - lean(&next, 0, 3)).abs() <= ALIGNED * height;
    if same_shear && offsets.iter().all(|&d| d <= ALIGNED * height) {
        // One baseline and one height: the span's edges run on through the glyph, slanted with it if it is sheared.
        if dot(sub(next[1], span[1]), along) > 0.0 {
            span[1] = next[1];
            span[2] = next[2];
        }
        if dot(sub(next[0], span[0]), along) < 0.0 {
            span[0] = next[0];
            span[3] = next[3];
        }
        return true;
    }
    // A glyph a little above or below the span: the span becomes the box, along the writing and across it, that holds
    // both, so no corner of either is left out.
    let origin = span[0];
    let (mut a0, mut a1, mut c0, mut c1) = (f32::INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::NEG_INFINITY);
    for p in span.iter().chain(&next) {
        let d = sub(*p, origin);
        let (a, c) = (dot(d, along), dot(d, across));
        (a0, a1, c0, c1) = (a0.min(a), a1.max(a), c0.min(c), c1.max(c));
    }
    // The span's first corner is on its top edge, on whichever side of the writing that lies.
    let (top, bottom) = if dot(sub(span[3], span[0]), across) >= 0.0 { (c0, c1) } else { (c1, c0) };
    let at = |a: f32, c: f32| [origin[0] + along[0] * a + across[0] * c, origin[1] + along[1] * a + across[1] * c];
    *span = [at(a0, top), at(a1, top), at(a1, bottom), at(a0, bottom)];
    true
}

/// How far, as a fraction of the span's height, a glyph's top and bottom may lie from the span's and still be on its
/// edges (rounding).
const ALIGNED: f32 = 1e-3;
