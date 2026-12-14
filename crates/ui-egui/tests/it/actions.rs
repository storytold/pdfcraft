//! Action Wizard in the real shell (egui_kittest): run a built-in action on files, create an
//! action, and remember it.

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::Session;
use pdfcraft_engine::actions::Step;
use pdfcraft_ui_egui::PdfCraftApp;

/// The Action Wizard's name, description and step-argument boxes are named by their labels.
#[test]
fn action_editor_inputs_have_accessible_names() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app
    });
    h.run_steps(2);
    assert!(h.state_mut().execute("actions.wizard"));
    h.run_steps(2);
    h.get_by_label("New Action…").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Action name:");
    h.get_by_role_and_label(Role::TextInput, "Description:");
}

#[test]
fn run_and_create_actions() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-actions-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let src = Session::new().create_from_text("t", "Draft report").unwrap();
    std::fs::write(dir.join("r.pdf"), &*src).unwrap();
    let d = dir.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app.run_inline = true;
        app.export_dir_override = Some(d.join("out").to_string_lossy().into_owned());
        app.action_files_override = Some(vec![d.join("r.pdf").to_string_lossy().into_owned()]);
        app
    });
    h.run_steps(2);
    assert!(h.state_mut().execute("actions.distribution"));
    h.run_steps(2);
    h.get_by_label("Action Wizard");
    h.get_by_label("1. Remove hidden information");
    h.get_by_label("Start").click();
    h.run_steps(3);
    assert_eq!(h.state().toast.clone().unwrap().0, "Prepare for Distribution: 1 file done");
    assert!(std::fs::read(dir.join("out/r.pdf")).unwrap().starts_with(b"%PDF"));

    // A new action of our own.
    assert!(h.state_mut().execute("actions.wizard"));
    h.run_steps(2);
    h.get_by_label("New Action…").click();
    h.run_steps(2);
    {
        let (_, a) = h.state_mut().wizard.editing.as_mut().unwrap();
        a.name = "Stamp drafts".into();
        a.steps.push(Step::AddWatermark("DRAFT".into()));
    }
    h.run_steps(3);
    h.get_by_label("Save").click();
    h.run_steps(3);
    assert_eq!(h.state().custom_actions.len(), 1);
    h.get_by_label("1. Add watermark: DRAFT");
    let saved = h.state().persist();
    let mut fresh = PdfCraftApp::new();
    fresh.set_option("language", "en").unwrap();
    fresh.restore(&saved);
    assert_eq!(fresh.custom_actions, h.state().custom_actions);
    h.get_by_label("Start").click();
    h.run_steps(3);
    assert_eq!(h.state().toast.clone().unwrap().0, "Stamp drafts: 1 file done");
}

#[test]
fn desktop_actions_preserve_duplicate_names_and_results_from_earlier_runs() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-actions-collisions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("first")).unwrap();
    std::fs::create_dir_all(dir.join("second")).unwrap();
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let three_pages = Session::new().create_blank(200.0, 300.0, 3).unwrap();
    let one_page = Session::new().create_blank(200.0, 300.0, 1).unwrap();
    std::fs::write(dir.join("first/report.PDF"), &*three_pages).unwrap();
    std::fs::write(dir.join("second/report.PDF"), &*one_page).unwrap();
    // A previous output must survive too, not just the first file in this batch.
    std::fs::write(dir.join("out/report.PDF"), &*one_page).unwrap();
    let d = dir.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app.run_inline = true;
        app.export_dir_override = Some(d.join("out").to_string_lossy().into_owned());
        app.action_files_override =
            Some(vec![d.join("first/report.PDF").to_string_lossy().into_owned(), d.join("second/report.PDF").to_string_lossy().into_owned()]);
        app
    });
    h.run_steps(2);
    for (first, second) in [(2, 3), (4, 5)] {
        // Start closes the wizard: reopen it just as a user does for the next run.
        h.state_mut().execute("actions.distribution");
        h.run_steps(2);
        h.get_by_label("Start").click();
        h.run_steps(3);
        assert_eq!(h.state().toast.clone().unwrap().0, "Prepare for Distribution: 2 files done");
        for (number, pages) in [(first, 3), (second, 1)] {
            let path = dir.join(format!("out/report ({number}).PDF"));
            let mut reopened = Session::new();
            let id = reopened.open(path.to_string_lossy().into_owned(), None, std::sync::Arc::new(std::fs::read(&path).unwrap()), None).unwrap();
            assert_eq!(reopened.get(id).unwrap().info.pages.len(), pages);
        }
    }
    assert_eq!(std::fs::read_dir(dir.join("out")).unwrap().count(), 5);
    assert_eq!(std::fs::read(dir.join("out/report.PDF")).unwrap(), *one_page);
    assert_eq!(std::fs::read(dir.join("first/report.PDF")).unwrap(), *three_pages);
    assert_eq!(std::fs::read(dir.join("second/report.PDF")).unwrap(), *one_page);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_action_spawn_non_wasm() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-action-spawn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let src = Session::new().create_from_text("t", "Draft report").unwrap();
    std::fs::write(dir.join("r.pdf"), &*src).unwrap();
    let d = dir.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app.run_inline = false;
        app.export_dir_override = Some(d.join("out").to_string_lossy().into_owned());
        app.action_files_override = Some(vec![d.join("r.pdf").to_string_lossy().into_owned()]);
        app
    });
    h.run_steps(2);
    assert!(h.state_mut().execute("actions.distribution"));
    h.run_steps(2);
    h.get_by_label("Action Wizard");
    h.get_by_label("1. Remove hidden information");
    h.get_by_label("Start").click();
    h.run_steps(2);
    // run_inline = false runs the action on a worker thread. A fixed number of steps does
    // not wait for it, so poll until the run reports completion before reading output (#3919).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().action_run.is_some() && std::time::Instant::now() < deadline {
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.state().action_run.is_none(), "the action worker never reported completion");
    assert_eq!(h.state().toast.clone().unwrap().0, "Prepare for Distribution: 1 file done");
    assert!(std::fs::read(dir.join("out/r.pdf")).unwrap().starts_with(b"%PDF"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A worker that dies while holding the run's progress never writes a result: the run must end
/// with an error instead of staying pending, and the next action must be able to start (#3919).
#[test]
fn test_action_spawn_non_wasm_review_regression_1() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-action-dead-worker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let src = Session::new().create_from_text("t", "Draft report").unwrap();
    std::fs::write(dir.join("r.pdf"), &*src).unwrap();
    let d = dir.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |_cc| {
        let mut app = PdfCraftApp::new();
        app.set_option("language", "en").unwrap();
        app.run_inline = false;
        app.export_dir_override = Some(d.join("out").to_string_lossy().into_owned());
        app.action_files_override = Some(vec![d.join("r.pdf").to_string_lossy().into_owned()]);
        app
    });
    h.run_steps(2);

    // A run whose worker panics part way through, holding the progress lock.
    h.state_mut().action_run = Some(Default::default());
    let progress = h.state().action_run.clone().unwrap();
    let worker = std::thread::spawn(move || {
        let mut s = progress.lock().unwrap();
        s.total = 1;
        panic!("the action worker died");
    });
    assert!(worker.join().is_err(), "the stand-in worker panicked");
    h.run_steps(2);
    assert!(h.state().action_run.is_none(), "the dead run is cleared, not left pending");
    let toast = h.state().toast.clone().map(|t| t.0).unwrap_or_default();
    assert!(toast.starts_with("Action Wizard failed:"), "the failure is shown: {toast}");

    // The next action is not refused as "already running" and completes.
    assert!(h.state_mut().execute("actions.distribution"));
    h.run_steps(2);
    h.get_by_label("Action Wizard");
    h.get_by_label("1. Remove hidden information");
    h.get_by_label("Start").click();
    h.run_steps(2);
    // run_inline = false runs the action on a worker thread. A fixed number of steps does
    // not wait for it, so poll until the run reports completion before reading output (#3919).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.state().action_run.is_some() && std::time::Instant::now() < deadline {
        h.run_steps(1);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.state().action_run.is_none(), "the action worker never reported completion");
    assert_eq!(h.state().toast.clone().unwrap().0, "Prepare for Distribution: 1 file done");
    assert!(std::fs::read(dir.join("out/r.pdf")).unwrap().starts_with(b"%PDF"));
    std::fs::remove_dir_all(dir).unwrap();
}
