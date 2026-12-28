//! Layers (optional content groups) as a tool: the Layers panel's eye icon (#2986, app-agents.md rule 14).
//!
//! A per-document view setting, like hidden comments: `page_render` draws with it, and the file
//! itself never changes.

use serde_json::{Value, json};

use pdfcraft_engine::PageLayersError;

use crate::{Args, Automation, Result, ToolError};

impl Automation {
    /// Show or hide a layer, named by `layer`: its name as `doc_info` lists it, or its 1-based
    /// position in that list. A name picks every layer that has it, since CAD exporters often
    /// write one group per page or per drawing under the same name.
    pub(crate) fn layer_set(&mut self, a: &Args) -> Result<Value> {
        let doc = self.doc(a)?;
        let id = doc.id;
        let visible = a.opt_bool("visible")?.ok_or_else(|| ToolError::InvalidArgs("missing argument visible".into()))?;
        let layers = &doc.info.layers;
        let targets: Vec<usize> = match a.get("layer") {
            Some(Value::String(name)) => layers.iter().enumerate().filter(|(_, l)| l.name == *name).map(|(i, _)| i).collect(),
            Some(v) => match v.as_u64() {
                Some(n) if n >= 1 && usize::try_from(n - 1).is_ok_and(|i| i < layers.len()) => vec![(n - 1) as usize],
                Some(_) => Vec::new(),
                None => return Err(ToolError::InvalidArgs("layer must be a layer name or its 1-based position in doc_info's layers".into())),
            },
            None => return Err(ToolError::InvalidArgs("missing argument layer".into())),
        };
        if targets.is_empty() {
            let names: Vec<&str> = layers.iter().map(|l| l.name.as_str()).collect();
            return Err(ToolError::InvalidArgs(if names.is_empty() {
                "the document has no layers".into()
            } else {
                format!("no such layer; the document's layers are: {}", names.join(", "))
            }));
        }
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

    /// `doc_info`'s `layers_on_page` for `page` (1-based): the layers that page draws on, each as
    /// `layers` has it with its 1-based position there. When the page can't be read at all (a
    /// document that can't be edited), the list is empty and `complete` false, with the `reason`,
    /// so the rest of `doc_info` is still given.
    pub(crate) fn layers_on_page(&self, a: &Args, page: i64) -> Result<Value> {
        let doc = self.doc(a)?;
        let used = usize::try_from(page.saturating_sub(1)).map_err(|_| PageLayersError::PageOutOfRange { page: 0, pages: doc.info.pages.len() });
        let used = match used.and_then(|at| doc.layers_on_page(at)) {
            Ok(used) => used,
            Err(PageLayersError::PageOutOfRange { pages, .. }) => {
                return Err(ToolError::InvalidArgs(format!("page {page} is out of range: the document has {pages} pages")));
            }
            Err(e @ PageLayersError::Unreadable(_)) => {
                return Ok(json!({ "page": page, "layers": [], "complete": false, "reason": e.to_string() }));
            }
        };
        let layers: Vec<Value> = used
            .layers
            .iter()
            .filter_map(|&i| doc.info.layers.get(i).map(|l| json!({ "layer": i + 1, "name": l.name, "visible": l.visible, "initial": l.initial })))
            .collect();
        Ok(json!({ "page": page, "layers": layers, "complete": used.complete }))
    }
}
