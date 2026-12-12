//! Print as image (Acrobat's Advanced Print Setup ▸ Print As Image): every page
//! sent to the printer as a picture at a chosen resolution, for printers that skip text,
//! shading or transparency. The pages are rendered the way the viewer shows them (reading
//! colours off, the print's own colours) with only what the print's content choice keeps, made
//! into an image-only document, and that document is imposed on the paper like any other. The
//! print is no longer searchable text. With app-managed colour the pictures are converted into
//! the printer's ICC profile ([`pdfcraft_print::colour`]).

pub(crate) use craft_pdf::write_raster::print::over_white;
use craft_pdf::write_raster::print::{PdfInfo, RgbaSheet, write_rgba_sheets};
use pdfcraft_cos::{SaveOptions, write_incremental};
use pdfcraft_print::{Content, Raster};
use pdfcraft_render::{PRINT_TAG, PageRenderer, RenderRequest};

use crate::{Document, guard, print_layer_states};

/// `doc`'s pages `pages` (0-based, each once, in the order given) as an image-only PDF, one
/// page per entry, the size of the source page as displayed, drawing what `content` prints.
/// Pages too large for the renderer at `raster.dpi` render at the largest resolution it allows.
pub fn rasterize(doc: &Document, pages: &[usize], raster: &Raster, content: Content) -> Result<Vec<u8>, String> {
    let dpi = raster.dpi.clamp(72.0, 600.0);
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
    let sheets = pages.iter().map(|&page| {
        let number = page.saturating_add(1);
        let (w, h) = src.sizes.get(page).copied().ok_or_else(|| format!("page {number} does not exist"))?;
        let scale = pdfcraft_render::effective_scale(w, h, (dpi / 72.0) as f32);
        let rendered = renderer.render(RenderRequest { page, scale, tag: PRINT_TAG, ..Default::default() });
        if let Some(error) = rendered.error {
            return Err(format!("page {number}: {error}"));
        }
        let mut rgba = rendered.rgba.to_vec();
        if let Some(colour) = &raster.colour {
            // Profile conversion expects opaque source colours, including any requested grayscale.
            over_white(&mut rgba, raster.grayscale);
            colour.convert(&mut rgba).map_err(|error| format!("page {number}: {error}"))?;
        }
        Ok(RgbaSheet { size_points: [f64::from(w), f64::from(h)], size_pixels: [rendered.width, rendered.height], rgba })
    });
    let info =
        PdfInfo { title: pages.first().map(|page| format!("page-{}", page.saturating_add(1))), producer: "PdfCraft".into(), ..Default::default() };
    write_rgba_sheets(sheets, raster.grayscale && raster.colour.is_none(), &info)
}
