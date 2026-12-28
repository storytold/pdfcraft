//! Content streams an earlier edit or redaction replaced, which a tag still names (#10953).
//!
//! Changing a page's text writes new content streams for the page. A marked-content reference
//! (`/MCR`) that named the old one in `/Stm` goes on naming it, so a full save keeps it, with
//! every word it had. Nothing else says whose content it was, so the tag is what is read here.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::RedactError;
use crate::interp::chain;
use crate::originals::{MAX_DIRECT_DEPTH, page_contents};
use crate::tags::{MAX_STRUCT_REFS, inherited_page, kids_of, over_budget, tree_node_entries};

/// The streams an `/MCR` names in `/Stm` that no page lists in `/Contents`, with the pages whose
/// content they were ([`find`]).
#[derive(Default)]
pub(crate) struct OldContents {
    /// Each stream, by object number, with its own number and those of the objects on the way to it
    /// that are only a reference to the next.
    streams: HashMap<u32, HashSet<u32>>,
    /// The page (by object number) of each `/MCR` that names the stream: `None` for one that names
    /// no page and is in no element that has one.
    pages: HashMap<u32, HashSet<Option<u32>>>,
}

impl OldContents {
    /// The object numbers of the streams that were content of one of `pages` (object numbers), and
    /// of what stands for them. A stream whose page can't be told may have been theirs, so it counts.
    pub(crate) fn of(&self, pages: &HashSet<u32>) -> HashSet<u32> {
        let ours = |page: &Option<u32>| page.is_none_or(|p| pages.contains(&p));
        let old = self.streams.iter().filter(|(stream, _)| self.pages.get(stream).is_none_or(|named| named.iter().any(ours)));
        old.flat_map(|(_, numbers)| numbers).copied().collect()
    }
}

/// Finds the old content streams among `reachable`, what a full save writes. Before a page's tags
/// are cleaned: that can drop the one `/MCR` that says whose content a stream was, and something
/// else can still keep the stream.
///
/// A stream that says it is something else than page content is left out: `/Stm` is meant for
/// those. That is one with a `/Subtype` (a form XObject), or with the `/BBox` every form, pattern
/// cell and appearance has.
///
/// # Errors
///
/// [`RedactError::Tags`] when an `/MCR`'s page can't be found, as when tags are cleaned: the
/// structure tree is too large to walk, or an element's ancestry too deep or a loop. The tree is
/// walked only when some `/MCR` that names such a stream doesn't give its page itself.
/// [`RedactError::TooDeep`] for an object nested past [`MAX_DIRECT_DEPTH`].
pub(crate) fn find(doc: &Document, reachable: &HashSet<u32>) -> Result<OldContents, RedactError> {
    find_within(doc, reachable, MAX_STRUCT_REFS)
}

/// [`find`], visiting at most `limit` structure-tree references.
pub(crate) fn find_within(doc: &Document, reachable: &HashSet<u32>, limit: usize) -> Result<OldContents, RedactError> {
    let mut finding = Finding { doc, drawn: page_contents(doc), named: HashMap::new(), ends: HashMap::new(), found: OldContents::default() };
    let mut unplaced = false;
    for &num in reachable {
        finding.read(&doc.get(ObjRef::new(num, doc.generation(num))), &mut unplaced, 0)?;
    }
    if unplaced {
        finding.walk(limit)?;
    }
    Ok(finding.found)
}

struct Finding<'a> {
    doc: &'a Document,
    /// What pages list in `/Contents`.
    drawn: HashSet<u32>,
    /// For each `/Stm` met, the old stream it leads to, if it does. Many references can name one
    /// stream, and reading a large one again can parse it again.
    named: HashMap<ObjRef, Option<u32>>,
    /// The object each `/Pg` met leads to.
    ends: HashMap<ObjRef, u32>,
    found: OldContents,
}

impl Finding<'_> {
    /// The old stream `d` names, if `d` is an `/MCR` that names one.
    fn stream(&mut self, d: &Dict) -> Option<u32> {
        let stm = d.get(b"Stm").and_then(Object::as_ref).filter(|_| d.contains(b"MCID"))?;
        if let Some(&known) = self.named.get(&stm) {
            return known;
        }
        let chain = chain(self.doc, stm);
        let old = chain.last().map(|end| end.num).filter(|end| {
            let content = |s: &Stream| !s.dict.contains(b"Subtype") && !s.dict.contains(b"BBox");
            !self.drawn.contains(end) && matches!(&*self.doc.resolve(&Object::Ref(stm)), Object::Stream(s) if content(s))
        });
        if let Some(old) = old {
            self.found.streams.entry(old).or_default().extend(chain.iter().map(|r| r.num));
        }
        self.named.insert(stm, old);
        old
    }

    /// Notes that an `/MCR` on `page` names `stream`.
    fn place(&mut self, stream: u32, page: Option<ObjRef>) {
        let doc = self.doc;
        let page = page.map(|p| *self.ends.entry(p).or_insert_with(|| chain(doc, p).last().map_or(p.num, |end| end.num)));
        self.found.pages.entry(stream).or_default().insert(page);
    }

    /// Reads each `/MCR` in `object` that gives its own page; `unplaced` is set for one that
    /// doesn't.
    fn read(&mut self, object: &Object, unplaced: &mut bool, depth: usize) -> Result<(), RedactError> {
        if depth > MAX_DIRECT_DEPTH {
            return Err(RedactError::TooDeep);
        }
        match object {
            Object::Array(items) => items.iter().try_for_each(|item| self.read(item, unplaced, depth + 1)),
            Object::Dict(dict) | Object::Stream(Stream { dict, .. }) => {
                if let Some(stream) = self.stream(dict) {
                    match dict.get(b"Pg").and_then(Object::as_ref) {
                        Some(page) => self.place(stream, Some(page)),
                        None => *unplaced = true,
                    }
                }
                dict.iter().try_for_each(|(_, value)| self.read(value, unplaced, depth + 1))
            }
            _ => Ok(()),
        }
    }

    /// Walks the structure tree for the page each `/MCR` without a `/Pg` has from its element, as
    /// [`crate::tags::clean`] does: from `/K`, then the trees that can list an element `/K` doesn't.
    fn walk(&mut self, limit: usize) -> Result<(), RedactError> {
        let doc = self.doc;
        let root = doc.root().map(|r| doc.get(r)).and_then(|c| c.as_dict().and_then(|c| c.get(b"StructTreeRoot")).map(|s| doc.resolve(s)));
        let Some(root) = root.as_deref().and_then(Object::as_dict) else { return Ok(()) };
        let mut todo: Vec<(Object, Option<ObjRef>)> =
            [&b"IDTree"[..], b"ParentTree", b"K"].iter().filter_map(|key| root.get(key).cloned()).map(|k| (k, None)).collect();
        let mut seen = HashSet::new();
        let mut inherited = HashMap::new();
        let mut steps = 0usize;
        while let Some((k, pg)) = todo.pop() {
            if over_budget(&mut steps, todo.len(), limit) {
                return Err(RedactError::Tags);
            }
            if let Object::Ref(r) = &k
                && (!seen.insert(*r) || seen.len() > limit)
            {
                if seen.len() > limit {
                    return Err(RedactError::Tags);
                }
                continue;
            }
            match &*doc.resolve(&k) {
                Object::Array(items) => todo.extend(items.iter().map(|x| (x.clone(), pg))),
                Object::Dict(d) if d.contains(b"S") => {
                    let pg = match d.get(b"Pg").and_then(Object::as_ref).or(pg) {
                        Some(p) => Some(p),
                        None => inherited_page(doc, d, &mut inherited)?,
                    };
                    for kid in kids_of(doc, d) {
                        // Read under each element that lists it, so charged here.
                        if over_budget(&mut steps, todo.len(), limit) {
                            return Err(RedactError::Tags);
                        }
                        let stream = doc.resolve(&kid).as_dict().filter(|m| !m.contains(b"Pg")).and_then(|m| self.stream(m));
                        match stream {
                            Some(stream) => self.place(stream, pg),
                            None => todo.push((kid, pg)),
                        }
                    }
                }
                // A number or name tree node: its values may be elements.
                Object::Dict(d) => todo.extend(tree_node_entries(d).into_iter().map(|x| (x, pg))),
                _ => {}
            }
        }
        Ok(())
    }
}
