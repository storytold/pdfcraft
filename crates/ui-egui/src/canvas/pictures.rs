//! The document's pages as pictures: what the page view, the Pages panel, Organize and the print preview ask the
//! framework's texture contract for. Revisions say when a picture is out of date; render jobs own what they read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use craft::behavior::kurbo::Size;
use craft::pages::ui::{PageRevision, PageSource};
use craft::ui::primitives::textures::{LoadFailure, LoadedPicture, Revision, ThumbRender, ThumbRequest, ThumbSource};
use egui::{Color32, ColorImage, Rect};
use pdfcraft_engine::{DocId, Session};
use pdfcraft_render::DocInfo;
use pdfcraft_render::{InkFallback, InkMemo, PRINT_TAG, PageRenderer, RenderConfig, RenderRequest, RenderWarning, RequestKind, Tile};

use super::cache::{grayscale, texture_image};

/// A print preview picture: the page, in colour or as the monochrome print will be.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct PrintPage {
    /// The document the page belongs to. The preview's cache outlives one document, so without this a page 1 of
    /// another open PDF would be served the picture of the last one printed (#9169).
    pub doc: DocId,
    /// The page, 0-based.
    pub page: usize,
    /// Converted to luminance, as Print ▸ Print in grayscale prints it.
    pub grayscale: bool,
}

/// Which generation of each page's picture is current: a base for the whole document and a bump per page. A picture's
/// revision includes both, so a change makes the page's picture a new one and leaves the stale one as the stand-in.
#[derive(Clone, Debug, Default)]
pub struct PageRevisions {
    base: u64,
    bumps: HashMap<usize, u64>,
}

impl PageRevisions {
    /// Every page's picture is out of date.
    pub fn bump_all(&mut self) {
        self.base = self.base.wrapping_add(1);
    }

    /// Only `page`'s picture is out of date.
    pub fn bump(&mut self, page: usize) {
        let n = self.bumps.entry(page).or_insert(0);
        *n = n.wrapping_add(1);
    }

    /// The generation of `page`'s picture: the document's and the page's own.
    pub fn of(&self, page: usize) -> (u64, u64) {
        (self.base, self.bumps.get(&page).copied().unwrap_or(0))
    }
}

/// Which part of a page a render covers: the request's size step and the tile's region in the view, bit for
/// bit (`None` for the whole page). Another size step is another zoom, whose tiles are not the same pictures.
type Region = (u32, Option<[u32; 4]>);

/// How long after a Busy fallback its picture is asked for again, when no other tile of the page drew.
const RETRY_AFTER: Duration = Duration::from_millis(500);

/// Busy retries one page gets at [`RETRY_AFTER`]; after them it is asked for at [`SLOW_RETRY_AFTER`], so a slot
/// that frees late still gets its picture drawn separated.
const MAX_BUSY_RETRIES: u32 = 20;

/// The wait between Busy retries once a page has used up [`MAX_BUSY_RETRIES`].
const SLOW_RETRY_AFTER: Duration = Duration::from_secs(5);

/// A fallback note: the render that reported it (by serial), the region it covered and why.
struct PreviewNote {
    serial: u64,
    region: Region,
    warning: RenderWarning,
    /// For a Busy fallback not yet asked for again: when to ask.
    retry_at: Option<Instant>,
}

fn is_busy(warning: RenderWarning) -> bool {
    warning == RenderWarning::OverprintPreviewOff(InkFallback::Busy)
}

impl Reports {
    /// Asks for `page`'s pictures again after a Busy fallback.
    fn retry_busy(&mut self, page: usize) -> bool {
        let n = self.busy_retries.entry(page).or_insert(0);
        *n = n.saturating_add(1);
        let r = self.redraws.entry(page).or_insert(0);
        *r = r.wrapping_add(1);
        true
    }

    /// How long a new Busy fallback of `page` waits before it is asked for again: short while the page has
    /// retries left, long after.
    fn busy_wait(&self, page: usize) -> Duration {
        if self.busy_retries.get(&page).copied().unwrap_or(0) >= MAX_BUSY_RETRIES { SLOW_RETRY_AFTER } else { RETRY_AFTER }
    }
}

#[derive(Default)]
struct Reports {
    errors: HashMap<usize, String>,
    cut: BTreeSet<usize>,
    /// Pages with a render warning other than content truncation (#4340), by kind: the picture
    /// may be missing a colour or an image, or a Type 3 font's spacing may be approximate.
    warned: BTreeMap<usize, Vec<RenderWarning>>,
    /// Pages whose overprint preview did not draw, with the render that said so (by its `serial`)
    /// and why. A later render that drew the preview takes the earlier ones' notes away, and
    /// they come back only if that render, or a newer one, falls back again.
    preview_off: BTreeMap<usize, Vec<PreviewNote>>,
    /// The newest render that drew a page's preview: a fallback from an older render that
    /// reports after it is stale and writes nothing.
    preview_drawn: BTreeMap<usize, u64>,
    /// The same per picture (page and tile region): a fallback is reported per request, so a draw speaks
    /// only for the region it covered.
    region_drawn: HashMap<(usize, Region), u64>,
    /// Per page, the Busy retries asked for since it last had none waiting: after [`MAX_BUSY_RETRIES`] they come at [`SLOW_RETRY_AFTER`].
    busy_retries: HashMap<usize, u32>,
    /// Per page, how many times a drawn preview took an earlier fallback's note away. The
    /// pictures of the page's other tiles are versioned by it, so a tile that fell back is
    /// drawn again once the preview can be drawn, and one page never mixes both looks.
    /// Never reset: a revision must not repeat.
    redraws: HashMap<usize, u64>,
    /// Bumped by [`RenderReports::clear`]: a job that began before it writes nothing.
    epoch: u64,
    /// Bumped per page by [`RenderReports::forget`], the same way.
    page_epochs: HashMap<usize, u64>,
    /// Per page, and per kind of picture (whole page, or a tile of a zoomed page), the zoom of the newest
    /// job that began: a report from a job of another zoom of the same kind comes from a view that is no
    /// longer on screen and writes nothing. The whole-page picture and the tiles are asked for at
    /// different sizes at once, so they never retire each other.
    current_zoom: HashMap<(usize, bool), u32>,
    /// The last serial given to a job.
    serial: u64,
}

/// What render jobs found out about pages: why a page could not be drawn, and which pages were cut at the
/// renderer's limits. Shared with the jobs, which run on other threads.
#[derive(Clone, Default)]
pub struct RenderReports(Arc<Mutex<Reports>>);

impl RenderReports {
    fn lock(&self) -> MutexGuard<'_, Reports> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that `page`'s content was cut at the renderer's limits.
    pub fn cut(&self, page: usize) {
        self.lock().cut.insert(page);
    }

    /// Records a render warning other than content truncation for `page` (#4340), once per kind.
    #[cfg(test)]
    pub fn warn(&self, page: usize, warning: RenderWarning) {
        let mut reports = self.lock();
        let listed = reports.warned.entry(page).or_default();
        if !listed.contains(&warning) {
            listed.push(warning);
        }
    }

    /// The writer for a render job of `page` that starts now. It writes only while the reports it
    /// was made under stand: a render that began before a [`clear`](Self::clear) or a
    /// [`forget`](Self::forget) of its page describes a picture that no longer applies.
    pub fn at(&self, page: usize, region: Region) -> PageReports {
        let mut reports = self.lock();
        reports.serial = reports.serial.wrapping_add(1);
        reports.current_zoom.insert((page, region.1.is_some()), region.0);
        PageReports {
            reports: Arc::downgrade(&self.0),
            page,
            region,
            epoch: reports.epoch,
            page_epoch: reports.page_epochs.get(&page).copied().unwrap_or(0),
            serial: reports.serial,
        }
    }

    /// Forgets everything known about `page`: its content changed.
    pub fn forget(&self, page: usize) {
        let mut reports = self.lock();
        let epoch = reports.page_epochs.entry(page).or_insert(0);
        *epoch = epoch.wrapping_add(1);
        reports.preview_off.remove(&page);
        reports.preview_drawn.remove(&page);
        reports.region_drawn.retain(|(p, _), _| *p != page);
        reports.current_zoom.retain(|(p, _), _| *p != page);
        reports.busy_retries.remove(&page);
        reports.errors.remove(&page);
        reports.cut.remove(&page);
        reports.warned.remove(&page);
    }

    /// Forgets every page's reports.
    pub fn clear(&self) {
        let mut reports = self.lock();
        reports.errors.clear();
        reports.cut.clear();
        reports.warned.clear();
        reports.preview_off.clear();
        reports.preview_drawn.clear();
        reports.region_drawn.clear();
        reports.current_zoom.clear();
        reports.busy_retries.clear();
        reports.epoch = reports.epoch.wrapping_add(1);
    }

    /// How many times a drawn overprint preview replaced an earlier fallback on `page`.
    pub fn redraws(&self, page: usize) -> u64 {
        self.lock().redraws.get(&page).copied().unwrap_or(0)
    }

    /// Asks again for the pictures of pages whose Busy fallback has waited long enough that a separation
    /// slot may be free, and returns how long until the next one is due (`ZERO` when it just asked, so the
    /// caller should draw again now). `None` when no page waits.
    pub fn retry_due(&self, now: Instant) -> Option<Duration> {
        let mut reports = self.lock();
        let (mut asked, mut next) = (Vec::new(), None::<Duration>);
        for (page, notes) in &mut reports.preview_off {
            for note in notes.iter_mut() {
                let Some(at) = note.retry_at else { continue };
                if at <= now {
                    note.retry_at = None;
                    asked.push(*page);
                } else {
                    let wait = at.duration_since(now);
                    next = Some(next.map_or(wait, |n| n.min(wait)));
                }
            }
        }
        asked.sort_unstable();
        asked.dedup();
        let any = asked.iter().fold(false, |any, page| reports.retry_busy(*page) | any);
        if any { Some(Duration::ZERO) } else { next }
    }

    /// The pages that could not be rendered with the reason, in page order.
    pub fn errors(&self) -> Vec<(usize, String)> {
        let mut all: Vec<(usize, String)> = self.lock().errors.iter().map(|(p, e)| (*p, e.clone())).collect();
        all.sort_unstable_by_key(|(p, _)| *p);
        all
    }

    /// The pages cut at the renderer's limits, in page order.
    pub fn cut_pages(&self) -> Vec<usize> {
        self.lock().cut.iter().copied().collect()
    }

    /// The pages with a render warning other than content truncation (#4340), each with its
    /// kinds, in page order.
    pub fn warned_pages(&self) -> Vec<(usize, Vec<RenderWarning>)> {
        let reports = self.lock();
        let mut all: BTreeMap<usize, Vec<RenderWarning>> = reports.warned.clone();
        for (page, notes) in &reports.preview_off {
            let listed = all.entry(*page).or_default();
            for PreviewNote { warning, .. } in notes {
                if !listed.contains(warning) {
                    listed.push(*warning);
                }
            }
        }
        all.retain(|_, kinds| !kinds.is_empty());
        all.into_iter().collect()
    }
}

/// What one render job reports about its page: [`RenderReports`] for a job that began at a given
/// moment, which writes nothing once the reports it began under no longer stand. It doesn't keep
/// the reports alive: once their view closes, [`gone`](Self::gone) tells its job to stop.
pub struct PageReports {
    reports: Weak<Mutex<Reports>>,
    page: usize,
    region: Region,
    epoch: u64,
    page_epoch: u64,
    serial: u64,
}

impl PageReports {
    /// Runs `write` on the reports unless they were cleared, or the page forgotten, since this job began.
    fn write(&self, write: impl FnOnce(&mut Reports)) {
        let Some(reports) = self.reports.upgrade() else { return };
        let mut reports = reports.lock().unwrap_or_else(PoisonError::into_inner);
        if reports.epoch == self.epoch && reports.page_epochs.get(&self.page).copied().unwrap_or(0) == self.page_epoch {
            write(&mut reports);
        }
    }

    /// Whether the view these reports belong to has closed: its picture is no longer wanted.
    pub fn gone(&self) -> bool {
        self.reports.strong_count() == 0
    }

    /// The page could not be rendered.
    pub fn error(&self, message: String) {
        self.write(|r| {
            r.errors.insert(self.page, message);
        });
    }

    /// The page's content was cut at the renderer's limits.
    pub fn cut(&self) {
        self.write(|r| {
            r.cut.insert(self.page);
        });
    }

    /// A render warning other than content truncation, once per kind.
    pub fn warn(&self, warning: RenderWarning) {
        self.write(|r| {
            let listed = r.warned.entry(self.page).or_default();
            if !listed.contains(&warning) {
                listed.push(warning);
            }
        });
    }

    /// This render asked for the overprint preview: `off` is the warning that it was not drawn,
    /// or `None` when it was. Notes are per picture (page and region): a drawn render takes away the
    /// older notes of its own picture kind (whole page or tile) at its own region or another zoom, never the other kind's, and a fallback from a render older than the newest one that
    /// drew its region is stale. A Busy fallback is asked for again, at once when another tile of the
    /// page drew the preview (while the page has quick retries left), else after [`RETRY_AFTER`], and after the quick
    /// retries after [`SLOW_RETRY_AFTER`] (see [`RenderReports::retry_due`]). A report from a job
    /// of a zoom the view has since left (a newer job of the same kind began at another zoom) is ignored.
    pub fn preview(&self, off: Option<RenderWarning>) {
        self.write(|r| {
            let (page, region, serial) = (self.page, self.region, self.serial);
            if r.current_zoom.get(&(page, region.1.is_some())).is_some_and(|zoom| *zoom != region.0) {
                return; // a job of a zoom the view has left, whose draws and fallbacks no longer apply
            }
            let page_drawn = r.preview_drawn.get(&page).copied().unwrap_or(0);
            let region_drawn = r.region_drawn.get(&(page, region)).copied().unwrap_or(0);
            let busy = off.is_some_and(is_busy);
            let mut redraw = busy && page_drawn > 0 && r.busy_wait(page) == RETRY_AFTER;
            if off.is_some() && region_drawn > serial {
                if redraw {
                    r.retry_busy(page);
                }
                return;
            }
            if off.is_none() {
                let newest = r.preview_drawn.entry(page).or_insert(0);
                *newest = (*newest).max(serial);
                let newest = r.region_drawn.entry((page, region)).or_insert(0);
                *newest = (*newest).max(serial);
            }
            let tiled = region.1.is_some();
            if off.is_none() {
                // Pictures of its own kind at an older zoom are not on screen any more; the other kind's stay.
                r.region_drawn.retain(|(p, other), at| *p != page || other.0 == region.0 || other.1.is_some() != tiled || *at > serial);
            }
            let wait = r.busy_wait(page);
            let notes = r.preview_off.entry(page).or_default();
            // A draw ends the older notes of its own picture kind only: a tile never retires the whole page's note.
            notes.retain(|n| n.serial > serial || (n.region != region && (off.is_some() || n.region.0 == region.0 || n.region.1.is_some() != tiled)));
            if off.is_none() {
                // Another tile's Busy fallback not yet asked for again is asked for now.
                for note in notes.iter_mut().filter(|n| n.region != region && is_busy(n.warning)) {
                    redraw |= note.retry_at.take().is_some();
                }
            }
            if let Some(warning) = off.filter(|_| !notes.iter().any(|n| n.region == region && n.serial > serial)) {
                let retry_at = (busy && !redraw).then(|| Instant::now().checked_add(wait).unwrap_or_else(Instant::now));
                notes.push(PreviewNote { serial, region, warning, retry_at });
            }
            let any_busy = notes.iter().any(|n| is_busy(n.warning));
            if notes.is_empty() {
                r.preview_off.remove(&page);
            }
            if !any_busy {
                r.busy_retries.remove(&page);
            }
            if redraw {
                r.retry_busy(page);
            }
        });
    }
}

/// One document's pages as a [`PageSource`] and the source of print previews. It owns what a render job reads, so
/// jobs outlive the pass that made them.
pub struct DocPages<'a> {
    id: DocId,
    generation: u64,
    info: Option<&'a DocInfo>,
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    rotation: u16,
    revisions: Option<&'a PageRevisions>,
    reports: Option<RenderReports>,
    /// Draw the pages ink by ink, as they print (the main view of a document with overprint preview on).
    overprint: bool,
    /// The document's overprint-preview memory, shared by every tile of a zoomed page.
    inks: Option<InkMemo>,
}

impl<'a> DocPages<'a> {
    /// The pages of document `doc`; with no such document there are no pages.
    pub fn new(session: &'a Session, doc: DocId) -> Self {
        let document = session.get(doc);
        Self {
            id: doc,
            generation: document.map_or(0, |doc| doc.edit_generation()),
            info: document.map(|d| &d.info),
            bytes: document.map(|d| d.display.clone()).unwrap_or_default(),
            config: session.render_config(doc).unwrap_or_default(),
            rotation: 0,
            revisions: None,
            reports: None,
            overprint: false,
            inks: document.map(|d| d.renderer.ink_memo()),
        }
    }

    /// Draws the pages with overprint preview on or off; only the main view asks for it, so
    /// thumbnails and the page grid stay on the usual picture.
    #[must_use]
    pub fn overprint_preview(mut self, on: bool) -> Self {
        self.overprint = on;
        self
    }

    /// Shows the pages turned by the view's rotation (degrees clockwise).
    #[must_use]
    pub fn rotated(mut self, degrees: u16) -> Self {
        self.rotation = degrees % 360;
        self
    }

    /// Versions the pictures by `revisions`.
    #[must_use]
    pub fn revisions(mut self, revisions: &'a PageRevisions) -> Self {
        self.revisions = Some(revisions);
        self
    }

    /// Has render jobs report failures and cut pages to `reports`.
    #[must_use]
    pub fn reports(mut self, reports: &RenderReports) -> Self {
        self.reports = Some(reports.clone());
        self
    }

    fn revision_of(&self, page: usize, request: &ThumbRequest, print: Option<bool>) -> Revision {
        let generation = self.revisions.map_or((self.generation, 0), |r| r.of(page));
        let region = request.region.map(|r| [r.min.x.to_bits(), r.min.y.to_bits(), r.max.x.to_bits(), r.max.y.to_bits()]);
        // With the preview on, a tile that fell back is drawn again once another tile of the page drew it.
        let redraws = self.reports.as_ref().filter(|_| self.overprint && print.is_none()).map_or(0, |r| r.redraws(page));
        Revision::of(&(self.id, generation, request.side, region, self.rotation, print, self.overprint, redraws))
    }

    /// The job making `page` at `request`; `print` is `Some(grayscale)` for a print preview.
    fn render_page(&self, page: usize, request: &ThumbRequest, print: Option<bool>) -> ThumbRender {
        let region_key = (request.side, request.region.map(|r| [r.min.x.to_bits(), r.min.y.to_bits(), r.max.x.to_bits(), r.max.y.to_bits()]));
        let reports = self.reports.as_ref().map(|r| r.at(page, region_key));
        let Some(info) = self.info.and_then(|i| i.pages.get(page)) else {
            return ThumbRender::Later(Box::new(|_| Err(LoadFailure::Missing)));
        };
        // The region is in the turned frame the view shows; the renderer draws the page unturned.
        let region = request.region.map(|r| unturned(r, self.rotation));
        let (pw, ph) = (f64::from(info.width), f64::from(info.height));
        let part = region.map_or((pw, ph), |r| (f64::from(r.width()) * pw, f64::from(r.height()) * ph));
        let scale = (f64::from(request.side) / part.0.max(part.1).max(1e-3)) as f32;
        if !scale.is_finite() || scale <= 0.0 {
            return ThumbRender::Later(Box::new(|_| Err(LoadFailure::Unreadable)));
        }
        let tile = region.map(|r| Tile {
            x: (f64::from(r.min.x) * pw * f64::from(scale)).floor().max(0.0) as u32,
            y: (f64::from(r.min.y) * ph * f64::from(scale)).floor().max(0.0) as u32,
            w: (part.0 * f64::from(scale)).ceil().max(1.0) as u32,
            h: (part.1 * f64::from(scale)).ceil().max(1.0) as u32,
        });
        let (bytes, rotation, inks) = (self.bytes.clone(), self.rotation, self.inks.clone());
        // Installed faces draw on screen only: a print preview must match the printout.
        let config = if print.is_some() { self.config.clone() } else { self.config.clone().on_screen() };
        let config = RenderConfig { overprint_preview: self.overprint, ..config };
        let preview_asked = self.overprint && print.is_none();
        let tag = if print.is_some() { PRINT_TAG } else { 0 };
        let whole_page = tile.is_none();
        ThumbRender::Later(Box::new(move |cancel| {
            // A closed view's loader is never read again: a picture made for it would stay in its
            // queue for good, so a job whose view closed makes none.
            let unwanted = || cancel.is_cancelled() || reports.as_ref().is_some_and(PageReports::gone);
            if unwanted() {
                return Err(LoadFailure::Missing);
            }
            let mut renderer = PageRenderer::new(bytes, config);
            if let Some(inks) = &inks {
                renderer = renderer.share_inks(inks);
            }
            let req = RenderRequest { page, kind: RequestKind::Pixels, tile, scale, tag, preview: false };
            let out = renderer.render_cancellable(req, &unwanted);
            if unwanted() {
                return Err(LoadFailure::Missing);
            }
            if let Some(reports) = &reports {
                if out.warnings.contains(&RenderWarning::ContentTruncated) {
                    reports.cut();
                }
                // Every other warning is named too (#4340): a colour painted in a fallback colour,
                // a malformed indexed image, or a Type 3 font whose spacing came from its procedures.
                // The whole-page raster speaks for the page; a tile's warnings are not the page's.
                for warning in out.warnings.iter().copied().filter(|w| *w != RenderWarning::ContentTruncated) {
                    if whole_page && !matches!(warning, RenderWarning::OverprintPreviewOff(_)) {
                        reports.warn(warning);
                    }
                }
                // A tile drawn without the overprint preview shows the page without it, and a later
                // render that draws it takes that away.
                if preview_asked && out.error.is_none() {
                    reports.preview(out.warnings.iter().copied().find(|w| matches!(w, RenderWarning::OverprintPreviewOff(_))));
                }
            }
            if let Some(error) = out.error {
                log::warn!("page {}: {error}", page + 1);
                if let Some(reports) = &reports {
                    reports.error(error.clone());
                }
                return Err(LoadFailure::Message(error));
            }
            let size = [out.width as usize, out.height as usize];
            if size[0] == 0 || size[1] == 0 {
                return Err(LoadFailure::Unreadable);
            }
            let image = turned(texture_image(size, out.rgba), rotation);
            Ok(LoadedPicture::Image(if print == Some(true) { grayscale(image) } else { image }))
        }))
    }
}

impl PageSource for DocPages<'_> {
    fn page_revision(&self, page: usize) -> Option<PageRevision> {
        let (document, page) = self.revisions?.of(page);
        Some(PageRevision { document, page })
    }

    fn page_count(&self) -> usize {
        self.info.map_or(0, |i| i.pages.len())
    }

    fn page_size(&self, page: usize) -> Size {
        let Some(p) = self.info.and_then(|i| i.pages.get(page)) else { return Size::ZERO };
        let (w, h) = turned_size(f64::from(p.width), f64::from(p.height), self.rotation);
        Size::new(w, h)
    }

    fn page_label(&self, page: usize) -> String {
        self.info.and_then(|i| i.pages.get(page)).map_or_else(|| (page + 1).to_string(), |p| p.label.clone())
    }
}

impl ThumbSource<usize> for DocPages<'_> {
    fn revision(&self, key: &usize, request: &ThumbRequest) -> Revision {
        self.revision_of(*key, request, None)
    }

    fn render(&self, key: &usize, request: &ThumbRequest) -> ThumbRender {
        self.render_page(*key, request, None)
    }
}

impl ThumbSource<PrintPage> for DocPages<'_> {
    fn revision(&self, key: &PrintPage, request: &ThumbRequest) -> Revision {
        self.revision_of(key.page, request, Some(key.grayscale))
    }

    fn render(&self, key: &PrintPage, request: &ThumbRequest) -> ThumbRender {
        self.render_page(key.page, request, Some(key.grayscale))
    }
}

/// The size of a `width` x `height` page once it is turned `rotation` degrees: a quarter turn swaps the sides.
fn turned_size(width: f64, height: f64, rotation: u16) -> (f64, f64) {
    if rotation % 180 == 90 { (height, width) } else { (width, height) }
}

/// The part of the unturned page that shows as `region` (fractions) once the page is turned `rotation` degrees
/// clockwise.
fn unturned(region: Rect, rotation: u16) -> Rect {
    let (u0, u1, v0, v1) = (region.min.x, region.max.x, region.min.y, region.max.y);
    match rotation % 360 {
        90 => Rect::from_min_max(egui::pos2(v0, 1.0 - u1), egui::pos2(v1, 1.0 - u0)),
        180 => Rect::from_min_max(egui::pos2(1.0 - u1, 1.0 - v1), egui::pos2(1.0 - u0, 1.0 - v0)),
        270 => Rect::from_min_max(egui::pos2(1.0 - v1, u0), egui::pos2(1.0 - v0, u1)),
        _ => region,
    }
}

/// `image` turned `rotation` degrees clockwise (a multiple of 90; anything else leaves it).
fn turned(image: ColorImage, rotation: u16) -> ColorImage {
    let [w, h] = image.size;
    let at = |x: usize, y: usize| image.pixels.get(y.saturating_mul(w).saturating_add(x)).copied().unwrap_or(Color32::TRANSPARENT);
    match rotation % 360 {
        90 => ColorImage::new([h, w], (0..w).flat_map(|y| (0..h).map(move |x| (x, y))).map(|(x, y)| at(y, h - 1 - x)).collect()),
        180 => ColorImage::new([w, h], image.pixels.iter().rev().copied().collect()),
        270 => ColorImage::new([h, w], (0..w).flat_map(|y| (0..h).map(move |x| (x, y))).map(|(x, y)| at(w - 1 - y, x)).collect()),
        _ => image,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #4340: every warning a page's whole-page render reports is kept once per page, and a
    /// page's reports go together when its content changes.
    #[test]
    fn a_pages_render_warnings_are_kept_once_each() {
        let reports = RenderReports::default();
        reports.warn(0, RenderWarning::ColourFallback);
        reports.warn(0, RenderWarning::ColourFallback);
        reports.warn(0, RenderWarning::MalformedIndexedImage);
        reports.warn(1, RenderWarning::Type3WidthsMissing);
        reports.cut(0);
        assert_eq!(
            reports.warned_pages(),
            vec![(0, vec![RenderWarning::ColourFallback, RenderWarning::MalformedIndexedImage]), (1, vec![RenderWarning::Type3WidthsMissing])]
        );
        assert_eq!(reports.cut_pages(), vec![0], "content truncation keeps its own bar");
        reports.forget(0);
        assert_eq!(reports.warned_pages(), vec![(1, vec![RenderWarning::Type3WidthsMissing])]);
        reports.warn(0, RenderWarning::ColourFallback);
        reports.clear();
        assert!(reports.warned_pages().is_empty());
    }

    fn busy() -> RenderWarning {
        RenderWarning::OverprintPreviewOff(InkFallback::Busy)
    }

    /// A render that fell back because every slot was busy is retried: the picture that then
    /// draws the preview takes the page's note away, and keeps the page's other warnings.
    #[test]
    fn a_preview_that_draws_later_takes_the_earlier_fallback_note_away() {
        let reports = RenderReports::default();
        reports.warn(0, RenderWarning::ColourFallback);
        let (first, second) = (reports.at(0, (0, None)), reports.at(0, (0, None)));
        first.preview(Some(busy()));
        assert_eq!(reports.warned_pages(), vec![(0, vec![RenderWarning::ColourFallback, busy()])]);
        second.preview(None);
        assert_eq!(reports.warned_pages(), vec![(0, vec![RenderWarning::ColourFallback])]);
    }

    /// A render that began after another one speaks for the page at least as late: an older
    /// render that finishes drawing the preview does not erase a newer render's fallback.
    #[test]
    fn an_older_render_that_draws_does_not_erase_a_newer_fallback() {
        let reports = RenderReports::default();
        let (older, newer) = (reports.at(0, (0, None)), reports.at(0, (0, None)));
        newer.preview(Some(busy()));
        older.preview(None);
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])]);
    }

    /// Two renders start; the newer one draws the preview, then the older one reports a fallback:
    /// that late report must not bring the warning back.
    #[test]
    fn an_older_fallback_that_reports_after_a_newer_render_drew_writes_nothing() {
        let reports = RenderReports::default();
        let (older, newer) = (reports.at(0, (0, None)), reports.at(0, (0, None)));
        newer.preview(None);
        older.preview(Some(busy()));
        assert!(reports.warned_pages().is_empty());
        reports.at(0, (0, None)).preview(Some(busy()));
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])], "a render newer than the drawn one still reports");
    }

    /// Turning the preview off clears the reports; a render that began before that and ends
    /// after it writes nothing, so the bar never describes a setting that is no longer on.
    #[test]
    fn a_render_that_began_before_the_reports_were_cleared_writes_nothing() {
        let reports = RenderReports::default();
        let cleared = reports.at(0, (0, None));
        reports.clear();
        cleared.preview(Some(busy()));
        cleared.warn(RenderWarning::ColourFallback);
        cleared.cut();
        cleared.error("late".into());
        assert!(reports.warned_pages().is_empty() && reports.cut_pages().is_empty() && reports.errors().is_empty());
        let current = reports.at(0, (0, None));
        let stale = reports.at(1, (0, None));
        reports.forget(1);
        stale.preview(Some(busy()));
        stale.warn(RenderWarning::ColourFallback);
        current.preview(Some(busy()));
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])], "only the page that was not forgotten");
    }

    /// Two tiles of one page: the first finds every slot busy and is drawn the usual way, the
    /// second then gets the separated composite. The first must be drawn again, or the page
    /// would show both looks at once.
    #[test]
    fn a_tile_that_fell_back_is_drawn_again_once_a_later_tile_drew_the_preview() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut request = ThumbRequest::for_cell(256.0, 1.0);
        request.region = Some(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 0.5)));
        let first_look = pages.revision(&0usize, &request);
        let (busy_tile, ready_tile) = (reports.at(0, (0, Some([0; 4]))), reports.at(0, (0, Some([1; 4]))));
        busy_tile.preview(Some(busy()));
        assert_eq!(pages.revision(&0usize, &request), first_look, "a fallback alone changes nothing");
        ready_tile.preview(None);
        assert_ne!(pages.revision(&0usize, &request), first_look, "the earlier fallback tile is a new picture to draw");
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])], "its note stays until that tile is drawn again");
        let after = pages.revision(&0usize, &request);
        reports.at(0, (0, Some([0; 4]))).preview(None);
        assert!(reports.warned_pages().is_empty());
        reports.at(0, (0, Some([1; 4]))).preview(None);
        assert_eq!(pages.revision(&0usize, &request), after, "tiles that all drew it stay as they are");
    }

    /// The other orders of the same two tiles: the ready tile reports first and the busy one
    /// later, whether it began before or after it. The busy tile is drawn again either way.
    #[test]
    fn a_busy_tile_is_drawn_again_whichever_order_the_two_tiles_report_in() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut request = ThumbRequest::for_cell(256.0, 1.0);
        request.region = Some(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 0.5)));
        let look = pages.revision(&0usize, &request);
        let (began_first, began_second) = (reports.at(0, (0, Some([0; 4]))), reports.at(0, (0, Some([1; 4]))));
        began_second.preview(None);
        let drawn = pages.revision(&0usize, &request);
        assert_eq!(drawn, look, "a draw with no fallback changes nothing");
        began_first.preview(Some(busy()));
        let after_late_fallback = pages.revision(&0usize, &request);
        assert_ne!(after_late_fallback, drawn, "an older render's fallback, reported after a draw");
        reports.at(0, (0, Some([0; 4]))).preview(Some(busy()));
        assert_ne!(pages.revision(&0usize, &request), after_late_fallback, "a newer render's fallback, reported after a draw");
    }

    /// Busy to ready on a zoomed page: every tile first falls back, the page is asked for again, then one tile
    /// draws the separated look while another still falls back. Whatever the order, no tile keeps the
    /// ordinary look once the plate is available: each is a new picture until all of them drew it.
    #[test]
    fn a_zoomed_page_never_keeps_a_mix_of_ordinary_and_separated_tiles_once_the_plate_is_ready() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut request = ThumbRequest::for_cell(256.0, 1.0);
        request.region = Some(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 0.5)));
        let (a, b) = ((256, Some([0; 4])), (256, Some([1; 4])));
        let (first_a, first_b) = (reports.at(0, a), reports.at(0, b));
        first_a.preview(Some(busy()));
        first_b.preview(Some(busy()));
        let all_busy = pages.revision(&0usize, &request);
        let now = Instant::now();
        assert_eq!(reports.retry_due(now + RETRY_AFTER), Some(Duration::ZERO));
        let retried = pages.revision(&0usize, &request);
        assert_ne!(retried, all_busy, "the all-busy page is drawn again");
        let (second_a, second_b) = (reports.at(0, a), reports.at(0, b));
        second_a.preview(None);
        second_b.preview(Some(busy()));
        let mixed = pages.revision(&0usize, &request);
        assert_ne!(mixed, retried, "a tile that is still ordinary is drawn again once another is separated");
        reports.at(0, b).preview(None);
        assert!(reports.warned_pages().is_empty(), "every tile drew the separated look");
        assert_eq!(pages.revision(&0usize, &request), mixed, "and nothing is asked for again");
    }

    /// A page of cyan with a magenta square overprinted on it (`/OP /op /OPM 1`): drawn the usual way the
    /// magenta knocks the cyan out, ink by ink the two inks mix where they overlap.
    fn overprint_pdf() -> Arc<Vec<u8>> {
        let content = "1 0 0 0 k 0 0 200 200 re f /GS1 gs 0 1 0 0 k 50 50 100 100 re f";
        let pdf = format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> >> /Contents 4 0 R >> endobj\n\
             4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF",
            content.len()
        );
        Arc::new(pdf.into_bytes())
    }

    /// A tile that keeps finding the slots busy beside a page that drew is asked for again only while the
    /// quick retries last; after them it waits, so a busy slot never makes the view redraw every frame.
    #[test]
    fn a_busy_tile_beside_a_drawn_page_does_not_redraw_every_frame() {
        let reports = RenderReports::default();
        reports.at(0, (0, None)).preview(None);
        for _ in 0..100 {
            reports.at(0, (0, Some([0, 0, 10, 10]))).preview(Some(busy()));
        }
        let asked = reports.redraws(0);
        assert!(asked <= u64::from(MAX_BUSY_RETRIES) + 1, "asked {asked} times for a tile that stayed busy");
    }

    /// Past the quick retries the plain picture is still replaced: the slow retry draws the page again and,
    /// the slot now free, the picture that comes back is the separated one.
    #[test]
    fn the_plain_picture_is_replaced_by_the_separated_one_when_a_slot_frees_after_the_quick_retries() {
        use pdfcraft_render::RenderPool;
        let mut session = Session::new();
        let id = session.open_new("op.pdf", overprint_pdf()).expect("opens");
        let reports = RenderReports::default();
        let live = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut dead = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let gone = RenderPool::new(live.bytes.clone(), 1, RenderConfig::default());
        dead.inks = Some(gone.ink_memo());
        drop(gone);
        let request = ThumbRequest::for_cell(256.0, 1.0);
        let draw = |source: &DocPages| {
            let ThumbRender::Later(job) = source.render(&0usize, &request) else { panic!("the page renders later") };
            let Ok(LoadedPicture::Image(image)) = job(&craft::host::queue::Cancel::new()) else { panic!("the page draws") };
            let [w, h] = image.size;
            image.pixels[(h / 2) * w + w / 2]
        };
        let separated = |c: Color32| c.r() < 120 && c.g() < 120 && c.b() > 100;
        assert!(!separated(draw(&dead)), "no plate: the page is ordinary");
        let now = Instant::now();
        for _ in 0..MAX_BUSY_RETRIES + 2 {
            reports.retry_due(now + RETRY_AFTER * 100);
            draw(&dead);
        }
        let plain = live.revision(&0usize, &request);
        let waiting = reports.retry_due(Instant::now() + RETRY_AFTER * 2);
        assert!(waiting.is_some_and(|wait| wait > RETRY_AFTER), "the quick retries are spent: the next one waits {waiting:?}");
        assert_eq!(reports.retry_due(Instant::now() + SLOW_RETRY_AFTER * 2), Some(Duration::ZERO), "the slow retry comes");
        assert_ne!(live.revision(&0usize, &request), plain, "the page is a new picture to draw");
        assert!(separated(draw(&live)), "the freed slot draws the separated look in place of the plain one");
        assert!(reports.warned_pages().is_empty(), "and nothing is left noted");
    }

    /// One viewport of four tiles, as the canvas draws them: a tile is drawn again when its revision is not the one
    /// it was drawn at. The tiles first fall back (the separation pool is gone), then two draw ink by ink while two
    /// still fall back, then all do. At no moment may a tile left in the ordinary look sit among separated ones as
    /// though it were current, and when the plate is ready every tile ends up separated.
    #[test]
    fn a_viewport_of_tiles_never_keeps_the_ordinary_look_beside_the_separated_one() {
        use pdfcraft_render::RenderPool;
        let mut session = Session::new();
        let id = session.open_new("op.pdf", overprint_pdf()).expect("opens");
        let reports = RenderReports::default();
        let live = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut dead = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let gone = RenderPool::new(live.bytes.clone(), 1, RenderConfig::default());
        dead.inks = Some(gone.ink_memo());
        drop(gone); // its memo is closed: every render through it falls back as Busy
        let quarter = |x: f32, y: f32| {
            let mut request = ThumbRequest::for_cell(256.0, 1.0);
            request.region = Some(Rect::from_min_max(egui::pos2(x, y), egui::pos2(x + 0.5, y + 0.5)));
            request
        };
        let tiles = [quarter(0.0, 0.0), quarter(0.5, 0.0), quarter(0.0, 0.5), quarter(0.5, 0.5)];
        // Where each tile meets the page's centre, inside the overprinted square.
        let probe = |tile: usize, image: &ColorImage| {
            let [w, h] = image.size;
            let (x, y) = (if tile.is_multiple_of(2) { w - 8 } else { 8 }, if tile < 2 { h - 8 } else { 8 });
            image.pixels[y * w + x]
        };
        let separated = |c: Color32| c.r() < 120 && c.g() < 120 && c.b() > 100;
        let mut shown: Vec<Option<(Revision, ColorImage)>> = vec![None; 4];
        let draw = |shown: &mut Vec<Option<(Revision, ColorImage)>>, sources: [&DocPages; 4]| {
            let mut drawn = 0;
            for (i, source) in sources.into_iter().enumerate() {
                let current = source.revision(&0usize, &tiles[i]);
                if shown[i].as_ref().is_some_and(|(at, _)| *at == current) {
                    continue;
                }
                let ThumbRender::Later(job) = source.render(&0usize, &tiles[i]) else { panic!("a tile renders later") };
                let Ok(LoadedPicture::Image(image)) = job(&craft::host::queue::Cancel::new()) else { panic!("the tile draws") };
                shown[i] = Some((current, image));
                drawn += 1;
            }
            drawn
        };
        let no_mix = |shown: &[Option<(Revision, ColorImage)>], what: &str| {
            let looks: Vec<bool> = shown.iter().enumerate().map(|(i, s)| separated(probe(i, &s.as_ref().expect("drawn").1))).collect();
            if looks.iter().any(|s| *s) && looks.iter().any(|s| !*s) {
                for (i, s) in shown.iter().enumerate().filter(|(i, _)| !looks[*i]) {
                    let current = live.revision(&0usize, &tiles[i]);
                    assert_ne!(s.as_ref().map(|(at, _)| *at), Some(current), "{what}: ordinary tile {i} sits among separated ones as current");
                }
            }
        };
        assert_eq!(draw(&mut shown, [&dead; 4]), 4);
        assert!(shown.iter().enumerate().all(|(i, s)| !separated(probe(i, &s.as_ref().expect("drawn").1))), "no plate: all ordinary");
        no_mix(&shown, "all busy");
        // The separation waits a moment, then is asked for again.
        assert_eq!(reports.retry_due(Instant::now() + RETRY_AFTER * 2), Some(Duration::ZERO));
        // Two tiles now find the plate, two still do not.
        assert_eq!(draw(&mut shown, [&live, &live, &dead, &dead]), 4, "the retry draws the page's tiles again");
        assert!(separated(probe(0, &shown[0].as_ref().expect("drawn").1)) && separated(probe(1, &shown[1].as_ref().expect("drawn").1)));
        no_mix(&shown, "two ready, two busy");
        // The plate is ready for all.
        assert!(draw(&mut shown, [&live; 4]) >= 2, "the tiles still ordinary are drawn again");
        no_mix(&shown, "all ready");
        assert!((0..4).all(|i| separated(probe(i, &shown[i].as_ref().expect("drawn").1))), "every tile ends separated");
        assert!(reports.warned_pages().is_empty(), "and no fallback is left standing");
        assert_eq!(draw(&mut shown, [&live; 4]), 0, "nothing is drawn again");
    }

    /// A tile that drew the preview speaks for its own region: another tile's fallback note stays.
    #[test]
    fn a_tile_that_draws_does_not_erase_another_tiles_fallback_note() {
        let reports = RenderReports::default();
        let (fell_back, drew) = (reports.at(0, (0, Some([0; 4]))), reports.at(0, (0, Some([1; 4]))));
        fell_back.preview(Some(RenderWarning::OverprintPreviewOff(InkFallback::TooSlow)));
        drew.preview(None);
        assert_eq!(reports.warned_pages(), vec![(0, vec![RenderWarning::OverprintPreviewOff(InkFallback::TooSlow)])]);
        reports.at(0, (0, Some([0; 4]))).preview(None);
        assert!(reports.warned_pages().is_empty(), "the tile's own later draw clears it");
    }

    /// Tiles of an earlier zoom are no longer on screen: a draw at the new zoom ends their notes.
    #[test]
    fn a_draw_at_a_new_zoom_ends_the_notes_of_the_old_zoom() {
        let reports = RenderReports::default();
        let old_tile = reports.at(0, (256, Some([0; 4])));
        old_tile.preview(Some(busy()));
        assert!(!reports.warned_pages().is_empty());
        let new_tile = reports.at(0, (512, Some([1; 4])));
        new_tile.preview(None);
        assert!(reports.warned_pages().is_empty(), "the old zoom's tile never renders again");
        assert_eq!(reports.retry_due(Instant::now() + RETRY_AFTER * 2), None, "and is not asked for again");
    }

    /// A tile starts at zoom A, the view draws at zoom B, then the old tile reports Busy: the retired
    /// view's report writes no note, asks for no retry and does not invalidate the page's current pictures.
    #[test]
    fn a_late_fallback_from_a_zoom_the_view_has_left_writes_nothing() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut request = ThumbRequest::for_cell(256.0, 1.0);
        request.region = Some(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 0.5)));
        let old_zoom = reports.at(0, (256, Some([0; 4])));
        let new_zoom = reports.at(0, (512, Some([1; 4])));
        new_zoom.preview(None);
        let look = pages.revision(&0usize, &request);
        old_zoom.preview(Some(busy()));
        assert!(reports.warned_pages().is_empty(), "the old zoom's warning does not come back");
        assert_eq!(reports.retry_due(Instant::now() + RETRY_AFTER * 2), None, "and is not asked for again");
        assert_eq!(pages.revision(&0usize, &request), look, "the current pictures stay valid");
    }

    /// The whole-page picture and a detail tile of one page are asked for at different sizes in the same pass:
    /// neither retires the other, so a Busy whole page still notes and retries after the tile began.
    #[test]
    fn a_whole_page_and_a_tile_at_different_sizes_do_not_retire_each_other() {
        let reports = RenderReports::default();
        let whole = reports.at(0, (256, None));
        let tile = reports.at(0, (1024, Some([0; 4])));
        tile.preview(None);
        whole.preview(Some(busy()));
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])], "the whole page's fallback is kept");
    }

    /// A whole-page preview draws, a tile at another zoom draws, then an older whole-page render reports Busy:
    /// the tile's draw must not forget the whole page's, so the late fallback writes no note.
    #[test]
    fn a_tile_at_another_zoom_does_not_make_a_late_whole_page_fallback_current() {
        let reports = RenderReports::default();
        let older = reports.at(0, (256, None));
        let whole = reports.at(0, (256, None));
        let tile = reports.at(0, (1024, Some([0; 4])));
        whole.preview(None);
        tile.preview(None);
        older.preview(Some(busy()));
        assert!(reports.warned_pages().is_empty(), "the late whole-page fallback is stale");
    }

    /// The other completion order of the whole page and a tile at different sizes: the whole page falls back
    /// Busy first, then the tile draws. The tile's draw leaves the whole page's note and asks for it again.
    #[test]
    fn a_tile_that_draws_keeps_a_busy_whole_page_note_and_asks_for_it_again() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let request = ThumbRequest::for_cell(256.0, 1.0);
        let look = pages.revision(&0usize, &request);
        let whole = reports.at(0, (256, None));
        let tile = reports.at(0, (1024, Some([0; 4])));
        whole.preview(Some(busy()));
        assert_eq!(pages.revision(&0usize, &request), look, "a fallback alone changes nothing");
        tile.preview(None);
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])], "the whole page's fallback is kept");
        let asked = pages.revision(&0usize, &request);
        assert_ne!(asked, look, "and the whole page is drawn again");
        assert_eq!(pages.revision(&0usize, &request), asked, "once");
    }

    /// Renders 1, 2, 3 of one tile: 3 reports Busy, then 1 reports Busy, then 2 draws. The older
    /// report must not take the newer one's place, so 2's draw leaves 3's note.
    #[test]
    fn an_older_fallback_does_not_replace_a_newer_one_of_the_same_tile() {
        let reports = RenderReports::default();
        let (first, second, third) = (reports.at(0, (0, None)), reports.at(0, (0, None)), reports.at(0, (0, None)));
        third.preview(Some(busy()));
        first.preview(Some(busy()));
        second.preview(None);
        assert_eq!(reports.warned_pages(), vec![(0, vec![busy()])]);
    }

    /// A page whose every tile found the slots busy, with none drawn, is asked for again after a wait; once
    /// its quick retries are spent it is asked for at a slower pace, never given up on, so a slot that
    /// frees late still gets the page drawn separated.
    #[test]
    fn a_page_that_found_every_slot_busy_is_still_asked_for_after_its_quick_retries() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let request = ThumbRequest::for_cell(256.0, 1.0);
        let look = pages.revision(&0usize, &request);
        reports.at(0, (0, None)).preview(Some(busy()));
        let now = Instant::now();
        let wait = reports.retry_due(now).expect("a retry is waiting");
        assert!(wait > Duration::ZERO && wait <= RETRY_AFTER);
        assert_eq!(pages.revision(&0usize, &request), look, "not yet");
        assert_eq!(reports.retry_due(now + RETRY_AFTER), Some(Duration::ZERO), "now it is due");
        assert_ne!(pages.revision(&0usize, &request), look, "the page is a new picture to draw");
        assert_eq!(reports.retry_due(now + RETRY_AFTER), None, "asked for once per fallback");
        for _ in 0..MAX_BUSY_RETRIES + 2 {
            reports.at(0, (0, None)).preview(Some(busy()));
            reports.retry_due(now + RETRY_AFTER * 100);
        }
        let capped = pages.revision(&0usize, &request);
        reports.at(0, (0, None)).preview(Some(busy()));
        let slow = reports.retry_due(now + RETRY_AFTER).expect("a retry is waiting");
        assert!(slow > RETRY_AFTER, "past its share the wait is longer");
        assert_eq!(pages.revision(&0usize, &request), capped);
        assert_eq!(reports.retry_due(now + SLOW_RETRY_AFTER * 2), Some(Duration::ZERO), "but it is still asked for");
        assert_ne!(pages.revision(&0usize, &request), capped, "so a slot that frees late gets its picture");
    }

    /// Fallbacks that would only repeat do not make the page draw again, or a page that is
    /// always too slow would draw forever.
    #[test]
    fn a_fallback_that_would_repeat_does_not_redraw_the_page() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 200.0, 1).expect("blank");
        let id = session.open_new("blank.pdf", blank).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let request = ThumbRequest::for_cell(256.0, 1.0);
        reports.at(0, (0, None)).preview(None);
        let look = pages.revision(&0usize, &request);
        reports.at(0, (0, None)).preview(Some(RenderWarning::OverprintPreviewOff(InkFallback::TooSlow)));
        assert_eq!(pages.revision(&0usize, &request), look);
    }

    /// A page with more spot inks than are separated, `n` columns of one ink each.
    fn spot_inks_pdf(n: usize) -> Arc<Vec<u8>> {
        let spaces: String = (0..n).map(|i| format!("/C{i} [/Separation /Ink{i} /DeviceCMYK 5 0 R] ")).collect();
        let content: String = (0..n).map(|i| format!("/C{i} cs 1 sc {} 0 4 200 re f ", i * 5)).collect();
        let pdf = format!(
            "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ColorSpace << {spaces}>> >> /Contents 4 0 R >> endobj\n\
             4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
             5 0 obj << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [0 1 1 0] /N 1 >> endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF",
            content.len()
        );
        Arc::new(pdf.into_bytes())
    }

    /// A zoomed page is drawn tile by tile: a tile drawn without the overprint preview shows the
    /// page without it, so the page's warning bar must say so.
    #[test]
    fn a_tile_drawn_without_the_overprint_preview_warns_for_its_page() {
        let mut session = Session::new();
        let id = session.open_new("inks.pdf", spot_inks_pdf(40)).expect("opens");
        let reports = RenderReports::default();
        let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
        let mut request = ThumbRequest::for_cell(256.0, 1.0);
        request.region = Some(Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(0.5, 0.5)));
        let ThumbRender::Later(job) = pages.render(&0usize, &request) else { panic!("a page renders later") };
        assert!(job(&craft::host::queue::Cancel::new()).is_ok(), "the tile is drawn the usual way");
        assert_eq!(reports.warned_pages(), vec![(0, vec![RenderWarning::OverprintPreviewOff(InkFallback::TooManyInks)])]);
    }

    /// A job whose view closed before it ran makes no picture: its view's loader is never read
    /// again, so a picture would stay queued there for good.
    #[test]
    fn a_job_for_a_closed_view_makes_no_picture() {
        let mut session = Session::new();
        let id = session.open_new("inks.pdf", spot_inks_pdf(40)).expect("opens");
        let reports = RenderReports::default();
        let job = {
            let pages = DocPages::new(&session, id).reports(&reports).overprint_preview(true);
            let ThumbRender::Later(job) = pages.render(&0usize, &ThumbRequest::for_cell(256.0, 1.0)) else { panic!("a page renders later") };
            job
        };
        drop(reports);
        assert!(matches!(job(&craft::host::queue::Cancel::new()), Err(LoadFailure::Missing)), "the closed view's job stops");
    }

    use crate::PdfCraftApp;
    use craft::host::{AppInfo, Host, ManualJobs, Wake};
    use egui_kittest::Harness;

    /// Runs frames and the queued jobs until every picture has landed.
    fn settle(h: &mut Harness<'static, PdfCraftApp>, jobs: &ManualJobs) {
        for _ in 0..40 {
            h.run_steps(1);
            if jobs.run_all() == 0 && !h.state().render_pending() {
                return;
            }
        }
        panic!("the pictures never settled");
    }

    /// The view rotation reaches the Pages panel's thumbnails: a quarter turn swaps a page's sides, a half turn keeps
    /// them, and the picture is a new revision so a stale one is not shown.
    #[test]
    fn rotated_thumbnails_swap_the_page_sides_on_a_quarter_turn() {
        assert_eq!(turned_size(200.0, 300.0, 0), (200.0, 300.0));
        assert_eq!(turned_size(200.0, 300.0, 90), (300.0, 200.0));
        assert_eq!(turned_size(200.0, 300.0, 180), (200.0, 300.0));
        assert_eq!(turned_size(200.0, 300.0, 270), (300.0, 200.0));
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 300.0, 1).expect("a blank page");
        let id = session.open_new("a.pdf", blank).expect("document");
        let plain = DocPages::new(&session, id);
        let turned = DocPages::new(&session, id).rotated(90);
        let (before, after) = (plain.page_size(0), turned.page_size(0));
        assert_eq!((after.width, after.height), (before.height, before.width));
        let request = ThumbRequest::for_cell(96.0, 1.0);
        assert_ne!(plain.revision(&0usize, &request), turned.revision(&0usize, &request));
    }

    #[test]
    fn organize_thumbnails_change_revision_on_rotation_and_document_switch() {
        let mut session = Session::new();
        let blank = session.create_blank(200.0, 300.0, 2).expect("two blank pages");
        let first = session.open_new("first.pdf", blank.clone()).expect("first document");
        let second = session.open_new("second.pdf", blank).expect("second document");
        let request = ThumbRequest::for_cell(96.0, 1.0);
        let revision = |session: &Session, id| DocPages::new(session, id).revision(&0usize, &request);
        let initial = revision(&session, first);
        assert_ne!(initial, revision(&session, second));
        session.apply(first, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).expect("rotate first page");
        assert_ne!(initial, revision(&session, first));
    }

    /// A page edit must queue a render for that page only and a document change one for every page: a wrong bump
    /// leaves a stale picture on screen with no error.
    #[test]
    fn a_page_edit_makes_its_picture_a_new_revision_and_leaves_the_others() {
        let jobs = Arc::new(ManualJobs::new());
        let queue = jobs.clone();
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            {
                let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(queue.clone()).build();
                let services = crate::AppServices::new(
                    Wake::none(),
                    craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::SystemClipboard::new()),
                    None,
                    None,
                    craft::platform::open::FileIntake::new(Wake::none()).0,
                    craft::platform::watch::FileWatch::new(Wake::none()).inline(),
                );
                let mut app = PdfCraftApp::with_host(Arc::new(host), services);
                let blank = app.session.create_blank(200.0, 300.0, 3).expect("a blank document");
                app.open_bytes(&egui::Context::default(), "three.pdf", None, blank.as_ref().clone()).expect("opens");
                app
            }
        });
        settle(&mut h, &jobs);
        // One frame queues what the change outdates; the jobs wait for the test to run them.
        h.state_mut().views[0].page_changed(1);
        h.run_steps(1);
        let edited = jobs.waiting();
        settle(&mut h, &jobs);
        let info = {
            let app = h.state();
            app.session.get(app.views[0].id).expect("the document").info.clone()
        };
        let ctx = h.ctx.clone();
        h.state_mut().views[0].document_changed(&ctx, &info);
        h.run_steps(1);
        let all = jobs.waiting();
        assert!(edited >= 1, "the edited page is rendered again");
        assert!(edited < all, "the other pages keep their pictures: {edited} jobs for one page, {all} for the document");
    }
}
