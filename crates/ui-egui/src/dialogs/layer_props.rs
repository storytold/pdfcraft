//! The Layer Properties and New Layer dialogs of the Layers panel.

use craft::theme::variant::Tone;
use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::{DialogId, DialogResult};
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use pdfcraft_engine::{DocId, Edit, LayerEdit, LayerOutputState as OutputState, LayerProperties};

use super::PdfCraftApp;

/// The most characters a layer's name may have in these dialogs.
pub(crate) const MAX_NAME_CHARS: usize = 256;

/// The layer the Properties dialog was opened for: the document at the edit generation it showed, and the layer's
/// properties as the file stated them.
#[derive(Clone)]
pub(crate) struct PropsOpen {
    doc: DocId,
    generation: u64,
    layer: (u32, u16),
    original: LayerProperties,
}

/// The document the New Layer dialog was opened for, at the edit generation it showed.
#[derive(Clone, Copy)]
pub(crate) struct NewOpen {
    doc: DocId,
    generation: u64,
}

/// The Layers panel's dialogs and the row its Properties command acts on.
#[derive(Default)]
pub(crate) struct LayersUi {
    props: Option<(DialogId, PropsOpen)>,
    new: Option<(DialogId, NewOpen)>,
    /// The document and the layer (its object id) of the row the panel last selected.
    pub(crate) lead: Option<(DocId, (u32, u16))>,
    /// The delete question and the merge dialog.
    pub(crate) dm: super::layer_delete_merge::DeleteMergeUi,
}

fn state_id(state: OutputState) -> &'static str {
    match state {
        OutputState::WhenVisible => "view",
        OutputState::Always => "always",
        OutputState::Never => "never",
    }
}

fn state_of(id: Option<&str>) -> OutputState {
    match id {
        Some("always") => OutputState::Always,
        Some("never") => OutputState::Never,
        _ => OutputState::WhenVisible,
    }
}

/// What is wrong with a name, or `None` when it can be used.
fn name_problem(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some(tl!("A layer needs a name."))
    } else if name.trim().chars().count() > MAX_NAME_CHARS {
        Some(tl!("A layer's name can have at most 256 characters."))
    } else {
        None
    }
}

/// The dialog over `start`; `others` are the names of the other layers, which a name may repeat but is warned of.
fn dialog<'a>(fields: &'a mut DialogFields, title: &'static str, start: &LayerProperties, others: &[String], ok: &'static str) -> ParamDialog<'a> {
    let states = || {
        vec![
            ("view".to_owned(), tl!("Only when shown").into()),
            ("always".to_owned(), tl!("Always").into()),
            ("never".to_owned(), tl!("Never").into()),
        ]
    };
    let params = vec![
        Param::new("name", tl!("Name"), ParamKind::text(start.name.clone())),
        Param::new("visible", tl!("Shown when the document opens"), ParamKind::bool(start.visible)),
        Param::new("locked", tl!("Locked (readers can't show or hide it)"), ParamKind::bool(start.locked)),
        Param::new("print", tl!("Prints"), ParamKind::choice(states(), Some(state_id(start.print).into()))),
        Param::new("export", tl!("Exports"), ParamKind::choice(states(), Some(state_id(start.export).into()))),
    ];
    let name = fields.text("name").unwrap_or(&start.name).trim().to_owned();
    // A name left as the file has it is not this dialog's to refuse: the other settings can still change.
    let problem = if name == start.name.trim() { None } else { name_problem(&name) };
    let repeated = problem.is_none() && others.contains(&name);
    let mut dialog = ParamDialog::new("layer-properties", tl!(title), params)
        .values(Bind::bound(fields))
        .ok_label(tl!(ok).into())
        .ok_enabled(problem.is_none())
        .below(move |ui, _| {
            if repeated {
                Text::new(tl!("Another layer has this name.")).shade(Shade::Muted).show(ui);
            }
            Text::new(tl!("Locking is a courtesy to the reader's user: a document's own scripts can still change the layer."))
                .shade(Shade::Muted)
                .show(ui);
            if let Some(problem) = problem {
                Text::new(problem).tone(Tone::Bad).show(ui);
            }
        });
    if let Some(problem) = problem {
        dialog = dialog.ok_reason(problem.into());
    }
    dialog
}

fn edit_from(result: &ParamResult) -> (String, LayerEdit) {
    let f = &result.fields;
    let name = f.text("name").unwrap_or_default().trim().to_owned();
    let edit = LayerEdit {
        name: Some(name.clone()),
        visible: f.bool("visible"),
        locked: f.bool("locked"),
        print: Some(state_of(f.text("print"))),
        export: Some(state_of(f.text("export"))),
    };
    (name, edit)
}

/// `edit` with every property that already is as `original` has it dropped.
fn changes(original: &LayerProperties, edit: LayerEdit) -> LayerEdit {
    LayerEdit {
        name: edit.name.filter(|n| n.as_str() != original.name.trim()),
        visible: edit.visible.filter(|v| *v != original.visible),
        locked: edit.locked.filter(|l| *l != original.locked),
        print: edit.print.filter(|p| *p != original.print),
        export: edit.export.filter(|e| *e != original.export),
    }
}

impl PdfCraftApp {
    fn other_layer_names(&self, doc: DocId, except: Option<(u32, u16)>) -> Vec<String> {
        let Some(doc) = self.session.get(doc) else { return Vec::new() };
        doc.info.layers.iter().filter(|l| Some(l.id) != except).map(|l| l.name.trim().to_owned()).collect()
    }

    /// The index of the layer the Layers panel last had the lead on, if it is still in the active document.
    pub(crate) fn lead_layer_index(&self) -> Option<usize> {
        let (_, doc) = self.active_ids()?;
        let (lead_doc, id) = self.layers_ui.lead?;
        if lead_doc != doc {
            return None;
        }
        self.session.get(doc)?.info.layers.iter().position(|l| l.id == id)
    }

    /// Opens the properties of the layer the Layers panel last had the lead on, if it is still in the active document.
    pub(crate) fn open_lead_layer_properties(&mut self, ctx: &egui::Context) {
        let found = self.lead_layer_index();
        match found {
            Some(layer) => self.open_layer_properties(ctx, layer),
            None => self.notify_tr("Select a layer in the Layers panel first."),
        }
    }

    /// Opens the Properties dialog of layer `layer` (an index into the active document's layers).
    pub(crate) fn open_layer_properties(&mut self, ctx: &egui::Context, layer: usize) {
        let Some((_, doc)) = self.active_ids() else { return };
        let Some(id) = self.session.get(doc).and_then(|d| d.info.layers.get(layer)).map(|l| l.id) else { return };
        let original = match self.session.layer_properties(doc, id) {
            Ok(properties) => properties,
            Err(e) => return self.notify_error(e),
        };
        let generation = self.session.get(doc).map_or(0, |d| d.edit_generation());
        let others = self.other_layer_names(doc, Some(id));
        let start = original.clone();
        let hosted = HostedParamDialog::new(ctx, "layer-properties", DialogFields::new(), move |fields| {
            dialog(fields, "Layer Properties", &start, &others, "OK")
        });
        let dialog_id = self.dialogs.open(hosted);
        self.layers_ui.props = Some((dialog_id, PropsOpen { doc, generation, layer: id, original }));
    }

    /// Opens the New Layer dialog for the active document.
    pub(crate) fn open_new_layer(&mut self, ctx: &egui::Context) {
        let Some((_, doc)) = self.active_ids() else { return };
        let Some(open_doc) = self.session.get(doc) else { return };
        let generation = open_doc.edit_generation();
        let others = self.other_layer_names(doc, None);
        let mut number = others.len().saturating_add(1);
        let name = loop {
            let name = crate::i18n::fmt(tl!("Layer {number}"), &[("number", &number.to_string())]);
            if !others.contains(&name) {
                break name;
            }
            number = number.saturating_add(1);
        };
        let start = LayerProperties { name, visible: true, locked: false, print: OutputState::WhenVisible, export: OutputState::WhenVisible };
        let hosted = HostedParamDialog::new(ctx, "layer-new", DialogFields::new(), move |fields| dialog(fields, "New Layer", &start, &others, "Add"));
        let dialog_id = self.dialogs.open(hosted);
        self.layers_ui.new = Some((dialog_id, NewOpen { doc, generation }));
    }

    /// One pass over the layer dialogs: applies an answer, or cancels a dialog whose document changed or stopped being active.
    pub(crate) fn layer_dialogs_pass(&mut self, ctx: &egui::Context) {
        self.layer_delete_merge_pass(ctx);
        if let Some((dialog, open)) = self.layers_ui.props.clone() {
            match self.dialogs.take_by_id::<HostedParamDialog>(dialog) {
                Some(DialogResult::Ok(result)) => {
                    self.layers_ui.props = None;
                    self.apply_layer_properties(ctx, &open, &result);
                }
                Some(_) => self.layers_ui.props = None,
                None => {
                    if !self.layer_dialog_current(open.doc, open.generation) {
                        self.dialogs.cancel_by_id(ctx, dialog);
                        self.layers_ui.props = None;
                    }
                }
            }
        }
        if let Some((dialog, open)) = self.layers_ui.new {
            match self.dialogs.take_by_id::<HostedParamDialog>(dialog) {
                Some(DialogResult::Ok(result)) => {
                    self.layers_ui.new = None;
                    self.apply_new_layer(ctx, open, &result);
                }
                Some(_) => self.layers_ui.new = None,
                None => {
                    if !self.layer_dialog_current(open.doc, open.generation) {
                        self.dialogs.cancel_by_id(ctx, dialog);
                        self.layers_ui.new = None;
                    }
                }
            }
        }
    }

    pub(super) fn layer_dialog_current(&self, doc: DocId, generation: u64) -> bool {
        let active = self.active_ids().is_some_and(|(_, active)| active == doc);
        active && self.session.get(doc).is_some_and(|d| d.edit_generation() == generation)
    }

    fn apply_layer_properties(&mut self, ctx: &egui::Context, open: &PropsOpen, result: &ParamResult) {
        if !self.layer_dialog_current(open.doc, open.generation) {
            self.notify_tr("The document changed while the dialog was open, so nothing was changed. Open Layer Properties again.");
            return;
        }
        let (name, edit) = edit_from(result);
        if name != open.original.name.trim()
            && let Some(problem) = name_problem(&name)
        {
            self.notify(problem);
            return;
        }
        let edit = changes(&open.original, edit);
        if edit != LayerEdit::default() {
            self.apply_edit(ctx, Edit::SetLayerProperties { layers: vec![open.layer], edit });
        }
    }

    fn apply_new_layer(&mut self, ctx: &egui::Context, open: NewOpen, result: &ParamResult) {
        if !self.layer_dialog_current(open.doc, open.generation) {
            self.notify_tr("The document changed while the dialog was open, so no layer was added. Choose New Layer again.");
            return;
        }
        let (name, shown) = edit_from(result);
        if let Some(problem) = name_problem(&name) {
            self.notify(problem);
            return;
        }
        // Only what departs from a plain new layer is written.
        let edit = LayerEdit {
            name: None,
            visible: shown.visible.filter(|v| !*v),
            locked: shown.locked.filter(|l| *l),
            print: shown.print.filter(|p| *p != OutputState::WhenVisible),
            export: shown.export.filter(|e| *e != OutputState::WhenVisible),
        };
        self.apply_edit(ctx, Edit::AddLayer { name, edit });
    }
}
