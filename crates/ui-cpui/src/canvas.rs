//! The page view: the pages, how the view reacts to the pointer and the keyboard, and how it is
//! painted.
//!
//! The pages are drawn by App::paint through a custom area, because cpui's canvas painter
//! cannot blit an image. Every picture is rasterized on the CPU by the document's render pool at
//! the device scale, so it lands on the screen pixel for pixel.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use cpui::{Color, Font, Frame, Key, Rect, Sizing, Ui};
use pdfcraft_engine::{Document, Session, rect_quad};
use pdfcraft_render::{LinkTarget, PageInfo};

use crate::annotate::Draft;
use crate::files;
use crate::geometry;
use crate::render_cache::{Purpose, RasterKey, requests_for};
use crate::tab::{Selection, Stamp, Tab};
use crate::text::{fill, found, tr};
use crate::tools;
use crate::view::{Layout, MIN_ZOOM, PageLayout, Placement, ZoomMode};

/// The tag of the page view's custom area.
pub const CANVAS_TAG: u32 = 1;
/// How long the view waits for another frame while pictures are on their way.
const POLL: Duration = Duration::from_millis(16);
/// How far the pointer may travel between two presses and still count as a double click.
const CLICK_SLOP: f32 = 4.0;
/// How long two presses may be apart and still count as a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How far one arrow key scrolls.
const KEY_SCROLL: f32 = 48.0;

const PAPER: Color = Color::hex(0xffffff);
const SHADOW: Color = Color::hex(0x000000).alpha(0.35);
const INK: Color = Color::hex(0x18181b);
const MUTED: Color = Color::hex(0x71717a);
const SELECTION: Color = Color::hex(0x2563eb).alpha(0.30);
const HIT: Color = Color::hex(0xfacc15).alpha(0.45);
const HIT_CURRENT: Color = Color::hex(0xf97316).alpha(0.65);
const LINK: Color = Color::hex(0x2563eb).alpha(0.16);
const SHAPE: Color = Color::hex(0x2563eb).alpha(0.85);
/// The scrollbar's width, the shortest its thumb goes, and its colours.
const SCROLLBAR: f32 = 12.0;
const THUMB_MIN: f32 = 36.0;
const SCROLL_TRACK: Color = Color::hex(0x18181b).alpha(0.12);
const SCROLL_THUMB: Color = Color::hex(0x5f6368).alpha(0.55);

/// What the pointer does over the page view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    /// Selects text and follows links.
    #[default]
    Select,
    /// Drags the view.
    Hand,
    /// Puts a sticky note where the pointer goes down.
    Note,
    /// Drags out a text box.
    TextBox,
    /// Marks the selected text.
    Highlight,
    Underline,
    Strikeout,
    Squiggly,
    /// Draws freehand.
    Ink,
    /// Drags out a line, an arrow, a rectangle or an oval.
    Line,
    Arrow,
    Square,
    Circle,
    /// Drags out a redaction.
    Redact,
}

impl Tool {
    /// Whether the tool draws a shape by dragging a rectangle out.
    pub fn drags_rectangle(self) -> bool {
        matches!(self, Tool::TextBox | Tool::Line | Tool::Arrow | Tool::Square | Tool::Circle | Tool::Redact)
    }

    /// Whether the tool marks the text that is selected.
    pub fn marks_text(self) -> bool {
        matches!(self, Tool::Highlight | Tool::Underline | Tool::Strikeout | Tool::Squiggly)
    }
}

/// What the pointer is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    /// Moving the view; last is where the pointer was.
    Pan { last: (f32, f32) },
    /// Extending the text selection.
    Select,
    /// Dragging a rectangle out on a page, in the page's own view points.
    Shape { page: usize, from: (f32, f32), to: (f32, f32) },
    /// Drawing an ink stroke on a page.
    Ink { page: usize },
}

/// What the page view remembers between frames.
pub struct CanvasState {
    /// The area the view had in the last frame, in window coordinates.
    pub rect: Rect,
    pub tool: Tool,
    pub drag: Option<Drag>,
    /// The ink stroke being drawn, in view points of the page it is on.
    pub ink: Vec<(f32, f32)>,
    /// The page the stroke is on.
    pub ink_page: usize,
    /// Bumped whenever what the view shows changes; cpui repaints the area when it does.
    pub revision: u64,
    painted_for: u64,
    /// The link under the pointer.
    pub hover_link: Option<usize>,
    /// Where and when the pointer last went down, and how many presses in a row that makes.
    press: Option<(f32, f32, Instant, u32)>,
    /// The thumbnail scale the Pages panel wants, in device pixels per point.
    pub thumb_scale: Option<f32>,
    /// The first and last page whose thumbnails are wanted.
    pub thumb_pages: (usize, usize),
    /// Whether something covers the view, so the pointer does not reach it.
    pub blocked: bool,
    /// Where the pointer grabbed the scrollbar's thumb, while it drags it.
    drag_scroll: Option<f32>,
    /// Whether the pointer is over the scrollbar.
    pub scroll_hover: bool,
    /// Device pixels per logical pixel, from the last frame.
    pub scale_factor: f32,
    /// The colour the pages are shown against, and the colours of the scrollbar.
    pub backdrop: Color,
    pub scroll_track: Color,
    pub scroll_thumb: Color,
    /// The thumb while the pointer holds it.
    pub scroll_thumb_drag: Color,
    /// What a tool left on a page, waiting for the shell to turn it into a comment.
    pub draft: Option<Draft>,
    /// A click on a page that was not a drag: the page and the point in its view space.
    pub clicked: Option<(usize, f32, f32)>,
}

impl Default for CanvasState {
    fn default() -> CanvasState {
        CanvasState {
            rect: Rect::new(0.0, 0.0, 0.0, 0.0),
            tool: Tool::Select,
            drag: None,
            ink: Vec::new(),
            ink_page: 0,
            revision: 0,
            painted_for: 0,
            hover_link: None,
            press: None,
            thumb_scale: None,
            thumb_pages: (0, 0),
            blocked: false,
            drag_scroll: None,
            scroll_hover: false,
            scale_factor: 1.0,
            backdrop: Color::hex(0xf1f3f4),
            scroll_track: SCROLL_TRACK,
            scroll_thumb: SCROLL_THUMB,
            scroll_thumb_drag: Color::hex(0x202124).alpha(0.75),
            draft: None,
            clicked: None,
        }
    }
}

/// The page view of one document, for one frame.
pub struct Canvas<'a> {
    pub session: &'a Session,
    pub tab: &'a mut Tab,
    pub state: &'a mut CanvasState,
}

impl Canvas<'_> {
    /// Declares the page view and applies this frame's input to it.
    pub fn show(&mut self, ui: &mut Ui<'_>) {
        let session = self.session;
        let Some(doc) = session.get(self.tab.id) else { return };
        let pages = &doc.info.pages;
        if pages.is_empty() {
            return;
        }
        self.state.scale_factor = ui.scale_factor();
        let theme = ui.theme();
        self.state.backdrop = theme.background;
        self.state.scroll_track = theme.border.alpha(0.12);
        self.state.scroll_thumb = theme.muted_foreground.alpha(0.55);
        self.state.scroll_thumb_drag = theme.foreground.alpha(0.75);
        if self.state.rect.w > 1.0 && self.state.rect.h > 1.0 {
            self.tab.view.viewport = (self.state.rect.w, self.state.rect.h);
        }
        self.refit(pages);
        let layout = self.tab.view.layout(pages);
        self.tab.view.clamp(&layout);
        if self.tab.view.layout != Layout::Single {
            self.tab.view.page = self.tab.view.page_in_view(&layout);
        }
        self.request(doc, pages.len(), &layout, ui);
        self.input(ui, doc, pages, &layout);
        let layout = self.tab.view.layout(pages);
        self.tab.view.clamp(&layout);
        self.bump(doc);
        let area = ui.custom_area(CANVAS_TAG, Sizing::FILL, Sizing::FILL).opaque().focusable().revision(self.state.revision).response();
        self.state.rect = area.rect();
    }

    /// Draws the pages. cpui calls this only while the area is being repainted.
    pub fn paint(&mut self, frame: &mut Frame<'_>, rect: Rect) {
        let session = self.session;
        let Some(doc) = session.get(self.tab.id) else { return };
        let pages = &doc.info.pages;
        let view = self.tab.view;
        let layout = view.layout(pages);
        let scale = frame.scale();
        frame.within(rect, |frame| {
            frame.rect(rect, self.state.backdrop);
            for place in &layout.pages {
                let dest = Rect::new(rect.x - view.scroll_x + place.x, rect.y - view.scroll_y + place.y, place.w, place.h);
                if !overlaps(dest, rect) {
                    continue;
                }
                self.paint_page(frame, doc, place, dest, rect, scale);
            }
            self.paint_scrollbar(frame, rect, &layout);
        });
    }

    /// The vertical scrollbar's track and thumb, when the pages are taller than the view.
    fn scrollbar(&self, rect: Rect, layout: &PageLayout) -> Option<(Rect, Rect)> {
        let view = self.tab.view;
        if layout.height <= view.viewport.1 + 1.0 || rect.h < 4.0 * SCROLLBAR {
            return None;
        }
        let track = Rect::new(rect.x + rect.w - SCROLLBAR, rect.y, SCROLLBAR, rect.h);
        let height = (track.h * view.viewport.1 / layout.height).clamp(THUMB_MIN.min(track.h), track.h);
        let travel = track.h - height;
        let max_scroll = (layout.height - view.viewport.1).max(1.0);
        let y = track.y + (view.scroll_y / max_scroll).clamp(0.0, 1.0) * travel;
        Some((track, Rect::new(track.x, y, SCROLLBAR, height)))
    }

    /// Draws the scrollbar over the pages: a trough, and the thumb where the view is.
    fn paint_scrollbar(&self, frame: &mut Frame<'_>, rect: Rect, layout: &PageLayout) {
        let Some((track, thumb)) = self.scrollbar(rect, layout) else { return };
        frame.rect(Rect::new(track.x + 2.0, track.y, track.w - 4.0, track.h), self.state.scroll_track);
        let held = self.state.scroll_hover || self.state.drag_scroll.is_some();
        let colour = if held { self.state.scroll_thumb_drag } else { self.state.scroll_thumb };
        frame.rect(Rect::new(thumb.x + 2.0, thumb.y, thumb.w - 4.0, thumb.h), colour);
    }

    /// Drags the scrollbar. Returns whether the pointer belongs to it this frame, so the pages
    /// behind it keep their own handling.
    fn scrollbar_input(&mut self, ui: &mut Ui<'_>, layout: &PageLayout) -> bool {
        let rect = self.state.rect;
        let Some((track, thumb)) = self.scrollbar(rect, layout) else {
            self.state.drag_scroll = None;
            self.state.scroll_hover = false;
            return false;
        };
        let pointer = ui.pointer();
        let (pressed, down, released) = (ui.input().pressed, ui.input().down, ui.input().released);
        // The trough is the scrollbar's own column: a press further right belongs to the rail.
        let over_track = pointer.is_some_and(|(x, y)| x >= track.x - 3.0 && x <= track.x + track.w + 1.0 && y >= track.y && y <= track.y + track.h);
        self.state.scroll_hover = over_track;
        if released {
            self.state.drag_scroll = None;
        }
        if pressed && over_track {
            // A press on the trough jumps the thumb there; a press on the thumb keeps its grip.
            let grip = pointer.filter(|(_, y)| *y >= thumb.y && *y <= thumb.y + thumb.h);
            self.state.drag_scroll = Some(grip.map_or(thumb.h / 2.0, |(_, y)| y - thumb.y));
        }
        let Some(grip) = self.state.drag_scroll else { return over_track };
        if !down {
            self.state.drag_scroll = None;
            return over_track;
        }
        if let Some((_, y)) = pointer {
            self.scroll_to_thumb(track, thumb, y - grip, layout);
        }
        true
    }

    /// Puts the thumb's top at `y`, which scrolls the pages with it.
    fn scroll_to_thumb(&mut self, track: Rect, thumb: Rect, y: f32, layout: &PageLayout) {
        let travel = track.h - thumb.h;
        if travel <= 0.0 {
            return;
        }
        let max_scroll = (layout.height - self.tab.view.viewport.1).max(0.0);
        self.tab.view.scroll_y = ((y - track.y) / travel).clamp(0.0, 1.0) * max_scroll;
    }

    fn refit(&mut self, pages: &[PageInfo]) {
        let max = self.tab.view.max_zoom(pages, self.state.scale_factor);
        let zoom = if self.tab.view.mode == ZoomMode::Custom { self.tab.view.zoom } else { self.tab.view.zoom_for(pages) };
        self.tab.view.zoom = zoom.clamp(MIN_ZOOM, max);
    }

    /// Tells the pool what the view wants and collects what it has finished.
    fn request(&mut self, doc: &Document, page_count: usize, layout: &PageLayout, ui: &mut Ui<'_>) {
        let view = self.tab.view;
        let scale = view.zoom * self.state.scale_factor;
        let mut wanted: Vec<RasterKey> = layout
            .within(view.scroll_y - view.viewport.1 * 0.5, view.scroll_y + view.viewport.1 * 1.5)
            .into_iter()
            .map(|page| RasterKey::new(page, scale, view.turns, Purpose::Page))
            .collect();
        if let Some(thumb) = self.state.thumb_scale {
            let (first, last) = self.state.thumb_pages;
            for page in first..=last.min(page_count.saturating_sub(1)) {
                wanted.push(RasterKey::new(page, thumb, view.turns, Purpose::Thumbnail));
            }
        }
        let text_pages = self.text_pages(page_count, layout);
        let queue = requests_for(&self.tab.cache, &wanted, &text_pages);
        let pending = !queue.is_empty();
        doc.renderer.set_queue(queue);
        self.tab.cache.collect(&doc.renderer);
        self.tab.find.advance(&self.tab.cache, &text_pages);
        let keep_scale = scale.to_bits();
        let keep_turns = view.turns;
        self.tab.cache.trim(|key| key.purpose == Purpose::Thumbnail || (key.scale == keep_scale && key.quarter_turns == keep_turns));
        if pending {
            ui.request_repaint_after(POLL);
        }
    }

    /// The pages whose text layer the view wants: those it shows, and every page while a search
    /// is running (nearest to the current page first).
    fn text_pages(&self, page_count: usize, layout: &PageLayout) -> Vec<usize> {
        let view = self.tab.view;
        let mut pages = layout.within(view.scroll_y - view.viewport.1, view.scroll_y + 2.0 * view.viewport.1);
        if self.tab.find.open && !self.tab.find.query.is_empty() {
            let start = view.page.min(page_count.saturating_sub(1));
            pages.extend((0..page_count).map(|offset| (start + offset) % page_count.max(1)));
            pages.dedup();
        }
        pages
    }

    fn input(&mut self, ui: &mut Ui<'_>, doc: &Document, pages: &[PageInfo], layout: &PageLayout) {
        if self.state.blocked {
            self.state.drag = None;
            self.state.hover_link = None;
            return;
        }
        let rect = self.state.rect;
        let (pressed, released, down, middle, ctrl, shift) = {
            let input = ui.input();
            (input.pressed, input.released, input.down, input.middle_down, input.command, input.shift)
        };
        // The scrollbar sits over the pages: a pointer that belongs to it never reaches them.
        if self.scrollbar_input(ui, layout) {
            self.state.drag = None;
            return;
        }
        let (scroll, scroll_x) = (ui.input().scroll, ui.input().scroll_x);
        let pointer = ui.pointer();
        let over = pointer.is_some_and(|(x, y)| rect.contains(x, y));

        if over && scroll != 0.0 {
            if ctrl {
                self.zoom_about(pages, (-scroll / 240.0).exp(), pointer);
            } else if shift {
                self.tab.view.scroll_x += scroll;
            } else {
                self.tab.view.scroll_y += scroll;
                self.tab.view.scroll_x += scroll_x;
            }
        }

        match pointer {
            Some((px, py)) => self.pointer_input(doc, pages, layout, (px, py), over, pressed, released, down, middle),
            None => {
                if released {
                    self.state.drag = None;
                }
            }
        }

        self.hover(doc, pages, layout, pointer.filter(|_| over));
        self.keys(ui, pages, ctrl);
        if ui.shortcut_pressed(cpui::Shortcut::command('c')) {
            self.copy_selection(ui);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pointer_input(
        &mut self,
        doc: &Document,
        pages: &[PageInfo],
        layout: &PageLayout,
        pointer: (f32, f32),
        over: bool,
        pressed: bool,
        released: bool,
        down: bool,
        middle: bool,
    ) {
        if pressed && over {
            self.begin_drag(doc, pages, layout, pointer, middle);
        }
        if down {
            self.continue_drag(pages, layout, pointer);
        }
        if released {
            self.end_drag(doc, pages, layout, pointer);
        }
    }

    fn begin_drag(&mut self, doc: &Document, pages: &[PageInfo], layout: &PageLayout, pointer: (f32, f32), middle: bool) {
        let tool = self.state.tool;
        if tool == Tool::Hand || middle {
            self.state.drag = Some(Drag::Pan { last: pointer });
            return;
        }
        let Some((page, x, y)) = self.locate(pages, layout, pointer, false) else { return };
        if tool == Tool::Note {
            self.state.drag = None;
            self.state.draft = Some(Draft::at(tool, page, (x, y), (x, y)));
            return;
        }
        if tool == Tool::Ink {
            self.state.ink.clear();
            self.state.ink_page = page;
            self.state.ink.push((x, y));
            self.state.drag = Some(Drag::Ink { page });
            return;
        }
        if tool.drags_rectangle() {
            self.state.drag = Some(Drag::Shape { page, from: (x, y), to: (x, y) });
            return;
        }
        let Some(text) = self.tab.cache.text(page).cloned() else { return };
        let Some(anchor) = text.nearest(x, y) else { return };
        let clicks = self.count_click(pointer);
        let (from, to) = match clicks {
            0 | 1 => (anchor, anchor),
            2 => text.word_at(anchor).unwrap_or((anchor, anchor)),
            _ => text.line_at(anchor).unwrap_or((anchor, anchor)),
        };
        let _ = doc;
        self.tab.selection = Some(Selection { page, anchor: from, head: to });
        self.state.drag = Some(Drag::Select);
    }

    fn continue_drag(&mut self, pages: &[PageInfo], layout: &PageLayout, pointer: (f32, f32)) {
        match self.state.drag {
            Some(Drag::Pan { last }) => {
                self.tab.view.scroll_x -= pointer.0 - last.0;
                self.tab.view.scroll_y -= pointer.1 - last.1;
                self.state.drag = Some(Drag::Pan { last: pointer });
            }
            Some(Drag::Select) => {
                let Some(selection) = self.tab.selection else { return };
                let Some((_, x, y)) = self.locate(pages, layout, pointer, true) else { return };
                let Some(text) = self.tab.cache.text(selection.page) else { return };
                if let Some(head) = text.nearest(x, y) {
                    self.tab.selection = Some(Selection { head, ..selection });
                }
            }
            Some(Drag::Shape { page, from, .. }) => {
                if let Some((_, x, y)) = self.locate(pages, layout, pointer, true) {
                    self.state.drag = Some(Drag::Shape { page, from, to: (x, y) });
                }
            }
            Some(Drag::Ink { .. }) => {
                if let Some((_, x, y)) = self.locate(pages, layout, pointer, true) {
                    self.state.ink.push((x, y));
                }
            }
            None => {}
        }
    }

    fn end_drag(&mut self, doc: &Document, pages: &[PageInfo], layout: &PageLayout, pointer: (f32, f32)) {
        let drag = self.state.drag.take();
        let tool = self.state.tool;
        let still = self.state.press.is_some_and(|(x, y, _, _)| (pointer.0 - x).abs() < CLICK_SLOP && (pointer.1 - y).abs() < CLICK_SLOP);
        match drag {
            Some(Drag::Shape { page, from, to }) => {
                self.state.draft = Some(Draft::at(tool, page, from, to));
            }
            Some(Drag::Ink { page }) => {
                let ink = std::mem::take(&mut self.state.ink);
                let (from, to) = (ink.first().copied().unwrap_or((0.0, 0.0)), ink.last().copied().unwrap_or((0.0, 0.0)));
                self.state.draft = Some(Draft { tool, page, from, to, ink, quads: Vec::new(), text: String::new() });
            }
            Some(Drag::Select) => {
                if let Some(selection) = self.tab.selection {
                    if selection.is_empty() {
                        if still {
                            self.tab.selection = None;
                            self.follow_link_at(doc, pages, pointer);
                            self.state.clicked = self.locate(pages, layout, pointer, false);
                        }
                    } else if tool.marks_text() {
                        self.mark_selection(selection, pages);
                    }
                }
            }
            Some(Drag::Pan { .. }) | None => {}
        }
        self.state.press = self.state.press.take().filter(|_| !still);
    }

    /// Leaves the selected text as a draft for the markup tool that is on.
    fn mark_selection(&mut self, selection: Selection, pages: &[PageInfo]) {
        let Some(text) = self.tab.cache.text(selection.page).cloned() else { return };
        let Some(info) = pages.get(selection.page) else { return };
        let quads = text.line_rects(selection.range()).into_iter().map(|r| rect_quad(tools::user_rect(info, r))).collect();
        let marked = text.text_of(selection.range());
        self.state.draft =
            Some(Draft { tool: self.state.tool, page: selection.page, from: (0.0, 0.0), to: (0.0, 0.0), ink: Vec::new(), quads, text: marked });
    }

    /// Counts the presses in a row at the pointer: 1 for a click, 2 for a double click.
    fn count_click(&mut self, pointer: (f32, f32)) -> u32 {
        let now = Instant::now();
        let clicks = match self.state.press {
            Some((x, y, at, count))
                if now.saturating_duration_since(at) < DOUBLE_CLICK && (pointer.0 - x).abs() < CLICK_SLOP && (pointer.1 - y).abs() < CLICK_SLOP =>
            {
                count + 1
            }
            _ => 1,
        };
        self.state.press = Some((pointer.0, pointer.1, now, clicks));
        clicks
    }

    fn keys(&mut self, ui: &Ui<'_>, pages: &[PageInfo], ctrl: bool) {
        let view = &mut self.tab.view;
        let page = view.viewport.1 * 0.9;
        if ui.key_pressed(Key::PageDown) || ui.key_pressed(Key::Space) {
            view.scroll_y += page;
        }
        if ui.key_pressed(Key::PageUp) {
            view.scroll_y -= page;
        }
        if !ctrl {
            if ui.key_pressed(Key::Down) {
                view.scroll_y += KEY_SCROLL;
            }
            if ui.key_pressed(Key::Up) {
                view.scroll_y -= KEY_SCROLL;
            }
            if ui.key_pressed(Key::Right) {
                view.scroll_x += KEY_SCROLL;
            }
            if ui.key_pressed(Key::Left) {
                view.scroll_x -= KEY_SCROLL;
            }
        }
        if ui.key_pressed(Key::Home) {
            self.go_to_page(pages, 0);
        }
        if ui.key_pressed(Key::End) {
            self.go_to_page(pages, pages.len().saturating_sub(1));
        }
        if ui.key_pressed(Key::Escape) {
            self.tab.selection = None;
            self.state.drag = None;
            self.state.ink.clear();
            self.state.tool = Tool::Select;
        }
    }

    /// Finds the link under the pointer, to outline it and change the cursor.
    fn hover(&mut self, doc: &Document, pages: &[PageInfo], layout: &PageLayout, pointer: Option<(f32, f32)>) {
        self.state.hover_link = pointer.and_then(|at| {
            let (page, x, y) = self.locate(pages, layout, at, false)?;
            self.link_at(doc, page, x, y)
        });
    }

    /// The page under the pointer and the point in that page's own view space (unturned). With
    /// nearest, a pointer outside every page is read against the page closest to it.
    fn locate(&self, pages: &[PageInfo], layout: &PageLayout, pointer: (f32, f32), nearest: bool) -> Option<(usize, f32, f32)> {
        let view = self.tab.view;
        let rect = self.state.rect;
        let mut best: Option<(f32, usize, f32, f32)> = None;
        for place in &layout.pages {
            let x = rect.x - view.scroll_x + place.x;
            let y = rect.y - view.scroll_y + place.y;
            let (lx, ly) = (pointer.0 - x, pointer.1 - y);
            let inside = lx >= 0.0 && ly >= 0.0 && lx <= place.w && ly <= place.h;
            if inside {
                return Some(self.page_point(pages, place.page, lx / view.zoom, ly / view.zoom));
            }
            if nearest {
                let (cx, cy) = (lx.clamp(0.0, place.w), ly.clamp(0.0, place.h));
                let distance = (lx - cx).hypot(ly - cy);
                if best.is_none_or(|(closest, ..)| distance < closest) {
                    best = Some((distance, place.page, cx / view.zoom, cy / view.zoom));
                }
            }
        }
        best.map(|(_, page, x, y)| self.page_point(pages, page, x, y))
    }

    fn page_point(&self, pages: &[PageInfo], page: usize, x: f32, y: f32) -> (usize, f32, f32) {
        let size = pages.get(page).map_or((0.0, 0.0), |info| (info.width, info.height));
        let (x, y) = geometry::unturn_point(x, y, size, self.tab.view.turns);
        (page, x, y)
    }

    /// The index of the link at a point of a page, in the page's own view space.
    fn link_at(&self, doc: &Document, page: usize, x: f32, y: f32) -> Option<usize> {
        let info = doc.info.pages.get(page)?;
        let [ux, uy] = info.view_to_user(x, y);
        doc.info.links.iter().position(|link| {
            link.page == page && (link.contains(ux, uy) || link.quads.iter().any(|quad| pdfcraft_render::quad_contains(quad, ux, uy)))
        })
    }

    fn follow_link_at(&mut self, doc: &Document, pages: &[PageInfo], pointer: (f32, f32)) {
        let layout = self.tab.view.layout(pages);
        let Some((page, x, y)) = self.locate(pages, &layout, pointer, false) else { return };
        let Some(index) = self.link_at(doc, page, x, y) else { return };
        let Some(link) = doc.info.links.get(index) else { return };
        match &link.target {
            LinkTarget::Page(target, _) => self.go_to_page(pages, *target),
            LinkTarget::Uri(raw) => {
                let base = doc.info.uri_base.as_deref();
                let resolved = pdfcraft_render::resolve_uri(base, raw).unwrap_or_else(|| raw.clone());
                match pdfcraft_engine::links::document_url(&resolved) {
                    Ok(url) => {
                        if let Err(why) = files::open_url(&url) {
                            self.tab.notice = Some(fill("This link could not be opened: {}", &[&why]));
                        }
                    }
                    Err(why) => self.tab.notice = Some(fill("This link was not opened: {}", &[&format!("{why:?}")])),
                }
            }
            LinkTarget::JavaScript(_) => self.tab.notice = Some(tr("This link runs a script, which this viewer does not run.").to_string()),
            _ => self.tab.notice = Some(tr("This link points outside the document.").to_string()),
        }
    }

    /// Copies the selected text to the clipboard.
    pub fn copy_selection(&mut self, ui: &mut Ui<'_>) {
        let Some(selection) = self.tab.selection.filter(|selection| !selection.is_empty()) else {
            self.tab.notice = Some(tr("Select some text first").to_string());
            return;
        };
        let Some(text) = self.tab.cache.text(selection.page) else {
            self.tab.notice = Some(tr("The text of this page is still being read").to_string());
            return;
        };
        let copied = text.text_of(selection.range());
        if !copied.is_empty() {
            ui.copy_text(copied);
            self.tab.notice = Some(tr("Copied").to_string());
        }
    }

    /// Goes to a page, remembering where the view was.
    pub fn go_to_page(&mut self, pages: &[PageInfo], page: usize) {
        if page >= pages.len() {
            return;
        }
        let to = Stamp { page, ..self.tab.stamp() };
        self.tab.navigate(to);
        self.tab.view.page = page;
        let layout = self.tab.view.layout(pages);
        self.tab.view.show_page(&layout, page);
    }

    /// Multiplies the zoom, keeping the content under at where it is.
    pub fn zoom_about(&mut self, pages: &[PageInfo], factor: f32, at: Option<(f32, f32)>) {
        let max = self.tab.view.max_zoom(pages, self.state.scale_factor);
        let view = &mut self.tab.view;
        let old = view.zoom.max(MIN_ZOOM);
        let new = (old * factor).clamp(MIN_ZOOM, max);
        view.mode = ZoomMode::Custom;
        view.zoom = new;
        if let Some((px, py)) = at {
            let rect = self.state.rect;
            let (cx, cy) = (px - rect.x + view.scroll_x, py - rect.y + view.scroll_y);
            let ratio = new / old;
            view.scroll_x = cx * ratio - (px - rect.x);
            view.scroll_y = cy * ratio - (py - rect.y);
        }
    }

    /// Scrolls by a distance in logical pixels.
    pub fn scroll_by(&mut self, dx: f32, dy: f32) {
        self.tab.view.scroll_x += dx;
        self.tab.view.scroll_y += dy;
    }

    /// Bumps the revision when anything the view shows has changed since the last frame.
    fn bump(&mut self, doc: &Document) {
        let view = self.tab.view;
        let mut hasher = DefaultHasher::new();
        for value in [view.scroll_x, view.scroll_y, view.zoom] {
            value.to_bits().hash(&mut hasher);
        }
        (view.turns, view.layout, view.page, view.gaps, view.cover).hash(&mut hasher);
        (doc.id.0, doc.edit_generation(), self.tab.cache.arrivals).hash(&mut hasher);
        self.tab.selection.hash(&mut hasher);
        (self.tab.find.hits.len(), self.tab.find.current, self.tab.find.open, self.tab.find.query.len()).hash(&mut hasher);
        (self.state.hover_link, drag_bits(self.state.drag), self.state.ink.len(), self.state.ink_page).hash(&mut hasher);
        (self.state.scroll_hover, self.state.drag_scroll.is_some()).hash(&mut hasher);
        let signature = hasher.finish();
        if signature != self.state.painted_for {
            self.state.painted_for = signature;
            self.state.revision += 1;
        }
    }

    fn paint_page(&mut self, frame: &mut Frame<'_>, doc: &Document, place: &Placement, dest: Rect, clip: Rect, scale: f32) {
        let view = self.tab.view;
        frame.shadow(dest, 0.0, 6.0, 1.0, SHADOW, None);
        let key = RasterKey::new(place.page, view.zoom * scale, view.turns, Purpose::Page);
        match self.tab.cache.raster(&key) {
            Some(raster) => {
                // The raster is drawn at the device scale, so it lands pixel for pixel when its
                // corner is on a device pixel.
                let aligned = Rect::new(snap(dest.x, scale), snap(dest.y, scale), raster.width as f32 / scale, raster.height as f32 / scale);
                frame.pixels_scaled(aligned, raster.width, raster.height, &raster.rgba, clip);
            }
            None => {
                frame.rect(dest, PAPER);
                let note = found(self.tab.cache.error(place.page).unwrap_or(tr("Drawing…"))).to_string();
                frame.text(Font::ui(12.0), (dest.x + 12.0, dest.y + 24.0), &note, MUTED, dest);
            }
        }
        self.paint_overlays(frame, doc, place, dest, clip);
    }

    fn paint_overlays(&mut self, frame: &mut Frame<'_>, doc: &Document, place: &Placement, dest: Rect, clip: Rect) {
        let view = self.tab.view;
        let Some(info) = doc.info.pages.get(place.page) else { return };
        let size = (info.width, info.height);
        let to_canvas = |r: [f32; 4]| {
            let turned = geometry::turn_rect(r, size, view.turns);
            Rect::new(
                dest.x + turned[0] * view.zoom,
                dest.y + turned[1] * view.zoom,
                (turned[2] - turned[0]) * view.zoom,
                (turned[3] - turned[1]) * view.zoom,
            )
        };
        let Some(text) = self.tab.cache.text(place.page).cloned() else { return };

        for (index, hit) in self.tab.find.hits.iter().enumerate().filter(|(_, hit)| hit.page == place.page) {
            let color = if index == self.tab.find.current { HIT_CURRENT } else { HIT };
            for r in text.line_rects(hit.range.clone()) {
                frame.rect_clipped(to_canvas(r), 0.0, color, clip);
            }
        }
        if let Some(selection) = self.tab.selection.filter(|selection| selection.page == place.page && !selection.is_empty()) {
            for r in text.line_rects(selection.range()) {
                frame.rect_clipped(to_canvas(r), 0.0, SELECTION, clip);
            }
        }
        if let Some(index) = self.state.hover_link
            && let Some(link) = doc.info.links.get(index).filter(|link| link.page == place.page)
        {
            let user = info.user_to_view(link.rect[0], link.rect[1]);
            let other = info.user_to_view(link.rect[2], link.rect[3]);
            let view_rect = [user[0].min(other[0]), user[1].min(other[1]), user[0].max(other[0]), user[1].max(other[1])];
            frame.rect_clipped(to_canvas(view_rect), 0.0, LINK, clip);
        }
        if let Some(Drag::Shape { page, from, to }) = self.state.drag
            && page == place.page
        {
            let rect = [from.0.min(to.0), from.1.min(to.1), from.0.max(to.0), from.1.max(to.1)];
            let canvas = to_canvas(rect);
            frame.rect_clipped(canvas, 0.0, SHAPE.alpha(0.25), clip);
            frame.rect_clipped(Rect::new(canvas.x, canvas.y, canvas.w, 1.0), 0.0, SHAPE, clip);
            frame.rect_clipped(Rect::new(canvas.x, canvas.y + canvas.h - 1.0, canvas.w, 1.0), 0.0, SHAPE, clip);
            frame.rect_clipped(Rect::new(canvas.x, canvas.y, 1.0, canvas.h), 0.0, SHAPE, clip);
            frame.rect_clipped(Rect::new(canvas.x + canvas.w - 1.0, canvas.y, 1.0, canvas.h), 0.0, SHAPE, clip);
        }
        if self.state.ink_page == place.page && self.state.ink.len() > 1 {
            let points: Vec<(f32, f32)> = self
                .state
                .ink
                .iter()
                .map(|&(x, y)| {
                    let (tx, ty) = geometry::turn_point(x, y, size, view.turns);
                    (dest.x + tx * view.zoom, dest.y + ty * view.zoom)
                })
                .collect();
            for pair in points.windows(2) {
                frame.polygon(&segment(pair[0], pair[1], 1.5), INK, clip);
            }
        }
    }
}

/// Whether two rectangles share any area.
fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// What the pointer is doing, as something that can be hashed: the kind, then its numbers.
fn drag_bits(drag: Option<Drag>) -> (u8, [u32; 5]) {
    match drag {
        None => (0, [0; 5]),
        Some(Drag::Pan { last }) => (1, [last.0.to_bits(), last.1.to_bits(), 0, 0, 0]),
        Some(Drag::Select) => (2, [0; 5]),
        Some(Drag::Shape { page, from, to }) => (3, [page as u32, from.0.to_bits(), from.1.to_bits(), to.0.to_bits(), to.1.to_bits()]),
        Some(Drag::Ink { page }) => (4, [page as u32, 0, 0, 0, 0]),
    }
}

/// The nearest device pixel to a logical coordinate.
fn snap(value: f32, scale: f32) -> f32 {
    (value * scale).round() / scale
}

/// The four corners of a thick line from a to b.
fn segment(a: (f32, f32), b: (f32, f32), width: f32) -> [(f32, f32); 4] {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx.hypot(dy).max(0.001);
    let (nx, ny) = (-dy / length * width, dx / length * width);
    [(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_is_a_thick_line() {
        let quad = segment((0.0, 0.0), (10.0, 0.0), 2.0);
        assert_eq!(quad[0], (0.0, 2.0));
        assert_eq!(quad[1], (10.0, 2.0));
        assert_eq!(quad[2], (10.0, -2.0));
        assert_eq!(quad[3], (0.0, -2.0));
    }

    #[test]
    fn rectangles_overlap_only_when_they_share_area() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        assert!(overlaps(a, Rect::new(5.0, 5.0, 10.0, 10.0)));
        assert!(!overlaps(a, Rect::new(10.0, 0.0, 5.0, 5.0)));
    }

    #[test]
    fn snapping_lands_on_device_pixels() {
        assert_eq!(snap(10.4, 2.0), 10.5);
        assert_eq!(snap(10.24, 1.0), 10.0);
    }
}
