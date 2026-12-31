//! The zoom past 6400 % in the running app: an eased wheel notch ends on 6400 % and the next goes past it, and the
//! rail's zoom field takes what it takes at every interface scale.

use egui::accesskit::Role;
use egui::{Key, Modifiers, MouseWheelUnit, TouchPhase};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

/// One page 300 x 400 pt.
const PAGE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// The app with the page open at `zoom` percent, at the interface scale `ppp`, frames a 60th of a second apart.
fn harness(ppp: f32, zoom: &'static str) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_pixels_per_point(ppp).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "page.pdf", None, PAGE.to_vec()).expect("opens");
            for (key, value) in [("left", "closed"), ("panel", "none"), ("layout", "continuous"), ("zoom", zoom)] {
                app.set_option(&egui::Context::default(), key, value).unwrap();
            }
            app
        }
    });
    h.run_steps(8);
    h
}

/// One Ctrl+wheel notch up over the page, then the frames it eases over; the zoom after them.
fn notch_up(h: &mut Harness<'static, PdfCraftApp>) -> f64 {
    let at = h.state().views[0].viewport_rect().center();
    h.hover_at(at);
    h.run_steps(2);
    h.event(egui::Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 1.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::COMMAND,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(60);
    h.state().views[0].zoom()
}

#[test]
fn an_eased_wheel_notch_from_6000_percent_ends_on_6400_percent_and_the_next_goes_past_it() {
    for ppp in [1.0, 2.0] {
        let mut h = harness(ppp, "6000");
        assert!((h.state().views[0].zoom() - 60.0).abs() < 1e-9, "opens at 6000 % at {ppp} px per point");
        let first = notch_up(&mut h);
        assert!((first - 64.0).abs() < 1e-9, "the notch from 6000 % ends on {first} at {ppp} px per point");
        let second = notch_up(&mut h);
        assert!(second > 64.0 + 1e-6, "the next notch goes past 6400 % at {ppp} px per point: {second}");
    }
}

/// Types `typed` into the rail's zoom field and applies it with Enter.
fn type_zoom(h: &mut Harness<'static, PdfCraftApp>, typed: &str) {
    h.get_by_role_and_label(Role::SpinButton, "Zoom").click();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(Role::SpinButton, "Zoom").type_text(typed);
    h.run_steps(1);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

#[test]
fn the_rail_zoom_field_takes_64000_percent_and_no_more_at_every_interface_scale() {
    for ppp in [0.75, 1.0, 2.0] {
        let mut h = harness(ppp, "100");
        type_zoom(&mut h, "64000");
        assert_eq!(h.state().views[0].zoom(), 640.0, "64000 at {ppp} px per point");
        type_zoom(&mut h, "9000");
        assert_eq!(h.state().views[0].zoom(), 90.0, "9000 at {ppp} px per point");
        type_zoom(&mut h, "70000");
        assert_eq!(h.state().views[0].zoom(), 640.0, "70000 at {ppp} px per point");
    }
}
