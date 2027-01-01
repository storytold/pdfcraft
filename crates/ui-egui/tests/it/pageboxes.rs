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
    harness_with(FIXTURE)
}

fn harness_with(pdf: &'static [u8]) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf.to_vec()).unwrap();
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

/// The gap the dialog keeps between its body and its footer at the app's density; the body is clipped above it.
const FOOTER_GAP: f32 = 16.0;

/// A 1920x1080 window.
const FULL_HD: egui::Vec2 = egui::vec2(1920.0, 1080.0);

/// Opens Set Page Boxes in a `window` (points), at the interface size `scale` when one is given.
fn open_page_boxes(window: egui::Vec2, scale: Option<&'static str>) -> Harness<'static, PdfCraftApp> {
    let mut h = page_boxes_ready(window, scale);
    assert!(h.execute("page.boxes"));
    h.run_steps(4);
    h
}

/// The app in a `window` with the fixture loaded, before Set Page Boxes opens.
fn page_boxes_ready(window: egui::Vec2, scale: Option<&'static str>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(window).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        if let Some(scale) = scale {
            app.set_option(&egui::Context::default(), "ui-scale", scale).unwrap();
        }
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app
    });
    h.run_steps(6);
    h
}

/// The dialog, its preview's slot and its OK button.
fn preview_rects(h: &Harness<'static, PdfCraftApp>) -> (egui::Rect, egui::Rect, egui::Rect) {
    let dialog = h.get_by_role_and_label(Role::Dialog, "Set Page Boxes").rect();
    let preview = h.get_by_role_and_label(Role::Image, "Page 1").rect();
    let ok = h.get_by_role_and_label(Role::Button, "OK").rect();
    (dialog, preview, ok)
}

/// Drags the dialog's edge grip at `edge` by `by`, in steps, as a pointer moves.
fn drag_edge(h: &mut Harness<'static, PdfCraftApp>, edge: egui::Pos2, by: egui::Vec2) {
    h.hover_at(edge);
    h.run_steps(1);
    h.drag_at(edge);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(edge + by * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(edge + by);
    h.run_steps(4);
}

/// The preview's slot is as wide as the dialog's body and runs down to the body's end, a footer gap above the OK
/// button, so the whole page shows. The rect is the preview's own, not clipped by the body, so a body that overflows
/// and would scroll fails the first bound.
#[track_caller]
fn assert_preview_fills_the_room(h: &mut Harness<'static, PdfCraftApp>) {
    let (dialog, preview, ok) = preview_rects(h);
    assert!(preview.width() > dialog.width() * 0.8, "the preview fills the dialog's width: {preview:?} in {dialog:?}");
    assert!(dialog.contains_rect(preview), "the preview is inside the dialog: {preview:?} in {dialog:?}");
    let end = ok.top() - FOOTER_GAP;
    assert!(preview.bottom() <= end, "the preview ends above the footer's gap: {preview:?}, OK {ok:?}");
    assert!(preview.bottom() > end - 2.0, "the preview takes the room down to the footer's gap: {preview:?}, OK {ok:?}");
}

/// At its default size the dialog fits the window and the preview fills the room under the fields.
#[test]
fn set_page_boxes_preview_fills_the_dialog_at_its_default_size() {
    let mut h = open_page_boxes(FULL_HD, None);
    let (dialog, preview, _) = preview_rects(&h);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, FULL_HD);
    assert!(window.contains_rect(dialog), "the dialog fits the window: {dialog:?}");
    assert!(preview.height() > 300.0, "the preview is not a thumbnail at the default size: {preview:?}");
    assert_preview_fills_the_room(&mut h);
}

/// #9076: on first open the preview has no footer measurement yet; with no input after the command, the frames the
/// app asks for itself must bring it to the room under the fields. The footer step's own request is pinned by
/// `a_new_body_end_asks_for_the_pass_that_reads_it`, since here the window's first-show frame also asks for one.
#[test]
fn set_page_boxes_preview_fills_the_room_on_first_open_without_input() {
    let mut h = page_boxes_ready(FULL_HD, None);
    assert!(h.execute("page.boxes"));
    h.run();
    assert_preview_fills_the_room(&mut h);
}

/// At 150% the slot starts between pixels, so this catches a slot height rounded rather than floored, which runs a
/// fraction past the body's end. The footer is the same height in points at any interface size.
#[test]
fn set_page_boxes_preview_ends_at_the_body_at_another_interface_size() {
    let mut h = open_page_boxes(FULL_HD, Some("150"));
    assert!((h.ctx.pixels_per_point() - 1.5).abs() < 0.01, "the interface is drawn at 150%");
    assert_preview_fills_the_room(&mut h);
}

/// Resizing the dialog by its edges resizes the preview with it, down to the least size, where the whole preview
/// still shows with "Pages from" chosen.
#[test]
fn set_page_boxes_preview_follows_the_dialog_down_to_its_least_size() {
    let mut h = open_page_boxes(FULL_HD, None);
    let (dialog, preview, _) = preview_rects(&h);
    // The bottom edge pulled up 160: the slot is shorter.
    drag_edge(&mut h, egui::pos2(dialog.center().x, dialog.bottom() - 1.0), egui::vec2(0.0, -160.0));
    let (shorter, low, _) = preview_rects(&h);
    assert!(shorter.height() < dialog.height() - 100.0, "the dialog's bottom edge shortens it: {dialog:?} -> {shorter:?}");
    assert!(low.height() < preview.height() - 100.0, "the preview shrinks with the dialog: {preview:?} -> {low:?}");
    assert_preview_fills_the_room(&mut h);
    // The right edge pulled out 240: the slot is wider.
    drag_edge(&mut h, egui::pos2(shorter.right() - 1.0, shorter.center().y), egui::vec2(240.0, 0.0));
    let (wider, wide, _) = preview_rects(&h);
    assert!(wider.width() > shorter.width() + 100.0, "the dialog's right edge widens it: {shorter:?} -> {wider:?}");
    assert!(wide.width() > low.width() + 100.0, "the preview grows with the dialog: {low:?} -> {wide:?}");
    assert_preview_fills_the_room(&mut h);
    // Both edges pulled in as far as they go: the least size.
    drag_edge(&mut h, egui::pos2(wider.right() - 1.0, wider.center().y), egui::vec2(-600.0, 0.0));
    let (narrow, ..) = preview_rects(&h);
    drag_edge(&mut h, egui::pos2(narrow.center().x, narrow.bottom() - 1.0), egui::vec2(0.0, -600.0));
    let (least, ..) = preview_rects(&h);
    assert!(least.width() < 430.0 && least.height() < 650.0, "the edges pull the dialog in to its least size: {least:?}");
    assert_preview_fills_the_room(&mut h);
    // "Pages from" enables the From and To fields on the range's line.
    h.get_by_role_and_label(Role::RadioButton, "Pages from").click();
    h.run_steps(3);
    assert_preview_fills_the_room(&mut h);
}

/// In a window shorter than the dialog's least height the dialog fits the window with its footer, and dragging the
/// body's scroll bar down brings the whole preview into view above the footer.
#[test]
fn set_page_boxes_scrolls_its_body_in_a_short_window() {
    let window = egui::vec2(1920.0, 560.0);
    let mut h = open_page_boxes(window, None);
    let (dialog, preview, ok) = preview_rects(&h);
    assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, window).contains_rect(dialog), "the dialog fits the window: {dialog:?}");
    assert!(dialog.contains_rect(ok), "OK shows: {ok:?} in {dialog:?}");
    let end = ok.top() - FOOTER_GAP;
    // The scroll bar runs down the body's right side; its thumb starts at the body's top.
    drag_edge(&mut h, egui::pos2(dialog.right() - 14.0, dialog.top() + 220.0), egui::vec2(0.0, 150.0));
    h.run_steps(4);
    let (_, scrolled, _) = preview_rects(&h);
    assert!(scrolled.top() < preview.top(), "the body scrolls the preview into view: {preview:?} -> {scrolled:?}");
    assert!(scrolled.height() >= 120.0, "the preview shows whole at its least height: {scrolled:?}");
    assert!((scrolled.bottom() - end).abs() <= 1.0, "scrolled to its end, the preview's foot shows above the footer: {scrolled:?}, OK {ok:?}");
}

/// A window a little taller leaves the preview partly in view, cut at the body's end, until the body scrolls.
#[test]
fn set_page_boxes_cuts_its_preview_at_the_body_end_in_a_short_window() {
    let window = egui::vec2(1920.0, 610.0);
    let mut h = open_page_boxes(window, None);
    let (dialog, preview, ok) = preview_rects(&h);
    assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, window).contains_rect(dialog), "the dialog fits the window: {dialog:?}");
    assert!(dialog.contains_rect(ok), "OK shows: {ok:?} in {dialog:?}");
    // The preview keeps its least height beneath the body's end, and the platform reports a node as shown: the part
    // the body's view cuts off has no bounds, so the preview is read at the view's edge until it scrolls in.
    let end = ok.top() - FOOTER_GAP;
    assert!(preview.height() > 0.0 && preview.height() < 120.0, "the body's end cuts the preview short: {preview:?}, OK {ok:?}");
    assert!((preview.bottom() - end).abs() <= 1.0, "the preview is cut at the body's end: {preview:?}, OK {ok:?}");
    drag_edge(&mut h, egui::pos2(dialog.right() - 14.0, dialog.top() + 220.0), egui::vec2(0.0, 150.0));
    h.run_steps(4);
    let (_, scrolled, _) = preview_rects(&h);
    assert!(scrolled.top() < preview.top() - 20.0, "the body scrolls the preview into view: {preview:?} -> {scrolled:?}");
    assert!(scrolled.height() >= 120.0, "the preview shows whole at its least height: {scrolled:?}");
}

/// Ticking Remove white margins shows that the measure is approximate, and the dialog still fits the window, full size
/// or short, with OK in view.
#[test]
fn set_page_boxes_says_the_white_margin_measure_is_approximate() {
    for window in [FULL_HD, egui::vec2(1920.0, 560.0)] {
        let mut h = open_page_boxes(window, None);
        assert!(h.query_by_label_contains("very small or faint marks can be missed").is_none(), "nothing to say before the box is ticked");
        h.get_by_label("Remove white margins").click();
        h.run_steps(4);
        let note = h.query_by_label_contains("very small or faint marks can be missed").expect("the approximation is stated");
        let (dialog, _, ok) = preview_rects(&h);
        assert!(egui::Rect::from_min_size(egui::Pos2::ZERO, window).contains_rect(dialog), "the dialog fits the window: {dialog:?}");
        assert!(dialog.contains_rect(ok), "OK shows: {ok:?} in {dialog:?}");
        assert!(note.rect().width() > 0.0 && dialog.intersects(note.rect()), "the note is in the dialog: {:?}", note.rect());
    }
}

#[test]
fn set_page_boxes_margin_inputs_align() {
    for scale in [None, Some("150")] {
        let h = open_page_boxes(FULL_HD, scale);
        let field = |side| h.get_by_role_and_label(Role::SpinButton, side).rect();
        let top = field("Top");
        for side in ["Bottom", "Left", "Right"] {
            let rect = field(side);
            let aligned = (rect.left() - top.left()).abs() <= 1.0 && (rect.right() - top.right()).abs() <= 1.0;
            assert!(aligned, "{side} {rect:?} vs Top {top:?} at scale {scale:?}");
        }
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

/// Page 1 shows a rectangle from (60, 100) to (160, 180); page 2 is blank.
const DRAWN: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R >> endobj
5 0 obj << /Length 27 >> stream
0 0 0 rg 60 100 100 80 re f
endstream endobj
trailer << /Root 1 0 R >>
%%EOF";

/// Runs the frame until the background measuring of Remove white margins is done.
fn settle_white_margins(h: &mut Harness<'static, PdfCraftApp>) {
    for _ in 0..200 {
        h.run_steps(2);
        if h.state().white_margins_run.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("Remove white margins did not finish");
}

/// #1156: ticking Remove white margins turns the margin fields off, and OK crops every page of the range to its own
/// content, leaving a blank page as it was. Tabbing through the fields before OK changes nothing.
#[test]
fn set_page_boxes_removes_white_margins() {
    let mut h = harness_with(DRAWN);
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    h.get_by_label("Remove white margins").click();
    h.run_steps(2);
    for _ in 0..6 {
        h.key_press(egui::Key::Tab);
        h.run_steps(1);
    }
    h.get_by_label("OK").click();
    settle_white_margins(&mut h);
    h.run_steps(4);
    let (w, hh) = size(&h, 0);
    assert!((100.0..=102.0).contains(&w) && (80.0..=82.0).contains(&hh), "{w}x{hh}");
    assert_eq!(size(&h, 1), (300.0, 400.0), "a blank page keeps its box");
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_undo(), Some("Remove white margins"));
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

/// A one-page document of 300 x 400 points whose crop box is `crop` and trim box `trim`.
fn boxed_fixture(crop: &str, trim: &str) -> Vec<u8> {
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /CropBox {crop} /TrimBox {trim} >> endobj
trailer << /Root 1 0 R >>
%%EOF"
    )
    .into_bytes()
}

fn boxed_page(bytes: Vec<u8>, which: PageBox) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let ctx = egui::Context::default();
        let mut app = crate::control::new_app();
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "doc.pdf", None, bytes).unwrap();
        app.set_option(&ctx, "left", "closed").unwrap();
        app.boxes_draft.which = which;
        app
    });
    h.run_steps(6);
    h
}

#[test]
fn switching_to_trim_uses_the_trim_margins_not_the_crop_margins() {
    use craft::ui::dialog::dialog_id;
    use craft::ui::patterns::form_dialogs::HostedParamDialog;
    use pdfcraft_cos::{Document, Object, SaveOptions, write_full};

    // With the crop at the media edge the stale margins remove TrimBox. With an inset crop they move it.
    for (rotation, crop, edit_left) in [(0, "[0 0 300 400]", false), (90, "[8 10 292 390]", false), (90, "[8 10 292 390]", true)] {
        let mut cos = Document::open(std::sync::Arc::new(boxed_fixture(crop, "[18 24 264 352]"))).unwrap();
        let page = pdfcraft_model::pages(&cos)[0].obj;
        cos.update_dict(page, |d| d.set(b"Rotate".to_vec(), Object::Int(rotation))).unwrap();
        let mut h = boxed_page(write_full(&cos, &SaveOptions::default()).unwrap(), PageBox::Crop);
        let id = h.state().views[0].id;
        let before = h.state().session.get(id).unwrap().page_boxes()[0];
        assert_ne!(before[1], before[3], "the crop and trim boxes must be distinct");
        assert!(h.execute("page.boxes"));
        h.run_steps(3);
        h.get_by_label("Box").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::ListBoxOption, "TrimBox").click();
        h.run_steps(2);
        let dialog = h.state().dialogs.get_by_id::<HostedParamDialog>(dialog_id("page.boxes")).unwrap();
        let left = dialog.fields().number("left");
        assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "choosing a box alone is not an edit");
        let mut expected = before;
        if edit_left {
            type_margin(&mut h, "Left", "1");
            expected[3][0] = expected[0][0] + 72.0; // one inch on the unrotated page
        }
        h.get_by_label("OK").click();
        h.run_steps(4);
        assert!(!boxes_open(&h));
        let session = &h.state().session;
        assert_eq!(session.get(id).unwrap().page_boxes()[0], expected, "after OK at {rotation} degrees");
        assert_eq!(left, Some(before[3][0] - before[0][0]), "the field starts at the trim edge");
        let mut saved = pdfcraft_engine::Session::new();
        let reopened = saved.open_new("boxes.pdf", session.save_bytes(id).unwrap()).unwrap();
        assert_eq!(saved.get(reopened).unwrap().page_boxes()[0], expected, "after reopening");
        if edit_left {
            h.undo();
            h.run_steps(3);
            assert_eq!(h.state().session.get(id).unwrap().page_boxes()[0], before);
            assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "one edit, one undo");
        }
    }
}

/// The margin the open Set Page Boxes dialog holds in the row `key`.
fn pending_margin(h: &Harness<'static, PdfCraftApp>, key: &str) -> Option<f64> {
    use craft::ui::dialog::dialog_id;
    use craft::ui::patterns::form_dialogs::HostedParamDialog;
    h.state().dialogs.get_by_id::<HostedParamDialog>(dialog_id("page.boxes")).unwrap().fields().number(key)
}

/// Chooses `name` in the dialog's choice row `row`.
fn choose(h: &mut Harness<'static, PdfCraftApp>, row: &str, name: &str) {
    h.get_by_label(row).click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ListBoxOption, name).click();
    h.run_steps(2);
}

#[test]
fn switching_away_from_a_drawn_crop_and_back_restores_the_rectangle() {
    let mut h = harness();
    assert!(h.execute("page.crop"));
    h.run_steps(2);
    drag_middle_half(&mut h);
    let drawn = h.state().boxes_draft.margins;
    assert!((pending_margin(&h, "left").unwrap() - drawn[0]).abs() < 1e-6, "the dialog opens with the drawn left margin");
    choose(&mut h, "Box", "TrimBox");
    for key in ["left", "bottom", "right", "top"] {
        assert_eq!(pending_margin(&h, key), Some(0.0), "the page has no trim box, so {key} is zero");
    }
    choose(&mut h, "Box", "CropBox");
    for (key, want) in ["left", "bottom", "right", "top"].into_iter().zip(drawn) {
        assert!((pending_margin(&h, key).unwrap() - want).abs() < 1e-6, "{key} is the drawn rectangle again, not the page's stored crop");
    }
    h.get_by_label("OK").click();
    h.run_steps(4);
    let (w, hh) = size(&h, 0);
    assert!((w - 150.0).abs() < 2.0 && (hh - 200.0).abs() < 2.0, "the drawn crop is applied: {w}×{hh}");
    assert_eq!(size(&h, 1), (300.0, 400.0));
}

#[test]
fn switching_to_trim_under_millimetres_stores_the_trim_in_points() {
    let mut h = boxed_page(boxed_fixture("[8 10 292 390]", "[18 24 264 352]"), PageBox::Crop);
    let id = h.state().views[0].id;
    let before = h.state().session.get(id).unwrap().page_boxes()[0];
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    choose(&mut h, "Units", "mm");
    choose(&mut h, "Box", "TrimBox");
    // The trim sits 18, 24, 36 and 48 points in from the media box; the fields hold points whatever the unit shown.
    for (key, want) in ["left", "bottom", "right", "top"].into_iter().zip([18.0, 24.0, 36.0, 48.0]) {
        assert!((pending_margin(&h, key).unwrap() - want).abs() < 1e-6, "{key} starts at the trim edge");
    }
    // 25.4 mm is one inch: 72 points off the left edge.
    type_margin(&mut h, "Left", "25.4");
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert!(!boxes_open(&h));
    let after = h.state().session.get(id).unwrap().page_boxes()[0];
    for (got, want) in after[3].into_iter().zip([72.0, 24.0, 264.0, 352.0]) {
        assert!((got - want).abs() < 0.05, "the trim box after OK: {:?}", after[3]);
    }
    assert_eq!(after[1], before[1], "the crop box is not touched");
}

/// Sets the media box of a page with the given boxes to an inch in from every side, through the dialog; the notice the app shows afterwards, if any.
fn shrink_media_box(crop: &str, trim: &str) -> Option<String> {
    let mut h = boxed_page(boxed_fixture(crop, trim), PageBox::Media);
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    for side in ["Top", "Bottom", "Left", "Right"] {
        type_margin(&mut h, side, "1");
    }
    h.get_by_label("OK").click();
    h.run_steps(4);
    let s = h.state();
    assert_eq!(s.session.get(s.views[0].id).unwrap().page_boxes()[0][0], [72.0, 72.0, 228.0, 328.0], "the media box was set");
    crate::support::shown_notice(&h)
}

#[test]
fn a_media_box_that_leaves_boxes_outside_says_which() {
    let notice = shrink_media_box("[0 0 300 400]", "[10 10 290 390]").unwrap_or_default();
    assert!(
        notice.contains("CropBox") && notice.contains("TrimBox") && notice.contains("1 page"),
        "the notice names the crop and trim boxes the new media box does not contain, and the one page: {notice}"
    );
}

/// #1156: a media box set by Remove white margins leaves the crop box as stored, and the notice says so once the
/// measuring has landed, as it does for a media box typed in.
#[test]
fn remove_white_margins_on_the_media_box_says_which_boxes_are_left_outside() {
    let drawn = String::from_utf8_lossy(DRAWN).replace("/Parent 2 0 R /Contents 5 0 R", "/Parent 2 0 R /CropBox [0 0 300 400] /Contents 5 0 R");
    let mut h = boxed_page(drawn.into_bytes(), PageBox::Media);
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    h.get_by_label("Remove white margins").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    settle_white_margins(&mut h);
    h.run_steps(4);
    let (w, hh) = size(&h, 0);
    assert!((100.0..=102.0).contains(&w) && (80.0..=82.0).contains(&hh), "the page is cropped to its content: {w}x{hh}");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("CropBox") && notice.contains("1 page"), "the notice names the crop box the new media box does not contain: {notice}");
}

/// DRAWN with a second page far too large to measure: it is blank-looking but unmeasurable.
fn drawn_with_an_unmeasurable_page() -> String {
    String::from_utf8_lossy(DRAWN)
        .replace("4 0 obj << /Type /Page /Parent 2 0 R >>", "4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 1000000 1000000] >>")
}

/// A page too large to measure keeps its box, and the dialog says so, whether or not another page was cropped.
#[test]
fn remove_white_margins_says_which_pages_it_could_not_measure() {
    let mut h = boxed_page(drawn_with_an_unmeasurable_page().into_bytes(), PageBox::Crop);
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    h.get_by_label("Remove white margins").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    settle_white_margins(&mut h);
    h.run_steps(4);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("Page 2 could not be measured and kept its box."), "{notice}");
    assert_eq!(size(&h, 1), (1_000_000.0, 1_000_000.0), "the page keeps its box");
}

/// With nothing cropped at all the notice still shows.
#[test]
fn remove_white_margins_says_so_when_no_page_could_be_measured() {
    let only =
        drawn_with_an_unmeasurable_page().replace("/Parent 2 0 R /Contents 5 0 R", "/Parent 2 0 R /MediaBox [0 0 1000000 1000000] /Contents 5 0 R");
    let mut h = boxed_page(only.into_bytes(), PageBox::Crop);
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    h.get_by_label("Remove white margins").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    settle_white_margins(&mut h);
    h.run_steps(4);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("Pages 1-2 could not be measured and kept their boxes."), "{notice}");
    assert!(h.state().session.get(h.state().views[0].id).unwrap().can_undo().is_none(), "nothing was cropped");
}

/// On the media box one notice holds both facts: the page left alone and the boxes left outside.
#[test]
fn remove_white_margins_on_the_media_box_says_both_unmeasured_and_outside() {
    let drawn = drawn_with_an_unmeasurable_page().replace("/Parent 2 0 R /Contents 5 0 R", "/Parent 2 0 R /CropBox [0 0 300 400] /Contents 5 0 R");
    let mut h = boxed_page(drawn.into_bytes(), PageBox::Media);
    assert!(h.execute("page.boxes"));
    h.run_steps(3);
    h.get_by_label("Remove white margins").click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    settle_white_margins(&mut h);
    h.run_steps(4);
    let notices = crate::support::shown_notices(&h);
    let both = notices.iter().any(|n| n.contains("Page 2 could not be measured") && n.contains("CropBox"));
    assert!(both, "one notice says both: {notices:?}");
}

#[test]
fn a_media_box_that_contains_the_other_boxes_shows_no_warning() {
    let notice = shrink_media_box("[100 100 200 300]", "[110 110 190 290]");
    assert_eq!(notice, None, "no box is outside, so there is nothing to say");
}
