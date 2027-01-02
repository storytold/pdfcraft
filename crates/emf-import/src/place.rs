// Copyright (c) 2026 Ken Mantle (KenM76). MIT; adapted from pdfcer's verbs/place_emf.rs.
//! Put an imported drawing on a page of a document.

use pdfcraft_cos::{Dict, Document, Object};
use pdfcraft_edit::EditError;

use crate::ImportedEmf;

/// Draw `emf` on page `page` (0-based), on top of what the page already shows.
///
/// `rect` is the box `[x0, y0, x1, y1]` in the page as displayed (points, origin bottom-left,
/// after `/Rotate` and `/UserUnit`); the drawing is scaled to fill it. `None` centres the drawing
/// at its natural size, shrunk to fit inside 80% of the page. Returns the box used.
///
/// A page that cannot take content on top (see [`pdfcraft_edit::stamp`]) is refused with the
/// document unchanged.
pub fn place_emf(doc: &mut Document, page: usize, rect: Option<[f64; 4]>, emf: &ImportedEmf) -> Result<[f64; 4], EditError> {
    let pages = pdfcraft_model::pages(doc);
    let target = pages.get(page).ok_or_else(|| EditError::Invalid(format!("page {} does not exist", page.saturating_add(1))))?;
    let (pw, ph) = target.display_size(doc);
    let (w, h) = emf.size_pt();
    let rect = match rect {
        Some(r) => normalised(r)?,
        None => centred((w, h), (pw, ph)),
    };
    let (sx, sy) = ((rect[2] - rect[0]) / w, (rect[3] - rect[1]) / h);
    let cm = compose([sx, 0.0, 0.0, sy, rect[0], rect[1]], target.view_matrix(doc));
    if !cm.iter().all(|v| v.is_finite()) {
        return Err(EditError::Invalid("the box for the drawing is not usable".into()));
    }
    let name = free_name(doc, &target.dict);
    let [a, b, c, d, e, f] = cm;
    let content = format!("q\n{a} {b} {c} {d} {e} {f} cm\n/{name} Do\nQ\n");
    let helv = own_font(doc, &target.dict, b"PCHelv");
    pdfcraft_edit::stamp(doc, page, "PCEmf", content.into_bytes())?;
    restore_font(doc, page, b"PCHelv", helv)?;
    let form = emf.add_to(doc);
    register(doc, page, &name, form)?;
    Ok(rect)
}

fn normalised(r: [f64; 4]) -> Result<[f64; 4], EditError> {
    let r = [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])];
    let usable = r.iter().all(|v| v.is_finite()) && r[2] - r[0] > 0.0 && r[3] - r[1] > 0.0;
    if usable { Ok(r) } else { Err(EditError::Invalid("the box for the drawing is empty or not a number".into())) }
}

fn centred((w, h): (f64, f64), (pw, ph): (f64, f64)) -> [f64; 4] {
    let k = ((pw * 0.8) / w).min((ph * 0.8) / h).min(1.0);
    let (w, h) = (w * k, h * k);
    [(pw - w) / 2.0, (ph - h) / 2.0, (pw + w) / 2.0, (ph + h) / 2.0]
}

/// `first` then `then`, both as `[a b c d e f]` acting on row vectors.
fn compose(first: [f64; 6], then: [f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = first;
    let [g, h, i, j, k, l] = then;
    [a * g + b * i, a * h + b * j, c * g + d * i, c * h + d * j, e * g + f * i + k, e * h + f * j + l]
}

fn xobjects(doc: &Document, page: &Dict) -> Dict {
    let res = page.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default()
}

/// The page's own font `name` as it is now (`None` when the page has none by that name).
fn own_font(doc: &Document, page: &Dict, name: &[u8]) -> Option<Object> {
    let res = page.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned())?;
    let fonts = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned())?;
    fonts.get(name).cloned()
}

/// Put the page's font `name` back as it was before the stamp, which registers its own Helvetica
/// under `/PCHelv` whether or not the drawing uses it: a font of that name already on the page
/// keeps its place, and a page without one is left without it.
fn restore_font(doc: &mut Document, page: usize, name: &[u8], before: Option<Object>) -> Result<(), EditError> {
    let pages = pdfcraft_model::pages(doc);
    let p = pages.get(page).ok_or_else(|| EditError::Invalid("the page is gone".into()))?;
    let mut res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut fonts = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    match before {
        Some(font) => fonts.set(name.to_vec(), font),
        None => {
            fonts.remove(name);
        }
    }
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    let obj = p.obj;
    doc.update_dict(obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

/// A resource name no XObject on the page uses.
fn free_name(doc: &Document, page: &Dict) -> String {
    let taken = xobjects(doc, page);
    (0..=taken.len())
        .map(|k| if k == 0 { "PCEmf".to_string() } else { format!("PCEmf{k}") })
        .find(|n| taken.get(n.as_bytes()).is_none())
        .unwrap_or_else(|| "PCEmf".into())
}

/// Add the form to the page's own resources; shared resource dictionaries stay untouched.
fn register(doc: &mut Document, page: usize, name: &str, form: pdfcraft_cos::ObjRef) -> Result<(), EditError> {
    let pages = pdfcraft_model::pages(doc);
    let p = pages.get(page).ok_or_else(|| EditError::Invalid("the page is gone".into()))?;
    let mut res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut xo = xobjects(doc, &p.dict);
    xo.set(name.as_bytes().to_vec(), Object::Ref(form));
    res.set(b"XObject".to_vec(), Object::Dict(xo));
    let obj = p.obj;
    doc.update_dict(obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}
