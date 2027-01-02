use craft::host::{AppInfo, Host, ManualJobs};
use egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, TouchPhase, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable as _};

use super::*;
use crate::PdfCraftApp;

/// One triangle at z = 0 facing +z, with corners (-1,-1), (1,-1) and (0,1), as `crates/automation/tests/it/model_render.rs` has it.
const TRIANGLE: &str = "505243c91f0000c91f00000100000002000000030000000400000000000000000000000000000000000000010000000500000006000000070000000800000000000000060000006b0000009a000000a3000000ab000000cd000000d5000000dd000000e500000000000000505243c91f0000c91f0000050000000600000007000000080000000000000000000000000000000000000000000000789c63000000010001789c030000000001789c9b71c087758da2422b43084fe3140e038713464cd759381a162800006ed70828789c030000000001789c030000000001789c030000000001";
/// Looking down -z from 10 above, y up, 4 units across the box, on blue.
const TOP: &str =
    "/3DV << /Type /3DView /XN (Top) /C2W [1 0 0 0 1 0 0 0 -1 0 0 10] /CO 10 /P << /Subtype /O /OS 0.25 /OB /Min >> /BG << /C [0 0 1] >> >>";
const AT_ONCE: &str = "/3DA << /A /PO >>";
const MODEL: ModelKey = (0, 0);

type App = Harness<'static, PdfCraftApp>;

/// A page (200 × 300) with one model in 20..180 × 20..180, its data `hex` of `subtype`, and `extra` in its annotation.
fn pdf(subtype: &str, hex: &str, extra: &str) -> Vec<u8> {
    pages(subtype, hex, &[extra])
}

/// A page for each of `extras`, as [`pdf`] has it, all showing the same model stream.
fn pages(subtype: &str, hex: &str, extras: &[&str]) -> Vec<u8> {
    stacks(subtype, hex, &extras.iter().map(|extra| (*extra, 1)).collect::<Vec<_>>())
}

/// A page for each of `extras`, as [`pages`] has it, with so many of its annotation, one over another.
fn stacks(subtype: &str, hex: &str, extras: &[(&str, usize)]) -> Vec<u8> {
    let kids: String = (0..extras.len()).map(|i| format!("{} 0 R ", 4 + 2 * i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} /MediaBox [0 0 200 300] >>", extras.len()),
        format!("<< /Type /3D /Subtype /{subtype} /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream", hex.len() + 1),
    ];
    for (i, (extra, count)) in extras.iter().enumerate() {
        let annot = format!("<< /Type /Annot /Subtype /3D /Rect [20 20 180 180] /3DD 3 0 R {extra} >>");
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Annots [{} 0 R {}] >>", 5 + 2 * i, annot.repeat(count - 1)));
        objs.push(annot);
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

/// `bytes` open with the Select tool, once the page is on screen; the jobs run only when a test runs them.
fn open(bytes: Vec<u8>) -> (App, Arc<ManualJobs>) {
    let jobs = Arc::new(ManualJobs::new());
    let host_jobs = jobs.clone();
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_step_dt(0.05).build_eframe(move |cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(host_jobs).build();
        let services = crate::AppServices::new(
            Wake::none(),
            craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::SystemClipboard::new()),
            None,
            None,
            craft::platform::open::FileIntake::new(Wake::none()).0,
            craft::platform::watch::FileWatch::new(Wake::none()).inline(),
        );
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "model.pdf", None, bytes).unwrap();
        app.set_option(&cc.egui_ctx, "zoom", "200").unwrap();
        app
    });
    for _ in 0..600 {
        h.run_steps(2);
        if h.state().views[0].page_screen_rect(0).is_some() {
            break;
        }
        jobs.run_all();
    }
    (h, jobs)
}

/// Runs the jobs and passes until nothing is left to do.
fn settle(h: &mut App, jobs: &ManualJobs) {
    for _ in 0..8 {
        h.run_steps(2);
        jobs.run_all();
    }
    h.run_steps(2);
}

/// Where the point (`x`, `y`) of the page is on screen.
fn at(h: &App, x: f32, y: f32) -> Pos2 {
    let page = h.state().views[0].page_screen_rect(0).expect("on screen");
    let k = page.width() / 200.0;
    page.min + vec2(x * k, (300.0 - y) * k)
}

fn button(h: &mut App, pos: Pos2, pressed: bool, button: PointerButton, modifiers: Modifiers) {
    h.event(Event::PointerButton { pos, button, pressed, modifiers });
    h.run_steps(1);
}

fn click(h: &mut App, pos: Pos2) {
    h.hover_at(pos);
    h.run_steps(1);
    button(h, pos, true, PointerButton::Primary, Modifiers::NONE);
    button(h, pos, false, PointerButton::Primary, Modifiers::NONE);
}

fn drag(h: &mut App, from: Pos2, to: Pos2, which: PointerButton, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.hover_at(from);
    h.run_steps(1);
    button(h, from, true, which, modifiers);
    for step in 1..=5 {
        h.hover_at(from.lerp(to, step as f32 / 5.0));
        h.run_steps(1);
    }
    button(h, to, false, which, modifiers);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
}

fn scroll(h: &mut App, pos: Pos2, lines: f32) {
    h.hover_at(pos);
    h.run_steps(1);
    h.event(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, lines),
        modifiers: Modifiers::NONE,
        phase: TouchPhase::Move,
        source: MouseWheelSource::Wheel,
    });
    h.run_steps(4);
}

fn models(h: &App) -> &ModelViews {
    &h.state().views[0].session.models
}

fn camera(h: &App) -> Camera {
    models(h).camera(MODEL).expect("the model shows").0
}

fn shows(h: &App) -> bool {
    matches!(models(h).shown(MODEL), Shown::Picture(_))
}

fn height(camera: &Camera) -> f64 {
    match camera.projection {
        pdfcraft_prc_render::Projection::Orthographic { height } => height,
        pdfcraft_prc_render::Projection::Perspective { .. } => panic!("the saved view is orthographic"),
    }
}

/// The page open with its model showing itself, as its saved view has it.
fn showing() -> (App, Arc<ManualJobs>) {
    let (mut h, jobs) = open(pdf("PRC", TRIANGLE, &format!("{TOP} {AT_ONCE}")));
    settle(&mut h, &jobs);
    assert!(shows(&h), "the model shows");
    (h, jobs)
}

#[test]
fn a_model_its_file_shows_at_once_opens_on_its_saved_view() {
    let (h, _jobs) = showing();
    let (camera, sharp) = models(&h).camera(MODEL).unwrap();
    assert!(sharp, "drawn as asked");
    assert!((height(&camera) - 4.0).abs() < 1e-9 && camera.target[0].abs() < 1e-9 && camera.target[1].abs() < 1e-9, "{camera:?}");
}

#[test]
fn a_model_waits_for_its_click_and_the_page_keeps_its_poster_until_then() {
    let (mut h, jobs) = open(pdf("PRC", TRIANGLE, TOP));
    settle(&mut h, &jobs);
    assert!(matches!(models(&h).shown(MODEL), Shown::Poster));
    h.get_by_label("3D model (PRC): Click with the Select tool to show it");
    let middle = at(&h, 100.0, 100.0);
    click(&mut h, middle);
    assert!(matches!(models(&h).shown(MODEL), Shown::Loading), "the window goes on while it is read");
    settle(&mut h, &jobs);
    assert!(shows(&h));
    h.get_by_label_contains("3D model (PRC): the arrow keys turn it");
}

#[test]
fn a_drag_turns_the_model_and_a_double_click_goes_back() {
    let (mut h, jobs) = showing();
    let home = camera(&h);
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 140.0, 100.0));
    drag(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    settle(&mut h, &jobs);
    let turned = camera(&h);
    // The drag holds the front of the model, so the eye goes the other way: a quarter of the height is 45 degrees.
    let angle = (turned.eye[0] - turned.target[0]).atan2(turned.eye[2] - turned.target[2]).to_degrees();
    assert!((angle + 45.0).abs() < 1.0, "{angle}: {turned:?}");
    assert!((height(&turned) - height(&home)).abs() < 1e-9);
    click(&mut h, from);
    click(&mut h, from);
    settle(&mut h, &jobs);
    assert_eq!(camera(&h), home);
}

#[test]
fn shift_or_the_middle_button_moves_the_model_with_the_pointer() {
    for (which, modifiers) in [(PointerButton::Primary, Modifiers::SHIFT), (PointerButton::Middle, Modifiers::NONE)] {
        let (mut h, jobs) = showing();
        let page = at(&h, 0.0, 0.0);
        let (from, to) = (at(&h, 100.0, 100.0), at(&h, 140.0, 80.0));
        drag(&mut h, from, to, which, modifiers);
        settle(&mut h, &jobs);
        // 40 right and 20 down, of the 160 that show 4 units: the target goes the other way.
        let target = camera(&h).target;
        assert!((target[0] + 1.0).abs() < 0.02 && (target[1] - 0.5).abs() < 0.02, "{which:?}: {target:?}");
        assert_eq!(at(&h, 0.0, 0.0), page, "{which:?}: the page stays");
    }
}

/// The wheel over a model scrolls the page past it, until the reader has clicked the model.
#[test]
fn the_wheel_zooms_only_the_model_that_was_clicked() {
    let (mut h, jobs) = showing();
    // A page taller than the window, so that it can scroll.
    let ctx = h.ctx.clone();
    h.state_mut().set_option(&ctx, "zoom", "240").unwrap();
    settle(&mut h, &jobs);
    let (home, page) = (camera(&h), at(&h, 0.0, 0.0));
    let middle = at(&h, 100.0, 100.0);
    scroll(&mut h, middle, -1.0);
    settle(&mut h, &jobs);
    assert_eq!(camera(&h), home, "not clicked: the model stays");
    assert_ne!(at(&h, 0.0, 0.0), page, "and the page scrolls");
    scroll(&mut h, middle, 1.0);
    settle(&mut h, &jobs);

    let page = at(&h, 0.0, 0.0);
    let middle = at(&h, 100.0, 100.0);
    click(&mut h, middle);
    assert_eq!(at(&h, 0.0, 0.0), page, "a click does not scroll the page");
    scroll(&mut h, middle, 1.0);
    settle(&mut h, &jobs);
    assert!(height(&camera(&h)) < height(&home), "clicked: closer");
    assert_eq!(at(&h, 0.0, 0.0), page, "and the page stays");

    let beside = at(&h, 100.0, 250.0);
    click(&mut h, beside);
    let zoomed = camera(&h);
    let middle = at(&h, 100.0, 100.0);
    scroll(&mut h, middle, -1.0);
    settle(&mut h, &jobs);
    assert_eq!(camera(&h), zoomed, "a click on the page gives the wheel back");
    assert_ne!(at(&h, 0.0, 0.0), page);
}

#[test]
fn the_keyboard_shows_turns_moves_zooms_and_leaves_a_model() {
    let (mut h, jobs) = open(pdf("PRC", TRIANGLE, TOP));
    settle(&mut h, &jobs);
    for _ in 0..200 {
        if models(&h).is_focused(MODEL) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    assert!(models(&h).is_focused(MODEL), "Tab reaches the model");
    h.key_press(Key::Enter);
    settle(&mut h, &jobs);
    assert!(shows(&h), "Enter shows it");
    let home = camera(&h);
    let press = |h: &mut App, modifiers, key| {
        h.key_press_modifiers(modifiers, key);
        settle(h, &jobs);
        camera(h)
    };
    let turned = press(&mut h, Modifiers::NONE, Key::ArrowRight);
    assert!(h.query_by_label_contains("Drag to turn").is_none(), "no tip over the model in use");
    assert!(turned.eye[0] < home.eye[0] - 0.1, "{turned:?}");
    assert_eq!(press(&mut h, Modifiers::NONE, Key::Home), home);
    let moved = press(&mut h, Modifiers::SHIFT, Key::ArrowRight);
    assert!((moved.target[0] - home.target[0] + 0.4).abs() < 1e-9, "a tenth of the height: {moved:?}");
    assert_eq!(press(&mut h, Modifiers::NONE, Key::Home), home);
    let closer = press(&mut h, Modifiers::NONE, Key::Plus);
    assert!((height(&closer) - 4.0 / ZOOM_STEP).abs() < 1e-9, "{closer:?}");
    assert!((height(&press(&mut h, Modifiers::NONE, Key::Minus)) - 4.0).abs() < 1e-9);
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(!models(&h).is_focused(MODEL), "Tab leaves it");
}

#[test]
fn other_tools_pass_over_a_model() {
    let (mut h, jobs) = showing();
    let home = camera(&h);
    h.state_mut().quick_tool = crate::QuickTool::Hand;
    h.run_steps(2);
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 140.0, 100.0));
    drag(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    settle(&mut h, &jobs);
    assert_eq!(camera(&h), home);
    h.get_by_label("3D model (PRC)");
}

/// A model in a format that can't be shown is a Tab stop that says why; Enter on it reads nothing.
#[test]
fn a_u3d_model_says_why_it_does_not_show_to_the_keyboard_and_a_screen_reader() {
    let (mut h, jobs) = open(pdf("U3D", "553344", ""));
    settle(&mut h, &jobs);
    h.get_by_label("3D model (U3D): PdfCraft can't show U3D models yet");
    for _ in 0..200 {
        if models(&h).is_focused(MODEL) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    assert!(models(&h).is_focused(MODEL), "Tab reaches the model");
    h.key_press(Key::Enter);
    settle(&mut h, &jobs);
    assert!(models(&h).models.is_empty());
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(!models(&h).is_focused(MODEL), "Tab leaves it");
}

#[test]
fn a_model_that_cannot_be_read_says_so_and_a_u3d_one_is_never_read() {
    let (mut h, jobs) = open(pdf("PRC", "505243", AT_ONCE));
    settle(&mut h, &jobs);
    assert!(matches!(models(&h).shown(MODEL), Shown::Failed(why) if !why.is_empty()));
    let (mut h, jobs) = open(pdf("U3D", "553344", AT_ONCE));
    settle(&mut h, &jobs);
    let middle = at(&h, 100.0, 100.0);
    click(&mut h, middle);
    settle(&mut h, &jobs);
    assert!(matches!(models(&h).shown(MODEL), Shown::Poster));
}

/// An edit elsewhere in the document leaves the model as the reader turned it.
#[test]
fn an_edit_keeps_the_view_of_a_model_that_is_still_there() {
    let (mut h, jobs) = showing();
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 140.0, 100.0));
    drag(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    settle(&mut h, &jobs);
    let turned = camera(&h);
    let ctx = h.ctx.clone();
    let id = h.state().views[0].id;
    let generation = |h: &App| h.state().session.get(id).unwrap().edit_generation();
    let before = generation(&h);
    let turn = pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 };
    assert!(h.state_mut().apply_edit(&ctx, turn), "the page turns");
    settle(&mut h, &jobs);
    assert_ne!(generation(&h), before);
    assert!(shows(&h));
    assert_eq!(camera(&h), turned);
}

/// Two pages show the same model, from different saved views: moving the pages takes each model's view with it.
#[test]
fn a_model_goes_with_its_page_when_the_pages_move() {
    let side = TOP.replace("/OS 0.25", "/OS 0.5");
    let (mut h, jobs) = open(pages("PRC", TRIANGLE, &[TOP, &side]));
    settle(&mut h, &jobs);
    let middle = at(&h, 100.0, 100.0);
    click(&mut h, middle);
    settle(&mut h, &jobs);
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 140.0, 100.0));
    drag(&mut h, from, to, PointerButton::Primary, Modifiers::NONE);
    settle(&mut h, &jobs);
    let views = |h: &App, key| match &models(h).models.get(&key)?.state {
        State::Ready(view) => Some((view.orbit, view.home)),
        _ => None,
    };
    let turned = views(&h, MODEL).expect("the first page's model shows");
    assert_ne!(turned.0, turned.1);
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::MovePages { pages: vec![1], to: 0 }), "the second page comes first");
    settle(&mut h, &jobs);
    assert!(!models(&h).models.contains_key(&MODEL), "the one now first was never clicked");
    assert_eq!(views(&h, (1, 0)), Some(turned));
}

/// A picture still being drawn for a model that is then read anew must not show as the new one's.
#[test]
fn a_picture_of_the_model_read_before_is_not_taken_for_the_new_one() {
    let (mut h, _jobs) = showing();
    let ctx = h.ctx.clone();
    let views = &mut h.state_mut().views[0].session.models;
    let look = views.models[&MODEL].asked.unwrap();
    let before = views.models[&MODEL].id;
    let again = Model { asked: Some(look), ..Model::new(take_id(&mut views.next_id)) };
    views.models.insert(MODEL, again);
    let queue = JobQueue::new(Arc::new(ManualJobs::new()), Wake::none(), QueueOptions { lanes: 0, ..QueueOptions::default() });
    let picture = || Ok(ColorImage::filled([1, 1], egui::Color32::RED));
    queue.submit(before, Priority::VISIBLE, move |_| (look, picture()));
    queue.run_inline(1);
    views.draws = Some(queue);
    views.take_draws(&ctx);
    assert!(views.models[&MODEL].texture.is_none(), "the old model's picture");
    let now = views.models[&MODEL].id;
    let queue = views.draws.as_ref().unwrap();
    queue.submit(now, Priority::VISIBLE, move |_| (look, picture()));
    queue.run_inline(1);
    views.take_draws(&ctx);
    assert!(views.models[&MODEL].texture.is_some(), "its own");
}

/// The button comes up under another tool, which the model never hears of: the drag is over all the same.
#[test]
fn a_drag_ends_when_the_tool_changes() {
    let (mut h, jobs) = showing();
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 140.0, 100.0));
    h.hover_at(from);
    h.run_steps(1);
    button(&mut h, from, true, PointerButton::Primary, Modifiers::NONE);
    h.hover_at(to);
    h.run_steps(2);
    assert!(models(&h).models[&MODEL].grabbed.is_some(), "dragged");
    h.state_mut().quick_tool = crate::QuickTool::Hand;
    h.run_steps(2);
    button(&mut h, to, false, PointerButton::Primary, Modifiers::NONE);
    h.state_mut().quick_tool = crate::QuickTool::Select;
    settle(&mut h, &jobs);
    assert!(models(&h).models[&MODEL].grabbed.is_none());
}

/// A model that can't be shown has nothing to zoom, so the wheel over it still scrolls the page once it is clicked.
#[test]
fn the_wheel_scrolls_the_page_over_a_model_that_failed() {
    let (mut h, jobs) = open(pdf("PRC", "505243", AT_ONCE));
    let ctx = h.ctx.clone();
    h.state_mut().set_option(&ctx, "zoom", "240").unwrap();
    settle(&mut h, &jobs);
    let middle = at(&h, 100.0, 100.0);
    click(&mut h, middle);
    settle(&mut h, &jobs);
    assert!(models(&h).is_focused(MODEL) && matches!(models(&h).shown(MODEL), Shown::Failed(_)));
    let (page, middle) = (at(&h, 0.0, 0.0), at(&h, 100.0, 100.0));
    scroll(&mut h, middle, -1.0);
    settle(&mut h, &jobs);
    assert_ne!(at(&h, 0.0, 0.0), page);
}

/// On a page turned a quarter to the right the model lies on its side, and a drag still turns it the way the pointer goes.
#[test]
fn a_drag_follows_the_pointer_on_a_turned_page() {
    let frame = Frame { corners: [pos2(300.0, 100.0), pos2(300.0, 400.0), pos2(100.0, 400.0), pos2(100.0, 100.0)], aspect: 1.5 };
    assert_eq!(frame.moved(vec2(0.0, 50.0)), [0.25, 0.0], "down the screen is right on the model");
    assert_eq!(frame.moved(vec2(-50.0, 0.0)), [0.0, 0.25]);
    assert_eq!(frame.offset(pos2(200.0, 250.0)), [0.0, -0.0]);
    let [right, up] = frame.offset(pos2(300.0, 400.0));
    assert!((right - 0.75).abs() < 1e-6 && (up - 0.5).abs() < 1e-6);
}

/// Models that show themselves are read one after another, and no more of them once those in view hold all they may: the
/// rest keep their poster until they are clicked.
#[test]
fn models_that_show_themselves_stop_at_the_room_there_is() {
    let (mut h, jobs) = open(stacks("PRC", TRIANGLE, &[(&format!("{TOP} {AT_ONCE}"), 4)]));
    for _ in 0..50 {
        let loading = models(&h).models.values().filter(|m| matches!(m.state, State::Loading)).count();
        assert!(loading <= 1, "{loading} at a time");
        if models(&h).models.len() == 2 {
            break;
        }
        jobs.run_all();
        h.run_steps(1);
    }
    let views = &mut h.state_mut().views[0].session.models;
    let first = views.models.values_mut().find_map(|m| if let State::Ready(view) = &mut m.state { Some(view) } else { None });
    let scene = &mut first.expect("the first is read before the second is asked for").scene;
    let Scene { bounds, reach, hash, bytes, .. } = **scene;
    assert!(bytes > 0 && bytes < 10_000, "{bytes}");
    *scene = Arc::new(Scene { meshes: scene.meshes.clone(), bounds, reach, hash, bytes: MAX_SCENE_BYTES });
    settle(&mut h, &jobs);
    assert_eq!(models(&h).models.len(), 2, "the one being read, and no more");
    let waiting = (0..4).map(|i| (0, i)).filter(|key| matches!(models(&h).shown(*key), Shown::Poster)).count();
    assert_eq!(waiting, 2);
    // The one on top takes the click.
    let middle = at(&h, 100.0, 100.0);
    click(&mut h, middle);
    settle(&mut h, &jobs);
    assert!(matches!(models(&h).shown((0, 3)), Shown::Picture(_)), "the reader's click shows one all the same");
}

/// However many models lie in view and however far in the page is zoomed, their pictures keep to one limit together.
#[test]
fn the_pictures_in_view_share_one_limit() {
    let (mut h, jobs) = open(stacks("PRC", TRIANGLE, &[(&format!("{TOP} {AT_ONCE}"), 20)]));
    let sides = |h: &App| models(h).models.values().filter_map(|m| m.asked).map(|look| look.size).collect::<Vec<_>>();
    for _ in 0..100 {
        if sides(&h).len() == 20 {
            break;
        }
        jobs.run_all();
        h.run_steps(1);
    }
    assert_eq!(sides(&h), [[427, 427]; 20], "at their own size while there is room");
    // Asked for alone: the pictures are not drawn here.
    let ctx = h.ctx.clone();
    h.state_mut().set_option(&ctx, "zoom", "1600").unwrap();
    h.run_steps(40);
    assert_eq!(sides(&h), [[1024, 1024]; 20]);
}

#[test]
fn the_models_out_of_view_are_let_go_when_they_hold_too_much() {
    let (mut h, _jobs) = showing();
    let views = &mut h.state_mut().views[0].session.models;
    let State::Ready(view) = &views.models[&MODEL].state else { panic!("it shows") };
    let (meshes, bounds, reach, hash, home) = (view.scene.meshes.clone(), view.scene.bounds, view.scene.reach, view.scene.hash, view.home);
    let scene = Arc::new(Scene { meshes, bounds, reach, hash, bytes: MAX_SCENE_BYTES });
    for page in 1..=3_u8 {
        let state = State::Ready(Box::new(View { scene: Arc::clone(&scene), orbit: home, home }));
        views.models.insert((page.into(), 0), Model { state, seen: page.into(), ..Model::new(0) });
    }
    views.models.get_mut(&MODEL).unwrap().seen = 4.0;
    views.forget_old(4.0);
    let mut kept: Vec<_> = views.models.keys().copied().collect();
    kept.sort_unstable();
    assert_eq!(kept, [MODEL, (3, 0)], "the last one seen, and the one in view");
}
