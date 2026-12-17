//! Overprint preview as a tool (app-agents.md rule 14): a per-document view setting that draws
//! pages ink by ink, so overprinting shows as it prints. The file itself never changes.

use pdfcraft_engine::OverprintDefault;
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError};

impl Automation {
    /// Switch the document's overprint preview, and which documents open with it, and report both.
    pub(crate) fn view_overprint_preview(&mut self, a: &Args) -> Result<Value> {
        let id = self.doc(a)?.id;
        if let Some(name) = a.opt_str("default")? {
            let Some(default) = OverprintDefault::from_id(name) else {
                let names = OverprintDefault::ALL.map(OverprintDefault::id).join(", ");
                return Err(ToolError::InvalidArgs(format!("default must be one of: {names}")));
            };
            self.session.set_overprint_default(default);
        }
        if let Some(on) = a.opt_bool("on")?
            && self.session.set_overprint_preview(id, on)
        {
            // The cached renderer drew with the old setting; page_render must read it again.
            self.renderers.remove(&id);
        }
        Ok(json!({
            "on": self.session.overprint_preview(id).unwrap_or(false),
            "pdfx": self.session.is_pdfx(id),
            "default": self.session.overprint_default().id(),
        }))
    }
}
