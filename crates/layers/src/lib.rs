//! Layer properties (optional content groups, ISO 32000-2 §8.11). Layer L4.
//!
//! Reads and changes what a layer's Properties dialog shows: its name, its default state
//! (shown or hidden when the file opens), whether it is locked, and when it prints and exports.
//! Also adds a new, empty layer. Viewing choices (the eye icon) are not here: they live in the
//! session and never change the file.
//!
//! Where each property lives:
//! - name: the group's `/Name` (§8.11.2.1);
//! - default state and lock: membership in the default configuration's `/ON`, `/OFF` and
//!   `/Locked` arrays, with `/BaseState` deciding which of `/ON` and `/OFF` speaks (§8.11.4.3);
//! - print and export: the group's `/Usage` `/Print /PrintState` and `/Export /ExportState`,
//!   which apply only to groups listed in a matching `/AS` usage application of the default
//!   configuration (§8.11.4.4), so both are written together.

/// What the consumers of an `/AS` usage application read, so the dialog reports what they apply:
/// the renderer's view auto state, and the print path's (`pdfcraft-engine`'s `layers.rs`).
pub(crate) struct Reads {
    /// Most applications read.
    applications: usize,
    /// Most `/Category` names read in each.
    categories: usize,
    /// Most `/OCGs` entries read in all the matching applications together.
    groups: usize,
    /// Whether a `/Category` that is one name rather than an array is read.
    single_category: bool,
}

const VIEW_READS: Reads = Reads { applications: 256, categories: 16, groups: 4096, single_category: false };
/// The most `/AS` applications a print reads; a usage application past it is never applied.
pub(crate) const MAX_PRINT_APPLICATIONS: usize = 1024;
pub(crate) const PRINT_READS: Reads = Reads { applications: MAX_PRINT_APPLICATIONS, categories: 16, groups: 65_536, single_category: true };
mod write;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

pub use write::{add_layer, set_properties};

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
    #[error("the document has too many usage applications to add another that print and export read")]
    TooManyApplications,
    #[error("the document's objects are damaged: {0}")]
    Damaged(String),
}

/// The properties of `layer`, which must be listed in the catalog's `/OCProperties /OCGs`.
pub fn properties(doc: &Document, layer: ObjRef) -> Result<LayerProperties, LayerError> {
    let group = require_layer(doc, layer)?;
    let name = match &*doc.resolve(group.get(b"Name").unwrap_or(&Object::Null)) {
        Object::String(s) => s.to_text(),
        _ => String::new(),
    };
    let config = default_config(doc);
    let listed = |key: &[u8]| config.as_ref().is_some_and(|d| lists(doc, d.get(key), layer));
    let base_off = config.as_ref().is_some_and(|d| doc.resolve(d.get(b"BaseState").unwrap_or(&Object::Null)).as_name() == Some(b"OFF"));
    let usage = doc.resolve(group.get(b"Usage").unwrap_or(&Object::Null));
    let usage = usage.as_dict();
    // `/OFF` outranks `/ON`; a layer in neither follows `/BaseState`.
    let by_lists = !listed(b"OFF") && (listed(b"ON") || !base_off);
    let visible = config.as_ref().and_then(|d| view_auto_state(doc, d, usage, layer)).unwrap_or(by_lists);
    let output = |event: &str, key: &[u8]| match config.as_ref() {
        Some(d) if applies(doc, d, event, layer, &PRINT_READS) => output_state(doc, usage, event.as_bytes(), key),
        _ => OutputState::WhenVisible,
    };
    Ok(LayerProperties { name, visible, locked: listed(b"Locked"), print: output("Print", b"PrintState"), export: output("Export", b"ExportState") })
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
    applies(doc, config, "View", layer, &VIEW_READS).then_some(state)
}

/// Whether a usage application in `/AS` with `/Event` `event` and `event` in its `/Category` lists
/// `layer` in `/OCGs`, within what `reads` allows.
fn applies(doc: &Document, config: &Dict, event: &str, layer: ObjRef, reads: &Reads) -> bool {
    let Some(applications) = config.get(b"AS").map(|a| doc.resolve(a)) else { return false };
    let Some(applications) = applications.as_array() else { return false };
    let mut groups_left = reads.groups;
    for application in applications.iter().take(reads.applications) {
        let application = doc.resolve(application);
        let Some(application) = application.as_dict() else { continue };
        if !has_category(doc, application, event, reads) {
            continue;
        }
        let Some(groups) = application.get(b"OCGs").map(|g| doc.resolve(g)) else { continue };
        for group in groups.as_array().into_iter().flatten() {
            let Some(left) = groups_left.checked_sub(1) else { return false };
            groups_left = left;
            if group.as_ref() == Some(layer) {
                return true;
            }
        }
    }
    false
}

/// Whether `application` is for `event` and names `event` among its categories.
pub(crate) fn has_category(doc: &Document, application: &Dict, event: &str, reads: &Reads) -> bool {
    let name = |o: &Object| doc.resolve(o).as_name().is_some_and(|n| n == event.as_bytes());
    if !name(application.get(b"Event").unwrap_or(&Object::Null)) {
        return false;
    }
    let categories = doc.resolve(application.get(b"Category").unwrap_or(&Object::Null));
    match &*categories {
        Object::Array(names) => names.iter().take(reads.categories).any(name),
        single @ Object::Name(_) => reads.single_category && name(single),
        _ => false,
    }
}

/// The catalog's `/OCProperties` dictionary, if the file has one.
fn oc_properties(doc: &Document) -> Option<Dict> {
    let catalog = doc.get(doc.root()?);
    let ocp = doc.resolve(catalog.as_dict()?.get(b"OCProperties")?);
    ocp.as_dict().cloned()
}

pub(crate) fn default_config(doc: &Document) -> Option<Dict> {
    let ocp = oc_properties(doc)?;
    let d = doc.resolve(ocp.get(b"D")?);
    d.as_dict().cloned()
}

/// Whether the array in `slot` (direct or referenced) holds a reference to `layer`.
pub(crate) fn lists(doc: &Document, slot: Option<&Object>, layer: ObjRef) -> bool {
    slot.is_some_and(|s| doc.resolve(s).as_array().is_some_and(|a| a.iter().any(|o| o.as_ref() == Some(layer))))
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
