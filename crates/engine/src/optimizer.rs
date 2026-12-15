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
    /// Taking the programs out of fonts a reader can substitute, when that was asked for.
    Fonts,
    /// Reading what the pages draw: `done` of `total` read.
    Reading { done: usize, total: usize },
    /// Merging the fragments of a page picture into one image.
    Fragments,
    /// About to process image `done` (0-based) of `total`.
    Images { done: usize, total: usize },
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
    /// How far along the whole run is, from 0 to 1, weighed by where the time goes: reading pages
    /// and pictures. The rest are small fixed steps.
    pub fn fraction(self) -> f32 {
        let part = |done: usize, total: usize| if total == 0 { 1.0 } else { done.min(total) as f32 / total as f32 };
        match self {
            OptimizeStage::Discarding | OptimizeStage::Fonts | OptimizeStage::Fragments => 0.0,
            OptimizeStage::Reading { done, total } => 0.25 * if total == 0 { 0.0 } else { part(done, total) },
            OptimizeStage::Images { done, total } => 0.25 + 0.55 * part(done, total),
            OptimizeStage::CleaningUp => 0.8,
            OptimizeStage::Merging => 0.85,
            OptimizeStage::Writing => 0.9,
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
    unembed_fonts: bool,
    /// The document's permissions allow changes, which unembedding fonts is.
    may_modify: bool,
    /// The pages shown, and the password the document was opened with: the copy must show them
    /// all, or a page was lost on the way.
    shown: usize,
    password: Option<String>,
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
        // A rewrite that takes data out of the document, as Remove Hidden Information does.
        if !doc.allows_modification() {
            return Err(EditError::NotPermitted("changes to the document"));
        }
        Ok(OptimizeJob {
            cos: editor.cos.clone(),
            settings: settings.clone(),
            discard: discard.to_vec(),
            opts: SaveOptions {
                mod_date: self.now().map(pdfcraft_cos::pdf_date),
                object_streams: settings.effective_object_streams(),
                ..SaveOptions::default()
            },
            unembed_fonts: false,
            may_modify: doc.allows_modification(),
            shown: doc.info.pages.len(),
            password: doc.password.clone(),
        })
    }
}

impl OptimizeJob {
    /// Also take the programs out of fonts a reader can substitute, before optimizing
    /// ([`optimize::unembed`]). A copy with no such font is optimized as it is; the count is
    /// [`OptimizeReport::unembedded_fonts`]. Without permission to change the document, running
    /// fails with [`EditError::NotPermitted`].
    #[must_use]
    pub fn unembed_fonts(mut self, on: bool) -> Self {
        self.unembed_fonts = on;
        self
    }

    /// Optimize and write the copy. `progress` is called as each stage starts and before each
    /// image; returning `false` stops with [`EditError::Cancelled`]. A panic is returned as an
    /// error, so a worker thread always reports back.
    pub fn run(self, mut progress: impl FnMut(OptimizeStage) -> bool) -> Result<Optimized, EditError> {
        guard(move || self.work(&mut progress)).map_err(EditError::Optimize)?
    }

    fn work(self, progress: &mut dyn FnMut(OptimizeStage) -> bool) -> Result<Optimized, EditError> {
        let OptimizeJob { mut cos, settings, discard, opts, unembed_fonts, may_modify, shown, password } = self;
        if unembed_fonts && !may_modify {
            return Err(EditError::NotPermitted("changes to the document"));
        }
        // Like every file written, without the values of Password-flag fields (#3926, #3944).
        pdfcraft_forms::clear_password_values(&mut cos).map_err(|e| EditError::Write(e.to_string()))?;
        pdfcraft_xfa::clear_password_values(&mut cos).map_err(|e| EditError::Write(e.to_string()))?;
        let mut step = |stage| if progress(stage) { Ok(()) } else { Err(EditError::Cancelled) };
        let unembedded_fonts = if unembed_fonts {
            step(OptimizeStage::Fonts)?;
            unembed_substitutable(&mut cos)?
        } else {
            0
        };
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
        let report = optimize::optimize_with_progress(&mut cos, &settings, &mut |s| {
            step(match s {
                optimize::Stage::Reading { done, total } => OptimizeStage::Reading { done, total },
                optimize::Stage::Fragments => OptimizeStage::Fragments,
                optimize::Stage::Images { done, total } => OptimizeStage::Images { done, total },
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
        let bytes = Arc::new(write_full(&cos, &opts).map_err(|e| EditError::Write(e.to_string()))?);
        // A damaged page tree can be rewritten so that it reads with a page fewer.
        // A copy that doesn't read at all is a copy that can't be reopened; one that reads with
        // another page count means the page tree is damaged.
        match pdfcraft_render::page_count(bytes.clone(), password.as_deref()) {
            Ok(pages) if pages == shown => {}
            Ok(pages) => {
                return Err(EditError::Invalid(format!(
                    "this document's page tree is damaged: it shows {shown} page(s), but the optimized copy would show {pages}, so it can't be optimized (nothing was written)"
                )));
            }
            Err(e) => return Err(EditError::Reopen(e.to_string())),
        }
        Ok((bytes, OptimizeReport { optimize: report, merged, discarded, unembedded_fonts }))
    }
}

/// Unembed every font that can be; fonts that can't keep their programs, and none qualifying is
/// not an error. Returns how many were unembedded.
fn unembed_substitutable(cos: &mut pdfcraft_cos::Document) -> Result<usize, EditError> {
    let request = optimize::unembed::Request::default();
    if optimize::unembed::plan(cos, &request).unembedded() == 0 {
        return Ok(0);
    }
    let plan = optimize::unembed::unembed(cos, &request).map_err(|e| EditError::Optimize(e.to_string()))?;
    Ok(plan.unembedded())
}
