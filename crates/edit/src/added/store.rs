use pdfcraft_content::Matrix;

use super::draw::{draw, params};
use super::layout::{first_undrawable, is_thai, nums, shaped_arabic, thai_error};
use super::types::{Added, AddedImage, AddedText, CHAR_SPACING_LIMIT, Family, Ink, MarkerScan, TAG};
use super::{Content, Dict, Document, EditError, GlyphError, MarkKind, ObjRef, Object, Stream, align_from, check, contents, page_list, place_tagged};

/// A text item's gray or CMYK ink. Items written before inks, and an ink out of range or not
/// made only of numbers (a `/Gray` name, a `/CMYK` entry that isn't a number), have none: the
/// text paints in its RGB `/Color`.
fn ink(doc: &Document, d: &Dict) -> Option<Ink> {
    let ink = if let Some(g) = d.get(b"Gray") {
        Ink::Gray(read_value(doc, g, Object::as_f64)?)
    } else {
        // Four entries or none: a longer array is never copied or read through.
        read_value(doc, d.get(b"CMYK")?, |cmyk| {
            let [c, m, y, k] = cmyk.as_array()?.as_slice() else { return None };
            Some(Ink::Cmyk([c.as_f64()?, m.as_f64()?, y.as_f64()?, k.as_f64()?]))
        })?
    };
    Some(ink).filter(|i| i.valid())
}

/// `f` of `o`, a reference followed. A direct value is read where it is, never copied, so a
/// large one a file puts there costs nothing to look at.
fn read_value<T>(doc: &Document, o: &Object, f: impl FnOnce(&Object) -> T) -> T {
    match o {
        Object::Ref(_) => f(&doc.resolve(o)),
        direct => f(direct),
    }
}

/// Parses an added item dictionary (`/PCAdded`) into [`Content`].
fn parse(doc: &Document, d: &Dict) -> Option<Content> {
    let r = nums(doc, d.get(b"Rect"));
    let rect: [f64; 4] = r.try_into().ok()?;
    match d.name(b"Kind")? {
        b"Text" => {
            let (family, bold, italic) = Family::from_base(d.name(b"Font").unwrap_or(b"Helvetica"));
            let font_resource = d.name(b"FontResource").map(|n| String::from_utf8_lossy(n).into_owned());
            let c = nums(doc, d.get(b"Color"));
            let text = d.get(b"Text").and_then(|t| doc.resolve(t).as_string().map(|s| s.to_text())).unwrap_or_default();
            let align = align_from(d.int(b"Align"));
            // At most one entry per paragraph, whatever the file says.
            let aligns = d
                .get(b"Aligns")
                .and_then(|a| {
                    doc.resolve(a)
                        .as_array()
                        .map(|a| a.iter().take(crate::paragraph_align::count(&text)).map(|v| v.as_int().map(|c| align_from(Some(c)))).collect())
                })
                .unwrap_or_default();
            let mut t = AddedText {
                rect,
                text,
                family,
                bold,
                italic,
                size: d.get(b"Size").and_then(Object::as_f64).unwrap_or(12.0),
                color: if c.len() == 3 { [c[0], c[1], c[2]] } else { [0.0; 3] },
                ink: ink(doc, d),
                align,
                aligns: crate::paragraph_align::tidy(aligns, align),
                // Items written before character spacing have none.
                char_spacing: d.get(b"CharSpacing").and_then(Object::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0),
                font_resource,
            };
            // An ink whose look isn't the stored colour (a file edited by hand) is none.
            t.drop_stale_ink();
            // One that stands is the ink as painted, finer digits dropped, and its look.
            if let Some(i) = t.ink {
                t.set_ink(Some(i));
            }
            Some(Content::Text(t))
        }
        b"Image" => {
            let crop = nums(doc, d.get(b"Crop"));
            Some(Content::Image(AddedImage {
                rect,
                image: d.get(b"Image")?.as_ref()?,
                rotation: (d.int(b"Rotate").unwrap_or(0).rem_euclid(360) / 90) as u8,
                flip_h: matches!(d.get(b"FlipH"), Some(Object::Bool(true))),
                flip_v: matches!(d.get(b"FlipV"), Some(Object::Bool(true))),
                crop: crop.try_into().unwrap_or([0.0; 4]),
            }))
        }
        _ => None,
    }
}

fn with_resolved<T>(doc: &Document, object: &Object, f: impl FnOnce(&Object) -> T) -> T {
    match object {
        Object::Ref(reference) => {
            let resolved = doc.get(*reference);
            f(&resolved)
        }
        direct => f(direct),
    }
}

fn for_each_content_entry(doc: &Document, page: &pdfcraft_model::Page, mut visit: impl FnMut(&Object)) {
    let Some(contents) = page.dict.get(b"Contents") else { return };
    with_resolved(doc, contents, |resolved| match resolved {
        Object::Array(entries) => {
            for entry in entries {
                visit(entry);
            }
        }
        _ => visit(contents),
    });
}

/// Finds page marks and editable added content in one pass over the page content entries.
pub fn scan_markers(doc: &Document) -> MarkerScan {
    let mut scan = MarkerScan::default();
    for (pi, page) in page_list(doc).iter().enumerate() {
        for_each_content_entry(doc, page, |entry| {
            with_resolved(doc, entry, |resolved| {
                let Some(dict) = resolved.as_dict() else { return };
                let tag = dict.name(b"PCMark");
                let kind = if tag == Some(&b"HeaderFooter"[..]) {
                    Some(MarkKind::HeaderFooter)
                } else if tag == Some(&b"Watermark"[..]) {
                    Some(MarkKind::Watermark)
                } else if tag == Some(&b"Background"[..]) {
                    Some(MarkKind::Background)
                } else if tag == Some(&b"PrinterMarks"[..]) {
                    Some(MarkKind::PrinterMarks)
                } else {
                    None
                };
                if let Some(kind) = kind
                    && !scan.marks.contains(&kind)
                {
                    scan.marks.push(kind);
                }

                let Some(obj) = Object::as_ref(entry) else { return };
                if tag != Some(TAG.as_bytes()) {
                    return;
                }
                let Some(params_object) = dict.get(b"PCAdded") else { return };
                with_resolved(doc, params_object, |resolved_params| {
                    let Some(params) = resolved_params.as_dict() else { return };
                    if let Some(content) = parse(doc, params) {
                        // Display points depend on the page's /UserUnit. An item records the one it was
                        // written for; none means 1, as for items written before display space followed
                        // /UserUnit.
                        let written = written_user_unit(doc, params);
                        let now = page.user_unit(doc);
                        let view = page.view_matrix(doc);
                        // Read the record in the frame it was drawn for, then show it in today's
                        // display space: a changed /UserUnit changes both the frame and the point
                        // size, so convert the raw box through its recorded basis and scale the
                        // text once.
                        let basis = basis(doc, obj, params, view, now);
                        let raw = content.rect();
                        let shown = match Matrix(basis).then_into(&view, now) {
                            Some(to_now) => to_now.bbox(raw),
                            None => raw.map(|v| v * now / written),
                        };
                        let mut content = content.scaled(now / written);
                        content = content.with_rect(shown);
                        scan.added.push(Added { page: pi, obj, content });
                    }
                });
            });
        });
    }
    scan
}

/// The view an existing item's record is in: the one a later move kept (`/MoveOrigin`), else the
/// one `write` recorded (`/DrawBasis`). `None` when neither is six finite numbers.
///
/// A placed item's `/MoveOrigin` is the stream's leading `cm` before the move, not the view the
/// record is in: a regenerated translation cancels the wrapper in the stream, so that origin is
/// offset by the wrapper's inverse while the record stays in `/DrawBasis`'s view. For a placed
/// item `/DrawBasis` is therefore read first; `/MoveOrigin` still serves older records that have
/// no `/DrawBasis`.
pub(crate) fn recorded_basis(doc: &Document, params: &Dict) -> Option<[f64; 6]> {
    let finite = |m: [f64; 6]| m.iter().all(|v| v.is_finite() && v.abs() <= 1e12).then_some(m);
    let keys: [&[u8]; 2] = if params.contains(b"PCPlacement") { [b"DrawBasis", b"MoveOrigin"] } else { [b"MoveOrigin", b"DrawBasis"] };
    for key in keys {
        if let Some(o) = params.get(key) {
            return doc.resolve(o).as_array().and_then(|a| Matrix::from_operands(a)).and_then(|m| finite(m.0));
        }
    }
    None
}

/// The matrix a stream starts with (`q … cm`, as `draw` writes it): the view that stream's own
/// coordinates were drawn in. `None` when the bytes do not open with six finite numbers.
pub(crate) fn stream_basis(data: &[u8]) -> Option<[f64; 6]> {
    let finite = |m: [f64; 6]| m.iter().all(|v| v.is_finite() && v.abs() <= 1e12).then_some(m);
    let mut words = data.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty());
    if words.next()? != b"q" {
        return None;
    }
    let mut m = [0.0; 6];
    for v in &mut m {
        *v = std::str::from_utf8(words.next()?).ok()?.parse().ok()?;
    }
    (words.next()? == b"cm").then_some(m).and_then(finite)
}

/// Whether two view matrices show the same frame, within a thousandth of a displayed unit.
fn same_view(a: [f64; 6], b: [f64; 6], unit: f64) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() * unit <= 1e-3)
}

/// `m` with its linear part scaled by `factor`, keeping its translation.
fn in_unit(m: [f64; 6], factor: f64) -> [f64; 6] {
    [m[0] * factor, m[1] * factor, m[2] * factor, m[3] * factor, m[4], m[5]]
}

/// The matrix from the coordinates an item's `/Rect` is recorded in to user space.
///
/// `/DrawBasis` and `/MoveOrigin` are the views the record was written in, and the matrix is
/// authoritative even when the page's `/UserUnit`, `/Rotate` or crop has changed since. An item
/// written before those keys existed keeps its view in its stream's leading `cm`; that view was
/// written with the page's unit at the time. When the recorded unit is no longer the page's, a
/// missing view falls back to the page's current view converted back to the recorded unit, so
/// stored points are scaled to user space once.
pub(crate) fn record_basis(doc: &Document, params: &Dict, stream: Option<[f64; 6]>, view: [f64; 6], unit: f64) -> [f64; 6] {
    if let Some(m) = recorded_basis(doc, params) {
        return m;
    }
    let factor = unit / written_user_unit(doc, params);
    let finite = |m: [f64; 6]| m.iter().all(|v| v.is_finite() && v.abs() <= 1e12).then_some(m);
    if let Some(m) = stream.and_then(finite) {
        // A stream written with the record's own unit is already that frame's view. Only a
        // leading `cm` equal to today's view is in today's unit and has to be rebased, so a unit
        // change scales the record once and an older saved stream keeps its own frame.
        return if factor != 1.0 && same_view(m, view, unit) { in_unit(m, factor) } else { m };
    }
    in_unit(view, factor)
}

/// Reads the stream's leading `cm` and chooses the matrix its record is in.
pub(crate) fn basis(doc: &Document, obj: ObjRef, params: &Dict, view: [f64; 6], unit: f64) -> [f64; 6] {
    // A saved basis is authoritative, so its stream need not be inflated at all: listing marks
    // and items on a document whose records carry their view reads no stream bytes.
    if let Some(m) = recorded_basis(doc, params) {
        return m;
    }
    let Object::Stream(s) = &*doc.get(obj) else { return record_basis(doc, params, None, view, unit) };
    let limit = pdfcraft_cos::MAX_PAGE_DECODED.max(s.raw.len().saturating_mul(16));
    #[cfg(test)]
    BASIS_STREAMS_DECODED.with(|n| n.set(n.get() + 1));
    let stream = s.decoded_within(limit).ok().as_deref().and_then(stream_basis);
    record_basis(doc, params, stream, view, unit)
}

#[cfg(test)]
thread_local! {
    /// Added-item streams decoded through [`basis`] to read their leading `cm`, so a test can
    /// prove that a saved `/DrawBasis` avoids decoding.
    pub(crate) static BASIS_STREAMS_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Matrix helpers for moving a box between two views (display space to user space).
trait Views {
    /// The matrix from this view's display space to `to`'s: through user space. `None` when the
    /// views are the same (nothing to move) or `to` has no inverse. `unit` is the page's
    /// /UserUnit, which both views share.
    fn then_into(&self, to: &[f64; 6], unit: f64) -> Option<Matrix>;
}

impl Views for Matrix {
    fn then_into(&self, to: &[f64; 6], unit: f64) -> Option<Matrix> {
        // The same view within a thousandth of a displayed unit. The difference is measured as
        // the page shows it: a view matrix holds /UserUnit's inverse, and a shift of its origin
        // in user space moves the item `unit` times as far on the page, so a crop moved by 0.0005
        // under a /UserUnit of 10000 is a 5-unit move, not the same view.
        if same_view(self.0, *to, unit) {
            return None;
        }
        Some(self.then(&Matrix(*to).invert()?))
    }
}

/// Validates that `c` has finite positions, sensible dimensions, and encodable text.
fn validate(c: &Content) -> Result<(), EditError> {
    let r = c.rect();
    if !r.iter().all(|v| v.is_finite()) {
        return Err(EditError::Invalid("invalid position".into()));
    }
    match c {
        Content::Text(t) => {
            if t.text.trim().is_empty() {
                return Err(EditError::Invalid("type some text first".into()));
            }
            if !(t.size.is_finite() && (1.0..=500.0).contains(&t.size)) {
                return Err(EditError::Invalid("the font size must be between 1 and 500 points".into()));
            }
            if !(t.char_spacing.is_finite() && (-CHAR_SPACING_LIMIT..=CHAR_SPACING_LIMIT).contains(&t.char_spacing)) {
                return Err(EditError::Invalid(format!(
                    "the character spacing must be between -{CHAR_SPACING_LIMIT} and {CHAR_SPACING_LIMIT} points"
                )));
            }
            if t.ink.is_some_and(|i| !i.valid()) {
                return Err(EditError::Invalid("a gray level and each CMYK value must be from 0 to 1".into()));
            }
            if (r[2] - r[0]).abs() < 1.0 {
                return Err(EditError::Invalid("the text box is too narrow".into()));
            }
            if t.font_resource.is_none() {
                if t.text.chars().any(is_thai) && pdfcraft_fonts::document_thai_font().is_none() {
                    return Err(thai_error(GlyphError::NoFont, &t.text));
                }
                // Without the Arabic face, `draw` decides for the Arabic letters themselves (#403): a new
                // item is refused with what's missing, and one that already holds Arabic stays movable.
                // Everything else in it is drawn in the standard font, so it still has to fit.
                let undrawable = if t.text.chars().any(shaped_arabic) && pdfcraft_fonts::document_arabic_font().is_none() {
                    t.text.split('\n').find_map(|line| {
                        line.chars()
                            .find(|c| !(shaped_arabic(*c) || is_thai(*c) && pdfcraft_fonts::thai_has(*c) || pdfcraft_fonts::win_ansi_encodable(*c)))
                    })
                } else {
                    first_undrawable(t)
                };
                if let Some(c) = undrawable {
                    return Err(crate::undrawable(c));
                }
            }
        }
        Content::Image(_) => {
            if (r[2] - r[0]).abs() < 1.0 || (r[3] - r[1]).abs() < 1.0 {
                return Err(EditError::Invalid("the image is too small".into()));
            }
        }
    }
    Ok(())
}

/// The /UserUnit an item records it was written for: the `/UserUnit` it stores, or 1 for items
/// written before display space followed `/UserUnit`. It is read as a page's own unit is: a number
/// from 1 up, at most [`pdfcraft_model::MAX_USER_UNIT`]; none (or anything else) is 1. An indirect
/// number is resolved like a direct one, so a reference to 2 and a direct 2 describe the same
/// frame. The list, a basis fallback and a restyle all read it here, so they agree on whether the
/// page's unit changed since the item was written.
pub(crate) fn written_user_unit(doc: &Document, params: &Dict) -> f64 {
    params
        .get(b"UserUnit")
        .and_then(|u| doc.resolve(u).as_f64())
        .filter(|u| u.is_finite() && *u >= 1.0)
        .map_or(1.0, |u| u.min(pdfcraft_model::MAX_USER_UNIT))
}

/// The item's own source box in its recorded view's coordinates, before `/PCPlacement` is applied.
/// Written by a page transform before its first placement (and kept by `write` when the content
/// stays in place). Without it, regenerating an image under a placement that is not axis-aligned
/// can only take the inverse affine bounding box, which enlarges a 40×20 image to a square; older
/// items have none and keep the previous behaviour.
pub(crate) fn source_rect(doc: &Document, params: &Dict) -> Option<[f64; 4]> {
    let array = doc.resolve(params.get(b"SourceRect")?);
    let values: Vec<f64> = array.as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect::<Option<_>>()?;
    let r: [f64; 4] = values.try_into().ok()?;
    r.iter().all(|v| v.is_finite() && v.abs() <= crate::objects::MAX_COORDINATE).then_some(r)
}

/// Whether two boxes are the same up to rounding through a transform.
fn same_rect(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-6 * (1.0 + x.abs().max(y.abs())))
}

/// The page transform a stream's content has already been placed by, if any: the matrices of the
/// page wrappers around it, composed in the order they are applied.
fn placement(doc: &Document, obj: ObjRef) -> Option<[f64; 6]> {
    let stream = doc.get(obj);
    let params = stream.as_dict()?.get(b"PCAdded").map(|p| doc.resolve(p))?;
    let array = params.as_dict()?.get(b"PCPlacement").map(|p| doc.resolve(p))?;
    let values: Vec<f64> = array.as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect::<Option<_>>()?;
    let m = <[f64; 6]>::try_from(values).ok()?;
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// Whether `m` places points by a translation alone (its linear part is the identity).
fn translation_only(m: [f64; 6]) -> bool {
    m[0] == 1.0 && m[1] == 0.0 && m[2] == 0.0 && m[3] == 1.0
}

/// The axis-aligned box before `forward` whose mapped bounding box is `rect`: the inverse affine
/// of a quadrant turn or scale gives an axis-aligned box directly, and a shear needs its half
/// extents solved so the sheared drawing fills the recorded box rather than exceeding it. When
/// the extents have no positive solution (a record reshaped to an aspect the shear cannot make),
/// the inverse affine's bounding box is the closest axis-aligned preimage and keeps the affine
/// appearance; only the box can then be larger than the record.
///
/// A 45° uniform rotation-scale makes the absolute-extent system singular but consistent for a
/// square box: every axis-aligned source with `width + height = side` maps to that box. For a
/// caller resize `source` keeps the picture's old aspect ratio among those solutions instead of
/// taking the inverse bounding box, which would enlarge the requested box by √2.
fn preimage_rect(forward: [f64; 6], inverse: [f64; 6], rect: [f64; 4], source: Option<[f64; 4]>) -> [f64; 4] {
    let [x0, y0, x1, y1] = [rect[0].min(rect[2]), rect[1].min(rect[3]), rect[0].max(rect[2]), rect[1].max(rect[3])];
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (want_w, want_h) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    let [a, b, c, d, _, _] = forward.map(f64::abs);
    let det = a * d - b * c;
    if det.abs() > 1e-12 {
        let w = (want_w * d - want_h * c) / det;
        let h = (a * want_h - b * want_w) / det;
        if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
            let [ia, ib, ic, id, ie, if_] = inverse;
            let (px, py) = (ia * cx + ic * cy + ie, ib * cx + id * cy + if_);
            return [px - w, py - h, px + w, py + h];
        }
    }
    if let Some([sx0, sy0, sx1, sy1]) = source {
        let (sw, sh) = ((sx1 - sx0).abs(), (sy1 - sy0).abs());
        if det.abs() <= 1e-12 && sw > 0.0 && sh > 0.0 {
            // Preserve the source aspect only when the target is in the image of the absolute
            // extent system; an inconsistent target still needs the inverse bounding box.
            let r = sw / sh;
            let denom = a * r + c;
            if denom > 0.0 {
                let h = want_w / denom;
                let w = r * h;
                if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 && (b * w + d * h - want_h).abs() <= 1e-9 * (1.0 + want_h) {
                    let [ia, ib, ic, id, ie, if_] = inverse;
                    let (px, py) = (ia * cx + ic * cy + ie, ib * cx + id * cy + if_);
                    return [px - w, py - h, px + w, py + h];
                }
            }
        }
    }
    Matrix(inverse).bbox([x0, y0, x1, y1])
}

/// Write an item's stream (new, or replacing `obj`) and make its resources available to the page.
///
/// A stream that replaces one the page transform wrapped stays inside that wrapper, so the
/// wrapper's matrix would place the fresh content a second time. The item's `/PCPlacement` says
/// how much the wrapper has already applied; the record stays on the item, so a second edit and
/// later page transforms keep working from the same rule.
///
/// A translation is safe to cancel outright: the recorded box has moved by the same translation,
/// so drawing the fresh content at that box and cancelling the wrapper puts it where it was. A
/// rotation, shear or scale is not in the box: the record only holds the axis-aligned box around
/// the transformed drawing. Cancelling that placement too would draw the fresh content upright
/// (and at its unscaled text size). Instead the wrapper stays in force and the edit is drawn
/// through its affine basis in the item's display view, `B P B⁻¹` for the recorded view `B` and
/// placement `P`: the fresh content's box is taken back through that basis before drawing, while
/// its size and orientation stay the values the edit gave. Applying the wrapper then puts the
/// drawing back in the recorded box with the affine part the page had already applied to it. An
/// affine placement with no inverse cannot be carried this way and is refused before anything is
/// written.
fn write(doc: &mut Document, page: usize, c: &Content, obj: Option<ObjRef>) -> Result<ObjRef, EditError> {
    let all = page_list(doc);
    check(&[page], all.len())?;
    let p = &all[page];
    let already = obj.and_then(|r| placement(doc, r));
    let user_unit = p.user_unit(doc);
    let now = p.view_matrix(doc);
    // An item drawn for a view the page has since left (rotated, cropped or measured in another
    // `/UserUnit` after it was added) is drawn again for that view, its box (given as the page
    // shows it now) taken back to it, so a restyle doesn't move it (#7248). The
    // recorded basis maps its stored coordinates to user space; when the page moved to another
    // view the box is converted back into it, and text points are brought to that frame's unit.
    let old_params =
        obj.and_then(|r| doc.get(r).as_dict().and_then(|d| d.get(b"PCAdded")).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()));
    let written = old_params.as_ref().map(|p| written_user_unit(doc, p)).unwrap_or(user_unit);
    let kept = match (obj, &old_params) {
        (Some(r), Some(params)) => Some(basis(doc, r, params, now, user_unit)),
        _ => None,
    };
    let frame = kept.unwrap_or(now);
    let back = kept.and_then(|b| Matrix(now).then_into(&b, user_unit));
    let ratio = written / user_unit;
    let (view, moved);
    let c = match back {
        Some(back) => {
            view = frame;
            moved = c.clone().scaled(ratio).with_rect(back.bbox(c.rect()));
            &moved
        }
        _ => {
            view = frame;
            c
        }
    };
    // A stream the page wrapper already placed is drawn through that wrapper again when it is
    // regenerated. For a translation the stream's leading `cm` cancels it: one placement, not two.
    // Otherwise the wrapper is kept and the edit is converted through the affine basis it gives in
    // the recorded view (see the function comment); the inverse basis takes the fresh content
    // back to where that basis expects it. The basis recorded below stays the item's display view,
    // not the cancelled one, so a later edit keeps converting through the same affine basis.
    let basis_view = view;
    let affine = match already {
        Some(placement) if !translation_only(placement) => {
            let inverse_basis =
                crate::transform::inverted(basis_view).ok_or_else(|| EditError::Invalid("the item's drawing view cannot be inverted".into()))?;
            let forward = crate::transform::followed(crate::transform::followed(basis_view, placement), inverse_basis);
            let inverse = crate::transform::inverted(forward)
                .ok_or_else(|| EditError::Invalid("the item's affine placement cannot be inverted, so the edit cannot be drawn through it".into()))?;
            Some((forward, inverse))
        }
        _ => None,
    };
    // The placement's action in the recorded basis frame, for every placement (identity
    // included). The stored box is always derived from the item's own source box through this.
    let frame_forward = match already {
        Some(placement) => crate::transform::inverted(basis_view)
            .map(|inverse_basis| crate::transform::followed(crate::transform::followed(basis_view, placement), inverse_basis)),
        None => Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
    };
    let view = match already {
        Some(placement) if affine.is_none() => match crate::transform::inverted(placement) {
            Some(inverse) => crate::transform::followed(basis_view, inverse),
            None => basis_view,
        },
        _ => basis_view,
    };
    // The content the fresh stream draws: for an affine placement, the edit's box taken back
    // through the placement's basis so applying the basis again lands it in the recorded box.
    // Text size and orientation are the edit's, so the retained basis scales or turns them too.
    let source_old = old_params.as_ref().and_then(|p| crate::added::source_rect(doc, p));
    let preimage;
    let drawn_content = match affine {
        Some((forward, inverse)) => {
            // A replacement that leaves the recorded box alone must draw from the item's own
            // source box. Solving for a new box can have no solution under a 45° placement: the
            // inverse bounding box would turn a 40×20 image into a 60×60 source. Only an edit
            // that really changed the box asks for new source dimensions.
            let rect = match source_old {
                Some(source) if same_rect(Matrix(forward).bbox(source), c.rect()) => source,
                _ => preimage_rect(forward, inverse, c.rect(), source_old),
            };
            preimage = c.with_rect(rect);
            &preimage
        }
        None => c,
    };
    // Validate the box in the frame the stream is actually drawn in. A page transform can scale
    // an item's displayed box below the editable minimum while its pre-placement source box is
    // still valid; rejecting the displayed box would make the item uneditable until undo. The
    // source box is what `draw` lays out and what a later page transform maps back, so its
    // dimensions are the ones that must satisfy the content's minimum and other checks.
    validate(drawn_content)?;
    // The page gets its own copy of its resources with the item's fonts and images added, and
    // without the Arabic fonts of the version it replaces.
    let mut pres = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    if let Some(r) = obj {
        drop_fonts(doc, &mut pres, &own_fonts(doc, r));
    }
    let taken = pres.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    // Draw on a staged copy: whether the new source box fits the bound the reader enforces is
    // only known once layout has given the drawing's actual box, and a refused regeneration must
    // leave the document untouched, including the fonts `draw` adds.
    let mut staged = doc.clone();
    let drawn = draw(&mut staged, drawn_content, view, &taken, obj.is_some())?;
    if obj.is_none() {
        crate::check_on_top(&staged, p)?;
    }
    let mut sd = Dict::new();
    sd.set(b"PCMark".to_vec(), Object::name(TAG));
    let mut added = params(c);
    let arr = |v: &[f64]| Object::Array(v.iter().map(|x| Object::Real(*x)).collect());
    let actual_rect = drawn
        .custom_rect
        .or_else(|| {
            let drawn_params = params(drawn_content);
            let values: Vec<f64> = drawn_params.get(b"Rect")?.as_array()?.iter().map(Object::as_f64).collect::<Option<_>>()?;
            values.try_into().ok()
        })
        .unwrap_or_else(|| drawn_content.rect());
    // The box the drawing actually used in its source frame. An affine placement keeps the
    // wrapper in force, so the stream itself is drawn in the basis frame; a translation (or no
    // placement) draws in a view shifted by the wrapper, so undo the placement to get the source
    // box. The stored box is then always mapped from the source through the whole placement,
    // including an identity or translation-only one, so undoing an affine edit shrinks it back.
    let source_new = match (affine, frame_forward) {
        (Some(_), _) => actual_rect,
        (None, Some(forward)) => match crate::transform::inverted(forward) {
            Some(inverse) => Matrix(inverse).bbox(actual_rect),
            None => actual_rect,
        },
        (None, None) => actual_rect,
    };
    let rect = affine.map(|(forward, _)| forward).or(frame_forward).map_or(actual_rect, |forward| Matrix(forward).bbox(source_new));
    // A recorded source outside the same coordinate bound [`source_rect`] reads back would make
    // the next rewrite discard it and fall back to the inverse bounding box, which enlarges a
    // turned or sheared picture. As with a move that cannot keep its source box in step, refuse
    // the whole regeneration before anything is written rather than store a record the reader
    // will not keep.
    if !source_new.iter().all(|v| v.is_finite() && v.abs() <= crate::objects::MAX_COORDINATE) {
        return Err(EditError::Invalid(
            "the item's source box cannot be recorded within the supported coordinate range, so the edit would not keep its picture's size".into(),
        ));
    }
    // The mixed-object inventory refuses a page whose added record, or the box that record is
    // listed at in user space, falls outside the coordinate range it can represent. The source
    // box can stay inside its bound while the regenerated `/Rect` does not (a page scaled up by
    // two maps a source edge of 600,000,000 to 1,200,000,000), so check both before the staged
    // drawing, its resources and its record are committed.
    if !crate::objects::valid_rect(rect) || !crate::objects::valid_rect(Matrix(basis_view).bbox(rect)) {
        return Err(EditError::Invalid("the regenerated item's box lies outside the coordinate range the object list supports".into()));
    }
    *doc = staged;
    for (k, v) in drawn.resources.iter() {
        let mut sub = pres.get(k).map(|s| doc.resolve(s)).and_then(|s| s.as_dict().cloned()).unwrap_or_default();
        for (n2, o) in v.as_dict().into_iter().flat_map(|d| d.iter()) {
            sub.set(n2.clone(), o.clone());
        }
        pres.set(k.clone(), Object::Dict(sub));
    }
    doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(pres)))?;
    added.set(b"Rect".to_vec(), arr(&rect));
    added.set(b"SourceRect".to_vec(), arr(&source_new));
    // The frame recorded in `/DrawBasis` is the one the stored coordinates and text points are in.
    let frame_unit = if obj.is_some() { written } else { user_unit };
    if frame_unit != 1.0 {
        added.set(b"UserUnit".to_vec(), Object::Real(frame_unit));
    }
    // The view it is drawn for, so a later list reads it here instead of inflating the stream.
    added.set(b"DrawBasis".to_vec(), Object::Array(basis_view.map(Object::Real).to_vec()));
    // The wrapper is still there, so a later edit has to place through it again.
    if let Some(placement) = already {
        added.set(b"PCPlacement".to_vec(), Object::Array(placement.iter().map(|v| Object::Real(*v)).collect()));
    }
    sd.set(b"PCAdded".to_vec(), Object::Dict(added));
    let stream = Stream::flate(sd, &drawn.stream);
    match obj {
        Some(r) => {
            doc.set(r, Object::Stream(stream));
            Ok(r)
        }
        None => {
            // place_tagged appends a new stream; recover its reference.
            let p = page_list(doc).swap_remove(page);
            place_tagged(doc, &p, TAG, drawn.stream.clone(), false)?;
            let p = page_list(doc).swap_remove(page);
            let r = contents(doc, &p)?.last().and_then(Object::as_ref).ok_or_else(|| EditError::Invalid("could not add the content".into()))?;
            doc.set(r, Object::Stream(stream));
            Ok(r)
        }
    }
}

/// Every added item, page by page, in drawing order.
pub fn list_added(doc: &Document) -> Vec<Added> {
    scan_markers(doc).added
}

/// Add an item to a page (0-based). Returns its index among the page's added items.
pub fn add_content(doc: &mut Document, page: usize, c: &Content) -> Result<usize, EditError> {
    write(doc, page, c, None)?;
    Ok(list_added(doc).iter().filter(|a| a.page == page).count() - 1)
}

fn find(doc: &Document, page: usize, index: usize) -> Result<Added, EditError> {
    list_added(doc)
        .into_iter()
        .filter(|a| a.page == page)
        .nth(index)
        .ok_or_else(|| EditError::Invalid(format!("page {} has no added item {}", page + 1, index + 1)))
}

/// Replace item `index` of `page` (moved, resized, retyped or reformatted).
pub fn update_content(doc: &mut Document, page: usize, index: usize, c: &Content) -> Result<(), EditError> {
    let a = find(doc, page, index)?;
    if std::mem::discriminant(&a.content) != std::mem::discriminant(c) {
        return Err(EditError::Invalid("an item can't change between text and image".into()));
    }
    write(doc, page, c, Some(a.obj))?;
    Ok(())
}

/// Remove item `index` of `page`.
pub fn delete_content(doc: &mut Document, page: usize, index: usize) -> Result<(), EditError> {
    let a = find(doc, page, index)?;
    let p = page_list(doc).swap_remove(page);
    let list: Vec<Object> = contents(doc, &p)?.into_iter().filter(|o| o.as_ref() != Some(a.obj)).collect();
    let fonts = own_fonts(doc, a.obj);
    // Only the page's own resources carry an item's fonts (`write` gives the page a copy).
    let res = match p.dict.get(b"Resources") {
        Some(Object::Dict(d)) if !fonts.is_empty() => Some(d.clone()),
        _ => None,
    };
    let res = res.map(|mut r| {
        drop_fonts(doc, &mut r, &fonts);
        r
    });
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Array(list));
        if let Some(r) = res {
            d.set(b"Resources".to_vec(), Object::Dict(r));
        }
    })?;
    Ok(())
}

/// Leave only item `index` on `page`: its contents become the item's own stream and its
/// annotations go, so a render of the page (on a transparent backdrop) is the item's pixels
/// alone. For previews on a copy of the document; the page's resources stay as they are.
pub fn isolate_content(doc: &mut Document, page: usize, index: usize) -> Result<(), EditError> {
    let a = find(doc, page, index)?;
    let p = page_list(doc).swap_remove(page);
    // An item's stream starts from the page's initial graphics state: `place_tagged` closes
    // everything drawn before it, so it draws the same on its own.
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Array(vec![Object::Ref(a.obj)]));
        d.remove(b"Annots");
    })?;
    Ok(())
}

/// The Type 3 fonts an Arabic item's stream shows text with. Each item has its own (`draw_shaped`
/// names them so), so they go when the item is replaced or deleted.
fn own_fonts(doc: &Document, obj: ObjRef) -> Vec<Vec<u8>> {
    let Object::Stream(s) = &*doc.get(obj) else { return Vec::new() };
    // The stream is one this writer put there, so its decode is bounded by the stream itself: the
    // page limit alone would refuse an item larger than a page's content, and its fonts would stay
    // on the page's /Font, which `write` and `delete_content` are supposed to take them off.
    let limit = pdfcraft_cos::MAX_PAGE_DECODED.max(s.raw.len().saturating_mul(16));
    let Ok(data) = s.decoded_within(limit) else { return Vec::new() };
    // Each name once: a stream that repeats a name is not copied out once per use.
    let names: std::collections::BTreeSet<&[u8]> =
        data.split(u8::is_ascii_whitespace).filter_map(|w| w.strip_prefix(b"/")).filter(|w| w.starts_with(b"PCAr")).collect();
    names.into_iter().map(<[u8]>::to_vec).collect()
}

fn drop_fonts(doc: &Document, res: &mut Dict, names: &[Vec<u8>]) {
    if names.is_empty() {
        return;
    }
    let Some(mut fonts) = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()) else { return };
    for name in names {
        fonts.remove(name);
    }
    res.set(b"Font".to_vec(), Object::Dict(fonts));
}
