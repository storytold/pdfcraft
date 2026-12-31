//! The document's pages as pictures: what the page view, the Pages panel, Organize and the print preview ask the
//! framework's texture contract for. Revisions say when a picture is out of date; render jobs own what they read.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use craft::behavior::kurbo::Size;
use craft::pages::ui::{PageRevision, PageSource};
use craft::ui::primitives::textures::{LoadFailure, LoadedPicture, Revision, ThumbRender, ThumbRequest, ThumbSource};
use egui::{Color32, ColorImage, Rect};
use pdfcraft_engine::{DocId, Session};
use pdfcraft_render::DocInfo;
use pdfcraft_render::{PRINT_TAG, PageRenderer, RenderConfig, RenderRequest, RenderWarning, RequestKind, Tile};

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

#[derive(Default)]
struct Reports {
    errors: HashMap<usize, String>,
    cut: BTreeSet<usize>,
    /// Pages with a render warning other than content truncation (#4340), by kind: the picture
    /// may be missing a colour or an image, or a Type 3 font's spacing may be approximate.
    warned: BTreeMap<usize, Vec<RenderWarning>>,
}

/// What render jobs found out about pages: why a page could not be drawn, and which pages were cut at the
/// renderer's limits. Shared with the jobs, which run on other threads.
#[derive(Clone, Default)]
pub struct RenderReports(Arc<Mutex<Reports>>);

impl RenderReports {
    fn lock(&self) -> MutexGuard<'_, Reports> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that `page` could not be rendered.
    pub fn error(&self, page: usize, message: String) {
        self.lock().errors.insert(page, message);
    }

    /// Records that `page`'s content was cut at the renderer's limits.
    pub fn cut(&self, page: usize) {
        self.lock().cut.insert(page);
    }

    /// Records a render warning other than content truncation for `page` (#4340), once per kind.
    pub fn warn(&self, page: usize, warning: RenderWarning) {
        let mut reports = self.lock();
        let listed = reports.warned.entry(page).or_default();
        if !listed.contains(&warning) {
            listed.push(warning);
        }
    }

    /// Forgets everything known about `page`: its content changed.
    pub fn forget(&self, page: usize) {
        let mut reports = self.lock();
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
        self.lock().warned.iter().map(|(page, kinds)| (*page, kinds.clone())).collect()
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
    dark: bool,
    rotation: u16,
    revisions: Option<&'a PageRevisions>,
    reports: Option<RenderReports>,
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
            dark: false,
            rotation: 0,
            revisions: None,
            reports: None,
        }
    }

    /// Theme-based reading is a screen effect. A fixed palette is already
    /// applied by the renderer and must never be inverted a second time.
    #[must_use]
    pub(crate) fn dark_mode(mut self, dark: bool) -> Self {
        self.dark = dark && self.config.reading_colors.params.is_none();
        self
    }

    /// Match the pending page to its eventual picture, including thumbnails.
    pub(crate) fn paper(&self) -> Color32 {
        if self.dark {
            return Color32::BLACK;
        }
        self.config.reading_colors.params.map_or(Color32::WHITE, |p| {
            let [r, g, b] = p.background;
            Color32::from_rgb(r, g, b)
        })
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
        let palette =
            print.is_none().then_some((self.dark, self.config.reading_colors.params.map(|p| (p.text, p.background, p.only_black, p.line_art))));
        Revision::of(&(self.id, generation, request.side, region, self.rotation, print, palette))
    }

    /// The job making `page` at `request`; `print` is `Some(grayscale)` for a print preview.
    fn render_page(&self, page: usize, request: &ThumbRequest, print: Option<bool>) -> ThumbRender {
        let reports = self.reports.clone();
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
        let (bytes, rotation) = (self.bytes.clone(), self.rotation);
        // Installed faces draw on screen only: a print preview must match the printout.
        let config = if print.is_some() { self.config.clone() } else { self.config.clone().on_screen() };
        let tag = if print.is_some() { PRINT_TAG } else { 0 };
        let whole_page = tile.is_none();
        let dark = self.dark && print.is_none();
        ThumbRender::Later(Box::new(move |cancel| {
            if cancel.is_cancelled() {
                return Err(LoadFailure::Missing);
            }
            let mut renderer = PageRenderer::new(bytes, config);
            let out = renderer.render(RenderRequest { page, kind: RequestKind::Pixels, tile, scale, tag, preview: false });
            if cancel.is_cancelled() {
                return Err(LoadFailure::Missing);
            }
            if let Some(reports) = &reports {
                if out.warnings.contains(&RenderWarning::ContentTruncated) {
                    reports.cut(page);
                }
                // Every other warning is named too (#4340): a colour painted in a fallback colour,
                // a malformed indexed image, or a Type 3 font whose spacing came from its procedures.
                // The whole-page raster speaks for the page; a tile's warnings are not the page's.
                if whole_page {
                    for warning in out.warnings.iter().copied().filter(|w| *w != RenderWarning::ContentTruncated) {
                        reports.warn(page, warning);
                    }
                }
            }
            if let Some(error) = out.error {
                log::warn!("page {}: {error}", page + 1);
                if let Some(reports) = &reports {
                    reports.error(page, error.clone());
                }
                return Err(LoadFailure::Message(error));
            }
            let size = [out.width as usize, out.height as usize];
            if size[0] == 0 || size[1] == 0 {
                return Err(LoadFailure::Unreadable);
            }
            let mut image = texture_image(size, out.rgba);
            if dark {
                darken_paper(&mut image);
            }
            let image = turned(image, rotation);
            Ok(LoadedPicture::Image(if print == Some(true) { grayscale(image) } else { image }))
        }))
    }
}

/// Invert the neutral component of the composited page, then reduce chroma
/// most for bright hues so white ink stays legible on scanned highlights.
fn darken_paper(image: &mut ColorImage) {
    for pixel in &mut image.pixels {
        let [r, g, b, a] = pixel.to_array();
        let min = r.min(g).min(b);
        let max = r.max(g).max(b);
        let base = a.saturating_sub(max);
        if min == max {
            *pixel = Color32::from_rgba_premultiplied(base, base, base, a);
            continue;
        }

        // Rec. 709 luma weights scaled by 256. Normalizing by the channel range
        // makes the factor independent of alpha. Reduce chroma by up to two
        // thirds, scaling every channel equally about the new base to keep hue.
        let luma = 54 * u32::from(r - min) + 183 * u32::from(g - min) + 19 * u32::from(b - min);
        let scale = 256 - 2 * luma / (3 * u32::from(max - min));
        let shift = |c| base + ((u32::from(c - min) * scale + 128) >> 8) as u8;
        *pixel = Color32::from_rgba_premultiplied(shift(r), shift(g), shift(b), a);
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
    fn dark_pages_recolour_scanned_ink_and_paper_but_leave_print_unchanged() {
        use craft::theme::{Rgba, contrast_ratio};
        use craft_image_codecs::{ChannelLayout, EncodeOptions, Format, Image, encode};

        // A scan with black ink, yellow highlighter and white paper: unlike PDF text it has no
        // solid paint for the renderer's manual reading palette to replace.
        let mut pixels = vec![[255; 3]; 32 * 32];
        pixels[..32 * 8].fill([0; 3]);
        pixels[32 * 8..32 * 16].fill([255, 255, 0]);
        let scan = Image::from_u8(32, 32, ChannelLayout::Rgb, pixels.into_flattened()).unwrap();
        let png = encode(&scan, Format::Png, &EncodeOptions::default()).unwrap();
        let mut session = Session::new();
        let pdf = session.create_from_images(&[("scan.png".into(), png)]).unwrap();
        let id = session.open_new("scan.pdf", pdf).unwrap();
        let export = || pdfcraft_engine::export::Exporter::new(session.get(id).unwrap()).png(0, 72.0).unwrap();
        let original_png = export();
        let request = ThumbRequest::for_cell(64.0, 1.0);
        let print = PrintPage { doc: id, page: 0, grayscale: false };
        let light = DocPages::new(&session, id);
        let dark = DocPages::new(&session, id).dark_mode(true);
        assert_ne!(light.revision(&0, &request), dark.revision(&0, &request));
        assert_eq!(light.revision(&print, &request), dark.revision(&print, &request));
        let render = |job| {
            let ThumbRender::Later(run) = job else { panic!("expected a page job") };
            let Ok(LoadedPicture::Image(image)) = run(&craft::host::queue::Cancel::new()) else { panic!("expected an image") };
            image
        };
        let original = render(light.render(&0, &request));
        let reading = render(dark.render(&0, &request));
        let preview = render(dark.render(&print, &request));
        assert_eq!(original.pixels, preview.pixels);
        assert_eq!(export(), original_png, "screen colours must not change an exported scan");
        let ink = original.pixels.iter().position(|&c| c == Color32::BLACK).expect("black ink in the scan");
        let paper = original.pixels.iter().position(|&c| c == Color32::WHITE).expect("white paper in the scan");
        assert_eq!(reading.pixels[ink], Color32::WHITE);
        assert_eq!(reading.pixels[paper], Color32::BLACK);
        assert_eq!(reading.pixels[paper], dark.paper());
        assert_eq!(session.reading_colors(id), Some(pdfcraft_render::ReadingColors::default()));
        let yellow = original.pixels.iter().position(|&c| c == Color32::YELLOW).expect("yellow highlight in the scan");
        let highlight = reading.pixels[yellow];
        assert_eq!(highlight.r(), highlight.g());
        assert!(highlight.g() > highlight.b(), "the highlight retains its yellow hue");
        let contrast = contrast_ratio(Rgba::from(reading.pixels[ink]), Rgba::from(highlight));
        assert!(contrast >= 4.5, "white ink on {highlight:?} has contrast {contrast}");
    }

    #[test]
    fn dark_pages_keep_white_ink_legible_on_bright_scan_colours() {
        use craft::theme::{Rgba, contrast_ratio};

        let colours = vec![Color32::from_rgb(255, 176, 0), Color32::GREEN, Color32::from_rgb(0, 255, 255), Color32::from_rgb(240, 240, 64)];
        let mut image = ColorImage::new([colours.len(), 1], colours);
        darken_paper(&mut image);
        for &background in &image.pixels {
            assert!(contrast_ratio(Rgba::from(Color32::WHITE), Rgba::from(background)) >= 4.5, "{background:?}");
        }
        let orange = image.pixels[0];
        assert!(orange.r() > orange.g() && orange.g() > orange.b(), "the orange highlight keeps its hue");
    }

    #[test]
    fn dark_pages_keep_translucent_highlights_premultiplied() {
        let mut image = ColorImage::new([3, 1], vec![Color32::TRANSPARENT, Color32::from_rgba_premultiplied(128, 128, 0, 128), Color32::YELLOW]);
        darken_paper(&mut image);
        assert_eq!(image.pixels[0], Color32::TRANSPARENT);
        let half = image.pixels[1];
        assert_eq!(half.a(), 128);
        assert!(half.r() <= half.a() && half.r() == half.g() && half.g() > half.b());
        assert!((u16::from(half.r()) * 2).abs_diff(u16::from(image.pixels[2].r())) <= 1);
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
