//! `view_simulation_profile`: the headless side of View ▸ Simulation profile (soft proof).

use serde_json::{Value, json};

use crate::file_access::Access;
use crate::{Args, Automation, Result, ToolError, failed};

impl Automation {
    pub(crate) fn view_simulation_profile(&mut self, a: &Args) -> Result<Value> {
        let id = self.doc(a)?.id;
        let Some(choice) = a.opt_str("profile")? else {
            return Err(ToolError::InvalidArgs("profile is required: none, output-intent, or the path of an ICC file".into()));
        };
        let profile = match choice {
            "none" => None,
            "output-intent" => Some(self.doc(a)?.output_intent_profile().map_err(failed)?),
            path => {
                let path = self.resolve_for(path, Access::Read, true)?;
                Some(pdfcraft_engine::read_simulation_profile(&path).map_err(ToolError::InvalidArgs)?)
            }
        };
        let kind = match choice {
            "none" | "output-intent" => choice,
            _ => "file",
        };
        let name = profile.as_ref().map(|p| p.name().to_string());
        if self.session.set_simulation_profile(id, profile) {
            // Cached renderers hold the old setting; page_render must read it again.
            self.renderers.remove(&id);
        }
        let mut result = json!({ "profile": kind, "name": name });
        if kind != "none" {
            result["note"] = json!("Approximate: simulated on the rendered sRGB page, without ink values, paper white or black ink.");
        }
        Ok(result)
    }
}
