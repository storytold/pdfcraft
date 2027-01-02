//! A black full-page image must reach the last row and column of an on-screen raster.

use std::sync::Arc;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

/// A `width`×`height` pt page covered by a black 1920×1080 image.
fn black_page(width: u32, height: u32) -> Vec<u8> {
    let content = format!("q {width} 0 0 {height} 0 0 cm /Im Do Q").into_bytes();
    let stream = |dict: &str, data: &[u8]| {
        let mut object = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        object.extend_from_slice(data);
        object.extend_from_slice(b"\nendstream");
        object
    };
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >>")
            .into_bytes(),
        stream("", &content),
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

/// The raster's size and the brightest red value in its last row or column, for a longest side of `side` px.
fn edges((width, height): (u32, u32), side: u32, fill_edges: bool) -> ((u32, u32), u8) {
    let config = RenderConfig { fill_edges, ..Default::default() };
    let mut renderer = PageRenderer::new(Arc::new(black_page(width, height)), config);
    let scale = (f64::from(side) / f64::from(width.max(height))) as f32;
    let page = renderer.render(RenderRequest { page: 0, kind: RequestKind::Pixels, tile: None, scale, tag: 0, preview: false });
    assert!(page.error.is_none(), "{:?}", page.error);
    let row = page.width as usize * 4;
    let bottom = page.rgba.chunks_exact(row).next_back().into_iter().flat_map(|r| r.as_chunks::<4>().0);
    let right = page.rgba.chunks_exact(row).filter_map(|r| r.as_chunks::<4>().0.last());
    let brightest = bottom.chain(right).map(|p| p[0]).max();
    ((page.width, page.height), brightest.unwrap_or(u8::MAX))
}

#[test]
fn a_screen_raster_has_no_light_last_row() {
    // On the 16:9 pages 1440 gives whole pixels both ways and the others leave the short side partial: the
    // last row of the landscape page, the last column of the portrait one. So do all of them on A4.
    for page in [(1280, 720), (720, 1280), (595, 842)] {
        let sides = [932, 1203, 1403, 1439, 1440, 1469];
        let results: Vec<_> = sides.iter().map(|&side| (side, edges(page, side, false), edges(page, side, true))).collect();
        for (side, before, after) in &results {
            eprintln!("page {page:?} side {side}: (size, brightest) unfilled {before:?}, filled {after:?}");
        }
        assert!(results.iter().any(|(_, before, _)| before.1 > 5), "precondition: page {page:?} has a light edge unfilled");
        for (side, (unfilled, _), (size, brightest)) in results {
            assert_eq!(size, unfilled, "page {page:?} side {side}: filling must not change the size");
            assert!(brightest <= 5, "page {page:?} side {side}: light edge after the fix: {brightest}");
        }
    }
    // A4 at 125% with page gaps off is placed 992 x 1403 px: a raster 991 px wide would be resampled.
    assert_eq!(edges((595, 842), 1403, true).0, (992, 1403));
}
