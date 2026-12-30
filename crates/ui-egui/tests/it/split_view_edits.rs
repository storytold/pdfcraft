//! Split view: typing in a field of one pane goes into the document when the next click goes to
//! the other pane, even when that click changes the document too.

use egui::{Key, Modifiers, Pos2};
use std::sync::Arc;

use craft::host::{Host, InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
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

/// The texts added to tab `view`'s document.
fn added(h: &Harness<'static, PdfCraftApp>, view: usize) -> Vec<String> {
    let s = h.state();
    let doc = s.session.get(s.views[view].id).unwrap();
    let text = |a: &pdfcraft_engine::Added| match &a.content {
        pdfcraft_engine::AddedContent::Text(t) => Some(t.text.clone()),
        _ => None,
    };
    doc.added().iter().filter_map(text).collect()
}

/// Add text in tab `view`, the active one, with `text` typed in a new box.
fn type_in_new_box(h: &mut Harness<'static, PdfCraftApp>, view: usize, text: &str) {
    assert!(h.execute("edit.text"));
    h.run_steps(3);
    let page = h.state().views[view].page_screen_rect(0).expect("on screen");
    click(h, page.min + page.size() * egui::vec2(0.2, 0.8));
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
    let draft = h.state().views[view].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft.as_deref(), Some(text), "the box is open");
}

/// The same document in both panes: the box being typed in one is applied as the other is brought
/// forward, before an edit there starts the first one's view afresh.
#[test]
fn a_box_typed_in_one_pane_survives_an_edit_in_the_other() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    h.state_mut().activate_place(Place::Main);
    h.run_steps(2);
    type_in_new_box(&mut h, 0, "Live");
    h.state_mut().activate_place(Place::Second);
    h.run_steps(1);
    let ctx = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    h.run_steps(3);
    assert_eq!(h.state().active, Some(1));
    assert_eq!(added(&h, 0), ["Live"]);
}

/// One document in both panes, and another document's tab brought forward: the box stays open for the
/// way back, and is applied once the document's other view is brought forward.
#[test]
fn a_box_stays_open_until_its_documents_other_view_comes_forward() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    h.state_mut().activate_place(Place::Main);
    h.run_steps(2);
    type_in_new_box(&mut h, 0, "Live");
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "other.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.run_steps(3);
    let own = h.state().views[0].id;
    assert!(h.state().active_ids().is_some_and(|(_, id)| id != own), "another document is in use");
    assert!(h.state().views[0].session.content.draft.is_some(), "the box is open for the way back");
    h.state_mut().activate_place(Place::Second);
    h.run_steps(2);
    assert!(h.state().active_ids().is_some_and(|(i, id)| i != 0 && id == own), "its document's other view is in use");
    assert_eq!(added(&h, 0), ["Live"]);
}

/// Text that can't be applied (the PDF fonts have no shade block, the UI font does) brings its pane back, with the box
/// open to correct, so nothing is changed through the other view meanwhile. Once it can be applied, the other pane stays.
#[test]
fn text_that_cant_be_applied_brings_its_pane_back() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    h.state_mut().activate_place(Place::Main);
    h.run_steps(2);
    type_in_new_box(&mut h, 0, "Live \u{2593}");
    h.state_mut().activate_place(Place::Second);
    h.run_steps(3);
    assert_eq!(h.state().active, Some(0), "back to the box");
    let notice = crate::support::shown_notice(&h);
    assert!(notice.as_deref().is_some_and(|n| n.contains("U+2593")), "told why: {notice:?}");
    assert!(added(&h, 0).is_empty(), "nothing was applied");
    let draft = h.state_mut().views[0].session.content.draft.as_mut().expect("the box is open");
    assert_eq!(draft.text, "Live \u{2593}");
    draft.text = "Live".into();
    h.run_steps(2);
    h.state_mut().activate_place(Place::Second);
    h.run_steps(3);
    assert_eq!(h.state().active, Some(1));
    assert_eq!(added(&h, 0), ["Live"]);
}

/// A change the other view queued as it was brought forward doesn't go in under text that can't be applied.
#[test]
fn a_change_queued_with_a_refused_switch_is_dropped() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    h.state_mut().activate_place(Place::Main);
    h.run_steps(2);
    type_in_new_box(&mut h, 0, "Live \u{2593}");
    let pages = |h: &Harness<'static, PdfCraftApp>| h.state().session.get(h.state().views[0].id).unwrap().info.pages.len();
    let before = pages(&h);
    h.state_mut().activate_place(Place::Second);
    h.state_mut().views[1].session.pending_edit = Some(pdfcraft_engine::Edit::InsertBlankPage { at: 0, width: 300.0, height: 400.0 });
    h.run_steps(3);
    assert_eq!(h.state().active, Some(0), "back to the box");
    assert_eq!(pages(&h), before, "its page is still where it was");
}

/// Save queued by a refused pane switch is cancelled, not deferred until that pane is visited again.
#[test]
fn a_save_queued_with_a_refused_switch_never_runs_on_return() {
    for correct in [false, true] {
        let files = Arc::new(ScriptedFiles::held());
        let mut h = harness_over(crate::support::host_with(Arc::new(InlineJobs), files.clone()));
        let ctx = h.ctx.clone();
        assert!(h.state_mut().apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
        h.run_steps(4);
        h.state_mut().activate_place(Place::Main);
        h.run_steps(2);
        type_in_new_box(&mut h, 0, "Live \u{2593}");
        h.state_mut().activate_place(Place::Second);
        h.state_mut().views[1].pending_action = Some(pdfcraft_ui_egui::canvas::ViewAction::Save);
        h.run_steps(3);
        assert_eq!(h.state().active, Some(0), "the refused text brings its own pane back");
        assert!(files.requests().is_empty(), "Save does not run during the refusal");
        if correct {
            h.state_mut().views[0].session.content.draft.as_mut().expect("the refused draft stays open").text = "Live".into();
        } else {
            h.state_mut().views[0].session.content.draft = None;
        }
        h.run_steps(2);
        h.state_mut().activate_place(Place::Second);
        h.run_steps(4);
        assert_eq!(h.state().active, Some(1), "the pane switch now succeeds");
        assert!(files.requests().is_empty(), "returning to the pane must not revive the refused Save (corrected: {correct})");
        assert!(h.state().views[1].pending_action.is_none(), "the refused action is gone");
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(4);
        assert!(!files.requests().is_empty(), "a new explicit Save still opens its picker");
    }
}

/// Using the other view's format bar applies the text being retyped here first. The bar showed the text as it was before
/// that, so its change is dropped rather than written over what was typed.
#[test]
fn a_bar_of_the_other_view_never_writes_back_the_text_from_before_typing() {
    let mut h = harness();
    h.key_press_modifiers(Modifiers::COMMAND, Key::Backslash);
    h.run_steps(4);
    h.state_mut().activate_place(Place::Main);
    h.run_steps(2);
    type_in_new_box(&mut h, 0, "Live");
    h.get_by_label("Done adding text").click();
    h.run_steps(4);
    assert_eq!(added(&h, 0), ["Live"]);
    h.state_mut().views[1].session.content.selected = Some((0, 0));
    h.run_steps(3);
    h.set_option("quick", "select").unwrap();
    h.run_steps(3);
    let page = h.state().views[0].page_screen_rect(0).expect("on screen");
    crate::support::input::double_click(&mut h, page.min + page.size() * egui::vec2(0.2, 0.8) + egui::vec2(8.0, 6.0));
    h.event(egui::Event::Text(" typed".into()));
    h.run_steps(2);
    let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert!(draft.as_ref().is_some_and(|d| d != "Live"), "retyping: {draft:?}");
    let bold = h.get_all_by_label("Bold").max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
    bold.expect("the second pane's bar").click();
    h.run_steps(4);
    assert_eq!(added(&h, 0), [draft.unwrap()], "what was typed is kept");
}
