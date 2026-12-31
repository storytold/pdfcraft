//! Export a PDF ▸ Image ▸ Export all images, and Edit ▸ Save image as: the images that pages
//! use, as files. JPEG images are written unchanged; other images, and JPEG images with
//! transparency or with CMYK samples a viewer would read inverted, are decoded and written as PNG with their soft mask, stencil mask or colour
//! key as alpha. Images PdfCraft can't decode yet (JPEG 2000, separations) are
//! reported, never silently left out.

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ImageBudget, MAX_DECODED, ObjRef, Object, Stream};
use pdfcraft_filters::FilterError;

/// One image, ready to write.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedImage {
    /// 0-based page the image was first found on.
    pub page: usize,
    pub object: ObjRef,
    pub width: u32,
    pub height: u32,
    /// "jpg" or "png".
    pub extension: &'static str,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageExport {
    pub images: Vec<ExtractedImage>,
    /// Images left out: (page, object, why).
    pub skipped: Vec<(usize, ObjRef, String)>,
}

/// Images larger than this many pixels are skipped (memory).
const MAX_PIXELS: u64 = 100_000_000;

/// Resolves an integer entry from `d`, following indirect references.
fn dict_int(doc: &Document, d: &Dict, key: &[u8]) -> Option<i64> {
    d.get(key).and_then(|v| doc.resolve(v).as_int())
}

/// Resolves a name entry from `d`, following indirect references.
fn dict_name(doc: &Document, d: &Dict, key: &[u8]) -> Option<Vec<u8>> {
    d.get(key).and_then(|v| doc.resolve(v).as_name().map(<[u8]>::to_vec))
}

/// What one export may hold of the files it makes: they are all in memory until it ends, and a file
/// of a few KB can make gigabytes of PNG. Images past it are left out, with the reason.
const MAX_EXPORT_BYTES: usize = 2 << 30;

/// What an export of a file of `file_bytes` may hold: twice the file if that is more than
/// [`MAX_EXPORT_BYTES`], so that a file of large images is exported whole.
pub(crate) fn export_bytes(file_bytes: usize) -> usize {
    MAX_EXPORT_BYTES.max(file_bytes.saturating_mul(2))
}

/// The images of `pages` (0-based; each image once, on the first page using it), skipping
/// those with fewer than `min_side` pixels on their shorter side.
pub fn extract_images(doc: &Document, pages: &[usize], min_side: u32) -> ImageExport {
    extract_images_within(doc, pages, min_side, &mut ImageBudget::new(doc), export_bytes(doc.bytes().len()))
}

/// [`extract_images`] within `budget`, and holding `max_bytes` of files. An image past either is
/// left out, with the reason.
pub(crate) fn extract_images_within(doc: &Document, pages: &[usize], min_side: u32, budget: &mut ImageBudget, max_bytes: usize) -> ImageExport {
    let all = pdfcraft_model::pages(doc);
    let mut out = ImageExport::default();
    let mut seen = HashSet::new();
    let mut masks = Masks::default();
    let mut held = 0usize;
    for &p in pages {
        let Some(page) = all.get(p) else { continue };
        let mut refs = Vec::new();
        if let Some(res) = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()) {
            collect(doc, &res, 0, &mut HashSet::new(), &mut refs);
        }
        for r in refs {
            if !seen.insert(r) {
                continue;
            }
            let obj = doc.get(r);
            let Object::Stream(s) = &*obj else { continue };
            let s = sized(doc, s);
            let (w, h) = (s.dict.int(b"Width").unwrap_or(0), s.dict.int(b"Height").unwrap_or(0));
            if w <= 0 || h <= 0 {
                // Not written, so listed: no image is left out without a reason.
                out.skipped.push((p, r, "the image has no size".into()));
                continue;
            }
            if (w.min(h) as u64) < min_side as u64 {
                continue;
            }
            if held >= max_bytes {
                out.skipped.push((p, r, "more images than one export can hold".into()));
                continue;
            }
            match image(doc, &s, budget, &mut masks, None) {
                Ok((extension, data)) => {
                    held = held.saturating_add(data.len());
                    out.images.push(ExtractedImage { page: p, object: r, width: w as u32, height: h as u32, extension, data });
                }
                Err(why) => out.skipped.push((p, r, why)),
            }
        }
    }
    out
}

/// A placement in a content stream has no object number. Distinguish a limit
/// from unreadable data just as the Office exporter does for image XObjects.
#[derive(Debug)]
pub enum InlineError {
    Limit,
    Unreadable,
}

/// Encode a parsed BI operator without adding any objects to the PDF.
/// The existing sample decoder understands abbreviated filters and device spaces.
pub fn inline_image_file(
    doc: &Document,
    resources: &Dict,
    params: &Dict,
    data: &[u8],
    fill: [f64; 3],
    budget: &mut ImageBudget,
) -> Result<(&'static str, Vec<u8>), InlineError> {
    use InlineError::{Limit, Unreadable};

    if params.get(b"Filter").or_else(|| params.get(b"F")).and_then(Object::as_array).is_some_and(|a| a.len() > pdfcraft_filters::MAX_CHAIN) {
        return Err(Limit);
    }
    let mut dict = Dict::new();
    let mut cs = None;
    for (short, key) in [
        ("W", "Width"),
        ("H", "Height"),
        ("BPC", "BitsPerComponent"),
        ("CS", "ColorSpace"),
        ("F", "Filter"),
        ("DP", "DecodeParms"),
        ("D", "Decode"),
        ("IM", "ImageMask"),
    ] {
        let long = params.get(key.as_bytes());
        let abbr = params.get(short.as_bytes());
        if let (Some(a), Some(b)) = (long, abbr)
            && a != b
        {
            return Err(Unreadable);
        }
        if key == "ColorSpace" {
            cs = long.or(abbr);
        } else if let Some(value) = long.or(abbr) {
            dict.set(key.as_bytes().to_vec(), value.clone());
        }
    }
    let width = dict.int(b"Width").filter(|n| *n > 0).ok_or(Unreadable)?;
    let height = dict.int(b"Height").filter(|n| *n > 0).ok_or(Unreadable)?;
    let (w, h) = size(width, height).ok_or(Limit)?;
    // At most four unpacked channels, including a stencil's alpha. Bound
    // both the input copy and the working samples before allocating either.
    const MAX_INLINE_BYTES: usize = 64 << 20;
    let pixels = w.checked_mul(h).ok_or(Limit)?;
    if pixels > MAX_INLINE_BYTES / 4 || data.len() > MAX_INLINE_BYTES || !budget.spend(data.len() as u64) {
        return Err(Limit);
    }
    // Keep the resource and its palette out of the temporary stream dictionary:
    // normalizing filters can copy that dictionary again.
    let mut held = None;
    if let Some(name) = cs.and_then(Object::as_name)
        && !matches!(name, b"DeviceGray" | b"G" | b"DeviceRGB" | b"RGB" | b"DeviceCMYK" | b"CMYK")
    {
        let spaces = borrowed(doc, resources.get(b"ColorSpace").ok_or(Unreadable)?, &mut held);
        cs = Some(spaces.as_dict().and_then(|d| d.get(name)).ok_or(Unreadable)?);
    }
    let stencil = matches!(dict.get(b"ImageMask"), Some(Object::Bool(true)));
    let s = Stream::from_raw(dict, data.to_vec());
    let refused = budget.refused();
    let result = if stencil {
        let color = if fill.iter().all(|v| v.is_finite()) { fill } else { [0.0; 3] };
        inline_stencil(doc, &s, budget, w, h, color)
    } else {
        image(doc, &s, budget, &mut Masks::default(), cs)
    };
    result.map_err(|_| if budget.refused() > refused { Limit } else { Unreadable })
}

/// A stencil paints its zero bits in the current fill colour. The other
/// samples stay transparent, even over another picture.
fn inline_stencil(
    doc: &Document,
    s: &Stream,
    budget: &mut ImageBudget,
    w: usize,
    h: usize,
    fill: [f64; 3],
) -> Result<(&'static str, Vec<u8>), String> {
    let ink = match s.dict.get(b"Decode").and_then(Object::as_array).map(Vec::as_slice) {
        None => 0,
        Some([a, b]) if a.as_f64() == Some(0.0) && b.as_f64() == Some(1.0) => 0,
        Some([a, b]) if a.as_f64() == Some(1.0) && b.as_f64() == Some(0.0) => 1,
        _ => return Err("invalid stencil Decode array".into()),
    };
    let bytes = decoded(doc, s, &filters(doc, s)?, budget)?;
    let mut alpha = unpack(&bytes, w, h, 1, 1).ok_or("missing inline stencil samples")?;
    for a in &mut alpha {
        *a = if *a == ink { 255 } else { 0 };
    }
    let rgb = fill.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).repeat(alpha.len());
    png(w as u32, h as u32, &rgb, Some(&alpha)).map(|bytes| ("png", bytes))
}

/// One image XObject as a file: JPEG as is, else PNG ("Save image as").
pub fn image_file(doc: &Document, image: ObjRef) -> Result<(&'static str, Vec<u8>), String> {
    image_file_within(doc, image, &mut ImageBudget::new(doc))
}

/// [`image_file`] within `budget`, for a caller making a file of many images.
pub fn image_file_within(doc: &Document, image: ObjRef, budget: &mut ImageBudget) -> Result<(&'static str, Vec<u8>), String> {
    image_file_reusing(doc, image, budget, &mut Masks::default())
}

/// [`image_file_within`], keeping the masks it has to copy in `masks` for the next image of the
/// same document.
pub fn image_file_reusing(doc: &Document, image: ObjRef, budget: &mut ImageBudget, masks: &mut Masks) -> Result<(&'static str, Vec<u8>), String> {
    match &*doc.get(image) {
        Object::Stream(s) if dict_name(doc, &s.dict, b"Subtype").as_deref() == Some(b"Image") => self::image(doc, s, budget, masks, None),
        _ => Err("not an image".into()),
    }
}

/// `s` with its `/Width` and `/Height` made direct where they are given by reference (ISO 32000-2
/// §7.3.10), so that the size checks here and the decoders, which read them as written, see the
/// image's size. Only an integer is taken from the object referred to; anything else becomes null,
/// as a direct one would be ignored. The image's data is shared, not copied. `s` itself when
/// neither is indirect.
fn sized<'s>(doc: &Document, s: &'s Stream) -> std::borrow::Cow<'s, Stream> {
    let indirect = |key: &[u8]| matches!(s.dict.get(key), Some(Object::Ref(_)));
    if !indirect(b"Width") && !indirect(b"Height") {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut made = s.clone();
    for key in [b"Width".as_slice(), b"Height"] {
        let Some(r @ Object::Ref(_)) = s.dict.get(key) else { continue };
        made.dict.set(key.to_vec(), doc.resolve(r).as_int().map_or(Object::Null, Object::Int));
    }
    std::borrow::Cow::Owned(made)
}

/// The image XObjects reachable from `res`, through form XObjects, in resource order.
fn collect(doc: &Document, res: &Dict, depth: usize, forms: &mut HashSet<ObjRef>, out: &mut Vec<ObjRef>) {
    if depth > 12 {
        return;
    }
    let Some(xobjects) = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()) else { return };
    for (_, v) in xobjects.iter() {
        let Some(r) = v.as_ref() else { continue };
        let obj = doc.get(r);
        let Object::Stream(s) = &*obj else { continue };
        match dict_name(doc, &s.dict, b"Subtype").as_deref() {
            Some(b"Image") => out.push(r),
            Some(b"Form") if forms.insert(r) => {
                if let Some(inner) = s.dict.get(b"Resources").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()) {
                    collect(doc, &inner, depth + 1, forms, out);
                }
            }
            _ => {}
        }
    }
}

/// Resolves the stream's `/Filter` entry into a list of filter names.
fn filters(doc: &Document, s: &Stream) -> Result<Vec<Vec<u8>>, String> {
    let invalid = || "/Filter is not a name or an array of names".to_string();
    match s.dict.get(b"Filter").map(|f| doc.resolve(f)).as_deref() {
        None | Some(Object::Null) => Ok(Vec::new()),
        Some(Object::Name(n)) => Ok(vec![n.to_vec()]),
        // Before anything is resolved or copied for each filter: no decoder takes a longer chain.
        Some(Object::Array(a)) if a.len() > pdfcraft_filters::MAX_CHAIN => {
            Err(format!("/Filter lists more than {} filters", pdfcraft_filters::MAX_CHAIN))
        }
        Some(Object::Array(a)) => a.iter().map(|f| doc.resolve(f).as_name().map(<[u8]>::to_vec)).collect::<Option<Vec<_>>>().ok_or_else(invalid),
        Some(_) => Err(invalid()),
    }
}

/// Rewrites `s` with a direct `/Filter` and optional direct image dimension entries so shared
/// decoders see resolved metadata instead of indirect references.
fn normalized_stream(doc: &Document, s: &Stream, f: &[Vec<u8>], with_image_dims: bool) -> Stream {
    let mut dict = s.dict.clone();
    dict.set(b"Filter".to_vec(), Object::Array(f.iter().cloned().map(Object::Name).collect()));
    if with_image_dims {
        for k in [b"Width".as_slice(), b"Height", b"BitsPerComponent"] {
            if let Some(v) = dict_int(doc, &s.dict, k) {
                dict.set(k.to_vec(), Object::Int(v));
            }
        }
    }
    // `/DecodeParms` is left to `Document::with_direct_parms`, which the decoders go through and
    // which copies only the few small values they read.
    Stream { dict, raw: s.raw.clone() }
}

/// The samples of image `s`, decoded ([`ImageBudget::decode`]): through its filters, with a
/// `/DecodeParms` dictionary given by reference, or as an array's entry, or with numbers inside by
/// reference, read too (a predictor given so would otherwise be lost); a CCITT fax or JBIG2 image
/// through its decoder too, behind other filters as well, a JBIG2 image with its `/JBIG2Globals`.
/// A JBIG2 page has to be the image's size, which the caller checked against the export's limit,
/// before the page is decoded.
fn decoded(doc: &Document, s: &Stream, f: &[Vec<u8>], budget: &mut ImageBudget) -> Result<Vec<u8>, String> {
    let normalized = normalized_stream(doc, s, f, true);
    budget.decode(doc, &normalized, MAX_DECODED).map_err(|e| e.to_string())
}

/// The file for one image: its JPEG data as is, or a PNG. An image with transparency (a soft
/// mask, a stencil `/Mask` or a colour-key `/Mask`) is always a PNG with that transparency as
/// alpha, JPEG images included, so cut-out images keep their transparent background.
fn image(
    doc: &Document,
    s: &Stream,
    budget: &mut ImageBudget,
    masks: &mut Masks,
    inline_cs: Option<&Object>,
) -> Result<(&'static str, Vec<u8>), String> {
    let direct = sized(doc, s);
    let s: &Stream = &direct;
    let f = filters(doc, s)?;
    let jpeg = matches!(f.last().map(Vec::as_slice), Some(b"DCTDecode" | b"DCT"));
    if matches!(f.last().map(Vec::as_slice), Some(b"JPXDecode")) {
        return Err("JPEG 2000 images can't be exported yet".into());
    }
    // Decode only the stages before DCT, within the same work budget as other image filters.
    // The JPEG decoder and as-is export below both need the unwrapped JPEG bytes.
    let jpeg_data = if jpeg && f.len() > 1 {
        let normalized = normalized_stream(doc, s, &f, false);
        let direct = doc.with_direct_parms(&normalized);
        let chain = direct.filters();
        let Some(((pdfcraft_filters::Filter::Dct, _), prefix)) = chain.split_last() else {
            return Err("invalid JPEG filter chain".into());
        };
        std::borrow::Cow::Owned(budget.decode_chain(prefix, &s.raw, MAX_DECODED).map_err(|e| e.to_string())?)
    } else {
        std::borrow::Cow::Borrowed(s.raw.as_ref())
    };
    let as_is = || Ok(("jpg", jpeg_data.to_vec()));
    let (w, h) = (dict_int(doc, &s.dict, b"Width").unwrap_or(0), dict_int(doc, &s.dict, b"Height").unwrap_or(0));
    let Some((w, h)) = size(w, h) else {
        return match () {
            _ if jpeg => as_is(),
            _ if w <= 0 || h <= 0 => Err("the image has no size".into()),
            _ => Err(format!("{w} × {h} is too large to export")),
        };
    };
    let mask = s.dict.get(b"ImageMask").is_some_and(|m| matches!(&*doc.resolve(m), Object::Bool(true)));
    // A stencil mask (`ImageMask true`) has no /SMask or /Mask of its own (8.9.6.2).
    let refused = budget.refused();
    let mut alpha = if mask { None } else { soft_mask(doc, s, w, h, budget, masks).or_else(|| stencil_mask(doc, s, w, h, budget, masks)) };
    // Without its mask the image would come out opaque, showing what the mask hides.
    if budget.refused() > refused {
        return Err(FilterError::Spent.to_string());
    }
    let key = if mask { None } else { colour_key(doc, s) };
    // Keep the existing JPEG and stencil-mask Decode handling separate from lossless colour images.
    let endpoint = |value: Option<&Object>| value.map(|v| doc.resolve(v)).and_then(|v| v.as_f64()).filter(|v| v.is_finite());
    let inverted = (jpeg || mask)
        && s.dict
            .get(b"Decode")
            .map(|d| doc.resolve(d))
            // Both ends have to be finite numbers, as for lossless images, or the default mapping stands.
            .and_then(|d| {
                let a = d.as_array()?;
                Some(endpoint(a.first())? > endpoint(a.get(1))?)
            })
            .unwrap_or(false);
    // In a PDF a CMYK JPEG's samples are ink amounts unless /Decode inverts them, while image
    // viewers read a CMYK JPEG file as inverted (Adobe's convention): as is, it would show as
    // a negative. The space is read once: an indexed one's lookup table is paid for each time.
    let cs = inline_cs.or_else(|| s.dict.get(b"ColorSpace"));
    let read = (jpeg && !inverted).then(|| space(doc, cs, budget, inline_cs.is_some()));
    let as_is_negative = matches!(read, Some(Ok(Space::Cmyk)));
    if jpeg && alpha.is_none() && key.is_none() && !as_is_negative {
        return as_is();
    }
    let mut space = match read {
        _ if mask => Space::Gray,
        Some(read) => read?,
        None => space(doc, cs, budget, inline_cs.is_some())?,
    };
    let (samples, bpc) = if jpeg {
        if !budget.pay_jpeg((w as u64).saturating_mul(h as u64).saturating_mul(space.components() as u64), &jpeg_data) {
            return Err(FilterError::Spent.to_string());
        }
        // Grey, RGB or CMYK samples (YCCK is converted); a JPEG that doesn't decode, or an
        // indexed one (not valid), is written as is, without its transparency.
        let Some((samples, decoded)) = jpeg_samples(&jpeg_data, &space, w, h) else { return as_is() };
        space = decoded;
        (samples, 8)
    } else {
        let data = decoded(doc, s, &f, budget)?;
        let bpc = if mask { 1 } else { dict_int(doc, &s.dict, b"BitsPerComponent").unwrap_or(8) };
        let bpc = match bpc {
            1 => 1,
            2 => 2,
            4 => 4,
            8 => 8,
            16 => 16,
            other => return Err(format!("{other} bits per component isn't supported")),
        };
        (unpack(&data, w, h, space.components(), bpc).ok_or("the image data is shorter than its size says")?, bpc)
    };
    let n = space.components();
    let decode = if jpeg || mask { None } else { decode(doc, s, n) };
    if alpha.is_none() {
        alpha = key.and_then(|k| keyed_alpha(&samples, n, bpc, &k));
    }
    if jpeg && alpha.is_none() && !as_is_negative {
        return as_is();
    }
    let invert = inverted ^ mask; // a stencil mask paints its 0 samples
    // `unpack` keeps only the high byte at 16 bits, so Decode uses an effective maximum of 255 too.
    let max = (1u32 << bpc.min(8)) - 1;
    let mut rgb = Vec::with_capacity(w * h * 3);
    for px in samples.chunks_exact(n) {
        let decoded = |i: usize| {
            decode.as_ref().and_then(|pairs| pairs.get(i)).map(|&[lo, hi]| {
                let t = f64::from(px.get(i).copied().unwrap_or(0)) / f64::from(max);
                // Avoid overflowing hi - lo for finite endpoints with opposite signs.
                (1.0 - t) * lo + t * hi
            })
        };
        let v = |i: usize| {
            if let Some(value) = decoded(i) {
                return (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            let x = (px.get(i).copied().unwrap_or(0) as u32 * 255 / max) as u8;
            if invert { 255 - x } else { x }
        };
        match &space {
            Space::Gray => rgb.extend_from_slice(&[v(0); 3]),
            Space::Rgb => rgb.extend_from_slice(&[v(0), v(1), v(2)]),
            Space::Cmyk => rgb.extend_from_slice(&cmyk(v(0), v(1), v(2), v(3))),
            Space::Indexed(base, hival, table) => {
                // Explicit Decode maps into index units, rounded then clipped (8.6.6.3).
                // Without Decode, retain raw indices rather than normalizing to hival.
                let i = match decoded(0) {
                    Some(value) => value.round().clamp(0.0, f64::from(*hival)) as usize,
                    None => px.first().copied().unwrap_or(0).min(*hival) as usize,
                };
                let k = base.components();
                let e = table.get(i * k..i * k + k).unwrap_or(&[0, 0, 0, 0][..k]);
                rgb.extend_from_slice(&match **base {
                    Space::Gray => [e[0]; 3],
                    Space::Cmyk => cmyk(e[0], e[1], e[2], e[3]),
                    _ => [e[0], e[1], e[2]],
                });
            }
        }
    }
    if let (Some(a), Some(matte)) = (alpha.as_deref(), matte(doc, s, &space)) {
        unpremultiply(&mut rgb, a, matte);
    }
    png(w as u32, h as u32, &rgb, alpha.as_deref()).map(|p| ("png", p))
}

/// The explicit Decode intervals for a lossless colour image (8.9.5.2, Table 90).
///
/// A malformed array (not an array, the wrong length, a non-number or non-finite entry) gives
/// the default mapping, so the image still exports.
fn decode(doc: &Document, s: &Stream, n: usize) -> Option<Vec<[f64; 2]>> {
    let value = doc.resolve(s.dict.get(b"Decode")?);
    let values = value.as_array()?;
    if Some(values.len()) != n.checked_mul(2) {
        return None;
    }
    let endpoint = |value: &Object| doc.resolve(value).as_f64().filter(|v| v.is_finite());
    let mut pairs = Vec::with_capacity(n);
    for [lo, hi] in values.as_chunks::<2>().0 {
        pairs.push([endpoint(lo)?, endpoint(hi)?]);
    }
    Some(pairs)
}

/// Width and height as sizes, when both are positive and the image is at most `MAX_PIXELS`.
fn size(w: i64, h: i64) -> Option<(usize, usize)> {
    let (w, h) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let pixels = (w as u64).checked_mul(h as u64)?;
    (w > 0 && h > 0 && pixels <= MAX_PIXELS).then_some((w, h))
}

#[cfg(test)]
thread_local! {
    /// JPEGs decoded whole, for the tests that keep one from being decoded for nothing.
    pub(crate) static JPEGS_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The size a JPEG's header gives, which is what decoding it goes by, whatever its dictionary
/// says: an image of one pixel can hold a header of 500 megapixels. `None`, as for a JPEG that
/// can't be read, when its metadata would take the decoder quadratic time
/// ([`decodable_metadata`](crate::upright_image::decodable_metadata)).
fn jpeg_size(data: &[u8]) -> Option<(usize, usize)> {
    if !crate::upright_image::decodable_metadata(data) {
        return None;
    }
    let mut size = None;
    let _ = craft_image_codecs::jpeg_probe::walk_jpeg_segments(data, |marker, _span, seg| {
        if craft_image_codecs::jpeg_probe::is_sof_marker(marker) {
            if let Some(&[_, h0, h1, w0, w1, ..]) = seg.get(..5) {
                size = Some((usize::from(u16::from_be_bytes([w0, w1])), usize::from(u16::from_be_bytes([h0, h1]))));
            }
            return Ok(craft_image_codecs::jpeg_probe::JpegVisit::Stop);
        }
        Ok(craft_image_codecs::jpeg_probe::JpegVisit::Continue)
    });
    size
}

/// JPEG `data`, decoded, if its header says it is `w` × `h`.
fn jpeg_of_size(data: &[u8], w: usize, h: usize) -> Option<craft_jpeg::Decoded> {
    if jpeg_size(data)? != (w, h) {
        return None;
    }
    #[cfg(test)]
    JPEGS_DECODED.with(|n| n.set(n.get() + 1));
    let mut limits = craft_jpeg::Limits::default();
    limits.max_pixels = (u64::from(u16::MAX)) * (u64::from(u16::MAX));
    craft_jpeg::decode(data, &limits, None).ok()
}

/// A JPEG's samples (8 bits): grey for a grey image, CMYK as stored for a CMYK one, else RGB,
/// with the space they are in.
fn jpeg_samples(data: &[u8], space: &Space, w: usize, h: usize) -> Option<(Vec<u8>, Space)> {
    match space {
        Space::Indexed(..) => return None,
        Space::Cmyk => return cmyk_jpeg_samples(data, w, h).map(|px| (px, Space::Cmyk)),
        _ => {}
    }
    // Past the decoder's metadata bound, drop the Extended XMP chunks rather than the mask:
    // decoded as it stands, an over-chunked JPEG is written as is, without its /SMask.
    let stripped;
    let data = if crate::upright_image::decodable_metadata(data) {
        data
    } else {
        stripped = crate::upright_image::without_extended_xmp(data);
        &stripped[..]
    };
    let dec = jpeg_of_size(data, w, h)?;
    let craft_jpeg::Samples::U8(px) = dec.samples else {
        return None;
    };
    Some(match space {
        Space::Gray => {
            let gray = match dec.components {
                1 => px,
                3 => px
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[r, g, b]| ((2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) + 5000) / 10_000) as u8)
                    .collect(),
                4 => px
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&[c, m, y, k]| {
                        let r = 255 - c.saturating_add(k);
                        let g = 255 - m.saturating_add(k);
                        let b = 255 - y.saturating_add(k);
                        ((2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) + 5000) / 10_000) as u8
                    })
                    .collect(),
                _ => return None,
            };
            (gray, Space::Gray)
        }
        _ => {
            let rgb = match dec.components {
                3 => px,
                1 => px.into_iter().flat_map(|g| [g, g, g]).collect(),
                4 => px
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[c, m, y, k]| [255 - c.saturating_add(k), 255 - m.saturating_add(k), 255 - y.saturating_add(k)])
                    .collect(),
                _ => return None,
            };
            (rgb, Space::Rgb)
        }
    })
}

/// A four-component JPEG's CMYK samples as the page reads them: as stored, not inverted the way
/// a decoder converting to RGB inverts them, with YCCK converted to CMYK.
fn adobe_transform(data: &[u8]) -> Option<u8> {
    let mut transform = None;
    let _ = craft_image_codecs::jpeg_probe::walk_jpeg_segments(data, |marker, _span, seg| {
        if marker == 0xEE && seg.starts_with(b"Adobe") && seg.len() >= 12 {
            transform = Some(seg[11]);
            return Ok(craft_image_codecs::jpeg_probe::JpegVisit::Stop);
        }
        Ok(craft_image_codecs::jpeg_probe::JpegVisit::Continue)
    });
    transform
}

fn cmyk_jpeg_samples(data: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    // Past the decoder's metadata bound, decode the image without its Extended XMP chunks
    // rather than not at all: written out as stored, a CMYK JPEG shows inverted colours.
    let stripped;
    let data = if crate::upright_image::decodable_metadata(data) {
        data
    } else {
        stripped = crate::upright_image::without_extended_xmp(data);
        &stripped[..]
    };
    let transform = adobe_transform(data);
    let mut limits = craft_jpeg::Limits::default();
    limits.max_pixels = (u64::from(u16::MAX)) * (u64::from(u16::MAX));
    let decoded = craft_jpeg::decode(data, &limits, transform).ok()?;
    if decoded.width as usize != w || decoded.height as usize != h || decoded.components != 4 {
        return None;
    }
    let craft_jpeg::Samples::U8(mut px) = decoded.samples else {
        return None;
    };
    if px.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    for b in &mut px {
        *b = 255 - *b;
    }
    Some(px)
}

/// The colour-key `/Mask` (8.9.6.4): a [min max] pair per colour component, in sample values.
fn colour_key(doc: &Document, s: &Stream) -> Option<Vec<(u32, u32)>> {
    let m = doc.resolve(s.dict.get(b"Mask")?);
    let a = m.as_array()?;
    let v: Vec<u32> = a.iter().map(|o| doc.resolve(o).as_f64().map(|f| f.clamp(0.0, 65_535.0) as u32)).collect::<Option<_>>()?;
    (!v.is_empty() && v.len().is_multiple_of(2)).then(|| v.as_chunks::<2>().0.iter().map(|&[lo, hi]| (lo, hi)).collect())
}

/// Alpha from a colour key: pixels whose every component falls in its range are transparent.
fn keyed_alpha(samples: &[u8], n: usize, bpc: usize, key: &[(u32, u32)]) -> Option<Vec<u8>> {
    if key.len() != n {
        return None;
    }
    // 16-bit samples keep their high byte (see `unpack`), so compare the ranges' high bytes.
    let shift = if bpc == 16 { 8 } else { 0 };
    Some(
        samples
            .chunks_exact(n)
            .map(|px| {
                let hidden = px.iter().zip(key).all(|(&c, &(lo, hi))| (lo >> shift..=hi >> shift).contains(&(c as u32)));
                if hidden { 0 } else { 255 }
            })
            .collect(),
    )
}

/// The `/Matte` colour of the image's soft mask (11.6.5.3), for grey and RGB images: the colour
/// the image samples were pre-blended with.
fn matte(doc: &Document, s: &Stream, space: &Space) -> Option<Vec<u8>> {
    let obj = doc.resolve(s.dict.get(b"SMask")?);
    let Object::Stream(m) = &*obj else { return None };
    let a = doc.resolve(m.dict.get(b"Matte")?);
    let v: Vec<u8> =
        a.as_array()?.iter().map(|o| doc.resolve(o).as_f64().map(|f| (f.clamp(0.0, 1.0) * 255.0).round() as u8)).collect::<Option<_>>()?;
    match (space, v.len()) {
        (Space::Gray, 1) => Some(vec![v[0]; 3]),
        (Space::Rgb, 3) => Some(v),
        _ => None,
    }
}

/// Undo a pre-blend with `matte`: c = m + (c′ − m) / α.
fn unpremultiply(rgb: &mut [u8], alpha: &[u8], matte: Vec<u8>) {
    for (px, &a) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(alpha) {
        if a == 0 {
            continue;
        }
        for (c, &m) in px.iter_mut().zip(&matte) {
            let v = m as i32 + (*c as i32 - m as i32) * 255 / a as i32;
            *c = v.clamp(0, 255) as u8;
        }
    }
}

#[derive(Clone, Debug)]
enum Space {
    Gray,
    Rgb,
    Cmyk,
    /// Base space, highest valid palette index, and lookup table.
    Indexed(Box<Space>, u8, Vec<u8>),
}

impl Space {
    fn components(&self) -> usize {
        match self {
            Space::Gray | Space::Indexed(..) => 1,
            Space::Rgb => 3,
            Space::Cmyk => 4,
        }
    }
}

/// A lookup table holds at most 256 entries of 4 bytes; decoding stops well past that.
const MAX_LOOKUP: usize = 64 << 10;

/// Direct objects can contain large tables. Resolve only references, whose data is shared.
fn borrowed<'a>(doc: &Document, value: &'a Object, held: &'a mut Option<std::sync::Arc<Object>>) -> &'a Object {
    if matches!(value, Object::Ref(_)) { held.insert(doc.resolve(value)) } else { value }
}

/// The colour space `cs` names; an indexed one's lookup table is read within `budget`, as the
/// image's samples are, since each image reads it again and its filters can do work that makes
/// nothing.
fn space(doc: &Document, cs: Option<&Object>, budget: &mut ImageBudget, inline: bool) -> Result<Space, String> {
    let Some(cs) = cs else { return Err("the image has no colour space".into()) };
    let mut held = None;
    let cs = borrowed(doc, cs, &mut held);
    let unsupported = |n: &[u8]| Err(format!("{} images can't be exported yet", String::from_utf8_lossy(n)));
    match cs {
        Object::Name(n) => match n.as_slice() {
            b"DeviceGray" | b"G" | b"CalGray" => Ok(Space::Gray),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => Ok(Space::Rgb),
            b"DeviceCMYK" | b"CMYK" => Ok(Space::Cmyk),
            other => unsupported(other),
        },
        Object::Array(a) => match a.first().and_then(|o| doc.resolve(o).as_name().map(<[u8]>::to_vec)).as_deref() {
            Some(b"ICCBased") => match a.get(1).map(|s| doc.resolve(s)).as_deref() {
                Some(Object::Stream(icc)) => match dict_int(doc, &icc.dict, b"N") {
                    Some(1) => Ok(Space::Gray),
                    Some(3) => Ok(Space::Rgb),
                    Some(4) => Ok(Space::Cmyk),
                    _ => Err("an ICC colour space with an unusual number of components".into()),
                },
                _ => Err("a damaged ICC colour space".into()),
            },
            Some(b"CalGray") => Ok(Space::Gray),
            Some(b"CalRGB") => Ok(Space::Rgb),
            Some(b"Indexed" | b"I") => {
                // Checked before recursing: Indexed is the only space that recurses, so refusing
                // an Indexed base here also ends a cyclic base reference.
                let mut base_ref = None;
                let nested = match a.get(1).map(|b| borrowed(doc, b, &mut base_ref)) {
                    Some(Object::Array(b)) => {
                        matches!(b.first().and_then(|o| doc.resolve(o).as_name().map(<[u8]>::to_vec)).as_deref(), Some(b"Indexed" | b"I"))
                    }
                    Some(Object::Name(n)) => matches!(n.as_slice(), b"Indexed" | b"I"),
                    _ => false,
                };
                if nested {
                    return Err("nested indexed colour spaces aren't valid".into());
                }
                let base = space(doc, a.get(1), budget, inline)?;
                let hival = match a.get(2).map(|value| doc.resolve(value)).as_deref() {
                    Some(Object::Int(value)) if (0..=255).contains(value) => *value as u8,
                    _ => return Err("an indexed colour space with an invalid hival".into()),
                };
                let mut table_ref = None;
                let table = match a.get(3).map(|t| borrowed(doc, t, &mut table_ref)) {
                    Some(Object::String(s)) => {
                        // Only these entries are addressable (at most 256 × 4 bytes).
                        let n = (usize::from(hival) + 1) * base.components();
                        let bytes = s.bytes.get(..n).unwrap_or(&s.bytes);
                        if inline && !budget.pay_pixels(bytes.len() as u64) {
                            return Err(FilterError::Spent.to_string());
                        }
                        bytes.to_vec()
                    }
                    // Through its parameters given by reference too, as the image's samples.
                    Some(Object::Stream(t)) => {
                        let Ok(tf) = filters(doc, t) else {
                            return Err("an indexed colour space with an oversized or damaged lookup table".into());
                        };
                        let normalized = normalized_stream(doc, t, &tf, false);
                        let refused = budget.refused();
                        match budget.decode_filters(doc, &normalized, MAX_LOOKUP) {
                            Ok(table) => table,
                            Err(_) if budget.refused() > refused => return Err(FilterError::Spent.to_string()),
                            Err(_) => return Err("an indexed colour space with an oversized or damaged lookup table".into()),
                        }
                    }
                    _ => return Err("an indexed colour space without a lookup table".into()),
                };
                Ok(Space::Indexed(Box::new(base), hival, table))
            }
            Some(other) => unsupported(other),
            None => Err("a damaged colour space".into()),
        },
        _ => Err("a damaged colour space".into()),
    }
}

/// Samples as one byte each (16-bit samples keep their high byte).
fn unpack(data: &[u8], w: usize, h: usize, n: usize, bpc: usize) -> Option<Vec<u8>> {
    let row_bits = w * n * bpc;
    let row = row_bits.div_ceil(8);
    if data.len() < row * h {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * n);
    for y in 0..h {
        let r = &data[y * row..(y + 1) * row];
        match bpc {
            8 => out.extend_from_slice(&r[..w * n]),
            16 => out.extend(r.as_chunks::<2>().0.iter().take(w * n).map(|c| c[0])),
            _ => {
                let per = 8 / bpc;
                let m = (1u8 << bpc) - 1;
                for i in 0..w * n {
                    let shift = 8 - bpc * (i % per + 1);
                    out.push((r[i / per] >> shift) & m);
                }
            }
        }
    }
    Some(out)
}

fn cmyk(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let f = |x: u8| ((255 - x as u32) * (255 - k as u32) / 255) as u8;
    [f(c), f(m), f(y)]
}

/// The soft mask (`/SMask`) as 8-bit alpha, scaled to the image's size when it has another.
fn soft_mask(doc: &Document, s: &Stream, w: usize, h: usize, budget: &mut ImageBudget, masks: &mut Masks) -> Option<Vec<u8>> {
    let r = s.dict.get(b"SMask")?.as_ref()?;
    with_mask(doc, r, masks, |m| gray_plane(doc, m, w, h, budget))
}

/// A stencil `/Mask` (an image mask stream, 8.9.6.3) as 8-bit alpha: its 1 samples (0 with
/// `/Decode [1 0]`) hide the image.
fn stencil_mask(doc: &Document, s: &Stream, w: usize, h: usize, budget: &mut ImageBudget, masks: &mut Masks) -> Option<Vec<u8>> {
    let r = s.dict.get(b"Mask")?.as_ref()?;
    Some(with_mask(doc, r, masks, |m| gray_plane(doc, m, w, h, budget))?.into_iter().map(|v| 255 - v).collect())
}

/// The mask streams that [`sized`] had to copy for the images made so far, by object: a mask many
/// images share is copied once, not once per image. A caller making files of many images from
/// one document keeps one for all of them ([`image_file_reusing`]).
#[derive(Default)]
pub struct Masks(HashMap<ObjRef, Stream>);

/// `f` on mask stream `r` with its `/Width` and `/Height` made direct ([`sized`]), taking the copy
/// from `masks` or keeping it there. `None` when `r` does not lead to a stream (through any
/// number of references).
fn with_mask<T>(doc: &Document, r: ObjRef, masks: &mut Masks, f: impl FnOnce(&Stream) -> Option<T>) -> Option<T> {
    if let Some(m) = masks.0.get(&r) {
        return f(m);
    }
    let obj = doc.resolve(&Object::Ref(r));
    let Object::Stream(m) = &*obj else { return None };
    match sized(doc, m) {
        std::borrow::Cow::Borrowed(m) => f(m),
        std::borrow::Cow::Owned(made) => f(masks.0.entry(r).or_insert(made)),
    }
}

/// A one-component mask image as 8-bit values (its `/Decode` interval applied), scaled to
/// `w` × `h`. `None` when it can't be decoded (JPEG 2000 masks). `m` has a direct size
/// ([`with_mask`]).
fn gray_plane(doc: &Document, m: &Stream, w: usize, h: usize, budget: &mut ImageBudget) -> Option<Vec<u8>> {
    let (mw, mh) = size(dict_int(doc, &m.dict, b"Width")?, dict_int(doc, &m.dict, b"Height")?)?;
    let stencil = m.dict.get(b"ImageMask").is_some_and(|v| matches!(&*doc.resolve(v), Object::Bool(true)));
    let f = filters(doc, m).ok()?;
    let mut px = match f.last().map(Vec::as_slice) {
        Some(b"DCTDecode" | b"DCT") if f.len() == 1 => {
            // Past the allowance the image goes too: `image` sees this one refused.
            if !budget.pay_jpeg((mw as u64).saturating_mul(mh as u64), &m.raw) {
                return None;
            }
            let dec = jpeg_of_size(&m.raw, mw, mh)?;
            let craft_jpeg::Samples::U8(px) = dec.samples else {
                return None;
            };
            match dec.components {
                1 => px,
                3 => px
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[r, g, b]| ((2126 * u32::from(r) + 7152 * u32::from(g) + 722 * u32::from(b) + 5000) / 10_000) as u8)
                    .collect(),
                _ => return None,
            }
        }
        Some(b"DCTDecode" | b"DCT" | b"JPXDecode") => return None,
        _ => {
            let bpc = if stencil { 1 } else { dict_int(doc, &m.dict, b"BitsPerComponent").unwrap_or(8) };
            let bpc = match bpc {
                1 => 1,
                2 => 2,
                4 => 4,
                8 => 8,
                16 => 16,
                _ => return None,
            };
            let max = (1u32 << bpc.min(8)) - 1;
            unpack(&decoded(doc, m, &f, budget).ok()?, mw, mh, 1, bpc)?.into_iter().map(|v| (v as u32 * 255 / max) as u8).collect()
        }
    };
    if let Some([lo, hi]) = decode(doc, m, 1).and_then(|pairs| pairs.first().copied()) {
        for value in &mut px {
            let t = f64::from(*value) / 255.0;
            *value = (((1.0 - t) * lo + t * hi).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    if (mw, mh) == (w, h) {
        return Some(px);
    }
    let img = image::GrayImage::from_raw(mw as u32, mh as u32, px)?;
    Some(scaled(&img, w as u32, h as u32).into_raw())
}

/// `img` scaled to `w` × `h`. Scaling goes down first, through a buffer of `img`'s width by `h` at
/// 16 bytes a pixel, which a mask of other proportions than its image can make larger than any
/// machine: 100,000 × 1 on an image of 1 × 100,000 asks for 160 GB, and that aborts the process.
/// Such a mask is scaled across first, which holds no more pixels than one of the two has. Past a
/// quarter over the larger of them, so that rounding leaves a mask of its image's shape as it was.
pub(crate) fn scaled(img: &image::GrayImage, w: u32, h: u32) -> image::GrayImage {
    use image::imageops::{FilterType, resize};
    let (mw, mh) = (u64::from(img.width()), u64::from(img.height()));
    let largest = (mw * mh).max(u64::from(w) * u64::from(h));
    if (mw * u64::from(h)).saturating_mul(4) > largest.saturating_mul(5) {
        resize(&resize(img, w, img.height(), FilterType::Triangle), w, h, FilterType::Triangle)
    } else {
        resize(img, w, h, FilterType::Triangle)
    }
}

fn png(w: u32, h: u32, rgb: &[u8], alpha: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let (layout, data) = match alpha {
        Some(a) => (
            craft_image_codecs::ChannelLayout::Rgba,
            rgb.as_chunks::<3>().0.iter().zip(a).flat_map(|(c, a)| [c[0], c[1], c[2], *a]).collect::<Vec<u8>>(),
        ),
        None => (craft_image_codecs::ChannelLayout::Rgb, rgb.to_vec()),
    };
    let img = craft_image_codecs::Image::from_u8(w, h, layout, data).map_err(|e| e.to_string())?;
    let opts = craft_image_codecs::EncodeOptions { png_compression: craft_image_codecs::PngCompression::Fast, ..Default::default() };
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &opts).map_err(|e| e.to_string())
}
