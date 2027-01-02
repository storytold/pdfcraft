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
fn the_all_tools_header_aligns_with_its_list_and_fits_its_title_on_home() {
    let h = harness(egui::vec2(1400.0, 900.0));
    let group = h.get_by_role_and_label(Role::TabPanel, "All tools");
    // The panel's title is its tab, as the mode above it is one of the same name.
    let title = group.get_by_role_and_label(Role::Tab, "All tools").rect();
    let [action, close] = ["Expand all tools", "Close All tools"].map(|name| group.get_by_role_and_label(Role::Button, name).rect());
    let list = h.get_by_role_and_label(Role::List, "All tools").rect();
    assert!(action.left() > group.rect().left(), "the header touches the panel edge: {action:?}, {:?}", group.rect());
    assert!((action.left() - list.left()).abs() <= 1.0, "the header and list have different insets: {action:?}, {list:?}");
    assert!(action.right() <= title.left() && title.right() <= close.left(), "action, title, Close: {action:?} {title:?} {close:?}");
    // All of the text is painted: not shortened, inside its tab and not clipped.
    let whole = h.output().shapes.iter().any(|paint| match &paint.shape {
        egui::Shape::Text(text) if text.galley.text() == "All tools" => {
            let rect = text.visual_bounding_rect();
            !text.galley.elided && title.expand(1.0).contains_rect(rect) && paint.clip_rect.expand(1.0).contains_rect(rect)
        }
        _ => false,
    });
    assert!(whole, "the panel cuts its own title short: {title:?}");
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

/// A document with Tools and page thumbnails open, plus Comments and Layers when requested, each in its own column.
fn with_panels(size: egui::Vec2, columns: usize) -> Harness<'static, PdfCraftApp> {
    use craft::behavior::dock::{Action, DockPlacement, Permissions, Target};
    use pdfcraft_ui_egui::side_panels::PanelId;
    let mut h = Harness::builder().with_size(size).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, fixture(3)).unwrap();
        app.set_option(&egui::Context::default(), "panel", "pages").unwrap();
        if columns >= 3 {
            app.set_option(&egui::Context::default(), "panel", "comments").unwrap();
            let to = Target::at(PanelId::Tools, DockPlacement::column(true));
            std::sync::Arc::make_mut(&mut app.dock)
                .apply(Action::move_panel(PanelId::Pages, to), false, |_| Permissions::ALL)
                .expect("the thumbnails take a column beside the tools");
            app.set_option(&egui::Context::default(), "panel", "pages").unwrap();
        }
        if columns >= 4 {
            let to = Target::at(PanelId::Pages, DockPlacement::column(true));
            std::sync::Arc::make_mut(&mut app.dock)
                .apply(Action::move_panel(PanelId::Layers, to), false, |_| Permissions::ALL)
                .expect("layers take a column beside the thumbnails");
            app.set_option(&egui::Context::default(), "panel", "layers").unwrap();
        }
        app
    });
    h.run_steps(8);
    h
}

/// The rects of the Tools panel, the pages, and the other open panels.
fn panel_rects(h: &Harness<'static, PdfCraftApp>) -> (egui::Rect, egui::Rect, Vec<egui::Rect>) {
    let tools = h.get_by_role_and_label(Role::TabPanel, "All tools").rect();
    let page = h.get_by_role_and_label(Role::Canvas, "Pages").rect();
    let side = ["Page thumbnails", "Comments", "Layers"]
        .into_iter()
        .flat_map(|label| h.query_all_by_role_and_label(Role::TabPanel, label).map(|n| n.rect()))
        .collect();
    (tools, page, side)
}

/// The least width a panel may be cut to in a small window.
const HARD_FLOOR: f32 = 48.0;

/// Open panels share a small window with the pages: no panel is drawn over another or over the pages, nothing leaves
/// the window, the pages keep a usable width and each panel keeps room to show something.
fn assert_pages_keep_their_room(h: &Harness<'static, PdfCraftApp>, window: f32, panels: usize) {
    let (tools, page, side) = panel_rects(h);
    assert_eq!(side.len(), panels - 1, "the open panels are found: {side:?}");
    let all: Vec<egui::Rect> = [tools, page].into_iter().chain(side).collect();
    for (i, a) in all.iter().enumerate() {
        assert!(a.left() >= -1.0 && a.right() <= window + 1.0, "a panel leaves the {window} wide window: {a:?}");
        for b in &all[i + 1..] {
            let overlap = a.right().min(b.right()) - a.left().max(b.left());
            assert!(overlap <= 1.0, "two panels overlap by {overlap}: {a:?} {b:?} in {all:?}");
        }
    }
    assert!(page.width() >= (0.4 * window).min(320.0) - 1.0, "the pages are a sliver of the {window} wide window: {page:?}");
    for (i, panel) in all.iter().enumerate().filter(|(i, _)| *i != 1) {
        assert!(panel.width() >= HARD_FLOOR - 1.0, "panel {i} is crushed in the {window} wide window: {panel:?}");
    }
}

/// What the harness draws, kept for looking at (`PDFCRAFT_SHOTS=dir`).
fn save_render(h: &mut Harness<'static, PdfCraftApp>, name: &str) {
    if let Some(dir) = std::env::var_os("PDFCRAFT_SHOTS") {
        h.render().expect("the render").save(std::path::Path::new(&dir).join(name)).expect("the screenshot is saved");
    }
}

#[test]
fn open_panels_leave_the_pages_a_usable_width_in_a_small_window() {
    for columns in [2, 3] {
        for width in [700.0, 560.0, MIN_WINDOW_SIZE[0]] {
            let mut h = with_panels(egui::vec2(width, 520.0), columns);
            assert_pages_keep_their_room(&h, width, columns);
            save_render(&mut h, &format!("after4_kittest_{width}_columns{columns}.png"));
        }
    }
}

#[test]
fn four_columns_leave_room_for_the_page_at_480_points() {
    let h = with_panels(egui::vec2(480.0, 520.0), 4);
    let (tools, page, side) = panel_rects(&h);
    assert_eq!(side.len(), 3, "the open side panels are found: {side:?}");
    assert!(page.width() > 0.0, "the page keeps some width: {page:?}");
    for panel in [tools].into_iter().chain(side) {
        let overlap = panel.right().min(page.right()) - panel.left().max(page.left());
        assert!(overlap <= 1.0, "the panel overlaps the page by {overlap}: {panel:?} {page:?}");
    }
}

#[test]
fn a_wide_window_keeps_the_saved_narrow_tools_width() {
    use craft::behavior::Axis;
    use craft::behavior::dock::{Column, DockEdge, Group, Layout, Node, SplitSize, Workspace};
    use pdfcraft_ui_egui::side_panels::PanelId;

    let mut h = harness(egui::vec2(1400.0, 900.0));
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "doc.pdf", None, fixture(3)).unwrap();
    let width = 53.0;
    let tools = Column::new(vec![Group::new(vec![PanelId::Tools], 0)]).with_width(width);
    let root = Node::split(Axis::X, SplitSize::Ratio(0.2), Node::dock(DockEdge::Start, vec![tools]), Node::tabs(vec![PanelId::Document], 0));
    let saved = serde_json::to_string(&Workspace::new(Layout::new(Some(root), Vec::new()))).expect("save the dock");
    h.state_mut().dock = std::sync::Arc::new(serde_json::from_str(&saved).expect("restore the dock"));
    h.run_steps(8);
    let tools = h.get_by_role_and_label(Role::TabPanel, "All tools").rect();
    assert!((tools.width() - width).abs() <= 1.0, "the Tools panel keeps its saved width of {width}: {tools:?}");
}

#[test]
fn shrinking_the_window_makes_the_panels_give_way_and_widening_it_gives_the_room_back() {
    let mut h = with_panels(egui::vec2(1400.0, 800.0), 3);
    let (_, _, wide) = panel_rects(&h);
    h.set_size(egui::vec2(560.0, 520.0));
    h.run_steps(8);
    assert_pages_keep_their_room(&h, 560.0, 3);
    h.set_size(egui::vec2(1400.0, 800.0));
    h.run_steps(8);
    let (_, _, again) = panel_rects(&h);
    assert!(
        wide.iter().zip(&again).all(|(was, now)| now.width() >= was.width() - 1.0) && wide.len() == again.len(),
        "the panels keep their widths once the room is back: {wide:?} then {again:?}"
    );
}
