//! Measurement groups: list them, add, rename and delete them, and move measurements between them.
use crate::{Args, Automation, Result, ToolError, failed};
use pdfcraft_engine::{
    Edit,
    measure::groups::{At, GroupEdit},
};
use serde_json::{Value, json};

fn group_id(a: &Args, key: &str) -> Result<u32> {
    u32::try_from(a.int(key)?).map_err(|_| ToolError::InvalidArgs(format!("{key} must be a group id from measure_groups")))
}

/// `members`: `[{"page": 1, "index": 1}, …]`, 1-based as `measure_list` reports them.
fn members(a: &Args) -> Result<Vec<At>> {
    let arr = a.get("members").and_then(Value::as_array).ok_or_else(|| ToolError::InvalidArgs("members must be a list of {page, index}".into()))?;
    arr.iter()
        .map(|m| {
            // A misspelt key would otherwise leave the other one to choose a measurement alone.
            if let Some(k) = m.as_object().and_then(|o| o.keys().find(|k| !matches!(k.as_str(), "page" | "index"))) {
                return Err(ToolError::InvalidArgs(format!("each member takes only page and index, not {k:?}")));
            }
            let n = |k: &str| m.get(k).and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok()).filter(|v| *v >= 1).map(|v| v.saturating_sub(1));
            match (n("page"), n("index")) {
                (Some(page), Some(index)) => Ok(At { page, index }),
                _ => Err(ToolError::InvalidArgs("each member needs a page and an index, both from 1".into())),
            }
        })
        .collect()
}

impl Automation {
    pub(crate) fn measurement_groups(&self, a: &Args) -> Result<Value> {
        let listed = self.doc(a)?.measurement_groups().map_err(failed)?;
        let groups: Vec<Value> = listed
            .groups
            .iter()
            .map(|g| {
                let members: Vec<Value> =
                    g.members.iter().map(|m| json!({"page": m.page.saturating_add(1), "index": m.index.saturating_add(1)})).collect();
                json!({"id": g.id, "name": g.name, "count": members.len(), "members": members})
            })
            .collect();
        Ok(json!({"groups": groups, "read_only": listed.read_only}))
    }
    pub(crate) fn measurement_group_edit(&mut self, a: &Args, tool: &str) -> Result<Value> {
        let edit = match tool {
            "measure_group_add" => GroupEdit::Add { name: a.str("name")?.into() },
            "measure_group_rename" => GroupEdit::Rename { group: group_id(a, "group")?, name: a.str("name")?.into() },
            "measure_group_delete" => {
                let move_to = a
                    .opt_int("move_to")?
                    .map(|v| u32::try_from(v).map_err(|_| ToolError::InvalidArgs("move_to must be a group id".into())))
                    .transpose()?;
                GroupEdit::Delete { group: group_id(a, "group")?, move_to }
            }
            _ => GroupEdit::Assign { group: group_id(a, "group")?, members: members(a)? },
        };
        let name = match &edit {
            GroupEdit::Add { name } => Some(name.trim().to_string()),
            _ => None,
        };
        let mut out = self.apply(a, Edit::MeasurementGroup(edit))?;
        if let Some(name) = name {
            let groups = self.doc(a)?.measurement_groups().map_err(failed)?;
            out["group"] = json!(groups.groups.iter().find(|g| g.name == name).map(|g| g.id));
        }
        Ok(out)
    }
}
