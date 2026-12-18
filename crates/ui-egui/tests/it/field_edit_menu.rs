//! The right-click menu of a form's text field: Cut, Copy, Paste and Select all for its text, as any text box has.

use egui::{Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

use crate::editing::clipboard_harness;

/// The form fixture, with its Name text field and Agree check box.
fn harness() -> Harness<'static, PdfCraftApp> {
    let (mut h, _) = clipboard_harness("form.pdf", include_bytes!("../data/form.pdf").to_vec());
    h.run_steps(6);
    h
}

fn center(h: &Harness<'static, PdfCraftApp>, field: &str) -> Pos2 {
    let s = h.state();
    let doc = s.session.get(s.views[0].id).unwrap();
    let f = doc.form.iter().find(|f| f.name == field).unwrap();
    pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[0], &doc.info, f, 0).unwrap().center()
}

/// The text in the open field; `None` with no field open.
fn typed(h: &Harness<'static, PdfCraftApp>) -> Option<String> {
    h.state().views[0].session.forms.focus.as_ref().map(|f| f.text.clone())
}

fn press(h: &mut Harness<'static, PdfCraftApp>, p: Pos2, button: PointerButton) {
    h.hover_at(p);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(3);
}

/// Whether the open menu has a row `label` that can be picked; `None` with no such row.
fn row(h: &Harness<'static, PdfCraftApp>, label: &str) -> Option<bool> {
    let rows = h.query_all_by_role_and_label(egui::accesskit::Role::MenuItem, label);
    rows.last().map(|n| !n.accesskit_node().is_disabled())
}

/// Picks the menu's `label`, and answers as the window does what the app asks of it for the clipboard, with `held` on it.
fn pick(h: &mut Harness<'static, PdfCraftApp>, label: &str, held: &str) {
    use egui::ViewportCommand as Ask;
    assert_eq!(row(h, label), Some(true), "{label} can be picked");
    h.query_all_by_role_and_label(egui::accesskit::Role::MenuItem, label).last().unwrap().click();
    for _ in 0..8 {
        h.step();
        let asked: Vec<Ask> = h.output().viewport_output.values().flat_map(|v| v.commands.clone()).collect();
        for ask in asked {
            match ask {
                Ask::RequestCut => h.event(egui::Event::Cut),
                Ask::RequestCopy => h.event(egui::Event::Copy),
                Ask::RequestPaste => h.event(egui::Event::Paste(held.into())),
                _ => {}
            }
        }
    }
}

#[test]
fn the_text_being_typed_is_cut_copied_and_pasted_from_the_right_click_menu() {
    let mut h = harness();
    let name = center(&h, "name");
    press(&mut h, name, PointerButton::Primary);
    h.event(egui::Event::Text("Ada".into()));
    h.run_steps(2);
    press(&mut h, name, PointerButton::Secondary);
    assert_eq!(row(&h, "Delete page"), None, "the text's menu, not the page's");
    assert_eq!((row(&h, "Cut"), row(&h, "Copy")), (Some(false), Some(false)), "nothing is selected");
    pick(&mut h, "Select all", "");
    press(&mut h, name, PointerButton::Secondary);
    pick(&mut h, "Copy", "");
    assert_eq!(typed(&h).as_deref(), Some("Ada"), "the field stays open");

    press(&mut h, name, PointerButton::Secondary);
    pick(&mut h, "Cut", "");
    assert_eq!(typed(&h).as_deref(), Some(""));

    press(&mut h, name, PointerButton::Secondary);
    pick(&mut h, "Paste", "Grace");
    h.event(egui::Event::Text(" Hopper".into()));
    h.run_steps(2);
    assert_eq!(typed(&h).as_deref(), Some("Grace Hopper"), "typing goes on after the paste");
}

/// Pasting into a field needs no click in it first.
#[test]
fn a_right_click_opens_the_field_to_paste_into() {
    let mut h = harness();
    let name = center(&h, "name");
    press(&mut h, name, PointerButton::Secondary);
    pick(&mut h, "Paste", "Grace");
    assert_eq!(typed(&h).as_deref(), Some("Grace"));
}

/// A check box has no text: its right click is the page's menu, as before.
#[test]
fn a_check_box_keeps_the_page_menu() {
    let mut h = harness();
    let agree = center(&h, "agree");
    press(&mut h, agree, PointerButton::Secondary);
    assert_eq!(row(&h, "Delete page"), Some(true));
}

/// The Menu key (here Shift+F10) opens the same menu, with no right click before it.
#[test]
fn the_menu_key_opens_the_text_menu_of_the_field_being_typed_in() {
    let mut h = harness();
    let name = center(&h, "name");
    press(&mut h, name, PointerButton::Primary);
    h.event(egui::Event::Text("Ada".into()));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    assert_eq!(row(&h, "Delete page"), None, "the text's menu, not the page's");
    pick(&mut h, "Select all", "");
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(4);
    pick(&mut h, "Paste", "Grace");
    assert_eq!(typed(&h).as_deref(), Some("Grace"));
}

/// A field past the first page, with other pages on screen around it: what is picked reaches the field.
#[test]
fn the_menu_of_a_field_on_a_later_page_reaches_its_text() {
    let pdf = pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] /DA (/Helv 0 Tf 0 g) >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 200] >>")
        .obj("<< /Type /Page /Parent 2 0 R >>")
        .obj("<< /Type /Page /Parent 2 0 R /Annots [6 0 R] >>")
        .obj("<< /Type /Page /Parent 2 0 R >>")
        .obj("<< /Type /Annot /Subtype /Widget /FT /Tx /T (later) /Rect [50 80 250 110] /P 4 0 R >>")
        .build();
    let (mut h, _) = clipboard_harness("later.pdf", pdf);
    h.state_mut().set_option(&egui::Context::default(), "zoom", "50").unwrap();
    h.run_steps(6);
    let visible = |h: &Harness<'static, PdfCraftApp>| (0..3).filter(|p| h.state().views[0].page_xform(*p).is_some()).count();
    assert_eq!(visible(&h), 3, "all three pages are on screen");
    let later = {
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        let f = doc.form.iter().find(|f| f.name == "later").unwrap();
        assert_eq!(f.widgets[0].page, Some(1), "the field is on page 2");
        pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[0], &doc.info, f, 0).unwrap().center()
    };
    press(&mut h, later, PointerButton::Primary);
    h.event(egui::Event::Text("Ada".into()));
    h.run_steps(2);
    press(&mut h, later, PointerButton::Secondary);
    pick(&mut h, "Select all", "");
    press(&mut h, later, PointerButton::Secondary);
    pick(&mut h, "Cut", "");
    assert_eq!(typed(&h).as_deref(), Some(""), "Select all, then Cut");
    press(&mut h, later, PointerButton::Secondary);
    pick(&mut h, "Paste", "Grace");
    assert_eq!(typed(&h).as_deref(), Some("Grace"));
}
