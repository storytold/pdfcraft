//! Copying pages between documents: the basis of Combine Files, Insert Pages from File,
//! Extract Pages and Split.
//!
//! A page is deep-copied with everything it references (content streams, resources, fonts,
//! images, annotations), renumbered into the destination. Objects shared between the copied
//! pages (a font used on every page) are copied once. The copy never follows `/Parent` from a
//! page, so the source page tree does not come along. It rewires what points *back* into the
//! document:
//! - an annotation's `/P` points at its new page;
//! - link and GoTo destinations that target a copied page point at the copy. Links to pages that
//!   were not copied are dropped, so they don't dangle, except when a document duplicates its own
//!   pages: those pages are still there, and the links keep leading to them;
//! - form-field widgets keep their field hierarchy, and the top-level fields are registered in the
//!   destination `/AcroForm`. When only some of a document's pages are copied, a field brings only
//!   the kids that lead to a widget on those pages: the rest of the form stays behind with its
//!   values;
//! - structure-tree links (`/StructParent(s)`) and article beads (`/B`) are removed, because the
//!   source structure tree is not copied with the pages. Combine carries it afterwards and gives
//!   the copies new links (see `tags`);
//! - named destinations are resolved against the source's name tree and become explicit ones;
//! - layers (optional content groups) used by the pages are registered in the destination's
//!   `/OCProperties`, keeping their default on/off state.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::{INHERITABLE, OrganizeError, pages_root, rebuild, walk};

mod carry;
mod combine;
mod copy;
mod fields;
mod tags;

use carry::{Mark, source_outline, write_outline_level};
pub(crate) use carry::{set_attachments, set_attachments_exact};
pub use combine::{
    CombineOutcome, Combiner, Run, SplitBy, combine, combine_grouped, combine_grouped_with, combine_selected, combine_selected_with, combine_with,
    extract_pages, split, split_ranges,
};
pub(crate) use copy::{Copier, copy_object};
use copy::{MAX_COPY_DEPTH, SKIP_ON_PAGE};
use fields::{add_kid, carry_form_fonts, field_and_widget, register_fields, resolve_field_conflicts, split_own_field};
pub use fields::{combine_field_conflicts, field_name_conflicts};
pub(crate) use fields::{listed_fields, share_fields_with_originals};

/// How colliding fully-qualified field names are resolved when pages are imported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldConflicts {
    /// The incoming field's own `/T` is renamed to the first free `Name-1`, `Name-2`… variant,
    /// so it stays its own field (the default; Combine and Insert from File use it).
    #[default]
    Rename,
    /// The older behaviour: a field that arrives with a taken name becomes one field with the
    /// one already there. Duplicate, Extract and Split always use it.
    Merge,
}

/// What [`import_pages_with`] did beyond placing the pages.
pub struct ImportOutcome {
    /// The new pages, in order.
    pub pages: Vec<ObjRef>,
    /// Every field renamed to keep its name separate: old fully-qualified name → new one.
    pub renamed_fields: Vec<(String, String)>,
}

/// Copy pages `src_pages` (0-based, in the given order) of `src` into `dst`, inserting them at
/// position `at`, resolving field-name collisions per `conflicts`. Returns the new page
/// references in order and what the conflict resolution renamed.
///
/// Resources identical to ones already in `dst` (the same fonts, images, colour profiles) are
/// shared rather than stored twice (see `dedupe`).
pub fn import_pages_with(
    dst: &mut Document,
    src: &Document,
    src_pages: &[usize],
    at: usize,
    conflicts: FieldConflicts,
) -> Result<ImportOutcome, OrganizeError> {
    import_pages_registering(dst, src, src_pages, at, Some(conflicts), false)
}

/// Duplicate Pages: copy `pages` (0-based, in order) of `doc` into `doc` itself at `at`. As
/// [`import_pages`], except that a link to a page left uncopied still leads to it, since that
/// page is still in the document (#7276). Returns the new page references in order.
pub(crate) fn duplicate_own_pages(doc: &mut Document, pages: &[usize], at: usize) -> Result<Vec<ObjRef>, OrganizeError> {
    let src = doc.clone();
    import_pages_registering(doc, &src, pages, at, Some(FieldConflicts::Merge), true).map(|o| o.pages)
}

/// Copy pages `src_pages` of `src` into `dst` at `at` only for what they show, as Replace Pages
/// does before it deletes the copies: none of the fields copied with them joins `dst`'s
/// `/AcroForm`. They come from another file, and a copied field that no copied widget leads back
/// to (one with a widget on no page, or reached only through some other page key) would stay
/// behind in the form after the copies go (#7920). Returns the new page references in order.
pub(crate) fn import_pages_for_content(dst: &mut Document, src: &Document, src_pages: &[usize], at: usize) -> Result<Vec<ObjRef>, OrganizeError> {
    import_pages_registering(dst, src, src_pages, at, None, false).map(|o| o.pages)
}

/// [`import_pages_with`], registering the copied fields with their names resolved per `fields`,
/// or not registering them at all when it is `None`. `into_itself` says `src` is a copy of `dst`
/// as it was before.
fn import_pages_registering(
    dst: &mut Document,
    src: &Document,
    src_pages: &[usize],
    at: usize,
    fields: Option<FieldConflicts>,
    into_itself: bool,
) -> Result<ImportOutcome, OrganizeError> {
    let before: HashSet<u32> = dst.object_numbers().into_iter().collect();
    let imported = match import_pages_copied(dst, src, src_pages, at, fields, into_itself) {
        Ok(imported) => imported,
        Err(e) => {
            // A refusal while copying (a source too deep to follow) has only added objects:
            // take them back, so the destination is as it was.
            for r in added_objects(dst, &before) {
                dst.free(r);
            }
            return Err(e);
        }
    };
    // The form's own objects hold references to the copied fonts too: deduplication must rewrite
    // them as well, or a copy it merges into an equal font already there leaves them dangling.
    // They are only rewritten, never merged away: the catalog and the pages still point at them.
    crate::dedupe::dedupe_resources_rewriting(dst, &added_objects(dst, &before), &imported.font_owners, true);
    Ok(ImportOutcome { pages: imported.pages, renamed_fields: imported.renamed_fields })
}

/// The objects in `dst` that are not among `before`, the numbers it held before an import: the
/// ones the import added. They are not always numbered above the others: when no number is left
/// above the highest (the document holds object 4294967295, or its `/Size` is exhausted),
/// [`Document::add`] fills free numbers below it.
fn added_objects(dst: &Document, before: &HashSet<u32>) -> Vec<ObjRef> {
    dst.object_numbers().into_iter().filter(|n| !before.contains(n)).map(|n| ObjRef::new(n, dst.generation(n))).collect()
}

/// Insert Pages from File: [`import_pages_with`], and the inserted file's bookmarks come along
/// under one new bookmark titled `title` (the file's name) at its first inserted page, as Combine
/// Files does for each file. That bookmark goes among the top-level bookmarks where the pages went:
/// before the first one that points after them. Bookmarks to pages left out stay behind, unless a
/// bookmark below them leads to an inserted page; a file without bookmarks adds none. Catalog
/// attachments are merged with the destination's attachments, with duplicate name-tree keys
/// renamed, as in Combine Files.
pub fn insert_file_pages(
    dst: &mut Document,
    src: &Document,
    title: &str,
    src_pages: &[usize],
    at: usize,
    conflicts: FieldConflicts,
) -> Result<ImportOutcome, OrganizeError> {
    let before: HashSet<u32> = dst.object_numbers().into_iter().collect();
    let imported = import_pages_mapped(dst, src, src_pages, at, conflicts)?;
    crate::dedupe::dedupe_resources_rewriting(dst, &added_objects(dst, &before), &imported.font_owners, true);
    let outline = source_outline(src, imported.page_map);
    if let Some(first) = imported.pages.first()
        && !outline.is_empty()
    {
        let after = at.min(crate::page_count(dst)?.saturating_sub(imported.pages.len())).saturating_add(imported.pages.len());
        insert_file_bookmark(dst, &Mark { title: title.to_string(), page: *first, outline }, after)?;
    }
    if !imported.pages.is_empty() {
        let mut incoming = Vec::new();
        carry::collect_attachments(dst, src, &mut incoming)?;
        if !incoming.is_empty() {
            let mut attachments = crate::attachments::entries_whole(dst)?;
            attachments.append(&mut incoming);
            set_attachments(dst, attachments)?;
        }
    }
    Ok(ImportOutcome { pages: imported.pages, renamed_fields: imported.renamed_fields })
}

/// Add `mark` (a file's bookmark holding its own, collapsed) to the top level of `doc`'s outline,
/// before the first top-level bookmark that points at page `after` (0-based) or later.
fn insert_file_bookmark(doc: &mut Document, mark: &Mark, after: usize) -> Result<(), OrganizeError> {
    let index = crate::outline::top_level_bookmarks(doc).iter().position(|b| b.page.is_some_and(|p| p >= after));
    let root = crate::outline::container(doc, &[])?;
    let item = doc.add(Object::Null);
    let mut d = Dict::new();
    d.set(b"Title".to_vec(), Object::String(pdfcraft_cos::PdfString::text(&mark.title)));
    d.set(b"Dest".to_vec(), Object::Array(vec![Object::Ref(mark.page), Object::name("Fit")]));
    if let Some((f, l, n)) = write_outline_level(doc, item, &mark.outline)? {
        d.set(b"First".to_vec(), Object::Ref(f));
        d.set(b"Last".to_vec(), Object::Ref(l));
        d.set(b"Count".to_vec(), Object::Int(-(n as i64))); // collapsed
    }
    doc.set(item, Object::Dict(d));
    let mut top = crate::outline::children(doc, root);
    top.insert(index.unwrap_or(top.len()).min(top.len()), item);
    crate::outline::relink_and_recount(doc, root, &top)?;
    Ok(())
}

/// Copy pages `src_pages` (0-based, in the given order) of `src` into `dst`, inserting them at
/// position `at`. Returns the new page references in order.
///
/// Fields keep their names ([`FieldConflicts::Merge`]). Combine and Insert from File, which bring
/// in another document's fields, use [`import_pages_with`] and [`FieldConflicts::Rename`]. Replace
/// Pages, which only borrows what pages show, registers none of their fields
/// (`import_pages_for_content`).
///
/// Links to pages left uncopied are dropped, so Duplicate Pages uses `duplicate_own_pages`
/// instead, which keeps them. It merges fields too: its incoming fields are copies of the
/// document's own, and renaming them would silently change what the form exports.
///
/// Resources identical to ones already in `dst` (the same fonts, images, colour profiles) are
/// shared rather than stored twice (see `dedupe`).
pub fn import_pages(dst: &mut Document, src: &Document, src_pages: &[usize], at: usize) -> Result<Vec<ObjRef>, OrganizeError> {
    import_pages_with(dst, src, src_pages, at, FieldConflicts::Merge).map(|o| o.pages)
}

/// What `import_pages_mapped` copied.
struct Imported {
    /// The new pages, in order.
    pages: Vec<ObjRef>,
    /// Source page → destination page.
    page_map: HashMap<ObjRef, ObjRef>,
    /// Every source object copied → its copy.
    objects: HashMap<ObjRef, ObjRef>,
    /// Fields renamed to keep their names separate (old → new fully-qualified name).
    renamed_fields: Vec<(String, String)>,
    /// Objects that already existed and now refer to a carried form font: deduplication must
    /// rewrite these too.
    font_owners: Vec<ObjRef>,
}

/// The annotations on `pages` and, above each widget among them, its fields up to the top one.
/// A field copied with those pages keeps only these kids: its other kids sit on pages left behind,
/// and carry their own values and appearances.
fn fields_on(src: &Document, pages: impl IntoIterator<Item = ObjRef>) -> HashSet<ObjRef> {
    let mut kept = HashSet::new();
    for page in pages {
        let page = src.get(page);
        let Some(annots) = page.as_dict().and_then(|d| d.get(b"Annots")).map(|a| src.resolve(a)) else { continue };
        for a in annots.as_array().into_iter().flatten() {
            let mut at = a.as_ref().or_else(|| src.resolve(a).as_dict().and_then(|d| d.reference(b"Parent")));
            // Up the field tree, as deep as a copy may go, and once: a node seen already has its
            // fields above it in the set.
            for _ in 0..MAX_COPY_DEPTH {
                let Some(r) = at.filter(|r| kept.insert(*r)) else { break };
                at = src.get(r).as_dict().and_then(|d| d.reference(b"Parent"));
            }
        }
    }
    kept
}

/// `import_pages`, also returning what was copied from where.
fn import_pages_mapped(
    dst: &mut Document,
    src: &Document,
    src_pages: &[usize],
    at: usize,
    conflicts: FieldConflicts,
) -> Result<Imported, OrganizeError> {
    import_pages_copied(dst, src, src_pages, at, Some(conflicts), false)
}

/// [`import_pages_mapped`], leaving the copied fields out of `dst`'s form when `fields` is `None`.
/// With `into_itself` (`src` is a copy of `dst` as it was before), a link to a page left uncopied
/// keeps leading to it: that page is still in `dst`, under the same number.
fn import_pages_copied(
    dst: &mut Document,
    src: &Document,
    src_pages: &[usize],
    at: usize,
    fields: Option<FieldConflicts>,
    into_itself: bool,
) -> Result<Imported, OrganizeError> {
    let source = walk(src)?;
    if let Some(bad) = src_pages.iter().find(|i| **i >= source.len()) {
        return Err(OrganizeError::NoSuchPage(*bad));
    }
    let mut existing = walk(dst)?;
    let root = pages_root(dst)?;
    let mut copier = Copier::new(src, HashMap::new(), HashMap::new());
    if into_itself {
        // A destination may name a page by any accepted generation, as it does for copied pages.
        copier.staying = existing.iter().flat_map(|(r, _)| std::iter::once(*r).chain(crate::separation::aliases(src, *r))).collect();
    }
    // Allocate every destination page first, so destinations between copied pages resolve.
    let targets: Vec<(ObjRef, ObjRef, Dict)> = src_pages
        .iter()
        .map(|&i| {
            let (page, inherited) = &source[i];
            let page = &crate::separation::canonical_page(src, *page);
            let new = match copier.pages.get(page) {
                Some(n) => *n, // the same page requested twice gets a second copy below
                None => dst.add(Object::Null),
            };
            copier.pages.insert(*page, new);
            (*page, new, inherited.clone())
        })
        .collect();
    // Destinations and outlines may name the page by any accepted generation.
    for (page, new, _) in &targets {
        for alias in crate::separation::aliases(src, *page) {
            copier.pages.entry(alias).or_insert(*new);
        }
    }
    if src_pages.iter().collect::<HashSet<_>>().len() < source.len() {
        copier.kept = Some(Rc::new(fields_on(src, copier.pages.keys().copied())));
    }
    let mut annot_pages = HashMap::new();
    let mut new_pages = Vec::new();
    let mut done: HashMap<ObjRef, ObjRef> = HashMap::new();
    for (page, new, inherited) in targets {
        // A page listed twice: make a second, independent page object sharing resources, and
        // with copies of its own annotations (an annotation belongs to one page: its `/P`, its
        // popup, a widget's place). Destinations still map to the pages copied.
        let repeat = done.contains_key(&page);
        let new = if repeat { dst.add(Object::Null) } else { new };
        let mut own = repeat.then(|| {
            let mut c = Copier::new(src, HashMap::new(), copier.pages.clone());
            c.kept = copier.kept.clone();
            c
        });
        let src_dict = src.get(page).as_dict().cloned().unwrap_or_default();
        let resources = resources_with_ancestors(src, &src_dict);
        let mut d = Dict::new();
        for (k, v) in src_dict.iter() {
            if SKIP_ON_PAGE.contains(&k.as_slice()) || (k.as_slice() == b"Resources" && resources.is_some()) {
                continue;
            }
            if k.as_slice() == b"Annots" {
                let list = src.resolve(v).as_array().cloned().unwrap_or_default();
                let mut out = Vec::new();
                for a in list {
                    // On a repeated page a form field's widget becomes one more widget of the
                    // same field (copied already with the page's first copy): one field, one
                    // value, shown on both pages. Copying the field again would make two fields
                    // of one name, filled in separately.
                    let resolved = src.resolve(&a);
                    let field = resolved.as_dict().filter(|d| d.name(b"Subtype") == Some(b"Widget")).and_then(|d| d.reference(b"Parent"));
                    if repeat
                        && let Some(parent) = field
                        && let Some(copied) = copier.map.get(&parent).copied()
                    {
                        let r = dst.add(Object::Null);
                        let c = copier.copy_value(dst, &resolved, Some(r))?;
                        dst.set(r, c);
                        add_kid(dst, copied, r)?;
                        annot_pages.insert(r, new);
                        out.push(Object::Ref(r));
                        continue;
                    }
                    // A widget that is its own field (no parent to hang a second widget on): on
                    // its first copy it is split into a parent field and a widget child (#1810);
                    // every later copy of the page gets one more widget child of that field, so
                    // the pages no longer share one widget whose `/P` names only the last page.
                    let own_field = resolved.as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Widget") && !d.contains(b"Parent"));
                    if own_field
                        && let Some(first) = a.as_ref().and_then(|r| copier.map.get(&r).copied())
                        && let Some(parent) = dst.get(first).as_dict().and_then(|d| d.reference(b"Parent"))
                    {
                        let r = dst.add(Object::Null);
                        let c = copier.copy_value(dst, &resolved, Some(r))?;
                        let Object::Dict(d) = c else { continue };
                        let (_, mut d) = field_and_widget(dst, &d);
                        d.set(b"Parent".to_vec(), Object::Ref(parent));
                        // The new widget is not a field root of its own.
                        copier.fields.retain(|f| *f != r);
                        dst.set(r, Object::Dict(d));
                        add_kid(dst, parent, r)?;
                        annot_pages.insert(r, new);
                        out.push(Object::Ref(r));
                        continue;
                    }
                    let annots = if own_field { &mut copier } else { own.as_mut().unwrap_or(&mut copier) };
                    // Direct (inline) annotation dictionaries become indirect objects, so every
                    // copied annotation can be fixed up the same way.
                    let r = match a {
                        Object::Ref(r) => annots.copy_ref(dst, r)?,
                        Object::Dict(_) => {
                            let r = dst.add(Object::Null);
                            let c = annots.copy_value(dst, &a, Some(r))?;
                            dst.set(r, c);
                            r
                        }
                        _ => continue,
                    };
                    if own_field && copier.fields.contains(&r) {
                        split_own_field(dst, &mut copier.fields, r);
                    }
                    annot_pages.insert(r, new);
                    out.push(Object::Ref(r));
                }
                d.set(b"Annots".to_vec(), Object::Array(out));
                continue;
            }
            // Its list of plates names pages: the copies made here, not copies of the pages.
            if k.as_slice() == b"SeparationInfo" {
                let pages = copier.pages.clone();
                let mut copy = |v: &Object| copier.copy_value(dst, v, None);
                if let Some(info) = crate::separation::copy_info(src, v, &pages, new, repeat, &mut copy)? {
                    d.set(k.clone(), info);
                }
                continue;
            }
            d.set(k.clone(), copier.copy_value(dst, v, None)?);
        }
        if let Some(r) = resources {
            let r = copier.copy_value(dst, &r, None)?;
            d.set(b"Resources".to_vec(), r);
        }
        for k in INHERITABLE {
            if !d.contains(k)
                && let Some(v) = inherited.get(k)
            {
                let v = copier.copy_value(dst, v, None)?;
                d.set(k.to_vec(), v);
            }
        }
        d.set(b"Type".to_vec(), Object::name("Page"));
        d.set(b"Parent".to_vec(), Object::Ref(root));
        dst.set(new, Object::Dict(d));
        // The repeat's own annotations are fixed up, its fields and layers registered, with the rest.
        if let Some(own) = own {
            copier.annots.extend(own.annots);
            copier.fields.extend(own.fields);
            copier.ocgs.extend(own.ocgs);
        }
        done.insert(page, new);
        new_pages.push(new);
    }
    copier.fix_annotations(dst, &annot_pages)?;
    let renamed_fields = match fields {
        Some(FieldConflicts::Rename) => resolve_field_conflicts(dst, &copier.fields)?,
        Some(FieldConflicts::Merge) | None => Vec::new(),
    };
    // The fonts come first: copying one can refuse (a source font graph too deep to follow), and
    // until then the destination's form is untouched, so the caller has only added objects to
    // free. Fields that stay out of the form need none of its fonts.
    let mut font_owners = Vec::new();
    if fields.is_some() {
        let copied = copier.fields.clone();
        font_owners = carry_form_fonts(dst, &mut copier, &copied)?;
        register_fields(dst, &copied)?;
    }
    register_layers(dst, src, &copier.ocgs)?;
    let at = at.min(existing.len());
    let inserted: Vec<(ObjRef, Dict)> = new_pages.iter().map(|r| (*r, Dict::new())).collect();
    existing.splice(at..at, inserted);
    rebuild(dst, &existing)?;
    Ok(Imported { pages: new_pages, page_map: copier.pages, objects: copier.map, renamed_fields, font_owners })
}

/// A page's `/Resources` with the names that only its page-tree ancestors list, or `None` when
/// they add nothing to the dictionary it would have anyway (its own, or else its nearest
/// ancestor's). Readers (ours included) look a resource name up the page and then up the tree,
/// so a page that lists its font but inherits its images still shows them. A copy hangs from
/// another tree, so it must list them itself or it draws nothing of them (#1628). The page's
/// entry wins over an ancestor's, and a nearer ancestor's over a farther one's.
fn resources_with_ancestors(src: &Document, page: &Dict) -> Option<Object> {
    let mut merged = page.get(b"Resources").map(|r| src.dict(r).unwrap_or_default());
    let mut added = false;
    let mut seen = std::collections::HashSet::new();
    let mut parent = page.reference(b"Parent");
    // Bounded: a damaged tree's `/Parent` links can loop or run deep.
    while let Some(r) = parent
        && seen.insert(r)
        && seen.len() <= 256
    {
        let node = src.get(r);
        let Some(node) = node.as_dict() else { break };
        parent = node.reference(b"Parent");
        let Some(theirs) = node.get(b"Resources").and_then(|r| src.dict(r)) else { continue };
        let Some(mine) = merged.as_mut() else {
            merged = Some(theirs);
            continue;
        };
        for (category, entries) in theirs.iter() {
            match (mine.get(category).map(|c| src.dict(c)), src.dict(entries)) {
                (None, _) => {
                    mine.set(category.clone(), entries.clone());
                    added = true;
                }
                (Some(Some(mut names)), Some(entries)) => {
                    let before = names.len();
                    for (name, value) in entries.iter() {
                        if !names.contains(name) {
                            names.set(name.clone(), value.clone());
                        }
                    }
                    if names.len() > before {
                        mine.set(category.clone(), Object::Dict(names));
                        added = true;
                    }
                }
                // `/ProcSet` and the like: the page's own value stands.
                _ => {}
            }
        }
    }
    merged.filter(|_| added).map(Object::Dict)
}

/// Look up a named destination in the source (`/Dests` dictionary or `/Names /Dests` tree).
fn named_dest(src: &Document, name: &[u8]) -> Option<Object> {
    let catalog = src.get(src.root()?).as_dict().cloned()?;
    if let Some(dests) = catalog.get(b"Dests").map(|d| src.resolve(d))
        && let Some(v) = dests.as_dict().and_then(|d| d.get(name))
    {
        return Some(src.resolve(v).as_ref().clone());
    }
    let names = src.resolve(catalog.get(b"Names")?);
    let tree = names.as_dict()?.get(b"Dests")?.clone();
    name_tree_lookup(src, &tree, name, 0, &mut Seen::new(), &mut 0)
}

/// Name-tree objects read so far, each with the shallowest depth it was read at.
pub(crate) type Seen = HashMap<ObjRef, u8>;

/// Whether `r` is to be read at `depth`: never read, or read only deeper. A shared node or array
/// first met deep (where the depth limit cut its subtree) is read again from a shallower path,
/// so its entries aren't lost; each is read at most once per depth, so work stays bounded.
fn first_at(seen: &mut Seen, r: ObjRef, depth: u8) -> bool {
    match seen.get(&r) {
        Some(&d) if d <= depth => false,
        _ => {
            seen.insert(r, depth);
            true
        }
    }
}

/// The `/Kids` array of a name-tree node at `depth`, unless it is an indirect array already read
/// there or shallower: a cyclic or shared array of direct child dictionaries would otherwise be
/// read again under each of them, exponentially in the depth.
fn name_tree_kids(src: &Document, d: &Dict, depth: u8, seen: &mut Seen) -> Option<std::sync::Arc<Object>> {
    match d.get(b"Kids")? {
        Object::Ref(r) if !first_at(seen, *r, depth) => None,
        kids => Some(src.resolve(kids)),
    }
}

/// Most `/Names` pairs one name-tree read examines, valid or not: a `/Names` array shared by many
/// nodes is examined under each of them, and pairs with unusable keys add no entries.
pub(crate) const MAX_NAME_TREE_PAIRS: usize = 1_000_000;

/// Name trees are read once per node: a node listed twice (or a cycle) is skipped. At most
/// [`MAX_NAME_TREE_PAIRS`] pairs are examined across the tree (`pairs` counts them).
fn name_tree_lookup(src: &Document, node: &Object, key: &[u8], depth: u8, seen: &mut Seen, pairs: &mut usize) -> Option<Object> {
    if depth > 32 || *pairs >= MAX_NAME_TREE_PAIRS {
        return None;
    }
    // Only a dictionary is marked as read: a `/Kids` entry naming an array (which is no node) must
    // not keep that array from being read as another node's `/Kids`.
    let resolved = src.resolve(node);
    let d = resolved.as_dict()?;
    if node.as_ref().is_some_and(|r| !first_at(seen, r, depth)) {
        return None;
    }
    #[cfg(test)]
    crate::work(1);
    let names = d.get(b"Names").map(|n| src.resolve(n));
    if let Some(names) = names.as_deref().and_then(Object::as_array) {
        for pair in names.chunks(2) {
            *pairs += 1;
            if *pairs > MAX_NAME_TREE_PAIRS {
                return None;
            }
            if let [k, v] = pair
                && src.resolve(k).as_string().is_some_and(|s| s.bytes == key)
            {
                return Some(src.resolve(v).as_ref().clone());
            }
        }
    }
    let kids = name_tree_kids(src, d, depth, seen);
    kids.as_deref().and_then(Object::as_array).into_iter().flatten().find_map(|k| name_tree_lookup(src, k, key, depth + 1, seen, pairs))
}

/// Most entries [`name_tree_entries`] reads from one tree, and most bytes of keys it keeps:
/// the rest of a larger tree is left out.
pub(crate) const MAX_NAME_TREE_ENTRIES: usize = 100_000;
pub(crate) const MAX_NAME_TREE_KEY_BYTES: usize = 64 << 20;

/// All (key, value) pairs of a name tree, in order, each node read once, up to
/// [`MAX_NAME_TREE_ENTRIES`] entries and [`MAX_NAME_TREE_KEY_BYTES`] of keys (one key string
/// named by many entries is copied once per entry), [`MAX_NAME_TREE_NODES`] nodes and
/// [`MAX_NAME_TREE_PAIRS`] examined pairs, and [`MAX_NAME_TREE_DEPTH`] levels of `/Kids` (a node
/// below that is read only when a shallower path reaches it). Returns false when one of those limits
/// left part of the tree unread: a caller that rewrites the tree from `out` must not, or it would drop the rest.
pub(crate) fn name_tree_entries(src: &Document, node: &Object, depth: u8, seen: &mut Seen, out: &mut Vec<(Vec<u8>, Object)>) -> bool {
    let key_bytes = out.iter().map(|(k, _)| k.len()).fold(0usize, usize::saturating_add);
    let mut walk =
        EntriesWalk { key_bytes, pairs: 0, emitted: std::collections::HashSet::new(), too_deep: std::collections::HashSet::new(), cut: false };
    name_tree_entries_within(src, node, depth, seen, out, &mut walk, (None, Vec::new()));
    // A node met below the depth limit was read after all when a shallower path reached the
    // object it sits under (`first_at` lets it): the depth it then has is that object's shallowest
    // depth plus its path of `/Kids` indices. Any other is part of the tree left unread.
    if !walk.cut {
        let unread = walk.too_deep.iter().any(|(base, below)| {
            let at = match base {
                Some(r) => seen.get(r).map(|d| usize::from(*d)),
                None => Some(usize::from(depth)),
            };
            at.is_none_or(|at| at + below > MAX_NAME_TREE_DEPTH)
        });
        walk.cut = unread;
    }
    !walk.cut
}

/// Most distinct name-tree nodes one tree read looks at, though they hold no names: a tree of empty
/// nodes would otherwise grow the visited sets with every node it names.
const MAX_NAME_TREE_NODES: usize = 200_000;

/// Deepest `/Kids` level of a name tree that is read (the root is level 0).
const MAX_NAME_TREE_DEPTH: usize = 32;

/// Where a name-tree node sits: the indirect object it is (or is under), then its path of `/Kids` indices from there.
type NodeId = (Option<ObjRef>, Vec<usize>);

/// What one [`name_tree_entries`] read has used of its limits.
struct EntriesWalk {
    key_bytes: usize,
    /// `/Names` pairs examined, valid or not.
    pairs: usize,
    /// The nodes whose `/Names` were listed.
    emitted: std::collections::HashSet<NodeId>,
    /// The nodes met below the depth limit, each as the indirect object it sits under (if any) and
    /// the length of its path of `/Kids` indices from there.
    too_deep: std::collections::HashSet<(Option<ObjRef>, usize)>,
    /// Whether a limit stopped the read with part of the tree unread.
    cut: bool,
}

impl EntriesWalk {
    fn spent(&self) -> bool {
        self.key_bytes > MAX_NAME_TREE_KEY_BYTES || self.emitted.len() >= MAX_NAME_TREE_NODES || self.pairs >= MAX_NAME_TREE_PAIRS
    }
}

fn name_tree_entries_within(
    src: &Document,
    node: &Object,
    depth: u8,
    seen: &mut Seen,
    out: &mut Vec<(Vec<u8>, Object)>,
    walk: &mut EntriesWalk,
    place: NodeId,
) {
    if walk.cut {
        return;
    }
    if usize::from(depth) > MAX_NAME_TREE_DEPTH {
        // Not read here; noted so the read is not reported whole unless a shallower path reads it.
        if src.resolve(node).as_dict().is_some() {
            let place = node.as_ref().map_or(place, |r| (Some(r), Vec::new()));
            walk.too_deep.insert((place.0, place.1.len()));
            if walk.too_deep.len() > MAX_NAME_TREE_NODES {
                walk.cut = true;
            }
        }
        return;
    }
    // Once the key-byte limit is reached (by this node or a sibling's subtree), or this many distinct
    // nodes or pairs have been read whatever they held, no node is read any more. Reaching the
    // entry limit does not stop the read: only a further entry (below) does, so a tree of exactly
    // that many entries is read whole.
    if walk.spent() {
        walk.cut = true;
        return;
    }
    // Only a dictionary is marked as read: a `/Kids` entry naming an array (which is no node) must
    // not keep that array from being read as another node's `/Kids`.
    let resolved = src.resolve(node);
    let Some(d) = resolved.as_dict() else { return };
    if node.as_ref().is_some_and(|r| !first_at(seen, r, depth)) {
        return;
    }
    #[cfg(test)]
    crate::work(1);
    // A node read again from a shallower path (where `first_at` lets it through) has already
    // listed its entries: listing them again would copy each name and value twice, and the
    // shallower revisit is only there to reach the descendants the depth limit cut.
    // An indirect node is identified by its reference; a direct one by where it sits under the
    // nearest indirect object above it, which a re-read of that object repeats.
    let place = node.as_ref().map_or(place, |r| (Some(r), Vec::new()));
    let names_once = walk.emitted.insert(place.clone());
    let names = d.get(b"Names").map(|n| src.resolve(n));
    if let (true, Some(names)) = (names_once, names.as_deref().and_then(Object::as_array)) {
        for pair in names.chunks(2) {
            // Every pair counts, so a shared array of unusable keys can't be examined without end.
            walk.pairs += 1;
            if walk.pairs > MAX_NAME_TREE_PAIRS {
                walk.cut = true;
                return;
            }
            if let [k, v] = pair
                && let Some(k) = src.resolve(k).as_string()
            {
                walk.key_bytes = walk.key_bytes.saturating_add(k.bytes.len());
                if out.len() >= MAX_NAME_TREE_ENTRIES || walk.key_bytes > MAX_NAME_TREE_KEY_BYTES {
                    walk.cut = true;
                    return;
                }
                out.push((k.bytes.clone(), v.clone()));
            }
        }
    }
    let kids = name_tree_kids(src, d, depth, seen);
    let kids_ref = d.get(b"Kids").and_then(Object::as_ref);
    for (i, k) in kids.as_deref().and_then(Object::as_array).into_iter().flatten().enumerate() {
        let at = match kids_ref {
            Some(r) => (Some(r), vec![i]),
            None => (place.0, [place.1.as_slice(), &[i]].concat()),
        };
        name_tree_entries_within(src, k, depth + 1, seen, out, walk, at);
    }
}

/// Register copied optional content groups in the destination's `/OCProperties`, keeping each
/// layer's default visibility from the source.
pub(crate) fn register_layers(dst: &mut Document, src: &Document, ocgs: &[(ObjRef, ObjRef)]) -> Result<(), OrganizeError> {
    if ocgs.is_empty() {
        return Ok(());
    }
    let src_config: Dict = src
        .root()
        .and_then(|r| src.get(r).as_dict().cloned())
        .and_then(|c| c.get(b"OCProperties").map(|o| src.resolve(o)))
        .and_then(|o| o.as_dict().and_then(|d| d.get(b"D")).map(|d| src.resolve(d)))
        .and_then(|d| d.as_dict().cloned())
        .unwrap_or_default();
    let src_list = |k: &[u8]| src_config.get(k).map(|v| src.resolve(v)).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let (src_on, src_off) = (src_list(b"ON"), src_list(b"OFF"));
    // With `/BaseState /OFF`, a layer is hidden unless `/ON` lists it (§8.11.4.3, Table 101).
    let base_off = src_config.get(b"BaseState").map(|b| src.resolve(b)).is_some_and(|b| b.as_name() == Some(b"OFF".as_slice()));
    let hidden = |r: &Object| src_off.contains(r) || (base_off && !src_on.contains(r));
    let root = dst.root().ok_or(OrganizeError::NoPageTree)?;
    let catalog = dst.get(root).as_dict().cloned().ok_or(OrganizeError::NoPageTree)?;
    let (props_ref, mut props) = match catalog.get(b"OCProperties") {
        Some(Object::Ref(r)) => (Some(*r), dst.get(*r).as_dict().cloned().unwrap_or_default()),
        Some(Object::Dict(d)) => (None, d.clone()),
        _ => (None, Dict::new()),
    };
    let list = |d: &Dict, k: &[u8], doc: &Document| d.get(k).map(|v| doc.resolve(v)).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let mut all = list(&props, b"OCGs", dst);
    let mut config = props.get(b"D").map(|d| dst.resolve(d)).and_then(|d| d.as_dict().cloned()).unwrap_or_default();
    let (mut on, mut off, mut order) = (list(&config, b"ON", dst), list(&config, b"OFF", dst), list(&config, b"Order", dst));
    for (from, to) in ocgs {
        let r = Object::Ref(*to);
        if all.contains(&r) {
            continue;
        }
        all.push(r.clone());
        order.push(r.clone());
        if hidden(&Object::Ref(*from)) { off.push(r) } else { on.push(r) }
    }
    props.set(b"OCGs".to_vec(), Object::Array(all));
    config.set(b"ON".to_vec(), Object::Array(on));
    config.set(b"OFF".to_vec(), Object::Array(off));
    config.set(b"Order".to_vec(), Object::Array(order));
    // PDF/UA-1 wants the default configuration to have a name (ISO 14289-1 7.10): the first one
    // the destination or the source gives, else a plain one.
    let named =
        |d: &Dict, doc: &Document| d.get(b"Name").map(|n| doc.resolve(n)).and_then(|n| n.as_string().filter(|s| !s.bytes.is_empty()).cloned());
    let name = named(&config, dst).or_else(|| named(&src_config, src)).unwrap_or_else(|| pdfcraft_cos::PdfString::text("Layers"));
    config.set(b"Name".to_vec(), Object::String(name));
    props.set(b"D".to_vec(), Object::Dict(config));
    match props_ref {
        Some(r) => dst.set(r, Object::Dict(props)),
        None => dst.update_dict(root, |c| c.set(b"OCProperties".to_vec(), Object::Dict(props)))?,
    }
    Ok(())
}

/// The objects `value` (of `src`) refers to, directly or through others, each once whatever the
/// cycles: what [`import_value`] copies. Refused past `max_objects` objects or `max_bytes` bytes
/// of stream data, with a message that says how much there is.
pub fn reachable(src: &Document, value: &Object, max_objects: usize, max_bytes: usize) -> Result<Vec<ObjRef>, OrganizeError> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut bytes = 0usize;
    // The values still to look into: owned, or an object of `src`.
    let mut pending: Vec<std::sync::Arc<Object>> = vec![std::sync::Arc::new(value.clone())];
    while let Some(next) = pending.pop() {
        let mut refs = Vec::new();
        let mut inside: Vec<&Object> = vec![&next];
        while let Some(o) = inside.pop() {
            match o {
                Object::Ref(r) => refs.push(*r),
                Object::Array(a) => inside.extend(a.iter()),
                Object::Dict(d) => inside.extend(d.iter().map(|(_, v)| v)),
                Object::Stream(s) => {
                    bytes = bytes.saturating_add(s.raw.len());
                    inside.extend(s.dict.iter().map(|(_, v)| v));
                }
                _ => {}
            }
        }
        for r in refs {
            if seen.insert(r) {
                found.push(r);
                pending.push(src.get(r));
            }
        }
        if found.len() > max_objects || bytes > max_bytes {
            return Err(OrganizeError::Invalid(format!(
                "it uses more than {max_objects} objects or {} MB of fonts, images and other data; copy fewer objects at a time",
                max_bytes >> 20
            )));
        }
    }
    Ok(found)
}

/// Copy `value` from `src` into `dst` with every object it refers to, each once (cycles end), as
/// Insert Pages copies a page's resources; what equals an object already in `dst` (the same font
/// or image) is shared rather than stored twice. Returns `value` as `dst` refers to it. A chain
/// nested more than 256 levels deep is refused; [`reachable`] bounds the size first.
pub fn import_value(dst: &mut Document, src: &Document, value: &Object) -> Result<Object, OrganizeError> {
    let before: HashSet<u32> = dst.object_numbers().into_iter().collect();
    let mut copier = Copier::new(src, HashMap::new(), HashMap::new());
    let copied = copier.copy_value(dst, value, None)?;
    // Held in an array object while duplicates merge (an array is never a resource that merges
    // itself away), so the references in it follow them.
    let holder = dst.add(Object::Array(vec![copied]));
    let created = added_objects(dst, &before);
    crate::dedupe::dedupe_resources(dst, &created, true);
    let held = dst.get(holder).as_array().and_then(|a| a.first().cloned()).unwrap_or(Object::Null);
    dst.free(holder);
    Ok(held)
}

/// Page `page` of `src` as a form XObject in `dst` (its content and resources, no annotations),
/// for backgrounds and watermarks taken from a PDF. The form's `/BBox` is the visible crop box
/// (clipped to the media box), and its `/Matrix` undoes the page rotation, so it draws upright
/// as displayed. Returns the form and its displayed size in points.
pub fn page_as_form(dst: &mut Document, src: &Document, page: usize) -> Result<(ObjRef, (f64, f64)), OrganizeError> {
    use pdfcraft_cos::Stream;
    let all = walk(src)?;
    // `walk` gives the inheritable attributes (resources, boxes, rotation); the content is
    // the page's own.
    let (pr, d) = all.get(page).cloned().ok_or(OrganizeError::NoSuchPage(page))?;
    let own = src.get(pr).as_dict().cloned().unwrap_or_default();
    // Use the viewer's effective bounds: an oversized CropBox must not reveal artwork
    // outside MediaBox or change the watermark's aspect ratio and fit (#7687).
    let source_page = pdfcraft_model::Page { obj: pr, dict: d };
    let d = &source_page.dict;
    // Keep an explicitly empty source empty: callers such as 3D posters reject it.
    // The viewer's Letter fallback must not turn that invalid input into a usable picture.
    let raw_rect = |key: &[u8]| -> Option<[f64; 4]> {
        let obj = src.resolve(d.get(key)?);
        let [a, b, c, e] = obj.as_array()?.as_slice() else { return None };
        let [Some(x0), Some(y0), Some(x1), Some(y1)] = [a, b, c, e].map(|v| src.resolve(v).as_f64()) else { return None };
        [x0, y0, x1, y1].iter().all(|v| v.is_finite()).then(|| [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
    };
    let bbox =
        raw_rect(b"CropBox").or_else(|| raw_rect(b"MediaBox")).filter(|b| b[0] == b[2] || b[1] == b[3]).unwrap_or_else(|| source_page.crop(src));
    let (w, h) = (bbox[2] - bbox[0], bbox[3] - bbox[1]);
    let rotate = d.get(b"Rotate").and_then(|r| src.resolve(r).as_int()).unwrap_or(0).rem_euclid(360);
    // Content: the page's streams, decoded and joined. Of a stream damaged partway, the copy draws
    // what decoded before the damage.
    let content = match own.get(b"Contents") {
        Some(c) => {
            crate::prune::content_bytes(src, c, &mut pdfcraft_cos::DecodeBudget::page())
                .map_err(|e| OrganizeError::Invalid(format!("page {} content: {e}", page + 1)))?
                .0
        }
        None => Vec::new(),
    };
    let mut copier = Copier::new(src, HashMap::new(), HashMap::new());
    let resources = match d.get(b"Resources") {
        Some(r) => copier.copy_value(dst, r, None)?,
        None => Object::Dict(Dict::new()),
    };
    register_layers(dst, src, &copier.ocgs)?;
    let mut fd = Dict::new();
    fd.set(b"Type".to_vec(), Object::name("XObject"));
    fd.set(b"Subtype".to_vec(), Object::name("Form"));
    fd.set(b"BBox".to_vec(), Object::Array(bbox.iter().map(|v| Object::Real(*v)).collect()));
    // Map the crop box to (0, 0)–(w, h) as displayed (turning a rotated page upright).
    let m: [f64; 6] = match rotate {
        90 => [0.0, -1.0, 1.0, 0.0, -bbox[1], bbox[2]],
        180 => [-1.0, 0.0, 0.0, -1.0, bbox[2], bbox[3]],
        270 => [0.0, 1.0, -1.0, 0.0, bbox[3], -bbox[0]],
        _ => [1.0, 0.0, 0.0, 1.0, -bbox[0], -bbox[1]],
    };
    fd.set(b"Matrix".to_vec(), Object::Array(m.iter().map(|v| Object::Real(*v)).collect()));
    fd.set(b"Resources".to_vec(), resources);
    let r = dst.add(Object::Stream(Stream::flate(fd, &content)));
    let size = if rotate == 90 || rotate == 270 { (h, w) } else { (w, h) };
    Ok((r, size))
}
