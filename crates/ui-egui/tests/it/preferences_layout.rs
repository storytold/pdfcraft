//! The Preferences dialog keeps OK in reach in a short window (#3557): the settings scroll, the
//! OK row does not.

use egui::Rect;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

fn harness(height: f32) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, height)).build_eframe(|_cc| {
        let mut app = PdfCraftApp::new();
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
    let [min_w, min_h] = pdfcraft_ui_egui::MIN_WINDOW_SIZE;
    for (width, height) in [(min_w, min_h), (560.0, min_h), (640.0, 700.0), (1000.0, 700.0)] {
        let mut h = Harness::builder().with_size(egui::vec2(width, height)).build_eframe(|_cc| {
            let mut app = PdfCraftApp::new();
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
    // A setting far down the list starts out below the visible settings; scrolling brings it in
    // between the title and the OK row, and OK did not move.
    let ok_before = h.get_by_label("OK").rect();
    let title = h.get_by(|n| n.role() == egui::accesskit::Role::Label && n.value().as_deref() == Some("Preferences")).rect();
    let far = h.get_by_label_contains("Enable Acrobat JavaScript").rect();
    assert!(far.min.y >= ok_before.min.y, "JavaScript setting starts out of sight: {far:?} vs OK {ok_before:?}");
    h.get_by_label_contains("Enable Acrobat JavaScript").scroll_to_me();
    h.run_steps(4);
    let far = h.get_by_label_contains("Enable Acrobat JavaScript").rect();
    assert!(far.min.y >= title.max.y && far.max.y <= ok_before.min.y, "JavaScript setting scrolled in between the title and OK: {far:?}");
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
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app
    });
    h.run_steps(4);
    h.state_mut().dialog = Some(pdfcraft_ui_egui::Dialog::Preferences);
    h.run_steps(3);
    let early = h.get_by_label("Right").rect();
    h.run_steps(8);
    let late = h.get_by_label("Right").rect();
    assert!((early.min.y - late.min.y).abs() <= 2.0 && (early.min.x - late.min.x).abs() <= 2.0, "{early:?} then {late:?}");
}

#[test]
fn a_very_tall_window_does_not_leave_a_blank_gap_above_ok() {
    // The settings are taller than 2 600 pt now; in a window taller than they are, the scroll area is not stretched
    // past them.
    const TALL: f32 = 4000.0;
    let mut h = harness(TALL);
    h.run_steps(6);
    let ok = h.get_by_label("OK").rect();
    let last = h.get_by_label_contains("Enable Acrobat JavaScript").rect();
    assert!(on_screen(ok, TALL) && on_screen(last, TALL), "{last:?} {ok:?}");
    assert!(ok.min.y - last.max.y < 120.0, "a gap of {} pt between the last setting and OK", ok.min.y - last.max.y);
}

#[test]
fn segmented_pill_controls_switch_modes_and_layouts() {
    let mut h = harness(900.0);
    // Switch workspace mode via segmented pill
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Convert").scroll_to_me();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Convert").click();
    h.run_steps(2);
    assert_eq!(h.state().default_mode, pdfcraft_ui_egui::Mode::Convert);

    let continuous_before = h.state().view_defaults.continuous;

    // Switch page layout via segmented pill
    h.get_by_label("Two-page view").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Two-page view").click();
    h.run_steps(2);
    assert_eq!(h.state().view_defaults.layout, pdfcraft_ui_egui::canvas::PageLayout::TwoUp);
    assert_eq!(h.state().view_defaults.continuous, continuous_before, "Two-page view retains continuous scrolling");

    // Switch continuous scrolling pill (can be combined with Two-page view)
    h.get_by_label("Continuous scrolling").click();
    h.run_steps(2);
    assert_eq!(h.state().view_defaults.continuous, !continuous_before);
    assert_eq!(h.state().view_defaults.layout, pdfcraft_ui_egui::canvas::PageLayout::TwoUp, "two-page continuous scrolling is supported");

    // Switch to single page mode (continuous setting remains independent)
    h.get_by_label("Single page").click();
    h.run_steps(2);
    assert_eq!(h.state().view_defaults.layout, pdfcraft_ui_egui::canvas::PageLayout::Single);
    assert_eq!(h.state().view_defaults.continuous, !continuous_before);

    // Switch tools panel side via segmented pill
    h.get_by_label("Left").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("Left").click();
    h.run_steps(2);
    assert_eq!(h.state().side_panels.tools_side, pdfcraft_ui_egui::side_panels::ToolsSide::Left);

    // Switch measurement units via segmented pill
    h.get_by_label("pt").scroll_to_me();
    h.run_steps(3);
    h.get_by_label("pt").click();
    h.run_steps(2);
    assert_eq!(h.state().units, pdfcraft_ui_egui::units::Unit::Points);
}

#[test]
fn search_settings_scans_and_highlights_in_situ_without_hiding_cards() {
    let mut h = harness(900.0);
    // Initially all card titles exist
    assert!(h.query_by_label("General & Interface").is_some());
    assert!(h.query_by_label("Comment").is_some());
    assert!(h.query_by_label("JavaScript").is_some());

    // Type "Hide hover" in search box
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("Hide hover");
    h.run_steps(4);

    // In browser-style search, cards are NOT hidden
    assert!(h.query_by_label("General & Interface").is_some());
    assert!(h.query_by_label("Comment").is_some());
    assert!(h.query_by_label("JavaScript").is_some());

    // The setting "Hide hover previews for highlights without comment text" is present and matched
    assert!(h.query_by_label("Hide hover previews for highlights without comment text").is_some());
    // Match badge displays 1 match
    assert!(h.query_by_label("1 match").is_some());

    // Clearing search clears match badge
    h.get_by_label("Clear search").click();
    h.run_steps(4);
    assert!(h.query_by_label("1 match").is_none());

    // Search for "javascript"
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("javascript");
    h.run_steps(4);

    // Cards remain visible and multiple matches are reported
    assert!(h.query_by_label("JavaScript").is_some());
    assert!(h.query_by_label("General & Interface").is_some());
    assert!(h.query_by_label_contains("matches").is_some());

    // Clearing search shows everything again
    h.get_by_label("Clear search").click();
    h.run_steps(4);
    assert!(h.query_by_label("General & Interface").is_some());
    assert!(h.query_by_label("Comment").is_some());
    assert!(h.query_by_label("JavaScript").is_some());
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

    // "Two-page view" is an option in Card 3 (Documents and view).
    // In a 480 pt window, it starts out below the visible scroll viewport.
    let opt_before = h.get_by_label("Two-page view").rect();
    assert!(opt_before.min.y >= ok.min.y, "Two-page option starts out below the visible viewport: {opt_before:?} vs OK {ok:?}");

    // Searching "Two-page" (which only occurs inside that segmented pill option)
    // auto-scrolls the matching option into the visible viewport between title and OK.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").click();
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings…").type_text("Two-page");
    h.run_steps(4);

    let opt_after = h.get_by_label("Two-page view").rect();
    assert!(
        opt_after.min.y >= title.max.y && opt_after.max.y <= ok.min.y,
        "Two-page option scrolled into visible scroll viewport: {opt_after:?} between title {title:?} and OK {ok:?}"
    );

    // Clear search and test a theme-card-only match
    h.get_by_label("Clear search").click();
    h.run_steps(4);

    // Search for "Dark theme" (which occurs only in the dark theme card in Card 2).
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
    let h = harness(2000.0);
    h.get_by_label("Interface text size");
    h.get_by_label("Reference preview size");
    h.get_by_label("Interface font");
    for face in ["Inter", "Ubuntu Light", "JetBrains Mono", "Hack"] {
        assert!(h.query_all_by_label(face).next().is_some(), "{face} is offered");
    }
    for percent in ["90%", "130%", "50%", "150%"] {
        assert!(h.query_all_by_label(percent).next().is_some(), "{percent} is offered");
    }
    let mut app = PdfCraftApp::new();
    (app.text_size, app.link_preview_size, app.ui_font) = (120, 150, pdfcraft_ui_egui::theme::UiFont::Ubuntu);
    let saved = app.persist();
    let mut restored = PdfCraftApp::new();
    restored.restore(&saved);
    assert_eq!((restored.text_size, restored.link_preview_size, restored.ui_font), (120, 150, pdfcraft_ui_egui::theme::UiFont::Ubuntu));
    let hostile = saved
        .replace("\"text_size\":120", "\"text_size\":400")
        .replace("\"link_preview_size\":150", "\"link_preview_size\":-3")
        .replace("\"ui_font\":\"ubuntu\"", "\"ui_font\":\"comic-sans\"");
    assert_ne!(hostile, saved, "the saved settings name both");
    let mut checked = PdfCraftApp::new();
    checked.restore(&hostile);
    assert_eq!((checked.text_size, checked.link_preview_size, checked.ui_font), (100, 100, pdfcraft_ui_egui::theme::UiFont::Inter));
}

/// The same three as view options (the command line and the control channel), checked.
#[test]
fn text_size_preview_size_and_font_are_view_options() {
    let mut app = PdfCraftApp::new();
    app.set_option("ui-font", "hack").unwrap();
    app.set_option("text-size", "110%").unwrap();
    app.set_option("link-preview-size", "75").unwrap();
    assert_eq!((app.ui_font, app.text_size, app.link_preview_size), (pdfcraft_ui_egui::theme::UiFont::Hack, 110, 75));
    for (key, bad) in [("ui-font", "comic-sans"), ("text-size", "115"), ("link-preview-size", "500%")] {
        let e = app.set_option(key, bad).unwrap_err();
        assert!(e.contains("must be one of"), "{key}: {e}");
    }
    assert_eq!((app.ui_font, app.text_size, app.link_preview_size), (pdfcraft_ui_egui::theme::UiFont::Hack, 110, 75), "a refusal changes nothing");
}
