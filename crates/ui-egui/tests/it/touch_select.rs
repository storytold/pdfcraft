//! The Select tool under a finger (#1231): a finger's drag scrolls the page and a flick glides on; a long press selects
//! the word under it; a mouse drag still selects text. Input arrives as egui-winit sends a finger: a `Touch` event and
//! the pointer events it stands for, in one frame, 60 frames a second.

use egui::{Event, Modifiers, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase};
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;

use crate::support::input::one_frame;

/// Three 300×400 pages, each with a line of Helvetica text near its top.
fn pages() -> Vec<u8> {
    let content = "BT /F1 14 Tf 20 350 Td (The quick brown fox) Tj ET";
    format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 300 400] /Resources << /Font << /F1 6 0 R >> >> >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /Contents 7 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /Contents 7 0 R >> endobj
5 0 obj << /Type /Page /Parent 2 0 R /Contents 7 0 R >> endobj
6 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj
7 0 obj << /Length {} >> stream
{content}
endstream endobj
trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    )
    .into_bytes()
}

/// The pages at 300 % in continuous layout under the Select tool, with Animation effects as `effects`, once page 1's
/// text layer is in.
fn harness(effects: &'static str) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        let ctx = egui::Context::default();
        app.set_option(&ctx, "language", "en").unwrap();
        app.open_bytes(&ctx, "pages.pdf", None, pages()).expect("opens");
        for (k, v) in [("left", "closed"), ("panel", "none"), ("layout", "continuous"), ("zoom", "300"), ("animation_effects", effects)] {
            app.set_option(&ctx, k, v).unwrap();
        }
        app
    });
    crate::support::wait_until(&mut h, "page 1's text layer", |app| {
        app.views.first().is_some_and(|view| view.glyph_screen_pos(0, 5).is_some()) && !app.render_pending()
    });
    h
}

/// Page 1's top on screen.
fn page_top(h: &Harness<'static, PdfCraftApp>) -> f32 {
    h.state().views[0].page_screen_rect(0).expect("page 1 on screen").min.y
}

/// The "u" of "quick" on page 1.
fn on_text(h: &Harness<'static, PdfCraftApp>) -> Pos2 {
    h.state().views[0].glyph_screen_pos(0, 5).expect("page 1's text on screen")
}

fn finger(id: u64, phase: TouchPhase, pos: Pos2) -> Event {
    Event::Touch { device_id: TouchDeviceId(1), id: TouchId(id), phase, pos, force: None }
}

fn primary(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

/// A finger down at `at`.
fn finger_down(h: &mut Harness<'static, PdfCraftApp>, at: Pos2) {
    one_frame(h, [finger(1, TouchPhase::Start, at), Event::PointerMoved(at), primary(at, true)]);
}

/// The finger moved to `to`, one frame.
fn finger_to(h: &mut Harness<'static, PdfCraftApp>, to: Pos2) {
    one_frame(h, [finger(1, TouchPhase::Move, to), Event::PointerMoved(to)]);
}

/// The finger lifted at `at`, as a touch ends: release and `PointerGone` in one frame.
fn finger_up(h: &mut Harness<'static, PdfCraftApp>, at: Pos2) {
    one_frame(h, [finger(1, TouchPhase::End, at), primary(at, false), Event::PointerGone]);
}

/// A finger dragged up the page from `at`, 40 points a frame for six frames, then lifted: where it lifted.
fn flick_up(h: &mut Harness<'static, PdfCraftApp>, at: Pos2) -> Pos2 {
    finger_down(h, at);
    let mut p = at;
    for _ in 0..6 {
        p.y -= 40.0;
        finger_to(h, p);
    }
    finger_up(h, p);
    p
}

/// How far page 1 moved up over `frames` frames.
fn moved_over(h: &mut Harness<'static, PdfCraftApp>, frames: usize) -> f32 {
    let before = page_top(h);
    h.run_steps(frames);
    before - page_top(h)
}

/// A finger's drag under the Select tool scrolls the page with it instead of selecting the text it starts on.
#[test]
fn a_finger_drag_scrolls_the_page_and_selects_nothing() {
    let mut h = harness("off");
    let at = on_text(&h);
    let before = page_top(&h);
    flick_up(&mut h, at);
    h.run_steps(2);
    assert!((before - page_top(&h) - 240.0).abs() < 1.0, "the page went with the finger: moved {}", before - page_top(&h));
    assert_eq!(h.state().views[0].selected_text(), None, "a finger's drag selects no text");
}

/// A finger let go while still moving glides the page on, and the glide slows to a stop.
#[test]
fn a_flicked_finger_glides_on_and_stops() {
    let mut h = harness("on");
    let before = page_top(&h);
    let at = on_text(&h);
    flick_up(&mut h, at);
    let at_lift = before - page_top(&h);
    assert!(at_lift >= 240.0, "the page went with the finger: moved {at_lift}");
    let glided = moved_over(&mut h, 10);
    assert!(glided > 50.0, "the page glides on after the lift: moved {glided} more");
    moved_over(&mut h, 240);
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "the glide slows to a stop: still drifting {drift}");
    assert_eq!(h.state().views[0].selected_text(), None);
}

/// With Animation effects off a flick stops with the finger.
#[test]
fn no_glide_with_animation_effects_off() {
    let mut h = harness("off");
    let at = on_text(&h);
    let before = page_top(&h);
    flick_up(&mut h, at);
    h.run_steps(2);
    assert!((before - page_top(&h) - 240.0).abs() < 1.0, "the page went with the finger: moved {}", before - page_top(&h));
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "no glide with animations off: drifted {drift}");
}

/// A finger that stops before it lifts leaves the page where it is.
#[test]
fn a_finger_resting_before_it_lifts_does_not_glide() {
    let mut h = harness("on");
    let at = on_text(&h);
    let before = page_top(&h);
    finger_down(&mut h, at);
    let mut p = at;
    for _ in 0..6 {
        p.y -= 40.0;
        finger_to(&mut h, p);
    }
    // Held still for a sixth of a second (still under the long press's half second).
    h.run_steps(10);
    finger_up(&mut h, p);
    h.run_steps(2);
    assert!((before - page_top(&h) - 240.0).abs() < 1.0, "the page went with the finger: moved {}", before - page_top(&h));
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "no glide after resting: drifted {drift}");
}

/// A finger put down during a glide holds the page.
#[test]
fn a_finger_down_holds_a_glide() {
    let mut h = harness("on");
    let at = on_text(&h);
    flick_up(&mut h, at);
    assert!(moved_over(&mut h, 3) > 10.0, "gliding");
    // Down in the middle of the view: the flick lifted near the window's top, over the toolbar.
    let middle = h.state().views[0].viewport_rect().center();
    finger_down(&mut h, middle);
    h.run_steps(2);
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "a finger down holds the page: drifted {drift}");
    finger_up(&mut h, middle);
}

/// A long press on text selects the word under the finger, and doesn't scroll.
#[test]
fn a_long_press_selects_the_word_under_the_finger() {
    let mut h = harness("on");
    let at = on_text(&h);
    let before = page_top(&h);
    finger_down(&mut h, at);
    // Two thirds of a second, past the half-second long press.
    h.run_steps(40);
    finger_up(&mut h, at);
    h.run_steps(4);
    assert_eq!(h.state().views[0].selected_text().as_deref().map(str::trim), Some("quick"), "the word under the finger");
    assert!((page_top(&h) - before).abs() < 0.5, "a long press doesn't scroll");
}

/// A mouse drag over text still selects it, and moves no page.
#[test]
fn a_mouse_drag_still_selects_text() {
    let mut h = harness("on");
    let at = on_text(&h);
    let before = page_top(&h);
    h.hover_at(at);
    h.run_steps(1);
    one_frame(&mut h, [primary(at, true)]);
    let mut p = at;
    for _ in 0..6 {
        p.x += 15.0;
        one_frame(&mut h, [Event::PointerMoved(p)]);
    }
    one_frame(&mut h, [primary(p, false)]);
    h.run_steps(4);
    assert!(h.state().views[0].selected_text().is_some_and(|text| !text.trim().is_empty()), "the mouse selected text");
    assert!((page_top(&h) - before).abs() < 0.5, "a mouse drag doesn't scroll");
}

/// A finger's scroll that a second finger joins (a pinch) stops scrolling there, and doesn't glide when they lift.
#[test]
fn a_scroll_a_second_finger_joins_does_not_glide() {
    let mut h = harness("on");
    let a = h.state().views[0].viewport_rect().center();
    let before = page_top(&h);
    finger_down(&mut h, a);
    let mut p = a;
    for _ in 0..3 {
        p.y -= 40.0;
        finger_to(&mut h, p);
    }
    let alone = before - page_top(&h);
    assert!((alone - 120.0).abs() < 1.0, "one finger scrolled the page: moved {alone}");
    let mut q = p + egui::vec2(200.0, 0.0);
    one_frame(&mut h, [finger(2, TouchPhase::Start, q)]);
    for _ in 0..3 {
        p.y -= 40.0;
        q.y -= 40.0;
        one_frame(&mut h, [finger(1, TouchPhase::Move, p), finger(2, TouchPhase::Move, q), Event::PointerMoved(p)]);
    }
    one_frame(&mut h, [finger(2, TouchPhase::End, q)]);
    finger_up(&mut h, p);
    h.run_steps(4);
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "no glide after two fingers: drifted {drift}");
}

/// A key during a glide stops it, though the tool never takes it (a key no command has, like the presenter's page keys
/// taken before the tool's).
#[test]
fn a_key_stops_a_glide() {
    let mut h = harness("on");
    let at = on_text(&h);
    flick_up(&mut h, at);
    assert!(moved_over(&mut h, 3) > 10.0, "gliding");
    h.key_press(egui::Key::F20);
    h.run_steps(1);
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "a key stops the glide: drifted {drift}");
}

/// A second finger that touches and lifts during a scroll without the first one moving still makes it a pinch: the
/// lift right after doesn't glide.
#[test]
fn a_second_finger_tapping_during_a_scroll_stops_the_glide() {
    let mut h = harness("on");
    let a = h.state().views[0].viewport_rect().center();
    finger_down(&mut h, a);
    let mut p = a;
    for _ in 0..6 {
        p.y -= 40.0;
        finger_to(&mut h, p);
    }
    let q = p + egui::vec2(200.0, 0.0);
    one_frame(&mut h, [finger(2, TouchPhase::Start, q)]);
    one_frame(&mut h, [finger(2, TouchPhase::End, q)]);
    finger_up(&mut h, p);
    h.run_steps(2);
    let drift = moved_over(&mut h, 20);
    assert!(drift.abs() < 0.5, "no glide after a second finger: drifted {drift}");
}

/// A finger held across a change of tool is the other tool's: back under the Select tool, it selects nothing.
#[test]
fn a_press_held_across_a_tool_change_selects_nothing_later() {
    use pdfcraft_ui_egui::QuickTool;
    let mut h = harness("on");
    let at = on_text(&h);
    finger_down(&mut h, at);
    h.run_steps(2);
    h.state_mut().quick_tool = QuickTool::Hand;
    h.run_steps(2);
    finger_up(&mut h, at);
    h.run_steps(2);
    h.state_mut().quick_tool = QuickTool::Select;
    // Past the long press's half second.
    h.run_steps(40);
    assert_eq!(h.state().views[0].selected_text(), None, "an old press selects nothing");
}
