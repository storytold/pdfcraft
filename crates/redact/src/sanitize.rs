//! Remove Hidden Information and Sanitize Document (architecture §11.1, execution plan M8.4).
//!
//! [`scan`] counts what each category would remove; [`remove_hidden`] removes the chosen
//! categories; [`sanitize`] removes all of them. Every removal makes the next save a full
//! rewrite, so the earlier revision (which still holds the data) leaves the file.

use pdfcraft_content::Matrix;
use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::interp::{Mode, Scope, process};
use crate::{RedactError, Report, annots_of, listed_annotations, page_streams, page_streams_within};

/// The categories of Acrobat's Remove Hidden Information panel that PdfCraft handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hidden {
    /// Document information (`/Info`) and XMP metadata streams.
    Metadata,
    /// Embedded files, associated and related files (`/AF`, `/RF`) and file attachment annotations.
    Attachments,
    /// Comments and markup annotations (with their pop-ups).
    Comments,
    /// Interactive form fields (flattened: their appearance stays as page content), and the
    /// template pages a form's script spawns pages from (`/Names /Templates`), which are kept out
    /// of the page tree but still hold content.
    FormFields,
    /// Text drawn invisibly (render modes 3 and 7) or wholly off the page.
    HiddenText,
    /// Optional content (layers) that is off: its content, then the layers themselves.
    HiddenLayers,
    Bookmarks,
    /// Links, actions (open action, additional actions, what bookmarks run) and document JavaScript.
    LinksActionsScripts,
    /// Private data of other applications (`/PieceInfo`), prepress data on images and Forms
    /// (`/OPI`, `/Alternates`), and page thumbnails (`/Thumb`), which a producer stores as a
    /// picture of the page as it was.
    PrivateData,
}

pub const HIDDEN: [Hidden; 9] = [
    Hidden::Metadata,
    Hidden::Attachments,
    Hidden::Comments,
    Hidden::FormFields,
    Hidden::HiddenText,
    Hidden::HiddenLayers,
    Hidden::Bookmarks,
    Hidden::LinksActionsScripts,
    Hidden::PrivateData,
];

impl Hidden {
    pub fn label(self) -> &'static str {
        match self {
            Hidden::Metadata => "Metadata",
            Hidden::Attachments => "File attachments",
            Hidden::Comments => "Comments and markups",
            Hidden::FormFields => "Form fields",
            Hidden::HiddenText => "Hidden text",
            Hidden::HiddenLayers => "Hidden layers",
            Hidden::Bookmarks => "Bookmarks",
            Hidden::LinksActionsScripts => "Links, actions and JavaScripts",
            Hidden::PrivateData => "Private data of other applications",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Hidden::Metadata => "metadata",
            Hidden::Attachments => "attachments",
            Hidden::Comments => "comments",
            Hidden::FormFields => "form-fields",
            Hidden::HiddenText => "hidden-text",
            Hidden::HiddenLayers => "hidden-layers",
            Hidden::Bookmarks => "bookmarks",
            Hidden::LinksActionsScripts => "links-actions-scripts",
            Hidden::PrivateData => "private-data",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        HIDDEN.into_iter().find(|h| h.id() == id)
    }
}

#[cfg(test)]
thread_local! {
    /// Passes over every page's content ([`content_pass`]) made on this thread.
    static CONTENT_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Walks of the whole object graph for owned entries ([`owners`]) made by [`scan_only`] on
    /// this thread.
    static OWNER_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many content passes and owner walks this thread has made, for tests to count the work.
#[cfg(test)]
pub(crate) fn passes() -> (usize, usize) {
    (CONTENT_PASSES.with(std::cell::Cell::get), OWNER_WALKS.with(std::cell::Cell::get))
}

fn catalog(doc: &Document) -> Option<(ObjRef, Dict)> {
    let r = doc.root()?;
    Some((r, doc.get(r).as_dict()?.clone()))
}

fn sub(doc: &Document, d: &Dict, key: &[u8]) -> Option<Dict> {
    d.get(key).and_then(|o| doc.resolve(o).as_dict().cloned())
}

/// The most name-tree nodes one count reads.
const NAME_TREE_NODE_BUDGET: usize = 100_000;
/// How deep a name tree is followed; a node below it counts as holding entries (see
/// [`name_tree_len_seen`]).
const NAME_TREE_MAX_DEPTH: usize = 32;

/// Entries of a name tree (`/Names` leaves, `/Kids` recursion). Each indirect node is read once,
/// however many `/Kids` arrays list it, so shared or cyclic kids cost one step per node rather
/// than one per path. Every `/Kids` entry the walk does not descend into (a repeated reference or
/// a non-dictionary) costs a step as well, so a long `/Kids` array of repeats cannot outrun the
/// budget. Depth and a total step budget bound the rest.
fn name_tree_len(doc: &Document, node: &Dict) -> usize {
    let (mut seen, mut visited) = (std::collections::HashSet::new(), 0);
    name_tree_len_seen(doc, node, 0, &mut seen, &mut visited)
}

/// Entries of a catalog's name tree `key` (`/EmbeddedFiles` or `/JavaScript`, under `/Names`), for a
/// count. Absent counts nothing; a `/Names`, or a tree in it, that is present but malformed counts as
/// one unknown entry, never as absent (see [`name_tree_len_seen`]).
fn names_tree_count(doc: &Document, cat: &Dict, key: &[u8]) -> usize {
    match dict_entry(doc, cat, b"Names") {
        Ok(None) => 0,
        Err(()) => 1,
        Ok(Some(names)) => match dict_entry(doc, &names, key) {
            Ok(None) => 0,
            Ok(Some(tree)) => name_tree_len(doc, &tree),
            Err(()) => 1,
        },
    }
}

/// The dictionary `key` of `d` holds: `Ok(None)` only when the entry is absent, `Err(())` when it is
/// present but isn't a dictionary. A present entry that resolves to null (a broken indirect carrier
/// included) is not absent: it is malformed.
fn dict_entry(doc: &Document, d: &Dict, key: &[u8]) -> Result<Option<Dict>, ()> {
    let Some(o) = d.get(key) else { return Ok(None) };
    let held = doc.resolve(o);
    held.as_dict().cloned().map(Some).ok_or(())
}

/// Whether the catalog's `/Names`, or the `key` tree in it (`/EmbeddedFiles` or `/JavaScript`), is
/// present but isn't a dictionary: the name trees it holds can't be read, so removing what they hold is
/// refused.
fn names_tree_malformed(doc: &Document, cat: &Dict, key: &[u8]) -> bool {
    match dict_entry(doc, cat, b"Names") {
        Err(()) => true,
        Ok(None) => false,
        Ok(Some(names)) => dict_entry(doc, &names, key).is_err(),
    }
}

fn name_tree_len_seen(doc: &Document, node: &Dict, depth: usize, seen: &mut std::collections::HashSet<ObjRef>, visited: &mut usize) -> usize {
    *visited = visited.saturating_add(1);
    // A `/Names` or `/Kids` that is present but isn't an array is a malformed node, counted as one
    // unknown entry (an odd-length `/Names` has a key without its value, and counts it too).
    // A present `/Names` that resolves to null is malformed too, as one that isn't an array is.
    let leaves = node.get(b"Names").map_or(0, |n| doc.resolve(n).as_array().map_or(1, |a| a.len().div_ceil(2)));
    let kids_held = node.get(b"Kids").map(|k| doc.resolve(k));
    let malformed_kids = kids_held.as_deref().is_some_and(|k| k.as_array().is_none());
    let kids = kids_held.as_deref().and_then(Object::as_array).map_or(&[][..], Vec::as_slice);
    // Past a limit, the node's own entries are counted and what lies below it is not read: it may
    // hold entries, so it counts as one more (a tree that is too deep is never taken for an empty
    // one). Only a node with nothing below it, as a genuinely empty tree is, counts nothing more.
    if depth > NAME_TREE_MAX_DEPTH || *visited > NAME_TREE_NODE_BUDGET {
        return leaves.saturating_add(usize::from(!kids.is_empty() || malformed_kids));
    }
    let mut n = leaves.saturating_add(usize::from(malformed_kids));
    for k in kids {
        if *visited > NAME_TREE_NODE_BUDGET {
            return n.saturating_add(1);
        }
        let held;
        let kid = match k {
            // A kid listed again costs one step and is not counted again: each node is read once.
            Object::Ref(r) if !seen.insert(*r) => {
                *visited = visited.saturating_add(1);
                continue;
            }
            Object::Ref(r) => {
                held = doc.get(*r);
                held.as_dict()
            }
            other => other.as_dict(),
        };
        match kid {
            Some(kid) => n = n.saturating_add(name_tree_len_seen(doc, kid, depth + 1, seen, visited)),
            // A kid that isn't a dictionary (or names nothing) is a malformed node: one unknown entry.
            None => {
                *visited = visited.saturating_add(1);
                n = n.saturating_add(1);
            }
        }
    }
    n
}

/// Why a template name tree or the page tree could not be read in full.
#[derive(Debug, Clone, Copy)]
enum TreeGap {
    /// Nested deeper than [`NAME_TREE_MAX_DEPTH`].
    Deep,
    /// More nodes and entries than [`TREE_STEPS`].
    Big,
    /// A node that isn't a dictionary, or a `/Names` or `/Kids` that isn't the array it must be, or
    /// an entry of the tree that isn't a reference or a page written in its node.
    Malformed,
    /// The catalog's `/Names` or the `/Templates` in it is present but isn't a dictionary.
    Entry,
    /// A page written in place in a node that the file may share (the node, or the array holding the
    /// page, is an indirect object): another part of the file may keep the page, so removing the tree
    /// would not remove it. The owner's sole use can't be proven cheaply, so removal refuses.
    Shared,
}

impl TreeGap {
    fn why(self) -> &'static str {
        match self {
            TreeGap::Deep => "it is nested too deeply",
            TreeGap::Big => "it is too large",
            TreeGap::Malformed => "a node in it is malformed",
            TreeGap::Entry => "its /Names or /Templates entry is not a dictionary",
            TreeGap::Shared => "a page written in place is in an object the file may share",
        }
    }
}

/// The steps one tree walk may take in all, counting every node and every entry read, shared or
/// not. A walk past it is refused rather than cut short.
const TREE_STEPS: usize = 1_000_000;

fn tree_step(steps: &mut usize) -> Result<(), TreeGap> {
    *steps += 1;
    if *steps > TREE_STEPS { Err(TreeGap::Big) } else { Ok(()) }
}

/// The template entries a template name tree (`/Templates`) holds, read in full: every node and
/// entry, inline ones included, within [`TREE_STEPS`] and [`NAME_TREE_MAX_DEPTH`]. A node that two
/// lists name is read once. One item per entry: its page's reference, or `None` for a page written
/// in its node. Such a page is not an object another part of the file can name, so it leaves with
/// the node. Any other inline value (a number, a name, a null, a dictionary that is not a page) is
/// an error, as is anything the walk cannot read: removing the tree must not report entries it
/// didn't reach, nor pass over a value it can't account for.
///
/// `shared` says the tree's root is reached through an indirect object: a page written in place in
/// such a node (or in an array that is itself indirect) is refused as [`TreeGap::Shared`].
fn template_tree_pages(doc: &Document, node: &Dict, shared: bool) -> Result<Vec<Option<ObjRef>>, TreeGap> {
    let (mut out, mut seen, mut steps) = (Vec::new(), std::collections::HashSet::new(), 0);
    template_node_pages(doc, node, 0, shared, &mut seen, &mut out, &mut steps)?;
    Ok(out)
}

fn template_node_pages(
    doc: &Document,
    node: &Dict,
    depth: usize,
    shared: bool,
    seen: &mut std::collections::HashSet<ObjRef>,
    out: &mut Vec<Option<ObjRef>>,
    steps: &mut usize,
) -> Result<(), TreeGap> {
    if depth > NAME_TREE_MAX_DEPTH {
        return Err(TreeGap::Deep);
    }
    if let Some(names) = node.get(b"Names") {
        let names_shared = shared || matches!(names, Object::Ref(_));
        let names = doc.resolve(names);
        let leaves = names.as_array().ok_or(TreeGap::Malformed)?;
        // A key without its value names nothing, but it is not a well-formed name tree.
        if leaves.len() % 2 != 0 {
            return Err(TreeGap::Malformed);
        }
        for value in leaves.chunks(2).filter_map(|pair| pair.get(1)) {
            tree_step(steps)?;
            match value {
                Object::Ref(_) => out.push(value.as_ref()),
                // A page written in its node leaves with the tree, unless the node is shared.
                Object::Dict(d) if d.name(b"Type") == Some(b"Page") => {
                    if names_shared {
                        return Err(TreeGap::Shared);
                    }
                    out.push(None);
                }
                // Anything else written in place (a scalar, a null, a dictionary that is no page)
                // names no page the removal can account for: refused rather than passed over.
                _ => return Err(TreeGap::Malformed),
            }
        }
    }
    if let Some(kids) = node.get(b"Kids") {
        let kids_shared = shared || matches!(kids, Object::Ref(_));
        let kids = doc.resolve(kids);
        for kid in kids.as_array().ok_or(TreeGap::Malformed)? {
            tree_step(steps)?;
            match kid {
                Object::Ref(r) => {
                    if !seen.insert(*r) {
                        continue;
                    }
                    let held = doc.get(*r);
                    let child = held.as_dict().ok_or(TreeGap::Malformed)?;
                    template_node_pages(doc, child, depth + 1, true, seen, out, steps)?;
                }
                direct => {
                    let child = direct.as_dict().ok_or(TreeGap::Malformed)?;
                    template_node_pages(doc, child, depth + 1, kids_shared, seen, out, steps)?;
                }
            }
        }
    }
    Ok(())
}

/// The page objects of the visible page tree (the catalog's `/Pages`, through `/Kids`), read in
/// full under the same limits as [`template_tree_pages`]. A leaf without a reference is a page
/// written in place; it is never named by a template entry, so it needs no entry here. A reference
/// that leads through other references to a page names that page ([`last_ref`]), as a template
/// entry's reference does.
fn visible_pages(doc: &Document, pages_root: &Object) -> Result<std::collections::HashSet<ObjRef>, TreeGap> {
    let (mut out, mut seen, mut steps) = (std::collections::HashSet::new(), std::collections::HashSet::new(), 0);
    visible_node(doc, pages_root, 0, &mut seen, &mut out, &mut steps)?;
    Ok(out)
}

fn visible_node(
    doc: &Document,
    o: &Object,
    depth: usize,
    seen: &mut std::collections::HashSet<ObjRef>,
    out: &mut std::collections::HashSet<ObjRef>,
    steps: &mut usize,
) -> Result<(), TreeGap> {
    tree_step(steps)?;
    if depth > NAME_TREE_MAX_DEPTH {
        return Err(TreeGap::Deep);
    }
    let r = o.as_ref().map(|r| last_ref(doc, r));
    if let Some(r) = r
        && !seen.insert(r)
    {
        return Ok(());
    }
    let held = doc.resolve(o);
    let node = held.as_dict().ok_or(TreeGap::Malformed)?;
    // A `/Type /Page` is a leaf even with a `/Kids`, as the page model reads it (`pdfcraft_model`).
    match node.get(b"Kids").filter(|_| node.name(b"Type") != Some(b"Page")) {
        Some(kids) => {
            let kids = doc.resolve(kids);
            for kid in kids.as_array().ok_or(TreeGap::Malformed)? {
                visible_node(doc, kid, depth + 1, seen, out, steps)?;
            }
        }
        None => out.extend(r),
    }
    Ok(())
}

/// The form's template tree (`/Names /Templates`) and whether the file reaches it through an
/// indirect object (`/Names` or `/Templates` is a reference): `None` when the catalog has none. A
/// `/Names` or `/Templates` that is present but isn't a dictionary is an error, never an empty tree.
fn template_tree(doc: &Document, root_dict: &Dict) -> Result<Option<(Dict, bool)>, TreeGap> {
    let Some(names_obj) = root_dict.get(b"Names") else { return Ok(None) };
    let names_shared = matches!(names_obj, Object::Ref(_));
    let names = doc.resolve(names_obj).as_dict().cloned().ok_or(TreeGap::Entry)?;
    let Some(templates) = names.get(b"Templates") else { return Ok(None) };
    let templates_shared = matches!(templates, Object::Ref(_));
    let tree = doc.resolve(templates).as_dict().cloned().ok_or(TreeGap::Entry)?;
    Ok(Some((tree, names_shared || templates_shared)))
}

/// How many template entries the form's template tree holds, for the counts. A tree that can't be
/// read in full counts as one: it may hold pages, and removal refuses it.
fn template_count(doc: &Document, root_dict: &Dict) -> usize {
    match template_tree(doc, root_dict) {
        Ok(None) => 0,
        Ok(Some((templates, shared))) => template_tree_pages(doc, &templates, shared).map_or(1, |entries| entries.len()),
        Err(_) => 1,
    }
}

fn unreadable_templates(gap: TreeGap) -> RedactError {
    RedactError::Refused(format!(
        "the form's template pages can't be read in full ({}), so they can't be removed safely; nothing was changed",
        gap.why()
    ))
}

/// The template pages that removing the template tree blanks, read before anything in the document
/// changes. Each is a page object (`/Type /Page`, or `/Type /Template` as the app writes a hidden
/// template page) that the visible page tree doesn't list: blanking
/// it leaves a bare page, so the content, annotations and resources it held are unreachable from it
/// while a reference to it (a named destination, say) still resolves to a page. A visible page the
/// tree also names is left alone. A template entry that names anything else, or a tree or page
/// tree that can't be read in full, refuses the removal: the document is not changed.
fn template_pages_to_blank(doc: &Document, root_dict: &Dict) -> Result<Vec<ObjRef>, RedactError> {
    let Some((templates, shared)) = template_tree(doc, root_dict).map_err(unreadable_templates)? else { return Ok(Vec::new()) };
    let entries = template_tree_pages(doc, &templates, shared).map_err(unreadable_templates)?;
    let refs: Vec<ObjRef> = entries.into_iter().flatten().collect();
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    let pages_root =
        root_dict.get(b"Pages").ok_or_else(|| RedactError::Refused("the page tree has no root, so the template pages can't be checked".into()))?;
    let visible = visible_pages(doc, pages_root).map_err(|gap| {
        RedactError::Refused(format!(
            "the page tree can't be read in full ({}), so the template pages can't be checked; nothing was changed",
            gap.why()
        ))
    })?;
    let mut blank = Vec::new();
    for r in refs {
        // A reference through other references names the page it ends at, as the visible tree's
        // kids do; a chain that doesn't end at a page fails the check below.
        let r = last_ref(doc, r);
        if visible.contains(&r) {
            continue;
        }
        let held = doc.get(r);
        match held.as_dict() {
            Some(d) if matches!(d.name(b"Type"), Some(b"Page" | b"Template")) => blank.push(r),
            _ => {
                return Err(RedactError::Refused(
                    "a form's template entry names an object that is not a page, so the template pages can't be removed safely; nothing was changed"
                        .into(),
                ));
            }
        }
    }
    Ok(blank)
}

/// The bare page a template page is blanked to.
fn bare_page() -> Object {
    let mut bare = Dict::new();
    bare.set(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
    Object::Dict(bare)
}

/// The most distinct outline items one count reads, over all levels together.
const OUTLINE_ITEM_BUDGET: usize = 100_000;

fn outline_len(doc: &Document, first: Option<&Object>, depth: usize) -> usize {
    let (mut seen, mut counted) = (std::collections::HashSet::new(), 0);
    outline_len_seen(doc, first, depth, &mut seen, &mut counted)
}

/// Counts an outline level and everything below it, each item once. `seen` holds the indirect items
/// already counted, and `counted` every item counted so far, inline ones included, which the total
/// budget applies to. An item that two others name (as `/First` or `/Next`) is counted where the walk
/// first reaches it, and a level stops at an item already seen, because the walk that reached that
/// item counts the rest of its level. A hostile outline therefore costs one step per item, not 2^n
/// steps for n levels of shared children. The depth limit of 64 only matters for outlines nested that
/// deep: an item first reached through a deeper path is not visited again from a shallower one, so
/// items nested beyond the limit may stay uncounted.
fn outline_len_seen(
    doc: &Document,
    first: Option<&Object>,
    depth: usize,
    seen: &mut std::collections::HashSet<ObjRef>,
    counted: &mut usize,
) -> usize {
    let mut n = 0;
    let mut cur = first.cloned();
    let mut guard = 0;
    while let Some(o) = cur {
        guard += 1;
        if guard > 100_000 || depth > 64 || *counted >= OUTLINE_ITEM_BUDGET {
            break;
        }
        if let Object::Ref(r) = &o
            && !seen.insert(*r)
        {
            break;
        }
        let Some(d) = doc.resolve(&o).as_dict().cloned() else { break };
        *counted += 1;
        n += 1 + outline_len_seen(doc, d.get(b"First"), depth + 1, seen, counted);
        cur = d.get(b"Next").cloned();
    }
    n
}

/// Takes out the action of outline item `d` when it does more than go to a place in this document
/// (a script, a launch, a web or remote link, a form submission); a jump with an action chained
/// after it (`/Next`) keeps only the jump. Items it links to that are written in place are cleaned
/// the same way, and items that are objects of their own go on `next`. Every link counts, not only
/// `/First` and `/Next`: a damaged outline may reach an item only backwards, and a full save keeps
/// that item too. `items` counts every item cleaned, inline ones included. Returns how many actions
/// went, or `None` past the depth limit or past [`OUTLINE_ITEM_BUDGET`] items.
fn clean_outline_item(doc: &Document, d: &mut Dict, next: &mut Vec<ObjRef>, items: &mut usize, depth: usize) -> Option<usize> {
    *items = items.saturating_add(1);
    if depth > MAX_DIRECT_DEPTH || *items > OUTLINE_ITEM_BUDGET {
        return None;
    }
    let mut n = 0;
    if let Some(action) = d.get(b"A").and_then(|a| doc.resolve(a).as_dict().cloned()) {
        match (action.name(b"S"), action.get(b"D")) {
            (Some(b"GoTo"), _) if !action.contains(b"Next") => {}
            (Some(b"GoTo"), Some(place)) => {
                let mut jump = Dict::new();
                jump.set(b"S".to_vec(), Object::name("GoTo"));
                jump.set(b"D".to_vec(), place.clone());
                d.set(b"A".to_vec(), Object::Dict(jump));
                n += 1;
            }
            _ => {
                d.remove(b"A");
                n += 1;
            }
        }
    }
    for key in [&b"First"[..], b"Last", b"Next", b"Prev", b"Parent"] {
        match d.get_mut(key) {
            Some(Object::Ref(r)) => next.push(*r),
            Some(Object::Dict(kid)) => n += clean_outline_item(doc, kid, next, items, depth + 1)?,
            _ => {}
        }
    }
    Some(n)
}

/// [`clean_outline_item`] over the outline from the objects in `next`, after `items` items cleaned
/// already: the outline objects to write back, and how many actions went. Each object is read once;
/// `None` when the outline is larger than [`OUTLINE_ITEM_BUDGET`] items or nests in place past the
/// depth limit, so the removal can't be shown complete.
fn outline_without_actions(doc: &Document, mut next: Vec<ObjRef>, mut items: usize) -> Option<(Vec<(ObjRef, Dict)>, usize)> {
    let (mut out, mut n, mut seen) = (Vec::new(), 0, std::collections::HashSet::new());
    while let Some(r) = next.pop() {
        if !seen.insert(r) {
            continue;
        }
        if seen.len() > OUTLINE_ITEM_BUDGET {
            return None;
        }
        let Some(mut d) = doc.get(r).as_dict().cloned() else { continue };
        let went = clean_outline_item(doc, &mut d, &mut next, &mut items, 0)?;
        if went > 0 {
            out.push((r, d));
            n += went;
        }
    }
    Some((out, n))
}

/// How many outline actions Links, actions and JavaScripts would take out ([`clean_outline_item`]).
/// An outline too large or too deep to follow counts as one, so the removal runs and refuses it.
fn outline_action_count(doc: &Document, cat: &Dict) -> usize {
    let (mut next, mut items) = (Vec::new(), 0);
    let mut n = match cat.get(b"Outlines") {
        Some(Object::Ref(r)) => {
            next.push(*r);
            0
        }
        Some(Object::Dict(o)) => clean_outline_item(doc, &mut o.clone(), &mut next, &mut items, 0).unwrap_or(1),
        _ => return 0,
    };
    n += outline_without_actions(doc, next, items).map_or(1, |(_, went)| went);
    n
}

/// Entries that hold a category's data wherever they appear, not only on the catalog and pages:
/// XMP on images, fonts and Forms, private data on Forms, associated files on pages and
/// annotations, additional actions on fields. Images and Forms also carry prepress data: an OPI
/// proxy's link to the original file, and alternate images, which can be the unedited original.
/// A file specification's related files (`/RF`) are embedded data, held wherever the specification is.
const OWNED: [(Hidden, &[u8]); 7] = [
    (Hidden::Metadata, b"Metadata"),
    (Hidden::PrivateData, b"PieceInfo"),
    (Hidden::PrivateData, b"OPI"),
    (Hidden::PrivateData, b"Alternates"),
    (Hidden::Attachments, b"AF"),
    (Hidden::Attachments, b"RF"),
    (Hidden::LinksActionsScripts, b"AA"),
];

/// Keys whose dictionary values map names a producer chooses to objects (resources, glyph
/// procedures, named destinations, role and class maps, private data by application). A name
/// there may be spelt like an owned entry (a font called `/AF`), so these maps are walked but
/// never stripped.
const NAME_MAPS: [&[u8]; 14] = [
    b"Font",
    b"XObject",
    b"ExtGState",
    b"ColorSpace",
    b"Pattern",
    b"Shading",
    b"Properties",
    b"CharProcs",
    b"Dests",
    b"RoleMap",
    b"ClassMap",
    b"Colorants",
    b"Schema",
    b"PieceInfo",
];

/// How deep the owner sweep follows dictionaries and arrays written in place.
const MAX_DIRECT_DEPTH: usize = 64;

/// What a dictionary is to the owner sweep.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Held {
    /// An object that may own an entry of [`OWNED`].
    Owner,
    /// A [`NAME_MAPS`] map: its keys are names, its values owners.
    Map,
    /// An appearance dictionary (`/AP`): its dictionary values map appearance states.
    Appearances,
}

impl Held {
    fn child(self, key: &[u8]) -> Held {
        match self {
            Held::Owner if NAME_MAPS.contains(&key) => Held::Map,
            Held::Owner if key == b"AP" => Held::Appearances,
            Held::Appearances => Held::Map,
            _ => Held::Owner,
        }
    }
}

/// Indirect objects that hold an owned entry, each with the role it was reached in.
type Holders = Vec<(ObjRef, Held)>;

/// The objects reachable from the catalog that hold one of `keys` outside a name map, and how
/// many dictionaries hold each key. Each object is read at most once per [`Held`] role, so a
/// shared or cyclic graph costs one step per object.
fn owners(doc: &Document, keys: &[&[u8]]) -> Result<(Vec<usize>, Holders), RedactError> {
    let mut held = vec![0; keys.len()];
    let mut holders = Vec::new();
    let Some(root) = doc.root() else { return Ok((held, holders)) };
    let mut next = vec![(root, Held::Owner)];
    let mut seen = std::collections::HashSet::new();
    while let Some((r, role)) = next.pop() {
        if !seen.insert((r, role)) {
            continue;
        }
        if find_owned(&doc.get(r), role, keys, &mut held, &mut next, 0)? {
            holders.push((r, role));
        }
    }
    Ok((held, holders))
}

/// Counts the dictionaries in `o` (and what it holds in place) that hold one of `keys`, and
/// queues the indirect objects it names. Returns whether any key was found.
fn find_owned(o: &Object, role: Held, keys: &[&[u8]], held: &mut [usize], next: &mut Vec<(ObjRef, Held)>, depth: usize) -> Result<bool, RedactError> {
    if depth > MAX_DIRECT_DEPTH {
        return Err(RedactError::TooDeep);
    }
    let (d, role) = match o {
        Object::Ref(r) => {
            next.push((*r, role));
            return Ok(false);
        }
        Object::Array(a) => {
            let mut found = false;
            for v in a {
                found |= find_owned(v, Held::Owner, keys, held, next, depth + 1)?;
            }
            return Ok(found);
        }
        Object::Dict(d) => (d, role),
        // A stream's dictionary is never a name map.
        Object::Stream(s) => (&s.dict, Held::Owner),
        _ => return Ok(false),
    };
    let mut found = false;
    if role != Held::Map {
        for (i, k) in keys.iter().enumerate() {
            if d.contains(k)
                && let Some(n) = held.get_mut(i)
            {
                *n = n.saturating_add(1);
                found = true;
            }
        }
    }
    for (k, v) in d.iter() {
        found |= find_owned(v, role.child(k), keys, held, next, depth + 1)?;
    }
    Ok(found)
}

/// Removes `keys` from `o` and from what it holds in place, outside name maps. [`owners`] has
/// already refused anything nested past the depth limit.
fn strip_owned(o: &mut Object, role: Held, keys: &[&[u8]], depth: usize) {
    if depth > MAX_DIRECT_DEPTH {
        return;
    }
    let (d, role) = match o {
        Object::Array(a) => {
            for v in a {
                strip_owned(v, Held::Owner, keys, depth + 1);
            }
            return;
        }
        Object::Dict(d) => (d, role),
        Object::Stream(s) => (&mut s.dict, Held::Owner),
        _ => return,
    };
    if role != Held::Map {
        for k in keys {
            d.remove(k);
        }
    }
    let names: Vec<Vec<u8>> = d.iter().filter(|(_, v)| matches!(v, Object::Array(_) | Object::Dict(_))).map(|(k, _)| k.clone()).collect();
    for k in names {
        if let Some(v) = d.get_mut(&k) {
            strip_owned(v, role.child(&k), keys, depth + 1);
        }
    }
}

/// Annotations that embed media or a 3D model. Their embedded data is an attachment's, so Attachments
/// removes it.
const MEDIA_SUBTYPES: [&[u8]; 4] = [b"Movie", b"RichMedia", b"3D", b"Screen"];

/// What holds the embedded data of a multimedia annotation: a file specification's embedded file
/// stream (`/EF`, where a movie, a media clip, a rich media asset or a 3D model is filed), and a 3D
/// annotation's model (`/3DD`, a stream or a file specification).
const MEDIA_DATA: [&[u8]; 2] = [b"EF", b"3DD"];

/// Whether `o`, a reference or an annotation written in place, is one of [`MEDIA_SUBTYPES`]. The
/// `/Subtype` may be indirect, as the other annotation readers take it ([`crate::subtype`]).
fn media_annotation(doc: &Document, o: &Object) -> bool {
    doc.resolve(o).as_dict().is_some_and(|d| crate::subtype(doc, d).is_some_and(|s| MEDIA_SUBTYPES.contains(&s.as_slice())))
}

/// The holders of [`MEDIA_DATA`] within the multimedia annotations on the pages, as [`owners`] finds
/// them for the whole document, and how many dictionaries hold each key. Only those annotations and
/// what they hold or name are read, not every object of the file, so a document without multimedia
/// costs one walk of its page annotations.
///
/// The walk never enters a page: an annotation's `/P` names its page, whose `/Annots` list holds
/// the annotation again, so following it would count the annotations written in that list twice.
/// Every page is marked seen before the walk, so `/P` (and any other reference to a page) is
/// skipped, and only the branches the multimedia annotations own are read.
fn media_owners(doc: &Document) -> Result<(Vec<usize>, Holders), RedactError> {
    let mut held = vec![0; MEDIA_DATA.len()];
    let mut holders = Vec::new();
    let mut next: Vec<(ObjRef, Held)> = Vec::new();
    let pages = pdfcraft_model::pages(doc);
    let mut seen: std::collections::HashSet<(ObjRef, Held)> = pages.iter().map(|p| (p.obj, Held::Owner)).collect();
    for page in pages {
        for a in crate::annots_of(doc, &page.dict) {
            if !media_annotation(doc, &a) {
                continue;
            }
            match a.as_ref() {
                Some(r) => {
                    if seen.insert((r, Held::Owner)) && find_owned(&doc.get(r), Held::Owner, &MEDIA_DATA, &mut held, &mut next, 0)? {
                        holders.push((r, Held::Owner));
                    }
                }
                // Written in place in the page's list: its entries are edited there (strip_media_data).
                None => {
                    find_owned(&a, Held::Owner, &MEDIA_DATA, &mut held, &mut next, 0)?;
                }
            }
        }
    }
    while let Some((r, role)) = next.pop() {
        if seen.insert((r, role)) && find_owned(&doc.get(r), role, &MEDIA_DATA, &mut held, &mut next, 0)? {
            holders.push((r, role));
        }
    }
    Ok((held, holders))
}

/// Removes [`MEDIA_DATA`] from the multimedia annotations and what they name ([`media_owners`]): the
/// objects they name are stripped where they are, and annotations written in a page's list are
/// stripped in that list. The embedded streams left unreferenced go with the next full save.
fn strip_media_data(doc: &mut Document) -> Result<(), RedactError> {
    let (_, holders) = media_owners(doc)?;
    for (r, role) in holders {
        let mut o = (*doc.get(r)).clone();
        strip_owned(&mut o, role, &MEDIA_DATA, 0);
        doc.set(r, o);
    }
    for page in pdfcraft_model::pages(doc) {
        let Some(annots) = page.dict.get(b"Annots").cloned() else { continue };
        let (list_ref, mut list) = match annots {
            Object::Ref(r) => (Some(r), (*doc.get(r)).clone()),
            other => (None, other),
        };
        let Object::Array(items) = &mut list else { continue };
        let mut changed = false;
        for item in items.iter_mut() {
            if item.as_ref().is_none() && media_annotation(doc, item) {
                strip_owned(item, Held::Owner, &MEDIA_DATA, 0);
                changed = true;
            }
        }
        if changed {
            match list_ref {
                Some(r) => doc.set(r, list),
                None => {
                    doc.update_dict(page.obj, |d| {
                        d.set(b"Annots".to_vec(), list);
                    })?;
                }
            }
        }
    }
    Ok(())
}

/// The pages that hold a thumbnail (`/Thumb`), a picture of the page as it was whatever was removed
/// from it since (#6749). Only a page's own entry is one: elsewhere `/Thumb` can be a name a
/// producer chose (a collection item's field), so it is not swept like an [`OWNED`] key.
///
/// The page tree's leaves come from the page walk, which also finds leaves without `/Type /Page`.
/// That walk stops at its limits and skips pages outside the tree, and a full save still keeps
/// such a page when something else names it (a destination), so every object of the file that
/// says it is a page is looked at as well, and so is every leaf of a page tree node (one with
/// `/Type /Pages`, or reached from the catalog's `/Pages`) that has no other `/Type`, which keeps
/// one the walk cut off before reaching (a limit) when it has no `/Type /Page`. A `/Kids` array
/// elsewhere (a form field's widgets) does not name pages.
pub(crate) fn page_thumbnails(doc: &Document) -> Vec<ObjRef> {
    let mut found: std::collections::BTreeSet<ObjRef> = pdfcraft_model::pages(doc)
        .into_iter()
        .filter(|p| p.dict.contains(b"Thumb") && matches!(p.dict.name(b"Type"), None | Some(b"Page")))
        .map(|p| p.obj)
        .collect();
    let mut nodes: Vec<ObjRef> = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).into_iter().collect();
    for num in doc.object_numbers() {
        let r = ObjRef::new(num, doc.generation(num));
        let obj = doc.get(r);
        let Some(d) = obj.as_dict() else { continue };
        if d.name(b"Type") == Some(b"Page") && d.contains(b"Thumb") {
            found.insert(r);
        }
        if d.name(b"Type") == Some(b"Pages") {
            nodes.push(r);
        }
    }
    let mut seen = std::collections::HashSet::new();
    while let Some(node) = nodes.pop() {
        if !seen.insert(node) {
            continue;
        }
        let obj = doc.get(node);
        let Some(kids) = obj.as_dict().and_then(|d| d.get(b"Kids")) else { continue };
        let kids = doc.resolve(kids);
        for kid in kids.as_array().into_iter().flatten().filter_map(|k| k.as_ref()) {
            let child = doc.get(kid);
            let Some(k) = child.as_dict() else { continue };
            if k.contains(b"Kids") {
                nodes.push(kid);
            } else if k.contains(b"Thumb") && matches!(k.name(b"Type"), None | Some(b"Page")) {
                found.insert(kid);
            }
        }
    }
    found.into_iter().collect()
}

/// Every value of `key` held outside a name map, as [`owners`] finds them: with the indirect
/// object that holds it and whether it is that object's own entry (rather than one in a
/// dictionary written inside it). Fails as [`owners`] does for a graph nested too deeply.
pub(crate) fn owned_values(doc: &Document, key: &[u8]) -> Result<Vec<(ObjRef, bool, Object)>, RedactError> {
    let (_, holders) = owners(doc, &[key])?;
    let mut out = Vec::new();
    for (r, role) in holders {
        collect_owned(&doc.get(r), role, key, 0, &mut |own, v| out.push((r, own, v.clone())));
    }
    Ok(out)
}

/// Calls `found` with each value of `key` in `o` and what it holds in place, outside name maps
/// (the reading counterpart of [`strip_owned`]), and whether it is `o`'s own entry.
fn collect_owned(o: &Object, role: Held, key: &[u8], depth: usize, found: &mut dyn FnMut(bool, &Object)) {
    if depth > MAX_DIRECT_DEPTH {
        return;
    }
    let (d, role) = match o {
        Object::Array(a) => {
            for v in a {
                collect_owned(v, Held::Owner, key, depth + 1, found);
            }
            return;
        }
        Object::Dict(d) => (d, role),
        Object::Stream(s) => (&s.dict, Held::Owner),
        _ => return,
    };
    if role != Held::Map
        && let Some(v) = d.get(key)
    {
        found(depth == 0, v);
    }
    for (k, v) in d.iter() {
        if matches!(v, Object::Array(_) | Object::Dict(_)) {
            collect_owned(v, role.child(k), key, depth + 1, found);
        }
    }
}

/// Adds to `counts` each indirect reference that `o` holds in its own structure (a reference is not
/// followed, and a stream's dictionary is read). `None` when the structure is nested past
/// [`MAX_DIRECT_DEPTH`], which can't be read in full.
fn count_refs(o: &Object, depth: usize, counts: &mut std::collections::HashMap<ObjRef, usize>) -> Option<()> {
    if depth > MAX_DIRECT_DEPTH {
        return None;
    }
    match o {
        Object::Ref(r) => *counts.entry(*r).or_default() += 1,
        Object::Array(a) => {
            for v in a {
                count_refs(v, depth + 1, counts)?;
            }
        }
        Object::Dict(d) => {
            for (_, v) in d.iter() {
                count_refs(v, depth + 1, counts)?;
            }
        }
        Object::Stream(s) => {
            for (_, v) in s.dict.iter() {
                count_refs(v, depth + 1, counts)?;
            }
        }
        _ => {}
    }
    Some(())
}

/// Counts the references `o` holds (see [`count_refs`]) into `removed`, and queues each indirect object
/// they name that isn't queued yet (`read`), so the closure of what the removed values reach is read once.
/// Fails when `o` is nested too deeply to read, or once the walk's `steps` budget (shared with the `/RF`
/// reading, [`crate::elsewhere::MAX_RF_STEPS`]) is spent.
fn hold_refs(
    o: &Object,
    removed: &mut std::collections::HashMap<ObjRef, usize>,
    read: &mut std::collections::HashSet<ObjRef>,
    todo: &mut Vec<ObjRef>,
    steps: &mut usize,
) -> bool {
    let mut held = std::collections::HashMap::new();
    if count_refs(o, 0, &mut held).is_none() {
        return false;
    }
    for (r, n) in held {
        *steps = steps.saturating_add(1);
        if *steps > crate::elsewhere::MAX_RF_STEPS {
            return false;
        }
        *removed.entry(r).or_default() += n;
        if read.insert(r) {
            todo.push(r);
        }
    }
    true
}

/// Whether removing the related files (`/RF`) in `related` (their [`owned_values`]) takes every stream
/// they name out of the saved file. The proof reaches through indirect carriers: each indirect object the
/// removed values hold is read, and so is each one those name, down to the streams at the end of an
/// indirect related-file array, so a stream there is held to the same test as a dictionary written inside
/// the `/RF` value. Every object reached must be named by the removed values alone: each reference the file
/// holds to it, wherever it is written (the catalog, a retained action, another stream's dictionary, the
/// trailer), is counted, so a payload kept elsewhere is not taken for removed. An object that names itself
/// (a cycle) is read once and counted as it is named, so a cycle the removed values alone hold is removable,
/// and one something else also names is not. The reading shares the `/RF` step budget (`steps`): past it, or
/// past a structure nested too deeply, the file is not sole-owned. A file that can't be walked in full is
/// not sole-owned either. A holder of one of those values (a specification, or a stream or dictionary that
/// holds a related file) that the removed values reach as well is not sole-owned: its dictionary is read as
/// removed structure, and it holds the same references the value does, so they would be counted twice. That
/// overlap refuses, rather than being counted, because each occurrence would need tracking by its path.
fn related_files_sole_owned(doc: &Document, related: &[(ObjRef, bool, Object)], steps: &mut usize) -> bool {
    if related.is_empty() {
        return true;
    }
    // What the removed values hold, each object's references counted once: an indirect related-file
    // dictionary is read as the removed structure, however many entries name it, and each direct value as
    // written in its holder. `entries` counts the holders' own references to the dictionaries.
    let mut removed: std::collections::HashMap<ObjRef, usize> = std::collections::HashMap::new();
    let mut entries: std::collections::HashMap<ObjRef, usize> = std::collections::HashMap::new();
    let mut read: std::collections::HashSet<ObjRef> = std::collections::HashSet::new();
    let mut todo: Vec<ObjRef> = Vec::new();
    for (_, _, v) in related {
        match v {
            Object::Ref(d) => {
                *entries.entry(*d).or_default() += 1;
                if read.insert(*d) {
                    todo.push(*d);
                }
            }
            direct => {
                if !hold_refs(direct, &mut removed, &mut read, &mut todo, steps) {
                    return false;
                }
            }
        }
    }
    while let Some(r) = todo.pop() {
        if !hold_refs(&doc.get(r), &mut removed, &mut read, &mut todo, steps) {
            return false;
        }
    }
    // A holder that the removed structure reaches is read in full, its own related-file value included, so
    // that value's references were counted by the seed and again by the reading. Refused before the count.
    if related.iter().any(|(holder, _, _)| read.contains(holder)) {
        return false;
    }
    // Every reference the file holds: each object once, and the trailer.
    let mut total: std::collections::HashMap<ObjRef, usize> = std::collections::HashMap::new();
    for num in doc.object_numbers() {
        let r = ObjRef::new(num, doc.generation(num));
        if count_refs(&doc.get(r), 0, &mut total).is_none() {
            return false;
        }
    }
    for (_, v) in doc.trailer().iter() {
        if count_refs(v, 0, &mut total).is_none() {
            return false;
        }
    }
    // Every object the removed values reach (and each related-file dictionary they are named by) is held
    // by the removed values alone: the file's references to it are exactly theirs.
    let held = |r: &ObjRef| total.get(r).copied().unwrap_or(0);
    let theirs = |r: &ObjRef| removed.get(r).copied().unwrap_or(0) + entries.get(r).copied().unwrap_or(0);
    removed.keys().chain(entries.keys()).all(|r| held(r) == theirs(r))
}

/// The form-field dictionaries under `/AcroForm /Fields` (through `/Kids`), each once. A field's
/// own `/A` acts when its widgets are used, so action removal must reach it as well as the
/// widgets the pages list. A field object, and an indirect `/Kids` array, is entered once
/// however many parents name it, so a field written in place inside a shared array is listed
/// once and a cyclic or shared graph ends. The walk stops descending past [`MAX_DIRECT_DEPTH`]
/// (removal refuses such a nest).
fn field_dicts(doc: &Document) -> Vec<(Option<ObjRef>, Dict)> {
    let Some((_, cat)) = catalog(doc) else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    let mut entries = |o: Option<&Object>, depth: usize| -> Vec<(Option<ObjRef>, Dict, usize)> {
        let Some(o) = o else { return Vec::new() };
        if o.as_ref().is_some_and(|r| !seen.insert(r)) {
            return Vec::new();
        }
        doc.resolve(o)
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| Some((e.as_ref(), doc.resolve(&e).as_dict().cloned()?, depth)))
            .collect()
    };
    let mut todo = entries(sub(doc, &cat, b"AcroForm").as_ref().and_then(|af| af.get(b"Fields")), 0);
    let mut listed = std::collections::HashSet::new();
    let mut fields = Vec::new();
    while let Some((r, d, depth)) = todo.pop() {
        if r.is_some_and(|r| !listed.insert(r)) {
            continue;
        }
        if depth < MAX_DIRECT_DEPTH {
            todo.extend(entries(d.get(b"Kids"), depth + 1));
        }
        fields.push((r, d));
    }
    fields
}

/// Widget and Screen annotations that hold an action (`/A`) and that a full save keeps, but that
/// neither a page's `/Annots` nor the field walk reaches: one only the structure tree names, or a
/// widget its parent's `/Kids` leaves out (#9438). The owner sweep follows every reference from the
/// catalog, so it finds them. Each is listed once, in object order.
fn unreached_actions(doc: &Document) -> Result<Vec<ObjRef>, RedactError> {
    let (_, holders) = owners(doc, &[b"A"])?;
    let listed = listed_annotations(doc);
    let fields: std::collections::HashSet<ObjRef> = field_dicts(doc).into_iter().filter_map(|(r, _)| r).collect();
    let found: std::collections::BTreeSet<ObjRef> = holders
        .into_iter()
        .map(|(r, _)| r)
        .filter(|r| !listed.contains(r) && !fields.contains(r))
        .filter(|r| doc.get(*r).as_dict().is_some_and(|d| d.contains(b"A") && matches!(d.name(b"Subtype"), Some(b"Widget" | b"Screen"))))
        .collect();
    Ok(found.into_iter().collect())
}

/// Removes `/A` from every field dictionary, direct ones included: the spec lets a field be
/// written in place in `/Fields` or `/Kids`, and such a field has no object to update, so the
/// array that holds it is rewritten instead. Only what changed is written, and an object keeps
/// its kind (a stream stays a stream). Bounded like the rest of the walk for a malformed nest.
fn strip_field_actions(doc: &mut Document, cat: &mut Dict) -> Result<(), RedactError> {
    let acro_ref = cat.get(b"AcroForm").and_then(Object::as_ref);
    let Some(mut acro) = cat.get(b"AcroForm").map(|o| (*doc.resolve(o)).clone()).filter(|o| o.as_dict().is_some()) else { return Ok(()) };
    let Some(fields_obj) = acro.as_dict().and_then(|d| d.get(b"Fields")).cloned() else { return Ok(()) };
    let fields_ref = fields_obj.as_ref();
    let mut seen = std::collections::HashSet::new();
    seen.extend(fields_ref);
    let mut fields = (*doc.resolve(&fields_obj)).clone();
    if !strip_field_array(doc, &mut fields, 0, &mut seen)? {
        return Ok(());
    }
    match fields_ref {
        Some(r) => doc.set_existing(r, fields)?,
        None => {
            if let Some(d) = acro.as_dict_mut() {
                d.set(b"Fields".to_vec(), fields);
            }
            match acro_ref {
                Some(r) => doc.set_existing(r, acro)?,
                None => {
                    cat.set(b"AcroForm".to_vec(), acro);
                }
            }
        }
    }
    Ok(())
}

/// Strips `/A` from the fields listed in `array`, and from their `/Kids` below. Returns whether
/// `array` itself changed (a field written in place was rewritten); indirect fields and
/// `/Kids` arrays are written where they are, and only when something in them changed.
fn strip_field_array(
    doc: &mut Document,
    array: &mut Object,
    depth: usize,
    seen: &mut std::collections::HashSet<ObjRef>,
) -> Result<bool, RedactError> {
    // Past the limit a deeper `/A` would stay in the file while the removal reported success.
    if depth > MAX_DIRECT_DEPTH {
        return Err(RedactError::FieldDepth);
    }
    let Object::Array(items) = array else { return Ok(false) };
    let mut changed = false;
    for item in items.iter_mut() {
        // A field, or a `/Kids` array, named more than once is stripped once: revisiting its
        // subtree for every occurrence is exponential in a small, crafted field graph.
        if let Some(r) = item.as_ref()
            && !seen.insert(r)
        {
            continue;
        }
        let mut field = (*doc.resolve(item)).clone();
        let Some(dict) = field.as_dict_mut() else { continue };
        let mut edited = dict.remove(b"A").is_some();
        if let Some(kids) = dict.get(b"Kids").cloned() {
            // A child list may be an indirect array: it is edited in place, or the actions in it
            // would stay in the file while the walk reported them removed.
            let kids_ref = kids.as_ref();
            if kids_ref.is_none_or(|r| seen.insert(r)) {
                let mut list = (*doc.resolve(&kids)).clone();
                if strip_field_array(doc, &mut list, depth + 1, seen)? {
                    match kids_ref {
                        Some(r) => doc.set_existing(r, list)?,
                        None => {
                            dict.set(b"Kids".to_vec(), list);
                            edited = true;
                        }
                    }
                }
            }
        }
        if !edited {
            continue;
        }
        match item.as_ref() {
            Some(r) => doc.set_existing(r, field)?,
            None => {
                *item = field;
                changed = true;
            }
        }
    }
    Ok(changed)
}

/// Whether an annotation holds a primary action (`/A`) that only action removal takes out:
/// links go whole, and one with `/AA` is counted through it.
fn primary_action_only(d: &Dict) -> bool {
    has_primary_action(d) && !d.contains(b"AA") && d.name(b"Subtype") != Some(b"Link")
}

/// Whether an annotation's `/A` is an action. A Movie annotation's is not: it says whether and how
/// its movie plays, and playing is the default (ISO 32000, movie annotations), so taking out `/A false`
/// would turn playback on (#9437).
fn has_primary_action(d: &Dict) -> bool {
    d.contains(b"A") && d.name(b"Subtype") != Some(b"Movie")
}

/// A comment as the comments list sees it, less file attachments (removed with Attachments) and
/// redaction marks.
fn is_comment(subtype: &[u8]) -> bool {
    !matches!(subtype, b"FileAttachment" | b"Redact") && pdfcraft_annot::is_comment_subtype(&String::from_utf8_lossy(subtype))
}

/// The layers that are off in the default configuration: listed off (or not listed on, under
/// `/BaseState /OFF`), or turned off on screen by one of its usage rules (`/AS`, ISO 32000-2,
/// 8.11.4.4): a rule for the View event in the View category hides a layer whose
/// `/Usage /View /ViewState` is OFF. Rules that turn a layer on, or apply only when printing or
/// exporting, leave it as the lists say.
fn hidden_layers(doc: &Document) -> Vec<ObjRef> {
    let Some((_, cat)) = catalog(doc) else { return Vec::new() };
    let Some(oc) = sub(doc, &cat, b"OCProperties") else { return Vec::new() };
    let Some(d) = sub(doc, &oc, b"D") else { return Vec::new() };
    let refs = |o: Option<&Object>| -> Vec<ObjRef> {
        o.and_then(|g| doc.resolve(g).as_array().map(|a| a.iter().filter_map(Object::as_ref).collect())).unwrap_or_default()
    };
    let all = refs(oc.get(b"OCGs"));
    // sets: the lists are the document's, and a filter over every group would scan them each time
    let (on, off): (std::collections::HashSet<ObjRef>, std::collections::HashSet<ObjRef>) =
        (refs(d.get(b"ON")).into_iter().collect(), refs(d.get(b"OFF")).into_iter().collect());
    // The default state is /BaseState, then /ON turns groups on and /OFF turns them off, so a
    // group both lists name ends up off (§8.11.4.3, Table 101) — the viewer reads it the same way.
    let base_off = d.get(b"BaseState").map(|b| crate::resolve_chain(doc, b)).is_some_and(|b| b.as_name() == Some(b"OFF".as_slice()));
    let mut hidden: Vec<ObjRef> = all.iter().copied().filter(|g| off.contains(g) || (base_off && !on.contains(g))).collect();
    // Each rule, layer list and layer is read once, however often the rules name them: many rules
    // can share one long list.
    let known: std::collections::HashSet<ObjRef> = all.iter().copied().collect();
    let mut looked: std::collections::HashSet<ObjRef> = hidden.iter().copied().collect();
    let mut read = std::collections::HashSet::new();
    let rules = d.get(b"AS").and_then(|a| doc.resolve(a).as_array().cloned()).unwrap_or_default();
    for rule in &rules {
        if let Some(r) = rule.as_ref()
            && !read.insert(r)
        {
            continue;
        }
        let Some(rule) = doc.resolve(rule).as_dict().cloned() else { continue };
        let categories = rule.get(b"Category").and_then(|c| doc.resolve(c).as_array().cloned()).unwrap_or_default();
        if rule.name(b"Event") != Some(b"View") || !categories.iter().any(|c| c.as_name() == Some(b"View")) {
            continue;
        }
        if let Some(r) = rule.get(b"OCGs").and_then(Object::as_ref)
            && !read.insert(r)
        {
            continue;
        }
        for g in refs(rule.get(b"OCGs")) {
            if !known.contains(&g) || !looked.insert(g) {
                continue;
            }
            let usage = doc.get(g).as_dict().and_then(|layer| sub(doc, layer, b"Usage"));
            if usage.and_then(|u| sub(doc, &u, b"View")).is_some_and(|v| v.name(b"ViewState") == Some(b"OFF")) {
                hidden.push(g);
            }
        }
    }
    hidden
}

/// The objects a layer cleanup has reached by reference, and whether the lists naming each keep it.
type Cleaned = std::collections::HashMap<ObjRef, bool>;

/// `o` cleaned by `clean`: in its list when written there, and when written by reference, once and
/// where it is, however many lists name it (they keep the reference, or drop it when `clean` gives
/// `None`). A list that names one object many times costs one step per object, not one per path,
/// and a cycle stops where it began.
fn once(
    doc: &mut Document,
    o: &Object,
    cleaned: &mut Cleaned,
    clean: impl FnOnce(&mut Document, &Object, &mut Cleaned) -> Result<Option<Object>, RedactError>,
) -> Result<Option<Object>, RedactError> {
    let Object::Ref(r) = o else { return clean(doc, o, cleaned) };
    if let Some(&kept) = cleaned.get(r) {
        return Ok(kept.then(|| o.clone()));
    }
    cleaned.insert(*r, true);
    let held: &Object = &doc.resolve(o);
    let Some(new) = clean(doc, held, cleaned)? else {
        cleaned.insert(*r, false);
        return Ok(None);
    };
    if new != *held {
        doc.set_existing(*r, new)?;
    }
    Ok(Some(o.clone()))
}

/// `o` without the entries `keep` refuses, through nested arrays (an `/Order` holds sub-lists, and
/// `/RBGroups` holds groups), each array written by reference cleaned [`once`]. `None` when `keep`
/// refuses `o` itself, or when `o` is a sub-list (`depth` above 0) that named a layer and names
/// none now: it goes, with the heading that labelled it.
fn filtered(
    doc: &mut Document,
    o: &Object,
    keep: &impl Fn(&Object) -> bool,
    depth: usize,
    cleaned: &mut Cleaned,
) -> Result<Option<Object>, RedactError> {
    if depth > MAX_DIRECT_DEPTH {
        return Err(RedactError::TooDeep);
    }
    if !keep(o) {
        return Ok(None);
    }
    once(doc, o, cleaned, |doc, o, cleaned| {
        let Object::Array(a) = o else { return Ok(Some(o.clone())) };
        let mut out = Vec::new();
        for x in a {
            out.extend(filtered(doc, x, keep, depth + 1, cleaned)?);
        }
        // Anything but a text string (a heading) is a layer or a sub-list.
        let names = |l: &[Object]| l.iter().any(|x| !matches!(x, Object::String(_)));
        let emptied = depth > 0 && names(a.as_slice()) && !names(out.as_slice());
        Ok((!emptied).then_some(Object::Array(out)))
    })
}

/// An optional-content configuration without the layers `keep` refuses, in every list that names
/// them: on, off, order, locked, radio-button groups and usage rules (a rule, group or sub-list left
/// with no layer goes). A removed layer still named in any of them would stay in the file, its name
/// included.
fn config_without(doc: &mut Document, mut d: Dict, keep: &impl Fn(&Object) -> bool, cleaned: &mut Cleaned) -> Result<Dict, RedactError> {
    for k in [&b"ON"[..], b"OFF", b"Order", b"Locked", b"RBGroups"] {
        if let Some(v) = d.get(k).cloned() {
            let v = filtered(doc, &v, keep, 0, cleaned)?.unwrap_or_else(|| Object::Array(Vec::new()));
            d.set(k.to_vec(), v);
        }
    }
    let Some(rules) = d.get(b"AS").cloned() else { return Ok(d) };
    let rules = once(doc, &rules, cleaned, |doc, rules, cleaned| {
        let Object::Array(rules) = rules else { return Ok(Some(rules.clone())) };
        let mut kept = Vec::new();
        for rule in rules {
            kept.extend(once(doc, rule, cleaned, |doc, rule, cleaned| {
                let Some(mut rule) = rule.as_dict().cloned() else { return Ok(None) };
                if let Some(layers) = rule.get(b"OCGs").cloned() {
                    let Some(layers) = filtered(doc, &layers, keep, 0, cleaned)? else { return Ok(None) };
                    if doc.resolve(&layers).as_array().is_some_and(Vec::is_empty) {
                        return Ok(None);
                    }
                    rule.set(b"OCGs".to_vec(), layers);
                }
                Ok(Some(Object::Dict(rule)))
            })?);
        }
        Ok(Some(Object::Array(kept)))
    })?;
    if let Some(rules) = rules {
        d.set(b"AS".to_vec(), rules);
    }
    Ok(d)
}

/// Glyphs of hidden text, or content of hidden layers, on every page (`write` = remove them).
fn content_pass(doc: &mut Document, text: bool, layers: bool, write: bool) -> Result<(usize, std::collections::HashSet<ObjRef>), RedactError> {
    let off = if layers { hidden_layers(doc) } else { Vec::new() };
    if !text && !layers {
        return Ok((0, std::collections::HashSet::new()));
    }
    #[cfg(test)]
    CONTENT_PASSES.with(|n| n.set(n.get() + 1));
    let mut total = 0;
    let mut retained_off_layers = std::collections::HashSet::new();
    // The original image and form XObjects the rewrite drops or replaces, on any page.
    let mut doomed = Vec::new();
    let mut retired_properties = Vec::new();
    // The page tree is read once, and again only after a page's rewrite (pinning its inherited
    // resources can change its ancestors), not once per page: a scan of many pages stays linear.
    let mut pages = pdfcraft_model::pages(doc);
    let n = pages.len();
    for pi in 0..n {
        let Some(page) = pages.get(pi).cloned() else { break };
        let mut budget = pdfcraft_cos::DecodeBudget::page();
        let Ok((list, data)) = page_streams_within(doc, &page.dict, pi, &mut budget) else {
            if write {
                return Err(RedactError::Unreadable(pi + 1));
            }
            // Content that can't be read may hide anything: count it so the removal runs and
            // refuses the page, instead of a zero count skipping it.
            total += 1;
            continue;
        };
        let resources = page.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
        let mut report = Report::default();
        let mode = if write { Mode::Apply } else { Mode::Verify };
        let mut images = pdfcraft_cos::ImageBudget::new(doc);
        let mut scope = Scope::new(&[], mode, &mut report, budget, &mut images);
        if text {
            let c = page.crop(doc);
            scope.hidden_text = Some([c[0].min(c[2]), c[1].min(c[3]), c[0].max(c[2]), c[1].max(c[3])]);
        }
        scope.hidden_layers = off.iter().copied().collect();
        scope.layers_enabled = layers;
        let out = process(doc, &mut scope, &data, &resources, Matrix::IDENTITY);
        if let Some(error) = out.error {
            return Err(error.on_page(pi + 1));
        }
        // Bytes the parser can't read, or an inline image whose end is a guess: the walk reads past
        // them, so what it reads around them may not be what other readers draw (hidden text in a
        // broken `TJ` is neither found nor removed). As for content that doesn't decode, count the
        // page so the removal runs and refuses it.
        if out.unparsed || out.ambiguous {
            if write {
                return Err(RedactError::Unreadable(pi + 1));
            }
            total += 1;
            continue;
        }
        // Vertical text is laid out horizontally here, so whether it lies off the page can't be
        // told: removal refuses the page, and a scan counts it so that removal runs and refuses.
        if out.vertical && write {
            return Err(RedactError::VerticalText(pi + 1));
        }
        let blocks = scope.layer_blocks;
        let glyphs = scope.report.glyphs;
        let retained_for_page = std::mem::take(&mut scope.retained_off_layers);
        // What the walk leaves of the page's allowance, the cleanups below spend.
        let mut budget = scope.into_budget();
        total += out.residue + blocks + glyphs + usize::from(out.vertical);
        retained_off_layers.extend(retained_for_page);
        if !write {
            continue;
        }
        doomed.extend_from_slice(&out.doomed);
        retired_properties.extend(out.retired_properties);
        let mut new_list = list.clone();
        let mut changed = false;
        for (i, new) in out.streams.into_iter().enumerate() {
            let Some(bytes) = new else { continue };
            let mut dict = match &*doc.resolve(&list[i]) {
                Object::Stream(s) => s.dict.clone(),
                _ => Dict::new(),
            };
            dict.remove(b"Length");
            // The source text of an added item (Edit ▸ Add content) would keep what was removed.
            dict.remove(b"PCAdded");
            new_list[i] = Object::Ref(doc.add(Object::Stream(pdfcraft_cos::Stream::flate(dict, &bytes))));
            changed = true;
        }
        if changed || !out.xobjects.is_empty() || !out.replaced.is_empty() {
            // Pin inherited resources before replacing them. When no page still inherits the
            // original holder, retiring it also retires descriptions no longer used anywhere.
            crate::localize_resources(doc, &[pi])?;
            let mut cleaned_page = page.dict.clone();
            cleaned_page.set(b"Contents".to_vec(), Object::Array(new_list.clone()));
            let (_, page_content) = page_streams(doc, &cleaned_page, pi)?;
            let mut res = resources.clone();
            if !out.xobjects.is_empty() || !out.replaced.is_empty() {
                let mut xo = res.get(b"XObject").and_then(|x| doc.resolve(x).as_dict().cloned()).unwrap_or_default();
                // The rewritten XObjects first, as on Apply Redactions' pages: `prune` follows a
                // rewritten form left without resources of its own only under a name it can find.
                for (n, r) in &out.xobjects {
                    xo.set(n.clone(), Object::Ref(*r));
                }
                // A full save keeps whatever is still referenced: unlink the originals this page no
                // longer draws so the removed form or image bytes cannot survive in the saved file.
                crate::interp::prune(doc, &mut budget, &mut xo, &out.replaced, &page_content).map_err(|e| e.on_page(pi + 1))?;
                res.set(b"XObject".to_vec(), Object::Dict(xo));
            }
            retired_properties.extend(crate::interp::prune_properties(doc, &mut budget, &mut res, &page_content).map_err(|e| e.on_page(pi + 1))?);
            crate::type3::prune_type3_from_resources(doc, &mut budget, &mut res, &page_content, Some(&page.dict)).map_err(|e| e.on_page(pi + 1))?;
            doc.update_dict(page.obj, |d| {
                d.set(b"Contents".to_vec(), Object::Array(new_list));
                d.set(b"Resources".to_vec(), Object::Dict(res));
            })?;
            // Tags must not describe or point at what the page no longer shows.
            let (changed_ids, empty_ids) = crate::tags::touched(
                doc,
                &resources,
                pdfcraft_content::Pieces::join(&data).data(),
                pdfcraft_content::Pieces::join(&page_content).data(),
            );
            crate::tags::clean(doc, page.obj, None, &changed_ids, &empty_ids)?;
            pages = pdfcraft_model::pages(doc);
        }
        for (old, new, changed, empty) in out.tag_changes {
            crate::tags::clean(doc, page.obj, Some((old, new)), &changed, &empty)?;
        }
    }
    // What a page no longer draws must not stay reachable through an inherited or shared
    // /Resources either.
    // Only a removal rewrites the document; a count on a clone has nothing to unlink, and a
    // cleanup error there would be mistaken for "nothing to remove".
    if write {
        crate::interp::unlink_doomed(doc, &doomed, &retired_properties)?;
    }
    Ok((total, retained_off_layers))
}

/// How many items each category would remove (categories with nothing are included as 0).
pub fn scan(doc: &Document) -> Vec<(Hidden, usize)> {
    scan_only(doc, &HIDDEN)
}

/// [`scan`] for the categories in `which` alone, in [`HIDDEN`] order, each once. A category's
/// count costs what it reads: hidden text and hidden layers read every page's content, and
/// metadata, attachments, links and private data walk every object the catalog reaches, so
/// counting bookmarks alone does neither.
pub fn scan_only(doc: &Document, which: &[Hidden]) -> Vec<(Hidden, usize)> {
    let cat = catalog(doc).map(|c| c.1).unwrap_or_default();
    let annots_read = std::cell::OnceCell::<Vec<Dict>>::new();
    let annots = || {
        annots_read.get_or_init(|| {
            pdfcraft_model::pages(doc).iter().flat_map(|p| annots_of(doc, &p.dict)).filter_map(|a| doc.resolve(&a).as_dict().cloned()).collect()
        })
    };
    let count_sub = |s: &[u8]| annots().iter().filter(|a| a.name(b"Subtype") == Some(s)).count();
    let held = std::cell::OnceCell::<Vec<usize>>::new();
    let owned = |h: Hidden| {
        let held = held.get_or_init(|| {
            #[cfg(test)]
            OWNER_WALKS.with(|n| n.set(n.get() + 1));
            let owned_keys: Vec<&[u8]> = OWNED.iter().map(|o| o.1).collect();
            // A graph nested too deeply to walk counts as holding everything, so the removal
            // runs and refuses it.
            owners(doc, &owned_keys).map_or_else(|_| vec![1; OWNED.len()], |o| o.0)
        });
        OWNED.iter().zip(held).filter(|(o, _)| o.0 == h).map(|(_, n)| n).sum::<usize>()
    };
    let mut doc2 = doc.clone();
    HIDDEN
        .into_iter()
        .filter(|h| which.contains(h))
        .map(|h| {
            let n = match h {
                Hidden::Metadata => {
                    let info = doc.trailer().get(b"Info").and_then(|i| doc.resolve(i).as_dict().map(|d| d.len())).unwrap_or(0);
                    info + owned(Hidden::Metadata)
                }
                Hidden::Attachments => {
                    names_tree_count(doc, &cat, b"EmbeddedFiles")
                        + count_sub(b"FileAttachment")
                        + owned(Hidden::Attachments)
                        // a movie's, rich media's, 3D model's or screen's embedded data (one that can't be read counts)
                        + media_owners(doc).map_or(1, |(held, _)| held.iter().sum::<usize>())
                }
                Hidden::Comments => annots().iter().filter(|a| is_comment(a.name(b"Subtype").unwrap_or(b""))).count(),
                Hidden::FormFields => {
                    let n = pdfcraft_forms::fields(doc).len();
                    let fields = if n > 0 {
                        n
                    } else if cat.contains(b"AcroForm") {
                        1
                    } else {
                        0
                    };
                    // the template pages a form's script spawns pages from
                    fields + template_count(doc, &cat)
                }
                Hidden::HiddenText => content_pass(&mut doc2, true, false, false).map(|(n, _)| n).unwrap_or(0),
                Hidden::HiddenLayers => {
                    let off = hidden_layers(doc).len();
                    off + content_pass(&mut doc2, false, true, false).map(|(n, _)| n).unwrap_or(0)
                }
                Hidden::Bookmarks => sub(doc, &cat, b"Outlines").map_or(0, |o| outline_len(doc, o.get(b"First"), 0)),
                Hidden::LinksActionsScripts => {
                    let listed = listed_annotations(doc);
                    count_sub(b"Link")
                        + usize::from(cat.get(b"OpenAction").is_some_and(|a| doc.resolve(a).as_dict().is_some()))
                        + owned(Hidden::LinksActionsScripts)
                        + annots().iter().filter(|a| primary_action_only(a)).count()
                        // fields no page lists (a listed widget is counted with the annotations above)
                        + field_dicts(doc)
                            .into_iter()
                            .filter(|(r, d)| r.is_none_or(|r| !listed.contains(&r)) && d.contains(b"A") && !d.contains(b"AA"))
                            .count()
                        // widgets and screens reached neither way (one with `/AA` is counted through it)
                        + unreached_actions(doc).map_or(0, |found| {
                            found.into_iter().filter(|r| doc.get(*r).as_dict().is_some_and(|d| !d.contains(b"AA"))).count()
                        })
                        + names_tree_count(doc, &cat, b"JavaScript")
                        + outline_action_count(doc, &cat)
                        // an XFA form's scripts (and datasets) are in its XFA packets: one item, the packets
                        + usize::from(pdfcraft_xfa::xfa_shape(doc).is_some())
                }
                Hidden::PrivateData => owned(Hidden::PrivateData) + page_thumbnails(doc).len(),
            };
            (h, n)
        })
        .collect()
}

/// [`crate::globals::unshare`] for what left without marks: past `images` it is refused as finding
/// what shares the dictionaries is, since the error redaction gives (redact fewer pages at a time)
/// means nothing when no page was chosen.
pub(crate) fn unshare_unmarked(
    doc: &mut Document,
    before: &std::collections::HashSet<u32>,
    images: &mut pdfcraft_cos::ImageBudget,
) -> Result<usize, RedactError> {
    crate::globals::unshare(doc, before, images).map_err(|e| match e {
        RedactError::ImagesPastAllowance => RedactError::SharedJbig2Budget,
        e => e,
    })
}

/// Take from the outline of catalog `cat` every action that does more than go to a place in this
/// document (see [`outline_without_actions`]): bookmarks that stay keep where they go, not what
/// they run. An outline too large or nested too deep to follow is refused, not left half cleaned:
/// neither `cat` nor `doc` changes until the whole outline is cleaned.
fn strip_outline_actions(doc: &mut Document, cat: &mut Dict) -> Result<(), RedactError> {
    let (mut next, mut items) = (Vec::new(), 0);
    let root = match cat.get(b"Outlines") {
        Some(Object::Dict(o)) => {
            let mut o = o.clone();
            clean_outline_item(doc, &mut o, &mut next, &mut items, 0).ok_or(RedactError::TooDeep)?;
            Some(o)
        }
        Some(Object::Ref(r)) => {
            next.push(*r);
            None
        }
        _ => None,
    };
    let (objs, _) = outline_without_actions(doc, next, items).ok_or(RedactError::TooDeep)?;
    if let Some(o) = root {
        cat.set(b"Outlines".to_vec(), Object::Dict(o));
    }
    for (r, d) in objs {
        doc.set(r, Object::Dict(d));
    }
    Ok(())
}

/// Remove the chosen categories. Returns what was removed per category.
///
/// # Errors
///
/// This operation is not transactional: an error may leave `doc` partially modified, with
/// sensitive content still present. Call this on a working clone and replace the original only
/// on success. On any error, discard the working clone; do not save or reuse it.
pub fn remove_hidden(doc: &mut Document, which: &[Hidden]) -> Result<Vec<(Hidden, usize)>, RedactError> {
    // Only what the chosen categories need is counted: a full scan reads every page's content
    // twice and walks the whole object graph, which removing bookmarks alone doesn't need.
    let counts = scan_only(doc, which);
    remove_counted(doc, which, &counts, false)
}

/// The reference that holds the object `r` leads to through references to references, followed as
/// far as `Document::resolve` follows them (32).
fn last_ref(doc: &Document, mut r: ObjRef) -> ObjRef {
    for _ in 0..32 {
        match &*doc.get(r) {
            Object::Ref(next) => r = *next,
            _ => break,
        }
    }
    r
}

/// Take off every page the annotations the chosen categories remove (with `fields`, the widgets
/// flattening kept), and the actions of those that stay when links, actions and scripts go. A
/// reply that stays to one that goes (`/IRT`, ISO 32000-2 §12.5.6.2) loses its `/IRT` and `/RT`,
/// which would keep what it answered, and so an attachment's file or a link's address, in a full
/// save: it stays as an annotation of its own.
fn drop_page_annotations(doc: &mut Document, which: &[Hidden], fields: bool) -> Result<(), RedactError> {
    // Annotations: comments, attachments, links, actions, and the widgets flattening kept (hidden
    // ones, and ones with nothing to draw), which still hold their field's value and parent.
    let drop_annot = |a: &Dict| -> bool {
        let s = a.name(b"Subtype").unwrap_or(b"");
        (which.contains(&Hidden::Comments) && is_comment(s))
            || (fields && s == b"Widget")
            || (which.contains(&Hidden::Attachments) && s == b"FileAttachment")
            || (which.contains(&Hidden::LinksActionsScripts) && s == b"Link")
    };
    // The annotations to remove, on every page first, so a pop-up listed on another page than
    // its parent goes with it.
    let pages = pdfcraft_model::pages(doc);
    let removed: std::collections::HashSet<ObjRef> = pages
        .iter()
        .flat_map(|p| annots_of(doc, &p.dict))
        .filter_map(|a| a.as_ref())
        .filter(|&r| doc.get(r).as_dict().is_some_and(drop_annot))
        .collect();
    // The annotation a `/Parent` or `/IRT` names, followed through references to references.
    let named = |doc: &Document, d: &Dict, key: &[u8]| d.get(key).and_then(Object::as_ref).map(|r| last_ref(doc, r));
    // A pop-up goes with the annotation its `/Parent` names, held by reference or written in place.
    let popup_of_removed = |doc: &Document, d: &Dict| {
        crate::subtype(doc, d).as_deref() == Some(b"Popup") && named(doc, d, b"Parent").is_some_and(|x| removed.contains(&x))
    };
    // What goes: the annotations removed, and the pop-ups that go with them.
    let gone: std::collections::HashSet<ObjRef> = pages
        .iter()
        .flat_map(|p| annots_of(doc, &p.dict))
        .filter_map(|a| a.as_ref())
        .filter(|&r| removed.contains(&r) || doc.get(r).as_dict().is_some_and(|d| popup_of_removed(doc, d)))
        .collect();
    for p in pages {
        let list = annots_of(doc, &p.dict);
        let mut kept = Vec::new();
        for a in list {
            let Some(r) = a.as_ref() else {
                let mut a = a;
                match doc.resolve(&a).as_dict().cloned() {
                    Some(d) if drop_annot(&d) || popup_of_removed(doc, &d) => continue,
                    Some(mut d) if named(doc, &d, b"IRT").is_some_and(|x| gone.contains(&x)) => {
                        d.remove(b"IRT");
                        d.remove(b"RT");
                        a = Object::Dict(d);
                    }
                    _ => {}
                }
                // a direct annotation holds its own actions: removed from the entry kept in the array
                if which.contains(&Hidden::LinksActionsScripts)
                    && let Object::Dict(d) = &mut a
                {
                    if has_primary_action(d) {
                        d.remove(b"A");
                    }
                    d.remove(b"AA");
                }
                kept.push(a);
                continue;
            };
            if gone.contains(&r) {
                continue;
            }
            let d = doc.get(r).as_dict().cloned().unwrap_or_default();
            if named(doc, &d, b"IRT").is_some_and(|x| gone.contains(&x)) {
                doc.update_dict(r, |d| {
                    d.remove(b"IRT");
                    d.remove(b"RT");
                })?;
            }
            // An annotation's `/A` is an action (a Screen's as much as a widget's), but for a Movie's.
            if which.contains(&Hidden::LinksActionsScripts) && (d.contains(b"AA") || has_primary_action(&d)) {
                doc.update_dict(r, |d| {
                    if has_primary_action(d) {
                        d.remove(b"A");
                    }
                    d.remove(b"AA");
                })?;
            }
            kept.push(a);
        }
        doc.update_dict(p.obj, |d| {
            if kept.is_empty() {
                d.remove(b"Annots");
            } else {
                d.set(b"Annots".to_vec(), Object::Array(kept));
            }
        })?;
    }
    Ok(())
}

/// The refusals that come before anything changes, in the order they are checked: a malformed name
/// tree that holds attachments or scripts, and the related files (`/RF`) that removing attachments
/// can't take apart. Each returns the refusal and leaves the document as it was.
fn refuse_before_changes(doc: &Document, which: &[Hidden], root_dict: &Dict) -> Result<(), RedactError> {
    // A `/Names`, or the `/EmbeddedFiles` or `/JavaScript` tree in it, that is present but isn't a
    // dictionary (a null included) may hold the embedded files and scripts these categories remove,
    // and can't be taken apart: refused before anything changes.
    if (which.contains(&Hidden::Attachments) && names_tree_malformed(doc, root_dict, b"EmbeddedFiles"))
        || (which.contains(&Hidden::LinksActionsScripts) && names_tree_malformed(doc, root_dict, b"JavaScript"))
    {
        return Err(RedactError::Refused(
            "the catalog's /Names, or a name tree in it, isn't a dictionary, so its embedded files and scripts can't be removed safely; nothing was changed".into(),
        ));
    }
    // A malformed `/RF` (see `crate::elsewhere::rf_items`) names related files that can't be read or
    // taken apart, so, as with a malformed name tree, removing attachments is refused before anything
    // changes. So is one past the `/RF` budget, which is shared by every value. Removing the `/RF` keys
    // leaves a related file's stream in the saved file when something else still names it, so that is
    // refused too, before anything changes (see `related_files_sole_owned`).
    if which.contains(&Hidden::Attachments) {
        let related = owned_values(doc, b"RF")?;
        let mut rf_steps = 0;
        if related.iter().any(|(_, _, rf)| crate::elsewhere::rf_items(doc, rf, &mut rf_steps).is_none()) {
            return Err(RedactError::Refused(
                "a file specification's related files (/RF) are malformed or too many to read in full, so they can't be removed safely; nothing was changed".into(),
            ));
        }
        if !related_files_sole_owned(doc, &related, &mut rf_steps) {
            return Err(RedactError::Refused(
                "a related file's stream (/RF) is also named elsewhere in the file, so removing the related files would leave it in the saved file; nothing was changed".into(),
            ));
        }
    }
    Ok(())
}

/// Takes the off layers (`off`) out of the optional-content configuration in the catalog `cat`: from
/// the layer list and from every configuration that names them. A layer whose content is kept
/// (`retained`) stays listed.
fn remove_off_layers(doc: &mut Document, cat: &mut Dict, off: &[ObjRef], retained: &std::collections::HashSet<ObjRef>) -> Result<(), RedactError> {
    // The off layers leave the configuration (their content is gone already).
    if let Some(mut oc) = sub(doc, cat, b"OCProperties") {
        let keep = |o: &Object| !o.as_ref().is_some_and(|r| off.contains(&r) && !retained.contains(&r));
        if let Some(Object::Array(a)) = oc.get(b"OCGs").map(|g| (*doc.resolve(g)).clone()) {
            oc.set(b"OCGs".to_vec(), Object::Array(a.into_iter().filter(keep).collect()));
        }
        let mut cleaned = Cleaned::new();
        if let Some(d) = sub(doc, &oc, b"D") {
            oc.set(b"D".to_vec(), Object::Dict(config_without(doc, d, &keep, &mut cleaned)?));
        }
        if let Some(Object::Array(configs)) = oc.get(b"Configs").map(|c| (*doc.resolve(c)).clone()) {
            let mut kept = Vec::with_capacity(configs.len());
            for config in configs {
                kept.extend(once(doc, &config, &mut cleaned, |doc, config, cleaned| match config.as_dict() {
                    Some(c) => Ok(Some(Object::Dict(config_without(doc, c.clone(), &keep, cleaned)?))),
                    None => Ok(None),
                })?);
            }
            oc.set(b"Configs".to_vec(), Object::Array(kept));
        }
        cat.set(b"OCProperties".to_vec(), Object::Dict(oc));
    }
    Ok(())
}

/// [`remove_hidden`] with `counts` from a scan of at least the categories in `which`. With
/// `every_page`, every page's annotation list is rewritten even when no chosen category changes
/// it, as removal did before it skipped that work; tests compare the two.
pub(crate) fn remove_counted(
    doc: &mut Document,
    which: &[Hidden],
    counts: &[(Hidden, usize)],
    every_page: bool,
) -> Result<Vec<(Hidden, usize)>, RedactError> {
    let count = |h: Hidden| counts.iter().find(|c| c.0 == h).map_or(0, |c| c.1);
    let (root, root_dict) = catalog(doc).ok_or(RedactError::NothingToApply)?;
    refuse_before_changes(doc, which, &root_dict)?;
    // The template pages are read in full before anything changes, so a tree that can't be read
    // refuses the removal with the document as it was.
    let template_plan = if which.contains(&Hidden::FormFields) { template_pages_to_blank(doc, &root_dict)? } else { Vec::new() };
    let mut done = Vec::new();
    // What a full save keeps before anything is removed: an image that leaves, by whatever route
    // below, takes a shared JBIG2 dictionary with it (`unshare_unmarked`, last).
    let kept_before = crate::globals::kept(doc)?;
    let has_acroform = root_dict.contains(b"AcroForm");
    // The FormFields count includes the template pages, which are not fields: only a count above
    // them means there are fields to flatten.
    let template_pages = template_count(doc, &root_dict);
    let fields = which.contains(&Hidden::FormFields) && (count(Hidden::FormFields) > template_pages || has_acroform);
    // Pages' annotation lists change only for these; otherwise every page is left as it is.
    let annotations = every_page || fields || which.iter().any(|h| matches!(h, Hidden::Comments | Hidden::Attachments | Hidden::LinksActionsScripts));
    // Every annotation the pages list now: whatever is no longer listed at the end (flattened
    // widgets included) leaves the structure tree too.
    let listed_before = if annotations { listed_annotations(doc) } else { std::collections::HashSet::new() };
    if fields {
        // Fields without appearances get one first, so their values stay visible.
        pdfcraft_forms::redraw_fields(doc, |doc, f| f.widgets.iter().any(|w| !doc.get(w.obj).as_dict().is_some_and(|d| d.contains(b"AP"))))?;
        let n = pdfcraft_model::pages(doc).len();
        pdfcraft_edit::flatten(doc, &(0..n).collect::<Vec<_>>(), false, true)?;
        doc.update_dict(root, |d| {
            d.remove(b"AcroForm");
        })?;
    }
    // Content next (it needs the layers still in place). Flattened appearances are page content
    // by now, so hidden text or layers inside them are removed with the rest.
    let (text, layers) = (which.contains(&Hidden::HiddenText), which.contains(&Hidden::HiddenLayers));
    let retained_off_layers = if (text && (fields || count(Hidden::HiddenText) > 0)) || (layers && (fields || count(Hidden::HiddenLayers) > 0)) {
        content_pass(doc, text, layers, true)?.1
    } else {
        std::collections::HashSet::new()
    };
    // The embedded data of multimedia annotations (a movie's file, a 3D model, a rendition's clip) is
    // an attachment too. It is stripped before the annotations' actions go: a rendition that is
    // also named elsewhere (`/Names /Renditions`) is reached only through the action, so once the
    // action is removed the walk could no longer find its file.
    if which.contains(&Hidden::Attachments) {
        strip_media_data(doc)?;
    }
    if annotations {
        drop_page_annotations(doc, which, fields)?;
        // A tagged PDF's structure tree still points at the removed links, comments and flattened
        // widgets (#2447): drop those references, or the full rewrite keeps the annotations, URLs,
        // text and field values included.
        let still = listed_annotations(doc);
        let gone: std::collections::HashSet<ObjRef> = listed_before.difference(&still).copied().collect();
        crate::tags::drop_object_refs(doc, &gone)?;
    }
    // An XFA form's scripts and datasets are in its XFA packets, which a relayout runs and reads
    // again. They go with the links, actions and scripts, as Apply Redactions takes them out. This
    // comes before the catalog is read below, since that copy is written back whole.
    if which.contains(&Hidden::LinksActionsScripts) && pdfcraft_xfa::xfa_shape(doc).is_some() {
        pdfcraft_xfa::strip(doc).map_err(|e| RedactError::Refused(format!("the XFA form could not be taken apart: {e}")))?;
    }
    let off = hidden_layers(doc);
    let mut cat = doc.get(root).as_dict().cloned().unwrap_or_default();
    let mut names = sub(doc, &cat, b"Names");
    let mut templates_removed = false;
    for &h in which {
        match h {
            Hidden::Metadata => {
                doc.trailer_mut().remove(b"Info");
            }
            Hidden::Attachments => {
                if let Some(n) = names.as_mut() {
                    n.remove(b"EmbeddedFiles");
                }
            }
            Hidden::Bookmarks => {
                cat.remove(b"Outlines");
                if cat.name(b"PageMode") == Some(b"UseOutlines") {
                    cat.remove(b"PageMode");
                }
            }
            Hidden::LinksActionsScripts => {
                if cat.get(b"OpenAction").is_some_and(|a| doc.resolve(a).as_dict().is_some()) {
                    cat.remove(b"OpenAction");
                }
                strip_field_actions(doc, &mut cat)?;
                if let Some(n) = names.as_mut() {
                    n.remove(b"JavaScript");
                }
                // Bookmarks that stay keep where they go, not what they run.
                if !which.contains(&Hidden::Bookmarks) {
                    strip_outline_actions(doc, &mut cat)?;
                }
            }
            Hidden::HiddenLayers if !off.is_empty() => remove_off_layers(doc, &mut cat, &off, &retained_off_layers)?,
            Hidden::FormFields => {
                cat.remove(b"AcroForm");
                // The template pages go with the form that spawns pages from them: the ones read
                // before anything changed are blanked, and the tree is removed.
                if let Some(n) = names.as_mut()
                    && n.contains(b"Templates")
                {
                    for r in &template_plan {
                        doc.set(*r, bare_page());
                    }
                    n.remove(b"Templates");
                    templates_removed = true;
                }
            }
            Hidden::PrivateData => {
                for page in page_thumbnails(doc) {
                    doc.update_dict(page, |d| {
                        d.remove(b"Thumb");
                    })?;
                }
            }
            _ => {}
        }
        let n = if h == Hidden::FormFields && fields { count(h).max(1) } else { count(h) };
        if n > 0 {
            done.push((h, n));
        }
    }
    if let Some(n) = names {
        cat.set(b"Names".to_vec(), Object::Dict(n));
    }
    doc.set(root, Object::Dict(cat));
    // Widgets and screens that hold an action but that neither a page nor the field walk reaches
    // (#9438). The sweep follows the catalog as written above, so the open action and scripts
    // removed there no longer count, and a chain of them nested past a walk's depth can't stop it.
    if which.contains(&Hidden::LinksActionsScripts) {
        for r in unreached_actions(doc)? {
            doc.update_dict(r, |d| {
                d.remove(b"A");
            })?;
        }
    }
    // Metadata, private data, associated files and additional actions on every object that
    // still owns them (the catalog and pages included).
    let keys: Vec<&[u8]> = OWNED.iter().filter(|o| which.contains(&o.0)).map(|o| o.1).collect();
    if !keys.is_empty() {
        for (r, role) in owners(doc, &keys)?.1 {
            let mut o = (*doc.get(r)).clone();
            strip_owned(&mut o, role, &keys, 0);
            doc.set(r, o);
        }
    }
    // Images taken off their page (Delete Image, Replace Image) are still listed in its
    // resources: the full rewrite would keep them. Unlinking them is a removal of its own.
    let unlinked = crate::interp::unlink_undrawn(doc)?;
    if done.is_empty() && unlinked == 0 && !templates_removed {
        return Err(RedactError::NothingToApply);
    }
    // Images stored again without a dictionary, and the dictionaries read to know copies, are
    // decoded within an allowance of their own.
    unshare_unmarked(doc, &kept_before, &mut pdfcraft_cos::ImageBudget::new(doc))?;
    // The rewrite drops the revisions that held the removed content, so it is a different file from
    // its source: it gets a new identifier, whoever asked for the removal (the remove-hidden edit
    // and the optimizer's discard option call this function directly, not through [`sanitize`]).
    doc.require_full_save_with_new_id();
    Ok(done)
}

/// Sanitize Document: remove every category of hidden information.
pub fn sanitize(doc: &mut Document) -> Result<Vec<(Hidden, usize)>, RedactError> {
    match remove_hidden(doc, &HIDDEN) {
        // Nothing hidden is fine for Sanitize: the full rewrite still drops old revisions. The
        // rewrite is a new file either way, so it asks for a new identifier itself (when something
        // was removed, `remove_hidden` has already asked).
        Err(RedactError::NothingToApply) => {
            doc.require_full_save_with_new_id();
            Ok(Vec::new())
        }
        r => r,
    }
}
