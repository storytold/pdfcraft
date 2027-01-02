//! A document opens where its `/OpenAction` says (ISO 32000-2 §12.3.2.2 Table 149, §12.3.2.4):
//! the page, and the place on it, of an explicit destination, a go-to action's or a named one;
//! and a full-screen document's `/NonFullScreenPageMode` panel (Table 147).

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_render::DestView;
use pdfcraft_ui_egui::canvas::Fit;
use pdfcraft_ui_egui::{OpenOutcome, PdfCraftApp, RightPanel};

/// Six Letter (612×792) pages, objects 3 to 8; `catalog` is added to the catalog dictionary.
/// Object 9 is an outline (one bookmark, object 10) that `/Outlines 9 0 R` can use.
fn fixture(catalog: &str) -> Vec<u8> {
    fixture_sized(catalog, "0 0 612 792")
}

/// [`fixture`] with every page's `/MediaBox` `media`.
fn fixture_sized(catalog: &str, media: &str) -> Vec<u8> {
    let n = 6;
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs = vec![format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"), format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" "))];
    for _ in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [{media}] >>"));
    }
    objs.push("<< /Type /Outlines /First 10 0 R /Last 10 0 R /Count 1 >>".to_string());
    objs.push("<< /Title (Chapter) /Parent 9 0 R /Dest [6 0 R /Fit] >>".to_string());
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn harness(catalog: &str) -> Harness<'static, PdfCraftApp> {
    harness_with(fixture(catalog))
}

fn harness_with(bytes: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app.open_bytes(&egui::Context::default(), "open.pdf", None, bytes).expect("opens");
            app
        }
    });
    h.run_steps(4);
    settle(&mut h);
    h
}

/// Run frames until rendering has finished and the layout holds still.
fn settle(h: &mut Harness<'static, PdfCraftApp>) {
    for _ in 0..200 {
        h.run_steps(2);
        if !h.state().render_pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The page at the top of the window and the user-space height there: where a bookmark made now
/// (⌘B) goes.
fn window_top(h: &mut Harness<'static, PdfCraftApp>) -> (usize, f32) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::B);
    h.run_steps(3);
    let id = h.state().views[0].id;
    let outline = &h.state().session.get(id).unwrap().info.outline;
    let made = outline.iter().find(|b| b.title == "Untitled").expect("the new bookmark");
    match made.view {
        DestView::Xyz { top: Some(top), .. } => (made.page.expect("a page"), top),
        other => panic!("expected /XYZ with a top, got {other:?}"),
    }
}

/// The left edge of `page` on screen and its scale (screen points per user-space point).
fn page_left(h: &Harness<'static, PdfCraftApp>, page: usize) -> (f32, f32) {
    let rects = h.state().views[0].visible_page_rects();
    let (_, r) = rects.iter().find(|(p, _)| *p == page).expect("the page is shown");
    (r.left(), r.width() / 612.0)
}

fn near(got: f32, want: f32, what: &str) {
    assert!((got - want).abs() < 2.0, "{what}: {got} vs {want}");
}

#[test]
fn an_xyz_open_action_puts_its_point_at_the_window_top_left() {
    let mut h = harness("/OpenAction [5 0 R /XYZ 100 500 2]");
    assert_eq!(h.state().views[0].current(), 2);
    assert_eq!((h.state().views[0].fit(), h.state().views[0].zoom()), (Fit::None, 2.0));
    // `left`: the page sits 100 user points further left than one opened at left 0.
    let (left, scale) = page_left(&h, 2);
    let (left0, _) = page_left(&harness("/OpenAction [5 0 R /XYZ 0 500 2]"), 2);
    near(left0 - left, 100.0 * scale, "the page moved left by `left`");
    let (page, top) = window_top(&mut h);
    assert_eq!(page, 2);
    near(top, 500.0, "y 500 is at the window's top edge");
}

#[test]
fn a_fith_open_action_puts_its_top_at_the_window_top() {
    let mut h = harness("/OpenAction [4 0 R /FitH 400]");
    assert_eq!(h.state().views[0].current(), 1);
    assert_eq!(h.state().views[0].fit(), Fit::Width);
    let (page, top) = window_top(&mut h);
    assert_eq!(page, 1);
    near(top, 400.0, "y 400 is at the window's top edge");
}

#[test]
fn a_named_open_destination_opens_its_page() {
    for catalog in [
        // PDF 1.1: a name, through the catalog's /Dests.
        "/OpenAction << /S /GoTo /D /there >> /Dests << /there [7 0 R /XYZ 0 792 0] >>",
        // A string, through the /Names /Dests name tree.
        "/OpenAction << /S /GoTo /D (there) >> /Names << /Dests << /Names [(there) [7 0 R /XYZ 0 792 0]] >> >>",
        // The destination given as a name, without an action.
        "/OpenAction /there /Dests << /there [7 0 R /XYZ 0 792 0] >>",
    ] {
        let mut h = harness(catalog);
        assert_eq!(h.state().views[0].current(), 4, "{catalog}");
        // A zoom of 0 keeps the default zoom.
        assert_eq!(h.state().views[0].fit(), Fit::Width, "{catalog}");
        let (page, top) = window_top(&mut h);
        assert_eq!(page, 4, "{catalog}");
        near(top, 792.0, "the page's top is at the window's top edge");
    }
    // A name nothing defines opens on the first page.
    let h = harness("/OpenAction << /S /GoTo /D /missing >> /Dests << /there [7 0 R /Fit] >>");
    assert_eq!(h.state().views[0].current(), 0);
}

#[test]
fn always_my_default_view_keeps_the_zoom_and_goes_to_the_page_top() {
    let bytes = fixture("/OpenAction [5 0 R /XYZ 100 500 2]");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app.always_default_view = true;
            app.open_bytes(&egui::Context::default(), "open.pdf", None, bytes).expect("opens");
            app
        }
    });
    h.run_steps(4);
    settle(&mut h);
    assert_eq!(h.state().views[0].current(), 2);
    assert_eq!(h.state().views[0].fit(), Fit::Width);
    let (page, top) = window_top(&mut h);
    assert_eq!(page, 2);
    near(top, 792.0, "the page's top");
}

#[test]
fn a_full_screen_document_shows_its_non_full_screen_panel_outside_full_screen() {
    for (mode, want) in [("UseThumbs", Some(RightPanel::Pages)), ("UseOC", Some(RightPanel::Layers)), ("UseNone", None)] {
        let mut h = harness(&format!("/PageMode /FullScreen /ViewerPreferences << /NonFullScreenPageMode /{mode} >>"));
        // The prompt (`ask_full_screen`) is on the dialog host, found by its question.
        h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Open in Full Screen mode?");
        assert_eq!(crate::support::right(h.state()), want, "{mode}: the panel behind the prompt");
        // Declining it leaves that panel.
        h.get_by_label("Not now").click();
        h.run_steps(2);
        assert_eq!((h.state().full_screen(), crate::support::right(h.state())), (false, want), "{mode}: declined");
        // Entering and leaving full screen comes back to it.
        h.state_mut().set_full_screen(true);
        h.run_steps(2);
        h.state_mut().set_full_screen(false);
        h.run_steps(2);
        assert_eq!(crate::support::right(h.state()), want, "{mode}: after full screen");
    }
    // Without /PageMode /FullScreen the entry means nothing.
    let h = harness("/ViewerPreferences << /NonFullScreenPageMode /UseThumbs >>");
    assert_eq!(crate::support::right(h.state()), None);
}

#[test]
fn a_full_screen_document_with_an_outline_shows_it_only_when_it_asks_to() {
    // UseNone (and its absence, the default) shows no outline outside full screen; UseOutlines does.
    for (prefs, want) in [
        ("", None),
        ("/ViewerPreferences << /NonFullScreenPageMode /UseNone >>", None),
        ("/ViewerPreferences << /NonFullScreenPageMode /UseOutlines >>", Some(RightPanel::Bookmarks)),
    ] {
        let h = harness(&format!("/Outlines 9 0 R /PageMode /FullScreen {prefs}"));
        assert_eq!(crate::support::right(h.state()), want, "{prefs}");
    }
    // Not in full screen, a document with an outline still opens on it.
    let h = harness("/Outlines 9 0 R");
    assert_eq!(crate::support::right(h.state()), Some(RightPanel::Bookmarks));
}

/// Named destinations for open parameters: `intro` (page 2) in the catalog's /Dests and
/// `Load Flow` (page 4) in the /Names /Dests tree. The document itself opens on page 3.
const NAMED: &str = "/OpenAction [5 0 R /Fit] /Dests << /intro [4 0 R /Fit] >> /Names << /Dests << /Names [(Load Flow) [6 0 R /XYZ 0 792 0]] >> >>";

/// `fixture(NAMED)` saved as `manual.pdf` in a folder of its own, whose path is returned.
fn manual(test: &str) -> String {
    let dir = std::env::temp_dir().join(format!("pdfcraft-open-parameters-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("manual.pdf");
    std::fs::write(&path, fixture(NAMED)).unwrap();
    path.to_string_lossy().into_owned()
}

/// A window with no document, in English.
#[cfg(not(target_arch = "wasm32"))]
fn bare_window() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app
        }
    });
    h.run_steps(4);
    h
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_named_with_open_parameters_opens_at_their_destination() {
    // #3425: a help system starts PdfCraft with `manual.pdf#nameddest=…`.
    let path = manual("launch");
    for (parameters, page) in [("#nameddest=Load Flow", 3), ("#nameddest=intro", 1), ("#intro", 1), ("#page=5", 4), ("#zoom=200", 2)] {
        let mut h = bare_window();
        assert!(matches!(h.state_mut().open_path(&format!("{path}{parameters}")), OpenOutcome::Opened | OpenOutcome::Pending), "{parameters}");
        crate::support::wait_until(&mut h, "the manual", |app| app.views.len() == 1);
        assert_eq!(h.state().views.len(), 1, "{parameters}");
        assert_eq!(h.state().views[0].current(), page, "{parameters}");
        let app = h.state();
        assert_eq!(app.session.get(app.views[0].id).and_then(|d| d.path.clone()).as_deref(), Some(path.as_str()), "{parameters}: the file itself");
        assert!(crate::support::shown_notice(&h).is_none(), "{parameters}");
    }
    // A name the file doesn't define: it opens where it would have, and says so.
    let mut h = bare_window();
    assert!(matches!(h.state_mut().open_path(&format!("{path}#nameddest=Nowhere")), OpenOutcome::Opened | OpenOutcome::Pending));
    crate::support::wait_until(&mut h, "the manual", |app| app.views.len() == 1);
    h.run_steps(2);
    assert_eq!(h.state().views[0].current(), 2);
    assert!(crate::support::shown_notice(&h).is_some(), "the unapplied name is told");
    // A path that names no file, before a `#` or as a whole, still fails as before.
    let mut h = bare_window();
    assert!(!matches!(h.state_mut().open_path(&format!("{path}.missing#page=2")), OpenOutcome::Opened | OpenOutcome::Focused));
    h.run_steps(4);
    assert!(h.state().views.is_empty());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn open_parameters_handed_to_the_running_app_show_their_destination() {
    // A second launch hands `manual.pdf#…` to the running app, which opens it in the background.
    let path = manual("running");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app
        }
    });
    h.run_steps(4);
    // Asked twice before it has opened, it opens at the place asked for last.
    assert_eq!(h.state_mut().open_path(&format!("{path}#page=5")), OpenOutcome::Pending);
    assert_eq!(h.state_mut().open_path(&format!("{path}#nameddest=Load Flow")), OpenOutcome::Pending);
    crate::support::wait_until(&mut h, "the manual at Load Flow", |app| app.views.len() == 1 && app.views[0].current() == 3);
    // Asked again for a place in the open file, its tab goes there instead of opening it again.
    assert_eq!(h.state_mut().open_path(&format!("{path}#page=2")), OpenOutcome::Focused);
    assert_eq!((h.state().views.len(), h.state().views[0].current()), (1, 1));
    // A name is looked up off the UI thread: the tab moves once the lookup is in.
    assert_eq!(h.state_mut().open_path(&format!("{path}#nameddest=Load Flow")), OpenOutcome::Focused);
    assert_eq!(h.state().views[0].current(), 1, "not yet");
    crate::support::wait_until(&mut h, "Load Flow", |app| app.views[0].current() == 3);
    // A page asked for while a name is still being looked up wins: the lookup's answer is dropped.
    assert_eq!(h.state_mut().open_path(&format!("{path}#nameddest=intro")), OpenOutcome::Focused);
    assert_eq!(h.state_mut().open_path(&format!("{path}#page=5")), OpenOutcome::Focused);
    for _ in 0..25 {
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(h.state().views[0].current(), 4);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn open_parameters_wait_with_their_file_behind_a_password_prompt_and_a_full_queue() {
    // Launched with a protected file first and many files after it: the later ones wait behind
    // the password prompt. A file named with open parameters keeps them while it waits, and named
    // again, it opens at the place asked for last; the protected file named again with them while
    // its password is asked for opens there once unlocked. They opened where they would have.
    let dir = std::env::temp_dir().join(format!("pdfcraft-open-parameters-queue-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str, bytes: Vec<u8>| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    };
    let locked = file("locked.pdf", crate::editing::encrypted(fixture(NAMED), pdfcraft_cos::Algorithm::Aes256, "reader", "owner", -4));
    let others: Vec<String> = (0..16).map(|i| file(&format!("other-{i:02}.pdf"), fixture(""))).collect();
    let manual = file("manual.pdf", fixture(NAMED));
    let (first, rest, last) = (locked.clone(), others.clone(), manual.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_path(&first);
            for path in &rest {
                app.open_path(path);
            }
            assert_eq!(app.open_path(&format!("{last}#page=2")), OpenOutcome::Pending);
            assert_eq!(app.open_path(&format!("{last}#page=5")), OpenOutcome::Pending);
            assert_eq!(app.open_path(&format!("{first}#page=4")), OpenOutcome::Pending);
            app
        }
    });
    // The protected file is read off the UI thread, so the prompt is not a fixed number of frames away.
    crate::support::wait_until(&mut h, "the password prompt", |app| app.password_prompt.is_some());
    h.run_steps(2);
    // The dialog, named by its heading.
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Password required");
    // The password goes into the dialog's field and OK is pressed.
    // PLAN: the password field is found by its role; the OK button is the dialog's own (the last "Open" button)
    let field = h.get_by(|n| n.role() == egui::accesskit::Role::PasswordInput && !n.is_hidden());
    field.focus();
    field.type_text("reader");
    h.run_steps(1);
    h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Open").last().unwrap().click();
    crate::support::wait_until(&mut h, "every file", |app| app.views.len() == others.len() + 2);
    let app = h.state();
    let page_of = |path: &str| app.views.iter().find(|v| app.session.get(v.id).and_then(|d| d.path.as_deref()) == Some(path)).map(|v| v.current());
    // `fixture(NAMED)` opens at page 3 by its /OpenAction.
    assert_eq!(page_of(&manual), Some(4), "the file past the queue's bound, at the last page asked for");
    assert_eq!(page_of(&locked), Some(3), "the protected file, at the page asked for during its prompt");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The zoom a document opens at when its open action asks for `catalog`'s destination over pages of `media`.
fn opened_zoom(catalog: &str, media: &str) -> (Fit, f64) {
    let h = harness_with(fixture_sized(catalog, media));
    (h.state().views[0].fit(), (h.state().views[0].zoom() * 1e6).round() / 1e6)
}

#[test]
fn a_zoom_a_file_asks_for_stays_within_6400_percent() {
    // An /XYZ zoom of 100 (10000 %) opens at 6400 %, and one of 50 at 5000 %.
    assert_eq!(opened_zoom("/OpenAction [5 0 R /XYZ 100 500 100]", "0 0 612 792"), (Fit::None, 64.0));
    assert_eq!(opened_zoom("/OpenAction [5 0 R /XYZ 100 500 64]", "0 0 612 792"), (Fit::None, 64.0));
    assert_eq!(opened_zoom("/OpenAction [5 0 R /XYZ 100 500 50]", "0 0 612 792"), (Fit::None, 50.0));
}

#[test]
fn a_rectangle_a_file_asks_for_is_shown_at_no_more_than_6400_percent() {
    // A 2 pt square would need 20000 % to fill a 900 pt window.
    let (_, zoom) = opened_zoom("/OpenAction [5 0 R /FitR 100 100 102 102]", "0 0 612 792");
    assert!(zoom <= 64.0 && zoom > 1.0, "{zoom}");
    // A 40 pt square is not limited, and 40 pt fills far less than the window at 6400 %.
    let (_, zoom) = opened_zoom("/OpenAction [5 0 R /FitR 100 100 140 140]", "0 0 612 792");
    assert!(zoom < 64.0 && zoom > 1.0, "{zoom}");
}

#[test]
fn a_fit_of_a_page_three_points_wide_is_shown_at_no_more_than_6400_percent() {
    let (fit, zoom) = opened_zoom("/OpenAction [5 0 R /Fit]", "0 0 3 3");
    assert_eq!(fit, Fit::Page);
    assert!(zoom <= 64.0 && zoom > 1.0, "{zoom}");
}
