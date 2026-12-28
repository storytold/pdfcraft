//! The Print dialog's printer's marks section: what it prints, when it is off and what it keeps.

use crate::print::{harness, harness_restarted};
use pdfcraft_ui_egui::PrintHandling;
use serde_json::json;

/// The bytes Save as PDF wrote for the form, with marks on or off and `kinds` ticked (all when `None`).
fn saved_with(marks: bool, kinds: Option<&[&str]>) -> Vec<u8> {
    let mut h = harness();
    h.open();
    h.settle();
    h.pick(None);
    if marks {
        h.set("marks", json!(true));
    }
    if let Some(kinds) = kinds {
        for key in ["mark_trim", "mark_bleed", "mark_registration", "mark_color_bars", "mark_page_info"] {
            h.set(key, json!(kinds.contains(&key)));
        }
    }
    h.ok();
    h.settle();
    h.saved_bytes(0)
}

fn saved_bytes(marks: bool) -> Vec<u8> {
    saved_with(marks, None)
}

#[test]
fn marks_ticked_in_the_dialog_are_printed() {
    let (plain, marked) = (saved_bytes(false), saved_bytes(true));
    assert!(marked.len() > plain.len(), "the marked print carries the marks ({} vs {})", marked.len(), plain.len());
    let some = saved_with(true, Some(&["mark_trim"]));
    assert!(
        some.len() > plain.len() && some.len() < marked.len(),
        "only the ticked kinds print ({} / {} / {})",
        plain.len(),
        some.len(),
        marked.len()
    );
    let none = saved_with(true, Some(&[]));
    assert_eq!(none.len(), plain.len(), "no kind ticked prints no marks");
}

#[test]
fn marks_with_print_as_image_are_off_with_a_reason_and_do_not_print() {
    let mut h = harness();
    h.open();
    h.settle();
    h.set("marks", json!(true));
    assert!(!h.has_note("note.marks_off"));
    h.set("as_image", json!(true));
    assert!(h.has_note("note.marks_off"), "the section says why it is off");
    h.pick(None);
    h.ok();
    h.settle();
    // Printing as pictures goes through; the refused marks are not asked of the engine.
    assert!(!h.is_open(), "the print was not refused");
}

#[test]
fn marks_are_off_with_a_reason_for_layouts_that_cannot_have_them() {
    let mut h = harness();
    h.open();
    h.settle();
    h.set("marks", json!(true));
    h.state_mut().print_draft.handling = PrintHandling::Multiple;
    h.run_steps(2);
    assert!(h.has_note("note.marks_off"));
    h.state_mut().print_draft.handling = PrintHandling::Size;
    h.run_steps(2);
    assert!(!h.has_note("note.marks_off"));
}

#[test]
fn marks_choices_are_kept_between_runs_and_a_bad_record_is_ignored() {
    let mut h = harness();
    h.open();
    h.set("marks", json!(true));
    h.set("mark_trim", json!(false));
    h.set("mark_weight", json!("0.5"));
    let saved = h.state().settings_snapshot();
    let again = harness_restarted(saved.clone());
    let c = &again.state().print_draft.marks;
    assert!(c.on && !c.kinds[0] && c.kinds[1] && c.weight == 0.5, "{:?}", c.to_json());
    let mut broken = saved;
    broken.print.marks = Some(r#"{"on": true, "weight": 9}"#.into());
    let bad = harness_restarted(broken);
    assert!(!bad.state().print_draft.marks.on, "an unreadable record leaves marks off");
}
