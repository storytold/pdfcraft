//! Carrying the sources' structure trees (tags) into a combined document (#7025).
//!
//! Combine copies each source's pages without their structure tree (see `copy`), so the copier
//! strips the keys that point into it. Here, once a source's pages are in, its tree follows them:
//! - each element is rebuilt in the destination with its `/P`, `/K` and `/Pg` pointing at the
//!   copies. Its other entries (`/S`, `/Alt`, `/ActualText`, `/A`, `/C`, `/Lang`, `/ID`…) are
//!   copied as they are, without following a reference to a page or to another part of the tree;
//! - content on a page that was not copied is not kept, nor is an element left with none of its
//!   content. When the whole source came along, an element that never listed any content stays,
//!   and one whose content can't be carried is left out, which counts as its tree cut off;
//! - the parent tree is rebuilt from the copied elements, with new keys. A copied page or form
//!   XObject gets `/StructParents`, a copied annotation or XObject named by an object reference
//!   gets `/StructParent`. Keys a copied form XObject brought along that the new tree doesn't
//!   use are removed, so they can't collide with the new ones;
//! - each source's top-level elements go, in order, under one `Document` element. A source's own
//!   top-level `Document` element becomes a `Part`, since documents don't nest. For interleaved
//!   files, elements spanning runs are split so each run's tags follow it (see [`runs`]);
//! - the role and class maps are merged (a role mapped to a name held indirectly counts by that
//!   name). Where two sources map the same role differently, the first source's entry stands,
//!   which changes what the later source's elements are, so the PDF/UA claim goes. It goes too
//!   when a source maps a role that another source's elements have without mapping it, since
//!   they would change meaning. A class the later source gives other attributes takes a new name
//!   (`Class-2`, …) and its elements' `/C` name that, so each keeps its own attributes;
//! - the files an element names (`/AF`) come only with a whole source, like its other attachments;
//! - the sources' namespaces (the root's `/Namespaces` and the elements' `/NS`) are listed in the
//!   combined root's `/Namespaces`. With any, the new `Document` is in the PDF 2.0 standard
//!   structure namespace. A source's `Document` in another namespace can't
//!   become a `Part` there, so the claim goes;
//! - an element whose ID an earlier element already has is given a
//!   new one (`ID-2`, …), and the table headers (`/Headers`) of its source that named the old ID,
//!   in its elements' attributes and its class map's, name the new one, so IDs stay unique across the combined tree;
//! - the document `/Lang` is the first tagged source's, unless a tagged source that brings
//!   elements has none, before or after it (the document would be read in that language): the
//!   document then has none, and every source with a language puts its own on its top-level
//!   elements that don't name one. Otherwise a later source in another language does so;
//! - `/MarkInfo` says `/Marked true` when a source's does, and `/Suspects true` and
//!   `/UserProperties true` when any source said so. No tree is written when no source brought an
//!   element.
//!
//! Extract Pages and Split carry one source's tree the same way into each part ([`Tags::single`]):
//! its top-level elements stay directly under the new tree root, with no `Document` element
//! added, so a part's tree is the source's, cut down to the elements with content on its pages.
//! Split makes many parts of one source, so it first reads which pages each element's content is
//! on ([`PageIndex`]), once, and each part's walk passes over the elements with nothing on its
//! pages.
//!
//! A source without a structure tree adds untagged pages. A page listed twice is copied twice, but
//! only its first copy is tagged. PDF/UA-2 is not claimed, though the tags and namespaces of such
//! sources are carried: it needs a PDF 2.x file and structure destinations in the bookmarks and
//! links, which Combine does not write. The PDF/UA-1 identification is kept only when every source
//! declares it, is tagged with `/Marked true` (and no `/Suspects`), and came along whole and once (no page left out or repeated, none of its tree cut off), its tags
//! still follow the pages (Combine drops it when a file's pages are not all there once in their
//! own order, or another file's pages come between two runs of one file: see
//! [`Tags::drop_claim`]), no source's role map changes the meaning of another source's roles, and
//! the first source has a title.
//!
//! The walk is bounded: each element is visited once (a cycle ends), nesting deeper than
//! [`MAX_DEPTH`] and marked-content IDs above [`MAX_MCID`] are not carried, at most [`MAX_NODES`]
//! tree entries (the ID tree's too) and copied values are read per source, at most [`MAX_COMPARED`] values are read to
//! compare its class map with the earlier ones', and the parent tree's arrays hold at most
//! [`MAX_PARENT_SLOTS`] entries across all the sources. Splitting elements for interleaved files
//! has a budget of [`MAX_NODES`] repeated entries (the dictionary entries each extra fragment
//! copies); a combine that would spend more fails rather than leave the tags out of reading order.

mod runs;

use std::sync::Arc;

use super::{Dict, Document, HashMap, HashSet, ObjRef, Object, OrganizeError};
use crate::pdfx::UaId;
use pdfcraft_cos::PdfString;

/// How deep an element may sit below the tree root to be carried. Real trees are a few dozen
/// levels at most; the walk recurses, so this also bounds the stack.
const MAX_DEPTH: usize = 256;
/// The largest marked-content ID carried: the parent tree holds an array indexed by it.
const MAX_MCID: i64 = 1 << 20;
/// How many tree entries (elements, content items, attribute objects) one source may bring.
const MAX_NODES: usize = 1 << 22;
/// How many entries the parent tree's arrays may hold, all owners of all sources together. Each
/// page or form XObject gets an array as long as its largest marked-content ID, so a few entries
/// with high IDs on many pages would otherwise allocate far more than the sources hold.
const MAX_PARENT_SLOTS: usize = 1 << 22;
/// How deep an element's other entries (attributes and the like) are copied.
const MAX_VALUE_DEPTH: usize = 32;
/// The most pages a [`PageIndex`] lists for one element: one spread wider is walked by every part.
const MAX_INDEXED_PAGES: usize = 64;
/// The most page entries a [`PageIndex`] holds in all, beyond which there is none.
const MAX_INDEX_ENTRIES: usize = 1 << 23;

/// Where an element's content is: on these source pages (sorted), or anywhere (not known).
#[derive(Clone)]
enum Reach {
    Pages(Vec<ObjRef>),
    Any,
}

impl Reach {
    fn join(&mut self, other: &Reach) {
        match (&mut *self, other) {
            (Reach::Any, _) => {}
            (_, Reach::Any) => *self = Reach::Any,
            (Reach::Pages(mine), Reach::Pages(theirs)) => {
                mine.extend_from_slice(theirs);
                mine.sort_unstable();
                mine.dedup();
                if mine.len() > MAX_INDEXED_PAGES {
                    *self = Reach::Any;
                }
            }
        }
    }

    fn page(&mut self, page: ObjRef) {
        self.join(&Reach::Pages(vec![page]));
    }
}

/// The source pages each of a source's elements has content on (its own and its descendants'),
/// read once for a Split, so a part's walk passes over the elements with nothing on its pages
/// instead of reading the whole tree for every part. It only says "nothing here" of an element
/// whose content it read in full: an element in a cycle, deeper than [`MAX_DEPTH`], spread over
/// many pages, or naming an object it cannot place, reads as anywhere.
pub(super) struct PageIndex {
    reach: HashMap<ObjRef, Reach>,
}

/// Building a [`PageIndex`]: the elements read so far and those being read.
struct IndexWalk<'a> {
    src: &'a Document,
    /// Annotation → the page that lists it.
    annots: HashMap<ObjRef, ObjRef>,
    reach: HashMap<ObjRef, Reach>,
    open: HashSet<ObjRef>,
    nodes: usize,
    entries: usize,
}

impl PageIndex {
    /// Read `src`'s structure tree; `None` when it has none or is beyond the index's budget
    /// (then every part reads the whole tree, as Extract does).
    pub(super) fn build(src: &Document) -> Option<PageIndex> {
        let catalog = src.root().and_then(|r| src.get(r).as_dict().cloned())?;
        let root = catalog.get(b"StructTreeRoot").map(|r| src.resolve(r)).and_then(|r| r.as_dict().cloned())?;
        let mut annots = HashMap::new();
        for page in crate::pages(src).ok()? {
            let held = src.get(page.obj);
            let Some(listed) = held.as_dict().and_then(|d| d.get(b"Annots")) else { continue };
            for a in list(src, Some(listed)) {
                if let Some(a) = a.as_ref() {
                    annots.entry(a).or_insert(page.obj);
                }
            }
        }
        let mut walk = IndexWalk { src, annots, reach: HashMap::new(), open: HashSet::new(), nodes: 0, entries: 0 };
        for kid in list(src, root.get(b"K")) {
            walk.element(&kid, None, 0)?;
        }
        Some(PageIndex { reach: walk.reach })
    }

    /// Whether the element `r` has no content on any of `pages` (source page → copy).
    fn misses(&self, r: ObjRef, pages: &HashMap<ObjRef, ObjRef>) -> bool {
        match self.reach.get(&r) {
            Some(Reach::Pages(on)) => !on.iter().any(|p| pages.contains_key(p)),
            Some(Reach::Any) | None => false,
        }
    }
}

impl IndexWalk<'_> {
    /// Where the element `kid` (with `pg` its inherited page) has content; `None` once the
    /// budget is spent.
    fn element(&mut self, kid: &Object, pg: Option<ObjRef>, depth: usize) -> Option<Reach> {
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes > MAX_NODES || self.entries > MAX_INDEX_ENTRIES {
            return None;
        }
        if depth >= MAX_DEPTH {
            return Some(Reach::Any);
        }
        let r = kid.as_ref();
        if let Some(r) = r {
            if let Some(known) = self.reach.get(&r) {
                return Some(known.clone());
            }
            if !self.open.insert(r) {
                // A cycle: what it leads to is not read in full.
                return Some(Reach::Any);
            }
        }
        let resolved = self.src.resolve(kid);
        let mut reach = Reach::Pages(Vec::new());
        if let Some(d) = resolved.as_dict().filter(|d| d.contains(b"S")) {
            let pg = d.get(b"Pg").and_then(Object::as_ref).or(pg);
            for k in list(self.src, d.get(b"K")) {
                // A marked-content ID, written as an integer or as a reference to one (ISO
                // 32000-2 §7.3.10: any object may be indirect).
                let held = self.src.resolve(&k);
                if held.as_int().is_some() {
                    if let Some(p) = pg {
                        reach.page(p);
                    }
                    continue;
                }
                let item = held.as_dict().filter(|i| !i.contains(b"S"));
                if let Some(i) = item.filter(|i| i.contains(b"Obj") || i.name(b"Type") == Some(b"OBJR")) {
                    // An annotation is on the page that lists it. Another object (an image, a
                    // form XObject) comes along with any copied page whose resources reach it,
                    // and a part keeps the reference when its object came along and the page it
                    // names, if any, was copied (`object_reference`): where it is reads as
                    // anywhere.
                    let obj = i.get(b"Obj").and_then(Object::as_ref);
                    match obj.and_then(|o| self.annots.get(&o).copied()) {
                        Some(p) => reach.page(p),
                        None => reach = Reach::Any,
                    }
                } else if let Some(i) = item.filter(|i| i.contains(b"MCID") || i.name(b"Type") == Some(b"MCR")) {
                    if let Some(p) = i.get(b"Pg").and_then(Object::as_ref).or(pg) {
                        reach.page(p);
                    }
                } else {
                    let child = self.element(&k, pg, depth.saturating_add(1))?;
                    reach.join(&child);
                }
            }
        }
        if let Some(r) = r {
            self.open.remove(&r);
            if let Reach::Pages(p) = &reach {
                self.entries = self.entries.saturating_add(p.len());
            }
            self.reach.insert(r, reach.clone());
        }
        Some(reach)
    }
}

/// The structure trees of the sources added so far, and what the combined tree needs from them.
#[derive(Default)]
pub(super) struct Tags {
    /// The `Document` element every source's elements go under, once a tagged source is added.
    document: Option<ObjRef>,
    /// The sources' top-level elements, in order.
    kids: Vec<Object>,
    /// For each tagged source, in order: how many of `kids` are its own, and its page copies.
    spans: Vec<(usize, Vec<ObjRef>)>,
    /// The parent tree's entries, by key.
    parents: Vec<(i64, Object)>,
    role_map: Dict,
    class_map: Dict,
    /// The ID tree's entries, one per ID.
    ids: Vec<(Vec<u8>, ObjRef)>,
    seen_ids: HashSet<Vec<u8>>,
    /// For an ID that was taken, the next number to try as its `-N` suffix: the ones before it are
    /// all taken, so the next element with that ID doesn't walk past them again.
    next_suffix: HashMap<Vec<u8>, u64>,
    /// The parent tree's array entries so far, against [`MAX_PARENT_SLOTS`].
    slots: usize,
    /// Whether a source's `/MarkInfo` says it has user-properties attributes.
    user_properties: bool,
    /// Whether a source's `/MarkInfo` says its tags are `/Marked`.
    marked: bool,
    /// Whether a source's `/MarkInfo` says its tags are doubtful (`/Suspects`).
    suspects: bool,
    /// The roles (`/S`) the elements of the sources so far have that their own source's role map
    /// doesn't map. Another source's role map mapping one would change what those elements are.
    unmapped: HashSet<Vec<u8>>,
    /// The document language: the first tagged source's `/Lang`, unless a tagged source has none
    /// (see `lang_missing`).
    lang: Option<Vec<u8>>,
    /// The top-level elements of the sources in the document's language, and that language: they
    /// get it on their own when the document ends up with none (see `lang_missing`).
    in_document_lang: Vec<(ObjRef, Vec<u8>)>,
    /// Whether a tagged source that brought elements has no `/Lang`, before or after the one that
    /// gives the document's: the document gets no language then, since it would be read into that
    /// source, and each source's language goes on its own elements.
    lang_missing: bool,
    /// How many sources were added.
    sources: usize,
    /// The PDF/UA identification every source declares so far (`None` once one doesn't, isn't
    /// tagged, or didn't come along whole).
    ua: Option<UaId>,
    /// The first source's title, which a PDF/UA claim needs (ISO 14289-1 7.1).
    title: Option<String>,
    /// The copied namespaces of every source (each source's own copies), for the root's
    /// `/Namespaces`.
    namespaces: Vec<ObjRef>,
    /// One source's elements go directly under the tree root, as they were (Extract / Split).
    single: bool,
    /// Where the source's elements have content, when Split read it beforehand.
    index: Option<Arc<PageIndex>>,
}

/// Marked content of one page or form XObject: its IDs and their elements.
type Marked = Vec<(i64, ObjRef)>;

/// One source being carried: its document, what was copied from it, and the new tree's pieces.
struct Walk<'a> {
    src: &'a Document,
    /// Whether every page of the source was copied. A source that gave only some of its pages
    /// brings none of its attached files, as Combine takes none then, even those an element names.
    whole: bool,
    /// Source page → its copy (the first copy, for a page listed twice).
    pages: &'a HashMap<ObjRef, ObjRef>,
    /// Every source object the pages brought along → its copy.
    objects: &'a HashMap<ObjRef, ObjRef>,
    /// Source objects copied here (attribute dictionaries and the like) → their copies.
    values: HashMap<ObjRef, ObjRef>,
    /// Source elements visited, and the copies of those kept.
    seen: HashSet<ObjRef>,
    elements: HashMap<ObjRef, ObjRef>,
    /// Copied elements whose `/Ref` names other elements (PDF 2.0), resolved at the end.
    refs: Vec<(ObjRef, Object)>,
    /// The content each copied page or form XObject holds: its marked-content IDs and their
    /// elements, in the order first seen, and the length of its parent-tree array.
    marked: Vec<(ObjRef, Marked, usize)>,
    marked_at: HashMap<ObjRef, usize>,
    /// The parent tree's array entries, this source's and the earlier ones'.
    slots: usize,
    /// The copied elements, in the order copied.
    order: Vec<ObjRef>,
    /// Copied objects named by an object reference, and their element (the first one).
    objrs: Vec<(ObjRef, ObjRef)>,
    objr_seen: HashSet<ObjRef>,
    /// Entries read so far, against [`MAX_NODES`].
    nodes: usize,
    /// Where the source's elements have content, when known beforehand (Split).
    index: Option<&'a PageIndex>,
    /// Whether anything was left out other than content on pages not copied.
    cut: bool,
    /// The copied namespaces: the source root's `/Namespaces` and the elements' `/NS`, once each.
    namespaces: Vec<ObjRef>,
    namespace_seen: HashSet<ObjRef>,
    /// Namespaces written as direct dictionaries → the object each was made, by namespace name:
    /// equal ones share one.
    direct_namespaces: HashMap<Vec<u8>, (Dict, ObjRef)>,
    /// Indirect `/Ref` arrays already remapped → their copies, which the elements sharing one share.
    ref_arrays: HashMap<ObjRef, Option<ObjRef>>,
    /// How many values were left out by the depth or work limits so far: a copy made while it grew
    /// is incomplete, so a later use of the same object doesn't reuse it.
    left_out: usize,
}

impl Tags {
    /// The tree of one source's pages (Extract Pages / Split): its top-level elements stay at the
    /// top, under the new tree root, rather than going under a `Document` element of their own.
    /// `index`: where the source's elements have content, read beforehand (Split).
    pub(super) fn single(index: Option<Arc<PageIndex>>) -> Self {
        Tags { single: true, index, ..Tags::default() }
    }

    /// Carry `src`'s structure tree into `out`, after its pages were copied (`pages`: source page
    /// → copy; `objects`: source object → copy). `whole`: every page of `src` was copied.
    pub(super) fn add(
        &mut self,
        out: &mut Document,
        src: &Document,
        pages: &HashMap<ObjRef, ObjRef>,
        objects: &HashMap<ObjRef, ObjRef>,
        whole: bool,
    ) -> Result<(), OrganizeError> {
        let first = self.sources == 0;
        self.sources = self.sources.saturating_add(1);
        let catalog = src.root().and_then(|r| src.get(r).as_dict().cloned()).unwrap_or_default();
        let claimed = UaId::of(src, &catalog);
        if first {
            self.ua = claimed.clone();
            self.title = crate::info(src, "Title").filter(|t| !t.trim().is_empty());
        } else if self.ua != claimed {
            self.ua = None;
        }
        let root = catalog.get(b"StructTreeRoot").map(|r| src.resolve(r)).and_then(|r| r.as_dict().cloned());
        let mark_info = catalog.get(b"MarkInfo").map(|m| src.resolve(m)).and_then(|m| m.as_dict().cloned()).unwrap_or_default();
        let flag = |key: &[u8]| mark_info.get(key).is_some_and(|v| matches!(&*src.resolve(v), Object::Bool(true)));
        let marked = flag(b"Marked");
        let Some(root) = root else {
            self.ua = None;
            clear_stale_keys(out, objects, &HashSet::new())?;
            return Ok(());
        };
        // Tags marked doubtful don't meet PDF/UA, and the result says so too.
        let suspects = flag(b"Suspects");
        if !whole || !marked || suspects {
            self.ua = None;
        }
        self.marked |= marked;
        self.suspects |= suspects;
        self.user_properties |= flag(b"UserProperties");
        let document = match self.document {
            Some(d) => d,
            None => {
                let d = out.add(Object::Null);
                self.document = Some(d);
                // No source's role map may give the new `Document` another meaning. One source's
                // tree (Extract / Split) gets none: its own `Document` keeps its own mapping.
                if !self.single {
                    self.unmapped.insert(b"Document".to_vec());
                }
                d
            }
        };
        let index = self.index.clone();
        let mut walk = Walk::new(src, pages, objects, self.slots, whole);
        walk.index = index.as_deref();
        let lang = catalog.get(b"Lang").and_then(|l| src.resolve(l).as_string().map(|s| s.bytes.clone())).filter(|l| !l.is_empty());
        // The document's language is the first tagged source's, when none before it lacked one:
        // otherwise it would be read into the source that has none. Any other language goes on the
        // source's own top-level elements.
        let own_lang = match (&self.lang, &lang) {
            (None, Some(l)) if !self.lang_missing => {
                self.lang = Some(l.clone());
                None
            }
            (doc, Some(l)) if doc.as_ref() != Some(l) => Some(l.clone()),
            _ => None,
        };
        let kids_before = self.kids.len();
        // The namespaces first, so the elements' `/NS` share their copies.
        for ns in list(src, root.get(b"Namespaces")) {
            let copy = walk.value(out, &ns, 0)?;
            walk.namespace_value(out, copy);
        }
        for kid in list(src, root.get(b"K")) {
            if let Some(copy) = walk.element(out, &kid, document, None, 0, whole)? {
                let held = out.get(copy).as_dict().cloned().unwrap_or_default();
                let single = self.single;
                if !single && held.name(b"S") == Some(b"Document") && !standard_namespace(out, held.get(b"NS")) {
                    // `Part` means what it should only in a standard namespace: in another, the
                    // renamed element names something else.
                    self.ua = None;
                }
                if let (None, Some(l)) = (&own_lang, &lang) {
                    self.in_document_lang.push((copy, l.clone()));
                }
                out.update_dict(copy, |d| {
                    if !single && d.name(b"S") == Some(b"Document") {
                        d.set(b"S".to_vec(), Object::name("Part"));
                    }
                    if let Some(l) = &own_lang
                        && !d.contains(b"Lang")
                    {
                        d.set(b"Lang".to_vec(), Object::String(PdfString { bytes: l.clone(), hex: false }));
                    }
                })?;
                self.kids.push(Object::Ref(copy));
            }
        }
        self.spans.push((self.kids.len().saturating_sub(kids_before), pages.values().copied().collect()));
        if lang.is_none() && self.kids.len() > kids_before {
            self.lang_missing = true;
        }
        // The IDs before the class map, whose attributes may name them (`/Headers`).
        let tree_ids = walk.ids_from(root.get(b"IDTree"));
        let renamed_ids = unique_ids(out, &walk.order, tree_ids, self)?;
        let mut headers_done = HashSet::new();
        // The values read comparing this source's classes with the earlier ones'.
        let mut compared = 0;
        // This source's class names an earlier source gives other attributes → their new names.
        let mut renamed_classes: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        self.merge_roles(out, &mut walk, root.get(b"RoleMap"));
        if let Some(theirs) = root.get(b"ClassMap").map(|m| src.resolve(m)).and_then(|m| m.as_dict().cloned()) {
            let map = &mut self.class_map;
            for (name, value) in theirs.iter() {
                let mut target = name.clone();
                if let Some(earlier) = map.get(name) {
                    let mut comparison = Comparison { out, src, renamed_ids: &renamed_ids, compared: &mut compared };
                    if comparison.same(earlier, value, 0, false) {
                        continue;
                    }
                    // A class the earlier source gives other attributes: this source's takes a
                    // free name, and its elements' `/C` follow, so each keeps its own attributes.
                    target = free_name(name, |n| map.contains(n) || theirs.contains(n));
                    renamed_classes.insert(name.clone(), target.clone());
                }
                // With the elements' cache and budget: entries sharing a value share one copy.
                let mut copied = walk.value(out, value, 0)?;
                if !renamed_ids.is_empty()
                    && let Some(renamed) = rename_in_attributes(out, &copied, &renamed_ids, &mut headers_done)
                {
                    copied = renamed;
                }
                map.set(target, copied);
            }
        }
        if !renamed_classes.is_empty() {
            rename_classes(out, &walk.order, &renamed_classes)?;
        }
        walk.resolve_refs(out)?;
        if walk.cut || walk.nodes > MAX_NODES {
            self.ua = None;
        }
        walk.finish(out, self)
    }

    /// Merge a tagged source's `/RoleMap` (`map`) into the combined one: the first source's entry
    /// for a role stands. That changes what another source's elements are when it maps the role
    /// differently, or when it has elements of that role that its own map leaves alone (and the
    /// other way round): the result no longer meets PDF/UA then. `walk` holds the source's
    /// copied elements.
    fn merge_roles(&mut self, out: &Document, walk: &mut Walk<'_>, map: Option<&Object>) {
        let src = walk.src;
        let theirs = map.map(|m| src.resolve(m)).and_then(|m| m.as_dict().cloned()).unwrap_or_default();
        let mut mapped: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for (name, value) in theirs.iter() {
            if !walk.spend() {
                break;
            }
            // A role maps to a name, which may be held indirectly; anything else there is junk.
            if let Object::Name(target) = &*src.resolve(value) {
                mapped.push((name.clone(), target.clone()));
            }
        }
        // The roles this source's elements have that its own map doesn't change.
        let own: HashSet<&[u8]> = mapped.iter().map(|(name, _)| name.as_slice()).collect();
        let mut unmapped: HashSet<Vec<u8>> = HashSet::new();
        for copy in &walk.order {
            let role = out.get(*copy).as_dict().and_then(|d| d.get(b"S")).and_then(|s| out.resolve(s).as_name().map(<[u8]>::to_vec));
            if let Some(role) = role.filter(|r| !own.contains(r.as_slice())) {
                unmapped.insert(role);
            }
        }
        if unmapped.iter().any(|role| self.role_map.contains(role)) || mapped.iter().any(|(role, _)| self.unmapped.contains(role)) {
            self.ua = None;
        }
        for (name, target) in mapped {
            match self.role_map.get(&name) {
                None => self.role_map.set(name, Object::Name(target)),
                Some(Object::Name(earlier)) if *earlier == target => {}
                // The first source's entry stands, so this source's elements of the role change.
                Some(_) => self.ua = None,
            }
        }
        self.unmapped.extend(unmapped);
    }

    /// The result no longer meets PDF/UA whatever the sources are. Combine says so when a file's
    /// pages are reordered or one is listed twice (the tags keep the file's order, and a second
    /// copy is untagged) or when interleaving could split a logical unit such as a table.
    pub(super) fn drop_claim(&mut self) {
        self.ua = None;
    }

    /// Write the combined structure tree into `out`, if any source was tagged, and the PDF/UA
    /// identification's part when every source keeps it (see the module notes).
    pub(super) fn finish(mut self, out: &mut Document, runs: Option<&HashMap<ObjRef, usize>>) -> Result<Option<UaId>, OrganizeError> {
        let Some(document) = self.document else { return Ok(None) };
        if self.kids.is_empty() {
            // No source brought an element (the pages taken from the tagged ones had no tags):
            // the result is untagged, and says nothing of tags or a language.
            out.free(document);
            return Ok(None);
        }
        let catalog = out.root().ok_or(OrganizeError::NoPageTree)?;
        // A source without a language would be read in the document's, so there is none: the
        // sources in it name it on their own elements.
        let lang = if self.lang_missing { None } else { self.lang };
        if self.lang_missing {
            for (kid, l) in self.in_document_lang {
                out.update_dict(kid, |d| {
                    if !d.contains(b"Lang") {
                        d.set(b"Lang".to_vec(), Object::String(PdfString { bytes: l, hex: false }));
                    }
                })?;
            }
        }
        if let Some(runs) = runs {
            self.ua = None;
            self.kids = runs::ordered(out, runs, self.kids, &self.spans, &mut self.parents)?;
        }
        let mut namespaces = self.namespaces;
        // One source's top-level elements name `document` as their parent: it is the root itself.
        let (root, top) = if self.single {
            (document, Object::Array(self.kids))
        } else {
            let root = out.add(Object::Null);
            let mut element = Dict::new();
            element.set(b"Type".to_vec(), Object::name("StructElem"));
            element.set(b"S".to_vec(), Object::name("Document"));
            element.set(b"P".to_vec(), Object::Ref(root));
            element.set(b"K".to_vec(), Object::Array(self.kids));
            // With namespaces, the new `Document` is in the PDF 2.0 standard structure namespace:
            // the sources' copy of it, or a new one.
            if !namespaces.is_empty() {
                let pdf2 = namespaces.iter().copied().find(|ns| namespace_name(out, *ns).as_deref() == Some(PDF2_NAMESPACE));
                let pdf2 = match pdf2 {
                    Some(ns) => ns,
                    None => {
                        let mut ns = Dict::new();
                        ns.set(b"Type".to_vec(), Object::name("Namespace"));
                        ns.set(b"NS".to_vec(), Object::String(PdfString { bytes: PDF2_NAMESPACE.to_vec(), hex: false }));
                        let ns = out.add(Object::Dict(ns));
                        namespaces.push(ns);
                        ns
                    }
                };
                element.set(b"NS".to_vec(), Object::Ref(pdf2));
            }
            out.set(document, Object::Dict(element));
            (root, Object::Ref(document))
        };
        let next_key = self.parents.len();
        let mut nums = Vec::with_capacity(self.parents.len().saturating_mul(2));
        for (key, value) in self.parents {
            nums.push(Object::Int(key));
            nums.push(value);
        }
        let mut parent_tree = Dict::new();
        parent_tree.set(b"Nums".to_vec(), Object::Array(nums));
        let parent_tree = out.add(Object::Dict(parent_tree));
        let mut tree = Dict::new();
        tree.set(b"Type".to_vec(), Object::name("StructTreeRoot"));
        tree.set(b"K".to_vec(), top);
        tree.set(b"ParentTree".to_vec(), Object::Ref(parent_tree));
        tree.set(b"ParentTreeNextKey".to_vec(), Object::Int(i64::try_from(next_key).unwrap_or(i64::MAX)));
        if !self.role_map.is_empty() {
            tree.set(b"RoleMap".to_vec(), Object::Dict(self.role_map));
        }
        if !self.class_map.is_empty() {
            tree.set(b"ClassMap".to_vec(), Object::Dict(self.class_map));
        }
        if !namespaces.is_empty() {
            tree.set(b"Namespaces".to_vec(), Object::Array(namespaces.into_iter().map(Object::Ref).collect()));
        }
        if !self.ids.is_empty() {
            let mut ids = self.ids;
            ids.sort_by(|a, b| a.0.cmp(&b.0));
            let names = ids.into_iter().flat_map(|(id, r)| [Object::String(PdfString { bytes: id, hex: false }), Object::Ref(r)]).collect();
            let mut id_tree = Dict::new();
            id_tree.set(b"Names".to_vec(), Object::Array(names));
            tree.set(b"IDTree".to_vec(), Object::Dict(id_tree));
        }
        out.set(root, Object::Dict(tree));
        // Only part 1 is claimed: PDF/UA-2 asks for a PDF 2.x file whose internal destinations are
        // structure destinations, and Combine writes neither (a 1.7 header, page destinations in
        // its bookmarks, and links rebuilt without `/SD`). The tags and namespaces stay.
        let ua = self.ua.filter(|u| u.part != "2" && self.title.is_some());
        let (marked, suspects, user_properties) = (self.marked, self.suspects, self.user_properties);
        out.update_dict(catalog, |c| {
            c.set(b"StructTreeRoot".to_vec(), Object::Ref(root));
            // Marked when a source's tags are; doubtful when a source's are.
            let mut mark_info = Dict::new();
            mark_info.set(b"Marked".to_vec(), Object::Bool(marked));
            if suspects {
                mark_info.set(b"Suspects".to_vec(), Object::Bool(true));
            }
            // Readers look for user-properties attributes only when this says they are there.
            if user_properties {
                mark_info.set(b"UserProperties".to_vec(), Object::Bool(true));
            }
            c.set(b"MarkInfo".to_vec(), Object::Dict(mark_info));
            if let Some(l) = lang {
                c.set(b"Lang".to_vec(), Object::String(PdfString { bytes: l, hex: false }));
            }
            if ua.is_some() {
                // PDF/UA asks a viewer to show the title rather than the file name.
                let mut prefs = c.get(b"ViewerPreferences").and_then(Object::as_dict).cloned().unwrap_or_default();
                prefs.set(b"DisplayDocTitle".to_vec(), Object::Bool(true));
                c.set(b"ViewerPreferences".to_vec(), Object::Dict(prefs));
            }
        })?;
        if ua.is_some()
            && let Some(title) = &self.title
            && crate::info(out, "Title").is_none()
        {
            crate::set_info(out, "Title", title)?;
        }
        Ok(ua)
    }
}

impl<'a> Walk<'a> {
    /// A walk of `src` (see the fields), with `slots` parent-tree entries taken by earlier sources.
    fn new(src: &'a Document, pages: &'a HashMap<ObjRef, ObjRef>, objects: &'a HashMap<ObjRef, ObjRef>, slots: usize, whole: bool) -> Self {
        Walk {
            src,
            whole,
            pages,
            objects,
            values: HashMap::new(),
            seen: HashSet::new(),
            elements: HashMap::new(),
            refs: Vec::new(),
            marked: Vec::new(),
            marked_at: HashMap::new(),
            slots,
            order: Vec::new(),
            objr_seen: HashSet::new(),
            objrs: Vec::new(),
            nodes: 0,
            index: None,
            cut: false,
            namespaces: Vec::new(),
            namespace_seen: HashSet::new(),
            direct_namespaces: HashMap::new(),
            ref_arrays: HashMap::new(),
            left_out: 0,
        }
    }
}

impl Walk<'_> {
    /// List the copied namespace `ns` in the combined root's `/Namespaces`, once.
    fn namespace(&mut self, ns: ObjRef) {
        if self.namespace_seen.insert(ns) {
            self.namespaces.push(ns);
        }
    }

    /// List the copied namespace `ns` (what [`Walk::value`] gave: a reference, or a direct
    /// dictionary) in the combined root's `/Namespaces`, and return what the element should name.
    /// A direct dictionary becomes an object of its own, as the list holds objects, shared by
    /// equal ones with the same name.
    fn namespace_value(&mut self, out: &mut Document, ns: Object) -> Object {
        match ns {
            Object::Ref(r) => {
                self.namespace(r);
                Object::Ref(r)
            }
            Object::Dict(d) => {
                let name = d.get(b"NS").and_then(|n| out.resolve(n).as_string().map(|s| s.bytes.clone())).unwrap_or_default();
                let shared = self.direct_namespaces.get(&name).filter(|(held, _)| *held == d).map(|(_, r)| *r);
                let r = shared.unwrap_or_else(|| {
                    let r = out.add(Object::Dict(d.clone()));
                    self.direct_namespaces.entry(name).or_insert((d, r));
                    r
                });
                self.namespace(r);
                Object::Ref(r)
            }
            other => other,
        }
    }

    /// Point each copied element's `/Ref` at the copies of the elements it names. An indirect
    /// array shared by many elements is remapped once and shared by their copies; each entry read
    /// counts against [`MAX_NODES`].
    fn resolve_refs(&mut self, out: &mut Document) -> Result<(), OrganizeError> {
        for (copy, refs) in std::mem::take(&mut self.refs) {
            // The budget is spent (and `cut` set): the rest are not read, nor is their array copied.
            if self.nodes > MAX_NODES {
                break;
            }
            // What is shared is the array at the end of a chain of references.
            let shared = refs.as_ref().map(|r| last_reference(self.src, r));
            let value = match shared.and_then(|r| self.ref_arrays.get(&r).copied()) {
                Some(done) => done.map(Object::Ref),
                None => {
                    let mut kept = Vec::new();
                    for r in list(self.src, Some(&refs)) {
                        if !self.spend() {
                            break;
                        }
                        if let Some(c) = r.as_ref().and_then(|r| self.elements.get(&r).copied()) {
                            kept.push(Object::Ref(c));
                        }
                    }
                    let kept = (!kept.is_empty()).then_some(Object::Array(kept));
                    match shared {
                        Some(r) => {
                            let held = kept.map(|k| out.add(k));
                            self.ref_arrays.insert(r, held);
                            held.map(Object::Ref)
                        }
                        None => kept,
                    }
                }
            };
            if let Some(value) = value {
                out.update_dict(copy, |d| d.set(b"Ref".to_vec(), value))?;
            }
        }
        Ok(())
    }

    /// Count one tree entry against [`MAX_NODES`]; `false` once the budget is spent.
    fn spend(&mut self) -> bool {
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes > MAX_NODES {
            self.cut = true;
            return false;
        }
        true
    }

    /// The copy of the source page `page`, if it was copied.
    fn page(&self, page: Option<&Object>) -> Option<ObjRef> {
        page.and_then(Object::as_ref).and_then(|p| self.pages.get(&p).copied())
    }

    /// Copy the element `kid` (of the source) under `parent`, with `pg` (a source page) as the page
    /// its content is on unless it names one; `None` when it is not kept.
    fn element(
        &mut self,
        out: &mut Document,
        kid: &Object,
        parent: ObjRef,
        pg: Option<&Object>,
        depth: usize,
        whole: bool,
    ) -> Result<Option<ObjRef>, OrganizeError> {
        if depth >= MAX_DEPTH {
            self.cut = true;
            return Ok(None);
        }
        // Nothing of it on these pages: what the walk would read and then leave out.
        if !whole
            && let (Some(index), Some(r)) = (self.index, kid.as_ref())
            && index.misses(r, self.pages)
        {
            return Ok(None);
        }
        if !self.spend() {
            return Ok(None);
        }
        if let Some(r) = kid.as_ref()
            && !self.seen.insert(r)
        {
            // Listed twice, or a cycle: an element has one parent.
            self.cut = true;
            return Ok(None);
        }
        let resolved = self.src.resolve(kid);
        let Some(d) = resolved.as_dict().filter(|d| d.contains(b"S")).cloned() else { return Ok(None) };
        let copy = out.add(Object::Null);
        let pg = d.get(b"Pg").cloned().or_else(|| pg.cloned());
        let page = self.page(pg.as_ref());
        let mut kids = Vec::new();
        let listed = list(self.src, d.get(b"K"));
        for k in &listed {
            if !self.spend() {
                break;
            }
            match k {
                Object::Int(mcid) => {
                    if let Some(page) = page
                        && self.content(page, *mcid, copy)
                    {
                        kids.push(Object::Int(*mcid));
                    }
                }
                _ => {
                    let item = self.src.resolve(k);
                    // A marked-content ID may be held indirectly.
                    if let Object::Int(mcid) = &*item {
                        if let Some(page) = page
                            && self.content(page, *mcid, copy)
                        {
                            kids.push(Object::Int(*mcid));
                        }
                        continue;
                    }
                    let item = item.as_dict();
                    if let Some(item) = item.filter(|i| i.name(b"Type") == Some(b"MCR") || (i.contains(b"MCID") && !i.contains(b"S"))) {
                        if let Some(c) = self.marked_reference(out, item, pg.as_ref(), copy) {
                            kids.push(Object::Dict(c));
                        }
                    } else if let Some(item) = item.filter(|i| i.name(b"Type") == Some(b"OBJR") || (i.contains(b"Obj") && !i.contains(b"S"))) {
                        if let Some(c) = self.object_reference(out, item, pg.as_ref(), copy) {
                            kids.push(Object::Dict(c));
                        }
                    } else if let Some(c) = self.element(out, k, copy, pg.as_ref(), depth.saturating_add(1), whole)? {
                        kids.push(Object::Ref(c));
                    }
                }
            }
        }
        // An element with none of its content left goes; one that never had any (an empty
        // section) stays when its whole source came along. In a whole source, one that lists
        // content that can't be carried goes too, and the tree counts as cut off.
        if kids.is_empty() && !(whole && listed.is_empty()) {
            if whole {
                self.cut = true;
            }
            out.free(copy);
            return Ok(None);
        }
        let mut e = Dict::new();
        for (k, v) in d.iter() {
            match k.as_slice() {
                b"P" | b"K" | b"Pg" => {}
                b"Ref" => self.refs.push((copy, v.clone())),
                // The attached files an element names come with the whole file, like the others.
                b"AF" if !self.whole => {}
                _ => {
                    let mut v = self.value(out, v, 0)?;
                    if k.as_slice() == b"NS" {
                        v = self.namespace_value(out, v);
                    }
                    e.set(k.clone(), v);
                }
            }
        }
        e.set(b"P".to_vec(), Object::Ref(parent));
        if d.contains(b"Pg")
            && let Some(page) = page
        {
            e.set(b"Pg".to_vec(), Object::Ref(page));
        }
        if !kids.is_empty() {
            e.set(b"K".to_vec(), Object::Array(kids));
        }
        out.set(copy, Object::Dict(e));
        if let Some(r) = kid.as_ref() {
            self.elements.insert(r, copy);
        }
        self.order.push(copy);
        Ok(Some(copy))
    }

    /// Record marked content `mcid` of the copied page or form XObject `owner` as `element`'s.
    fn content(&mut self, owner: ObjRef, mcid: i64, element: ObjRef) -> bool {
        let Some(len) = usize::try_from(mcid).ok().filter(|_| mcid <= MAX_MCID).map(|m| m.saturating_add(1)) else {
            self.cut = true;
            return false;
        };
        let at = self.marked_at.get(&owner).copied();
        let held = at.and_then(|at| self.marked.get(at)).map_or(0, |(_, _, held)| *held);
        // The owner's array grows to hold this ID within the budget for all owners, or not at all.
        let more = len.saturating_sub(held);
        if more > MAX_PARENT_SLOTS.saturating_sub(self.slots) {
            self.cut = true;
            return false;
        }
        self.slots = self.slots.saturating_add(more);
        let at = match at {
            Some(at) => at,
            None => {
                self.marked.push((owner, Vec::new(), 0));
                self.marked_at.insert(owner, self.marked.len() - 1);
                self.marked.len() - 1
            }
        };
        if let Some((_, list, held)) = self.marked.get_mut(at) {
            list.push((mcid, element));
            *held = (*held).max(len);
        }
        true
    }

    /// A marked-content reference's copy, its content recorded, or `None` when its page or stream
    /// was not copied.
    fn marked_reference(&mut self, out: &Document, item: &Dict, pg: Option<&Object>, element: ObjRef) -> Option<Dict> {
        let mcid = item.get(b"MCID").and_then(|m| self.src.resolve(m).as_int())?;
        let page = self.page(item.get(b"Pg").or(pg))?;
        let mut c = Dict::new();
        c.set(b"Type".to_vec(), Object::name("MCR"));
        if item.contains(b"Pg") {
            c.set(b"Pg".to_vec(), Object::Ref(page));
        }
        let owner = match item.get(b"Stm") {
            Some(stm) => {
                let stm = stm.as_ref().and_then(|s| self.objects.get(&s).copied())?;
                // The stream's key goes on its copy: that must be a stream (the copier leaves
                // null for an object the source doesn't have).
                if !matches!(&*out.get(stm), Object::Stream(_)) {
                    self.cut = true;
                    return None;
                }
                c.set(b"Stm".to_vec(), Object::Ref(stm));
                if let Some(own) = item.get(b"StmOwn").and_then(Object::as_ref).and_then(|o| self.objects.get(&o).copied()) {
                    c.set(b"StmOwn".to_vec(), Object::Ref(own));
                }
                stm
            }
            None => page,
        };
        if !self.content(owner, mcid, element) {
            return None;
        }
        c.set(b"MCID".to_vec(), Object::Int(mcid));
        Some(c)
    }

    /// An object reference's copy, or `None` when its object was not copied, or its copy is not a
    /// dictionary or stream (the copier leaves null for an object the source doesn't have, and
    /// that can't take a parent-tree key): the tree counts as cut off then.
    fn object_reference(&mut self, out: &Document, item: &Dict, pg: Option<&Object>, element: ObjRef) -> Option<Dict> {
        let obj = item.get(b"Obj").and_then(Object::as_ref)?;
        let copy = self.objects.get(&obj).copied().or_else(|| self.pages.get(&obj).copied())?;
        if !matches!(&*out.get(copy), Object::Dict(_) | Object::Stream(_)) {
            self.cut = true;
            return None;
        }
        // An object can come along with a copied page (a form XObject in shared resources) while
        // the reference names its rendering on a page left out: the reference goes with its page.
        let pg = item.get(b"Pg").or(pg);
        let page = self.page(pg);
        if pg.is_some() && page.is_none() {
            return None;
        }
        let mut c = Dict::new();
        c.set(b"Type".to_vec(), Object::name("OBJR"));
        c.set(b"Obj".to_vec(), Object::Ref(copy));
        if let Some(page) = page
            && item.contains(b"Pg")
        {
            c.set(b"Pg".to_vec(), Object::Ref(page));
        }
        if self.objr_seen.insert(copy) {
            self.objrs.push((copy, element));
        }
        Some(c)
    }

    /// The source's ID tree entries whose elements were copied (the IDs as the elements name them
    /// are what matters; the tree is read for the IDs of elements that don't).
    /// Each node and each entry read counts against [`MAX_NODES`], so nodes sharing one array of
    /// entries can't make the read grow with the square of the file; the tree counts as cut off
    /// where it stops.
    fn ids_from(&mut self, tree: Option<&Object>) -> Vec<(Vec<u8>, ObjRef)> {
        // How deep a name tree's nodes may nest.
        const MAX_TREE_DEPTH: usize = 32;
        let src = self.src;
        let mut found = Vec::new();
        let mut seen: HashSet<ObjRef> = HashSet::new();
        let mut todo: Vec<(Object, usize)> = tree.map(|t| (t.clone(), 0)).into_iter().collect();
        while let Some((node, depth)) = todo.pop() {
            if depth > MAX_TREE_DEPTH || node.as_ref().is_some_and(|r| !seen.insert(r)) {
                continue;
            }
            if !self.spend() {
                break;
            }
            let node = src.resolve(&node);
            let Some(d) = node.as_dict() else { continue };
            if let Some(names) = d.get(b"Names").map(|n| src.resolve(n)) {
                for pair in names.as_array().map(Vec::as_slice).unwrap_or_default().chunks(2) {
                    if !self.spend() {
                        return found;
                    }
                    if let [k, v] = pair
                        && let Some(id) = src.resolve(k).as_string().map(|s| s.bytes.clone())
                        && let Some(element) = v.as_ref().and_then(|v| self.elements.get(&v).copied())
                    {
                        found.push((id, element));
                    }
                }
            }
            if let Some(kids) = d.get(b"Kids").map(|k| src.resolve(k)) {
                // Pushed last first, so the nodes are read in order.
                let kids = kids.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut next = Vec::new();
                for kid in kids {
                    if !self.spend() {
                        return found;
                    }
                    next.push((kid.clone(), depth.saturating_add(1)));
                }
                todo.extend(next.into_iter().rev());
            }
        }
        found
    }

    /// Give the copied pages, streams and objects their new parent-tree keys, and hand the
    /// entries to `tags`.
    fn finish(self, out: &mut Document, tags: &mut Tags) -> Result<(), OrganizeError> {
        let mut keyed = HashSet::new();
        // Keys run 0, 1, 2… across the sources, one per entry.
        let next = |tags: &Tags| i64::try_from(tags.parents.len()).unwrap_or(i64::MAX);
        tags.slots = self.slots;
        for (owner, list, len) in self.marked {
            let key = next(tags);
            // `len` was counted against MAX_PARENT_SLOTS as the content was recorded.
            let mut parents = vec![Object::Null; len];
            for (mcid, element) in list {
                if let Some(slot) = usize::try_from(mcid).ok().and_then(|m| parents.get_mut(m))
                    && matches!(slot, Object::Null)
                {
                    *slot = Object::Ref(element);
                }
            }
            set_key(out, owner, b"StructParents", key)?;
            keyed.insert(owner);
            tags.parents.push((key, Object::Array(parents)));
        }
        for (owner, element) in self.objrs {
            let key = next(tags);
            set_key(out, owner, b"StructParent", key)?;
            keyed.insert(owner);
            tags.parents.push((key, Object::Ref(element)));
        }
        tags.namespaces.extend(self.namespaces);
        clear_stale_keys(out, self.objects, &keyed)
    }
}

/// Give the copied elements (`order`) IDs no element of the combined tree has yet, and list them
/// in `tags`' ID tree. An element's ID is its `/ID`, or else the one the source's ID tree gives it
/// (`tree`). One an earlier element already has becomes `ID-2` (or the next number free), and the
/// table headers (`/Headers` in the elements' attributes) that named it name the new one. Returns
/// the IDs that changed and their new ones, for the class map's attributes.
fn unique_ids(
    out: &mut Document,
    order: &[ObjRef],
    tree: Vec<(Vec<u8>, ObjRef)>,
    tags: &mut Tags,
) -> Result<HashMap<Vec<u8>, Vec<u8>>, OrganizeError> {
    let mut from_tree: HashMap<ObjRef, Vec<u8>> = HashMap::new();
    for (id, copy) in tree {
        from_tree.entry(copy).or_insert(id);
    }
    let named: Vec<(ObjRef, Vec<u8>, bool)> = order
        .iter()
        .filter_map(|copy| {
            // The `/ID` may be held indirectly.
            let own = out.get(*copy).as_dict().and_then(|d| d.get(b"ID")).and_then(|v| out.resolve(v).as_string().map(|s| s.bytes.clone()));
            match own {
                Some(id) => Some((*copy, id, true)),
                None => from_tree.get(copy).map(|id| (*copy, id.clone(), false)),
            }
        })
        .collect();
    let own: HashSet<Vec<u8>> = named.iter().map(|(_, id, _)| id.clone()).collect();
    let mut renamed: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    let mut here: HashSet<Vec<u8>> = HashSet::new();
    for (copy, id, on_element) in named {
        let first_here = here.insert(id.clone());
        let new = if tags.seen_ids.contains(&id) {
            // The numbers before the next one for this ID are taken (by this or an earlier source:
            // a number skipped for being one of this source's IDs ends up taken too).
            let mut n: u64 = tags.next_suffix.get(&id).copied().unwrap_or(2);
            let fresh = loop {
                let mut candidate = id.clone();
                candidate.extend_from_slice(format!("-{n}").as_bytes());
                if !tags.seen_ids.contains(&candidate) && !own.contains(&candidate) {
                    break candidate;
                }
                n = n.saturating_add(1);
            };
            tags.next_suffix.insert(id.clone(), n.saturating_add(1));
            // A reference to the ID means the first of this source's elements that has it.
            if first_here {
                renamed.insert(id.clone(), fresh.clone());
            }
            fresh
        } else {
            id.clone()
        };
        if new != id || !on_element {
            let value = Object::String(PdfString { bytes: new.clone(), hex: false });
            out.update_dict(copy, |d| d.set(b"ID".to_vec(), value))?;
        }
        tags.seen_ids.insert(new.clone());
        tags.ids.push((new, copy));
    }
    if renamed.is_empty() {
        return Ok(renamed);
    }
    let mut done = HashSet::new();
    for copy in order {
        let Some(attrs) = out.get(*copy).as_dict().and_then(|d| d.get(b"A").cloned()) else { continue };
        if let Some(value) = rename_in_attributes(out, &attrs, &renamed, &mut done) {
            out.update_dict(*copy, |d| d.set(b"A".to_vec(), value))?;
        }
    }
    Ok(renamed)
}

/// Point the table headers of the copied attributes `attrs` (an attribute object, or an array of
/// them) at the new IDs in `renamed`. The attribute objects are this source's own copies
/// (`Walk::value`), so an indirect one is changed where it is, once (`done`); the new value is
/// returned when `attrs` itself holds what changed.
fn rename_in_attributes(out: &mut Document, attrs: &Object, renamed: &HashMap<Vec<u8>, Vec<u8>>, done: &mut HashSet<ObjRef>) -> Option<Object> {
    // `attrs` may name an array of attribute objects (`held`): the array is changed where it is.
    let held = attrs.as_ref().filter(|r| matches!(&*out.get(*r), Object::Array(_)));
    if let Some(r) = held
        && !done.insert(r)
    {
        return None;
    }
    let (list, single) = match (held, attrs) {
        (Some(r), _) => (out.get(r).as_array().cloned().unwrap_or_default(), false),
        (None, Object::Array(a)) => (a.clone(), false),
        (None, other) => (vec![other.clone()], true),
    };
    let mut kept = Vec::with_capacity(list.len());
    let mut changed = false;
    for a in list {
        match a {
            Object::Ref(r) => {
                if done.insert(r)
                    && let Some(mut d) = out.get(r).as_dict().cloned()
                    && rename_headers(out, &mut d, renamed, done)
                {
                    out.set(r, Object::Dict(d));
                }
                kept.push(Object::Ref(r));
            }
            Object::Dict(mut d) => {
                changed |= rename_headers(out, &mut d, renamed, done);
                kept.push(Object::Dict(d));
            }
            other => kept.push(other),
        }
    }
    if !changed {
        return None;
    }
    let value = if single { kept.pop()? } else { Object::Array(kept) };
    match held {
        Some(r) => {
            out.set(r, value);
            None
        }
        None => Some(value),
    }
}

/// Point the table headers (`/Headers`, element IDs) of the attribute dictionary `attr` at the
/// new IDs in `renamed`; whether `attr` changed. An indirect array is changed where it is, once
/// (`done`).
fn rename_headers(out: &mut Document, attr: &mut Dict, renamed: &HashMap<Vec<u8>, Vec<u8>>, done: &mut HashSet<ObjRef>) -> bool {
    let Some(headers) = attr.get(b"Headers") else { return false };
    let held = headers.as_ref().map(|r| last_reference(out, r));
    if let Some(r) = held
        && !done.insert(r)
    {
        return false;
    }
    let list = match held {
        Some(r) => out.get(r).as_array().cloned(),
        None => headers.as_array().cloned(),
    };
    let mut changed = false;
    let headers: Vec<Object> = list
        .unwrap_or_default()
        .into_iter()
        .map(|h| match out.resolve(&h).as_string().and_then(|s| renamed.get(&s.bytes)) {
            Some(new) => {
                changed = true;
                Object::String(PdfString { bytes: new.clone(), hex: false })
            }
            None => h,
        })
        .collect();
    if !changed {
        return false;
    }
    match held {
        Some(r) => {
            out.set(r, Object::Array(headers));
            false
        }
        None => {
            attr.set(b"Headers".to_vec(), Object::Array(headers));
            true
        }
    }
}

/// The reference that `r` leads to through objects that are themselves references: what is shared
/// is the object at the end. Past [`MAX_VALUE_DEPTH`] of them it is still a reference's.
fn last_reference(out: &Document, mut r: ObjRef) -> ObjRef {
    for _ in 0..MAX_VALUE_DEPTH {
        match &*out.get(r) {
            Object::Ref(next) => r = *next,
            _ => break,
        }
    }
    r
}

/// How many values comparing one source's class map with the earlier ones' reads, all its classes
/// together, before it calls the rest different. Real class maps hold a few thousand at most.
const MAX_COMPARED: usize = 1 << 18;

/// Compares a class's attributes in the combined document with a source's.
struct Comparison<'a> {
    out: &'a Document,
    src: &'a Document,
    /// The source's IDs that changed → their new ones, which its `/Headers` will name.
    renamed_ids: &'a HashMap<Vec<u8>, Vec<u8>>,
    /// The values read so far for this source, against [`MAX_COMPARED`].
    compared: &'a mut usize,
}

impl Comparison<'_> {
    /// Whether `a` in `out` and `b` in `src` hold the same value (references followed). Past
    /// [`MAX_VALUE_DEPTH`] or [`MAX_COMPARED`] values, or with a stream, they count as different:
    /// a class then takes a new name, which loses nothing. `headers`: they are in `/Headers`,
    /// where the source's IDs count as their new ones.
    fn same(&mut self, a: &Object, b: &Object, depth: usize, headers: bool) -> bool {
        *self.compared = self.compared.saturating_add(1);
        if depth > MAX_VALUE_DEPTH || *self.compared > MAX_COMPARED {
            return false;
        }
        let deeper = depth.saturating_add(1);
        let (a, b) = (self.out.resolve(a), self.src.resolve(b));
        match (&*a, &*b) {
            (Object::Dict(x), Object::Dict(y)) => {
                x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| self.same(v, w, deeper, k.as_slice() == b"Headers")))
            }
            (Object::Array(x), Object::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(v, w)| self.same(v, w, deeper, headers)),
            (Object::Stream(_), _) | (_, Object::Stream(_)) | (Object::Ref(_), _) | (_, Object::Ref(_)) => false,
            (Object::String(x), Object::String(y)) if headers => x.bytes == *self.renamed_ids.get(&y.bytes).unwrap_or(&y.bytes),
            (x, y) => x == y,
        }
    }
}

/// `name` with the first suffix `-2`, `-3`… that `taken` says is free.
fn free_name(name: &[u8], taken: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut n: u64 = 2;
    loop {
        let mut candidate = name.to_vec();
        candidate.extend_from_slice(format!("-{n}").as_bytes());
        if !taken(&candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

/// Point the class names (`/C`: a name, or an array of names and revision numbers) of the copied
/// elements `order` at their new names in `renamed`. An indirect array shared by many elements is
/// renamed once, in a copy they share.
fn rename_classes(out: &mut Document, order: &[ObjRef], renamed: &HashMap<Vec<u8>, Vec<u8>>) -> Result<(), OrganizeError> {
    // Indirect `/C` values already read → their renamed copies (`None`: no name in them changed).
    let mut lists: HashMap<ObjRef, Option<ObjRef>> = HashMap::new();
    for copy in order {
        let Some(classes) = out.get(*copy).as_dict().and_then(|d| d.get(b"C").cloned()) else { continue };
        let value = match classes.as_ref().map(|r| last_reference(out, r)) {
            Some(r) => {
                let held = match lists.get(&r) {
                    Some(held) => *held,
                    None => {
                        let held = renamed_class_list(out, &out.get(r), renamed).map(|v| out.add(v));
                        lists.insert(r, held);
                        held
                    }
                };
                held.map(Object::Ref)
            }
            None => renamed_class_list(out, &classes, renamed),
        };
        // Set on the element itself: an indirect array it named stays as it was.
        if let Some(value) = value {
            out.update_dict(*copy, |d| d.set(b"C".to_vec(), value))?;
        }
    }
    Ok(())
}

/// The `/C` value `classes` with its names (direct or indirect) replaced by their new ones in
/// `renamed`, or `None` when none changed.
fn renamed_class_list(out: &Document, classes: &Object, renamed: &HashMap<Vec<u8>, Vec<u8>>) -> Option<Object> {
    let rename = |o: &Object| match &*out.resolve(o) {
        Object::Name(n) => renamed.get(n.as_slice()).map(|new| Object::Name(new.clone())),
        _ => None,
    };
    let Object::Array(list) = classes else { return rename(classes) };
    let mut changed = false;
    let list = list
        .iter()
        .map(|c| {
            let new = rename(c);
            changed |= new.is_some();
            new.unwrap_or_else(|| c.clone())
        })
        .collect();
    changed.then_some(Object::Array(list))
}

/// Set `key` (`/StructParents` or `/StructParent`) on the copied page, stream or annotation `r`.
fn set_key(out: &mut Document, r: ObjRef, key: &[u8], value: i64) -> Result<(), OrganizeError> {
    match &*out.get(r) {
        Object::Stream(s) => {
            let mut s = s.clone();
            s.dict.set(key.to_vec(), Object::Int(value));
            out.set(r, Object::Stream(s));
        }
        Object::Dict(_) => out.update_dict(r, |d| d.set(key.to_vec(), Object::Int(value)))?,
        _ => {}
    }
    Ok(())
}

/// Remove the parent-tree keys copied form XObjects brought along from their source, except on
/// `keyed`, the ones the new tree gave keys: left, they would name another source's entries.
fn clear_stale_keys(out: &mut Document, objects: &HashMap<ObjRef, ObjRef>, keyed: &HashSet<ObjRef>) -> Result<(), OrganizeError> {
    for copy in objects.values() {
        if keyed.contains(copy) {
            continue;
        }
        let held = out.get(*copy);
        let Object::Stream(s) = &*held else { continue };
        if !(s.dict.contains(b"StructParents") || s.dict.contains(b"StructParent")) {
            continue;
        }
        let mut s = s.clone();
        s.dict.remove(b"StructParents");
        s.dict.remove(b"StructParent");
        out.set(*copy, Object::Stream(s));
    }
    Ok(())
}

/// The entries of `value` (a kid, or an array of them; resolved), as a list.
fn list(src: &Document, value: Option<&Object>) -> Vec<Object> {
    let Some(value) = value else { return Vec::new() };
    match value {
        Object::Array(a) => a.clone(),
        Object::Ref(_) => match &*src.resolve(value) {
            Object::Array(a) => a.clone(),
            _ => vec![value.clone()],
        },
        Object::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

/// The PDF 2.0 standard structure namespace.
const PDF2_NAMESPACE: &[u8] = b"http://iso.org/pdf2/ssn";
/// The PDF 1.7 one, which an element without `/NS` is in.
const PDF1_NAMESPACE: &[u8] = b"http://iso.org/pdf/ssn";

/// The name (`/NS`) of the copied namespace dictionary `ns`.
fn namespace_name(out: &Document, ns: ObjRef) -> Option<Vec<u8>> {
    let held = out.get(ns);
    let name = out.resolve(held.as_dict()?.get(b"NS")?);
    name.as_string().map(|s| s.bytes.clone())
}

/// Whether the copied element's `/NS` (`ns`) is a standard structure namespace, where `Document`
/// and `Part` are both standard types. No `/NS` is the PDF 1.7 one.
fn standard_namespace(out: &Document, ns: Option<&Object>) -> bool {
    match ns {
        None | Some(Object::Null) => true,
        Some(ns) => ns.as_ref().and_then(|r| namespace_name(out, r)).is_some_and(|n| n == PDF2_NAMESPACE || n == PDF1_NAMESPACE),
    }
}

/// Whether `d` is part of the page tree or the structure tree, which an element's other entries
/// must not drag along.
fn structural(d: &Dict) -> bool {
    matches!(d.name(b"Type"), Some(b"Page" | b"Pages" | b"Catalog" | b"StructTreeRoot" | b"StructElem" | b"MCR" | b"OBJR"))
        || (d.contains(b"S") && d.contains(b"P"))
}

impl Walk<'_> {
    /// Copy an element's entry `v` from the source into `out`: what the pages brought along already
    /// is reused (`objects`), other objects are copied once (`values`, shared by everything copied
    /// from one source). A reference to the page tree or the structure tree becomes null. A value
    /// past [`MAX_VALUE_DEPTH`], or one read once the source's work (`nodes`) passes [`MAX_NODES`],
    /// is left out and the walk counts as `cut` (an array or dictionary stops there). An attached
    /// file the source holds encrypted (it was opened without the password its embedded files need)
    /// is refused, as the page copier refuses it. Of a source copied in part (`whole`), no attached
    /// file is copied.
    fn value(&mut self, out: &mut Document, v: &Object, depth: usize) -> Result<Object, OrganizeError> {
        if !self.spend() || depth > MAX_VALUE_DEPTH {
            self.cut = true;
            self.left_out = self.left_out.saturating_add(1);
            return Ok(Object::Null);
        }
        let deeper = depth.saturating_add(1);
        Ok(match v {
            Object::Ref(r) => {
                if let Some(c) = self.objects.get(r).or_else(|| self.values.get(r)) {
                    return Ok(Object::Ref(*c));
                }
                let held = self.src.get(*r);
                // A file attached to the source stays out of a partial copy (see `whole`).
                let attached = !self.whole;
                let skip = match &*held {
                    Object::Dict(d) => structural(d) || (attached && d.contains(b"EF")),
                    Object::Stream(s) => structural(&s.dict) || (attached && s.dict.name(b"Type") == Some(b"EmbeddedFile")),
                    _ => false,
                };
                if skip {
                    return Ok(Object::Null);
                }
                let copy = out.add(Object::Null);
                self.values.insert(*r, copy);
                let left_out = self.left_out;
                let mut copied = self.value(out, &held, deeper)?;
                if self.left_out != left_out {
                    // Cut short by a limit, which this use of the object hit by being deep: a
                    // shallower one gets a copy of its own rather than this one.
                    self.values.remove(r);
                }
                // The parent-tree keys of the source mean nothing here (the new tree's keys are
                // set on the pages' own copies); one left would name another owner's entry.
                if let Object::Stream(s) = &mut copied {
                    s.dict.remove(b"StructParents");
                    s.dict.remove(b"StructParent");
                } else if let Object::Dict(d) = &mut copied {
                    d.remove(b"StructParents");
                    d.remove(b"StructParent");
                }
                out.set(copy, copied);
                Object::Ref(copy)
            }
            Object::Array(a) => {
                let mut c = Vec::with_capacity(a.len().min(MAX_NODES.saturating_sub(self.nodes)));
                for x in a {
                    if self.nodes >= MAX_NODES {
                        self.cut = true;
                        break;
                    }
                    c.push(self.value(out, x, deeper)?);
                }
                Object::Array(c)
            }
            // An inline file specification can point to a stream with no /Type to identify it.
            Object::Dict(d) if !self.whole && d.contains(b"EF") => Object::Null,
            Object::Dict(d) => Object::Dict(self.dict(out, d, deeper)?),
            // Copied, its encrypted bytes would read as the file (see `copy`).
            Object::Stream(s) if self.src.reads_as_stored(s) => {
                return Err(OrganizeError::Invalid(
                    "an attached file is encrypted and the document was opened without its password: open it with the password to copy it".into(),
                ));
            }
            Object::Stream(s) => {
                let mut s = s.clone();
                s.dict = self.dict(out, &s.dict, deeper)?;
                Object::Stream(s)
            }
            other => other.clone(),
        })
    }

    /// [`Walk::value`] of each entry of `d`, stopping once the budget is spent.
    fn dict(&mut self, out: &mut Document, d: &Dict, depth: usize) -> Result<Dict, OrganizeError> {
        let mut c = Dict::new();
        for (k, x) in d.iter() {
            if self.nodes >= MAX_NODES {
                self.cut = true;
                break;
            }
            c.set(k.clone(), self.value(out, x, depth)?);
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_stops_copying_once_the_budget_is_spent() {
        let (src, mut out) = (Document::new_empty(), Document::new_empty());
        let (pages, objects) = (HashMap::new(), HashMap::new());
        let mut dict = Dict::new();
        for i in 0..10 {
            dict.set(format!("K{i}").into_bytes(), Object::Int(1));
        }
        for (depth, expected) in [(0, Object::Int(1)), (MAX_VALUE_DEPTH, Object::Null)] {
            let mut walk = Walk::new(&src, &pages, &objects, 0, true);
            walk.nodes = MAX_NODES - 3;
            let copied = walk.value(&mut out, &Object::Array(vec![Object::Int(1); 10]), depth).unwrap();
            // The array itself and two entries fit; the loop stops there rather than reading on.
            assert_eq!(copied.as_array().map(Vec::as_slice), Some([expected.clone(), expected.clone()].as_slice()));
            assert_eq!(walk.nodes, MAX_NODES);
            assert!(walk.cut);

            let mut walk = Walk::new(&src, &pages, &objects, 0, true);
            walk.nodes = MAX_NODES - 3;
            let copied = walk.value(&mut out, &Object::Dict(dict.clone()), depth).unwrap();
            assert_eq!(copied.as_dict().map(Dict::len), Some(2));
            assert_eq!(copied.as_dict().and_then(|d| d.get(b"K0")), Some(&expected));
            assert_eq!(walk.nodes, MAX_NODES);
            assert!(walk.cut);
        }
    }

    #[test]
    fn ref_arrays_are_shared_by_the_end_of_a_chain_and_not_read_once_the_budget_is_spent() {
        let mut src = Document::new_empty();
        let named = src.add(Object::Null);
        let array = src.add(Object::Array(vec![Object::Ref(named); 5]));
        // Two elements reach the one array through a reference of their own each.
        let (first, second) = (src.add(Object::Ref(array)), src.add(Object::Ref(array)));
        let mut out = Document::new_empty();
        let target = out.add(Object::Null);
        let (a, b) = (out.add(Object::Dict(Dict::new())), out.add(Object::Dict(Dict::new())));
        let (pages, objects) = (HashMap::new(), HashMap::new());
        let walk_with = |nodes: usize, out: &mut Document| {
            let mut walk = Walk::new(&src, &pages, &objects, 0, true);
            walk.elements.insert(named, target);
            walk.refs = vec![(a, Object::Ref(first)), (b, Object::Ref(second))];
            walk.nodes = nodes;
            walk.resolve_refs(out).unwrap();
            walk
        };
        let walk = walk_with(0, &mut out);
        let held = |out: &Document, e: ObjRef| out.get(e).as_dict().and_then(|d| d.get(b"Ref")).and_then(Object::as_ref);
        assert!(held(&out, a).is_some());
        assert_eq!(held(&out, a), held(&out, b), "one copy for both");
        assert_eq!(walk.nodes, 5, "the array was read once");

        // The budget is spent: nothing is read, and no array is copied.
        let mut out = Document::new_empty();
        let target = out.add(Object::Null);
        let (a, b) = (out.add(Object::Dict(Dict::new())), out.add(Object::Dict(Dict::new())));
        let before = out.add(Object::Null).num;
        let mut walk = Walk::new(&src, &pages, &objects, 0, true);
        walk.elements.insert(named, target);
        walk.refs = vec![(a, Object::Ref(first)), (b, Object::Ref(second))];
        walk.nodes = MAX_NODES + 1;
        walk.cut = true;
        walk.resolve_refs(&mut out).unwrap();
        assert_eq!(walk.nodes, MAX_NODES + 1);
        assert_eq!(out.add(Object::Null).num, before + 1, "no array was added");
        assert!(held(&out, a).is_none() && held(&out, b).is_none());
    }

    #[test]
    fn reading_the_id_tree_spends_the_sources_budget() {
        // Many nodes sharing one array of entries: read in full, the entries grow with the square
        // of the file. Near the end of the budget, the read stops short and counts as a cut.
        const KIDS: usize = 20;
        const ENTRIES: usize = 100;
        let mut src = Document::new_empty();
        let element = src.add(Object::Null);
        let mut names = Vec::new();
        for i in 0..ENTRIES {
            names.push(Object::String(PdfString { bytes: format!("id{i}").into_bytes(), hex: false }));
            names.push(Object::Ref(element));
        }
        let names = src.add(Object::Array(names));
        let kid = |names: ObjRef| {
            let mut d = Dict::new();
            d.set(b"Names".to_vec(), Object::Ref(names));
            Object::Dict(d)
        };
        let mut tree = Dict::new();
        tree.set(b"Kids".to_vec(), Object::Array((0..KIDS).map(|_| kid(names)).collect()));
        let tree = Object::Dict(tree);

        let (pages, objects) = (HashMap::new(), HashMap::new());
        let mut out = Document::new_empty();
        let copy = out.add(Object::Null);
        let read = |nodes: usize| {
            let mut walk = Walk::new(&src, &pages, &objects, 0, true);
            walk.elements.insert(element, copy);
            walk.nodes = nodes;
            let found = walk.ids_from(Some(&tree)).len();
            (found, walk.nodes, walk.cut)
        };
        // With the budget to spare, every entry of every node is read, and each is counted.
        let (found, spent, cut) = read(0);
        assert_eq!((found, cut), (KIDS * ENTRIES, false));
        assert!(spent >= found, "{spent} read for {found} entries");
        // Near its end, the read stops, and the tree counts as cut.
        let (found, spent, cut) = read(MAX_NODES - ENTRIES);
        assert!(cut && found < ENTRIES, "{found} entries read");
        assert!(spent <= MAX_NODES + 1);
    }

    #[test]
    fn comparing_class_maps_stays_within_one_budget_per_source() {
        // Every class of both files is the same long array, so each comparison reads all of it.
        const LONG: usize = 1000;
        let classes = MAX_COMPARED / LONG * 2;
        let mut src = Document::new_empty();
        let attrs = src.add(Object::Array(vec![Object::Int(1); LONG]));
        let mut class_map = Dict::new();
        for i in 0..classes {
            class_map.set(format!("C{i}").into_bytes(), Object::Ref(attrs));
        }
        let mut root = Dict::new();
        root.set(b"ClassMap".to_vec(), Object::Dict(class_map));
        let catalog = src.root().unwrap();
        src.update_dict(catalog, |c| c.set(b"StructTreeRoot".to_vec(), Object::Dict(root))).unwrap();

        let (mut out, mut tags) = (Document::new_empty(), Tags::default());
        for _ in 0..2 {
            tags.add(&mut out, &src, &HashMap::new(), &HashMap::new(), true).unwrap();
        }
        // A class found the same was read whole; one not read to its end took a new name.
        let renamed = tags.class_map.len() - classes;
        let read = (classes - renamed) * LONG;
        assert!(read > 0 && read <= MAX_COMPARED, "{read} values read for {classes} classes");
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    /// A classic-xref PDF from object bodies (object i+1 = `bodies[i]`).
    fn doc(bodies: &[&str]) -> Document {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, b) in bodies.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{b}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", bodies.len() + 1).as_bytes());
        Document::open(std::sync::Arc::new(out)).expect("opens")
    }

    /// Review on #7333: a marked-content ID written as a reference to an integer (`/K [7 0 R]`,
    /// object 7 being `0`) is content on the element's page, as a direct one is. The index read it
    /// as an element with nothing in it, and said the paragraph had no content on page 2, so a
    /// part's walk would pass it over once the walk itself reads such IDs.
    #[test]
    fn an_indirect_marked_content_id_places_its_element_on_its_page() {
        let src = doc(&[
            "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo << /Marked true >> >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >>",
            "<< /Type /Page /Parent 2 0 R >>",
            "<< /Type /Page /Parent 2 0 R /StructParents 0 >>",
            "<< /Type /StructTreeRoot /K 6 0 R >>",
            "<< /Type /StructElem /S /P /P 5 0 R /Pg 4 0 R /K [7 0 R] >>",
            "0",
        ]);
        let index = PageIndex::build(&src).expect("an index");
        let r = |n| ObjRef::new(n, 0);
        let on = |page: u32| HashMap::from([(r(page), r(page))]);
        assert!(!index.misses(r(6), &on(4)), "the paragraph has content on page 2");
        assert!(index.misses(r(6), &on(3)), "and none on page 1");
    }
}
