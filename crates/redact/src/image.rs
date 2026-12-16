//! Clearing the pixels of an image under redaction regions. The image is decoded, every pixel
//! whose footprint intersects a region is set to zero (no ink for image masks), and the result is
//! written as a new image, Flate, or for a one-bit image of one component Group 4, or JBIG2 when it
//! was JBIG2, whichever is smallest; the original object is untouched (other pages may use it).
//! CCITT fax and JBIG2 images decode through `ImageBudget::decode`, but for Group 3 on
//! bytes, which PdfCraft's renderer may draw as other rows, and a JBIG2 page of other rows than the
//! image's. JPEG and JPEG 2000 images in a device space (grey, RGB, CMYK) decode through
//! `pdfcraft_filters::decode_dct` and `decode_jpx`, paid for first, so a scanned page keeps
//! everything a mark doesn't cover (in a build that aborts on panic, the web build, those decoders
//! give nothing, as they couldn't catch one). Images this path can't decode, and those, return `None`, and
//! the caller removes the whole image instead; that is fail-closed.

use pdfcraft_content::{Matrix, overlaps};
use pdfcraft_cos::{Dict, Document, ImageBudget, Object, Stream};

/// Most pixels an image may have to be cleared in place (larger ones are removed), or to be stored
/// again without shared `/JBIG2Globals` (see [`crate::globals::without_dictionary`]).
pub(crate) const MAX_PIXELS: u64 = pdfcraft_cos::MAX_REDACTED_IMAGE_PIXELS;

/// The component count of a JPEG or JPEG 2000 image whose `/ColorSpace` names a device space,
/// which is what their decoders give samples in. Another space (Indexed, ICCBased) is removed
/// whole, like any layout this path doesn't decode (#2246).
fn device_components(doc: &Document, s: &Stream) -> Option<usize> {
    match &*crate::globals::followed(doc, s.dict.get(b"ColorSpace")?) {
        Object::Name(name) if matches!(name.as_slice(), b"DeviceGray" | b"G") => Some(1),
        Object::Name(name) if matches!(name.as_slice(), b"DeviceRGB" | b"RGB") => Some(3),
        Object::Name(name) if matches!(name.as_slice(), b"DeviceCMYK" | b"CMYK") => Some(4),
        _ => None,
    }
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
/// `Err(())` when the image can't be cleared (the caller removes it). `defaults`: the resources
/// the image is drawn with, or ones they inherit, hold a default colour space (`/DefaultRGB` and
/// the like), which a device space the copy names would draw in.
#[allow(clippy::result_unit_err)]
pub(crate) fn clear(
    doc: &Document,
    s: &Stream,
    ctm: &Matrix,
    rects: &[[f64; 4]],
    defaults: bool,
    budget: &mut ImageBudget,
) -> Result<Option<Stream>, ()> {
    decode_and_clear(doc, s, ctm, rects, defaults, budget).ok_or(())
}

/// How an image's samples are reached.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Codec {
    /// Through general filters alone (or none).
    Filters,
    /// CCITT fax or JBIG2, after the filters before it, through `ImageBudget::decode`.
    Fax,
    Jbig2,
    /// JPEG or JPEG 2000, whose decoders read the coded bytes themselves and give 8-bit samples.
    Dct,
    Jpx,
}

/// What the stream's filter chain says about the codecs this path can clear. `None` when the
/// image cannot be decoded at all, which the caller answers by removing it whole. A fax or JBIG2
/// codec must be the last filter; a JPEG or JPEG 2000 codec must be the only one, since its
/// decoder reads the encoded bytes itself.
fn filters(s: &Stream) -> Option<Codec> {
    let supported = |n: &[u8]| {
        matches!(
            n,
            b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW" | b"ASCII85Decode" | b"A85" | b"ASCIIHexDecode" | b"AHx" | b"RunLengthDecode" | b"RL"
        )
    };
    let codec = |f: &Object| match f.as_name()? {
        b"CCITTFaxDecode" | b"CCF" => Some(Codec::Fax),
        b"JBIG2Decode" => Some(Codec::Jbig2),
        b"DCTDecode" | b"DCT" => Some(Codec::Dct),
        b"JPXDecode" => Some(Codec::Jpx),
        _ => None,
    };
    let readable = |f: &Object| f.as_name().is_some_and(supported);
    // `/Crypt` was undone when the object was loaded (ISO 32000-2 §7.4.10), and decoding leaves it
    // out wherever it stands.
    let crypt = |f: &Object| f.as_name() == Some(b"Crypt".as_slice());
    match s.dict.get(b"Filter") {
        None => Some(Codec::Filters),
        Some(f @ Object::Name(_)) if readable(f) || crypt(f) => Some(Codec::Filters),
        Some(f @ Object::Name(_)) => codec(f),
        Some(Object::Array(a)) => {
            let chain: Vec<&Object> = a.iter().filter(|f| !crypt(f)).collect();
            match chain.split_last() {
                Some((last, before)) => match codec(last) {
                    Some(c @ (Codec::Fax | Codec::Jbig2)) => before.iter().all(|f| readable(f)).then_some(c),
                    Some(c @ (Codec::Dct | Codec::Jpx)) => before.is_empty().then_some(c),
                    _ => chain.iter().all(|f| readable(f)).then_some(Codec::Filters),
                },
                None => Some(Codec::Filters),
            }
        }
        _ => None,
    }
}

/// The 8-bit samples of a JPEG or JPEG 2000 image `s` (`codec`), paid for first, with their
/// component count and, for a JPEG 2000 image whose dictionary names no colour space, the device
/// space its file states (its cleared copy has to name one). `None` for what isn't cleared in
/// place: an image mask, data in another file (`/F`), another colour space than a device one (Indexed, ICCBased), a JPEG of
/// another depth than 8 bits or with a `/ColorTransform` of its own, an image the dictionary gives
/// another depth than 8, a `/W` or `/H` other than its `/Width` or `/Height` or a `/CS` other than
/// its `/ColorSpace`, a JPEG 2000 image with alpha
/// or of another component count than its colour space, data that doesn't decode to its
/// dictionary's size, and a decode past what is left of `budget` (which refuses the run).
fn coded_samples(
    doc: &Document,
    s: &Stream,
    codec: Codec,
    w: usize,
    h: usize,
    defaults: bool,
    budget: &mut ImageBudget,
) -> Option<(Vec<u8>, usize, Option<&'static str>)> {
    // Where panics abort (the web build) the decoders give nothing, so the image is removed before
    // it pays: a payment past the allowance would refuse the whole run. Data in another file: a
    // reader may draw it instead of the copy cleared here, so the covered pixels would stay. An
    // image mask through any references, or under `/IM`, which PdfCraft's renderer reads first.
    let mask = [b"IM".as_slice(), b"ImageMask"]
        .iter()
        .any(|key| s.dict.get(key).is_some_and(|v| matches!(&*crate::globals::followed(doc, v), Object::Bool(true))));
    // The copy is 8-bit Flate, which PdfCraft's renderer draws at the depth `/BPC`, or else
    // `/BitsPerComponent`, gives, as it does JPEG 2000 (rescaled to it), so another one is refused.
    // It sizes the image by `/W` and `/H` before `/Width` and `/Height` too, so a copy of samples
    // sized by the long keys is refused unless the short ones are absent or agree.
    let absent_or = |key: &[u8], n: usize| {
        s.dict.get(key).is_none_or(|v| matches!(&*crate::globals::followed(doc, v), Object::Int(x) if usize::try_from(*x) == Ok(n)))
    };
    // And it reads the colour space from `/CS` before `/ColorSpace`, so a `/CS` the samples
    // weren't cleared by is refused too.
    let same_space = s
        .dict
        .get(b"CS")
        .is_none_or(|cs| s.dict.get(b"ColorSpace").is_some_and(|c| crate::globals::followed(doc, cs) == crate::globals::followed(doc, c)));
    let agree = absent_or(b"BPC", 8) && absent_or(b"BitsPerComponent", 8) && absent_or(b"W", w) && absent_or(b"H", h) && same_space;
    if cfg!(panic = "abort") || mask || data_elsewhere(doc, s) || !agree {
        return None;
    }
    let pixels = (w as u64).saturating_mul(h as u64);
    if codec == Codec::Dct {
        // shortcut: a `/ColorTransform` of the image's own is removed whole, since the decoder
        // follows the JPEG's markers; read it into `decode_dct` if such scans turn up.
        let transform = |p: &Object| crate::globals::followed(doc, p).as_dict().is_some_and(|p| p.contains(b"ColorTransform"));
        // The lone filter's parameters are a dictionary or the entry of a one-filter array, through
        // any references: `/DecodeParms`, or `/DP`, which PdfCraft's renderer reads first.
        let own_transform = |key: &[u8]| match s.dict.get(key).map(|p| crate::globals::followed(doc, p)).as_deref() {
            Some(Object::Array(a)) => a.iter().any(transform),
            Some(p) => transform(p),
            None => false,
        };
        if own_transform(b"DP") || own_transform(b"DecodeParms") || s.dict.int(b"BitsPerComponent") != Some(8) {
            return None;
        }
        let n = device_components(doc, s)?;
        if !budget.pay_jpeg(pixels.saturating_mul(n as u64), &s.raw) {
            return None;
        }
        return Some((pdfcraft_filters::decode_dct(&s.raw, w, h, n)?, n, None));
    }
    // The dictionary's colour space, when it gives one, is the one the page draws the samples in
    // (ISO 32000-2 §8.9.5.1, `/ColorSpace`); otherwise the file's own. A space that isn't a device
    // one is refused before paying, so it is removed whole rather than stopping the run. So is a
    // `/Decode`: PdfCraft's renderer applies it to JPEG 2000, a reader keeping to the standard
    // ignores it (§8.9.5.1), and a copy can't draw as both drew the original.
    if s.dict.contains(b"Decode") {
        return None;
    }
    // Without a colour space of the dictionary's the samples draw in the file's own, but the copy
    // has to name a device one, which a default colour space of the resources replaces (§8.6.5.6).
    if defaults && !s.dict.contains(b"ColorSpace") {
        return None;
    }
    let declared = if s.dict.contains(b"ColorSpace") { Some(device_components(doc, s)?) } else { None };
    // shortcut: JPEG 2000 pays as a JPEG of four components whatever it holds (its count is known
    // only once decoded); give it a rate of its own if a run of JPEG 2000 scans proves slower.
    if !budget.pay_jpeg(pixels.saturating_mul(4), &s.raw) {
        return None;
    }
    let jpx = pdfcraft_filters::decode_jpx(&s.raw, w, h, s.dict.contains(b"ColorSpace"))?;
    match declared {
        Some(n) => (n == jpx.components).then_some((jpx.data, jpx.components, None)),
        None => Some((jpx.data, jpx.components, Some(jpx.device?))),
    }
}

fn decode_and_clear(
    doc: &Document,
    s: &Stream,
    ctm: &Matrix,
    rects: &[[f64; 4]],
    defaults: bool,
    budget: &mut ImageBudget,
) -> Option<Option<Stream>> {
    // Separate masks can retain the original image data.
    if s.dict.contains(b"SMask") || s.dict.contains(b"Mask") {
        return None;
    }
    let codec = filters(s)?;
    // Group 3 on bytes is removed whole for now. The decoder reads it by its end-of-line codes
    // when the data starts with one, but PdfCraft's renderer draws such rows (the fill ending
    // each code on a byte) as other rows, so the pixels a mark covers on screen needn't be the
    // ones cleared.
    if codec == Codec::Fax && doc.fax_params(s).is_none_or(|p| p.k >= 0 && p.encoded_byte_align) {
        return None;
    }
    let (w, h) = (s.dict.int(b"Width")?, s.dict.int(b"Height")?);
    // Checked: two dimensions of 2^32 or more would overflow the product.
    if w <= 0 || h <= 0 || (w as u64).checked_mul(h as u64).is_none_or(|n| n > MAX_PIXELS) {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let mask = matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true)));
    let coded = if matches!(codec, Codec::Dct | Codec::Jpx) { Some(coded_samples(doc, s, codec, w, h, defaults, budget)?) } else { None };
    let (ncomp, bpc) = match &coded {
        Some((_, n, _)) => (*n, 8),
        None if mask => (1, 1),
        None => (components(doc, s)?, s.dict.int(b"BitsPerComponent")? as usize),
    };
    // JBIG2 codes one-bit images of one component (ISO 32000-2 §7.4.7).
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) || (codec == Codec::Jbig2 && (ncomp, bpc) != (1, 1)) {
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
    let allowance = if codec == Codec::Fax {
        w.checked_mul(h)?.checked_add(h.checked_mul(4)?)?.checked_add(4096)?
    } else {
        bytes.checked_add(h)?.checked_mul(3)?.checked_add(4096)?
    };
    // Through the document, which reads `/DecodeParms` given by reference (`Stream::decoded*`
    // alone would skip such a predictor, and the cleared bytes would then miss the covered pixels),
    // and refuses a JBIG2 page of another size than the image: the renderer draws the whole page
    // into the image, so the rows cleared wouldn't be the ones a mark covers on screen.
    let (mut data, jpx_space) = match coded {
        Some((data, _, space)) => (data, space),
        None => (budget.decode(doc, s, allowance).ok()?, None),
    };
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
    let mut dict = copy_dict(doc, s);
    if codec == Codec::Jpx {
        as_decoded_jpx(&mut dict, jpx_space);
    }
    Some(Some(smallest(dict, &data, w, h, ncomp == 1 && bpc == 1, codec == Codec::Jbig2)))
}

/// `s`'s dictionary for a copy coded again from its samples: without its length, decoding
/// parameters and alternates, and without the parameters of data in another file unless it has some.
fn copy_dict(doc: &Document, s: &Stream) -> Dict {
    let mut dict = s.dict.clone();
    for key in [b"Length".as_slice(), b"DecodeParms", b"DP", b"Alternates"] {
        dict.remove(key);
    }
    if !data_elsewhere(doc, s) {
        // Parameters for data in another file mean nothing without `/F`, but may name a dictionary.
        dict.remove(b"FFilter");
        dict.remove(b"FDecodeParms");
    }
    dict
}

/// Whether `s`'s data is in another file, which a reader may draw instead of what is here: a `/F`
/// that isn't null, through any references (a null entry is as if absent, and a reference to no
/// object is null, ISO 32000-2 §7.3.7 and §7.3.10). A ring of references counts as a file.
pub(crate) fn data_elsewhere(doc: &Document, s: &Stream) -> bool {
    s.dict.get(b"F").is_some_and(|f| !matches!(&*crate::globals::followed(doc, f), Object::Null))
}

/// What JPEG 2000 leaves to its file a Flate copy's `dict` has to say: 8-bit samples, and their
/// `space` when the dictionary names none. `/SMaskInData` means nothing to it (an image with
/// `/Decode` isn't cleared, see [`coded_samples`]).
fn as_decoded_jpx(dict: &mut Dict, space: Option<&'static str>) {
    dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    if let Some(space) = space {
        dict.set(b"ColorSpace".to_vec(), Object::name(space));
    }
    dict.remove(b"SMaskInData");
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
