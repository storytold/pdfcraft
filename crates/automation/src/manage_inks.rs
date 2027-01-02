//! Print production ▸ Ink Manager as a tool (`doc_manage_inks`).

use pdfcraft_engine::ink_manager::{InkChoices, InkOutcome};
use serde_json::{Value, json};

use crate::json::summary;
use crate::{Args, Automation, Result, ToolError, failed};

fn names(a: &Args, key: &str) -> Result<Vec<String>> {
    let wrong = || ToolError::InvalidArgs(format!("{key} must be an array of ink names"));
    match a.get(key) {
        None => Ok(Vec::new()),
        Some(v) => v.as_array().ok_or_else(wrong)?.iter().map(|x| x.as_str().map(str::to_owned).ok_or_else(wrong)).collect(),
    }
}

fn choices(a: &Args) -> Result<InkChoices> {
    let wrong = || ToolError::InvalidArgs("aliases must be an array of {from, to} ink names".into());
    let aliases = match a.get("aliases") {
        None => Vec::new(),
        Some(v) => v
            .as_array()
            .ok_or_else(wrong)?
            .iter()
            .map(|x| {
                let from = x.get("from").and_then(Value::as_str).ok_or_else(wrong)?;
                let to = x.get("to").and_then(Value::as_str).ok_or_else(wrong)?;
                Ok((from.to_owned(), to.to_owned()))
            })
            .collect::<Result<_>>()?,
    };
    Ok(InkChoices { aliases, convert: names(a, "convert")? })
}

impl Automation {
    /// Applies the aliases and the conversion as one undo step. A set of choices the checks refuse
    /// is an invalid-arguments error; nothing to change is not an error and makes no edit.
    pub(crate) fn manage_inks(&mut self, a: &Args) -> Result<Value> {
        let choices = choices(a)?;
        let id = self.doc(a)?.id;
        let plan = self.session.plan_ink_choices(id, &choices).map_err(|e| match e {
            pdfcraft_engine::EditError::Invalid(why) => ToolError::InvalidArgs(why),
            other => failed(other),
        })?;
        let mut out = match plan.edit.clone() {
            Some(edit) => self.apply(a, edit)?,
            None => summary(self.doc(a)?),
        };
        let aliased: Vec<Value> = plan
            .aliases
            .iter()
            .map(|s| {
                json!({
                    "from": s.from, "to": s.to, "spaces": s.counts.spaces, "objects": s.counts.objects,
                    "merged": s.counts.merged, "alternates_differ": s.counts.alternates_differ,
                })
            })
            .collect();
        let outcomes: Vec<Value> = plan
            .outcomes
            .iter()
            .map(|r| {
                let outcome = match r.outcome {
                    InkOutcome::Aliased => "aliased",
                    InkOutcome::Converted => "converted",
                    InkOutcome::Unused => "unused",
                };
                json!({ "ink": r.ink, "outcome": outcome })
            })
            .collect();
        let unused: Vec<&str> = plan.outcomes.iter().filter(|r| r.outcome == InkOutcome::Unused).map(|r| r.ink.as_str()).collect();
        let converted = plan.converted.as_ref().map(crate::spots_to_process::report);
        if let Some(fields) = out.as_object_mut() {
            fields.insert("aliased".into(), json!(aliased));
            fields.insert("unchanged".into(), json!(plan.unchanged));
            fields.insert("outcomes".into(), json!(outcomes));
            fields.insert("unused".into(), json!(unused));
            if let Some(Value::Object(c)) = converted {
                fields.extend(c);
            }
        }
        Ok(out)
    }
}
