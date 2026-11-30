//! Crop tool and Set Page Boxes in the real shell (egui_kittest).

use crate::support::AppHarness as _;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::{Edit, PageBox};
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app.set_option(&egui::Context::default(), "zoom", "150").unwrap();
            app
        }
    });
    h.run_steps(6);
    h
}

fn size(h: &Harness<'static, PdfCraftApp>, page: usize) -> (f32, f32) {
    let s = h.state();
    let p = &s.session.get(s.views[0].id).unwrap().info.pages[page];
    (p.width, p.height)
}

/// Whether Set Page Boxes is open.
fn boxes_open(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.query_by_role_and_label(Role::Dialog, "Set Page Boxes").is_some()
}

/// Drags from `a` to `b` with the primary button, in steps.
fn drag(h: &mut Harness<'static, PdfCraftApp>, a: egui::Pos2, b: egui::Pos2) {
    h.hover_at(a);
    h.run_steps(1);
    h.drag_at(a);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(a + (b - a) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(b);
    h.run_steps(4);
}

/// Types `value` into the margin row labelled `side`.
fn type_margin(h: &mut Harness<'static, PdfCraftApp>, side: &str, value: &str) {
    h.get_by_label(side).click();
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_label(side).type_text(value);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
}

#[test]
fn the_crop_tool_crops_to_the_dragged_rectangle_then_returns_to_select() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    assert_eq!(h.state().quick_tool, QuickTool::Crop);
    h.run_steps(2);
    crop_middle_half(&mut h);
}

#[test]
fn quick_toolbar_crop_is_hidden_on_home_and_in_read_mode() {
    let mut h = harness();
    h.execute("view.read_mode");
    h.run_steps(3);
    assert!(h.query_by_label("Crop pages").is_none());
    h.execute("view.read_mode");
    h.run_steps(3);
    h.get_by_label("Crop pages");
    h.state_mut().active = None;
    h.run_steps(3);
    assert!(h.query_by_label("Crop pages").is_none());
}

/// Draws a rectangle over the middle half of page 0 and confirms Set Page Boxes with OK.
fn crop_middle_half(h: &mut Harness<'static, PdfCraftApp>) {
    drag_middle_half(h);
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert!(!boxes_open(h), "OK closes the dialog");
    let (w, hh) = size(h, 0);
    assert!((w - 150.0).abs() < 2.0 && (hh - 200.0).abs() < 2.0, "{w}×{hh}");
    assert_eq!(size(h, 1), (300.0, 400.0));
    assert_eq!(h.state().quick_tool, QuickTool::Select);
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_undo(), Some("Crop page"));
}

/// Drags a crop rectangle over the middle half of page 0 and checks that Set Page Boxes opens with its margins, for
/// that page alone, and that nothing is cropped yet (#5695).
fn drag_middle_half(h: &mut Harness<'static, PdfCraftApp>) {
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    // The middle half of the page in both directions.
    let (a, b) = (r.min + r.size() * 0.25, r.min + r.size() * 0.75);
    drag(h, a, b);
    assert!(boxes_open(h), "a drawn rectangle opens Set Page Boxes");
    assert_eq!(size(h, 0), (300.0, 400.0), "nothing is cropped before OK");
    assert_eq!(h.state().quick_tool, QuickTool::Select, "one rectangle, then back to Select");
    let d = &h.state().boxes_draft;
    assert_eq!(d.drawn.map(|d| d.page), Some(0), "the dialog is for the page drawn on");
    assert_eq!(d.which, PageBox::Crop);
    assert_eq!(d.range.pages(2, 0, &[]), [0], "that page alone, of the two");
    // Left, bottom, right, top: a quarter of the 300 × 400 page in from each side.
    for (m, want) in d.margins.iter().zip([75.0, 100.0, 75.0, 100.0]) {
        assert!((m - want).abs() < 2.0, "{:?}", d.margins);
    }
}

#[test]
fn set_page_boxes_dialog_applies_margins_to_the_chosen_pages() {
    let mut h = harness();
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    h.get_by_role_and_label(Role::Dialog, "Set Page Boxes");
    // One inch off every side (the units default to inches).
    for side in ["Top", "Bottom", "Left", "Right"] {
        type_margin(&mut h, side, "1");
    }
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert!(h.query_by_label("Set Page Boxes").is_none(), "OK closes the dialog");
    assert_eq!(size(&h, 0), (156.0, 256.0));
    assert_eq!(size(&h, 1), (156.0, 256.0), "All pages by default");
    // Set to zero resets the box.
    h.execute("page.boxes");
    h.run_steps(3);
    h.get_by_label("Set to zero").click();
    h.run_steps(1);
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert_eq!(size(&h, 0), (300.0, 400.0));
}

#[test]
fn the_crop_tool_leaves_the_page_grid_so_a_page_can_be_cropped() {
    let mut h = harness();
    // The Organize panel's thumbnail grid is on screen for this view: choosing
    // "Crop pages" from it must leave the grid so the canvas handles a drag on
    // a page instead of returning early to organize_grid.
    h.state_mut().views[0].organize = true;
    assert!(h.execute("page.crop"));
    assert_eq!(h.state().quick_tool, QuickTool::Crop);
    assert!(!h.state().views[0].organize, "\"page.crop\" must clear view.organize");
    h.run_steps(2);
    drag_middle_half(&mut h);
    h.get_by_label("OK").click();
    h.run_steps(4);
    let (w, hh) = size(&h, 0);
    assert!((w - 150.0).abs() < 2.0 && (hh - 200.0).abs() < 2.0, "{w}×{hh}");
    assert_eq!(size(&h, 1), (300.0, 400.0));
}

#[test]
fn a_drawn_crop_rectangle_can_be_fine_tuned_before_it_is_applied() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    h.run_steps(2);
    drag_middle_half(&mut h);
    // Keep the left edge: a zero margin leaves it at the media box (#5695).
    type_margin(&mut h, "Left", "0");
    h.get_by_label("OK").click();
    h.run_steps(4);
    let (w, hh) = size(&h, 0);
    assert!((w - 225.0).abs() < 2.0 && (hh - 200.0).abs() < 2.0, "{w}×{hh}");
    assert_eq!(size(&h, 1), (300.0, 400.0), "only the page the rectangle was drawn on");
}

#[test]
fn a_crop_rectangle_drawn_on_a_page_mostly_scrolled_away_crops_that_page() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    h.run_steps(2);
    // Scroll until only a strip of page 0's bottom is left at the top of the view, so page 1
    // fills most of it and is current.
    let middle = h.state().views[0].page_screen_rect(0).unwrap().center();
    for _ in 0..60 {
        let top = h.state().views[0].viewport_rect().top();
        if h.state().views[0].page_screen_rect(0).is_some_and(|r| r.max.y <= top + 150.0) {
            break;
        }
        h.hover_at(middle);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -40.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(3);
    }
    h.run_steps(6);
    assert_eq!(h.state().views[0].current(), 1, "scrolled to page 1");
    // A strip across the bottom of page 0, the part of it left on screen.
    let r0 = h.state().views[0].page_screen_rect(0).unwrap();
    assert!(r0.max.y - 40.0 > h.state().views[0].viewport_rect().top(), "the strip is on screen");
    let a = egui::pos2(r0.min.x + r0.width() * 0.25, r0.max.y - 40.0);
    let b = egui::pos2(r0.min.x + r0.width() * 0.75, r0.max.y - 10.0);
    // Pressing a page makes it current (as clicking one does); the dialog is bound to the page
    // drawn on either way, not to whichever page is current when it is answered.
    drag(&mut h, a, b);
    assert!(boxes_open(&h));
    assert_eq!(h.state().boxes_draft.drawn.map(|d| d.page), Some(0), "the dialog is for the page the rectangle was drawn on");
    assert_eq!(h.state().boxes_draft.seeded, Some((0, PageBox::Crop)), "and keeps its margins");
    // Moving to another page edits nothing: the dialog stays open and still crops page 0.
    h.state_mut().views[0].go_to_page(1);
    h.run_steps(4);
    assert_eq!(h.state().views[0].current(), 1);
    assert!(boxes_open(&h), "navigating does not close it");
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert_eq!(size(&h, 1), (300.0, 400.0), "the current page is left alone");
    // The middle half across and a strip of the bottom: page 0, not the page shown most.
    let (w, hh) = size(&h, 0);
    assert!((w - 150.0).abs() < 2.0 && (5.0..=25.0).contains(&hh), "page 0 is cropped to the strip: {w}×{hh}");
}

#[test]
fn set_page_boxes_closed_with_escape_after_a_drawn_rectangle_forgets_its_page() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    h.run_steps(2);
    drag_middle_half(&mut h);
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(!boxes_open(&h), "Escape closes it");
    assert_eq!(h.state().boxes_draft.drawn, None, "opened again by any route, it is for the current page");
    assert_eq!(size(&h, 0), (300.0, 400.0), "and nothing is cropped");
}

#[test]
fn cancelling_set_page_boxes_after_a_drawn_rectangle_crops_nothing() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    h.run_steps(2);
    drag_middle_half(&mut h);
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(!boxes_open(&h));
    assert_eq!(size(&h, 0), (300.0, 400.0));
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_undo(), None);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "Cancel goes back to Select too");
    // Set Page Boxes opened afterwards starts from the page's own box, not the old rectangle.
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    assert_eq!(h.state().boxes_draft.margins, [0.0; 4]);
    assert_eq!(h.state().boxes_draft.drawn, None);
}

/// A crop rectangle drawn on page 1, then the pages reordered while Set Page Boxes is still open (as an automation tool
/// or the control channel can): index 0 now names the other page, so the dialog closes rather than crop it, and OK can
/// no longer reach either page.
#[test]
fn a_crop_rectangle_draft_closes_when_its_page_moves() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    h.run_steps(2);
    drag_middle_half(&mut h);
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, Edit::MovePages { pages: vec![0], to: 1 }));
    h.run_steps(4);
    assert!(!boxes_open(&h), "the draft for the page drawn on closes");
    assert_eq!(h.state().boxes_draft.drawn, None);
    // Were it still open, its OK would crop whichever page is at index 0 now.
    if let Some(ok) = h.query_by_label("OK") {
        ok.click();
        h.run_steps(4);
    }
    assert_eq!(size(&h, 0), (300.0, 400.0), "the page now first is not cropped");
    assert_eq!(size(&h, 1), (300.0, 400.0), "nor the page drawn on");
    assert_ne!(h.state().session.get(h.state().views[0].id).unwrap().can_undo(), Some("Crop page"));
}

/// A crop rectangle drawn in one document, then another document already open in a tab coming forward (the system
/// opening that file again, which focuses its tab) while Set Page Boxes is still open: the draft is the first
/// document's alone, so the dialog closes and neither document is cropped. Its margins never reach the page of the
/// same number in the other document.
#[test]
fn a_crop_rectangle_draft_closes_when_another_document_comes_forward() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-pageboxes-tabs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (first, second) = (dir.join("first.pdf"), dir.join("second.pdf"));
    for path in [&first, &second] {
        std::fs::write(path, FIXTURE).unwrap();
    }
    let (first_path, second_path) = (first.to_string_lossy().into_owned(), second.to_string_lossy().into_owned());
    let (a, b) = (first_path.clone(), second_path.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let ctx = egui::Context::default();
        let mut app = crate::control::new_app();
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "second.pdf", Some(b), FIXTURE.to_vec()).unwrap();
        app.open_bytes(&ctx, "first.pdf", Some(a), FIXTURE.to_vec()).unwrap();
        app.set_option(&ctx, "left", "closed").unwrap();
        app.set_option(&ctx, "zoom", "150").unwrap();
        app
    });
    h.run_steps(6);
    let view_of = |h: &Harness<'static, PdfCraftApp>, name: &str| {
        h.state().views.iter().position(|v| h.state().session.get(v.id).is_some_and(|d| d.name == name)).unwrap()
    };
    let size_in = |h: &Harness<'static, PdfCraftApp>, name: &str| {
        let s = h.state();
        let p = &s.session.get(s.views[view_of(h, name)].id).unwrap().info.pages[0];
        (p.width, p.height)
    };
    let first_view = view_of(&h, "first.pdf");
    assert_eq!(h.state().active, Some(first_view), "the document opened last is in front");

    assert!(h.execute("page.crop"));
    h.run_steps(2);
    let r = h.state().views[first_view].page_screen_rect(0).unwrap();
    drag(&mut h, r.min + r.size() * 0.25, r.min + r.size() * 0.75);
    assert!(boxes_open(&h), "the rectangle opens Set Page Boxes");

    // The other file, opened again from the system, comes forward with the dialog still open.
    assert_eq!(h.state_mut().open_path(&second_path), pdfcraft_ui_egui::OpenOutcome::Focused);
    h.run_steps(4);
    assert_eq!(h.state().active, Some(view_of(&h, "second.pdf")));
    assert!(!boxes_open(&h), "the first document's draft closes");
    if let Some(ok) = h.query_by_label("OK") {
        ok.click();
        h.run_steps(4);
    }
    assert_eq!(size_in(&h, "second.pdf"), (300.0, 400.0), "the other document's page is not cropped");
    assert_eq!(size_in(&h, "first.pdf"), (300.0, 400.0), "nothing was applied to the first either");
    let _ = std::fs::remove_dir_all(&dir);
}
