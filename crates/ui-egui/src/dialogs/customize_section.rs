//! Preferences ▸ Customisation ▸ Theme file and Layout presets: choose, import and export theme
//! files and layout presets (`app/customize.rs`, docs/themes.md). Desktop only: the web build has
//! no files to read or write.

use std::path::PathBuf;

use pidf_ui_common::preset::Preset;

use super::preferences::PrefSearchContext;
use crate::PiDFApp;
use crate::app::customize::{self, THEMES_DIR};
use crate::theme::{self, Tokens};
use crate::widgets;

/// The theme file row: what is drawn, why a file isn't, and the buttons.
pub(super) fn theme_file_section(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.label(ui, tl!("Theme file"), theme::semibold(13.0), t.text);
    let status = match &app.theme_file {
        None => tl!("None: the built-in theme is used.").to_string(),
        Some(file) => match &file.theme {
            Some(theme) => {
                crate::i18n::fmt(tl!("Using {name} from {path}"), &[("name", &theme.spec.name), ("path", &file.path.display().to_string())])
            }
            None => crate::i18n::fmt(tl!("{path} isn't applied"), &[("path", &file.path.display().to_string())]),
        },
    };
    ctx.secondary_dynamic(ui, &status, t);
    if let Some(file) = &app.theme_file {
        if let Some(error) = &file.error {
            ui.label(egui::RichText::new(error).color(ui.visuals().error_fg_color).font(theme::regular(12.0)));
        }
        if let Some(theme) = &file.theme
            && !theme.corrections.is_empty()
        {
            let fixes: Vec<String> = theme.corrections.iter().map(|c| c.message()).collect();
            ctx.secondary_dynamic(ui, &crate::i18n::fmt(tl!("Changed so that text stays readable: {fixes}"), &[("fixes", &fixes.join("; "))]), t);
        }
    }
    ui.horizontal_wrapped(|ui| {
        if widgets::pill_button(ui, tl!("Choose theme file…"), false).clicked() {
            choose_theme_file(app);
        }
        if widgets::pill_button(ui, tl!("Export current theme…"), false).clicked() {
            export_theme(app);
        }
        if app.theme_file.is_some() && widgets::pill_button(ui, tl!("Use built-in theme"), false).clicked() {
            let _ = app.set_theme_file(None);
        }
    });
    ctx.label_secondary(
        ui,
        tl!("A theme file sets colours over Light or Dark. Edits to it show while PiDF runs. Choosing System, Light or Dark goes back to the built-in theme."),
        t,
    );
}

/// The presets row: the saved presets with Apply and Export, save the current layout, import,
/// and undo the last preset.
pub(super) fn presets_section(ui: &mut egui::Ui, app: &mut PiDFApp, t: &Tokens, ctx: &mut PrefSearchContext) {
    ctx.label(ui, tl!("Layout presets"), theme::semibold(13.0), t.text);
    ctx.label_secondary(
        ui,
        tl!("A preset keeps the panels, their sides and widths, the interface size and how documents open. Applying one never changes an open document."),
        t,
    );
    let Some(dir) = app.presets_dir() else {
        ctx.label_secondary(ui, tl!("There is no settings folder to keep presets in."), t);
        return;
    };
    let presets = app.cached_presets(&dir);
    for (file, preset) in &presets {
        ui.horizontal(|ui| match preset {
            Ok(preset) => {
                ctx.label_dynamic(ui, &preset.name, theme::regular(13.0), t.text);
                // The list is cached; the file is read again when it is used, so an edit to it in
                // place (which a folder's time stamp doesn't show) is never missed.
                if widgets::pill_button(ui, tl!("Apply"), false).on_hover_text(preset_summary(preset)).clicked()
                    && let Err(e) = customize::read_preset(file).and_then(|fresh| app.apply_preset(&fresh))
                {
                    app.notify_fmt("The preset wasn't applied: {e}", &[("e", &e)]);
                }
                if widgets::pill_button(ui, tl!("Export…"), false).clicked() {
                    match customize::read_preset(file) {
                        Ok(fresh) => export_preset(app, fresh),
                        Err(e) => app.notify_error(e),
                    }
                }
            }
            Err(e) => {
                let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                ctx.label_dynamic(ui, &name, theme::regular(13.0), t.text);
                ui.label(egui::RichText::new(e).color(ui.visuals().error_fg_color).font(theme::regular(12.0)));
            }
        });
    }
    if presets.is_empty() {
        ctx.label_secondary(ui, tl!("No presets saved yet."), t);
    }
    let name_id = egui::Id::unique("preferences-preset-name");
    let mut name = ui.data_mut(|d| d.get_temp::<String>(name_id)).unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(tl!("Preset name"));
        ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0).char_limit(pidf_ui_common::NAME_MAX)).labelled_by(label.id);
        if widgets::pill_button(ui, tl!("Save current layout"), false).clicked() {
            save_current_layout(app, &dir, &name);
        }
    });
    ui.data_mut(|d| d.insert_temp(name_id, name));
    ui.horizontal_wrapped(|ui| {
        if widgets::pill_button(ui, tl!("Import preset…"), false).clicked() {
            import_preset(app, dir.clone());
        }
        let undo = app.preset_undo.as_ref().map(|u| u.name.clone());
        let label = match &undo {
            Some(name) => crate::i18n::fmt(tl!("Undo {name}"), &[("name", name)]),
            None => tl!("Undo layout preset").to_string(),
        };
        if ui.add_enabled_ui(undo.is_some(), |ui| widgets::pill_button(ui, &label, false)).inner.clicked() {
            app.execute("view.layout_preset.undo");
        }
    });
}

/// What a preset sets, for its Apply button's tooltip.
fn preset_summary(preset: &Preset) -> String {
    preset.settings.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n")
}

/// Save the layout now as a preset named `name` in `dir`.
fn save_current_layout(app: &mut PiDFApp, dir: &std::path::Path, name: &str) {
    let settings = app.layout_now().into_iter().filter(|(_, v)| v != "fit-height").map(|(k, v)| (k, pidf_ui_common::preset::Value::Text(v)));
    let saved = Preset::new(name.trim(), settings).map_err(|p| p.to_string()).and_then(|preset| customize::save_preset(dir, &preset));
    match saved {
        Ok(path) => app.notify_fmt("Saved the layout preset to {path}", &[("path", &path.display().to_string())]),
        Err(e) => app.notify_fmt("The preset wasn't saved: {e}", &[("e", &e)]),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn toml_dialog(title: &str) -> rfd::AsyncFileDialog {
    use crate::file_filter::AddFilterAnyCase as _;
    rfd::AsyncFileDialog::new().set_title(title).add_filter_any_case("TOML", &["toml"])
}

/// Pick a theme file and draw it; one that doesn't load is refused with the reason.
fn choose_theme_file(app: &mut PiDFApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut dialog = toml_dialog(tl!("Choose a theme file"));
        if let Some(dir) = app.themes_dir().filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        app.ask_one(crate::pickers::Ask::File(dialog), None, |app, path| {
            if let Err(e) = app.set_theme_file(Some(&path)) {
                app.notify_fmt("The theme file wasn't applied: {e}", &[("e", &e)]);
            }
        });
    }
    #[cfg(target_arch = "wasm32")]
    app.notify_tr("Theme files aren't available in the web version.");
}

/// Save the theme drawn now as a theme file: every colour written out, so it is a starting point
/// to edit.
fn export_theme(app: &mut PiDFApp) {
    let theme = match app.theme_file.as_ref().and_then(|f| f.theme.clone()) {
        Some(theme) => theme,
        None => pidf_ui_common::theme::Theme::builtin(theme::base_of(app.theme)),
    };
    let mut spec = theme.corrected_spec();
    spec.radius = Some(theme.radius);
    spec.colors = pidf_ui_common::palette::KEYS.iter().filter_map(|k| Some((*k, theme.palette.get(k)?))).collect();
    let text = spec.to_toml();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut dialog = toml_dialog(tl!("Export the theme")).set_file_name(format!("{}.toml", customize::file_stem(&spec.name)));
        if let Some(dir) = app.settings_dir.as_ref().map(|d| d.join(THEMES_DIR)) {
            let _ = std::fs::create_dir_all(&dir);
            dialog = dialog.set_directory(dir);
        }
        app.ask_one(crate::pickers::Ask::Save(dialog), None, move |app, path| match customize::write_file(&path, text.as_bytes()) {
            Ok(()) => app.notify_fmt("Exported the theme to {path}", &[("path", &path.display().to_string())]),
            Err(e) => app.notify_error(e),
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (text, THEMES_DIR);
        app.notify_tr("Theme files aren't available in the web version.");
    }
}

/// Pick a preset file, check it and copy it into the presets folder.
fn import_preset(app: &mut PiDFApp, dir: PathBuf) {
    #[cfg(not(target_arch = "wasm32"))]
    app.ask_one(crate::pickers::Ask::File(toml_dialog(tl!("Import a layout preset"))), None, move |app, path| {
        match customize::read_preset(&path).and_then(|preset| customize::save_preset(&dir, &preset).map(|p| (preset, p))) {
            Ok((preset, _)) => app.notify_fmt("Imported the layout preset {name}", &[("name", &preset.name)]),
            Err(e) => app.notify_fmt("The preset wasn't imported: {e}", &[("e", &e)]),
        }
    });
    #[cfg(target_arch = "wasm32")]
    {
        let _ = dir;
        app.notify_tr("Layout presets aren't available in the web version.");
    }
}

/// Save a preset where the user chooses.
fn export_preset(app: &mut PiDFApp, preset: Preset) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dialog = toml_dialog(tl!("Export the layout preset")).set_file_name(format!("{}.toml", customize::file_stem(&preset.name)));
        app.ask_one(crate::pickers::Ask::Save(dialog), None, move |app, path| match customize::write_file(&path, preset.to_toml().as_bytes()) {
            Ok(()) => app.notify_fmt("Exported the layout preset to {path}", &[("path", &path.display().to_string())]),
            Err(e) => app.notify_error(e),
        });
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = preset;
        app.notify_tr("Layout presets aren't available in the web version.");
    }
}
