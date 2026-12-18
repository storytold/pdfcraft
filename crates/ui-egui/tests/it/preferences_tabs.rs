//! Preferences as tabs (a list on the left, the chosen tab's settings on the right), the search
//! over every tab, drop-down lists for settings with several values, and the Reference preview
//! group.

use egui::Key;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pidf_ui_egui::PiDFApp;

const TABS: [&str; 7] = ["General & Interface", "Appearance", "Documents and view", "Comment", "Fill & Sign", "JavaScript", "Customisation"];

fn harness() -> Harness<'static, PiDFApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 900.0)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.set_option("dialog", "preferences").unwrap();
        app
    });
    h.run_steps(6);
    h
}

fn tab<'h>(h: &'h Harness<'static, PiDFApp>, label: &'h str) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(Role::Tab, label)
}

fn selected_tab(h: &Harness<'static, PiDFApp>) -> Vec<String> {
    h.query_all_by_role(Role::Tab).filter(|n| n.accesskit_node().is_selected() == Some(true)).filter_map(|n| n.accesskit_node().label()).collect()
}

/// The tabs, in order, as a tab list; one is chosen at a time, and its settings show.
#[test]
fn preferences_is_a_list_of_tabs_beside_the_chosen_tabs_settings() {
    let mut h = harness();
    let list = h.get_by_role(Role::TabList);
    assert_eq!(list.accesskit_node().label().as_deref(), Some("Preferences"));
    let labels: Vec<String> = h.query_all_by_role(Role::Tab).filter_map(|n| n.accesskit_node().label()).collect();
    assert_eq!(labels, TABS);
    assert_eq!(selected_tab(&h), ["General & Interface"]);
    let x = tab(&h, "General & Interface").rect().right();
    assert!(h.get_by_label("Interface language").rect().left() > x, "the settings are right of the tabs");
    assert!(h.query_by_label("Units").is_none(), "only the chosen tab's settings show");
    tab(&h, "Documents and view").click();
    h.run_steps(3);
    assert_eq!(selected_tab(&h), ["Documents and view"]);
    h.get_by_role_and_label(Role::ComboBox, "Units");
    assert!(h.query_by_label("Interface language").is_none());
}

/// The arrow keys move between tabs and the tab reached is chosen; so are Enter and Space on the
/// tab with the keyboard focus.
#[test]
fn the_tabs_work_from_the_keyboard() {
    let mut h = harness();
    tab(&h, "General & Interface").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(selected_tab(&h), ["Appearance"]);
    assert!(tab(&h, "Appearance").accesskit_node().is_focused(), "the focus moves with the tab");
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(selected_tab(&h), ["Documents and view"]);
    h.key_press(Key::ArrowUp);
    h.run_steps(3);
    assert_eq!(selected_tab(&h), ["Appearance"]);
    // Choose with Space or Enter.
    tab(&h, "Comment").focus();
    h.run_steps(3);
    h.key_press(Key::Space);
    h.run_steps(3);
    assert_eq!(selected_tab(&h), ["Comment"]);
    tab(&h, "JavaScript").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(selected_tab(&h), ["JavaScript"]);
}

/// The chosen tab is shown again when Preferences opens again, until PiDF quits.
#[test]
fn the_chosen_tab_is_remembered_for_the_session() {
    let mut h = harness();
    tab(&h, "Fill & Sign").click();
    h.run_steps(3);
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert!(h.state().dialog.is_none());
    h.state_mut().set_option("dialog", "preferences").unwrap();
    h.run_steps(4);
    assert_eq!(selected_tab(&h), ["Fill & Sign"]);
    // Not saved: a new run starts on the first tab.
    let saved = h.state().persist();
    assert!(!saved.contains("Fill & Sign") && !saved.to_lowercase().contains("preferences_tab"));
}

fn search(h: &mut Harness<'static, PiDFApp>, text: &str) {
    h.get_by_label("Search settings…").click();
    h.run_steps(2);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(4);
}

/// A query that occurs only in another tab shows that tab, the field counts the matches in every
/// tab, and the list under the field names each match with its tab.
#[test]
fn the_search_finds_settings_in_every_tab() {
    let mut h = harness();
    search(&mut h, "units");
    assert_eq!(selected_tab(&h), ["Documents and view"], "the tab Units is in");
    h.get_by_role_and_label(Role::ComboBox, "Units");
    h.get_by_label("Documents and view › Units");
    // Every tab's settings are searched: one in each of three tabs.
    for (query, tab_name, text) in [
        ("acrobat javascript", "JavaScript", "Enable Acrobat JavaScript"),
        ("name on new", "Comment", "Name on new comments"),
        ("gamma", "Customisation", "Gamma"),
        ("title bar", "General & Interface", "Use system title bar"),
    ] {
        h.get_by_label("Search settings…").click();
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text(query.into()));
        h.run_steps(4);
        h.get_by_label(&format!("{tab_name} › {text}"));
    }
}

/// Choosing a result in the list, with the keyboard or a click, shows its tab.
#[test]
fn choosing_a_search_result_shows_its_tab() {
    let mut h = harness();
    search(&mut h, "scroll");
    // Down to the first result, Enter.
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(selected_tab(&h), ["Documents and view"]);
    // A click on a result in a tab other than the first one the query is in.
    h.get_by_label("Search settings…").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("page".into()));
    h.run_steps(4);
    assert_eq!(selected_tab(&h), ["Documents and view"], "the tab shown has the query too, so it stays");
    h.get_by_label("Customisation › Page background").scroll_to_me();
    h.run_steps(2);
    h.get_by_label("Customisation › Page background").click();
    h.run_steps(4);
    assert_eq!(selected_tab(&h), ["Customisation"]);
}

/// Settings with several values are drop-down lists named by their label, which a keyboard opens
/// and sets; no row of pill buttons is left in any tab. On/off settings stay check boxes.
#[test]
fn several_values_are_a_drop_down_list() {
    let mut h = harness();
    for name in TABS {
        tab(&h, name).click();
        h.run_steps(3);
        // The Light and Dark theme cards are pictures to pick from, not a row of pills.
        let pills = h.query_all_by_role(Role::RadioButton).filter(|n| !n.accesskit_node().label().is_some_and(|l| l.ends_with(" theme"))).count();
        assert_eq!(pills, 0, "{name} has no pill choices");
    }
    tab(&h, "General & Interface").click();
    h.run_steps(3);
    for label in ["Interface language", "Interface size", "Tools panel side", "Navigation rail side", "Animation effects"] {
        h.get_by_role_and_label(Role::ComboBox, label);
    }
    tab(&h, "Documents and view").click();
    h.run_steps(3);
    for label in ["Default page display", "Default zoom", "Units", "Reference preview size", "Scroll speed (mouse wheel and arrow keys)"] {
        h.get_by_role_and_label(Role::ComboBox, label);
    }
    h.get_by_role_and_label(Role::CheckBox, "Continuous scrolling");
    // From the keyboard: focus Units, Space opens it, Tab reaches its values, Enter picks one.
    assert_eq!(h.state().units, pidf_ui_egui::units::Unit::Inches);
    h.get_by_role_and_label(Role::ComboBox, "Units").scroll_to_me();
    h.run_steps(4);
    h.get_by_role_and_label(Role::ComboBox, "Units").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.get_by_label("mm").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().units, pidf_ui_egui::units::Unit::Millimetres);
    // And with a click.
    h.get_by_role_and_label(Role::ComboBox, "Scroll speed (mouse wheel and arrow keys)").click();
    h.run_steps(3);
    h.get_by_label("Fast").click();
    h.run_steps(3);
    assert_eq!(h.state().scroll_speed, pidf_ui_egui::scroll_speed::ScrollSpeed::Fast);
    tab(&h, "Appearance").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::ComboBox, "Interface text size").click();
    h.run_steps(3);
    h.get_by_label("120%").click();
    h.run_steps(3);
    assert_eq!(h.state().text_size, 120);
    h.get_by_role_and_label(Role::ComboBox, "Appearance mode");
}

/// Documents and view ▸ Reference preview: the preview on hover, its size and the inferred
/// references, under one heading, set in from it.
#[test]
fn the_reference_preview_settings_are_one_group() {
    let mut h = harness();
    tab(&h, "Documents and view").click();
    h.run_steps(3);
    let heading = h.get_by_label("Reference preview").rect();
    let members = [
        h.get_by_role_and_label(Role::CheckBox, "Show a reference preview when the pointer rests on a link").rect(),
        h.get_by_role_and_label(Role::ComboBox, "Reference preview size").rect(),
        h.get_by_role_and_label(Role::CheckBox, "Also preview references the text names without a link (inferred)").rect(),
    ];
    let next = h.get_by_role_and_label(Role::ComboBox, "Scroll speed (mouse wheel and arrow keys)").rect();
    for member in members {
        assert!(member.top() > heading.bottom() - 0.5 && member.bottom() < next.top(), "{member:?} is under the heading, before Scroll speed");
    }
    assert!(members[0].left() > heading.left() + 8.0, "the group is set in from its heading");
    // They still set what they set.
    assert!(h.state().link_preview_hover);
    h.get_by_role_and_label(Role::CheckBox, "Show a reference preview when the pointer rests on a link").scroll_to_me();
    // The settings scroll with an animation: let it end before clicking.
    h.run_steps(30);
    h.get_by_role_and_label(Role::CheckBox, "Show a reference preview when the pointer rests on a link").click();
    h.run_steps(2);
    assert!(!h.state().link_preview_hover);
}
