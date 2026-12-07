//! Community links: the About dialog shows the credits, and the home screen's community card
//! closes for the run.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

fn harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            setup(&mut app);
            app
        }
    });
    h.run_steps(4);
    h
}

#[test]
fn home_community_card_closes_for_this_run() {
    let mut h = harness(|_| {});
    let card = h.get_by_role_and_label(egui::accesskit::Role::Group, "Join the ArtCraft community");
    let close = card.get_by_label("Close");
    let close_rect = close.rect();
    let end_gap = card.rect().right() - close_rect.right();
    assert!(end_gap >= 0.0 && end_gap < close_rect.width(), "Close sits just inside the card's trailing edge");
    close.click();
    h.run_steps(2);
    assert!(h.state().community_card_closed);
    assert!(h.query_by_label("Join the ArtCraft community").is_none());
    assert!(h.query_by_label("Join our Discord").is_none());
    // Not remembered: a fresh app shows the card again.
    assert!(!crate::control::new_app().community_card_closed);
}

/// Runs frames until the node labelled `label` exists and has stopped moving, then returns it. A table row is named by
/// its first cell, so a name may be the row's and its cell's: the first (outer) node is the one returned.
///
/// The About dialog is a modal centred on its own size, and switching tabs changes that size, so
/// for a few frames afterwards the modal grows and recentres and every control in it moves. A
/// fixed number of frames is a guess at how long that takes: it was too few after the 0.5.0
/// contributors refresh (78 names instead of 5) on some machines, the click on Table landed where
/// the button had been, and the table never opened (#671).
fn settled<'a>(h: &'a mut Harness<'static, PdfCraftApp>, label: &'a str) -> egui_kittest::Node<'a> {
    let mut last = None;
    for _ in 0..60 {
        h.run_steps(1);
        let now = h.query_all_by_label(label).next().map(|n| n.rect());
        if now.is_some() && now == last {
            return h.query_all_by_label(label).next().expect("the node was just found");
        }
        last = now;
    }
    panic!("{label:?} never appeared or never stopped moving");
}

#[test]
fn about_dialog_has_contributors_and_models_tabs() {
    let mut h = harness(|app| app.set_option(&egui::Context::default(), "dialog", "about").unwrap());
    settled(&mut h, "Contributors").click();
    // The owner is always in the compiled-in credits (contributors/contributors.json), shown by username.
    settled(&mut h, "@echelon");
    settled(&mut h, "Table").click();
    settled(&mut h, "PRs");
    settled(&mut h, "Display name").click();
    settled(&mut h, "Brandon Thomas");
    settled(&mut h, "Models").click();
    h.run_steps(4);
    assert!(h.query_all_by_label("Anthropic").count() >= 1);
}

#[test]
fn embedded_mode_hides_community_links_and_discord_button() {
    let h = harness(|app| {
        app.embedded = true;
    });
    assert!(h.query_by_label("Join the ArtCraft community").is_none());
    assert!(h.query_by_label("Join our Discord").is_none());
    assert!(h.query_by_label("PdfCraft web page").is_none());
    assert!(h.query_by_label("PdfCraft on GitHub").is_none());
    assert!(h.query_by_label("ArtCraft website").is_none());
    assert!(h.query_by_label("Discord").is_none());
}

#[test]
fn set_option_embedded_configures_flag() {
    let mut app = crate::control::new_app();
    let ctx = egui::Context::default();
    assert!(!app.embedded);
    app.set_option(&ctx, "embedded", "true").unwrap();
    assert!(app.embedded);
    app.set_option(&ctx, "embedded", "off").unwrap();
    assert!(!app.embedded);
    app.set_option(&ctx, "embedded", "1").unwrap();
    assert!(app.embedded);
    app.set_option(&ctx, "embedded", "0").unwrap();
    assert!(!app.embedded);
    app.set_option(&ctx, "embedded", "on").unwrap();
    assert!(app.embedded);
    app.set_option(&ctx, "embedded", "false").unwrap();
    assert!(!app.embedded);
    for value in ["yes", ""] {
        assert!(app.set_option(&ctx, "embedded", value).is_err());
        assert!(!app.embedded, "a refused value leaves the flag unchanged");
    }
}

/// The About window's Copy button puts the version, machine and renderer on the clipboard.
#[test]
fn about_copy_button_puts_the_version_info_on_the_clipboard() {
    let clipboard = crate::support::RecordingClipboard::default();
    let keep = clipboard.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::app_with_clipboard(clipboard);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.set_option(&egui::Context::default(), "dialog", "about").unwrap();
        app.build_commit = Some("c8cf30aa1b2c3d4e5f60".to_owned());
        app.build_date = Some("2026-12-02".to_owned());
        app.build_version = Some(NIGHTLY.to_owned());
        app.renderer = Some("GPU, Test Adapter (Metal, IntegratedGpu)".to_owned());
        app
    });
    assert_eq!(keep.copied(), None);
    settled(&mut h, "Copy version info").click();
    h.run_steps(4);
    let text = keep.copied().expect("Copy wrote to the clipboard");
    let machine = format!("OS: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let mut from = 0;
    for part in ["PdfCraft ", NIGHTLY, "c8cf30aa", "built 2026-12-02", machine.as_str(), "GPU, Test Adapter (Metal, IntegratedGpu)"] {
        let at = text[from..].find(part).unwrap_or_else(|| panic!("{part:?} missing or out of order in {text}"));
        from += at + part.len();
    }
    assert!(text.contains(&format!("\n{machine}\n")), "{text}");
    assert!(text.ends_with("Renderer: GPU, Test Adapter (Metal, IntegratedGpu)"), "{text}");
    assert!(!text.contains("c8cf30aa1"), "only 8 characters of the commit: {text}");
    assert!(!text.contains(&format!("PdfCraft {}\n", env!("CARGO_PKG_VERSION"))), "the app's own version, not the release's: {text}");
}

/// A nightly's version string, which differs from the release version in `Cargo.toml`.
const NIGHTLY: &str = "0.22.0-nightly.20261129.17.1.gabcdef012345";
