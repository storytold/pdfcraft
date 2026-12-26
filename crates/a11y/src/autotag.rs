//! Create a valid, reviewable structure tree for untagged PDFs.
//!
//! Each text object becomes a paragraph, or a heading when its size or weight sets it apart from
//! the body text ([`crate::autotag_roles`]); either can be retagged with the existing tag-property
//! tool after human review. Running headers, footers and page numbers become pagination
//! artifacts ([`crate::autotag_running`]); remaining rows of single-line text objects that line
//! up in columns become `Table` › `TR` › `TH`/`TD` ([`crate::autotag_tables`]). A page set in
//! columns is tagged down each column ([`crate::autotag_order`]).
//! Painted paths, shadings and images outside text objects are wrapped in `/Artifact BMC … EMC`.

use std::collections::{HashMap, HashSet};

use pdfcraft_content::{Op, Pieces, serialize_ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object, Stream};

use crate::autotag_order;
use crate::autotag_roles::{self, Evidence};
use crate::autotag_running::{self, Edge, Frame, PageText};
use crate::autotag_tables::{self, Candidate};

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

/// A block of aligned text rows found by [`table_candidates`].
#[derive(Clone, Debug, PartialEq)]
pub struct TableCandidate {
    /// 0-based page index.
    pub page: usize,
    /// `[x0, y0, x1, y1]` in user space around the rows' text.
    pub rect: [f64; 4],
    pub rows: usize,
    /// Columns of a table; 0 when it is not one.
    pub columns: usize,
    /// The first row is tagged as header cells (`TH`, `/Scope /Column`).
    pub header: bool,
    /// Why the block stays paragraphs; `None` when [`autotag_text`] tags it as a table.
    pub not_a_table: Option<&'static str>,
}

/// The edge each planned text object repeats at, for running text, per page and span.
fn running(plans: &[Plan]) -> Vec<Vec<Option<Edge>>> {
    let pages: Vec<PageText<'_>> = plans.iter().map(|p| PageText { frame: p.frame, objects: &p.evidence }).collect();
    autotag_running::find(&pages, autotag_roles::body_size(plans.iter().flat_map(|p| &p.evidence)))
}

/// Text that will receive MCIDs, in the same dense order as their parent-tree entries.
fn non_running<'a>(page: &'a Plan, edges: &'a [Option<Edge>]) -> impl Iterator<Item = &'a Evidence> {
    page.evidence.iter().zip(edges).filter_map(|(e, edge)| edge.is_none().then_some(e))
}

fn tabled(page: &Plan, edges: &[Option<Edge>]) -> Vec<Candidate> {
    // Rows are read along user-space x, which a rotated page does not display as rows.
    if page.frame.rotation == 0 { autotag_tables::find(non_running(page, edges)) } else { Vec::new() }
}

/// The tagged text objects, by dense index, in reading order. A page set in columns is read down
/// each column; any other page, and a rotated one, keeps content order.
fn reading(page: &Plan, edges: &[Option<Edge>], tables: &[Candidate]) -> Vec<usize> {
    let objects: Vec<Evidence> = non_running(page, edges).cloned().collect();
    // Columns, like rows, are found along user-space axes.
    let ordered = (page.frame.rotation == 0).then(|| autotag_order::reading_order(&objects, tables)).flatten();
    ordered.filter(|o| autotag_order::is_permutation(o, objects.len())).unwrap_or_else(|| (0..objects.len()).collect())
}

/// The pagination artifacts and aligned-text table candidates for Apply, in page order.
/// This uses the same artifact-first classification and never changes the PDF.
pub fn autotag_details(doc: &Document) -> Result<(Vec<RunningText>, Vec<TableCandidate>), AutoTagError> {
    let plans = plan(doc)?;
    let mut running_out = Vec::new();
    let mut tables_out = Vec::new();
    for (page, (p, edges)) in plans.iter().zip(running(&plans)).enumerate() {
        for (evidence, edge) in p.evidence.iter().zip(&edges) {
            if let Some(edge) = edge {
                running_out.push(RunningText { page, subtype: edge.subtype(), text: evidence.text.clone() });
            }
        }
        tables_out.extend(tabled(p, &edges).into_iter().map(|c| {
            let (columns, header) = c.outcome.as_ref().map_or((0, false), |g| (g.rows.first().map_or(0, Vec::len), g.header));
            TableCandidate { page, rect: c.rect, rows: c.rows, columns, header, not_a_table: c.outcome.err() }
        }));
    }
    Ok((running_out, tables_out))
}

/// Running headers, footers and page numbers Apply will mark as artifacts.
pub fn running_text(doc: &Document) -> Result<Vec<RunningText>, AutoTagError> {
    let plans = plan(doc)?;
    let mut out = Vec::new();
    for (page, (p, edges)) in plans.iter().zip(running(&plans)).enumerate() {
        for (evidence, edge) in p.evidence.iter().zip(edges) {
            if let Some(edge) = edge {
                out.push(RunningText { page, subtype: edge.subtype(), text: evidence.text.clone() });
            }
        }
    }
    Ok(out)
}

/// Aligned-text blocks Apply will tag as tables or leave as paragraphs.
pub fn table_candidates(doc: &Document) -> Result<Vec<TableCandidate>, AutoTagError> {
    autotag_details(doc).map(|(_, tables)| tables)
}

/// What [`autotag_text`] has written so far.
struct Written {
    children: Vec<Object>,
    numbers: Vec<Object>,
    result: AutoTagResult,
}

/// What [`tag_page`] needs to know about one page's text, by dense index (the MCID).
struct PageTags<'a> {
    edges: &'a [Option<Edge>],
    candidates: &'a [Candidate],
    /// Reading order of the tagged text objects.
    order: &'a [usize],
    /// The role of each tagged text object.
    roles: &'a [&'static str],
}

/// Tag or mark one page's text objects, and write its marked content.
fn tag_page(next: &mut Document, document: ObjRef, page: Plan, tags: PageTags<'_>, written: &mut Written) -> Result<(), AutoTagError> {
    let (mut starts, mut ends) = (HashMap::new(), HashSet::new());
    let key = i64::try_from(written.result.pages).map_err(|_| AutoTagError::TooManyPages)?;
    let grids: Vec<_> = tags.candidates.iter().filter_map(|t| t.outcome.as_ref().ok()).collect();
    let first_cells = autotag_tables::first_cells(&grids);
    let mut owners = HashMap::new();
    // The first and last op of each tagged text object, by dense index (its MCID).
    let mut dense = Vec::with_capacity(page.spans.len());
    for (at, &(first, last)) in page.spans.iter().enumerate() {
        ends.insert(last);
        if let Some(edge) = tags.edges.get(at).copied().flatten() {
            starts.insert(first, Mark::Running(edge));
            let count = if edge == Edge::Top { &mut written.result.headers } else { &mut written.result.footers };
            *count = count.saturating_add(1);
        } else {
            dense.push(first);
        }
    }
    // The parent tree is indexed by MCID, which stays content order; the children follow the reading order.
    let mut parents = vec![Object::Null; dense.len()];
    for &mcid in tags.order {
        let (Some(&first), Some(&role), Some(parent)) = (dense.get(mcid), tags.roles.get(mcid), parents.get_mut(mcid)) else {
            continue;
        };
        if let Some(grid) = first_cells.get(&mcid) {
            let table = autotag_tables::write(next, document, page.page, grid)?;
            written.children.push(Object::Ref(table.table));
            owners.extend(table.cells.into_iter().map(|(i, cell, kind)| (i, (cell, kind))));
        }
        if let Some(&(cell, kind)) = owners.get(&mcid) {
            *parent = Object::Ref(cell);
            starts.insert(first, Mark::Tag(mcid, kind));
            continue;
        }
        let mut element = Dict::new();
        element.set(b"Type".to_vec(), Object::name("StructElem"));
        element.set(b"S".to_vec(), Object::name(role));
        element.set(b"P".to_vec(), Object::Ref(document));
        element.set(b"Pg".to_vec(), Object::Ref(page.page));
        element.set(b"K".to_vec(), Object::Int(i64::try_from(mcid).map_err(|_| AutoTagError::TooManyPages)?));
        let reference = next.add(element);
        *parent = Object::Ref(reference);
        written.children.push(Object::Ref(reference));
        starts.insert(first, Mark::Tag(mcid, role));
        let count = if role == "P" { &mut written.result.paragraphs } else { &mut written.result.headings };
        *count = count.saturating_add(1);
    }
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

/// Tag every text object in an untagged PDF as a paragraph, heading or table cell, mark running headers,
/// footers and page numbers as pagination artifacts, and mark painted paths, shadings and
/// images outside text objects as artifacts. The full structure tree, parent tree and
/// marked-content IDs are written together. Unsupported operators are refused before any
/// mutation. On success the caller can use tag-property edits to correct the roles after review.
pub fn autotag_text(doc: &mut Document) -> Result<AutoTagResult, AutoTagError> {
    let plans = plan(doc)?;
    let running = running(&plans);
    let tables: Vec<_> = plans.iter().zip(&running).map(|(p, edges)| tabled(p, edges)).collect();
    let cells: Vec<_> = tables.iter().map(|candidates| autotag_tables::tabled(candidates)).collect();
    let orders: Vec<Vec<usize>> = plans.iter().zip(&running).zip(&tables).map(|((p, edges), t)| reading(p, edges, t)).collect();
    // Neither pagination artifacts nor table cells contribute to body style or heading levels. Levels
    // are ranked in reading order, the order the tree is read in, so none is skipped there.
    let mut tagged: Vec<Evidence> = Vec::new();
    let mut reads: Vec<Vec<usize>> = Vec::with_capacity(plans.len());
    for (((p, edges), cells), order) in plans.iter().zip(&running).zip(&cells).zip(&orders) {
        let dense: Vec<&Evidence> = non_running(p, edges).collect();
        let read: Vec<usize> = order.iter().copied().filter(|i| !cells.contains(i)).collect();
        tagged.extend(read.iter().filter_map(|&i| dense.get(i).map(|&e| e.clone())));
        reads.push(read);
    }
    let mut roles = autotag_roles::roles(&tagged).into_iter();
    let mut next = doc.clone();
    let catalog = next.root().ok_or(AutoTagError::NoCatalog)?;
    let (root, document) = (next.add(Object::Null), next.add(Object::Null));
    let result = AutoTagResult { pages: 0, paragraphs: 0, headings: 0, headers: 0, footers: 0 };
    let mut written = Written { children: Vec::new(), numbers: Vec::new(), result };
    for (((page, edges), candidates), (order, read)) in plans.into_iter().zip(running).zip(tables).zip(orders.into_iter().zip(reads)) {
        if page.spans.is_empty() && page.artifacts.is_empty() {
            continue;
        }
        let mut page_roles = vec!["P"; order.len()];
        for &i in &read {
            if let (Some(slot), Some(role)) = (page_roles.get_mut(i), roles.next()) {
                *slot = role;
            }
        }
        let tags = PageTags { edges: &edges, candidates: &candidates, order: &order, roles: &page_roles };
        tag_page(&mut next, document, page, tags, &mut written)?;
    }
    let Written { children, numbers, result } = written;
    write_structure(&mut next, catalog, root, document, children, numbers, result.pages)?;
    *doc = next;
    Ok(result)
}
