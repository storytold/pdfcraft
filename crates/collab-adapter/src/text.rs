//! The `Texts` path for the two whole-string properties: a comment body and a form value.
//!
//! Increment 1 carried each as one whole string with a compare-and-set (`expect`), so the relay's
//! order decided a concurrent write and a stale edit was refused. The contract's `Texts` surface
//! replaces that: an edit is a sequence of per-character [`TextOp`]s, each travelling lock-free in
//! its own `Body::Crdt`, and the engine behind `Texts` merges them. Two clients editing one body
//! now converge whatever order the relay delivers their operations in, and a repeat of an
//! operation changes nothing.
//!
//! The app never looks inside `TextState`: it keeps the operations it published or applied and
//! lays them out by the same causal rule the engine uses. That mirror is what names the character
//! an edit deletes and the character a new one anchors after. [`inverse`] gives the operations
//! that put the property back, so per-user undo stays an ordinary submission.

use std::collections::{BTreeMap, HashSet};

use craft_live::{Body, ElementId, ReplicaId, TextId, TextOp};
use serde_json::{Map, Value, json};

use crate::apply::AdapterError;
use crate::change::PdfChange;

/// The lock-free kind a per-character text operation travels under.
pub const TEXT_KIND: &str = "pdf.text";

/// The whole-string property a text belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextTarget {
    /// A comment's `/NM`; a commenter may edit this one.
    Annotation(String),
    /// A form field's fully qualified name; only an editor may write it.
    Field(String),
}

impl TextTarget {
    /// The contract text id, the same one [`crate::schema::PdfSchema`] names for the whole string.
    pub fn text_id(&self) -> TextId {
        match self {
            Self::Annotation(name) => TextId::new(format!("text:annotation:{name}")),
            Self::Field(name) => TextId::new(format!("text:field:{name}")),
        }
    }

    /// Whether a commenter may edit this property (a comment, not a form field).
    pub fn is_annotation(&self) -> bool {
        matches!(self, Self::Annotation(_))
    }

    /// The resolved write that puts the engine's text back into the document replica.
    pub fn resolved(&self, text: String) -> PdfChange {
        match self {
            Self::Annotation(name) => PdfChange::SetAnnotationContents { name: name.clone(), text },
            Self::Field(name) => PdfChange::SetFieldValue { name: name.clone(), value: text },
        }
    }
}

/// One text operation together with the property it edits: a `Body::Crdt` payload on the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextBody {
    pub target: TextTarget,
    pub op: TextOp,
}

impl TextBody {
    /// The lock-free body the relay sequences and every replica applies.
    pub fn body(&self) -> Body {
        Body::Crdt { kind: TEXT_KIND.to_owned(), payload: encode(&self.target, &self.op) }
    }

    /// Read a body back, when it is a text body rather than a change body.
    pub fn from_body(body: &Body) -> Result<Option<Self>, AdapterError> {
        match body {
            Body::Crdt { kind, payload } if kind == TEXT_KIND => decode(payload).map(Some),
            _ => Ok(None),
        }
    }
}

/// Write one operation as its payload.
pub fn encode(target: &TextTarget, op: &TextOp) -> Vec<u8> {
    let body = json!({"target": target_value(target), "op": op_value(op)});
    body.to_string().into_bytes()
}

/// Read a payload back.
pub fn decode(payload: &[u8]) -> Result<TextBody, AdapterError> {
    let value: Value = serde_json::from_slice(payload).map_err(|error| AdapterError::Invalid(error.to_string()))?;
    let target = target_from(value.get("target").ok_or(AdapterError::Missing("target"))?)?;
    let op = op_from(value.get("op").ok_or(AdapterError::Missing("op"))?)?;
    Ok(TextBody { target, op })
}

fn target_value(target: &TextTarget) -> Value {
    let mut value = Map::new();
    match target {
        TextTarget::Annotation(name) => value.insert("annotation".to_owned(), json!(name)),
        TextTarget::Field(name) => value.insert("field".to_owned(), json!(name)),
    };
    Value::Object(value)
}

fn target_from(value: &Value) -> Result<TextTarget, AdapterError> {
    match (value.get("annotation").and_then(Value::as_str), value.get("field").and_then(Value::as_str)) {
        (Some(name), None) => Ok(TextTarget::Annotation(name.to_owned())),
        (None, Some(name)) => Ok(TextTarget::Field(name.to_owned())),
        _ => Err(AdapterError::Invalid("a text target names exactly one of `annotation` or `field`".to_owned())),
    }
}

fn op_value(op: &TextOp) -> Value {
    match op {
        TextOp::Insert { id, after, text } => {
            json!({"insert": {"id": id_value(*id), "after": after.map(id_value), "text": text.to_string()}})
        }
        TextOp::Delete { id } => json!({"delete": {"id": id_value(*id)}}),
    }
}

fn op_from(value: &Value) -> Result<TextOp, AdapterError> {
    if let Some(insert) = value.get("insert") {
        let id = id_from(insert.get("id").ok_or(AdapterError::Missing("id"))?)?;
        let after = insert.get("after").filter(|after| !after.is_null()).map(id_from).transpose()?;
        let text = insert
            .get("text")
            .and_then(Value::as_str)
            .and_then(|text| text.chars().next())
            .filter(|_| insert.get("text").and_then(Value::as_str).is_some_and(|text| text.chars().count() == 1))
            .ok_or(AdapterError::Type("text"))?;
        return Ok(TextOp::Insert { id, after, text });
    }
    if let Some(delete) = value.get("delete") {
        return Ok(TextOp::Delete { id: id_from(delete.get("id").ok_or(AdapterError::Missing("id"))?)? });
    }
    Err(AdapterError::Invalid("a text operation is an `insert` or a `delete`".to_owned()))
}

fn id_value(id: ElementId) -> Value {
    json!([id.replica.0, id.counter])
}

fn id_from(value: &Value) -> Result<ElementId, AdapterError> {
    let entries = value.as_array().ok_or(AdapterError::Type("id"))?;
    if entries.len() != 2 {
        return Err(AdapterError::Invalid("an element id is `[replica, counter]`".to_owned()));
    }
    let replica = entries[0].as_u64().ok_or(AdapterError::Type("replica"))?;
    let counter = entries[1].as_u64().ok_or(AdapterError::Type("counter"))?;
    Ok(ElementId { replica: ReplicaId(replica), counter })
}

/// The characters of a text in reading order with their element ids.
///
/// This is the client-side mirror of the engine's tree: the app never looks inside `TextState`, it
/// keeps the operations it authored or applied and lays them out by the same causal rule —
/// children ordered by identifier, deletions as tombstones, a parent it has not seen yet waiting.
pub fn layout(ops: &[TextOp]) -> Vec<(ElementId, char)> {
    let mut inserts: BTreeMap<ElementId, (Option<ElementId>, char)> = BTreeMap::new();
    let mut deleted: HashSet<ElementId> = HashSet::new();
    for op in ops {
        match *op {
            TextOp::Insert { id, after, text } => {
                if after != Some(id) {
                    inserts.entry(id).or_insert((after, text));
                }
            }
            TextOp::Delete { id } => {
                deleted.insert(id);
            }
        }
    }
    let mut children: BTreeMap<Option<ElementId>, Vec<ElementId>> = BTreeMap::new();
    for (id, (after, _)) in &inserts {
        children.entry(*after).or_default().push(*id);
    }
    for ids in children.values_mut() {
        ids.sort_unstable();
    }
    let mut out = Vec::new();
    walk(None, &children, &inserts, &deleted, &mut HashSet::new(), &mut out);
    out
}

fn walk(
    parent: Option<ElementId>,
    children: &BTreeMap<Option<ElementId>, Vec<ElementId>>,
    inserts: &BTreeMap<ElementId, (Option<ElementId>, char)>,
    deleted: &HashSet<ElementId>,
    seen: &mut HashSet<ElementId>,
    out: &mut Vec<(ElementId, char)>,
) {
    let Some(ids) = children.get(&parent).cloned() else {
        return;
    };
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        if let Some((_, text)) = inserts.get(&id)
            && !deleted.contains(&id)
        {
            out.push((id, *text));
        }
        walk(Some(id), children, inserts, deleted, seen, out);
    }
}

/// The text the operations read as, through the same layout.
pub fn value(ops: &[TextOp]) -> String {
    layout(ops).into_iter().map(|(_, text)| text).collect()
}

/// The operations that write `value` into an empty text: every character a child of the root, so
/// the identifier order is the reading order and a later insert after a character lands right
/// after it, not after the rest of the text.
pub fn seed(value: &str, replica: ReplicaId, next: u64) -> (Vec<TextOp>, u64) {
    flat(value, replica, next)
}

fn flat(value: &str, replica: ReplicaId, next: u64) -> (Vec<TextOp>, u64) {
    let mut ops = Vec::with_capacity(value.chars().count());
    let mut counter = next;
    for text in value.chars() {
        ops.push(TextOp::Insert { id: ElementId { replica, counter }, after: None, text });
        counter += 1;
    }
    (ops, counter)
}

/// The operations that turn the text laid out as `current` into `to`.
///
/// The longest common prefix and suffix stay; the characters between them are deleted by their id
/// and the new ones inserted after the last character that stays, so the result is the same in any
/// delivery order and a repeated operation changes nothing.
///
/// The reference engine orders a character's children by identifier, so text inserted after a
/// character that already has a child falls after that child's subtree: it appends. A replacement
/// that starts at the head has no character to anchor on, so it is expressed as a full rewrite of
/// the characters this session knows — every one deleted, the new value written from the root —
/// which reads correctly for one editor and still converges with a concurrent one.
pub fn diff(current: &[(ElementId, char)], to: &str, replica: ReplicaId, next: u64) -> (Vec<TextOp>, u64) {
    let old: Vec<char> = current.iter().map(|(_, text)| *text).collect();
    let new: Vec<char> = to.chars().collect();
    let prefix = old.iter().zip(&new).take_while(|(left, right)| left == right).count();
    if prefix == 0 && !old.is_empty() && !new.is_empty() && old != new {
        let mut ops: Vec<TextOp> = current.iter().map(|(id, _)| TextOp::Delete { id: *id }).collect();
        let (mut inserted, counter) = flat(to, replica, next);
        ops.append(&mut inserted);
        return (ops, counter);
    }
    let bounded = old.len().min(new.len()).saturating_sub(prefix);
    let suffix = old.iter().rev().zip(new.iter().rev()).take(bounded).take_while(|(left, right)| left == right).count();
    let mut ops = Vec::new();
    for (id, _) in &current[prefix..current.len() - suffix] {
        ops.push(TextOp::Delete { id: *id });
    }
    let mut after = prefix.checked_sub(1).map(|at| current[at].0);
    let mut counter = next;
    for text in &new[prefix..new.len() - suffix] {
        let id = ElementId { replica, counter };
        counter += 1;
        ops.push(TextOp::Insert { id, after, text: *text });
        after = Some(id);
    }
    (ops, counter)
}

/// The operations that put the text back the way `before` had it, applied on top of `after`.
///
/// An edit's own insertions are deleted; the characters it removed are inserted again under fresh
/// identifiers, each anchored after the nearest character that stayed. Like any submission, the
/// inverse is a new edit, so a concurrent change between an edit and its undo is never overwritten.
pub fn inverse(before: &[(ElementId, char)], after: &[(ElementId, char)], replica: ReplicaId, next: u64) -> (Vec<TextOp>, u64) {
    let old: HashSet<ElementId> = before.iter().map(|(id, _)| *id).collect();
    let new: HashSet<ElementId> = after.iter().map(|(id, _)| *id).collect();
    let mut ops = Vec::new();
    for (id, _) in after {
        if !old.contains(id) {
            ops.push(TextOp::Delete { id: *id });
        }
    }
    let mut counter = next;
    let mut anchor = None;
    for (id, text) in before {
        if new.contains(id) {
            anchor = Some(*id);
        } else {
            let fresh = ElementId { replica, counter };
            counter += 1;
            ops.push(TextOp::Insert { id: fresh, after: anchor, text: *text });
            anchor = Some(fresh);
        }
    }
    (ops, counter)
}
