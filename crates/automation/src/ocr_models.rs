//! `ocr_models`: list the OCR model add-ons found under a folder or the default roots.

use pdfcraft_engine::ocr::addons::{DiscoveryNote, OcrModel, discover_ocr_models};

use super::{Args, Automation, Path, PathBuf, Result, Value, file_access, json};

impl Automation {
    /// Find add-ons under `folder` (or the default roots), check each listed file's SHA-256
    /// unless `verify` is false, and report shadowed duplicates and skipped folders. Only roots,
    /// folders and files inside the automation roots are read; the rest are counted, not named.
    pub(crate) fn ocr_models(&self, a: &Args) -> Result<Value> {
        let verify = a.opt_bool("verify")?.unwrap_or(true);
        let (roots, outside_roots) = match a.opt_str("folder")? {
            Some(folder) => (vec![self.resolve_for(folder, file_access::Access::Read, true)?], 0usize),
            None => {
                let all = pdfcraft_engine::ocr::addons::default_roots();
                let total = all.len();
                let inside: Vec<PathBuf> = all.into_iter().filter(|r| self.readable(r)).collect();
                let outside = total.saturating_sub(inside.len());
                (inside, outside)
            }
        };
        let found = discover_ocr_models(&roots);
        let mut outside_folders = 0usize;
        let mut models = Vec::new();
        for model in &found.models {
            if self.readable(&model.folder) {
                models.push(self.model_json(model, verify));
            } else {
                outside_folders = outside_folders.saturating_add(1);
            }
        }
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
        Ok(json!({
            "roots": roots.iter().map(|r| r.to_string_lossy()).collect::<Vec<_>>(),
            "models": models,
            "shadowed": shadowed,
            "notes": notes,
            "outside_roots": outside_roots,
            "outside_folders": outside_folders,
        }))
    }

    /// Whether `path` lies inside the automation roots (always, without roots).
    fn readable(&self, path: &Path) -> bool {
        self.resolve_for(&path.to_string_lossy(), file_access::Access::Read, true).is_ok()
    }

    fn model_json(&self, model: &OcrModel, verify: bool) -> Value {
        let listed: Vec<&str> = model.listed_files().collect();
        let mut v = json!({
            "name": model.name,
            "engine": model.engine,
            "kind": model.kind().as_str(),
            "label": model.label(),
            "languages": model.languages(),
            "version": model.version(),
            "licence": model.licence(),
            "folder": model.folder.to_string_lossy(),
            "root": model.root.to_string_lossy(),
            "listed_files": listed.len(),
            "verified": false,
        });
        if let Some(program) = model.program() {
            v["program"] = json!(program);
        }
        if listed.is_empty() {
            v["unverified"] = json!("the add-on lists no SHA-256 digests");
        } else if !verify {
            v["unverified"] = json!("verification was not requested");
        } else if let Some(file) = listed.iter().find(|f| !self.readable(&model.file_path(f))) {
            v["unverified"] = json!(format!("{file} is outside the automation read root"));
        } else {
            match model.verify() {
                Ok(_) => v["verified"] = json!(true),
                Err(e) => v["unverified"] = json!(e.to_string()),
            }
        }
        v
    }
}
