//! Convert colours: explicit color conversion of document assets (M11 parity `print.convert-colors`).
//!
//! Converts uncalibrated 4-component [`DeviceCMYK`] raster images to [`DeviceRGB`] using the
//! standard subtractive color model (ISO 32000-2 §10.3.5).
//!
//! To prevent color degradation in calibrated prepress workflows:
//! - Images with soft masks (`/SMask` or `/SMaskInData`, ISO 32000-2 Table 87), prepress
//!   production links (`/OPI`), colour-key `/Mask` arrays, `/ICCBased`, `/Separation`, or
//!   `/DeviceN` color spaces are **always** left untouched regardless of options.
//! - Documents with a calibrated document context (`/OutputIntents` with CMYK destinations,
//!   or inherited page/form `/DefaultCMYK` or `/DefaultRGB` resources) are skipped as a whole
//!   by default unless [`ConvertColorsOptions::ignore_document_profile`] is set.

use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use pdfcraft_cos::{Dict, Document, ImageBudget, ObjRef, Object, PdfString, Stream};
use pdfcraft_filters::{Filter, MAX_CHAIN, Params};
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::PrintError;

/// Conversion configuration options for [`convert_colors`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConvertColorsOptions {
    /// Convert uncalibrated DeviceCMYK rasters to DeviceRGB.
    pub to_rgb: bool,
    /// Override the document-level context guard (`/OutputIntents`, `/DefaultCMYK`, `/DefaultRGB`)
    /// and still convert uncalibrated `/DeviceCMYK` JPEGs. Does not convert `/ICCBased`,
    /// `/Separation`, or `/DeviceN` images, which are always left untouched.
    pub ignore_document_profile: bool,
}

impl Default for ConvertColorsOptions {
    fn default() -> Self {
        Self { to_rgb: true, ignore_document_profile: false }
    }
}

/// Reason the whole document was left unchanged before scanning individual images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentSkipReason {
    /// Document catalog declares a protected `/OutputIntents` entry (PDF/X, PDF/A, or CMYK intent).
    OutputIntent,
    /// A page or reachable Form XObject defines `/DefaultCMYK` or `/DefaultRGB`
    /// (or the Form traversal visit budget was exceeded conservatively).
    DefaultColorSpace,
    /// Both a protected `/OutputIntents` entry and a page/form default color space are present.
    OutputIntentAndDefaultColorSpace,
}

impl DocumentSkipReason {
    /// Stable machine-readable identifier for JSON / automation reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutputIntent => "output_intent",
            Self::DefaultColorSpace => "default_color_space",
            Self::OutputIntentAndDefaultColorSpace => "output_intent_and_default_color_space",
        }
    }

    /// Human-readable description for CLI output and diagnostics.
    pub fn description(self) -> &'static str {
        match self {
            Self::OutputIntent => "protected output intent (/OutputIntents)",
            Self::DefaultColorSpace => "page or form default color space (/DefaultCMYK or /DefaultRGB)",
            Self::OutputIntentAndDefaultColorSpace => {
                "protected output intent (/OutputIntents) and page or form default color space (/DefaultCMYK or /DefaultRGB)"
            }
        }
    }
}

impl std::fmt::Display for DocumentSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.description())
    }
}

/// Execution summary returned by [`convert_colors`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConvertColorsReport {
    /// Number of DeviceCMYK raster images successfully converted to DeviceRGB.
    pub converted: usize,
    /// Number of DeviceCMYK images skipped due to per-image fail-safe guards.
    pub skipped: usize,
    /// Set when the document-level context guard left the whole document untouched.
    pub document_skip_reason: Option<DocumentSkipReason>,
}

impl ConvertColorsReport {
    /// High-level outcome: `"skipped_document"` when the document-context guard left the
    /// document untouched, `"converted"` when at least one image was converted, or
    /// `"unchanged"` when the document was scanned and zero images were converted.
    pub fn outcome(&self) -> &'static str {
        if self.document_skip_reason.is_some() {
            "skipped_document"
        } else if self.converted > 0 {
            "converted"
        } else {
            "unchanged"
        }
    }
}

/// Converts subtractive CMYK samples (0..=255) to additive RGB (0..=255)
/// using the standard uncalibrated subtractive approximation (ISO 32000-2 §10.3.5):
/// `R = (1 - C) * (1 - K)`, `G = (1 - M) * (1 - K)`, `B = (1 - Y) * (1 - K)`.
#[inline]
pub fn cmyk_to_rgb(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let r = ((255 - u32::from(c)) * (255 - u32::from(k)) + 127) / 255;
    let g = ((255 - u32::from(m)) * (255 - u32::from(k)) + 127) / 255;
    let b = ((255 - u32::from(y)) * (255 - u32::from(k)) + 127) / 255;
    [r as u8, g as u8, b as u8]
}

/// Applies a 4-channel `/Decode` array `[min, max]` mapping sample `val` from `[0, 255]`
/// into the decoded range `[d0, d1]`, returning the normalized sample in `[0, 255]`.
#[inline]
fn apply_decode(val: u8, d0: f32, d1: f32) -> f32 {
    let v = f32::from(val) / 255.0;
    (d0 + v * (d1 - d0)).clamp(0.0, 1.0)
}

/// Reads and validates a 4-channel CMYK `/Decode` array from image dictionary `d`.
fn read_cmyk_decode(doc: &Document, d: &Dict) -> Option<[f32; 8]> {
    let raw = d.get(b"Decode")?;
    let resolved = doc.resolve(raw);
    let arr = resolved.as_array()?;
    if arr.len() != 8 {
        return None;
    }
    let mut out = [0.0f32; 8];
    for (i, item) in arr.iter().enumerate() {
        let val = doc.resolve(item);
        let num = val.as_f64()?;
        if let Some(slot) = out.get_mut(i) {
            *slot = num as f32;
        }
    }
    Some(out)
}

/// Largest CMYK JPEG, in pixels, that conversion decodes. Larger images are left unchanged.
const MAX_CMYK_JPEG_PIXELS: usize = 1 << 26;

/// Decodes raw JPEG bytes of a 4-component CMYK image into raw CMYK samples.
fn decode_cmyk_jpeg(data: &[u8], w: usize, h: usize, decode_parms_color_transform: Option<i64>) -> Option<Vec<u8>> {
    if w.checked_mul(h)? > MAX_CMYK_JPEG_PIXELS {
        return None;
    }
    let options = DecoderOptions::default().set_strict_mode(false).set_max_width(usize::from(u16::MAX)).set_max_height(usize::from(u16::MAX));
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    dec.decode_headers().ok()?;
    let input = dec.input_colorspace()?;
    if !matches!(input, ColorSpace::CMYK | ColorSpace::YCCK) || dec.dimensions()? != (w, h) {
        return None;
    }

    // ISO 32000-2 Table 13: check marker and DecodeParms contradiction
    if input == ColorSpace::CMYK && decode_parms_color_transform == Some(1) {
        return None;
    }
    if input == ColorSpace::YCCK && decode_parms_color_transform == Some(0) {
        return None;
    }

    dec.set_options(options.jpeg_set_out_colorspace(input));
    let mut px = dec.decode().ok()?;
    if px.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }

    if input == ColorSpace::YCCK {
        // ITU-T T.872: YCCK holds the C, M and Y ink amounts as YCbCr (C for R, M for G,
        // Y for B), and the complement of K. Decoding YCbCr therefore yields C, M and Y
        // ink directly, and only K needs inverting.
        for p in px.as_chunks_mut::<4>().0 {
            let (y, cb, cr) = (f32::from(p[0]), f32::from(p[1]) - 128.0, f32::from(p[2]) - 128.0);
            let sample = |v: f32| v.round().clamp(0.0, 255.0) as u8;
            p[0] = sample(y + 1.402 * cr);
            p[1] = sample(y - 0.344_136 * cb - 0.714_136 * cr);
            p[2] = sample(y + 1.772 * cb);
            p[3] = 255 - p[3];
        }
    }

    Some(px)
}

/// Whether the color space of image dictionary `d` is pure uncalibrated `/DeviceCMYK`.
fn is_pure_cmyk_space(doc: &Document, d: &Dict) -> bool {
    let Some(cs) = d.get(b"ColorSpace").map(|cs| doc.resolve(cs)) else { return false };
    match &*cs {
        Object::Name(name) => matches!(name.as_slice(), b"DeviceCMYK" | b"CMYK"),
        Object::Array(arr) => {
            let first = arr.first().map(|f| doc.resolve(f));
            first.as_deref().and_then(Object::as_name).is_some_and(|n| matches!(n, b"DeviceCMYK" | b"CMYK"))
        }
        _ => false,
    }
}

/// Maximum bytes of an `OutputConditionIdentifier` inspected (ISO 32000-1 Table 365).
const MAX_IDENTIFIER_BYTES: usize = 1024;

/// Decodes a PDF `text string` (ISO 32000-1 Table 365) or, leniently, a `name` object.
fn pdf_text_or_name(obj: &Object) -> Option<String> {
    match obj {
        Object::String(s) => {
            if s.bytes.len() <= MAX_IDENTIFIER_BYTES {
                Some(s.to_text())
            } else {
                // Even cut keeps UTF-16BE code units aligned.
                Some(PdfString { bytes: s.bytes[..MAX_IDENTIFIER_BYTES & !1].to_vec(), hex: s.hex }.to_text())
            }
        }
        Object::Name(n) => Some(String::from_utf8_lossy(&n[..n.len().min(MAX_IDENTIFIER_BYTES)]).into_owned()),
        _ => None,
    }
}

/// Checks whether the document catalog has a CMYK `/OutputIntents` dictionary.
fn has_cmyk_output_intents(doc: &Document) -> bool {
    let Some(root_ref) = doc.trailer().reference(b"Root") else { return false };
    let Object::Dict(catalog) = &*doc.get(root_ref) else { return false };
    let Some(intents_obj) = catalog.get(b"OutputIntents").map(|oi| doc.resolve(oi)) else { return false };
    let Some(arr) = intents_obj.as_array() else { return false };
    for item in arr {
        let resolved = doc.resolve(item);
        if let Some(d) = resolved.as_dict() {
            if let Some(subtype) = d.get(b"S").map(|s| doc.resolve(s))
                && (subtype.as_name() == Some(b"GTS_PDFX") || subtype.as_name() == Some(b"GTS_PDFA1"))
            {
                return true;
            }
            if let Some(info) = d.get(b"OutputConditionIdentifier").map(|o| doc.resolve(o))
                && let Some(text) = pdf_text_or_name(&info)
            {
                let upper = text.to_ascii_uppercase();
                if upper.contains("CGATS") || upper.contains("FOGRA") || upper.contains("SWOP") || upper.contains("GRACOL") {
                    return true;
                }
            }
            if let Some(profile) = d.get(b"DestOutputProfile").map(|p| doc.resolve(p))
                && let Object::Stream(ps) = &*profile
                && ps.dict.get(b"N").and_then(|v| doc.resolve(v).as_int()) == Some(4)
            {
                return true;
            }
        }
    }
    false
}

/// Upper bound on Form-dictionary visits per document. With a global visited set, each
/// reachable Form is enqueued at most once, so this is a hard cap on work. When exceeded,
/// return `true` conservatively so the document-wide skip fires.
const MAX_FORM_VISITS: usize = 10_000;

/// Whether any page, or any Form XObject reachable from a page, defines
/// `/DefaultCMYK` or `/DefaultRGB` in its `/Resources /ColorSpace` dictionary.
fn pages_have_default_colour_spaces(doc: &Document) -> bool {
    let mut visited: HashSet<ObjRef> = HashSet::new();
    let mut work = 0usize;
    for p in pdfcraft_model::pages(doc) {
        if dict_reaches_default(doc, &p.dict, &mut visited, &mut work) {
            return true;
        }
    }
    false
}

/// Breadth-first walk from `start` over Form XObjects, looking for a scope that
/// declares `/DefaultCMYK` or `/DefaultRGB`.
fn dict_reaches_default(doc: &Document, start: &Dict, visited: &mut HashSet<ObjRef>, work: &mut usize) -> bool {
    let mut queue: VecDeque<Dict> = VecDeque::new();
    queue.push_back(start.clone());
    while let Some(dict) = queue.pop_front() {
        *work += 1;
        if *work > MAX_FORM_VISITS {
            return true;
        }
        let Some(res_obj) = dict.get(b"Resources").map(|r| doc.resolve(r)) else { continue };
        let Some(res) = res_obj.as_dict() else { continue };
        if let Some(cs_obj) = res.get(b"ColorSpace").map(|cs| doc.resolve(cs))
            && let Some(cs_dict) = cs_obj.as_dict()
            && (cs_dict.contains(b"DefaultCMYK") || cs_dict.contains(b"DefaultRGB"))
        {
            return true;
        }
        let Some(xobj_obj) = res.get(b"XObject").map(|x| doc.resolve(x)) else { continue };
        let Some(xobj) = xobj_obj.as_dict() else { continue };
        for (_, val) in xobj.iter() {
            let Object::Ref(r) = val else { continue };
            if !visited.insert(*r) {
                continue;
            }
            if let Object::Stream(s) = &*doc.get(*r)
                && s.dict.name(b"Subtype") == Some(b"Form")
            {
                queue.push_back(s.dict.clone());
            }
        }
    }
    false
}

/// Extracts raw JPEG bytes and `/ColorTransform` from a stream whose `/Filter` (ISO 32000-1
/// Table 5: `name or array`) ends in `/DCTDecode` (or `/DCT`), decoding any preceding general
/// filters via `budget`.
fn extract_dct_stream<'a>(doc: &Document, s: &'a Stream, budget: &mut ImageBudget, max_jpeg_bytes: usize) -> Option<(Cow<'a, [u8]>, Option<i64>)> {
    if s.dict.contains(b"F") {
        return None;
    }
    let filter_obj = doc.resolve(s.dict.get(b"Filter")?);
    let (raw_filters, is_array): (Vec<Vec<u8>>, bool) = match &*filter_obj {
        Object::Name(n) => (vec![n.clone()], false),
        Object::Array(arr) => {
            let mut names = Vec::with_capacity(arr.len());
            for item in arr {
                let resolved = doc.resolve(item);
                let name = resolved.as_name()?;
                names.push(name.to_vec());
            }
            (names, true)
        }
        _ => return None,
    };

    let mut active: Vec<(usize, Filter)> = Vec::new();
    for (idx, name) in raw_filters.iter().enumerate() {
        let f = Filter::from_name(name);
        if f != Filter::Crypt {
            active.push((idx, f));
        }
    }
    if active.is_empty() || active.len() > MAX_CHAIN {
        return None;
    }

    let ((dct_raw_idx, last_filter), prefix_filters) = active.split_last()?;
    if *last_filter != Filter::Dct || !prefix_filters.iter().all(|(_, f)| f.is_decodable()) {
        return None;
    }

    let decode_parms = s.dict.get(b"DecodeParms").map(|p| doc.resolve(p));
    let mut color_transform = None;
    let mut prefix_chain: Vec<(Filter, Params)> = Vec::with_capacity(prefix_filters.len());

    let read_color_transform = |dict: &Dict| -> Option<Option<i64>> {
        match dict.get(b"ColorTransform").map(|c| doc.resolve(c)).as_deref() {
            None => Some(None),
            Some(Object::Int(v)) => Some(Some(*v)),
            Some(_) => None,
        }
    };
    let read_params = |dict: &Dict| -> Params {
        let get = |k: &[u8], default: i64| dict.get(k).and_then(|v| doc.resolve(v).as_int()).unwrap_or(default);
        Params {
            predictor: get(b"Predictor", 1),
            colors: get(b"Colors", 1),
            bits_per_component: get(b"BitsPerComponent", 8),
            columns: get(b"Columns", 1),
            early_change: get(b"EarlyChange", 1),
        }
    };

    match decode_parms.as_deref() {
        None | Some(Object::Null) => {
            for (_, f) in prefix_filters {
                prefix_chain.push((f.clone(), Params::default()));
            }
        }
        Some(Object::Dict(pd)) if raw_filters.len() == 1 => {
            color_transform = read_color_transform(pd)?;
        }
        Some(Object::Array(pa)) if is_array && pa.len() == raw_filters.len() => {
            let dct_parm = doc.resolve(&pa[*dct_raw_idx]);
            color_transform = match &*dct_parm {
                Object::Null => None,
                Object::Dict(pd) => read_color_transform(pd)?,
                _ => return None,
            };
            for (raw_idx, f) in prefix_filters {
                let p_obj = doc.resolve(&pa[*raw_idx]);
                let params = match &*p_obj {
                    Object::Dict(pd) => read_params(pd),
                    _ => Params::default(),
                };
                prefix_chain.push((f.clone(), params));
            }
        }
        _ => return None,
    }

    if prefix_chain.is_empty() {
        Some((Cow::Borrowed(&s.raw), color_transform))
    } else {
        let jpeg_bytes = budget.decode_chain(&prefix_chain, &s.raw, max_jpeg_bytes).ok()?;
        Some((Cow::Owned(jpeg_bytes), color_transform))
    }
}

/// Converts eligible DeviceCMYK raster images in `doc` to DeviceRGB.
pub fn convert_colors(doc: &mut Document, options: ConvertColorsOptions) -> Result<ConvertColorsReport, PrintError> {
    if !options.to_rgb {
        return Ok(ConvertColorsReport::default());
    }

    if !options.ignore_document_profile {
        let reason = match (has_cmyk_output_intents(doc), pages_have_default_colour_spaces(doc)) {
            (true, true) => Some(DocumentSkipReason::OutputIntentAndDefaultColorSpace),
            (true, false) => Some(DocumentSkipReason::OutputIntent),
            (false, true) => Some(DocumentSkipReason::DefaultColorSpace),
            (false, false) => None,
        };
        if let Some(reason) = reason {
            return Ok(ConvertColorsReport { converted: 0, skipped: 0, document_skip_reason: Some(reason) });
        }
    }

    let mut report = ConvertColorsReport::default();
    let mut budget = ImageBudget::new(doc);
    let image_refs: Vec<ObjRef> = doc
        .scan_objects()
        .filter_map(|(r, obj)| {
            let Object::Stream(s) = &*obj else { return None };
            if s.dict.get(b"Subtype").map(|st| doc.resolve(st)).as_deref().and_then(Object::as_name) != Some(b"Image") {
                return None;
            }
            if !is_pure_cmyk_space(doc, &s.dict) {
                return None;
            }
            Some(r)
        })
        .collect();

    for r in image_refs {
        let Object::Stream(s) = &*doc.get(r) else { continue };
        let d = &s.dict;

        // Strict fail-safe guards per ISO 32000-2 & prepress rules:
        let colour_key_mask = matches!(d.get(b"Mask").map(|m| doc.resolve(m)).as_deref(), Some(Object::Array(_)));
        if d.contains(b"SMask") || d.contains(b"SMaskInData") || d.contains(b"OPI") || colour_key_mask {
            report.skipped += 1;
            continue;
        }

        // Only 8-bit components:
        let bpc = d.get(b"BitsPerComponent").and_then(|v| doc.resolve(v).as_int());
        if bpc != Some(8) {
            report.skipped += 1;
            continue;
        }

        let (Some(w), Some(h)) = (d.get(b"Width").and_then(|v| doc.resolve(v).as_int()), d.get(b"Height").and_then(|v| doc.resolve(v).as_int()))
        else {
            report.skipped += 1;
            continue;
        };
        let (Ok(wu), Ok(hu)) = (usize::try_from(w), usize::try_from(h)) else {
            report.skipped += 1;
            continue;
        };
        if wu == 0 || hu == 0 {
            report.skipped += 1;
            continue;
        }

        let max_jpeg_bytes = wu.checked_mul(hu).and_then(|px| px.checked_mul(4)).unwrap_or(0).saturating_add(64 << 10).min(pdfcraft_cos::MAX_DECODED);
        let Some((jpeg_bytes, color_transform)) = extract_dct_stream(doc, s, &mut budget, max_jpeg_bytes) else {
            // Non-JPEG streams (e.g. FlateDecode or uncompressed) are currently preserved safely.
            report.skipped += 1;
            continue;
        };

        let Some(samples) = decode_cmyk_jpeg(&jpeg_bytes, wu, hu, color_transform) else {
            report.skipped += 1;
            continue;
        };

        if samples.len() < wu.checked_mul(hu).and_then(|px| px.checked_mul(4)).unwrap_or(0) {
            report.skipped += 1;
            continue;
        }

        let decode = read_cmyk_decode(doc, d);
        let mut rgb_samples = Vec::with_capacity(wu.checked_mul(hu).and_then(|px| px.checked_mul(3)).unwrap_or(0));

        for chunk in samples.as_chunks::<4>().0 {
            let (c, m, y, k) = match decode {
                Some([c0, c1, m0, m1, y0, y1, k0, k1]) => {
                    let k_norm = apply_decode(chunk[3], k0, k1);
                    let kf = 1.0 - k_norm;
                    let c_norm = apply_decode(chunk[0], c0, c1);
                    let m_norm = apply_decode(chunk[1], m0, m1);
                    let y_norm = apply_decode(chunk[2], y0, y1);
                    let r = (255.0 * (1.0 - c_norm) * kf).round().clamp(0.0, 255.0) as u8;
                    let g = (255.0 * (1.0 - m_norm) * kf).round().clamp(0.0, 255.0) as u8;
                    let b = (255.0 * (1.0 - y_norm) * kf).round().clamp(0.0, 255.0) as u8;
                    rgb_samples.push(r);
                    rgb_samples.push(g);
                    rgb_samples.push(b);
                    continue;
                }
                None => (chunk[0], chunk[1], chunk[2], chunk[3]),
            };
            rgb_samples.extend_from_slice(&cmyk_to_rgb(c, m, y, k));
        }

        // Re-encode as JPEG (Quality 85 matches Acrobat High):
        let mut encoded = Vec::new();
        let encoder = JpegEncoder::new_with_quality(&mut encoded, 85);
        if encoder.write_image(&rgb_samples, wu as u32, hu as u32, ExtendedColorType::Rgb8).is_err() {
            report.skipped += 1;
            continue;
        }

        let mut new_dict = d.clone();
        new_dict.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
        new_dict.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        new_dict.set(b"Length".to_vec(), Object::Int(encoded.len() as i64));
        new_dict.remove(b"Decode");
        new_dict.remove(b"DecodeParms");

        doc.set(r, Object::Stream(Stream::from_raw(new_dict, encoded)));
        report.converted += 1;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmyk_to_rgb_subtractive_math() {
        // Pure black K=255 -> RGB (0, 0, 0)
        assert_eq!(cmyk_to_rgb(0, 0, 0, 255), [0, 0, 0]);
        // Pure white -> RGB (255, 255, 255)
        assert_eq!(cmyk_to_rgb(0, 0, 0, 0), [255, 255, 255]);
        // Pure Cyan -> RGB (0, 255, 255)
        assert_eq!(cmyk_to_rgb(255, 0, 0, 0), [0, 255, 255]);
        // Pure Magenta -> RGB (255, 0, 255)
        assert_eq!(cmyk_to_rgb(0, 255, 0, 0), [255, 0, 255]);
        // Pure Yellow -> RGB (255, 255, 0)
        assert_eq!(cmyk_to_rgb(0, 0, 255, 0), [255, 255, 0]);
    }

    #[test]
    fn decode_array_inversion() {
        // Inverted decode [1.0, 0.0]
        assert_eq!(apply_decode(0, 1.0, 0.0), 1.0);
        assert_eq!(apply_decode(255, 1.0, 0.0), 0.0);
        // Identity decode [0.0, 1.0]
        assert_eq!(apply_decode(128, 0.0, 1.0), 128.0 / 255.0);
    }

    #[test]
    fn convert_colors_guards_smask_and_opi() {
        let mut doc = Document::new_empty();

        let mut dict = Dict::new();
        dict.set(b"Subtype".to_vec(), Object::name("Image"));
        dict.set(b"Width".to_vec(), Object::Int(10));
        dict.set(b"Height".to_vec(), Object::Int(10));
        dict.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        dict.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        dict.set(b"SMask".to_vec(), Object::Dict(Dict::new()));

        let r = doc.add(Object::Stream(Stream::from_raw(dict, vec![0u8; 100])));
        let report = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();

        assert_eq!(report.converted, 0);
        assert_eq!(report.skipped, 1);
        let Object::Stream(s) = &*doc.get(r) else { panic!() };
        assert_eq!(s.dict.get(b"ColorSpace").unwrap().as_name(), Some(b"DeviceCMYK".as_slice()));
    }

    #[test]
    fn form_local_default_colour_space_skips_conversion() {
        let mut doc = Document::new_empty();

        // A form with a form-local /DefaultCMYK in its resources.
        let mut form_res = Dict::new();
        let mut form_cs = Dict::new();
        form_cs.set(b"DefaultCMYK".to_vec(), Object::name("DeviceCMYK"));
        form_res.set(b"ColorSpace".to_vec(), Object::Dict(form_cs));
        let mut form_dict = Dict::new();
        form_dict.set(b"Subtype".to_vec(), Object::name("Form"));
        form_dict.set(b"BBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 1.into(), 1.into()]));
        form_dict.set(b"Resources".to_vec(), Object::Dict(form_res));
        let form = doc.add(Object::Stream(Stream::from_raw(form_dict, vec![])));

        // Direct test: empty page resources return false, while the form's resources return true.
        assert!(!dict_reaches_default(&doc, &Dict::new(), &mut HashSet::new(), &mut 0));
        let Object::Stream(s) = &*doc.get(form) else { panic!() };
        assert!(dict_reaches_default(&doc, &s.dict, &mut HashSet::new(), &mut 0));

        // Page referencing the form via /XObject also detects the form-local default.
        let mut xobj = Dict::new();
        xobj.set(b"Fm0".to_vec(), Object::Ref(form));
        let mut page_res = Dict::new();
        page_res.set(b"XObject".to_vec(), Object::Dict(xobj));
        let mut page_dict = Dict::new();
        page_dict.set(b"Resources".to_vec(), Object::Dict(page_res));
        assert!(dict_reaches_default(&doc, &page_dict, &mut HashSet::new(), &mut 0));
    }

    #[test]
    fn form_traversal_work_is_bounded_on_adversarial_graphs() {
        // Deterministic pseudo-random generator; no external crate.
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        for case in 0..64 {
            let mut doc = Document::new_empty();
            const FORMS: usize = 60;
            let mut form_refs: Vec<ObjRef> = Vec::new();
            for _ in 0..FORMS {
                let mut xobjects = Dict::new();
                let entries = (next() % 9) as usize;
                for k in 0..entries {
                    let name = format!("E{k}").into_bytes();
                    let target = if form_refs.is_empty() || next() % 3 == 0 {
                        // Non-Form XObject: skipped by the subtype filter.
                        let mut d = Dict::new();
                        d.set(b"Type".to_vec(), Object::name("XObject"));
                        doc.add(Object::Stream(Stream::from_raw(d, vec![])))
                    } else {
                        // Earlier Form, possibly shared many times or cyclic.
                        form_refs[(next() as usize) % form_refs.len()]
                    };
                    xobjects.set(name, Object::Ref(target));
                }
                let mut res = Dict::new();
                res.set(b"XObject".to_vec(), Object::Dict(xobjects));
                let mut form = Dict::new();
                form.set(b"Subtype".to_vec(), Object::name("Form"));
                form.set(b"BBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 1.into(), 1.into()]));
                form.set(b"Resources".to_vec(), Object::Dict(res));
                form_refs.push(doc.add(Object::Stream(Stream::from_raw(form, vec![]))));
            }

            let mut page_res = Dict::new();
            let mut xobjects = Dict::new();
            xobjects.set(b"F".to_vec(), Object::Ref(*form_refs.last().unwrap()));
            page_res.set(b"XObject".to_vec(), Object::Dict(xobjects));
            let mut page = Dict::new();
            page.set(b"Resources".to_vec(), Object::Dict(page_res));
            let page_ref = doc.add(Object::Dict(page));
            let Object::Dict(pd) = &*doc.get(page_ref) else { panic!() };

            let mut visited: HashSet<ObjRef> = HashSet::new();
            let mut work = 0usize;
            let start = std::time::Instant::now();
            let _ = dict_reaches_default(&doc, pd, &mut visited, &mut work);
            let elapsed = start.elapsed();

            assert!(elapsed.as_millis() < 500, "case {case}: {elapsed:?}");
            assert!(work <= MAX_FORM_VISITS + 1, "case {case}: work={work}");
        }
    }

    fn four_component_cmyk_jpeg(w: u16, h: u16, adobe: Option<u8>, sample: [u8; 4]) -> Vec<u8> {
        fn put(bits: &mut Vec<bool>, value: u32, n: u32) {
            bits.extend((0..n).rev().map(|i| value >> i & 1 == 1));
        }
        let mut v = vec![0xFF, 0xD8];
        if let Some(t) = adobe {
            v.extend_from_slice(&[0xFF, 0xEE, 0, 14, b'A', b'd', b'o', b'b', b'e', 0, 100, 0, 0, 0, 0, t]);
        }
        v.extend_from_slice(&[0xFF, 0xDB, 0, 67, 0]);
        v.extend_from_slice(&[1; 64]);
        v.extend_from_slice(&[0xFF, 0xC0, 0, 20, 8]);
        v.extend_from_slice(&h.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.push(4);
        for id in 1..=4 {
            v.extend_from_slice(&[id, 0x11, 0]);
        }
        v.extend_from_slice(&[0xFF, 0xC4, 0, 31, 0x00, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        v.extend(0..12u8);
        v.extend_from_slice(&[0xFF, 0xC4, 0, 20, 0x10, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        v.extend_from_slice(&[0xFF, 0xDA, 0, 14, 4, 1, 0, 2, 0, 3, 0, 4, 0, 0, 63, 0]);
        let mut bits = Vec::new();
        let mut pred = [0i32; 4];
        for _by in 0..h / 8 {
            for _bx in 0..w / 8 {
                for (c, s) in sample.into_iter().enumerate() {
                    let dc = (i32::from(s) - 128) * 8;
                    let diff = dc - pred[c];
                    pred[c] = dc;
                    let category = 32 - diff.unsigned_abs().leading_zeros();
                    put(&mut bits, category, 4);
                    put(&mut bits, if diff < 0 { (diff + (1 << category) - 1) as u32 } else { diff as u32 }, category);
                    put(&mut bits, 0, 1);
                }
            }
        }
        bits.resize(bits.len().div_ceil(8) * 8, true);
        for byte in bits.chunks(8).map(|b| b.iter().fold(0u8, |a, &x| a << 1 | u8::from(x))) {
            v.push(byte);
            if byte == 0xFF {
                v.push(0);
            }
        }
        v.extend_from_slice(&[0xFF, 0xD9]);
        v
    }

    #[test]
    fn output_intent_text_string_skips_conversion() {
        let mut doc = Document::new_empty();
        let root_ref = doc.root().unwrap();

        let mut intent = Dict::new();
        intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
        // Non-GTS_PDFX subtype so OutputConditionIdentifier is the deciding check.
        intent.set(b"S".to_vec(), Object::name("ISO_PDFE1"));
        intent.set(b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::literal(b"FOGRA39")));
        doc.update_dict(root_ref, |cat| {
            cat.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(intent)]));
        })
        .unwrap();

        let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);
        let mut img = Dict::new();
        img.set(b"Subtype".to_vec(), Object::name("Image"));
        img.set(b"Width".to_vec(), Object::Int(8));
        img.set(b"Height".to_vec(), Object::Int(8));
        img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let r = doc.add(Object::Stream(Stream::from_raw(img, jpeg)));

        let report = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report.converted, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.document_skip_reason, Some(DocumentSkipReason::OutputIntent));
        assert_eq!(report.outcome(), "skipped_document");
        assert_eq!(DocumentSkipReason::OutputIntent.as_str(), "output_intent");
        let Object::Stream(s) = &*doc.get(r) else { panic!() };
        assert_eq!(s.dict.name(b"ColorSpace"), Some(b"DeviceCMYK".as_slice()));

        // UTF-16BE text string also triggers the guard; non-CMYK identifier does not.
        doc.update_dict(root_ref, |cat| {
            let mut utf16_intent = Dict::new();
            utf16_intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
            utf16_intent.set(b"S".to_vec(), Object::name("ISO_PDFE1"));
            utf16_intent.set(b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::text("FOGRA39")));
            cat.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(utf16_intent)]));
        })
        .unwrap();
        assert!(has_cmyk_output_intents(&doc));

        doc.update_dict(root_ref, |cat| {
            let mut rgb_intent = Dict::new();
            rgb_intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
            rgb_intent.set(b"S".to_vec(), Object::name("ISO_PDFE1"));
            rgb_intent.set(b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::literal(b"sRGB IEC61966-2.1")));
            cat.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(rgb_intent)]));
        })
        .unwrap();
        assert!(!has_cmyk_output_intents(&doc));
    }

    #[test]
    fn filter_array_and_multifilter_cmyk_jpeg_are_converted() {
        let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);

        // 1. /Filter [/DCTDecode] with /DecodeParms [<< /ColorTransform 0 >>]
        let mut doc = Document::new_empty();
        let mut parms = Dict::new();
        parms.set(b"ColorTransform".to_vec(), Object::Int(0));
        let mut img = Dict::new();
        img.set(b"Subtype".to_vec(), Object::name("Image"));
        img.set(b"Width".to_vec(), Object::Int(8));
        img.set(b"Height".to_vec(), Object::Int(8));
        img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img.set(b"Filter".to_vec(), Object::Array(vec![Object::name("DCTDecode")]));
        img.set(b"DecodeParms".to_vec(), Object::Array(vec![Object::Dict(parms)]));
        let r = doc.add(Object::Stream(Stream::from_raw(img, jpeg.clone())));

        let report = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report.converted, 1);
        assert_eq!(report.skipped, 0);
        let Object::Stream(s) = &*doc.get(r) else { panic!() };
        assert_eq!(s.dict.name(b"ColorSpace"), Some(b"DeviceRGB".as_slice()));

        // 1b. /Filter [/DCTDecode] with direct dictionary /DecodeParms << /ColorTransform 0 >>
        let mut doc_dict_parms = Document::new_empty();
        let mut parms_direct = Dict::new();
        parms_direct.set(b"ColorTransform".to_vec(), Object::Int(0));
        let mut img_direct = Dict::new();
        img_direct.set(b"Subtype".to_vec(), Object::name("Image"));
        img_direct.set(b"Width".to_vec(), Object::Int(8));
        img_direct.set(b"Height".to_vec(), Object::Int(8));
        img_direct.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img_direct.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img_direct.set(b"Filter".to_vec(), Object::Array(vec![Object::name("DCTDecode")]));
        img_direct.set(b"DecodeParms".to_vec(), Object::Dict(parms_direct));
        let r_direct = doc_dict_parms.add(Object::Stream(Stream::from_raw(img_direct, jpeg.clone())));

        let report_direct = convert_colors(&mut doc_dict_parms, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report_direct.converted, 1);
        assert_eq!(report_direct.skipped, 0);
        let Object::Stream(s_direct) = &*doc_dict_parms.get(r_direct) else { panic!() };
        assert_eq!(s_direct.dict.name(b"ColorSpace"), Some(b"DeviceRGB".as_slice()));

        // 2. Multi-filter /Filter [/FlateDecode /DCTDecode] with /DecodeParms [null << /ColorTransform 0 >>]
        let mut doc_multi = Document::new_empty();
        let mut parms_multi = Dict::new();
        parms_multi.set(b"ColorTransform".to_vec(), Object::Int(0));
        let mut img_multi = Dict::new();
        img_multi.set(b"Subtype".to_vec(), Object::name("Image"));
        img_multi.set(b"Width".to_vec(), Object::Int(8));
        img_multi.set(b"Height".to_vec(), Object::Int(8));
        img_multi.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img_multi.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img_multi.set(b"Filter".to_vec(), Object::Array(vec![Object::name("FlateDecode"), Object::name("DCTDecode")]));
        img_multi.set(b"DecodeParms".to_vec(), Object::Array(vec![Object::Null, Object::Dict(parms_multi)]));
        let flate_jpeg = pdfcraft_filters::encode_flate(&jpeg);
        doc_multi.add(Object::Stream(Stream::from_raw(img_multi, flate_jpeg)));

        let report_multi = convert_colors(&mut doc_multi, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report_multi.converted, 1);
        assert_eq!(report_multi.skipped, 0);

        // 3. Contradictory /DecodeParms [<< /ColorTransform 1 >>] on plain CMYK JPEG is safely skipped.
        let mut doc_bad = Document::new_empty();
        let mut bad_parms = Dict::new();
        bad_parms.set(b"ColorTransform".to_vec(), Object::Int(1));
        let mut img_bad = Dict::new();
        img_bad.set(b"Subtype".to_vec(), Object::name("Image"));
        img_bad.set(b"Width".to_vec(), Object::Int(8));
        img_bad.set(b"Height".to_vec(), Object::Int(8));
        img_bad.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img_bad.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img_bad.set(b"Filter".to_vec(), Object::Array(vec![Object::name("DCTDecode")]));
        img_bad.set(b"DecodeParms".to_vec(), Object::Array(vec![Object::Dict(bad_parms)]));
        doc_bad.add(Object::Stream(Stream::from_raw(img_bad, jpeg)));

        let report_bad = convert_colors(&mut doc_bad, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report_bad.converted, 0);
        assert_eq!(report_bad.skipped, 1);
    }

    #[test]
    fn default_color_space_and_combined_document_skip_reasons_are_reported() {
        let mut doc = Document::new_empty();
        let pages_ref = doc.trailer().reference(b"Root").and_then(|r| {
            let Object::Dict(cat) = &*doc.get(r) else { return None };
            cat.reference(b"Pages")
        });
        let pages_ref = pages_ref.unwrap();

        let mut cs_dict = Dict::new();
        cs_dict.set(b"DefaultCMYK".to_vec(), Object::name("DeviceCMYK"));
        let mut res = Dict::new();
        res.set(b"ColorSpace".to_vec(), Object::Dict(cs_dict));
        let mut page = Dict::new();
        page.set(b"Type".to_vec(), Object::name("Page"));
        page.set(b"Parent".to_vec(), Object::Ref(pages_ref));
        page.set(b"Resources".to_vec(), Object::Dict(res));
        let page_ref = doc.add(Object::Dict(page));
        doc.update_dict(pages_ref, |pages| {
            pages.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page_ref)]));
            pages.set(b"Count".to_vec(), Object::Int(1));
        })
        .unwrap();

        let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);
        let mut img = Dict::new();
        img.set(b"Subtype".to_vec(), Object::name("Image"));
        img.set(b"Width".to_vec(), Object::Int(8));
        img.set(b"Height".to_vec(), Object::Int(8));
        img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let img_ref = doc.add(Object::Stream(Stream::from_raw(img, jpeg)));

        let report_cs = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report_cs.converted, 0);
        assert_eq!(report_cs.skipped, 0);
        assert_eq!(report_cs.document_skip_reason, Some(DocumentSkipReason::DefaultColorSpace));
        assert_eq!(report_cs.outcome(), "skipped_document");
        assert_eq!(DocumentSkipReason::DefaultColorSpace.as_str(), "default_color_space");
        assert!(DocumentSkipReason::DefaultColorSpace.description().contains("/DefaultCMYK"));
        assert_eq!(DocumentSkipReason::DefaultColorSpace.to_string(), DocumentSkipReason::DefaultColorSpace.description());
        let Object::Stream(s) = &*doc.get(img_ref) else { panic!() };
        assert_eq!(s.dict.name(b"ColorSpace"), Some(b"DeviceCMYK".as_slice()));

        // Adding a protected OutputIntent yields OutputIntentAndDefaultColorSpace.
        let root_ref = doc.root().unwrap();
        let mut intent = Dict::new();
        intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
        intent.set(b"S".to_vec(), Object::name("GTS_PDFX"));
        doc.update_dict(root_ref, |cat| {
            cat.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(intent)]));
        })
        .unwrap();

        let report_both = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report_both.converted, 0);
        assert_eq!(report_both.skipped, 0);
        assert_eq!(report_both.document_skip_reason, Some(DocumentSkipReason::OutputIntentAndDefaultColorSpace));
        assert_eq!(report_both.outcome(), "skipped_document");
        assert_eq!(DocumentSkipReason::OutputIntentAndDefaultColorSpace.as_str(), "output_intent_and_default_color_space");
        assert!(DocumentSkipReason::OutputIntentAndDefaultColorSpace.description().contains("/OutputIntents"));
        assert!(DocumentSkipReason::OutputIntentAndDefaultColorSpace.description().contains("/DefaultCMYK"));
        assert_eq!(
            DocumentSkipReason::OutputIntentAndDefaultColorSpace.to_string(),
            DocumentSkipReason::OutputIntentAndDefaultColorSpace.description()
        );
    }

    #[test]
    fn ignore_document_profile_overrides_intent_but_leaves_iccbased_and_separation_untouched() {
        let mut doc = Document::new_empty();
        let root_ref = doc.root().unwrap();
        let mut intent = Dict::new();
        intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
        intent.set(b"S".to_vec(), Object::name("GTS_PDFX"));
        doc.update_dict(root_ref, |cat| {
            cat.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(intent)]));
        })
        .unwrap();

        let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);
        let mut cmyk_img = Dict::new();
        cmyk_img.set(b"Subtype".to_vec(), Object::name("Image"));
        cmyk_img.set(b"Width".to_vec(), Object::Int(8));
        cmyk_img.set(b"Height".to_vec(), Object::Int(8));
        cmyk_img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        cmyk_img.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        cmyk_img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let cmyk_ref = doc.add(Object::Stream(Stream::from_raw(cmyk_img, jpeg.clone())));

        let mut icc_profile_dict = Dict::new();
        icc_profile_dict.set(b"N".to_vec(), Object::Int(4));
        let icc_profile_ref = doc.add(Object::Stream(Stream::from_raw(icc_profile_dict, vec![0u8; 16])));
        let mut icc_img = Dict::new();
        icc_img.set(b"Subtype".to_vec(), Object::name("Image"));
        icc_img.set(b"Width".to_vec(), Object::Int(8));
        icc_img.set(b"Height".to_vec(), Object::Int(8));
        icc_img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        icc_img.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("ICCBased"), Object::Ref(icc_profile_ref)]));
        icc_img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let icc_ref = doc.add(Object::Stream(Stream::from_raw(icc_img, jpeg.clone())));

        let mut sep_img = Dict::new();
        sep_img.set(b"Subtype".to_vec(), Object::name("Image"));
        sep_img.set(b"Width".to_vec(), Object::Int(8));
        sep_img.set(b"Height".to_vec(), Object::Int(8));
        sep_img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        sep_img.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("Separation"), Object::name("Spot"), Object::name("DeviceCMYK")]));
        sep_img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let sep_ref = doc.add(Object::Stream(Stream::from_raw(sep_img, jpeg)));

        let options = ConvertColorsOptions { to_rgb: true, ignore_document_profile: true };
        let report = convert_colors(&mut doc, options).unwrap();
        assert_eq!(report.document_skip_reason, None);
        assert_eq!(report.outcome(), "converted");
        assert_eq!(report.converted, 1);
        assert_eq!(report.skipped, 0);

        let Object::Stream(s_cmyk) = &*doc.get(cmyk_ref) else { panic!() };
        assert_eq!(s_cmyk.dict.name(b"ColorSpace"), Some(b"DeviceRGB".as_slice()));

        let Object::Stream(s_icc) = &*doc.get(icc_ref) else { panic!() };
        assert_eq!(
            s_icc.dict.get(b"ColorSpace").and_then(Object::as_array).and_then(|a| a.first()).and_then(Object::as_name),
            Some(b"ICCBased".as_slice())
        );

        let Object::Stream(s_sep) = &*doc.get(sep_ref) else { panic!() };
        assert_eq!(
            s_sep.dict.get(b"ColorSpace").and_then(Object::as_array).and_then(|a| a.first()).and_then(Object::as_name),
            Some(b"Separation".as_slice())
        );
    }

    #[test]
    fn empty_unprofiled_document_reports_unchanged_outcome() {
        let mut doc = Document::new_empty();
        let report = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report.converted, 0);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.document_skip_reason, None);
        assert_eq!(report.outcome(), "unchanged");
    }

    #[test]
    fn ycck_samples_decode_to_cmyk_inks() {
        // Stored YCCK against the inks it carries: YCbCr holds C, M and Y as ink amounts
        // (ITU-T T.872), while Adobe stores K complemented.
        let cases: [([u8; 4], [u8; 4]); 5] = [
            // White: no ink at all.
            ([0, 128, 128, 255], [0, 0, 0, 0]),
            // Black from K alone.
            ([0, 128, 128, 0], [0, 0, 0, 255]),
            // Black from C, M and Y ink alone.
            ([255, 128, 128, 255], [255, 255, 255, 0]),
            // Neutral: C, M and Y equal the luma; K is complemented.
            ([100, 128, 128, 178], [100, 100, 100, 77]),
            // T.871 with Cb 150 and Cr 110: C 74.76, M 105.28 and Y 138.98, rounded.
            ([100, 150, 110, 178], [75, 105, 139, 77]),
        ];
        for (stored, inks) in cases {
            let jpeg = four_component_cmyk_jpeg(8, 8, Some(2), stored);
            let samples = decode_cmyk_jpeg(&jpeg, 8, 8, None).expect("YCCK decodes");
            assert_eq!(&samples[..4], &inks, "stored {stored:?} reads as {inks:?}");
        }
    }

    #[test]
    fn convert_colors_ycck_reencodes_the_ink_colour() {
        // Stored [100, 128, 128, 178] carries inks C=M=Y=100 and K=77, whose RGB is 108
        // on every channel. Leaving K complemented gives 70; also inverting C, M and Y
        // gives 30, so the pixel check below pins all four channels.
        let mut doc = Document::new_empty();
        let jpeg = four_component_cmyk_jpeg(8, 8, Some(2), [100, 128, 128, 178]);
        let mut img = Dict::new();
        img.set(b"Subtype".to_vec(), Object::name("Image"));
        img.set(b"Width".to_vec(), Object::Int(8));
        img.set(b"Height".to_vec(), Object::Int(8));
        img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        img.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let r = doc.add(Object::Stream(Stream::from_raw(img, jpeg)));

        let report = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!((report.converted, report.skipped), (1, 0));

        let Object::Stream(s) = &*doc.get(r) else { panic!() };
        assert_eq!(s.dict.name(b"ColorSpace"), Some(b"DeviceRGB".as_slice()));
        let mut dec = zune_jpeg::JpegDecoder::new(ZCursor::new(&s.raw));
        let rgb = dec.decode().unwrap();
        let expected = cmyk_to_rgb(100, 100, 100, 77);
        assert_eq!(expected, [108, 108, 108]);
        for px in rgb.as_chunks::<3>().0 {
            assert!(px.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4), "{px:?} is not {expected:?}");
        }
    }

    #[test]
    fn cmyk_output_profile_guards_and_override_keeps_profile_and_iccbased_bytes() {
        let mut doc = Document::new_empty();
        let root_ref = doc.root().unwrap();
        // A real, redistributable CMYK output profile (craft-cms generates it), so the
        // guard fires on /DestOutputProfile and not on an OutputConditionIdentifier keyword.
        let icc = craft_cms::builtin::COATED_CMYK_ICC;
        assert_eq!(&icc[16..20], b"CMYK", "the profile's data colour space");
        let mut profile_dict = Dict::new();
        profile_dict.set(b"N".to_vec(), Object::Int(4));
        let profile_ref = doc.add(Object::Stream(Stream::from_raw(profile_dict, icc.to_vec())));

        let mut intent = Dict::new();
        intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
        intent.set(b"S".to_vec(), Object::name("ISO_PDFE1"));
        intent.set(b"OutputConditionIdentifier".to_vec(), Object::String(PdfString::literal(b"Test CMYK press")));
        intent.set(b"DestOutputProfile".to_vec(), Object::Ref(profile_ref));
        doc.update_dict(root_ref, |cat| {
            cat.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Dict(intent)]));
        })
        .unwrap();

        let jpeg = four_component_cmyk_jpeg(8, 8, Some(0), [100, 50, 0, 20]);
        let mut cmyk_img = Dict::new();
        cmyk_img.set(b"Subtype".to_vec(), Object::name("Image"));
        cmyk_img.set(b"Width".to_vec(), Object::Int(8));
        cmyk_img.set(b"Height".to_vec(), Object::Int(8));
        cmyk_img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        cmyk_img.set(b"ColorSpace".to_vec(), Object::name("DeviceCMYK"));
        cmyk_img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let cmyk_ref = doc.add(Object::Stream(Stream::from_raw(cmyk_img, jpeg.clone())));

        let mut icc_img = Dict::new();
        icc_img.set(b"Subtype".to_vec(), Object::name("Image"));
        icc_img.set(b"Width".to_vec(), Object::Int(8));
        icc_img.set(b"Height".to_vec(), Object::Int(8));
        icc_img.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        icc_img.set(b"ColorSpace".to_vec(), Object::Array(vec![Object::name("ICCBased"), Object::Ref(profile_ref)]));
        icc_img.set(b"Filter".to_vec(), Object::name("DCTDecode"));
        let icc_img_ref = doc.add(Object::Stream(Stream::from_raw(icc_img, jpeg)));

        let raw = |doc: &Document, r: ObjRef| {
            let Object::Stream(s) = &*doc.get(r) else { panic!("stream") };
            s.raw.to_vec()
        };
        let (profile_before, cmyk_before, icc_before) = (raw(&doc, profile_ref), raw(&doc, cmyk_ref), raw(&doc, icc_img_ref));

        // Default: the real CMYK output profile alone skips the document; every stream is unchanged.
        let report = convert_colors(&mut doc, ConvertColorsOptions::default()).unwrap();
        assert_eq!(report.document_skip_reason, Some(DocumentSkipReason::OutputIntent));
        assert_eq!(report.outcome(), "skipped_document");
        assert_eq!(raw(&doc, profile_ref), profile_before);
        assert_eq!(raw(&doc, cmyk_ref), cmyk_before);
        assert_eq!(raw(&doc, icc_img_ref), icc_before);

        // Override: only the DeviceCMYK image converts; the profile and the ICCBased image
        // keep their bytes.
        let report = convert_colors(&mut doc, ConvertColorsOptions { to_rgb: true, ignore_document_profile: true }).unwrap();
        assert_eq!((report.converted, report.skipped), (1, 0));
        let Object::Stream(converted) = &*doc.get(cmyk_ref) else { panic!() };
        assert_eq!(converted.dict.name(b"ColorSpace"), Some(b"DeviceRGB".as_slice()));
        assert_eq!(raw(&doc, profile_ref), profile_before);
        assert_eq!(raw(&doc, icc_img_ref), icc_before);
    }
}
