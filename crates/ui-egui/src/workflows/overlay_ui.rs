//! Compare ▸ Overlay: the old and new revisions of a sheet drawn as one, the old red and the new
//! teal, so what both draw is black and what changed keeps a colour (see
//! [`pdfcraft_engine::overlay`]). The view zooms and pans on its own; what shows is rendered on a
//! thread once the view settles, and the last render stands in, scaled, until then. Two matching
//! points picked on each revision align a sheet that moved or changed scale.

use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

use craft::behavior::IconId;
use craft::theme::TypeRole;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::{Checkbox, Swatch};
use craft::ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::form::{Field, SliderField};
use craft::ui::layout_components::Row;
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::env::Env;
use craft::ui::runtime::requests::ColorRequest;
use craft::ui::sections::Section;
use craft::ui::text::NumberField;
use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use pdfcraft_engine::overlay::{OverlayImage, OverlayRenderer, OverlayRequest, OverlayStyle, Placement};

use crate::PdfCraftApp;
use crate::canvas::PageXform;
use crate::canvas::page_overlays::FLASH_SECONDS;
use crate::canvas::rulers::token_color;
use crate::comments::RecentColours;
use crate::panes::Place;

/// How long the view stays still before what shows is rendered again, in seconds.
const SETTLE: f64 = 0.15;
/// Most pixels one render of the view holds.
const MAX_RENDER_PIXELS: f32 = 16_000_000.0;
/// Longest side of one render of the view, in pixels (the engine's limit).
const MAX_RENDER_SIDE: f32 = 16_384.0;
/// Turns between the picked pairs past which alignment says the sheets are turned, in degrees.
const TURN_WARNING: f64 = 0.5;
/// After a page turn the wheel waits this long before turning another, in seconds, so one flick
/// turns one page.
const TURN_PAUSE: f64 = 0.35;
/// How far an arrow key pans, as a share of the view.
const ARROW_PAN: f32 = 0.1;
/// How much `+` and `-` zoom by.
const KEY_ZOOM: f32 = 1.25;

/// The overlay of the comparison's two documents.
pub struct OverlayView {
    /// The pages overlaid (0-based).
    pub old_page: usize,
    pub new_page: usize,
    /// How far the old page is from the new; page turns keep it, also past either end of the old file.
    distance: i64,
    /// The colours. Its opacities are each revision's strength, which [`Self::drawn_style`]
    /// draws only while the revision is shown.
    pub style: OverlayStyle,
    /// Whether each revision (old, new) is shown, apart from how strongly.
    pub visible: [bool; 2],
    /// Where the old sheet sits on the new one: corner on corner until two points align them.
    pub placement: Placement,
    /// Screen points per display point; `None` fits the sheets into the view on the next frame.
    zoom: Option<f32>,
    /// The display point (of the new page) at the view's top-left corner.
    pan: Vec2,
    /// Two-point alignment under way: the points picked so far, old and new in turn (old ones
    /// in old display points, new ones in new).
    aligning: Option<Vec<[f64; 2]>>,
    /// What the panel says under the controls (an alignment's result, or why the overlay can't be drawn).
    pub note: Option<String>,
    /// What the last render couldn't draw or met, said in the strip over the drawing.
    pub render_note: Option<String>,
    worker: Option<Worker>,
    /// The files' bytes the worker draws (old, new): an edit gives a file new ones.
    drawn_from: Option<[Arc<Vec<u8>>; 2]>,
    flash: Option<Flash>,
    shown: Option<Shown>,
    pending: Option<OverlayRequest>,
    /// The last render when it gave no image, so it isn't asked for again until the view changes.
    failed: Option<OverlayRequest>,
    /// The render the view wants and since when (seconds), so it waits for the view to settle.
    want: Option<(OverlayRequest, f64)>,
    /// After a page turn: show the new pages from their top (`true`) or their bottom.
    turned: Option<bool>,
    /// The new file's page the tab was last set to, so a page change there (the page box and
    /// arrows beside the view) turns the overlay too.
    synced: Option<usize>,
    /// When the wheel last turned a page (seconds).
    last_turn: f64,
}

/// The outline round a difference picked in the panel.
struct Flash {
    /// The difference, in the new page's user space.
    rect: [f32; 4],
    /// Whether the view has moved to it.
    revealed: bool,
    /// When it began to fade (seconds): once the drawing under it shows.
    started: Option<f64>,
}

/// The render on screen.
struct Shown {
    tex: egui::TextureHandle,
    request: OverlayRequest,
}

impl Shown {
    /// The part of the sheets it holds, in display points.
    fn covers(&self) -> Rect {
        let OverlayRequest { origin, size, scale, .. } = self.request;
        let min = pos2(origin[0] as f32 / scale, origin[1] as f32 / scale);
        Rect::from_min_size(min, vec2(size[0] as f32, size[1] as f32) / scale)
    }
}

/// Held by a render, so one that an edit or a new overlay has outdated ends before the next starts.
#[cfg(not(target_arch = "wasm32"))]
static RENDERING: Mutex<()> = Mutex::new(());

/// The thread that renders, or (where there are no threads) the renderer itself.
enum Worker {
    #[cfg(not(target_arch = "wasm32"))]
    Thread {
        jobs: Sender<OverlayRequest>,
        done: Receiver<OverlayImage>,
    },
    Inline(Box<OverlayRenderer>, Option<OverlayImage>),
}

impl Default for OverlayView {
    fn default() -> Self {
        Self {
            old_page: 0,
            new_page: 0,
            distance: 0,
            style: OverlayStyle::default(),
            visible: [true, true],
            placement: Placement::default(),
            zoom: None,
            pan: Vec2::ZERO,
            aligning: None,
            note: None,
            render_note: None,
            worker: None,
            drawn_from: None,
            flash: None,
            shown: None,
            pending: None,
            failed: None,
            want: None,
            turned: None,
            synced: None,
            last_turn: f64::NEG_INFINITY,
        }
    }
}

/// What the panel's overlay controls ask for.
pub enum OverlayAction {
    /// Overlay these pages (old, new; 0-based).
    Pages(usize, usize),
    /// Draw the revisions in this style, each shown or not (old, new).
    Style(OverlayStyle, [bool; 2]),
    /// "Other colour…" for the old (0) or new (1) revision: the app opens its colour picker.
    OtherColour(usize, ColorRequest),
    Align,
    CancelAlign,
    ResetAlignment,
}

impl OverlayView {
    /// An overlay of page `old_page` of the old file on page `new_page` of the new.
    pub fn of_pages(old_page: usize, new_page: usize) -> Self {
        Self { old_page, new_page, distance: old_page as i64 - new_page as i64, ..Default::default() }
    }

    /// An overlay of page `page` of both files, or of the old file's last when it has fewer.
    pub(crate) fn at_page(page: usize, pages: [usize; 2]) -> Self {
        let mut ov = Self::of_pages(page, page);
        ov.place(page, pages);
        ov
    }

    /// Screen points per display point, once the view has been drawn.
    pub fn zoom(&self) -> Option<f32> {
        self.zoom
    }

    /// The display point (of the new page) at the view's top-left corner.
    pub fn pan(&self) -> Vec2 {
        self.pan
    }

    /// The style drawn: a hidden revision at no strength, whatever its slider says.
    pub fn drawn_style(&self) -> OverlayStyle {
        let shown = |visible: bool, strength: f32| if visible { strength } else { 0.0 };
        OverlayStyle {
            old_opacity: shown(self.visible[0], self.style.old_opacity),
            new_opacity: shown(self.visible[1], self.style.new_opacity),
            ..self.style
        }
    }

    /// Whether two-point alignment is under way.
    pub fn is_aligning(&self) -> bool {
        self.aligning.is_some()
    }

    /// The size in pixels of the render on screen, once there is one.
    pub fn rendered(&self) -> Option<[u32; 2]> {
        self.shown.as_ref().map(|s| s.request.size)
    }

    /// Whether `req` is on screen, being drawn, or was tried and gave no image.
    fn has(&self, req: &OverlayRequest) -> bool {
        self.shown.as_ref().is_some_and(|s| s.request == *req) || self.pending.as_ref() == Some(req) || self.failed.as_ref() == Some(req)
    }

    /// Take a finished render: show it, or, when neither revision could be drawn, nothing.
    fn finish(&mut self, ctx: &egui::Context, image: OverlayImage) {
        self.pending = None;
        // A render of the pages before a turn says nothing about the ones shown now.
        if (image.request.old_page, image.request.new_page) != (self.old_page, self.new_page) {
            return;
        }
        // What couldn't be drawn, and what the renderer met: content left out would read as a change.
        let mut said = image.errors;
        if !image.warnings.is_empty() {
            said.push(tl!("Part of a page was left out or drawn in a fallback colour, so it may show as a change.").to_string());
        }
        self.render_note = (!said.is_empty()).then(|| said.join("\n"));
        self.failed = image.rgba.is_empty().then_some(image.request);
        self.shown = (!image.rgba.is_empty()).then(|| {
            let img = egui::ColorImage::from_rgba_unmultiplied([image.width as usize, image.height as usize], &image.rgba);
            Shown { tex: ctx.load_texture("compare-overlay", img, egui::TextureOptions::LINEAR), request: image.request }
        });
    }

    pub(crate) fn act(&mut self, action: OverlayAction) {
        match action {
            OverlayAction::Pages(old, new) => {
                if self.show_pair(old, new) {
                    self.zoom = None;
                }
                self.distance = old as i64 - new as i64;
            }
            OverlayAction::Style(style, visible) => {
                self.style = style;
                self.visible = visible;
            }
            OverlayAction::OtherColour(..) => {}
            OverlayAction::Align => {
                self.aligning = Some(Vec::new());
                self.note = None;
            }
            OverlayAction::CancelAlign => self.aligning = None,
            OverlayAction::ResetAlignment => {
                self.placement = Placement::default();
                self.aligning = None;
                self.note = None;
                self.zoom = None;
            }
        }
    }

    /// Take a picked point (new display points) for the alignment under way. Whether the
    /// alignment finished, for better or worse.
    fn pick(&mut self, at: [f64; 2]) -> bool {
        let Some(picks) = self.aligning.as_mut() else { return false };
        if picks.len() % 2 == 0 {
            // A point of the old sheet, where the placement shows it: back to old display points.
            let p = self.placement;
            picks.push([(at[0] - p.offset[0]) / p.scale, (at[1] - p.offset[1]) / p.scale]);
        } else {
            picks.push(at);
        }
        if picks.len() < 4 {
            return false;
        }
        let (old, new) = ([picks[0], picks[2]], [picks[1], picks[3]]);
        self.aligning = None;
        match Placement::from_points(old, new) {
            Some(p) => {
                self.placement = p;
                let turn = Placement::turn_between(old, new);
                self.note = Some(if turn.abs() > TURN_WARNING {
                    crate::i18n::fmt(
                        tl!("Aligned by moving and scaling; the sheets are also turned {deg}°, which an overlay can't follow."),
                        &[("deg", &format!("{turn:.1}"))],
                    )
                } else {
                    crate::i18n::fmt(tl!("Aligned: the old sheet at {pct}% of its size."), &[("pct", &format!("{:.2}", p.scale * 100.0))])
                });
            }
            None => self.note = Some(tl!("Pick points further apart: these couldn't align the sheets.").to_string()),
        }
        true
    }

    /// What the next pick is, for the hint over the view.
    fn pick_hint(&self) -> Option<&'static str> {
        Some(match self.aligning.as_ref()?.len() {
            0 => tl!("Click a point on the old drawing, or move it under the cross and press Enter. Esc cancels."),
            1 => tl!("Pick the same point on the new drawing."),
            2 => tl!("Pick a second point on the old drawing, far from the first."),
            _ => tl!("Pick the same second point on the new drawing."),
        })
    }

    /// Show these pages: another pair's picture and what was said of it go. Whether the pair changed.
    fn show_pair(&mut self, old: usize, new: usize) -> bool {
        if (old, new) == (self.old_page, self.new_page) {
            return false;
        }
        (self.old_page, self.new_page) = (old, new);
        self.shown = None;
        self.want = None;
        self.failed = None;
        self.render_note = None;
        self.flash = None;
        true
    }

    /// Show page `new` of the new file, or its last, with the old page at its distance from it, as
    /// near as the old file's `pages` allow. Whether the pair changed.
    fn place(&mut self, new: usize, pages: [usize; 2]) -> bool {
        let last = pages.map(|n| n.saturating_sub(1));
        let new = new.min(last[1]);
        let old = (new as i64).saturating_add(self.distance).clamp(0, last[0] as i64) as usize;
        self.show_pair(old, new)
    }

    /// Turn both pages by `by` within each file's `pages`; the new file's ends stop both. Whether
    /// a page turned.
    fn turn(&mut self, by: i64, pages: [usize; 2]) -> bool {
        let before = self.new_page;
        self.place((before as i64).saturating_add(by).max(0) as usize, pages);
        if self.new_page == before {
            return false;
        }
        self.turned = Some(by > 0);
        true
    }

    /// Show a difference: its two pages, and for a moment an outline round `rect` (user space, on
    /// the new one).
    pub(crate) fn show_difference(&mut self, old: usize, new: usize, rect: [f32; 4]) {
        self.act(OverlayAction::Pages(old, new));
        self.flash = (rect != [0.0; 4]).then_some(Flash { rect, revealed: false, started: None });
    }

    /// How strongly to draw the outline of a picked difference, at `at`, of what the view shows
    /// (`visible`, both in display points); `None` once it has faded. It fades from when the
    /// drawing under it shows, or can't be drawn, so a slow sheet doesn't outlast it.
    fn outline(&mut self, at: Rect, visible: Rect, now: f64) -> Option<f32> {
        let drawn = self.failed.is_some()
            || !at.intersects(visible)
            || self.shown.as_ref().is_some_and(|s| s.covers().expand(1.0).contains_rect(at.intersect(visible)));
        let flash = self.flash.as_mut()?;
        if drawn && flash.started.is_none() {
            flash.started = Some(now);
        }
        let left = flash.started.map_or(1.0, |from| 1.0 - ((now - from) / FLASH_SECONDS) as f32);
        if left <= 0.0 {
            self.flash = None;
            return None;
        }
        Some(left)
    }

    /// Let go of the files: the renderer, its thread, and what it drew.
    pub(crate) fn release(&mut self) {
        self.worker = None;
        self.drawn_from = None;
        self.shown = None;
        self.pending = None;
        self.failed = None;
        self.want = None;
        self.render_note = None;
    }
}

/// Start rendering `r` on a thread (or keep it to render inline where threads can't start).
fn start_worker(r: OverlayRenderer, ctx: &egui::Context) -> Worker {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (jobs, job_rx) = std::sync::mpsc::channel::<OverlayRequest>();
        let (done_tx, done) = std::sync::mpsc::channel();
        let repaint = ctx.clone();
        // The renderer moves to the thread only once it has started, so it can come back.
        let (give, take) = std::sync::mpsc::channel::<OverlayRenderer>();
        let started = std::thread::Builder::new().name("pdfcraft-overlay".into()).spawn(move || {
            let Ok(mut r) = take.recv() else { return };
            while let Ok(mut req) = job_rx.recv() {
                let _one = RENDERING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                // Only the latest view matters, and none once the view has let this renderer go.
                loop {
                    match job_rx.try_recv() {
                        Ok(newer) => req = newer,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
                if done_tx.send(r.render(req)).is_err() {
                    break;
                }
                repaint.request_repaint();
            }
        });
        if started.is_ok() {
            match give.send(r) {
                Ok(()) => return Worker::Thread { jobs, done },
                Err(back) => return Worker::Inline(Box::new(back.0), None),
            }
        }
        Worker::Inline(Box::new(r), None)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        Worker::Inline(Box::new(r), None)
    }
}

impl Worker {
    fn submit(&mut self, req: OverlayRequest) -> bool {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Worker::Thread { jobs, .. } => jobs.send(req).is_ok(),
            Worker::Inline(r, done) => {
                *done = Some(r.render(req));
                true
            }
        }
    }

    fn finished(&mut self) -> Option<OverlayImage> {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Worker::Thread { done, .. } => done.try_recv().ok(),
            Worker::Inline(_, done) => done.take(),
        }
    }
}

/// Whether tab `index` shows the comparison's overlay instead of its page. In split view with the
/// new file in both panes the main one does, and the other shows its page.
pub(crate) fn shown_for(app: &PdfCraftApp, index: usize) -> bool {
    let Some(new) = app.compare.as_ref().filter(|c| c.overlay.is_some()).map(|c| c.new) else { return false };
    let shows_new = |i: usize| app.views.get(i).is_some_and(|v| v.id == new);
    let beside = !app.full_screen() && app.place_of(index) == Some(Place::Second) && app.pane_front(Place::Main).is_some_and(shows_new);
    shows_new(index) && !beside
}

/// The overlay in place of tab `index`'s page area. It keeps the tab on the page it shows, so the
/// page box and arrows beside it read and turn the overlay.
pub(crate) fn area(app: &mut PdfCraftApp, index: usize, ui: &mut egui::Ui) {
    let Some(pages) = app.compare.as_ref().map(|c| c.page_counts(&app.session)) else { return };
    let Some(shown) = app.views.get(index).map(|v| v.view.current) else { return };
    if let Some(ov) = app.compare.as_mut().and_then(|c| c.overlay.as_mut()) {
        if ov.synced.is_some_and(|s| s != shown) {
            ov.turn(shown as i64 - ov.new_page as i64, pages);
        }
        // Pages deleted since the last frame.
        ov.place(ov.new_page, pages);
    }
    draw(app, index, pages, ui);
    let page = app.compare.as_mut().and_then(|c| c.overlay.as_mut()).map(|ov| {
        ov.synced = Some(ov.new_page);
        ov.new_page
    });
    if let (Some(v), Some(page)) = (app.views.get_mut(index), page)
        && v.view.current != page
    {
        v.go_to_page(page);
    }
}

/// The theme's colours and fonts the view paints with.
struct Paint {
    pasteboard: Color32,
    panel: Color32,
    text: Color32,
    muted: Color32,
    focus: egui::Stroke,
    /// Round a picked difference.
    flash: egui::Stroke,
    small: egui::FontId,
}

impl Paint {
    fn of(ui: &egui::Ui) -> Self {
        let env = Env::of(ui);
        let c = &env.tokens.color;
        Paint {
            pasteboard: token_color(c.surface.canvas.0),
            panel: token_color(c.surface.panel.0),
            text: token_color(c.text.normal.0),
            muted: token_color(c.text.muted.0),
            focus: egui::Stroke::new(env.tokens.stroke.focus, token_color(c.line.focus.0)),
            flash: egui::Stroke::new(env.tokens.stroke.thick, token_color(c.accent.solid.0)),
            small: egui::TextStyle::Small.resolve(ui.style()),
        }
    }
}

/// "Page n of total" for the new file's page.
fn page_of(page: usize, total: usize) -> String {
    crate::i18n::fmt(tl!("Page {n} of {total}"), &[("n", &(page + 1).to_string()), ("total", &total.to_string())])
}

/// Draw the overlay for tab `index`, of files with these `pages` (old, new).
fn draw(app: &mut PdfCraftApp, index: usize, pages: [usize; 2], ui: &mut egui::Ui) {
    let t = Paint::of(ui);
    let ctx = ui.ctx().clone();
    let Some((old, new)) = app.compare.as_ref().map(|c| (c.old, c.new)) else { return };
    let size_of = |id, page: usize| app.session.get(id).and_then(|d| d.info.pages.get(page)).map(|p| vec2(p.width, p.height));
    let names = [old, new].map(|id| app.session.get(id).map(|d| d.name.clone()).unwrap_or_default());
    let (old_page, new_page) = match app.compare.as_ref().and_then(|c| c.overlay.as_ref()) {
        Some(o) => (o.old_page, o.new_page),
        None => return,
    };
    let (Some(old_size), Some(new_size)) = (size_of(old, old_page), size_of(new, new_page)) else {
        Text::new(tl!("The pages to overlay aren't open.")).show(ui);
        return;
    };
    let (Some(old_doc), Some(new_doc)) = (app.session.get(old), app.session.get(new)) else { return };
    let files = [old_doc.bytes.clone(), new_doc.bytes.clone()];
    // The keyboard is the overlay's while its tab is the active one and nothing covers it.
    let (covered, active) = (app.covers_pages(), app.active == Some(index));
    let Some(ov) = app.compare.as_mut().and_then(|c| c.overlay.as_mut()) else { return };
    // An edit to either file, undo included, is drawn afresh.
    if !ov.drawn_from.as_ref().is_some_and(|from| from.iter().zip(&files).all(|(a, b)| Arc::ptr_eq(a, b))) {
        ov.release();
    }
    let renderer = ov.worker.is_none().then(|| app.session.overlay_renderer(old, new));
    match renderer {
        Some(Ok(r)) => {
            ov.worker = Some(start_worker(r, &ctx));
            ov.drawn_from = Some(files);
        }
        Some(Err(e)) => ov.note = Some(e.to_string()),
        None => {}
    }

    let rect = ui.available_rect_before_wrap();
    // The floating toolbar stands in the margin of the page area: the strip starts past it, and
    // Fit keeps the sheets clear of it.
    let clear = clear_of(rect, app.hotbar.shown_rect(&ctx));
    let before = ov.new_page;
    let said_before = ov.render_note.clone();
    // A finished render is taken before the strip is laid out, so what it couldn't draw is said
    // with its picture, not a frame after.
    if let Some(image) = ov.worker.as_mut().and_then(Worker::finished) {
        ov.finish(&ctx, image);
        ctx.request_repaint();
    }
    let hint_before = ov.pick_hint();
    let caption = caption_bar(ui, &t, rect, clear.x_range(), &names, ov, pages);
    let body = Rect::from_min_max(pos2(rect.min.x, caption.max.y), rect.max);
    let free = Rect::from_x_y_ranges(clear.x_range(), body.y_range());

    // The sheets' extent: the new page and the old one where the placement puts it.
    let p = ov.placement;
    let old_rect = Rect::from_min_size(pos2(p.offset[0] as f32, p.offset[1] as f32), old_size * p.scale as f32);
    let new_rect = Rect::from_min_size(Pos2::ZERO, new_size);
    let extent = new_rect.union(old_rect);
    let zoom = match ov.zoom {
        Some(z) => z,
        None => {
            let z = (free.width() / extent.width().max(1.0)).min(free.height() / extent.height().max(1.0)) * 0.95;
            let z = z.clamp(0.01, 64.0);
            ov.pan = extent.center().to_vec2() - (free.center() - body.min) / z;
            ov.zoom = Some(z);
            z
        }
    };
    // After a page turn, the new pages show from the edge the turn came in by.
    if let Some(top) = ov.turned.take() {
        let view_h = body.height() / zoom;
        ov.pan.y = if top { extent.min.y.min(extent.max.y - view_h) } else { extent.max.y - view_h };
    }
    // A difference picked in the panel is outlined on the new page for a moment, and brought into
    // view when the zoom leaves it out.
    let now = ui.input(|i| i.time);
    let xf = PageXform { rect: new_rect, rot: 0, pw: new_size.x, ph: new_size.y };
    // (The strip's arrows may have turned the pages just now, which ends an outline.)
    let picked = ov.flash.as_ref().map(|f| xf.user_rect(&new_doc.info, new_page, f.rect)).filter(|at| at.is_finite());
    if let (Some(at), Some(flash)) = (picked, ov.flash.as_mut().filter(|f| !f.revealed)) {
        flash.revealed = true;
        if !Rect::from_min_size(ov.pan.to_pos2(), body.size() / zoom).contains_rect(at) {
            ov.pan = at.center().to_vec2() - (free.center() - body.min) / zoom;
        }
    }
    let resp = ui.allocate_rect(body, Sense::click_and_drag());
    let to_screen = |pan: Vec2, zoom: f32, q: Pos2| body.min + (q.to_vec2() - pan) * zoom;

    let zoom = navigate(ov, ui, &resp, &Reach { free, extent, pages, covered, active }, zoom);
    let aligned = !covered && align_input(ov, ui, &resp, body, zoom);
    schedule_render(ov, ui, body, extent, zoom);

    // Draw: the pasteboard, the sheets' paper, the last render where it belongs, the picks.
    let painter = ui.painter_at(body);
    painter.rect_filled(body, 0.0, t.pasteboard);
    for r in [new_rect, old_rect] {
        painter.rect_filled(Rect::from_min_max(to_screen(ov.pan, zoom, r.min), to_screen(ov.pan, zoom, r.max)), 0.0, Color32::WHITE);
    }
    if let Some(s) = &ov.shown {
        let at = s.covers();
        let r = Rect::from_min_max(to_screen(ov.pan, zoom, at.min), to_screen(ov.pan, zoom, at.max));
        painter.image(s.tex.id(), r, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }
    // (Off the sheets there is nothing to wait for: no render reaches there.)
    let visible = Rect::from_min_size(ov.pan.to_pos2(), body.size() / zoom).intersect(extent);
    if let Some((at, left)) = picked.and_then(|at| Some((at, ov.outline(at, visible, now)?))) {
        let r = Rect::from_min_max(to_screen(ov.pan, zoom, at.min), to_screen(ov.pan, zoom, at.max));
        let stroke = egui::Stroke::new(t.flash.width, t.flash.color.gamma_multiply(left));
        painter.rect_stroke(r.expand(4.0), 2.0, stroke, egui::StrokeKind::Outside);
        ui.ctx().request_repaint();
    }
    if let Some(picks) = &ov.aligning {
        let arm = t.small.size * 0.75;
        let mark = |at: Pos2, colour: Color32| {
            let s = to_screen(ov.pan, zoom, at);
            let stroke = Stroke::new(2.0, colour);
            painter.line_segment([s - vec2(arm, 0.0), s + vec2(arm, 0.0)], stroke);
            painter.line_segment([s - vec2(0.0, arm), s + vec2(0.0, arm)], stroke);
            painter.circle_stroke(s, arm * 0.5, stroke);
        };
        for (i, q) in picks.iter().enumerate() {
            if i % 2 == 0 {
                let p = ov.placement;
                mark(pos2((p.scale * q[0] + p.offset[0]) as f32, (p.scale * q[1] + p.offset[1]) as f32), rgb(ov.style.old));
            } else {
                mark(pos2(q[0] as f32, q[1] as f32), rgb(ov.style.new));
            }
        }
        // The cross Enter picks at, while the view has the keyboard.
        if resp.has_focus() {
            let c = body.center();
            let stroke = t.focus;
            painter.line_segment([c - vec2(arm * 2.0, 0.0), c + vec2(arm * 2.0, 0.0)], stroke);
            painter.line_segment([c - vec2(0.0, arm * 2.0), c + vec2(0.0, arm * 2.0)], stroke);
        }
    }
    if let Some(hint) = ov.pick_hint() {
        let text = t.text;
        let galley = painter.layout_no_wrap(hint.to_string(), egui::TextStyle::Body.resolve(ui.style()), text);
        let at = pos2(body.center().x - galley.size().x / 2.0, body.min.y + 12.0);
        painter.rect_filled(Rect::from_min_size(at, galley.size()).expand(6.0), 6.0, t.panel);
        painter.galley(at, galley, text);
    } else if (ov.shown.is_none() && ov.failed.is_none()) || ov.pending.is_some() {
        let galley = painter.layout_no_wrap(tl!("Rendering…").to_string(), t.small.clone(), t.muted);
        let at = body.right_bottom() - galley.size() - vec2(12.0, 10.0);
        painter.rect_filled(Rect::from_min_size(at, galley.size()).expand(4.0), 4.0, t.panel);
        painter.galley(at, galley, t.muted);
    }
    if resp.has_focus() {
        painter.rect_stroke(body.shrink(1.0), 0.0, t.focus, egui::StrokeKind::Inside);
    }
    // A page turn by key or wheel happens away from the page box, so it is announced; so are each
    // step of an alignment and its result.
    if ov.new_page != before {
        announce(ui.ctx(), page_of(ov.new_page, pages[1]), Politeness::Polite);
    }
    if let Some(said) = ov.render_note.as_ref().filter(|_| ov.render_note != said_before) {
        announce(ui.ctx(), said.clone(), Politeness::Polite);
    }
    if aligned && let Some(note) = &ov.note {
        announce(ui.ctx(), note.clone(), Politeness::Polite);
    } else if let Some(hint) = ov.pick_hint().filter(|h| Some(*h) != hint_before) {
        announce(ui.ctx(), hint.to_string(), Politeness::Polite);
    }
    let name = crate::i18n::fmt(tl!("Overlay of the old and new drawings, {page}"), &[("page", &page_of(ov.new_page, pages[1]))]);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name.clone()));
}

/// The part of `rect` beside a `toolbar` floating in its left or right margin; all of it when the
/// toolbar is elsewhere, or stands further in, where the user put it over the sheets.
fn clear_of(rect: Rect, toolbar: Option<Rect>) -> Rect {
    let Some(bar) = toolbar.filter(|bar| bar.intersects(rect)) else { return rect };
    let mut clear = rect;
    if bar.min.x - rect.min.x < bar.width() {
        clear.min.x = bar.max.x;
    } else if rect.max.x - bar.max.x < bar.width() {
        clear.max.x = bar.min.x;
    }
    // A view hardly wider than the toolbar keeps its whole width.
    if clear.width() < rect.width() / 2.0 { rect } else { clear }
}

/// What the view's input works within.
struct Reach {
    /// The view beside the floating toolbar.
    free: Rect,
    /// The sheets, in display points of the new page.
    extent: Rect,
    /// How many pages each file has (old, new).
    pages: [usize; 2],
    /// A dialog, prompt or the palette is over the page area, and has the keyboard.
    covered: bool,
    /// The overlay's tab is the active one (split view shows two).
    active: bool,
}

/// The view's input: zoom, pan and page turns. Returns the new zoom.
fn navigate(ov: &mut OverlayView, ui: &egui::Ui, resp: &egui::Response, reach: &Reach, mut zoom: f32) -> f32 {
    let Reach { free, extent, pages, covered, active } = *reach;
    let body = resp.rect;
    let to_page = |pan: Vec2, zoom: f32, s: Pos2| (pan + (s - body.min) / zoom).to_pos2();
    // Zoom about the pointer (Ctrl or ⌘ with the wheel, or a pinch); the wheel alone and a drag pan.
    if resp.hovered() {
        let (factor, scroll, pointer) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta, i.pointer.hover_pos()));
        // The wheel's own events this frame (the smooth scroll spreads each over several frames).
        let notch: f32 = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { delta, modifiers, .. } if !modifiers.command && !modifiers.ctrl => Some(delta.y),
                    _ => None,
                })
                .sum()
        });
        if (factor - 1.0).abs() > 1e-4
            && let Some(at) = pointer
        {
            let anchor = to_page(ov.pan, zoom, at);
            zoom = (zoom * factor).clamp(0.01, 64.0);
            ov.pan = anchor.to_vec2() - (at - body.min) / zoom;
        } else {
            // A wheel notch turns the page once the sheet's edge is in view, as single-page view
            // does; the scroll it eases out pans.
            let view_h = body.height() / zoom;
            let (at_top, at_bottom) = (ov.pan.y <= extent.min.y + 0.5, ov.pan.y + view_h >= extent.max.y - 0.5);
            let down = notch < 0.0;
            let now = ui.input(|i| i.time);
            if notch != 0.0 && (down && at_bottom || !down && at_top) {
                if now - ov.last_turn >= TURN_PAUSE && ov.turn(if down { 1 } else { -1 }, pages) {
                    ov.last_turn = now;
                }
            } else if scroll != Vec2::ZERO {
                ov.pan -= scroll / zoom;
            }
        }
    }
    if resp.dragged() {
        ov.pan -= resp.drag_delta() / zoom;
    }
    // With the view focused, the arrows pan (they stay with the view instead of moving focus) and
    // + and - zoom about its centre.
    if resp.has_focus() && !covered {
        // During an alignment Esc stays with the view too, to stop it.
        let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, escape: ov.aligning.is_some(), ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        let (left, right, up, down, zoom_in, zoom_out) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals),
                i.key_pressed(egui::Key::Minus),
            )
        });
        let step = body.size() * ARROW_PAN / zoom;
        let dx = f32::from(u8::from(right)) - f32::from(u8::from(left));
        let dy = f32::from(u8::from(down)) - f32::from(u8::from(up));
        ov.pan += vec2(dx * step.x, dy * step.y);
        let factor = if zoom_in {
            KEY_ZOOM
        } else if zoom_out {
            1.0 / KEY_ZOOM
        } else {
            1.0
        };
        if factor != 1.0 {
            let anchor = to_page(ov.pan, zoom, body.center());
            zoom = (zoom * factor).clamp(0.01, 64.0);
            ov.pan = anchor.to_vec2() - (body.center() - body.min) / zoom;
        }
    }
    ov.zoom = Some(zoom);
    // Keep the sheets in view: the view may go past an edge by a little, never away from them.
    {
        let view = free.size() / zoom;
        let inset = (free.min - body.min) / zoom;
        let margin = 40.0 / zoom;
        let keep = |pan: f32, lo: f32, hi: f32, view: f32| {
            let (min, max) = (lo - margin, hi - view + margin);
            if max < min { (lo + hi - view) / 2.0 } else { pan.clamp(min, max) }
        };
        let pan = ov.pan + inset;
        ov.pan = vec2(keep(pan.x, extent.min.x, extent.max.x, view.x), keep(pan.y, extent.min.y, extent.max.y, view.y)) - inset;
    }
    // Page Up and Page Down turn both pages, while the view or nothing else has the keyboard.
    // (With Ctrl or ⌘ they are the tab's own next and previous page, which the overlay follows.)
    if !covered && (resp.has_focus() || active && !ui.ctx().egui_wants_keyboard_input()) {
        let pressed = |i: &egui::InputState, key| i.modifiers.is_none() && i.key_pressed(key);
        let (up, down) = ui.input(|i| (pressed(i, egui::Key::PageUp), pressed(i, egui::Key::PageDown)));
        if up {
            ov.turn(-1, pages);
        } else if down {
            ov.turn(1, pages);
        }
    }
    if resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }

    zoom
}

/// Alignment picks: a click, or Enter at the cross in the middle of the focused view; Esc in the
/// view stops.
/// Whether an alignment finished.
fn align_input(ov: &mut OverlayView, ui: &egui::Ui, resp: &egui::Response, body: Rect, zoom: f32) -> bool {
    if ov.aligning.is_none() {
        return false;
    }
    let pan = ov.pan;
    let to_page = |s: Pos2| (pan + (s - body.min) / zoom).to_pos2();
    let (escape, enter) = ui.input(|i| (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::Enter)));
    // Esc stops the alignment from the view, not when it only closes a popup elsewhere.
    if escape && (resp.has_focus() || resp.hovered()) {
        ov.aligning = None;
        return false;
    }
    // Enter on the focused view also reads as a click, one with no pointer: it picks at the cross.
    let at = if enter && resp.has_focus() {
        Some(body.center())
    } else if resp.clicked() {
        resp.interact_pointer_pos()
    } else {
        None
    };
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    at.is_some_and(|at| {
        let q = to_page(at);
        ov.pick([f64::from(q.x), f64::from(q.y)])
    })
}

/// The scale to draw `wanted` display points at: `scale`, or less where the picture would hold too
/// many pixels or be too long on a side for the engine or for the GPU's textures (`max_side`).
fn render_scale(wanted: Vec2, mut scale: f32, max_side: usize) -> f32 {
    let px = wanted.x * scale * wanted.y * scale;
    if px > MAX_RENDER_PIXELS {
        scale *= (MAX_RENDER_PIXELS / px).sqrt();
    }
    // A pixel to spare, as the picture's sides are rounded up.
    let most = (MAX_RENDER_SIDE.min(max_side as f32) - 1.0).max(1.0);
    let side = wanted.x.max(wanted.y) * scale;
    if side > most { scale * most / side } else { scale }
}

/// Ask for the render the view wants once it has settled.
fn schedule_render(ov: &mut OverlayView, ui: &egui::Ui, body: Rect, extent: Rect, zoom: f32) {
    // The render the view wants: what shows, and a margin around it for panning.
    let ppp = ui.ctx().pixels_per_point();
    let visible = Rect::from_min_size(ov.pan.to_pos2(), body.size() / zoom);
    let wanted = visible.expand2(visible.size() * 0.25).intersect(extent);
    if wanted.is_positive() {
        let scale = render_scale(wanted.size(), zoom * ppp, ui.input(|i| i.max_texture_side));
        let origin = [f64::from((wanted.min.x * scale).floor()), f64::from((wanted.min.y * scale).floor())];
        let size = [(wanted.width() * scale).ceil().max(1.0) as u32, (wanted.height() * scale).ceil().max(1.0) as u32];
        let req =
            OverlayRequest { old_page: ov.old_page, new_page: ov.new_page, scale, origin, size, placement: ov.placement, style: ov.drawn_style() };
        let now = ui.input(|i| i.time);
        if !ov.has(&req) {
            let since = match ov.want {
                Some((w, since)) if w == req => since,
                _ => now,
            };
            ov.want = Some((req, since));
            if ov.pending.is_none() && now - since >= SETTLE {
                if let Some(w) = ov.worker.as_mut()
                    && w.submit(req)
                {
                    ov.pending = Some(req);
                }
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(SETTLE));
            }
        }
    }
    if ov.pending.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

fn rgb([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// The strip at the top of `area`: which file is which colour, the page pair, and Fit, laid out
/// within `clear`, then what the render couldn't draw. Returns the strip, as tall as that needs.
fn caption_bar(ui: &mut egui::Ui, t: &Paint, area: Rect, clear: egui::Rangef, names: &[String; 2], ov: &mut OverlayView, pages: [usize; 2]) -> Rect {
    let ground = ui.painter().add(egui::Shape::Noop);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_x_y_ranges(clear, area.y_range()).shrink2(vec2(10.0, 2.0))));
    Row::new().wrap(true).show(&mut child, |ui, _| {
        let dot = t.small.size * 0.8;
        let line = Env::of(ui).tokens.size.control.md;
        for (name, colour, label) in [(&names[0], ov.style.old, tl!("Old: {name}")), (&names[1], ov.style.new, tl!("New: {name}"))] {
            let (r, _) = ui.allocate_exact_size(vec2(dot, line), Sense::hover());
            ui.painter().rect_filled(Rect::from_center_size(r.center(), Vec2::splat(dot)), 2.0, rgb(colour));
            Text::new(crate::i18n::fmt(label, &[("name", name)])).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
        }
        if IconButton::new(IconId::new("chevron_left")).label(tl!("Previous page pair")).enabled(ov.new_page > 0).show(ui).clicked() {
            ov.turn(-1, pages);
        }
        Text::new(page_of(ov.new_page, pages[1])).role(TypeRole::Caption).show(ui);
        if IconButton::new(IconId::new("chevron_right")).label(tl!("Next page pair")).enabled(ov.new_page + 1 < pages[1]).show(ui).clicked() {
            ov.turn(1, pages);
        }
        if Button::new(tl!("Fit")).tooltip(tl!("Fit both sheets in the view")).show(ui).clicked() {
            ov.zoom = None;
        }
    });
    if let Some(said) = &ov.render_note {
        Text::new(said.clone()).role(TypeRole::Caption).show(&mut child);
    }
    let strip = Rect::from_min_max(area.min, pos2(area.max.x, (child.min_rect().max.y + 2.0).min(area.max.y)));
    ui.painter().set(ground, egui::Shape::rect_filled(strip, 0.0, t.panel));
    strip
}

/// The overlay's controls in the Compare panel. `pages` is how many pages each file has.
pub(crate) fn panel_section(ui: &mut egui::Ui, ov: &OverlayView, pages: [usize; 2]) -> Option<OverlayAction> {
    let mut action = None;
    let mut picked = [ov.old_page, ov.new_page];
    for (k, label) in [(0, tl!("Old page")), (1, tl!("New page"))] {
        let last = pages[k].max(1);
        let mut shown = Some(picked[k].saturating_add(1) as f64);
        Field::new(label).id_salt(("overlay-page", k)).show(ui, |ui, _| {
            NumberField::new(label, Bind::bound(&mut shown)).range(1.0..=last as f64).step(1.0).show(ui);
        });
        if let Some(n) = shown {
            picked[k] = (n.round().max(1.0) as usize - 1).min(pages[k].saturating_sub(1));
        }
    }
    if picked != [ov.old_page, ov.new_page] {
        action = Some(OverlayAction::Pages(picked[0], picked[1]));
    }
    let (mut style, mut visible) = (ov.style, ov.visible);
    // Show and the strength are apart: hiding keeps the strength, and a strength of nothing leaves
    // Show on.
    Row::new().wrap(true).show(ui, |ui, _| {
        for (shown, label) in visible.iter_mut().zip([tl!("Show old"), tl!("Show new")]) {
            Checkbox::new(Bind::bound(shown)).label(label.to_string()).show(ui);
        }
    });
    Row::new().wrap(true).show(ui, |ui, _| {
        if ov.is_aligning() {
            if Button::new(tl!("Cancel alignment")).show(ui).clicked() {
                action = Some(OverlayAction::CancelAlign);
            }
        } else if Button::new(tl!("Align by two points"))
            .tooltip(tl!("Pick two points on the old drawing and the same two on the new"))
            .show(ui)
            .clicked()
        {
            action = Some(OverlayAction::Align);
        }
        if ov.placement != Placement::default() && Button::new(tl!("Reset alignment")).show(ui).clicked() {
            action = Some(OverlayAction::ResetAlignment);
        }
    });
    if let Some(note) = &ov.note {
        Text::new(note.clone()).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
    }
    Text::new(tl!("Black is in both; each file's colour marks what only it draws.")).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
    // Folded at first, so the list of differences below stays in view.
    Section::new(tl!("Colours and strength")).initially_open(false).show(ui, |ui, _| {
        for (k, label) in [(0, tl!("Old colour")), (1, tl!("New colour"))] {
            let colour = if k == 0 { &mut style.old } else { &mut style.new };
            let current = rgb_f(*colour);
            let mut pick = crate::comments::colours::PalettePick::default();
            Field::new(label).id_salt(("overlay-colour", k)).show(ui, |ui, _| {
                crate::comments::popover_from(
                    ui,
                    label,
                    |ui| Swatch::new(label.to_string(), crate::comments::colours::to_srgba(current)).show(ui).response,
                    |ui| {
                        let key = if k == 0 { "compare.overlay-old" } else { "compare.overlay-new" };
                        let got = crate::comments::palette(ui, label, Some(current), key, &RecentColours::default());
                        let done = got.picked.is_some() || got.request.is_some();
                        pick.picked = pick.picked.take().or(got.picked);
                        pick.request = pick.request.take().or(got.request);
                        done
                    },
                );
            });
            if let Some(c) = pick.picked {
                *colour = rgb8(c);
            }
            if let Some(request) = pick.request {
                action = Some(OverlayAction::OtherColour(k, request));
            }
        }
        for (strength, label) in [(&mut style.old_opacity, tl!("Old strength")), (&mut style.new_opacity, tl!("New strength"))] {
            let mut percent = f64::from(*strength) * 100.0;
            SliderField::new(label, Bind::bound(&mut percent), 0.0..=100.0).step(5.0).unit("%").show(ui);
            *strength = (percent / 100.0).clamp(0.0, 1.0) as f32;
        }
        Checkbox::new(Bind::bound(&mut style.solid_lines)).label(tl!("Treat grey lines as solid").to_string()).show(ui);
        Text::new(tl!("A line grey in one file and black in the other counts as the same.")).role(TypeRole::Caption).shade(Shade::Faint).show(ui);
    });
    if (style, visible) != (ov.style, ov.visible) && action.is_none() {
        action = Some(OverlayAction::Style(style, visible));
    }
    action
}

/// An overlay colour as the palette's components.
fn rgb_f(c: [u8; 3]) -> [f64; 3] {
    c.map(|v| f64::from(v) / 255.0)
}

/// A palette colour as the overlay's bytes.
pub(crate) fn rgb8(c: [f64; 3]) -> [u8; 3] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_and_strength_are_apart() {
        let mut ov = OverlayView::default();
        let mut style = ov.style;
        style.old_opacity = 0.0;
        ov.act(OverlayAction::Style(style, ov.visible));
        assert_eq!(ov.visible, [true, true], "no strength leaves Show on");
        assert_eq!(ov.drawn_style().old_opacity, 0.0);
        style.new_opacity = 0.4;
        ov.act(OverlayAction::Style(style, [true, false]));
        assert_eq!(ov.drawn_style().new_opacity, 0.0, "hidden");
        assert_eq!(ov.style.new_opacity, 0.4, "hiding keeps the strength");
        ov.act(OverlayAction::Style(style, [true, true]));
        assert_eq!(ov.drawn_style().new_opacity, 0.4, "shown again at its strength");
    }

    #[test]
    fn pages_turn_together_and_stop_at_the_new_files_ends() {
        let mut ov = OverlayView::of_pages(1, 0);
        assert!(ov.turn(1, [5, 4]));
        assert_eq!((ov.old_page, ov.new_page), (2, 1), "the old page keeps its distance");
        assert!(ov.turn(-5, [5, 4]));
        assert_eq!(ov.new_page, 0);
        assert!(!ov.turn(-1, [5, 4]), "nothing before the first page");
        let mut ov = OverlayView::of_pages(3, 3);
        assert!(!ov.turn(1, [5, 4]), "the new file's last page stops both");
    }

    #[test]
    fn a_shorter_old_file_keeps_its_pairing_past_its_end() {
        let mut ov = OverlayView::of_pages(0, 0);
        let mut pairs = Vec::new();
        for by in [1, 1, 1, 1, 1, -1, -1, -1, -1, -1] {
            assert!(ov.turn(by, [3, 6]));
            pairs.push((ov.old_page, ov.new_page));
        }
        assert_eq!(pairs, [(1, 1), (2, 2), (2, 3), (2, 4), (2, 5), (2, 4), (2, 3), (2, 2), (1, 1), (0, 0)]);
        // A pair picked in the page boxes keeps its own distance, the old file's end included.
        ov.act(OverlayAction::Pages(5, 0));
        assert!(ov.turn(1, [6, 6]) && ov.turn(-1, [6, 6]));
        assert_eq!((ov.old_page, ov.new_page), (5, 0));
        // Opened past the old file's end, it goes back to like pages.
        let mut ov = OverlayView::at_page(4, [3, 6]);
        assert_eq!((ov.old_page, ov.new_page), (2, 4));
        assert!(ov.turn(-3, [3, 6]));
        assert_eq!((ov.old_page, ov.new_page), (1, 1));
    }

    #[test]
    fn a_render_fits_the_gpus_textures_and_the_engine() {
        for (wanted, max_side) in [(vec2(3000.0, 700.0), 2048), (vec2(700.3, 3000.7), 4096), (vec2(5000.0, 100.0), 32_768)] {
            let scale = render_scale(wanted, 40.0, max_side);
            let [w, h] = [wanted.x, wanted.y].map(|v| (v * scale).ceil());
            let most = (max_side as f32).min(MAX_RENDER_SIDE);
            assert!(w <= most && h <= most && w.max(h) > most * 0.9, "{w} x {h} within {most}");
        }
        assert_eq!(render_scale(vec2(600.0, 800.0), 1.5, 8192), 1.5, "a view that fits is drawn at its own scale");
    }

    #[test]
    fn the_view_keeps_clear_of_a_toolbar_in_its_margin_only() {
        let view = Rect::from_min_max(pos2(300.0, 50.0), pos2(1100.0, 850.0));
        let bar = |x: f32| Some(Rect::from_min_size(pos2(x, 64.0), vec2(50.0, 400.0)));
        assert_eq!(clear_of(view, None), view);
        assert_eq!(clear_of(view, bar(310.0)).x_range(), egui::Rangef::new(360.0, 1100.0));
        assert_eq!(clear_of(view, bar(1040.0)).x_range(), egui::Rangef::new(300.0, 1040.0));
        assert_eq!(clear_of(view, bar(600.0)), view, "put over the sheets by the user");
        assert_eq!(clear_of(view, bar(200.0)), view, "docked beside the view");
        let narrow = Rect::from_min_max(view.min, pos2(380.0, 850.0));
        assert_eq!(clear_of(narrow, bar(310.0)), narrow);
    }

    #[test]
    fn a_render_without_an_image_takes_the_last_one_away_and_is_not_asked_again() {
        let ctx = egui::Context::default();
        let mut ov = OverlayView::default();
        let request = OverlayRequest {
            old_page: 0,
            new_page: 0,
            scale: 1.0,
            origin: [0.0, 0.0],
            size: [1, 1],
            placement: Placement::default(),
            style: ov.style,
        };
        let image = OverlayImage { request, width: 1, height: 1, rgba: vec![255; 4], errors: Vec::new(), warnings: Vec::new() };
        ov.finish(&ctx, image.clone());
        assert!(ov.rendered().is_some() && ov.render_note.is_none());
        let next = OverlayRequest { origin: [1.0, 0.0], ..request };
        assert!(!ov.has(&next));
        let failed = OverlayImage { request: next, width: 0, height: 0, rgba: Vec::new(), errors: vec!["no".into()], ..image };
        ov.finish(&ctx, failed);
        assert!(ov.rendered().is_none(), "the view before doesn't stand in for one that can't be drawn");
        assert!(ov.has(&next), "not asked for again");
        ov.act(OverlayAction::Pages(1, 1));
        ov.act(OverlayAction::Pages(0, 0));
        assert!(!ov.has(&next), "asked for again on coming back, since what went wrong is no longer said");
        ov.finish(&ctx, OverlayImage { request: next, width: 0, height: 0, rgba: Vec::new(), errors: vec!["no".into()], warnings: Vec::new() });
        assert_eq!(ov.render_note.as_deref(), Some("no"));
    }

    #[test]
    fn an_outline_waits_for_the_drawing_under_it() {
        let ctx = egui::Context::default();
        let mut ov = OverlayView::default();
        ov.show_difference(0, 0, [10.0, 10.0, 20.0, 20.0]);
        let (at, visible) = (Rect::from_min_max(pos2(10.0, 10.0), pos2(20.0, 20.0)), Rect::from_min_max(Pos2::ZERO, pos2(100.0, 100.0)));
        assert_eq!((ov.outline(at, visible, 0.0), ov.outline(at, visible, 60.0)), (Some(1.0), Some(1.0)), "nothing drawn yet");
        let request = |size| OverlayRequest {
            old_page: 0,
            new_page: 0,
            scale: 1.0,
            origin: [0.0, 0.0],
            size: [size, size],
            placement: Placement::default(),
            style: OverlayStyle::default(),
        };
        let image = |size: u32| OverlayImage {
            request: request(size),
            width: size,
            height: size,
            rgba: vec![255; (size * size * 4) as usize],
            errors: Vec::new(),
            warnings: Vec::new(),
        };
        ov.finish(&ctx, image(5));
        assert_eq!(ov.outline(at, visible, 61.0), Some(1.0), "a picture that doesn't reach it");
        ov.finish(&ctx, image(100));
        assert_eq!(ov.outline(at, visible, 62.0), Some(1.0));
        assert!(ov.outline(at, visible, 62.0 + FLASH_SECONDS / 2.0).is_some_and(|left| (left - 0.5).abs() < 0.01), "fading");
        assert_eq!(ov.outline(at, visible, 62.0 + FLASH_SECONDS), None);
        // Pages that can't be drawn don't hold it on screen.
        ov.show_difference(0, 0, [10.0, 10.0, 20.0, 20.0]);
        ov.finish(&ctx, OverlayImage { rgba: Vec::new(), errors: vec!["no".into()], ..image(1) });
        assert_eq!((ov.outline(at, visible, 70.0), ov.outline(at, visible, 70.0 + FLASH_SECONDS)), (Some(1.0), None));
    }

    #[test]
    fn only_a_render_of_the_pages_shown_is_taken_with_all_it_met() {
        let ctx = egui::Context::default();
        let mut ov = OverlayView::default();
        let request = OverlayRequest {
            old_page: 0,
            new_page: 0,
            scale: 1.0,
            origin: [0.0, 0.0],
            size: [1, 1],
            placement: Placement::default(),
            style: ov.style,
        };
        let warning = pdfcraft_engine::overlay::OverlayWarning { old: false, page: 0, warning: pdfcraft_render::RenderWarning::ContentTruncated };
        let image = OverlayImage { request, width: 1, height: 1, rgba: vec![255; 4], errors: vec!["old: no".into()], warnings: vec![warning] };
        ov.finish(&ctx, image.clone());
        assert!(ov.rendered().is_some());
        assert!(ov.render_note.as_deref().is_some_and(|n| n.starts_with("old: no\n") && n.contains("left out")), "{:?}", ov.render_note);
        // Another pair, by the page boxes: the picture and its note go, and one still being drawn
        // when the pages changed is dropped.
        ov.pending = Some(request);
        ov.act(OverlayAction::Pages(1, 1));
        assert!(ov.rendered().is_none() && ov.render_note.is_none());
        ov.finish(&ctx, image);
        assert!(ov.rendered().is_none() && ov.render_note.is_none() && ov.pending.is_none());
    }

    #[test]
    fn four_picks_align_and_a_bad_pair_says_so() {
        let mut ov = OverlayView::default();
        ov.act(OverlayAction::Align);
        // The new sheet is the old one moved 10 right and 5 down.
        for at in [[100.0, 100.0], [110.0, 105.0], [400.0, 300.0], [410.0, 305.0]] {
            ov.pick(at);
        }
        assert!(!ov.is_aligning());
        assert!((ov.placement.offset[0] - 10.0).abs() < 1e-9 && (ov.placement.offset[1] - 5.0).abs() < 1e-9, "{:?}", ov.placement);
        assert!((ov.placement.scale - 1.0).abs() < 1e-9);

        // Picks on the old sheet are read where the placement shows it.
        ov.act(OverlayAction::Align);
        for at in [[110.0, 105.0], [110.0, 105.0], [410.0, 305.0], [410.0, 305.0]] {
            ov.pick(at);
        }
        assert!((ov.placement.offset[0] - 10.0).abs() < 1e-9, "already aligned stays aligned: {:?}", ov.placement);

        ov.act(OverlayAction::Align);
        for at in [[100.0, 100.0], [100.0, 100.0], [100.2, 100.0], [300.0, 300.0]] {
            ov.pick(at);
        }
        assert!(ov.note.as_deref().is_some_and(|n| n.contains("further apart")), "{:?}", ov.note);
        ov.act(OverlayAction::ResetAlignment);
        assert_eq!(ov.placement, Placement::default());
    }
}
