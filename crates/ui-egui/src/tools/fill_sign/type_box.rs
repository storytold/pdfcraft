//! The in-place editor for text typed onto a page: the framework's text editor over a one-box host.

use std::ops::Range;
use std::sync::Arc;

use craft::behavior::CanvasView;
use craft::behavior::kurbo::Point;
use craft::pages::ui::PageBody;
use craft::text::ui::editor::{
    CaretAffinity, CaretLine, EditKind, EditorEnd, HostLine, HostRun, TextEditor, TextEditorHost, TextReplacement, TextSelection,
};
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::runtime::focus::FocusRequest;
use egui::text::{CCursor, LayoutJob};
use egui::{Color32, FontId, Galley, Pos2, Rect, Stroke, TextFormat, vec2};
use pdfcraft_engine::{BorderShape, Edit};
use pdfcraft_render::DocInfo;

use super::{TextBorder, submit_text};

use crate::canvas::{PageGeometry, PageSession};
use crate::tools::caret_rows;

/// Line height over font size, as the typewriter annotation lays its text out.
const LINE: f32 = 1.2;
const MARGIN_X: f32 = 4.0;
const MARGIN_Y: f32 = 2.0;

/// Where the text goes when it is placed, which decides where its lines break.
struct Placement {
    at: [f64; 2],
    size: f64,
    rotation: i64,
    border: TextBorder,
}

/// One line of the text as it is laid out: up to a line break of the text, or to where the placed text wraps.
struct Row {
    /// The chars on the line, without a line break. A soft wrap ends it where the next line starts, so the spaces the
    /// wrap drops are this line's: they stay in the text, and take no room.
    chars: Range<usize>,
    /// The chars that are drawn: `chars` without the spaces a wrap drops.
    drawn: Range<usize>,
    galley: Arc<Galley>,
    /// Each char's start along the line, and the line's end: one more entry than `chars`.
    columns: Vec<f32>,
}

/// The text of a type box laid out in the page's proportional face, in the lines the placed text gets. It is laid out
/// in the screen points of the pass, with the first line's top-left at `origin`; the editor's geometry is in the
/// document units of `view`.
struct TypeBoxHost<'a> {
    text: &'a mut String,
    ctx: &'a egui::Context,
    view: &'a CanvasView,
    placement: Placement,
    origin: Pos2,
    size: f32,
    /// The lines of `text` as it is; never empty.
    rows: Vec<Row>,
}

impl<'a> TypeBoxHost<'a> {
    fn new(text: &'a mut String, ctx: &'a egui::Context, view: &'a CanvasView, placement: Placement, size: f32) -> Self {
        let mut host = Self { text, ctx, view, placement, origin: Pos2::ZERO, size, rows: Vec::new() };
        host.lay_out_rows();
        host
    }

    /// Lay the text out again, in the lines the code that places it breaks it into.
    fn lay_out_rows(&mut self) {
        let Placement { at, size, rotation, border } = self.placement;
        let lines = super::typed_lines(at, self.text, size, rotation, border);
        let chars_in = |bytes: Range<usize>| self.text.get(bytes).unwrap_or_default().chars().count();
        let mut rows = Vec::with_capacity(lines.len());
        // The char and the byte the line starts at, with any spaces dropped from its start.
        let (mut start, mut from) = (0, 0);
        for (i, line) in lines.iter().enumerate() {
            let drawn_start = start + chars_in(from..line.start);
            let drawn = drawn_start..drawn_start + chars_in(line.clone());
            let next = lines.get(i + 1).map_or(line.end, |next| next.start);
            let between = self.text.get(line.end..next).unwrap_or_default();
            // The chars of the line break that ends the line, none at a soft wrap. They are no line's, and spaces after
            // them start the next one.
            let hard = if between.starts_with("\r\n") { 2 } else { usize::from(between.starts_with(['\n', '\r'])) };
            let end = drawn.end + if hard > 0 { 0 } else { between.chars().count() };
            let (galley, columns) = self.lay_out_row(self.text.get(line.clone()).unwrap_or_default(), start..end, &drawn);
            rows.push(Row { chars: start..end, drawn, galley, columns });
            (start, from) = (end + hard, line.end + if hard > 0 { hard } else { between.len() });
        }
        self.rows = rows;
    }

    /// The line `text`, which draws `drawn` of its `chars`, and the columns of `chars`.
    fn lay_out_row(&self, text: &str, chars: Range<usize>, drawn: &Range<usize>) -> (Arc<Galley>, Vec<f32>) {
        let lay_out = |spacing: f32| {
            let format = TextFormat {
                font_id: FontId::proportional(self.size),
                color: Color32::PLACEHOLDER,
                extra_letter_spacing: spacing,
                ..TextFormat::default()
            };
            self.ctx.fonts_mut(|fonts| fonts.layout_job(LayoutJob { break_on_newline: false, ..LayoutJob::single_section(text.to_owned(), format) }))
        };
        let mut galley = lay_out(0.0);
        // The face on screen is wider than the one the text is placed in: its letters are set closer, so a line is no
        // wider than it will be. Text that face can't draw has no such width to go by.
        let placed = pdfcraft_engine::annot_text::text_width(text, self.placement.size) / self.placement.size * f64::from(self.size);
        let over = galley.size().x - placed as f32;
        if over > 0.0 && drawn.len() > 1 && pdfcraft_fonts::first_undrawable(text).is_none() {
            galley = lay_out(-over / (drawn.len() - 1) as f32);
        }
        let columns =
            (chars.start..=chars.end).map(|at| galley.pos_from_cursor(CCursor::new(at.clamp(drawn.start, drawn.end) - drawn.start)).min.x).collect();
        (galley, columns)
    }

    fn line_height(&self) -> f32 {
        self.size * LINE
    }

    /// The width of the widest line.
    fn width(&self) -> f32 {
        self.rows.iter().map(|row| row.galley.size().x).fold(0.0, f32::max)
    }

    /// Whether a line ends at a soft wrap.
    fn wraps(&self) -> bool {
        self.rows.windows(2).any(|pair| pair[0].chars.end == pair[1].chars.start)
    }

    fn byte_of(&self, char_at: usize) -> usize {
        self.text.char_indices().nth(char_at).map_or(self.text.len(), |(b, _)| b)
    }

    /// The chars of each line.
    fn row_chars(&self) -> Vec<Range<usize>> {
        self.rows.iter().map(|row| row.chars.clone()).collect()
    }

    /// The offset on line `line` nearest `x` (screen points from the origin). Past the end of a line that wraps, that
    /// is before the spaces the wrap drops, so typing goes on where the line ends.
    fn nearest(&self, line: usize, x: f32) -> usize {
        let Some(row) = self.rows.get(line) else { return 0 };
        let at = row.columns.iter().enumerate().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs())).map_or(0, |(i, _)| i);
        row.chars.start + at
    }

    fn x_of(&self, offset: usize, line: usize) -> f32 {
        let Some(row) = self.rows.get(line) else { return 0.0 };
        row.columns.get(offset.saturating_sub(row.chars.start)).or(row.columns.last()).copied().unwrap_or(0.0)
    }

    /// The top and the bottom of line `line` at `x`, in document units.
    fn upright(&self, x: f32, line: usize) -> [Point; 2] {
        [line, line + 1].map(|edge| self.view.to_doc(self.origin + vec2(x, edge as f32 * self.line_height())))
    }

    /// The pieces of `range`, one per line it touches: (line, from x, to x).
    fn pieces(&self, range: Range<usize>) -> Vec<(usize, f32, f32)> {
        let mut out = Vec::new();
        for (line, r) in self.row_chars().into_iter().enumerate() {
            let (from, to) = (range.start.max(r.start), range.end.min(r.end));
            if from <= to && (from < to || r.is_empty() && range.start <= r.start && range.end > r.start) {
                out.push((line, self.x_of(from, line), self.x_of(to, line)));
            }
        }
        out
    }
}

impl TextEditorHost for TypeBoxHost<'_> {
    fn text(&self) -> &str {
        self.text
    }

    fn replace(&mut self, range: Range<usize>, text: &str, _kind: EditKind) -> Option<TextReplacement> {
        let count = self.text.chars().count();
        let (start, end) = (range.start.min(count), range.end.clamp(range.start.min(count), count));
        let (a, b) = (self.byte_of(start), self.byte_of(end));
        self.text.replace_range(a..b, text);
        self.lay_out_rows();
        let inserted = start..start + text.chars().count();
        Some(TextReplacement::new(inserted.clone(), TextSelection::caret_at(inserted.end)))
    }

    fn hit(&mut self, at: Point) -> (usize, usize) {
        let last = self.rows.len().saturating_sub(1);
        let at = self.view.to_screen(at) - self.origin;
        let row = (at.y / self.line_height()).floor();
        let line = if row.is_finite() && row > 0.0 { (row as usize).min(last) } else { 0 };
        (self.nearest(line, at.x), line)
    }

    fn caret(&mut self, offset: usize, affinity: CaretAffinity) -> Option<CaretLine> {
        let line = caret_rows::row_at(&self.row_chars(), offset, affinity);
        let [top, bottom] = self.upright(self.x_of(offset, line), line);
        Some(CaretLine::new(top, bottom))
    }

    fn selection_quads(&mut self, range: Range<usize>) -> Vec<[Point; 4]> {
        self.pieces(range)
            .into_iter()
            .map(|(line, a, b)| {
                let ([tl, bl], [tr, br]) = (self.upright(a, line), self.upright(b, line));
                [tl, tr, br, bl]
            })
            .collect()
    }

    fn underline_segments(&mut self, range: Range<usize>) -> Vec<[Point; 2]> {
        self.pieces(range).into_iter().map(|(line, a, b)| [self.upright(a, line)[1], self.upright(b, line)[1]]).collect()
    }

    fn lines(&mut self) -> Vec<HostLine> {
        let len = |screen: f32| self.view.doc_len(screen) as f32;
        let at = |p: Point| Pos2::new(p.x as f32, p.y as f32);
        self.rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                // In right-to-left text a char's end is left of its start.
                let widths: Vec<f32> = row.columns.windows(2).map(|w| len((w[1] - w[0]).abs())).collect();
                let positions: Vec<f32> = row.columns.windows(2).map(|w| len(w[0].min(w[1]))).collect();
                let text = self.text.get(self.byte_of(row.chars.start)..self.byte_of(row.chars.end)).unwrap_or_default().to_owned();
                let rect = Rect::from_two_pos(at(self.upright(0.0, i)[0]), at(self.upright(row.galley.size().x, i)[1]));
                let runs = vec![HostRun::new(0..text.len(), false, positions, widths)];
                HostLine::new(text, row.chars.clone(), rect, rect.top() + len(self.size), runs)
            })
            .collect()
    }

    fn line_range(&mut self, line: usize) -> Range<usize> {
        self.rows.get(line).map_or(0..0, |row| row.chars.clone())
    }

    fn line_step(&mut self, offset: usize, affinity: CaretAffinity, lines: i32) -> (usize, CaretAffinity) {
        let chars = self.row_chars();
        let from = caret_rows::row_at(&chars, offset, affinity);
        let last = chars.len().saturating_sub(1) as i64;
        let to = (from as i64 + i64::from(lines)).clamp(0, last) as usize;
        let at = self.nearest(to, self.x_of(offset, from));
        (at, caret_rows::affinity_on(&chars, at, to))
    }

    fn line_edge(&mut self, offset: usize, affinity: CaretAffinity, end: bool) -> (usize, CaretAffinity) {
        let chars = self.row_chars();
        let line = caret_rows::row_at(&chars, offset, affinity);
        // End goes before the spaces a wrap drops, where a click past the line's end goes too.
        let at = self.rows.get(line).map_or(offset, |row| if end { row.drawn.end } else { row.chars.start });
        (at, caret_rows::affinity_on(&chars, at, line))
    }
}

/// The type box's editor over its page. Returns the edit once it is committed (Cmd+Enter, Tab,
/// or a press elsewhere on the canvas); Escape or an empty box drops it.
pub(crate) fn show(
    ui: &mut egui::Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    info: &DocInfo,
    author: &str,
    geometry: PageGeometry<'_>,
) -> Option<Edit> {
    let PageSession { fill_text, fill_text_placement, fill_selection, .. } = session;
    // The page may already have submitted this box while handling the same click. Its lost
    // focus must not queue it again or discard the next box requested by that click.
    if fill_text_placement.is_some() {
        return None;
    }
    let tb = fill_text.as_mut()?;
    let placed = body.pages.iter().find(|p| p.page == tb.page)?;
    let page = info.pages.get(tb.page)?;
    let zoom = placed.scale as f32;
    let size = (tb.size as f32 * zoom).max(8.0);
    let ctx = ui.ctx().clone();
    let rotation = crate::comments::page_rotation(info, tb.page);
    let mut host = TypeBoxHost::new(&mut tb.text, &ctx, &body.view, Placement { at: tb.at, size: tb.size, rotation, border: tb.border }, size);
    let natural = host.width();
    // Include the field padding and a pixel for layout rounding in the measured width. The lines wrap, so the box is as
    // wide as they are at any zoom.
    let width = (natural + 2.0 * MARGIN_X + 1.0).max(8.0 * tb.size as f32 * 0.6 * zoom).max(60.0);
    let height = host.rows.len() as f32 * host.line_height() + 2.0 * MARGIN_Y;
    // Where placing the text puts it, mapped once: UserUnit, the page's own rotation and the view's independent one.
    let user_rect = super::typed_rect(tb.at, host.text, tb.size, rotation, tb.border);
    let shown = geometry.xform_of(placed).user_rect_f64(info, tb.page, user_rect);
    let circle = tb.border.width > 0.0 && tb.border.shape == BorderShape::Circle;
    let corner = if geometry.rotation == 0 {
        let v = page.user_to_view(tb.at[0] as f32, tb.at[1] as f32);
        placed.rect.lerp_inside(vec2(v[0] / page.width.max(f32::EPSILON), v[1] / page.height.max(f32::EPSILON)))
    } else {
        // The placed text turns with the view but the text being typed stays upright, so the two share a centre, not
        // a corner. Around a circle it is the text that is centred: a short one leaves most of the editor empty.
        let across = if circle { natural.min(width - 2.0 * MARGIN_X) + 2.0 * MARGIN_X } else { width };
        shown.center() - vec2(across, height) / 2.0
    };
    host.origin = corner + vec2(MARGIN_X, MARGIN_Y);
    let mut rect = Rect::from_min_size(corner, vec2(width, height));
    if circle && host.wraps() {
        // Wrapped text is centred in a box wider than its lines, and its circle goes around the text.
        host.origin.x = shown.center().x - natural / 2.0;
        rect = rect.union(Rect::from_min_size(host.origin - vec2(MARGIN_X, MARGIN_Y), vec2(natural + 2.0 * MARGIN_X, height)));
    }
    // A scrolled editor belongs to the page viewport, including its pointer hit area.
    let clip = ui.clip_rect();
    ui.set_clip_rect(clip.intersect(body.rect));
    // PLAN: the box and its border preview are document content on a page body; they go through the body's `Draw` as data colours once it hands one to the page code.
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(255, 255, 255, 230));
    let ink = crate::comments::color32(tb.color);
    for (i, row) in host.rows.iter().enumerate() {
        painter.galley(host.origin + vec2(0.0, i as f32 * host.line_height()), row.galley.clone(), ink);
    }
    if host.text.is_empty() {
        painter.text(host.origin, egui::Align2::LEFT_TOP, tl!("Type text"), FontId::proportional(size), Color32::from_gray(150));
    }
    if tb.border.width > 0.0 {
        let w = (tb.border.width as f32 * zoom).max(1.0);
        let color = tb.border.color.map_or(Color32::BLACK, crate::comments::color32);
        match tb.border.shape {
            BorderShape::Rectangle => {
                painter.rect_stroke(rect, 0.0, Stroke::new(w, color), egui::StrokeKind::Outside);
            }
            // A circle around the text typed so far, where placing it puts it (half the line inside).
            BorderShape::Circle => {
                let scale = shown.width() / ((user_rect[2] - user_rect[0]) as f32).max(f32::EPSILON);
                let w = (tb.border.width as f32 * scale).max(1.0);
                let radius = (shown.width() - w).max(0.0) / 2.0;
                painter.add(egui::Shape::circle_stroke(shown.center(), radius, Stroke::new(w, color)));
            }
            // An oval around it, as it will be drawn (half the line outside).
            shape => {
                let b = rect.expand(w);
                let o = shape.around([b.min.x, b.min.y, b.max.x, b.max.y].map(f64::from), f64::from(w), None);
                let half = vec2((o[2] - o[0]) as f32 / 2.0 - w / 2.0, (o[3] - o[1]) as f32 / 2.0 - w / 2.0);
                painter.add(egui::Shape::ellipse_stroke(rect.center(), half, Stroke::new(w, color)));
            }
        }
    }
    // Escape cancels: the page's Escape belongs to the editor while a box is open.
    // A box still waiting for its focus was started in this pass by the press the editor also sees as a press on the
    // canvas background: that press is the one that opened it, not a click away from it.
    let fresh = std::mem::take(&mut tb.focus);
    let editor = TextEditor::new(tl!("Text to place"), &mut host, Bind::bound(fill_selection)).esc_commits(false);
    let out = if fresh { editor.request_focus(FocusRequest::Take) } else { editor }.show_at(ui, rect);
    ui.set_clip_rect(clip);
    match out.ended.filter(|end| !(fresh && *end == EditorEnd::Commit))? {
        EditorEnd::Cancel => {
            *fill_text = None;
            None
        }
        EditorEnd::Commit | EditorEnd::Next | EditorEnd::Previous => submit_text(fill_text, fill_text_placement, None, info, author),
        // `EditorEnd` is non-exhaustive: an end this code does not know leaves the box open.
        _ => None,
    }
}
