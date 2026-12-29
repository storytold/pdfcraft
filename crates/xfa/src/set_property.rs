//! The initial merge's simple absolute data references for field captions and tooltips.

use std::sync::Arc;

use crate::data::DataNode;
use crate::model::{Common, Field, Node, Prop, PropertySource, Subform, Value};

const UNSUPPORTED: &str = "Some XFA setProperty directives use unsupported targets, connections, or references; their template values are kept";
const MISSING: &str = "Some XFA setProperty references could not be resolved to a data value; their template values are kept";
const LIMIT: &str = "Some XFA setProperty references exceed the merge work or text limits; their template values are kept";

/// One merge is bounded even when many fields refer to a wide data group or the same large text.
const MAX_LOOKUP_WORK: usize = 2_000_000;
const MAX_TOTAL_TEXT: usize = 16 << 20;

/// Copy supported field properties after parsing the template and its saved state, once per data
/// merge. Live layout and script snapshots then share the resolved template properties.
pub(crate) fn apply(root: &mut Subform, data: Option<&DataNode>, warnings: &mut Vec<String>) {
    Merge { data, warnings, work: MAX_LOOKUP_WORK, bytes: MAX_TOTAL_TEXT }.subform(root);
}

fn source(field: &Field, saved_caption: bool) -> Arc<PropertySource> {
    Arc::new(PropertySource { props: Arc::clone(&field.common.props), caption: field.caption.clone(), tooltip: field.tooltip.clone(), saved_caption })
}

pub(crate) fn restore_caption(field: &mut Field, text: &str) {
    let bound = field.common.props.elements.iter().any(|p| p.tag == "setProperty");
    if field.caption.is_some() || bound {
        field.caption.get_or_insert_with(Default::default).value = Value::Text(text.to_string());
    }
    if bound {
        if text.len() <= crate::parse::MAX_OBJECT_PROP_BYTES {
            set_text(&mut Arc::make_mut(&mut field.common.props).elements, &["caption", "value", "text"], text);
        }
        field.property_source = Some(source(field, true));
    }
}

struct Merge<'data, 'warnings> {
    data: Option<&'data DataNode>,
    warnings: &'warnings mut Vec<String>,
    work: usize,
    bytes: usize,
}

impl<'data> Merge<'data, '_> {
    fn warn(&mut self, warning: &str) {
        if !self.warnings.iter().any(|w| w == warning) {
            self.warnings.push(warning.to_string());
        }
    }

    fn other(&mut self, common: &Common) {
        if common.props.elements.iter().any(|p| p.tag == "setProperty") {
            self.warn(UNSUPPORTED);
        }
    }

    fn subform(&mut self, form: &mut Subform) {
        self.other(&form.common);
        self.nodes(&mut form.children);
        if let Some(pages) = &mut form.page_set {
            for page in &mut pages.areas {
                self.nodes(&mut page.items);
            }
        }
    }

    fn nodes(&mut self, nodes: &mut [Node]) {
        for node in nodes {
            match node {
                Node::Subform(form) => self.subform(form),
                Node::Area(area) => {
                    self.other(&area.common);
                    self.nodes(&mut area.children);
                }
                Node::Field(field) => self.field(field),
                Node::ExclGroup(group) => {
                    self.other(&group.common);
                    for field in &mut group.fields {
                        self.field(field);
                    }
                }
                Node::Draw(draw) => self.other(&draw.common),
            }
        }
    }

    fn field(&mut self, field: &mut Field) {
        // Each merge starts from the template, even if the new record is
        // missing a property that was present in the previous one.
        if let Some(original) = &field.property_source {
            if original.saved_caption
                && original.caption.as_ref().is_some_and(|c| matches!(&c.value, Value::Text(t) if t.len() > crate::parse::MAX_OBJECT_PROP_BYTES))
            {
                self.warn("A saved XFA caption exceeds the script property limit. Scripts may read the earlier caption.");
            }
            field.caption.clone_from(&original.caption);
            field.tooltip.clone_from(&original.tooltip);
            field.common.props = Arc::clone(&original.props);
        } else if field.common.props.elements.iter().any(|p| p.tag == "setProperty") {
            field.property_source = Some(source(field, false));
        } else {
            return;
        }
        let props = Arc::clone(&field.common.props);
        for directive in props.elements.iter().filter(|p| p.tag == "setProperty") {
            if let Err(warning) = self.bind(field, directive) {
                self.warn(warning);
            }
        }
    }

    fn bind(&mut self, field: &mut Field, directive: &Prop) -> Result<(), &'static str> {
        let attr = |name| directive.attrs.iter().find(|(key, _)| key == name).map(|(_, val)| val.as_str().trim());
        if attr("connection").is_some_and(|val| !val.is_empty()) {
            return Err(UNSUPPORTED);
        }
        let path: &[&str] = match attr("target") {
            Some("caption.value.#text" | "caption.value.text") if field.property_source.as_ref().is_some_and(|s| s.saved_caption) => return Ok(()),
            Some("caption.value.#text" | "caption.value.text") if plain_caption(field) => &["caption", "value", "text"],
            Some("assist.toolTip" | "assist.toolTip.value") => &["assist", "toolTip"],
            _ => return Err(UNSUPPORTED),
        };
        let value = self.lookup(attr("ref").ok_or(UNSUPPORTED)?)?;
        // Charge the raw leaf before scanning it. A padded or whitespace-only
        // tooltip must not make repeated references free.
        if value.len() > crate::parse::MAX_OBJECT_PROP_BYTES {
            return Err(LIMIT);
        }
        self.bytes = self.bytes.checked_sub(value.len().saturating_mul(2)).ok_or(LIMIT)?;
        let value = if path[0] == "assist" { value.trim() } else { value };
        if path[0] == "caption" {
            field.caption.get_or_insert_with(Default::default).value = Value::Text(value.to_string());
        } else {
            field.tooltip = (!value.is_empty()).then(|| value.to_string());
        }
        set_text(&mut Arc::make_mut(&mut field.common.props).elements, path, value);
        Ok(())
    }

    fn lookup(&mut self, reference: &str) -> Result<&'data str, &'static str> {
        let tail = reference.strip_prefix("$data.").ok_or(UNSUPPORTED)?;
        let mut node = self.data.ok_or(MISSING)?;
        for part in tail.split('.') {
            let (name, index) = segment(part).ok_or(UNSUPPORTED)?;
            self.work = self.work.checked_sub(node.children.len().saturating_add(1)).ok_or(LIMIT)?;
            node = node.children.iter().filter(|child| child.name == name).nth(index).ok_or(MISSING)?;
        }
        if node.group || !node.children.is_empty() {
            return Err(MISSING);
        }
        Ok(&node.text)
    }
}

/// Some non-text XFA content elements also parse as `Value::Text`. A `#text` target must
/// never replace a caption's other one-of content elements in the script property tree.
fn plain_caption(field: &Field) -> bool {
    field.caption.as_ref().is_none_or(|cap| matches!(&cap.value, Value::Text(_) | Value::Empty))
        && field.common.props.elements.iter().find(|p| p.tag == "caption").and_then(|p| p.children.iter().find(|v| v.tag == "value")).map_or_else(
            || field.caption.as_ref().is_none_or(|cap| matches!(cap.value, Value::Empty)),
            |v| {
                if v.children.is_empty() {
                    field.caption.as_ref().is_some_and(|cap| matches!(cap.value, Value::Empty))
                } else {
                    v.children.iter().all(|child| child.tag == "text")
                }
            },
        )
}

/// Simple local names, optionally followed by a nonnegative same-name sibling index. Reject
/// other SOM expressions so unsupported syntax cannot accidentally reference a different node.
fn segment(part: &str) -> Option<(&str, usize)> {
    let (name, index) = match part.split_once('[') {
        Some((name, suffix)) => {
            let digits = suffix.strip_suffix(']')?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (name, digits.parse().ok()?)
        }
        None => (part, 0),
    };
    if !name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-')) {
        return None;
    }
    Some((name, index))
}

fn set_text(properties: &mut Vec<Prop>, path: &[&str], text: &str) {
    let Some((tag, rest)) = path.split_first() else { return };
    let i = match properties.iter().position(|p| p.tag == *tag) {
        Some(i) => i,
        None => {
            properties.push(Prop { tag: (*tag).into(), ..Default::default() });
            properties.len() - 1
        }
    };
    let property = &mut properties[i];
    if rest.is_empty() {
        property.text = Some(Arc::from(text));
    } else {
        set_text(&mut property.children, rest, text);
    }
}
