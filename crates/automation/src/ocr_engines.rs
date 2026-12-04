//! `ocr_engines`, and the `engine`, `model` and `language` arguments the recognize tools share.

use pdfcraft_engine::ocr::{EngineChoice, OcrSettings, addon_manifest, engines, languages};

use super::{Args, Automation, Path, Result, ToolError, Value, file_access, json};

impl Automation {
    /// Every engine a recognize tool may name: ocrs, tesseract and each OCR add-on found under
    /// the default roots, with the languages it reads and, when it cannot run, why. Add-on folders
    /// outside the automation read root are counted, not read.
    pub(crate) fn ocr_engines(&self) -> Result<Value> {
        let list = engines::engine_list_within(&OcrSettings::default(), &|p| self.readable(p));
        let entries: Vec<Value> = list
            .entries
            .iter()
            .map(|e| {
                let mut v = json!({
                    "name": e.name,
                    "engine": e.engine,
                    "source": e.source.name(),
                    "label": e.label,
                    "languages": e.languages,
                    "runnable": e.runnable(),
                });
                if let Some(folder) = &e.folder {
                    v["folder"] = json!(folder.to_string_lossy());
                }
                if let Some(why) = &e.why_not {
                    v["unavailable"] = json!(why);
                }
                v
            })
            .collect();
        Ok(json!({ "engines": entries, "notes": list.notes, "outside": list.outside }))
    }

    /// Whether `path` lies inside the automation read root (always, without roots).
    pub(crate) fn readable(&self, path: &Path) -> bool {
        self.resolve_for(&path.to_string_lossy(), file_access::Access::Read, true).is_ok()
    }

    /// Apply `engine` (a built-in engine or an add-on name), `model` (an add-on name) and
    /// `language` (one code or a `+` set) to `settings`. An unknown engine, two different add-on
    /// names, or a language the chosen built-in engine does not read is an error; an add-on's
    /// languages are checked against its manifest when the engines are built.
    pub(crate) fn ocr_engine_args(&self, a: &Args, settings: &mut OcrSettings) -> Result<()> {
        let mut model = None;
        if let Some(e) = a.opt_str("engine")? {
            match e.trim().to_ascii_lowercase().as_str() {
                "ocrs" => settings.engine = EngineChoice::Ocrs,
                "tesseract" => settings.engine = EngineChoice::Tesseract,
                "auto" | "automatic" | "ensemble" => settings.engine = EngineChoice::Auto,
                _ => model = Some(addon_name(e)?),
            }
        }
        if let Some(m) = a.opt_str("model")? {
            let m = addon_name(m)?;
            if let Some(other) = model.as_ref().filter(|n| **n != m) {
                return Err(ToolError::InvalidArgs(format!("engine names the add-on {other:?} but model names {m:?}")));
            }
            model = Some(m);
        }
        settings.model = model;
        if let Some(l) = a.opt_str("language")? {
            settings.language = checked_language(l, settings)?;
        }
        Ok(())
    }
}

/// An add-on name, as a manifest's `name` must be.
fn addon_name(name: &str) -> Result<String> {
    addon_manifest::checked_name(name.trim())
        .map_err(|e| ToolError::InvalidArgs(format!("unsupported engine {name:?}: not ocrs, tesseract or auto, and not an add-on name ({e})")))
}

/// `language` as a normalised set, every code one the chosen built-in engine reads.
fn checked_language(language: &str, settings: &OcrSettings) -> Result<String> {
    let codes = languages::parse_set(language).map_err(ToolError::InvalidArgs)?;
    if settings.model.is_none() {
        let unread = engines::unread_languages(language, settings.engine, None).map_err(ToolError::InvalidArgs)?;
        if !unread.is_empty() {
            let offered = engines::offered_languages(settings.engine, None);
            return Err(ToolError::InvalidArgs(format!(
                "unsupported language {} for engine {} (supported: {})",
                unread.join(", "),
                settings.engine.name(),
                offered.join(", ")
            )));
        }
    }
    Ok(codes.join("+"))
}
