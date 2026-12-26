//! The XObjects a redacted page lists but no longer draws (#10986). Opening grouped text for
//! editing, or ungrouping it, copies a form's content into the page and stops drawing the form,
//! which the page's resources still name. The redaction cleans the copy and never meets the
//! original, so a full save would keep what was removed.

use super::prune::{resource_holders, with_aliases};
use super::{DecodeBudget, Dict, Document, HashMap, HashSet, ObjRef, Object, Pieces, Rc, RedactError, page_streams, res_dict};
use pdfcraft_model::Page;

/// The most steps one run takes to find what pages draw: each entry of a resource dictionary,
/// stream and name it looks at is one. [`leading_to`] isn't counted: it walks each object once.
const MAX_STEPS: usize = 10_000_000;

/// Unlink the XObjects that a page of `redacted` (0-based, already rewritten) lists and doesn't
/// draw, and those inside them, from every resource dictionary that pages reach, when no page draws
/// them. What only other pages list is left alone.
///
/// Other pages, page templates included ([`named_pages`]), are read only when they lead to something
/// a redacted page left over, until all of it is found drawn. Fails when what may draw something
/// left over can't all be read: it may hold what was removed, or still be drawn.
///
/// `unshown` are the Type 3 glyphs that no page shows, though a form that nothing draws does
/// ([`crate::type3::unlink_type3`], which has just removed all others): they draw nothing.
pub(crate) fn unlink_leftovers(doc: &mut Document, redacted: &[usize], unshown: HashSet<(ObjRef, ObjRef)>) -> Result<(), RedactError> {
    let mut pages = pdfcraft_model::pages(doc);
    let mut reader = Reader { unshown, ..Reader::default() };
    let mut read = Vec::new();
    let mut undrawn = Vec::new();
    let mut left: HashSet<ObjRef> = HashSet::new();
    for (i, page) in redacted.iter().filter_map(|&i| Some((i, pages.get(i)?))) {
        let top = reader.scope(doc, &resources_of(&page.dict));
        let mut listed: HashSet<ObjRef> = top.xobjects.iter().filter_map(|(_, v)| v.as_ref()).collect();
        if listed.is_empty() {
            continue;
        }
        let mut drawn = reader.drawn_by(doc, &page.dict, top, i);
        listed.retain(|r| !drawn.surely.contains(r));
        let mut inside: Vec<ObjRef> = listed.iter().copied().collect();
        while let Some(r) = inside.pop().filter(|_| drawn.whole) {
            let object = doc.resolve(&Object::Ref(r));
            let Some(own) = object.as_dict().and_then(|d| d.get(b"Resources")) else { continue };
            let held = reader.scope(doc, own).xobjects.clone();
            reader.steps += held.len();
            drawn.whole = reader.steps <= MAX_STEPS;
            inside.extend(held.iter().filter_map(|(_, v)| v.as_ref()).filter(|r| !drawn.surely.contains(r) && listed.insert(*r)));
        }
        left.extend(&listed);
        listed.retain(|r| drawn.whole && !drawn.maybe.contains(r));
        undrawn.push((i, page.obj, listed));
        read.push((i, drawn));
    }
    if left.is_empty() {
        return Ok(());
    }
    for r in read.iter().flat_map(|(_, drawn)| &drawn.surely) {
        left.remove(r);
    }
    let numbered = pages.len();
    pages.extend(named_pages(doc, &pages));
    // A template without resources draws through the first page's, as `pdfcraft-organize` gives it
    // those when a form shows it.
    let lent = pages.first().map(|first| reader.scope(doc, &resources_of(&first.dict)));
    let (leading, tables) = leading_to(doc, &pages, &left);
    let done: HashSet<ObjRef> = redacted.iter().filter_map(|&i| pages.get(i)).map(|p| p.obj).collect();
    for (i, page) in pages.iter().enumerate().filter(|(_, p)| !done.contains(&p.obj)) {
        let lent = lent.as_ref().filter(|_| i >= numbered && !page.dict.contains(b"Resources"));
        if left.is_empty() {
            break;
        }
        if lent.is_none() && !leading.contains(&page.obj) {
            continue;
        }
        let top = lent.map_or_else(|| reader.scope(doc, &resources_of(&page.dict)), Rc::clone);
        let drawn = reader.drawn_by(doc, &page.dict, top, i);
        for r in &drawn.surely {
            left.remove(r);
        }
        read.push((i, drawn));
    }
    // What one page may draw is in doubt only while no other page is known to draw it.
    if let Some((i, _)) = read.iter().find(|(_, drawn)| !left.is_empty() && !drawn.whole || drawn.maybe.iter().any(|r| left.contains(r))) {
        let reason = "what it draws can't all be read, so an image or form it only lists may still hold what was removed";
        return Err(if *i < numbered {
            RedactError::PageRefused { page: i + 1, reason: reason.to_string() }
        } else {
            RedactError::Refused(format!("a page template shares resources with a redacted page: {reason}"))
        });
    }
    let known: HashSet<ObjRef> = pages.iter().map(|p| p.obj).collect();
    let (holders, _, cut) = resource_holders(doc);
    if !left.is_empty() && (cut || holders.iter().flat_map(|(_, users)| users).any(|page| !known.contains(page))) {
        return Err(RedactError::Refused("the page tree has pages that can't be reached, and they may draw what was removed".into()));
    }

    let gone = with_aliases(doc, &left.iter().copied().collect::<Vec<_>>());
    for r in leading {
        let pruned = doc.get(r).as_dict().and_then(|d| Some(without(d, &gone, tables.contains(&r))).filter(|new| new != d));
        if let Some(pruned) = pruned {
            doc.update_dict(r, |d| *d = pruned)?;
        }
    }
    // What another page draws stays in the file, but the redacted page no longer lists it, unless a
    // template may draw it through the first page's resources.
    for (i, page, mut listed) in undrawn {
        listed.retain(|r| !left.contains(r) && (i > 0 || pages.len() == numbered));
        let resources = doc.get(page).as_dict().and_then(|d| d.get(b"Resources")).and_then(|r| doc.resolve(r).as_dict().cloned());
        if let Some(mut res) = resources.filter(|_| !listed.is_empty()) {
            let table = without(&res_dict(doc, &res, b"XObject"), &listed, true);
            res.set(b"XObject".to_vec(), Object::Dict(table));
            doc.update_dict(page, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
        }
    }
    Ok(())
}

/// The pages that the name dictionary's `/Templates` and `/Pages` trees name and that `pages`
/// doesn't have (ISO 32000-2, 7.7.4): forms add pages from them, so what they draw is drawn.
pub(crate) fn named_pages(doc: &Document, pages: &[Page]) -> Vec<Page> {
    let names = doc.root().and_then(|root| doc.get(root).as_dict().map(|d| res_dict(doc, d, b"Names"))).unwrap_or_default();
    let mut seen: HashSet<ObjRef> = pages.iter().map(|p| p.obj).collect();
    let mut nodes: Vec<Object> = [b"Templates".as_slice(), b"Pages"].iter().filter_map(|tree| names.get(tree).cloned()).collect();
    let mut found = Vec::new();
    while let Some(node) = nodes.pop() {
        if node.as_ref().is_some_and(|r| !seen.insert(r)) {
            continue;
        }
        let node = doc.resolve(&node);
        let list = |key: &[u8]| node.as_dict().and_then(|d| doc.resolve(d.get(key)?).as_array().cloned()).unwrap_or_default();
        nodes.extend(list(b"Kids"));
        for obj in list(b"Names").chunks(2).filter_map(|pair| pair.get(1)?.as_ref()) {
            if let Some(dict) = doc.get(obj).as_dict().filter(|_| seen.insert(obj)).cloned() {
                found.push(Page { obj, dict });
            }
        }
    }
    found
}

/// The `/Resources` of a page, as written.
fn resources_of(page: &Dict) -> Object {
    page.get(b"Resources").cloned().unwrap_or(Object::Null)
}

/// `d` without the entries of XObject resources that name one of `gone`, in the dictionaries
/// written inside it too. `table` says that `d` is itself XObject resources.
fn without(d: &Dict, gone: &HashSet<ObjRef>, table: bool) -> Dict {
    fn value(v: &Object, gone: &HashSet<ObjRef>, table: bool) -> Object {
        match v {
            Object::Dict(d) => Object::Dict(without(d, gone, table)),
            Object::Array(a) => Object::Array(a.iter().map(|v| value(v, gone, false)).collect()),
            other => other.clone(),
        }
    }
    d.iter()
        .filter(|(_, v)| !(table && v.as_ref().is_some_and(|r| gone.contains(&r))))
        .map(|(name, v)| (name.clone(), value(v, gone, &**name == b"XObject")))
        .collect()
}

/// The pages, page-tree nodes, and objects their resources and annotations' appearances refer to,
/// from which one of `left` is reached. Every object is walked once, by any reference.
/// Then those of all the objects walked that are XObject resources.
fn leading_to(doc: &Document, pages: &[Page], left: &HashSet<ObjRef>) -> (HashSet<ObjRef>, HashSet<ObjRef>) {
    let (mut leading, mut tables) = (HashSet::new(), HashSet::new());
    if left.is_empty() {
        return (leading, tables);
    }
    let mut named_by: HashMap<ObjRef, Vec<ObjRef>> = HashMap::new();
    let mut todo: Vec<ObjRef> = Vec::new();
    let mut note = |from: ObjRef, object: &Object, todo: &mut Vec<ObjRef>| {
        // An object that is only a reference stands for what it names.
        let mut values = vec![(object, tables.contains(&from))];
        while let Some((value, table)) = values.pop() {
            match value {
                Object::Ref(r) => {
                    if table {
                        tables.insert(*r);
                    }
                    named_by
                        .entry(*r)
                        .or_insert_with(|| {
                            todo.push(*r);
                            Vec::new()
                        })
                        .push(from);
                }
                Object::Array(a) => values.extend(a.iter().map(|v| (v, false))),
                other => values.extend(other.as_dict().into_iter().flat_map(Dict::iter).map(|(name, v)| (v, &**name == b"XObject"))),
            }
        }
    };
    for page in pages {
        note(page.obj, &resources_of(&page.dict), &mut todo);
        for annotation in crate::annots_of(doc, &page.dict) {
            if let Some(look) = doc.resolve(&annotation).as_dict().and_then(|d| d.get(b"AP")) {
                note(page.obj, look, &mut todo);
            }
        }
    }
    for (node, _) in resource_holders(doc).0 {
        if let Some(resources) = doc.get(node).as_dict().and_then(|d| d.get(b"Resources")) {
            note(node, resources, &mut todo);
        }
    }
    while let Some(r) = todo.pop() {
        note(r, &doc.get(r), &mut todo);
    }
    let mut up: Vec<ObjRef> = with_aliases(doc, &left.iter().copied().collect::<Vec<_>>()).into_iter().collect();
    while let Some(r) = up.pop() {
        for from in named_by.remove(&r).unwrap_or_default() {
            if leading.insert(from) {
                up.push(from);
            }
        }
    }
    (leading, tables)
}

/// What a resource dictionary holds that can draw. What draws through it looks names up here and
/// nowhere else (ISO 32000-2, 7.8.3).
struct Scope {
    id: usize,
    xobjects: Rc<Dict>,
    /// Its tiling patterns and its soft masks' groups.
    streams: Vec<ObjRef>,
    /// Its Type 3 fonts, those its graphics states set too: their own resources, and the glyphs
    /// that pages show.
    fonts: Vec<(Option<Object>, Vec<ObjRef>)>,
}

/// What a stream draws: the names it draws with `Do`, or `None` when it can't all be read, and its
/// own resources.
#[derive(Clone)]
struct Content {
    names: Option<Rc<HashSet<Vec<u8>>>>,
    own: Option<Rc<Scope>>,
}

/// The XObjects a page draws.
struct Drawn {
    surely: HashSet<ObjRef>,
    /// What it may draw besides, by something that can't be read.
    maybe: HashSet<ObjRef>,
    /// Whether these are all there are.
    whole: bool,
}

/// Finds what pages draw. What each stream draws and each resource dictionary holds is kept, so
/// what many pages share is read once.
#[derive(Default)]
struct Reader {
    /// By the dictionary, or the reference to it, as written.
    scopes: HashMap<Vec<u8>, Rc<Scope>>,
    tables: HashMap<ObjRef, Rc<Dict>>,
    contents: HashMap<ObjRef, Content>,
    steps: usize,
    /// Fonts and their glyph programs that no page shows.
    unshown: HashSet<(ObjRef, ObjRef)>,
}

impl Reader {
    /// The XObjects `page` (0-based `index`) draws through the resources `top`: from its content, its
    /// annotations' appearances, the tiling patterns, soft masks and Type 3 glyphs its resources
    /// list, and the forms any of those draw. Each stream is looked at once for each resource
    /// dictionary it draws through, however many ways lead there.
    ///
    /// Something that can't be read to its end may draw all that its resources list. A name that a
    /// stream's own resources don't have may be what some reader takes from the resources around
    /// them, so it may draw what any on the page have under it.
    fn drawn_by(&mut self, doc: &Document, page: &Dict, top: Rc<Scope>, index: usize) -> Drawn {
        let mut budget = DecodeBudget::page();
        // One stream may end with a name its `Do` begins the next with: read them as one.
        let names = page_streams(doc, page, index).ok().and_then(|(_, data)| xobject_names(Pieces::join(&data).data()));
        let mut whole = true;
        let mut streams: Vec<(ObjRef, Rc<Scope>)> = Vec::new();
        for annotation in crate::annots_of(doc, page) {
            let looks = doc.resolve(&annotation).as_dict().map_or_else(|| Some(HashSet::new()), |d| crate::appearance_refs(doc, d));
            whole &= looks.is_some();
            streams.extend(looks.into_iter().flatten().map(|r| (r, top.clone())));
        }
        let mut next = vec![(Content { names, own: None }, top.clone())];
        let mut surely = None;
        let mut drawn: HashSet<ObjRef> = HashSet::new();
        let mut seen: HashSet<(ObjRef, usize)> = HashSet::new();
        let mut entered: HashMap<usize, Rc<Scope>> = HashMap::new();
        let mut unread: Vec<Rc<Scope>> = Vec::new();
        let mut missing: HashSet<Vec<u8>> = HashSet::new();
        loop {
            if self.steps > MAX_STEPS {
                whole = false;
                break;
            }
            if let Some((content, at)) = next.pop() {
                let at = content.own.unwrap_or(at);
                if entered.insert(at.id, at.clone()).is_none() {
                    streams.extend(at.streams.iter().map(|r| (*r, at.clone())));
                    for (own, glyphs) in &at.fonts {
                        let own = own.as_ref().map_or_else(|| at.clone(), |resources| self.scope(doc, resources));
                        self.steps += 1 + glyphs.len();
                        streams.extend(glyphs.iter().map(|r| (*r, own.clone())));
                        next.push((Content { names: Some(Rc::default()), own: None }, own));
                    }
                }
                let Some(names) = content.names else {
                    unread.push(at);
                    continue;
                };
                self.steps += names.len();
                for name in names.iter() {
                    let Some(object) = at.xobjects.get(name) else {
                        if at.id != top.id {
                            missing.insert(name.clone());
                        }
                        continue;
                    };
                    if let Some(r) = object.as_ref() {
                        drawn.insert(r);
                        streams.push((r, at.clone()));
                    }
                }
            } else if let Some((r, at)) = streams.pop() {
                self.steps += 1;
                if seen.insert((r, at.id)) {
                    let content = self.content(doc, r, &mut budget);
                    if content.own.is_some() || content.names.as_ref().is_none_or(|names| !names.is_empty()) {
                        next.push((content, at));
                    }
                }
            } else {
                // All that is read to its end was followed. What follows from here only may be drawn.
                surely.get_or_insert_with(|| drawn.clone());
                for at in unread.drain(..) {
                    self.steps += at.xobjects.len();
                    streams.extend(at.xobjects.iter().filter_map(|(_, v)| Some((v.as_ref()?, at.clone()))));
                }
                self.steps += entered.len().saturating_mul(missing.len());
                if self.steps <= MAX_STEPS {
                    for at in entered.values() {
                        streams.extend(missing.iter().filter_map(|name| Some((at.xobjects.get(name)?.as_ref()?, at.clone()))));
                    }
                }
                drawn.extend(streams.iter().map(|(r, _)| *r));
                streams.retain(|(r, at)| !seen.contains(&(*r, at.id)));
                if streams.is_empty() && self.steps <= MAX_STEPS {
                    break;
                }
            }
        }
        // A repaired file may name one object under two generations.
        let all = |found: HashSet<ObjRef>| with_aliases(doc, &found.into_iter().collect::<Vec<_>>());
        let surely = all(surely.unwrap_or_else(|| drawn.clone()));
        let mut maybe = all(drawn);
        maybe.retain(|r| !surely.contains(r));
        Drawn { surely, maybe, whole }
    }

    /// What the resource dictionary `resources`, or the one it refers to, holds that can draw.
    fn scope(&mut self, doc: &Document, resources: &Object) -> Rc<Scope> {
        let mut key = Vec::new();
        pdfcraft_cos::serialize(resources, &mut key);
        if let Some(known) = self.scopes.get(&key) {
            return known.clone();
        }
        let resolved = doc.resolve(resources);
        let none = Dict::new();
        let res = resolved.as_dict().unwrap_or(&none);
        let mut streams: Vec<ObjRef> = res_dict(doc, res, b"Pattern").iter().filter_map(|(_, p)| p.as_ref()).collect();
        let mut listed: Vec<Object> = res_dict(doc, res, b"Font").iter().map(|(_, font)| font.clone()).collect();
        let mut states: Vec<Object> = res_dict(doc, res, b"ExtGState").iter().map(|(_, state)| state.clone()).collect();
        // A shading pattern sets a graphics state of its own.
        for (_, pattern) in res_dict(doc, res, b"Pattern").iter() {
            states.extend(doc.resolve(pattern).as_dict().and_then(|p| p.get(b"ExtGState").cloned()));
        }
        for state in &states {
            listed.extend(crate::type3::gs_font_object(doc, state));
            if let Some(state) = doc.resolve(state).as_dict() {
                streams.extend(res_dict(doc, state, b"SMask").reference(b"G"));
            }
        }
        let mut fonts = Vec::new();
        for listed in &listed {
            let font = doc.resolve(listed);
            let Some(font) = font.as_dict().filter(|f| crate::subtype(doc, f).as_deref() == Some(b"Type3")) else { continue };
            let own = font.get(b"Resources").filter(|r| doc.resolve(r).as_dict().is_some()).cloned();
            let shown = |glyph: &ObjRef| listed.as_ref().is_none_or(|font| !self.unshown.contains(&(font, *glyph)));
            let glyphs: Vec<ObjRef> = res_dict(doc, font, b"CharProcs").iter().filter_map(|(_, glyph)| glyph.as_ref()).filter(shown).collect();
            if !glyphs.is_empty() {
                fonts.push((own, glyphs));
            }
        }
        self.steps += streams.len() + listed.len();
        let table = || Rc::new(res_dict(doc, res, b"XObject"));
        let xobjects = res.get(b"XObject").and_then(Object::as_ref).map_or_else(table, |r| self.tables.entry(r).or_insert_with(table).clone());
        let scope = Rc::new(Scope { id: self.scopes.len(), xobjects, streams, fonts });
        self.scopes.insert(key, scope.clone());
        scope
    }

    /// What the object `r` draws: nothing when it is an image, or no stream.
    fn content(&mut self, doc: &Document, r: ObjRef, budget: &mut DecodeBudget) -> Content {
        if let Some(known) = self.contents.get(&r) {
            return known.clone();
        }
        let refused = budget.refused();
        let content = match &*doc.resolve(&Object::Ref(r)) {
            Object::Stream(s) if crate::subtype(doc, &s.dict).as_deref() != Some(b"Image") => Content {
                names: budget.decode_strict(doc, s).ok().and_then(|data| xobject_names(&data)),
                own: s.dict.get(b"Resources").filter(|o| doc.resolve(o).as_dict().is_some()).map(|o| self.scope(doc, o)),
            },
            _ => Content { names: Some(Rc::default()), own: None },
        };
        // Refused for what this page read before it, it may still be read for the next.
        if budget.refused() == refused {
            self.contents.insert(r, content.clone());
        }
        content
    }
}

/// The names `content` draws with `Do`; `None` when some of it can't be read, so there may be more.
fn xobject_names(content: &[u8]) -> Option<Rc<HashSet<Vec<u8>>>> {
    let mut ops = pdfcraft_content::ops(content);
    let names = ops.by_ref().filter(|op| op.is("Do")).filter_map(|op| op.last_name().map(<[u8]>::to_vec)).collect();
    (ops.skipped() == 0 && ops.ambiguous_images() == 0).then(|| Rc::new(names))
}
