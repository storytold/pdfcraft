//! `ocr_models`: list the OCR model add-ons found under a folder or the default roots.

use pdfcraft_engine::ocr::addon_manage;
use pdfcraft_engine::ocr::addons::{
    DiscoveryNote, OcrModel, PackSources, VerifyBudget, default_roots, discover_ocr_models_within, pack_sources, roots_for,
};

use std::path::PathBuf;

use super::{Args, Automation, Path, Result, ToolError, Value, file_access, json};

impl Automation {
    /// Find add-ons under `folder` (or the default roots that exist), check each listed file's SHA-256
    /// unless `verify` is false, and report shadowed duplicates and skipped folders. Only roots,
    /// folders and files inside the automation roots are read; the rest are counted, not named.
    pub(crate) fn ocr_models(&self, a: &Args) -> Result<Value> {
        let defaults = match self.ocr_pack_sources(a)? {
            Some(sources) => roots_for(&sources),
            None => default_roots(),
        };
        self.ocr_models_with(a, defaults)
    }

    /// The pack sources an OCR call names with `launcher_packs` and `pack_folder`, applied to the
    /// app's own choice for this call only; `None` when it names neither. `pack_folder` must be a
    /// folder inside the automation read root, and is read before the app's own pack folders.
    pub(crate) fn ocr_pack_sources(&self, a: &Args) -> Result<Option<PackSources>> {
        let launcher = a.opt_bool("launcher_packs")?;
        let folder = a.opt_str("pack_folder")?;
        if launcher.is_none() && folder.is_none() {
            return Ok(None);
        }
        let mut sources = pack_sources();
        if let Some(on) = launcher {
            sources.launcher = on;
        }
        if let Some(folder) = folder {
            let dir = self.resolve_for(folder, file_access::Access::Read, false)?;
            if !dir.is_dir() {
                return Err(ToolError::InvalidArgs(format!("pack_folder is not a folder: {folder}")));
            }
            sources.folders.insert(0, dir);
        }
        Ok(Some(sources))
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
        let folders: Vec<Value> = roots.iter().filter(|r| self.readable(r)).map(|r| self.pack_folder_json(r)).collect();
        Ok(json!({
            "roots": searched,
            "folders": folders,
            "models": models,
            "shadowed": shadowed,
            "notes": notes,
            "outside": found.outside.saturating_add(refused),
        }))
    }

    /// Each root resolved as a `folder` argument is, so a relative one (from `PDFCRAFT_MODELS`)
    /// is read inside the automation root rather than the working folder; refused ones are
    /// counted, not named.
    pub(crate) fn resolve_roots(&self, roots: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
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

    /// A pack folder: whether it exists and whether `ocr_model_install` and `ocr_model_remove`
    /// may write to it (this app can, and it is inside the automation write root), and why not.
    fn pack_folder_json(&self, folder: &Path) -> Value {
        let writable = match self.resolve_for(&folder.to_string_lossy(), file_access::Access::Write, true) {
            Ok(_) => addon_manage::writable(folder),
            Err(_) => Err("it is outside the automation write root".to_string()),
        };
        let mut v = json!({ "folder": folder.to_string_lossy(), "exists": folder.is_dir(), "writable": writable.is_ok() });
        if let Err(why) = writable {
            v["read_only"] = json!(why);
        }
        v
    }

    fn model_json(&self, model: &OcrModel, budget: Option<&mut VerifyBudget>) -> Value {
        let listed = model.listed_files().count();
        let mut v = json!({
            "bytes": addon_manage::size_on_disk(&model.folder),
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

    /// `launcher_packs` and `pack_folder` set where one call looks, without changing the app's
    /// choice: the folder is read before the app's own, the launcher's shared folder can be left
    /// out, and a folder outside the automation root is refused. The recognition tools get the
    /// same roots through their settings.
    #[test]
    fn a_call_can_name_its_own_pack_folder_and_leave_out_the_launchers() {
        let base = std::env::temp_dir().join(format!("pdfcraft-ocr-models-sources-{}", std::process::id()));
        let (dir, outside) = (base.join("in"), base.join("out"));
        let addon = dir.join("my-packs").join("mine");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(addon.join("pdfcraft-ocr-model.txt"), "name = mine\nengine = tesseract\n").unwrap();
        let a = Automation::new().with_root(&dir).unwrap();
        let before = pack_sources();

        assert_eq!(a.ocr_pack_sources(&Args(&json!({}))).unwrap(), None, "neither argument: the app's choice");
        let sources = a.ocr_pack_sources(&Args(&json!({ "pack_folder": "my-packs", "launcher_packs": false }))).unwrap().unwrap();
        assert!(!sources.launcher);
        assert_eq!(sources.folders.first().map(|f| f.ends_with("my-packs")), Some(true), "{sources:?}");
        assert_eq!(pack_sources(), before, "the app's choice is untouched");

        let out = a.ocr_models(&Args(&json!({ "pack_folder": "my-packs", "launcher_packs": false, "verify": false }))).unwrap();
        assert!(out["models"].as_array().unwrap().iter().any(|m| m["name"] == "mine"), "{out}");
        if let Some(shared) = pdfcraft_engine::ocr::addons::shared_root() {
            let shared = shared.to_string_lossy().into_owned();
            assert!(!out["roots"].as_array().unwrap().iter().any(|r| r.as_str() == Some(shared.as_str())), "{out}");
        }

        let settings = a.ocr_settings(&Args(&json!({ "pack_folder": "my-packs" }))).unwrap();
        assert!(settings.pack_roots.as_ref().is_some_and(|r| r.iter().any(|p| p.ends_with("my-packs"))), "{:?}", settings.pack_roots);
        assert_eq!(a.ocr_settings(&Args(&json!({}))).unwrap().pack_roots, None);

        let refused = a.ocr_pack_sources(&Args(&json!({ "pack_folder": outside.to_string_lossy() })));
        assert!(refused.is_err(), "a folder outside the automation root is refused");
        let missing = a.ocr_pack_sources(&Args(&json!({ "pack_folder": "no-such-folder" })));
        assert!(missing.is_err(), "a pack folder must exist");
        let _ = std::fs::remove_dir_all(&base);
    }
}
