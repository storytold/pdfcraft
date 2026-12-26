//! Edit PDF ▸ Add content ▸ EMF drawing and Pages ▸ Insert EMF as page…: pick a `.emf` file and hand it
//! to the engine's `PlaceEmf` and `InsertEmfPage` edits, one undo step each.

use craft::host::{PickRequest, Picked};
use pdfcraft_emf_import::{EmfImportError, EmfImportNotes, MAX_INPUT_BYTES};
use pdfcraft_engine::Edit;

use crate::{PdfCraftApp, i18n};

/// What a pick is for.
#[derive(Clone, Copy)]
enum Use {
    /// Drawn on the current page.
    OnPage,
    /// A page of its own, after the selected pages.
    AsPage,
}

impl PdfCraftApp {
    /// Edit a PDF ▸ Add content ▸ EMF drawing: pick a file and draw it in the middle of the
    /// current page.
    pub fn add_emf_dialog(&mut self) {
        self.pick_emf(tl!("Choose an EMF drawing"), Use::OnPage);
    }

    /// Organize ▸ Insert EMF as page: pick a file and add a page the size of the drawing after
    /// the selected pages.
    pub fn insert_emf_page_dialog(&mut self) {
        self.pick_emf(tl!("Choose an EMF drawing"), Use::AsPage);
    }

    fn pick_emf(&mut self, title: &str, then: Use) {
        if self.active.is_none() {
            self.notify_tr("Open a document first");
            return;
        }
        let key = match then {
            Use::OnPage => "emf.add",
            Use::AsPage => "emf.insert",
        };
        let request = PickRequest::open(key).title(title).filter(tl!("EMF drawings"), &["emf"]);
        // A pick that arrives after the document changed is refused; the page is read when it
        // arrives.
        let target = self.pick_target(self.active_ids().map(|(_, id)| id));
        // The web answers `Picked::Contents`, the desktop `Picked::Paths`; each arm acts on its own.
        self.pick_file(request, target, move |app, ctx, picked| match picked {
            #[cfg(not(target_arch = "wasm32"))]
            Picked::Paths(paths) => {
                if let Some(path) = paths.first() {
                    app.emf_picked(ctx, then, read_emf(path));
                }
            }
            Picked::Contents(files) => {
                if let Some(file) = files.into_iter().next() {
                    app.emf_picked(ctx, then, Ok(file));
                }
            }
            _ => {}
        });
    }

    /// Use the picked file, or say why it could not be read.
    fn emf_picked(&mut self, ctx: &egui::Context, then: Use, file: Result<(String, Vec<u8>), String>) {
        match file {
            Ok((name, bytes)) => self.use_emf(ctx, then, name, bytes),
            Err(message) => self.notify(message),
        }
    }

    /// Draw or insert the picked file, and say what of it was left out.
    fn use_emf(&mut self, ctx: &egui::Context, then: Use, name: String, bytes: Vec<u8>) {
        if bytes.is_empty() {
            self.notify_fmt("{name} is empty, so there is no drawing to add.", &[("name", &name)]);
            return;
        }
        // Read once here for the plain-words refusal and for what the drawing leaves out; the
        // engine reads it again as part of the edit.
        let notes = match pdfcraft_emf_import::import(&bytes) {
            Ok(imported) => imported.notes().clone(),
            Err(e) => {
                self.notify(refusal(&name, &e));
                return;
            }
        };
        let Some(view) = self.active.and_then(|i| self.views.get(i)) else { return };
        let bytes = std::sync::Arc::new(bytes);
        let (page, edit) = match then {
            Use::OnPage => (view.current(), Edit::PlaceEmf { page: view.current(), rect: None, name: name.clone(), bytes }),
            Use::AsPage => {
                let after = view.target_pages().last().map_or(0, |p| p + 1);
                (after, Edit::InsertEmfPage { at: after, name: name.clone(), bytes })
            }
        };
        if !self.apply_edit(ctx, edit) {
            return;
        }
        let page = (page + 1).to_string();
        let said = match then {
            Use::OnPage => i18n::fmt(tl!("Added {name} to page {page}."), &[("name", &name), ("page", &page)]),
            Use::AsPage => i18n::fmt(tl!("Added {name} as page {page}."), &[("name", &name), ("page", &page)]),
        };
        self.notify(match left_out(&notes) {
            Some(rest) => format!("{said} {rest}"),
            None => said,
        });
    }
}

/// Why a file was refused, in plain words.
fn refusal(name: &str, error: &EmfImportError) -> String {
    let args = [("name", name)];
    match error {
        EmfImportError::TooLarge { .. } => too_large(name),
        EmfImportError::TooComplex { .. } | EmfImportError::TooManyObjects { .. } => {
            i18n::fmt(tl!("{name} is too detailed to add to a page."), &args)
        }
        EmfImportError::BadSize(..) => i18n::fmt(tl!("{name} has no size that can be drawn."), &args),
        _ => i18n::fmt(tl!("{name} is not a readable EMF drawing; it may be damaged or another kind of file."), &args),
    }
}

/// The refusal for a file past the importer's size limit.
fn too_large(name: &str) -> String {
    let limit = format!("{} MB", MAX_INPUT_BYTES >> 20);
    i18n::fmt(tl!("{name} is too large to be a drawing (over {limit})."), &[("name", name), ("limit", &limit)])
}

/// What the importer skipped or approximated, in plain words, or `None` when it carried it all.
fn left_out(notes: &EmfImportNotes) -> Option<String> {
    let count = |parts: Vec<(usize, String)>| {
        parts.into_iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{what} ({n})")).collect::<Vec<_>>().join(", ")
    };
    let skipped = count(vec![
        (notes.skipped_records as usize, tl!("parts the app does not understand").to_string()),
        (usize::from(notes.truncated), tl!("the end of a very large drawing").to_string()),
        (usize::from(notes.cut_short), tl!("the end of the file, which is cut short").to_string()),
        (notes.dropped_images as usize, tl!("pictures that could not be read").to_string()),
        (notes.ignored_clips as usize, tl!("clipping areas").to_string()),
        (notes.dropped_items, tl!("shapes outside the drawing or over the limit").to_string()),
        (notes.text_skipped, tl!("text").to_string()),
    ]);
    let approximated = count(vec![
        (notes.unplayed_raster_ops as usize, tl!("picture blending, left out or drawn as a plain copy").to_string()),
        (notes.fonts_substituted, tl!("text in a similar font").to_string()),
        (notes.characters_replaced, tl!("characters shown as ?").to_string()),
    ]);
    let mut parts = Vec::new();
    if !skipped.is_empty() {
        parts.push(i18n::fmt(tl!("Not drawn: {list}."), &[("list", &skipped)]));
    }
    if !approximated.is_empty() {
        parts.push(i18n::fmt(tl!("Drawn only approximately: {list}."), &[("list", &approximated)]));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Read a picked drawing, or say why it can't be.
#[cfg(not(target_arch = "wasm32"))]
fn read_emf(path: &std::path::Path) -> Result<(String, Vec<u8>), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "drawing.emf".into());
    let limit = MAX_INPUT_BYTES as u64;
    if std::fs::metadata(path).is_ok_and(|m| m.len() > limit) {
        return Err(too_large(&name));
    }
    // Read one byte past the cap so a file that grew since the check is still refused.
    let read = std::fs::File::open(path).and_then(|f| {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(f, limit + 1), &mut bytes).map(|_| bytes)
    });
    match read {
        Ok(bytes) if bytes.len() as u64 > limit => Err(too_large(&name)),
        Ok(bytes) => Ok((name, bytes)),
        Err(e) => Err(i18n::fmt(tl!("Couldn't read {name}: {e}"), &[("name", &name), ("e", &e.to_string())])),
    }
}
