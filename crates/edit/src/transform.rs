//! Placing what a page draws with a matrix, without re-encoding it.

use std::collections::BTreeMap;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::EditError;
use crate::marks::matrix_number;
use crate::page_streams::PageStreams;
use crate::text::page_dict;

/// The largest magnitude a transform's component may have. `pdfcraft_annot` refuses a component
/// of 1e7 or more (`finite` in its `create` module), so a matrix it would refuse is refused here
/// before anything is written: otherwise the page's content is wrapped and its comments are not
/// moved, half the edit applied.
const MAX_COMPONENT: f64 = 1e7;

/// Wrap the page's content streams in `m`: what the page draws is placed by the matrix, with the
/// page's size, boxes and everything else in the file left as it is. Returns whether the page had
/// content to wrap.
pub fn transform_page_content(doc: &mut Document, page: usize, m: [f64; 6]) -> Result<bool, EditError> {
    let [a, b, c, d, e, f] = m;
    if !m.iter().all(|x| x.is_finite()) || [a, b, c, d].iter().all(|x| *x == 0.0) {
        return Err(EditError::Invalid("the page transform must be finite, and must not scale both axes to zero".into()));
    }
    if m.iter().any(|x| x.abs() >= MAX_COMPONENT) {
        return Err(EditError::Invalid("the page transform must keep every component under 1e7".into()));
    }
    let p = page_dict(doc, page)?;
    let Some(streams) = PageStreams::read(doc, &p.dict) else {
        return Err(EditError::Invalid(format!("the content of page {} could not be read", page.saturating_add(1))));
    };
    if streams.data.is_empty() {
        return Ok(false);
    }
    // A singular matrix merely flattens plain content and comments, which is what the caller
    // asked the page to draw through, so it is still accepted on a page without added items. An
    // added item is different: the matrix would give its recorded box zero area, and the
    // `/PCPlacement` written for it could not be inverted when the item's stream is regenerated.
    // Refuse it for the whole page before anything is written.
    let has_added_items =
        streams.refs().into_iter().any(|stream| doc.get(stream).as_dict().is_some_and(|d| d.name(b"PCMark") == Some(&b"Added"[..])));
    if has_added_items && inverted(m).is_none() {
        return Err(EditError::Invalid(
            "the page has added items, which need an invertible placement; this matrix has a singular linear part".into(),
        ));
    }
    // The annotations first: the matrix has been checked above, so this cannot refuse the edit
    // after `/Contents` changed, and a page wrapped while its comments stay put would show them in
    // the old place.
    pdfcraft_annot::transform_annotations(doc, page, m)
        .map_err(|e| EditError::Invalid(format!("the annotations of page {} could not be placed with it: {e}", page.saturating_add(1))))?;
    // The wrapper gets two streams of its own. An added-content item's stream can be the page's
    // first or last (`added::store::write`), and deleting that item deletes its whole stream
    // (`added::store::delete_content`), which would take the matrix with it and leave the rest of
    // the page where it was.
    let open = format!(
        "q\n{} {} {} {} {} {} cm\n",
        matrix_number(a),
        matrix_number(b),
        matrix_number(c),
        matrix_number(d),
        matrix_number(e),
        matrix_number(f)
    );
    let opener = doc.add(Object::Stream(Stream::flate(Dict::new(), open.as_bytes())));
    // A newline first: the stream before it need not end with one, and `Q` may not run into its
    // last token.
    let closer = doc.add(Object::Stream(Stream::flate(Dict::new(), b"\nQ\n")));
    let existing = streams.refs();
    // A marked stream may be shared with another page (import keeps the reference shared), so
    // writing `/PCAdded` or `/PCPlacement` on it would move that page's item too. Each one the
    // page lists becomes a page-local copy first: the same dictionary and bytes, reached only
    // from this page's `/Contents`.
    let mut local: BTreeMap<ObjRef, ObjRef> = BTreeMap::new();
    for &stream in &existing {
        if local.contains_key(&stream) || !is_added(doc, stream) {
            continue;
        }
        let Some((dict, data)) = streams.entry(stream) else { continue };
        let mut dict = dict.clone();
        for k in [&b"Length"[..], b"Filter", b"DecodeParms", b"DL"] {
            dict.remove(k);
        }
        local.insert(stream, doc.add(Object::Stream(Stream::flate(dict, data))));
    }
    let mut contents: Vec<Object> = Vec::with_capacity(existing.len() + 2);
    contents.push(Object::Ref(opener));
    contents.extend(existing.iter().map(|stream| Object::Ref(local.get(stream).copied().unwrap_or(*stream))));
    contents.push(Object::Ref(closer));
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(contents)))?;
    transform_patterns(doc, &p, m)?;
    let copies: Vec<ObjRef> = local.values().copied().collect();
    let view = p.view_matrix(doc);
    let unit = p.user_unit(doc);
    transform_added_items(doc, &copies, view, m, unit)?;
    Ok(true)
}

/// `first` composed with `then` (`first × then`, the PDF row-vector convention): a point is
/// placed by `first` and then by `then`.
pub(crate) fn followed(first: [f64; 6], then: [f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = first;
    let [a2, b2, c2, d2, e2, f2] = then;
    [a * a2 + b * c2, a * b2 + b * d2, c * a2 + d * c2, c * b2 + d * d2, e * a2 + f * c2 + e2, e * b2 + f * d2 + f2]
}

/// The inverse of `m`, or `None` when it has none.
pub(crate) fn inverted(m: [f64; 6]) -> Option<[f64; 6]> {
    let [a, b, c, d, e, f] = m;
    let det = a * d - b * c;
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let (ia, ib, ic, id) = (d / det, -b / det, -c / det, a / det);
    let inverse = [ia, ib, ic, id, -(e * ia + f * ic), -(e * ib + f * id)];
    inverse.iter().all(|v| v.is_finite()).then_some(inverse)
}

/// The numbers of `o`, resolving the array and each entry: a pattern's `/Matrix` and the item
/// boxes may hold references, as a reader reads them.
fn numbers_of(doc: &Document, o: &Object) -> Option<Vec<f64>> {
    let a = doc.resolve(o);
    a.as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect()
}

/// Whether `stream` is an added item's stream: the only kind whose metadata a transform changes.
fn is_added(doc: &Document, stream: ObjRef) -> bool {
    let obj = doc.get(stream);
    obj.as_dict().is_some_and(|d| d.name(b"PCMark") == Some(&b"Added"[..]) && d.get(b"PCAdded").is_some())
}

/// The matrix under `key` in `d`, or `None` when it is not six finite numbers.
fn stored_matrix(doc: &Document, d: &Dict, key: &[u8]) -> Option<[f64; 6]> {
    let m = <[f64; 6]>::try_from(numbers_of(doc, d.get(key)?)?).ok()?;
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// `o`'s four corners through `m`, as the axis-aligned box around them. The numbers are in the
/// unit the item was written in; `scale` converts them to display points (and back), so `m` is
/// read in display space.
fn mapped_box(doc: &Document, o: &Object, m: [f64; 6], scale: f64) -> Option<Object> {
    let [x0, y0, x1, y1] = <[f64; 4]>::try_from(numbers_of(doc, o)?).ok()?;
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| {
        let (x, y) = (x * scale, y * scale);
        ((m[0] * x + m[2] * y + m[4]) / scale, (m[1] * x + m[3] * y + m[5]) / scale)
    });
    let xs = corners.map(|p| p.0);
    let ys = corners.map(|p| p.1);
    let r = [
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ];
    r.iter().all(|v| v.is_finite()).then(|| Object::Array(r.iter().map(|v| Object::Real(*v)).collect()))
}

/// Rebase the page's pattern fills on `m`. A pattern's `/Matrix` maps pattern space to the page's
/// default coordinate space (ISO 32000-2 §8.7.2), which a `cm` inside the content stream does not
/// move, so a page filled with a pattern needs the pattern's matrix moved as well; patterns inside
/// form XObjects are tied to the form's space and are not touched.
///
/// Both the pattern objects and the resource dictionaries may be shared with other pages, so the
/// page gets its own `/Resources` holding new pattern objects: no other page changes.
fn transform_patterns(doc: &mut Document, page: &pdfcraft_model::Page, m: [f64; 6]) -> Result<(), EditError> {
    let Some(resources) = page.dict.get(b"Resources").map(|r| doc.resolve(r)) else { return Ok(()) };
    let Some(resources) = resources.as_dict().cloned() else { return Ok(()) };
    let Some(patterns) = resources.get(b"Pattern").map(|p| doc.resolve(p)) else { return Ok(()) };
    let Some(patterns) = patterns.as_dict().cloned() else { return Ok(()) };
    if patterns.is_empty() {
        return Ok(());
    }
    let mut moved = Dict::new();
    let mut changed = false;
    for (name, object) in patterns.iter() {
        let resolved = doc.resolve(object);
        let mut dict = match &*resolved {
            Object::Dict(d) => d.clone(),
            // A tiling pattern is a content stream: its dictionary is the pattern dictionary.
            Object::Stream(s) => s.dict.clone(),
            _ => {
                moved.set(name.clone(), object.clone());
                continue;
            }
        };
        let old = match dict.get(b"Matrix") {
            // A pattern without `/Matrix` starts from the identity.
            None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            Some(matrix) => match numbers_of(doc, matrix).and_then(|v| <[f64; 6]>::try_from(v).ok()) {
                Some(old) if old.iter().all(|v| v.is_finite()) => old,
                // A matrix that cannot be read is left as it is rather than guessed at.
                _ => {
                    moved.set(name.clone(), object.clone());
                    continue;
                }
            },
        };
        // The pattern's own matrix places pattern space in the page's default space, and `m` is
        // the `cm` that then places everything drawn afterwards, so the pattern space is placed
        // by its own matrix first and by the page's second.
        dict.set(b"Matrix".to_vec(), Object::Array(followed(old, m).iter().map(|v| Object::Real(*v)).collect()));
        let copy = match &*resolved {
            Object::Stream(s) => Object::Stream(Stream { dict, raw: s.raw.clone() }),
            _ => Object::Dict(dict),
        };
        moved.set(name.clone(), Object::Ref(doc.add(copy)));
        changed = true;
    }
    if !changed {
        return Ok(());
    }
    let mut resources = resources;
    resources.set(b"Pattern".to_vec(), Object::Dict(moved));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources)))?;
    Ok(())
}

/// Move what the page's editable items record of where they are, so that `Document::added()`
/// keeps pointing at the drawing after the page moved. An item's `/PCAdded` holds its box in the
/// display space of the view it was drawn for (`added::AddedText::rect`) — `/MoveOrigin` or
/// `/DrawBasis`, and the page's current view when it records neither — while `m` is a `cm` in
/// user space. That view is `B` below, so the user-space move reaches the record as `B m B⁻¹`;
/// reading it through the page's current view instead would move a box still recorded in an older
/// frame into the wrong place after a `/Rotate` change. `/Crop` is a fraction of the image and not
/// a box on the page, and there are no point arrays in `/PCAdded`.
///
/// The item's stream stays inside the page's `q … cm … Q` wrapper, so a stream regenerated later
/// (as `added::store::write` does when the text or image changes) would have the wrapper's matrix
/// applied to it a second time. `/PCPlacement` therefore records the matrix the wrapper already
/// applies to the stream's content: a matrix from an earlier transform comes first, because the
/// content is placed by the recorded matrix first and by this page's second.
/// `added::store::write` cancels a translation when it regenerates the stream, and otherwise
/// draws the fresh content through that affine basis, so the recorded box and the appearance the
/// page gave the item both survive.
///
/// Each stream is handled once, even when `/Contents` lists it twice, and its box is moved in the
/// unit it was recorded in: an item written while the page had a different `/UserUnit` stores its
/// coordinates in that unit, and the display-space move has to be converted to and from it.
fn transform_added_items(doc: &mut Document, streams: &[ObjRef], view: [f64; 6], m: [f64; 6], unit: f64) -> Result<(), EditError> {
    for &stream in streams {
        let obj = doc.get(stream);
        let Some(dict) = obj.as_dict() else { continue };
        if dict.name(b"PCMark") != Some(&b"Added"[..]) {
            continue;
        }
        let Some(params) = dict.get(b"PCAdded").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()) else { continue };
        let mut params = params;
        let scale = unit / crate::added::recorded_unit(doc, &params);
        // The record is in the display space of its own view. A record written while the page had
        // another `/UserUnit` is still in that older unit, as before, so only a record already in
        // this unit can be moved in its recorded view; the rest fall back to the current view.
        let basis = if scale == 1.0 { crate::added::recorded_basis(doc, &params).filter(|b| inverted(*b).is_some()).unwrap_or(view) } else { view };
        let Some(inverse) = inverted(basis) else { continue };
        let box_matrix = followed(followed(basis, m), inverse);
        if let Some(rect) = params.get(b"Rect").and_then(|o| mapped_box(doc, o, box_matrix, scale)) {
            params.set(b"Rect".to_vec(), rect);
        }
        // Record the view this record is now in, so a later list reads the same frame the box was
        // just moved in. An item that recorded one already keeps it.
        params.set(b"DrawBasis".to_vec(), Object::Array(basis.iter().map(|v| Object::Real(*v)).collect()));
        let placement = stored_matrix(doc, &params, b"PCPlacement").map_or(m, |already| followed(already, m));
        params.set(b"PCPlacement".to_vec(), Object::Array(placement.iter().map(|v| Object::Real(*v)).collect()));
        doc.update_dict(stream, |d| d.set(b"PCAdded".to_vec(), Object::Dict(params)))?;
    }
    Ok(())
}
