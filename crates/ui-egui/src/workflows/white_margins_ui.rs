//! Set Page Boxes ▸ Remove white margins: the background run with its progress card. The pages are measured on the
//! host's job queue ([`pdfcraft_engine::WhiteMarginsJob`]) and the result is applied as one undoable step, unless the
//! document changed or closed meanwhile.

use std::sync::Arc;

use pdfcraft_engine::{DocId, EditError, PageBox, WhiteMarginCrops};

use super::job_count::JobCount;
use crate::PdfCraftApp;
use crate::notices::{self, ProgressKey, ProgressNotice};

/// A running measurement: its document, the document state it measured, and the count the job and the card share.
pub struct WhiteMarginsRun {
    pub doc: DocId,
    /// The document's edit generation when measuring started: a change since makes the measures stale.
    pub generation: u64,
    /// The file that was measured: the same file under a newer generation is still what the measures describe.
    pub display: Arc<Vec<u8>>,
    pub progress: Arc<JobCount>,
    /// The box being set and the pages measured, to tell afterwards which other boxes a new media box leaves outside.
    pub which: PageBox,
    pub pages: Vec<usize>,
}

impl PdfCraftApp {
    /// Crops `pages` of the active document to their content, measured in the background.
    pub fn start_white_margins(&mut self, pages: Vec<usize>, which: PageBox) {
        let Some((_, id)) = self.active_ids() else { return };
        if self.white_margins_run.is_some() {
            self.notify_tr("Remove white margins is already running");
            return;
        }
        let job = match self.session.white_margins_job(id, &pages, which) {
            Ok(job) => job,
            Err(e) => return self.notify_error(e),
        };
        if job.pages.is_empty() {
            self.notify_tr("There are no pages in that range");
            return;
        }
        let Some((generation, display)) = self.session.get(id).map(|d| (d.edit_generation(), d.display.clone())) else { return };
        let (which, pages) = (job.which, job.pages.clone());
        let progress = Arc::new(JobCount::default());
        progress.set(0, job.pages.len());
        let (count, wake) = (progress.clone(), self.wake.clone());
        self.white_margins.submit(id, Default::default(), move |_| {
            let measured = pdfcraft_engine::guard(|| {
                job.run(|done, total| {
                    count.set(done, total);
                    wake.wake();
                    !count.cancelled()
                })
            });
            match measured {
                Ok(Some(crops)) if !count.cancelled() => Ok(crops),
                Ok(_) => Err(EditError::Cancelled),
                Err(message) => Err(EditError::Invalid(message)),
            }
        });
        self.white_margins_run = Some(WhiteMarginsRun { doc: id, generation, display, progress, which, pages });
        self.post_white_margins_progress();
    }

    /// Stops the measuring (nothing is cropped).
    pub fn cancel_white_margins(&mut self) {
        let Some(run) = &self.white_margins_run else { return };
        run.progress.cancel();
        self.post_white_margins_progress();
    }

    fn post_white_margins_progress(&mut self) {
        let Some(run) = &self.white_margins_run else { return };
        let (done, total) = run.progress.read();
        let cancelling = run.progress.cancelled();
        let label = if cancelling {
            tl!("Cancelling…").to_string()
        } else {
            crate::i18n::fmt(
                tl!("Removing white margins… page {d} of {t}"),
                &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string())],
            )
        };
        let fraction = if total == 0 { 1.0 } else { done.min(total) as f32 / total as f32 };
        notices::set_progress(self, ProgressKey::WhiteMargins, ProgressNotice { label, fraction, cancellable: !cancelling });
    }

    /// Shows progress; applies the crops once the job is done. A job whose document was closed is told to stop.
    pub(crate) fn poll_white_margins(&mut self, ctx: &egui::Context) {
        let Some(run) = self.white_margins_run.as_ref() else { return };
        let (doc, progress) = (run.doc, run.progress.clone());
        if self.session.get(doc).is_none() && !progress.cancelled() {
            progress.cancel();
            notices::end_progress(self, ProgressKey::WhiteMargins);
        }
        let Some(finished) = self.white_margins.try_recv() else {
            if progress.take_change().is_some() && !progress.cancelled() {
                self.post_white_margins_progress();
            }
            return;
        };
        notices::end_progress(self, ProgressKey::WhiteMargins);
        let Some(run) = self.white_margins_run.take() else { return };
        self.land_white_margins(ctx, &run, finished.result);
    }

    /// Applies the measured crops to the run's document as one step, if it is still the document that was measured.
    fn land_white_margins(&mut self, ctx: &egui::Context, run: &WhiteMarginsRun, result: Result<WhiteMarginCrops, EditError>) {
        let crops = match result {
            Ok(crops) if !run.progress.cancelled() => crops,
            Err(EditError::Invalid(message)) => return self.notify_error(message),
            _ => return,
        };
        let Some(current) = self.session.get(run.doc).map(|d| d.edit_generation() == run.generation || Arc::ptr_eq(&d.display, &run.display)) else {
            return;
        };
        if !current {
            self.notify_tr("The document changed while its margins were measured; nothing was cropped");
            return;
        }
        if let Err(e) = self.session.apply(run.doc, crops.edit(run.which)) {
            return self.notify_error(e);
        }
        if let Some(info) = self.session.get(run.doc).map(|d| d.info.clone())
            && let Some(view) = self.views.iter_mut().find(|v| v.id == run.doc)
        {
            view.document_changed(ctx, &info);
        }
        // One notice, so neither fact replaces the other.
        let outside = (run.which == PageBox::Media).then(|| self.boxes_outside_notice(run.doc, &run.pages)).flatten();
        let text = [unmeasured_text(crops.unmeasured.len()), outside].into_iter().flatten().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            self.notify(text);
        }
    }
}

/// The notice for `count` pages that were too large or too detailed to measure. `None` when none.
fn unmeasured_text(count: usize) -> Option<String> {
    if count == 0 {
        return None;
    }
    let lang = crate::i18n::current();
    Some(crate::i18n::trn(
        lang,
        count as u64,
        "{n} page was too large or too detailed to measure and kept its box.",
        "{n} pages were too large or too detailed to measure and kept their boxes.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1156 (review): a measurement whose document is gone is told to stop and its crops are never applied.
    #[test]
    fn a_run_whose_document_closed_is_told_to_stop() {
        let mut app = PdfCraftApp::for_unit_tests();
        let progress = Arc::new(JobCount::default());
        app.white_margins_run = Some(WhiteMarginsRun {
            doc: DocId(1),
            generation: 0,
            display: Arc::new(Vec::new()),
            progress: progress.clone(),
            which: PageBox::Crop,
            pages: Vec::new(),
        });
        app.poll_white_margins(&egui::Context::default());
        assert!(progress.cancelled(), "the job is asked to stop once its document is not open");
    }
}
