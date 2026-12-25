//! `ocr_engines`, and the `engine`, `model` and `language` arguments the recognize tools share.

use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
use pdfcraft_engine::ocr::addons::default_roots;
use pdfcraft_engine::ocr::{EngineChoice, OcrSettings, addon_manifest, engines, languages};

use super::{Args, Automation, Path, Result, ToolError, Value, file_access, json};

/// The web build reads no add-on folders.
#[cfg(target_arch = "wasm32")]
fn default_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(target_arch = "wasm32")]
impl Automation {
    /// The web build has no add-on roots to resolve (`ocr_models`, which resolves them, is
    /// native only).
    pub(crate) fn resolve_roots(&self, roots: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
        (Vec::new(), roots.len())
    }
}

impl Automation {
    /// Every engine a recognize tool may name: ocrs, tesseract and each OCR add-on found under
    /// the default roots, with the languages it reads and, when it cannot run, why. Add-on folders
    /// outside the automation read root are counted, not read.
    pub(crate) fn ocr_engines(&self) -> Result<Value> {
        self.ocr_engines_with(default_roots())
    }

    /// [`ocr_engines`](Self::ocr_engines) with `defaults` standing in for the default roots.
    fn ocr_engines_with(&self, defaults: Vec<PathBuf>) -> Result<Value> {
        let (roots, refused) = self.resolve_roots(defaults);
        let list = engines::engine_list_within(&OcrSettings::default(), Some(&roots), &|p| self.readable(p));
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
        Ok(json!({ "engines": entries, "notes": list.notes, "outside": list.outside.saturating_add(refused) }))
    }

    /// The default add-on roots resolved inside the automation read root, and how many were
    /// refused.
    pub(crate) fn addon_roots(&self) -> (Vec<PathBuf>, usize) {
        self.resolve_roots(default_roots())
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
                _ => {
                    model = Some(addon_name(e).map_err(|c| {
                        ToolError::InvalidArgs(format!("unsupported engine {e:?}: not ocrs, tesseract or auto, and not an add-on name ({c})"))
                    })?)
                }
            }
        }
        if let Some(m) = a.opt_str("model")? {
            let m = addon_name(m).map_err(|c| ToolError::InvalidArgs(format!("model {m:?} is not an add-on name ({c})")))?;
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

/// An add-on name, as a manifest's `name` must be; the error is why it is not one.
fn addon_name(name: &str) -> std::result::Result<String, String> {
    addon_manifest::checked_name(name.trim()).map_err(|e| e.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A relative default root is read inside the automation root, not the working folder, and a
    /// default root outside it is counted, not read.
    #[test]
    fn relative_default_roots_are_listed_inside_the_automation_root() {
        let base = std::env::temp_dir().join(format!("pdfcraft-ocr-engines-roots-{}", std::process::id()));
        let (dir, outside) = (base.join("in"), base.join("out"));
        let addon = dir.join("rel-engines-root").join("one");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(outside.join("two")).unwrap();
        std::fs::write(addon.join("pdfcraft-ocr-model.txt"), "name = one\nengine = ocrs\n").unwrap();
        std::fs::write(outside.join("two").join("pdfcraft-ocr-model.txt"), "name = two\nengine = ocrs\n").unwrap();
        let a = Automation::new().with_root(&dir).unwrap();
        let out = a.ocr_engines_with(vec![PathBuf::from("rel-engines-root"), outside.clone()]).unwrap();
        let names: Vec<&str> = out["engines"].as_array().unwrap().iter().filter_map(|e| e["name"].as_str()).collect();
        assert!(names.contains(&"one") && !names.contains(&"two"), "{out}");
        assert_eq!(out["outside"], 1, "{out}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
