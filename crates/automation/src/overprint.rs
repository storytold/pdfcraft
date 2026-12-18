//! Overprint preview as a tool (app-agents.md rule 14): a per-document view setting that draws
//! pages ink by ink, so overprinting shows as it prints. The file itself never changes.

use pdfcraft_engine::OverprintDefault;
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError};

impl Automation {
    /// Switch the document's overprint preview, and which documents open with it, and report both.
    pub(crate) fn view_overprint_preview(&mut self, a: &Args) -> Result<Value> {
        let id = self.doc(a)?.id;
        // Both arguments are read before either setting changes, so a rejected call changes nothing.
        let default = match a.opt_str("default")? {
            Some(name) => Some(OverprintDefault::from_id(name).ok_or_else(|| {
                let names = OverprintDefault::ALL.map(OverprintDefault::id).join(", ");
                ToolError::InvalidArgs(format!("default must be one of: {names}"))
            })?),
            None => None,
        };
        let on = a.opt_bool("on")?;
        if let Some(default) = default {
            self.session.set_overprint_default(default);
        }
        if let Some(on) = on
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
