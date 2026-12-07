//! The last release's `app.ron` becomes `config.toml` once.

use craft::settings::{Location, OpenOptions, SettingsStore};
use craft::theme::ModeChoice;
use pdfcraft_ui_egui::settings::{PdfCraftSettings, legacy_files_in};

/// A RON string literal holding `text`.
fn ron_string(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

#[test]
fn an_app_ron_from_the_last_release_imports_every_family_once() {
    let root = std::env::temp_dir().join(format!("pdfcraft-legacy-settings-{}", std::process::id()));
    let (first, second, config) = (root.join("first"), root.join("second"), root.join("config"));
    for dir in [&first, &second, &config] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // The nearer folder holds only a PrintCraft entry; the stale one a PdfCraft entry that must not win.
    let printcraft = serde_json::json!({
        "author": "Printer",
        "side_panels": {"version": 1, "tools_side":"right", "rail_side":"left", "tools_open":true},
        "comment_styles": [{"tool":"comment.pencil","color":[0.2,0.4,0.6]}],
        "recent_limit": 7,
        "reopen_last_session": false,
        "theme": "dark",
        "print": { "duplex": "long_edge" },
        "last_session": { "files": [{ "path": "/tmp/a.pdf" }], "active": 0 },
    })
    .to_string();
    let first_ron = format!(r#"{{"pdfcraft": "broken JSON", "printcraft": {}}}"#, ron_string(&printcraft));
    let second_ron = format!("{{\"pdfcraft\": {}}}", ron_string(r#"{"author":"Stale"}"#));
    std::fs::write(first.join("app.ron"), &first_ron).unwrap();
    std::fs::write(second.join("app.ron"), &second_ron).unwrap();
    let folders = [first.clone(), second.clone()];

    let options = || OpenOptions::<PdfCraftSettings>::new(Location::Dir(config.clone())).legacy(legacy_files_in(&folders));
    let (mut store, _report) = SettingsStore::open_with(options());
    {
        let s = store.get();
        assert_eq!(s.view.author.as_deref(), Some("Printer"), "the nearer folder's PrintCraft entry wins over a stale PdfCraft one");
        assert_eq!(s.dock.rail_side.as_deref(), Some("Start"));
        let styles: serde_json::Value = serde_json::from_str(s.comment.comment_styles.as_deref().unwrap()).unwrap();
        assert_eq!(styles[0]["color"], serde_json::json!([0.2, 0.4, 0.6]));
        assert_eq!(s.recent.recent_limit, Some(7));
        assert_eq!(s.layout.reopen_last_session, Some(false));
        assert!(matches!(s.layout.theme, Some(ModeChoice::Dark)));
        assert_eq!(s.print.duplex.as_deref(), Some("long_edge"));
        let session = s.session.last_session.as_deref().unwrap_or_default();
        assert!(session.contains("documents") && !session.contains("\"files\""), "{session}");
    }
    store.flush().unwrap();
    assert!(config.join("config.toml").exists(), "the import is written as config.toml");
    assert_eq!(std::fs::read_to_string(first.join("app.ron")).unwrap(), first_ron, "the old file is untouched");

    // A second open reads config.toml: a changed old file is not imported again.
    let changed = format!("{{\"pdfcraft\": {}}}", ron_string(r#"{"author":"Changed"}"#));
    std::fs::write(first.join("app.ron"), changed).unwrap();
    let (again, _report) = SettingsStore::open_with(options());
    assert_eq!(again.get().view.author.as_deref(), Some("Printer"));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn scanner_address_survives_import_apply_and_reload() {
    use pdfcraft_ui_egui::settings::import_json;
    let mut app = crate::control::new_app();
    let dir = tempfile::tempdir().unwrap();
    let options = || OpenOptions::<PdfCraftSettings>::new(Location::Dir(dir.path().into()));
    for value in ["http://scanner.local:8080/custom", "https://scanner.local/eSCL", "wia:usb-id", "sane:airscan:e0:Office \"A\""] {
        let input = serde_json::json!({"scanner_address":value}).to_string();
        let (mut imported, errors) = import_json(&input);
        assert!(errors.is_empty());
        assert_eq!(imported.layout.scanner_address.as_deref(), Some(value));
        for setting in [value.to_owned(), serde_json::to_string(value).unwrap()] {
            imported.layout.scanner_address = Some(setting);
            app.apply_settings(&imported);
            let saved = app.settings_snapshot();
            assert_eq!(saved.layout.scanner_address.as_deref(), Some(value));
            let (mut store, _) = SettingsStore::open_with(options());
            store.set(saved);
            store.flush().unwrap();
            drop(store);
            let (again, _) = SettingsStore::open_with(options());
            app.apply_settings(again.get());
            assert_eq!(app.settings_snapshot().layout.scanner_address.as_deref(), Some(value));
        }
    }
    let saved_address = app.settings_snapshot().layout.scanner_address;
    assert!(saved_address.is_some());
    for (input, bad_type) in [(r#"{}"#, false), (r#"{"scanner_address":null}"#, false), (r#"{"scanner_address":25}"#, true)] {
        let (settings, errors) = import_json(input);
        assert_eq!(!errors.is_empty(), bad_type);
        app.apply_settings(&settings);
        assert_eq!(app.settings_snapshot().layout.scanner_address, saved_address);
    }
    let (mut settings, _) = import_json("{}");
    for invalid in ["invalid destination with spaces", "sane:", "wia:"] {
        settings.layout.scanner_address = Some(serde_json::to_string(invalid).unwrap());
        app.apply_settings(&settings);
        assert_eq!(app.settings_snapshot().layout.scanner_address, saved_address);
    }
}
