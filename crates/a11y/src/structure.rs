//! The structure tree (tags) as the checker needs it, and the rules that read it: alternate
//! text, tables, lists and headings (ISO 32000-2 §14.7–14.8).
//!
//! The tree is never built as a whole. [`walk`] reads it depth first with an explicit stack and
//! tells a [`Visitor`] about each element as it opens and as it closes. What the rules keep is
//! bounded by the elements still open, plus, for a table, the row spans that reach into later
//! rows. Findings are kept in document order, up to the report's limit.
//!
//! Every sentence a rule here can say is listed in [`crate::WORDINGS`], so interfaces can say it in
//! their own language; a test in this crate keeps that list complete.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use pdfcraft_model::Page;

use crate::structure_table::Table;
pub(crate) use crate::structure_types::{Kind, is_standard, is_standard_1_7, kind_of};
use crate::{Finding, MAX_FINDINGS, Rule};
use crate::{alt, content};

/// Why a table's rows are irregular; `{min}` and `{max}` are the narrowest and widest row.
const IRREGULAR: &str = "rows have between {min} and {max} columns";

/// What is wrong with a first heading that is not an H1, and with a heading that skips a level
/// below the one before it. PDF/UA tells the two apart, so they are named.
pub(crate) const FIRST_HEADING: &str = "the first heading is an H{n}; headings should not skip levels";
pub(crate) const SKIPPED_HEADING: &str = "H{n} follows an H{d}; headings should not skip levels";

/// Structure nested deeper than this is not read (a guard against absurd trees).
const MAX_DEPTH: usize = 256;

/// Classes of one element read at most.
const MAX_CLASSES: usize = 16;

/// Attribute dictionaries read from one array at most.
const MAX_ATTR_DICTS: usize = 64;

/// Role map entries followed at most to find a standard type, outside [`walk_with`].
pub(crate) const MAX_ROLE_STEPS: usize = 256;

/// A span (ColSpan or RowSpan) counts as at most this many columns or rows.
const MAX_SPAN: usize = 10_000;

/// The rules this module evaluates.
const RULES: [Rule; 13] = [
    Rule::FiguresAltText,
    Rule::NestedAltText,
    Rule::AltTextAssociated,
    Rule::AltTextHidesAnnotation,
    Rule::OtherElementsAltText,
    Rule::TableRows,
    Rule::TableCells,
    Rule::TableHeaders,
    Rule::TableRegularity,
    Rule::TableSummary,
    Rule::ListItems,
    Rule::LblLBody,
    Rule::HeadingNesting,
];

/// An element while it is open. What only becomes known later (its content, what lies below it)
/// is filled in as the walk goes on.
#[derive(Debug)]
pub(crate) struct Frame {
    /// Indirect object holding this tag, if it is not an inline dictionary.
    pub(crate) object: Option<ObjRef>,
    /// The type as written (/S), before the role map.
    pub(crate) raw: Vec<u8>,
    /// The standard type after the role map, or the type as written when it maps to nothing.
    pub(crate) ty: Arc<Vec<u8>>,
    pub(crate) kind: Kind,
    /// Its position in document order: the number it has in the tree read in full.
    pub(crate) index: usize,
    /// Its page: its own /Pg, else its parent's.
    pub(crate) page: Option<usize>,
    /// Has /Alt or /ActualText.
    pub(crate) alt: bool,
    /// Has /Alt itself.
    pub(crate) alt_entry: bool,
    /// An element above it has alternate text.
    alt_above: bool,
    /// Has /E, the expansion of an abbreviation.
    pub(crate) expansion: bool,
    /// Has /Lang, a language tag ([`crate::content::is_language_tag`]).
    pub(crate) lang: bool,
    /// Has a /Lang that isn't a language tag.
    pub(crate) bad_lang: bool,
    /// Has a /Summary attribute.
    summary: bool,
    /// A table cell with a /Scope attribute, and one with a /Headers attribute.
    pub(crate) scope: bool,
    pub(crate) headers: bool,
    /// A Note's /ID, when it has one (read for notes only).
    pub(crate) id: Option<Vec<u8>>,
    /// ColSpan and RowSpan, each read as 1 to `MAX_SPAN`.
    col_span: usize,
    row_span: usize,
    /// Marked content, or an object reference, directly under it.
    pub(crate) content: bool,
    /// Marked content (an MCID or an MCR) directly under it: page content, which an object
    /// reference alone isn't.
    pub(crate) marked: bool,
    /// Marked content of another stream (an MCR with /Stm) directly under it: not read.
    pub(crate) foreign: bool,
    /// An annotation (OBJR) directly under it.
    annot: bool,
    /// Content, or an annotation, under it: set as its children close.
    sub_content: bool,
    sub_annot: bool,
}

impl Frame {
    /// Content in this element or anywhere below it. Complete once the element has closed.
    fn subtree_content(&self) -> bool {
        self.content || self.sub_content
    }

    /// An annotation in this element or anywhere below it. Complete once the element has closed.
    fn subtree_annot(&self) -> bool {
        self.annot || self.sub_annot
    }
}

/// Told about each element as it opens and as it closes.
pub(crate) trait Visitor {
    /// `e` opens. `ancestors` are the elements around it, outermost first.
    fn enter(&mut self, ancestors: &[Frame], e: &Frame);

    /// `e` closes, and everything below it has closed already. `ancestors` are the elements
    /// still open.
    fn exit(&mut self, ancestors: &[Frame], e: &Frame);

    /// An object reference (OBJR) to `obj` sits directly in the innermost of the `open` elements.
    fn object_reference(&mut self, _open: &[Frame], _obj: ObjRef) {}

    /// Marked content `mcid` of page `page`'s own content stream sits directly in the innermost
    /// of the `open` elements. Marked content in another stream (an MCR with /Stm) is not told.
    fn marked_content(&mut self, _open: &[Frame], _page: Option<usize>, _mcid: i64) {}

    /// Structure that may belong inside the `open` elements was left unread.
    fn cut(&mut self, _open: &[Frame]) {}
}

/// The dictionary (or stream) that `/StructTreeRoot` names in the catalog, when there is one.
fn struct_root(doc: &Document) -> Option<Arc<Object>> {
    let catalog = doc.get(doc.root()?);
    let root = doc.resolve(catalog.as_dict()?.get(b"StructTreeRoot")?);
    root.as_dict().is_some().then_some(root)
}

/// Whether the document has a structure tree.
pub(crate) fn has_struct_tree(doc: &Document) -> bool {
    struct_root(doc).is_some()
}

/// The structure tree root's role map, when it has one.
pub(crate) fn role_map(doc: &Document) -> Dict {
    struct_root(doc).and_then(|root| root.as_dict()?.get(b"RoleMap").map(|o| doc.resolve(o))).and_then(|o| o.as_dict().cloned()).unwrap_or_default()
}

/// The role map as a table of names, so that following a chain costs one lookup a step.
pub(crate) fn role_names(doc: &Document) -> HashMap<Vec<u8>, Vec<u8>> {
    role_map(doc).iter().filter_map(|(k, v)| doc.resolve(v).as_name().map(|v| (k.clone(), v.to_vec()))).collect()
}

/// Walks the structure tree in document order, telling `v` about each element. `standard` tells
/// which types need no role map. Returns false when some structure was left unread: nested deeper
/// than the walk reads, or a kid behind a reference already followed.
pub(crate) fn walk_with<V: Visitor>(doc: &Document, pages: &[Page], v: &mut V, standard: fn(&[u8]) -> bool) -> bool {
    let Some(root) = struct_root(doc) else { return true };
    let role_map = role_names(doc);
    let class_map = root.as_dict().and_then(|d| d.get(b"ClassMap")).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let page_index: HashMap<ObjRef, usize> = pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let mut w = Walker {
        doc,
        pages,
        role_map,
        ends: HashMap::new(),
        class_map,
        standard,
        cut: false,
        page_index,
        page_streams: HashMap::new(),
        not_content: HashMap::new(),
        annotations: HashMap::new(),
        seen: HashSet::new(),
        frames: Vec::new(),
        tasks: Vec::new(),
        opened: 0,
    };
    if root.as_dict().is_some_and(|d| d.contains(b"K")) {
        w.tasks.push(Task::Node { loc: Loc { owner: root, path: vec![Step::K] }, depth: 0, page: None });
    }
    while let Some(task) = w.tasks.pop() {
        w.step(task, v);
    }
    !w.cut
}

/// Where a value sits: the object `owner`, reached through `path`. A location holds its owner
/// (rather than a borrow), so the walk can keep positions on its stack without copying the tree.
#[derive(Clone)]
struct Loc {
    owner: Arc<Object>,
    path: Vec<Step>,
}

#[derive(Clone, Copy)]
enum Step {
    /// Item `n` of an array.
    Index(usize),
    /// The /K entry of a dictionary.
    K,
}

impl Loc {
    fn value(&self) -> Option<&Object> {
        self.path.iter().try_fold(&*self.owner, |cur, step| match step {
            Step::Index(n) => match cur {
                Object::Array(items) => items.get(*n),
                _ => None,
            },
            Step::K => cur.as_dict()?.get(b"K"),
        })
    }

    fn with(&self, step: Step) -> Loc {
        let mut path = self.path.clone();
        path.push(step);
        Loc { owner: self.owner.clone(), path }
    }
}

/// Work still to do. The walk is depth first: the last task pushed runs first.
enum Task {
    /// Read the value at `loc`, a kid at nesting `depth`, on page `page` if known.
    Node { loc: Loc, depth: usize, page: Option<usize> },
    /// Items `next..len` of the array at `loc`, each at nesting `depth`.
    Items { loc: Loc, next: usize, len: usize, depth: usize, page: Option<usize> },
    /// The innermost open element has no more kids.
    Close,
}

/// The state of a walk: what is open, what is still to read and what has been read.
struct Walker<'a> {
    doc: &'a Document,
    pages: &'a [Page],
    role_map: HashMap<Vec<u8>, Vec<u8>>,
    /// Where the role-map chain of each type followed so far ends.
    ends: HashMap<Vec<u8>, Arc<Vec<u8>>>,
    /// The root's /ClassMap: attribute classes by name.
    class_map: Dict,
    standard: fn(&[u8]) -> bool,
    /// Structure below `MAX_DEPTH`, an indirect kid reached again,
    /// or kids of something that isn't an element were left unread.
    cut: bool,
    page_index: HashMap<ObjRef, usize>,
    /// The streams each page looked at so far names as its content.
    page_streams: HashMap<usize, HashSet<ObjRef>>,
    /// Whether each stream a /Stm names, where no page is known, can't be a page's content.
    not_content: HashMap<ObjRef, bool>,
    /// Whether each object an OBJR names is an annotation.
    annotations: HashMap<ObjRef, bool>,
    /// Indirect kids already read. A kid reached again (a shared kid, or a cycle) is skipped, so a
    /// kid counts once, where it first appears.
    seen: HashSet<ObjRef>,
    /// The open elements, outermost first.
    frames: Vec<Frame>,
    tasks: Vec<Task>,
    /// Elements opened so far: the next element's position in document order.
    opened: usize,
}

impl Walker<'_> {
    fn step<V: Visitor>(&mut self, task: Task, v: &mut V) {
        match task {
            Task::Node { loc, depth, page } => self.node(&loc, depth, page, v),
            Task::Items { loc, next, len, depth, page } => {
                // The rest of the array waits below the item that is read now.
                if next + 1 < len {
                    self.tasks.push(Task::Items { loc: loc.clone(), next: next + 1, len, depth, page });
                }
                self.tasks.push(Task::Node { loc: loc.with(Step::Index(next)), depth, page });
            }
            Task::Close => self.close(v),
        }
    }

    /// Something below the open elements goes unread: the walk is cut, and the visitor is told.
    fn cut_here<V: Visitor>(&mut self, v: &mut V) {
        self.cut = true;
        v.cut(&self.frames);
    }

    /// A kid: arrays hand their items on one level deeper, a reference is read once, and only a
    /// dictionary can open an element.
    fn node<V: Visitor>(&mut self, loc: &Loc, depth: usize, page: Option<usize>, v: &mut V) {
        if depth > MAX_DEPTH {
            self.cut_here(v);
            return;
        }
        let Some(value) = loc.value() else { return };
        match value {
            Object::Array(items) if !items.is_empty() => {
                self.tasks.push(Task::Items { loc: loc.clone(), next: 0, len: items.len(), depth: depth + 1, page });
            }
            Object::Int(mcid) => self.mcid(*mcid, page, v),
            Object::Ref(r) => self.reference(*r, depth, page, v),
            Object::Dict(_) => self.dict(loc, depth, page, None, v),
            _ => {}
        }
    }

    /// Marked content `mcid` of the page's own content stream.
    fn mcid<V: Visitor>(&mut self, mcid: i64, page: Option<usize>, v: &mut V) {
        self.mark_content(true);
        v.marked_content(&self.frames, page, mcid);
    }

    /// An indirect kid: an element, a content item, or an array of them. One reached again is left
    /// unread, so the work is bounded by the file's size, and the walk says so: it may belong here
    /// too.
    fn reference<V: Visitor>(&mut self, r: ObjRef, depth: usize, page: Option<usize>, v: &mut V) {
        if !self.seen.insert(r) {
            self.cut_here(v);
            return;
        }
        let target = self.doc.get(r);
        if let Object::Int(mcid) = &*target {
            self.mcid(*mcid, page, v);
            return;
        }
        let array = target.as_array().is_some();
        let loc = Loc { owner: target, path: Vec::new() };
        if array {
            self.node(&loc, depth, page, v);
        } else {
            self.dict(&loc, depth, page, Some(r), v);
        }
    }

    /// A dictionary. Marked content and object references only mark the open element; a
    /// dictionary with /S is an element, and its /K kids are read inside it.
    fn dict<V: Visitor>(&mut self, loc: &Loc, depth: usize, page: Option<usize>, object: Option<ObjRef>, v: &mut V) {
        let Some(d) = loc.value().and_then(|o| o.as_dict()) else { return };
        match d.name(b"Type") {
            Some(b"MCR") => return self.content_reference(d, page, v),
            Some(b"OBJR") => return self.object_reference(d, v),
            _ => {}
        }
        let Some(s) = d.name(b"S") else {
            // Not an element, but it may hold content all the same.
            if d.contains(b"K") {
                self.cut_here(v);
            }
            return;
        };
        let page = self.page_of(d, page);
        let alt_entry = self.has_text(d, b"Alt");
        let alt = alt_entry || self.has_text(d, b"ActualText");
        let lang = content::text_of(self.doc, d, b"Lang").map(|l| content::is_language_tag(&l));
        let ty = self.standard(s);
        let kind = kind_of(&ty);
        let (attrs, capped) = if matches!(kind, Kind::Table | Kind::Td | Kind::Th) { self.attr_dicts(d) } else { (Vec::new(), false) };
        if capped {
            self.cut_here(v);
        }
        let id = if ty.as_slice() == b"Note" {
            d.get(b"ID").map(|o| self.doc.resolve(o)).and_then(|o| o.as_string().map(|s| s.bytes.clone())).filter(|id| !id.is_empty())
        } else {
            None
        };
        let frame = Frame {
            object,
            raw: s.to_vec(),
            ty,
            kind,
            index: self.opened,
            page,
            alt,
            alt_entry,
            alt_above: self.frames.last().is_some_and(|p| p.alt || p.alt_above),
            expansion: self.has_text(d, b"E"),
            lang: lang == Some(true),
            bad_lang: lang == Some(false),
            summary: attr_int(&attrs, b"Summary").is_some(),
            scope: attrs.iter().any(|a| {
                a.as_dict().is_some_and(|a| {
                    a.get(b"Scope").is_some_and(|s| self.doc.resolve(s).as_name().is_some_and(|n| matches!(n, b"Row" | b"Column" | b"Both")))
                })
            }),
            headers: attrs.iter().any(|a| {
                a.as_dict().is_some_and(|a| a.get(b"Headers").is_some_and(|h| self.doc.resolve(h).as_array().is_some_and(|h| !h.is_empty())))
            }),
            id,
            col_span: span(&attrs, b"ColSpan"),
            row_span: span(&attrs, b"RowSpan"),
            content: false,
            marked: false,
            foreign: false,
            annot: false,
            sub_content: false,
            sub_annot: false,
        };
        self.opened = self.opened.saturating_add(1);
        self.frames.push(frame);
        if let Some((e, ancestors)) = self.frames.split_last() {
            v.enter(ancestors, e);
        }
        self.tasks.push(Task::Close);
        if d.contains(b"K") {
            self.tasks.push(Task::Node { loc: loc.with(Step::K), depth: depth + 1, page });
        }
    }

    /// A marked-content reference (MCR) in the open element. One whose /Stm names a stream other
    /// than its page's content is another stream's, and not told to the visitor.
    fn content_reference<V: Visitor>(&mut self, d: &Dict, page: Option<usize>, v: &mut V) {
        self.mark_content(true);
        let page = self.page_of(d, page);
        if alt::mcr_stm(d).is_some_and(|stm| self.other_stream(stm, page)) {
            if let Some(parent) = self.frames.last_mut() {
                parent.foreign = true;
            }
        } else if let Some(mcid) = d.get(b"MCID").map(|m| self.doc.resolve(m)).and_then(|m| m.as_int()) {
            v.marked_content(&self.frames, page, mcid);
        }
    }

    /// Whether `stm`, a /Stm, is something other than the content of `page`. With no page known,
    /// a stream that isn't a form XObject may be any page's content, so it doesn't count as other.
    fn other_stream(&mut self, stm: ObjRef, page: Option<usize>) -> bool {
        match page {
            Some(p) => {
                let (doc, pages) = (self.doc, self.pages);
                !self.page_streams.entry(p).or_insert_with(|| alt::page_streams(doc, pages.get(p).map(|x| &x.dict))).contains(&stm)
            }
            None => {
                let doc = self.doc;
                *self.not_content.entry(stm).or_insert_with(|| match &*doc.get(stm) {
                    Object::Stream(s) => s.dict.name(b"Subtype") == Some(b"Form"),
                    _ => true,
                })
            }
        }
    }

    /// An object reference (OBJR) in the open element.
    fn object_reference<V: Visitor>(&mut self, d: &Dict, v: &mut V) {
        self.mark_content(false);
        let obj = d.get(b"Obj").and_then(Object::as_ref);
        let doc = self.doc;
        let annotation = obj.is_some_and(|o| {
            let is_annotation = || doc.get(o).as_dict().is_some_and(|a| a.contains(b"Subtype") && a.contains(b"Rect"));
            *self.annotations.entry(o).or_insert_with(is_annotation)
        });
        if annotation && let Some(parent) = self.frames.last_mut() {
            parent.annot = true;
        }
        if let Some(obj) = obj {
            v.object_reference(&self.frames, obj);
        }
    }

    /// The innermost element has no more kids: report it, and pass its content up to its parent.
    fn close<V: Visitor>(&mut self, v: &mut V) {
        let Some(frame) = self.frames.pop() else { return };
        if let Some(parent) = self.frames.last_mut() {
            parent.sub_content |= frame.subtree_content();
            parent.sub_annot |= frame.subtree_annot();
        }
        v.exit(&self.frames, &frame);
    }

    /// Marked content (`marked`), or an object reference, directly under the open element.
    fn mark_content(&mut self, marked: bool) {
        if let Some(parent) = self.frames.last_mut() {
            parent.content = true;
            parent.marked |= marked;
        }
    }

    /// The page `d` names in /Pg, else `inherited`. A /Pg that names no page of the document leaves
    /// the page unknown (as [`alt::mcr_page`] does).
    fn page_of(&self, d: &Dict, inherited: Option<usize>) -> Option<usize> {
        match d.get(b"Pg") {
            None => inherited,
            Some(o) => o.as_ref().and_then(|r| self.page_index.get(&r).copied()),
        }
    }

    /// Whether `key` holds a string with some text in it.
    fn has_text(&self, d: &Dict, key: &[u8]) -> bool {
        d.get(key).map(|o| self.doc.resolve(o)).and_then(|o| o.as_string().map(|s| !s.to_text().trim().is_empty())).unwrap_or(false)
    }

    /// The standard type of `ty`: where its role-map chain ends, however long it is. In a chain
    /// that leads round in a circle, the type that closes it. Every type passed is remembered, so
    /// each role-map entry is followed once.
    fn standard(&mut self, ty: &[u8]) -> Arc<Vec<u8>> {
        let mut path: Vec<&Vec<u8>> = Vec::new();
        let mut on_path: HashSet<&Vec<u8>> = HashSet::new();
        let start = ty.to_vec();
        let mut t = &start;
        let end = loop {
            if (self.standard)(t) {
                break Arc::new(t.clone());
            }
            if let Some(end) = self.ends.get(t) {
                break end.clone();
            }
            if !on_path.insert(t) {
                break Arc::new(t.clone());
            }
            path.push(t);
            match self.role_map.get(t) {
                Some(next) => t = next,
                None => break Arc::new(t.clone()),
            }
        };
        self.ends.extend(path.into_iter().map(|t| (t.clone(), end.clone())));
        end
    }

    /// The attribute dictionaries of an element: those its /A entry holds, then those of the
    /// classes its /C names (ISO 32000-1 §14.7.5), so a direct attribute wins. Also whether some
    /// were left unread for a cap.
    fn attr_dicts(&self, d: &Dict) -> (Vec<Arc<Object>>, bool) {
        let (mut held, mut capped) = self.dicts_in(d.get(b"A"));
        let classes = match d.get(b"C").map(|o| self.doc.resolve(o)) {
            Some(c) => match &*c {
                Object::Array(items) => {
                    capped |= items.len() > MAX_CLASSES;
                    items.iter().take(MAX_CLASSES).map(|x| self.doc.resolve(x)).collect()
                }
                _ => vec![c.clone()],
            },
            None => Vec::new(),
        };
        for class in &classes {
            if let Some(name) = class.as_name() {
                let (more, over) = self.dicts_in(self.class_map.get(name));
                held.extend(more);
                capped |= over;
            }
        }
        (held, capped)
    }

    /// The dictionaries `o` is, or holds when it is an array, and whether the cap left some unread.
    fn dicts_in(&self, o: Option<&Object>) -> (Vec<Arc<Object>>, bool) {
        let Some(a) = o.map(|o| self.doc.resolve(o)) else { return (Vec::new(), false) };
        let (held, capped): (Vec<Arc<Object>>, bool) = match &*a {
            Object::Array(items) => (items.iter().take(MAX_ATTR_DICTS).map(|x| self.doc.resolve(x)).collect(), items.len() > MAX_ATTR_DICTS),
            _ => (vec![a.clone()], false),
        };
        (held.into_iter().filter(|x| x.as_dict().is_some()).collect(), capped)
    }
}

/// The integer value of `key` in the first attribute dictionary that has the key. `None` when no
/// attribute dictionary has it; `Some(None)` when its value is not an integer.
fn attr_int(attrs: &[Arc<Object>], key: &[u8]) -> Option<Option<i64>> {
    attrs.iter().find_map(|a| a.as_dict()?.get(key)).map(Object::as_int)
}

/// A span attribute: at least 1, at most `MAX_SPAN`; 1 when absent or not an integer.
fn span(attrs: &[Arc<Object>], key: &[u8]) -> usize {
    attr_int(attrs, key).flatten().filter(|n| *n >= 1).map_or(1, |n| n.min(MAX_SPAN as i64) as usize)
}

/// The depth of the table a row belongs to, given the row's ancestors: the table itself, or the
/// table around its THead, TBody or TFoot. `None` for any other row.
fn row_owner(path: &[Frame]) -> Option<usize> {
    let (parent, rest) = path.split_last()?;
    match parent.kind {
        Kind::Table => Some(rest.len()),
        Kind::Section => rest.last().filter(|grand| grand.kind == Kind::Table).map(|_| rest.len() - 1),
        _ => None,
    }
}

/// A name as a finding shows it: its first 256 bytes at most.
pub(crate) fn pdf_name(n: &[u8]) -> String {
    String::from_utf8_lossy(n.get(..256).unwrap_or(n)).into_owned()
}

/// A finding about element `e`: which element it is, and in `{what}` what is wrong with it.
///
/// `what` is a wording, not a finished sentence, and `extra` fills any holes it has of its own.
/// With and without a page are separate wordings so each reads the way the language reads it;
/// `{ty}` is the structure tag's own name and goes in as it stands.
pub(crate) fn worded(e: &Frame, what: &'static str, extra: Vec<(&'static str, String)>) -> Finding {
    let mut values = extra;
    values.push(("{ty}", pdf_name(&e.ty)));
    let mut finding = match e.page {
        Some(p) => {
            values.push(("{p}", p.saturating_add(1).to_string()));
            Finding::nested(e.page, "{ty} element on page {p}: {what}", what, values)
        }
        None => Finding::nested(None, "{ty} element: {what}", what, values),
    };
    finding.object = e.object;
    finding
}

/// A finding whose `{what}` wording has no holes of its own.
pub(crate) fn finding(e: &Frame, what: &'static str) -> Finding {
    worded(e, what, Vec::new())
}

/// One rule's findings during the walk: how many there are, and the first `MAX_FINDINGS` of them
/// in document order. The text of the others is never built.
#[derive(Default)]
pub(crate) struct Found {
    total: usize,
    kept: BinaryHeap<Kept>,
}

/// A finding that is kept. The heap orders them by document position, so its top is the last one
/// to keep.
struct Kept {
    index: usize,
    finding: Finding,
}

impl PartialEq for Kept {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}

impl Eq for Kept {}

impl PartialOrd for Kept {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Kept {
    fn cmp(&self, other: &Self) -> Ordering {
        self.index.cmp(&other.index)
    }
}

impl Found {
    /// Counts a finding at document position `index`. Its text is built only if it is kept.
    pub(crate) fn add(&mut self, index: usize, make: impl FnOnce() -> Finding) {
        self.total = self.total.saturating_add(1);
        let keep = self.kept.len() < MAX_FINDINGS || self.kept.peek().is_some_and(|last| index < last.index);
        if keep {
            if self.kept.len() >= MAX_FINDINGS {
                self.kept.pop();
            }
            self.kept.push(Kept { index, finding: make() });
        }
    }

    /// Counts `n` findings whose text is not kept: they lie past the limit already.
    pub(crate) fn skip(&mut self, n: usize) {
        self.total = self.total.saturating_add(n);
    }

    pub(crate) fn into_result(self) -> (Vec<Finding>, usize) {
        let findings = self.kept.into_sorted_vec().into_iter().map(|k| k.finding).collect();
        (findings, self.total)
    }
}

/// The structure rules during a walk.
struct Checks {
    found: BTreeMap<Rule, Found>,
    /// The level of the last heading read (0 before the first).
    heading: u8,
    /// The open tables, outermost first.
    tables: Vec<Table>,
}

impl Checks {
    fn add(&mut self, rule: Rule, index: usize, make: impl FnOnce() -> Finding) {
        if let Some(found) = self.found.get_mut(&rule) {
            found.add(index, make);
        }
    }

    /// The open table at `depth`, if it is the innermost open table.
    fn table_at(&mut self, depth: usize) -> Option<&mut Table> {
        self.tables.last_mut().filter(|t| t.depth == depth)
    }
}

impl Visitor for Checks {
    fn enter(&mut self, ancestors: &[Frame], e: &Frame) {
        let parent = ancestors.last().map(|p| p.kind);
        if e.alt && e.alt_above {
            self.add(Rule::NestedAltText, e.index, || finding(e, "its alternate text is inside another element's and will never be read"));
        }
        match e.kind {
            Kind::Figure if !e.alt && !e.alt_above => {
                self.add(Rule::FiguresAltText, e.index, || finding(e, "no alternate text"));
            }
            Kind::Formula if !e.alt && !e.alt_above => {
                self.add(Rule::OtherElementsAltText, e.index, || finding(e, "no alternate text"));
            }
            Kind::Table => {
                self.tables.push(Table::new(ancestors.len()));
                if !e.summary {
                    self.add(Rule::TableSummary, e.index, || finding(e, "no summary"));
                }
            }
            Kind::Tr => {
                if !matches!(parent, Some(Kind::Table | Kind::Section)) {
                    self.add(Rule::TableRows, e.index, || finding(e, "not in a Table, THead, TBody or TFoot"));
                }
                if let Some(table) = row_owner(ancestors).and_then(|depth| self.table_at(depth)) {
                    table.start_row();
                }
            }
            Kind::Th | Kind::Td => {
                let in_row = parent == Some(Kind::Tr);
                if !in_row {
                    self.add(Rule::TableCells, e.index, || finding(e, "not in a TR"));
                }
                if in_row
                    && let Some((_, row_path)) = ancestors.split_last()
                    && let Some(table) = row_owner(row_path).and_then(|depth| self.table_at(depth))
                {
                    table.place(e.col_span, e.row_span);
                    table.has_th |= e.kind == Kind::Th;
                }
            }
            Kind::Li if parent != Some(Kind::L) => {
                self.add(Rule::ListItems, e.index, || finding(e, "not in an L (list)"));
            }
            Kind::Lbl | Kind::LBody if !matches!(parent, Some(Kind::Li | Kind::NoteOrToc)) => {
                self.add(Rule::LblLBody, e.index, || finding(e, "not in an LI (list item)"));
            }
            Kind::Heading(level) => {
                let prev = self.heading;
                if level > prev + 1 {
                    self.add(Rule::HeadingNesting, e.index, || {
                        // A whole sentence each way: what is wrong with the first heading and what is
                        // wrong with a later one are not the same remark with a word swapped.
                        let mut values = vec![("{n}", level.to_string())];
                        let what = if prev == 0 {
                            FIRST_HEADING
                        } else {
                            values.push(("{d}", prev.to_string()));
                            SKIPPED_HEADING
                        };
                        worded(e, what, values)
                    });
                }
                self.heading = level;
            }
            _ => {}
        }
    }

    fn exit(&mut self, ancestors: &[Frame], e: &Frame) {
        match e.kind {
            Kind::Table => {
                let is_ours = self.tables.last().is_some_and(|t| t.depth == ancestors.len());
                let table = if is_ours { self.tables.pop() } else { None };
                if let Some(table) = table {
                    if !table.has_th {
                        self.add(Rule::TableHeaders, e.index, || finding(e, "no header cells (TH)"));
                    }
                    if let Some((narrow, wide)) = table.range.filter(|(lo, hi)| lo != hi) {
                        self.add(Rule::TableRegularity, e.index, || {
                            worded(e, IRREGULAR, vec![("{min}", narrow.to_string()), ("{max}", wide.to_string())])
                        });
                    }
                }
            }
            Kind::Tr => {
                if let Some(table) = row_owner(ancestors).and_then(|depth| self.table_at(depth)) {
                    table.end_row();
                }
            }
            _ => {}
        }
        if e.alt {
            if !e.subtree_content() {
                self.add(Rule::AltTextAssociated, e.index, || finding(e, "alternate text on an element with no page content"));
            }
            if e.subtree_annot() {
                self.add(Rule::AltTextHidesAnnotation, e.index, || finding(e, "alternate text hides an annotation inside it"));
            }
        }
    }
}

/// Evaluates the structure rules in `selected` in one walk of the tree, in which `standard` tells
/// which types need no role map. Each rule's result is its
/// first `MAX_FINDINGS` findings in document order, and the total number of findings.
pub(crate) fn run(doc: &Document, pages: &[Page], selected: &BTreeSet<Rule>, standard: fn(&[u8]) -> bool) -> BTreeMap<Rule, (Vec<Finding>, usize)> {
    let found: BTreeMap<Rule, Found> = RULES.into_iter().filter(|r| selected.contains(r)).map(|r| (r, Found::default())).collect();
    if found.is_empty() {
        return BTreeMap::new();
    }
    let mut checks = Checks { found, heading: 0, tables: Vec::new() };
    walk_with(doc, pages, &mut checks, standard);
    checks.found.into_iter().map(|(rule, found)| (rule, found.into_result())).collect()
}
