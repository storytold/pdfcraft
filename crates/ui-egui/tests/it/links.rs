//! Community links: the Help menu, About dialog and home screen open Freakreader on GitHub, and
//! nothing else.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use freakreader_engine::links;
use freakreader_ui_egui::{Dialog, FreakreaderApp};

fn harness(setup: impl FnOnce(&mut FreakreaderApp) + 'static) -> Harness<'static, FreakreaderApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = FreakreaderApp::new();
        app.set_option("language", "en").unwrap();
        setup(&mut app);
        app
    });
    h.run_steps(4);
    h
}

#[test]
fn home_screen_links() {
    let mut h = harness(|_| {});
    h.get_by_label("Join the Freakreader community");
    h.get_by_label("Freakreader on GitHub").click();
    h.run_steps(2);
    assert_eq!(h.state().last_opened_url.as_deref(), Some("https://github.com/SourishManiyar/freakreader"));
}

/// The only community link is the project's own repository.
#[test]
fn every_link_is_the_github_repository() {
    assert_eq!(links::LINKS.len(), 1);
    for l in links::LINKS {
        assert_eq!(l.url, links::GITHUB);
    }
}

#[test]
fn home_community_card_closes_for_this_run() {
    let mut h = harness(|_| {});
    h.get_by_label("Join the Freakreader community");
    h.get_by_label("Close").click();
    h.run_steps(2);
    assert!(h.state().community_card_closed);
    assert!(h.query_by_label("Join the Freakreader community").is_none());
    assert!(h.query_by_label("Freakreader on GitHub").is_none());
    // Not remembered: a fresh app shows the card again.
    assert!(!FreakreaderApp::new().community_card_closed);
}

#[test]
fn about_dialog_shows_the_logo_placeholders_and_links() {
    let pdf = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
    // With a document open, so the home screen's own links are not on screen.
    let mut h = harness(move |app| {
        app.open_bytes("one.pdf", None, pdf.to_vec()).unwrap();
        app.dialog = Some(Dialog::About);
    });
    assert_eq!(h.query_all_by_label("Freakreader logo").count(), 1, "the mark keeps its place");
    h.get_by_label("Freakreader on GitHub").click();
    h.run_steps(2);
    assert_eq!(h.state().last_opened_url.as_deref(), Some(links::GITHUB));
}

#[test]
fn help_commands_open_each_link() {
    for l in links::LINKS {
        let mut h = harness(|_| {});
        assert!(h.state_mut().execute(l.command), "{}", l.command);
        assert_eq!(h.state().last_opened_url.as_deref(), Some(l.url));
        assert_eq!(freakreader_engine::commands::command(l.command).unwrap().menu, Some("Help"));
    }
}

/// The About dialog credits no one: it has no Contributors or Models tabs.
#[test]
fn about_dialog_has_no_credits_tabs() {
    let mut h = harness(|app| app.dialog = Some(Dialog::About));
    h.run_steps(4);
    assert!(h.query_all_by_label("Freakreader on GitHub").count() >= 1);
    assert!(h.query_by_label("Contributors").is_none());
    assert!(h.query_by_label("Models").is_none());
}
