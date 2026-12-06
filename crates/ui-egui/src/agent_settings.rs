//! The agent settings of Preferences › AI Integrations, in `agents.json` in the settings folder.
//! The desktop app writes them when the person changes them (`crate::agents::write_settings`); `pdfcraft-cli`
//! (which includes this file) reads them on every tool call of plain `mcp`, for the closed-app
//! choice and the agent folders. No egui here: the CLI builds it too.

use std::io::Read as _;
use std::path::Path;

use craft::control::agents::AgentSettings;
use serde_json::Value;

/// The file in the settings folder: `{"controlPort", "readRoot", "writeRoot", "whenAppClosed",
/// "allowAgentControl"}`, the framework's `AgentSettings`, and `"connectAgents"` ([`AgentPrefs`]).
pub const SETTINGS_FILE: &str = "agents.json";

/// The largest settings file read; the settings are a few short strings.
const MAX_SETTINGS_FILE: u64 = 64 * 1024;

/// The key of PdfCraft's own consent in [`SETTINGS_FILE`] ([`AgentPrefs::connect_agents`]), the
/// name PhotoCraft saves its own under.
pub const CONNECT_AGENTS: &str = "connectAgents";

/// The agent settings as saved: the framework's, and PdfCraft's own consent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentPrefs {
    pub settings: AgentSettings,
    /// Without the suite's `AI-MCP` flag, agents may use the open window: it serves its control
    /// channel on loopback and `pdfcraft-cli mcp` finds it (off by default; Allow Agent Control off
    /// still refuses them). With the flag the ArtCraft Launcher's switch decides instead. As in
    /// PhotoCraft, a saved usable Control Port with no `connectAgents` reads as on; a saved value wins.
    pub connect_agents: bool,
}

impl From<AgentSettings> for AgentPrefs {
    fn from(settings: AgentSettings) -> Self {
        Self { settings, connect_agents: false }
    }
}

impl AgentPrefs {
    /// The saved form read back leniently: a value of the wrong type keeps its default, the rest
    /// still loads.
    pub fn from_json(saved: &serde_json::Map<String, Value>) -> Self {
        let mut settings = AgentSettings::default();
        for (key, value) in saved {
            let Ok(Value::Object(mut one)) = serde_json::to_value(&settings) else { continue };
            if one.contains_key(key) {
                one.insert(key.clone(), value.clone());
                if let Ok(next) = serde_json::from_value(Value::Object(one)) {
                    settings = next;
                }
            }
        }
        let connect_agents = match saved.get(CONNECT_AGENTS) {
            Some(value) => value.as_bool().unwrap_or(false),
            None => saved.get("controlPort").and_then(Value::as_u64).is_some_and(|port| (1..=65535).contains(&port)),
        };
        Self { settings, connect_agents }
    }
}

/// The agent settings saved in `dir`; the defaults when nothing is saved or the file can't be read,
/// so neither the app nor the CLI fails over them. One bad value resets only itself.
pub fn read_prefs(dir: &Path) -> AgentPrefs {
    let Ok(file) = std::fs::File::open(dir.join(SETTINGS_FILE)) else { return AgentPrefs::default() };
    let mut text = String::new();
    if file.take(MAX_SETTINGS_FILE + 1).read_to_string(&mut text).is_err() || text.len() as u64 > MAX_SETTINGS_FILE {
        return AgentPrefs::default();
    }
    let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&text) else { return AgentPrefs::default() };
    AgentPrefs::from_json(&saved)
}

/// The framework's agent settings saved in `dir` ([`read_prefs`]).
pub fn read_settings(dir: &Path) -> AgentSettings {
    read_prefs(dir).settings
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use craft::control::agents::WhenAppClosed;

    // Settings the app saves read back in the CLI, and a damaged file or value never fails it.
    #[test]
    fn saved_settings_read_back_and_bad_values_reset_alone() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-agent-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read_settings(&dir), AgentSettings::default());
        let mut settings = AgentSettings::default();
        settings.read_root = "/in".into();
        settings.when_app_closed = WhenAppClosed::Headless;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SETTINGS_FILE), serde_json::to_vec(&settings).unwrap()).unwrap();
        assert_eq!(read_settings(&dir), settings);
        std::fs::write(dir.join(SETTINGS_FILE), "not json").unwrap();
        assert_eq!(read_settings(&dir), AgentSettings::default());
        std::fs::write(dir.join(SETTINGS_FILE), r#"{"whenAppClosed": "error", "readRoot": 5, "unknown": true}"#).unwrap();
        let read = read_settings(&dir);
        assert_eq!(read.when_app_closed, WhenAppClosed::Error);
        assert_eq!(read.read_root, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // PdfCraft's own consent is off by default; a saved usable port without the key reads as on,
    // as in PhotoCraft, and a saved value wins.
    #[test]
    fn connect_agents_is_off_unless_saved_or_a_port_was() {
        let read = |text: &str| match serde_json::from_str::<Value>(text).unwrap() {
            Value::Object(saved) => AgentPrefs::from_json(&saved).connect_agents,
            _ => unreachable!(),
        };
        assert!(!read("{}"), "off by default");
        assert!(read(r#"{"controlPort": 7878}"#), "a saved port keeps its connection");
        assert!(!read(r#"{"controlPort": 0}"#) && !read(r#"{"controlPort": 70000}"#), "no usable port");
        assert!(!read(r#"{"controlPort": 7878, "connectAgents": false}"#), "a saved choice wins");
    }
}
