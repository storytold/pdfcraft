//! The Search sidebar (the mode bar's Search tab): the open files, filtered by name as you type, and on Enter a
//! search inside all of them by meaning (`crate::meaning`) with a short answer from the best passages, citing file
//! and page. Clicking a file shows it; clicking a result opens its document there with the results highlighted.
//!
//! A worker thread reads each document's page text from its bytes, as copying text does, so a tab that has never
//! been shown needs nothing from the page view. What it indexed is kept per document until the document changes.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use craft::behavior::{DisplayOrder, IconId, ItemSource, Selection};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{ActivateOn, Bind, CollectionEvent, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, clicked};
use craft::ui::display::{Spinner, Text};
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow};
use craft::ui::notices::Notice;
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::text::TextField;
use pdfcraft_engine::DocId;
use pdfcraft_render::{PageRenderer, PageText, RenderConfig, RenderRequest, RequestKind};

use crate::PdfCraftApp;
use crate::meaning::{self, Embedder, IndexedPage};

/// A document longer than this is searched in its first pages only, and the panel says so.
const MAX_PAGES_PER_DOC: usize = 2000;
/// Results show this much of their passage (chars).
const SNIPPET_CHARS: usize = 240;

/// One result: a passage of an open document.
struct Hit {
    doc: DocId,
    page: usize,
    range: Range<usize>,
    snippet: String,
}

/// A document's indexed pages, and the bytes and render settings they were read from: a changed document is read again.
struct DocIndex {
    bytes: Arc<Vec<u8>>,
    password: Option<Arc<str>>,
    layers: Arc<Vec<(i32, i32, bool)>>,
    pages: Vec<(usize, IndexedPage)>,
}

impl DocIndex {
    fn matches(&self, bytes: &Arc<Vec<u8>>, config: &RenderConfig) -> bool {
        Arc::ptr_eq(&self.bytes, bytes) && self.password == config.password && self.layers == config.layers
    }

    /// Look up an indexed page's text in O(log n) (`pages` is stored in ascending page order).
    fn page_text(&self, page: usize) -> Option<&Arc<PageText>> {
        let at = self.pages.binary_search_by_key(&page, |(p, _)| *p).ok()?;
        self.pages.get(at).map(|(_, indexed)| &indexed.text)
    }
}

/// What the worker needs of a document.
struct Source {
    id: DocId,
    name: String,
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    pages: usize,
    cached: Option<Arc<DocIndex>>,
    /// Already-extracted page text from open views, avoiding redundant PDF parsing on the worker thread.
    preloaded: HashMap<usize, Arc<PageText>>,
}

/// The worker's result: the question's vector, each document's index, whether any searchable text was found,
/// and the documents cut at [`MAX_PAGES_PER_DOC`].
struct Found {
    query: Vec<f32>,
    docs: Vec<(DocId, Arc<DocIndex>)>,
    cut: Vec<(DocId, String)>,
    had_text: bool,
}

/// A search under way.
struct Job {
    rx: Receiver<Result<Found, String>>,
    cancel: Arc<AtomicBool>,
    /// Pages read so far, of `total`.
    read: Arc<AtomicUsize>,
    total: usize,
    /// Unique passages embedded so far, of `passages_total`.
    embedded: Arc<AtomicUsize>,
    passages_total: Arc<AtomicUsize>,
}

#[derive(Default)]
pub(crate) struct MeaningSearch {
    query: String,
    /// The field takes the keyboard next pass.
    focus: bool,
    /// Search the field's words on the next pass (Search by meaning in the find bar).
    ask_now: bool,
    /// The question the results answer, and the documents searched for it (id, name, bytes) in tab order.
    asked: String,
    searched: Vec<(DocId, String, Arc<Vec<u8>>)>,
    indexes: HashMap<DocId, Arc<DocIndex>>,
    job: Option<Job>,
    /// Best first.
    hits: Vec<Hit>,
    /// Whether the searched documents had any extractable text passages at all.
    had_text: bool,
    current: Option<usize>,
    error: Option<String>,
    cut: Vec<(DocId, String)>,
    explain_rx: Option<Receiver<Result<String, String>>>,
    explanation: Option<Result<String, String>>,
}

impl Drop for MeaningSearch {
    fn drop(&mut self) {
        self.stop();
    }
}

impl MeaningSearch {
    /// Give the field the keyboard when the sidebar next shows.
    pub(crate) fn focus_field(&mut self) {
        self.focus = true;
    }

    /// Puts `words` in the field and searches them on the sidebar's next pass, as Enter would.
    pub(crate) fn ask_about(&mut self, words: String) {
        self.query = words;
        self.ask_now = true;
    }

    fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.explain_rx = None;
    }

    fn clear_results(&mut self) {
        self.asked.clear();
        self.searched.clear();
        self.hits.clear();
        self.had_text = false;
        self.current = None;
        self.error = None;
        self.cut.clear();
        self.explain_rx = None;
        self.explanation = None;
    }

    /// Take in finished work (each pass while the panel shows).
    fn poll(&mut self, ctx: &egui::Context, open: &[(DocId, String, Arc<Vec<u8>>)], explain: Option<&meaning::Explainer>) {
        if let Some(job) = self.job.as_ref() {
            ctx.request_repaint_after(Duration::from_millis(150));
            let answer = match job.rx.try_recv() {
                Ok(a) => Some(a),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(tl!("The search stopped unexpectedly.").to_string())),
            };
            if let Some(answer) = answer {
                self.job = None;
                match answer {
                    Ok(found) => self.found(ctx, open, found, explain),
                    Err(e) if e == meaning::CANCELLED => {}
                    Err(e) => {
                        if self.query.trim() == self.asked {
                            announce(ctx, e.clone(), Politeness::Assertive);
                            self.error = Some(e);
                        }
                    }
                }
            }
        }
        if let Some(rx) = self.explain_rx.as_ref() {
            ctx.request_repaint_after(Duration::from_millis(150));
            let answer = match rx.try_recv() {
                Ok(a) => Some(a),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(tl!("The answer stopped unexpectedly.").to_string())),
            };
            if let Some(answer) = answer {
                self.explain_rx = None;
                if self.query.trim() == self.asked {
                    match &answer {
                        Ok(text) => announce(ctx, text.clone(), Politeness::Polite),
                        Err(e) => announce(ctx, e.clone(), Politeness::Assertive),
                    }
                    self.explanation = Some(answer);
                }
            }
        }
    }

    /// Rank the passages of the documents searched, then ask for the answer.
    fn found(&mut self, ctx: &egui::Context, open: &[(DocId, String, Arc<Vec<u8>>)], found: Found, explain: Option<&meaning::Explainer>) {
        let same_open = |id: &DocId, bytes: &Arc<Vec<u8>>| open.iter().any(|(o, _, b)| o == id && Arc::ptr_eq(b, bytes));
        for (id, ix) in found.docs {
            if same_open(&id, &ix.bytes) {
                self.indexes.insert(id, ix);
            }
        }
        // The user already edited the field while the search ran: keep the cached indexes, skip stale results.
        if self.query.trim() != self.asked {
            self.clear_results();
            return;
        }
        self.searched.retain(|(id, _, bytes)| same_open(id, bytes));
        if self.searched.is_empty() {
            self.clear_results();
            return;
        }
        self.cut = found.cut.into_iter().filter(|(id, _)| self.searched.iter().any(|(s, _, _)| s == id)).collect();
        self.had_text = found.had_text;
        let order: Vec<DocId> = self.searched.iter().map(|(id, _, _)| *id).collect();
        let indexes = &self.indexes;
        let pages = order
            .iter()
            .enumerate()
            .filter_map(|(at, id)| indexes.get(id).map(|ix| (at, ix)))
            .flat_map(|(at, ix)| ix.pages.iter().map(move |(page, indexed)| ((at, *page), indexed)));
        let ranked = if found.had_text { meaning::rank(&found.query, pages) } else { Vec::new() };
        self.hits = ranked
            .into_iter()
            .filter_map(|((at, page), range)| {
                let doc = *order.get(at)?;
                let text = indexes.get(&doc)?.page_text(page)?;
                Some(Hit { doc, page, snippet: snippet(&text.text_of(range.clone())), range })
            })
            .collect();
        let n = self.hits.len().to_string();
        let said = if !self.had_text {
            no_text_message(self.searched.len()).to_string()
        } else if self.hits.is_empty() {
            tl!("No matches").to_string()
        } else {
            crate::i18n::fmt(tl!("{n} passages found"), &[("n", &n)])
        };
        announce(ctx, said, Politeness::Polite);
        for (_, name) in &self.cut {
            let max = MAX_PAGES_PER_DOC.to_string();
            announce(
                ctx,
                crate::i18n::fmt(tl!("Only the first {n} pages of {name} were searched."), &[("n", &max), ("name", name)]),
                Politeness::Polite,
            );
        }
        if let Some(explain) = explain {
            self.start_explain(explain.clone());
        }
    }

    /// Ask for a short answer from the best distinct results, citing the file too when several documents were searched.
    fn start_explain(&mut self, explain: meaning::Explainer) {
        let many = self.searched.len() > 1;
        let mut seen = HashSet::new();
        let mut best: Vec<(String, String)> = Vec::new();
        for h in &self.hits {
            if best.len() == meaning::EXPLAIN_PASSAGES {
                break;
            }
            let Some(text) = self.indexes.get(&h.doc).and_then(|ix| ix.page_text(h.page)) else { continue };
            let excerpt = text.text_of(h.range.clone());
            // Skip duplicate boilerplate (such as a repeated header/footer) so the answer reads distinct evidence.
            if !seen.insert(excerpt.trim().to_owned()) {
                continue;
            }
            let page = format!("page {}", h.page.saturating_add(1));
            let from = match self.searched.iter().find(|(id, _, _)| *id == h.doc).filter(|_| many) {
                Some((_, name, _)) => format!("{name}, {page}"),
                None => page,
            };
            best.push((from, excerpt));
        }
        if best.is_empty() {
            return;
        }
        let question = self.asked.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.explain_rx = Some(rx);
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(move || {
            let _ = tx.send(explain(&question, &best));
        });
        #[cfg(target_arch = "wasm32")]
        let _ = (explain, question, best, tx);
    }

    /// Forget documents that closed or changed since they were indexed.
    fn retain_open(&mut self, open: &[(DocId, String, Arc<Vec<u8>>)]) {
        let same_open = |id: &DocId, bytes: &Arc<Vec<u8>>| open.iter().any(|(o, _, b)| o == id && Arc::ptr_eq(b, bytes));
        self.indexes.retain(|id, ix| same_open(id, &ix.bytes));
        let had_searched = !self.searched.is_empty();
        if self.searched.iter().any(|(id, _, b)| !same_open(id, b)) {
            self.searched.retain(|(id, _, b)| same_open(id, b));
            self.cut.retain(|(id, _)| self.searched.iter().any(|(s, _, _)| s == id));
        }
        let still_searched = |doc: &DocId| self.searched.iter().any(|(id, _, _)| id == doc);
        if self.hits.iter().any(|h| !still_searched(&h.doc)) {
            self.hits.retain(|h| still_searched(&h.doc));
            // Indices moved: nothing is current until the next click.
            self.current = None;
            // The written answer may cite a document that closed or changed.
            self.explain_rx = None;
            self.explanation = None;
        }
        if open.is_empty() || (had_searched && self.searched.is_empty() && self.job.is_none()) {
            if open.is_empty() {
                self.stop();
            }
            self.clear_results();
        }
    }
}

/// `text` on one line, cut to [`SNIPPET_CHARS`] on a word boundary when possible.
fn snippet(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = flat.chars();
    let head: String = chars.by_ref().take(SNIPPET_CHARS).collect();
    if chars.next().is_none() {
        return head;
    }
    let cut = match head.rfind(' ') {
        Some(at) if at > head.len() / 2 => &head[..at],
        _ => head.as_str(),
    };
    format!("{cut}…")
}

/// Read each document's pages not indexed yet, index them, and embed the question. Stops once `cancel` is set.
fn work(
    embed: &Embedder,
    question: String,
    sources: Vec<Source>,
    cancel: &AtomicBool,
    read: &AtomicUsize,
    embedded: &AtomicUsize,
    passages_total: &AtomicUsize,
) -> Result<Found, String> {
    let mut docs = Vec::with_capacity(sources.len());
    let mut cut = Vec::new();
    for s in sources {
        if cancel.load(Ordering::Relaxed) {
            return Err(meaning::CANCELLED.into());
        }
        let limit = s.pages.min(MAX_PAGES_PER_DOC);
        if s.pages > limit {
            cut.push((s.id, s.name.clone()));
        }
        if let Some(cached) = s.cached.filter(|c| c.matches(&s.bytes, &s.config)) {
            read.fetch_add(limit, Ordering::Relaxed);
            docs.push((s.id, cached));
            continue;
        }
        let mut renderer = None;
        let mut texts = Vec::new();
        for page in 0..limit {
            if cancel.load(Ordering::Relaxed) {
                return Err(meaning::CANCELLED.into());
            }
            if let Some(text) = s.preloaded.get(&page) {
                texts.push((page, text.clone()));
            } else {
                let r = renderer.get_or_insert_with(|| PageRenderer::new(s.bytes.clone(), s.config.clone()));
                // A page whose text cannot be read is not searched, as in a search for words.
                if let Some(text) = r.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() }).text {
                    texts.push((page, text));
                }
            }
            read.fetch_add(1, Ordering::Relaxed);
        }
        let pages = meaning::index_with_progress(embed, texts, cancel, Some(embedded), Some(passages_total))?;
        docs.push((s.id, Arc::new(DocIndex { bytes: s.bytes, password: s.config.password, layers: s.config.layers, pages })));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(meaning::CANCELLED.into());
    }
    let had_text = docs.iter().any(|(_, ix)| ix.pages.iter().any(|(_, p)| !p.passages.is_empty()));
    let query = if had_text {
        embed(&[question], true)?.into_iter().next().ok_or_else(|| tl!("The search model gave no answer.").to_string())?
    } else {
        Vec::new()
    };
    Ok(Found { query, docs, cut, had_text })
}

/// Search the question in every open document (Enter).
fn ask(app: &mut PdfCraftApp, open: &[(DocId, String, Arc<Vec<u8>>)]) {
    let Some(embed) = app.meaning_source.clone() else { return };
    let ms = &mut app.meaning_search;
    let question = ms.query.trim().to_owned();
    if question.is_empty() {
        return;
    }
    ms.stop();
    let scope = open.to_vec();
    let sources: Vec<Source> = scope
        .iter()
        .filter_map(|(id, name, bytes)| {
            let doc = app.session.get(*id)?;
            let preloaded = app.views.iter().find(|v| v.id == *id).map(|v| v.session.texts.clone()).unwrap_or_default();
            Some(Source {
                id: *id,
                name: name.clone(),
                bytes: bytes.clone(),
                config: app.session.render_config(*id).unwrap_or_default(),
                pages: doc.info.pages.len(),
                cached: ms.indexes.get(id).cloned(),
                preloaded,
            })
        })
        .collect();
    let total = sources.iter().map(|s| s.pages.min(MAX_PAGES_PER_DOC)).sum();
    (ms.asked, ms.searched) = (question.clone(), scope);
    (ms.hits, ms.had_text, ms.current, ms.error, ms.explanation) = (Vec::new(), true, None, None, None);
    ms.cut.clear();
    let cancel = Arc::new(AtomicBool::new(false));
    let read = Arc::new(AtomicUsize::new(0));
    let embedded = Arc::new(AtomicUsize::new(0));
    let passages_total = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    ms.job = Some(Job { rx, cancel: cancel.clone(), read: read.clone(), total, embedded: embedded.clone(), passages_total: passages_total.clone() });
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || {
        let _ = tx.send(work(&embed, question, sources, &cancel, &read, &embedded, &passages_total));
    });
    #[cfg(target_arch = "wasm32")]
    let _ = (embed, question, sources, tx);
}

/// Show result `i`: bring its document forward and highlight that document's results there, at this one.
fn go(app: &mut PdfCraftApp, i: usize) {
    let ms = &mut app.meaning_search;
    let Some(hit) = ms.hits.get(i) else { return };
    let doc = hit.doc;
    let target = (hit.page, hit.range.clone());
    let passages: Vec<(usize, Range<usize>)> = ms.hits.iter().filter(|h| h.doc == doc).map(|h| (h.page, h.range.clone())).collect();
    ms.current = Some(i);
    if let Some(view) = bring_forward(app, doc).and_then(|index| app.views.get_mut(index)) {
        view.show_passages(&passages, &target);
    }
}

/// Bring `doc` forward: the tab in front when it shows the document, else its first tab.
fn bring_forward(app: &mut PdfCraftApp, doc: DocId) -> Option<usize> {
    let shown = app.active.filter(|&a| app.views.get(a).is_some_and(|v| v.id == doc));
    let index = shown.or_else(|| app.views.iter().position(|v| v.id == doc))?;
    app.active = Some(index);
    app.combine_tab.focused = false;
    app.ocr_verify.open = false;
    if let Some(view) = app.views.get_mut(index) {
        view.organize = false;
    }
    Some(index)
}

/// A row of the sidebar: Open a file, an open file (by its place in tab order), or, after a search, a document's
/// heading or a result by its index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Item {
    Open,
    File(usize),
    Doc(usize),
    Hit(usize),
}

struct Results {
    rows: Vec<Item>,
    at: HashMap<Item, usize>,
}

impl DisplayOrder<Item> for Results {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> Item {
        self.rows.get(at).cloned().unwrap_or(Item::Doc(0))
    }

    fn index_of(&self, key: &Item) -> Option<usize> {
        self.at.get(key).copied()
    }
}

impl ItemSource<Item> for Results {}

/// Draw the Search sidebar: the field, then the open files, or what the last search found while the field holds it.
pub(crate) fn sidebar(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    // Each document once, in tab order (split view can show one document twice).
    let mut open: Vec<(DocId, String, Arc<Vec<u8>>)> = Vec::new();
    for v in &app.views {
        if !open.iter().any(|(id, ..)| *id == v.id)
            && let Some(doc) = app.session.get(v.id)
        {
            open.push((v.id, doc.display_name(), doc.display.clone()));
        }
    }
    let ctx = ui.ctx().clone();
    let can_ask = app.meaning_source.is_some();
    let explain = app.explain_source.clone();
    let ms = &mut app.meaning_search;
    ms.retain_open(&open);
    ms.poll(&ctx, &open, explain.as_ref());

    let hint = if can_ask { tl!("Find a file or ask a question") } else { tl!("Find a file") };
    let field = TextField::search(tl!("Search files").to_string(), Bind::bound(&mut ms.query)).placeholder(hint).submits().show(ui);
    // A measuring pass refuses the request: keep asking until one takes.
    if ms.focus && focus::request(&ctx, FocusTarget::Id(field.response.id)) {
        ms.focus = false;
    }
    let typed = ms.query.trim().to_owned();
    if field.escaped && ms.job.is_some() {
        ms.stop();
        ms.clear_results();
        announce(&ctx, tl!("Search cancelled.").to_string(), Politeness::Polite);
    }
    // Enter again on the question being searched leaves that search running.
    let running = ms.job.is_some() && typed == ms.asked;
    let ask_now = std::mem::take(&mut ms.ask_now);
    if can_ask && (field.submitted || ask_now) && !typed.is_empty() && !open.is_empty() && !running {
        ask(app, &open);
        announce(&ctx, tl!("Searching…").to_string(), Politeness::Polite);
    }
    let ms = &mut app.meaning_search;
    let answered = !ms.asked.is_empty() && typed == ms.asked;

    let mut rows = Vec::new();
    // A search under way stays in sight while the field changes.
    let action = if answered || ms.job.is_some() { status(ui, ms, can_ask && !open.is_empty(), explain.is_some()) } else { StatusAction::None };
    match action {
        StatusAction::CancelSearch => {
            ms.stop();
            ms.clear_results();
            announce(&ctx, tl!("Search cancelled.").to_string(), Politeness::Polite);
        }
        StatusAction::CancelExplain => {
            ms.explain_rx = None;
            announce(&ctx, tl!("Answer cancelled.").to_string(), Politeness::Polite);
        }
        StatusAction::RetrySearch => {
            ask(app, &open);
            announce(&ctx, tl!("Searching…").to_string(), Politeness::Polite);
        }
        StatusAction::RetryExplain => {
            ms.explanation = None;
            if let Some(ex) = explain {
                ms.start_explain(ex);
                announce(&ctx, tl!("Writing an answer…").to_string(), Politeness::Polite);
            }
        }
        StatusAction::None => {}
    }
    let ms = &mut app.meaning_search;
    let answered = !ms.asked.is_empty() && typed == ms.asked;
    if answered {
        // Results by document, documents in the order of their best result.
        let mut docs: Vec<DocId> = Vec::new();
        for h in &ms.hits {
            if !docs.contains(&h.doc) {
                docs.push(h.doc);
            }
        }
        for doc in &docs {
            if let Some(at) = open.iter().position(|(id, ..)| id == doc) {
                rows.push(Item::Doc(at));
                rows.extend(ms.hits.iter().enumerate().filter(|(_, h)| h.doc == *doc).map(|(i, _)| Item::Hit(i)));
            }
        }
    } else {
        let needle = typed.to_lowercase();
        if needle.is_empty() {
            rows.push(Item::Open);
        }
        rows.extend(open.iter().enumerate().filter(|(_, (_, name, _))| name.to_lowercase().contains(&needle)).map(|(at, _)| Item::File(at)));
        if open.is_empty() {
            Text::new(tl!("No PDFs are open.").to_string()).show(ui);
        } else if rows.is_empty() {
            let none = if can_ask { tl!("No file has that name. Press Enter to search inside the files.") } else { tl!("No file has that name.") };
            Text::new(none.to_string()).show(ui);
        }
    }
    if rows.is_empty() {
        return;
    }

    let shown = app.active.and_then(|i| app.views.get(i)).map(|v| v.id);
    let current = match ms.current {
        Some(i) if answered => Selection::single(Item::Hit(i)),
        _ if !answered => open.iter().position(|(id, ..)| Some(*id) == shown).map(|at| Selection::single(Item::File(at))).unwrap_or_default(),
        _ => Selection::default(),
    };
    let at = rows.iter().cloned().enumerate().map(|(i, r)| (r, i)).collect();
    let list = Results { rows, at };
    let hits = &ms.hits;
    let label = if answered { tl!("Search results") } else { tl!("Files") };
    // Arrows move through the list; Enter or a click opens what is picked, so browsing never switches documents.
    let out = List::<Item>::new(label.to_string())
        .select(SelectMode::Single)
        .arrows_select(false)
        .activate(ActivateOn::Click)
        .selection(Bind::given(current))
        .natural_height(true)
        .show_items(ui, &list, &mut |key, _| match key {
            Item::Open => ListRow::new(tl!("Open a file…").to_string()).icon(IconSpec::svg(IconId::new("folder_open"))),
            Item::File(at) => {
                ListRow::new(open.get(*at).map_or_else(String::new, |(_, name, _)| name.clone())).icon(IconSpec::svg(IconId::new("file-text")))
            }
            Item::Doc(at) => ListRow::new(open.get(*at).map_or_else(String::new, |(_, name, _)| name.clone())).section_heading(),
            Item::Hit(i) => {
                let Some(h) = hits.get(*i) else { return ListRow::new(Label::Empty) };
                let page = crate::i18n::fmt(tl!("Page {label}"), &[("label", &h.page.saturating_add(1).to_string())]);
                // The words found lead; the page is the quiet line under them.
                ListRow::new(h.snippet.clone()).detail(page.clone()).accessible_name(format!("{page}: {}", h.snippet))
            }
        });
    let picked = out.events.iter().rev().find_map(|e| if let CollectionEvent::Activate(key) = e { Some(key.clone()) } else { None });
    match picked {
        Some(Item::Hit(i)) => go(app, i),
        Some(Item::File(at)) => {
            if let Some((id, _, _)) = open.get(at) {
                bring_forward(app, *id);
            }
        }
        Some(Item::Open) => {
            app.run_command(&ctx, "file.open");
        }
        _ => {}
    }
}

enum StatusAction {
    None,
    CancelSearch,
    CancelExplain,
    RetrySearch,
    RetryExplain,
}

fn no_text_message(docs: usize) -> &'static str {
    if docs > 1 {
        tl!("No searchable text in these files. Run Scan & OCR ▸ Recognize Text first.")
    } else {
        tl!("No searchable text in this file. Run Scan & OCR ▸ Recognize Text first.")
    }
}

/// Where the last search stands: progress or error, documents cut short, and the answer.
fn status(ui: &mut egui::Ui, ms: &MeaningSearch, can_retry: bool, can_explain: bool) -> StatusAction {
    let mut action = StatusAction::None;
    if let Some(job) = ms.job.as_ref() {
        let read = job.read.load(Ordering::Relaxed).min(job.total);
        let embedded = job.embedded.load(Ordering::Relaxed);
        let passages_total = job.passages_total.load(Ordering::Relaxed);
        let label = if read < job.total {
            crate::i18n::fmt(tl!("Reading pages… {s} of {p}"), &[("s", &read.to_string()), ("p", &job.total.to_string())])
        } else if passages_total > 0 && embedded < passages_total {
            crate::i18n::fmt(tl!("Indexing passages… {s} of {p}"), &[("s", &embedded.to_string()), ("p", &passages_total.to_string())])
        } else {
            tl!("Searching…").to_string()
        };
        if busy(ui, &label) {
            action = StatusAction::CancelSearch;
        }
    } else if let Some(e) = ms.error.as_ref() {
        Notice::new(Tone::Bad, e.clone()).show(ui);
        if can_retry && clicked(&Button::new(tl!("Retry").to_string()).show(ui)) {
            action = StatusAction::RetrySearch;
        }
    } else if ms.hits.is_empty() {
        if !ms.had_text {
            Notice::new(Tone::Info, no_text_message(ms.searched.len()).to_string()).show(ui);
        } else {
            Text::new(tl!("No matches").to_string()).show(ui);
        }
    }
    for (_, name) in &ms.cut {
        let n = MAX_PAGES_PER_DOC.to_string();
        Notice::new(Tone::Warn, crate::i18n::fmt(tl!("Only the first {n} pages of {name} were searched."), &[("n", &n), ("name", name)])).show(ui);
    }
    if ms.explain_rx.is_some() {
        if busy(ui, tl!("Writing an answer…")) {
            action = StatusAction::CancelExplain;
        }
    } else if let Some(answer) = ms.explanation.as_ref() {
        match answer {
            Ok(text) => {
                Notice::new(Tone::Info, text.clone()).show(ui);
            }
            Err(e) => {
                Notice::new(Tone::Warn, e.clone()).show(ui);
                if can_explain && clicked(&Button::new(tl!("Retry answer").to_string()).show(ui)) {
                    action = StatusAction::RetryExplain;
                }
            }
        }
    }
    action
}

/// A spinner, its visible text, and a Cancel button on one line. Returns `true` when Cancel is clicked.
fn busy(ui: &mut egui::Ui, text: &str) -> bool {
    let mut cancelled = false;
    Row::new().show(ui, |ui, _| {
        Spinner::new().show(ui);
        Text::new(text.to_owned()).show(ui);
        if clicked(&Button::new(tl!("Cancel").to_string()).show(ui)) {
            cancelled = true;
        }
    });
    cancelled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_are_one_line_and_capped() {
        assert_eq!(snippet("No cats\n  without   consent."), "No cats without consent.");
        let long = snippet(&"word ".repeat(200));
        assert!(long.chars().count() <= SNIPPET_CHARS + 1 && long.ends_with("word…"), "{long:?}");
    }
}
