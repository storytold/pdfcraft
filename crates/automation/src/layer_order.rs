//! Arranging the Layers panel as tools: folders, and moving a layer or folder. Rows are numbered
//! from 1 as `doc_info` lists `layer_order`.

use pdfcraft_engine::{Edit, LayerDest};
use serde_json::Value;

use crate::{Args, Automation, Result, ToolError};

impl Automation {
    /// Add, rename or remove a folder of the Layers panel.
    pub(crate) fn layer_folder(&mut self, a: &Args) -> Result<Value> {
        let edit = match a.str("action")? {
            "add" => Edit::AddLayerFolder { label: a.str("label")?.to_string(), dest: destination(a)? },
            "rename" => Edit::RenameLayerFolder { row: row(a, "row")?, label: a.str("label")?.to_string() },
            "remove" => Edit::RemoveLayerFolder { row: row(a, "row")? },
            other => return Err(ToolError::InvalidArgs(format!("action must be add, rename or remove, not {other}"))),
        };
        self.apply(a, edit)
    }

    /// Move a layer (with its sublayers) or a folder (with its entries).
    pub(crate) fn layer_move(&mut self, a: &Args) -> Result<Value> {
        self.apply(a, Edit::MoveLayerEntry { row: row(a, "row")?, dest: destination(a)? })
    }
}

/// The 0-based row an argument names by its 1-based position.
fn row(a: &Args, key: &str) -> Result<usize> {
    let n = a.int(key)?;
    usize::try_from(n).ok().filter(|n| *n >= 1).map(|n| n - 1).ok_or_else(|| Args::wrong(key, "a 1-based row of doc_info's layer_order"))
}

/// Where the entry goes: `before` a row, at the end `into` a folder, or (neither) the end of the list.
fn destination(a: &Args) -> Result<LayerDest> {
    match (a.get("before"), a.get("into")) {
        (None, None) => Ok(LayerDest::End),
        (Some(_), None) => Ok(LayerDest::Before(row(a, "before")?)),
        (None, Some(_)) => Ok(LayerDest::EndOf(row(a, "into")?)),
        (Some(_), Some(_)) => Err(ToolError::InvalidArgs("give before or into, not both".into())),
    }
}
