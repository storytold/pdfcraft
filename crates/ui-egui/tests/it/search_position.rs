//! Find goes to where the match is (#3530): after zooming in or out, every step to a match (⌘G,
//! ⇧⌘G, a click in the Search panel's results) leaves the highlighted match on screen, near the
//! middle of the window, on pages larger and smaller than the window, and also when a zoom and a
//! step land in the same frame.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::canvas::{Fit, PageDisplay};

/// The word searched for, placed (x, y in PDF user space) on each page.
const NEEDLE: &str = "needle";

/// A page size, or a point on a page, in points.
type Size = (u32, u32);
type Point = (u32, u32);

/// Page sizes (points) and where on each page the needle is: the corners, the middle and the
/// edges of large pages, as well as a small page that fits the window.
fn pages() -> Vec<(Size, Vec<Point>)> {
    vec![
        ((612, 792), vec![(60, 720), (480, 60)]),
        ((1700, 2400), vec![(40, 2340), (1560, 2340), (820, 1200), (40, 40), (1560, 40)]),
        ((2400, 1200), vec![(2300, 1140), (60, 600), (1200, 60)]),
        ((612, 792), vec![(300, 400)]),
    ]
}

/// A PDF of [`pages`]: lines of filler text down every page, and the needles.
fn fixture() -> Vec<u8> {
    let pages = pages();
    let n = pages.len();
    let font = 3 + 2 * n;
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
    let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" "))];
    for (i, ((w, h), needles)) in pages.iter().enumerate() {
        let mut body = String::from("BT /F1 9 Tf 11 TL");
        // Filler text a needle search must step over; it never contains the needle.
        body.push_str(&format!(" 20 {} Td", h.saturating_sub(100)));
        for line in 0..(h.saturating_sub(200) / 11) {
            body.push_str(&format!(" (filler line {line} of the quick brown fox jumps over the lazy dog) '"));
        }
        body.push_str(" ET");
        for (x, y) in needles {
            body.push_str(&format!(" BT /F1 14 Tf {x} {y} Td ({NEEDLE}) Tj ET"));
        }
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents {} 0 R /Resources << /Font << /F1 {font} 0 R >> >> >>",
            4 + 2 * i
        ));
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());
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

fn needles() -> usize {
    pages().iter().map(|(_, n)| n.len()).sum()
}

/// The app with the fixture open and a search for the needle that has found every match.
fn harness() -> Harness<'static, PdfCraftApp> {
    harness_dt(1.0 / 4.0)
}

/// [`harness`] with frames `dt` seconds apart.
fn harness_dt(dt: f32) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).with_step_dt(dt).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "search.pdf", None, fixture()).expect("opens");
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            app
        }
    });
    h.run_steps(4);
    settle(&mut h);
    h.state_mut().views[0].open_find();
    h.state_mut().views[0].find.as_mut().unwrap().query = NEEDLE.into();
    h.state_mut().views[0].rerun_find();
    // Find runs in the background: wait by a deadline, not a frame count.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && h.state().views[0].find.as_ref().unwrap().matches.len() < needles() {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.len(), needles(), "every needle is found");
    settle(&mut h);
    h
}

/// Zoom the first view to `zoom`, off any fit.
fn set_zoom(h: &mut Harness<'static, PdfCraftApp>, zoom: f64) {
    let v = &mut h.state_mut().views[0].view;
    v.zoom = zoom;
    v.fit = Fit::None;
}

/// Run frames until rendering has finished and the layout holds still.
fn settle(h: &mut Harness<'static, PdfCraftApp>) {
    for _ in 0..200 {
        h.run_steps(2);
        if !h.state().render_pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Fail unless the current match is drawn inside the window, and, where the page lets the view
/// scroll that far, near its middle (#3530 asks for the middle, as Acrobat does).
fn assert_match_shown(h: &Harness<'static, PdfCraftApp>, what: &str) {
    let v = &h.state().views[0];
    let f = v.find.as_ref().unwrap();
    let i = f.matches.current().unwrap_or_else(|| panic!("{what}: no current match"));
    let (page, range) = (f.matches.matches()[i].page, f.matches.matches()[i].range.clone());
    let window = v.viewport_rect();
    let at = |g: usize| v.glyph_screen_pos(page, g).unwrap_or_else(|| panic!("{what}: match {i} (page {}) is not on screen", page + 1));
    let (first, last) = (at(range.start), at(range.end - 1));
    // At the highest zooms one word is wider than the window: then its middle is what shows.
    let ends = if last.x - first.x < window.width() * 0.8 { vec![first, last] } else { vec![first.lerp(last, 0.5)] };
    for p in ends {
        assert!(window.contains(p), "{what}: match {i} (page {}) at {p:?} is outside the window {window:?} (zoom {})", page + 1, v.view.zoom);
    }
    let Some(page_rect) = v.page_screen_rect(page) else { return };
    let centre = first.lerp(last, 0.5);
    // Glyph centres, not the match's box: their middle is off the box's by up to half a glyph.
    let slack = 4.0 + 0.25 * (last.x - first.x).abs();
    // Off the middle only as far as the content's ends stop the scroll.
    let room_x = (page_rect.left() < window.left() - 1.0 || centre.x > window.center().x)
        && (page_rect.right() > window.right() + 1.0 || centre.x < window.center().x);
    let room_y = (page_rect.top() < window.top() - 1.0 || centre.y > window.center().y)
        && (page_rect.bottom() > window.bottom() + 1.0 || centre.y < window.center().y);
    if room_x {
        assert!(
            (centre.x - window.center().x).abs() < slack,
            "{what}: match {i} at x {} is not centred in {window:?} (zoom {})",
            centre.x,
            v.view.zoom
        );
    }
    if room_y {
        assert!(
            (centre.y - window.center().y).abs() < slack,
            "{what}: match {i} at y {} is not centred in {window:?} (zoom {})",
            centre.y,
            v.view.zoom
        );
    }
}

/// Step through every match forward and back at each zoom, as ⌘G and ⇧⌘G do.
#[test]
fn every_match_is_shown_after_zooming() {
    let mut h = harness();
    let n = needles();
    for zoom in [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0] {
        set_zoom(&mut h, zoom);
        settle(&mut h);
        for forward in [true, false] {
            for _ in 0..n {
                h.state_mut().views[0].find_step(forward);
                settle(&mut h);
                assert_match_shown(&h, &format!("zoom {zoom}, step {}", if forward { "forward" } else { "back" }));
            }
        }
    }
}

/// A click on a result in the Search panel goes to it at any zoom.
#[test]
fn search_panel_results_are_shown_after_zooming() {
    let mut h = harness();
    for zoom in [0.33, 3.0, 12.0] {
        set_zoom(&mut h, zoom);
        settle(&mut h);
        for i in (0..needles()).rev() {
            h.state_mut().views[0].go_to_match(i);
            settle(&mut h);
            assert_match_shown(&h, &format!("zoom {zoom}, result {i}"));
        }
    }
}

/// Zooms and steps mixed in a fixed pseudo-random order, as a reader zooms in and out between
/// searches; some steps land in the same frame as a zoom, before the zoom has been laid out.
#[test]
fn zooming_and_stepping_in_any_order_shows_the_match() {
    let mut h = harness();
    let mut seed: u32 = 0x5eed_3530;
    let mut next = |m: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % m
    };
    for round in 0..80 {
        let same_frame = next(3) == 0;
        match next(4) {
            0 => h.state_mut().views[0].view.zoom_step(true, &craft::behavior::canvas::ZoomScheme::PHOTOSHOP),
            1 => h.state_mut().views[0].view.zoom_step(false, &craft::behavior::canvas::ZoomScheme::PHOTOSHOP),
            2 => {
                let z = [0.2, 0.75, 1.5, 6.0, 10.0][next(5) as usize];
                set_zoom(&mut h, z);
            }
            _ => {}
        }
        if !same_frame {
            settle(&mut h);
        }
        if next(2) == 0 {
            let i = next(needles() as u32) as usize;
            h.state_mut().views[0].go_to_match(i);
        } else {
            let forward = next(2) == 0;
            h.state_mut().views[0].find_step(forward);
        }
        settle(&mut h);
        assert_match_shown(&h, &format!("round {round}{}", if same_frame { " (zoom in the same frame)" } else { "" }));
    }
}

/// ⌘/Ctrl with the wheel zooms over several frames (egui eases a notch over about a quarter of a
/// second). A step to a match while that zoom is still easing goes to the match, and the rest of
/// the zoom keeps it where it went instead of holding the point under the pointer still.
#[test]
fn a_step_during_a_wheel_zoom_keeps_the_match_on_screen() {
    // Quarter-second harness frames complete the zoom before the search step arrives.
    let mut h = harness_dt(1.0 / 60.0);
    h.set_option("animation_effects", "on").unwrap();
    set_zoom(&mut h, 3.0);
    settle(&mut h);
    let n = needles();
    for (i, dy) in (0..n).zip([60.0, -60.0].into_iter().cycle()) {
        // The pointer well away from the middle, where the zoom would otherwise be anchored.
        let w = h.state().views[0].viewport_rect();
        h.hover_at(w.min + egui::vec2(80.0, 80.0));
        h.run_steps(1);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::COMMAND,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(2);
        let before = h.state().views[0].view.zoom;
        h.state_mut().views[0].find_step(true);
        // Let the zoom finish easing, then the rendering.
        h.run_steps(60);
        settle(&mut h);
        assert!((h.state().views[0].view.zoom - before).abs() > 1e-3, "step {i}: the zoom was still easing when the step came");
        assert_match_shown(&h, &format!("step {i} during a wheel zoom ({dy})"));
    }
}

/// CodeRabbit on #4139: egui spreads a ⌘/Ctrl-wheel notch over about a quarter of a second. A
/// step to a match while that zoom is easing, the pointer then leaving the page view for a few
/// frames and coming back before the zoom has ended: the rest of the zoom still keeps the match in
/// the middle, rather than anchoring on the pointer once it is back. Frames a 60th of a second
/// apart, as on screen; the default quarter-second frames end the zoom before the pointer leaves.
#[test]
fn a_step_during_a_wheel_zoom_keeps_the_match_when_the_pointer_leaves_and_returns() {
    for (dy, out) in [(120.0, 2), (240.0, 4), (480.0, 3)] {
        let mut h = harness_dt(1.0 / 60.0);
        h.set_option("animation_effects", "on").unwrap();
        set_zoom(&mut h, 3.0);
        settle(&mut h);
        let w = h.state().views[0].viewport_rect();
        // The pointer well away from the middle, where the zoom would otherwise be anchored.
        let corner = w.min + egui::vec2(80.0, 80.0);
        h.hover_at(corner);
        h.run_steps(1);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::COMMAND,
            source: egui::MouseWheelSource::Unknown,
        });
        h.run_steps(2);
        h.state_mut().views[0].find_step(true);
        h.run_steps(1);
        let during = h.state().views[0].view.zoom;
        // Off the page view (over the toolbar above it) while the zoom eases, then back.
        h.hover_at(egui::pos2(corner.x, (w.min.y - 20.0).max(1.0)));
        h.run_steps(out);
        h.hover_at(corner);
        h.run_steps(30);
        settle(&mut h);
        assert!((h.state().views[0].view.zoom - during).abs() > 1e-3, "{dy}: the zoom was still easing when the pointer left");
        assert_match_shown(&h, &format!("pointer out for {out} frames during a wheel zoom ({dy})"));
    }
}

/// Single page and two-up, scrolling or a page (spread) at a time: each step shows its match.
#[test]
fn every_page_display_shows_the_match_after_zooming() {
    let mut h = harness();
    for (layout, continuous) in [(PageDisplay::Single, false), (PageDisplay::TwoUp, true), (PageDisplay::TwoUp, false)] {
        {
            let v = &mut h.state_mut().views[0].view;
            v.display = layout;
            v.continuous = continuous;
            let current = v.current;
            v.go_to(current);
        }
        for zoom in [0.5, 4.0] {
            set_zoom(&mut h, zoom);
            settle(&mut h);
            for _ in 0..needles() {
                h.state_mut().views[0].find_step(true);
                settle(&mut h);
                assert_match_shown(&h, &format!("{layout:?}, continuous {continuous}, zoom {zoom}"));
            }
        }
    }
}

/// FredApps on #4139: the match a find step went to is let go as soon as the reader moves the
/// view by hand. After a step, a scroll by the wheel and then a ⌘-wheel zoom: the zoom keeps the
/// point under the pointer, and the view does not jump back to the old match.
#[test]
fn a_scroll_by_hand_after_a_step_lets_the_match_go() {
    let mut h = harness();
    set_zoom(&mut h, 3.0);
    settle(&mut h);
    h.state_mut().views[0].find_step(true);
    settle(&mut h);
    assert_match_shown(&h, "after the step");
    let w = h.state().views[0].viewport_rect();
    let pointer = w.min + egui::vec2(80.0, 80.0);
    h.hover_at(pointer);
    h.run_steps(1);
    // A plain wheel scroll: the reader moves on.
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(4);
    settle(&mut h);
    // Then a ⌘-wheel zoom with the pointer in the corner.
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 60.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::COMMAND,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(20);
    settle(&mut h);
    let v = &h.state().views[0];
    let f = v.find.as_ref().unwrap();
    let current = &f.matches.matches()[f.matches.current().unwrap()];
    let (page, range) = (current.page, current.range.clone());
    let centre = v.glyph_screen_pos(page, range.start).map(|a| a.lerp(v.glyph_screen_pos(page, range.end - 1).unwrap_or(a), 0.5));
    assert!(
        centre.is_none_or(|c| c.distance(v.viewport_rect().center()) > 100.0),
        "the zoom went back to the old match at {centre:?} (window centre {:?})",
        v.viewport_rect().center()
    );
}

/// #9529 / #9465: clicking the find bar's down and up arrows steps through the matches, as F3 and Enter do.
#[test]
fn the_find_bars_arrows_step_through_the_matches() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = harness();
    let current = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].find.as_ref().unwrap().matches.current();
    let click = |h: &mut Harness<'static, PdfCraftApp>, label: &str| {
        let p = h.query_all_by_label(label).next().unwrap_or_else(|| panic!("the {label} arrow")).rect().center();
        h.hover_at(p);
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run_steps(3);
    };
    let start = current(&h).expect("a current match");
    click(&mut h, "Find Next");
    click(&mut h, "Find Next");
    assert_eq!(current(&h), Some(start + 2), "two clicks on the down arrow move two matches on");
    click(&mut h, "Find Previous");
    assert_eq!(current(&h), Some(start + 1), "the up arrow moves one back");
    assert_match_shown(&h, "after the arrows");
    // F3 goes to the bar itself, not through the app as the arrows' clicks do: it still moves one match, not two.
    h.key_press(egui::Key::F3);
    h.run_steps(3);
    assert_eq!(current(&h), Some(start + 2), "F3 moves one match on");
}

/// Split view: the down arrow of the second pane's find bar steps that pane's matches, whichever pane was in use
/// before the click (#9535 review).
#[test]
fn a_find_arrow_steps_its_own_pane() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = harness();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Backslash);
    h.run_steps(4);
    assert_eq!(h.state().views.len(), 2, "the document is split");
    {
        let v = &mut h.state_mut().views[1];
        v.open_find();
        v.find.as_mut().unwrap().query = NEEDLE.into();
        v.rerun_find();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && h.state().views[1].find.as_ref().unwrap().matches.len() < needles() {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    settle(&mut h);
    h.state_mut().active = Some(0);
    h.run_steps(2);
    let current = |h: &Harness<'static, PdfCraftApp>, i: usize| h.state().views[i].find.as_ref().unwrap().matches.current();
    let (first, second) = (current(&h, 0), current(&h, 1));
    // The second pane is the right-hand one: its arrow is the rightmost "Find Next".
    let p = h.query_all_by_label("Find Next").map(|n| n.rect().center()).max_by(|a, b| a.x.total_cmp(&b.x)).expect("two find bars");
    h.hover_at(p);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    assert_eq!(current(&h, 0), first, "the first pane's match stays");
    assert_eq!(current(&h, 1), second.map(|c| c + 1), "the second pane's match moves on");
}

/// A tab in the background keeps its find bar's rect from when it last showed: a click on the shown tab's arrow
/// steps the shown tab's search, not the hidden one's (#9529).
#[test]
fn a_find_arrow_steps_the_shown_tab_not_a_hidden_one() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, fixture()).expect("opens");
    h.run_steps(4);
    settle(&mut h);
    assert_eq!(h.state().views.len(), 2, "two tabs");
    let shown = h.state().active.expect("a tab is active");
    let hidden = 1 - shown;
    {
        let v = &mut h.state_mut().views[shown];
        v.open_find();
        v.find.as_mut().unwrap().query = NEEDLE.into();
        v.rerun_find();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && h.state().views[shown].find.as_ref().unwrap().matches.len() < needles() {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    settle(&mut h);
    let current = |h: &Harness<'static, PdfCraftApp>, i: usize| h.state().views[i].find.as_ref().unwrap().matches.current();
    let (before_hidden, before_shown) = (current(&h, hidden), current(&h, shown));
    let p = h.get_by_label("Find Next").rect().center();
    h.hover_at(p);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(3);
    assert_eq!(current(&h, hidden), before_hidden, "the hidden tab's match stays");
    assert_eq!(current(&h, shown), before_shown.map(|c| c + 1), "the shown tab's match moves on");
}

/// Find shortcuts belong to the active pane, not to the find bar under the pointer.
#[test]
fn find_shortcuts_step_the_active_pane_not_the_hovered_bar() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = harness();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Backslash);
    h.run_steps(4);
    assert_eq!(h.state().views.len(), 2, "the document is split");
    {
        let v = &mut h.state_mut().views[1];
        v.open_find();
        v.find.as_mut().unwrap().query = NEEDLE.into();
        v.rerun_find();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline && h.state().views[1].find.as_ref().unwrap().matches.len() < needles() {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().views[1].find.as_ref().unwrap().matches.len(), needles());
    settle(&mut h);
    let current =
        |h: &Harness<'static, PdfCraftApp>| [0, 1].map(|i| h.state().views[i].find.as_ref().unwrap().matches.current().expect("a current match"));
    for active in [0, 1] {
        let p = h.state().views[active].viewport_rect().center();
        h.hover_at(p);
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        h.run_steps(3);
        assert_eq!(h.state().active, Some(active), "clicking the canvas activates its pane");
        let mut arrows: Vec<_> = h.query_all_by_label("Find Next").map(|n| n.rect().center()).collect();
        arrows.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(arrows.len(), 2);
        h.hover_at(arrows[1 - active]);
        h.run_steps(2);
        assert_eq!(h.state().active, Some(active), "hovering does not activate the other pane");
        for (key, mods) in [(egui::Key::G, egui::Modifiers::COMMAND), (egui::Key::F3, egui::Modifiers::NONE)] {
            let before = current(&h);
            let mut expected = before;
            expected[active] = (before[active] + 1) % needles();
            h.key_press_modifiers(mods, key);
            h.run_steps(3);
            assert_eq!(current(&h), expected, "{key:?} must step only the active pane {active}");
            h.key_press_modifiers(mods | egui::Modifiers::SHIFT, key);
            h.run_steps(3);
            assert_eq!(current(&h), before, "Shift+{key:?} must step only the active pane {active}");
        }
    }
    assert_eq!(h.state().active, Some(1));
    h.state_mut().views[1].find = None;
    h.run_steps(3);
    let before = h.state().views[0].find.as_ref().unwrap().matches.current();
    for (key, mods) in [(egui::Key::G, egui::Modifiers::COMMAND), (egui::Key::F3, egui::Modifiers::NONE)] {
        h.key_press_modifiers(mods, key);
        h.run_steps(3);
        assert_eq!(h.state().views[0].find.as_ref().unwrap().matches.current(), before, "the inactive search must not borrow {key:?}");
    }
}
