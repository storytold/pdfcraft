// Portions adapted from pdfcer-gui (https://github.com/KenM76/pdfcer-gui).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
// Source: commit d0b64896c904, crates/pdfcer-gui-attachments/src/dialogs/insert_model.rs and src/model_insert.rs.

//! Add 3D model (Tools ▸ Edit a PDF ▸ Add content): pick a U3D or PRC file, drag the box it fills on the page, then name it and choose its poster
//! and when it starts in one window. The model is added by one [`Edit::AddModel3d`], so one Undo takes it back.

use std::path::Path;
use std::sync::Arc;

use craft::host::{PickRequest, Picked};
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Show as _, ShowContainer as _, clicked};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::{Activation3d, DocId, Edit, MAX_3D_MODEL_BYTES, MarkFile, Model3dFormat};

use crate::{PdfCraftApp, QuickTool};

const DIALOG: &str = "model3d.add";
const CHOOSE_POSTER: &str = "model3d.choose-poster";
/// The smallest side of a box, in points: the engine refuses a smaller one.
const LEAST_SIDE: f64 = 1.0;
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
    /// Add 3D model: ask for the file, then for the box.
    pub(crate) fn add_model3d_dialog(&mut self) {
        let Some((_, doc)) = self.active_ids() else { return };
        let request = PickRequest::open("model3d").title(tl!("Add a 3D model").to_string()).filter(tl!("3D models"), &["u3d", "prc"]);
        let target = self.pick_target(Some(doc));
        self.pick_file(request, target, move |app: &mut PdfCraftApp, _: &egui::Context, picked| app.model3d_picked(doc, picked));
    }

    /// The file the picker answered with: refused at once when it is no model; otherwise the box tool starts.
    fn model3d_picked(&mut self, doc: DocId, picked: Picked) {
        if let Picked::Paths(paths) = &picked
            && let Some(why) = paths.first().and_then(|path| model_path_refusal(path))
        {
            self.notify(why);
            return;
        }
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
        let generation = self.session.get(doc).map_or(0, |d| d.content_generation());
        self.model3d.drawing = Some(Drawing { doc, generation, file, model: Arc::new(bytes) });
        self.quick_tool = QuickTool::Model3d;
        self.notify_tr("Drag to draw the box where the 3D model should appear.");
    }

    /// A box was drawn on `page` of `drawn_on` (user space): opens the window, unless that is another document than the
    /// model was picked for (the old file's half of a side-by-side comparison) or the document changed meanwhile. A box
    /// too small for the model leaves the box tool on, for another one.
    pub(crate) fn model3d_drawn(&mut self, ctx: &egui::Context, drawn_on: DocId, page: usize, rect: [f64; 4]) {
        let Some(drawing) = self.model3d.drawing.take() else {
            self.notify_tr("Choose Add 3D model first, then draw its box.");
            return;
        };
        if drawn_on != drawing.doc {
            self.notify_tr("The box was drawn on another document, so no 3D model was added. Choose Add 3D model again.");
            return;
        }
        let current = self.session.get(drawing.doc).is_some_and(|d| d.content_generation() == drawing.generation);
        if !current || self.active_ids().map(|(_, id)| id) != Some(drawing.doc) {
            self.notify_tr("The document changed while the box was drawn, so no 3D model was added. Choose Add 3D model again.");
            return;
        }
        if rect[2] - rect[0] < LEAST_SIDE || rect[3] - rect[1] < LEAST_SIDE {
            self.model3d.drawing = Some(drawing);
            self.quick_tool = QuickTool::Model3d;
            self.notify_tr("That box is too small for a 3D model. Draw a larger one.");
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
        self.model3d_drop_abandoned();
        let Some(window) = self.model3d.window.as_ref() else { return };
        let (id, doc, generation) = (window.id, window.doc, window.generation);
        if self.dialogs.take_by_id::<HostedParamDialog>(id).is_some() {
            self.model3d.window = None;
            return;
        }
        let current = self.session.get(doc).is_some_and(|d| d.content_generation() == generation);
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

    /// Lets go of a picked model whose box will not be drawn: another tool was taken (Escape takes Select), or
    /// another document is active, where the box tool ends too and the user is told.
    fn model3d_drop_abandoned(&mut self) {
        let Some(doc) = self.model3d.drawing.as_ref().map(|d| d.doc) else { return };
        let here = self.active_ids().is_some_and(|(_, active)| active == doc);
        let drawing = self.quick_tool == QuickTool::Model3d;
        if here && drawing {
            return;
        }
        self.model3d.drawing = None;
        if drawing {
            self.quick_tool = QuickTool::Select;
            self.notify_tr("Another document is open now, so no 3D model was added. Choose Add 3D model again.");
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
        let generation = self.session.get(doc).map_or(0, |d| d.content_generation());
        if let Some(window) = self.model3d.window.as_mut() {
            window.generation = generation;
        }
        Ok(())
    }
}

/// Why the file at `path` is no 3D model the engine takes, from its size and first bytes, so a large file that is not
/// one is never loaded. None also when it cannot be read: reading it whole then says why.
fn model_path_refusal(path: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let size = usize::try_from(file.metadata().ok()?.len()).unwrap_or(usize::MAX);
    let mut start = Vec::new();
    (&mut file).take(4).read_to_end(&mut start).ok()?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    refusal(&name, size, &start)
}

/// Why `bytes` of `file` are no 3D model the engine takes, if they are not.
fn model_file_refusal(file: &str, bytes: &[u8]) -> Option<String> {
    refusal(file, bytes.len(), bytes)
}

/// Why `file` of `size` bytes, starting with `start`, is no 3D model the engine takes, if it is not.
fn refusal(file: &str, size: usize, start: &[u8]) -> Option<String> {
    if size > MAX_3D_MODEL_BYTES {
        let max = (MAX_3D_MODEL_BYTES >> 20).to_string();
        return Some(crate::i18n::fmt(tl!("{name} is larger than {max} MB, the most a 3D model can be."), &[("name", file), ("max", &max)]));
    }
    Model3dFormat::detect(start).err().map(|_| crate::i18n::fmt(tl!("{name} is not a U3D or PRC 3D model file."), &[("name", file)]))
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
        // In a row of its own the button keeps its visible words as its name, instead of taking the caption's.
        let row = Row::new().show(ui, |ui, _| {
            let shown = if chosen.is_empty() { tl!("None chosen").to_string() } else { chosen.clone() };
            let _ = Text::new(Label::from(shown)).show(ui);
            clicked(&Button::new(Label::from(tl!("Choose…"))).show(ui))
        });
        if row.inner == Some(true) {
            cx.request_action(CHOOSE_POSTER);
        }
        row.output
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_refused_by_its_size_and_first_bytes_before_it_is_loaded() {
        let dir = std::env::temp_dir().join(format!("pdfcraft-model3d-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, start: &[u8], size: u64| {
            let path = dir.join(name);
            std::fs::write(&path, start).unwrap();
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(size).unwrap();
            model_path_refusal(&path)
        };
        let max = MAX_3D_MODEL_BYTES as u64;
        assert_eq!(file("part.prc", b"PRC", 4096), None);
        assert!(file("huge.prc", b"PRC", max + 1).is_some_and(|w| w.contains("huge.prc is larger than")));
        assert!(file("film.u3d", b"RIFF", 4096).is_some_and(|w| w.contains("film.u3d is not a U3D or PRC")));
        assert_eq!(model_path_refusal(&dir.join("gone.prc")), None, "reading it says why");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_box_drawn_with_no_model_picked_says_to_choose_the_command() {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::for_unit_tests();
        app.open_bytes(&ctx, "form.pdf", None, include_bytes!("../../tests/data/form.pdf").to_vec()).unwrap();
        let doc = app.views[0].id;
        app.model3d_drawn(&ctx, doc, 0, [10.0, 10.0, 90.0, 90.0]);
        assert!(app.model3d.window.is_none());
        let said = craft::ui::notices::PostedNotice::new("Choose Add 3D model first, then draw its box.");
        assert!(app.posted_notices.contains(&said), "{:?}", app.posted_notices);
    }
}
