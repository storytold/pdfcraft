//! Same-page adapter for the canvas selection policy at default view rotation: the Select tool
//! calls the same [`SelectionLayout::press`] and [`SelectionLayout::drag`].
//!
//! `SELECTION_BENCH_POLICY` selects an ablation of the drag policy on the same layout: `rows`
//! takes the nearest glyph and visual rows everywhere (the policy of main and PR #9325), `flow`
//! holds every drag to its flow and takes rows only inside a table region (the first redesign).
use super::{PageText, Point};
use pdfcraft_render::text::selection::{self, SelectionLayout};
use pdfcraft_render::vision::VisionRegion;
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

impl<'a> Selection<'a> {
    pub(super) fn new(layer: &'a PageText) -> Self {
        Self::with_layout(layer, SelectionLayout::new(layer))
    }

    pub(super) fn with_evidence(layer: &'a PageText, evidence: &[VisionRegion]) -> Self {
        if evidence.is_empty() {
            return Self::new(layer);
        }
        Self::with_layout(layer, SelectionLayout::from_graph(layer, layer.layout_graph_with_vision(evidence)))
    }

    fn with_layout(layer: &'a PageText, layout: SelectionLayout) -> Self {
        let policy = match std::env::var("SELECTION_BENCH_POLICY").as_deref() {
            Ok("rows") => Policy::Rows,
            Ok("flow") => Policy::Flow,
            _ => Policy::Shared,
        };
        Self { layer, layout, active_flow: Cell::new(None), policy }
    }

    /// The glyphs `selected` holds and the text Copy gives for it: as the canvas serializes it, through the layout
    /// (the cells of the tables it knows), except in the `rows` ablation, which keeps the policy's own serializer.
    pub(super) fn contents(&self, selected: Selected) -> (Vec<usize>, String) {
        let text = match self.policy {
            Policy::Rows => selected.0.text(self.layer),
            Policy::Shared | Policy::Flow => self.layout.text(self.layer, &selected.0),
        };
        (selected.0.glyphs(), text)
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
            // Inside a table, its rows as the shared policy takes them: the table's own glyphs, nothing beside it.
            Policy::Flow if self.layout.is_table_at(anchor) => {
                let head = self.layout.press(self.layer, point)?;
                let table = self.layout.table_glyphs(anchor)?;
                let rows = self.layer.table_rows(anchor, head, Some(point[0]), table);
                rows.map_or_else(|| selection::Selected::Rows(range(head).collect()), selection::Selected::Rows)
            }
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
