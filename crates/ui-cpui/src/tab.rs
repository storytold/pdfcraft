//! One open document as the shell sees it: its view, its caches and what the user has done to it.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use cpui::Bitmap;
use pdfcraft_engine::{DocId, Document};

use crate::find::Find;
use crate::render_cache::RenderCache;
use crate::view::View;

/// A stretch of text selected on a page: two glyph indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Selection {
    pub page: usize,
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    /// The glyph range the selection covers, head included.
    pub fn range(&self) -> Range<usize> {
        let (from, to) = if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) };
        from..to + 1
    }

    /// Whether the selection is a caret with no glyph in it.
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// A place the view was at, for Previous view and Next view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stamp {
    pub page: usize,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub zoom: f32,
    pub turns: u8,
}

/// How many places the view history keeps.
const MAX_HISTORY: usize = 64;

/// An open document and everything the interface keeps for it.
pub struct Tab {
    pub id: DocId,
    pub view: View,
    pub cache: RenderCache,
    /// The document's edit generation the caches were filled for.
    pub generation: u64,
    /// Thumbnail bitmaps by page, and the raster key they were made for.
    pub thumbs: HashMap<usize, Bitmap>,
    pub thumbs_for: Option<(u32, u8)>,
    /// The pages picked in the Pages panel; page commands work on these, or on the current page.
    pub picked: BTreeSet<usize>,
    pub selection: Option<Selection>,
    pub find: Find,
    /// What the user typed in the page box.
    pub page_input: String,
    /// Something the view wants said (a link that was not followed, a copy).
    pub notice: Option<String>,
    history: Vec<Stamp>,
    history_at: usize,
}

impl Tab {
    pub fn new(id: DocId, doc: &Document) -> Tab {
        Tab {
            id,
            view: View::default(),
            cache: RenderCache::new(),
            generation: doc.edit_generation(),
            thumbs: HashMap::new(),
            thumbs_for: None,
            picked: BTreeSet::new(),
            selection: None,
            find: Find::default(),
            page_input: String::new(),
            notice: None,
            history: Vec::new(),
            history_at: 0,
        }
    }

    /// Drops everything that the document's bytes produced when its edit generation moved on
    /// (an edit, an undo, a save, a layer or reading-colour change). Returns whether it did.
    pub fn sync(&mut self, doc: &Document) -> bool {
        if doc.edit_generation() == self.generation {
            return false;
        }
        self.generation = doc.edit_generation();
        self.cache.clear();
        self.thumbs.clear();
        self.thumbs_for = None;
        self.selection = None;
        self.find.invalidate();
        self.picked.clear();
        let pages = doc.info.pages.len();
        if self.view.page >= pages {
            self.view.page = pages.saturating_sub(1);
        }
        true
    }

    pub fn stamp(&self) -> Stamp {
        Stamp { page: self.view.page, scroll_x: self.view.scroll_x, scroll_y: self.view.scroll_y, zoom: self.view.zoom, turns: self.view.turns }
    }

    /// Records the place the view is at, and the place it is going to, so that Previous view
    /// and Next view can walk between them. The caller moves the view to that place.
    pub fn navigate(&mut self, to: Stamp) {
        let from = self.stamp();
        if self.history.last() != Some(&from) {
            self.history.push(from);
        }
        if self.history.last() != Some(&to) {
            self.history.push(to);
        }
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
        }
        self.history_at = self.history.len().saturating_sub(1);
    }

    /// Moves the view to a place in the history.
    pub fn apply(&mut self, stamp: Stamp) {
        self.view.page = stamp.page;
        self.view.scroll_x = stamp.scroll_x;
        self.view.scroll_y = stamp.scroll_y;
        self.view.zoom = stamp.zoom;
        self.view.turns = stamp.turns;
    }

    pub fn back(&mut self) -> Option<Stamp> {
        if self.history_at == 0 {
            return None;
        }
        self.history_at -= 1;
        self.history.get(self.history_at).copied()
    }

    pub fn forward(&mut self) -> Option<Stamp> {
        if self.history_at + 1 >= self.history.len() {
            return None;
        }
        self.history_at += 1;
        self.history.get(self.history_at).copied()
    }

    /// The pages a page command works on: the picked pages, or the current page.
    pub fn target_pages(&self) -> Vec<usize> {
        if self.picked.is_empty() { vec![self.view.page] } else { self.picked.iter().copied().collect() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(page: usize) -> Stamp {
        Stamp { page, scroll_x: 0.0, scroll_y: page as f32 * 100.0, zoom: 1.0, turns: 0 }
    }

    fn tab() -> Tab {
        Tab {
            id: DocId(1),
            view: View::default(),
            cache: RenderCache::new(),
            generation: 0,
            thumbs: HashMap::new(),
            thumbs_for: None,
            picked: BTreeSet::new(),
            selection: None,
            find: Find::default(),
            page_input: String::new(),
            notice: None,
            history: Vec::new(),
            history_at: 0,
        }
    }

    #[test]
    fn a_selection_covers_both_ends_whatever_its_direction() {
        let forward = Selection { page: 0, anchor: 2, head: 5 };
        let backward = Selection { page: 0, anchor: 5, head: 2 };
        assert_eq!(forward.range(), 2..6);
        assert_eq!(backward.range(), 2..6);
        assert!(!forward.is_empty());
        assert!(Selection { page: 0, anchor: 3, head: 3 }.is_empty());
    }

    #[test]
    fn the_view_history_walks_back_and_forth() {
        let mut tab = tab();
        tab.navigate(stamp(1));
        tab.apply(stamp(1));
        tab.navigate(stamp(2));
        tab.apply(stamp(2));
        assert_eq!(tab.back(), Some(stamp(1)));
        assert_eq!(tab.back(), Some(stamp(0)), "the place the view started at");
        assert_eq!(tab.back(), None);
        assert_eq!(tab.forward(), Some(stamp(1)));
        assert_eq!(tab.forward(), Some(stamp(2)));
        assert_eq!(tab.forward(), None);
    }

    #[test]
    fn page_commands_work_on_the_picked_pages_or_the_current_one() {
        let mut tab = tab();
        tab.view.page = 4;
        assert_eq!(tab.target_pages(), [4]);
        tab.picked.insert(7);
        tab.picked.insert(2);
        assert_eq!(tab.target_pages(), [2, 7]);
    }
}
