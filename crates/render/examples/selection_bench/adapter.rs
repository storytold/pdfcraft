//! Same-page adapter for the canvas selection policy at default view rotation: the Select tool
//! calls the same [`SelectionLayout::press`] and [`SelectionLayout::drag`].
//!
//! `SELECTION_BENCH_POLICY` selects an ablation of the drag policy on the same layout: `rows`
//! takes the nearest glyph and visual rows everywhere (the policy of main and PR #9325), `flow`
//! holds every drag to its flow and takes rows only inside a table region (the first redesign).
use super::{PageText, Point};
use pdfcraft_render::text::selection::{self, SelectionLayout};
use std::cell::Cell;

pub(super) struct Selection<'a> {
    layer: &'a PageText,
    layout: SelectionLayout,
    /// The flow the drag reached last, kept from move to move as the canvas keeps it.
    active_flow: Cell<Option<usize>>,
    policy: Policy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Policy {
    Shared,
    Rows,
    Flow,
}

pub(super) struct Selected(selection::Selected);

impl Selected {
    pub(super) fn contents(self, layer: &PageText) -> (Vec<usize>, String) {
        (self.0.glyphs(), self.0.text(layer))
    }

    pub(super) fn validate(&self, layer: &PageText, seen: &mut [usize], step: usize, anchor: usize) -> bool {
        let glyphs = self.0.glyphs();
        glyphs.contains(&anchor)
            && glyphs.iter().all(|&id| {
                let Some(seen) = seen.get_mut(id) else { return false };
                if *seen == step || !layer.glyphs[id].quad.iter().flatten().all(|v| v.is_finite()) {
                    return false;
                }
                *seen = step;
                true
            })
    }
}

impl<'a> Selection<'a> {
    pub(super) fn new(layer: &'a PageText) -> Self {
        Self::with_layout(layer, SelectionLayout::new(layer))
    }

    pub(super) fn with_layout(layer: &'a PageText, layout: SelectionLayout) -> Self {
        let policy = match std::env::var("SELECTION_BENCH_POLICY").as_deref() {
            Ok("rows") => Policy::Rows,
            Ok("flow") => Policy::Flow,
            _ => Policy::Shared,
        };
        Self { layer, layout, active_flow: Cell::new(None), policy }
    }

    pub(super) fn anchor(&self, point: Point) -> Option<usize> {
        self.active_flow.set(None);
        match self.policy {
            Policy::Rows => self.layer.nearest(point[0], point[1]),
            _ => self.layout.press(self.layer, point),
        }
    }

    pub(super) fn drag(&self, anchor: usize, point: Point) -> Option<Selected> {
        let range = |head: usize| anchor.min(head)..anchor.max(head).saturating_add(1);
        let rows = |head: usize| {
            self.layer.visual_between(anchor, head, Some(point[0])).map_or_else(|| selection::Selected::Range(range(head)), selection::Selected::Rows)
        };
        let selected = match self.policy {
            Policy::Shared => {
                let (hit, selected) = self.layout.drag(self.layer, anchor, point, self.active_flow.get())?;
                self.active_flow.set(Some(hit.flow));
                selected
            }
            Policy::Rows => rows(self.layer.nearest(point[0], point[1])?),
            Policy::Flow if self.layout.is_table_at(anchor) => rows(self.layout.press(self.layer, point)?),
            Policy::Flow => {
                let anchor_flow = self.layout.flow_of(anchor)?;
                let hit = self.layout.focus(self.layer, point, self.active_flow.get().unwrap_or(anchor_flow))?;
                self.active_flow.set(Some(hit.flow));
                match self.layout.flow_ranges(hit.flow, range(hit.glyph)) {
                    parts if hit.flow == anchor_flow && parts.len() > 1 => selection::Selected::Flow(parts),
                    _ => selection::Selected::Range(range(hit.glyph)),
                }
            }
        };
        Some(Selected(selected))
    }
}
