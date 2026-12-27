// Copyright (c) 2026 Ken Mantle (KenM76)
// SPDX-License-Identifier: MIT
//
// Adapted from pdfcer `crates/pdfcer-region/src/frame.rs` (commit 1b86395589a7162d6e6338912fdea6370fe1f165, MIT, same author).

//! The page and catalog entries that name anything but the kept area.

use pdfcraft_cos::{Dict, Document, Object};

/// The only page keys the one-page file keeps. Anything else may point at other pages or content
/// (`/DPart`, `/VP`, `/PresSteps`, `/AA`, `/B`, `/Annots`, thumbnails and so on).
const PAGE_KEEP: &[&[u8]] = &[b"Type", b"Parent", b"MediaBox", b"CropBox", b"Resources", b"Contents", b"Rotate", b"UserUnit", b"Group"];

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

/// How many entries the new page's `/Annots` lists that are comments a viewer shows, which
/// flattening left undrawn: not hidden or no-view (`/F` bits 2 and 32), and not a reply, which
/// no page shows.
pub(crate) fn undrawn_comment_count(doc: &Document) -> usize {
    let Some(page) = pdfcraft_model::page_at(doc, 0) else { return 0 };
    let entries = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let shown = |e: &Object| {
        doc.resolve(e).as_dict().is_some_and(|d| {
            let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
            let subtype = d.get(b"Subtype").map(|t| doc.resolve(t)).and_then(|t| t.as_name().map(|n| String::from_utf8_lossy(n).into_owned()));
            let reply = pdfcraft_edit::is_reply(doc, d);
            flags & (2 | 32) == 0 && !reply && subtype.is_some_and(|s| pdfcraft_annot::is_comment_subtype(&s))
        })
    };
    entries.iter().filter(|e| shown(e)).count()
}

/// How many entries the new page's `/Annots` lists that are form field widgets a viewer shows:
/// flattening draws no hidden or no-view one (`/F` bits 2 and 32).
pub(crate) fn widget_count(doc: &Document) -> usize {
    let Some(page) = pdfcraft_model::page_at(doc, 0) else { return 0 };
    let entries = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let widget = |e: &Object| {
        doc.resolve(e).as_dict().is_some_and(|d| {
            let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
            d.get(b"Subtype").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Widget")) && flags & (2 | 32) == 0
        })
    };
    entries.iter().filter(|e| widget(e)).count()
}

/// Mark every form field widget on the page hidden (ISO 32000-2 §12.5.3).
pub(crate) fn hide_widgets(doc: &mut Document) -> Result<(), String> {
    hide(doc, |doc, d| d.get(b"Subtype").is_some_and(|t| doc.resolve(t).as_name() == Some(b"Widget")))
}

/// Mark hidden every comment and form field whose `/Rect` lies wholly outside `area`: it is not in
/// the new page, so one that cannot be drawn must not leave out those that are. One that keeps its
/// size or direction when the page is zoomed or turned (`/F` bits 8 and 16) can reach past its
/// `/Rect`, and stays.
pub(crate) fn hide_outside(doc: &mut Document, area: [f64; 4]) -> Result<(), String> {
    hide(doc, |doc, d| {
        let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
        let rect = d.get(b"Rect").map(|r| doc.resolve(r));
        let sides: Option<Vec<f64>> = rect.as_ref().and_then(|r| r.as_array()).and_then(|r| r.iter().map(|v| doc.resolve(v).as_f64()).collect());
        let Some(&[a, b, c, e]) = sides.as_deref() else { return false };
        flags & (8 | 16) == 0 && (a.max(c) < area[0] || a.min(c) > area[2] || b.max(e) < area[1] || b.min(e) > area[3])
    })
}

/// Mark every annotation `pick` chooses on the page hidden.
fn hide(doc: &mut Document, pick: impl Fn(&Document, &Dict) -> bool) -> Result<(), String> {
    let page = pdfcraft_model::page_at(doc, 0).ok_or("the new document has no page")?;
    let entries = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut hidden = match doc.resolve(&entry).as_dict() {
            Some(d) if pick(doc, d) => d.clone(),
            _ => {
                kept.push(entry);
                continue;
            }
        };
        hidden.set(b"F".to_vec(), Object::Int(2));
        match entry.as_ref() {
            Some(r) => {
                doc.update_dict(r, |d| *d = hidden).map_err(|e| e.to_string())?;
                kept.push(entry);
            }
            None => kept.push(Object::Dict(hidden)),
        }
    }
    doc.update_dict(page.obj, |d| d.set(b"Annots".to_vec(), Object::Array(kept))).map_err(|e| e.to_string())
}

/// Set the page's boxes to `area`, and drop every page entry that is not content.
pub(crate) fn frame_page(doc: &mut Document, area: [f64; 4]) -> Result<(), String> {
    let page = pdfcraft_model::page_at(doc, 0).ok_or("the new document has no page")?;
    doc.update_dict(page.obj, |d| {
        d.set(b"MediaBox".to_vec(), crate::rect_object(area));
        d.set(b"CropBox".to_vec(), crate::rect_object(area));
        let extra: Vec<Vec<u8>> = d.iter().map(|(k, _)| k.to_vec()).filter(|k| !PAGE_KEEP.contains(&k.as_slice())).collect();
        for k in extra {
            d.remove(k.as_slice());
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
