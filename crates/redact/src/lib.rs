//! Redaction (architecture §11.2, execution plan M8.5–M8.7). Layer L4.
//!
//! Content is marked for redaction with Redact annotations (§12.5.6.23); `pdfcraft-annot`
//! creates them. [`apply`] then removes everything under the marks, for good:
//! - text glyphs (the rest of each line keeps its position), inline images, and paths that the
//!   marks cover; images and vectors partly under a mark lose the covered part;
//! - content inside form XObjects (rewritten as new objects, so pages sharing them keep theirs);
//! - comments, links and form fields whose rectangle overlaps a mark;
//! - the marks themselves, replaced by boxes in their fill colour (with their overlay text)
//!   drawn into the page.
//!
//! A verification pass then re-reads every redacted page; if any glyph or inline image is still
//! under a region the whole operation fails (callers keep the previous document: fail-closed).

// Portions adapted from work by the PdfCraft contributors.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

pub mod codes;
mod image;
mod interp;
pub mod patterns;
pub mod sanitize;
mod tags;
#[cfg(test)]
mod tests;

use interp::{Mode, Scope, process};

pub type Rgb = [f64; 3];

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RedactError {
    #[error("there are no redaction marks to apply")]
    NothingToApply,
    #[error("BDF cannot verify redactions in an encrypted PDF. Ask the owner for an unencrypted working copy. Nothing changed.")]
    Protected,
    #[error("Redacting this PDF would invalidate its signature. Use an unsigned copy and sign it after redaction. Nothing changed.")]
    Signed,
    #[error("BDF cannot safely read a font or drawing on page {0}. Export a fresh PDF from the original document and try again. Nothing changed.")]
    Unsupported(usize),
    #[error(
        "BDF cannot safely remove an accessibility description on page {0}. Use a fresh export or a tool that can redact tagged PDFs. Nothing changed."
    )]
    Description(usize),
    #[error(
        "BDF cannot safely clear part of the image on page {0}. It may be masked, damaged, too large or in an unsupported format. Mark the whole image instead or export a fresh 300 dpi scan. Nothing changed."
    )]
    UnsafeImage(usize),
    #[error("Page {0} has an incomplete mark or an annotation that BDF cannot safely identify. Check its bounds or recreate it. Nothing changed.")]
    InvalidMark(usize),
    #[error("BDF cannot read page {0}. Export a fresh PDF from the original document and try again.")]
    Unreadable(usize),
    #[error("BDF found {0} items it could not remove. Check the marks or export a fresh PDF and try again. Nothing changed.")]
    Residue(usize),
    /// A mark's overlay text has a character Helvetica can't draw; nothing was redacted.
    #[error("{0}")]
    Undrawable(String),
    #[error(
        "BDF cannot tell whether the vertical text on page {0} is covered. Use a copy with horizontal text or another redaction tool. Nothing changed."
    )]
    VerticalText(usize),
    #[error(transparent)]
    Edit(#[from] pdfcraft_edit::EditError),
    #[error(transparent)]
    Form(#[from] pdfcraft_forms::FormError),
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

/// A redaction mark on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// 0-based page index.
    pub page: usize,
    pub obj: ObjRef,
    /// The marked areas in user space (one per quadrilateral).
    pub rects: Vec<[f64; 4]>,
    /// The box colour once applied (`/IC`; none = no box).
    pub fill: Option<Rgb>,
    pub overlay: String,
    /// How the overlay text is drawn (`/DA`, `/Q`, `/Repeat`).
    pub look: pdfcraft_annot::OverlayLook,
}

/// The overlay look of a Redact annotation: font, size and colour from `/DA`, alignment from
/// `/Q`, repetition from `/Repeat`.
fn overlay_look(doc: &Document, d: &Dict) -> pdfcraft_annot::OverlayLook {
    let mut look = pdfcraft_annot::OverlayLook::default();
    if let Some(da) = d.get(b"DA").and_then(|o| doc.resolve(o).as_string().map(|s| String::from_utf8_lossy(&s.bytes).into_owned())) {
        let t: Vec<&str> = da.split_whitespace().collect();
        for (i, w) in t.iter().enumerate() {
            match *w {
                "rg" if i >= 3 => {
                    if let (Ok(r), Ok(g), Ok(b)) = (t[i - 3].parse::<f64>(), t[i - 2].parse::<f64>(), t[i - 1].parse::<f64>()) {
                        look.color = [r, g, b];
                    }
                }
                "g" if i >= 1 => {
                    if let Ok(g) = t[i - 1].parse::<f64>() {
                        look.color = [g; 3];
                    }
                }
                "Tf" if i >= 2 => {
                    look.font = pdfcraft_annot::OverlayFont::from_resource(t[i - 2].trim_start_matches('/'));
                    look.size = t[i - 1].parse::<f64>().unwrap_or(0.0).max(0.0);
                }
                _ => {}
            }
        }
    }
    look.align = d.int(b"Q").unwrap_or(1).clamp(0, 2) as u8;
    look.repeat = matches!(d.get(b"Repeat"), Some(Object::Bool(true)));
    look
}

/// What [`apply`] removed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub marks: usize,
    pub pages: usize,
    pub glyphs: usize,
    pub images_removed: usize,
    pub images_cleared: usize,
    pub paths_removed: usize,
    pub paths_clipped: usize,
    pub forms_rewritten: usize,
    pub forms_removed: usize,
    pub annotations: usize,
    pub fields: usize,
    /// Structure elements that lost alternate/actual text or emptied marked content.
    pub tags: usize,
    /// The form was an AcroForm+XFA form and its `/XFA` packets (which still held redacted field
    /// values, and from which a relayout could rebuild them) were removed.
    pub xfa_removed: bool,
}

fn rect_of(doc: &Document, o: Option<&Object>) -> Option<[f64; 4]> {
    let v: Vec<f64> = doc.resolve(o?).as_array()?.iter().map(|x| doc.resolve(x).as_f64()).collect::<Option<_>>()?;
    (v.len() == 4 && v.iter().all(|x| x.is_finite())).then(|| [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
}

fn color(doc: &Document, d: &Dict, key: &[u8]) -> Option<Rgb> {
    let v: Vec<f64> = doc.resolve(d.get(key)?).as_array()?.iter().filter_map(Object::as_f64).collect();
    match v.len() {
        1 => Some([v[0]; 3]),
        3 => Some([v[0], v[1], v[2]]),
        4 => Some([(1.0 - v[0]) * (1.0 - v[3]), (1.0 - v[1]) * (1.0 - v[3]), (1.0 - v[2]) * (1.0 - v[3])]),
        _ => None,
    }
}

pub(crate) fn annots_of(doc: &Document, page: &Dict) -> Vec<Object> {
    page.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default()
}

/// Every redaction mark in the document, page by page.
pub fn marks(doc: &Document) -> Vec<Mark> {
    collect_marks(doc, None, false).unwrap_or_default()
}

// Validate the complete selection before applying edits.
fn collect_marks(doc: &Document, pages: Option<&[usize]>, strict: bool) -> Result<Vec<Mark>, RedactError> {
    let mut out = Vec::new();
    let tree = pdfcraft_model::pages(doc);
    if let Some(bad) = pages.and_then(|p| p.iter().find(|i| **i >= tree.len())) {
        return Err(RedactError::InvalidMark(bad.saturating_add(1)));
    }
    for (pi, p) in tree.iter().enumerate() {
        if pages.is_some_and(|set| !set.contains(&pi)) {
            continue;
        }
        let invalid = || RedactError::InvalidMark(pi + 1);
        if strict && p.dict.get(b"Annots").is_some_and(|a| doc.resolve(a).as_array().is_none()) {
            return Err(invalid());
        }
        for a in annots_of(doc, &p.dict) {
            let obj = doc.resolve(&a);
            let d = obj.as_dict();
            let kind = d.and_then(|d| d.get(b"Subtype")).map(|v| doc.resolve(v));
            let (Some(r), Some(d), Some(kind)) = (a.as_ref(), d, kind.as_deref().and_then(Object::as_name)) else {
                if strict {
                    return Err(invalid());
                }
                continue;
            };
            let Some(bounds) = rect_of(doc, d.get(b"Rect")) else {
                if strict {
                    return Err(invalid());
                }
                continue;
            };
            if kind != b"Redact" {
                continue;
            }
            let mut rects = Vec::new();
            if let Some(q) = d.get(b"QuadPoints") {
                let q = doc.resolve(q);
                let Some(v) = q.as_array() else {
                    if strict {
                        return Err(invalid());
                    }
                    continue;
                };
                if strict && (v.is_empty() || v.len() % 8 != 0) {
                    return Err(invalid());
                }
                for raw in v.as_chunks::<8>().0 {
                    let Some(q) = raw.iter().map(|o| doc.resolve(o).as_f64().filter(|n| n.is_finite())).collect::<Option<Vec<_>>>() else {
                        if strict {
                            return Err(invalid());
                        }
                        continue;
                    };
                    let mut b = [q[0], q[1], q[0], q[1]];
                    for pt in q.as_chunks::<2>().0 {
                        b = [b[0].min(pt[0]), b[1].min(pt[1]), b[2].max(pt[0]), b[3].max(pt[1])];
                    }
                    // Either quad order is common. Reject coincident or collinear corners.
                    for i in 0..4 {
                        let (a, b, c) = (2 * i, (2 * i + 2) % 8, (2 * i + 4) % 8);
                        let cross = (q[b] - q[a]) * (q[c + 1] - q[a + 1]) - (q[b + 1] - q[a + 1]) * (q[c] - q[a]);
                        if strict && (!cross.is_finite() || cross == 0.) {
                            return Err(invalid());
                        }
                    }
                    if strict && !pdfcraft_content::contains(bounds, b, 0.001) {
                        return Err(invalid());
                    }
                    rects.push(b);
                }
            } else {
                rects.push(bounds);
            }
            if strict && (bounds[0] >= bounds[2] || bounds[1] >= bounds[3]) {
                return Err(invalid());
            }
            if strict && rects.iter().any(|r| !pdfcraft_content::overlaps(*r, p.crop(doc), 0.0)) {
                return Err(invalid());
            }
            let overlay = d.get(b"OverlayText").and_then(|t| doc.resolve(t).as_string().map(|s| s.to_text())).unwrap_or_default();
            out.push(Mark { page: pi, obj: r, rects, fill: color(doc, d, b"IC"), overlay, look: overlay_look(doc, d) });
        }
    }
    Ok(out)
}

/// A page's content streams: (the references or inline objects as listed, their decoded data).
pub(crate) fn page_streams(doc: &Document, page: &Dict, index: usize) -> Result<(Vec<Object>, Vec<Vec<u8>>), RedactError> {
    let list: Vec<Object> = match page.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    let mut data = Vec::new();
    for o in &list {
        match &*doc.resolve(o) {
            Object::Stream(s) => data.push(s.decoded().map_err(|_| RedactError::Unreadable(index + 1))?),
            _ => return Err(RedactError::Unreadable(index + 1)),
        }
    }
    Ok((list, data))
}

/// The boxes and overlay text drawn for the applied marks.
fn overlay_content(marks: &[&Mark]) -> Vec<u8> {
    let n = |v: f64| {
        let s = format!("{:.3}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    let mut c: Vec<u8> = Vec::new();
    for m in marks {
        let Some(fill) = m.fill else { continue };
        c.extend(format!("q {} {} {} rg\n", n(fill[0]), n(fill[1]), n(fill[2])).bytes());
        for r in &m.rects {
            c.extend(format!("{} {} {} {} re f\n", n(r[0]), n(r[1]), n(r[2] - r[0]), n(r[3] - r[1])).bytes());
        }
        c.extend_from_slice(b"Q\n");
        if m.overlay.is_empty() {
            continue;
        }
        // The overlay text: its font, colour and alignment; auto-sized to fit unless a size is
        // set; repeated to fill the area when asked.
        let look = &m.look;
        // The published standard-14 metrics, so overlay text is measured as it will be drawn.
        let (res, face) = match look.font {
            pdfcraft_annot::OverlayFont::Helvetica => ("PCHelv", pdfcraft_fonts::Std14::Helvetica),
            pdfcraft_annot::OverlayFont::Times => ("PCTimes", pdfcraft_fonts::Std14::TimesRoman),
            pdfcraft_annot::OverlayFont::Courier => ("PCCour", pdfcraft_fonts::Std14::Courier),
        };
        let width = move |s: &str, size: f64| face.text_width(s, size);
        let [cr, cg, cb] = look.color.map(|v| v.clamp(0.0, 1.0));
        for r in &m.rects {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            let mut size = if look.size > 0.0 { look.size } else { (h * 0.7).min(12.0) };
            let tw = width(&m.overlay, size);
            if look.size <= 0.0 && tw > w - 2.0 && tw > 0.0 {
                size *= (w - 2.0).max(0.0) / tw;
            }
            if size < 2.0 {
                continue;
            }
            // One line, or as many repeated lines as fit (each line the text repeated across).
            let lines: Vec<String> = if look.repeat {
                let unit = width(&format!("{} ", m.overlay), size).max(0.01);
                let per_line = ((w - 2.0) / unit).floor().max(1.0) as usize;
                let count = ((h / (size * 1.2)).floor() as usize).max(1);
                vec![vec![m.overlay.as_str(); per_line].join(" "); count]
            } else {
                vec![m.overlay.clone()]
            };
            let block = lines.len() as f64 * size * 1.2;
            let mut y = r[1] + (h + block) / 2.0 - size * 0.95;
            c.extend(
                format!("q {} {} {} {} re W n BT {} {} {} rg /{res} {} Tf ", n(r[0]), n(r[1]), n(w), n(h), n(cr), n(cg), n(cb), n(size)).bytes(),
            );
            for line in &lines {
                let lw = width(line, size);
                let x = match look.align {
                    0 => r[0] + 1.0,
                    2 => r[2] - 1.0 - lw,
                    _ => r[0] + (w - lw) / 2.0,
                };
                c.extend(format!("1 0 0 1 {} {} Tm ", n(x), n(y)).bytes());
                c.extend_from_slice(&pdfcraft_fonts::literal(&pdfcraft_fonts::win_ansi(line)));
                c.extend_from_slice(b" Tj ");
                y -= size * 1.2;
            }
            c.extend_from_slice(b"ET Q\n");
        }
    }
    c
}

/// The nearest ancestor of `page` that holds `/Resources` (where an inheriting page gets them):
/// `Some(None)` when none does, `None` when the chain can't be followed (a cycle, a broken node or
/// a tree deeper than any real one), so callers can stay conservative.
fn resource_source(doc: &Document, page: ObjRef) -> Option<Option<ObjRef>> {
    let mut seen = HashSet::new();
    let mut parent = doc.get(page).as_dict().and_then(|d| d.get(b"Parent")).and_then(Object::as_ref);
    while let Some(r) = parent {
        if !seen.insert(r) || seen.len() > 4096 {
            return None;
        }
        let node = doc.get(r);
        let d = node.as_dict()?;
        if d.contains(b"Resources") {
            return Some(Some(r));
        }
        parent = d.get(b"Parent").and_then(Object::as_ref);
    }
    Some(None)
}

/// Before rewriting `selected` pages, pin the resources they inherit onto them, and retire the
/// ancestor `/Resources` they came from once no other page still inherits it, so the parent can't
/// keep a removed XObject reachable. Pages that aren't redacted are left untouched; an inherited
/// dictionary that is direct becomes one shared indirect object, never a copy per page.
fn localize_resources(doc: &mut Document, selected: &[usize]) -> Result<(), pdfcraft_cos::CosError> {
    let pages = pdfcraft_model::pages(doc);
    let inherits = |doc: &Document, p: &pdfcraft_model::Page| doc.get(p.obj).as_dict().is_some_and(|d| !d.contains(b"Resources"));
    // Ancestor → the reference its resources are shared through, and whether that reference is new.
    let mut shared: HashMap<ObjRef, (Object, bool)> = HashMap::new();
    for page in selected.iter().filter_map(|&i| pages.get(i)) {
        // What the page tree gives the page; nothing to pin if it gets nothing.
        let Some(effective) = page.dict.get(b"Resources").cloned() else { continue };
        if !inherits(doc, page) {
            continue;
        }
        let source = resource_source(doc, page.obj).flatten();
        let original = source.and_then(|s| doc.get(s).as_dict().and_then(|d| d.get(b"Resources").cloned()));
        let value = match source.filter(|_| original.as_ref() == Some(&effective)) {
            // `/Parent` agrees with the page tree: share one reference per ancestor.
            Some(source) => match shared.get(&source) {
                Some((v, _)) => v.clone(),
                None => {
                    // A direct dictionary is made indirect once, so every pinned page shares it.
                    let (v, new) = match effective {
                        Object::Ref(_) => (effective, false),
                        direct => (Object::Ref(doc.add(direct)), true),
                    };
                    shared.insert(source, (v.clone(), new));
                    v
                }
            },
            // A malformed tree whose `/Parent` disagrees: pin this page alone and retire nothing.
            None => match effective {
                Object::Ref(_) => effective,
                direct => Object::Ref(doc.add(direct)),
            },
        };
        doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), value))?;
    }
    if shared.is_empty() {
        return Ok(());
    }
    // Ancestors some page still inherits from keep their resources (that page draws them), through
    // the shared reference; the others are retired. A page that inherits resources through a chain
    // that can't be followed might inherit from any of them, so then none is retired.
    let mut still_used: HashSet<ObjRef> = HashSet::new();
    for page in pages.iter().filter(|p| p.dict.contains(b"Resources") && inherits(doc, p)) {
        match resource_source(doc, page.obj) {
            Some(Some(source)) => {
                if shared.contains_key(&source) {
                    still_used.insert(source);
                }
            }
            _ => still_used.extend(shared.keys().copied()),
        }
    }
    for (source, (value, new)) in shared {
        if still_used.contains(&source) {
            if !new {
                continue;
            }
            doc.update_dict(source, |d| d.set(b"Resources".to_vec(), value))?;
        } else {
            doc.update_dict(source, |d| {
                d.remove(b"Resources");
            })?;
        }
    }
    Ok(())
}

/// Apply every redaction mark (or only those on `pages`, 0-based). Irreversible for the saved
/// file; callers keep the previous document for undo.
pub fn apply(doc: &mut Document, pages: Option<&[usize]>) -> Result<Report, RedactError> {
    apply_checked(doc, pages, None)
}

/// Engine adapters perform an additional rendering check on the saved document.
pub type PaintCheck = fn(&Document, &[(usize, Vec<[f64; 4]>)]) -> Result<(), String>;

pub fn apply_checked(doc: &mut Document, pages: Option<&[usize]>, paint: Option<PaintCheck>) -> Result<Report, RedactError> {
    let mut staged = doc.clone();
    let report = apply_staged(&mut staged, pages, paint)?;
    *doc = staged;
    Ok(report)
}

fn apply_staged(doc: &mut Document, pages: Option<&[usize]>, paint: Option<PaintCheck>) -> Result<Report, RedactError> {
    let all_marks = collect_marks(doc, pages, true)?;
    if doc.security().is_some() || doc.output_handler().is_some() {
        return Err(RedactError::Protected);
    }
    for (_, obj) in doc.scan_objects_checked() {
        if obj?.as_dict().is_some_and(|d| d.contains(b"ByteRange") || d.name(b"Type") == Some(b"Sig")) {
            return Err(RedactError::Signed);
        }
    }
    let mut checks = Vec::new();
    let mut retired = HashSet::new();
    let mut rewritten = Vec::new();
    if let Some(meta) = doc.root().and_then(|r| doc.get(r).as_dict()?.reference(b"Metadata")) {
        retired.insert(meta);
    }
    let mut cleared = HashSet::new();
    let chosen: Vec<&Mark> = all_marks.iter().filter(|m| pages.is_none_or(|p| p.contains(&m.page))).collect();
    if chosen.is_empty() {
        return Err(RedactError::NothingToApply);
    }
    // Overlay text is drawn in Helvetica; applying can't be undone in the file, so text it can't
    // draw (a mark another program made) is refused before anything changes, never burnt in as `?`.
    if let Some((m, c)) = chosen.iter().find_map(|m| pdfcraft_fonts::first_undrawable(&m.overlay).map(|c| (m, c))) {
        return Err(RedactError::Undrawable(format!(
            "{}; change or clear that mark's overlay text, then apply again (nothing was redacted)",
            pdfcraft_fonts::undrawable_message(&format!("the overlay text of a redaction mark on page {}", m.page + 1), c)
        )));
    }
    let mut report = Report { marks: chosen.len(), ..Report::default() };
    let mut by_page: Vec<usize> = chosen.iter().map(|m| m.page).collect();
    by_page.sort_unstable();
    by_page.dedup();
    report.pages = by_page.len();
    localize_resources(doc, &by_page)?;
    let mut doomed_fields: Vec<String> = Vec::new();
    // The original image and form XObjects the rewrite drops or replaces, on any page.
    let mut doomed_xobjects: Vec<ObjRef> = Vec::new();
    let widget_owner: Vec<(ObjRef, String)> =
        pdfcraft_forms::fields(doc).into_iter().flat_map(|f| f.widgets.iter().map(|w| (w.obj, f.name.clone())).collect::<Vec<_>>()).collect();

    for &pi in &by_page {
        let page = pdfcraft_model::pages(doc).swap_remove(pi);
        let page_marks: Vec<&Mark> = chosen.iter().copied().filter(|m| m.page == pi).collect();
        let rects: Vec<[f64; 4]> = page_marks.iter().flat_map(|m| m.rects.iter().copied()).collect();

        // 1. Content.
        let (list, data) = page_streams(doc, &page.dict, pi)?;
        let resources = page.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
        let out = {
            let mut scope = Scope::new(&rects, Mode::Apply, &mut report);
            let out = process(doc, &mut scope, &data, &resources, pdfcraft_content::Matrix::IDENTITY);
            cleared.extend(scope.cleared);
            rewritten.extend(scope.rewritten);
            out
        };
        // Fail closed: the interpreter lays vertical-writing text out horizontally, so it cannot
        // tell whether those glyphs lie under a mark. Rather than report success and possibly
        // leave the text in place, refuse the whole operation (the caller keeps the previous
        // document). The error does not claim the text was under the mark. Full vertical-text
        // removal is a future enhancement.
        if out.vertical {
            return Err(RedactError::VerticalText(pi + 1));
        }
        if out.unsafe_image {
            return Err(RedactError::UnsafeImage(pi + 1));
        }
        if out.unsafe_description {
            return Err(RedactError::Description(pi + 1));
        }
        if out.unsafe_content {
            return Err(RedactError::Unsupported(pi + 1));
        }
        doomed_xobjects.extend_from_slice(&out.doomed);
        for key in [b"Thumb".as_slice(), b"Metadata"] {
            retired.extend(page.dict.reference(key));
        }
        let mut new_list = list.clone();
        let mut changed = false;
        for (i, new) in out.streams.into_iter().enumerate() {
            let Some(bytes) = new else { continue };
            let mut dict = match &*doc.resolve(&list[i]) {
                Object::Stream(s) => s.dict.clone(),
                _ => Dict::new(),
            };
            dict.remove(b"Length");
            // Edit ▸ Add content keeps an added item's source text in `/PCAdded`; once its glyphs
            // are redacted, keeping it would leave the redacted text in the file. The item stays
            // as plain drawn content but is no longer editable.
            dict.remove(b"PCAdded");
            dict.remove(b"Metadata");
            // A new object: the original may be shared with other pages.
            retired.extend(list[i].as_ref());
            let fresh = doc.add(Object::Stream(Stream::flate(dict, &bytes)));
            rewritten.push(fresh);
            new_list[i] = Object::Ref(fresh);
            changed = true;
        }
        if changed || !out.xobjects.is_empty() || !out.replaced.is_empty() {
            let mut res = resources.clone();
            if !out.xobjects.is_empty() || !out.replaced.is_empty() {
                let mut xo = res.get(b"XObject").and_then(|x| doc.resolve(x).as_dict().cloned()).unwrap_or_default();
                // A full save keeps whatever is still referenced: unlink the originals this page no
                // longer draws so the removed image or form bytes cannot survive in the saved file.
                let page_content: Vec<Vec<u8>> = new_list
                    .iter()
                    .map(|o| match &*doc.resolve(o) {
                        Object::Stream(s) => s.decoded().unwrap_or_default(),
                        _ => Vec::new(),
                    })
                    .collect();
                interp::prune(&mut xo, &out.replaced, &page_content);
                for (n, r) in &out.xobjects {
                    xo.set(n.clone(), Object::Ref(*r));
                }
                res.set(b"XObject".to_vec(), Object::Dict(xo));
            }
            doc.update_dict(page.obj, |d| {
                d.set(b"Contents".to_vec(), Object::Array(new_list));
                d.set(b"Resources".to_vec(), Object::Dict(res));
            })?;
            // Tags must not keep what the page no longer shows.
            let after = doc.get(page.obj).as_dict().cloned().unwrap_or_default();
            let (_, new_data) = page_streams(doc, &after, pi)?;
            let (changed_ids, empty_ids) = tags::touched(doc, &resources, &data.join(&b'\n'), &new_data.join(&b'\n'));
            report.tags += tags::clean(doc, page.obj, None, &changed_ids, &empty_ids)?;
        }

        for (old, new, changed, empty) in out.tag_changes {
            report.tags += tags::clean(doc, page.obj, Some((old, new)), &changed, &empty)?;
        }

        // 2. Annotations: the marks, and whatever lies under them (with their pop-ups).
        let annots = annots_of(doc, &doc.get(page.obj).as_dict().cloned().unwrap_or_default());
        let mut removed: Vec<ObjRef> = Vec::new();
        for a in &annots {
            let Some(r) = a.as_ref() else { continue };
            let obj = doc.get(r);
            let Some(d) = obj.as_dict() else { continue };
            let kind = d.get(b"Subtype").map(|v| doc.resolve(v));
            let subtype = kind.as_deref().and_then(Object::as_name).ok_or(RedactError::InvalidMark(pi + 1))?;
            if subtype == b"Redact" {
                if page_marks.iter().any(|m| m.obj == r) {
                    removed.push(r);
                }
                continue;
            }

            if rect_of(doc, d.get(b"Rect")).is_some_and(|b| rects.iter().any(|x| pdfcraft_content::overlaps(*x, b, 0.0))) {
                removed.push(r);
                if subtype == b"Widget" {
                    let (_, name) = widget_owner.iter().find(|(w, _)| *w == r).ok_or(RedactError::InvalidMark(pi + 1))?;
                    if !doomed_fields.contains(name) {
                        doomed_fields.push(name.clone());
                    }
                } else {
                    report.annotations += 1;
                }
            }
        }
        retired.extend(removed.iter().copied());
        let kept: Vec<Object> = annots
            .into_iter()
            .filter(|a| {
                let Some(r) = a.as_ref() else { return true };
                if removed.contains(&r) {
                    return false;
                }
                // Pop-ups of removed annotations go too.
                let obj = doc.get(r);
                !obj.as_dict().and_then(|d| d.get(b"Parent")).and_then(Object::as_ref).is_some_and(|p| removed.contains(&p))
            })
            .collect();
        doc.update_dict(page.obj, |d| {
            d.remove(b"Thumb");
            d.remove(b"Metadata");
            if kept.is_empty() {
                d.remove(b"Annots");
            } else {
                d.set(b"Annots".to_vec(), Object::Array(kept));
            }
        })?;
    }

    // 3. Form fields with a widget under a mark (all their widgets go).
    for name in &doomed_fields {
        if pdfcraft_forms::fields(doc).iter().any(|f| &f.name == name) {
            pdfcraft_forms::delete_field(doc, name)?;
            report.fields += 1;
        }
    }

    // 3b. An XFA form mirrors its field values in the /XFA datasets packet, and a relayout
    // rebuilds fields and pages from that packet, so deleting the AcroForm field alone leaves the
    // redacted value in the file and lets a later relayout put it back. Once redactions are
    // applied the form stops being XFA: drop /AcroForm /XFA (template and datasets), the catalog's
    // /NeedsRendering, and BDF's own layout mark (pdfcraft_xfa::LAYOUT_KEY), leaving a plain
    // already-laid-out AcroForm that neither the saved file nor a relayout can restore from.
    if let Some(root) = doc.root() {
        // Refresh catalog metadata separately from document information.
        doc.update_dict(root, |d| {
            d.remove(b"Metadata");
        })?;
        let strip_xfa = |d: &mut Dict| {
            d.remove(b"XFA");
            d.remove(b"PCXfaLayout");
        };
        match doc.get(root).as_dict().and_then(|d| d.get(b"AcroForm").cloned()) {
            Some(Object::Ref(af)) if doc.get(af).as_dict().is_some_and(|d| d.contains(b"XFA")) => {
                doc.update_dict(af, strip_xfa)?;
                doc.update_dict(root, |d| {
                    d.remove(b"NeedsRendering");
                })?;
                report.xfa_removed = true;
            }
            Some(Object::Dict(mut af)) if af.contains(b"XFA") => {
                strip_xfa(&mut af);
                doc.update_dict(root, |d| {
                    d.set(b"AcroForm".to_vec(), Object::Dict(af));
                    d.remove(b"NeedsRendering");
                })?;
                report.xfa_removed = true;
            }
            _ => {}
        }
    }

    // 4. The boxes.
    for &pi in &by_page {
        let page_marks: Vec<&Mark> = chosen.iter().copied().filter(|m| m.page == pi).collect();
        let content = overlay_content(&page_marks);
        let page = pdfcraft_model::pages(doc).swap_remove(pi);
        let overlay = if !content.is_empty() {
            pdfcraft_edit::stamp(doc, pi, "Redaction", content.clone())?;
            let after = doc.get(page.obj);
            let last = after
                .as_dict()
                .and_then(|d| d.get(b"Contents"))
                .and_then(Object::as_array)
                .and_then(|a| a.last())
                .and_then(Object::as_ref)
                .ok_or(RedactError::Unreadable(pi + 1))?;
            Some((last, content))
        } else {
            None
        };
        let rects: Vec<_> = page_marks.iter().flat_map(|m| m.rects.iter().copied()).collect();
        checks.push((page.obj, rects, overlay));
    }

    interp::unlink_doomed(doc, &doomed_xobjects)?;
    retired.extend(doomed_xobjects);
    for old in retired.clone() {
        if let Some(d) = doc.get(old).as_dict() {
            retired.extend(d.reference(b"Metadata"));
            retired.extend(d.reference(b"SMask"));
            retired.extend(d.reference(b"Mask"));
            if let Some(a) = d.get(b"Alternates") {
                let list = doc.resolve(a);
                let Some(values) = list.as_array() else {
                    return Err(RedactError::Residue(1));
                };
                for v in values {
                    let alt = doc.resolve(v);
                    retired.insert(alt.as_dict().and_then(|d| d.reference(b"Image")).ok_or(RedactError::Residue(1))?);
                }
            }
        }
    }
    // Preserve resources used by other pages.
    for (pi, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        if by_page.contains(&pi) {
            continue;
        }
        let xo = p.dict.get(b"Resources").and_then(|v| doc.resolve(v).as_dict()?.get(b"XObject").cloned());
        let xo = xo.as_ref().map(|v| doc.resolve(v));
        let candidates = xo.as_deref().and_then(Object::as_dict);
        let refs = p.dict.get(b"Contents").map(|v| doc.resolve(v));
        if let Some(r) = p.dict.reference(b"Contents") {
            retired.remove(&r);
        }
        if let Some(a) = refs.as_deref().and_then(Object::as_array) {
            for r in a.iter().filter_map(Object::as_ref) {
                retired.remove(&r);
            }
        }
        if let Some(xo) = candidates {
            for (name, v) in xo.iter() {
                if let Some(r) = v.as_ref()
                    && retired.contains(&r)
                {
                    let (_, data) = page_streams(doc, &p.dict, pi)?;
                    if interp::content_draws(doc, &data, xo, name, 0, &mut HashSet::new()) == Some(true) {
                        if let Object::Stream(s) = &*doc.get(r)
                            && s.dict.get(b"Subtype").is_some_and(|v| doc.resolve(v).as_name() == Some(b"Image"))
                        {
                            let clean = image::shared(doc, s).ok_or(RedactError::UnsafeImage(pi + 1))?;
                            doc.set(r, Object::Stream(clean));
                        }
                        retired.remove(&r);
                    }
                }
            }
        }
    }
    // Verify rewritten blocks on every save.
    let sealed: Vec<_> = rewritten
        .into_iter()
        .filter_map(|r| match &*doc.get(r) {
            Object::Stream(s) => Some((r, s.raw.clone())),
            _ => None,
        })
        .collect();
    doc.check_full_save(move |saved, map| {
        let id = |r: &ObjRef| map.get(r).map(|n| ObjRef::new(*n, 0));
        if retired.iter().any(|r| map.contains_key(r)) {
            return Err("BDF could not verify the document structure. Export a fresh PDF and try again. Nothing was saved.".into());
        }
        for (old, raw) in &sealed {
            if let Some(r) = id(old)
                && !matches!(&*saved.get(r), Object::Stream(s) if s.raw == *raw
                && !s.dict.contains(b"PCAdded") && !s.dict.contains(b"Metadata"))
            {
                return Err("The redacted page has changed. Undo the later edits and save the redaction first.".into());
            }
        }
        let pages = pdfcraft_model::pages(saved);
        if saved.root().and_then(|r| saved.get(r).as_dict().map(|d| d.contains(b"Metadata"))) != Some(false) {
            return Err("BDF could not verify the document metadata. Remove hidden metadata and try again.".into());
        }
        let mut copy = saved.clone();
        let mut areas = Vec::new();
        let mut proof = saved.clone();
        for (old, rects, overlay) in &checks {
            let Some((pi, page)) = pages.iter().enumerate().find(|(_, p)| Some(p.obj) == id(old)) else {
                return Err("Cannot locate the redacted page. Save before reorganizing pages.".into());
            };
            if page.dict.contains(b"Thumb") || page.dict.contains(b"Metadata") {
                return Err(format!("BDF could not verify the metadata on page {}. Remove hidden metadata and try again.", pi + 1));
            }
            let (list, data) = page_streams(saved, &page.dict, pi).map_err(|e| e.to_string())?;
            let mut original = Vec::new();
            let mut skipped = false;
            for (item, bytes) in list.iter().zip(data) {
                if !skipped && overlay.as_ref().is_some_and(|(r, label)| id(r).is_some() && id(r) == item.as_ref() && *label == bytes) {
                    skipped = true;
                    if let Some(r) = item.as_ref() {
                        proof.set(r, Object::Stream(Stream::from_raw(Dict::new(), Vec::new())));
                    }
                } else {
                    original.push(bytes);
                }
            }
            areas.push((pi, rects.clone()));
            let res = page.dict.get(b"Resources").and_then(|r| saved.resolve(r).as_dict().cloned()).unwrap_or_default();
            let mut report = Report::default();
            let mut scope = Scope::new(rects, Mode::Verify, &mut report);
            scope.cleared.extend(cleared.iter().filter_map(id));
            let out = process(&mut copy, &mut scope, &original, &res, pdfcraft_content::Matrix::IDENTITY);
            if out.unsafe_content || out.unsafe_description || out.vertical || out.unsafe_image || out.residue > 0 {
                return Err(format!("BDF could not verify page {}. Check the marks or use a fresh export of the original PDF.", pi + 1));
            }
        }
        if let Some(check) = paint {
            for r in cleared.iter().filter_map(id) {
                let mut form = Dict::new();
                form.set(b"Subtype".to_vec(), Object::Name(b"Form".to_vec()));
                form.set(b"BBox".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(1), Object::Int(1)]));
                proof.set(r, Object::Stream(Stream::from_raw(form, Vec::new())));
            }
            check(&proof, &areas)?;
        }
        Ok(())
    });
    // Run the same save gate before committing the edit, not only on export.
    pdfcraft_cos::write_full(doc, &Default::default())?;
    Ok(report)
}

/// Remove redaction marks without applying them (`None` = all).
pub fn clear_marks(doc: &mut Document, pages: Option<&[usize]>) -> Result<usize, RedactError> {
    let all = marks(doc);
    let doomed: Vec<ObjRef> = all.iter().filter(|m| pages.is_none_or(|p| p.contains(&m.page))).map(|m| m.obj).collect();
    if doomed.is_empty() {
        return Err(RedactError::NothingToApply);
    }
    for p in pdfcraft_model::pages(doc) {
        let annots = annots_of(doc, &p.dict);
        let kept: Vec<Object> = annots
            .iter()
            .filter(|a| {
                let Some(r) = a.as_ref() else { return true };
                let parent = doc.get(r).as_dict().and_then(|d| d.get(b"Parent")).and_then(Object::as_ref);
                !doomed.contains(&r) && !parent.is_some_and(|p| doomed.contains(&p))
            })
            .cloned()
            .collect();
        if kept.len() != annots.len() {
            doc.update_dict(p.obj, |d| d.set(b"Annots".to_vec(), Object::Array(kept)))?;
        }
    }
    Ok(doomed.len())
}
