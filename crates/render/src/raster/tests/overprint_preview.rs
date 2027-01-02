//! Overprint preview (`RenderConfig::overprint_preview`): a magenta square overprints a cyan page
//! under `/OP true /op true /OPM 1` (ISO 32000-2 §8.6.7, §11.7.4.5). Drawn the usual way the
//! magenta knocks the cyan out; ink by ink the two inks mix where they overlap.

use super::{RenderWarning, rgb_at};
use crate::{InkFallback, PRINT_TAG, PageRenderer, RenderConfig, RenderPool, RenderRequest, RenderedPage, RequestKind, Tile};
use std::sync::Arc;

/// The page is 200 × 200 pt; the magenta square covers 50..150 on both axes.
const SIDE: usize = 200;

const CONTENT: &str = "1 0 0 0 k 0 0 200 200 re f /GS1 gs 0 1 0 0 k 50 50 100 100 re f";

fn pdf() -> Arc<Vec<u8>> {
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{CONTENT}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        CONTENT.len()
    );
    Arc::new(pdf.into_bytes())
}

fn request(tag: u64, tile: Option<Tile>, scale: f32) -> RenderRequest {
    RenderRequest { page: 0, kind: RequestKind::Pixels, tile, scale, tag, preview: false }
}

fn render(config: RenderConfig, req: RenderRequest) -> RenderedPage {
    let page = PageRenderer::new(pdf(), config).render(req);
    assert!(page.error.is_none(), "{:?}", page.error);
    page
}

fn preview() -> RenderConfig {
    RenderConfig { overprint_preview: true, ..RenderConfig::default() }
}

/// The colour at (`x`, `y`) in page points from the bottom left, at 72 dpi.
fn at(page: &RenderedPage, x: usize, y: usize) -> [u8; 3] {
    rgb_at(&page.rgba, page.width as usize, x, SIDE - 1 - y)
}

/// Magenta knocked the cyan out: red stays high.
fn knocked_out(rgb: [u8; 3]) -> bool {
    rgb[0] > 150 && rgb[1] < 120
}

/// Cyan and magenta printed together: a blue, red and green both low.
fn mixed(rgb: [u8; 3]) -> bool {
    rgb[0] < 120 && rgb[1] < 120 && rgb[2] > 100
}

#[test]
fn overprinting_inks_mix_in_the_preview_and_knock_out_without_it() {
    let usual = render(RenderConfig::default(), request(0, None, 1.0));
    assert!(knocked_out(at(&usual, 100, 100)), "{:?}", at(&usual, 100, 100));
    let inks = render(preview(), request(0, None, 1.0));
    assert_eq!((inks.width, inks.height), (usual.width, usual.height));
    assert!(mixed(at(&inks, 100, 100)), "the overlap shows both inks: {:?}", at(&inks, 100, 100));
    assert!(inks.warnings.is_empty(), "{:?}", inks.warnings);
    // Only cyan outside the square, on both routes.
    let (a, b) = (at(&usual, 20, 20), at(&inks, 20, 20));
    assert!(a[0] < 100 && b[0] < 100 && a[1] > 120 && b[1] > 120, "{a:?} {b:?}");
}

#[test]
fn a_zoomed_tile_shows_the_same_mix_as_the_whole_page() {
    // At 4× the page is 800 px; this tile lies inside the square's overlap.
    let tile = Tile { x: 300, y: 300, w: 200, h: 200 };
    let page = render(preview(), request(0, Some(tile), 4.0));
    assert_eq!((page.width, page.height), (200, 200));
    assert!(mixed(rgb_at(&page.rgba, 200, 100, 100)), "{:?}", rgb_at(&page.rgba, 200, 100, 100));
    // A tile on the page's corner is cyan only.
    let corner = render(preview(), request(0, Some(Tile { x: 0, y: 0, w: 64, h: 64 }), 4.0));
    assert!(!mixed(rgb_at(&corner.rgba, 64, 10, 10)), "{:?}", rgb_at(&corner.rgba, 64, 10, 10));
}

#[test]
fn a_tile_past_the_page_edge_is_background_there() {
    // Columns and rows 200..219 lie past the 200 px page.
    let edge = Tile { x: 190, y: 190, w: 30, h: 30 };
    for config in [RenderConfig::default(), preview()] {
        let page = render(config, request(0, Some(edge), 1.0));
        assert_eq!(rgb_at(&page.rgba, 30, 25, 5), [255; 3], "past the right edge");
        assert_eq!(rgb_at(&page.rgba, 30, 5, 25), [255; 3], "past the bottom edge");
        let inside = rgb_at(&page.rgba, 30, 5, 5);
        assert!(inside[0] < 100 && inside[1] > 120, "the page's cyan: {inside:?}");
    }
    // At 1.0025× the page is 200.5 px wide: column 200 is partly on it and keeps the ink.
    let partial = render(preview(), request(0, Some(edge), 1.0025));
    let last = rgb_at(&partial.rgba, 30, 10, 5);
    assert!(last[0] < 200, "the partial last column is drawn: {last:?}");
    assert_eq!(rgb_at(&partial.rgba, 30, 11, 5), [255; 3]);
}

#[test]
fn a_page_that_rounds_past_the_pixel_budget_is_refused_as_the_usual_route_refuses_it() {
    // 8000.5 × 8000 pt at scale 1 rounds up to 8001 × 8000 px: 64,008,000 pixels, over the 64 million cap.
    let content = "1 0 0 0 k 0 0 100 100 re f";
    let big = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 8000.5 8000] /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    );
    let bytes = Arc::new(big.into_bytes());
    let mut messages = Vec::new();
    for config in [RenderConfig::default(), preview()] {
        let page = PageRenderer::new(bytes.clone(), config).render(request(0, None, 1.0));
        let error = page.error.unwrap_or_default();
        assert!(error.contains("pixel limit"), "{error:?}");
        messages.push(error);
    }
    assert_eq!(messages[0], messages[1], "both routes say the same");
}

#[test]
fn print_previews_are_drawn_the_usual_way() {
    let page = render(preview(), request(PRINT_TAG, None, 1.0));
    assert!(knocked_out(at(&page, 100, 100)), "{:?}", at(&page, 100, 100));
    assert!(page.warnings.is_empty(), "{:?}", page.warnings);
}

#[test]
fn view_settings_the_inks_cannot_follow_fall_back_and_say_so() {
    let config = RenderConfig { hide_comments: true, ..preview() };
    let page = render(config, request(0, None, 1.0));
    assert!(knocked_out(at(&page, 100, 100)), "{:?}", at(&page, 100, 100));
    assert_eq!(page.warnings, vec![RenderWarning::OverprintPreviewOff(InkFallback::ViewSettings)]);
}

#[test]
fn an_explicit_jbig2_allowance_the_inks_cannot_follow_falls_back_and_says_so() {
    for work in [0, 1 << 20] {
        let page = render(RenderConfig { jbig2_work: Some(work), ..preview() }, request(0, None, 1.0));
        assert!(knocked_out(at(&page, 100, 100)), "{work}: {:?}", at(&page, 100, 100));
        assert_eq!(page.warnings, vec![RenderWarning::OverprintPreviewOff(InkFallback::ViewSettings)], "{work}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_pool_draws_the_preview_too() {
    let pool = RenderPool::new(pdf(), 1, preview());
    pool.set_queue(vec![request(0, None, 1.0)]);
    let page = super::receive_before_deadline(&pool);
    assert!(page.error.is_none(), "{:?}", page.error);
    assert!(mixed(at(&page, 100, 100)), "{:?}", at(&page, 100, 100));
}

/// A page that paints `n` distinct spot inks, one 4 pt column each.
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

fn spot_inks_page(n: usize) -> RenderedPage {
    let page = PageRenderer::new(spot_inks_pdf(n), preview()).render(request(0, None, 1.0));
    assert!(page.error.is_none(), "{:?}", page.error);
    page
}

#[test]
fn a_page_with_more_spot_inks_than_are_separated_is_drawn_the_usual_way_and_says_so() {
    let page = spot_inks_page(33);
    assert_eq!(page.warnings, vec![RenderWarning::OverprintPreviewOff(InkFallback::TooManyInks)]);
}

#[test]
fn a_page_within_the_spot_ink_limit_keeps_the_preview() {
    let page = spot_inks_page(32);
    assert!(page.warnings.is_empty(), "{:?}", page.warnings);
}

#[test]
fn renderers_sharing_the_pools_memory_separate_a_zoomed_page_once() {
    let bytes = pdf();
    let pool = RenderPool::new(bytes.clone(), 1, preview());
    let memo = pool.ink_memo();
    // Two tiles of one zoom over the overlap, each from a renderer of its own, as a view draws them.
    for x in [300, 400] {
        let tile = Tile { x, y: 300, w: 100, h: 100 };
        let page = PageRenderer::new(bytes.clone(), preview()).share_inks(&memo).render(request(0, Some(tile), 4.0));
        assert!(page.error.is_none() && page.warnings.is_empty(), "{:?} {:?}", page.error, page.warnings);
        assert!(mixed(rgb_at(&page.rgba, 100, 50, 50)), "{:?}", rgb_at(&page.rgba, 100, 50, 50));
    }
    assert_eq!(memo.memo.kept(), 1, "both tiles came from the composite the pool keeps");
}

#[test]
fn a_renderer_for_other_bytes_keeps_its_own_memory() {
    let pool = RenderPool::new(pdf(), 1, preview());
    let memo = pool.ink_memo();
    let page = PageRenderer::new(pdf(), preview()).share_inks(&memo).render(request(0, None, 1.0));
    assert!(mixed(at(&page, 100, 100)), "{:?}", at(&page, 100, 100));
    assert_eq!(memo.memo.kept(), 0, "another document's composite would be shown for this one");
}

#[test]
fn an_ink_that_overlaps_nothing_keeps_its_usual_colour() {
    let usual = render(RenderConfig::default(), request(0, None, 1.0));
    let inks = render(preview(), request(0, None, 1.0));
    for (x, y) in [(20, 20), (180, 30), (100, 180)] {
        assert_eq!(at(&inks, x, y), at(&usual, x, y), "plain cyan at ({x}, {y})");
    }
}

#[test]
fn dropping_the_pool_lets_go_of_its_composites() {
    let bytes = pdf();
    let pool = RenderPool::new(bytes.clone(), 1, preview());
    let memo = pool.ink_memo();
    let page = PageRenderer::new(bytes.clone(), preview()).share_inks(&memo).render(request(0, None, 1.0));
    assert!(page.warnings.is_empty(), "{:?}", page.warnings);
    assert_eq!(memo.memo.kept(), 1);
    drop(pool);
    assert_eq!(memo.memo.kept(), 0, "a closed document's composites are freed though a renderer still holds its memo");
    let late = PageRenderer::new(bytes, preview()).share_inks(&memo).render(request(0, None, 1.0));
    assert!(late.warnings.contains(&RenderWarning::OverprintPreviewOff(InkFallback::Busy)), "{:?}", late.warnings);
    assert_eq!(memo.memo.kept(), 0, "and a render after it separates nothing into it");
}

#[test]
fn a_cancelled_render_stops_waiting_for_its_inks() {
    let page = PageRenderer::new(pdf(), preview()).render_cancellable(request(0, None, 1.0), &|| true);
    assert!(page.error.as_deref().is_some_and(|e| e.contains("cancelled")), "{:?}", page.error);
}

/// The overprint page with `a` shown at its bottom left in a Type 3 font without `/Widths`: a
/// benign condition the interpreter reports ([`RenderWarning::Type3WidthsMissing`]).
fn type3_pdf() -> Arc<Vec<u8>> {
    let content = format!("{CONTENT} 0 0 0 1 k BT /F1 20 Tf 5 5 Td (a) Tj ET");
    let glyph = "500 0 0 0 400 400 d1 0 0 400 400 re f";
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> \
         /Font << /F1 5 0 R >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
         /CharProcs << /a 6 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> >> endobj\n\
         6 0 obj << /Length {} >> stream\n{glyph}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len(),
        glyph.len()
    );
    Arc::new(pdf.into_bytes())
}

#[test]
fn a_page_drawn_ink_by_ink_reports_the_interpreters_warnings_as_the_usual_raster_does() {
    let bytes = type3_pdf();
    let usual = PageRenderer::new(bytes.clone(), RenderConfig::default()).render(request(0, None, 1.0));
    assert_eq!(usual.warnings, [RenderWarning::Type3WidthsMissing]);
    let page = PageRenderer::new(bytes.clone(), preview()).render(request(0, None, 1.0));
    assert!(page.error.is_none(), "{:?}", page.error);
    assert!(mixed(at(&page, 100, 100)), "drawn ink by ink: {:?}", at(&page, 100, 100));
    assert_eq!(page.warnings, [RenderWarning::Type3WidthsMissing]);
    // A tile drawn from the same composite says so too, though the glyph is off the tile.
    let tile = PageRenderer::new(bytes, preview()).render(request(0, Some(Tile { x: 300, y: 300, w: 200, h: 200 }), 4.0));
    assert!(mixed(rgb_at(&tile.rgba, 200, 100, 100)), "{:?}", rgb_at(&tile.rgba, 200, 100, 100));
    assert_eq!(tile.warnings, [RenderWarning::Type3WidthsMissing]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_pool_reports_a_drawn_previews_warnings_too() {
    let pool = RenderPool::new(type3_pdf(), 1, preview());
    pool.set_queue(vec![request(0, None, 1.0)]);
    let page = super::receive_before_deadline(&pool);
    assert!(page.error.is_none(), "{:?}", page.error);
    assert!(mixed(at(&page, 100, 100)), "{:?}", at(&page, 100, 100));
    assert_eq!(page.warnings, [RenderWarning::Type3WidthsMissing]);
}

#[test]
fn tiles_at_two_zooms_past_the_plate_cap_come_from_one_composite() {
    let bytes = pdf();
    let pool = RenderPool::new(bytes.clone(), 1, preview());
    let memo = pool.ink_memo();
    // The 200 pt page separates at 10 px per point at most; both zooms are past that, over the overlap.
    for (scale, x) in [(12.0, 1150), (16.0, 1550)] {
        let tile = Tile { x, y: x, w: 100, h: 100 };
        let page = PageRenderer::new(bytes.clone(), preview()).share_inks(&memo).render(request(0, Some(tile), scale));
        assert!(page.error.is_none(), "{:?}", page.error);
        assert!(mixed(rgb_at(&page.rgba, 100, 50, 50)), "{:?}", rgb_at(&page.rgba, 100, 50, 50));
    }
    assert_eq!(memo.memo.kept(), 1, "the second zoom reused the first one's plates");
}

#[test]
fn a_panic_while_looking_up_the_page_falls_back_to_the_usual_raster() {
    let calls = std::cell::Cell::new(0);
    let cancelled = || {
        calls.set(calls.get() + 1);
        assert!(calls.get() > 1, "injected panic in the ink route");
        false
    };
    let page = PageRenderer::new(pdf(), preview()).render_cancellable(request(0, None, 1.0), &cancelled);
    assert!(page.error.is_none(), "{:?}", page.error);
    assert!(page.warnings.contains(&RenderWarning::OverprintPreviewOff(InkFallback::Failed)), "{:?}", page.warnings);
    assert!(knocked_out(at(&page, 100, 100)), "drawn the usual way");
}
