//! Model table grids in displayed page points. The PDF supplies the glyphs.

use std::ops::Range;

/// The largest grid accepted, as the structure tree's table reader and the ruled-grid reader bound theirs.
pub(crate) const MAX_TABLE_ROWS: usize = 128;
pub(crate) const MAX_TABLE_COLUMNS: usize = 64;
/// The longer side, in pixels, of the crops a structure recognizer reads (the training size of the supported model).
pub(crate) const TABLE_EDGE: u32 = 488;
/// Points of page around a detected table region included in its crop, so ruling and edge text are whole.
pub(crate) const TABLE_MARGIN: f32 = 5.0;
/// Maximum crop inferences on one page, including any second attempts.
pub(crate) const MAX_TABLE_CROPS: usize = 8;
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
    pub(crate) fn valid_grid(&self) -> bool {
        self.span_map().is_some()
    }

    /// Validate the partition once and index its merged cells by grid position.
    pub(crate) fn span_map(&self) -> Option<Vec<Option<&TableSpan>>> {
        let axis =
            |lines: &[f32], max| (2..=max + 1).contains(&lines.len()) && lines.iter().all(|v| v.is_finite()) && lines.windows(2).all(|w| w[0] < w[1]);
        (axis(&self.rows, MAX_TABLE_ROWS)
            && axis(&self.columns, MAX_TABLE_COLUMNS)
            && self.header.len() == self.rows.len() - 1
            && self.spans.len() <= (self.rows.len() - 1) * (self.columns.len() - 1)
            && self
                .spans
                .iter()
                .all(|s| !s.rows.is_empty() && s.rows.end < self.rows.len() && !s.columns.is_empty() && s.columns.end < self.columns.len()))
        .then_some(())?;
        let width = self.columns.len() - 1;
        let mut spans = vec![None; width * (self.rows.len() - 1)];
        for span in &self.spans {
            for r in span.rows.clone() {
                for c in span.columns.clone() {
                    if spans[r * width + c].replace(span).is_some() {
                        return None;
                    }
                }
            }
        }
        Some(spans)
    }

    /// The bounds of the whole grid as `[x0, y0, x1, y1]`.
    pub fn bounds(&self) -> [f32; 4] {
        let (x, y) = (&self.columns, &self.rows);
        [x[0], y[0], x[x.len() - 1], y[y.len() - 1]]
    }
}
