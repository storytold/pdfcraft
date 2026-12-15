//! Background page rasterization.
//!
//! A `RenderPool` parses lazily once and shares that immutable parser between workers. Render
//! caches stay worker-local. Requests carry a caller tag that is echoed back.
//!
//! **Robustness:** every page render runs under `catch_unwind`. A panic inside the renderer on a
//! malformed page yields an error and permanently retires the pool's shared parser generation.
//! Workers discard its caches/results and fall back to private parsers. There is no shared
//! rebuild loop, and a timed-out shared initialization is never started again in that pool.

use std::panic::{AssertUnwindSafe, catch_unwind};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, sync_channel};

#[cfg(test)]
mod radial_softmask_tests;
mod work_queue;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use work_queue::{ResultReceiver, WorkQueue};

use craft_pdf::interpret::font::{FontData, FontQuery};
use craft_pdf::interpret::hayro_cmap::CidFamily;
use craft_pdf::interpret::{ExtendedWarning, InterpreterSettings, InterpreterWarning};
use craft_pdf::raster::{self as shared_raster, Options as RasterOptions, RenderCache};
use craft_pdf::syntax::Pdf;
#[cfg(test)]
use hayro::vello_cpu::color::palette::css::WHITE;
#[cfg(test)]
use hayro::{RenderSettings, render_into};

use crate::{Pixels, ReadingColors};

mod pool;

use pool::lock;
#[cfg(test)]
use pool::{BusyPublishGate, ParseGate, ParserState, PoolParser, RenderGate, Shared, same_request, worker, worker_settings};
pub use pool::{RenderPool, Retiring};

/// Monotonic-ish timer that is safe on wasm32 (where `std::time::Instant` panics).
#[derive(Clone, Copy)]
struct Stopwatch(#[cfg(not(target_arch = "wasm32"))] std::time::Instant);

impl Stopwatch {
    fn start() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        return Self(std::time::Instant::now());
        #[cfg(target_arch = "wasm32")]
        return Self();
    }
    fn millis(self) -> u32 {
        #[cfg(not(target_arch = "wasm32"))]
        return self.0.elapsed().as_millis() as u32;
        #[cfg(target_arch = "wasm32")]
        return 0;
    }
}

/// Millisecond phase traces are enabled explicitly by the selection benchmark.
pub(crate) struct SelectionTimer(#[cfg(not(target_arch = "wasm32"))] Option<std::time::Instant>);

impl SelectionTimer {
    pub(crate) fn start() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        return Self(log::log_enabled!(target: "pdfcraft::selection::timing", log::Level::Trace).then(std::time::Instant::now));
        #[cfg(target_arch = "wasm32")]
        return Self();
    }

    pub(crate) fn phase(&mut self, _name: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(start) = self.0 {
            log::trace!(target: "pdfcraft::selection::timing", "{}\t{:.3}", _name, start.elapsed().as_secs_f64() * 1000.0);
            self.0 = Some(std::time::Instant::now());
        }
    }
}

/// Per-document rendering configuration.
#[derive(Clone, Debug, Default)]
pub struct RenderConfig {
    /// User or owner password for encrypted documents.
    pub password: Option<Arc<str>>,
    /// Layer (optional content group) visibility overrides: (object number, generation, visible).
    pub layers: Arc<Vec<(i32, i32, bool)>>,
    /// View ▸ Hide all comments: markup annotations aren't drawn (fields and links still are).
    pub hide_comments: bool,
    /// Annotations shown or hidden for viewing in place of their Hidden and NoView flags (object
    /// number, generation, shown): fields a document's page actions and timers showed or hid
    /// (an animation's frames). Display only; the document never changes.
    pub annotations: Arc<Vec<(i32, i32, bool)>>,
    /// Annotations drawn with a form XObject as their normal appearance (object number and
    /// generation of the annotation, then of the form): push buttons a document's page actions
    /// and timers gave another icon (`buttonSetIcon`, an animation's frames). Display only; the
    /// document never changes.
    pub appearances: Arc<Vec<(i32, i32, i32, i32)>>,
    /// Refuse a whole-page raster that would be reduced by the renderer's hard size caps.
    /// Tiled requests remain available for pages that exceed those caps. Both modes refuse
    /// a raster whose rounded integer dimensions exceed the final pixel-allocation budget.
    pub reject_oversize: bool,
    /// View ▸ Reading colours: solid text and line-art paints are remapped for readability and
    /// the page clears to the setting's background. Display only; the document never changes.
    pub reading_colors: ReadingColors,
    /// The page clears to transparent instead of white (or the reading background): for a page
    /// holding only what is laid over another raster, such as a comment while it is dragged.
    pub transparent: bool,
    /// Draw a CID font of an Adobe CJK collection that the PDF does not embed with one face already
    /// installed on this machine (see `system_font`). Off by default and on only for on-screen
    /// viewer and preview rasters: exports, printing and OCR render without it, so nothing drawn with an
    /// installed font is saved or printed (licences.md; docs/development.md "Fonts and attribution").
    pub system_fonts: bool,
    /// The render is output for printing (print as image): the configuration's auto state for
    /// the View event (ISO 32000-2 §8.11.4.4) is not applied, since printing is not viewing.
    pub for_print: bool,
    /// Steps of JBIG2 decoding a render may take across the page's images, instead of the usual
    /// `hayro_syntax::MAX_PAGE_JBIG2_WORK`. Those past it aren't drawn, like an image that can't
    /// be decoded.
    pub jbig2_work: Option<u64>,
    /// Layer visibility overrides for print-preview rasters ([`PRINT_TAG`]), when the document
    /// prints its layers differently from how they are shown (the Print event's auto state, ISO
    /// 32000-2 §8.11.4.4): the preview shows the page as it prints. `None`: previews use `layers`.
    pub print_layers: Option<Arc<Vec<(i32, i32, bool)>>>,
}

impl RenderConfig {
    /// This configuration for a raster that is only shown on screen (the viewer, Combine
    /// thumbnails, figure previews): installed CJK faces may draw fonts the PDF doesn't embed.
    /// Never use it for anything that can be saved, printed, recognised or returned to an agent
    /// (licences.md; docs/development.md "Fonts and attribution").
    #[must_use]
    pub fn on_screen(self) -> Self {
        Self { system_fonts: true, ..self }
    }

    /// Build interpreter settings with layer and comment preferences and a font resolver that
    /// tries bundled Japanese faces, then opt-in installed CJK faces, then standard substitutes.
    /// Passwords belong to parser construction; request-specific preview overrides are applied
    /// by `render_page`, which also preserves the caller's warning and cancellation hooks.
    fn settings(&self) -> InterpreterSettings {
        let defaults = InterpreterSettings::default();
        let standard = defaults.font_resolver.clone();
        let system_fonts = self.system_fonts;
        InterpreterSettings {
            ocg_overrides: self.layers.clone(),
            view_auto_state: !self.for_print,
            hide_comments: self.hide_comments,
            annotation_overrides: self.annotations.clone(),
            appearance_overrides: self.appearances.clone(),
            font_resolver: Arc::new(move |query| {
                japanese_fallback(query).or_else(|| system_fonts.then(|| system_fallback(query)).flatten()).or_else(|| standard(query))
            }),
            jbig2_work: self.jbig2_work.unwrap_or(defaults.jbig2_work),
            ..defaults
        }
    }
}

/// A Japanese face from craft-fonts for a CID font of the Adobe-Japan1 collection that the PDF
/// doesn't embed (`HeiseiMin-W3`, `KozGoPro-Medium`, …). hayro's own substitutes for fonts that
/// aren't embedded are the Latin standard 14, so such text drew nothing. `None` for every other
/// font, and when PdfCraft was built without craft-fonts. Only Japanese: no other CJK face is
/// embedded whole.
fn japanese_fallback(query: &FontQuery) -> Option<(FontData, u32)> {
    let FontQuery::Fallback(f) = query else { return None };
    if f.character_collection.as_ref()?.family != CidFamily::AdobeJapan1 {
        return None;
    }
    let face = match japanese_face(f.post_script_name.as_deref().unwrap_or_default(), f.is_serif, f.is_bold || f.font_weight >= 600) {
        // BIZ UDMincho before the document face (Shippori Mincho): it covers half-width katakana
        // (U+FF61–U+FF9F), which Shippori Mincho lacks, and a character the substitute lacks is
        // drawn as .notdef.
        JapaneseFace::Mincho => pdfcraft_fonts::ui_japanese_fonts()
            .into_iter()
            .find(|c| c.family == "BIZ UDMincho" && c.style == "Regular")
            .or_else(pdfcraft_fonts::document_japanese_font),
        JapaneseFace::Gothic { bold } => {
            let faces = pdfcraft_fonts::ui_japanese_fonts();
            let style = if bold { "Bold" } else { "Regular" };
            faces.iter().find(|c| c.family == "BIZ UDPGothic" && c.style == style).or(faces.first()).copied()
        }
    }?;
    Some((Arc::new(face.bytes), 0))
}

/// An installed face for a CID font of an Adobe CJK collection that the PDF doesn't embed and
/// craft-fonts has no face for (Traditional and Simplified Chinese, Korean, and Japanese in a
/// build without craft-fonts). `None` for every other font.
fn system_fallback(query: &FontQuery) -> Option<(FontData, u32)> {
    let FontQuery::Fallback(f) = query else { return None };
    crate::system_font::fallback(f)
}

#[derive(Debug, PartialEq)]
enum JapaneseFace {
    Mincho,
    Gothic { bold: bool },
}

/// Which kind of Japanese face stands in for the font named `name`: Mincho names (`HeiseiMin`,
/// `KozMin`, `Ryumin`, `MS-Mincho`) a serif Mincho; Gothic names (`…Gothic…`, `HeiseiKakuGo`,
/// `KozGo`, `…Maru…`) a sans Gothic; any other name by the font descriptor's serif flag.
fn japanese_face(name: &str, serif: bool, bold: bool) -> JapaneseFace {
    let name = name.to_ascii_lowercase();
    if name.contains("min") {
        JapaneseFace::Mincho
    } else if ["goth", "kakugo", "kozgo", "kaku", "maru"].iter().any(|k| name.contains(k)) || !serif {
        JapaneseFace::Gothic { bold }
    } else {
        JapaneseFace::Mincho
    }
}

/// Hard cap on a rendered side, to bound memory at extreme zoom levels (tiling arrives in M3.3).
pub const MAX_SIDE: f32 = 8192.0;
/// Hard cap on rendered pixels per page (~64 MP ≈ 256 MB RGBA).
pub const MAX_PIXELS: f32 = 64.0e6;

/// What a request asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum RequestKind {
    /// A raster of the page.
    #[default]
    Pixels,
    /// The page's text layer (glyphs with Unicode and boxes); `scale` is ignored.
    Text,
}

/// A region of a scaled page, in device pixels (for tiled rendering of large pages).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tile {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RenderRequest {
    pub page: usize,
    pub kind: RequestKind,
    /// Render only this region (device pixels at `scale`). `None` renders the whole page.
    pub tile: Option<Tile>,
    /// Device pixels per PDF point.
    pub scale: f32,
    /// Caller-defined tag, echoed back (used for zoom generations / thumbnail vs page).
    pub tag: u64,
    /// Low-detail render for previews (page backdrops, thumbnails): images covering only a
    /// few device pixels are skipped. Never set it for a final render (tiles, whole pages,
    /// print, export): previews may differ by those pixels.
    pub preview: bool,
}

/// The tag bit of a print-preview raster. Such requests always render the document's true
/// colours, ignoring `RenderConfig::reading_colors`: a preview's job is fidelity to the
/// printout, and the print itself — imposed from the document — is never recoloured.
/// Installed-font fallback is also disabled, matching the output's font policy.
pub const PRINT_TAG: u64 = 1 << 60;

/// The reading colours a request renders with: print previews ([`PRINT_TAG`]) ignore the
/// document's setting and render with reading colours off.
fn request_reading(config: &RenderConfig, req: &RenderRequest) -> ReadingColors {
    if req.tag & PRINT_TAG != 0 { ReadingColors::default() } else { config.reading_colors }
}

/// What a render that panicked or overran the watchdog is remembered by: its page and kind. Not
/// its scale, tile or tag: the canvas tags every zoom level and tile anew, so a wider key would
/// let one pathological page tie up a worker for the full watchdog limit per zoom and per tile
/// (exhausting worker replacements) and re-parse the document for every new request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct RequestFailureKey {
    page: usize,
    kind: RequestKind,
}

impl From<RenderRequest> for RequestFailureKey {
    fn from(req: RenderRequest) -> Self {
        Self { page: req.page, kind: req.kind }
    }
}

#[derive(Debug)]
pub struct RenderedPage {
    pub request: RenderRequest,
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA8, row-major. Empty when `error` is set.
    pub rgba: Pixels,
    /// Why the page could not be rendered (renderer panic, empty page box, …).
    pub error: Option<String>,
    /// For `RequestKind::Text`.
    pub text: Option<Arc<crate::text::PageText>>,
    /// Non-fatal conditions that made the result partial or otherwise noteworthy.
    pub warnings: Vec<RenderWarning>,
    pub millis: u32,
}

/// A non-fatal condition reported while interpreting a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderWarning {
    /// Content was left out at one of the renderer's limits: content past the page's
    /// decoded-content budget or its JBIG2 allowance, or a picture whose JBIG2 mask is past a
    /// decoder limit.
    ContentTruncated,
    /// A colour could not be computed (a colour space that cannot be read, or a Separation or
    /// DeviceN tint transform that cannot be evaluated) and was painted in a fallback colour.
    ColourFallback,
    /// An image's `/Indexed` colour space is malformed (ISO 32000-2 §8.6.6.3), so the image may be
    /// drawn wrongly or not at all. It is drawn recovered when it can be: indices past a lookup
    /// table shorter than m × (hival + 1) bytes in black, a `hival` past 255 taken as 255, a real
    /// one truncated, or (a `hival` below zero or not a number) the image in DeviceGray. With no
    /// lookup table at all (missing, not a string or a stream, or a stream that does not decode)
    /// it is not drawn. Reported once per page however many images it affects.
    MalformedIndexedImage,
    /// A Type 3 font without the `/Widths` it requires (ISO 32000-2 Table 110) was used; its
    /// glyphs were spaced by the widths their glyph procedures give.
    Type3WidthsMissing,
}

/// Counters for work performed by a renderer or render pool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Number of parser construction attempts.
    pub parser_builds: u64,
    /// Number of pixel page interpretations, including tiled requests.
    pub page_interpretations: u64,
    /// Number of render requests accepted for processing.
    pub render_requests: u64,
    /// Number of requests that render only a tile.
    pub tile_requests: u64,
    /// Number of text-layer interpretations.
    pub text_interpretations: u64,
    /// Number of pixel rasterizations.
    pub rasterizations: u64,
}

#[derive(Default)]
struct AtomicRenderStats {
    parser_builds: AtomicU64,
    page_interpretations: AtomicU64,
    render_requests: AtomicU64,
    tile_requests: AtomicU64,
    text_interpretations: AtomicU64,
    rasterizations: AtomicU64,
}

impl AtomicRenderStats {
    fn record_request(&self, req: RenderRequest) {
        self.render_requests.fetch_add(1, Ordering::Relaxed);
        if req.tile.is_some() {
            self.tile_requests.fetch_add(1, Ordering::Relaxed);
        }
        match req.kind {
            RequestKind::Pixels => {
                self.page_interpretations.fetch_add(1, Ordering::Relaxed);
                self.rasterizations.fetch_add(1, Ordering::Relaxed);
            }
            RequestKind::Text => {
                self.text_interpretations.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn snapshot(&self) -> RenderStats {
        RenderStats {
            parser_builds: self.parser_builds.load(Ordering::Relaxed),
            page_interpretations: self.page_interpretations.load(Ordering::Relaxed),
            render_requests: self.render_requests.load(Ordering::Relaxed),
            tile_requests: self.tile_requests.load(Ordering::Relaxed),
            text_interpretations: self.text_interpretations.load(Ordering::Relaxed),
            rasterizations: self.rasterizations.load(Ordering::Relaxed),
        }
    }
}

/// Clamp a requested scale so the output respects `MAX_SIDE` and `MAX_PIXELS`.
pub fn effective_scale(width_pt: f32, height_pt: f32, scale: f32) -> f32 {
    let (w, h) = (width_pt.max(1.0), height_pt.max(1.0));
    let by_side = MAX_SIDE / w.max(h);
    let by_area = (MAX_PIXELS / (w * h)).sqrt();
    // The caps always win: a floor here once let a 934-million-point-wide page (a fuzzed file)
    // render 9 million pixels wide. Only guard against a zero or non-finite scale.
    let capped = scale.min(by_side).min(by_area);
    if capped.is_finite() && capped > 0.0 { capped } else { by_side.min(by_area).max(f32::MIN_POSITIVE) }
}

/// Device pixels that cover `pt` points at `scale`: rounded up, as poppler's `pdftoppm` does, so
/// the last partial row or column of a page is drawn (anti-aliased against the background) rather
/// than cut off. Float noise up to 1/100 px is not rounded up, so 612 pt at 150 dpi stays 1275 px.
/// At least 1; saturates instead of overflowing.
pub fn device_pixels(pt: f32, scale: f32) -> u32 {
    let px = pt * scale - 0.01;
    if px.is_finite() { px.ceil().max(1.0) as u32 } else { 1 }
}

/// Render one page with a caller-owned parser and cache. Panics inside the renderer are caught
/// and reported as `Err((message, panicked))`.
type Output = (u32, u32, Pixels, Option<Arc<crate::text::PageText>>);

fn render_page<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    config: &RenderConfig,
    req: RenderRequest,
) -> Result<Output, (String, bool)> {
    // Print previews share the viewer pool, but must use the output font policy and the layers
    // as they print (`print_layers`). Keep the caller's cancellation/warning hooks and annotation
    // settings, except what a document's scripts show while it is read (`annotations`,
    // `appearances`), which never prints. A fresh cache is essential: hayro keys cached fonts by PDF dictionary, not by the
    // font resolver, so the viewer cache could supply an installed face even after changing the
    // resolver (and a cached missing font from print preview could blank the viewer on switching
    // back); nothing drawn with the viewer's layers is reused either.
    let print_settings;
    let print_cache;
    let print = req.tag & PRINT_TAG != 0;
    let print_layers = config.print_layers.as_ref().filter(|_| print);
    let live = !settings.annotation_overrides.is_empty() || !settings.appearance_overrides.is_empty();
    let (settings, cache) = if print && (config.system_fonts || print_layers.is_some() || live) {
        print_settings = InterpreterSettings {
            font_resolver: RenderConfig { system_fonts: false, ..config.clone() }.settings().font_resolver,
            ocg_overrides: print_layers.cloned().unwrap_or_else(|| settings.ocg_overrides.clone()),
            annotation_overrides: Arc::default(),
            appearance_overrides: Arc::default(),
            ..settings.clone()
        };
        print_cache = RenderCache::new();
        (&print_settings, &print_cache)
    } else {
        (settings, cache)
    };
    let reading = request_reading(config, &req);
    if req.kind == RequestKind::Text {
        return match catch_unwind(AssertUnwindSafe(|| crate::text::extract_page(pdf, req.page, settings))) {
            Ok(Some(t)) => Ok((0, 0, Pixels::default(), Some(Arc::new(t)))),
            Ok(None) => Err((format!("page {} does not exist", req.page.saturating_add(1)), false)),
            Err(panic) => Err((format!("text extraction crashed on page {}: {}", req.page.saturating_add(1), panic_message(&panic)), true)),
        };
    }
    let result = catch_unwind(AssertUnwindSafe(|| {
        let pages = pdf.pages();
        let page = pages.get(req.page).ok_or_else(|| (format!("page {} does not exist", req.page.saturating_add(1)), false))?;
        let (w, h) = page.render_dimensions();
        if !(w.is_finite() && h.is_finite()) || w < 0.5 || h < 0.5 {
            return Err((format!("page {} has an empty or invalid page box ({w}×{h} pt)", req.page.saturating_add(1)), false));
        }
        // Reading colours: the page clears to the setting's background, and solid text and
        // line-art paints are remapped (images and patterns never are). Off renders as before.
        let (background, color_replacement) = match reading.params {
            Some(p) => ([p.background[0], p.background[1], p.background[2], 255], Some(shared_raster::ColorReplacement::from(p))),
            None => ([255; 4], None),
        };
        let background = if config.transparent { [0; 4] } else { background };
        let options = match req.tile {
            // Tiles are bounded by construction, so the page itself may be arbitrarily large.
            Some(t) => {
                let scale = tile_scale(req.scale);
                let (tw, th) = (t.w.clamp(1, 4096), t.h.clamp(1, 4096));
                RasterOptions {
                    scale: [scale, scale],
                    size: Some([tw, th]),
                    offset: [t.x as f32, t.y as f32],
                    background,
                    color_replacement,
                    ..Default::default()
                }
            }
            None => {
                let scale = effective_scale(w, h, req.scale);
                if config.reject_oversize && (!(req.scale.is_finite() && req.scale > 0.0) || req.scale > scale) {
                    return Err((
                        format!(
                            "requested page {} raster scale {req_scale} exceeds renderer limits (maximum scale {scale})",
                            req.page.saturating_add(1),
                            req_scale = req.scale
                        ),
                        false,
                    ));
                }
                // hayro floors the size when none is given, losing the partial edge pixels. The
                // scale keeps each side within MAX_SIDE (give or take float noise), so it fits u32.
                let side = |pt: f32| device_pixels(pt, scale).min(MAX_SIDE as u32);
                RasterOptions {
                    scale: [scale, scale],
                    size: Some([side(w), side(h)]),
                    offset: [0.0, 0.0],
                    background,
                    color_replacement,
                    ..Default::default()
                }
            }
        };
        // Rendered straight into a buffer of whole pixels, which the GUI takes over as is.
        let [w, h] = shared_raster::dimensions(page, &options).map_err(|error| match error {
            shared_raster::Error::OutputLimit => {
                let [rw, rh] = options.size.unwrap_or([0, 0]);
                (format!("page {} raster size {rw}x{rh} exceeds renderer pixel limit", req.page.saturating_add(1)), false)
            }
            other => (other.to_string(), false),
        })?;
        let (pw, ph) = (
            usize::try_from(w).map_err(|_| (format!("page {} is too large to render", req.page.saturating_add(1)), false))?,
            usize::try_from(h).map_err(|_| (format!("page {} is too large to render", req.page.saturating_add(1)), false))?,
        );
        let mut pixels = Pixels::zeroed(pw, ph).ok_or_else(|| (format!("page {} is too large to render", req.page.saturating_add(1)), false))?;
        // Previews render at low detail (tiny images are skipped); finals always draw all.
        let mut preview_settings = settings.clone();
        preview_settings.preview = req.preview;
        // A print preview shows what prints, and printing is not the View event.
        preview_settings.view_auto_state &= req.tag & PRINT_TAG == 0;
        shared_raster::render_into(page, cache, &preview_settings, &options, pixels.bytes_mut()).map_err(|error| match error {
            shared_raster::Error::BackendPanic => (format!("renderer crashed on page {}", req.page.saturating_add(1)), true),
            other => (other.to_string(), false),
        })?;
        Ok((w, h, pixels, None))
    }));
    match result {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e),
        Err(panic) => Err((format!("renderer crashed on page {}: {}", req.page.saturating_add(1), panic_message(&panic)), true)),
    }
}

fn finish(req: RenderRequest, start: Stopwatch, r: Result<Output, (String, bool)>, warnings: Vec<RenderWarning>) -> RenderedPage {
    let millis = start.millis();
    match r {
        Ok((width, height, rgba, text)) => RenderedPage { request: req, width, height, rgba, error: None, text, warnings, millis },
        Err((e, _)) => RenderedPage { request: req, width: 0, height: 0, rgba: Pixels::default(), error: Some(e), text: None, warnings, millis },
    }
}

fn tile_scale(requested: f32) -> f32 {
    requested.clamp(0.01, 400.0)
}

fn warning_settings(settings: &InterpreterSettings, warnings: Arc<Mutex<Vec<RenderWarning>>>) -> InterpreterSettings {
    let target = warnings.clone();
    let extended_target = warnings;
    InterpreterSettings {
        warning_sink: Arc::new(move |warning| {
            // Nested forms, Type 3 glyphs and patterns are interpreted again and each reports the
            // exhausted budget: each warning is recorded once per page.
            let warning = match warning {
                InterpreterWarning::ContentTruncated => RenderWarning::ContentTruncated,
                InterpreterWarning::UnsupportedFont | InterpreterWarning::ImageDecodeFailure => return,
            };
            let mut warnings = lock(&target);
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }),
        extended_warning_sink: Arc::new(move |warning| {
            // Colours that fell back, malformed indexed colour spaces, and Type 3 fonts without
            // `/Widths`: each warning is recorded once per page.
            let warning = match warning {
                ExtendedWarning::ColorFallback => RenderWarning::ColourFallback,
                ExtendedWarning::MalformedIndexedImage => RenderWarning::MalformedIndexedImage,
                ExtendedWarning::Type3WidthsMissing => RenderWarning::Type3WidthsMissing,
            };
            let mut warnings = lock(&extended_target);
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }),
        ..settings.clone()
    }
}

fn take_warnings(warnings: &Mutex<Vec<RenderWarning>>) -> Vec<RenderWarning> {
    std::mem::take(&mut *lock(warnings))
}

/// A single-threaded renderer over one parsed document (used by the CLI and tests).
pub struct PageRenderer {
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    pdf: Option<Pdf>,
    settings: InterpreterSettings,
    stats: RenderStats,
}

impl PageRenderer {
    pub fn new(bytes: Arc<Vec<u8>>, config: RenderConfig) -> Self {
        let pdf = parse(&bytes, config.password.as_deref());
        let settings = config.settings();
        Self { bytes, config, pdf, settings, stats: RenderStats { parser_builds: 1, ..RenderStats::default() } }
    }

    pub fn page_count(&self) -> usize {
        self.pdf.as_ref().map(|p| p.pages().len()).unwrap_or(0)
    }

    /// Snapshot the work counters collected by this renderer.
    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    /// Extract one page for statistics, with semantic exclusions. Never rasterizes or panics.
    pub fn filtered_text(&mut self, page: usize, filter: crate::text::TextFilter) -> Result<crate::PageText, String> {
        let pdf = self.pdf.as_ref().ok_or("the document could not be parsed")?;
        self.stats.text_interpretations = self.stats.text_interpretations.saturating_add(1);
        catch_unwind(AssertUnwindSafe(|| crate::text::extract_page_filtered(pdf, page, &self.settings, filter)))
            .map_err(|e| format!("text extraction failed: {}", panic_message(&e)))?
    }

    /// Build the native text and graph used together by the viewer's text consumers.
    /// Optional model evidence is fused during extraction, before line reconstruction.
    pub fn selection_page(
        &mut self,
        page: usize,
        vision: Option<&crate::vision::VisionLayout>,
    ) -> Result<(crate::PageText, crate::PageLayout), String> {
        let pdf = self.pdf.as_ref().ok_or("the document could not be parsed")?;
        self.stats.text_interpretations = self.stats.text_interpretations.saturating_add(1);
        catch_unwind(AssertUnwindSafe(|| crate::text::extract_selection_page(pdf, page, &self.settings, vision)))
            .map_err(|e| format!("text extraction failed: {}", panic_message(&e)))?
    }

    /// Extract page text and preserve interpreter draw evidence in the same glyph index space.
    pub fn text_snapshot(&mut self, page: usize) -> Result<crate::text::NativePageText, String> {
        let pdf = self.pdf.as_ref().ok_or("the document could not be parsed")?;
        self.stats.text_interpretations = self.stats.text_interpretations.saturating_add(1);
        catch_unwind(AssertUnwindSafe(|| crate::text::extract_page_snapshot(pdf, page, &self.settings)))
            .map_err(|e| format!("text extraction failed: {}", panic_message(&e)))?
    }

    /// Interpret native glyphs with page-space model boundaries before line reconstruction.
    /// The returned provenance and text refer to the same glyphs.
    pub fn text_snapshot_with_layout(&mut self, page: usize, vision: &crate::vision::VisionLayout) -> Result<crate::text::NativePageText, String> {
        let pdf = self.pdf.as_ref().ok_or("the document could not be parsed")?;
        self.stats.text_interpretations = self.stats.text_interpretations.saturating_add(1);
        catch_unwind(AssertUnwindSafe(|| crate::text::extract_page_with_layout(pdf, page, &self.settings, vision)))
            .map_err(|e| format!("text extraction failed: {}", panic_message(&e)))?
    }

    /// Detect layout evidence on one bounded, whole-page raster. Quads are returned in the same
    /// displayed page points as native glyphs, with the displayed crop and page rotation applied.
    /// Call on a background worker; this renders the page and may run CPU inference.
    pub fn detect_layout(
        &mut self,
        page: usize,
        provider: &(impl crate::vision::LayoutProvider + ?Sized),
    ) -> Result<Vec<crate::vision::VisionRegion>, crate::vision::VisionError> {
        Ok(self.analyze_layout(page, provider)?.regions)
    }

    /// The full prediction in displayed page points, including any reading-order edges.
    pub fn analyze_layout(
        &mut self,
        page: usize,
        provider: &(impl crate::vision::LayoutProvider + ?Sized),
    ) -> Result<crate::vision::VisionLayout, crate::vision::VisionError> {
        use crate::vision::{MAX_RASTER_SIDE, MAX_REGIONS, VisionError, VisionImage, opaque_rgb};

        let mut timer = SelectionTimer::start();
        let pdf = self.pdf.as_ref().ok_or(VisionError::Raster)?;
        let dimensions = catch_unwind(AssertUnwindSafe(|| pdf.pages().get(page).map(|p| p.render_dimensions())));
        let (width, height) = dimensions.ok().flatten().ok_or(VisionError::Raster)?;
        if !width.is_finite() || !height.is_finite() || width < 0.5 || height < 0.5 {
            return Err(VisionError::Raster);
        }
        let scale = effective_scale(width, height, MAX_RASTER_SIDE as f32 / width.max(height));
        let raster = self.render_with_policy(RenderRequest { page, scale, ..RenderRequest::default() }, true);
        timer.phase("raster");
        if raster.error.is_some() || !raster.warnings.is_empty() {
            return Err(VisionError::Raster);
        }
        let rgb = opaque_rgb(raster.width, raster.height, &raster.rgba)?;
        timer.phase("raster-rgb");
        let mut layout = provider.analyze(VisionImage { width: raster.width, height: raster.height, rgb: &rgb })?;
        if layout.regions.len() > MAX_REGIONS {
            return Err(VisionError::Output);
        }
        for region in &mut layout.regions {
            for corner in &mut region.quad {
                corner[0] /= scale;
                corner[1] /= scale;
            }
        }
        // The provider records its own internal phases.
        Ok(layout)
    }

    /// Recognize the grid of each confident table region of `layout` ([`Self::analyze_layout`]) on a crop of its own,
    /// rendered with its longer side at the recognizer's input size, and add it to `layout.tables` in displayed page
    /// points. Only the eight most confident table regions are looked at. A crop that renders incompletely, or whose
    /// structure is ambiguous, adds nothing. Call on a background worker.
    pub fn analyze_tables(
        &mut self,
        page: usize,
        layout: &mut crate::vision::VisionLayout,
        provider: &(impl crate::vision::TableProvider + ?Sized),
    ) -> Result<(), crate::vision::VisionError> {
        use crate::vision::{LayoutClass, MAX_TABLE_CROPS, STRUCTURAL_CONFIDENCE, TABLE_EDGE, TABLE_MARGIN, VisionError, VisionImage, opaque_rgb};

        let pdf = self.pdf.as_ref().ok_or(VisionError::Raster)?;
        let dimensions = catch_unwind(AssertUnwindSafe(|| pdf.pages().get(page).map(|p| p.render_dimensions())));
        let (width, height) = dimensions.ok().flatten().ok_or(VisionError::Raster)?;
        let mut candidates: Vec<(usize, f32, [f32; 4])> = layout
            .regions
            .iter()
            .enumerate()
            .filter(|(_, r)| r.class == LayoutClass::Table && r.confidence >= STRUCTURAL_CONFIDENCE)
            .map(|(i, r)| {
                let b = r.quad.iter().fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |b, p| {
                    [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]
                });
                (i, r.confidence, [b[0].max(0.), b[1].max(0.), b[2].min(width), b[3].min(height)])
            })
            .filter(|(_, _, b)| b.iter().all(|v| v.is_finite()) && b[2] - b[0] >= 1.0 && b[3] - b[1] >= 1.0)
            .collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        candidates.truncate(MAX_TABLE_CROPS);
        let edge = provider.max_input_side().min(TABLE_EDGE) as f32;
        if edge < 1.0 {
            return Err(VisionError::Raster);
        }
        // A caption or a neighbouring rule in the margin can spoil the grid. Retry
        // without padding only after every candidate has had its first crop.
        let first_pass = candidates.len();
        for index in 0..MAX_TABLE_CROPS {
            let Some(&(region, confidence, bounds)) = candidates.get(index) else { break };
            let margin = if index < first_pass { TABLE_MARGIN } else { 0.0 };
            let [x0, y0, x1, y1] = bounds;
            let (x0, y0) = ((x0 - margin).max(0.), (y0 - margin).max(0.));
            let (x1, y1) = ((x1 + margin).min(width), (y1 + margin).min(height));
            let mut timer = SelectionTimer::start();
            let requested = edge / (x1 - x0).max(y1 - y0);
            let scale = tile_scale(requested);
            if scale > requested {
                return Err(VisionError::Raster);
            }
            let tile = Tile {
                x: (x0 * scale).floor() as u32,
                y: (y0 * scale).floor() as u32,
                w: ((x1 - x0) * scale).ceil().clamp(1.0, edge) as u32,
                h: ((y1 - y0) * scale).ceil().clamp(1.0, edge) as u32,
            };
            let raster = self.render_with_policy(RenderRequest { page, scale, tile: Some(tile), ..RenderRequest::default() }, true);
            timer.phase("table-raster");
            if raster.error.is_some() || !raster.warnings.is_empty() {
                return Err(VisionError::Raster);
            }
            let rgb = opaque_rgb(raster.width, raster.height, &raster.rgba)?;
            let image = VisionImage { width: raster.width, height: raster.height, rgb: &rgb };
            if let Some(mut table) = provider.recognize(image, region)? {
                for (lines, origin) in [(&mut table.columns, tile.x), (&mut table.rows, tile.y)] {
                    for edge in lines {
                        *edge = (*edge + origin as f32) / scale;
                    }
                }
                if table.region == region && table.valid_grid() {
                    layout.tables.push(table);
                }
            } else if index < first_pass && candidates.len() < MAX_TABLE_CROPS {
                candidates.push((region, confidence, bounds));
            }
            timer.phase("table-grid");
        }
        Ok(())
    }

    /// Render one page. Never panics.
    pub fn render(&mut self, req: RenderRequest) -> RenderedPage {
        self.render_with_policy(req, false)
    }

    fn render_with_policy(&mut self, req: RenderRequest, recognition: bool) -> RenderedPage {
        let start = Stopwatch::start();
        if self.pdf.is_some() {
            self.stats.render_requests += 1;
            if req.tile.is_some() {
                self.stats.tile_requests += 1;
            }
            match req.kind {
                RequestKind::Pixels => {
                    self.stats.page_interpretations += 1;
                    self.stats.rasterizations += 1;
                }
                RequestKind::Text => self.stats.text_interpretations += 1,
            }
        }
        let Some(pdf) = self.pdf.as_ref() else {
            return finish(req, start, Err(("the document could not be parsed".into(), false)), Vec::new());
        };
        let cache = RenderCache::new();
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let analysis = recognition.then(|| RenderConfig { system_fonts: false, reading_colors: Default::default(), ..self.config.clone() });
        let config = analysis.as_ref().unwrap_or(&self.config);
        let analysis_settings = analysis.as_ref().map(RenderConfig::settings);
        let mut settings = warning_settings(analysis_settings.as_ref().unwrap_or(&self.settings), warnings.clone());
        if recognition {
            // Display can tolerate a missing picture. Do not infer layout from it.
            let report = settings.warning_sink;
            settings.warning_sink = Arc::new(move |warning| match warning {
                InterpreterWarning::ImageDecodeFailure => report(InterpreterWarning::ContentTruncated),
                other => report(other),
            });
        }
        let r = render_page(pdf, &cache, &settings, config, req);
        let warnings = take_warnings(&warnings);
        if matches!(r, Err((_, true))) {
            self.pdf = parse(&self.bytes, self.config.password.as_deref());
            self.stats.parser_builds += 1;
        }
        finish(req, start, r, warnings)
    }
}

fn parse(bytes: &Arc<Vec<u8>>, password: Option<&str>) -> Option<Pdf> {
    crate::backend::open(bytes.clone(), password).ok()
}

pub(crate) fn panic_message(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<&str>().map(ToString::to_string).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "unknown panic".into())
}

#[cfg(test)]
mod tests;
