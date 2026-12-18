//! Scale pages (Organize pages ▸ Scale pages) in the real shell: the dialog picks a paper size, Fit or Fill, and the
//! pages, and the engine's `ScalePages` edit does the rest.

use crate::support::AppHarness as _;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_cos::Object;
use pdfcraft_ui_egui::PdfCraftApp;

/// Two 300 x 400 pages, each with a content stream.
const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R >> endobj
5 0 obj << /Length 8 >>
stream
0 0 m S
endstream
endobj
trailer << /Root 1 0 R >>
%%EOF";

fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1920.0, 1080.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app
    });
    h.run_steps(6);
    h
}

fn size(h: &Harness<'static, PdfCraftApp>, page: usize) -> (f32, f32) {
    let s = h.state();
    let p = &s.session.get(s.views[0].id).unwrap().info.pages[page];
    (p.width, p.height)
}

/// The factor the page's content is scaled by, read from the saved file.
fn content_scale(h: &Harness<'static, PdfCraftApp>, page: usize) -> f64 {
    let s = h.state();
    let doc = pdfcraft_cos::Document::open(s.session.save_bytes(s.views[0].id).unwrap()).unwrap();
    let page = doc.get(pdfcraft_model::pages(&doc)[page].obj).as_dict().cloned().unwrap();
    let contents = page.get(b"Contents").cloned().unwrap();
    let first = match &*doc.resolve(&contents) {
        Object::Array(a) => a[0].clone(),
        _ => contents,
    };
    let Object::Stream(st) = &*doc.resolve(&first) else { panic!("a stream") };
    let text = String::from_utf8(st.decoded().unwrap()).unwrap();
    text.lines().find(|l| l.ends_with(" cm")).map_or(1.0, |l| l.split(' ').next().unwrap().parse().unwrap())
}

const FIT: &str = "Fit: show the whole page inside the size";
const FILL: &str = "Fill: cover the size, hiding what overflows";

fn open_dialog(h: &mut Harness<'static, PdfCraftApp>) {
    assert!(h.execute("page.scale"));
    h.run_steps(4);
    h.get_by_role_and_label(Role::Dialog, "Scale Pages");
}

fn pick_paper(h: &mut Harness<'static, PdfCraftApp>, name: &str) {
    h.get_by_label("Paper size").click();
    h.run_steps(2);
    h.get_by_label(name).click();
    h.run_steps(2);
}

/// Scales the first page only, to the paper `name`, in the mode option labelled `mode`.
fn scale_first_page(h: &mut Harness<'static, PdfCraftApp>, name: &str, mode: &str) {
    h.state_mut().views[0].select_pages(&[0]);
    h.run_steps(2);
    open_dialog(h);
    pick_paper(h, name);
    h.get_by_label("Scaling").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ListBoxOption, mode).click();
    h.run_steps(2);
    h.get_by_label("Scale").click();
    h.run_steps(4);
}

#[test]
fn scaling_the_selected_page_resizes_that_page_alone_and_one_undo_restores_it() {
    let mut h = harness();
    scale_first_page(&mut h, "A5", FIT);
    let (w, hh) = size(&h, 0);
    assert!((w - 419.53).abs() < 0.1 && (hh - 595.28).abs() < 0.1, "{w}x{hh}");
    assert_eq!(size(&h, 1), (300.0, 400.0), "the page outside the range is untouched");
    h.undo();
    h.run_steps(3);
    assert_eq!(size(&h, 0), (300.0, 400.0), "one undo restores it");
}

#[test]
fn fill_scales_the_content_more_than_fit() {
    let mut fit = harness();
    scale_first_page(&mut fit, "A5", FIT);
    let mut fill = harness();
    scale_first_page(&mut fill, "A5", FILL);
    assert_eq!(size(&fit, 0), size(&fill, 0), "the same page size");
    let (a, b) = (content_scale(&fill, 0), content_scale(&fit, 0));
    assert!(a > b, "Fill covers the page, Fit shows all of it: {a} vs {b}");
}

#[test]
fn a_size_the_engine_refuses_stops_ok_and_says_why() {
    let mut h = harness();
    open_dialog(&mut h);
    h.get_by_label("Units").click();
    h.run_steps(2);
    h.get_by_label("pt").click();
    h.run_steps(2);
    h.get_by_label("Width").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width").type_text("0");
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_label("Scale").accesskit_node().is_disabled(), "OK waits for a size the engine takes");
    h.get_by_label_contains("at least a point");
    h.get_by_label("Scale").click();
    h.run_steps(3);
    assert_eq!(size(&h, 0), (300.0, 400.0), "nothing was scaled");
}

/// Types `width` points into the Width row of the open dialog.
fn type_width_in_points(h: &mut Harness<'static, PdfCraftApp>, width: &str) {
    h.get_by_label("Units").click();
    h.run_steps(2);
    h.get_by_label("pt").click();
    h.run_steps(2);
    h.get_by_label("Width").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Width").type_text(width);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
}

#[test]
fn custom_can_be_picked_while_the_size_matches_a_paper() {
    let mut h = harness();
    open_dialog(&mut h);
    pick_paper(&mut h, "A5");
    h.get_by_value("A5");
    h.get_by_label("Paper size").click();
    h.run_steps(2);
    // The list lays out only the rows in view: wheel it until Custom is among them.
    for _ in 0..40 {
        if let Some(option) = h.query_all_by_role_and_label(Role::ListBoxOption, "Custom").next() {
            option.scroll_to_me();
            break;
        }
        let list = h.query_all_by_role(Role::ListBox).next().expect("an open list").rect();
        h.event(egui::Event::PointerMoved(list.center()));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -60.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(3);
    }
    h.run_steps(3);
    h.get_by_role_and_label(Role::ListBoxOption, "Custom").click();
    h.run_steps(3);
    h.get_by_value("Custom");
}

#[test]
fn a_size_larger_than_a_printer_paper_is_taken() {
    let mut h = harness();
    open_dialog(&mut h);
    type_width_in_points(&mut h, "20000");
    assert!(!h.get_by_label("Scale").accesskit_node().is_disabled(), "the engine takes any size of at least a point");
    h.get_by_label("Scale").click();
    h.run_steps(4);
    let (w, hh) = size(&h, 0);
    assert!(w.max(hh) > 19_000.0, "{w}x{hh}");
}

#[test]
fn the_dialog_scales_only_the_document_it_was_opened_over() {
    let mut h = harness();
    open_dialog(&mut h);
    h.state_mut().open_bytes(&egui::Context::default(), "other.pdf", None, FIXTURE.to_vec()).unwrap();
    h.run_steps(4);
    h.state_mut().active = Some(1);
    h.run_steps(2);
    h.get_by_label("Scale").click();
    h.run_steps(4);
    let s = h.state();
    let sizes: Vec<(f32, f32)> =
        s.views.iter().map(|v| (s.session.get(v.id).unwrap().info.pages[0].width, s.session.get(v.id).unwrap().info.pages[0].height)).collect();
    assert_eq!(sizes, vec![(300.0, 400.0); 2], "neither document was scaled");
}
