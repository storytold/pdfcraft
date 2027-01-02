//! Dragging with the middle button to zoom: it zooms about the view's centre, as the zoom field does, and Escape
//! takes it back.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::canvas::Fit;
use pdfcraft_ui_egui::middle_button::MiddleButtonAction;

use crate::support::input::one_frame;

/// US Letter pages, narrower than the view at 100 % and wider than it at 200 %.
fn letter_pages(count: usize) -> Vec<u8> {
    let kids: Vec<String> = (0..count).map(|i| format!("{} 0 R", i + 3)).collect();
    let mut pdf =
        format!("%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[{}]/Count {count}>>endobj\n", kids.join(" "));
    for i in 0..count {
        pdf.push_str(&format!("{} 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]>>endobj\n", i + 3));
    }
    pdf.push_str("trailer<</Root 1 0 R>>\n%%EOF");
    pdf.into_bytes()
}

fn harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "letter.pdf", None, letter_pages(5)).expect("opens");
        app.middle_button_action = MiddleButtonAction::Zoom;
        app
    });
    h.run_steps(4);
    h
}

fn middle(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Middle, pressed, modifiers: Modifiers::NONE }
}

fn escape() -> Event {
    Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

/// Types `percent` in the zoom field and leaves it there, not yet entered.
fn start_typing_zoom(h: &mut Harness<'static, PdfCraftApp>, percent: &str) {
    h.get_by_role_and_label(Role::SpinButton, "Zoom").click();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(Role::SpinButton, "Zoom").type_text(percent);
    h.run_steps(1);
}

fn type_zoom(h: &mut Harness<'static, PdfCraftApp>, percent: &str) {
    start_typing_zoom(h, percent);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

/// Presses the middle button at `from` and moves it up by `up` in steps, as a hand does.
fn drag_up(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, up: f32) {
    one_frame(h, [Event::PointerMoved(from)]);
    one_frame(h, [middle(from, true)]);
    for step in 1..=10 {
        one_frame(h, [Event::PointerMoved(from - egui::vec2(0.0, up * step as f32 / 10.0))]);
    }
}

fn close(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 2.0 && (a.1 - b.1).abs() < 2.0
}

#[test]
fn a_zoom_drag_keeps_the_view_centre_wherever_it_starts() {
    let mut typed = harness();
    type_zoom(&mut typed, "100");
    type_zoom(&mut typed, "200");
    let expected = typed.state().views[0].view.offset;

    for across in [0.1, 0.3, 0.45, 0.55, 0.7, 0.9] {
        let mut h = harness();
        type_zoom(&mut h, "100");
        let view = h.state().views[0].viewport_rect();
        assert!(h.state().views[0].visible_page_rects().iter().all(|(_, page)| page.width() < view.width()), "the page is narrower than the view");
        let from = egui::pos2(view.left() + view.width() * across, view.center().y);
        drag_up(&mut h, from, 150.0);
        let held = h.state().views[0].view.offset;
        one_frame(&mut h, [middle(from - egui::vec2(0.0, 150.0), false)]);
        h.run_steps(3);
        let view = &h.state().views[0].view;
        assert!((view.zoom - 2.0).abs() < 1e-3, "zoom {}", view.zoom);
        assert!(close(held, expected) && close(view.offset, expected), "from {across}: held {held:?}, let go {:?}, typed {expected:?}", view.offset);
    }
}

#[test]
fn a_zoom_drag_from_a_fit_keeps_the_view_centre() {
    let mut h = harness();
    h.state_mut().views[0].view.fit = Fit::Width;
    h.run_steps(3);
    h.state_mut().views[0].view.offset.1 += 500.0;
    h.run_steps(3);
    let app = &h.state().views[0];
    let centre = app.viewport_rect().center();
    let on_page = |h: &Harness<'static, PdfCraftApp>| {
        let pages = h.state().views[0].visible_page_rects();
        let (page, rect) = pages.into_iter().find(|(_, rect)| rect.contains(centre)).expect("a page under the centre");
        (page, (centre - rect.min) / rect.size())
    };
    let before = on_page(&h);
    drag_up(&mut h, centre, 60.0);
    h.run_steps(2);
    let after = on_page(&h);
    assert_eq!(before.0, after.0);
    assert!((before.1 - after.1).length() < 0.01, "{before:?} -> {after:?}");
}

#[test]
fn a_zoom_drag_from_a_fit_keeps_a_page_gap_at_the_view_centre() {
    let mut h = harness();
    h.state_mut().views[0].view.fit = Fit::Width;
    h.run_steps(3);
    let centre = h.state().views[0].viewport_rect().center();
    let gap = |h: &Harness<'static, PdfCraftApp>| {
        let pages = h.state().views[0].visible_page_rects();
        let edge = |page| pages.iter().find(|(p, _)| *p == page).map(|(_, rect)| *rect).expect("the page shows");
        (edge(0).bottom() + edge(1).top()) / 2.0
    };
    // Scroll until both pages show, then put the gap between them on the centre.
    let first = h.state().views[0].page_screen_rect(0).expect("the first page");
    h.state_mut().views[0].view.offset.1 += f64::from(first.bottom() - centre.y);
    h.run_steps(3);
    let away = gap(&h) - centre.y;
    h.state_mut().views[0].view.offset.1 += f64::from(away);
    h.run_steps(3);
    assert!((gap(&h) - centre.y).abs() < 2.0);
    drag_up(&mut h, centre, 60.0);
    h.run_steps(2);
    assert!((gap(&h) - centre.y).abs() < 10.0, "the gap moved {} from the centre", gap(&h) - centre.y);
}

#[test]
fn escape_takes_a_zoom_drag_back_while_the_zoom_field_has_the_keyboard() {
    let mut h = harness();
    type_zoom(&mut h, "100");
    assert!(h.get_by_role_and_label(Role::SpinButton, "Zoom").is_focused(), "Enter leaves the keyboard in the field");
    let centre = h.state().views[0].viewport_rect().center();
    drag_up(&mut h, centre, 150.0);
    assert!(h.state().views[0].zoom() > 1.5);
    one_frame(&mut h, [escape()]);
    h.run_steps(2);
    assert!((h.state().views[0].zoom() - 1.0).abs() < 1e-6, "zoom {}", h.state().views[0].zoom());
}

#[test]
fn an_escape_before_the_press_in_the_same_frame_does_not_end_the_drag() {
    let mut h = harness();
    h.state_mut().set_option(&egui::Context::default(), "zoom", "100").expect("a zoom");
    h.run_steps(3);
    assert!(h.ctx.memory(|memory| memory.focused()).is_none(), "the window gets the Escape");
    let centre = h.state().views[0].viewport_rect().center();
    one_frame(&mut h, [Event::PointerMoved(centre)]);
    one_frame(&mut h, [escape(), middle(centre, true)]);
    one_frame(&mut h, [Event::PointerMoved(centre - egui::vec2(0.0, 100.0))]);
    assert!(h.state().views[0].zoom() > 1.1, "zoom {}", h.state().views[0].zoom());
}

#[test]
fn escape_returns_a_zoom_drag_to_where_it_started() {
    for fit in [Fit::None, Fit::Width] {
        let mut h = harness();
        h.state_mut().views[0].view.fit = fit;
        h.run_steps(3);
        h.state_mut().views[0].view.offset.1 += 500.0;
        h.run_steps(3);
        let start = h.state().views[0].view.clone();
        let centre = h.state().views[0].viewport_rect().center();
        drag_up(&mut h, centre, -400.0);
        one_frame(&mut h, [escape()]);
        h.run_steps(3);
        let view = &h.state().views[0].view;
        assert_eq!(view.fit, fit);
        assert!((view.zoom - start.zoom).abs() < 1e-6 && close(view.offset, start.offset), "{fit:?}: {start:?} -> {view:?}");
    }
}

#[test]
fn a_press_in_the_same_frame_as_the_release_before_it_starts_a_zoom_drag() {
    let mut h = harness();
    type_zoom(&mut h, "100");
    let centre = h.state().views[0].viewport_rect().center();
    drag_up(&mut h, centre, 60.0);
    let top = centre - egui::vec2(0.0, 60.0);
    one_frame(&mut h, [middle(top, false), middle(top, true)]);
    let first = h.state().views[0].zoom();
    one_frame(&mut h, [Event::PointerMoved(top - egui::vec2(0.0, 60.0))]);
    let second = h.state().views[0].zoom();
    assert!(second > first * 1.1, "the second drag zooms on: {first} -> {second}");
}

#[test]
fn a_plain_middle_click_leaves_a_half_typed_zoom_alone() {
    let mut h = harness();
    type_zoom(&mut h, "100");
    start_typing_zoom(&mut h, "50");
    let centre = h.state().views[0].viewport_rect().center();
    one_frame(&mut h, [Event::PointerMoved(centre)]);
    one_frame(&mut h, [middle(centre, true)]);
    h.run_steps(2);
    one_frame(&mut h, [middle(centre, false)]);
    h.run_steps(3);
    assert!((h.state().views[0].zoom() - 1.0).abs() < 1e-6, "zoom {}", h.state().views[0].zoom());
    assert!(h.get_by_role_and_label(Role::SpinButton, "Zoom").is_focused(), "the field keeps the typing");
}

#[test]
fn a_zoom_drag_over_a_half_typed_zoom_counts_from_the_zoom_shown() {
    let mut h = harness();
    type_zoom(&mut h, "100");
    start_typing_zoom(&mut h, "50");
    let centre = h.state().views[0].viewport_rect().center();
    drag_up(&mut h, centre, 75.0);
    // The drag sets the zoom, so the field drops its typing, as for the zoom buttons.
    assert!(h.state().views[0].zoom() > 1.3, "zoom {}", h.state().views[0].zoom());
    assert!(!h.get_by_role_and_label(Role::SpinButton, "Zoom").is_focused(), "the drag has the keyboard");
    one_frame(&mut h, [escape()]);
    h.run_steps(2);
    assert!((h.state().views[0].zoom() - 1.0).abs() < 1e-6, "zoom {}", h.state().views[0].zoom());
}

#[test]
fn the_middle_button_keeps_select_all() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    assert!(h.state().views[0].all_text_active(), "Select All of the document");
    let centre = h.state().views[0].viewport_rect().center();
    one_frame(&mut h, [Event::PointerMoved(centre)]);
    one_frame(&mut h, [middle(centre, true)]);
    one_frame(&mut h, [middle(centre, false)]);
    h.run_steps(2);
    assert!(h.state().views[0].all_text_active(), "after a click");
    drag_up(&mut h, centre, 60.0);
    assert!(h.state().views[0].all_text_active(), "after a drag");
}

#[test]
fn a_zoom_drag_zooms_the_pane_it_is_in_when_the_other_is_active() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    let active = h.state().active.expect("an active tab");
    let other = 1 - active;
    let before = (h.state().views[active].zoom(), h.state().views[other].zoom());
    let centre = h.state().views[other].viewport_rect().center();
    drag_up(&mut h, centre, 100.0);
    assert_eq!(h.state().active, Some(active), "the drag does not change the active pane");
    assert_eq!(h.state().views[active].zoom(), before.0, "the active pane keeps its zoom");
    assert!(h.state().views[other].zoom() > before.1 * 1.3, "{} -> {}", before.1, h.state().views[other].zoom());
    one_frame(&mut h, [escape()]);
    h.run_steps(2);
    assert!((h.state().views[other].zoom() - before.1).abs() < 1e-4, "Escape takes it back");
}

#[test]
fn a_zoom_drag_in_either_half_of_a_comparison_zooms_both() {
    let mut h = crate::compare::side_by_side();
    h.state_mut().middle_button_action = MiddleButtonAction::Zoom;
    let compare = h.state().compare.as_ref().expect("a comparison");
    let [old, new] = [compare.old, compare.new].map(|id| h.state().views.iter().position(|v| v.id == id).expect("an open half"));
    // The new file's half leads at first, so the drag in the old one comes first.
    for (dragged, other) in [(old, new), (new, old)] {
        let before = h.state().views[dragged].zoom();
        let centre = h.state().views[dragged].viewport_rect().center();
        drag_up(&mut h, centre, 75.0);
        one_frame(&mut h, [middle(centre - egui::vec2(0.0, 75.0), false)]);
        h.run_steps(3);
        let after = h.state().views[dragged].zoom();
        assert!(after > before * 1.3, "the zoom stays after the release: {before} -> {after}");
        assert!((h.state().views[other].zoom() - after).abs() < 1e-4, "the other half follows");

        drag_up(&mut h, centre, 75.0);
        one_frame(&mut h, [escape()]);
        h.run_steps(2);
        assert!((h.state().views[dragged].zoom() - after).abs() < 1e-4, "Escape takes the second drag back");
        one_frame(&mut h, [middle(centre - egui::vec2(0.0, 75.0), false)]);
    }
}
