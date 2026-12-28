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
    /// Embedded files, associated files (`/AF`) and file attachment annotations.
    Attachments,
    /// Comments and markup annotations (with their pop-ups).
    Comments,
    /// Interactive form fields (flattened: their appearance stays as page content), and the page
    /// templates a form keeps out of the page tree to add pages from.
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

/// Entries of a name tree (`/Names` leaves, `/Kids` recursion). Each indirect node is read once,
/// however many `/Kids` arrays list it, so shared or cyclic kids cost one step per node rather
/// than one per path. Every `/Kids` entry the walk does not descend into (a repeated reference or
/// a non-dictionary) costs a step as well, so a long `/Kids` array of repeats cannot outrun the
/// budget. Depth and a total step budget bound the rest.
fn name_tree_len(doc: &Document, node: &Dict) -> usize {
    let (mut seen, mut visited) = (std::collections::HashSet::new(), 0);
    name_tree_len_seen(doc, node, 0, &mut seen, &mut visited)
}

fn name_tree_len_seen(doc: &Document, node: &Dict, depth: usize, seen: &mut std::collections::HashSet<ObjRef>, visited: &mut usize) -> usize {
    *visited = visited.saturating_add(1);
    if depth > 32 || *visited > NAME_TREE_NODE_BUDGET {
        return 0;
    }
    let leaves = node.get(b"Names").and_then(|n| doc.resolve(n).as_array().map(|a| a.len() / 2)).unwrap_or(0);
    let mut n = leaves;
    let kids = node.get(b"Kids").map(|k| doc.resolve(k));
    for k in kids.as_deref().and_then(Object::as_array).map_or(&[][..], Vec::as_slice) {
        if *visited > NAME_TREE_NODE_BUDGET {
            break;
        }
        let held;
        let kid = match k {
            Object::Ref(r) if !seen.insert(*r) => None,
            Object::Ref(r) => {
                held = doc.get(*r);
                held.as_dict()
            }
            other => other.as_dict(),
        };
        match kid {
            Some(kid) => n = n.saturating_add(name_tree_len_seen(doc, kid, depth + 1, seen, visited)),
            None => *visited = visited.saturating_add(1),
        }
    }
    n
}

/// Calls `f` on each key and value of a name tree, in the tree's order, within the budget of
/// [`name_tree_len`]: each value costs a step as each node does, so kids sharing one long
/// `/Names` array can't make the walk read more values than the budget. Returns whether the walk
/// was cut short (so the tree may hold more than was read).
pub(crate) fn name_tree_values(doc: &Document, node: &Dict, f: &mut impl FnMut(&Object, &Object)) -> bool {
    let (mut seen, mut visited) = (std::collections::HashSet::new(), 0);
    name_tree_values_seen(doc, node, 0, &mut seen, &mut visited, f)
}

fn name_tree_values_seen(
    doc: &Document,
    node: &Dict,
    depth: usize,
    seen: &mut std::collections::HashSet<ObjRef>,
    visited: &mut usize,
    f: &mut impl FnMut(&Object, &Object),
) -> bool {
    *visited = visited.saturating_add(1);
    if depth > 32 || *visited > NAME_TREE_NODE_BUDGET {
        return true;
    }
    if let Some(names) = node.get(b"Names").map(|n| doc.resolve(n))
        && let Some(names) = names.as_array()
    {
        for [key, value] in names.as_chunks::<2>().0 {
            *visited = visited.saturating_add(1);
            if *visited > NAME_TREE_NODE_BUDGET {
                return true;
            }
            f(key, value);
        }
    }
    let mut cut = false;
    let kids = node.get(b"Kids").map(|k| doc.resolve(k));
    for k in kids.as_deref().and_then(Object::as_array).map_or(&[][..], Vec::as_slice) {
        if *visited > NAME_TREE_NODE_BUDGET {
            return true;
        }
        let held;
        let kid = match k {
            Object::Ref(r) if !seen.insert(*r) => None,
            Object::Ref(r) => {
                held = doc.get(*r);
                held.as_dict()
            }
            other => other.as_dict(),
        };
        match kid {
            Some(kid) => cut |= name_tree_values_seen(doc, kid, depth + 1, seen, visited, f),
            None => *visited = visited.saturating_add(1),
        }
    }
    cut
}

/// Pages a form keeps out of the page tree (ISO 32000-2 §7.7.4, §12.7.7): each page the catalog's
/// `/Names /Templates` or `/Names /Pages` tree names that the page tree doesn't hold. Nothing that
/// walks the pages reaches them, yet a full save writes them with whatever they hold (#7919).
/// Returns how many there are (a tree too large to read whole counts one more), and whether the
/// `/Pages` tree names any.
pub(crate) fn hidden_templates(doc: &Document) -> (usize, bool) {
    let hidden = hidden_pages(doc, false);
    (hidden.count, hidden.outside)
}

/// The most `/Annots` entries [`hidden_pages`] reads from the pages written in place in the trees.
/// Kids sharing one `/Names` array can repeat such a page as often as the name-tree budget allows,
/// so the entries are counted: past the budget the inventory is incomplete, and the removal checks
/// whatever the trees reached instead.
const TEMPLATE_ANNOTS_BUDGET: usize = 100_000;

/// Adds to `found` the annotations `page` holds by reference, read where they are rather than
/// copied. An `/Annots` array held by reference is read only the first time (`arrays`), however
/// many pages list it. How many entries were read.
fn annot_refs_into(
    doc: &Document,
    page: &Dict,
    arrays: &mut std::collections::HashSet<ObjRef>,
    found: &mut std::collections::HashSet<ObjRef>,
) -> usize {
    let held;
    let list = match page.get(b"Annots") {
        Some(Object::Ref(r)) if !arrays.insert(*r) => return 0,
        Some(Object::Array(list)) => list.as_slice(),
        Some(annots) => {
            held = doc.resolve(annots);
            held.as_array().map_or(&[][..], Vec::as_slice)
        }
        None => return 0,
    };
    #[cfg(test)]
    crate::ANNOT_ENTRIES_READ.with(|n| n.set(n.get() + list.len()));
    found.extend(list.iter().filter_map(Object::as_ref));
    list.len()
}

/// What [`hidden_templates`] finds, with the pages held by reference.
#[derive(Default)]
struct HiddenPages {
    count: usize,
    outside: bool,
    refs: std::collections::HashSet<ObjRef>,
    /// The annotations held by reference of the pages written in place in a tree, which `refs`
    /// can't name: they go with their page.
    annots: std::collections::HashSet<ObjRef>,
    /// A tree was too large to read whole, or its pages' annotations were: `refs` may miss pages
    /// past where it stopped, and `annots` their annotations.
    incomplete: bool,
}

/// [`hidden_templates`]' walk; `with_annots` also gathers the annotations of the pages written in
/// place, which only the removal needs.
fn hidden_pages(doc: &Document, with_annots: bool) -> HiddenPages {
    let mut refs = std::collections::HashSet::new();
    let (mut annots, mut arrays, mut annots_read) = (std::collections::HashSet::new(), std::collections::HashSet::new(), 0usize);
    let Some(names) = catalog(doc).and_then(|(_, cat)| sub(doc, &cat, b"Names")) else {
        return HiddenPages::default();
    };
    let tree: std::collections::HashSet<ObjRef> = pdfcraft_model::pages(doc).into_iter().map(|p| p.obj).collect();
    // A value written in place is read where it is, not copied.
    let mut hidden = |v: &Object| match v {
        Object::Ref(r) if tree.contains(r) => false,
        Object::Ref(r) => {
            doc.get(*r).as_dict().is_some() && {
                refs.insert(*r);
                true
            }
        }
        other => other.as_dict().is_some_and(|page| {
            if with_annots && annots_read <= TEMPLATE_ANNOTS_BUDGET {
                annots_read = annots_read.saturating_add(annot_refs_into(doc, page, &mut arrays, &mut annots));
            }
            true
        }),
    };
    let mut incomplete = false;
    let mut count_in = |key: &[u8]| {
        sub(doc, &names, key).map_or(0, |t| {
            let mut n = 0usize;
            let cut = name_tree_values(doc, &t, &mut |_, v| n += usize::from(hidden(v)));
            incomplete |= cut;
            n + usize::from(cut)
        })
    };
    let templates = count_in(b"Templates");
    let outside = count_in(b"Pages");
    let incomplete = incomplete || annots_read > TEMPLATE_ANNOTS_BUDGET;
    HiddenPages { count: templates + outside, outside: outside > 0, refs, annots, incomplete }
}

/// Every object `roots` reach by reference, through dictionaries, arrays and stream dictionaries
/// (not stream data), as a full save follows them. Each object is read once, so the walk is
/// bounded by the number of objects in the file.
fn reachable_from<'a>(doc: &Document, roots: impl IntoIterator<Item = &'a Object>) -> std::collections::HashSet<u32> {
    let mut seen = std::collections::HashSet::new();
    let mut todo: Vec<ObjRef> = Vec::new();
    let refs_in = |o: &Object, todo: &mut Vec<ObjRef>| {
        let mut inside = vec![o];
        while let Some(o) = inside.pop() {
            match o {
                Object::Ref(r) => todo.push(*r),
                Object::Array(items) => inside.extend(items.iter()),
                Object::Dict(d) => inside.extend(d.iter().map(|(_, v)| v)),
                Object::Stream(s) => inside.extend(s.dict.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
    };
    for root in roots {
        refs_in(root, &mut todo);
    }
    while let Some(r) = todo.pop() {
        if seen.insert(r.num) {
            refs_in(&doc.get(ObjRef::new(r.num, doc.generation(r.num))), &mut todo);
        }
    }
    seen
}

/// What a part of a page is to [`drawn_from`], which says which of its entries to follow.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum PagePart {
    /// A node of a name tree whose values are pages.
    NameTree,
    /// A page or a node of the page tree.
    Node,
    /// A page's `/Annots` array.
    Annots,
    /// One annotation of a page.
    Annot,
    /// Something a page draws, or a part of it.
    Drawn(Drawn),
    /// A resource dictionary, whose entries are the maps of [`RESOURCE_MAPS`].
    Resources,
    /// An annotation's `/AP`, whose entries are each an appearance or a map of them by state.
    Appearance,
    /// A map whose keys are names the file chose (a font's, an appearance state's): every entry is
    /// drawn, whatever its name. One that holds a stream or an array instead is that thing, drawn.
    Named(Drawn),
}

/// How [`drawn_from`] came to something a page draws.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Drawn {
    /// As a content stream, an annotation's appearance, a Type 3 glyph or a mask.
    Content,
    /// As an entry of its `/XObject` resources.
    XObject,
    /// As an entry of its `/Pattern` resources.
    Pattern,
    /// As an entry of its `/Shading` resources.
    Shading,
    /// As an entry of its other resources, none of which is a stream: a font, a graphics state, a
    /// colour space or a property list.
    Resource,
    /// As a part of one of these, or a page's `/Group`.
    Part,
}

impl Drawn {
    /// What an entry of `map`, one of [`RESOURCE_MAPS`], is.
    fn entry_of(map: &[u8]) -> Self {
        match map {
            b"XObject" => Self::XObject,
            b"Pattern" => Self::Pattern,
            b"Shading" => Self::Shading,
            _ => Self::Resource,
        }
    }

    /// Whether a stream with dictionary `d` can be this: an entry of the resources has to be the
    /// kind its map holds. A form may leave out its `/Subtype`.
    fn fits(self, d: &Dict) -> bool {
        match self {
            Self::Content | Self::Part => true,
            Self::XObject => match d.name(b"Subtype") {
                Some(kind) => matches!(kind, b"Form" | b"Image" | b"PS"),
                None => d.contains(b"BBox") && !d.contains(b"PatternType"),
            },
            Self::Pattern => d.contains(b"PatternType"),
            Self::Shading => d.contains(b"ShadingType"),
            Self::Resource => false,
        }
    }
}

/// Keys [`drawn_from`] never follows in what a page draws: they name a page, an annotation or
/// a destination rather than something drawn.
const NOT_DRAWN: [&[u8]; 8] = [b"Annots", b"Kids", b"Parent", b"P", b"Pg", b"Dest", b"A", b"AA"];

/// The entries of a resource dictionary that map names the file chose to resources (ISO 32000-2
/// §7.8.3, Table 34).
const RESOURCE_MAPS: [&[u8]; 7] = [b"ExtGState", b"ColorSpace", b"Pattern", b"Shading", b"XObject", b"Font", b"Properties"];

/// Whether a dictionary is a page, an annotation or a form field, by its type or by an entry only
/// those have: nothing a page draws is one, whatever names it. An artifact's property list may
/// describe it in `/Contents`, as text.
fn is_page_or_annotation(doc: &Document, d: &Dict) -> bool {
    matches!(d.name(b"Type"), Some(b"Page" | b"Pages" | b"Template" | b"Annot"))
        || [&b"Annots"[..], b"MediaBox", b"Rect", b"FT", b"Kids"].into_iter().any(|key| d.contains(key))
        || d.get(b"Contents").is_some_and(|c| matches!(&*doc.resolve(c), Object::Array(_) | Object::Stream(_)))
}

/// Whether `value` can be an entry of a map of resources, glyphs, colorants or appearances: a
/// dictionary, a stream or a colour space (a name, or an array that starts with one). An entry
/// that names a missing object is one too.
fn is_map_entry(doc: &Document, value: &Object) -> bool {
    match &*doc.resolve(value) {
        Object::Dict(_) | Object::Stream(_) | Object::Name(_) | Object::Null => true,
        Object::Array(items) => items.first().is_some_and(|first| matches!(&*doc.resolve(first), Object::Name(_))),
        _ => false,
    }
}

/// Whether a stream with dictionary `d` draws, by itself: a form, an image, a pattern or a shading.
/// A font file, a profile, a function or metadata doesn't.
fn paints(d: &Dict) -> bool {
    [Drawn::XObject, Drawn::Pattern, Drawn::Shading].into_iter().any(|kind| kind.fits(d))
}

/// What [`drawn_from`] finds.
#[derive(Default)]
struct DrawnObjects {
    /// Every object the pages show.
    shown: std::collections::HashSet<u32>,
    /// What holds the pages' own text and pictures: the pages, their annotations, and each stream
    /// they reach that draws (a content stream, an appearance, a glyph, a mask, a form, an image, a
    /// pattern or a shading), however it is reached, or that is listed as a resource it can't be.
    content: std::collections::HashSet<u32>,
}

/// The objects the pages under `roots` show: the tree's nodes and pages, their `/Annots` arrays
/// and annotations, and what the pages draw (their `/Resources`, `/Contents` and `/Group`, and
/// their annotations' `/AP`), with what that reaches in turn. The pages numbered `skip` are left
/// out. A page's other references, such as a link's destination or an annotation's `/P`, aren't
/// followed: what they name isn't shown, only pointed at (#7919). A name the file chose for a
/// resource, a glyph, a colorant or an appearance state isn't such a reference, even when it is
/// spelled `/A` or `/P`. An entry of the resources counts as shown whether or not the content uses
/// it, unless it can't be a resource at all: a page, an annotation or a field
/// ([`is_page_or_annotation`]), or a stream of another kind than its map holds ([`Drawn::fits`]),
/// such as a form listed as a font or a page's content stream. Each object is read once for each
/// part it plays, so the walk is bounded by the number of objects in the file.
fn drawn_from<'a>(doc: &Document, roots: impl IntoIterator<Item = (&'a Object, PagePart)>, skip: impl IntoIterator<Item = u32>) -> DrawnObjects {
    let mut todo: Vec<(ObjRef, PagePart)> = Vec::new();
    // Queues what `o` names, and returns whether all of it that is written in place is what `part`
    // says.
    let parts_in = |o: &Object, part: PagePart, todo: &mut Vec<(ObjRef, PagePart)>| {
        let mut fits = true;
        let mut inside = vec![(o, part)];
        while let Some((o, part)) = inside.pop() {
            let (dict, part) = match o {
                Object::Ref(r) => {
                    todo.push((*r, part));
                    continue;
                }
                Object::Array(items) => {
                    let part = match part {
                        PagePart::Annots => PagePart::Annot,
                        PagePart::Drawn(Drawn::Content) => part,
                        PagePart::Resources | PagePart::Appearance | PagePart::Named(_) | PagePart::Drawn(_) => PagePart::Drawn(Drawn::Part),
                        PagePart::NameTree | PagePart::Node | PagePart::Annot => part,
                    };
                    inside.extend(items.iter().map(|item| (item, part)));
                    continue;
                }
                Object::Dict(d) => {
                    if matches!(part, PagePart::Resources | PagePart::Appearance | PagePart::Drawn(_)) && is_page_or_annotation(doc, d) {
                        fits = false;
                        continue;
                    }
                    (d, part)
                }
                // A stream is never one of the maps: its entries are its own.
                Object::Stream(s) => {
                    let drawn = match part {
                        PagePart::Drawn(drawn) | PagePart::Named(drawn @ (Drawn::Content | Drawn::Part)) => Some(drawn),
                        // A resource dictionary or one of its maps is a dictionary.
                        PagePart::Resources | PagePart::Appearance | PagePart::Named(_) => Some(Drawn::Resource),
                        _ => None,
                    };
                    if drawn.is_some_and(|drawn| !drawn.fits(&s.dict)) {
                        fits = false;
                        continue;
                    }
                    (&s.dict, drawn.map_or(part, PagePart::Drawn))
                }
                _ => continue,
            };
            for (key, value) in dict.iter() {
                let key = key.as_slice();
                let next = match part {
                    PagePart::NameTree => match key {
                        b"Kids" => Some(PagePart::NameTree),
                        b"Names" => Some(PagePart::Node),
                        _ => None,
                    },
                    PagePart::Node => match key {
                        b"Kids" => Some(PagePart::Node),
                        b"Annots" => Some(PagePart::Annots),
                        b"Resources" => Some(PagePart::Resources),
                        b"Contents" => Some(PagePart::Drawn(Drawn::Content)),
                        b"Group" => Some(PagePart::Drawn(Drawn::Part)),
                        _ => None,
                    },
                    PagePart::Annots | PagePart::Annot => (key == b"AP").then_some(PagePart::Appearance),
                    PagePart::Named(drawn) => {
                        let entry = is_map_entry(doc, value);
                        fits &= entry;
                        entry.then_some(PagePart::Drawn(drawn))
                    }
                    PagePart::Drawn(_) | PagePart::Resources | PagePart::Appearance if NOT_DRAWN.contains(&key) => None,
                    PagePart::Resources if RESOURCE_MAPS.contains(&key) => Some(PagePart::Named(Drawn::entry_of(key))),
                    PagePart::Appearance => Some(PagePart::Named(Drawn::Content)),
                    PagePart::Drawn(_) | PagePart::Resources => Some(match key {
                        b"Resources" => PagePart::Resources,
                        // A Type 3 font's glyphs by name, and a DeviceN space's colorants by name.
                        b"CharProcs" => PagePart::Named(Drawn::Content),
                        b"Colorants" => PagePart::Named(Drawn::Part),
                        // An image's masks, and a graphics state's soft mask with its form.
                        b"SMask" | b"Mask" | b"G" => PagePart::Drawn(Drawn::Content),
                        _ => PagePart::Drawn(Drawn::Part),
                    }),
                };
                if let Some(next) = next {
                    inside.push((value, next));
                }
            }
        }
        fits
    };
    for (root, part) in roots {
        parts_in(root, part, &mut todo);
    }
    let mut seen: std::collections::HashSet<(u32, PagePart)> = skip.into_iter().map(|num| (num, PagePart::Node)).collect();
    let mut found = DrawnObjects::default();
    while let Some((r, part)) = todo.pop() {
        if !seen.insert((r.num, part)) {
            continue;
        }
        let object = doc.get(ObjRef::new(r.num, doc.generation(r.num)));
        let fits = parts_in(&object, part, &mut todo);
        if fits {
            found.shown.insert(r.num);
        }
        let content = match (&*object, part) {
            (_, PagePart::Annots | PagePart::Annot) | (Object::Dict(_), PagePart::Node) => true,
            (Object::Stream(s), _) => !fits || matches!(part, PagePart::Drawn(Drawn::Content) | PagePart::Named(Drawn::Content)) || paints(&s.dict),
            _ => false,
        };
        if content {
            found.content.insert(r.num);
        }
    }
    found
}

/// Drop what still names the hidden template pages `hidden` found (and their annotations) once
/// their trees are gone (#7919): the structure tree's object references to their annotations,
/// named destinations that open them, and a bookmark's, link's or the document's destination or
/// GoTo action that goes to them. Then refuse if a full save would still write one of them, naming
/// the object that keeps it (a structure element's `/Pg`, say): the template and what it holds
/// would stay in the file. It also refuses if any object of `went_with` (what [`remove_counted`]
/// found the trees held, before they went) is still in the file and not shown by the visible pages
/// ([`drawn_from`]), whatever holds it, a visible page's link included. When a tree was too large
/// to read whole, the pages it held past the cut are unknown: every page still reachable outside
/// the page tree ([`stray_pages`]) is cleaned as one too.
fn drop_template_references(doc: &mut Document, hidden: &HiddenPages, went_with: &std::collections::HashSet<u32>) -> Result<(), RedactError> {
    let mut pages = hidden.refs.clone();
    if hidden.incomplete {
        pages.extend(stray_pages(doc)?);
    }
    let pages = &pages;
    let mut doomed = pages.clone();
    doomed.extend(hidden.annots.iter().copied());
    // Each page is read once, and an `/Annots` array the pages share once in all.
    let mut arrays = std::collections::HashSet::new();
    for p in pages {
        if let Some(page) = doc.get(*p).as_dict() {
            annot_refs_into(doc, page, &mut arrays, &mut doomed);
        }
    }
    if doomed.is_empty() && went_with.is_empty() {
        return Ok(());
    }
    crate::tags::drop_object_refs(doc, &doomed)?;
    let nums: std::collections::HashSet<u32> = pages.iter().map(|r| r.num).collect();
    if !nums.is_empty() {
        let gone = drop_named_destinations_to(doc, &nums)?;
        let reachable = pdfcraft_cos::reachable_objects(doc)?;
        let mut order: Vec<u32> = reachable.into_iter().collect();
        order.sort_unstable();
        for &num in &order {
            let r = ObjRef::new(num, doc.generation(num));
            // A dictionary written in place (a link in a page's `/Annots`, say) is cleaned where it is.
            let mut object = match &*doc.get(r) {
                o @ (Object::Dict(_) | Object::Array(_)) => o.clone(),
                _ => continue,
            };
            if drop_destinations_in(doc, &mut object, &nums, &gone, 0)? {
                doc.set_existing(r, object)?;
            }
        }
    }
    let reachable = pdfcraft_cos::reachable_objects(doc)?;
    let mut kept: std::collections::HashSet<u32> = doomed.iter().map(|r| r.num).filter(|n| reachable.contains(n)).collect();
    if went_with.iter().any(|n| reachable.contains(n)) {
        // What the visible pages show (a font a template shares with one, say) stays; what they
        // only point at (a link's destination, say) doesn't count as shown.
        let cat = catalog(doc).map(|(_, cat)| cat).unwrap_or_default();
        let shown = drawn_from(doc, cat.get(b"Pages").map(|pages| (pages, PagePart::Node)), []).shown;
        kept.extend(went_with.iter().filter(|n| reachable.contains(n) && !shown.contains(n)));
    }
    if kept.is_empty() {
        return Ok(());
    }
    let mut order: Vec<u32> = reachable.into_iter().filter(|n| !kept.contains(n)).collect();
    order.sort_unstable();
    let held = order.into_iter().find_map(|by| names_any(&doc.get(ObjRef::new(by, doc.generation(by))), &kept, 0).map(|t| (t, Some(by))));
    let (template, by) = held.unwrap_or_else(|| {
        let first_page = kept.iter().copied().filter(|n| nums.contains(n)).min();
        (first_page.or_else(|| kept.iter().copied().min()).unwrap_or_default(), None)
    });
    Err(RedactError::TemplateKept { template, by })
}

/// Pages outside the page tree that a full save would still write: each reachable dictionary not
/// in the tree whose `/Type` is `/Page` or `/Template`, or that has a `/MediaBox` and `/Contents`.
fn stray_pages(doc: &Document) -> Result<Vec<ObjRef>, RedactError> {
    let tree: std::collections::HashSet<ObjRef> = pdfcraft_model::pages(doc).into_iter().map(|p| p.obj).collect();
    let mut found = Vec::new();
    for num in pdfcraft_cos::reachable_objects(doc)? {
        let r = ObjRef::new(num, doc.generation(num));
        let held = doc.get(r);
        let Some(d) = held.as_dict() else { continue };
        let page_like = matches!(d.name(b"Type"), Some(b"Page" | b"Template")) || d.get(b"MediaBox").is_some() && d.get(b"Contents").is_some();
        if page_like && !tree.contains(&r) {
            found.push(r);
        }
    }
    Ok(found)
}

/// The named destinations [`drop_named_destinations_to`] removed, by how a reference spells them.
/// A string is looked up in the catalog's `/Names /Dests` tree and a name in its legacy `/Dests`
/// (ISO 32000-2 §12.3.2.4), and in the other when the first doesn't define it, as readers do: a
/// spelling the first of its two still defines isn't gone.
#[derive(Default)]
struct GoneNames {
    strings: std::collections::HashSet<Vec<u8>>,
    names: std::collections::HashSet<Vec<u8>>,
}

/// Removes, from `object` and the dictionaries and arrays it holds in place, each `/Dest`,
/// `/OpenAction` or GoTo `/A` that goes to one of the pages numbered `pages`, itself or by one of
/// the names in `gone`. Whether anything changed. Nesting past the parser's own limit is an error.
fn drop_destinations_in(
    doc: &Document,
    object: &mut Object,
    pages: &std::collections::HashSet<u32>,
    gone: &GoneNames,
    depth: usize,
) -> Result<bool, RedactError> {
    if depth > 256 {
        return Err(RedactError::TooDeep);
    }
    let mut changed = false;
    match object {
        Object::Array(items) => {
            for item in items {
                changed |= drop_destinations_in(doc, item, pages, gone, depth + 1)?;
            }
        }
        Object::Dict(d) => {
            let goes_there = |dest: &Object| match &*doc.resolve(dest) {
                Object::String(s) => gone.strings.contains(&s.bytes),
                Object::Name(n) => gone.names.contains(n),
                dest => goes_to(doc, dest, pages),
            };
            for key in [&b"Dest"[..], b"A", b"OpenAction"] {
                let Some(value) = d.get(key).map(|v| doc.resolve(v)) else { continue };
                let goes = match value.as_dict() {
                    Some(action) => action.name(b"S") == Some(b"GoTo") && action.get(b"D").is_some_and(goes_there),
                    None => key != b"A" && goes_there(&value),
                };
                if goes {
                    d.remove(key);
                    changed = true;
                }
            }
            let keys: Vec<Vec<u8>> = d.iter().map(|(k, _)| k.clone()).collect();
            for key in keys {
                if let Some(value) = d.get_mut(&key)
                    && matches!(value, Object::Dict(_) | Object::Array(_))
                {
                    changed |= drop_destinations_in(doc, value, pages, gone, depth + 1)?;
                }
            }
        }
        _ => {}
    }
    Ok(changed)
}

/// Whether destination `dest` (an array, a dictionary whose `/D` is one, or held by reference)
/// opens one of the pages numbered `pages`.
fn goes_to(doc: &Document, dest: &Object, pages: &std::collections::HashSet<u32>) -> bool {
    let dest = doc.resolve(dest);
    let array = match dest.as_dict() {
        Some(d) => d.get(b"D").map(|d| doc.resolve(d)),
        None => Some(dest),
    };
    array.and_then(|a| a.as_array().and_then(|a| a.first()).and_then(Object::as_ref)).is_some_and(|r| pages.contains(&r.num))
}

/// Remove the named destinations that open one of the pages numbered `pages`: entries of the
/// catalog's legacy `/Dests` dictionary, and of its `/Names /Dests` tree, which becomes one leaf
/// with the rest in the tree's order. A tree too large to read whole is left as it is: the check
/// after the cleanup refuses if it still reaches a template. Returns the names that went, for what
/// refers to them by name.
fn drop_named_destinations_to(doc: &mut Document, pages: &std::collections::HashSet<u32>) -> Result<GoneNames, RedactError> {
    let Some((root, mut cat)) = catalog(doc) else { return Ok(GoneNames::default()) };
    let mut cat_changed = false;
    let mut legacy_gone = Vec::new();
    let (mut tree_gone, mut tree_kept, mut tree_cut) = (Vec::new(), std::collections::HashSet::new(), false);
    match cat.get(b"Dests").cloned() {
        Some(Object::Ref(r)) => {
            if let Some(mut d) = doc.get(r).as_dict().cloned() {
                legacy_gone = drop_entries_to(doc, &mut d, pages);
                if !legacy_gone.is_empty() {
                    doc.set_existing(r, Object::Dict(d))?;
                }
            }
        }
        Some(Object::Dict(mut d)) => {
            legacy_gone = drop_entries_to(doc, &mut d, pages);
            if !legacy_gone.is_empty() {
                cat.set(b"Dests".to_vec(), Object::Dict(d));
                cat_changed = true;
            }
        }
        _ => {}
    }
    let names_ref = cat.get(b"Names").and_then(Object::as_ref);
    if let Some(mut names) = sub(doc, &cat, b"Names")
        && let Some(tree) = sub(doc, &names, b"Dests")
    {
        let mut kept = Vec::new();
        tree_cut = name_tree_values(doc, &tree, &mut |k, v| {
            let name = doc.resolve(k).as_string().map(|s| s.bytes.clone()).unwrap_or_default();
            if goes_to(doc, v, pages) {
                tree_gone.push(name);
            } else {
                tree_kept.insert(name);
                kept.extend([k.clone(), v.clone()]);
            }
        });
        if tree_cut {
            tree_gone.clear();
        }
        if !tree_gone.is_empty() {
            names.set(b"Dests".to_vec(), Object::Dict([(b"Names".to_vec(), Object::Array(kept))].into_iter().collect()));
            match names_ref {
                Some(r) => doc.set_existing(r, Object::Dict(names))?,
                None => {
                    cat.set(b"Names".to_vec(), Object::Dict(names));
                    cat_changed = true;
                }
            }
        }
    }
    let legacy_kept = sub(doc, &cat, b"Dests").unwrap_or_default();
    if cat_changed {
        doc.set_existing(root, Object::Dict(cat))?;
    }
    let in_either = || tree_gone.iter().chain(&legacy_gone).cloned();
    Ok(GoneNames {
        // A tree cut short may still define any of them.
        strings: in_either().filter(|name| !tree_cut && !tree_kept.contains(name)).collect(),
        names: in_either().filter(|name| !legacy_kept.contains(name)).collect(),
    })
}

/// Remove the entries of a legacy `/Dests` dictionary that open one of `pages`: the names that went.
fn drop_entries_to(doc: &Document, dests: &mut Dict, pages: &std::collections::HashSet<u32>) -> Vec<Vec<u8>> {
    let gone: Vec<Vec<u8>> = dests.iter().filter(|(_, v)| goes_to(doc, v, pages)).map(|(k, _)| k.to_vec()).collect();
    for k in &gone {
        dests.remove(k);
    }
    gone
}

/// The first of `nums` that `o` refers to itself or through what it holds in place.
fn names_any(o: &Object, nums: &std::collections::HashSet<u32>, depth: usize) -> Option<u32> {
    if depth > MAX_DIRECT_DEPTH {
        return None;
    }
    match o {
        Object::Ref(r) => nums.contains(&r.num).then_some(r.num),
        Object::Array(items) => items.iter().find_map(|item| names_any(item, nums, depth + 1)),
        Object::Dict(d) => d.iter().find_map(|(_, v)| names_any(v, nums, depth + 1)),
        Object::Stream(s) => s.dict.iter().find_map(|(_, v)| names_any(v, nums, depth + 1)),
        _ => None,
    }
}

/// The `/Names` tree at `key` (`/Pages` or `/Templates`) with only the entries that name a page the
/// page tree holds, as one leaf in the tree's order: what the tree becomes once the pages it names
/// off the page tree are removed. `None` when no such entry is left, or when the tree is too large
/// to read whole (it is then removed as a whole, rather than kept with hidden pages beyond what was
/// read).
fn visible_named_pages(doc: &Document, names: &Dict, key: &[u8]) -> Option<Dict> {
    let tree = sub(doc, names, key)?;
    let pages: std::collections::HashSet<ObjRef> = pdfcraft_model::pages(doc).into_iter().map(|p| p.obj).collect();
    let mut kept = Vec::new();
    let cut = name_tree_values(doc, &tree, &mut |k, v| {
        if v.as_ref().is_some_and(|r| pages.contains(&r)) {
            kept.extend([k.clone(), v.clone()]);
        }
    });
    if cut || kept.is_empty() {
        return None;
    }
    Some([(b"Names".to_vec(), Object::Array(kept))].into_iter().collect())
}

/// Takes the hidden pages' entries out of the `/Names` dictionary `names`: `/Templates`, and with
/// `pages_outside` `/Pages`, each become [`visible_named_pages`], or go when that leaves nothing.
fn drop_hidden_names(doc: &Document, names: &mut Dict, pages_outside: bool) {
    for key in [&b"Templates"[..], b"Pages"] {
        if key == b"Pages" && !pages_outside {
            continue;
        }
        match visible_named_pages(doc, names, key) {
            Some(kept) => {
                names.set(key.to_vec(), Object::Dict(kept));
            }
            None => {
                names.remove(key);
            }
        }
    }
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
const OWNED: [(Hidden, &[u8]); 6] = [
    (Hidden::Metadata, b"Metadata"),
    (Hidden::PrivateData, b"PieceInfo"),
    (Hidden::PrivateData, b"OPI"),
    (Hidden::PrivateData, b"Alternates"),
    (Hidden::Attachments, b"AF"),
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
fn page_thumbnails(doc: &Document) -> Vec<ObjRef> {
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
    let names_read = std::cell::OnceCell::<Dict>::new();
    let names = || names_read.get_or_init(|| sub(doc, &cat, b"Names").unwrap_or_default());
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
                    sub(doc, names(), b"EmbeddedFiles").map_or(0, |t| name_tree_len(doc, &t))
                        + count_sub(b"FileAttachment")
                        + owned(Hidden::Attachments)
                }
                Hidden::Comments => annots().iter().filter(|a| is_comment(a.name(b"Subtype").unwrap_or(b""))).count(),
                Hidden::FormFields => {
                    let n = pdfcraft_forms::fields(doc).len();
                    let form = if n > 0 {
                        n
                    } else if cat.contains(b"AcroForm") {
                        1
                    } else {
                        0
                    };
                    form + hidden_templates(doc).0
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
                        + sub(doc, names(), b"JavaScript").map_or(0, |t| name_tree_len(doc, &t))
                        + outline_action_count(doc, &cat)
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
    let (root, _) = catalog(doc).ok_or(RedactError::NothingToApply)?;
    let mut done = Vec::new();
    // What a full save keeps before anything is removed: an image that leaves, by whatever route
    // below, takes a shared JBIG2 dictionary with it (`unshare_unmarked`, last).
    let kept_before = crate::globals::kept(doc)?;
    let has_acroform = doc.get(root).as_dict().is_some_and(|d| d.contains(b"AcroForm"));
    let fields = which.contains(&Hidden::FormFields) && (count(Hidden::FormFields) > 0 || has_acroform);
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
    if annotations {
        drop_page_annotations(doc, which, fields)?;
        // A tagged PDF's structure tree still points at the removed links, comments and flattened
        // widgets (#2447): drop those references, or the full rewrite keeps the annotations, URLs,
        // text and field values included.
        let still = listed_annotations(doc);
        let gone: std::collections::HashSet<ObjRef> = listed_before.difference(&still).copied().collect();
        crate::tags::drop_object_refs(doc, &gone)?;
    }
    let off = hidden_layers(doc);
    let hidden = if which.contains(&Hidden::FormFields) { hidden_pages(doc, true) } else { HiddenPages::default() };
    let pages_outside = hidden.outside;
    let mut cat = doc.get(root).as_dict().cloned().unwrap_or_default();
    let mut names = sub(doc, &cat, b"Names");
    // What the hidden pages hold is read now, before their trees go, so the check after the cleanup
    // can find any of it left: the text and pictures they draw, and when a tree was cut short, which
    // may leave pages of any shape past the cut, everything the trees reach.
    let mut went_with = std::collections::HashSet::new();
    if let Some(n) = names.as_ref().filter(|_| hidden.count > 0) {
        let trees = || [n.get(b"Templates"), n.get(b"Pages")].into_iter().flatten();
        let visible = pdfcraft_model::pages(doc).into_iter().map(|p| p.obj.num);
        went_with = drawn_from(doc, trees().map(|tree| (tree, PagePart::NameTree)), visible).content;
        if hidden.incomplete {
            went_with.extend(reachable_from(doc, trees()));
        }
    }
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
            Hidden::HiddenLayers if !off.is_empty() => {
                // The off layers leave the configuration (their content is gone already).
                if let Some(mut oc) = sub(doc, &cat, b"OCProperties") {
                    let keep = |o: &Object| !o.as_ref().is_some_and(|r| off.contains(&r) && !retained_off_layers.contains(&r));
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
            }
            Hidden::FormFields => {
                cat.remove(b"AcroForm");
                // Page templates go with the form: nothing above flattened or cleaned them, and
                // their fields' values (a Password field's included) stay on them (#7919). The
                // trees lose only the names of hidden pages: visible ones keep theirs.
                if let Some(n) = names.as_mut() {
                    drop_hidden_names(doc, n, pages_outside);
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
    // The template pages are off the form's trees now, and what the chosen categories take has
    // gone, with any reference it held to a template: nothing that stays may keep one.
    drop_template_references(doc, &hidden, &went_with)?;
    if done.is_empty() && unlinked == 0 {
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
