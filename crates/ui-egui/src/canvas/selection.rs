use super::{Arc, DocInfo, DocView, Edit, PageGeometry, PageSession, PageText, Pos2, Range, Rect, comments};
use crate::QuickTool;
use craft::behavior::kurbo::{self, Point};
use craft::behavior::{IconId, Input, Selection, Sense};
use craft::pages::ui::{PageBody, PageTextSource, PageTexts, PlacedPage, TextSelection, TextSpan as FwSpan};
use craft::ui::buttons::IconButton;
use craft::ui::canvas_controls::TaskBar;
use craft::ui::contract::{Access, Common, Component, Cx, MeasureCx, PaintUi, Props as _, Role, Show as _};
use craft::ui::primitives::{Draw, PaintShape};
use craft::ui::style::{ComponentStyle, Metrics, StyleColor, StyleCx};
use pdfcraft_render::text::selection::{Selected, SelectionLayout, TextQuad};
use pdfcraft_render::text::{FURNITURE_REACH, furniture, without_furniture};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// The text layer of a page that could not be read: a page with nothing to select, which a selection across
/// pages passes over.
static NO_TEXT: PageText = PageText { glyphs: Vec::new(), line_of: Vec::new(), space_before: Vec::new(), truncated: false };

/// One page's extracted text as the framework's selection tool reads it. The tool works in the page as shown (the view
/// rotation applied, `PlacedPage::to_page`); the text layer is in view space, which the rotation leaves unturned, so
/// points and rectangles are mapped between the two here, along with `f32` to `f64`.
pub(crate) struct AppText<'a> {
    text: &'a PageText,
    layout: Option<&'a SelectionLayout>,
    /// The view rotation in degrees, 0 to 359.
    rotation: i32,
    /// The page's size in view space.
    size: (f64, f64),
    /// The pages read so far up to [`FURNITURE_REACH`] either side, with their sizes: what tells this page's furniture.
    neighbors: Vec<(usize, &'a PageText, [f32; 2])>,
    /// The page furniture a selection across pages leaves out, found at most once per pass.
    furniture: std::cell::OnceCell<Vec<Range<usize>>>,
    bottom: f32,
}

/// The cutoff in native page view space. Turning the view keeps the same document footer.
pub(crate) fn selection_bottom(height: f32, percent: u8) -> f32 {
    if percent == 0 || height <= 0.0 { f32::INFINITY } else { height * f32::from(100u8.saturating_sub(percent)) / 100.0 }
}

impl<'a> AppText<'a> {
    /// The layer `text` of a page `size` points large in view space, shown turned by `rotation` degrees.
    pub(crate) fn new(text: &'a PageText, rotation: i32, size: (f32, f32), footer_percent: u8) -> Self {
        Self {
            text,
            layout: None,
            neighbors: Vec::new(),
            furniture: std::cell::OnceCell::new(),
            bottom: selection_bottom(size.1, footer_percent),
            rotation: rotation.rem_euclid(360),
            size: (f64::from(size.0), f64::from(size.1)),
        }
    }

    fn keep(&self, mut glyphs: Vec<usize>) -> Vec<usize> {
        if self.bottom.is_finite() {
            glyphs.retain(|&i| self.text.glyphs.get(i).is_some_and(|g| g.above(self.bottom)));
        }
        glyphs
    }

    /// A point of the page as shown, in view space.
    fn to_view(&self, p: Point) -> (f32, f32) {
        let (w, h) = self.size;
        let (x, y) = match self.rotation {
            90 => (p.y, h - p.x),
            180 => (w - p.x, h - p.y),
            270 => (w - p.y, p.x),
            _ => (p.x, p.y),
        };
        (x as f32, y as f32)
    }

    /// A point of view space, in the page as shown.
    fn to_shown(&self, x: f32, y: f32) -> Point {
        let (w, h) = self.size;
        let (x, y) = (f64::from(x), f64::from(y));
        match self.rotation {
            90 => Point::new(h - y, x),
            180 => Point::new(w - x, h - y),
            270 => Point::new(y, w - x),
            _ => Point::new(x, y),
        }
    }

    fn shown_rect(&self, r: [f32; 4]) -> kurbo::Rect {
        kurbo::Rect::from_points(self.to_shown(r[0], r[1]), self.to_shown(r[2], r[3]))
    }

    /// A rectangle of the page as shown, in view space as `[x0, y0, x1, y1]`.
    pub(crate) fn view_rect(&self, r: kurbo::Rect) -> [f32; 4] {
        let (a, b) = (self.to_view(Point::new(r.x0, r.y0)), self.to_view(Point::new(r.x1, r.y1)));
        [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
    }

    fn resolve(&self, selection: &TextSelection, page: usize) -> Option<Selected> {
        let rows = match selection.span {
            FwSpan::Column { from, to, .. } if page == selection.page => Some(self.glyphs_in(kurbo::Rect::from_points(from, to))),
            FwSpan::Run { anchor, head, head_page, end_x: Some(x), .. } if page == selection.page && page == head_page => {
                if let Some(pieces) = self.adjusted(*selection) {
                    return Some(pieces);
                }
                self.rows_between(anchor, head, x)
            }
            _ => None,
        };
        if let Some(rows) = rows {
            return Some(match self.layout {
                Some(layout) => layout.whole_cluster_rows(rows),
                None => Selected::Rows(rows),
            });
        }
        let range = self.whole_clusters(selection.glyphs_on(page, self)?);
        // Across pages, the text carried on from page to page is read without the running heads, folios and notices of
        // the pages it passes; a furniture line the selection starts or ends on stays.
        if let FwSpan::Run { anchor, head, head_page, .. } = selection.span
            && head_page != selection.page
        {
            let kept: Vec<usize> = [(selection.page, anchor), (head_page, head)].into_iter().filter(|&(p, _)| p == page).map(|(_, g)| g).collect();
            let size = [self.size.0 as f32, self.size.1 as f32];
            let furniture = self.furniture.get_or_init(|| {
                let mut lines = furniture(page, self.text, size, &self.neighbors);
                if let Some(layout) = self.layout {
                    lines.retain(|line| !layout.is_table_at(line.start));
                }
                lines
            });
            let pieces = without_furniture(range.clone(), furniture, &kept);
            if pieces.len() != 1 || pieces.first() != Some(&range) {
                return Some(Selected::Flow(pieces));
            }
        }
        Some(Selected::Range(range))
    }

    fn whole_clusters(&self, range: Range<usize>) -> Range<usize> {
        match self.layout {
            Some(layout) => layout.whole_clusters(range),
            None => range,
        }
    }

    /// Keep a single character step in the same paragraph across a margin note.
    pub(crate) fn step(&self, before: TextSelection, after: &mut TextSelection) {
        if let FwSpan::Run { head: from, head_page, .. } = before.span
            && let FwSpan::Run { anchor, ref mut head, .. } = after.span
            && head_page == before.page
            && let Some(next) = self.layout.and_then(|layout| layout.skip_interruption(anchor, from, *head))
        {
            *head = next;
        }
    }

    /// Word drags and Shift+Arrow supply exact glyph endpoints. Resolve them
    /// directly so a nearby glyph cannot replace either endpoint.
    pub(crate) fn adjusted(&self, selection: TextSelection) -> Option<Selected> {
        let FwSpan::Run { anchor, head, head_page, .. } = selection.span else { return None };
        if selection.page != head_page {
            return None;
        }
        let layout = self.layout?;
        if let Some(cells) = layout.table_cells(anchor, head) {
            return Some(cells);
        }
        let flow = layout.flow_of(anchor)?;
        if layout.flow_of(head)? != flow {
            return None;
        }
        let range = self.whole_clusters(selection.glyphs_on(selection.page, self)?);
        let parts = layout.flow_ranges(flow, range);
        (parts.len() > 1).then_some(Selected::Flow(parts))
    }

    /// The focus, reading flow and resolved glyphs of a same-page drag.
    pub(crate) fn focus(&self, at: Point, anchor: usize, active: Option<usize>) -> Option<(usize, Option<usize>, Option<Selected>)> {
        let (x, y) = self.to_view(at);
        let Some(layout) = self.layout else { return Some((self.text.nearest_above(x, y, self.bottom)?, None, None)) };
        let (mut hit, mut selected) = layout.drag(self.text, anchor, [x, y], active)?;
        if !self.text.glyphs[hit.glyph].above(self.bottom) {
            let flow = active.or_else(|| layout.flow_of(anchor))?;
            let nearest = layout.last_above(self.text, flow, self.bottom).or_else(|| self.text.nearest_above(x, y, self.bottom))?;
            let [x0, y0, x1, y1] = self.text.glyphs[nearest].rect;
            (hit, selected) = layout.drag(self.text, anchor, [(x0 + x1) / 2.0, (y0 + y1) / 2.0], active)?;
        }
        self.text.glyphs[hit.glyph].above(self.bottom).then_some((hit.glyph, Some(hit.flow), Some(selected)))
    }
}

impl PageTextSource for AppText<'_> {
    fn glyph_count(&self) -> usize {
        self.text.glyphs.len()
    }

    fn glyph_at(&self, p: Point) -> Option<usize> {
        let (x, y) = self.to_view(p);
        self.layout
            .and_then(|layout| layout.inside(self.text, [x, y]))
            .filter(|&i| self.text.glyphs[i].above(self.bottom))
            .or_else(|| self.text.nearest_above(x, y, self.bottom))
    }

    fn glyph_box_at(&self, p: Point) -> Option<usize> {
        let (x, y) = self.to_view(p);
        if let Some(layout) = self.layout {
            return layout.inside(self.text, [x, y]).filter(|&i| self.text.glyphs[i].above(self.bottom));
        }
        self.text.glyph_at(x, y).filter(|&i| self.text.glyphs[i].above(self.bottom))
    }

    fn line_rects(&self, glyphs: Range<usize>) -> Vec<kurbo::Rect> {
        self.text.line_rects_above(self.whole_clusters(glyphs), self.bottom).into_iter().map(|r| self.shown_rect(r)).collect()
    }

    fn glyphs_in(&self, rect: kurbo::Rect) -> Vec<usize> {
        self.keep(self.text.glyphs_in(self.view_rect(rect)))
    }

    fn word_at(&self, glyph: usize) -> Option<Range<usize>> {
        let (first, last) = self.text.word_at(glyph)?;
        let range = first..last.saturating_add(1);
        Some(self.whole_clusters(range))
    }

    fn line_at(&self, glyph: usize) -> Option<Range<usize>> {
        self.text.line_at(glyph).map(|(first, last)| first..last.saturating_add(1))
    }

    fn text_of(&self, glyphs: Range<usize>) -> String {
        self.text.text_above(glyphs, self.bottom)
    }

    fn column_text(&self, glyphs: &[usize]) -> String {
        if self.bottom.is_infinite() { self.text.column_text(glyphs) } else { self.text.column_text(&self.keep(glyphs.to_vec())) }
    }

    /// What a drag over table rows selects by rows, not reading order's detour down each column. Rows run along the
    /// text layer's x axis, which a quarter turn of the view makes the shown y axis: only an unturned or half-turned
    /// page has an `end_x` to take.
    fn rows_between(&self, anchor: usize, head: usize, end_x: f64) -> Option<Vec<usize>> {
        let x = match self.rotation {
            0 => end_x,
            180 => self.size.0 - end_x,
            _ => return None,
        };
        self.text.visual_between(anchor, head, Some(x as f32)).map(|glyphs| self.keep(glyphs))
    }
}

/// The text layers of a document's pages for the selection tool, built per pass from what the view has read.
pub(crate) struct DocTexts<'a> {
    pages: HashMap<usize, AppText<'a>>,
}

impl<'a> DocTexts<'a> {
    /// The layers in `texts`, shown turned by `rotation`, with `sizes` the pages' sizes in view space. A page in
    /// `failed` has an empty layer: nothing is selected on it, and it does not hold a copy back.
    // PLAN: the decisions give `new(texts, rotation, sizes)`; `failed` is added so failed pages stay out of a copy.
    pub(crate) fn new(
        texts: &'a HashMap<usize, Arc<PageText>>,
        failed: &HashSet<usize>,
        rotation: impl Into<i32>,
        sizes: &[(f32, f32)],
        footer_percent: u8,
    ) -> Self {
        let rotation = rotation.into();
        let size = |page: usize| sizes.get(page).copied().unwrap_or_default();
        let mut pages: HashMap<usize, AppText<'a>> = texts.iter().map(|(&p, t)| (p, AppText::new(t, rotation, size(p), footer_percent))).collect();
        for (&p, layer) in &mut pages {
            layer.neighbors = (p.saturating_sub(FURNITURE_REACH)..=p.saturating_add(FURNITURE_REACH))
                .filter(|&q| q != p)
                .filter_map(|q| texts.get(&q).map(|t| (q, &**t, [size(q).0, size(q).1])))
                .collect();
        }
        for &p in failed {
            pages.entry(p).or_insert_with(|| AppText::new(&NO_TEXT, rotation, size(p), footer_percent));
        }
        Self { pages }
    }

    pub(crate) fn with_layouts(mut self, indices: &'a HashMap<usize, SelectionLayout>) -> Self {
        for (&page, layer) in &mut self.pages {
            layer.layout = indices.get(&page);
        }
        self
    }

    /// Page `page`'s layer, with its mappings to view space.
    pub(crate) fn app(&self, page: usize) -> Option<&AppText<'a>> {
        self.pages.get(&page)
    }
}

/// Per-gesture state keyed to the framework selection, which retains the public anchor and focus.
#[derive(Default)]
pub(crate) struct PointerSelection {
    pub(crate) dragged: bool,
    pub(crate) active: Option<(usize, usize, Option<usize>)>,
    pub(crate) current: Option<(TextSelection, Selected)>,
    pub(crate) before: Option<(TextSelection, Selected)>,
}

impl PointerSelection {
    fn pieces(&self, selection: &TextSelection, page: usize) -> Option<&Selected> {
        let (key, pieces) = self.current.as_ref()?;
        (key == selection && selection.page == page).then_some(pieces)
    }

    fn resolved_on(&self, selection: &TextSelection, page: usize, app: &AppText<'_>) -> Option<Cow<'_, Selected>> {
        let mut selected = match self.pieces(selection, page) {
            Some(pieces) => Some(Cow::Borrowed(pieces)),
            None => app.resolve(selection, page).map(Cow::Owned),
        }?;
        if app.bottom.is_finite() {
            selected.to_mut().retain_above(app.text, app.bottom);
        }
        Some(selected)
    }

    fn quads_on(&self, selection: &TextSelection, page: usize, app: &AppText<'_>) -> Vec<TextQuad> {
        self.resolved_on(selection, page, app).map(|pieces| pieces.quads(app.text)).unwrap_or_default()
    }

    pub(crate) fn paint(&self, draw: &Draw<'_>, fill: StyleColor, pages: &[PlacedPage], texts: &DocTexts<'_>, selection: &TextSelection) {
        for placed in pages {
            if !selection.pages().contains(&placed.page) {
                continue;
            }
            let Some(app) = texts.app(placed.page) else { continue };
            let (top, bottom) = placed.band;
            let band = egui::Rect::from_min_max(
                Pos2::new(placed.rect.min.x, placed.rect.min.y + top),
                Pos2::new(placed.rect.max.x, placed.rect.min.y + bottom),
            );
            draw.clipped(band, |draw| {
                for quad in self.quads_on(selection, placed.page, app) {
                    let screen = quad.map(|[x, y]| placed.to_screen(app.to_shown(x, y)));
                    draw.fill(&PaintShape::Polygon(screen.to_vec()), fill);
                }
            });
        }
    }

    fn text(&self, selection: &TextSelection, texts: &DocTexts<'_>) -> Option<String> {
        let mut out = String::new();
        for page in selection.pages() {
            let app = texts.app(page)?;
            let Some(pieces) = self.resolved_on(selection, page, app) else { continue };
            let part = pieces.text(app.text);
            if !part.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&part);
            }
        }
        Some(out)
    }

    pub(crate) fn rects_on(&self, selection: &TextSelection, page: usize, app: &AppText<'_>) -> Vec<kurbo::Rect> {
        self.quads_on(selection, page, app)
            .into_iter()
            .map(|quad| {
                let [first, rest @ ..] = quad.map(|[x, y]| app.to_shown(x, y));
                rest.into_iter().fold(kurbo::Rect::from_points(first, first), |r, point| r.union_pt(point))
            })
            .collect()
    }
}

/// Selection display while the active canvas tool does not paint its own selection.
#[derive(craft::ui::contract::Component)]
#[component(canvas_control, unregistered)]
pub(super) struct SelectionOverlay<'a> {
    #[common]
    common: Common,
    pages: &'a [PlacedPage],
    texts: &'a DocTexts<'a>,
    pointer: &'a PointerSelection,
    selection: &'a TextSelection,
}

impl<'a> SelectionOverlay<'a> {
    pub(super) fn new(pages: &'a [PlacedPage], texts: &'a DocTexts<'a>, pointer: &'a PointerSelection, selection: &'a TextSelection) -> Self {
        Self { common: Common::new(), pages, texts, pointer, selection }
    }
}

#[derive(Clone, Debug, PartialEq, ComponentStyle)]
#[non_exhaustive]
pub struct SelectionOverlayStyle {
    #[style(metrics)]
    metrics: Metrics,
    fill: StyleColor,
}

impl Component for SelectionOverlay<'_> {
    const ROLE: Role = Role::None;
    const INPUT: Input = Input::Display;
    const PARTS: bool = false;
    const STOPS: bool = false;
    const OVERLAYS: bool = false;
    const SHOWS_LABEL: bool = false;
    type Style = SelectionOverlayStyle;
    type Output = egui::Response;

    fn style(cx: &StyleCx<'_>, _: SelectionOverlayStyleKey) -> SelectionOverlayStyle {
        SelectionOverlayStyle { metrics: Metrics::new(), fill: cx.color(cx.tokens.color.state.text_selection) }
    }

    fn measure(&mut self, _: &MeasureCx<'_, Self>) -> egui::Vec2 {
        egui::Vec2::ZERO
    }

    fn sense(&self) -> Sense {
        Sense::empty()
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        self.pointer.paint(&ui.draw(), cx.style.fill, self.pages, self.texts, self.selection);
    }

    fn access(&self, access: &mut Access, _: &Cx<'_, Self>) {
        access.role(Role::None);
    }

    fn finish(self, cx: Cx<'_, Self>) -> egui::Response {
        cx.response.clone()
    }
}

impl PageTexts for DocTexts<'_> {
    fn page(&self, page: usize) -> Option<&dyn PageTextSource> {
        self.pages.get(&page).map(|t| t as &dyn PageTextSource)
    }
}

/// What [`DocView::tool_marks`] gives a marking tool.
#[derive(Debug, PartialEq)]
pub(crate) enum ToolMarks {
    /// Nothing to mark now (perhaps later, once the selection's pages are read).
    None,
    /// (page, quads) for each page the selection covers: mark them all, in one undo step. Then
    /// the page the selection ends on, where the drag finished ([`DocView::selection_marks_edit`]).
    Marks(Vec<(usize, Vec<[f64; 8]>)>, usize),
    /// The selection covers a page whose text could not be read: not marked, say why.
    Unreadable,
}

/// Reading-order text from glyph `start.1` on page `start.0` to glyph `end.1` on page `end.0`,
/// both included, `start` first: what a reading-order selection covers, which a copy reads off
/// the UI thread too ([`crate::state::DocumentCopyJob::of_selection`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextSpan {
    pub(crate) start: (usize, usize),
    pub(crate) end: (usize, usize),
}

impl TextSpan {
    /// Include facing-page evidence even when the selection starts or ends mid-document.
    pub(crate) fn context_pages(self, count: usize) -> Range<usize> {
        let reach = if self.start.0 == self.end.0 { 0 } else { FURNITURE_REACH };
        self.start.0.saturating_sub(reach)..self.end.0.saturating_add(reach + 1).min(count)
    }

    /// The glyphs covered on `page`, which has `len` glyphs: the rest of the first page, every
    /// page between whole, the last page up to its end glyph. `None` off its pages.
    pub(crate) fn on(&self, page: usize, len: usize) -> Option<Range<usize>> {
        if page < self.start.0 || page > self.end.0 {
            return None;
        }
        let from = if page == self.start.0 { self.start.1.min(len) } else { 0 };
        let to = if page == self.end.0 { self.end.1.saturating_add(1).min(len) } else { len };
        (from < to).then_some(from..to)
    }
}

/// A reading-order selection's ends in reading order; `None` for a column selection.
fn reading_span(selection: &TextSelection) -> Option<TextSpan> {
    let FwSpan::Run { anchor, head, head_page, .. } = selection.span else { return None };
    // (page, glyph) pairs compare in reading order.
    let (start, end) = if (selection.page, anchor) <= (head_page, head) {
        ((selection.page, anchor), (head_page, head))
    } else {
        ((head_page, head), (selection.page, anchor))
    };
    Some(TextSpan { start, end })
}

/// The page the selection ends on, where its drag finished: a reading-order selection's head page, a column
/// selection's own page.
fn head_page_of(selection: &TextSelection) -> usize {
    match selection.span {
        FwSpan::Run { head_page, .. } => head_page,
        _ => selection.page,
    }
}

/// The pages' sizes in view space, which the text layers are mapped by.
fn page_sizes(info: &DocInfo) -> Vec<(f32, f32)> {
    info.pages.iter().map(|p| (p.width, p.height)).collect()
}

// The selection's state lives in the page session, which the page body works on while the page view holds the view
// state; the view's methods below delegate to it.
impl PageSession {
    /// The text layers read so far, shown turned by `rotation`, with `sizes` the pages' sizes in view space.
    pub(crate) fn doc_texts(&self, rotation: u16, sizes: &[(f32, f32)]) -> DocTexts<'_> {
        DocTexts::new(&self.texts, &self.text_failed, rotation, sizes, self.selection_footer_percent).with_layouts(&self.selection_layouts)
    }

    /// Find may paint text even inside the selection exclusion margin.
    pub(super) fn find_texts(&self, rotation: u16, sizes: &[(f32, f32)]) -> DocTexts<'_> {
        DocTexts::new(&self.texts, &self.text_failed, rotation, sizes, 0).with_layouts(&self.selection_layouts)
    }

    /// The text selection as markup quadrilaterals in user space, one entry per page with
    /// selected text: (page, quads). Empty when there is nothing to mark yet.
    pub(crate) fn selection_quads(&self, info: &DocInfo, rotation: u16) -> Vec<(usize, Vec<[f64; 8]>)> {
        let Some(s) = self.text.selection else { return Vec::new() };
        if self.selection_unread(info.pages.len()) {
            return Vec::new();
        }
        let sizes = page_sizes(info);
        let texts = self.doc_texts(rotation, &sizes);
        s.pages()
            .filter_map(|p| {
                let page = info.pages.get(p)?;
                let app = texts.app(p)?;
                let quads: Vec<[f64; 8]> = self
                    .pointer_selection
                    .quads_on(&s, p, app)
                    .into_iter()
                    .map(|q| {
                        // Glyphs wind round their perimeter, from the leading corner of the edge
                        // towards the next line. PDF markup uses the opposing edge first, in Z order.
                        let [a, b, c, d] = [3, 2, 0, 1].map(|i| page.view_to_user(q[i][0], q[i][1]).map(f64::from));
                        [a[0], a[1], b[0], b[1], c[0], c[1], d[0], d[1]]
                    })
                    .collect();
                (!quads.is_empty()).then_some((p, quads))
            })
            .collect()
    }

    /// Drops the selection, with the bar and the marks that waited on it.
    pub(crate) fn clear_selection(&mut self) {
        self.text.selection = None;
        self.pointer_selection = PointerSelection::default();
        self.actions_dismissed = None;
        self.marks_waiting = None;
    }

    /// The selection and the facing pages needed to classify its running heads and folios.
    pub(super) fn selection_pages(&self, count: usize) -> Range<usize> {
        let Some(s) = self.text.selection else { return 0..0 };
        reading_span(&s).map_or_else(|| s.page..s.page.saturating_add(1), |span| span.context_pages(count))
    }

    fn selection_unread(&self, count: usize) -> bool {
        self.selection_pages(count).any(|p| !self.texts.contains_key(&p) && !self.text_failed.contains(&p))
    }

    /// Whether the selection covers a page whose text could not be read ([`DocView::selection_has_unreadable_page`]).
    fn selection_has_unreadable_page(&self) -> bool {
        self.text.selection.is_some_and(|s| s.pages().any(|p| self.text_failed.contains(&p)))
    }

    /// What a marking tool marks for the text selection, with the pages placed by `geo`
    /// ([`DocView::tool_marks`]).
    pub(crate) fn tool_marks(
        &mut self,
        tool: QuickTool,
        finished: bool,
        page: Option<usize>,
        whole: bool,
        info: &DocInfo,
        geo: PageGeometry<'_>,
    ) -> ToolMarks {
        let Some(sel) = self.text.selection else {
            self.marks_waiting = None;
            return ToolMarks::None;
        };
        if finished {
            self.marks_waiting = Some((tool, sel, page));
        }
        let Some((pending, selection, pressed)) = self.marks_waiting else { return ToolMarks::None };
        if pending != tool || selection != sel {
            // The selection or the tool changed: the wait is over, so a drag passing back through
            // the selection it was for doesn't mark it before it is released.
            self.marks_waiting = None;
            return ToolMarks::None;
        }
        if tool == QuickTool::Redact && !finished && self.mark_gesture != Default::default() {
            return ToolMarks::None;
        }
        if whole && self.selection_has_unreadable_page() {
            self.marks_waiting = None;
            return ToolMarks::Unreadable;
        }
        let marks = self.selection_quads(info, geo.rotation);
        if marks.is_empty() {
            if !self.selection_unread(info.pages.len()) {
                self.marks_waiting = None;
            }
            return ToolMarks::None;
        }
        let redact = tool == QuickTool::Redact;
        let required = if redact { pressed } else { page };
        if required.is_some_and(|page| !marks.iter().any(|(p, _)| *p == page)) {
            // Markup is offered once per visible page. A redaction, in contrast, must
            // include its original press page even after waiting for another layer.
            if redact {
                self.marks_waiting = None;
            }
            return ToolMarks::None;
        }
        self.marks_waiting = None;
        ToolMarks::Marks(marks, head_page_of(&sel))
    }

    /// The edit adding what a tool marks on a text selection ([`DocView::selection_marks_edit`]).
    pub(crate) fn selection_marks_edit(&mut self, edits: Vec<Edit>, head: usize) -> Option<Edit> {
        let edit = one_undo_step(edits);
        self.marks_across_pages = matches!(edit, Some(Edit::Batch { .. })).then_some(head);
        edit
    }
}

impl DocView {
    /// The text layers the view has read, for the selection tool and what reads its selection.
    pub(crate) fn doc_texts(&self) -> DocTexts<'_> {
        self.session.doc_texts(self.view.rotation, &self.page_sizes)
    }

    /// A selection missing text or facing-page context. Copy reads it off the UI
    /// thread ([`crate::state::DocumentCopyJob::of_selection`]) rather than copying short or nothing.
    pub(crate) fn selection_waits_for_text(&self) -> Option<TextSpan> {
        let span = reading_span(&self.session.text.selection?)?;
        self.session.selection_unread(self.page_count()).then_some(span)
    }

    /// What a marking tool (a markup tool, Redact) marks for the text selection a drag, a
    /// multi-click or picking the tool just finished (`finished`): (page, quads) for every page
    /// the selection covers, as [`Self::selection_quads`], returned once: from one of its pages
    /// (`Some(page)`, called for each page drawn) or from anywhere (`None`). While a page it
    /// covers is still to be read, or none of its pages is drawn, nothing is marked yet: the
    /// selection is remembered with the tool and marked on a later frame, as long as neither has
    /// changed meanwhile. With `whole`, a selection over a page whose text could not be read is
    /// refused instead ([`Self::selection_has_unreadable_page`]).
    pub(crate) fn tool_marks(&mut self, tool: QuickTool, finished: bool, page: Option<usize>, whole: bool, info: &DocInfo) -> ToolMarks {
        let geo = PageGeometry { sizes: &self.page_sizes, rotation: self.view.rotation, viewport: self.viewport };
        self.session.tool_marks(tool, finished, page, whole, info, geo)
    }

    /// The edit adding what a tool marks on a text selection, one edit per page, as one undo
    /// step ([`one_undo_step`]). Across pages it is marked as such for `apply_edit`
    /// ([`Self::marks_across_pages`]), with `head`, the page the selection ends on, which it
    /// follows up as one markup: other batches of comments (Redact's page range or search) are
    /// not followed up.
    pub(crate) fn selection_marks_edit(&mut self, edits: Vec<Edit>, head: usize) -> Option<Edit> {
        self.session.selection_marks_edit(edits, head)
    }

    pub(crate) fn clear_selection(&mut self) {
        self.session.clear_selection();
    }

    /// The text selection as markup quadrilaterals in user space when all of it is on `page` and
    /// read, else `None`.
    pub(crate) fn selection_quads_on(&self, info: &DocInfo, page: usize) -> Option<Vec<[f64; 8]>> {
        let marks = self.session.selection_quads(info, self.view.rotation);
        let Ok([(p, quads)]) = <[_; 1]>::try_from(marks) else { return None };
        (p == page).then_some(quads)
    }

    /// Select text on `page` from glyph `from` to glyph `to` (tests and automation).
    pub fn select_text(&mut self, page: usize, from: usize, to: usize) {
        self.session.all_text = false;
        self.session.pointer_selection = PointerSelection::default();
        self.session.text.selection = Some(TextSelection::new(page, FwSpan::run(from, page, to)));
    }

    /// Screen position of the centre of glyph `glyph` on `page`, if that page is on screen and its
    /// text layer is loaded (used by UI tests and automation to aim pointer input).
    pub fn glyph_screen_pos(&self, page: usize, glyph: usize) -> Option<Pos2> {
        self.glyph_screen_rect(page, glyph).map(|r| r.center())
    }

    /// The screen rectangle of glyph `glyph` on `page`, when the page is on screen.
    pub fn glyph_screen_rect(&self, page: usize, glyph: usize) -> Option<Rect> {
        let xf = self.page_xform(page)?;
        let g = self.session.texts.get(&page)?.glyphs.get(glyph)?;
        Some(xf.view_rect(g.rect))
    }

    /// The selected text: of the pages read so far, after Select All of the document (Copy reads
    /// the others, [`DocView::pages_without_text`]). A selection across pages has each page's
    /// part on a line of its own, as Select All of the document does.
    pub fn selected_text(&self) -> Option<String> {
        if self.session.all_text {
            return Some(self.whole_text(&HashMap::new())).filter(|x| !x.is_empty());
        }
        if self.session.selection_unread(self.page_count()) {
            return None;
        }
        self.session.pointer_selection.text(&self.session.text.selection?, &self.doc_texts()).filter(|x| !x.is_empty())
    }

    /// The selection's page, its text layer and the selected glyphs in copy order, for Copy with
    /// formatting. `None` after Select All of the document, for a column selection or a table's
    /// rows, which copy plain text (rows and tab-separated cells are not paragraphs), and for a
    /// selection across pages, whose formatted copy would hold one page of it: it copies plain
    /// text, every page's.
    pub(crate) fn selected_glyphs(&self) -> Option<(usize, Arc<PageText>, Vec<usize>)> {
        if self.session.all_text {
            return None;
        }
        let s = self.session.text.selection.filter(|s| s.pages().start() == s.pages().end())?;
        let t = self.session.texts.get(&s.page)?;
        let texts = self.doc_texts();
        let pieces = self.session.pointer_selection.resolved_on(&s, s.page, texts.app(s.page)?)?;
        match pieces.as_ref() {
            Selected::Rows(_) | Selected::Table(_) => None,
            pieces => Some((s.page, t.clone(), pieces.glyphs())),
        }
    }

    /// Select every page without navigating; shared by Organize and the Pages sidebar.
    pub fn select_all_pages(&mut self) -> bool {
        let anchor = (self.page_count > 0).then_some(self.view.current);
        self.selected = Selection::new((0..self.page_count).collect(), anchor, anchor);
        !self.selected.items.is_empty()
    }

    /// Select all words on the current page, or every page in Organize.
    pub fn select_all(&mut self) -> bool {
        if self.organize {
            return self.select_all_pages();
        }
        // Scrolling continuously, Select All takes the whole document's text (#2639); one page at
        // a time, the page shown.
        // Like the page's, true once some text is selected: the pages whose text isn't read yet are
        // read when the selection is copied.
        if self.continuous() && self.page_count > 1 {
            self.session.pointer_selection = PointerSelection::default();
            self.session.text.selection = None;
            self.session.all_text = true;
            return self.selected_text().is_some();
        }
        let page = self.view.current;
        let Some(t) = self.session.texts.get(&page) else { return false };
        let height = self.page_sizes.get(page).map_or(0.0, |s| s.1);
        let bottom = selection_bottom(height, self.session.selection_footer_percent);
        let mut eligible = t.glyphs.iter().enumerate().filter(|(_, g)| g.above(bottom));
        let Some((first, _)) = eligible.next() else { return false };
        let last = eligible.next_back().map_or(first, |(i, _)| i);
        self.session.all_text = false;
        self.session.pointer_selection = PointerSelection::default();
        self.session.text.selection = Some(TextSelection::new(page, FwSpan::run(first, page, last)));
        true
    }

    /// Pages whose text [`DocView::whole_text`] still needs: not read yet, nor failed.
    pub(crate) fn pages_without_text(&self) -> Vec<usize> {
        (0..self.page_count).filter(|p| !self.session.texts.contains_key(p) && !self.session.text_failed.contains(p)).collect()
    }

    /// The whole document's text in page order, one page after another on new lines, from the
    /// pages' text read so far and `more` (pages read for this, keyed by page).
    pub(crate) fn whole_text(&self, more: &HashMap<usize, Arc<PageText>>) -> String {
        let mut out = String::new();
        for p in 0..self.page_count {
            let Some(t) = self.session.texts.get(&p).or_else(|| more.get(&p)) else { continue };
            let height = self.page_sizes.get(p).map_or(0.0, |s| s.1);
            let text = t.text_above(0..t.glyphs.len(), selection_bottom(height, self.session.selection_footer_percent));
            if text.is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&text);
        }
        out
    }
}

#[derive(Clone, Copy)]
enum SelectionAction {
    Note,
    Markup(comments::CommentTool),
    Replace,
    Copy,
}

/// Edits that each add a page's part of something marked on a text selection, as one undo step:
/// the edit itself for one page, a batch named like it for several. For edits whose label has no
/// hole (adding a comment), so the batch's name is a wording the catalogues translate.
pub(crate) fn one_undo_step(mut edits: Vec<Edit>) -> Option<Edit> {
    if edits.len() <= 1 {
        return edits.pop();
    }
    let label = edits.first()?.label().wording.to_owned();
    Some(Edit::Batch { label, edits })
}

/// Where the selection bar goes: next to the selected text where the drag ended, which is on
/// screen, as a zero-width edge at the endpoint of the page rect as shown. Forward, the right
/// edge of the last rectangle on the head's page; backward (the head is earlier in reading order
/// than the anchor, on the same page or across pages), the left edge of the first one on the
/// head's page. Otherwise (a column, or nothing selected on the head's page) the right edge of
/// the last rectangle on the last page with text selected.
fn bar_anchor(selection: &TextSelection, texts: &DocTexts<'_>, pointer: &PointerSelection) -> Option<(usize, kurbo::Rect)> {
    let at_head = || {
        let FwSpan::Run { anchor, head, head_page, .. } = selection.span else { return None };
        let backward = (head_page, head) < (selection.page, anchor);
        let rects = pointer.rects_on(selection, head_page, texts.app(head_page)?);
        let rect = if backward { rects.first() } else { rects.last() }?;
        let x = if backward { rect.x0 } else { rect.x1 };
        Some((head_page, kurbo::Rect::new(x, rect.y0, x, rect.y1)))
    };
    at_head().or_else(|| {
        selection.pages().rev().find_map(|p| {
            let rects = pointer.rects_on(selection, p, texts.app(p)?);
            let rect = rects.last()?;
            Some((p, kurbo::Rect::new(rect.x1, rect.y0, rect.x1, rect.y1)))
        })
    })
}

/// Actions on an existing text selection, next to the selected words. Returns whether Copy was chosen; the caller
/// copies once the session borrow ends. It works on the page session, as the page body does, and takes the view's
/// `rotation` for where the words are shown.
// PLAN: pdf-canvas-w8's body calls `selection_bar(ui, body, session, info, prefs, may_mark, can_copy)`; `rotation`
// (`cx.rotation`) goes after `info`.
#[allow(clippy::too_many_arguments)]
pub(super) fn selection_bar(
    ui: &mut egui::Ui,
    body: &PageBody<'_>,
    session: &mut PageSession,
    info: &DocInfo,
    rotation: u16,
    prefs: &comments::CommentPrefs,
    can_comment: bool,
    can_copy: bool,
) -> bool {
    // An inline note draft may stay open after focus returns to the page.
    if body.pass.is_some_and(|p| p.press.phase.button_down()) || ui.ctx().text_edit_focused() || session.comments.composer.is_some() {
        return false;
    }
    let Some(selection) = session.text.selection else {
        session.actions_dismissed = None;
        return false;
    };
    if session.actions_dismissed == Some(selection) || session.selection_unread(info.pages.len()) {
        return false;
    }
    let sizes = page_sizes(info);
    let anchor = {
        let texts = session.doc_texts(rotation, &sizes);
        if session.pointer_selection.text(&selection, &texts).is_none_or(|t| t.is_empty()) {
            return false;
        }
        let Some((page, last)) = bar_anchor(&selection, &texts, &session.pointer_selection) else { return false };
        let Some(placed) = body.pages.iter().find(|p| p.page == page) else { return false };
        let corners = [Point::new(last.x0, last.y0), Point::new(last.x1, last.y0), Point::new(last.x1, last.y1), Point::new(last.x0, last.y1)];
        let screen = corners.map(|c| placed.to_screen(c));
        if !body.rect.intersects(egui::Rect::from_points(&screen)) {
            return false;
        }
        screen.map(|p| body.view.to_doc(p)).to_vec()
    };
    // A comment or a replacement sits on one page: across pages, only markup and Copy.
    let across_pages = selection.pages().start() != selection.pages().end();
    let mut chosen = None;
    TaskBar::fixed(tl!("Selection"), &anchor).compact(true).show(ui, body.rect, |ui, _| {
        for (icon, label, action) in [
            (comments::CommentTool::Note.icon(), tl!("Add comment"), SelectionAction::Note),
            (comments::CommentTool::Highlight.icon(), tl!("Highlight"), SelectionAction::Markup(comments::CommentTool::Highlight)),
            (comments::CommentTool::Underline.icon(), tl!("Underline"), SelectionAction::Markup(comments::CommentTool::Underline)),
            (comments::CommentTool::StrikeOut.icon(), tl!("Strikethrough"), SelectionAction::Markup(comments::CommentTool::StrikeOut)),
            (comments::CommentTool::ReplaceText.icon(), tl!("Replace text"), SelectionAction::Replace),
        ] {
            let one_page_only = matches!(action, SelectionAction::Note | SelectionAction::Replace);
            let enabled = can_comment && !(across_pages && one_page_only);
            if IconButton::new(IconId::new(icon)).label(label).enabled(enabled).show(ui).clicked() {
                chosen = Some(action);
            }
        }
        if IconButton::new(IconId::new("copy")).label(tl!("Copy")).enabled(can_copy).show(ui).clicked() {
            chosen = Some(SelectionAction::Copy);
        }
    });
    let Some(action) = chosen else { return false };
    if let SelectionAction::Copy = action {
        // Copying closes the bar but keeps the words selected, for ⌘C or a second action.
        session.actions_dismissed = Some(selection);
        return true;
    }
    let marks = session.selection_quads(info, rotation);
    if marks.is_empty() {
        return false;
    }
    match action {
        SelectionAction::Note | SelectionAction::Replace => {
            // Disabled across pages (above).
            let Ok([(page, quads)]) = <[_; 1]>::try_from(marks) else { return false };
            let last = quads.last().copied().unwrap_or_default();
            let at = [last[2].max(last[6]), last[1].max(last[3])];
            session.clear_selection();
            let kind = if matches!(action, SelectionAction::Replace) {
                session.comments.replace = Some(quads);
                comments::ComposerKind::Replace
            } else {
                comments::ComposerKind::TextNote { quads }
            };
            session.comments.composer = Some(comments::Composer { page, at, kind, text: String::new(), focus: true });
        }
        SelectionAction::Markup(tool) => {
            // Every markup button carries a markup tool; anything else adds nothing.
            let Some(kind) = tool.markup() else { return false };
            session.clear_selection();
            let edits = marks.into_iter().map(|(page, quads)| {
                Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
                    page,
                    shape: pdfcraft_engine::Shape::TextMarkup { kind, quads },
                    style: prefs.style(tool),
                    contents: String::new(),
                    author: prefs.author.clone(),
                })
            });
            session.pending_edit = session.selection_marks_edit(edits.collect(), head_page_of(&selection));
        }
        // Copy is dispatched through the app after the view borrow ends.
        SelectionAction::Copy => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of lines `(text, y)` at the left margin, one 6-point glyph per character on a 10-point em.
    fn lines(rows: &[(&str, f32)]) -> PageText {
        let mut text = PageText::default();
        for (n, (line, y)) in rows.iter().enumerate() {
            for (k, c) in line.chars().enumerate() {
                let x = 60.0 + 6.0 * k as f32;
                let rect = [x, *y, x + 6.0, y + 10.0];
                let quad = [[x, y + 10.0], [x + 6.0, y + 10.0], [x + 6.0, *y], [x, *y]];
                text.glyphs.push(pdfcraft_render::TextGlyph { text: c.to_string(), rect, quad, direction: [1.0, 0.0] });
                text.line_of.push(n as u32);
                text.space_before.push(false);
            }
        }
        text
    }

    /// A selection across pages reads the text carried on from one page to the next without the running head and folio
    /// of the pages it passes; a selection on one page keeps them.
    #[test]
    fn a_selection_across_pages_leaves_out_their_furniture() {
        let page = |body: &str, folio: &str| Arc::new(lines(&[("RUNNING HEAD", 30.0), (body, 300.0), (folio, 750.0)]));
        let texts = HashMap::from([(0, page("First page", "1 MAGAZINE")), (1, page("Second page", "2 MAGAZINE")), (2, page("Third", "3 MAGAZINE"))]);
        let doc = DocTexts::new(&texts, &HashSet::new(), 0, &[(600.0, 800.0); 3], 0);
        let body = "RUNNING HEAD".len();
        let across = TextSelection::new(0, FwSpan::run(body, 1, body + "Second page".len() - 1));
        assert_eq!(PointerSelection::default().text(&across, &doc).as_deref(), Some("First page\nSecond page"));
        let within = TextSelection::new(0, FwSpan::run(0, 0, texts[&0].glyphs.len() - 1));
        assert_eq!(PointerSelection::default().text(&within, &doc).as_deref(), Some("RUNNING HEAD\nFirst page\n1 MAGAZINE"));
    }

    #[test]
    fn footer_margin_keeps_rotated_hits_and_selection_rectangles_with_the_body() {
        let glyph = |word: &str, y: f32| pdfcraft_render::TextGlyph {
            text: word.to_owned(),
            rect: [10., y, 20., y + 8.],
            quad: [[10., y], [20., y], [20., y + 8.], [10., y + 8.]],
            direction: [1., 0.],
        };
        let text = PageText {
            glyphs: vec![glyph("First", 50.), glyph("Footer", 93.), glyph("Last", 67.)],
            line_of: vec![0, 1, 2],
            space_before: vec![false; 3],
            truncated: false,
        };
        let layer = AppText::new(&text, 90, (200., 100.), 10);
        let footer = layer.to_shown(15., 97.);
        assert_eq!(layer.glyph_box_at(footer), None);
        assert_eq!(layer.glyph_at(footer), Some(2));
        assert_eq!(layer.focus(footer, 0, None).unwrap().0, 2);
        let page = layer.shown_rect([0., 0., 200., 100.]);
        assert_eq!(layer.glyphs_in(page), [0, 2]);
        assert_eq!(layer.line_rects(0..3), [layer.shown_rect(text.glyphs[0].rect), layer.shown_rect(text.glyphs[2].rect)]);
        assert_eq!(layer.text_of(0..3), "First\nLast");
        assert_eq!(AppText::new(&text, 90, (200., 200.), 10).text_of(0..3), text.text_of(0..3));
    }

    #[test]
    fn excluded_footer_cannot_take_a_drag_into_the_longer_column() {
        let mut text = lines(&[
            ("A paragraph begins here.", 20.),
            ("It continues down here.", 34.),
            ("And finishes here.", 48.),
            ("The right column starts.", 20.),
            ("It has a longer story.", 34.),
            ("It continues here.", 48.),
            ("More text in the right.", 62.),
            ("Right column ends here.", 76.),
            ("Footer", 94.),
        ]);
        for (g, &line) in text.glyphs.iter_mut().zip(&text.line_of) {
            let dx = match line {
                3..=7 => 155.,
                8 => 100.,
                _ => continue,
            };
            g.rect[0] += dx;
            g.rect[2] += dx;
            for p in &mut g.quad {
                p[0] += dx;
            }
        }
        let layout = SelectionLayout::new(&text);
        let mut app = AppText::new(&text, 0, (400., 110.), 18);
        app.layout = Some(&layout);
        let (head, _, selection) = app.focus(Point::new(192., 99.), 0, None).unwrap();
        assert_eq!(text.line_of[head], 2);
        assert!(selection.unwrap().text(&text).ends_with("finishes here."));
        let (_, right, _) = app.focus(Point::new(220., 81.), 0, None).unwrap();
        let (head, _, selection) = app.focus(Point::new(192., 99.), 0, right).unwrap();
        assert_eq!(text.line_of[head], 7);
        assert!(selection.unwrap().text(&text).ends_with("Right column ends here."));
    }

    fn margin_note() -> egui_kittest::Harness<'static, crate::PdfCraftApp> {
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400., 900.)).with_step_dt(1.0 / 60.0).build_eframe(|cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            let mut app = crate::PdfCraftApp::for_unit_tests();
            let bytes = app.session.create_blank(400., 400., 1).unwrap();
            app.open_bytes(&cc.egui_ctx, "note.pdf", None, bytes.as_ref().clone()).unwrap();
            app
        });
        h.run_steps(5);
        let mut t = lines(&[
            ("The paragraph begins on this line", 60.),
            ("and runs through the next line,", 74.),
            ("A note", 84.),
            ("then continues below the margin", 88.),
            ("and finishes on its fourth line.", 102.),
        ]);
        for i in t.find("A note")[0].clone() {
            t.glyphs[i].rect[0] += 240.;
            t.glyphs[i].rect[2] += 240.;
            for p in &mut t.glyphs[i].quad {
                p[0] += 240.;
            }
        }
        let v = &mut h.state_mut().views[0];
        v.session.selection_layouts.insert(0, SelectionLayout::new(&t));
        v.session.texts.insert(0, Arc::new(t));
        h
    }

    fn note_drag(h: &mut egui_kittest::Harness<'static, crate::PdfCraftApp>, from: usize, to: usize, words: bool) {
        let v = &h.state().views[0];
        let start = v.glyph_screen_pos(0, from).unwrap();
        let finish = v.glyph_screen_pos(0, to).unwrap();
        let clicks = [(start, true), (start, false), (start, true), (finish, false)];
        for &(pos, pressed) in &clicks[if words { 0 } else { 2 }..] {
            h.hover_at(pos);
            h.run_steps(1);
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(2);
        }
    }

    fn note_selection(app: &crate::PdfCraftApp) -> (String, Vec<usize>, Vec<[f64; 8]>) {
        let v = &app.views[0];
        let quads = v.selection_quads_on(&app.session.get(v.id).unwrap().info, 0).unwrap();
        (v.selected_text().unwrap(), v.selected_glyphs().unwrap().2, quads)
    }

    #[test]
    fn shift_arrows_skip_the_note_at_a_line_boundary() {
        let mut h = margin_note();
        let first = h.state().views[0].session.texts[&0].find("then continues")[0].start;
        note_drag(&mut h, 0, first, false);
        let before = note_selection(h.state());
        assert!(before.0.ends_with("next line,\nt") && !before.0.contains("A note"));
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
        h.run_steps(2);
        let after = note_selection(h.state());
        assert_eq!(after.0, before.0.strip_suffix("\nt").unwrap());
        assert_eq!(after.1, before.1[..before.1.len() - 1]);
        assert_eq!(after.2, before.2[..before.2.len() - 1]);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowRight);
        h.run_steps(2);
        assert_eq!(note_selection(h.state()), before);
    }

    #[test]
    fn word_drags_skip_the_same_note_as_plain_drags_in_both_directions() {
        let mut h = margin_note();
        let last = h.state().views[0].session.texts[&0].find("fourth line")[0].end - 1;
        note_drag(&mut h, 0, last, false);
        let expected = note_selection(h.state());
        assert!(expected.0.starts_with("The ") && expected.0.ends_with("fourth line") && !expected.0.contains("A note"));
        for (from, to) in [(1, last - 1), (last - 1, 1)] {
            let mut h = margin_note();
            note_drag(&mut h, from, to, true);
            assert_eq!(note_selection(h.state()), expected);
        }
    }

    #[test]
    fn shift_left_shortens_a_drag_without_selecting_the_margin_note() {
        let mut h = margin_note();
        let end = h.state().views[0].session.texts[&0].glyphs.len() - 1;
        let finish = h.state().views[0].glyph_screen_pos(0, end).unwrap();
        note_drag(&mut h, 0, end, false);
        let before = h.state().views[0].selected_text().unwrap();
        assert!(before.starts_with("The paragraph") && before.ends_with("fourth line.") && !before.contains("A note"), "{before:?}");
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
        h.run_steps(2);
        let v = &h.state().views[0];
        assert_eq!(v.selected_text().as_deref(), before.strip_suffix('.'));
        let quads = v.selection_quads_on(&h.state().session.get(v.id).unwrap().info, 0).unwrap();
        assert_eq!(quads.len(), 4);
        assert!(quads.iter().all(|q| q[2] < 300.));
        h.run_steps(45);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: finish, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT });
            h.run_steps(1);
        }
        assert_eq!(h.state().views[0].selected_text(), Some(before));
    }

    #[test]
    fn find_paints_a_whole_cluster_and_keeps_the_exact_match_range() {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(300.0, 400.0, 1).unwrap();
        app.open_bytes(&egui::Context::default(), "find.pdf", None, bytes.as_ref().clone()).unwrap();
        let session = &mut app.views.last_mut().unwrap().session;
        let t = Arc::new(lines(&[("e\u{301}x", 380.)]));
        session.selection_footer_percent = 10;
        session.selection_layouts.insert(0, SelectionLayout::new(&t));
        session.texts.insert(0, t.clone());
        let marks = session.find_texts(0, &[(300., 400.)]);
        let page = marks.app(0).unwrap();
        let matched = t.find("e")[0].clone();
        assert_eq!(matched, 0..1);
        assert_eq!(page.line_rects(matched), [page.shown_rect([60., 380., 72., 390.])]);
    }

    #[test]
    fn failed_select_all_keeps_the_drag_on_the_previous_page() {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(300.0, 400.0, 2).unwrap();
        app.open_bytes(&egui::Context::default(), "blank.pdf", None, bytes.as_ref().clone()).unwrap();
        let v = &mut app.views[0];
        v.view.continuous = false;
        v.session.texts.insert(0, Arc::new(lines(&[("ABCDE", 40.0)])));
        let drag = TextSelection::new(0, FwSpan::run(0, 0, 4));
        v.session.text.selection = Some(drag);
        v.session.pointer_selection.current = Some((drag, Selected::Flow(vec![0..2, 4..5])));
        v.view.current = 1;
        let before = v.selected_text().unwrap();
        assert!(!v.select_all());
        assert_eq!(v.selected_text(), Some(before));
    }

    #[test]
    fn repeating_table_headers_are_content_in_both_copy_paths() {
        use crate::state::DocumentCopyJob;
        use craft::host::queue::Cancel;
        let mut app = crate::PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(300., 400., 3).unwrap();
        app.open_bytes(&egui::Context::default(), "table.pdf", None, bytes.as_ref().clone()).unwrap();
        let v = &mut app.views[0];
        let doc = app.session.get(v.id).unwrap();
        let mut text = lines(&[("HEAD", 4.), ("ABC", 24.), ("123", 38.), ("456", 52.), ("Body", 100.)]);
        for row in text.glyphs[4..13].chunks_mut(3) {
            for (i, glyph) in row.iter_mut().enumerate() {
                let dx = 40. * i as f32;
                glyph.rect[0] += dx;
                glyph.rect[2] += dx;
                for p in &mut glyph.quad {
                    p[0] += dx;
                }
            }
        }
        let text = Arc::new(text);
        for p in 0..2 {
            v.session.selection_layouts.insert(p, SelectionLayout::new(&text));
            v.session.texts.insert(p, text.clone());
        }
        assert!(v.session.selection_layouts[&1].is_table_at(4));
        v.session.text.selection = Some(TextSelection::new(0, FwSpan::run(13, 1, 16)));
        let span = v.selection_waits_for_text().unwrap();
        let deferred = DocumentCopyJob::of_selection(v, doc, Default::default(), span).text(&Cancel::new());
        v.session.texts.insert(2, Arc::new(PageText::default()));
        let expected = Some("Body\nABC\n123\n456\nBody");
        assert_eq!((v.selected_text().as_deref(), deferred.as_deref()), (expected, expected));
    }

    #[test]
    fn copying_across_facing_pages_is_independent_of_cached_neighbors() {
        use crate::{PdfCraftApp, state::DocumentCopyJob};
        use craft::host::queue::Cancel;
        let mut pdf =
            pdfcraft_testkit::Pdf::new().obj("<< /Type /Catalog /Pages 2 0 R >>").obj("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>");
        for content in 8..12 {
            pdf = pdf.obj(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 7 0 R >> >> /Contents {content} 0 R >>"
            ));
        }
        pdf = pdf.obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        for (i, footer) in ["7 JOURNAL", "OTHER", "9 JOURNAL", "OTHER"].iter().enumerate() {
            pdf = pdf.stream("", format!("BT /F1 12 Tf 20 240 Td (Body {i}) Tj 0 -215 Td ({footer}) Tj ET"));
        }
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&egui::Context::default(), "facing.pdf", None, pdf.build()).unwrap();
        let v = app.views.last_mut().unwrap();
        let doc = app.session.get(v.id).unwrap();
        let mut renderer = pdfcraft_render::PageRenderer::new(doc.display.clone(), Default::default());
        let mut read = |p| Arc::new(renderer.selection_page(p, None).unwrap().0);
        v.session.texts = HashMap::from([(1, read(1)), (2, read(2)), (3, read(3))]);
        v.session.text.selection = Some(TextSelection::new(2, FwSpan::run(0, 3, 5)));
        let span = v.selection_waits_for_text().unwrap();
        let cold = DocumentCopyJob::of_selection(v, doc, Default::default(), span).text(&Cancel::new());
        assert_eq!(v.tool_marks(QuickTool::Redact, true, Some(2), true, &doc.info), ToolMarks::None);
        assert!(v.session.selection_quads(&doc.info, 0).is_empty());
        assert_eq!(v.selected_text(), None);
        assert_eq!(super::super::text_demand(v, 2..4, false).1, [0, 1, 2, 3]);
        v.session.texts.insert(0, read(0));
        v.session.mark_gesture = crate::tools::redact_ui::tool::AreaMarkGesture::Box;
        assert_eq!(v.tool_marks(QuickTool::Redact, false, None, true, &doc.info), ToolMarks::None);
        v.session.mark_gesture = Default::default();
        let ToolMarks::Marks(marks, head) = v.tool_marks(QuickTool::Redact, false, None, true, &doc.info) else {
            panic!("waiting redaction was lost")
        };
        assert_eq!(head, 3);
        assert_eq!(marks.len(), 2);
        assert!(marks.iter().all(|(_, quads)| quads.len() == 1), "only body lines should be marked: {marks:?}");
        assert_eq!(v.tool_marks(QuickTool::Redact, false, None, true, &doc.info), ToolMarks::None);
        assert_eq!(v.session.selection_quads(&doc.info, 0), marks);
        assert!(v.selection_waits_for_text().is_none());
        assert_eq!(cold.as_deref(), Some("Body 2\nBody 3"));
        assert_eq!(cold, v.selected_text());
        v.session.text.selection = Some(TextSelection::new(3, FwSpan::run(5, 2, 0)));
        assert_eq!(v.session.selection_quads(&doc.info, 0), marks);
        v.session.texts.remove(&0);
        let tool = QuickTool::Comment(comments::CommentTool::Highlight);
        assert_eq!(v.tool_marks(tool, true, None, false, &doc.info), ToolMarks::None);
        v.session.texts.insert(0, read(0));
        assert_eq!(v.tool_marks(tool, false, None, false, &doc.info), ToolMarks::Marks(marks, 2));

        // A web copy with both visible pages ready but a facing page still unread.
        use craft::host::{
            ManualJobs, Wake,
            queue::{JobQueue, QueueOptions},
        };
        v.session.texts.remove(&0);
        let options = QueueOptions { lanes: 0, ..Default::default() };
        app.text_copies = JobQueue::new(Arc::new(ManualJobs::new()), Wake::none(), options);
        let ctx = egui::Context::default();
        app.clipboard = crate::app::web_clipboard(&ctx);
        assert!(app.copy_selected_text(0));
        app.drain_text_copies(&ctx, true);
        ctx.output(|output| {
            assert!(matches!(output.commands.as_slice(), [egui::OutputCommand::CopyText(text)] if Some(text) == cold.as_ref()));
        });
    }

    #[test]
    fn a_redaction_rejected_on_its_press_page_stays_rejected() {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        let bytes = app.session.create_blank(400., 400., 2).unwrap();
        app.open_bytes(&egui::Context::default(), "two.pdf", None, bytes.as_ref().clone()).unwrap();
        let v = app.views.last_mut().unwrap();
        let doc = app.session.get(v.id).unwrap();
        v.session.texts.insert(0, Arc::new(lines(&[("ABCDE", 40.)])));
        v.session.text.selection = Some(TextSelection::new(0, FwSpan::run(0, 0, 4)));
        assert_eq!(v.tool_marks(QuickTool::Redact, true, Some(1), true, &doc.info), ToolMarks::None);
        assert_eq!(v.tool_marks(QuickTool::Redact, false, None, true, &doc.info), ToolMarks::None);
    }

    /// A selection that covers a page whose text is not read yet gives no text: a copy waits instead of copying short.
    #[test]
    fn selected_text_is_none_while_a_covered_page_is_unread() {
        let mut texts = HashMap::new();
        texts.insert(0, Arc::new(PageText { glyphs: Vec::new(), line_of: Vec::new(), space_before: Vec::new(), truncated: false }));
        let sizes = [(300.0, 200.0); 2];
        let selection = TextSelection::new(0, FwSpan::run(0, 1, 0));
        let doc = DocTexts::new(&texts, &HashSet::new(), 0, &sizes, 0);
        assert_eq!(selection.unread_pages(&doc), vec![1]);
        assert_eq!(PointerSelection::default().text(&selection, &doc), None);
        let failed = HashSet::from([1]);
        let doc = DocTexts::new(&texts, &failed, 0, &sizes, 0);
        assert!(selection.unread_pages(&doc).is_empty(), "a page that failed is not waited for");
    }
}
