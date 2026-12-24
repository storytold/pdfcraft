//! The shape tools (Rectangle, Oval, Line, Arrow, Polygon, Connected lines, Cloud) hand back to Select after one
//! shape unless the quick bar's "Keep tool selected" pin is on, as Note and Text box already do. The pen and the
//! freehand highlighter stay for the next stroke.

use egui::{Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool, comments::CommentTool};

use crate::support;

// Contributor-original blank page: no document assets or fonts are needed.
const PDF: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] >> endobj
xref
0 4
0000000000 65535 f\r
0000000009 00000 n\r
0000000058 00000 n\r
0000000115 00000 n\r
trailer << /Size 4 /Root 1 0 R >>
startxref
186
%%EOF";

fn setup(app: &mut PdfCraftApp, tool: CommentTool, pinned: bool) {
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app.set_option(&egui::Context::default(), "author", "Tester").unwrap();
    app.open_bytes(&egui::Context::default(), "shapes.pdf", None, PDF.to_vec()).unwrap();
    app.set_option(&egui::Context::default(), "left", "closed").unwrap();
    app.set_option(&egui::Context::default(), "zoom", "200").unwrap();
    app.comment_prefs.pinned = pinned;
    app.quick_tool = QuickTool::Comment(tool);
}

// Steps of 1/60 s: the announcement's status node is held for a quarter of a second.
fn harness(tool: CommentTool, pinned: bool) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        setup(&mut app, tool, pinned);
        app
    });
    support::wait_until(&mut h, "the blank page", |app| app.views[0].page_screen_rect(0).is_some() && !app.render_pending());
    h
}

/// A harness whose jobs (the page renders among them) wait until the test runs them, as a page that takes seconds to
/// draw holds its raster back.
fn held_harness(tool: CommentTool) -> (Harness<'static, PdfCraftApp>, std::sync::Arc<craft::host::ManualJobs>) {
    let (app, jobs) = crate::control::app_with_manual_jobs();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        support::install_runtime(&cc.egui_ctx);
        let mut app = app;
        setup(&mut app, tool, false);
        app
    });
    h.run_steps(4);
    support::settle_held(&mut h, &jobs);
    (h, jobs)
}

/// A point on the page in PDF user space, on screen.
fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("the page on screen");
    pos2(r.left() + x / 300.0 * r.width(), r.top() + (200.0 - y) / 200.0 * r.height())
}

/// Presses at `from` and moves the pointer to `to` in a few frames, without releasing it.
fn hold_and_move(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    for k in 1..=6 {
        h.hover_at(from + (to - from) * (k as f32 / 6.0));
        h.run_steps(1);
    }
}

fn drag(h: &mut Harness<'static, PdfCraftApp>, from: (f32, f32), to: (f32, f32)) {
    let (from, to) = (at(h, from.0, from.1), at(h, to.0, to.1));
    hold_and_move(h, from, to);
    h.drop_at(to);
    h.run_steps(4);
}

fn click(h: &mut Harness<'static, PdfCraftApp>, p: (f32, f32)) {
    let p = at(h, p.0, p.1);
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
}

fn count(h: &Harness<'static, PdfCraftApp>) -> usize {
    let s = h.state();
    s.session.get(s.views[0].id).expect("the document").info.annotations.len()
}

/// The box of the comment at index 0, in user space.
fn rect(h: &Harness<'static, PdfCraftApp>) -> [f32; 4] {
    let s = h.state();
    s.session.get(s.views[0].id).expect("the document").info.annotations[0].rect
}

/// One shape with `tool`, its strokes inside the box from (60, 60) to (140, 140) with an edge along x = 60.
fn draw_one(h: &mut Harness<'static, PdfCraftApp>, tool: CommentTool) {
    match tool {
        CommentTool::Polygon | CommentTool::PolyLine | CommentTool::Cloud => {
            click(h, (60.0, 60.0));
            click(h, (60.0, 140.0));
            click(h, (140.0, 140.0));
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
        }
        CommentTool::Line | CommentTool::Arrow | CommentTool::Ink | CommentTool::FreehandHighlight => drag(h, (60.0, 60.0), (60.0, 140.0)),
        _ => drag(h, (60.0, 140.0), (140.0, 60.0)),
    }
}

/// A point on the drawn shape that is none of its handles (corners, edge middles, ends).
fn on_shape(tool: CommentTool) -> (f32, f32) {
    match tool {
        // On the circle of radius 40 about (100, 100), at 135°.
        CommentTool::Oval => (71.7, 128.3),
        _ => (60.0, 85.0),
    }
}

const SHAPE_TOOLS: [CommentTool; 7] = [
    CommentTool::Rectangle,
    CommentTool::Oval,
    CommentTool::Line,
    CommentTool::Arrow,
    CommentTool::Polygon,
    CommentTool::PolyLine,
    CommentTool::Cloud,
];

fn wait_for(h: &mut Harness<'static, PdfCraftApp>, n: usize) {
    support::wait_until(h, "the drawn comments", |app| app.session.get(app.views[0].id).unwrap().info.annotations.len() == n);
}

/// With the pin off, one finished shape hands the tool back to Select with the new shape selected, says so, and the
/// next press on the shape moves it rather than drawing a second one.
#[test]
fn one_shape_hands_back_to_select_with_the_shape_selected() {
    let _gpu = crate::gpu();
    for tool in SHAPE_TOOLS {
        let mut h = harness(tool, false);
        draw_one(&mut h, tool);
        wait_for(&mut h, 1);
        assert_eq!(h.state().quick_tool, QuickTool::Select, "{tool:?}: one shape hands back to Select");
        assert_eq!(h.state().views[0].session.comments.selection(), vec![(0, 0)], "{tool:?}: the new shape is selected");
        assert!(h.query_by_label("Back to the Select tool. The new comment is selected").is_some(), "{tool:?}: the hand-back is announced");
        assert!(
            h.query_all_by_label("Select").any(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)),
            "{tool:?}: the toolbar shows Select as the tool in use"
        );
        let before = rect(&h);
        let from = on_shape(tool);
        drag(&mut h, from, (from.0 + 60.0, from.1 - 30.0));
        assert_eq!(count(&h), 1, "{tool:?}: the press on the shape drew nothing new");
        let after = rect(&h);
        assert!(after[0] > before[0] + 20.0 && after[1] < before[1] - 10.0, "{tool:?}: the shape moved with the drag: {before:?} -> {after:?}");
    }
}

/// With the pin on, the tool stays after each shape.
#[test]
fn the_pin_keeps_the_shape_tool() {
    let _gpu = crate::gpu();
    for tool in SHAPE_TOOLS {
        let mut h = harness(tool, true);
        draw_one(&mut h, tool);
        wait_for(&mut h, 1);
        assert_eq!(h.state().quick_tool, QuickTool::Comment(tool), "{tool:?}: the pinned tool stays");
        if tool.clicks_points() {
            for p in [(180.0, 40.0), (260.0, 40.0), (260.0, 160.0)] {
                click(&mut h, p);
            }
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
        } else {
            drag(&mut h, (180.0, 40.0), (260.0, 160.0));
        }
        wait_for(&mut h, 2);
        assert_eq!(h.state().quick_tool, QuickTool::Comment(tool), "{tool:?}: the pinned tool stays after the second shape");
    }
}

/// The pen and the freehand highlighter stay with the pin off: handwriting goes on stroke after stroke (#429).
#[test]
fn the_pen_and_the_freehand_highlighter_stay_without_the_pin() {
    let _gpu = crate::gpu();
    for tool in [CommentTool::Ink, CommentTool::FreehandHighlight] {
        let mut h = harness(tool, false);
        for x in [60.0, 90.0, 120.0] {
            drag(&mut h, (x, 60.0), (x + 20.0, 140.0));
        }
        wait_for(&mut h, 3);
        assert_eq!(h.state().quick_tool, QuickTool::Comment(tool), "{tool:?}: the tool stays for the next stroke");
    }
}

/// A refused edit leaves no hand-back pending: the next edit that is applied keeps the tool.
#[test]
fn a_refused_edit_leaves_no_hand_back_for_the_next_one() {
    let _gpu = crate::gpu();
    let mut h = harness(CommentTool::Rectangle, false);
    h.state_mut().views[0].session.comments.tool_done = true;
    let ctx = h.ctx.clone();
    assert!(!h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::DeleteAnnotation { page: 0, index: 7 }), "there is no comment 7");
    h.run_steps(2);
    let style = h.state().comment_prefs.style(CommentTool::Rectangle);
    let shape = pdfcraft_engine::Shape::Rectangle { rect: [20.0, 20.0, 60.0, 60.0] };
    let comment = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Tester".into() };
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::AddAnnotation(comment)));
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Comment(CommentTool::Rectangle), "the tool stays");
}

/// The corners of a shape painted from its points are half its line's width further out than the page draws them: at
/// the zoom of these tests that and the pixel grid come to this at most. A shape shown twice is off by far more.
const HALF_STROKE: f32 = 8.0;

fn red(p: [u8; 4]) -> bool {
    p[0] > 180 && p[1] < 90 && p[2] < 90
}

/// The box around the pixels of `img` that `is` takes: a comment of one colour, wherever drawn.
fn colour_box(img: &image::RgbaImage, is: impl Fn([u8; 4]) -> bool) -> Option<egui::Rect> {
    let mut found: Option<egui::Rect> = None;
    for (x, y, p) in img.enumerate_pixels() {
        if is(p.0) {
            let at = egui::Rect::from_min_size(pos2(x as f32, y as f32), egui::vec2(1.0, 1.0));
            found = Some(found.map_or(at, |r| r.union(at)));
        }
    }
    found
}

/// The red shape's box, checked to be at `to` in this frame and the ones after it while the page's redraw is held
/// back, then once it is in, `within` that many pixels.
fn stays_at(h: &mut Harness<'static, PdfCraftApp>, jobs: &craft::host::ManualJobs, to: egui::Rect, within: f32, what: &str) {
    let near = |a: Option<egui::Rect>| a.is_some_and(|a| (a.min - to.min).length() <= within && (a.max - to.max).length() <= within);
    for f in 0..6 {
        h.step();
        let at = colour_box(&h.render().unwrap(), red);
        assert!(near(at), "{what}, frame {f}: the shape is drawn at {at:?}, it went to {to:?}");
    }
    support::settle_held(h, jobs);
    let at = colour_box(&h.render().unwrap(), red);
    assert!(near(at), "{what}, the page drawn again: the shape is drawn at {at:?}, it went to {to:?}");
}

/// Draws a red rectangle with the Rectangle tool, which hands back to Select, without letting the page be drawn again.
fn draw_red_rectangle(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, to: Pos2) {
    h.state_mut().quick_tool = QuickTool::Comment(CommentTool::Rectangle);
    h.run_steps(2);
    hold_and_move(h, from, to);
    h.drop_at(to);
    h.run_steps(3);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "the tool hands back");
}

/// A shape just drawn is painted from its points until its page is drawn with it. Dragged before that, it shows once,
/// where it goes: not also where it was drawn.
#[test]
fn a_shape_dragged_right_after_it_is_drawn_shows_once() {
    let _gpu = crate::gpu();
    let (mut h, jobs) = held_harness(CommentTool::Rectangle);
    let (from, to) = (at(&h, 40.0, 140.0), at(&h, 100.0, 90.0));
    draw_red_rectangle(&mut h, from, to);
    let press = at(&h, 40.0, 120.0);
    h.hover_at(press);
    // Rested on, so the page under it is ready; the page itself is still held back.
    for _ in 0..40 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let was = colour_box(&h.render().unwrap(), red).expect("the shape shows as soon as it is drawn");
    let by = egui::vec2(160.0, 60.0);
    h.drag_at(press);
    for k in 1..=6 {
        let part = by * (k as f32 / 6.0);
        h.hover_at(press + part);
        h.step();
        let at = colour_box(&h.render().unwrap(), red).expect("the shape shows");
        let to = was.translate(part);
        assert!(
            (at.min - to.min).length() <= HALF_STROKE && (at.max - to.max).length() <= HALF_STROKE,
            "step {k}: drawn at {at:?}, the pointer puts it at {to:?}"
        );
    }
    h.drop_at(press + by);
    h.step();
    let to = colour_box(&h.render().unwrap(), red).expect("the shape shows");
    assert!((to.min - was.translate(by).min).length() <= HALF_STROKE, "dropped at {to:?}, {was:?} before");
    stays_at(&mut h, &jobs, to, 1.5, "drawn and dragged at once");
}

/// A shape just drawn stays on screen while another comment is moved before the page is drawn with either.
#[test]
fn a_shape_just_drawn_stays_while_another_comment_is_moved() {
    let _gpu = crate::gpu();
    let (mut h, jobs) = held_harness(CommentTool::Rectangle);
    let green = |p: [u8; 4]| p[1] > 120 && p[0] < 60 && p[2] < 60;
    let mut style = h.state().comment_prefs.style(CommentTool::Rectangle);
    style.color = [0.0, 0.6, 0.0];
    style.fill = Some([0.0, 0.6, 0.0]);
    let shape = pdfcraft_engine::Shape::Rectangle { rect: [200.0, 40.0, 240.0, 80.0] };
    let comment = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: String::new(), author: "Tester".into() };
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::AddAnnotation(comment)));
    h.state_mut().views[0].session.comments.clear_selection();
    support::settle_held(&mut h, &jobs);
    let (from, to) = (at(&h, 40.0, 140.0), at(&h, 100.0, 90.0));
    draw_red_rectangle(&mut h, from, to);
    let drawn = colour_box(&h.render().unwrap(), red).expect("drawn");
    let other = colour_box(&h.render().unwrap(), green).expect("the other");
    let to = other.center() + egui::vec2(-20.0, 60.0);
    hold_and_move(&mut h, other.center(), to);
    h.drop_at(to);
    stays_at(&mut h, &jobs, drawn, HALF_STROKE, "another comment moved");
}

/// A shape taken by its body (moved) or by a corner handle (resized) right after it is drawn, its page's redraw held
/// back and each frame drawn in one pass, as a person sees it: in every frame of the drag, in the frame of the release
/// (the edit made but not yet applied) and in the frames after, it is drawn once, where it goes, with its handles.
#[test]
fn a_shape_taken_right_after_it_is_drawn_is_drawn_where_it_goes_in_every_frame() {
    let _gpu = crate::gpu();
    for resize in [false, true] {
        let (mut h, jobs) = held_harness(CommentTool::Rectangle);
        h.ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
        let (from, to) = (at(&h, 40.0, 140.0), at(&h, 100.0, 90.0));
        draw_red_rectangle(&mut h, from, to);
        let press = if resize { to } else { at(&h, 40.0, 120.0) };
        h.hover_at(press);
        for _ in 0..40 {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let was = colour_box(&h.render().unwrap(), red).expect("the shape shows as soon as it is drawn");
        let by = egui::vec2(120.0, 60.0);
        let goes = |part: egui::Vec2| if resize { egui::Rect::from_min_max(was.min, was.max + part) } else { was.translate(part) };
        let what = if resize { "resized" } else { "moved" };
        let check = |h: &mut Harness<'static, PdfCraftApp>, want: egui::Rect, frame: &str| {
            let img = h.render().unwrap();
            let at = colour_box(&img, red).unwrap_or_else(|| panic!("{what}, {frame}: the shape shows nowhere"));
            assert!(
                (at.min - want.min).length() <= HALF_STROKE && (at.max - want.max).length() <= HALF_STROKE,
                "{what}, {frame}: drawn at {at:?}, it goes to {want:?}"
            );
            // A handle sits on the middle of its right edge, over the line.
            let mid = img.get_pixel(at.max.x.round() as u32 - 1, at.center().y.round() as u32).0;
            assert!(!red(mid), "{what}, {frame}: its handle shows on its edge, not the bare line: {mid:?}");
        };
        h.drag_at(press);
        h.step();
        for k in 1..=6 {
            let part = by * (k as f32 / 6.0);
            h.hover_at(press + part);
            h.step();
            check(&mut h, goes(part), &format!("drag step {k}"));
        }
        h.drop_at(press + by);
        for f in 0..4 {
            h.step();
            check(&mut h, goes(by), &format!("frame {f} after the release"));
        }
        support::settle_held(&mut h, &jobs);
        check(&mut h, goes(by), "the page drawn again");
    }
}

/// The hand-back says the new comment is selected only when it is: a creation applied in a batch with another edit
/// leaves nothing selected, and the hand-back says only that the tool is Select.
#[test]
fn the_hand_back_says_the_new_comment_is_selected_only_when_it_is() {
    let _gpu = crate::gpu();
    let mut h = harness(CommentTool::Rectangle, false);
    let style = h.state().comment_prefs.style(CommentTool::Rectangle);
    let new = |rect| {
        let shape = pdfcraft_engine::Shape::Rectangle { rect };
        pdfcraft_engine::Edit::AddAnnotation(pdfcraft_engine::NewAnnotation {
            page: 0,
            shape,
            style: style.clone(),
            contents: String::new(),
            author: "Tester".into(),
        })
    };
    h.state_mut().views[0].session.comments.tool_done = true;
    let batch = pdfcraft_engine::Edit::Batch { label: "Comments".into(), edits: vec![new([20.0, 20.0, 60.0, 60.0]), new([80.0, 20.0, 120.0, 60.0])] };
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, batch));
    h.run_steps(2);
    assert_eq!(h.state().quick_tool, QuickTool::Select, "the tool hands back");
    assert!(h.state().views[0].session.comments.selection().is_empty(), "the batch leaves nothing selected");
    assert!(h.query_by_label("Back to the Select tool").is_some(), "the hand-back is announced");
    assert!(h.query_by_label("Back to the Select tool. The new comment is selected").is_none(), "without claiming a selection");
}
