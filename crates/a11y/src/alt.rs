//! Add alternate text: the document's figures one by one, their alternate text, and marking a
//! figure as decorative (its content becomes an artifact and its tag goes away).

use std::collections::{HashMap, HashSet};

use pdfcraft_content::Matrix;
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object, PdfString, Stream};

/// A Figure element (after the role map).
#[derive(Clone, Debug, PartialEq)]
pub struct Figure {
    pub obj: ObjRef,
    /// 0-based page of its content.
    pub page: Option<usize>,
    pub alt: Option<String>,
    /// Where its content is drawn, in user space (images, forms and paths it marks).
    pub bbox: Option<[f64; 4]>,
    /// Its alternate text was left out for the listing's allowance: `alt` is `None` because it
    /// was not shown, not because the figure has none.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum AltError {
    #[error("the document has no tags")]
    Untagged,
    #[error("object {0} is not a figure")]
    NotAFigure(u32),
    #[error("the tag has child structure elements; mark a leaf tag instead")]
    HasChildren,
    #[error("this action does not support annotation or object references, or invalid content references")]
    UnsupportedContent,
    #[error("the page has more content than can be edited")]
    TooLarge,
    #[error("the figure's content may be in a damaged or unreadable content stream, or after the damage, so nothing was changed")]
    Damaged,
    #[error("the structure tree has more than {limit} tags, the most PdfCraft reads, so the page of figure {0} is unknown and nothing was changed", limit = MAX_STRUCTURE_ELEMENTS)]
    PastLimit(u32),
    #[error("{0}")]
    Cos(#[from] pdfcraft_cos::CosError),
}

/// Why a structure tag cannot safely become an artifact.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ArtifactError {
    #[error("the document has no tags")]
    Untagged,
    #[error("object {0} is not a reachable indirect structure tag")]
    NotATag(u32),
    #[error("the structure tree has more than {limit} tags, the most PdfCraft reads, and object {0} is not among them", limit = MAX_STRUCTURE_ELEMENTS)]
    PastLimit(u32),
    #[error("the tag has child structure elements; mark a leaf tag instead")]
    HasChildren,
    #[error("the tag has no direct marked content")]
    NoMarkedContent,
    #[error("this action does not support annotation or object references, or invalid content references")]
    UnsupportedContent,
    #[error("the tag has no page")]
    NoPage,
    #[error("the tag's marked content was not found on its page or in its form")]
    ContentNotFound,
    #[error("the tag has no removable structure-tree parent")]
    NoParent,
    #[error("the parent must list the tag exactly once")]
    AmbiguousParent,
    #[error("couldn't update the parent tree: {0}")]
    ParentTree(String),
    #[error("the page has more content than can be edited")]
    TooLarge,
    #[error("the tag's marked content may be in a damaged or unreadable content stream, or after the damage, so nothing was changed")]
    Damaged,
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

pub(crate) fn tree_root(doc: &Document) -> Option<Dict> {
    let cat = doc.root().and_then(|r| doc.get(r).as_dict().cloned())?;
    cat.get(b"StructTreeRoot").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned())
}

/// The standard type of a structure type through the role map.
pub(crate) fn standard(doc: &Document, role_map: &Dict, s: &[u8]) -> Vec<u8> {
    let mut t = s.to_vec();
    for _ in 0..12 {
        if crate::structure::is_standard(&t) {
            break;
        }
        match role_map.get(&t).map(|o| doc.resolve(o)).and_then(|o| o.as_name().map(<[u8]>::to_vec)) {
            Some(n) if n != t => t = n,
            _ => break,
        }
    }
    t
}

/// An indirect structure element and its nearest indirect parent in tree order.
pub(crate) struct Element {
    pub object: ObjRef,
    pub dict: Dict,
    pub page: Option<ObjRef>,
    pub parent: Option<ObjRef>,
    pub depth: usize,
}

/// The most structure elements the walk reads; a larger tree is read only this far.
pub const MAX_STRUCTURE_ELEMENTS: usize = 1_000_000;

/// The structure elements the walk reached, in document order. `truncated` is set when the tree
/// has more than the walk reads, so an element missing from `list` may still be in the tree.
#[derive(Default)]
pub(crate) struct Elements {
    pub list: Vec<Element>,
    pub truncated: bool,
}

/// A list read from the structure tree. When `truncated` is set, the tree has more than
/// [`MAX_STRUCTURE_ELEMENTS`] tags and the list stops there.
#[derive(Debug, Clone, PartialEq)]
pub struct Listing<T> {
    pub items: Vec<T>,
    pub truncated: bool,
}

/// Indirect structure elements in document order, with their page and hierarchy.
pub(crate) fn elements(doc: &Document) -> Elements {
    walk(doc, MAX_STRUCTURE_ELEMENTS)
}

/// [`elements`], reading at most `cap` elements.
pub(crate) fn walk(doc: &Document, cap: usize) -> Elements {
    let Some(root) = tree_root(doc) else { return Elements::default() };
    let mut out = Vec::new();
    let mut truncated = false;
    let mut seen = HashSet::new();
    let mut stack: Vec<(Object, Option<ObjRef>, Option<ObjRef>, usize)> =
        root.get(b"K").map(|k| vec![(k.clone(), None, None, 0)]).unwrap_or_default();
    while let Some((k, pg, parent, depth)) = stack.pop() {
        match k {
            Object::Array(a) => stack.extend(a.into_iter().rev().map(|x| (x, pg, parent, depth))),
            Object::Ref(r) => {
                if !seen.insert(r) {
                    continue;
                }
                let target = doc.get(r);
                if matches!(&*target, Object::Array(_) | Object::Ref(_)) {
                    // An indirect /K array is a container, not an element or a parent.
                    stack.push(((*target).clone(), pg, parent, depth));
                    continue;
                }
                let Some(d) = target.as_dict().cloned() else { continue };
                if d.contains(b"S") {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let pg = d.get(b"Pg").and_then(Object::as_ref).or(pg);
                    if let Some(kids) = d.get(b"K") {
                        stack.push((kids.clone(), pg, Some(r), depth.saturating_add(1)));
                    }
                    out.push(Element { object: r, dict: d, page: pg, parent, depth });
                }
            }
            Object::Dict(d) if d.contains(b"S") => {
                // Direct elements can't be addressed; their indirect children still can.
                let pg = d.get(b"Pg").and_then(Object::as_ref).or(pg);
                if let Some(kids) = d.get(b"K") {
                    stack.push((kids.clone(), pg, parent, depth));
                }
            }
            _ => {}
        }
    }
    Elements { list: out, truncated }
}

/// Marked content a structure element owns: the content stream holding it, `None` for the page's
/// own content or else the form XObject (or other stream) an MCR's `/Stm` names, and its
/// marked-content id there. A form numbers its marked content on its own (ISO 32000-2 §14.7.5.1),
/// so the same id in a form and on the page is different content belonging to different elements.
pub(crate) type ContentRef = (Option<ObjRef>, i64);

/// One mark an element owns directly: the page it is on (the MCR's `/Pg`, else the element's)
/// and the stream and id of the marked content there.
type OwnedMark = (Option<ObjRef>, ContentRef);

/// Stands for a `/Stm` that isn't a reference: no object has number 0, so content looked up there
/// is never found, rather than being taken for the page's. A real `/Stm 0 0 R` is the same value
/// and reads the same way: it names no stream, so no form XObject, which is how the readout defines
/// an unreadable `/Stm`.
const UNREADABLE_STM: ObjRef = ObjRef::new(0, 0);

/// The stream an MCR's `/Stm` names, as written; `None` without one. A `/Stm` that is present but
/// isn't a reference (null included) is [`UNREADABLE_STM`]: the destructive actions refuse it, so
/// the readouts don't take it for the page's content either.
pub(crate) fn mcr_stm(m: &Dict) -> Option<ObjRef> {
    m.get(b"Stm").map(|o| o.as_ref().unwrap_or(UNREADABLE_STM))
}

/// The page an MCR's marked content is on: its `/Pg`, else `page` (the element's). A `/Pg` that is
/// present but isn't a reference (null included) names no page: the destructive actions refuse it,
/// so the readouts don't take its content for the element's page.
pub(crate) fn mcr_page(m: &Dict, page: Option<ObjRef>) -> Option<ObjRef> {
    match m.get(b"Pg") {
        None => page,
        Some(o) => o.as_ref(),
    }
}

/// Whether `stm` is a `/Stm` that isn't a reference (see [`UNREADABLE_STM`]), which names no
/// stream: content looked up there is never found.
pub(crate) fn stm_unreadable(stm: Option<ObjRef>) -> bool {
    stm == Some(UNREADABLE_STM)
}

/// The streams a page's `/Contents` names. An MCR whose `/Stm` names one of them refers to the
/// page's own content.
pub(crate) fn page_streams(doc: &Document, page: Option<&Dict>) -> HashSet<ObjRef> {
    let refs = |items: &[Object]| items.iter().filter_map(Object::as_ref).collect::<HashSet<_>>();
    match page.and_then(|p| p.get(b"Contents")) {
        Some(Object::Ref(r)) => match &*doc.get(*r) {
            Object::Array(a) => refs(a),
            _ => HashSet::from([*r]),
        },
        Some(Object::Array(a)) => refs(a),
        _ => HashSet::new(),
    }
}

/// The stream content an MCR's `stm` names is in, given the page's own `streams`.
pub(crate) fn content_stream(stm: Option<ObjRef>, streams: &HashSet<ObjRef>) -> Option<ObjRef> {
    stm.filter(|r| !streams.contains(r))
}

/// Whether `r` names a form XObject: a stream with `/Subtype /Form` that is no page's own content.
/// A `/Stm` naming another page's content stream, or any other stream, names no form.
pub(crate) fn is_form(doc: &Document, r: ObjRef, pages: &[pdfcraft_model::Page]) -> bool {
    matches!(&*doc.get(r), Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form"))
        && !pages.iter().any(|p| page_streams(doc, Some(&p.dict)).contains(&r))
}

/// The marked content an element owns directly, with each mark's effective page (`page` unless an
/// MCR sets `/Pg` of its own) and the stream and id of the content there: the stream is `None` for
/// the page's own content (no `/Stm`, or one that is one of that page's own streams), else the
/// `/Stm` as written.
fn mcids(
    doc: &Document,
    d: &Dict,
    page: Option<ObjRef>,
    pages: &[pdfcraft_model::Page],
    streams: &mut HashMap<ObjRef, HashSet<ObjRef>>,
) -> Vec<OwnedMark> {
    let mut out = Vec::new();
    let mut push = |o: &Object| match &*doc.resolve(o) {
        Object::Int(n) => out.push((page, (None, *n))),
        Object::Dict(m) if m.name(b"Type") == Some(b"MCR") => {
            if let Some(n) = m.get(b"MCID").and_then(|n| doc.resolve(n).as_int()) {
                let pg = mcr_page(m, page);
                let stm = match (mcr_stm(m), pg) {
                    (None, _) => None,
                    (Some(s), Some(p)) => {
                        let page_stms = streams.entry(p).or_insert_with(|| page_streams(doc, pages.iter().find(|x| x.obj == p).map(|x| &x.dict)));
                        content_stream(Some(s), page_stms)
                    }
                    (Some(s), None) => Some(s),
                };
                out.push((pg, (stm, n)));
            }
        }
        _ => {}
    };
    let Some(k) = d.get(b"K") else { return out };
    match &*doc.resolve(k) {
        Object::Array(a) => a.iter().for_each(&mut push),
        o => push(o),
    }
    out
}

/// Why the destructive actions refuse a tag's content. Readout keeps its lenient reader, [`mcids`].
enum MutationContentError {
    HasChildren,
    Unsupported,
}

/// The marked content a tag owns directly, for the destructive actions, which must know all of it
/// before changing anything: a structure child, an annotation or object reference, or a reference
/// that is invalid (an `/Stm` that names no stream, a `/Pg` that names no page, a cycle, or too
/// deep or too much) refuses rather than being skipped.
fn mutation_mcids(doc: &Document, tag: &Dict, page: Option<ObjRef>, pages: &[pdfcraft_model::Page]) -> Result<Vec<OwnedMark>, MutationContentError> {
    struct Walk<'a> {
        doc: &'a Document,
        pages: &'a [pdfcraft_model::Page],
        page: Option<ObjRef>,
        remaining: usize,
        ancestors: HashSet<ObjRef>,
        streams: HashMap<ObjRef, HashSet<ObjRef>>,
        out: Vec<OwnedMark>,
    }
    impl Walk<'_> {
        /// `r`, when it is a reference to a live object of its generation.
        fn live(&self, r: &Object) -> Option<ObjRef> {
            r.as_ref().filter(|r| r.generation == self.doc.generation(r.num))
        }

        fn visit(&mut self, item: &Object, depth: usize) -> Result<(), MutationContentError> {
            if depth > 64 || self.remaining == 0 {
                return Err(MutationContentError::Unsupported);
            }
            self.remaining -= 1;
            match item {
                Object::Int(id) if *id >= 0 => self.out.push((self.page, (None, *id))),
                Object::Array(items) => {
                    for item in items {
                        self.visit(item, depth + 1)?;
                    }
                }
                Object::Ref(reference) => {
                    if reference.generation != self.doc.generation(reference.num) || !self.ancestors.insert(*reference) {
                        return Err(MutationContentError::Unsupported);
                    }
                    let target = self.doc.get(*reference);
                    let result = self.visit(&target, depth + 1);
                    self.ancestors.remove(reference);
                    result?;
                }
                Object::Dict(dict) => {
                    if dict.contains(b"S") {
                        // Retiring a parent also removes descendants whose content was not checked.
                        return Err(MutationContentError::HasChildren);
                    }
                    if dict.name(b"Type") != Some(b"MCR") {
                        return Err(MutationContentError::Unsupported);
                    }
                    let pg = match dict.get(b"Pg") {
                        None => self.page,
                        Some(p) => Some(self.live(p).filter(|p| self.pages.iter().any(|x| x.obj == *p)).ok_or(MutationContentError::Unsupported)?),
                    };
                    // Presence matters: a malformed stream qualifier must not become page content.
                    let stm = match dict.get(b"Stm") {
                        None if dict.contains(b"StmOwn") => return Err(MutationContentError::Unsupported),
                        None => None,
                        Some(s) => {
                            let s =
                                self.live(s).filter(|s| matches!(&*self.doc.get(*s), Object::Stream(_))).ok_or(MutationContentError::Unsupported)?;
                            let stm = match pg {
                                Some(p) => {
                                    let (doc, pages) = (self.doc, self.pages);
                                    let own = self
                                        .streams
                                        .entry(p)
                                        .or_insert_with(|| page_streams(doc, pages.iter().find(|x| x.obj == p).map(|x| &x.dict)));
                                    content_stream(Some(s), own)
                                }
                                None => Some(s),
                            };
                            // Anything but the page's own content must be a form, or an edit could
                            // rewrite another page's content that has the same MCID.
                            if stm.is_some_and(|s| !is_form(self.doc, s, self.pages)) {
                                return Err(MutationContentError::Unsupported);
                            }
                            stm
                        }
                    };
                    let id = dict.get(b"MCID").and_then(Object::as_int).filter(|id| *id >= 0).ok_or(MutationContentError::Unsupported)?;
                    self.out.push((pg, (stm, id)));
                }
                _ => return Err(MutationContentError::Unsupported),
            }
            Ok(())
        }
    }

    let mut walk = Walk { doc, pages, page, remaining: 4096, ancestors: HashSet::new(), streams: HashMap::new(), out: Vec::new() };
    if let Some(kids) = tag.get(b"K") {
        walk.visit(kids, 0)?;
    }
    Ok(walk.out)
}

/// The page's named property lists (`/Resources /Properties`), which a `BDC` can name instead of
/// writing its property list inline.
fn page_properties(doc: &Document, page: &Dict) -> Dict {
    let res = page.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    res.get(b"Properties").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()).unwrap_or_default()
}

/// The marked-content id a `BDC` opens, whether its property list is inline or named in `props`.
fn bdc_mcid(doc: &Document, props: &Dict, op: &pdfcraft_content::Op) -> Option<i64> {
    match op.operands.get(1)? {
        Object::Dict(d) => d.get(b"MCID").and_then(Object::as_int),
        Object::Name(n) => props.get(n).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().and_then(|d| d.get(b"MCID").and_then(Object::as_int))),
        _ => None,
    }
}

pub(crate) fn page_content(doc: &Document, page: &Dict) -> Vec<u8> {
    page_content_within(doc, page, &mut DecodeBudget::page())
}

/// The page's content streams, decoded against `budget` and joined with a space. Streams that
/// don't decode, or arrive after the budget is spent, are left out.
pub(crate) fn page_content_within(doc: &Document, page: &Dict, budget: &mut DecodeBudget) -> Vec<u8> {
    let Some(c) = page.get(b"Contents") else { return Vec::new() };
    let mut out = Vec::new();
    for data in budget.decode_contents(doc, c).into_iter().flatten() {
        out.extend_from_slice(&data);
        out.push(b' ');
    }
    out
}

fn union(a: Option<[f64; 4]>, b: [f64; 4]) -> [f64; 4] {
    match a {
        Some(a) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
        None => b,
    }
}

/// The overlap of `a` with `clip` (`a` as it is when there is no clip); `None` when `a` lies
/// wholly outside `clip`, as a form's `/BBox` clips everything the form draws (ISO 32000-2 §8.10.1).
fn intersect(a: [f64; 4], clip: Option<[f64; 4]>) -> Option<[f64; 4]> {
    let Some(c) = clip else { return Some(a) };
    let r = [a[0].max(c[0]), a[1].max(c[1]), a[2].min(c[2]), a[3].min(c[3])];
    (r[0] <= r[2] && r[1] <= r[3]).then_some(r)
}

/// The box a form's `/BBox` clips its content to, transformed by the form's `/Matrix` and `top`.
fn form_bbox(d: &Dict, m: &Matrix, top: &Matrix) -> Option<[f64; 4]> {
    let bb: Vec<f64> = d.get(b"BBox").and_then(|b| b.as_array().map(|a| a.iter().filter_map(Object::as_f64).collect())).unwrap_or_default();
    match bb[..] {
        [a, b, c, d] => Some(m.then(top).bbox([a, b, c, d])),
        _ => None,
    }
}

/// An open marked-content sequence while bounds are gathered: its id, when it is one of those asked
/// for, and the bounds of what has been drawn in it so far.
struct Mark {
    id: Option<ContentRef>,
    drawn: Option<[f64; 4]>,
}

/// Adds `b`, clipped to `clip`, to what the innermost open sequence has drawn.
fn draw(marks: &mut [Mark], b: [f64; 4], clip: Option<[f64; 4]>) {
    if let (Some(m), Some(b)) = (marks.last_mut(), intersect(b, clip)) {
        m.drawn = Some(union(m.drawn, b));
    }
}

/// Closes the innermost open sequence: what it drew counts for its id and for the sequence around it.
fn close(marks: &mut Vec<Mark>, matching: &mut usize, out: &mut HashMap<ContentRef, [f64; 4]>) {
    let Some(m) = marks.pop() else { return };
    if m.id.is_some() {
        *matching = matching.saturating_sub(1);
    }
    let Some(b) = m.drawn else { return };
    if let Some(id) = m.id {
        let e = out.entry(id).or_insert(b);
        *e = union(Some(*e), b);
    }
    draw(marks, b, None);
}

/// The page-space box a `Do` operator paints: a form's transformed `/BBox`, or the unit square for an image.
/// `None` when the operand is not a resolvable XObject or the form's box is malformed.
fn xobject_bbox(doc: &Document, xobjects: &Dict, op: &pdfcraft_content::Op, top: &Matrix) -> Option<[f64; 4]> {
    let r = op.name(0).and_then(|n| xobjects.get(n)).and_then(Object::as_ref)?;
    Some(match &*doc.get(r) {
        Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form") => {
            let m =
                Matrix::from_operands(s.dict.get(b"Matrix").and_then(|m| m.as_array()).map(Vec::as_slice).unwrap_or(&[])).unwrap_or(Matrix::IDENTITY);
            form_bbox(&s.dict, &m, top)?
        }
        _ => top.bbox([0.0, 0.0, 1.0, 1.0]),
    })
}

/// How deeply forms drawn from forms are followed when locating marked content in them.
const MAX_FORM_DEPTH: usize = 16;

fn sub_dict(doc: &Document, d: &Dict, key: &[u8]) -> Dict {
    d.get(key).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default()
}

/// Where each of the marked content `ids` is drawn on a page (images, forms and paths), in one pass
/// over the page. What a sequence draws counts for every sequence of `ids` around it too. Content a
/// form XObject holds (an id with a stream) is found by following the form's `Do` on the page, with
/// its `/Matrix` and the transformation in force there, through at most [`MAX_FORM_DEPTH`] forms
/// and the page's decode and form allowance.
pub(crate) fn content_bboxes(doc: &Document, page: &Dict, ids: &HashSet<ContentRef>) -> HashMap<ContentRef, [f64; 4]> {
    let res = sub_dict(doc, page, b"Resources");
    #[cfg(test)]
    crate::BOUNDS_PASSES.with(|c| c.set(c.get() + 1));
    let mut bounds =
        Bounds { doc, ids, in_forms: ids.iter().any(|(s, _)| s.is_some()), budget: DecodeBudget::page(), open: Vec::new(), out: HashMap::new() };
    // The page's content and its forms are decoded against the one allowance.
    let content = page_content_within(doc, page, &mut bounds.budget);
    bounds.walk(&content, &res, None, Matrix::IDENTITY, None);
    bounds.out
}

/// One pass gathering where marked content is drawn, into forms as well as on the page.
struct Bounds<'a> {
    doc: &'a Document,
    ids: &'a HashSet<ContentRef>,
    /// Whether any of `ids` is in a stream of its own, so forms are worth entering.
    in_forms: bool,
    budget: DecodeBudget,
    /// The forms being walked, outermost first: a form drawing itself isn't entered again.
    open: Vec<ObjRef>,
    out: HashMap<ContentRef, [f64; 4]>,
}

impl Bounds<'_> {
    /// Walk the content of `stream` (`None` for the page's), drawn with `base` as its starting
    /// transformation and clipped to `clip` (the enclosing forms' `/BBox`es).
    fn walk(&mut self, content: &[u8], res: &Dict, stream: Option<ObjRef>, base: Matrix, clip: Option<[f64; 4]>) {
        let doc = self.doc;
        let xobjects = sub_dict(doc, res, b"XObject");
        let props = sub_dict(doc, res, b"Properties");
        let mut ctm = vec![base];
        // The open marked-content sequences, and how many of them are one of `ids`.
        let mut marks: Vec<Mark> = Vec::new();
        let mut matching = 0usize;
        let mut path: Option<[f64; 4]> = None;
        for op in pdfcraft_content::parse(content).ops {
            crate::count_mark_reads(1);
            let inside = matching > 0;
            let top = ctm.last().copied().unwrap_or(base);
            match op.op.as_slice() {
                b"q" => ctm.push(top),
                b"Q" if ctm.len() > 1 => {
                    ctm.pop();
                }
                b"cm" => {
                    if let Some(m) = Matrix::from_operands(&op.operands)
                        && let Some(t) = ctm.last_mut()
                    {
                        *t = m.then(&top);
                    }
                }
                b"BMC" => marks.push(Mark { id: None, drawn: None }),
                b"BDC" => {
                    let id = bdc_mcid(doc, &props, &op).map(|n| (stream, n)).filter(|id| self.ids.contains(id));
                    matching += usize::from(id.is_some());
                    marks.push(Mark { id, drawn: None });
                }
                b"EMC" => close(&mut marks, &mut matching, &mut self.out),
                b"m" | b"l" => {
                    if let Some([x, y]) = op.nums::<2>() {
                        let (x, y) = top.apply(x, y);
                        path = Some(union(path, [x, y, x, y]));
                    }
                }
                b"v" | b"y" => {
                    if let Some([x1, y1, x2, y2]) = op.nums::<4>() {
                        for (x, y) in [(x1, y1), (x2, y2)] {
                            let (x, y) = top.apply(x, y);
                            path = Some(union(path, [x, y, x, y]));
                        }
                    }
                }
                b"c" => {
                    if let Some([x1, y1, x2, y2, x3, y3]) = op.nums::<6>() {
                        for (x, y) in [(x1, y1), (x2, y2), (x3, y3)] {
                            let (x, y) = top.apply(x, y);
                            path = Some(union(path, [x, y, x, y]));
                        }
                    }
                }
                b"re" => {
                    if let Some([x, y, w, h]) = op.nums::<4>()
                        && let Some(b) = intersect(top.bbox([x, y, x + w, y + h]), clip)
                    {
                        path = Some(union(path, b));
                    }
                }
                b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"n" => {
                    if let Some(b) = path.take()
                        && inside
                        && !matches!(op.op.as_slice(), b"n")
                    {
                        draw(&mut marks, b, clip);
                    }
                }
                b"Do" => {
                    if inside && let Some(unit) = xobject_bbox(doc, &xobjects, &op, &top) {
                        draw(&mut marks, unit, clip);
                    }
                    self.enter(&xobjects, &op, &top, res, clip);
                }
                b"BI" if inside => draw(&mut marks, top.bbox([0.0, 0.0, 1.0, 1.0]), clip),
                _ => {}
            }
        }
        while !marks.is_empty() {
            close(&mut marks, &mut matching, &mut self.out);
        }
    }

    /// Walk the form a `Do` draws, when marked content asked for may be in a form. A form without
    /// `/Resources` takes those of the content drawing it, and its `/BBox` clips everything inside it.
    fn enter(&mut self, xobjects: &Dict, op: &pdfcraft_content::Op, top: &Matrix, res: &Dict, clip: Option<[f64; 4]>) {
        if !self.in_forms || self.open.len() >= MAX_FORM_DEPTH {
            return;
        }
        let Some(r) = op.name(0).and_then(|n| xobjects.get(n)).and_then(Object::as_ref) else { return };
        if self.open.contains(&r) {
            return;
        }
        let target = self.doc.get(r);
        let Object::Stream(s) = &*target else { return };
        if s.dict.name(b"Subtype") != Some(b"Form") || !self.budget.enter_form() {
            return;
        }
        let m = Matrix::from_operands(s.dict.get(b"Matrix").and_then(|m| m.as_array()).map(Vec::as_slice).unwrap_or(&[])).unwrap_or(Matrix::IDENTITY);
        let clip = match form_bbox(&s.dict, &m, top) {
            Some(bb) => match intersect(bb, clip) {
                Some(c) => Some(c),
                None => return,
            },
            None => clip,
        };
        // Through the document, so a `/DecodeParms` given by reference is read.
        let Ok((data, _)) = self.budget.decode_with_damage(self.doc, s, usize::MAX) else { return };
        let form_res = match s.dict.get(b"Resources") {
            Some(_) => sub_dict(self.doc, &s.dict, b"Resources"),
            None => res.clone(),
        };
        self.open.push(r);
        self.walk(&data, &form_res, Some(r), m.then(top), clip);
        self.open.pop();
    }
}

/// Bytes of document strings one listing (figures, tags, a tag's content) decodes and keeps in all.
/// Many elements can name one large indirect string, and each would otherwise get a copy of it.
pub(crate) const MAX_LISTED_TEXT: usize = 32 << 20;

/// What is left of [`MAX_LISTED_TEXT`], and whether anything was left out for it.
pub(crate) struct TextBudget {
    left: usize,
    /// Whether the last [`Self::text`] or [`Self::string`] dropped its text for the allowance
    /// rather than finding none: what lets `tags` say an `alt` is not shown, not absent.
    refused: bool,
}

impl TextBudget {
    pub(crate) fn new() -> Self {
        TextBudget { left: MAX_LISTED_TEXT, refused: false }
    }

    /// Spend `n` bytes: `false`, spending nothing, when they don't fit, so one read that is too
    /// large leaves the allowance for the smaller ones after it.
    pub(crate) fn charge(&mut self, n: usize) -> bool {
        let fits = n <= self.left;
        if fits {
            self.left -= n;
        }
        fits
    }

    /// Whether the last read dropped its text for the allowance (rather than there being none).
    pub(crate) fn refused(&self) -> bool {
        self.refused
    }

    /// The text of the string `key` holds, charged by the longer of its raw and decoded sizes
    /// (nothing is decoded unless its worst case, three bytes per raw byte, fits). `None` past the
    /// allowance.
    pub(crate) fn text(&mut self, doc: &Document, d: &Dict, key: &[u8]) -> Option<String> {
        self.refused = false;
        let o = doc.resolve(d.get(key)?);
        let text = o.as_string()?;
        self.string(text)
    }

    /// [`Self::text`] for a string already in hand.
    pub(crate) fn string(&mut self, s: &PdfString) -> Option<String> {
        // A text string decodes to at most three bytes per raw byte, so one whose worst case does
        // not fit is refused before it is decoded (and not decoded again for each element naming
        // it); a decode that happens always fits its charge.
        if s.bytes.len().saturating_mul(3) > self.left {
            self.refused = true;
            return None;
        }
        let text = s.to_text();
        let fits = self.charge(text.len().max(s.bytes.len()));
        self.refused = !fits;
        fits.then_some(text)
    }

    /// [`Self::string`] for a name in hand: its lossy UTF-8 text, at most three bytes per raw byte.
    pub(crate) fn name(&mut self, n: &[u8]) -> Option<String> {
        if n.len().saturating_mul(3) > self.left {
            self.refused = true;
            return None;
        }
        let text = String::from_utf8_lossy(n).into_owned();
        let fits = self.charge(text.len().max(n.len()));
        self.refused = !fits;
        fits.then_some(text)
    }
}

/// The figures, in document order.
pub fn figures(doc: &Document) -> Vec<Figure> {
    figure_listing(doc).items
}

/// The figures, in document order, and whether the structure tree was too large to read whole.
pub fn figure_listing(doc: &Document) -> Listing<Figure> {
    let Some(root) = tree_root(doc) else { return Listing { items: Vec::new(), truncated: false } };
    let role_map = root.get(b"RoleMap").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let pages = pdfcraft_model::pages(doc);
    let index: HashMap<ObjRef, usize> = pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    let mut streams: HashMap<ObjRef, HashSet<ObjRef>> = HashMap::new();
    let walked = elements(doc);
    let truncated = walked.truncated;
    let figures: Vec<(Element, Option<usize>, Vec<ContentRef>)> = walked
        .list
        .into_iter()
        .filter(|e| e.dict.name(b"S").is_some_and(|s| standard(doc, &role_map, s) == b"Figure"))
        .map(|e| {
            let marks = mcids(doc, &e.dict, e.page, &pages, &mut streams);
            // The first mark on a page of the document: an MCR whose `/Pg` names no page must not
            // take the figure's page, and the marks on the element's own page, from it.
            let pg = marks.iter().find_map(|(p, _)| p.filter(|p| index.contains_key(p))).or(e.page);
            let page = pg.and_then(|p| index.get(&p).copied());
            let owned = marks.into_iter().filter(|(p, _)| *p == pg).map(|(_, id)| id).collect();
            (e, page, owned)
        })
        .collect();
    let mut wanted: HashMap<usize, HashSet<ContentRef>> = HashMap::new();
    for (_, page, owned) in &figures {
        if let Some(p) = page {
            wanted.entry(*p).or_default().extend(owned.iter().copied());
        }
    }
    let bounds: HashMap<usize, HashMap<ContentRef, [f64; 4]>> =
        wanted.into_iter().filter_map(|(p, ids)| Some((p, content_bboxes(doc, &pages.get(p)?.dict, &ids)))).collect();
    let mut text = TextBudget::new();
    let items = figures
        .into_iter()
        .map(|(e, page, owned)| {
            let alt = text.text(doc, &e.dict, b"Alt");
            let alt_left_out = text.refused();
            let on_page = page.and_then(|p| bounds.get(&p));
            let bbox = on_page.and_then(|b| owned.iter().filter_map(|id| b.get(id)).fold(None, |acc, b| Some(union(acc, *b))));
            Figure { obj: e.object, page, alt, bbox, truncated: alt_left_out }
        })
        .collect();
    Listing { items, truncated }
}

fn check_figure(doc: &Document, obj: ObjRef) -> Result<Dict, AltError> {
    let root = tree_root(doc).ok_or(AltError::Untagged)?;
    let role_map = root.get(b"RoleMap").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let d = doc.get(obj).as_dict().cloned().ok_or(AltError::NotAFigure(obj.num))?;
    match d.name(b"S") {
        Some(s) if standard(doc, &role_map, s) == b"Figure" => Ok(d),
        _ => Err(AltError::NotAFigure(obj.num)),
    }
}

/// Set (or, with `None` or blank text, remove) a figure's alternate text.
pub fn set_alt(doc: &mut Document, obj: ObjRef, alt: Option<&str>) -> Result<(), AltError> {
    check_figure(doc, obj)?;
    let alt = alt.map(str::trim).filter(|a| !a.is_empty());
    doc.update_dict(obj, |d| match alt {
        Some(a) => d.set(b"Alt".to_vec(), Object::String(PdfString::text(a))),
        None => {
            d.remove(b"Alt");
        }
    })?;
    Ok(())
}

/// The page's content entries: one stream, or the elements of a contents array.
fn content_entries(doc: &Document, page: &Dict) -> Vec<Object> {
    let Some(c) = page.get(b"Contents") else { return Vec::new() };
    match &*doc.resolve(c) {
        Object::Array(a) => a.clone(),
        Object::Stream(_) => vec![c.clone()],
        _ => Vec::new(),
    }
}

/// How much of a content stream decoded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Read {
    Whole,
    /// Damaged partway: the data is what decoded before the damage. What follows it is unknown,
    /// the syntax the later streams start in too.
    Damaged,
    /// Not at all (a filter this reader lacks, say): the data is empty.
    Unread,
}

/// A `/Contents` entry and, for a stream, the stream, its decoded data and how much of it decoded.
pub(crate) type DecodedStream = (Object, Option<(Stream, Vec<u8>, Read)>);

/// Decode the page's content streams within the page decode budget. `None` when a stream is
/// rejected because the budget is exhausted.
pub(crate) fn decode_page_streams(doc: &Document, page: &Dict) -> Option<Vec<DecodedStream>> {
    let entries = content_entries(doc, page);
    let mut streams = Vec::with_capacity(entries.len());
    let mut budget = DecodeBudget::page();
    for entry in entries {
        let decoded = match &*doc.resolve(&entry) {
            Object::Stream(s) => {
                let (data, read) = match budget.decode_with_damage(doc, s, usize::MAX) {
                    Ok((data, damaged)) => (data, if damaged { Read::Damaged } else { Read::Whole }),
                    // Content past the budget may hold more of the tag: editing the rest
                    // would leave that part marked as a tag the tree no longer has.
                    Err(_) if budget.exhausted() => return None,
                    Err(_) => (Vec::new(), Read::Unread),
                };
                Some((s.clone(), data, read))
            }
            _ => None,
        };
        streams.push((entry, decoded));
    }
    Some(streams)
}

fn marked_id(doc: &Document, props: &Dict, op: &pdfcraft_content::Op, ids: &HashSet<i64>) -> Option<i64> {
    (op.op == b"BDC").then(|| bdc_mcid(doc, props, op)).flatten().filter(|n| ids.contains(n))
}

/// Point the MCR `item` at the stream that now holds the content of the one it names, when that
/// stream was replaced on `page` (`el_page` is the enclosing element's page).
fn remap_stm_item(
    doc: &mut Document,
    item: &mut Object,
    el_page: Option<ObjRef>,
    page: ObjRef,
    new_of: &impl Fn(ObjRef) -> Option<ObjRef>,
) -> Result<bool, pdfcraft_cos::CosError> {
    let target = match item {
        Object::Ref(r) => {
            let Some(d) = doc.get(*r).as_dict().cloned() else { return Ok(false) };
            if d.get(b"Pg").and_then(Object::as_ref).or(el_page) != Some(page) {
                return Ok(false);
            }
            let Some(new) = d.get(b"Stm").and_then(Object::as_ref).and_then(new_of) else {
                return Ok(false);
            };
            doc.update_dict(*r, |d| {
                d.set(b"Stm".to_vec(), Object::Ref(new));
            })?;
            return Ok(true);
        }
        Object::Dict(d) => d,
        _ => return Ok(false),
    };
    if target.get(b"Pg").and_then(Object::as_ref).or(el_page) != Some(page) {
        return Ok(false);
    }
    let Some(new) = target.get(b"Stm").and_then(Object::as_ref).and_then(new_of) else { return Ok(false) };
    target.set(b"Stm".to_vec(), Object::Ref(new));
    Ok(true)
}

/// Point every MCR on `page` that names a replaced stream at the stream that now holds its
/// content. The page's `/Contents` no longer names the old stream, so without this a later
/// operation would take that content for a form's and rewrite a stream nothing draws.
fn remap_stms(doc: &mut Document, page: ObjRef, replaced: &[(ObjRef, ObjRef)]) -> Result<(), pdfcraft_cos::CosError> {
    if replaced.is_empty() {
        return Ok(());
    }
    let new_of = |old: ObjRef| replaced.iter().find(|(o, _)| *o == old).map(|(_, new)| *new);
    for element in elements(doc).list {
        let Some(k) = element.dict.get(b"K").cloned() else { continue };
        if let Object::Ref(r) = k
            && let Some(mut items) = doc.get(r).as_array().cloned()
        {
            // An indirect `/K` array is a container: update its MCRs in place.
            let mut changed = false;
            for item in &mut items {
                changed |= remap_stm_item(doc, item, element.page, page, &new_of)?;
            }
            if changed {
                doc.set_existing(r, Object::Array(items))?;
            }
            continue;
        }
        let array = matches!(k, Object::Array(_));
        let mut items = match k {
            Object::Array(items) => items,
            one => vec![one],
        };
        let mut changed = false;
        for item in &mut items {
            changed |= remap_stm_item(doc, item, element.page, page, &new_of)?;
        }
        if changed {
            let k = if array {
                Object::Array(items)
            } else {
                match items.as_slice() {
                    [one] => one.clone(),
                    _ => Object::Null,
                }
            };
            doc.update_dict(element.object, |d| d.set(b"K".to_vec(), k))?;
        }
    }
    Ok(())
}

/// What all pages and forms rewritten in one artifact operation may decode and keep: a tag can
/// reference many pages, so the per-page decode budget alone would let one edit retain a plan for
/// every page.
const MAX_REWRITE_BYTES: usize = 128 * 1024 * 1024;

/// A `/Contents` entry and, when the stream changes, its dictionary and spliced bytes.
type PlannedEntry = (Object, Option<(Dict, Vec<u8>)>);

/// What planning an artifact rewrite of one page's content streams found.
enum PageArtifact<'a> {
    /// The page and the planned rewrite of each `/Contents` entry.
    Ready(&'a pdfcraft_model::Page, Vec<PlannedEntry>),
    /// None of the content is on the page, or with `require_all` not all of it.
    NotFound,
    /// Some of it is, or may be, in a stream damaged partway or one that doesn't decode, neither of
    /// which can be rewritten without losing what wasn't read, or after the damage.
    Damaged,
    /// Decoding the page's streams took more than a page's allowance, or the operation's allowance.
    TooLarge,
}

/// Plan turning the tag's marked-content blocks on `page` into artifacts, without changing the
/// document. With `require_all`, every id in `ids` must appear on the page. `spent` counts the
/// bytes decoded and retained across the whole operation, bounded by [`MAX_REWRITE_BYTES`].
fn artifact_page<'a>(doc: &Document, page: &'a pdfcraft_model::Page, ids: &HashSet<i64>, require_all: bool, spent: &mut usize) -> PageArtifact<'a> {
    let Some(streams) = decode_page_streams(doc, &page.dict) else { return PageArtifact::TooLarge };
    let decoded_bytes: usize = streams.iter().filter_map(|(_, s)| s.as_ref().map(|(_, bytes, _)| bytes.len())).sum();
    if spent.saturating_add(decoded_bytes) > MAX_REWRITE_BYTES {
        return PageArtifact::TooLarge;
    }
    let props = page_properties(doc, &page.dict);
    // The pieces are the streams, in order.
    let decoded: Vec<&[u8]> = streams.iter().filter_map(|(_, s)| s.as_ref().map(|(_, bytes, _)| bytes.as_slice())).collect();
    let read: Vec<Read> = streams.iter().filter_map(|(_, s)| s.as_ref().map(|(_, _, read)| *read)).collect();
    let damage = read.iter().position(|r| *r == Read::Damaged);
    let pieces = pdfcraft_content::Pieces::join(&decoded);
    let mut found = HashSet::new();
    let mut edits = Vec::new();
    for op in pieces.parse().ops {
        if let Some(id) = marked_id(doc, &props, &op, ids) {
            // What follows the damage is unknown: a string or comment the damage left open runs
            // on into the next stream, so what reads as an operator after it may not be one. An
            // operator whose operands start before a stream not read whole and whose keyword comes
            // after it takes them from around what wasn't read: that stream may end them itself.
            let (first, last) = pieces.pieces_of(&op);
            if damage.is_some_and(|d| last > d) || read.get(first..last).is_some_and(|r| r.iter().any(|r| *r != Read::Whole)) {
                return PageArtifact::Damaged;
            }
            found.insert(id);
            edits.push((op.span, b"/Artifact BMC".to_vec()));
        }
    }
    // Content not found may be past the damage, or in a stream that doesn't decode: whether it
    // is on the page isn't known.
    if found != *ids && read.iter().any(|r| *r != Read::Whole) {
        return PageArtifact::Damaged;
    }
    if if require_all { found != *ids } else { found.is_empty() } {
        return PageArtifact::NotFound;
    }
    let spliced = pieces.splice(edits);
    if read.iter().zip(&decoded).zip(&spliced).any(|((read, old), new)| *read != Read::Whole && *old != new.as_slice()) {
        return PageArtifact::Damaged;
    }
    let mut spliced = spliced.into_iter();
    let mut entries = Vec::with_capacity(streams.len());
    let mut retained = 0usize;
    for (entry, stream) in streams {
        let Some((stream, old, _)) = stream else {
            entries.push((entry, None));
            continue;
        };
        let Some(new) = spliced.next() else {
            entries.push((entry, None));
            continue;
        };
        if new == old {
            entries.push((entry, None));
            continue;
        }
        retained = retained.saturating_add(new.len());
        entries.push((entry, Some((stream.dict, new))));
    }
    *spent = spent.saturating_add(decoded_bytes).saturating_add(retained);
    if *spent > MAX_REWRITE_BYTES {
        return PageArtifact::TooLarge;
    }
    PageArtifact::Ready(page, entries)
}

/// Point the page at its content streams with `spliced` as their data, one entry per decoded
/// stream: a stream whose data changes becomes a new object, and every other entry stays.
pub(crate) fn write_streams(
    doc: &mut Document,
    page: ObjRef,
    streams: Vec<DecodedStream>,
    spliced: Vec<Vec<u8>>,
) -> Result<(), pdfcraft_cos::CosError> {
    let mut spliced = spliced.into_iter();
    let mut next = Vec::with_capacity(streams.len());
    for (entry, stream) in streams {
        let Some((stream, old, _)) = stream else {
            next.push(entry);
            continue;
        };
        let Some(new) = spliced.next() else {
            next.push(entry);
            continue;
        };
        if new == old {
            next.push(entry);
            continue;
        }
        let mut dict = stream.dict;
        dict.remove(b"Length");
        dict.remove(b"Filter");
        dict.remove(b"DecodeParms");
        let stream = Object::Stream(Stream::flate(dict, &new));
        // Splicing depends on this occurrence's neighbours. The original stream may also
        // appear elsewhere in this array or on another page, where it must stay unchanged.
        next.push(Object::Ref(doc.add(stream)));
    }
    let contents = match next.as_slice() {
        [one] => one.clone(),
        _ => Object::Array(next),
    };
    doc.update_dict(page, |p| p.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Write a planned page artifact rewrite, rewriting only the streams that contain the tag's
/// marked content. Other content streams, and unknown entries on a rewritten stream, stay.
fn write_page(doc: &mut Document, page: &pdfcraft_model::Page, entries: Vec<PlannedEntry>) -> Result<(), pdfcraft_cos::CosError> {
    let mut next = Vec::with_capacity(entries.len());
    let mut replaced = Vec::new();
    for (entry, changed) in entries {
        let Some((mut dict, new)) = changed else {
            next.push(entry);
            continue;
        };
        dict.remove(b"Length");
        dict.remove(b"Filter");
        dict.remove(b"DecodeParms");
        let stream = Object::Stream(Stream::flate(dict, &new));
        // Splicing depends on this occurrence's neighbours. The original stream may also
        // appear elsewhere in this array or on another page, where it must stay unchanged.
        let replacement = doc.add(stream);
        if let Some(old) = entry.as_ref() {
            replaced.push((old, replacement));
        }
        next.push(Object::Ref(replacement));
    }
    let contents = match next.as_slice() {
        [one] => one.clone(),
        _ => Object::Array(next),
    };
    doc.update_dict(page.obj, |p| p.set(b"Contents".to_vec(), contents))?;
    // An MCR may name the stream that was just replaced: point it at the stream that now holds
    // that content, so a later operation finds the content the page draws.
    remap_stms(doc, page.obj, &replaced)?;
    Ok(())
}

/// The marked-content ids an element owns in one page's content, or in one form XObject stream
/// (with the page its MCRs gave it).
type PageMarks = (Option<ObjRef>, HashSet<i64>);
type FormMarks = (ObjRef, Option<ObjRef>, HashSet<i64>);

/// The marked content an element owns, split into the ids in each page's own content and, for each
/// other stream an MCR's `/Stm` names, the ids in that stream with the page its MCRs gave it
/// (in the order first referenced).
fn split_by_stream(owned: &[OwnedMark]) -> (Vec<PageMarks>, Vec<FormMarks>) {
    let mut pages: Vec<PageMarks> = Vec::new();
    let mut page_index: HashMap<Option<ObjRef>, usize> = HashMap::new();
    let mut forms: Vec<FormMarks> = Vec::new();
    let mut form_index: HashMap<ObjRef, usize> = HashMap::new();
    for (pg, (stream, id)) in owned {
        match stream {
            None => match page_index.get(pg).and_then(|i| pages.get_mut(*i)) {
                Some((_, ids)) => {
                    ids.insert(*id);
                }
                None => {
                    page_index.insert(*pg, pages.len());
                    pages.push((*pg, HashSet::from([*id])));
                }
            },
            Some(s) => match form_index.get(s).and_then(|i| forms.get_mut(*i)) {
                Some((_, form_pg, ids)) => {
                    *form_pg = form_pg.or(*pg);
                    ids.insert(*id);
                }
                None => {
                    form_index.insert(*s, forms.len());
                    forms.push((*s, *pg, HashSet::from([*id])));
                }
            },
        }
    }
    (pages, forms)
}

/// What making a tag's marked content in a form XObject an artifact would write.
enum FormArtifact {
    /// The form's new stream, and its `/StructParents` key, when it has one.
    Ready(Stream, Option<i64>),
    /// None of the content is in the form, or with `require_all` not all of it.
    NotFound,
    /// The form is damaged partway or doesn't decode: rewriting it would lose what wasn't read.
    Damaged,
    /// Decoding the form would take more than a page's allowance.
    TooLarge,
}

/// The stream `form` (which an MCR's `/Stm` names) with its marked content `ids` made artifacts,
/// without changing the document. Its named property lists are its own `/Resources`, or the
/// page's when it has none.
fn artifact_form(doc: &Document, form: ObjRef, page: Option<&Dict>, ids: &HashSet<i64>, require_all: bool, spent: &mut usize) -> FormArtifact {
    let target = doc.get(form);
    let Object::Stream(s) = &*target else { return FormArtifact::NotFound };
    let mut budget = DecodeBudget::page();
    let data = match budget.decode_with_damage(doc, s, usize::MAX) {
        Ok((data, false)) => data,
        Ok((_, true)) => return FormArtifact::Damaged,
        Err(_) if budget.exhausted() => return FormArtifact::TooLarge,
        Err(_) => return FormArtifact::Damaged,
    };
    if spent.saturating_add(data.len()) > MAX_REWRITE_BYTES {
        return FormArtifact::TooLarge;
    }
    let props = match s.dict.get(b"Resources") {
        Some(_) => sub_dict(doc, &sub_dict(doc, &s.dict, b"Resources"), b"Properties"),
        None => page.map(|p| page_properties(doc, p)).unwrap_or_default(),
    };
    let pieces = pdfcraft_content::Pieces::join(&[data.as_slice()]);
    let mut found = HashSet::new();
    let mut edits = Vec::new();
    for op in pieces.parse().ops {
        if let Some(id) = marked_id(doc, &props, &op, ids) {
            found.insert(id);
            edits.push((op.span, b"/Artifact BMC".to_vec()));
        }
    }
    if if require_all { found != *ids } else { found.is_empty() } {
        return FormArtifact::NotFound;
    }
    let Some(new) = pieces.splice(edits).into_iter().next() else { return FormArtifact::NotFound };
    *spent = spent.saturating_add(data.len()).saturating_add(new.len());
    if *spent > MAX_REWRITE_BYTES {
        return FormArtifact::TooLarge;
    }
    let mut dict = s.dict.clone();
    dict.remove(b"Length");
    dict.remove(b"Filter");
    dict.remove(b"DecodeParms");
    let key = s.dict.get(b"StructParents").and_then(|o| doc.resolve(o).as_int());
    FormArtifact::Ready(Stream::flate(dict, &new), key)
}

/// Plan the artifact rewrite of every form holding some of a tag's content. Nothing changes.
fn plan_forms(
    doc: &Document,
    pages: &[pdfcraft_model::Page],
    forms: &[FormMarks],
    require_all: bool,
    spent: &mut usize,
) -> Result<Vec<(ObjRef, Stream, Option<i64>)>, FormArtifact> {
    let mut ready = Vec::with_capacity(forms.len());
    for (form, pg, ids) in forms {
        let page = pg.and_then(|r| pages.iter().find(|p| p.obj == r)).map(|p| &p.dict);
        match artifact_form(doc, *form, page, ids, require_all, spent) {
            FormArtifact::Ready(stream, key) => ready.push((*form, stream, key)),
            FormArtifact::NotFound if !require_all => {}
            other => return Err(other),
        }
    }
    Ok(ready)
}

/// Write the planned form rewrites, each in place (the MCR names that object, wherever it is
/// drawn), and take `obj` out of each form's parent-tree entry.
fn write_forms(doc: &mut Document, ready: Vec<(ObjRef, Stream, Option<i64>)>, obj: ObjRef) -> Result<(), AltError> {
    for (form, stream, key) in ready {
        doc.set_existing(form, Object::Stream(stream))?;
        if let Some(key) = key {
            clear_parent_tree(doc, key, obj)?;
        }
    }
    Ok(())
}

/// Decorative figure: its marked content becomes an artifact, on the page and in any form XObject
/// an MCR's `/Stm` names, and the element leaves the structure tree (and the parent tree). Nothing
/// changes when some of it is in a stream that can't be rewritten whole, or when the figure has
/// structure children, annotation or object references, or invalid content references.
pub fn mark_decorative(doc: &mut Document, obj: ObjRef) -> Result<(), AltError> {
    let d = check_figure(doc, obj)?;
    let pages = pdfcraft_model::pages(doc);
    let pg = match d.get(b"Pg").and_then(Object::as_ref) {
        Some(pg) => Some(pg),
        None => {
            let walked = elements(doc);
            match walked.list.into_iter().find(|e| e.object == obj) {
                Some(e) => e.page,
                // Its page would be inherited from a tag the walk never reached; removing it
                // from the tree alone would leave its content pointing at it.
                None if walked.truncated => return Err(AltError::PastLimit(obj.num)),
                None => None,
            }
        }
    };
    let owned = mutation_mcids(doc, &d, pg, &pages).map_err(|error| match error {
        MutationContentError::HasChildren => AltError::HasChildren,
        MutationContentError::Unsupported => AltError::UnsupportedContent,
    })?;
    let (page_ids, forms) = split_by_stream(&owned);
    // Page content on no page of the document can't be changed, and retiring the figure would
    // leave it marked for a tag that no longer exists.
    if page_ids.iter().any(|(pg, _)| !pg.is_some_and(|r| pages.iter().any(|x| x.obj == r))) {
        return Err(AltError::UnsupportedContent);
    }
    let mut spent = 0usize;
    let forms = match plan_forms(doc, &pages, &forms, false, &mut spent) {
        Ok(ready) => ready,
        Err(FormArtifact::TooLarge) => return Err(AltError::TooLarge),
        Err(_) => return Err(AltError::Damaged),
    };
    let mut page_work = Vec::new();
    for (pg, ids) in page_ids {
        if let Some(page) = pg.and_then(|r| pages.iter().find(|x| x.obj == r)) {
            match artifact_page(doc, page, &ids, false, &mut spent) {
                PageArtifact::Ready(page, entries) => page_work.push((page, entries)),
                PageArtifact::NotFound => {}
                PageArtifact::TooLarge => return Err(AltError::TooLarge),
                PageArtifact::Damaged => return Err(AltError::Damaged),
            }
        }
    }
    for (page, entries) in page_work {
        write_page(doc, page, entries)?;
        // The parent tree no longer points those ids at the figure.
        if let Some(key) = page.dict.get(b"StructParents").and_then(|o| doc.resolve(o).as_int()) {
            clear_parent_tree(doc, key, obj)?;
        }
    }
    write_forms(doc, forms, obj)?;
    // Out of its parent's kids.
    if let Some(parent) = d.get(b"P").and_then(Object::as_ref) {
        let kids = doc.get(parent).as_dict().and_then(|p| p.get(b"K").cloned());
        let keep = |o: &Object| o.as_ref() != Some(obj);
        let new = match kids {
            Some(Object::Array(a)) => Some(Object::Array(a.into_iter().filter(keep).collect())),
            Some(Object::Ref(r)) if r == obj => Some(Object::Array(Vec::new())),
            _ => None,
        };
        if let Some(k) = new {
            doc.update_dict(parent, |p| p.set(b"K".to_vec(), k))?;
        }
    }
    Ok(())
}

/// Mark a leaf structure tag's directly owned marked content as an artifact.
///
/// This deliberately refuses a tag with child structure elements. Converting a parent would
/// otherwise silently discard semantic descendants. Annotation or object references and invalid
/// content references also refuse before the document changes, as does a missing, ambiguous or
/// mismatched parent. Content a form XObject holds (an MCR's `/Stm`) is changed in that form. The
/// visible content is preserved: each
/// matching marked-content sequence changes from `BDC` with an MCID to `/Artifact BMC`.
pub fn mark_tag_artifact(doc: &mut Document, obj: ObjRef) -> Result<(), ArtifactError> {
    tree_root(doc).ok_or(ArtifactError::Untagged)?;
    let elements = elements(doc);
    let Some(element) = elements.list.iter().find(|e| e.object == obj) else {
        return Err(if elements.truncated { ArtifactError::PastLimit(obj.num) } else { ArtifactError::NotATag(obj.num) });
    };
    let pages = pdfcraft_model::pages(doc);
    let owned = mutation_mcids(doc, &element.dict, element.page, &pages).map_err(|error| match error {
        MutationContentError::HasChildren => ArtifactError::HasChildren,
        MutationContentError::Unsupported => ArtifactError::UnsupportedContent,
    })?;
    if owned.is_empty() {
        return Err(ArtifactError::NoMarkedContent);
    }
    let parent = element.dict.get(b"P").and_then(Object::as_ref).ok_or(ArtifactError::NoParent)?;
    replacement_kids(doc, parent, obj)?;
    // The `/P` the tag names must be the parent it was reached from (or the structure root),
    // checked before any content changes.
    let reachable_parent = element
        .parent
        .or_else(|| doc.root().and_then(|catalog| doc.get(catalog).as_dict().and_then(|dict| dict.get(b"StructTreeRoot").and_then(Object::as_ref))));
    if reachable_parent != Some(parent) {
        return Err(ArtifactError::NoParent);
    }
    // Content in a page's own streams needs that page; content in a form only the form.
    let (page_ids, forms) = split_by_stream(&owned);
    let mut spent = 0usize;
    let mut page_work = Vec::with_capacity(page_ids.len());
    for (pg, ids) in page_ids {
        let page = pg.and_then(|r| pages.iter().find(|page| page.obj == r)).ok_or(ArtifactError::NoPage)?;
        match artifact_page(doc, page, &ids, true, &mut spent) {
            PageArtifact::Ready(page, entries) => page_work.push((page, entries)),
            PageArtifact::NotFound => return Err(ArtifactError::ContentNotFound),
            PageArtifact::TooLarge => return Err(ArtifactError::TooLarge),
            PageArtifact::Damaged => return Err(ArtifactError::Damaged),
        }
    }
    // Every form is checked before anything is written, so a form missing some of the content, or
    // one that can't be rewritten whole, leaves the document as it was.
    let forms = match plan_forms(doc, &pages, &forms, true, &mut spent) {
        Ok(ready) => ready,
        Err(FormArtifact::TooLarge) => return Err(ArtifactError::TooLarge),
        Err(FormArtifact::Damaged) => return Err(ArtifactError::Damaged),
        Err(_) => return Err(ArtifactError::ContentNotFound),
    };
    for (page, entries) in page_work {
        write_page(doc, page, entries)?;
        if let Some(key) = page.dict.get(b"StructParents").and_then(|o| doc.resolve(o).as_int()) {
            clear_parent_tree(doc, key, obj).map_err(|e| ArtifactError::ParentTree(e.to_string()))?;
        }
    }
    write_forms(doc, forms, obj).map_err(|e| ArtifactError::ParentTree(e.to_string()))?;
    let replacement = replacement_kids(doc, parent, obj)?;
    doc.update_dict(parent, |p| p.set(b"K".to_vec(), replacement))?;
    // Keep the retired object valid if another object holds an out-of-tree reference to it.
    doc.update_dict(obj, |d| {
        d.remove(b"P");
    })?;
    Ok(())
}

fn replacement_kids(doc: &Document, parent: ObjRef, obj: ObjRef) -> Result<Object, ArtifactError> {
    let kids = doc.get(parent).as_dict().and_then(|p| p.get(b"K").cloned()).ok_or(ArtifactError::NoParent)?;
    match kids {
        Object::Array(items) => {
            if items.iter().filter(|item| item.as_ref() == Some(obj)).count() != 1 {
                return Err(ArtifactError::AmbiguousParent);
            }
            Ok(Object::Array(items.into_iter().filter(|item| item.as_ref() != Some(obj)).collect()))
        }
        Object::Ref(r) if r == obj => Ok(Object::Array(Vec::new())),
        _ => Err(ArtifactError::NoParent),
    }
}

/// Replace `obj` by null in the parent-tree array of `key` (a page's or a form's `/StructParents`),
/// in a flat /Nums tree.
fn clear_parent_tree(doc: &mut Document, key: i64, obj: ObjRef) -> Result<(), AltError> {
    let Some(pt) = tree_root(doc).and_then(|r| r.get(b"ParentTree").and_then(Object::as_ref)) else { return Ok(()) };
    let Some(nums) = doc.get(pt).as_dict().and_then(|d| d.get(b"Nums").and_then(|n| n.as_array().cloned())) else { return Ok(()) };
    let mut nums = nums;
    // Whole pairs only: a trailing key without a value maps nothing, so it is left as it is.
    for [k, v] in nums.as_chunks_mut::<2>().0 {
        if k.as_int() == Some(key) {
            match &*v {
                // The entry is the element itself rather than an array of them.
                Object::Ref(r) if *r == obj => *v = Object::Null,
                Object::Array(a) => *v = Object::Array(a.iter().map(|x| if x.as_ref() == Some(obj) { Object::Null } else { x.clone() }).collect()),
                Object::Ref(r) => {
                    if let Some(a) = doc.get(*r).as_array().cloned() {
                        let a: Vec<Object> = a.iter().map(|x| if x.as_ref() == Some(obj) { Object::Null } else { x.clone() }).collect();
                        doc.set_existing(*r, Object::Array(a))?;
                    }
                }
                _ => {}
            }
        }
    }
    doc.update_dict(pt, |d| d.set(b"Nums".to_vec(), Object::Array(nums)))?;
    Ok(())
}
