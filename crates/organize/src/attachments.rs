//! Document-level file attachments (Acrobat: Edit ▸ Attach file; the Attachments panel): the
//! `/Names /EmbeddedFiles` name tree of file specifications, each with its embedded stream.
//!
//! A FileAttachment annotation (a paper clip on a page) is a comment and lives in the annot
//! crate; this is the document level only.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream};

pub use pdfcraft_model::mime_for_name;

use crate::OrganizeError;
use crate::import::{name_tree_entries, set_attachments_exact};

/// The keys of the document-level attachments, in name-tree order.
pub fn attachment_keys(doc: &Document) -> Vec<String> {
    entries(doc).into_iter().map(|(k, _)| PdfString::literal(k).to_text()).collect()
}

/// Attach `bytes` to the document under `name` (a file name; any folder part is dropped). The
/// name tree's key is the name, made unique with " (2)", " (3)"… when it is already taken, and
/// is returned so the caller can find the attachment again. `date` is a PDF date string for the
/// embedded file's `/ModDate`; `mime` its `/Subtype` when known.
pub fn add_attachment(
    doc: &mut Document,
    name: &str,
    bytes: &[u8],
    description: Option<&str>,
    mime: Option<&str>,
    date: Option<&str>,
) -> Result<String, OrganizeError> {
    let name = file_name(name);
    if name.is_empty() {
        return Err(OrganizeError::Invalid("the attachment needs a file name".into()));
    }
    let mut all = entries(doc);
    let taken: Vec<String> = all.iter().map(|(k, _)| PdfString::literal(k.clone()).to_text()).collect();
    let mut key = name.clone();
    let mut n = 2;
    while taken.contains(&key) {
        // The Attachments panel offers Open only when the displayed name ends in .pdf.
        key = match name.rsplit_once('.') {
            Some((stem, ext)) if ext.eq_ignore_ascii_case("pdf") => {
                let space = if stem.is_empty() { "" } else { " " };
                format!("{stem}{space}({n}).{ext}")
            }
            _ => format!("{name} ({n})"),
        };
        n += 1;
    }

    let mut params = Dict::new();
    params.set(b"Size".to_vec(), Object::Int(bytes.len() as i64));
    if let Some(d) = date {
        params.set(b"ModDate".to_vec(), Object::String(PdfString::literal(d.as_bytes().to_vec())));
    }
    let mut ef = Dict::new();
    ef.set(b"Type".to_vec(), Object::name("EmbeddedFile"));
    if let Some(m) = mime.map(str::trim).filter(|m| !m.is_empty()) {
        ef.set(b"Subtype".to_vec(), Object::Name(m.as_bytes().to_vec()));
    }
    ef.set(b"Params".to_vec(), Object::Dict(params));
    let stream = doc.add(Object::Stream(Stream::flate(ef, bytes)));

    let mut spec = Dict::new();
    spec.set(b"Type".to_vec(), Object::name("Filespec"));
    spec.set(b"F".to_vec(), Object::String(PdfString::text(&key)));
    spec.set(b"UF".to_vec(), Object::String(PdfString::text(&key)));
    if let Some(d) = description.map(str::trim).filter(|d| !d.is_empty()) {
        spec.set(b"Desc".to_vec(), Object::String(PdfString::text(d)));
    }
    let mut files = Dict::new();
    files.set(b"F".to_vec(), Object::Ref(stream));
    files.set(b"UF".to_vec(), Object::Ref(stream));
    spec.set(b"EF".to_vec(), Object::Dict(files));
    let spec = doc.add(spec);

    all.push((PdfString::text(&key).bytes, Object::Ref(spec)));
    set_attachments_exact(doc, all)?;
    Ok(key)
}

/// Remove the document-level attachment whose decoded name-tree key is `key`. Refuses when more
/// than one entry decodes to `key` (use [`delete_attachment_bytes`] to pick one by raw bytes).
/// The embedded stream is left for the writer's garbage collection, as with every other removal.
pub fn delete_attachment(doc: &mut Document, key: &str) -> Result<(), OrganizeError> {
    let all = entries(doc);
    let mut matches = all.iter().enumerate().filter(|(_, (k, _))| PdfString::literal(k.clone()).to_text() == key).map(|(i, _)| i);
    let Some(index) = matches.next() else {
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    if matches.next().is_some() {
        return Err(OrganizeError::Invalid(format!("more than one attachment has key {key}")));
    }
    remove_attachment_at(doc, all, index)
}

/// Remove the document-level attachment whose raw name-tree key bytes are `raw_key`. Refuses when
/// more than one entry shares `raw_key`. The embedded stream is left for the writer's garbage
/// collection, as with every other removal.
pub fn delete_attachment_bytes(doc: &mut Document, raw_key: &[u8]) -> Result<(), OrganizeError> {
    let all = entries(doc);
    let mut matches = all.iter().enumerate().filter(|(_, (k, _))| k.as_slice() == raw_key).map(|(i, _)| i);
    let Some(index) = matches.next() else {
        let key = PdfString::literal(raw_key.to_vec()).to_text();
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    if matches.next().is_some() {
        let key = PdfString::literal(raw_key.to_vec()).to_text();
        return Err(OrganizeError::Invalid(format!("more than one attachment has key {key}")));
    }
    remove_attachment_at(doc, all, index)
}

fn remove_attachment_at(doc: &mut Document, mut all: Vec<(Vec<u8>, Object)>, index: usize) -> Result<(), OrganizeError> {
    let (removed_key, _) = all.remove(index);
    if all.is_empty() {
        clear_embedded_files(doc)?;
    } else {
        set_attachments_exact(doc, all)?;
    }
    invalidate_exact_references(doc, &removed_key)
}

/// Set or clear the description of a document-level attachment without replacing its file
/// specification or embedded stream. Refuses when more than one entry decodes to `key` (use
/// [`set_attachment_description_bytes`] to pick one by raw bytes).
pub fn set_attachment_description(doc: &mut Document, key: &str, description: Option<&str>) -> Result<(), OrganizeError> {
    let all = entries(doc);
    let mut matches = all.iter().enumerate().filter(|(_, (name, _))| PdfString::literal(name.clone()).to_text() == key).map(|(i, _)| i);
    let Some(index) = matches.next() else {
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    if matches.next().is_some() {
        return Err(OrganizeError::Invalid(format!("more than one attachment has key {key}")));
    }
    update_attachment_description(doc, all, index, key, description)
}

/// Set or clear the description of the document-level attachment whose raw name-tree key bytes
/// are `raw_key`, without replacing its file specification or embedded stream. Refuses when more
/// than one entry shares `raw_key`.
pub fn set_attachment_description_bytes(doc: &mut Document, raw_key: &[u8], description: Option<&str>) -> Result<(), OrganizeError> {
    let all = entries(doc);
    let mut matches = all.iter().enumerate().filter(|(_, (name, _))| name.as_slice() == raw_key).map(|(i, _)| i);
    let Some(index) = matches.next() else {
        let key = PdfString::literal(raw_key.to_vec()).to_text();
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    if matches.next().is_some() {
        let key = PdfString::literal(raw_key.to_vec()).to_text();
        return Err(OrganizeError::Invalid(format!("more than one attachment has key {key}")));
    }
    let key = PdfString::literal(raw_key.to_vec()).to_text();
    update_attachment_description(doc, all, index, &key, description)
}

/// Invalidate references that target `removed_key` by exact raw bytes (a portfolio `/Collection /D`
/// or an embedded `/GoToE` action `/T << /R /C /N ... >>`), so deleting one entry cannot cause them
/// to silently fall back onto a surviving sibling with the same decoded text. References with
/// different raw bytes are left untouched, preserving cross-encoding compatibility.
fn invalidate_exact_references(doc: &mut Document, removed_key: &[u8]) -> Result<(), OrganizeError> {
    let mut visited_actions = HashSet::new();

    // 1. Portfolio `/Collection /D`
    if let Some(root) = doc.root() {
        let collection = doc.get(root).as_dict().and_then(|c| c.get(b"Collection").cloned());
        match collection {
            Some(Object::Ref(r)) => {
                let col_ref = crate::final_ref(doc, r);
                let matches = doc
                    .get(col_ref)
                    .as_dict()
                    .and_then(|d| d.get(b"D"))
                    .map(|o| doc.resolve(o))
                    .is_some_and(|o| matches!(o.as_ref(), Object::String(s) if s.bytes.as_slice() == removed_key));
                if matches {
                    doc.update_dict(col_ref, |d| {
                        d.remove(b"D");
                    })?;
                }
            }
            Some(Object::Dict(mut d)) => {
                let matches =
                    d.get(b"D").map(|o| doc.resolve(o)).is_some_and(|o| matches!(o.as_ref(), Object::String(s) if s.bytes.as_slice() == removed_key));
                if matches {
                    d.remove(b"D");
                    doc.update_dict(root, |c| {
                        c.set(b"Collection".to_vec(), Object::Dict(d));
                    })?;
                }
            }
            _ => {}
        }

        // 2. Catalog `/OpenAction`
        if let Some(open) = doc.get(root).as_dict().and_then(|c| c.get(b"OpenAction").cloned()) {
            let (new_open, changed) = disable_go_to_e_in_action(doc, open, removed_key, &mut visited_actions, 0)?;
            if changed {
                doc.update_dict(root, |c| {
                    c.set(b"OpenAction".to_vec(), new_open);
                })?;
            }
        }
    }

    // 3. Link annotations on every page
    let mut seen_annots = HashSet::new();
    for (page_ref, _) in crate::walk(doc).unwrap_or_default() {
        let Some(annots_val) = doc.get(page_ref).as_dict().and_then(|d| d.get(b"Annots").cloned()) else {
            continue;
        };
        match annots_val {
            Object::Ref(r) => {
                let arr_ref = crate::final_ref(doc, r);
                let Some(mut items) = doc.get(arr_ref).as_array().cloned() else {
                    continue;
                };
                let mut arr_changed = false;
                for item in &mut items {
                    if disable_go_to_e_in_annot(doc, item, removed_key, &mut seen_annots, &mut visited_actions)? {
                        arr_changed = true;
                    }
                }
                if arr_changed {
                    doc.set(arr_ref, Object::Array(items));
                }
            }
            Object::Array(mut items) => {
                let mut arr_changed = false;
                for item in &mut items {
                    if disable_go_to_e_in_annot(doc, item, removed_key, &mut seen_annots, &mut visited_actions)? {
                        arr_changed = true;
                    }
                }
                if arr_changed {
                    doc.update_dict(page_ref, |d| {
                        d.set(b"Annots".to_vec(), Object::Array(items));
                    })?;
                }
            }
            _ => {}
        }
    }

    // 4. Outline items (bookmarks)
    for item_ref in crate::outline::items(doc) {
        let Some(action) = doc.get(item_ref).as_dict().and_then(|d| d.get(b"A").cloned()) else {
            continue;
        };
        let (new_action, changed) = disable_go_to_e_in_action(doc, action, removed_key, &mut visited_actions, 0)?;
        if changed {
            doc.update_dict(item_ref, |d| {
                d.set(b"A".to_vec(), new_action);
            })?;
        }
    }

    Ok(())
}

fn disable_go_to_e_in_annot(
    doc: &mut Document,
    item: &mut Object,
    removed_key: &[u8],
    seen_annots: &mut HashSet<ObjRef>,
    visited_actions: &mut HashSet<ObjRef>,
) -> Result<bool, OrganizeError> {
    match item {
        Object::Ref(r) => {
            let annot_ref = crate::final_ref(doc, *r);
            if !seen_annots.insert(annot_ref) {
                return Ok(false);
            }
            let action = doc
                .get(annot_ref)
                .as_dict()
                .filter(|d| d.get(b"Subtype").is_some_and(|s| doc.resolve(s).as_name() == Some(b"Link")))
                .and_then(|d| d.get(b"A").cloned());
            if let Some(action) = action {
                let (new_action, changed) = disable_go_to_e_in_action(doc, action, removed_key, visited_actions, 0)?;
                if changed {
                    doc.update_dict(annot_ref, |d| {
                        d.set(b"A".to_vec(), new_action);
                    })?;
                }
            }
            Ok(false)
        }
        Object::Dict(d) => {
            let is_link = d.get(b"Subtype").is_some_and(|s| doc.resolve(s).as_name() == Some(b"Link"));
            if !is_link {
                return Ok(false);
            }
            let Some(action) = d.get(b"A").cloned() else {
                return Ok(false);
            };
            let (new_action, changed) = disable_go_to_e_in_action(doc, action, removed_key, visited_actions, 0)?;
            if changed {
                d.set(b"A".to_vec(), new_action);
            }
            Ok(changed)
        }
        _ => Ok(false),
    }
}

fn is_exact_go_to_e(doc: &Document, action: &Dict, removed_key: &[u8]) -> bool {
    if action.contains(b"F") {
        return false;
    }
    if action.get(b"S").is_none_or(|s| doc.resolve(s).as_name() != Some(b"GoToE")) {
        return false;
    }
    let Some(target) = action.get(b"T").map(|t| doc.resolve(t)) else {
        return false;
    };
    let Some(t) = target.as_dict() else {
        return false;
    };
    if t.contains(b"T") {
        return false;
    }
    if t.get(b"R").is_none_or(|r| doc.resolve(r).as_name() != Some(b"C")) {
        return false;
    }
    t.get(b"N").map(|n| doc.resolve(n)).is_some_and(|n| matches!(n.as_ref(), Object::String(s) if s.bytes.as_slice() == removed_key))
}

/// Remove `/T` from any exact-key `/GoToE` action dict in `obj` and its `/Next` chain (leaving
/// `/Next` intact). Indirect targets are updated in place so the returned `bool` indicates only
/// whether the caller's own inline value changed.
fn disable_go_to_e_in_action(
    doc: &mut Document,
    obj: Object,
    removed_key: &[u8],
    visited: &mut HashSet<ObjRef>,
    depth: usize,
) -> Result<(Object, bool), OrganizeError> {
    if depth > 32 {
        return Ok((obj, false));
    }
    match obj {
        Object::Ref(r) => {
            let target_ref = crate::final_ref(doc, r);
            if !visited.insert(target_ref) {
                return Ok((obj, false));
            }
            let target = doc.get(target_ref).as_ref().clone();
            match target {
                Object::Dict(_) | Object::Array(_) => {
                    let (new_target, changed) = disable_go_to_e_in_action(doc, target, removed_key, visited, depth + 1)?;
                    if changed {
                        doc.set(target_ref, new_target);
                    }
                }
                _ => {}
            }
            Ok((obj, false))
        }
        Object::Dict(mut d) => {
            let mut changed = false;
            if is_exact_go_to_e(doc, &d, removed_key) {
                d.remove(b"T");
                changed = true;
            }
            if let Some(next) = d.get(b"Next").cloned() {
                let (new_next, next_changed) = disable_go_to_e_in_action(doc, next, removed_key, visited, depth + 1)?;
                if next_changed {
                    d.set(b"Next".to_vec(), new_next);
                    changed = true;
                }
            }
            Ok((Object::Dict(d), changed))
        }
        Object::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            let mut changed = false;
            for item in items {
                let (new_item, item_changed) = disable_go_to_e_in_action(doc, item, removed_key, visited, depth + 1)?;
                changed |= item_changed;
                out.push(new_item);
            }
            Ok((Object::Array(out), changed))
        }
        other => Ok((other, false)),
    }
}

fn update_attachment_description(
    doc: &mut Document,
    mut all: Vec<(Vec<u8>, Object)>,
    index: usize,
    key: &str,
    description: Option<&str>,
) -> Result<(), OrganizeError> {
    let Some((_, value)) = all.get_mut(index) else {
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    let description = description.map(str::trim).filter(|s| !s.is_empty()).map(PdfString::text).map(Object::String);
    match value {
        Object::Ref(reference) => {
            doc.update_dict(*reference, |spec| match description {
                Some(description) => spec.set(b"Desc".to_vec(), description),
                None => {
                    spec.remove(b"Desc");
                }
            })?;
        }
        Object::Dict(spec) => {
            match description {
                Some(description) => spec.set(b"Desc".to_vec(), description),
                None => {
                    spec.remove(b"Desc");
                }
            }
            set_attachments_exact(doc, all)?;
        }
        _ => return Err(OrganizeError::Invalid(format!("attachment {key} has an invalid file specification"))),
    }
    Ok(())
}

/// The `/EmbeddedFiles` entries (key, file specification), in tree order.
pub(crate) fn entries(doc: &Document) -> Vec<(Vec<u8>, Object)> {
    let Some(tree) = doc
        .root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Names").map(|n| doc.resolve(n)))
        .and_then(|n| n.as_dict().and_then(|d| d.get(b"EmbeddedFiles").cloned()))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    name_tree_entries(doc, &tree, 0, &mut std::collections::HashSet::new(), &mut out);
    out
}

/// Drop `/EmbeddedFiles` from the catalog's `/Names` (and `/Names` itself when nothing is left).
fn clear_embedded_files(doc: &mut Document) -> Result<(), OrganizeError> {
    let root = doc.root().ok_or(OrganizeError::NoPageTree)?;
    let names = doc.get(root).as_dict().and_then(|c| c.get(b"Names").cloned());
    match names {
        Some(Object::Ref(r)) => {
            let mut empty = false;
            doc.update_dict(r, |n| {
                n.remove(b"EmbeddedFiles");
                empty = n.is_empty();
            })?;
            if empty {
                doc.update_dict(root, |c| {
                    c.remove(b"Names");
                })?;
            }
        }
        Some(Object::Dict(mut n)) => {
            n.remove(b"EmbeddedFiles");
            doc.update_dict(root, |c| {
                if n.is_empty() {
                    c.remove(b"Names");
                } else {
                    c.set(b"Names".to_vec(), Object::Dict(n));
                }
            })?;
        }
        _ => {}
    }
    Ok(())
}

/// The last path component of `name`, trimmed: a dragged-in path or a folder part never becomes
/// the attachment's name.
fn file_name(name: &str) -> String {
    name.rsplit(['/', '\\']).next().unwrap_or(name).trim().to_string()
}
