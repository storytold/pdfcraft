//! What else in a document still uses a document-level attachment's file. Taking the attachment
//! off the attachments list leaves what refers to the file without an attachment, and what opens
//! it by name (an embedded go-to link, a portfolio's initial file) with nothing to open.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use pdfcraft_cos::{Document, Object, PdfString};

use crate::OrganizeError;
use crate::attachment_clip::find_unique;
use crate::attachments::entries;

mod owners;
mod scan;
mod walk;

#[cfg(test)]
mod tests;

use owners::Owners;
pub(crate) use scan::chain;

/// The most objects one check reads; a larger document is refused as unchecked.
const MAX_OBJECTS: usize = 1_000_000;
/// The most uses [`describe_uses`] names before counting the rest.
const MAX_NAMED: usize = 5;

/// One place that still uses an attachment's file specification or its embedded stream, or opens
/// the file by its key.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttachmentUse {
    /// The catalog (its `/AF` list of associated files, a portfolio's `/Collection`).
    Catalog,
    /// A page, by 1-based number (its `/AF`).
    Page(usize),
    /// An annotation, by the 1-based number of its page (a file attachment's `/FS`, its `/AF`, an
    /// embedded go-to action).
    Annotation { page: usize },
    /// Another entry of the attachments name tree, by its key, naming the same file.
    Attachment(String),
    /// Any other object, by object number (an XObject, structure element, bookmark, action…).
    Other(u32),
}

impl fmt::Display for AttachmentUse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Catalog => f.write_str("the catalog"),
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
/// filed under `key`, or to its embedded stream, or opens it by `key` (an embedded go-to action
/// whose target is that child file, a portfolio's `/Collection /D`), other than the attachment's
/// own name-tree entry and what only that entry's specification reaches. Empty when nothing else
/// uses the file. The document is not changed.
///
/// Objects are matched by number. An object that nothing reachable refers to is not looked at.
/// Each object that uses the file is named once, by the first page that leads to it, so the list is
/// not every place. Not seen: a file name inside JavaScript, and an embedded go-to path that gets to
/// the file only after a parent or another attachment.
///
/// Refused, so a caller never treats "could not check" as "unused": no such attachment, a key that
/// more than one entry carries, an object that cannot be read, or a document with more than a
/// million reachable objects.
pub fn attachment_uses(doc: &Document, key: &str) -> Result<Vec<AttachmentUse>, OrganizeError> {
    uses_within(doc, key, MAX_OBJECTS)
}

/// [`attachment_uses`] reading at most `cap` objects.
fn uses_within(doc: &Document, key: &str, cap: usize) -> Result<Vec<AttachmentUse>, OrganizeError> {
    let (own_key, value) = find_unique(doc, key)?;
    let mut check = Check::new(doc, key, cap);
    check.take_own(&value);
    let mut found = BTreeSet::new();
    check.other_entries(&own_key, &mut found);
    if collection_opens(doc, key) {
        found.insert(AttachmentUse::Catalog);
    }
    check.walk(&mut found)?;
    Ok(found.into_iter().collect())
}

/// What one check knows about the attachment and the document.
struct Check<'a> {
    doc: &'a Document,
    key: &'a str,
    cap: usize,
    /// Objects a mention of which is a use: the attachment's specification, `/EF` and streams,
    /// and each object that is only a reference to the next.
    targets: HashSet<u32>,
    /// Objects whose mentions of the file are not uses: the name tree, the specifications and
    /// their `/EF`.
    skip: HashSet<u32>,
    /// The attachment's own specification: what only it reaches is not followed.
    own_spec: HashSet<u32>,
    /// The references inside the attachment's own specification when the tree holds it directly.
    own_edges: HashMap<u32, usize>,
    /// The name tree's own objects, and the catalog and `/Names`, which may hold it directly.
    tree: HashSet<u32>,
    tops: HashSet<u32>,
    owners: Owners,
    /// Whether each go-to target dictionary and each `/N` string held in an object of its own opens
    /// the file, so one that many links share is read once.
    opens: RefCell<HashMap<u32, bool>>,
}

impl<'a> Check<'a> {
    fn new(doc: &'a Document, key: &'a str, cap: usize) -> Self {
        let nodes = scan::tree_nodes(doc, cap);
        let tops: HashSet<u32> = doc.root().into_iter().map(|r| r.num).chain(scan::names_object(doc)).collect();
        Self {
            doc,
            key,
            cap,
            targets: HashSet::new(),
            skip: nodes.clone(),
            own_spec: HashSet::new(),
            own_edges: HashMap::new(),
            tree: nodes.into_iter().chain(tops.iter().copied()).collect(),
            tops,
            owners: owners::owners(doc),
            opens: RefCell::default(),
        }
    }

    /// Note the attachment's own specification `value`, its `/EF` and its embedded streams.
    fn take_own(&mut self, value: &Object) {
        let spec_chain = chain(self.doc, value);
        self.targets.extend(&spec_chain);
        self.skip.extend(&spec_chain);
        self.own_spec.extend(&spec_chain);
        let spec = self.doc.resolve(value);
        if let Some(ef) = spec.as_dict().and_then(|s| s.get(b"EF")) {
            let holder = chain(self.doc, ef);
            self.targets.extend(&holder);
            self.skip.extend(&holder);
            let files = self.doc.resolve(ef);
            for (_, v) in files.as_dict().into_iter().flat_map(|d| d.iter()) {
                self.targets.extend(chain(self.doc, v));
            }
        }
        if !matches!(value, Object::Ref(_)) {
            for r in scan::refs_in(value, false) {
                *self.own_edges.entry(r.num).or_default() += 1;
            }
        }
    }

    /// Other entries of the name tree that name the same file: any reference in their
    /// specification to a target. Every entry's specification and `/EF` are skipped by the walk.
    fn other_entries(&mut self, own_key: &[u8], found: &mut BTreeSet<AttachmentUse>) {
        let mut memo = Memo::default();
        for (k, v) in entries(self.doc) {
            let spec = self.doc.resolve(&v);
            self.skip.extend(chain(self.doc, &v));
            if let Some(ef) = spec.as_dict().and_then(|s| s.get(b"EF")) {
                self.skip.extend(chain(self.doc, ef));
            }
            if k != own_key && self.entry_uses_file(&v, &spec, &mut memo) {
                found.insert(AttachmentUse::Attachment(PdfString::literal(k).to_text()));
            }
        }
    }

    /// Whether the entry whose value is `v` (resolving to `spec`) refers to a target. Entries that
    /// share a specification or an `/EF` are read once.
    fn entry_uses_file(&self, v: &Object, spec: &Object, memo: &mut Memo) -> bool {
        let shared = if let Object::Ref(r) = v { Some(r.num) } else { None };
        if let Some(hit) = shared.and_then(|n| memo.specs.get(&n)) {
            return *hit;
        }
        let hit = chain(self.doc, v).iter().any(|n| self.targets.contains(n)) || self.finds(spec, false) || self.ef_streams_hit(spec, memo);
        if let Some(n) = shared {
            memo.specs.insert(n, hit);
        }
        hit
    }

    /// Whether an indirect `/EF` of `spec` names a target stream; a direct one was scanned with it.
    fn ef_streams_hit(&self, spec: &Object, memo: &mut Memo) -> bool {
        let Some(Object::Ref(holder)) = spec.as_dict().and_then(|s| s.get(b"EF")) else { return false };
        if let Some(hit) = memo.holders.get(&holder.num) {
            return *hit;
        }
        let hit = self.finds(&self.doc.resolve(&Object::Ref(*holder)), false);
        memo.holders.insert(holder.num, hit);
        hit
    }
}

#[derive(Default)]
struct Memo {
    specs: HashMap<u32, bool>,
    holders: HashMap<u32, bool>,
}

/// Whether a portfolio's `/Collection /D` names the file filed under `key` as its initial one.
fn collection_opens(doc: &Document, key: &str) -> bool {
    let Some(root) = doc.root() else { return false };
    let catalog = doc.get(root);
    let collection = catalog.as_dict().and_then(|c| c.get(b"Collection")).map(|c| doc.resolve(c));
    let initial = collection.as_deref().and_then(Object::as_dict).and_then(|c| c.get(b"D")).map(|d| doc.resolve(d));
    initial.as_deref().and_then(Object::as_string).is_some_and(|s| s.to_text() == key)
}

fn unchecked(why: &str) -> OrganizeError {
    OrganizeError::Invalid(format!("could not check whether the file is still used elsewhere in the document: {why}"))
}
