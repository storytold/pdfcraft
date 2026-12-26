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
        let rect = rect_arg(a)?;
        let path = self.resolve(a.str("path")?, true)?;
        // Another spelling (letter case, a link, a folder that is named and left again, though it
        // is not there) can name the same file.
        let same = |own: &std::path::Path, other: &std::path::Path| {
            own == other || matches!((std::fs::canonicalize(own), std::fs::canonicalize(other)), (Ok(x), Ok(y)) if x == y)
        };
        let is_path = |own: &str| {
            let own = std::path::Path::new(own);
            same(own, &path) || crate::paths::lexical(&path).is_some_and(|resolved| same(own, &resolved))
        };
        if self.doc(a)?.path.as_deref().is_some_and(is_path) {
            return Err(ToolError::InvalidArgs(
                "path is the open document's own file, and the area would replace the whole of it: give another path".into(),
            ));
        }
        let (bytes, report) = self.session.region_pdf(id, page, rect).map_err(failed)?;
        write_atomic(&path, &bytes)?;
        let hidden: Vec<Value> = report.hidden_removed.iter().map(|(k, n)| json!({ "kind": k, "count": n })).collect();
        Ok(json!({
            "path": path.to_string_lossy(),
            "bytes": bytes.len(),
            "area": report.area,
            "glyphs_removed": report.glyphs,
            "images_cut": report.images_changed,
            "images_removed_whole": report.images_removed_whole,
            "paths_cut": report.paths_changed,
            "forms_cut": report.forms_changed,
            "comments_flattened": report.flattened,
            "flatten_error": report.flatten_error,
            "annotations_dropped": report.annotations_dropped,
            "layers_dropped": report.layers_dropped,
            "removed": hidden,
        }))
    }
}

/// `rect` as four numbers; anything else, such as a null or a string among them, is refused.
fn rect_arg(a: &Args) -> Result<[f64; 4]> {
    let bad = || ToolError::InvalidArgs("rect must be 4 numbers".into());
    let items = a.get("rect").and_then(Value::as_array).ok_or_else(bad)?;
    let r: Vec<f64> = items.iter().map(|v| v.as_f64().ok_or_else(bad)).collect::<Result<_>>()?;
    <[f64; 4]>::try_from(r).map_err(|_| bad())
}
