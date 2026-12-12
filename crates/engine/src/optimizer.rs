//! Optimize PDF ▸ Advanced optimization as a job that reports its progress.
//!
//! Optimizing a large file takes a while (every image is decoded, resampled and re-encoded), so
//! it is split like OCR: [`Session::optimize_job`] captures a copy of the document and the
//! choices, and [`OptimizeJob::run`] works anywhere (the UI runs it on a worker thread),
//! reporting each [`OptimizeStage`] and stopping when asked to.

use std::sync::Arc;

use pdfcraft_cos::{SaveOptions, write_full};

use crate::{DocId, EditError, Hidden, OptimizeReport, Session, guard, optimize};

/// Where an optimization is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptimizeStage {
    /// Removing the user data chosen under Discard User Data, if any was.
    Discarding,
    /// Reading what the pages draw: `done` of `total` read.
    Reading { done: usize, total: usize },
    /// Merging the fragments of a page picture into one image.
    Fragments,
    /// Flattening tiled presentation slides: `done` (0-based) of `total`.
    Flattening { done: usize, total: usize },
    /// About to process image `done` (0-based) of `total`.
    Images { done: usize, total: usize },
    /// Running search trials to meet a target file size: `step` (1-based) of at most `total`.
    Trial { step: usize, total: usize },
    /// Discarding objects and compressing unencoded streams.
    CleaningUp,
    /// Merging identical fonts and images.
    Merging,
    /// Writing the compressed copy.
    Writing,
}

impl Default for OptimizeStage {
    fn default() -> Self {
        OptimizeStage::Reading { done: 0, total: 0 }
    }
}

impl OptimizeStage {
    /// How far along the whole run is, from 0 to 1, weighed by where the time goes: flattening,
    /// reading pages and pictures (or target-size trials). Monotonic across all valid stage orders.
    pub fn fraction(self) -> f32 {
        let part = |done: usize, total: usize| if total == 0 { 1.0 } else { done.min(total) as f32 / total as f32 };
        match self {
            OptimizeStage::Discarding | OptimizeStage::Fragments => 0.0,
            OptimizeStage::Flattening { done, total } => 0.15 * part(done, total),
            OptimizeStage::Reading { done, total } => {
                if total == 0 {
                    0.0
                } else {
                    0.15 + 0.15 * part(done, total)
                }
            }
            OptimizeStage::Images { done, total } => 0.30 + 0.50 * part(done, total),
            // Target-size search spans the main optimization band, with trials as its steps.
            OptimizeStage::Trial { step, total } => 0.05 + 0.80 * part(step, total),
            OptimizeStage::CleaningUp => 0.80,
            OptimizeStage::Merging => 0.85,
            OptimizeStage::Writing => 0.90,
        }
    }
}

/// The optimized copy's bytes and what was done.
pub type Optimized = (Arc<Vec<u8>>, OptimizeReport);

/// What an optimization needs, independent of the session.
pub struct OptimizeJob {
    cos: pdfcraft_cos::Document,
    settings: optimize::Settings,
    discard: Vec<Hidden>,
    opts: SaveOptions,
}

impl Session {
    /// Capture what optimizing document `id` with `settings` and the Remove Hidden Information
    /// `discard` categories needs. A full rewrite: signed documents are refused.
    pub fn optimize_job(&self, id: DocId, settings: &optimize::Settings, discard: &[Hidden]) -> Result<OptimizeJob, EditError> {
        let doc = self.get(id).ok_or(EditError::NoDocument)?;
        if doc.is_signed() {
            return Err(EditError::Signed);
        }
        let editor = doc.editor.as_ref().ok_or_else(|| EditError::ReadOnly(doc.read_only_reason.clone().unwrap_or_default()))?;
        Ok(OptimizeJob {
            cos: editor.cos.clone(),
            settings: settings.clone(),
            discard: discard.to_vec(),
            opts: SaveOptions {
                mod_date: self.now().map(pdfcraft_cos::pdf_date),
                object_streams: settings.effective_object_streams(),
                ..SaveOptions::default()
            },
        })
    }
}

impl OptimizeJob {
    /// Optimize and write the copy. `progress` is called as each stage starts and before each
    /// image; returning `false` stops with [`EditError::Cancelled`]. A panic is returned as an
    /// error, so a worker thread always reports back.
    pub fn run(self, mut progress: impl FnMut(OptimizeStage) -> bool) -> Result<Optimized, EditError> {
        guard(move || self.work(&mut progress)).map_err(EditError::Optimize)?
    }

    fn work(self, progress: &mut dyn FnMut(OptimizeStage) -> bool) -> Result<Optimized, EditError> {
        let OptimizeJob { mut cos, settings, discard, opts } = self;
        // Like every file written, without the values of Password-flag fields (#3926, #3944).
        pdfcraft_forms::clear_password_values(&mut cos).map_err(|e| EditError::Write(e.to_string()))?;
        pdfcraft_xfa::clear_password_values(&mut cos).map_err(|e| EditError::Write(e.to_string()))?;
        let mut step = |stage| if progress(stage) { Ok(()) } else { Err(EditError::Cancelled) };
        let discarded = if discard.is_empty() {
            Vec::new()
        } else {
            step(OptimizeStage::Discarding)?;
            // Every ticked category, as `remove_hidden` decides between them: with form fields
            // ticked, discarding hidden text also takes the hidden text the flattened appearances
            // bring onto the page, which no scan before flattening counts. It refuses when its scan
            // counts every one as 0, which would end the whole optimization, and may have changed
            // the copy by then (an empty outline root goes with bookmarks), so the copy from before
            // is kept instead: nothing is discarded.
            let before = cos.clone();
            match pdfcraft_redact::sanitize::remove_hidden(&mut cos, &discard) {
                Err(pdfcraft_redact::RedactError::NothingToApply) => {
                    cos = before;
                    Vec::new()
                }
                r => r?,
            }
        };
        if let Some(target_bytes) = settings.target_bytes.filter(|&b| b > 0) {
            let mut base = settings.clone();
            base.target_bytes = None;
            let max_total = (usize::BITS - optimize::LADDER.len().leading_zeros()) as usize + 1;
            let mut active_trial = (1usize, max_total);
            step(OptimizeStage::Trial { step: active_trial.0, total: active_trial.1 })?;
            let (outcome, (bytes, merged)) = optimize::optimize_to_target_with(
                &cos,
                &base,
                target_bytes,
                &mut |s| {
                    if let optimize::Stage::Trial { n, of } = s {
                        // Trial `n` (1-based) follows the base pass (step 1).
                        active_trial = (n.saturating_add(1), of.saturating_add(1));
                    }
                    step(OptimizeStage::Trial { step: active_trial.0, total: active_trial.1 }).is_ok()
                },
                &mut |d, s| {
                    let all: Vec<pdfcraft_cos::ObjRef> =
                        d.object_numbers().into_iter().map(|n| pdfcraft_cos::ObjRef::new(n, d.generation(n))).collect();
                    let merged = pdfcraft_organize::dedupe_resources(d, &all, false);
                    let run_opts = SaveOptions { object_streams: s.effective_object_streams(), ..opts.clone() };
                    let bytes = write_full(d, &run_opts)?;
                    Ok((bytes.len(), (bytes, merged)))
                },
            )
            .map_err(|e| match e {
                optimize::OptimizeError::Cancelled => EditError::Cancelled,
                e => EditError::Optimize(e.to_string()),
            })?;
            step(OptimizeStage::Writing)?;
            return Ok((Arc::new(bytes), OptimizeReport { optimize: outcome.report, merged, discarded }));
        }
        let report = optimize::optimize_with_progress(&mut cos, &settings, &mut |s| {
            step(match s {
                optimize::Stage::Reading { done, total } => OptimizeStage::Reading { done, total },
                optimize::Stage::Fragments => OptimizeStage::Fragments,
                optimize::Stage::Flatten { done, total } => OptimizeStage::Flattening { done, total },
                optimize::Stage::Images { done, total } => OptimizeStage::Images { done, total },
                optimize::Stage::Trial { n, of } => OptimizeStage::Trial { step: n, total: of },
                optimize::Stage::CleanUp => OptimizeStage::CleaningUp,
            })
            .is_ok()
        })
        .map_err(|e| match e {
            optimize::OptimizeError::Cancelled => EditError::Cancelled,
            e => EditError::Optimize(e.to_string()),
        })?;
        step(OptimizeStage::Merging)?;
        let all: Vec<pdfcraft_cos::ObjRef> = cos.object_numbers().into_iter().map(|n| pdfcraft_cos::ObjRef::new(n, cos.generation(n))).collect();
        let merged = pdfcraft_organize::dedupe_resources(&mut cos, &all, false);
        step(OptimizeStage::Writing)?;
        let bytes = write_full(&cos, &opts).map_err(|e| EditError::Write(e.to_string()))?;
        Ok((Arc::new(bytes), OptimizeReport { optimize: report, merged, discarded }))
    }
}
