//! The settings that outlive a session: the theme, the panel layout and the recent files.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How many recent files are kept.
pub const MAX_RECENT: usize = 12;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// "system", "light" or "dark".
    pub appearance: String,
    /// The side panel that was open, by name.
    pub panel: Option<String>,
    pub panel_width: f32,
    pub tools_pane: bool,
    pub gaps: bool,
    pub continuous: bool,
    pub recent: Vec<String>,
    /// The name comments and marks are signed with.
    pub author: String,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            appearance: "system".to_string(),
            panel: Some("pages".to_string()),
            panel_width: 260.0,
            tools_pane: true,
            gaps: true,
            continuous: true,
            recent: Vec::new(),
            author: default_author(),
        }
    }
}

/// The name to sign comments with when the settings do not say: the name the system knows the
/// user by.
fn default_author() -> String {
    std::env::var("USERNAME").or_else(|_| std::env::var("USER")).ok().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| "PdfCraft".to_string())
}

impl Settings {
    /// The file the settings are kept in: %APPDATA%\PdfCraft-CPU\settings.json on Windows.
    ///
    /// `PDFCRAFT_CPU_NO_SETTINGS` in the environment turns the file off (a headless capture, a
    /// portable run): nothing is read and nothing is written.
    pub fn path() -> Option<PathBuf> {
        if std::env::var_os("PDFCRAFT_CPU_NO_SETTINGS").is_some() {
            return None;
        }
        let base =
            std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
        Some(base.join("PdfCraft-CPU").join("settings.json"))
    }

    /// The stored settings, or the defaults when there are none (or they cannot be read).
    pub fn load() -> Settings {
        let Some(path) = Settings::path() else { return Settings::default() };
        let Ok(text) = std::fs::read_to_string(path) else { return Settings::default() };
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// Writes the settings; a failure is not worth interrupting the user for.
    pub fn save(&self) {
        let Some(path) = Settings::path() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }

    /// Puts path at the front of the recent files.
    pub fn remember(&mut self, path: &str) {
        self.recent.retain(|known| known != path);
        self.recent.insert(0, path.to_string());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn forget_recent(&mut self) {
        self.recent.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembering_moves_a_file_to_the_front_without_copies() {
        let mut settings = Settings::default();
        settings.remember("a.pdf");
        settings.remember("b.pdf");
        settings.remember("a.pdf");
        assert_eq!(settings.recent, ["a.pdf", "b.pdf"]);
    }

    #[test]
    fn the_recent_list_is_capped() {
        let mut settings = Settings::default();
        for index in 0..MAX_RECENT + 5 {
            settings.remember(&format!("{index}.pdf"));
        }
        assert_eq!(settings.recent.len(), MAX_RECENT);
        assert_eq!(settings.recent[0], format!("{}.pdf", MAX_RECENT + 4));
    }

    #[test]
    fn settings_round_trip_through_json() {
        let mut settings = Settings { appearance: "dark".to_string(), ..Settings::default() };
        settings.remember("a.pdf");
        let text = serde_json::to_string(&settings).expect("settings serialize");
        let back: Settings = serde_json::from_str(&text).expect("settings deserialize");
        assert_eq!(back.appearance, "dark");
        assert_eq!(back.recent, ["a.pdf"]);
        // An older file without a field falls back to the default.
        let older: Settings = serde_json::from_str("{}").expect("empty settings deserialize");
        assert_eq!(older.panel_width, Settings::default().panel_width);
    }
}
