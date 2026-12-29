//! The page view's scroll bar: a usable width, not a sliver the user must preempt (#9001).
//!
//! A 3-pixel floating sliver is a target the user must preempt; a scroll bar is interacted with
//! more than a button and should be a comparable, reachable size. The docked bar (18 pt) is
//! stable in every state — it does not grow when the pointer moves onto it — whereas the
//! floating bar's thumb grows from 2 pt to 6 pt on hover.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

/// The app over six 300×200 pt pages, shown continuously at 300 %: 3600 pt of content in a 900 pt
/// window, so the vertical scroll bar is always on screen (and 900 < 1400 keeps the horizontal one off).
fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "pages.pdf", None, crate::support::fixtures::pdf_pages(6)).unwrap();
            app.set_option(&egui::Context::default(), "continuous", "on").unwrap();
            app.set_option(&egui::Context::default(), "zoom", "300").unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    h.run_steps(5);
    h
}

/// The vertical scroll bar's track, from the access tree: the bar's clickable rect, whose width is
/// the bar's drawn width.
fn vertical_bar(h: &Harness<'static, PdfCraftApp>) -> egui::Rect {
    h.get_by_role_and_label(egui::accesskit::Role::ScrollBar, "Vertical scroll bar").rect()
}

#[test]
fn the_vertical_scroll_bar_is_a_usable_width() {
    let h = harness();
    let track = vertical_bar(&h);
    assert!(track.width() >= 16.0, "the scroll bar is a usable width ({:.1} pt), not a sliver the user must preempt", track.width());
}
