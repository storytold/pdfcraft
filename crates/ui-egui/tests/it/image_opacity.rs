//! Edit mode's picture menu sets an image's opacity.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use pdfcraft_ui_egui::PdfCraftApp;

use crate::support::AppHarness as _;

/// An opaque picture opened, selected in edit mode, with its menu's Opacity submenu open; the
/// harness and the document's id.
fn opacity_menu() -> (Harness<'static, PdfCraftApp>, pdfcraft_engine::DocId) {
    let mut png = Vec::new();
    image::RgbImage::from_pixel(80, 40, image::Rgb([200, 40, 40])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "picture.png", None, png.clone()).expect("opens");
        app
    });
    h.run_steps(4);
    let id = h.state().views[0].id;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(2);
    let c = h.state().views[0].page_screen_rect(0).expect("on screen").center();
    h.hover_at(c);
    h.run_steps(1);
    h.drag_at(c);
    h.run_steps(1);
    h.drop_at(c);
    h.run_steps(2);
    assert!(h.state().views[0].session.image_selection.is_some(), "selected");
    let before = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(before.first().is_some_and(|o| (o - 1.0).abs() < 1e-6), "opaque to start: {before:?}");
    open_opacity(&mut h);
    (h, id)
}

/// Right-clicks the selected picture and opens its Opacity submenu.
fn open_opacity(h: &mut Harness<'static, PdfCraftApp>) {
    let c = h.state().views[0].page_screen_rect(0).expect("on screen").center();
    h.hover_at(c);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: c, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: c, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
    h.get_by_label("Opacity").click();
    h.run_steps(2);
}

/// The text the Custom opacity field shows.
fn custom_text(h: &Harness<'static, PdfCraftApp>) -> String {
    h.get_by_role_and_label(egui::accesskit::Role::Group, "Custom opacity").get_by_role(egui::accesskit::Role::TextInput).value().unwrap_or_default()
}

#[test]
fn the_picture_menu_sets_the_image_opacity() {
    let (mut h, id) = opacity_menu();
    h.get_by_label("50%").click();
    h.run_steps(3);

    let after = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(after.first().is_some_and(|o| (o - 0.5).abs() < 1e-6), "half opaque after the menu: {after:?}");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Set opacity"), "one undoable edit");
}

#[test]
fn the_picture_menu_sets_any_opacity_percent() {
    let (mut h, id) = opacity_menu();
    h.get_by_role_and_label(egui::accesskit::Role::Group, "Custom opacity").get_by_role(egui::accesskit::Role::TextInput).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_role_and_label(egui::accesskit::Role::Group, "Custom opacity").get_by_role(egui::accesskit::Role::TextInput).type_text("37");
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);

    let after = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(after.first().is_some_and(|o| (o - 0.37).abs() < 1e-6), "37% after the menu: {after:?}");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Set opacity"), "one undoable edit");
}

#[test]
fn the_opacity_already_in_effect_is_not_offered() {
    let (mut h, id) = opacity_menu();
    h.get_by_label("100% (opaque)").click();
    h.run_steps(3);

    assert!(h.state().views[0].session.image_selection.is_some(), "the picture stays selected");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "no edit is made");
}

#[test]
fn a_cancelled_custom_drag_does_not_outlive_a_preset() {
    let (mut h, id) = opacity_menu();
    let track = h.get_by_role_and_label(egui::accesskit::Role::Group, "Custom opacity").get_by_role(egui::accesskit::Role::Slider).rect();
    let (from, to) = (egui::pos2(track.right() - 2.0, track.center().y), egui::pos2(track.left() + track.width() * 0.3, track.center().y));
    h.hover_at(from);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run_steps(1);
    h.hover_at(to);
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    if h.query_by_label("50%").is_none() {
        open_opacity(&mut h);
    }
    h.get_by_label("50%").click();
    h.run_steps(3);
    let after = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(after.first().is_some_and(|o| (o - 0.5).abs() < 1e-6), "half opaque after the preset: {after:?}");

    open_opacity(&mut h);
    assert_eq!(custom_text(&h), "50", "the field follows the applied opacity");
}
