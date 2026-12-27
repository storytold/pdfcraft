//! Clearing the pixels of an image under redaction regions. The image is decoded, every pixel
//! whose transformed footprint overlaps a region is set to zero (no ink for image masks), and the result is
//! written as a new Flate image. Shared draws are handled separately.
//! Scan decoding requires a complete raster.

mod scan;

use pdfcraft_content::{Matrix, overlaps};
use pdfcraft_cos::{Dict, Document, Object, Stream};

/// Most pixels an image may have to be cleared in place (larger ones are removed).
const MAX_PIXELS: u64 = 64 << 20;

fn components(doc: &Document, s: &Stream) -> Option<usize> {
    let cs = doc.resolve(s.dict.get(b"ColorSpace")?);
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
            // /N lives in the ICC profile stream.
            match &*doc.resolve(cs.as_array()?.get(1)?) {
                Object::Stream(icc) => match icc.dict.int(b"N")? {
                    n @ (1 | 3 | 4) => n as usize,
                    _ => return None,
                },
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// `Ok(Some(copy))` with the covered pixels cleared, `Ok(None)` when no pixel overlaps,
/// `Err(())` when the image can't be cleared (the caller refuses).
#[allow(clippy::result_unit_err)]
pub(crate) fn clear(doc: &Document, s: &Stream, ctm: &Matrix, rects: &[[f64; 4]]) -> Result<Option<Stream>, ()> {
    decode_and_clear(doc, s, ctm, rects, false).ok_or(())
}

pub(crate) fn verified(doc: &Document, s: &Stream, ctm: &Matrix, rects: &[[f64; 4]]) -> bool {
    s.dict.name(b"Filter") == Some(b"FlateDecode")
        && !s.dict.contains(b"DecodeParms")
        && matches!(decode_and_clear(doc, s, ctm, rects, true), Some(Some(_)))
}

/// Keep the appearance of shared images consistent across pages.
pub(crate) fn shared(doc: &Document, s: &Stream) -> Option<Stream> {
    if scan::compressed(doc, s).is_none() {
        return Some(s.clone());
    }
    let (dict, data, _, _, _, _) = raster(doc, s)?;
    Some(Stream::flate(dict, &data))
}

fn raster(doc: &Document, s: &Stream) -> Option<(Dict, Vec<u8>, usize, usize, usize, usize)> {
    if [b"Mask".as_slice(), b"SMask", b"SMaskInData", b"F", b"OPI"].iter().any(|k| s.dict.contains(k))
        || s.dict.get(b"ImageMask").is_some_and(|v| !matches!(v, Object::Bool(_)))
    {
        return None;
    }
    let supported = |n: &[u8]| {
        matches!(
            n,
            b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW" | b"ASCII85Decode" | b"A85" | b"ASCIIHexDecode" | b"AHx" | b"RunLengthDecode" | b"RL"
        )
    };
    let ok = match s.dict.get(b"Filter") {
        None => true,
        Some(Object::Name(n)) => supported(n),
        Some(Object::Array(a)) => a.iter().all(|f| f.as_name().is_some_and(supported)),
        _ => false,
    };
    let codec = scan::compressed(doc, s);
    if !ok && codec.is_none() {
        return None;
    }
    let int = |key: &[u8]| doc.resolve(s.dict.get(key)?).as_int();
    let (w, h) = (int(b"Width")?, int(b"Height")?);
    if w <= 0 || h <= 0 || (w as u64).checked_mul(h as u64)? > MAX_PIXELS {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    let normalized;
    let s = if codec.as_deref() == Some(b"JPXDecode") && (!s.dict.contains(b"ColorSpace") || !s.dict.contains(b"BitsPerComponent")) {
        normalized = scan::jp2_defaults(s)?;
        &normalized
    } else {
        s
    };
    let mask = matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true)));
    let (ncomp, bpc) =
        if mask { (1, 1) } else { (components(doc, s)?, usize::try_from(doc.resolve(s.dict.get(b"BitsPerComponent")?).as_int()?).ok()?) };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let row = w.checked_mul(ncomp)?.checked_mul(bpc)?.div_ceil(8);
    let len = row.checked_mul(h)?;
    len.checked_mul(8)?;
    let mut dict = Dict::new();
    let data = if let Some(filter) = codec {
        // Use the properties required by the output raster.
        for key in
            [b"Type".as_slice(), b"Subtype", b"Width", b"Height", b"ColorSpace", b"BitsPerComponent", b"Decode", b"Interpolate", b"Intent", b"OC"]
        {
            if let Some(v) = s.dict.get(key) {
                dict.set(key.to_vec(), v.clone());
            }
        }
        scan::decode(doc, s, &filter, (w, h, ncomp, bpc))?
    } else {
        dict = s.dict.clone();
        for key in [b"Alternates".as_slice(), b"Metadata", b"Length", b"DecodeParms", b"Thumb"] {
            dict.remove(key);
        }
        s.decoded().ok()?
    };
    if data.len() != len {
        return None;
    }
    Some((dict, data, w, h, row, ncomp * bpc))
}

fn decode_and_clear(doc: &Document, s: &Stream, ctm: &Matrix, rects: &[[f64; 4]], verify: bool) -> Option<Option<Stream>> {
    let (dict, mut data, w, h, row, bits_per_pixel) = raster(doc, s)?;
    let mask = matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(true)));
    // Image masks: a sample of 0 paints unless /Decode is [1 0]; cleared samples must not paint.
    let clear_bit = if mask {
        let inverted = s.dict.get(b"Decode").and_then(Object::as_array).and_then(|d| d.first()).and_then(Object::as_f64) == Some(1.0);
        !inverted
    } else {
        false
    };

    let mut cleared = 0usize;
    for j in 0..h {
        // Image space: (0,0) is the bottom-left of the unit square; row 0 is the top.
        let top = 1.0 - j as f64 / h as f64;
        let bottom = 1.0 - (j + 1) as f64 / h as f64;
        let row_box = ctm.bbox([0., bottom, 1., top]);
        if !rects.iter().any(|r| overlaps(*r, row_box, 0.0)) {
            continue;
        }
        for i in 0..w {
            // A bounding box can clear extra samples on a skew, but never loses a corner.
            let pixel = ctm.bbox([i as f64 / w as f64, bottom, (i + 1) as f64 / w as f64, top]);
            if !rects.iter().any(|r| overlaps(*r, pixel, 0.0)) {
                continue;
            }
            cleared += 1;
            let start = j * row * 8 + i * bits_per_pixel;
            for bit in start..start + bits_per_pixel {
                let (byte, shift) = (bit / 8, 7 - bit % 8);
                if verify {
                    if (data[byte] & (1 << shift) != 0) != clear_bit {
                        return None;
                    }
                } else if clear_bit {
                    data[byte] |= 1 << shift;
                } else {
                    data[byte] &= !(1 << shift);
                }
            }
        }
    }
    if cleared == 0 {
        return Some(None);
    }
    Some(Some(if verify { s.clone() } else { Stream::flate(dict, &data) }))
}
