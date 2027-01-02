//! Document-level file attachments (Acrobat: Edit ▸ Attach file; the Attachments panel): the
//! `/Names /EmbeddedFiles` name tree of file specifications, each with its embedded stream.
//!
//! An attachment given a relationship is also an associated file of the document (ISO 32000-2
//! §14.13): the catalog's `/AF` names the same file specification as the name tree, and the
//! specification says how the file relates to the document (`/AFRelationship`, §7.11.3).
//!
//! A FileAttachment annotation (a paper clip on a page) is a comment and lives in the annot
//! crate; this is the document level only. Listing and saving the associated files of pages,
//! annotations and other objects is the reader's work, not done here.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream, reachable_objects};

pub use pdfcraft_model::mime_for_name;

use crate::OrganizeError;
use crate::import::{name_tree_entries, set_attachments, set_attachments_exact};

/// The keys of the document-level attachments, in name-tree order.
pub fn attachment_keys(doc: &Document) -> Vec<String> {
    entries(doc).into_iter().map(|(k, _)| PdfString::literal(k).to_text()).collect()
}

/// How an associated file relates to the document: the `/AFRelationship` of its file
/// specification (ISO 32000-2 §7.11.3, Table 43). These are the relationships written here.
/// `EncryptedPayload` is left out: it belongs to an encrypted payload document (§7.6.7), which
/// nothing here writes. A name the standard doesn't define is kept on a file that already has
/// it, and never written anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfRelationship {
    Source,
    Data,
    Alternative,
    Supplement,
    FormData,
    Schema,
    Unspecified,
}

impl AfRelationship {
    /// Every relationship that can be written, in the standard's order.
    pub const ALL: [Self; 7] = [Self::Source, Self::Data, Self::Alternative, Self::Supplement, Self::FormData, Self::Schema, Self::Unspecified];

    /// The PDF name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Data => "Data",
            Self::Alternative => "Alternative",
            Self::Supplement => "Supplement",
            Self::FormData => "FormData",
            Self::Schema => "Schema",
            Self::Unspecified => "Unspecified",
        }
    }

    /// The relationship `name` spells, exactly as the standard does.
    pub fn parse(name: &str) -> Result<Self, OrganizeError> {
        if let Some(found) = Self::ALL.into_iter().find(|r| r.name() == name) {
            return Ok(found);
        }
        let known: Vec<&str> = Self::ALL.iter().map(|r| r.name()).collect();
        Err(OrganizeError::Invalid(if name == "EncryptedPayload" {
            "the EncryptedPayload relationship belongs to an encrypted payload document, which is not supported".to_owned()
        } else {
            format!("{name} is not a relationship that can be written: use {}", known.join(", "))
        }))
    }
}

/// A file to attach to the document (see [`attach`]).
#[derive(Clone, Copy, Debug)]
pub struct NewAttachment<'a> {
    /// A file name; any folder part is dropped.
    pub name: &'a str,
    pub bytes: &'a [u8],
    pub description: Option<&'a str>,
    /// The embedded file's `/Subtype` when known.
    pub mime: Option<&'a str>,
    /// A PDF date string for the embedded file's `/ModDate`.
    pub date: Option<&'a str>,
    /// `Some`: the file is also an associated file of the document, with this relationship.
    pub relationship: Option<AfRelationship>,
}

/// What [`attach`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    /// The name-tree key the file went under, by which it is found again.
    pub key: String,
    /// The relationship written, when the file was also associated with the document.
    pub relationship: Option<AfRelationship>,
    /// The version the document declares ([`pdf_version`]). Attaching never changes it, so an
    /// associated file in a PDF 1.x document is an entry PDF 2.0 defines in a file that says it
    /// is older (as PDF/A-3 files are).
    pub pdf_version: Option<(u8, u8)>,
}

/// The media type written for an associated file whose type is not known: §7.11.4 requires one.
const UNKNOWN_MEDIA_TYPE: &str = "application/octet-stream";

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
    attach(doc, &NewAttachment { name, bytes, description, mime, date, relationship: None }).map(|done| done.key)
}

/// Attach a file as [`add_attachment`] does and, when `new` has a relationship, also make it an
/// associated file of the document: the file specification gets `/AFRelationship`, and the
/// catalog's `/AF` names the same indirect specification as the `/EmbeddedFiles` name tree, so
/// there is one specification and one embedded stream. The stream of an associated file always
/// has a media type (`application/octet-stream` when none is given).
///
/// The document's version is not changed, whatever it is. On an error the document is as it was.
pub fn attach(doc: &mut Document, new: &NewAttachment<'_>) -> Result<Attached, OrganizeError> {
    let name = file_name(new.name);
    if name.is_empty() {
        return Err(OrganizeError::Invalid("the attachment needs a file name".into()));
    }
    let mime = new.mime.map(str::trim).filter(|m| !m.is_empty());
    let mime = match new.relationship {
        Some(_) => {
            let mime = mime.unwrap_or(UNKNOWN_MEDIA_TYPE);
            if !is_media_type(mime) {
                return Err(OrganizeError::Invalid(format!("{mime} is not a media type such as application/xml")));
            }
            Some(mime)
        }
        None => mime,
    };
    // Made on a copy: a step that fails (an /AF that can't be extended) leaves nothing half done.
    let mut work = doc.clone();
    let mut all = entries(&work);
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
    params.set(b"Size".to_vec(), Object::Int(new.bytes.len() as i64));
    if let Some(d) = new.date {
        params.set(b"ModDate".to_vec(), Object::String(PdfString::literal(d.as_bytes().to_vec())));
    }
    let mut ef = Dict::new();
    ef.set(b"Type".to_vec(), Object::name("EmbeddedFile"));
    if let Some(m) = mime {
        ef.set(b"Subtype".to_vec(), Object::Name(m.as_bytes().to_vec()));
    }
    ef.set(b"Params".to_vec(), Object::Dict(params));
    let stream = work.add(Object::Stream(Stream::flate(ef, new.bytes)));

    let mut spec = Dict::new();
    spec.set(b"Type".to_vec(), Object::name("Filespec"));
    spec.set(b"F".to_vec(), Object::String(PdfString::text(&key)));
    spec.set(b"UF".to_vec(), Object::String(PdfString::text(&key)));
    if let Some(d) = new.description.map(str::trim).filter(|d| !d.is_empty()) {
        spec.set(b"Desc".to_vec(), Object::String(PdfString::text(d)));
    }
    let mut files = Dict::new();
    files.set(b"F".to_vec(), Object::Ref(stream));
    files.set(b"UF".to_vec(), Object::Ref(stream));
    spec.set(b"EF".to_vec(), Object::Dict(files));
    if let Some(relationship) = new.relationship {
        spec.set(b"AFRelationship".to_vec(), Object::name(relationship.name()));
    }
    let spec = work.add(spec);

    all.push((PdfString::text(&key).bytes, Object::Ref(spec)));
    set_attachments(&mut work, all)?;
    if new.relationship.is_some() {
        associate_with_document(&mut work, spec)?;
    }
    let pdf_version = pdf_version(&work);
    *doc = work;
    Ok(Attached { key, relationship: new.relationship, pdf_version })
}

/// Whether `text` is a media type as RFC 6838 §4.2 spells one: `type/subtype`, each a restricted
/// name, with no parameters.
pub fn is_media_type(text: &str) -> bool {
    let restricted = |part: &str| {
        let mut bytes = part.bytes();
        part.len() <= 127
            && bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
            && bytes.all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    text.split_once('/').is_some_and(|(kind, subtype)| restricted(kind) && restricted(subtype))
}

/// The PDF version the document declares, as (major, minor): the later of the file header's and
/// the catalog's `/Version` (ISO 32000-2 §7.5.2, §7.7.2). `None` when neither reads as one.
pub fn pdf_version(doc: &Document) -> Option<(u8, u8)> {
    let digits = |major: u8, minor: u8| (major - b'0', minor - b'0');
    let header = match doc.version().as_bytes() {
        [major @ b'1'..=b'9', b'.', minor @ b'0'..=b'9', ..] => Some(digits(*major, *minor)),
        _ => None,
    };
    let catalog = doc.root().and_then(|root| doc.get(root).as_dict().and_then(|c| c.get(b"Version").cloned()));
    let catalog = catalog.and_then(|v| match doc.resolve(&v).as_name() {
        Some([major @ b'1'..=b'9', b'.', minor @ b'0'..=b'9']) => Some(digits(*major, *minor)),
        _ => None,
    });
    header.max(catalog)
}

/// Add the file specification `spec` to the catalog's `/AF`. The catalog gets an array of its
/// own, with what its `/AF` held and the new entry: an array it reached by reference may be
/// another object's `/AF` too (a page's), and that owner must not gain the file. An `/AF` that
/// is one file specification instead of an array becomes the array's first entry.
fn associate_with_document(doc: &mut Document, spec: ObjRef) -> Result<(), OrganizeError> {
    let root = doc.root().ok_or(OrganizeError::NoPageTree)?;
    let current = doc.get(root).as_dict().and_then(|c| c.get(b"AF").cloned());
    let mut list = match current {
        None => Vec::new(),
        Some(value) => match &*doc.resolve(&value) {
            Object::Array(items) => items.clone(),
            Object::Null => Vec::new(),
            Object::Dict(_) => vec![value],
            _ => {
                return Err(OrganizeError::Invalid(
                    "the document's /AF entry is not a list of file specifications, so the file could not be associated; the document was not changed"
                        .into(),
                ));
            }
        },
    };
    list.push(Object::Ref(spec));
    doc.update_dict(root, |c| c.set(b"AF".to_vec(), Object::Array(list)))?;
    Ok(())
}

/// What still refers to a removed attachment's file (see [`AttachmentRemoval::remaining`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentOwner {
    /// Another attachment of the document, by its name-tree key: it names the same file
    /// specification, or one with the same embedded file.
    Attachment(String),
    /// The document itself (its catalog).
    Document,
    /// A page, by 0-based index.
    Page(usize),
    /// An annotation on a page (0-based), by reference.
    Annotation { page: usize, object: ObjRef },
    /// Any other object, by reference.
    Object(ObjRef),
    /// The file's trailer: an entry of it, one the standard does not define included, leads to
    /// the file, and a full save keeps what the trailer names.
    Trailer,
}

impl std::fmt::Display for AttachmentOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attachment(key) => write!(f, "the attachment {key}"),
            Self::Document => write!(f, "the document"),
            Self::Page(page) => write!(f, "page {}", page.saturating_add(1)),
            Self::Annotation { page, object } => {
                write!(f, "an annotation on page {} (object {} {})", page.saturating_add(1), object.num, object.generation)
            }
            Self::Object(object) => write!(f, "object {} {}", object.num, object.generation),
            Self::Trailer => write!(f, "the file's trailer"),
        }
    }
}

/// What [`delete_attachment`] did besides taking the entry out of the name tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttachmentRemoval {
    /// How many entries of the catalog's `/AF` named the removed file and were taken out.
    pub associations_removed: usize,
    /// What still refers to the removed file specification or its embedded file, in a document
    /// a full save would write: while anything does, the file's bytes stay in the document.
    pub remaining: Vec<AttachmentOwner>,
    /// `false` when `remaining` could not be filled: the document could not be walked, or the
    /// file is still in the document a full save would write and nothing that names it was
    /// found. The entry is removed, and what else still names the file is not known.
    pub checked: bool,
}

/// Remove the document-level attachment whose name-tree key is `key`: its entry in the name
/// tree, and every entry of the catalog's `/AF` that names the same file specification, found
/// by reference. The embedded stream is left for the writer's garbage collection, as with every
/// other removal.
///
/// Only the document's own association goes. A page, an annotation or any other object that
/// names the file keeps it, and so does another name-tree key for the same specification; the
/// result lists them, since the file then stays in the document. An array of associated files
/// the catalog reached by reference is not edited in place (another object may share it): the
/// catalog gets an array of its own. On an error the document is as it was.
pub fn delete_attachment(doc: &mut Document, key: &str) -> Result<AttachmentRemoval, OrganizeError> {
    let (removed, kept): (Vec<_>, Vec<_>) = entries(doc).into_iter().partition(|(k, _)| PdfString::literal(k.clone()).to_text() == key);
    if removed.is_empty() {
        return Err(OrganizeError::Invalid(format!("there is no attachment named {key}")));
    }
    let mut work = doc.clone();
    // A specification another key still names is still the document's attachment: its
    // association stays.
    let still_named: HashSet<ObjRef> = kept.iter().filter_map(|(_, value)| target(&work, value)).collect();
    let gone: HashSet<ObjRef> = removed.iter().filter_map(|(_, value)| target(&work, value)).filter(|r| !still_named.contains(r)).collect();
    if kept.is_empty() {
        clear_embedded_files(&mut work)?;
    } else {
        set_attachments(&mut work, kept.clone())?;
    }
    let associations_removed = unassociate(&mut work, &gone)?;
    let removed: Vec<Object> = removed.into_iter().map(|(_, value)| value).collect();
    let (remaining, checked) = match remaining_owners(&work, &removed, &kept) {
        Ok(Some(remaining)) => (remaining, true),
        Ok(None) | Err(_) => (Vec::new(), false),
    };
    *doc = work;
    Ok(AttachmentRemoval { associations_removed, remaining, checked })
}

/// The object a reference leads to, through objects that are nothing but a reference (as
/// [`Document::resolve`] follows them). `None` for a direct object and for a chain that
/// doesn't end.
fn target(doc: &Document, object: &Object) -> Option<ObjRef> {
    let Object::Ref(mut at) = *object else { return None };
    for _ in 0..32 {
        match &*doc.get(at) {
            Object::Ref(next) => at = *next,
            _ => return Some(at),
        }
    }
    None
}

/// Take the file specifications `gone` out of the catalog's `/AF` and say how many entries
/// went: each entry that leads to one of them, a repeated one too. The last entry takes the key
/// with it (the array holds one or more). An `/AF` that is not an array is left as it is, unless
/// it is a reference to one of the specifications.
fn unassociate(doc: &mut Document, gone: &HashSet<ObjRef>) -> Result<usize, OrganizeError> {
    if gone.is_empty() {
        return Ok(0);
    }
    let root = doc.root().ok_or(OrganizeError::NoPageTree)?;
    let Some(af) = doc.get(root).as_dict().and_then(|c| c.get(b"AF").cloned()) else { return Ok(0) };
    let names_a_gone_file = |entry: &Object| target(doc, entry).is_some_and(|r| gone.contains(&r));
    let (left, removed) = match &*doc.resolve(&af) {
        Object::Array(items) => {
            let left: Vec<Object> = items.iter().filter(|entry| !names_a_gone_file(entry)).cloned().collect();
            let removed = items.len() - left.len();
            (left, removed)
        }
        Object::Dict(_) if names_a_gone_file(&af) => (Vec::new(), 1),
        _ => return Ok(0),
    };
    if removed == 0 {
        return Ok(0);
    }
    doc.update_dict(root, |c| {
        if left.is_empty() {
            c.remove(b"AF");
        } else {
            c.set(b"AF".to_vec(), Object::Array(left));
        }
    })?;
    Ok(removed)
}

/// How many arrays and file specifications may stand between a removed file and the object
/// that owns it before the one reached is reported as it is.
const MAX_OWNER_STEPS: usize = 4;

/// What, in the document a full save would write, still refers to the file specifications
/// `removed` (name-tree values taken out) or to the embedded file streams they name. `kept` is
/// what the name tree still holds. `None` when the file is still in that document and no owner
/// was found, among its objects or in the trailer.
fn remaining_owners(doc: &Document, removed: &[Object], kept: &[(Vec<u8>, Object)]) -> Result<Option<Vec<AttachmentOwner>>, OrganizeError> {
    let mut specs: HashSet<u32> = HashSet::new();
    let mut files: HashSet<u32> = HashSet::new();
    for value in removed {
        specs.extend(target(doc, value).map(|r| r.num));
        let spec = doc.resolve(value);
        let Some(embedded) = spec.as_dict().and_then(|s| s.get(b"EF")).map(|ef| doc.resolve(ef)) else { continue };
        let Some(embedded) = embedded.as_dict() else { continue };
        files.extend(embedded.iter().filter_map(|(_, file)| target(doc, file)).map(|r| r.num));
    }
    let reachable = reachable_objects(doc)?;
    if !specs.iter().chain(&files).any(|num| reachable.contains(num)) {
        return Ok(Some(Vec::new()));
    }

    // The attachments that stay, by their specification's object number: every key of each.
    let mut kept_specs: HashMap<u32, Vec<String>> = HashMap::new();
    for (key, value) in kept {
        if let Some(spec) = target(doc, value) {
            kept_specs.entry(spec.num).or_default().push(PdfString::literal(key.clone()).to_text());
        }
    }
    let mut order: Vec<u32> = reachable.into_iter().collect();
    order.sort_unstable();
    // What a round looks for references to; and what is never an owner: the file's own objects
    // and what stands between them and an owner.
    let targets: HashSet<u32> = specs.union(&files).copied().collect();
    let mut wanted = targets.clone();
    let mut passed = wanted.clone();
    let mut found: Vec<ObjRef> = Vec::new();
    let mut seen: HashSet<ObjRef> = HashSet::new();
    // The trailer is no object, so the scan does not reach it; a full save keeps what its
    // entries name, the ones the standard does not define too.
    let trailer = Object::Dict(doc.trailer().clone());
    let mut trailer_owns = false;
    // The `/EF` dictionaries that are objects of their own: each belongs to the specification
    // that names it, so it stands between the file and an owner as a specification does.
    let mut embedded: HashSet<u32> = HashSet::new();
    for step in 0..=MAX_OWNER_STEPS {
        trailer_owns |= refers_to(&trailer, &wanted);
        let mut between: HashSet<u32> = HashSet::new();
        let mut reached: Vec<ObjRef> = Vec::new();
        for (at, object) in doc.scan_objects_subset(order.clone()) {
            let Ok(object) = object else { continue };
            if step == 0 {
                embedded_dictionaries(&object, &mut embedded);
            }
            if passed.contains(&at.num) || !refers_to(&object, &wanted) {
                continue;
            }
            // An array, a bare reference and another file specification with the same embedded
            // file are not owners: whatever names them is. An attachment that stays is one.
            let stands_between = match &*object {
                Object::Array(_) | Object::Ref(_) => true,
                Object::Dict(d) => d.contains(b"EF") && !kept_specs.contains_key(&at.num),
                _ => false,
            };
            if stands_between && step < MAX_OWNER_STEPS {
                between.insert(at.num);
            } else {
                reached.push(at);
            }
        }
        // Known only once the first round has seen every specification.
        for at in reached {
            if embedded.contains(&at.num) && step < MAX_OWNER_STEPS {
                between.insert(at.num);
            } else if seen.insert(at) {
                found.push(at);
            }
        }
        if between.is_empty() {
            break;
        }
        passed.extend(&between);
        wanted = between;
    }

    let root = doc.root();
    let tree = root
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"Names").map(|n| doc.resolve(n)))
        .and_then(|n| n.as_dict().and_then(|d| d.reference(b"EmbeddedFiles")));
    let pages = crate::pages(doc).unwrap_or_default();
    let page_of: HashMap<u32, usize> = pages.iter().enumerate().map(|(index, page)| (page.obj.num, index)).collect();
    let mut annotations: Option<HashMap<u32, usize>> = None;
    let mut owners: Vec<AttachmentOwner> = Vec::new();
    owners.extend(trailer_owns.then_some(AttachmentOwner::Trailer));
    for at in found {
        if Some(at) == tree {
            // The name tree itself: another key names a removed specification, or holds a
            // specification written in the tree (no object of its own) with the same file.
            owners.extend(
                kept.iter()
                    .filter(|(_, value)| match target(doc, value) {
                        Some(spec) => specs.contains(&spec.num),
                        None => refers_to(value, &passed),
                    })
                    .map(|(k, _)| AttachmentOwner::Attachment(PdfString::literal(k.clone()).to_text())),
            );
        } else if let Some(keys) = kept_specs.get(&at.num) {
            owners.extend(keys.iter().cloned().map(AttachmentOwner::Attachment));
        } else if Some(at) == root {
            owners.push(AttachmentOwner::Document);
        } else if let Some(&page) = page_of.get(&at.num) {
            owners.push(AttachmentOwner::Page(page));
        } else {
            let on_page = annotations.get_or_insert_with(|| annotation_pages(doc, &pages)).get(&at.num);
            owners.push(match on_page {
                Some(&page) => AttachmentOwner::Annotation { page, object: at },
                None => AttachmentOwner::Object(at),
            });
        }
    }
    let rank = |owner: &AttachmentOwner| match owner {
        AttachmentOwner::Attachment(_) => (0, 0, 0),
        AttachmentOwner::Document => (1, 0, 0),
        AttachmentOwner::Page(page) => (2, *page, 0),
        AttachmentOwner::Annotation { page, object } => (3, *page, object.num),
        AttachmentOwner::Object(object) => (4, 0, object.num),
        AttachmentOwner::Trailer => (5, 0, 0),
    };
    owners.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| attachment_name(a).cmp(attachment_name(b))));
    owners.dedup();
    // Still in the document, and nothing found names it: not known.
    Ok((!owners.is_empty()).then_some(owners))
}

/// The key of an attachment that owns the file, to list several in one order.
fn attachment_name(owner: &AttachmentOwner) -> &str {
    match owner {
        AttachmentOwner::Attachment(key) => key,
        _ => "",
    }
}

/// Whether `object` holds, directly or inside its arrays and dictionaries, a reference to one
/// of the object numbers `wanted`. Other objects are not followed.
fn refers_to(object: &Object, wanted: &HashSet<u32>) -> bool {
    let mut open = vec![object];
    while let Some(next) = open.pop() {
        match next {
            Object::Ref(r) if wanted.contains(&r.num) => return true,
            Object::Array(items) => open.extend(items),
            Object::Dict(d) => open.extend(d.iter().map(|(_, value)| value)),
            Object::Stream(s) => open.extend(s.dict.iter().map(|(_, value)| value)),
            _ => {}
        }
    }
    false
}

/// Adds the `/EF` dictionaries `object` names by reference, wherever in it a file specification
/// is written.
fn embedded_dictionaries(object: &Object, into: &mut HashSet<u32>) {
    let mut open = vec![object];
    while let Some(next) = open.pop() {
        let dict = match next {
            Object::Array(items) => {
                open.extend(items);
                continue;
            }
            Object::Dict(d) => d,
            Object::Stream(s) => &s.dict,
            _ => continue,
        };
        into.extend(dict.reference(b"EF").map(|r| r.num));
        open.extend(dict.iter().map(|(_, value)| value));
    }
}

/// The page (0-based) each annotation is on, by the annotation's object number.
fn annotation_pages(doc: &Document, pages: &[crate::PageRef]) -> HashMap<u32, usize> {
    let mut out = HashMap::new();
    for (index, page) in pages.iter().enumerate() {
        let Some(annots) = doc.get(page.obj).as_dict().and_then(|p| p.get(b"Annots")).map(|a| doc.resolve(a)) else { continue };
        let Some(annots) = annots.as_array() else { continue };
        for annot in annots {
            if let Some(r) = target(doc, annot) {
                out.entry(r.num).or_insert(index);
            }
        }
    }
    out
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
