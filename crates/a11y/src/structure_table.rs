//! The grid of a table being walked: how wide each row is, given the spans of the rows above.

/// Columns `start..end` that a row span covers, with the rows still to come after this one.
#[derive(Clone, Copy, Debug)]
struct Run {
    start: usize,
    end: usize,
    rows: usize,
}

/// The end of the run that covers `col`, if one does. `cursor` is the first run that can still
/// cover a column from `col` on, so callers must ask for columns in non-decreasing order.
fn covered_end(carry: &[Run], cursor: &mut usize, col: usize) -> Option<usize> {
    while carry.get(*cursor).is_some_and(|r| r.end <= col) {
        *cursor += 1;
    }
    carry.get(*cursor).filter(|r| r.start <= col).map(|r| r.end)
}

/// The runs that reach into the next row: `carry` one row shorter, merged with this row's `row`
/// runs. A column takes the longer of the two. Both inputs are sorted and disjoint.
fn carry_into_next_row(carry: &[Run], row: &[Run]) -> Vec<Run> {
    let mut points: Vec<usize> = carry.iter().chain(row).flat_map(|r| [r.start, r.end]).collect();
    points.sort_unstable();
    points.dedup();
    let mut out: Vec<Run> = Vec::new();
    let (mut a, mut b) = (0, 0);
    for pair in points.windows(2) {
        let &[from, to] = pair else { continue };
        while carry.get(a).is_some_and(|r| r.end <= from) {
            a += 1;
        }
        while row.get(b).is_some_and(|r| r.end <= from) {
            b += 1;
        }
        let before = carry.get(a).filter(|r| r.start <= from).map_or(0, |r| r.rows.saturating_sub(1));
        let here = row.get(b).filter(|r| r.start <= from).map_or(0, |r| r.rows);
        let rows = before.max(here);
        if rows == 0 {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end == from && last.rows == rows => last.end = to,
            _ => out.push(Run { start: from, end: to, rows }),
        }
    }
    out
}

/// A table that is open: the widths of its rows, and the spans that reach into later rows.
pub(crate) struct Table {
    /// Its position among the open elements: the number of elements around it.
    pub(crate) depth: usize,
    /// A header cell (TH) is in one of its rows.
    pub(crate) has_th: bool,
    /// The narrowest and the widest row so far, in columns.
    pub(crate) range: Option<(usize, usize)>,
    /// Columns that spans from earlier rows still cover. Sorted and disjoint.
    carry: Vec<Run>,
    /// The current row: the column its next cell may start in, the cursor into `carry`, and the
    /// spans its cells start (these carry into the next row).
    col: usize,
    cursor: usize,
    starts: Vec<Run>,
}

impl Table {
    pub(crate) fn new(depth: usize) -> Table {
        Table { depth, has_th: false, range: None, carry: Vec::new(), col: 0, cursor: 0, starts: Vec::new() }
    }

    pub(crate) fn start_row(&mut self) {
        self.col = 0;
        self.cursor = 0;
        self.starts.clear();
    }

    /// Places a cell in the current row, at the first column that no earlier row covers.
    pub(crate) fn place(&mut self, col_span: usize, row_span: usize) {
        let mut start = self.col;
        while let Some(end) = covered_end(&self.carry, &mut self.cursor, start) {
            start = end;
        }
        let end = start.saturating_add(col_span);
        if row_span > 1 {
            self.starts.push(Run { start, end, rows: row_span.saturating_sub(1) });
        }
        self.col = end;
    }

    /// Ends the current row. Its width is where its cells end, plus any span from earlier rows
    /// that runs on past them.
    pub(crate) fn end_row(&mut self) {
        let mut width = self.col;
        while let Some(end) = covered_end(&self.carry, &mut self.cursor, width) {
            width = end;
        }
        self.range = Some(match self.range {
            None => (width, width),
            Some((narrow, wide)) => (narrow.min(width), wide.max(width)),
        });
        self.carry = carry_into_next_row(&self.carry, &self.starts);
        self.starts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The column-by-column computation that the check used before it streamed: each row's width,
    /// as the (narrowest, widest) range over the rows. Rows are lists of (ColSpan, RowSpan).
    fn dense_range(rows: &[Vec<(usize, usize)>]) -> Option<(usize, usize)> {
        let mut carry: Vec<usize> = Vec::new();
        let mut widths = Vec::new();
        for row in rows {
            let mut col = 0;
            let mut next: Vec<usize> = carry.iter().map(|n| n.saturating_sub(1)).collect();
            for &(cs, rs) in row {
                while col < carry.len() && carry[col] > 0 {
                    col += 1;
                }
                if next.len() < col + cs {
                    next.resize(col + cs, 0);
                }
                for n in next.iter_mut().skip(col).take(cs) {
                    *n = (*n).max(rs - 1);
                }
                col += cs;
            }
            while col < carry.len() && carry[col] > 0 {
                col += 1;
            }
            widths.push(col);
            carry = next;
        }
        Some((*widths.iter().min()?, *widths.iter().max()?))
    }

    /// A small deterministic generator, so the random tables are the same on every run.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as usize) % n
        }
    }

    #[test]
    fn spans_carry_into_later_rows_like_the_dense_computation() {
        let mut rng = Lcg(7);
        for _ in 0..4_000 {
            let mut rows = Vec::new();
            for _ in 0..1 + rng.below(6) {
                let mut row = Vec::new();
                for _ in 0..rng.below(6) {
                    row.push((1 + rng.below(12), 1 + rng.below(5)));
                }
                rows.push(row);
            }
            let mut table = Table::new(0);
            for row in &rows {
                table.start_row();
                for &(cs, rs) in row {
                    table.place(cs, rs);
                }
                table.end_row();
            }
            assert_eq!(table.range, dense_range(&rows), "{rows:?}");
        }
    }
}
