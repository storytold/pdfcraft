// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT
//
// Adapted from pdfcer `crates/pdfcer-region/src/lib.rs` (commit 1b86395589a7162d6e6338912fdea6370fe1f165, MIT, same author),
// rewritten onto PdfCraft's own page copy, flatten, sanitize and redaction.

//! Save an area of one page as a new one-page PDF that keeps vectors and text, with everything
//! outside the area removed from the file rather than hidden by a crop box.
//!
//! # Pipeline
//!
//! 1. The page is copied alone into a new document ([`pdfcraft_organize::extract_pages`]); the
//!    source is never touched.
//! 2. Comments and form fields are flattened into page content, then every category of hidden
//!    information except invisible text is removed: document information and XMP, attachments,
//!    remaining annotations, bookmarks, links, actions and scripts, thumbnails and private data,
//!    and layers that are off together with their content.
//! 3. Everything not wholly inside the area is removed ([`pdfcraft_redact::keep_only`]): glyphs,
//!    paths, image pixels, shadings and form content, wherever the page's matrices put them.
//! 4. The page boxes become the area, and what the page no longer uses is dropped (resources
//!    nothing draws with, layers, catalog entries that name other pages).
//! 5. The redaction proof checks the result independently. A survivor, or a part it can't check,
//!    refuses the export.
//!
//! # What happens at the edge
//!
//! A glyph whose box crosses the edge at all is removed whole, its advance kept so the rest of the
//! line does not move. A filled or stroked path that crosses the edge is cut there: the part
//! inside stays, with no coordinate from outside: a lone `m`, the points of a path that only
//! clips or paints nothing, and a segment with no current point are dropped with the rest. Where a
//! cut lands it may lie up to `TOLERANCE` past the edge, outside the saved page box.
//!
//! What is not kept exactly: a stroke is cut at its centreline, so a wide line whose centre is
//! outside the area is dropped though its ink would reach in, and a round cap or a join at a cut
//! has no points of its own; the phase of a dash pattern starts afresh at each cut; a `B` or `b` is
//! written as a fill and a stroke, which are separate paints afterwards. A stroke whose
//! centreline is inside keeps its path as it is, and the width it draws past the edge falls
//! outside the page box, so it is not shown. The points one page may spend cutting are counted
//! across all its paths and forms; past the allowance, paths are removed whole, as are those with
//! a number too large, a matrix with no inverse or too many segments. A font, colour space,
//! pattern or graphics state stays only when something still drawn uses it.
//!
//! Image samples outside are destroyed; a picture whose
//! samples cannot be cleared (a mask, a colour space or filter that is not read, an inline picture)
//! is removed whole and counted in [`RegionReport::images_removed_whole`]. A shading is
//! clipped to the area. A clip that crosses the edge is cut to the area as well. Content wholly
//! inside keeps its exact position.
//! Invisible text (render mode 3, an OCR layer) inside the area stays, outside it goes. Shapes in
//! the cell of a pattern or in a soft mask have no single place on the page and stay; text or a
//! picture in one that may lie outside refuses the export.

#![forbid(unsafe_code)]

mod layers;
mod tidy;
mod usage;

use pdfcraft_cos::{Document, Object};
use pdfcraft_redact::sanitize::{Hidden, remove_hidden};
use pdfcraft_redact::{ProofOptions, RedactError};

/// A refused export.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RegionError {
    /// The area is not four finite numbers with a positive width and height.
    #[error("the area must be a finite rectangle with a positive width and height")]
    InvalidArea,
    /// The page does not exist.
    #[error("page {} does not exist", .0.saturating_add(1))]
    NoSuchPage(usize),
    /// The area has no overlap with the page's visible region.
    #[error("the area lies outside the page")]
    OutsidePage,
    /// The page could not be copied, flattened or tidied.
    #[error("{0}")]
    Prepare(String),
    /// Applying the cut was refused or failed; nothing was exported.
    #[error("the cut could not be made: {0}")]
    Cut(String),
    /// The independent check still found something from outside the area in the result.
    #[error("{0} item(s) from outside the area were still found after the cut, so nothing was exported")]
    Survivors(usize),
    /// The independent check could not examine part of the result.
    #[error("part of the result could not be checked ({0}), so nothing was exported")]
    Unchecked(String),
}

/// What the export did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegionReport {
    /// The area kept, in the source page's user space `[x0, y0, x1, y1]`, after clamping to the
    /// page's visible region.
    pub area: [f64; 4],
    /// Glyphs removed from outside the area, including glyphs the edge crossed.
    pub glyphs: usize,
    /// Images removed or cleared (their pixels outside the area are gone).
    pub images_changed: usize,
    /// Of `images_changed`, the pictures that crossed the edge and could not have their pixels
    /// cleared (a mask, a colour space or a filter the clearing does not read, or an inline
    /// picture): they were removed whole, so what they showed inside the area is gone too.
    pub images_removed_whole: usize,
    /// Paths removed, and shadings clipped to the area.
    pub paths_changed: usize,
    /// Form XObjects rewritten or removed.
    pub forms_changed: usize,
    /// Comments and form fields drawn into page content before the cut.
    pub flattened: usize,
    /// Why comments or form fields could not be drawn into the page, when flattening was refused:
    /// all of them, or the form fields alone. Those were removed with the other annotations, so
    /// what they showed is not in the new page.
    pub flatten_error: Option<String>,
    /// Annotations that were not drawn into the page and were removed (links, pop-ups, anything
    /// without an appearance).
    pub annotations_dropped: usize,
    /// Items removed by the hidden-information pass, by category label.
    pub hidden_removed: Vec<(&'static str, usize)>,
    /// Layers dropped because nothing on the page uses them any more.
    pub layers_dropped: usize,
}

/// The categories removed from the new page: everything the hidden-information pass knows except
/// invisible text, which stays when it lies inside the area.
const REMOVED: [Hidden; 8] = [
    Hidden::Metadata,
    Hidden::Attachments,
    Hidden::Comments,
    Hidden::FormFields,
    Hidden::HiddenLayers,
    Hidden::Bookmarks,
    Hidden::LinksActionsScripts,
    Hidden::PrivateData,
];

/// How far past the area's edge, in points, content may reach and still count as inside: room for
/// the rounding of the numbers, far below anything that can be seen or read.
const TOLERANCE: f64 = 0.001;

/// The new one-page document holding `area` of page `page` (0-based) of `src`, with the cut made.
///
/// `area` is `[x0, y0, x1, y1]` in the page's user space; map a rectangle seen on screen with
/// the page's rotation, crop box and user unit first. It is clamped to the page's visible region
/// (`/CropBox` within `/MediaBox`); an area with no overlap is [`RegionError::OutsidePage`].
///
/// The caller checks the document's permissions (extracting pages) before calling.
///
/// # Errors
///
/// See [`RegionError`]. On any error nothing is returned and `src` is unchanged.
pub fn extract_region(src: &Document, page: usize, area: [f64; 4]) -> Result<(Document, RegionReport), RegionError> {
    if !area.iter().all(|v| v.is_finite()) {
        return Err(RegionError::InvalidArea);
    }
    let area = [area[0].min(area[2]), area[1].min(area[3]), area[0].max(area[2]), area[1].max(area[3])];
    let source_page = pdfcraft_model::page_at(src, page).ok_or(RegionError::NoSuchPage(page))?;
    let crop = source_page.crop(src);
    let kept = [area[0].max(crop[0]), area[1].max(crop[1]), area[2].min(crop[2]), area[3].min(crop[3])];
    if !(kept[2] > kept[0] && kept[3] > kept[1]) {
        return Err(if area[2] > area[0] && area[3] > area[1] { RegionError::OutsidePage } else { RegionError::InvalidArea });
    }
    let mut report = RegionReport { area: kept, ..RegionReport::default() };
    let mut out = pdfcraft_organize::extract_pages(src, &[page]).map_err(|e| RegionError::Prepare(e.to_string()))?;
    let cut = [kept[0] - TOLERANCE, kept[1] - TOLERANCE, kept[2] + TOLERANCE, kept[3] + TOLERANCE];
    tidy::hide_outside(&mut out, cut).map_err(RegionError::Prepare)?;
    flatten_and_clean(&mut out, &mut report)?;
    let (applied, snapshot) = pdfcraft_redact::keep_only(&mut out, 0, cut).map_err(|e| RegionError::Cut(e.to_string()))?;
    report.glyphs = applied.glyphs;
    report.images_changed = applied.images_removed.saturating_add(applied.images_cleared);
    report.images_removed_whole = applied.images_removed_whole;
    report.paths_changed = applied.paths_removed.saturating_add(applied.paths_clipped);
    report.forms_changed = applied.forms_rewritten.saturating_add(applied.forms_removed);
    tidy::frame_page(&mut out, kept).map_err(RegionError::Prepare)?;
    tidy::strip_catalog(&mut out).map_err(RegionError::Prepare)?;
    usage::drop_undrawn(&mut out).map_err(RegionError::Prepare)?;
    report.layers_dropped = layers::drop_unused(&mut out).map_err(RegionError::Prepare)?;
    let proof = snapshot.prove(&out, None, &ProofOptions::default());
    if proof.survivors() > 0 {
        return Err(RegionError::Survivors(proof.survivors()));
    }
    if !proof.passed() {
        return Err(RegionError::Unchecked(unchecked_reason(&proof)));
    }
    Ok((out, report))
}

/// Why the proof did not pass, in the proof's own plain reasons (they never hold the removed text);
/// the counts only when it gave none. At most three reasons, each once.
fn unchecked_reason(proof: &pdfcraft_redact::Proof) -> String {
    let mut reasons: Vec<&str> = Vec::new();
    for f in &proof.failures {
        // "page 1 region [x0, y0, x1, y1]: why" names the strip outside the area; the reason is enough.
        let why = if f.starts_with("page ") { f.split_once(": ").map_or(f.as_str(), |(_, w)| w) } else { f.as_str() };
        if !reasons.contains(&why) && reasons.len() < 3 {
            reasons.push(why);
        }
    }
    if reasons.is_empty() {
        return format!("{} place(s) not searched, {} side(s) of the area not verified", proof.unswept(), proof.unverifiable());
    }
    reasons.join("; ")
}

/// Draws the comments, then the form fields, each on its own: one that cannot be drawn leaves out
/// only its own kind, and `flatten_error` names which. Returns whether the fields were left out.
fn flatten_parts(out: &mut Document, report: &mut RegionReport) -> bool {
    let mut left: Vec<String> = Vec::new();
    match pdfcraft_edit::flatten(out, &[0], true, false) {
        Ok(n) => {
            report.flattened = n;
            // A comment this build cannot draw (a cloudy square) is kept by flattening, then
            // removed with the annotations: the export would silently omit it.
            let undrawn = tidy::undrawn_comment_count(out);
            if undrawn > 0 {
                left.push(format!("{undrawn} comment(s) could not be drawn, so they are not in the new page"));
            }
        }
        Err(e) => left.push(format!("the comments could not be drawn, so they are not in the new page: {e}")),
    }
    let fields = pdfcraft_edit::flatten(out, &[0], false, true);
    let fields_left = fields.is_err();
    match fields {
        Ok(n) => report.flattened = report.flattened.saturating_add(n),
        Err(e) => left.push(format!("the form fields could not be drawn, so they are not in the new page: {e}")),
    }
    if !left.is_empty() {
        report.flatten_error = Some(left.join("; "));
    }
    fields_left
}

/// Draws comments and form fields into the page, then removes them and everything hidden.
fn flatten_and_clean(out: &mut Document, report: &mut RegionReport) -> Result<(), RegionError> {
    let fields_reported = flatten_parts(out, report);
    report.annotations_dropped = tidy::annotation_count(out);
    let mut clean = out.clone();
    let widgets = tidy::widget_count(out);
    let mut fell_back = false;
    let removed = match remove_hidden(&mut clean, &REMOVED) {
        // Removing form fields draws them first, so a field that can't be drawn stops it as it
        // stopped the flattening. The fields leave the page either way: hidden, none is drawn.
        Err(e) if !matches!(e, RedactError::NothingToApply) => {
            fell_back = true;
            clean = out.clone();
            tidy::hide_widgets(&mut clean).map_err(RegionError::Prepare)?;
            // A comment left out as well does not hide that the fields are.
            report.flatten_error = match report.flatten_error.take() {
                Some(why) if fields_reported => Some(why),
                Some(why) => Some(format!("{why}; {e}")),
                None => Some(e.to_string()),
            };
            remove_hidden(&mut clean, &REMOVED)
        }
        done => done,
    };
    report.hidden_removed = match removed {
        Ok(done) => {
            // Removing form fields drew them first; the ones the page still listed were not drawn
            // until now, and are the page's content, not annotations dropped.
            if !fell_back && done.iter().any(|(h, _)| *h == Hidden::FormFields) {
                report.flattened = report.flattened.saturating_add(widgets);
                report.annotations_dropped = report.annotations_dropped.saturating_sub(widgets);
            }
            done.into_iter().map(|(h, n)| (h.label(), n)).collect()
        }
        Err(RedactError::NothingToApply) => return Ok(()),
        Err(e) => return Err(RegionError::Prepare(e.to_string())),
    };
    *out = clean;
    Ok(())
}

/// A real-number array object.
pub(crate) fn rect_object(r: [f64; 4]) -> Object {
    Object::Array(r.iter().map(|v| Object::Real(*v)).collect())
}

#[cfg(test)]
mod tests;
