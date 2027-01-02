//! Measurement groups: list them, add, rename and delete them, move measurements between them,
//! and set a group's scale and number format.
use crate::{Args, Automation, Result, ToolError, failed};
use pdfcraft_engine::{
    Edit,
    measure::group_scale::{Fraction, GroupScale, ScaleEntry, ScaleState, Unit},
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

fn unit(a: &Args) -> Result<Option<Unit>> {
    a.opt_str("unit")?
        .map(|u| Unit::from_token(u).ok_or_else(|| ToolError::InvalidArgs("unit must be mm, cm, m, km, in, ft, ft-in, yd or mi".into())))
        .transpose()
}

/// A group scale as the tools report it.
fn scale_json(s: &GroupScale) -> Value {
    let (state, per_point) = match s.state {
        ScaleState::Never => ("never", None),
        ScaleState::One => ("one", s.per_point()),
        ScaleState::Calibrated { per_point } => ("calibrated", Some(per_point)),
    };
    let mut out = json!({"state": state, "unit": s.unit.token(), "units_per_point": per_point, "comma": s.comma});
    match s.fraction {
        Fraction::Decimal { places } => out["places"] = json!(places),
        Fraction::Fraction { denominator, reduce } => {
            out["denominator"] = json!(denominator);
            out["reduce"] = json!(reduce);
        }
    }
    out
}

/// A stored scale this build can't read is only ever replaced whole: the caller must name the
/// unit and the state (or `units_per_point`), so a formatting-only edit never writes defaults.
fn replacement_given(a: &Args) -> Result<()> {
    if unit(a)?.is_some() && (a.opt_str("state")?.is_some() || a.opt_num("units_per_point")?.is_some()) {
        return Ok(());
    }
    Err(failed(
        "this group's stored scale can't be read, so it is left as it is; to replace it, pass unit with state (never, one or calibrated) or units_per_point",
    ))
}

/// `current` with the arguments of `measure_group_scale` applied: a new unit first, converting a
/// calibrated scale so lengths stay the same, then the state and format.
fn scale_args(a: &Args, current: GroupScale) -> Result<GroupScale> {
    let mut s = match unit(a)? {
        Some(u) if u != current.unit => current.with_unit(u),
        _ => current,
    };
    let value = a.opt_num("units_per_point")?;
    s.state = match (a.opt_str("state")?, value) {
        (Some("never"), None) => ScaleState::Never,
        (Some("one"), None) => ScaleState::One,
        (Some("calibrated") | None, Some(per_point)) => ScaleState::Calibrated { per_point },
        (Some("calibrated"), None) => return Err(failed("a calibrated scale needs units_per_point")),
        (None, None) => s.state,
        _ => return Err(failed("state must be never, one or calibrated; units_per_point goes with calibrated only")),
    };
    let places = a.opt_int("places")?.map(|p| u8::try_from(p).map_err(|_| failed("places must be between 0 and 6"))).transpose()?;
    let denominator =
        a.opt_int("denominator")?.map(|d| u32::try_from(d).map_err(|_| failed("denominator must be between 1 and 65536"))).transpose()?;
    s.fraction = match (places, denominator, s.fraction) {
        (Some(_), Some(_), _) => return Err(failed("pass places or denominator, not both")),
        (Some(places), None, _) => Fraction::Decimal { places },
        (None, Some(denominator), Fraction::Fraction { reduce, .. }) => Fraction::Fraction { denominator, reduce },
        (None, Some(denominator), _) => Fraction::Fraction { denominator, reduce: true },
        (None, None, f) => f,
    };
    if let Some(r) = a.opt_bool("reduce")? {
        match &mut s.fraction {
            Fraction::Fraction { reduce, .. } => *reduce = r,
            Fraction::Decimal { .. } => return Err(failed("reduce applies to fractions; pass denominator too")),
        }
    }
    if let Some(comma) = a.opt_bool("comma")? {
        s.comma = comma;
    }
    s.validate().map_err(failed)?;
    Ok(s)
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
                let scale = g.scale.as_ref().map(scale_json);
                json!({"id": g.id, "name": g.name, "count": members.len(), "members": members, "scale": scale, "kept": g.kept})
            })
            .collect();
        Ok(json!({"groups": groups, "read_only": listed.read_only, "kept_incomplete": listed.kept_incomplete}))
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
            "measure_group_scale" => {
                let group = group_id(a, "group")?;
                let listed = self.doc(a)?.measurement_groups().map_err(failed)?;
                let current = listed.groups.iter().find(|g| g.id == group).ok_or_else(|| failed("there is no such measurement group"))?;
                let base = match current.scale {
                    Some(stored) => stored,
                    None => {
                        replacement_given(a)?;
                        GroupScale::default()
                    }
                };
                GroupEdit::SetScale { group, scale: scale_args(a, base)? }
            }
            "measure_group_calibrate" => GroupEdit::Calibrate { group: group_id(a, "group")?, entry: self.scale_entry(a)? },
            _ => GroupEdit::Assign { group: group_id(a, "group")?, members: members(a)? },
        };
        let name = match &edit {
            GroupEdit::Add { name } => Some(name.trim().to_string()),
            _ => None,
        };
        let rescaled = match &edit {
            GroupEdit::SetScale { group, .. } | GroupEdit::Calibrate { group, .. } | GroupEdit::Assign { group, .. } => Some(*group),
            _ => None,
        };
        let mut out = self.apply(a, Edit::MeasurementGroup(edit))?;
        if name.is_some() || rescaled.is_some() {
            let groups = self.doc(a)?.measurement_groups().map_err(failed)?;
            let g = groups.groups.iter().find(|g| name.as_ref().map_or(Some(g.id) == rescaled, |n| &g.name == n));
            if name.is_some() {
                out["group"] = json!(g.map(|g| g.id));
            } else if let Some(g) = g {
                out["scale"] = json!(g.scale.as_ref().map(scale_json));
                // Members another application drew keep their own value: say so rather than
                // reporting every member measured again.
                out["kept"] = json!(g.kept);
                out["kept_incomplete"] = json!(groups.kept_incomplete);
            }
        }
        Ok(out)
    }
    /// The entry of `measure_group_calibrate`: two points on a page and their real length, or
    /// a ratio.
    fn scale_entry(&self, a: &Args) -> Result<ScaleEntry> {
        let unit = unit(a)?.ok_or_else(|| ToolError::InvalidArgs("unit is required".into()))?;
        match (a.get("points").is_some(), a.opt_num("paper")?, a.opt_num("real")?) {
            (true, None, None) => {
                let (page, points) = self.measurement_points(a)?;
                let [from, to] = points.as_slice() else { return Err(failed("calibration needs exactly two points")) };
                let length = a.opt_num("distance")?.ok_or_else(|| failed("calibration needs the real distance between the points"))?;
                Ok(ScaleEntry::Length { page, from: *from, to: *to, length, unit })
            }
            (false, Some(paper), Some(real)) => Ok(ScaleEntry::Ratio { paper, real, unit }),
            _ => Err(failed("pass page, points and distance, or a ratio as paper and real")),
        }
    }
}
