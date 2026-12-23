//! Overprint preview: a page drawn ink by ink and composited to sRGB, as it prints.
//!
//! [`RenderConfig::overprint_preview`] sends whole-page and tile rasters of the viewer through
//! craft-prepress: [`craft_prepress::plates`] separates the page into one plate per process and
//! spot ink with `OP`, `op` and `OPM` honoured (ISO 32000-2 §8.6.7, §11.7.4), and
//! [`craft_prepress::Plates::composite`] combines the plates into sRGB through the same bundled
//! CMYK conversion the usual raster uses, so a process ink that overlaps nothing looks as it does
//! without the preview (a spot ink is mixed from its Lab alternate, so it can differ slightly). The plates
//! render at most [`craft_prepress::MAX_PLATE_PIXELS`] across the page, so a deeper zoom is
//! resampled from them.
//!
//! The route is bounded: separations run on threads of their own, at most [`MAX_LIVE`] at a time
//! in the process, and a request waits for its page up to [`DEADLINE`]. A request that finds no free
//! slot waits [`SLOT_WAIT`] at most and is drawn the usual way; its next render tries again. A
//! page that misses the deadline is drawn the usual way from then on, until the pool is rebuilt (switching the preview does). Every case
//! the route can't draw falls back to the usual raster with
//! [`RenderWarning::OverprintPreviewOff`] saying why. The web has no threads: there a page is
//! separated where it is asked for, bounded by the plates' own caps but not by the deadline.
//!
//! The plates' own passes report no warnings, so each separation also interprets the page once
//! the usual way, at low resolution and with the plates' settings, and the preview reports what
//! that pass found (a Type 3 font without widths, content cut at a limit, …) as the usual raster
//! would. A page whose pass fails is drawn the usual way.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_pdf::interpret::InterpreterSettings;
use craft_pdf::interpret::color::CmykConversion;
use craft_pdf::raster::{self as shared_raster, RenderCache};
use craft_pdf::syntax::Pdf;

use super::{MAX_SIDE, PRINT_TAG, RenderConfig, RenderRequest, RenderWarning, RequestKind, device_pixels, effective_scale, lock};
use crate::{Pixels, ReadingColors};

/// How long a page may take ink by ink before it is drawn the usual way: under the pool's
/// watchdog ([`super::pool::STUCK_AFTER`]); the pool gives the fallback a fresh budget.
pub(super) const DEADLINE: Duration = Duration::from_secs(8);

/// Separations running at once in the process, those of abandoned requests and rebuilt pools
/// included. Each holds up to [`craft_prepress::MAX_SPOT_INKS`] + 4 plates of
/// [`craft_prepress::MAX_PLATE_PIXELS`] bytes.
pub(super) const MAX_LIVE: usize = 2;

/// Separations running now; see [`MAX_LIVE`].
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// How long a request waits for a free slot when its page isn't being separated: a page that
/// gets none in this time is drawn the usual way; nothing is remembered, so its next render tries again.
pub(super) const SLOT_WAIT: Duration = Duration::from_secs(1);

/// How often a waiting request looks for its composite and its cancellation flag.
#[cfg(not(target_arch = "wasm32"))]
const POLL: Duration = Duration::from_millis(20);

/// Why a page was drawn without overprint preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InkFallback {
    /// A view setting the ink route doesn't follow is on: hidden layers or comments, reading
    /// colours, fields shown by the document's scripts, an explicit JBIG2 allowance, or a password.
    ViewSettings,
    /// The page paints more spot inks than are separated ([`craft_prepress::MAX_SPOT_INKS`]).
    TooManyInks,
    /// The page took longer than the time allowed for it ink by ink.
    TooSlow,
    /// Other pages took the time allowed for this one ink by ink.
    Busy,
    /// The page couldn't be separated or composited.
    Failed,
}

/// `Ok(Err(why))` asks for the usual raster instead; `Err` is the request's own failure (no such
/// page, cancelled), as the usual route reports it.
type Attempt<T> = Result<Result<T, InkFallback>, (String, bool)>;

/// Composites a pool keeps: the pages in view at one zoom, each at most
/// [`craft_prepress::MAX_PLATE_PIXELS`] × 3 bytes.
const KEPT: usize = 6;

/// One page separated at one resolution: the cache key.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    page: usize,
    /// The resolution asked of the plates, as bits.
    asked: u32,
}

/// The composite of one page's plates, sRGB, three bytes per pixel.
struct Composite {
    key: Key,
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    /// The resolution the plates rendered at, after their caps.
    dpi: f32,
    /// What the interpreter reported for the page ([`diagnosed`]), each once.
    warnings: Vec<RenderWarning>,
}

/// The longer side, in pixels, of the pass that gathers a separated page's warnings.
const DIAGNOSTIC_SIDE: f32 = 256.0;

#[derive(Default)]
struct MemoState {
    /// Pages that missed the deadline: drawn the usual way from then on.
    slow: HashSet<usize>,
    /// Pages that paint more spot inks than are separated, whatever the resolution.
    too_many: HashSet<usize>,
    /// Separations that failed, and why.
    failed: HashMap<Key, InkFallback>,
    /// Separations running, abandoned ones included.
    running: HashSet<Key>,
    /// The latest composites, most recently used first, so a page's tiles at one zoom separate it once.
    kept: Vec<Arc<Composite>>,
    /// The pool was dropped: nothing more is separated or kept, and waiting requests stop.
    closed: bool,
}

/// What a pool's workers share about the ink route, and the slot count it takes from.
#[derive(Clone)]
pub(super) struct Memo(Arc<Mutex<MemoState>>, &'static AtomicUsize);

impl Default for Memo {
    fn default() -> Self {
        Self(Arc::default(), &RUNNING)
    }
}

/// A pool's overprint-preview memory, for renderers outside it that draw the same document.
///
/// Renderers given it through [`crate::PageRenderer::share_inks`] separate a page once per zoom
/// between them and the pool, and a page marked too slow stays on the usual raster for all of
/// them. Get one from [`crate::RenderPool::ink_memo`] each time it is needed: once its pool is
/// rebuilt or dropped, a held memo keeps no composites and every render through it is drawn the
/// usual way. A renderer for other bytes ignores it.
#[derive(Clone)]
pub struct InkMemo {
    pub(super) memo: Memo,
    pub(super) bytes: std::sync::Weak<Vec<u8>>,
}

impl Memo {
    /// Ends the memo with its pool: the composites go, a separation still running keeps nothing
    /// when it ends, and every request on the route is drawn the usual way.
    pub(super) fn close(&self) {
        let mut state = lock(&self.0);
        state.closed = true;
        state.kept.clear();
    }

    /// Composites kept now.
    #[cfg(test)]
    pub(super) fn kept(&self) -> usize {
        lock(&self.0).kept.len()
    }
}

/// A running separation: it files its result and leaves [`MemoState::running`] when it ends,
/// however it ends, so a request that stopped waiting for it doesn't waste it. It holds one of
/// the [`MAX_LIVE`] slots until then.
struct Running {
    memo: Memo,
    key: Key,
    /// `None` while nothing was tried: a separation that never started files nothing.
    made: Option<Result<Composite, InkFallback>>,
}

impl Running {
    /// What the separation made; dropping `self` then files it.
    fn finish(&mut self, made: Result<Composite, InkFallback>) {
        self.made = Some(made);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.memo.1.fetch_sub(1, Ordering::AcqRel);
        let mut state = lock(&self.memo.0);
        state.running.remove(&self.key);
        match self.made.take() {
            Some(Ok(made)) if !state.closed => {
                state.kept.insert(0, Arc::new(made));
                state.kept.truncate(KEPT);
            }
            Some(Err(InkFallback::TooManyInks)) => {
                state.too_many.insert(self.key.page);
            }
            Some(Err(why)) => {
                state.failed.insert(self.key, why);
            }
            // Nothing was tried, or the memo is closed.
            _ => {}
        }
    }
}

/// What a render on the ink route needs besides the page: the pool's [`Memo`] and whether the
/// request is still wanted.
#[derive(Clone, Copy)]
pub(super) struct Route<'r> {
    pub(super) memo: &'r Memo,
    pub(super) cancelled: &'r dyn Fn() -> bool,
    /// Called when the route gives the request back to the usual raster, so a caller that bounds
    /// a request's time can give the fallback its own budget.
    pub(super) handed_back: &'r dyn Fn(),
}

/// [`super::render_page`], ink by ink when [`wanted`]. When the ink route can't draw the page it
/// is drawn the usual way, with the warning saying why. A page drawn ink by ink comes with the
/// warnings its interpretation reported. Never panics.
pub(super) fn render_page<'a>(
    bytes: &Arc<Vec<u8>>,
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    config: &RenderConfig,
    req: RenderRequest,
    route: Route<'_>,
) -> (Result<super::Output, (String, bool)>, Vec<RenderWarning>) {
    if !wanted(config, &req) {
        return (super::render_page(pdf, cache, settings, config, req), Vec::new());
    }
    let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draw(bytes, pdf, config, &req, route.memo, route.cancelled)));
    // A panic in the page lookup is the page not drawable this way; the usual route guards its own.
    match drawn.unwrap_or(Ok(Err(InkFallback::Failed))) {
        Ok(Ok((width, height, pixels, warnings))) => (Ok((width, height, pixels, None)), warnings),
        Ok(Err(why)) => {
            (route.handed_back)();
            (super::render_page(pdf, cache, settings, config, req), vec![RenderWarning::OverprintPreviewOff(why)])
        }
        Err(e) => (Err(e), Vec::new()),
    }
}

/// Whether `req` is drawn ink by ink under `config`: a viewer raster with the preview on. Print
/// previews and transparent overlays never are.
pub(super) fn wanted(config: &RenderConfig, req: &RenderRequest) -> bool {
    config.overprint_preview && req.kind == RequestKind::Pixels && req.tag & PRINT_TAG == 0 && !config.transparent && !config.reject_oversize
}

/// Whether `config` changes the page in ways the plates don't: they render the file as it is,
/// with their own decoder allowances, so an explicit `jbig2_work` is one of them.
fn view_changed(config: &RenderConfig) -> bool {
    config.password.is_some()
        || config.jbig2_work.is_some()
        || !config.layers.is_empty()
        || config.hide_comments
        || !config.annotations.is_empty()
        || !config.appearances.is_empty()
        || config.reading_colors != ReadingColors::default()
}

/// Where the requested raster lies on the page: its size and its offset in device pixels, and
/// the page's size in device pixels as a continuous value.
struct Target {
    width: u32,
    height: u32,
    offset: [f32; 2],
    page: [f32; 2],
    /// The page's size in points.
    points: [f32; 2],
    /// Device pixels per point.
    scale: f32,
}

fn target(pdf: &Pdf, req: &RenderRequest) -> Result<Target, (String, bool)> {
    let page = req.page.saturating_add(1);
    let pages = pdf.pages();
    let p = pages.get(req.page).ok_or_else(|| (format!("page {page} does not exist"), false))?;
    let (w, h) = p.render_dimensions();
    if !(w.is_finite() && h.is_finite()) || w < 0.5 || h < 0.5 {
        return Err((format!("page {page} has an empty or invalid page box ({w}×{h} pt)"), false));
    }
    Ok(match req.tile {
        Some(t) => {
            let scale = req.scale.clamp(0.01, 400.0);
            Target {
                width: t.w.clamp(1, 4096),
                height: t.h.clamp(1, 4096),
                offset: [t.x as f32, t.y as f32],
                page: [w * scale, h * scale],
                points: [w, h],
                scale,
            }
        }
        None => {
            let scale = effective_scale(w, h, req.scale);
            let side = |pt: f32| device_pixels(pt, scale).min(MAX_SIDE as u32);
            let (width, height) = (side(w), side(h));
            // The rounded size meets the same budget as the usual route's, before anything is separated or allocated.
            let sized = shared_raster::Options { scale: [scale, scale], size: Some([width, height]), ..Default::default() };
            if shared_raster::dimensions(p, &sized).is_err() {
                return Err((format!("page {page} raster size {width}x{height} exceeds renderer pixel limit"), false));
            }
            Target { width, height, offset: [0.0, 0.0], page: [w * scale, h * scale], points: [w, h], scale }
        }
    })
}

/// Draw `req` ink by ink, with the page's warnings. Never panics.
pub(super) fn draw(
    bytes: &Arc<Vec<u8>>,
    pdf: &Pdf,
    config: &RenderConfig,
    req: &RenderRequest,
    memo: &Memo,
    cancelled: &dyn Fn() -> bool,
) -> Attempt<(u32, u32, Pixels, Vec<RenderWarning>)> {
    if view_changed(config) {
        return Ok(Err(InkFallback::ViewSettings));
    }
    let target = target(pdf, req)?;
    // The resolution the plates will use, so every tile of a zoom, and every zoom past the plates'
    // caps, shares one composite.
    let asked = plate_scale(target.points, target.scale) * 72.0;
    let composite = match separated(bytes, Key { page: req.page, asked: asked.to_bits() }, memo, cancelled)? {
        Ok(c) => c,
        Err(why) => return Ok(Err(why)),
    };
    Ok(resample(&composite, &target).map(|pixels| (target.width, target.height, pixels, composite.warnings.clone())).ok_or(InkFallback::Failed))
}

/// The scale the plates render at for a page `points` across when `scale` is asked: reduced to
/// the plates' pixel and side caps, as craft-prepress does.
fn plate_scale([w, h]: [f32; 2], scale: f32) -> f32 {
    let (w, h) = (w.max(1.0), h.max(1.0));
    let fitted = scale.min((craft_prepress::MAX_PLATE_PIXELS / (w * h)).sqrt()).min(shared_raster::MAX_SIDE as f32 / w.max(h));
    if fitted.is_finite() && fitted > 0.0 { fitted } else { f32::MIN_POSITIVE }
}

/// What waiting for a composite found.
enum Look {
    Done(Arc<Composite>),
    Refused(InkFallback),
    /// Start the separation: this request holds the slot.
    Start,
    Wait,
}

/// `waited` is how long the request has waited, in milliseconds: past [`SLOT_WAIT`] it may still
/// find or join a composite, but no longer starts one.
fn look(memo: &Memo, key: Key, waited: u128) -> Look {
    let mut state = lock(&memo.0);
    if state.closed {
        return Look::Refused(InkFallback::Busy);
    }
    // A page that timed out stays on the usual raster until the pool is rebuilt, even when its
    // separation finished late: every resolution of it must look the same.
    if state.slow.contains(&key.page) {
        return Look::Refused(InkFallback::TooSlow);
    }
    if state.too_many.contains(&key.page) {
        return Look::Refused(InkFallback::TooManyInks);
    }
    if let Some(at) = state.kept.iter().position(|c| c.key == key) {
        // The most recently used stays longest.
        let c = state.kept.remove(at);
        state.kept.insert(0, c.clone());
        return Look::Done(c);
    }
    if let Some(why) = state.failed.get(&key) {
        return Look::Refused(*why);
    }
    if state.running.contains(&key) || waited >= SLOT_WAIT.as_millis() || !claim(memo.1) {
        return Look::Wait;
    }
    state.running.insert(key);
    Look::Start
}

/// What a request that has waited out [`SLOT_WAIT`] finds once nothing of `key` is running: its
/// own separation may have just finished, kept or failed, between the two looks, unless the page
/// is already marked slow (then it is `TooSlow`, as for [`look`]). Otherwise the pool is busy.
fn late(state: &MemoState, key: Key) -> Result<Arc<Composite>, InkFallback> {
    if state.slow.contains(&key.page) {
        return Err(InkFallback::TooSlow);
    }
    if let Some(done) = state.kept.iter().find(|c| c.key == key) {
        return Ok(done.clone());
    }
    Err(state.failed.get(&key).copied().unwrap_or(InkFallback::Busy))
}

/// The composite for `key`: kept, separated by another request, or separated now on a thread
/// of its own. Waits up to [`DEADLINE`] for its separation, [`SLOT_WAIT`] for a slot to start
/// one in, or until the request is cancelled.
fn separated(bytes: &Arc<Vec<u8>>, key: Key, memo: &Memo, cancelled: &dyn Fn() -> bool) -> Attempt<Arc<Composite>> {
    let start = super::Stopwatch::start();
    loop {
        if cancelled() {
            return Err(("PDF rendering was cancelled".into(), false));
        }
        let waited = u128::from(start.millis());
        match look(memo, key, waited) {
            Look::Done(c) => return Ok(Ok(c)),
            Look::Refused(why) => return Ok(Err(why)),
            Look::Start => {
                if !start_separation(bytes, Running { memo: memo.clone(), key, made: None }) {
                    // No thread to run it on, usually for a moment: nothing is remembered.
                    return Ok(Err(InkFallback::Busy));
                }
                continue;
            }
            Look::Wait => {}
        }
        let mut state = lock(&memo.0);
        if !state.running.contains(&key) {
            if waited >= SLOT_WAIT.as_millis() {
                return Ok(late(&state, key));
            }
        } else if waited >= DEADLINE.as_millis() {
            state.slow.insert(key.page);
            return Ok(Err(InkFallback::TooSlow));
        }
        drop(state);
        // The web has no threads to wait for.
        #[cfg(target_arch = "wasm32")]
        return Ok(Err(InkFallback::Busy));
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::sleep(POLL);
    }
}

/// Take one of the [`MAX_LIVE`] separation slots; `false` when all are taken.
fn claim(live: &AtomicUsize) -> bool {
    let mut n = live.load(Ordering::Acquire);
    while n < MAX_LIVE {
        match live.compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(now) => n = now,
        }
    }
    false
}

/// Run `job` on a thread of its own; `false` when no thread could be started (`job` is then
/// dropped, giving back its slot and filing nothing).
#[cfg(not(target_arch = "wasm32"))]
fn start_separation(bytes: &Arc<Vec<u8>>, mut job: Running) -> bool {
    let source = bytes.clone();
    std::thread::Builder::new()
        .name("pdfcraft-inks".into())
        .spawn(move || {
            let key = job.key;
            job.finish(std::panic::catch_unwind(|| composite(&source, key)).unwrap_or(Err(InkFallback::Failed)));
        })
        .is_ok()
}

/// The web has no threads: `job` runs where it is asked for.
#[cfg(target_arch = "wasm32")]
fn start_separation(bytes: &Arc<Vec<u8>>, mut job: Running) -> bool {
    let key = job.key;
    job.finish(std::panic::catch_unwind(|| composite(bytes, key)).unwrap_or(Err(InkFallback::Failed)));
    true
}

/// Converts no colour itself, so [`craft_prepress::Plates::composite`] uses the bundled CMYK
/// conversion: the usual raster's, so a process ink alone keeps its usual colour.
struct Bundled;

impl CmykConversion for Bundled {
    fn from_srgb(&self, _: &[f32], _: &mut [f32]) -> Option<()> {
        None
    }

    fn from_pcs_xyz(&self, _: &[f32], _: &mut [f32]) -> Option<()> {
        None
    }
}

/// The page's plates at `asked` dpi (reduced to the plate cap), composited to sRGB the way the
/// usual raster converts CMYK, with the page's warnings.
fn composite(bytes: &Arc<Vec<u8>>, key: Key) -> Result<Composite, InkFallback> {
    let (page, asked) = (key.page, f32::from_bits(key.asked));
    let opts = craft_prepress::Options::default();
    let plates = craft_prepress::plates(bytes, page, asked, &opts).map_err(|_| InkFallback::Failed)?;
    // A spot ink past the separation limit has no plate: the composite would lose it.
    if !plates.unseparated.is_empty() {
        return Err(InkFallback::TooManyInks);
    }
    let warnings = diagnosed(bytes, page).ok_or(InkFallback::Failed)?;
    let rgb = plates.composite(&[], &Bundled);
    let expected = usize::try_from(plates.width).ok().zip(usize::try_from(plates.height).ok()).and_then(|(w, h)| w.checked_mul(h)?.checked_mul(3));
    match expected {
        Some(n) if n > 0 && rgb.len() == n => Ok(Composite { key, width: plates.width, height: plates.height, rgb, dpi: plates.dpi, warnings }),
        _ => Err(InkFallback::Failed),
    }
}

/// The warnings page `page` reports interpreted the usual way with the plates' settings (the
/// defaults), from one pass at most [`DIAGNOSTIC_SIDE`] pixels across: the plates' own passes
/// report none. Each warning once. `None` when the pass fails. The warnings don't depend on the
/// pass's resolution while the raster's coverage cap is left unset, as it is on every route here.
fn diagnosed(bytes: &Arc<Vec<u8>>, page: usize) -> Option<Vec<RenderWarning>> {
    let pdf = super::load(bytes, None).ok()?;
    let pages = pdf.pages();
    let p = pages.get(page)?;
    let (w, h) = p.render_dimensions();
    let scale = (DIAGNOSTIC_SIDE / w.max(h)).min(1.0);
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    let found = Arc::new(Mutex::new(Vec::new()));
    let settings = super::warning_settings(&InterpreterSettings::default(), found.clone());
    let options = shared_raster::Options { scale: [scale, scale], ..Default::default() };
    shared_raster::render(p, &RenderCache::new(), &settings, &options).ok()?;
    Some(super::take_warnings(&found))
}

/// Whether the device pixel starting at `at` covers any of a page `extent` pixels long.
fn on_page(at: f32, extent: f32) -> bool {
    at < extent && at + 1.0 > 0.0
}

/// The target raster sampled bilinearly from the composite, opaque RGBA, white off the page.
/// `None` when the raster can't be allocated.
fn resample(c: &Composite, t: &Target) -> Option<Pixels> {
    let (w, h) = (usize::try_from(t.width).ok()?, usize::try_from(t.height).ok()?);
    let mut pixels = Pixels::zeroed(w, h)?;
    // Plate pixels per target pixel: the plates are floored to whole pixels, so the page's size
    // in either raster is not the other's.
    let sx = (c.dpi / 72.0) / t.scale.max(f32::MIN_POSITIVE);
    let sy = sx;
    let max_x = c.width.saturating_sub(1) as f32;
    let max_y = c.height.saturating_sub(1) as f32;
    let at = |x: usize, y: usize| -> [f32; 3] {
        let i = y.saturating_mul(c.width as usize).saturating_add(x).saturating_mul(3);
        match c.rgb.get(i..i.saturating_add(3)) {
            Some([r, g, b]) => [f32::from(*r), f32::from(*g), f32::from(*b)],
            _ => [255.0; 3],
        }
    };
    for (row, line) in pixels.bytes_mut().chunks_exact_mut(w.saturating_mul(4).max(1)).enumerate() {
        let v = ((t.offset[1] + row as f32 + 0.5) * sy - 0.5).clamp(0.0, max_y);
        let (y0, fy) = (v.floor(), v - v.floor());
        let y1 = (y0 + 1.0).min(max_y);
        let (line, _) = line.as_chunks_mut::<4>();
        // Off the page the raster is white, as the usual route clears it.
        let y_on = on_page(t.offset[1] + row as f32, t.page[1]);
        for (col, px) in line.iter_mut().enumerate() {
            let x = t.offset[0] + col as f32;
            if !y_on || !on_page(x, t.page[0]) {
                *px = [255; 4];
                continue;
            }
            let u = ((x + 0.5) * sx - 0.5).clamp(0.0, max_x);
            let (x0, fx) = (u.floor(), u - u.floor());
            let x1 = (x0 + 1.0).min(max_x);
            let (a, b) = (at(x0 as usize, y0 as usize), at(x1 as usize, y0 as usize));
            let (c0, d) = (at(x0 as usize, y1 as usize), at(x1 as usize, y1 as usize));
            for (k, out) in px.iter_mut().take(3).enumerate() {
                let top = a[k] + (b[k] - a[k]) * fx;
                let bottom = c0[k] + (d[k] - c0[k]) * fx;
                *out = (top + (bottom - top) * fy).round().clamp(0.0, 255.0) as u8;
            }
            if let Some(alpha) = px.get_mut(3) {
                *alpha = 255;
            }
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_finds_every_slot_taken_falls_back_well_before_the_deadline() {
        static FULL: AtomicUsize = AtomicUsize::new(MAX_LIVE);
        let memo = Memo(Arc::default(), &FULL);
        let start = std::time::Instant::now();
        let got = separated(&Arc::new(Vec::new()), Key { page: 0, asked: 72 }, &memo, &|| false);
        assert!(matches!(got, Ok(Err(InkFallback::Busy))), "no slot is busy, not slow");
        assert!(start.elapsed() < DEADLINE / 2, "it doesn't wait out the deadline");
        assert!(lock(&memo.0).slow.is_empty(), "nothing is remembered against the page");
    }

    #[test]
    fn a_slot_freed_after_the_slot_wait_is_not_claimed_but_a_kept_composite_is_still_found() {
        static FREE: AtomicUsize = AtomicUsize::new(0);
        let memo = Memo(Arc::default(), &FREE);
        let key = Key { page: 0, asked: 72 };
        let late = SLOT_WAIT.as_millis();
        assert!(matches!(look(&memo, key, late), Look::Wait), "a late request starts nothing");
        assert_eq!(FREE.load(Ordering::Acquire), 0, "and takes no slot");
        assert!(lock(&memo.0).running.is_empty());
        lock(&memo.0).kept.push(Arc::new(Composite { key, width: 1, height: 1, rgb: vec![0; 3], dpi: 72.0, warnings: Vec::new() }));
        assert!(matches!(look(&memo, key, late), Look::Done(_)), "but it still finds a kept composite");
    }

    #[test]
    fn a_failure_filed_after_the_first_look_is_named_not_reported_as_busy() {
        let memo = Memo::default();
        let key = Key { page: 0, asked: 72 };
        assert!(matches!(late(&lock(&memo.0), key), Err(InkFallback::Busy)), "nothing filed: the pool is busy");
        lock(&memo.0).failed.insert(key, InkFallback::TooManyInks);
        assert!(matches!(late(&lock(&memo.0), key), Err(InkFallback::TooManyInks)));
        lock(&memo.0).kept.push(Arc::new(Composite { key, width: 1, height: 1, rgb: vec![0; 3], dpi: 72.0, warnings: Vec::new() }));
        assert!(late(&lock(&memo.0), key).is_ok(), "a kept composite still wins");
        lock(&memo.0).slow.insert(0);
        assert!(matches!(late(&lock(&memo.0), key), Err(InkFallback::TooSlow)), "a slow page says so, as look does");
    }

    #[test]
    fn a_page_marked_slow_stays_on_the_usual_raster_even_with_a_late_composite_kept() {
        let memo = Memo::default();
        let key = Key { page: 3, asked: 72 };
        {
            let mut state = lock(&memo.0);
            state.kept.push(Arc::new(Composite { key, width: 1, height: 1, rgb: vec![0; 3], dpi: 72.0, warnings: Vec::new() }));
            state.slow.insert(3);
        }
        assert!(matches!(look(&memo, key, 0), Look::Refused(InkFallback::TooSlow)));
        let other = Key { page: 4, asked: 72 };
        lock(&memo.0).kept.push(Arc::new(Composite { key: other, width: 1, height: 1, rgb: vec![0; 3], dpi: 72.0, warnings: Vec::new() }));
        assert!(matches!(look(&memo, other, 0), Look::Done(_)), "pages that did not time out reuse their composite");
    }

    #[test]
    fn a_separation_ending_after_its_pool_closed_keeps_nothing() {
        static ONE: AtomicUsize = AtomicUsize::new(1);
        let memo = Memo(Arc::default(), &ONE);
        let key = Key { page: 0, asked: 72 };
        lock(&memo.0).running.insert(key);
        let mut job = Running { memo: memo.clone(), key, made: None };
        memo.close();
        job.finish(Ok(Composite { key, width: 1, height: 1, rgb: vec![0; 3], dpi: 72.0, warnings: Vec::new() }));
        drop(job);
        assert_eq!(memo.kept(), 0, "a closed memo holds no composite");
        assert_eq!(ONE.load(Ordering::Acquire), 0, "the slot is given back");
        assert!(matches!(look(&memo, key, 0), Look::Refused(InkFallback::Busy)), "and nothing new is separated");
    }

    #[test]
    fn zooms_past_the_plate_cap_ask_for_the_same_resolution() {
        let page = [595.0, 842.0];
        assert!((plate_scale(page, 1.0) - 1.0).abs() < f32::EPSILON, "under the caps the asked scale is kept");
        let (a, b) = (plate_scale(page, 6.0), plate_scale(page, 9.0));
        assert!(a < 6.0 && (a - b).abs() < f32::EPSILON, "{a} {b}: past the pixel cap every zoom is one resolution");
        let strip = plate_scale([10.0, 4000.0], 8.0);
        assert!(strip * 4000.0 <= shared_raster::MAX_SIDE as f32 + 0.5, "the side cap applies too: {strip}");
        assert!(plate_scale([0.0, 0.0], f32::NAN) > 0.0, "a degenerate page still gives a usable scale");
    }

    #[test]
    fn a_composite_floored_to_whole_pixels_lands_on_the_page_it_covers() {
        // A 10 pt wide page at 1.25 is 12.5 px; the plates keep 12, one per column, red = 10 * column.
        let key = Key { page: 0, asked: 90.0f32.to_bits() };
        let rgb = (0..12u8).flat_map(|x| [x * 10, 0, 0]).collect();
        let c = Composite { key, width: 12, height: 1, rgb, dpi: 90.0, warnings: Vec::new() };
        let t = Target { width: 12, height: 1, offset: [0.0, 0.0], page: [12.5, 1.25], points: [10.0, 1.0], scale: 1.25 };
        let pixels = resample(&c, &t).expect("allocates");
        let red = |x: usize| pixels.get(x * 4).copied();
        assert_eq!(red(7), Some(70), "target pixel 7 is plate pixel 7, not a blend of 6 and 7");
        assert_eq!(red(11), Some(110));
    }

    #[test]
    fn a_page_with_too_many_inks_is_refused_at_every_resolution() {
        static ONE: AtomicUsize = AtomicUsize::new(1);
        let memo = Memo(Arc::default(), &ONE);
        let key = Key { page: 2, asked: 72 };
        lock(&memo.0).running.insert(key);
        let mut job = Running { memo: memo.clone(), key, made: None };
        job.finish(Err(InkFallback::TooManyInks));
        drop(job);
        let other = Key { page: 2, asked: 144 };
        assert!(matches!(look(&memo, other, 0), Look::Refused(InkFallback::TooManyInks)), "another zoom is not separated again");
        assert!(matches!(look(&memo, Key { page: 3, asked: 72 }, 0), Look::Start), "other pages are");
    }

    #[test]
    fn a_separation_that_never_started_files_nothing_and_gives_its_slot_back() {
        static ONE: AtomicUsize = AtomicUsize::new(1);
        let memo = Memo(Arc::default(), &ONE);
        let key = Key { page: 0, asked: 72 };
        lock(&memo.0).running.insert(key);
        drop(Running { memo: memo.clone(), key, made: None });
        assert_eq!(ONE.load(Ordering::Acquire), 0);
        let state = lock(&memo.0);
        assert!(state.running.is_empty() && state.failed.is_empty(), "a passing resource limit is not a failure of the page");
    }

    #[test]
    fn the_route_says_when_it_hands_a_request_back_to_the_usual_raster() {
        let pdf = b"%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 20 20] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
        let bytes = Arc::new(pdf.to_vec());
        let parsed = super::super::load(&bytes, None).expect("parses");
        let config = RenderConfig { overprint_preview: true, hide_comments: true, ..RenderConfig::default() };
        let (memo, handed) = (Memo::default(), std::cell::Cell::new(0));
        let (settings, cache) = (InterpreterSettings::default(), RenderCache::new());
        let route = Route { memo: &memo, cancelled: &|| false, handed_back: &|| handed.set(handed.get() + 1) };
        let req = RenderRequest { page: 0, kind: RequestKind::Pixels, tile: None, scale: 1.0, tag: 0, preview: false };
        let (out, warnings) = render_page(&bytes, &parsed, &cache, &settings, &config, req, route);
        assert!(out.is_ok());
        assert!(warnings.contains(&RenderWarning::OverprintPreviewOff(InkFallback::ViewSettings)));
        assert_eq!(handed.get(), 1, "the pool gives the fallback a fresh watchdog budget");
    }
}
