//! Document-level file attachments (Acrobat: Edit ▸ Attach file; the Attachments panel): the
//! `/Names /EmbeddedFiles` name tree of file specifications, each with its embedded stream.
//!
//! A FileAttachment annotation (a paper clip on a page) is a comment and lives in the annot
//! crate; this is the document level only.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

use crate::OrganizeError;
use crate::import::{name_tree_entries, set_attachments, set_attachments_exact};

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
    let mut keys = add_attachments(doc, &[NewAttachment { name, bytes, description, mime, date, prefix: "" }])?;
    keys.pop().ok_or_else(|| OrganizeError::Invalid("the attachment was not added".into()))
}

/// One file for [`add_attachments`]: the same values [`add_attachment`] takes.
#[derive(Clone, Copy, Debug, Default)]
pub struct NewAttachment<'a> {
    pub name: &'a str,
    pub bytes: &'a [u8],
    pub description: Option<&'a str>,
    pub mime: Option<&'a str>,
    pub date: Option<&'a str>,
    /// Put before the name in the name-tree key only, such as a portfolio folder's `<3>`
    /// (ISO 32000-2 §7.11.6.1); the file's own name (`/F`, `/UF`) stays without it. Usually empty.
    pub prefix: &'a str,
}

/// Attach several files at once, in order, each as [`add_attachment`] would, and return their
/// keys. The keys are the ones [`unique_prefixed_attachment_keys`] gives for these names and
/// prefixes after the attachments already there, and the name tree is written once, however many
/// files there are.
pub fn add_attachments(doc: &mut Document, files: &[NewAttachment<'_>]) -> Result<Vec<String>, OrganizeError> {
    let names: Vec<(&str, &str)> = files.iter().map(|f| (f.prefix, f.name)).collect();
    let mut all = entries(doc);
    let taken: Vec<String> = all.iter().map(|(k, _)| PdfString::literal(k.clone()).to_text()).collect();
    let keys = unique_prefixed_attachment_keys(&taken, &names)?;
    for (file, key) in files.iter().zip(&keys) {
        // The file's own name is the key without its prefix (a suffix such as " (2)" stays).
        let own = key.strip_prefix(file.prefix).unwrap_or(key);
        let mut params = Dict::new();
        params.set(b"Size".to_vec(), Object::Int(i64::try_from(file.bytes.len()).unwrap_or(i64::MAX)));
        if let Some(d) = file.date {
            params.set(b"ModDate".to_vec(), Object::String(PdfString::literal(d.as_bytes().to_vec())));
        }
        let mut ef = Dict::new();
        ef.set(b"Type".to_vec(), Object::name("EmbeddedFile"));
        if let Some(m) = file.mime.map(str::trim).filter(|m| !m.is_empty()) {
            ef.set(b"Subtype".to_vec(), Object::Name(m.as_bytes().to_vec()));
        }
        ef.set(b"Params".to_vec(), Object::Dict(params));
        let stream = doc.add(Object::Stream(Stream::flate(ef, file.bytes)));

        let mut spec = Dict::new();
        spec.set(b"Type".to_vec(), Object::name("Filespec"));
        spec.set(b"F".to_vec(), Object::String(PdfString::text(own)));
        spec.set(b"UF".to_vec(), Object::String(PdfString::text(own)));
        if let Some(d) = file.description.map(str::trim).filter(|d| !d.is_empty()) {
            spec.set(b"Desc".to_vec(), Object::String(PdfString::text(d)));
        }
        let mut ef_files = Dict::new();
        ef_files.set(b"F".to_vec(), Object::Ref(stream));
        ef_files.set(b"UF".to_vec(), Object::Ref(stream));
        spec.set(b"EF".to_vec(), Object::Dict(ef_files));
        let spec = doc.add(spec);
        all.push((PdfString::text(key).bytes, Object::Ref(spec)));
    }
    set_attachments(doc, all)?;
    Ok(keys)
}

/// The keys `names` get as attachments after the keys in `taken`, in order: each name's last
/// path component, trimmed, made unique with " (2)", " (3)"…, the same keys adding them one by
/// one gives. Each name's next suffix is remembered, so many files with the same name cost no
/// more than distinct ones. A blank name is an error.
pub fn unique_attachment_keys(taken: &[String], names: &[&str]) -> Result<Vec<String>, OrganizeError> {
    let names: Vec<(&str, &str)> = names.iter().map(|n| ("", *n)).collect();
    unique_prefixed_attachment_keys(taken, &names)
}

/// The keys `(prefix, name)` pairs get as attachments after the keys in `taken`, as
/// [`unique_attachment_keys`] gives them for the names alone, with each prefix (a portfolio
/// folder's `<3>`, say) put before its name. The same name under two prefixes needs no suffix;
/// under one prefix it gets " (2)", " (3)"….
pub fn unique_prefixed_attachment_keys(taken: &[String], names: &[(&str, &str)]) -> Result<Vec<String>, OrganizeError> {
    let mut used: HashSet<String> = taken.iter().cloned().collect();
    let mut next: HashMap<String, usize> = HashMap::new();
    let mut keys = Vec::with_capacity(names.len());
    for (prefix, raw) in names {
        let name = file_name(raw);
        if name.is_empty() {
            return Err(OrganizeError::Invalid("the attachment needs a file name".into()));
        }
        let name = format!("{prefix}{name}");
        let mut key = name.clone();
        if used.contains(&key) {
            // Suffixes only ever pass taken keys, and keys are never freed here, so resuming
            // from the last one gives the same key as probing from 2.
            let n = next.entry(name.clone()).or_insert(2);
            loop {
                key = format!("{name} ({n})");
                *n = n.saturating_add(1);
                if !used.contains(&key) {
                    break;
                }
            }
        }
        used.insert(key.clone());
        keys.push(key);
    }
    Ok(keys)
}

/// Remove the document-level attachment whose name-tree key is `key`. The embedded stream is
/// left for the writer's garbage collection, as with every other removal.
pub fn delete_attachment(doc: &mut Document, key: &str) -> Result<(), OrganizeError> {
    let mut all = entries(doc);
    let before = all.len();
    all.retain(|(k, _)| PdfString::literal(k.clone()).to_text() != key);
    if all.len() == before {
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    }
    if all.is_empty() { clear_embedded_files(doc) } else { set_attachments(doc, all) }
}

/// Set or clear the description of a document-level attachment without replacing its file
/// specification or embedded stream.
pub fn set_attachment_description(doc: &mut Document, key: &str, description: Option<&str>) -> Result<(), OrganizeError> {
    let mut all = entries(doc);
    let Some((_, value)) = all.iter_mut().find(|(name, _)| PdfString::literal(name.clone()).to_text() == key) else {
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
fn entries(doc: &Document) -> Vec<(Vec<u8>, Object)> {
    let Some(tree) = doc
        .root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Names").map(|n| doc.resolve(n)))
        .and_then(|n| n.as_dict().and_then(|d| d.get(b"EmbeddedFiles").cloned()))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    name_tree_entries(doc, &tree, 0, &mut HashSet::new(), &mut out);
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

/// A media type from the file's extension, for the embedded file's `/Subtype`; `None` when it
/// is not one of the common kinds (the attachment is still fine without it).
pub fn mime_for_name(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "pdf" => "application/pdf",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "htm" | "html" => "text/html",
        "xml" => "text/xml",
        "json" => "application/json",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "tif" | "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "rtf" => "application/rtf",
        "eml" => "message/rfc822",
        "msg" => "application/vnd.ms-outlook",
        _ => return None,
    })
}
