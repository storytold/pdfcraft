//! Document-level file attachments (Acrobat: Edit ▸ Attach file; the Attachments panel): the
//! `/Names /EmbeddedFiles` name tree of file specifications, each with its embedded stream.
//!
//! A FileAttachment annotation (a paper clip on a page) is a comment and lives in the annot
//! crate; this is the document level only.

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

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
    let mut all = entries(doc);
    let mut matches = all.iter().enumerate().filter(|(_, (k, _))| PdfString::literal(k.clone()).to_text() == key).map(|(i, _)| i);
    let Some(index) = matches.next() else {
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    if matches.next().is_some() {
        return Err(OrganizeError::Invalid(format!("more than one attachment has key {key}")));
    }
    all.remove(index);
    if all.is_empty() { clear_embedded_files(doc) } else { set_attachments_exact(doc, all) }
}

/// Remove the document-level attachment whose raw name-tree key bytes are `raw_key`. The embedded
/// stream is left for the writer's garbage collection, as with every other removal.
pub fn delete_attachment_bytes(doc: &mut Document, raw_key: &[u8]) -> Result<(), OrganizeError> {
    let mut all = entries(doc);
    let Some(index) = all.iter().position(|(k, _)| k.as_slice() == raw_key) else {
        let key = PdfString::literal(raw_key.to_vec()).to_text();
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    all.remove(index);
    if all.is_empty() { clear_embedded_files(doc) } else { set_attachments_exact(doc, all) }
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
/// are `raw_key`, without replacing its file specification or embedded stream.
pub fn set_attachment_description_bytes(doc: &mut Document, raw_key: &[u8], description: Option<&str>) -> Result<(), OrganizeError> {
    let all = entries(doc);
    let Some(index) = all.iter().position(|(name, _)| name.as_slice() == raw_key) else {
        let key = PdfString::literal(raw_key.to_vec()).to_text();
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    };
    let key = PdfString::literal(raw_key.to_vec()).to_text();
    update_attachment_description(doc, all, index, &key, description)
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
