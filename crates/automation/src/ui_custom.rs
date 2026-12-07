//! Theme files and layout presets (`pdfcraft_ui_common`): read, check, write and list them.
//!
//! These tools work on files only, under `--root` like every other tool. They never reach a
//! running app: the desktop app draws a theme file or applies a preset when told to through its
//! own opt-in control channel (`pdfcraft-cli ui --control F set key=theme-file value=…`), or picks
//! up an edit to the theme file it already draws. Every file is data: no field holds a path, a
//! URL or a command.

use serde_json::{Value, json};

use pdfcraft_ui_common::palette::Base;
use pdfcraft_ui_common::preset::{self, Preset};
use pdfcraft_ui_common::theme::{self, Theme, ThemeSpec};
use pdfcraft_ui_common::{Problems, read_capped};

use crate::error::{Result, failed};
use crate::json::Args;
use crate::paths::write_atomic;
use crate::{Automation, ToolError};

/// How a running app is told to use a file, for results to show.
const THEME_HOW: &str = "pdfcraft-cli ui --control <file> set key=theme-file value=<absolute path>";
const PRESET_HOW: &str = "pdfcraft-cli ui --control <file> set key=preset value=<absolute path>";

fn problems_json(p: &Problems) -> Value {
    p.to_json()
}

impl Automation {
    fn read_theme_file(&self, path: &str) -> Result<(std::path::PathBuf, Vec<u8>)> {
        let resolved = self.resolve(path, false)?;
        let bytes = read_capped(&resolved, theme::MAX_BYTES).map_err(failed)?;
        Ok((resolved, bytes))
    }

    /// `ui_theme_get`: a theme file's colours after its base and corrections, or a built-in theme.
    pub(crate) fn ui_theme_get(&self, a: &Args) -> Result<Value> {
        match a.opt_str("path")? {
            Some(path) => {
                if a.get("base").is_some() {
                    return Err(ToolError::InvalidArgs("give path or base, not both: a theme file names its own base".into()));
                }
                let (resolved, bytes) = self.read_theme_file(path)?;
                let theme = theme::load(&bytes).map_err(|p| failed(format!("{}: {p}", resolved.display())))?;
                let mut out = theme.to_json();
                out["path"] = json!(resolved.display().to_string());
                Ok(out)
            }
            None => {
                let base = match a.opt_str("base")?.unwrap_or("light") {
                    "light" => Base::Light,
                    "dark" => Base::Dark,
                    other => return Err(ToolError::InvalidArgs(format!("base must be light or dark, not {other:?}"))),
                };
                Ok(Theme::builtin(base).to_json())
            }
        }
    }

    /// `ui_theme_validate`: everything wrong with a theme, and what would be corrected. Never
    /// writes; a theme with problems is a result (`ok: false`), not a tool error.
    pub(crate) fn ui_theme_validate(&self, a: &Args) -> Result<Value> {
        let strict = a.opt_bool("strict")?.unwrap_or(false);
        let spec = match (a.opt_str("path")?, a.opt_str("text")?) {
            (Some(path), None) => {
                let (resolved, bytes) = self.read_theme_file(path)?;
                theme::parse_bytes(&bytes).map_err(|p| (p, Some(resolved)))
            }
            (None, Some(text)) => {
                if text.len() > theme::MAX_BYTES {
                    return Err(ToolError::InvalidArgs(format!("text is {} bytes; a theme is at most {}", text.len(), theme::MAX_BYTES)));
                }
                theme::parse(text).map_err(|p| (p, None))
            }
            _ => return Err(ToolError::InvalidArgs("give exactly one of path (a theme file) or text (its TOML)".into())),
        };
        let resolved = match spec {
            Ok(spec) => spec.resolve(),
            Err((p, _)) => Err(p),
        };
        Ok(match resolved {
            Ok(theme) => {
                let corrections: Vec<Value> = theme.corrections.iter().map(|c| c.to_json()).collect();
                let ok = !(strict && !corrections.is_empty());
                json!({ "ok": ok, "errors": [], "corrections": corrections, "theme": theme.to_json() })
            }
            Err(p) => json!({ "ok": false, "errors": problems_json(&p), "corrections": [] }),
        })
    }

    /// `ui_theme_set`: write a checked theme file from another file or from inline fields.
    pub(crate) fn ui_theme_set(&mut self, a: &Args) -> Result<Value> {
        let target = a.str("path")?;
        let autocorrect = a.opt_bool("autocorrect")?.unwrap_or(false);
        let overwrite = a.opt_bool("overwrite")?.unwrap_or(false);
        let inline = ["name", "base", "colors", "radius"].iter().any(|k| a.get(k).is_some());
        let spec: ThemeSpec = match (a.opt_str("from")?, inline) {
            (Some(_), true) => return Err(ToolError::InvalidArgs("give from (a theme file) or name/base/colors/radius, not both".into())),
            (Some(from), false) => {
                let (resolved, bytes) = self.read_theme_file(from)?;
                theme::parse_bytes(&bytes).map_err(|p| failed(format!("{}: {p}", resolved.display())))?
            }
            (None, true) => {
                let mut fields = serde_json::Map::new();
                fields.insert("version".into(), json!(theme::VERSION));
                for key in ["name", "base", "colors", "radius"] {
                    if let Some(v) = a.get(key) {
                        fields.insert(key.into(), v.clone());
                    }
                }
                theme::from_json(&Value::Object(fields)).map_err(|p| ToolError::InvalidArgs(p.to_string()))?
            }
            (None, false) => {
                return Err(ToolError::InvalidArgs("give from (a theme file) or the theme inline: name, base and optionally colors, radius".into()));
            }
        };
        let theme = spec.resolve().map_err(|p| failed(p.to_string()))?;
        if !theme.corrections.is_empty() && !autocorrect {
            let why: Vec<String> = theme.corrections.iter().map(|c| c.message()).collect();
            return Err(failed(format!(
                "text would be hard to read: {}. Choose other colours, or pass autocorrect: true to write the corrected ones",
                why.join("; ")
            )));
        }
        let written = theme.corrected_spec();
        let resolved = self.resolve(target, true)?;
        if resolved.exists() && !overwrite {
            return Err(failed(format!("{} exists; pass overwrite: true to replace it", resolved.display())));
        }
        write_atomic(&resolved, written.to_toml().as_bytes())?;
        Ok(json!({
            "path": resolved.display().to_string(),
            "theme": theme.to_json(),
            "corrections": theme.corrections.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
            "apply": THEME_HOW,
        }))
    }

    fn read_preset(&self, path: &str) -> Result<(std::path::PathBuf, Preset)> {
        let resolved = self.resolve(path, false)?;
        let bytes = read_capped(&resolved, preset::MAX_BYTES).map_err(failed)?;
        let preset = preset::parse_bytes(&bytes).map_err(|p| failed(format!("{}: {p}", resolved.display())))?;
        Ok((resolved, preset))
    }

    /// `ui_preset_save`: write a checked layout preset.
    pub(crate) fn ui_preset_save(&mut self, a: &Args) -> Result<Value> {
        let target = a.str("path")?;
        let name = a.str("name")?;
        let settings = a.get("settings").and_then(Value::as_object).ok_or_else(|| Args::wrong("settings", "an object of ui.set keys and values"))?;
        let preset = Preset::from_json(name, settings).map_err(|p| ToolError::InvalidArgs(p.to_string()))?;
        let resolved = self.resolve(target, true)?;
        if resolved.exists() && !a.opt_bool("overwrite")?.unwrap_or(false) {
            return Err(failed(format!("{} exists; pass overwrite: true to replace it", resolved.display())));
        }
        write_atomic(&resolved, preset.to_toml().as_bytes())?;
        Ok(json!({ "path": resolved.display().to_string(), "preset": preset.to_json(), "apply": PRESET_HOW }))
    }

    /// `ui_preset_list`: the presets in a folder, with any that don't read and why.
    pub(crate) fn ui_preset_list(&self, a: &Args) -> Result<Value> {
        let dir = self.resolve(a.str("dir")?, false)?;
        let entries = std::fs::read_dir(&dir).map_err(|e| failed(format!("{}: {e}", dir.display())))?;
        let mut files: Vec<std::path::PathBuf> =
            entries.filter_map(std::result::Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).take(4096).collect();
        files.sort();
        let truncated = files.len() > preset::MAX_LIST;
        files.truncate(preset::MAX_LIST);
        let presets: Vec<Value> = files
            .iter()
            .map(|f| {
                let file = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                // Each file through the root again: a link in the folder may point out of it.
                let read = f
                    .to_str()
                    .ok_or_else(|| "the file name isn't Unicode".to_owned())
                    .and_then(|p| self.resolve(p, false).map_err(|e| e.to_string()))
                    .and_then(|p| read_capped(&p, preset::MAX_BYTES))
                    .and_then(|b| preset::parse_bytes(&b).map_err(|p| p.to_string()));
                match read {
                    Ok(p) => json!({ "file": file, "name": p.name, "settings": p.to_json()["settings"] }),
                    Err(e) => json!({ "file": file, "error": e }),
                }
            })
            .collect();
        Ok(json!({ "dir": dir.display().to_string(), "presets": presets, "truncated": truncated }))
    }

    /// `ui_preset_apply`: the `ui.set` steps a preset makes, and with `current` (a running app's
    /// `ui.state.layout`) which of them change something. It changes nothing itself.
    pub(crate) fn ui_preset_apply(&self, a: &Args) -> Result<Value> {
        let (resolved, preset) = self.read_preset(a.str("path")?)?;
        let current = match a.get("current") {
            None => None,
            Some(Value::Object(o)) => Some(o),
            Some(_) => return Err(Args::wrong("current", "an object, as ui.state.layout reports")),
        };
        let steps: Vec<Value> = preset.settings.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect();
        let changes: Option<Vec<Value>> = current.map(|c| {
            preset
                .settings
                .iter()
                .filter(|(k, v)| c.get(*k).and_then(Value::as_str) != Some(v.as_str()))
                .map(|(k, v)| json!({ "key": k, "from": c.get(*k).cloned().unwrap_or(Value::Null), "to": v }))
                .collect()
        });
        Ok(json!({
            "path": resolved.display().to_string(),
            "name": preset.name,
            "steps": steps,
            "changes": changes,
            "applied": false,
            "apply": PRESET_HOW,
        }))
    }
}
