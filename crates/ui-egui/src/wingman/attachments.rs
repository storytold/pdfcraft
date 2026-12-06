use super::*;
use craft_wingman::attachments::{Slot, read_selected};
use pdfcraft_engine::DocId;
use std::{
    path::Path,
    sync::{Arc, mpsc},
};
type Loaded = Result<(DocId, Attached), String>;
struct Attached {
    name: String,
    bytes: Arc<Vec<u8>>,
    pages: Option<usize>,
}
#[derive(Default)]
pub(crate) struct Attachments {
    file: Slot<DocId, Attached>,
    reading: Option<mpsc::Receiver<Loaded>>,
}
impl Attachments {
    pub(super) fn version(&self) -> u64 {
        self.file.revision()
    }
    pub(super) fn info(&self, id: DocId) -> Value {
        self.file
            .get(id)
            .map(|a| json!({"name":a.name,"bytes":a.bytes.len(),"pages":a.pages,"type":if a.pages.is_some(){"pdf"}else{"image"}}))
            .unwrap_or(Value::Null)
    }
    pub(super) fn source(&self, id: DocId, pdf: bool) -> Result<(&str, Arc<Vec<u8>>, Option<usize>), String> {
        let a = self.file.get(id).filter(|a| a.pages.is_some() == pdf).ok_or("Attach the matching file to this PDF first.")?;
        Ok((&a.name, a.bytes.clone(), a.pages))
    }
    fn read(path: &Path, id: DocId) -> Loaded {
        const LIMIT: u64 = 64 * 1024 * 1024;
        let bytes = Arc::new(read_selected(path, LIMIT, "Choose a regular PDF or image up to 64 MiB.", "Attachment exceeds 64 MiB.")?);
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let pages = match pdfcraft_engine::source_kind(&name, &bytes) {
            Some(pdfcraft_engine::SourceKind::Pdf) => Some(
                pdfcraft_engine::source_page_count(&bytes, None).filter(|n| *n > 0).ok_or("Cannot open this PDF; unlock it first if encrypted.")?,
            ),
            Some(pdfcraft_engine::SourceKind::Image) => None,
            _ => return Err("Choose a PDF or a supported image file.".into()),
        };
        Ok((id, Attached { name, bytes, pages }))
    }
}
impl PdfCraftApp {
    pub(super) fn wingman_attachment_bar(&mut self, ui: &mut egui::Ui) {
        let Some((_, id)) = self.active_ids() else { return };
        self.wingman_files.file.follow(id);
        if let Some(rx) = &self.wingman_files.reading {
            let result = match rx.try_recv() {
                Ok(v) => Some(v),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(_) => Some(Err("Attachment reader stopped.".into())),
            };
            if let Some(result) = result {
                self.wingman_files.reading = None;
                match result {
                    Ok((owner, attachment)) if owner == id => self.wingman_files.file.replace(id, attachment),
                    Ok(_) => {}
                    Err(e) => self.notify(e),
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(self.wingman_files.reading.is_none(), egui::Button::new(tl!("Attach PDF or image…"))).clicked() {
                let mut extensions = vec!["pdf"];
                extensions.extend(pdfcraft_engine::IMAGE_EXTENSIONS);
                let request = craft::host::PickRequest::open("wingman.attachment").filter(tl!("PDF or image"), &extensions);
                self.pick_first(request, self.pick_target(Some(id)), move |app, ctx, path| {
                    let (tx, rx) = mpsc::channel();
                    let ctx = ctx.clone();
                    let viewport = ctx.viewport_id();
                    match std::thread::Builder::new().name("wingman-attachment".into()).spawn(move || {
                        let _ = tx.send(Attachments::read(&path, id));
                        ctx.request_repaint_of(viewport);
                    }) {
                        Ok(_) => app.wingman_files.reading = Some(rx),
                        Err(e) => app.notify(e.to_string()),
                    }
                });
            }
            if let Some(a) = self.wingman_files.file.get(id) {
                ui.label(&a.name);
                if ui.button(tl!("Remove attachment")).clicked() {
                    self.wingman_files.reading = None;
                    self.wingman_files.file.remove();
                }
            }
            if self.wingman_files.reading.is_some() {
                ui.spinner();
            }
        });
    }
}
