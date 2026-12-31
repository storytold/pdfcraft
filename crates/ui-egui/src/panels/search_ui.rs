//! Edit ▸ Advanced Search (⇧⌘F): the search in a side panel that lists every match with its
//! context, page by page; click a result to go to it. It shares the find bar's search.
// PLAN: assumed `super::right::PanelResult` (pdf-chrome-w13).

use std::collections::HashMap;

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, Politeness, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::style::Span;
use craft::ui::text::TextField;
use pdfcraft_engine::search::{Options, Scan, Snapshot};
use pdfcraft_render::PageInfo;

use super::right::PanelResult;
use crate::PdfCraftApp;
use crate::canvas::Revealed;

/// Glyphs of context shown on each side of a match.
const CONTEXT: usize = 36;
/// The most results listed.
const MAX_RESULTS: usize = 2000;

/// A row of the results: a page's heading or a match by its index in the search's matches.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Hit {
    Page(usize),
    Match(usize),
}

/// The results in display order.
struct Results {
    rows: Vec<Hit>,
    at: HashMap<Hit, usize>,
}

impl DisplayOrder<Hit> for Results {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn key(&self, at: usize) -> Hit {
        self.rows.get(at).cloned().unwrap_or(Hit::Page(0))
    }

    fn index_of(&self, key: &Hit) -> Option<usize> {
        self.at.get(key).copied()
    }
}

impl ItemSource<Hit> for Results {}

/// Says that the list stops at [`MAX_RESULTS`] when the search found more: the count above it includes them all.
fn limit_notice(ui: &mut egui::Ui, found: usize) {
    if found > MAX_RESULTS {
        Notice::new(Tone::Warn, crate::i18n::fmt(tl!("Only the first {n} instances are listed."), &[("n", &MAX_RESULTS.to_string())]))
            .layout(NoticeLayout::Inline)
            .announce(Politeness::Polite)
            .show(ui);
    }
}

/// Draw the Search panel with its query, options, progress and clickable result excerpts.
pub(crate) fn show(app: &mut PdfCraftApp, ui: &mut egui::Ui) -> PanelResult {
    Checkbox::new(Bind::bound(&mut app.global_search.all)).label(tl!("All open documents")).show(ui);
    if app.global_search.all {
        show_global(app, ui);
        return PanelResult::default();
    }
    app.global_search.clear();
    let result = PanelResult::default();
    let Some((index, id)) = app.active_ids() else { return result };
    let page_info: &[PageInfo] = app.session.get(id).map_or(&[], |d| &d.info.pages);
    let pages = page_info.len();
    let Some(view) = app.views.get_mut(index) else { return result };
    let searched = view.session.texts.len() + view.session.text_failed.len();
    let Some(find) = view.find.as_mut() else { return result };
    find.in_panel = true;
    Text::new(tl!("What word or phrase would you like to search for?").to_string()).show(ui);
    let field = TextField::search(tl!("Search").to_string(), Bind::bound(&mut find.query)).placeholder(tl!("Search")).select_on_focus().show(ui);
    // The bar was asked for (⇧⌘F, also with the panel open): the field takes the focus once.
    if find.bar.taken() {
        focus::request(ui.ctx(), FocusTarget::Id(field.response.id));
    }
    let before = (find.options.whole_word, find.options.match_case);
    Row::new().show(ui, |ui, _| {
        Checkbox::new(Bind::bound(&mut find.options.whole_word)).label(tl!("Whole words only").to_string()).show(ui);
        Checkbox::new(Bind::bound(&mut find.options.match_case)).label(tl!("Case-sensitive").to_string()).show(ui);
    });
    if before != (find.options.whole_word, find.options.match_case) {
        find.case_query.clear();
    }
    if find.query != find.case_query {
        view.rerun_find();
    }
    let Some(find) = view.find.as_ref() else { return result };
    let matches = find.matches.matches();
    let status = if find.query.trim().is_empty() {
        String::new()
    } else if matches.is_empty() && searched < pages {
        crate::i18n::fmt(tl!("Searching… {s} of {p} pages"), &[("s", &searched.to_string()), ("p", &pages.to_string())])
    } else {
        let n = matches.len();
        let more = if searched < pages {
            crate::i18n::fmt(tl!(" (searching… {s} of {p} pages)"), &[("s", &searched.to_string()), ("p", &pages.to_string())])
        } else {
            String::new()
        };
        // English keeps its singular; Chinese has no plural.
        let count = if n == 1 { crate::i18n::fmt(tl!("1 instance"), &[]) } else { crate::i18n::fmt(tl!("{n} instances"), &[("n", &n.to_string())]) };
        format!("{count}{more}")
    };
    if !status.is_empty() {
        Text::new(status).show(ui);
    }
    limit_notice(ui, matches.len());
    let mut rows = Vec::new();
    let mut last_page = None;
    for (i, m) in matches.iter().enumerate().take(MAX_RESULTS) {
        if !view.session.texts.contains_key(&m.page) {
            continue;
        }
        if last_page != Some(m.page) {
            rows.push(Hit::Page(m.page));
            last_page = Some(m.page);
        }
        rows.push(Hit::Match(i));
    }
    let at = rows.iter().cloned().enumerate().map(|(i, h)| (h, i)).collect();
    let results = Results { rows, at };
    let current = find.matches.current().map(|i| Selection::single(Hit::Match(i))).unwrap_or_default();
    // The list keeps its scroll between passes, so a new search (or a new current match) asks it once to show the
    // current match; the reader's own scrolling is left alone otherwise. A new search with no listed current match
    // shows the first row.
    let shown = Revealed {
        query: find.case_query.clone(),
        whole_word: find.options.whole_word,
        match_case: find.options.match_case,
        current: find.matches.current_match().cloned(),
    };
    let new_search = find
        .revealed
        .as_ref()
        .is_none_or(|last| (&last.query, last.whole_word, last.match_case) != (&shown.query, shown.whole_word, shown.match_case));
    let reveal = (find.revealed.as_ref() != Some(&shown))
        .then(|| {
            let listed = find.matches.current().map(Hit::Match).filter(|key| results.index_of(key).is_some());
            listed.or_else(|| results.rows.first().filter(|_| new_search).cloned())
        })
        .flatten();
    let flat = |s: String| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut list = List::<Hit>::new(tl!("Search results").to_string())
        // Each view's list keeps its own scroll: one tab's results never open where another's were left.
        .id_salt(view.pane.key)
        .select(SelectMode::Single)
        .selection(Bind::given(current))
        // The dock clips the panel. Let the list scroll below the fixed query and options.
        .natural_height(false);
    if let Some(key) = reveal {
        list = list.reveal(key);
    }
    let out = list.show_items(ui, &results, &mut |key, _| match key {
        Hit::Page(p) => {
            // The page's label (iv, A-1), as the page box and the other panels show it.
            let label = page_info.get(*p).map_or_else(|| (p + 1).to_string(), |info| info.label.clone());
            ListRow::new(crate::i18n::fmt(tl!("Page {label}"), &[("label", &label)])).section_heading()
        }
        Hit::Match(i) => {
            let Some(m) = matches.get(*i) else { return ListRow::new(Label::Empty) };
            let Some(text) = view.session.texts.get(&m.page) else { return ListRow::new(Label::Empty) };
            let n = text.glyphs.len();
            let range = &m.range;
            let before = flat(text.text_of(range.start.saturating_sub(CONTEXT)..range.start.min(n)));
            let hit = flat(text.text_of(range.start.min(n)..range.end.min(n)));
            let after = flat(text.text_of(range.end.min(n)..range.end.saturating_add(CONTEXT).min(n)));
            let name = format!("…{before} {hit} {after}…");
            ListRow::new(Label::Empty)
                .lines(vec![Span::new(format!("…{before} ")).muted(), Span::new(hit).highlight().strong(), Span::new(format!(" {after}…")).muted()])
                .accessible_name(name)
                .tooltip(tl!("Go to this result").to_string())
        }
    });
    if let Some(find) = view.find.as_mut() {
        find.revealed = Some(shown);
    }
    let mut go = None;
    for event in &out.events {
        match event {
            CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => {
                if let Some(Hit::Match(i)) = keys.last() {
                    go = Some(*i);
                }
            }
            CollectionEvent::Activate(Hit::Match(i)) => go = Some(*i),
            _ => {}
        }
    }
    if let Some(i) = go {
        view.go_to_match(i);
    }
    result
}

#[derive(Default)]
pub(crate) struct GlobalSearch {
    all: bool,
    options: Options,
    scan: Scan,
}

impl GlobalSearch {
    pub(crate) fn clear(&mut self) {
        if !self.scan.documents.is_empty() {
            self.scan.reset(Vec::new(), Options::default());
        }
    }
}

fn show_global(app: &mut PdfCraftApp, ui: &mut egui::Ui) {
    let state = &mut app.global_search;
    TextField::search(tl!("Search"), Bind::bound(&mut state.options.query)).show(ui);
    Row::new().show(ui, |ui, _| {
        Checkbox::new(Bind::bound(&mut state.options.whole_words)).label(tl!("Whole words only")).show(ui);
        Checkbox::new(Bind::bound(&mut state.options.case_sensitive)).label(tl!("Case-sensitive")).show(ui);
    });
    let documents = app.session.docs().iter().map(Snapshot::new).collect::<Vec<_>>();
    if !state.scan.unchanged(&documents, &state.options) {
        state.scan.reset(documents, state.options.clone());
    }
    if state.options.query.trim().is_empty() {
        return;
    }
    state.scan.poll(None);
    let status = if !state.scan.finished {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        if Button::new(tl!("Cancel")).show(ui).clicked() {
            state.scan.cancel();
        }
        crate::i18n::fmt(tl!("Searching… {s} of {p} pages"), &[("s", &state.scan.searched.to_string()), ("p", &state.scan.total_pages().to_string())])
    } else if state.scan.cancelled {
        if Button::new(tl!("Search")).show(ui).clicked() {
            state.scan.reset(state.scan.documents.clone(), state.options.clone());
            ui.ctx().request_repaint();
        }
        tl!("Cancelled").to_owned()
    } else {
        crate::i18n::fmt(tl!("Results shown: {n}"), &[("n", &state.scan.results.len().to_string())])
    };
    Text::new(status).show(ui);
    if state.scan.truncated {
        Notice::new(Tone::Warn, tl!("Showing the first 2,000 results — more matches may exist."))
            .layout(NoticeLayout::Inline)
            .announce(Politeness::Polite)
            .show(ui);
    }
    if state.scan.warning_count > 0 {
        Notice::new(Tone::Warn, crate::i18n::fmt(tl!("Search could not read {n} pages."), &[("n", &state.scan.warning_count.to_string())]))
            .layout(NoticeLayout::Inline)
            .announce(Politeness::Polite)
            .show(ui);
    }

    let rows = Results {
        rows: (0..state.scan.results.len()).map(Hit::Match).collect(),
        at: (0..state.scan.results.len()).map(|i| (Hit::Match(i), i)).collect(),
    };
    let out =
        List::<Hit>::new(tl!("Search results")).select(SelectMode::Single).activate(ActivateOn::Click).show_items(ui, &rows, &mut |key, icx| {
            let Hit::Match(index) = key else { return ListRow::new("") };
            let Some(hit) = state.scan.results.get(*index) else { return ListRow::new("") };
            let name = state.scan.documents.iter().find(|doc| doc.id == hit.doc).map_or("", |doc| doc.name.as_str());
            ListRow::new(format!("{}{}{}", hit.before, hit.text, hit.after)).state(icx.row.clone()).trailing(format!("{} · {}", name, hit.page + 1))
        });
    if let Some(index) = out.events.into_iter().find_map(|event| match event {
        CollectionEvent::Activate(Hit::Match(index)) => Some(index),
        _ => None,
    }) {
        select_global_hit(app, index);
    }
}

fn select_global_hit(app: &mut PdfCraftApp, index: usize) {
    let state = &app.global_search;
    let Some(hit) = state.scan.results.get(index) else { return };
    let Some(doc) = app.session.get(hit.doc) else { return };
    if state.options != state.scan.options || !state.scan.documents.iter().any(|snapshot| snapshot.id == hit.doc && snapshot.current(doc)) {
        return;
    }
    let Some(index) = app.views.iter().position(|view| view.id == hit.doc) else { return };
    let Some(view) = app.views.get_mut(index) else { return };
    let mut find = crate::canvas::Find {
        query: state.options.query.clone(),
        case_query: state.options.query.clone(),
        options: craft::text::find::FindOptions {
            match_case: state.options.case_sensitive,
            whole_word: state.options.whole_words,
            ..Default::default()
        },
        matches: craft::text::find::FindMatches::new(hit.page),
        in_panel: true,
        ..Default::default()
    };
    find.matches.set_page(hit.page, vec![hit.range.clone()]);
    view.find = Some(find);
    view.go_to_match(0);
    app.active = Some(index);
    app.combine_tab.focused = false;
}
