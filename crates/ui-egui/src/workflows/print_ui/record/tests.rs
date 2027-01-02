use std::sync::Arc;

use craft::host::{ManualJobs, ScriptedFiles, Wake};
use pdfcraft_engine::print::record::{Back, Pages, SheetPlan};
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

/// Two recordings that finish while the first window is open: neither replaces the other. The
/// second waits, says so in the first window, and opens when the first closes; each can open its
/// pages and save its summary.
#[test]
fn a_second_recording_waits_for_the_open_one_and_both_can_be_saved() {
    use craft::host::Picked;
    use egui_kittest::kittest::Queryable as _;
    let (mut h, files, host_jobs, print_jobs) = recording_app();
    let job = || spool::Job { printer: Some(RECORDING_PRINTER.into()), ..spool::Job::default() };
    h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0)]), job()).unwrap();
    h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0), (842.0, 595.0)]), job()).unwrap();
    print_jobs.run_all();
    h.run_steps(3);
    assert_eq!(h.state_mut().dialogs.get_mut::<RecordingDialog>().map(|d| d.number), Some(1), "the first stays open");
    assert!(h.query_by_label_contains("Recorded jobs waiting: 1.").is_some(), "the open window says one waits");

    let mut saved = Vec::new();
    let mut opened = Vec::new();
    for number in [1usize, 2] {
        let shown = h.state_mut().dialogs.get_mut::<RecordingDialog>().map(|d| {
            (
                d.number,
                match &d.recording.pages {
                    Pages::Read(pages) => pages.len(),
                    _ => 0,
                },
            )
        });
        let Some((shown, recorded)) = shown else { panic!("recording {number} is open") };
        assert_eq!(shown, number);
        h.get_by_label("Open submitted pages").click();
        h.run_steps(3);
        let name = format!("Recorded print job {number} (submitted pages).pdf");
        let app = h.state();
        let pages = app.views.iter().find(|v| app.session.get(v.id).is_some_and(|d| d.name == name)).map(|v| v.page_count());
        assert_eq!(pages, Some(recorded), "{name} opened its own recording's pages");
        opened.push(recorded);
        h.get_by_label("Save recording\u{2026}").click();
        h.run_steps(3);
        let path = std::path::PathBuf::from(format!("print-recording-{number}.json"));
        assert!(files.answer(Picked::Paths(vec![path.clone()])).is_some(), "a Save picker was open for {number}");
        for _ in 0..4 {
            host_jobs.run_all();
            h.run_steps(1);
        }
        saved.push(String::from_utf8(files.file(&path).expect("the summary was written")).unwrap());
        // The recording window's Close, not a tab's: the opened pages stay open.
        let docs = h.state().session.docs().len();
        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Close").last().expect("a Close button").click();
        h.run_steps(3);
        assert_eq!(h.state().session.docs().len(), docs, "no document closed");
    }
    assert!(h.state_mut().dialogs.get_mut::<RecordingDialog>().is_none(), "nothing more waits");
    opened.sort_unstable();
    assert_eq!(opened, [1, 2], "the one-page and the two-page job each opened once");
    assert_ne!(saved[0], saved[1], "each window saved its own recording");
}

#[test]
fn waiting_recordings_stop_at_the_count_and_byte_caps() {
    assert!(has_room(MAX_WAITING - 1, 0, 1));
    assert!(!has_room(MAX_WAITING, 0, 1), "no more than the count cap");
    assert!(has_room(1, MAX_WAITING_BYTES - 10, 10));
    assert!(!has_room(1, MAX_WAITING_BYTES - 10, 11), "no more than the byte cap");
    assert!(!has_room(0, usize::MAX, 1), "a sum past the address space is refused, not wrapped");
}

/// Past the cap the next recording is refused with an error and takes no number; those waiting
/// open in order, and the next recording after them takes the next number.
#[test]
fn a_recording_past_the_waiting_cap_is_refused_and_the_rest_open_in_order() {
    use egui_kittest::kittest::Queryable as _;
    let (mut h, _, _, print_jobs) = recording_app();
    let job = || spool::Job { printer: Some(RECORDING_PRINTER.into()), ..spool::Job::default() };
    for _ in 0..MAX_WAITING + 2 {
        h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0)]), job()).unwrap();
    }
    print_jobs.run_all();
    h.run_steps(3);
    let waiting = format!("Recorded jobs waiting: {MAX_WAITING}.");
    assert!(h.query_by_label_contains(&waiting).is_some(), "the cap's worth waits");
    let ctx = h.ctx.clone();
    let said = crate::notices::texts(h.state_mut(), &ctx);
    assert!(said.iter().any(|m| m.contains("too many recordings are waiting")), "the refusal says why: {said:?}");
    for number in 1..=MAX_WAITING + 1 {
        assert_eq!(h.state_mut().dialogs.get_mut::<RecordingDialog>().map(|d| d.number), Some(number));
        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Close").last().expect("a Close button").click();
        h.run_steps(2);
    }
    assert!(h.state_mut().dialogs.get_mut::<RecordingDialog>().is_none(), "nothing more waits");
    h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0)]), job()).unwrap();
    print_jobs.run_all();
    h.run_steps(3);
    assert_eq!(h.state_mut().dialogs.get_mut::<RecordingDialog>().map(|d| d.number), Some(MAX_WAITING + 2), "the refused one took no number");
}

/// The app in a harness whose host jobs, file pickers and print jobs the test runs by hand.
fn recording_app() -> (egui_kittest::Harness<'static, PdfCraftApp>, Arc<ScriptedFiles>, Arc<ManualJobs>, Arc<ManualJobs>) {
    use craft::host::{AppInfo, Host};
    let files = Arc::new(ScriptedFiles::held());
    let host_jobs = Arc::new(ManualJobs::new());
    let print_jobs = Arc::new(ManualJobs::new());
    let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(host_jobs.clone()).files(files.clone()).build();
    let (intake, _) = craft::platform::open::FileIntake::new(Wake::none());
    let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::EventClipboard::new(|| 0, |_| Ok(0)));
    let watch = craft::platform::watch::FileWatch::new(Wake::none()).inline();
    let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, watch);
    let tasks = print_jobs.clone();
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        let mut app = PdfCraftApp::with_host(Arc::new(host), services);
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.print_tasks = PrintTasks::new(tasks.clone(), Wake::none());
        app
    });
    h.run_steps(2);
    (h, files, host_jobs, print_jobs)
}

/// The card's Cancel stops the recording it shows, the oldest, and no other: a second recording
/// behind it still finishes and opens its window.
#[test]
fn cancelling_the_card_stops_only_the_recording_it_shows() {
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
    h.state_mut().record_print_job(blank_pdf(&[(595.0, 842.0), (842.0, 595.0)]), job()).unwrap();
    h.run_steps(3);
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(h.state().print_tasks.running.len(), 1, "only the shown recording is cancelled");
    assert!(h.state().progress_cards.contains_key(&crate::notices::ProgressKey::Print), "the card stays for the one left");

    jobs.run_all();
    h.run_steps(3);
    let pages = h.state_mut().dialogs.get_mut::<RecordingDialog>().map(|d| match &d.recording.pages {
        Pages::Read(pages) => (d.number, pages.len()),
        _ => (d.number, 0),
    });
    assert_eq!(pages, Some((1, 2)), "the second recording, and only it, opens");
}

/// A recording never reaches the spooler, so it does not hold the PrintTicket lock the driver's
/// Properties dialog waits on; a job to a real printer does.
#[test]
fn a_recording_does_not_hold_the_spooler_but_a_print_job_does() {
    let tasks_jobs = Arc::new(ManualJobs::new());
    let mut tasks = PrintTasks::new(tasks_jobs, Wake::none());
    let running = |ticket, printer: &str| super::super::RunningPrint { ticket, printer: printer.into(), count: Arc::new(crate::JobCount::default()) };
    tasks.running.push(running(0, RECORDING_PRINTER));
    assert!(!tasks.holds_spooler("Office"), "a recording alone holds nothing");
    tasks.running.push(running(1, "Office"));
    assert!(tasks.holds_spooler("Office"), "a job to a printer does");
}
