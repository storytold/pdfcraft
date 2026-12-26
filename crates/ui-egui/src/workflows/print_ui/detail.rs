// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Match printer resolution: the printer's resolution read off the UI thread, and the part of the sheet in the preview
//! window's view drawn finer, page by page, for the window to show over its preview.

use std::collections::HashMap;
use std::sync::Arc;

use craft::host::queue::{JobQueue, Priority, QueueOptions};
use craft::host::{Jobs, Wake};
use craft::print::resolution::{DeviceResolution, JobResolution, job_resolution, printer_resolution};
use craft::print::ui::{DetailAsk, DetailPicture, DetailRequest, HostedPrint, SheetPage};
use egui::{ColorImage, Pos2, Rect, TextureHandle, TextureOptions, pos2};
use pdfcraft_engine::DocId;
use pdfcraft_engine::print::Sheet;
use pdfcraft_render::Tile;

use crate::PdfCraftApp;
use crate::canvas::pictures::DocPages;

/// The finest a finer preview is drawn at, whatever the printer: past it the part in view costs more than it shows.
pub(crate) const DETAIL_CAP_DPI: u32 = 1200;
/// The largest side of one page's piece, in pixels; the window asks for no more than this over the whole part.
const MOST_SIDE: u32 = 4096;

/// Where a printer's resolution comes from: the spooler's default print ticket or CUPS option unless a test stands in.
/// Called off the UI thread.
pub type ResolutionSource = Arc<dyn Fn(&str) -> Option<DeviceResolution> + Send + Sync>;

/// One page's part of a finer drawing: the tile drawn and where its corners stand on the paper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PiecePlan {
    page: usize,
    /// Pixels per page point.
    scale: f32,
    tile: Tile,
    /// Top-left, top-right, bottom-right, bottom-left, in paper points from the paper's top-left corner.
    corners: [Pos2; 4],
}

/// The resolutions read and the finer drawing under way.
pub(crate) struct DetailTasks {
    reads: JobQueue<String, Option<DeviceResolution>>,
    known: HashMap<String, Option<DeviceResolution>>,
    drawings: JobQueue<u64, Vec<(ColorImage, [Pos2; 4])>>,
    /// The drawing under way: its ticket and what it was asked for.
    drawing: Option<(u64, DetailRequest)>,
    next: u64,
    /// The pictures the window shows, kept loaded while it shows them.
    shown: Vec<TextureHandle>,
}

impl DetailTasks {
    pub(crate) fn new(jobs: Arc<dyn Jobs>, wake: Wake) -> Self {
        let options = |name| QueueOptions { name, ..QueueOptions::default() };
        DetailTasks {
            reads: JobQueue::new(jobs.clone(), wake.clone(), options("print-resolution")),
            known: HashMap::new(),
            drawings: JobQueue::new(jobs, wake, options("print-detail")),
            drawing: None,
            next: 0,
            shown: Vec::new(),
        }
    }

    /// Drops the drawing under way; the pictures shown stay until a new one lands.
    fn cancel(&mut self) {
        self.drawings.reprioritize(|_, _| None);
        self.drawing = None;
    }

    /// Drops the drawing under way and the pictures shown.
    fn stop(&mut self) {
        self.cancel();
        self.shown.clear();
    }
}

impl PdfCraftApp {
    /// Hands the open Print dialog the printer's resolution and Match printer resolution, starts a drawing it asks
    /// for and gives it the finished one. With the dialog closed, drops whatever was drawn.
    pub(crate) fn poll_print_detail(&mut self, ctx: &egui::Context) {
        while let Some(done) = self.print_tasks.detail.reads.try_recv() {
            self.print_tasks.detail.known.insert(done.key, done.result);
        }
        if self.dialogs.get_mut::<HostedPrint>().is_none() {
            if self.print_tasks.detail.drawing.is_some() || !self.print_tasks.detail.shown.is_empty() {
                self.print_tasks.detail.stop();
            }
            return;
        }
        let printer = self.print_draft.printer.clone();
        let resolution = printer.as_ref().and_then(|name| self.printer_resolution(name));
        let matching = self.print_draft.match_printer;
        let Some(dialog) = self.dialogs.get_mut::<HostedPrint>() else { return };
        dialog.set_printer_resolution(resolution);
        dialog.set_match_printer(matching);
        let ask = dialog.take_detail_ask();
        let finished = self.take_finished_detail(ctx);
        let Some(dialog) = self.dialogs.get_mut::<HostedPrint>() else { return };
        if let Some(picture) = finished {
            dialog.set_detail(Some(picture));
        }
        match ask {
            Some(DetailAsk::Draw(request)) => self.draw_detail(request),
            Some(DetailAsk::Stop) => self.print_tasks.detail.stop(),
            _ => {}
        }
    }

    /// The resolution `printer` prints at, capped at [`DETAIL_CAP_DPI`]; starts reading it the first time.
    fn printer_resolution(&mut self, printer: &str) -> Option<JobResolution> {
        let tasks = &mut self.print_tasks.detail;
        if let Some(known) = tasks.known.get(printer) {
            return known.map(|device| job_resolution(device, DETAIL_CAP_DPI));
        }
        if !tasks.reads.contains(&printer.to_owned()) {
            let source = self.printer_resolution_source.clone();
            let name = printer.to_owned();
            tasks.reads.submit(name.clone(), Priority::VISIBLE, move |_| {
                pdfcraft_engine::guard(|| match &source {
                    Some(source) => source(&name),
                    None => printer_resolution(&name),
                })
                .ok()
                .flatten()
            });
        }
        None
    }

    /// Starts drawing `request` on the sheet the dialog shows, dropping any drawing still under way.
    fn draw_detail(&mut self, request: DetailRequest) {
        self.print_tasks.detail.cancel();
        let Some((_, id)) = self.active_ids() else { return };
        let Some(plans) = self.detail_plans(id, &request) else { return };
        let pages = DocPages::new(&self.session, id);
        let grey = self.print_draft.grayscale;
        let jobs: Vec<_> = plans.iter().map(|plan| (pages.print_tile(plan.page, plan.scale, plan.tile, grey), plan.corners)).collect();
        let tasks = &mut self.print_tasks.detail;
        let ticket = tasks.next;
        tasks.next = tasks.next.wrapping_add(1);
        tasks.drawing = Some((ticket, request));
        tasks.drawings.submit(ticket, Priority::VISIBLE, move |cancel| {
            let mut pieces = Vec::new();
            for (job, corners) in jobs {
                if cancel.is_cancelled() {
                    return Vec::new();
                }
                if let Ok(Some(image)) = pdfcraft_engine::guard(job) {
                    pieces.push((image, corners));
                }
            }
            pieces
        });
    }

    /// The pieces of the shown sheet in `request`'s part of the paper.
    fn detail_plans(&self, id: DocId, request: &DetailRequest) -> Option<Vec<PiecePlan>> {
        let (sizes, labels) = self.page_geometry(id)?;
        let settings = self.print_draft.settings(sizes.len(), &labels).ok()?;
        let sheets = pdfcraft_engine::print::layout(&sizes, &settings).ok()?;
        Some(plan(sheets.get(request.sheet)?, &sizes, request.region, request.scale))
    }

    /// The drawing that finished for the last ask, loaded as the window's pictures.
    fn take_finished_detail(&mut self, ctx: &egui::Context) -> Option<DetailPicture> {
        let tasks = &mut self.print_tasks.detail;
        let mut picture = None;
        while let Some(done) = tasks.drawings.try_recv() {
            let Some((ticket, request)) = tasks.drawing else { continue };
            if done.key != ticket {
                continue;
            }
            tasks.drawing = None;
            tasks.shown.clear();
            let mut pieces = Vec::new();
            for (at, (image, corners)) in done.result.into_iter().enumerate() {
                let texture = ctx.load_texture(format!("print-detail-{ticket}-{at}"), image, TextureOptions::LINEAR);
                pieces.push(SheetPage::new(corners, String::new()).picture(texture.id(), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0))));
                tasks.shown.push(texture);
            }
            picture = Some(DetailPicture::pages(&request, pieces));
        }
        picture
    }
}

/// For each page placed on `sheet` inside `region` (paper points from the paper's top-left): the part of the page in
/// view as a tile drawn at `scale` pixels per paper point, grown to whole pixels, and where that tile's corners stand
/// on the paper.
pub(super) fn plan(sheet: &Sheet, sizes: &[(f64, f64)], region: Rect, scale: f32) -> Vec<PiecePlan> {
    let height = sheet.size.1;
    let r = region;
    // The region's corners in sheet space, which runs up from the bottom-left corner.
    let region = [(r.min.x, r.min.y), (r.max.x, r.min.y), (r.max.x, r.max.y), (r.min.x, r.max.y)].map(|(x, y)| (f64::from(x), height - f64::from(y)));
    sheet.placed.iter().filter_map(|pl| piece(pl, sizes, region, f64::from(scale), height)).collect()
}

fn piece(pl: &pdfcraft_engine::print::Placement, sizes: &[(f64, f64)], region: [(f64, f64); 4], scale: f64, height: f64) -> Option<PiecePlan> {
    let &(dw, dh) = sizes.get(pl.page)?;
    let inverse = pl.matrix.invert()?;
    let corners = region.map(|(x, y)| inverse.apply(x, y));
    let [x0, y0, x1, y1] = pl.clip;
    let left = corners.iter().map(|c| c.0).fold(f64::INFINITY, f64::min).max(x0).max(0.0);
    let right = corners.iter().map(|c| c.0).fold(f64::NEG_INFINITY, f64::max).min(x1).min(dw);
    let bottom = corners.iter().map(|c| c.1).fold(f64::INFINITY, f64::min).max(y0).max(0.0);
    let top = corners.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max).min(y1).min(dh);
    // Pixels per page point: the sheet's per paper point times the page's scale on the sheet.
    let [a, b, ..] = pl.matrix.0;
    let s = scale * a.hypot(b);
    if !(right > left && top > bottom && s.is_finite() && s > 0.0) {
        return None;
    }
    // The tile runs down from the page's top, on the page's pixel grid at `s`.
    let (px0, px1) = ((left * s).floor(), (right * s).ceil());
    let (py0, py1) = (((dh - top) * s).floor(), ((dh - bottom) * s).ceil());
    let (w, h) = (px1 - px0, py1 - py0);
    let most = f64::from(MOST_SIDE);
    if !(w >= 1.0 && h >= 1.0 && w <= most && h <= most && px0 >= 0.0 && py0 >= 0.0) {
        return None;
    }
    // Each value is whole, non-negative and checked against the side cap above, so the casts are exact.
    let tile = Tile { x: px0 as u32, y: py0 as u32, w: w as u32, h: h as u32 };
    let (l, r, t, b) = (px0 / s, px1 / s, dh - py0 / s, dh - py1 / s);
    let corners = [(l, t), (r, t), (r, b), (l, b)].map(|(x, y)| {
        let (sx, sy) = pl.matrix.apply(x, y);
        pos2(sx as f32, (height - sy) as f32)
    });
    Some(PiecePlan { page: pl.page, scale: s as f32, tile, corners })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_engine::print::Placement;

    /// A sheet of `height` points with one page of `size` placed by `matrix`, clipped to the page.
    fn sheet(height: f64, size: (f64, f64), matrix: [f64; 6]) -> Sheet {
        let mut sheet = Sheet::default();
        sheet.size = (612.0, height);
        sheet.placed.push(Placement { page: 0, matrix: pdfcraft_content::Matrix(matrix), clip: [0.0, 0.0, size.0, size.1] });
        sheet
    }

    fn inside(outer: [Pos2; 4], inner: Rect) -> bool {
        let rect = Rect::from_points(&outer);
        rect.expand(0.01).contains_rect(inner)
    }

    #[test]
    fn a_piece_covers_the_region_on_the_page_it_shows() {
        // A letter page at half size, its bottom-left 100 points across and 50 up the sheet.
        let sheet = sheet(792.0, (612.0, 792.0), [0.5, 0.0, 0.0, 0.5, 100.0, 50.0]);
        let region = Rect::from_min_max(pos2(150.0, 500.0), pos2(250.0, 600.0));
        let pieces = plan(&sheet, &[(612.0, 792.0)], region, 4.0);
        let [piece] = pieces.as_slice() else { panic!("one piece: {pieces:?}") };
        assert!(inside(piece.corners, region), "the piece covers the region: {piece:?}");
        // The page is drawn at half size, so a page point takes half the sheet's pixels.
        assert!(piece.scale < 4.0, "{piece:?}");
        // The region is 100 sheet points, 200 page points, square: so is the tile, give or take a pixel.
        assert!(piece.tile.w.abs_diff(piece.tile.h) <= 1, "{piece:?}");
    }

    #[test]
    fn a_turned_page_maps_its_tile_back_onto_the_region() {
        // A page turned a quarter: page x runs up the sheet.
        let sheet = sheet(792.0, (400.0, 300.0), [0.0, 1.0, -1.0, 0.0, 400.0, 100.0]);
        let region = Rect::from_min_max(pos2(200.0, 400.0), pos2(300.0, 600.0));
        let pieces = plan(&sheet, &[(400.0, 300.0)], region, 2.0);
        let [piece] = pieces.as_slice() else { panic!("one piece: {pieces:?}") };
        assert!(inside(piece.corners, region), "{piece:?}");
        // A tall region on a turned page is a wide tile.
        assert!(piece.tile.w > piece.tile.h, "{piece:?}");
    }

    #[test]
    fn pages_out_of_view_and_huge_tiles_are_not_drawn() {
        let sheet = sheet(792.0, (612.0, 792.0), [0.5, 0.0, 0.0, 0.5, 0.0, 0.0]);
        // The page fills the sheet's lower-left quarter; the region is in the upper right.
        let away = Rect::from_min_max(pos2(400.0, 50.0), pos2(500.0, 150.0));
        assert!(plan(&sheet, &[(612.0, 792.0)], away, 4.0).is_empty());
        // The whole page at a scale past the side cap.
        let whole = Rect::from_min_max(pos2(0.0, 396.0), pos2(306.0, 792.0));
        assert!(plan(&sheet, &[(612.0, 792.0)], whole, 100.0).is_empty());
        // A page the sizes don't list, and a matrix that can't be undone.
        assert!(plan(&sheet, &[], whole, 1.0).is_empty());
        let flat = self::sheet(792.0, (612.0, 792.0), [0.0; 6]);
        assert!(plan(&flat, &[(612.0, 792.0)], whole, 1.0).is_empty());
    }
}
