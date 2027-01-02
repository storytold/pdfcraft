//! Create a valid, reviewable structure tree for untagged PDFs.
//!
//! Each text object becomes a paragraph, or a heading when its size or weight sets it apart from
//! the body text ([`crate::autotag_roles`]). Consecutive paragraphs that start with list markers of
//! one kind become a list ([`crate::autotag_lists`]). Any of these can be retagged with the existing
//! tag-property tool after human review. Running headers, footers and page numbers, found by repetition across
//! the pages ([`crate::autotag_running`]), are wrapped in
//! `/Artifact <</Type /Pagination /Subtype /Header>> BDC … EMC` (or `/Footer`) instead of being
//! tagged. Painted paths, shadings and images outside text objects
//! are wrapped in `/Artifact BMC … EMC` so the resulting page passes the tagged-content check.

use std::collections::{HashMap, HashSet};

use pdfcraft_content::{Op, Pieces, serialize_ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object, Stream};

use crate::autotag_lists::{self, Block};
use crate::autotag_roles::{self, Evidence};
use crate::autotag_running::{self, Edge, Frame, PageText};

const MAX_PAGES: usize = 1_000;
const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_OPERATORS: usize = 100_000;
/// What all pages together may decode and keep: pages can share one stream, so the per-page limits
/// alone let a small file retain a plan for every page. Real documents stay far under these.
const MAX_TOTAL_BYTES: usize = 128 * 1024 * 1024;
const MAX_TOTAL_OPERATORS: usize = 2_000_000;
const MAX_TEXT_OBJECTS: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoTagResult {
    pub pages: usize,
    pub paragraphs: usize,
    pub headings: usize,
    /// Lists (`L`); their items are not counted as paragraphs.
    pub lists: usize,
    /// Text objects marked as running header artifacts.
    pub headers: usize,
    /// Text objects marked as running footer artifacts, page numbers included.
    pub footers: usize,
}

/// A text object auto-tag marks as a running header or footer instead of tagging it.
#[derive(Clone, Debug, PartialEq)]
pub struct RunningText {
    /// 0-based page index.
    pub page: usize,
    /// `"Header"` or `"Footer"`, the artifact subtype written.
    pub subtype: &'static str,
    /// The text shown, at most 256 characters.
    pub text: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum AutoTagError {
    #[error("the document already has a structure tree; review its existing tags instead")]
    AlreadyTagged,
    #[error("the document has no text objects to tag")]
    NoText,
    #[error("the document has too many pages to auto-tag in one edit (maximum {MAX_PAGES})")]
    TooManyPages,
    #[error("page {page}: {reason}")]
    Unsupported { page: usize, reason: String },
    #[error("the PDF has no document catalog")]
    NoCatalog,
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

struct Plan {
    page: ObjRef,
    ops: Vec<Op>,
    spans: Vec<(usize, usize)>,
    evidence: Vec<Evidence>,
    artifacts: HashMap<usize, usize>,
    frame: Frame,
}

/// What a text object's span is wrapped in.
#[derive(Clone, Copy)]
enum Mark {
    Tag(usize, &'static str),
    Running(Edge),
}

fn unsupported(page: usize, reason: impl Into<String>) -> AutoTagError {
    AutoTagError::Unsupported { page: page + 1, reason: reason.into() }
}

fn content_pieces(doc: &Document, page: &pdfcraft_model::Page, index: usize) -> Result<Pieces, AutoTagError> {
    let Some(contents) = page.dict.get(b"Contents") else { return Ok(Pieces::join::<&[u8]>(&[])) };
    let resolved = doc.resolve(contents);
    let items: Vec<Object> = match &*resolved {
        Object::Array(items) => items.clone(),
        Object::Stream(_) => vec![contents.clone()],
        _ => return Err(unsupported(index, "contents are not a stream or array of streams")),
    };
    let mut pieces = Vec::with_capacity(items.len());
    let mut total = 0usize;
    for item in items {
        let value = doc.resolve(&item);
        let Object::Stream(stream) = &*value else { return Err(unsupported(index, "contents include a non-stream object")) };
        let remaining = MAX_PAGE_BYTES.saturating_sub(total.saturating_add(1));
        if remaining == 0 {
            return Err(unsupported(index, "decoding the content takes more than 16 MiB"));
        }
        // Strictly, and with `/DecodeParms` given by reference: the content is written back from it.
        let mut budget = DecodeBudget::new(remaining, 0);
        let decoded = budget.decode_strict(doc, stream).map_err(|e| {
            // The allowance counts what every filter stage decodes, as a page's does.
            if budget.remaining() == 0 {
                unsupported(index, "decoding the content takes more than 16 MiB")
            } else {
                // The decoder's own reason: `CosError::Filter`'s text would say again that the data
                // couldn't be decoded.
                let why = match e {
                    pdfcraft_cos::CosError::Filter(why) => why,
                    other => other.to_string(),
                };
                unsupported(index, format!("content cannot be decoded strictly: {why}"))
            }
        })?;
        total = total.saturating_add(decoded.len()).saturating_add(1);
        pieces.push(decoded);
    }
    Ok(Pieces::join(&pieces))
}

fn page_xobjects(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|r| r.get(b"XObject").map(|x| doc.resolve(x))))
        .and_then(|x| x.as_dict().cloned())
        .unwrap_or_default()
}

fn page_fonts(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|r| r.get(b"Font").map(|x| doc.resolve(x))))
        .and_then(|x| x.as_dict().cloned())
        .unwrap_or_default()
}

/// Marked-content tags the text editor writes inside a text object.
const EDITOR_MARKS: [&[u8]; 4] = [b"Span", b"PCSoft", b"PCHard", b"P"];

/// Whether `op` opens one of the text editor's marked-content sequences. One that carries an
/// `/MCID` is another writer's structure content and would collide with the new MCIDs; `/OC`
/// layers and the like are not the editor's. An imported PDF can carry surplus operands, which the
/// renderer reads from the end, so the operand count (one for BMC, two for BDC) is checked first.
fn editor_mark(op: &Op) -> bool {
    match (op.op.as_slice(), op.operands.len()) {
        (b"BMC", 1) => op.name(0).is_some_and(|tag| EDITOR_MARKS.contains(&tag)),
        (b"BDC", 2) => {
            op.name(0).is_some_and(|tag| EDITOR_MARKS.contains(&tag))
                && op.operands.get(1).and_then(Object::as_dict).is_some_and(|d| !d.contains(b"MCID"))
        }
        _ => false,
    }
}

fn harmless_outside(op: &[u8]) -> bool {
    matches!(
        op,
        b"q" | b"Q"
            | b"cm"
            | b"w"
            | b"J"
            | b"j"
            | b"M"
            | b"d"
            | b"ri"
            | b"i"
            | b"gs"
            // Text state is legal outside BT/ET and carries into the next text object; a text edit
            // writes it there after its own text object.
            | b"Tf"
            | b"Tc"
            | b"Tw"
            | b"Tz"
            | b"TL"
            | b"Tr"
            | b"Ts"
            | b"G"
            | b"g"
            | b"RG"
            | b"rg"
            | b"K"
            | b"k"
            | b"CS"
            | b"cs"
            | b"SC"
            | b"sc"
            | b"SCN"
            | b"scn"
            | b"m"
            | b"l"
            | b"c"
            | b"v"
            | b"y"
            | b"h"
            | b"re"
            | b"W"
            | b"W*"
            | b"n"
    )
}

fn painted_outside(doc: &Document, xobjects: &Dict, op: &Op) -> bool {
    match op.op.as_slice() {
        b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"sh" | b"BI" => true,
        b"Do" => op
            .name(0)
            .and_then(|n| xobjects.get(n))
            .map(|o| doc.resolve(o))
            .and_then(|o| match &*o {
                Object::Stream(s) => s.dict.name(b"Subtype").map(<[u8]>::to_vec),
                _ => None,
            })
            .is_some_and(|st| st == b"Image"),
        _ => false,
    }
}

fn harmless_inside(op: &[u8]) -> bool {
    matches!(
        op,
        b"Tf"
            | b"Tc"
            | b"Tw"
            | b"Tz"
            | b"TL"
            | b"Tr"
            | b"Ts"
            | b"Td"
            | b"TD"
            | b"Tm"
            | b"T*"
            | b"G"
            | b"g"
            | b"RG"
            | b"rg"
            | b"K"
            | b"k"
            | b"CS"
            | b"cs"
            | b"SC"
            | b"sc"
            | b"SCN"
            | b"scn"
    )
}

/// `totals` is the decoded bytes and operators of the pages planned so far, bounded by
/// `MAX_TOTAL_BYTES` and `MAX_TOTAL_OPERATORS`.
fn plan_page(
    doc: &Document,
    page: &pdfcraft_model::Page,
    index: usize,
    totals: &mut (usize, usize),
    fonts: &mut autotag_roles::Fonts,
) -> Result<Plan, AutoTagError> {
    if page.dict.contains(b"StructParents") {
        return Err(unsupported(index, "page already has a structure parent key"));
    }
    if page.dict.get(b"Annots").is_some_and(|a| match &*doc.resolve(a) {
        Object::Array(items) => !items.is_empty(),
        _ => true,
    }) {
        return Err(unsupported(index, "annotations need separate structure tags"));
    }
    let pieces = content_pieces(doc, page, index)?;
    totals.0 = totals.0.saturating_add(pieces.data().len());
    let parsed = pieces.parse();
    if parsed.skipped > 0 || parsed.ambiguous_images > 0 || parsed.ops.len() > MAX_OPERATORS {
        return Err(unsupported(index, "content has malformed or too many operators"));
    }
    totals.1 = totals.1.saturating_add(parsed.ops.len());
    if totals.0 > MAX_TOTAL_BYTES || totals.1 > MAX_TOTAL_OPERATORS {
        return Err(unsupported(index, "the document has too much content to auto-tag in one edit"));
    }
    let xobjects = page_xobjects(doc, &page.dict);
    let (mut start, mut has_text, mut spans, mut artifacts) = (None, false, Vec::new(), HashMap::new());
    // The text editor's own marked content (`/Span` keeps an /ActualText, `/PCSoft` and `/PCHard`
    // mark wrapped lines, `/P` a paragraph), in or between text objects. It stays in the stream,
    // around or inside the paragraph's own marked content, and must be balanced: `open` counts the
    // sequences now open, `base` those open at the current BT, which an EMC inside it may not close.
    let (mut open, mut base) = (0usize, 0usize);
    // Marked-content boundaries must enclose the whole path, not just its paint operator. `events`
    // counts every mark opened or closed so far and the path keeps its value at the first operator:
    // any mark opened or closed inside the path (even one that leaves `open` as it was, such as a
    // close followed by another open) would cross the artifact wrapper added around it.
    let (mut events, mut path): (usize, Option<(usize, usize)>) = (0, None);
    for (at, op) in parsed.ops.iter().enumerate() {
        if path.is_some() && matches!(op.op.as_slice(), b"BT" | b"Do" | b"BI" | b"sh") {
            return Err(unsupported(index, "painted content interrupts an unfinished path"));
        }
        match op.op.as_slice() {
            b"BT" if start.is_none() => (start, has_text, base) = (Some(at), false, open),
            b"ET" if start.is_some() && open != base => return Err(unsupported(index, "unterminated marked content in a text object")),
            b"ET" => {
                let Some(first) = start.take() else { return Err(unsupported(index, "unmatched ET operator")) };
                if has_text {
                    spans.push((first, at));
                    if spans.len() > MAX_TEXT_OBJECTS {
                        return Err(unsupported(index, "too many text objects (maximum 4096)"));
                    }
                }
            }
            b"Tj" | b"TJ" | b"'" | b"\"" if start.is_some() => has_text = true,
            name if start.is_some() && harmless_inside(name) => {}
            b"BDC" | b"BMC" if editor_mark(op) => (open, events) = (open + 1, events + 1),
            b"EMC" if op.operands.is_empty() && open > if start.is_some() { base } else { 0 } => (open, events) = (open - 1, events + 1),
            name if start.is_none() && harmless_outside(name) => match name {
                b"m" | b"re" => {
                    path.get_or_insert((at, events));
                }
                b"n" => path = None,
                _ => {}
            },
            _ if start.is_none() && painted_outside(doc, &xobjects, op) => {
                let first = if matches!(op.op.as_slice(), b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s") {
                    match path.take() {
                        Some((_, seen)) if seen != events => return Err(unsupported(index, "marked content opens or closes inside a path")),
                        Some((first, _)) => first,
                        None => at,
                    }
                } else {
                    at
                };
                artifacts.insert(first, at);
            }
            _ => return Err(unsupported(index, format!("unsupported or painted operator {}", String::from_utf8_lossy(&op.op)))),
        }
    }
    if open > 0 {
        return Err(unsupported(index, "unterminated marked content"));
    }
    if start.is_some() {
        return Err(unsupported(index, "unterminated BT text object"));
    }
    if path.is_some() {
        return Err(unsupported(index, "unterminated path object"));
    }
    let resources = page_fonts(doc, &page.dict);
    let evidence = autotag_roles::evidence(doc, fonts, &resources, &parsed.ops, &spans);
    let frame = Frame { rotation: page.rotation(doc), crop: page.crop(doc) };
    Ok(Plan { page: page.obj, ops: parsed.ops, spans, evidence, artifacts, frame })
}

fn plan(doc: &Document) -> Result<Vec<Plan>, AutoTagError> {
    let root = doc.root().ok_or(AutoTagError::NoCatalog)?;
    let catalog = doc.get(root);
    let catalog = catalog.as_dict().ok_or(AutoTagError::NoCatalog)?;
    if catalog.contains(b"StructTreeRoot") {
        return Err(AutoTagError::AlreadyTagged);
    }
    if catalog.contains(b"AcroForm") {
        return Err(unsupported(0, "form fields need their own tags; this text-only action cannot tag them"));
    }
    let pages = pdfcraft_model::pages(doc);
    if pages.len() > MAX_PAGES {
        return Err(AutoTagError::TooManyPages);
    }
    let mut out = Vec::with_capacity(pages.len());
    let mut total = 0usize;
    let mut totals = (0usize, 0usize);
    let mut fonts = autotag_roles::Fonts::default();
    for (index, page) in pages.iter().enumerate() {
        let planned = plan_page(doc, page, index, &mut totals, &mut fonts)?;
        total = total.saturating_add(planned.spans.len());
        out.push(planned);
    }
    if total == 0 {
        return Err(AutoTagError::NoText);
    }
    Ok(out)
}

fn mark_ops(ops: Vec<Op>, starts: &HashMap<usize, Mark>, ends: &HashSet<usize>, artifacts: &HashMap<usize, usize>) -> Result<Vec<Op>, AutoTagError> {
    let artifact_ends: HashSet<usize> = artifacts.values().copied().collect();
    let extra = starts.len().saturating_add(artifacts.len()).saturating_mul(2);
    let mut marked = Vec::with_capacity(ops.len().saturating_add(extra));
    for (at, op) in ops.into_iter().enumerate() {
        let is_artifact = artifacts.contains_key(&at);
        if let Some(&mark) = starts.get(&at) {
            let mut properties = Dict::new();
            let tag = match mark {
                Mark::Tag(mcid, role) => {
                    properties.set(b"MCID".to_vec(), Object::Int(i64::try_from(mcid).map_err(|_| AutoTagError::TooManyPages)?));
                    role
                }
                Mark::Running(edge) => {
                    properties.set(b"Type".to_vec(), Object::name("Pagination"));
                    properties.set(b"Subtype".to_vec(), Object::name(edge.subtype()));
                    "Artifact"
                }
            };
            marked.push(Op::new("BDC", vec![Object::name(tag), Object::Dict(properties)]));
        } else if is_artifact {
            marked.push(Op::new("BMC", vec![Object::name("Artifact")]));
        }
        marked.push(op);
        if ends.contains(&at) || artifact_ends.contains(&at) {
            marked.push(Op::new("EMC", Vec::new()));
        }
    }
    Ok(marked)
}

fn write_structure(
    next: &mut Document,
    catalog: ObjRef,
    root: ObjRef,
    document: ObjRef,
    children: Vec<Object>,
    numbers: Vec<Object>,
    tagged_pages: usize,
) -> Result<(), AutoTagError> {
    let mut tree = Dict::new();
    tree.set(b"Nums".to_vec(), Object::Array(numbers));
    let parent_tree = next.add(tree);
    let mut doc_element = Dict::new();
    doc_element.set(b"Type".to_vec(), Object::name("StructElem"));
    doc_element.set(b"S".to_vec(), Object::name("Document"));
    doc_element.set(b"P".to_vec(), Object::Ref(root));
    doc_element.set(b"K".to_vec(), Object::Array(children));
    next.set(document, doc_element);
    let mut structure = Dict::new();
    structure.set(b"Type".to_vec(), Object::name("StructTreeRoot"));
    structure.set(b"K".to_vec(), Object::Ref(document));
    structure.set(b"ParentTree".to_vec(), Object::Ref(parent_tree));
    structure.set(b"ParentTreeNextKey".to_vec(), Object::Int(i64::try_from(tagged_pages).map_err(|_| AutoTagError::TooManyPages)?));
    next.set(root, structure);
    let mark_info = next.get(catalog).as_dict().and_then(|d| d.get(b"MarkInfo")).map(|m| next.resolve(m)).and_then(|m| m.as_dict().cloned());
    let mut mark_info = mark_info.unwrap_or_default();
    mark_info.set(b"Marked".to_vec(), Object::Bool(true));
    next.update_dict(catalog, |d| {
        d.set(b"StructTreeRoot".to_vec(), Object::Ref(root));
        d.set(b"MarkInfo".to_vec(), Object::Dict(mark_info));
    })?;
    Ok(())
}

/// The edge each planned text object repeats at, for running text, per page and span.
fn running(plans: &[Plan]) -> Vec<Vec<Option<Edge>>> {
    let pages: Vec<PageText<'_>> = plans.iter().map(|p| PageText { frame: p.frame, objects: &p.evidence }).collect();
    autotag_running::find(&pages, autotag_roles::body_size(plans.iter().flat_map(|p| &p.evidence)))
}

/// The running headers, footers and page numbers [`autotag_text`] would mark as artifacts, in page
/// order. Refuses what `autotag_text` refuses, and changes nothing.
pub fn running_text(doc: &Document) -> Result<Vec<RunningText>, AutoTagError> {
    let plans = plan(doc)?;
    let mut out = Vec::new();
    for (page, (plan, edges)) in plans.iter().zip(running(&plans)).enumerate() {
        for (evidence, edge) in plan.evidence.iter().zip(edges) {
            if let Some(edge) = edge {
                out.push(RunningText { page, subtype: edge.subtype(), text: evidence.text.clone() });
            }
        }
    }
    Ok(out)
}

/// What [`autotag_text`] has written so far.
struct Written {
    children: Vec<Object>,
    numbers: Vec<Object>,
    result: AutoTagResult,
}

/// A structure element of type `role` under `parent`, with kids `kids`.
fn element(role: &str, parent: ObjRef, kids: Object) -> Dict {
    let mut element = Dict::new();
    element.set(b"Type".to_vec(), Object::name("StructElem"));
    element.set(b"S".to_vec(), Object::name(role));
    element.set(b"P".to_vec(), Object::Ref(parent));
    element.set(b"K".to_vec(), kids);
    element
}

/// The marked content and parent-tree entries of one page's text objects. MCIDs are given in the
/// order elements are added; the parent tree array is indexed by them.
struct PageTags<'a> {
    index: usize,
    page: ObjRef,
    spans: &'a [(usize, usize)],
    /// The text objects that get tags, as indexes into `spans`: running text gets none.
    tagged: Vec<usize>,
    starts: HashMap<usize, Mark>,
    ends: HashSet<usize>,
    parents: Vec<Object>,
}

impl PageTags<'_> {
    /// The operators of tagged text object `at`, an index into `tagged`.
    fn span(&self, at: usize) -> Result<(usize, usize), AutoTagError> {
        let span = self.tagged.get(at).and_then(|&span| self.spans.get(span));
        span.copied().ok_or_else(|| unsupported(self.index, "a planned text object is missing"))
    }

    /// Add the element of type `role`, under `parent`, owning each `first..=last` range of operators
    /// as a marked-content sequence of its own.
    fn own(&mut self, next: &mut Document, ranges: &[(usize, usize)], role: &'static str, parent: ObjRef) -> Result<ObjRef, AutoTagError> {
        let reference = next.add(Object::Null);
        let mut kids = Vec::with_capacity(ranges.len());
        for &(first, last) in ranges {
            let mcid = self.parents.len();
            kids.push(Object::Int(i64::try_from(mcid).map_err(|_| AutoTagError::TooManyPages)?));
            self.parents.push(Object::Ref(reference));
            self.starts.insert(first, Mark::Tag(mcid, role));
            self.ends.insert(last);
        }
        let kids = if kids.len() == 1 { kids.swap_remove(0) } else { Object::Array(kids) };
        let mut leaf = element(role, parent, kids);
        leaf.set(b"Pg".to_vec(), Object::Ref(self.page));
        next.set(reference, leaf);
        Ok(reference)
    }

    /// Add the `L` under `parent` for `items`, each an `LI` of an `Lbl`, where the marker is drawn
    /// apart, and an `LBody`. `evidence` is the tagged text objects'.
    fn list(
        &mut self,
        next: &mut Document,
        evidence: &[Evidence],
        numbering: autotag_lists::Numbering,
        items: &[autotag_lists::Item],
        parent: ObjRef,
    ) -> Result<ObjRef, AutoTagError> {
        let list = next.add(Object::Null);
        let mut list_items = Vec::with_capacity(items.len());
        for item in items {
            let entry = next.add(Object::Null);
            let mut kids = Vec::with_capacity(2);
            let shown_label = evidence.get(item.body).and_then(|e| e.label_op);
            let (first, last) = self.span(item.body)?;
            let mut body = vec![(first, last)];
            match (item.label, shown_label) {
                (Some(label), _) => {
                    let range = self.span(label)?;
                    kids.push(Object::Ref(self.own(next, &[range], "Lbl", entry)?));
                }
                // The marker's own show operator, inside the item's text object: the
                // label runs from after `BT` through it, the body from after it to `ET`.
                // `Evidence::label_op` is a show with another after it, so both hold one.
                (None, Some(at)) if at > first && at.saturating_add(1) < last => {
                    kids.push(Object::Ref(self.own(next, &[(first + 1, at)], "Lbl", entry)?));
                    body = vec![(at + 1, last - 1)];
                }
                (None, _) => {}
            }
            // An item's wrapped lines drawn as text objects of their own.
            for &line in &item.wrapped {
                body.push(self.span(line)?);
            }
            kids.push(Object::Ref(self.own(next, &body, "LBody", entry)?));
            next.set(entry, element("LI", list, Object::Array(kids)));
            list_items.push(Object::Ref(entry));
        }
        let mut attributes = Dict::new();
        attributes.set(b"O".to_vec(), Object::name("List"));
        attributes.set(b"ListNumbering".to_vec(), Object::name(numbering.attribute()));
        let mut list_element = element("L", parent, Object::Array(list_items));
        list_element.set(b"A".to_vec(), Object::Dict(attributes));
        next.set(list, list_element);
        Ok(list)
    }
}

/// Tag or mark the text objects of one page, the document's page `index`, and write its marked
/// content.
fn tag_page(
    next: &mut Document,
    document: ObjRef,
    index: usize,
    page: Plan,
    edges: &[Option<Edge>],
    roles: &mut impl Iterator<Item = &'static str>,
    written: &mut Written,
) -> Result<(), AutoTagError> {
    let mut tags = PageTags {
        index,
        page: page.page,
        spans: &page.spans,
        tagged: Vec::new(),
        starts: HashMap::new(),
        ends: HashSet::new(),
        parents: Vec::new(),
    };
    let key = i64::try_from(written.result.pages).map_err(|_| AutoTagError::TooManyPages)?;
    for (at, &(first, last)) in page.spans.iter().enumerate() {
        let Some(edge) = edges.get(at).copied().flatten() else {
            tags.tagged.push(at);
            continue;
        };
        tags.starts.insert(first, Mark::Running(edge));
        tags.ends.insert(last);
        let count = if edge == Edge::Top { &mut written.result.headers } else { &mut written.result.footers };
        *count = count.saturating_add(1);
    }
    // Lists are found among the tagged text only, as the roles are: running text is in neither.
    let evidence: Vec<Evidence> = tags.tagged.iter().map(|&at| page.evidence.get(at).cloned().unwrap_or_default()).collect();
    let page_roles: Vec<&'static str> = evidence.iter().map(|_| roles.next().unwrap_or("P")).collect();
    for block in autotag_lists::blocks(&evidence, &page_roles) {
        match block {
            Block::Text(at) => {
                let role = page_roles.get(at).copied().unwrap_or("P");
                let range = tags.span(at)?;
                written.children.push(Object::Ref(tags.own(next, &[range], role, document)?));
                let count = if role == "P" { &mut written.result.paragraphs } else { &mut written.result.headings };
                *count = count.saturating_add(1);
            }
            Block::List { numbering, items } => {
                written.children.push(Object::Ref(tags.list(next, &evidence, numbering, &items, document)?));
                written.result.lists = written.result.lists.saturating_add(1);
            }
        }
    }
    let PageTags { starts, ends, parents, .. } = tags;
    if !parents.is_empty() {
        next.update_dict(page.page, |d| d.set(b"StructParents".to_vec(), Object::Int(key)))?;
        written.numbers.extend([Object::Int(key), Object::Array(parents)]);
        written.result.pages = written.result.pages.saturating_add(1);
    }
    let marked = mark_ops(page.ops, &starts, &ends, &page.artifacts)?;
    let stream = next.add(Stream::flate(Dict::new(), &serialize_ops(&marked)));
    next.update_dict(page.page, |d| d.set(b"Contents".to_vec(), Object::Ref(stream)))?;
    Ok(())
}

/// Tag every text object in an untagged PDF as a paragraph, a heading or a list item, mark running headers,
/// footers and page numbers as pagination artifacts, and mark painted paths, shadings and
/// images outside text objects as artifacts. The full structure tree, parent tree and
/// marked-content IDs are written together. Unsupported operators are refused before any
/// mutation. On success the caller can use tag-property edits to correct the roles after review.
pub fn autotag_text(doc: &mut Document) -> Result<AutoTagResult, AutoTagError> {
    let plans = plan(doc)?;
    let running = running(&plans);
    // Running text is left out of the body style and the heading levels, as it is out of the tags.
    let tagged: Vec<Evidence> = plans
        .iter()
        .zip(&running)
        .flat_map(|(p, edges)| p.evidence.iter().zip(edges).filter(|(_, edge)| edge.is_none()).map(|(e, _)| e.clone()))
        .collect();
    let mut roles = autotag_roles::roles(&tagged).into_iter();
    let mut next = doc.clone();
    let catalog = next.root().ok_or(AutoTagError::NoCatalog)?;
    let (root, document) = (next.add(Object::Null), next.add(Object::Null));
    let result = AutoTagResult { pages: 0, paragraphs: 0, headings: 0, lists: 0, headers: 0, footers: 0 };
    let mut written = Written { children: Vec::new(), numbers: Vec::new(), result };
    for (index, (page, edges)) in plans.into_iter().zip(running).enumerate() {
        if page.spans.is_empty() && page.artifacts.is_empty() {
            continue;
        }
        tag_page(&mut next, document, index, page, &edges, &mut roles, &mut written)?;
    }
    let Written { children, numbers, result } = written;
    write_structure(&mut next, catalog, root, document, children, numbers, result.pages)?;
    *doc = next;
    Ok(result)
}
