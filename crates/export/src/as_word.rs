//! The pages as a `craft_wordmodel::Document`, the model craft-libs' word-processing writers take
//! (storytold/craft-libs#793): paragraphs with their runs and heading levels, tables, pictures,
//! and a section per page with that page's size. RTF writes it with craft-rtf's full writer, every
//! page flowing ([`flow_doc`]); Word writes it with craft-docx, pages that can't flow kept as
//! positioned text boxes and pictures ([`word_doc`]).

mod embed;
pub(crate) use embed::Plan;
pub use embed::{FontDescriptor, FontNote, FontProgram};
mod fit;
mod form;
mod geometry;
mod icons;
pub use icons::drawn_icons;
mod measure;
mod pictures;
mod running;

use super::as_docx::{rgb8, room_for};
use super::as_html::{allowed, language_tag};
use super::columns;
use super::layout::{Cell, Fill, Image, Item, Page, Table, body_size, items, reading_order};
use super::typo::{MAX_PITCH, MIN_PITCH, PAPER_WHITE, RULE_THICK, UPRIGHT, WORD_GAP, one_line, same_line};
use craft_wordmodel::ListKind;
use craft_wordmodel::numbering::levels_for;
use craft_wordmodel::para::{Anchor, Float, ShapeKind, Wrap};
use craft_wordmodel::props::NumRef;
use craft_wordmodel::props::{
    Align, Border, BorderStyle, Borders, CellProps, HeightRule, LineSpacing, RowProps, TabAlign, TabLeader, TabStop, TableProps, VAlign, VMerge,
};
use craft_wordmodel::section::{Columns, SectionStart};
use craft_wordmodel::{Block, CharProps, Document, InlineObject, ParaProps, Paragraph, PartKind, Rgb, SectionProps, Style, StyleSheet, TextColor};
use running::Band;

use super::flow::{Numbering, list_label, number_label};

/// The paragraph style of a list item.
const LIST_STYLE: &str = "ListParagraph";

/// How far a list item's text starts after its bullet when the PDF wrote both in one run (Word's
/// own bullet lists hang a quarter inch).
const LIST_HANG: f64 = 18.0;

/// The highest number a numbered list may start at: a higher one that does not go on from the
/// list before it is text.
const MAX_LIST_START: u32 = 20;

/// The room (points) a section keeps between its body and the top of its footer.
const FOOTER_GAP: f64 = 4.0;
/// At most this many of a paragraph's blocks are measured for [`condensed`].
const MAX_CONDENSED_BLOCKS: usize = 2_000;
/// The room (points) a section without a footer gives its body below the PDF's lowest line: less
/// than a line, so a column holds the lines the PDF gives it and no more.
const BOTTOM_SLACK: f64 = 2.0;
/// A page with no paragraph of several lines spaces its lines this many times their size.
const DEFAULT_PITCH: f64 = 1.2;
/// Points by which a float may overlap what lies above or below it and still be between them.
const FLOAT_SLACK: f64 = 2.0;
/// The height (points) of an empty header or footer part: its one paragraph's exact line
/// ([`exact_1pt`]).
const EMPTY_PART: f64 = 1.0;
/// The most space before a paragraph (points); more is a gap that a page or column break made.
const MAX_SPACE: f64 = 72.0;
/// A band reaching less than this (points) past its paragraph's lines needs no room of its own.
const MIN_BAND_ROOM: f64 = 2.0;
/// The thickness (points) of the borders that give a band its room.
const BAND_LINE: f64 = 0.5;
/// At most this many of a page's blocks are looked at to tell whether a band holds one paragraph.
const MAX_BAND_TEXTS: usize = 2_000;
/// An indent smaller than this (points) is the column's edge.
const MIN_INDENT: f64 = 1.0;
/// How far apart (a share of the text size) the centres of a centred paragraph's lines may be.
const CENTRE_SPREAD: f64 = 1.0;
/// The room (a share of the text size) centred lines get past their widest on either side.
const CENTRED_SLACK: f64 = 0.5;

/// Whether an item is a paragraph, for spacing what follows it.
#[derive(Clone, Copy)]
enum ItemKind {
    Para,
    Other,
}

/// A run's formatting: its size, bold, italic and colour (none for black, the default).
fn chr(size: f64, bold: bool, italic: bool, color: [f64; 3]) -> CharProps {
    let [r, g, b] = rgb8(color);
    // Half points, as Word and RTF store sizes; one that is not finite gets the 12 pt default.
    let half_points = if size.is_finite() { (size * 2.0).round().clamp(2.0, 3276.0) } else { 24.0 };
    CharProps {
        size: Some(half_points as f32 / 2.0),
        bold: bold.then_some(true),
        italic: italic.then_some(true),
        color: (r | g | b != 0).then_some(TextColor::Rgb(Rgb(r, g, b))),
        ..CharProps::default()
    }
}

/// A colour in the model's 8-bit sRGB.
fn rgb(c: [f64; 3]) -> Rgb {
    let [r, g, b] = rgb8(c);
    Rgb(r, g, b)
}

/// `props` in the family of the PDF font `base_font` (`ABCDEF+OpenSans-Bold` → `Open Sans`), when
/// one can be told from it (`w:rFonts`); otherwise the document default.
/// The character spacing and glyph scale that keep each line of the paragraph `runs` as wide in
/// Word as on the page ([`fit::condensed`]), measured on its blocks' rows; `None` when they fit.
/// A block in one of the `embedded` fonts is set in the PDF's own widths.
fn condensed(runs: &[crate::layout::Run], embedded: &[String]) -> Option<fit::Condense> {
    let mut seen: Vec<*const crate::layout::Block> = Vec::new();
    let mut need: Option<fit::Condense> = None;
    // A run Word sets as space alone (a leader its tab stop draws) has no glyphs to keep.
    for r in runs.iter().filter(|r| !r.text.trim().is_empty()) {
        let b = r.block;
        let ptr: *const crate::layout::Block = b;
        if seen.contains(&ptr) || seen.len() >= MAX_CONDENSED_BLOCKS || b.rotation.abs() > UPRIGHT {
            continue;
        }
        seen.push(ptr);
        let props = with_font(chr(b.size, b.bold, b.italic, b.color), &b.font);
        let width = |r: &[f64; 4]| r[2] - r[0];
        let one = (b.rows.is_empty() && b.row_boxes.len() <= 1 && !b.text.contains('\n'))
            .then(|| (b.text.as_str(), width(&crate::layout::first_row(b)), one_row_natural(b)));
        let rows = (b.rows.len() == b.row_boxes.len())
            .then(|| b.rows.iter().zip(&b.row_boxes).enumerate().map(|(k, (row, r))| (row.text.as_str(), width(r), row_natural(b, k))));
        let own = props.font.as_ref().is_some_and(|f| embedded.contains(f));
        let block_need = fit::condensed_in(&props, one.into_iter().chain(rows.into_iter().flatten()), own);
        need = match (need, block_need) {
            (Some(a), Some(b)) => Some(a.tighter(b)),
            (a, b) => a.or(b),
        };
    }
    need
}

/// Whether Word sets text in the PDF font `base_font` in a face whose widths the export fitted it
/// to: a family Word has wherever it runs ([`fit::word_ships`]), which the Word export also writes
/// a face it lacks and doesn't embed in (its substitute, [`embed::Plan`]), or one the document
/// embeds (`embedded`). What is left is text whose font names no family: Word sets it in the
/// document's default face, in widths nothing measured, which may set its lines wider than the
/// PDF's, so that lines filling the PDF's measure would not fit it.
fn sets_known_face(base_font: &str, embedded: &[String]) -> bool {
    word_font(base_font).is_some_and(|f| fit::word_ships(&f) || embedded.contains(&f))
}

/// Whether Word sets every glyph of the paragraph `runs` in a face whose widths the export fitted
/// it to ([`sets_known_face`]).
fn sets_own_widths(runs: &[crate::layout::Run], embedded: &[String]) -> bool {
    runs.iter().filter(|r| !r.text.trim().is_empty()).all(|r| sets_known_face(&r.block.font, embedded))
}

/// [`sets_own_widths`] for the cells of table `t`: each cell's font and its runs' fonts.
fn table_sets_own_widths(t: &Table, embedded: &[String]) -> bool {
    t.rows.iter().flatten().filter(|c| !c.text.trim().is_empty()).all(|c| {
        sets_known_face(&c.font, embedded) && c.runs.iter().filter(|r| !r.text.trim().is_empty()).all(|r| sets_known_face(&r.font, embedded))
    })
}

/// Where (points, x) the text of `run` reaches at byte `at` of it: the share of its characters
/// before `at`, of its block's first row.
fn x_at(run: &crate::layout::Run, at: usize) -> f64 {
    let row = crate::layout::first_row(run.block);
    let chars = run.text.chars().count();
    let before = run.text.get(..at).map_or(chars, |t| t.chars().count());
    if chars == 0 {
        return row[0];
    }
    row[0] + (row[2] - row[0]).max(0.0) * before as f64 / chars as f64
}

/// The leaders of a paragraph's `runs` ([`crate::flow::leaders`]) as tab stops of a column that
/// starts at `left` and is `width` wide: each leader that leads to text on its line becomes a
/// tab, and its stop a right-aligned one with the leader's dot where the text after it ends (at
/// the next leader, or at the line's end), as a table of contents sets an entry's number flush
/// right after the dots. Word then draws the dots across whatever room its own fonts leave,
/// where the dots as text would set wider or narrower than the PDF's and wrap the line.
fn leader_tabs(runs: &mut [crate::layout::Run], left: f64, width: f64) -> Vec<TabStop> {
    use crate::layout::first_row;
    if !(left.is_finite() && width.is_finite() && width > 0.0) {
        return Vec::new();
    }
    let found: Vec<(usize, crate::flow::Leader)> =
        runs.iter().enumerate().flat_map(|(i, r)| crate::flow::leaders(&r.text).into_iter().map(move |l| (i, l))).collect();
    let mut stops: Vec<TabStop> = Vec::new();
    let mut taken: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    for (n, (i, l)) in found.iter().enumerate() {
        let Some(run) = runs.get(*i) else { continue };
        let row = first_row(run.block);
        // The text after the leader up to the next leader on the line, or to the line's end.
        let next = found.get(n + 1).filter(|(j, _)| runs.get(*j).is_some_and(|r| same_line(first_row(r.block), row)));
        let mut end = f64::NEG_INFINITY;
        for (j, r) in runs.iter().enumerate().skip(*i) {
            if !same_line(first_row(r.block), row) {
                break;
            }
            let from = if j == *i { l.span.end } else { 0 };
            let to = next.filter(|(k, _)| *k == j).map_or(r.text.len(), |(_, m)| m.span.start);
            if r.text.get(from..to).is_some_and(|t| !t.trim().is_empty()) {
                end = end.max(if to < r.text.len() { x_at(r, to) } else { first_row(r.block)[2] });
            }
            if next.is_some_and(|(k, _)| *k == j) {
                break;
            }
        }
        if !end.is_finite() {
            continue;
        }
        let leader = if l.dot == '\u{00B7}' { TabLeader::MiddleDot } else { TabLeader::Dot };
        stops.push(TabStop { pos: layout_number((end - left).clamp(0.0, width)) as f32, align: TabAlign::Right, leader });
        taken.push((*i, l.span.clone()));
    }
    // Each taken leader becomes a tab, last first, so the spans before it stay where they are.
    for (i, span) in taken.into_iter().rev() {
        if let Some(r) = runs.get_mut(i)
            && r.text.get(span.clone()).is_some()
        {
            r.text.replace_range(span, "\t");
        }
    }
    stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
    // Word keeps a stop's position in twentieths of a point: closer stops are one.
    stops.dedup_by(|a, b| (a.pos - b.pos).abs() < 0.05);
    stops
}

/// Sets the leaders of paragraph `p`'s `runs` as tabs and their stops ([`leader_tabs`]) in the
/// column `(left, right)`; whether it has any.
fn leader_stops(p: &mut Paragraph, runs: &mut [crate::layout::Run], (left, right): (f64, f64)) -> bool {
    let stops = leader_tabs(runs, left, right - left);
    if stops.is_empty() {
        return false;
    }
    p.props.tabs.get_or_insert_with(Vec::new).extend(stops);
    true
}

/// A row's text as the PDF sets it: the text its width covers, that width (points), and what the
/// text measures in the PDF's fonts.
type Measured<'a> = (&'a str, f64, Option<fit::Natural>);

/// What row `k` of `b` measures in the PDF's fonts ([`fit::Natural`]), when known.
fn row_natural(b: &crate::layout::Block, k: usize) -> Option<fit::Natural> {
    b.row_natural.get(k).copied().flatten()
}

/// What the text of `b`, a block of one row, measures in the PDF's fonts; `None` for a block of
/// several rows or one whose widths are not known.
fn one_row_natural(b: &crate::layout::Block) -> Option<fit::Natural> {
    (b.row_natural.len() == 1).then(|| row_natural(b, 0)).flatten()
}

fn with_font(mut props: CharProps, base_font: &str) -> CharProps {
    if let Some(family) = word_font(base_font) {
        props.font = Some(family);
    }
    props
}

/// The font Word sets text in that the PDF sets in `base_font`: its family
/// ([`crate::font_family`]), or the family Word has with its widths ([`WORD_FAMILIES`]).
fn word_font(base_font: &str) -> Option<String> {
    let family = super::font_family(base_font).into_iter().next()?;
    Some(word_family(&family).map_or(family, str::to_string))
}

/// The families Word ships that set the same widths as a PDF's standard fonts and their clones
/// (ISO 32000-2 §9.6.2.2 names the standard 14): by the start of the family's name in lower case
/// without spaces. Carlito and Caladea set the widths of Calibri and Cambria, which Word ships
/// and where they are seldom installed. Computer Modern has no metric twin; the closest common face stands in,
/// a serif one for its roman faces and for its math italic and symbols (CMMI, CMSY), whose
/// descriptors pdfTeX marks Symbolic alone, which says nothing of serifs.
const WORD_FAMILIES: &[(&str, &str)] = &[
    ("carlito", "Calibri"),
    ("caladea", "Cambria"),
    ("timesnewroman", "Times New Roman"),
    ("times", "Times New Roman"),
    ("nimbusrom", "Times New Roman"),
    ("liberationserif", "Times New Roman"),
    ("tinos", "Times New Roman"),
    ("texgyretermes", "Times New Roman"),
    ("helvetica", "Arial"),
    ("nimbussan", "Arial"),
    ("liberationsans", "Arial"),
    ("arimo", "Arial"),
    ("texgyreheros", "Arial"),
    ("couriernew", "Courier New"),
    ("courier", "Courier New"),
    ("nimbusmon", "Courier New"),
    ("liberationmono", "Courier New"),
    ("cousine", "Courier New"),
    ("cmtt", "Courier New"),
    ("cmr", "Times New Roman"),
    ("cmbx", "Times New Roman"),
    ("cmti", "Times New Roman"),
    ("cmsl", "Times New Roman"),
    ("cmmi", "Times New Roman"),
    ("cmsy", "Times New Roman"),
    ("lmroman", "Times New Roman"),
    ("cmss", "Arial"),
    ("lmsans", "Arial"),
    ("lmmono", "Courier New"),
];

/// The Word family that stands in for `family`, a PDF font's family ([`WORD_FAMILIES`]); `None`
/// when the family is to be used as it is.
fn word_family(family: &str) -> Option<&'static str> {
    let key = crate::clip::family_key(family);
    WORD_FAMILIES.iter().find(|(start, _)| key.starts_with(start)).map(|(_, word)| *word)
}

/// Appends `text` to `p` as a run (`Paragraph::push_text` drops U+FFFC, the model's object mark,
/// which in the PDF's text is a character, not an object), keeping only the characters Word and
/// RTF readers accept.
fn push_text(p: &mut Paragraph, text: &str, props: CharProps) {
    // A hard line ending in the text (LF, CR or CRLF) is a line break, the model's `\n`, which the
    // writers keep inside its paragraph or cell (storytold/pdfcraft#4723).
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text: String = text.chars().filter(|c| allowed(*c)).collect();
    p.push_text(&text, &props);
}

/// A table: its grid from the column edges, ruled where the PDF draws rules, one paragraph per
/// cell.
pub(crate) fn table(t: &Table) -> craft_wordmodel::Table {
    shaded_table(t, &[], &[], (0.0, 0.0), None)
}

/// The left and right edges of table `t` on its page: its cells' text widened to the fills and
/// horizontal rules drawn across its rows (a header band, the rules between rows). The text
/// stops a cell's padding short of where the PDF's table ends.
fn table_frame(t: &Table, fills: &[Fill], rules: &[[f64; 4]]) -> (f64, f64) {
    let r = t.rect;
    let (mut left, mut right) = (r[0], r[2]);
    if !r.iter().all(|v| v.is_finite()) {
        return (left, right);
    }
    let pad = 12.0;
    let across = fills.iter().map(|f| f.rect).chain(rules.iter().copied().filter(|q| q[3] - q[1] <= RULE_THICK));
    for b in across {
        let mid = (b[1] + b[3]) / 2.0;
        let fits = b.iter().all(|v| v.is_finite()) && mid >= r[1] - pad && mid <= r[3] + pad && b[3] - b[1] <= r[3] - r[1] + 2.0 * pad;
        // Whether a fill or rule frames the table is judged against the table's own box, not the
        // frame others widened: the frame is then the same whatever order the page draws them in.
        if fits && b[0] < r[2] && b[2] > r[0] {
            left = left.min(b[0]);
            right = right.max(b[2]);
        }
    }
    (left, right)
}

/// The colour most of the rules drawn in or around table `t` are painted in (`rules` with
/// `colors` by index), when they have one.
fn rule_colour(t: &Table, rules: &[[f64; 4]], colors: &[Option<[f64; 3]>]) -> Option<Rgb> {
    let r = t.rect;
    let pad = 12.0;
    let mut counts: Vec<([u8; 3], usize)> = Vec::new();
    for (q, c) in rules.iter().zip(colors).take(4096) {
        let near = q[0] <= r[2] + pad && q[2] >= r[0] - pad && q[1] <= r[3] + pad && q[3] >= r[1] - pad;
        if let (true, Some(c)) = (near, c) {
            let c = rgb8(*c);
            match counts.iter_mut().find(|(k, _)| *k == c) {
                Some((_, n)) => *n += 1,
                None => counts.push((c, 1)),
            }
        }
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|([r, g, b], _)| Rgb(r, g, b))
}

/// [`table`] with each cell shaded by the fill its text sits on (`w:shd`), of `fills` on a page
/// of `page` size, as wide as the frame its fills and `rules` draw ([`table_frame`]), placed in a
/// text column whose left and right edges are `column`: no wider than it ([`fit_to_column`]).
pub(crate) fn shaded_table(t: &Table, fills: &[Fill], rules: &[[f64; 4]], page: (f64, f64), column: Option<(f64, f64)>) -> craft_wordmodel::Table {
    shaded_table_painted(t, fills, rules, &[], page, column, None)
}

/// [`shaded_table`], its borders in the colour its rules are painted in (`colors`, by index of
/// `rules`), its cells' lines as far apart as the page sets them, or else `line_ratio` times their
/// size (the page's pitch).
fn shaded_table_painted(
    t: &Table,
    fills: &[Fill],
    rules: &[[f64; 4]],
    colors: &[Option<[f64; 3]>],
    page: (f64, f64),
    column: Option<(f64, f64)>,
    line_ratio: Option<f64>,
) -> craft_wordmodel::Table {
    let snapped = snap_columns(t);
    let t = &snapped;
    let colour = rule_colour(t, rules, colors);
    let (frame_left, frame_right) = table_frame(t, fills, rules);
    let text = column_text(t);
    // Each column ends where the next one's text starts, less the padding its first cell has, yet
    // not inside its own text: a column of figures set flush right ends past its text's right
    // edge, as far into the gap to the next column as the padding goes, at most halfway. A
    // padding wider than `MAX_CELL_PAD` is a frame that reaches past the table, not a cell's.
    let pad = t.cols.first().map_or(0.0, |c| (c - frame_left).max(0.0));
    let mut edges: Vec<f64> = t
        .cols
        .iter()
        .enumerate()
        .map(|(k, &c)| {
            if k == 0 {
                return frame_left;
            }
            let own = text.get(k - 1).map_or(f64::NEG_INFINITY, |t| t.right);
            if own.is_finite() && own < c && pad <= MAX_CELL_PAD { (c - pad).max(own + pad.min((c - own) / 2.0)) } else { c - pad }
        })
        .collect();
    edges.push(frame_right.max(t.rect[2]));
    // Word pads each cell by its margins, 5.4 pt left and right unless the table sets them. Where
    // a column is narrower than that and its widest one-line text in Word's font, the margins
    // shrink, to no less than `MIN_CELL_MARGIN`; a column whose text still doesn't fit widens, so
    // its figures stay on one line.
    let room = |k: usize, w: f64| text.get(k).filter(|t| t.widest > 0.0).map_or(f64::INFINITY, |t| (w - t.widest) / 2.0);
    let margin = edges.windows(2).enumerate().map(|(k, w)| room(k, w[1] - w[0])).fold(WORD_CELL_MARGIN, f64::min).max(MIN_CELL_MARGIN);
    // Whole twips, at least 20 pt wide, and within Word's range of 3 pt to 22 inches.
    let widths: Vec<f32> = edges
        .windows(2)
        .enumerate()
        .map(|(k, w)| {
            let need = text.get(k).filter(|t| t.widest > 0.0).map_or(0.0, |t| t.widest + 2.0 * margin);
            (((w[1] - w[0]).max(20.0) * 20.0).round().max((need * 20.0).ceil()).clamp(60.0, 31680.0) / 20.0) as f32
        })
        .collect();
    let indent = column.map(|(l, _)| layout_number(frame_left - l)).filter(|i| i.abs() >= 1.0);
    let widest: Vec<f64> = (0..widths.len()).map(|k| text.get(k).map_or(0.0, |t| t.widest.max(0.0))).collect();
    let (widths, indent, margin) = fit_to_column(widths, Grid { edges: &edges, widest: &widest, margin }, indent, column);
    let [top, left, bottom, right] = t.ruled.unwrap_or_default();
    let inside = t.ruled.is_some();
    let rule =
        |drawn: bool| Some(if drawn { Border { style: BorderStyle::Single, width: 0.5, color: colour, space: 0.0 } } else { Border::default() });
    let props = TableProps {
        borders: Some(Borders {
            top: rule(top),
            left: rule(left),
            bottom: rule(bottom),
            right: rule(right),
            between: rule(inside),
            inside_v: rule(inside),
        }),
        width: Some(widths.iter().sum()),
        fixed: true,
        indent: indent.map(|i| i as f32),
        cell_margins: (margin < WORD_CELL_MARGIN).then(|| [0.0, layout_number(margin) as f32, 0.0, layout_number(margin) as f32]),
        ..TableProps::default()
    };
    let top = table_top(t, fills, rules, page);
    let heights = row_heights(t, top);
    let bands = row_bands(top, &heights);
    let tight = tight_rows(t);
    let rows = t
        .rows
        .iter()
        .enumerate()
        .zip(heights)
        .zip(tight)
        .map(|(((k, row), height), tight)| {
            let mut cells = Vec::new();
            let mut column = 0usize;
            // An empty cell's line is as tall as the row's smallest text, not a line of its own
            // size: a taller empty line would make the row taller than the PDF's.
            let row_size = row.iter().filter(|c| !c.text.trim().is_empty() && c.size > 0.0).map(|c| c.size).reduce(f64::min);
            for c in row {
                let span = c.span.max(1);
                let w: f32 = widths.iter().skip(column).take(span).sum();
                let empty = c.text.trim().is_empty();
                let size = if empty { row_size.unwrap_or(c.size) } else { c.size };
                let mut p = Paragraph::new();
                p.props = cell_spacing(size, c.pitch, line_ratio);
                // A paragraph with no text is a line of its mark's size (ECMA-376 §17.3.1.29).
                if empty {
                    p.mark.size = Some(layout_number(size) as f32);
                }
                for (text, props) in cell_runs(c) {
                    push_text(&mut p, text, props);
                }
                // A one-line cell keeps its alignment in the cell, as a one-line paragraph does in
                // its column.
                let one_line = c.rect != [0.0; 4] && one_line(c.rect[3] - c.rect[1], c.size);
                if let (true, Some(&x0), Some(&x1)) = (one_line, edges.get(column), edges.get(column.saturating_add(span))) {
                    p.props.align = geometry::cell_align(c.rect, (x0, x1));
                }
                // A one-line cell of a row set tighter than single lines keeps the row's pitch, and
                // so does an empty one.
                if let Some(pitch) = tight.filter(|p| (one_line || empty) && !c.text.contains('\n') && *p >= MIN_PITCH * size) {
                    p.props.line_spacing = Some(LineSpacing::Exactly(layout_number(pitch) as f32));
                }
                let shading = (c.rect != [0.0; 4]).then(|| geometry::shading(fills, c.rect, page)).flatten().map(rgb);
                // The rows the cell spans, from the top of its first to the bottom of its last.
                let band = bands.get(k).copied().flatten().zip(bands.get(k.saturating_add(c.rows_below)).copied().flatten());
                let valign = band.filter(|_| !c.merged && !empty).and_then(|([top, _], [_, bottom])| cell_valign(c, [top, bottom]));
                cells.push(craft_wordmodel::Cell {
                    // A cell spanning rows starts a vertical merge the slots below it continue.
                    props: CellProps {
                        width: Some(w),
                        span: span as u32,
                        shading,
                        valign,
                        vmerge: if c.merged {
                            VMerge::Continue
                        } else if c.rows_below > 0 {
                            VMerge::Restart
                        } else {
                            VMerge::None
                        },
                        ..CellProps::default()
                    },
                    blocks: vec![craft_wordmodel::para_block(p)],
                    ..Default::default()
                });
                column = column.saturating_add(span);
            }
            // A short row is padded to the grid, as Word expects every row to fill it, with cells
            // as empty as the row's own: a line of the row's smallest text, at the row's pitch.
            for w in widths.iter().skip(column) {
                let mut p = Paragraph::new();
                if let Some(size) = row_size {
                    p.props = cell_spacing(size, None, line_ratio);
                    p.mark.size = Some(layout_number(size) as f32);
                    if let Some(pitch) = tight.filter(|p| *p >= MIN_PITCH * size) {
                        p.props.line_spacing = Some(LineSpacing::Exactly(layout_number(pitch) as f32));
                    }
                }
                cells.push(craft_wordmodel::Cell {
                    props: CellProps { width: Some(*w), ..CellProps::default() },
                    blocks: vec![craft_wordmodel::para_block(p)],
                    ..Default::default()
                });
            }
            let props = RowProps { height: height.map(|h| layout_number(h) as f32), height_rule: HeightRule::AtLeast, ..RowProps::default() };
            craft_wordmodel::Row { props, cells, ..Default::default() }
        })
        .collect();
    craft_wordmodel::Table { props, grid: widths, rows, ..Default::default() }
}

/// What a table's columns need, to fit them to a text column ([`fit_to_column`]): their edges
/// on the page, the widest one-line text of each (0 for none) and the cell margin left and right.
struct Grid<'a> {
    edges: &'a [f64],
    widest: &'a [f64],
    margin: f64,
}

/// `widths` (points) of the columns of a table `grid` and its `indent` from the left edge of its
/// text `column`, made to fit that column, with the cell margin they then take: a table that
/// would end past the column's right edge moves left, up to the column's left edge, and a table
/// wider than the column narrows to it. It gives up, in turn, the room its columns took beyond
/// their width on the page, the room beyond their one-line text, some of the cell margins (to no
/// less than `MIN_CELL_MARGIN`), and last a share of every column. Whole twips, at least 3 pt.
fn fit_to_column(widths: Vec<f32>, grid: Grid, indent: Option<f64>, column: Option<(f64, f64)>) -> (Vec<f32>, Option<f64>, f64) {
    let Grid { edges, widest, margin } = grid;
    let Some((left, right)) = column else { return (widths, indent, margin) };
    let room = right - left;
    let mut w: Vec<f64> = widths.iter().map(|x| f64::from(*x)).collect();
    let total: f64 = w.iter().sum();
    let start = indent.unwrap_or(0.0);
    // A twip of rounding is no overflow.
    if !(room > 0.0 && room.is_finite() && total.is_finite()) || (start + total <= room + 0.05 && total <= room + 0.05) {
        return (widths, indent, margin);
    }
    if total <= room {
        return (widths, Some(start.min(room - total)).filter(|i| i.abs() >= 1.0), margin);
    }
    // Each column is rounded up to a whole twip at the end: leave room for it.
    let target = room - 0.05 * w.len() as f64;
    let pdf = |k: usize| edges.get(k + 1).zip(edges.get(k)).map_or(0.0, |(b, a)| (b - a).max(0.0));
    let need = |k: usize, m: f64| widest.get(k).filter(|x| **x > 0.0).map_or(0.0, |x| x + 2.0 * m);
    // Narrows `w` toward `floor` (per column, at least Word's 3 pt), each column by the same share
    // of its room above it.
    let shrink = |w: &mut Vec<f64>, floor: &dyn Fn(usize) -> f64| {
        let excess = w.iter().sum::<f64>() - target;
        let slack: Vec<f64> = w.iter().enumerate().map(|(k, x)| (x - floor(k).max(3.0)).max(0.0)).collect();
        let total_slack: f64 = slack.iter().sum();
        if excess > 0.0 && total_slack > 0.0 {
            let take = (excess / total_slack).min(1.0);
            for (x, s) in w.iter_mut().zip(slack) {
                *x -= s * take;
            }
        }
    };
    shrink(&mut w, &|k| pdf(k).max(need(k, margin)));
    shrink(&mut w, &|k| need(k, margin));
    let mut margin = margin;
    let over = w.iter().sum::<f64>() - target;
    let texts = widest.iter().filter(|x| **x > 0.0).count();
    if over > 0.0 && texts > 0 {
        margin = (margin - over / (2.0 * texts as f64)).max(MIN_CELL_MARGIN.min(margin));
        shrink(&mut w, &|k| need(k, margin));
    }
    shrink(&mut w, &|_| 0.0);
    let widths = w.iter().map(|x| ((x * 20.0).ceil().clamp(60.0, 31680.0) / 20.0) as f32).collect();
    (widths, None, margin)
}

/// A grid column narrower than this many ems of its table's text is no column of its own: the
/// text of the rows that start there stands a little off the next column's edge (a figure set
/// a few points left of the others, a step number before an empty margin cell).
const SNAP_COLUMN: f64 = 0.8;

/// `t` with each grid column narrower than [`SNAP_COLUMN`] ems of its text (the median cell
/// size) joined to the column after it, where no row has text in both; such a column would
/// otherwise widen to a column of its own in Word, and the table past its page.
fn snap_columns(t: &Table) -> Table {
    snapped(t).0
}

/// [`snap_columns`], and the grid slots it joined to the slot before them, in the order it did.
fn snapped(t: &Table) -> (Table, Vec<usize>) {
    let mut sizes: Vec<f64> =
        t.rows.iter().flatten().filter(|c| !c.text.trim().is_empty() && c.size.is_finite() && c.size > 0.0).map(|c| c.size).collect();
    sizes.sort_by(f64::total_cmp);
    let Some(&em) = sizes.get(sizes.len() / 2) else { return (t.clone(), Vec::new()) };
    let mut out = t.clone();
    let mut joined = Vec::new();
    let mut k = 1;
    while let (Some(&a), Some(&b)) = (out.cols.get(k - 1), out.cols.get(k)) {
        match (b - a < SNAP_COLUMN * em).then(|| merge_slots(&out.rows, k)).flatten() {
            Some(rows) => {
                out.rows = rows;
                out.cols.remove(k);
                joined.push(k);
            }
            None => k += 1,
        }
    }
    (out, joined)
}

/// Grid slot `slot` of a table in the table [`snap_columns`] makes of it, which joined the slots
/// `joined` ([`snapped`]).
fn snapped_slot(joined: &[usize], slot: usize) -> usize {
    joined.iter().fold(slot, |s, &k| if s >= k { s - 1 } else { s })
}

/// `rows` with grid slots `k - 1` and `k` made one, or `None` when a row has text in both. In
/// each row an empty cell of one of the two slots gives way to the other's cell, and a cell
/// that covers either slot covers the joined one.
fn merge_slots(rows: &[Vec<Cell>], k: usize) -> Option<Vec<Vec<Cell>>> {
    let joined = k.checked_sub(1)?;
    // A slot's index once the two are joined.
    let at = |j: usize| if j >= k { j - 1 } else { j };
    let blank = |c: &Cell| c.text.trim().is_empty() && !c.merged && c.rows_below == 0;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut cells: Vec<Cell> = Vec::with_capacity(row.len());
        // The cell (index in `cells`) that covers the joined slot, once one does.
        let mut holder: Option<usize> = None;
        let mut start = 0usize;
        for c in row {
            let end = start.checked_add(c.span.max(1))?;
            let (from, to) = (at(start), at(end - 1) + 1);
            start = end;
            let cell = Cell { span: to - from, ..c.clone() };
            if !(from..to).contains(&joined) {
                cells.push(cell);
                continue;
            }
            match holder.and_then(|h| cells.get_mut(h)) {
                None => {
                    holder = Some(cells.len());
                    cells.push(cell);
                }
                // An empty cell of the second slot alone gives way.
                Some(_) if blank(c) && cell.span == 1 => {}
                // The first slot's empty cell gives way to this one.
                Some(first) if blank(first) && first.span == 1 => *first = cell,
                Some(_) => return None,
            }
        }
        out.push(cells);
    }
    Some(out)
}

/// Word's cell margin, left and right, when a table sets none (points).
const WORD_CELL_MARGIN: f64 = 5.4;
/// The narrowest cell margin a table's columns shrink Word's to (points).
const MIN_CELL_MARGIN: f64 = 1.0;
/// The widest padding (points) a table's first column has left of its text in a frame of its own.
const MAX_CELL_PAD: f64 = 36.0;

/// The text of one column of a table: where it ends furthest right on the page, and how wide its
/// widest cell is: a one-line cell as it sets in Word's substitute font, a cell of several lines
/// as wide as the PDF sets its lines, so they wrap where the PDF wraps them (0 when none is
/// known).
#[derive(Clone, Copy, Debug)]
struct ColumnText {
    right: f64,
    widest: f64,
}

/// [`ColumnText`] of each column of `t`, from the cells that span only it.
fn column_text(t: &Table) -> Vec<ColumnText> {
    let mut out = vec![ColumnText { right: f64::NEG_INFINITY, widest: 0.0 }; t.cols.len()];
    for row in &t.rows {
        let mut column = 0usize;
        for c in row {
            let span = c.span.max(1);
            if let (1, false, Some(col)) = (span, c.merged || c.rect == [0.0; 4], out.get_mut(column))
                && c.rect.iter().all(|v| v.is_finite())
            {
                col.right = col.right.max(c.rect[2]);
                let one_line = one_line(c.rect[3] - c.rect[1], c.size) && !c.text.contains('\n');
                let width = if one_line {
                    let runs = cell_runs(c);
                    let last = runs.len().saturating_sub(1);
                    runs.iter().enumerate().try_fold(0.0, |sum, (k, (text, props))| {
                        let text = if k == 0 { text.trim_start() } else { text };
                        Some(sum + fit::width(props, if k == last { text.trim_end() } else { text })?)
                    })
                } else {
                    Some(c.rect[2] - c.rect[0]).filter(|w| *w > 0.0)
                };
                if let Some(w) = width {
                    col.widest = col.widest.max(w);
                }
            }
            column = column.saturating_add(span);
        }
    }
    out
}

/// The text of cell `c` in the runs it is set in, each with its character properties: the
/// cell's own runs when they spell its text ([`Cell::runs`]), else its text in its one style.
fn cell_runs(c: &Cell) -> Vec<(&str, CharProps)> {
    let style = |size, bold, italic, color, font: &str| with_font(chr(size, bold, italic, color), font);
    if !c.runs.is_empty() && c.runs.iter().map(|r| r.text.as_str()).collect::<String>() == c.text {
        // A lone mark (a bullet, a box to tick) that a symbol font sets at a larger size to draw
        // it as large as the text is set at the text's size: in Word its size would make its line
        // taller than the text's, which a line's own text sets in the PDF.
        let mark = |t: &str| t.trim().chars().count() == 1 && !t.trim().chars().any(char::is_alphanumeric);
        // The text's size: that of its longest run that is no mark.
        let text = c.runs.iter().filter(|r| !mark(&r.text)).max_by_key(|r| r.text.chars().count()).map_or(c.size, |r| r.size);
        return c
            .runs
            .iter()
            .map(|r| (r.text.as_str(), style(if mark(&r.text) { r.size.min(text) } else { r.size }, r.bold, r.italic, r.color, &r.font)))
            .collect();
    }
    vec![(c.text.as_str(), style(c.size, c.bold, c.italic, c.color, &c.font))]
}

/// The height of each row of `t` on the page, as far as its text tells: from the top of a row's
/// text to the top of the next row's, and for the last row its text's height and the room the
/// other rows leave below their text (the median). The first row is measured from `top`, the
/// table's top edge ([`table_top`]), when that stands above its text: Word starts the row there.
/// `None` for a row whose height is unknown (no text, or rows out of order). A row is at least as
/// tall as this, so its cells keep the room they have in the PDF.
fn row_heights(t: &Table, top: Option<f64>) -> Vec<Option<f64>> {
    let text = row_text(t);
    let mut heights: Vec<Option<f64>> = text
        .iter()
        .enumerate()
        .map(|(k, own)| {
            let ([top, bottom], [next, _]) = (own.as_ref()?, text.get(k + 1)?.as_ref()?);
            let h = top - next;
            (h >= top - bottom && h <= MAX_ROW).then_some(h)
        })
        .collect();
    let mut room: Vec<f64> = heights.iter().zip(&text).filter_map(|(h, own)| Some(h.as_ref()? - (own.as_ref()?[0] - own.as_ref()?[1]))).collect();
    room.sort_by(f64::total_cmp);
    if let (Some(room), Some(Some([top, bottom])), Some(last)) = (room.get(room.len() / 2), text.last(), heights.last_mut()) {
        *last = Some(top - bottom + room).filter(|h| *h <= MAX_ROW);
    }
    // The room between the table's top edge and its first row's text is that row's too.
    let above = top.zip(text.first().copied().flatten()).map(|(edge, [first, _])| edge - first).filter(|a| a.is_finite() && *a > 0.0);
    if let (Some(above), Some(first)) = (above, heights.first_mut()) {
        *first = first.map(|h| h + above).filter(|h| *h <= MAX_ROW);
    }
    heights
}

/// The top edge of table `t` (y up), where Word starts its first row: the top rule, when the
/// table is ruled along its top, or else the top of the fill its first row's cells are shaded
/// with, when they are; either no further above the row's text than a line of it
/// ([`DEFAULT_PITCH`] times its largest size), the most a cell's padding is. Otherwise the top of
/// the first row's text, less the cell's top padding, which the table's cells don't have
/// ([`cell_spacing`], and Word's top cell margin is none). `None` when the first row has no text.
fn table_top(t: &Table, fills: &[Fill], rules: &[[f64; 4]], page: (f64, f64)) -> Option<f64> {
    let [text_top, _] = row_text(t).first().copied().flatten()?;
    let first = t.rows.first()?;
    let cells: Vec<&Cell> = first.iter().filter(|c| !c.merged).filter(|c| c.rect != [0.0; 4] && c.rect.iter().all(|v| v.is_finite())).collect();
    let size = cells.iter().map(|c| c.size).filter(|s| s.is_finite() && *s > 0.0).fold(0.0, f64::max);
    let reach = text_top + DEFAULT_PITCH * size;
    // A rule or fill edge counts from the top of the text, less the room a glyph box takes over
    // the ink (a rule may cut into the box's top).
    let from = text_top - geometry::SLACK;
    let [left, _, right, _] = t.rect;
    let ruled_top = t.ruled.is_some_and(|[top, ..]| top);
    let rule = rules
        .iter()
        .take(4096)
        .filter(|r| ruled_top && r.iter().all(|v| v.is_finite()) && r[3] - r[1] <= RULE_THICK)
        .filter(|r| r[0] < right && r[2] > left && r[2].min(right) - r[0].max(left) >= (right - left) / 2.0)
        .filter(|r| (r[1] + r[3]) / 2.0 >= from && r[3] <= reach)
        .map(|r| r[3])
        .reduce(f64::min);
    let fill = || {
        cells
            .iter()
            .filter_map(|c| {
                let colour = geometry::shading(fills, c.rect, page)?;
                fills
                    .iter()
                    .take(4096)
                    .filter(|f| f.color == colour && f.rect.iter().all(|v| v.is_finite()))
                    .filter(|f| f.rect[0] < c.rect[2] && c.rect[0] < f.rect[2] && f.rect[1] < c.rect[3] && f.rect[3] >= from && f.rect[3] <= reach)
                    .map(|f| f.rect[3])
                    .reduce(f64::max)
            })
            .reduce(f64::max)
    };
    Some(rule.or_else(fill).map_or(text_top, |edge| edge.max(text_top)))
}

/// Each row's text of `t` from top to bottom, from its cells that start in it; `None` for a row
/// with no such text.
fn row_text(t: &Table) -> Vec<Option<[f64; 2]>> {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite()) && r[3] >= r[1];
    t.rows
        .iter()
        .map(|row| {
            row.iter().filter(|c| !c.merged && c.rows_below == 0 && c.rect != [0.0; 4] && finite(&c.rect)).fold(None, |acc: Option<[f64; 2]>, c| {
                Some(acc.map_or([c.rect[3], c.rect[1]], |[top, bottom]| [top.max(c.rect[3]), bottom.min(c.rect[1])]))
            })
        })
        .collect()
}

/// Where table `t` ends as Word sets it (y up, the page's coordinates): its top edge `top`
/// ([`table_top`]), or else the top of its first row's text, where its rows are measured from,
/// less every row's height ([`row_heights`]). A
/// paragraph after it is spaced from there, as one after a paragraph is from its last line: Word
/// starts the paragraph at the table's bottom, plus its space before (ECMA-376 Part 1
/// §17.3.1.33). `None` when a row's height is unknown.
fn table_bottom(t: &Table, top: Option<f64>) -> Option<f64> {
    let [text_top, _] = row_text(t).first().copied().flatten()?;
    let top = top.map_or(text_top, |edge| edge.max(text_top));
    row_heights(t, Some(top)).into_iter().try_fold(top, |y, h| Some(y - h?)).filter(|y| y.is_finite())
}

/// Each row's band on the page, `[top, bottom]` (y up), as Word sets the rows of
/// [`row_heights`] `heights` one under the other from the table's top edge `top`; `None` from the
/// first row whose height is unknown on.
fn row_bands(top: Option<f64>, heights: &[Option<f64>]) -> Vec<Option<[f64; 2]>> {
    let mut at = top.filter(|y| y.is_finite());
    heights
        .iter()
        .map(|h| {
            let band = at.zip(*h).map(|(y, h)| [y, y - h]);
            at = band.map(|[_, bottom]| bottom);
            band
        })
        .collect()
}

/// The vertical alignment (ECMA-376 Part 1 §17.4.84 `w:vAlign`) of cell `c` in the band
/// `[top, bottom]` (y up) of the rows it spans, as the PDF sets its text in it: centred when the
/// room above its text and the room below it are equal, bottom when its text reaches the band's
/// bottom; either within half the leading of its lines (their pitch less their size), the room a
/// line's box takes beyond its text, which Word's line and the PDF's text box share out
/// differently. Text at the top, or filling the band, is set from the top, Word's default: `None`.
fn cell_valign(c: &Cell, [top, bottom]: [f64; 2]) -> Option<VAlign> {
    let r = c.rect;
    if !(r.iter().all(|v| v.is_finite()) && top.is_finite() && bottom.is_finite() && c.size > 0.0 && c.size.is_finite()) {
        return None;
    }
    let fits = |p: &f64| p.is_finite() && (MIN_PITCH * c.size..=MAX_PITCH * c.size).contains(p);
    let pitch = c.pitch.filter(fits).unwrap_or(DEFAULT_PITCH * c.size);
    let tol = (pitch - c.size).max(0.0) / 2.0;
    let (above, below) = (top - r[3], r[1] - bottom);
    if above <= tol || below < -tol {
        return None;
    }
    if below <= tol {
        Some(VAlign::Bottom)
    } else if (above - below).abs() <= tol {
        Some(VAlign::Center)
    } else {
        None
    }
}

/// The pitch of each row of `t` set tighter than its text is tall: from the top of its text to
/// the top of the next row's, when that is less than its text's height (rows of figures set
/// solid, each line's box overlapping the next). `None` for any other row. Word sets such a row
/// at least a single line of its font apart, taller than the PDF's. Only a row of one line
/// ([`crate::typo::one_line`] in its largest text) has a pitch that is a line's: a row whose cell
/// wraps is several lines from top to top, and its one-line cells keep a line's spacing.
fn tight_rows(t: &Table) -> Vec<Option<f64>> {
    let text = row_text(t);
    (0..text.len())
        .map(|k| {
            let ([top, bottom], [next, _]) = (text.get(k)?.as_ref()?, text.get(k + 1)?.as_ref()?);
            let size = t.rows.get(k)?.iter().filter(|c| !c.text.trim().is_empty()).map(|c| c.size).fold(0.0, f64::max);
            let pitch = top - next;
            (pitch > 0.0 && pitch < top - bottom && crate::typo::one_line(top - bottom, size)).then_some(pitch)
        })
        .collect()
}

/// The tallest row (points) read from a table's text: 22 inches, Word's largest page.
const MAX_ROW: f64 = 1584.0;

/// The spacing of a cell's paragraph of text `size`: none before or after, as the cell's padding
/// and the row's rules make the room around it in the PDF, and its lines as far apart as the PDF
/// sets them (`own`, [`crate::layout::Cell::pitch`]); a cell of one line, which has no pitch of
/// its own, `line_ratio` times its size apart, as the page's paragraphs are, or single without a
/// ratio. Normal's space after and line spacing would make every row taller than the PDF's, and
/// the page's pitch a cell set tighter than the page's paragraphs (a flow chart's boxes).
fn cell_spacing(size: f64, own: Option<f64>, line_ratio: Option<f64>) -> ParaProps {
    let fits = |p: &f64| p.is_finite() && (MIN_PITCH * size..=MAX_PITCH * size).contains(p) && size > 0.0;
    let pitch = own.filter(fits).or_else(|| line_ratio.map(|r| r * size).filter(fits));
    let line_spacing = match pitch {
        Some(p) => LineSpacing::Exactly(layout_number(p) as f32),
        None => LineSpacing::Multiple(1.0),
    };
    ParaProps { space_before: Some(0.0), space_after: Some(0.0), line_spacing: Some(line_spacing), ..ParaProps::default() }
}

/// A page's section: its size, with margins of an eighth of each side, at most an inch.
fn section(page: &Page) -> SectionProps {
    let twips = |pt: f64| if pt.is_finite() { (pt * 20.0).round().clamp(144.0, 31680.0) as i64 } else { 12240 };
    let (w, h) = (twips(page.width), twips(page.height));
    let (mx, my) = ((w / 8).min(1440), (h / 8).min(1440));
    let pt = |t: i64| t as f32 / 20.0;
    SectionProps {
        page_w: pt(w),
        page_h: pt(h),
        // A page wider than tall prints turned (`w:orient`); its size is already as shown.
        landscape: w > h,
        margin_top: pt(my),
        margin_bottom: pt(my),
        margin_left: pt(mx),
        margin_right: pt(mx),
        header: pt(my / 2),
        footer: pt(my / 2),
        ..SectionProps::default()
    }
}

/// [`section`] with measured margins `[top, right, bottom, left]` (points), and the header and
/// footer distances from the page edges, when the export measured them.
fn measured_section(page: &Page, margins: Option<[f64; 4]>, header: Option<f64>, footer: Option<f64>) -> SectionProps {
    let mut sec = section(page);
    if let Some([top, right, bottom, left]) = margins {
        // A measured margin only ever narrows the default one (an eighth of the side, at most an
        // inch): the text never gets less room than before, and a narrow page keeps its room.
        let fit = |measured: f64, default: f32| (measured as f32).clamp(default.min(geometry::MIN_MARGIN as f32), default);
        sec.margin_top = fit(top, sec.margin_top);
        sec.margin_right = fit(right, sec.margin_right);
        sec.margin_bottom = fit(bottom, sec.margin_bottom);
        sec.margin_left = fit(left, sec.margin_left);
    }
    let edge = |d: f64| if d.is_finite() { d.clamp(0.0, 144.0) as f32 } else { 18.0 };
    if let Some(h) = header {
        sec.header = edge(h);
    }
    if let Some(f) = footer {
        sec.footer = edge(f);
    }
    sec
}

/// The document default formatting for text in `tag`. Word keeps one language per script:
/// Chinese, Japanese and Korean are its East Asian text, Arabic, Hebrew, Persian and Urdu its
/// right-to-left text, and any other language its Latin, Greek and Cyrillic text. A script the
/// tag names (`pa-Arab`, `zh-Latn`) decides over its language.
fn language(tag: &str) -> CharProps {
    let mut subtags = tag.split('-');
    let primary = subtags.next().unwrap_or_default().to_ascii_lowercase();
    // The script comes straight after the language and any three-letter extended languages; a
    // singleton before it starts an extension or private use, which names no script.
    let script = subtags
        .find(|s| s.len() != 3 || !s.bytes().all(|b| b.is_ascii_alphabetic()))
        .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase);
    let tag = Some(tag.to_string());
    match (script.as_deref(), primary.as_str()) {
        (Some("arab" | "hebr" | "syrc" | "thaa"), _) => CharProps { lang_bidi: tag, ..CharProps::default() },
        (Some("hans" | "hant" | "hani" | "jpan" | "kore" | "hang" | "hira" | "kana"), _) => CharProps { lang_ea: tag, ..CharProps::default() },
        (Some("latn" | "cyrl" | "grek"), _) => CharProps { lang: tag, ..CharProps::default() },
        (_, "zh" | "ja" | "ko") => CharProps { lang_ea: tag, ..CharProps::default() },
        (_, "ar" | "he" | "fa" | "ur") => CharProps { lang_bidi: tag, ..CharProps::default() },
        _ => CharProps { lang: tag, ..CharProps::default() },
    }
}

/// The styles: the body text in `font`, in the document's language, and two heading levels.
fn styles(font: &str, lang: Option<&str>) -> StyleSheet {
    let mut s = StyleSheet { styles: Vec::new(), ..StyleSheet::default() };
    s.default_chr = CharProps { font: Some(font.to_string()), ..language_tag(lang).map(language).unwrap_or_default() };
    // As `as_docx` set them: lines at 1.16 and 6 pt after each paragraph. Widow and orphan
    // control is off: the PDF ends its columns and pages where it ends them, and Word moving a
    // paragraph's lone first or last line on would make a column longer than the PDF's, pushing
    // the rest of the page onto another one.
    s.default_para = ParaProps { line_spacing: Some(LineSpacing::Multiple(1.16)), widow_control: Some(false), ..ParaProps::default() };
    s.default_para_present = true;
    let normal = ParaProps { space_after: Some(6.0), ..ParaProps::default() };
    s.styles.push(Style { id: "Normal".into(), name: "Normal".into(), default: true, builtin: true, para: normal, ..Style::default() });
    // Word's own list style: items of one list sit together (contextual spacing drops the space
    // between paragraphs of one style, ECMA-376 §17.3.1.9) and keep it before and after the list.
    s.styles.push(Style {
        id: LIST_STYLE.into(),
        name: "List Paragraph".into(),
        based_on: Some("Normal".into()),
        para: ParaProps { contextual_spacing: Some(true), indent_left: Some(36.0), ..ParaProps::default() },
        builtin: true,
        ..Style::default()
    });
    for (lvl, before) in [(1u8, 12.0f32), (2, 10.0)] {
        s.styles.push(Style {
            id: format!("Heading{lvl}"),
            name: format!("heading {lvl}"),
            based_on: Some("Normal".into()),
            next: Some("Normal".into()),
            para: ParaProps { keep_next: Some(true), space_before: Some(before), outline_level: Some(lvl - 1), ..ParaProps::default() },
            chr: CharProps { bold: Some(true), ..CharProps::default() },
            builtin: true,
            ..Style::default()
        });
    }
    s
}

/// What the document holds besides its pages.
pub(crate) struct Meta<'a> {
    pub title: &'a str,
    /// The PDF's `/Lang`.
    pub language: Option<&'a str>,
    /// The body text's font.
    pub font: &'a str,
    /// The fonts the document embeds ([`Plan::families`]): Word sets them in the PDF's widths.
    pub embedded: &'a [String],
}

/// The document being built: the model, its body, and the pictures it has embedded so far (for
/// the export's limits on their count and size, [`room_for`]).
struct Builder<'a> {
    doc: Document,
    body: Vec<Block>,
    media: Vec<(String, &'a Image)>,
    /// For RTF, which repeats a picture's data at every placement and doesn't turn pictures: what
    /// its pictures may still cost, and the rotations baked into them ([`pictures::Budget`]).
    rtf: Option<pictures::Budget>,
    /// The page (0-based) being built, and the pages that lost a picture to a limit or to a
    /// picture that couldn't be prepared.
    page: usize,
    omitted: Vec<usize>,
    /// The page being built's fills and size, which shade its paragraphs and cells (Word only;
    /// RTF leaves them empty).
    fills: Vec<Fill>,
    /// The boxes of the page being built's text blocks, which say whether a band holds only the
    /// paragraph on it (Word only).
    texts: Vec<[f64; 4]>,
    /// The page being built's ruled lines, which frame its tables (Word only).
    rules: Vec<[f64; 4]>,
    rule_colors: Vec<Option<[f64; 3]>>,
    /// The page being built's table frames, whose rules are their borders, and which of its
    /// rules a paragraph has taken as its border already.
    tables: Vec<[f64; 4]>,
    used_rules: Vec<bool>,
    /// Pictures read so far that share a row on the page (Word only), and the body index of the
    /// last row of pictures written as a table, with its pictures, while a table may still join
    /// it as their captions.
    pending_pictures: Vec<&'a Image>,
    picture_row: Option<(usize, Vec<&'a Image>, Vec<String>)>,
    page_size: (f64, f64),
    /// While a header or footer part is built: the representative page's number, which a run
    /// holding it turns into a `PAGE` field.
    page_number: Option<String>,
    /// The bullet lists made so far, one per bullet character (Word only).
    bullets: Vec<(char, u32)>,
    /// The numbered list running: how its labels are written, its Word list, and the number its
    /// next item has to have to go on in it.
    numbered: Option<(Numbering, u32, u32)>,
    /// The bottom of the last line of the paragraph just written, while paragraphs follow one
    /// another down a column: the next one's space before is measured from it.
    prev_bottom: Option<f64>,
    /// The top of the text column (y up) of the page being flowed, and the body index its flow
    /// starts at: a picture first on the page is spaced from it. `None` for a running part and for
    /// a page's columns after the first flow of it.
    flow_top: Option<f64>,
    flow_start: usize,
    /// Whether Word sets the page or column being flowed as tall as the PDF: its paragraphs' and
    /// tables' text in faces whose widths it was fitted to ([`sets_own_widths`]), which leaves out
    /// only text whose font names no family. Only then does its first paragraph start as far down
    /// as the PDF's: the room above it otherwise keeps text Word may set taller than the PDF on
    /// the page, which ends at the section's bottom margin.
    true_height: bool,
    /// Whether the section of the page being flowed shows a header part whose height the export
    /// doesn't know ([`part_height`]): one holding a picture, a table or a paragraph Word wraps.
    /// Word starts the body below the header's last line where that reaches past the top margin,
    /// so the top of the text column isn't known either, and the page's first paragraph or picture
    /// keeps the top margin: space measured from it would be added below the header and push the
    /// page's last lines onto a page the PDF doesn't have.
    unknown_head: bool,
    /// While a header part is built: the lines of each paragraph measured in it. Its lines are
    /// then set exactly, so the part is as tall as the export makes it ([`part_height`]).
    part_lines: Option<Vec<usize>>,
    /// The right edge of the text block of the page or column being flowed
    /// ([`measure::text_edge`]): its paragraphs wrap there, not at the section's right margin,
    /// which is the narrowest the document's pages leave and lies further right on most of them.
    /// `None` for a running part and a page none of whose paragraphs wrap.
    text_edge: Option<f64>,
    /// The page's line pitch as a share of the text size, from its paragraphs of several lines:
    /// a paragraph of one line is spaced with it.
    line_ratio: Option<f64>,
    /// On a page without paragraphs of several lines, the step between its one-line paragraphs
    /// as a share of the text size: they are spaced with it.
    step_ratio: Option<f64>,
    /// The page's floats that text keeps above and below (Word only): the boxes (y up) of its
    /// islands, and the bottom of what flowed last on the page, so a table that the PDF sets
    /// below a float starts below it ([`Builder::clear_floats`]).
    floats: Vec<[f64; 4]>,
    flowed_bottom: Option<f64>,
    /// The icons the next paragraph flowed wraps around ([`icons::icon_paragraphs`], Word only).
    icons: Vec<&'a Image>,
    /// The icons set in the cells of the next table flowed ([`icons::icon_cells`], Word only).
    cell_icons: Vec<icons::CellIcon<'a>>,
    /// The fonts the document embeds ([`Meta::embedded`]).
    embedded: Vec<String>,
    /// The body text's font ([`Meta::font`]): the document default, which a list's label is set
    /// in when its level names none.
    font: String,
    /// The words the document sets ([`super::flow::Words`]), which tell a hyphen that ends a row
    /// from a word broken there.
    words: super::flow::Words,
}

impl<'a> Builder<'a> {
    fn new(pages: &[Page], meta: &Meta, rtf: Option<pictures::Budget>) -> Self {
        let mut doc = Document::new();
        doc.styles = std::sync::Arc::new(styles(meta.font, meta.language));
        doc.core.title = meta.title.to_string();
        // A background every page shares is the document's page colour (#2992): Word has one for
        // the whole document.
        let shared = pages.first().and_then(|p| p.background).map(rgb8);
        if let Some(c) = shared.filter(|c| *c != [255; 3] && pages.iter().all(|p| p.background.map(rgb8) == Some(*c))) {
            doc.settings.page_color = Some(Rgb(c[0], c[1], c[2]));
        }
        Builder {
            doc,
            body: Vec::new(),
            media: Vec::new(),
            rtf,
            page: 0,
            omitted: Vec::new(),
            fills: Vec::new(),
            texts: Vec::new(),
            rules: Vec::new(),
            rule_colors: Vec::new(),
            tables: Vec::new(),
            used_rules: Vec::new(),
            pending_pictures: Vec::new(),
            picture_row: None,
            page_size: (0.0, 0.0),
            page_number: None,
            bullets: Vec::new(),
            numbered: None,
            prev_bottom: None,
            flow_top: None,
            flow_start: 0,
            true_height: false,
            unknown_head: false,
            part_lines: None,
            text_edge: None,
            line_ratio: None,
            step_ratio: None,
            floats: Vec::new(),
            flowed_bottom: None,
            icons: Vec::new(),
            cell_icons: Vec::new(),
            embedded: meta.embedded.to_vec(),
            font: meta.font.to_string(),
            words: super::flow::Words::of(pages),
        }
    }

    /// Writes the pictures gathered so far: one as a paragraph, several side by side as a
    /// borderless table of one row, a picture centred in each cell.
    fn flush_pictures(&mut self, sec: &SectionProps) {
        let mut ims = std::mem::take(&mut self.pending_pictures);
        if ims.is_empty() {
            return;
        }
        // The space above a picture: from the paragraph before it, or from the top of the page's
        // text column when nothing came before it on the page. What follows is spaced from its
        // bottom.
        let first = self.body.len() == self.flow_start && !self.unknown_head;
        let above = self.prev_bottom.take().or(if first { self.flow_top } else { None });
        if ims.len() < 2 {
            if let Some(im) = ims.pop()
                && let Some(media) = self.add_media(im)
            {
                self.lone_picture(media, im, above, sec);
            }
            return;
        }
        ims.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        // Each picture is added once: when one of them can't be, the others still go in, each a
        // paragraph of its own, and none takes the media budget twice.
        let media: Vec<Option<String>> = ims.iter().map(|im| self.add_media(im)).collect();
        if media.iter().any(Option::is_none) {
            let mut above = above;
            for (im, key) in ims.iter().zip(media) {
                if let Some(key) = key {
                    self.lone_picture(key, im, above.take(), sec);
                }
            }
            return;
        }
        let media: Vec<String> = media.into_iter().flatten().collect();
        // Cells meet halfway between pictures and keep as much room outside the outer ones.
        let mids: Vec<f64> = ims.windows(2).map(|w| (w[0].rect[2] + w[1].rect[0]) / 2.0).collect();
        let first = ims.first().map_or(0.0, |im| im.rect[0] - (mids.first().copied().unwrap_or(im.rect[2]) - im.rect[2]).max(0.0));
        let last = ims.last().map_or(0.0, |im| im.rect[2] + (im.rect[0] - mids.last().copied().unwrap_or(im.rect[0])).max(0.0));
        let mut edges = vec![first];
        edges.extend(mids);
        edges.push(last);
        let widths: Vec<f32> = edges.windows(2).map(|w| (((w[1] - w[0]).max(20.0) * 20.0).round().clamp(60.0, 31680.0) / 20.0) as f32).collect();
        let row = picture_cells(&ims, &media, &widths, sec);
        let none = Some(Border::default());
        let props = TableProps {
            borders: Some(Borders { top: none, left: none, bottom: none, right: none, between: none, inside_v: none }),
            width: Some(widths.iter().sum()),
            fixed: true,
            indent: Some(layout_number(first - column(sec).0) as f32).filter(|i| i.abs() >= 1.0),
            ..TableProps::default()
        };
        self.body.push(Block::Table(craft_wordmodel::Table { props, grid: widths, rows: vec![row], ..Default::default() }));
        self.picture_row = Some((self.body.len() - 1, ims, media));
    }

    /// Picture `im`, added as `media`, as a paragraph of its own, `above` (y up) the top of the
    /// room above it.
    fn lone_picture(&mut self, media: String, im: &Image, above: Option<f64>, sec: &SectionProps) {
        let mut p = picture(media, im, sec);
        p.props.align = geometry::align(im.rect, column(sec));
        if let Some(gap) = above.map(|y| y - im.rect[3]).filter(|g| g.is_finite() && *g > 0.0) {
            p.props.space_before = Some(layout_number(gap.min(MAX_SPACE)) as f32);
        }
        self.prev_bottom = Some(im.rect[1]).filter(|y| y.is_finite());
        self.body.push(Block::Para(p));
    }

    /// Table `t` with the row of pictures `ims` over it, when it has a column under each
    /// picture's centre.
    /// Captions centred under their pictures (each cell of `src`'s single row) keep the
    /// pictures' cells, written at body index `at`, and are centred in them.
    fn captioned(
        &self,
        at: usize,
        ims: &[&'a Image],
        media: &[String],
        src: &Table,
        t: &craft_wordmodel::Table,
        sec: &SectionProps,
    ) -> Option<craft_wordmodel::Table> {
        if t.grid.len() != ims.len() || media.len() != ims.len() {
            return None;
        }
        let mut x = f64::from(t.props.indent.unwrap_or(0.0)) + column(sec).0;
        for (im, w) in ims.iter().zip(&t.grid) {
            let centre = (im.rect[0] + im.rect[2]) / 2.0;
            let end = x + f64::from(*w);
            if !(x - 1.0..=end + 1.0).contains(&centre) {
                return None;
            }
            x = end;
        }
        let centred = matches!(&src.rows[..], [cells] if cells.len() == ims.len()
        && cells.iter().zip(ims).all(|(c, im)| {
            let (w, mid) = (im.rect[2] - im.rect[0], (im.rect[0] + im.rect[2]) / 2.0);
            c.span == 1 && ((c.rect[0] + c.rect[2]) / 2.0 - mid).abs() <= (0.15 * w).max(6.0)
        }));
        let mut merged = t.clone();
        if centred && let Some(Block::Table(pictures)) = self.body.get(at) {
            merged.grid.clone_from(&pictures.grid);
            merged.props.width = pictures.props.width;
            merged.props.indent = pictures.props.indent;
            for row in &mut merged.rows {
                for (cell, w) in row.cells.iter_mut().zip(&pictures.grid) {
                    cell.props.width = Some(*w);
                    for b in cell.blocks.iter_mut() {
                        if let Block::Para(p) = std::sync::Arc::make_mut(b) {
                            p.props.align = Some(Align::Center);
                        }
                    }
                }
            }
        }
        // The pictures' media, added for their row, are the same in the merged table's.
        merged.rows.insert(0, picture_cells(ims, media, &merged.grid, sec));
        Some(merged)
    }

    /// A line the page draws just under or over a paragraph with box `bbox` (text `size`), in a
    /// column `[left, right]`, as its bottom or top border (`w:pBdr`, ECMA-376 Part 1 §17.3.1.24):
    /// a horizontal rule as wide as the paragraph or half the column, that no table frame holds
    /// and no other paragraph has taken. Without it, a rule under a heading, between bands or
    /// over a footer is lost. A rule that reaches across into the next column (over both columns
    /// of a page set in two) belongs to neither column's paragraphs: as one's border it would push
    /// that column's text down, and mid-column once the column runs on.
    fn rule_border(&mut self, bbox: [f64; 4], size: f64, column: (f64, f64)) -> Option<Borders> {
        if !bbox.iter().all(|v| v.is_finite()) {
            return None;
        }
        let reach = 1.5 * size.max(1.0);
        // A table's own rules run up to a cell's padding past its text.
        let pad = 12.0;
        let in_table = |r: &[f64; 4]| self.tables.iter().any(|t| r[0] < t[2] + pad && r[2] > t[0] - pad && r[1] >= t[1] - pad && r[3] <= t[3] + pad);
        let mut best: Option<(usize, bool, f64)> = None;
        for (k, r) in self.rules.iter().enumerate().take(4096) {
            let thick = r[3] - r[1];
            let half = (column.1 - column.0) * 0.5;
            let wide = r[2] - r[0] >= (bbox[2] - bbox[0]).min(half) - 1.0;
            let across = r[0] < column.0 - half || r[2] > column.1 + half;
            if self.used_rules.get(k).copied().unwrap_or(false)
                || !(0.0..=3.0).contains(&thick)
                || !wide
                || across
                || r[0] >= bbox[2]
                || r[2] <= bbox[0]
                || in_table(r)
            {
                continue;
            }
            // Below the text (y up): a bottom border; above it: a top border.
            let (below, gap) = if r[3] <= bbox[1] + 1.0 { (true, bbox[1] - r[3]) } else { (false, r[1] - bbox[3]) };
            if (-1.0..=reach).contains(&gap) && best.is_none_or(|(_, _, g)| gap < g) {
                best = Some((k, below, gap));
            }
        }
        let (k, below, gap) = best?;
        let r = self.rules.get(k)?;
        if let Some(u) = self.used_rules.get_mut(k) {
            *u = true;
        }
        let colour = self.rule_colors.get(k).copied().flatten().map(rgb);
        // A stroke's box has no thickness: its width wasn't read; a filled bar's is its height.
        let width = if r[3] - r[1] > 0.1 { (r[3] - r[1]) as f32 } else { 0.75 };
        let line = Some(Border { style: BorderStyle::Single, width: width.clamp(0.25, 6.0), color: colour, space: gap.clamp(0.0, 31.0) as f32 });
        Some(if below { Borders { bottom: line, ..Borders::default() } } else { Borders { top: line, ..Borders::default() } })
    }

    /// The tab stop (points across the page) an item of list `num` labelled `marker` needs for its
    /// text: where Word's label, set from `from` (the label's start, plus the gap the PDF leaves
    /// after it), ends; `None` when that is short of `text_x`, where the hang already takes the
    /// text. A label wider than its hang goes past the stop the hang makes, and its tab runs on
    /// to the next stop (ECMA-376 Part 1 §17.9.28 `w:suff`, a tab): a default one, half an inch
    /// on, unless the paragraph sets one. The stop is past the label by a twentieth of a point,
    /// Word's unit.
    fn past_label(&self, num: u32, marker: Result<char, (Numbering, u32)>, from: f64, text_x: f64) -> Option<f64> {
        let shown = match marker {
            Ok(bullet) => bullet.to_string(),
            Err((kind, n)) => super::flow::label_text(kind, n)?,
        };
        let reach = from + self.label_width(num, &shown)?;
        (reach.is_finite() && reach >= text_x).then(|| ((reach * 20.0).floor() + 1.0) / 20.0)
    }

    /// How wide Word sets `label` as the label of list `num`: in its level's character formatting
    /// (`w:lvl`'s `w:rPr`), in the document's default font where the level names none, as the
    /// fit measures a run ([`fit::width`]). `None` when that face's widths are not known.
    fn label_width(&self, num: u32, label: &str) -> Option<f64> {
        let chr = &self.doc.numbering.level(num, 0)?.chr;
        let face = CharProps { font: chr.font.clone().or_else(|| Some(self.font.clone())), ..chr.clone() };
        fit::width(&face, label)
    }

    /// The Word list whose label is `bullet`, made at first use with the label formatted as
    /// `label`; `None` when list ids are all taken.
    fn bullet_list(&mut self, bullet: char, label: CharProps) -> Option<u32> {
        if let Some((_, num)) = self.bullets.iter().find(|(c, _)| *c == bullet) {
            return Some(*num);
        }
        let mut levels = levels_for(ListKind::BulletChar(bullet));
        if let Some(first) = levels.first_mut() {
            first.chr = label;
        }
        let num = std::sync::Arc::make_mut(&mut self.doc.numbering).try_add_levels(None, levels).ok()?;
        self.bullets.push((bullet, num));
        Some(num)
    }

    /// The Word list item `n` of a numbered list written as `kind` goes in: the running list when
    /// `n` comes next in it, else a new list that starts at `n`, its label formatted as `label`;
    /// `None` when list ids are all taken.
    fn numbered_list(&mut self, kind: Numbering, n: u32, label: CharProps) -> Option<u32> {
        if let Some((k, num, next)) = self.numbered.as_mut()
            && *k == kind
            && *next == n
        {
            *next = n.saturating_add(1);
            return Some(*num);
        }
        let list = match kind {
            Numbering::Dot => ListKind::Numbered,
            Numbering::Paren => ListKind::NumberedParen,
            Numbering::LetterParen => ListKind::LowerLetter,
        };
        let mut levels = levels_for(list);
        if let Some(first) = levels.first_mut() {
            first.chr = label;
            first.start = n;
        }
        let num = std::sync::Arc::make_mut(&mut self.doc.numbering).try_add_levels(None, levels).ok()?;
        self.numbered = Some((kind, num, n.saturating_add(1)));
        Some(num)
    }

    /// The media key for `im`, or `None` for an empty picture, and past the limits or for one that
    /// can't be prepared, which marks the page as having lost it.
    fn add_media(&mut self, im: &'a Image) -> Option<String> {
        if im.bytes.is_empty() {
            return None;
        }
        let prepared = if !room_for(&self.media, im) {
            None
        } else if let Some(budget) = &mut self.rtf {
            budget.prepare(im)
        } else {
            Some((im.bytes.to_vec(), im.ext))
        };
        let Some((bytes, ext)) = prepared else {
            if self.omitted.last() != Some(&self.page) {
                self.omitted.push(self.page);
            }
            return None;
        };
        let key = self.doc.add_media(bytes, ext);
        self.media.push((key.clone(), im));
        Some(key)
    }

    /// Sets the icons of the cells of `src` ([`Builder::cell_icons`]) in `t`, the table written
    /// for it. An icon's cell is a slot of the table as found; Word's table may have joined narrow
    /// slots ([`snap_columns`]).
    fn set_cell_icons(&mut self, src: &Table, t: &mut craft_wordmodel::Table) {
        let icons = std::mem::take(&mut self.cell_icons);
        let joined = if icons.is_empty() || self.rtf.is_some() { Vec::new() } else { snapped(src).1 };
        for mut icon in icons {
            icon.column = snapped_slot(&joined, icon.column);
            self.set_in_cell(t, &icon);
        }
    }

    /// Sets `icon` in its cell of `t`, before or after the cell's text, or leaves it out when the
    /// table has no such cell or the picture can't be added.
    fn set_in_cell(&mut self, t: &mut craft_wordmodel::Table, icon: &icons::CellIcon<'a>) {
        let Some(row) = t.rows.get_mut(icon.row) else { return };
        let mut column = 0usize;
        let Some(cell) = row.cells.iter_mut().find(|c| {
            let here = column == icon.column;
            column = column.saturating_add(c.props.span.max(1) as usize);
            here
        }) else {
            return;
        };
        let Some(Block::Para(p)) = cell.blocks.first_mut().map(std::sync::Arc::make_mut) else { return };
        let Some(media) = self.add_media(icon.image) else { return };
        let obj = icons::inline_icon(media, icon.image);
        // Lines set exactly lower than the icon would cut it and run it into the line above.
        let tall = layout_number(icon.image.rect[3] - icon.image.rect[1]) as f32;
        if let Some(LineSpacing::Exactly(v)) = p.props.line_spacing
            && v < tall
        {
            p.props.line_spacing = Some(LineSpacing::AtLeast(v));
        }
        if icon.before {
            // Offset 0 is always a boundary of the paragraph's text.
            let _ = p.insert_object(0, obj, &CharProps::default());
        } else {
            p.push_object(obj, &CharProps::default());
        }
    }

    /// One flowing item: a paragraph, a table, or a picture scaled to fit between the margins of
    /// `sec`.
    fn flow(&mut self, it: Item<'a>, sec: &SectionProps) {
        // Pictures side by side gather into a row (Word only); anything else ends the row.
        if self.rtf.is_none() {
            if let Item::Img(im) = it {
                if self.pending_pictures.last().is_some_and(|last| !side_by_side(last, im)) {
                    self.flush_pictures(sec);
                }
                self.flowed_to(std::iter::once(im.rect[1]));
                self.pending_pictures.push(im);
                return;
            }
            self.flush_pictures(sec);
        }
        let row = self.picture_row.take();
        let it_kind = if matches!(it, Item::Para(..)) { ItemKind::Para } else { ItemKind::Other };
        // Where a table ends, for the space before the paragraph after it.
        let mut table_end = None;
        match it {
            Item::Para(mut runs, lvl) => {
                self.flowed_to(runs.iter().map(|r| r.block.rect[1]));
                let mut p = Paragraph::new();
                if matches!(lvl, 1 | 2) {
                    p.props.style = Some(format!("Heading{lvl}"));
                }
                let word = self.rtf.is_none();
                // A bulleted paragraph is an item of a Word list (`w:numPr`): its bullet is the
                // list's label, not text, and it hangs where the PDF has it.
                // A bullet's or a number's label: (bullet or numbering, runs it takes, bytes of the
                // next run it takes).
                // A number opens a new list only from a low start: a high one that does not go on
                // from the list before it is a wrapped line's first word ("… pages 1–300. ACM").
                let goes_on = |kind: Numbering, n: u32| self.numbered.is_some_and(|(k, _, next)| k == kind && next == n);
                let item = if word && lvl == 0 {
                    list_label(&runs).map(|(c, skip, lead)| (Ok(c), skip, lead)).or_else(|| {
                        number_label(&runs)
                            .filter(|&(kind, n, _, _)| n <= MAX_LIST_START || goes_on(kind, n))
                            .map(|(kind, n, skip, lead)| (Err((kind, n)), skip, lead))
                    })
                } else {
                    None
                };
                if let Some((marker_kind, skip, lead)) = item
                    && let Some(marker) = runs.first().map(|r| r.block)
                {
                    let label = chr(marker.size, false, false, marker.color);
                    let bullet_x = marker.rect[0];
                    // Where the PDF's label ends, when it is a run of its own.
                    let label_right = runs.get(..skip).into_iter().flatten().map(|r| r.block.rect[2]).reduce(f64::max);
                    runs.drain(..skip.min(runs.len()));
                    if let Some(first) = runs.first_mut() {
                        first.text = first.text.get(lead..).unwrap_or_default().to_string();
                    }
                    // Where the text starts: a separate bullet's text runs from its own block; text
                    // that follows its bullet in one run, or sits tight against it ("•Install"),
                    // starts a standard hanging indent later: Word's hang must hold the bullet.
                    // A text that wraps back under its label starts on its first row, not at its box.
                    let own = runs.first().map(|r| crate::layout::first_row(r.block)[0]).filter(|x| skip > 0 && *x - bullet_x >= 0.5 * marker.size);
                    let text_x = own.unwrap_or(bullet_x + LIST_HANG);
                    // Where the item's lines after the first start, when they wrap back left of
                    // where its text starts: under its label, or left of it (an item set like a
                    // paragraph, its first line indented). Hanging them at the text would set
                    // them narrower than the PDF does, each a word or two shorter.
                    let wrap_x = measure::lines(&runs).filter(|l| l.count > 1).map(|l| l.left).filter(|x| *x < text_x - MIN_INDENT);
                    let list = match marker_kind {
                        Ok(bullet) => self.bullet_list(bullet, label),
                        Err((kind, n)) => self.numbered_list(kind, n, label),
                    };
                    if let Some(num) = list {
                        let (left, _) = column(sec);
                        let indent = (text_x - left).max(0.0);
                        let hang = (text_x - bullet_x).clamp(0.0, indent);
                        let gap = own.zip(label_right).map_or(0.0, |(x, right)| (x - right).max(0.0));
                        let past_label = self.past_label(num, marker_kind, bullet_x + gap, text_x);
                        p.props.style = Some(LIST_STYLE.into());
                        p.props.numbering = Some(NumRef { num, level: 0 });
                        p.props.indent_left = Some(layout_number(indent) as f32);
                        p.props.indent_first = Some(-(layout_number(hang) as f32));
                        p.props.tabs = past_label.map(|stop| vec![left_stop(stop - left)]);
                        // Lines that wrap back under the label: the item's indent is theirs, its
                        // label is indented on the first line, and a tab stop takes the text to
                        // where it starts.
                        if let Some(wrap_x) = wrap_x {
                            let indent = (wrap_x - left).max(0.0);
                            p.props.indent_left = Some(layout_number(indent) as f32);
                            p.props.indent_first = Some(layout_number(bullet_x - left - indent) as f32);
                            p.props.tabs = Some(vec![left_stop(past_label.unwrap_or(text_x) - left)]);
                        }
                    }
                }
                // A line with a leader runs from its start to its tab stop: it is set from the left.
                let led = word && leader_stops(&mut p, &mut runs, column(sec));
                if word && let Some(first) = runs.first() {
                    let bbox = runs.iter().fold(first.block.rect, |a, r| {
                        [a[0].min(r.block.rect[0]), a[1].min(r.block.rect[1]), a[2].max(r.block.rect[2]), a[3].max(r.block.rect[3])]
                    });
                    let size = runs.iter().map(|r| r.block.size).fold(0.0, f64::max);
                    p.props.shading = geometry::shading(&self.fills, bbox, self.page_size).map(rgb);
                    p.props.borders = self.rule_border(bbox, size, column(sec));
                    // A line shows where it sits in the column. Of a paragraph of several lines, whose
                    // box is its longest line, only centring can be told: a ragged-right paragraph
                    // would read as right-aligned.
                    let one_line = one_line(bbox[3] - bbox[1], size);
                    if p.props.numbering.is_none() && !led {
                        p.props.align = geometry::align(bbox, column(sec)).filter(|a| one_line || *a == Align::Center);
                    }
                    let band = p.props.shading.and_then(|_| self.lone_band(bbox));
                    self.measured(&mut p, &runs, size, column(sec), band);
                }
                // The icons this paragraph wraps around, where the PDF sets them beside it.
                let icons = std::mem::take(&mut self.icons);
                if word && let Some(top) = icons::first_top(&runs) {
                    for im in icons {
                        if let Some(media) = self.add_media(im) {
                            p.push_object(icons::icon_float(media, im, column(sec).0, top), &CharProps::default());
                        }
                    }
                }
                let condensed = if word { condensed(&runs, &self.embedded) } else { None };
                for r in &runs {
                    let props = chr(r.block.size, r.block.bold, r.block.italic, r.block.color);
                    let word_props = || CharProps {
                        spacing: condensed.and_then(|c| c.spacing).map(|s| s as f32),
                        scale: condensed.and_then(|c| c.scale).map(|s| s as f32),
                        ..with_font(props.clone(), &r.block.font)
                    };
                    match (word, self.page_number.as_deref()) {
                        (true, Some(n)) => push_with_page_field(&mut p, &r.text, n, word_props()),
                        (true, None) => push_text(&mut p, &r.text, word_props()),
                        (false, _) => push_text(&mut p, &r.text, props),
                    }
                }
                self.body.push(Block::Para(p));
            }
            Item::Table(src) => {
                let top = self.table_top(&src);
                table_end = table_bottom(&src, top);
                self.space_above(top);
                self.clear_floats(src.rect[3]);
                self.flowed_bottom = Some(src.rect[1]);
                let mut t = if self.rtf.is_none() {
                    shaded_table_painted(&src, &self.fills, &self.rules, &self.rule_colors, self.page_size, Some(column(sec)), self.line_ratio)
                } else {
                    table(&src)
                };
                self.set_cell_icons(&src, &mut t);
                // A table under a row of pictures, a column under each, is their captions: the
                // pictures become its first row, so each stays over its caption.
                if let Some((at, ims, media)) = row
                    && at + 1 == self.body.len()
                    && let Some(merged) = self.captioned(at, &ims, &media, &src, &t, sec)
                {
                    if let Some(slot) = self.body.get_mut(at) {
                        *slot = Block::Table(merged);
                    }
                    return;
                }
                // Tables that touch become one table: a paragraph keeps them apart. It holds no
                // text, so it takes next to no room (a line of 1 pt, exactly: [`exact_1pt`]), not a
                // line of the body's size that the PDF does not have between the tables.
                if matches!(self.body.last(), Some(Block::Table(_))) {
                    let mut p = Paragraph::new();
                    p.props = exact_1pt();
                    self.body.push(Block::Para(p));
                }
                self.body.push(Block::Table(t));
            }
            // Word gathers its pictures into rows above; RTF places each one.
            Item::Img(im) => {
                let Some(media) = self.add_media(im) else { return };
                self.body.push(Block::Para(picture(media, im, sec)));
            }
            Item::PageBreak => {}
        }
        // Space is measured between paragraphs that follow one another, and from a table to the
        // paragraph after it; anything else starts over.
        if !matches!(it_kind, ItemKind::Para) {
            self.prev_bottom = table_end;
        }
    }

    /// The top edge of table `t` as its writer sets it ([`table_top`]): RTF draws none of the
    /// page's fills or rules, so its tables start at their text.
    fn table_top(&self, t: &Table) -> Option<f64> {
        if self.rtf.is_none() { table_top(t, &self.fills, &self.rules, self.page_size) } else { None }
    }

    /// Notes that what flowed last on the page reaches down to the lowest of `bottoms` (y up).
    fn flowed_to(&mut self, bottoms: impl Iterator<Item = f64>) {
        if let Some(low) = bottoms.filter(|y| y.is_finite()).reduce(f64::min) {
            self.flowed_bottom = Some(low);
        }
    }

    /// Before a table whose top edge is at `top` (y up, [`table_top`]): it stands as far below the
    /// paragraph before it as the PDF sets it, from that paragraph's last line to the table's top
    /// edge, where Word starts its first row. That is the paragraph's space after (ECMA-376 Part 1
    /// §17.3.1.33): a table has no space of its own before it.
    ///
    /// A table first on its page or column stands as far below the column's top as the PDF sets
    /// it, as a paragraph first on it does (when Word sets what follows as tall as the PDF, and the
    /// top of the column is known: [`Builder::measured`]): with nothing before it to take the space,
    /// a paragraph of [`exact_1pt`] spaced from the top holds it.
    fn space_above(&mut self, top: Option<f64>) {
        let Some(prev) = self.prev_bottom.take() else {
            let first = self.true_height && !self.unknown_head && self.body.len() == self.flow_start;
            if let Some(gap) = self.flow_top.filter(|_| first).zip(top).map(|(column_top, top)| column_top - top - BREAK_LINE)
                && gap > 0.0
            {
                let mut p = Paragraph::new();
                p.props = exact_1pt();
                p.props.space_before = Some(layout_number(gap.min(MAX_SPACE)) as f32);
                self.body.push(Block::Para(p));
            }
            return;
        };
        if let (Some(gap), Some(Block::Para(p))) = (top.map(|top| prev - top), self.body.last_mut()) {
            p.props.space_after = Some(layout_number(gap.clamp(0.0, MAX_SPACE)) as f32);
        }
    }

    /// Before a table whose top is at `top` (y up): when a float that text keeps above and below
    /// lies between it and what flowed before it on the page, a 1 pt paragraph that the float
    /// pushes below itself. Text makes way for such a float, but a table is not always moved
    /// clear of it, so the table would start above the float, as far up as the float is tall,
    /// with its rows hidden under it.
    fn clear_floats(&mut self, top: f64) {
        let above = self.flowed_bottom.unwrap_or(f64::INFINITY);
        let between = |f: &[f64; 4]| f[1] >= top - FLOAT_SLACK && f[3] <= above + FLOAT_SLACK;
        if self.rtf.is_none() && top.is_finite() && self.floats.iter().any(between) {
            let mut p = Paragraph::new();
            p.props = exact_1pt();
            self.body.push(Block::Para(p));
        }
    }

    /// Spaces paragraph `p` (of `runs`, set at most `size`) as the PDF does, in the column
    /// `[left, right]`: its lines exactly as far apart, as far below the paragraph before, indented
    /// as far from the left, wrapping where the page's text block ends ([`Builder::text_edge`]),
    /// and justified when every line but the last reaches that edge.
    fn measured(&mut self, p: &mut Paragraph, runs: &[crate::layout::Run], size: f64, (left, right): (f64, f64), band: Option<[f64; 4]>) {
        let own_widths = sets_own_widths(runs, &self.embedded);
        let Some(lines) = measure::lines(runs) else {
            self.prev_bottom = None;
            return;
        };
        let size = size.max(1.0);
        // Centred lines share their centre. A paragraph that reads as centred only by its box, its
        // lines starting together (or a note's first line at its mark, the rest at its text) and
        // ending ragged, is set from the left, with the indents its lines have.
        if p.props.align == Some(Align::Center) && lines.count > 1 && lines.centre_spread > CENTRE_SPREAD * size {
            p.props.align = None;
        }
        let fits = |pitch: &f64| pitch.is_finite() && (MIN_PITCH * size..=MAX_PITCH * size).contains(pitch);
        // A paragraph of one line, on a page that gives no pitch, is as tall as its glyphs' box,
        // as a paragraph's lines are as far apart as the PDF sets them (ECMA-376 Part 1
        // §17.3.1.33): Word's default spacing (Normal's multiple of its font's line) would set it
        // taller than the PDF, and everything under it lower.
        let own_line = (lines.count == 1).then_some(lines.first_height);
        let pitch = lines.pitch.filter(fits).or_else(|| self.line_ratio.or(self.step_ratio).map(|r| r * size)).filter(fits).or(own_line.filter(fits));
        // A header part's lines are set exactly, at the default pitch without a measured one: the
        // part is then as tall as the export makes it, and so is the room above the body.
        let exact = self.part_lines.is_some();
        if let Some(parts) = self.part_lines.as_mut() {
            parts.push(lines.count);
        }
        if let Some(pitch) = pitch.or_else(|| exact.then_some(DEFAULT_PITCH * size)) {
            p.props.line_spacing = Some(LineSpacing::Exactly(layout_number(pitch) as f32));
        }
        let pitch = pitch.unwrap_or(DEFAULT_PITCH * size);
        // A band taller than its lines: its room above and below them is shaded too. Word shades
        // a paragraph's lines and the distance from them to its borders, so a border in the
        // band's colour, as far from the lines as the band reaches past them, makes the band as
        // tall as the PDF's.
        if let (Some(band), Some(colour)) = (band, p.props.shading) {
            let above = band[3] - (lines.first_bottom + pitch);
            let below = lines.last_bottom - band[1];
            let mut borders = p.props.borders.unwrap_or_default();
            for (side, room, top) in [(&mut borders.top, above, true), (&mut borders.bottom, below, false)] {
                if side.is_none() && room.is_finite() && room > MIN_BAND_ROOM {
                    // A rule painted along the band's edge is the border, in its colour and as
                    // thick; otherwise a hairline in the band's colour.
                    let strip = geometry::edge_strip(&self.fills, band, top).filter(|(c, _)| rgb(*c) != colour);
                    let (color, line) = strip.map_or((colour, BAND_LINE), |(c, w)| (rgb(c), w.min(room - MIN_BAND_ROOM / 2.0).max(BAND_LINE)));
                    let space = (room - line).clamp(0.0, 31.0) as f32;
                    *side = Some(Border { style: BorderStyle::Single, width: line as f32, color: Some(color), space });
                }
            }
            if borders != Borders::default() {
                p.props.borders = Some(borders);
            }
        }
        // A border adds its line and its distance from the text to the paragraph's height
        // (ECMA-376 §17.3.1.42 and §17.3.1.7). The rule it stands for lies in the gap measured
        // here, so a top border takes its room out of the space before, and a bottom border out
        // of the space before the next paragraph; a gap too small for it narrows its distance.
        let room = |b: &Option<Border>| b.as_ref().map_or(0.0, |b| f64::from(b.width.max(0.0) + b.space.max(0.0)));
        let (top, bottom) = p.props.borders.as_ref().map_or((0.0, 0.0), |b| (room(&b.top), room(&b.bottom)));
        let before = match self.prev_bottom {
            Some(prev) => {
                let gap = prev - lines.first_bottom - pitch - top;
                if gap < 0.0
                    && let Some(b) = p.props.borders.as_mut().and_then(|b| b.top.as_mut())
                {
                    b.space = (f64::from(b.space) + gap).max(0.0) as f32;
                }
                gap
            }
            // The first thing on the page or column: as far below the top of its text column as
            // the PDF sets it, as a picture first on it is ([`Builder::flush_pictures`]), when
            // Word sets what follows as tall as the PDF ([`Builder::true_height`]) and the top of
            // the column is known: below a header of known height ([`Builder::unknown_head`]). A float the
            // text keeps above and below that lies above it in the column (a figure at the page's
            // head) pushes its lines below itself: the space is measured from its bottom.
            None => {
                self.flow_top.filter(|_| self.true_height && !self.unknown_head && self.body.len() == self.flow_start).map_or(0.0, |column_top| {
                    let line_top = lines.first_bottom + pitch;
                    let above = |f: &&[f64; 4]| f[1] >= line_top - FLOAT_SLACK && f[0] < right && left < f[2];
                    let from = self.floats.iter().filter(above).map(|f| f[1]).fold(column_top, f64::min);
                    from - line_top - top
                })
            }
        };
        p.props.space_before = Some(layout_number(before.clamp(0.0, MAX_SPACE)) as f32);
        p.props.space_after = Some(0.0);
        // The space measured before a list item is the PDF's. List Paragraph's contextual spacing
        // ignores the space between paragraphs of one style (ECMA-376 Part 1 §17.3.1.9), so an item
        // spaced from the one before turns it off: Word would set the list tighter than the PDF.
        if p.props.style.as_deref() == Some(LIST_STYLE) && p.props.space_before.is_some_and(|s| s > 0.0) {
            p.props.contextual_spacing = Some(false);
        }
        if p.props.numbering.is_none() && matches!(p.props.align, None | Some(Align::Left)) {
            let indent = lines.left - left;
            if indent > MIN_INDENT {
                p.props.indent_left = Some(layout_number(indent) as f32);
            }
            let first = lines.first_left - lines.left;
            if lines.count > 1 && first.abs() > MIN_INDENT {
                p.props.indent_first = Some(layout_number(first) as f32);
            }
        }
        // Centred lines wrap at the measure the PDF sets them in, not across the whole column:
        // indents from either edge to the widest line, with half an em to spare each side for a
        // line Word sets a little wider.
        if p.props.numbering.is_none() && p.props.align == Some(Align::Center) && lines.count > 1 {
            let slack = CENTRED_SLACK * size;
            let (from_left, from_right) = (lines.first_left.min(lines.left) - left - slack, right - lines.right - slack);
            if from_left.is_finite() && from_left > MIN_INDENT {
                p.props.indent_left = Some(layout_number(from_left) as f32);
            }
            if from_right.is_finite() && from_right > MIN_INDENT {
                p.props.indent_right = Some(layout_number(from_right) as f32);
            }
        }
        // Lines set from the left wrap at the text block's right edge, a right indent from the
        // column's (`w:ind w:right`, ECMA-376 Part 1 §17.3.1.12), never short of a line the PDF set.
        // A tab stop set past that edge (a leader's) keeps its room. Text in a face whose widths
        // the export doesn't know ([`sets_own_widths`]: one whose font names no family) keeps the
        // column's room and is justified to its edge: its lines may be wider than the PDF's, and
        // justified ones stretched or squeezed to an edge they don't fill.
        let edge = self.text_edge.filter(|e| e.is_finite() && own_widths).unwrap_or(right);
        if matches!(p.props.align, None | Some(Align::Left) | Some(Align::Justify)) {
            let stops = p.props.tabs.iter().flatten().map(|t| left + f64::from(t.pos));
            let from_right = right - stops.fold(edge.max(lines.right), f64::max);
            if from_right.is_finite() && from_right > MIN_INDENT {
                p.props.indent_right = Some(layout_number(from_right) as f32);
            }
        }
        if lines.justified(edge) && matches!(p.props.align, None | Some(Align::Left)) {
            p.props.align = Some(Align::Justify);
        }
        self.prev_bottom = Some(lines.last_bottom - bottom);
    }

    /// The filled band paragraph box `bbox` lies on, when no other text of the page lies on it.
    fn lone_band(&self, bbox: [f64; 4]) -> Option<[f64; 4]> {
        let band = geometry::band(&self.fills, bbox, self.page_size)?;
        let inside = |r: &[f64; 4]| r[0] >= bbox[0] - 0.5 && r[1] >= bbox[1] - 0.5 && r[2] <= bbox[2] + 0.5 && r[3] <= bbox[3] + 0.5;
        let alone = self.texts.iter().all(|r| !overlaps(*r, band) || inside(r));
        alone.then_some(band)
    }

    /// One line of a header or footer, its `stretches` left to right, as one paragraph: each
    /// stretch after the first follows a tab to a stop where the page sets it (a right stop at
    /// the column's right edge for one set flush right, a centre stop for one centred, a left
    /// stop where it starts otherwise), and a first stretch that is centred or flush right
    /// follows one too.
    ///
    /// In the `body`, paragraphs that share a line ([`body_line`]) are set the same way, by
    /// where each stands rather than by the column's stops: a stretch set flush right after a
    /// first one set from the left follows a right tab stop where it ends (`w:tabs`, ECMA-376
    /// Part 1 §17.3.1.37), any other after the first a left stop where it starts, and the first
    /// is indented to where it starts.
    fn flow_line(&mut self, stretches: Vec<Vec<crate::layout::Run<'a>>>, lvl: u8, sec: &SectionProps, body: bool) {
        let (left, right) = column(sec);
        let width = right - left;
        if stretches.len() < 2 || !(width.is_finite() && width > 0.0) {
            return self.flow(Item::Para(stretches.into_iter().flatten().collect(), lvl), sec);
        }
        let first_left = stretches.first().and_then(|s| running::runs_box(s)).is_some_and(|r| geometry::align(r, (left, right)).is_none());
        let mut runs = Vec::new();
        let mut tabs = Vec::new();
        let mut indent = None;
        for (k, mut s) in stretches.into_iter().enumerate() {
            let Some(rect) = running::runs_box(&s) else {
                runs.extend(s);
                continue;
            };
            let stop = match geometry::align(rect, (left, right)) {
                _ if body && k == 0 => {
                    indent = Some(rect[0] - left).filter(|i| *i > MIN_INDENT);
                    None
                }
                Some(Align::Right) if body && first_left => Some(((rect[2] - left).clamp(0.0, width), TabAlign::Right)),
                _ if body => Some(((rect[0] - left).clamp(0.0, width), TabAlign::Left)),
                Some(Align::Right) => Some((width, TabAlign::Right)),
                Some(Align::Center) => Some((width / 2.0, TabAlign::Center)),
                _ if k > 0 => Some(((rect[0] - left).clamp(0.0, width), TabAlign::Left)),
                _ => {
                    indent = Some(rect[0] - left).filter(|i| *i > MIN_INDENT);
                    None
                }
            };
            if let (Some((pos, align)), Some(first)) = (stop, s.first()) {
                tabs.push(TabStop { pos: layout_number(pos) as f32, align, leader: TabLeader::None });
                runs.push(crate::layout::Run { block: first.block, text: "\t".into() });
            }
            // A space that ends a stretch would hold it off its stop.
            if let Some(last) = s.last_mut() {
                last.text.truncate(last.text.trim_end().len());
            }
            runs.extend(s);
        }
        self.flow(Item::Para(runs, lvl), sec);
        if let Some(Block::Para(p)) = self.body.last_mut() {
            p.props.align = None;
            p.props.indent_left = indent.map(|i| layout_number(i) as f32);
            p.props.indent_first = None;
            p.props.tabs = Some(tabs);
        }
    }

    /// Flows `page`'s items in the text column of `sec`, its pictures last.
    fn flow_page(&mut self, page: &'a Page, sec: &SectionProps) {
        self.flow_page_below(page, sec, None);
    }

    /// [`Builder::flow_page`], the first paragraph spaced from `above` (y up), where what Word
    /// sets just before it ends, as a paragraph is from the one before it; from the top of the
    /// text column as before when `None`.
    fn flow_page_below(&mut self, page: &'a Page, sec: &SectionProps, above: Option<f64>) {
        (self.fills, self.rules, self.rule_colors, self.page_size) =
            (page.fills.clone(), page.rules.clone(), page.rule_colors.clone(), (page.width, page.height));
        self.texts = page.blocks.iter().take(MAX_BAND_TEXTS).map(|b| b.rect).collect();
        let page_items = items(std::slice::from_ref(page), &self.words);
        self.tables = page_items.iter().filter_map(|it| if let Item::Table(t) = it { Some(t.rect) } else { None }).collect();
        // The page's usual pitch for its size, the median over its paragraphs of several lines.
        let mut ratios: Vec<f64> = page_items
            .iter()
            .filter_map(|it| if let Item::Para(runs, _) = it { Some(runs) } else { None })
            .filter_map(|runs| {
                let size = runs.iter().map(|r| r.block.size).fold(0.0, f64::max);
                measure::lines(runs)?.pitch.map(|p| p / size)
            })
            .filter(|r| r.is_finite() && (MIN_PITCH..=MAX_PITCH).contains(r))
            .collect();
        ratios.sort_by(f64::total_cmp);
        self.text_edge =
            measure::text_edge(page_items.iter().filter_map(|it| if let Item::Para(runs, _) = it { Some(runs.as_slice()) } else { None }));
        // A page of one-line paragraphs (a table of contents, a list of entries) has none to
        // measure: its paragraphs are then spaced at the leading of its lines ([`crate::typo::leading`]), the
        // step from one such line to the next where both are in one size (within the half point
        // [`body_size`] measures sizes to), as the lines of one paragraph would be; a larger step
        // keeps its extra as space before. A table's cells keep their own spacing.
        self.step_ratio = None;
        if ratios.is_empty() {
            let lines: Vec<(f64, measure::Lines)> = page_items
                .iter()
                .filter_map(|it| if let Item::Para(runs, _) = it { Some(runs) } else { None })
                .filter_map(|runs| Some((runs.iter().map(|r| r.block.size).fold(0.0, f64::max), measure::lines(runs)?)))
                .collect();
            // Each step as a multiple of its lines' size, so the leading is one of a size of 1.
            let steps = lines.windows(2).filter_map(|w| match w {
                [(sa, a), (sb, b)] if a.count == 1 && b.count == 1 && *sa > 0.0 && (sa - sb).abs() <= 0.5 => {
                    Some((a.last_bottom - b.first_bottom) / sa)
                }
                _ => None,
            });
            self.step_ratio = crate::typo::leading(steps, 1.0);
        }
        self.line_ratio = ratios.get(ratios.len() / 2).copied();
        self.prev_bottom = above;
        self.flow_start = self.body.len();
        self.true_height = page_items.iter().all(|it| match it {
            Item::Para(runs, _) => sets_own_widths(runs, &self.embedded),
            Item::Table(t) => table_sets_own_widths(t, &self.embedded),
            Item::Img(_) | Item::PageBreak => true,
        });
        self.flowed_bottom = None;
        self.used_rules = vec![false; page.rules.len()];
        // Icons set in the text float beside the paragraph that wraps around them (Word only).
        let icons = if self.rtf.is_none() { icons::icon_paragraphs(&page_items) } else { Vec::new() };
        // Icons in a table's rows (a flow chart's checkboxes, arrows and stop signs) go in the
        // cells beside them (Word only).
        let mut in_cells = if self.rtf.is_none() {
            let taken: Vec<usize> = icons.iter().map(|(icon, _, _)| *icon).collect();
            icons::icon_cells(&page_items, &taken)
        } else {
            Vec::new()
        };
        let celled: Vec<usize> = in_cells.iter().map(|(icon, _)| *icon).collect();
        let taken = |k: usize| icons.iter().any(|(icon, _, _)| *icon == k) || celled.contains(&k);
        let wraps_icon = |k: usize| icons.iter().any(|(_, para, _)| *para == k);
        let mut queue = page_items.into_iter().enumerate().peekable();
        while let Some((k, it)) = queue.next() {
            if taken(k) {
                continue;
            }
            self.icons = icons.iter().filter(|(_, para, _)| *para == k).map(|(_, _, im)| *im).collect();
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut in_cells).into_iter().partition(|(_, c)| c.table == k);
            in_cells = rest;
            self.cell_icons = mine.into_iter().map(|(_, c)| c).collect();
            // Paragraphs that share this one's line, one after another to its right, are set on
            // one line, as the page sets them ([`body_line`]).
            let it = match it {
                Item::Para(runs, mut lvl) if !wraps_icon(k) => {
                    let mut line = vec![runs];
                    while let Some((j, Item::Para(next, _))) = queue.peek()
                        && !taken(*j)
                        && !wraps_icon(*j)
                        && line.last().is_some_and(|last| body_line(last, next, line.len() == 1))
                    {
                        let Some((_, Item::Para(next, l))) = queue.next() else { break };
                        lvl = lvl.min(l);
                        line.push(next);
                    }
                    if line.len() > 1 {
                        self.flow_line(line, lvl, sec, true);
                        continue;
                    }
                    Item::Para(line.into_iter().flatten().collect(), lvl)
                }
                it => it,
            };
            self.flow(it, sec);
        }
        self.icons.clear();
        self.cell_icons.clear();
        self.flush_pictures(sec);
        self.flow_top = None;
    }

    /// Draws the rules of `split`'s page that cross its gutter ([`gutter_rules`]) where the PDF
    /// has them, behind the text, on the first paragraph the columns flowed (from `at` in the body
    /// on): anchored to the page, they take no room from the text.
    fn draw_gutter_rules(&mut self, split: &columns::Split, at: usize) {
        let lines = gutter_rules(split);
        if lines.rules.is_empty() {
            return;
        }
        let mut body = std::mem::take(&mut self.body);
        let first = body.get_mut(at..).unwrap_or_default().iter_mut().find_map(|b| if let Block::Para(p) = b { Some(p) } else { None });
        if let Some(anchor) = first {
            drawing(self, &lines, anchor);
        }
        self.body = body;
    }

    /// Flows the columns of `split` (and what spans the page above and below them) in `sec`: the
    /// band above in one column, then a section of as many columns as the PDF's, each as wide,
    /// each column's text after the one before it, then the band below in one column again.
    /// Returns the section the page ends with.
    ///
    /// Word balances a section's columns when the section after it starts on the same page (a
    /// continuous section break, ECMA-376 Part 1 §17.18.77), and otherwise fills each column to
    /// the page's foot before the next. Columns the PDF balanced ([`balanced`]) end with such a
    /// break even with nothing below them; a band below ends them with one anyway. Columns Word
    /// fills one after another keep the PDF's division: a column that ends short of the foot
    /// ([`ends_short`]) was ended there by its setter (a heading kept with its text, a list
    /// divided), so the next one starts with a column break.
    fn flow_columns(&mut self, split: &'a columns::Split, sec: SectionProps) -> SectionProps {
        let has = |p: &Page| !p.blocks.is_empty() || !p.images.is_empty();
        let mut start = sec.start;
        // Where the band above ends: a continuous section break (ECMA-376 Part 1 §17.18.77)
        // starts the columns right under it, below the break's own line ([`exact_1pt`]), so each
        // column's first paragraph is spaced from there as the PDF sets it.
        let mut above = None;
        let mut band_end = None;
        if has(&split.top) {
            self.flow_page(&split.top, &sec);
            above = self.prev_bottom.map(|bottom| bottom - BREAK_LINE);
            self.end_page(sec.clone());
            band_end = self.body.len().checked_sub(1);
            start = SectionStart::Continuous;
        }
        let mut firsts = Vec::new();
        let (left, right) = (f64::from(sec.margin_left), f64::from(sec.page_w - sec.margin_right));
        let last = split.columns.len().saturating_sub(1);
        // Each column from where its text starts (the first from the left margin, where Word
        // starts it) to where its text ends ([`column_extent`]); without them, from the end
        // of the gutter before it (or the left margin) to the start of the one after it (or the
        // right margin). The gap between two columns is the room between their text.
        let mut bounds: Vec<[f64; 2]> = (0..split.columns.len())
            .map(|k| {
                let from = k.checked_sub(1).and_then(|j| split.gutters.get(j)).map_or(left, |g| g[1]);
                let to = if k == last { right } else { split.gutters.get(k).map_or(right, |g| g[0]) };
                match split.columns.get(k).and_then(column_extent) {
                    Some([x0, x1]) => [if k == 0 { left } else { x0.clamp(from.min(x1), x1) }, x1.min(right)],
                    None => [from, to],
                }
            })
            .collect();
        // A column never reaches into the next one.
        for k in 1..bounds.len() {
            let next = bounds.get(k).map_or(right, |b| b[0]);
            if let Some(b) = bounds.get_mut(k - 1) {
                b[1] = b[1].min(next).max(b[0]);
            }
        }
        let width = |w: f64| layout_number(w).max(0.0) as f32;
        let widths: Vec<(f32, f32)> =
            bounds.iter().enumerate().map(|(k, [from, to])| (width(to - from), bounds.get(k + 1).map_or(0.0, |next| width(next[0] - to)))).collect();
        let count = u32::try_from(widths.len()).unwrap_or(u32::MAX);
        let space = widths.first().map_or(0.0, |w| w.1);
        let cols = SectionProps { start, columns: Columns { count, space, separator: false, widths }, ..sec.clone() };
        let at = self.body.len();
        let runs_on = runs_on_columns(split);
        // Whether Word balances the columns: a band below them, or a continuous break after
        // columns the PDF balanced, ends their section on the page.
        let even = !split.entries && balanced(&split.columns, f64::from(sec.margin_bottom), &runs_on);
        let balances = has(&split.bottom) || even;
        // Each column flows as a page with that column's margins, so its text is measured from
        // the column's own left edge.
        for (k, (column, [from, to])) in split.columns.iter().zip(&bounds).enumerate() {
            let margin_left = if k == 0 { sec.margin_left } else { *from as f32 };
            let margin_right = sec.page_w - *to as f32;
            // A paragraph the column before ends and this one goes on with is one paragraph,
            // which Word runs on into this column.
            let joined = runs_on.get(k).cloned().flatten();
            // A column that ends short of the page's foot in columns Word fills one after another
            // ends with a break: Word would fill it with this column's text, which starts at the
            // head of its own column. A list of entries divided across columns (an index, a table
            // of contents) is divided where its setter divided it, balanced or not.
            let fills_in_turn = split.entries || !balances;
            if fills_in_turn && joined.is_none() && k > 0 && split.columns.get(k - 1).is_some_and(|c| ends_short(c, f64::from(sec.margin_bottom))) {
                let mut p = Paragraph::new();
                p.props = exact_1pt();
                p.push_text(&craft_wordmodel::para::COLUMN_BREAK.to_string(), &CharProps::default());
                self.body.push(Block::Para(p));
            }
            let start = self.body.len();
            self.flow_page_below(column, &SectionProps { margin_left, margin_right, ..sec.clone() }, above);
            if let Some(font) = joined {
                join_paragraph_at(&mut self.body, start, &font, &self.words);
            } else {
                firsts.push(start);
            }
        }
        if let Some(band_end) = band_end {
            self.space_columns(band_end, &firsts);
        }
        self.draw_gutter_rules(split, at);
        if !has(&split.bottom) && !even {
            return cols;
        }
        self.end_page(cols);
        self.flow_page(&split.bottom, &sec);
        SectionProps { start: SectionStart::Continuous, ..sec }
    }

    /// Moves the space the columns' first paragraphs (from `firsts` in the body on, for the
    /// columns that don't run on from the one before) all keep before them to after the band's
    /// last paragraph, the one before the paragraph that ends its section (at `band_end`): a
    /// column after the first starts at the section's top, where the space before a paragraph
    /// is dropped and text run on from the column before has none, so the section itself starts
    /// that far down (`w:spacing w:after`, ECMA-376 Part 1 §17.3.1.33).
    fn space_columns(&mut self, band_end: usize, firsts: &[usize]) {
        let first_para =
            |body: &[Block], at: usize| body.get(at..).unwrap_or_default().iter().position(|b| matches!(b, Block::Para(_))).map(|k| at + k);
        let paras: Vec<usize> = firsts.iter().filter_map(|&at| first_para(&self.body, at)).collect();
        let before = |b: Option<&Block>| if let Some(Block::Para(p)) = b { p.props.space_before } else { None };
        let common = paras.iter().map(|&k| before(self.body.get(k)).map_or(0.0, f64::from)).fold(f64::INFINITY, f64::min);
        // The band's last block takes the space after it; a table has no paragraph spacing, and
        // the columns then keep their space before.
        let ends_in_para = matches!(band_end.checked_sub(1).and_then(|k| self.body.get(k)), Some(Block::Para(_)));
        if paras.len() != firsts.len() || !(common.is_finite() && common > 0.0) || !ends_in_para {
            return;
        }
        for &k in &paras {
            if let Some(Block::Para(p)) = self.body.get_mut(k) {
                p.props.space_before = p.props.space_before.map(|s| (f64::from(s) - common).max(0.0) as f32);
            }
        }
        if let Some(Block::Para(p)) = band_end.checked_sub(1).and_then(|k| self.body.get_mut(k)) {
            p.props.space_after = Some(layout_number(common) as f32);
        }
    }

    /// Ends a section: what follows starts as the next section's `start` says (a new page for the
    /// next page, below on the same page for its columns).
    fn end_page(&mut self, sec: SectionProps) {
        let mut p = Paragraph::new();
        p.props = exact_1pt();
        p.section = Some(Box::new(sec));
        self.body.push(Block::Para(p));
    }

    fn finish(mut self, last: SectionProps) -> Document {
        self.doc.last_section = last;
        self.doc.body = self.body.into_iter().map(std::sync::Arc::new).collect();
        self.doc.ensure_nonempty();
        self.doc
    }
}

/// Where the text of `column` starts and ends, `[left, right]` (points from the page's left
/// edge): its blocks' and pictures' left edge, and the right edge of its text block. That is
/// where its wrapped lines end ([`measure::text_edge`]), or further right where a line or a
/// picture that starts inside the block runs on past it; a mark that lies wholly past that edge
/// (a page number set at the page's margin) is not the column's text, and neither is a line of a
/// paragraph that wraps, which the edge measures: one that runs past it is a line the setter
/// could not break within the measure. Without a wrapped line, where its blocks and pictures end.
/// `None` for a column with nothing in it.
fn column_extent(column: &Page) -> Option<[f64; 2]> {
    let all = items_box(column)?;
    // Where its lines end, not what they read: no words are needed to join them.
    let items = items(std::slice::from_ref(column), &super::flow::Words::default());
    let paras: Vec<&[crate::layout::Run]> =
        items.iter().filter_map(|it| if let Item::Para(runs, _) = it { Some(runs.as_slice()) } else { None }).collect();
    let edge = measure::text_edge(paras.iter().copied());
    let wrapping: Vec<*const crate::layout::Block> =
        paras.iter().filter(|runs| measure::wraps(runs)).flat_map(|runs| runs.iter().map(|r| std::ptr::from_ref(r.block))).collect();
    let right = edge.map_or(all[2], |edge| {
        let text = column.blocks.iter().filter(|b| !wrapping.contains(&std::ptr::from_ref(*b))).map(|b| b.rect);
        let boxes = text.chain(column.images.iter().map(|im| im.rect));
        boxes.filter(|r| r.iter().all(|v| v.is_finite()) && r[0] < edge).map(|r| r[2]).fold(edge, f64::max)
    });
    (all[0] < right).then_some([all[0], right])
}

/// The lowest text of `column`: the block whose box reaches lowest.
fn lowest_text(column: &Page) -> Option<&crate::layout::Block> {
    column.blocks.iter().filter(|b| b.rect.iter().all(|v| v.is_finite()) && !b.text.trim().is_empty()).min_by(|a, b| a.rect[1].total_cmp(&b.rect[1]))
}

/// Whether the text of `column` ends more than a line ([`ONE_LINE`](crate::typo::ONE_LINE) of
/// its last text's size) above `foot`, the bottom margin of its page (points from the bottom):
/// the column was ended there, not filled.
fn ends_short(column: &Page, foot: f64) -> bool {
    lowest_text(column).is_some_and(|b| b.rect[1] - foot > crate::typo::ONE_LINE * b.size)
}

/// Whether `columns` were balanced: the first ends short of `foot` ([`ends_short`]) and every
/// other ends within a line of it ([`ONE_LINE`](crate::typo::ONE_LINE) of the first's last
/// text): columns of one height above the page's foot, as a setter balances the columns of a
/// section that ends on its page. Columns of which one ends lower or higher were filled in turn,
/// unless a column that ends short of the foot ends inside a paragraph the next one goes on with
/// (`runs_on`, per column, as [`runs_on_columns`] gives it): a setter that fills columns in turn
/// ends one short only between paragraphs (a heading kept with its text, a break), so a paragraph
/// cut short of the foot was cut where balancing ends the column, and the last column, which
/// balancing leaves the shortest, may end higher than the others. No column ends lower than the
/// first.
fn balanced(columns: &[Page], foot: f64, runs_on: &[Option<String>]) -> bool {
    let Some((first, rest)) = columns.split_first() else { return false };
    let Some(head) = lowest_text(first) else { return false };
    let line = crate::typo::ONE_LINE * head.size;
    if !ends_short(first, foot) || rest.is_empty() {
        return false;
    }
    let ends = |c: &Page| lowest_text(c).map(|b| b.rect[1] - head.rect[1]);
    if rest.iter().all(|c| ends(c).is_some_and(|d| d.abs() <= line)) {
        return true;
    }
    let cut_short = columns.iter().enumerate().any(|(k, c)| ends_short(c, foot) && runs_on.get(k + 1).is_some_and(Option::is_some));
    let Some((last, others)) = rest.split_last() else { return false };
    cut_short && others.iter().all(|c| ends(c).is_some_and(|d| d.abs() <= line)) && ends(last).is_some_and(|d| d >= -line)
}

/// Per column of `split`, whether its first paragraph goes on with the paragraph the column
/// before ends: both are parts of one element of a Tagged PDF's structure, which the text of a
/// whole page joins into one paragraph wherever its parts stand ([`super::layout::paragraphs`]).
/// `Some` holds the PDF font that the paragraph before ends in.
fn runs_on_columns(split: &columns::Split) -> Vec<Option<String>> {
    let mut out = Vec::with_capacity(split.columns.len());
    let mut ends: Option<(u32, String)> = None;
    for column in &split.columns {
        // Which element its paragraphs belong to, not what they read: no words are needed.
        let column_items = items(std::slice::from_ref(column), &super::flow::Words::default());
        let first = body_runs(column_items.first()).and_then(|runs| runs.first().and_then(|r| r.block.element));
        out.push(match (&ends, first) {
            (Some((e, font)), Some(f)) if *e == f => Some(font.clone()),
            _ => None,
        });
        ends = body_runs(column_items.last()).and_then(|runs| {
            let last = runs.last()?;
            Some((last.block.element?, last.block.font.clone()))
        });
    }
    out
}

/// The runs of `it` when it is a paragraph of body text.
fn body_runs<'b, 'a>(it: Option<&'b Item<'a>>) -> Option<&'b [super::layout::Run<'a>]> {
    match it {
        Some(Item::Para(runs, 0)) => Some(runs),
        _ => None,
    }
}

/// Joins the paragraph at `at` in `body` to the paragraph just before it: at the wrap between
/// them a word broken by a hyphen reads whole ([`super::flow::soften_wrap_hyphen`], `font` being
/// the PDF font the paragraph before ends in, `words` the document's), and other words meet at a
/// space. Nothing changes unless both are paragraphs and the one before ends no section.
fn join_paragraph_at(body: &mut Vec<Block>, at: usize, font: &str, words: &super::flow::Words) {
    let Some(before) = at.checked_sub(1) else { return };
    if !matches!(body.get(before), Some(Block::Para(p)) if p.section.is_none()) || !matches!(body.get(at), Some(Block::Para(_))) {
        return;
    }
    let Block::Para(next) = body.remove(at) else { return };
    let Some(Block::Para(prev)) = body.get_mut(before) else { return };
    let props = prev.runs.last().map(|r| r.props.clone()).unwrap_or_default();
    let mut tail = prev.text.clone();
    super::flow::soften_wrap_hyphen(&mut tail, &next.text, font, words);
    if tail != prev.text {
        // The hyphen, one byte, becomes a soft hyphen in the same run.
        prev.text.pop();
        if let Some(r) = prev.runs.last_mut() {
            r.len = r.len.saturating_sub(1);
        }
        prev.push_text("\u{00AD}", &props);
    } else if !prev.text.ends_with(char::is_whitespace) && !prev.text.ends_with('-') && !next.text.starts_with(char::is_whitespace) {
        prev.push_text(" ", &props);
    }
    prev.append(next);
}

/// A paragraph holding the picture `media`, scaled down to fit between the margins of `sec`, side
/// to side and top to bottom.
/// Whether picture `b` stands beside `a` on one row: upright, sharing more than half the
/// shorter one's height, and apart (not overlapping) across the page.
fn side_by_side(a: &Image, b: &Image) -> bool {
    let (ra, rb) = (a.rect, b.rect);
    let finite = ra.iter().chain(&rb).all(|v| v.is_finite());
    let apart = ra[2] <= rb[0] + 0.5 || rb[2] <= ra[0] + 0.5;
    finite && a.rotation.abs() <= UPRIGHT && b.rotation.abs() <= UPRIGHT && apart && same_line(ra, rb)
}

/// A row of cells of `widths`, each holding one of `ims` (added as `media`) centred and scaled to
/// fit.
fn picture_cells(ims: &[&Image], media: &[String], widths: &[f32], sec: &SectionProps) -> craft_wordmodel::Row {
    let cells = ims
        .iter()
        .zip(media)
        .zip(widths)
        .map(|((im, key), w)| {
            let cell_sec = SectionProps { page_w: *w, margin_left: 0.0, margin_right: 0.0, ..sec.clone() };
            let mut p = picture(key.clone(), im, &cell_sec);
            p.props.align = Some(Align::Center);
            p.props.space_after = Some(0.0);
            craft_wordmodel::Cell {
                props: CellProps { width: Some(*w), ..CellProps::default() },
                blocks: vec![craft_wordmodel::para_block(p)],
                ..Default::default()
            }
        })
        .collect();
    craft_wordmodel::Row { cells, ..Default::default() }
}

fn picture(media: String, im: &Image, sec: &SectionProps) -> Paragraph {
    let text_w = f64::from((sec.page_w - sec.margin_left - sec.margin_right).max(1.0));
    let text_h = f64::from((sec.page_h - sec.margin_top - sec.margin_bottom).max(1.0));
    let (w, h) = ((im.rect[2] - im.rect[0]).max(1.0), (im.rect[3] - im.rect[1]).max(1.0));
    let k = (text_w / w).min(text_h / h).min(1.0);
    let pic = InlineObject::Image {
        media,
        w: (w * k) as f32,
        h: (h * k) as f32,
        alt: String::new(),
        float: Float::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    let mut p = Paragraph::new();
    p.push_object(pic, &CharProps::default());
    p
}

/// The text column of `sec` on the page, as `[left, right]` in points from the page's left edge.
fn column(sec: &SectionProps) -> (f64, f64) {
    (f64::from(sec.margin_left), f64::from(sec.page_w - sec.margin_right))
}

/// Appends `text` as [`push_text`] does, but with the number `page` (standing alone, as in
/// `Page 3`) as a `PAGE` field, so the footer numbers every page (ECMA-376 Part 1 §17.16.5).
fn push_with_page_field(p: &mut Paragraph, text: &str, page: &str, props: CharProps) {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let at = text
        .match_indices(page)
        .map(|(i, _)| i)
        .find(|&i| !digit(text.get(..i).and_then(|t| t.chars().next_back())) && !digit(text.get(i + page.len()..).and_then(|t| t.chars().next())));
    let (Some(i), false) = (at, page.is_empty()) else { return push_text(p, text, props) };
    push_text(p, text.get(..i).unwrap_or_default(), props.clone());
    let field = InlineObject::Field { instr: "PAGE".into(), result: page.into(), locked: false, dirty: false, code: false, form: String::new() };
    p.push_object(field, &props);
    push_text(p, text.get(i + page.len()..).unwrap_or_default(), props);
}

/// A paragraph that takes next to no room: no space around it and a line exactly 1 pt tall
/// (`w:lineRule="exact"`, ECMA-376 Part 1 §17.3.1.33). The standard sets no least height for an
/// exact line; a point leaves no gap one sees, and the empty paragraph still holds its place.
fn exact_1pt() -> ParaProps {
    ParaProps { space_before: Some(0.0), space_after: Some(0.0), line_spacing: Some(LineSpacing::Exactly(BREAK_LINE as f32)), ..ParaProps::default() }
}

/// The height (points) of the line of an [`exact_1pt`] paragraph, as one that ends a section.
const BREAK_LINE: f64 = 1.0;

/// The pages as one flowing document: each page a section of its own size (so a page always
/// starts a new one, blank pages included), its paragraphs, tables and pictures in reading order.
/// Headings are told from the whole document's body size.
/// Its pictures are prepared for RTF ([`pictures::Budget`]); the pages (0-based) that lost one
/// come with it, their other content kept.
pub(crate) fn flow_doc(pages: &[Page], meta: &Meta) -> (Document, Vec<usize>) {
    flow_doc_with_budget(pages, meta, pictures::Budget::default())
}

fn flow_doc_with_budget(pages: &[Page], meta: &Meta, budget: pictures::Budget) -> (Document, Vec<usize>) {
    let mut b = Builder::new(pages, meta, Some(budget));
    let mut sec = pages.first().map(section).unwrap_or_default();
    for it in items(pages, &b.words) {
        if matches!(it, Item::PageBreak) {
            b.end_page(sec);
            b.page += 1;
            sec = pages.get(b.page).map(section).unwrap_or_default();
        } else {
            b.flow(it, &sec);
        }
    }
    let omitted = std::mem::take(&mut b.omitted);
    (b.finish(sec), omitted)
}

/// A header or footer part built from `only`, the running items in `band` of page `i` (0-based)
/// `source`: the part's id, and its distance from the page's top (header) or bottom (footer) edge.
///
/// A `framed` part keeps its items where the page has them, in a frame anchored to the page
/// (`w:framePr`, ECMA-376 Part 1 §17.3.1.11): a footer's text otherwise takes its height from the
/// bottom of the body's room, and pushes up body text the page sets beside or below it.
fn running_part<'a>(
    b: &mut Builder<'a>,
    i: usize,
    source: &Page,
    only: &'a Page,
    margins: Option<[f64; 4]>,
    band: Band,
    framed: bool,
) -> (u32, f64, Option<f64>) {
    let edges = only.blocks.iter().map(|x| x.rect).chain(only.images.iter().map(|x| x.rect));
    let distance = match band {
        Band::Header => source.height - edges.map(|r| r[3]).fold(f64::NEG_INFINITY, f64::max),
        Band::Footer => edges.map(|r| r[1]).fold(f64::INFINITY, f64::min),
    };
    let sec = measured_section(source, margins, None, None);
    let saved = std::mem::take(&mut b.body);
    (b.fills, b.rules, b.rule_colors, b.page_size, b.page_number) =
        (only.fills.clone(), only.rules.clone(), only.rule_colors.clone(), (source.width, source.height), Some(i.saturating_add(1).to_string()));
    (b.tables, b.used_rules) = (Vec::new(), vec![false; only.rules.len()]);
    // The page's text, body text too: a band that holds other text than the part's gives the
    // part's paragraph its colour, not its room, which the body's text on it takes.
    b.texts = source.blocks.iter().take(MAX_BAND_TEXTS).map(|x| x.rect).collect();
    // The part's paragraphs follow on from nothing: the gap from another part or the body is
    // not room this part takes.
    let prev_bottom = b.prev_bottom.take();
    // A part's lines wrap at its own margins, not at the body's text block.
    let text_edge = b.text_edge.take();
    let pieces = running::lines(items(std::slice::from_ref(only), &b.words).into_iter().filter(|it| !matches!(it, Item::PageBreak)).collect());
    b.part_lines = (band == Band::Header).then(Vec::new);
    for piece in pieces {
        match piece {
            running::Piece::Item(it) => b.flow(it, &sec),
            running::Piece::Line(stretches, lvl) => b.flow_line(stretches, lvl, &sec, false),
        }
    }
    b.flush_pictures(&sec);
    let lines = b.part_lines.take();
    b.prev_bottom = prev_bottom;
    b.text_edge = text_edge;
    b.picture_row = None;
    b.page_number = None;
    let mut blocks = std::mem::replace(&mut b.body, saved);
    // Where the part's items are on the page, for a frame: its left edge and its top.
    let frame = framed.then(|| items_box(only)).flatten().map(|r| craft_wordmodel::props::TextFrame {
        x: layout_number(r[0]) as f32,
        y: layout_number(source.height - r[3]) as f32,
        h_anchor: "page".into(),
        v_anchor: "page".into(),
        wrap: "around".into(),
        ..Default::default()
    });
    // A part's paragraphs keep together: no space after them.
    for block in &mut blocks {
        if let Block::Para(p) = block {
            p.props.space_after = Some(0.0);
            // Paragraphs with the same frame properties share one frame (§17.3.1.11).
            if let Some(f) = &frame {
                p.props.frame = Some(f.clone());
            }
        }
    }
    let height = lines.and_then(|lines| part_height(&blocks, &lines));
    let kind = if band == Band::Header { PartKind::Header } else { PartKind::Footer };
    (b.doc.add_part(kind, blocks.into_iter().map(std::sync::Arc::new).collect()), distance, height)
}

/// How tall Word sets a header part of `blocks` (points), whose paragraphs were measured to have
/// `lines` lines each: the space before each paragraph, its lines, and its borders' lines and
/// distances from the text (ECMA-376 Part 1 §17.3.1.7, §17.3.1.33, §17.3.1.42). Known only when
/// every block is a paragraph of one line set exactly; `None` for a part holding anything else,
/// whose height the export can't tell: a picture or a table, which Word sets as tall as its
/// content and its fonts make it, or a paragraph of several lines, which Word wraps by its own
/// widths, and a paragraph in a frame, which takes no room from the part's flow.
fn part_height(blocks: &[Block], lines: &[usize]) -> Option<f64> {
    if blocks.is_empty() || blocks.len() != lines.len() {
        return None;
    }
    let room = |b: &Option<Border>| b.as_ref().map_or(0.0, |b| f64::from(b.width.max(0.0) + b.space.max(0.0)));
    blocks.iter().zip(lines).try_fold(0.0, |height, (block, &count)| {
        let Block::Para(p) = block else { return None };
        let Some(LineSpacing::Exactly(line)) = p.props.line_spacing else { return None };
        if count != 1 || p.props.frame.is_some() {
            return None;
        }
        let space = |s: Option<f32>| f64::from(s.unwrap_or(0.0).max(0.0));
        let (top, bottom) = p.props.borders.as_ref().map_or((0.0, 0.0), |b| (room(&b.top), room(&b.bottom)));
        Some(height + space(p.props.space_before) + f64::from(line.max(0.0)) + top + bottom + space(p.props.space_after))
    })
}

/// The box [x0, y0, x1, y1] of `page`'s blocks and images together; `None` without any.
fn items_box(page: &Page) -> Option<[f64; 4]> {
    let boxes = page.blocks.iter().map(|x| x.rect).chain(page.images.iter().map(|x| x.rect));
    boxes.filter(|r| r.iter().all(|v| v.is_finite())).reduce(|a, r| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])])
}

/// Pages with rotated text, text that actually overlaps an image or an oversized
/// (watermark-like) text block, or text set mostly on a form's ruled rows ([`form::ruled_form`]),
/// cannot be put in paragraph flow without changing their layout. Keep those pages as editable,
/// absolutely positioned text boxes. Every other page, including one with a logo or a big title
/// that sits clear of the text, flows as paragraphs and tables.
pub(crate) fn positioned(page: &Page) -> bool {
    let islands = islands(page);
    if islands.any() {
        return positioned_alone(&without(page, &islands));
    }
    positioned_alone(page)
}

/// [`positioned`] for a page whose islands are already taken out.
fn positioned_alone(page: &Page) -> bool {
    if page.blocks.iter().any(|b| b.rotation.abs() > UPRIGHT) || form::ruled_form(page) {
        return true;
    }
    let body = body_size(std::slice::from_ref(page)).max(1.0);
    // An icon that the text wraps beside overlaps the box of the paragraph around it, but none of
    // its lines.
    let overlays = page
        .images
        .iter()
        .enumerate()
        .filter(|(k, im)| !(*k < icons::MAX_ICONS && icons::wrapped(page, im)))
        .map(|(_, im)| im)
        .map(|im| (im.rect, None))
        .chain(page.blocks.iter().enumerate().filter(|(_, b)| b.size >= 2.0 * body).map(|(i, b)| (b.rect, Some(i))));
    // Bound the pairwise test on hostile pages (many overlays times many blocks): past the
    // budget, keep the default flowing layout.
    let mut budget: usize = 1_000_000;
    for (r, own) in overlays {
        for (i, b) in page.blocks.iter().enumerate() {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            if Some(i) != own && overlaps(r, b.rect) {
                return true;
            }
        }
    }
    false
}

/// Whether two [x0, y0, x1, y1] boxes share more than a hairline (0.5 pt each way); boxes that
/// only touch, or hostile non-finite coordinates, do not count.
fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    let w = a[2].min(b[2]) - a[0].max(b[0]);
    let h = a[3].min(b[3]) - a[1].max(b[1]);
    w.is_finite() && h.is_finite() && w > 0.5 && h > 0.5
}

/// Bound every value written into a shape's position and size, including hostile PDF coordinates.
fn layout_number(n: f64) -> f64 {
    if n.is_finite() { n.clamp(-1584.0, 1584.0) } else { 0.0 }
}

/// Whether paragraph `b` goes on the line of paragraph `a`, which comes before it: each is one
/// line, upright, they share their line band ([`same_line`]) and `b` starts where `a` has ended,
/// to its right. Text set so stands on one line on the page, and it stays on one in Word, not
/// stacked a line apart. When `a` `opens` the line, it is neither a list item ([`list_label`],
/// [`number_label`]) nor a label set on its own ([`crate::flow::is_bullet`],
/// [`crate::flow::is_item_label`]): how a label and the text after it read is the lists'
/// business. Columns are flowed one after another ([`columns`]) and table cells are in their
/// tables, so neither is a paragraph here.
fn body_line(a: &[crate::layout::Run], b: &[crate::layout::Run], opens: bool) -> bool {
    let line = |runs: &[crate::layout::Run]| {
        let size = runs.iter().map(|r| r.block.size).fold(0.0, f64::max);
        let upright = runs.iter().all(|r| r.block.rotation.abs() <= UPRIGHT);
        running::runs_box(runs).filter(|r| upright && size.is_finite() && size > 0.0 && one_line(r[3] - r[1], size))
    };
    let (Some(ra), Some(rb)) = (line(a), line(b)) else { return false };
    let label = a.first().is_some_and(|r| crate::flow::is_bullet(r.block) || crate::flow::is_item_label(&r.text));
    let item = opens && (label || list_label(a).is_some() || number_label(a).is_some());
    !item && same_line(ra, rb) && ra[2] <= rb[0]
}

/// A left tab stop without a leader at `pos` points from the margin.
fn left_stop(pos: f64) -> TabStop {
    TabStop { pos: layout_number(pos) as f32, align: TabAlign::Left, leader: TabLeader::None }
}

/// The stacking order (`Float::z`, higher on top) of watermark-sized text, which is behind
/// everything, of the page's pictures, over it, and of its other text, over both.
const Z_WATERMARK: u32 = 1;
/// The page's drawing (filled boxes, then lines) lies between watermarks and pictures.
const Z_DRAWING: u32 = 1 << 19;
/// At most this many boxes and lines are drawn on one page; past them the page is reported as
/// incomplete.
const MAX_DRAWINGS: usize = 2000;
/// The thickness (points) a line drawn at the device's thinnest (`0 w`) gets.
const HAIRLINE: f64 = 0.25;
const Z_PICTURE: u32 = 1 << 20;
const Z_TEXT: u32 = 1 << 21;

/// A page that can't flow: one 1 pt paragraph anchors its text boxes and pictures, placed on the
/// page. Shapes never reserve body space, so even a page-sized watermark cannot push the text
/// after it onto another page.
fn positioned_page<'a>(b: &mut Builder<'a>, page: &'a Page) {
    let mut anchor = Paragraph::new();
    anchor.props = exact_1pt();
    let body = body_size(std::slice::from_ref(page)).max(1.0);
    // The text boxes in reading order, which a screen reader follows; the file's block order isn't
    // the reading order.
    // A line set in several styles is one box: the one-row blocks it opens with are runs of the
    // block they run on into.
    let leads = run_ons(page);
    let mut absorbed = vec![false; page.blocks.len()];
    for i in leads.iter().flatten() {
        if let Some(a) = absorbed.get_mut(*i) {
            *a = true;
        }
    }
    let parts = page.blocks.iter().enumerate().filter(|(i, _)| !absorbed.get(*i).copied().unwrap_or(false));
    let blocks = reading_order(page, parts.map(|(i, bl)| (bl.rect, bl.size, (i, bl))).collect());
    for (n, (i, bl)) in blocks.into_iter().enumerate() {
        let lead: Vec<&crate::layout::Block> = leads.get(i).into_iter().flatten().filter_map(|&k| page.blocks.get(k)).collect();
        anchor.push_object(text_float(b, page, bl, &lead, n, body), &CharProps::default());
    }
    drawing(b, page, &mut anchor);
    for (n, im) in page.images.iter().enumerate() {
        if let Some(pic) = picture_float(b, page.height, im, n, Wrap::BehindText) {
            anchor.push_object(pic, &CharProps::default());
        }
    }
    b.body.push(Block::Para(anchor));
}

/// Whether `bl` is a watermark on `page`, whose body text is `body` points: watermark-sized
/// (twice the body size), set over the page's other text, and not on a box the page fills. A
/// title set large on a coloured band is painted over the band, so it is ordinary text and
/// stays in front of it; behind the text it would vanish under the band.
fn watermark(page: &Page, bl: &crate::layout::Block, body: f64) -> bool {
    if bl.size < 2.0 * body {
        return false;
    }
    let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let shared = |a: [f64; 4], b: [f64; 4]| area([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]);
    let own = area(bl.rect);
    // The boxes `drawing` draws: white ones are not drawn, so they cover nothing.
    let drawn = page.fills.iter().filter(|f| f.rect.iter().all(|v| v.is_finite()) && !f.color.iter().all(|c| *c >= PAPER_WHITE));
    // Bound the scans on hostile pages: past the budget, a box or block is not looked at.
    let on_fill = own.is_finite() && own > 0.0 && drawn.take(MAX_DRAWINGS).any(|f| shared(bl.rect, f.rect) * 2.0 >= own);
    let over_text = page.blocks.iter().take(10_000).any(|o| !std::ptr::eq(o, bl) && overlaps(bl.rect, o.rect));
    !on_fill && over_text
}

/// The share of its width a one-line text box gets as room past its line's end, besides its
/// text size ([`text_float`]), when the substitute font's widths are not known: a text face's
/// average advance can differ from another's by about this much (a condensed face against a
/// regular one).
const BOX_SLACK: f64 = 0.25;

/// How far apart (points) the left edges of a block's rows must be for their centres or right
/// edges lining up to say how the rows are set: rows of a ragged paragraph start together.
const RAGGED_ROWS: f64 = 4.0;
/// How far apart (points, at least) centred rows' centres may be, or rows set flush right their
/// right edges.
const ROWS_LINED_UP: f64 = 4.0;

/// The alignment of upright block `bl` of `page` in its text box: of its `rows`, when they are
/// known, centred when their centres line up and their left edges don't, flush right when their
/// right edges do and their left edges are well apart; of a line, how it sits on the filled band
/// it lies on ([`geometry::align`]). `None` for left, also when nothing says otherwise.
fn box_align(page: &Page, bl: &crate::layout::Block, rows: Option<&[[f64; 4]]>) -> Option<Align> {
    if let Some(rows) = rows {
        let spread = |f: &dyn Fn(&[f64; 4]) -> f64| {
            let (lo, hi) = rows.iter().map(f).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
            hi - lo
        };
        let widest = rows.iter().map(|r| r[2] - r[0]).fold(0.0, f64::max);
        let lefts = spread(&|r| r[0]);
        if !(lefts.is_finite() && lefts > RAGGED_ROWS) {
            return None;
        }
        if spread(&|r| (r[0] + r[2]) / 2.0) <= ROWS_LINED_UP.max(widest * 0.015) {
            return Some(Align::Center);
        }
        if spread(&|r| r[2]) <= ROWS_LINED_UP && lefts > 0.2 * widest {
            return Some(Align::Right);
        }
        return None;
    }
    let band = geometry::band(&page.fills, bl.rect, (page.width, page.height))?;
    geometry::align(bl.rect, (band[0], band[2]))
}

/// How far (points) a row's box may reach past its block's and still be one of its rows.
const ROW_SLACK: f64 = 1.0;

/// The box of each row upright block `bl` was drawn in, top down, when it was drawn in several
/// and they are known: finite, inside the block's box and in order down it. Rows measured
/// somewhere else (in a space the block's box was not mapped from) say nothing about it. This
/// guard keeps a reader's wrong rows from placing a box's lines somewhere else on the page: rows
/// of blocks after a contents entry once came from the page's first lines.
fn pdf_rows(bl: &crate::layout::Block) -> Option<&[[f64; 4]]> {
    let r = bl.rect;
    let inside = |b: &[f64; 4]| {
        b.iter().all(|v| v.is_finite())
            && b[0] >= r[0] - ROW_SLACK
            && b[1] >= r[1] - ROW_SLACK
            && b[2] <= r[2] + ROW_SLACK
            && b[3] <= r[3] + ROW_SLACK
    };
    let down = bl.row_boxes.windows(2).all(|w| matches!(w, [a, b] if b[3] < a[3]));
    let known = bl.rotation.abs() <= UPRIGHT && bl.rows.len() >= 2 && bl.row_boxes.len() == bl.rows.len() && bl.row_boxes.iter().all(inside) && down;
    known.then_some(bl.row_boxes.as_slice())
}

/// How far (as a fraction of the text size) a one-row block may end before the block it runs on
/// into starts: about a word space, well short of a tab stop or a column gap.
const RUN_ON_GAP: f64 = 0.6;

/// The first row of upright block `bl`, when it is known: its own box for a block of one line.
fn known_first_row(bl: &crate::layout::Block) -> Option<[f64; 4]> {
    if bl.rotation.abs() > UPRIGHT || !bl.rect.iter().all(|v| v.is_finite()) {
        return None;
    }
    match pdf_rows(bl) {
        Some(rows) => rows.first().copied(),
        None => (bl.rows.len() <= 1 && one_line(bl.rect[3] - bl.rect[1], bl.size.max(1.0))).then_some(bl.rect),
    }
}

/// Whether upright one-row block `a` of `page` runs on into block `b` on its line: `b`'s first row
/// starts about a word space after `a` ends, on its baseline, with no rule between them (a cell's
/// edge) and in the same table cell or tagged paragraph.
fn runs_on(page: &Page, a: &crate::layout::Block, b: &crate::layout::Block) -> bool {
    let (Some(end), Some(start)) = (known_first_row(a).filter(|_| a.rows.len() <= 1), known_first_row(b)) else { return false };
    let size = a.size.min(b.size);
    let gap = start[0] - end[2];
    let different = |x: Option<u32>, y: Option<u32>| matches!((x, y), (Some(x), Some(y)) if x != y);
    // Looked at last, for the few pairs the rest lets through.
    let crossed = || {
        page.rules
            .iter()
            .take(MAX_DRAWINGS)
            .any(|r| r[2] - r[0] <= RULE_THICK && r[2] >= end[2] - 0.5 && r[0] <= start[0] + 0.5 && r[3].min(start[3]) - r[1].max(start[1]) > 0.0)
    };
    size.is_finite()
        && size > 0.0
        && a.size.max(b.size) <= size * 1.3
        && gap >= -0.3 * size
        && gap <= RUN_ON_GAP * size
        && (end[1] - start[1]).abs() <= 0.25 * size
        && a.cell == b.cell
        && !different(a.element, b.element)
        && !crossed()
}

/// For each block of `page`, the one-row blocks, left to right, that run on into it on its line
/// ([`runs_on`]): they are set as its first runs, in their own styles, in its box. A block that
/// runs on into another is in that one's list, and in no other.
fn run_ons(page: &Page) -> Vec<Vec<usize>> {
    let n = page.blocks.len();
    let mut leads = vec![Vec::new(); n];
    // Bound the pairwise test on hostile pages: past it, blocks keep boxes of their own.
    if n > 4000 {
        return leads;
    }
    // Each block's successor: the one it runs on into that starts nearest its end.
    let next: Vec<Option<usize>> = page
        .blocks
        .iter()
        .enumerate()
        .map(|(i, a)| {
            page.blocks
                .iter()
                .enumerate()
                .filter(|(k, bl)| *k != i && runs_on(page, a, bl))
                .min_by(|(_, x), (_, y)| x.rect[0].total_cmp(&y.rect[0]))
                .map(|(k, _)| k)
        })
        .collect();
    let mut has_prev = vec![false; n];
    for k in next.iter().flatten() {
        if let Some(slot) = has_prev.get_mut(*k) {
            *slot = true;
        }
    }
    // Each block joins one chain at most. A step may go a little left (a run may overlap the one
    // before it), so chains could cycle or meet: a block already walked ends the walk.
    let mut walked = vec![false; n];
    for start in (0..n).filter(|&i| !has_prev.get(i).copied().unwrap_or(true)) {
        let mut chain = vec![start];
        let mut at = start;
        if let Some(w) = walked.get_mut(start) {
            *w = true;
        }
        while let Some(Some(k)) = next.get(at).copied()
            && let Some(w) = walked.get_mut(k)
            && !*w
        {
            *w = true;
            chain.push(k);
            at = k;
        }
        if let Some((&last, lead)) = chain.split_last()
            && !lead.is_empty()
            && let Some(slot) = leads.get_mut(last)
        {
            *slot = lead.to_vec();
        }
    }
    leads
}

/// Block `bl` of `page` as a text box at its place, turned as the PDF turns it: a [`watermark`]
/// behind the page's text, other text in front, in `order` within its layer. The blocks in `lead`
/// run on into it on its first row ([`run_ons`]): the box starts where they do, with them as its
/// first runs.
fn text_float(b: &mut Builder, page: &Page, bl: &crate::layout::Block, lead: &[&crate::layout::Block], order: usize, body: f64) -> InlineObject {
    let page_height = page.height;
    let rotation = layout_number(-bl.rotation).rem_euclid(360.0);
    let (sin, cos) = rotation.to_radians().sin_cos();
    // The box holds the runs before the block on its first row too.
    let union = |a: [f64; 4], r: [f64; 4]| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])];
    let rect = lead.iter().map(|l| l.rect).fold(bl.rect, union);
    let (bw, bh) = (layout_number(rect[2] - rect[0]).max(1.0), layout_number(rect[3] - rect[1]).max(1.0));
    let h = if bl.rotation.abs() > UPRIGHT { layout_number(bl.size).max(1.0) } else { bh };
    // Recover the unrotated width from the axis-aligned box. Use the larger axis so quarter
    // turns and 45-degree watermarks do not divide by (nearly) zero.
    let w = if bl.rotation.abs() <= UPRIGHT {
        bw
    } else if cos.abs() >= sin.abs() {
        (bw - h * sin.abs()) / cos.abs()
    } else {
        (bh - h * cos.abs()) / sin.abs()
    };
    let w = layout_number(w).max(1.0);
    let (x, y) = (layout_number(rect[0] + (bw - w) / 2.0), layout_number(page_height - rect[3] + (bh - h) / 2.0));
    // A box exactly as wide as its line wraps the line's last word in Word: the PDF measures the
    // line by its glyphs, a little short of their advances, and Word may set it in a wider
    // substitute font. A line that is one line in the PDF gets room to stay one; the box grows
    // past its end, or both ends of a turned one, so the line starts where the PDF's does.
    // A block whose rows are known keeps them: each row ends in a line break, as the PDF breaks
    // it, and the box has the same room, so Word does not wrap the rows again at its own width.
    // The first row starts where the runs before it do.
    let rows: Option<Vec<[f64; 4]>> = pdf_rows(bl).map(|r| {
        let mut r = r.to_vec();
        if let Some(first) = r.first_mut() {
            *first = lead.iter().map(|l| l.rect).fold(*first, union);
        }
        r
    });
    let rows = rows.as_deref();
    let one_line = bl.rows.len() <= 1 && !bl.text.contains('\n') && (bl.rotation.abs() > UPRIGHT || one_line(bh, bl.size));
    // The room past the line's end: how much wider than the PDF Word sets the widest of its runs,
    // once each is fitted to its PDF width (`fit`), and one em more, room for a word, for the
    // rounding of Word's own line breaking. Where a substitute's widths are not
    // known, a share of the width ([`BOX_SLACK`]) stands for what can't be measured.
    let slack = if one_line || rows.is_some() {
        let props = with_font(chr(bl.size, bl.bold, bl.italic, bl.color), &bl.font);
        let own: Vec<(&str, f64, Option<fit::Natural>)> = match rows {
            Some(_) => bl.rows.iter().zip(&bl.row_boxes).enumerate().map(|(k, (r, b))| (r.text.as_str(), b[2] - b[0], row_natural(bl, k))).collect(),
            None => vec![(bl.text.as_str(), bl.rect[2] - bl.rect[0], one_row_natural(bl))],
        };
        let over = own.iter().map(|(t, pw, n)| fit::overflow(&props, t.trim_end(), t, *pw, *n)).collect::<Option<Vec<f64>>>();
        let measured = (bl.rotation.abs() <= UPRIGHT && lead.is_empty()).then_some(over).flatten().filter(|v| !v.is_empty());
        let past = measured.map_or(BOX_SLACK * w, |v| v.into_iter().fold(0.0, f64::max));
        layout_number(past + bl.size.max(0.0))
    } else {
        0.0
    };
    // The line keeps its alignment: a box grows past the end its text runs to, so a centred
    // title stays centred on its band and a line set flush right stays flush with its edge.
    let align = if bl.rotation.abs() > UPRIGHT { Some(Align::Center) } else { box_align(page, bl, rows) };
    let x = match align {
        Some(Align::Center) => x - slack / 2.0,
        Some(Align::Right) => x - slack,
        _ => x,
    };
    let w = w + slack;
    let mut p = Paragraph::new();
    p.props = ParaProps { space_before: Some(0.0), space_after: Some(0.0), ..ParaProps::default() };
    if slack > 0.0 {
        p.props.align = align;
    }
    let mut y = y;
    let text: Vec<(String, Option<Measured>)> = match rows {
        Some(boxes) => {
            // The rows exactly as far apart as the PDF sets them, not at the pitch Word gives
            // the font it sets them in. Word puts an exact line's room beyond the font's height
            // above its text, so the box starts that much higher and the first row stays on its
            // baseline.
            if let (Some(top), Some(last)) = (boxes.first(), boxes.last()) {
                let pitch = (top[3] - last[3]) / boxes.len().saturating_sub(1).max(1) as f64;
                let size = bl.size.max(1.0);
                if pitch.is_finite() && (MIN_PITCH * size..=MAX_PITCH * size).contains(&pitch) {
                    p.props.line_spacing = Some(LineSpacing::Exactly(layout_number(pitch) as f32));
                    y = layout_number(y - (pitch - (top[3] - top[1])));
                }
            }
            // Where the rows start: the first may start further in (it follows text set before it
            // on its line, a bold label), the others where the box does.
            let left = boxes.iter().skip(1).map(|r| r[0]).fold(f64::INFINITY, f64::min);
            let first = boxes.first().map_or(left, |r| r[0]);
            if p.props.align.is_none() {
                if left - rect[0] > MIN_INDENT {
                    p.props.indent_left = Some(layout_number(left - rect[0]) as f32);
                }
                if (first - left).abs() > MIN_INDENT {
                    p.props.indent_first = Some(layout_number(first - left) as f32);
                }
            }
            // Each row is its own run, which keeps the width the PDF sets it in.
            bl.rows
                .iter()
                .zip(&bl.row_boxes)
                .enumerate()
                .map(|(k, (r, b))| (r.text.trim_end().to_string(), Some((r.text.as_str(), b[2] - b[0], row_natural(bl, k)))))
                .collect()
        }
        // A line that is one line in the PDF keeps its width too.
        None => {
            vec![(
                bl.text.clone(),
                (one_line && bl.rotation.abs() <= UPRIGHT).then(|| (bl.text.as_str(), bl.rect[2] - bl.rect[0], one_row_natural(bl))),
            )]
        }
    };
    for (k, run) in lead.iter().enumerate() {
        let next = lead.get(k + 1).copied().unwrap_or(bl);
        let mut text = run.text.clone();
        // The word space between two runs, when the source had one or the page shows a gap.
        if !text.ends_with(char::is_whitespace)
            && !next.text.starts_with(char::is_whitespace)
            && (run.space_around[1]
                || next.space_around[0]
                || known_first_row(next).map_or(next.rect[0], |r| r[0]) - run.rect[2] > WORD_GAP * run.size.min(next.size))
        {
            text.push(' ');
        }
        let props = with_font(chr(run.size, run.bold, run.italic, run.color), &run.font);
        let props = match known_first_row(run) {
            Some(r) if run.rows.len() <= 1 => fit::fit(props, &run.text, &run.text, r[2] - r[0], one_row_natural(run)),
            _ => props,
        };
        push_text(&mut p, &text, props);
    }
    let props = with_font(chr(bl.size, bl.bold, bl.italic, bl.color), &bl.font);
    let last = text.len().saturating_sub(1);
    for (k, (row, width)) in text.iter().enumerate() {
        let props = width.map_or_else(|| props.clone(), |(measured, w, natural)| fit::fit(props.clone(), row, measured, w, natural));
        push_text(&mut p, row, props);
        if k < last {
            push_text(&mut p, "\n", CharProps::default());
        }
    }
    let story = b.doc.add_part(PartKind::TextBox, vec![craft_wordmodel::para_block(p)]);
    if let Some(part) = b.doc.parts.get_mut(&story) {
        // No inset, and the box grows to fit its text.
        part.body.inset = Some([0; 4]);
        part.body.auto_fit = true;
    }
    // Each layer keeps to its range, however many blocks a hostile page has.
    let order = u32::try_from(order).unwrap_or(u32::MAX).min(Z_PICTURE - Z_WATERMARK - 1);
    let watermark = watermark(page, bl, body);
    let float = Float {
        wrap: if watermark { Wrap::BehindText } else { Wrap::InFrontOfText },
        h_rel: Anchor::Page,
        v_rel: Anchor::Page,
        x: x as f32,
        y: y as f32,
        rot: rotation as f32,
        z: if watermark { Z_WATERMARK } else { Z_TEXT }.saturating_add(order),
        ..Float::default()
    };
    InlineObject::Shape {
        kind: ShapeKind::TextBox,
        w: w as f32,
        h: h as f32,
        fill: None,
        stroke: None,
        stroke_width: 0.0,
        float,
        story: Some(story),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// Picture `im` at its place on a page `page_height` tall, wrapped as `wrap`, `n`th of the
/// page's pictures; `None` when it can't be embedded.
fn picture_float<'a>(b: &mut Builder<'a>, page_height: f64, im: &'a Image, n: usize, wrap: Wrap) -> Option<InlineObject> {
    let media = b.add_media(im)?;
    let (w, h) = (layout_number(im.size[0]).max(1.0), layout_number(im.size[1]).max(1.0));
    let (x, y) = (layout_number((im.rect[0] + im.rect[2] - w) / 2.0), layout_number(page_height - (im.rect[1] + im.rect[3] + h) / 2.0));
    let rotation = layout_number(-im.rotation).rem_euclid(360.0);
    let order = u32::try_from(n).unwrap_or(0).min(Z_TEXT - Z_PICTURE - 1);
    let float = Float {
        wrap,
        h_rel: Anchor::Page,
        v_rel: Anchor::Page,
        x: x as f32,
        y: y as f32,
        rot: rotation as f32,
        z: Z_PICTURE + order,
        ..Float::default()
    };
    Some(InlineObject::Image { media, w: w as f32, h: h as f32, alt: String::new(), float, crop: [0.0; 4], fx: Default::default(), ole: None })
}

/// What a flowing page draws in place instead of flowing, by index into its blocks and
/// pictures: a margin stamp (turned text beside the body text, an arXiv identifier), a picture
/// with the text set on it (a figure's labels), which keep together, and a figure the page draws
/// with boxes and lines (`regions`), with its labels.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Islands {
    pub(crate) blocks: Vec<bool>,
    pub(crate) images: Vec<bool>,
    pub(crate) regions: Vec<[f64; 4]>,
}

impl Islands {
    fn any(&self) -> bool {
        self.blocks.iter().chain(&self.images).any(|x| *x) || !self.regions.is_empty()
    }

    /// Whether `r` lies in one of the drawn figures.
    fn in_region(&self, r: &[f64; 4]) -> bool {
        self.regions.iter().any(|g| r[0] >= g[0] - 0.5 && r[1] >= g[1] - 0.5 && r[2] <= g[2] + 0.5 && r[3] <= g[3] + 0.5)
    }
}

/// Parts of a drawing this close (points) belong to one figure.
const FIGURE_LINK: f64 = 6.0;
/// A drawn figure has at least this many boxes and lines, one of them a filled box.
const MIN_FIGURE_PARTS: usize = 4;
/// A figure's label is at most this many characters, and this many lines of its size tall.
const MAX_LABEL_CHARS: usize = 80;
const MAX_LABEL_LINES: f64 = 3.5;

/// A figure a page draws ([`drawn_figures`]).
struct Figure {
    /// Its box on the page.
    rect: [f64; 4],
    /// The blocks it holds, its labels.
    labels: Vec<usize>,
    /// Curves or slanted lines are among its parts, which Word's boxes and lines can't draw: the
    /// figure is pictured whole ([`drawn_path_figures`]).
    curved: bool,
}

/// The figures `page` draws: clusters of its filled boxes, rules and other painted paths
/// (curves, slanted lines; parts within [`FIGURE_LINK`] of each other), with at least
/// [`MIN_FIGURE_PARTS`] parts and a coloured box or a path among them, holding two or more labels
/// and nothing but labels (short upright text), no table, and less than [`MAX_FIGURE`] of the
/// page. A figure with paths in it (a chart) takes in the labels set around its drawing
/// ([`with_labels`]). Pages with more parts than [`MAX_DRAWINGS`] have none.
fn drawn_figures(page: &Page) -> Vec<Figure> {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    let area = |r: &[f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let page_area = page.width * page.height;
    // A white fill or path is paper, not a part.
    let paper = |c: &[f64; 3]| c.iter().all(|v| *v >= PAPER_WHITE);
    // (box, is a coloured fill or a path, is a path)
    let parts: Vec<([f64; 4], bool, bool)> = page
        .fills
        .iter()
        .filter(|f| finite(&f.rect) && !paper(&f.color) && area(&f.rect) < MAX_FIGURE * page_area)
        .map(|f| (f.rect, true, false))
        .chain(page.rules.iter().filter(|r| finite(r)).map(|r| (*r, false, false)))
        .chain(
            page.paths
                .iter()
                .filter(|p| finite(&p.rect) && !p.color.as_ref().is_some_and(paper) && area(&p.rect) < MAX_FIGURE * page_area)
                .map(|p| (p.rect, true, true)),
        )
        .collect();
    if parts.len() < MIN_FIGURE_PARTS || parts.len() > MAX_DRAWINGS {
        return Vec::new();
    }
    // Clusters by union-find over parts that come within the link distance.
    let mut root: Vec<usize> = (0..parts.len()).collect();
    fn find(root: &mut [usize], mut i: usize) -> usize {
        while let Some(&r) = root.get(i) {
            if r == i {
                break;
            }
            let up = root.get(r).copied().unwrap_or(r);
            if let Some(slot) = root.get_mut(i) {
                *slot = up;
            }
            i = r;
        }
        i
    }
    let near = |a: &[f64; 4], b: &[f64; 4]| {
        a[0] - FIGURE_LINK <= b[2] && b[0] - FIGURE_LINK <= a[2] && a[1] - FIGURE_LINK <= b[3] && b[1] - FIGURE_LINK <= a[3]
    };
    for i in 0..parts.len() {
        for j in i + 1..parts.len() {
            if let (Some(a), Some(b)) = (parts.get(i), parts.get(j))
                && near(&a.0, &b.0)
            {
                let (ri, rj) = (find(&mut root, i), find(&mut root, j));
                if let Some(slot) = root.get_mut(ri) {
                    *slot = rj;
                }
            }
        }
    }
    let mut clusters: std::collections::BTreeMap<usize, ([f64; 4], usize, bool, bool)> = std::collections::BTreeMap::new();
    for i in 0..parts.len() {
        let Some(&(r, fill, path)) = parts.get(i) else { continue };
        let k = find(&mut root, i);
        let e = clusters.entry(k).or_insert((r, 0, false, false));
        e.0 = [e.0[0].min(r[0]), e.0[1].min(r[1]), e.0[2].max(r[2]), e.0[3].max(r[3])];
        e.1 += 1;
        e.2 |= fill;
        e.3 |= path;
    }
    let mut tables: Option<Vec<[f64; 4]>> = None;
    let mut out = Vec::new();
    let mut budget = PAIR_BUDGET;
    let mut chart: Option<Vec<bool>> = None;
    for (drawing, count, filled, curved) in clusters.into_values() {
        if count < MIN_FIGURE_PARTS || !filled || area(&drawing) > MAX_FIGURE * page_area {
            continue;
        }
        if curved && chart.is_none() {
            // Which blocks are labels: each block against each other.
            budget = budget.saturating_sub(page.blocks.len().saturating_mul(page.blocks.len()));
            chart = Some(if budget > 0 { chart_labels(page) } else { Vec::new() });
        }
        let labels = chart.as_deref().unwrap_or_default();
        let bbox = if curved { with_labels(page, drawing, labels, &mut budget) } else { Some(drawing) };
        let Some(bbox) = bbox.filter(|b| area(b) <= MAX_FIGURE * page_area) else { continue };
        let inside: Vec<usize> = page
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                finite(&b.rect)
                    && b.rect[0] >= bbox[0] - 2.0
                    && b.rect[2] <= bbox[2] + 2.0
                    && b.rect[1] >= bbox[1] - 2.0
                    && b.rect[3] <= bbox[3] + 2.0
            })
            .map(|(i, _)| i)
            .collect();
        let label = |i: usize, b: &crate::layout::Block| if curved { labels.get(i).copied().unwrap_or(false) } else { is_label(b) };
        if inside.len() < 2 || inside.iter().any(|&i| page.blocks.get(i).is_some_and(|b| !label(i, b))) {
            continue;
        }
        // A chart pictured whole would take the text it reaches into: none may.
        if curved && page.blocks.iter().enumerate().any(|(i, b)| !inside.contains(&i) && overlaps(b.rect, bbox)) {
            continue;
        }
        if curved {
            // A chart's labels stand in rows and columns around it, which the page's tables
            // could take for one: only its own labels tell.
            let labels: Vec<crate::layout::Block> = inside.iter().filter_map(|&i| page.blocks.get(i).cloned()).collect();
            if tabled(page, bbox, &labels) {
                continue;
            }
        } else {
            // A table drawn with shaded cells is a table, not a figure.
            let tables = tables.get_or_insert_with(|| crate::layout::tables(&page.blocks, &page.rules).0.into_iter().map(|t| t.rect).collect());
            if tables.iter().any(|t| overlaps(*t, bbox)) {
                continue;
            }
        }
        // Its box holds its labels whole.
        let rect = inside
            .iter()
            .filter_map(|&i| page.blocks.get(i))
            .fold(bbox, |r, b| [r[0].min(b.rect[0]), r[1].min(b.rect[1]), r[2].max(b.rect[2]), r[3].max(b.rect[3])]);
        out.push(Figure { rect: if curved { rect } else { bbox }, labels: inside, curved });
    }
    out
}

/// How many pairs of a page's items the figure and island tests compare at most: past it there
/// are no more figures or labels, so a hostile page stays bounded.
const PAIR_BUDGET: usize = 1_000_000;

/// Whether `b` reads as a chart's label: short upright text ([`MAX_LABEL_CHARS`]). A chart sets
/// its labels in narrow measures beside its slices and lines, so how many lines one takes says
/// little; its length tells it from a paragraph.
fn is_chart_label(b: &crate::layout::Block) -> bool {
    b.rotation.abs() <= UPRIGHT && b.rect.iter().all(|v| v.is_finite()) && b.text.chars().count() <= MAX_LABEL_CHARS
}

/// The box of a chart's `drawing` with the labels set around it ([`chart_labels`]): those level
/// with the drawing, or above or below it, no farther from it than it is wide, or tall, with no
/// other text between them and it (a label belongs to the drawing it is next to; farther, it is
/// the text around it); then, in turn, the labels that go with one taken ([`goes_with`]: a
/// chart's heading over its labels, a note's mark beside one). `labels` are the page's chart
/// labels. `None` past the `budget` of pairs compared.
fn with_labels(page: &Page, drawing: [f64; 4], labels: &[bool], budget: &mut usize) -> Option<[f64; 4]> {
    let d = drawing;
    let (w, h) = (d[2] - d[0], d[3] - d[1]);
    let label = |k: usize| labels.get(k).copied().unwrap_or(false);
    // Whether the label `r` is next to the drawing: the space between them, and how far that is.
    let next_to = |r: [f64; 4]| {
        let level = r[1] < d[3] && d[1] < r[3];
        let over = r[0] < d[2] && d[0] < r[2];
        let (between, gap, reach) = if over {
            let (lo, hi) = if r[1] >= d[3] {
                (d[3], r[1])
            } else if r[3] <= d[1] {
                (r[3], d[1])
            } else {
                (0.0, 0.0)
            };
            ([r[0].max(d[0]), lo, r[2].min(d[2]), hi], hi - lo, h)
        } else if level {
            let (lo, hi) = if r[0] >= d[2] { (d[2], r[0]) } else { (r[2], d[0]) };
            ([lo, r[1].max(d[1]), hi, r[3].min(d[3])], hi - lo, w)
        } else {
            return false;
        };
        gap <= reach && !page.blocks.iter().enumerate().any(|(o, b)| !label(o) && overlaps(b.rect, between))
    };
    *budget = budget.checked_sub(page.blocks.len().saturating_mul(page.blocks.len()))?;
    let mut joined: Vec<bool> = page.blocks.iter().enumerate().map(|(k, b)| label(k) && next_to(b.rect)).collect();
    // Each pass takes in at least one more label, or ends.
    loop {
        let count = joined.iter().filter(|j| **j).count();
        *budget = budget.checked_sub(page.blocks.len().saturating_mul(count))?;
        let next: Vec<usize> = (0..page.blocks.len())
            .filter(|&k| {
                !joined.get(k).copied().unwrap_or(true)
                    && label(k)
                    && page.blocks.get(k).is_some_and(|b| page.blocks.iter().zip(&joined).any(|(o, j)| *j && goes_with(o, b)))
            })
            .collect();
        if next.is_empty() {
            break;
        }
        for k in next {
            if let Some(slot) = joined.get_mut(k) {
                *slot = true;
            }
        }
    }
    let taken = page.blocks.iter().zip(&joined).filter(|(_, j)| **j).map(|(b, _)| b.rect);
    Some(taken.fold(d, |o, r| [o[0].min(r[0]), o[1].min(r[1]), o[2].max(r[2]), o[3].max(r[3])]))
}

/// Whether the labels `a` and `b` go together: one over the other with no room for a line of
/// their text between them ([`crate::typo::ONE_LINE`] of the larger size), or within
/// [`FIGURE_LINK`] of each other.
fn goes_with(a: &crate::layout::Block, b: &crate::layout::Block) -> bool {
    let (r, q) = (a.rect, b.rect);
    let near = r[0] - FIGURE_LINK <= q[2] && q[0] - FIGURE_LINK <= r[2] && r[1] - FIGURE_LINK <= q[3] && q[1] - FIGURE_LINK <= r[3];
    let over = r[0] < q[2] && q[0] < r[2];
    let gap = (q[1] - r[3]).max(r[1] - q[3]);
    near || (over && gap <= crate::typo::ONE_LINE * a.size.max(b.size))
}

/// Which of `page`'s blocks read as a chart's labels: short upright text ([`is_chart_label`]) that
/// no other text goes on from on its line (a run-in heading is its paragraph's first words), by
/// the rule a line's runs continue one another ([`crate::layout::continues`]): a gap is read
/// against the text's size, as a word space is, not as a distance between parts of a drawing.
fn chart_labels(page: &Page) -> Vec<bool> {
    let runs_on = |a: &crate::layout::Block, b: &crate::layout::Block| crate::layout::continues(a, b) || crate::layout::continues(b, a);
    page.blocks.iter().map(|b| is_chart_label(b) && !page.blocks.iter().any(|o| !is_chart_label(o) && runs_on(b, o))).collect()
}

/// The regions of `page`'s figures drawn with curves or slanted lines among their parts (pie and
/// line charts, diagrams with arcs; [`drawn_figures`]), which Word can't draw with its boxes and
/// lines: each holds the drawing and its labels. A writer pictures each region without its text
/// and adds the picture to `page.images` there, before the pictures the page draws in it, and
/// leaves out the page's boxes, lines and paths inside it; Word then keeps the picture in place
/// with its labels as text boxes on it, as it does any picture with text on it.
pub fn drawn_path_figures(page: &Page) -> Vec<[f64; 4]> {
    drawn_figures(page).into_iter().filter(|f| f.curved).map(|f| f.rect).collect()
}

/// A figure pictured from a group of artwork ([`drawn_figure_at`]) is at least this wide and tall
/// (points); smaller ones are icons set in the text (a "tip" sign), which keep flowing with it.
const MIN_FIGURE_SIDE: f64 = 54.0;

/// Whether `b` reads as a figure's label: short upright text, a few lines of its size tall.
fn is_label(b: &crate::layout::Block) -> bool {
    b.rotation.abs() <= UPRIGHT && b.text.chars().count() <= MAX_LABEL_CHARS && b.rect[3] - b.rect[1] <= MAX_LABEL_LINES * b.size.max(1.0)
}

/// Whether `region` of `page`, a group of artwork it places (a form XObject, drawn with curves
/// as easily as with boxes), is a figure Word keeps as a picture of its drawing with its labels
/// as text boxes on it: at least [`MIN_FIGURE_SIDE`] each way and less than [`MAX_FIGURE`] of the
/// page, holding two or more labels and no other text (every block mostly inside it is a label),
/// not mostly one picture of the page's own (that picture keeps its labels already), and no
/// table: none the page rules, and the labels not mostly a grid of figures. A writer then
/// pictures the region without its text and adds the picture to `page.images` at `region`,
/// before the pictures the page draws in it (which stay as they are, on top), and leaves out the
/// page's boxes and lines inside it.
pub fn drawn_figure_at(page: &Page, region: [f64; 4]) -> bool {
    let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let small = region[2] - region[0] < MIN_FIGURE_SIDE || region[3] - region[1] < MIN_FIGURE_SIDE;
    if !region.iter().all(|v| v.is_finite()) || small || area(region) >= MAX_FIGURE * page.width * page.height {
        return false;
    }
    // How much of `r` lies in the region, and what share of `r` that is.
    let covered = |r: [f64; 4]| area([r[0].max(region[0]), r[1].max(region[1]), r[2].min(region[2]), r[3].min(region[3])]);
    let share = |r: [f64; 4]| if area(r) > 0.0 { covered(r) / area(r) } else { 0.0 };
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    // The figure is a picture already. Smaller pictures inside it are parts of its drawing.
    if page.images.iter().any(|im| finite(&im.rect) && covered(im.rect) >= ON_PICTURE * area(region)) {
        return false;
    }
    let inside: Vec<usize> =
        (0..page.blocks.len()).filter(|&i| page.blocks.get(i).is_some_and(|b| finite(&b.rect) && share(b.rect) >= ON_PICTURE)).collect();
    if inside.len() < 2 || inside.iter().any(|&i| page.blocks.get(i).is_some_and(|b| !is_label(b))) {
        return false;
    }
    let labels: Vec<crate::layout::Block> = inside.iter().filter_map(|&i| page.blocks.get(i).cloned()).collect();
    !tabled(page, region, &labels)
}

/// Whether `labels`, the text in `region` of `page`, are a table rather than a figure's: a table
/// drawn with ruled lines is a table, and so is a grid of figures (an excerpt of a tax table).
/// Labels set out in rows and columns without either (the boxes of a flow chart in a grid, the
/// labels around a chart) are still a figure's.
fn tabled(page: &Page, region: [f64; 4], labels: &[crate::layout::Block]) -> bool {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    // Rules are lines with no thickness: those that touch the region.
    let touches = |r: &[f64; 4]| r[0] <= region[2] && region[0] <= r[2] && r[1] <= region[3] && region[1] <= r[3];
    let rules: Vec<[f64; 4]> = page.rules.iter().filter(|r| finite(r) && touches(r)).copied().collect();
    let (tables, taken) = crate::layout::tables(labels, &rules);
    let numeric = |b: &crate::layout::Block| {
        let t = b.text.trim();
        t.chars().any(|c| c.is_ascii_digit()) && t.chars().all(|c| c.is_ascii_digit() || " ,.$%+-\u{2212}()".contains(c))
    };
    let cells: Vec<&crate::layout::Block> = labels.iter().zip(&taken).filter(|(_, t)| **t).map(|(b, _)| b).collect();
    let figures = cells.iter().filter(|b| numeric(b)).count();
    let grid_of_figures = cells.len() * 2 > labels.len() && figures * 2 > cells.len();
    grid_of_figures || tables.iter().any(|t| t.ruled.is_some())
}

/// A label lies on a picture when at least this share of its box does.
const ON_PICTURE: f64 = 0.5;
/// A picture with text on it is a figure up to this share of the page; larger, the page stays
/// positioned.
const MAX_FIGURE: f64 = 0.5;

/// The [`Islands`] of `page`: turned blocks wholly outside the horizontal span of its upright
/// text, and each picture that has upright text lying on it ([`ON_PICTURE`]), with that text.
/// The pairwise test is bounded; past the budget there are no more labels.
pub(crate) fn islands(page: &Page) -> Islands {
    let mut out = Islands { blocks: vec![false; page.blocks.len()], images: vec![false; page.images.len()], regions: Vec::new() };
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    let upright = |b: &crate::layout::Block| b.rotation.abs() <= UPRIGHT && finite(&b.rect);
    let span = page
        .blocks
        .iter()
        .filter(|b| upright(b))
        .fold(None, |acc: Option<[f64; 2]>, b| Some(acc.map_or([b.rect[0], b.rect[2]], |[l, r]| [l.min(b.rect[0]), r.max(b.rect[2])])));
    if let Some([left, right]) = span {
        for (i, b) in page.blocks.iter().enumerate() {
            if b.rotation.abs() > UPRIGHT
                && finite(&b.rect)
                && (b.rect[2] <= left + 0.5 || b.rect[0] >= right - 0.5)
                && let Some(slot) = out.blocks.get_mut(i)
            {
                *slot = true;
            }
        }
    }
    // Figures with paths are pictured before the page reaches Word ([`drawn_path_figures`]); one
    // that wasn't keeps flowing, as Word could draw only some of it.
    for Figure { rect: region, labels, .. } in drawn_figures(page).into_iter().filter(|f| !f.curved) {
        for i in labels {
            if let Some(slot) = out.blocks.get_mut(i) {
                *slot = true;
            }
        }
        out.regions.push(region);
    }
    let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    let mut budget: usize = PAIR_BUDGET;
    for (k, im) in page.images.iter().enumerate() {
        // A picture covering much of the page (a scan under its text) is the page, not a figure.
        if !finite(&im.rect) || im.rotation.abs() > UPRIGHT || area(im.rect) > MAX_FIGURE * page.width * page.height {
            continue;
        }
        for (i, b) in page.blocks.iter().enumerate() {
            if budget == 0 {
                return out;
            }
            budget -= 1;
            let r = b.rect;
            let shared = [r[0].max(im.rect[0]), r[1].max(im.rect[1]), r[2].min(im.rect[2]), r[3].min(im.rect[3])];
            if upright(b) && overlaps(im.rect, r) && area(shared) >= ON_PICTURE * area(r) {
                if let Some(slot) = out.blocks.get_mut(i) {
                    *slot = true;
                }
                if let Some(slot) = out.images.get_mut(k) {
                    *slot = true;
                }
            }
        }
    }
    // A picture lying on a figure's picture (a part of the drawing pictured on its own) keeps
    // its place with it.
    let figures: Vec<[f64; 4]> = page.images.iter().zip(&out.images).filter(|(_, on)| **on).map(|(im, _)| im.rect).collect();
    for (k, im) in page.images.iter().enumerate() {
        if budget < figures.len() {
            return out;
        }
        budget -= figures.len();
        let r = im.rect;
        let on_figure = |f: &[f64; 4]| {
            *f != r && area([r[0].max(f[0]), r[1].max(f[1]), r[2].min(f[2]), r[3].min(f[3])]) >= ON_PICTURE * area(r) && area(r) < area(*f)
        };
        if finite(&r)
            && area(r) > 0.0
            && figures.iter().any(on_figure)
            && let Some(slot) = out.images.get_mut(k)
        {
            *slot = true;
        }
    }
    out
}

/// `page` without its `islands`: what flows.
pub(crate) fn without(page: &Page, islands: &Islands) -> Page {
    let keep = |set: &[bool], i: usize| !set.get(i).copied().unwrap_or(false);
    // A drawn figure's boxes and lines go with it.
    let drawn = |k: usize| page.rules.get(k).is_some_and(|r| islands.in_region(r));
    let kept_rules = || (0..page.rules.len()).filter(|k| !drawn(*k));
    Page {
        blocks: page.blocks.iter().enumerate().filter(|(i, _)| keep(&islands.blocks, *i)).map(|(_, b)| b.clone()).collect(),
        images: page.images.iter().enumerate().filter(|(i, _)| keep(&islands.images, *i)).map(|(_, im)| im.clone()).collect(),
        rules: kept_rules().filter_map(|k| page.rules.get(k).copied()).collect(),
        rule_colors: kept_rules().map(|k| page.rule_colors.get(k).copied().flatten()).collect(),
        rule_widths: kept_rules().map(|k| page.rule_widths.get(k).copied().unwrap_or(f64::NAN)).collect(),
        fills: page.fills.iter().filter(|f| !islands.in_region(&f.rect)).cloned().collect(),
        ..page.clone()
    }
}

/// `page` with only what it draws in `region`: its boxes and lines there.
fn drawn_in(page: &Page, region: [f64; 4]) -> Page {
    let islands = Islands { regions: vec![region], ..Islands::default() };
    let inside = |k: &usize| page.rules.get(*k).is_some_and(|r| islands.in_region(r));
    Page {
        blocks: Vec::new(),
        images: Vec::new(),
        rules: (0..page.rules.len()).filter(inside).filter_map(|k| page.rules.get(k).copied()).collect(),
        rule_colors: (0..page.rules.len()).filter(inside).map(|k| page.rule_colors.get(k).copied().flatten()).collect(),
        rule_widths: (0..page.rules.len()).filter(inside).map(|k| page.rule_widths.get(k).copied().unwrap_or(f64::NAN)).collect(),
        fills: page.fills.iter().filter(|f| islands.in_region(&f.rect)).cloned().collect(),
        ..page.clone()
    }
}

/// Writes the `islands` of `page` (its body, as the running items split it) as floats at their
/// places, on a paragraph of their own: each picture with text kept above and below it, its
/// labels and the stamps as text boxes in front. Pictures are embedded from `source`, the page
/// as read, where they are the same picture at the same place.
fn island_floats<'a>(b: &mut Builder<'a>, page: &Page, source: &'a Page, islands: &Islands) {
    if !islands.any() {
        return;
    }
    let mut anchor = Paragraph::new();
    anchor.props = exact_1pt();
    let body = body_size(std::slice::from_ref(page)).max(1.0);
    for (n, im) in page.images.iter().enumerate().filter(|(k, _)| islands.images.get(*k).copied().unwrap_or(false)) {
        let same = source.images.iter().find(|s| s.rect == im.rect && std::sync::Arc::ptr_eq(&s.bytes, &im.bytes));
        if let Some(src) = same
            && let Some(pic) = picture_float(b, page.height, src, n, Wrap::TopAndBottom)
        {
            anchor.push_object(pic, &CharProps::default());
        }
    }
    for &region in &islands.regions {
        // The figure's drawing in place, and an empty frame over it that the text keeps above
        // and below, as it does a picture.
        drawing(b, &drawn_in(page, region), &mut anchor);
        let (w, h) = (layout_number(region[2] - region[0]).max(1.0), layout_number(region[3] - region[1]).max(1.0));
        let float = Float {
            wrap: Wrap::TopAndBottom,
            h_rel: Anchor::Page,
            v_rel: Anchor::Page,
            x: layout_number(region[0]) as f32,
            y: layout_number(page.height - region[3]) as f32,
            z: Z_DRAWING,
            ..Float::default()
        };
        let frame = InlineObject::Shape {
            kind: ShapeKind::Rectangle,
            w: w as f32,
            h: h as f32,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float,
            story: None,
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        };
        anchor.push_object(frame, &CharProps::default());
    }
    for (i, bl) in page.blocks.iter().enumerate().filter(|(i, _)| islands.blocks.get(*i).copied().unwrap_or(false)) {
        anchor.push_object(text_float(b, page, bl, &[], i, body), &CharProps::default());
    }
    b.body.push(Block::Para(anchor));
}

/// A line of the page to draw: its box (y up), colour and thickness.
type Line = ([f64; 4], Option<[f64; 3]>, f64);

/// The page's rules as lines to draw, each run of touching pieces on one line, in one colour and
/// thickness, joined into one: a box's edge stroked in pieces is one line. Non-finite boxes are
/// left out.
fn joined_lines(page: &Page) -> Vec<Line> {
    let mut lines: Vec<Line> = page
        .rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.iter().all(|v| v.is_finite()))
        .map(|(k, r)| (*r, page.rule_colors.get(k).copied().flatten(), page.rule_widths.get(k).copied().filter(|w| w.is_finite()).unwrap_or(0.75)))
        .collect();
    let horizontal = |r: &[f64; 4]| r[2] - r[0] >= r[3] - r[1];
    // Horizontal lines by height then left edge, vertical ones by position then bottom.
    let key = |l: &Line| {
        let r = l.0;
        if horizontal(&r) { (0u8, (r[1] + r[3]) / 2.0, r[0]) } else { (1u8, (r[0] + r[2]) / 2.0, r[1]) }
    };
    lines.sort_by(|a, b| {
        let (ka, kb) = (key(a), key(b));
        ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1)).then(ka.2.total_cmp(&kb.2))
    });
    let mut out: Vec<Line> = Vec::with_capacity(lines.len());
    for l in lines {
        if let Some(last) = out.last_mut() {
            let (kl, kn) = (key(last), key(&l));
            let same = kl.0 == kn.0 && (kl.1 - kn.1).abs() <= 0.1 && last.1 == l.1 && (last.2 - l.2).abs() <= 0.01;
            let (end, start) = if kn.0 == 0 { (last.0[2], l.0[0]) } else { (last.0[3], l.0[1]) };
            if same && start <= end + 0.5 {
                let r = &mut last.0;
                *r = [r[0].min(l.0[0]), r[1].min(l.0[1]), r[2].max(l.0[2]), r[3].max(l.0[3])];
                continue;
            }
        }
        out.push(l);
    }
    out
}

/// The page of `split` with only its horizontal rules that cross a gutter between its columns
/// (a rule under the page's heading, over the columns), on the page, between the bands above and below the
/// columns and out of reach of their paragraphs, which take such a rule as a border. Neither
/// column's paragraph takes one (`Builder::rule_border`): as a border it would push that column's
/// text down.
fn gutter_rules(split: &columns::Split) -> Page {
    let Some(page) = split.columns.first() else {
        return Page::default();
    };
    // How far from a band's text a rule is that text's border: its reach, at the band's largest size.
    let reach = |band: &Page| 1.5 * band.blocks.iter().map(|b| b.size).filter(|s| s.is_finite()).fold(1.0, f64::max) + 1.0;
    let bottom_of_top =
        split.top.blocks.iter().map(|b| b.rect[1]).chain(split.top.images.iter().map(|i| i.rect[1])).filter(|y| y.is_finite()).reduce(f64::min);
    let top_of_bottom =
        split.bottom.blocks.iter().map(|b| b.rect[3]).chain(split.bottom.images.iter().map(|i| i.rect[3])).filter(|y| y.is_finite()).reduce(f64::max);
    let crosses = |r: &[f64; 4]| {
        r.iter().all(|v| v.is_finite())
            && (0.0..=3.0).contains(&(r[3] - r[1]))
            && r[1] >= 0.0
            && r[3] <= page.height
            && split.gutters.iter().any(|g| r[0] < g[0] && r[2] > g[1])
            && bottom_of_top.is_none_or(|y| r[3] < y - reach(&split.top))
            && top_of_bottom.is_none_or(|y| r[1] > y + reach(&split.bottom))
    };
    let keep: Vec<usize> = (0..page.rules.len()).filter(|k| page.rules.get(*k).is_some_and(crosses)).collect();
    Page {
        blocks: Vec::new(),
        images: Vec::new(),
        fills: Vec::new(),
        rules: keep.iter().filter_map(|k| page.rules.get(*k).copied()).collect(),
        rule_colors: keep.iter().map(|k| page.rule_colors.get(*k).copied().flatten()).collect(),
        rule_widths: keep.iter().map(|k| page.rule_widths.get(*k).copied().unwrap_or(f64::NAN)).collect(),
        ..page.clone()
    }
}

/// Draws `page`'s filled boxes and lines on the anchor paragraph of a positioned page: each at
/// its place on the page, behind the text and pictures, boxes before lines, in painting order.
/// White fills (paper) are left out. Past [`MAX_DRAWINGS`] the page is reported as incomplete.
fn drawing(b: &mut Builder, page: &Page, anchor: &mut Paragraph) {
    let fills = page.fills.iter().filter(|f| f.rect.iter().all(|v| v.is_finite()) && !f.color.iter().all(|c| *c >= PAPER_WHITE));
    let boxes = fills.map(|f| (f.rect, Some(f.color), None));
    let lines = joined_lines(page).into_iter().map(|(r, c, w)| (r, c, Some(w)));
    for (drawn, (rect, color, width)) in boxes.chain(lines).enumerate() {
        if drawn >= MAX_DRAWINGS {
            if b.omitted.last() != Some(&b.page) {
                b.omitted.push(b.page);
            }
            break;
        }
        let (w, h) = (layout_number(rect[2] - rect[0]).max(0.0), layout_number(rect[3] - rect[1]).max(0.0));
        let (x, y) = (layout_number(rect[0]), layout_number(page.height - rect[3]));
        let float = Float {
            wrap: Wrap::BehindText,
            h_rel: Anchor::Page,
            v_rel: Anchor::Page,
            x: x as f32,
            y: y as f32,
            z: Z_DRAWING + u32::try_from(drawn).unwrap_or(0),
            ..Float::default()
        };
        let shape = match width {
            // A box: filled, no outline.
            None => InlineObject::Shape {
                kind: ShapeKind::Rectangle,
                w: w as f32,
                h: h as f32,
                fill: color.map(|c| craft_wordmodel::fill::Fill::Solid { color: rgb(c), transparency: 0.0 }),
                stroke: None,
                stroke_width: 0.0,
                float,
                story: None,
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            // A line along its box's middle, as thick as the PDF draws it.
            Some(t) => {
                let (horizontal, t) = (w >= h, layout_number(t.max(HAIRLINE)));
                let float = if horizontal {
                    Float { y: layout_number(f64::from(float.y) + h / 2.0) as f32, ..float }
                } else {
                    Float { x: layout_number(f64::from(float.x) + w / 2.0) as f32, ..float }
                };
                InlineObject::Shape {
                    kind: ShapeKind::Line,
                    w: if horizontal { w as f32 } else { 0.0 },
                    h: if horizontal { 0.0 } else { h as f32 },
                    fill: None,
                    stroke: Some(rgb(color.unwrap_or([0.0; 3]))),
                    stroke_width: t as f32,
                    float,
                    story: None,
                    freeform: None,
                    effects: Default::default(),
                    extra: Default::default(),
                }
            }
        };
        anchor.push_object(shape, &CharProps::default());
    }
}

/// The header (or footer) parts of a document, and which one each page shows.
struct PartSet {
    /// Each part's id, its distance from the page's edge and its height ([`part_height`]).
    built: Vec<(u32, f64, Option<f64>)>,
    /// The top of each part's items (points from the page's bottom edge).
    tops: Vec<Option<f64>>,
    of_page: Vec<Option<usize>>,
    /// Which parts are set in a frame anchored to the page ([`running_part`]).
    framed: Vec<bool>,
    /// The empty part a page without running items shows, when the document has parts.
    empty: Option<u32>,
    mirrored: bool,
}

impl PartSet {
    /// The part page `i` (0-based) shows: its own, or the empty one.
    fn part(&self, i: usize) -> Option<u32> {
        let own = self.of_page.get(i).copied().flatten().and_then(|g| self.built.get(g));
        own.map(|p| p.0).or(self.empty)
    }

    /// Page `i`'s part's distance from the page's edge.
    fn distance(&self, i: usize) -> Option<f64> {
        self.of_page.get(i).copied().flatten().and_then(|g| self.built.get(g)).map(|p| p.1)
    }

    /// The height of the part page `i` shows: `Some(None)` when it has one whose height the
    /// export doesn't know, `None` when it shows none.
    fn height(&self, i: usize) -> Option<Option<f64>> {
        match self.of_page.get(i).copied().flatten().and_then(|g| self.built.get(g)) {
            Some(own) => Some(own.2),
            None => self.empty.map(|_| Some(EMPTY_PART)),
        }
    }

    /// Whether page `i`'s part is set in a frame anchored to the page.
    fn framed(&self, i: usize) -> bool {
        self.of_page.get(i).copied().flatten().and_then(|g| self.framed.get(g)).copied().unwrap_or(false)
    }

    /// The top of page `i`'s footer.
    fn top(&self, i: usize) -> Option<f64> {
        self.of_page.get(i).copied().flatten().and_then(|g| self.tops.get(g)).copied().flatten()
    }

    /// The parts the section of page `i` shows: its own, on either side. With even and odd parts
    /// (`even_and_odd`) Word picks a page's part by its own page number (ECMA-376 Part 1
    /// §17.10.1), and after a page Word sets one page longer than the PDF its numbers are no
    /// longer the PDF's; but each PDF page is a section of its own, so the section that holds it
    /// carries its head as both its default and its even part, and shows it on whichever side the
    /// page falls.
    fn refs(&self, i: usize, even_and_odd: bool) -> craft_wordmodel::section::HeaderSet {
        let own = self.part(i);
        craft_wordmodel::section::HeaderSet { default: own, even: own.filter(|_| even_and_odd), first: None }
    }
}

/// The parts of `band` built from `src` (each part's page and its items alone) into `b`.
/// `framed` says which of them go in a frame anchored to the page ([`running_part`]).
fn part_set<'a>(
    b: &mut Builder<'a>,
    src: &'a [(usize, &Page, Page)],
    parts: &running::Parts,
    margins: Option<[f64; 4]>,
    band: Band,
    framed: &[bool],
) -> PartSet {
    let built: Vec<(u32, f64, Option<f64>)> = src
        .iter()
        .enumerate()
        .map(|(k, (i, page, only))| running_part(b, *i, page, only, margins, band, framed.get(k).copied().unwrap_or(false)))
        .collect();
    // The top of each footer part (points from the page's bottom edge): each page is a section of
    // its own, so the body may run down to just above its footer without taking a later page's
    // text, and a line Word sets a little lower than the PDF still fits instead of spilling onto a
    // page of its own.
    let tops = src
        .iter()
        .map(|(_, _, only)| {
            let tops = only.blocks.iter().map(|x| x.rect[3]).chain(only.images.iter().map(|x| x.rect[3]));
            tops.filter(|t| t.is_finite()).reduce(f64::max)
        })
        .collect();
    // A page with no running item in the band shows an empty part: a section without one
    // would show the previous section's (ECMA-376 §17.10.5). Its one paragraph, which a part
    // needs (§17.10.3), takes a line exactly [`EMPTY_PART`] tall, not a line of Word's default
    // size: the room above the body is then known.
    let kind = if band == Band::Header { PartKind::Header } else { PartKind::Footer };
    let empty = (!built.is_empty()).then(|| {
        let mut p = Paragraph::new();
        p.props = exact_1pt();
        b.doc.add_part(kind, vec![std::sync::Arc::new(Block::Para(p))])
    });
    PartSet { built, tops, of_page: parts.of_page.clone(), framed: framed.to_vec(), empty, mirrored: parts.mirrored }
}

/// The pages as a Word document: a page that can't flow ([`positioned`]) keeps its layout as
/// positioned text boxes and pictures, and the others flow as paragraphs, tables and pictures.
/// Each page is a section of its own size, and its headings are told from its own body size.
///
/// What the pages repeat at their top and bottom ([`running`]) becomes header and footer parts,
/// one for each set of running items a page shows (a chapter's heads), even and odd ones when
/// left-hand and right-hand pages differ, a page number a `PAGE` field. The margins are measured from
/// the body content of the flowing pages ([`geometry::margins`]). Paragraphs and cells on a filled
/// box are shaded with its colour, one-line paragraphs keep their alignment, and runs keep their
/// font family.
pub(crate) fn word_doc(pages: &[Page], meta: &Meta) -> Document {
    let running = running::detect(pages);
    let body: Vec<Page> = pages.iter().enumerate().map(|(i, p)| running::split(p, &running, i, None)).collect();
    // Each part from the first page that shows it: its items alone, and that page.
    let part_sources = |band: Band| -> Vec<(usize, &Page, Page)> {
        let parts = running.parts(band);
        parts.sources.iter().filter_map(|&i| Some((i, pages.get(i)?, running::split(pages.get(i)?, &running, i, Some(band))))).collect()
    };
    let (header_src, footer_src) = (part_sources(Band::Header), part_sources(Band::Footer));
    // What flows of each page that flows: the margins come from it, not from a stamp in the margin.
    let flows: Vec<Page> = body.iter().map(|p| without(p, &islands(p))).collect();
    let flowing: Vec<&Page> = body.iter().zip(&flows).filter(|(p, _)| !positioned(p)).map(|(_, f)| f).collect();
    // Pages set in columns among them, split at the gutters.
    let splits: Vec<Option<columns::Split>> = body.iter().zip(&flows).map(|(p, f)| if positioned(p) { None } else { columns::columns(f) }).collect();
    let margins = geometry::margins(&flowing);

    // The lowest body item of each flowing page (points from its bottom edge).
    let lowest: Vec<Option<f64>> = body.iter().zip(&flows).map(|(p, f)| (!positioned(p)).then(|| items_box(f).map(|r| r[1])).flatten()).collect();
    // A footer goes in a frame anchored to the page when a page that shows it sets body text
    // lower than the footer's top, beside or below it: in the body's flow it would push that text
    // up, past the page's end.
    let footer_parts = running.parts(Band::Footer);
    let framed: Vec<bool> = footer_src
        .iter()
        .enumerate()
        .map(|(g, (_, _, only))| {
            let Some(top) = items_box(only).map(|r| r[3]) else { return false };
            footer_parts.of_page.iter().zip(&lowest).any(|(part, low)| *part == Some(g) && low.is_some_and(|low| low < top))
        })
        .collect();
    let mut b = Builder::new(pages, meta, None);
    let header = part_set(&mut b, &header_src, running.parts(Band::Header), margins, Band::Header, &[]);
    let footer = part_set(&mut b, &footer_src, footer_parts, margins, Band::Footer, &framed);
    // Word tells left-hand pages from right-hand ones by their page numbers (ECMA-376 §17.10.1),
    // which are the PDF's while Word sets each of its pages on one page.
    let even_and_odd = header.mirrored || footer.mirrored;
    b.doc.settings.even_odd_headers = even_and_odd;
    let mut last = SectionProps::default();
    for (i, page) in body.iter().enumerate() {
        b.page = i;
        // A footer in a frame keeps its place on the page wherever the part starts, but Word still
        // sets the part's line at its distance from the edge and ends the body above it: the part
        // starts at the edge, and the body text the PDF sets beside or below the footer keeps the
        // room down to it.
        let footer_distance = if footer.framed(i) { Some(0.0) } else { footer.distance(i) };
        let mut sec = measured_section(page, margins, header.distance(i), footer_distance);
        if let Some(top) = footer.top(i).filter(|_| !footer.framed(i)) {
            // At least Word's smallest margin where the section's own allows it: a page under two
            // inches tall has a smaller one, and the room never exceeds it.
            let room = (top + FOOTER_GAP).max(geometry::MIN_MARGIN).min(f64::from(sec.margin_bottom)) as f32;
            sec.margin_bottom = sec.margin_bottom.min(room);
        } else if margins.is_some_and(|m| m[2] <= f64::from(sec.margin_bottom) + 0.01) {
            // The lowest line of the PDF's text ends at the measured margin, at its descenders;
            // Word's line box reaches a little below them, and a column that holds exactly the
            // PDF's lines would push its last one onto the next column or page.
            sec.margin_bottom = (sec.margin_bottom - BOTTOM_SLACK as f32).max(sec.margin_bottom.min(geometry::MIN_MARGIN as f32));
        }
        // A page that sets its own text lower than the margin keeps it there: the bottom margin
        // (`w:pgMar`, ECMA-376 Part 1 §17.6.11) may be any distance, [`geometry::MIN_MARGIN`] is
        // only what the document's pages are given by default. The same slack as above.
        if let Some(low) = lowest.get(i).copied().flatten().filter(|l| l.is_finite() && *l < f64::from(sec.margin_bottom)) {
            sec.margin_bottom = (low - BOTTOM_SLACK).max(0.0) as f32;
        }
        match pages.get(i) {
            // A positioned page keeps every item where the PDF has it, running ones included.
            Some(source) if positioned(page) => positioned_page(&mut b, source),
            source => {
                // Stamps and labelled pictures stay where they are; the rest flows.
                let islands = islands(page);
                let pictured = page.images.iter().zip(&islands.images).filter(|(_, on)| **on).map(|(im, _)| im.rect);
                b.floats = islands.regions.iter().copied().chain(pictured).collect();
                if let Some(source) = source {
                    island_floats(&mut b, page, source, &islands);
                }
                let page = flows.get(i).unwrap_or(page);
                sec.headers = header.refs(i, even_and_odd);
                sec.footers = footer.refs(i, even_and_odd);
                // Word starts the body at the top margin, or below the header's last line where
                // that reaches past it: the header's distance from the page's top edge
                // (`w:pgMar w:header`, ECMA-376 Part 1 §17.6.11) and its height.
                let margin = f64::from(sec.margin_top);
                let top = match header.height(i) {
                    Some(Some(h)) => margin.max(f64::from(sec.header) + h),
                    _ => margin,
                };
                b.flow_top = Some(page.height - top);
                b.unknown_head = header.height(i).is_some_and(|h| h.is_none());
                match splits.get(i).and_then(Option::as_ref) {
                    Some(split) => sec = b.flow_columns(split, sec),
                    None => b.flow_page(page, &sec),
                }
            }
        }
        if i + 1 < pages.len() {
            b.end_page(sec);
        } else {
            last = sec;
        }
    }
    b.finish(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Columns under a band that ends in a table keep the space before their first paragraphs:
    /// the table can't take it after it.
    #[test]
    fn columns_under_a_table_keep_their_space() {
        let page = Page { width: 612.0, height: 792.0, ..Page::default() };
        let meta = Meta { title: "Columns", language: None, font: "Arial", embedded: &[] };
        let mut b = Builder::new(std::slice::from_ref(&page), &meta, None);
        let mut first = Paragraph::new();
        first.props.space_before = Some(12.0);
        b.body = vec![Block::Table(craft_wordmodel::Table::default()), Block::Para(Paragraph::new()), Block::Para(first)];
        b.space_columns(1, &[2]);
        let Some(Block::Para(p)) = b.body.get(2) else { panic!("a paragraph") };
        assert_eq!(p.props.space_before, Some(12.0));
    }

    /// A rule that reaches past a table widens its frame; a rule beyond that, which never
    /// touches the table, doesn't, in whichever order the page draws them.
    #[test]
    fn a_tables_frame_takes_only_rules_that_reach_it() {
        let t = Table { rect: [100.0, 600.0, 200.0, 700.0], cols: vec![100.0], rows: Vec::new(), ruled: None };
        let rules = [[190.0, 650.0, 300.0, 650.5], [290.0, 650.0, 500.0, 650.5]];
        assert_eq!(table_frame(&t, &[], &rules), (100.0, 300.0));
        assert_eq!(table_frame(&t, &[], &[rules[1], rules[0]]), (100.0, 300.0));
    }

    /// Pictures with no paragraph beside them are compared with a bounded number of paragraphs in
    /// all, not each with every paragraph of the page.
    #[test]
    fn icons_are_looked_for_within_a_budget() {
        let far = crate::layout::Block { text: "Text".into(), size: 10.0, rect: [72.0, 700.0, 300.0, 710.0], ..crate::layout::Block::default() };
        let image = Image { ext: "png", bytes: b"png".as_slice().into(), rect: [400.0, 100.0, 408.0, 108.0], size: [8.0; 2], rotation: 0.0 };
        let mut items: Vec<Item> = (0..3000).map(|_| Item::Para(vec![crate::layout::Run { block: &far, text: "Text".into() }], 0)).collect();
        items.extend((0..3000).map(|_| Item::Img(&image)));
        let steps = crate::tests::lookup_steps(|| assert!(icons::icon_paragraphs(&items).is_empty()));
        assert!(steps <= 1_010_000, "{steps} steps");
    }

    /// An icon goes in the cell it was found beside even when Word's table joins a narrow empty
    /// slot before that cell to it ([`snap_columns`]).
    #[test]
    fn an_icon_keeps_its_cell_when_a_narrow_slot_joins_it() {
        let cell =
            |t: &str, x0: f64, top: f64| Cell { text: t.into(), size: 12.0, span: 1, rect: [x0, top - 12.0, x0 + 60.0, top], ..Cell::default() };
        let pad = Cell { span: 1, ..Cell::default() };
        let rows = vec![
            vec![pad.clone(), cell("Apple", 76.0, 700.0), cell("Pear", 200.0, 700.0)],
            vec![pad, cell("Plum", 76.0, 680.0), cell("Fig", 200.0, 680.0)],
        ];
        let src = Table { rect: [72.0, 668.0, 260.0, 700.0], cols: vec![72.0, 76.0, 200.0], rows, ruled: None };
        assert_eq!(snapped(&src).1, [1], "the empty slot joins the next");
        let image =
            Image { ext: "png", bytes: b"\x89PNG\r\n\x1a\n".as_slice().into(), rect: [140.0, 690.0, 148.0, 698.0], size: [8.0; 2], rotation: 0.0 };
        let page = Page { width: 612.0, height: 792.0, ..Page::default() };
        let meta = Meta { title: "Icons", language: None, font: "Arial", embedded: &[] };
        let mut b = Builder::new(std::slice::from_ref(&page), &meta, None);
        b.cell_icons = vec![icons::CellIcon { table: 0, row: 0, column: 1, before: false, image: &image }];
        b.flow(Item::Table(src), &section(&page));
        let Some(Block::Table(t)) = b.body.last() else { panic!("a table") };
        let paras: Vec<&Paragraph> = t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .filter_map(|c| match c.blocks.first().map(|b| &**b) {
                Some(Block::Para(p)) => Some(p),
                _ => None,
            })
            .collect();
        let with = |text: &str| paras.iter().find(|p| p.plain_text().contains(text)).map_or(0, |p| p.objects.len());
        assert_eq!((with("Apple"), with("Pear")), (1, 0));
    }

    /// A table's borders take the colour most of its rules are painted in; rules far from it and
    /// rules of no known colour don't count.
    #[test]
    fn table_borders_take_their_rules_colour() {
        let t = Table { rect: [72.0, 600.0, 540.0, 700.0], cols: vec![72.0], rows: Vec::new(), ruled: None };
        let navy = Some([20.0 / 255.0, 50.0 / 255.0, 76.0 / 255.0]);
        let rules = [
            [72.0, 700.0, 540.0, 700.0],
            [72.0, 650.0, 540.0, 650.0],
            [72.0, 600.0, 540.0, 600.0],
            [72.0, 100.0, 540.0, 100.0],
            [300.0, 600.0, 300.0, 700.0],
        ];
        let colors = [navy, navy, navy, Some([0.0; 3]), None];
        assert_eq!(rule_colour(&t, &rules, &colors), Some(Rgb(20, 50, 76)));
        assert_eq!(rule_colour(&t, &rules[3..], &colors[3..]), None);
    }

    /// A two-row table of 12 pt text whose rows' text tops are 20 pt apart, the first at 700
    /// (y up), drawn `ruled` or not.
    fn two_rows(ruled: Option<[bool; 4]>) -> Table {
        let cell =
            |t: &str, x0: f64, top: f64| Cell { text: t.into(), size: 12.0, span: 1, rect: [x0, top - 12.0, x0 + 60.0, top], ..Cell::default() };
        let rows = vec![vec![cell("Item", 80.0, 700.0), cell("Cost", 300.0, 700.0)], vec![cell("Lamp", 80.0, 680.0), cell("12.00", 300.0, 680.0)]];
        Table { rect: [80.0, 668.0, 360.0, 700.0], cols: vec![80.0, 300.0], rows, ruled }
    }

    /// The first row's height in twips of `t` as written.
    fn first_height(t: &craft_wordmodel::Table) -> Option<f32> {
        t.rows.first().and_then(|r| r.props.height)
    }

    /// A ruled table starts at its top rule, which stands a cell's padding (6 pt) above its first
    /// row's text: Word starts the row there, so the row takes that room, and the table still ends
    /// where it did. A rule over a table that draws no top border, and one further above than a
    /// line of the text, are not its top.
    #[test]
    fn a_ruled_table_starts_at_its_top_rule() {
        let page = (612.0, 792.0);
        let rules = [[72.0, 705.5, 400.0, 706.0], [72.0, 677.5, 400.0, 678.0], [72.0, 660.0, 400.0, 660.5]];
        let ruled = two_rows(Some([true; 4]));
        assert_eq!(table_top(&ruled, &[], &rules, page), Some(706.0));
        assert_eq!(first_height(&shaded_table(&ruled, &[], &rules, page, None)), Some(26.0));
        let top = table_top(&ruled, &[], &rules, page);
        assert_eq!(table_bottom(&ruled, top), table_bottom(&ruled, None));
        let open = two_rows(None);
        assert_eq!(table_top(&open, &[], &rules, page), Some(700.0));
        assert_eq!(first_height(&shaded_table(&open, &[], &rules, page, None)), Some(20.0));
        let far = [[72.0, 720.0, 400.0, 720.5]];
        assert_eq!(table_top(&ruled, &[], &far, page), Some(700.0));
    }

    /// A shaded table starts at the top of the fill its first row's cells sit on, 5 pt above
    /// their text; an unshaded one at its text.
    #[test]
    fn a_shaded_table_starts_at_its_fill() {
        let page = (612.0, 792.0);
        let fills = [Fill { rect: [76.0, 684.0, 380.0, 705.0], color: [0.55, 0.7, 0.89] }];
        let t = two_rows(None);
        assert_eq!(table_top(&t, &fills, &[], page), Some(705.0));
        assert_eq!(first_height(&shaded_table(&t, &fills, &[], page, None)), Some(25.0));
        assert_eq!(table_top(&t, &[], &[], page), Some(700.0));
    }

    /// A cell's text centred in its row's band, with equal room above and below, is centred in
    /// Word; text at the band's foot is set at the bottom; text at the top, or a band whose height
    /// is unknown, writes nothing (Word's default, top).
    #[test]
    fn a_cell_keeps_its_vertical_alignment() {
        let cell = |top: f64, rows_below: usize| Cell {
            text: "12.00".into(),
            size: 12.0,
            span: 1,
            rows_below,
            rect: [300.0, top - 12.0, 340.0, top],
            ..Cell::default()
        };
        // Rows 40 pt and 20 pt tall, their bands from 700 down to 640.
        let bands = row_bands(Some(700.0), &[Some(40.0), Some(20.0)]);
        assert_eq!(bands, [Some([700.0, 660.0]), Some([660.0, 640.0])]);
        assert_eq!(cell_valign(&cell(686.0, 0), [700.0, 660.0]), Some(VAlign::Center));
        assert_eq!(cell_valign(&cell(672.5, 0), [700.0, 660.0]), Some(VAlign::Bottom));
        assert_eq!(cell_valign(&cell(700.0, 0), [700.0, 660.0]), None);
        assert_eq!(cell_valign(&cell(690.0, 0), [700.0, 660.0]), None);
        // Text that fills its band is at its top as much as at its foot.
        assert_eq!(cell_valign(&cell(700.0, 0), [700.0, 688.0]), None);
        // A cell across both rows, centred in them, and a band cut short by a row of unknown height.
        assert_eq!(cell_valign(&cell(676.0, 1), [700.0, 640.0]), Some(VAlign::Center));
        assert_eq!(row_bands(Some(700.0), &[None, Some(20.0)]), [None, None]);
        // In the written table, a two-row table whose second row's text sits centred in a row
        // 40 pt tall: the first row's text is 40 pt above the third's.
        let at = |t: &str, x0: f64, top: f64| Cell { text: t.into(), size: 12.0, span: 1, rect: [x0, top - 12.0, x0 + 60.0, top], ..Cell::default() };
        let rows = vec![
            vec![at("Item", 80.0, 700.0), at("Cost", 300.0, 700.0)],
            vec![at("Lamp with a long name", 80.0, 680.0), at("12.00", 300.0, 666.0)],
            vec![at("Total", 80.0, 640.0), at("12.00", 300.0, 640.0)],
        ];
        let t = Table { rect: [80.0, 628.0, 360.0, 700.0], cols: vec![80.0, 300.0], rows, ruled: None };
        let w = shaded_table(&t, &[], &[], (612.0, 792.0), None);
        let valigns: Vec<Vec<Option<VAlign>>> = w.rows.iter().map(|r| r.cells.iter().map(|c| c.props.valign).collect()).collect();
        assert_eq!(valigns, [vec![None, None], vec![None, Some(VAlign::Center)], vec![None, None]]);
    }

    /// A short block is a chart's label unless other text runs on from it on its line, as a line's
    /// runs do at the text's size: a heading at 24 pt with its paragraph a third of an em after it
    /// is one line of text, and text at 5 pt more than an em away from a label stands apart.
    #[test]
    fn a_chart_label_is_short_text_no_text_runs_on_from() {
        let long = "words of a paragraph that run on past what any chart's label holds, ".repeat(2);
        let block = |t: &str, rect: [f64; 4], size: f64| crate::layout::Block { text: t.into(), rect, size, ..Default::default() };
        let heading = Page {
            blocks: vec![block("Results", [72.0, 600.0, 160.0, 624.0], 24.0), block(&long, [168.0, 600.0, 540.0, 624.0], 24.0)],
            ..Page::default()
        };
        assert_eq!(chart_labels(&heading), [false, false]);
        let apart = Page {
            blocks: vec![block("12%", [300.0, 400.0, 310.0, 405.0], 5.0), block(&long, [315.5, 400.0, 540.0, 405.0], 5.0)],
            ..Page::default()
        };
        assert_eq!(chart_labels(&apart), [true, false]);
    }
}
