//! Viewer preferences applied when a document opens (ISO 32000-2 §12.2, Table 147): hiding the
//! toolbars, menu and window controls in its tab, with F8 to bring them back; fitting and
//! centring the window; and the zoom a one-page-at-a-time layout opens at.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::canvas::Fit;
use pdfcraft_ui_egui::viewer_prefs::HiddenInterface;

/// Two 200 × 300 pages; `catalog` is added to the catalog dictionary.
fn fixture(catalog: &str) -> Vec<u8> {
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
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

const HIDE_ALL: &str = "/ViewerPreferences << /HideToolbar true /HideMenubar true /HideWindowUI true >>";

/// A plain document in the first tab and `files` after it, the last one active.
fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static, files: &'static [&'static str]) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            setup(&mut app);
            for (i, catalog) in files.iter().enumerate() {
                app.open_bytes(&egui::Context::default(), &format!("{i}.pdf"), None, fixture(catalog)).unwrap();
            }
            app
        }
    });
    settle(&mut h);
    h
}

fn settle(h: &mut Harness<'static, PdfCraftApp>) {
    for _ in 0..3000 {
        h.run_steps(2);
        if !h.state().render_pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(2);
}

/// Which of the toolbar (the command search), the menu (the menu bar's File menu) and the window
/// controls (the rail's fit button) are on screen.
fn shown(h: &Harness<'static, PdfCraftApp>) -> (bool, bool, bool) {
    (
        h.query_by_label("Find tools and commands").is_some(),
        h.query_by(|n| n.role() == egui::accesskit::Role::MenuItem && n.label().as_deref() == Some("File")).is_some(),
        h.query_by_label("Toggle fit").is_some(),
    )
}

#[test]
fn a_document_that_hides_the_interface_opens_without_it_and_f8_brings_it_back() {
    let mut h = harness(|_| {}, &["", HIDE_ALL]);
    assert_eq!(shown(&h), (false, false, false), "the toolbar, menu and rail are hidden");
    assert_eq!(h.state().hidden_interface(), HiddenInterface::ALL);
    // The floating tool rail stays on the pages, as in production.
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Toolbar, "Toolbar").is_some());
    // The tab strip stays: the tabs and Home are still there.
    h.get_by_label("Home");

    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (true, true, true), "F8 shows them");
    h.get_by_role_and_label(egui::accesskit::Role::Toolbar, "Toolbar");
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (false, false, false), "and hides them again");

    // Another tab, whose document asks for nothing, has the usual interface.
    h.state_mut().active = Some(0);
    h.run_steps(3);
    assert_eq!(shown(&h), (true, true, true));
    h.state_mut().active = Some(1);
    h.run_steps(3);
    assert_eq!(shown(&h), (false, false, false));

    // The command (palette, menus, automation) does what F8 does.
    assert!(h.execute("view.toggle_interface"));
    h.run_steps(3);
    assert_eq!(shown(&h), (true, true, true));
}

/// Reloading a file changed on disk keeps the tab's interface: hidden stays hidden, and F8 still
/// hides only what the document asked for.
#[test]
fn a_reloaded_document_keeps_its_interface() {
    let mut h = harness(|_| {}, &["/ViewerPreferences << /HideToolbar true >>"]);
    let reload = |h: &mut Harness<'static, PdfCraftApp>| {
        let info = h.state().session.get(h.state().views[0].id).unwrap().info.clone();
        let ctx = h.ctx.clone();
        h.state_mut().views[0].document_replaced(&ctx, &info);
        h.run_steps(3);
    };
    reload(&mut h);
    assert_eq!(shown(&h), (false, true, true), "still hidden after the reload");
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (true, true, true));
    reload(&mut h);
    assert_eq!(shown(&h), (true, true, true), "still shown after the reload");
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (false, true, true), "F8 hides only what the document asked for");
}

#[test]
fn each_preference_hides_its_own_part() {
    let top = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].viewport_rect().top();
    let mut h = harness(|_| {}, &["/ViewerPreferences << /HideToolbar true >>"]);
    assert_eq!(shown(&h), (false, true, true), "HideToolbar");
    // Shown and hidden again, F8 hides only what the document asked for.
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (true, true, true));
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (false, true, true));
    let h = harness(|_| {}, &["/ViewerPreferences << /HideMenubar true >>"]);
    assert_eq!(shown(&h), (true, false, true), "HideMenubar");
    let h = harness(|_| {}, &["/ViewerPreferences << /HideWindowUI true >>"]);
    assert_eq!(shown(&h), (true, true, false), "HideWindowUI");
    assert!(h.state().hidden_interface().window_ui);
    // False is the default, and is nothing to hide.
    let h = harness(|_| {}, &["/ViewerPreferences << /HideToolbar false /HideMenubar false /HideWindowUI false >>"]);
    assert_eq!(shown(&h), (true, true, true));
    let with_bar = top(&h);
    // With both the tools and the menu hidden, the mode bar goes and the document moves up.
    let h = harness(|_| {}, &["/ViewerPreferences << /HideToolbar true /HideMenubar true >>"]);
    assert_eq!(shown(&h), (false, false, true));
    assert!(top(&h) < with_bar, "{} against {with_bar}", top(&h));
}

#[test]
fn hiding_the_window_controls_leaves_the_document_the_whole_width() {
    // The document also asks for the page thumbnails panel, which is hidden with the rest.
    let mut h = harness(|_| {}, &["/PageMode /UseThumbs /ViewerPreferences << /HideWindowUI true >>"]);
    let width = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].viewport_rect().width();
    assert!(width(&h) > 1390.0, "{}", width(&h));
    h.key_press(egui::Key::F8);
    settle(&mut h);
    // The rail and the Pages panel are back beside the document.
    assert!(width(&h) < 1400.0 - 48.0 - 200.0, "{}", width(&h));
}

#[test]
fn document_hiding_window_ui_keeps_the_floating_quick_tools() {
    let h = harness(|_| {}, &["/ViewerPreferences << /HideWindowUI true >>"]);
    assert!(h.query_by_label("Select").is_some(), "the floating toolbar remains available");
}

#[test]
fn expanded_all_tools_does_not_cover_the_grid_with_the_quick_toolbar() {
    let mut h = harness(|_| {}, &[""]);
    assert!(h.query_by_label("Select").is_some(), "the quick toolbar starts visible");
    h.get_by_label("Expand all tools").click();
    h.run_steps(3);
    assert!(h.state().all_tools_full);
    assert!(h.query_by_label("Select").is_none(), "the expanded catalogue keeps the toolbar out of its way");
}

#[test]
fn the_preference_to_ignore_document_views_keeps_the_interface() {
    let h = harness(|app| app.always_default_view = true, &[HIDE_ALL]);
    assert_eq!(shown(&h), (true, true, true));
    assert_eq!(h.state().hidden_interface(), HiddenInterface::NONE);
}

#[test]
fn f8_hides_the_interface_of_any_document_and_shows_it_again() {
    let mut h = harness(|_| {}, &[""]);
    assert_eq!(shown(&h), (true, true, true));
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (false, false, false));
    h.get_by_label_contains("Press F8 to show them");
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    assert_eq!(shown(&h), (true, true, true));
}

#[test]
fn hiding_the_interface_is_never_saved() {
    let h = harness(|_| {}, &[HIDE_ALL]);
    // PLAN: assumed the settings snapshot is `Serialize` (pdf-shell-w9)
    let settings = serde_json::to_string(&h.state().settings_snapshot()).unwrap();
    assert!(!settings.contains("interface"), "{settings}");
}

/// The fit a document with `catalog` opens at, with the user's defaults (fit width).
fn opening_fit(catalog: &str, own_view: bool) -> Fit {
    let mut app = crate::control::new_app();
    app.always_default_view = own_view;
    app.open_bytes(&egui::Context::default(), "x.pdf", None, fixture(catalog)).unwrap();
    app.views[0].fit()
}

#[test]
fn one_page_at_a_time_opens_at_fit_page() {
    let default = opening_fit("", false);
    assert_eq!(default, Fit::Width, "the default zoom");
    for layout in ["SinglePage", "TwoPageLeft", "TwoPageRight"] {
        assert_eq!(opening_fit(&format!("/PageLayout /{layout}"), false), Fit::Page, "{layout}");
        // The user's preference keeps their zoom.
        assert_eq!(opening_fit(&format!("/PageLayout /{layout}"), true), default, "{layout}");
    }
    // Scrolling layouts keep the default zoom.
    for layout in ["OneColumn", "TwoColumnLeft", "TwoColumnRight"] {
        assert_eq!(opening_fit(&format!("/PageLayout /{layout}"), false), default, "{layout}");
    }
    // A zoom the document names wins.
    assert_eq!(opening_fit("/PageLayout /SinglePage /OpenAction [3 0 R /FitH 300]", false), Fit::Width);
    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "x.pdf", None, fixture("/PageLayout /SinglePage /OpenAction [3 0 R /XYZ 0 300 2]")).unwrap();
    assert_eq!((app.views[0].fit(), app.views[0].zoom()), (Fit::None, 2.0));
}

/// Review on #4378: where the reader left off wins over the fit page a one-page-at-a-time
/// layout opens at.
#[test]
fn a_remembered_zoom_wins_over_the_layouts_fit_page() {
    let path = std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-last-view-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    let json_path = serde_json::to_string(&path).unwrap();
    app.apply_settings(
        &pdfcraft_ui_egui::settings::import_json(&format!(
            r#"{{"last_views": [{{"path": {json_path}, "page": 1, "zoom": "62.5%", "display": "single"}}]}}"#
        ))
        .0,
    );
    assert!(app.restore_last_view);
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("/PageLayout /SinglePage")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.fit(), v.zoom(), v.current()), (Fit::None, 0.625, 1));
}

#[test]
fn always_default_view_wins_over_a_remembered_view() {
    let path = std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-always-default-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    let json_path = serde_json::to_string(&path).unwrap();
    app.apply_settings(
        &pdfcraft_ui_egui::settings::import_json(&format!(
            r#"{{"last_views": [{{"path": {json_path}, "page": 1, "zoom": "62.5%", "display": "single"}}], "always_default_view": true}}"#
        ))
        .0,
    );
    assert!(app.always_default_view);
    assert!(app.restore_last_view);
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("/PageLayout /SinglePage")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.fit(), v.view.display, v.view.continuous, v.current()), (Fit::Width, craft::pages::PageDisplay::Single, true, 1));
}

/// #5985: a page display the reader deliberately set in Preferences (continuous scrolling
/// is the default) stands over the layout a document asks for, and stands until he changes
/// it. The same document on an install with no deliberate choice still opens as it asks.
#[test]
fn a_deliberate_default_layout_wins_over_the_documents_layout() {
    let mut app = crate::control::new_app();
    app.view_defaults_explicit = true;
    app.open_bytes(&egui::Context::default(), "x.pdf", None, fixture("/PageLayout /SinglePage")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.view.display, v.view.continuous), (craft::pages::PageDisplay::Single, true));

    let mut app = crate::control::new_app();
    assert!(!app.view_defaults_explicit);
    app.open_bytes(&egui::Context::default(), "x.pdf", None, fixture("/PageLayout /SinglePage")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.view.display, v.view.continuous), (craft::pages::PageDisplay::Single, false));
}

/// #5985: a remembered display the reader never chose (a document's own layout, saved when
/// its tab closed) does not stand over a deliberate Preferences default; the remembered
/// page still applies, because returning to the page is what restore-last-view is for.
#[test]
fn a_deliberate_default_wins_over_an_unchosen_remembered_display() {
    let path =
        std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-explicit-last-view-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    let json_path = serde_json::to_string(&path).unwrap();
    app.apply_settings(
        &pdfcraft_ui_egui::settings::import_json(&format!(
            r#"{{"last_views": [{{"path": {json_path}, "page": 1, "zoom": "fit-width", "display": "single"}}]}}"#
        ))
        .0,
    );
    app.view_defaults_explicit = true;
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.view.continuous, v.current()), (true, 1));
}

/// #5985: a display the reader chose in the document itself is his current word on that
/// file, and it stands over the Preferences default he set earlier.
#[test]
fn a_chosen_remembered_display_wins_over_a_deliberate_default() {
    let path = std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-chosen-last-view-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    let json_path = serde_json::to_string(&path).unwrap();
    app.apply_settings(
        &pdfcraft_ui_egui::settings::import_json(&format!(
            r#"{{"last_views": [{{"path": {json_path}, "page": 0, "zoom": "fit-width", "display": "single", "display_chosen": true}}]}}"#
        ))
        .0,
    );
    app.view_defaults_explicit = true;
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.view.display, v.view.continuous), (craft::pages::PageDisplay::Single, false));
}

/// #5985: split panes of one file save one remembered record each. When the first record
/// for the path is a display the reader never chose and a later one is his choice, the
/// chosen display is the one restored, over a deliberate Preferences default; the page
/// still comes from the first record.
#[test]
fn a_chosen_display_in_a_later_record_for_the_same_file_is_restored() {
    let path = std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-split-records-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    let json_path = serde_json::to_string(&path).unwrap();
    app.apply_settings(
        &pdfcraft_ui_egui::settings::import_json(&format!(
            r#"{{"last_views": [{{"path": {json_path}, "page": 1, "zoom": "fit-width", "display": "continuous"}}, {{"path": {json_path}, "page": 0, "zoom": "fit-width", "display": "single", "display_chosen": true}}]}}"#
        ))
        .0,
    );
    app.view_defaults_explicit = true;
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("")).unwrap();
    let v = &app.views[0];
    assert_eq!((v.view.display, v.view.continuous, v.current()), (craft::pages::PageDisplay::Single, false, 1));
    assert!(v.display_chosen, "the restored display is the reader's choice");
}

/// #5985: closing a document whose layout came from the document itself remembers that
/// display as the document's, not as the reader's choice; setting the display in the view
/// remembers it as his choice.
#[test]
fn only_a_display_the_reader_set_is_remembered_as_his_choice() {
    let path =
        std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-remembered-choice-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path.clone()), fixture("/PageLayout /SinglePage")).unwrap();
    app.close_tab(0);
    assert_eq!(app.last_views.len(), 1);
    assert!(!app.last_views[0].display_chosen, "the document's layout is not the reader's choice");

    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("")).unwrap();
    app.set_option(&egui::Context::default(), "continuous", "off").unwrap();
    app.close_tab(0);
    assert_eq!(app.last_views.len(), 1);
    assert!(app.last_views[0].display_chosen, "a display set in the view is the reader's choice");
    assert_eq!(app.last_views[0].display, "single");
}

/// #5985: a display change made in full screen lands on the transient display that
/// leaving full screen discards, so it is not remembered as the reader's choice; the
/// display remembered is the one full screen was entered from.
#[test]
fn a_display_change_in_full_screen_is_not_remembered_as_a_choice() {
    let path =
        std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-full-screen-choice-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("")).unwrap();
    app.views[0].enter_presentation();
    assert!(app.views[0].presenting());
    app.set_option(&egui::Context::default(), "continuous", "on").unwrap();
    assert!(!app.views[0].display_chosen, "a full screen change is not a choice about the normal display");
    app.close_tab(0);
    assert_eq!(app.last_views.len(), 1);
    assert!(!app.last_views[0].display_chosen);
    assert_eq!(app.last_views[0].display, "continuous");
}

/// #5985: showing the cover page is part of the display the reader chose, on a document
/// whose two-page layout came from the document itself.
#[test]
fn a_cover_set_on_a_documents_two_page_view_is_remembered_as_a_choice() {
    let path = std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-cover-choice-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path), fixture("/PageLayout /TwoColumnLeft")).unwrap();
    assert!(!app.views[0].display_chosen, "the document's layout is not the reader's choice");
    app.set_option(&egui::Context::default(), "cover", "on").unwrap();
    app.close_tab(0);
    assert_eq!(app.last_views.len(), 1);
    assert!(app.last_views[0].cover);
    assert!(app.last_views[0].display_chosen, "the cover the reader asked for is his choice");
}

/// #5985: a display override asked for a file that is open already is the reader's
/// choice for that file, as it is when the file is first opened.
#[test]
fn a_display_override_on_an_open_tab_is_remembered_as_a_choice() {
    let path = std::env::temp_dir().join(format!("pdfcraft-viewer-prefs-override-choice-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let mut app = crate::control::new_app();
    app.open_bytes(&egui::Context::default(), "x.pdf", Some(path.clone()), fixture("")).unwrap();
    assert!(!app.views[0].display_chosen);
    app.open_path_with_display(&path, craft::pages::PageDisplay::TwoUp, false);
    let v = &app.views[0];
    assert_eq!((v.view.display, v.view.continuous), (craft::pages::PageDisplay::TwoUp, false));
    assert!(v.display_chosen, "an override on the open tab is the reader's choice");
}

/// The last `InnerSize` and `OuterPosition` asked for over `frames` frames.
fn window_commands(h: &mut Harness<'static, PdfCraftApp>, frames: usize) -> (Option<egui::Vec2>, Option<egui::Pos2>) {
    let (mut size, mut at) = (None, None);
    for _ in 0..frames {
        h.run_steps(1);
        for c in &h.output().viewport_output[&egui::ViewportId::ROOT].commands {
            match c {
                egui::ViewportCommand::InnerSize(s) => size = Some(*s),
                egui::ViewportCommand::OuterPosition(p) => at = Some(*p),
                _ => {}
            }
        }
    }
    (size, at)
}

fn on_monitor(h: &mut Harness<'static, PdfCraftApp>) {
    let vp = h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default();
    vp.monitor_size = Some(egui::vec2(1920.0, 1080.0));
    vp.inner_rect = Some(egui::Rect::from_min_size(egui::pos2(50.0, 70.0), egui::vec2(1400.0, 900.0)));
    vp.outer_rect = Some(egui::Rect::from_min_size(egui::pos2(50.0, 40.0), egui::vec2(1400.0, 930.0)));
}

/// A harness whose window is on a 1920 × 1080 monitor, with one document opened in the first
/// frames.
fn windowed(files: &'static [&'static str]) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app
        }
    });
    on_monitor(&mut h);
    h.run_steps(2);
    for (i, catalog) in files.iter().enumerate() {
        let ctx_h = h.ctx.clone();
        h.state_mut().open_bytes(&ctx_h, &format!("{i}.pdf"), None, fixture(catalog)).unwrap();
    }
    h
}

#[test]
fn fit_window_sizes_the_window_to_the_first_page() {
    let mut h = windowed(&["/ViewerPreferences << /FitWindow true >> /OpenAction [3 0 R /Fit]"]);
    let (size, at) = window_commands(&mut h, 12);
    let size = size.expect("the window is resized");
    assert_eq!(at, None, "not moved");
    // A 2:3 portrait page fitted to the window's height makes a narrower window than the 1400-point one.
    assert!(size.x < 1400.0 && (size.y - 900.0).abs() < 1.0, "{size:?}");
    // Asked once.
    assert_eq!(window_commands(&mut h, 6), (None, None));
    // The page now fills the document area's height and nearly its width.
    let v = &h.state().views[0];
    let (page, area) = (v.page_screen_rect(0).expect("shown"), v.viewport_rect());
    assert!(area.width() - page.width() < 160.0, "page {page:?} in {area:?}");
}

#[test]
fn center_window_centres_the_window_on_the_monitor() {
    let mut h = windowed(&["/ViewerPreferences << /CenterWindow true >>"]);
    // 1400 × 930 on 1920 × 1080.
    assert_eq!(window_commands(&mut h, 12), (None, Some(egui::pos2(260.0, 75.0))));
    let mut h = windowed(&["/ViewerPreferences << /FitWindow true /CenterWindow true >>"]);
    let (size, at) = window_commands(&mut h, 12);
    let (size, at) = (size.expect("resized"), at.expect("moved"));
    assert!(((1920.0 - size.x) / 2.0 - at.x).abs() <= 0.5, "{size:?} at {at:?}");
}

#[test]
fn a_maximized_window_or_a_second_tab_is_left_alone() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        crate::control::new_app()
    });
    on_monitor(&mut h);
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().maximized = Some(true);
    h.run_steps(2);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "0.pdf", None, fixture("/ViewerPreferences << /FitWindow true /CenterWindow true >>")).unwrap();
    assert_eq!(window_commands(&mut h, 12), (None, None), "maximized");

    let mut h = windowed(&["", "/ViewerPreferences << /FitWindow true /CenterWindow true >>"]);
    assert_eq!(window_commands(&mut h, 12), (None, None), "beside another document");

    // A tab opened behind the document before its page is laid out (a late startup file) leaves
    // the window alone too, though the document stays active.
    let mut h = windowed(&["/ViewerPreferences << /FitWindow true /CenterWindow true >>"]);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "1.pdf", None, fixture("")).unwrap();
    h.state_mut().active = Some(0);
    assert_eq!(window_commands(&mut h, 12), (None, None), "a tab opened behind it");
}

#[test]
fn the_user_is_told_which_key_brings_the_interface_back() {
    let mut h = windowed(&[HIDE_ALL]);
    h.run_steps(3);
    h.get_by_label_contains("This document hides the toolbars and panels. Press F8 to show them.");
    // Not when nothing is hidden.
    let mut h = windowed(&["/ViewerPreferences << /HideToolbar false /HideMenubar false /HideWindowUI false >>"]);
    h.run_steps(3);
    assert!(h.query_by_label_contains("Press F8").is_none());
    // Nor when the user opens documents their own way.
    let mut h = windowed(&[]);
    h.state_mut().always_default_view = true;
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "0.pdf", None, fixture(HIDE_ALL)).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label_contains("Press F8").is_none());
}
