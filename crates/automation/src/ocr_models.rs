//! `ocr_models`: list the OCR model add-ons found under a folder or the default roots.

use pdfcraft_engine::ocr::addons::{DiscoveryNote, OcrModel, VerifyBudget, default_roots, discover_ocr_models_within};

use std::path::PathBuf;

use super::{Args, Automation, Path, Result, Value, file_access, json};

impl Automation {
    /// Find add-ons under `folder` (or the default roots that exist), check each listed file's SHA-256
    /// unless `verify` is false, and report shadowed duplicates and skipped folders. Only roots,
    /// folders and files inside the automation roots are read; the rest are counted, not named.
    pub(crate) fn ocr_models(&self, a: &Args) -> Result<Value> {
        self.ocr_models_with(a, default_roots())
    }

    /// [`ocr_models`](Self::ocr_models) with `defaults` standing in for the default roots.
    fn ocr_models_with(&self, a: &Args, defaults: Vec<PathBuf>) -> Result<Value> {
        let verify = a.opt_bool("verify")?.unwrap_or(true);
        let (roots, refused) = match a.opt_str("folder")? {
            Some(folder) => (vec![self.resolve_for(folder, file_access::Access::Read, true)?], 0),
            None => {
                let (roots, refused) = self.resolve_roots(defaults);
                (roots.into_iter().filter(|r| r.is_dir()).collect(), refused)
            }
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
            "outside": found.outside.saturating_add(refused),
        }))
    }

    /// Each root resolved as a `folder` argument is, so a relative one (from `PDFCRAFT_MODELS`)
    /// is read inside the automation root rather than the working folder; refused ones are
    /// counted, not named.
    fn resolve_roots(&self, roots: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
        let mut refused = 0usize;
        let resolved = roots
            .into_iter()
            .filter_map(|r| {
                let ok = self.resolve_for(&r.to_string_lossy(), file_access::Access::Read, true).ok();
                refused = refused.saturating_add(usize::from(ok.is_none()));
                ok
            })
            .collect();
        (resolved, refused)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A relative default root is read inside the automation root, not the working folder, and a
    /// default root outside it is counted, not named.
    #[test]
    fn relative_default_roots_are_read_inside_the_automation_root() {
        let base = std::env::temp_dir().join(format!("pdfcraft-ocr-models-roots-{}", std::process::id()));
        let (dir, outside) = (base.join("in"), base.join("out"));
        let addon = dir.join("rel-addons-root").join("one");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(addon.join("pdfcraft-ocr-model.txt"), "name = one\nengine = ocrs\n").unwrap();
        let a = Automation::new().with_root(&dir).unwrap();
        let defaults = vec![PathBuf::from("rel-addons-root"), outside.clone(), PathBuf::from("no-such-root")];
        let out = a.ocr_models_with(&Args(&json!({})), defaults).unwrap();
        assert!(out["notes"].as_array().unwrap().is_empty(), "a missing default root is not reported: {out}");
        assert_eq!(out["models"][0]["name"], "one", "{out}");
        assert_eq!(out["outside"], 1, "{out}");
        let roots = out["roots"].as_array().unwrap();
        assert_eq!(roots.len(), 1, "{out}");
        assert!(roots[0].as_str().unwrap().starts_with(&*a.root.as_ref().unwrap().to_string_lossy()), "{out}");
        let _ = std::fs::remove_dir_all(&base);
    }
}
