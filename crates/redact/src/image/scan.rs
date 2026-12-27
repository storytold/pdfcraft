//! Validate scan geometry and decode complete images at their native resolution.
mod baseline;

use pdfcraft_cos::{Dict, Document, Object, Stream};
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

const MAX_BYTES: usize = 64 << 20;
const MAX_SIDE: usize = 16384;
const MAX_PIXELS: usize = 16 << 20;

pub(super) fn compressed(doc: &Document, s: &Stream) -> Option<Vec<u8>> {
    let f = doc.resolve(s.dict.get(b"Filter")?);
    let f = match &*f {
        Object::Array(a) if a.len() == 1 => doc.resolve(&a[0]),
        _ => f,
    };
    let name = f.as_name()?;
    matches!(name, b"DCTDecode" | b"DCT" | b"CCITTFaxDecode" | b"CCF" | b"JPXDecode").then(|| name.to_vec())
}

// JPX allows the PDF to omit colour space and bit depth. Only materialize
// these for a plain, unambiguous, eight-bit image. Never infer from length.
pub(super) fn jp2_defaults(s: &Stream) -> Option<Stream> {
    use hayro_jpeg2000::{ColorSpace as Cs, DecodeSettings, Image};
    if s.raw.len() > MAX_BYTES {
        return None;
    }
    let settings = DecodeSettings { strict: true, resolve_palette_indices: false, target_resolution: None };
    let img = Image::new(&s.raw, &settings).ok()?;
    let space = match img.color_space() {
        Cs::Gray => "DeviceGray",
        Cs::RGB => "DeviceRGB",
        Cs::CMYK => "DeviceCMYK",
        _ => return None,
    };
    let mut copy = s.clone();
    if !s.dict.contains(b"ColorSpace") {
        copy.dict.set(b"ColorSpace".to_vec(), Object::name(space));
    }
    if !s.dict.contains(b"BitsPerComponent") {
        copy.dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    }
    Some(copy)
}

pub(super) fn decode(doc: &Document, s: &Stream, filter: &[u8], (w, h, n, bits): (usize, usize, usize, usize)) -> Option<Vec<u8>> {
    if s.raw.len() > MAX_BYTES
        || w.max(h) > MAX_SIDE
        || w.checked_mul(h)? > MAX_PIXELS
        || s.dict.contains(b"ImageMask") && !matches!(s.dict.get(b"ImageMask"), Some(Object::Bool(false)))
    {
        return None;
    }
    let cs = doc.resolve(s.dict.get(b"ColorSpace")?);
    if !matches!(cs.as_name()?, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") {
        return None;
    }
    let parms = s.dict.get(b"DecodeParms").map(|p| doc.resolve(p));
    let parms = match parms.as_deref() {
        Some(Object::Array(a)) if a.len() == 1 => Some(doc.resolve(&a[0])),
        _ => parms,
    };
    let empty = Dict::new();
    let p = match parms.as_deref() {
        None | Some(Object::Null) => &empty,
        Some(Object::Dict(p)) => p,
        _ => return None,
    };
    if let Some(d) = s.dict.get(b"Decode") {
        let d = doc.resolve(d);
        let a = d.as_array()?;
        if a.len() != n * 2 || !a.iter().all(|v| doc.resolve(v).as_f64().is_some_and(|f| f.is_finite())) {
            return None;
        }
    }
    // Use only the decoded samples for the output image.
    match filter {
        b"DCTDecode" | b"DCT" if bits == 8 => {
            let transform = match p.get(b"ColorTransform") {
                None => None,
                Some(t) => Some(doc.resolve(t).as_int()?),
            };
            jpeg(&s.raw, w, h, n, transform)
        }
        b"CCITTFaxDecode" | b"CCF" if bits == 1 && n == 1 => fax(&s.raw, p, w, h),
        b"JPXDecode" if bits == 8 && !s.dict.contains(b"Decode") && p.iter().next().is_none() => {
            use hayro_jpeg2000::{ColorSpace as Cs, DecodeSettings, Image};
            let settings = DecodeSettings { strict: true, resolve_palette_indices: false, target_resolution: None };
            let img = Image::new(&s.raw, &settings).ok()?;
            if img.width() as usize != w
                || img.height() as usize != h
                || img.has_alpha()
                || img.original_bit_depth() != 8
                || !matches!((img.color_space(), n), (Cs::Gray, 1) | (Cs::RGB, 3) | (Cs::CMYK, 4))
            {
                return None;
            }
            img.decode().ok()
        }
        _ => None,
    }
}

fn jpeg(raw: &[u8], w: usize, h: usize, n: usize, transform: Option<i64>) -> Option<Vec<u8>> {
    use ColorSpace::{CMYK, Luma, RGB, YCCK, YCbCr};
    if !raw.starts_with(&[255, 216]) || !raw.ends_with(&[255, 217]) || !matches!(transform, None | Some(0 | 1)) {
        return None;
    }
    let opts = DecoderOptions::default().set_max_width(w).set_max_height(h).set_strict_mode(true);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(raw), opts);
    dec.decode_headers().ok()?;
    if dec.dimensions()? != (w, h) || usize::from(dec.info()?.components) != n {
        return None;
    }
    baseline::complete(raw, w, h, n)?;
    // Match the colour conventions of the Hayro PDF renderer.
    // PDF orientation is the image CTM, not EXIF. Preserve the actual ink
    // channels, including Adobe inversion: /Decode operates exactly once.
    let output = match (dec.input_colorspace()?, n) {
        (Luma, 1) => Luma,
        (YCbCr, 3) if transform == Some(0) => YCbCr,
        (YCbCr | RGB, 3) => RGB,
        (CMYK, 4) if transform != Some(1) => CMYK,
        (YCCK, 4) if transform != Some(0) => YCCK,
        _ => return None,
    };
    dec.set_options(opts.jpeg_set_out_colorspace(output));
    let mut data = dec.decode().ok()?;
    if output == YCCK {
        // Same YCCK -> PDF CMYK conversion as the renderer. K is already native.
        for px in data.as_chunks_mut::<4>().0 {
            let (y, cb, cr) = (px[0] as f32, px[1] as f32, px[2] as f32);
            px[0] = (434.456 - y - 1.402 * cr) as u8;
            px[1] = (119.541 - y + 0.344 * cb + 0.714 * cr) as u8;
            px[2] = (481.816 - y - 1.772 * cb) as u8;
        }
    }
    Some(data)
}

struct Rows {
    bytes: Vec<u8>,
    width: usize,
    x: usize,
    y: usize,
    bad: bool,
}
impl hayro_ccitt::Decoder for Rows {
    fn push_pixel(&mut self, white: bool) {
        if self.x >= self.width {
            self.bad = true;
            return;
        }
        let pos = self.y * self.width.div_ceil(8) + self.x / 8;
        if let Some(byte) = self.bytes.get_mut(pos) {
            if white {
                *byte |= 0x80 >> (self.x % 8);
            }
        } else {
            self.bad = true;
        }
        self.x += 1;
    }
    fn push_pixel_chunk(&mut self, white: bool, count: u32) {
        for _ in 0..count {
            for _ in 0..8 {
                self.push_pixel(white);
            }
        }
    }
    fn next_line(&mut self) {
        self.bad |= self.x != self.width;
        self.x = 0;
        self.y += 1;
    }
}
fn fax(raw: &[u8], p: &Dict, w: usize, h: usize) -> Option<Vec<u8>> {
    use hayro_ccitt::{DecodeSettings, DecoderContext, EncodingMode};
    let int = |key: &[u8], default| p.get(key).map_or(Some(default), Object::as_int);
    let flag = |key: &[u8], default| match p.get(key) {
        None => Some(default),
        Some(Object::Bool(b)) => Some(*b),
        _ => None,
    };
    let rows = int(b"Rows", 0)?;
    if int(b"Columns", 1728)? != w as i64 || (rows != 0 && rows != h as i64) || int(b"DamagedRowsBeforeError", 0)? != 0 {
        return None;
    }
    let settings = DecodeSettings {
        columns: w as u32,
        rows: h as u32,
        end_of_block: flag(b"EndOfBlock", true)?,
        end_of_line: flag(b"EndOfLine", false)?,
        rows_are_byte_aligned: flag(b"EncodedByteAlign", false)?,
        invert_black: flag(b"BlackIs1", false)?,
        encoding: match int(b"K", 0)? {
            ..=-1 => EncodingMode::Group4,
            0 => EncodingMode::Group3_1D,
            k => EncodingMode::Group3_2D { k: u32::try_from(k).ok()? },
        },
    };
    let mut rows = Rows { bytes: vec![0; w.div_ceil(8) * h], width: w, x: 0, y: 0, bad: false };
    let used = hayro_ccitt::decode(raw, &mut rows, &mut DecoderContext::new(settings)).ok()?;
    (used == raw.len() && !rows.bad && rows.y == h && rows.x == 0).then_some(rows.bytes)
}
