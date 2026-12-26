// Portions adapted from pdfcer-gui (https://github.com/KenM76/pdfcer-gui, commit 5dc7184dcf). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! The Layers panel's Delete Layer and Merge Layers commands: the confirmation before a layer and what it
//! drew are removed, and the dialog that picks the layers to merge and the one that is kept.

use craft::behavior::IconId;
use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::{DialogId, DialogResult, PromptChoice, StandardPrompt};
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use pdfcraft_engine::{DocId, Edit};

use super::PdfCraftApp;
use super::prompts::proceeded;

/// The delete the confirmation was asked for: the document at the edit generation it showed, and the layer.
#[derive(Clone, Copy)]
pub(crate) struct DeleteOpen {
    doc: DocId,
    generation: u64,
    layer: (u32, u16),
    remove_content: bool,
}

/// The merge dialog's document at the edit generation it showed, and the layers it lists in the file's order.
#[derive(Clone)]
pub(crate) struct MergeOpen {
    doc: DocId,
    generation: u64,
    layers: Vec<MergeRow>,
}

/// One layer the merge dialog lists.
#[derive(Clone)]
struct MergeRow {
    id: (u32, u16),
    label: String,
    locked: bool,
}

/// The open delete confirmation and merge dialog.
#[derive(Default)]
pub(crate) struct DeleteMergeUi {
    delete: Option<(DialogId, DeleteOpen)>,
    merge: Option<(DialogId, MergeOpen)>,
}

/// The id of the choice that keeps row `at`, and of the box that merges it.
fn keep_id(at: usize) -> String {
    at.to_string()
}

fn box_key(at: usize) -> String {
    format!("merge{at}")
}

/// The row kept and the rows merged into it, as the dialog's answer has them; the kept row is never merged into
/// itself.
fn picks(rows: usize, fields: &DialogFields) -> (Option<usize>, Vec<usize>) {
    let keep = fields.text("keep").and_then(|k| k.parse::<usize>().ok()).filter(|k| *k < rows);
    let merged = (0..rows).filter(|at| Some(*at) != keep && fields.bool(&box_key(*at)).unwrap_or(false)).collect();
    (keep, merged)
}

fn merge_dialog<'a>(fields: &'a mut DialogFields, rows: &[MergeRow]) -> ParamDialog<'a> {
    let choices = rows.iter().enumerate().map(|(at, r)| (keep_id(at), shown_label(r).into())).collect();
    let mut params = vec![
        Param::section(tl!("Keep")),
        Param::new("keep", tl!("Layer to keep"), ParamKind::choice(choices, Some(keep_id(0)))),
        Param::section(tl!("Merge these layers into it")),
    ];
    for (at, row) in rows.iter().enumerate() {
        params.push(Param::new(box_key(at), shown_label(row), ParamKind::bool(false)));
    }
    let (keep, merged) = picks(rows.len(), fields);
    let locked: Vec<&str> = merged.iter().chain(keep.iter()).filter_map(|at| rows.get(*at)).filter(|r| r.locked).map(|r| r.label.as_str()).collect();
    let locked_note =
        (!locked.is_empty()).then(|| crate::i18n::fmt(tl!("Locked: {names}. Merging changes them anyway."), &[("names", &locked.join(", "))]));
    let reason = merged.is_empty().then(|| tl!("Tick at least one other layer to merge into the kept one."));
    let mut dialog = ParamDialog::new("layer-merge", tl!("Merge Layers"), params)
        .values(Bind::bound(fields))
        .ok_label(tl!("Merge").into())
        .ok_enabled(reason.is_none())
        .below(move |ui, _| {
            Text::new(tl!("What is on the merged layers moves onto the kept layer, and the merged layers are removed. The kept layer keeps its own name, visibility, lock, print and export settings. This can be undone."))
                .shade(Shade::Muted)
                .show(ui);
            if let Some(note) = &locked_note {
                Text::new(note.clone()).tone(Tone::Warn).show(ui);
            }
            if let Some(reason) = reason {
                Text::new(reason).tone(Tone::Bad).show(ui);
            }
        });
    if let Some(reason) = reason {
        dialog = dialog.ok_reason(reason.into());
    }
    dialog
}

/// The row's label as the lists show it: a locked layer says so before it is picked.
fn shown_label(row: &MergeRow) -> String {
    if row.locked { crate::i18n::fmt(tl!("{label} (locked)"), &[("label", &row.label)]) } else { row.label.clone() }
}

/// The labels of `names`, with a repeated name told apart by its object number.
fn row_labels(layers: &[pdfcraft_render::Layer]) -> Vec<MergeRow> {
    layers
        .iter()
        .map(|l| {
            let name = l.name.trim();
            let repeated = layers.iter().filter(|o| o.name.trim() == name).count() > 1;
            let label = if repeated { format!("{name} ({})", l.id.0) } else { name.to_owned() };
            MergeRow { id: l.id, label, locked: l.locked }
        })
        .collect()
}

impl PdfCraftApp {
    fn layer_by_index(&self, layer: usize) -> Option<(DocId, pdfcraft_render::Layer)> {
        let (_, doc) = self.active_ids()?;
        Some((doc, self.session.get(doc)?.info.layers.get(layer)?.clone()))
    }

    /// Delete the layer at `layer` (an index into the active document's layers). Removing its content is asked
    /// about first, and so is deleting a locked layer; keeping the content is one undo step at once.
    pub(crate) fn request_layer_delete(&mut self, ctx: &egui::Context, layer: usize, remove_content: bool) {
        let Some((doc, found)) = self.layer_by_index(layer) else { return };
        let generation = self.session.get(doc).map_or(0, |d| d.edit_generation());
        let open = DeleteOpen { doc, generation, layer: found.id, remove_content };
        if !remove_content && !found.locked {
            return self.finish_layer_delete(ctx, open);
        }
        let name = found.name.trim().to_owned();
        let mut message = if remove_content {
            crate::i18n::fmt(
                tl!("Delete the layer \"{name}\" and everything on it? The text, graphics and pictures on this layer are removed from the pages."),
                &[("name", &name)],
            )
        } else {
            crate::i18n::fmt(tl!("Delete the layer \"{name}\"? What it shows stays on the pages, on no layer."), &[("name", &name)])
        };
        if found.locked {
            message.push(' ');
            message.push_str(tl!("The layer is locked."));
        }
        let (title, button) = if remove_content {
            (tl!("Delete layer and its content?"), tl!("Delete Layer and Content"))
        } else {
            (tl!("Delete layer?"), tl!("Delete Layer"))
        };
        let prompt = StandardPrompt::custom(message)
            .title(title)
            .icon(IconId::new("trash"))
            .button(PromptChoice::Proceed, button)
            .button(PromptChoice::Cancel, tl!("Cancel"))
            .default_choice(PromptChoice::Cancel)
            .instance("delete-layer");
        if let Some((old, _)) = self.layers_ui.dm.delete.take() {
            self.dialogs.cancel_by_id(ctx, old);
        }
        self.layers_ui.dm.delete = Some((self.dialogs.open(prompt), open));
    }

    /// Delete the layer the Layers panel last had the lead on.
    pub(crate) fn delete_lead_layer(&mut self, ctx: &egui::Context, remove_content: bool) {
        match self.lead_layer_index() {
            Some(layer) => self.request_layer_delete(ctx, layer, remove_content),
            None => self.notify_tr("Select a layer in the Layers panel first."),
        }
    }

    fn finish_layer_delete(&mut self, ctx: &egui::Context, open: DeleteOpen) {
        if !self.layer_dialog_current(open.doc, open.generation) {
            self.notify_tr("The document changed while the question was open, so nothing was deleted. Delete the layer again.");
            return;
        }
        if self.apply_edit(ctx, Edit::DeleteLayer { layers: vec![open.layer], remove_content: open.remove_content }) {
            self.layers_ui.lead = None;
        }
    }

    /// Open the Merge Layers dialog, with the layer at `seed` the one kept.
    pub(crate) fn open_merge_layers(&mut self, ctx: &egui::Context, seed: Option<usize>) {
        let Some((_, doc)) = self.active_ids() else { return };
        let Some(open_doc) = self.session.get(doc) else { return };
        let rows = row_labels(&open_doc.info.layers);
        if rows.len() < 2 {
            return self.notify_tr("Merging needs at least two layers.");
        }
        let generation = open_doc.edit_generation();
        let start = seed.filter(|s| *s < rows.len()).unwrap_or(0);
        let shown = rows.clone();
        let mut fields = DialogFields::new();
        fields.set("keep", keep_id(start));
        let hosted = HostedParamDialog::new(ctx, "layer-merge", fields, move |fields| merge_dialog(fields, &shown));
        if let Some((old, _)) = self.layers_ui.dm.merge.take() {
            self.dialogs.cancel_by_id(ctx, old);
        }
        self.layers_ui.dm.merge = Some((self.dialogs.open(hosted), MergeOpen { doc, generation, layers: rows }));
    }

    /// Takes the answers of the delete question and the merge dialog, and cancels one whose document changed.
    pub(crate) fn layer_delete_merge_pass(&mut self, ctx: &egui::Context) {
        if let Some((dialog, open)) = self.layers_ui.dm.delete {
            if let Some(go) = proceeded(self.dialogs.take_by_id::<StandardPrompt>(dialog)) {
                self.layers_ui.dm.delete = None;
                if go {
                    self.finish_layer_delete(ctx, open);
                }
            } else if !self.layer_dialog_current(open.doc, open.generation) {
                self.dialogs.cancel_by_id(ctx, dialog);
                self.layers_ui.dm.delete = None;
            }
        }
        if let Some((dialog, open)) = self.layers_ui.dm.merge.clone() {
            match self.dialogs.take_by_id::<HostedParamDialog>(dialog) {
                Some(DialogResult::Ok(result)) => {
                    self.layers_ui.dm.merge = None;
                    self.finish_layer_merge(ctx, &open, &result);
                }
                Some(_) => self.layers_ui.dm.merge = None,
                None => {
                    if !self.layer_dialog_current(open.doc, open.generation) {
                        self.dialogs.cancel_by_id(ctx, dialog);
                        self.layers_ui.dm.merge = None;
                    }
                }
            }
        }
    }

    fn finish_layer_merge(&mut self, ctx: &egui::Context, open: &MergeOpen, result: &ParamResult) {
        if !self.layer_dialog_current(open.doc, open.generation) {
            self.notify_tr("The document changed while the dialog was open, so nothing was merged. Choose Merge Layers again.");
            return;
        }
        let (keep, merged) = picks(open.layers.len(), &result.fields);
        let Some(target) = keep.and_then(|k| open.layers.get(k)).map(|r| r.id) else { return };
        let merged: Vec<(u32, u16)> = merged.iter().filter_map(|at| open.layers.get(*at)).map(|r| r.id).collect();
        if merged.is_empty() {
            return self.notify_tr("Tick at least one other layer to merge into the kept one.");
        }
        if self.apply_edit(ctx, Edit::MergeLayers { target, merged }) {
            self.layers_ui.lead = Some((open.doc, target));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_layer_says_so_in_the_merge_lists_before_it_is_picked() {
        let open = MergeRow { id: (1, 0), label: "Walls".into(), locked: false };
        let locked = MergeRow { id: (2, 0), label: "Doors".into(), locked: true };
        assert_eq!(shown_label(&open), "Walls");
        assert_eq!(shown_label(&locked), "Doors (locked)");
    }
}
