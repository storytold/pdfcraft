//! pdfcraft-automation — agent control for PdfCraft (architecture §13).
//!
//! - **Layer:** L7. Headless: depends on the engine, never on a UI toolkit.
//! - [`Automation`] is a tool set over an engine [`Session`]: open, inspect, render, extract and
//!   find text, edit pages and metadata, undo/redo, save, combine, extract and split. Every tool
//!   has a JSON Schema ([`tools`]) and takes and returns JSON, so the same table drives the MCP
//!   server ([`mcp`]), `pdfcraft-cli run` and (later) the UI control channel.
//! - Pages are **1-based** in every tool, as people number them. Rectangles are in PDF points
//!   with the origin at the top-left of the displayed page.
//! - An optional root directory confines every path a tool reads or writes. Separately,
//!   [`file_access::AutomationRoots`] (`pdfcraft-cli mcp --automation-read-root` and
//!   `--automation-write-root`) holds a read folder and a write folder, each left out meaning no
//!   access of its kind.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod a11y;
mod batch;
mod bates;
mod comments;
mod content;
mod conventions;
pub mod file_access;
mod forms;
mod hairlines;
mod layers;
mod links;
#[cfg(feature = "mcp")]
pub mod mcp;
mod measure;
mod measure_groups;
mod model3d;
mod model_render;
mod ocr_engines;
#[cfg(not(target_arch = "wasm32"))]
mod ocr_models;
mod print_colour;
mod printing;
mod reading;
mod redact;
mod region;
mod rename_ink;
mod signing;
mod spots_to_process;
mod text_cache;
mod tools;
mod unembed_fonts;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_engine::{BlockKey, CombineSource, DocId, Document, Edit, Session, TextBlock, block_overlapping, commands};
use pdfcraft_render::{PageRenderer, PageText, RenderConfig, RenderRequest, RequestKind};
use serde_json::{Value, json};

pub use pdfcraft_render::Pixels;
pub use tools::{ToolDef, tools};

use text_cache::TextCache;

mod assemble;
mod bookmark_io;
mod dispatch;
mod documents;
mod error;
mod json;
mod pages;
mod paths;

pub use dispatch::Content;
pub use error::ToolError;
use error::{Result, failed};
pub(crate) use json::destination;
pub use json::view_rect;
use json::{Args, info, summary};
use pages::{DEFAULT_DPI, MAX_DPI, encode_png, rendered_content};
#[cfg(test)]
use pages::{FIND_FIRST_BATCH, FIND_MAX_WARNING_BYTES, FIND_MAX_WARNINGS, extract_parallel};
#[cfg(test)]
pub(crate) use paths::MAX_INPUT;
use paths::{child, lexical, write_atomic};
pub(crate) use paths::{read_input, read_input_bytes};

struct OcrReview {
    handle: u64,
    guard: pdfcraft_engine::ocr::OcrGuard,
    pages: Vec<pdfcraft_engine::ocr::OcrPage>,
}

/// One listed number an edit moved: slot `slot` of the listing of `(doc, page)` went from
/// `before` to `after`.
#[derive(Clone, Debug)]
pub(crate) struct ListingEffect {
    pub(crate) doc: DocId,
    pub(crate) page: usize,
    /// The listing it moved a number of ([`Listing::id`]): a later listing of the page has
    /// numbers of its own, which this never moves.
    pub(crate) listing: u64,
    pub(crate) slot: usize,
    pub(crate) before: BlockKey,
    pub(crate) after: BlockKey,
}

/// One page's remembered `text_paragraphs` listing.
pub(crate) struct Listing {
    /// Which `text_paragraphs` listing this is: none shares one.
    pub(crate) id: u64,
    /// The (page object, save epoch) identities the listing is valid under: the one it was taken
    /// with, plus the ones a full save re-stamped it onto, so an undo back past that save finds
    /// the original pair again. A listing never moves to another page object within one epoch.
    pub(crate) stamps: Vec<(Option<pdfcraft_cos::ObjRef>, u64)>,
    /// The listed paragraphs, by number.
    pub(crate) keys: Vec<BlockKey>,
}

impl Listing {
    /// Most identities a listing keeps, so repeated saves do not grow it without bound.
    const MAX_STAMPS: usize = 8;

    /// Whether the listing is valid for the page object `page` in save epoch `epoch`. A stamp
    /// without a page object matches any page when `lenient`.
    pub(crate) fn names(&self, page: Option<pdfcraft_cos::ObjRef>, epoch: u64, lenient: bool) -> bool {
        self.stamps.iter().any(|&(o, e)| e == epoch && if lenient { o.is_none() || o == page } else { o.is_some() && o == page })
    }

    /// Also make the listing valid for `page` in `epoch`, dropping the oldest identities past the cap.
    pub(crate) fn add_stamp(&mut self, page: Option<pdfcraft_cos::ObjRef>, epoch: u64) {
        self.stamps.push((page, epoch));
        if self.stamps.len() > Self::MAX_STAMPS {
            self.stamps.remove(0);
        }
    }
}

/// A headless PdfCraft session driven by tool calls.
pub struct Automation {
    session: Session,
    root: Option<PathBuf>,
    /// The read and write folders of `--automation-read-root` / `--automation-write-root`.
    roots: Option<Arc<file_access::AutomationRoots>>,
    /// Synchronous renderers, rebuilt when a document's working bytes change.
    renderers: HashMap<DocId, (Arc<Vec<u8>>, PageRenderer)>,
    /// Extracted page text, under one memory budget across all open documents.
    texts: TextCache,
    /// The paragraphs of the last `text_paragraphs` listing of each page, so a paragraph number
    /// keeps naming that paragraph after edits regroup the page (#2516), with the page object
    /// each listing was taken from, so a restore that puts a different physical page at the same
    /// position keeps the old keys and refuses the number instead of rebinding it.
    listed: HashMap<(DocId, usize), Listing>,
    /// Documents that lost a listing to the cap. A page of one with no listing is refused rather
    /// than read as "a number is a position", which the page may no longer match.
    evicted: HashSet<DocId>,
    /// What each undoable step did to the listed paragraph numbers: the keys a `text_edit` by
    /// number moved from the paragraph it replaced to the one it wrote, by the step it made. Undo
    /// and redo replay exactly these, so a number follows its own paragraph back and forth and
    /// no other step (a page replaced in place, a line edit) can rebind one.
    listing_effects: HashMap<pdfcraft_engine::HistoryStep, Vec<ListingEffect>>,
    /// Review sessions held for `ocr_words` (a guard and the pages read), by document.
    ocr_reviews: HashMap<DocId, OcrReview>,
    next_ocr_review: u64,
    /// What object_copy copied, for object_paste into any open document.
    objects_clipboard: Option<pdfcraft_engine::ObjectClipboard>,
    /// The header and footer ids handed out, by document (see `documents::HeaderFooterIds`).
    header_footer_ids: HashMap<DocId, documents::HeaderFooterIds>,
    /// The last serial a header and footer id was given; none is given twice.
    last_header_footer: u64,
    /// The last id a listing was given ([`Listing::id`]).
    last_listing: u64,
}

impl Default for Automation {
    fn default() -> Self {
        Self::new()
    }
}

impl Automation {
    pub fn new() -> Self {
        Self {
            session: Session::new(),
            root: None,
            roots: None,
            renderers: HashMap::new(),
            texts: TextCache::default(),
            listed: HashMap::new(),
            evicted: HashSet::new(),
            listing_effects: HashMap::new(),
            ocr_reviews: HashMap::new(),
            next_ocr_review: 0,
            objects_clipboard: None,
            header_footer_ids: HashMap::new(),
            last_header_footer: 0,
            last_listing: 0,
        }
    }

    /// Confine every path the tools read or write to `root` (relative paths resolve inside it).
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> std::io::Result<Self> {
        let root = root.into().canonicalize()?;
        if !root.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the root must be a folder"));
        }
        self.root = Some(root);
        Ok(self)
    }

    /// Confine the files the tools read to the read root and the files they write to the write
    /// root (`None`: no confinement). Applies on top of [`with_root`](Self::with_root) when both
    /// are set.
    pub fn with_automation_roots(mut self, roots: Option<Arc<file_access::AutomationRoots>>) -> Self {
        self.roots = roots;
        self
    }

    /// Use a fixed clock for saves (deterministic output in tests).
    pub fn with_clock(mut self, clock: fn() -> i64) -> Self {
        self.session = std::mem::take(&mut self.session).with_clock(clock);
        self
    }

    /// Multiply the time XFA form scripts may take (tests). See [`Session::with_xfa_time_scale`].
    pub fn with_xfa_time_scale(mut self, factor: u32) -> Self {
        self.session = std::mem::take(&mut self.session).with_xfa_time_scale(factor);
        self
    }

    /// The clock and time zone of a host without its own. See [`Session::with_wall_clock`].
    pub fn with_wall_clock(mut self, clock: fn() -> i64, utc_offset: fn() -> i64) -> Self {
        self.session = std::mem::take(&mut self.session).with_wall_clock(clock, utc_offset);
        self
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Save `bytes` that a caller writes on the session's behalf, such as `pdfcraft-cli run`
    /// saving a rendered page. With a root, it is confined like a tool's own output (a relative
    /// path resolves inside it). Written atomically either way (#2166), except to something
    /// that is not a regular file, such as `/dev/stdout` or a pipe, which is written as given.
    /// Returns where the file went.
    pub fn write_output(&self, path: &str, bytes: &[u8]) -> Result<PathBuf> {
        let target = self.resolve(path, true)?;
        let special = self.root.is_none() && self.roots.is_none() && std::fs::metadata(&target).is_ok_and(|m| !m.is_file() && !m.is_dir());
        if special {
            std::fs::write(&target, bytes).map_err(|e| failed(format!("{path}: {e}")))?;
        } else {
            write_atomic(&target, bytes)?;
        }
        Ok(target)
    }
}

#[cfg(test)]
mod tests;
