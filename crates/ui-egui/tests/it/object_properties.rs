//! The Properties panel edits the selected image through the commands the canvas runs.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{PdfCraftApp, RightPanel};

use crate::support::AppHarness as _;

/// [`picture_page`] opened, the Edit tool on it and the picture selected, the panel open.
fn with_selected_picture() -> Harness<'static, PdfCraftApp> {
    with_selected("picture.pdf", picture_page())
}

/// An 80 x 40 picture in the middle of a 200 x 100 page. It covers less than half of the page: Edit
/// recognizes the text of a page that is mostly a picture, where an OCR engine is installed, and
/// the words it adds would be on the page with the picture.
pub(crate) fn picture_page() -> Vec<u8> {
    pdf_with_picture("q 80 0 0 40 60 30 cm /Im0 Do Q")
}

/// The file `name` holding `bytes` opened, the Edit tool on it, the picture at the page's centre
/// selected and the panel open.
fn with_selected(name: &'static str, bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), name, None, bytes.clone()).expect("opens");
        app
    });
    h.run_steps(4);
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
    h.state_mut().choose_right_panel(Some(RightPanel::Properties));
    h.run_steps(3);
    h
}

/// Types `text` into the number field named `label` and commits it with Enter.
fn type_in(h: &mut Harness<'static, PdfCraftApp>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::SpinButton, label).focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
}

fn rect(h: &Harness<'static, PdfCraftApp>) -> [f64; 4] {
    let id = h.state().views[0].id;
    h.state().session.get(id).unwrap().page_images(0)[0].rect
}

#[test]
fn x_typed_in_the_panel_moves_the_image_and_undo_restores_it() {
    let mut h = with_selected_picture();
    let before = rect(&h);
    h.state_mut().units = pdfcraft_ui_egui::units::Unit::Points;
    h.run_steps(2);
    type_in(&mut h, "X", "100");
    let after = rect(&h);
    assert!((after[0] - 100.0).abs() < 0.01, "left edge at 100 points: {after:?}");
    assert!(((after[2] - after[0]) - (before[2] - before[0])).abs() < 0.01, "size kept");
    let id = h.state().views[0].id;
    assert!(h.state_mut().session.undo(id).is_ok());
    assert_eq!(rect(&h), before, "one undo step restores it");
}

#[test]
fn opacity_typed_in_the_panel_is_one_undo_step() {
    let mut h = with_selected_picture();
    let id = h.state().views[0].id;
    type_in(&mut h, "Opacity", "37");
    let got = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(got.first().is_some_and(|o| (o - 0.37).abs() < 1e-6), "37 percent: {got:?}");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Set opacity"));
    assert!(h.state_mut().session.undo(id).is_ok());
    let got = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(got.first().is_some_and(|o| (o - 1.0).abs() < 1e-6), "undone in one step: {got:?}");
}

#[test]
fn a_locked_aspect_scales_the_height_with_the_width() {
    let mut h = with_selected_picture();
    h.state_mut().units = pdfcraft_ui_egui::units::Unit::Points;
    h.run_steps(2);
    let before = rect(&h);
    let (w, hh) = (before[2] - before[0], before[3] - before[1]);
    type_in(&mut h, "Width", &format!("{}", w * 0.5));
    let after = rect(&h);
    assert!((after[2] - after[0] - w * 0.5).abs() < 0.05, "half the width: {after:?}");
    assert!((after[3] - after[1] - hh * 0.5).abs() < 0.05, "half the height too: {after:?}");
}

#[test]
fn without_a_selection_the_panel_says_what_to_select() {
    let mut h = with_selected_picture();
    h.state_mut().views[0].session.image_selection = None;
    h.run_steps(3);
    let _ = h.get_by_label("Select an image to see its properties.");
}

#[test]
fn the_rail_reports_the_properties_panel_when_it_is_open() {
    let h = with_selected_picture();
    assert_eq!(crate::support::right(h.state()), Some(RightPanel::Properties));
}

#[test]
fn a_picture_selected_with_select_all_shows_its_properties() {
    let mut h = with_selected_picture();
    h.state_mut().views[0].session.image_selection = None;
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(4);
    assert!(h.state().views[0].session.image_selection.is_none(), "not through the picture tool's selection");
    let _ = h.get_by_role_and_label(Role::SpinButton, "Width");
}

#[test]
fn a_picture_selected_with_select_all_stays_selected_through_edits() {
    let mut h = with_selected_picture();
    h.state_mut().views[0].session.image_selection = None;
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(4);
    let id = h.state().views[0].id;
    type_in(&mut h, "Opacity", "37");
    h.run_steps(3);
    let _ = h.get_by_role_and_label(Role::SpinButton, "Width");
    type_in(&mut h, "Opacity", "52");
    let got = h.state().session.get(id).unwrap().page_image_opacities(0);
    assert!(got.first().is_some_and(|o| (o - 0.52).abs() < 1e-6), "the second edit applied: {got:?}");
}

/// A 200 x 100 page covered by a 1 x 1 black picture, with 4097 `q` left open after it: one more
/// than the opacity reader follows.
fn picture_past_the_depth_limit() -> Vec<u8> {
    pdf_with_picture(&format!("q 200 0 0 100 0 0 cm /Im0 Do Q {}", "q ".repeat(4097)))
}

/// A 200 x 100 page whose content stream is `content`, with a 1 x 1 gray picture named `Im0`.
fn pdf_with_picture(content: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\u{0}\nendstream"
            .into(),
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

#[test]
fn an_opacity_that_cannot_be_read_gets_no_row() {
    let h = with_selected("deep.pdf", picture_past_the_depth_limit());
    let _ = h.get_by_role_and_label(Role::SpinButton, "Width");
    assert_eq!(h.query_all_by_label("Opacity").count(), 0, "no guessed 100% slider");
    let _ = h.get_by_label("The opacity of this image can't be read.");
}

/// A 200 x 100 page with a 40 x 40 picture at its centre; the Edit tool on it, the picture selected, the panel open.
fn with_small_selected_picture() -> Harness<'static, PdfCraftApp> {
    let mut h = with_selected("small.pdf", pdf_with_picture("q 40 0 0 40 80 30 cm /Im0 Do Q"));
    h.state_mut().units = pdfcraft_ui_egui::units::Unit::Points;
    h.run_steps(2);
    h
}

#[test]
fn a_typed_value_commits_when_a_click_on_the_empty_page_clears_the_selection() {
    let mut h = with_small_selected_picture();
    h.get_by_role_and_label(Role::SpinButton, "X").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("120".into()));
    h.run_steps(1);
    let corner = h.state().views[0].page_screen_rect(0).expect("on screen").min + egui::vec2(8.0, 8.0);
    h.hover_at(corner);
    h.run_steps(1);
    h.drag_at(corner);
    h.run_steps(1);
    h.drop_at(corner);
    h.run_steps(5);
    assert!(h.state().views[0].session.image_selection.is_none(), "the click cleared the selection");
    let after = rect(&h);
    assert!((after[0] - 120.0).abs() < 0.01, "the typed value was committed by the blur: {after:?}");
}

#[test]
fn the_panel_measures_the_frame_the_canvas_selects_of_a_cropped_picture() {
    let mut h = with_small_selected_picture();
    let id = h.state().views[0].id;
    let full = rect(&h);
    let (w, hh) = (full[2] - full[0], full[3] - full[1]);
    let keep = [full[0] + w * 0.25, full[1] + hh * 0.25, full[0] + w * 0.75, full[1] + hh * 0.75];
    let ctx = h.ctx.clone();
    h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::EditPageImage { page: 0, index: 0, change: pdfcraft_engine::ImageEdit::Crop(keep) });
    h.run_steps(4);
    type_in(&mut h, "X", "10");
    let img = h.state().session.get(id).unwrap().page_images(0).remove(0);
    let frame = pdfcraft_ui_egui::canvas::image_selectable_bounds(&img);
    assert!((frame[0] - 10.0).abs() < 0.01, "the selected frame's left edge is the typed X: {frame:?}");
    assert!(((frame[2] - frame[0]) - w * 0.5).abs() < 0.01, "the frame keeps its size: {frame:?}");
}

#[test]
fn a_typed_value_commits_when_the_selection_moves_to_another_picture_as_the_field_blurs() {
    // Two pictures side by side: the first at the page's centre, selected; the second to its left.
    let content = "q 40 0 0 40 80 30 cm /Im0 Do Q q 40 0 0 40 20 30 cm /Im0 Do Q";
    let mut h = with_selected("two.pdf", pdf_with_picture(content));
    h.state_mut().units = pdfcraft_ui_egui::units::Unit::Points;
    h.run_steps(2);
    let id = h.state().views[0].id;
    let before = h.state().session.get(id).unwrap().page_images(0);
    assert_eq!(before.len(), 2, "two pictures");
    h.get_by_role_and_label(Role::SpinButton, "X").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("120".into()));
    h.run_steps(1);
    // The click that ends the typing selects the second picture in the frame the field loses the keyboard.
    h.state_mut().views[0].session.image_selection = Some(pdfcraft_ui_egui::ImageSelection::at(0, 1));
    let focused = h.ctx.memory(|m| m.focused()).expect("the field has the keyboard");
    h.ctx.memory_mut(|m| m.surrender_focus(focused));
    h.run_steps(5);
    let after = h.state().session.get(id).unwrap().page_images(0);
    assert!((after[0].rect[0] - 120.0).abs() < 0.01, "the first picture got the typed value: {:?}", after[0].rect);
    assert_eq!(after[1].rect, before[1].rect, "the second picture was not moved");
}
