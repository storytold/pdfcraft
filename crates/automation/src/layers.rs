//! Layers (optional content groups) as tools (app-agents.md rule 14): the Layers panel's eye
//! icon (#2986), a per-document view setting that never changes the file, and the layer
//! properties and new layer, which do.

use pdfcraft_engine::{Edit, LayerEdit, LayerOutputState, LayerProperties};
use serde_json::{Value, json};

use crate::error::failed;
use crate::{Args, Automation, Result, ToolError};

impl Automation {
    /// Show or hide a layer, named by `layer`: its name as `doc_info` lists it, or its 1-based
    /// position in that list. A name picks every layer that has it, since CAD exporters often
    /// write one group per page or per drawing under the same name.
    pub(crate) fn layer_set(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let visible = a.opt_bool("visible")?.ok_or_else(|| ToolError::InvalidArgs("missing argument visible".into()))?;
        let targets = layer_targets(a, "layer", &doc.info.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>())?;
        let mut changed = false;
        for i in targets {
            changed |= self.session.set_layer_visible(id, i, visible);
        }
        if changed {
            // The cached renderer drew with the old visibility; page_render must read it again.
            self.renderers.remove(&id);
        }
        let layers = &self.doc(a)?.info.layers;
        Ok(json!({ "layers": layers.iter().map(|l| json!({ "name": l.name, "visible": l.visible })).collect::<Vec<_>>() }))
    }

    /// Read or change the properties of the layers `layer` names (as [`Self::layer_set`] does):
    /// with no change given, only reads them.
    pub(crate) fn layer_properties(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let names: Vec<&str> = doc.info.layers.iter().map(|l| l.name.as_str()).collect();
        let ids: Vec<(u32, u16)> = layer_targets(a, "layer", &names)?.into_iter().filter_map(|i| doc.info.layers.get(i).map(|l| l.id)).collect();
        let edit = layer_edit(a)?;
        let mut out = if edit == LayerEdit::default() { json!({}) } else { self.apply(a, Edit::SetLayerProperties { layers: ids.clone(), edit })? };
        let props = ids.iter().map(|l| self.session.layer_properties(id, *l).map(|p| props_json(&p))).collect::<std::result::Result<Vec<_>, _>>();
        out["layers"] = json!(props.map_err(failed)?);
        Ok(out)
    }

    /// Add an empty layer named `name`, with the properties the other arguments give.
    pub(crate) fn layer_add(&mut self, a: &Args) -> Result<Value> {
        let name = a.str("name")?.to_string();
        let edit = LayerEdit { name: None, ..layer_edit(a)? };
        self.apply(a, Edit::AddLayer { name, edit })
    }

    /// Delete the layers `layer` names; `content` says whether what they drew stays on the page
    /// (`keep`, the default) or goes with them (`remove`).
    pub(crate) fn layer_delete(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let names: Vec<&str> = doc.info.layers.iter().map(|l| l.name.as_str()).collect();
        let layers: Vec<(u32, u16)> = layer_targets(a, "layer", &names)?.into_iter().filter_map(|i| doc.info.layers.get(i).map(|l| l.id)).collect();
        let remove_content = match a.opt_str("content")? {
            None | Some("keep") => false,
            Some("remove") => true,
            Some(other) => return Err(ToolError::InvalidArgs(format!("content must be keep or remove, not {other}"))),
        };
        self.apply(a, Edit::DeleteLayer { layers, remove_content })
    }

    /// Merge the layers `layer` names into the one `into` names (a single layer).
    pub(crate) fn layer_merge(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let names: Vec<&str> = doc.info.layers.iter().map(|l| l.name.as_str()).collect();
        let id = |i: usize| doc.info.layers.get(i).map(|l| l.id);
        let into = layer_targets(a, "into", &names)?;
        let [target] = into.as_slice() else {
            return Err(ToolError::InvalidArgs("into must name a single layer; use its 1-based position when several share a name".into()));
        };
        let target = id(*target).ok_or_else(|| ToolError::InvalidArgs("no such layer".into()))?;
        let merged: Vec<(u32, u16)> = layer_targets(a, "layer", &names)?.into_iter().filter_map(id).collect();
        self.apply(a, Edit::MergeLayers { target, merged })
    }
}

/// The positions in `names` (doc_info's layer list) that the argument `key` picks: every layer
/// with that name, or the one at that 1-based position.
fn layer_targets(a: &Args, key: &str, names: &[&str]) -> Result<Vec<usize>> {
    let targets: Vec<usize> = match a.get(key) {
        Some(Value::String(name)) => names.iter().enumerate().filter(|(_, n)| **n == name.as_str()).map(|(i, _)| i).collect(),
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 && usize::try_from(n - 1).is_ok_and(|i| i < names.len()) => vec![(n - 1) as usize],
            Some(_) => Vec::new(),
            None => return Err(ToolError::InvalidArgs(format!("{key} must be a layer name or its 1-based position in doc_info's layers"))),
        },
        None => return Err(ToolError::InvalidArgs(format!("missing argument {key}"))),
    };
    if targets.is_empty() {
        return Err(ToolError::InvalidArgs(if names.is_empty() {
            "the document has no layers".into()
        } else {
            format!("no such layer; the document's layers are: {}", names.join(", "))
        }));
    }
    Ok(targets)
}

/// The property changes the arguments ask for: `name`, `visible`, `locked`, `print`, `export`.
fn layer_edit(a: &Args) -> Result<LayerEdit> {
    Ok(LayerEdit {
        name: a.opt_str("name")?.map(str::to_string),
        visible: a.opt_bool("visible")?,
        locked: a.opt_bool("locked")?,
        print: output_state(a, "print")?,
        export: output_state(a, "export")?,
    })
}

fn output_state(a: &Args, key: &str) -> Result<Option<LayerOutputState>> {
    Ok(match a.opt_str(key)? {
        None => None,
        Some("when_visible") => Some(LayerOutputState::WhenVisible),
        Some("always") => Some(LayerOutputState::Always),
        Some("never") => Some(LayerOutputState::Never),
        Some(other) => return Err(ToolError::InvalidArgs(format!("{key} must be when_visible, always or never, not {other}"))),
    })
}

fn output_name(state: LayerOutputState) -> &'static str {
    match state {
        LayerOutputState::WhenVisible => "when_visible",
        LayerOutputState::Always => "always",
        LayerOutputState::Never => "never",
    }
}

fn props_json(p: &LayerProperties) -> Value {
    json!({ "name": p.name, "visible": p.visible, "locked": p.locked, "print": output_name(p.print), "export": output_name(p.export) })
}
