//! Content streams an earlier edit or redaction replaced, which a tag still names (#10953).
//!
//! Changing a page's text writes new content streams for the page. A marked-content reference
//! (`/MCR`) that named the old one in `/Stm` goes on naming it, so a full save keeps it, with
//! every word it had. Nothing else says whose content it was, so the tag is what is read here.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::RedactError;
use crate::interp::chain;
use crate::originals::MAX_DIRECT_DEPTH;
use crate::tags::{MAX_STRUCT_REFS, inherited_page, kids_of, over_budget, tree_node_entries};

/// The object numbers of the streams that an `/MCR` for one of `pages` (object numbers) names in
/// `/Stm` though they are not in `known`, the streams pages list in `/Contents` and those the
/// caller deals with itself; with every object on the way to one that is only a reference to the
/// next. `reachable` is what a full save writes.
///
/// A stream that says it is something else than page content is left out: `/Stm` is meant for
/// those. That is one with a `/Subtype` (a form XObject), or with the `/BBox` every form, pattern
/// cell and appearance has.
///
/// Whose content a stream was is the page of the `/MCR`s naming it. One that names no page, and is
/// in no element that has one, counts as one of `pages`: its stream can't be told from theirs.
///
/// # Errors
///
/// [`RedactError::Tags`] when an `/MCR`'s page can't be found, as when tags are cleaned: the
/// structure tree is too large to walk, or an element's ancestry too deep or a loop. The tree is
/// walked only when some `/MCR` that names such a stream doesn't give its page itself.
/// [`RedactError::TooDeep`] for an object nested past [`MAX_DIRECT_DEPTH`].
pub(crate) fn find(doc: &Document, reachable: &HashSet<u32>, pages: &HashSet<u32>, known: &HashSet<u32>) -> Result<HashSet<u32>, RedactError> {
    find_within(doc, reachable, pages, known, MAX_STRUCT_REFS)
}

/// [`find`], visiting at most `limit` structure-tree references.
pub(crate) fn find_within(
    doc: &Document,
    reachable: &HashSet<u32>,
    pages: &HashSet<u32>,
    known: &HashSet<u32>,
    limit: usize,
) -> Result<HashSet<u32>, RedactError> {
    let mut found = Found { doc, pages, known, named: HashMap::new(), on_pages: HashMap::new(), ours: HashSet::new(), others: HashSet::new() };
    let mut unplaced = false;
    for &num in reachable {
        found.read(&doc.get(ObjRef::new(num, doc.generation(num))), &mut unplaced, 0)?;
    }
    if unplaced {
        found.walk(limit)?;
    }
    let Found { named, ours, others, .. } = found;
    let old = |stream: &u32| ours.contains(stream) || !others.contains(stream);
    Ok(named.into_iter().filter(|(_, stream)| stream.as_ref().is_some_and(old)).flat_map(|(r, _)| chain(doc, r)).map(|r| r.num).collect())
}

struct Found<'a> {
    doc: &'a Document,
    pages: &'a HashSet<u32>,
    known: &'a HashSet<u32>,
    /// For each `/Stm` met, the stream it leads to if that is one [`find`] looks for. Many
    /// references can name one stream, and reading a large one again can parse it again.
    named: HashMap<ObjRef, Option<u32>>,
    /// For each `/Pg` met, whether it is one of `pages`.
    on_pages: HashMap<ObjRef, bool>,
    /// Streams an `/MCR` for one of `pages` names, and those one for another page names.
    ours: HashSet<u32>,
    others: HashSet<u32>,
}

impl Found<'_> {
    /// The stream `d` names, if `d` is an `/MCR` and the stream one [`find`] looks for.
    fn stream(&mut self, d: &Dict) -> Option<u32> {
        let stm = d.get(b"Stm").and_then(Object::as_ref).filter(|_| d.contains(b"MCID"))?;
        let (doc, known) = (self.doc, self.known);
        *self.named.entry(stm).or_insert_with(|| {
            let end = chain(doc, stm).last().copied()?;
            let old = matches!(&*doc.get(end), Object::Stream(s) if !s.dict.contains(b"Subtype") && !s.dict.contains(b"BBox"));
            (old && !known.contains(&end.num)).then_some(end.num)
        })
    }

    /// Notes that an `/MCR` on `page` names `stream`.
    fn place(&mut self, stream: u32, page: Option<ObjRef>) {
        let (doc, pages) = (self.doc, self.pages);
        let ours = page.is_none_or(|p| *self.on_pages.entry(p).or_insert_with(|| chain(doc, p).iter().any(|p| pages.contains(&p.num))));
        if ours { &mut self.ours } else { &mut self.others }.insert(stream);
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
