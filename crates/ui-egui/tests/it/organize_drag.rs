//! A document edit cancels an Organize drag before old page indices can be used.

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

fn two_documents() -> Harness<'static, PdfCraftApp> {
    let mut h = organize();
    h.state_mut().open_bytes("target.pdf", None, document("Target").as_ref().clone()).unwrap();
    h.state_mut().active = Some(0);
    h.state_mut().views[0].selected = [0, 2].into();
    h.run_steps(4);
    h
}

#[test]
fn dragging_selected_pages_to_another_tab_copies_them_as_one_undo_step() {
    let mut h = two_documents();
    h.state_mut().apply_edit(Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.run_steps(3);
    let source = h.state().views[0].id;
    let source_bytes = h.state().session.get(source).unwrap().bytes.clone();
    let (_, modifiers) = start_drag(&mut h, false);
    let tab = h.get_by_label("target.pdf").rect().center();
    h.hover_at(tab);
    h.run_steps(3);
    assert_eq!(h.state().active, Some(1), "holding pages over the other tab activates it");
    assert!(h.state().views[1].organize);
    let gap = h.get_by_label("Page 2").rect().left_center() + egui::vec2(5.0, 0.0);
    h.hover_at(gap);
    h.run_steps(2);
    release(&mut h, gap, modifiers);
    let app = h.state();
    let target = app.views[1].id;
    let doc = app.session.get(target).unwrap();
    assert_eq!(doc.info.pages.len(), 6);
    assert_eq!(doc.info.pages[1].rotation, 90, "unsaved edits are included");
    assert_eq!(app.views[1].selected, [1, 2].into());
    assert!(std::sync::Arc::ptr_eq(&app.session.get(source).unwrap().bytes, &source_bytes), "the source stays unchanged");
    let mut renderer = PageRenderer::new(doc.bytes.clone(), Default::default());
    for (page, expected) in [(1, "Page 1"), (2, "Page 3")] {
        let text = renderer.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() }).text.unwrap();
        assert_eq!(text.plain_text().trim(), expected);
    }
    let saved = app.session.save_bytes(target).unwrap();
    let mut reopened = Session::new();
    let id = reopened.open("saved.pdf", None, saved, None).unwrap();
    assert_eq!(reopened.get(id).unwrap().info.pages.len(), 6);
    h.state_mut().execute("edit.undo");
    assert_eq!(h.state().session.get(target).unwrap().info.pages.len(), 4);
    h.state_mut().execute("edit.redo");
    assert_eq!(h.state().session.get(target).unwrap().info.pages.len(), 6);
}

#[test]
fn a_source_edit_during_a_cross_tab_page_drag_cancels_the_transfer() {
    let mut h = two_documents();
    let (_, modifiers) = start_drag(&mut h, false);
    h.state_mut().apply_edit(Edit::DeletePages { pages: vec![0] });
    h.run_steps(3);
    let tab = h.get_by_label("target.pdf").rect().center();
    h.hover_at(tab);
    h.run_steps(3);
    let gap = h.get_by_label("Page 2").rect().left_center() + egui::vec2(5.0, 0.0);
    h.hover_at(gap);
    h.run_steps(2);
    release(&mut h, gap, modifiers);
    assert_eq!(h.state().session.get(h.state().views[1].id).unwrap().info.pages.len(), 4);
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().info.pages.len(), 3);
}

#[test]
fn escape_during_a_cross_tab_page_drag_keeps_both_documents() {
    let mut h = two_documents();
    let (_, modifiers) = start_drag(&mut h, false);
    let tab = h.get_by_label("target.pdf").rect().center();
    h.hover_at(tab);
    h.run_steps(3);
    assert_eq!(h.state().active, Some(1));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    let gap = h.get_by_label("Page 2").rect().left_center() + egui::vec2(5.0, 0.0);
    release(&mut h, gap, modifiers);
    for v in &h.state().views {
        assert_eq!(h.state().session.get(v.id).unwrap().info.pages.len(), 4);
    }
}

fn organize() -> Harness<'static, PdfCraftApp> {
    let bytes = document("Page");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app.open_bytes("pages.pdf", None, bytes.as_ref().clone()).unwrap();
        app.set_option("organize", "on").unwrap();
        app
    });
    h.run_steps(4);
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"]);
    h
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

fn copy_modifier(h: &Harness<'static, PdfCraftApp>, copying: bool) -> Modifiers {
    if !copying {
        Modifiers::NONE
    } else if h.ctx.os() == egui::os::OperatingSystem::Mac {
        Modifiers::ALT
    } else {
        Modifiers::CTRL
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
    let mut reopened = PdfCraftApp::new();
    reopened.open_bytes("saved.pdf", None, bytes.as_ref().clone()).unwrap();
    assert_eq!(page_texts(&reopened), expected, "save/reopen preserves the post-edit order");
}

fn check_undo_cancels_drag(copying: bool) {
    let mut h = organize();
    assert!(h.state_mut().apply_edit(Edit::MovePages { pages: vec![0], to: 3 }));
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), ["Page 2", "Page 3", "Page 4", "Page 1"]);
    let (to, modifiers) = start_drag(&mut h, copying);
    // The source index now belongs to Page 2. Undo changes it back to Page 1.
    h.state_mut().undo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"]);
    h.hover_at(to - egui::vec2(1.0, 0.0));
    h.run_steps(2);
    release(&mut h, to, modifiers);
    let expected = ["Page 1", "Page 2", "Page 3", "Page 4"];
    assert_eq!(page_texts(h.state()), expected, "releasing the old drag must not move or copy a different page");
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().can_redo(), Some("Move page"), "the cancelled gesture leaves Redo available");
    assert_saved_order(&h, &expected);
    h.state_mut().redo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), ["Page 2", "Page 3", "Page 4", "Page 1"], "the preserved Redo still applies the original edit");
    h.state_mut().undo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), expected);

    // Cancellation must not disable the next ordinary drag or its history.
    let (to, modifiers) = start_drag(&mut h, copying);
    release(&mut h, to, modifiers);
    let changed = if copying { vec!["Page 1", "Page 2", "Page 3", "Page 1", "Page 4"] } else { vec!["Page 2", "Page 3", "Page 1", "Page 4"] };
    assert_eq!(page_texts(h.state()), changed);
    h.state_mut().undo();
    h.run_steps(2);
    assert_eq!(page_texts(h.state()), expected);
    h.state_mut().redo();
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
    assert!(h.state_mut().apply_edit(Edit::MovePages { pages: vec![0], to: 3 }));
    h.state_mut().undo();
    h.run_steps(2);
    let (to, modifiers) = start_drag(&mut h, false);
    h.state_mut().redo();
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
    assert!(h.state_mut().apply_edit(Edit::DeletePages { pages: vec![0] }));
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
    let app = h.state_mut();
    let id = app.views[0].id;
    app.session.reload(id, bytes).unwrap();
    let info = &app.session.get(id).unwrap().info;
    app.views[0].document_replaced(info);
    let expected = ["Replacement 1", "Replacement 2", "Replacement 3", "Replacement 4"];
    assert_eq!(page_texts(h.state()), expected, "the new content replaces all four pages before release");
    h.run_steps(2);
    release(&mut h, to, modifiers);
    assert_eq!(page_texts(h.state()), expected, "releasing the old drag must not reorder replacement pages");
    assert_saved_order(&h, &expected);
}

#[test]
fn dragging_password_protected_pages_uses_the_open_source_credentials() {
    let mut h = two_documents();
    assert!(
        h.state_mut().apply_edit(Edit::Protect(pdfcraft_engine::Protection { open_password: Some("source-secret".into()), ..Default::default() }))
    );
    h.run_steps(3);
    let source = h.state().views[0].id;
    let doc = h.state().session.get(source).unwrap();
    assert!(doc.password.is_some());
    assert!(pdfcraft_cos::Document::open(doc.bytes.clone()).is_err());
    let (_, modifiers) = start_drag(&mut h, false);
    let tab = h.get_by_label("target.pdf").rect().center();
    h.hover_at(tab);
    h.run_steps(3);
    let gap = h.get_by_label("Page 2").rect().left_center() + egui::vec2(5.0, 0.0);
    h.hover_at(gap);
    h.run_steps(2);
    release(&mut h, gap, modifiers);
    let target = h.state().views[1].id;
    assert_eq!(h.state().session.get(target).unwrap().info.pages.len(), 6);
    h.state_mut().undo();
    assert_eq!(h.state().session.get(target).unwrap().info.pages.len(), 4);
    assert_eq!(h.state().session.get(source).unwrap().info.pages.len(), 4);
}

#[test]
fn opening_a_drag_target_grid_clears_a_stale_selection_even_if_cancelled() {
    let mut h = two_documents();
    h.state_mut().views[1].selected = [3].into();
    assert_eq!(h.state().views[1].current, 0);
    let (_, modifiers) = start_drag(&mut h, false);
    let tab = h.get_by_label("target.pdf").rect().center();
    h.hover_at(tab);
    h.run_steps(3);
    assert!(h.state().views[1].organize);
    assert!(h.state().views[1].selected.is_empty());
    h.key_press(egui::Key::Escape);
    release(&mut h, tab, modifiers);
    assert_eq!(h.state().views[1].target_pages(), vec![0]);
}

#[test]
fn restricted_page_copy_does_not_replace_the_clipboard_even_after_source_close() {
    use pdfcraft_engine::{Changes, Protection};
    let mut source = Session::new();
    let id = source.open("secret.pdf", None, document("Secret"), None).unwrap();
    source
        .apply(
            id,
            Edit::Protect(Protection {
                open_password: Some("reader".into()),
                permissions_password: Some("owner".into()),
                changes: Changes::Pages,
                copy: false,
                ..Default::default()
            }),
        )
        .unwrap();
    let encrypted = source.save_bytes(id).unwrap();
    let mut h = two_documents();
    let allowed = h.state().views[0].id;
    h.state_mut().copy_pages(false);
    h.state_mut().open_bytes("secret.pdf", None, encrypted.as_ref().clone()).unwrap();
    assert!(crate::support::step_until(&mut h, |h| {
        h.run_steps(1);
        h.state().password_prompt.is_some()
    }));
    h.state_mut().submit_password(Some("reader".into()));
    assert!(crate::support::step_until(&mut h, |h| {
        h.run_steps(1);
        h.state().views.len() == 3
    }));
    let restricted = h.state().views[2].id;
    let doc = h.state().session.get(restricted).unwrap();
    assert!(doc.allows_assembly());
    assert!(!doc.allows_copying());
    let before = doc.bytes.clone();
    for cut in [false, true] {
        h.state_mut().copy_pages(cut);
        assert_eq!(h.state().page_clipboard.as_ref().unwrap().from, allowed);
        assert_eq!(h.state().session.get(restricted).unwrap().bytes, before, "a refused cut must not delete pages");
    }
    h.state_mut().execute("file.close");
    h.run_steps(3);
    assert!(h.state().session.get(restricted).is_none());
    h.state_mut().active = Some(1);
    h.state_mut().paste_pages();
    let doc = h.state().session.get(h.state().views[1].id).unwrap();
    assert_eq!(doc.info.pages.len(), 6);
    let mut renderer = PageRenderer::new(doc.bytes.clone(), Default::default());
    let text = renderer.render(RenderRequest { page: 1, kind: RequestKind::Text, scale: 1.0, ..Default::default() }).text.unwrap();
    assert_eq!(text.plain_text().trim(), "Page 1", "only the earlier authorized clipboard can be pasted");
}

/// A separate viewport renders with its own pointer state. Parking and restoring the views
/// mirrors a window-state swap without depending on the separate multi-window contribution.
#[test]
fn rendering_another_window_keeps_the_source_page_drag_alive() {
    let mut h = two_documents();
    h.state_mut().open_bytes("other-window.pdf", None, document("Other").as_ref().clone()).unwrap();
    assert!(crate::support::step_until(&mut h, |h| {
        h.run_steps(1);
        h.state().views.len() == 3
    }));
    let other = h.state_mut().views.pop().unwrap();
    h.state_mut().active = Some(0);
    h.run_steps(3);
    let (_, modifiers) = start_drag(&mut h, false);
    let tab = h.get_by_label("target.pdf").rect().center();
    let mut app = std::mem::replace(h.state_mut(), PdfCraftApp::new());
    let parked = std::mem::replace(&mut app.views, vec![other]);
    app.active = Some(0);
    let fonts = h.ctx.fonts(|fonts| fonts.definitions().clone());
    let mut second = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        cc.egui_ctx.set_fonts(fonts);
        app
    });
    second.run_steps(3);
    let mut app = std::mem::replace(second.state_mut(), PdfCraftApp::new());
    app.views = parked;
    app.active = Some(0);
    *h.state_mut() = app;
    h.hover_at(tab);
    h.run_steps(1);
    assert_eq!(h.state().active, Some(1), "another viewport must not cancel the held source-window gesture");
    h.run_steps(2);
    let gap = h.get_by_label("Page 2").rect().left_center() + egui::vec2(5.0, 0.0);
    h.hover_at(gap);
    h.run_steps(2);
    release(&mut h, gap, modifiers);
    assert_eq!(h.state().session.get(h.state().views[1].id).unwrap().info.pages.len(), 6);
}

#[test]
fn marquee_from_padding_selects_first_three_pages() {
    let mut h = organize();
    let first = h.get_by_label("Page 1").rect();
    let start = first.left_center() + egui::vec2(10.0, -70.0);
    let end = h.get_by_label("Page 3").rect().center();
    h.hover_at(start);
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.hover_at(end);
    h.run_steps(2);
    release(&mut h, end, Modifiers::NONE);
    assert_eq!(h.state().views[0].target_pages(), vec![0, 1, 2]);
    assert_eq!(page_texts(h.state()), ["Page 1", "Page 2", "Page 3", "Page 4"]);
}

#[test]
fn dropping_on_tab_appends_selected_pages() {
    let mut h = two_documents();
    let (_, modifiers) = start_drag(&mut h, false);
    let tab = h.get_by_label("target.pdf").rect().center();
    h.hover_at(tab);
    h.run_steps(3);
    release(&mut h, tab, modifiers);
    assert_eq!(h.state().views[1].target_pages(), vec![4, 5]);
    assert_eq!(h.state().session.get(h.state().views[0].id).unwrap().info.pages.len(), 4);
}
