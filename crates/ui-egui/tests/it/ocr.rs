//! Scan & OCR ▸ Recognize text in the real shell (egui_kittest): the dialog, the run and its
//! result (skipped without the OCR models: `cargo xtask models`).

use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use pdfcraft_engine::ocr::{OcrPage, OcrSettings, PlacedWord};
use pdfcraft_engine::{AddedText, Edit, Session, export};
use pdfcraft_ui_egui::PdfCraftApp;

/// The app on a host whose jobs run at once and whose pickers answer from `files`.
fn app_on(files: Arc<ScriptedFiles>) -> PdfCraftApp {
    crate::support::test_app(crate::support::host_with(Arc::new(InlineJobs), files))
}

/// Sets a field of the open dialog as the user editing that control would.
fn set_field(h: &mut Harness<'_, PdfCraftApp>, field: &str, value: serde_json::Value) {
    let ctx = h.ctx.clone();
    // PLAN: assumed `OpenDialog::id` and `DialogHost::open_dialogs`/`set_json_field` as listed in the framework's `DialogHost`.
    let id = h.state().dialogs.open_dialogs().first().expect("the dialog is open").id;
    h.state_mut().dialogs.set_json_field(&ctx, id, field, value).unwrap();
    h.run_steps(2);
}

/// Presses OK of the open Recognize Text dialog.
fn confirm_recognize(h: &mut Harness<'_, PdfCraftApp>) {
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Recognize text").click();
    h.run_steps(3);
}

/// The text of the notice on screen.
fn notice(h: &Harness<'_, PdfCraftApp>) -> String {
    // PLAN: assumed `support::shown_notice(&Harness) -> Option<String>` (pdf-chrome-w9).
    crate::support::shown_notice(h).unwrap_or_default()
}

/// A one-page PDF that is only a picture of a sentence.
fn scan() -> Vec<u8> {
    let mut s = Session::new();
    let text = s.create_from_text("t", "Recognize these scanned words").unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap();
    s.create_from_images(&[("scan.png".into(), png)]).unwrap().to_vec()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn manage_languages_keeps_search_open_and_returns_to_the_pending_recognition() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(Arc::new(ScriptedFiles::new()));
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "scan.pdf", None, scan()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    set_field(&mut h, "skip_text_pages", serde_json::json!(false));
    h.get_by_role_and_label(Role::Button, "Manage Languages…").click();
    h.run_steps(3);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.get_by_role_and_label(Role::ComboBox, "Language").accesskit_node().is_disabled() {
        assert!(std::time::Instant::now() < deadline, "Tesseract discovery did not finish");
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.run_steps(2);
    }
    // The dialog settles its size over a few frames; click once it has.
    h.run();
    h.get_by_role_and_label(Role::ComboBox, "Language").click();
    h.run_steps(3);
    for letter in ["G", "e", "r", "m", "a", "n"] {
        h.get_by_label("Language Search").type_text(letter);
        h.run_steps(2);
    }
    h.get_by_label("German").click();
    h.run_steps(2);
    h.get_by_label("Done").click();
    h.run_steps(3);
    let parent =
        h.state().dialogs.get_by_id::<craft::ui::patterns::form_dialogs::HostedParamDialog>(craft::ui::dialog::dialog_id("ocr.recognize")).unwrap();
    assert_eq!(parent.fields().bool("skip_text_pages"), Some(false));
}

/// Waits, running frames, until `ready` holds (work runs on worker threads).
#[cfg(not(target_arch = "wasm32"))]
fn wait_for(h: &mut Harness<'_, PdfCraftApp>, what: &str, ready: impl Fn(&Harness<'_, PdfCraftApp>) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !ready(h) {
        assert!(std::time::Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.run_steps(2);
    }
}

/// An ocrs pack named `name` in `dir`: both model files hold "abc", whose SHA-256 the manifest
/// lists, so the pack checks and can be named as an engine (it is never loaded here).
#[cfg(not(target_arch = "wasm32"))]
fn ocrs_pack(dir: &std::path::Path, name: &str) {
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let (d, r) = (pdfcraft_engine::ocr::DETECTION_MODEL, pdfcraft_engine::ocr::RECOGNITION_MODEL);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(d), b"abc").unwrap();
    std::fs::write(dir.join(r), b"abc").unwrap();
    let manifest = format!("name = {name}\nengine = ocrs\nlanguages = en\nsha256 = {d} {abc}\nsha256 = {r} {abc}\n");
    std::fs::write(dir.join("pdfcraft-ocr-model.txt"), manifest).unwrap();
}

/// Manage OCR Models, from Recognize Text: a pack installs from a folder the user picks into the
/// OCR pack folder, is listed with its size, becomes the default model (which Recognize Text
/// shows and recognition is given), and is removed with the space it took; removing the default
/// puts the built-in engine back as the default.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn manage_ocr_models_installs_a_pack_makes_it_the_default_and_removes_it() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let base = std::env::temp_dir().join(format!("pdfcraft-ui-ocr-manage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (source, packs) = (base.join("download").join("latin"), base.join("packs"));
    ocrs_pack(&source, "latin");
    std::fs::create_dir_all(&packs).unwrap();
    let before = pdfcraft_engine::ocr::addons::pack_sources();
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![source.clone()])]));
    let pack_folder = packs.to_string_lossy().into_owned();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 2400.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(files);
        app.ocr_draft.launcher_packs = false;
        app.ocr_draft.pack_folder = Some(pack_folder);
        app.open_bytes(&cc.egui_ctx, "scan.pdf", None, scan()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    let open_models = |h: &mut Harness<'_, PdfCraftApp>| {
        h.get_by_role_and_label(Role::Button, "Manage OCR Models…").click();
        h.run_steps(3);
        wait_for(h, "listing the models", |h| h.query_by_label("Install from Folder…").is_some_and(|b| !b.accesskit_node().is_disabled()));
    };
    open_models(&mut h);
    // Never this machine's own packs: with the launcher's packs off, only the test's folders.
    assert!(h.query_by_label_contains("ArtCraft Launcher's shared folder").is_none(), "the shared folder is not offered");
    h.get_by_label("Install from Folder…").click();
    h.run_steps(3);
    wait_for(&mut h, "the install", |h| h.query_by_label_contains("Installed latin").is_some());
    assert!(packs.join("latin").join("pdfcraft-ocr-model.txt").is_file(), "installed into the OCR pack folder under its name");
    assert!(source.exists(), "the picked folder is copied, not moved");
    wait_for(&mut h, "the list to show the pack", |h| h.query_by_label("Use by Default").is_some());
    h.get_by_label("Use by Default").click();
    h.run_steps(2);
    wait_for(&mut h, "the languages part to finish", |h| !h.get_by_label("Done").accesskit_node().is_disabled());
    h.get_by_label("Done").click();
    h.run_steps(3);
    assert_eq!(h.state().ocr_draft.model.as_deref(), Some("latin"));
    assert_eq!(h.state().ocr_draft.settings().model.as_deref(), Some("latin"), "recognition is given the default model");
    h.get_by_label("latin"); // Recognize Text shows the default

    open_models(&mut h);
    h.get_by_label("Remove…").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Remove").click();
    h.run_steps(2);
    wait_for(&mut h, "the removal", |h| h.query_by_label_contains("Removed latin, freeing").is_some());
    assert!(!packs.join("latin").exists());
    wait_for(&mut h, "the languages part to finish", |h| !h.get_by_label("Done").accesskit_node().is_disabled());
    h.get_by_label("Done").click();
    h.run_steps(3);
    assert_eq!(h.state().ocr_draft.model, None, "removing the default model puts the built-in engine back");
    // The control channel's ui.set sets the same default.
    let ctx = h.ctx.clone();
    h.state_mut().set_option(&ctx, "ocr-model", "latin").unwrap();
    assert_eq!(h.state().ocr_draft.model.as_deref(), Some("latin"));
    h.state_mut().set_option(&ctx, "ocr-model", "").unwrap();
    assert_eq!(h.state().ocr_draft.model, None);
    pdfcraft_engine::ocr::set_pack_sources(before);
    let _ = std::fs::remove_dir_all(&base);
}

/// Manage OCR Models installs a single Tesseract `.traineddata` file: it asks which language the
/// file reads (Install waits for an answer), then installs it as a pack under that language's
/// Tesseract code, with a manifest this app wrote that lists the file's SHA-256.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn manage_ocr_models_installs_a_tesseract_model_file_for_the_language_picked() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let base = std::env::temp_dir().join(format!("pdfcraft-ui-ocr-traineddata-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let packs = base.join("packs");
    std::fs::create_dir_all(&packs).unwrap();
    // A name that points to no language, so the language is chosen here.
    let file = base.join("community-best.traineddata");
    let mut data = 1i32.to_le_bytes().to_vec();
    data.extend_from_slice(&[0; 8]);
    data.extend_from_slice(b"tamil language data");
    std::fs::write(&file, &data).unwrap();
    let before = pdfcraft_engine::ocr::addons::pack_sources();
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![file.clone()])]));
    let pack_folder = packs.to_string_lossy().into_owned();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 2400.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(files);
        app.ocr_draft.launcher_packs = false;
        app.ocr_draft.pack_folder = Some(pack_folder);
        app.open_bytes(&cc.egui_ctx, "scan.pdf", None, scan()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Manage OCR Models…").click();
    h.run_steps(3);
    let ready = |h: &Harness<'_, PdfCraftApp>| h.query_by_label("Install a Tesseract Model File…").is_some_and(|b| !b.accesskit_node().is_disabled());
    wait_for(&mut h, "listing the models", ready);
    h.get_by_label("Install a Tesseract Model File…").click();
    h.run_steps(3);
    wait_for(&mut h, "the language question", |h| h.query_by_role_and_label(Role::ComboBox, "Model language").is_some());
    assert!(h.get_by_role_and_label(Role::Button, "Install").accesskit_node().is_disabled(), "Install waits for the language");
    assert!(std::fs::read_dir(&packs).unwrap().next().is_none(), "nothing is installed before the language is chosen");
    h.get_by_role_and_label(Role::ComboBox, "Model language").click();
    h.run_steps(3);
    for letter in ["T", "a", "m", "i", "l"] {
        h.get_by_label("Model language Search").type_text(letter);
        h.run_steps(2);
    }
    h.get_by_label("Tamil").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Install").click();
    h.run_steps(3);
    wait_for(&mut h, "the install", |h| h.query_by_label_contains("Installed community-best").is_some());
    let pack = packs.join("community-best");
    assert_eq!(std::fs::read(pack.join("tam.traineddata")).unwrap(), data, "installed under the Tesseract code of the language picked");
    let found = pdfcraft_engine::ocr::addons::discover_ocr_models(std::slice::from_ref(&packs));
    let model = found.by_name("community-best").expect("listed as a pack");
    assert!(model.verify().is_ok(), "the manifest this app wrote checks");
    assert_eq!(model.languages(), ["ta"]);
    assert!(file.exists(), "the picked file is copied, not moved");
    pdfcraft_engine::ocr::set_pack_sources(before);
    let _ = std::fs::remove_dir_all(&base);
}

/// The install buttons, the result of an action and the Replace/Remove questions stay above the
/// models scroll area's edge (where the Tesseract languages start), and a question takes the
/// keyboard focus (storytold/pdfcraft#9450).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn manage_ocr_models_keeps_install_controls_results_and_prompts_above_the_scroll_area() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let base = std::env::temp_dir().join(format!("pdfcraft-ui-ocr-reveal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (source, packs) = (base.join("download").join("latin"), base.join("packs"));
    ocrs_pack(&source, "latin");
    // More packs than the scroll area shows at this window size, so the list surely scrolls.
    for name in ["alpha", "beta", "gamma", "delta"] {
        ocrs_pack(&packs.join(name), name);
    }
    let before = pdfcraft_engine::ocr::addons::pack_sources();
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![source.clone()]), Picked::Paths(vec![source.clone()])]));
    let pack_folder = packs.to_string_lossy().into_owned();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 1400.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(files);
        app.ocr_draft.launcher_packs = false;
        app.ocr_draft.pack_folder = Some(pack_folder);
        app.open_bytes(&cc.egui_ctx, "scan.pdf", None, scan()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Manage OCR Models…").click();
    h.run_steps(3);
    wait_for(&mut h, "listing the models", |h| h.query_by_label("Install from Folder…").is_some_and(|b| !b.accesskit_node().is_disabled()));
    // The languages heading is the first thing under the models area: anything above it is in view.
    let edge = h.get_by_label("Tesseract languages").rect();
    let install = h.get_by_label("Install from Folder…").rect();
    assert!(install.bottom() < edge.top(), "the install buttons are not cut off by the scroll area: {install:?} is above {edge:?}");

    // A finished install leaves its result where it can be read.
    h.get_by_label("Install from Folder…").click();
    h.run_steps(3);
    wait_for(&mut h, "the install", |h| h.query_by_label_contains("Installed latin").is_some());
    let edge = h.get_by_label("Tesseract languages").rect();
    let message = h.query_by_label_contains("Installed latin").unwrap().rect();
    assert!(message.bottom() < edge.top(), "the install result is not below the scroll area's edge: {message:?} is above {edge:?}");

    // Installing a name that is taken asks to replace, in view and with the button focused.
    wait_for(&mut h, "the list again", |h| h.query_by_label("Install from Folder…").is_some_and(|b| !b.accesskit_node().is_disabled()));
    h.get_by_label("Install from Folder…").click();
    h.run_steps(3);
    wait_for(&mut h, "the replace question", |h| h.query_by_label("Replace").is_some());
    h.run_steps(2);
    let edge = h.get_by_label("Tesseract languages").rect();
    let replace = h.get_by_role_and_label(Role::Button, "Replace");
    assert!(replace.rect().bottom() < edge.top(), "the replace question is in view: {:?} is above {edge:?}", replace.rect());
    assert!(replace.is_focused(), "Replace takes the keyboard focus");
    h.get_by_label("Keep the Installed One").click();
    h.run_steps(2);

    // Remove asks first, in view and with its button focused too.
    wait_for(&mut h, "the remove buttons", |h| h.query_all_by_label("Remove…").next().is_some_and(|b| !b.accesskit_node().is_disabled()));
    h.query_all_by_label("Remove…").next().expect("a removable pack").click();
    h.run_steps(2);
    let edge = h.get_by_label("Tesseract languages").rect();
    let remove = h.get_by_role_and_label(Role::Button, "Remove");
    assert!(remove.rect().bottom() < edge.top(), "the remove question is in view: {:?} is above {edge:?}", remove.rect());
    assert!(remove.is_focused(), "Remove takes the keyboard focus");
    h.get_by_label("Keep It").click();
    h.run_steps(2);

    pdfcraft_engine::ocr::set_pack_sources(before);
    let _ = std::fs::remove_dir_all(&base);
}

/// A pack folder this app can't write to is stated, and its Remove is greyed out with the reason.
#[cfg(unix)]
#[test]
fn a_pack_folder_that_cannot_be_written_greys_out_remove_and_says_why() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    use std::os::unix::fs::PermissionsExt as _;
    let base = std::env::temp_dir().join(format!("pdfcraft-ui-ocr-locked-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let packs = base.join("packs");
    ocrs_pack(&packs.join("latin"), "latin");
    std::fs::set_permissions(&packs, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(packs.join("probe"), b"").is_ok() {
        let _ = std::fs::remove_file(packs.join("probe"));
        std::fs::set_permissions(&packs, std::fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: running as a user who can write anywhere");
        return;
    }
    let before = pdfcraft_engine::ocr::addons::pack_sources();
    let pack_folder = packs.to_string_lossy().into_owned();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 2400.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(Arc::new(ScriptedFiles::new()));
        app.ocr_draft.launcher_packs = false;
        app.ocr_draft.pack_folder = Some(pack_folder);
        app.open_bytes(&cc.egui_ctx, "scan.pdf", None, scan()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Manage OCR Models…").click();
    h.run_steps(3);
    wait_for(&mut h, "listing the models", |h| h.query_by_label("Remove…").is_some());
    let greyed = h.get_by_label("Remove…").accesskit_node().is_disabled();
    let stated = h.query_by_label_contains("This app can't write here").is_some();
    std::fs::set_permissions(&packs, std::fs::Permissions::from_mode(0o755)).unwrap();
    pdfcraft_engine::ocr::set_pack_sources(before);
    let _ = std::fs::remove_dir_all(&base);
    assert!(greyed, "Remove is greyed out");
    assert!(stated, "the folder is said to be read-only");
}

#[test]
fn recognize_text_dialog_adds_searchable_text() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    h.get_by_label("Document language");
    h.get_by_label("Output");
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    confirm_recognize(&mut h);
    h.run_steps(3);
    assert!(h.state().ocr_run.is_none(), "finished");
    let toast = notice(&h);
    assert!(toast.starts_with("Recognized ") && toast.contains("on 1 page"), "{toast}");
    let app = h.state();
    let id = app.active_ids().unwrap().1;
    assert_eq!(app.session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// An online service in Recognize Text: chosen by name, it greys out the local engine rows, and OK
/// stays off until it has a key; with one, the dialog names the host the pages go to. OK is never
/// pressed here: nothing is sent.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn recognize_text_reads_online_only_with_a_key_and_says_where_pages_go() {
    use pdfcraft_engine::ocr::online::{self, Service};
    if online::key_source(Service::Cohere).is_some() {
        eprintln!("skipped: a Cohere key is already set in this environment");
        return;
    }
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 1400.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = app_on(Arc::new(ScriptedFiles::new()));
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    set_field(&mut h, "online", serde_json::json!("cohere"));
    let ok = |h: &Harness<'_, PdfCraftApp>| h.get_by_role_and_label(egui::accesskit::Role::Button, "Recognize text").accesskit_node().is_disabled();
    assert!(ok(&h), "no key: OK is off");
    assert!(h.query_by_label_contains("PDFCRAFT_COHERE_API_KEY").is_some(), "the dialog says how to give a key");
    online::set_session_key(Service::Cohere, Some("test-only-key")).unwrap();
    h.run_steps(2);
    let enabled = !ok(&h);
    let named = h.query_by_label_contains("api.cohere.com").is_some();
    online::set_session_key(Service::Cohere, None).unwrap();
    assert!(enabled, "with a key OK can start the run");
    assert!(named, "the dialog names the host the pages go to");
    assert!(h.query_by_label_contains("test-only-key").is_none(), "the key is never shown");
}

#[test]
fn recognize_text_in_multiple_files_writes_searchable_copies() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-ui-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The folder pick is answered by the script; the copies are written through the host's files.
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![dir.clone()])]));
    let service = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(service);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app
        }
    });
    h.run_steps(2);
    let ctx_h = h.ctx.clone();
    h.state_mut().use_files(&ctx_h, pdfcraft_ui_egui::FilePurpose::Ocr, vec![("one.pdf".into(), scan()), ("two.pdf".into(), scan())]);
    h.run_steps(4);
    assert!(h.state().ocr_batch.is_none(), "finished");
    let toast = notice(&h);
    assert!(toast.starts_with("Recognized ") && toast.ends_with("in 2 files"), "{toast}");
    for name in ["one.pdf", "two.pdf"] {
        let bytes = files.file(&dir.join(name)).expect("the copy was written");
        assert!(bytes.len() > scan().len(), "an incremental update was appended");
    }
}

/// #1028: "Also recognize pages that already have text" reads a picture on a page that has its own
/// text, without adding that text a second time.
#[test]
fn recognize_text_can_read_pictures_on_pages_with_text() {
    let hybrid = {
        let mut s = Session::new();
        let id = s.open("scan.pdf", None, std::sync::Arc::new(scan()), None).unwrap();
        let (w, h) = {
            let p = &s.get(id).unwrap().info.pages[0];
            (p.width as f64, p.height as f64)
        };
        let note =
            AddedText { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], text: "Invoice reference 4711".into(), size: 18.0, ..Default::default() };
        s.apply(id, Edit::AddText { page: 0, text: note }).unwrap();
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "hybrid.pdf", None, hybrid).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.recognize"));
    h.run_steps(2);
    assert!(h.state().ocr_draft.settings().skip_text_pages, "pages with text are skipped by default");
    // The draft takes the dialog's values when it is confirmed.
    set_field(&mut h, "skip_text_pages", serde_json::json!(false));
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    confirm_recognize(&mut h);
    h.run_steps(3);
    assert!(!h.state().ocr_draft.settings().skip_text_pages, "the confirmed choice reached the draft");
    assert!(h.state().ocr_run.is_none(), "finished");
    let toast = notice(&h);
    assert!(toast.starts_with("Recognized ") && toast.ends_with("on 1 page"), "{toast}");
    let app = h.state();
    let id = app.active_ids().unwrap().1;
    let doc = app.session.get(id).unwrap();
    assert_eq!(doc.can_undo(), Some("Recognize text"));
    let mut r = pdfcraft_render::PageRenderer::new(doc.bytes.clone(), Default::default());
    let text = r.render(pdfcraft_render::RenderRequest { page: 0, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
    let text = text.text.unwrap().plain_text().to_lowercase();
    assert_eq!((text.matches("invoice").count(), text.matches("scanned").count()), (1, 1), "{text}");
}

/// Edit text & images on a scanned page: an OCR word (invisible text over the scan) opens for
/// editing on a click, stays open when the pointer leaves it, and its editor hides the scanned
/// word instead of showing it through.
#[test]
fn an_ocr_word_opens_for_editing_and_stays_open() {
    use pdfcraft_engine::ocr::PlacedWord;
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            let id = app.views[0].id;
            let ph = app.session.get(id).unwrap().info.pages[0].height as f64;
            let words = vec![PlacedWord {
                text: "Recognize".into(),
                origin: [72.0, ph - 100.0],
                across: [80.0, 0.0],
                up: [0.0, 14.0],
                confidence: None,
                source: "ocrs".into(),
            }];
            app.session.apply(id, Edit::AddOcrText { page: 0, words }).unwrap();
            app.set_option(&egui::Context::default(), "zoom", "100").unwrap();
            assert!(app.execute(&egui::Context::default(), "edit.edit_text"));
            app
        }
    });
    crate::support::settle(&mut h);
    let (r, k) = {
        let app = h.state();
        let d = app.session.get(app.views[0].id).unwrap();
        assert!(d.text_blocks(0).first().is_some_and(|b| b.invisible));
        let r = app.views[0].page_screen_rect(0).unwrap();
        (r, r.width() / d.info.pages[0].width)
    };
    // The word, 100 pt from the top of the page.
    let p = r.min + egui::vec2(100.0, 93.0) * k;
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run_steps(4);
    let opened = |h: &Harness<'_, PdfCraftApp>| h.state().views[0].session.line_editor.as_ref().map(|e| e.text.clone());
    assert_eq!(opened(&h).as_deref(), Some("Recognize"));
    assert!(h.state().views[0].session.image_selection.is_none(), "the scan under the word isn't selected");
    h.hover_at(r.min + egui::vec2(300.0, 400.0) * k);
    h.run_steps(4);
    assert_eq!(opened(&h).as_deref(), Some("Recognize"), "moving the pointer away keeps the word open");
}

fn edit_harness(pdf: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = app_on(Arc::new(ScriptedFiles::new()));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf).unwrap();
            app
        }
    });
    h.run_steps(4);
    h
}

/// Like Acrobat's "Converting scanned page to Editable Text and Images": turning Edit on for a
/// scanned page recognizes its words first (one undoable "Recognize text" step), once. Undoing it
/// is not undone again by the next frame.
#[test]
fn editing_a_scanned_page_recognizes_its_text_first_and_only_once() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut h = edit_harness(scan());
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "nothing is recognized before Edit");
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert!(h.state().ocr_run.is_none(), "finished");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
    // Undo takes the text layer away and Edit does not put it back.
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "recognized only once per page");
}

/// The Edit tab (its tool panel) turns Edit on without picking Edit text & images, and Acrobat's
/// conversion happens there too.
#[test]
fn the_edit_panel_recognizes_a_scanned_page_too() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut h = edit_harness(scan());
    let id = h.state().active_ids().unwrap().1;
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None);
    h.set_option("tool", "edit").unwrap();
    h.run_steps(4);
    assert!(h.state().ocr_run.is_none(), "finished");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// A scan with only a comment (a text box) over it is still a scan: Edit reads the picture. The
/// comment's own words are not read into the layer, and it counts as no page text.
#[test]
fn editing_a_scan_with_a_comment_over_it_recognizes_the_picture() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let with_comment = {
        let mut s = Session::new();
        let id = s.open("scan.pdf", None, std::sync::Arc::new(scan()), None).unwrap();
        let (w, h) = {
            let p = &s.get(id).unwrap().info.pages[0];
            (p.width as f64, p.height as f64)
        };
        let shape = pdfcraft_engine::Shape::TextBox { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], font_size: 18.0 };
        let style = pdfcraft_engine::Style::default_for(&shape);
        let note = pdfcraft_engine::NewAnnotation { page: 0, shape, style, contents: "Invoice reference 4711".into(), author: "Test".into() };
        s.apply(id, Edit::AddAnnotation(note)).unwrap();
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = edit_harness(with_comment);
    let id = h.state().active_ids().unwrap().1;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// A born-digital page with a full-page background picture and real text (a flyer, a slide
/// export) must not change just because Edit is turned on (maintainer review of #1609).
#[test]
fn editing_a_page_with_text_over_a_background_picture_changes_nothing() {
    let hybrid = {
        let mut s = Session::new();
        let id = s.open("scan.pdf", None, std::sync::Arc::new(scan()), None).unwrap();
        let (w, h) = {
            let p = &s.get(id).unwrap().info.pages[0];
            (p.width as f64, p.height as f64)
        };
        let note =
            AddedText { rect: [w * 0.1, h * 0.75, w * 0.9, h * 0.85], text: "Invoice reference 4711".into(), size: 18.0, ..Default::default() };
        s.apply(id, Edit::AddText { page: 0, text: note }).unwrap();
        s.save_bytes(id).unwrap().to_vec()
    };
    let mut h = edit_harness(hybrid);
    let id = h.state().active_ids().unwrap().1;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(6);
    assert!(h.state().ocr_run.is_none());
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "nothing was recognized or marked modified");
    assert!(!h.state().session.get(id).unwrap().dirty, "the file is not marked modified");
    // And Edit says nothing about recognizing: no progress, no "0 words ... already had text".
    let toast = notice(&h);
    assert!(!toast.contains("ecogniz") && !toast.contains("already had text"), "{toast:?}");
}

/// A page that is not a scan when Edit looks at it is looked at again after the document changes:
/// adding a picture of text that covers it turns it into a scan, and Edit then reads it (and does
/// so once).
#[test]
fn a_page_that_becomes_a_scan_while_edit_is_on_is_recognized() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let png = {
        let mut s = Session::new();
        let text = s.create_from_text("t", "Recognize these scanned words").unwrap();
        let id = s.open("text.pdf", None, text, None).unwrap();
        export::Exporter::new(s.get(id).unwrap()).png(0, 150.0).unwrap()
    };
    let blank = Session::new().create_blank(595.0, 842.0, 1).unwrap().to_vec();
    let mut h = edit_harness(blank);
    let id = h.state().active_ids().unwrap().1;
    assert!(h.execute("edit.edit_text"));
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), None, "a blank page is no scan: nothing happened");
    // The same page, now with a picture of text over all of it.
    h.state_mut()
        .session
        .apply(id, Edit::AddImage { page: 0, rect: Some([0.0, 0.0, 595.0, 842.0]), name: "scan.png".into(), bytes: std::sync::Arc::new(png) })
        .unwrap();
    h.run_steps(6);
    assert!(h.state().ocr_run.is_none(), "finished");
    assert_eq!(h.state().session.get(id).unwrap().can_undo(), Some("Recognize text"));
}

/// Edit changes the document only while the user is editing: not in Read mode (which leaves the Edit
/// tool picked), and not beneath a dialog. The page is recognized once those are gone.
#[test]
fn edit_recognizes_a_scan_only_outside_read_mode_and_beneath_no_dialog() {
    if !pdfcraft_engine::ocr::available() {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut h = edit_harness(scan());
    let id = h.state().active_ids().unwrap().1;
    let undo = |h: &Harness<'static, PdfCraftApp>| -> Option<String> { h.state().session.get(id).unwrap().can_undo().map(String::from) };
    // Read mode with the Edit tool still picked.
    assert!(h.execute("edit.edit_text"));
    h.set_option("mode", "read").unwrap();
    h.run_steps(5);
    assert_eq!(undo(&h), None, "not in Read mode");
    // A dialog over the window.
    h.set_option("mode", "edit").unwrap();
    assert!(h.execute("tools.js_console"));
    h.run_steps(5);
    assert_eq!(undo(&h), None, "not beneath a dialog");
    // Both gone: it is read now.
    h.key_press(egui::Key::Escape);
    h.run_steps(5);
    assert_eq!(undo(&h).as_deref(), Some("Recognize text"));
}

/// A placed word the review can hold (its box sits where a real one would).
fn placed(text: &str, confidence: f32) -> PlacedWord {
    PlacedWord { text: text.into(), origin: [40.0, 40.0], across: [50.0, 0.0], up: [0.0, 12.0], confidence: Some(confidence), source: "ocrs".into() }
}

/// The OCR Verify screen (Scan & OCR ▸ Correct recognized text) in the real shell: every
/// control is live, the keyboard walks the uncertain words, the inspector removes and restores
/// through clicks, and Accept applies the review as one undoable step. The recognition is
/// loaded directly, so this runs without the OCR models.
#[test]
fn ocr_verify_screen_controls_keyboard_and_accept() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.correct"));
    h.run_steps(3);
    // The screen's controls are all present (no dead controls).
    h.get_by_label("Run OCR");
    h.get_by_label("Reject");
    h.get_by_label("Next uncertain");
    h.get_by_label("Previous uncertain");
    h.get_by_label("Page verified");
    h.get_by_label("Exit");
    use pdfcraft_ui_egui::Phase;
    assert_eq!(h.state().ocr_verify.phase, Phase::Idle);
    // The guards hold in the real UI: Reject outside ReviewReady is ignored, not acted on.
    h.get_by_label("Reject").click();
    h.run_steps(2);
    assert_eq!(h.state().ocr_verify.phase, Phase::Idle);
    // A recognition result, as the worker would deliver it.
    {
        let app = h.state_mut();
        let id = app.active_ids().unwrap().1;
        let job = app.session.ocr_job(id, &[0], OcrSettings::default()).unwrap();
        let page =
            OcrPage { already_on_page: 0, page: 0, words: vec![placed("Helo", 40.0), placed("wrold", 95.0)], skipped: None, notes: Vec::new() };
        app.ocr_verify.load(id, job.guard.clone(), vec![page]);
    }
    h.run_steps(3);
    assert_eq!(h.state().ocr_verify.phase, Phase::ReviewReady);
    // F8 walks to the Low-band word; the inspector shows it.
    h.key_press(egui::Key::F8);
    h.run_steps(2);
    assert_eq!(h.state().ocr_verify.selected, Some((0, 0)));
    h.get_by_label("Remove").click();
    h.run_steps(2);
    assert!(h.state().ocr_verify.is_removed((0, 0)), "Remove strikes the word out");
    h.get_by_label("Restore").click();
    h.run_steps(2);
    assert!(!h.state().ocr_verify.is_removed((0, 0)), "Restore brings it back");
    // Ctrl+T marks the page reviewed (the checkbox flips).
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::T);
    h.run_steps(2);
    assert!(h.state().ocr_verify.review.verified_pages.contains(&0), "Ctrl+T marks the page verified");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::T);
    h.run_steps(2);
    assert!(!h.state().ocr_verify.review.verified_pages.contains(&0));
    // Accept applies the whole review as ONE undoable step on the open document.
    h.get_by_label("Accept").click();
    h.run_steps(3);
    assert_eq!(h.state().ocr_verify.phase, Phase::Idle, "a successful accept ends the review");
    let app = h.state();
    let id = app.active_ids().unwrap().1;
    assert_eq!(app.session.get(id).unwrap().can_undo(), Some("Recognize text"));
    let toast = notice(&h);
    assert!(toast.contains("one undoable step"), "{toast}");
}

/// F8 with nothing to review is a no-op: the walk never invents a selection. The recognition is
/// loaded directly (no models needed).
#[test]
fn ocr_verify_screen_empty_walk() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::control::new_app();
            app.open_bytes(&egui::Context::default(), "scan.pdf", None, scan()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("ocr.correct"));
    h.run_steps(3);
    {
        let app = h.state_mut();
        let id = app.active_ids().unwrap().1;
        let job = app.session.ocr_job(id, &[0], OcrSettings::default()).unwrap();
        let page = OcrPage { already_on_page: 0, page: 0, words: vec![placed("Fine", 95.0)], skipped: None, notes: Vec::new() };
        app.ocr_verify.load(id, job.guard.clone(), vec![page]);
    }
    h.run_steps(3);
    // Nothing asks for review: F8 selects nothing instead of wrapping into an error.
    h.key_press(egui::Key::F8);
    h.run_steps(2);
    assert_eq!(h.state().ocr_verify.selected, None);
}
