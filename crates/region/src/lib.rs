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
//! 3. Four redaction marks, with no fill, cover everything around the area; applying them removes
//!    glyphs, path segments, image pixels, shadings and form content outside it.
//! 4. The page boxes become the area, and what the page no longer uses is dropped (layer names,
//!    catalog entries that name other pages).
//! 5. The redaction proof sweeps the result for everything the cut removed; a survivor refuses the
//!    export.
//!
//! # What happens at the edge
//!
//! Redaction semantics: a glyph whose box crosses the edge is removed whole, its advance kept so
//! the rest of the line does not move; a fill is cut at the edge; a stroked path is cut back
//! about one stroke width inside the edge; image samples outside are destroyed; a clip that
//! crosses the edge is kept (it only limits what is drawn, and everything it limited is cut).
//! Content wholly inside keeps its exact position. Invisible text (render mode 3, an OCR layer)
//! inside the area stays, outside it goes.

#![forbid(unsafe_code)]

mod layers;
mod tidy;

use pdfcraft_annot::{Meta, NewAnnotation, OverlayLook, Shape, Style, add_annotation};
use pdfcraft_cos::{Document, Object};
use pdfcraft_redact::sanitize::{Hidden, remove_hidden};
use pdfcraft_redact::{ProofOptions, Snapshot};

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
    /// The page uses coordinates too large for the cut to reach, so outside content could stay.
    #[error("the page uses coordinates too large to cut safely")]
    TooLarge,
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
    /// Paths removed or cut back at the edge.
    pub paths_changed: usize,
    /// Form XObjects rewritten or removed.
    pub forms_changed: usize,
    /// Comments and form fields drawn into page content before the cut.
    pub flattened: usize,
    /// Why comments and form fields could not be drawn into the page, when flattening was
    /// refused (nothing was drawn then). They were removed with the other annotations, so what
    /// they showed is not in the new page.
    pub flatten_error: Option<String>,
    /// Annotations that were not drawn into the page and were removed (links, pop-ups, anything
    /// without an appearance).
    pub annotations_dropped: usize,
    /// Items removed by the hidden-information pass, by category label.
    pub hidden_removed: Vec<(&'static str, usize)>,
    /// Layers dropped because nothing on the page uses them any more.
    pub layers_dropped: usize,
    /// Regions the proof could not verify (text it could not decode); the cut was still made.
    pub unverifiable: usize,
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

/// How far the strips around the area reach. The annotation writer refuses coordinates at 1e7,
/// so content placed beyond [`tidy::LIMIT`] cannot be cut and the export is refused instead.
const FAR: f64 = 9.0e6;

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
    match pdfcraft_edit::flatten(&mut out, &[0], true, true) {
        Ok(n) => report.flattened = n,
        Err(e) => report.flatten_error = Some(e.to_string()),
    }
    report.annotations_dropped = tidy::annotation_count(&out);
    report.hidden_removed = match remove_hidden(&mut out, &REMOVED) {
        Ok(done) => done.into_iter().map(|(h, n)| (h.label(), n)).collect(),
        Err(pdfcraft_redact::RedactError::NothingToApply) => Vec::new(),
        Err(e) => return Err(RegionError::Prepare(e.to_string())),
    };
    if tidy::has_huge_coordinates(&out) {
        return Err(RegionError::TooLarge);
    }
    add_cut_marks(&mut out, kept)?;
    let snapshot = Snapshot::capture(&out, Some(&[0])).map_err(|e| RegionError::Cut(e.to_string()))?;
    let applied = pdfcraft_redact::apply(&mut out, None).map_err(|e| RegionError::Cut(e.to_string()))?;
    report.glyphs = applied.glyphs;
    report.images_changed = applied.images_removed.saturating_add(applied.images_cleared);
    report.paths_changed = applied.paths_removed.saturating_add(applied.paths_clipped);
    report.forms_changed = applied.forms_rewritten.saturating_add(applied.forms_removed);
    tidy::frame_page(&mut out, kept).map_err(RegionError::Prepare)?;
    tidy::strip_catalog(&mut out).map_err(RegionError::Prepare)?;
    report.layers_dropped = layers::drop_unused(&mut out).map_err(RegionError::Prepare)?;
    let proof = snapshot.prove(&out, None, &ProofOptions::default());
    if proof.survivors() > 0 {
        return Err(RegionError::Survivors(proof.survivors()));
    }
    if proof.unswept() > 0 {
        return Err(RegionError::Unchecked(format!("{} surface(s) not swept", proof.unswept())));
    }
    report.unverifiable = proof.unverifiable();
    Ok((out, report))
}

/// Four fill-less redaction marks that together cover everything outside `keep`.
fn add_cut_marks(doc: &mut Document, keep: [f64; 4]) -> Result<(), RegionError> {
    let [x0, y0, x1, y1] = keep;
    let strips = [[-FAR, -FAR, FAR, y0], [-FAR, y1, FAR, FAR], [-FAR, y0, x0, y1], [x1, y0, FAR, y1]];
    let style =
        Style { fill: None, ..Style::default_for(&Shape::Redact { quads: Vec::new(), overlay: String::new(), look: OverlayLook::default() }) };
    for (i, strip) in strips.into_iter().enumerate() {
        let shape = Shape::Redact { quads: vec![pdfcraft_annot::rect_quad(strip)], overlay: String::new(), look: OverlayLook::default() };
        let new = NewAnnotation { page: 0, shape, style: style.clone(), contents: String::new(), author: String::new() };
        let meta = Meta { date: None, id: format!("region-cut-{i}") };
        add_annotation(doc, &new, &meta).map_err(|e| RegionError::Prepare(e.to_string()))?;
    }
    Ok(())
}

/// A real-number array object.
pub(crate) fn rect_object(r: [f64; 4]) -> Object {
    Object::Array(r.iter().map(|v| Object::Real(*v)).collect())
}

#[cfg(test)]
mod tests;
