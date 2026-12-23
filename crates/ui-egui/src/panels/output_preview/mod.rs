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
    /// A page is being separated for the open panel.
    pub(crate) fn pending(&self) -> bool {
        self.open && self.running.is_some()
    }

    /// Drop the separations and textures, keeping the panel's settings.
    pub(crate) fn release(&mut self) {
        self.pages.clear();
        if self.running.take().is_some()
            && let Some(queue) = &self.queue
        {
            queue.reprioritize(|_, _| None);
        }
        self.clear_hover();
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

    /// Once per frame: take what the worker finished, give the pages their textures, and start separating the next page
    /// wanted (the current one first).
    pub(crate) fn prepare(&mut self, ctx: &egui::Context, frame: &Frame<'_>) {
        self.open = frame.open;
        if !frame.open {
            self.release();
            return;
        }
        let source = Source { display: Arc::as_ptr(&frame.doc.display) as usize, generation: frame.doc.edit_generation(), overprint: self.overprint };
        self.take_finished();
        let mut wanted: Vec<usize> = std::iter::once(frame.current).chain(frame.on_screen.iter().copied().filter(|p| *p != frame.current)).collect();
        wanted.truncate(KEEP);
        self.pages.retain(|page, entry| wanted.contains(page) && entry.source == source);
        if self.running.is_some_and(|r| r.source != source) {
            self.release();
        }
        if self.running.is_none()
            && let Some(page) = wanted.into_iter().find(|p| !self.pages.contains_key(p))
        {
            self.start(ctx, frame, page, source);
        }
        self.texture_pages(ctx);
        if self.running.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn take_finished(&mut self) {
        while let Some(finished) = self.queue.as_ref().and_then(|q| q.try_recv()) {
            match self.running {
                Some(r) if r.serial == finished.key => {
                    self.running = None;
                    self.pages.insert(r.page, Entry { source: r.source, result: finished.result.map(Arc::new), texture: None });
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
    fn texture_pages(&mut self, ctx: &egui::Context) {
        let look = self.look();
        let warn = look.warn.map(|limit| (limit as f32, MARK));
        for (page, entry) in &mut self.pages {
            let Ok(s) = &entry.result else { continue };
            if entry.texture.as_ref().is_some_and(|(l, _)| *l == look) {
                continue;
            }
            let enabled: Vec<bool> = s.inks.iter().map(|ink| !look.hidden.contains(ink.name())).collect();
            let image = crate::canvas::texture_image([s.width as usize, s.height as usize], s.composite(&enabled, warn));
            entry.texture = Some((look.clone(), ctx.load_texture(format!("output-preview-{page}"), image, egui::TextureOptions::LINEAR)));
        }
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
        let coverage = painter.ctx().pointer_hover_pos().filter(|p| xf.rect.contains(*p)).and_then(|pointer| {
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
