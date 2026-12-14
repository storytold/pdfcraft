//! The smallest window (#1913): at `MIN_WINDOW_SIZE` the mode bar keeps the menus, the modes and
//! the command search reachable and inside the window, instead of hiding them under each other.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{MIN_WINDOW_SIZE, PdfCraftApp};

fn harness(size: egui::Vec2) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(size).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app
        }
    });
    h.run_steps(8);
    h
}

#[test]
fn the_all_tools_heading_aligns_with_its_list_on_home() {
    let h = harness(egui::vec2(1400.0, 900.0));
    let panel = h.get_by_role_and_label(Role::TabPanel, "All tools").rect();
    let title = h.get_by_role_and_label(Role::Label, "All tools").rect();
    let list = h.get_by_role_and_label(Role::List, "All tools").rect();
    assert!(title.left() > panel.left(), "the heading touches the panel edge: {title:?}, {panel:?}");
    assert!((title.left() - list.left()).abs() <= 1.0, "the heading and list have different insets: {title:?}, {list:?}");
}

#[test]
fn the_command_search_and_document_buttons_follow_the_window_edge() {
    let mut h = harness(egui::vec2(1200.0, 800.0));
    for width in [1200.0, 1560.0] {
        h.set_size(egui::vec2(width, 800.0));
        h.run_steps(4);
        let search = h.get_by_label("Find tools and commands").rect();
        let info = h.get_by_role_and_label(Role::Button, "Document properties…").rect();
        let save = h.get_by_role_and_label(Role::Button, "Save").rect();
        let print = h.get_by_role_and_label(Role::Button, "Print…").rect();
        let panel = h.get_by_role_and_label(Role::TabPanel, "All tools").rect();
        assert!(search.bottom() <= panel.top(), "the dock clips the search: {search:?}, {panel:?}");
        assert!(search.right() <= info.left() && info.right() <= save.left() && save.right() <= print.left());
        assert!((0.0..print.width()).contains(&(width - print.right())), "Print stays at the end of the row at {width}: {print:?}");
    }
}

#[test]
fn home_separates_cards_more_than_a_heading_from_its_tools() {
    let h = harness(egui::vec2(1280.0, 800.0));
    let community = h.get_by_role_and_label(Role::Group, "Join the ArtCraft community").rect();
    let recommended = h.get_by_role_and_label(Role::Group, "Recommended tools");
    let title = recommended.get_by_role_and_label(Role::Label, "Recommended tools").rect();
    let grid = recommended.get_by_role_and_label(Role::ListBox, "Recommended tools").rect();
    assert!(recommended.rect().top() - community.bottom() > grid.top() - title.bottom());
}

#[test]
fn at_the_minimum_width_the_menus_the_modes_and_search_stay_reachable() {
    let h = harness(egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]));
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]));
    let search = h.get_by_label("Find tools and commands").rect();
    assert!(window.contains_rect(search), "command search is inside the window: {search:?}");
    // The strip shows the current mode whatever the room; the rest fit or fold into its overflow.
    // The tool panel is headed by a tab of the same name ("All tools"), so take the strip's: the topmost.
    let mode = h
        .get_all_by_role_and_label(Role::Tab, "All tools")
        .map(|t| t.rect())
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("the mode strip's current tab");
    assert!(window.contains_rect(mode), "the current mode is inside the window: {mode:?}");
    assert!(!mode.intersects(search), "the mode strip and the search do not overlap: {mode:?} {search:?}");
    // The menu bar folds the titles that don't fit into "⋯", or all of them into one "Menu" when not
    // even the first fits (craft-menu's `MenuBarUi`). macOS's system font is wider, and at this width
    // the bar is the "Menu" button there; a real macOS window has the native menu bar instead.
    let menus = |label| h.query_by_role_and_label(Role::MenuItem, label);
    let bar = menus("File").or_else(|| if cfg!(target_os = "macos") { menus("Menu") } else { None });
    let bar = bar.expect("main menu reachable").rect();
    assert!(window.contains_rect(bar), "the menus are inside the window: {bar:?}");
    assert!(!bar.intersects(search), "the menus and the search do not overlap: {bar:?} {search:?}");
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
    protected_with(pdfcraft_cos::Algorithm::Aes256, user, owner, permissions)
}

fn protected_with(algorithm: pdfcraft_cos::Algorithm, user: &str, owner: &str, permissions: i32) -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(fixture(2))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm,
        user_password: user,
        owner_password: owner,
        permissions,
        encrypt_metadata: true,
        seed: [4; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

#[test]
fn word_count_refusal_hides_options_when_copying_is_forbidden() {
    let mut h = harness(egui::vec2(1200.0, 900.0));
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "locked.pdf", None, protected("", "owner", 0b0100)).unwrap();
    h.state_mut().run_command(&ctx, "file.word_count");
    h.run_steps(4);
    assert!(h.query_by_label("Current page only").is_none(), "options are unavailable when copying is forbidden");
    assert!(h.query_by_label_contains("security settings don't allow copying").is_some(), "the refusal explains why");
}

/// A narrow window: the stacked notice bar keeps both buttons inside the window and apart.
#[test]
fn the_stacked_notice_keeps_its_buttons_in_view() {
    fn message_rect(shape: &egui::Shape) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().find_map(message_rect),
            egui::Shape::Text(text) if text.galley.text().starts_with("This document is secured") => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
            }
            _ => None,
        }
    }
    let mut h = Harness::builder().with_size(egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1])).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "locked.pdf", None, protected("", "owner", 0b0100)).unwrap();
            app
        }
    });
    h.run_steps(8);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]));
    let msg = h.output().shapes.iter().find_map(|shape| message_rect(&shape.shape)).expect("the notice message is painted");
    let (unlock, settings) = (h.get_by_label("Unlock…").rect(), h.get_by_label("Security settings").rect());
    for (name, r) in [("unlock", unlock), ("settings", settings)] {
        assert!(window.contains_rect(r), "{name} stays inside the window: {r:?}");
        assert!(r.left() >= msg.left() - 30.0, "{name} is not cut off at the bar's left edge: {r:?} vs {msg:?}");
        assert!(r.top() >= msg.bottom() - 0.5 || r.bottom() <= msg.top() + 0.5, "{name} does not cover the message");
    }
    assert!(!unlock.intersects(settings), "the buttons do not overlap: {unlock:?} {settings:?}");
}
