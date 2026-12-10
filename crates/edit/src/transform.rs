//! Placing what a page draws with a matrix, without re-encoding it.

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
    // The annotations first: the matrix has been checked above, so this cannot refuse the edit
    // after `/Contents` changed, and a page wrapped while its comments stay put would show them in
    // the old place.
    pdfcraft_annot::transform_annotations(doc, page, m).map_err(|e| {
        EditError::Invalid(format!("the annotations of page {} could not be placed with it: {e}", page.saturating_add(1)))
    })?;
    // The wrapper gets two streams of its own. An added-content item's stream can be the page's
    // first or last (`added::store::write`), and deleting that item deletes its whole stream
    // (`added::store::delete_content`), which would take the matrix with it and leave the rest of
    // the page where it was. Existing streams, their dictionaries and their `/PCAdded` entries are
    // left as they are.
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
    let mut contents: Vec<Object> = Vec::with_capacity(existing.len() + 2);
    contents.push(Object::Ref(opener));
    contents.extend(existing.iter().copied().map(Object::Ref));
    contents.push(Object::Ref(closer));
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(contents)))?;
    transform_patterns(doc, &p, m)?;
    transform_added_items(doc, &existing, p.view_matrix(doc), m)?;
    Ok(true)
}

/// `first` composed with `then` (`first × then`, the PDF row-vector convention): a point is
/// placed by `first` and then by `then`.
fn followed(first: [f64; 6], then: [f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = first;
    let [a2, b2, c2, d2, e2, f2] = then;
    [a * a2 + b * c2, a * b2 + b * d2, c * a2 + d * c2, c * b2 + d * d2, e * a2 + f * c2 + e2, e * b2 + f * d2 + f2]
}

/// The inverse of `m`, or `None` when it has none.
fn inverted(m: [f64; 6]) -> Option<[f64; 6]> {
    let [a, b, c, d, e, f] = m;
    let det = a * d - b * c;
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let (ia, ib, ic, id) = (d / det, -b / det, -c / det, a / det);
    let inverse = [ia, ib, ic, id, -(e * ia + f * ic), -(e * ib + f * id)];
    inverse.iter().all(|v| v.is_finite()).then_some(inverse)
}

/// Whether `m` maps axis-aligned rectangles to axis-aligned rectangles (a translation, a scale, or
/// a quarter turn): the editable items' recorded boxes can follow such a matrix exactly.
fn keeps_rectangles(m: [f64; 6]) -> bool {
    let [a, b, c, d, ..] = m;
    let scale = a.abs().max(b.abs()).max(c.abs()).max(d.abs());
    let eps = 1e-9 * scale.max(1e-30);
    (b.abs() <= eps && c.abs() <= eps) || (a.abs() <= eps && d.abs() <= eps)
}

/// The numbers of `o`, resolving the array and each entry: a pattern's `/Matrix` and the item
/// boxes may hold references, as a reader reads them.
fn numbers_of(doc: &Document, o: &Object) -> Option<Vec<f64>> {
    let a = doc.resolve(o);
    a.as_array()?.iter().map(|v| doc.resolve(v).as_f64()).collect()
}

/// `o`'s four corners through `m`, as the axis-aligned box around them.
fn mapped_box(doc: &Document, o: &Object, m: [f64; 6]) -> Option<Object> {
    let [x0, y0, x1, y1] = <[f64; 4]>::try_from(numbers_of(doc, o)?).ok()?;
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| {
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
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
/// keeps pointing at the drawing after the page moved. An item's `/PCAdded` holds its box in
/// display space (`added::AddedText::rect`), while `m` is a `cm` in user space, so `m` is read
/// through the page's view matrix; `/Crop` is a fraction of the image and not a box on the page,
/// and there are no point arrays in `/PCAdded`.
///
/// An item whose recorded box cannot follow the matrix (a turn that is not a quarter turn, a
/// shear: the box is then a parallelogram, and the item stores a rectangle) is promoted to
/// ordinary page content instead: stale metadata is worse than none, since `Document::added()`
/// would report a rectangle the drawing no longer occupies.
fn transform_added_items(doc: &mut Document, streams: &[ObjRef], view: [f64; 6], m: [f64; 6]) -> Result<(), EditError> {
    let Some(inverse) = inverted(view) else { return Ok(()) };
    let item = followed(followed(view, m), inverse);
    let keeps = keeps_rectangles(item);
    for &stream in streams {
        let obj = doc.get(stream);
        let Some(dict) = obj.as_dict() else { continue };
        if dict.name(b"PCMark") != Some(&b"Added"[..]) {
            continue;
        }
        let Some(params) = dict.get(b"PCAdded").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()) else { continue };
        if !keeps {
            // `added::store` offers nothing to drop the marker, so the keys come off here. Both
            // go: `/PCAdded` is what names the item, and `/PCMark /Added` alone would still claim
            // the stream is one.
            doc.update_dict(stream, |d| {
                d.remove(b"PCAdded");
                d.remove(b"PCMark");
            })?;
            continue;
        }
        let Some(rect) = params.get(b"Rect").and_then(|o| mapped_box(doc, o, item)) else { continue };
        let mut params = params;
        params.set(b"Rect".to_vec(), rect);
        doc.update_dict(stream, |d| d.set(b"PCAdded".to_vec(), Object::Dict(params)))?;
    }
    Ok(())
}
