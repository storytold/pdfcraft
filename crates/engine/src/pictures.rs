//! Pictures placed on pages: added images, and the pictures of watermarks and backgrounds.

use std::sync::Arc;

use pdfcraft_cos::Object;

use crate::EditError;

/// A picture for a watermark or background (Acrobat: Source ▸ File): an image, or `page`
/// (0-based) of a PDF.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkFile {
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
    pub page: usize,
}

/// Embed an image that is placed on a page, turned the way its EXIF Orientation says.
pub(crate) fn embed_image(
    doc: &mut pdfcraft_cos::Document,
    name: &str,
    bytes: &[u8],
) -> Result<(pdfcraft_cos::ObjRef, (f64, f64)), pdfcraft_create::CreateError> {
    pdfcraft_create::image_xobject(doc, name, bytes)
}

/// The largest box of `w`:`h` shape inside `rect`, centred in it: a stamp's picture keeps its
/// shape in a box of any other shape. A box that is already that shape (to within rounding) is
/// kept exactly, so callers that size it themselves get their box back. An empty or non-finite
/// box, or a picture with no size, is returned as it is, for the annotation's own check to refuse.
pub(crate) fn fit_picture(rect: [f64; 4], w: f64, h: f64) -> [f64; 4] {
    if !rect.iter().all(|v| v.is_finite()) {
        return rect;
    }
    let rect = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3])];
    let (bw, bh) = (rect[2] - rect[0], rect[3] - rect[1]);
    let usable = |v: f64| v.is_finite() && v > 0.0;
    if !(usable(bw) && usable(bh) && usable(w) && usable(h)) {
        return rect;
    }
    let k = (bw / w).min(bh / h);
    let (fw, fh) = (w * k, h * k);
    if (fw - bw).abs() <= bw * 1e-9 && (fh - bh).abs() <= bh * 1e-9 {
        return rect;
    }
    let (cx, cy) = (rect[0] + bw / 2.0, rect[1] + bh / 2.0);
    [cx - fw / 2.0, cy - fh / 2.0, cx + fw / 2.0, cy + fh / 2.0]
}

/// Bring a mark's picture into `doc`: a PDF page as a form XObject, or an image.
///
/// With `transparent`, a PDF page's own opaque white backdrop (a page-sized white fill painted
/// before any other, as browsers' Save as PDF and print drivers write) is turned off first, so
/// the picture sits on the page rather than in a white box. A picture backdrop is real content
/// and stays, as it does for Background.
///
/// With `crop_to_content`, a PDF page is cut down to the box its artwork covers, so a seal drawn
/// in a corner of a letter page becomes a seal and not a letter page with a seal on it. The
/// stamp's size and centre then belong to the artwork, which is what a click placed it by.
pub(crate) fn mark_source(
    doc: &mut pdfcraft_cos::Document,
    f: &MarkFile,
    transparent: bool,
    crop_to_content: bool,
) -> Result<pdfcraft_edit::MarkSource, EditError> {
    let head = &f.bytes[..f.bytes.len().min(1024)];
    if head.windows(5).any(|w| w == b"%PDF-") {
        let mut src = pdfcraft_cos::Document::open(f.bytes.clone()).map_err(|e| EditError::Source(format!("{}: {e}", f.name)))?;
        // The page's content is copied into another document, which its security settings may
        // withhold, so it is checked as Combine's and Extract's sources are, by
        // `Permissions::extract_pages`.
        if src.permissions().is_some_and(|p| !p.extract_pages()) {
            return Err(EditError::Source(format!("{}: {}", f.name, crate::SourceProblem::NotPermitted)));
        }
        if transparent {
            pdfcraft_edit::drop_backdrop(&mut src, f.page)?;
        }
        if crop_to_content
            && let Some(box_of) = artwork_box(&src, f.page)
            && let Some(page) = pdfcraft_model::page_at(&src, f.page)
        {
            src.update_dict(page.obj, |d| d.set(b"CropBox".to_vec(), Object::Array(box_of.iter().map(|v| Object::Real(*v)).collect())))
                .map_err(|e| EditError::Source(format!("{}: {e}", f.name)))?;
        }
        let (xobject, size) = pdfcraft_organize::page_as_form(doc, &src, f.page)?;
        Ok(pdfcraft_edit::MarkSource { xobject, size, image: false })
    } else {
        let (xobject, size) = embed_image(doc, &f.name, &f.bytes)?;
        Ok(pdfcraft_edit::MarkSource { xobject, size, image: true })
    }
}

/// The tight user-space box of what `page` of `doc` paints, or `None` when it paints nothing or
/// covers the whole page (nothing to cut). The page is rendered on a transparent background, so
/// a white backdrop is not counted as artwork; the pixels it covers are mapped back through the
/// page's display matrix, so a turned page gives a box in user space.
fn artwork_box(doc: &pdfcraft_cos::Document, page: usize) -> Option<[f64; 4]> {
    let p = pdfcraft_model::page_at(doc, page)?;
    let bbox = p.crop(doc);
    let turn = p.rotation(doc);
    let (dw, dh) = p.display_size(doc);
    if !(dw > 0.0 && dh > 0.0 && dw.is_finite() && dh.is_finite()) {
        return None;
    }
    // A small raster is enough to find what the artwork covers (a stamp is placed at most 200 pt).
    let scale = (300.0 / dw.max(dh)).clamp(0.02, 4.0);
    let bytes = pdfcraft_cos::write_full(doc, &pdfcraft_cos::SaveOptions::default()).ok()?;
    let config = pdfcraft_render::RenderConfig { transparent: true, ..pdfcraft_render::RenderConfig::default() };
    let mut renderer = pdfcraft_render::PageRenderer::new(std::sync::Arc::new(bytes), config);
    let out = renderer.render(pdfcraft_render::RenderRequest { page, scale: scale as f32, ..Default::default() });
    if out.error.is_some() || out.width == 0 || out.height == 0 {
        return None;
    }
    let (iw, ih) = (out.width as usize, out.height as usize);
    let (mut px0, mut py0, mut px1, mut py1) = (iw, ih, 0usize, 0usize);
    let mut painted = false;
    for py in 0..ih {
        for px in 0..iw {
            if out.rgba.get((py * iw + px) * 4 + 3).copied().unwrap_or(0) > 8 {
                painted = true;
                px0 = px0.min(px);
                py0 = py0.min(py);
                px1 = px1.max(px);
                py1 = py1.max(py);
            }
        }
    }
    if !painted {
        return None;
    }
    // Covered pixels (top-left origin) → display points (bottom-left origin, y up).
    let s = iw as f64 / dw;
    let (u0, u1) = (px0 as f64 / s, (px1 + 1) as f64 / s);
    let (v0, v1) = (dh - (py1 + 1) as f64 / s, dh - py0 as f64 / s);
    // Display space → the page's user space.
    let m = pdfcraft_model::view_matrix_for(turn, bbox);
    let to_user = |u: f64, v: f64| (m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5]);
    let (ax, ay) = to_user(u0, v0);
    let (bx, by) = to_user(u1, v1);
    let rect = [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)];
    // A box as large as the page (or larger) cuts nothing: keep the page as it is.
    let covers = rect[0] <= bbox[0] + 0.5 && rect[1] <= bbox[1] + 0.5 && rect[2] >= bbox[2] - 0.5 && rect[3] >= bbox[3] - 0.5;
    (rect.iter().all(|v| v.is_finite()) && rect[2] > rect[0] && rect[3] > rect[1] && !covers).then_some(rect)
}

/// `bytes` (a PDF) with `page`'s own opaque white backdrop turned off, written out: what a
/// preview of a transparent stamp is drawn from, so it shows what the import makes.
pub fn page_without_backdrop(bytes: &[u8], page: usize) -> Option<Vec<u8>> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes.to_vec())).ok()?;
    if !pdfcraft_edit::drop_backdrop(&mut doc, page).ok()? {
        return None;
    }
    pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).ok()
}

/// `bytes` (a PDF) as a stamp imports it: the page's own white backdrop dropped and its crop box
/// cut down to the artwork, written out. `None` when neither applies, so a caller keeps the file.
pub fn page_as_stamp_source(bytes: &[u8], page: usize) -> Option<Vec<u8>> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes.to_vec())).ok()?;
    let mut changed = pdfcraft_edit::drop_backdrop(&mut doc, page).ok()?;
    if let Some(box_of) = artwork_box(&doc, page)
        && let Some(p) = pdfcraft_model::page_at(&doc, page)
    {
        doc.update_dict(p.obj, |d| d.set(b"CropBox".to_vec(), Object::Array(box_of.iter().map(|v| Object::Real(*v)).collect()))).ok()?;
        changed = true;
    }
    changed.then(|| pdfcraft_cos::write_full(&doc, &pdfcraft_cos::SaveOptions::default()).ok()).flatten()
}

/// A 3D model's poster: the picture in `file` brought into `doc` and fitted inside `rect`
/// (user space), keeping its shape, and centred. It is drawn in user space and not counter-rotated
/// (unlike a stamp), so on a page with `/Rotate` it turns with the page, as the model does.
pub(crate) fn model_poster(doc: &mut pdfcraft_cos::Document, rect: [f64; 4], file: &MarkFile) -> Result<pdfcraft_annot::PosterPicture, EditError> {
    let src = mark_source(doc, file, false, false)?;
    let (sw, sh) = src.size;
    if !(sw.is_finite() && sh.is_finite() && sw > 0.0 && sh > 0.0) {
        return Err(EditError::Source(format!("{}: the poster has no area", file.name)));
    }
    Ok(pdfcraft_annot::PosterPicture { xobject: src.xobject, image: src.image, size: (sw, sh), at: fit_picture(rect, sw, sh) })
}

/// The dimensions of an image from its bytes (JPEG, PNG, TIFF), without decoding the full raster.
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match craft_image_codecs::detect(bytes)? {
        craft_image_codecs::Format::Tiff => {
            let info = craft_image_codecs::tiff_info(bytes).ok()?;
            let page = info.default_page().and_then(|i| info.pages.get(i))?;
            let (w, h) = (page.width, page.height);
            if (5..=8).contains(&craft_image_codecs::tiff_orientation(bytes)) { Some((h, w)) } else { Some((w, h)) }
        }
        craft_image_codecs::Format::Png => {
            if bytes.get(12..16)? != b"IHDR" {
                return None;
            }
            let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
            let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
            (w > 0 && h > 0).then_some((w, h))
        }
        craft_image_codecs::Format::Jpeg => {
            let (w, h) = pdfcraft_xfa::image::size(bytes)?;
            if (5..=8).contains(&pdfcraft_create::jpeg_exif_orientation(bytes)) { Some((h, w)) } else { Some((w, h)) }
        }
        _ => craft_image_codecs::probe_size(bytes).ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone_jpeg(w: u32, h: u32, orientation: u8) -> Vec<u8> {
        let img = craft_image_codecs::Image::from_u8(w, h, craft_image_codecs::ChannelLayout::Rgb, [20u8; 3].repeat((w * h) as usize)).unwrap();
        let jpeg = craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
        let mut exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend_from_slice(&[orientation, 0, 0, 0, 0, 0, 0, 0]);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xff, 0xe1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn jpeg_exif_orientation_swaps_dimensions_for_quarter_turns() {
        let turned_6 = phone_jpeg(60, 20, 6);
        assert_eq!(image_dimensions(&turned_6), Some((20, 60)));

        let turned_8 = phone_jpeg(60, 20, 8);
        assert_eq!(image_dimensions(&turned_8), Some((20, 60)));

        let upright_1 = phone_jpeg(60, 20, 1);
        assert_eq!(image_dimensions(&upright_1), Some((60, 20)));
    }

    #[test]
    fn invalid_inputs_return_none() {
        assert_eq!(image_dimensions(&[]), None);
        assert_eq!(image_dimensions(b"not an image"), None);
    }
}
