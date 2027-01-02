// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Helpers of [`Layouter::split_block`]: where a block's break falls, keeping a tall draw's
//! orphans and widows (XFA 3.3, "para"), and what goes on either side of it.

use super::common::{WidgetRest, divide, solid_extent, split_widget, widget_box};
use super::flow::lowest_break;
use super::items::Item;
use super::{Layouter, Leaf, LineConflict, MAX_MEASURES, Rect, XfaError};

impl Layouter<'_> {
    /// Spend `work` of the layout's measure budget on splitting a block.
    pub(super) fn charge_split(&self, work: usize) -> Result<(), XfaError> {
        self.measures.set(self.measures.get().saturating_add(work));
        if self.measures.get() > MAX_MEASURES {
            return Err(XfaError::TooLarge("a subform is split across too many content areas to lay out".into()));
        }
        Ok(())
    }

    /// Where a split breaks the area `rect`, `shift` below its drawn place. A field being split
    /// (`field`) leaves room for the bottom margins of the flowed subforms round it.
    pub(super) fn split_limit(&mut self, rect: Rect, field: bool, first_segment: bool, seg_top: f64, shift: &mut f64) -> f64 {
        let margins = if field { self.frames_bottom() } else { 0.0 };
        let mut limit = rect.bottom() - margins + *shift;
        if field && !first_segment && limit <= seg_top + 0.01 {
            // The subforms' margins leave nothing of this content area (a smaller one than
            // the field started in): breaking on would leave the same nothing in each like it.
            // The field goes on past their bottom margins, and from the top of the area when
            // their top margins took all of it, and they, which can't hold it here, are drawn
            // without their border, as round anything that runs out of them.
            limit = rect.bottom() + *shift;
            if limit <= seg_top + 0.01 {
                *shift = seg_top - rect.y;
                limit = rect.bottom() + *shift;
            }
            for f in &mut self.frames {
                f.lost = true;
            }
        }
        limit
    }

    /// Record the piece of the field being split (`f`) between `seg_top` and `cut`, where its
    /// border goes on this page.
    pub(super) fn hold_piece(&mut self, f: Rect, seg_top: f64, cut: f64, dx: f64, shift: f64) {
        let (from, to) = (f.y.max(seg_top), f.bottom().min(cut));
        let page = self.pages.len().saturating_sub(1);
        let at = self.pages.last().map_or(0, |p| p.items.len());
        if to - from > 0.01
            && let Some(s) = &mut self.splitting
        {
            s.pieces.push((page, at, Rect::new(f.x + dx, from - shift, f.w, to - from)));
            // The flowed subforms round it hold this piece here, even if it draws nothing.
            let here: Vec<bool> = self.frames.iter().map(|fr| self.on_area(&fr.part)).collect();
            for (fr, here) in self.frames.iter_mut().zip(here) {
                fr.held |= here;
            }
        }
    }

    /// Go on to the content area after a split's break at `cut`: its rect and the top a piece
    /// starts at there.
    pub(super) fn area_after_break(&mut self, field: bool, flows_on: bool, cut: f64, end: f64, shift: f64) -> Result<(Rect, f64), XfaError> {
        if field || flows_on {
            // A field breaks the flowed subforms round it as a field moving on whole does, and
            // so does a flowing subform: each closes its part at the break, after its bottom
            // margin, and opens a new one, after its top margin, in the next content area.
            let area_h = self.cursor().0.h;
            if let Some(c) = &mut self.cur {
                c.y = (cut - shift).min(c.rect.bottom()).max(c.y);
                if field {
                    c.placed = true;
                }
            }
            // A flowing subform's rest that fits an area has the top margins give way to it,
            // as `make_room` does.
            let left = (end - cut).max(0.0);
            self.break_frames(if flows_on && left <= area_h + 0.01 { left } else { 0.0 }, false)?;
            let (rect, y, _) = self.cursor();
            Ok((rect, y))
        } else {
            self.next_area()?;
            let (rect, _, _) = self.cursor();
            Ok((rect, rect.y))
        }
    }
}

/// The items on this side of `cut` (with the closed piece of the split widget's box down to it)
/// and the rest, which goes on; `widget_rest` keeps what is left of that box.
pub(super) fn divide_rest(rest: Vec<Rest>, cut: f64, loose: &impl Fn(&Item) -> bool, widget_rest: &mut Option<WidgetRest>) -> (Vec<Item>, Vec<Rest>) {
    let mut here = Vec::new();
    let mut below = Vec::new();
    // The rest of the split widget's box: a piece down to this break, closed on every side, and
    // what is left of it goes on.
    if let Some((r, border)) = widget_rest.take() {
        let bottom = r.bottom().min(cut);
        if bottom - r.y > 0.01 {
            here.extend(widget_box(Rect::new(r.x, r.y, r.w, bottom - r.y), &border));
        }
        if r.bottom() > cut + 0.01 {
            let y = cut.max(r.y);
            *widget_rest = Some((Rect::new(r.x, y, r.w, r.bottom() - y), border));
        }
    }
    for (item, kept, group) in rest {
        if loose(&item) {
            let (upper, whole, rest_box) = split_widget(item, cut);
            here.extend(upper);
            below.extend(whole.map(|it| (it, None, None)));
            if rest_box.is_some() {
                *widget_rest = rest_box;
            }
            continue;
        }
        if let Some((top, _)) = kept {
            if top < cut - 0.01 {
                here.push(item)
            } else {
                below.push((item, kept, group))
            }
            continue;
        }
        match divide(item, cut) {
            (Some(a), None) => here.push(a),
            (None, Some(b)) => below.push((b, None, group)),
            (Some(a), Some(b)) => {
                here.push(a);
                below.push((b, None, group));
            }
            (None, None) => {}
        }
    }
    (here, below)
}

/// The lowest break at or above `limit` that crosses none of the solid items of `rest` (bar the
/// `loose` widget) and leaves each tall draw's text its orphans and widows: it moves up to the
/// line that does (or to the draw's top), then past anything it crosses there. With the break,
/// how many times the line rule read the items (each read costs `rest.len() * tall.len()`).
pub(super) fn break_keeping_lines(
    rest: &[Rest],
    tall: &[Tall],
    loose: &impl Fn(&Item) -> bool,
    limit: f64,
    seg_top: f64,
    fresh: bool,
    conflict: LineConflict,
) -> (f64, usize) {
    let solid = || rest.iter().filter(|(item, ..)| !loose(item)).filter_map(|(item, kept, _)| kept.or_else(|| solid_extent(item)));
    let mut cut = lowest_break(solid(), limit, seg_top, fresh);
    let first = cut;
    let mut reads = 0;
    for _ in 0..rest.len().min(MAX_LINE_MOVES) {
        reads += 1;
        let kept = keep_lines(rest, tall, (first, cut), seg_top, fresh, conflict);
        if kept >= cut - 0.01 {
            break;
        }
        cut = lowest_break(solid(), kept, seg_top, fresh).min(kept);
    }
    (cut, reads)
}

/// A leaf too tall to move whole whose text keeps orphans or widows: its top, and the fewest lines
/// a break leaves above and below.
pub(super) type Tall = (f64, (u32, u32));

/// What a split knows of the leaves of the items it places, one entry per item.
pub(super) struct Sorted {
    /// The extent of the leaf the item moves whole with.
    pub(super) extents: Vec<Option<(f64, f64)>>,
    /// The [`Tall`] leaf in `tall` the item is part of.
    pub(super) groups: Vec<Option<usize>>,
    pub(super) tall: Vec<Tall>,
}

/// [`Sorted`] for the `count` items from index `first` on.
pub(super) fn sort_leaves(leaves: &[Leaf], first: usize, count: usize, area_h: f64) -> Sorted {
    let mut out = Sorted { extents: vec![None; count], groups: vec![None; count], tall: Vec::new() };
    for &(start, end, top, bottom, lines) in leaves {
        let range = start.checked_sub(first).map(|s| s..end.saturating_sub(first));
        if bottom - top <= area_h + 0.01 {
            if let Some(slots) = range.and_then(|r| out.extents.get_mut(r)) {
                slots.fill(Some((top, bottom)));
            }
        } else if (lines.0 > 1 || lines.1 > 1)
            && let Some(slots) = range.and_then(|r| out.groups.get_mut(r))
        {
            slots.fill(Some(out.tall.len()));
            out.tall.push((top, lines));
        }
    }
    out
}

/// An item still to place in a split: the extent of the leaf it moves whole with, if any, and
/// which tall draw of [`Sorted::tall`] it is part of.
pub(super) type Rest = (Item, Option<(f64, f64)>, Option<usize>);

/// The most times one break moves up for the orphans and widows of the text it goes through.
const MAX_LINE_MOVES: usize = 64;

/// `cut`, or a break above it that leaves each tall draw's text in `tall` the fewest lines its
/// `orphans` asks for above the break and its `widows` below (XFA 3.3, "para"). A draw whose
/// lines can't keep both moves on whole, unless it starts a piece at the top of a content area
/// that holds nothing else (not `fresh`), when `cut` stays. `first` is the break before any line
/// moved it: whether the orphans fit is judged there.
fn keep_lines(rest: &[Rest], tall: &[Tall], (first, cut): (f64, f64), seg_top: f64, fresh: bool, conflict: LineConflict) -> f64 {
    let mut out = cut;
    for (g, &(top, (orphans, widows))) in tall.iter().enumerate() {
        // The draw's lines still to place, one per baseline (within 0.5pt), so runs of mixed
        // sizes on one line count once; each line stands at the top of its tallest run.
        let mut runs: Vec<(f64, f64)> = rest.iter().filter(|(_, _, group)| *group == Some(g)).filter_map(|(item, ..)| text_line(item)).collect();
        runs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut lines: Vec<f64> = Vec::new();
        let mut last = f64::NEG_INFINITY;
        for (baseline, run_top) in runs {
            match lines.last_mut() {
                Some(line) if (baseline - last).abs() < 0.5 => *line = line.min(run_top),
                _ => lines.push(run_top),
            }
            last = baseline;
        }
        lines.sort_by(f64::total_cmp);
        let above = lines.iter().filter(|t| **t < cut - 0.01).count();
        if above == 0 || above == lines.len() {
            continue;
        }
        // The option chooses only for orphans that fit above the first cut; ones that don't move
        // the draw on.
        let fits = lines.iter().filter(|t| **t < first - 0.01).count() >= orphans.max(1) as usize;
        let (orphans, widows) = counts(orphans, widows, lines.len(), conflict);
        let keep = above.min(lines.len().saturating_sub(widows));
        let at = if fits && keep >= orphans { lines.get(keep).copied() } else { None };
        let moved = at.unwrap_or(if top > seg_top + 0.01 {
            top
        } else if fresh {
            seg_top
        } else {
            cut
        });
        out = out.min(moved);
    }
    out
}

/// The fewest lines (`orphans`, `widows`, at least one each) a break leaves above and below the
/// `lines` of a draw, `conflict` choosing which yields when there are too few for both.
fn counts(orphans: u32, widows: u32, lines: usize, conflict: LineConflict) -> (usize, usize) {
    let (orphans, widows) = (orphans.max(1) as usize, widows.max(1) as usize);
    if orphans.saturating_add(widows) <= lines {
        return (orphans, widows);
    }
    match conflict {
        LineConflict::MoveWhole => (orphans, widows),
        LineConflict::KeepWidows => (lines.saturating_sub(widows).max(1), widows),
        LineConflict::KeepOrphans => (orphans, lines.saturating_sub(orphans).max(1)),
    }
}

/// The baseline and top of `item` if it is a run of text, shown in every view or only some.
fn text_line(item: &Item) -> Option<(f64, f64)> {
    match item {
        Item::Text(s) => solid_extent(item).map(|(top, _)| (s.baseline, top)),
        Item::Only { item, .. } => text_line(item),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Font;
    use crate::text::{Face, Span};

    /// A line of one tall draw in the default font, its top at `top`.
    fn line(top: f64) -> Rest {
        let face = Face::of(&Font::default());
        let baseline = top + face.size * 0.8;
        (Item::Text(Span { x: 0.0, baseline, text: "L".into(), face, link: None }), None, Some(0))
    }

    /// A run of one tall draw in the default font at `size`, on `baseline`.
    fn run(baseline: f64, size: f64) -> Rest {
        let face = Face::of(&Font { size, ..Font::default() });
        (Item::Text(Span { x: 0.0, baseline, text: "L".into(), face, link: None }), None, Some(0))
    }

    /// A 10pt and a 20pt run on one baseline are one line: with two orphans asked and only that
    /// line above the break, the draw moves on whole (to its top).
    #[test]
    fn runs_of_mixed_sizes_on_one_baseline_count_as_one_line() {
        let mut rest = vec![run(30.0, 10.0), run(30.0, 20.0)];
        rest.extend((1..9).map(|i| run(30.0 + f64::from(i) * 12.0, 10.0)));
        let tall = [(5.0, (2, 1))];
        let (cut, _) = break_keeping_lines(&rest, &tall, &|_| false, 34.0, 0.0, false, LineConflict::MoveWhole);
        assert!((cut - 5.0).abs() < 0.01, "{cut}");
    }

    /// A break the widows move up is read twice: once to move it, once to see it holds. Each read
    /// is charged to the layout's budget.
    #[test]
    fn the_line_rule_counts_each_read_of_the_items() {
        let rest: Vec<Rest> = (0..10).map(|i| line(f64::from(i) * 12.0)).collect();
        let tall = [(0.0, (1, 3))];
        let (cut, reads) = break_keeping_lines(&rest, &tall, &|_| false, 100.0, 0.0, false, LineConflict::MoveWhole);
        assert!((cut - 84.0).abs() < 0.01, "{cut}");
        assert_eq!(reads, 2);
    }
}
