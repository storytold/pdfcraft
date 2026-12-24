//! Side panels: the Tools panel, the rail and the open side panel.

use crate::support::AppHarness as _;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::PdfCraftApp;

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

const WIDTH: f32 = 1400.0;
const NO_BOOKMARKS: &str = "This document has no bookmarks.";

fn harness_sized(size: egui::Vec2, setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(size).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
            setup(&mut app);
            app
        }
    });
    h.run_steps(6);
    h
}

fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    harness_sized(egui::vec2(WIDTH, 900.0), setup)
}

/// The rail's Bookmarks button.
fn rail(h: &Harness<'static, PdfCraftApp>) -> egui::Rect {
    h.get_by_role_and_label(Role::Button, "Bookmarks").rect()
}

fn side(h: &Harness<'static, PdfCraftApp>) -> egui::Rect {
    h.get_by_label(NO_BOOKMARKS).rect()
}

/// The Tools panel's All tools header button.
fn tools(h: &Harness<'static, PdfCraftApp>) -> egui::Rect {
    h.get_by_label("Expand all tools").rect()
}

/// The x of the dock divider next to the side panel, on its page side.
fn divider_x(h: &Harness<'static, PdfCraftApp>) -> f32 {
    let side_left = side(h).left();
    h.get_all_by_label("Resize panels")
        .map(|n| n.rect().center().x)
        .filter(|x| *x < side_left && *x > WIDTH / 2.0)
        .max_by(f32::total_cmp)
        .expect("the side panel has a divider")
}

#[test]
fn read_mode_shows_the_side_panel_without_tools() {
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "panel", "bookmarks").unwrap());
    h.set_option("mode", "read").unwrap();
    h.run_steps(4);
    assert!(h.query_by_label("Expand all tools").is_none());
    assert!(side(&h).right() < rail(&h).left() && side(&h).left() > WIDTH / 2.0);
    // The rail closes and opens it there too.
    h.get_by_role_and_label(Role::Button, "Bookmarks").click();
    h.run_steps(4);
    assert!(h.query_by_label(NO_BOOKMARKS).is_none());
    h.get_by_role_and_label(Role::Button, "Bookmarks").click();
    h.run_steps(4);
    assert!(side(&h).right() < rail(&h).left());
}

#[test]
fn a_dragged_width_is_remembered_across_restarts() {
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "panel", "bookmarks").unwrap());
    let before = divider_x(&h);
    let edge = egui::pos2(before, side(&h).center().y);
    h.hover_at(edge);
    h.run_steps(1);
    h.drag_at(edge);
    h.run_steps(1);
    for i in 1..=4 {
        h.hover_at(edge - egui::vec2(10.0 * i as f32, 0.0));
        h.run_steps(1);
    }
    h.drop_at(edge - egui::vec2(40.0, 0.0));
    h.run_steps(3);
    let dragged = divider_x(&h);
    assert!(dragged < before - 20.0, "dragging the divider left widens the panel: {before} -> {dragged}");
    let snapshot = h.state().settings_snapshot();
    let restored = harness(move |app| app.apply_settings(&snapshot));
    let after = divider_x(&restored);
    assert!((after - dragged).abs() <= 1.0, "{dragged} -> {after}");
}

#[test]
fn f4_toggles_the_side_panel_and_shift_f4_the_tools_panel() {
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "panel", "bookmarks").unwrap());
    h.get_by_label(NO_BOOKMARKS);
    h.key_press(egui::Key::F4);
    h.run_steps(3);
    assert!(h.query_by_label(NO_BOOKMARKS).is_none());
    // F4 again reopens the panel that was open, not the default.
    h.key_press(egui::Key::F4);
    h.run_steps(3);
    h.get_by_label(NO_BOOKMARKS);
    assert!(tools(&h).left() < WIDTH / 2.0);
    // Shift+F4 closes Tools and leaves the side panel alone.
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F4);
    h.run_steps(3);
    assert!(h.query_by_label("Expand all tools").is_none());
    h.get_by_label(NO_BOOKMARKS);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F4);
    h.run_steps(3);
    h.get_by_label("Expand all tools");
}

/// The Open button on the tab strip is in the interface language (#8960) and reads "Open", without the menu item's
/// ellipsis (#9220).
#[test]
fn the_open_button_on_the_tab_strip_is_in_the_interface_language() {
    if crate::support::skip_without_catalogs("the_open_button_on_the_tab_strip_is_in_the_interface_language") {
        return;
    }
    let de = pdfcraft_ui_egui::i18n::Lang::from_code("de").unwrap();
    // The button follows the file.open command's translation, not the generic "Open" string: its own `@id` row when
    // German has one, else the translation of its English label "Open…", as the menu item does.
    let label = pdfcraft_ui_egui::i18n::tr_id(de, "file.open", "Open…");
    let expected = label.strip_suffix('…').map_or(label, str::trim_end).to_owned();
    if expected == "Open" {
        eprintln!("skipping: German has no translation for the file.open command");
        return;
    }
    let mut h = harness(|_| {});
    h.set_option("language", "de").unwrap();
    h.run_steps(2);
    assert!(h.query_by_label(&expected).is_some(), "the Open button is in the interface language: {expected:?}");
    assert!(h.query_by_label("Open").is_none(), "the Open button is not in English when the translation exists");
}

/// Controls bound to a command show its name in the interface language, as its menu row does: a toolbar tool, a
/// navigation rail button and the All tools header's Collapse, a command only the app's catalog knows.
#[test]
fn command_bound_controls_are_in_the_interface_language() {
    use pdfcraft_ui_egui::i18n::{Lang, menu_label, set_current};
    if crate::support::skip_without_catalogs("command_bound_controls_are_in_the_interface_language") {
        return;
    }
    let german = |id: &str, english: &str| {
        set_current(Lang::from_code("de").unwrap());
        let label = menu_label(id, english);
        set_current(Lang::EN);
        label
    };
    let controls = [
        ("view.select_tool", "Select"),
        ("view.next_page", "Next page"),
        ("tools.expand", "Expand all tools"),
        ("tools.collapse", "Collapse all tools"),
    ];
    // A missing translation shows in English and is no failure.
    if let Some((_, english)) = controls.iter().find(|(id, english)| german(id, english) == *english) {
        eprintln!("skipping: German has no row for {english:?}");
        return;
    }
    let in_german = |h: &Harness<'static, PdfCraftApp>, id: &str, english: &str| {
        let label = german(id, english);
        assert!(h.query_all_by_role_and_label(Role::Button, &label).next().is_some(), "a {label:?} button");
        assert!(h.query_all_by_role_and_label(Role::Button, english).next().is_none(), "the {english:?} button is in English");
    };
    let mut h = harness(|_| {});
    h.set_option("language", "de").unwrap();
    h.run_steps(4);
    in_german(&h, "view.select_tool", "Select");
    in_german(&h, "view.next_page", "Next page");
    // Collapse shows in the expanded All tools view, which hides the toolbar.
    h.get_by_label(&german("tools.expand", "Expand all tools")).click();
    h.run_steps(3);
    in_german(&h, "tools.collapse", "Collapse all tools");
}

/// The toolbar drawer's Open Recent row is in the interface language while files are listed as recent. The runtime keys
/// a command's state by its id alone, so the last recent file's row is the one the drawer's row reads. File ▸ Open
/// Recent still lists the files by name.
#[test]
fn the_drawer_s_open_recent_row_is_in_the_interface_language_with_recent_files() {
    use pdfcraft_ui_egui::i18n::{Lang, menu_label, set_current, tr};
    if crate::support::skip_without_catalogs("the_drawer_s_open_recent_row_is_in_the_interface_language_with_recent_files") {
        return;
    }
    let de = Lang::from_code("de").unwrap();
    set_current(de);
    let open_recent = menu_label("file.open_recent", "Open Recent");
    set_current(Lang::EN);
    // A missing translation shows in English and is no failure.
    if open_recent == "Open Recent" {
        eprintln!("skipping: German has no row for \"Open Recent\"");
        return;
    }
    let mut h = harness(|app| {
        app.recent.extend(["first.pdf", "second.pdf"].map(|name| pdfcraft_ui_egui::RecentFile {
            name: name.into(),
            path: format!("/nowhere/{name}"),
            pages: 1,
            size: 0,
        }));
    });
    h.set_option("language", "de").unwrap();
    h.run_steps(4);
    // The drawer's search field, named for the search in either language.
    fn search<'a>(h: &'a Harness<'static, PdfCraftApp>) -> Option<egui_kittest::Node<'a>> {
        h.query_all_by(|n| n.role() == Role::TextInput && n.label().is_some_and(|l| ["search", "such"].iter().any(|w| l.to_lowercase().contains(w))))
            .next()
    }
    h.get_by_label(tr(de, "Edit toolbar")).click();
    h.run_steps(3);
    // The search finds the row by its English name too, and brings it into view.
    search(&h).expect("the drawer's search field").click();
    h.run_steps(2);
    search(&h).expect("the drawer's search field").type_text("Open Recent");
    h.run_steps(3);
    assert!(h.query_all_by_role_and_label(Role::ListItem, &open_recent).next().is_some(), "the drawer's {open_recent:?} row");
    assert!(h.query_all_by_role_and_label(Role::ListItem, "Open Recent").next().is_none(), "the drawer's Open Recent row is in English");
    h.get_by_label(tr(de, "Edit toolbar")).click();
    h.run_steps(3);
    let file = tr(de, "File");
    h.get_by(|n| n.role() == Role::MenuItem && n.label().is_some_and(|l| l.starts_with(file))).click();
    h.run_steps(2);
    crate::support::menu_row(&h, &open_recent).hover();
    h.run_steps(3);
    for name in ["first.pdf", "second.pdf"] {
        crate::support::menu_row(&h, name);
    }
}

/// Clicks the mode bar's tab for a workspace.
fn click_mode_tab(h: &mut Harness<'static, PdfCraftApp>, label: &str) {
    h.get_all_by_role_and_label(Role::Tab, label).find(|n| n.rect().bottom() < 120.0).expect("a mode tab").click();
    h.run_steps(4);
}

/// #8526: after the × closes Edit a PDF, clicking the Edit tab, already the workspace, opens the panel again
/// rather than leaving no way back but Shift+F4. With the panel open, the click leaves it open.
#[test]
fn the_current_mode_tab_reopens_its_closed_tool_panel() {
    let mut h = harness(|_| {});
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F4);
    h.run_steps(3);
    assert!(!h.state().left_open());
    click_mode_tab(&mut h, "All tools");
    h.get_by_label("Expand all tools");
    click_mode_tab(&mut h, "Edit");
    h.get_by_role_and_label(Role::Button, "Close Edit a PDF").click();
    h.run_steps(4);
    assert!(!h.state().left_open(), "the × closes the Edit a PDF panel");
    click_mode_tab(&mut h, "Edit");
    assert!(h.state().left_open(), "the Edit tab opens the closed panel again");
    h.get_by_role_and_label(Role::Button, "Close Edit a PDF");
    click_mode_tab(&mut h, "Edit");
    h.get_by_role_and_label(Role::Button, "Close Edit a PDF");
}

#[test]
fn keyboard_and_accessibility_reopen_the_current_tool_panel() {
    let mut h = harness(|_| {});
    click_mode_tab(&mut h, "Edit");
    for key in [Some(egui::Key::Enter), Some(egui::Key::Space), None] {
        h.get_by_role_and_label(Role::Button, "Close Edit a PDF").click();
        h.run_steps(4);
        assert!(!h.state().left_open());
        let tab = h.get_all_by_role_and_label(Role::Tab, "Edit").find(|n| n.rect().bottom() < 120.0).expect("Edit mode tab");
        assert_ne!(tab.accesskit_node().is_selected(), Some(true));
        if let Some(key) = key {
            tab.focus();
            h.run_steps(2);
            h.key_press(key);
        } else {
            tab.click_accesskit();
        }
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, "Close Edit a PDF");
        assert!(h.state().left_open());
        let tab = h.get_all_by_role_and_label(Role::Tab, "Edit").find(|n| n.rect().bottom() < 120.0).expect("Edit mode tab");
        assert_eq!(tab.accesskit_node().is_selected(), Some(true));
    }
}

/// Removes every `name` from the arrays of a serialized workspace.
fn without_panel(value: &mut serde_json::Value, name: &str) {
    match value {
        serde_json::Value::Array(items) => {
            items.retain(|v| v.as_str() != Some(name));
            items.iter_mut().for_each(|v| without_panel(v, name));
        }
        serde_json::Value::Object(map) => map.values_mut().for_each(|v| without_panel(v, name)),
        _ => {}
    }
}

#[test]
fn a_restored_dock_gains_the_properties_panel_and_keeps_its_arrangement() {
    use pdfcraft_ui_egui::side_panels::PanelId;
    let mut app = crate::control::new_app();
    let mut saved = serde_json::to_value(&*app.dock).unwrap();
    without_panel(&mut saved, "properties");
    assert!(!saved.to_string().contains("properties"), "the saved layout predates the panel");
    let mut settings = app.settings_snapshot();
    settings.dock.dock = Some(saved.to_string());
    app.apply_settings(&settings);
    assert!(app.dock.layout().contains(&PanelId::Properties), "added to the restored layout");
    assert!(app.dock.layout().contains(&PanelId::Comments), "the rest is kept");
}

#[test]
fn a_restored_dock_keeps_its_active_tab_when_it_gains_the_properties_panel() {
    use pdfcraft_ui_egui::{RightPanel, side_panels::PanelId};
    let mut app = crate::control::new_app();
    app.choose_right_panel(Some(RightPanel::Comments));
    assert_eq!(crate::support::right(&app), Some(RightPanel::Comments));
    let mut saved = serde_json::to_value(&*app.dock).unwrap();
    without_panel(&mut saved, "properties");
    let mut settings = app.settings_snapshot();
    settings.dock.dock = Some(saved.to_string());
    app.apply_settings(&settings);
    assert!(app.dock.layout().contains(&PanelId::Properties));
    assert_eq!(crate::support::right(&app), Some(RightPanel::Comments), "the tab the user left open stays active");
}

/// Minimizes the group holding `name` in a serialized workspace and shows its column as a full column, not icons.
fn minimize_group_of(value: &mut serde_json::Value, name: &str) {
    let holds = |group: &serde_json::Value| group["panels"].as_array().is_some_and(|p| p.iter().any(|v| v.as_str() == Some(name)));
    match value {
        serde_json::Value::Array(items) => items.iter_mut().for_each(|v| minimize_group_of(v, name)),
        serde_json::Value::Object(map) => {
            if let Some(groups) = map.get_mut("groups").and_then(|g| g.as_array_mut()).filter(|g| g.iter().any(holds)) {
                groups.iter_mut().filter(|g| holds(g)).for_each(|g| g["minimized"] = true.into());
                map.insert("iconic".into(), false.into());
                return;
            }
            map.values_mut().for_each(|v| minimize_group_of(v, name));
        }
        _ => {}
    }
}

#[test]
fn a_restored_minimized_side_group_stays_minimized_when_it_gains_the_properties_panel() {
    use pdfcraft_ui_egui::side_panels::PanelId;
    let mut app = crate::control::new_app();
    app.choose_right_panel(Some(pdfcraft_ui_egui::RightPanel::Comments));
    let mut saved = serde_json::to_value(&*app.dock).unwrap();
    without_panel(&mut saved, "properties");
    minimize_group_of(&mut saved, "comments");
    let mut settings = app.settings_snapshot();
    settings.dock.dock = Some(saved.to_string());
    app.apply_settings(&settings);
    let layout = app.dock.layout();
    let group = layout.place(&PanelId::Comments).and_then(|place| layout.group(&place)).expect("the side group");
    assert_eq!(group.active_panel(), Some(&PanelId::Comments), "the saved tab stays active");
    assert!(group.minimized, "the group the user minimized stays minimized");
}

/// #9961: a Planned group's banner names the chip rows actually show ("Coming soon"), not the
/// gone Ready chip, and leaves out the internal milestone name.
#[test]
fn a_planned_tool_groups_banner_names_the_coming_soon_chip() {
    // The harness starts in All tools with the Tools panel open. Protect is one of five Planned
    // groups; they share this banner (edit returns to its own panel first).
    let mut h = harness(|_| {});
    h.get_by_label("Protect a PDF").click();
    h.run_steps(4);
    assert!(h.query_by_label_contains("Items marked Coming soon are not available yet.").is_some(), "the banner names the Coming soon chip");
    // Notice exposes STATUS with ALERT/LABEL alternatives, so match on the label alone.
    let banner = h.get_by_label_contains("Items marked Coming soon are not available yet.");
    let label = banner.accesskit_node().label().unwrap_or_default();
    assert_eq!(label, "Items marked Coming soon are not available yet.", "no Ready marker and no milestone wording");
}
