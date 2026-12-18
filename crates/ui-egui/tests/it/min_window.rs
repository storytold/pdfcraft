//! The smallest window (#1913): at `MIN_WINDOW_SIZE` the top bar keeps the menus and the command
//! search reachable. The workspaces (Edit, Convert, E-Sign) are in the Edit and Sign menus.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pidf_ui_egui::{MIN_WINDOW_SIZE, PiDFApp};

fn harness(size: egui::Vec2) -> Harness<'static, PiDFApp> {
    let mut h = Harness::builder().with_size(size).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.set_option("mode", "all").unwrap();
        app
    });
    h.run_steps(8);
    h
}

#[test]
fn at_the_minimum_width_the_menus_and_search_stay() {
    let h = harness(egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]));
    assert!(h.query_by_role_and_label(Role::Button, "Find tools and commands").is_some(), "command search is reachable");
    // The menu bar folds the titles that don't fit into "⋯", or all of them into one "Menu" when not
    // even the first fits (craft-menu's `MenuBarUi`). macOS's system font is wider, and at this width
    // the bar is the "Menu" button there; a real macOS window has the native menu bar instead.
    let menus = |h: &Harness<'static, PiDFApp>, label| h.query_by_role_and_label(Role::MenuItem, label).is_some();
    let folded = cfg!(target_os = "macos") && menus(&h, "Menu");
    assert!(menus(&h, "File") || folded, "main menu reachable");
}

#[test]
fn no_window_has_workspace_tabs() {
    for size in [egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]), egui::vec2(1400.0, 900.0)] {
        let h = harness(size);
        for mode in ["Convert", "E-Sign", "Tools"] {
            assert!(h.query_by_role_and_label(Role::Button, mode).is_none(), "no {mode} tab or fold menu at {size:?}");
        }
    }
}

fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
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

fn protected(user: &str, owner: &str, permissions: i32) -> Vec<u8> {
    protected_with(pidf_cos::Algorithm::Aes256, user, owner, permissions)
}

fn protected_with(algorithm: pidf_cos::Algorithm, user: &str, owner: &str, permissions: i32) -> Vec<u8> {
    let mut doc = pidf_cos::Document::open(std::sync::Arc::new(fixture(2))).unwrap();
    doc.set_encryption(&pidf_cos::NewEncryption {
        algorithm,
        user_password: user,
        owner_password: owner,
        permissions,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    pidf_cos::write_full(&doc, &Default::default()).unwrap()
}

/// A narrow window: the stacked notice bar keeps both buttons inside the window and apart.
#[test]
fn the_stacked_notice_keeps_its_buttons_in_view() {
    let mut h = Harness::builder().with_size(egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1])).build_eframe(|_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.set_option("mode", "all").unwrap();
        app.open_bytes("locked.pdf", None, protected("", "owner", 0b0100)).unwrap();
        app
    });
    h.run_steps(8);
    // A tool's pane beside the pages leaves the notice a narrow document area.
    h.state_mut().left = pidf_ui_egui::LeftPanel::Tool("protect");
    h.state_mut().left_open = true;
    h.run_steps(8);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]));
    let msg = h.get_by_label_contains("This document is secured").rect();
    let (unlock, settings) = (h.get_by_label("Unlock…").rect(), h.get_by_label("Security settings").rect());
    for (name, r) in [("unlock", unlock), ("settings", settings)] {
        assert!(window.contains_rect(r), "{name} stays inside the window: {r:?}");
        assert!(r.left() >= msg.left() - 30.0, "{name} is not cut off at the bar's left edge: {r:?} vs {msg:?}");
        assert!(r.top() >= msg.bottom() - 0.5 || r.bottom() <= msg.top() + 0.5, "{name} does not cover the message");
    }
    assert!(!unlock.intersects(settings), "the buttons do not overlap: {unlock:?} {settings:?}");
}
