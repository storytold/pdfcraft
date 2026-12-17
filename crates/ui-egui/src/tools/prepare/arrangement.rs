//! Prepare a form commands for arranging the selected widgets.

use std::collections::{BTreeMap, HashMap};

use super::{Arrange, Edit, FieldProps, arrange};
use crate::PdfCraftApp;

impl PdfCraftApp {
    pub(crate) fn selected_field_count(&self) -> usize {
        if !self.is_preparing() {
            return 0;
        }
        self.active.and_then(|i| self.views.get(i)).map_or(0, |view| {
            let picked = &view.session.prepare;
            if picked.selected.is_some() { 1 + picked.also.len() } else { 0 }
        })
    }

    pub(crate) fn arrange_selected_fields(&mut self, ctx: &egui::Context, id: &str) -> bool {
        let Some((i, doc_id)) = self.active_ids() else { return false };
        let Some(doc) = self.session.get(doc_id) else { return false };
        let view = &self.views[i];
        let picked = &view.session.prepare;
        let Some(anchor) = picked.selected.as_ref() else { return false };
        let edit = match id {
            "center_horizontal" | "center_vertical" | "center_both" => {
                let selected = std::iter::once(anchor).chain(&picked.also);
                let Some(edits) = center_fields(doc, view.view.rotation, selected, id != "center_vertical", id != "center_horizontal") else {
                    return false;
                };
                (!edits.is_empty()).then(|| Edit::Batch { label: "Center fields on page".into(), edits })
            }
            _ => {
                let op = match id {
                    "align_left" => Arrange::AlignLeft,
                    "align_center_h" => Arrange::AlignCenterH,
                    "align_right" => Arrange::AlignRight,
                    "align_top" => Arrange::AlignTop,
                    "align_center_v" => Arrange::AlignCenterV,
                    "align_bottom" => Arrange::AlignBottom,
                    "match_width" => Arrange::SameWidth,
                    "match_height" => Arrange::SameHeight,
                    "match_both" => Arrange::SameSize,
                    "distribute_h" => Arrange::DistributeH,
                    "distribute_v" => Arrange::DistributeV,
                    _ => return false,
                };
                arrange(&doc.form, anchor, &picked.also, op)
            }
        };
        edit.is_none_or(|edit| self.apply_edit(ctx, edit))
    }
}

/// Translate the bounds of the selection on each page to the center of that page's crop box.
/// A quarter turn exchanges the display axes. Resolve all widgets before applying any edit.
fn center_fields<'a>(
    doc: &pdfcraft_engine::Document,
    rotation: u16,
    selected: impl Iterator<Item = &'a (String, usize)>,
    horizontal: bool,
    vertical: bool,
) -> Option<Vec<Edit>> {
    let fields: HashMap<_, _> = doc.form.iter().map(|f| (f.name.as_str(), &f.widgets)).collect();
    let mut pages = BTreeMap::<usize, Vec<_>>::new();
    for (name, index) in selected {
        let widget = fields.get(name.as_str())?.get(*index)?;
        pages.entry(widget.page?).or_default().push((name, *index, widget.rect));
    }
    let mut edits = Vec::new();
    for (page, widgets) in pages {
        let info = doc.info.pages.get(page)?;
        let first = widgets.first()?.2;
        let bounds = widgets.iter().fold(first, |b, (_, _, r)| [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])]);
        let crop = info.crop.map(f64::from);
        let turned = (rotation % 180 + info.rotation % 180) % 180 == 90;
        let (x, y) = if turned { (vertical, horizontal) } else { (horizontal, vertical) };
        let dx = if x { (crop[0] + crop[2] - bounds[0] - bounds[2]) * 0.5 } else { 0.0 };
        let dy = if y { (crop[1] + crop[3] - bounds[1] - bounds[3]) * 0.5 } else { 0.0 };
        if dx.abs() < 1e-6 && dy.abs() < 1e-6 {
            continue;
        }
        for (name, index, [x0, y0, x1, y1]) in widgets {
            let props = FieldProps { rect: Some((index, [x0 + dx, y0 + dy, x1 + dx, y1 + dy])), ..Default::default() };
            edits.push(Edit::SetFieldProps { name: name.clone(), props: Box::new(props) });
        }
    }
    Some(edits)
}
