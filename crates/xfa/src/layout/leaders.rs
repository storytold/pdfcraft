// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Leaders and trailers: overflow (XFA 3.3 pp. 318-326), break (pp. 314-317, 363-365) and
//! bookend (pp. 317-318) ones, and their combination (pp. 326-327).

use std::collections::HashMap;

use super::common::flows_as_subform;
use super::options::{BreakLeaders, LeaderWithoutOccur, MovedWhole, NestedOverflow};
use super::{Ctx, Frame, Layout, Layouter, Node, Rect, Subform, XfaError};
use crate::model::BreakMode;

/// Most nodes the lookups of leaders and trailers walk in one layout, all names together.
pub(super) const MAX_WALK: usize = 1_000_000;

/// Most names a leader or trailer list is read for.
const MAX_LIST: usize = 64;

/// One subform of a leader or trailer list: the most times it is used, and its height laid out
/// `w` wide.
pub(super) struct Target<'t> {
    node: &'t Node,
    max: usize,
    w: f64,
    h: f64,
}

/// What a flowed subform being laid out asserts for overflow, per kind: `None` when it asserts
/// nothing of that kind (it inherits its container's), an empty list when it blocks inheritance
/// (`leader=""`, p. 325). Each target's uses are counted here, so the instances that inherit a
/// level share them (pp. 323-324).
pub(super) struct Level<'t> {
    /// The index in [`Layouter::frames`] of the subform that asserts this.
    frame: usize,
    leaders: Option<Vec<Target<'t>>>,
    trailers: Option<Vec<Target<'t>>>,
    used: HashMap<usize, usize>,
    ctx: Ctx,
    depth: usize,
    /// A table's columns, for a leader or trailer that is one of its rows.
    cols: Option<Vec<f64>>,
}

impl<'t> Level<'t> {
    fn list(&self, leader: bool) -> Option<&[Target<'t>]> {
        if leader { self.leaders.as_deref() } else { self.trailers.as_deref() }
    }

    /// The first target of that kind with a use left.
    fn next(&self, leader: bool) -> Option<usize> {
        self.list(leader)?.iter().position(|t| self.used.get(&addr(t.node)).copied().unwrap_or(0) < t.max)
    }
}

/// A `breakBefore` or `breakAfter` leader and trailer, laid out round the break it goes with
/// ([`Layouter::break_frames_into`]).
pub(super) struct BreakExtras<'t> {
    leader: Option<&'t Node>,
    trailer: Option<&'t Node>,
    ctx: Ctx,
    depth: usize,
}

fn addr(n: &Node) -> usize {
    std::ptr::from_ref(n) as usize
}

fn addr_of(s: &Subform) -> usize {
    std::ptr::from_ref(s) as usize
}

impl<'t> Layouter<'t> {
    /// The one subform or subform set whose `id` (for `#id`) or `name` is `spec`, as a leader or
    /// trailer of `scope`, the subform that names it. An `id` is looked up in the whole template
    /// (its `<proto>` subforms included). A name is looked up as a SOM name is (XFA 3.3 p. 114):
    /// in `scope`'s own children first, then its container's, and so outward; the first
    /// container with a match decides, so two tables each with a `FooterRow` each find their
    /// own. A `scope` the template does not hold (a copy) is looked up from the root. Only the
    /// last name of a SOM expression is used. `None` when none, or several different subforms in
    /// the deciding container, match. A subform a `use` copies keeps its `id` and name, so the
    /// prototype and each copy of it match: when the template declares the key once, matches
    /// equal in content are that one declaration and count once. Separate declarations stay
    /// ambiguous even when equal.
    pub(super) fn find_subform(&mut self, spec: &str, scope: Option<&Subform>) -> Option<&'t Node> {
        let (by_id, want) = match spec.strip_prefix('#') {
            Some(id) => (true, id),
            None => {
                let leaf = spec.rsplit('.').next().unwrap_or(spec);
                (false, leaf.split('[').next().unwrap_or(leaf))
            }
        };
        let (tpl, root) = (self.tpl, self.root);
        let declared_twice = tpl.declared_twice.contains(if by_id { spec } else { want });
        let mut within = if by_id { None } else { scope.and_then(|s| self.scope_chain(s)) };
        let key = (spec.to_string(), within.as_ref().and_then(|c| c.first()).map_or(0, |c| addr_of(c)));
        if let Some(found) = self.found.get(&key) {
            return *found;
        }
        let found = match within.take() {
            Some(chain) => chain.into_iter().find_map(|c| {
                let (found, count) = self.search(c.children.iter().chain(&c.protos), false, want, declared_twice);
                (count > 0).then_some(if count == 1 { found } else { None })
            }),
            None => {
                let (found, count) = self.search(root.children.iter().chain(&root.protos), by_id, want, declared_twice);
                Some(if count == 1 { found } else { None })
            }
        };
        let found = found.flatten();
        self.found.insert(key, found);
        found
    }

    /// The subforms of the template matching `want` below `start`, and how many (`count`, 0 when
    /// the walk budget ran out).
    fn search(&mut self, start: impl Iterator<Item = &'t Node>, by_id: bool, want: &str, declared_twice: bool) -> (Option<&'t Node>, usize) {
        let mut stack: Vec<&'t Node> = start.collect();
        let (mut found, mut count) = (None, 0usize);
        while let Some(n) = stack.pop() {
            if self.walk_left == 0 {
                return (None, 0);
            }
            self.walk_left -= 1;
            match n {
                Node::Subform(s) => {
                    let key = if by_id { s.common.id.as_deref() } else { s.common.name.as_deref() };
                    if key == Some(want) && (declared_twice || found.is_none_or(|f| f != n)) {
                        count += 1;
                        found = Some(n);
                    }
                    stack.extend(s.children.iter().chain(&s.protos));
                }
                Node::Area(a) => stack.extend(&a.children),
                _ => {}
            }
        }
        (found, count)
    }

    /// `scope` and the subforms holding it, innermost first, up to the root; `None` when `scope`
    /// is not part of the template (or the walk budget ran out before it was found).
    fn scope_chain(&mut self, scope: &Subform) -> Option<Vec<&'t Subform>> {
        if self.parents.is_none() {
            let mut map = HashMap::new();
            let root = self.root;
            map.insert(addr_of(root), (root, None));
            let mut stack: Vec<(&'t Subform, &'t Node)> = root.children.iter().chain(&root.protos).map(|n| (root, n)).collect();
            while let Some((parent, n)) = stack.pop() {
                if self.walk_left == 0 {
                    break;
                }
                self.walk_left -= 1;
                match n {
                    Node::Subform(s) => {
                        map.insert(addr_of(s), (&**s, Some(parent)));
                        stack.extend(s.children.iter().chain(&s.protos).map(|c| (&**s, c)));
                    }
                    Node::Area(a) => stack.extend(a.children.iter().map(|c| (parent, c))),
                    _ => {}
                }
            }
            self.parents = Some(map);
        }
        let map = self.parents.as_ref()?;
        let (mut me, mut up) = *map.get(&addr_of(scope))?;
        let mut chain = vec![me];
        while let Some(p) = up {
            (me, up) = *map.get(&addr_of(p))?;
            chain.push(me);
        }
        Some(chain)
    }

    /// [`Self::find_subform`], with a warning when nothing (or more than one subform) matches.
    fn find_or_warn(&mut self, spec: &str, what: &str, scope: &Subform) -> Option<&'t Node> {
        let found = self.find_subform(spec, Some(scope));
        if found.is_none() {
            self.warn_once(format!("{what} {spec} names no single subform; it is left out"));
        }
        found
    }

    /// The size of leader or trailer `node` laid out `w` wide: a row of a table by `cols`.
    fn leader_size(&self, node: &Node, w: f64, ctx: &Ctx, depth: usize, cols: Option<&[f64]>) -> (f64, f64) {
        if let (Node::Subform(r), Some(cols)) = (node, cols)
            && r.layout == Layout::Row
        {
            return (w, self.row_height(r, cols, w, ctx, depth, 0));
        }
        self.size_at(node, w, ctx, depth, 0)
    }

    /// Draw leader or trailer `node` where the flow is, in the innermost flowed subform's width,
    /// and move past it. It is not counted as placed, so a leader that leaves too little room
    /// for what follows does not make another break.
    fn lay_leader(&mut self, node: &Node, ctx: &Ctx, depth: usize, cols: Option<&[f64]>) -> Result<(), XfaError> {
        let (_, y, _) = self.cursor();
        let (x, w) = self.leader_span();
        let (lw, h) = self.leader_size(node, w, ctx, depth, cols);
        let at = Rect::new(x, y, lw, h);
        match (node, cols) {
            (Node::Subform(r), Some(cols)) if r.layout == Layout::Row => self.draw_row(r, cols, at, ctx, depth, 0)?,
            _ => self.draw_node(node, at, ctx, depth, 0)?,
        }
        self.advance(h);
        Ok(())
    }

    /// Whether leader or trailer `node` laid out where the flow is ends inside the content area.
    fn fits(&self, node: &Node, ctx: &Ctx, depth: usize, cols: Option<&[f64]>) -> bool {
        let (rect, y, _) = self.cursor();
        let h = self.leader_size(node, self.leader_span().1, ctx, depth, cols).1;
        y + h <= rect.bottom() + 0.01
    }

    /// Where a leader or trailer goes across: the innermost flowed subform's inner width, or the
    /// content area's.
    fn leader_span(&self) -> (f64, f64) {
        let rect = self.cur.as_ref().map_or_else(super::no_page_rect, |c| c.rect);
        self.frames.last().map_or((rect.x, rect.w), |f| f.inner_width())
    }

    /// Start the overflow level of flowed subform `sf`, the innermost of [`Self::frames`], whose
    /// children are laid out `inner_w` wide with `ctx` at `depth`. Nothing is kept for a subform
    /// that asserts no leader or trailer.
    pub(super) fn push_level(&mut self, sf: &Subform, ctx: &Ctx, depth: usize, inner_w: f64, cols: Option<Vec<f64>>) -> bool {
        if sf.overflow_leader.is_none() && sf.overflow_trailer.is_none() {
            return false;
        }
        let list = |l: &Option<String>, s: &mut Self| l.as_deref().map(|l| s.targets(l, sf, ctx, depth, inner_w, cols.as_deref()));
        let trailers = list(&sf.overflow_trailer, self);
        // A table's leader that is one of its own rows is laid out by the table
        // (`flow_table`), which repeats it with the rows that follow.
        let table_row = sf.layout == Layout::Table && sf.overflow_leader.as_ref().is_some_and(|n| super::flow::table_leader(sf, n).is_some());
        let leaders = if table_row { Some(Vec::new()) } else { list(&sf.overflow_leader, self) };
        let frame = self.frames.len().saturating_sub(1);
        self.levels.push(Level { frame, leaders, trailers, used: HashMap::new(), ctx: ctx.clone(), depth, cols });
        true
    }

    /// Give the overflow level of the innermost of [`Self::frames`], if it has one, table columns
    /// `cols`. Its trailers' first heights are measured again with them, at the width they were
    /// measured at, so [`Self::trailer_reserve`] keeps what [`Self::lay_leader`] draws.
    pub(super) fn set_level_cols(&mut self, cols: Vec<f64>) {
        let frame = self.frames.len().saturating_sub(1);
        let Some(level) = self.levels.last().filter(|l| l.frame == frame && l.cols.as_deref() != Some(&cols[..])) else { return };
        let heights: Vec<f64> =
            level.trailers.iter().flatten().map(|t| self.leader_size(t.node, t.w, &level.ctx, level.depth, Some(&cols)).1).collect();
        if let Some(level) = self.levels.last_mut() {
            for (t, h) in level.trailers.iter_mut().flatten().zip(heights) {
                t.h = h;
            }
            level.cols = Some(cols);
        }
    }

    /// A leader or trailer list: names or `#id`s separated by spaces (p. 322). One that names no
    /// single subform is skipped with a warning (p. 323).
    fn targets(&mut self, list: &str, scope: &Subform, ctx: &Ctx, depth: usize, w: f64, cols: Option<&[f64]>) -> Vec<Target<'t>> {
        let mut out = Vec::new();
        for spec in list.split(' ').filter(|s| !s.is_empty()).take(MAX_LIST) {
            let Some(node) = self.find_or_warn(spec, "an overflow leader or trailer", scope) else { continue };
            let max = match node {
                Node::Subform(s) if s.occur_given => s.occur.max.unwrap_or(usize::MAX),
                _ => match self.options.leader_without_occur {
                    LeaderWithoutOccur::Unlimited => usize::MAX,
                    LeaderWithoutOccur::Once => 1,
                },
            };
            let h = self.leader_size(node, w, ctx, depth, cols).1;
            out.push(Target { node, max, w, h });
        }
        out
    }

    /// The leaders (or trailers) the next overflow lays out, as (level, target) indices in the
    /// order they go down: the innermost subform's own, or once spent or when it has none, the
    /// nearest enclosing level's, up to one that blocks (p. 325). With
    /// [`NestedOverflow::EachAsserting`], each enclosing level asserting its own adds its own.
    /// Only levels of the frames up to `cut` (an index in [`Self::frames`]) take part.
    fn due(&self, leader: bool, cut: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (li, l) in self.levels.iter().enumerate().rev() {
            if l.frame > cut {
                continue;
            }
            match l.list(leader) {
                None => continue,
                Some([]) => break,
                Some(_) => {
                    if let Some(t) = l.next(leader) {
                        out.push((li, t));
                        break;
                    }
                }
            }
        }
        if self.options.nested_overflow == NestedOverflow::EachAsserting {
            for (li, l) in self.levels.iter().enumerate().rev() {
                if l.frame < cut
                    && !out.iter().any(|(i, _)| *i == li)
                    && let Some(t) = l.next(leader)
                {
                    out.push((li, t));
                }
            }
            // Trailers innermost first, leaders outermost first.
            out.sort_by_key(|(li, _)| std::cmp::Reverse(*li));
            if leader {
                out.reverse();
            }
        }
        out
    }

    /// The room kept at the bottom of the content area for the trailers the next overflow lays
    /// out, so they fit (p. 320). Which frames that overflow splits ([`Self::overflow_cut`]) is
    /// known only when it comes, after more content or after inner subforms have ended, so the
    /// most any cut can lay is kept: measured at the width drawn at now, and, for an enclosing
    /// frame, at its own width once the frames inside it have ended. Counted whether or not room
    /// is being kept now; [`Self::kept_rect`] applies it.
    pub(super) fn trailer_reserve(&self) -> f64 {
        if self.levels.is_empty() {
            return 0.0;
        }
        let inner = self.frames.len().saturating_sub(1);
        let w = self.leader_span().1;
        let mut most = 0.0_f64;
        for cut in 0..=inner {
            most = most.max(self.reserve_at(cut, w));
            if cut < inner
                && let Some(f) = self.frames.get(cut)
            {
                most = most.max(self.reserve_at(cut, f.inner_width().1));
            }
        }
        // The trailer is laid inside the open subforms, above the bottom insets each adds when
        // it ends.
        if most > 0.0 {
            most += self.frames.iter().map(|f| f.margin.bottom.max(0.0)).sum::<f64>();
        }
        most
    }

    /// The height of the trailers [`Self::due`] picks for an overflow splitting the frames up to
    /// `cut`, drawn `w` wide, summed without building its list: this runs for every placement.
    /// A trailer's first height is kept only at the width it was measured at; any other can
    /// wrap a row differently.
    fn reserve_at(&self, cut: usize, w: f64) -> f64 {
        let height = |l: &Level<'_>| {
            let Some(t) = l.next(false).and_then(|t| l.trailers.as_ref()?.get(t)) else { return 0.0 };
            if t.w.total_cmp(&w).is_eq() { t.h } else { self.leader_size(t.node, w, &l.ctx, l.depth, l.cols.as_deref()).1 }
        };
        let mut sum = 0.0;
        let mut first = None;
        for (li, l) in self.levels.iter().enumerate().rev() {
            if l.frame > cut {
                continue;
            }
            match l.list(false) {
                None => continue,
                Some([]) => break,
                Some(_) => {
                    if l.next(false).is_some() {
                        sum += height(l);
                        first = Some(li);
                        break;
                    }
                }
            }
        }
        if self.options.nested_overflow == NestedOverflow::EachAsserting {
            sum += self.levels.iter().enumerate().filter(|&(li, l)| l.frame < cut && first != Some(li)).map(|(_, l)| height(l)).sum::<f64>();
        }
        sum
    }

    /// The innermost of [`Self::frames`] the overflow about to be made splits, as
    /// [`super::options::MovedWhole`] reads a subform moved on whole; `None` when none is split.
    pub(super) fn overflow_cut(&self) -> Option<usize> {
        let page = self.pages.len().saturating_sub(1);
        let split = |f: &Frame| self.on_area(&f.part) && (f.held || self.has_items_from(page, f.part.items));
        match self.options.moved_whole {
            MovedWhole::NotSplit => self.frames.last().filter(|f| split(f)).map(|_| self.frames.len().saturating_sub(1)),
            MovedWhole::ContainerSplits => self.frames.iter().rposition(split),
        }
    }

    /// Spend a use of each leader (or trailer) the overflow splitting the frames up to `cut`
    /// lays out ([`Self::overflow_cut`]), and lay it out.
    pub(super) fn lay_overflow(&mut self, leader: bool, cut: Option<usize>) -> Result<(), XfaError> {
        let Some(cut) = cut else { return Ok(()) };
        for (li, ti) in self.due(leader, cut) {
            let Some(level) = self.levels.get_mut(li) else { continue };
            let Some(t) = level.list(leader).and_then(|l| l.get(ti)).map(|t| t.node) else { continue };
            *level.used.entry(addr(t)).or_insert(0) += 1;
            let (ctx, depth, cols) = (level.ctx.clone(), level.depth, level.cols.clone());
            if !leader && !self.fits(t, &ctx, depth, cols.as_deref()) {
                self.warn_once("an overflow trailer does not fit in what is left of the content area; it is left out there");
                continue;
            }
            self.lay_leader(t, &ctx, depth, cols.as_deref())?;
        }
        Ok(())
    }

    /// Ready the leader and trailer of a break `mode` asserts, for the break about to be made
    /// in a container laid out with `ctx` at `depth`.
    pub(super) fn ready_break_extras(&mut self, mode: &BreakMode, scope: &Subform, ctx: &Ctx, depth: usize) {
        let leader = mode.leader.as_deref().and_then(|s| self.find_or_warn(s, "a break leader", scope));
        let trailer = mode.trailer.as_deref().and_then(|s| self.find_or_warn(s, "a break trailer", scope));
        self.break_extras = (leader.is_some() || trailer.is_some()).then(|| BreakExtras { leader, trailer, ctx: ctx.clone(), depth });
    }

    /// The half of `extras` that goes in the area being left (`before`) or in the new one, as
    /// [`super::options::BreakLeaders`] says.
    fn break_half<'e>(&self, extras: &BreakExtras<'e>, before: bool) -> Option<&'e Node> {
        let trailer_first = self.options.break_leaders == BreakLeaders::TrailerThenLeader;
        if before == trailer_first { extras.trailer } else { extras.leader }
    }

    /// Lay out the half of `extras` that goes in the area being left, when it fits in what is
    /// left of it; one that does not goes to the next area instead (p. 364) and is returned, for
    /// [`Self::lay_break_after`].
    pub(super) fn lay_break_before<'e>(&mut self, extras: &BreakExtras<'e>) -> Result<Option<&'e Node>, XfaError> {
        let Some(node) = self.break_half(extras, true) else { return Ok(None) };
        let (rect, y, _) = self.cursor();
        let w = self.frames.last().map_or(rect.w, |f| f.inner_width().1);
        let (_, h) = self.leader_size(node, w, &extras.ctx, extras.depth, None);
        if y + h > rect.bottom() + 0.01 {
            return Ok(Some(node));
        }
        self.lay_leader(node, &extras.ctx, extras.depth, None)?;
        Ok(None)
    }

    /// Lay out what [`Self::lay_break_before`] left for the new area, then the half of `extras`
    /// that goes there.
    pub(super) fn lay_break_after(&mut self, extras: &BreakExtras<'_>, late: Option<&Node>) -> Result<(), XfaError> {
        for node in [late, self.break_half(extras, false)].into_iter().flatten() {
            self.lay_leader(node, &extras.ctx, extras.depth, None)?;
        }
        Ok(())
    }

    /// Lay out both halves of `extras` where the flow is, for a break that did not move: its
    /// leader and trailer are laid all the same (pp. 316, 363-364). A half that does not fit
    /// the room left moves the flow to the next area first.
    pub(super) fn lay_break_unmoved(&mut self, extras: &BreakExtras<'_>) -> Result<(), XfaError> {
        let before = self.break_half(extras, true);
        for node in [before, self.break_half(extras, false)].into_iter().flatten() {
            // One that does not fit is content that does not: it overflows to the next area
            // (p. 364), as any content does, and is laid there.
            if !self.fits(node, &extras.ctx, extras.depth, None) {
                let h = self.leader_size(node, self.leader_span().1, &extras.ctx, extras.depth, None).1;
                self.break_frames(h, false)?;
            }
            self.lay_leader(node, &extras.ctx, extras.depth, None)?;
        }
        Ok(())
    }

    /// Lay out the bookend leader (or trailer) `spec` names as content of a flowed subform whose
    /// children go `(x, w)` with `ctx` at `depth`: once per instance, so a subform split across
    /// areas has its leader in the first part and its trailer in the last (p. 318). It is
    /// ordinary content: nothing is reserved, inherited or counted. A target that names no single
    /// subform, or one already being laid out as a bookend round this one, is skipped.
    pub(super) fn lay_bookend(&mut self, spec: Option<&str>, scope: &Subform, (x, w): (f64, f64), ctx: &Ctx, depth: usize) -> Result<(), XfaError> {
        let Some(spec) = spec else { return Ok(()) };
        let Some(node) = self.find_or_warn(spec, "a bookend leader or trailer", scope) else { return Ok(()) };
        if self.bookends.contains(&addr(node)) {
            self.warn_once(format!("the bookend {spec} is laid out inside itself; it is left out there"));
            return Ok(());
        }
        self.bookends.push(addr(node));
        let laid = if flows_as_subform(node) {
            self.flow_subform(node, Some((x, w)), ctx, depth, 0)
        } else {
            self.flow_instances(node, x, w, ctx, depth, 0)
        };
        self.bookends.pop();
        laid
    }
}
