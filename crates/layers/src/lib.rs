//! Layer properties, deleting and merging (optional content groups, ISO 32000-2 §8.11). Layer L4.
//!
//! Reads and changes what a layer's Properties dialog shows: its name, its default state
//! (shown or hidden when the file opens), whether it is locked, and when it prints and exports.
//! Also adds a new, empty layer, deletes a layer (keeping or removing what it drew) and merges layers
//! into one. Viewing choices (the eye icon) are not here: they live in the
//! session and never change the file.
//!
//! Where each property lives:
//! - name: the group's `/Name` (§8.11.2.1);
//! - default state and lock: membership in the default configuration's `/ON`, `/OFF` and
//!   `/Locked` arrays, with `/BaseState` deciding which of `/ON` and `/OFF` speaks (§8.11.4.3);
//! - print and export: the group's `/Usage` `/Print /PrintState` and `/Export /ExportState`,
//!   which apply only to groups listed in a matching `/AS` usage application of the default
//!   configuration (§8.11.4.4), so both are written together.

mod actions;
mod auto;
mod config;
mod delete;
mod merge;
mod order_forget;
mod outputs;
mod owners;
mod scan;
mod scrub;
mod slot;
mod write;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

pub use delete::{ContentPolicy, DeleteOutcome, delete_layer};
pub use merge::{MergeOutcome, merge_layers};
pub use write::{add_layer, set_properties, set_properties_all};

/// When a layer prints or exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputState {
    /// As it shows on screen: no usage entry for the event.
    WhenVisible,
    /// Always, even while hidden.
    Always,
    /// Never, even while shown.
    Never,
}

impl OutputState {
    /// The `/PrintState` or `/ExportState` value, `None` for [`Self::WhenVisible`].
    fn state_name(self) -> Option<&'static str> {
        match self {
            Self::WhenVisible => None,
            Self::Always => Some("ON"),
            Self::Never => Some("OFF"),
        }
    }
}

/// Changes to one layer; `None` leaves that property as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerEdit {
    pub name: Option<String>,
    /// Shown when the file opens (the default configuration's state).
    pub visible: Option<bool>,
    pub locked: Option<bool>,
    pub print: Option<OutputState>,
    pub export: Option<OutputState>,
}

impl LayerEdit {
    /// Whether the edit changes a print or export state, listing it or taking it out.
    fn sets_outputs(&self) -> bool {
        self.print.is_some() || self.export.is_some()
    }

    fn touches_config(&self) -> bool {
        self.visible.is_some() || self.locked.is_some() || self.print.is_some() || self.export.is_some()
    }
}

/// A layer's properties as the file states them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerProperties {
    pub name: String,
    /// Shown when the file opens, by the default configuration's `/BaseState`, `/ON` and `/OFF`.
    pub visible: bool,
    pub locked: bool,
    pub print: OutputState,
    pub export: OutputState,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LayerError {
    #[error("the document has no catalog")]
    NoCatalog,
    #[error("object {0} {1} is not one of the document's layers")]
    NotALayer(u32, u16),
    #[error("a layer's name can't be empty")]
    EmptyName,
    #[error("the document's usage applications are past what readers read, so the {0} state would not apply")]
    OutputBeyondReaders(&'static str),
    #[error("the edit would move another layer's view state past the usage applications readers read, which may change whether it shows")]
    ViewBeyondReaders,
    #[error(
        "object {0} {1} is a visibility rule that does more than stand for this layer (it names other layers, has an expression, or shows on a state other than on), so deleting the layer would change what it shows; delete or merge the rule's layers another way first"
    )]
    InMembership(u32, u16),
    #[error("annotation {0} {1} is a form field widget on the layer, which can't be removed with the layer's content")]
    HasWidget(u32, u16),
    #[error(
        "annotation {0} {1} has an appearance on the layer and another that is not, so removing the layer's content would remove or expose the other"
    )]
    MixedAppearances(u32, u16),
    #[error("what object {0} {1} draws on the layer can't be taken out: {2}")]
    ContentNotRewritable(u32, u16, &'static str),
    #[error("name at least one layer other than the one that stays")]
    NothingToMerge,
    #[error(
        "a visibility rule written inside a page's own dictionaries names the layer, and only rules kept as objects of their own can be rewritten"
    )]
    DirectRule,
    #[error("the document's objects are damaged: {0}")]
    Damaged(String),
}

/// The properties of `layer`, which must be listed in the catalog's `/OCProperties /OCGs`.
pub fn properties(doc: &Document, layer: ObjRef) -> Result<LayerProperties, LayerError> {
    let group = require_layer(doc, layer)?;
    // A group with no usable name is listed as "Layer", as the renderer's inspector lists it.
    let name = match &*doc.resolve(group.get(b"Name").unwrap_or(&Object::Null)) {
        Object::String(s) => s.to_text(),
        _ => "Layer".to_string(),
    };
    let config = default_config(doc);
    let listed = |key: &[u8]| config.as_ref().is_some_and(|d| lists(doc, d.get(key), layer));
    let base_off = config.as_ref().is_some_and(|d| doc.resolve(d.get(b"BaseState").unwrap_or(&Object::Null)).as_name() == Some(b"OFF"));
    let usage = doc.resolve(group.get(b"Usage").unwrap_or(&Object::Null));
    let usage = usage.as_dict();
    // `/OFF` is read before `/ON`, as the renderer reads them; `/BaseState` speaks only for a
    // layer in neither.
    let by_lists = if listed(b"OFF") { false } else { listed(b"ON") || !base_off };
    let visible = config.as_ref().and_then(|d| view_auto_state(doc, d, usage, layer)).unwrap_or(by_lists);
    let output = |event: &[u8], key: &[u8]| match &config {
        Some(d) if auto::applies(doc, d, event, event, layer, &auto::OUTPUT) => output_state(doc, usage, event, key),
        _ => OutputState::WhenVisible,
    };
    Ok(LayerProperties {
        name,
        visible,
        locked: listed(b"Locked"),
        print: print_state(doc, config.as_ref(), usage, layer),
        export: output(b"Export", b"ExportState"),
    })
}

/// The state the view auto state gives `layer` as the file opens, overriding `/BaseState`, `/ON`
/// and `/OFF` (§8.11.4.4): its `/Usage /View /ViewState`, when a usage application in `/AS` with
/// `/Event /View` and `/View` in its `/Category` lists it. Read as the renderer reads it, with the
/// same caps.
fn view_auto_state(doc: &Document, config: &Dict, usage: Option<&Dict>, layer: ObjRef) -> Option<bool> {
    let state = match output_state(doc, usage, b"View", b"ViewState") {
        OutputState::Always => true,
        OutputState::Never => false,
        OutputState::WhenVisible => return None,
    };
    auto::applies(doc, config, b"View", b"View", layer, &auto::VIEW).then_some(state)
}

/// The catalog's `/OCProperties` dictionary, if the file has one.
fn oc_properties(doc: &Document) -> Option<Dict> {
    let catalog = doc.get(doc.root()?);
    let ocp = doc.resolve(catalog.as_dict()?.get(b"OCProperties")?);
    ocp.as_dict().cloned()
}

fn default_config(doc: &Document) -> Option<Dict> {
    let ocp = oc_properties(doc)?;
    let d = doc.resolve(ocp.get(b"D")?);
    d.as_dict().cloned()
}

/// Whether the array in `slot` (direct or referenced) holds a reference to `layer`.
fn lists(doc: &Document, slot: Option<&Object>, layer: ObjRef) -> bool {
    slot.is_some_and(|s| doc.resolve(s).as_array().is_some_and(|a| a.iter().any(|o| o.as_ref() == Some(layer))))
}

/// When `layer` prints. Printing reads the Print, View and Export recommendations of a Print
/// application together, and one that says off hides the layer, so the setting reported is off when
/// any applied category says off, on when one says on and none off, and otherwise follows the layer.
fn print_state(doc: &Document, config: Option<&Dict>, usage: Option<&Dict>, layer: ObjRef) -> OutputState {
    let Some(config) = config else { return OutputState::WhenVisible };
    let states = [(&b"Print"[..], &b"PrintState"[..]), (b"View", b"ViewState"), (b"Export", b"ExportState")]
        .into_iter()
        .filter(|(category, _)| auto::applies(doc, config, b"Print", category, layer, &auto::OUTPUT))
        .map(|(category, key)| output_state(doc, usage, category, key))
        .collect::<Vec<_>>();
    if states.contains(&OutputState::Never) {
        OutputState::Never
    } else if states.contains(&OutputState::Always) {
        OutputState::Always
    } else {
        OutputState::WhenVisible
    }
}

fn output_state(doc: &Document, usage: Option<&Dict>, category: &[u8], key: &[u8]) -> OutputState {
    let Some(sub) = usage.and_then(|u| u.get(category)) else { return OutputState::WhenVisible };
    match doc.resolve(sub).as_dict().and_then(|s| s.get(key)).map(|v| doc.resolve(v)).as_deref().and_then(Object::as_name) {
        Some(b"ON") => OutputState::Always,
        Some(b"OFF") => OutputState::Never,
        _ => OutputState::WhenVisible,
    }
}

/// The group dictionary of `layer`, refused unless the catalog's `/OCProperties /OCGs` lists it.
fn require_layer(doc: &Document, layer: ObjRef) -> Result<Dict, LayerError> {
    let root = doc.root().ok_or(LayerError::NoCatalog)?;
    if doc.get(root).as_dict().is_none() {
        return Err(LayerError::NoCatalog);
    }
    let not_a_layer = LayerError::NotALayer(layer.num, layer.generation);
    let registered = oc_properties(doc).is_some_and(|ocp| lists(doc, ocp.get(b"OCGs"), layer));
    if !registered {
        return Err(not_a_layer);
    }
    doc.get(layer).as_dict().cloned().ok_or(not_a_layer)
}
