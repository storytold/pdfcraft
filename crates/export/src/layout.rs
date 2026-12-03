use std::collections::HashMap;

use super::typo::{UPRIGHT, same_line};

/// A paragraph of a page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub text: String,
    /// [x0, y0, x1, y1] on the displayed page in points (y up).
    pub rect: [f64; 4],
    /// Font size in points.
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    /// Text fill colour as sRGB components in 0..=1 (black when unknown).
    pub color: [f64; 3],
    /// Counterclockwise baseline angle in user space (degrees).
    pub rotation: f64,
    /// Whether the source had a word space just before (`[0]`) and just after (`[1]`) `text`,
    /// which `text` leaves out. A block that continues this one on its line is a run of the same
    /// paragraph, and these say whether a space separates them (#4158).
    pub space_around: [bool; 2],
    /// The font's `/BaseFont` (`ABCDEF+Arial-BoldMT`), empty when unknown; writers name its family
    /// ([`crate::font_family`]).
    pub font: String,
    /// The table cell a Tagged PDF puts this paragraph in; `None` for untagged text.
    pub cell: Option<CellTag>,
    /// The rows the page drew `text` in, when it drew several and they are known:
    /// [`crate::settle_breaks`] decides from them which breaks were wraps and rewrites `text`.
    pub rows: Vec<Row>,
    /// The box of each row the page drew the text in, top down (y up); empty when not known.
    pub row_boxes: Vec<[f64; 4]>,
    /// The boxes of the words on each of `row_boxes`' rows (y up); empty when not known. The
    /// spaces between them are the row's word spaces, which a justified line stretches.
    pub row_words: Vec<Vec<[f64; 4]>>,
    /// What each of `row_boxes`' rows measures in the PDF's own fonts ([`Natural`]); `None` for
    /// a row whose widths are not known, and empty when none are.
    pub row_natural: Vec<Option<Natural>>,
    /// The paragraph a Tagged PDF puts this text in (its structure element), `None` for untagged
    /// text: blocks of one paragraph are its runs, in their order, wherever they stand.
    pub element: Option<u32>,
    /// The heading level a Tagged PDF's structure gives the block: 1 to 6 for `H1` to `H6`, 0
    /// for a paragraph or any other type; `None` untagged.
    pub tag_level: Option<u8>,
}

/// What a row of text measures in the fonts the PDF sets it in (points): the advances of its
/// visible glyphs, the fonts' own widths (`/Widths` or `/W`, ISO 32000-2 §9.2.4 and §9.7.4.3)
/// times the size and horizontal scaling, without the character and word spacing and the `TJ`
/// adjustments the page adds; and the width of the font's own space, when the font declares one.
/// The row's box is how wide the page sets it, these how wide its glyphs are: the difference is
/// the spacing the page set it with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Natural {
    pub glyphs: f64,
    pub space: Option<f64>,
}

/// One row of a [`Block`]: its text, and the break before it (`None` for the first row).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub text: String,
    pub wrap: Option<Wrap>,
}

/// The break before a row, as the page drew it, on the displayed page in points (y up).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wrap {
    /// The row before the break.
    pub before: [f64; 4],
    /// The first word of the row after it.
    pub next_word: [f64; 4],
    /// `Some(true)`: a break typed on purpose; `Some(false)`: a wrap; `None`: unmarked, decided
    /// from the room the row had.
    pub marked: Option<bool>,
    /// The spaces a wrap consumed (0 between Chinese or Japanese characters).
    pub gap: usize,
}

/// Where a Tagged PDF puts a paragraph in a table (`Table` > `TR` > `TH`/`TD`, ISO 32000-2
/// §14.8.4.8.2), by the elements' object numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellTag {
    pub table: u32,
    pub row: u32,
    pub cell: u32,
    /// A `TH`.
    pub header: bool,
    /// How many rows and columns the cell spans (`/RowSpan`, `/ColSpan`); 0 reads as 1.
    pub row_span: u32,
    pub col_span: u32,
}

/// An image of a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// "png" or "jpg".
    pub ext: &'static str,
    /// Shared: a picture drawn in many places is held once.
    pub bytes: std::sync::Arc<[u8]>,
    pub rect: [f64; 4],
    /// Width and height before rotation, in points.
    pub size: [f64; 2],
    /// Counterclockwise rotation in user space (degrees).
    pub rotation: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub blocks: Vec<Block>,
    pub images: Vec<Image>,
    /// The colour the whole page is painted before its content (a page background), as sRGB
    /// components in 0..=1; `None` for a page with no background of its own.
    pub background: Option<[f64; 3]>,
    /// The ruled lines the page draws (horizontal and vertical strokes, thin filled bars), each
    /// as its box [x0, y0, x1, y1] on the displayed page in points (y up).
    pub rules: Vec<[f64; 4]>,
    /// The colour each of `rules` is painted in (sRGB, 0..=1), by index; `None`, or missing, when
    /// it isn't known. Word draws a table's borders in its rules' colour.
    pub rule_colors: Vec<Option<[f64; 3]>>,
    /// How thick each of `rules` is drawn (points), by index; missing when it isn't known.
    pub rule_widths: Vec<f64>,
    /// The opaque filled rectangles the page paints (bands, boxes, cell backgrounds), in painting
    /// order. Writers shade the paragraphs and table cells that sit on one.
    pub fills: Vec<Fill>,
    /// The other paths the page paints (curves, slanted lines, turned boxes: a pie's slices, a
    /// chart's lines), in painting order. Writers that can't draw them tell where a drawing is
    /// by them.
    pub paths: Vec<PathMark>,
}

/// A painted path that is neither a box nor a ruled line, by its bounds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PathMark {
    /// A box [x0, y0, x1, y1] on the displayed page in points (y up) that holds what it paints.
    pub rect: [f64; 4],
    /// The colour it is painted in (sRGB, 0..=1); `None` when it isn't a plain colour.
    pub color: Option<[f64; 3]>,
}

/// An opaque filled rectangle of a page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fill {
    /// [x0, y0, x1, y1] on the displayed page in points (y up).
    pub rect: [f64; 4],
    /// sRGB components in 0..=1.
    pub color: [f64; 3],
}

/// One cell of a detected table. `span` is how many grid columns the cell covers (a header
/// row that stretches over sub-columns).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    pub text: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    /// Text fill colour as sRGB components in 0..=1.
    pub color: [f64; 3],
    pub span: usize,
    /// The box of the cell's text [x0, y0, x1, y1] (y up); all zero for a cell padded to the grid.
    pub rect: [f64; 4],
    /// How many rows below this one the cell also covers (a header that spans two rows).
    pub rows_below: usize,
    /// The slot is covered by a cell of a row above (its `rows_below`): no text of its own.
    pub merged: bool,
    /// The PDF font of the cell's first text (`ABCDEF+Calibri-Bold`); empty for a padded cell.
    pub font: String,
    /// The cell's text as the runs the page sets it in, when they differ in font or style (a bold
    /// label before a sentence in the body face): their texts join to `text`. Empty when one
    /// style, the fields above, sets the whole cell.
    pub runs: Vec<CellRun>,
    /// The leading of the cell's lines (points), as the page sets them ([`cell_pitches`]); `None`
    /// for a cell of one line or whose lines are not known.
    pub pitch: Option<f64>,
}

/// A stretch of a cell's text in one font and style ([`Cell::runs`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CellRun {
    pub text: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    /// Text fill colour as sRGB components in 0..=1.
    pub color: [f64; 3],
    /// The PDF font (`ABCDEF+Calibri-Bold`).
    pub font: String,
}

impl CellRun {
    /// An empty run in the font and style of `b`.
    fn styled(b: &Block) -> Self {
        CellRun { text: String::new(), size: b.size, bold: b.bold, italic: b.italic, color: b.color, font: b.font.clone() }
    }

    /// Whether `other` is set in the same font and style.
    fn same_style(&self, other: &CellRun) -> bool {
        self.size == other.size && self.bold == other.bold && self.italic == other.italic && self.color == other.color && self.font == other.font
    }
}

/// Appends `text` in the style of `style` to `runs`, as part of the last run when that one is set
/// alike.
fn push_run(runs: &mut Vec<CellRun>, text: &str, style: &CellRun) {
    match runs.last_mut() {
        Some(last) if last.same_style(style) => last.text.push_str(text),
        _ if text.is_empty() => {}
        _ => runs.push(CellRun { text: text.to_string(), ..style.clone() }),
    }
}

/// `runs` as a cell keeps them ([`Cell::runs`]): none when one style sets them all.
fn cell_runs(runs: Vec<CellRun>) -> Vec<CellRun> {
    if runs.len() > 1 { runs } else { Vec::new() }
}

/// Appends block `b`'s text to `cell` after `sep`, keeping its style in the cell's runs.
pub(crate) fn join_cell(cell: &mut Cell, sep: &str, b: &Block) {
    let mut runs = std::mem::take(&mut cell.runs);
    if runs.is_empty() {
        runs.push(CellRun {
            text: cell.text.clone(),
            size: cell.size,
            bold: cell.bold,
            italic: cell.italic,
            color: cell.color,
            font: cell.font.clone(),
        });
    }
    let style = CellRun::styled(b);
    push_run(&mut runs, sep, &style);
    push_run(&mut runs, b.text.trim(), &style);
    cell.text.push_str(sep);
    cell.text.push_str(b.text.trim());
    cell.runs = cell_runs(runs);
    // The cell's box takes in the block's: its text is the cell's too. A padded cell has none.
    let r = cell.rect;
    let fits = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    if fits(&b.rect) {
        cell.rect =
            if r == [0.0; 4] || !fits(&r) { b.rect } else { [r[0].min(b.rect[0]), r[1].min(b.rect[1]), r[2].max(b.rect[2]), r[3].max(b.rect[3])] };
    }
}

/// A table detected from the page's text layout: rows of cells, and the left edge of each
/// grid column (user space, y up) so the writers can size the columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub rect: [f64; 4],
    pub cols: Vec<f64>,
    pub rows: Vec<Vec<Cell>>,
    /// `Some` when the page's ruled lines separate every pair of neighbouring cells, so the
    /// writers draw the inside borders; it holds which outer edges (top, left, bottom, right) the
    /// lines also draw, as only those get a border.
    pub ruled: Option<[bool; 4]>,
}

/// What goes into the output, in order.
pub(crate) enum Item<'a> {
    /// A paragraph's runs (at least one) and its heading level.
    Para(Vec<Run<'a>>, u8),
    /// Owned: tables are detected per page inside [`items`], so they cannot borrow.
    Table(Table),
    Img(&'a Image),
    PageBreak,
}

#[cfg(test)]
thread_local! {
    /// Entries read to find a font size's or a colour's slot, for the tests that keep it constant.
    pub(crate) static LOOKUP_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts `n` entries read by a lookup (tests only).
#[inline]
pub(crate) fn count_lookup_steps(_n: usize) {
    #[cfg(test)]
    LOOKUP_STEPS.with(|c| c.set(c.get().saturating_add(_n)));
}

/// The body text size: the size most of the document's characters are set in.
pub(crate) fn body_size(pages: &[Page]) -> f64 {
    // Sizes in first-seen order (which breaks ties), and where each one is in it.
    let mut by: Vec<(i64, usize)> = Vec::new();
    let mut slot: HashMap<i64, usize> = HashMap::new();
    for b in pages.iter().flat_map(|p| &p.blocks) {
        let k = (b.size * 2.0).round() as i64;
        count_lookup_steps(1);
        let i = *slot.entry(k).or_insert_with(|| {
            by.push((k, 0));
            by.len() - 1
        });
        if let Some(e) = by.get_mut(i) {
            e.1 = e.1.saturating_add(b.text.len());
        }
    }
    by.into_iter().max_by_key(|e| e.1).map_or(11.0, |e| e.0 as f64 / 2.0)
}

/// Heading level for a block: 1 for ≥ 1.6× the body size, 2 for ≥ 1.25×, 0 for body text. On a
/// page whose tags mark headings (`tags`), a tagged block's level is its tag's: `H1` is 1, `H2`
/// and deeper 2, and a tagged paragraph is body text however large it is set.
pub(crate) fn level(b: &Block, body: f64, tags: bool) -> u8 {
    if tags && let Some(l) = b.tag_level {
        return l.min(2);
    }
    let short = b.text.len() < 200;
    if short && b.size >= body * 1.6 {
        1
    } else if short && (b.size >= body * 1.25 || (b.bold && b.size >= body && b.text.len() < 80 && !b.text.ends_with('.'))) {
        2
    } else {
        0
    }
}

/// How far two cell left edges may drift (points) and still be the same grid column.
const COL_TOL: f64 = 4.0;

/// More grid columns than this isn't a table. It is Word's limit: a .docx whose table has 64 or
/// more columns doesn't open. It also bounds a table's size: every row is materialized to all
/// its columns, so a hostile page laid out as a staircase of blocks would otherwise make
/// (blocks / 2)² cells.
pub(crate) const MAX_COLS: usize = 63;

/// Two blocks in a row this close (as a fraction of their font size) are one line of running
/// text that changed font or colour, such as a link inside a sentence, not two table cells.
const INLINE_GAP: f64 = 0.5;

/// The widest gap (as a fraction of the font size) after a run-in lead ([`leads`]): a caption's
/// "Figure 2." is set an em space or less before its text.
const LEAD_GAP: f64 = 1.5;

/// Whether block `a` is a run-in lead of block `b` on its line ("Figure 2." before the caption's
/// text): a line's start in another weight or slant that ends in a full stop or a colon, and `b`
/// runs on over the rows below, starting where `a` starts, so `a` stands at the start of `b`'s
/// paragraph however wide the space after it is set. A table's cell never wraps back under the
/// cell before it.
fn leads(a: &Block, b: &Block) -> bool {
    let lead = first_row(a);
    let styled = a.bold != b.bold || a.italic != b.italic;
    styled
        && a.row_boxes.len() <= 1
        && a.text.trim_end().ends_with(['.', ':'])
        && b.row_boxes.len() > 1
        && lead[0].is_finite()
        && (b.rect[0] - lead[0]).abs() <= COL_TOL
}

/// How many blocks ending near a block's start are looked at to find the one it continues; a
/// page laid out so that many end at the same place stays quick.
const CONTINUATION_PROBE: usize = 64;

/// How far (as a fraction of the font size) the block before may end past where a block starts
/// and still be the one it continues: a slanted italic's box leans into the next word by about a
/// quarter of its size.
const OVERHANG: f64 = 0.3;

/// [`OVERHANG`] in points for a block of `size`: at least a point (rounding), at most six.
fn overhang(size: f64) -> f64 {
    if size.is_finite() { (OVERHANG * size).clamp(1.0, 6.0) } else { 1.0 }
}

/// The box of the first row `b` draws, and of its last: its own box when its rows are not known
/// (a block of one row). A paragraph that starts mid-line after a word in another style starts
/// there, though its box reaches back to the column's edge on the rows below.
pub(crate) fn first_row(b: &Block) -> [f64; 4] {
    b.row_boxes.first().copied().filter(|r| r.iter().all(|v| v.is_finite())).unwrap_or(b.rect)
}

/// See [`first_row`].
pub(crate) fn last_row(b: &Block) -> [f64; 4] {
    b.row_boxes.last().copied().filter(|r| r.iter().all(|v| v.is_finite())).unwrap_or(b.rect)
}

/// Where the ink of `b`'s last row ends: the right edge of its last word, when its words are
/// known. A row's box takes in the advance of a space it ends with, which is room and not ink: the
/// run after it may be set within that room (a `TJ` adjustment, an italic leaning back), and it
/// still starts after the row's last glyph. Otherwise, or past the box, the box's right edge.
fn ink_end(b: &Block) -> f64 {
    words_end(b).unwrap_or(last_row(b)[2])
}

/// Where the text of `b`'s last row ends: where its ink ends ([`ink_end`]) when its words are
/// known; otherwise the share of the row's width its characters take, less the spaces it ends
/// with, whose advance its box takes in. A leader's last dot and a list item's label end there.
pub(crate) fn text_end(b: &Block) -> f64 {
    let row = last_row(b);
    if let Some(end) = words_end(b) {
        return end;
    }
    let rows = b.row_boxes.len();
    let text = b.rows.last().filter(|_| rows > 1 && b.rows.len() == rows).map_or(b.text.as_str(), |r| r.text.as_str());
    let chars = text.chars().count();
    let kept = text.trim_end().chars().count();
    if chars == 0 {
        return row[2];
    }
    row[0] + (row[2] - row[0]).max(0.0) * kept as f64 / chars as f64
}

/// The right edge of the last word on `b`'s last row, when its words are known and it lies within
/// the row's box.
fn words_end(b: &Block) -> Option<f64> {
    let end = last_row(b)[2];
    let row = if b.row_words.len() == b.row_boxes.len().max(1) { b.row_words.last() } else { None };
    let words = row.into_iter().flatten().map(|w| w[2]).filter(|x| x.is_finite()).reduce(f64::max);
    words.filter(|x| *x <= end)
}

/// Per block, whether it continues another on the same line: it starts where that one ends (up to
/// [`INLINE_GAP`] later, or up to [`overhang`] before its last glyph ([`ink_end`]), as a slanted
/// italic leans into the word after it), so it is the same line of text running on (a link inside
/// a sentence, a superscript), not a cell of its own.
fn continuations(blocks: &[Block]) -> Vec<bool> {
    continued_from(blocks).into_iter().map(|from| from.is_some()).collect()
}

/// Whether block `b` continues block `a` on its line, as [`continued_from`] reads a line's runs:
/// both upright, `b`'s first row on the line of `a`'s last, starting from a lead's gap
/// ([`LEAD_GAP`]) after `a`'s last glyph ([`ink_end`]) to an [`overhang`] before it, and no more
/// than [`INLINE_GAP`] of its size after `a`'s box ends, or after a run-in lead ([`leads`]).
pub(crate) fn continues(a: &Block, b: &Block) -> bool {
    if a.rotation.abs() > UPRIGHT || b.rotation.abs() > UPRIGHT {
        return false;
    }
    let (start, end, ink) = (first_row(b), last_row(a), ink_end(a));
    start[0] - LEAD_GAP * b.size <= ink
        && ink <= start[0] + overhang(b.size)
        && same_line(end, start)
        && (start[0] - end[2] <= INLINE_GAP * b.size || leads(a, b))
}

/// Per block, the block it continues on the same line (see [`continuations`]): of those it could
/// continue, the one that ends nearest to where it starts. A list item's text continues its
/// bullet, a tab stop before it (`flow::bullet_items`).
fn continued_from(blocks: &[Block]) -> Vec<Option<usize>> {
    // A block continues another's last row with its first, starting past that row's ink.
    let mut by_end: Vec<(f64, usize)> = blocks.iter().enumerate().map(|(i, b)| (ink_end(b), i)).collect();
    by_end.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut from: Vec<Option<usize>> = blocks
        .iter()
        .enumerate()
        .map(|(bi, b)| {
            if b.rotation.abs() > UPRIGHT {
                return None;
            }
            let start = first_row(b);
            // The blocks ending from a lead's gap before `b` starts to an overhang past it, nearest
            // first (in `total_cmp`'s order, as `by_end` is sorted).
            let (lo, hi) = (start[0] - LEAD_GAP * b.size, start[0] + overhang(b.size));
            let k = by_end.partition_point(|(end, _)| end.total_cmp(&lo).is_lt());
            let j = by_end.partition_point(|(end, _)| end.total_cmp(&hi).is_le());
            by_end
                .get(k..j)
                .unwrap_or_default()
                .iter()
                .rev()
                .take(CONTINUATION_PROBE)
                .filter_map(|(_, ai)| blocks.get(*ai).filter(|_| *ai != bi).map(|a| (*ai, last_row(a), a)))
                .filter(|(_, _, a)| continues(a, b))
                .min_by(|(_, a, _), (_, c, _)| (a[2] - start[0]).abs().total_cmp(&(c[2] - start[0]).abs()))
                .map(|(ai, _, _)| ai)
        })
        .collect();
    justified_runs(blocks, &mut from);
    leader_runs(blocks, &mut from);
    for (bullet, text) in super::flow::bullet_items(blocks).into_iter().chain(super::flow::wrapped_label_items(blocks)) {
        if let Some(slot @ None) = from.get_mut(text) {
            *slot = Some(bullet);
        }
    }
    from
}

/// The widest gap (as a fraction of the font size) a justified line may stretch a word space to.
/// A wider gap is a column's or a cell's.
pub(crate) const JUSTIFIED_GAP: f64 = 1.0;

/// How much wider than the line's own word spaces (their median) a gap between two runs may be
/// and still be one of them: the spaces of a justified line are stretched alike, give or take
/// rounding and a glyph's side bearing.
const SPACE_SLACK: f64 = 1.3;

/// [`SPACE_SLACK`] after a run that ends a sentence or a clause (`flow::ends_sentence`):
/// typesetters set the space after a full stop, a colon or a semicolon wider than a word space
/// (TeX's space factors stretch it 1.5 to 3 times as much after `;`, `:` and `.`), and a
/// justified line stretches it more.
const SENTENCE_SLACK: f64 = 2.0;

/// At least this many word spaces on a line say how wide it sets them.
const MIN_SPACES: usize = 2;

/// How many rows near a line are looked at to measure it or to find its neighbours' edges; a page
/// with many rows on one line stays quick.
const LINE_PROBE: usize = 256;

/// How close (points) a run must start to where a neighbouring line starts to stand on that
/// line's column edge.
pub(crate) const EDGE_TOL: f64 = 1.0;

/// How many line heights above or below a line its neighbours, whose edges make a column, are
/// looked for.
const EDGE_REACH: f64 = 3.0;

/// The rows of a page's blocks, by their vertical middle: `(middle, block, row, box)`.
struct Rows(Vec<(f64, usize, usize, [f64; 4])>);

impl Rows {
    fn new(blocks: &[Block]) -> Self {
        let mut rows: Vec<(f64, usize, usize, [f64; 4])> = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| b.rotation.abs() <= UPRIGHT)
            .flat_map(|(bi, b)| {
                let boxes = if b.row_boxes.is_empty() { std::slice::from_ref(&b.rect) } else { b.row_boxes.as_slice() };
                boxes.iter().enumerate().map(move |(ri, r)| (0.5 * (r[1] + r[3]), bi, ri, *r))
            })
            .filter(|(m, _, _, r)| m.is_finite() && r.iter().all(|v| v.is_finite()))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        Rows(rows)
    }

    /// The rows whose middle lies from `lo` to `hi`, at most [`LINE_PROBE`] of them.
    fn between(&self, lo: f64, hi: f64) -> impl Iterator<Item = &(f64, usize, usize, [f64; 4])> {
        let k = self.0.partition_point(|(m, ..)| m.total_cmp(&lo).is_lt());
        self.0.get(k..).unwrap_or_default().iter().take_while(move |(m, ..)| *m <= hi).take(LINE_PROBE)
    }
}

/// The width of the word spaces on the line that block `bi`'s first row is on, measured on the
/// rows set beside that row on its line (those reached from it across gaps of up to
/// [`JUSTIFIED_GAP`] of `size`) and on the row itself: the widest of their own word spaces (each
/// row's median, over the rows with at least [`MIN_SPACES`] of them). A formula's thin spaces are
/// narrower than the line's, so the widest row tells. Rows without a letter or a digit (leader
/// dots) space their own marks and are left out. When no row says, the gaps between the rows
/// tell, if there are at least [`MIN_SPACES`] of them and they are alike. `None` otherwise.
fn line_space(blocks: &[Block], rows: &Rows, bi: usize, size: f64) -> Option<f64> {
    let row = first_row(blocks.get(bi)?);
    let overlaps = |r: &[f64; 4]| same_line(*r, row);
    let mut line: Vec<(usize, usize, [f64; 4])> =
        rows.between(row[1], row[3]).filter(|(.., r)| overlaps(r)).map(|&(_, bi, ri, r)| (bi, ri, r)).collect();
    line.sort_by(|a, b| a.2[0].total_cmp(&b.2[0]));
    // The rows joined to `row` by gaps a justified line can have: the line is split where a gap
    // is wider, and the piece that holds `row` is kept.
    let reach = JUSTIFIED_GAP * size;
    let mut pieces: Vec<Vec<(usize, usize, f64)>> = Vec::new();
    let mut end = f64::NEG_INFINITY;
    for (b, ri, r) in line {
        // Each row with the gap before it on the line.
        let gap = r[0] - end;
        match pieces.last_mut() {
            Some(piece) if gap <= reach => piece.push((b, ri, gap)),
            _ => pieces.push(vec![(b, ri, f64::NAN)]),
        }
        end = end.max(r[2]);
    }
    let piece = pieces.iter().find(|piece| piece.iter().any(|&(b, ri, _)| (b, ri) == (bi, 0)))?;
    let own = piece
        .iter()
        .filter_map(|&(b, ri, _)| {
            let block = blocks.get(b)?;
            let text = block.rows.get(ri).map_or(block.text.as_str(), |r| r.text.as_str());
            if !text.chars().any(char::is_alphanumeric) {
                return None;
            }
            let mut words: Vec<[f64; 4]> = block.row_words.get(ri)?.iter().copied().filter(|w| w.iter().all(|v| v.is_finite())).collect();
            words.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let mut spaces: Vec<f64> = words.windows(2).filter_map(|w| Some(w.get(1)?[0] - w.first()?[2])).filter(|g| *g > 0.0).collect();
            spaces.sort_by(f64::total_cmp);
            spaces.get(spaces.len() / 2).copied().filter(|_| spaces.len() >= MIN_SPACES)
        })
        .reduce(f64::max);
    // A line of runs with no word spaces of their own (code words, each a run in its monospace
    // font, with the commas between them) shows its spaces only between its runs: the gaps a
    // justified line stretched alike, more than an inline gap each.
    own.or_else(|| {
        let gaps: Vec<f64> = piece.iter().map(|&(.., gap)| gap).filter(|g| *g > INLINE_GAP * size).collect();
        let (lo, hi) = gaps.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), g| (lo.min(*g), hi.max(*g)));
        (gaps.len() >= MIN_SPACES && hi <= SPACE_SLACK * lo).then_some(hi)
    })
}

/// Whether `start` (a run's first row) starts where a line near it starts: the run stands on a
/// column's or a cell's edge, so the gap before it is a column gap however wide the line's word
/// spaces are. A line starts at a block's first row unless that block continues another on its
/// line (`from`), and at each of its later rows.
fn on_column_edge(rows: &Rows, from: &[Option<usize>], start: [f64; 4]) -> bool {
    let height = start[3] - start[1];
    let middle = 0.5 * (start[1] + start[3]);
    if !(height.is_finite() && height > 0.0) {
        return false;
    }
    rows.between(middle - EDGE_REACH * height, middle + EDGE_REACH * height).any(|&(m, bi, ri, r)| {
        (m - middle).abs() >= 0.5 * height && (ri > 0 || from.get(bi).is_some_and(Option::is_none)) && (r[0] - start[0]).abs() <= EDGE_TOL
    })
}

/// Joins the runs a justified line set apart ([`continued_from`]'s second pass). Justifying a line
/// stretches each of its word spaces alike, so a run in another font (a code word, a formula, small
/// capitals) can stand more than [`INLINE_GAP`] after the run before it. A block no run continues
/// yet continues the run ending nearest before it on its line, up to [`JUSTIFIED_GAP`] before, when
/// that gap is no wider than the line's own word spaces ([`line_space`]) and the block doesn't
/// start on a column edge that lines near it start on ([`on_column_edge`]).
fn justified_runs(blocks: &[Block], from: &mut [Option<usize>]) {
    let rows = Rows::new(blocks);
    let first: Vec<Option<usize>> = from.to_vec();
    let mut by_end: Vec<(f64, usize)> = blocks.iter().enumerate().map(|(i, b)| (last_row(b)[2], i)).collect();
    by_end.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (bi, b) in blocks.iter().enumerate() {
        if first.get(bi).is_none_or(Option::is_some) || b.rotation.abs() > UPRIGHT || !(b.size.is_finite() && b.size > 0.0) {
            continue;
        }
        let start = first_row(b);
        let overlaps = |r: &[f64; 4]| same_line(*r, start);
        // The block ending nearest before `b` on its line, more than an inline gap before it.
        let (lo, hi) = (start[0] - JUSTIFIED_GAP * b.size, start[0] - INLINE_GAP * b.size);
        let k = by_end.partition_point(|(end, _)| end.total_cmp(&lo).is_lt());
        let j = by_end.partition_point(|(end, _)| end.total_cmp(&hi).is_lt());
        let Some((ai, gap)) = by_end
            .get(k..j)
            .unwrap_or_default()
            .iter()
            .rev()
            .take(CONTINUATION_PROBE)
            .filter(|(_, ai)| *ai != bi)
            .filter_map(|(end, ai)| blocks.get(*ai).filter(|a| a.rotation.abs() <= UPRIGHT && overlaps(&last_row(a))).map(|_| (*ai, start[0] - end)))
            .next()
        else {
            continue;
        };
        // A list item's number ("2.", "b)") stands a tab before its text; whether they read as one
        // item is the lists' business, not the line's spacing.
        if blocks.get(ai).is_some_and(|a| super::flow::is_item_label(&a.text)) {
            continue;
        }
        let Some(space) = line_space(blocks, &rows, bi, b.size) else { continue };
        let ends_sentence = blocks.get(ai).is_some_and(|a| super::flow::ends_sentence(&a.text));
        let slack = if ends_sentence { SENTENCE_SLACK } else { SPACE_SLACK };
        if gap <= slack * space
            && !on_column_edge(&rows, &first, start)
            && let Some(slot) = from.get_mut(bi)
        {
            *slot = Some(ai);
        }
    }
}

/// Joins a leader set as a block of its own to the text it leads from ([`continued_from`]'s third
/// pass). A leader carries the eye from an entry to its number (a table of contents, a worksheet's
/// line), and its dots are set on a grid of their own pitch, as a tab leader or TeX's `\leaders`
/// fills the room after the entry with whole dots: the first dot stands less than one pitch after
/// where the entry ends, however wide that leaves the gap. A block no run continues yet that opens
/// with a leader ([`super::flow::opening_leader_pitch`]) continues the block whose last glyph
/// ([`ink_end`]) ends nearest before it on its line, no more than one of its dots' pitch before,
/// as [`continued_from`] reads where a run ends: an entry's box can hold a space after its last
/// word, and the leader's dots stand after the word, not after the space. The number the leader leads to
/// continues it the same way: the block no run continues that starts nearest after its last dot
/// on its line, no more than one pitch after it (the box of a leader can hold the spaces after its
/// last dot, which the number may start inside).
fn leader_runs(blocks: &[Block], from: &mut [Option<usize>]) {
    let first: Vec<Option<usize>> = from.to_vec();
    let mut by_end: Vec<(f64, usize)> = blocks.iter().enumerate().map(|(i, b)| (ink_end(b), i)).collect();
    by_end.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut by_start: Vec<(f64, usize)> = blocks.iter().enumerate().map(|(i, b)| (first_row(b)[0], i)).collect();
    by_start.sort_by(|a, b| a.0.total_cmp(&b.0));
    let turned_alike = |a: &Block, b: &Block| (a.rotation - b.rotation).abs() <= UPRIGHT;
    for (bi, b) in blocks.iter().enumerate() {
        if b.rotation.abs() > UPRIGHT || !(b.size.is_finite() && b.size > 0.0) {
            continue;
        }
        let Some(pitch) = super::flow::opening_leader_pitch(b) else { continue };
        let start = first_row(b);
        if first.get(bi).is_some_and(Option::is_none) {
            let (lo, hi) = (start[0] - pitch, start[0] + overhang(b.size));
            let k = by_end.partition_point(|(end, _)| end.total_cmp(&lo).is_lt());
            let j = by_end.partition_point(|(end, _)| end.total_cmp(&hi).is_le());
            let near = by_end
                .get(k..j)
                .unwrap_or_default()
                .iter()
                .rev()
                .take(CONTINUATION_PROBE)
                .filter(|(_, ai)| *ai != bi)
                .find(|(_, ai)| blocks.get(*ai).is_some_and(|a| turned_alike(a, b) && same_line(last_row(a), start)));
            if let (Some(&(_, ai)), Some(slot)) = (near, from.get_mut(bi)) {
                *slot = Some(ai);
            }
        }
        let end = text_end(b);
        let (lo, hi) = (end - overhang(b.size), end + pitch);
        let k = by_start.partition_point(|(x, _)| x.total_cmp(&lo).is_lt());
        let j = by_start.partition_point(|(x, _)| x.total_cmp(&hi).is_le());
        let next = by_start.get(k..j).unwrap_or_default().iter().take(CONTINUATION_PROBE).find(|(_, ni)| {
            *ni != bi
                && first.get(*ni).is_some_and(Option::is_none)
                && blocks.get(*ni).is_some_and(|n| turned_alike(n, b) && same_line(first_row(n), start))
        });
        if let Some(&(_, ni)) = next
            && let Some(slot @ None) = from.get_mut(ni)
        {
            *slot = Some(bi);
        }
    }
}

/// The blocks of each paragraph, from `from` (each block's block it continues, [`continued_from`]):
/// a block that continues none starts a paragraph, and the blocks that continue it follow it in
/// the order they continue one another, those continuing one block left to right. Blocks that are
/// `skipped` take no part, and a block joins only one turned as it is.
///
/// A chain runs over several lines: a block can start mid-line after an italic word, run on over
/// the rows below and end before another italic word, so the block it continues may start right
/// of where it starts. A link that would close a loop (blocks set so that each ends where the next
/// starts, round to the first) is cut. Paragraphs come in the order of their first blocks.
fn chains(blocks: &[Block], from: &[Option<usize>], skipped: &dyn Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let n = blocks.len();
    let mut pred: Vec<Option<usize>> = (0..n)
        .map(|bi| {
            let b = blocks.get(bi).filter(|_| !skipped(bi))?;
            from.get(bi)
                .copied()
                .flatten()
                .filter(|&ai| ai != bi && !skipped(ai))
                .filter(|&ai| blocks.get(ai).is_some_and(|a| (a.rotation - b.rotation).abs() <= UPRIGHT))
        })
        .collect();
    // Walk up from each block; meeting a block of the same walk closes a loop, so the last link
    // walked is cut. Every block is walked once.
    let (mut done, mut on_walk) = (vec![false; n], vec![false; n]);
    let mut walk = Vec::new();
    for start in 0..n {
        walk.clear();
        let mut at = Some(start);
        while let Some(i) = at {
            if done.get(i).copied().unwrap_or(true) {
                break;
            }
            if on_walk.get(i).copied().unwrap_or(false) {
                if let Some(slot) = walk.last().and_then(|&last: &usize| pred.get_mut(last)) {
                    *slot = None;
                }
                break;
            }
            if let Some(o) = on_walk.get_mut(i) {
                *o = true;
            }
            walk.push(i);
            at = pred.get(i).copied().flatten();
        }
        for &i in &walk {
            if let Some(d) = done.get_mut(i) {
                *d = true;
            }
        }
    }
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (bi, p) in pred.iter().enumerate() {
        if let Some(list) = p.and_then(|a| next.get_mut(a)) {
            list.push(bi);
        }
    }
    let x = |i: usize| blocks.get(i).map_or(f64::NAN, |b| first_row(b)[0]);
    for list in &mut next {
        list.sort_by(|&a, &b| x(a).total_cmp(&x(b)).then(a.cmp(&b)));
    }
    let mut out = Vec::new();
    for root in (0..n).filter(|&i| !skipped(i) && pred.get(i).is_some_and(Option::is_none)) {
        let (mut members, mut stack) = (Vec::new(), vec![root]);
        while let Some(i) = stack.pop() {
            members.push(i);
            if let Some(list) = next.get(i) {
                stack.extend(list.iter().rev());
            }
        }
        out.push(members);
    }
    out
}

use super::typo::WORD_GAP;

/// One run of a paragraph: a block, and the text it contributes (its own, plus the word space
/// before the next run when the source had one there or the page shows a gap, but the text has
/// none).
pub(crate) struct Run<'a> {
    pub(crate) block: &'a Block,
    pub(crate) text: String,
}

/// A page's paragraphs, each a list of runs from left to right along its line. A block that
/// continues another on the same line ([`continued_from`]: an italic case name, a link, a
/// superscript) is a run in its own style inside that block's paragraph, not a paragraph of its
/// own (#4158). Blocks marked in `skip` (table cells, a slide title) are left out and join
/// nothing. A part of a tagged list item that runs on below the item's lines ([`continues_item`])
/// is in the item's paragraph. Paragraphs come in the order of their first runs in `blocks`.
pub(crate) fn paragraphs<'a>(blocks: &'a [Block], skip: &[bool], words: &super::flow::Words) -> Vec<Vec<Run<'a>>> {
    let skipped = |i: usize| skip.get(i).copied().unwrap_or(false);
    let members = chains(blocks, &continued_from(blocks), &skipped);
    // A Tagged PDF's paragraph is one paragraph (ISO 32000-2 §14.7), wherever its parts stand:
    // reading splits it where its style changes (a bold lead-in, a letter a later edit set in
    // another font), and a part that starts mid-line and runs on over the next rows can't be
    // told from its geometry to continue the line before. Its parts keep their content order.
    let mut merged: Vec<Vec<usize>> = Vec::new();
    let mut by_element: HashMap<u32, usize> = HashMap::new();
    // The list items, by the elements of their parts: a later part of an item's element that
    // runs on below it (its text after a link) belongs to the item.
    let mut items: HashMap<u32, usize> = HashMap::new();
    for m in members.into_iter().filter(|m| !m.is_empty()) {
        // A part that opens with a bullet starts an item of its own: bullets typed at the start
        // of lines inside one tagged paragraph still read as a list.
        let opens_item = m.iter().min().and_then(|&i| blocks.get(i)).is_some_and(|b| super::flow::is_bullet(b) || super::flow::list_item(&b.text));
        let element = m.iter().find_map(|&i| blocks.get(i).and_then(|b| b.element)).filter(|_| !opens_item);
        let into = element.and_then(|e| {
            by_element.get(&e).or_else(|| items.get(&e).filter(|&&k| merged.get(k).is_some_and(|item| continues_item(blocks, item, &m))))
        });
        match into.copied().and_then(|k| Some((k, merged.get_mut(k)?))) {
            Some((k, into)) => {
                into.extend(m);
                into.sort_unstable();
                // The element's later parts (on in the next column) run on where this one went.
                if let Some(e) = element {
                    by_element.entry(e).or_insert(k);
                }
            }
            None => {
                if let Some(e) = element {
                    by_element.insert(e, merged.len());
                }
                if opens_item {
                    for e in m.iter().filter_map(|&i| blocks.get(i).and_then(|b| b.element)) {
                        items.insert(e, merged.len());
                    }
                }
                merged.push(m);
            }
        }
    }
    merged
        .into_iter()
        .map(|m| {
            let mut runs: Vec<Run<'a>> = Vec::with_capacity(m.len());
            for b in m.into_iter().filter_map(|bi| blocks.get(bi)) {
                // Parts of one paragraph on different lines meet at a wrap.
                // Where the run before ends (its last row) and this one starts (its first).
                let (start, ends) = (first_row(b), |a: &Block| last_row(a));
                let new_line = |a: &Block| ends(a)[3].min(start[3]) - ends(a)[1].max(start[1]) <= 0.0;
                // A part that ends its line (a column's last) in a hyphen, as a wrap within a
                // column does: a word broken there reads whole, with no word space.
                if let Some(prev) = runs.last_mut()
                    && new_line(prev.block)
                    && prev.text.ends_with('-')
                {
                    super::flow::soften_wrap_hyphen(&mut prev.text, &b.text, &prev.block.font, words);
                }
                if let Some(prev) = runs.last_mut()
                    && !prev.text.ends_with(char::is_whitespace)
                    && !(new_line(prev.block) && prev.text.ends_with(['-', '\u{00AD}']))
                    && !b.text.starts_with(char::is_whitespace)
                    && (prev.block.space_around[1] || b.space_around[0] || start[0] - ends(prev.block)[2] > b.size * WORD_GAP || new_line(prev.block))
                {
                    prev.text.push(' ');
                }
                // A bullet in a symbol font's private-use code point is its Unicode character in
                // every writer.
                let text = if super::flow::is_bullet(b) { b.text.chars().map(super::flow::bullet_char).collect() } else { b.text.clone() };
                runs.push(Run { block: b, text });
            }
            runs
        })
        .collect()
}

/// How far past one line pitch (as a fraction of it) a list item's next line may start below its
/// last and still run on in it.
const PITCH_SLACK: f64 = 0.15;

/// The line pitch of `parts` (block indices): the step from one row's top to the next in the
/// block of most rows; `None` when every block is one row.
fn line_pitch(blocks: &[Block], parts: &[usize]) -> Option<f64> {
    let b = parts.iter().filter_map(|&i| blocks.get(i)).filter(|b| b.row_boxes.len() >= 2).max_by_key(|b| b.row_boxes.len())?;
    let (first, last) = (b.row_boxes.first()?, b.row_boxes.last()?);
    let steps = u32::try_from(b.row_boxes.len().saturating_sub(1)).ok()?;
    Some((first[3] - last[3]) / f64::from(steps)).filter(|p| p.is_finite() && *p > 0.0)
}

/// Whether the tagged part `part` (block indices) runs on in the list item `item`: it starts
/// below the item's last line, no further down than one line pitch (the item's own, else the
/// part's, else a line's height), and it stands in the item's column (their spans across the
/// page overlap). A part of the same element after a space (a note set as a paragraph of its
/// own) is a paragraph of its own.
fn continues_item(blocks: &[Block], item: &[usize], part: &[usize]) -> bool {
    let rows = |parts: &[usize], row: fn(&Block) -> [f64; 4]| parts.iter().filter_map(|&i| blocks.get(i)).map(row).collect::<Vec<_>>();
    let (item_rows, part_rows) = (rows(item, last_row), rows(part, first_row));
    // The item's last line and the part's first: the lowest and the highest.
    let (Some(end), Some(start)) =
        (item_rows.iter().copied().min_by(|a, b| a[3].total_cmp(&b[3])), part_rows.iter().copied().max_by(|a, b| a[3].total_cmp(&b[3])))
    else {
        return false;
    };
    // Lines set one by one show no pitch: a line's own height stands for it.
    let height = item_rows.iter().chain(&part_rows).map(|r| r[3] - r[1]).fold(0.0, f64::max);
    let pitch = line_pitch(blocks, item).or_else(|| line_pitch(blocks, part)).unwrap_or(height);
    let span = |parts: &[usize]| {
        parts.iter().filter_map(|&i| blocks.get(i)).fold([f64::INFINITY, f64::NEG_INFINITY], |[l, r], b| [l.min(b.rect[0]), r.max(b.rect[2])])
    };
    let (a, b) = (span(item), span(part));
    let step = end[3] - start[3];
    step > 0.0 && step <= pitch * (1.0 + PITCH_SLACK) && a[0].max(b[0]) < a[1].min(b[1])
}

/// [`paragraphs`] as the flowing writers lay them out, top to bottom: a paragraph that wraps onto
/// the next line is joined to it (`flow::join_wrapped`). `body` is the body text size.
pub(crate) fn flowing_paragraphs<'a>(blocks: &'a [Block], skip: &[bool], body: f64, words: &super::flow::Words) -> Vec<Vec<Run<'a>>> {
    let tags = heading_tags(blocks);
    run_in_heads(super::flow::join_wrapped(paragraphs(blocks, skip, words), |runs| para_level(runs, body, tags), words))
}

/// Joins each run-in head to the paragraph it opens. A head set on the first line of its text
/// ("Categories and Subject Descriptors" before "D.3.4 [Programming Languages]: …") stands more
/// than a word space before it, so the text is a paragraph of its own; but the text's next line
/// starts where the head does, so the two are one paragraph that opens with the head. A
/// paragraph of one line, upright, that is not a list's label ([`super::flow::is_bullet`],
/// [`super::flow::is_item_label`]), heads the paragraph whose first run starts after its last
/// glyph ([`ink_end`]) on its line (the nearest such) when that paragraph's next line (its
/// highest rows below the first) starts within [`EDGE_TOL`] of where the head starts. Text
/// hanging after a label wraps back to its own start, and the next column's text to that
/// column's edge: neither is joined. The head keeps its place; the text runs on after it, a word
/// space between.
fn run_in_heads(mut paras: Vec<Vec<Run<'_>>>) -> Vec<Vec<Run<'_>>> {
    let rows = |r: &Run| if r.block.row_boxes.is_empty() { vec![r.block.rect] } else { r.block.row_boxes.clone() };
    // Each one-line paragraph's line, where it starts, and where its ink ends.
    let line_of = |runs: &[Run]| -> Option<([f64; 4], f64, f64)> {
        let first = runs.first()?;
        let line = first_row(first.block);
        let one = runs.iter().all(|r| r.block.rotation.abs() <= UPRIGHT && rows(r).iter().all(|b| same_line(*b, line)));
        let label = runs.len() == 1 && (super::flow::is_bullet(first.block) || super::flow::is_item_label(&first.text));
        let end = runs.iter().map(|r| ink_end(r.block)).fold(f64::NEG_INFINITY, f64::max);
        (one && !label && line.iter().all(|v| v.is_finite()) && end.is_finite()).then_some((line, line[0], end))
    };
    let mut heads: Vec<(f64, usize, [f64; 4], f64)> =
        paras.iter().enumerate().filter_map(|(k, p)| line_of(p).map(|(line, x, end)| (end, k, line, x))).collect();
    heads.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Each paragraph's head, if it has one.
    let mut head_of: Vec<Option<usize>> = vec![None; paras.len()];
    let mut taken = vec![false; paras.len()];
    for (k, p) in paras.iter().enumerate() {
        let Some(first) = p.first() else { continue };
        let start = first_row(first.block);
        if first.block.rotation.abs() > UPRIGHT || !start.iter().all(|v| v.is_finite()) {
            continue;
        }
        // Where the paragraph's next line starts: the leftmost of its rows on the line of the
        // highest of them below its first.
        let below: Vec<[f64; 4]> =
            p.iter().flat_map(rows).filter(|r| r.iter().all(|v| v.is_finite()) && r[3] < start[3] && !same_line(*r, start)).collect();
        let Some(next) = below.iter().copied().max_by(|a, b| a[3].total_cmp(&b[3])) else { continue };
        let wrap = below.iter().filter(|r| same_line(**r, next)).map(|r| r[0]).fold(next[0], f64::min);
        let j = heads.partition_point(|(end, ..)| end.total_cmp(&start[0]).is_le());
        let head =
            heads.get(..j).unwrap_or_default().iter().rev().take(CONTINUATION_PROBE).find(|(_, h, line, _)| *h != k && same_line(*line, start));
        // A head opens one paragraph.
        if let (Some(&(_, h, _, x)), Some(slot)) = (head, head_of.get_mut(k))
            && (x - wrap).abs() <= EDGE_TOL
            && let Some(t @ false) = taken.get_mut(h)
        {
            *t = true;
            *slot = Some(h);
        }
    }
    // A head is one line and its text is not, so no paragraph is both.
    for k in 0..paras.len() {
        let Some(h) = head_of.get(k).copied().flatten() else { continue };
        let text = paras.get_mut(k).map(std::mem::take).unwrap_or_default();
        if let Some(head) = paras.get_mut(h) {
            if let Some(last) = head.last_mut()
                && !last.text.ends_with(char::is_whitespace)
                && !text.first().is_some_and(|r| r.text.starts_with(char::is_whitespace))
            {
                last.text.push(' ');
            }
            head.extend(text);
        }
    }
    paras.retain(|p| !p.is_empty());
    paras
}

/// Whether a page's tags mark any heading: then they say which of its paragraphs are headings.
fn heading_tags(blocks: &[Block]) -> bool {
    blocks.iter().any(|b| b.tag_level.is_some_and(|l| l > 0))
}

/// A paragraph's heading level: the lowest of its runs', so body text that runs on after a bold
/// lead-in on the same line keeps the paragraph body text. A marker set smaller than the first run
/// (a footnote number, "st" in "1st") does not count, so a heading keeps its footnote marker.
fn para_level(runs: &[Run], body: f64, tags: bool) -> u8 {
    let Some(first) = runs.first() else { return 0 };
    let marker = |r: &Run| r.block.size < first.block.size * 0.9 && r.block.text.trim().chars().count() <= 3;
    runs.iter().filter(|r| !marker(r)).map(|r| level(r.block, body, tags)).min().unwrap_or(0)
}

/// A cell is short: taller blocks are body text (or a multi-column layout), not table cells.
fn is_cell_like(b: &Block) -> bool {
    (b.rect[3] - b.rect[1]) <= b.size * 5.0 && !b.text.trim().is_empty()
}

pub(crate) use super::typo::RULE_THICK;

/// Rule comparisons one page may spend deciding whether its tables are ruled; past it a table
/// counts as unruled, so a hostile page of many rules and cells stays quick.
const RULE_BUDGET: usize = 4_000_000;

/// Whether `rules` separate every pair of neighbouring cells of a table whose rows are `rows`
/// (block indices, top to bottom) and whose columns start at `edges` and end at `right`: between
/// two columns a vertical rule beside each row (unless a cell of that row spans across), and
/// between two rows a horizontal rule under each column. Every check spends `budget`. When they
/// do, says which outer edges (top, left, bottom, right) are ruled too: a rule over every column
/// above the first row or below the last, or beside every row left of the first column or right
/// of the last, no farther from the cells than the next row or column is.
fn ruled(blocks: &[Block], rules: &[[f64; 4]], rows: &[Vec<usize>], edges: &[f64], right: f64, budget: &mut usize) -> Option<[bool; 4]> {
    let vertical: Vec<&[f64; 4]> = rules.iter().filter(|r| r[2] - r[0] <= RULE_THICK && r[3] - r[1] > RULE_THICK).collect();
    let horizontal: Vec<&[f64; 4]> = rules.iter().filter(|r| r[3] - r[1] <= RULE_THICK && r[2] - r[0] > RULE_THICK).collect();
    let mut find = |set: &[&[f64; 4]], hit: &dyn Fn(&[f64; 4]) -> bool| -> bool {
        set.iter().any(|r| {
            *budget = budget.saturating_sub(1);
            *budget > 0 && hit(r)
        })
    };
    // Each row's vertical span.
    let spans: Vec<[f64; 2]> = rows
        .iter()
        .map(|row| {
            let bs = || row.iter().filter_map(|&i| blocks.get(i));
            [bs().map(|b| b.rect[1]).fold(f64::INFINITY, f64::min), bs().map(|b| b.rect[3]).fold(f64::NEG_INFINITY, f64::max)]
        })
        .collect();
    for (row, span) in rows.iter().zip(&spans) {
        let mid = (span[0] + span[1]) / 2.0;
        for pair in edges.windows(2) {
            let (lo, hi) = (pair[0], pair[1]);
            let cells = || row.iter().filter_map(|&i| blocks.get(i));
            if cells().any(|b| b.rect[0] < hi - COL_TOL && b.rect[2] > hi + COL_TOL) {
                continue;
            }
            let clear = |x: f64| !cells().any(|b| b.rect[0] + COL_TOL < x && x < b.rect[2] - COL_TOL);
            if !find(&vertical, &|r| {
                let x = (r[0] + r[2]) / 2.0;
                lo + COL_TOL < x && x <= hi + COL_TOL && r[1] <= mid && mid <= r[3] && clear(x)
            }) {
                return None;
            }
        }
    }
    let mids: Vec<f64> = edges.iter().zip(edges.iter().skip(1).chain(std::iter::once(&right))).map(|(a, b)| (a + b) / 2.0).collect();
    for pair in spans.windows(2) {
        let (below_top, above_bottom) = (pair[1][1], pair[0][0]);
        for &x in &mids {
            if !find(&horizontal, &|r| {
                let y = (r[1] + r[3]) / 2.0;
                below_top - COL_TOL <= y && y <= above_bottom + COL_TOL && r[0] <= x && x <= r[2]
            }) {
                return None;
            }
        }
    }
    let (Some(first), Some(last), Some(&left), Some(&last_col)) = (spans.first(), spans.last(), edges.first(), edges.last()) else {
        return Some([false; 4]);
    };
    // How far the next row or column is: an outer rule farther out than that frames something else.
    let row_gap = |a: Option<&[f64; 2]>, b: Option<&[f64; 2]>, side: usize| a.zip(b).map_or(0.0, |(a, b)| (a[side] - b[side]).abs());
    let top_gap = row_gap(Some(first), spans.get(1), 1);
    let bottom_gap = row_gap(spans.len().checked_sub(2).and_then(|i| spans.get(i)), Some(last), 0);
    let left_gap = edges.get(1).map_or(0.0, |e| e - left);
    let right_gap = edges.len().checked_sub(2).and_then(|i| edges.get(i)).map_or(0.0, |e| last_col - e);
    let mut over_columns = |lo: f64, hi: f64| {
        mids.iter().all(|&x| {
            find(&horizontal, &|r| {
                let y = (r[1] + r[3]) / 2.0;
                lo <= y && y <= hi && r[0] <= x && x <= r[2]
            })
        })
    };
    let top = over_columns(first[1] - COL_TOL, first[1] + top_gap + COL_TOL);
    let bottom = over_columns(last[0] - bottom_gap - COL_TOL, last[0] + COL_TOL);
    let mut beside_rows = |lo: f64, hi: f64| {
        spans.iter().all(|span| {
            let mid = (span[0] + span[1]) / 2.0;
            find(&vertical, &|r| {
                let x = (r[0] + r[2]) / 2.0;
                lo <= x && x <= hi && r[1] <= mid && mid <= r[3]
            })
        })
    };
    let left_ruled = beside_rows(left - left_gap - COL_TOL, left + COL_TOL);
    let right_ruled = beside_rows(right - COL_TOL, right.max(last_col + right_gap) + COL_TOL);
    Some([top, left_ruled, bottom, right_ruled])
}

/// Detect tables in a page's blocks from their text layout: columns are left edges shared by
/// several short blocks, rows are blocks whose vertical spans overlap. Two columns of two rows
/// are a table only when `rules` (the page's ruled lines) draw its grid. Returns the tables and,
/// per block, whether a table consumed it (so `items` can drop it from the paragraph flow).
pub(crate) fn tables(blocks: &[Block], rules: &[[f64; 4]]) -> (Vec<Table>, Vec<bool>) {
    // A Tagged PDF says where its tables are; guessing from the layout would only disagree. Its
    // untagged text is looked at as an untagged page's is: a ruled grid set apart from the tagged
    // tables is still a table.
    let (mut found, mut consumed) = if blocks.iter().any(|b| b.cell.is_some()) {
        let (mut found, mut consumed) = tagged_tables(blocks, rules);
        in_rest(blocks, rules, &mut found, &mut consumed, &|b| b.cell.is_none(), super::lattice::tables);
        in_rest(blocks, rules, &mut found, &mut consumed, &|b| b.cell.is_none(), layout_tables);
        (found, consumed)
    } else {
        // Tables whose grid is drawn come from the grid; the layout finds the others in what is left.
        let (mut found, mut consumed) = super::lattice::tables(blocks, rules);
        in_rest(blocks, rules, &mut found, &mut consumed, &|_| true, layout_tables);
        (found, consumed)
    };
    // Tables set without rules, whose cells don't stand on shared left edges one block each (a
    // column of figures set as one paragraph), in the text no table took. A tagged cell is in its
    // tagged table.
    in_rest(blocks, rules, &mut found, &mut consumed, &|b| b.cell.is_none(), super::stream::tables);
    (found, consumed)
}

/// A table detector: the tables among a page's blocks given its rules, and per block whether one
/// took it.
type Detector = fn(&[Block], &[[f64; 4]]) -> (Vec<Table>, Vec<bool>);

/// Runs `detect` on the blocks no table took (`consumed`) that are `eligible`, adding the tables it
/// finds to `found` and marking the blocks they take.
fn in_rest(blocks: &[Block], rules: &[[f64; 4]], found: &mut Vec<Table>, consumed: &mut [bool], eligible: &dyn Fn(&Block) -> bool, detect: Detector) {
    let rest: Vec<usize> = (0..blocks.len()).filter(|&i| !consumed.get(i).copied().unwrap_or(true) && blocks.get(i).is_some_and(eligible)).collect();
    if rest.is_empty() {
        return;
    }
    let others: Vec<Block> = rest.iter().filter_map(|&i| blocks.get(i).cloned()).collect();
    let (more, used) = detect(&others, rules);
    for (k, &i) in rest.iter().enumerate() {
        if used.get(k).copied().unwrap_or(false)
            && let Some(c) = consumed.get_mut(i)
        {
            *c = true;
        }
    }
    found.extend(more);
}

/// [`tables`] found from the text's layout alone.
fn layout_tables(blocks: &[Block], rules: &[[f64; 4]]) -> (Vec<Table>, Vec<bool>) {
    let mut budget = RULE_BUDGET;
    let mut consumed = vec![false; blocks.len()];
    // A list's bullets are not cells: beside their items' text they read as a two-column table.
    let mut bullet = vec![false; blocks.len()];
    for (i, _) in super::flow::bullet_items(blocks) {
        if let Some(b) = bullet.get_mut(i) {
            *b = true;
        }
    }
    let cell_like = |i: usize, b: &Block| is_cell_like(b) && !bullet.get(i).copied().unwrap_or(false);
    // Candidate columns: cluster the left edges of cell-like blocks.
    let mut xs: Vec<(f64, usize)> = blocks.iter().enumerate().filter(|(i, b)| cell_like(*i, b)).map(|(i, b)| (b.rect[0], i)).collect();
    xs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cols: Vec<(f64, Vec<usize>)> = Vec::new(); // (left edge, member block indices)
    for (x, i) in xs {
        match cols.last_mut() {
            Some((e, m)) if (x - *e).abs() <= COL_TOL => {
                *e = (*e * m.len() as f64 + x) / (m.len() + 1) as f64;
                m.push(i);
            }
            _ => cols.push((x, vec![i])),
        }
    }
    let cols: Vec<(f64, Vec<usize>)> = cols.into_iter().filter(|(_, m)| m.len() >= 2).collect();
    if cols.len() < 2 {
        return (Vec::new(), consumed);
    }
    // Each block's column (an index into `cols`), so lookups stay linear on pages with many blocks.
    let mut col_of: Vec<Option<usize>> = vec![None; blocks.len()];
    for (ci, (_, members)) in cols.iter().enumerate() {
        for &i in members {
            if let Some(c) = col_of.get_mut(i) {
                *c = Some(ci);
            }
        }
    }
    // The column whose edge is within tolerance of `x` (edges are in ascending order).
    let column_at = |x: f64| -> Option<usize> {
        let k = cols.partition_point(|(e, _)| *e < x - COL_TOL);
        cols.get(k).filter(|(e, _)| (*e - x).abs() <= COL_TOL).map(|_| k)
    };
    // Assign every cell-like block to its nearest column (within tolerance).
    let mut rows: Vec<Vec<(usize, usize)>> = Vec::new(); // (column index, block index), top to bottom
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    order.sort_by(|a, b| blocks[*b].rect[3].total_cmp(&blocks[*a].rect[3]).then(blocks[*a].rect[0].total_cmp(&blocks[*b].rect[0])));
    for &bi in &order {
        let b = &blocks[bi];
        if !cell_like(bi, b) {
            continue;
        }
        let Some(ci) = column_at(b.rect[0]) else { continue };
        let joins = rows.last().and_then(|row| row.first()).and_then(|(_, fi)| blocks.get(*fi)).is_some_and(|rb| same_line(rb.rect, b.rect));
        if joins {
            if let Some(row) = rows.last_mut() {
                row.push((ci, bi));
            }
        } else {
            rows.push(vec![(ci, bi)]);
        }
    }
    // Runs of consecutive rows that have two or more distinct columns are tables.
    let mut out = Vec::new();
    let flush = |run: &mut Vec<Vec<(usize, usize)>>, out: &mut Vec<Table>, consumed: &mut Vec<bool>, budget: &mut usize| {
        if run.len() < 2 {
            run.clear();
            return;
        }
        let mut used: Vec<usize> = run.iter().flatten().map(|(_, i)| *i).collect();
        used.sort_unstable();
        used.dedup();
        let mut edges: Vec<f64> = used.iter().filter_map(|&i| col_of.get(i).copied().flatten()).filter_map(|ci| cols.get(ci)).map(|c| c.0).collect();
        edges.sort_by(f64::total_cmp);
        edges.dedup_by(|a, b| (*a - *b).abs() <= COL_TOL);
        let ncols = edges.len();
        let right = used.iter().map(|&i| blocks[i].rect[2]).fold(f64::MIN, f64::max) + COL_TOL;
        let frame = if (2..=MAX_COLS).contains(&ncols) && !rules.is_empty() {
            let row_blocks: Vec<Vec<usize>> = run.iter().map(|row| row.iter().map(|(_, i)| *i).collect()).collect();
            ruled(blocks, rules, &row_blocks, &edges, right, budget)
        } else {
            None
        };
        let ok = (ncols >= 3 || (ncols == 2 && (run.len() >= 3 || frame.is_some()))) && ncols <= MAX_COLS;
        if !ok {
            run.clear();
            return;
        }
        let mut rows_out = Vec::new();
        let mut slots: Vec<Option<(Cell, Vec<usize>)>> = vec![None; ncols];
        for row in run.drain(..) {
            for slot in slots.iter_mut() {
                *slot = None;
            }
            for (_ci, bi) in row {
                let b = &blocks[bi];
                let Some(slot) = edges.iter().position(|e| (*e - b.rect[0]).abs() <= COL_TOL) else { continue };
                let span = edges[slot + 1..].iter().filter(|e| **e > b.rect[0] + COL_TOL && **e < b.rect[2] - COL_TOL).count() + 1;
                let cell = Cell {
                    text: b.text.trim().to_string(),
                    size: b.size,
                    bold: b.bold,
                    italic: b.italic,
                    color: b.color,
                    span,
                    rect: b.rect,
                    font: b.font.clone(),
                    ..Cell::default()
                };
                match slots.get_mut(slot) {
                    Some(Some((c, sources))) => {
                        join_cell(c, " ", b);
                        sources.push(bi);
                    }
                    Some(empty @ None) => *empty = Some((cell, vec![bi])),
                    None => continue,
                }
            }
            let mut materialized = Vec::with_capacity(ncols);
            let mut column = 0;
            while column < ncols {
                match slots.get_mut(column).and_then(Option::take) {
                    Some((mut cell, sources)) => {
                        // A spanning cell can skip later slots. Only consume source blocks
                        // when their text is emitted, leaving covered text in paragraph flow.
                        for bi in sources {
                            if let Some(taken) = consumed.get_mut(bi) {
                                *taken = true;
                            }
                        }
                        cell.span = cell.span.min(ncols - column).max(1);
                        column += cell.span;
                        materialized.push(cell);
                    }
                    None => {
                        column += 1;
                        materialized.push(Cell { text: String::new(), size: 11.0, span: 1, ..Cell::default() });
                    }
                }
            }
            while materialized.last().is_some_and(|cell| cell.text.is_empty()) && materialized.iter().any(|cell| cell.span > 1) {
                materialized.pop();
            }
            rows_out.push(materialized);
        }
        let rect = [
            edges[0],
            used.iter().map(|&i| blocks[i].rect[1]).fold(f64::MAX, f64::min),
            right,
            used.iter().map(|&i| blocks[i].rect[3]).fold(f64::MIN, f64::max),
        ];
        out.push(Table { rect, cols: edges, rows: rows_out, ruled: frame });
    };
    // Runs of consecutive multi-column rows are tables. Rows on either side of a run that
    // hold a single cell wide enough to span two columns (a header band, a totals row) join
    // the table; other single-column rows (captions, following text) stay paragraphs.
    let spans_run = |edges: &[f64], bi: usize| -> bool {
        let b = &blocks[bi];
        edges.iter().any(|e| (*e - b.rect[0]).abs() <= COL_TOL) && edges.iter().any(|e| *e > b.rect[0] + COL_TOL && *e < b.rect[2] - COL_TOL)
    };
    let run_edges = |run: &[Vec<(usize, usize)>]| -> Vec<f64> {
        let mut es: Vec<f64> =
            run.iter().flatten().filter_map(|(_, i)| col_of.get(*i).copied().flatten()).filter_map(|ci| cols.get(ci)).map(|c| c.0).collect();
        es.sort_by(f64::total_cmp);
        es.dedup_by(|a, b| (*a - *b).abs() <= COL_TOL);
        es
    };
    let cont = continuations(blocks);
    let qual: Vec<bool> = rows
        .iter()
        .map(|row| {
            // A block that continues another adds no column of its own, and the cells of a table row
            // sit side by side: blocks that overlap are a paragraph's lines, not cells (#2806).
            let cells: Vec<(usize, usize)> = row.iter().copied().filter(|(_, bi)| !cont.get(*bi).copied().unwrap_or(false)).collect();
            let mut spans: Vec<[f64; 2]> = cells.iter().filter_map(|(_, bi)| blocks.get(*bi)).map(|b| [b.rect[0], b.rect[2]]).collect();
            spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let apart = spans.windows(2).all(|w| w[1][0] >= w[0][1] - COL_TOL);
            let mut cs: Vec<usize> = cells.iter().map(|(c, _)| *c).collect();
            cs.sort_unstable();
            cs.dedup();
            apart && cs.len() >= 2
        })
        .collect();
    let mut i = 0;
    while i < rows.len() {
        if !qual[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < rows.len() && qual[i] {
            i += 1;
        }
        let end = i; // run = rows[start..end]
        let mut pieces: Vec<Vec<(usize, usize)>> = Vec::new();
        if start > 0 && rows[start - 1].len() == 1 && spans_run(&run_edges(&rows[start..end]), rows[start - 1][0].1) {
            pieces.push(rows[start - 1].clone());
        }
        pieces.extend(rows[start..end].iter().cloned());
        if end < rows.len() && rows[end].len() == 1 && spans_run(&run_edges(&rows[start..end]), rows[end][0].1) {
            pieces.push(rows[end].clone());
        }
        flush(&mut pieces, &mut out, &mut consumed, &mut budget);
    }
    (out, consumed)
}

/// The tables a Tagged PDF declares: its cells' paragraphs grouped by table, row and cell. Rows
/// run top to bottom, cells left to right, on a grid of the cells' left edges; a cell wider than
/// the columns it starts in spans them. A cell's paragraphs are one cell, a line apart. A
/// "table" of one cell, or wider than [`MAX_COLS`], stays paragraphs.
fn tagged_tables(blocks: &[Block], rules: &[[f64; 4]]) -> (Vec<Table>, Vec<bool>) {
    let mut consumed = vec![false; blocks.len()];
    let mut budget = RULE_BUDGET;
    // Upright tagged paragraphs by table, in reading order of their first paragraph.
    let mut order: Vec<u32> = Vec::new();
    let mut members: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, b) in blocks.iter().enumerate() {
        let Some(tag) = b.cell else { continue };
        if b.rotation.abs() > 0.5 || b.text.trim().is_empty() {
            continue;
        }
        let m = members.entry(tag.table).or_insert_with(|| {
            order.push(tag.table);
            Vec::new()
        });
        m.push(i);
    }
    let mut out = Vec::new();
    for table in order {
        let Some(paras) = members.get(&table) else { continue };
        // Cells: (row, paragraphs, box), in first-seen order.
        let mut cells: Vec<(u32, Vec<usize>, [f64; 4])> = Vec::new();
        let mut spans: Vec<[usize; 2]> = Vec::new();
        let mut cell_at: HashMap<u32, usize> = HashMap::new();
        for &i in paras {
            let Some(b) = blocks.get(i) else { continue };
            let Some(tag) = b.cell else { continue };
            match cell_at.get(&tag.cell).and_then(|&k| cells.get_mut(k)) {
                Some((_, ps, r)) => {
                    ps.push(i);
                    *r = [r[0].min(b.rect[0]), r[1].min(b.rect[1]), r[2].max(b.rect[2]), r[3].max(b.rect[3])];
                }
                None => {
                    cell_at.insert(tag.cell, cells.len());
                    cells.push((tag.row, vec![i], b.rect));
                    spans.push([tag.row_span.max(1) as usize, tag.col_span.max(1) as usize]);
                }
            }
        }
        if cells.len() < 2 {
            continue;
        }
        adopt_strays(blocks, &consumed, &mut cells, &mut spans);
        // Rows, top to bottom by their highest cell.
        let mut rows: Vec<(u32, Vec<usize>)> = Vec::new(); // (row, indexes into `cells`)
        let mut row_at: HashMap<u32, usize> = HashMap::new();
        for (k, c) in cells.iter().enumerate() {
            match row_at.get(&c.0).and_then(|&r| rows.get_mut(r)) {
                Some((_, ks)) => ks.push(k),
                None => {
                    row_at.insert(c.0, rows.len());
                    rows.push((c.0, vec![k]));
                }
            }
        }
        let top = |ks: &[usize]| ks.iter().filter_map(|&k| cells.get(k)).map(|c| c.2[3]).fold(f64::MIN, f64::max);
        rows.sort_by(|a, b| top(&b.1).total_cmp(&top(&a.1)));
        // Cells that say they span rows or columns are placed by their tags, slot by slot.
        if spans.iter().any(|s| s[0] > 1 || s[1] > 1)
            && let Some((t, row_blocks)) = spanned(blocks, &cells, &spans, &rows, rules, &mut budget)
        {
            for &i in row_blocks.iter().flatten() {
                if let Some(c) = consumed.get_mut(i) {
                    *c = true;
                }
            }
            out.push(with_drawn_header(blocks, &mut consumed, rules, t));
            continue;
        }
        // The grid: the cells' left edges, clustered.
        let mut xs: Vec<f64> = cells.iter().map(|c| c.2[0]).collect();
        xs.sort_by(f64::total_cmp);
        let mut edges: Vec<f64> = Vec::new();
        for x in xs {
            if edges.last().is_none_or(|e| x - e > COL_TOL) {
                edges.push(x);
            }
        }
        if edges.len() > MAX_COLS {
            continue;
        }
        let ncols = edges.len();
        let right = cells.iter().map(|c| c.2[2]).fold(f64::MIN, f64::max) + COL_TOL;
        let column = |x: f64| edges.iter().rposition(|e| *e <= x + COL_TOL).unwrap_or(0);
        let x0 = |k: usize| cells.get(k).map_or(0.0, |c| c.2[0]);
        // Rows the tags keep apart but the page draws on one line, in columns of their own (a
        // tax table's side-by-side groups, each tagged as its own `TR`), are one row of the grid.
        let span_of =
            |ks: &[usize]| ks.iter().filter_map(|&k| cells.get(k)).fold([f64::MAX, f64::MIN], |[lo, hi], c| [lo.min(c.2[1]), hi.max(c.2[3])]);
        let mut merged: Vec<(u32, Vec<usize>)> = Vec::with_capacity(rows.len());
        for (id, ks) in rows {
            if let Some((_, prev)) = merged.last_mut() {
                let ([a0, a1], [b0, b1]) = (span_of(prev), span_of(&ks));
                let shared = a1.min(b1) - a0.max(b0);
                let taken: Vec<usize> = prev.iter().map(|&k| column(x0(k))).collect();
                if shared > 0.5 * (a1 - a0).min(b1 - b0) && ks.iter().all(|&k| !taken.contains(&column(x0(k)))) {
                    prev.extend(ks);
                    continue;
                }
            }
            merged.push((id, ks));
        }
        let mut rows = merged;
        let mut rows_out = Vec::with_capacity(rows.len());
        let mut row_blocks = Vec::with_capacity(rows.len());
        for (_, ks) in &mut rows {
            ks.sort_by(|&a, &b| x0(a).total_cmp(&x0(b)));
            let mut row = Vec::new();
            let mut sources = Vec::new();
            let mut at = 0usize;
            for (n, &k) in ks.iter().enumerate() {
                let Some((_, ps, rect)) = cells.get(k) else { continue };
                let start = column(rect[0]).max(at);
                if start >= ncols {
                    break;
                }
                // Up to the next cell's column, and no further than the text reaches.
                let next = ks.get(n + 1).map_or(ncols, |&k| column(x0(k)).max(start + 1));
                let reach = edges.iter().skip(start + 1).take_while(|e| **e < rect[2] - COL_TOL).count() + 1;
                let span = reach.min(next.saturating_sub(start)).max(1);
                while at < start {
                    row.push(Cell { text: String::new(), size: 11.0, span: 1, ..Cell::default() });
                    at += 1;
                }
                let ps: Vec<&Block> = ps.iter().filter_map(|&i| blocks.get(i)).collect();
                let Some(first) = ps.first() else { continue };
                let (text, runs) = cell_content(ps.clone());
                row.push(Cell {
                    text,
                    runs,
                    size: first.size,
                    bold: first.bold,
                    italic: first.italic,
                    color: first.color,
                    span,
                    rect: *rect,
                    font: first.font.clone(),
                    ..Cell::default()
                });
                at += span;
                sources.extend(cells.get(k).map(|c| c.1.clone()).unwrap_or_default());
            }
            rows_out.push(row);
            row_blocks.push(sources);
        }
        let frame = if rules.is_empty() { None } else { ruled(blocks, rules, &row_blocks, &edges, right, &mut budget) };
        for &i in row_blocks.iter().flatten() {
            if let Some(c) = consumed.get_mut(i) {
                *c = true;
            }
        }
        let rect = [
            edges.first().copied().unwrap_or(0.0),
            cells.iter().map(|c| c.2[1]).fold(f64::MAX, f64::min),
            right,
            cells.iter().map(|c| c.2[3]).fold(f64::MIN, f64::max),
        ];
        out.push(with_drawn_header(blocks, &mut consumed, rules, Table { rect, cols: edges, rows: rows_out, ruled: frame }));
    }
    (out, consumed)
}

/// At most this many blocks are checked for text a table's tags leave out.
const MAX_STRAY_CHECKS: usize = 20_000;

/// Text the page draws inside a tagged table's frame that its tags leave outside it (a header
/// cell's words tagged as a paragraph before the table) becomes a cell of its own: in the
/// topmost row it sits beside, spanning every row it sits beside. Runs of one structure element
/// are one cell. Text over a tagged cell's own text is left alone.
fn adopt_strays(blocks: &[Block], consumed: &[bool], cells: &mut Vec<(u32, Vec<usize>, [f64; 4])>, spans: &mut Vec<[usize; 2]>) {
    if blocks.len() > MAX_STRAY_CHECKS {
        return;
    }
    let union = |a: [f64; 4], b: [f64; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    let Some(frame) = cells.iter().map(|c| c.2).reduce(union) else { return };
    let crosses = |a: [f64; 4], b: [f64; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
    let mut strays: Vec<(Option<u32>, Vec<usize>, [f64; 4])> = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        let r = b.rect;
        let inside = r[0] >= frame[0] - 1.0 && r[2] <= frame[2] + 1.0 && r[1] >= frame[1] - 1.0 && r[3] <= frame[3] + 1.0;
        if b.cell.is_some() || consumed.get(i) == Some(&true) || b.rotation.abs() > 0.5 || b.text.trim().is_empty() || !inside {
            continue;
        }
        if cells.iter().any(|c| crosses(c.2, r)) {
            continue;
        }
        match strays.iter_mut().find(|s| b.element.is_some() && s.0 == b.element) {
            Some(s) => {
                s.1.push(i);
                s.2 = union(s.2, r);
            }
            None => strays.push((b.element, vec![i], r)),
        }
    }
    if strays.is_empty() {
        return;
    }
    // Each row's vertical extent, from its own cells.
    let mut extents: Vec<(u32, [f64; 2])> = Vec::new();
    for c in cells.iter() {
        match extents.iter_mut().find(|e| e.0 == c.0) {
            Some(e) => e.1 = [e.1[0].min(c.2[1]), e.1[1].max(c.2[3])],
            None => extents.push((c.0, [c.2[1], c.2[3]])),
        }
    }
    for (_, members, rect) in strays {
        let beside: Vec<&(u32, [f64; 2])> = extents.iter().filter(|e| e.1[0] < rect[3] && rect[1] < e.1[1]).collect();
        let Some(top) = beside.iter().max_by(|a, b| a.1[1].total_cmp(&b.1[1])) else { continue };
        cells.push((top.0, members, rect));
        spans.push([beside.len().max(1), 1]);
    }
}

/// Points within which two rules' positions are one, or two pieces of a rule touch.
const JOIN_TOL: f64 = 1.5;
/// The most rules a page is searched with for a table's drawn header; past it there is none.
const MAX_HEADER_RULES: usize = 4000;
/// The most cells a drawn header has.
const MAX_HEADER_CELLS: usize = 256;
/// The most boxed blocks above a table that are looked at for its drawn header.
const MAX_HEADER_CANDIDATES: usize = 4096;

/// Tagged table `t` with the header the page draws over it as its first rows, when its tags leave
/// the header out (a table of figures can tag only its figures). The header is the untagged text just
/// above the table that the page's rules box: each block's cell runs between the vertical rules
/// beside it and the rules over and under it (a rule that ends between its text and the row below
/// ends it too), so a heading over several columns spans them and one beside several rows spans
/// those. The grid's columns are those boxes' edges, the table's columns fall in them by their
/// text, and the header's blocks are marked in `consumed`. `t` as it is when there is no such
/// header, its boxes overlap, or the table's columns don't fit under it.
fn with_drawn_header(blocks: &[Block], consumed: &mut [bool], rules: &[[f64; 4]], t: Table) -> Table {
    match drawn_header(blocks, consumed, rules, &t) {
        Some((table, used)) => {
            for i in used {
                if let Some(c) = consumed.get_mut(i) {
                    *c = true;
                }
            }
            table
        }
        None => t,
    }
}

/// A header block's box [x0, y0, x1, y1] and the blocks in it.
type HeaderBox = ([f64; 4], Vec<usize>);

/// [`with_drawn_header`]'s table and the blocks its header takes, or `None`.
fn drawn_header(blocks: &[Block], consumed: &[bool], rules: &[[f64; 4]], t: &Table) -> Option<(Table, Vec<usize>)> {
    if rules.len() > MAX_HEADER_RULES || t.rows.is_empty() || !t.rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    let boxes = header_boxes(blocks, consumed, rules, t)?;
    let dedup = |mut vs: Vec<f64>| {
        vs.sort_by(f64::total_cmp);
        vs.dedup_by(|a, b| (*a - *b).abs() <= JOIN_TOL);
        vs
    };
    let mut xs = dedup(boxes.iter().flat_map(|b| [b.0[0], b.0[2]]).collect());
    let mut ys = dedup(boxes.iter().flat_map(|b| [b.0[1], b.0[3]]).collect());
    ys.reverse();
    // Each column of the table, by the middle of its text.
    let middles: Vec<Option<f64>> = (0..t.cols.len())
        .map(|k| {
            let mut ext = [f64::INFINITY, f64::NEG_INFINITY];
            for row in &t.rows {
                let mut c = 0usize;
                for cell in row {
                    if c == k && cell.span <= 1 && !cell.merged && cell.rect != [0.0; 4] && cell.rect.iter().all(|v| v.is_finite()) {
                        ext = [ext[0].min(cell.rect[0]), ext[1].max(cell.rect[2])];
                    }
                    c = c.saturating_add(cell.span.max(1));
                }
            }
            let m = (ext[0] + ext[1]) / 2.0;
            m.is_finite().then_some(m)
        })
        .collect();
    // A gap between columns that neither a header box nor the table's text is in (the space
    // between two halves of a page-wide table) is no column of its own: it joins the next one.
    let mut j = 0;
    while j + 2 < xs.len() {
        let (Some(&a), Some(&z)) = (xs.get(j), xs.get(j + 1)) else { break };
        let boxed = boxes.iter().any(|b| b.0[0] < z - JOIN_TOL && b.0[2] > a + JOIN_TOL);
        let text = middles.iter().flatten().any(|m| *m >= a && *m < z);
        if boxed || text {
            j += 1;
        } else {
            xs.remove(j + 1);
        }
    }
    split_shared_columns(&mut xs, t);
    let ncols = xs.len().checked_sub(1).filter(|n| (1..=MAX_COLS).contains(n))?;
    let nrows = ys.len().checked_sub(1).filter(|n| *n >= 1)?;
    let mut rows = header_cells(blocks, &boxes, &xs, &ys, ncols, nrows)?;
    // The table's rows, each cell in the columns its text falls in: by the cell's own text, as
    // figures set flush right start at different edges, which the tags' grid takes for columns.
    let column_at = |x: f64| xs.iter().rposition(|e| *e <= x).filter(|j| *j < ncols);
    for old in &t.rows {
        let mut slots: Vec<Option<Cell>> = vec![None; ncols];
        let mut taken = vec![false; ncols];
        for cell in old.iter().filter(|c| !c.text.is_empty() || c.merged || c.rows_below > 0) {
            let r = cell.rect;
            if !r.iter().all(|v| v.is_finite()) || r[2] < r[0] {
                return None;
            }
            let inset = COL_TOL.min((r[2] - r[0]) / 2.0);
            let (first, last) = (column_at(r[0] + inset)?, column_at(r[2] - inset)?);
            let cover = taken.get_mut(first..=last)?;
            if cover.iter().any(|t| *t) {
                return None;
            }
            cover.iter_mut().for_each(|t| *t = true);
            *slots.get_mut(first)? = Some(Cell { span: last - first + 1, ..cell.clone() });
        }
        let mut row = Vec::with_capacity(ncols);
        let mut j = 0usize;
        while j < ncols {
            match slots.get_mut(j).and_then(Option::take) {
                Some(cell) => {
                    j += cell.span.max(1);
                    row.push(cell);
                }
                None => {
                    row.push(Cell { size: 11.0, span: 1, ..Cell::default() });
                    j += 1;
                }
            }
        }
        rows.push(row);
    }
    let used = boxes.iter().flat_map(|b| b.1.iter().copied()).collect();
    let (&left, &right, &top) = (xs.first()?, xs.last()?, ys.first()?);
    Some((Table { rect: [left, t.rect[1], right, top], cols: xs.get(..ncols)?.to_vec(), rows, ruled: t.ruled }, used))
}

/// The most cells of a table looked at for header columns they share.
const MAX_SHARED_CELLS: usize = 100_000;

/// Splits the header columns `xs` (left to right) where table `t` sets two cells of one row in
/// one of them: a header box over several columns of figures with no rule between them ("Your
/// tax is" over four filing statuses). Each such column splits in the middle of each gap the
/// text of those rows leaves across it, so each figure gets a column and the box spans them.
fn split_shared_columns(xs: &mut Vec<f64>, t: &Table) {
    if t.rows.iter().map(Vec::len).fold(0usize, usize::saturating_add) > MAX_SHARED_CELLS {
        return;
    }
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[2] >= r[0];
    let column_of = |x: f64| xs.iter().rposition(|e| *e <= x);
    // The extents of each column's cells, from the rows that have two or more cells there. Each
    // cell's column is found once.
    let mut spans: Vec<Vec<[f64; 2]>> = vec![Vec::new(); xs.len()];
    for row in &t.rows {
        let mut here: Vec<(usize, [f64; 2])> = row
            .iter()
            .filter(|c| !c.text.trim().is_empty() && !c.merged && finite(&c.rect))
            .filter_map(|c| {
                let r = [c.rect[0], c.rect[2]];
                let inset = COL_TOL.min((r[1] - r[0]) / 2.0);
                let j = column_of(r[0] + inset)?;
                (column_of(r[1] - inset) == Some(j)).then_some((j, r))
            })
            .collect();
        here.sort_by_key(|(j, _)| *j);
        for group in here.chunk_by(|p, q| p.0 == q.0).filter(|g| g.len() >= 2) {
            if let Some(column) = group.first().and_then(|(j, _)| spans.get_mut(*j)) {
                column.extend(group.iter().map(|(_, r)| *r));
            }
        }
    }
    let mut splits: Vec<f64> = Vec::new();
    for (j, mut spans) in spans.into_iter().enumerate() {
        let (Some(&a), Some(&z)) = (xs.get(j), xs.get(j + 1)) else { break };
        spans.sort_by(|p, q| p[0].total_cmp(&q[0]));
        let mut reach = f64::NEG_INFINITY;
        for s in spans {
            if reach.is_finite() && s[0] > reach && s[0] > a && reach < z {
                splits.push((reach + s[0]) / 2.0);
            }
            reach = reach.max(s[1]);
        }
    }
    if splits.is_empty() {
        return;
    }
    xs.extend(splits);
    xs.sort_by(f64::total_cmp);
}

/// The boxes of the header the page draws over table `t` ([`with_drawn_header`]), at least two,
/// apart from each other and ending where the table starts; `None` when there are none such.
fn header_boxes(blocks: &[Block], consumed: &[bool], rules: &[[f64; 4]], t: &Table) -> Option<Vec<HeaderBox>> {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    // Vertical rules as [x, bottom, top], the pieces of one rule joined.
    let mut pieces: Vec<[f64; 3]> = rules
        .iter()
        .filter(|r| finite(r) && r[2] - r[0] <= RULE_THICK && r[3] - r[1] > RULE_THICK)
        .map(|r| [(r[0] + r[2]) / 2.0, r[1], r[3]])
        .collect();
    pieces.sort_by(|a, b| (a[0] / JOIN_TOL).round().total_cmp(&(b[0] / JOIN_TOL).round()).then(a[1].total_cmp(&b[1])));
    let mut down: Vec<[f64; 3]> = Vec::with_capacity(pieces.len());
    for v in pieces {
        match down.last_mut() {
            Some(l) if (l[0] - v[0]).abs() <= JOIN_TOL && v[1] <= l[2] + JOIN_TOL && v[2] >= l[1] - JOIN_TOL => {
                l[1] = l[1].min(v[1]);
                l[2] = l[2].max(v[2]);
            }
            _ => down.push(v),
        }
    }
    // Horizontal rules as [x0, x1, y].
    let across: Vec<[f64; 3]> = rules
        .iter()
        .filter(|r| finite(r) && r[3] - r[1] <= RULE_THICK && r[2] - r[0] > RULE_THICK)
        .map(|r| [r[0], r[2], (r[1] + r[3]) / 2.0])
        .collect();
    let top_of_table = t.rect[3];
    // A cell's padding, between its rules and its text, grows with the text: the header's rules
    // stand up to [`SNAP`] or one em of the table's text (its largest cell size) from it.
    let text_size = t.rows.iter().flatten().map(|c| c.size).filter(|s| s.is_finite() && *s > 0.0).fold(0.0, f64::max);
    let snap = SNAP.max(text_size);
    let reach = [t.rect[0] - 2.0 * snap, t.rect[2] + 2.0 * snap];
    let covers = |v: &[f64; 3], y: f64| v[1] - JOIN_TOL <= y && y <= v[2] + JOIN_TOL;
    let mut boxes: Vec<HeaderBox> = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        let r = b.rect;
        if b.cell.is_some() || consumed.get(i) == Some(&true) || b.rotation.abs() > 0.5 || b.text.trim().is_empty() || !finite(&r) {
            continue;
        }
        if r[1] < top_of_table - COL_TOL || r[0] < reach[0] || r[2] > reach[1] {
            continue;
        }
        let mid = (r[1] + r[3]) / 2.0;
        let left = down.iter().filter(|v| v[0] <= r[0] + JOIN_TOL && covers(v, mid)).max_by(|a, b| a[0].total_cmp(&b[0]));
        let right = down.iter().filter(|v| v[0] >= r[2] - JOIN_TOL && covers(v, mid)).min_by(|a, b| a[0].total_cmp(&b[0]));
        let (Some(left), Some(right)) = (left, right) else { continue };
        if left[0] < reach[0] || right[0] > reach[1] || right[0] - left[0] <= JOIN_TOL {
            continue;
        }
        let x = (left[0] + right[0]) / 2.0;
        let crossing = |h: &&[f64; 3]| h[0] <= x && x <= h[1];
        let over = across.iter().filter(crossing).map(|h| h[2]).filter(|y| *y >= r[3] - JOIN_TOL).fold(f64::INFINITY, f64::min);
        let top = over.min(left[2]).min(right[2]);
        let under = across.iter().filter(crossing).map(|h| h[2]).filter(|y| *y <= r[1] + JOIN_TOL).fold(f64::NEG_INFINITY, f64::max);
        // A rule between the box's sides that stops under the text ends the box there.
        let inner = down
            .iter()
            .filter(|v| v[0] > left[0] + JOIN_TOL && v[0] < right[0] - JOIN_TOL && v[2] <= r[1] + JOIN_TOL)
            .map(|v| v[2])
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = under.max(left[1]).max(right[1]).max(inner);
        if !top.is_finite() || !bottom.is_finite() || top < r[3] - JOIN_TOL || bottom > r[1] + JOIN_TOL {
            continue;
        }
        if boxes.len() >= MAX_HEADER_CANDIDATES {
            return None;
        }
        boxes.push(([left[0], bottom, right[0], top], vec![i]));
    }
    // A block whose box lies in another's (a line set under a heading's first, in its cell) is
    // part of that cell.
    let inside =
        |a: &[f64; 4], b: &[f64; 4]| a[0] >= b[0] - JOIN_TOL && a[2] <= b[2] + JOIN_TOL && a[1] >= b[1] - JOIN_TOL && a[3] <= b[3] + JOIN_TOL;
    let mut merged: Vec<HeaderBox> = Vec::with_capacity(boxes.len());
    // Largest first, so a box finds the one it lies in already placed.
    boxes.sort_by(|a, b| ((b.0[2] - b.0[0]) * (b.0[3] - b.0[1])).total_cmp(&((a.0[2] - a.0[0]) * (a.0[3] - a.0[1]))));
    for (rect, members) in boxes {
        match merged.iter_mut().find(|m| inside(&rect, &m.0)) {
            Some(host) => host.1.extend(members),
            None => merged.push((rect, members)),
        }
    }
    // The header is the boxes stacked on the table: each one stands on the table's top or on the
    // top of another such box (its rule is the other's). Boxed text higher up the page, a form's
    // fields above its table, is no part of it. Lowest first, so a box finds the boxes under it
    // already taken.
    merged.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    let mut stacked: Vec<HeaderBox> = Vec::with_capacity(merged.len());
    for b in merged {
        let bottom = b.0[1];
        let on_table = (top_of_table - COL_TOL..=top_of_table + snap).contains(&bottom);
        if on_table || stacked.iter().any(|s| (s.0[3] - bottom).abs() <= JOIN_TOL) {
            stacked.push(b);
        }
    }
    let merged = stacked;
    if merged.len() < 2 || merged.len() > MAX_HEADER_CELLS {
        return None;
    }
    let overlap = |a: &[f64; 4], b: &[f64; 4]| a[0] < b[2] - JOIN_TOL && b[0] < a[2] - JOIN_TOL && a[1] < b[3] - JOIN_TOL && b[1] < a[3] - JOIN_TOL;
    if merged.iter().enumerate().any(|(n, a)| merged.iter().skip(n + 1).any(|b| overlap(&a.0, &b.0))) {
        return None;
    }
    // The header ends where the table starts.
    let low = merged.iter().map(|b| b.0[1]).fold(f64::INFINITY, f64::min);
    (top_of_table - COL_TOL..=top_of_table + snap).contains(&low).then_some(merged)
}

/// The header rows of `boxes` on the grid of columns `xs` (left to right) and rows `ys` (top
/// down): each box a cell spanning the columns and rows it covers, slots it covers below its
/// first row merged into it, and slots no box covers empty.
fn header_cells(blocks: &[Block], boxes: &[HeaderBox], xs: &[f64], ys: &[f64], ncols: usize, nrows: usize) -> Option<Vec<Vec<Cell>>> {
    let start_col = |x: f64| xs.iter().rposition(|e| *e <= x + JOIN_TOL);
    let end_col = |x: f64| xs.iter().position(|e| *e >= x - JOIN_TOL);
    let row_at = |y: f64| ys.iter().position(|e| *e <= y + JOIN_TOL);
    // Each box's [first column, columns, first row, rows].
    let mut placed: Vec<([usize; 4], &[usize])> = Vec::with_capacity(boxes.len());
    for (rect, members) in boxes {
        let (c0, c1, r0, r1) = (start_col(rect[0])?, end_col(rect[2])?, row_at(rect[3])?, row_at(rect[1])?);
        if c1 <= c0 || r1 <= r0 {
            return None;
        }
        placed.push(([c0, c1 - c0, r0, r1 - r0], members));
    }
    let mut rows = Vec::with_capacity(nrows);
    for r in 0..nrows {
        let mut row = Vec::new();
        let mut c = 0usize;
        while c < ncols {
            let Some(([_, span, r0, rs], members)) = placed.iter().find(|p| p.0[0] == c && p.0[2] <= r && r < p.0[2] + p.0[3]) else {
                row.push(Cell { size: 11.0, span: 1, ..Cell::default() });
                c += 1;
                continue;
            };
            let ps: Vec<&Block> = members.iter().filter_map(|&i| blocks.get(i)).collect();
            let rect = ps.iter().map(|b| b.rect).reduce(|a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])]).unwrap_or([0.0; 4]);
            let (text, runs) = cell_content(ps.clone());
            row.push(match ps.first() {
                Some(first) if *r0 == r => Cell {
                    text,
                    runs,
                    size: first.size,
                    bold: first.bold,
                    italic: first.italic,
                    color: first.color,
                    span: *span,
                    rect,
                    rows_below: rs - 1,
                    merged: false,
                    font: first.font.clone(),
                    pitch: None,
                },
                _ => Cell { size: 11.0, span: *span, rect, merged: true, ..Cell::default() },
            });
            c += span;
        }
        rows.push(row);
    }
    Some(rows)
}

/// A tagged table whose cells declare row and column spans, laid out as the tags place them
/// (ISO 32000-2 §14.8.5.7, as HTML lays out `rowspan` and `colspan`): each row's cells, left to
/// right, take the next free slots, and a cell spanning rows covers the slots below it. Each grid
/// column starts at the leftmost text of the cells that start in it. Also the source paragraphs
/// of each row. `None` when the grid is too wide, a column has no cell starting in it, or the
/// columns are out of order on the page.
type Spanned = (Table, Vec<Vec<usize>>);
fn spanned(
    blocks: &[Block],
    cells: &[(u32, Vec<usize>, [f64; 4])],
    spans: &[[usize; 2]],
    rows: &[(u32, Vec<usize>)],
    rules: &[[f64; 4]],
    budget: &mut usize,
) -> Option<Spanned> {
    let nrows = rows.len();
    // (row, column, cell, rows, columns) of each placed cell.
    let mut placed: Vec<(usize, usize, usize, usize, usize)> = Vec::new();
    let mut taken: std::collections::HashSet<(usize, usize)> = std::collections::HashSet::new();
    let mut ncols = 0usize;
    let x0 = |k: usize| cells.get(k).map_or(f64::MAX, |c| c.2[0]);
    // Each row's extent down the page, from its cells that span only it (in rows' order). A cell whose text
    // reaches beside the rows below spans them, whatever its tags say: tags that leave a
    // `RowSpan` out would otherwise shift every later cell of those rows a column left.
    let extent: Vec<Option<[f64; 2]>> = rows
        .iter()
        .map(|(_, ks)| {
            ks.iter()
                .filter(|&&k| spans.get(k).is_some_and(|s| s[0] == 1))
                .filter_map(|&k| cells.get(k))
                .map(|c| [c.2[1], c.2[3]])
                .reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
        })
        .collect();
    let drawn_rows = |r: usize, k: usize| {
        let Some(rect) = cells.get(k).map(|c| c.2) else { return 1 };
        1 + extent.iter().skip(r + 1).take_while(|e| e.is_some_and(|e| rect[1] < e[1] - 1.0)).count()
    };
    for (r, (_, ks)) in rows.iter().enumerate() {
        let mut ks = ks.clone();
        ks.sort_by(|&a, &b| x0(a).total_cmp(&x0(b)));
        let mut c = 0usize;
        for k in ks {
            while taken.contains(&(r, c)) {
                c += 1;
            }
            let [rs, cs] = spans.get(k).copied().unwrap_or([1, 1]);
            let (rs, cs) = (rs.max(drawn_rows(r, k)).clamp(1, nrows - r), cs.max(1));
            let end = c.checked_add(cs).filter(|e| *e <= MAX_COLS)?;
            // A cell whose spans reach a slot a cell above already covers overlaps it: the tags
            // don't place the cells in one grid.
            if (0..rs).any(|dr| (c..end).any(|dc| taken.contains(&(r + dr, dc)))) {
                return None;
            }
            for dr in 0..rs {
                for dc in c..end {
                    taken.insert((r + dr, dc));
                }
            }
            placed.push((r, c, k, rs, cs));
            c = end;
            ncols = ncols.max(end);
        }
    }
    let mut edges: Vec<f64> = Vec::with_capacity(ncols);
    for col in 0..ncols {
        let starting = || placed.iter().filter(move |p| p.1 == col);
        let single = starting().filter(|p| p.4 == 1).map(|p| x0(p.2)).fold(f64::MAX, f64::min);
        let edge = if single < f64::MAX { single } else { starting().map(|p| x0(p.2)).fold(f64::MAX, f64::min) };
        if edge == f64::MAX || edges.last().is_some_and(|e| *e >= edge) {
            return None;
        }
        edges.push(edge);
    }
    let mut out_rows = Vec::with_capacity(nrows);
    let mut row_blocks = Vec::with_capacity(nrows);
    for r in 0..nrows {
        let (mut row, mut sources, mut c) = (Vec::new(), Vec::new(), 0usize);
        while c < ncols {
            if let Some(&(_, _, k, rs, cs)) = placed.iter().find(|p| p.0 == r && p.1 == c) {
                let (_, ps, rect) = cells.get(k)?;
                let paras: Vec<&Block> = ps.iter().filter_map(|&i| blocks.get(i)).collect();
                let first = paras.first()?;
                let (size, bold, italic, color) = (first.size, first.bold, first.italic, first.color);
                let font = first.font.clone();
                let (text, runs) = cell_content(paras);
                row.push(Cell { text, size, bold, italic, color, span: cs, rect: *rect, rows_below: rs - 1, merged: false, font, runs, pitch: None });
                sources.extend(ps.iter().copied());
                c += cs;
            } else if let Some(&(_, _, k, _, cs)) = placed.iter().find(|p| p.0 < r && r < p.0 + p.3 && p.1 == c) {
                let rect = cells.get(k).map_or([0.0; 4], |c| c.2);
                row.push(Cell { size: 11.0, span: cs, rect, merged: true, ..Cell::default() });
                c += cs;
            } else {
                row.push(Cell { size: 11.0, span: 1, ..Cell::default() });
                c += 1;
            }
        }
        out_rows.push(row);
        row_blocks.push(sources);
    }
    let right = cells.iter().map(|c| c.2[2]).fold(f64::MIN, f64::max) + COL_TOL;
    let (bottom, top) = (cells.iter().map(|c| c.2[1]).fold(f64::MAX, f64::min), cells.iter().map(|c| c.2[3]).fold(f64::MIN, f64::max));
    // Each row's extent again, now from the cells placed in it alone.
    let extent: Vec<Option<[f64; 2]>> = (0..nrows)
        .map(|r| {
            placed
                .iter()
                .filter(|p| p.0 == r && p.3 == 1)
                .filter_map(|p| cells.get(p.2))
                .map(|c| [c.2[1], c.2[3]])
                .reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
        })
        .collect();
    let grid = Grid { placed: &placed, extent: &extent, ncols };
    let (edges, right, ruled) = framed(&grid, edges, right, [bottom, top], rules, budget);
    let rect = [edges.first().copied().unwrap_or(0.0), bottom, right, top];
    Some((Table { rect, cols: edges, rows: out_rows, ruled }, row_blocks))
}

/// A spanned table's slots: each placed cell's (row, column, cell, rows, columns), each row's
/// extent down the page from its cells that span only it, and how many columns there are.
struct Grid<'g> {
    placed: &'g [(usize, usize, usize, usize, usize)],
    extent: &'g [Option<[f64; 2]>],
    ncols: usize,
}

/// How far (points) left of a column's text the rule that starts the column may be.
const SNAP: f64 = 12.0;

/// A spanned table's column `edges` and `right` end moved onto the vertical rules the page
/// draws just left of each column's text and just right of the last, and whether the rules
/// separate every pair of neighbouring cells, as [`ruled`] says for a plain grid: a boundary
/// inside a cell that spans rows or columns needs no rule. `[bottom, top]` is the table's text.
fn framed(
    g: &Grid,
    mut edges: Vec<f64>,
    right: f64,
    [bottom, top]: [f64; 2],
    rules: &[[f64; 4]],
    budget: &mut usize,
) -> (Vec<f64>, f64, Option<[bool; 4]>) {
    let beside = |r: &&[f64; 4]| r[1] < top && bottom < r[3];
    let vertical: Vec<&[f64; 4]> = rules.iter().filter(|r| r[2] - r[0] <= RULE_THICK && r[3] - r[1] > RULE_THICK).filter(beside).collect();
    let horizontal: Vec<&[f64; 4]> = rules.iter().filter(|r| r[3] - r[1] <= RULE_THICK && r[2] - r[0] > RULE_THICK).collect();
    if vertical.is_empty() && horizontal.is_empty() {
        return (edges, right, None);
    }
    let mid = |r: &[f64; 4]| (r[0] + r[2]) / 2.0;
    let xs: Vec<f64> = vertical.iter().map(|r| mid(r)).collect();
    // Each column starts at the rule just left of its text, when that rule is not past the
    // previous column's start; the table ends at the rule just right of its text.
    for k in 0..edges.len() {
        let floor = if k == 0 { f64::MIN } else { edges.get(k - 1).copied().unwrap_or(f64::MIN) };
        if let Some(e) = edges.get(k).copied()
            && let Some(x) = xs.iter().copied().filter(|x| *x <= e + 0.5 && e - x <= SNAP && *x > floor + 1.0).reduce(f64::max)
            && let Some(slot) = edges.get_mut(k)
        {
            *slot = x;
        }
    }
    // Not the rule that starts the last column: the table would end where that column starts.
    let last_start = edges.last().copied().unwrap_or(f64::MIN);
    let right =
        xs.iter().copied().filter(|x| *x > last_start + 1.0 && *x >= right - COL_TOL - SNAP && *x <= right + SNAP).reduce(f64::min).unwrap_or(right);
    let mut find = |set: &[&[f64; 4]], hit: &dyn Fn(&[f64; 4]) -> bool| -> bool {
        set.iter().any(|r| {
            *budget = budget.saturating_sub(1);
            *budget > 0 && hit(r)
        })
    };
    let cover = |r: usize, c: usize| g.placed.iter().position(|p| p.0 <= r && r < p.0 + p.3 && p.1 <= c && c < p.1 + p.4);
    let nrows = g.extent.len();
    let ends: Vec<f64> = edges.iter().skip(1).copied().chain(std::iter::once(right)).collect();
    let column_mid = |c: usize| edges.get(c).zip(ends.get(c)).map(|(a, b)| (a + b) / 2.0);
    let mut inside = true;
    'rows: for r in 0..nrows {
        let Some(e) = g.extent.get(r).copied().flatten() else {
            inside = false;
            break;
        };
        let y = (e[0] + e[1]) / 2.0;
        for c in 1..g.ncols {
            if cover(r, c).is_some() && cover(r, c) == cover(r, c - 1) {
                continue;
            }
            let (lo, x) = (edges.get(c - 1).copied().unwrap_or(f64::MIN), edges.get(c).copied().unwrap_or(f64::MAX));
            if !find(&vertical, &|v| lo + COL_TOL < mid(v) && mid(v) <= x + COL_TOL && v[1] <= y && y <= v[3]) {
                inside = false;
                break 'rows;
            }
        }
        let Some(below) = g.extent.get(r + 1).copied().flatten() else { continue };
        for c in 0..g.ncols {
            if cover(r, c).is_some() && cover(r, c) == cover(r + 1, c) {
                continue;
            }
            let Some(x) = column_mid(c) else { continue };
            if !find(&horizontal, &|h| {
                let hy = (h[1] + h[3]) / 2.0;
                below[1] - COL_TOL <= hy && hy <= e[0] + COL_TOL && h[0] <= x && x <= h[2]
            }) {
                inside = false;
                break 'rows;
            }
        }
    }
    if !inside {
        return (edges, right, None);
    }
    let left = edges.first().copied().unwrap_or(0.0);
    let mids: Vec<f64> = (0..g.ncols).filter_map(column_mid).collect();
    let mut across = |lo: f64, hi: f64| {
        mids.iter().all(|&x| find(&horizontal, &|h| lo <= (h[1] + h[3]) / 2.0 && (h[1] + h[3]) / 2.0 <= hi && h[0] <= x && x <= h[2]))
    };
    let (over, under) = (across(top - COL_TOL, top + 2.0 * SNAP), across(bottom - 2.0 * SNAP, bottom + COL_TOL));
    let rows_mid: Vec<f64> = g.extent.iter().flatten().map(|e| (e[0] + e[1]) / 2.0).collect();
    let mut down = |x: f64| rows_mid.iter().all(|&y| find(&vertical, &|v| (mid(v) - x).abs() <= COL_TOL && v[1] <= y && y <= v[3]));
    let (by_left, by_right) = (down(left), down(right));
    (edges, right, Some([over, by_left, under, by_right]))
}

/// A cell's paragraphs as its text: lines top to bottom, a line apart; runs that share a line
/// (a letter in a fallback font, a link) left to right, a space between them only where the
/// source had one. A run is placed by its first row and the next one follows its last: a link in
/// the middle of a paragraph splits it into a part that ends on the link's line and a part that
/// starts there, though its box reaches back to the cell's edge on the rows below. With the text,
/// the runs it is set in ([`Cell::runs`]).
fn cell_content(mut ps: Vec<&Block>) -> (String, Vec<CellRun>) {
    let mid = |r: [f64; 4]| (r[1] + r[3]) / 2.0;
    let same_line = |a: [f64; 4], b: [f64; 4]| (a[1] <= mid(b) && mid(b) <= a[3]) || (b[1] <= mid(a) && mid(a) <= b[3]);
    ps.sort_by(|a, b| mid(first_row(b)).total_cmp(&mid(first_row(a))));
    let mut lines: Vec<Vec<&Block>> = Vec::new();
    for b in ps {
        match lines.last_mut() {
            Some(line) if line.iter().any(|a| same_line(first_row(a), first_row(b))) => line.push(b),
            _ => lines.push(vec![b]),
        }
    }
    let mut out = String::new();
    let mut runs: Vec<CellRun> = Vec::new();
    let mut prev: Option<&Block> = None;
    for mut line in lines {
        // A run whose rows are not known and that goes on to later lines starts its box at the
        // cell's edge, yet its first line follows the runs beside it: it goes last, the others
        // left to right.
        let low = line.iter().map(|b| first_row(b)[3] - first_row(b)[1]).fold(f64::INFINITY, f64::min);
        let tall = |b: &Block| first_row(b)[3] - first_row(b)[1] > low * 1.5;
        line.sort_by(|a, b| tall(a).cmp(&tall(b)).then(first_row(a)[0].total_cmp(&first_row(b)[0])));
        let mut first = true;
        for b in line {
            let style = CellRun::styled(b);
            if let Some(p) = prev {
                // A new line, unless the run before ends on the line this one starts on.
                let on_its_line = !p.row_boxes.is_empty() && same_line(last_row(p), first_row(b));
                let sep = if first && !on_its_line {
                    "\n"
                } else if p.space_around[1] || b.space_around[0] {
                    " "
                } else {
                    ""
                };
                out.push_str(sep);
                push_run(&mut runs, sep, &style);
            }
            out.push_str(b.text.trim());
            push_run(&mut runs, b.text.trim(), &style);
            prev = Some(b);
            first = false;
        }
    }
    (out, cell_runs(runs))
}

/// The dominant text rotation on `page` (in degrees, counterclockwise), weighted by character
/// count, or `0.0` when the page's text is upright.
fn page_rotation(page: &Page) -> f64 {
    let mut by: Vec<(i64, f64, usize)> = Vec::new();
    for b in &page.blocks {
        if !b.rotation.is_finite() {
            continue;
        }
        let k = b.rotation.round() as i64;
        if let Some(e) = by.iter_mut().find(|e| e.0 == k) {
            e.2 = e.2.saturating_add(b.text.len());
        } else {
            by.push((k, b.rotation, b.text.len()));
        }
    }
    by.into_iter().max_by_key(|e| e.2).filter(|e| e.1.abs() > 0.1).map_or(0.0, |e| e.1)
}

/// Transform `rect` (`[x0, y0, x1, y1]`, `y` up) into the reading frame of text turned by
/// `rotation` degrees counterclockwise (`[along0, across0, along1, across1]`). For upright text
/// (`0°`), this is `rect` itself; for text turned 90° clockwise (`-90°`), `across` decreases from
/// right to left so lines read in their natural order (#3657).
fn in_reading_frame(rect: [f64; 4], rotation: f64) -> [f64; 4] {
    if rotation.abs() <= UPRIGHT || !rotation.is_finite() {
        return rect;
    }
    let (sin, cos) = rotation.to_radians().sin_cos();
    let corners = [(rect[0], rect[1]), (rect[2], rect[1]), (rect[0], rect[3]), (rect[2], rect[3])];
    let mut out = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for (x, y) in corners {
        let along = x * cos + y * sin;
        let across = y * cos - x * sin;
        out = [out[0].min(along), out[1].min(across), out[2].max(along), out[3].max(across)];
    }
    out
}

/// Put a page's items (`(rect, line_height, item)`) into reading order (#3657):
/// - coordinates are projected into the page's reading frame so turned text reads from first line
///   to last line rather than left-to-right across vertical lines;
/// - a column continues across a paragraph gap (up to 3.5 line heights below the previous item)
///   before jumping to the top of the next column on its right, unless an unread item sits above
///   the continuation in its own horizontal span, sits to its left, continues the previous item
///   on the same line, or lies between the two and is the next to read in its own span: lines
///   are read in order, so a label set on a line of its own beside indented text, or a heading
///   centred over it, is read where it stands and not after the column it sits beside.
pub(crate) fn reading_order<T>(page: &Page, parts: Vec<([f64; 4], f64, T)>) -> Vec<T> {
    let rot = page_rotation(page);
    let mut parts: Vec<([f64; 4], f64, T)> = parts.into_iter().map(|(r, h, item)| (in_reading_frame(r, rot), h.clamp(1.0, 200.0), item)).collect();
    if parts.len() <= 1 {
        return parts.into_iter().map(|x| x.2).collect();
    }
    const MAX_COLUMN_ORDER: usize = 2000;
    // At most this many items between two of a column are looked at, each against the page's
    // unread items, so a hostile page of many stacked items stays bounded.
    const MAX_SKIPPED: usize = 16;
    if parts.len() > MAX_COLUMN_ORDER {
        parts.sort_by(|a, b| b.0[3].total_cmp(&a.0[3]).then(a.0[0].total_cmp(&b.0[0])));
        return parts.into_iter().map(|x| x.2).collect();
    }
    let beside_left = |cb: &[f64; 4], lb: &[f64; 4]| lb[2] <= cb[0] + COL_TOL && same_line(*lb, *cb);
    let inline_after = |pb: &[f64; 4], ph: f64, rb: &[f64; 4]| rb[0] >= pb[2] - 1.0 && rb[0] <= pb[2] + INLINE_GAP * ph && same_line(*rb, *pb);
    let mut remaining: Vec<usize> = (0..parts.len()).collect();
    let mut order: Vec<usize> = Vec::with_capacity(parts.len());
    while let Some(&top) = remaining.iter().max_by(|&&a, &&b| parts[a].0[3].total_cmp(&parts[b].0[3]).then(parts[b].0[0].total_cmp(&parts[a].0[0]))) {
        let next_in_column = order.last().and_then(|&prev| {
            let (pb, ph) = (parts[prev].0, parts[prev].1);
            if remaining.iter().any(|&r| inline_after(&pb, ph, &parts[r].0)) {
                return None;
            }
            let tol = ph * 0.5;
            let c = remaining
                .iter()
                .copied()
                .filter(|&c| {
                    let cb = parts[c].0;
                    let overlap = cb[2].min(pb[2]) - cb[0].max(pb[0]);
                    let minw = (cb[2] - cb[0]).min(pb[2] - pb[0]).max(1.0);
                    cb[3] <= pb[1] + tol && pb[1] - cb[3] <= ph * 3.5 && overlap > minw * 0.3
                })
                .max_by(|&a, &b| parts[a].0[3].total_cmp(&parts[b].0[3]).then(parts[b].0[0].total_cmp(&parts[a].0[0])))?;
            let cb = parts[c].0;
            let blocked = remaining.iter().any(|&r| {
                if r == c {
                    return false;
                }
                let rb = parts[r].0;
                (rb[3] > cb[3] + tol && rb[2].min(cb[2]) > rb[0].max(cb[0])) || beside_left(&cb, &rb)
            });
            let above_in_span = |r: usize| {
                let rb = parts[r].0;
                remaining.iter().any(|&o| {
                    let ob = parts[o].0;
                    o != r && ob[3] > rb[3] + tol && ob[2].min(rb[2]) > ob[0].max(rb[0])
                })
            };
            // The unread items between the two, below the previous item and above the
            // continuation; one that nothing unread sits above in its own span is the next line.
            let skipped = remaining
                .iter()
                .copied()
                .filter(|&r| r != c && parts[r].0[3] <= pb[1] + tol && parts[r].0[1] >= cb[3] - tol)
                .take(MAX_SKIPPED)
                .any(|r| !above_in_span(r));
            (!blocked && !skipped).then_some(c)
        });
        let pick = next_in_column.unwrap_or_else(|| {
            let tb = parts[top].0;
            remaining
                .iter()
                .copied()
                .filter(|&c| beside_left(&tb, &parts[c].0))
                .min_by(|&a, &b| parts[a].0[0].total_cmp(&parts[b].0[0]).then(parts[b].0[3].total_cmp(&parts[a].0[3])))
                .unwrap_or(top)
        });
        remaining.retain(|&r| r != pick);
        order.push(pick);
    }
    let mut slots: Vec<Option<T>> = parts.into_iter().map(|(_, _, item)| Some(item)).collect();
    order.into_iter().filter_map(|i| slots.get_mut(i).and_then(Option::take)).collect()
}

/// The most item boxes [`split_at_strays`] looks at for one table, so a hostile page of many
/// rows and many items between them stays quick.
const STRAY_BUDGET: usize = 1_000_000;

/// The top and bottom of the text of `row` (y up): the highest top and the lowest bottom of its
/// cells that have text and a place. `None` for a row of padded or covered cells only.
fn row_extent(row: &[Cell]) -> Option<[f64; 2]> {
    row.iter()
        .filter(|c| !c.merged && !c.text.trim().is_empty() && c.rect.iter().all(|v| v.is_finite()) && c.rect[3] > c.rect[1])
        .fold(None, |acc: Option<[f64; 2]>, c| Some(acc.map_or([c.rect[3], c.rect[1]], |[t, b]| [t.max(c.rect[3]), b.min(c.rect[1])])))
}

/// `t` split between two of its rows wherever one of `strays` (the boxes of the page's other
/// items, sorted by their middles, each marked when it is a picture) stands in the gap between
/// them: its middle lower than the one row's text and higher than the next's, across the table's
/// width. A picture parts the table only when it lies within the table's width and doesn't cover
/// the table's whole box (each to [`COL_TOL`]): a page's background or a watermark drawn behind
/// the table is under its rows, not between them. A cell that covers rows below its own
/// (`rows_below`) keeps them together. Each part keeps the columns and rules. At most
/// [`STRAY_BUDGET`] boxes are looked at; past it the rest of the table stays whole.
fn split_at_strays(t: Table, strays: &[([f64; 4], bool)]) -> Vec<Table> {
    let extents: Vec<Option<[f64; 2]>> = t.rows.iter().map(|r| row_extent(r)).collect();
    // The rows that a cell above still covers: no cut just above them.
    let mut covered = vec![false; t.rows.len()];
    for (k, row) in t.rows.iter().enumerate() {
        let below = row.iter().map(|c| c.rows_below).max().unwrap_or(0);
        for c in covered.iter_mut().skip(k + 1).take(below) {
            *c = true;
        }
    }
    let middle = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    let tr = t.rect;
    let parts_table = |&(r, picture): &([f64; 4], bool)| {
        if picture {
            let within = r[0] >= tr[0] - COL_TOL && r[2] <= tr[2] + COL_TOL;
            let covers = r[0] <= tr[0] + COL_TOL && r[1] <= tr[1] + COL_TOL && r[2] >= tr[2] - COL_TOL && r[3] >= tr[3] - COL_TOL;
            within && !covers
        } else {
            r[0] < tr[2] && r[2] > tr[0]
        }
    };
    let mut budget = STRAY_BUDGET;
    let mut cuts = Vec::new();
    for k in 1..t.rows.len() {
        let (Some(Some(above)), Some(Some(below))) = (extents.get(k - 1), extents.get(k)) else { continue };
        let (low, high) = (below[0], above[1]);
        if covered.get(k).copied().unwrap_or(true) || low >= high {
            continue;
        }
        let from = strays.partition_point(|(r, _)| middle(r) <= low);
        let stands = strays.iter().skip(from).take_while(|(r, _)| middle(r) < high).take_while(|_| super::flow::step(&mut budget)).any(parts_table);
        if stands {
            cuts.push(k);
        }
    }
    if cuts.is_empty() {
        return vec![t];
    }
    let Table { rect, cols, rows, ruled } = t;
    let mut out = Vec::with_capacity(cuts.len() + 1);
    let mut rows = rows.into_iter();
    let mut at = 0;
    for end in cuts.into_iter().chain(std::iter::once(usize::MAX)) {
        let part: Vec<Vec<Cell>> = rows.by_ref().take(end.saturating_sub(at)).collect();
        at = end;
        let ys = part
            .iter()
            .filter_map(|r| row_extent(r))
            .fold(None, |acc: Option<[f64; 2]>, [top, bottom]| Some(acc.map_or([top, bottom], |[t, b]| [t.max(top), b.min(bottom)])));
        let [top, bottom] = ys.unwrap_or([rect[3], rect[1]]);
        if !part.is_empty() {
            out.push(Table { rect: [rect[0], bottom, rect[2], top], cols: cols.clone(), rows: part, ruled });
        }
    }
    out
}

/// Most rows of a page's text one table's cells are measured over.
const MAX_CELL_ROWS: usize = 10_000;

/// Sets each cell's [`Cell::pitch`] of `tables`: the leading ([`crate::typo::leading`]) of the
/// rows of the blocks the tables took (`consumed`, by index of `blocks`) whose first row lies in
/// the cell's box, rows set side by side on one line joined, as a paragraph's lines are measured.
/// A block whose rows are not known counts only when it is one line.
pub(crate) fn cell_pitches(tables: &mut [Table], blocks: &[Block], consumed: &[bool]) {
    // The middle of each taken block's first row, by height: a cell looks only at the blocks
    // whose middle lies in its own band, not at every block of the page.
    let mut taken: Vec<(f64, f64, &Block)> = blocks
        .iter()
        .zip(consumed)
        .filter(|(_, used)| **used)
        .map(|(b, _)| {
            let f = first_row(b);
            ((f[1] + f[3]) / 2.0, (f[0] + f[2]) / 2.0, b)
        })
        .filter(|(y, x, _)| y.is_finite() && x.is_finite())
        .collect();
    taken.sort_by(|a, b| a.0.total_cmp(&b.0));
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[3] >= r[1];
    for cell in tables.iter_mut().flat_map(|t| t.rows.iter_mut().flatten()) {
        let r = cell.rect;
        if cell.merged || !finite(&r) || r == [0.0; 4] {
            continue;
        }
        let from = taken.partition_point(|(y, _, _)| *y < r[1]);
        let band = taken.iter().skip(from).take_while(|(y, _, _)| *y <= r[3]).inspect(|_| count_lookup_steps(1));
        let mut rows: Vec<[f64; 4]> = Vec::new();
        for (_, _, b) in band.filter(|(_, x, _)| r[0] <= *x && *x <= r[2]) {
            if !b.row_boxes.is_empty() {
                rows.extend(b.row_boxes.iter().filter(|r| finite(r)));
            } else if finite(&b.rect) && super::typo::one_line(b.rect[3] - b.rect[1], b.size.max(1.0)) {
                rows.push(b.rect);
            }
            if rows.len() > MAX_CELL_ROWS {
                break;
            }
        }
        rows.sort_by(|a, b| b[3].total_cmp(&a[3]));
        let mut lines: Vec<[f64; 4]> = Vec::with_capacity(rows.len());
        for row in rows {
            match lines.last_mut() {
                Some(l) if same_line(*l, row) => *l = [l[0].min(row[0]), l[1].min(row[1]), l[2].max(row[2]), l[3].max(row[3])],
                _ => lines.push(row),
            }
        }
        cell.pitch = super::typo::leading(lines.windows(2).map(|w| w[0][1] - w[1][1]), cell.size);
    }
}

/// The grid columns `[start, end)` each cell of `row` covers.
fn columns_of(row: &[Cell]) -> Vec<(usize, usize)> {
    let mut at = 0usize;
    row.iter()
        .map(|c| {
            let start = at;
            at = at.saturating_add(c.span.max(1));
            (start, at)
        })
        .collect()
}

/// Cells of `t` whose text runs down over the rows below their own cover them (`rows_below`), as
/// a note set beside several rows of figures does: each row whose text's middle (that of its own
/// cells, set in it alone) lies above the cell's text's bottom, from the next row down, while the
/// row leaves the cell's columns empty. Those slots become the cell's continuation (`merged`).
/// Without it the cell's lines stand in its first row alone, which Word makes that much taller
/// than the PDF's, and every row under it that much lower. A row set tighter than its text (each
/// line's box overlapping the next) has its next row's middle below its own text, so it covers
/// none.
/// The cells of `row` over the grid columns `[start, end)`, when they start at `start` and end at
/// `end`, or the row ends with them; none (an empty list) when the row ends at or before `start`.
/// `None` when a cell reaches across either edge.
fn slot(row: &[Cell], start: usize, end: usize) -> Option<Vec<usize>> {
    let cols = columns_of(row);
    let over: Vec<usize> = cols.iter().enumerate().filter(|(_, (a, b))| *a < end && *b > start).map(|(n, _)| n).collect();
    let (Some(first), Some(last)) = (over.first().and_then(|n| cols.get(*n)), over.last().and_then(|n| cols.get(*n))) else {
        return Some(over);
    };
    let ends_row = over.last().is_some_and(|n| n + 1 == cols.len());
    (first.0 == start && (last.1 == end || ends_row && last.1 < end)).then_some(over)
}

pub(crate) fn span_tall_cells(t: &mut Table) {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[3] > r[1];
    // Each row's middle, from the cells that start and end in it.
    let middles: Vec<Option<f64>> = t
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .filter(|c| !c.merged && c.rows_below == 0 && !c.text.trim().is_empty() && finite(&c.rect))
                .fold(None, |acc: Option<[f64; 2]>, c| {
                    Some(acc.map_or([c.rect[3], c.rect[1]], |[top, bottom]| [top.max(c.rect[3]), bottom.min(c.rect[1])]))
                })
                .map(|[top, bottom]| (top + bottom) / 2.0)
        })
        .collect();
    let blank = |c: &Cell| !c.merged && c.rows_below == 0 && c.text.trim().is_empty();
    for k in 0..t.rows.len() {
        let Some(row) = t.rows.get(k) else { break };
        let spans = columns_of(row);
        for (i, (start, end)) in spans.into_iter().enumerate() {
            let Some(c) = t.rows.get(k).and_then(|r| r.get(i)) else { break };
            if c.merged
                || c.rows_below > 0
                || c.text.trim().is_empty()
                || !finite(&c.rect)
                || super::typo::one_line(c.rect[3] - c.rect[1], c.size.max(1.0))
            {
                continue;
            }
            let (bottom, rect) = (c.rect[1], c.rect);
            let mut below = 0usize;
            for j in k + 1..t.rows.len() {
                let Some(Some(middle)) = middles.get(j) else { break };
                let Some(next) = t.rows.get(j) else { break };
                // The row's cells over the cell's columns: blank, and starting and ending with them;
                // a row short of the grid is blank past its end, as the writers pad it.
                let fits = slot(next, start, end).is_some_and(|over| over.iter().all(|n| next.get(*n).is_some_and(blank)));
                if *middle <= bottom || !fits {
                    break;
                }
                below += 1;
            }
            if below == 0 {
                continue;
            }
            if let Some(c) = t.rows.get_mut(k).and_then(|r| r.get_mut(i)) {
                c.rows_below = below;
            }
            for j in k + 1..=k + below {
                let Some(next) = t.rows.get_mut(j) else { break };
                let Some(over) = slot(next, start, end) else { break };
                let cont = Cell { size: 11.0, span: end - start, rect, merged: true, ..Cell::default() };
                if let (Some(&first), Some(&last)) = (over.first(), over.last()) {
                    next.splice(first..=last, [cont]);
                } else {
                    let at = columns_of(next).last().map_or(0, |(_, b)| *b);
                    next.extend((at..start).map(|_| Cell { size: 11.0, span: 1, ..Cell::default() }));
                    next.push(cont);
                }
            }
        }
    }
}

pub(crate) fn items<'a>(pages: &'a [Page], words: &super::flow::Words) -> Vec<Item<'a>> {
    let body = body_size(pages);
    let mut out = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        if i > 0 {
            out.push(Item::PageBreak);
        }
        let (mut tables, consumed) = tables(&p.blocks, &p.rules);
        cell_pitches(&mut tables, &p.blocks, &consumed);
        tables.iter_mut().for_each(span_tall_cells);
        let tags = heading_tags(&p.blocks);
        // A paragraph starts where its first run does: its other runs follow along its line and the
        // lines it wraps onto, down to the lowest of them, so what follows it in its column is read
        // after it.
        let mut parts: Vec<([f64; 4], f64, Item)> = flowing_paragraphs(&p.blocks, &consumed, body, words)
            .into_iter()
            .filter_map(|runs| {
                let first = runs.first()?.block;
                let x1 = runs.iter().map(|r| r.block.rect[2]).fold(first.rect[2], f64::max);
                let y0 = runs.iter().map(|r| r.block.rect[1]).filter(|y| y.is_finite()).fold(first.rect[1], f64::min);
                let lvl = para_level(&runs, body, tags);
                Some(([first.rect[0], y0, x1, first.rect[3]], first.size, Item::Para(runs, lvl)))
            })
            .collect();
        // What the page sets between two rows of a table without being one of its cells (a
        // note, a connector of a flow chart, a picture) is read where it stands: the table ends
        // above it and goes on below it.
        let mut strays: Vec<([f64; 4], bool)> = parts
            .iter()
            .map(|(r, _, _)| (*r, false))
            .chain(p.images.iter().map(|im| (im.rect, true)))
            .filter(|(r, _)| r.iter().all(|v| v.is_finite()))
            .collect();
        strays.sort_by(|(a, _), (b, _)| (a[1] + a[3]).total_cmp(&(b[1] + b[3])));
        let tables: Vec<Table> = tables.into_iter().flat_map(|t| split_at_strays(t, &strays)).collect();
        parts.extend(tables.into_iter().map(|t| (t.rect, body, Item::Table(t))));
        parts.extend(p.images.iter().map(|im| (im.rect, (im.rect[3] - im.rect[1]).max(body), Item::Img(im))));
        out.extend(reading_order(p, parts));
    }
    out
}
