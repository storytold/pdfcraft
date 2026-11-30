//! Help ▸ Check for updates (issue #28), with stand-in release sources (no network): the source is
//! the `CheckSource` given in the services the app is built with.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use craft::host::Host;
use craft::settings::{Location, OpenOptions, SettingsStore};
use craft::ui::dialog::StackDialog;
use craft::update::stack_dialogs::{CheckChoice, UpdateCheckDialog, UpdatePromptDialog};
use craft::update::updater::CheckSource;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::{Edit, FieldValue};
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::settings::{self, PdfCraftSettings, import_json};

use crate::control::{info, services_asking};
use crate::support::AppHarness as _;

fn release(tag: &str) -> craft::update::Release {
    craft::update::Release {
        tag: tag.to_string(),
        version: craft::update::parse_version(tag),
        html_url: format!("https://github.com/storytold/pdfcraft/releases/tag/{tag}"),
        ..Default::default()
    }
}

/// `Ok(Some(tag))` is a newer release, `Ok(None)` is up to date.
fn source(answer: Result<Option<&str>, &str>) -> CheckSource {
    let answer = answer.map(|tag| tag.map(release)).map_err(craft::update::CheckError::from);
    Arc::new(move || answer.clone())
}

/// A source that counts the times it is asked and always offers `v99.0.0`.
fn counting_source(calls: &Arc<AtomicUsize>) -> CheckSource {
    let calls = calls.clone();
    Arc::new(move || {
        calls.fetch_add(1, SeqCst);
        Ok(Some(release("v99.0.0")))
    })
}

/// An app on the default host whose update check asks `source`.
fn app_asking(source: CheckSource) -> PdfCraftApp {
    let host = Arc::new(Host::builder(info()).build());
    let mut app = PdfCraftApp::with_host(host, services_asking(Some(source)));
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app
}

fn harness(answer: Result<Option<&str>, &str>) -> Harness<'static, PdfCraftApp> {
    let source = source(answer);
    Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        app_asking(source)
    })
}

/// A harness over a host that runs its jobs at once, so an open `reopen_last_files` queues finishes
/// in the frames the test runs.
fn inline_harness(setup: impl FnOnce(&mut PdfCraftApp) + 'static) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let host = Host::builder(info()).jobs(Arc::new(craft::host::InlineJobs)).build();
        let mut app = crate::control::app_on(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        setup(&mut app);
        app
    });
    h.run_steps(2);
    h
}

/// Run frames until the background check has reported. By what the dialog shows, with the
/// same 30-second deadline as `support::wait_until`, not for a fixed second: under load the
/// check's thread can take longer (#1277).
fn settle(h: &mut Harness<'static, PdfCraftApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        h.run_steps(2);
        if h.query_by_label_contains("Checking for updates").is_none() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for the update check");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(2);
}

/// Whether an update dialog is on the host: the check's result or the prompt of a found release.
fn update_dialog_open(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.state().dialogs.is_open::<UpdateCheckDialog>() || h.state().dialogs.is_open::<UpdatePromptDialog>()
}

#[test]
fn a_newer_release_is_offered_for_download() {
    #[cfg(target_os = "linux")]
    {
        const FIXTURE: &str = "PDFCRAFT_TEST_UPDATE_DOWNLOAD_FIXTURE";
        if craft::update::self_update::is_self_updating(&pdfcraft_ui_egui::UPDATE_APP) {
            assert!(std::env::var_os(FIXTURE).is_none(), "the fixture must be detected as a Cargo build");
            // nextest's extracted archive can omit Cargo's metadata. Give the child a
            // private build directory with the marker the updater uses to identify it.
            let current = std::env::current_exe().unwrap();
            let build = tempfile::tempdir_in(current.parent().unwrap()).unwrap();
            std::fs::write(build.path().join(".rustc_info.json"), "{}").unwrap();
            let exe = build.path().join("update-download-test");
            if std::fs::hard_link(&current, &exe).is_err() {
                std::fs::copy(&current, &exe).unwrap();
            }
            let output = std::process::Command::new(exe)
                .args(["--exact", "updates::a_newer_release_is_offered_for_download", "--nocapture"])
                .env(FIXTURE, "1")
                .env_remove(craft::update::self_update::DEV_VAR)
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return;
        }
    }
    let mut h = harness(Ok(Some("v99.0.0")));
    assert!(h.execute("help.check_updates"));
    settle(&mut h);
    assert!(update_dialog_open(&h), "the found release is offered in a dialog");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!update_dialog_open(&h), "Escape closes the dialog");
}

/// The desktop app's start, with `settings` applied, and the count of what the source was asked.
fn started_with(settings: PdfCraftSettings, clock: fn() -> i64) -> (Harness<'static, PdfCraftApp>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let source = counting_source(&calls);
    let h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_asking(source);
            app.set_startup_update_check(true);
            app.session = std::mem::take(&mut app.session).with_clock(clock);
            app.apply_settings(&settings);
            app
        }
    });
    (h, calls)
}

/// Run frames for `time`, or until the source has been asked. The check at start shows nothing
/// while it runs, so `settle` can't wait for it.
fn run_until_asked(h: &mut Harness<'static, PdfCraftApp>, calls: &AtomicUsize, time: std::time::Duration) {
    let deadline = std::time::Instant::now() + time;
    while calls.load(SeqCst) == 0 && std::time::Instant::now() < deadline {
        h.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Whether the settings the app would save have the check at start on; an app that saved no value
/// has the default, which is on.
fn check_at_start_saved(app: &PdfCraftApp) -> bool {
    app.settings_snapshot().layout.update_check_at_start.unwrap_or(true)
}

#[test]
fn the_preference_keeps_the_check_at_start_from_reaching_the_network() {
    let calls = Arc::new(AtomicUsize::new(0));
    assert!(check_at_start_saved(&app_asking(counting_source(&calls))), "on by default");

    // The same start with the preference left on does ask, so a count of none below means
    // the preference held the check back and not that it hadn't run yet.
    let (mut h, calls) = started_with(PdfCraftSettings::default(), || 0);
    run_until_asked(&mut h, &calls, std::time::Duration::from_secs(30));
    assert_eq!(calls.load(SeqCst), 1, "on, the app asks at start");

    let (mut h, calls) = started_with(import_json(r#"{"update_check_at_start": false}"#).0, || 0);
    run_until_asked(&mut h, &calls, std::time::Duration::from_millis(500));
    assert_eq!(calls.load(SeqCst), 0, "nothing is asked at start");

    let mut restarted = app_asking(source(Ok(None)));
    restarted.apply_settings(&h.state().settings_snapshot());
    assert!(!check_at_start_saved(&restarted), "the choice is kept");

    // Help ▸ Check for updates still asks.
    assert!(h.execute("help.check_updates"));
    settle(&mut h);
    assert_eq!(calls.load(SeqCst), 1);
    assert!(update_dialog_open(&h), "the release the source offered is on screen");
}

#[test]
fn an_update_is_offered_automatically_once_per_local_day() {
    // Just before and after the local midnight supplied by the session clock.
    let (mut first, _) = started_with(PdfCraftSettings::default(), || 86_399);
    crate::support::wait_until(&mut first, "first startup offer", |app| app.dialogs.is_open::<UpdatePromptDialog>());
    let saved = first.state().settings_snapshot();
    let (mut again, calls) = started_with(saved.clone(), || 86_399);
    run_until_asked(&mut again, &calls, std::time::Duration::from_millis(500));
    assert_eq!(calls.load(SeqCst), 0, "a second launch on the same day skips the automatic check");
    assert!(!update_dialog_open(&again));
    assert!(again.execute("help.check_updates"));
    crate::support::wait_until(&mut again, "manually requested offer", |app| app.dialogs.is_open::<UpdatePromptDialog>());
    assert_eq!(calls.load(SeqCst), 1, "only the manual check asked the release source");

    let (mut next_day, _) = started_with(saved, || 86_400);
    crate::support::wait_until(&mut next_day, "the next day's startup offer", |app| app.dialogs.is_open::<UpdatePromptDialog>());
}

#[test]
fn an_update_session_round_trips_through_settings() {
    let json = r#"{"update_session":{"documents":[{"path":"C:\\Docs\\a.pdf","window":null,"view":{"page":2}}],"active":"C:\\Docs\\a.pdf"}}"#;
    let (settings, _) = pdfcraft_ui_egui::settings::import_json(json);
    let handoff = settings.session.update_session.as_deref().expect("the update session is read");
    let before: serde_json::Value = serde_json::from_str(handoff).unwrap();

    let mut app = crate::control::new_app();
    app.apply_settings(&settings);
    let saved = app.settings_snapshot();
    let after: serde_json::Value = serde_json::from_str(saved.session.update_session.as_deref().expect("the handoff is kept")).unwrap();
    assert_eq!(before, after);
    assert!(saved.session.last_session.is_none(), "the reopen preference is still off");
}

/// The store writes the settings as `[session]` in `config.toml`; the handoff must survive that
/// container, which `import_json`'s legacy root form does not prove.
#[test]
fn an_update_session_survives_the_settings_stores_session_table() {
    let root = std::env::temp_dir().join(format!("pdfcraft-update-session-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let handoff = r#"{"documents":[{"path":"C:\\Docs\\a.pdf","window":null,"view":{"page":2}}],"active":"C:\\Docs\\a.pdf"}"#;
    let options = || OpenOptions::<PdfCraftSettings>::new(Location::Dir(root.clone()));
    let (mut store, _) = SettingsStore::open_with(options());
    let mut settings = store.get().clone();
    settings.session.update_session = Some(handoff.to_string());
    assert!(store.set(settings), "the handoff is a change to write");
    store.flush().unwrap();
    let text = std::fs::read_to_string(root.join("config.toml")).unwrap();
    assert!(text.contains("[session]"), "the store writes the handoff under [session]:\n{text}");

    let (again, report) = SettingsStore::open_with(options());
    assert!(report.section_errors.is_empty(), "{:?}", report.section_errors);
    assert_eq!(again.get().session.update_session.as_deref(), Some(handoff), "the handoff survives the store round trip");
    let _ = std::fs::remove_dir_all(&root);
}

/// `import_json`'s legacy root form reads garbage in a handoff's place as no handoff: it never
/// becomes a file to reopen, and the legacy reader records no section error for it. The store's
/// `[session]` container reports one (see `malformed_update_sessions_in_the_store_are_ignored`).
#[test]
fn malformed_update_sessions_are_ignored() {
    for json in [r#"{"update_session":42}"#, r#"{"update_session":"text"}"#, r#"{"update_session":[]}"#, r#"{"update_session":null}"#] {
        let (settings, errors) = import_json(json);
        assert!(settings.session.update_session.is_none(), "{json}");
        assert!(errors.is_empty(), "{json}: {errors:?}");
        let mut app = crate::control::new_app();
        app.apply_settings(&settings);
        assert!(app.settings_snapshot().session.update_session.is_none(), "{json}");
    }
    // An object of the wrong shape reads as an empty session, which saves nothing back.
    let (settings, errors) = import_json(r#"{"update_session":{"documents":"nope"}}"#);
    assert!(errors.is_empty(), "{errors:?}");
    let mut app = crate::control::new_app();
    app.apply_settings(&settings);
    assert!(app.settings_snapshot().session.update_session.is_none(), "nothing to reopen, so no handoff");
}

/// The store's `[session]` container is TOML, not the legacy JSON text: a `update_session` that is
/// not a string resets to no handoff and is reported under its key.
#[test]
fn malformed_update_sessions_in_the_store_are_ignored() {
    for (i, value) in ["42", "{ documents = \"nope\" }"].into_iter().enumerate() {
        let root = std::env::temp_dir().join(format!("pdfcraft-update-session-store-bad-{}-{i}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let config = format!("schema_version = 1\n\n[session]\nupdate_session = {value}\n");
        std::fs::write(root.join("config.toml"), config).unwrap();
        let options = || OpenOptions::<PdfCraftSettings>::new(Location::Dir(root.clone()));
        let (store, report) = SettingsStore::open_with(options());
        assert!(store.get().session.update_session.is_none(), "{value}");
        assert!(
            report.section_errors.iter().any(|e| e.section.starts_with("session.update_session")),
            "{value}: the bad value is reported under its key: {:?}",
            report.section_errors
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// More documents than the session allows are cut on the way in, so a hostile handoff cannot make
/// the next launch reopen one document beyond the shared cap.
#[test]
fn an_update_session_is_cut_to_the_maximum_documents() {
    let documents: Vec<serde_json::Value> = (0..=craft::platform::session::MAX_DOCUMENTS)
        .map(|i| serde_json::json!({ "path": format!("/nonexistent/{i}.pdf"), "window": null, "view": { "page": 1 } }))
        .collect();
    assert_eq!(documents.len(), craft::platform::session::MAX_DOCUMENTS + 1, "one more than the cap is offered");
    let json = serde_json::json!({ "update_session": { "documents": documents, "active": null } }).to_string();
    let (settings, errors) = import_json(&json);
    assert!(errors.is_empty(), "{errors:?}");
    let mut app = crate::control::new_app();
    app.apply_settings(&settings);
    // Raw JSON on purpose: `Session::from_json` would apply the same cap and hide a saved list
    // that was never cut.
    let saved = raw_saved_session(&app.settings_snapshot().session.update_session);
    assert_eq!(
        saved["documents"].as_array().expect("the handoff has documents").len(),
        craft::platform::session::MAX_DOCUMENTS,
        "cut to the shared cap"
    );
}

/// A normal save writes no handoff: no update waits to restart. The save goes through an
/// attached `SettingsStore`, as the exit save does, so this covers the real `config.toml` write.
#[test]
fn a_normal_save_leaves_no_update_session() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-update-normal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("source.pdf");
    std::fs::write(&path, crate::support::fixtures::pdf_pages(1)).unwrap();
    // A check that finds nothing: no update is ready, unlike `app_for_update_restart`.
    let mut h = harness(Ok(None));
    h.run_steps(2);
    h.state_mut().open_path(path.to_str().unwrap());
    assert!(crate::support::step_until(&mut h, |h| h.state().views.len() == 1), "the file opens");

    let root = std::env::temp_dir().join(format!("pdfcraft-update-normal-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let options = || OpenOptions::<PdfCraftSettings>::new(Location::Dir(root.clone()));
    let (store, _) = SettingsStore::open_with(options());
    h.state_mut().attach_settings(store);
    h.run_steps(2);

    // A clean normal quit asks nothing, then eframe's save hands the settings to the store.
    craft::quit::on_menu_event(&h.ctx, craft::quit::QUIT_MENU_ID);
    assert!(crate::support::step_until(&mut h, |h| close_requested(h)), "the clean normal quit closes the window");
    eframe::App::save(h.state_mut(), &mut NoStorage);
    // The exit hook's ready probe must find nothing here, so it writes no handoff either.
    eframe::App::on_exit(h.state_mut(), None);

    let text = std::fs::read_to_string(root.join("config.toml")).unwrap();
    assert!(!text.contains("update_session"), "no update waits, so the store has no handoff:\n{text}");
    let (again, report) = SettingsStore::open_with(options());
    assert!(report.section_errors.is_empty(), "{:?}", report.section_errors);
    assert!(again.get().session.update_session.is_none(), "the stored settings reopen nothing on an update's behalf");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An update can be ready without the updater ever asking the app to close: the user chose Later,
/// or unsaved work withheld the close and the app is quit afterwards. That ordinary quit still
/// starts the helper, so it must hand the files to the next launch.
#[test]
fn a_ready_update_reopens_after_an_ordinary_quit() {
    let (mut h, path) = app_for_update_restart("ready-quit");
    let root = std::env::temp_dir().join(format!("pdfcraft-update-ready-quit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let options = || OpenOptions::<PdfCraftSettings>::new(Location::Dir(root.clone()));
    let (store, _) = SettingsStore::open_with(options());
    h.state_mut().attach_settings(store);

    craft::quit::on_menu_event(&h.ctx, craft::quit::QUIT_MENU_ID);
    assert!(crate::support::step_until(&mut h, |h| close_requested(h)), "the ordinary quit closes the window");
    eframe::App::on_exit(h.state_mut(), None);

    let saved = h.state().settings_snapshot();
    assert!(saved.session.last_session.is_none(), "the reopen preference is off");
    let handoff = saved_session(&saved.session.update_session);
    assert_eq!(handoff.documents.len(), 1);
    assert_eq!(handoff.documents[0].path, path);
    assert_eq!(handoff.documents[0].view["page"], 3, "at the page it showed");
    let stored = std::fs::read_to_string(root.join("config.toml")).unwrap();
    assert!(stored.contains("update_session"), "the exit save wrote the handoff:\n{stored}");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap());
}

/// A handoff loaded from settings is kept by a save before it is reopened, so the next launch can
/// still reopen it; once `reopen_last_files` has taken it, no stale handoff is saved back.
#[test]
fn a_normal_save_keeps_an_unconsumed_handoff_and_drops_a_taken_one() {
    let handoff = session_json("/tmp/handoff.pdf", 2);
    let (mut settings, _) = import_json("{}");
    settings.session.update_session = Some(handoff.clone());

    let mut app = crate::control::new_app();
    app.apply_settings(&settings);
    assert_eq!(
        app.settings_snapshot().session.update_session.as_deref(),
        Some(handoff.as_str()),
        "a save before the handoff is reopened keeps it for that launch"
    );

    app.reopen_last_files(&[]);
    assert!(app.settings_snapshot().session.update_session.is_none(), "a save after reopen_last_files took it writes no stale handoff");
}

#[test]
fn settings_from_the_old_opt_in_leave_the_check_at_start_on() {
    let mut app = app_asking(source(Ok(None)));
    app.apply_settings(&import_json(r#"{"check_updates_at_start": false}"#).0);
    assert!(check_at_start_saved(&app), "a key of the removed option decides nothing");
    assert_ne!(app.settings_snapshot().layout.update_check_at_start, Some(false));
}

/// An app with an unsaved change to a form in a new temporary folder, which Save writes without
/// asking where; its update has installed and the check dialog says so. Returns the document's
/// path too.
fn app_with_unsaved_file(test: &str) -> (Harness<'static, PdfCraftApp>, PathBuf) {
    let (h, paths) = app_with_unsaved_files(test, 1);
    let path = paths.into_iter().next().expect("the app has its one file");
    (h, path)
}

/// [`app_with_unsaved_file`] with `count` copies of the form open, the last one edited and the
/// others clean: the edit lands in the front tab. Returns every document's path in tab order.
fn app_with_unsaved_files(test: &str, count: usize) -> (Harness<'static, PdfCraftApp>, Vec<PathBuf>) {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ui-updates-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = include_bytes!("../data/form.pdf").to_vec();
    let paths: Vec<PathBuf> = (0..count).map(|i| if i == 0 { dir.join("source.pdf") } else { dir.join(format!("source-{i}.pdf")) }).collect();
    for path in &paths {
        std::fs::write(path, &bytes).unwrap();
    }
    let opened = paths.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let updater = craft::update::updater::Updater::ready_for_tests(&pdfcraft_ui_egui::UPDATE_APP, "0.1.0", release("v99.0.0"), || Ok(()));
        let host = Arc::new(Host::builder(info()).build());
        let mut app = PdfCraftApp::with_host(host, services_asking(None).with_updater(updater));
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app
    });
    h.run_steps(2);
    let ctx = egui::Context::default();
    for path in &opened {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        h.state_mut().open_bytes(&ctx, &name, Some(path.to_string_lossy().into_owned()), bytes.clone()).unwrap();
    }
    let app = h.state_mut();
    assert!(app.apply_edit(&ctx, Edit::SetFieldValue { name: "name".into(), value: FieldValue::Text("Changed".into()) }));
    assert!(h.execute("help.check_updates"));
    settle(&mut h);
    assert!(h.state().dialogs.is_open::<UpdateCheckDialog>(), "the check's result is on screen");
    (h, opened)
}

/// Answers the open check dialog with Restart to Update, as its button does.
fn restart_to_update(h: &mut Harness<'static, PdfCraftApp>) {
    let dialog = h.state_mut().dialogs.get_mut::<UpdateCheckDialog>().expect("the check dialog is open");
    dialog.set_choice(CheckChoice::RestartToUpdate);
    let id = dialog.id();
    let ctx = h.ctx.clone();
    assert!(h.state_mut().dialogs.confirm_by_id(&ctx, id));
    h.run_steps(3);
}

/// Presses the button `label` of the question on screen: the last match, since the question draws
/// over the toolbar's own buttons.
fn press_in_the_question(h: &mut Harness<'static, PdfCraftApp>, label: &str) {
    h.query_all_by_label(label).last().unwrap_or_else(|| panic!("the question has a {label} button")).click();
    h.run_steps(3);
}

fn close_requested(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.output().viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)))
}

/// A ready update whose Restart to Update meets unsaved work asks about it first, and Cancel keeps
/// the app open with its document still unsaved.
#[test]
fn restart_to_update_with_unsaved_changes_asks_first_and_cancel_keeps_the_app() {
    let (mut h, path) = app_with_unsaved_file("cancel");
    restart_to_update(&mut h);
    assert!(!h.state().dialogs.is_open::<UpdateCheckDialog>(), "the result dialog closes");
    assert!(!h.state().dialogs.open_dialogs().is_empty(), "the unsaved-changes question is on the host");
    press_in_the_question(&mut h, "Cancel");
    assert!(h.state().dialogs.open_dialogs().is_empty(), "Cancel closes the question");
    assert!(!close_requested(&h), "Cancel keeps the app open");
    assert!(h.state().first_dirty().is_some(), "the change is still unsaved");
    // The update is still ready to install at the next process exit, so a later save carries the
    // handoff (Task 2's documented sticky flag), not an empty one.
    let saved = h.state().settings_snapshot();
    let handoff = saved_session(&saved.session.update_session);
    assert_eq!(handoff.documents.len(), 1, "Cancel keeps the handoff for the next exit");
    assert_eq!(handoff.documents[0].path, path.to_string_lossy(), "the file still open is the one remembered");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Saving at the question writes the edited file, and the app then quits.
#[test]
fn saving_at_the_restart_question_writes_the_file_and_quits() {
    let (mut h, path) = app_with_unsaved_file("save");
    restart_to_update(&mut h);
    assert!(!h.state().dialogs.open_dialogs().is_empty(), "the unsaved-changes question is on the host");
    let accept = "Save";
    h.query_all_by_label(accept).last().expect("the question has a Save/Yes button").click();
    let quit = crate::support::step_until(&mut h, |h| close_requested(h));
    assert!(quit, "the app quits once the document is saved");

    let mut reopened = crate::control::new_app();
    reopened.open_bytes(&egui::Context::default(), "source.pdf", Some(path.to_string_lossy().into_owned()), std::fs::read(&path).unwrap()).unwrap();
    let doc = reopened.session.get(reopened.views[0].id).unwrap();
    let name = doc.form.iter().find(|f| f.name == "name").and_then(|f| f.value.first().cloned());
    assert_eq!(name.as_deref(), Some("Changed"), "the change is in the file");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A dirty document keeps the handoff: the unsaved-changes question an update restart asks first
/// must not leave the next launch with nothing to reopen, and a clean open file is remembered too.
#[test]
fn an_update_restart_with_unsaved_changes_remembers_every_file() {
    let (mut h, paths) = app_with_unsaved_files("restart-dirty", 2);
    assert_eq!(paths.len(), 2);
    restart_to_update(&mut h);
    assert!(!h.state().dialogs.open_dialogs().is_empty(), "the unsaved-changes question is on the host");
    h.query_all_by_label("Don't save").last().expect("the question has a Don't save button").click();
    assert!(crate::support::step_until(&mut h, |h| close_requested(h)), "the app quits once the question is answered");

    let saved = h.state().settings_snapshot();
    let handoff = saved_session(&saved.session.update_session);
    let remembered: Vec<String> = handoff.documents.iter().map(|d| d.path.clone()).collect();
    let expected: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    assert_eq!(remembered, expected, "the edited file and the clean one open beside it are both remembered");
    assert_eq!(handoff.active.as_deref(), Some(expected[1].as_str()), "the edited file was in front");
    let _ = std::fs::remove_dir_all(paths[0].parent().unwrap());
}

/// An app with a five-page file open and a ready update, with Reopen the files… off.
fn app_for_update_restart(test: &str) -> (Harness<'static, PdfCraftApp>, String) {
    let dir = std::env::temp_dir().join(format!("pdfcraft-update-session-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("source.pdf");
    std::fs::write(&path, crate::support::fixtures::pdf_pages(5)).unwrap();
    let path = path.to_string_lossy().into_owned();
    let opened = path.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let updater = craft::update::updater::Updater::ready_for_tests(&pdfcraft_ui_egui::UPDATE_APP, "0.1.0", release("v99.0.0"), || Ok(()));
        let host = Arc::new(Host::builder(info()).build());
        let mut app = PdfCraftApp::with_host(host, services_asking(None).with_updater(updater));
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app
    });
    h.run_steps(2);
    h.state_mut().open_path(&opened);
    assert!(crate::support::step_until(&mut h, |h| h.state().views.len() == 1), "the file opens");
    h.state_mut().views[0].go_to_page(3);
    h.run_steps(2);
    assert!(!h.state().reopen_last_session, "the preference is off, as on a default Windows/Linux install");
    (h, path)
}

/// The session a settings snapshot carries as the update restart's handoff.
fn saved_session(text: &Option<String>) -> craft::platform::session::Session {
    let value: serde_json::Value = serde_json::from_str(text.as_deref().expect("a saved session")).expect("valid JSON");
    craft::platform::session::Session::from_json(&value)
}

/// The saved handoff as raw JSON. Unlike [`saved_session`], this does not pass it through
/// `Session::from_json`, which itself applies the document cap.
fn raw_saved_session(text: &Option<String>) -> serde_json::Value {
    serde_json::from_str(text.as_deref().expect("a saved session")).expect("valid JSON")
}

/// The settings text of one open document at `page`, in front.
fn session_json(path: &str, page: u64) -> String {
    serde_json::to_string(&craft::platform::session::Session {
        documents: vec![craft::platform::session::SessionDocument {
            path: path.to_string(),
            window: None,
            view: serde_json::json!({ "page": page }),
        }],
        active: Some(path.to_string()),
    })
    .unwrap()
}

/// The paths of the open tabs, in order.
fn open_paths(app: &PdfCraftApp) -> Vec<String> {
    app.views.iter().map(|v| app.session.get(v.id).and_then(|d| d.path.clone()).unwrap_or_default()).collect()
}

/// eframe's own storage is unused: PdfCraft persists its settings through its store, so the test
/// storage only needs to satisfy the trait.
struct NoStorage;

impl eframe::Storage for NoStorage {
    fn get_string(&self, _key: &str) -> Option<String> {
        None
    }

    fn set_string(&mut self, _key: &str, _value: String) {}

    fn remove_string(&mut self, _key: &str) {}

    fn flush(&mut self) {}
}

/// Answers the open check dialog with Restart to Update and runs frames one at a time until the
/// app asks to close, so the close is seen in the frame the update requests it.
fn restart_to_update_and_close(h: &mut Harness<'static, PdfCraftApp>) -> bool {
    let dialog = h.state_mut().dialogs.get_mut::<UpdateCheckDialog>().expect("the check dialog is open");
    dialog.set_choice(CheckChoice::RestartToUpdate);
    let id = dialog.id();
    let ctx = h.ctx.clone();
    assert!(h.state_mut().dialogs.confirm_by_id(&ctx, id));
    crate::support::step_until(h, |h| close_requested(h))
}

#[test]
fn an_update_restart_writes_the_open_file_and_page_even_with_the_preference_off() {
    let (mut h, path) = app_for_update_restart("write");
    assert!(h.execute("help.check_updates"));
    settle(&mut h);
    assert!(restart_to_update_and_close(&mut h), "the update restart closes the app");

    let saved = h.state().settings_snapshot();
    assert!(saved.session.last_session.is_none(), "the reopen preference is off");
    let handoff = saved_session(&saved.session.update_session);
    assert_eq!(handoff.documents.len(), 1);
    assert_eq!(handoff.documents[0].path, path);
    assert_eq!(handoff.documents[0].view["page"], 3);
    let _ = std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap());
}

/// The handoff an update restart leaves reopens at the next start even with the preference off, and
/// only once: the launch that reads it clears it from what it saves. Two files, the first in front,
/// so an implementation that brings every reopen to the front would leave the second one active.
#[test]
fn the_update_handoff_reopens_once_and_is_cleared() {
    let (mut h, path) = app_for_update_restart("read");
    let second = std::path::Path::new(&path).parent().unwrap().join("second.pdf");
    std::fs::write(&second, crate::support::fixtures::pdf_pages(4)).unwrap();
    let second = second.to_string_lossy().into_owned();
    h.state_mut().open_path(&second);
    assert!(crate::support::step_until(&mut h, |h| h.state().views.len() == 2), "the second file opens");
    h.state_mut().active = Some(0);
    h.state_mut().views[1].go_to_page(2);
    h.run_steps(2);

    assert!(h.execute("help.check_updates"));
    settle(&mut h);
    assert!(restart_to_update_and_close(&mut h), "the update restart closes the app");
    let settings = h.state().settings_snapshot();
    let handoff = saved_session(&settings.session.update_session);
    assert_eq!(handoff.documents.len(), 2, "both open files are remembered");
    assert_eq!(handoff.documents[0].view["page"], 3, "the first at its page");
    assert_eq!(handoff.documents[1].view["page"], 2, "the second at its page");
    assert_eq!(handoff.active.as_deref(), Some(path.as_str()), "the first tab was in front");

    let settings = std::sync::Arc::new(settings);
    let next = settings.clone();
    let mut h = inline_harness(move |app| {
        app.apply_settings(&next);
        app.reopen_last_files(&[]);
    });
    assert!(crate::support::step_until(&mut h, |h| h.state().views.len() == 2), "the handoff opens both files");
    assert_eq!(open_paths(h.state()), [path.clone(), second.clone()], "in tab order");
    assert_eq!(h.state().views[0].current(), 3, "the first at the page it showed");
    assert_eq!(h.state().views[1].current(), 2, "the second at the page it showed");
    assert_eq!(h.state().active, Some(0), "the handoff's first file is in front, not the last one opened");
    assert!(!h.state().reopen_last_session, "the preference is still off");
    assert!(h.state().settings_snapshot().session.update_session.is_none(), "the handoff is consumed once");

    // A second start from the same app state must not reopen it again: frames run so a queued open
    // would show.
    let saved = h.state().settings_snapshot();
    let mut later = inline_harness(move |app| {
        app.apply_settings(&saved);
        app.reopen_last_files(&[]);
    });
    later.run_steps(4);
    assert!(later.state().views.is_empty(), "nothing reopens on the next launch");
    let _ = std::fs::remove_dir_all(std::path::Path::new(&path).parent().unwrap());
}

/// The update handoff wins over a last session the preference would also reopen, and it takes the
/// last session with it, so a second call cannot fall through to the stale one.
#[test]
fn an_update_handoff_wins_over_a_saved_last_session() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-update-handoff-wins-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let handoff_path = dir.join("handoff.pdf");
    let stale_path = dir.join("stale.pdf");
    std::fs::write(&handoff_path, crate::support::fixtures::pdf_pages(5)).unwrap();
    std::fs::write(&stale_path, crate::support::fixtures::pdf_pages(2)).unwrap();
    let handoff_path = handoff_path.to_string_lossy().into_owned();
    let stale_path = stale_path.to_string_lossy().into_owned();
    let settings = PdfCraftSettings {
        layout: settings::Layout { reopen_last_session: Some(true), ..Default::default() },
        session: settings::Session { last_session: Some(session_json(&stale_path, 1)), update_session: Some(session_json(&handoff_path, 3)) },
        ..Default::default()
    };
    let mut h = inline_harness(move |app| {
        app.apply_settings(&settings);
        app.reopen_last_files(&[]);
    });
    assert!(crate::support::step_until(&mut h, |h| h.state().views.len() == 1), "the handoff opens its file");
    assert_eq!(open_paths(h.state()), vec![handoff_path.clone()], "the last session's file stays closed");
    assert_eq!(h.state().views[0].current(), 3, "at the handoff's page");
    assert!(h.state().last_session.documents.is_empty(), "taking the handoff takes the stale last session too");

    // A second call must not fall through to the stale last session.
    h.state_mut().reopen_last_files(&[]);
    h.run_steps(4);
    assert_eq!(h.state().views.len(), 1, "the last session cannot reopen later");
    let _ = std::fs::remove_dir_all(&dir);
}
