//! Scan & OCR ▸ Straighten page / Straighten all pages: what was straightened, and what needs looking at by
//! hand. [`PdfCraftApp::deskew_pass`] puts one measured page back per pass and writes the text shown here.

use std::sync::{Arc, Mutex};

use craft::ui::contract::{Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::layout_components::Stack;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;

use crate::PdfCraftApp;

/// The straighten report on the dialog host. It cannot see the app, so the text it shows is the app's, shared
/// through `text` and updated by the pass as the run advances.
pub(crate) struct DeskewReport {
    id: DialogId,
    text: Arc<Mutex<String>>,
}

impl DeskewReport {
    pub(crate) fn new(text: Arc<Mutex<String>>) -> Self {
        Self { id: dialog_id("deskew-report"), text }
    }
}

impl StackDialog for DeskewReport {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn key(&self) -> Option<&str> {
        Some("deskew-report")
    }

    fn show(&mut self, ui: &mut Ui, _stack: &DialogStack) -> Option<DialogResult<()>> {
        let text = self.text.lock().map(|t| t.clone()).unwrap_or_default();
        let shown = Dialog::new(tl!("Straighten pages")).buttons([FooterButton::new(tl!("Done"), DialogRole::Accept)]).show(ui, |ui, _| {
            Stack::new().show(ui, |ui, _| {
                Text::new(text.clone()).show(ui);
            });
        });
        shown.output.result(|| ())
    }
}

impl PdfCraftApp {
    /// Opens the straighten report with `text` as it stands. The pass keeps it up to date while the run goes.
    pub(crate) fn open_deskew_report(&mut self, text: String) {
        *self.deskew_text.lock().unwrap_or_else(|e| e.into_inner()) = text;
        let text = self.deskew_text.clone();
        crate::dialogs::host::open(self, DeskewReport::new(text));
    }

    /// One step of the straighten run: the batch puts one measured page back, the single-page report does
    /// nothing. The dialog redraws as the text changes, and the run ends when every page has had its turn.
    pub(crate) fn deskew_pass(&mut self, ctx: &egui::Context) {
        if self.deskew_job.is_some() && !self.dialogs.is_open::<DeskewReport>() {
            // The report was dismissed: stop putting pages back rather than edit behind the
            // person's back. Pages already put back stay as the run's one undo step.
            if let Some(mut job) = self.deskew_job.take() {
                job.cancel(&mut self.session);
            }
            return;
        }
        let Some(mut job) = self.deskew_job.take() else { return };
        let changed = job.step(&mut self.session);
        let doc = job.doc();
        *self.deskew_text.lock().unwrap_or_else(|e| e.into_inner()) = job.text();
        if job.done() {
            // Dropped: the run is over. Its undo group was closed after the last page.
            job.cancel(&mut self.session);
        } else {
            self.deskew_job = Some(job);
            ctx.request_repaint();
        }
        if changed.is_some() {
            // The page shows its new pixels, tiles and thumbnails now rather than at the next
            // click: the caches are keyed by the document, not by the page that changed.
            for view in self.views.iter_mut().filter(|v| v.id == doc) {
                view.invalidate_content();
            }
        }
    }
}
