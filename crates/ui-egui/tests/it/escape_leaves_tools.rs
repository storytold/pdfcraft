//! Escape leaves the tool in use for the Select tool (as V does), one thing at a time: what the
//! tool has in progress first, the tool with the next press. Select and Hand, the tools one rests
//! on, stay.

use egui::Key;
use egui_kittest::Harness;
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

use crate::support::AppHarness as _;

const FIXTURE: &[u8] = b"%PDF-1.4
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn harness() -> Harness<'static, PdfCraftApp> {
    let fixture = FIXTURE.to_vec();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "page.pdf", None, fixture.clone()).unwrap();
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
        app
    });
    h.run_steps(3);
    h
}

fn escape(h: &mut Harness<'static, PdfCraftApp>) {
    h.key_press(Key::Escape);
    h.run_steps(2);
}

fn click_page(h: &mut Harness<'static, PdfCraftApp>, fx: f32, fy: f32) {
    let r = h.state().views[0].page_screen_rect(0).expect("on screen");
    let p = egui::pos2(r.left() + r.width() * fx, r.top() + r.height() * fy);
    h.hover_at(p);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
}

#[test]
fn escape_with_nothing_in_progress_leaves_every_tool_for_select() {
    for name in [
        "crop",
        "redact",
        "add-text",
        "edit-text",
        "link",
        "sign",
        "marquee-zoom",
        "snapshot",
        "column-select",
        "stamp-approved",
        "measure-distance",
        "measure-area",
        "field-text",
        "fill-text",
        "note",
        "freetext",
        "highlight",
        "ink",
        "line",
        "arrow",
        "polygon",
    ] {
        let mut h = harness();
        h.set_option("quick", name).unwrap();
        h.run_steps(2);
        assert_ne!(h.state().quick_tool, QuickTool::Select, "{name} is on");
        escape(&mut h);
        assert_eq!(h.state().quick_tool, QuickTool::Select, "Escape leaves {name}");
    }
}

#[test]
fn escape_drops_a_measurement_in_progress_then_leaves_the_tool() {
    let mut h = harness();
    h.set_option("quick", "measure-area").unwrap();
    h.run_steps(2);
    click_page(&mut h, 0.3, 0.3);
    click_page(&mut h, 0.6, 0.3);
    assert!(!h.state().views[0].session.measure.points.is_empty(), "an area is being measured");
    escape(&mut h);
    assert!(h.state().views[0].session.measure.points.is_empty(), "the first Escape drops the points");
    assert!(matches!(h.state().quick_tool, QuickTool::Measure(_)), "and keeps the tool");
    escape(&mut h);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "the second Escape leaves it");
}

/// Select and Hand are the tools one rests on: Escape keeps both.
#[test]
fn escape_keeps_the_hand_and_select_tools() {
    let mut h = harness();
    h.set_option("quick", "hand").unwrap();
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Hand);
    escape(&mut h);
    escape(&mut h);
    assert_eq!(h.state().quick_tool, QuickTool::Hand, "Hand stays");
    h.set_option("quick", "select").unwrap();
    h.run_steps(2);
    escape(&mut h);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "Select stays");
}
