//! Table structure from a detection-style recognizer: rows, columns, spanning cells and header rows found as boxes on
//! a table crop (Smock, Pesala, Abraham, "PubTables-1M: Towards comprehensive table extraction from unstructured
//! documents", CVPR 2022, §3 and §5.2). Rows and columns partition the table; a cell is a row × column intersection
//! unless a spanning cell or a projected row header merges several. Text never comes from the model: the native glyphs
//! are placed into this grid by `text/ruled.rs`, as a ruled grid's are.

use std::ops::Range;

use super::{TableClass, TableObject};

/// The largest grid accepted, as the structure tree's table reader and the ruled-grid reader bound theirs.
pub(crate) const MAX_TABLE_ROWS: usize = 128;
pub(crate) const MAX_TABLE_COLUMNS: usize = 64;
/// The longer side, in pixels, of the crops a structure recognizer reads (the training size of the supported model).
pub(crate) const TABLE_EDGE: u32 = 800;
/// Points of page around a detected table region included in its crop, so ruling and edge text are whole.
pub(crate) const TABLE_MARGIN: f32 = 5.0;
/// Table regions recognized on one page at most, the most confident first: each costs one inference.
pub(crate) const MAX_TABLE_CROPS: usize = 8;
/// Two rows (or columns) whose extents along their own axis overlap by more than this share of the shorter one are
/// one row proposed twice: the less confident is dropped.
const DUPLICATE: f32 = 0.55;
/// A row or column band belongs to a spanning cell or header when the box covers at least this share of it.
const COVERED: f32 = 0.5;

/// A recognized table in displayed page points.
#[derive(Clone, Debug, PartialEq)]
pub struct VisionTable {
    /// The layout region whose crop was recognized.
    pub region: usize,
    /// Row boundaries from top to bottom: `rows.len() - 1` rows.
    pub rows: Vec<f32>,
    /// Column boundaries from left to right: `columns.len() - 1` columns.
    pub columns: Vec<f32>,
    /// Merged cells, as grid row and column ranges, none overlapping another.
    pub spans: Vec<TableSpan>,
    /// Whether each row is part of the column header.
    pub header: Vec<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSpan {
    pub rows: Range<usize>,
    pub columns: Range<usize>,
}

impl VisionTable {
    /// The grid the objects describe, or `None` without two rows and two columns that partition a table.
    pub(crate) fn from_objects(region: usize, objects: &[TableObject]) -> Option<Self> {
        let rows = boundaries(bands(objects, TableClass::Row, 1))?;
        let columns = boundaries(bands(objects, TableClass::Column, 0))?;
        if !(3..=MAX_TABLE_ROWS + 1).contains(&rows.len()) || !(3..=MAX_TABLE_COLUMNS + 1).contains(&columns.len()) {
            return None;
        }
        let covered = |lines: &[f32], from: f32, to: f32| -> Range<usize> {
            let hit: Vec<usize> =
                (0..lines.len() - 1).filter(|&i| to.min(lines[i + 1]) - from.max(lines[i]) >= COVERED * (lines[i + 1] - lines[i])).collect();
            match (hit.first(), hit.last()) {
                (Some(&a), Some(&b)) => a..b + 1,
                _ => 0..0,
            }
        };
        let mut header = vec![false; rows.len() - 1];
        for object in objects.iter().filter(|o| o.class == TableClass::ColumnHeader) {
            for row in covered(&rows, object.bounds[1], object.bounds[3]) {
                header[row] = true;
            }
        }
        let mut merged: Vec<&TableObject> =
            objects.iter().filter(|o| matches!(o.class, TableClass::SpanningCell | TableClass::ProjectedRowHeader)).collect();
        merged.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        let mut spans: Vec<TableSpan> = Vec::new();
        for object in merged {
            let span_rows = covered(&rows, object.bounds[1], object.bounds[3]);
            // A projected row header is a row of its own read across the whole table (§3.2).
            let span_columns = if object.class == TableClass::ProjectedRowHeader {
                0..columns.len() - 1
            } else {
                covered(&columns, object.bounds[0], object.bounds[2])
            };
            let cells = span_rows.len() * span_columns.len();
            let clashes = spans.iter().any(|s| overlaps(&s.rows, &span_rows) && overlaps(&s.columns, &span_columns));
            if cells > 1 && !clashes {
                spans.push(TableSpan { rows: span_rows, columns: span_columns });
            }
        }
        Some(Self { region, rows, columns, spans, header })
    }

    /// The bounds of the whole grid as `[x0, y0, x1, y1]`.
    pub fn bounds(&self) -> [f32; 4] {
        let (x, y) = (&self.columns, &self.rows);
        [x[0], y[0], x[x.len() - 1], y[y.len() - 1]]
    }
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// The boxes of one class along `axis` (0: x, 1: y), the most confident first, without duplicates, in page order.
fn bands(objects: &[TableObject], class: TableClass, axis: usize) -> Vec<[f32; 2]> {
    let mut found: Vec<&TableObject> = objects.iter().filter(|o| o.class == class && o.bounds[axis + 2] > o.bounds[axis]).collect();
    found.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept: Vec<[f32; 2]> = Vec::new();
    for object in found {
        let band = [object.bounds[axis], object.bounds[axis + 2]];
        let duplicate = kept.iter().any(|k| band[1].min(k[1]) - band[0].max(k[0]) > DUPLICATE * (band[1] - band[0]).min(k[1] - k[0]));
        if !duplicate {
            kept.push(band);
        }
    }
    kept.sort_by(|a, b| (a[0] + a[1]).total_cmp(&(b[0] + b[1])));
    kept
}

/// Partition lines between consecutive bands: the outer edges, then the middle of each gap or overlap.
fn boundaries(bands: Vec<[f32; 2]>) -> Option<Vec<f32>> {
    let (first, last) = (bands.first()?, bands.last()?);
    let mut lines = vec![first[0]];
    lines.extend(bands.windows(2).map(|w| (w[0][1] + w[1][0]) * 0.5));
    lines.push(last[1]);
    (lines.iter().all(|v| v.is_finite()) && lines.windows(2).all(|w| w[0] < w[1])).then_some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(class: TableClass, confidence: f32, bounds: [f32; 4]) -> TableObject {
        TableObject { class, confidence, bounds }
    }

    #[test]
    fn rows_columns_spans_and_headers_make_one_partition() {
        let mut objects = vec![
            object(TableClass::Row, 0.9, [0.0, 0.0, 300.0, 20.0]),
            object(TableClass::Row, 0.9, [0.0, 19.0, 300.0, 40.0]),
            // The same row again, less sure: dropped.
            object(TableClass::Row, 0.6, [0.0, 21.0, 300.0, 39.0]),
            object(TableClass::Row, 0.9, [0.0, 42.0, 300.0, 60.0]),
            object(TableClass::Column, 0.9, [0.0, 0.0, 100.0, 60.0]),
            object(TableClass::Column, 0.9, [100.0, 0.0, 200.0, 60.0]),
            object(TableClass::Column, 0.9, [200.0, 0.0, 300.0, 60.0]),
            object(TableClass::ColumnHeader, 0.9, [0.0, 0.0, 300.0, 18.0]),
            object(TableClass::SpanningCell, 0.8, [100.0, 0.0, 300.0, 20.0]),
            // Overlaps the span above: dropped.
            object(TableClass::SpanningCell, 0.7, [0.0, 0.0, 200.0, 40.0]),
            object(TableClass::ProjectedRowHeader, 0.8, [0.0, 41.0, 120.0, 60.0]),
        ];
        let table = VisionTable::from_objects(3, &objects);
        let Some(table) = table else { panic!("a three by three grid") };
        assert_eq!(table.rows, [0.0, 19.5, 41.0, 60.0]);
        assert_eq!(table.columns, [0.0, 100.0, 200.0, 300.0]);
        assert_eq!(table.header, [true, false, false]);
        assert_eq!(table.spans, [TableSpan { rows: 0..1, columns: 1..3 }, TableSpan { rows: 2..3, columns: 0..3 }]);
        // One column is no table.
        objects.retain(|o| o.class != TableClass::Column || o.bounds[0] == 0.0);
        assert!(VisionTable::from_objects(3, &objects).is_none());
    }
}
