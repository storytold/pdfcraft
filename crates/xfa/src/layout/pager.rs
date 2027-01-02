// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Which page area each new page is made from, by ordered occurrence over the page set and the
//! page sets nested in it (XFA 3.3 pp. 296-302).

use std::sync::Arc;

use crate::PageOccurMax;
use crate::model::{PageArea, PageEntry, PageSequence, PageSet, Rect};

/// Most steps one move through the page sets takes; a real form takes a few.
const MAX_STEPS: usize = 10_000;

/// The page areas a layout makes pages from, how many pages each run of its page set may take of
/// each, the pager over them, and the warnings the page sets call for.
pub(super) struct Pagination {
    pub(super) areas: Vec<PageArea>,
    pub(super) limits: Vec<Option<usize>>,
    pub(super) pager: Pager,
    pub(super) warnings: Vec<&'static str>,
}

/// The pagination of `page_set`, one letter-sized page area without one, reading an `<occur>`
/// without a `max` as `omitted` says.
pub(super) fn pagination(page_set: Option<&PageSet>, omitted: PageOccurMax) -> Pagination {
    let (mut areas, mut sequence) = match page_set {
        Some(ps) if !ps.areas.is_empty() => (ps.areas.clone(), ps.sequence.clone()),
        _ => (
            vec![PageArea {
                name: None,
                id: None,
                width: 612.0,
                height: 792.0,
                content: vec![Rect::new(36.0, 36.0, 540.0, 720.0)],
                content_names: Vec::new(),
                items: Vec::new(),
                occur_max: None,
                occur_max_omitted: false,
                occur_min: 0,
            }],
            PageSequence::default(),
        ),
    };
    if omitted == PageOccurMax::Unbounded {
        for a in areas.iter_mut().filter(|a| a.occur_max_omitted) {
            a.occur_max = None;
        }
        unbound_omitted(&mut sequence, 0);
    }
    // A page set with no content area anywhere flows over its whole pages.
    if areas.iter().all(|a| a.content.is_empty()) {
        for a in &mut areas {
            a.content = vec![Rect::new(0.0, 0.0, a.width, a.height)];
        }
    }
    // A page area, or a page set, of master content only with no limit would repeat without end:
    // it is taken as `occur max` 1, with a warning (XFA 3.3 p. 299).
    let mut warnings = Vec::new();
    if areas.iter().any(|a| a.content.is_empty() && a.occur_max.is_none()) {
        warnings.push("a page area with no content area and no occur limit is used once in each run of its page set");
    }
    if bound_master_only_sets(&mut sequence, &areas, 0) {
        warnings.push("a page set of page areas with no content area and no occur limit runs once");
    }
    let limits = areas.iter().map(|a| if a.content.is_empty() { Some(a.occur_max.unwrap_or(1)) } else { a.occur_max }).collect();
    let pager = Pager::new(&sequence, areas.len());
    Pagination { areas, limits, pager, warnings }
}

/// Make `seq` and every page set in it whose `<occur>` has no `max` unbounded.
fn unbound_omitted(seq: &mut PageSequence, depth: usize) {
    if depth > super::MAX_DEPTH {
        return;
    }
    if seq.occur_max_omitted {
        seq.occur_max = None;
    }
    for e in &mut seq.entries {
        if let PageEntry::Set(s) = e {
            unbound_omitted(s, depth + 1);
        }
    }
}

/// Give each page set below `seq` that holds only page areas with no content area, and has no
/// `occur max`, a max of 1; whether any was changed. `seq` is the root at `depth` 0, which holds a
/// page area with a content area whenever any does.
fn bound_master_only_sets(seq: &mut PageSequence, areas: &[PageArea], depth: usize) -> bool {
    if depth > super::MAX_DEPTH {
        return false;
    }
    let mut changed = false;
    for e in &mut seq.entries {
        if let PageEntry::Set(s) = e {
            changed |= bound_master_only_sets(s, areas, depth + 1);
            if s.occur_max.is_none() && !holds_content(s, areas, depth + 1) {
                s.occur_max = Some(1);
                changed = true;
            }
        }
    }
    changed
}

fn holds_content(seq: &PageSequence, areas: &[PageArea], depth: usize) -> bool {
    depth <= super::MAX_DEPTH
        && seq.entries.iter().any(|e| match e {
            PageEntry::Area(a) => areas.get(*a).is_some_and(|a| !a.content.is_empty()),
            PageEntry::Set(s) => holds_content(s, areas, depth + 1),
        })
}

/// A page set being walked: where its sequence sits in the root's (by entry positions), the
/// entry to look at next, the runs it has finished and whether this run made a page.
#[derive(Clone)]
struct Frame {
    path: Vec<usize>,
    next: usize,
    passes: usize,
    yielded: bool,
}

/// Takes page areas in document order, each for as many pages as its `occur max` allows in one
/// run of its page set, then the next. A page set runs again while its own `occur max` allows and
/// its last run made a page; once it can't, the walk returns to the set around it. The walk never
/// leaves the root set: once that is done, there are no more pages. A clone shares the page sets.
#[derive(Clone)]
pub(super) struct Pager {
    root: Arc<PageSequence>,
    /// The entry positions leading to each page area.
    paths: Arc<[Vec<usize>]>,
    stack: Vec<Frame>,
    current: Option<usize>,
    used: usize,
}

impl Pager {
    /// A pager over `root`, the sequence of a page set with `areas` page areas; an empty one
    /// takes each area in turn, without limit.
    pub(super) fn new(root: &PageSequence, areas: usize) -> Self {
        let root = if root.entries.is_empty() {
            PageSequence { occur_max: None, occur_max_omitted: false, entries: (0..areas).map(PageEntry::Area).collect() }
        } else {
            root.clone()
        };
        let mut paths = vec![Vec::new(); areas];
        collect_paths(&root, &mut Vec::new(), &mut paths, 0);
        Pager {
            root: Arc::new(root),
            paths: paths.into(),
            stack: vec![Frame { path: Vec::new(), next: 0, passes: 0, yielded: false }],
            current: None,
            used: 0,
        }
    }

    /// The page area the walk is on, and how many pages it made from it in this run.
    pub(super) fn current(&self) -> Option<(usize, usize)> {
        self.current.map(|c| (c, self.used))
    }

    /// The page area of the next page, `limits` being each area's `occur max` (`None`:
    /// unbounded); `None` once every page set is done.
    pub(super) fn advance(&mut self, limits: &[Option<usize>]) -> Option<usize> {
        if let Some(a) = self.current
            && limit(limits, a).is_none_or(|m| self.used < m)
        {
            self.used = self.used.saturating_add(1);
            return Some(a);
        }
        let a = self.next_area(limits)?;
        self.current = Some(a);
        self.used = 1;
        Some(a)
    }

    /// A page made from area `a` because a break asked for it: another page of the current area,
    /// or a first one of `a`, the walk going on in document order after it.
    pub(super) fn enter(&mut self, a: usize) {
        if self.current == Some(a) {
            self.used = self.used.saturating_add(1);
            return;
        }
        let Some(path) = self.paths.get(a).filter(|p| !p.is_empty()) else { return };
        let mut frames = Vec::with_capacity(path.len());
        for (depth, &at) in path.iter().enumerate() {
            let p = path.get(..depth).unwrap_or_default();
            let passes = self.stack.iter().find(|f| f.path == p).map_or(0, |f| f.passes);
            frames.push(Frame { path: p.to_vec(), next: at.saturating_add(1), passes, yielded: true });
        }
        self.stack = frames;
        self.current = Some(a);
        self.used = 1;
    }

    /// Take back the last page counted against the current area (a page replaced while empty).
    pub(super) fn undo(&mut self) {
        self.used = self.used.saturating_sub(1);
    }

    /// The page areas ahead in the current run of each open page set, innermost first,
    /// without starting another run: the ones whose `occur min` a layout that ends here owes.
    pub(super) fn rest_of_pass(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for f in self.stack.iter().rev() {
            let Some(seq) = sequence_at(&self.root, &f.path) else { continue };
            for e in seq.entries.iter().skip(f.next) {
                if let PageEntry::Area(a) = e {
                    out.push(*a);
                }
            }
        }
        out
    }

    fn next_area(&mut self, limits: &[Option<usize>]) -> Option<usize> {
        for _ in 0..MAX_STEPS {
            let top = self.stack.last_mut()?;
            let seq = sequence_at(&self.root, &top.path)?;
            match seq.entries.get(top.next) {
                Some(PageEntry::Area(a)) => {
                    top.next = top.next.saturating_add(1);
                    if limit(limits, *a) != Some(0) {
                        top.yielded = true;
                        return Some(*a);
                    }
                }
                Some(PageEntry::Set(s)) => {
                    let mut path = top.path.clone();
                    path.push(top.next);
                    top.next = top.next.saturating_add(1);
                    if s.occur_max != Some(0) {
                        self.stack.push(Frame { path, next: 0, passes: 0, yielded: false });
                    }
                }
                None => {
                    top.passes = top.passes.saturating_add(1);
                    if top.yielded && seq.occur_max.is_none_or(|m| top.passes < m) {
                        top.next = 0;
                        top.yielded = false;
                        continue;
                    }
                    let done = self.stack.pop();
                    if let (Some(done), Some(parent)) = (done, self.stack.last_mut()) {
                        parent.yielded |= done.yielded;
                    }
                }
            }
        }
        None
    }
}

fn limit(limits: &[Option<usize>], a: usize) -> Option<usize> {
    limits.get(a).copied().flatten()
}

/// The sequence of the page set at `path` (entry positions from the root's).
fn sequence_at<'s>(root: &'s PageSequence, path: &[usize]) -> Option<&'s PageSequence> {
    let mut seq = root;
    for &at in path {
        match seq.entries.get(at)? {
            PageEntry::Set(s) => seq = s,
            PageEntry::Area(_) => return None,
        }
    }
    Some(seq)
}

fn collect_paths(seq: &PageSequence, at: &mut Vec<usize>, out: &mut [Vec<usize>], depth: usize) {
    if depth > super::MAX_DEPTH {
        return;
    }
    for (i, e) in seq.entries.iter().enumerate() {
        at.push(i);
        match e {
            PageEntry::Area(a) => {
                if let Some(p) = out.get_mut(*a) {
                    p.clone_from(at);
                }
            }
            PageEntry::Set(s) => collect_paths(s, at, out, depth + 1),
        }
        at.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `zeros` areas with no page to give (area 0), then one that gives pages (area 1).
    fn first_page_after(zeros: usize) -> Option<usize> {
        let mut entries: Vec<PageEntry> = (0..zeros).map(|_| PageEntry::Area(0)).collect();
        entries.push(PageEntry::Area(1));
        let root = PageSequence { occur_max: Some(1), occur_max_omitted: false, entries };
        Pager::new(&root, 2).advance(&[Some(0), None])
    }

    #[test]
    fn a_move_through_the_page_sets_stops_after_its_most_steps() {
        assert_eq!(first_page_after(MAX_STEPS.saturating_sub(1)), Some(1), "the last step reaches it");
        assert_eq!(first_page_after(MAX_STEPS), None, "one step more than a move takes");
    }
}
