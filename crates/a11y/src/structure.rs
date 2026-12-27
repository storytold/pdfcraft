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

use crate::content;
pub(crate) use crate::structure_types::{Kind, is_standard, is_standard_1_7, kind_of};
use crate::{Finding, MAX_FINDINGS, Rule};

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

/// Role map entries followed at most to find a standard type.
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
    pub(crate) ty: Vec<u8>,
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

/// Walks the structure tree in document order, telling `v` about each element.
pub(crate) fn walk<V: Visitor>(doc: &Document, pages: &[Page], v: &mut V) {
    walk_with(doc, pages, v, is_standard);
}

/// [`walk`], with `standard` telling which types need no role map. Returns false when structure
/// nested deeper than the walk reads was left unread.
pub(crate) fn walk_with<V: Visitor>(doc: &Document, pages: &[Page], v: &mut V, standard: fn(&[u8]) -> bool) -> bool {
    let Some(root) = struct_root(doc) else { return true };
    let role_map = role_map(doc);
    let class_map = root.as_dict().and_then(|d| d.get(b"ClassMap")).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let page_index: HashMap<ObjRef, usize> = pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let mut w =
        Walker { doc, role_map, class_map, standard, cut: false, page_index, seen: HashSet::new(), frames: Vec::new(), tasks: Vec::new(), opened: 0 };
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
    role_map: Dict,
    /// The root's /ClassMap: attribute classes by name.
    class_map: Dict,
    standard: fn(&[u8]) -> bool,
    /// Structure below `MAX_DEPTH` was left unread.
    cut: bool,
    page_index: HashMap<ObjRef, usize>,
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

    /// A kid: arrays hand their items on one level deeper, a reference is read once, and only a
    /// dictionary can open an element.
    fn node<V: Visitor>(&mut self, loc: &Loc, depth: usize, page: Option<usize>, v: &mut V) {
        if depth > MAX_DEPTH {
            self.cut = true;
            return;
        }
        let Some(value) = loc.value() else { return };
        match value {
            Object::Array(items) if !items.is_empty() => {
                self.tasks.push(Task::Items { loc: loc.clone(), next: 0, len: items.len(), depth: depth + 1, page });
            }
            Object::Int(mcid) => {
                self.mark_content(true);
                v.marked_content(&self.frames, page, *mcid);
            }
            Object::Ref(r) => self.reference(*r, depth, page, v),
            Object::Dict(_) => self.dict(loc, depth, page, None, v),
            _ => {}
        }
    }

    /// An indirect kid, read unless it has been read before.
    fn reference<V: Visitor>(&mut self, r: ObjRef, depth: usize, page: Option<usize>, v: &mut V) {
        if !self.seen.insert(r) {
            return;
        }
        let target = self.doc.get(r);
        if target.as_dict().is_some() {
            self.dict(&Loc { owner: target, path: Vec::new() }, depth, page, Some(r), v);
        }
    }

    /// A dictionary. Marked content and object references only mark the open element; a
    /// dictionary with /S is an element, and its /K kids are read inside it.
    fn dict<V: Visitor>(&mut self, loc: &Loc, depth: usize, page: Option<usize>, object: Option<ObjRef>, v: &mut V) {
        let Some(d) = loc.value().and_then(|o| o.as_dict()) else { return };
        match d.name(b"Type") {
            Some(b"MCR") => {
                self.mark_content(true);
                let mcid = d.get(b"MCID").map(|m| self.doc.resolve(m)).and_then(|m| m.as_int());
                if d.contains(b"Stm") {
                    if let Some(parent) = self.frames.last_mut() {
                        parent.foreign = true;
                    }
                } else if let Some(mcid) = mcid {
                    v.marked_content(&self.frames, self.page_of(d).or(page), mcid);
                }
                return;
            }
            Some(b"OBJR") => {
                self.mark_content(false);
                let obj = d.get(b"Obj").and_then(Object::as_ref);
                let annotation = obj.is_some_and(|o| self.doc.get(o).as_dict().is_some_and(|a| a.contains(b"Subtype") && a.contains(b"Rect")));
                if annotation && let Some(parent) = self.frames.last_mut() {
                    parent.annot = true;
                }
                if let Some(obj) = obj {
                    v.object_reference(&self.frames, obj);
                }
                return;
            }
            _ => {}
        }
        let Some(s) = d.name(b"S") else { return };
        let page = self.page_of(d).or(page);
        let alt_entry = self.has_text(d, b"Alt");
        let alt = alt_entry || self.has_text(d, b"ActualText");
        let lang = content::text_of(self.doc, d, b"Lang").map(|l| content::is_language_tag(&l));
        let ty = self.standard(s);
        let kind = kind_of(&ty);
        let attrs = if matches!(kind, Kind::Table | Kind::Td | Kind::Th) { self.attr_dicts(d) } else { Vec::new() };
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
            scope: attrs.iter().any(|a| a.as_dict().is_some_and(|a| a.contains(b"Scope"))),
            headers: attrs.iter().any(|a| a.as_dict().is_some_and(|a| a.contains(b"Headers"))),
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

    fn page_of(&self, d: &Dict) -> Option<usize> {
        d.get(b"Pg").and_then(Object::as_ref).and_then(|r| self.page_index.get(&r).copied())
    }

    /// Whether `key` holds a string with some text in it.
    fn has_text(&self, d: &Dict, key: &[u8]) -> bool {
        d.get(key).map(|o| self.doc.resolve(o)).and_then(|o| o.as_string().map(|s| !s.to_text().trim().is_empty())).unwrap_or(false)
    }

    /// The standard type of `ty`, following the role map (a bounded number of steps).
    fn standard(&self, ty: &[u8]) -> Vec<u8> {
        let mut t = ty.to_vec();
        for _ in 0..MAX_ROLE_STEPS {
            if (self.standard)(&t) {
                return t;
            }
            match self.role_map.get(&t).map(|o| self.doc.resolve(o)).and_then(|o| o.as_name().map(<[u8]>::to_vec)) {
                Some(n) if n != t => t = n,
                _ => break,
            }
        }
        t
    }

    /// The attribute dictionaries of an element: those its /A entry holds, then those of the
    /// classes its /C names (ISO 32000-1 §14.7.5), so a direct attribute wins.
    fn attr_dicts(&self, d: &Dict) -> Vec<Arc<Object>> {
        let mut held = self.dicts_in(d.get(b"A"));
        let classes = match d.get(b"C").map(|o| self.doc.resolve(o)) {
            Some(c) => match &*c {
                Object::Array(items) => items.iter().take(MAX_CLASSES).map(|x| self.doc.resolve(x)).collect(),
                _ => vec![c.clone()],
            },
            None => Vec::new(),
        };
        for class in &classes {
            if let Some(name) = class.as_name() {
                held.extend(self.dicts_in(self.class_map.get(name)));
            }
        }
        held
    }

    /// The dictionaries `o` is, or holds when it is an array.
    fn dicts_in(&self, o: Option<&Object>) -> Vec<Arc<Object>> {
        let Some(a) = o.map(|o| self.doc.resolve(o)) else { return Vec::new() };
        let held: Vec<Arc<Object>> = match &*a {
            Object::Array(items) => items.iter().take(MAX_ATTR_DICTS).map(|x| self.doc.resolve(x)).collect(),
            _ => vec![a.clone()],
        };
        held.into_iter().filter(|x| x.as_dict().is_some()).collect()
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

/// A finding about element `e`: which element it is, and in `{what}` what is wrong with it.
///
/// `what` is a wording, not a finished sentence, and `extra` fills any holes it has of its own.
/// With and without a page are separate wordings so each reads the way the language reads it;
/// `{ty}` is the structure tag's own name and goes in as it stands.
pub(crate) fn worded(e: &Frame, what: &'static str, extra: Vec<(&'static str, String)>) -> Finding {
    let mut values = extra;
    values.push(("{ty}", String::from_utf8_lossy(&e.ty).into_owned()));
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

/// Columns `start..end` that a row span covers, with the rows still to come after this one.
#[derive(Clone, Copy, Debug)]
struct Run {
    start: usize,
    end: usize,
    rows: usize,
}

/// The end of the run that covers `col`, if one does. `cursor` is the first run that can still
/// cover a column from `col` on, so callers must ask for columns in non-decreasing order.
fn covered_end(carry: &[Run], cursor: &mut usize, col: usize) -> Option<usize> {
    while carry.get(*cursor).is_some_and(|r| r.end <= col) {
        *cursor += 1;
    }
    carry.get(*cursor).filter(|r| r.start <= col).map(|r| r.end)
}

/// The runs that reach into the next row: `carry` one row shorter, merged with this row's `row`
/// runs. A column takes the longer of the two. Both inputs are sorted and disjoint.
fn carry_into_next_row(carry: &[Run], row: &[Run]) -> Vec<Run> {
    let mut points: Vec<usize> = carry.iter().chain(row).flat_map(|r| [r.start, r.end]).collect();
    points.sort_unstable();
    points.dedup();
    let mut out: Vec<Run> = Vec::new();
    let (mut a, mut b) = (0, 0);
    for pair in points.windows(2) {
        let &[from, to] = pair else { continue };
        while carry.get(a).is_some_and(|r| r.end <= from) {
            a += 1;
        }
        while row.get(b).is_some_and(|r| r.end <= from) {
            b += 1;
        }
        let before = carry.get(a).filter(|r| r.start <= from).map_or(0, |r| r.rows.saturating_sub(1));
        let here = row.get(b).filter(|r| r.start <= from).map_or(0, |r| r.rows);
        let rows = before.max(here);
        if rows == 0 {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end == from && last.rows == rows => last.end = to,
            _ => out.push(Run { start: from, end: to, rows }),
        }
    }
    out
}

/// A table that is open: the widths of its rows, and the spans that reach into later rows.
struct Table {
    /// Its position among the open elements: the number of elements around it.
    depth: usize,
    /// A header cell (TH) is in one of its rows.
    has_th: bool,
    /// The narrowest and the widest row so far, in columns.
    range: Option<(usize, usize)>,
    /// Columns that spans from earlier rows still cover. Sorted and disjoint.
    carry: Vec<Run>,
    /// The current row: the column its next cell may start in, the cursor into `carry`, and the
    /// spans its cells start (these carry into the next row).
    col: usize,
    cursor: usize,
    starts: Vec<Run>,
}

impl Table {
    fn new(depth: usize) -> Table {
        Table { depth, has_th: false, range: None, carry: Vec::new(), col: 0, cursor: 0, starts: Vec::new() }
    }

    fn start_row(&mut self) {
        self.col = 0;
        self.cursor = 0;
        self.starts.clear();
    }

    /// Places a cell in the current row, at the first column that no earlier row covers.
    fn place(&mut self, col_span: usize, row_span: usize) {
        let mut start = self.col;
        while let Some(end) = covered_end(&self.carry, &mut self.cursor, start) {
            start = end;
        }
        let end = start.saturating_add(col_span);
        if row_span > 1 {
            self.starts.push(Run { start, end, rows: row_span.saturating_sub(1) });
        }
        self.col = end;
    }

    /// Ends the current row. Its width is where its cells end, plus any span from earlier rows
    /// that runs on past them.
    fn end_row(&mut self) {
        let mut width = self.col;
        while let Some(end) = covered_end(&self.carry, &mut self.cursor, width) {
            width = end;
        }
        self.range = Some(match self.range {
            None => (width, width),
            Some((narrow, wide)) => (narrow.min(width), wide.max(width)),
        });
        self.carry = carry_into_next_row(&self.carry, &self.starts);
        self.starts.clear();
    }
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

/// Evaluates the structure rules in `selected` in one walk of the tree. Each rule's result is its
/// first `MAX_FINDINGS` findings in document order, and the total number of findings.
pub(crate) fn run(doc: &Document, pages: &[Page], selected: &BTreeSet<Rule>) -> BTreeMap<Rule, (Vec<Finding>, usize)> {
    let found: BTreeMap<Rule, Found> = RULES.into_iter().filter(|r| selected.contains(r)).map(|r| (r, Found::default())).collect();
    if found.is_empty() {
        return BTreeMap::new();
    }
    let mut checks = Checks { found, heading: 0, tables: Vec::new() };
    walk(doc, pages, &mut checks);
    checks.found.into_iter().map(|(rule, found)| (rule, found.into_result())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The column-by-column computation that the check used before it streamed: each row's width,
    /// as the (narrowest, widest) range over the rows. Rows are lists of (ColSpan, RowSpan).
    fn dense_range(rows: &[Vec<(usize, usize)>]) -> Option<(usize, usize)> {
        let mut carry: Vec<usize> = Vec::new();
        let mut widths = Vec::new();
        for row in rows {
            let mut col = 0;
            let mut next: Vec<usize> = carry.iter().map(|n| n.saturating_sub(1)).collect();
            for &(cs, rs) in row {
                while col < carry.len() && carry[col] > 0 {
                    col += 1;
                }
                if next.len() < col + cs {
                    next.resize(col + cs, 0);
                }
                for n in next.iter_mut().skip(col).take(cs) {
                    *n = (*n).max(rs - 1);
                }
                col += cs;
            }
            while col < carry.len() && carry[col] > 0 {
                col += 1;
            }
            widths.push(col);
            carry = next;
        }
        Some((*widths.iter().min()?, *widths.iter().max()?))
    }

    /// A small deterministic generator, so the random tables are the same on every run.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as usize) % n
        }
    }

    #[test]
    fn spans_carry_into_later_rows_like_the_dense_computation() {
        let mut rng = Lcg(7);
        for _ in 0..4_000 {
            let mut rows = Vec::new();
            for _ in 0..1 + rng.below(6) {
                let mut row = Vec::new();
                for _ in 0..rng.below(6) {
                    row.push((1 + rng.below(12), 1 + rng.below(5)));
                }
                rows.push(row);
            }
            let mut table = Table::new(0);
            for row in &rows {
                table.start_row();
                for &(cs, rs) in row {
                    table.place(cs, rs);
                }
                table.end_row();
            }
            assert_eq!(table.range, dense_range(&rows), "{rows:?}");
        }
    }
}
