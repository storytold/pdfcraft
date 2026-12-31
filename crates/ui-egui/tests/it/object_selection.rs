//! Multi-object editing through the real shell. Synthetic artwork and standard-font text only.
use egui::{Key, Modifiers, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::{AddedText, Edit, EditableObject};
use pdfcraft_ui_egui::PdfCraftApp;

use crate::editing::{Copies, clipboard_app, copied_text};
use crate::support::AppHarness as _;

fn fixture(clipping: bool) -> Vec<u8> {
    fixture_with_background(clipping, false)
}

fn fixture_with_background(clipping: bool, background: bool) -> Vec<u8> {
    let stream = |body: &str, dict: &str| format!("<< {dict} /Length {} >>\nstream\n{body}\nendstream", body.len());
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Figure 6 0 R >> >> >>"
            .into(),
        stream(
            &format!(
                "{}q BT {} Tr /F1 18 Tf 40 430 Td (Group headline) Tj ET Q q 1 0 0 1 40 340 cm /Figure Do Q BT /F1 12 Tf 240 90 Td (Keep here) Tj ET",
                if background { "q /Background Do Q " } else { "" },
                if clipping { 4 } else { 0 }
            ),
            "",
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        stream("1 0.2 0.1 rg 0 0 60 30 re f", "/Type /XObject /Subtype /Form /BBox [0 0 60 30]"),
    ];
    if background {
        objects[2] = objects[2].replace("/Figure 6 0 R", "/Figure 6 0 R /Background 7 0 R");
        objects.push(stream("1 1 1 rg 0 0 400 500 re f", "/Type /XObject /Subtype /Form /BBox [0 0 400 500]"));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

fn harness() -> Harness<'static, PdfCraftApp> {
    harness_with(false)
}

fn harness_with(clipping: bool) -> Harness<'static, PdfCraftApp> {
    harness_document(clipping, false)
}

fn harness_document(clipping: bool, background: bool) -> Harness<'static, PdfCraftApp> {
    harness_copying(clipping, background).0
}

/// The harness with the clipboard its app copies to: each copy's flavours are recorded in the list.
fn harness_copying(clipping: bool, background: bool) -> (Harness<'static, PdfCraftApp>, Copies) {
    harness_copying_step(clipping, background, 0.25)
}

fn harness_copying_step(clipping: bool, background: bool, step: f32) -> (Harness<'static, PdfCraftApp>, Copies) {
    let copies = Copies::default();
    let sink = copies.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(step).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = clipboard_app(&cc.egui_ctx, &sink);
            app.session = pdfcraft_engine::Session::new().with_clock(|| 1_700_000_000);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "group.pdf", None, fixture_with_background(clipping, background)).unwrap();
            let id = app.views[0].id;
            app.session
                .apply(
                    id,
                    Edit::AddText {
                        page: 0,
                        text: AddedText { text: "Added note".into(), rect: [130.0, 340.0, 230.0, 370.0], ..Default::default() },
                    },
                )
                .unwrap();
            let saved = app.session.save_bytes(id).unwrap();
            app.session.mark_saved(id, saved, None).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
            assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
            app
        }
    });
    crate::support::settle(&mut h);
    (h, copies)
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    r.min + egui::vec2(x, y) * (r.width() / 400.0)
}
fn objects(h: &Harness<'static, PdfCraftApp>) -> Vec<EditableObject> {
    let app = h.state();
    app.session.get(app.views[0].id).unwrap().editable_objects(0).unwrap()
}
fn click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2, mods: Modifiers) {
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event_modifiers(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: mods }, mods);
    }
    h.run_steps(4);
}
fn marquee(h: &mut Harness<'static, PdfCraftApp>) {
    let (a, b) = (at(h, 25.0, 45.0), at(h, 235.0, 175.0));
    h.hover_at(a);
    h.run_steps(2);
    h.drag_at(a);
    h.run_steps(2);
    h.hover_at(b);
    h.run_steps(2);
    h.drop_at(b);
    h.run_steps(4);
    h.get_by_label("3 objects selected");
}
fn drag(h: &mut Harness<'static, PdfCraftApp>, a: Pos2, b: Pos2) {
    h.hover_at(a);
    h.run_steps(2);
    h.drag_at(a);
    h.run_steps(2);
    h.hover_at(b);
    h.run_steps(2);
    h.drop_at(b);
    h.run_steps(4);
}

#[test]
fn marquee_and_mixed_group_drag_move_once_and_undo_together() {
    let mut h = harness();
    let before = objects(&h);
    marquee(&mut h);
    let (a, b) = (at(&h, 55.0, 70.0), at(&h, 80.0, 100.0));
    drag(&mut h, a, b);
    let after = objects(&h);
    for old in &before {
        let new = after.iter().find(|o| o.target == old.target).unwrap();
        let shift = if old.text.as_deref() == Some("Keep here") { [0.0, 0.0] } else { [25.0, -30.0] };
        for i in 0..4 {
            assert!((new.rect[i] - old.rect[i] - shift[i % 2]).abs() < 0.01, "{old:?} -> {new:?}");
        }
    }
    h.get_by_label("3 objects selected");
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Move objects"));
    if let Ok(path) = std::env::var("PDFCRAFT_GROUP_SHOT") {
        let _gpu = crate::gpu();
        h.render().unwrap().save(path).unwrap();
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(objects(&h), before);
    assert!(
        h.query_all_by_label_contains("object selected").next().is_none() && h.query_all_by_label_contains("objects selected").next().is_none(),
        "no objects selected"
    );
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(4);
    assert_eq!(objects(&h), after);
}

#[test]
fn modifier_clicks_extend_an_ordinary_selection_and_toggle_objects() {
    let mut h = harness();
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    assert!(h.state().views[0].session.line_editor.is_some());
    let p = at(&h, 60.0, 145.0);
    click(&mut h, p, Modifiers::SHIFT);
    h.get_by_label("2 objects selected");
    assert!(h.state().views[0].session.line_editor.is_none());
    let p = at(&h, 155.0, 140.0);
    click(&mut h, p, Modifiers::COMMAND);
    h.get_by_label("3 objects selected");
    let p = at(&h, 60.0, 145.0);
    click(&mut h, p, Modifiers::CTRL);
    h.get_by_label("2 objects selected");
    assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(
        h.query_all_by_label_contains("object selected").next().is_none() && h.query_all_by_label_contains("objects selected").next().is_none(),
        "no objects selected"
    );
}

#[test]
fn escaping_a_group_drag_and_switching_tools_do_not_edit() {
    let mut h = harness();
    let before = objects(&h);
    marquee(&mut h);
    let (a, b) = (at(&h, 55.0, 70.0), at(&h, 90.0, 110.0));
    h.hover_at(a);
    h.run_steps(2);
    h.drag_at(a);
    h.run_steps(2);
    h.hover_at(b);
    h.run_steps(2);
    assert_eq!(objects(&h), before, "only a preview while held");
    h.key_press(Key::Escape);
    h.run_steps(2);
    h.drop_at(b);
    h.run_steps(4);
    assert_eq!(objects(&h), before);
    marquee(&mut h);
    assert!(h.execute("edit.text"));
    h.run_steps(4);
    assert_eq!(objects(&h), before);
}

#[test]
fn a_changed_text_editor_is_kept_when_group_selection_is_requested() {
    let mut h = harness();
    let before = objects(&h);
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    h.state_mut().views[0].session.line_editor.as_mut().unwrap().text = "A draft still being edited".into();
    let p = at(&h, 60.0, 145.0);
    click(&mut h, p, Modifiers::SHIFT);
    assert_eq!(h.state().views[0].session.line_editor.as_ref().unwrap().text, "A draft still being edited");
    assert_eq!(objects(&h), before);
}

#[test]
fn a_document_change_invalidates_old_selection_before_the_next_drag() {
    let mut h = harness();
    marquee(&mut h);
    let id = h.state().views[0].id;
    h.state_mut()
        .session
        .apply(id, Edit::AddText { page: 0, text: AddedText { text: "A new item".into(), rect: [40.0, 210.0, 150.0, 240.0], ..Default::default() } })
        .unwrap();
    h.run_steps(4);
    assert!(
        h.query_all_by_label_contains("object selected").next().is_none() && h.query_all_by_label_contains("objects selected").next().is_none(),
        "no objects selected"
    );
    assert_eq!(objects(&h).len(), 5);
}

#[test]
fn refusing_one_object_keeps_the_whole_group_and_its_selection() {
    let mut h = harness_with(true);
    let before = objects(&h);
    marquee(&mut h);
    let (a, b) = (at(&h, 55.0, 70.0), at(&h, 80.0, 100.0));
    drag(&mut h, a, b);
    assert_eq!(objects(&h), before);
    h.get_by_label("3 objects selected");
    assert!(crate::support::shown_notice(&h).unwrap().contains("Text used as a clipping path cannot be moved with this selection."));
    assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty);
}

#[test]
fn a_group_drag_released_beyond_the_page_finishes_once() {
    let mut h = harness();
    let before = objects(&h);
    marquee(&mut h);
    let (a, b) = (at(&h, 55.0, 70.0), at(&h, 415.0, 100.0));
    drag(&mut h, a, b);
    let after = objects(&h);
    for (old, new) in before.iter().zip(&after) {
        let delta = if old.text.as_deref() == Some("Keep here") { 0.0 } else { 360.0 };
        assert!((new.rect[0] - old.rect[0] - delta).abs() < 0.01);
    }
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(objects(&h), before);
}

#[test]
fn group_selection_can_be_extended_by_an_additive_marquee() {
    let mut h = harness();
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::SHIFT);
    h.get_by_label("1 object selected");
    let (a, b) = (at(&h, 25.0, 120.0), at(&h, 235.0, 175.0));
    h.hover_at(a);
    h.run_steps(2);
    h.event_modifiers(
        egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::SHIFT },
        Modifiers::SHIFT,
    );
    h.run_steps(2);
    h.hover_at(b);
    h.run_steps(2);
    h.drop_at(b);
    h.run_steps(4);
    h.get_by_label("3 objects selected");
    assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty);
}

#[test]
fn group_drag_respects_document_rotation_and_view_rotation() {
    for document_rotation in [0, 90, 180, 270] {
        let mut h = harness();
        let ctx_h = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: document_rotation }));
        crate::support::fire_menu(&mut h, "view.rotate.cw");
        h.run_steps(4);
        let before = objects(&h);
        let targets: Vec<_> = before.iter().filter(|o| o.text.as_deref() != Some("Keep here")).map(|o| o.target).collect();
        for target in &targets {
            let app = h.state();
            let doc = app.session.get(app.views[0].id).unwrap();
            let o = before.iter().find(|o| o.target == *target).unwrap();
            let p = pdfcraft_ui_egui::canvas::PageXform {
                rect: app.views[0].page_screen_rect(0).unwrap(),
                rot: 90,
                pw: doc.info.pages[0].width,
                ph: doc.info.pages[0].height,
            }
            .user_rect(&doc.info, 0, o.rect.map(|v| v as f32))
            .center();
            click(&mut h, p, Modifiers::SHIFT);
        }
        h.get_by_label("3 objects selected");
        let app = h.state();
        let doc = app.session.get(app.views[0].id).unwrap();
        let xf = pdfcraft_ui_egui::canvas::PageXform {
            rect: app.views[0].page_screen_rect(0).unwrap(),
            rot: 90,
            pw: doc.info.pages[0].width,
            ph: doc.info.pages[0].height,
        };
        let start =
            xf.user_rect(&doc.info, 0, before.iter().find(|o| o.text.as_deref() == Some("Group headline")).unwrap().rect.map(|v| v as f32)).center();
        let end = start + egui::vec2(21.0, 33.0);
        let from = xf.screen_to_view(start);
        let to = xf.screen_to_view(end);
        let delta = doc.object_move_offset(0, [f64::from(to.0 - from.0), f64::from(to.1 - from.1)]).unwrap();
        drag(&mut h, start, end);
        for (old, new) in before.iter().zip(objects(&h)) {
            let expected = if targets.contains(&old.target) { delta } else { [0.0, 0.0] };
            for i in 0..4 {
                assert!((new.rect[i] - old.rect[i] - expected[i % 2]).abs() < 0.01, "rotation {document_rotation}");
            }
        }
    }
}

#[test]
fn group_drags_cancel_on_focus_loss_tab_switch_home_and_modal_dialogs() {
    for case in 0..5 {
        let mut h = harness();
        let before = objects(&h);
        marquee(&mut h);
        let (a, b) = (at(&h, 55.0, 70.0), at(&h, 90.0, 110.0));
        h.hover_at(a);
        h.run_steps(2);
        h.drag_at(a);
        h.run_steps(2);
        h.hover_at(b);
        h.run_steps(2);
        match case {
            0 => h.input_mut().focused = false,
            1 => {
                let ctx_h = h.ctx.clone();
                h.state_mut().open_bytes(&ctx_h, "other.pdf", None, fixture(false)).unwrap();
            }
            2 => h.state_mut().active = None,
            3 => h.set_option("dialog", "about").unwrap(),
            _ => h.state_mut().request_document_url("https://example.invalid/", pdfcraft_ui_egui::LinkOrigin::Link),
        }
        h.run_steps(2);
        h.drop_at(b);
        h.run_steps(2);
        h.input_mut().focused = true;
        h.state_mut().active = Some(0);
        h.set_option("dialog", "none").unwrap();
        h.state_mut().pending_link = None;
        h.run_steps(4);
        assert_eq!(objects(&h), before, "cancelled gesture case {case}");
        assert!(!h.state().session.get(h.state().views[0].id).unwrap().dirty, "case {case}");
        h.get_by_label("3 objects selected");
    }
}

#[test]
fn modifier_selection_picks_foreground_text_and_added_items_over_background_artwork() {
    let mut h = harness_document(false, true);
    let before = objects(&h);
    assert_eq!(before.len(), 5);
    for (x, y) in [(55.0, 70.0), (150.0, 135.0), (60.0, 145.0)] {
        let p = at(&h, x, y);
        click(&mut h, p, Modifiers::SHIFT);
    }
    h.get_by_label("3 objects selected");
    let (a, b) = (at(&h, 55.0, 70.0), at(&h, 80.0, 100.0));
    drag(&mut h, a, b);
    let after = objects(&h);
    for old in before {
        let new = after.iter().find(|o| o.target == old.target).unwrap();
        let stationary = old.text.as_deref() == Some("Keep here") || (old.target.kind == pdfcraft_engine::ObjectKind::Image && old.target.index == 0);
        let shift = if stationary { [0.0, 0.0] } else { [25.0, -30.0] };
        assert!(new.rect.iter().enumerate().all(|(i, value)| (value - old.rect[i] - shift[i % 2]).abs() < 0.01), "{old:?} -> {new:?}");
    }
}

/// A page with one inline vector icon (two filled bars in their own `q … Q`) and a caption.
fn graphics_fixture() -> Vec<u8> {
    let stream = |body: &str, dict: &str| format!("<< {dict} /Length {} >>\nstream\n{body}\nendstream", body.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        stream("q 1 0 0 1 40 340 cm .2 .2 .2 rg 0 0 20 20 re f 30 0 20 20 re f Q BT /F1 12 Tf 40 100 Td (Keep here) Tj ET", ""),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

fn graphics_harness() -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "graphics.pdf", None, graphics_fixture()).unwrap();
        app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
        assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
        app
    });
    crate::support::settle(&mut h);
    h
}

/// Where a user-space box is drawn on screen (the graphics fixture page is 400 points wide).
fn graphic_on_screen(h: &Harness<'static, PdfCraftApp>, r: [f64; 4]) -> egui::Rect {
    let s = h.state();
    let page = s.views[0].page_screen_rect(0).expect("on screen");
    let k = page.width() / 400.0;
    let info = &s.session.get(s.views[0].id).unwrap().info;
    let height = info.pages[0].height;
    let p = |x: f64, y: f64| page.min + egui::vec2(x as f32 * k, (height - y as f32) * k);
    egui::Rect::from_two_pos(p(r[0], r[1]), p(r[2], r[3]))
}

/// Whether the last frame drew a closed outline round `r` (within two points on every side).
fn outlines_round(h: &Harness<'static, PdfCraftApp>, r: egui::Rect) -> bool {
    h.output().shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Path(path) if path.closed && path.stroke.width > 0.0 => {
            let b = egui::Rect::from_points(&path.points);
            (b.min - r.min).length() < 3.0 && (b.max - r.max).length() < 3.0
        }
        _ => false,
    })
}

/// An inline vector icon has no single-object tool of its own: an ordinary click selects it and
/// Delete removes only its paths, leaving the caption selectable and undoable. Before the click
/// its faint blue box says it is there and selectable.
#[test]
fn clicking_an_inline_vector_icon_selects_and_deletes_only_it() {
    use pdfcraft_engine::ObjectKind;
    let _gpu = crate::gpu();
    let mut h = graphics_harness();
    let before = objects(&h);
    let icon_object = before.iter().find(|o| o.target.kind == ObjectKind::Graphic).expect("the inline icon is listed");
    let icon = icon_object.target;
    // Edit text & images draws a faint outline round it, as round the page's pictures.
    let ring = graphic_on_screen(&h, icon_object.rect);
    assert!(outlines_round(&h, ring), "the icon is boxed before it is selected");
    let p = at(&h, 60.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    h.get_by_label("1 object selected");
    h.key_press(Key::Delete);
    h.run_steps(4);
    let after = objects(&h);
    assert!(!after.iter().any(|o| o.target.kind == ObjectKind::Graphic), "{after:?}");
    assert!(after.iter().any(|o| o.text.as_deref() == Some("Keep here")), "the caption stays");
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Delete graphic"));
    assert!(h.execute("edit.undo"));
    h.run_steps(4);
    assert!(objects(&h).iter().any(|o| o.target == icon), "undo restores the icon");
}

/// Graphics are pointer-only like pictures and paragraphs: after a click on one, the selection's
/// own keys still work, and the clicked part does not capture the arrow keys.
#[test]
fn arrow_keys_nudge_a_clicked_inline_vector_icon() {
    use pdfcraft_engine::ObjectKind;
    let _gpu = crate::gpu();
    let mut h = graphics_harness();
    let icon = objects(&h).into_iter().find(|o| o.target.kind == ObjectKind::Graphic).expect("the inline icon is listed");
    let p = at(&h, 60.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    h.get_by_label("1 object selected");
    h.key_press(Key::ArrowRight);
    h.run_steps(4);
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Move object"));
    let moved = objects(&h).into_iter().find(|o| o.target == icon.target).expect("the icon is still listed");
    assert!(moved.rect[0] > icon.rect[0] && moved.rect[2] > icon.rect[2], "{icon:?} -> {moved:?}");
    h.get_by_label("1 object selected");
}

/// Clicking a graphic selects it and the same press starts a move: dragging translates only its
/// paths, the caption stays, and one undo puts it back.
#[test]
fn dragging_an_inline_vector_icon_moves_only_it() {
    use pdfcraft_engine::ObjectKind;
    let _gpu = crate::gpu();
    let mut h = graphics_harness();
    let before = objects(&h);
    let icon = before.iter().find(|o| o.target.kind == ObjectKind::Graphic).expect("the inline icon is listed").clone();
    let caption = before.iter().find(|o| o.text.as_deref() == Some("Keep here")).unwrap().clone();
    let p = at(&h, 60.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    h.get_by_label("1 object selected");
    let (a, b) = (at(&h, 60.0, 150.0), at(&h, 90.0, 130.0));
    drag(&mut h, a, b);
    let after = objects(&h);
    let moved = after.iter().find(|o| o.target == icon.target).expect("the icon is still listed");
    for i in 0..4 {
        assert!((moved.rect[i] - icon.rect[i] - [30.0, 20.0][i % 2]).abs() < 0.01, "{icon:?} -> {moved:?}");
    }
    assert_eq!(after.iter().find(|o| o.target == caption.target).unwrap().rect, caption.rect, "the caption stays");
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Move object"));
    h.get_by_label("1 object selected");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(objects(&h), before, "undo puts the icon back");
}

/// A single selected graphic shows the same corner handles as a picture: dragging one resizes
/// the paths about the opposite corner, keeps its aspect ratio, and is one undo step.
#[test]
fn dragging_a_corner_handle_of_an_inline_vector_icon_resizes_it() {
    use pdfcraft_engine::ObjectKind;
    let _gpu = crate::gpu();
    let mut h = graphics_harness();
    let before = objects(&h);
    let icon = before.iter().find(|o| o.target.kind == ObjectKind::Graphic).expect("the inline icon is listed").clone();
    let caption = before.iter().find(|o| o.text.as_deref() == Some("Keep here")).unwrap().clone();
    let p = at(&h, 60.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    h.get_by_label("1 object selected");
    // The icon is [40, 340, 90, 360] in user space: its bottom-right handle is at view (90, 160).
    let (grip, end) = (at(&h, 90.0, 160.0), at(&h, 100.0, 164.0));
    drag(&mut h, grip, end);
    let after = objects(&h);
    let resized = after.iter().find(|o| o.target == icon.target).expect("the icon is still listed");
    for (i, want) in [40.0, 336.0, 100.0, 360.0].into_iter().enumerate() {
        assert!((resized.rect[i] - want).abs() < 0.1, "{}: {resized:?}", resized.rect[i] - want);
    }
    assert_eq!(after.iter().find(|o| o.target == caption.target).unwrap().rect, caption.rect, "the caption stays");
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Resize graphic"));
    h.get_by_label("1 object selected");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(objects(&h), before, "undo restores the box");
}

/// The midpoints of the sides are extra handles: they stretch one dimension and leave the other
/// alone (no aspect-ratio lock), unlike the corners.
#[test]
fn dragging_a_side_handle_of_an_inline_vector_icon_stretches_one_axis() {
    use pdfcraft_engine::ObjectKind;
    let _gpu = crate::gpu();
    let mut h = graphics_harness();
    let before = objects(&h);
    let icon = before.iter().find(|o| o.target.kind == ObjectKind::Graphic).expect("the inline icon is listed").clone();
    let caption = before.iter().find(|o| o.text.as_deref() == Some("Keep here")).unwrap().clone();
    let p = at(&h, 60.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    h.get_by_label("1 object selected");
    // The icon is [40, 340, 90, 360] in user space; its right side's midpoint is at view (90, 150).
    let (grip, end) = (at(&h, 90.0, 150.0), at(&h, 110.0, 150.0));
    drag(&mut h, grip, end);
    let after = objects(&h);
    let resized = after.iter().find(|o| o.target == icon.target).expect("the icon is still listed");
    for (i, want) in [40.0, 340.0, 110.0, 360.0].into_iter().enumerate() {
        assert!((resized.rect[i] - want).abs() < 0.1, "{}: {resized:?}", resized.rect[i] - want);
    }
    assert_eq!(after.iter().find(|o| o.target == caption.target).unwrap().rect, caption.rect, "the caption stays");
    let app = h.state();
    assert_eq!(app.session.get(app.views[0].id).unwrap().can_undo(), Some("Resize graphic"));
    h.get_by_label("1 object selected");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(objects(&h), before, "undo restores the box");

    // The top side's midpoint at view (65, 140) grows the icon upwards only. Undo cleared the
    // selection, so select the icon again first.
    let p = at(&h, 60.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    h.get_by_label("1 object selected");
    let (grip, end) = (at(&h, 65.0, 140.0), at(&h, 65.0, 120.0));
    drag(&mut h, grip, end);
    let after = objects(&h);
    let resized = after.iter().find(|o| o.target == icon.target).expect("the icon is still listed");
    for (i, want) in [40.0, 340.0, 90.0, 380.0].into_iter().enumerate() {
        assert!((resized.rect[i] - want).abs() < 0.1, "{}: {resized:?}", resized.rect[i] - want);
    }
}

const LEVEL_BUTTONS: [&str; 4] = ["Bring to front", "Bring forward", "Send backward", "Send to back"];

/// The Edit panel's Manage levels button named `label` (the undo announcement after a restack reads the same words).
fn level_button<'h>(h: &'h Harness<'static, PdfCraftApp>, label: &'h str) -> egui_kittest::Node<'h> {
    h.get_by_role_and_label(egui::accesskit::Role::Button, label)
}

/// The harness over a one-page 400 x 500 document drawing `content` in Helvetica as `/F1`, under Edit text.
fn levels_harness(content: &str) -> Harness<'static, PdfCraftApp> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    for (i, object) in objects.iter().enumerate() {
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    pdf.extend_from_slice(b"trailer\n<< /Size 6 /Root 1 0 R >>\n%%EOF\n");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(0.25).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::new(&cc.egui_ctx);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "levels.pdf", None, pdf.clone()).unwrap();
        app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
        assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
        app
    });
    crate::support::settle(&mut h);
    h
}

/// The disabled button `label` says `reason` when the pointer rests on it.
fn assert_level_reason(h: &mut Harness<'static, PdfCraftApp>, label: &str, reason: &str) {
    assert!(level_button(h, label).accesskit_node().is_disabled(), "{label} is disabled");
    assert!(h.query_by_label_contains(reason).is_none(), "nothing says why before the pointer is there");
    let at = level_button(h, label).rect().center();
    h.hover_at(at);
    h.run_steps(12);
    assert!(h.query_by_label_contains(reason).is_some(), "{label} explains itself: {reason}");
    h.hover_at(Pos2::new(5.0, 895.0));
    h.run_steps(12);
}

/// A greyed level button tells the move that is impossible from the one that is only refused.
#[test]
fn a_disabled_level_button_says_why() {
    let _gpu = crate::gpu();
    // The second and third lines lie in one marked sequence, so the first can't step over just one of them.
    let mut h =
        levels_harness("BT /F1 18 Tf 40 430 Td (Alpha) Tj ET /Span BMC BT /F1 12 Tf 40 300 Td (Beta) Tj ET BT /F1 12 Tf 40 150 Td (Gamma) Tj ET EMC");
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(!level_button(&h, "Bring to front").accesskit_node().is_disabled());
    assert_level_reason(&mut h, "Bring forward", "just one level");
    assert_level_reason(&mut h, "Send backward", "Already at the back");
}

#[test]
fn a_level_button_disabled_by_unsaved_typing_says_to_apply_or_cancel_it() {
    let _gpu = crate::gpu();
    let mut h = levels_harness("BT /F1 12 Tf 40 300 Td (Alpha) Tj ET BT /F1 12 Tf 40 150 Td (Beta) Tj ET");
    let p = at(&h, 55.0, 200.0);
    click(&mut h, p, Modifiers::NONE);
    h.state_mut().views[0].session.line_editor.as_mut().expect("the paragraph is open").text = "A draft still being edited".into();
    h.run_steps(3);
    assert_level_reason(&mut h, "Bring forward", "Apply or cancel the text edit first");
}

#[test]
fn the_level_buttons_are_always_shown_and_follow_any_selection() {
    let mut h = harness();
    for label in LEVEL_BUTTONS {
        assert!(level_button(&h, label).accesskit_node().is_disabled(), "{label} is shown but disabled with nothing selected");
    }
    // A paragraph opened for editing is a selection too: the buttons that can move it become
    // usable, while directions that would leave it at the bottom stay disabled.
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    assert!(h.state().views[0].session.line_editor.is_some());
    for label in ["Bring to front", "Bring forward"] {
        assert!(!level_button(&h, label).accesskit_node().is_disabled(), "{label} is enabled for the first-painted text block");
    }
    for label in ["Send backward", "Send to back"] {
        assert!(level_button(&h, label).accesskit_node().is_disabled(), "{label} is disabled for the first-painted text block");
    }
    h.key_press(Key::Escape);
    h.run_steps(3);
    // Esc leaves the text but selects the paragraph's box, as in Acrobat, so the same directions
    // stay usable on it; a second Esc clears that selection and they all go back to disabled.
    for label in ["Bring to front", "Bring forward"] {
        assert!(!level_button(&h, label).accesskit_node().is_disabled(), "{label} follows the selected paragraph");
    }
    for label in ["Send backward", "Send to back"] {
        assert!(level_button(&h, label).accesskit_node().is_disabled(), "{label} stays disabled for the first-painted paragraph");
    }
    h.key_press(Key::Escape);
    h.run_steps(3);
    for label in LEVEL_BUTTONS {
        assert!(level_button(&h, label).accesskit_node().is_disabled(), "{label} goes back to disabled");
    }
}

#[test]
fn pressing_a_level_button_keeps_the_selection_for_the_next_press() {
    let mut h = harness();
    let p = at(&h, 245.0, 410.0);
    click(&mut h, p, Modifiers::NONE);
    let before = h.state().views[0].session.line_editor.clone().expect("the paragraph is open");
    assert_eq!(h.state().views[0].session.line_editor.as_ref().unwrap().block, before.block);
    let generation = |h: &Harness<'static, PdfCraftApp>| {
        let app = h.state();
        app.session.get(app.views[0].id).unwrap().edit_generation()
    };
    for _ in 0..2 {
        let pressed_at = generation(&h);
        level_button(&h, "Send backward").click();
        h.run_steps(4);
        let editor = h.state().views[0].session.line_editor.as_ref().expect("the paragraph stays selected");
        assert_eq!(editor.text, before.text);
        assert_eq!(generation(&h), pressed_at + 1, "the paragraph moved");
        assert!(h.state().session.get(h.state().views[0].id).unwrap().can_undo() == Some("Send backward"));
    }
    // The group path keeps every selected object too, through a move that changes the order.
    h.key_press(Key::Escape);
    h.run_steps(3);
    marquee(&mut h);
    let selected = |h: &Harness<'static, PdfCraftApp>| {
        let targets = h.state().views[0].session.selected_object_targets();
        let inventory = objects(h);
        let mut chosen: Vec<_> = targets
            .iter()
            .map(|t| {
                let o = inventory.iter().find(|o| o.target == *t).expect("a selected object is in the inventory");
                (o.target.kind, o.content_type, o.text.clone(), o.rect)
            })
            .collect();
        chosen.sort_by_key(|(kind, ..)| *kind);
        chosen
    };
    let before_group = selected(&h);
    assert_eq!(before_group.len(), 3);
    let pressed_at = generation(&h);
    level_button(&h, "Send backward").click();
    h.run_steps(4);
    assert_eq!(generation(&h), pressed_at + 1, "the group moved");
    h.get_by_label("3 objects selected");
    assert_eq!(selected(&h), before_group, "the same objects stay selected");
}

/// Two pictures drawn in one box, so nothing in the inventory tells them apart but their place in
/// the paint order.
fn twin_pictures() -> Vec<u8> {
    let stream = |body: &str, dict: &str| format!("<< {dict} /Length {} >>\nstream\n{body}\nendstream", body.len());
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Contents 4 0 R /Resources << /XObject << /Figure 5 0 R >> >> >>".into(),
        stream("q 1 0 0 1 40 340 cm /Figure Do Q q 1 0 0 1 40 340 cm /Figure Do Q", ""),
        stream("1 0.2 0.1 rg 0 0 60 30 re f", "/Type /XObject /Subtype /Form /BBox [0 0 60 30]"),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    out
}

/// One of two pictures that look alike, picked with Shift-click, stays the selected object when a
/// level button moves it: the engine says which picture it became, where the picture's look can't.
#[test]
fn a_level_button_keeps_one_of_two_look_alike_pictures_selected() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = clipboard_app(&cc.egui_ctx, &Copies::default());
        app.session = pdfcraft_engine::Session::new().with_clock(|| 1_700_000_000);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "twins.pdf", None, twin_pictures()).unwrap();
        app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
        assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
        app
    });
    crate::support::settle(&mut h);
    let before = objects(&h);
    assert_eq!(before.len(), 2);
    assert_eq!(before[0].rect, before[1].rect, "the pictures look alike");
    let p = at(&h, 70.0, 145.0);
    click(&mut h, p, Modifiers::SHIFT);
    h.get_by_label("1 object selected");
    let picked = |h: &Harness<'static, PdfCraftApp>| h.state().views[0].session.selected_object_targets();
    let image = |index| pdfcraft_engine::ObjectTarget { kind: pdfcraft_engine::ObjectKind::Image, index };
    assert_eq!(picked(&h), [image(1)], "the front picture is the one picked");
    level_button(&h, "Send backward").click();
    h.run_steps(4);
    assert!(h.state().session.get(h.state().views[0].id).unwrap().can_undo() == Some("Send backward"), "the picture moved");
    h.get_by_label("1 object selected");
    assert_eq!(picked(&h), [image(0)], "the picked picture went to the back, and stays picked");
    level_button(&h, "Bring forward").click();
    h.run_steps(4);
    h.get_by_label("1 object selected");
    assert_eq!(picked(&h), [image(1)], "the picked picture came back to the front, and stays picked");
}

/// A press with Shift while a paragraph with changes is open is held until the button is up: it
/// says why, the paragraph keeps its text, and nothing under the press is moved or selected, not
/// even once the press turns into a drag.
#[test]
fn a_shift_click_with_a_changed_paragraph_open_shows_the_notice_and_moves_nothing() {
    let mut h = harness();
    let before = objects(&h);
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    h.state_mut().views[0].session.line_editor.as_mut().unwrap().text = "A draft still being edited".into();
    let (a, b) = (at(&h, 60.0, 145.0), at(&h, 120.0, 200.0));
    h.hover_at(a);
    h.run_steps(2);
    h.event_modifiers(
        egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::SHIFT },
        Modifiers::SHIFT,
    );
    h.run_steps(2);
    let notice = "Finish or discard the text being edited before selecting several objects.";
    assert!(crate::support::shown_notice(&h).is_some_and(|t| t.contains(notice)), "the notice says why");
    for k in 1..=3 {
        h.hover_at(a + (b - a) * (k as f32 / 3.0));
        h.run_steps(2);
    }
    h.drop_at(b);
    h.run_steps(4);
    assert_eq!(h.state().views[0].session.line_editor.as_ref().map(|e| e.text.as_str()), Some("A draft still being edited"));
    assert_eq!(objects(&h), before, "nothing moved");
    assert!(h.state().views[0].session.image_selection.is_none() && h.state().views[0].session.content.selected.is_none(), "nothing selected");
    assert!(
        h.query_all_by_label_contains("object selected").next().is_none() && h.query_all_by_label_contains("objects selected").next().is_none(),
        "no objects selected"
    );
}

/// A press beside a picture, within the reach the objects selected together are found in but
/// outside the picture itself, is nobody's: it starts an area selection. It used to start nothing.
#[test]
fn a_press_just_outside_a_picture_starts_an_area_selection() {
    let mut h = harness();
    // The figure is x 40..100, y 130..160 from the page's top; the added note x 130..230, y 130..144.
    let (a, b) = (at(&h, 38.5, 140.0), at(&h, 235.0, 175.0));
    h.hover_at(a);
    h.run_steps(2);
    h.drag_at(a);
    h.run_steps(2);
    h.hover_at(b);
    h.run_steps(2);
    h.drop_at(b);
    h.run_steps(4);
    h.get_by_label("2 objects selected");
}

/// A double-click on one of the objects selected together leaves the group and reaches that one:
/// added text opens for typing.
#[test]
fn a_double_click_on_a_grouped_object_reaches_it() {
    let mut h = harness_copying_step(false, false, 0.05).0;
    marquee(&mut h);
    // The added note is x 130..230, y 130..144 from the page's top.
    let note = at(&h, 180.0, 137.0);
    crate::support::input::double_click(&mut h, note);
    h.run_steps(2);
    assert!(h.state().views[0].session.content.draft.as_ref().is_some_and(|d| d.index == Some(0)), "the added note opens for typing");
}

/// A double-click on a paragraph selected with others opens the one its press was on, though the
/// button came up just off it.
#[test]
fn a_double_click_on_a_grouped_paragraph_released_just_off_it_opens_it() {
    let mut h = harness_copying_step(false, false, 0.05).0;
    marquee(&mut h);
    let (inside, outside) = {
        let app = h.state();
        let view = &app.views[0];
        let xf = view.page_xform(0).unwrap();
        let doc = app.session.get(view.id).unwrap();
        let block = doc.text_blocks(0).into_iter().find(|b| b.text.contains("Group headline")).expect("the headline");
        let frame = xf.user_rect(&doc.info, 0, block.rect.map(|v| v as f32));
        // Stay within click slop while releasing outside the paragraph.
        (egui::pos2(frame.center().x, frame.top() + 1.0), egui::pos2(frame.center().x, frame.top() - 1.0))
    };
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.hover_at(inside);
    h.run_steps(1);
    crate::support::input::one_frame(&mut h, [button(inside, true), button(inside, false)]);
    crate::support::input::one_frame(&mut h, [button(inside, true), egui::Event::PointerMoved(outside), button(outside, false)]);
    h.run_steps(2);
    assert!(h.state().views[0].session.line_editor.is_some(), "the paragraph pressed is open for typing");
}

/// A press counts its own modifiers, whatever the frame's are: Shift in the press event adds to the
/// selection, though the frame's modifiers show none.
#[test]
fn a_press_counts_the_modifiers_of_its_own_event() {
    let mut h = harness();
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    assert!(h.state().views[0].session.line_editor.is_some());
    let p = at(&h, 60.0, 145.0);
    let button = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT };
    h.hover_at(p);
    h.run_steps(2);
    crate::support::input::one_frame(&mut h, [button(true), button(false)]);
    h.run_steps(4);
    h.get_by_label("2 objects selected");
}

/// A double-click on a paragraph selected with others opens it for typing (the user's ruling).
#[test]
fn a_double_click_on_a_grouped_paragraph_opens_it() {
    let mut h = harness_copying_step(false, false, 0.05).0;
    marquee(&mut h);
    // "Group headline" is at x 40, its baseline y 430 of 500.
    let headline = at(&h, 80.0, 65.0);
    crate::support::input::double_click(&mut h, headline);
    h.run_steps(2);
    assert!(h.state().views[0].session.line_editor.is_some(), "the paragraph is open for typing");
}

fn texts(h: &Harness<'static, PdfCraftApp>, view: usize) -> Vec<String> {
    let app = h.state();
    app.session.get(app.views[view].id).unwrap().editable_objects(0).unwrap().into_iter().filter_map(|o| o.text).collect()
}

fn can_undo(h: &Harness<'static, PdfCraftApp>, view: usize) -> Option<String> {
    let app = h.state();
    app.session.get(app.views[view].id).unwrap().can_undo().map(str::to_string)
}

fn keys(h: &mut Harness<'static, PdfCraftApp>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(4);
}

/// The paste chord: the platform answers the request with the text of the latest copy.
fn paste(h: &mut Harness<'static, PdfCraftApp>, copies: &Copies) {
    h.event(egui::Event::Paste(copied_text(copies).unwrap_or_default()));
    h.run_steps(4);
}

/// âŒ˜A in Edit a PDF selects every object on the page, as Acrobat does: paragraphs, artwork and
/// added content. The arrow keys then move them all and Delete removes them all, each as one step.
#[test]
fn command_a_selects_every_object_on_the_page_to_move_and_delete_together() {
    let mut h = harness();
    let before = objects(&h);
    assert_eq!(before.len(), 4);
    keys(&mut h, Modifiers::COMMAND, Key::A);
    h.get_by_label("4 objects selected");
    assert!(h.state().views[0].selected_text().is_none_or(|t| t.is_empty()), "objects, not the page's text");
    keys(&mut h, Modifiers::SHIFT, Key::ArrowRight);
    assert_eq!(can_undo(&h, 0).as_deref(), Some("Move objects"));
    for (old, new) in before.iter().zip(objects(&h)) {
        assert!((new.rect[0] - old.rect[0] - 10.0).abs() < 0.01, "{old:?} -> {new:?}");
    }
    h.get_by_label("4 objects selected");
    keys(&mut h, Modifiers::NONE, Key::Delete);
    assert!(objects(&h).is_empty(), "{:?}", objects(&h));
    assert_eq!(can_undo(&h, 0).as_deref(), Some("Delete content"));
    keys(&mut h, Modifiers::COMMAND, Key::Z);
    assert_eq!(objects(&h).len(), 4, "one undo brings every object back");
}

/// In a paragraph open for typing, âŒ˜A selects its text, as before.
#[test]
fn command_a_in_an_open_paragraph_selects_its_text_not_the_objects() {
    let mut h = harness();
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    assert!(h.state().views[0].session.line_editor.is_some());
    keys(&mut h, Modifiers::COMMAND, Key::A);
    assert!(h.query_all_by_label_contains("objects selected").next().is_none());
    assert!(h.state().views[0].session.line_editor.is_some(), "the paragraph stays open");
}

/// âŒ˜C, âŒ˜X and âŒ˜V take the objects selected together: a paste onto their own page lands 18 pt down
/// and right, selected; a paste into another document draws them there; a cut is one step.
#[test]
fn objects_copy_cut_and_paste_with_the_keys_on_the_page_and_into_another_document() {
    let (mut h, copies) = harness_copying(false, false);
    let unchanged = can_undo(&h, 0);
    keys(&mut h, Modifiers::COMMAND, Key::A);
    keys(&mut h, Modifiers::COMMAND, Key::C);
    assert_eq!(can_undo(&h, 0), unchanged, "a copy changes nothing");
    assert!(h.state().object_clipboard.is_some());
    paste(&mut h, &copies);
    assert_eq!(can_undo(&h, 0).as_deref(), Some("Paste"));
    let pasted = texts(&h, 0);
    for text in ["Group headline", "Keep here", "Added note"] {
        assert_eq!(pasted.iter().filter(|t| t.contains(text)).count(), 2, "{text}: {pasted:?}");
    }
    assert!(h.query_all_by_label_contains("objects selected").next().is_some(), "the pasted objects are selected");
    let moved = objects(&h).into_iter().filter(|o| o.text.as_deref() == Some("Keep here")).map(|o| o.rect).collect::<Vec<_>>();
    assert!((moved[1][0] - moved[0][0] - 18.0).abs() < 0.01 && (moved[0][1] - moved[1][1] - 18.0).abs() < 0.01, "{moved:?}");

    // Into another open document, where it was: exactly over its own copy of the same page.
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "other.pdf", None, fixture(false)).unwrap();
    h.run_steps(4);
    let other = h.state().active.unwrap();
    assert_eq!(other, 1);
    h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::EditText;
    h.run_steps(2);
    paste(&mut h, &copies);
    assert_eq!(can_undo(&h, other).as_deref(), Some("Paste"));
    let there = texts(&h, other);
    assert!(["Group headline", "Keep here", "Added note"].iter().all(|t| there.iter().any(|x| x.contains(t))), "{there:?}");

    // Cut: copied, then deleted in one step; a paste brings it back.
    keys(&mut h, Modifiers::COMMAND, Key::A);
    keys(&mut h, Modifiers::COMMAND, Key::X);
    assert!(texts(&h, other).is_empty(), "{:?}", texts(&h, other));
    assert_eq!(can_undo(&h, other).as_deref(), Some("Delete content"));
    paste(&mut h, &copies);
    assert!(texts(&h, other).iter().any(|t| t.contains("Added note")));
}

/// What another application (or another copy) put on the clipboard since wins ⌘V: the objects
/// paste only while it still holds the text their copy put there.
#[test]
fn a_newer_copy_elsewhere_wins_over_the_copied_objects() {
    let (mut h, copies) = harness_copying(false, false);
    keys(&mut h, Modifiers::COMMAND, Key::A);
    keys(&mut h, Modifiers::COMMAND, Key::C);
    let plain = h.state().object_clipboard.as_ref().unwrap().clip().text();
    assert!(plain.contains("Group headline") && plain.contains("Added note"), "{plain}");
    let copied = copied_text(&copies).expect("the app wrote its clipboard text");
    assert_eq!(copied, plain, "an event-backed clipboard holds plain text: no transfer marker");
    let before = can_undo(&h, 0);
    h.event(egui::Event::Paste("a word copied in another application".into()));
    h.run_steps(4);
    assert_eq!(can_undo(&h, 0), before, "the newer text is not the objects");
    h.event(egui::Event::Paste(copied));
    h.run_steps(4);
    assert_eq!(can_undo(&h, 0).as_deref(), Some("Paste"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(can_undo(&h, 0), before);
    h.event(egui::Event::Paste(plain.replace('\n', "\r\n")));
    h.run_steps(4);
    assert_eq!(can_undo(&h, 0).as_deref(), Some("Paste"), "an event-backed clipboard matches the same normalized text");
}

/// A picture the platform answers a native Edit ▸ Paste with lands on the page, as a text answer
/// does, the context menu that was open closed by Edit ▸ Paste: here a picture copied since the
/// objects were.
#[test]
fn a_picture_for_a_native_edit_paste_with_a_context_menu_open_lands_on_the_page() {
    let (mut h, _copies) = harness_copying(false, false);
    keys(&mut h, Modifiers::COMMAND, Key::A);
    keys(&mut h, Modifiers::COMMAND, Key::C);
    assert!(h.state().object_clipboard.is_some(), "the objects are copied, so Edit ▸ Paste is on");
    let p = at(&h, 55.0, 70.0);
    h.hover_at(p);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.query_by_role(egui::accesskit::Role::Menu).is_some(), "the context menu is open");
    let before = can_undo(&h, 0);
    crate::support::fire_menu(&mut h, "edit.paste");
    assert!(crate::support::asked_for_the_clipboard(&h), "Edit ▸ Paste asked the platform for the clipboard");
    h.run_steps(2);
    assert!(h.query_by_role(egui::accesskit::Role::Menu).is_none(), "Edit ▸ Paste closed the context menu");
    h.event(egui::Event::PasteImage(std::sync::Arc::new(egui::ColorImage::filled([30, 20], egui::Color32::GRAY))));
    h.run_steps(3);
    assert_ne!(can_undo(&h, 0), before, "the picture was dropped");
    assert_eq!(can_undo(&h, 0).as_deref(), Some("Add image"), "the picture landed on the page");
}

/// The widest closed outline round `r` in the last frame, and its colour.
fn box_round(h: &Harness<'static, PdfCraftApp>, r: egui::Rect) -> Option<(f32, egui::epaint::ColorMode)> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Path(path) if path.closed && path.stroke.width > 0.0 => {
                let b = egui::Rect::from_points(&path.points);
                ((b.min - r.min).length() < 3.0 && (b.max - r.max).length() < 3.0).then(|| (path.stroke.width, path.stroke.color.clone()))
            }
            _ => None,
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
}

/// A selected object's box is heavier than, and coloured unlike, the box of one that is not selected: for
/// one paragraph held by its frame here, and for several objects below.
#[test]
fn a_selected_object_is_boxed_unlike_the_others() {
    let _gpu = crate::gpu();
    let mut h = harness();
    let screen = |h: &Harness<'static, PdfCraftApp>, text: &str| {
        let r = objects(h).into_iter().find(|o| o.text.as_deref() == Some(text)).expect("listed").rect;
        let page = h.state().views[0].page_screen_rect(0).unwrap();
        let k = page.width() / 400.0;
        let p = |x: f64, y: f64| page.min + egui::vec2(x as f32 * k, (500.0 - y as f32) * k);
        egui::Rect::from_two_pos(p(r[0], r[1]), p(r[2], r[3]))
    };
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    h.key_press(Key::Escape);
    h.run_steps(3);
    h.get_by_label("1 object selected");
    h.hover_at(at(&h, 390.0, 490.0));
    h.run_steps(2);
    let picked = box_round(&h, screen(&h, "Group headline")).expect("the selected paragraph is boxed");
    let idle = box_round(&h, screen(&h, "Keep here")).expect("an unselected paragraph is boxed");
    assert!(picked.0 > idle.0 * 1.5, "{picked:?} {idle:?}");
    assert_ne!(picked.1, idle.1);
}

#[test]
fn several_selected_objects_each_get_the_selected_box() {
    let _gpu = crate::gpu();
    let mut h = harness();
    marquee(&mut h);
    h.hover_at(at(&h, 390.0, 490.0));
    h.run_steps(2);
    let app = h.state();
    let page = app.views[0].page_screen_rect(0).unwrap();
    let k = page.width() / 400.0;
    let screen = |r: [f64; 4]| {
        let p = |x: f64, y: f64| page.min + egui::vec2(x as f32 * k, (500.0 - y as f32) * k);
        egui::Rect::from_two_pos(p(r[0], r[1]), p(r[2], r[3]))
    };
    let (mut selected, mut idle) = (Vec::new(), Vec::new());
    for object in objects(&h) {
        let Some(found) = box_round(&h, screen(object.rect)) else { continue };
        let inside = screen(object.rect).intersects(egui::Rect::from_two_pos(at(&h, 25.0, 45.0), at(&h, 235.0, 175.0)));
        if inside { &mut selected } else { &mut idle }.push(found);
    }
    assert_eq!(selected.len(), 3, "{selected:?}");
    let widest_idle = idle.iter().map(|b| b.0).fold(0.0, f32::max);
    assert!(!idle.is_empty() && selected.iter().all(|b| b.0 > widest_idle * 1.5), "{selected:?} {idle:?}");
}

/// A 400 x 500 page with a 4 x 2 pixel picture 200 by 100 at the top and another below it, under
/// Edit text.
fn pictures_harness(content: &str) -> Harness<'static, PdfCraftApp> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Contents 4 0 R /Resources << /XObject << /Im0 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /XObject /Subtype /Image /Width 4 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length 17 >>\nstream\n3060903060903060>\nendstream"
            .to_string(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    for (i, object) in objects.iter().enumerate() {
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    pdf.extend_from_slice(b"trailer\n<< /Size 6 /Root 1 0 R >>\n%%EOF\n");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(0.25).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::new(&cc.egui_ctx);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "pictures.pdf", None, pdf.clone()).unwrap();
        app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
        assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
        app
    });
    crate::support::settle(&mut h);
    h
}

/// The width and height of each picture's sides, in page points.
fn picture_sides(h: &Harness<'static, PdfCraftApp>) -> Vec<(f64, f64)> {
    let app = h.state();
    let images = app.session.get(app.views[0].id).unwrap().page_images(0);
    images.iter().map(|i| (i.matrix[0].hypot(i.matrix[1]), i.matrix[2].hypot(i.matrix[3]))).collect()
}

fn right_click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2) {
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(6);
}

/// A corner keeps a picture's proportions, a side stretches its one axis, and the menu brings the
/// pixels' proportions back as one undo step.
#[test]
fn a_side_handle_stretches_a_picture_and_the_menu_restores_it() {
    let _gpu = crate::gpu();
    let mut h = pictures_harness("q 200 0 0 100 100 300 cm /Im0 Do Q");
    let p = at(&h, 200.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    let (a, b) = (at(&h, 300.0, 150.0), at(&h, 340.0, 150.0));
    drag(&mut h, a, b);
    let (width, height) = picture_sides(&h)[0];
    assert!(width > 225.0 && (height - 100.0).abs() < 0.5, "the right side stretches the width alone: {width} by {height}");
    let (a, b) = (at(&h, 340.0, 200.0), at(&h, 372.0, 215.0));
    drag(&mut h, a, b);
    let (wider, taller) = picture_sides(&h)[0];
    assert!(taller > height + 5.0 && (wider / taller - width / height).abs() < 0.01, "a corner keeps the ratio: {wider} by {taller}");
    let p = at(&h, 200.0, 150.0);
    right_click(&mut h, p);
    h.get_by_label("Restore original proportions").click();
    h.run_steps(6);
    let (restored_width, restored_height) = picture_sides(&h)[0];
    assert!((restored_width / restored_height - 2.0).abs() < 1e-6 && (restored_width - wider).abs() < 1e-6, "{restored_width} {restored_height}");
    assert!(h.execute("edit.undo"));
    h.run_steps(4);
    let (w, hgt) = picture_sides(&h)[0];
    assert!((w - wider).abs() < 1e-6 && (hgt - taller).abs() < 1e-6, "one undo step: {w} {hgt}");
}

/// A side is grabbed anywhere along it, not only at the handle in its middle.
#[test]
fn a_side_grabbed_off_its_middle_stretches_one_axis() {
    let _gpu = crate::gpu();
    let mut h = pictures_harness("q 200 0 0 100 100 300 cm /Im0 Do Q");
    let p = at(&h, 200.0, 150.0);
    click(&mut h, p, Modifiers::NONE);
    let (a, b) = (at(&h, 150.0, 200.0), at(&h, 150.0, 230.0));
    drag(&mut h, a, b);
    let (width, height) = picture_sides(&h)[0];
    assert!((width - 200.0).abs() < 0.5 && height > 115.0, "the bottom side stretches the height alone: {width} by {height}");
}

/// With several pictures selected the menu restores each of them in one step.
#[test]
fn restoring_proportions_applies_to_every_selected_picture() {
    let _gpu = crate::gpu();
    let mut h = pictures_harness("q 300 0 0 100 50 350 cm /Im0 Do Q q 100 0 0 150 50 100 cm /Im0 Do Q");
    let (a, b) = (at(&h, 20.0, 20.0), at(&h, 380.0, 450.0));
    drag(&mut h, a, b);
    h.get_by_label("2 objects selected");
    let p = at(&h, 200.0, 100.0);
    right_click(&mut h, p);
    h.get_by_label("Restore original proportions").click();
    h.run_steps(6);
    for (width, height) in picture_sides(&h) {
        assert!((width / height - 2.0).abs() < 1e-6, "{width} by {height}");
    }
    assert!(h.execute("edit.undo"));
    h.run_steps(4);
    assert!(picture_sides(&h).iter().all(|(w, h)| (w / h - 2.0).abs() > 0.1), "one undo step brings both stretches back");
}

#[test]
fn the_context_menu_copies_the_objects_selected_together() {
    let (mut h, _copies) = harness_copying(false, false);
    keys(&mut h, Modifiers::COMMAND, Key::A);
    let p = at(&h, 55.0, 70.0);
    h.hover_at(p);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(h.state().object_clipboard.is_none());
    h.get_by_label("Copy").click();
    h.run_steps(4);
    assert!(h.state().object_clipboard.is_some(), "the selected objects are copied");
}

/// Replace Pages keeps the page object and rewrites its content, so a paragraph editor left open
/// on it, unchanged, is closed: a restack would otherwise move whatever paragraph now has its
/// number on the new content.
#[test]
fn replacing_a_page_closes_an_unchanged_paragraph_editor_on_it() {
    let mut h = harness();
    let p = at(&h, 55.0, 70.0);
    click(&mut h, p, Modifiers::NONE);
    assert!(h.state().views[0].session.line_editor.is_some(), "the paragraph is open for typing");
    let ctx_h = h.ctx.clone();
    let replace = Edit::ReplacePages { pages: vec![0], name: "other.pdf".into(), bytes: std::sync::Arc::new(fixture(true)), src_pages: vec![0] };
    assert!(h.state_mut().apply_edit(&ctx_h, replace));
    h.run_steps(3);
    assert!(h.state().views[0].session.line_editor.is_none(), "the editor named a paragraph of the old content");
}

/// A selected vector graphic has the level buttons too, and keeps its selection across a press.
#[test]
fn the_level_buttons_move_a_selected_vector_graphic() {
    let _gpu = crate::gpu();
    let mut h = levels_harness("q 1 0 0 rg 100 200 90 90 re f Q q 0 1 0 rg 140 240 90 90 re f Q q 0 0 1 rg 180 280 90 90 re f Q");
    // Only the middle square covers (150, 260) in user space: view (150, 240).
    let p = at(&h, 150.0, 190.0);
    click(&mut h, p, Modifiers::NONE);
    let order = |h: &Harness<'static, PdfCraftApp>| objects(h).iter().map(|o| o.rect[0] as i32).collect::<Vec<_>>();
    for (label, expected) in [
        ("Bring forward", [100, 180, 140]),
        ("Send backward", [100, 140, 180]),
        ("Bring to front", [100, 180, 140]),
        ("Send to back", [140, 100, 180]),
    ] {
        assert!(!level_button(&h, label).accesskit_node().is_disabled(), "{label} is enabled");
        level_button(&h, label).click();
        h.run_steps(6);
        assert_eq!(order(&h), expected, "{label}");
    }
}
