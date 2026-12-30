//! Edit a PDF ▸ Link: drawing a link, Link Properties, editing and deleting links.

use crate::support::AppHarness as _;
use egui::Pos2;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::LinkAction;
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

fn harness() -> Harness<'static, PdfCraftApp> {
    // 60 fps steps, so two clicks fall inside egui's double-click window.
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    h.run_steps(6);
    h
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    let k = r.width() / 300.0;
    r.min + egui::vec2(x * k, y * k)
}

fn drag(h: &mut Harness<'static, PdfCraftApp>, a: Pos2, b: Pos2) {
    h.hover_at(a);
    h.run_steps(1);
    h.drag_at(a);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(a + (b - a) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(b);
    h.run_steps(3);
}

fn double_click(h: &mut Harness<'static, PdfCraftApp>, c: Pos2) {
    h.hover_at(c);
    h.run_steps(1);
    for _ in 0..2 {
        h.drag_at(c);
        h.step();
        h.drop_at(c);
        h.step();
    }
    h.run_steps(2);
}

fn links(h: &Harness<'static, PdfCraftApp>) -> Vec<pdfcraft_engine::LinkItem> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().links().to_vec()
}

/// Types the address over Link Properties' URL field, which starts with the scheme.
fn type_url(h: &mut Harness<'static, PdfCraftApp>) {
    h.get_by_role_and_label(Role::TextInput, "Link URL").click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(Role::TextInput, "Link URL").type_text("https://example.org");
    h.run_steps(2);
}

/// Draws a link over `a`..`b` with the Link tool and confirms the dialog with a web address.
fn draw_web_link(h: &mut Harness<'static, PdfCraftApp>, a: Pos2, b: Pos2) {
    assert!(h.execute("edit.link"));
    drag(h, a, b);
    h.get_by_role_and_label(Role::Dialog, "Create Link");
    type_url(h);
    h.get_by_label("OK").click();
    h.run_steps(3);
}

#[test]
fn drawing_editing_and_deleting_links() {
    let mut h = harness();
    let (a, b) = (at(&h, 40.0, 300.0), at(&h, 160.0, 320.0));
    draw_web_link(&mut h, a, b);
    let l = links(&h);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].action, LinkAction::Uri("https://example.org".into()));
    // Double-click opens Link Properties; switch to a page action.
    let c = at(&h, 100.0, 310.0);
    double_click(&mut h, c);
    h.get_by_role_and_label(Role::Dialog, "Link Properties");
    h.get_by_label("Go to a page view").click();
    h.run_steps(3);
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(links(&h)[0].action, LinkAction::Page { page: 0, zoom: pdfcraft_engine::LinkZoom::FitPage });
    // Delete the selected link.
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert!(links(&h).is_empty());
}

/// Under the Link tool a link is a Tab stop: the focus selects it, Enter opens Link Properties as a double click does,
/// and Delete removes it.
#[test]
fn the_link_tool_selects_edits_and_deletes_a_link_from_the_keyboard() {
    let mut h = harness();
    let (a, b) = (at(&h, 40.0, 300.0), at(&h, 160.0, 320.0));
    draw_web_link(&mut h, a, b);
    assert_eq!(links(&h).len(), 1);
    // A click on free page space puts the keyboard on the page and leaves no link selected.
    let free = at(&h, 250.0, 20.0);
    h.hover_at(free);
    h.run_steps(1);
    h.drag_at(free);
    h.step();
    h.drop_at(free);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Dialog, "Link Properties").is_none());
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Dialog, "Link Properties");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Dialog, "Link Properties").is_none());
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert!(links(&h).is_empty(), "Delete removes the link the focus selected");
}

/// Under the Link tool, Tab alone selects a link: Delete then removes it, with no Enter first. Escape on the page
/// clears that selection, so a Delete after it leaves the link.
#[test]
fn the_link_tools_tab_selects_a_link_and_escape_on_the_page_lets_it_go() {
    let mut h = harness();
    let (a, b) = (at(&h, 40.0, 300.0), at(&h, 160.0, 320.0));
    draw_web_link(&mut h, a, b);
    let free = at(&h, 250.0, 20.0);
    let click_free = |h: &mut Harness<'static, PdfCraftApp>| {
        h.hover_at(free);
        h.run_steps(1);
        h.drag_at(free);
        h.step();
        h.drop_at(free);
        h.run_steps(3);
    };
    click_free(&mut h);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Dialog, "Link Properties").is_none());
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert_eq!(links(&h).len(), 1, "Escape on the page cleared the selection");
    click_free(&mut h);
    h.key_press(egui::Key::Tab);
    h.run_steps(3);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert!(links(&h).is_empty(), "Tab selected the link, so Delete removes it");
}

/// A drag that starts on a link draws a new link: it selects no link, so cancelling it and pressing Delete removes
/// nothing.
#[test]
fn drawing_a_link_from_on_a_link_selects_nothing() {
    let mut h = harness();
    let (a, b) = (at(&h, 40.0, 300.0), at(&h, 160.0, 320.0));
    draw_web_link(&mut h, a, b);
    assert_eq!(links(&h).len(), 1);
    // Nothing is selected: a click on free page space puts the keyboard on the page.
    let free = at(&h, 250.0, 20.0);
    h.hover_at(free);
    h.run_steps(1);
    h.drag_at(free);
    h.step();
    h.drop_at(free);
    h.run_steps(3);
    // Draw from the middle of the existing link down to free page space, then cancel the dialog.
    let (from, to) = (at(&h, 100.0, 310.0), at(&h, 200.0, 200.0));
    drag(&mut h, from, to);
    h.get_by_role_and_label(Role::Dialog, "Create Link");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Dialog, "Create Link").is_none());
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert_eq!(links(&h).len(), 1, "the drag selected no link, so Delete leaves it");
}

#[test]
fn link_properties_sets_the_page_view_zoom() {
    use pdfcraft_engine::LinkZoom;
    let mut h = harness();
    assert!(h.execute("edit.link"));
    let (a, b) = (at(&h, 40.0, 300.0), at(&h, 160.0, 320.0));
    drag(&mut h, a, b);
    h.get_by_role_and_label(Role::Dialog, "Create Link");
    h.get_by_label("Go to a page view").click();
    h.run_steps(3);
    // The field's caption and the toolbar's zoom carry the name too: the choice is the drop-down.
    h.get_by_role_and_label(Role::ComboBox, "Zoom").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::ListBoxOption, "200%").scroll_to_me();
    h.run_steps(3);
    h.get_by_role_and_label(Role::ListBoxOption, "200%").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(links(&h)[0].action, LinkAction::Page { page: 0, zoom: LinkZoom::Percent(200.0) });
}

/// A 300 x 400 page with this `/Rotate` and a link over [`LINKED`], in a view turned by `view` degrees.
fn turned(page_rotate: u16, view: &str) -> Harness<'static, PdfCraftApp> {
    let [x0, y0, x1, y1] = LINKED;
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate {page_rotate} /Annots [4 0 R] >> endobj\n4 0 obj << /Type /Annot /Subtype /Link /Rect [{x0} {y0} {x1} {y1}] /Border [0 0 0] /A << /S /URI /URI (https://example.org/) >> >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF"
    );
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "turned.pdf", None, pdf.clone().into_bytes()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    h.set_option("rotate", view).unwrap();
    crate::support::settle(&mut h);
    h
}

/// The link of [`turned`]'s page, in user space: off the page's centre both ways.
const LINKED: [f64; 4] = [40.0, 250.0, 130.0, 290.0];

/// The first page as the view shows it, turned by View ▸ Rotate view.
fn page_map(h: &Harness<'static, PdfCraftApp>) -> pdfcraft_ui_egui::canvas::PageXform {
    let view = &h.state().views[0];
    let page = &h.state().session.get(view.id).unwrap().info.pages[0];
    pdfcraft_ui_egui::canvas::PageXform { rect: view.page_screen_rect(0).unwrap(), rot: view.view.rotation, pw: page.width, ph: page.height }
}

/// Every way a page and the view can be turned that the tests below try.
fn turns() -> impl Iterator<Item = (u16, &'static str)> {
    [0, 90].into_iter().flat_map(|page| ["0", "90", "180", "270"].map(|view| (page, view)))
}

/// A link covers the rectangle drawn for it whichever way View ▸ Rotate view turns the page, on top of the page's
/// own `/Rotate`, in the document as it is written.
#[test]
fn a_link_drawn_in_a_turned_view_covers_what_was_drawn() {
    let mut wrong = Vec::new();
    for (page_rotate, view) in turns() {
        let mut h = turned(page_rotate, view);
        let map = page_map(&h);
        // Near one corner of the page as displayed, so a wrong mapping lands elsewhere or outside.
        let [a, b] = [[180.0, 30.0], [270.0, 90.0]].map(|[x, y]: [f32; 2]| map.norm_to_screen(x / map.pw, y / map.ph));
        draw_web_link(&mut h, a, b);
        let s = h.state();
        let doc = s.session.get(s.views[0].id).unwrap();
        let mut session = pdfcraft_engine::Session::new();
        let written = session.open("written.pdf", None, doc.bytes.clone(), None).unwrap();
        let written = session.get(written).unwrap();
        let link = written.links().iter().find(|l| l.action == LinkAction::Uri("https://example.org".into())).expect("the new link").rect;
        let [p, q] = [[180.0, 30.0], [270.0, 90.0]].map(|[x, y]| doc.info.pages[0].view_to_user(x, y).map(f64::from));
        let expected = [p[0].min(q[0]), p[1].min(q[1]), p[0].max(q[0]), p[1].max(q[1])];
        if link.iter().zip(expected).any(|(l, e)| (l - e).abs() > 1.5) {
            wrong.push(format!("page {page_rotate}, view {view}: the link is at {link:?}, not {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The Link tool outlines a link where the link is, selected or not, whichever way the page and the view are turned.
#[test]
fn a_links_outline_is_on_the_link_in_a_turned_view() {
    /// The bounds of what differs between two pictures of the window, in `area`.
    fn changed(a: &image::RgbaImage, b: &image::RgbaImage, area: egui::Rect) -> egui::Rect {
        let mut bounds = egui::Rect::NOTHING;
        for y in area.top() as u32 + 1..(area.bottom() as u32).min(a.height()) {
            for x in area.left() as u32 + 1..(area.right() as u32).min(a.width()) {
                if a.get_pixel(x, y).0.iter().zip(b.get_pixel(x, y).0).any(|(a, b)| a.abs_diff(b) > 24) {
                    bounds.extend_with(Pos2::new(x as f32, y as f32));
                }
            }
        }
        bounds
    }
    let _gpu = crate::gpu();
    let mut wrong = Vec::new();
    for (page_rotate, view) in turns() {
        let mut h = turned(page_rotate, view);
        let map = page_map(&h);
        let link = {
            let s = h.state();
            map.user_rect_f64(&s.session.get(s.views[0].id).unwrap().info, 0, LINKED)
        };
        let visible = map.rect.intersect(h.state().views[0].viewport_rect());
        assert!(visible.contains_rect(link.expand(10.0)), "page {page_rotate}, view {view}: the link is in sight");
        // The pointer waits beside the page, where it hovers nothing.
        let aside = Pos2::new(map.rect.left() - 20.0, map.rect.center().y);
        h.hover_at(aside);
        // Not by its command, whose notice could lie over the page.
        h.state_mut().quick_tool = QuickTool::Link;
        h.run_steps(2);
        let faint = h.render().unwrap();
        h.hover_at(link.center());
        h.run_steps(1);
        h.drag_at(link.center());
        h.step();
        h.drop_at(link.center());
        h.run_steps(2);
        assert_eq!(h.state().views[0].session.links.selected, Some((0, 0)), "page {page_rotate}, view {view}: a click on the link selects it");
        h.hover_at(aside);
        h.run_steps(2);
        let selected = h.render().unwrap();
        // The link itself draws nothing: without it, only its outline is gone.
        h.key_press(egui::Key::Delete);
        h.run_steps(3);
        assert!(links(&h).is_empty(), "page {page_rotate}, view {view}: Delete removes the selected link");
        crate::support::settle(&mut h);
        let plain = h.render().unwrap();
        for (what, shot) in [("unselected", &faint), ("selected", &selected)] {
            let outline = changed(&plain, shot, visible);
            if !outline.is_positive() || outline.min.distance(link.min) > 6.0 || outline.max.distance(link.max) > 6.0 {
                wrong.push(format!("page {page_rotate}, view {view}, {what}: outlined at {outline:?}, the link is at {link:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// One page with a link whose destination has a position, which Link Properties doesn't show.
const POSITIONED: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Annots [4 0 R] >> endobj
4 0 obj << /Type /Annot /Subtype /Link /Rect [40 40 160 60] /Border [0 0 0] /Dest [3 0 R /XYZ 100 300 2] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

#[test]
fn an_appearance_edit_keeps_the_destination_as_written() {
    use pdfcraft_render::{DestView, LinkTarget};
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "positioned.pdf", None, POSITIONED.to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
            app
        }
    });
    h.run_steps(6);
    let positioned = LinkTarget::Page(0, DestView::Xyz { left: Some(100.0), top: Some(300.0), zoom: Some(2.0) });
    let target = |h: &Harness<'static, PdfCraftApp>| {
        let s = h.state();
        s.session.get(s.views[0].id).unwrap().info.links[0].target.clone()
    };
    assert_eq!(target(&h), positioned);
    assert!(h.execute("edit.link"));
    h.run_steps(2);
    // The link lies at y 340..360 from the top of the 400 pt page.
    let c = at(&h, 100.0, 350.0);
    double_click(&mut h, c);
    h.get_by_role_and_label(Role::Dialog, "Link Properties");
    h.get_by_role_and_label(Role::ComboBox, "Link Type").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ListBoxOption, "Visible Rectangle").click();
    h.run_steps(2);
    h.get_by_label("Other colour…").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Hex color").click();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_role_and_label(Role::TextInput, "Hex color").type_text("FF0000");
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(links(&h)[0].style.color, [1.0, 0.0, 0.0], "the edit applied");
    assert_eq!(target(&h), positioned, "the destination is not rewritten without its position");
}

#[test]
fn removing_all_links_and_undo() {
    let mut h = harness();
    let (a, b) = (at(&h, 40.0, 300.0), at(&h, 160.0, 320.0));
    draw_web_link(&mut h, a, b);
    assert_eq!(links(&h).len(), 1);

    // Execute remove all links command
    assert!(h.execute("edit.remove_links"));
    h.run_steps(3);
    assert_eq!(links(&h).len(), 0);

    // Undo restores the link
    h.undo();
    h.run_steps(3);
    assert_eq!(links(&h).len(), 1);
}

fn right_click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
}

#[test]
fn the_link_context_menu_shows_only_for_a_right_click_on_a_link() {
    let mut h = harness();
    let (a, b) = (at(&h, 40.0, 100.0), at(&h, 160.0, 120.0));
    draw_web_link(&mut h, a, b);
    let (on_link, away) = (at(&h, 100.0, 110.0), at(&h, 250.0, 200.0));
    // Select the link with the Link tool, then right-click away from it: the menu there is
    // not the link's.
    h.hover_at(on_link);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: on_link, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.event(egui::Event::PointerButton { pos: on_link, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    assert!(h.state().views[0].session.links.selected.is_some());
    right_click(&mut h, away);
    assert!(h.query_by_label("Remove all links").is_none(), "a right-click away from the link got the link menu");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    // A right-click on the link gets it, with the Select tool too.
    h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::Select;
    h.run_steps(2);
    right_click(&mut h, on_link);
    h.get_by_label("Remove all links").click();
    h.run_steps(3);
    assert!(links(&h).is_empty());
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_undo(), Some("Remove all links"));
}
