//! Theme files and layout presets (`app/customize.rs`): drawn, refused, hot reloaded, saved,
//! applied as one step and undone, from options, commands and Preferences.

use std::path::{Path, PathBuf};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pidf_ui_egui::PiDFApp;
use pidf_ui_egui::theme::{ThemeKind, Tokens};

use crate::support::fixtures::pdf_pages;

const PLUM: &str = "version = 1\nname = \"Plum\"\nbase = \"dark\"\nradius = 3\n[colors]\npanel = \"#2A1F2D\"\naccent = \"#7A3E9D\"\n";

fn temp_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pidf-customize-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn harness(setup: impl FnOnce(&mut PiDFApp) + 'static) -> Harness<'static, PiDFApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1100.0, 800.0)).build_eframe(move |_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.set_option("theme", "light").unwrap();
        setup(&mut app);
        app
    });
    h.run_steps(4);
    h
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_theme_file_is_drawn_a_broken_one_refused_and_a_built_in_choice_clears_it() {
    let dir = temp_dir("theme");
    let plum = dir.join("plum.toml");
    write(&plum, PLUM);
    let mut h = harness(|_| {});
    let light = Tokens::get(&h.ctx);
    assert_eq!(light.kind, ThemeKind::Light);

    h.state_mut().set_option("theme-file", plum.to_str().unwrap()).unwrap();
    h.run_steps(2);
    let t = Tokens::get(&h.ctx);
    assert_eq!(
        (t.kind, t.panel, t.accent, t.radius),
        (ThemeKind::Dark, egui::Color32::from_rgb(0x2A, 0x1F, 0x2D), egui::Color32::from_rgb(0x7A, 0x3E, 0x9D), 3)
    );
    assert_eq!(h.state().theme, ThemeKind::Dark);
    assert_eq!(h.state().theme_file_state()["name"], "Plum");

    // A broken or hostile file is refused, says why, and leaves Plum drawn.
    for (name, text, says) in [
        ("unknown.toml", "version = 1\nname = \"x\"\nbase = \"dark\"\ncommand = \"rm -rf /\"\n", "command"),
        ("colour.toml", "version = 1\nname = \"x\"\nbase = \"dark\"\n[colors]\ntext = \"red\"\n", "#RRGGBB"),
        ("deep.toml", &format!("version = 1\nname = \"x\"\nbase = \"dark\"\nx = {}", "[".repeat(5000)), "nested"),
        ("huge.toml", &"#".repeat(17 * 1024), "larger than"),
    ] {
        let path = dir.join(name);
        write(&path, text);
        let e = h.state_mut().set_option("theme-file", path.to_str().unwrap()).unwrap_err();
        assert!(e.contains(says), "{name}: {e}");
        h.run_steps(1);
        assert_eq!(Tokens::get(&h.ctx).panel, t.panel, "{name} changed the theme");
    }
    let e = h.state_mut().set_option("theme-file", dir.join("missing.toml").to_str().unwrap()).unwrap_err();
    assert!(e.contains("cannot read"), "{e}");

    // Saved by path; a run that finds it broken keeps it undrawn with the error.
    let saved = h.state().persist();
    write(&plum, "version = 1\nname = \"Plum\"\nbase = \"sepia\"\n");
    let mut restored = PiDFApp::new();
    restored.restore(&saved);
    let file = restored.theme_file.as_ref().expect("kept");
    assert!(file.theme.is_none() && file.error.as_deref().is_some_and(|e| e.contains("base")));
    assert_eq!(restored.effective_tokens().panel, Tokens::for_kind(restored.theme).panel);
    write(&plum, PLUM);

    // Choosing Light again goes back to the built-in theme.
    h.state_mut().set_option("theme", "light").unwrap();
    h.run_steps(2);
    assert!(h.state().theme_file.is_none());
    assert_eq!(Tokens::get(&h.ctx).panel, light.panel);
    assert!(!h.state().persist().contains("plum.toml"));
    // An empty value does the same from the control channel.
    h.state_mut().set_option("theme-file", plum.to_str().unwrap()).unwrap();
    h.state_mut().set_option("theme-file", "").unwrap();
    assert!(h.state().theme_file.is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_edited_theme_file_shows_while_running_and_a_bad_edit_keeps_the_last_good_one() {
    let dir = temp_dir("reload");
    let path = dir.join("live.toml");
    write(&path, PLUM);
    let mut h = harness(|_| {});
    h.state_mut().set_option("theme-file", path.to_str().unwrap()).unwrap();
    h.run_steps(2);
    let wait_for = |h: &mut Harness<'static, PiDFApp>, done: &dyn Fn(&PiDFApp, &egui::Context) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done(h.state(), &h.ctx) {
            assert!(std::time::Instant::now() < deadline, "the edit never showed");
            std::thread::sleep(std::time::Duration::from_millis(50));
            h.run_steps(1);
        }
    };
    write(&path, &PLUM.replace("#2A1F2D", "#1F2A2D").replace("Plum", "Teal plum"));
    wait_for(&mut h, &|_, ctx| Tokens::get(ctx).panel == egui::Color32::from_rgb(0x1F, 0x2A, 0x2D));
    // A broken edit: refused with a notice, the last good version stays drawn.
    write(&path, "version = 1\nname = \"Teal plum\"\nbase = \"dark\"\n[colors]\npanel = \"#zzzzzz\"\n");
    wait_for(&mut h, &|app, _| app.theme_file.as_ref().is_some_and(|f| f.error.is_some()));
    assert_eq!(Tokens::get(&h.ctx).panel, egui::Color32::from_rgb(0x1F, 0x2A, 0x2D));
    assert!(h.state().theme_file_state()["error"].as_str().unwrap().contains("colors.panel"));
    // Low contrast is corrected and said, never drawn silently.
    write(&path, "version = 1\nname = \"Faint\"\nbase = \"light\"\n[colors]\ntext = \"#E0E0E0\"\n");
    wait_for(&mut h, &|app, _| app.theme_file_state()["name"] == "Faint");
    let state = h.state().theme_file_state();
    assert_eq!(state["corrections"][0]["key"], "text");
    let text = Tokens::get(&h.ctx).text;
    assert!(pidf_ui_egui::theme::contrast(text, Tokens::get(&h.ctx).panel) >= 4.5);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_layout_preset_applies_as_one_step_undoes_and_never_touches_the_document() {
    let dir = temp_dir("preset");
    let presets = dir.join("presets");
    std::fs::create_dir_all(&presets).unwrap();
    write(
        &presets.join("wide.toml"),
        "version = 1\nname = \"Wide reading\"\n[settings]\ntools-side = \"right\"\nrail-side = \"left\"\npanel = \"bookmarks\"\nleft = \"closed\"\ntools-width = 400\ndefault-mode = \"edit\"\ndefault-zoom = \"fit-page\"\ndefault-layout = \"two-up\"\n",
    );
    let settings = dir.clone();
    let mut h = harness(move |app| {
        app.settings_dir = Some(settings);
        app.open_bytes("doc.pdf", None, pdf_pages(3)).unwrap();
    });
    h.run_steps(4);
    // What a preset must not change: the document and how it is shown. (The zoom number itself
    // may change: a fit-width view refits when a pane opens or closes beside it, as it does when
    // the user drags the pane.)
    let doc = |app: &PiDFApp| {
        let v = &app.views[0];
        let d = app.session.get(v.id).unwrap();
        (format!("{:?} {:?} {}", v.fit, v.layout, v.continuous), d.dirty, d.undo_depth(), d.info.pages.len(), std::sync::Arc::clone(&d.bytes))
    };
    let before_doc = doc(h.state());
    let before = h.state().layout_state();
    assert_eq!(before["tools-side"], "left");

    // By name, from the presets folder.
    h.state_mut().set_option("preset", "Wide reading").unwrap();
    h.run_steps(2);
    let after = h.state().layout_state();
    for (k, v) in [
        ("tools-side", "right"),
        ("rail-side", "left"),
        ("panel", "bookmarks"),
        ("left", "closed"),
        ("default-zoom", "fit-page"),
        ("default-layout", "two-up"),
    ] {
        assert_eq!(after[k], v, "{k}");
    }
    // The preset still holds the retired default-mode: it loaded, and the setting is gone.
    assert!(after.get("default-mode").is_none());
    assert_eq!(doc(h.state()), before_doc, "the open document is untouched");
    assert_eq!(h.state().preset_undo.as_ref().map(|u| u.name.as_str()), Some("Wide reading"));

    // One step back, through the registered command.
    assert!(h.state_mut().execute("view.layout_preset.undo"));
    h.run_steps(2);
    assert_eq!(h.state().layout_state(), before);
    assert!(h.state().preset_undo.is_none());
    assert_eq!(doc(h.state()), before_doc);
    // Nothing left to undo: the command says so and changes nothing.
    h.state_mut().execute("view.layout_preset.undo");
    assert_eq!(h.state().layout_state(), before);

    // By path, and a missing name lists what there is.
    h.state_mut().set_option("preset", presets.join("wide.toml").to_str().unwrap()).unwrap();
    assert_eq!(h.state().layout_state()["tools-side"], "right");
    let e = h.state_mut().set_option("preset", "Nope").unwrap_err();
    assert!(e.contains("Wide reading"), "{e}");
    let bad = presets.join("bad.toml");
    write(&bad, "version = 1\nname = \"Bad\"\n[settings]\nzoom = 400\n");
    let e = h.state_mut().set_option("preset", bad.to_str().unwrap()).unwrap_err();
    assert!(e.contains("settings.zoom") && e.contains("not a preset setting"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Undo puts back only what the preset holds: a setting changed by hand since, that the preset
/// doesn't hold, stays.
#[test]
fn undo_puts_back_only_the_presets_own_settings() {
    let mut app = PiDFApp::new();
    let preset = pidf_ui_common::preset::Preset { name: "Bookmarks".into(), settings: vec![("panel", "bookmarks".into())] };
    let before = app.layout_state()["panel"].clone();
    app.apply_preset(&preset).unwrap();
    app.set_option("text-size", "130").unwrap();
    assert!(app.undo_preset());
    assert_eq!(app.layout_state()["panel"], before);
    assert_eq!(app.layout_state()["text-size"], "130", "a setting the preset doesn't hold stays as set");
}

#[test]
fn a_refused_setting_rolls_the_whole_preset_back() {
    let mut app = PiDFApp::new();
    let before = app.layout_state();
    // Not through a file (which would be refused before applying): a value set_option refuses.
    let preset = pidf_ui_common::preset::Preset { name: "Half".into(), settings: vec![("tools-side", "right".into()), ("text-size", "95".into())] };
    let e = app.apply_preset(&preset).unwrap_err();
    assert!(e.starts_with("text-size:"), "{e}");
    assert_eq!(app.layout_state(), before);
    assert!(app.preset_undo.is_none());
}

/// Every value a preset accepts is one `ui.set` takes, and the layout read back (`ui.state.layout`)
/// is a valid preset.
#[test]
fn preset_values_and_ui_set_agree() {
    use pidf_ui_common::preset::{KEYS, Value, normalize};
    let samples: &[(&str, &[&str])] = &[
        ("tools-side", &["left", "right"]),
        ("rail-side", &["left", "right"]),
        ("left", &["open", "closed"]),
        (
            "panel",
            &[
                "comments",
                "bookmarks",
                "pages",
                "fields",
                "layers",
                "attachments",
                "signatures",
                "accessibility",
                "tags",
                "search",
                "compare",
                "none",
            ],
        ),
        ("tools-width", &["100", "300", "1000"]),
        ("side-width", &["100", "300", "1000"]),
        ("ui-scale", &["auto", "50", "125", "300"]),
        ("text-size", &["90", "100", "110", "120", "130"]),
        ("default-layout", &["single", "continuous", "two-up", "two-page"]),
        ("default-continuous", &["on", "off"]),
        ("default-zoom", &["fit-width", "fit-page", "8", "100", "6400"]),
        ("default-page-gaps", &["on", "off"]),
        ("always-default-view", &["on", "off"]),
    ];
    assert_eq!(samples.len(), KEYS.len(), "a sample for every preset key");
    let mut app = PiDFApp::new();
    for (key, values) in samples {
        for value in *values {
            let (k, v) = normalize(key, &Value::Text((*value).into())).unwrap_or_else(|e| panic!("{key}={value}: {e}"));
            app.set_option(k, &v).unwrap_or_else(|e| panic!("ui.set {k}={v}: {e}"));
        }
    }
    let fresh = PiDFApp::new();
    for (key, value) in fresh.layout_now() {
        normalize(key, &Value::Text(value.clone())).unwrap_or_else(|e| panic!("layout {key}={value}: {e}"));
    }
}

#[test]
fn preferences_save_list_and_apply_presets_and_show_the_theme_file() {
    let dir = temp_dir("prefs");
    let settings = dir.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 3000.0)).build_eframe(move |_cc| {
        let mut app = PiDFApp::new();
        app.set_option("language", "en").unwrap();
        app.settings_dir = Some(settings);
        app.set_option("dialog", "preferences").unwrap();
        app
    });
    h.run_steps(6);
    crate::support::preferences_tab(&mut h, "Customisation");
    h.get_by_label("Theme file");
    h.get_by_label("Choose theme file…");
    h.get_by_label("Export current theme…");
    h.get_by_label("Layout presets");
    h.get_by_label("No presets saved yet.");
    h.get_by_label("Preset name").focus();
    h.run_steps(1);
    h.get_by_label("Preset name").type_text("My layout");
    h.run_steps(1);
    h.get_by_label("Save current layout").click();
    h.run_steps(3);
    let saved = dir.join("presets").join("my-layout.toml");
    let text = std::fs::read_to_string(&saved).unwrap();
    assert!(text.contains("name = \"My layout\"") && text.contains("tools-side = \"left\""), "{text}");
    // Saving again under the same name never replaces it.
    // (Not the text size: that is process-wide and would reach other tests drawing meanwhile.)
    h.state_mut().set_option("default-layout", "two-up").unwrap();
    h.run_steps(1);
    h.get_by_label("Save current layout").click();
    h.run_steps(2);
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), text, "an existing preset was replaced");
    h.state_mut().set_option("default-layout", "continuous").unwrap();
    // Listed, and applying it from there is undoable.
    h.state_mut().set_option("tools-side", "right").unwrap();
    h.run_steps(2);
    h.get_by_label("My layout");
    h.get_by_label("Apply").click();
    h.run_steps(2);
    assert_eq!(h.state().layout_state()["tools-side"], "left");
    h.get_by_label("Undo My layout").click();
    h.run_steps(2);
    assert_eq!(h.state().layout_state()["tools-side"], "right");
    // Edited in place (the folder itself doesn't change): the list shows the new version, and
    // Apply applies it.
    std::fs::write(&saved, "version = 1\nname = \"Edited in place\"\n[settings]\ntools-side = \"left\"\nrail-side = \"left\"\n").unwrap();
    h.run_steps(2);
    h.get_by_label("Edited in place");
    h.get_by_label("Apply").click();
    h.run_steps(2);
    assert_eq!(h.state().layout_state()["rail-side"], "left");
    std::fs::remove_dir_all(&dir).unwrap();
}
