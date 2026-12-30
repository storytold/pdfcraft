//! Save a separate PDF/X-4 copy for a known printing condition. Adapted from
//! Guillem Hermida's #2777 and #3028. The verifier is the one from #9340.
//! Leave the artwork alone, including spot inks and live transparency. In particular,
//! never silently reinterpret untagged RGB as sRGB for a CMYK press.

use std::sync::Arc;

use pdfcraft_cos::{Dict, Document, Object, PdfString, SaveOptions, Stream, write_full};

use super::{Level, read_profile, rect, verify};
use crate::{catalog, info, xmp};

mod metadata;

/// Also bound file reads in the frontends, before copying or decoding an ICC profile.
pub const MAX_PROFILE_BYTES: usize = crate::MAX_ICC_PROFILE;

/// The caller supplies the printer profile and its description, or leaves the existing
/// PDF/X output intent in place. Return only bytes that reopen and pass our structural
/// checks. An independent prepress validator must still check the final press file.
pub fn convert_x4(source: &Document, profile: Option<(&[u8], &str)>, fallback_title: &str, now: i64) -> Result<Arc<Vec<u8>>, String> {
    let mut doc = source.clone();
    let root = doc.root().ok_or("Missing document catalog")?;
    let mut cat = catalog(&doc);
    if doc.trailer().get(b"Encrypt").is_some() || entry(&doc, &cat, b"Perms").is_some() {
        return Err("PDF/X export requires an unprotected document".into());
    }
    if !matches!(doc.version(), "1.0" | "1.1" | "1.2" | "1.3" | "1.4" | "1.5" | "1.6" | "1.7")
        || entry(&doc, &cat, b"Version")
            .is_some_and(|v| !matches!(doc.resolve(v).as_name(), Some(b"1.0" | b"1.1" | b"1.2" | b"1.3" | b"1.4" | b"1.5" | b"1.6" | b"1.7")))
        || entry(&doc, &cat, b"Extensions").is_some()
    {
        return Err("Cannot safely downgrade this PDF version or its extensions to PDF/X-4".into());
    }
    for key in [b"OCProperties".as_slice(), b"Collection", b"Requirements", b"NeedsRendering", b"AcroForm", b"AF"] {
        if entry(&doc, &cat, key).is_some() {
            return Err(format!("PDF/X-4 export cannot yet preserve /{}", String::from_utf8_lossy(key)));
        }
    }
    if let Some(names) = cat.get(b"Names")
        && doc.resolve(names).as_dict().is_some_and(|n| entry(&doc, n, b"EmbeddedFiles").is_some())
    {
        return Err("Remove embedded files before exporting PDF/X-4".into());
    }
    let declared = crate::declared(&doc);
    if declared.pdfa.is_some() || declared.pdfua.is_some() {
        return Err("This export cannot also guarantee the existing PDF/A or PDF/UA declaration".into());
    }

    // Always write a 1.6 header, including for earlier inputs. An old catalog override
    // must not change the effective version of the new file.
    doc.set_version("1.6");
    cat.remove(b"Version");
    if let Some((bytes, condition)) = profile {
        set_intent(&mut doc, &mut cat, bytes, condition)?;
    }
    let pages = pdfcraft_model::pages(&doc);
    if pages.is_empty() {
        return Err("PDF/X-4 needs at least one page".into());
    }
    for (index, p) in pages.iter().enumerate() {
        let page = index + 1;
        if entry(&doc, &p.dict, b"OutputIntents").is_some() || entry(&doc, &p.dict, b"PresSteps").is_some() {
            return Err(format!("Page {page} uses a feature that cannot be carried into PDF/X-4"));
        }
        // Never invent bleed or repair a malformed explicit box by guessing.
        for key in ["MediaBox", "CropBox", "BleedBox", "TrimBox", "ArtBox"] {
            if let Some(value) = entry(&doc, &p.dict, key.as_bytes())
                && !rect(&doc, Some(value)).is_some_and(|[x, y, r, t]| x < r && y < t)
            {
                return Err(format!("Page {page} has an invalid {key}"));
            }
        }
        if entry(&doc, &p.dict, b"TrimBox").is_none() && entry(&doc, &p.dict, b"ArtBox").is_none() {
            let crop = entry(&doc, &p.dict, b"CropBox")
                .or_else(|| entry(&doc, &p.dict, b"MediaBox"))
                .ok_or_else(|| format!("Page {page} has no page size"))?;
            doc.update_dict(p.obj, |d| d.set("TrimBox", crop.clone())).map_err(|e| e.to_string())?;
        }
    }
    // A standalone print copy is a new file. Derive its trailer ID from the bytes
    // actually written, even if the input already had a well-formed ID.
    doc.require_full_save_with_new_id();
    metadata::install(&mut doc, &mut cat, fallback_title, now)?;
    doc.set(root, Object::Dict(cat));
    let bytes = Arc::new(write_full(&doc, &SaveOptions::default()).map_err(|e| e.to_string())?);
    let reopened = Document::open(bytes.clone()).map_err(|e| e.to_string())?;
    if reopened.version() != "1.6" || pdfcraft_model::pages(&reopened).len() != pages.len() {
        return Err("PDF/X-4 export changed the page count or wrote the wrong PDF version".into());
    }
    // A file can also be attached through an annotation or any other file specification.
    if crate::objects(&reopened).iter().any(|(_, object)| holds_embedded_file(object)) {
        return Err("Remove embedded files before exporting PDF/X-4".into());
    }
    let findings = verify(&reopened, Level::X4);
    if let Some(first) = findings.first() {
        let where_ = first.page.map_or_else(String::new, |p| format!(" on page {}", p + 1));
        let (count, noun) = (findings.len(), if findings.len() == 1 { "finding" } else { "findings" });
        return Err(format!("PDF/X-4 export stopped ({count} {noun}). {}{}: {}", first.rule, where_, first.message));
    }
    check_embedded_profile(&reopened)?;
    Ok(bytes)
}

/// The entry `key` of `dict`. A null value is no entry (ISO 32000-1, 7.3.9).
fn entry<'a>(doc: &Document, dict: &'a Dict, key: &[u8]) -> Option<&'a Object> {
    dict.get(key).filter(|value| !matches!(*doc.resolve(value), Object::Null))
}

/// Whether `object`, or anything written inside it, is a file specification that embeds a file
/// or the stream of an embedded file. References are not followed: every object is asked.
fn holds_embedded_file(object: &Object) -> bool {
    let mut inside = vec![object];
    while let Some(object) = inside.pop() {
        let dict = match object {
            Object::Array(items) => {
                inside.extend(items);
                continue;
            }
            Object::Dict(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => continue,
        };
        if dict.name(b"Type") == Some(b"EmbeddedFile") || dict.get(b"EF").is_some_and(|files| !matches!(files, Object::Null)) {
            return true;
        }
        inside.extend(dict.iter().map(|(_, value)| value));
    }
    false
}

// The structural checks inspect the ICC header and tag bounds. Also have the colour
// engine load the transform from the final copy, including when reusing an intent.
fn check_embedded_profile(doc: &Document) -> Result<(), String> {
    let cat = catalog(doc);
    let list = doc.resolve(cat.get(b"OutputIntents").ok_or("No output intent")?);
    for entry in list.as_array().ok_or("Invalid output intents")? {
        let entry = doc.resolve(entry);
        let intent = entry.as_dict().ok_or("Invalid output intent")?;
        if intent.get(b"S").is_none_or(|s| doc.resolve(s).as_name() != Some(b"GTS_PDFX")) {
            continue;
        }
        let object = doc.resolve(intent.get(b"DestOutputProfile").ok_or("Missing printer profile")?);
        let Object::Stream(stream) = &*object else { return Err("Invalid printer profile".into()) };
        let data = stream.decoded_within(MAX_PROFILE_BYTES).map_err(|e| e.to_string())?;
        if !matches!(data.get(8), Some(2 | 4)) {
            return Err("Choose an ICC v2 or v4 printer profile".into());
        }
        if !matches!(data.get(20..24), Some(b"XYZ " | b"Lab ")) {
            return Err("Invalid ICC profile connection space".into());
        }
        craft_cms_v2::Profile::parse(&data)
            .and_then(|p| p.device_to_pcs(craft_cms_v2::Intent::RelativeColorimetric))
            .map_err(|e| format!("Cannot load the ICC printer transform: {e}"))?;
        return Ok(());
    }
    Err("Missing PDF/X printer profile".into())
}

fn set_intent(doc: &mut Document, cat: &mut Dict, bytes: &[u8], condition: &str) -> Result<(), String> {
    let condition = condition.trim();
    if condition.is_empty() || condition.len() > crate::MAX_IDENTIFIER_BYTES || condition.chars().any(char::is_control) {
        return Err("Provide a short, non-empty printing condition".into());
    }
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err("The printer profile exceeds 16 MiB".into());
    }
    let icc = read_profile(bytes).filter(|p| p.class == *b"prtr" && p.to_pcs).ok_or("Choose a printer ICC profile with a device-to-PCS transform")?;
    let channels = match &icc.space {
        b"GRAY" => 1,
        b"RGB " => 3,
        b"CMYK" => 4,
        _ => return Err("PDF/X-4 requires a gray, RGB or CMYK printer profile".into()),
    };
    let mut intents = Vec::new();
    if let Some(old) = cat.get(b"OutputIntents") {
        let old = doc.resolve(old);
        for entry in old.as_array().ok_or("Malformed OutputIntents array")? {
            let entry_dict = doc.resolve(entry);
            let subtype = entry_dict.as_dict().and_then(|d| d.get(b"S")).map(|s| doc.resolve(s)).ok_or("Malformed output intent")?;
            if subtype.as_name() != Some(b"GTS_PDFX") {
                intents.push(entry.clone());
            }
        }
    }
    let mut dict = Dict::new();
    dict.set("N", Object::Int(channels));
    let profile = doc.add(Object::Stream(Stream::flate(dict, bytes)));
    let mut intent = Dict::new();
    intent.set("Type", Object::name("OutputIntent"));
    intent.set("S", Object::name("GTS_PDFX"));
    intent.set("OutputConditionIdentifier", Object::String(PdfString::text("Custom")));
    intent.set("Info", Object::String(PdfString::text(condition)));
    intent.set("OutputCondition", Object::String(PdfString::text(condition)));
    intent.set("DestOutputProfile", Object::Ref(profile));
    intents.push(Object::Ref(doc.add(Object::Dict(intent))));
    cat.set("OutputIntents", Object::Array(intents));
    Ok(())
}
