//! The Layers panel's Layer Properties dialog, lock column and New Layer command.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::{LayerOutputState, LayerProperties};
use pdfcraft_ui_egui::PdfCraftApp;

use super::layer_actions::{build, harness_with, objects};

const ORDER: &str = "/Order [5 0 R 6 0 R]";

fn panel(app: &mut PdfCraftApp) {
    app.set_option(&egui::Context::default(), "panel", "layers").unwrap();
}

fn harness() -> Harness<'static, PdfCraftApp> {
    harness_with(super::layer_actions::fixture_with(ORDER), panel)
}

fn doc_id(h: &Harness<'static, PdfCraftApp>) -> pdfcraft_engine::DocId {
    h.state().views[0].id
}

fn props(h: &Harness<'static, PdfCraftApp>, layer: u32) -> LayerProperties {
    h.state().session.layer_properties(doc_id(h), (layer, 0)).unwrap()
}

fn names(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    h.state().session.get(doc_id(h)).unwrap().info.layers.iter().map(|l| l.name.clone()).collect()
}

fn undo_label(h: &Harness<'static, PdfCraftApp>) -> Option<String> {
    h.state().session.get(doc_id(h)).unwrap().can_undo().map(str::to_owned)
}

/// Opens the properties of the row named `name` from its context menu.
fn open_properties(h: &mut Harness<'static, PdfCraftApp>, name: &str) {
    h.get_by_role_and_label(Role::TreeItem, name).click_secondary();
    h.run_steps(2);
    h.get_by_role(Role::Menu).get_by_label("Layer Properties…").click();
    h.run_steps(3);
}

fn type_name(h: &mut Harness<'static, PdfCraftApp>, text: &str) {
    h.get_by_role_and_label(Role::TextInput, "Name").click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Delete);
    h.get_by_role_and_label(Role::TextInput, "Name").type_text(text);
    h.run_steps(2);
}

fn ok(h: &mut Harness<'static, PdfCraftApp>) {
    h.get_by_label("OK").click();
    h.run_steps(4);
}

#[test]
fn the_dialog_changes_every_property_in_one_undoable_edit() {
    let mut h = harness();
    open_properties(&mut h, "Red");
    // It opens on the file's own values.
    let start = props(&h, 5);
    assert_eq!((start.name.as_str(), start.visible, start.locked), ("Red", true, false));
    type_name(&mut h, "Crimson");
    h.get_by_label("Shown when the document opens").click();
    h.get_by_label("Locked (readers can't show or hide it)").click();
    h.get_by_role_and_label(Role::ComboBox, "Prints").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ListBoxOption, "Never").click();
    h.run_steps(2);
    ok(&mut h);
    let now = props(&h, 5);
    assert_eq!(now.name, "Crimson");
    assert!(!now.visible && now.locked);
    assert_eq!(now.print, LayerOutputState::Never);
    assert_eq!(now.export, LayerOutputState::WhenVisible);
    assert_eq!(undo_label(&h).as_deref(), Some("Layer properties"));
    // One undo puts back all of it, one redo applies all of it again.
    h.state_mut().undo(&egui::Context::default());
    h.run_steps(2);
    assert_eq!(props(&h, 5), start);
    h.state_mut().redo(&egui::Context::default());
    h.run_steps(2);
    assert_eq!(props(&h, 5), now);
}

#[test]
fn cancel_changes_nothing_and_so_does_ok_on_untouched_values() {
    let mut h = harness();
    open_properties(&mut h, "Red");
    type_name(&mut h, "Changed");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"]);
    assert_eq!(undo_label(&h).as_deref(), None);
    open_properties(&mut h, "Green");
    ok(&mut h);
    assert_eq!(undo_label(&h).as_deref(), None, "OK on what is already there is no edit");
    assert!(!h.state().session.get(doc_id(&h)).unwrap().dirty);
}

#[test]
fn an_empty_or_blank_name_cannot_be_accepted() {
    let mut h = harness();
    open_properties(&mut h, "Red");
    type_name(&mut h, "");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled(), "OK is off with an empty name");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"], "OK was refused, the dialog is still open");
    type_name(&mut h, "   ");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled(), "a blank name is as empty as none");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(names(&h), ["Red", "Green"]);
    h.get_by_label("Cancel").click();
    h.run_steps(2);
}

#[test]
fn a_repeated_name_is_allowed_with_a_warning() {
    let mut h = harness();
    open_properties(&mut h, "Red");
    type_name(&mut h, "Green");
    h.get_by_label("Another layer has this name.");
    ok(&mut h);
    assert_eq!(names(&h), ["Green", "Green"]);
}

#[test]
fn long_and_unicode_names_are_kept_and_saved() {
    let mut h = harness();
    let name = "Écran ☂ 图层 \u{1F600}";
    open_properties(&mut h, "Red");
    type_name(&mut h, &format!("  {name}  "));
    ok(&mut h);
    assert_eq!(names(&h)[0], name, "trimmed, and kept as typed");
    // The limit is on characters: 256 are accepted, 257 are refused.
    open_properties(&mut h, name);
    type_name(&mut h, &"é".repeat(257));
    h.get_by_label("A layer's name can have at most 256 characters.");
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
    type_name(&mut h, &"é".repeat(256));
    ok(&mut h);
    assert_eq!(names(&h)[0].chars().count(), 256);
    // Saved and reopened, the name and the state read back.
    let id = doc_id(&h);
    let bytes = h.state().session.save_bytes(id).unwrap().to_vec();
    h.state_mut().open_bytes(&egui::Context::default(), "again.pdf", None, bytes).unwrap();
    h.run_steps(3);
    let reopened = h.state().views.last().unwrap().id;
    assert_eq!(h.state().session.get(reopened).unwrap().info.layers[0].name.chars().count(), 256);
}

#[test]
fn locked_layers_show_a_lock_and_are_not_flipped_from_the_panel() {
    let mut objs = objects(ORDER);
    objs[0] = objs[0].replace("/OFF [6 0 R]", "/OFF [6 0 R] /Locked [5 0 R]");
    let mut h = harness_with(build(&objs), panel);
    let visible = |h: &Harness<'static, PdfCraftApp>| h.state().session.get(doc_id(h)).unwrap().info.layers[0].visible;
    assert!(visible(&h));
    h.get_by_label("Lock Red");
    // Neither the eye nor a click on the row hides a locked layer.
    h.get_by_label("Visibility Red").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TreeItem, "Red").click();
    h.run_steps(3);
    assert!(visible(&h));
    // The lock column unlocks it, as one undoable edit that is saved with the file.
    h.get_by_label("Lock Red").click();
    h.run_steps(3);
    assert!(!props(&h, 5).locked);
    assert_eq!(undo_label(&h).as_deref(), Some("Layer properties"));
    h.get_by_label("Visibility Red").click();
    h.run_steps(3);
    assert!(!visible(&h), "an unlocked layer flips as before");
}

#[test]
fn new_layer_is_added_from_the_panel_menu_and_undone() {
    let mut h = harness();
    h.get_by_label(craft::ui::docking::DockWords::default().panel_menu.as_str()).click();
    h.run_steps(2);
    h.get_by_label("New Layer…").click();
    h.run_steps(3);
    type_name(&mut h, "Welds");
    h.get_by_label("Shown when the document opens").click();
    h.get_by_label("Add").click();
    h.run_steps(4);
    assert_eq!(names(&h), ["Red", "Green", "Welds"]);
    let id = h.state().session.get(doc_id(&h)).unwrap().info.layers[2].id;
    let added = h.state().session.layer_properties(doc_id(&h), id).unwrap();
    assert!(!added.visible);
    assert_eq!(undo_label(&h).as_deref(), Some("New layer"));
    h.get_by_role_and_label(Role::TreeItem, "Welds");
    h.state_mut().undo(&egui::Context::default());
    h.run_steps(2);
    assert_eq!(names(&h), ["Red", "Green"]);
    h.state_mut().redo(&egui::Context::default());
    h.run_steps(2);
    assert_eq!(names(&h), ["Red", "Green", "Welds"]);
}

#[test]
fn the_view_auto_state_that_overrides_the_lists_is_what_the_dialog_shows_and_changes() {
    // Red is on by the lists but the View auto state hides it as the file opens.
    let mut objs = objects(ORDER);
    objs[0] = objs[0].replace("/OFF [6 0 R]", "/OFF [6 0 R] /AS [<< /Event /View /Category [/View] /OCGs [5 0 R] >>]");
    objs[4] = "<< /Type /OCG /Name (Red) /Usage << /View << /ViewState /OFF >> >> >>".into();
    let mut h = harness_with(build(&objs), panel);
    assert!(!props(&h, 5).visible);
    open_properties(&mut h, "Red");
    let checkbox = h.get_by_label("Shown when the document opens");
    assert_eq!(checkbox.accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    checkbox.click();
    ok(&mut h);
    assert!(props(&h, 5).visible, "the setting now wins over the view auto state");
    assert!(h.state().session.get(doc_id(&h)).unwrap().info.layers[0].visible, "and the eye agrees with it");
    let id = doc_id(&h);
    let bytes = h.state().session.save_bytes(id).unwrap().to_vec();
    h.state_mut().open_bytes(&egui::Context::default(), "again.pdf", None, bytes).unwrap();
    h.run_steps(3);
    let reopened = h.state().views.last().unwrap().id;
    assert!(h.state().session.get(reopened).unwrap().info.layers[0].visible, "and so it opens");
}

#[test]
fn the_dialog_is_reachable_and_closed_from_the_keyboard() {
    let mut h = harness();
    // Enter on a row opens its properties; Escape closes it without a change.
    h.get_by_role_and_label(Role::TreeItem, "Green").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    h.get_by_role_and_label(Role::TextInput, "Name");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "Name").is_none());
    assert_eq!(undo_label(&h).as_deref(), None);
    // Enter in the name field accepts it.
    open_properties(&mut h, "Green");
    type_name(&mut h, "Lime");
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(names(&h), ["Red", "Lime"]);
}

#[test]
fn the_panel_menu_opens_the_properties_of_the_selected_layer() {
    let mut h = harness();
    let menu = craft::ui::docking::DockWords::default().panel_menu;
    // With nothing selected it opens nothing.
    h.get_by_label(menu.as_str()).click();
    h.run_steps(2);
    h.get_by_label("Layer Properties…").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::TextInput, "Name").is_none());
    // Selecting a row (the eye flips with it) and choosing it opens that layer.
    h.get_by_role_and_label(Role::TreeItem, "Green").click();
    h.run_steps(3);
    h.get_by_label(menu.as_str()).click();
    h.run_steps(2);
    h.get_by_label("Layer Properties…").click();
    h.run_steps(3);
    type_name(&mut h, "Emerald");
    ok(&mut h);
    assert_eq!(names(&h), ["Red", "Emerald"]);
}

#[test]
fn a_change_to_the_document_while_the_dialog_is_open_discards_it() {
    let mut h = harness();
    open_properties(&mut h, "Red");
    type_name(&mut h, "Stale");
    h.state_mut().apply_edit(
        &egui::Context::default(),
        pdfcraft_engine::Edit::SetLayerProperties {
            layers: vec![(6, 0)],
            edit: pdfcraft_engine::LayerEdit { name: Some("Elsewhere".into()), ..Default::default() },
        },
    );
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::TextInput, "Name").is_none(), "the dialog closed itself");
    assert_eq!(names(&h), ["Red", "Elsewhere"]);
}

fn row_centre(h: &Harness<'static, PdfCraftApp>, name: &str) -> egui::Pos2 {
    h.get_by_role_and_label(Role::TreeItem, name).rect().center()
}

/// Presses `button` on the row named `name`, runs `held` frames with it down, then releases it.
fn press_and_release(h: &mut Harness<'static, PdfCraftApp>, name: &str, button: egui::PointerButton, held: usize) {
    let pos = row_centre(h, name);
    h.event(egui::Event::PointerMoved(pos));
    h.run_steps(2);
    let modifiers = egui::Modifiers::NONE;
    h.event(egui::Event::PointerButton { pos, button, pressed: true, modifiers });
    h.run_steps(held);
    h.event(egui::Event::PointerButton { pos, button, pressed: false, modifiers });
    h.run_steps(3);
}

fn shown(h: &Harness<'static, PdfCraftApp>) -> Vec<bool> {
    h.state().session.get(doc_id(h)).unwrap().info.layers.iter().map(|l| l.visible).collect()
}

#[test]
fn a_slow_right_click_or_middle_click_on_a_row_never_flips_its_layer() {
    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        for row in ["Red", "Green"] {
            let mut h = harness();
            assert_eq!(shown(&h), [true, false]);
            // The press and the release arrive in frames of their own, as with a real mouse.
            press_and_release(&mut h, row, button, 3);
            assert_eq!(shown(&h), [true, false], "{button:?} on {row} changed visibility");
            assert_eq!(undo_label(&h).as_deref(), None);
        }
    }
}

#[test]
fn a_slow_right_click_opens_the_menu_of_the_row_it_landed_on() {
    let mut h = harness();
    press_and_release(&mut h, "Green", egui::PointerButton::Secondary, 3);
    h.get_by_role(Role::Menu).get_by_label("Layer Properties…").click();
    h.run_steps(3);
    type_name(&mut h, "Emerald");
    ok(&mut h);
    assert_eq!(names(&h), ["Red", "Emerald"]);
    assert_eq!(shown(&h), [true, false]);
}

#[test]
fn ok_on_a_name_with_stray_spaces_leaves_it_as_it_was() {
    let mut objs = objects(ORDER);
    objs[4] = "<< /Type /OCG /Name (Red ) >>".into();
    let mut h = harness_with(build(&objs), panel);
    open_properties(&mut h, "Red");
    ok(&mut h);
    assert_eq!(undo_label(&h).as_deref(), None, "an untouched name is not rewritten");
}

#[test]
fn new_layer_from_a_row_menu_opens_the_dialog() {
    let mut h = harness();
    h.get_by_role_and_label(Role::TreeItem, "Green").click_secondary();
    h.run_steps(2);
    h.get_by_role(Role::Menu).get_by_label("New Layer…").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Name");
    assert!(h.query_by_label("Add").is_some());
}

#[test]
fn a_too_long_existing_name_does_not_block_the_other_settings() {
    let mut objs = objects(ORDER);
    let long = "é".repeat(257);
    objs[4] = format!("<< /Type /OCG /Name ({long}) >>");
    let mut h = harness_with(build(&objs), panel);
    open_properties(&mut h, &long);
    assert!(!h.get_by_label("OK").accesskit_node().is_disabled(), "the name is as the file has it");
    h.get_by_label("Locked (readers can't show or hide it)").click();
    ok(&mut h);
    let id = (5, 0);
    assert!(h.state().session.layer_properties(doc_id(&h), id).unwrap().locked);
    assert_eq!(names(&h)[0], long, "the name is left as it was");
    // A changed name keeps the limit.
    open_properties(&mut h, &long);
    type_name(&mut h, &"é".repeat(258));
    assert!(h.get_by_label("OK").accesskit_node().is_disabled());
}

#[test]
fn enter_after_an_eye_toggle_opens_the_properties_and_keeps_the_visibility() {
    let mut h = harness();
    assert_eq!(shown(&h), [true, false]);
    h.get_by_role_and_label(Role::TreeItem, "Green").click();
    h.run_steps(3);
    assert_eq!(shown(&h), [true, true], "the click flipped it");
    h.get_by_role_and_label(Role::TreeItem, "Green").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    h.get_by_role_and_label(Role::TextInput, "Name");
    assert_eq!(shown(&h), [true, true], "Enter does not undo a deliberate change");
}

#[test]
fn a_second_click_on_the_highlighted_row_leaves_its_layer_as_the_first_made_it() {
    let mut h = harness();
    assert_eq!(shown(&h), [true, false]);
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true], "the first click flipped it");
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true], "the second click on the same row changed nothing");
}

#[test]
fn a_press_on_the_highlighted_row_that_drags_away_leaves_its_layer_alone() {
    let mut h = harness();
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true]);
    let from = row_centre(&h, "Green");
    let to = row_centre(&h, "Red");
    let modifiers = egui::Modifiers::NONE;
    let button = egui::PointerButton::Primary;
    h.event(egui::Event::PointerMoved(from));
    h.run_steps(2);
    h.event(egui::Event::PointerButton { pos: from, button, pressed: true, modifiers });
    h.run_steps(2);
    h.event(egui::Event::PointerMoved(to));
    h.run_steps(3);
    h.event(egui::Event::PointerButton { pos: to, button, pressed: false, modifiers });
    h.run_steps(3);
    assert_eq!(shown(&h), [true, true], "a drag from the highlighted row changed visibility");
}

#[test]
fn a_click_on_a_row_after_the_lead_went_elsewhere_flips_it_again() {
    let mut h = harness();
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true]);
    // A right press on Red moves the lead there; the menu is dismissed without choosing.
    press_and_release(&mut h, "Red", egui::PointerButton::Secondary, 2);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert_eq!(shown(&h), [true, true]);
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, false], "Green was not the highlighted row, so the click flips it");
}

#[test]
fn passing_over_another_row_between_two_clicks_does_not_make_the_second_a_new_pick() {
    let mut h = harness();
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true]);
    h.event(egui::Event::PointerMoved(row_centre(&h, "Red")));
    h.run_steps(3);
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true], "the pointer visiting Red selected nothing");
}

#[test]
fn a_double_click_on_a_row_after_an_eye_toggle_keeps_what_the_eye_set() {
    let mut h = harness();
    assert_eq!(shown(&h), [true, false]);
    // Pick Green (the click flips it), then hide it again from the eye.
    press_and_release(&mut h, "Green", egui::PointerButton::Primary, 2);
    assert_eq!(shown(&h), [true, true]);
    h.get_by_label("Visibility Green").click();
    h.run_steps(3);
    assert_eq!(shown(&h), [true, false], "the eye hid it");
    let at = row_centre(&h, "Green");
    crate::support::input::double_click(&mut h, at);
    h.get_by_role_and_label(Role::TextInput, "Name");
    assert_eq!(shown(&h), [true, false], "opening the properties does not undo the eye");
}
