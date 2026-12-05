//! Page-local hierarchy over the native reading order. IDs are indexes into one
//! immutable snapshot. The legacy glyph order remains the serialization order.

use std::{cmp::Ordering, ops::Range};

use unicode_segmentation::UnicodeSegmentation;

use super::{PageText, TextGlyph, layout::union};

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
}

#[derive(Clone, Debug)]
pub struct LayoutTableRow {
    pub line: usize,
    pub cells: Vec<LayoutCell>,
}

#[derive(Clone, Debug)]
pub struct LayoutCell {
    pub column: usize,
    pub glyphs: Range<usize>,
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
        PageLayout::build(self, &[])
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
    /// The hierarchy over `text`'s lines in reading order. `zones`, one for each line (or none at all), part regions
    /// where they change and give a region of a structural kind its kind; the lines and their glyphs stay as they are.
    pub(super) fn build(text: &PageText, zones: &[Option<Zone>]) -> Self {
        let zone = |line: usize| zones.get(line).copied().flatten();
        let mut layout = Self::default();
        for start in 0..text.glyphs.len() {
            if start == 0 || text.line_of.get(start - 1) != text.line_of.get(start) {
                let glyph = &text.glyphs[start];
                layout.lines.push(LayoutLine {
                    glyphs: start..start + 1,
                    bounds: glyph.rect,
                    paragraph: 0,
                    region: 0,
                    flow: 0,
                    direction: glyph.direction,
                });
            } else if let Some(line) = layout.lines.last_mut() {
                line.glyphs.end = start + 1;
                union(&mut line.bounds, &text.glyphs[start].rect);
            }
        }

        // Aligned cell boundaries repeated on adjacent lines have priority over paragraph
        // geometry. A single wide word gap is not enough to imply a table.
        let mut line = 0;
        while line < layout.lines.len() {
            if let Some((kind, rows)) = repeated_cells(text, &layout.lines, line)
                && (line..line + rows.len()).all(|l| same_zone(zone(line), zone(l)))
            {
                let end = line + rows.len();
                let region = layout.append_region(line..end, kind);
                layout.append_paragraph(region, line..end);
                if kind == RegionKind::Table {
                    let columns = rows[0].cells.len();
                    layout.tables.push(LayoutTable { region, rows, columns });
                }
                line = end;
                continue;
            }
            // A table the model sees that the lines' own cells do not show (cells of running text, or merged): its
            // lines are one table region, each line a row whose cells are not known.
            if let Some(z) = zone(line).filter(|z| matches!(z.kind, RegionKind::Table | RegionKind::Contents)) {
                let end = (line..layout.lines.len()).find(|&l| zone(l) != Some(z)).unwrap_or(layout.lines.len());
                let region = layout.append_region(line..end, z.kind);
                layout.append_paragraph(region, line..end);
                line = end;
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
        layout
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

    pub fn row_of(&self, glyph: usize) -> Option<usize> {
        let row = self.lines.partition_point(|line| line.glyphs.end <= glyph);
        self.lines.get(row).filter(|l| l.glyphs.contains(&glyph)).map(|_| row)
    }

    pub fn flow_of(&self, glyph: usize) -> Option<usize> {
        self.row_of(glyph).map(|row| self.lines[row].flow)
    }

    pub fn is_table_at(&self, glyph: usize) -> bool {
        self.row_of(glyph).is_some_and(|row| matches!(self.regions[self.lines[row].region].kind, RegionKind::Table | RegionKind::Contents))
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
        let new_cell = previous.is_some_and(|previous| g.rect[0] - previous.rect[2] >= 1.8 * h);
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
        row: LayoutTableRow { line: index, cells: spans.into_iter().enumerate().map(|(column, glyphs)| LayoutCell { column, glyphs }).collect() },
        bounds,
        numbers,
        leaders,
    })
}

fn repeated_cells(text: &PageText, lines: &[LayoutLine], first: usize) -> Option<(RegionKind, Vec<LayoutTableRow>)> {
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
    let mut rows = Vec::new();
    for index in first + 1..lines.len() {
        let Some(row) = cells(text, lines, index).filter(|r| compatible(&lines[index - 1], &lines[index], r)) else { break };
        number_rows += usize::from(row.numbers != 0);
        leader_rows += usize::from(row.leaders);
        rows.push(row.row);
        // Reject an ambiguous sequence early, rather than rescanning the same page
        // from every line in a regular two-column layout.
        if rows.len() == 3 && number_rows < 2 && leader_rows < 2 && first_cells.bounds.len() < 3 {
            return None;
        }
    }
    let count = rows.len() + 1;
    let kind = if leader_rows >= 2 && leader_rows * 2 >= count {
        RegionKind::Contents
    } else if count >= 3 && (first_cells.bounds.len() >= 3 || number_rows * 2 >= count) {
        RegionKind::Table
    } else {
        return None;
    };
    rows.insert(0, first_cells.row);
    Some((kind, rows))
}
