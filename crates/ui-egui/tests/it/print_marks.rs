//! The Print dialog's printer's marks section: what it prints, when it is off and what it keeps.

use crate::print::{harness, harness_restarted, rig_on};
use craft::host::{Picked, ScriptedFiles};
use egui_kittest::kittest::Queryable as _;
use pdfcraft_engine::print::SizeMode;
use pdfcraft_ui_egui::{PrintHandling, PrintWhich};
use serde_json::json;

/// The largest page a PDF can have: there is no room around it.
const HUGE: &[u8] = b"%PDF-1.7\n\
    1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
    2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
    3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 14400 14400] >> endobj\n\
    trailer << /Root 1 0 R /Size 4 >>\n";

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

#[test]
fn why_marks_do_not_fit_goes_away_when_no_kind_is_ticked() {
    let mut h = harness();
    h.state_mut().open_bytes(&egui::Context::default(), "huge.pdf", None, HUGE.to_vec()).unwrap();
    h.open();
    h.settle();
    h.set("marks", json!(true));
    h.run_steps(2);
    assert!(h.has_note("note.marks_fail"), "the section says the marks do not fit");
    for key in ["mark_trim", "mark_bleed", "mark_registration", "mark_color_bars", "mark_page_info"] {
        h.set(key, json!(false));
    }
    h.run_steps(2);
    assert!(!h.has_note("note.marks_fail"), "no marks print, so nothing fails to fit");
}

#[test]
fn marks_that_run_off_the_paper_are_said_in_the_preview() {
    const CUT: &str = "marks near its edges may be cut off";
    let mut h = harness();
    let letter = h.state().session.create_blank(612.0, 792.0, 1).unwrap();
    h.state_mut().open_bytes(&egui::Context::default(), "letter.pdf", None, letter.as_ref().clone()).unwrap();
    h.open();
    h.settle();
    h.state_mut().print_draft.size = SizeMode::Actual;
    h.run_steps(2);
    assert!(h.query_by_label_contains(CUT).is_none(), "no marks print");
    h.set("marks", json!(true));
    assert!(h.query_by_label_contains(CUT).is_some(), "at Actual size the marks fall off paper the size of the page");
    h.state_mut().print_draft.size = SizeMode::Fit;
    h.run_steps(2);
    assert!(h.query_by_label_contains(CUT).is_none(), "Fit makes room for them");
}

#[test]
fn why_marks_do_not_fit_goes_away_while_the_page_range_is_invalid() {
    let mut h = harness();
    h.state_mut().open_bytes(&egui::Context::default(), "huge.pdf", None, HUGE.to_vec()).unwrap();
    h.open();
    h.settle();
    h.set("marks", json!(true));
    assert!(h.has_note("note.marks_fail"));
    h.state_mut().print_draft.which = PrintWhich::Range;
    h.state_mut().print_draft.range = "9".into();
    h.run_steps(3);
    assert!(!h.has_note("note.marks_fail"), "the reason was for pages no longer asked for");
}

/// A form whose Will Print action writes "ran" in its `log` field, with a page the marks fit and
/// the largest page a PDF can have after it.
const WITH_ACTION: &[u8] = b"%PDF-1.7\n\
    1 0 obj << /Type /Catalog /Pages 2 0 R /AA << /WP 6 0 R >> /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >> endobj\n\
    2 0 obj << /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 >> endobj\n\
    3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >> endobj\n\
    4 0 obj << /Type /Annot /Subtype /Widget /FT /Tx /T (log) /V () /Rect [20 250 180 270] /P 3 0 R /F 4 >> endobj\n\
    5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj\n\
    6 0 obj << /S /JavaScript /JS (getField\\('log'\\).value = 'ran';) >> endobj\n\
    7 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 14400 14400] >> endobj\n\
    trailer << /Root 1 0 R /Size 8 >>\n";

/// A form whose Will Print action writes "ran" in its `log` field and then runs `script`. Its one page the
/// marks fit has a second page named `Extra` of `side` pt square: a hidden template, or shown after it.
fn with_template(script: &str, side: u32, hidden: bool) -> Vec<u8> {
    let (names, kids, count, kind) = if hidden { ("Templates", "3 0 R", 1, "/Template") } else { ("Pages", "3 0 R 7 0 R", 2, "/Page /Parent 2 0 R") };
    format!(
        "%PDF-1.7\n\
        1 0 obj << /Type /Catalog /Pages 2 0 R /Names << /{names} << /Names [(Extra) 7 0 R] >> >> /AA << /WP 6 0 R >> \
        /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >> endobj\n\
        2 0 obj << /Type /Pages /Kids [{kids}] /Count {count} >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >> endobj\n\
        4 0 obj << /Type /Annot /Subtype /Widget /FT /Tx /T (log) /V () /Rect [20 250 180 270] /P 3 0 R /F 4 >> endobj\n\
        5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> endobj\n\
        6 0 obj << /S /JavaScript /JS (getField\\('log'\\).value = 'ran'; {script}) >> endobj\n\
        7 0 obj << /Type {kind} /MediaBox [0 0 {side} {side}] >> endobj\n\
        trailer << /Root 1 0 R /Size 8 >>\n"
    )
    .into_bytes()
}

const HIDE_EXTRA: &str = "getTemplate\\('Extra'\\).hidden = true;";

/// The Print dialog open on `pdf`, with marks on.
fn marks_on(pdf: Vec<u8>) -> crate::print::Rig {
    let mut h = harness();
    h.state_mut().open_bytes(&egui::Context::default(), "action.pdf", None, pdf).unwrap();
    h.open();
    h.settle();
    h.set("marks", json!(true));
    h
}

fn pages(h: &crate::print::Rig) -> usize {
    let (_, id) = h.state().active_ids().expect("a document");
    h.state().session.get(id).unwrap().info.pages.len()
}

/// The marks fit when the print starts; the action then adds a page they can't fit. The refusal says the action
/// ran, and what it changed stays.
#[test]
fn a_page_the_will_print_action_adds_is_checked_for_marks_too() {
    let mut h = marks_on(with_template("getTemplate\\('Extra'\\).spawn\\(0, true, false\\);", 14_400, true));
    let refused = h.state_mut().print_now(&egui::Context::default()).expect_err("the added page has no room for marks");
    assert!(refused.after_action(), "{refused:?}");
    assert_eq!((log(&h).as_str(), pages(&h)), ("ran", 2), "the action's changes stay");
}

/// A page the action would hide still stops the print first: what an action does isn't known until it runs.
#[test]
fn a_page_the_will_print_action_would_hide_still_stops_the_print() {
    let mut h = marks_on(with_template(HIDE_EXTRA, 14_400, false));
    let refused = h.state_mut().print_now(&egui::Context::default()).expect_err("the second page has no room for marks");
    assert!(!refused.after_action(), "{refused:?}");
    assert_eq!((log(&h).as_str(), pages(&h)), ("", 2), "the action did not run");
    // The action does hide the page once it runs.
    h.set("marks", json!(false));
    let _ = h.state_mut().print_now(&egui::Context::default());
    assert_eq!((log(&h).as_str(), pages(&h)), ("ran", 1));
}

/// A page range that names a page the action hid is refused after it ran, and says so.
#[test]
fn a_range_the_will_print_action_made_invalid_says_the_action_ran() {
    let mut h = marks_on(with_template(HIDE_EXTRA, 612, false));
    h.state_mut().print_draft.which = PrintWhich::Range;
    h.state_mut().print_draft.range = "2".into();
    let refused = h.state_mut().print_now(&egui::Context::default()).expect_err("page 2 is gone");
    assert!(refused.after_action(), "{refused:?}");
    assert_eq!((log(&h).as_str(), pages(&h)), ("ran", 1));
}

/// With JavaScript off no action runs, and a refusal names none.
#[test]
fn a_refusal_names_no_action_when_javascript_is_off() {
    let mut h = marks_on(with_template(HIDE_EXTRA, 612, false));
    h.state_mut().session.set_javascript(false);
    h.state_mut().print_draft.which = PrintWhich::Range;
    h.state_mut().print_draft.range = "9".into();
    let refused = h.state_mut().print_now(&egui::Context::default()).expect_err("there is no page 9");
    assert!(!refused.after_action(), "{refused:?}");
    assert_eq!((log(&h).as_str(), pages(&h)), ("", 2));
}

/// What the `log` field holds.
fn log(h: &crate::print::Rig) -> String {
    let (_, id) = h.state().active_ids().expect("a document");
    h.state().session.get(id).unwrap().form.iter().find(|f| f.name == "log").map(|f| f.value.join(",")).unwrap_or_default()
}

/// A page the marks can't fit stops the print before the Will Print action runs, with nothing
/// changed. A page that action might have dropped doesn't change that: what it does is not known
/// until it has run, and it can't be undone.
#[test]
fn marks_that_cannot_fit_stop_the_print_before_the_will_print_action() {
    let mut h = harness();
    h.state_mut().open_bytes(&egui::Context::default(), "action.pdf", None, WITH_ACTION.to_vec()).unwrap();
    h.open();
    h.settle();
    h.set("marks", json!(true));
    let (_, id) = h.state().active_ids().unwrap();
    let generation = h.state().session.get(id).unwrap().edit_generation();
    let refused = h.state_mut().print_now(&egui::Context::default());
    assert!(refused.is_err(), "the second page has no room for marks");
    assert_eq!(log(&h), "", "the Will Print action did not run");
    assert_eq!(h.state().session.get(id).unwrap().edit_generation(), generation, "nothing in the document changed");
    assert!(!refused.unwrap_err().after_action(), "the refusal doesn't claim an action that never ran");
    // Without marks the same print goes ahead, and the action runs.
    h.set("marks", json!(false));
    let _ = h.state_mut().print_now(&egui::Context::default());
    assert_eq!(log(&h), "ran", "the action runs when nothing refuses the print");
}

/// The spawn script of a Will Print action that adds a page the draft did not see.
const SPAWN_EXTRA: &str = "getTemplate\\('Extra'\\).spawn\\(0, true, false\\);";

/// The app on `pdf`, with a Save as PDF pick answered with `out0.pdf` that `files` may fail to write.
fn saving(pdf: Vec<u8>, files: ScriptedFiles) -> crate::print::Rig {
    rig_on(files, move |app| {
        app.open_bytes(&egui::Context::default(), "action.pdf", None, pdf).unwrap();
    })
}

fn answers_with_out0() -> ScriptedFiles {
    ScriptedFiles::answering([Picked::Paths(vec![std::path::PathBuf::from("out0.pdf")])])
}

/// The default is every page of the document as the action leaves it: the dialog showed one page, and the
/// print has the page the action added.
#[test]
fn default_all_pages_includes_a_page_the_will_print_action_adds() {
    let mut h = saving(with_template(SPAWN_EXTRA, 300, true), answers_with_out0());
    h.open();
    h.pick(None);
    assert_eq!(pages(&h), 1, "the dialog was opened on one page");
    h.ok();
    h.settle();
    assert_eq!((log(&h).as_str(), pages(&h)), ("ran", 2), "the action ran and added its page");
    let printed = h.saved_bytes(0);
    h.state_mut().open_bytes(&egui::Context::default(), "printed.pdf", None, printed).unwrap();
    assert_eq!(pages(&h), 2, "both pages are in the print");
}

/// A file that cannot be written after the action ran: the failure is marked as after it. With no action to run it isn't.
#[test]
fn a_file_that_fails_to_write_after_the_will_print_action_is_marked() {
    let mut h = saving(with_template(SPAWN_EXTRA, 300, true), answers_with_out0().failing_writes("out0.pdf"));
    h.open();
    h.pick(None);
    h.ok();
    h.settle();
    assert_eq!(log(&h), "ran");
    let failure = h.state().last_print_failure().expect("the write failed");
    assert!(failure.after_action(), "{failure:?}");

    let mut h = saving(with_template(SPAWN_EXTRA, 300, true), answers_with_out0().failing_writes("out0.pdf"));
    h.state_mut().session.set_javascript(false);
    h.open();
    h.pick(None);
    h.ok();
    h.settle();
    assert_eq!(log(&h), "", "no action ran");
    let failure = h.state().last_print_failure().expect("the write failed");
    assert!(!failure.after_action(), "{failure:?}");
}

/// A printer that refuses the job after the action ran: the failure is marked as after it, with the spooler the
/// test supplies standing in for the device.
#[test]
fn a_job_the_spooler_refuses_after_the_will_print_action_is_marked() {
    let mut h = saving(with_template(SPAWN_EXTRA, 300, true), ScriptedFiles::new());
    h.state_mut().print_draft.printer = Some("Office".into());
    let received: std::sync::Arc<std::sync::Mutex<usize>> = Default::default();
    let seen = received.clone();
    h.state_mut().spooler = Some(std::sync::Arc::new(move |_pdf: &[u8], _job: &_| {
        *seen.lock().unwrap() += 1;
        Err("the test printer is offline".to_string())
    }));
    assert!(h.state_mut().print_now(&egui::Context::default()).is_ok(), "the job is queued");
    h.run_print();
    assert_eq!(*received.lock().unwrap(), 1, "the job reached the test spooler");
    let failure = h.state().last_print_failure().expect("the spooler refused");
    assert!(failure.after_action(), "{failure:?}");
    assert_eq!((log(&h).as_str(), pages(&h)), ("ran", 2));
}
