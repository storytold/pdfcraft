// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT
//
// Adapted from pdfcer `crates/pdfcer-region/src/frame.rs` (commit 1b86395589a7162d6e6338912fdea6370fe1f165, MIT, same author).

//! The page and catalog entries that name anything but the kept area.

use pdfcraft_cos::{DecodeBudget, Document};

/// Page keys that point at other pages, other content or a picture of the whole page.
const PAGE_KEYS: &[&[u8]] =
    &[b"TrimBox", b"BleedBox", b"ArtBox", b"Annots", b"Thumb", b"B", b"AA", b"Metadata", b"PieceInfo", b"LastModified", b"AF"];

/// Catalog keys that name destinations, names, actions or documents beyond the one page.
const CATALOG_KEYS: &[&[u8]] = &[
    b"Names",
    b"Dests",
    b"Outlines",
    b"PageLabels",
    b"AA",
    b"OpenAction",
    b"Metadata",
    b"Threads",
    b"PieceInfo",
    b"AcroForm",
    b"Perms",
    b"DSS",
    b"Collection",
    b"AF",
    b"SpiderInfo",
    b"Requirements",
    b"URI",
];

/// How many entries the new page's `/Annots` lists.
pub(crate) fn annotation_count(doc: &Document) -> usize {
    let Some(page) = pdfcraft_model::page_at(doc, 0) else { return 0 };
    page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().map(Vec::len)).unwrap_or(0)
}

/// Set the page's boxes to `area`, and drop what else it lists that is not content.
pub(crate) fn frame_page(doc: &mut Document, area: [f64; 4]) -> Result<(), String> {
    let page = pdfcraft_model::page_at(doc, 0).ok_or("the new document has no page")?;
    doc.update_dict(page.obj, |d| {
        d.set(b"MediaBox".to_vec(), crate::rect_object(area));
        d.set(b"CropBox".to_vec(), crate::rect_object(area));
        for k in PAGE_KEYS {
            d.remove(k);
        }
    })
    .map_err(|e| e.to_string())
}

/// Remove the catalog entries that name other pages and the document information.
pub(crate) fn strip_catalog(doc: &mut Document) -> Result<(), String> {
    let root = doc.root().ok_or("the new document has no catalog")?;
    doc.update_dict(root, |c| {
        for k in CATALOG_KEYS {
            c.remove(k);
        }
    })
    .map_err(|e| e.to_string())?;
    doc.trailer_mut().remove(b"Info");
    Ok(())
}

/// Decoded bytes the scan for [`LIMIT`] may spend on the whole file.
const MAX_SCANNED: usize = 256 << 20;

/// Numbers in content at or past this size sit where the cut strips do not reach.
pub(crate) const LIMIT: f64 = 8.5e6;

/// Whether any page or form content stream has a number of [`LIMIT`] or more. Content the
/// decoding allowance ([`MAX_SCANNED`] bytes for the whole file) did not reach counts as having
/// one, so it is refused, not kept uncut.
pub(crate) fn has_huge_coordinates(doc: &Document) -> bool {
    has_huge_within(doc, &mut DecodeBudget::new(MAX_SCANNED, 0))
}

fn has_huge_within(doc: &Document, budget: &mut DecodeBudget) -> bool {
    use pdfcraft_cos::Object;
    doc.scan_objects().any(|(_, obj)| {
        let Object::Stream(s) = &*obj else { return false };
        let is_image = s.dict.name(b"Subtype") == Some(b"Image".as_slice());
        let is_other = s.dict.contains(b"Type") && s.dict.name(b"Subtype") != Some(b"Form".as_slice());
        if is_image || is_other {
            return false;
        }
        let Ok(data) = budget.decode(s) else { return budget.remaining() == 0 };
        data.split(|b| b.is_ascii_whitespace() || matches!(b, b'[' | b']' | b'(' | b')' | b'<' | b'>'))
            .filter_map(|t| std::str::from_utf8(t).ok()?.parse::<f64>().ok())
            .any(|v| !v.is_finite() || v.abs() >= LIMIT)
    })
}
