//! Edit ▸ Advanced Search (⇧⌘F): the search in a side panel that lists every match with its
//! context, page by page; click a result to go to it. It shares the find bar's search.
// PLAN: assumed `super::right::PanelResult` (pdf-chrome-w13).

use std::collections::HashMap;

use craft::behavior::{DisplayOrder, ItemSource, Selection, SelectionChange};
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, CollectionEvent, Politeness, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::list::{List, ListRow};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::focus::{self, FocusTarget};
use craft::ui::style::Span;
use craft::ui::text::TextField;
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
    let result = PanelResult::default();
    #[cfg(not(target_arch = "wasm32"))]
    {
        use craft::ui::choice::{Radio, RadioGroup};
        let previous = app.folder_search_scope;
        let mut scope = previous;
        RadioGroup::new(tl!("Look in").to_string(), Bind::bound(&mut scope)).show(ui, |ui, _| {
            Row::new().show(ui, |ui, _| {
                Radio::new(false).label(tl!("This document").to_string()).show(ui);
                Radio::new(true).label(tl!("A folder").to_string()).show(ui);
            });
        });
        if scope != previous {
            if scope {
                app.execute(ui.ctx(), "edit.search_folder");
            } else {
                app.folder_search_scope = false;
                app.pending_folder_hit = None;
                app.stop_folder_search();
                if let Some((index, _)) = app.active_ids() {
                    let find = app.views[index].find.get_or_insert_with(Default::default);
                    find.in_panel = true;
                    find.bar.open();
                }
            }
        }
        if app.folder_search_scope {
            crate::dialogs::folder_search_ui::show_panel(app, ui);
            return result;
        }
    }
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
