//! Export a PDF ▸ Image and Text from the real shell (egui_kittest).

use std::path::Path;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{ManualJobs, Picked, ScriptedFiles};
use craft::settings::{Location, OpenOptions, SettingsStore};
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::HostedParamDialog;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::settings::{PdfCraftSettings, import_json};
use serde_json::json;

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 100] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

#[test]
fn export_dialogs_write_images_and_text() {
    let files = Arc::new(ScriptedFiles::answering((0..3).map(|_| Picked::Paths(vec!["/out".into()]))));
    let jobs = Arc::new(ManualJobs::new());
    let host = crate::support::host_with(jobs.clone(), files.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(host);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
            app
        }
    });
    h.run_steps(4);
    assert!(h.execute("export.image"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Export to Image");
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    let first = files.file(Path::new("/out/doc_page_1.png")).expect("page 1 written");
    let second = files.file(Path::new("/out/doc_page_2.png")).expect("page 2 written");
    assert_ne!(first, second, "one file per page");
    h.get_by_label_contains("Exported 2 images");
    assert!(h.execute("export.text"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert!(files.file(Path::new("/out/doc.txt")).is_some());
    // Export all images: this document has none, and says so.
    assert!(h.execute("export.all_images"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Export All Images");
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    h.get_by_label_contains("Exported 0 images");
}

#[test]
fn export_image_resolution_prefs_round_trip() {
    let root = std::env::temp_dir().join(format!("pdfcraft-export-dpi-prefs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    // Missing key keeps the 150 ppi default (empty settings, legacy JSON, empty config.toml).
    let mut fresh = crate::support::test_app(crate::support::host());
    fresh.apply_settings(&PdfCraftSettings::default());
    assert_eq!(fresh.export_draft.dpi, 150.0);
    fresh.apply_settings(&import_json("{}").0);
    assert_eq!(fresh.export_draft.dpi, 150.0);
    let empty_dir = root.join("empty");
    std::fs::create_dir_all(&empty_dir).unwrap();
    let (empty_store, _) = SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(empty_dir)));
    fresh.apply_settings(empty_store.get());
    assert_eq!(fresh.export_draft.dpi, 150.0);

    // Out-of-range or unoffered values fall back to the default.
    for bad in [0.0, -96.0, 50.0, 100.0, 1200.0, f64::NAN, f64::INFINITY] {
        let mut app = crate::support::test_app(crate::support::host());
        let mut settings = PdfCraftSettings::default();
        settings.behavior.export_image_dpi = Some(bad);
        app.apply_settings(&settings);
        assert_eq!(app.export_draft.dpi, 150.0, "invalid dpi {bad} must keep default");
    }
    for bad_json in [r#"{"export_image_dpi": "96"}"#, r#"{"export_image_dpi": 999}"#] {
        let mut app = crate::support::test_app(crate::support::host());
        app.apply_settings(&import_json(bad_json).0);
        assert_eq!(app.export_draft.dpi, 150.0, "{bad_json} must keep default");
    }

    // Valid offered resolutions round-trip through config.toml and legacy JSON.
    for dpi in [72.0, 96.0, 300.0, 600.0] {
        let mut app = crate::support::test_app(crate::support::host());
        app.export_draft.dpi = dpi;
        let saved = app.settings_snapshot();
        assert_eq!(saved.behavior.export_image_dpi, Some(dpi));

        let dir = root.join(format!("dpi-{}", dpi as u32));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut store, _) = SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(dir.clone())));
        store.set(saved);
        store.flush().unwrap();

        let (reopened, _) = SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(dir)));
        let mut restored = crate::support::test_app(crate::support::host());
        restored.apply_settings(reopened.get());
        assert_eq!(restored.export_draft.dpi, dpi);
    }

    let mut from_legacy = crate::support::test_app(crate::support::host());
    from_legacy.apply_settings(&import_json(r#"{"export_image_dpi": 96}"#).0);
    assert_eq!(from_legacy.export_draft.dpi, 96.0);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn export_image_remembers_resolution_across_restarts() {
    let root = std::env::temp_dir().join(format!("pdfcraft-export-dpi-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec!["/out".into()])]));
    let jobs = Arc::new(ManualJobs::new());
    let host = crate::support::host_with(jobs.clone(), files.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
        app
    });
    h.run_steps(4);

    // Changing the resolution in the dialog without confirming must not overwrite the saved default.
    assert!(h.execute("export.image"));
    h.run_steps(2);
    let export_id = dialog_id("export.image");
    assert_eq!(h.state().dialogs.get_by_id::<HostedParamDialog>(export_id).expect("Export to Image dialog open").fields().text("dpi"), Some("150"),);
    let ctx = h.ctx.clone();
    h.state_mut().dialogs.set_json_field(&ctx, export_id, "dpi", json!("96")).unwrap();
    h.run_steps(2);
    h.state_mut().dialogs.cancel::<HostedParamDialog>(&ctx);
    h.run_steps(2);
    assert_eq!(h.state().export_draft.dpi, 150.0, "cancelling must not change remembered dpi");
    assert_eq!(h.state().settings_snapshot().behavior.export_image_dpi, Some(150.0));

    // Confirming an export at 96 ppi persists that resolution.
    assert!(h.execute("export.image"));
    h.run_steps(2);
    assert_eq!(h.state().dialogs.get_by_id::<HostedParamDialog>(export_id).expect("Export to Image dialog open").fields().text("dpi"), Some("150"),);
    h.state_mut().dialogs.set_json_field(&ctx, export_id, "dpi", json!("96")).unwrap();
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert!(files.file(Path::new("/out/doc_page_1.png")).is_some(), "page 1 written");
    h.get_by_label_contains("Exported 2 images");

    // Save preferences to disk and load them into a new app to simulate a restart.
    let saved = h.state().settings_snapshot();
    assert_eq!(saved.behavior.export_image_dpi, Some(96.0));
    let (mut store, _) = SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(root.clone())));
    store.set(saved);
    store.flush().unwrap();
    let (reopened, _) = SettingsStore::open_with(OpenOptions::<PdfCraftSettings>::new(Location::Dir(root.clone())));
    let restored_settings = reopened.get().clone();

    let mut restarted = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.apply_settings(&restored_settings);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "other.pdf", None, FIXTURE.to_vec()).unwrap();
        app
    });
    restarted.run_steps(4);
    assert!(restarted.execute("export.image"));
    restarted.run_steps(2);
    restarted.get_by_role_and_label(egui::accesskit::Role::Dialog, "Export to Image");
    assert_eq!(
        restarted.state().dialogs.get_by_id::<HostedParamDialog>(export_id).expect("Export to Image dialog open").fields().text("dpi"),
        Some("96"),
        "restarted app proposes the last exported resolution",
    );

    let _ = std::fs::remove_dir_all(&root);
}
