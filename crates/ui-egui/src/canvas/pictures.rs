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
            rotation: 0,
            revisions: None,
            reports: None,
        }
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
        Revision::of(&(self.id, generation, request.side, region, self.rotation, print))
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
        let tile = region.map(|r| detail_tile((pw, ph), r, scale, print.is_none()));
        let (bytes, rotation) = (self.bytes.clone(), self.rotation);
        // Installed faces draw on screen only: a print preview must match the printout.
        let mut config = if print.is_some() { self.config.clone() } else { self.config.clone().on_screen() };
        config.fill_edges = print.is_none();
        let tag = if print.is_some() { PRINT_TAG } else { 0 };
        let whole_page = tile.is_none();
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

/// The tile holding `region` (fractions of the unturned page) of a `pw` × `ph` point page at `scale`.
/// A screen tile stops before a row or column the page only partly covers: the rest of that pixel is
/// the white background, which shows as a light line along a dark page.
fn detail_tile((pw, ph): (f64, f64), region: Rect, scale: f32, screen: bool) -> Tile {
    let scale = f64::from(scale);
    let span = |page: f64, from: f32, to: f32| {
        let start = (f64::from(from) * page * scale).floor().max(0.0);
        let mut length = (f64::from(to - from) * page * scale).ceil();
        if screen {
            // The tolerance keeps float noise from dropping a whole row or column.
            length = length.min((page * scale + 0.01).floor() - start);
        }
        (start as u32, length.max(1.0) as u32)
    };
    let (x, w) = span(pw, region.min.x, region.max.x);
    let (y, h) = span(ph, region.min.y, region.max.y);
    Tile { x, y, w, h }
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

    /// A 1280×720 pt page covered by a black 1920×1080 image.
    fn black_page() -> Vec<u8> {
        let stream = |dict: &str, data: &[u8]| {
            let mut object = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
            object.extend_from_slice(data);
            object.extend_from_slice(b"\nendstream");
            object
        };
        let objects = [
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 1280 720] /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >>".to_vec(),
            stream("", b"q 1280 0 0 720 0 0 cm /Im Do Q"),
            stream("/Type /XObject /Subtype /Image /Width 1920 /Height 1080 /ColorSpace /DeviceGray /BitsPerComponent 8", &vec![0; 1920 * 1080]),
        ];
        let mut pdf = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            pdf.extend_from_slice(object);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref = pdf.len();
        pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        pdf
    }

    /// A detail tile at the page's far edge ends on a whole row and column of the page.
    #[test]
    fn a_screen_detail_tile_has_no_light_last_row() {
        let bytes = Arc::new(black_page());
        // The page's size on screen in device pixels (rounded per side as the view does), the part in view
        // [x0, y0, x1, y1] in those pixels, and the columns and rows the screen tile stops short of the print
        // tile. The first two pages cover their bottom row only partly, the last two their right column.
        for ((width, height), [x0, y0, x1, y1], short) in [
            ((5670_u32, 3189_u32), [1792.0_f32, 1792.0, 3840.0, 3189.0], (0, 1)),
            ((5665, 3186), [1792.0, 1792.0, 3840.0, 3186.0], (0, 1)),
            ((5669, 3189), [3840.0, 0.0, 5669.0, 2048.0], (1, 0)),
            ((5667, 3188), [3840.0, 0.0, 5667.0, 2048.0], (1, 0)),
        ] {
            let (w, h) = (width as f32, height as f32);
            let region = Rect::from_min_max(egui::pos2(x0 / w, y0 / h), egui::pos2(x1 / w, y1 / h));
            let part = f64::from(region.width()) * 1280.0;
            let scale = (2048.0 / part.max(f64::from(region.height()) * 720.0)) as f32;
            // The tile's size and the brightest red value in its last row or column.
            let edges = |screen: bool| {
                let tile = detail_tile((1280.0, 720.0), region, scale, screen);
                let mut renderer = PageRenderer::new(bytes.clone(), RenderConfig::default());
                let out = renderer.render(RenderRequest { page: 0, kind: RequestKind::Pixels, tile: Some(tile), scale, tag: 0, preview: false });
                assert!(out.error.is_none(), "{:?}", out.error);
                let row = out.width as usize * 4;
                let bottom = out.rgba.chunks_exact(row).next_back().into_iter().flat_map(|r| r.as_chunks::<4>().0);
                let right = out.rgba.chunks_exact(row).filter_map(|r| r.as_chunks::<4>().0.last());
                let brightest = bottom.chain(right).map(|p| p[0]).max();
                ((out.width, out.height), brightest.unwrap_or(u8::MAX))
            };
            let (rounded_up, screen) = (edges(false), edges(true));
            eprintln!("page {width}x{height}: (size, brightest) rounded up {rounded_up:?}, screen {screen:?}");
            let ((up_w, up_h), (w, h)) = (rounded_up.0, screen.0);
            assert_eq!((up_w - w, up_h - h), short, "page {width}x{height}: the screen tile drops the partial edge");
            assert!(screen.1 <= 5, "page {width}x{height}: light edge: {screen:?}");
        }
    }

    /// `render_page` leaves no partly covered far edge on screen and keeps it for a print preview, whole page
    /// and part alike.
    #[test]
    fn only_screen_pictures_drop_the_partial_edge() {
        let mut session = Session::new();
        let id = session.open_new("black.pdf", Arc::new(black_page())).expect("document");
        let pages = DocPages::new(&session, id);
        // The picture's size and whether its last row or column is light.
        let drawn = |request: &ThumbRequest, print: Option<bool>| {
            let ThumbRender::Later(job) = pages.render_page(0, request, print) else { panic!("a page renders as a job") };
            let Ok(LoadedPicture::Image(image)) = job(&Cancel::new()) else { panic!("the page is drawn") };
            let width = image.size[0];
            let bottom = image.pixels.chunks_exact(width).next_back().into_iter().flatten();
            let right = image.pixels.chunks_exact(width).filter_map(|r| r.last());
            (image.size, bottom.chain(right).any(|p| p.r() > 5))
        };
        let whole = ThumbRequest::exact(932.0, 1.0);
        assert_eq!(drawn(&whole, None), ([932, 525], false));
        assert_eq!(drawn(&whole, Some(false)), ([932, 525], true));
        let region = Rect::from_min_max(egui::pos2(1792.0 / 5670.0, 1792.0 / 3189.0), egui::pos2(3840.0 / 5670.0, 1.0));
        let part = ThumbRequest::exact(2048.0, 1.0).region(region);
        assert_eq!(drawn(&part, None), ([2049, 1397], false));
        assert_eq!(drawn(&part, Some(false)), ([2049, 1398], true));
    }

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
    use craft::host::queue::Cancel;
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
