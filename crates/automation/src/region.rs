//! `doc_export_area_pdf`: save an area of one page as a new one-page PDF with everything outside
//! it removed from the file.

use serde_json::{Value, json};

use crate::paths::write_atomic;
use crate::{Args, Automation, Result, ToolError, failed};

impl Automation {
    /// Write `rect` (points from the top-left of the page as displayed, like `redact_mark`'s) of
    /// `page` to `path`. Includes unsaved edits; the open document is not changed. Refused where
    /// copying or page extraction is not permitted, and where outside content could not be cut.
    pub(crate) fn export_area_pdf(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc_to_copy(a)?;
        let id = doc.id;
        let page = self.page(a)?;
        let r: Vec<f64> = a.get("rect").and_then(Value::as_array).map(|x| x.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
        let rect = <[f64; 4]>::try_from(r).map_err(|_| ToolError::InvalidArgs("rect must be 4 numbers".into()))?;
        let path = self.resolve(a.str("path")?, true)?;
        let (bytes, report) = self.session.region_pdf(id, page, rect).map_err(failed)?;
        write_atomic(&path, &bytes)?;
        let hidden: Vec<Value> = report.hidden_removed.iter().map(|(k, n)| json!({ "kind": k, "count": n })).collect();
        Ok(json!({
            "path": path.to_string_lossy(),
            "bytes": bytes.len(),
            "area": report.area,
            "glyphs_removed": report.glyphs,
            "images_cut": report.images_changed,
            "paths_cut": report.paths_changed,
            "forms_cut": report.forms_changed,
            "comments_flattened": report.flattened,
            "flatten_error": report.flatten_error,
            "annotations_dropped": report.annotations_dropped,
            "layers_dropped": report.layers_dropped,
            "removed": hidden,
            "unverifiable": report.unverifiable,
        }))
    }
}
