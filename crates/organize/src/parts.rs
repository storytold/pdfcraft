//! Document parts (`/DPartRoot`, ISO 32000-2 §14.12) through a page deletion.
//!
//! A leaf part names the first and last page of its range (`/Start`, `/End`), and each page in
//! the range names the part back (`/DPart`). Deleting a page a range starts or ends on would
//! leave the part naming an object that is gone. So, of the parts the deletion reaches:
//!
//! - a leaf spans the pages it had that survive, from the first to the last of them;
//! - a leaf with no page left goes from its parent's `/DParts`; an array there that empties goes
//!   with it, and so does a parent left with no child, up to the root, which takes the catalog's
//!   `/DPartRoot` along;
//! - a surviving page that named a part that went (only a malformed file has one) loses that
//!   `/DPart`.
//!
//! Only `/Start`, `/End` and `/DParts` are written, and only in parts the deletion reaches:
//! `/DPM`, `/AF`, `/Metadata`, `/Parent` and any other entry stay as they are. Moving,
//! duplicating and inserting pages do not come through here.
//!
//! The tree is read whole, within limits, before the document is changed: [`plan`] changes
//! nothing and can refuse, [`Plan::apply`] then writes what was planned.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::{OrganizeError, final_ref};

/// How deep parts may nest. The standard's own examples have three or four levels.
const MAX_DEPTH: usize = 64;

/// How many entries of `/DParts` arrays are read, each part and each array once.
const MAX_ENTRIES: usize = 4_000_000;

/// What a page deletion does to the part tree (see the module).
pub(crate) struct Plan {
    changes: Vec<Change>,
    /// The parts that lost every page, and the parents that lost every child.
    gone: HashSet<ObjRef>,
    /// The root part went: the catalog's `/DPartRoot` goes with it.
    no_tree: bool,
}

enum Change {
    /// A leaf's new range; `end` only when the part had an `/End`.
    Range { part: ObjRef, start: ObjRef, end: Option<ObjRef> },
    /// A part's `/DParts`, held in its own dictionary.
    Children { part: ObjRef, list: Vec<Object> },
    /// An array of `/DParts` held as an object of its own: the list, or one array inside it.
    Array { at: ObjRef, items: Vec<Object> },
}

/// What becomes of a part.
#[derive(Clone, Copy, PartialEq)]
enum Fate {
    /// Being read: reached again from below, it is its own ancestor.
    Open,
    Stays,
    Gone,
}

/// Read the part tree and work out what deleting the pages at `deleted` (indices into `pages`,
/// the document's pages in order) does to it. `None` when the document has no part tree, or
/// none that can be followed from the catalog. The document is not changed.
///
/// # Errors
///
/// When the tree nests deeper or lists more entries than the limits allow: it cannot be kept
/// true, so the deletion is refused before it starts.
pub(crate) fn plan(doc: &Document, pages: &[(ObjRef, Dict)], deleted: &[usize]) -> Result<Option<Plan>, OrganizeError> {
    let Some(root) = root_part(doc) else { return Ok(None) };
    let mut is_deleted = vec![false; pages.len()];
    for &index in deleted {
        if let Some(flag) = is_deleted.get_mut(index) {
            *flag = true;
        }
    }
    // The nearest surviving page at or after each page, and at or before it.
    let mut next_kept: Vec<Option<usize>> = vec![None; pages.len()];
    let mut prev_kept: Vec<Option<usize>> = vec![None; pages.len()];
    let mut last = None;
    for ((index, gone), slot) in is_deleted.iter().enumerate().zip(prev_kept.iter_mut()) {
        if !gone {
            last = Some(index);
        }
        *slot = last;
    }
    last = None;
    for ((index, gone), slot) in is_deleted.iter().enumerate().zip(next_kept.iter_mut()).rev() {
        if !gone {
            last = Some(index);
        }
        *slot = last;
    }
    let mut reader = Reader {
        doc,
        pages,
        index: pages.iter().enumerate().map(|(index, (page, _))| (*page, index)).collect(),
        next_kept,
        prev_kept,
        fates: HashMap::new(),
        arrays: HashSet::new(),
        entries: 0,
        changes: Vec::new(),
        gone: HashSet::new(),
    };
    let no_tree = reader.part(root, 0)? == Fate::Gone;
    if no_tree {
        reader.gone.insert(root);
    }
    Ok(Some(Plan { changes: reader.changes, gone: reader.gone, no_tree }))
}

/// The root part: the catalog's `/DPartRoot`, then its `/DPartRootNode`.
fn root_part(doc: &Document) -> Option<ObjRef> {
    let catalog = doc.get(doc.root()?);
    let tree = doc.resolve(catalog.as_dict()?.get(b"DPartRoot")?);
    let node = tree.as_dict()?.reference(b"DPartRootNode")?;
    Some(final_ref(doc, node))
}

struct Reader<'a> {
    doc: &'a Document,
    pages: &'a [(ObjRef, Dict)],
    index: HashMap<ObjRef, usize>,
    next_kept: Vec<Option<usize>>,
    prev_kept: Vec<Option<usize>>,
    fates: HashMap<ObjRef, Fate>,
    /// Arrays held as objects that were read: one listed again is not read again.
    arrays: HashSet<ObjRef>,
    entries: usize,
    changes: Vec<Change>,
    gone: HashSet<ObjRef>,
}

impl Reader<'_> {
    fn part(&mut self, part: ObjRef, depth: usize) -> Result<Fate, OrganizeError> {
        if let Some(fate) = self.fates.get(&part) {
            return Ok(*fate);
        }
        if depth > MAX_DEPTH {
            return Err(OrganizeError::Invalid(format!(
                "the document's parts are nested more than {MAX_DEPTH} deep, so they could not be kept true; no page was deleted"
            )));
        }
        self.fates.insert(part, Fate::Open);
        let held = self.doc.get(part);
        let fate = match held.as_dict() {
            // Not a part: left as it is.
            None => Fate::Stays,
            Some(dict) => match dict.get(b"DParts") {
                Some(children) => self.children(part, children, depth)?,
                None => self.leaf(part, dict),
            },
        };
        self.fates.insert(part, fate);
        if fate == Fate::Gone {
            self.gone.insert(part);
        }
        Ok(fate)
    }

    /// A leaf: its range is the pages from `/Start` to `/End` (the start alone without an
    /// `/End`; the same pages when the two are the wrong way round).
    fn leaf(&mut self, part: ObjRef, dict: &Dict) -> Fate {
        let page = |key: &[u8]| dict.reference(key).and_then(|r| self.index.get(&final_ref(self.doc, r)).copied());
        // A start that is no page of the document was broken before, and is not made up here.
        let Some(start) = page(b"Start") else { return Fate::Stays };
        let end = page(b"End").unwrap_or(start);
        let (first, last) = (start.min(end), start.max(end));
        let nearest = |kept: &[Option<usize>], at: usize| kept.get(at).copied().flatten();
        let kept = nearest(&self.next_kept, first).filter(|kept| *kept <= last).zip(nearest(&self.prev_kept, last));
        let Some((new_first, new_last)) = kept else { return Fate::Gone };
        if (new_first, new_last) != (first, last)
            && let (Some((new_start, _)), Some((new_end, _))) = (self.pages.get(new_first), self.pages.get(new_last))
        {
            let end = dict.contains(b"End").then_some(*new_end);
            self.changes.push(Change::Range { part, start: *new_start, end });
        }
        Fate::Stays
    }

    /// A part with children: `/DParts` is an array of arrays of references to them. A child
    /// that goes leaves its array, an array that empties leaves the list, and a part whose list
    /// empties goes. Entries that are no parts, and what was already read, stay as they are.
    fn children(&mut self, part: ObjRef, list: &Object, depth: usize) -> Result<Fate, OrganizeError> {
        let Some((list_at, outer)) = self.array(list) else { return Ok(Fate::Stays) };
        let mark = self.changes.len();
        let mut left = Vec::with_capacity(outer.len());
        let (mut changed, mut any_left) = (false, false);
        for item in &outer {
            self.count()?;
            let Some((inner_at, inner)) = self.array(item) else {
                any_left = true;
                left.push(item.clone());
                continue;
            };
            let mut staying = Vec::with_capacity(inner.len());
            for entry in &inner {
                self.count()?;
                let fate = match entry {
                    Object::Ref(child) => self.part(final_ref(self.doc, *child), depth + 1)?,
                    _ => Fate::Stays,
                };
                if fate != Fate::Gone {
                    staying.push(entry.clone());
                }
            }
            if staying.len() == inner.len() {
                any_left |= !inner.is_empty();
                left.push(item.clone());
                continue;
            }
            changed = true;
            if staying.is_empty() {
                continue;
            }
            any_left = true;
            match inner_at {
                Some(at) => {
                    self.changes.push(Change::Array { at, items: staying });
                    left.push(item.clone());
                }
                None => left.push(Object::Array(staying)),
            }
        }
        if !changed {
            return Ok(Fate::Stays);
        }
        if !any_left {
            // Nothing written for a part that goes, nor for the arrays under it.
            self.changes.truncate(mark);
            return Ok(Fate::Gone);
        }
        self.changes.push(match list_at {
            Some(at) => Change::Array { at, items: left },
            None => Change::Children { part, list: left },
        });
        Ok(Fate::Stays)
    }

    /// An array, direct or held as an object (then with where it is). `None` for what is no
    /// array, and for an array object already read.
    fn array(&mut self, value: &Object) -> Option<(Option<ObjRef>, Vec<Object>)> {
        match value {
            Object::Array(items) => Some((None, items.clone())),
            Object::Ref(r) => {
                let at = final_ref(self.doc, *r);
                let items = self.doc.get(at).as_array().cloned()?;
                self.arrays.insert(at).then_some((Some(at), items))
            }
            _ => None,
        }
    }

    fn count(&mut self) -> Result<(), OrganizeError> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(OrganizeError::Invalid(format!(
                "the document's parts list more than {MAX_ENTRIES} entries, so they could not be kept true; no page was deleted"
            )));
        }
        Ok(())
    }
}

impl Plan {
    /// Write the plan. `kept` is the pages that stay.
    pub(crate) fn apply(self, doc: &mut Document, kept: &[(ObjRef, Dict)]) -> Result<(), OrganizeError> {
        for change in self.changes {
            match change {
                Change::Range { part, start, end } => doc.update_dict(part, |d| {
                    d.set(b"Start".to_vec(), Object::Ref(start));
                    if let Some(end) = end {
                        d.set(b"End".to_vec(), Object::Ref(end));
                    }
                })?,
                Change::Children { part, list } => doc.update_dict(part, |d| d.set(b"DParts".to_vec(), Object::Array(list)))?,
                Change::Array { at, items } => doc.set_existing(at, Object::Array(items))?,
            }
        }
        if self.no_tree
            && let Some(root) = doc.root()
        {
            doc.update_dict(root, |catalog| {
                catalog.remove(b"DPartRoot");
            })?;
        }
        if self.gone.is_empty() {
            return Ok(());
        }
        for (page, _) in kept {
            let names_a_gone_part =
                doc.get(*page).as_dict().and_then(|p| p.reference(b"DPart")).is_some_and(|part| self.gone.contains(&final_ref(doc, part)));
            if names_a_gone_part {
                doc.update_dict(*page, |p| {
                    p.remove(b"DPart");
                })?;
            }
        }
        Ok(())
    }
}
