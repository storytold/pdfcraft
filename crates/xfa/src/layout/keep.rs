// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! `<keep>` in a flowing layout: objects tied to the one before or after them (`next`,
//! `previous`: adhesion, XFA 3.3 pp. 311–314 and 357–359) move to the next content area together
//! when they don't fit what is left of this one, and a subform kept intact (pp. 291–292) moves
//! whole. Ties hold between siblings, instances of one subform included, and a `subformSet` is
//! looked through: its members are siblings of its own siblings.

use super::common::is_row;
use super::{Ctx, Hold, Keep, Layout, Layouter, MAX_DEPTH, MAX_MEASURES, Node, SomIndices, Subform, XfaError};

/// Choices XFA 3.3 leaves open about `<keep>`, each defaulting to the reading this crate takes
/// as the best guess.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeepOptions {
    /// What a page break inside a subform kept intact does ([`BreakInIntact`]).
    pub break_in_intact: BreakInIntact,
}

impl KeepOptions {
    /// These options with [`Self::break_in_intact`] set to `v`.
    #[must_use]
    pub const fn with_break_in_intact(mut self, v: BreakInIntact) -> Self {
        self.break_in_intact = v;
        self
    }
}

/// What a page break asked for inside a flowing subform kept intact (`intact="contentArea"`)
/// does. XFA 3.3 says neither how such a break meets `intact` (pp. 291–292) nor how one meets
/// adhesion (pp. 312–313).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum BreakInIntact {
    /// The break is made, and the subform flows on as one that may split: the author asked for
    /// the break by name, and `intact` only keeps a page break from cutting it by chance.
    #[default]
    Break,
    /// `intact` wins: the subform is placed whole and the break inside it is not made.
    Intact,
}

/// Most objects one run of tied objects is measured across: a longer run is laid as it comes.
const MAX_RUN: usize = 4096;
/// Most containers and instances a walk along one run visits: nested sets that lay nothing out
/// add nothing to the run, so [`MAX_RUN`] alone wouldn't stop the walk through them.
const MAX_VISITS: usize = 4 * MAX_RUN;

/// A run of objects tied to each other, measured as they would be laid one under another.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Run {
    h: f64,
    count: usize,
    /// One of its ties holds to a content area (the others to a page).
    area: bool,
    /// Measuring stopped at a limit: the run is too tall to keep together.
    over: bool,
}

impl Run {
    fn join(&mut self, other: Run) {
        self.h += other.h;
        self.count = self.count.saturating_add(other.count);
        self.area |= other.area;
        self.over |= other.over;
    }
}

/// The siblings a tie is looked for among: the children of one container instance, with what
/// lies outside them when the container is a `subformSet` (which ties pass through).
pub(super) struct Scope<'n, 'c> {
    pub children: &'n [Node],
    pub sibs: Vec<usize>,
    pub ctx: &'c Ctx,
    pub depth: usize,
    /// A table's column widths, to measure its rows by.
    pub cols: Option<&'n [f64]>,
    /// How the first child is tied to what comes before the container (a set only).
    pub lead: Hold,
    /// The run after the container the last child is tied to (a set only).
    pub tail: Option<Run>,
    /// What is laid at the top of each content area the run moves to, before it (a table's
    /// overflow leader): a run moves on only when it fits there after this.
    pub head: f64,
}

impl<'n, 'c> Scope<'n, 'c> {
    pub fn new(children: &'n [Node], ctx: &'c Ctx, depth: usize) -> Self {
        let s = SomIndices::of(children);
        Scope { children, sibs: (0..children.len()).map(|i| s.at(i)).collect(), ctx, depth, cols: None, lead: Hold::None, tail: None, head: 0.0 }
    }

    pub fn sib(&self, ci: usize, inst: usize) -> usize {
        self.sibs.get(ci).copied().unwrap_or(0).saturating_add(inst)
    }

    /// How instance `inst` of child `ci` is tied to what comes just before it.
    pub fn tied_before(&self, ci: usize, inst: usize) -> Hold {
        let Some(child) = self.children.get(ci) else { return Hold::None };
        if inst > 0 {
            return tie(child, child);
        }
        let before = self.children.get(..ci).and_then(|b| b.iter().rev().find(|c| c.common().presence.occupies()));
        before.map_or(self.lead, |b| tie(b, child))
    }
}

/// The `<keep>` on the side of `node` that touches a neighbour (its end when `last`), and whether
/// a page break of its own stands there. A set's side is its first or last member's.
fn edge(node: &Node, last: bool, depth: usize) -> (Keep, bool) {
    match node {
        Node::Subform(s) => {
            let broken = if last { s.break_after_page } else { s.break_before_page };
            if !s.set || depth >= MAX_DEPTH {
                return (s.common.keep, broken);
            }
            let mut members = s.children.iter().filter(|k| k.common().presence.occupies());
            let end = if last { members.next_back() } else { members.next() };
            end.map_or((Keep::default(), broken), |m| {
                let (k, b) = edge(m, last, depth + 1);
                (k, b || broken)
            })
        }
        _ => (node.common().keep, false),
    }
}

/// How `a` is tied to `b` laid just after it: the stricter of what either asks for (XFA 3.3
/// p. 312), and nothing across a page break either of them asks for (pp. 312–313).
pub(super) fn tie(a: &Node, b: &Node) -> Hold {
    let ((ka, after), (kb, before)) = (edge(a, true, 0), edge(b, false, 0));
    if after || before { Hold::None } else { ka.next.max(kb.previous) }
}

/// Whether a break may split subform-like `keep`: `intact` unset or `none` (a flowing
/// subform's default, XFA 3.3 p. 292).
pub(super) fn splits(keep: &Keep) -> bool {
    keep.intact.is_none_or(|h| h == Hold::None)
}

/// A walk along a run: the object it reached last, and the run so far.
struct Walk<'n> {
    prev: Option<&'n Node>,
    run: Run,
    cap: f64,
    /// Containers and instances visited ([`MAX_VISITS`]).
    visits: usize,
}

impl Walk<'_> {
    fn new(prev: Option<&Node>, cap: f64) -> Walk<'_> {
        Walk { prev, run: Run::default(), cap, visits: 0 }
    }
}

impl Layouter<'_> {
    /// Room left on this page (this content area and the later ones of its page area) and the
    /// room the next page has: the content areas of the page area [`Self::new_page`] would
    /// make it from, which needn't be this one.
    fn page_room(&self) -> (f64, f64) {
        let (rect, y, _) = self.cursor();
        let here = (rect.bottom() - y).max(0.0);
        let fresh = self.areas.get(self.next_page_area()).map_or(rect.h, |a| a.content.iter().map(|r| r.h.max(0.0)).sum());
        let Some((c, area)) = self.cur.as_ref().and_then(|c| Some((c, self.areas.get(c.area)?))) else { return (here, fresh) };
        let later: f64 = area.content.iter().skip(c.content.saturating_add(1)).map(|r| r.h.max(0.0)).sum();
        (here + later, fresh)
    }

    /// Walk the objects of `s` from instance `inst` of child `from`, adding each one tied to the
    /// one before to the run. `false` when the run ended (or hit a limit) before the last child.
    fn walk<'n>(&self, w: &mut Walk<'n>, s: &Scope<'n, '_>, from: usize, inst: usize, width: f64) -> bool {
        for (ci, child) in s.children.iter().enumerate().skip(from) {
            if !child.common().presence.occupies() {
                continue;
            }
            let first = if ci == from { inst } else { 0 };
            for i in first..self.instances(child, &s.ctx.som) {
                w.visits = w.visits.saturating_add(1);
                // Every visit spends the layout's budget too, so walks repeated per instance end.
                self.measures.set(self.measures.get().saturating_add(1));
                if w.visits > MAX_VISITS || self.measures.get() > MAX_MEASURES {
                    w.run.over = true;
                    return false;
                }
                let more = match child {
                    Node::Subform(set) if set.set && !is_row(child) && s.depth < MAX_DEPTH => {
                        // A page break the set asks for ends the run at its side (pp. 312–313).
                        if w.prev.is_some() && edge(child, false, 0).1 {
                            return false;
                        }
                        let ctx = s.ctx.with_som(&set.common, s.sib(ci, i));
                        let inner = Scope::new(&set.children, &ctx, s.depth + 1);
                        let more = self.walk(w, &inner, 0, 0, (width - set.common.margin.horizontal()).max(1.0));
                        if more && edge(child, true, 0).1 {
                            w.prev = Some(child);
                        }
                        more
                    }
                    _ => self.step(w, s, child, s.sib(ci, i), width),
                };
                if !more {
                    return false;
                }
            }
        }
        true
    }

    /// Add `child` (instance `sib` among its siblings) to the run if it is tied to the object
    /// before it; `false` when it isn't, or when the run grew past its limits.
    fn step<'n>(&self, w: &mut Walk<'n>, s: &Scope<'n, '_>, child: &'n Node, sib: usize, width: f64) -> bool {
        if let Some(prev) = w.prev {
            match tie(prev, child) {
                Hold::None => return false,
                Hold::ContentArea => w.run.area = true,
                Hold::PageArea => {}
            }
        }
        let h = match (child, s.cols) {
            (Node::Subform(row), Some(cols)) if is_row(child) => self.row_height(row, cols, width, s.ctx, s.depth, sib),
            _ => self.size_at(child, width, s.ctx, s.depth, sib).1,
        };
        w.run.h += h.max(0.0);
        w.run.count = w.run.count.saturating_add(1);
        w.prev = Some(child);
        if w.run.h > w.cap || w.run.count >= MAX_RUN {
            w.run.over = true;
            return false;
        }
        true
    }

    /// The run after child `ci` of `s` that its last instance is tied to, through the end of `s`
    /// and on into [`Scope::tail`].
    fn run_after(&self, s: &Scope<'_, '_>, ci: usize, width: f64) -> Option<Run> {
        let child = s.children.get(ci)?;
        let mut w = Walk::new(Some(child), self.run_cap());
        if self.walk(&mut w, s, ci.saturating_add(1), 0, width)
            && let Some(t) = s.tail
        {
            w.run.join(t);
        }
        (w.run.count > 0).then_some(w.run)
    }

    /// The tallest run worth measuring: one taller than any area it could move to is laid as
    /// it comes.
    fn run_cap(&self) -> f64 {
        let (rect, _, _) = self.cursor();
        rect.h.max(self.next_content().h).max(self.page_room().1)
    }

    /// Before child `ci` of `s` is flowed as a subform of its own: tell it how it is tied to what
    /// comes before it and what follows it ([`Self::keep_lead`], [`Self::keep_tail`]), which it
    /// keeps together with its instances or members.
    pub(super) fn pass_ties(&mut self, s: &Scope<'_, '_>, ci: usize, width: f64) {
        self.keep_lead = s.tied_before(ci, 0);
        self.keep_tail = self.run_after(s, ci, width);
    }

    /// What [`Self::pass_ties`] told the subform about to be flowed, taken so it reaches no other.
    pub(super) fn take_ties(&mut self) -> (Hold, Option<Run>) {
        (std::mem::take(&mut self.keep_lead), self.keep_tail.take())
    }

    /// Before instance `inst` of child `ci` of `s` is laid: when nothing before ties to it and it
    /// heads a run of tied objects that doesn't fit what is left here but fits the empty content
    /// area the flow would move to (the next page, for a run tied only to a page), move on now so
    /// the run starts there together (XFA 3.3 p. 313). A run too tall for that is laid as it
    /// comes.
    pub(super) fn keep_run(&mut self, s: &Scope<'_, '_>, ci: usize, inst: usize, width: f64) -> Result<bool, XfaError> {
        let (rect, y, placed) = self.cursor();
        if !placed || s.tied_before(ci, inst) != Hold::None {
            return Ok(false);
        }
        let mut w = Walk::new(None, self.run_cap());
        if self.walk(&mut w, s, ci, inst, width)
            && let Some(t) = s.tail
        {
            w.run.join(t);
        }
        self.check_measures()?;
        let run = w.run;
        if run.count < 2 || run.over {
            return Ok(false);
        }
        let need = run.h + s.head.max(0.0);
        if run.area {
            if y + run.h > rect.bottom() + 0.01 && need <= self.next_content().h + 0.01 {
                self.break_frames(need, false)?;
                return Ok(true);
            }
            return Ok(false);
        }
        let (left, fresh) = self.page_room();
        if run.h > left + 0.01 && need <= fresh + 0.01 {
            self.break_frames(need.min(self.first_content(self.next_page_area()).h), true)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Before instance `i` of subform `node` (instance `sib + i` among its siblings, at most
    /// `w` wide) is flowed: keep it with what it is tied to ([`Self::keep_run`]; a set's members
    /// are kept for themselves), and move one kept intact to where it may stay whole.
    pub(super) fn keep_before(
        &mut self,
        node: &Node,
        w: f64,
        ctx: &Ctx,
        (depth, sib, i): (usize, usize, usize),
        (lead, tail): (Hold, Option<Run>),
    ) -> Result<(), XfaError> {
        let Node::Subform(sf) = node else { return Ok(()) };
        let w = sf.common.w.unwrap_or(w).min(w.max(1.0));
        if !sf.set {
            let mut one = Scope::new(std::slice::from_ref(node), ctx, depth);
            one.sibs = vec![sib];
            one.lead = lead;
            one.tail = tail;
            self.keep_run(&one, 0, i, w)?;
        }
        let Some(hold @ (Hold::ContentArea | Hold::PageArea)) = sf.common.keep.intact else { return Ok(()) };
        if hold == Hold::ContentArea && self.breaks_intact(sf)? {
            return Ok(());
        }
        let h = self.size_at(node, w, ctx, depth, sib.saturating_add(i)).1;
        if hold == Hold::ContentArea { self.keep_from_top(h) } else { self.keep_on_page(h) }
    }

    /// Whether flowing subform `sf`, kept intact in a content area, splits at a page break asked
    /// for inside it ([`BreakInIntact`]).
    pub(super) fn breaks_intact(&self, sf: &Subform) -> Result<bool, XfaError> {
        // A fixed-height subform is laid as one block, so a break inside it is never made.
        if self.keep_opts.break_in_intact != BreakInIntact::Break || !matches!(sf.layout, Layout::Tb | Layout::Table) || sf.common.h.is_some() {
            return Ok(false);
        }
        let inside = self.breaks_inside(sf, 0);
        self.check_measures()?;
        Ok(inside)
    }

    /// Whether one of `sf`'s children asks for a page break before or after itself, looking into
    /// sets and into flowing child subforms that may themselves split at it. Each child looked at
    /// spends the layout's measure budget, as nested subforms kept intact ask this of the same
    /// children again.
    fn breaks_inside(&self, sf: &Subform, depth: usize) -> bool {
        sf.children.iter().filter(|k| k.common().presence.occupies()).any(|k| {
            self.measures.set(self.measures.get().saturating_add(1));
            if self.measures.get() > MAX_MEASURES {
                return false;
            }
            let Node::Subform(c) = k else { return false };
            let own = c.break_before_page || c.break_after_page || c.break_before_target.is_some() || c.break_after_target.is_some();
            let flows = c.set || (matches!(c.layout, Layout::Tb | Layout::Table) && c.common.h.is_none());
            own || (flows && depth < MAX_DEPTH && self.breaks_inside(c, depth + 1))
        })
    }

    /// Before a subform of height `h` that a page break mustn't split (`intact` `pageArea`, XFA
    /// 3.3 p. 292) is flowed: when it doesn't fit what is left of this page but fits an empty
    /// one, start a new page, where it may still split between content areas.
    pub(super) fn keep_on_page(&mut self, h: f64) -> Result<(), XfaError> {
        let (_, _, placed) = self.cursor();
        let (left, fresh) = self.page_room();
        if placed && h > left + 0.01 && h <= fresh + 0.01 {
            self.break_frames(h.min(self.first_content(self.next_page_area()).h), true)?;
        }
        Ok(())
    }

    /// Before a subform kept whole in a content area (`intact` `contentArea`) taller than one:
    /// start it in an empty one, so as little of it as can be is cut.
    pub(super) fn keep_from_top(&mut self, h: f64) -> Result<(), XfaError> {
        let (rect, _, placed) = self.cursor();
        if placed && h > rect.h + 0.01 {
            self.break_frames(rect.h, false)?;
        }
        Ok(())
    }
}
