//! Community links: the Help menu, About dialog and home screen open PiDF on GitHub, and
//! nothing else.

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pidf_engine::links;
use pidf_ui_egui::{Dialog, PiDFApp};

fn harness(setup: impl FnOnce(&mut PiDFApp) + 'static) -> Harness<'static, PiDFApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PiDFApp::new();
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
    h.get_by_label("Join the PiDF community");
    h.get_by_label("PiDF on GitHub").click();
    h.run_steps(2);
    assert_eq!(h.state().last_opened_url.as_deref(), Some("https://github.com/SourishManiyar/pidf"));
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
    h.get_by_label("Join the PiDF community");
    h.get_by_label("Close").click();
    h.run_steps(2);
    assert!(h.state().community_card_closed);
    assert!(h.query_by_label("Join the PiDF community").is_none());
    assert!(h.query_by_label("PiDF on GitHub").is_none());
    // Not remembered: a fresh app shows the card again.
    assert!(!PiDFApp::new().community_card_closed);
}

/// The community card's mark is PiDF's app icon (the 128 px render), not an empty box, and is
/// read out as "PiDF logo". Light and dark, at the largest text size.
#[test]
fn the_community_card_draws_the_app_icon() {
    for (dark, text_size) in [(false, 100), (true, 130)] {
        let h = harness(move |app| {
            app.set_option("theme", if dark { "dark" } else { "light" }).unwrap();
            app.text_size = text_size;
        });
        let mark = h.get_by_label("PiDF logo");
        assert_eq!(mark.accesskit_node().role(), egui::accesskit::Role::Image);
        let texture = h.ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(egui::Id::unique("pidf-app-mark")));
        let size = texture.flatten().map(|t| t.size());
        assert_eq!(size, Some([128, 128]), "the icon was decoded and drawn (dark: {dark})");
    }
}

#[test]
fn about_dialog_shows_the_logo_placeholders_and_links() {
    let pdf = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF";
    // With a document open, so the home screen's own links are not on screen.
    let mut h = harness(move |app| {
        app.open_bytes("one.pdf", None, pdf.to_vec()).unwrap();
        app.dialog = Some(Dialog::About);
    });
    assert_eq!(h.query_all_by_label("PiDF logo").count(), 1, "the mark keeps its place");
    h.get_by_label("PiDF on GitHub").click();
    h.run_steps(2);
    assert_eq!(h.state().last_opened_url.as_deref(), Some(links::GITHUB));
}

#[test]
fn help_commands_open_each_link() {
    for l in links::LINKS {
        let mut h = harness(|_| {});
        assert!(h.state_mut().execute(l.command), "{}", l.command);
        assert_eq!(h.state().last_opened_url.as_deref(), Some(l.url));
        assert_eq!(pidf_engine::commands::command(l.command).unwrap().menu, Some("Help"));
    }
}

/// The About dialog credits no one: it has no Contributors or Models tabs.
#[test]
fn about_dialog_has_no_credits_tabs() {
    let mut h = harness(|app| app.dialog = Some(Dialog::About));
    h.run_steps(4);
    assert!(h.query_all_by_label("PiDF on GitHub").count() >= 1);
    assert!(h.query_by_label("Contributors").is_none());
    assert!(h.query_by_label("Models").is_none());
}
