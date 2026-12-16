use std::sync::Arc;

use craft::host::Wake;
use pdfcraft_engine::print::record::{Back, SheetPlan};
use pdfcraft_engine::print::spool;

use super::super::{PrintTasks, default_printer, offered_printers, picked_again};
use super::*;
use crate::workflows::web_print::tests::blank_pdf;

/// A job sent to the recording printer reaches no spooler: it comes back as a recording window
/// with the sheets as submitted, and no "sent to" notice.
#[test]
fn a_job_to_the_recording_printer_opens_its_recording() {
    let jobs = Arc::new(craft::host::ManualJobs::new());
    let mut app = PdfCraftApp::for_unit_tests();
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app.print_tasks = PrintTasks::new(jobs.clone(), Wake::none());
    // Three pages, the middle one landscape, both sides flipped on the short edge.
    let pdf = blank_pdf(&[(595.0, 842.0), (842.0, 595.0), (595.0, 842.0)]);
    let job = spool::Job { printer: Some(RECORDING_PRINTER.into()), duplex: Some(spool::Duplex::ShortEdge), ..spool::Job::default() };
    app.record_print_job(pdf, job).unwrap();
    jobs.run_all();
    app.poll_print();

    assert!(app.print_tasks.running.is_empty());
    let dialog = app.dialogs.get_mut::<RecordingDialog>().expect("the recording shows");
    assert_eq!(dialog.recording.settings.sides, Sides::ShortEdge);
    let SheetPlan::Planned(sheets) = &dialog.recording.sheets else { panic!("the sheets are planned") };
    assert_eq!(sheets.len(), 2, "three pages fill two sheets");
    assert!(matches!(sheets.last().map(|s| s.back), Some(Back::Blank)), "the odd page's back is blank");
    let (paper, orientation) = paper_and_orientation(&dialog.recording.pages);
    assert!(orientation.contains("2 portrait") && orientation.contains("1 landscape"), "{orientation}");
    assert!(!paper.contains("other sizes"), "a turned A4 page is still A4: {paper}");
    let ctx = egui::Context::default();
    let said = crate::notices::texts(&mut app, &ctx);
    assert!(said.iter().any(|m| m.contains("nothing was sent")), "{said:?}");
    assert!(!said.iter().any(|m| m.starts_with("Sent to")), "{said:?}");
}

/// The recording printer is offered after the real ones, but never chosen for the person: with
/// no printer installed, Save as PDF stays the choice.
#[test]
fn the_recording_printer_is_offered_but_never_preselected() {
    let draft = super::super::PrintDraft::default();
    let none = offered_printers(&[]);
    assert!(none.iter().any(|p| p.name == RECORDING_PRINTER));
    assert_eq!(default_printer(&draft, &none), None);
    let office = spool::Printer { name: "Office".into(), default: false, two_sided: None, description: String::new() };
    let some = offered_printers(&[office]);
    assert_eq!(some.last().map(|p| p.name.as_str()), Some(RECORDING_PRINTER));
    assert_eq!(default_printer(&draft, &some).as_deref(), Some("Office"));
}

/// A page turned a quarter prints the other way up.
#[test]
fn a_turned_page_counts_as_the_other_orientation() {
    for rotate in [0, 180] {
        assert!(!landscape(595.0, 842.0, rotate), "{rotate}");
    }
    for rotate in [90, 270] {
        assert!(landscape(595.0, 842.0, rotate), "{rotate}");
    }
}

/// A job recorded once doesn't make the next Print record too: the dialog opens on the recording
/// printer again only while it is the one picked in it, and a real printer picked stays picked.
#[test]
fn the_next_print_dialog_does_not_open_on_the_recording_printer() {
    let office = spool::Printer { name: "Office".into(), default: false, two_sided: None, description: String::new() };
    let printers = offered_printers(&[office]);
    let picked = |name: &str| super::super::PrintDraft { printer: Some(name.into()), printer_picked: true, ..Default::default() };
    assert!(!picked_again(&picked(RECORDING_PRINTER), &printers));
    assert!(picked_again(&picked("Office"), &printers));
}

/// A recording under way can be cancelled from its progress card: the card offers Cancel, the
/// job stops and keeps nothing, no recording window opens, and the next recording is number 1.
#[test]
fn cancelling_a_recording_keeps_nothing_and_opens_no_window() {
    use egui_kittest::kittest::Queryable as _;
    let jobs = Arc::new(craft::host::ManualJobs::new());
    let tasks = jobs.clone();
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.print_tasks = PrintTasks::new(tasks.clone(), Wake::none());
        app
    });
    h.run_steps(2);
    let job = || spool::Job { printer: Some(RECORDING_PRINTER.into()), ..spool::Job::default() };
    h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0)]), job()).unwrap();
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    jobs.run_all();
    h.run_steps(3);

    assert!(h.state().print_tasks.running.is_empty());
    assert!(h.state().print_tasks.recordings.finished.lock().unwrap().is_empty(), "the cancelled job keeps no recording");
    assert!(h.state_mut().dialogs.get_mut::<RecordingDialog>().is_none(), "a cancelled recording opens no window");
    assert!(!h.state().progress_cards.contains_key(&crate::notices::ProgressKey::Print), "the card goes with the job");

    // The next recording is the first shown.
    h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0)]), job()).unwrap();
    jobs.run_all();
    h.run_steps(3);
    let dialog = h.state_mut().dialogs.get_mut::<RecordingDialog>().map(|d| d.number);
    assert_eq!(dialog, Some(1));
}
