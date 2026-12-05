//! Contributor-original synthetic pages: pre-treated pages (heavy vector content rewritten into
//! a checked, faster copy, and region copies for deep zoom) draw every pixel the original draws.
//!
//! Each sheet is drawn the way CAD exporters write drawings: thousands of short strokes, each in
//! a `q cm … Q` block of its own, with colour and width changes between them, plus fills, a
//! clipped group, curves and text. The same requests are drawn with pre-treatment off and, once
//! the copies are built, from them, on pages turned every way and with a crop box.

use std::sync::Arc;
use std::time::Duration;

use pdfcraft_render::{PageRenderer, Pretreatment, RenderConfig, RenderRequest, RenderedPage, RequestKind, Tile};

const WAIT: Duration = Duration::from_secs(120);

/// A deterministic sheet: strokes on a pseudo-random walk, in runs of a colour and a width.
fn sheet(units: usize) -> String {
    let mut s = String::from("0.5 w 1 J ");
    let mut state: u32 = 12_345;
    let mut next = |m: u32| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 8) % m
    };
    let (mut x, mut y) = (2500i64, 1750i64);
    for i in 0..units {
        if i % 37 == 0 {
            s.push_str(&format!(
                "{:.3} {:.3} {:.3} RG ",
                f64::from(next(1000)) / 1000.0,
                f64::from(next(1000)) / 1000.0,
                f64::from(next(1000)) / 1000.0
            ));
        }
        if i % 211 == 0 {
            s.push_str(&format!("{} w ", 0.25 + f64::from(next(8)) / 4.0));
        }
        let (nx, ny) = ((x + i64::from(next(41)) - 20).clamp(10, 4990), (y + i64::from(next(41)) - 20).clamp(10, 3490));
        s.push_str(&format!("q 0.12 0 0 0.12 0 0 cm {x} {y} m {nx} {ny} l S Q\n"));
        (x, y) = (nx, ny);
        if i % 997 == 0 {
            // A fill, a curve and a group with a clip between the strokes.
            let (fx, fy) = (next(560), next(380));
            s.push_str(&format!("0.2 0.4 0.8 rg {fx} {fy} 12 8 re f "));
            s.push_str(&format!(
                "q {fx} {fy} 40 30 re W n 0 0 1 RG {fx} {fy} m {} {} {} {} {} {} c S Q\n",
                fx + 30,
                fy + 40,
                fx + 10,
                fy - 20,
                fx + 40,
                fy + 30
            ));
        }
    }
    s.push_str("BT /F1 9 Tf 20 20 Td (SHEET A-101 REV 3) Tj ET BT /F1 6 Tf 300 210 Td (DETAIL) Tj ET");
    s
}

/// A one-page file holding `content`, its page turned by `rotate` and cropped to `crop`.
fn pdf(content: &str, rotate: u32, crop: Option<[u32; 4]>) -> Arc<Vec<u8>> {
    let crop = crop.map_or(String::new(), |[a, b, c, d]| format!("/CropBox [{a} {b} {c} {d}] "));
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 420] {crop}/Rotate {rotate} /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> /Contents 4 0 R >>"
        )
        .into_bytes(),
        {
            let mut s = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
            s.extend_from_slice(content.as_bytes());
            s.extend_from_slice(b"\nendstream");
            s
        },
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    Arc::new(out)
}

fn request(scale: f32, tile: Option<Tile>) -> RenderRequest {
    RenderRequest { page: 0, kind: RequestKind::Pixels, tile, scale, tag: 0, preview: false }
}

/// The whole page, then tiles at growing zoom across the page (from its corner to past its
/// middle), as a viewer asks for them.
fn requests() -> Vec<RenderRequest> {
    let mut out = vec![request(1.0, None)];
    for scale in [1.5f32, 4.0, 16.0, 60.0] {
        for (fx, fy) in [(0.1f32, 0.1f32), (0.5, 0.45), (0.8, 0.7)] {
            let (x, y) = ((fx * 600.0 * scale) as u32, (fy * 600.0 * scale) as u32);
            out.push(request(scale, Some(Tile { x: x.saturating_sub(128), y: y.saturating_sub(128), w: 256, h: 256 })));
        }
    }
    out
}

fn draw(renderer: &mut PageRenderer, req: RenderRequest) -> RenderedPage {
    let out = renderer.render(req);
    assert!(out.error.is_none(), "{req:?}: {:?}", out.error);
    out
}

#[test]
fn pretreated_pages_and_regions_draw_what_the_page_draws() {
    let content = sheet(6000);
    for (rotate, crop) in [(0, None), (90, None), (180, Some([40, 30, 520, 400])), (270, Some([0, 50, 600, 380]))] {
        let bytes = pdf(&content, rotate, crop);
        let mut original = PageRenderer::new(bytes.clone(), RenderConfig { pretreatment: Pretreatment::off(), ..RenderConfig::default() });
        let config = RenderConfig { pretreatment: Pretreatment::eager(), ..RenderConfig::default() };
        let mut pretreated = PageRenderer::new(bytes, config.clone());
        let reqs = requests();
        let want: Vec<RenderedPage> = reqs.iter().map(|r| draw(&mut original, *r)).collect();
        // The first render starts the page's copy; tiles drawn from it ask for their regions; a
        // second round draws from the regions.
        for _ in 0..2 {
            for (req, want) in reqs.iter().zip(&want) {
                let got = draw(&mut pretreated, *req);
                assert!(
                    (got.width, got.height) == (want.width, want.height) && got.rgba[..] == want.rgba[..],
                    "rotate {rotate} crop {crop:?}: {req:?} draws differently from the page"
                );
                assert!(config.pretreatment.wait_idle(WAIT), "the pre-treatment never finished");
            }
        }
        let stats = config.pretreatment.stats();
        assert_eq!((stats.pages_ready, stats.pages_failed), (1, 0), "rotate {rotate} crop {crop:?}: {stats:?}");
        assert!(stats.regions > 0 && stats.served_region > 0 && stats.served_page > 0, "rotate {rotate} crop {crop:?}: {stats:?}");
    }
}

#[test]
fn a_page_with_nothing_to_rewrite_stays_with_the_original() {
    // Little content and no stroke units: nothing to gain, so no copy.
    let bytes = pdf("BT /F1 12 Tf 72 300 Td (PLAIN) Tj ET 0 0 1 rg 10 10 50 50 re f", 0, None);
    let config = RenderConfig { pretreatment: Pretreatment::eager(), ..RenderConfig::default() };
    let mut renderer = PageRenderer::new(bytes, config.clone());
    let first = draw(&mut renderer, request(1.0, None));
    assert!(config.pretreatment.wait_idle(WAIT));
    let second = draw(&mut renderer, request(1.0, None));
    assert!(first.rgba[..] == second.rgba[..]);
    let stats = config.pretreatment.stats();
    assert_eq!((stats.pages_ready, stats.pages_failed, stats.served_page), (0, 1, 0), "{stats:?}");
}

#[test]
fn off_never_pretreats() {
    let config = RenderConfig { pretreatment: Pretreatment::off(), ..RenderConfig::default() };
    let mut renderer = PageRenderer::new(pdf(&sheet(200), 0, None), config.clone());
    draw(&mut renderer, request(1.0, None));
    assert!(config.pretreatment.wait_idle(WAIT));
    assert_eq!(config.pretreatment.stats(), pdfcraft_render::PretreatStats::default());
}
