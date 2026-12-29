//! `doc_unembed_fonts`: take the programs out of fonts a reader can substitute, or report what
//! that would do.

use pdfcraft_engine::optimize::unembed::{Outcome, Plan, Request};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError};

fn fonts(plan: &Plan) -> Vec<Value> {
    plan.fonts
        .iter()
        .map(|f| {
            let (outcome, reason) = match f.outcome {
                Outcome::Unembed => ("unembed", None),
                Outcome::NotEmbedded => ("not-embedded", None),
                Outcome::NotSelected => ("not-selected", None),
                Outcome::Refused(r) => (r.token(), Some(r.reason())),
            };
            json!({
                "object": f.font.map(|r| r.num),
                "name": f.name,
                "subtype": f.subtype,
                "outcome": outcome,
                "reason": reason,
                "renamed_to": f.renamed_to,
                "program_bytes": f.program_bytes,
                "freed": f.freed,
            })
        })
        .collect()
}

impl Automation {
    pub(crate) fn unembed_fonts(&mut self, a: &Args) -> Result<Value> {
        let names = match a.get("fonts") {
            Some(_) => Some(a.strs("fonts")?.into_iter().map(str::to_string).collect::<Vec<_>>()),
            None => None,
        };
        if names.as_ref().is_some_and(Vec::is_empty) {
            return Err(ToolError::InvalidArgs("fonts must name at least one font; leave it out for every font".into()));
        }
        let keep_subset_tag = a.opt_bool("keep_subset_tag")?.unwrap_or(false);
        let dry_run = a.opt_bool("dry_run")?.unwrap_or(false);
        // Applied, the one pass that changes the document is also the plan reported.
        let (plan, applied) = if dry_run {
            (self.doc(a)?.unembed_fonts_plan(&Request { fonts: names, keep_subset_tag })?, None)
        } else {
            let id = self.doc(a)?.id;
            let plan = self.session.unembed_fonts(id, names, keep_subset_tag)?;
            (plan, Some(self.applied(a)?))
        };
        // A plan that unembeds nothing keeps the declared conformance.
        let loses = if plan.unembedded() == 0 { Vec::new() } else { self.doc(a)?.standards_needing_fonts() };
        let mut out = json!({
            "dry_run": dry_run,
            "status": if plan.applicable() { "applicable" } else { "not-applicable" },
            "unembedded": plan.unembedded(),
            "bytes_freed": plan.bytes_freed,
            "candidate_unembedded": plan.candidates(),
            "candidate_bytes_freed": plan.candidate_bytes_freed,
            "unmatched": plan.unmatched,
            "ambiguous": plan.ambiguous,
            "fonts": fonts(&plan),
            "loses_conformance": loses,
        });
        if let Some(r) = applied
            && let (Some(o), Some(summary)) = (out.as_object_mut(), r.as_object())
        {
            for (k, v) in summary {
                o.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        Ok(out)
    }
}
