//! The Preferences dialog keeps OK in reach in a short window (#3557): the settings scroll, the
//! OK row does not.

use egui::Rect;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pidf_ui_egui::PiDFApp;

fn harness(height: f32) -> Harness<'static, PiDFApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, height)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.set_option("dialog", "preferences").unwrap();
        app
    });
    h.run_steps(6);
    h
}

fn on_screen(rect: Rect, height: f32) -> bool {
    rect.min.x >= 0.0 && rect.min.y >= 0.0 && rect.max.x <= 1000.0 && rect.max.y <= height
}

#[test]
fn ok_is_on_screen_without_scrolling_at_any_window_height() {
    // From a short laptop window to a tall monitor, the settings never fit the short ones. 173 is
    // the smallest window (520 pt) at the largest interface size (300%), 208 is 250%.
    for height in [173.0, 208.0, 260.0, 420.0, 480.0, 560.0, 700.0, 900.0, 1100.0] {
        let h = harness(height);
        let ok = h.get_by_label("OK").rect();
        assert!(on_screen(ok, height), "{height}: OK at {ok:?} is off the {height} pt window");
        let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
        assert!(on_screen(title, height), "{height}: the title at {title:?} is off the window");
        // The OK row sits below the scrolled settings, never over them: the settings' last visible
        // row ends above it. The title is above everything.
        assert!(title.max.y < ok.min.y, "{height}: title {title:?} above OK {ok:?}");
    }
}

/// From the smallest window the app allows (`MIN_WINDOW_SIZE`, 480 pt wide) up, Preferences
/// fits side to side: the dialog's card, its title, the search field and OK are all inside the
/// window, never cut off at the left edge. Rows too wide for a narrow window scroll sideways
/// inside the dialog instead, and stay reachable.
#[test]
fn preferences_fit_the_width_of_a_narrow_window() {
    let [min_w, min_h] = pidf_ui_egui::MIN_WINDOW_SIZE;
    for (width, height) in [(min_w, min_h), (560.0, min_h), (640.0, 700.0), (1000.0, 700.0)] {
        let mut h = Harness::builder().with_size(egui::vec2(width, height)).build_eframe(|_cc| {
            let mut app = PiDFApp::new();
            app.set_option("language", "en").unwrap();
            app.set_option("dialog", "preferences").unwrap();
            app
        });
        h.run_steps(6);
        let inside = |r: Rect| r.min.x >= -0.5 && r.max.x <= width + 0.5 && r.min.y >= -0.5 && r.max.y <= height + 0.5;
        let card = h.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("dialog").with("card"))).expect("the dialog's card is recorded");
        assert!(inside(card), "{width}x{height}: the dialog card {card:?} runs off the window");
        let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
        assert!(inside(title), "{width}x{height}: the title at {title:?} is off the window");
        let search = h.get_by_label("Search settings…").rect();
        assert!(inside(search), "{width}x{height}: the search field at {search:?} is off the window");
        let ok = h.get_by_label("OK").rect();
        assert!(inside(ok), "{width}x{height}: OK at {ok:?} is off the window");
        // The widest row (the theme cards) can be brought into view.
        crate::support::preferences_tab(&mut h, "Appearance");
        h.get_by_label("Dark theme").scroll_to_me();
        h.run_steps(4);
        let dark = h.get_by_label("Dark theme").rect();
        assert!(
            dark.min.x >= card.min.x - 0.5 && dark.max.x <= card.max.x + 0.5,
            "{width}x{height}: Dark theme at {dark:?} can't be reached inside {card:?}"
        );
    }
}

#[test]
fn ok_closes_the_dialog_in_a_short_window_and_the_settings_still_scroll() {
    let mut h = harness(480.0);
    crate::support::preferences_tab(&mut h, "Documents and view");
    // A setting far down the tab starts out below the visible settings; scrolling brings it in
    // between the title and the OK row, and OK did not move.
    let ok_before = h.get_by_label("OK").rect();
    let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
    let far = h.get_by_label_contains("Invert middle-button drag").rect();
    assert!(far.min.y >= ok_before.min.y, "the last setting starts out of sight: {far:?} vs OK {ok_before:?}");
    h.get_by_label_contains("Invert middle-button drag").scroll_to_me();
    h.run_steps(4);
    let far = h.get_by_label_contains("Invert middle-button drag").rect();
    assert!(far.min.y >= title.max.y && far.max.y <= ok_before.min.y, "the last setting scrolled in between the title and OK: {far:?}");
    assert_eq!(h.get_by_label("OK").rect(), ok_before, "OK stays put while the settings scroll");
    assert!(h.state().dialog.is_some());
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert!(h.state().dialog.is_none(), "OK closes Preferences");
}

#[test]
fn the_dialog_opens_at_its_full_size_and_does_not_grow_afterwards() {
    // With OK outside the scroll, the scroll area started from what the modal offered, which
    // grew some 45 pt a frame for ten frames: the dialog opened small and stretched, and clicks
    // in its first frames landed on controls that were still moving.
    for height in [260.0, 560.0, 900.0] {
        let mut h = harness(height);
        let settled = (
            h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect(),
            h.get_by_label("OK").rect(),
        );
        h.run_steps(8);
        let later = (
            h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect(),
            h.get_by_label("OK").rect(),
        );
        assert_eq!(settled, later, "{height}: the dialog moved after it had been shown for six frames");
    }
    // And it is in place within a few frames of opening, for the first click: a frame or two of
    // settling is fine, ten frames of stretching is not.
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app
    });
    h.run_steps(4);
    h.state_mut().dialog = Some(pidf_ui_egui::Dialog::Preferences);
    h.run_steps(3);
    let early = h.get_by_label("Tools panel side").rect();
    h.run_steps(8);
    let late = h.get_by_label("Tools panel side").rect();
    assert!((early.min.y - late.min.y).abs() <= 2.0 && (early.min.x - late.min.x).abs() <= 2.0, "{early:?} then {late:?}");
}

#[test]
fn a_very_tall_window_does_not_stretch_the_dialog() {
    // In a window taller than the settings, the dialog keeps its own height rather than stretch
    // to the window with a blank gap above OK; every tab has the same height.
    const TALL: f32 = 4000.0;
    let mut h = harness(TALL);
    h.run_steps(6);
    let ok = h.get_by_label("OK").rect();
    let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
    assert!(on_screen(ok, TALL) && ok.min.y - title.max.y < 800.0, "{title:?} {ok:?}");
    for tab in ["Documents and view", "JavaScript", "Customisation"] {
        crate::support::preferences_tab(&mut h, tab);
        assert_eq!(h.get_by_label("OK").rect(), ok, "{tab}: the dialog keeps its size");
    }
}

#[test]
fn drop_down_lists_switch_modes_and_layouts() {
    use egui::accesskit::Role;
    let mut h = harness(900.0);
    let pick = |h: &mut Harness<'static, PiDFApp>, list: &str, value: &str| {
        h.get_by_role_and_label(Role::ComboBox, list).click();
        h.run_steps(3);
        h.get_by_label(value).click();
        h.run_steps(3);
    };
    crate::support::preferences_tab(&mut h, "Documents and view");
    pick(&mut h, "Default workspace mode", "Convert");
    assert_eq!(h.state().default_mode, pidf_ui_egui::Mode::Convert);
    let continuous_before = h.state().view_defaults.continuous;
    pick(&mut h, "Default page display", "Two-page view");
    assert_eq!(h.state().view_defaults.layout, pidf_ui_egui::canvas::PageLayout::TwoUp);
    assert_eq!(h.state().view_defaults.continuous, continuous_before, "Two-page view retains continuous scrolling");
    // Continuous scrolling is on or off: a check box, which can be combined with Two-page view.
    h.get_by_role_and_label(Role::CheckBox, "Continuous scrolling").click();
    h.run_steps(2);
    assert_eq!(h.state().view_defaults.continuous, !continuous_before);
    assert_eq!(h.state().view_defaults.layout, pidf_ui_egui::canvas::PageLayout::TwoUp, "two-page continuous scrolling is supported");
    pick(&mut h, "Default page display", "Single page");
    assert_eq!(h.state().view_defaults.layout, pidf_ui_egui::canvas::PageLayout::Single);
    assert_eq!(h.state().view_defaults.continuous, !continuous_before);
    pick(&mut h, "Units", "pt");
    assert_eq!(h.state().units, pidf_ui_egui::units::Unit::Points);
    crate::support::preferences_tab(&mut h, "General & Interface");
    pick(&mut h, "Tools panel side", "Left");
    assert_eq!(h.state().side_panels.tools_side, pidf_ui_egui::side_panels::ToolsSide::Left);
}

#[test]
fn search_settings_counts_matches_in_every_tab_and_keeps_the_tabs() {
    let mut h = harness(900.0);
    let tabs = |h: &Harness<'static, PiDFApp>| h.query_all_by_role(egui::accesskit::Role::Tab).count();
    assert_eq!(tabs(&h), 7);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("Hide hover");
    h.run_steps(4);
    // The tabs stay; the one the setting is in shows, the setting highlighted.
    assert_eq!(tabs(&h), 7);
    assert!(h.query_by_label("Hide hover previews for highlights without comment text").is_some());
    assert!(h.query_by_label("1 match").is_some());
    h.get_by_label("Clear search").click();
    h.run_steps(4);
    assert!(h.query_by_label("1 match").is_none());
    // A word in several settings: the count is every tab's.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("javascript");
    h.run_steps(4);
    assert!(h.query_by_label("Enable Acrobat JavaScript").is_some());
    assert!(h.query_by_label_contains("matches").is_some());
    h.get_by_label("Clear search").click();
    h.run_steps(4);
    assert_eq!(tabs(&h), 7);
}

#[test]
fn preferences_dialog_scrollbar_spacing_and_controls() {
    let h = harness(600.0);
    let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
    let search = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").rect();
    let ok = h.get_by_label("OK").rect();
    assert!(on_screen(ok, 600.0));
    // Header title and search box are vertically aligned
    assert!((title.center().y - search.center().y).abs() <= 2.0);
    // Search box right edge is aligned within the dialog
    assert!(search.max.x <= ok.max.x);
}

#[test]
fn search_scrolls_option_only_and_theme_card_matches_into_visible_viewport() {
    let mut h = harness(480.0);
    let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
    let ok = h.get_by_label("OK").rect();
    // "Two-page view" is a value of Documents and view ▸ Default page display: searching for it
    // shows that tab and scrolls the list that offers it into view between the title and OK.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("Two-page");
    h.run_steps(4);
    let list = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Default page display").rect();
    assert!(list.min.y >= title.max.y && list.max.y <= ok.min.y, "{list:?} between title {title:?} and OK {ok:?}");
    h.get_by_label("Clear search").click();
    h.run_steps(4);
    // "Dark theme" occurs only on the dark theme card, in Appearance.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("Dark theme");
    h.run_steps(4);
    let dark_card = h.get_by_label("Dark theme").rect();
    assert!(
        dark_card.min.y >= title.max.y && dark_card.max.y <= ok.min.y,
        "Dark theme card scrolled into visible viewport: {dark_card:?} between title {title:?} and OK {ok:?}"
    );
}

/// Appearance ▸ Interface text size and font, and Documents and view ▸ Reference preview size, are in the
/// dialog, saved and restored; a saved size the dialog doesn't offer is 100% again.
#[test]
fn text_size_preview_size_and_font_are_offered_saved_and_checked() {
    use egui::accesskit::Role;
    let mut h = harness(2000.0);
    let offers = |h: &mut Harness<'static, PiDFApp>, list: &str, values: &[&str]| {
        h.get_by_role_and_label(Role::ComboBox, list).scroll_to_me();
        h.run_steps(20);
        h.get_by_role_and_label(Role::ComboBox, list).click();
        h.run_steps(3);
        for value in values {
            assert!(h.query_all_by_label(value).next().is_some(), "{list} offers {value}");
        }
        // A second click puts the list away.
        h.get_by_role_and_label(Role::ComboBox, list).click();
        h.run_steps(3);
    };
    crate::support::preferences_tab(&mut h, "Appearance");
    offers(&mut h, "Interface text size", &["90%", "100%", "110%", "120%", "130%"]);
    offers(&mut h, "Interface font", &["Inter", "Ubuntu Light", "JetBrains Mono", "Hack"]);
    crate::support::preferences_tab(&mut h, "Documents and view");
    offers(&mut h, "Reference preview size", &["50%", "75%", "100%", "125%", "150%"]);
    let mut app = PiDFApp::new();
    (app.text_size, app.link_preview_size, app.ui_font) = (120, 150, pidf_ui_egui::theme::UiFont::Ubuntu);
    let saved = app.persist();
    let mut restored = PiDFApp::new();
    restored.restore(&saved);
    assert_eq!((restored.text_size, restored.link_preview_size, restored.ui_font), (120, 150, pidf_ui_egui::theme::UiFont::Ubuntu));
    let hostile = saved
        .replace("\"text_size\":120", "\"text_size\":400")
        .replace("\"link_preview_size\":150", "\"link_preview_size\":-3")
        .replace("\"ui_font\":\"ubuntu\"", "\"ui_font\":\"comic-sans\"");
    assert_ne!(hostile, saved, "the saved settings name both");
    let mut checked = PiDFApp::new();
    checked.restore(&hostile);
    assert_eq!((checked.text_size, checked.link_preview_size, checked.ui_font), (100, 100, pidf_ui_egui::theme::UiFont::Inter));
}

/// The same three as view options (the command line and the control channel), checked.
#[test]
fn text_size_preview_size_and_font_are_view_options() {
    let mut app = PiDFApp::new();
    app.set_option("ui-font", "hack").unwrap();
    app.set_option("text-size", "110%").unwrap();
    app.set_option("link-preview-size", "75").unwrap();
    assert_eq!((app.ui_font, app.text_size, app.link_preview_size), (pidf_ui_egui::theme::UiFont::Hack, 110, 75));
    for (key, bad) in [("ui-font", "comic-sans"), ("text-size", "115"), ("link-preview-size", "500%")] {
        let e = app.set_option(key, bad).unwrap_err();
        assert!(e.contains("must be one of"), "{key}: {e}");
    }
    assert_eq!((app.ui_font, app.text_size, app.link_preview_size), (pidf_ui_egui::theme::UiFont::Hack, 110, 75), "a refusal changes nothing");
}
