//! Scale pages when a measuring scale is shared with pages left alone: the shell asks whether the scaled pages
//! get a scale of their own or one already in the document that matches.

use crate::support::AppHarness as _;
use craft::ui::dialog::dialog_id;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_cos::{Document, Object};
use pdfcraft_ui_egui::PdfCraftApp;

const TITLE: &str = "Shared Measuring Scale";
const EXISTING: &str = "Use an existing scale that matches";

/// Three 300 x 400 pages. Pages 1 and 2 share a 1 pt = 1 ft scale; page 3 has a 1 pt = `third` ft scale.
fn fixture(third: &str) -> Vec<u8> {
    let page = |m: u32| format!("<< /Type /Page /Parent 2 0 R /Contents 9 0 R /VP [<< /BBox [0 0 100 100] /Measure {m} 0 R >>] >>");
    let rl = |c: &str| {
        format!(
            "<< /Type /Measure /Subtype /RL /R (1 pt = {c} ft) /X [<< /U (ft) /C {c} /D 100 >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>"
        )
    };
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 400] >>".into(),
        page(6),
        page(6),
        page(7),
        rl("1"),
        rl(third),
        "<< >>".into(),
        "<< /Length 8 >>\nstream\n0 0 m S\nendstream".into(),
    ];
    let mut out = String::from("%PDF-1.7\n");
    for (i, o) in objs.iter().enumerate() {
        out += &format!("{} 0 obj {o} endobj\n", i + 1);
    }
    out += "trailer << /Root 1 0 R >>\n%%EOF";
    out.into_bytes()
}

fn harness(third: &str) -> Harness<'static, PdfCraftApp> {
    let bytes = fixture(third);
    let mut h = Harness::builder().with_size(egui::vec2(1920.0, 1080.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, bytes.clone()).unwrap();
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app
    });
    h.run_steps(6);
    h
}

fn saved(h: &Harness<'static, PdfCraftApp>) -> Document {
    let s = h.state();
    Document::open(s.session.save_bytes(s.views[0].id).unwrap()).unwrap()
}

/// The scale page `i`'s viewport uses, and its first factor.
fn scale(doc: &Document, i: usize) -> (Object, f64) {
    let page = doc.get(pdfcraft_model::pages(doc)[i].obj).as_dict().cloned().unwrap();
    let vp = doc.resolve(page.get(b"VP").unwrap()).as_array().unwrap()[0].clone();
    let m = doc.resolve(&vp).as_dict().unwrap().get(b"Measure").unwrap().clone();
    let x = doc.resolve(&m).as_dict().unwrap().get(b"X").cloned().unwrap();
    let first = doc.resolve(&x).as_array().unwrap()[0].clone();
    let c = doc
        .resolve(&first)
        .as_dict()
        .unwrap()
        .get(b"C")
        .map(|c| match &*doc.resolve(c) {
            Object::Int(i) => *i as f64,
            Object::Real(r) => *r,
            o => panic!("{o:?}"),
        })
        .unwrap();
    (m, c)
}

fn width(h: &Harness<'static, PdfCraftApp>, page: usize) -> f32 {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().info.pages[page].width
}

fn type_into(h: &mut Harness<'static, PdfCraftApp>, label: &str, text: &str) {
    h.get_by_label(label).click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label(label).type_text(text);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
}

/// Opens Scale pages over `pages` and asks for 600 x 800 pt: each page scaled by 2.
fn scale_by_two(h: &mut Harness<'static, PdfCraftApp>, pages: &[usize]) {
    h.state_mut().views[0].select_pages(pages);
    h.run_steps(2);
    assert!(h.execute("page.scale"));
    h.run_steps(4);
    h.get_by_label("Units").click();
    h.run_steps(2);
    h.get_by_label("pt").click();
    h.run_steps(2);
    type_into(h, "Width", "600");
    type_into(h, "Height", "800");
    h.get_by_label("Scale").click();
    h.run_steps(4);
}

#[test]
fn a_shared_scale_asks_and_an_existing_match_is_used_and_undone() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0]);
    h.get_by_role_and_label(Role::Dialog, TITLE);
    assert_eq!(width(&h, 0), 300.0, "nothing is scaled while the question is open");
    h.get_by_label(EXISTING).click();
    h.run_steps(2);
    h.get_by_label("Scale").click();
    h.run_steps(4);
    let doc = saved(&h);
    assert_eq!(width(&h, 0), 600.0);
    assert_eq!(scale(&doc, 0).0, scale(&doc, 2).0, "page 1 now uses page 3's scale");
    assert_eq!(scale(&doc, 1).1, 1.0, "page 2 keeps 1 pt = 1 ft");
    h.undo();
    h.run_steps(3);
    let doc = saved(&h);
    assert_eq!(scale(&doc, 0).0, scale(&doc, 1).0, "undo gives page 1 the shared scale back");
    assert_eq!((scale(&doc, 0).1, scale(&doc, 2).1), (1.0, 0.5));
}

#[test]
fn the_default_answer_gives_the_scaled_page_its_own_scale() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0]);
    h.get_by_label("Scale").click();
    h.run_steps(4);
    let doc = saved(&h);
    assert_eq!((scale(&doc, 0).1, scale(&doc, 1).1), (0.5, 1.0));
    assert_ne!(scale(&doc, 0).0, scale(&doc, 2).0, "a scale of its own, not page 3's");
}

#[test]
fn cancelling_the_question_scales_nothing() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0]);
    h.get_by_label(EXISTING).click();
    h.run_steps(2);
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert_eq!(width(&h, 0), 300.0);
    assert_eq!(scale(&saved(&h), 0).1, 1.0);
    assert!(h.query_by_role_and_label(Role::Dialog, TITLE).is_none());
}

#[test]
fn with_no_matching_scale_the_existing_option_is_off() {
    let mut h = harness("3");
    scale_by_two(&mut h, &[0]);
    h.get_by_role_and_label(Role::Dialog, TITLE);
    assert!(h.get_by_label(EXISTING).accesskit_node().is_disabled(), "no scale reads 1 pt = 0.5 ft");
    h.get_by_label_contains("No other scale in the document reads the same");
}

#[test]
fn a_scale_every_scaled_page_shares_asks_nothing() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0, 1, 2]);
    assert!(h.query_by_role_and_label(Role::Dialog, TITLE).is_none(), "no page keeps the old scale");
    let doc = saved(&h);
    assert_eq!((scale(&doc, 0).1, scale(&doc, 1).1, scale(&doc, 2).1), (0.5, 0.5, 0.25));
}

/// Five 300 x 400 pages: pages 1-2 share a 1 pt = 1 ft scale, pages 3-4 a 1 pt = 3 ft one, and page 5 uses 1 pt = 0.5 ft.
fn two_shared() -> Vec<u8> {
    let page = |m: u32| format!("<< /Type /Page /Parent 2 0 R /Contents 11 0 R /VP [<< /BBox [0 0 100 100] /Measure {m} 0 R >>] >>");
    let rl = |c: &str| {
        format!(
            "<< /Type /Measure /Subtype /RL /R (1 pt = {c} ft) /X [<< /U (ft) /C {c} /D 100 >>] /D [<< /U (ft) /C 1 >>] /A [<< /U (sq ft) /C 1 >>] >>"
        )
    };
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R] /Count 5 /MediaBox [0 0 300 400] >>".into(),
        page(8),
        page(8),
        page(9),
        page(9),
        page(10),
        rl("1"),
        rl("3"),
        rl("0.5"),
        "<< /Length 8 >>\nstream\n0 0 m S\nendstream".into(),
    ];
    let mut out = String::from("%PDF-1.7\n");
    for (i, o) in objs.iter().enumerate() {
        out += &format!("{} 0 obj {o} endobj\n", i + 1);
    }
    out += "trailer << /Root 1 0 R >>\n%%EOF";
    out.into_bytes()
}

#[test]
fn a_shared_scale_with_no_match_is_named_beside_one_that_has_a_match() {
    let bytes = two_shared();
    let mut h = Harness::builder().with_size(egui::vec2(1920.0, 1080.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, bytes.clone()).unwrap();
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app
    });
    h.run_steps(6);
    scale_by_two(&mut h, &[0, 2]);
    h.get_by_role_and_label(Role::Dialog, TITLE);
    assert!(!h.get_by_label(EXISTING).accesskit_node().is_disabled(), "1 pt = 1 ft has a match");
    h.get_by_label_contains("No other scale reads as 1 pt = 3 ft would");
}

#[test]
fn a_second_scale_while_the_question_is_open_keeps_the_first_question() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0]);
    assert!(h.execute("page.scale"));
    h.run_steps(4);
    let first = h.get_by_role_and_label(Role::Dialog, "Scale Pages");
    first.get_by_label("Scale").click();
    h.run_steps(4);
    assert_eq!(h.get_all_by_role_and_label(Role::Dialog, TITLE).count(), 1);
    h.get_by_role_and_label(Role::Dialog, TITLE).get_by_label("Scale").click();
    h.run_steps(4);
    assert_eq!(width(&h, 0), 600.0, "the question still open scales its pages");
}

/// The question answered in the same frame a second Scale pages asks again: the answer not yet
/// acted on is kept, and the second scaling is refused.
#[test]
fn a_second_scale_answered_with_the_first_question_keeps_the_first_answer() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0]);
    assert!(h.execute("page.scale"));
    h.run_steps(4);
    type_into(&mut h, "Width", "900");
    type_into(&mut h, "Height", "1200");
    let ctx = h.ctx.clone();
    let dialogs = &mut h.state_mut().dialogs;
    assert!(dialogs.confirm_by_id(&ctx, dialog_id("page.scale.shared")));
    assert!(dialogs.confirm_by_id(&ctx, dialog_id("page.scale")));
    h.run_steps(6);
    assert_eq!(width(&h, 0), 600.0, "the first answer scales its pages");
    assert!(h.query_by_role_and_label(Role::Dialog, TITLE).is_none(), "the second scaling asks nothing");
}

#[test]
fn an_undo_while_the_question_is_open_scales_nothing() {
    let mut h = harness("0.5");
    h.state_mut().views[0].select_pages(&[1]);
    h.run_steps(2);
    assert!(h.execute("page.rotate"));
    h.run_steps(3);
    scale_by_two(&mut h, &[0]);
    h.get_by_role_and_label(Role::Dialog, TITLE);
    h.execute("edit.undo");
    h.run_steps(3);
    h.get_by_label("Scale").click();
    h.run_steps(4);
    assert_eq!(width(&h, 0), 300.0, "the pages asked about may not be the pages now");
    assert_eq!(scale(&saved(&h), 0).1, 1.0);
}

/// A second Scale pages that asks nothing (every page scaled, so no scale is left shared) is
/// refused too while the question waits: the first question still scales its pages.
#[test]
fn a_second_scale_that_would_not_ask_is_refused_while_the_question_waits() {
    let mut h = harness("0.5");
    scale_by_two(&mut h, &[0]);
    h.state_mut().views[0].select_pages(&[0, 1, 2]);
    h.run_steps(2);
    assert!(h.execute("page.scale"));
    h.run_steps(4);
    h.get_by_role_and_label(Role::Dialog, "Scale Pages").get_by_label("Scale").click();
    h.run_steps(4);
    assert_eq!((width(&h, 1), width(&h, 2)), (300.0, 300.0), "the second scaling scales nothing");
    h.get_by_role_and_label(Role::Dialog, TITLE).get_by_label("Scale").click();
    h.run_steps(4);
    assert_eq!((width(&h, 0), width(&h, 1)), (600.0, 300.0), "the question still open scales its pages");
}
