//! Edit text & images outlines the pictures of the page (#12047).

use egui::Rect;
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;

/// A 300 × 300 pt page with one picture.
const PDF: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Im 5 0 R >> >> >> endobj
4 0 obj << /Length 30 >>
stream
q 80 0 0 50 20 220 cm /Im Do Q
endstream
endobj
5 0 obj << /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>
stream
A
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF";

/// Whether a line is drawn round `b` and close to it, in the part its clip lets show.
fn outlined(h: &Harness<'static, PdfCraftApp>, b: Rect) -> bool {
    h.output().shapes.iter().filter(|s| matches!(s.shape, egui::Shape::Path(_))).any(|s| {
        let drawn = s.shape.visual_bounding_rect().intersect(s.clip_rect);
        b.expand(6.0).contains_rect(drawn) && drawn.contains_rect(b.shrink(2.0))
    })
}

#[test]
fn edit_text_and_images_outlines_the_pictures() {
    let mut h: Harness<'static, PdfCraftApp> = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.open_bytes(&egui::Context::default(), "picture.pdf", None, PDF.to_vec()).expect("opens");
        app
    });
    h.run_steps(4);
    let page = h.state().views[0].page_screen_rect(0).expect("on screen");
    let at = |x: f32, y: f32| egui::pos2(page.left() + x * page.width() / 300.0, page.bottom() - y * page.height() / 300.0);
    let picture = Rect::from_min_max(at(20.0, 270.0), at(100.0, 220.0));
    assert!(!outlined(&h, picture), "no outline while reading");

    assert!(crate::support::AppHarness::execute(&mut h, "edit.edit_text"));
    // The pointer is away from the picture, then on it.
    for pointer in [at(200.0, 245.0), picture.center()] {
        h.hover_at(pointer);
        h.run_steps(3);
        assert!(outlined(&h, picture), "the pointer at {pointer:?}");
    }
}
