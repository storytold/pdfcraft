//! Interface customisation from data: a theme file over Light or Dark, and named layout presets
//! (`pdfcraft_ui_common`). Neither ever touches an open document.
//!
//! - **Theme file.** [`PdfCraftApp::set_theme_file`] draws a checked theme file and watches it;
//!   choosing System, Light or Dark (toolbar, View menu, Preferences) goes back to the built-in
//!   theme. A file that doesn't load is refused, or (remembered from the last run, or edited
//!   while drawn) kept undrawn with its error until it is fixed.
//! - **Layout presets.** [`PdfCraftApp::apply_preset`] applies a preset's settings as one step
//!   and keeps what they replaced, so [`PdfCraftApp::undo_preset`] (Undo layout preset in
//!   Preferences and the command palette, `view.layout_preset.undo`) puts it back. One level, not persisted, and separate from
//!   Edit ▸ Undo, which is the document's.

use std::path::{Path, PathBuf};

use pdfcraft_ui_common::preset::{self, Preset};

use super::*;
use crate::theme::Tokens;
use crate::theme_file::{Reload, ThemeFile};

/// Folder names for theme and preset files inside the settings folder.
pub const THEMES_DIR: &str = "themes";
pub const PRESETS_DIR: &str = "presets";

/// Every layout setting a preset can change, exactly, so undo restores even values a preset
/// file can't express.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutSnapshot {
    side_panels: side_panels::SidePanels,
    left_open: bool,
    right: Option<RightPanel>,
    ui_scale: Option<f32>,
    text_size: u16,
    default_mode: Mode,
    view_defaults: canvas::ViewDefaults,
    always_default_view: bool,
}

/// The presets folder as Preferences last read it, and each `.toml` file's size and time then.
#[derive(Clone, Debug, Default)]
pub struct PresetsCache {
    dir: PathBuf,
    stamps: Vec<FileStamp>,
    list: Vec<(PathBuf, Result<Preset, String>)>,
}

/// A file told apart without reading it.
type FileStamp = (PathBuf, u64, Option<std::time::SystemTime>);

/// The `.toml` files in `dir` with their size and modification time, sorted, at most
/// [`preset::MAX_LIST`] (looked at, not read).
fn preset_stamps(dir: &Path) -> Vec<FileStamp> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut stamps: Vec<FileStamp> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .take(4096)
        .map(|p| {
            let meta = std::fs::metadata(&p).ok();
            let (len, modified) = (meta.as_ref().map_or(0, std::fs::Metadata::len), meta.and_then(|m| m.modified().ok()));
            (p, len, modified)
        })
        .collect();
    stamps.sort();
    stamps.truncate(preset::MAX_LIST);
    stamps
}

/// The last preset applied, the settings it holds and their values before it.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetUndo {
    pub name: String,
    keys: Vec<&'static str>,
    before: LayoutSnapshot,
}

fn panel_name(panel: Option<RightPanel>) -> &'static str {
    match panel {
        None => "none",
        Some(RightPanel::Comments) => "comments",
        Some(RightPanel::Bookmarks) => "bookmarks",
        Some(RightPanel::Pages) => "pages",
        Some(RightPanel::Fields) => "fields",
        Some(RightPanel::Layers) => "layers",
        Some(RightPanel::Attachments) => "attachments",
        Some(RightPanel::Signatures) => "signatures",
        Some(RightPanel::Accessibility) => "accessibility",
        Some(RightPanel::Tags) => "tags",
        Some(RightPanel::Search) => "search",
        Some(RightPanel::Compare) => "compare",
    }
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::AllTools => "all",
        Mode::Read => "read",
        Mode::Edit => "edit",
        Mode::Convert => "convert",
        Mode::Sign => "sign",
    }
}

fn side_name(side: side_panels::ToolsSide) -> &'static str {
    match side {
        side_panels::ToolsSide::Left => "left",
        side_panels::ToolsSide::Right => "right",
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

impl PdfCraftApp {
    /// The tokens to draw: the theme file's when one is drawn, otherwise the built-in theme's.
    pub fn effective_tokens(&self) -> Tokens {
        match self.theme_file.as_ref().and_then(|f| f.theme.as_ref()) {
            Some(theme) => Tokens::from_theme(theme),
            None => Tokens::for_kind(self.theme),
        }
    }

    /// Install [`Self::effective_tokens`] on `ctx`.
    pub fn apply_theme(&self, ctx: &egui::Context) {
        theme::apply_tokens(ctx, self.effective_tokens());
    }

    /// Draw the theme file at `path`, or (`None`) go back to the built-in theme. A file that
    /// doesn't load is refused with the reason, and the theme drawn now stays.
    pub fn set_theme_file(&mut self, path: Option<&Path>) -> Result<(), String> {
        match path {
            None => self.theme_file = None,
            Some(path) => {
                // Stored absolute, so it means the same file next run.
                let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
                let file = ThemeFile::open(&path)?;
                if let Some(theme) = &file.theme
                    && !theme.corrections.is_empty()
                {
                    let fixes: Vec<String> = theme.corrections.iter().map(|c| c.message()).collect();
                    self.notify_fmt("Some theme colours were changed so that text stays readable: {fixes}", &[("fixes", &fixes.join("; "))]);
                }
                self.theme_file = Some(file);
            }
        }
        self.restyle();
        Ok(())
    }

    /// The theme kind and egui style after the theme file changed.
    fn restyle(&mut self) {
        match self.ctx.clone() {
            Some(ctx) => {
                self.sync_theme(&ctx);
                self.apply_theme(&ctx);
            }
            None => {
                if let Some(base) = self.theme_file.as_ref().and_then(|f| f.theme.as_ref()).map(|t| t.spec.base) {
                    self.theme = theme::kind_of(base);
                }
            }
        }
    }

    /// Draw a new version of the theme file when it changed on disk; keep the last one when the
    /// new one is broken, and say so either way.
    pub(crate) fn poll_theme_file(&mut self, ctx: &egui::Context) {
        let Some(reload) = self.theme_file.as_mut().and_then(|f| f.poll(ctx)) else { return };
        match reload {
            Reload::Applied { corrections } => {
                if !corrections.is_empty() {
                    self.notify_fmt("Some theme colours were changed so that text stays readable: {fixes}", &[("fixes", &corrections.join("; "))]);
                }
                self.restyle();
            }
            Reload::Kept { error } => {
                self.notify_fmt("The theme file wasn't applied: {e}", &[("e", &error)]);
            }
        }
    }

    /// The theme file in `ui.state` (`null` with the built-in theme).
    pub fn theme_file_state(&self) -> serde_json::Value {
        self.theme_file.as_ref().map_or(serde_json::Value::Null, ThemeFile::to_json)
    }

    /// The folder for theme files (`<settings>/themes`), when the settings folder is known.
    pub fn themes_dir(&self) -> Option<PathBuf> {
        self.settings_dir.as_ref().map(|d| d.join(THEMES_DIR))
    }

    /// The folder for layout presets (`<settings>/presets`), when the settings folder is known.
    pub fn presets_dir(&self) -> Option<PathBuf> {
        self.settings_dir.as_ref().map(|d| d.join(PRESETS_DIR))
    }

    fn layout_snapshot(&self) -> LayoutSnapshot {
        LayoutSnapshot {
            side_panels: self.side_panels,
            left_open: self.left_open,
            right: self.right,
            ui_scale: self.ui_scale,
            text_size: self.text_size,
            default_mode: self.default_mode,
            view_defaults: self.view_defaults,
            always_default_view: self.always_default_view,
        }
    }

    /// Put back, from `s`, only the settings named by `keys` (preset keys): what a preset changed,
    /// leaving everything else as it is now.
    fn restore_layout_keys(&mut self, s: LayoutSnapshot, keys: &[&str]) {
        for key in keys {
            match *key {
                "tools-side" => self.side_panels.tools_side = s.side_panels.tools_side,
                "rail-side" => self.side_panels.rail_side = s.side_panels.rail_side,
                "tools-width" => self.side_panels.tools_width = s.side_panels.tools_width,
                "side-width" => self.side_panels.side_width = s.side_panels.side_width,
                "left" => self.left_open = s.left_open,
                "panel" => self.right = s.right,
                "ui-scale" => self.ui_scale = s.ui_scale,
                "text-size" => self.text_size = s.text_size,
                "default-mode" => self.default_mode = s.default_mode,
                "default-layout" => (self.view_defaults.layout, self.view_defaults.continuous) = (s.view_defaults.layout, s.view_defaults.continuous),
                "default-continuous" => self.view_defaults.continuous = s.view_defaults.continuous,
                "default-zoom" => (self.view_defaults.fit, self.view_defaults.zoom) = (s.view_defaults.fit, s.view_defaults.zoom),
                "default-page-gaps" => self.view_defaults.show_page_gaps = s.view_defaults.show_page_gaps,
                "always-default-view" => self.always_default_view = s.always_default_view,
                _ => {}
            }
        }
    }

    fn restore_layout(&mut self, s: LayoutSnapshot) {
        self.side_panels = s.side_panels;
        self.left_open = s.left_open;
        self.right = s.right;
        self.ui_scale = s.ui_scale;
        self.text_size = s.text_size;
        self.default_mode = s.default_mode;
        self.view_defaults = s.view_defaults;
        self.always_default_view = s.always_default_view;
    }

    /// Every preset setting's value now, as `ui.set` takes it (`ui.state.layout`; a preset can
    /// be saved from it). A default zoom that fits the page height shows as `fit-height`, which
    /// presets don't offer.
    pub fn layout_now(&self) -> Vec<(&'static str, String)> {
        let d = self.view_defaults;
        let layout = match (d.layout, d.continuous) {
            (canvas::PageLayout::Single, false) => "single",
            (canvas::PageLayout::Single, true) => "continuous",
            (canvas::PageLayout::TwoUp, true) => "two-up",
            (canvas::PageLayout::TwoUp, false) => "two-page",
        };
        let zoom = match d.fit {
            canvas::Fit::Width => "fit-width".to_owned(),
            canvas::Fit::Page => "fit-page".to_owned(),
            canvas::Fit::Height => "fit-height".to_owned(),
            canvas::Fit::None => format!("{}", (d.zoom * 100.0).round().clamp(8.0, 6400.0) as u32),
        };
        vec![
            ("tools-side", side_name(self.side_panels.tools_side).to_owned()),
            ("rail-side", side_name(self.side_panels.rail_side).to_owned()),
            ("left", if self.left_open { "open" } else { "closed" }.to_owned()),
            ("panel", panel_name(self.right).to_owned()),
            ("tools-width", format!("{}", self.side_panels.tools_width.round() as u32)),
            ("side-width", format!("{}", self.side_panels.side_width.round() as u32)),
            ("ui-scale", self.ui_scale.map_or_else(|| "auto".to_owned(), |f| ui_scale::percent(f).to_string())),
            ("text-size", self.text_size.to_string()),
            ("default-mode", mode_name(self.default_mode).to_owned()),
            ("default-layout", layout.to_owned()),
            ("default-continuous", on_off(d.continuous).to_owned()),
            ("default-zoom", zoom),
            ("default-page-gaps", on_off(d.show_page_gaps).to_owned()),
            ("always-default-view", on_off(self.always_default_view).to_owned()),
        ]
    }

    /// `ui.state.layout`.
    pub fn layout_state(&self) -> serde_json::Value {
        serde_json::Value::Object(self.layout_now().into_iter().map(|(k, v)| (k.to_owned(), serde_json::Value::String(v))).collect())
    }

    /// Apply a preset's settings as one step. If any is refused, the layout goes back to what it
    /// was and the error says which setting. The open documents are never touched: presets only
    /// hold interface settings and the defaults for documents opened later.
    pub fn apply_preset(&mut self, preset: &Preset) -> Result<(), String> {
        let before = self.layout_snapshot();
        for (key, value) in &preset.settings {
            if let Err(e) = self.set_option(key, value) {
                self.restore_layout(before);
                return Err(format!("{key}: {e}"));
            }
        }
        let keys = preset.settings.iter().map(|(k, _)| *k).collect();
        self.preset_undo = Some(PresetUndo { name: preset.name.clone(), keys, before });
        Ok(())
    }

    /// Put back the settings the last preset holds, as they were before it; false when there is
    /// none to undo. Settings outside the preset keep their current values.
    pub fn undo_preset(&mut self) -> bool {
        match self.preset_undo.take() {
            Some(undo) => {
                self.restore_layout_keys(undo.before, &undo.keys);
                true
            }
            None => false,
        }
    }

    /// The presets in `dir`, read and parsed again only when a preset file was added, removed or
    /// changed (its size or time), not on every frame Preferences is drawn. Each frame looks at
    /// the files' metadata only.
    pub(crate) fn cached_presets(&mut self, dir: &Path) -> Vec<(PathBuf, Result<Preset, String>)> {
        let stamps = preset_stamps(dir);
        match &self.presets_cache {
            Some(c) if c.dir == dir && c.stamps == stamps => c.list.clone(),
            _ => {
                let list = list_presets(dir);
                self.presets_cache = Some(PresetsCache { dir: dir.to_path_buf(), stamps, list: list.clone() });
                list
            }
        }
    }

    /// The preset at `value`: a path to a preset file, or the name (or file name without
    /// `.toml`) of one in [`Self::presets_dir`].
    pub fn find_preset(&self, value: &str) -> Result<Preset, String> {
        let path = Path::new(value);
        if path.is_absolute() || value.contains(['/', '\\']) || value.ends_with(".toml") {
            return read_preset(path);
        }
        let dir = self.presets_dir().ok_or("there is no settings folder to find presets in; give the preset file's path")?;
        let presets = list_presets(&dir);
        presets
            .iter()
            .find_map(|(file, p)| p.as_ref().ok().filter(|p| p.name == value || file.file_stem().is_some_and(|s| s == value)).cloned())
            .ok_or_else(|| {
                let names: Vec<&str> = presets.iter().filter_map(|(_, p)| p.as_ref().ok().map(|p| p.name.as_str())).collect();
                if names.is_empty() {
                    format!("no preset named {value:?}; {} holds no presets", dir.display())
                } else {
                    format!("no preset named {value:?}; saved presets: {}", names.join(", "))
                }
            })
    }
}

/// Read and check the preset file at `path`.
pub fn read_preset(path: &Path) -> Result<Preset, String> {
    let bytes = pdfcraft_ui_common::read_capped(path, preset::MAX_BYTES)?;
    preset::parse_bytes(&bytes).map_err(|p| format!("{}: {p}", path.display()))
}

/// The `.toml` presets in `dir`, sorted by file name, at most [`preset::MAX_LIST`]. A file that
/// doesn't read is listed with its error.
pub fn list_presets(dir: &Path) -> Vec<(PathBuf, Result<Preset, String>)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> =
        entries.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).take(4096).collect();
    files.sort();
    files.truncate(preset::MAX_LIST);
    files.into_iter().map(|f| (f.clone(), read_preset(&f))).collect()
}

/// Save `preset` as `<dir>/<file>.toml` atomically, the folder made if needed. The file name is
/// the preset name made safe (letters, digits, `-` and `_`). A preset already saved under that
/// file name is never replaced: the name must differ.
pub fn save_preset(dir: &Path, preset: &Preset) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let path = dir.join(format!("{}.toml", file_stem(&preset.name)));
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(format!("{} already holds a preset; choose another name", path.display()));
    }
    write_file(&path, preset.to_toml().as_bytes())?;
    Ok(path)
}

/// A file name from a display name.
pub fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let stem: String = stem.chars().take(48).collect();
    if stem.is_empty() { "preset".into() } else { stem }
}

/// Write `bytes` to `path` atomically.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    pdfcraft_platform::staging::write_atomically(path, bytes, pdfcraft_platform::staging::StagingName::TagThenSuffix)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Undo can put back every key a preset may hold, each on its own: a key changed alone and
    /// put back alone gives the layout from before.
    #[test]
    fn every_preset_key_can_be_put_back() {
        let changed = [
            ("tools-side", "right"),
            ("rail-side", "left"),
            ("tools-width", "400"),
            ("side-width", "400"),
            ("left", "closed"),
            ("panel", "pages"),
            ("ui-scale", "150"),
            ("text-size", "120"),
            ("default-mode", "edit"),
            ("default-layout", "two-up"),
            ("default-continuous", "off"),
            ("default-zoom", "fit-page"),
            ("default-page-gaps", "off"),
            ("always-default-view", "off"),
        ];
        assert_eq!(changed.len(), preset::KEYS.len());
        for (k, v) in changed {
            let mut app = PdfCraftApp::new();
            let before = app.layout_snapshot();
            app.set_option(k, v).unwrap();
            assert_ne!(app.layout_snapshot(), before, "{k}={v} changes something");
            app.restore_layout_keys(before, &[k]);
            assert_eq!(app.layout_snapshot(), before, "{k} is put back");
        }
    }
}
