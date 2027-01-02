//! Set-layer-visibility actions (`SetOCGState`) on links and push buttons show and hide layers,
//! as the Layers panel does.

use egui::Pos2;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

/// One page with layers Red (on) and Green (off), a radio-button group, each drawing a band;
/// a "show-red" push button turns Red on and a link toggles Green.
fn fixture() -> Vec<u8> {
    fixture_with("")
}

/// [`fixture`] with `order` added to the default configuration.
fn fixture_with(order: &str) -> Vec<u8> {
    let content = "/OC /R BDC 1 0 0 rg 20 300 260 40 re f EMC /OC /G BDC 0 1 0 rg 20 240 260 40 re f EMC";
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [7 0 R] >> /OCProperties << /OCGs [5 0 R 6 0 R] /D << /OFF [6 0 R] /RBGroups [[5 0 R 6 0 R]] {order} >> >> >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Resources << /Properties << /R 5 0 R /G 6 0 R >> >> /Annots [7 0 R 8 0 R] >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /OCG /Name (Red) >>".into(),
        "<< /Type /OCG /Name (Green) >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (show-red) /Rect [20 20 120 50] /P 3 0 R /A << /S /SetOCGState /State [/ON 5 0 R] >> >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [180 20 280 50] /Border [0 0 0] /A << /S /SetOCGState /State [/Toggle 6 0 R] >> >>".into(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    harness_with(fixture(), setup)
}

fn harness_with(pdf: Vec<u8>, setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(crate::support::host());
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "layers.pdf", None, pdf).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            setup(&mut app);
            app
        }
    });
    h.run_steps(6);
    h
}

/// The screen position of a point given in PDF user space (y up) on the 300 × 400 page.
fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    let k = r.width() / 300.0;
    r.min + egui::vec2(x * k, (400.0 - y) * k)
}

fn click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
}

/// Whether Red and Green are shown.
fn shown(h: &Harness<'static, PdfCraftApp>) -> Vec<(String, bool)> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().info.layers.iter().map(|l| (l.name.clone(), l.visible)).collect()
}

fn layers(red: bool, green: bool) -> Vec<(String, bool)> {
    vec![("Red".into(), red), ("Green".into(), green)]
}

#[test]
fn links_set_layer_visibility() {
    let mut h = harness(|_| {});
    assert_eq!(shown(&h), layers(true, false));
    let link = at(&h, 230.0, 35.0);
    h.hover_at(link);
    h.run_steps(2);
    h.get_by_label("Set layer visibility");
    // Turning Green on turns Red, its radio-button partner, off.
    click(&mut h, link);
    assert_eq!(shown(&h), layers(false, true));
    // Toggling Green off turns nothing back on.
    click(&mut h, link);
    assert_eq!(shown(&h), layers(false, false));
    let s = h.state();
    assert!(!s.session.get(s.views[0].id).unwrap().dirty, "showing and hiding layers doesn't change the document");
}

#[test]
fn push_buttons_set_layer_visibility() {
    // Both on, as the Layers panel can leave them.
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "layer", "Green=on").unwrap());
    assert_eq!(shown(&h), layers(true, true));
    // Turning Red on (it already is) turns Green, its radio-button partner, off.
    let button = at(&h, 70.0, 35.0);
    click(&mut h, button);
    assert_eq!(shown(&h), layers(true, false));
    let s = h.state();
    assert!(!s.session.get(s.views[0].id).unwrap().dirty, "showing and hiding layers doesn't change the document");
}

#[test]
fn layer_options_reset_to_initial_visibility() {
    // Red off and Green on: the opposite of how the file opens.
    let mut h = harness(|app| {
        app.set_option(&egui::Context::default(), "layer", "Red=off").unwrap();
        app.set_option(&egui::Context::default(), "layer", "Green=on").unwrap();
        app.set_option(&egui::Context::default(), "panel", "layers").unwrap();
    });
    assert_eq!(shown(&h), layers(false, true));
    // The Layers panel's menu holds the catalog command (`layers.reset_visibility`, L-87).
    // PLAN: `DockWords::default()` is assumed to give the framework's English words (`panel_menu`).
    h.get_by_label(craft::ui::docking::DockWords::default().panel_menu.as_str()).click();
    h.run_steps(2);
    h.get_by_label("Reset to Initial Visibility").click();
    h.run_steps(3);
    assert_eq!(shown(&h), layers(true, false));
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    assert!(!doc.dirty, "showing and hiding layers doesn't change the document");
    assert_eq!(doc.can_undo(), None, "nor is it an edit to undo");
}

/// ISO 32000-2 Table 99 `/Order`: the Layers panel shows the tree it gives, a leading text
/// string as a label, and not the groups it leaves out, which still draw in their state. Without
/// `/Order` it presents none.
#[test]
fn the_layers_panel_shows_the_order_tree() {
    let mut h = harness_with(fixture_with("/Order [[(Colours) 5 0 R]]"), |app| app.set_option(&egui::Context::default(), "panel", "layers").unwrap());
    h.run_steps(2);
    let title = h.get_by_role_and_label(Role::Tab, "Layers");
    title.parent().unwrap().get_by_role_and_label(Role::Label, "1"); // Only Red is listed.
    let label = h.get_by_role_and_label(Role::TreeItem, "Colours").rect();
    let red = h.get_by_role_and_label(Role::TreeItem, "Red").rect();
    assert!(red.min.y > label.max.y - 1.0, "Red is listed under its label");
    assert!(h.query_by_label("Green").is_none(), "Green isn't in /Order, so it isn't presented");
    assert_eq!(shown(&h), layers(true, false), "but it is still a layer, in its state");
    // Clicking the label changes nothing; clicking Red hides it.
    h.get_by_role_and_label(Role::TreeItem, "Colours").click();
    h.run_steps(2);
    assert_eq!(shown(&h), layers(true, false));
    h.get_by_role_and_label(Role::TreeItem, "Red").click();
    h.run_steps(3);
    assert_eq!(shown(&h), layers(false, false));

    let h = harness(|app| app.set_option(&egui::Context::default(), "panel", "layers").unwrap());
    assert!(h.query_by_label("Red").is_none() && h.query_by_label("Green").is_none(), "no /Order: none presented");
    h.get_by_label("This document lists no layers to show.");
}

#[test]
fn a_layer_hidden_in_the_panel_is_redrawn_in_both_panes() {
    let mut h = harness_with(fixture_with("/Order [5 0 R 6 0 R]"), |app| app.set_option(&egui::Context::default(), "panel", "layers").unwrap());
    crate::support::redrawn_in_both_panes(&mut h, |h| {
        h.get_by_role_and_label(Role::TreeItem, "Red").click();
        h.run_steps(3);
        assert_eq!(shown(h), layers(false, false));
    });
}

#[test]
fn layers_reset_to_initial_visibility_are_redrawn_in_both_panes() {
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "layer", "Red=off").unwrap());
    crate::support::redrawn_in_both_panes(&mut h, |h| {
        crate::support::fire_menu(h, "layers.reset_visibility");
        h.run_steps(2);
        assert_eq!(shown(h), layers(true, false));
    });
}

#[test]
fn a_layer_a_link_shows_is_redrawn_in_both_panes() {
    // Small enough for the link to be in view in half the window.
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "zoom", "100").unwrap());
    crate::support::redrawn_in_both_panes(&mut h, |h| {
        let link = at(h, 230.0, 35.0);
        click(h, link);
        assert_eq!(shown(h), layers(false, true));
    });
}

/// A duplicated tab is off screen while the other one is used: it must not come back with the old picture.
#[test]
fn a_layer_hidden_in_a_duplicated_tab_is_redrawn_in_the_other_tab() {
    use crate::support::{picture_revision, wait_until};
    let mut h = harness(|_| {});
    wait_until(&mut h, "the page", |app| picture_revision(app, 0).is_some());
    let before = picture_revision(h.state(), 0);
    h.state_mut().duplicate_tab(0);
    h.run_steps(2);
    assert_eq!(h.state().active, Some(1), "the new tab is in use");
    let ctx = h.ctx.clone();
    h.state_mut().set_option(&ctx, "layer", "Red=off").unwrap();
    assert_eq!(shown(&h), layers(false, false));
    h.state_mut().active = Some(0);
    wait_until(&mut h, "a new picture in the first tab", |app| picture_revision(app, 0).is_some_and(|r| Some(r) != before));
}
