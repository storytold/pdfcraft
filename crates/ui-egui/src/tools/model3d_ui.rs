// Portions adapted from pdfcer-gui (https://github.com/KenM76/pdfcer-gui).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! Edit ▸ Add 3D model: pick a U3D or PRC file, drag the box it fills on the page, then name it and choose its poster
//! and when it starts in one window. The model is added by one [`Edit::AddModel3d`], so one Undo takes it back.

use std::path::Path;
use std::sync::Arc;

use craft::host::{PickRequest, Picked};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Show as _, clicked};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::{Activation3d, DocId, Edit, MAX_3D_MODEL_BYTES, MarkFile, Model3dFormat};

use crate::{PdfCraftApp, QuickTool};

const DIALOG: &str = "model3d.add";
const CHOOSE_POSTER: &str = "model3d.choose-poster";
const IMAGE_TYPES: [&str; 10] = ["png", "jpg", "jpeg", "tif", "tiff", "gif", "bmp", "jp2", "j2k", "jpx"];

/// A model file read and checked, waiting for its box to be drawn.
struct Drawing {
    doc: DocId,
    generation: u64,
    file: String,
    model: Arc<Vec<u8>>,
}

/// The open window: what the box and the model are, and the poster file chosen in it.
struct Window {
    id: DialogId,
    doc: DocId,
    generation: u64,
    page: usize,
    rect: [f64; 4],
    model: Arc<Vec<u8>>,
    file_stem: String,
    poster: Option<(String, Arc<Vec<u8>>)>,
}

/// Where the Add 3D model command is: drawing the box, or in its window.
#[derive(Default)]
pub(crate) struct Model3dFlow {
    drawing: Option<Drawing>,
    window: Option<Window>,
}

impl PdfCraftApp {
    /// Edit ▸ Add 3D model: ask for the file, then for the box.
    pub(crate) fn add_model3d_dialog(&mut self) {
        let Some((_, doc)) = self.active_ids() else { return };
        if let Some(why) = self.session.get(doc).and_then(model3d_refusal) {
            self.notify(why);
            return;
        }
        let request = PickRequest::open("model3d").title(tl!("Add a 3D model").to_string()).filter(tl!("3D models"), &["u3d", "prc"]);
        let target = self.pick_target(Some(doc));
        self.pick_file(request, target, move |app: &mut PdfCraftApp, _: &egui::Context, picked| app.model3d_picked(doc, picked));
    }

    /// The file the picker answered with: refused at once when it is no model; otherwise the box tool starts.
    fn model3d_picked(&mut self, doc: DocId, picked: Picked) {
        let (file, bytes) = match self.read_picked(picked) {
            Ok(files) => match files.into_iter().next() {
                Some(file) => file,
                None => return,
            },
            Err((name, e)) => return self.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &e)]),
        };
        if let Some(why) = model_file_refusal(&file, &bytes) {
            self.notify(why);
            return;
        }
        let generation = self.session.get(doc).map_or(0, |d| d.edit_generation());
        self.model3d.drawing = Some(Drawing { doc, generation, file, model: Arc::new(bytes) });
        self.quick_tool = QuickTool::Model3d;
        self.notify_tr("Drag to draw the box where the 3D model should appear.");
    }

    /// A box was drawn on `page` (user space): opens the window, unless the document changed meanwhile.
    pub(crate) fn model3d_drawn(&mut self, ctx: &egui::Context, page: usize, rect: [f64; 4]) {
        let Some(drawing) = self.model3d.drawing.take() else { return };
        let current = self.session.get(drawing.doc).is_some_and(|d| d.edit_generation() == drawing.generation);
        if !current || self.active_ids().map(|(_, id)| id) != Some(drawing.doc) {
            self.notify_tr("The document changed while the box was drawn, so no 3D model was added. Choose Add 3D model again.");
            return;
        }
        let stem = Path::new(&drawing.file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let rows = window_rows(&stem);
        let dialog = HostedParamDialog::new(ctx, DIALOG, DialogFields::new(), move |fields| {
            ParamDialog::new(DIALOG, tl!("Add 3D model"), rows.clone()).values(Bind::bound(fields))
        })
        .held_ok();
        let id = crate::dialogs::host::open(self, dialog);
        let window = Window { id, doc: drawing.doc, generation: drawing.generation, page, rect, model: drawing.model, file_stem: stem, poster: None };
        self.model3d.window = Some(window);
    }

    /// One pass over the window: closes the state when it is gone or its document moved on, runs Choose…, and
    /// answers OK by adding the model, keeping the window open with the reason when it cannot be added.
    pub(crate) fn model3d_pass(&mut self, ctx: &egui::Context) {
        let Some(window) = self.model3d.window.as_ref() else { return };
        let (id, doc, generation) = (window.id, window.doc, window.generation);
        if self.dialogs.take_by_id::<HostedParamDialog>(id).is_some() {
            self.model3d.window = None;
            return;
        }
        let current = self.session.get(doc).is_some_and(|d| d.edit_generation() == generation);
        if !current || self.active_ids().map(|(_, active)| active) != Some(doc) {
            self.dialogs.cancel_by_id(ctx, id);
            self.model3d.window = None;
            return;
        }
        let Some(dialog) = self.dialogs.get_mut_by_id::<HostedParamDialog>(id) else { return };
        let (action, ok) = (dialog.take_action(), dialog.take_ok());
        if action.as_deref() == Some(CHOOSE_POSTER) {
            self.choose_model3d_poster(doc);
        }
        let Some(result) = ok else { return };
        let answer = self.add_model3d(ctx, &result.fields);
        if let Some(dialog) = self.dialogs.get_mut_by_id::<HostedParamDialog>(id) {
            dialog.answer_ok(answer.map_err(Label::from));
        }
    }

    fn choose_model3d_poster(&mut self, doc: DocId) {
        let request = PickRequest::open("model3d.poster")
            .title(tl!("Choose the poster").to_string())
            .filter(tl!("Images and PDF files"), &[&IMAGE_TYPES[..], &["pdf"]].concat());
        let target = self.pick_target(Some(doc));
        self.pick_file(request, target, move |app: &mut PdfCraftApp, _: &egui::Context, picked| match app.read_picked(picked) {
            Ok(files) => {
                if let Some((name, bytes)) = files.into_iter().next() {
                    app.model3d_poster_chosen(name, bytes);
                }
            }
            Err((name, e)) => app.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &e)]),
        });
    }

    fn model3d_poster_chosen(&mut self, name: String, bytes: Vec<u8>) {
        let Some(window) = self.model3d.window.as_mut() else { return };
        let id = window.id;
        window.poster = Some((name.clone(), Arc::new(bytes)));
        if let Some(dialog) = self.dialogs.get_mut_by_id::<HostedParamDialog>(id) {
            dialog.set_field("poster_file", FieldValue::Text(name));
        }
    }

    /// Adds the model as one edit, or says why it was not added.
    fn add_model3d(&mut self, ctx: &egui::Context, fields: &DialogFields) -> Result<(), String> {
        let window = self.model3d.window.as_ref().ok_or_else(|| tl!("The window is no longer open").to_string())?;
        let poster = poster_of(window, fields)?;
        let name = fields.text("name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&window.file_stem).to_string();
        let activation =
            Activation3d::ALL.iter().find(|(_, word)| Some(*word) == fields.text("start")).map_or_else(Activation3d::default, |(a, _)| *a);
        let edit = Edit::AddModel3d { page: window.page, rect: window.rect, model: Arc::clone(&window.model), poster, activation, name };
        let doc = window.doc;
        self.try_apply_edit(ctx, edit).map_err(|e| e.to_string())?;
        let generation = self.session.get(doc).map_or(0, |d| d.edit_generation());
        if let Some(window) = self.model3d.window.as_mut() {
            window.generation = generation;
        }
        Ok(())
    }
}

/// Why a document takes no 3D model, if it does not.
fn model3d_refusal(doc: &pdfcraft_engine::Document) -> Option<String> {
    if let Some(why) = &doc.read_only_reason {
        return Some(crate::i18n::fmt(tl!("This document is read-only ({why}), so no 3D model can be added."), &[("why", why)]));
    }
    (!doc.allows_annotation()).then(|| tl!("This document's permissions do not allow adding a 3D model.").to_string())
}

/// Why `bytes` of `file` are no 3D model the engine takes, if they are not.
fn model_file_refusal(file: &str, bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_3D_MODEL_BYTES {
        let max = (MAX_3D_MODEL_BYTES >> 20).to_string();
        return Some(crate::i18n::fmt(tl!("{name} is larger than {max} MB, the most a 3D model can be."), &[("name", file), ("max", &max)]));
    }
    Model3dFormat::detect(bytes).err().map(|_| crate::i18n::fmt(tl!("{name} is not a U3D or PRC 3D model file."), &[("name", file)]))
}

/// The poster the window's choice names: none for a labelled frame, else the chosen file read as an image or a page.
fn poster_of(window: &Window, fields: &DialogFields) -> Result<Option<MarkFile>, String> {
    let kind = fields.text("poster").unwrap_or("frame");
    if kind == "frame" {
        return Ok(None);
    }
    let Some((name, bytes)) = window.poster.clone() else {
        return Err(tl!("Choose the poster file with Choose…, or pick a labelled frame.").to_string());
    };
    let pages = pdfcraft_engine::source_page_count(&bytes, None);
    let fill = |template: &str| crate::i18n::fmt(template, &[("name", &name)]);
    if kind == "image" {
        if pages.is_some() {
            return Err(fill(tl!("{name} is a PDF. Choose Page of a PDF to use it as the poster.")));
        }
        if pdfcraft_engine::image_dimensions(&bytes).is_none() {
            return Err(fill(tl!("{name} is not an image that can be read.")));
        }
        return Ok(Some(MarkFile { name, bytes, page: 0 }));
    }
    let Some(count) = pages else { return Err(fill(tl!("{name} is not a PDF that can be opened."))) };
    pdfcraft_engine::mark_source_check(&bytes).map_err(|e| e.to_string())?;
    let wanted = fields.int("poster_page").unwrap_or(1);
    match usize::try_from(wanted).ok().filter(|p| (1..=count).contains(p)) {
        Some(page) => Ok(Some(MarkFile { name, bytes, page: page - 1 })),
        None => Err(crate::i18n::fmt(
            tl!("{name} has {count} pages, so page {page} does not exist."),
            &[("name", &name), ("count", &count.to_string()), ("page", &wanted.to_string())],
        )),
    }
}

fn window_rows(stem: &str) -> Vec<Param> {
    let option = |id: &str, label: Label| (id.to_string(), label);
    vec![
        Param::new("name", tl!("Name"), ParamKind::text(stem)),
        Param::new(
            "poster",
            tl!("Poster"),
            ParamKind::radio(
                vec![
                    option("frame", tl!("Labelled frame").into()),
                    option("image", tl!("Image file").into()),
                    option("page", tl!("Page of a PDF").into()),
                ],
                Some("frame".into()),
            ),
        ),
        poster_file_row().enabled_when_in("poster", ["image", "page"]),
        Param::new("poster_page", tl!("Poster page"), ParamKind::int(Some(1), None, 1)).enabled_when("poster", "page"),
        Param::new(
            "start",
            tl!("Starts"),
            ParamKind::radio(
                vec![
                    option("click", tl!("When it is clicked").into()),
                    option("page_open", tl!("When the page is opened").into()),
                    option("page_visible", tl!("When the page is visible").into()),
                ],
                Some("click".into()),
            ),
        ),
    ]
}

/// The row that names the poster file and asks the host to choose it.
fn poster_file_row() -> Param {
    Param::custom("poster_file", tl!("Poster file"), |ui, fields, cx| {
        let chosen = fields.text("poster_file").unwrap_or_default().to_string();
        ui.horizontal(|ui| {
            let shown = if chosen.is_empty() { tl!("None chosen").to_string() } else { chosen };
            let _ = Text::new(Label::from(shown)).show(ui);
            if clicked(&Button::new(Label::from(tl!("Choose…"))).show(ui)) {
                cx.request_action(CHOOSE_POSTER);
            }
        })
        .response
    })
}
