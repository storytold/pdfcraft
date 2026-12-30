//! Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
//! Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//!
//! `attachment_copy`: copy (or cut) a document-level attachment from one open document into
//! another, the Attachments panel's Copy, Cut and Paste.
use crate::json::summary;
use crate::{Args, Automation, Result, ToolError, failed};
use pdfcraft_engine::{DocId, Document, Edit};
use serde_json::{Value, json};

use std::collections::HashSet;

/// The name-tree key of the one document attachment of `doc` that `key` (exactly) or `name` (its
/// displayed name, when only one bears it) picks out.
pub(crate) fn document_attachment_key(doc: &Document, key: Option<&str>, name: Option<&str>) -> Result<String> {
    if key.is_some() == name.is_some() {
        return Err(ToolError::InvalidArgs("provide exactly one of key or name".into()));
    }
    let keys: Vec<String> = doc
        .info
        .attachments
        .iter()
        .filter_map(|attachment| match &attachment.source {
            pdfcraft_render::AttachmentSource::Document { key: attachment_key }
                if key.is_some_and(|key| key == attachment_key) || name.is_some_and(|name| name == attachment.name) =>
            {
                Some(attachment_key.clone())
            }
            pdfcraft_render::AttachmentSource::Document { .. } | pdfcraft_render::AttachmentSource::Annotation { .. } => None,
        })
        .collect();
    match keys.as_slice() {
        [key] => Ok(key.clone()),
        [] if key.is_some() => Err(ToolError::InvalidArgs(format!("there is no document attachment with key {:?}", key.unwrap_or_default()))),
        [] => Err(ToolError::InvalidArgs(format!("there is no document attachment named {:?}; use a name from doc_info", name.unwrap_or_default()))),
        _ if key.is_some() => Err(ToolError::InvalidArgs(format!(
            "{} document attachments share the key {:?}, so one cannot be picked out",
            keys.len(),
            key.unwrap_or_default()
        ))),
        _ => Err(ToolError::InvalidArgs(format!(
            "more than one document attachment is named {:?}; provide its key from doc_info",
            name.unwrap_or_default()
        ))),
    }
}

impl Automation {
    pub(crate) fn attachment_copy(&mut self, a: &Args) -> Result<Value> {
        let from = u64::try_from(a.int("from")?).map_err(|_| ToolError::InvalidArgs("from must be positive".into()))?;
        let from = DocId(from);
        let cut = a.opt_bool("cut")?.unwrap_or(false);
        let target = self.doc(a)?.id;
        if cut && from == target {
            return Err(ToolError::InvalidArgs("cut moves an attachment to another document: from and doc must differ".into()));
        }
        let source = self.session.get(from).ok_or_else(|| ToolError::Failed(format!("no open document with id {} (see doc_list)", from.0)))?;
        let key = document_attachment_key(source, a.opt_str("key")?, a.opt_str("name")?)?;
        if cut && !source.allows_modification() {
            return Err(failed(pdfcraft_engine::EditError::NotPermitted("changes")));
        }
        let clip = match self.session.attachment_clip(from, &key) {
            Some(clip) => clip.map_err(failed)?,
            None => return Err(failed(format!("document {} can't be read for editing", from.0))),
        };
        let (size, associated, relationship) = (clip.bytes.len(), clip.associated, clip.relationship.clone());
        if cut && associated {
            return Err(ToolError::InvalidArgs(format!(
                "the file {key:?} is held as an associated file of document {} (its catalog's /AF lists it), which a cut would leave behind: copy it instead, or remove the association first",
                from.0
            )));
        }
        let keys = |auto: &Self| auto.session.attachment_keys(target).unwrap_or_default();
        let before: HashSet<String> = keys(self).into_iter().collect();
        let mut out = self.apply(a, Edit::PasteAttachment { clip })?;
        let new_key = keys(self).into_iter().find(|n| !before.contains(n)).unwrap_or_default();
        if cut {
            // The paste came first: a cut whose paste is refused removes nothing.
            self.session
                .apply(from, Edit::DeleteAttachment { key: key.clone() })
                .map_err(|e| failed(format!("the attachment was pasted as {new_key:?} but could not be removed from document {}: {e}", from.0)))?;
            out["source"] = self.session.get(from).map(summary).unwrap_or(Value::Null);
        }
        out["name"] = json!(new_key);
        out["from_key"] = json!(key);
        out["size"] = json!(size);
        out["cut"] = json!(cut);
        if associated {
            let how = relationship.map(|r| format!(" ({r})")).unwrap_or_default();
            let note = format!("the file's association with its document{how} was not carried: it is pasted as a plain attachment");
            match out.get_mut("warnings").and_then(Value::as_array_mut) {
                Some(list) => list.push(json!(note)),
                None => out["warnings"] = json!([note]),
            }
        }
        Ok(out)
    }
}
