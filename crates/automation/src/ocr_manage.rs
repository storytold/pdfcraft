//! `ocr_model_install` and `ocr_model_remove`: the Manage OCR models dialog's Install and Remove,
//! confined to the automation roots. Nothing is downloaded: a pack comes from a folder or ZIP file
//! already on disk (ArtCraft Launcher's OCR page fetches packs).

use pdfcraft_engine::ocr::addon_manage;
use pdfcraft_engine::ocr::addons::{default_roots, discover_ocr_models_within, roots_for};

use super::{Args, Automation, Result, ToolError, Value, failed, file_access, json};

impl Automation {
    /// Install the pack in `source` (a folder or `.zip` inside the read root) into `folder` (inside
    /// the write root), checked file by file first. `replace` swaps out a pack of the same name.
    pub(crate) fn ocr_model_install(&self, a: &Args) -> Result<Value> {
        let source = self.resolve_for(a.str("source")?, file_access::Access::Read, false)?;
        let folder = self.resolve_for(a.str("folder")?, file_access::Access::Write, true)?;
        let replace = a.opt_bool("replace")?.unwrap_or(false);
        let done = addon_manage::install(&source, &folder, replace).map_err(|e| failed(format!("nothing was installed: {e}")))?;
        let mut out = json!({
            "name": done.name,
            "folder": done.folder.to_string_lossy(),
            "bytes": done.bytes,
            "replaced": done.replaced,
        });
        // An earlier pack folder with a pack of the same name wins; say which, so the caller
        // isn't left wondering why recognition doesn't use the new one.
        let (roots, _) = self.resolve_roots(default_roots());
        if let Some(kept) = discover_ocr_models_within(&roots, |p| self.readable(p)).by_name(&done.name)
            && kept.folder != done.folder
        {
            out["shadowed_by"] = json!(kept.folder.to_string_lossy());
        }
        Ok(out)
    }

    /// Remove the pack `name`, found in `folder` or in the pack folders recognition reads (as
    /// `ocr_models` lists them). The pack and its pack folder must be inside the write root.
    pub(crate) fn ocr_model_remove(&self, a: &Args) -> Result<Value> {
        let name = a.str("name")?;
        let roots = match a.opt_str("folder")? {
            Some(folder) => vec![self.resolve_for(folder, file_access::Access::Read, false)?],
            None => {
                let defaults = match self.ocr_pack_sources(a)? {
                    Some(sources) => roots_for(&sources),
                    None => default_roots(),
                };
                self.resolve_roots(defaults).0
            }
        };
        let found = discover_ocr_models_within(&roots, |p| self.readable(p));
        let model =
            found.by_name(name).ok_or_else(|| ToolError::InvalidArgs(format!("no OCR pack named `{name}` was found (ocr_models lists them)")))?;
        let pack = self.resolve_for(&model.folder.to_string_lossy(), file_access::Access::Write, false)?;
        let root = self.resolve_for(&model.root.to_string_lossy(), file_access::Access::Write, false)?;
        let removed = addon_manage::remove(&pack, &root).map_err(|e| failed(format!("nothing was removed: {e}")))?;
        let mut out = json!({ "name": name, "folder": pack.to_string_lossy(), "freed": removed.freed });
        if let Some((why, left)) = removed.leftover {
            out["leftover"] = json!({ "reason": why, "folder": left.to_string_lossy() });
        }
        Ok(out)
    }
}
