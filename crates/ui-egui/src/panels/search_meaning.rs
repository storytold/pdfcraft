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
use craft::ui::contract::{ActivateOn, Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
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
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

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

/// A document's indexed pages, and the bytes they were read from: a changed document is read again.
struct DocIndex {
    bytes: Arc<Vec<u8>>,
    pages: Vec<(usize, IndexedPage)>,
}

/// What the worker needs of a document.
struct Source {
    id: DocId,
    name: String,
    bytes: Arc<Vec<u8>>,
    config: RenderConfig,
    pages: usize,
    cached: Option<DocIndex>,
}

/// The worker's result: the question's vector, each document's index, and the documents cut at
/// [`MAX_PAGES_PER_DOC`].
struct Found {
    query: Vec<f32>,
    docs: Vec<(DocId, DocIndex)>,
    cut: Vec<String>,
}

/// A search under way.
struct Job {
    rx: Receiver<Result<Found, String>>,
    cancel: Arc<AtomicBool>,
    /// Pages read so far, of `total`.
    read: Arc<AtomicUsize>,
    total: usize,
}

#[derive(Default)]
pub(crate) struct MeaningSearch {
    query: String,
    /// The field takes the keyboard next pass.
    focus: bool,
    /// The question the results answer, and the documents searched for it (id, name) in tab order.
    asked: String,
    searched: Vec<(DocId, String)>,
    indexes: HashMap<DocId, DocIndex>,
    job: Option<Job>,
    /// Best first.
    hits: Vec<Hit>,
    current: Option<usize>,
    error: Option<String>,
    cut: Vec<String>,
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

    fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.explain_rx = None;
    }

    /// Take in finished work (each pass while the panel shows).
    fn poll(&mut self, ctx: &egui::Context, explain: Option<&meaning::Explainer>) {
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
                    Ok(found) => self.found(ctx, found, explain),
                    Err(e) if e == meaning::CANCELLED => {}
                    Err(e) => {
                        announce(ctx, e.clone(), Politeness::Assertive);
                        self.error = Some(e);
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
                match &answer {
                    Ok(text) => announce(ctx, text.clone(), Politeness::Polite),
                    Err(e) => announce(ctx, e.clone(), Politeness::Assertive),
                }
                self.explanation = Some(answer);
            }
        }
    }

    /// Rank the passages of the documents searched, then ask for the answer.
    fn found(&mut self, ctx: &egui::Context, found: Found, explain: Option<&meaning::Explainer>) {
        self.cut = found.cut;
        self.indexes.extend(found.docs);
        let order: Vec<DocId> = self.searched.iter().map(|(id, _)| *id).collect();
        let indexes = &self.indexes;
        let pages = order
            .iter()
            .enumerate()
            .filter_map(|(at, id)| indexes.get(id).map(|ix| (at, ix)))
            .flat_map(|(at, ix)| ix.pages.iter().map(move |(page, indexed)| ((at, *page), indexed)));
        let ranked = meaning::rank(&found.query, pages);
        self.hits = ranked
            .into_iter()
            .filter_map(|((at, page), range)| {
                let doc = *order.get(at)?;
                let text = &indexes.get(&doc)?.pages.iter().find(|(p, _)| *p == page)?.1.text;
                Some(Hit { doc, page, snippet: snippet(&text.text_of(range.clone())), range })
            })
            .collect();
        let n = self.hits.len().to_string();
        let said = if self.hits.is_empty() { tl!("No matches").to_string() } else { crate::i18n::fmt(tl!("{n} passages found"), &[("n", &n)]) };
        announce(ctx, said, Politeness::Polite);
        if let Some(explain) = explain {
            self.start_explain(explain.clone());
        }
    }

    /// Ask for a short answer from the best results, citing the file too when several documents were searched.
    fn start_explain(&mut self, explain: meaning::Explainer) {
        let many = self.searched.len() > 1;
        let best: Vec<(String, String)> = self
            .hits
            .iter()
            .take(meaning::EXPLAIN_PASSAGES)
            .filter_map(|h| {
                let text = &self.indexes.get(&h.doc)?.pages.iter().find(|(p, _)| *p == h.page)?.1.text;
                let page = format!("page {}", h.page.saturating_add(1));
                let from = match self.searched.iter().find(|(id, _)| *id == h.doc).filter(|_| many) {
                    Some((_, name)) => format!("{name}, {page}"),
                    None => page,
                };
                Some((from, text.text_of(h.range.clone())))
            })
            .collect();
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

    /// Forget documents no longer open.
    fn retain_open(&mut self, open: &[(DocId, String)]) {
        let is_open = |id: &DocId| open.iter().any(|(o, _)| o == id);
        self.indexes.retain(|id, _| is_open(id));
        if !self.hits.iter().all(|h| is_open(&h.doc)) {
            self.hits.retain(|h| is_open(&h.doc));
            // Indices moved: nothing is current until the next click.
            self.current = None;
        }
    }
}

/// `text` on one line, cut to [`SNIPPET_CHARS`].
fn snippet(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(SNIPPET_CHARS).collect();
    if flat.chars().count() > SNIPPET_CHARS {
        out.push('…');
    }
    out
}

/// Read each document's pages not indexed yet, index them, and embed the question. Stops once `cancel` is set.
fn work(embed: &Embedder, question: String, sources: Vec<Source>, cancel: &AtomicBool, read: &AtomicUsize) -> Result<Found, String> {
    let mut docs = Vec::with_capacity(sources.len());
    let mut cut = Vec::new();
    for s in sources {
        let mut ix = s.cached.filter(|c| Arc::ptr_eq(&c.bytes, &s.bytes)).unwrap_or_else(|| DocIndex { bytes: s.bytes.clone(), pages: Vec::new() });
        let limit = s.pages.min(MAX_PAGES_PER_DOC);
        if s.pages > limit {
            cut.push(s.name.clone());
        }
        let have: HashSet<usize> = ix.pages.iter().map(|(p, _)| *p).collect();
        let mut renderer = None;
        let mut texts = Vec::new();
        for page in 0..limit {
            if cancel.load(Ordering::Relaxed) {
                return Err(meaning::CANCELLED.into());
            }
            if !have.contains(&page) {
                let r = renderer.get_or_insert_with(|| PageRenderer::new(s.bytes.clone(), s.config.clone()));
                // A page whose text cannot be read is not searched, as in a search for words.
                if let Some(text) = r.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() }).text {
                    texts.push((page, text));
                }
            }
            read.fetch_add(1, Ordering::Relaxed);
        }
        ix.pages.extend(meaning::index(embed, texts, cancel)?);
        docs.push((s.id, ix));
    }
    let query = embed(&[question], true)?.into_iter().next().ok_or_else(|| tl!("The search model gave no answer.").to_string())?;
    Ok(Found { query, docs, cut })
}

/// Search the question in every open document (Enter).
fn ask(app: &mut PdfCraftApp, open: &[(DocId, String)]) {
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
        .filter_map(|(id, name)| {
            let doc = app.session.get(*id)?;
            Some(Source {
                id: *id,
                name: name.clone(),
                bytes: doc.display.clone(),
                config: app.session.render_config(*id).unwrap_or_default(),
                pages: doc.info.pages.len(),
                cached: ms.indexes.remove(id),
            })
        })
        .collect();
    let total = sources.iter().map(|s| s.pages.min(MAX_PAGES_PER_DOC)).sum();
    (ms.asked, ms.searched) = (question.clone(), scope);
    (ms.hits, ms.current, ms.error, ms.explanation) = (Vec::new(), None, None, None);
    ms.cut.clear();
    let (cancel, read) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (tx, rx) = std::sync::mpsc::channel();
    ms.job = Some(Job { rx, cancel: cancel.clone(), read: read.clone(), total });
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(move || {
        let _ = tx.send(work(&embed, question, sources, &cancel, &read));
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
    let mut open: Vec<(DocId, String)> = Vec::new();
    for v in &app.views {
        if !open.iter().any(|(id, ..)| *id == v.id)
            && let Some(doc) = app.session.get(v.id)
        {
            open.push((v.id, doc.display_name()));
        }
    }
    let ctx = ui.ctx().clone();
    let can_ask = app.meaning_source.is_some();
    let explain = app.explain_source.clone();
    let ms = &mut app.meaning_search;
    ms.retain_open(&open);
    ms.poll(&ctx, explain.as_ref());

    let hint = if can_ask { tl!("Find a file or ask a question") } else { tl!("Find a file") };
    let field = TextField::search(tl!("Search files").to_string(), Bind::bound(&mut ms.query)).placeholder(hint).submits().show(ui);
    // A measuring pass refuses the request: keep asking until one takes.
    if ms.focus && focus::request(&ctx, FocusTarget::Id(field.response.id)) {
        ms.focus = false;
    }
    let typed = ms.query.trim().to_owned();
    // Enter again on the question being searched leaves that search running.
    let running = ms.job.is_some() && typed == ms.asked;
    if can_ask && field.submitted && !typed.is_empty() && !open.is_empty() && !running {
        ask(app, &open);
        announce(&ctx, tl!("Searching…").to_string(), Politeness::Polite);
    }
    let ms = &mut app.meaning_search;
    let answered = !ms.asked.is_empty() && typed == ms.asked;

    let mut rows = Vec::new();
    // A search under way stays in sight while the field changes.
    if answered || ms.job.is_some() {
        status(ui, ms);
    }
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
            }
            rows.extend(ms.hits.iter().enumerate().filter(|(_, h)| h.doc == *doc).map(|(i, _)| Item::Hit(i)));
        }
    } else {
        let needle = typed.to_lowercase();
        if needle.is_empty() {
            rows.push(Item::Open);
        }
        rows.extend(open.iter().enumerate().filter(|(_, (_, name))| name.to_lowercase().contains(&needle)).map(|(at, _)| Item::File(at)));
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
                ListRow::new(open.get(*at).map_or_else(String::new, |(_, name)| name.clone())).icon(IconSpec::svg(IconId::new("file-text")))
            }
            Item::Doc(at) => ListRow::new(open.get(*at).map_or_else(String::new, |(_, name)| name.clone())).section_heading(),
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
            if let Some((id, _)) = open.get(at) {
                bring_forward(app, *id);
            }
        }
        Some(Item::Open) => {
            app.run_command(&ctx, "file.open");
        }
        _ => {}
    }
}

/// Where the last search stands: progress or error, documents cut short, and the answer.
fn status(ui: &mut egui::Ui, ms: &MeaningSearch) {
    if let Some(job) = ms.job.as_ref() {
        let read = job.read.load(Ordering::Relaxed).min(job.total);
        let status = if read < job.total {
            crate::i18n::fmt(tl!("Searching… {s} of {p} pages"), &[("s", &read.to_string()), ("p", &job.total.to_string())])
        } else {
            tl!("Searching…").to_string()
        };
        busy(ui, status);
    } else if let Some(e) = ms.error.as_ref() {
        Notice::new(Tone::Bad, e.clone()).show(ui);
    } else if ms.hits.is_empty() {
        Text::new(tl!("No matches").to_string()).show(ui);
    }
    for name in &ms.cut {
        let n = MAX_PAGES_PER_DOC.to_string();
        Notice::new(Tone::Warn, crate::i18n::fmt(tl!("Only the first {n} pages of {name} were searched."), &[("n", &n), ("name", name)])).show(ui);
    }
    if ms.explain_rx.is_some() {
        busy(ui, tl!("Writing an answer…").to_string());
    } else if let Some(answer) = ms.explanation.as_ref() {
        match answer {
            Ok(text) => Notice::new(Tone::Info, text.clone()).show(ui),
            Err(e) => Notice::new(Tone::Warn, e.clone()).show(ui),
        };
    }
}

/// A spinner and its text on one line.
fn busy(ui: &mut egui::Ui, text: String) {
    Row::new().show(ui, |ui, _| {
        Spinner::new().label(text.clone()).show(ui);
        Text::new(text.clone()).show(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_are_one_line_and_capped() {
        assert_eq!(snippet("No cats\n  without   consent."), "No cats without consent.");
        let long = snippet(&"word ".repeat(200));
        assert!(long.chars().count() <= SNIPPET_CHARS + 1 && long.ends_with('…'));
    }
}
