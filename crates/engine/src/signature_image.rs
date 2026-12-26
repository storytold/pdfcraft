//! Local image signatures, shared by Fill & Sign and its automation tool.

use std::io::Read;
use std::sync::Arc;

use image::DynamicImage;
use pdfcraft_render::PageInfo;

use crate::{Document, Edit, MarkFile, guard};

/// Read-only layers for interactive movement: the page without this signature, and its image.
/// Preparing them never changes the working bytes, dirty flag or undo history.
pub struct ImageSignaturePreview {
    pub image: SignatureImage,
    pub opacity: f32,
    /// The page `/Rotate` the picture is drawn turned back by (see [`pdfcraft_annot::picture_rotation`]).
    pub turn: i64,
    page: usize,
    bytes: Arc<Vec<u8>>,
    config: pdfcraft_render::RenderConfig,
}

impl ImageSignaturePreview {
    /// One background worker; the UI reuses its page texture throughout a gesture.
    pub fn renderer(&self) -> pdfcraft_render::RenderPool {
        pdfcraft_render::RenderPool::new(self.bytes.clone(), 1, self.config.clone())
    }

    /// Synchronous counterpart for automation, with the renderer's normal pixel limits.
    pub fn render_background(&self, scale: f32) -> Result<pdfcraft_render::RenderedPage, String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("preview scale must be finite and positive".into());
        }
        guard(|| {
            let mut renderer = pdfcraft_render::PageRenderer::new(self.bytes.clone(), self.config.clone());
            let out = renderer.render(pdfcraft_render::RenderRequest { page: self.page, scale, ..Default::default() });
            if let Some(e) = &out.error {
                return Err(e.clone());
            }
            Ok(out)
        })?
    }
}

impl Document {
    /// Prepare the actual embedded signature, including alpha, and an independent background.
    /// A cheap COS clone excludes only this annotation; other page content remains visible.
    pub fn image_signature_preview(&self, page: usize, index: usize) -> Result<Option<ImageSignaturePreview>, String> {
        guard(|| {
            let editor = self.editor.as_ref().ok_or("the document can't be read")?;
            let Some(picture) = pdfcraft_annot::signature_image(&editor.cos, page, index).map_err(|e| e.to_string())? else { return Ok(None) };
            let obj = editor.cos.get(picture);
            let pdfcraft_cos::Object::Stream(s) = &*obj else { return Err("the signature image is damaged".into()) };
            let (w, h) = (s.dict.int(b"Width").unwrap_or(0), s.dict.int(b"Height").unwrap_or(0));
            if w <= 0 || h <= 0 || w > i64::from(MAX_SIDE) || h > i64::from(MAX_SIDE) || w.saturating_mul(h) > MAX_PIXELS as i64 {
                return Err(SignatureImageError::PlacedSize.to_string());
            }
            // Decoded within an allowance sized for the small picture a signature is, not the
            // document's: a stream that inflates past it is refused before it is held whole.
            let (_, bytes) =
                pdfcraft_create::image_file_within(&editor.cos, picture, &mut pdfcraft_cos::ImageBudget::with_work(SIGNATURE_IMAGE_WORK))?;
            let image = SignatureImage::from_bytes(&bytes).map_err(|e| e.to_string())?;
            let opacity =
                pdfcraft_annot::props(&editor.cos, page, index).map(|p| p.opacity).filter(|v| v.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0) as f32;
            let turn = pdfcraft_annot::picture_rotation(&editor.cos, page, index).map_err(|e| e.to_string())?;
            let mut cos = editor.cos.clone();
            pdfcraft_annot::lift_annotation(&mut cos, page, index).map_err(|e| e.to_string())?;
            let bytes = Arc::new(pdfcraft_cos::write_incremental(&cos, &pdfcraft_cos::SaveOptions::default()).map_err(|e| e.to_string())?);
            Ok(Some(ImageSignaturePreview { image, opacity, turn, page, bytes, config: self.config.clone() }))
        })?
    }
}

/// The user-space box `width` x `height` points as displayed on a page turned by `rotation` (its
/// `/Rotate`), with its left edge at `at` (a user-space point) and vertically centred on it. On a
/// quarter-turned page it is `height` wide and `width` tall in user space. `None` for a non-finite
/// point.
pub fn upright_box(rotation: i64, at: [f64; 2], width: f64, height: f64) -> Option<[f64; 4]> {
    if !at.iter().chain(&[width, height]).all(|v| v.is_finite()) {
        return None;
    }
    // Right and up as displayed, as user-space vectors: the page's view matrix without its offset.
    let [a, b, c, d, ..] = pdfcraft_model::view_matrix_for(rotation, [0.0; 4]);
    let (right, up) = ([a * width, b * width], [c * height / 2.0, d * height / 2.0]);
    Some([
        at[0] + right[0].min(0.0) - up[0].abs(),
        at[1] + right[1].min(0.0) - up[1].abs(),
        at[0] + right[0].max(0.0) + up[0].abs(),
        at[1] + right[1].max(0.0) + up[1].abs(),
    ])
}

/// Saved signatures live in settings, so both source and normalized PNG are bounded.
pub const MAX_SIGNATURE_IMAGE_BYTES: usize = 4 << 20;
const MAX_PIXELS: u64 = 4 << 20;
/// Steps of decoding the signature's picture may take: every stage of its filters, for a
/// picture of at most [`MAX_PIXELS`] samples, fits in it many times over.
const SIGNATURE_IMAGE_WORK: u64 = 1 << 28;
const MAX_SIDE: u32 = 4096;
/// Larger sources (scans, phone photos) are decoded within these bounds, then scaled down.
const MAX_SOURCE_SIDE: u32 = 8192;
const MAX_SOURCE_PIXELS: u64 = 32 << 20;

#[derive(Debug, thiserror::Error)]
pub enum SignatureImageError {
    #[error("Choose a PNG, JPEG or SVG image.")]
    Format,
    #[error("Choose an image smaller than 4 MiB and 32 megapixels (at most 8192 pixels per side).")]
    Size,
    /// An image already in the document, which was stored at 4 megapixels or less when placed.
    #[error("This signature image is larger than 4 megapixels (or 4096 pixels per side), so it can't be previewed.")]
    PlacedSize,
    #[error("Couldn't read the signature image: {0}")]
    Read(#[from] std::io::Error),
    #[error("Couldn't decode the signature image: {0}")]
    Decode(String),
}

/// A validated image, normalized to PNG without source paths or metadata. Alpha is preserved.
#[derive(Clone, Debug, PartialEq)]
pub struct SignatureImage {
    bytes: Arc<Vec<u8>>,
    rgba: Arc<Vec<u8>>,
    size: [usize; 2],
}

/// Decode an imported PNG or JPEG within the source limits (file size, 32 megapixels, 8192 pixels
/// per side, bounded allocation), upright per its EXIF orientation and scaled down to at most
/// 4 megapixels and 4096 pixels per side. Shared by image signatures and scanned photos.
pub(crate) fn decode_source(bytes: &[u8]) -> Result<DynamicImage, SignatureImageError> {
    if bytes.len() > MAX_SIGNATURE_IMAGE_BYTES {
        return Err(SignatureImageError::Size);
    }
    let format = craft_image_codecs::detect(bytes).ok_or(SignatureImageError::Format)?;
    if !matches!(format, craft_image_codecs::Format::Png | craft_image_codecs::Format::Jpeg) {
        return Err(SignatureImageError::Format);
    }
    let opts = craft_image_codecs::DecodeOptions {
        keep_orientation: false,
        limits: craft_image_codecs::Limits {
            max_width: MAX_SOURCE_SIDE,
            max_height: MAX_SOURCE_SIDE,
            max_pixels: MAX_SOURCE_PIXELS,
            max_alloc: MAX_SOURCE_PIXELS * 4,
        },
    };
    let decoded = craft_image_codecs::decode_as_with(format, bytes, &opts).map_err(|e| match e {
        craft_image_codecs::CodecError::LimitExceeded(_) => SignatureImageError::Size,
        other => SignatureImageError::Decode(other.to_string()),
    })?;
    let (dw, dh) = (decoded.width(), decoded.height());
    if dw == 0 || dh == 0 || u64::from(dw) * u64::from(dh) > MAX_SOURCE_PIXELS {
        return Err(SignatureImageError::Size);
    }
    let raw = decoded.to_rgba8();
    let mut image = DynamicImage::ImageRgba8(image::RgbaImage::from_raw(dw, dh, raw).ok_or(SignatureImageError::Size)?);
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let scale = (f64::from(MAX_SIDE) / w.max(h)).min((MAX_PIXELS as f64 / (w * h)).sqrt());
    if scale < 1.0 {
        let (nw, nh) = (((w * scale) as u32).max(1), ((h * scale) as u32).max(1));
        // `thumbnail` resamples in one integer pass, without the large float buffers `resize` keeps.
        image = image.thumbnail(nw, nh);
    }
    Ok(image)
}

fn encode_png(w: u32, h: u32, raw: Vec<u8>) -> Result<(Vec<u8>, Vec<u8>), SignatureImageError> {
    let img = craft_image_codecs::Image::from_u8(w, h, craft_image_codecs::ChannelLayout::Rgba, raw.clone())
        .map_err(|e| SignatureImageError::Decode(e.to_string()))?;
    let bytes = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default())
        .map_err(|e| SignatureImageError::Decode(e.to_string()))?;
    if bytes.len() > MAX_SIGNATURE_IMAGE_BYTES {
        return Err(SignatureImageError::Size);
    }
    Ok((bytes, raw))
}

impl SignatureImage {
    /// Read at most the file limit plus one byte, even if the file grows while being read.
    pub fn read(reader: impl Read) -> Result<Self, SignatureImageError> {
        let mut bytes = Vec::new();
        reader.take(MAX_SIGNATURE_IMAGE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SignatureImageError> {
        // The short sniff can end inside a long XML prolog. Let the bounded SVG parser
        // check the root of XML input, even when it lies beyond the sniff window.
        let xml = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).trim_ascii_start();
        if xml.starts_with(b"<") {
            return Self::from_svg(bytes);
        }
        let image = decode_source(bytes)?;
        let rgba = image.into_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let (bytes, raw) = encode_png(rgba.width(), rgba.height(), rgba.into_raw())?;
        Ok(Self { bytes: Arc::new(bytes), rgba: Arc::new(raw), size })
    }

    /// Render vector artwork on transparent paper, without loading external resources or fonts.
    pub fn from_svg(bytes: &[u8]) -> Result<Self, SignatureImageError> {
        use craft_svg::tree::{self, Limits, draw, usvg};
        use std::sync::atomic::{AtomicBool, Ordering};
        if bytes.len() > MAX_SIGNATURE_IMAGE_BYTES {
            return Err(SignatureImageError::Size);
        }
        let limits =
            Limits { bytes: MAX_SIGNATURE_IMAGE_BYTES, tree_depth: 24, depth: 24, xml_nodes: 20_000, allow_dtd: false, ..Default::default() };
        let text = tree::text(bytes, &limits).map_err(|e| SignatureImageError::Decode(e.to_string()))?;
        let checked = tree::preflight(&text, &limits).map_err(|e| SignatureImageError::Decode(e.to_string()))?;
        if !checked.unsupported_elements().is_empty() {
            return Err(SignatureImageError::Decode("Use an SVG drawing with text converted to outlines and no scripts or animation.".into()));
        }
        let image = Arc::new(AtomicBool::new(false));
        let external = image.clone();
        let embedded = image.clone();
        let options = usvg::Options {
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(move |_, _| {
                    external.store(true, Ordering::Relaxed);
                    None
                }),
                resolve_data: Box::new(move |_, _, _| {
                    embedded.store(true, Ordering::Relaxed);
                    None
                }),
            },
            ..Default::default()
        };
        let tree = checked.parse(&options).map_err(|e| SignatureImageError::Decode(e.to_string()))?;
        if image.load(Ordering::Relaxed) {
            return Err(SignatureImageError::Decode("Use an SVG drawing without linked or embedded images.".into()));
        }
        let (w, h) = (tree.size().width(), tree.size().height());
        let scale = 2048.0 / w.max(h);
        if !scale.is_finite() || scale <= 0.0 || w.min(h) * scale < 1.0 {
            return Err(SignatureImageError::Size);
        }
        let (width, height) = ((w * scale).round() as u32, (h * scale).round() as u32);
        let transform = usvg::Transform::from_scale(scale, scale);
        let pixmap = draw::render(&tree, transform, width, height, 0, 64 << 20).map_err(|e| SignatureImageError::Decode(e.message))?;
        let mut rgba = Vec::with_capacity(pixmap.data().len());
        for pixel in pixmap.pixels() {
            let c = pixel.demultiply();
            rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
        if !rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
            return Err(SignatureImageError::Decode("The SVG drawing is empty.".into()));
        }
        Self::from_rgba(width, height, rgba)
    }

    /// An image from straight RGBA pixels, within the same side and pixel limits as a decoded
    /// file. A pixel buffer of another length is refused.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, SignatureImageError> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(SignatureImageError::Size);
        }
        let (bytes, raw) = encode_png(width, height, rgba)?;
        Ok(Self { bytes: Arc::new(bytes), rgba: Arc::new(raw), size: [width as usize, height as usize] })
    }

    pub fn bytes(&self) -> &Arc<Vec<u8>> {
        &self.bytes
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn size(&self) -> [usize; 2] {
        self.size
    }

    /// This image as the graphic of a visible digital signature.
    pub fn graphic(&self) -> pdfcraft_sign::Graphic {
        // Sides are at most 4096 pixels; 0 would be refused by the signer, never drawn.
        let side = |v: usize| u32::try_from(v).unwrap_or(0);
        pdfcraft_sign::Graphic::Image { width: side(self.size[0]), height: side(self.size[1]), rgba: self.rgba.clone() }
    }

    /// The user-space box for the image with its left edge at `at` (a user-space point on `page`),
    /// vertically centered, with the same 150 pt width cap as typed names. Left and centered are
    /// as displayed: on a page with `/Rotate` the box runs along the turned page's axes.
    pub fn rect(&self, page: &PageInfo, at: [f64; 2], initials: bool) -> Option<[f64; 4]> {
        image_signature_box(self.size, page, at, initials)
    }

    pub fn edit(&self, page: usize, info: &PageInfo, at: [f64; 2], initials: bool, author: &str) -> Option<Edit> {
        let rect = self.rect(info, at, initials)?;
        let label = if initials { "Add initials" } else { "Add signature" };
        Some(Edit::Batch {
            label: label.into(),
            edits: vec![Edit::AddCustomStamp {
                page,
                rect,
                name: if initials { "Initials" } else { "Signature" }.into(),
                file: MarkFile { name: "signature.png".into(), bytes: self.bytes.clone(), page: 0 },
                author: author.into(),
                line: None,
            }],
        })
    }
}

/// The user-space box for an image of `size` pixels with its left edge at `at` on `page`,
/// vertically centered, with the 150 pt width cap of typed names. Left and centered are as
/// displayed: on a page with `/Rotate` the box runs along the turned page's axes. `None` for a
/// non-finite point. One rule for the placed image and the ghost that follows the pointer.
pub fn image_signature_box(size: [usize; 2], page: &PageInfo, at: [f64; 2], initials: bool) -> Option<[f64; 4]> {
    if !at.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [w, h] = size;
    let scale = (150.0 / w as f64).min(if initials { 24.0 } else { 32.0 } / h as f64);
    upright_box(i64::from(page.rotation), at, w as f64 * scale, h as f64 * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 300 x 400 page shown turned `rotation` degrees clockwise.
    fn page(rotation: u16) -> PageInfo {
        let (width, height) = if rotation.is_multiple_of(180) { (300.0, 400.0) } else { (400.0, 300.0) };
        PageInfo { width, height, label: String::new(), crop: [0.0, 0.0, 300.0, 400.0], rotation }
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img =
            craft_image_codecs::Image::from_u8(w, h, craft_image_codecs::ChannelLayout::Rgba, [40u8, 60, 80, 128].repeat((w * h) as usize)).unwrap();
        craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
    }

    #[test]
    fn svg_signatures_can_have_a_long_leading_comment() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20"><rect width="80" height="20"/></svg>"#;
        let with_comment = format!("<!--{}-->{svg}", " ".repeat(8192));
        assert_eq!(SignatureImage::from_bytes(with_comment.as_bytes()).unwrap(), SignatureImage::from_bytes(svg.as_bytes()).unwrap());
    }

    #[test]
    fn svg_signatures_preserve_aspect_and_straight_alpha() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 20">
        <path d="M10 5 H70 V15 H10 Z" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
        let image = SignatureImage::from_bytes(svg).unwrap();
        let [w, h] = image.size();
        assert_eq!(w, h * 4);
        assert_eq!(image.rgba()[3], 0);
        let center = 4 * (w * (h / 2) + w / 2);
        let red = &image.rgba()[center..center + 4];
        assert!(red[0] > 240 && red[3] > 100 && red[3] < 160, "{red:?}");
        assert_eq!(SignatureImage::from_bytes(image.bytes()).unwrap(), image);
        for body in [r#"<image href="missing.png" width="10" height="10"/>"#, "<text>name</text>", "<script/>", ""] {
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20">{body}</svg>"#);
            assert!(SignatureImage::from_bytes(svg.as_bytes()).is_err(), "{body}");
        }
    }

    #[test]
    fn image_signatures_preserve_alpha_and_fit_the_signature_box() {
        let image = SignatureImage::from_bytes(&png(400, 40)).unwrap();
        assert_eq!(image.size(), [400, 40]);
        assert_eq!(&image.rgba()[..4], &[40, 60, 80, 128]);
        let Edit::Batch { edits, .. } = image.edit(0, &page(0), [20.0, 100.0], false, "Ada").unwrap() else { panic!() };
        let Edit::AddCustomStamp { rect, .. } = &edits[0] else { panic!() };
        assert_eq!(*rect, [20.0, 92.5, 170.0, 107.5]);
        assert!(image.edit(0, &page(0), [f64::NAN, 0.0], false, "").is_none());
        assert_eq!(SignatureImage::from_bytes(image.bytes()).unwrap(), image);
    }

    #[test]
    fn invalid_and_oversized_signature_images_are_rejected() {
        assert!(SignatureImage::from_bytes(b"not an image").is_err());
        assert!(SignatureImage::from_bytes(b"\x89PNG\r\n\x1a\ntruncated").is_err());
        assert!(SignatureImage::from_bytes(&vec![0; MAX_SIGNATURE_IMAGE_BYTES + 1]).is_err());
        assert!(matches!(SignatureImage::from_bytes(&png(8193, 1)), Err(SignatureImageError::Size)));
        assert!(matches!(SignatureImage::from_bytes(&png(8192, 4097)), Err(SignatureImageError::Size)));
        assert!(SignatureImage::read(std::io::repeat(0)).is_err());
        assert!(matches!(SignatureImage::from_bytes(b"GIF89a\x02\0\x02\0"), Err(SignatureImageError::Format)));
    }

    /// #1075: a 6025 x 2506 scan is scaled down to fit 4096 per side and 4 megapixels.
    #[test]
    fn large_signature_images_are_scaled_down() {
        let image = SignatureImage::from_bytes(&png(6025, 2506)).unwrap();
        let [w, h] = image.size();
        assert!(w <= 4096 && (w * h) as u64 <= MAX_PIXELS, "{w} x {h}");
        assert!((w as f64 / h as f64 - 6025.0 / 2506.0).abs() < 0.01, "{w} x {h}");
        assert_eq!(SignatureImage::from_bytes(&png(4096, 1)).unwrap().size(), [4096, 1]);
        assert_eq!(SignatureImage::from_bytes(&png(8192, 1)).unwrap().size(), [4096, 1]);
    }

    #[test]
    fn jpeg_signatures_are_normalized_to_png() {
        let img = craft_image_codecs::Image::from_u8(60, 20, craft_image_codecs::ChannelLayout::Rgb, [20u8; 3].repeat(1200)).unwrap();
        let jpeg = craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
        let image = SignatureImage::from_bytes(&jpeg).unwrap();
        assert_eq!(image.size(), [60, 20]);
        assert!(image.bytes().starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(image.rgba().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn jpeg_signature_orientation_is_applied_before_preview_and_embedding() {
        let img = craft_image_codecs::Image::from_u8(60, 20, craft_image_codecs::ChannelLayout::Rgb, [20u8; 3].repeat(1200)).unwrap();
        let jpeg = craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &craft_image_codecs::EncodeOptions::default()).unwrap();
        // Synthetic EXIF IFD with Orientation=6 (90 degrees clockwise).
        let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut rotated = jpeg[..2].to_vec();
        rotated.extend_from_slice(&[0xff, 0xe1]);
        rotated.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        rotated.extend_from_slice(exif);
        rotated.extend_from_slice(&jpeg[2..]);
        let image = SignatureImage::from_bytes(&rotated).unwrap();
        assert_eq!(image.size(), [20, 60]);
        assert_eq!(SignatureImage::from_bytes(image.bytes()).unwrap().size(), [20, 60]);
        assert!(!image.bytes().windows(4).any(|w| w == b"Exif"));
    }

    #[test]
    fn very_wide_image_signatures_keep_the_requested_rectangle() {
        let image = SignatureImage::from_bytes(&png(3000, 10)).unwrap();
        let mut session = crate::Session::new();
        let blank = session.create_blank(300.0, 400.0, 1).unwrap();
        let id = session.open_new("form.pdf", blank).unwrap();
        session.apply(id, image.edit(0, &page(0), [20.0, 100.0], false, "Ada").unwrap()).unwrap();
        let a = &session.get(id).unwrap().info.annotations[0];
        assert_eq!(a.rect, [20.0, 99.75, 170.0, 100.25]);
    }

    #[test]
    fn embedded_signature_preview_preserves_alpha_without_editing_the_document() {
        let image = SignatureImage::from_bytes(&png(120, 40)).unwrap();
        let mut session = crate::Session::new();
        let blank = session.create_blank(300.0, 400.0, 1).unwrap();
        let id = session.open_new("form.pdf", blank).unwrap();
        session.apply(id, image.edit(0, &page(0), [20.0, 100.0], false, "Ada").unwrap()).unwrap();
        let doc = session.get(id).unwrap();
        let bytes = doc.bytes.clone();
        let generation = doc.edit_generation();
        let preview = doc.image_signature_preview(0, 0).unwrap().unwrap();
        assert_eq!(preview.image.rgba(), image.rgba());
        let background = preview.render_background(1.0).unwrap();
        assert!(background.rgba.as_chunks::<4>().0.iter().all(|p| *p == [255, 255, 255, 255]));
        assert!(Arc::ptr_eq(&bytes, &doc.bytes));
        assert_eq!(doc.edit_generation(), generation);
        assert_eq!(doc.can_undo(), Some("Add signature"));
        assert!(doc.image_signature_preview(0, 1).is_err());
        assert!(preview.render_background(0.0).is_err());
    }

    #[test]
    fn oversized_embedded_signature_preview_is_rejected_before_decoding() {
        let image = SignatureImage::from_bytes(&png(120, 40)).unwrap();
        let mut session = crate::Session::new();
        let blank = session.create_blank(300.0, 400.0, 1).unwrap();
        let id = session.open_new("form.pdf", blank).unwrap();
        session.apply(id, image.edit(0, &page(0), [20.0, 100.0], false, "Ada").unwrap()).unwrap();
        let doc = session.doc_mut(id).unwrap();
        let cos = &mut doc.editor.as_mut().unwrap().cos;
        let picture = pdfcraft_annot::signature_image(cos, 0, 0).unwrap().unwrap();
        let pdfcraft_cos::Object::Stream(mut stream) = (*cos.get(picture)).clone() else { panic!() };
        stream.dict.set(b"Width".to_vec(), pdfcraft_cos::Object::Int(i64::MAX));
        cos.set(picture, pdfcraft_cos::Object::Stream(stream));
        let error = doc.image_signature_preview(0, 0).err().unwrap();
        assert_eq!(error, SignatureImageError::PlacedSize.to_string());
    }

    /// "Left edge at the point, centered vertically" is as displayed: on a turned page the box
    /// is another one in user space. The image is 64 x 32 pt; the displayed point is (60, 100).
    #[test]
    fn the_signature_box_is_laid_out_as_displayed_on_turned_pages() {
        let image = SignatureImage::from_bytes(&png(80, 40)).unwrap();
        for (rotation, at, want) in [
            (0, [60.0, 300.0], [60.0, 284.0, 124.0, 316.0]),
            (90, [100.0, 60.0], [84.0, 60.0, 116.0, 124.0]),
            (180, [240.0, 100.0], [176.0, 84.0, 240.0, 116.0]),
            (270, [200.0, 340.0], [184.0, 276.0, 216.0, 340.0]),
        ] {
            let rect = image.rect(&page(rotation), at, false).unwrap();
            assert!(rect.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.01), "{rotation}: {rect:?}, want {want:?}");
        }
    }

    #[test]
    fn rgba_images_keep_their_pixels_and_the_ghost_box_is_the_placed_box() {
        let rgba = [40u8, 60, 80, 128].repeat(400 * 40);
        let image = SignatureImage::from_rgba(400, 40, rgba.clone()).unwrap();
        assert_eq!(image.size(), [400, 40]);
        assert_eq!(image.rgba(), &rgba[..]);
        assert_eq!(image_signature_box([400, 40], &page(0), [20.0, 100.0], false), Some([20.0, 92.5, 170.0, 107.5]));
        assert_eq!(image_signature_box([400, 40], &page(0), [f64::NAN, 0.0], false), None);
        assert!(SignatureImage::from_rgba(400, 40, vec![0; 7]).is_err());
        assert!(SignatureImage::from_rgba(0, 40, Vec::new()).is_err());
    }
}
