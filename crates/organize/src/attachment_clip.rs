//! Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
//! Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//!
//! Copying an embedded file out of one document and pasting it into another: the file (decoded),
//! its name, description, media type and dates, as a value that holds no reference into the
//! document it came from.

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};

use crate::OrganizeError;
use crate::attachments::{add_attachment, entries};

/// The most a copied file may be once decoded.
const MAX_CLIP_BYTES: usize = 256 << 20;

/// An embedded file taken out of a document (ISO 32000-2 §7.11.4): what `attachment_data` gives
/// and what [`add_attachment`] takes back, so it carries no `/Filter` chain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttachmentClip {
    /// The file name (`/UF`, else `/F`, else the name-tree key).
    pub name: String,
    pub description: Option<String>,
    /// The embedded stream's `/Subtype`, as written.
    pub mime: Option<String>,
    /// `/Params /CreationDate`, a PDF date string.
    pub created: Option<String>,
    /// `/Params /ModDate`, a PDF date string.
    pub modified: Option<String>,
    /// The specification's `/AFRelationship`. Pasting does not write it.
    pub relationship: Option<String>,
    /// The file's bytes, decoded.
    pub bytes: Vec<u8>,
}

/// Copy the document-level attachment whose name-tree key is `key`. The document is not changed.
///
/// Refused, so a cut that copies first never removes a file that could not be carried: no such
/// attachment, a file that is not embedded (an external reference), a stream whose filters
/// cannot be decoded or that decodes past 256 MiB, and a file the document holds encrypted
/// because it was opened without the password its embedded files need (§7.6.6).
pub fn copy_attachment(doc: &Document, key: &str) -> Result<AttachmentClip, OrganizeError> {
    let (_, value) = find(doc, key)?;
    let spec = doc.resolve(&value);
    let spec = spec.as_dict().ok_or_else(|| invalid(key, "has an invalid file specification"))?;
    let stream = embedded_stream(doc, spec).ok_or_else(|| invalid(key, "is not an embedded file"))?;
    if doc.reads_as_stored(&stream) {
        return Err(OrganizeError::Invalid(
            "an attached file is encrypted and the document was opened without its password: open it with the password to copy it".into(),
        ));
    }
    let bytes = stream.decoded_within(MAX_CLIP_BYTES).map_err(|e| invalid(key, &format!("could not be read: {e}")))?;
    let params = stream.dict.get(b"Params").map(|p| doc.resolve(p));
    let params = params.as_deref().and_then(Object::as_dict);
    let date = |name: &[u8]| params.and_then(|p| text(doc, p, name));
    let file_name = text(doc, spec, b"UF").or_else(|| text(doc, spec, b"F")).filter(|n| !n.trim().is_empty());
    Ok(AttachmentClip {
        name: file_name.unwrap_or_else(|| key.to_string()),
        description: text(doc, spec, b"Desc"),
        mime: stream.dict.name(b"Subtype").and_then(|n| String::from_utf8(n.to_vec()).ok()),
        created: date(b"CreationDate"),
        modified: date(b"ModDate"),
        relationship: spec.name(b"AFRelationship").and_then(|n| String::from_utf8(n.to_vec()).ok()),
        bytes,
    })
}

/// Attach `clip` to `doc` as [`add_attachment`] does, keeping its media type and dates. The key
/// is the clip's name made unique among the document's attachments, and is returned.
///
/// `/AFRelationship` is not written, and the catalog's `/AF` is not touched: the attachment is a
/// plain one.
pub fn paste_attachment(doc: &mut Document, clip: &AttachmentClip) -> Result<String, OrganizeError> {
    let key = add_attachment(doc, &clip.name, &clip.bytes, clip.description.as_deref(), clip.mime.as_deref(), clip.modified.as_deref())?;
    if let Some(created) = clip.created.as_deref().filter(|c| !c.is_empty())
        && let Some(stream) = embedded_ref(doc, &key)
    {
        doc.update_dict(stream, |d| {
            let mut params = d.get(b"Params").and_then(Object::as_dict).cloned().unwrap_or_default();
            params.set(b"CreationDate".to_vec(), Object::String(PdfString::literal(created.as_bytes().to_vec())));
            d.set(b"Params".to_vec(), Object::Dict(params));
        })?;
    }
    Ok(key)
}

fn invalid(key: &str, what: &str) -> OrganizeError {
    OrganizeError::Invalid(format!("attachment {key} {what}"))
}

fn find(doc: &Document, key: &str) -> Result<(Vec<u8>, Object), OrganizeError> {
    entries(doc)
        .into_iter()
        .find(|(k, _)| PdfString::literal(k.clone()).to_text() == key)
        .ok_or_else(|| OrganizeError::Invalid(format!("there is no attachment named {key}")))
}

fn text(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_string().map(PdfString::to_text))
}

/// The embedded stream of a file specification: `/EF /UF`, else `/EF /F`.
fn embedded_stream(doc: &Document, spec: &Dict) -> Option<pdfcraft_cos::Stream> {
    let ef = spec.get(b"EF").map(|o| doc.resolve(o))?;
    let ef = ef.as_dict()?;
    let file = ef.get(b"UF").or_else(|| ef.get(b"F"))?;
    match &*doc.resolve(file) {
        Object::Stream(s) => Some(s.clone()),
        _ => None,
    }
}

/// The reference of the embedded stream of the attachment filed under `key`.
fn embedded_ref(doc: &Document, key: &str) -> Option<ObjRef> {
    let (_, value) = find(doc, key).ok()?;
    let spec = doc.resolve(&value);
    let ef = spec.as_dict()?.get(b"EF").map(|o| doc.resolve(o))?;
    let ef = ef.as_dict()?;
    match ef.get(b"UF").or_else(|| ef.get(b"F"))? {
        Object::Ref(r) => Some(*r),
        _ => None,
    }
}
