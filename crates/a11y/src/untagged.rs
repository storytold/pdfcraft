//! Mark a tagged page's untagged content as artifacts (ISO 32000-1 §14.8.2.2.2; ISO 14289-1
//! §7.1): content that is neither in marked content the structure tree claims nor an artifact
//! already is wrapped in `/Artifact BMC … EMC`. Calling it decorative is an inference, so the
//! result says so.
//!
//! Adapted from pdfcer (MIT, same author) at commit debd0d63, `edit/pdfua_artifacts.rs`.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::alt::{DecodedStream, Read, decode_page_streams, tree_root, write_streams};
use crate::untagged_wraps::{Planner, Wraps};

/// Structure-tree nodes read before giving up.
const MAX_NODES: usize = 1_000_000;

/// The reason a page without tags is skipped, so a caller can tell it from a damaged page.
pub const NO_TAGS: &str = "the page has no tags";

/// Why nothing was marked.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum UntaggedError {
    #[error("the document has no tags")]
    Untagged,
    #[error("page {0} is out of range")]
    PageOutOfRange(usize),
    #[error("the structure tree is too large to read")]
    TooLarge,
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

/// A page whose untagged content became artifacts.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkedPage {
    /// 0-based.
    pub page: usize,
    /// `/Artifact` sequences added.
    pub sequences: usize,
    /// Content items they hold.
    pub items: usize,
}

/// A page left as it is, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct SkippedPage {
    /// 0-based.
    pub page: usize,
    pub reason: String,
}

/// What marking untagged content as artifacts did, or would do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UntaggedArtifacts {
    pub marked: Vec<MarkedPage>,
    pub sequences: usize,
    pub items: usize,
    pub skipped: Vec<SkippedPage>,
    /// What was left untouched on the pages that were read, and what the change means.
    pub notes: Vec<Note>,
}

/// One of [`UntaggedArtifacts::notes`]: a wording listed in [`crate::WORDINGS`] and the count in
/// its `{n}` hole, so an interface can say it in its own language.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub pattern: &'static str,
    pub n: usize,
}

impl Note {
    /// The note in English.
    pub fn message(&self) -> String {
        self.said(&crate::in_english)
    }

    /// The note in the language `words` translates into.
    pub fn said(&self, words: crate::Words) -> String {
        crate::say(&words(self.pattern), &[("{n}", self.n.to_string())])
    }
}

/// The marked content the structure tree claims: `(page, MCID)`, and MCIDs with no page.
#[derive(Debug, Default)]
pub(crate) struct Claims {
    on_page: HashSet<(ObjRef, i64)>,
    pages: HashSet<ObjRef>,
    anywhere: HashSet<i64>,
}

impl Claims {
    pub(crate) fn claims(&self, page: ObjRef, mcid: i64) -> bool {
        self.on_page.contains(&(page, mcid)) || self.anywhere.contains(&mcid)
    }

    fn any_on(&self, page: ObjRef) -> bool {
        self.pages.contains(&page)
    }

    fn add(&mut self, page: Option<ObjRef>, mcid: i64) {
        match page {
            Some(p) => self.pages.insert(p) | self.on_page.insert((p, mcid)),
            None => self.anywhere.insert(mcid),
        };
    }

    /// Every MCID the tree's elements own, direct elements too. Content an MCR places in a
    /// form (`/Stm`) is not on a page's own content, so it is not counted.
    fn read(doc: &Document, root: &Dict) -> Result<Self, UntaggedError> {
        let mut claims = Claims::default();
        let mut seen = HashSet::new();
        let mut stack: Vec<(Object, Option<ObjRef>)> = root.get(b"K").map(|k| vec![(k.clone(), None)]).unwrap_or_default();
        let mut visits = 0usize;
        while let Some((k, pg)) = stack.pop() {
            visits = visits.saturating_add(1);
            if visits > MAX_NODES {
                return Err(UntaggedError::TooLarge);
            }
            match k {
                Object::Int(n) => claims.add(pg, n),
                Object::Array(a) => stack.extend(a.into_iter().map(|x| (x, pg))),
                Object::Ref(r) => {
                    if seen.insert(r) {
                        stack.push(((*doc.get(r)).clone(), pg));
                    }
                }
                Object::Dict(d) if d.name(b"Type") == Some(b"MCR") => {
                    if !d.contains(b"Stm")
                        && let Some(n) = d.get(b"MCID").map(|m| doc.resolve(m)).and_then(|m| m.as_int())
                    {
                        claims.add(d.get(b"Pg").and_then(Object::as_ref).or(pg), n);
                    }
                }
                Object::Dict(d) if d.contains(b"S") => {
                    let pg = d.get(b"Pg").and_then(Object::as_ref).or(pg);
                    if let Some(kids) = d.get(b"K") {
                        stack.push((kids.clone(), pg));
                    }
                }
                _ => {}
            }
        }
        Ok(claims)
    }
}

/// What [`mark_untagged_artifacts`] would do to `pages` (0-based; empty means every page),
/// without changing the document.
///
/// # Errors
///
/// The document has no tags, a page is out of range, or the structure tree is too large.
pub fn plan_untagged_artifacts(doc: &Document, pages: &[usize]) -> Result<UntaggedArtifacts, UntaggedError> {
    let mut run = Run::new(doc, pages)?;
    for index in run.chosen.clone() {
        run.step(doc, index);
    }
    Ok(run.finish())
}

/// Wrap the untagged content of each tagged page in `pages` (0-based; empty means every page) in
/// `/Artifact` marked content, rewriting only the content streams that change. A page without
/// tags, one whose content is damaged or doesn't pair up, marked content with an MCID nothing
/// claims, forms holding tagged content (an MCID or a `/StructParent`) beside unmarked content,
/// and annotation appearances are left as they are. Each page is written before the next is read, so only one page's content
/// is held at a time.
///
/// # Errors
///
/// The document has no tags, a page is out of range, or the structure tree is too large.
pub fn mark_untagged_artifacts(doc: &mut Document, pages: &[usize]) -> Result<UntaggedArtifacts, UntaggedError> {
    let mut run = Run::new(doc, pages)?;
    for index in run.chosen.clone() {
        if let Some((page, (streams, pieces, wraps))) = run.step(doc, index) {
            write_streams(doc, page, streams, pieces.splice(wraps.edits))?;
        }
    }
    Ok(run.finish())
}

/// One pass over the chosen pages. A rewritten page gets new content streams, so the pages
/// after it read the document as it was.
struct Run {
    claims: Claims,
    all: Vec<pdfcraft_model::Page>,
    chosen: Vec<usize>,
    done: HashSet<usize>,
    out: UntaggedArtifacts,
    left: Left,
}

impl Run {
    fn new(doc: &Document, pages: &[usize]) -> Result<Self, UntaggedError> {
        let root = tree_root(doc).ok_or(UntaggedError::Untagged)?;
        let claims = Claims::read(doc, &root)?;
        let all = pdfcraft_model::pages(doc);
        if let Some(bad) = pages.iter().find(|&&p| p >= all.len()) {
            return Err(UntaggedError::PageOutOfRange(*bad));
        }
        let chosen: Vec<usize> = if pages.is_empty() { (0..all.len()).collect() } else { pages.to_vec() };
        Ok(Run { claims, all, chosen, done: HashSet::new(), out: UntaggedArtifacts::default(), left: Left::default() })
    }

    /// Plan page `index` and count it; its wraps when it has any.
    fn step(&mut self, doc: &Document, index: usize) -> Option<(ObjRef, PageWraps)> {
        let page = self.all.get(index).filter(|_| self.done.insert(index))?;
        match page_wraps(doc, page, &self.claims) {
            Err(reason) => {
                self.out.skipped.push(SkippedPage { page: index, reason });
                None
            }
            Ok(None) => None,
            Ok(Some((streams, pieces, wraps))) => {
                self.left.add(&wraps);
                if wraps.sequences == 0 {
                    return None;
                }
                self.out.sequences = self.out.sequences.saturating_add(wraps.sequences);
                self.out.items = self.out.items.saturating_add(wraps.items);
                self.out.marked.push(MarkedPage { page: index, sequences: wraps.sequences, items: wraps.items });
                Some((page.obj, (streams, pieces, wraps)))
            }
        }
    }

    fn finish(mut self) -> UntaggedArtifacts {
        self.out.notes = self.left.notes(&self.out);
        self.out
    }
}

/// Why a page whose content can't be read is skipped. This and the other `REASON_*` wordings are
/// listed in [`crate::WORDINGS`], so an interface can say a [`SkippedPage::reason`] in its own
/// language.
pub(crate) const DAMAGED: &str = "a content stream is missing, damaged or can't be read";
pub(crate) const REASON_TOO_MUCH: &str = "the page has more content than can be edited";
pub(crate) const REASON_UNRELIABLE: &str = "its content has bytes or inline images that can't be read reliably";
pub(crate) const REASON_NESTING: &str = "its content nests too deeply";
pub(crate) const REASON_UNPAIRED: &str = "its content operators don't pair up";
pub(crate) const REASON_OPEN: &str = "its content leaves a q, BT, BX or marked-content sequence open";
pub(crate) const REASON_NO_ROOT: &str = "its content has no root";

/// Whether the page's `/Contents` is absent, null (a blank page), a stream or an array.
fn contents_readable(doc: &Document, page: &Dict) -> bool {
    page.get(b"Contents").is_none_or(|c| matches!(&*doc.resolve(c), Object::Null | Object::Stream(_) | Object::Array(_)))
}

type PageWraps = (Vec<DecodedStream>, pdfcraft_content::Pieces, Wraps);

/// The wraps for one page; `None` when it has nothing to read, the reason when it is skipped.
fn page_wraps(doc: &Document, page: &pdfcraft_model::Page, claims: &Claims) -> Result<Option<PageWraps>, String> {
    let keyed = page.dict.get(b"StructParents").is_some_and(|k| doc.resolve(k).as_int().is_some());
    if !keyed && !claims.any_on(page.obj) {
        return Err(NO_TAGS.into());
    }
    if !contents_readable(doc, &page.dict) {
        return Err(DAMAGED.into());
    }
    let streams = decode_page_streams(doc, &page.dict).ok_or(REASON_TOO_MUCH)?;
    if streams.iter().any(|(_, s)| s.as_ref().is_none_or(|(_, _, read)| *read != Read::Whole)) {
        return Err(DAMAGED.into());
    }
    let decoded: Vec<&[u8]> = streams.iter().filter_map(|(_, s)| s.as_ref().map(|(_, bytes, _)| bytes.as_slice())).collect();
    if decoded.is_empty() {
        return Ok(None);
    }
    let pieces = pdfcraft_content::Pieces::join(&decoded);
    let parsed = pieces.parse();
    if parsed.skipped > 0 || parsed.ambiguous_images > 0 {
        return Err(REASON_UNRELIABLE.into());
    }
    let wraps = Planner::new(doc, page.obj, &page.dict, claims).plan(&pieces, &parsed.ops).map_err(|e| e.to_string())?;
    Ok(Some((streams, pieces, wraps)))
}

/// What was left on the pages that were read.
#[derive(Default)]
struct Left {
    orphans: usize,
    mixed: HashSet<ObjRef>,
    unread: HashSet<ObjRef>,
    split: usize,
    split_paths: usize,
}

impl Left {
    fn add(&mut self, wraps: &Wraps) {
        self.orphans = self.orphans.saturating_add(wraps.orphans);
        self.mixed.extend(wraps.mixed_forms.iter().copied());
        self.unread.extend(wraps.unread_forms.iter().copied());
        self.split = self.split.saturating_add(wraps.split_items);
        self.split_paths = self.split_paths.saturating_add(wraps.split_paths);
    }

    fn notes(&self, out: &UntaggedArtifacts) -> Vec<Note> {
        [
            (out.items, NOTE_MARKED),
            (self.orphans, NOTE_ORPHANS),
            (self.mixed.len(), NOTE_MIXED),
            (self.unread.len(), NOTE_UNREAD),
            (self.split, NOTE_SPLIT),
            (self.split_paths, NOTE_SPLIT_PATHS),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, pattern)| Note { pattern, n })
        .collect()
    }
}

pub(crate) const NOTE_MARKED: &str = "Treated {n} untagged content item(s) as decorative and marked them as artifacts; assistive technology will skip them. Tag any that carry meaning.";
pub(crate) const NOTE_ORPHANS: &str =
    "Left {n} marked-content sequence(s) whose MCID the structure tree doesn't claim; tag them or mark them as artifacts.";
pub(crate) const NOTE_MIXED: &str = "Left {n} form(s) that hold tagged content (marked with an MCID, or an image or form with its own /StructParent) beside unmarked content; their unmarked content is still untagged.";
pub(crate) const NOTE_UNREAD: &str = "Left {n} form(s) that could not be read in full.";
pub(crate) const NOTE_SPLIT: &str = "Left {n} untagged item(s) whose operator is split across two content streams.";
pub(crate) const NOTE_SPLIT_PATHS: &str = "Left {n} path(s) built in one content stream and ended in the next; marking them would split the path.";
