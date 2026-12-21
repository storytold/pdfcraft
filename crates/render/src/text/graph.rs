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

/// Whether a line's zone lets it be a row of a table whose cells the lines show: no zone, body text or a table (a
/// model's table over only some of the rows agrees with the rows it leaves out). A footer, a caption or a heading is
/// not one, though its lines line up in cells.
fn tabular(z: Option<Zone>) -> bool {
    z.is_none_or(|z| z.body || matches!(z.kind, RegionKind::Table | RegionKind::Contents))
}

/// Whether two lines may be rows of one table whose cells the lines show: both [`tabular`], unless they are two
/// different tables the model tells apart. A footer, a caption or a heading on a row ends the table there.
fn table_zone(a: Option<Zone>, b: Option<Zone>) -> bool {
    let two_tables = matches!((a, b), (Some(a), Some(b)) if !a.body && !b.body && a.id != b.id);
    tabular(a) && tabular(b) && !two_tables
}

/// The model table a line's zone puts it in, if any (not body text, which runs on into other regions).
fn model_table(z: Option<Zone>) -> Option<usize> {
    z.filter(|z| !z.body).map(|z| z.id)
}

/// Regions looked back over for the flow a line of running text continues after an interruption ...
const RESUME_REGIONS: usize = 4;
/// ... and the most lines read between the two.
const RESUME_LINES: usize = 64;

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
        // geometry. A single wide word gap is not enough to imply a table. Each line's cells are
        // found once; a run of them is scanned only as far as the model's zones let it be one table.
        let analysed: Vec<Option<Cells>> = (0..layout.lines.len()).map(|l| cells(text, &layout.lines, l)).collect();
        // Lines before this start no table: a scan from an earlier line found that none of them can.
        let mut no_table_before = 0;
        let mut line = 0;
        while line < layout.lines.len() {
            if line >= no_table_before {
                match repeated_cells(&analysed, &layout.lines, line, zone) {
                    Scan::Table(kind, rows) => {
                        let end = line + rows.len();
                        let region = layout.append_region(line..end, kind);
                        layout.append_paragraph(region, line..end);
                        if kind == RegionKind::Table {
                            let columns = rows.first().map_or(0, |row| row.cells.len());
                            layout.tables.push(LayoutTable { region, rows, columns });
                        }
                        line = end;
                        continue;
                    }
                    Scan::Retry(from) => no_table_before = from,
                    Scan::None => {}
                }
            }
            // A table the model sees that the lines' own cells do not show (cells of running text, or merged): its
            // lines are one table region, each line a row whose cells are not known. It ends where a later row of it
            // starts a table whose cells the lines do show (which may run on past the model's rows), so that table
            // keeps its cells.
            if let Some(z) = zone(line).filter(|z| matches!(z.kind, RegionKind::Table | RegionKind::Contents)) {
                let mut end = line + 1;
                while end < layout.lines.len() && zone(end) == Some(z) {
                    if end >= no_table_before {
                        match repeated_cells(&analysed, &layout.lines, end, zone) {
                            Scan::Table(..) => break,
                            Scan::Retry(from) => no_table_before = from,
                            Scan::None => {}
                        }
                    }
                    end += 1;
                }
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
                _ => {
                    let kind = zone(line).filter(|z| !z.body).map_or(RegionKind::Text, |z| z.kind);
                    let region = layout.append_region(line..line + 1, kind);
                    // Running text that goes on after something read between its lines (a margin note): the same
                    // flow as before it, so a drag along it leaves the interruption out.
                    if kind == RegionKind::Text
                        && let Some(flow) = layout.resumed_flow(line, |l| same_zone(zone(l), zone(line)))
                        && let Some(r) = layout.regions.get_mut(region)
                    {
                        r.flow = flow;
                    }
                    region
                }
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

    /// The flow of running text that `line`, starting a new region, goes on with after the lines of other regions read
    /// between them (a margin note beside its column): that of the last line of one of the [`RESUME_REGIONS`] text
    /// regions before, which `line` continues ([`continuation`]) in the same zone (`zoned`), when no line read between
    /// the two stands in the column between them.
    fn resumed_flow(&self, line: usize, zoned: impl Fn(usize) -> bool) -> Option<usize> {
        let next = self.lines.get(line)?;
        let own = self.regions.len().checked_sub(1)?;
        (own.saturating_sub(RESUME_REGIONS)..own).rev().find_map(|r| {
            let region = self.regions.get(r).filter(|region| region.kind == RegionKind::Text)?;
            let paragraph = self.paragraphs.get(region.paragraphs.end.checked_sub(1)?)?;
            let last = paragraph.lines.end.checked_sub(1)?;
            let previous = self.lines.get(last)?;
            if !zoned(last) || continuation(previous, next).is_none() || line.saturating_sub(last) > RESUME_LINES {
                return None;
            }
            let (x0, x1) = (previous.bounds[0].min(next.bounds[0]), previous.bounds[2].max(next.bounds[2]));
            let (y0, y1) = (previous.bounds[1].min(next.bounds[1]), previous.bounds[3].max(next.bounds[3]));
            let in_column = |b: &[f32; 4]| b[0] < x1 && b[2] > x0 && b[1] < y1 && b[3] > y0;
            let between = self.lines.get(last + 1..line)?;
            (!between.iter().any(|l| in_column(&l.bounds))).then_some(region.flow)
        })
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
        self.table_glyphs(glyph).is_some()
    }

    /// The cell of a table the graph knows that `glyph` is in, as the table (its region), its row's line and its column.
    pub fn cell_of(&self, glyph: usize) -> Option<(usize, usize, usize)> {
        let line = self.row_of(glyph)?;
        let region = self.lines.get(line)?.region;
        let table = self.tables.iter().find(|t| t.region == region)?;
        let row = table.rows.get(table.rows.binary_search_by_key(&line, |r| r.line).ok()?)?;
        row.cells.iter().find(|c| c.glyphs.contains(&glyph)).map(|c| (region, line, c.column))
    }

    /// The glyphs of the table or contents region `glyph` is in, if it is in one: a region's lines, and so its glyphs,
    /// follow one another.
    pub fn table_glyphs(&self, glyph: usize) -> Option<Range<usize>> {
        let region = self.regions.get(self.lines.get(self.row_of(glyph)?)?.region)?;
        if !matches!(region.kind, RegionKind::Table | RegionKind::Contents) {
            return None;
        }
        let first = self.paragraphs.get(region.paragraphs.start)?.lines.start;
        let last = self.paragraphs.get(region.paragraphs.end.checked_sub(1)?)?.lines.end.checked_sub(1)?;
        Some(self.lines.get(first)?.glyphs.start..self.lines.get(last)?.glyphs.end)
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

#[cfg(test)]
thread_local! {
    /// Rows the table scans on this thread have looked at.
    pub(super) static TABLE_ROWS_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What a scan for a table from one line found.
enum Scan {
    /// Rows from the line on, of a table or a contents list.
    Table(RegionKind, Vec<LayoutTableRow>),
    /// No table, and none starts before this line either: the rows after the first, alike, are too few figures.
    Retry(usize),
    None,
}

/// The table whose first row is line `first`, of rows whose cells `analysed` holds for each line, as far as the lines'
/// zones (`zone` of each line) let each next line be one of the rows of a table that starts at a given line.
fn repeated_cells(analysed: &[Option<Cells>], lines: &[LayoutLine], first: usize, zone: impl Fn(usize) -> Option<Zone>) -> Scan {
    let Some(Some(first_cells)) = analysed.get(first) else { return Scan::None };
    // Whether line `l` may be the next row of a table that starts at line `start`.
    let fits = |start: usize, l: usize| table_zone(zone(start), zone(l)) && table_zone(zone(l - 1), zone(l));
    let height = |r: &[f32; 4]| (r[3] - r[1]).max(0.1);
    // How far a row's cells may sit from the first row's: it depends only on the row's line and the one above it.
    let tolerance = |index: usize| 0.65 * height(&lines[index - 1].bounds).max(height(&lines[index].bounds));
    // A row placed as the next of the table: as many cells, close below the line above it.
    let placed = |index: usize, row: &Cells| {
        let (previous, next) = (&lines[index - 1], &lines[index]);
        row.bounds.len() == first_cells.bounds.len()
            && matches!(next.bounds[1].total_cmp(&previous.bounds[1]), Ordering::Greater)
            && next.bounds[1] - previous.bounds[3] < 1.5 * height(&previous.bounds).max(height(&next.bounds))
    };
    // Whether the cells of `row`, line `index`, line up with those of `with`: each at its left or its right edge.
    let aligned = |index: usize, row: &Cells, with: &Cells| {
        let tol = tolerance(index);
        row.bounds.iter().zip(&with.bounds).all(|(a, b)| (a[0] - b[0]).abs().min((a[2] - b[2]).abs()) < tol)
    };
    // Whether each row is figures, and whether it has leaders.
    let mut all: Vec<(bool, bool)> = vec![(first_cells.numbers != 0, first_cells.leaders)];
    // The run's rows' left and right edges in each column, least and most, and the least tolerance of its rows.
    let mut edges: Vec<[f32; 4]> = first_cells.bounds.iter().map(|b| [b[0], b[0], b[2], b[2]]).collect();
    let mut least = f32::INFINITY;
    // The line placed as the run's next row that the first row's cells, or its zone, turned away.
    let mut stop = None;
    // The model table the run's rows are in: rows in no zone between two of them don't join two tables into one.
    let mut table = model_table(zone(first));
    for index in first + 1..lines.len() {
        #[cfg(test)]
        TABLE_ROWS_SCANNED.with(|c| c.set(c.get() + 1));
        let Some(row) = analysed.get(index).and_then(Option::as_ref).filter(|r| placed(index, r)) else { break };
        let other_table = model_table(zone(index)).filter(|id| table.is_some_and(|t| t != *id));
        if !(aligned(index, row, first_cells) && fits(first, index)) || other_table.is_some() {
            stop = Some((index, row));
            break;
        }
        table = table.or(model_table(zone(index)));
        least = least.min(tolerance(index));
        for (e, b) in edges.iter_mut().zip(&row.bounds) {
            *e = [e[0].min(b[0]), e[1].max(b[0]), e[2].min(b[2]), e[3].max(b[2])];
        }
        all.push((row.numbers != 0, row.leaders));
        // Reject an ambiguous sequence early, rather than rescanning the same page
        // from every line in a regular two-column layout.
        if all.len() == 4 && first_cells.bounds.len() < 3 && all.iter().filter(|f| f.0).count() < 2 && all.iter().filter(|f| f.1).count() < 2 {
            return Scan::None;
        }
    }
    let kind = |numbers: usize, leaders: usize, count: usize| {
        if leaders >= 2 && leaders * 2 >= count {
            Some(RegionKind::Contents)
        } else if count >= 3 && (first_cells.bounds.len() >= 3 || numbers * 2 >= count) {
            Some(RegionKind::Table)
        } else {
            None
        }
    };
    let count = all.len();
    let mut numbers = all.iter().filter(|f| f.0).count();
    let mut leaders = all.iter().filter(|f| f.1).count();
    if let Some(kind) = kind(numbers, leaders, count) {
        let rows = (first..first + count).filter_map(|l| analysed.get(l).and_then(Option::as_ref).map(|c| c.row.clone())).collect();
        return Scan::Table(kind, rows);
    }
    // A later row lines its run up on its own cells. It takes every later row of this run when, in each column, its
    // left edge or its right edge lies closer than the least tolerance to every row's; else a scan from it may find
    // more rows, or fewer, and is not one of this scan's tails. (When the run's edges all lie that close together,
    // every row of it is such a row, and the run is looked at once; when only a few rows drift, from both sides, the
    // scans from the rows before the first of them are still its tails.)
    let end = first + count;
    let covered = |start: usize| {
        analysed.get(start).and_then(Option::as_ref).is_some_and(|c| {
            c.bounds.iter().zip(&edges).all(|(b, e)| (e[1] - b[0] < least && b[0] - e[0] < least) || (e[3] - b[2] < least && b[2] - e[2] < least))
        })
    };
    let differs = (first + 1..end).find(|&start| !covered(start)).unwrap_or(end);
    if differs == first + 1 {
        return Scan::None;
    }
    // A scan from a later row then takes the same rows up to the line that stopped this one, and that line too if it
    // lines up with the later row's cells (and its zone lets it, and it isn't of another model table than one the later
    // scan holds by then): the scans from the rows before the first such row are this one's tails.
    let reach = stop.map_or(end, |(index, row)| {
        let other_table = model_table(zone(index)).is_some_and(|id| table.is_some_and(|t| t != id));
        // The run holds one model table at most: a scan from any row up to the last of its rows holds it too.
        let holding = other_table.then(|| (first..end).rfind(|&l| model_table(zone(l)).is_some())).flatten();
        (holding.map_or(first, |l| l.max(first)) + 1..end)
            .find(|&start| analysed.get(start).and_then(Option::as_ref).is_some_and(|c| aligned(index, row, c) && fits(start, index)))
            .unwrap_or(end)
    });
    let reach = reach.min(differs);
    // ... so long as the later row's zone lets it take each row after it in the run as well: `table_zone` is not
    // transitive, and a row the first row's zone agrees with may stop a scan from a later row, which may then find a
    // shorter table. A later row in a zone already found to agree with every row after it needs no check; on an
    // unzoned page none does, so the run is still looked at once.
    let mut agreeing = vec![zone(first)];
    let reach = (first + 1..reach)
        .find(|&start| {
            let z = zone(start);
            if agreeing.contains(&z) {
                return false;
            }
            agreeing.push(z);
            !(start + 1..end).all(|l| table_zone(z, zone(l)))
        })
        .unwrap_or(reach);
    // Too few figures or leaders over the whole run: tried from the first tail with enough of them, if any; else from
    // the run's end. A long schedule of figures and then text is scanned once, not once from each of its rows.
    for (k, &(number, leader)) in all.iter().enumerate() {
        numbers = numbers.saturating_sub(usize::from(number));
        leaders = leaders.saturating_sub(usize::from(leader));
        if kind(numbers, leaders, count.saturating_sub(k + 1)).is_some() {
            return Scan::Retry((first + k + 1).min(reach));
        }
    }
    Scan::Retry(reach)
}
