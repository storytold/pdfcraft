//! A document edit cancels an Organize drag before old page indices can be used.

use crate::support::AppHarness as _;
use egui::{Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::{AddedText, Edit, Session};
use pdfcraft_render::{PageRenderer, RenderRequest, RequestKind};
use pdfcraft_ui_egui::PdfCraftApp;

fn document(prefix: &str) -> std::sync::Arc<Vec<u8>> {
    // Use the engine's synthetic document builder rather than another PDF serializer.
    let mut session = Session::new();
    let bytes = session.create_blank(200.0, 300.0, 4).unwrap();
    let id = session.open("pages.pdf", None, bytes, None).unwrap();
    for page in 0..4 {
        session
            .apply(
                id,
                Edit::AddText {
                    page,
                    text: AddedText { text: format!("{prefix} {}", page + 1), rect: [20.0, 120.0, 180.0, 150.0], ..Default::default() },
                },
            )
            .unwrap();
    }
    session.save_bytes(id).unwrap()
}

fn organize() -> Harness<'static, PdfCraftApp> {
    let bytes = document("Page");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "pages.pdf", None, bytes.as_ref().clone()).unwrap();
            app.set_option(&egui::Context::default(), "organize", "on").unwrap();
            app
        }
    });
    h.run_steps(4);
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"]);
    h
}

#[test]
fn selected_pages_keep_actions_without_pointer_hover() {
    let mut h = organize();
    h.state_mut().views[0].select_pages(&[1, 2]);
    h.hover_at(Pos2::new(10.0, 10.0));
    h.run_steps(4);
    for page in [2, 3] {
        for action in ["Rotate page {label} counterclockwise", "Rotate page {label} clockwise", "Delete page {label}"] {
            let label = action.replace("{label}", &page.to_string());
            assert!(h.query_by_label(&label).is_some(), "selected page action is missing: {label}");
        }
    }
}

#[test]
fn organize_header_paints_a_close_label() {
    let h = organize();
    assert!(
        h.output()
            .shapes
            .iter()
            .any(|shape| { matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Close" && !text.galley.elided) }),
        "the Organize header must show the Close label"
    );
}

fn page_texts(app: &PdfCraftApp) -> Vec<String> {
    let doc = app.session.get(app.views[0].id).unwrap();
    let mut renderer = PageRenderer::new(doc.bytes.clone(), Default::default());
    (0..renderer.page_count())
        .map(|page| {
            renderer
                .render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() })
                .text
                .unwrap()
                .plain_text()
                .trim()
                .to_string()
        })
        .collect()
}

/// Organize copies pages as a file manager copies files: Option on macOS, Ctrl elsewhere.
fn copy_modifier(h: &Harness<'static, PdfCraftApp>, copying: bool) -> Modifiers {
    match (copying, h.ctx.os() == egui::os::OperatingSystem::Mac) {
        (false, _) => Modifiers::NONE,
        (true, true) => Modifiers::ALT,
        // Ctrl as a keyboard sends it off macOS: the command key too.
        (true, false) => Modifiers { ctrl: true, command: true, ..Modifiers::NONE },
    }
}

fn start_drag(h: &mut Harness<'static, PdfCraftApp>, copying: bool) -> (Pos2, Modifiers) {
    let from = h.get_by_label("Page 1").rect().center();
    let to = h.get_by_label("Page 3").rect().right_center() - egui::vec2(10.0, 0.0);
    let modifiers = copy_modifier(h, copying);
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.hover_at(from);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers });
    h.run_steps(1);
    for step in 1..=5 {
        h.hover_at(from + (to - from) * (step as f32 / 5.0));
        h.run_steps(1);
    }
    (to, modifiers)
}

fn release(h: &mut Harness<'static, PdfCraftApp>, to: Pos2, modifiers: Modifiers) {
    h.event(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers });
    h.run_steps(4);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
}

fn assert_saved_order(h: &Harness<'static, PdfCraftApp>, expected: &[&str]) {
    let app = h.state();
    let bytes = app.session.save_bytes(app.views[0].id).unwrap();
    let mut reopened = crate::control::new_app();
    reopened.open_bytes(&egui::Context::default(), "saved.pdf", None, bytes.as_ref().clone()).unwrap();
    assert_eq!(page_texts(&reopened), expected, "save/reopen preserves the post-edit order");
}

fn check_undo_cancels_drag(copying: bool) {
    let mut h = organize();
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::MovePages { pages: vec![0], to: 3 }));
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), ["Page 2", "Page 3", "Page 4", "Page 1"]);
    let (to, modifiers) = start_drag(&mut h, copying);
    // The source index now belongs to Page 2. Undo changes it back to Page 1.
    h.undo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"]);
    h.hover_at(to - egui::vec2(1.0, 0.0));
    h.run_steps(2);
    release(&mut h, to, modifiers);
    let expected = ["Page 1", "Page 2", "Page 3", "Page 4"];
    assert_eq!(page_texts(h.state()), expected, "releasing the old drag must not move or copy a different page");
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_redo(), Some("Move page"), "the cancelled gesture leaves Redo available");
    assert_saved_order(&h, &expected);
    h.redo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), ["Page 2", "Page 3", "Page 4", "Page 1"], "the preserved Redo still applies the original edit");
    h.undo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), expected);

    // Cancellation must not disable the next ordinary drag or its history.
    let (to, modifiers) = start_drag(&mut h, copying);
    release(&mut h, to, modifiers);
    let changed = if copying { vec!["Page 1", "Page 2", "Page 3", "Page 1", "Page 4"] } else { vec!["Page 2", "Page 3", "Page 1", "Page 4"] };
    assert_eq!(page_texts(h.state()), changed);
    h.undo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), expected);
    h.redo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), changed);
    assert_saved_order(&h, &changed);
}

#[test]
fn undo_cancels_an_organize_move_before_pointer_release() {
    check_undo_cancels_drag(false);
}

#[test]
fn undo_cancels_an_organize_copy_before_pointer_release() {
    check_undo_cancels_drag(true);
}

#[test]
fn redo_cancels_an_organize_drag_before_pointer_release() {
    let mut h = organize();
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::MovePages { pages: vec![0], to: 3 }));
    h.undo();
    h.run_steps(2);
    let (to, modifiers) = start_drag(&mut h, false);
    h.redo();
    h.run_steps(2);
    release(&mut h, to, modifiers);
    let expected = ["Page 2", "Page 3", "Page 4", "Page 1"];
    assert_eq!(page_texts(h.state()), expected, "Redo cancels the old drag even though its source index remains valid");
    assert_saved_order(&h, &expected);
}

#[test]
fn deleting_a_page_cancels_an_organize_drag_before_pointer_release() {
    let mut h = organize();
    let (to, modifiers) = start_drag(&mut h, false);
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::DeletePages { pages: vec![0] }));
    h.run_steps(2);
    release(&mut h, to, modifiers);
    let expected = ["Page 2", "Page 3", "Page 4"];
    assert_eq!(page_texts(h.state()), expected, "a page edit cancels the old drag before indices shift");
    assert_saved_order(&h, &expected);
}

/// Replacement already starts a fresh view; valid old indices must not survive its reset.
#[test]
fn replacing_a_document_cancels_an_organize_drag_before_pointer_release() {
    let mut h = organize();
    let (to, modifiers) = start_drag(&mut h, false);
    let bytes = document("Replacement");
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let id = app.views[0].id;
    app.session.reload(id, bytes).unwrap();
    let info = &app.session.get(id).unwrap().info;
    app.views[0].document_replaced(&ctx, info);
    let expected = ["Replacement 1", "Replacement 2", "Replacement 3", "Replacement 4"];
    assert_eq!(page_texts(h.state()), expected, "the new content replaces all four pages before release");
    h.run_steps(2);
    release(&mut h, to, modifiers);
    assert_eq!(page_texts(h.state()), expected, "releasing the old drag must not reorder replacement pages");
    assert_saved_order(&h, &expected);
}

/// A page drag that leaves the window offers the page as a file of its own, and moves nothing.
#[cfg(windows)]
#[test]
fn a_page_dragged_out_of_the_window_is_offered_as_a_file_and_stays_put() {
    let mut h = organize();
    let dir = std::env::temp_dir().join(format!("pdfcraft-organize-drag-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    h.state_mut().drag_root_override = Some(dir.clone());
    h.state_mut().drag_result_override = Some(true);
    let from = h.get_by_label("Page 2").rect().center();
    h.hover_at(from);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for step in 1..=5 {
        h.hover_at(from - egui::vec2(step as f32 * 400.0, 0.0));
        h.run_steps(1);
    }
    let offered = h.state().dragged_out.clone().expect("the drag out offered a file");
    assert!(offered.starts_with(&dir), "under the test's own folder");
    assert_eq!(offered.file_name().and_then(|n| n.to_str()), Some("pages (page 2).pdf"));
    let mut file = crate::control::new_app();
    file.open_bytes(&egui::Context::default(), "offered.pdf", None, std::fs::read(&offered).unwrap()).unwrap();
    assert_eq!(page_texts(&file), ["Page 2"]);
    release(&mut h, from - egui::vec2(2000.0, 0.0), Modifiers::NONE);
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"], "nothing moved");
    assert!(h.state().views[0].dragged_pages(&h.ctx).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fast flick out of the window, where the pointer leaves and the button comes up in the same
/// frame's input, still offers the pages, and the release outside moves nothing.
#[cfg(windows)]
#[test]
fn a_flick_out_of_the_window_in_one_frame_is_offered_and_moves_nothing() {
    let mut h = organize();
    let dir = std::env::temp_dir().join(format!("pdfcraft-organize-drag-out-flick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    h.state_mut().drag_root_override = Some(dir.clone());
    h.state_mut().drag_result_override = Some(true);
    let from = h.get_by_label("Page 2").rect().center();
    h.hover_at(from);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for step in 1..=2 {
        h.hover_at(from - egui::vec2(step as f32 * 20.0, 0.0));
        h.run_steps(1);
    }
    assert!(h.state().views[0].dragged_pages(&h.ctx).is_some(), "the page drag started inside the window");
    // Both in one frame's input: the harness's `event` gives each queued event a frame of its own.
    let out = from - egui::vec2(2000.0, 0.0);
    h.input_mut().events.push(egui::Event::PointerMoved(out));
    h.input_mut().events.push(egui::Event::PointerButton { pos: out, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    let offered = h.state().dragged_out.clone().expect("the flick offered a file");
    assert!(offered.starts_with(&dir), "under the test's own folder");
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"], "nothing moved");
    assert!(h.state().views[0].dragged_pages(&h.ctx).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A touch lifted inside the window comes as the release and then the pointer gone, in one
/// frame's input; that ends the drag inside, so no file is offered.
#[cfg(windows)]
#[test]
fn a_touch_lifted_inside_the_window_offers_nothing() {
    let mut h = organize();
    let dir = std::env::temp_dir().join(format!("pdfcraft-organize-drag-out-touch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    h.state_mut().drag_root_override = Some(dir.clone());
    h.state_mut().drag_result_override = Some(true);
    let (to, modifiers) = start_drag(&mut h, false);
    h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers });
    h.input_mut().events.push(egui::Event::PointerGone);
    h.run_steps(4);
    assert!(h.state().dragged_out.is_none(), "a lift inside the window offers no file");
    assert!(!dir.exists(), "nothing was written for an offer");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A drag out that is cancelled, or that the system can't start (the test harness has no
/// window), removes the file it offered at once rather than leaving it in the temporary folder.
#[cfg(windows)]
#[test]
fn a_drag_out_that_is_not_dropped_removes_its_file() {
    for (result, failed) in [(Some(false), false), (None, true)] {
        let mut h = organize();
        let dir = std::env::temp_dir().join(format!("pdfcraft-organize-drag-out-undropped-{}-{failed}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        h.state_mut().drag_root_override = Some(dir.clone());
        h.state_mut().drag_result_override = result;
        let from = h.get_by_label("Page 2").rect().center();
        h.hover_at(from);
        h.run_steps(1);
        h.event(egui::Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
        for step in 1..=5 {
            h.hover_at(from - egui::vec2(step as f32 * 400.0, 0.0));
            h.run_steps(1);
        }
        let offered = h.state().dragged_out.clone().expect("the drag out offered a file");
        assert!(offered.starts_with(&dir), "under the test's own folder");
        assert!(!offered.exists() && !offered.parent().unwrap().exists(), "failed: {failed}; the offered file and its folder are gone");
        let said = !craft::ui::runtime::toast::cards(&h.ctx, &craft::ui::runtime::env::WindowKey::main()).is_empty();
        assert_eq!(said, failed, "only a drag that couldn't start says so");
        release(&mut h, from - egui::vec2(2000.0, 0.0), Modifiers::NONE);
        assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"], "nothing moved");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
