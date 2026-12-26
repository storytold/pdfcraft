//! Clearing the pixels of an image under redaction regions. The image is decoded, every pixel
//! whose footprint intersects a region is set to zero (no ink for image masks), and the result is
//! written as a new image, Flate, or for a one-bit image of one component Group 4, or JBIG2 when it
//! was JBIG2, whichever is smallest; the original object is untouched (other pages may use it).
//! CCITT fax and JBIG2 images decode through `ImageBudget::decode`, but for Group 3 on
//! bytes, which PdfCraft's renderer may draw as other rows, and a JBIG2 page of other rows than the
//! image's. DCT (JPEG) images in 8-bit gray and RGB layouts are decoded so unmarked samples
//! remain; other codecs PdfCraft can't decode (JPX, and the other DCT layouts) return `None`, and the
//! caller removes the whole image instead; that is fail-closed.
//!
//! An inline image (`BI … ID … EI`) is cleared the same way once [`inline_as_xobject`] has written
//! it as the image XObject it stands for; the caller draws the cleared copy with `Do`.

use pdfcraft_content::{Matrix, overlaps};
use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};

/// Most pixels an image may have to be cleared in place (larger ones are removed), or to be stored
/// again without shared `/JBIG2Globals` (see [`crate::globals::without_dictionary`]).
pub(crate) const MAX_PIXELS: u64 = pdfcraft_cos::MAX_REDACTED_IMAGE_PIXELS;

/// What the segments of a JPEG's header, up to its first scan, say about how to decode it.
struct JpegHeader {
    /// The components of the first frame (SOFn).
    ncomp: usize,
    /// The Adobe APP14 transform flag, if the header has one.
    transform: Option<u8>,
    /// Whether a three-component frame names its components R, G and B, which decoders take as stored.
    rgb_ids: bool,
    /// Whether the frame is progressive with a component sampled more finely (across or down) than
    /// the first: `zune-jpeg` 0.5.15, behind `image`, asserts in its upsampler on such a frame.
    finer_than_first: bool,
}

/// The frame's component count, and the Adobe APP14 transform flag (the last one if several), read
/// before the image decoder can convert its output. `None` when the segments before the first scan
/// can't be read.
fn jpeg_header(raw: &[u8]) -> Option<JpegHeader> {
    if raw.get(..2)? != b"\xff\xd8" {
        return None;
    }
    let mut frame: Option<(usize, bool, bool)> = None;
    let mut transform = None;
    let mut pos = 2;
    while pos < raw.len() {
        if raw.get(pos).copied()? != 0xff {
            return None;
        }
        while raw.get(pos).copied() == Some(0xff) {
            pos += 1;
        }
        let marker = raw.get(pos).copied()?;
        pos += 1;
        match marker {
            // Standalone markers have no length field.
            0x01 | 0xd0..=0xd7 => continue,
            // The first scan or the end marker closes the header.
            0xda | 0xd9 => break,
            0x00 => return None,
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([*raw.get(pos)?, *raw.get(pos + 1)?]));
        if len < 2 {
            return None;
        }
        let end = pos.checked_add(len)?;
        if end > raw.len() {
            return None;
        }
        if marker == 0xee && raw.get(pos + 2..end)?.starts_with(b"Adobe") {
            // Length (2), "Adobe" (5), version, flags0 and flags1 (two bytes each), then the flag.
            transform = Some(*raw.get(pos + 2 + 5 + 6)?);
        } else if frame.is_none() && matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            let ncomp = usize::from(*raw.get(pos + 7)?);
            if ncomp == 0 || len != 8usize.checked_add(ncomp.checked_mul(3)?)? {
                return None;
            }
            let rgb_ids = ncomp == 3 && [raw.get(pos + 8), raw.get(pos + 11), raw.get(pos + 14)] == [Some(&b'R'), Some(&b'G'), Some(&b'B')];
            let sampling = |k: usize| raw.get(pos + 9 + 3 * k).map(|b| (b >> 4, b & 0x0f));
            let (h0, v0) = sampling(0)?;
            let finer = matches!(marker, 0xc2 | 0xc6 | 0xca | 0xce) && (1..ncomp).any(|k| sampling(k).is_some_and(|(h, v)| h > h0 || v > v0));
            frame = Some((ncomp, rgb_ids, finer));
        }
        pos = end;
    }
    let (ncomp, rgb_ids, finer_than_first) = frame?;
    Some(JpegHeader { ncomp, transform, rgb_ids, finer_than_first })
}

/// Whether a three-component JPEG's samples are YCbCr, to be converted to RGB (ISO 32000-2
/// §7.4.8): an Adobe APP14 marker's transform flag says so, else the filter's `/ColorTransform`
/// (1, YCbCr, by default). `None` when readers may disagree, so the image is removed whole: the
/// marker and `/ColorTransform` contradict each other (PdfCraft's renderer lets `/ColorTransform`
/// win), either holds another value than 0 or 1, or the parameters can't be read.
fn ycc_encoded(doc: &Document, s: &Stream, transform: Option<u8>) -> Option<bool> {
    let entry = color_transform(doc, s)?;
    match transform {
        Some(t @ (0 | 1)) => entry.is_none_or(|c| c == i64::from(t)).then_some(t == 1),
        Some(_) => None,
        None => match entry {
            None | Some(1) => Some(true),
            Some(0) => Some(false),
            Some(_) => None,
        },
    }
}

/// The `/ColorTransform` of a JPEG stream's filter parameters: `Some(None)` without one. `None` if
/// it isn't an integer, or the parameters aren't a dictionary paired with the filter as §7.4 pairs
/// them (a dictionary for a filter name, a one-element array for a one-filter array).
fn color_transform(doc: &Document, s: &Stream) -> Option<Option<i64>> {
    let Some(parms) = s.dict.get(b"DecodeParms") else { return Some(None) };
    let parms = crate::globals::followed(doc, parms);
    let parms = match (s.dict.get(b"Filter"), &*parms) {
        (Some(Object::Array(_)), Object::Array(a)) if a.len() == 1 => crate::globals::followed(doc, a.first()?),
        (Some(Object::Name(_)), _) | (_, Object::Null) => parms.clone(),
        _ => return None,
    };
    match &*parms {
        Object::Null => Some(None),
        Object::Dict(d) => match d.get(b"ColorTransform").map(|c| crate::globals::followed(doc, c)).as_deref() {
            None => Some(None),
            Some(Object::Int(c)) => Some(Some(*c)),
            Some(_) => None,
        },
        _ => None,
    }
}

/// An Adobe APP14 segment with transform 0 (samples stored as they are), to put after a JPEG's SOI.
const ADOBE_UNCONVERTED: [u8; 16] = [0xff, 0xee, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, 0];

/// Decode a DCT (JPEG) image's samples for clearing. `None` when the JPEG does not decode to the
/// size and component count its dictionary declares, or its colour transform can't be settled (the
/// caller then removes the image, as for any other undecodable codec).
fn jpeg_samples(doc: &Document, s: &Stream, ncomp: usize, w: usize, h: usize) -> Option<Vec<u8>> {
    let raw = &s.raw[..];
    let header = jpeg_header(raw)?;
    if header.ncomp != ncomp {
        return None;
    }
    if header.finer_than_first {
        return None;
    }
    // The `image` decoder takes an unmarked three-component JPEG for YCbCr. Samples stored as
    // they are (`/ColorTransform 0`) are read unconverted by giving it the marker that says so.
    let marked;
    let mut raw = raw;
    if ncomp == 3 {
        let ycc = ycc_encoded(doc, s, header.transform)?;
        // The decoder takes components named R, G and B as stored, whatever the transform says.
        if ycc && header.rgb_ids {
            return None;
        }
        if !ycc && header.transform.is_none() {
            marked = [&raw[..2], &ADOBE_UNCONVERTED, &raw[2..]].concat();
            raw = &marked;
        }
    }
    let mut reader = ::image::ImageReader::with_format(std::io::Cursor::new(raw), ::image::ImageFormat::Jpeg);
    let mut limits = ::image::Limits::default();
    // Match the PDF's checked raster dimensions before decoding, so a mismatched JPEG header
    // cannot make the decoder allocate for a larger image than this redaction path permits.
    limits.max_image_width = Some(u32::try_from(w).ok()?);
    limits.max_image_height = Some(u32::try_from(h).ok()?);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    if (img.width() as usize, img.height() as usize) != (w, h) {
        return None;
    }
    Some(match (ncomp, img.color()) {
        (1, ::image::ColorType::L8) => img.into_luma8().into_raw(),
        (3, ::image::ColorType::Rgb8) => img.into_rgb8().into_raw(),
        _ => return None,
    })
}

/// The component count a DCT image can be decoded with: its own colour space, and only the two
/// raw device spaces. An Indexed or ICCBased JPEG is removed whole like any other layout the
/// redaction path does not decode (#2246).
fn dct_components(doc: &Document, s: &Stream) -> Option<usize> {
    match &*crate::globals::followed(doc, s.dict.get(b"ColorSpace")?) {
        Object::Name(name) if matches!(name.as_slice(), b"DeviceGray" | b"G") => Some(1),
        Object::Name(name) if matches!(name.as_slice(), b"DeviceRGB" | b"RGB") => Some(3),
        _ => None,
    }
}

/// A DCT (JPEG) image's samples for clearing, paid for out of the run's image allowance first:
/// the decoder reads the encoded bytes itself, so only a single 8-bit gray or RGB filter layout is
/// decoded (#2246), and decoding a scan is work like any other codec's, so a file of many large
/// JPEGs can't keep one apply busy past the allowance. `None` removes the image whole.
fn dct_data(doc: &Document, budget: &mut ImageBudget, s: &Stream, ncomp: usize, bpc: usize, w: usize, h: usize) -> Option<Vec<u8>> {
    // A reader that follows `/F` draws the other file's JPEG, not these bytes, so clearing them
    // would not redact what it shows (the JBIG2 path refuses such images too).
    if data_elsewhere(doc, s) {
        return None;
    }
    if bpc != 8 || !budget.pay_jpeg((w as u64).saturating_mul(h as u64).saturating_mul(ncomp as u64), &s.raw) {
        return None;
    }
    jpeg_samples(doc, s, ncomp, w, h)
}

/// Pays for the pixels of image `s` of `held` decoded bytes when its `/Width` or `/Height` is a
/// reference: `ImageBudget::decode` charges only the sizes written in the dictionary, and those
/// behind a reference would be decoded for free. The charge is the one it makes, the pixels but no
/// more than a bit of the data each. `false` when the allowance can't pay.
fn pay_indirect_size(budget: &mut ImageBudget, s: &Stream, held: usize, w: usize, h: usize) -> bool {
    if [b"Width".as_slice(), b"Height"].iter().all(|k| matches!(s.dict.get(k), Some(Object::Int(_)))) {
        return true;
    }
    let held = u64::try_from(held).unwrap_or(u64::MAX).saturating_mul(8);
    budget.pay_pixels((w as u64).saturating_mul(h as u64).min(held))
}

/// The components of image `s`'s colour space, through any references (`None` when unknown).
pub(crate) fn components(doc: &Document, s: &Stream) -> Option<usize> {
    let cs = crate::globals::followed(doc, s.dict.get(b"ColorSpace")?);
    let cs = &*cs;
    let name = match cs {
        Object::Name(n) => n.as_slice(),
        Object::Array(a) => a.first()?.as_name()?,
        _ => return None,
    };
    Some(match name {
        b"DeviceGray" | b"G" | b"CalGray" | b"Indexed" | b"I" | b"Separation" => 1,
        b"DeviceRGB" | b"RGB" | b"CalRGB" | b"Lab" => 3,
        b"DeviceCMYK" | b"CMYK" => 4,
        b"ICCBased" => {
            // /N lives in the ICC profile stream, and shall be 1, 3 or 4 (ISO 32000-2 §8.6.5.5).
            match &*crate::globals::followed(doc, cs.as_array()?.get(1)?) {
                Object::Stream(icc) => usize::try_from(icc.dict.int(b"N")?).ok().filter(|n| matches!(n, 1 | 3 | 4))?,
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// `Ok(Some(copy))` with the covered pixels cleared, `Ok(None)` when no pixel intersects,
/// `Err(())` when the image can't be cleared (the caller removes it).
#[allow(clippy::result_unit_err)]
pub(crate) fn clear(doc: &Document, s: &Stream, ctm: &Matrix, rects: &[[f64; 4]], budget: &mut ImageBudget) -> Result<Option<Stream>, ()> {
    decode_and_clear(doc, s, ctm, rects, budget).ok_or(())
}

/// What the stream's filter chain says about the codecs this path can clear. `None` when the
/// image cannot be decoded at all, which the caller answers by removing it whole. A fax or JBIG2
/// codec must be the last filter; a DCT codec must be the only one, since its decoder reads the
/// encoded bytes itself.
fn filters(s: &Stream) -> Option<(bool, bool, bool)> {
    let supported = |n: &[u8]| {
        matches!(
            n,
            b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW" | b"ASCII85Decode" | b"A85" | b"ASCIIHexDecode" | b"AHx" | b"RunLengthDecode" | b"RL"
        )
    };
    // A CCITT fax or JBIG2 image (its last filter) decodes through `ImageBudget::decode`,
    // after the filters before it, so a scan stored as Group 4 or JBIG2 is cleared like any other
    // image.
    let fax = |f: &Object| f.as_name().is_some_and(|n| matches!(n, b"CCITTFaxDecode" | b"CCF"));
    let jbig2 = |f: &Object| f.as_name() == Some(b"JBIG2Decode".as_slice());
    let readable = |f: &Object| f.as_name().is_some_and(supported);
    // `/Crypt` was undone when the object was loaded (ISO 32000-2 §7.4.10), and decoding leaves it
    // out wherever it stands.
    let crypt = |f: &Object| f.as_name() == Some(b"Crypt".as_slice());
    let dct = |f: &Object| f.as_name().is_some_and(|n| matches!(n, b"DCTDecode" | b"DCT"));
    match s.dict.get(b"Filter") {
        None => Some((false, false, false)),
        Some(f @ Object::Name(_)) => (readable(f) || crypt(f) || fax(f) || jbig2(f) || dct(f)).then_some((fax(f), jbig2(f), dct(f))),
        Some(Object::Array(a)) => {
            let chain: Vec<&Object> = a.iter().filter(|f| !crypt(f)).collect();
            match chain.split_last() {
                Some((last, before)) if fax(last) || jbig2(last) => before.iter().all(|f| readable(f)).then_some((fax(last), jbig2(last), false)),
                Some((last, _)) if dct(last) => (chain.len() == 1).then_some((false, false, true)),
                _ => chain.iter().all(|f| readable(f)).then_some((false, false, false)),
            }
        }
        _ => None,
    }
}

/// A dictionary's integer entry through any references: a scanner may stream the JPEG first and
/// store `/Width`, `/Height` or `/BitsPerComponent` by reference. `None` when the reference cannot
/// be resolved, or ends at something that is no number (the caller then removes the image whole).
fn int_entry(doc: &Document, dict: &Dict, key: &[u8]) -> Option<i64> {
    crate::globals::followed(doc, dict.get(key)?).as_int()
}

fn decode_and_clear(doc: &Document, s: &Stream, ctm: &Matrix, rects: &[[f64; 4]], budget: &mut ImageBudget) -> Option<Option<Stream>> {
    // Separate masks can retain the original image data.
    if s.dict.contains(b"SMask") || s.dict.contains(b"Mask") {
        return None;
    }
    let (is_fax, is_jbig2, is_dct) = filters(s)?;
    // Group 3 on bytes is removed whole for now. The decoder reads it by its end-of-line codes
    // when the data starts with one, but PdfCraft's renderer draws such rows (the fill ending
    // each code on a byte) as other rows, so the pixels a mark covers on screen needn't be the
    // ones cleared.
    if is_fax && doc.fax_params(s).is_none_or(|p| p.k >= 0 && p.encoded_byte_align) {
        return None;
    }
    let (w, h) = (int_entry(doc, &s.dict, b"Width")?, int_entry(doc, &s.dict, b"Height")?);
    // Checked: two dimensions of 2^32 or more would overflow the product.
    if w <= 0 || h <= 0 || (w as u64).checked_mul(h as u64).is_none_or(|n| n > MAX_PIXELS) {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let mask = matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true)));
    let (ncomp, bpc) = if mask { (1, 1) } else { (components(doc, s)?, int_entry(doc, &s.dict, b"BitsPerComponent")? as usize) };
    // A JPEG is decoded only where the colour space names the device space the decoder produces;
    // an Indexed or ICCBased JPEG keeps its bytes in another layout, so it is removed whole.
    let ncomp = if is_dct { dct_components(doc, s)? } else { ncomp };
    // JBIG2 codes one-bit images of one component (ISO 32000-2 §7.4.7).
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) || (is_jbig2 && (ncomp, bpc) != (1, 1)) {
        return None;
    }
    // Every size comes from the file: multiply checked, so an overflowing product refuses the image
    // instead of sizing the writes below.
    let bits_per_pixel = ncomp.checked_mul(bpc)?;
    let row = w.checked_mul(bits_per_pixel)?.div_ceil(8);
    let bytes = row.checked_mul(h)?;
    let row_bits = row.checked_mul(8)?;
    bytes.checked_mul(8)?;
    // Decode no further than the raster can need: a filter stage may legitimately produce up to
    // three bytes for each of it and a PNG predictor's byte per row (ASCIIHex text under Flate,
    // two digits a byte broken into lines or spaced), as the optimizer allows. A fax image's
    // code, which the filters before its decoder produce, takes at most about a byte per pixel
    // plus each row's end. Data past that can only be a decompression bomb; the image is then
    // removed whole.
    let allowance = if is_fax {
        w.checked_mul(h)?.checked_add(h.checked_mul(4)?)?.checked_add(4096)?
    } else {
        bytes.checked_add(h)?.checked_mul(3)?.checked_add(4096)?
    };
    // Through the document, which reads `/DecodeParms` given by reference (`Stream::decoded*`
    // alone would skip such a predictor, and the cleared bytes would then miss the covered pixels),
    // and refuses a JBIG2 page of another size than the image: the renderer draws the whole page
    // into the image, so the rows cleared wouldn't be the ones a mark covers on screen.
    let mut data = if is_dct { dct_data(doc, budget, s, ncomp, bpc, w, h)? } else { budget.decode(doc, s, allowance).ok()? };
    // The decoder pays for a JBIG2 page itself, and `dct_data` for a JPEG.
    if !is_dct && !is_jbig2 && !pay_indirect_size(budget, s, data.len(), w, h) {
        return None;
    }
    if data.len() < bytes {
        return None;
    }
    data.truncate(bytes);
    // Image masks: a sample of 0 paints unless /Decode is [1 0]; cleared samples must not paint.
    let clear_bit = if mask {
        // The array, and its first number, given by reference too, through any references.
        let decode = s.dict.get(b"Decode").map(|d| crate::globals::followed(doc, d));
        let first = decode.as_deref().and_then(Object::as_array).and_then(|d| d.first()).map(|v| crate::globals::followed(doc, v));
        let inverted = first.as_deref().and_then(Object::as_f64) == Some(1.0);
        !inverted
    } else {
        false
    };
    let mut cleared = 0usize;
    for j in 0..h {
        // Image space has its origin at the bottom left; row 0 is at the top.
        let v0 = 1.0 - (j + 1) as f64 / h as f64;
        let v1 = 1.0 - j as f64 / h as f64;
        let row_box = ctm.bbox([0.0, v0, 1.0, v1]);
        if !rects.iter().any(|r| overlaps(*r, row_box, 0.0)) {
            continue;
        }
        for i in 0..w {
            let u0 = i as f64 / w as f64;
            let u1 = (i + 1) as f64 / w as f64;
            // The bounding box may cover extra pixels for a rotated or skewed image; that
            // conservative over-clear prevents a touched sample surviving in the file.
            let pixel_box = ctm.bbox([u0, v0, u1, v1]);
            if !rects.iter().any(|r| overlaps(*r, pixel_box, 0.0)) {
                continue;
            }
            cleared += 1;
            // `bytes * 8` fits, and every bit index is below it, so this arithmetic can't overflow.
            let start = j * row_bits + i * bits_per_pixel;
            for bit in start..start + bits_per_pixel {
                let (byte, shift) = (bit / 8, 7 - bit % 8);
                let b = data.get_mut(byte)?;
                if clear_bit {
                    *b |= 1 << shift;
                } else {
                    *b &= !(1 << shift);
                }
            }
        }
    }
    if cleared == 0 {
        return Some(None);
    }
    // A reader that follows `/F` draws the other file's samples, not these cleared ones (ISO
    // 32000-2 §7.3.8.2), so a covered image whose data is elsewhere is removed whole, as the JPEG
    // and JBIG2 paths do (#10616). One no mark covers was kept above.
    if data_elsewhere(doc, s) {
        return None;
    }
    let mut dict = s.dict.clone();
    // The image's own XMP packet describes the image as it was, and may carry a thumbnail of it
    // (`xmp:Thumbnails`): the copy doesn't keep it, so a full save leaves it out with the
    // original, as when the image is removed whole (#7981).
    for key in [b"Length".as_slice(), b"DecodeParms", b"DP", b"Alternates", b"Metadata"] {
        dict.remove(key);
    }
    // Parameters for data in another file mean nothing without `/F`, but may name a dictionary.
    dict.remove(b"FFilter");
    dict.remove(b"FDecodeParms");
    Some(Some(smallest(dict, &data, w, h, ncomp == 1 && bpc == 1, is_jbig2)))
}

/// An inline image (`BI … ID … EI`, dictionary `dict`, data `data`) as the image XObject it
/// stands for (ISO 32000-2 §8.9.7, Tables 92 and 93): its abbreviated keys, colour spaces and
/// filters written out in full, and a colour space it names from the resources (`colour_spaces`,
/// their `/ColorSpace`) given as that space, as an XObject can't name one. `None` when a colour
/// space it names isn't there, or isn't one an image may use, or when two spellings of one entry
/// disagree.
pub(crate) fn inline_as_xobject(colour_spaces: &Dict, dict: &Dict, data: &[u8]) -> Option<Stream> {
    let mut out = Dict::new();
    out.set(b"Type".to_vec(), Object::name("XObject"));
    out.set(b"Subtype".to_vec(), Object::name("Image"));
    for (key, value) in dict.iter() {
        let full: &[u8] = match key.as_slice() {
            b"BPC" => b"BitsPerComponent",
            b"CS" => b"ColorSpace",
            b"D" => b"Decode",
            b"DP" => b"DecodeParms",
            b"F" => b"Filter",
            b"H" => b"Height",
            b"IM" => b"ImageMask",
            b"I" => b"Interpolate",
            b"W" => b"Width",
            // The data's length (`/L`, PDF 2.0) is the new stream's to write, and the entries that
            // make it an XObject are set above.
            b"L" | b"Length" | b"Type" | b"Subtype" => continue,
            other => other,
        };
        let value = match full {
            b"ColorSpace" => inline_colour_space(colour_spaces, value, true)?,
            b"Filter" => match value {
                Object::Array(filters) => Object::Array(filters.iter().map(full_filter).collect()),
                filter => full_filter(filter),
            },
            _ => value.clone(),
        };
        // An entry spelt twice (`/W` and `/Width`) with two values: readers differ on which
        // they take, so the samples a mark covers can't be told.
        if out.get(full).is_some_and(|other| *other != value) {
            return None;
        }
        out.set(full.to_vec(), value);
    }
    Some(Stream::from_raw(out, data.to_vec()))
}

/// An inline image's colour space as an XObject's: the abbreviations in full, and a name the
/// resources define as its definition. The base of an `/Indexed` space (`indexed_base`, one level
/// only, §8.6.6.3) is read the same way.
fn inline_colour_space(colour_spaces: &Dict, cs: &Object, indexed_base: bool) -> Option<Object> {
    match cs {
        Object::Name(n) => Some(match n.as_slice() {
            b"G" | b"DeviceGray" => Object::name("DeviceGray"),
            b"RGB" | b"DeviceRGB" => Object::name("DeviceRGB"),
            b"CMYK" | b"DeviceCMYK" => Object::name("DeviceCMYK"),
            // `/I` alone is no space: `/Indexed` takes its parameters in an array.
            b"I" | b"Indexed" | b"Pattern" => return None,
            name => colour_spaces.get(name)?.clone(),
        }),
        Object::Array(a) if matches!(a.first().and_then(Object::as_name), Some(b"I" | b"Indexed")) && indexed_base => {
            let mut a = a.clone();
            if let Some(first) = a.get_mut(0) {
                *first = Object::name("Indexed");
            }
            let base = a.get_mut(1)?;
            *base = inline_colour_space(colour_spaces, base, false)?;
            Some(Object::Array(a))
        }
        Object::Array(_) => Some(cs.clone()),
        _ => None,
    }
}

/// A filter's abbreviated name in an inline image (§8.9.7, Table 93) in full.
fn full_filter(filter: &Object) -> Object {
    let full = match filter.as_name() {
        Some(b"AHx") => "ASCIIHexDecode",
        Some(b"A85") => "ASCII85Decode",
        Some(b"LZW") => "LZWDecode",
        Some(b"Fl") => "FlateDecode",
        Some(b"RL") => "RunLengthDecode",
        Some(b"CCF") => "CCITTFaxDecode",
        Some(b"DCT") => "DCTDecode",
        _ => return filter.clone(),
    };
    Object::name(full)
}

/// Whether `s`'s data is in another file, which a reader may draw instead of what is here: a `/F`
/// that isn't null, through any references (a null entry is as if absent, and a reference to no
/// object is null, ISO 32000-2 §7.3.7 and §7.3.10). A ring of references counts as a file.
pub(crate) fn data_elsewhere(doc: &Document, s: &Stream) -> bool {
    s.dict.get(b"F").is_some_and(|f| !matches!(&*crate::globals::followed(doc, f), Object::Null))
}

/// The cleared samples `data` of a `w` × `h` image as a stream with `dict`: Flate, or, for one bit
/// of one component (`bilevel`, a scan as a rule, which Flate stores several times larger), CCITT
/// Group 4, or JBIG2 when the image was JBIG2 (`jbig2`; JBIG2 is PDF 1.4, which such a file already
/// is), whichever is smallest as stored, dictionary included (a tiny image can lose by Group 4's
/// parameters). Both decode to `data`, cleared before it is coded, so nothing of the original's
/// code is carried over; Group 4 or JBIG2 that can't code the rows (too wide) is left out.
pub(crate) fn smallest(dict: Dict, data: &[u8], w: usize, h: usize, bilevel: bool, jbig2: bool) -> Stream {
    let flate = Stream::flate(dict.clone(), data);
    let Some((columns, rows)) = u32::try_from(w).ok().zip(u32::try_from(h).ok()).filter(|_| bilevel) else { return flate };
    let g4 = pdfcraft_filters::encode_g4(data, columns, rows).ok().map(|coded| {
        let mut dict = dict.clone();
        let mut parms = Dict::new();
        parms.set(b"K".to_vec(), Object::Int(-1));
        parms.set(b"Columns".to_vec(), Object::Int(i64::from(columns)));
        parms.set(b"Rows".to_vec(), Object::Int(i64::from(rows)));
        dict.set(b"Filter".to_vec(), Object::name("CCITTFaxDecode"));
        dict.set(b"DecodeParms".to_vec(), Object::Dict(parms));
        Stream::from_raw(dict, coded)
    });
    let jbig = jbig2.then(|| pdfcraft_filters::encode_jbig2(data, columns, rows).ok()).flatten().map(|coded| {
        let mut dict = dict.clone();
        dict.set(b"Filter".to_vec(), Object::name("JBIG2Decode"));
        Stream::from_raw(dict, coded)
    });
    [g4, jbig].into_iter().flatten().fold(flate, |best, s| if stored_len(&s) < stored_len(&best) { s } else { best })
}

/// The bytes stream `s` takes in a file: its data and its dictionary as written.
fn stored_len(s: &Stream) -> usize {
    let mut dict = Vec::new();
    pdfcraft_cos::serialize(&Object::Dict(s.dict.clone()), &mut dict);
    dict.len().saturating_add(s.raw.len())
}
