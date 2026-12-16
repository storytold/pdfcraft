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

/// Records `pdf` with `job` on `recorder`, and returns the recording as the recorder keeps it, so
/// the result, the recorder's list and a saved summary are one record of the job.
///
/// The PDF is the copy the system spooler would get from [`crate::spool::submit`]: on Windows its
/// embedded fonts renamed, elsewhere as it is. The job is the one the application built, before
/// any adjustment a particular queue makes (a CUPS PPD's paper keywords, a Windows driver's
/// two-sided default): the recording printer is no queue, so nothing asks one.
///
/// Fails, with nothing recorded, when the recorder is full (256 jobs or 512 MiB of PDFs) or the
/// PDF's bytes can't be kept.
pub fn record(pdf: &[u8], job: &Job, recorder: &Recorder) -> Result<Arc<Recording>, PrintError> {
    let pdf = crate::spool::spooled_pdf(pdf, crate::font_names::RENAME_FOR_SPOOLER);
    let shared = shared_job(job);
    let spool = craft_print_record::spool::Spool::with_backend(Arc::new(craft_host_record::InlineJobs), Arc::new(recorder.clone()));
    let mut kept = Vec::new();
    kept.try_reserve_exact(pdf.len()).map_err(|_| PrintError::Spool("the job could not be recorded: out of memory".into()))?;
    kept.extend_from_slice(&pdf);
    let receipt = spool
        .submit_with_receipt(kept, shared)
        .recv()
        .map_err(|_| PrintError::Spool("the recording printer stopped before it answered".into()))?
        .map_err(|failure| PrintError::Spool(failure.to_string()))?;
    // A receipt names the job its recorder kept; only a clear in between leaves it nothing to find.
    receipt
        .job_id
        .and_then(|id| recorder.recording(&id))
        .ok_or_else(|| PrintError::Spool("the recording printer did not name the job it kept".into()))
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
        driver_settings: job.driver_settings.as_ref().and_then(shared_driver_settings),
        ..craft_print_record::Job::default()
    }
}

/// `settings` as the recording target's craft-print takes them. The recorder keeps only that a job
/// had them, never their bytes; the copy here lives as long as the job.
fn shared_driver_settings(settings: &craft_print::DriverSettings) -> Option<craft_print_record::DriverSettings> {
    let dev_mode = craft_print_record::rgb::DevMode::from_bytes(settings.dev_mode().as_bytes().to_vec()).ok()?;
    Some(craft_print_record::DriverSettings::new(settings.printer(), dev_mode))
}

#[cfg(test)]
mod tests;
