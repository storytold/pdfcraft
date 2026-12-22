//! The data model (`datasets` packet, XFA 3.3 part 1, "Data Binding"): reading the values a
//! form was saved with, and writing the values of its fields back, so Adobe's viewers (which
//! lay the form out from the XFA packets) show what was filled in here.
//!
//! Binding is the default "normal" one: a field's data node is named after the field and nested
//! under nodes named after its named ancestor subforms, repeated instances as repeated sibling
//! elements. Areas are named in SOM expressions but are not data scopes, so their contents bind
//! under the area's parent ([`data_path`]). Explicit `bind ref` expressions are not followed.
//! A field the names leave unbound may bind to a same-named attribute of a data value beside
//! its data node (XFA 3.3 p. 202, "Match Attributes"), unless the root subform binds in
//! `matchTemplate` mode, where every field has a node of its own (p. 185).

use std::collections::HashMap;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream};

use crate::XfaError;
use crate::model::{Field, Node, SomIndices, Template, Ui};
use crate::packets::{Encoding, encode};

mod build;
mod dates;
mod import;
mod merge;
mod passwords;
mod path;
mod times;
mod values;
mod write;

use build::MAX_INDEX;
pub use build::build_data;
#[cfg(test)]
pub(crate) use dates::iso_to_data;
pub(crate) use dates::{data_date_letters, data_to_iso, date_letters, date_tokens};
pub use dates::{iso_to_pattern, pattern_to_iso};
#[cfg(test)]
pub(crate) use import::MAX_IMPORT_BYTES;
pub use import::{DataImport, ImportNode, export_data, import_data, parse_data_file, write_data_image};
pub use passwords::{clear_password_values, has_password_values};
pub use path::{data_path, parse_datasets, som_to_path};
pub(crate) use path::{fields_with_ids, fields_with_som, template_field, template_object};
pub(crate) use times::{canonical_to_pattern, is_time_field, pattern_to_canonical, time_letters, time_pattern, time_pattern_is_ambiguous};
pub use values::{FieldData, FieldDatum, is_on, name_text, radio_dataset_value, radio_state_for_item, read_values, read_values_with};
#[cfg(test)]
pub(crate) use write::ENSURED;
pub use write::{
    DatasetsWrite, add_data_instances, remove_data_instance, write_data_ops, write_data_ops_with, write_data_ops_with_options, write_data_value,
    write_datasets, write_datasets_reusing, write_datasets_with,
};

const XFA_DATA_NS: &str = "http://www.xfa.org/schema/xfa-data/1.0/";
/// Most data nodes read.
const MAX_NODES: u32 = 1_000_000;
const MAX_DEPTH: usize = 64;

/// One element of the data document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataNode {
    pub name: String,
    pub text: String,
    pub children: Vec<DataNode>,
    /// Whether the element is a data group even with no children: marked
    /// `xfa:dataNode="dataGroup"` (XFA 3.3 p. 150), or a multi-select list's group emptied of its
    /// picks here, which the packet writer marks so.
    pub group: bool,
    /// The element's non-namespaced attributes, in document order. Those of a data value (no
    /// element children, not a group) are values a field can bind to (XFA 3.3 p. 202); a group's
    /// bind only once it becomes a value (its last child removed), as binding ignores a group's
    /// (p. 181). Empty when the template binds in `matchTemplate` mode.
    pub attributes: Vec<(String, String)>,
}

/// A path into the data: `(name, index among same-named siblings)` per level.
pub type DataPath = Vec<(String, usize)>;

impl DataNode {
    /// The node at `path` below this one.
    pub fn get(&self, path: &[(String, usize)]) -> Option<&DataNode> {
        let mut node = self;
        for (name, idx) in path {
            node = node.children.iter().filter(|c| &c.name == name).nth(*idx)?;
        }
        Some(node)
    }

    /// Every path to a node whose names, from here, are `names`: each instance of each step (a
    /// repeating subform's rows), at most `cap` of them, in document order.
    pub fn paths_named(&self, names: &[String], cap: usize) -> Vec<DataPath> {
        fn walk(n: &DataNode, names: &[String], path: &mut DataPath, out: &mut Vec<DataPath>, cap: usize) {
            let Some((first, rest)) = names.split_first() else {
                if out.len() < cap {
                    out.push(path.clone());
                }
                return;
            };
            for (i, c) in n.children.iter().filter(|c| &c.name == first).enumerate() {
                if out.len() >= cap {
                    return;
                }
                path.push((first.clone(), i));
                walk(c, rest, path, out, cap);
                path.pop();
            }
        }
        let mut out = Vec::new();
        // The depth is the length of `names`, a template's own path.
        walk(self, names, &mut DataPath::new(), &mut out, cap);
        out
    }

    /// How many children of the node at `parent` are named `name`.
    pub fn count(&self, parent: &[(String, usize)], name: &str) -> usize {
        self.get(parent).map_or(0, |n| n.children.iter().filter(|c| c.name == name).count())
    }

    /// The text at `path`: the node's, or the attribute the field there binds to.
    pub fn text_at(&self, path: &[(String, usize)]) -> Option<&str> {
        match self.get(path) {
            Some(n) => Some(n.text.as_str()),
            None => self.attribute_at(path),
        }
    }

    /// The attribute a field at `path` binds to when no element there has its name: the
    /// `index`-th attribute named so among the data values beside it (XFA 3.3 p. 202).
    pub fn attribute_at(&self, path: &[(String, usize)]) -> Option<&str> {
        let ((name, index), parent) = path.split_last()?;
        let parent = self.get(parent)?;
        if parent.children.iter().any(|c| &c.name == name) {
            return None;
        }
        parent.children.iter().filter(|c| c.is_value()).flat_map(|c| &c.attributes).filter(|(k, _)| k == name).nth(*index).map(|(_, v)| v.as_str())
    }

    /// Whether this is a data value: no element children and not a group.
    fn is_value(&self) -> bool {
        self.children.is_empty() && !self.group
    }

    /// [`Self::attribute_at`], to change.
    fn attribute_at_mut(&mut self, path: &[(String, usize)]) -> Option<&mut String> {
        let ((name, index), parent) = path.split_last()?;
        let parent = self.get_mut(parent)?;
        if parent.children.iter().any(|c| &c.name == name) {
            return None;
        }
        parent.children.iter_mut().filter(|c| c.is_value()).flat_map(|c| &mut c.attributes).filter(|(k, _)| k == name).nth(*index).map(|(_, v)| v)
    }

    fn get_mut(&mut self, path: &[(String, usize)]) -> Option<&mut DataNode> {
        let mut node = self;
        for (name, idx) in path {
            node = node.children.iter_mut().filter(|c| &c.name == name).nth(*idx)?;
        }
        Some(node)
    }

    /// The value at `path`: its text, or, for a container whose children are all `value`
    /// elements (one way a multi-select list's picks are stored), those on separate lines.
    pub fn value_at(&self, path: &[(String, usize)]) -> Option<String> {
        let Some(n) = self.get(path) else { return self.attribute_at(path).map(str::to_string) };
        if !n.holds_picks() {
            return Some(n.text.clone());
        }
        Some(picks_of(n.children.iter().map(|c| c.text.as_str())).collect::<Vec<_>>().join("\n"))
    }

    /// Whether this node holds a multi-select list's picks: children, all `value` elements.
    pub(crate) fn holds_picks(&self) -> bool {
        !self.children.is_empty() && self.children.iter().all(|c| c.name == "value")
    }
}

/// Most picks a multi-select value is read or written with.
pub(crate) const MAX_PICKS: usize = 1000;

/// The picks among `texts` (`value` elements, or the lines of a value): non-empty, trimmed, at
/// most [`MAX_PICKS`].
pub(crate) fn picks_of<'a>(texts: impl Iterator<Item = &'a str>) -> impl Iterator<Item = &'a str> {
    texts.map(str::trim).filter(|t| !t.is_empty()).take(MAX_PICKS)
}

/// One change to the data, for [`write_data_ops`].
#[derive(Clone, Debug, PartialEq)]
pub enum DataOp {
    /// Put `text` at the node `path`, adding the node (and the ones above it) as needed.
    Value { path: DataPath, text: String },
    /// Make sure the node at `parent` has at least `count` children named `name` (a script
    /// added rows: the layout repeats the subform once per data instance).
    Instances { parent: DataPath, name: String, count: usize },
    /// Take the node at `path` out (a script removed a row).
    Remove(DataPath),
}

/// What a write does with the attributes of a data value it gives element children. As a data
/// group the value no longer binds its attributes (XFA 3.3 p. 181), while p. 202 has fields bind
/// the attributes of data values; neither says how a writer keeps a value bound such an
/// attribute held, so this is a choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum GroupedAttributes {
    /// Each attribute is moved to an element of its name beside the value (with every
    /// same-named attribute there), so a field bound to it reads the same value after saving.
    #[default]
    Promote,
    /// The attributes stay as they are, and no field binds them once the value is a group.
    ///
    /// This is the one exception to a form showing the same values before saving and after
    /// reopening, and no ordinary edit uses it (every edit path takes [`Self::Promote`]). A
    /// batch that sets an attribute after giving its value children differs:
    /// [`DataNode::apply_with`] adds an element for it, which a field reads, while the packet
    /// keeps it in the attribute, which no field reads after reopening.
    Keep,
}

/// How [`write_data_ops_with_options`] and [`DataNode::apply_with`] write the data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DataWriteOptions {
    /// See [`GroupedAttributes`].
    pub grouped_attributes: GroupedAttributes,
}

impl DataWriteOptions {
    /// The defaults.
    #[must_use]
    pub const fn new() -> Self {
        Self { grouped_attributes: GroupedAttributes::Promote }
    }

    /// With `grouped_attributes` (see [`GroupedAttributes`]).
    #[must_use]
    pub const fn with_grouped_attributes(mut self, grouped_attributes: GroupedAttributes) -> Self {
        self.grouped_attributes = grouped_attributes;
        self
    }
}

impl DataNode {
    /// Before the last step of `path` adds an element where none of its name is: every
    /// attribute so named on the data values beside it, as an element of that value, in order,
    /// since the element hides them (XFA 3.3 p. 202). Each attribute moved is removed, as in
    /// the packet, so no stale copy binds again once the element goes.
    fn promote_hidden(&mut self, path: &[(String, usize)], budget: &mut usize) {
        let Some(((name, _), parent)) = path.split_last() else { return };
        let Some(parent) = self.get_mut(parent) else { return };
        if parent.children.iter().any(|c| &c.name == name) {
            return;
        }
        let mut moved = Vec::new();
        for child in parent.children.iter_mut().filter(|c| c.is_value()) {
            while let Some(at) = child.attributes.iter().position(|(k, _)| k == name) {
                if name.len() > *budget {
                    break;
                }
                *budget -= name.len();
                moved.push(child.attributes.remove(at).1);
            }
        }
        parent.children.extend(moved.into_iter().map(|text| DataNode { name: name.clone(), text, ..Default::default() }));
    }

    /// Before `path` adds children to a data value carrying attributes: each of them promoted
    /// beside it ([`GroupedAttributes::Promote`]), as [`Self::promote_hidden`] does.
    fn promote_grouped(&mut self, path: &[(String, usize)], budget: &mut usize) {
        // The deepest node of `path` that exists, and how many steps down it is.
        let mut depth = 0;
        let mut node: &DataNode = self;
        for (name, idx) in path {
            match node.children.iter().filter(|c| &c.name == name).nth(*idx) {
                Some(next) => {
                    node = next;
                    depth += 1;
                }
                None => break,
            }
        }
        if depth == 0 || depth >= path.len() || !node.is_value() {
            return;
        }
        let names: Vec<String> = node.attributes.iter().map(|(k, _)| k.clone()).collect();
        let Some(parent) = depth.checked_sub(1).and_then(|d| path.get(..d)) else { return };
        for name in names {
            let mut at = parent.to_vec();
            at.push((name, 0));
            self.promote_hidden(&at, budget);
        }
    }

    /// The node at `path`, made (with empty siblings before it) where missing; `None` past
    /// the index cap.
    fn ensure(&mut self, path: &[(String, usize)], budget: &mut usize) -> Option<&mut DataNode> {
        let mut node = self;
        for (name, idx) in path {
            if *idx >= MAX_INDEX {
                return None;
            }
            let have = node.children.iter().filter(|c| &c.name == name).count();
            // Every skipped sibling owns a copy of the name: bounded as `Build::at` bounds a write.
            // The budget is the whole path's, not each level's: a deep path that is affordable at
            // every level taken alone would otherwise allocate its way past the bound.
            let need = (*idx + 1).saturating_sub(have).saturating_mul(name.len());
            if need > *budget {
                return None;
            }
            *budget -= need;
            for _ in have..=*idx {
                node.children.push(DataNode { name: name.clone(), ..Default::default() });
            }
            node = node.children.iter_mut().filter(|c| &c.name == name).nth(*idx)?;
        }
        Some(node)
    }

    /// Apply `op` to this tree (the root is the `xfa:data` element), as [`write_data_ops`]
    /// will to the packet, so scripts that run before it is written see the change.
    pub fn apply(&mut self, op: &DataOp) {
        self.apply_with(op, DataWriteOptions::new());
    }

    /// [`Self::apply`] as [`write_data_ops_with_options`] writes the packet with `opts`, for a
    /// template that binds in the default mode.
    pub fn apply_with(&mut self, op: &DataOp, opts: DataWriteOptions) {
        self.apply_in(op, opts, false);
    }

    /// [`Self::apply_with`] for `tpl`, as [`write_data_ops_with_options`] writes the packet for
    /// it: in `matchTemplate` mode (XFA 3.3 p. 185) every value has a node of its own, even an
    /// empty one.
    pub fn apply_for(&mut self, op: &DataOp, tpl: &Template, opts: DataWriteOptions) {
        self.apply_in(op, opts, tpl.match_template);
    }

    /// `own_node`: as the packet writer does in `matchTemplate` mode, a value is never written
    /// to an attribute, no attribute is promoted, and an empty value at a missing node adds it.
    fn apply_in(&mut self, op: &DataOp, opts: DataWriteOptions, own_node: bool) {
        // One budget for the op's whole path, as `Build::at` bounds a write.
        let mut budget = build::MAX_NEW_NAME_BYTES;
        let grouped = opts.grouped_attributes == GroupedAttributes::Promote;
        match op {
            DataOp::Value { path, text } => {
                // In `matchTemplate` mode a value is never an attribute, as in the packet.
                if !own_node && let Some(v) = self.attribute_at_mut(path) {
                    v.clone_from(text);
                    return;
                }
                // An empty value adds no node unless each value has its own, as in the packet.
                if text.is_empty() && !own_node && self.get(path).is_none() {
                    return;
                }
                // The packet writer promotes no attribute in `matchTemplate` mode.
                if !own_node {
                    if grouped {
                        self.promote_grouped(path, &mut budget);
                    }
                    self.promote_hidden(path, &mut budget);
                }
                if let Some(n) = self.ensure(path, &mut budget) {
                    // A multi-select list's picks, one `value` each (see `value_at`), told apart
                    // as the packet writer does: `value` leaves only, or a group holding none.
                    let picks = if n.children.is_empty() { n.group } else { n.children.iter().all(|c| c.name == "value" && c.children.is_empty()) };
                    if picks {
                        n.children = text
                            .split('\n')
                            .filter(|v| !v.is_empty())
                            .map(|v| DataNode { name: "value".into(), text: v.to_string(), ..Default::default() })
                            .collect();
                        // Emptied, it is still a group, and takes picks again.
                        n.group = true;
                    } else if n.children.is_empty() {
                        n.text = text.clone();
                    }
                }
            }
            DataOp::Instances { parent, name, count } => {
                if let Some(&last) = count.checked_sub(1).as_ref() {
                    let mut path = parent.clone();
                    path.push((name.clone(), last.min(MAX_INDEX.saturating_sub(1))));
                    if !own_node {
                        if grouped {
                            self.promote_grouped(&path, &mut budget);
                        }
                        self.promote_hidden(&path, &mut budget);
                    }
                    let _ = self.ensure(&path, &mut budget);
                }
            }
            DataOp::Remove(path) => {
                let Some(((name, idx), parent)) = path.split_last() else { return };
                let mut node = self;
                for (n, i) in parent {
                    let Some(next) = node.children.iter_mut().filter(|c| &c.name == n).nth(*i) else { return };
                    node = next;
                }
                if let Some(at) = node.children.iter().enumerate().filter(|(_, c)| &c.name == name).nth(*idx).map(|(at, _)| at) {
                    node.children.remove(at);
                }
            }
        }
    }
}
