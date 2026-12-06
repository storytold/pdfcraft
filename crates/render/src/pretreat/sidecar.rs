//! The sidecar document: the original file with pre-treated copies of its pages appended as an
//! incremental update, behind a page tree of their own.
//!
//! The update leaves every original object where it is, under its number, so the copies use the
//! page's own resources, annotations, layers and structure, and the overrides that name objects by
//! number (layers, annotations shown or hidden) apply to the copies as they do to the page. Only
//! the catalog changes: its `/Pages` names a new tree that holds the copies alone, so page `i` of
//! the sidecar is the `i`-th entry given to [`assemble`].

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, Object, SaveOptions, Stream, write_incremental};

/// The renderer reads a page's content up to the larger of these two: 256 MiB, and 64 times the
/// size of its streams as stored (hayro-syntax `MAX_DECODED_STREAM`, `MAX_CONTENT_EXPANSION`). A
/// page whose content reaches that is drawn cut short, so it is left alone.
const CONTENT_FLOOR: usize = 256 << 20;
const CONTENT_EXPANSION: usize = 64;
/// The most decoded content the pre-treatment holds at once, whatever the renderer allows.
pub(crate) const MAX_CONTENT: usize = 1 << 30;

/// One pre-treated page: the original page dictionary (inherited attributes filled in) and the
/// content stream that replaces the page's own.
#[derive(Clone)]
pub(crate) struct Entry {
    pub dict: Dict,
    pub content: Stream,
}

/// A page's dictionary (inherited attributes filled in) and its decoded content, the pieces
/// joined by a space as the renderer joins them. `None` for encrypted files and for content that
/// can't be decoded whole, or that the renderer would cut short.
pub(crate) fn page_content(doc: &Document, index: usize) -> Option<(Dict, Vec<u8>)> {
    if doc.security().is_some() {
        return None;
    }
    let page = pdfcraft_model::page_at(doc, index)?;
    let refs: Vec<Object> = match page.dict.get(b"Contents")? {
        Object::Array(items) => items.clone(),
        one => vec![one.clone()],
    };
    let mut streams = Vec::with_capacity(refs.len());
    // The renderer counts each stream's stored size once however often the page names it.
    let mut stored = 0usize;
    let mut seen = Vec::with_capacity(refs.len());
    for r in &refs {
        // A stream that isn't named by reference can't be matched to the renderer's count.
        let Object::Ref(id) = r else { return None };
        let Object::Stream(stream) = &*doc.resolve(r) else { return None };
        if !seen.contains(id) {
            seen.push(*id);
            stored = stored.saturating_add(stream.raw.len());
        }
        streams.push(stream.clone());
    }
    // Strictly below the renderer's budget: content that reaches it is cut short there.
    let budget = CONTENT_FLOOR.max(CONTENT_EXPANSION.saturating_mul(stored)).min(MAX_CONTENT);
    let mut content = Vec::new();
    for (i, stream) in streams.iter().enumerate() {
        if i > 0 {
            content.push(b' ');
        }
        let left = budget.checked_sub(content.len())?;
        content.extend_from_slice(&stream.decoded_strict_within(left).ok()?);
        if content.len() >= budget {
            return None;
        }
    }
    Some((page.dict, content))
}

/// A content stream holding `content`, compressed. `None` when the renderer would cut the
/// stream short: its content reaches the budget the renderer gives it from its stored size.
pub(crate) fn content_stream(content: &[u8]) -> Option<Stream> {
    let stream = Stream::flate(Dict::new(), content);
    let budget = CONTENT_FLOOR.max(CONTENT_EXPANSION.saturating_mul(stream.raw.len()));
    (content.len() < budget).then_some(stream)
}

/// The original file with `entries` appended as the pages of a new page tree.
pub(crate) fn assemble(doc: &Document, entries: &[Entry]) -> Option<Arc<Vec<u8>>> {
    let mut doc = doc.clone();
    let root = doc.root()?;
    let mut catalog = doc.get(root).as_dict()?.clone();
    let tree = doc.add(Object::Null);
    let mut kids = Vec::with_capacity(entries.len());
    for entry in entries {
        let content = doc.add(Object::Stream(entry.content.clone()));
        let mut page = entry.dict.clone();
        page.set(b"Contents".to_vec(), Object::Ref(content));
        page.set(b"Parent".to_vec(), Object::Ref(tree));
        kids.push(Object::Ref(doc.add(Object::Dict(page))));
    }
    let mut pages = Dict::new();
    pages.set(b"Type".to_vec(), Object::name("Pages"));
    pages.set(b"Count".to_vec(), Object::Int(i64::try_from(kids.len()).ok()?));
    pages.set(b"Kids".to_vec(), Object::Array(kids));
    doc.set(tree, Object::Dict(pages));
    catalog.set(b"Pages".to_vec(), Object::Ref(tree));
    doc.set(root, Object::Dict(catalog));
    // A fixed identifier: the sidecar is never saved, and the same input gives the same bytes.
    let options = SaveOptions { id_entropy: Some([0; 16]), ..SaveOptions::default() };
    write_incremental(&doc, &options).ok().map(Arc::new)
}
