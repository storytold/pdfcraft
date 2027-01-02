//! Preferences rows wait in the window's draft: OK applies them, Escape drops them.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
// PLAN: assumed public `pdfcraft_ui_egui::{Mode, units::Unit}` and `craft::theme::selection::MotionChoice` for tests
use craft::theme::selection::MotionChoice;
use pdfcraft_ui_egui::units::Unit;
use pdfcraft_ui_egui::{Mode, PdfCraftApp, side_panels};

const PDF: &[u8] = include_bytes!("../data/form.pdf");

type H = Harness<'static, PdfCraftApp>;

/// One row edit and the app state it must produce once applied.
struct Case {
    name: &'static str,
    page: &'static str,
    edit: fn(&mut H),
    applied: fn(&PdfCraftApp) -> bool,
}

fn harness() -> H {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, PDF.to_vec()).unwrap();
            app.recent.extend((0..5).map(|n| pdfcraft_ui_egui::RecentFile {
                name: format!("{n}.pdf"),
                path: format!("/nowhere/{n}.pdf"),
                pages: 1,
                size: 0,
            }));
            app
        }
    });
    h.run_steps(4);
    h
}

/// Whether the Preferences window is on screen: its search field shows while it is open.
fn preferences_shown(h: &H) -> bool {
    h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Search settings").is_some()
}

#[test]
fn preferences_opens_centred_inside_the_current_window() {
    let mut h = harness();
    // Exercise the desktop path, where a dialog may request its own OS window.
    h.ctx.set_embed_viewports(false);
    for size in [egui::vec2(1400.0, 900.0), egui::vec2(900.0, 650.0)] {
        h.set_size(size);
        h.run_steps(2);
        h.state_mut().open_preferences();
        h.run_steps(5);

        let dialog = h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Preferences").rect();
        let window = h.ctx.viewport_rect();
        assert!(window.contains_rect(dialog), "Preferences must fit in the window: {dialog:?} in {window:?}");
        assert!((dialog.center() - window.center()).length() < 3.0, "Preferences must open at the window centre: {dialog:?} in {window:?}");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!preferences_shown(&h));
    }
}

fn click(h: &mut H, label: &str) {
    // The shown page scrolls: bring the row into view first.
    h.get_by(|node| {
        !node.is_hidden()
            && !matches!(node.role(), egui::accesskit::Role::Label | egui::accesskit::Role::Group)
            && node.label().as_deref() == Some(label)
    })
    .scroll_to_me();
    h.run_steps(3);
    h.get_by(|node| {
        !node.is_hidden()
            && !matches!(node.role(), egui::accesskit::Role::Label | egui::accesskit::Role::Group)
            && node.label().as_deref() == Some(label)
    })
    .click();
    h.run_steps(3);
}

/// Clicks the first radio button named `label`, for a choice shown in more than one list.
fn click_first_radio(h: &mut H, label: &str) {
    let named = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        !node.is_hidden() && node.role() == egui::accesskit::Role::RadioButton && node.label().as_deref() == Some(label)
    };
    h.query_all_by(named).next().expect("the radio button").scroll_to_me();
    h.run_steps(3);
    h.query_all_by(named).next().expect("the radio button").click();
    h.run_steps(3);
}

/// Picks `option` of the choice row `row`: a short choice is a row of segments (a radio group), a long one a
/// drop-down whose options show once it opens.
fn choose(h: &mut H, row: &str, option: &str) {
    use egui::accesskit::Role;
    if h.query_by_role_and_label(Role::RadioGroup, row).is_some() {
        h.get_by_role_and_label(Role::RadioGroup, row).scroll_to_me();
        h.run_steps(3);
        h.get_by_role_and_label(Role::RadioGroup, row).get_by_label(option).click();
        h.run_steps(3);
    } else {
        click(h, row);
        click(h, option);
    }
}

/// Replaces the text of the field named `label` through the keyboard, as a user would.
fn type_into(h: &mut H, label: &str, text: &str) {
    let spin = ["Recent files to keep", "Custom zoom (%)"].contains(&label);
    let role = if spin { egui::accesskit::Role::SpinButton } else { egui::accesskit::Role::TextInput };
    h.get_by_role_and_label(role, label).scroll_to_me();
    h.run_steps(3);
    h.get_by_role_and_label(role, label).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(role, label).type_text(text);
    h.run_steps(3);
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "default mode",
            page: "Documents and view",
            edit: |h| {
                // A choice row is a drop-down: its options show once it opens.
                choose(h, "Default workspace mode", "E-Sign");
            },
            applied: |a| a.default_mode == Mode::Sign,
        },
        Case {
            name: "layout and continuous on the active view",
            page: "Documents and view",
            edit: |h| {
                // A choice row is a drop-down: its options show once it opens.
                choose(h, "Default page display", "Two-page view");
                click(h, "Continuous scrolling");
            },
            applied: |a| {
                let v = &a.views[0].view;
                v.display == craft::pages::PageDisplay::TwoUp && v.continuous != crate::control::new_app().views.first().is_none_or(|_| true)
            },
        },
        Case {
            name: "units",
            page: "Documents and view",
            edit: |h| {
                choose(h, "Units", Unit::Millimetres.label());
            },
            applied: |a| a.units == Unit::Millimetres,
        },
        Case {
            name: "tools side and rail side",
            page: "General & Interface",
            edit: |h| {
                // Each side row is a drop-down of Left and Right.
                choose(h, "Tools panel side", "Right");
                choose(h, "Navigation rail side", "Left");
            },
            applied: |a| {
                let dock = side_panels::state(a);
                dock["tools_side"] == "right" && dock["rail_side"] == "left"
            },
        },
        Case {
            name: "animation effects",
            page: "General & Interface",
            edit: |h| {
                choose(h, "Animation effects", "Off");
            },
            applied: |a| a.animation_effects == MotionChoice::Off,
        },
        Case {
            // #8919: the picked theme used to be dropped, so the app stayed on Graphite.
            name: "theme",
            page: "Appearance",
            // Appearance lists the themes for light and for dark mode: pick Studio in the first list.
            edit: |h| click_first_radio(h, "Studio"),
            applied: |a| {
                let layout = a.settings_snapshot().layout;
                [layout.theme_light, layout.theme_dark].iter().flatten().any(|id| id == "craft.studio")
            },
        },
        Case {
            name: "recent limit truncates",
            page: "General & Interface",
            edit: |h| type_into(h, "Recent files to keep", "2"),
            applied: |a| a.recent_limit == 2 && a.recent.len() == 2,
        },
        Case {
            name: "comment author",
            page: "Comment",
            edit: |h| type_into(h, "Name on new comments", "Ada"),
            applied: |a| a.comment_prefs.author == "Ada",
        },
        Case {
            name: "date format",
            page: "Fill & Sign",
            edit: |h| type_into(h, "Pattern", "dd.mm.yyyy"),
            applied: |a| a.session.date_format() == "dd.mm.yyyy",
        },
        Case { name: "javascript", page: "JavaScript", edit: |h| click(h, "Use JavaScript"), applied: |a| !a.session.javascript() },
    ]
}

fn edited(case: &Case) -> H {
    let mut h = harness();
    h.state_mut().open_preferences();
    h.run_steps(4);
    crate::support::preferences_page(&mut h, case.page);
    (case.edit)(&mut h);
    h
}

#[test]
fn preference_rows_apply_on_ok_and_escape_drops_them() {
    for case in cases() {
        let mut h = edited(&case);
        assert!(!(case.applied)(h.state()), "{} ({}): a row waits for OK", case.name, case.page);
        click(&mut h, "OK");
        h.run_steps(3);
        assert!(!preferences_shown(&h), "{}: OK closes the window", case.name);
        assert!((case.applied)(h.state()), "{}: OK keeps the change", case.name);

        let mut h = edited(&case);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(!preferences_shown(&h), "{}: Escape closes the window", case.name);
        assert!(!(case.applied)(h.state()), "{}: Escape drops the change", case.name);
    }
}

/// Opens Preferences on the Documents and view page, in full screen when `full_screen`.
fn documents_preferences(full_screen: bool) -> H {
    let mut h = harness();
    if full_screen {
        h.state_mut().set_full_screen(true);
        h.run_steps(3);
        assert!(h.state().views[0].presenting());
    }
    h.state_mut().open_preferences();
    h.run_steps(4);
    crate::support::preferences_page(&mut h, "Documents and view");
    h
}

/// The fit and zoom the active document returns to: its saved normal display in full screen, else its own view.
fn normal_fit_and_zoom(h: &H) -> (pdfcraft_ui_egui::canvas::Fit, f64) {
    let v = &h.state().views[0];
    if v.presenting() { (v.normal_display().fit, v.normal_display().zoom) } else { (v.fit(), v.zoom()) }
}

#[test]
fn the_last_of_a_zoom_and_a_fit_edit_wins_on_ok() {
    use pdfcraft_ui_egui::canvas::Fit;
    for full_screen in [false, true] {
        // A custom zoom, then a fit: OK keeps the fit.
        let mut h = documents_preferences(full_screen);
        type_into(&mut h, "Custom zoom (%)", "150");
        choose(&mut h, "Default zoom", "Zoom to page level");
        click(&mut h, "OK");
        assert_eq!(h.state().view_defaults.fit, Fit::Page, "full screen {full_screen}: the fit is the default");
        assert_eq!(normal_fit_and_zoom(&h).0, Fit::Page, "full screen {full_screen}: the document takes the fit, not the zoom");

        // A fit, then a custom zoom: OK keeps the zoom.
        let mut h = documents_preferences(full_screen);
        choose(&mut h, "Default zoom", "Zoom to page level");
        type_into(&mut h, "Custom zoom (%)", "150");
        click(&mut h, "OK");
        assert_eq!(h.state().view_defaults.fit, Fit::None, "full screen {full_screen}: the custom zoom is the default");
        assert_eq!(normal_fit_and_zoom(&h), (Fit::None, 1.5), "full screen {full_screen}: the document takes the zoom");

        // A custom zoom, then the saved fit again: the defaults end unchanged in fit, and OK still sets it.
        let mut h = harness();
        let saved_fit = h.state().view_defaults.fit;
        assert_eq!(saved_fit, Fit::Width);
        h.state_mut().set_option(&egui::Context::default(), "zoom", "50").unwrap();
        h.run_steps(2);
        if full_screen {
            h.state_mut().set_full_screen(true);
            h.run_steps(3);
        }
        assert_eq!(normal_fit_and_zoom(&h).0, Fit::None, "full screen {full_screen}: the document starts on a custom zoom");
        h.state_mut().open_preferences();
        h.run_steps(4);
        crate::support::preferences_page(&mut h, "Documents and view");
        type_into(&mut h, "Custom zoom (%)", "150");
        choose(&mut h, "Default zoom", "Fit to width");
        click(&mut h, "OK");
        assert_eq!(normal_fit_and_zoom(&h).0, Fit::Width, "full screen {full_screen}: the document takes the saved fit");
    }
}

#[test]
fn apply_keeps_the_window_open_and_cancel_keeps_what_it_applied() {
    let mut h = documents_preferences(false);
    let before = h.state().view_defaults;
    click(&mut h, "Continuous scrolling");
    click(&mut h, "Apply");
    assert!(preferences_shown(&h), "Apply keeps the window open");
    assert_ne!(h.state().view_defaults.continuous, before.continuous, "Apply takes the edit");
    click(&mut h, "Show gaps between pages");
    click(&mut h, "Cancel");
    assert!(!preferences_shown(&h), "Cancel closes the window");
    assert_ne!(h.state().view_defaults.continuous, before.continuous, "Cancel keeps what Apply took");
    assert_eq!(h.state().view_defaults.page_gaps, before.page_gaps, "Cancel drops the edit made after Apply");
}

/// General's Animation effects and Appearance's Motion are one setting: whichever was picked last is the one OK keeps.
#[test]
fn the_last_motion_pick_on_either_page_wins() {
    let mut h = harness();
    h.state_mut().open_preferences();
    h.run_steps(4);
    crate::support::preferences_page(&mut h, "Appearance");
    choose(&mut h, "Motion", "Reduced");
    crate::support::preferences_page(&mut h, "General & Interface");
    choose(&mut h, "Animation effects", "Off");
    click(&mut h, "OK");
    assert_eq!(h.state().animation_effects, MotionChoice::Off, "General's pick came last");

    h.state_mut().open_preferences();
    h.run_steps(4);
    crate::support::preferences_page(&mut h, "General & Interface");
    choose(&mut h, "Animation effects", "On");
    crate::support::preferences_page(&mut h, "Appearance");
    choose(&mut h, "Motion", "Reduced");
    click(&mut h, "OK");
    assert_eq!(h.state().animation_effects, MotionChoice::Reduced, "Appearance's pick came last");
}
