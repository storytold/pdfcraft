//! Page-local hierarchy over the native reading order. IDs are indexes into one
//! immutable snapshot. The legacy glyph order remains the serialization order.

use std::{cmp::Ordering, collections::BTreeMap, ops::Range};

use unicode_segmentation::UnicodeSegmentation;

use super::{PageText, TextGlyph, layout::union, structure::Tag};

/// A region with one reading flow. A paragraph can cross a visual line break.
#[derive(Clone, Debug)]
pub struct LayoutRegion {
    pub bounds: [f32; 4],
    pub paragraphs: Range<usize>,
    pub kind: RegionKind,
    pub flow: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RegionKind {
    #[default]
    Text,
    Title,
    Heading,
    List,
    Contents,
    Table,
    Caption,
    Footnote,
    Header,
    Footer,
    Formula,
}

#[derive(Clone, Debug)]
pub struct LayoutParagraph {
    pub lines: Range<usize>,
    pub region: usize,
}

#[derive(Clone, Debug)]
pub struct LayoutLine {
    pub glyphs: Range<usize>,
    pub bounds: [f32; 4],
    pub paragraph: usize,
    pub region: usize,
    pub flow: usize,
    /// Writing direction in view space, which can differ from Unicode bidi order.
    pub direction: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct LayoutTable {
    pub region: usize,
    pub rows: Vec<LayoutTableRow>,
    pub columns: usize,
    pub(super) ordered_cells: bool,
}

#[derive(Clone, Debug)]
pub struct LayoutTableRow {
    pub lines: Vec<usize>,
    pub cells: Vec<LayoutCell>,
}

#[derive(Clone, Debug)]
pub struct LayoutCell {
    pub column: usize,
    pub column_span: usize,
    pub row_span: usize,
    pub header: bool,
    pub glyphs: Vec<Range<usize>>,
}

/// Logical byte offsets refer to [PageText::plain_text]. One glyph can cover
/// several clusters and a cluster may cover more than one glyph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextCluster {
    pub bytes: Range<usize>,
    pub glyphs: Range<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct PageLayout {
    regions: Vec<LayoutRegion>,
    paragraphs: Vec<LayoutParagraph>,
    lines: Vec<LayoutLine>,
    tables: Vec<LayoutTable>,
}

/// The region a layout model puts a native line in ([`PageText::layout_graph_with_vision`]): which one, of what kind,
/// and whether it is body text, which runs on into the lines no region holds and into other body regions (a model
/// parts one paragraph into several boxes as often as not).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Zone {
    pub(super) id: usize,
    pub(super) kind: RegionKind,
    pub(super) body: bool,
}

/// A gap between two glyphs of a line this many line heights wide could be a gutter or a cell boundary (`cells` parts
/// cells at 1.8): layout evidence may read the two sides apart.
pub(super) const CELL_GAP_HEIGHTS: f32 = 1.8;

/// Whether two consecutive lines may share a region: the same zone, body text beside body text or no zone, or no
/// zone on either.
fn same_zone(a: Option<Zone>, b: Option<Zone>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.id == b.id || (a.body && b.body),
        (Some(z), None) | (None, Some(z)) => z.body,
        (None, None) => true,
    }
}

impl PageText {
    /// Build once when accepting a page text snapshot, or on demand outside interaction.
    pub fn layout_graph(&self) -> PageLayout {
        PageLayout::build(self, PageLayout::native_lines(self), &[], &[])
    }

    /// Native glyph spans of the logical graphemes, in serialization order. Synthetic line
    /// separators and word spaces have no glyph and do not become selectable clusters.
    pub fn text_clusters(&self) -> Vec<TextCluster> {
        let mut logical = String::new();
        let mut glyph_bytes = Vec::with_capacity(self.glyphs.len());
        for (i, glyph) in self.glyphs.iter().enumerate() {
            if i != 0 && self.line_of.get(i - 1) != self.line_of.get(i) {
                logical.push('\n');
            } else if i != 0 && self.space_before.get(i) == Some(&true) {
                logical.push(' ');
            }
            let start = logical.len();
            logical.push_str(&glyph.text);
            glyph_bytes.push(start..logical.len());
        }
        let mut glyph = 0;
        logical
            .grapheme_indices(true)
            .filter_map(|(start, grapheme)| {
                let end = start + grapheme.len();
                while glyph_bytes.get(glyph).is_some_and(|b| b.end <= start) {
                    glyph += 1;
                }
                let first = glyph_bytes.get(glyph).filter(|b| b.start < end)?;
                let mut last = glyph;
                while glyph_bytes.get(last + 1).is_some_and(|b| b.start < end) {
                    last += 1;
                }
                (first.start < first.end).then_some(TextCluster { bytes: start..end, glyphs: glyph..last + 1 })
            })
            .collect()
    }
}

impl PageLayout {
    pub(super) fn native_lines(text: &PageText) -> Vec<LayoutLine> {
        let mut lines: Vec<LayoutLine> = Vec::new();
        for (index, glyph) in text.glyphs.iter().enumerate() {
            if index == 0 || text.line_of.get(index - 1) != text.line_of.get(index) {
                lines.push(LayoutLine { glyphs: index..index + 1, bounds: glyph.rect, paragraph: 0, region: 0, flow: 0, direction: glyph.direction });
            } else if let Some(line) = lines.last_mut() {
                line.glyphs.end = index + 1;
                union(&mut line.bounds, &glyph.rect);
            }
        }
        lines
    }

    /// The hierarchy over native lines in reading order. An optional zone per line parts
    /// regions where the zone changes and supplies their roles.
    pub(super) fn build(text: &PageText, lines: Vec<LayoutLine>, zones: &[Option<Zone>], tags: &[Option<Tag>]) -> Self {
        let zone = |line: usize| zones.get(line).copied().flatten();
        let mut layout = Self { lines, ..Self::default() };

        // Aligned cell boundaries repeated on adjacent lines have priority over paragraph
        // geometry. A single wide word gap is not enough to imply a table.
        let mut line = 0;
        while line < layout.lines.len() {
            if let Some(z) = zone(line).filter(|z| z.kind == RegionKind::Table && z.id >= crate::vision::MAX_REGIONS) {
                let end = (line + 1..layout.lines.len()).find(|&next| zone(next) != Some(z)).unwrap_or(layout.lines.len());
                let region = layout.append_region(line..end, RegionKind::Table);
                layout.append_paragraph(region, line..end);
                if let Some(table) = addressed_table(text, region, &layout.lines, line..end, tags) {
                    layout.tables.push(table);
                }
                line = end;
                continue;
            }
            // A partial model detection may leave adjacent rows unclassified. Keep the
            // first table ID across those rows so a second table cannot be absorbed.
            let mut owner = zone(line);
            let aligned = |next| match zone(next) {
                Some(z) if z.kind == RegionKind::Table && z.id < crate::vision::MAX_REGIONS => *owner.get_or_insert(z) == z,
                None => true,
                other => same_zone(owner, other),
            };
            if zone(line).is_none_or(|z| z.body || z.kind == RegionKind::Table)
                && let Some((kind, rows)) = repeated_cells(text, &layout.lines, line, aligned)
            {
                let end = line + rows.len();
                let region = layout.append_region(line..end, kind);
                layout.append_paragraph(region, line..end);
                if kind == RegionKind::Table {
                    let columns = rows[0].cells.len();
                    layout.tables.push(LayoutTable { region, rows, columns, ordered_cells: false });
                }
                line = end;
                continue;
            }
            // A table the model sees that the lines' own cells do not show (cells of running text, or merged): its
            // lines are one table region, each line a row whose cells are not known.
            if let Some(z) = zone(line).filter(|z| matches!(z.kind, RegionKind::Table | RegionKind::Contents)) {
                // Keep checking for aligned cells after unstructured heading lines.
                if line > 0 && zone(line - 1) == Some(z) && !layout.tables.last().is_some_and(|t| t.region == layout.lines[line - 1].region) {
                    let paragraph = layout.lines[line - 1].paragraph;
                    layout.paragraphs[paragraph].lines.end = line + 1;
                    layout.assign_line(line, paragraph, layout.lines[line - 1].region);
                } else {
                    let region = layout.append_region(line..line + 1, z.kind);
                    layout.append_paragraph(region, line..line + 1);
                }
                line += 1;
                continue;
            }

            let region = match line.checked_sub(1) {
                Some(prev)
                    if layout.regions.last().is_some_and(|r| !matches!(r.kind, RegionKind::Table | RegionKind::Contents))
                        && same_zone(zone(prev), zone(line))
                        && continuation(&layout.lines[prev], &layout.lines[line]).is_some() =>
                {
                    layout.lines[prev].region
                }
                _ => layout.append_region(line..line + 1, zone(line).filter(|z| !z.body).map_or(RegionKind::Text, |z| z.kind)),
            };
            let same_paragraph = line.checked_sub(1).is_some_and(|prev| {
                layout.lines[prev].region == region && continuation(&layout.lines[prev], &layout.lines[line]).is_some_and(|gap| gap <= 0.9)
            });
            if same_paragraph {
                let paragraph = layout.paragraphs.len() - 1;
                layout.paragraphs[paragraph].lines.end = line + 1;
                layout.assign_line(line, paragraph, region);
            } else {
                layout.append_paragraph(region, line..line + 1);
            }
            line += 1;
        }
        layout.connect_flows(zone);
        layout
    }

    fn connect_flows(&mut self, zone: impl Fn(usize) -> Option<Zone>) {
        const NEARBY_REGIONS: usize = 24;
        let body = |kind, zone: Option<Zone>| kind == RegionKind::Text && zone.is_none_or(|z| z.body);
        for region in 1..self.regions.len() {
            let start = self.paragraphs[self.regions[region].paragraphs.start].lines.start;
            if !body(self.regions[region].kind, zone(start)) {
                continue;
            }
            let next = &self.lines[start];
            let candidate = (region.saturating_sub(NEARBY_REGIONS)..region - 1).rev().find(|&prev| {
                let end = self.paragraphs[self.regions[prev].paragraphs.end - 1].lines.end - 1;
                let previous = &self.lines[end];
                let a = frame(previous);
                let b = frame(next);
                let overlap = a[2].min(b[2]) - a[0].max(b[0]);
                body(self.regions[prev].kind, zone(end))
                    && same_zone(zone(end), zone(start))
                    && (a[2] - a[0]).max(b[2] - b[0]) >= 8.0 * (a[3] - a[1]).max(b[3] - b[1])
                    && continuation(previous, next).is_some()
                    && (prev + 1..region).all(|other| {
                        let cut = &self.regions[other];
                        let line = &self.lines[self.paragraphs[cut.paragraphs.start].lines.start];
                        let mid = [(cut.bounds[0] + cut.bounds[2]) * 0.5, (cut.bounds[1] + cut.bounds[3]) * 0.5];
                        let along = if next.direction[0].abs() >= next.direction[1].abs() {
                            mid[0] * next.direction[0].signum()
                        } else {
                            mid[1] * next.direction[1].signum()
                        };
                        // A separate lane or rotated note can interrupt serialization without interrupting the flow.
                        let parallel = (next.direction[0] * line.direction[0] + next.direction[1] * line.direction[1]).abs() > 0.9;
                        !parallel || along < a[0].max(b[0]) || along > a[0].max(b[0]) + overlap
                    })
            });
            if let Some(previous) = candidate {
                let flow = self.regions[previous].flow;
                self.regions[region].flow = flow;
                let end = self.paragraphs[self.regions[region].paragraphs.end - 1].lines.end;
                for line in &mut self.lines[start..end] {
                    line.flow = flow;
                }
            }
        }
    }

    fn append_region(&mut self, lines: Range<usize>, kind: RegionKind) -> usize {
        let region = self.regions.len();
        self.regions.push(LayoutRegion {
            bounds: self.lines[lines.start].bounds,
            paragraphs: self.paragraphs.len()..self.paragraphs.len(),
            kind,
            flow: region,
        });
        region
    }

    fn append_paragraph(&mut self, region: usize, lines: Range<usize>) {
        let paragraph = self.paragraphs.len();
        self.paragraphs.push(LayoutParagraph { lines: lines.clone(), region });
        self.regions[region].paragraphs.end = paragraph + 1;
        for line in lines {
            self.assign_line(line, paragraph, region);
        }
    }

    fn assign_line(&mut self, line: usize, paragraph: usize, region: usize) {
        let line = &mut self.lines[line];
        line.paragraph = paragraph;
        line.region = region;
        line.flow = self.regions[region].flow;
        union(&mut self.regions[region].bounds, &line.bounds);
    }

    pub fn regions(&self) -> &[LayoutRegion] {
        &self.regions
    }

    pub fn paragraphs(&self) -> &[LayoutParagraph] {
        &self.paragraphs
    }

    pub fn lines(&self) -> &[LayoutLine] {
        &self.lines
    }

    pub fn tables(&self) -> &[LayoutTable] {
        &self.tables
    }

    /// Whether a model-assisted graph keeps the native tables before it replaces the native snapshot: each native
    /// table needs a corresponding table, except that a table only inferred from aligned lines may instead lie within
    /// a table whose cells are addressed (by tags, rulings or a recognized grid), the stronger evidence.
    pub fn preserves_native_tables(&self, native: &Self) -> bool {
        if native.tables.is_empty() {
            return true;
        }
        if native.tables.len().saturating_mul(self.tables.len()) > 65_536 {
            return false;
        }
        // A bounding box can cover a missing middle row or almost all of a
        // table whose last row was dropped. Use the occupied line bands too.
        let bands: Vec<_> = self
            .tables
            .iter()
            .map(|table| {
                let mut bounds: Vec<_> = table
                    .rows
                    .iter()
                    .filter(|_| table.ordered_cells)
                    .flat_map(|row| &row.lines)
                    .map(|&i| (self.lines[i].bounds[1], self.lines[i].bounds[3]))
                    .collect();
                bounds.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut merged: Vec<(f32, f32)> = Vec::new();
                for (top, bottom) in bounds {
                    if let Some(last) = merged.last_mut().filter(|last| top <= last.1) {
                        last.1 = last.1.max(bottom);
                    } else {
                        merged.push((top, bottom));
                    }
                }
                merged
            })
            .collect();
        let mut matched = vec![false; self.tables.len()];
        native.tables.iter().all(|table| {
            let [x0, y0, x1, y1] = native.regions[table.region].bounds;
            let area = (x1 - x0) * (y1 - y0);
            let absorbed = !table.ordered_cells
                && self.tables.iter().zip(&bands).any(|(other, bands)| {
                    let [a0, b0, a1, b1] = self.regions[other.region].bounds;
                    let inside = (x1.min(a1) - x0.max(a0)).max(0.0) * (y1.min(b1) - y0.max(b0)).max(0.0);
                    other.ordered_cells
                        && area > 0.0
                        && inside >= 0.9 * area
                        && table.rows.iter().flat_map(|row| &row.lines).all(|&id| {
                            let [x, y, xx, yy] = native.lines[id].bounds;
                            let mid = (y + yy) * 0.5;
                            let i = bands.partition_point(|&(_, bottom)| bottom < mid);
                            (a0..=a1).contains(&((x + xx) * 0.5)) && bands.get(i).is_some_and(|&(top, _)| top <= mid)
                        })
                });
            if absorbed {
                return true;
            }
            let counterpart = self.tables.iter().enumerate().position(|(id, other)| {
                if matched[id]
                    || other.columns != table.columns
                    || other.rows.len() != table.rows.len()
                    || (table.ordered_cells && !other.ordered_cells)
                {
                    return false;
                }
                let [a0, b0, a1, b1] = self.regions[other.region].bounds;
                let overlap = (x1.min(a1) - x0.max(a0)).max(0.0) * (y1.min(b1) - y0.max(b0)).max(0.0);
                let union = area + (a1 - a0) * (b1 - b0) - overlap;
                overlap > 0.0
                    && overlap >= 0.9 * union
                    && table.rows.iter().zip(&other.rows).all(|(row, candidate)| {
                        row.cells.iter().all(|cell| {
                            candidate.cells.binary_search_by_key(&cell.column, |entry| entry.column).ok().is_some_and(|index| {
                                let entry = &candidate.cells[index];
                                entry.column_span == cell.column_span
                                    && entry.row_span == cell.row_span
                                    && (entry.glyphs.is_empty() == cell.glyphs.is_empty())
                                    && (!cell.header || entry.header)
                            })
                        })
                    })
            });
            counterpart.is_some_and(|id| {
                matched[id] = true;
                true
            })
        })
    }

    /// Whether layout evidence could change how this page reads, so a layout model is worth running on it: several
    /// flows, a table or contents region, a line that is not horizontal, or one with a gap a gutter or a cell boundary
    /// could fill. A page of one flow of plain horizontal lines reads alike either way.
    pub fn needs_layout_evidence(&self, text: &PageText) -> bool {
        // Tags or closed rulings already address every cell on a table-only page.
        // Count regions as well so an unaddressed table still triggers detection.
        if !self.tables.is_empty()
            && self.tables.iter().all(|t| t.ordered_cells)
            && self.regions.iter().filter(|r| r.kind != RegionKind::Caption).count() == self.tables.len()
        {
            return false;
        }
        let mut flows = self.lines.iter().map(|line| line.flow);
        let first = flows.next();
        if flows.any(|flow| Some(flow) != first) || self.regions.iter().any(|r| matches!(r.kind, RegionKind::Table | RegionKind::Contents)) {
            return true;
        }
        self.lines.iter().any(|line| {
            let Some(glyphs) = text.glyphs.get(line.glyphs.clone()) else { return true };
            if glyphs.iter().any(|g| g.direction[0] < 0.99) {
                return true;
            }
            let h = (line.bounds[3] - line.bounds[1]).max(0.1);
            let mut spans: Vec<[f32; 2]> = glyphs.iter().filter(|g| !g.text.trim().is_empty()).map(|g| [g.rect[0], g.rect[2]]).collect();
            spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let mut reach = f32::NEG_INFINITY;
            spans.iter().any(|&[x0, x1]| {
                let gap = reach.is_finite() && x0 - reach >= CELL_GAP_HEIGHTS * h;
                reach = reach.max(x1);
                gap
            })
        })
    }

    pub fn row_of(&self, glyph: usize) -> Option<usize> {
        let row = self.lines.partition_point(|line| line.glyphs.end <= glyph);
        self.lines.get(row).filter(|l| l.glyphs.contains(&glyph)).map(|_| row)
    }

    pub fn flow_of(&self, glyph: usize) -> Option<usize> {
        self.row_of(glyph).map(|row| self.lines[row].flow)
    }

    pub fn is_table_at(&self, glyph: usize) -> bool {
        self.table_region(glyph).is_some()
    }

    pub(super) fn table_region(&self, glyph: usize) -> Option<usize> {
        let region = self.lines[self.row_of(glyph)?].region;
        matches!(self.regions[region].kind, RegionKind::Table | RegionKind::Contents).then_some(region)
    }

    pub(super) fn region_lines(&self, region: usize) -> &[LayoutLine] {
        let paragraphs = &self.paragraphs[self.regions[region].paragraphs.clone()];
        &self.lines[paragraphs[0].lines.start..paragraphs[paragraphs.len() - 1].lines.end]
    }

    /// Logical successor within the page, including across independent flows.
    pub fn successor(&self, glyph: usize) -> Option<usize> {
        self.row_of(glyph)?;
        glyph.checked_add(1).filter(|&next| self.lines.last().is_some_and(|line| next < line.glyphs.end))
    }

    pub fn predecessor(&self, glyph: usize) -> Option<usize> {
        self.row_of(glyph)?;
        glyph.checked_sub(1)
    }
}

/// Preserve cell identity even when a cell occupies several visual lines.
fn addressed_table(text: &PageText, region: usize, lines: &[LayoutLine], indices: Range<usize>, tags: &[Option<Tag>]) -> Option<LayoutTable> {
    let first = tags.get(lines[indices.start].glyphs.clone())?.iter().flatten().next()?.zone;
    let mut cells = BTreeMap::new();
    let mut row_lines: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut columns = 0;
    let mut row_count = 0;
    let mut grid_size = None;
    for line in indices {
        let span = lines[line].glyphs.clone();
        let membership = tags.get(span.clone())?;
        let mut start = span.start;
        for run in membership.chunk_by(|a, b| a == b) {
            let end = start + run.len();
            let tag = if run[0].is_none() && text.glyphs[start..end].iter().all(|g| g.text.trim().is_empty()) {
                // Retain an internal literal space. Whitespace between cells is
                // represented by a tab at copy time and needs no cell of its own.
                let before = start.checked_sub(1).filter(|&i| i >= span.start).and_then(|i| tags[i]);
                let after = (end < span.end).then(|| tags[end]).flatten();
                if before.is_none() || before != after {
                    start = end;
                    continue;
                }
                before
            } else {
                run[0]
            }
            .filter(|tag| tag.zone == first)?;
            let cell = tag.cell?;
            grid_size = cell.grid_size;
            let entry = cells.entry((cell.row, cell.column)).or_insert_with(|| (cell, Vec::new()));
            if entry.0 != cell {
                return None;
            }
            if let Some(last) = entry.1.last_mut().filter(|r: &&mut Range<usize>| r.end == start && start > span.start) {
                last.end = end;
            } else {
                entry.1.push(start..end);
            }
            let row = row_lines.entry(cell.row).or_default();
            if row.last() != Some(&line) {
                row.push(line);
            }
            columns = columns.max(cell.column + cell.column_span);
            row_count = row_count.max(cell.row + cell.row_span);
            start = end;
        }
    }
    if let Some([rows, cols]) = grid_size {
        row_count = rows;
        columns = cols;
    }
    let mut rows: Vec<_> =
        (0..row_count).map(|row| LayoutTableRow { lines: row_lines.remove(&row).unwrap_or_default(), cells: Vec::new() }).collect();
    for (_, (cell, glyphs)) in cells {
        rows[cell.row].cells.push(LayoutCell {
            column: cell.column,
            column_span: cell.column_span,
            row_span: cell.row_span,
            header: cell.header,
            glyphs,
        });
    }
    if grid_size.is_some() {
        // A merged cell covers grid positions to its right and below; only uncovered positions are empty cells.
        let mut covered = vec![false; row_count * columns];
        for (r, row) in rows.iter().enumerate() {
            for cell in &row.cells {
                for below in r..(r + cell.row_span).min(row_count) {
                    for column in cell.column..(cell.column + cell.column_span).min(columns) {
                        covered[below * columns + column] = true;
                    }
                }
            }
        }
        let empty = |column| LayoutCell { column, column_span: 1, row_span: 1, header: false, glyphs: Vec::new() };
        for (r, row) in rows.iter_mut().enumerate() {
            let mut cells = std::mem::take(&mut row.cells).into_iter().peekable();
            row.cells = (0..columns)
                .filter_map(|column| cells.next_if(|cell| cell.column == column).or_else(|| (!covered[r * columns + column]).then(|| empty(column))))
                .collect();
        }
    }
    Some(LayoutTable { region, rows, columns, ordered_cells: true })
}

/// Project a line's bounds on its nearest writing axis and on the next-line axis.
fn frame(line: &LayoutLine) -> [f32; 4] {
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
fn continuation(previous: &LayoutLine, next: &LayoutLine) -> Option<f32> {
    let dot = previous.direction[0] * next.direction[0] + previous.direction[1] * next.direction[1];
    if dot < 0.9 {
        return None;
    }
    let a = frame(previous);
    let b = frame(next);
    let h = (a[3] - a[1]).max(b[3] - b[1]).max(0.1);
    let narrow = (a[2] - a[0]).min(b[2] - b[0]);
    let overlap = a[2].min(b[2]) - a[0].max(b[0]);
    let gutter = b[1] - a[3];
    let aligned = (b[0] - a[0]).abs() <= 2.0 * h || (b[2] - a[2]).abs() <= 2.0 * h;
    (b[1] + b[3] > a[1] + a[3] && (-0.65 * h..5.0 * h).contains(&gutter) && overlap > narrow * 0.35 && aligned).then_some(gutter / h)
}

struct Cells {
    row: LayoutTableRow,
    bounds: Vec<[f32; 4]>,
    numbers: usize,
    leaders: bool,
}

const MAX_COLUMNS: usize = 32;

fn cells(text: &PageText, lines: &[LayoutLine], index: usize) -> Option<Cells> {
    let line = lines.get(index)?;
    // Cell flow is inferred in upright page space. Rotated tables need explicit evidence.
    if line.direction[0] < 0.9 {
        return None;
    }
    let glyphs = &text.glyphs[line.glyphs.clone()];
    let h = (line.bounds[3] - line.bounds[1]).max(0.1);
    let mut previous: Option<&TextGlyph> = None;
    let mut spans = Vec::new();
    let mut start = line.glyphs.start;
    let mut has_number = false;
    let mut has_letter = false;
    let mut numbers = 0;
    let mut dots = 0;
    let mut leaders = false;
    let mut bounds: Vec<[f32; 4]> = Vec::new();
    let mut area = line.bounds;
    for (offset, g) in glyphs.iter().enumerate() {
        if g.text.trim().is_empty() {
            continue;
        }
        let at = line.glyphs.start + offset;
        let new_cell = previous.is_some_and(|previous| g.rect[0] - previous.rect[2] >= CELL_GAP_HEIGHTS * h);
        if new_cell {
            spans.push(start..at);
            bounds.push(area);
            numbers += usize::from(has_number && !has_letter);
            start = at;
            has_number = false;
            has_letter = false;
        }
        if new_cell || previous.is_none() {
            area = g.rect;
        } else {
            union(&mut area, &g.rect);
        }
        if g.text.chars().all(|c| matches!(c, '.' | '·' | '…')) {
            dots += g.text.chars().count();
            leaders |= dots >= 4;
        } else {
            dots = 0;
        }
        has_number |= g.text.chars().any(|c| c.is_numeric());
        has_letter |= g.text.chars().any(char::is_alphabetic);
        previous = Some(g);
        if spans.len() == MAX_COLUMNS {
            return None;
        }
    }
    spans.push(start..line.glyphs.end);
    bounds.push(area);
    numbers += usize::from(has_number && !has_letter);
    (spans.len() >= 2).then(|| Cells {
        row: LayoutTableRow {
            lines: vec![index],
            cells: spans
                .into_iter()
                .enumerate()
                .map(|(column, glyphs)| LayoutCell { column, column_span: 1, row_span: 1, header: false, glyphs: vec![glyphs] })
                .collect(),
        },
        bounds,
        numbers,
        leaders,
    })
}

fn repeated_cells(
    text: &PageText,
    lines: &[LayoutLine],
    first: usize,
    mut allowed: impl FnMut(usize) -> bool,
) -> Option<(RegionKind, Vec<LayoutTableRow>)> {
    const EVIDENCE_ROWS: usize = 12;
    let first_cells = cells(text, lines, first)?;
    let height = |r: &[f32; 4]| (r[3] - r[1]).max(0.1);
    let compatible = |previous: &LayoutLine, next: &LayoutLine, row: &Cells| {
        let h = height(&previous.bounds).max(height(&next.bounds));
        row.bounds.len() == first_cells.bounds.len()
            && matches!(next.bounds[1].total_cmp(&previous.bounds[1]), Ordering::Greater)
            && next.bounds[1] - previous.bounds[3] < 1.5 * h
            && row.bounds.iter().zip(&first_cells.bounds).all(|(a, b)| (a[0] - b[0]).abs().min((a[2] - b[2]).abs()) < 0.65 * h)
    };
    let mut number_rows = usize::from(first_cells.numbers != 0);
    let mut leader_rows = usize::from(first_cells.leaders);
    let columns = first_cells.bounds.len();
    let mut rows = vec![first_cells.row.clone()];
    let mut candidates = (first + 1..lines.len())
        .take_while(|&index| allowed(index))
        .map_while(|index| cells(text, lines, index).filter(|r| compatible(&lines[index - 1], &lines[index], r)));
    for row in candidates.by_ref().take(EVIDENCE_ROWS - 1) {
        number_rows += usize::from(row.numbers != 0);
        leader_rows += usize::from(row.leaders);
        rows.push(row.row);
        if rows.len() == 4 && columns < 3 && number_rows < 2 && leader_rows < 2 {
            return None;
        }
    }
    let count = rows.len();
    let kind = if leader_rows >= 2 && leader_rows * 2 >= count {
        RegionKind::Contents
    } else if count >= 3 && (columns >= 3 || number_rows * 2 >= count) {
        RegionKind::Table
    } else {
        return None;
    };
    // Only an accepted run can look farther. Its rows are consumed together by the caller.
    if count == EVIDENCE_ROWS {
        rows.extend(candidates.map(|row| row.row));
    }
    Some((kind, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_addressed_grid_must_cover_the_middle_and_last_native_rows() {
        let mut native = PageLayout::default();
        let mut rows = Vec::new();
        for i in 0..12 {
            let y = 10.0 * i as f32;
            native.lines.push(LayoutLine {
                glyphs: i..i + 1,
                bounds: [0.0, y, 30.0, y + 8.0],
                paragraph: 0,
                region: 0,
                flow: 0,
                direction: [1.0, 0.0],
            });
            rows.push(LayoutTableRow { lines: vec![i], cells: Vec::new() });
        }
        native.append_region(0..12, RegionKind::Table);
        native.regions[0].bounds = [0.0, 0.0, 30.0, 118.0];
        native.tables.push(LayoutTable { region: 0, rows, columns: 3, ordered_cells: false });
        let mut candidate = native.clone();
        candidate.tables[0].ordered_cells = true;
        assert!(candidate.preserves_native_tables(&native));
        for missing in [5, 11] {
            let mut incomplete = candidate.clone();
            incomplete.tables[0].rows.remove(missing);
            assert!(!incomplete.preserves_native_tables(&native));
        }
    }
}
