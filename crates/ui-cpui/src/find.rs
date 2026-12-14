//! Finding text in the open document.
//!
//! The text of a page only exists once the renderer has produced its text layer, so a search
//! grows as layers arrive: every frame the pages whose text is in the cache are scanned, and the
//! hits are kept in page order.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::render_cache::RenderCache;

/// One match: a glyph range on a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub page: usize,
    pub range: Range<usize>,
}

/// The state of the Find panel.
#[derive(Clone, Debug, Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    pub case_sensitive: bool,
    pub whole_words: bool,
    pub replace_with: String,
    /// Every hit found so far, in page order.
    pub hits: Vec<Hit>,
    /// The hit the view is on.
    pub current: usize,
    /// The pages whose text layer has been searched for the current query.
    pub scanned: BTreeSet<usize>,
    /// How many pages the document has, for the "still searching" count.
    pub page_count_hint: usize,
}

impl Find {
    /// Forgets the hits: the query or one of its options changed.
    pub fn invalidate(&mut self) {
        self.hits.clear();
        self.scanned.clear();
        self.current = 0;
    }

    pub fn set_query(&mut self, query: &str) {
        if query != self.query {
            self.query = query.to_string();
            self.invalidate();
        }
    }

    pub fn set_case_sensitive(&mut self, on: bool) {
        if on != self.case_sensitive {
            self.case_sensitive = on;
            self.invalidate();
        }
    }

    pub fn set_whole_words(&mut self, on: bool) {
        if on != self.whole_words {
            self.whole_words = on;
            self.invalidate();
        }
    }

    /// Scans the pages of pages whose text layer is in the cache and that have not been searched
    /// yet. Returns whether new hits were found.
    pub fn advance(&mut self, cache: &RenderCache, pages: &[usize]) -> bool {
        if self.query.is_empty() {
            return false;
        }
        let before = self.hits.len();
        for &page in pages {
            if self.scanned.contains(&page) {
                continue;
            }
            let Some(text) = cache.text(page) else { continue };
            self.scanned.insert(page);
            for range in text.find_opts(&self.query, self.case_sensitive, self.whole_words) {
                self.hits.push(Hit { page, range });
            }
        }
        if self.hits.len() != before {
            self.hits.sort_by_key(|hit| (hit.page, hit.range.start));
            self.current = self.current.min(self.hits.len().saturating_sub(1));
            return true;
        }
        false
    }

    /// Whether every page has been searched.
    pub fn complete(&self, page_count: usize) -> bool {
        self.scanned.len() >= page_count
    }

    /// The hit the view is on, if any.
    pub fn current_hit(&self) -> Option<&Hit> {
        self.hits.get(self.current)
    }

    /// Moves to the next (or previous) hit, wrapping around. Returns the page of the new hit.
    pub fn step(&mut self, forward: bool) -> Option<usize> {
        if self.hits.is_empty() {
            return None;
        }
        let count = self.hits.len();
        self.current = if forward { (self.current + 1) % count } else { (self.current + count - 1) % count };
        self.hits.get(self.current).map(|hit| hit.page)
    }

    /// Moves to the first hit on or after page. Returns that hit's page.
    pub fn jump_to_page(&mut self, page: usize) -> Option<usize> {
        let index = self.hits.iter().position(|hit| hit.page >= page)?;
        self.current = index;
        self.hits.get(index).map(|hit| hit.page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_wraps_around() {
        let mut find = Find { hits: (0..3).map(|page| Hit { page, range: 0..1 }).collect(), ..Find::default() };
        assert_eq!(find.step(true), Some(1));
        assert_eq!(find.step(true), Some(2));
        assert_eq!(find.step(true), Some(0));
        assert_eq!(find.step(false), Some(2));
    }

    #[test]
    fn an_empty_search_has_no_hit() {
        let mut find = Find::default();
        assert_eq!(find.step(true), None);
        assert_eq!(find.current_hit(), None);
    }
}
