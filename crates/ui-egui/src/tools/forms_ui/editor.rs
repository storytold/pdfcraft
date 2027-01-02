//! The text session of a focused form field: a Text field or an editable combo box edited in place.
//!
//! The field's text is laid out here, upright in the field's box and turned onto the page by
//! [`TextFrame`], so the caret, the selection and the pointer follow the field's `/MK /R`, the
//! page's rotation and the view's. The framework's text editor takes the keys, the input method and
//! the selection through [`FieldHost`]; this module paints the paper and the text, and acts on how
//! the session ended.

use std::ops::Range;
use std::sync::Arc;

use craft::behavior::kurbo::Point;
use craft::behavior::{CanvasView, Input, Sense, WheelNotch};
use craft::pages::ui::view::PageBody;
use craft::text::ui::editor::{
    CaretAffinity, CaretLine, EditKind, EditorEnd, EditorMode, HostLine, HostRun, TextEditor, TextEditorHost, TextReplacement, TextSelection,
};
use craft::ui::contract::{Bind, Common, Component, Cx, Pointer as _, Props as _, Role, Show as _};
use craft::ui::runtime::focus;
use craft::ui::style::{ComponentStyle, Metrics, StyleCx};
use egui::text::{CCursor, CharIndex, LayoutJob};
use egui::{Align, Color32, CornerRadius, FontId, Pos2, Rect, Response, pos2, vec2};
use pdfcraft_engine::{Document, FormField, FormFieldKind, FormWidget, field_flags, form_appearance};
use pdfcraft_render::DocInfo;

use super::{FIELD_FILL, FOCUS_BLUE, Focus, TextFrame, commit, editable_combo, field_screen_font, focused_field, list_pick_edit, widget_rect};
use crate::canvas::{PageGeometry, PageSession};
use crate::tools::caret_rows;

const SELECT_ALL_SHORTCUT: &str = "form_select_all_shortcut";

/// Remember the press before the text editor's command routing consumes it.
pub(crate) fn note_select_all_shortcut(ctx: &egui::Context, raw: &egui::RawInput) {
    let pressed = raw.events.iter().any(|event| {
        matches!(event,
            egui::Event::Key { key: egui::Key::A, pressed: true, modifiers, .. }
                if modifiers.matches_exact(egui::Modifiers::COMMAND)
        )
    });
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(SELECT_ALL_SHORTCUT), pressed));
}

/// Where a field's text is laid out: its frame on the page and the screen points per page point.
#[derive(Clone, Copy)]
struct Geometry {
    frame: TextFrame,
    zoom: f32,
}

/// One laid-out line of a field's text, in the galley's coordinates.
struct Row {
    /// The chars on the line, without a line break.
    chars: Range<usize>,
    /// The line's top.
    top: f32,
}

/// A field's text laid out upright in its box, for the pass.
struct FieldLayout {
    frame: TextFrame,
    galley: Arc<egui::Galley>,
    /// The laid-out lines; never empty.
    rows: Vec<Row>,
    row_height: f32,
    inner_height: f32,
    scroll: f32,
    max_scroll: f32,
    /// Where the galley's top-left corner is in the upright box.
    origin: Pos2,
    /// The width of a comb cell, for a comb field.
    cell: Option<f32>,
    font: f32,
    /// The text as drawn: bullets for a password.
    shown: String,
}

impl FieldLayout {
    /// Lay `text` out as the field's page appearance does: at the field's text size, aligned by `/Q`,
    /// wrapped at the box less its margins when the field has several lines, in cells for a comb.
    /// An existing vertical offset takes precedence over following the caret automatically.
    fn build(ctx: &egui::Context, f: &FormField, w: &FormWidget, geo: Geometry, text: &str, caret: usize, scroll: Option<f32>) -> Self {
        let painter = egui::Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING);
        let font = field_screen_font(&painter, f, w, text, geo.zoom);
        let multiline = f.has(field_flags::MULTILINE);
        let count = text.chars().count();
        let shown = if f.has(field_flags::PASSWORD) { "•".repeat(count) } else { text.to_owned() };
        let upright = geo.frame.upright;
        let inner_w = (upright.width() - 6.0 * geo.zoom).max(1.0);
        let inner_h = (upright.height() - 2.0).max(1.0);
        let font_id = FontId::proportional(font);
        let mut job = if multiline {
            LayoutJob::simple(shown.clone(), font_id, Color32::BLACK, inner_w)
        } else {
            LayoutJob::simple_singleline(shown.clone(), font_id, Color32::BLACK)
        };
        job.keep_trailing_whitespace = true;
        let (align, factor) = match f.quadding {
            1 => (Align::Center, 0.5),
            2 => (Align::Max, 1.0),
            _ => (Align::Min, 0.0),
        };
        if multiline {
            job.halign = align;
        }
        let galley = ctx.fonts_mut(|fonts| fonts.layout_job(job));

        // A line starts where the cursor placed on the next line is lower than the one before it.
        let chars: Vec<char> = text.chars().collect();
        let mut rows: Vec<Row> = Vec::new();
        for i in 0..=count {
            let top = galley.pos_from_cursor(CCursor { index: CharIndex(i), prefer_next_row: true }).min.y;
            match rows.last_mut() {
                Some(last) if (top - last.top).abs() < 0.5 => last.chars.end = i,
                _ => rows.push(Row { chars: i..i, top }),
            }
        }
        let starts: Vec<usize> = rows.iter().map(|r| r.chars.start).collect();
        for (row, next) in rows.iter_mut().zip(starts.iter().skip(1)) {
            // A hard break ends its line before the break; a soft wrap ends it where the next begins.
            row.chars.end = if next.checked_sub(1).and_then(|at| chars.get(at)) == Some(&'\n') { next - 1 } else { *next };
        }
        if let Some(last) = rows.last_mut() {
            last.chars.end = count;
        }
        let row_height = galley.pos_from_cursor(CCursor::new(0)).height().max(1.0);

        // The page's combs divide the whole width from the field's edge, with no margin.
        let cell = (f.is_comb()).then_some(f.max_len).flatten().filter(|n| *n > 0).map(|n| upright.width() / n as f32);
        let mut origin = upright.min + vec2(3.0, 1.0);
        let last = galley.pos_from_cursor(CCursor::new(count));
        let max_scroll = (galley.size().y.max(last.min.y + font) - inner_h).max(0.0);
        let mut vertical_offset = 0.0;
        if cell.is_some() {
            origin.x = upright.min.x;
        } else {
            let width = galley.rect.width();
            let caret_at = galley.pos_from_cursor(CCursor::new(caret.min(count)));
            if multiline {
                vertical_offset = scroll.unwrap_or(caret_at.max.y.max(caret_at.min.y + font) - inner_h).clamp(0.0, max_scroll);
                origin.y -= vertical_offset;
            } else {
                origin.x += ((inner_w - width) * factor).max(0.0) - (caret_at.max.x - inner_w).max(0.0);
            }
        }
        Self { frame: geo.frame, galley, rows, row_height, inner_height: inner_h, scroll: vertical_offset, max_scroll, origin, cell, font, shown }
    }

    fn scroll_by(&mut self, delta: f32) {
        let next = (self.scroll + delta).clamp(0.0, self.max_scroll);
        self.origin.y += self.scroll - next;
        self.scroll = next;
    }

    fn reveal_caret(&mut self, caret: usize, affinity: CaretAffinity) {
        let row = caret_rows::row_at(&self.row_chars(), caret, affinity);
        let [top, bottom] = self.caret_box(caret, row);
        let visible_top = self.frame.upright.min.y + 1.0;
        let visible_bottom = visible_top + self.inner_height;
        // A caret taller than the viewport cannot show both ends. Align its top consistently.
        self.scroll_by(if bottom.y - top.y > self.inner_height || top.y < visible_top {
            top.y - visible_top
        } else {
            (bottom.y - visible_bottom).max(0.0)
        });
    }

    fn last_row(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }

    /// The chars of each row.
    fn row_chars(&self) -> Vec<Range<usize>> {
        self.rows.iter().map(|row| row.chars.clone()).collect()
    }

    /// The line `offset` starts (the later one at a soft wrap).
    fn row_of(&self, offset: usize) -> usize {
        self.rows.iter().rposition(|r| r.chars.start <= offset).unwrap_or(0)
    }

    /// The caret at `offset` on `row`, from its top to its bottom, in the upright box.
    fn caret_box(&self, offset: usize, row: usize) -> [Pos2; 2] {
        let row = row.min(self.last_row());
        if let Some(cell) = self.cell {
            let x = self.origin.x + offset as f32 * cell;
            return [pos2(x, self.origin.y), pos2(x, self.origin.y + self.row_height.max(self.font))];
        }
        let at = self.galley.pos_from_cursor(CCursor { index: CharIndex(offset), prefer_next_row: row == self.row_of(offset) });
        let bottom = at.max.y.max(at.min.y + self.font);
        let x = self.origin.x + at.min.x;
        [pos2(x, self.origin.y + at.min.y), pos2(x, self.origin.y + bottom)]
    }

    /// The x of `offset` on `row`, in the upright box.
    fn x_of(&self, offset: usize, row: usize) -> f32 {
        self.caret_box(offset, row)[0].x
    }

    /// The char offset nearest a point of the upright box, and its line.
    fn hit_box(&self, p: Pos2) -> (usize, usize) {
        let v = p - self.origin;
        let row = self.rows.iter().rposition(|r| r.top <= v.y).unwrap_or(0);
        let Some(line) = self.rows.get(row) else { return (0, 0) };
        if let Some(cell) = self.cell {
            let at = (v.x / cell).round().max(0.0) as usize;
            return (at.min(line.chars.end), row);
        }
        let at = self.galley.cursor_from_pos(vec2(v.x, line.top + self.row_height / 2.0)).index.0;
        (at.clamp(line.chars.start, line.chars.end), row)
    }

    /// The quadrilaterals covering `range`, one per line piece, in the upright box.
    fn quads(&self, range: Range<usize>) -> Vec<[Pos2; 4]> {
        let mut quads = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            let (from, to) = (range.start.max(row.chars.start), range.end.min(row.chars.end));
            if from >= to {
                continue;
            }
            let (x0, x1) = (self.x_of(from, index), self.x_of(to, index));
            let (y0, y1) = (self.origin.y + row.top, self.origin.y + row.top + self.row_height);
            quads.push([pos2(x0, y0), pos2(x1, y0), pos2(x1, y1), pos2(x0, y1)]);
        }
        quads
    }

    /// Paint the text, upright in the box and turned onto the field.
    fn paint(&self, painter: &egui::Painter) {
        let Some(cell) = self.cell else {
            self.frame.paint_galley(painter, self.origin, self.galley.clone(), Color32::BLACK);
            return;
        };
        for (i, c) in self.shown.chars().enumerate() {
            let glyph = painter.layout_no_wrap(c.to_string(), FontId::proportional(self.font), Color32::BLACK);
            let x = self.origin.x + i as f32 * cell + (cell - glyph.size().x) / 2.0;
            self.frame.paint_galley(painter, pos2(x, self.origin.y), glyph, Color32::BLACK);
        }
    }
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
struct FieldWheelStyle {
    #[style(metrics)]
    metrics: Metrics,
}

/// Route the vertical wheel to the overflowing widget through the same wheel service as the page.
#[derive(craft::ui::contract::Component)]
#[component(canvas_control, unregistered)]
struct FieldWheel<'a> {
    #[common]
    common: Common,
    layout: &'a mut FieldLayout,
}

impl Component for FieldWheel<'_> {
    const ROLE: Role = Role::None;
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    const SHOWS_LABEL: bool = false;
    type Style = FieldWheelStyle;
    type Output = Response;

    fn style(_: &StyleCx<'_>, _: FieldWheelStyleKey) -> FieldWheelStyle {
        FieldWheelStyle { metrics: Metrics::new() }
    }

    fn sense(&self) -> Sense {
        Sense::WHEEL_Y
    }

    fn wheel_notch(&self) -> WheelNotch {
        WheelNotch::Points(self.layout.row_height)
    }

    fn update(&mut self, cx: &mut Cx<'_, Self>) {
        if let Some(wheel) = cx.take_wheel() {
            self.layout.scroll_by(-wheel.scroll.y);
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Response {
        cx.response.clone()
    }
}

/// A focused field's draft as the framework's text editor sees it.
struct FieldHost<'a> {
    ctx: egui::Context,
    /// The canvas view that maps the box's screen points to the document units the editor works in.
    view: CanvasView,
    field: &'a FormField,
    widget: &'a FormWidget,
    geo: Geometry,
    /// How a field that does not scroll lays its text out: an edit keeps no more than fits.
    room: Option<form_appearance::TextBox>,
    /// The real draft, which a password field's layout shows as bullets.
    text: &'a mut String,
    /// The caret as the editor last had it, which the layout keeps in view.
    caret: usize,
    scroll: Option<f32>,
    laid: Option<FieldLayout>,
}

impl FieldHost<'_> {
    /// Run `read` on the layout of the draft as it is and the canvas view.
    fn with<R>(&mut self, read: impl FnOnce(&FieldLayout, &CanvasView) -> R) -> R {
        let laid = self
            .laid
            .get_or_insert_with(|| FieldLayout::build(&self.ctx, self.field, self.widget, self.geo, self.text.as_str(), self.caret, self.scroll));
        read(laid, &self.view)
    }

    /// A point of the upright box, in document units.
    fn doc(laid: &FieldLayout, view: &CanvasView, p: Pos2) -> Point {
        view.to_doc(laid.frame.on_screen(p))
    }
}

impl TextEditorHost for FieldHost<'_> {
    fn text(&self) -> &str {
        self.text
    }

    fn replace(&mut self, range: Range<usize>, text: &str, _kind: EditKind) -> Option<TextReplacement> {
        let len = self.text.chars().count();
        if range.start > range.end || range.end > len {
            return None;
        }
        let byte = |s: &str, at: usize| s.char_indices().nth(at).map_or(s.len(), |(b, _)| b);
        // The framework drops a refused replace whole, so a paste keeps the part that fits here.
        let room = self.field.max_len.map_or(usize::MAX, |max| max.saturating_sub(len - range.len()));
        let insert: String = text.chars().take(room).collect();
        let before = self.text.clone();
        let mut after = before.clone();
        after.replace_range(byte(&before, range.start)..byte(&before, range.end), &insert);
        if after != before
            && let Some(room) = &self.room
        {
            after = room.fitted_edit(&before, &after).0;
        }
        if after == before && insert.chars().count() < text.chars().count() {
            return None;
        }
        // The editor puts the caret after the chars kept, not after the whole `text` it gave.
        let kept = after.chars().count().saturating_sub(len - range.len()).min(text.chars().count());
        *self.text = after;
        self.laid = None;
        let end = range.start + kept;
        Some(TextReplacement::new(range.start..end, TextSelection::caret_at(end)))
    }

    fn hit(&mut self, at: Point) -> (usize, usize) {
        self.with(|laid, view| laid.hit_box(laid.frame.in_box(view.to_screen(at))))
    }

    fn caret(&mut self, offset: usize, affinity: CaretAffinity) -> Option<CaretLine> {
        self.with(|laid, view| {
            let [top, bottom] = laid.caret_box(offset, caret_rows::row_at(&laid.row_chars(), offset, affinity));
            Some(CaretLine::new(Self::doc(laid, view, top), Self::doc(laid, view, bottom)))
        })
    }

    fn selection_quads(&mut self, range: Range<usize>) -> Vec<[Point; 4]> {
        self.with(|laid, view| laid.quads(range).into_iter().map(|q| q.map(|p| Self::doc(laid, view, p))).collect())
    }

    fn underline_segments(&mut self, range: Range<usize>) -> Vec<[Point; 2]> {
        self.with(|laid, view| {
            laid.quads(range).into_iter().map(|[_, _, right, left]| [Self::doc(laid, view, left), Self::doc(laid, view, right)]).collect()
        })
    }

    fn lines(&mut self) -> Vec<HostLine> {
        let text: Vec<char> = self.text.chars().collect();
        self.with(|laid, view| {
            laid.rows
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let line: String = text.get(row.chars.clone()).unwrap_or_default().iter().collect();
                    let start = laid.x_of(row.chars.start, index);
                    let xs: Vec<f32> = row.chars.clone().chain([row.chars.end]).map(|at| laid.x_of(at, index)).collect();
                    let positions = xs.iter().take(row.chars.len()).map(|x| view.doc_len(x - start) as f32).collect();
                    let widths = xs.windows(2).map(|pair| view.doc_len(pair[1] - pair[0]) as f32).collect();
                    let (top, bottom) = (laid.origin.y + row.top, laid.origin.y + row.top + laid.row_height);
                    let corners = [pos2(start, top), pos2(laid.x_of(row.chars.end, index), bottom)].map(|p| Self::doc(laid, view, p));
                    let rect = Rect::from_two_pos(pos2(corners[0].x as f32, corners[0].y as f32), pos2(corners[1].x as f32, corners[1].y as f32));
                    let baseline = Self::doc(laid, view, pos2(start, top + laid.row_height * 0.8)).y as f32;
                    let run = HostRun::new(0..line.len(), false, positions, widths);
                    HostLine::new(line, row.chars.clone(), rect, baseline, vec![run])
                })
                .collect()
        })
    }

    fn line_range(&mut self, line: usize) -> Range<usize> {
        self.with(|laid, _| laid.rows.get(line.min(laid.last_row())).map_or(0..0, |row| row.chars.clone()))
    }

    fn line_step(&mut self, offset: usize, affinity: CaretAffinity, lines: i32) -> (usize, CaretAffinity) {
        self.with(|laid, _| {
            let chars = laid.row_chars();
            let row = caret_rows::row_at(&chars, offset, affinity);
            let target = (row as i64 + i64::from(lines)).clamp(0, laid.last_row() as i64) as usize;
            let Some(line) = laid.rows.get(target) else { return (offset, affinity) };
            let at = laid.hit_box(pos2(laid.x_of(offset, row), laid.origin.y + line.top + laid.row_height / 2.0)).0;
            (at, caret_rows::affinity_on(&chars, at, target))
        })
    }

    fn line_edge(&mut self, offset: usize, affinity: CaretAffinity, end: bool) -> (usize, CaretAffinity) {
        self.with(|laid, _| {
            let chars = laid.row_chars();
            let row = caret_rows::row_at(&chars, offset, affinity);
            let at = chars.get(row).map_or(offset, |range| if end { range.end } else { range.start });
            (at, caret_rows::affinity_on(&chars, at, row))
        })
    }
}

/// The char offset in the focused field's draft under the screen point `at`: where a press on the
/// field puts the caret, and a drag from it moves it to. The field part captures the press, so the
/// editor never sees it; this is the one mapping from a point to the draft.
///
/// `at` is in the page's view space, as `PageXform::screen_to_view` gives it.
///
/// PLAN: takes the context as a leading argument because the layout needs the fonts; pdf-forms-w7's `press_offset` (`forms_ui.rs:384`) calls it without one and must pass its `ui.ctx()`.
#[allow(clippy::too_many_arguments)]
pub(super) fn offset_at(
    ctx: &egui::Context,
    session: &PageSession,
    form: &[FormField],
    info: &DocInfo,
    field: usize,
    widget: usize,
    at: Pos2,
    geo: PageGeometry<'_>,
) -> usize {
    let Some(focus) = session.forms.focus.as_ref() else { return 0 };
    let Some(f) = form.get(field) else { return 0 };
    let Some(w) = f.widgets.get(widget) else { return 0 };
    let Some(page) = w.page else { return 0 };
    let Some(xf) = session.page_xform(page, geo) else { return 0 };
    let rect = widget_rect(&xf, info, page, w.rect);
    let frame = TextFrame::of(&xf, info, page, w, rect);
    let laid =
        FieldLayout::build(ctx, f, w, Geometry { frame, zoom: xf.zoom() }, &focus.text, focus.selection.caret, focus.scroll_y.map(|y| y * xf.zoom()));
    laid.hit_box(frame.in_box(at)).0
}

/// Show the session of the focused field for this pass: the editor over a Text field or an editable
/// combo box, the drop-down list of a combo box and the calendar of a date field. The session ends
/// by queuing its edit in `session.pending_edit` (a commit), by moving to another field, or by
/// dropping the draft.
///
/// Returns the editor's id when one was shown: it takes the key focus over when the focus arrives on
/// the field's page part (Tab, a click or a focus request), so the keys and typing reach the text.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    ui: &mut egui::Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    doc: &Document,
    form: &[FormField],
    info: &DocInfo,
    today: (i64, u32, u32),
    pages: PageGeometry<'_>,
) -> Option<egui::Id> {
    let focus = session.forms.focus.as_ref()?;
    let Some(f) = focused_field(focus, form) else {
        session.forms.focus = None;
        return None;
    };
    let widget = focus.widget;
    let w = f.widgets.get(widget)?;
    let page = w.page?;
    let xf = session.page_xform(page, pages)?;
    let rect = widget_rect(&xf, info, page, w.rect);
    let zoom = xf.zoom();
    let geo = Geometry { frame: TextFrame::of(&xf, info, page, w, rect), zoom };
    if f.read_only() || w.read_only {
        return None;
    }
    let combo = f.kind == FormFieldKind::Combo;
    let types = f.kind == FormFieldKind::Text || (combo && editable_combo(f));
    let mut ended = None;
    let mut shown = None;
    if types {
        let room = (f.kind == FormFieldKind::Text && f.has(field_flags::DO_NOT_SCROLL)).then(|| doc.field_text_box(&focus.name, widget)).flatten();
        let focus = session.forms.focus.as_mut()?;
        let Focus { text, selection, scroll_y, drag_moved_caret, .. } = focus;
        let dragged = std::mem::take(drag_moved_caret);
        let multiline = f.kind == FormFieldKind::Text && f.has(field_flags::MULTILINE);
        let scrollable = multiline && !f.has(field_flags::DO_NOT_SCROLL);
        let layout = FieldLayout::build(ui.ctx(), f, w, geo, text, selection.caret, scroll_y.map(|y| y * zoom));
        let clip = rect.intersect(body.rect).intersect(ui.clip_rect());
        // PLAN: paints through an egui `Painter` with black text, as pdf-forms-w7's `paint_page` does; both move to the `Draw` tokens and the field's `/DA` colour together.
        let painter = ui.painter_at(clip);
        painter.rect_filled(rect, CornerRadius::ZERO, FIELD_FILL);
        // The field being typed in carries a blue border, as production draws it.
        painter.rect_stroke(rect, CornerRadius::ZERO, egui::Stroke::new(1.5, FOCUS_BLUE), egui::StrokeKind::Inside);
        layout.paint(&painter);
        let painted_scroll = layout.scroll;
        let mut host = FieldHost {
            ctx: ui.ctx().clone(),
            view: body.view,
            field: f,
            widget: w,
            geo,
            room,
            text,
            caret: selection.caret,
            scroll: scrollable.then_some(painted_scroll),
            laid: Some(layout),
        };
        let editor = TextEditor::new(f.name.clone(), &mut host, Bind::bound(selection))
            .id_salt((f.obj, widget))
            .mode(if multiline { EditorMode::FieldLines } else { EditorMode::FieldLine })
            .esc_commits(false)
            // The field's part handed the editor the focus: going back there when the session ends would open the
            // field again, so an ended session leaves the focus as production does.
            .returns_focus(false);
        let editor = if f.has(field_flags::PASSWORD) { editor.masked() } else { editor };
        let out = ui
            .push_id((&f.name, f.obj, widget), |ui| {
                ui.shrink_clip_rect(clip);
                editor.show_at(ui, rect)
            })
            .inner;
        if scrollable {
            // Navigation and Select All may leave the selection unchanged after wheel scrolling.
            let select_all = ui.ctx().data(|data| data.get_temp(egui::Id::unique(SELECT_ALL_SHORTCUT)).unwrap_or(false));
            let navigated = focus::is_focused(ui.ctx(), out.response.id)
                && (select_all
                    || ui.input(|input| {
                        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Home, PageDown, PageUp};
                        [ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Home, PageDown, PageUp].into_iter().any(|key| input.key_pressed(key))
                    }));
            let layout = host.laid.get_or_insert_with(|| FieldLayout::build(ui.ctx(), f, w, geo, host.text, selection.caret, Some(painted_scroll)));
            // The editor also registers for the wheel when it holds focus. Register the
            // scroll region after it so the router gives the wheel to this region first.
            if layout.max_scroll > 0.0 && clip.is_positive() {
                FieldWheel { common: Common::new(), layout }.id_salt((f.obj, widget)).show_at(ui, clip);
            }
            if out.changed || out.selection_changed || navigated || dragged {
                layout.reveal_caret(selection.caret, selection.affinity);
            }
            *scroll_y = Some(layout.scroll / zoom);
            if layout.scroll != painted_scroll || out.changed {
                ui.ctx().request_repaint();
            }
        }
        ended = out.ended;
        shown = Some(out.response.id);
    }
    match ended {
        Some(EditorEnd::Commit) => commit(session, form),
        Some(EditorEnd::Next) => {
            session.pending_edit = super::tab_to_next_field(session, info, form, f, widget, true, pages);
            session.forms.refocus = true;
        }
        Some(EditorEnd::Previous) => {
            session.pending_edit = super::tab_to_next_field(session, info, form, f, widget, false, pages);
            session.forms.refocus = true;
        }
        Some(EditorEnd::Cancel) => session.forms.focus = None,
        // `EditorEnd` is non-exhaustive: an end this code does not know leaves the session open.
        Some(_) | None => {}
    }
    let Some(focus) = session.forms.focus.as_mut() else { return shown };
    let was_open = focus.list_open;
    // A list box is picked from in place on the page, so only a combo box has a drop-down list.
    let picked = if combo { super::choice_list(ui, f, rect, zoom, &mut focus.list_open) } else { None };
    let list_closed = combo && !types && was_open && !focus.list_open;
    let date = match &f.actions.format {
        pdfcraft_engine::form_scripts::Format::Date(fmt) if types => super::calendar(ui, rect, &focus.text, fmt, today, &mut focus.calendar_open),
        _ => None,
    };
    if let Some(i) = picked {
        session.pending_edit = Some(list_pick_edit(form, f, vec![i]));
        session.forms.focus = None;
    } else if list_closed {
        session.forms.focus = None;
    } else if let Some(text) = date {
        focus.text = text;
        commit(session, form);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 200 x 25 pt comb field of 10 cells holding `ABCDEFGHIJ`, with one widget on page 0.
    fn comb() -> FormField {
        let obj = pdfcraft_cos::ObjRef::new(4, 0);
        FormField {
            name: "comb".into(),
            obj,
            kind: FormFieldKind::Text,
            value: vec!["ABCDEFGHIJ".into()],
            default: Vec::new(),
            flags: field_flags::COMB,
            max_len: Some(10),
            options: Vec::new(),
            selected: Vec::new(),
            single_value_is_array: false,
            da: "/Helv 10 Tf 0 g".into(),
            quadding: 0,
            tooltip: None,
            widgets: vec![FormWidget {
                mouse_up_script: None,
                mouse_down: false,
                obj,
                page: Some(0),
                rect: [20.0, 20.0, 220.0, 45.0],
                on_state: None,
                state: None,
                tab: 0,
                locked: false,
                hidden: false,
                read_only: false,
                rotation: 0,
                caption: None,
                list: None,
                round: false,
            }],
            actions: Default::default(),
            button: None,
        }
    }

    /// The editor's combs are the appearance's: `W / n` wide from the field's left edge, at every zoom (#10242).
    #[test]
    fn the_editor_lays_combs_out_as_the_appearance_does() {
        let f = comb();
        let ctx = egui::Context::default();
        ctx.begin_pass(egui::RawInput::default());
        for zoom in [1.0_f32, 4.0] {
            let upright = Rect::from_min_size(pos2(50.0, 30.0), vec2(200.0 * zoom, 25.0 * zoom));
            let frame = TextFrame { upright, turn: 0 };
            let laid = FieldLayout::build(&ctx, &f, &f.widgets[0], Geometry { frame, zoom }, "ABCDEFGHIJ", 10, None);
            let cell = laid.cell.unwrap_or(0.0);
            for i in 0..10 {
                let centre = laid.x_of(i, 0) + cell / 2.0 - upright.min.x;
                let page = (i as f32 + 0.5) * (200.0 * zoom / 10.0);
                assert!((centre - page).abs() < 0.01, "zoom {zoom}, comb {i}: editor {centre}, appearance {page}");
            }
        }
        ctx.end_pass().textures_delta.clear();
    }
}
