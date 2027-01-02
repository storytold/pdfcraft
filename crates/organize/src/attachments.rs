//! Document-level file attachments (Acrobat: Edit ▸ Attach file; the Attachments panel): the
//! `/Names /EmbeddedFiles` name tree of file specifications, each with its embedded stream.
//!
//! A FileAttachment annotation (a paper clip on a page) is a comment and lives in the annot
//! crate; this is the document level only.

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

pub use pdfcraft_model::mime_for_name;

use crate::OrganizeError;
use crate::import::{name_tree_entries, set_attachments, set_attachments_exact, visit_name_tree_entries};

/// The keys of the document-level attachments, in name-tree order.
pub fn attachment_keys(doc: &Document) -> Vec<String> {
    entries(doc).into_iter().map(|(k, _)| PdfString::literal(k).to_text()).collect()
}

/// Metadata of a document-level embedded file. `name` is its name-tree key, and `path`
/// is the file name in the specification. Dates retain their PDF spelling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentMetadata {
    pub name: String,
    pub path: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    pub creation_date: Option<String>,
    pub mod_date: Option<String>,
}

/// Bound the metadata held by a script snapshot. Files' contents are never decoded here.
const MAX_METADATA_ENTRIES: usize = 4096;
const MAX_METADATA_BYTES: usize = 8 << 20;

/// Read the metadata of the document's embedded files, in name-tree order. `None` means
/// the snapshot exceeded its entry or text allowance, so callers must report the refusal.
pub fn attachment_metadata(doc: &Document) -> Option<Vec<AttachmentMetadata>> {
    let Some(tree) = embedded_tree(doc) else { return Some(Vec::new()) };
    let mut budget = MAX_METADATA_BYTES;
    let mut count = 0;
    let mut out = Vec::new();
    let mut remaining = Some(MAX_METADATA_ENTRIES * 4);
    visit_name_tree_entries(doc, &tree, 0, &mut std::collections::HashSet::new(), &mut remaining, &mut |key, spec| {
        count += 1;
        if count > MAX_METADATA_ENTRIES {
            return None;
        }
        if let Some(metadata) = read_attachment_metadata(doc, key, spec, &mut budget)? {
            out.push(metadata);
        }
        Some(())
    })?;
    Some(out)
}

fn read_attachment_metadata(doc: &Document, key: &PdfString, spec: &Object, budget: &mut usize) -> Option<Option<AttachmentMetadata>> {
    let spec = doc.resolve(spec);
    let Some(spec) = spec.as_dict() else { return Some(None) };
    let Some(files) = spec.get(b"EF").map(|v| doc.resolve(v)) else { return Some(None) };
    let Some(files) = files.as_dict() else { return Some(None) };
    let stream = [b"UF".as_slice(), b"F".as_slice()]
        .into_iter()
        .find_map(|k| files.get(k).map(|v| doc.resolve(v)).filter(|v| matches!(&**v, Object::Stream(_))));
    let Some(stream) = stream else { return Some(None) };
    let Object::Stream(stream) = &*stream else { return Some(None) };
    let params = stream.dict.get(b"Params").map(|v| doc.resolve(v));
    let params = params.as_deref().and_then(Object::as_dict);
    let name = metadata_text(key, budget)?;
    let path = match optional_metadata_text(doc, spec.get(b"UF"), budget)? {
        Some(path) => path,
        None => match optional_metadata_text(doc, spec.get(b"F"), budget)? {
            Some(path) => path,
            None => take_metadata_text(name.clone(), budget)?,
        },
    };
    let subtype = stream.dict.get(b"Subtype").map(|v| doc.resolve(v));
    let mime_type = match subtype.as_deref().and_then(Object::as_name) {
        Some(name) if name.len() <= *budget => Some(take_metadata_text(String::from_utf8_lossy(name).into_owned(), budget)?),
        Some(_) => return None,
        None => None,
    };
    let filter = stream.dict.get(b"Filter").map(|v| doc.resolve(v));
    let unfiltered = match filter.as_deref() {
        None | Some(Object::Null) => true,
        Some(Object::Array(filters)) => filters.is_empty(),
        _ => false,
    };
    // A stored, unfiltered stream has its actual size. For a filtered stream use the
    // declared decoded size, if present, instead of mistaking compressed bytes for it.
    let size = if unfiltered && !doc.embedded_files_locked() {
        Some(stream.raw.len() as u64)
    } else {
        params
            .and_then(|p| p.get(b"Size"))
            .and_then(|v| doc.resolve(v).as_int())
            .and_then(|n| u64::try_from(n).ok())
            .filter(|&n| n <= 9_007_199_254_740_991)
    };
    Some(Some(AttachmentMetadata {
        name,
        path,
        mime_type,
        size,
        description: optional_metadata_text(doc, spec.get(b"Desc"), budget)?,
        creation_date: optional_metadata_text(doc, params.and_then(|p| p.get(b"CreationDate")), budget)?,
        mod_date: optional_metadata_text(doc, params.and_then(|p| p.get(b"ModDate")), budget)?,
    }))
}

fn take_metadata_text(text: String, budget: &mut usize) -> Option<String> {
    *budget = budget.checked_sub(text.len())?;
    Some(text)
}

fn metadata_text(text: &PdfString, budget: &mut usize) -> Option<String> {
    if text.bytes.len() > *budget {
        return None;
    }
    take_metadata_text(text.to_text(), budget)
}

/// Outer `None` is a spent allowance; inner `None` is absent or not a PDF string.
fn optional_metadata_text(doc: &Document, value: Option<&Object>, budget: &mut usize) -> Option<Option<String>> {
    let value = value.map(|v| doc.resolve(v));
    match value.as_deref().and_then(Object::as_string) {
        Some(text) => Some(Some(metadata_text(text, budget)?)),
        None => Some(None),
    }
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
    set_attachments(doc, all)?;
    Ok(key)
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
pub(crate) fn entries(doc: &Document) -> Vec<(Vec<u8>, Object)> {
    let Some(tree) = embedded_tree(doc) else { return Vec::new() };
    let mut out = Vec::new();
    name_tree_entries(doc, &tree, 0, &mut std::collections::HashSet::new(), &mut out);
    out
}

fn embedded_tree(doc: &Document) -> Option<Object> {
    doc.root()
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Names").map(|n| doc.resolve(n)))
        .and_then(|n| n.as_dict().and_then(|d| d.get(b"EmbeddedFiles").cloned()))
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
