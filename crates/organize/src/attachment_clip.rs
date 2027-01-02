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
    /// Whether the catalog's `/AF` lists the file specification (ISO 32000-2 §14.13): the document
    /// holds the file as an associated file. Pasting does not carry that.
    pub associated: bool,
    /// Whether the specification lists related files (`/RF`). Pasting does not carry them.
    pub related_files: bool,
    /// The file's bytes, decoded.
    pub bytes: Vec<u8>,
}

/// Copy the document-level attachment whose name-tree key is `key`. The document is not changed.
///
/// Refused, so a cut that copies first never removes a file that could not be carried: no such
/// attachment, a file that is not embedded (an external reference), a stream whose filters
/// cannot be decoded or that decodes past 256 MiB, a key shared by more than one entry, and a
/// file the document holds encrypted because it was opened without the password its embedded
/// files need (§7.6.6).
pub fn copy_attachment(doc: &Document, key: &str) -> Result<AttachmentClip, OrganizeError> {
    let (_, value) = find_unique(doc, key)?;
    let spec = doc.resolve(&value);
    let spec = spec.as_dict().ok_or_else(|| invalid(key, "has an invalid file specification"))?;
    let (stream_ref, stream) = embedded_stream(doc, spec).ok_or_else(|| invalid(key, "is not an embedded file"))?;
    // By object number: `/Type /EmbeddedFile` is optional, so the stream alone doesn't say it is one.
    if doc.reads_as_stored_at(stream_ref.num, &stream) {
        return Err(OrganizeError::Invalid(
            "an attached file is encrypted and the document was opened without its password: open it with the password to copy it".into(),
        ));
    }
    let bytes = doc.with_direct_parms(&stream).decoded_within(MAX_CLIP_BYTES).map_err(|e| invalid(key, &format!("could not be read: {e}")))?;
    let params = stream.dict.get(b"Params").map(|p| doc.resolve(p));
    let params = params.as_deref().and_then(Object::as_dict);
    let date = |name: &[u8]| params.and_then(|p| text(doc, p, name));
    let file_name = text(doc, spec, b"UF").or_else(|| text(doc, spec, b"F")).filter(|n| !n.trim().is_empty());
    Ok(AttachmentClip {
        name: file_name.unwrap_or_else(|| key.to_string()),
        description: text(doc, spec, b"Desc"),
        mime: stream.dict.get(b"Subtype").map(|o| doc.resolve(o)).and_then(|o| o.as_name().and_then(|n| String::from_utf8(n.to_vec()).ok())),
        created: date(b"CreationDate"),
        modified: date(b"ModDate"),
        relationship: spec.name(b"AFRelationship").and_then(|n| String::from_utf8(n.to_vec()).ok()),
        associated: catalog_lists(doc, &value),
        related_files: lists_related_files(doc, spec),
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
    // `add_attachment` trims a description; the copied one is kept as it was written.
    if let Some(description) = clip.description.as_deref().filter(|d| !d.is_empty() && *d != d.trim())
        && let Some(spec) = spec_ref(doc, &key)
    {
        doc.update_dict(spec, |d| d.set(b"Desc".to_vec(), Object::String(PdfString::text(description))))?;
    }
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

/// [`find`], refusing a key that more than one name-tree entry carries (a malformed tree): the
/// key could not say which file is meant, and a delete by key would remove all of them.
pub(crate) fn find_unique(doc: &Document, key: &str) -> Result<(Vec<u8>, Object), OrganizeError> {
    let mut matches = entries(doc).into_iter().filter(|(k, _)| PdfString::literal(k.clone()).to_text() == key);
    let first = matches.next().ok_or_else(|| OrganizeError::Invalid(format!("there is no attachment named {key}")))?;
    if matches.next().is_some() {
        return Err(invalid(key, "is the key of more than one attachment, so one cannot be picked out safely"));
    }
    Ok(first)
}

fn text(doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
    d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_string().map(PdfString::to_text))
}

/// The embedded stream of a file specification, `/EF /UF` else `/EF /F`, with its object reference.
pub(crate) fn embedded_stream(doc: &Document, spec: &Dict) -> Option<(ObjRef, pdfcraft_cos::Stream)> {
    let ef = spec.get(b"EF").map(|o| doc.resolve(o))?;
    let ef = ef.as_dict()?;
    let Object::Ref(r) = ef.get(b"UF").or_else(|| ef.get(b"F"))? else { return None };
    match &*doc.resolve(&Object::Ref(*r)) {
        Object::Stream(s) => Some((*r, s.clone())),
        _ => None,
    }
}

/// Whether the catalog's `/AF` array names the file specification `value` (an indirect reference).
fn catalog_lists(doc: &Document, value: &Object) -> bool {
    let Object::Ref(spec) = value else { return false };
    let Some(root) = doc.root() else { return false };
    let catalog = doc.resolve(&Object::Ref(root));
    let Some(af) = catalog.as_dict().and_then(|c| c.get(b"AF")).map(|o| doc.resolve(o)) else { return false };
    af.as_array().is_some_and(|a| a.iter().any(|o| matches!(o, Object::Ref(r) if r == spec)))
}

/// Whether the file specification `spec` has a `/RF` that lists any related file. One that can't
/// be read, or isn't the dictionary it should be, counts as listing some.
fn lists_related_files(doc: &Document, spec: &Dict) -> bool {
    let Some(related) = spec.get(b"RF") else { return false };
    match &*doc.resolve(related) {
        Object::Dict(files) => files.iter().any(|(_, list)| holds_any(doc, list)),
        _ => holds_any(doc, related),
    }
}

/// Whether `value` is anything but null or an empty array; an object the file has but that can't
/// be read counts as something.
fn holds_any(doc: &Document, value: &Object) -> bool {
    match &*doc.resolve(value) {
        Object::Array(items) => !items.is_empty(),
        Object::Null => unreadable(doc, value),
        _ => true,
    }
}

/// Whether `value` leads to an object the file has but that can't be read.
fn unreadable(doc: &Document, value: &Object) -> bool {
    let steps = crate::attachment_uses::chain(doc, value);
    steps.last().is_some_and(|num| doc.try_get(*num).is_err() && doc.object_numbers().contains(num))
}

/// The reference of the file specification of the attachment filed under `key`.
fn spec_ref(doc: &Document, key: &str) -> Option<ObjRef> {
    match find(doc, key).ok()?.1 {
        Object::Ref(r) => Some(r),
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
