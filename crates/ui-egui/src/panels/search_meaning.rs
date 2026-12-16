//! The Search panel's Meaning mode: ranks the passages of this document, or of every open one, by how close they
//! are in meaning to a question (`crate::meaning`), and writes a short answer from the best ones, citing file and
//! page. Clicking a result opens its document there with the results highlighted.
//!
//! A worker thread reads each document's page text from its bytes, as copying text does, so a tab that has never
//! been shown needs nothing from the page view. What it indexed is kept per document until the document changes.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::{Radio, RadioGroup};
use craft::ui::contract::{Bind, CollectionEvent, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::{Spinner, Text};
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow};
use craft::ui::notices::Notice;
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::style::Span;
use craft::ui::text::TextField;
use pdfcraft_engine::DocId;
use pdfcraft_render::{PageRenderer, RenderConfig, RenderRequest, RequestKind};

use super::right::PanelResult;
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
    /// The panel searches by meaning instead of for words.
    pub on: bool,
    query: String,
    /// Every open document, not only the one shown.
    all_docs: bool,
    /// The question field takes the keyboard next pass.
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
    /// Switch to the Meaning mode with the question field focused.
    pub(crate) fn turn_on(&mut self) {
        self.on = true;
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
                    Err(e) => self.error = Some(e),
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
                if let Ok(text) = &answer {
                    announce(ctx, text.clone(), Politeness::Polite);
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
        self.indexes.retain(|id, _| open.iter().any(|(o, _)| o == id));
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

/// Search the question in this document or every open one (Enter or Search).
fn ask(app: &mut PdfCraftApp, open: &[(DocId, String)], this: DocId) {
    let Some(embed) = app.meaning_source.clone() else { return };
    let ms = &mut app.meaning_search;
    let question = ms.query.trim().to_owned();
    if question.is_empty() {
        return;
    }
    ms.stop();
    let scope: Vec<(DocId, String)> =
        if ms.all_docs && open.len() > 1 { open.to_vec() } else { open.iter().filter(|(id, _)| *id == this).cloned().collect() };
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
    // The tab in front when it shows the document, else its first tab.
    let shown = app.active.filter(|&a| app.views.get(a).is_some_and(|v| v.id == doc));
    let Some(index) = shown.or_else(|| app.views.iter().position(|v| v.id == doc)) else { return };
    app.active = Some(index);
    app.combine_tab.focused = false;
    if let Some(view) = app.views.get_mut(index) {
        view.show_passages(&passages, &target);
    }
}

/// A row of the results: a document's heading (when several were searched) or a result by its index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Item {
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

/// Draw the Meaning mode: question, where to search, progress, the answer, and the results by document.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) -> PanelResult {
    let result = PanelResult::default();
    let Some((_, this)) = app.active_ids() else { return result };
    // Each document once, in tab order (split view can show one document twice).
    let mut open: Vec<(DocId, String)> = Vec::new();
    for v in &app.views {
        if !open.iter().any(|(id, _)| *id == v.id)
            && let Some(doc) = app.session.get(v.id)
        {
            open.push((v.id, doc.display_name()));
        }
    }
    let ctx = ui.ctx().clone();
    let explain = app.explain_source.clone();
    let ms = &mut app.meaning_search;
    ms.retain_open(&open);
    ms.poll(&ctx, explain.as_ref());

    Text::new(tl!("Ask a question or describe what you're looking for").to_string()).show(ui);
    let field = TextField::search(tl!("Question").to_string(), Bind::bound(&mut ms.query))
        .placeholder(tl!("Describe what you're looking for"))
        .submits()
        .show(ui);
    if std::mem::take(&mut ms.focus) {
        focus::request(&ctx, FocusTarget::Id(field.response.id));
    }
    if open.len() > 1 {
        let all = crate::i18n::fmt(tl!("All open documents ({n})"), &[("n", &open.len().to_string())]);
        RadioGroup::new(tl!("Search in").to_string(), Bind::bound(&mut ms.all_docs)).show(ui, |ui, _| {
            Radio::new(false).label(tl!("This document").to_string()).show(ui);
            Radio::new(true).label(all.clone()).show(ui);
        });
    }
    let can_ask = !ms.query.trim().is_empty();
    let clicked = Button::new(tl!("Search").to_string()).enabled(can_ask).show(ui).clicked();
    if can_ask && (clicked || field.submitted) {
        ask(app, &open, this);
    }
    let ms = &mut app.meaning_search;

    if let Some(job) = ms.job.as_ref() {
        let read = job.read.load(Ordering::Relaxed).min(job.total);
        let status = if read < job.total {
            crate::i18n::fmt(tl!("Searching… {s} of {p} pages"), &[("s", &read.to_string()), ("p", &job.total.to_string())])
        } else {
            tl!("Searching…").to_string()
        };
        Row::new().show(ui, |ui, _| {
            Spinner::new().label(status.clone()).show(ui);
            Text::new(status.clone()).show(ui);
        });
    } else if let Some(e) = ms.error.as_ref() {
        Notice::new(Tone::Bad, e.clone()).show(ui);
    } else if !ms.asked.is_empty() && ms.query.trim() != ms.asked {
        Text::new(tl!("Press Enter to search").to_string()).show(ui);
    } else if !ms.asked.is_empty() && ms.hits.is_empty() {
        Text::new(tl!("No matches").to_string()).show(ui);
    }
    for name in &ms.cut {
        let text =
            crate::i18n::fmt(tl!("Only the first {n} pages of {name} were searched."), &[("n", &MAX_PAGES_PER_DOC.to_string()), ("name", name)]);
        Notice::new(Tone::Warn, text).show(ui);
    }
    if ms.explain_rx.is_some() {
        Row::new().show(ui, |ui, _| {
            Spinner::new().label(tl!("Writing an answer…").to_string()).show(ui);
            Text::new(tl!("Writing an answer…").to_string()).show(ui);
        });
    } else if let Some(answer) = ms.explanation.as_ref() {
        match answer {
            Ok(text) => Notice::new(Tone::Info, text.clone()).show(ui),
            Err(e) => Notice::new(Tone::Warn, e.clone()).show(ui),
        };
    }
    if ms.hits.is_empty() {
        return result;
    }

    // Results by document, documents in the order of their best result.
    let grouped = ms.searched.len() > 1;
    let mut docs: Vec<DocId> = Vec::new();
    for h in &ms.hits {
        if !docs.contains(&h.doc) {
            docs.push(h.doc);
        }
    }
    let mut rows = Vec::new();
    for (d, doc) in docs.iter().enumerate() {
        if grouped {
            rows.push(Item::Doc(d));
        }
        rows.extend(ms.hits.iter().enumerate().filter(|(_, h)| h.doc == *doc).map(|(i, _)| Item::Hit(i)));
    }
    let at = rows.iter().cloned().enumerate().map(|(i, r)| (r, i)).collect();
    let results = Results { rows, at };
    let current = ms.current.map(|i| Selection::single(Item::Hit(i))).unwrap_or_default();
    let (hits, searched) = (&ms.hits, &ms.searched);
    let out = List::<Item>::new(tl!("Search results").to_string())
        .select(SelectMode::Single)
        .selection(Bind::given(current))
        .natural_height(true)
        .show_items(ui, &results, &mut |key, _| match key {
            Item::Doc(d) => {
                let name = docs.get(*d).and_then(|id| searched.iter().find(|(o, _)| o == id)).map_or_else(String::new, |(_, n)| n.clone());
                ListRow::new(name).section_heading()
            }
            Item::Hit(i) => {
                let Some(h) = hits.get(*i) else { return ListRow::new(Label::Empty) };
                let page = crate::i18n::fmt(tl!("Page {label}"), &[("label", &h.page.saturating_add(1).to_string())]);
                ListRow::new(Label::Empty)
                    .lines(vec![Span::new(format!("{page} ")).muted(), Span::new(h.snippet.clone())])
                    .accessible_name(format!("{page}: {}", h.snippet))
                    .tooltip(tl!("Go to this result").to_string())
            }
        });
    let mut go_to = None;
    for event in &out.events {
        match event {
            CollectionEvent::Selection(SelectionChange::Set(keys)) => {
                if let Some(Item::Hit(i)) = keys.last() {
                    go_to = Some(*i);
                }
            }
            CollectionEvent::Activate(Item::Hit(i)) => go_to = Some(*i),
            _ => {}
        }
    }
    if let Some(i) = go_to {
        go(app, i);
    }
    result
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
