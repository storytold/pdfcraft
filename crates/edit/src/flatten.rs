//! Flatten (Acrobat: Fill & Sign ▸ flatten, Print production ▸ Flattener, Prepare form ▸
//! Flatten): annotation appearances become ordinary page content and the annotations go away.
//!
//! Each visible annotation's normal appearance (for check boxes and radio buttons, the one its
//! `/AS` selects) is drawn into the page with the matrix of ISO 32000-2 §12.5.5 (Algorithm 8.1:
//! the appearance's bounding box, transformed by its `/Matrix`, mapped onto `/Rect`). Hidden
//! annotations and replies are left alone (a reply is not shown on the page: [`is_reply`]);
//! links are kept (they have no ink and stay clickable). Flattened
//! comments take their pop-ups and replies with them; flattened widgets are removed from the
//! form's field tree. An annotation whose appearance cannot be drawn is not flattened: it stays
//! as it is, so no comment or field value is lost with nothing in its place.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use crate::{EditError, check, matrix_number, page_list, place_tagged};

const HIDDEN: i64 = 2;
const NO_ROTATE: i64 = 16;
const NO_VIEW: i64 = 32;

/// A reply of type R: a markup annotation with an `/IRT` to the annotation it answers and an
/// `/RT` other than `/Group` (R is the default, so a missing, unknown or malformed `/RT` reads as
/// R, as the comment list reads it). It is shown in its comment's thread, never on the page
/// ("Interactive PDF processors shall not display replies to an annotation individually", ISO
/// 32000-2 Table 172), so flattening neither draws it nor builds it an appearance; it goes with
/// its comment. A `/RT /Group` member is part of its group's look and is flattened as any other
/// annotation. `/IRT` is a markup annotation's entry: a widget, link or pop-up with one is no
/// reply, and is flattened (or kept) as it would be without. Keep in step with hayro-interpret's
/// PdfCraft patch (81).
fn is_reply(doc: &Document, d: &Dict) -> bool {
    !matches!(d.name(b"Subtype"), Some(b"Widget" | b"Link" | b"Popup"))
        && d.get(b"IRT").is_some_and(|o| doc.resolve(o).as_dict().is_some())
        && d.get(b"RT").map(|o| doc.resolve(o)).as_deref().and_then(Object::as_name) != Some(b"Group")
}

fn nums(doc: &Document, o: Option<&Object>) -> Option<Vec<f64>> {
    let o = doc.resolve(o?);
    o.as_array()?.iter().map(|x| doc.resolve(x).as_f64()).collect()
}

/// The appearance stream to draw for an annotation, if it has one.
fn appearance(doc: &Document, d: &Dict) -> Option<ObjRef> {
    chosen_appearance(doc, d).map(|(stream, _)| stream)
}

/// [`appearance`], and whether the annotation's state (`/AS`) chose it. A check box can also have
/// one stream for on and off alike.
fn chosen_appearance(doc: &Document, d: &Dict) -> Option<(ObjRef, bool)> {
    let ap = doc.resolve(d.get(b"AP")?);
    let n = ap.as_dict()?.get(b"N")?.clone();
    match &n {
        Object::Ref(r) if matches!(&*doc.get(*r), Object::Stream(_)) => Some((*r, false)),
        _ => {
            let states = doc.resolve(&n);
            let state = d.name(b"AS")?;
            states.as_dict()?.get(state)?.as_ref().filter(|r| matches!(&*doc.get(*r), Object::Stream(_))).map(|r| (r, true))
        }
    }
}

/// Whether a widget's field has a value: its `/V`, or the nearest one inherited through `/Parent`
/// (ISO 32000-2 §12.7.4.1). An empty string or array is no value. Past the depth limit the answer
/// is yes: a value that wasn't checked must not be removed.
fn has_value(doc: &Document, widget: &Dict) -> bool {
    let mut d = widget.clone();
    let mut seen = HashSet::new();
    for _ in 0..64 {
        if let Some(v) = d.get(b"V") {
            return match &*doc.resolve(v) {
                Object::Null => false,
                Object::String(s) => !s.to_text().is_empty(),
                Object::Array(a) => !a.is_empty(),
                _ => true,
            };
        }
        let Some(parent) = d.reference(b"Parent").filter(|p| seen.insert(*p)) else { return false };
        let Some(next) = doc.get(parent).as_dict().cloned() else { return false };
        d = next;
    }
    true
}

/// Algorithm 8.1: the matrix that maps the form's bounding box onto the annotation rectangle.
fn placement(doc: &Document, form: &Dict, rect: [f64; 4]) -> Option<[f64; 6]> {
    let bbox = nums(doc, form.get(b"BBox")).filter(|b| b.len() == 4)?;
    let m = nums(doc, form.get(b"Matrix")).filter(|m| m.len() == 6).unwrap_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let pts = [(bbox[0], bbox[1]), (bbox[2], bbox[1]), (bbox[0], bbox[3]), (bbox[2], bbox[3])]
        .map(|(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
    let (x0, x1) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (y0, y1) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
    if x1 - x0 < 1e-9 || y1 - y0 < 1e-9 {
        return None; // empty appearance (e.g. replies): nothing to draw
    }
    let (sx, sy) = ((rect[2] - rect[0]) / (x1 - x0), (rect[3] - rect[1]) / (y1 - y0));
    Some([sx, 0.0, 0.0, sy, rect[0] - x0 * sx, rect[1] - y0 * sy])
}

/// `m` followed by a turn of `degrees` (the page's /Rotate) about the upper-left corner of
/// `rect`: a NoRotate annotation stays upright on a rotated page (ISO 32000-2 §12.5.3), its
/// upper-left corner where it was, which is how MuPDF and Poppler draw it.
fn upright(m: [f64; 6], degrees: i64, rect: [f64; 4]) -> [f64; 6] {
    let (sin, cos) = match degrees.rem_euclid(360) {
        90 => (1.0, 0.0),
        180 => (0.0, -1.0),
        270 => (-1.0, 0.0),
        _ => return m,
    };
    let (px, py) = (rect[0], rect[3]);
    let t = [cos, sin, -sin, cos, px - px * cos + py * sin, py - px * sin - py * cos];
    [
        m[0] * t[0] + m[1] * t[2],
        m[0] * t[1] + m[1] * t[3],
        m[2] * t[0] + m[3] * t[2],
        m[2] * t[1] + m[3] * t[3],
        m[4] * t[0] + m[5] * t[2] + t[4],
        m[4] * t[1] + m[5] * t[3] + t[5],
    ]
}

#[derive(Clone, Copy)]
enum Which {
    /// Every comment and/or every form field.
    Comments { comments: bool, fields: bool },
    /// Fill & Sign text, marks and signatures only.
    FillSign,
}

fn selected(doc: &Document, d: &Dict, which: Which) -> bool {
    let subtype = d.name(b"Subtype").unwrap_or_default();
    match which {
        // Comments are what the comment list calls comments: links, pop-ups and the non-markup
        // multimedia and print-production annotations (3D, Screen, Movie, RichMedia,
        // PrinterMark, TrapNet, Watermark) are neither comments nor fields, and stay (#3087).
        Which::Comments { comments, fields } => {
            if subtype == b"Widget" {
                fields
            } else {
                comments && pdfcraft_annot::is_comment_subtype(&String::from_utf8_lossy(subtype))
            }
        }
        Which::FillSign => !matches!(subtype, b"Link" | b"Popup" | b"Widget") && pdfcraft_annot::is_fill_sign(doc, d),
    }
}

/// An XObject name that is not already on the page, so a later flatten cannot replace `PCFl0`.
fn xobject_name(existing: &Dict, pending: &Dict, n: &mut u32) -> String {
    loop {
        let name = format!("PCFl{n}");
        if *n == u32::MAX {
            return format!("PCFl{}", existing.len().saturating_add(pending.len()));
        }
        *n += 1;
        if !existing.contains(name.as_bytes()) && !pending.contains(name.as_bytes()) {
            return name;
        }
    }
}

/// Copy usable property resources, including inherited resources supplied by the page model.
/// Invalid data must stay intact rather than being replaced while transferring membership.
fn properties(doc: &Document, page: &Dict) -> Option<Dict> {
    let Some(resources) = page.get(b"Resources") else { return Some(Dict::new()) };
    let resources = doc.resolve(resources);
    let Object::Dict(resources) = &*resources else { return None };
    let Some(properties) = resources.get(b"Properties") else { return Some(Dict::new()) };
    match &*doc.resolve(properties) {
        Object::Dict(properties) => Some(properties.clone()),
        _ => None,
    }
}

/// Validate an ISO 32000-1 §8.11.2.2 `/VE` visibility expression within recursion depth 16
/// and a shared node-visit `budget`.
fn valid_ve(doc: &Document, expr: &Object, depth: usize, budget: &mut usize) -> bool {
    if depth > 16 || *budget == 0 {
        return false;
    }
    *budget -= 1;
    let resolved = doc.resolve(expr);
    if let Some(arr) = resolved.as_array() {
        let [op, rest @ ..] = arr.as_slice() else { return false };
        let op_obj = doc.resolve(op);
        let Some(name) = op_obj.as_name() else { return false };
        match (name, rest) {
            (b"Not", [operand]) => valid_ve(doc, operand, depth + 1, budget),
            (b"And" | b"Or", [_, ..]) => rest.iter().all(|o| valid_ve(doc, o, depth + 1, budget)),
            _ => false,
        }
    } else if depth > 0 {
        expr.as_ref().is_some_and(|r| matches!(&*doc.get(r), Object::Dict(d) if d.name(b"Type") == Some(b"OCG")))
    } else {
        false
    }
}

/// Validate an `/OCMD` dictionary's `/P` policy and `/VE` visibility expression, if present.
fn valid_ocmd(doc: &Document, d: &Dict) -> bool {
    if let Some(p) = d.get(b"P")
        && !matches!(doc.resolve(p).as_name(), Some(b"AllOn" | b"AnyOn" | b"AnyOff" | b"AllOff"))
    {
        return false;
    }
    if let Some(ve) = d.get(b"VE")
        && !valid_ve(doc, ve, 0, &mut 4096)
    {
        return false;
    }
    true
}

/// Preserve the stored value, not a reconstructed membership dictionary. A direct inline
/// dictionary lacks an indirect reference (ObjRef) to identify it in page resources, and an
/// OCMD with a malformed or overly deep `/VE` expression stays on the annotation.
fn transferable(doc: &Document, annotation: &Dict, usable_properties: bool) -> bool {
    let Some(membership) = annotation.get(b"OC") else { return true };
    if !usable_properties {
        return false;
    }
    match &*doc.resolve(membership) {
        Object::Dict(d) => match d.name(b"Type") {
            Some(b"OCG") => membership.as_ref().is_some(),
            Some(b"OCMD") => valid_ocmd(doc, d),
            _ => false,
        },
        _ => false,
    }
}

#[derive(Default)]
struct Retained {
    refs: HashSet<ObjRef>,
    inline: HashSet<usize>,
}

impl Retained {
    fn contains(&self, index: usize, entry: &Object) -> bool {
        self.inline.contains(&index) || entry.as_ref().is_some_and(|r| self.refs.contains(&r))
    }

    fn insert(&mut self, index: usize, entry: &Object) {
        if let Some(r) = entry.as_ref() {
            self.refs.insert(r);
        } else {
            self.inline.insert(index);
        }
    }
}

/// Retained annotations keep their replies and pop-ups, including transitive reply chains.
///
/// Retention is strictly downward (parent -> child/reply/popup). A non-transferable child does not
/// keep its transferable parent, matching the engine invariant for undrawn children (#1794).
fn retained_annotations(doc: &Document, list: &[Object], usable_properties: bool) -> Retained {
    let mut children: HashMap<ObjRef, Vec<ObjRef>> = HashMap::new();
    let mut inline_children: HashMap<ObjRef, Vec<usize>> = HashMap::new();
    let mut pending = Vec::new();
    let mut retained = Retained::default();
    for (k, entry) in list.iter().enumerate() {
        let object = doc.resolve(entry);
        let Some(annotation) = object.as_dict() else { continue };
        let not_transferable = !transferable(doc, annotation, usable_properties);
        if let Some(reference) = entry.as_ref() {
            if not_transferable {
                pending.push(reference);
            }
            if let Some(parent) = annotation.reference(b"IRT") {
                children.entry(parent).or_default().push(reference);
            }
            if annotation.name(b"Subtype") == Some(b"Popup")
                && let Some(parent) = annotation.reference(b"Parent")
            {
                children.entry(parent).or_default().push(reference);
            }
        } else {
            if not_transferable {
                retained.inline.insert(k);
            }
            if let Some(parent) = annotation.reference(b"IRT") {
                inline_children.entry(parent).or_default().push(k);
            }
            if annotation.name(b"Subtype") == Some(b"Popup")
                && let Some(parent) = annotation.reference(b"Parent")
            {
                inline_children.entry(parent).or_default().push(k);
            }
        }
    }
    while let Some(current) = pending.pop() {
        if !retained.refs.insert(current) {
            continue;
        }
        if let Some(kids) = children.get(&current) {
            pending.extend(kids.iter().copied());
        }
        if let Some(inline_kids) = inline_children.get(&current) {
            retained.inline.extend(inline_kids.iter().copied());
        }
    }
    retained
}

/// A Properties resource name that is not already on the page or in `pending`.
fn property_name(existing: &Dict, pending: &Dict, n: &mut u64) -> Option<String> {
    loop {
        let name = format!("PCFlOC{n}");
        *n = n.checked_add(1)?;
        if !existing.contains(name.as_bytes()) && !pending.contains(name.as_bytes()) {
            return Some(name);
        }
    }
}

/// Flatten comments and/or form fields on `pages`. Returns how many annotations were merged
/// into page content.
pub fn flatten(doc: &mut Document, pages: &[usize], comments: bool, fields: bool) -> Result<usize, EditError> {
    flatten_drawn(doc, pages, comments, fields).map(|f| f.drawn)
}

/// [`flatten`], saying which widgets the pages show now: a field can also go with nothing in its
/// place, when its widgets are on no page or of no size, or its appearance draws nothing.
pub fn flatten_drawn(doc: &mut Document, pages: &[usize], comments: bool, fields: bool) -> Result<Flattened, EditError> {
    flatten_which(doc, pages, Which::Comments { comments, fields })
}

/// What [`flatten_drawn`] merged into page content.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Flattened {
    /// How many annotations, widgets included.
    pub drawn: usize,
    /// The form fields' widgets among them, but for those of no size: they don't show. Each with
    /// whether its state (`/AS`) chose what was drawn; else it looks the same in every state.
    pub widgets: HashMap<ObjRef, bool>,
}

/// Bake Fill & Sign text, marks and signatures into `pages` and remove those annotations.
/// Other comments, links and form fields stay. Returns how many appearances were drawn.
/// Does not modify the document when nothing matches.
pub fn flatten_fill_sign(doc: &mut Document, pages: &[usize]) -> Result<usize, EditError> {
    flatten_which(doc, pages, Which::FillSign).map(|f| f.drawn)
}

/// The first annotation flattening would turn into page content with `?` in it, before anything
/// changes: one whose appearance PdfCraft drew with `?` for characters its fonts can't draw
/// (`pdfcraft_fonts::UNDRAWN_MARK`: a form field's value, a comment's text), or a comment without
/// an appearance whose text the standard fonts can't draw. Its page (0-based), whether it is a
/// form field, and the character.
fn undrawn_on(doc: &Document, all: &[pdfcraft_model::Page], pages: &[usize], which: Which) -> Option<(usize, bool, char)> {
    for &i in pages {
        let list = all.get(i)?.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        let usable_properties = properties(doc, &all[i].dict).is_some();
        let retained = retained_annotations(doc, &list, usable_properties);
        for (k, entry) in list.iter().enumerate() {
            if retained.contains(k, entry) {
                continue;
            }
            let Some(d) = doc.resolve(entry).as_dict().cloned() else { continue };
            let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
            // A reply is never drawn into the page (`is_reply`), so its text can't bake in a `?`.
            if !selected(doc, &d, which) || flags & (HIDDEN | NO_VIEW) != 0 || !transferable(doc, &d, usable_properties) || is_reply(doc, &d) {
                continue;
            }
            let widget = d.name(b"Subtype") == Some(b"Widget");
            let drawn = pdfcraft_fonts::undrawn_mark(&d);
            let would_draw = || (!widget && appearance(doc, &d).is_none()).then(|| pdfcraft_annot::appearance::undrawable_text(&d)).flatten();
            if let Some(c) = drawn.or_else(|| would_draw().map(|(_, c)| c)) {
                return Some((i, widget, c));
            }
        }
    }
    None
}

/// Ensure comments without stored appearances have appearances generated before flattening.
fn prepare_appearances(doc: &mut Document, list: &[Object], which: Which, retained: &HashSet<ObjRef>, usable_properties: bool) {
    for entry in list {
        let Some(r) = entry.as_ref() else { continue };
        if retained.contains(&r) {
            continue;
        }
        let d = doc.resolve(entry).as_dict().cloned().unwrap_or_default();
        let subtype = d.name(b"Subtype").unwrap_or_default();
        if subtype == b"Widget" || !selected(doc, &d, which) || !transferable(doc, &d, usable_properties) {
            continue;
        }
        let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
        // A reply is not shown on the page (`is_reply`), so it gets no appearance either.
        if flags & (HIDDEN | NO_VIEW) != 0 || is_reply(doc, &d) || appearance(doc, &d).is_some() {
            continue;
        }
        // A subtype this build cannot draw fails here and is kept below, so the comment is not
        // deleted with nothing drawn in its place. (Text the standard fonts can't draw was
        // refused before anything changed: `undrawn_on`.)
        let _ = pdfcraft_annot::set_appearance(doc, r);
    }
}

/// Adds to `gone` and `gone_inline` the pop-ups and replies of what is in them, at any depth of
/// the thread and in any order of `/Annots`, passing by the entries `stays` keeps. What points at
/// each annotation (a pop-up by `/Parent`, a reply by `/IRT`) is gathered once, then followed
/// from what went. `/Annots` should hold references (ISO 32000-2 Table 31), but a pop-up or
/// reply written inline still goes with what it points at; nothing can point at it in turn.
fn take_threads(
    doc: &Document,
    list: &[Object],
    gone: &mut HashSet<ObjRef>,
    gone_inline: &mut HashSet<usize>,
    stays: impl Fn(usize, &Object) -> bool,
) {
    let mut pointing: HashMap<ObjRef, Vec<ObjRef>> = HashMap::new();
    let mut pointing_inline: Vec<(ObjRef, usize)> = Vec::new();
    for (k, entry) in list.iter().enumerate() {
        if stays(k, entry) {
            continue;
        }
        let r = entry.as_ref();
        let obj = doc.resolve(entry);
        let Some(d) = obj.as_dict() else { continue };
        let popup_of = d.reference(b"Parent").filter(|_| d.name(b"Subtype") == Some(b"Popup"));
        // Only a reply goes with what it answers: a `/RT /Group` member was drawn (and went) or
        // stays, hidden or undrawable, as any annotation.
        let reply_to = d.reference(b"IRT").filter(|_| is_reply(doc, d));
        for p in popup_of.into_iter().chain(reply_to) {
            match r {
                Some(r) => pointing.entry(p).or_default().push(r),
                None => pointing_inline.push((p, k)),
            }
        }
    }
    let mut follow: Vec<ObjRef> = gone.iter().copied().collect();
    while let Some(p) = follow.pop() {
        for &r in pointing.get(&p).into_iter().flatten() {
            if gone.insert(r) {
                follow.push(r);
            }
        }
    }
    gone_inline.extend(pointing_inline.into_iter().filter(|(p, _)| gone.contains(p)).map(|(_, k)| k));
}

/// Runs [`flatten_in`] on a copy of `doc` (unchanged objects are shared) and keeps it only on
/// success, so a page refused part way leaves the pages before it as they were.
fn flatten_which(doc: &mut Document, pages: &[usize], which: Which) -> Result<Flattened, EditError> {
    let mut work = doc.clone();
    let drawn = flatten_in(&mut work, pages, which)?;
    *doc = work;
    Ok(drawn)
}

/// `page` with what its own dictionary holds now, after an edit: re-reading this one page,
/// where walking the whole page tree again for every flattened page would be quadratic.
/// Inherited attributes stay as they were collected, under the page's own entries.
fn refreshed(doc: &Document, page: &pdfcraft_model::Page) -> pdfcraft_model::Page {
    let mut dict = page.dict.clone();
    if let Some(own) = doc.get(page.obj).as_dict() {
        for (k, v) in own.iter() {
            dict.set(k.clone(), v.clone());
        }
    }
    pdfcraft_model::Page { obj: page.obj, dict }
}

fn flatten_in(doc: &mut Document, pages: &[usize], which: Which) -> Result<Flattened, EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    // `?` in an appearance can still be fixed (a field's value, a comment's text are stored as
    // typed, and other viewers redraw form fields); flattened, it would be the page for good.
    if let Some((i, widget, c)) = undrawn_on(doc, &all, pages, which) {
        return Err(EditError::Invalid(format!(
            "can't flatten {} on page {}: it shows ? in place of \"{}\" (U+{:04X}), which its font can't draw, and flattening would make that permanent (nothing was flattened); change or remove that text first",
            if widget { "a form field" } else { "a comment" },
            i + 1,
            c.escape_debug(),
            u32::from(c)
        )));
    }
    let mut out = Flattened::default();
    let mut removed_widgets: HashSet<ObjRef> = HashSet::new();
    for &i in pages {
        let page = all[i].clone();
        let annots_obj = page.dict.get(b"Annots").cloned();
        let Some(list) = annots_obj.as_ref().map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()) else { continue };
        let mut content = String::new();
        let mut xobjects = Dict::new();
        let existing_properties = properties(doc, &page.dict);
        let mut added_properties = Dict::new();
        let mut retained = retained_annotations(doc, &list, existing_properties.is_some());
        let mut property_n = 0u64;
        let mut name_n = 0u32;
        let existing_xo = page
            .dict
            .get(b"Resources")
            .map(|r| doc.resolve(r))
            .and_then(|r| r.as_dict().cloned())
            .and_then(|r| r.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()))
            .unwrap_or_default();
        let mut gone: HashSet<ObjRef> = HashSet::new();
        let mut gone_inline: HashSet<usize> = HashSet::new();
        // Selected, but nothing was drawn for it: it stays, pop-up and reply handling included.
        let mut undrawn: HashSet<ObjRef> = HashSet::new();
        let rotation = page.dict.get(b"Rotate").map(|r| doc.resolve(r)).and_then(|r| r.as_int()).unwrap_or(0);
        // A viewer draws many comments from their dictionary even when the file stores no
        // appearance (notes, FreeText, ink, stamps…). Build the appearance it would show, so
        // flattening keeps a comment that still has ink on screen instead of deleting it.
        prepare_appearances(doc, &list, which, &retained.refs, existing_properties.is_some());
        for (k, entry) in list.iter().enumerate() {
            let obj = doc.resolve(entry);
            let Some(d) = obj.as_dict() else { continue };
            let subtype = d.name(b"Subtype").unwrap_or_default();
            let widget = subtype == b"Widget";
            if retained.contains(k, entry) || !transferable(doc, d, existing_properties.is_some()) {
                retained.insert(k, entry);
                continue;
            }
            if !selected(doc, d, which) {
                continue;
            }
            let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
            // Not on the page, so not drawn into it; a reply goes with its comment (below).
            if flags & (HIDDEN | NO_VIEW) != 0 || is_reply(doc, d) {
                continue;
            }
            let rect = nums(doc, d.get(b"Rect")).filter(|r| r.len() == 4).map(|r| [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]);
            let mut drew = false;
            if let (Some((ap, by_state)), Some(rect)) = (chosen_appearance(doc, d), rect) {
                let form = doc.get(ap).as_dict().cloned().unwrap_or_default();
                if let Some(m) = placement(doc, &form, rect) {
                    let m = if flags & NO_ROTATE != 0 { upright(m, rotation, rect) } else { m };
                    if let Some(membership) = d.get(b"OC") {
                        let Some(existing) = existing_properties.as_ref() else { continue };
                        let Some(name) = property_name(existing, &added_properties, &mut property_n) else {
                            retained.insert(k, entry);
                            continue;
                        };
                        content.push_str(&format!("/OC /{name} BDC\n"));
                        added_properties.set(name.into_bytes(), membership.clone());
                    }
                    let name = xobject_name(&existing_xo, &xobjects, &mut name_n);
                    // In full: an appearance made in small units has a scale that a few decimals
                    // would change, or make 0, which draws nothing.
                    content.push_str(&format!("q {} cm /{name} Do Q\n", m.map(matrix_number).join(" ")));
                    if d.contains(b"OC") {
                        content.push_str("EMC\n");
                    }
                    xobjects.set(name.into_bytes(), Object::Ref(ap));
                    out.drawn += 1;
                    // Drawn onto no area, it doesn't show.
                    let shows = rect[2] - rect[0] > 1e-9 && rect[3] - rect[1] > 1e-9;
                    if widget
                        && shows
                        && let Some(r) = entry.as_ref()
                    {
                        out.widgets.insert(r, by_state);
                    }
                    drew = true;
                }
            }
            // A comment whose ink was not written into the page stays. Removing it would drop
            // the annotation (a cloudy square this builder cannot draw, for example) with nothing
            // left on the page. A widget stays when it has no appearance to draw at all (none
            // stored, or none for its selected state): removing it would lose the field's value
            // with nothing in its place (#1794). One whose appearance draws nothing (an empty
            // stream) shows nothing anywhere, so flattening still removes it, and so does one whose
            // field has no value: there is nothing to lose (#4017).
            if !drew {
                let keep = appearance(doc, d).is_none() && (!widget || has_value(doc, d));
                if keep && let Some(r) = entry.as_ref() {
                    undrawn.insert(r);
                }
                if !widget || keep {
                    continue;
                }
            }
            match entry.as_ref() {
                Some(r) => {
                    gone.insert(r);
                    if widget {
                        removed_widgets.insert(r);
                    }
                }
                None => {
                    gone_inline.insert(k);
                }
            }
        }
        if gone.is_empty() && gone_inline.is_empty() {
            continue;
        }
        // Pop-ups and replies of what was flattened go too, except a reply that stayed because
        // it could not be drawn (its content would go with nothing in its place) and what is
        // retained with its thread.
        take_threads(doc, &list, &mut gone, &mut gone_inline, |k, entry| {
            entry.as_ref().is_some_and(|r| undrawn.contains(&r)) || retained.contains(k, entry)
        });
        let kept: Vec<Object> = list
            .iter()
            .enumerate()
            .filter(|(k, e)| !gone_inline.contains(k) && !e.as_ref().is_some_and(|r| gone.contains(&r)))
            .map(|(_, e)| e.clone())
            .collect();
        if !content.is_empty() {
            // The page's own resources, with the appearances as XObjects.
            let mut res = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
            let mut xo = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
            for (k, v) in xobjects.iter() {
                xo.set(k.clone(), v.clone());
            }
            res.set(b"XObject".to_vec(), Object::Dict(xo));
            if !added_properties.is_empty() {
                let mut properties = existing_properties.unwrap_or_default();
                for (key, value) in added_properties.iter() {
                    properties.set(key.clone(), value.clone());
                }
                res.set(b"Properties".to_vec(), Object::Dict(properties));
            }
            doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
            let page = refreshed(doc, &page);
            place_tagged(doc, &page, "Flattened", content.into_bytes(), false)?;
        }
        let page_now = refreshed(doc, &page);
        match page_now.dict.get(b"Annots").and_then(|a| a.as_ref()).filter(|r| doc.get(*r).as_array().is_some()) {
            Some(r) => doc.set(r, Object::Array(kept)),
            None => doc.update_dict(page.obj, |d| {
                if kept.is_empty() {
                    d.remove(b"Annots");
                } else {
                    d.set(b"Annots".to_vec(), Object::Array(kept));
                }
            })?,
        }
    }
    // A field whose widgets are on no page has nothing to draw, but flattening every field of the
    // document must still take it out of the form, or other software keeps seeing one (#1470).
    let orphans = matches!(which, Which::Comments { fields: true, .. }) && (0..all.len()).all(|i| pages.contains(&i));
    if !removed_widgets.is_empty() || orphans {
        let on_page: HashSet<ObjRef> = page_list(doc)
            .iter()
            .filter_map(|p| p.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()))
            .flatten()
            .filter_map(|e| e.as_ref())
            .collect();
        prune_fields(doc, &removed_widgets, orphans.then_some(&on_page))?;
    }
    Ok(out)
}

#[cfg(test)]
thread_local! {
    /// How many field-tree nodes `prune_fields` visited on this thread.
    pub(crate) static KEEP_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether the field at `r` is a signature field: its `/FT`, or the nearest one up its `/Parent`
/// chain (field types are inherited). The walk stops after 64 parents, so a cycle ends.
fn is_signature_field(doc: &Document, r: ObjRef) -> bool {
    let mut node = r;
    for _ in 0..=64 {
        let obj = doc.get(node);
        let Some(d) = obj.as_dict() else { return false };
        if let Some(ft) = d.get(b"FT").map(|v| doc.resolve(v)).and_then(|v| v.as_name().map(|n| n.to_vec())) {
            return ft == b"Sig";
        }
        let Some(parent) = d.get(b"Parent").and_then(|p| p.as_ref()) else { return false };
        node = parent;
    }
    false
}

/// Remove flattened widgets from the AcroForm field tree, and fields left without widgets. With
/// `on_page`, also the widgets (fields without kids) that are on no page.
///
/// A widget that stays on its page (a hidden one, which is not drawn) stays a field. When its
/// field tree is one `/AcroForm /Fields` does not list (a form whose `/Fields` leaves fields out,
/// or that has none), viewers find it from the page all the same; its tree is pruned like the
/// listed ones, and what survives is listed, so the widget left on the page belongs to the form
/// and its tree no longer holds the widgets flattened away. A document with no form dictionary
/// gets one only to list such a field.
fn prune_fields(doc: &mut Document, widgets: &HashSet<ObjRef>, on_page: Option<&HashSet<ObjRef>>) -> Result<(), EditError> {
    let Some(root) = doc.root() else { return Ok(()) };
    let af = doc.get(root).as_dict().and_then(|d| d.get(b"AcroForm").cloned());
    let af_ref = af.as_ref().and_then(Object::as_ref);
    let existing = af.as_ref().map(|af| doc.resolve(af)).and_then(|af| af.as_dict().cloned());
    let had_form = existing.is_some();
    let mut af_dict = existing.unwrap_or_default();
    let fields = af_dict.get(b"Fields").map(|f| doc.resolve(f)).and_then(|f| f.as_array().cloned()).unwrap_or_default();
    // Returns whether the node survives, and whether that answer depends on the depth cutoff.
    // `known` holds each node's answer once it is visited, so a node listed twice is pruned once,
    // and one still being visited (a cycle) survives. An answer the cutoff decided records the depth
    // it was reached at, and a shallower path visits the node again: at most once per depth.
    fn keep(
        doc: &mut Document,
        r: ObjRef,
        widgets: &HashSet<ObjRef>,
        on_page: Option<&HashSet<ObjRef>>,
        known: &mut HashMap<ObjRef, (bool, Option<usize>)>,
        depth: usize,
    ) -> (bool, bool) {
        #[cfg(test)]
        KEEP_CALLS.with(|c| c.set(c.get().saturating_add(1)));
        if widgets.contains(&r) {
            return (false, false);
        }
        if depth > 64 {
            return (true, true);
        }
        match known.get(&r) {
            Some(&(survives, None)) => return (survives, false),
            Some(&(survives, Some(at))) if depth >= at => return (survives, true),
            _ => {}
        }
        known.insert(r, (true, None));
        let Some(d) = doc.get(r).as_dict().cloned() else { return (true, false) };
        // A page-tree node in a field's /Kids (a malformed file) is not a field (ISO 32000-2
        // §7.7.3.2, Table 30): it is left as it is, and its pages are not pruned as widgets.
        if matches!(d.name(b"Type"), Some(b"Pages" | b"Page")) {
            return (true, false);
        }
        let Some(kids) = d.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned()) else {
            let survives = on_page.is_none_or(|p| p.contains(&r));
            known.insert(r, (survives, None));
            return (survives, false);
        };
        let mut cut = false;
        let survivors: Vec<Object> = kids
            .iter()
            .filter(|k| {
                k.as_ref().is_none_or(|kr| {
                    let (survives, kid_cut) = keep(doc, kr, widgets, on_page, known, depth + 1);
                    cut |= kid_cut;
                    survives
                })
            })
            .cloned()
            .collect();
        if survivors.len() != kids.len() {
            let _ = doc.update_dict(r, |d| d.set(b"Kids".to_vec(), Object::Array(survivors.clone())));
        }
        known.insert(r, (!survivors.is_empty(), cut.then_some(depth)));
        (!survivors.is_empty(), cut)
    }
    let mut known = HashMap::new();
    let mut survivors: Vec<Object> =
        fields.iter().filter(|f| f.as_ref().is_none_or(|r| keep(doc, r, widgets, on_page, &mut known, 0).0)).cloned().collect();
    // Then the trees of the widgets left on the pages that the listed ones did not reach.
    let unlisted: Vec<ObjRef> = widget_roots(doc, &known).into_iter().filter(|(_, top)| !known.contains_key(top)).map(|(_, top)| top).collect();
    let mut adopted = HashSet::new();
    for top in unlisted {
        if adopted.insert(top) && keep(doc, top, widgets, on_page, &mut known, 0).0 {
            survivors.push(Object::Ref(top));
        }
    }
    // And the trees whose widgets were all flattened, which neither reaches: they lose those
    // widgets too, and are not listed, as no widget of theirs is left on a page.
    let mut kids_of = HashMap::new();
    let drawn_tops: Vec<ObjRef> = widgets.iter().filter_map(|w| field_top(doc, *w, &mut kids_of)).collect();
    for top in drawn_tops {
        if !known.contains_key(&top) {
            keep(doc, top, widgets, on_page, &mut known, 0);
        }
    }
    // A field taken out of a kept parent's `/Kids` leaves `/Fields` as long as it was, and still
    // needs `/CO` and `/SigFlags` cleaned.
    let removed_any = known.values().any(|&(survives, _)| !survives);
    if survivors.len() == fields.len() && widgets.is_empty() && adopted.is_empty() && !removed_any {
        return Ok(()); // only looked for fields on no page, and there were none
    }
    if !had_form && survivors.is_empty() {
        return Ok(()); // no form, and no field left to list in one
    }
    // Every field left in the tree, however deep: `known` stops at the depth cutoff, so walk the
    // kept tree again from `/Fields`, each node once (a cycle ends where it began).
    let mut surviving: HashSet<ObjRef> = HashSet::new();
    let mut stack: Vec<ObjRef> = survivors.iter().filter_map(Object::as_ref).collect();
    while let Some(r) = stack.pop() {
        if widgets.contains(&r) || matches!(known.get(&r), Some(&(false, _))) || !surviving.insert(r) {
            continue;
        }
        let Some(d) = doc.get(r).as_dict().cloned() else { continue };
        if let Some(kids) = d.get(b"Kids").map(|k| doc.resolve(k)).and_then(|k| k.as_array().cloned()) {
            stack.extend(kids.iter().filter_map(Object::as_ref));
        }
    }
    af_dict.set(b"Fields".to_vec(), Object::Array(survivors));
    // #2670: the calculation order keeps only the fields that are left, and goes once it is empty.
    // Only the form's keys change: an indirect `/CO` or `/SigFlags` may be shared, so it is neither
    // freed (that would null the other references) nor rewritten (they would see the shorter
    // list). A shortened order is the form's own direct array; once nothing refers to the old
    // object, a full save leaves it out.
    if let Some(co_obj) = af_dict.get(b"CO").cloned() {
        let co_array = doc.resolve(&co_obj).as_array().cloned().unwrap_or_default();
        let before = co_array.len();
        let co_survivors: Vec<Object> = co_array.into_iter().filter(|item| item.as_ref().is_some_and(|r| surviving.contains(&r))).collect();
        if co_survivors.is_empty() {
            af_dict.remove(b"CO");
        } else if co_survivors.len() != before {
            af_dict.set(b"CO".to_vec(), Object::Array(co_survivors));
        }
    }
    // #2670: with no signature field left, the form no longer claims to hold signatures.
    if !surviving.iter().any(|&r| is_signature_field(doc, r)) {
        af_dict.remove(b"SigFlags");
    }
    match af_ref.filter(|_| had_form) {
        Some(r) => doc.set(r, Object::Dict(af_dict)),
        None => doc.update_dict(root, |d| d.set(b"AcroForm".to_vec(), Object::Dict(af_dict)))?,
    }
    Ok(())
}

/// Most `/Parent` links climbed from a widget to the top of its field tree.
const MAX_PARENT_DEPTH: usize = 64;

/// Each widget on the pages, with the top of its field tree (see [`field_top`]), in page order.
/// A widget whose climb does not reach a top is left out, and so is one in `known` (already
/// visited), which is not climbed.
fn widget_roots<V>(doc: &Document, known: &HashMap<ObjRef, V>) -> Vec<(ObjRef, ObjRef)> {
    let mut out = Vec::new();
    let mut kids_of = HashMap::new();
    for page in page_list(doc) {
        let annots = page.dict.get(b"Annots").map(|a| doc.resolve(a)).and_then(|a| a.as_array().cloned()).unwrap_or_default();
        for r in annots.iter().filter_map(Object::as_ref) {
            let Some(d) = doc.get(r).as_dict().cloned() else { continue };
            if d.name(b"Subtype") != Some(b"Widget") || !(d.contains(b"FT") || d.contains(b"T") || d.contains(b"Parent")) {
                continue;
            }
            if known.contains_key(&r) {
                continue;
            }
            if let Some(top) = field_top(doc, r, &mut kids_of) {
                out.push((r, top));
            }
        }
    }
    out
}

/// The top of a field tree, climbed from `node` through `/Parent`: the first node with no
/// `/Parent`. Each link counts only when the parent's `/Kids` lists the node climbed from (the
/// parent is "the field whose Kids array includes this field", ISO 32000-2 §12.7.4.1, Table 226).
/// `None` when the climb does not reach a top: a cycle, a link to something that is not a field
/// dictionary (a page-tree node is not one) or does not list the node, or more than
/// [`MAX_PARENT_DEPTH`] links.
///
/// `kids_of` holds the set of `/Kids` each parent listed when it was first climbed through, so a
/// parent with many widgets is read once per pass, not once per widget. It is only valid while
/// the document does not change.
fn field_top(doc: &Document, node: ObjRef, kids_of: &mut HashMap<ObjRef, HashSet<ObjRef>>) -> Option<ObjRef> {
    let mut top = node;
    let mut climbed = HashSet::from([node]);
    for _ in 0..=MAX_PARENT_DEPTH {
        let parent = match doc.get(top).as_dict()?.get(b"Parent") {
            None | Some(Object::Null) => return Some(top),
            Some(p) => p.as_ref()?,
        };
        if !climbed.insert(parent) {
            return None;
        }
        let parent_obj = doc.get(parent);
        let parent_dict = parent_obj.as_dict()?;
        // A page-tree node is not a field, even one whose /Kids lists the widget (a malformed
        // page tree): taking it for one would prune its pages as drawn-away kids.
        if matches!(parent_dict.name(b"Type"), Some(b"Pages" | b"Page")) {
            return None;
        }
        if let Entry::Vacant(e) = kids_of.entry(parent) {
            let kids = parent_dict.get(b"Kids").map(|k| doc.resolve(k))?;
            e.insert(kids.as_array()?.iter().filter_map(Object::as_ref).collect());
        }
        if !kids_of.get(&parent).is_some_and(|listed| listed.contains(&top)) {
            return None;
        }
        top = parent;
    }
    None
}
