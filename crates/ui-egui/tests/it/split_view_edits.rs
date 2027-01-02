//! Split view: typing in a field of one pane goes into the document when the next click goes to
//! the other pane, even when that click changes the document too.

use egui::{Key, Modifiers, Pos2};
use std::sync::Arc;

use craft::host::{Host, InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::panes::Place;

use crate::support::AppHarness as _;

fn harness() -> Harness<'static, PdfCraftApp> {
    harness_over(crate::support::host_with(Arc::new(InlineJobs), Arc::new(ScriptedFiles::new())))
}

/// [`harness`] on `host`: its jobs run at once, and its file service answers the pickers.
fn harness_over(host: Arc<Host>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(host);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
            app.set_option(&egui::Context::default(), "left", "closed").unwrap();
            // The whole 300×400 pt page in either pane.
            app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
            app
        }
    });
    h.run_steps(4);
    h
}

/// The centre of field `name`'s first widget in tab `view`, once that tab has drawn its page.
fn field_center(h: &Harness<'static, PdfCraftApp>, view: usize, name: &str) -> Option<Pos2> {
    let s = h.state();
    let doc = s.session.get(s.views[view].id)?;
    let f = doc.form.iter().find(|f| f.name == name)?;
    pdfcraft_ui_egui::forms_ui::field_screen_rect(&s.views[view], &doc.info, f, 0).map(|r| r.center())
}

fn value(h: &Harness<'static, PdfCraftApp>, name: &str) -> Vec<String> {
    let s = h.state();
    s.session.get(s.views[0].id).unwrap().form.iter().find(|f| f.name == name).unwrap().value.clone()
}

/// A press and release at `p`.
fn click(h: &mut Harness<'static, PdfCraftApp>, p: Pos2) {
    h.hover_at(p);
    h.run_steps(1);
    h.drag_at(p);
    h.run_steps(1);
    h.drop_at(p);
    h.run_steps(3);
}

/// Typing in the second pane's field, then clicking a check box in the first pane: the click
/// makes the first pane active before the second is drawn, and the field commits as it loses the
/// focus, so its edit is queued on the tab that is no longer active. It used to wait there until
/// the check box's edit made that tab start afresh next frame, and the typing was gone.
#[test]
fn typing_in_one_pane_survives_an_edit_in_the_other() {
    let mut h = harness();
    // ⌘\ splits the document: a second view of it in the second pane, the active one.
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    let (first, second) = (0, 1);
    assert_eq!(h.state().views.iter().map(|v| v.place()).collect::<Vec<_>>(), [Place::Main, Place::Second]);
    assert_eq!(h.state().views[first].id, h.state().views[second].id, "one document");
    for _ in 0..100 {
        if field_center(&h, first, "agree").is_some() && field_center(&h, second, "name").is_some() {
            break;
        }
        h.run_steps(1);
    }
    let name = field_center(&h, second, "name").expect("the second pane shows the field");
    let agree = field_center(&h, first, "agree").expect("the first pane shows the check box");
    assert!(h.state().views[second].viewport_rect().contains(name), "{name:?}");
    assert!(h.state().views[first].viewport_rect().contains(agree), "{agree:?}");

    click(&mut h, name);
    assert_eq!(h.state().active, Some(second));
    assert!(h.state().views[second].session.forms.focus.is_some(), "the editor opened");
    h.event(egui::Event::Text("Typed in the second pane".into()));
    h.run_steps(2);
    assert!(value(&h, "name").is_empty(), "not committed yet");

    click(&mut h, agree);
    h.run_steps(3);
    assert_eq!(h.state().active, Some(first), "the click made the first pane active");
    assert_eq!(value(&h, "agree"), ["Yes"], "the click's own edit");
    assert_eq!(value(&h, "name"), ["Typed in the second pane"], "the typing in the other pane went into the document");
    assert!(h.state().views[second].session.pending_edit.is_none(), "nothing left queued");
}

/// Save from the second pane, with the same document in both: what is typed there goes into the
/// file. It used to look for the typing in the document's first tab, the first pane's, find none,
/// and write the file without it.
#[test]
fn save_in_the_second_pane_keeps_its_typing() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-split-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("out.pdf");
    let files = Arc::new(ScriptedFiles::answering([Picked::Saved { path: out.clone(), file_type: None }]));
    let mut h = harness_over(crate::support::host_with(Arc::new(InlineJobs), files.clone()));
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    let second = 1;
    for _ in 0..100 {
        if field_center(&h, second, "name").is_some() {
            break;
        }
        h.run_steps(1);
    }
    let name = field_center(&h, second, "name").expect("the second pane shows the field");
    click(&mut h, name);
    h.event(egui::Event::Text("Typed in the second pane".into()));
    h.run_steps(2);

    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(4);
    assert_eq!(value(&h, "name"), ["Typed in the second pane"], "the save took the typing");
    assert_eq!(h.state().active, Some(second), "the pane worked in stays the active one");
    let s = h.state();
    assert!(!s.session.get(s.views[second].id).unwrap().dirty, "and wrote it");
    assert!(files.file(&out).is_some_and(|bytes| !bytes.is_empty()));
}

/// Text typed in a new text box in the second pane, with the same document in both, is still there
/// when the panes become one: ending split view, or moving the tab to the first pane, closes the
/// other view instead. It used to close the view that held the text, without a word.
#[test]
fn ending_split_view_keeps_the_text_typed_in_the_second_pane() {
    for end_split in [true, false] {
        let mut h = harness();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
        h.run_steps(4);
        let second = 1;
        assert_eq!(h.state().active, Some(second));
        assert!(h.execute("edit.text"));
        h.run_steps(4);
        let page = h.state().views[second].page_screen_rect(0).expect("the second pane shows the page");
        click(&mut h, page.lerp_inside(egui::vec2(0.13, 0.75)));
        h.event(egui::Event::Text("Typed in the second pane".into()));
        h.run_steps(2);
        let typed = |h: &Harness<'static, PdfCraftApp>, view: usize| h.state().views[view].session.content.draft.as_ref().map(|d| d.text.clone());
        assert_eq!(typed(&h, second).as_deref(), Some("Typed in the second pane"));

        if end_split {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
        } else {
            h.state_mut().move_tab_to(second, Place::Main);
        }
        h.run_steps(4);
        assert_eq!(h.state().views.iter().map(|v| v.place()).collect::<Vec<_>>(), [Place::Main], "one tab is left");

        // Save puts what is being typed into the document before it asks where to write.
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(4);
        let s = h.state();
        let added = s.session.get(s.views[0].id).unwrap().added();
        let kept = added.iter().any(|a| matches!(&a.content, pdfcraft_engine::AddedContent::Text(t) if t.text == "Typed in the second pane"));
        assert!(kept, "ending split view: {end_split}");
    }
}

/// The tab that is left takes the place of the one that closes: a document doesn't move to the end
/// of the strip because its second view is the one kept.
#[test]
fn the_view_kept_after_split_view_keeps_the_documents_place_in_the_strip() {
    let mut h = harness();
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "after.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.state_mut().active = Some(0);
    h.run_steps(4);
    let ids: Vec<_> = h.state().views.iter().map(|v| v.id).collect();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    let second = 2;
    assert_eq!((h.state().active, h.state().views[second].id), (Some(second), ids[0]));
    assert!(h.execute("edit.text"));
    h.run_steps(4);
    let page = h.state().views[second].page_screen_rect(0).expect("the second pane shows the page");
    click(&mut h, page.lerp_inside(egui::vec2(0.13, 0.75)));
    h.event(egui::Event::Text("Typed in the second pane".into()));
    h.run_steps(2);

    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    let s = h.state();
    assert_eq!(s.views.iter().map(|v| v.id).collect::<Vec<_>>(), ids, "the strip keeps its order");
    assert_eq!(s.active, Some(0), "the tab in use stays in use");
    assert_eq!(s.views[0].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Typed in the second pane"));
}
