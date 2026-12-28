//! Print production ▸ Output preview: while the panel is open, the pages on screen show what their inks print
//! (each page separated into plates on the host's jobs, then composed back), the panel lists the inks with a switch
//! each, reads every ink's coverage under the pointer, and marks where the total area coverage passes a limit.
//! A simulation profile loaded from a file shows the pages as that press would print their inks.

mod panel;
mod profile;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use craft::host::queue::{JobQueue, Priority, QueueOptions};
use craft::host::{Host, Wake};
use pdfcraft_render::{Coverage, Separations};

use crate::canvas::PageXform;

pub(crate) use panel::panel;
pub(crate) use profile::LoadedProfile;

/// The longest side a page is separated at, in device pixels. Separations do not follow the zoom (each zoom step would
/// separate the page again); this keeps a page sharp at about 180 dpi on A4, within `MAX_PLATE_PIXELS`.
const LONG_SIDE: f32 = 2000.0;
/// Pages kept separated at once: the current one and its neighbours on screen.
const KEEP: usize = 4;
/// Where the total area coverage is above the limit, the composite shows this colour.
const MARK: [u8; 3] = [0, 220, 0];
/// The limit the panel starts with, in percent: a common limit for coated stock.
const DEFAULT_LIMIT: f32 = 300.0;

/// What a page was separated from: the document as displayed, its edit generation and the option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Source {
    display: usize,
    generation: u64,
    overprint: bool,
}

/// How the composite was drawn.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    hidden: BTreeSet<String>,
    warn: Option<u32>,
}

struct Entry {
    source: Source,
    result: Result<Arc<Separations>, String>,
    texture: Option<(Look, egui::TextureHandle)>,
    /// The page's highest total area coverage over the inks that were on, worked out once per ink set.
    max_total: Option<(BTreeSet<String>, f32)>,
}

/// The separation in flight: its serial (an older job's result is stale), its page and what it separates.
#[derive(Clone, Copy)]
struct Running {
    serial: u64,
    page: usize,
    source: Source,
}

/// Output preview state of one document view.
pub(crate) struct OutputPreview {
    /// Honour overprinting (`OP`, `op`, `OPM`) as a separating device does.
    pub(crate) overprint: bool,
    /// Inks switched off, by name.
    pub(crate) hidden: BTreeSet<String>,
    /// Show where the total area coverage is above `limit`.
    pub(crate) warn: bool,
    /// The total area coverage limit, in percent.
    pub(crate) limit: f32,
    /// The simulation profile loaded from a file, which the pages are shown through.
    pub(crate) profile: Option<LoadedProfile>,
    pages: HashMap<usize, Entry>,
    queue: Option<JobQueue<u64, Result<Separations, String>>>,
    running: Option<Running>,
    serial: u64,
    /// The ink coverage under the pointer, read by the page's painter (which only borrows the view): (page, coverage).
    hover: Mutex<Option<(usize, Coverage)>>,
    open: bool,
    /// The pages the canvas last reported on screen.
    last_on_screen: Vec<usize>,
    /// The egui frame this view was last prepared in.
    seen: u64,
}

impl Default for OutputPreview {
    fn default() -> Self {
        Self {
            overprint: true,
            hidden: BTreeSet::new(),
            warn: false,
            limit: DEFAULT_LIMIT,
            profile: None,
            pages: HashMap::new(),
            queue: None,
            running: None,
            serial: 0,
            hover: Mutex::new(None),
            open: false,
            last_on_screen: Vec::new(),
            seen: 0,
        }
    }
}

/// What `prepare` reads of the view and the document.
pub(crate) struct Frame<'a> {
    pub doc: &'a pdfcraft_engine::Document,
    /// Whether the panel shows; closing it lets everything go.
    pub open: bool,
    pub current: usize,
    /// The pages on screen last frame.
    pub on_screen: &'a [usize],
    pub host: &'a Host,
    pub wake: &'a Wake,
}

impl OutputPreview {
    /// Take over what was chosen in `old`'s panel, for the view that replaces it. What was separated or read from the
    /// old document stays behind. A hidden ink is kept by name, so one the new document does not have changes nothing.
    pub(crate) fn take_settings(&mut self, old: &mut Self) {
        self.overprint = old.overprint;
        self.hidden = std::mem::take(&mut old.hidden);
        self.warn = old.warn;
        self.limit = old.limit;
        self.profile = old.profile.take();
    }

    /// A page is being separated for the open panel.
    pub(crate) fn pending(&self) -> bool {
        self.open && self.running.is_some()
    }

    /// Drop the separations and textures, keeping the panel's settings.
    pub(crate) fn release(&mut self) {
        self.last_on_screen.clear();
        self.drop_separations();
    }

    /// Drop the separations and what works on them; the document or the overprint setting changed, not what shows.
    fn drop_separations(&mut self) {
        self.pages.clear();
        self.cancel();
        // A separation that finished before the cancel waits to be taken; nothing will take it from a hidden panel.
        while self.queue.as_ref().and_then(|q| q.try_recv()).is_some() {}
        self.clear_hover();
    }

    /// Let go of everything a view holds while its panel is not showing on it (closed, a background tab, or the
    /// Organize pages grid in front of the page); nothing stays pending for a page nobody sees.
    pub(crate) fn release_idle(&mut self) {
        if self.open || self.running.is_some() || !self.pages.is_empty() {
            self.open = false;
            self.release();
        }
    }

    /// Let go when no frame has prepared this view for a while: its tab is in the background, and nothing would ever
    /// take its finished separation.
    pub(crate) fn release_unseen(&mut self, frame: u64) {
        if self.open && frame > self.seen.saturating_add(1) {
            self.release_idle();
        }
    }

    /// Forget the separation in flight; its result, when it arrives, matches no serial and is dropped.
    fn cancel(&mut self) {
        if self.running.take().is_some()
            && let Some(queue) = &self.queue
        {
            queue.reprioritize(|_, _| None);
        }
    }

    /// The coverage under the pointer when it is over `page`.
    pub(crate) fn hovered_on(&self, page: usize) -> Option<Coverage> {
        self.hover.lock().ok().and_then(|h| h.clone()).filter(|(p, _)| *p == page).map(|(_, c)| c)
    }

    /// The highest total area coverage of `page` as last worked out, for the inks that were on.
    /// After an ink switch the old figure stays until the page is composed again, a pass later.
    pub(crate) fn max_total(&self, page: usize) -> Option<f32> {
        self.pages.get(&page)?.max_total.as_ref().map(|(_, max)| *max)
    }

    fn clear_hover(&self) {
        if let Ok(mut hover) = self.hover.lock() {
            *hover = None;
        }
    }

    fn look(&self) -> Look {
        Look { hidden: self.hidden.clone(), warn: self.warn.then(|| self.limit.round().max(0.0) as u32) }
    }

    /// Which inks of `s` are on.
    fn enabled(&self, s: &Separations) -> Vec<bool> {
        s.inks.iter().map(|ink| !self.hidden.contains(ink.name())).collect()
    }

    /// The pages to keep: the current one, then those on screen. `PageView` reports no pages in a pass whose canvas
    /// body did not run (or while no page overlaps the view), so the last answer stands until it reports pages again;
    /// at most `KEEP` pages are held either way.
    fn wanted(&mut self, current: usize, on_screen: &[usize]) -> Vec<usize> {
        if !on_screen.is_empty() {
            self.last_on_screen = on_screen.to_vec();
        }
        let mut wanted: Vec<usize> = std::iter::once(current).chain(self.last_on_screen.iter().copied().filter(|p| *p != current)).collect();
        wanted.truncate(KEEP);
        wanted
    }

    /// Once per frame: take what the worker finished, give the pages their textures, and start separating the next page
    /// wanted (the current one first).
    pub(crate) fn prepare(&mut self, ctx: &egui::Context, frame: &Frame<'_>) {
        self.open = frame.open;
        self.seen = ctx.cumulative_frame_nr();
        if !frame.open {
            self.release();
            return;
        }
        let source = Source { display: Arc::as_ptr(&frame.doc.display) as usize, generation: frame.doc.edit_generation(), overprint: self.overprint };
        let wanted = self.wanted(frame.current, frame.on_screen);
        // The Web build has no worker lanes: the owner runs the waiting job, one a pass.
        self.advance(source, &wanted, usize::from(cfg!(target_arch = "wasm32")));
        if self.running.is_none()
            && let Some(page) = wanted.into_iter().find(|p| !self.pages.contains_key(p))
        {
            self.start(ctx, frame, page, source);
        }
        self.texture_pages(ctx, frame.current);
        if self.running.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Run up to `inline` waiting jobs here, unless the one waiting is for a page or a document state nobody wants any
    /// more, which is dropped first; then take what finished and drop what is no longer wanted.
    fn advance(&mut self, source: Source, wanted: &[usize], inline: usize) {
        if inline > 0
            && let Some(queue) = &self.queue
        {
            if running_fate(self.running, source, wanted) == Fate::Keep {
                queue.run_inline(inline);
            } else {
                queue.reprioritize(|_, _| None);
            }
        }
        self.take_finished();
        self.pages.retain(|page, entry| wanted.contains(page) && entry.source == source);
        match running_fate(self.running, source, wanted) {
            Fate::Keep => {}
            Fate::Release => self.drop_separations(),
            // Scrolled away: the page in view does not wait behind a page nobody shows.
            Fate::Cancel => self.cancel(),
        }
    }

    fn take_finished(&mut self) {
        while let Some(finished) = self.queue.as_ref().and_then(|q| q.try_recv()) {
            match self.running {
                Some(r) if r.serial == finished.key => {
                    self.running = None;
                    self.pages.insert(r.page, Entry { source: r.source, result: finished.result.map(Arc::new), texture: None, max_total: None });
                }
                _ => {}
            }
        }
    }

    fn start(&mut self, ctx: &egui::Context, frame: &Frame<'_>, page: usize, source: Source) {
        let Some(info) = frame.doc.info.pages.get(page) else { return };
        let long = LONG_SIDE.min(ctx.input(|i| i.max_texture_side) as f32);
        let dpi = 72.0 * long / info.width.max(info.height).max(1.0);
        let (bytes, overprint) = (frame.doc.display.clone(), self.overprint);
        let profile = self.profile.as_ref().map(|p| p.icc.clone());
        let queue = self.queue.get_or_insert_with(|| {
            JobQueue::new(frame.host.jobs_shared().clone(), frame.wake.clone(), QueueOptions { name: "output-preview", ..QueueOptions::default() })
        });
        self.serial += 1;
        self.running = Some(Running { serial: self.serial, page, source });
        queue.submit(self.serial, Priority::VISIBLE, move |_| Separations::with_profile(&bytes, page, dpi, overprint, profile));
    }

    /// Draw each separated page's composite as a texture again where its look changed.
    /// One page a pass, the current one first, so a change of ink switch or limit never stalls a frame on every kept page.
    fn texture_pages(&mut self, ctx: &egui::Context, current: usize) {
        let look = self.look();
        let warn = look.warn.map(|limit| (limit as f32, MARK));
        let mut stale: Vec<usize> = self
            .pages
            .iter()
            .filter(|(_, e)| e.result.is_ok() && !e.texture.as_ref().is_some_and(|(l, _)| *l == look))
            .map(|(page, _)| *page)
            .collect();
        stale.sort_by_key(|p| (*p != current, *p));
        let Some(&page) = stale.first() else { return };
        if let Some(entry) = self.pages.get_mut(&page)
            && let Ok(s) = &entry.result
        {
            let enabled: Vec<bool> = s.inks.iter().map(|ink| !look.hidden.contains(ink.name())).collect();
            if entry.max_total.as_ref().is_none_or(|(h, _)| *h != look.hidden) {
                entry.max_total = Some((look.hidden.clone(), s.stats(&enabled).max_total));
            }
            let image = crate::canvas::texture_image([s.width as usize, s.height as usize], s.composite(&enabled, warn));
            entry.texture = Some((look.clone(), ctx.load_texture(format!("output-preview-{page}"), image, egui::TextureOptions::LINEAR)));
        }
        // The new texture shows on the next pass, which nothing else would ask for once the separation is done.
        ctx.request_repaint();
    }

    /// Draw page `page`'s composite over its raster, and read the coverage under the pointer.
    pub(crate) fn paint(&self, painter: &egui::Painter, xf: &PageXform, page: usize) {
        if !self.open {
            return;
        }
        let Some(entry) = self.pages.get(&page) else { return };
        let Ok(s) = &entry.result else { return };
        if let Some((_, texture)) = &entry.texture {
            let painter = painter.with_clip_rect(painter.clip_rect().intersect(xf.rect));
            xf.paint_image(&painter, texture.id(), 0.0, 0.0, 1.0, 1.0);
        }
        // Only where the page shows: not under a panel, nor past the edge of the canvas.
        let coverage = painter.ctx().pointer_hover_pos().filter(|p| reads_at(*p, xf.rect, painter.clip_rect())).and_then(|pointer| {
            let (u, v) = xf.screen_to_norm(pointer);
            s.pixel_at(u, v).and_then(|(x, y)| s.coverage_at(x, y, &self.enabled(s)))
        });
        let Ok(mut hover) = self.hover.lock() else { return };
        match coverage {
            Some(c) => *hover = Some((page, c)),
            None if hover.as_ref().is_some_and(|(p, _)| *p == page) => *hover = None,
            None => {}
        }
    }
}

/// What to do with the separation in flight.
#[derive(Debug, PartialEq)]
enum Fate {
    Keep,
    /// It separates another document state: everything held is stale.
    Release,
    /// Its page is no longer wanted.
    Cancel,
}

fn running_fate(running: Option<Running>, source: Source, wanted: &[usize]) -> Fate {
    match running {
        Some(r) if r.source != source => Fate::Release,
        Some(r) if !wanted.contains(&r.page) => Fate::Cancel,
        _ => Fate::Keep,
    }
}

/// Coverage is read only where the page shows: on its rectangle and inside what the canvas leaves visible.
fn reads_at(pointer: egui::Pos2, page: egui::Rect, visible: egui::Rect) -> bool {
    page.contains(pointer) && visible.contains(pointer)
}

#[cfg(test)]
mod release_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source { display: 1, generation: 1, overprint: true }
    }

    fn running(page: usize, source: Source) -> Option<Running> {
        Some(Running { serial: 1, page, source })
    }

    #[test]
    fn releasing_drops_a_separation_that_finished_untaken() {
        let jobs = Arc::new(craft::host::ManualJobs::new());
        let queue = JobQueue::new(jobs, Wake::none(), QueueOptions::default());
        queue.submit(1, Priority::VISIBLE, |_| Err("separated".to_string()));
        assert_eq!(queue.run_inline(1), 1);
        let mut view = OutputPreview { queue: Some(queue), ..OutputPreview::default() };
        view.release();
        assert!(view.queue.as_ref().and_then(|q| q.try_recv()).is_none(), "the finished separation is not kept for a hidden panel");
    }

    #[test]
    fn a_separation_for_a_page_no_longer_wanted_is_cancelled() {
        assert_eq!(running_fate(running(0, source()), source(), &[3, 4]), Fate::Cancel);
        assert_eq!(running_fate(running(3, source()), source(), &[3, 4]), Fate::Keep);
        assert_eq!(running_fate(None, source(), &[3]), Fate::Keep);
    }

    #[test]
    fn a_separation_of_another_document_state_is_released() {
        let other = Source { generation: 2, ..source() };
        assert_eq!(running_fate(running(3, other), source(), &[3]), Fate::Release);
    }

    #[test]
    fn a_waiting_job_for_a_page_the_reader_left_is_not_run_inline() {
        use std::sync::atomic::{AtomicBool, Ordering};

        for (wanted, runs) in [([3], false), ([0], true)] {
            let queue = JobQueue::new(Arc::new(craft::host::ManualJobs::new()), Wake::none(), QueueOptions::default());
            let ran = Arc::new(AtomicBool::new(false));
            let flag = ran.clone();
            queue.submit(1, Priority::VISIBLE, move |_| {
                flag.store(true, Ordering::SeqCst);
                Err(String::new())
            });
            let mut state = OutputPreview { queue: Some(queue), running: running(0, source()), ..OutputPreview::default() };
            state.advance(source(), &wanted, 1);
            assert_eq!(ran.load(Ordering::SeqCst), runs);
            assert_eq!(state.pages.contains_key(&0), runs);
        }
    }

    #[test]
    fn coverage_is_not_read_under_a_panel_or_past_the_canvas() {
        let page = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1000.0, 1000.0));
        let canvas = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(600.0, 800.0));
        assert!(reads_at(egui::pos2(300.0, 300.0), page, canvas));
        assert!(!reads_at(egui::pos2(700.0, 300.0), page, canvas), "under the panel, still on the zoomed page");
        assert!(!reads_at(egui::pos2(1200.0, 300.0), page, canvas), "off the page");
    }

    #[test]
    fn a_pass_reporting_no_pages_keeps_the_last_ones_until_pages_are_reported_again() {
        let mut view = OutputPreview::default();
        assert_eq!(view.wanted(0, &[0, 1, 2]), [0, 1, 2]);
        for _ in 0..2 {
            assert_eq!(view.wanted(0, &[]), [0, 1, 2], "such a pass says nothing about what shows");
        }
        assert_eq!(view.wanted(5, &[5, 6]), [5, 6], "pages scrolled out of view are let go");
    }

    #[test]
    fn settings_carry_over_and_readings_do_not() {
        let mut old = OutputPreview { overprint: false, warn: true, limit: 240.0, ..OutputPreview::default() };
        old.hidden.insert("Gold".to_string());
        *old.hover.lock().unwrap() = Some((0, Coverage { inks: vec![10.0], total: 10.0 }));
        let mut fresh = OutputPreview::default();
        fresh.take_settings(&mut old);
        assert!(!fresh.overprint && fresh.warn);
        assert_eq!(fresh.limit, 240.0);
        assert!(fresh.hidden.contains("Gold"));
        assert!(fresh.hovered_on(0).is_none(), "a reading of the old document is not kept");
    }

    #[test]
    fn the_pointer_reading_belongs_to_one_page() {
        let state = OutputPreview::default();
        *state.hover.lock().unwrap() = Some((1, Coverage { inks: vec![10.0], total: 10.0 }));
        assert!(state.hovered_on(1).is_some());
        assert!(state.hovered_on(0).is_none(), "another page's total is not the current page's");
    }
}
