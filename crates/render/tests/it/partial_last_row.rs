//! A black full-page image must reach the last row of an on-screen raster.

use std::sync::Arc;

use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

/// A 1280×720 pt page covered by a black 1920×1080 image.
fn black_page() -> Vec<u8> {
    let content = b"q 1280 0 0 720 0 0 cm /Im Do Q".to_vec();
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

/// The raster's height and the brightest red value in its last row, for a longest side of `side` px.
fn last_row(side: u32, fill_edges: bool) -> (u32, u8) {
    let config = RenderConfig { fill_edges, ..Default::default() };
    let mut renderer = PageRenderer::new(Arc::new(black_page()), config);
    let scale = (f64::from(side) / 1280.0) as f32;
    let page = renderer.render(RenderRequest { page: 0, kind: RequestKind::Pixels, tile: None, scale, tag: 0, preview: false });
    assert!(page.error.is_none(), "{:?}", page.error);
    let row = page.width as usize * 4;
    let brightest = page.rgba.chunks_exact(row).last().and_then(|r| r.chunks_exact(4).map(|p| p[0]).max());
    (page.height, brightest.unwrap_or(u8::MAX))
}

#[test]
fn a_screen_raster_has_no_light_last_row() {
    // 1440 gives a whole-pixel height; the others do not.
    let sides = [932, 1203, 1403, 1439, 1440, 1469];
    let results: Vec<_> = sides.iter().map(|&side| (side, last_row(side, false), last_row(side, true))).collect();
    for (side, before, after) in &results {
        eprintln!("side {side}: (height, brightest) rounded up {before:?}, filled {after:?}");
    }
    for (side, _before, after) in results {
        assert!(after.1 <= 5, "side {side}: light last row after the fix: {after:?}");
    }
}
