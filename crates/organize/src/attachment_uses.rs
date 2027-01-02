//! What else in a document still uses a document-level attachment's file, so removing the
//! attachment would leave it pointing at a file that is gone.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use pdfcraft_cos::{Document, ObjRef, Object, PdfString};

use crate::OrganizeError;
use crate::attachment_clip::find_unique;
use crate::attachments::entries;

/// The most objects one check reads; a larger document is refused as unchecked.
const MAX_OBJECTS: usize = 1_000_000;
/// The most uses [`describe_uses`] names before counting the rest.
const MAX_NAMED: usize = 5;

/// One place that still uses an attachment's file specification or its embedded stream.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttachmentUse {
    /// The catalog (its `/AF` list of associated files).
    Catalog,
    /// A page, by 1-based number (its `/AF`).
    Page(usize),
    /// An annotation, by the 1-based number of its page (a file attachment's `/FS`, its `/AF`).
    Annotation { page: usize },
    /// Another entry of the attachments name tree, by its key, naming the same file.
    Attachment(String),
    /// Any other object, by object number (an XObject, structure element, property list, action…).
    Other(u32),
}

impl fmt::Display for AttachmentUse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Catalog => f.write_str("the catalog (/AF)"),
            Self::Page(n) => write!(f, "page {n}"),
            Self::Annotation { page } => write!(f, "an annotation on page {page}"),
            Self::Attachment(key) => write!(f, "the attachment {key:?}"),
            Self::Other(n) => write!(f, "object {n}"),
        }
    }
}

/// `uses` as a list for a message: the first few, then how many more.
pub fn describe_uses(uses: &[AttachmentUse]) -> String {
    let named: Vec<String> = uses.iter().take(MAX_NAMED).map(ToString::to_string).collect();
    let more = uses.len().saturating_sub(MAX_NAMED);
    if more == 0 { named.join(", ") } else { format!("{}, and {more} more", named.join(", ")) }
}

/// Everything reachable from the trailer that refers to the file specification of the attachment
/// filed under `key`, or to its embedded stream, other than the attachment's own name-tree entry
/// and the specification's own `/EF`. Empty when nothing else uses the file. The document is not
/// changed.
///
/// An object that nothing reachable refers to is not looked at. Refused, so a caller never treats
/// "could not check" as "unused": no such attachment, a key that more than one entry carries, an
/// object that cannot be read, or a document with more than a million reachable objects.
pub fn attachment_uses(doc: &Document, key: &str) -> Result<Vec<AttachmentUse>, OrganizeError> {
    let (own_key, value) = find_unique(doc, key)?;
    let mut targets: HashSet<ObjRef> = HashSet::new();
    let mut skip = tree_nodes(doc);
    if let Object::Ref(r) = &value {
        targets.insert(*r);
    }
    let (holder, streams) = embedded_files(doc, &value);
    targets.extend(holder);
    targets.extend(streams);
    let mut found: BTreeSet<AttachmentUse> = BTreeSet::new();
    for (k, v) in entries(doc) {
        let (holder, streams) = embedded_files(doc, &v);
        let spec = if let Object::Ref(r) = &v { Some(*r) } else { None };
        if k != own_key && spec.iter().chain(&holder).chain(&streams).any(|r| targets.contains(r)) {
            found.insert(AttachmentUse::Attachment(PdfString::literal(k).to_text()));
        }
        skip.extend(spec.iter().chain(&holder).map(|r| r.num));
    }
    let mut walk = Walk { doc, targets: &targets, skip, owners: owners(doc), found };
    walk.run()?;
    Ok(walk.found.into_iter().collect())
}

/// The `/EF` dictionary of the file specification `value` when it is indirect, and every embedded
/// stream it names.
fn embedded_files(doc: &Document, value: &Object) -> (Option<ObjRef>, Vec<ObjRef>) {
    let spec = doc.resolve(value);
    let Some(ef) = spec.as_dict().and_then(|s| s.get(b"EF")) else { return (None, Vec::new()) };
    let holder = if let Object::Ref(r) = ef { Some(*r) } else { None };
    let files = doc.resolve(ef);
    let streams = files.as_dict().into_iter().flat_map(|d| d.iter()).filter_map(|(_, v)| if let Object::Ref(r) = v { Some(*r) } else { None });
    (holder, streams.collect())
}

/// The numbers of the objects that make up the `/EmbeddedFiles` name tree: its root, `/Kids` and
/// the arrays that hold them and the entries.
fn tree_nodes(doc: &Document) -> HashSet<u32> {
    let mut nodes = HashSet::new();
    let Some(root) = doc.root() else { return nodes };
    let catalog = doc.get(root);
    let names = catalog.as_dict().and_then(|c| c.get(b"Names")).map(|n| doc.resolve(n));
    let Some(top) = names.as_deref().and_then(Object::as_dict).and_then(|n| n.get(b"EmbeddedFiles")) else { return nodes };
    let mut pending = vec![top.clone()];
    while let Some(node) = pending.pop() {
        if let Object::Ref(r) = &node
            && (nodes.len() >= MAX_OBJECTS || !nodes.insert(r.num))
        {
            continue;
        }
        let node = doc.resolve(&node);
        let Some(dict) = node.as_dict() else { continue };
        for key in [b"Names".as_slice(), b"Kids".as_slice()] {
            if let Some(Object::Ref(r)) = dict.get(key) {
                nodes.insert(r.num);
            }
        }
        let kids = dict.get(b"Kids").map(|k| doc.resolve(k));
        // Only indirect kids are followed, so each is visited once.
        pending.extend(kids.as_deref().and_then(Object::as_array).into_iter().flatten().filter(|k| matches!(k, Object::Ref(_))).cloned());
    }
    nodes
}

/// Which object numbers are a page, an annotation, or a helper they own (an indirect `/AF`, an
/// annotation's `/FS`), so a use found there is named by its page. The catalog and its indirect
/// `/AF` belong to the catalog.
fn owners(doc: &Document) -> HashMap<u32, AttachmentUse> {
    let mut owners = HashMap::new();
    let mut claim = |r: ObjRef, by: AttachmentUse| {
        owners.entry(r.num).or_insert(by);
    };
    if let Some(root) = doc.root() {
        claim(root, AttachmentUse::Catalog);
        if let Some(Object::Ref(af)) = doc.get(root).as_dict().and_then(|c| c.get(b"AF")) {
            claim(*af, AttachmentUse::Catalog);
        }
    }
    for (i, page) in pdfcraft_model::pages(doc).iter().enumerate() {
        let number = i.saturating_add(1);
        claim(page.obj, AttachmentUse::Page(number));
        if let Some(Object::Ref(af)) = page.dict.get(b"AF") {
            claim(*af, AttachmentUse::Page(number));
        }
        let annots = page.dict.get(b"Annots").map(|a| doc.resolve(a));
        for annot in annots.as_deref().and_then(Object::as_array).into_iter().flatten() {
            let Object::Ref(a) = annot else { continue };
            claim(*a, AttachmentUse::Annotation { page: number });
            let dict = doc.get(*a);
            for helper in [b"AF".as_slice(), b"FS".as_slice()] {
                if let Some(Object::Ref(h)) = dict.as_dict().and_then(|d| d.get(helper)) {
                    claim(*h, AttachmentUse::Annotation { page: number });
                }
            }
        }
    }
    owners
}

/// Every reference inside `o`, without following any: direct values, array elements and a
/// stream's dictionary (its data is not read). `embedded_tree` leaves `/EmbeddedFiles` values out.
fn refs_in(o: &Object, embedded_tree: bool, out: &mut Vec<ObjRef>) {
    let mut pending = vec![o];
    while let Some(o) = pending.pop() {
        match o {
            Object::Ref(r) => out.push(*r),
            Object::Array(a) => pending.extend(a.iter()),
            Object::Dict(d) => pending.extend(d.iter().filter(|(k, _)| !(embedded_tree && k.as_slice() == b"EmbeddedFiles")).map(|(_, v)| v)),
            Object::Stream(s) => pending.extend(s.dict.iter().filter(|(k, _)| !(embedded_tree && k.as_slice() == b"EmbeddedFiles")).map(|(_, v)| v)),
            _ => {}
        }
    }
}

struct Walk<'a> {
    doc: &'a Document,
    targets: &'a HashSet<ObjRef>,
    /// Objects whose references to the file are not uses: the name tree, its specifications and their `/EF`.
    skip: HashSet<u32>,
    owners: HashMap<u32, AttachmentUse>,
    found: BTreeSet<AttachmentUse>,
}

impl Walk<'_> {
    /// Visit each object reachable from the trailer once, noting those that refer to a target.
    fn run(&mut self) -> Result<(), OrganizeError> {
        let names_num = self.names_object();
        let root = self.doc.root().map(|r| r.num);
        let mut pending = Vec::new();
        refs_in(&Object::Dict(self.doc.trailer().clone()), false, &mut pending);
        let known: HashSet<u32> = self.doc.object_numbers().into_iter().collect();
        let mut seen: HashSet<ObjRef> = HashSet::new();
        while let Some(r) = pending.pop() {
            // A reference to an object the file does not have reads as null (ISO 32000-2 §7.3.10).
            if !known.contains(&r.num) || !seen.insert(r) {
                continue;
            }
            if seen.len() > MAX_OBJECTS {
                return Err(unchecked("the document has too many objects"));
            }
            self.doc.try_get(r.num).map_err(|e| unchecked(&format!("object {} could not be read: {e}", r.num)))?;
            let object = self.doc.get(r);
            let tree_holder = Some(r.num) == root || Some(r.num) == names_num;
            let mut inside = Vec::new();
            refs_in(&object, tree_holder, &mut inside);
            if !self.skip.contains(&r.num) && inside.iter().any(|i| self.targets.contains(i)) {
                let by = self.owners.get(&r.num).cloned().unwrap_or(AttachmentUse::Other(r.num));
                self.found.insert(by);
            }
            // Traversal follows everything, including the name tree, which reaches the specs.
            let mut all = Vec::new();
            refs_in(&object, false, &mut all);
            pending.extend(all);
        }
        Ok(())
    }

    /// The object number of the catalog's `/Names` dictionary when it is indirect.
    fn names_object(&self) -> Option<u32> {
        let root = self.doc.root()?;
        match self.doc.get(root).as_dict()?.get(b"Names") {
            Some(Object::Ref(r)) => Some(r.num),
            _ => None,
        }
    }
}

fn unchecked(why: &str) -> OrganizeError {
    OrganizeError::Invalid(format!("could not check whether the file is still used elsewhere in the document: {why}"))
}
