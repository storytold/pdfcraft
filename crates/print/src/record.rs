//! The recording printer: a print target that keeps what PdfCraft submitted (the print-ready PDF
//! and the job settings) instead of sending it to a printer, for tests and bug reports.
//!
//! It is craft-print's recording target ([`Recorder`]), reached through the shared spool
//! (`Spool::with_backend`), so it is the same on every platform: it sits above the per-platform
//! spoolers and nothing reaches a driver or a printer. A recording shows what the application
//! submitted ([`SUBMITTED_ONLY`]); it is not evidence of what a driver or a printer did.

use std::sync::Arc;

pub use craft_print_record::record::{
    Back, Fit, LAYOUT_OPTIONS, MAX_OPTIONS, Page, Pages, Recorder, Recording, Route, SUBMITTED_ONLY, Settings, Sheet, SheetPlan, Sides,
};

use crate::PrintError;
use crate::spool::{Duplex, Job, Scaling};

/// Records `pdf` with `job` on `recorder`, and returns the recording.
///
/// The PDF is the copy the system spooler would get from [`crate::spool::submit`]: on Windows its
/// embedded fonts renamed, elsewhere as it is. The job is the one the application built, before
/// any adjustment a particular queue makes (a CUPS PPD's paper keywords, a Windows driver's
/// two-sided default): the recording printer is no queue, so nothing asks one.
///
/// Fails, with nothing recorded, when the recorder is full (256 jobs or 512 MiB of PDFs) or the
/// PDF's bytes can't be kept.
pub fn record(pdf: &[u8], job: &Job, recorder: &Recorder) -> Result<Recording, PrintError> {
    let pdf = crate::spool::spooled_pdf(pdf, crate::font_names::RENAME_FOR_SPOOLER);
    let shared = shared_job(job);
    let spool = craft_print_record::spool::Spool::with_backend(Arc::new(craft_host_record::InlineJobs), Arc::new(recorder.clone()));
    // Everything that can fail is done before the job is handed over, so a failure records nothing.
    let mut recording = Recording::of(&pdf, &shared).ok_or_else(|| PrintError::Spool("the job could not be recorded: out of memory".into()))?;
    let mut kept = Vec::new();
    kept.try_reserve_exact(pdf.len()).map_err(|_| PrintError::Spool("the job could not be recorded: out of memory".into()))?;
    kept.extend_from_slice(&pdf);
    spool
        .submit_with_receipt(kept, shared.clone())
        .recv()
        .map_err(|_| PrintError::Spool("the recording printer stopped before it answered".into()))?
        .map_err(|failure| PrintError::Spool(failure.to_string()))?;
    // The job's driver settings belong to this crate's craft-print, which the recorder can't take.
    recording.settings.driver_settings = job.driver_settings.is_some();
    Ok(recording)
}

/// `job` as the recording target's craft-print takes it.
fn shared_job(job: &Job) -> craft_print_record::Job {
    craft_print_record::Job {
        printer: job.printer.clone(),
        copies: job.copies,
        collate: job.collate,
        duplex: job.duplex.map(|duplex| match duplex {
            Duplex::Off => craft_print_record::Duplex::Off,
            Duplex::LongEdge => craft_print_record::Duplex::LongEdge,
            Duplex::ShortEdge => craft_print_record::Duplex::ShortEdge,
        }),
        scaling: match job.scaling {
            Scaling::Exact => craft_print_record::Scaling::Exact,
            Scaling::ShrinkToFit => craft_print_record::Scaling::ShrinkToFit,
        },
        grayscale: job.grayscale,
        grey_pages: job.grey_pages,
        title: job.title.clone(),
        options: job.options.clone(),
        ..craft_print_record::Job::default()
    }
}

#[cfg(test)]
mod tests;
