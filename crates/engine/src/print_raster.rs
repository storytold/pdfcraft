//! Print as image (Acrobat's Advanced Print Setup ▸ Print As Image): every page
//! sent to the printer as a picture at a chosen resolution, for printers that skip text,
//! shading or transparency. The pages are rendered the way the viewer shows them (reading
//! colours off, the print's own colours) with only what the print's content choice keeps, made
//! into an image-only document, and that document is imposed on the paper like any other. The
//! print is no longer searchable text. With app-managed colour the pictures are converted into
//! the printer's ICC profile ([`pdfcraft_print::colour`]).

use pdfcraft_cos::{SaveOptions, write_incremental};
use pdfcraft_create::ImageResolution;
use pdfcraft_print::report::{LimitKind, Lowered, Picture, PrintReport, Step, lowered_by, snapped};
use pdfcraft_print::{Content, Raster};
use pdfcraft_render::{PRINT_TAG, PageRenderer, RenderRequest};

use crate::export::encode_png;
use crate::{Document, guard, print_layer_states};

/// `doc`'s pages `pages` (0-based, each once, in the order given) as an image-only PDF, one
/// page per entry, the size of the source page as displayed, drawing what `content` prints.
/// A page too large for the renderer at the requested resolution (clamped to 72–600 dpi) lowers
/// the resolution every page is rendered at, so all pages keep their source size in the
/// shared-resolution image document.
pub fn rasterize(doc: &Document, pages: &[usize], raster: &Raster, content: Content) -> Result<Vec<u8>, String> {
    rasterize_reported(doc, pages, raster, content, Some(raster.dpi), &mut PrintReport::default())
}

/// [`rasterize`], recording each page's picture in `report`: `asked` is the resolution the
/// person chose (`None` when the pages would have printed as vectors), above `raster.dpi` when a
/// document that allows only low-resolution printing capped it.
pub(crate) fn rasterize_reported(
    doc: &Document,
    pages: &[usize],
    raster: &Raster,
    content: Content,
    asked: Option<f64>,
    report: &mut PrintReport,
) -> Result<Vec<u8>, String> {
    let dpi = raster.dpi.clamp(72.0, 600.0);
    let asked = asked.map_or(f64::INFINITY, |a| a.clamp(72.0, 600.0));
    let src = doc.export_source();
    let mut config = src.config.clone();
    // The copy below holds only what prints, so the viewer's own comment hiding plays no part.
    config.hide_comments = false;
    // Printing is not the View event: a layer the auto state turns off on screen keeps its
    // configured state on paper, as in a print that goes out as vectors.
    config.for_print = true;
    let (printed, layers) = guard(|| -> Result<(Vec<u8>, Option<Vec<pdfcraft_render::Layer>>), String> {
        let mut cos = pdfcraft_cos::Document::open_with_password(src.bytes.clone(), config.password.as_deref()).map_err(|e| e.to_string())?;
        pdfcraft_print::keep_printed(&mut cos, content);
        // The layers as the vector print sets them: as shown, then the Print event's auto state.
        let layers = print_layer_states(&cos, &doc.info.layers);
        Ok((write_incremental(&cos, &SaveOptions::default()).map_err(|e| e.to_string())?, layers))
    })??;
    if let Some(layers) = layers {
        config.layers = std::sync::Arc::new(layers.iter().map(|l| (l.id.0 as i32, l.id.1 as i32, l.visible)).collect());
    }
    let mut renderer = PageRenderer::new(std::sync::Arc::new(printed), config);
    // Every page of the image document shares one resolution, so its pages keep the
    // source's sizes only when every page renders at the same scale: the lowest scale
    // any page allows (a page too large for the renderer) is used for all.
    let mut scale = f32::INFINITY;
    for &page in pages {
        let (w, h) = src.sizes.get(page).copied().ok_or_else(|| format!("page {} does not exist", page + 1))?;
        scale = scale.min(pdfcraft_render::effective_scale(w, h, (dpi / 72.0) as f32));
    }
    let scale = if scale.is_finite() { scale } else { (dpi / 72.0) as f32 };
    let raw = f64::from(scale) * 72.0;
    // The scale is an `f32`: a page drawn at the resolution asked reads as that resolution
    // in the report. Placement keeps the raw value, or a capped page would change size.
    let page_dpi = snapped(raw, dpi);
    let mut images: Vec<(String, Vec<u8>)> = Vec::with_capacity(pages.len());
    for &page in pages {
        let r = renderer.render(RenderRequest { page, scale, tag: PRINT_TAG, ..Default::default() });
        if let Some(e) = r.error {
            return Err(format!("page {}: {e}", page + 1));
        }
        report.pictures.push(Picture {
            step: Step::AsImage,
            index: page,
            asked: asked.is_finite().then_some(asked),
            used: page_dpi,
            lowered: lowered_by(asked, page_dpi, dpi, Lowered::Renderer, Lowered::Permission),
            width: r.width,
            height: r.height,
        });
        report.charge(LimitKind::RendererPixels, u64::from(r.width) * u64::from(r.height), pdfcraft_render::MAX_PIXELS as u64);
        report.charge(LimitKind::RendererSide, u64::from(r.width.max(r.height)), pdfcraft_render::MAX_SIDE as u64);
        let mut rgba = r.rgba.to_vec();
        on_paper(&mut rgba, raster);
        // App-managed colour: the picture's values become the printer's, so it is placed as
        // device colour the driver passes on unconverted.
        if let Some(colour) = &raster.colour {
            colour.convert(&mut rgba).map_err(|e| format!("page {}: {e}", page + 1))?;
        }
        images.push((format!("page-{}.png", page + 1), encode_png(r.width, r.height, &rgba)?));
    }
    let doc = pdfcraft_create::from_images_with_resolution(&images, ImageResolution::Dpi(raw)).map_err(|e| e.to_string())?;
    pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())
}

/// A rendered page composed over white paper as `raster` prints it. Black only reads the colours
/// themselves, so it takes the place of grey rather than following it.
pub(crate) fn on_paper(rgba: &mut [u8], raster: &Raster) {
    over_white(rgba, raster.grayscale && !raster.black_only);
    if raster.black_only {
        black_only(rgba);
    }
}

/// A channel at or above this counts as white paper for [`black_only`], so faint noise around
/// white doesn't print as specks.
const WHITE_AT: u8 = 250;

/// Opaque RGBA (after [`over_white`]) made pure black and white: a pixel with any channel
/// below [`WHITE_AT`] becomes black, every other one white.
pub(crate) fn black_only(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let white = px[..3].iter().all(|&c| c >= WHITE_AT);
        let v = if white { 255 } else { 0 };
        px[0] = v;
        px[1] = v;
        px[2] = v;
    }
}

/// Premultiplied RGBA composed over white paper (opaque), in grey when asked (Rec. 601 luma).
pub(crate) fn over_white(rgba: &mut [u8], grayscale: bool) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let gap = 255 - u32::from(px[3]);
        let (r, g, b) = ((u32::from(px[0]) + gap).min(255), (u32::from(px[1]) + gap).min(255), (u32::from(px[2]) + gap).min(255));
        let (r, g, b) = if grayscale {
            let y = ((299 * r + 587 * g + 114 * b) / 1000).min(255);
            (y, y, y)
        } else {
            (r, g, b)
        };
        px[0] = r as u8;
        px[1] = g as u8;
        px[2] = b as u8;
        px[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use pdfcraft_print::Raster;

    use super::{WHITE_AT, black_only, on_paper};

    #[test]
    fn black_only_keeps_white_paper_and_blackens_the_rest() {
        let mut px = [255, 255, 255, 255, WHITE_AT, WHITE_AT, 255, 255, 255, WHITE_AT - 1, 255, 255, 30, 200, 90, 255];
        black_only(&mut px);
        assert_eq!(px, [255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn black_only_reads_the_colour_even_when_grey_is_also_asked() {
        // Pale yellow: blue is under the white threshold, though its grey is above it.
        let pale = [255, 255, WHITE_AT - 30, 255];
        let mut both = pale;
        on_paper(&mut both, &Raster { grayscale: true, black_only: true, ..Raster::default() });
        let mut black = pale;
        on_paper(&mut black, &Raster { black_only: true, ..Raster::default() });
        assert_eq!(both, black);
        assert!(both[..3].iter().all(|&c| c == 0), "{both:?}");
    }
}
