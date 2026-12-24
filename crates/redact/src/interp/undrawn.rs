//! The XObjects a redacted page lists but no longer draws (#10986). Opening grouped text for
//! editing, or ungrouping it, copies a form's content into the page and stops drawing the form,
//! which the page's resources still name. The redaction cleans the copy and never meets the
//! original, so a full save would keep what was removed.

use super::prune::{drawn_through, resource_holders, with_aliases};
use super::{DecodeBudget, Dict, Document, HashMap, HashSet, MAX_DEPTH, ObjRef, Object, Pieces, Rc, RedactError, page_streams, res_dict};

/// The most streams drawing XObjects one run follows, over all the pages it reads.
const MAX_VISITS: usize = 2_000_000;

/// Unlink the XObjects that a page of `redacted` (0-based, already rewritten) lists and doesn't
/// draw from that page and, when no page that lists them draws them, from every page-tree node
/// that names them: a page that shared or inherited its resources before the edit leaves the
/// original named there. Returns those no page draws, for [`super::unlink_doomed`] to take out of
/// the resources of forms. What only other pages list is left alone.
///
/// Other pages are read only when they list something a redacted page left over, until all of it
/// is found drawn. Fails when what a page draws can't all be read and something may be left over:
/// it may hold what was removed, or still be drawn.
pub(crate) fn unlink_leftovers(doc: &mut Document, redacted: &[usize]) -> Result<Vec<ObjRef>, RedactError> {
    let pages = pdfcraft_model::pages(doc);
    let mut reader = Reader::default();
    let mut left: HashSet<ObjRef> = HashSet::new();
    let mut drawn: HashSet<ObjRef> = HashSet::new();
    for (i, page) in redacted.iter().filter_map(|&i| Some((i, pages.get(i)?))) {
        let mut undrawn = reader.look_in(doc, resources_of(&page.dict)).xobjects.objects.clone();
        if undrawn.is_empty() {
            continue;
        }
        let (here, whole) = reader.drawn_by(doc, &page.dict, i);
        undrawn.retain(|r| !here.contains(r));
        drawn.extend(here);
        if undrawn.is_empty() {
            continue;
        }
        if !whole {
            return Err(cannot_tell(i));
        }
        unlink(doc, page.obj, &undrawn, &mut HashMap::new())?;
        left.extend(undrawn);
    }
    left.retain(|r| !drawn.contains(r));
    let done: HashSet<ObjRef> = redacted.iter().filter_map(|&i| pages.get(i)).map(|p| p.obj).collect();
    let mut unread = Vec::new();
    for (i, page) in pages.iter().enumerate().filter(|(_, p)| !done.contains(&p.obj)) {
        if left.is_empty() {
            break;
        }
        let here = reader.look_in(doc, resources_of(&page.dict));
        if here.xobjects.objects.is_disjoint(&left) {
            continue;
        }
        let (drawn, whole) = reader.drawn_by(doc, &page.dict, i);
        for r in &drawn {
            left.remove(r);
        }
        if !whole {
            unread.push((i, here));
        }
    }
    // Of a page that can't all be read, only what no other page is known to draw is in doubt.
    if let Some((i, _)) = unread.iter().find(|(_, here)| !here.xobjects.objects.is_disjoint(&left)) {
        return Err(cannot_tell(*i));
    }
    if !left.is_empty() {
        let mut copies = HashMap::new();
        for (node, _) in resource_holders(doc).0 {
            unlink(doc, node, &left, &mut copies)?;
        }
    }
    Ok(left.into_iter().collect())
}

fn cannot_tell(page: usize) -> RedactError {
    let reason = "what it draws can't all be read, so an image or form it only lists may still hold what was removed".to_string();
    RedactError::PageRefused { page: page + 1, reason }
}

/// The `/Resources` of a page, as written.
fn resources_of(page: &Dict) -> Object {
    page.get(b"Resources").cloned().unwrap_or(Object::Null)
}

/// Take the names of `gone` out of the XObject resources of the page-tree node `node`. A
/// dictionary other nodes may share is replaced by a copy, itself shared (`copies`, by the
/// original) by the nodes that named the original.
fn unlink(doc: &mut Document, node: ObjRef, gone: &HashSet<ObjRef>, copies: &mut HashMap<ObjRef, Object>) -> Result<(), RedactError> {
    let Some(value) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources").cloned()) else { return Ok(()) };
    let new = match value.as_ref().and_then(|r| copies.get(&r)) {
        Some(copy) => copy.clone(),
        None => {
            let Some(mut res) = doc.resolve(&value).as_dict().cloned() else { return Ok(()) };
            let Some(table) = res.get(b"XObject").cloned() else { return Ok(()) };
            let pruned = match table.as_ref().and_then(|r| copies.get(&r)) {
                Some(copy) => copy.clone(),
                None => {
                    let old = res_dict(doc, &res, b"XObject");
                    let kept: Dict =
                        old.iter().filter(|(_, v)| !v.as_ref().is_some_and(|r| gone.contains(&r))).map(|(n, v)| (n.clone(), v.clone())).collect();
                    if kept.iter().count() == old.iter().count() {
                        return Ok(());
                    }
                    share(doc, &table, kept, copies)
                }
            };
            res.set(b"XObject".to_vec(), pruned);
            share(doc, &value, res, copies)
        }
    };
    doc.update_dict(node, |d| d.set(b"Resources".to_vec(), new))?;
    Ok(())
}

/// `new` as what replaces `old`: an object of its own, noted in `copies`, where `old` is a
/// reference, and written in place where `old` is.
fn share(doc: &mut Document, old: &Object, new: Dict, copies: &mut HashMap<ObjRef, Object>) -> Object {
    let Some(r) = old.as_ref() else { return Object::Dict(new) };
    let copy = Object::Ref(doc.add(Object::Dict(new)));
    copies.insert(r, copy.clone());
    copy
}

/// An XObject resource dictionary, and the objects it names.
struct Table {
    names: Dict,
    objects: HashSet<ObjRef>,
}

/// What a resource dictionary holds that can draw.
struct Found {
    xobjects: Rc<Table>,
    /// Its tiling patterns, its soft masks' groups, and the glyphs of its Type 3 fonts without
    /// resources of their own.
    streams: Vec<ObjRef>,
    /// Its other Type 3 fonts: the font, its resources and its glyphs, which look there first.
    fonts: Vec<(Option<ObjRef>, Object, Vec<ObjRef>)>,
}

/// Where a stream's names are looked up: its XObject resources, then those of what draws it
/// (`up`), and so on to the page's.
struct Lookup {
    xobjects: Rc<Table>,
    up: Option<usize>,
    /// The form or font whose resources these are, to stop where it draws itself.
    of: Option<ObjRef>,
    depth: usize,
}

/// Resources still to look through: whose they are, and what looks its names up in them.
struct Pending {
    resources: Object,
    up: Option<usize>,
    of: Option<ObjRef>,
    names: Rc<Vec<Vec<u8>>>,
    streams: Vec<ObjRef>,
}

/// Finds what pages draw. The names each stream draws and what each resource dictionary holds are
/// kept, so what many pages share is read once. Nothing kept goes stale: [`unlink`] replaces the
/// dictionaries it prunes and changes none.
#[derive(Default)]
struct Reader {
    names: HashMap<ObjRef, Option<Rc<Vec<Vec<u8>>>>>,
    tables: HashMap<ObjRef, Rc<Table>>,
    found: HashMap<ObjRef, Rc<Found>>,
    visits: usize,
}

impl Reader {
    /// The XObjects `page` (0-based `index`) draws: from its content, its annotations'
    /// appearances, the tiling patterns, Type 3 glyphs and soft masks its resources list, and the
    /// forms any of those draw. Unlike `names_drawn` it reads only forms that are
    /// drawn, each name looked up where it is drawn, so a form left over that draws a form of the
    /// same name of its own isn't taken for drawn. The flag says whether all of it could be read.
    fn drawn_by(&mut self, doc: &Document, page: &Dict, index: usize) -> (HashSet<ObjRef>, bool) {
        // One stream may end with a name its `Do` begins the next with: read them as one.
        let (content, mut whole) = match page_streams(doc, page, index) {
            Ok((_, data)) => (xobject_names(Pieces::join(&data).data()), true),
            Err(_) => (Vec::new(), false),
        };
        let mut appearances = Vec::new();
        for annotation in crate::annots_of(doc, page) {
            let Some(refs) = doc.resolve(&annotation).as_dict().map(|d| crate::appearance_refs(doc, d)) else { continue };
            whole &= refs.is_some();
            appearances.extend(refs.into_iter().flatten());
        }

        let mut budget = DecodeBudget::page();
        let mut drawn = HashSet::new();
        let mut lookups: Vec<Lookup> = Vec::new();
        let mut seen: HashSet<(ObjRef, usize)> = HashSet::new();
        let mut streams: Vec<(ObjRef, usize)> = Vec::new();
        let mut pending = vec![Pending { resources: resources_of(page), up: None, of: None, names: Rc::new(content), streams: appearances }];
        loop {
            // The names to look up now, and where.
            let (names, at) = if let Some(next) = pending.pop() {
                let depth = next.up.and_then(|up| lookups.get(up)).map_or(0, |up| up.depth + 1);
                if depth > MAX_DEPTH {
                    whole = false;
                    continue;
                }
                let at = lookups.len();
                let found = self.look_in(doc, next.resources);
                lookups.push(Lookup { xobjects: found.xobjects.clone(), up: next.up, of: next.of, depth });
                streams.extend(next.streams.into_iter().chain(found.streams.iter().copied()).map(|r| (r, at)));
                for (font, resources, glyphs) in found.fonts.iter().filter(|(font, ..)| !draws_itself(&lookups, at, *font)) {
                    let (resources, streams) = (resources.clone(), glyphs.clone());
                    pending.push(Pending { resources, up: Some(at), of: *font, names: Rc::default(), streams });
                }
                (next.names, at)
            } else if let Some((r, at)) = streams.pop() {
                if !seen.insert((r, at)) {
                    continue;
                }
                let object = doc.resolve(&Object::Ref(r));
                let Object::Stream(s) = &*object else { continue };
                if s.dict.name(b"Subtype") == Some(b"Image") {
                    continue;
                }
                let own = s.dict.get(b"Resources").filter(|o| doc.resolve(o).as_dict().is_some());
                let names = match (self.names_in(doc, r, s, &mut budget), own) {
                    (Some(names), _) => names,
                    // It can't be read. With resources of its own it is taken to draw all they
                    // list, and nothing of the page's, as `names_content_draws` takes it.
                    (None, Some(own)) if budget.refused() == 0 => {
                        Rc::new(self.look_in(doc, own.clone()).xobjects.names.iter().map(|(n, _)| n.to_vec()).collect())
                    }
                    (None, _) => {
                        whole = false;
                        continue;
                    }
                };
                if names.is_empty() && own.is_none() {
                    continue;
                }
                self.visits += 1;
                if self.visits > MAX_VISITS {
                    return (drawn, false);
                }
                if let Some(resources) = own {
                    if !draws_itself(&lookups, at, Some(r)) {
                        pending.push(Pending { resources: resources.clone(), up: Some(at), of: Some(r), names, streams: Vec::new() });
                    }
                    continue;
                }
                (names, at)
            } else {
                break;
            };
            for name in names.iter() {
                if let Some(r) = find(&lookups, at, name) {
                    drawn.insert(r);
                    streams.push((r, at));
                }
            }
        }
        // A repaired file may name one object under two generations.
        let drawn: Vec<ObjRef> = drawn.into_iter().collect();
        (with_aliases(doc, &drawn), whole)
    }

    /// What the resource dictionary `resources`, or the one it refers to, holds that can draw.
    fn look_in(&mut self, doc: &Document, resources: Object) -> Rc<Found> {
        let r = resources.as_ref();
        if let Some(known) = r.and_then(|r| self.found.get(&r)) {
            return known.clone();
        }
        let resolved = doc.resolve(&resources);
        let none = Dict::new();
        let res = resolved.as_dict().unwrap_or(&none);
        let mut found = Found { xobjects: self.table(doc, res), streams: Vec::new(), fonts: Vec::new() };
        for kind in [b"Pattern".as_slice(), b"ExtGState"] {
            if let Some(entries) = res.get(kind) {
                found.streams.extend(drawn_through(doc, &Dict::from_iter([(kind.to_vec(), entries.clone())])).0);
            }
        }
        // A Type 3 font at a time, to tell which glyphs look in which font's resources.
        for (name, font) in res_dict(doc, res, b"Font").iter() {
            let only = Dict::from_iter([(name.clone(), font.clone())]);
            let (glyphs, mut own) = drawn_through(doc, &Dict::from_iter([(b"Font".to_vec(), Object::Dict(only))]));
            match own.pop() {
                Some(resources) => found.fonts.push((font.as_ref(), Object::Dict(resources), glyphs)),
                None => found.streams.extend(glyphs),
            }
        }
        let found = Rc::new(found);
        if let Some(r) = r {
            self.found.insert(r, found.clone());
        }
        found
    }

    /// The XObject resources of `res`.
    fn table(&mut self, doc: &Document, res: &Dict) -> Rc<Table> {
        let r = res.get(b"XObject").and_then(Object::as_ref);
        if let Some(known) = r.and_then(|r| self.tables.get(&r)) {
            return known.clone();
        }
        let names = res_dict(doc, res, b"XObject");
        let objects = names.iter().filter_map(|(_, v)| v.as_ref()).collect();
        let table = Rc::new(Table { names, objects });
        if let Some(r) = r {
            self.tables.insert(r, table.clone());
        }
        table
    }

    /// The names the stream `s`, object `r`, draws; `None` when it doesn't decode.
    fn names_in(&mut self, doc: &Document, r: ObjRef, s: &pdfcraft_cos::Stream, budget: &mut DecodeBudget) -> Option<Rc<Vec<Vec<u8>>>> {
        if let Some(known) = self.names.get(&r) {
            return known.clone();
        }
        let refused = budget.refused();
        let names = budget.decode(&doc.with_direct_parms(s)).ok().map(|data| Rc::new(xobject_names(&data)));
        // Refused for what this page read before it, it may still read for the next.
        if budget.refused() == refused {
            self.names.insert(r, names.clone());
        }
        names
    }
}

/// The names `content` draws with `Do`, each once.
fn xobject_names(content: &[u8]) -> Vec<Vec<u8>> {
    let names: HashSet<Vec<u8>> =
        pdfcraft_content::ops(content).filter(|op| op.is("Do")).filter_map(|op| op.last_name().map(<[u8]>::to_vec)).collect();
    names.into_iter().collect()
}

/// The object `name` stands for in the lookup `at`: its own entry, else the nearest one up.
fn find(lookups: &[Lookup], at: usize, name: &[u8]) -> Option<ObjRef> {
    let mut next = Some(at);
    while let Some(l) = next.and_then(|i| lookups.get(i)) {
        if let Some(v) = l.xobjects.names.get(name) {
            return v.as_ref();
        }
        next = l.up;
    }
    None
}

/// Whether the lookup `at` is already inside `r`: what it draws there was looked at.
fn draws_itself(lookups: &[Lookup], at: usize, r: Option<ObjRef>) -> bool {
    let mut next = r.and(Some(at));
    while let Some(l) = next.and_then(|i| lookups.get(i)) {
        if l.of == r {
            return true;
        }
        next = l.up;
    }
    false
}
