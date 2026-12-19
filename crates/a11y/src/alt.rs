//! Add alternate text: the document's figures one by one, their alternate text, and marking a
//! figure as decorative (its content becomes an artifact and its tag goes away).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum AltError {
    #[error("the document has no tags")]
    Untagged,
    #[error("object {0} is not a figure")]
    NotAFigure(u32),
    #[error("the tag has child structure elements; mark a leaf tag instead")]
    HasChildren,
    #[error("this action does not support form streams, annotation or object references, other pages or invalid content references")]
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
    #[error("this action does not support form streams, annotation or object references, other pages or invalid content references")]
    UnsupportedContent,
    #[error("the tag has no page")]
    NoPage,
    #[error("the tag's marked content was not found on its page")]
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

/// A resolved role borrows direct names or holds the cached indirect object alive.
pub(crate) enum RoleName<'a> {
    Borrowed(&'a [u8]),
    Indirect(Arc<Object>),
}

impl AsRef<[u8]> for RoleName<'_> {
    /// Borrow the resolved role name without copying direct bytes or the cached indirect object.
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Borrowed(name) => name,
            Self::Indirect(object) => object.as_name().unwrap_or_default(),
        }
    }
}

/// Resolve at most twelve aliases, without copying names or malformed direct values.
pub(crate) fn standard<'a>(doc: &Document, role_map: &'a Dict, s: &'a [u8]) -> RoleName<'a> {
    let mut t = RoleName::Borrowed(s);
    for _ in 0..12 {
        if crate::structure::is_standard(t.as_ref()) {
            break;
        }
        let next = match role_map.get(t.as_ref()) {
            Some(Object::Name(name)) => RoleName::Borrowed(name),
            Some(Object::Ref(reference)) => {
                let object = doc.get(*reference);
                if object.as_name().is_none() {
                    break;
                }
                RoleName::Indirect(object)
            }
            _ => break,
        };
        if next.as_ref() == t.as_ref() {
            break;
        }
        t = next;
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

/// The marked-content ids an element owns directly.
fn mcids(doc: &Document, d: &Dict) -> Vec<i64> {
    let mut out = Vec::new();
    let mut push = |o: &Object| match &*doc.resolve(o) {
        Object::Int(n) => out.push(*n),
        Object::Dict(m) if m.name(b"Type") == Some(b"MCR") => {
            if let Some(n) = m.get(b"MCID").and_then(Object::as_int) {
                out.push(n)
            }
        }
        _ => {}
    };
    match d.get(b"K") {
        Some(Object::Array(a)) => a.iter().for_each(&mut push),
        Some(o) => push(o),
        None => {}
    }
    out
}

/// Validation for the page-only destructive actions. Readout keeps its existing MCID reader.
enum MutationContentError {
    HasChildren,
    Unsupported,
}

fn mutation_mcids(doc: &Document, tag: &Dict, page: Option<ObjRef>) -> Result<HashSet<i64>, MutationContentError> {
    fn visit(
        doc: &Document,
        item: &Object,
        page: Option<ObjRef>,
        depth: usize,
        remaining: &mut usize,
        ancestors: &mut HashSet<ObjRef>,
        ids: &mut HashSet<i64>,
    ) -> Result<(), MutationContentError> {
        if depth > 64 || *remaining == 0 {
            return Err(MutationContentError::Unsupported);
        }
        *remaining -= 1;
        match item {
            Object::Int(id) if *id >= 0 => {
                ids.insert(*id);
            }
            Object::Array(items) => {
                for item in items {
                    visit(doc, item, page, depth + 1, remaining, ancestors, ids)?;
                }
            }
            Object::Ref(reference) => {
                if reference.generation != doc.generation(reference.num) || !ancestors.insert(*reference) {
                    return Err(MutationContentError::Unsupported);
                }
                let result = visit(doc, &doc.get(*reference), page, depth + 1, remaining, ancestors, ids);
                ancestors.remove(reference);
                result?;
            }
            Object::Dict(dict) => {
                if dict.contains(b"S") {
                    // Retiring a parent also removes descendants whose content was not checked.
                    return Err(MutationContentError::HasChildren);
                }
                // Presence matters: even a malformed stream qualifier must not become a page ID.
                // Never resolve these targets; this action does not support form streams.
                if dict.contains(b"Stm") || dict.contains(b"StmOwn") || dict.name(b"Type") != Some(b"MCR") {
                    return Err(MutationContentError::Unsupported);
                }
                if let Some(explicit_page) = dict.get(b"Pg") {
                    let explicit_page = explicit_page.as_ref().ok_or(MutationContentError::Unsupported)?;
                    if Some(explicit_page) != page {
                        return Err(MutationContentError::Unsupported);
                    }
                }
                let id = dict.get(b"MCID").and_then(Object::as_int).filter(|id| *id >= 0).ok_or(MutationContentError::Unsupported)?;
                ids.insert(id);
            }
            _ => return Err(MutationContentError::Unsupported),
        }
        Ok(())
    }

    let mut ids = HashSet::new();
    if let Some(kids) = tag.get(b"K") {
        visit(doc, kids, page, 0, &mut 4096, &mut HashSet::new(), &mut ids)?;
    }
    Ok(ids)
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

/// An open marked-content sequence while bounds are gathered: its id, when it is one of those asked
/// for, and the bounds of what has been drawn in it so far.
struct Mark {
    id: Option<i64>,
    drawn: Option<[f64; 4]>,
}

/// Adds `b` to what the innermost open sequence has drawn.
fn draw(marks: &mut [Mark], b: [f64; 4]) {
    if let Some(m) = marks.last_mut() {
        m.drawn = Some(union(m.drawn, b));
    }
}

/// Closes the innermost open sequence: what it drew counts for its id and for the sequence around it.
fn close(marks: &mut Vec<Mark>, matching: &mut usize, out: &mut HashMap<i64, [f64; 4]>) {
    let Some(m) = marks.pop() else { return };
    if m.id.is_some() {
        *matching = matching.saturating_sub(1);
    }
    let Some(b) = m.drawn else { return };
    if let Some(id) = m.id {
        let e = out.entry(id).or_insert(b);
        *e = union(Some(*e), b);
    }
    draw(marks, b);
}

/// The page-space box a `Do` operator paints: a form's transformed `/BBox`, or the unit square for an image.
/// `None` when the operand is not a resolvable XObject or the form's box is malformed.
fn xobject_bbox(doc: &Document, xobjects: &Dict, op: &pdfcraft_content::Op, top: &Matrix) -> Option<[f64; 4]> {
    let r = op.name(0).and_then(|n| xobjects.get(n)).and_then(Object::as_ref)?;
    Some(match &*doc.get(r) {
        Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form") => {
            let bb: Vec<f64> =
                s.dict.get(b"BBox").and_then(|b| b.as_array().map(|a| a.iter().filter_map(Object::as_f64).collect())).unwrap_or_default();
            let m = Matrix::from_operands(s.dict.get(b"Matrix").and_then(|m| m.as_array()).map(Vec::as_slice).unwrap_or(&[]))
                .unwrap_or(Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
            match bb[..] {
                [a, b, c, d] => m.then(top).bbox([a, b, c, d]),
                _ => return None,
            }
        }
        _ => top.bbox([0.0, 0.0, 1.0, 1.0]),
    })
}

/// Where each of the marked content `ids` is drawn on a page (images, forms and paths), in one pass
/// over the page. What a sequence draws counts for every sequence of `ids` around it too.
pub(crate) fn content_bboxes(doc: &Document, page: &Dict, ids: &HashSet<i64>) -> HashMap<i64, [f64; 4]> {
    let res = page.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let xobjects = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
    let props = page_properties(doc, page);
    #[cfg(test)]
    crate::BOUNDS_PASSES.with(|c| c.set(c.get() + 1));
    let mut ctm = vec![Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])];
    // The open marked-content sequences, and how many of them are one of `ids`.
    let mut marks: Vec<Mark> = Vec::new();
    let mut matching = 0usize;
    let mut out = HashMap::new();
    let mut path: Vec<(f64, f64)> = Vec::new();
    for op in pdfcraft_content::parse(&page_content(doc, page)).ops {
        crate::count_mark_reads(1);
        let inside = matching > 0;
        let top = ctm.last().copied().unwrap_or(Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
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
                let id = bdc_mcid(doc, &props, &op).filter(|n| ids.contains(n));
                matching += usize::from(id.is_some());
                marks.push(Mark { id, drawn: None });
            }
            b"EMC" => close(&mut marks, &mut matching, &mut out),
            b"m" | b"l" => {
                if let Some([x, y]) = op.nums::<2>() {
                    path.push(top.apply(x, y));
                }
            }
            b"c" => {
                if let Some([_, _, _, _, x, y]) = op.nums::<6>() {
                    path.push(top.apply(x, y));
                }
            }
            b"re" => {
                if let Some([x, y, w, h]) = op.nums::<4>() {
                    let b = top.bbox([x, y, x + w, y + h]);
                    path.push((b[0], b[1]));
                    path.push((b[2], b[3]));
                }
            }
            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"n" => {
                if inside && !matches!(op.op.as_slice(), b"n") {
                    for (x, y) in &path {
                        draw(&mut marks, [*x, *y, *x, *y]);
                    }
                }
                path.clear();
            }
            b"Do" if inside => {
                let Some(unit) = xobject_bbox(doc, &xobjects, &op, &top) else { continue };
                draw(&mut marks, unit);
            }
            b"BI" if inside => draw(&mut marks, top.bbox([0.0, 0.0, 1.0, 1.0])),
            _ => {}
        }
    }
    while !marks.is_empty() {
        close(&mut marks, &mut matching, &mut out);
    }
    out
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
    let walked = elements(doc);
    let truncated = walked.truncated;
    let figures: Vec<(Element, Option<usize>)> = walked
        .list
        .into_iter()
        .filter(|e| e.dict.name(b"S").is_some_and(|s| standard(doc, &role_map, s).as_ref() == b"Figure"))
        .map(|e| {
            let page = e.page.and_then(|p| index.get(&p).copied());
            (e, page)
        })
        .collect();
    let mut wanted: HashMap<usize, HashSet<i64>> = HashMap::new();
    for (e, page) in &figures {
        if let Some(p) = page {
            wanted.entry(*p).or_default().extend(mcids(doc, &e.dict));
        }
    }
    let bounds: HashMap<usize, HashMap<i64, [f64; 4]>> =
        wanted.into_iter().filter_map(|(p, ids)| Some((p, content_bboxes(doc, &pages.get(p)?.dict, &ids)))).collect();
    let items = figures
        .into_iter()
        .map(|(e, page)| {
            let alt = e.dict.get(b"Alt").map(|o| doc.resolve(o)).and_then(|o| o.as_string().map(|s| s.to_text()));
            let on_page = page.and_then(|p| bounds.get(&p));
            let bbox = on_page.and_then(|b| mcids(doc, &e.dict).iter().filter_map(|id| b.get(id)).fold(None, |acc, b| Some(union(acc, *b))));
            Figure { obj: e.object, page, alt, bbox }
        })
        .collect();
    Listing { items, truncated }
}

/// Require a dictionary whose role resolves to Figure through the structure root's RoleMap.
fn check_figure(doc: &Document, obj: ObjRef) -> Result<Dict, AltError> {
    let root = tree_root(doc).ok_or(AltError::Untagged)?;
    let role_map = root.get(b"RoleMap").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let d = doc.get(obj).as_dict().cloned().ok_or(AltError::NotAFigure(obj.num))?;
    match d.name(b"S") {
        Some(s) if standard(doc, &role_map, s).as_ref() == b"Figure" => Ok(d),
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

/// What [`artifact_marked_content`] did.
#[derive(Debug, PartialEq)]
enum Marked {
    /// The streams holding the content were rewritten.
    Done,
    /// None of the content is on the page, or with `require_all` not all of it: nothing changed.
    NotFound,
    /// Some of it is, or may be, in a stream damaged partway or one that doesn't decode, neither of
    /// which can be rewritten without losing what wasn't read, or after the damage: nothing changed.
    Damaged,
}

/// Turn the tag's marked-content blocks into artifacts, rewriting only the streams that
/// contain them. Other content streams, and unknown entries on a rewritten stream, stay.
/// With `require_all`, every id in `ids` must appear on the page before any stream is rewritten.
fn artifact_marked_content(
    doc: &mut Document,
    page: &pdfcraft_model::Page,
    streams: Vec<DecodedStream>,
    ids: &HashSet<i64>,
    require_all: bool,
) -> Result<Marked, pdfcraft_cos::CosError> {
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
                return Ok(Marked::Damaged);
            }
            found.insert(id);
            edits.push((op.span, b"/Artifact BMC".to_vec()));
        }
    }
    // Content not found may be past the damage, or in a stream that doesn't decode: whether it
    // is on the page isn't known.
    if found != *ids && read.iter().any(|r| *r != Read::Whole) {
        return Ok(Marked::Damaged);
    }
    if if require_all { found != *ids } else { found.is_empty() } {
        return Ok(Marked::NotFound);
    }
    let spliced = pieces.splice(edits);
    if read.iter().zip(&decoded).zip(&spliced).any(|((read, old), new)| *read != Read::Whole && *old != new.as_slice()) {
        return Ok(Marked::Damaged);
    }
    write_streams(doc, page.obj, streams, spliced)?;
    Ok(Marked::Done)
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

/// Decorative figure: its marked content on the page becomes an artifact, and the element
/// leaves the structure tree (and the parent tree). Form references and structure children refuse
/// before the document changes.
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
    let page = pg.and_then(|p| pages.iter().find(|page| page.obj == p));
    let ids = mutation_mcids(doc, &d, page.map(|page| page.obj)).map_err(|error| match error {
        MutationContentError::HasChildren => AltError::HasChildren,
        MutationContentError::Unsupported => AltError::UnsupportedContent,
    })?;
    if !ids.is_empty() && page.is_none() {
        return Err(AltError::UnsupportedContent);
    }
    if let Some(page) = page.filter(|_| !ids.is_empty()) {
        let streams = decode_page_streams(doc, &page.dict).ok_or(AltError::TooLarge)?;
        match artifact_marked_content(doc, page, streams, &ids, false)? {
            // The parent tree no longer points those ids at the figure.
            Marked::Done => {
                if let Some(key) = page.dict.get(b"StructParents").and_then(|o| doc.resolve(o).as_int()) {
                    clear_parent_tree(doc, key, obj)?;
                }
            }
            Marked::NotFound => {}
            Marked::Damaged => return Err(AltError::Damaged),
        }
    }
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
/// otherwise silently discard semantic descendants. Form references and invalid page ownership
/// also refuse before the document changes. A missing, ambiguous or mismatched parent also refuses before
/// mutation. The visible page content is preserved: each
/// matching marked-content sequence changes from `BDC` with an MCID to `/Artifact BMC`.
pub fn mark_tag_artifact(doc: &mut Document, obj: ObjRef) -> Result<(), ArtifactError> {
    tree_root(doc).ok_or(ArtifactError::Untagged)?;
    let elements = elements(doc);
    let Some(element) = elements.list.iter().find(|e| e.object == obj) else {
        return Err(if elements.truncated { ArtifactError::PastLimit(obj.num) } else { ArtifactError::NotATag(obj.num) });
    };
    let ids = mutation_mcids(doc, &element.dict, element.page).map_err(|error| match error {
        MutationContentError::HasChildren => ArtifactError::HasChildren,
        MutationContentError::Unsupported => ArtifactError::UnsupportedContent,
    })?;
    if ids.is_empty() {
        return Err(ArtifactError::NoMarkedContent);
    }
    let pages = pdfcraft_model::pages(doc);
    let page_ref = element.page.ok_or(ArtifactError::NoPage)?;
    let page = pages.iter().find(|page| page.obj == page_ref).ok_or(ArtifactError::NoPage)?;
    let parent = element.dict.get(b"P").and_then(Object::as_ref).ok_or(ArtifactError::NoParent)?;
    let replacement = replacement_kids(doc, parent, obj)?;
    // The `/P` the tag names must be the parent it was reached from (or the structure root),
    // checked before the page changes.
    let reachable_parent = element
        .parent
        .or_else(|| doc.root().and_then(|catalog| doc.get(catalog).as_dict().and_then(|dict| dict.get(b"StructTreeRoot").and_then(Object::as_ref))));
    if reachable_parent != Some(parent) {
        return Err(ArtifactError::NoParent);
    }
    let streams = decode_page_streams(doc, &page.dict).ok_or(ArtifactError::TooLarge)?;
    match artifact_marked_content(doc, page, streams, &ids, true)? {
        Marked::Done => {}
        Marked::NotFound => return Err(ArtifactError::ContentNotFound),
        Marked::Damaged => return Err(ArtifactError::Damaged),
    }
    if let Some(key) = page.dict.get(b"StructParents").and_then(|o| doc.resolve(o).as_int()) {
        clear_parent_tree(doc, key, obj).map_err(|e| ArtifactError::ParentTree(e.to_string()))?;
    }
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

/// Replace `obj` by null in the page's parent-tree array (`key`), in a flat /Nums tree.
fn clear_parent_tree(doc: &mut Document, key: i64, obj: ObjRef) -> Result<(), AltError> {
    let Some(pt) = tree_root(doc).and_then(|r| r.get(b"ParentTree").and_then(Object::as_ref)) else { return Ok(()) };
    let Some(nums) = doc.get(pt).as_dict().and_then(|d| d.get(b"Nums").and_then(|n| n.as_array().cloned())) else { return Ok(()) };
    let mut nums = nums;
    // Whole pairs only: a trailing key without a value maps nothing, so it is left as it is.
    for [k, v] in nums.as_chunks_mut::<2>().0 {
        if k.as_int() == Some(key) {
            match &*v {
                Object::Array(a) => *v = Object::Array(a.iter().map(|x| if x.as_ref() == Some(obj) { Object::Null } else { x.clone() }).collect()),
                Object::Ref(r) => {
                    if let Some(a) = doc.get(*r).as_array().cloned() {
                        let a: Vec<Object> = a.iter().map(|x| if x.as_ref() == Some(obj) { Object::Null } else { x.clone() }).collect();
                        doc.set(*r, Object::Array(a));
                    }
                }
                _ => {}
            }
        }
    }
    doc.update_dict(pt, |d| d.set(b"Nums".to_vec(), Object::Array(nums)))?;
    Ok(())
}

#[cfg(test)]
mod role_tests {
    use super::*;
    use std::sync::Arc;

    /// Create a minimal synthetic document for role-resolution regressions.
    fn document() -> Document {
        Document::open(Arc::new(b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [] /Count 0 >> endobj\ntrailer << /Root 1 0 R >>\n%%EOF\n".to_vec())).unwrap()
    }

    /// Keep the original borrowed role when a direct alias has a malformed value.
    #[test]
    fn malformed_direct_roles_keep_the_original_name_without_copying() {
        let doc = document();
        let mut dictionary = Dict::new();
        dictionary.set("Payload", Object::String(PdfString::literal(vec![b'x'; 256 * 1024])));
        for value in [Object::Dict(dictionary), Object::Array(vec![Object::Int(7); 8192]), Object::String(PdfString::text("H2"))] {
            let mut roles = Dict::new();
            roles.set("Broken", value);
            let original: &[u8] = b"Broken";
            let resolved = standard(&doc, &roles, original);
            let name: &[u8] = resolved.as_ref();
            assert_eq!(name, original);
            assert!(std::ptr::eq(name, original), "rejecting a malformed value must retain the borrowed role name");
        }
    }

    /// Resolve direct aliases by borrowing the target name bytes.
    #[test]
    fn direct_role_aliases_share_the_target_name() {
        let doc = document();
        let mut roles = Dict::new();
        roles.set("Chapter", Object::name("Alias"));
        roles.set("Alias", Object::name("H3"));
        let resolved = standard(&doc, &roles, b"Chapter");
        let name: &[u8] = resolved.as_ref();
        assert_eq!(name, b"H3");
        assert!(std::ptr::eq(name, roles.name(b"Alias").unwrap()), "a direct alias must not duplicate name storage");
    }

    /// Keep an indirect role's cached object alive rather than copying its name.
    #[test]
    fn indirect_role_aliases_share_the_resolved_name() {
        let mut doc = document();
        let target = doc.add(Object::name("H5"));
        let held = doc.get(target);
        let mut roles = Dict::new();
        roles.set("Chapter", Object::Ref(target));
        let resolved = standard(&doc, &roles, b"Chapter");
        let name: &[u8] = resolved.as_ref();
        assert_eq!(name, b"H5");
        assert!(std::ptr::eq(name, held.as_name().unwrap()), "an indirect alias must share its cached object");
    }

    /// Retain the original role for malformed indirect values and unsupported reference chains.
    #[test]
    fn malformed_indirect_roles_and_reference_chains_keep_the_fallback() {
        let mut doc = document();
        let valid = doc.add(Object::name("H4"));
        let indirect_reference = doc.add(Object::Ref(valid));
        let malformed = doc.add(Object::Array(vec![Object::Int(0); 1024]));
        for value in [Object::Ref(indirect_reference), Object::Ref(malformed), Object::Ref(ObjRef::new(u32::MAX, 0))] {
            let mut roles = Dict::new();
            roles.set("Custom", value);
            let resolved = standard(&doc, &roles, b"Custom");
            let name: &[u8] = resolved.as_ref();
            assert_eq!(name, b"Custom", "one lookup follows only one PDF object reference");
        }
    }

    /// Preserve standard roles and the existing alias-depth and cycle fallback rules.
    #[test]
    fn role_alias_limits_cycles_and_standard_roles_keep_their_semantics() {
        let doc = document();
        let mut roles = Dict::new();
        roles.set("A", Object::name("B"));
        roles.set("B", Object::name("A"));
        roles.set("Self", Object::name("Self"));
        roles.set("P", Object::name("H6"));
        for index in 0..13 {
            roles.set(format!("Alias{index}"), Object::name(&format!("Alias{}", index + 1)));
        }
        roles.set("Alias13", Object::name("H2"));
        for (input, expected) in [("A", "A"), ("Self", "Self"), ("P", "P"), ("Alias0", "Alias12"), ("Alias2", "H2")] {
            let resolved = standard(&doc, &roles, input.as_bytes());
            let name: &[u8] = resolved.as_ref();
            assert_eq!(name, expected.as_bytes());
        }
    }
}
