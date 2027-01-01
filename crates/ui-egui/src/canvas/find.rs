// PLAN: the `craft` dependency in crates/ui-egui/Cargo.toml needs the `text` feature for `craft::text` (owner: pdf-hub-w1).
use craft::behavior::kurbo::Point;
use craft::behavior::overlay::Align;
use craft::pages::ui::{PageTexts as _, TextMark, TextSelection};
use craft::text::find::{FindMatch, FindMatches, FindOptions};
use craft::text::ui::find::{FindBar, FindBarState, FindRequest};
use craft::ui::canvas_controls::TaskBar;
use craft::ui::runtime::{focus, keys};

use std::ops::Range;

use super::{DocView, Rect, ViewAction};

/// The find bar (⌘F): query, matches across the document, current match.
#[derive(Default)]
pub struct Find {
    pub query: String,
    /// Find options (Acrobat's: case-sensitive, whole words only).
    pub options: FindOptions,
    /// The matches in document order and the current one; it owns following the search's start page.
    pub matches: FindMatches,
    /// Whether the bar was just asked for (⌘F, Advanced Search), so its field takes the keyboard.
    pub bar: FindBarState,
    /// The query the matches belong to.
    pub case_query: String,
    /// Shown in the Search panel (Advanced Search) instead of the find bar.
    pub in_panel: bool,
    /// What the Search panel's list was last scrolled to (the search and its current match), so it scrolls to the
    /// current match when either changes and not on every pass, which would fight the reader's own scrolling.
    pub revealed: Option<Revealed>,
    /// Find and replace (in Edit text mode): the Replace row shows, with what replaces a match.
    pub replacing: bool,
    pub replacement: String,
    /// The selection the search was last taken from (⌘F with text selected), so pressing it again
    /// does not take it over what was typed since.
    pub taken: Option<TextSelection>,
    /// Where the find bar was drawn last pass: a click on its arrows reaches the app as a command, and split view
    /// sends it to the pane whose bar the pointer was on.
    pub bar_rect: Option<egui::Rect>,
    /// The pass [`Find::bar_rect`] was drawn in: a tab in the background keeps the rect from when it was last shown,
    /// so only the bars drawn in the latest pass take a click.
    pub bar_pass: u64,
}

/// The search and the current match the Search panel's list was last scrolled to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revealed {
    pub query: String,
    pub whole_word: bool,
    pub match_case: bool,
    /// Preferences ▸ Search ▸ Ignore Asian character width: changing it searches again, so it is part of the search.
    pub ignore_width: bool,
    /// The match itself, not its index, which moves when an earlier page's matches arrive.
    pub current: Option<FindMatch>,
}

impl Revealed {
    /// Whether `other` is the same search (query and every option), whatever its current match: a different search
    /// shows the list's first row when it has no listed current match.
    pub fn same_search(&self, other: &Revealed) -> bool {
        (&self.query, self.whole_word, self.match_case, self.ignore_width) == (&other.query, other.whole_word, other.match_case, other.ignore_width)
    }
}

impl Find {
    /// The matches as highlights for the page view's text marks, the current one stronger.
    pub fn marks(&self) -> Vec<TextMark> {
        let current = self.matches.current();
        self.matches.matches().iter().enumerate().map(|(i, m)| TextMark::new(m.page, m.range.clone(), current == Some(i))).collect()
    }
}

/// The longest selection ⌘F takes as the search text, in characters: a selection past a few
/// lines is not something one looks for.
const FIND_PHRASE_MAX: usize = 200;

/// `selected` as a search phrase: its lines and runs of spaces become single spaces, so the
/// one-line find field shows what the page reads as; but no space where the page search reads
/// none at a line end (between Chinese or Japanese characters, after a soft hyphen). `None` for
/// nothing but white space, and for a selection too long to be a search (a Select All).
pub(super) fn find_phrase(selected: &str) -> Option<String> {
    let phrase = pdfcraft_render::text::query_of_lines(selected);
    (!phrase.is_empty() && phrase.chars().count() <= FIND_PHRASE_MAX).then_some(phrase)
}

impl DocView {
    /// Open the find bar (or focus it if already open).
    pub fn open_find(&mut self) {
        let f = self.find.get_or_insert_with(Find::default);
        f.bar.open();
    }

    /// Open the find bar with its Replace row (Edit text mode shows it): the Find field takes the
    /// keyboard while it is empty, else the Replace field.
    pub fn open_replace(&mut self) {
        let f = self.find.get_or_insert_with(Find::default);
        f.in_panel = false;
        f.replacing = true;
        f.bar.open_replace();
    }

    /// Whether find ignores character width here (Preferences ▸ Search).
    pub(crate) fn find_ignore_width(&self) -> bool {
        self.find_ignore_width
    }

    /// Set Preferences ▸ Search ▸ Ignore Asian character width for this view. A change searches
    /// again, as changing a find option does.
    pub(crate) fn set_find_ignore_width(&mut self, ignore: bool) {
        if self.find_ignore_width == ignore {
            return;
        }
        self.find_ignore_width = ignore;
        if self.find.as_ref().is_some_and(|f| !f.case_query.trim().is_empty()) {
            self.rerun_find();
        }
    }

    /// The options this view's search uses.
    fn find_options(&self) -> Option<pdfcraft_render::text::FindOptions> {
        let f = self.find.as_ref()?;
        Some(pdfcraft_render::text::FindOptions {
            case_sensitive: f.options.match_case,
            whole_words: f.options.whole_word,
            ignore_width: self.find_ignore_width,
        })
    }

    /// ⌘F: [`Self::open_find`], with the text selected in the document as the search, run at
    /// once, as Acrobat, Preview and browsers do (#5141). With nothing selected, the bar opens as
    /// it was: with the last search.
    pub fn open_find_for_selection(&mut self) {
        // The search runs on each page alone, so a selection across pages is no phrase to find:
        // the bar opens with the last search, as for Select All.
        let selection = self.session.text.selection.filter(|s| !self.session.all_text && s.pages().start() == s.pages().end());
        let phrase = selection.and_then(|_| self.selected_text().as_deref().and_then(find_phrase));
        // The page of the selection, which in a two-page view or a scroll that shows two is not
        // always the one the view counts as current.
        let anchor = selection.map_or_else(|| self.current(), |s| s.page);
        // The glyphs of the selection on its page, to start from the match that covers them.
        let glyphs = selection.and_then(|s| s.glyphs_on(s.page, self.doc_texts().page(s.page)?));
        self.open_find();
        if let (Some(phrase), Some(selection), Some(f)) = (phrase, selection, self.find.as_mut()) {
            // A selection already taken as the search is not taken again until it changes: what
            // was typed since stays.
            if f.taken == Some(selection) {
                return;
            }
            f.taken = Some(selection);
            // The same search again keeps its matches and the match the reader is on.
            if f.query != phrase || f.case_query != phrase {
                f.query = phrase;
                // A new search starts from the page of the selection: an earlier one that
                // followed its matches here must not pull this one back to the page it began on.
                f.matches = FindMatches::new(anchor);
                self.rerun_find_covering(glyphs.map(|g| (anchor, g)));
            }
        }
    }

    /// Re-run the search on all pages whose text is known (after the query changed).
    pub fn rerun_find(&mut self) {
        self.rerun_find_covering(None);
    }

    /// [`Self::rerun_find`], with the match that covers `selected` (a page and its glyphs) the
    /// current one when there is one, so a word that also occurs earlier on the page keeps the
    /// reader where the selection is.
    fn rerun_find_covering(&mut self, selected: Option<(usize, Range<usize>)>) {
        let Some(opts) = self.find_options() else { return };
        let current = self.view.current;
        let Some(f) = self.find.as_mut() else { return };
        f.case_query = f.query.clone();
        // Refining the query keeps the page the reader started searching from, even when an
        // automatic choice has already scrolled them to a match.
        let from = f.matches.from().unwrap_or(current);
        f.matches = FindMatches::new(from);
        if f.case_query.trim().is_empty() {
            return;
        }
        let mut pages: Vec<usize> = self.session.texts.keys().copied().collect();
        pages.sort();
        let mut reveal = false;
        for &p in &pages {
            if let Some(text) = self.session.texts.get(&p) {
                reveal |= f.matches.set_page(p, text.find_with_options(&f.case_query, opts, usize::MAX));
            }
        }
        let covering = selected.and_then(|(page, glyphs)| {
            f.matches.matches().iter().position(|m| m.page == page && m.range.start < glyphs.end && glyphs.start < m.range.end)
        });
        if let Some(i) = covering.filter(|&i| f.matches.current() != Some(i)) {
            f.matches.pick(i);
            reveal = true;
        }
        let target = f.matches.current_match().map(|m| m.page).filter(|_| reveal);
        if let Some(p) = target {
            self.flash_match(p);
        }
    }

    pub(super) fn refresh_find_page(&mut self, page: usize) {
        let Some(opts) = self.find_options() else { return };
        let (Some(f), Some(text)) = (self.find.as_mut(), self.session.texts.get(&page)) else { return };
        if f.case_query.trim().is_empty() {
            return;
        }
        let reveal = f.matches.set_page(page, text.find_with_options(&f.case_query, opts, usize::MAX));
        let target = f.matches.current_match().map(|m| m.page).filter(|_| reveal);
        if let Some(p) = target {
            self.flash_match(p);
        }
    }

    /// Go to match `i` (the Search panel's results).
    pub fn go_to_match(&mut self, i: usize) {
        let Some(f) = self.find.as_mut() else { return };
        if i >= f.matches.len() {
            return;
        }
        f.matches.pick(i);
        self.show_current_match();
    }

    /// Move to the next/previous match.
    pub fn find_step(&mut self, forward: bool) {
        let Some(f) = self.find.as_mut() else { return };
        if f.matches.step(!forward).is_none() {
            return;
        }
        self.show_current_match();
    }

    /// Show the current match, which the matches already chose (the find bar and the Search panel
    /// step or pick it). Only explicit search navigation joins history; background refresh uses
    /// `flash_match` alone.
    pub(super) fn show_current_match(&mut self) {
        let Some(p) = self.find.as_ref().and_then(|f| f.matches.current_match()).map(|m| m.page) else { return };
        self.go_to_page(p);
        self.flash_match(p);
    }

    /// The centre of the current match in page points on its displayed page (from the top-left
    /// corner, after the view rotation), where the page view's go-to point takes it.
    fn match_centre(&self) -> Option<Point> {
        let m = self.find.as_ref()?.matches.current_match()?;
        let glyphs = self.session.texts.get(&m.page)?.glyphs.get(m.range.clone())?;
        let [x0, y0, x1, y1] = glyphs.iter().map(|g| g.rect).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
        let &(w, h) = self.page_sizes.get(m.page).filter(|(w, h)| *w > 0.0 && *h > 0.0)?;
        let (w, h) = (f64::from(w), f64::from(h));
        let cx = (f64::from(x0 + x1) / 2.0).clamp(0.0, w);
        let cy = (f64::from(y0 + y1) / 2.0).clamp(0.0, h);
        // Turned clockwise by the view rotation.
        Some(match self.view.rotation % 360 {
            90 => Point::new(h - cy, cx),
            180 => Point::new(w - cx, h - cy),
            270 => Point::new(cy, w - cx),
            _ => Point::new(cx, cy),
        })
    }

    fn flash_match(&mut self, page: usize) {
        // Put the match's centre at the window's centre, as Acrobat does (#3530) and as a /FitR
        // destination's rectangle is: a page wider or taller than the window no longer leaves it
        // off to one side or near an edge.
        // Finite only: a hostile page's glyphs can span -inf..inf, and NaN survives `clamp`.
        if let Some(centre) = self.match_centre().filter(|c| c.x.is_finite() && c.y.is_finite()) {
            self.view.go_to_point(page, centre, (0.5, 0.5));
        } else {
            // The match line's top, centred on that axis alone (a NaN axis keeps its offset).
            let top = self
                .find
                .as_ref()
                .and_then(|f| f.matches.current_match())
                .and_then(|m| self.session.texts.get(&m.page).and_then(|t| t.glyphs.get(m.range.start)))
                .map(|g| f64::from(g.rect[1]))
                .zip(self.page_sizes.get(page).map(|&(_, h)| f64::from(h)))
                .filter(|(y, h)| y.is_finite() && h.is_finite() && *h > 0.0);
            match top {
                Some((y, h)) => self.view.go_to_point(page, Point::new(f64::NAN, y.clamp(0.0, h)), (0.5, 0.5)),
                None => self.view.go_to(page),
            }
        }
    }

    /// Ends automatic search following after the reader navigated or scrolled the view. A
    /// programmatic search flash never comes through here, so that its own scroll cannot be
    /// mistaken for the reader's.
    pub(super) fn end_find_following(&mut self) {
        if let Some(f) = self.find.as_mut() {
            f.matches.stop_following();
        }
    }
}

/// The find bar at the page view's top edge, end-aligned. In Edit text mode (`editing`) it offers a
/// Replace row: Replace changes the highlighted match, Replace all every match, each inside its own
/// paragraph.
pub(super) fn find_bar(view: &mut DocView, pages: usize, area: Rect, editing: bool, ui: &mut egui::Ui) {
    let searched = view.session.texts.len() + view.session.text_failed.len();
    let key = view.pane.key;
    let Some(find) = view.find.as_mut() else { return };
    // The Search panel shows this search.
    if find.in_panel {
        find.bar_rect = None;
        return;
    }
    // The query field clears itself on the first Escape and only passes the next one on. Esc
    // takes the reader back to reading in one press, as in 0.22.0 (#9254), so an Escape that
    // emptied a typed query closes the bar in the same pass.
    // One id per pane, so two panes' bars do not share a field id (and so the focus).
    let shown = ui
        .push_id(("find-bar", key), |ui| {
            TaskBar::at_edge(tl!("Find"), Align::End).show(ui, area.shrink2(egui::vec2(6.0, 12.0)), |ui, _cx| {
                // Observe the delivered Cancel here, after injection and focus deferral, not the
                // raw platform Escape. Keep its owner only for this call: no other pane or later
                // clear can borrow it. A popup's focus is not a text stop in this bar.
                let escape = focus::open_scope(ui.ctx())
                    .filter(|&scope| focus::focus_in_scope(ui.ctx(), scope) == Some(true))
                    .and_then(|_| focus::focused_rec(ui.ctx()))
                    .filter(|rec| rec.stop.text)
                    .map(|rec| rec.stop.id)
                    .filter(|&id| keys::intents_of(ui.ctx(), Some(id), false).untaken(&keys::Intent::Cancel));
                let had_query = !find.query.is_empty();
                let Find { query, options, matches, bar, replacement, replacing, .. } = &mut *find;
                let mut find_bar = FindBar::new(query, options, matches).state(bar).progress(searched, pages);
                if editing {
                    find_bar = find_bar.replace(replacement, replacing);
                }
                let out = find_bar.show(ui);
                let cleared_by_escape = had_query
                    && query.is_empty()
                    && escape.is_some_and(|id| !keys::intents_of(ui.ctx(), Some(id), false).untaken(&keys::Intent::Cancel));
                (out, cleared_by_escape)
            })
        })
        .inner;
    find.bar_rect = Some(shown.response.rect);
    find.bar_pass = ui.ctx().cumulative_pass_nr();
    let Some((out, cleared_by_escape)) = shown.inner else { return };
    if out.closed || cleared_by_escape {
        view.find = None;
        return;
    }
    match out.request {
        Some(FindRequest::Replace { .. }) => view.pending_action = Some(ViewAction::Replace { all: false }),
        Some(FindRequest::ReplaceAll { .. }) => view.pending_action = Some(ViewAction::Replace { all: true }),
        _ => {}
    }
    if out.search {
        view.rerun_find();
    }
    if out.stepped {
        // The bar already stepped the matches.
        view.show_current_match();
    }
}

#[cfg(test)]
mod tests {
    use super::Revealed;

    fn shown(query: &str, whole_word: bool, match_case: bool, ignore_width: bool) -> Revealed {
        Revealed { query: query.into(), whole_word, match_case, ignore_width, current: None }
    }

    /// Toggling Ignore Asian character width searches again, so the Search panel's list treats it as a new search
    /// (and shows its first row) as it does for the query and the other options.
    #[test]
    fn every_find_option_makes_a_new_search() {
        let last = shown("abc", false, false, true);
        assert!(last.same_search(&shown("abc", false, false, true)));
        assert!(!last.same_search(&shown("abd", false, false, true)), "the query");
        assert!(!last.same_search(&shown("abc", true, false, true)), "whole words only");
        assert!(!last.same_search(&shown("abc", false, true, true)), "case-sensitive");
        assert!(!last.same_search(&shown("abc", false, false, false)), "ignore Asian character width");
    }
}
