// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Table columns and the columns each cell of a row covers (XFA 3.3, "Tables", pp. 327-331).

use super::{ColSpan, Ctx, Layout, Layouter, MAX_MEASURES, Node, SomIndices, Subform, Ui, Value};

/// Choices XFA 3.3 leaves open in table layout and growable fields, each defaulting to the
/// reading this crate takes as the best guess.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TableOptions {
    pub row_direction: RowDirection,
    pub spanning_cells: SpanningCells,
    pub empty_field_width: EmptyFieldWidth,
}

impl TableOptions {
    pub fn with_row_direction(mut self, v: RowDirection) -> Self {
        self.row_direction = v;
        self
    }

    pub fn with_spanning_cells(mut self, v: SpanningCells) -> Self {
        self.spanning_cells = v;
        self
    }

    pub fn with_empty_field_width(mut self, v: EmptyFieldWidth) -> Self {
        self.empty_field_width = v;
        self
    }
}

/// Which way a `row` lays its cells. The "Tables" section (pp. 327-328, Example 8.47) has `row`
/// left to right and `rl-row` right to left; the `layout` attribute's reference (p. 846) lists
/// no `rl-row` and has `row` cells right to left. `rl-row` is right to left either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowDirection {
    /// The "Tables" section: `row` left to right.
    #[default]
    TablesSection,
    /// The `layout` reference: `row` right to left as well.
    LayoutReference,
}

impl RowDirection {
    /// Whether a row of `layout` puts its first cell in the rightmost column.
    pub(super) fn right_to_left(self, layout: Layout) -> bool {
        layout == Layout::RlRow || (self == RowDirection::LayoutReference && layout == Layout::Row)
    }
}

/// Whether a cell spanning several fitted columns widens them. The "Tables" section fits a
/// column to its cells (p. 328) and does not say how a spanning cell's width is shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpanningCells {
    /// Only cells covering one column size it; a spanning cell takes the columns it covers.
    #[default]
    OneColumnCellsOnly,
    /// A spanning cell wider than its columns adds what it lacks evenly to its fitted ones.
    Widen,
}

/// How wide an empty text, numeric or date field without `w` is. "Growable Containers"
/// (pp. 275-277) sizes it by its content and is silent when there is none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmptyFieldWidth {
    /// Its margins, widget padding and a caption beside it, as if it held an empty line, or its
    /// `minW` if wider: room enough to make the widget the user types into.
    #[default]
    Frame,
    /// Its `minW`, else nothing but its margins. Without either, the field is too narrow for a
    /// widget and is not shown.
    MinW,
}

/// Most columns a table is given: more would only be cells the row has no room for.
const MAX_COLUMNS: usize = 256;

/// The shown cells of `row` as (child index, first column, columns covered), left to right in
/// the row's own order, for a table of `ncols` columns. A cell spanning the rest of the row
/// (`colSpan="-1"`) covers every column left, at least one, and the cells after it are not
/// shown.
pub(super) fn spans(row: &Subform, ncols: usize) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    let mut col = 0usize;
    for (i, k) in row.children.iter().enumerate() {
        if !k.common().presence.occupies() {
            continue;
        }
        match k.common().col_span {
            ColSpan::Columns(n) => {
                let n = n.max(1);
                out.push((i, col, n));
                col = col.saturating_add(n);
            }
            ColSpan::Rest => {
                out.push((i, col, ncols.saturating_sub(col).max(1)));
                break;
            }
        }
    }
    out
}

/// [`spans`] with each first column counted from the table's left edge: a right-to-left row's
/// first cell covers the table's last columns (XFA 3.3, "Tables", p. 328). In such a row a cell
/// reaching past the table's `ncols` covers the columns it has left, from the first; a cell
/// starting past them keeps its row-order column.
pub(super) fn physical_spans(row: &Subform, ncols: usize, right_to_left: bool) -> Vec<(usize, usize, usize)> {
    spans(row, ncols)
        .into_iter()
        .map(|(i, col, n)| match col.checked_add(n) {
            Some(end) if right_to_left && end <= ncols => (i, ncols - end, n),
            _ if right_to_left && col < ncols => (i, 0, ncols - col),
            _ => (i, col, n),
        })
        .collect()
}

/// How many columns `row`'s cells take, a cell spanning the rest of the row counting as one.
/// With `listed` columns listed, the last cell counts one column however many it spans: a span
/// past the listed columns covers the ones there are.
fn row_columns(row: &Subform, listed: usize) -> usize {
    spans(row, 0).last().map_or(0, |&(_, col, n)| col.saturating_add(if listed > 0 { 1 } else { n }))
}

/// What fits the open columns (those `widths` leaves open) into what the listed ones leave of
/// `room`: each asks for its `fitted` width, a column nothing sized (`None`) for an even share
/// of that room. Columns asking for no more than a fair share of what is left get what they ask;
/// the rest share the remainder evenly (and their cells wrap to it).
fn share_what_is_left(widths: &[Option<f64>], fitted: &[Option<f64>], room: f64) -> Vec<f64> {
    let listed: f64 = widths.iter().flatten().map(|w| w.max(0.0)).sum();
    let mut left = (room - listed).max(0.0);
    let open: Vec<usize> = (0..widths.len()).filter(|&c| widths.get(c).is_some_and(Option::is_none)).collect();
    let even = left / open.len().max(1) as f64;
    let ask = |c: usize| fitted.get(c).copied().flatten().map_or(even, |f| f.max(0.0));
    let mut out = vec![0.0; widths.len()];
    let mut rest = open;
    // Each pass settles at least one column, so this ends within `MAX_COLUMNS` passes.
    while !rest.is_empty() {
        let fair = left / rest.len() as f64;
        let (fit, over): (Vec<usize>, Vec<usize>) = rest.iter().partition(|&&c| ask(c) <= fair);
        if fit.is_empty() {
            for &c in &over {
                if let Some(o) = out.get_mut(c) {
                    *o = fair;
                }
            }
            break;
        }
        for &c in &fit {
            if let Some(o) = out.get_mut(c) {
                *o = ask(c);
                left = (left - ask(c)).max(0.0);
            }
        }
        rest = over;
    }
    out
}

/// The widest horizontal margins of table `sf`'s rows: the columns sit inside them.
fn row_margin(sf: &Subform) -> f64 {
    rows(sf).map(|(_, _, r)| r.common.margin.horizontal()).fold(0.0, f64::max)
}

/// What a cell asks of a column it covers alone when fitting it.
enum CellFit {
    /// Nothing: it shows nothing (an empty `draw`).
    Empty,
    /// An even share: without a width it takes whatever it is given.
    Fills,
    /// Its measured width.
    Content,
}

/// How cell `k` fits its column: a cell with a width (or `maxW`), a container, text, a line, a
/// growable field, a check box or a captioned button is as wide as its content.
fn cell_fit(k: &Node) -> CellFit {
    let c = k.common();
    if c.w.is_some() || c.max_w.is_some() {
        return CellFit::Content;
    }
    match k {
        Node::Draw(d) => match &d.value {
            Value::Line { .. } => CellFit::Content,
            Value::Text(_) | Value::Rich(_) | Value::Empty if d.value.is_empty() => CellFit::Empty,
            Value::Text(_) | Value::Rich(_) => CellFit::Content,
            _ => CellFit::Fills,
        },
        Node::Field(f) if f.ui == Ui::Button => {
            if f.caption.as_ref().is_some_and(|cap| !cap.value.is_empty()) {
                CellFit::Content
            } else {
                CellFit::Fills
            }
        }
        Node::Field(f) if f.ui == Ui::CheckButton || f.grows_in_width() => CellFit::Content,
        Node::Field(_) => CellFit::Fills,
        _ => CellFit::Content,
    }
}

/// The rows of table `sf`: each one's index among `sf`'s children, its node and its subform.
fn rows(sf: &Subform) -> impl Iterator<Item = (usize, &Node, &Subform)> {
    sf.children.iter().enumerate().filter_map(|(i, c)| match c {
        Node::Subform(r) if r.layout.is_row() && r.common.presence.occupies() => Some((i, c, r.as_ref())),
        _ => None,
    })
}

impl Layouter<'_> {
    /// Every instance of table `sf`'s rows, in order, each with its own context: as many as are
    /// drawn, so a value in any of them can widen its column. `ctx` is the table's own.
    /// Each row has at most [`MAX_INSTANCES`](crate::layout::MAX_INSTANCES) instances,
    /// and every cell measured over them spends the measurement budget in [`Self::size_at`].
    /// Built one at a time, each one spending the budget too, so the walk stops once the budget
    /// is spent, however few of its cells are measured.
    fn row_instances<'s>(&'s self, sf: &'s Subform, ctx: &'s Ctx) -> impl Iterator<Item = (&'s Subform, Ctx)> + 's {
        let sibs = SomIndices::of(&sf.children);
        rows(sf)
            .flat_map(move |(ri, node, row)| {
                let first = sibs.at(ri);
                (0..self.instances(node, &ctx.som)).map(move |n| (row, first.saturating_add(n)))
            })
            .take_while(move |(row, _)| {
                // The instance and each cell visited in it.
                self.measures.set(self.measures.get().saturating_add(1).saturating_add(row.children.len()));
                self.measures.get() <= MAX_MEASURES
            })
            .map(move |(row, n)| (row, ctx.with_som(&row.common, n)))
    }

    /// The widths of table `sf`'s columns within `inner_w`; `ctx` is the table's own. There are
    /// as many columns as `columnWidths` lists or the longest row's cells cover, whichever is
    /// more. A listed width is kept; a column listed as `-1`, or not listed at all, is as wide as
    /// the widest cell in it that covers that column alone (XFA 3.3 p. 328). A cell that doesn't
    /// size itself (a choice list, a signature, a picture without `w`) asks for an even share of
    /// what the listed columns leave, as does a column no such cell covers; an empty cell asks for
    /// nothing. When the open columns don't fit that room, [`share_what_is_left`] narrows only the
    /// widest. The columns sit inside the rows' margins. A row outside a table has one column, all
    /// of `inner_w`.
    pub(super) fn columns(&self, sf: &Subform, inner_w: f64, ctx: &Ctx, depth: usize) -> Vec<f64> {
        if sf.layout.is_row() {
            return vec![inner_w];
        }
        let listed = sf.column_widths.len();
        let ncols = rows(sf).map(|(_, _, r)| row_columns(r, listed)).fold(listed, usize::max).min(MAX_COLUMNS);
        let widths: Vec<Option<f64>> = (0..ncols).map(|c| sf.column_widths.get(c).copied().flatten()).collect();
        if widths.iter().all(Option::is_some) {
            return widths.into_iter().flatten().collect();
        }
        let room = (inner_w - row_margin(sf)).max(0.0);
        let even =
            (room - widths.iter().flatten().map(|w| w.max(0.0)).sum::<f64>()).max(0.0) / widths.iter().filter(|w| w.is_none()).count().max(1) as f64;
        let mut fitted: Vec<Option<f64>> = vec![None; ncols];
        for (row, rctx) in self.row_instances(sf, ctx) {
            let cell_sibs = SomIndices::of(&row.children);
            let avail = (inner_w - row.common.margin.horizontal()).max(1.0);
            for (i, col, n) in physical_spans(row, ncols, self.table.row_direction.right_to_left(row.layout)) {
                let open = widths.get(col).is_some_and(Option::is_none);
                if n != 1 || !open {
                    continue;
                }
                if let (Some(k), Some(slot)) = (row.children.get(i), fitted.get_mut(col)) {
                    let w = match cell_fit(k) {
                        CellFit::Empty => 0.0,
                        CellFit::Fills => even,
                        CellFit::Content => self.size_at(k, avail, &rctx, depth + 1, cell_sibs.at(i)).0,
                    };
                    *slot = Some(slot.unwrap_or(0.0).max(w));
                }
            }
        }
        if self.table.spanning_cells == SpanningCells::Widen {
            self.widen_for_spans(sf, &widths, &mut fitted, inner_w, ctx, depth);
        }
        let shares = share_what_is_left(&widths, &fitted, room);
        widths.into_iter().zip(shares).map(|(w, s)| w.unwrap_or(s)).collect()
    }

    /// [`SpanningCells::Widen`]: a cell covering several columns, some of them open, that is wider
    /// than its columns adds what it lacks evenly to its open ones, rows taken in order.
    fn widen_for_spans(&self, sf: &Subform, widths: &[Option<f64>], fitted: &mut [Option<f64>], inner_w: f64, ctx: &Ctx, depth: usize) {
        let is_open = |c: usize| widths.get(c).is_some_and(Option::is_none);
        for (row, rctx) in self.row_instances(sf, ctx) {
            let cell_sibs = SomIndices::of(&row.children);
            let avail = (inner_w - row.common.margin.horizontal()).max(1.0);
            for (i, col, n) in physical_spans(row, widths.len(), self.table.row_direction.right_to_left(row.layout)) {
                let cover = col..col.saturating_add(n).min(widths.len());
                let open = cover.clone().filter(|&c| is_open(c)).count();
                let Some(k) = row.children.get(i).filter(|_| n > 1 && open > 0) else { continue };
                let have: f64 = cover.clone().map(|c| widths.get(c).copied().flatten().or(fitted.get(c).copied().flatten()).unwrap_or(0.0)).sum();
                let need = self.size_at(k, avail, &rctx, depth + 1, cell_sibs.at(i)).0;
                if need > have {
                    let more = (need - have) / open as f64;
                    for c in cover.filter(|&c| is_open(c)) {
                        if let Some(f) = fitted.get_mut(c) {
                            *f = Some(f.unwrap_or(0.0) + more);
                        }
                    }
                }
            }
        }
    }

    /// How wide table `sf` is without a width of its own, within `avail_w`: its columns inside
    /// its rows' margins, or a child that isn't a row (a heading, a `subformSet` of rows) if wider.
    pub(super) fn table_width(&self, sf: &Subform, avail_w: f64, ctx: &Ctx, depth: usize) -> f64 {
        let cols = self.columns(sf, avail_w, ctx, depth);
        let rows_w = if cols.is_empty() { 0.0 } else { cols.iter().sum::<f64>() + row_margin(sf) };
        let sibs = SomIndices::of(&sf.children);
        let others = sf
            .children
            .iter()
            .enumerate()
            .filter(|(_, k)| k.common().presence.occupies() && !matches!(k, Node::Subform(r) if r.layout.is_row()))
            .map(|(i, k)| self.size_at(k, avail_w, ctx, depth + 1, sibs.at(i)).0)
            .fold(0.0, f64::max);
        rows_w.max(others).min(avail_w)
    }
}
