//! Tiles at the viewer's greatest zoom, 64000 %, and the unchanged tiles at 6400 % and below.

use super::*;

/// Device pixels per point at `zoom` (1.0 is 100 %) and an interface scale of 1.
fn scale_at(zoom: f32) -> f32 {
    zoom * 96.0 / 72.0
}

/// A 612 × 792 page with a black square one point on a side at (300, 400), and a thin line across it.
fn page() -> Arc<Vec<u8>> {
    let content = "0 g 300 400 1 1 re f 0.05 w 290 400.5 m 310 400.5 l S";
    allocation_budget_page(612.0, 792.0, content)
}

/// A tile `size` pixels square whose top-left is `(x, y)` device pixels at `scale`.
fn tile(scale: f32, x: u32, y: u32, size: u32) -> RenderedPage {
    let mut renderer = PageRenderer::new(page(), RenderConfig::default());
    renderer.render(RenderRequest { page: 0, scale, tile: Some(Tile { x, y, w: size, h: size }), ..Default::default() })
}

/// FNV-1a over `bytes`: a stable short stand-in for a picture in an assertion.
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[test]
fn a_tile_at_64000_percent_shows_the_page_there() {
    let scale = scale_at(640.0);
    // The square spans x 300..301 pt; 100 pixels in from its left edge, 100 down from its top edge.
    let x = (300.0 * scale) as u32 + 100;
    let y = ((792.0 - 401.0) * scale) as u32 + 100;
    let out = tile(scale, x, y, 64);
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!((out.width, out.height), (64, 64));
    assert!(out.rgba.chunks_exact(4).all(|p| p[..3] == [0, 0, 0]), "inside the square the tile is black, not blank");
    let beside = tile(scale, x + 2 * scale as u32, y, 64);
    assert!(beside.rgba.chunks_exact(4).all(|p| p[..3] == [255, 255, 255]), "past the square it is white");
}

#[test]
fn the_greatest_tile_scale_reaches_the_greatest_zoom_with_room_for_a_dense_screen() {
    assert!(MAX_TILE_SCALE >= scale_at(640.0) * 4.0, "64000 % at an interface scale of 4");
}

#[test]
fn a_tile_at_6400_percent_and_below_is_unchanged() {
    // Digests of the tiles at these zooms; a change to the drawing at 6400 % or below changes them.
    let at = |zoom: f32, x: u32, y: u32| digest(&tile(scale_at(zoom), x, y, 96).rgba);
    let blank = digest(&[255; 96 * 96 * 4]);
    assert_ne!(PINNED_6400, blank, "the pinned tiles show the drawing");
    assert_ne!(PINNED_100, blank, "the pinned tiles show the drawing");
    assert_eq!(at(64.0, 25_600 - 40, 33_400 - 40), PINNED_6400);
    assert_eq!(at(1.0, 400 - 40, 520 - 40), PINNED_100);
}

const PINNED_6400: u64 = 17_480_631_678_753_217_573;
const PINNED_100: u64 = 3_947_244_955_373_245_789;
