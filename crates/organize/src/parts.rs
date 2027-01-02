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
//! What the tree does not say is not made up. A dictionary whose `/Type` is another type is no
//! part and stays as it is, in the list that holds it too. A leaf whose `/Start` is no page of
//! the document stays as it is. A leaf whose `/End` is there and is no page (a null, which a
//! full save writes for a reference that led nowhere, is one) has a range that is not known
//! past its start: while the start survives it is left alone; when the start is
//! deleted, the `/Start` moves to the first surviving page that names the part back, and the
//! part goes only when no surviving page does. An array of `/DParts` held as an object and
//! listed more than once is read once, and gets the same answer wherever it is listed.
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

/// What became of an array of `/DParts` held as an object of its own. It is read once: listed
/// again, it gets the answer it got.
#[derive(Clone, Copy)]
enum Seen {
    /// Being read: reached again from below. Left as it is where it is reached.
    Open,
    /// A part's whole list, with what became of the part that holds it.
    List(Fate),
    /// One array of children in a list.
    Group(Group),
}

/// What becomes of one array of children in a part's list.
#[derive(Clone, Copy)]
enum Group {
    /// Every child stays; `false` for an array that had none.
    Whole(bool),
    /// Some children went and some stay.
    Fewer,
    /// Every child went: the array leaves the list.
    Empty,
}

/// What became of one entry of a list, with the children that stay when it is an array written
/// in the list itself that lost some.
type Kept = (Group, Option<Vec<Object>>);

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
        arrays: HashMap::new(),
        named_back: None,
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
    /// The arrays held as objects that were reached, each with what became of it.
    arrays: HashMap<ObjRef, Seen>,
    /// The first surviving page that names each part back (`/DPart`); made when first asked for.
    named_back: Option<HashMap<ObjRef, usize>>,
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
            // Not a part: left as it is. A dictionary that says it is something else is none.
            None => Fate::Stays,
            Some(dict) if self.another_type(dict) => Fate::Stays,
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

    /// The dictionary has a `/Type` and it is not `/DPart`. One with no `/Type` is read as a part.
    fn another_type(&self, dict: &Dict) -> bool {
        match dict.get(b"Type").map(|kind| self.doc.resolve(kind)).as_deref() {
            None | Some(Object::Null) => false,
            Some(kind) => kind.as_name() != Some(b"DPart"),
        }
    }

    /// A leaf: its range is the pages from `/Start` to `/End` (the start alone without an
    /// `/End`; the same pages when the two are the wrong way round).
    fn leaf(&mut self, part: ObjRef, dict: &Dict) -> Fate {
        let page = |key: &[u8]| dict.reference(key).and_then(|r| self.index.get(&final_ref(self.doc, r)).copied());
        // A start that is no page of the document was broken before, and is not made up here.
        let Some(start) = page(b"Start") else { return Fate::Stays };
        let end = match (dict.contains(b"End"), page(b"End")) {
            (false, _) => start,
            (true, Some(end)) => end,
            // An end that is there and is no page is not an end left out. A null is one too: a
            // full save writes it where a reference led to no object.
            (true, None) => return self.leaf_without_a_known_end(part, start),
        };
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

    /// A leaf whose `/End` is no page of the document: how far its range goes is not known, and
    /// its `/End` is not written. While its first page survives, nothing changes. When that
    /// page is deleted, the start moves to the first surviving page that names the part back:
    /// that page is the part's by the file's own word. With no such page the part has no page
    /// left that the file gives it, and goes.
    fn leaf_without_a_known_end(&mut self, part: ObjRef, start: usize) -> Fate {
        if self.next_kept.get(start).copied().flatten() == Some(start) {
            return Fate::Stays;
        }
        let (doc, pages, next_kept) = (self.doc, self.pages, &self.next_kept);
        let named_back = self.named_back.get_or_insert_with(|| {
            let mut first = HashMap::new();
            // The dictionaries in `pages` hold what a page inherits, not its own entries.
            for (index, (page, _)) in pages.iter().enumerate() {
                if next_kept.get(index).copied().flatten() == Some(index)
                    && let Some(named) = doc.get(*page).as_dict().and_then(|p| p.reference(b"DPart"))
                {
                    first.entry(final_ref(doc, named)).or_insert(index);
                }
            }
            first
        });
        let Some((new_start, _)) = named_back.get(&part).and_then(|index| pages.get(*index)) else { return Fate::Gone };
        self.changes.push(Change::Range { part, start: *new_start, end: None });
        Fate::Stays
    }

    /// A part with children: `/DParts` is an array of arrays of references to them. A child
    /// that goes leaves its array, an array that empties leaves the list, and a part whose list
    /// empties goes. Entries that are no parts stay as they are. A list held as an object that
    /// another part holds too was read for that part, and this one gets the same answer.
    fn children(&mut self, part: ObjRef, list: &Object, depth: usize) -> Result<Fate, OrganizeError> {
        match list {
            Object::Array(outer) => self.list(part, None, outer, depth),
            Object::Ref(r) => {
                let at = final_ref(self.doc, *r);
                match self.arrays.get(&at) {
                    Some(Seen::List(fate)) => return Ok(*fate),
                    // Being read, or read as an array of children: left as it is.
                    Some(_) => return Ok(Fate::Stays),
                    None => {}
                }
                let held = self.doc.get(at);
                let Some(outer) = held.as_array() else { return Ok(Fate::Stays) };
                self.arrays.insert(at, Seen::Open);
                let fate = self.list(part, Some(at), outer, depth)?;
                self.arrays.insert(at, Seen::List(fate));
                Ok(fate)
            }
            _ => Ok(Fate::Stays),
        }
    }

    /// A part's list of arrays of children, held in the part (`at` is `None`) or as an object.
    fn list(&mut self, part: ObjRef, at: Option<ObjRef>, outer: &[Object], depth: usize) -> Result<Fate, OrganizeError> {
        let mark = self.changes.len();
        let mut left = Vec::with_capacity(outer.len());
        let (mut changed, mut any_left) = (false, false);
        for item in outer {
            self.count()?;
            match self.group(item, depth)? {
                // No array of children, or one that could not be read here: it stays.
                None => {
                    any_left = true;
                    left.push(item.clone());
                }
                Some((Group::Whole(any), _)) => {
                    any_left |= any;
                    left.push(item.clone());
                }
                Some((Group::Empty, _)) => changed = true,
                Some((Group::Fewer, staying)) => {
                    changed = true;
                    any_left = true;
                    // Held as an object, it is written where it is and the list names it still.
                    left.push(staying.map_or_else(|| item.clone(), Object::Array));
                }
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
        self.changes.push(match at {
            Some(at) => Change::Array { at, items: left },
            None => Change::Children { part, list: left },
        });
        Ok(Fate::Stays)
    }

    /// What becomes of one entry of a part's list: an array of children, direct (then with the
    /// children that stay, when some go) or held as an object (then written where it is, once,
    /// and answered from what was found wherever it is listed again). `None` for what is no
    /// array, and for an array object reached while it is being read or read as a whole list.
    fn group(&mut self, item: &Object, depth: usize) -> Result<Option<Kept>, OrganizeError> {
        match item {
            Object::Array(children) => Ok(Some(match self.staying(children, depth)? {
                None => (Group::Whole(!children.is_empty()), None),
                Some(staying) if staying.is_empty() => (Group::Empty, None),
                Some(staying) => (Group::Fewer, Some(staying)),
            })),
            Object::Ref(r) => {
                let at = final_ref(self.doc, *r);
                match self.arrays.get(&at) {
                    Some(Seen::Group(group)) => return Ok(Some((*group, None))),
                    Some(_) => return Ok(None),
                    None => {}
                }
                let held = self.doc.get(at);
                let Some(children) = held.as_array() else { return Ok(None) };
                self.arrays.insert(at, Seen::Open);
                let group = match self.staying(children, depth)? {
                    None => Group::Whole(!children.is_empty()),
                    Some(staying) if staying.is_empty() => Group::Empty,
                    Some(staying) => {
                        self.changes.push(Change::Array { at, items: staying });
                        Group::Fewer
                    }
                };
                self.arrays.insert(at, Seen::Group(group));
                Ok(Some((group, None)))
            }
            _ => Ok(None),
        }
    }

    /// The children of one array that stay, when some go; `None` when they all stay.
    fn staying(&mut self, children: &[Object], depth: usize) -> Result<Option<Vec<Object>>, OrganizeError> {
        let mut staying = Vec::new();
        let mut all = true;
        for (index, entry) in children.iter().enumerate() {
            self.count()?;
            let fate = match entry {
                Object::Ref(child) => self.part(final_ref(self.doc, *child), depth + 1)?,
                _ => Fate::Stays,
            };
            if fate == Fate::Gone {
                if all {
                    all = false;
                    staying.extend(children.iter().take(index).cloned());
                }
            } else if !all {
                staying.push(entry.clone());
            }
        }
        Ok((!all).then_some(staying))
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
