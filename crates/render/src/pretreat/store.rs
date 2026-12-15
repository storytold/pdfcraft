//! The pre-treatment of one document: which pages and regions have checked copies, the sidecar
//! that holds them, and the background thread that builds and checks them.
//!
//! Render threads only read the published [`Snapshot`] and queue work; the builder thread, the
//! only one that writes the sidecar, publishes a new snapshot once a copy has drawn exactly what
//! the original drew at the request that asked for it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use craft_pdf::interpret::{ExtendedWarning, InterpreterSettings, InterpreterWarning, TransformExt};
use craft_pdf::raster::RenderCache;
use craft_pdf::syntax::Pdf;
use kurbo::{Affine, Rect};
use pdfcraft_cos::Document;

use super::sidecar::{self, Entry, MAX_CONTENT};
use super::{PretreatStats, Pretreatment, cull, structural};
use crate::raster::{Output, RenderConfig, RenderRequest, render_page_inner};

/// A render of the original that takes this long or longer starts the page's pre-treatment.
pub(crate) const SLOW_RENDER: Duration = Duration::from_millis(1000);
/// Regions serve tiles drawn at this many device pixels per unit of the page's content or more;
/// the cull leaves the margins this scale needs.
const MIN_REGION_SCALE: f64 = 1.0;
/// The grid of regions: from `MIN_GRID` × `MIN_GRID` cells, halving the cell size per level, to
/// `MAX_GRID` × `MAX_GRID`. A region is its cell grown by half a cell on every side.
const MIN_GRID: u32 = 4;
const MAX_GRID: u32 = 256;
/// Compressed copies (whole pages and regions) kept in the sidecar, past which the oldest regions
/// are dropped, and a new copy that still doesn't fit is not kept. The sidecar also holds the
/// original file, and a render may still hold the snapshot before the last while the builder
/// publishes a new one: at most two sidecars of this size plus the file's are alive at once.
const MAX_SIDECAR_EXTRA: usize = 256 << 20;
/// A render whose pixels take more than this is not kept to check a copy against.
const MAX_REFERENCE: usize = 64 << 20;
/// Content without units to merge is copied only from this size: smaller content draws quickly
/// unless something regions don't take out (images, text) is what is slow.
const MIN_PLAIN_CONTENT: usize = 1 << 20;
/// Copies waiting to be built, past which tiles ask for no more.
const MAX_JOBS: usize = 16;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A region of a page: cell `(ix, iy)` of an `n` × `n` grid over the page's box.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Cell {
    n: u32,
    ix: u32,
    iy: u32,
}

/// What render threads read: the parsed sidecar and where each checked copy is in it.
pub(crate) struct Snapshot {
    pdf: Arc<Pdf>,
    /// Page of the document → its whole copy's page in the sidecar.
    pages: HashMap<usize, usize>,
    regions: Vec<RegionView>,
}

struct RegionView {
    page: usize,
    cell: Cell,
    /// The region in the page's content space.
    bbox: [f64; 4],
    index: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Building,
    Ready,
    Failed,
}

struct PageState {
    status: Status,
    /// A region copy differed: the page drops the regions it has and asks for no more.
    regions_off: bool,
    /// Regions in the snapshot or queued (an evicted region can be asked for again).
    wanted: HashSet<Cell>,
}

impl State {
    /// Whether a copy of `page` (a region copy if `region`) must not be drawn: the page's copy
    /// failed, or its regions are off.
    fn dropped(&self, page: usize, region: bool) -> bool {
        self.pages.get(&page).is_some_and(|p| p.status == Status::Failed || (region && p.regions_off))
    }

    /// Takes out of the snapshot, and out of the queue, the copies [`State::dropped`] refuses.
    fn prune(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            let pages = snapshot.pages.iter().filter(|(p, _)| !self.dropped(**p, false)).map(|(p, i)| (*p, *i)).collect();
            let regions = snapshot.regions.iter().filter(|r| !self.dropped(r.page, true)).map(RegionView::clone_view).collect();
            self.snapshot = Some(Arc::new(Snapshot { pdf: snapshot.pdf.clone(), pages, regions }));
        }
        let jobs = std::mem::take(&mut self.jobs);
        self.jobs = jobs.into_iter().filter(|j| !self.dropped(j.page, matches!(j.kind, Kind::Region(..)))).collect();
        self.reconcile();
    }

    /// Each page's wanted regions: those in the snapshot and those queued.
    fn reconcile(&mut self) {
        for p in self.pages.values_mut() {
            p.wanted.clear();
        }
        let regions = self.snapshot.iter().flat_map(|s| s.regions.iter().map(|r| (r.page, r.cell)));
        let queued = self.jobs.iter().filter_map(|j| match j.kind {
            Kind::Region(cell, _) => Some((j.page, cell)),
            Kind::Page => None,
        });
        let cells: Vec<(usize, Cell)> = regions.chain(queued).collect();
        for (page, cell) in cells {
            if let Some(p) = self.pages.get_mut(&page) {
                p.wanted.insert(cell);
            }
        }
    }
}

#[derive(Default)]
struct State {
    pages: HashMap<usize, PageState>,
    snapshot: Option<Arc<Snapshot>>,
    jobs: VecDeque<Job>,
    /// The builder thread runs, or a job is being built.
    running: bool,
    served_page: u64,
    served_region: u64,
    last_failure: Option<String>,
}

enum Kind {
    Page,
    Region(Cell, [f64; 4]),
}

struct Job {
    page: usize,
    kind: Kind,
    /// The request and what it drew, which the copy must draw again.
    req: RenderRequest,
    config: RenderConfig,
    reference: (u32, u32, crate::Pixels),
}

/// A copy in the sidecar, in the builder's hands.
struct Built {
    page: usize,
    region: Option<(Cell, [f64; 4])>,
    entry: Entry,
}

/// What only the builder thread touches.
#[derive(Default)]
struct Builder {
    doc: Option<Document>,
    built: Vec<Built>,
}

pub(crate) struct Store {
    bytes: Arc<Vec<u8>>,
    eager: bool,
    state: Mutex<State>,
    idle: Condvar,
    builder: Mutex<Builder>,
}

/// The stores of open documents, by their bytes: pools and renderers of one document share one.
static STORES: Mutex<Vec<Weak<Store>>> = Mutex::new(Vec::new());

impl Store {
    pub(crate) fn for_bytes(bytes: &Arc<Vec<u8>>, eager: bool) -> Arc<Store> {
        let mut stores = lock(&STORES);
        stores.retain(|s| s.strong_count() > 0);
        if let Some(found) = stores.iter().filter_map(Weak::upgrade).find(|s| Arc::ptr_eq(&s.bytes, bytes) && s.eager == eager) {
            return found;
        }
        let store = Arc::new(Store { bytes: bytes.clone(), eager, state: Mutex::default(), idle: Condvar::new(), builder: Mutex::default() });
        stores.push(Arc::downgrade(&store));
        store
    }

    pub(crate) fn stats(&self) -> PretreatStats {
        let st = lock(&self.state);
        let count = |s: Status| st.pages.values().filter(|p| p.status == s).count();
        PretreatStats {
            pages_ready: count(Status::Ready),
            pages_building: count(Status::Building),
            pages_failed: count(Status::Failed),
            regions: st.snapshot.as_ref().map_or(0, |s| s.regions.len()),
            pending: st.jobs.len(),
            served_page: st.served_page,
            served_region: st.served_region,
        }
    }

    pub(crate) fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = lock(&self.state);
        while st.running || !st.jobs.is_empty() {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { return false };
            st = self.idle.wait_timeout(st, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }

    /// Queues `job`, starting the builder thread if it isn't running.
    fn queue(self: &Arc<Self>, st: &mut State, job: Job) {
        st.jobs.push_back(job);
        if st.running {
            return;
        }
        let weak = Arc::downgrade(self);
        match std::thread::Builder::new().name("pdfcraft-pretreat".into()).spawn(move || run(&weak)) {
            Ok(_) => st.running = true,
            Err(e) => {
                log::warn!("pre-treatment: could not start its thread: {e}");
                st.jobs.clear();
                for p in st.pages.values_mut().filter(|p| p.status == Status::Building) {
                    p.status = Status::Failed;
                }
            }
        }
    }

    /// Where the snapshot draws `req` from, if the page has a checked copy.
    fn route(&self, pdf: &Pdf, req: &RenderRequest) -> Option<Routed> {
        let snapshot = lock(&self.state).snapshot.clone()?;
        let page = *snapshot.pages.get(&req.page)?;
        let geometry = req.tile.and_then(|_| Geometry::of(pdf, req));
        let region = geometry.filter(|g| g.scale >= MIN_REGION_SCALE).and_then(|g| {
            snapshot.regions.iter().filter(|r| r.page == req.page && contains(r.bbox, g.tile)).max_by_key(|r| r.cell.n).map(|r| (r.index, r.cell.n))
        });
        Some(Routed { index: region.map_or(page, |r| r.0), region: region.map(|r| r.1), snapshot, geometry })
    }

    /// After `req` was drawn from a copy: a tile far enough in asks for its region, unless the
    /// copy it was drawn from is that region or a finer one.
    fn served(self: &Arc<Self>, routed: &Routed, req: RenderRequest, config: &RenderConfig, out: &Output) {
        let mut st = lock(&self.state);
        match routed.region {
            Some(_) => st.served_region += 1,
            None => st.served_page += 1,
        }
        let Some(g) = routed.geometry.filter(|g| g.scale >= MIN_REGION_SCALE) else { return };
        let Some((cell, bbox)) = g.region() else { return };
        if routed.region.is_some_and(|n| n >= cell.n) {
            return;
        }
        if st.jobs.len() >= MAX_JOBS || out.2.len() > MAX_REFERENCE {
            return;
        }
        let Some(page) = st.pages.get_mut(&req.page) else { return };
        if page.regions_off || !page.wanted.insert(cell) {
            return;
        }
        let job = Job { page: req.page, kind: Kind::Region(cell, bbox), req, config: detached(config), reference: (out.0, out.1, out.2.clone()) };
        self.queue(&mut st, job);
    }

    /// After `req` was drawn from the original in `took`: a slow page starts its pre-treatment.
    fn observed(self: &Arc<Self>, req: RenderRequest, config: &RenderConfig, out: &Output, took: Duration) {
        if !(self.eager || took >= SLOW_RENDER) || out.2.len() > MAX_REFERENCE {
            return;
        }
        let mut st = lock(&self.state);
        // A page not taken now is taken after a later slow render.
        if st.pages.contains_key(&req.page) || st.jobs.len() >= MAX_JOBS {
            return;
        }
        st.pages.insert(req.page, PageState { status: Status::Building, regions_off: false, wanted: HashSet::new() });
        let job = Job { page: req.page, kind: Kind::Page, req, config: detached(config), reference: (out.0, out.1, out.2.clone()) };
        self.queue(&mut st, job);
    }

    /// A copy of `page` crashed the renderer: the page goes back to the original.
    fn crashed(&self, page: usize, error: &str) {
        let message = format!("the copy of page {} crashed the renderer ({error}); drawing the original", page.saturating_add(1));
        log::warn!("pre-treatment: {message}");
        let mut st = lock(&self.state);
        st.last_failure = Some(message);
        if let Some(p) = st.pages.get_mut(&page) {
            p.status = Status::Failed;
        }
        st.prune();
    }

    /// Builds and checks `job`'s copy, and publishes it if it draws what the original drew.
    fn build(&self, job: &Job) -> Result<(), String> {
        let mut b = lock(&self.builder);
        if b.doc.is_none() {
            b.doc = Some(Document::open(self.bytes.clone()).map_err(|e| format!("the file can't be read for pre-treatment: {e}"))?);
        }
        let Some(doc) = b.doc.clone() else { return Err("no document".into()) };
        {
            let st = lock(&self.state);
            b.built.retain(|c| !st.dropped(c.page, c.region.is_some()));
        }
        let built = match job.kind {
            Kind::Page => {
                let (dict, content) = sidecar::page_content(&doc, job.page).ok_or("its content can't be read whole")?;
                // Content without units to merge still serves as the source of regions, if it is
                // large enough for them to matter.
                let content = match structural::rewrite(&content) {
                    Some(s) => s.content,
                    None if content.len() >= MIN_PLAIN_CONTENT => content,
                    None => return Err("nothing in its content to pre-treat".into()),
                };
                let content = sidecar::content_stream(&content).ok_or("its copy would be cut short by the renderer")?;
                Built { page: job.page, region: None, entry: Entry { dict, content } }
            }
            Kind::Region(cell, bbox) => {
                // The smallest copy that holds the region: a region's copy holds all that paints
                // in it, so culling it again gives what culling the page would.
                let source = b
                    .built
                    .iter()
                    .filter(|c| c.page == job.page && c.region.is_none_or(|(_, outer)| contains(outer, bbox)))
                    .min_by_key(|c| c.entry.content.raw.len())
                    .ok_or("the page has no copy")?;
                let content = source.entry.content.decoded_strict_within(MAX_CONTENT).map_err(|e| e.to_string())?;
                let culled = cull::cull(&content, bbox, MIN_REGION_SCALE).ok_or("its content can't be read exactly")?;
                let content = sidecar::content_stream(&culled.content).ok_or("its copy would be cut short by the renderer")?;
                Built { page: job.page, region: Some((cell, bbox)), entry: Entry { dict: source.entry.dict.clone(), content } }
            }
        };
        b.built.push(built);
        if !evict(&mut b.built) {
            b.built.pop();
            return Err("its copy would take more memory than the pre-treatment keeps".into());
        }
        let result = publishable(&doc, &b.built).and_then(|snapshot| check(&snapshot, job).map(|()| snapshot));
        match result {
            Ok(snapshot) => {
                // The page is ready from the moment its copy is published, unless its copy
                // crashed the renderer meanwhile: then it stays with the original, and so do
                // the regions of a page whose regions are off.
                let mut st = lock(&self.state);
                st.snapshot = Some(Arc::new(snapshot));
                if let (Kind::Page, Some(p)) = (&job.kind, st.pages.get_mut(&job.page))
                    && p.status == Status::Building
                {
                    p.status = Status::Ready;
                }
                st.prune();
                Ok(())
            }
            Err(e) => {
                b.built.pop();
                Err(e)
            }
        }
    }

    /// Records how `job` ended.
    fn finish(&self, job: &Job, result: Result<(), String>) {
        let mut st = lock(&self.state);
        let message = match (&job.kind, &result) {
            (_, Ok(())) => None,
            (Kind::Page, Err(e)) => Some(format!("page {} is drawn from the original: {e}", job.page.saturating_add(1))),
            (Kind::Region(cell, _), Err(e)) => {
                Some(format!("page {} has no regions (region {}/{},{}: {e})", job.page.saturating_add(1), cell.n, cell.ix, cell.iy))
            }
        };
        // A page's success was recorded when its copy was published.
        if let (Err(_), Some(page)) = (&result, st.pages.get_mut(&job.page)) {
            match job.kind {
                Kind::Page => page.status = Status::Failed,
                Kind::Region(..) => page.regions_off = true,
            }
            st.prune();
        }
        if let Some(message) = message {
            log::info!("pre-treatment: {message}");
            st.last_failure = Some(message);
        }
    }

    pub(crate) fn last_failure(&self) -> Option<String> {
        lock(&self.state).last_failure.clone()
    }
}

impl RegionView {
    fn clone_view(&self) -> RegionView {
        RegionView { page: self.page, cell: self.cell, bbox: self.bbox, index: self.index }
    }
}

/// `config` without its pre-treatment, for a queued job (which the store holds).
fn detached(config: &RenderConfig) -> RenderConfig {
    RenderConfig { pretreatment: Pretreatment::off(), ..config.clone() }
}

/// The builder thread: builds queued copies, newest first (the tiles last asked for), until none
/// are left or the document is closed.
fn run(store: &Weak<Store>) {
    loop {
        let Some(store) = store.upgrade() else { return };
        let job = {
            let mut st = lock(&store.state);
            // Whole pages first: regions need them.
            let at = st.jobs.iter().position(|j| matches!(j.kind, Kind::Page)).or(st.jobs.len().checked_sub(1));
            match at.and_then(|i| st.jobs.remove(i)) {
                Some(job) => job,
                None => {
                    st.running = false;
                    store.idle.notify_all();
                    return;
                }
            }
        };
        let result = catch_unwind(AssertUnwindSafe(|| store.build(&job)))
            .unwrap_or_else(|panic| Err(format!("pre-treatment crashed: {}", crate::raster::panic_message(&panic))));
        store.finish(&job, result);
    }
}

/// Drops the oldest regions while the copies take more than [`MAX_SIDECAR_EXTRA`]; the newest
/// copy and the whole pages stay. Returns whether the copies fit then.
fn evict(built: &mut Vec<Built>) -> bool {
    let size = |b: &[Built]| b.iter().map(|c| c.entry.content.raw.len()).sum::<usize>();
    while size(built) > MAX_SIDECAR_EXTRA {
        let last = built.len().saturating_sub(1);
        match built.iter().position(|c| c.region.is_some()).filter(|&i| i < last) {
            Some(i) => {
                built.remove(i);
            }
            None => return false,
        }
    }
    true
}

/// The sidecar holding `built`, parsed, with where each copy is.
fn publishable(doc: &Document, built: &[Built]) -> Result<Snapshot, String> {
    let entries: Vec<Entry> = built.iter().map(|c| c.entry.clone()).collect();
    let bytes = sidecar::assemble(doc, &entries).ok_or("the sidecar could not be written")?;
    let pdf = crate::backend::open(bytes, None).map_err(|e| format!("the sidecar could not be read: {e:?}"))?;
    if pdf.pages().len() != built.len() {
        return Err("the sidecar's pages are not the copies".into());
    }
    let mut pages = HashMap::new();
    let mut regions = Vec::new();
    for (index, c) in built.iter().enumerate() {
        match c.region {
            None => {
                pages.insert(c.page, index);
            }
            Some((cell, bbox)) => regions.push(RegionView { page: c.page, cell, bbox, index }),
        }
    }
    Ok(Snapshot { pdf: Arc::new(pdf), pages, regions })
}

/// Draws `job`'s request from its copy in `snapshot` and compares every pixel with what the
/// original drew.
fn check(snapshot: &Snapshot, job: &Job) -> Result<(), String> {
    let index = match job.kind {
        Kind::Page => snapshot.pages.get(&job.page).copied(),
        Kind::Region(cell, _) => snapshot.regions.iter().find(|r| r.page == job.page && r.cell == cell).map(|r| r.index),
    }
    .ok_or("the copy is missing from the sidecar")?;
    let settings = job.config.settings();
    let cache = RenderCache::new();
    let req = RenderRequest { page: index, ..job.req };
    let (w, h, pixels, _) =
        render_page_inner(&snapshot.pdf, &cache, &settings, &job.config, req).map_err(|(e, _)| format!("the copy could not be drawn: {e}"))?;
    let (rw, rh, reference) = &job.reference;
    if (w, h) != (*rw, *rh) || pixels[..] != reference[..] {
        let differ = pixels.iter().zip(reference.iter()).filter(|(a, b)| a != b).count();
        return Err(format!("the copy draws differently ({differ} bytes of {} differ)", reference.len()));
    }
    Ok(())
}

/// A request drawn from the sidecar.
struct Routed {
    snapshot: Arc<Snapshot>,
    index: usize,
    /// The grid of the region it is drawn from, if one.
    region: Option<u32>,
    geometry: Option<Geometry>,
}

/// Where a tile lies on its page.
#[derive(Clone, Copy)]
struct Geometry {
    /// The tile, and the page's box, in the page's content space.
    tile: [f64; 4],
    page: [f64; 4],
    /// Device pixels per unit of content space (the smaller, if the two axes differ).
    scale: f64,
}

impl Geometry {
    /// Mirrors the renderer: device = translate(−offset) × scale × the page's initial transform.
    fn of(pdf: &Pdf, req: &RenderRequest) -> Option<Geometry> {
        let tile = req.tile?;
        let pages = pdf.pages();
        let page = pages.get(req.page)?;
        let (w, h) = page.render_dimensions();
        let initial = page.initial_transform(true).to_kurbo();
        let scale = f64::from(req.scale.clamp(0.01, 400.0));
        let device = Affine::translate((-f64::from(tile.x as f32), -f64::from(tile.y as f32))) * Affine::scale(scale) * initial;
        let (tw, th) = (f64::from(tile.w.clamp(1, 4096)), f64::from(tile.h.clamp(1, 4096)));
        let tile_box = device.inverse().transform_rect_bbox(Rect::new(0.0, 0.0, tw, th));
        let page_box = initial.inverse().transform_rect_bbox(Rect::new(0.0, 0.0, f64::from(w), f64::from(h)));
        let g = Geometry { tile: rect(tile_box), page: rect(page_box), scale: min_singular(device) };
        (g.tile.iter().chain(&g.page).all(|v| v.is_finite()) && g.scale.is_finite()).then_some(g)
    }

    /// The region for this tile: on the finest grid whose cells are as large as the tile, the
    /// cell holding the tile's centre, grown by half a cell on every side (so it holds the tile).
    fn region(&self) -> Option<(Cell, [f64; 4])> {
        let [px0, py0, px1, py1] = self.page;
        let (pw, ph) = (px1 - px0, py1 - py0);
        let (tw, th) = (self.tile[2] - self.tile[0], self.tile[3] - self.tile[1]);
        let mut n = MAX_GRID;
        while n >= MIN_GRID {
            let (cw, ch) = (pw / f64::from(n), ph / f64::from(n));
            if cw >= tw && ch >= th {
                let (cx, cy) = ((self.tile[0] + self.tile[2]) / 2.0, (self.tile[1] + self.tile[3]) / 2.0);
                let last = f64::from(n - 1);
                let ix = ((cx - px0) / cw).floor().clamp(0.0, last);
                let iy = ((cy - py0) / ch).floor().clamp(0.0, last);
                let (x0, y0) = (px0 + ix * cw, py0 + iy * ch);
                let bbox = [x0 - cw / 2.0, y0 - ch / 2.0, x0 + cw * 1.5, y0 + ch * 1.5];
                // A centre outside the page (a tile past its edge) gets no region.
                return contains(bbox, self.tile).then_some((Cell { n, ix: ix as u32, iy: iy as u32 }, bbox));
            }
            n /= 2;
        }
        None
    }
}

fn rect(r: Rect) -> [f64; 4] {
    [r.x0, r.y0, r.x1, r.y1]
}

fn contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3]
}

/// The smaller singular value of `m`'s linear part: how many device pixels the shortest unit
/// step becomes.
fn min_singular(m: Affine) -> f64 {
    let [a, b, c, d, _, _] = m.as_coeffs();
    let s1 = a * a + b * b + c * c + d * d;
    let det = (a * d - b * c).abs();
    let max = ((s1 + (s1 * s1 - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt();
    if max > 0.0 { det / max } else { 0.0 }
}

/// Warnings a render reported, each kind once.
#[derive(Default)]
struct Warnings {
    plain: Vec<InterpreterWarning>,
    extended: Vec<ExtendedWarning>,
}

/// `settings` with its warnings kept in `into` instead of reported.
fn buffered(settings: &InterpreterSettings, into: &Arc<Mutex<Warnings>>) -> InterpreterSettings {
    let (plain, extended) = (into.clone(), into.clone());
    InterpreterSettings {
        warning_sink: Arc::new(move |w| {
            let mut ws = lock(&plain);
            if !ws.plain.iter().any(|k| std::mem::discriminant(k) == std::mem::discriminant(&w)) {
                ws.plain.push(w);
            }
        }),
        extended_warning_sink: Arc::new(move |w| {
            let mut ws = lock(&extended);
            if !ws.extended.contains(&w) {
                ws.extended.push(w);
            }
        }),
        ..settings.clone()
    }
}

fn cancelled(settings: &InterpreterSettings) -> bool {
    settings.cancelled.as_ref().is_some_and(|c| c.load(Ordering::Acquire))
}

/// Draws `req` (a pixel request, not for printing) from the page's checked copy when it has one,
/// else from the original, which may start the page's pre-treatment.
pub(crate) fn render<'a>(
    store: &Arc<Store>,
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    config: &RenderConfig,
    req: RenderRequest,
) -> Result<Output, (String, bool)> {
    if let Some(routed) = store.route(pdf, &req) {
        let sidecar_cache = RenderCache::new();
        let copy = RenderRequest { page: routed.index, ..req };
        // The copy's warnings are reported only if the copy answers.
        let warnings = Arc::new(Mutex::new(Warnings::default()));
        let copy_settings = buffered(settings, &warnings);
        match render_page_inner(&routed.snapshot.pdf, &sidecar_cache, &copy_settings, config, copy) {
            Ok(out) => {
                let Warnings { plain, extended } = std::mem::take(&mut *lock(&warnings));
                for w in plain {
                    (settings.warning_sink)(w);
                }
                for w in extended {
                    (settings.extended_warning_sink)(w);
                }
                if !cancelled(settings) {
                    store.served(&routed, req, config, &out);
                }
                return Ok(out);
            }
            // The original answers instead, with its own page numbers in any error.
            Err((e, crashed)) => {
                if crashed {
                    store.crashed(req.page, &e);
                }
            }
        }
    }
    let start = Instant::now();
    let r = render_page_inner(pdf, cache, settings, config, req);
    if let Ok(out) = &r
        && !cancelled(settings)
    {
        store.observed(req, config, out, start.elapsed());
    }
    r
}
