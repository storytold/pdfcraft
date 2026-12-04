//! `ocr_models`: list the OCR model add-ons found under a folder or the default roots.

use pdfcraft_engine::ocr::addons::{DiscoveryNote, OcrModel, VerifyBudget, default_roots, discover_ocr_models_within};

use super::{Args, Automation, Path, Result, Value, file_access, json};

impl Automation {
    /// Find add-ons under `folder` (or the default roots), check each listed file's SHA-256
    /// unless `verify` is false, and report shadowed duplicates and skipped folders. Only roots,
    /// folders and files inside the automation roots are read; the rest are counted, not named.
    pub(crate) fn ocr_models(&self, a: &Args) -> Result<Value> {
        let verify = a.opt_bool("verify")?.unwrap_or(true);
        let roots = match a.opt_str("folder")? {
            Some(folder) => vec![self.resolve_for(folder, file_access::Access::Read, true)?],
            None => default_roots(),
        };
        let found = discover_ocr_models_within(&roots, |p| self.readable(p));
        let mut budget = VerifyBudget::default();
        let models: Vec<Value> = found.models.iter().map(|m| self.model_json(m, verify.then_some(&mut budget))).collect();
        let mut shadowed = Vec::new();
        let mut notes = Vec::new();
        for note in &found.notes {
            match note {
                DiscoveryNote::Shadowed { name, kept, ignored } => shadowed.push(json!({
                    "name": name, "folder": ignored.to_string_lossy(), "shadowed_by": kept.to_string_lossy(),
                })),
                other => notes.push(json!(other.to_string())),
            }
        }
        let searched: Vec<_> = roots.iter().filter(|r| self.readable(r)).map(|r| r.to_string_lossy()).collect();
        Ok(json!({
            "roots": searched,
            "models": models,
            "shadowed": shadowed,
            "notes": notes,
            "outside": found.outside,
        }))
    }

    /// Whether `path` lies inside the automation read root (always, without roots).
    fn readable(&self, path: &Path) -> bool {
        self.resolve_for(&path.to_string_lossy(), file_access::Access::Read, true).is_ok()
    }

    fn model_json(&self, model: &OcrModel, budget: Option<&mut VerifyBudget>) -> Value {
        let listed = model.listed_files().count();
        let mut v = json!({
            "name": model.name,
            "engine": model.engine,
            "label": model.label(),
            "languages": model.languages(),
            "version": model.version(),
            "licence": model.licence(),
            "folder": model.folder.to_string_lossy(),
            "root": model.root.to_string_lossy(),
            "listed_files": listed,
            "verified": false,
        });
        match budget {
            _ if listed == 0 => v["unverified"] = json!("the add-on lists no SHA-256 digests"),
            None => v["unverified"] = json!("verification was not requested"),
            Some(budget) => match model.verify_within(budget, |p| self.readable(p)) {
                Ok(_) => v["verified"] = json!(true),
                Err(e) => v["unverified"] = json!(e.to_string()),
            },
        }
        v
    }
}
