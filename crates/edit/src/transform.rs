//! Placing what a page draws with a matrix, without re-encoding it.

use std::collections::{BTreeMap, HashSet};

use pdfcraft_content::Matrix;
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
/// content to wrap. Either the page content, its annotations and its added items' records all
/// move together, or nothing is written and an error says what could not follow.
pub fn transform_page_content(doc: &mut Document, page: usize, m: [f64; 6]) -> Result<bool, EditError> {
    transform_page_content_with(doc, page, m, None)
}

/// [`transform_page_content`] using annotation ownership prepared once for a batch with
/// [`pdfcraft_annot::annotation_owners`]. The batch keeps the same prepared ownership across its
/// pages, so marking a set of pages does not walk the whole document's annotations once per page.
pub fn transform_page_content_prepared(
    doc: &mut Document,
    page: usize,
    m: [f64; 6],
    owners: &pdfcraft_annot::AnnotationOwners,
) -> Result<bool, EditError> {
    transform_page_content_with(doc, page, m, Some(owners))
}

fn transform_page_content_with(
    doc: &mut Document,
    page: usize,
    m: [f64; 6],
    owners: Option<&pdfcraft_annot::AnnotationOwners>,
) -> Result<bool, EditError> {
    let [a, b, c, d, e, f] = m;
    if !m.iter().all(|x| x.is_finite()) || [a, b, c, d].iter().all(|x| *x == 0.0) {
        return Err(EditError::Invalid("the page transform must be finite, and must not scale both axes to zero".into()));
    }
    if m.iter().any(|x| x.abs() >= MAX_COMPONENT) {
        return Err(EditError::Invalid("the page transform must keep every component under 1e7".into()));
    }
    let p = page_dict(doc, page)?;
    // Read only the stream references and dictionaries here. Wrapping passes every plain stream
    // through unchanged. The page's content is decoded once below to scan it for unmatched `Q`
    // operators; only marked added-item streams are decoded here, so a plain stream whose filter
    // this build cannot decode is not refused here.
    let Some(entries) = PageStreams::dictionaries(doc, &p.dict) else {
        return Err(EditError::Invalid(format!("the content of page {} could not be read", page.saturating_add(1))));
    };
    if entries.is_empty() {
        return Ok(false);
    }
    // A singular matrix merely flattens plain content and comments, which is what the caller
    // asked the page to draw through, so it is still accepted on a page without added items. An
    // added item is different: the matrix would give its recorded box zero area, and the
    // `/PCPlacement` written for it could not be inverted when the item's stream is regenerated.
    // Refuse it for the whole page before anything is written.
    let has_added_items = entries.iter().any(|(_, d)| d.name(b"PCMark") == Some(&b"Added"[..]));
    if has_added_items && inverted(m).is_none() {
        return Err(EditError::Invalid(
            "the page has added items, which need an invertible placement; this matrix has a singular linear part".into(),
        ));
    }
    // The wrapper saves a graphics state before it applies the matrix. An existing `Q` with no
    // matching `q` is a no-op in the original page, but after the wrapper saves a state that same
    // `Q` would restore the pre-`cm` state and drop the matrix. Removing those unmatched `Q`
    // operators keeps their original no-op meaning while the wrapper's own `Q` still closes it.
    // The scan parses the streams in `/Contents` order so strings, comments and inline images are
    // not mistaken for operators; a stream that could not be read or parsed whole might hide one,
    // so refuse rather than report a placement that may not apply.
    let streams = crate::text::content_streams(doc, &p.dict).map_err(|e| {
        EditError::Invalid(format!("the content of page {} could not be read to check its graphics state: {e}", page.saturating_add(1)))
    })?;
    if streams.iter().any(|s| s.read != crate::text::Read::Whole) {
        return Err(EditError::Invalid(format!(
            "a content stream of page {} could not be read whole, so the page transform cannot tell whether it has an unmatched Q",
            page.saturating_add(1)
        )));
    }
    let RewrittenContent { data: rewritten, peak, operations } = balanced_content(&streams, page)?;
    // The wrapper saves one state before the content starts, so its own `q` adds one level to the
    // deepest nesting the content reaches. The inventory refuses a page once its save stack goes
    // past `MAX_GRAPHICS_STATE_DEPTH`; refuse the same pages here before annotations or content
    // are written, rather than wrapping a page the object list can no longer read.
    if peak.saturating_add(1) > crate::objects::MAX_GRAPHICS_STATE_DEPTH {
        return Err(EditError::Invalid(format!(
            "wrapping the content of page {} would nest the graphics state deeper than the object list supports",
            page.saturating_add(1)
        )));
    }
    // The inventory also refuses a page with more than 10,000 content streams or more than
    // 100,000 parsed operations. Wrapping adds an opener and a closer (one `q`, one `cm`, one `Q`
    // between them); refuse before writing rather than leave a page that can no longer be listed.
    if entries.len().saturating_add(2) > crate::objects::MAX_PAGE_OBJECTS {
        return Err(EditError::Invalid(format!(
            "wrapping the content of page {} would leave more content streams than the object list supports",
            page.saturating_add(1)
        )));
    }
    if operations.saturating_add(3) > crate::objects::MAX_PAGE_OPERATIONS {
        return Err(EditError::Invalid(format!(
            "wrapping the content of page {} would leave more content operations than the object list supports",
            page.saturating_add(1)
        )));
    }
    // Plan the added items' new records before writing anything. A box that cannot be read or
    // placed, or a recorded view that cannot be inverted, would otherwise leave the page wrapped
    // while the item's record still described its old place. Each stream is handled once, even
    // when `/Contents` lists it twice, and its box is moved in the unit it was recorded in.
    let view = p.view_matrix(doc);
    let unit = p.user_unit(doc);
    let mut seen: HashSet<ObjRef> = HashSet::new();
    let mut planned: Vec<(ObjRef, Dict, Vec<u8>)> = Vec::new();
    for (stream, dict) in &entries {
        if !seen.insert(*stream) || !is_added_dict(dict) {
            continue;
        }
        let data = PageStreams::decode_stream(doc, *stream)
            .ok_or_else(|| EditError::Invalid(format!("an added item's stream on page {} could not be decoded", page.saturating_add(1))))?;
        let params = dict
            .get(b"PCAdded")
            .map(|o| doc.resolve(o))
            .and_then(|o| o.as_dict().cloned())
            .ok_or_else(|| EditError::Invalid("an added item's parameters could not be read, so its placement cannot be recorded".into()))?;
        let mut local = dict.clone();
        for k in [&b"Length"[..], b"Filter", b"DecodeParms", b"DL"] {
            local.remove(k);
        }
        let stream_basis = crate::added::stream_basis(&data);
        local.set(b"PCAdded".to_vec(), Object::Dict(placed_added_item(doc, &params, stream_basis, view, m, unit)?));
        planned.push((*stream, local, data));
    }
    // The annotations map all their geometry before writing and refuse the page for geometry they
    // cannot represent, so a refusal here leaves no wrapper behind and no annotation changed.
    let placed = match owners {
        Some(owners) => pdfcraft_annot::transform_annotations_with_owners(doc, page, m, owners),
        None => pdfcraft_annot::transform_annotations(doc, page, m),
    };
    placed.map_err(|e| EditError::Invalid(format!("the annotations of page {} could not be placed with it: {e}", page.saturating_add(1))))?;
    // The wrapper gets two streams of its own. An added-content item's stream can be the page's
    // first or last (`added::store::write`), and deleting that item deletes its whole stream
    // (`added::store::delete_content`), which would take the matrix with it and leave the rest of
    // the page where it was.
    // The unmatched `Q`s were removed from the existing content, so the wrapper is the plain pair
    // it always was: one saved state before the matrix and one restore after the content. Content
    // may leave its own `q`s open; those are not compensated, as a reader restores the graphics
    // state stack at the end of the page.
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
    let close = "\nQ\n";
    let closer = doc.add(Object::Stream(Stream::flate(Dict::new(), close.as_bytes())));
    // A marked stream may be shared with another page (import keeps the reference shared), so
    // writing `/PCAdded` or `/PCPlacement` on it would move that page's item too. Each one the
    // page lists becomes a page-local copy first: the same dictionary and bytes, reached only
    // from this page's `/Contents`.
    // A marked added-item stream gets a page-local copy with its moved `/PCAdded`. A plain stream
    // is rewritten only when it contained an unmatched `Q`; every other stream keeps its original
    // object and bytes. Both kinds of new object are cached per original stream and rewritten
    // bytes, so a stream `/Contents` lists twice still draws from one object when its bytes agree.
    let placed: BTreeMap<ObjRef, Dict> = planned.into_iter().map(|(stream, dict, _)| (stream, dict)).collect();
    let mut local: BTreeMap<ObjRef, Vec<(Vec<u8>, ObjRef)>> = BTreeMap::new();
    let mut rewritten_copies: BTreeMap<ObjRef, Vec<(Vec<u8>, ObjRef)>> = BTreeMap::new();
    let mut contents: Vec<Object> = Vec::with_capacity(entries.len() + 2);
    contents.push(Object::Ref(opener));
    for (i, (stream, dict)) in entries.iter().enumerate() {
        let original = streams[i].data.as_slice();
        let data = rewritten.as_ref().map_or(original, |new| new[i].as_slice());
        if let Some(placed_dict) = placed.get(stream) {
            let copies = local.entry(*stream).or_default();
            if let Some((_, copy)) = copies.iter().find(|(bytes, _)| bytes.as_slice() == data) {
                contents.push(Object::Ref(*copy));
            } else {
                let copy = doc.add(Object::Stream(Stream::flate(placed_dict.clone(), data)));
                copies.push((data.to_vec(), copy));
                contents.push(Object::Ref(copy));
            }
        } else if data != original {
            let copies = rewritten_copies.entry(*stream).or_default();
            if let Some((_, copy)) = copies.iter().find(|(bytes, _)| bytes.as_slice() == data) {
                contents.push(Object::Ref(*copy));
            } else {
                let mut dict = dict.clone();
                for k in [&b"Length"[..], b"Filter", b"DecodeParms", b"DL"] {
                    dict.remove(k);
                }
                let copy = doc.add(Object::Stream(Stream::flate(dict, data)));
                copies.push((data.to_vec(), copy));
                contents.push(Object::Ref(copy));
            }
        } else {
            contents.push(Object::Ref(*stream));
        }
    }
    contents.push(Object::Ref(closer));
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(contents)))?;
    transform_patterns(doc, &p, m)?;
    Ok(true)
}

/// What [`balanced_content`] found in a page's existing content.
struct RewrittenContent {
    /// The rewritten bytes for each `/Contents` entry, when an unmatched `Q` was removed.
    data: Option<Vec<Vec<u8>>>,
    /// The deepest save stack the effective content reaches on its own.
    peak: usize,
    /// How many operators the inventory reads in the content once the unmatched `Q`s are removed.
    operations: usize,
}

/// Scan the page's existing content in `/Contents` order. Returns the rewritten bytes of the
/// streams when any `Q` had no saved state to pop, and the deepest save stack the effective
/// content reaches on its own. A `Q` at depth zero is a no-op in the original page, so removing
/// it preserves what the page draws; keeping it would let it pop the wrapper's saved state instead.
/// The page's streams are joined first because an operator may span two of them, and the content
/// parser is used so text strings, comments and inline image data are never read as operators.
/// A parse that skipped bytes or could not place an inline image cannot prove where its operators
/// end, so refuse instead of removing the wrong bytes or trusting an underflow-free reading.
fn balanced_content(streams: &[crate::text::ContentStream], page: usize) -> Result<RewrittenContent, EditError> {
    let pieces = crate::text::joined(streams);
    let parsed = pieces.parse();
    if parsed.skipped != 0 || parsed.ambiguous_images != 0 {
        return Err(EditError::Invalid(format!(
            "a content stream of page {} could not be parsed whole, so the page transform cannot find every unmatched Q",
            page.saturating_add(1)
        )));
    }
    let ops = parsed.ops;
    let mut depth = 0usize;
    let mut peak = 0usize;
    let mut unmatched = vec![false; ops.len()];
    for (i, op) in ops.iter().enumerate() {
        if op.is("q") {
            depth = depth.saturating_add(1);
            peak = peak.max(depth);
        } else if op.is("Q") {
            if depth == 0 {
                unmatched[i] = true;
            } else {
                depth -= 1;
            }
        }
    }
    let rewritten = unmatched.iter().any(|&u| u).then(|| crate::text::splice(&pieces, &ops, |i| (Vec::new(), !unmatched[i])));
    // Count the operators the way `objects::checked_streams` will read the wrapped page: one
    // stream at a time. The joined parse above can swallow operators after a stream ends in an
    // unterminated comment, so its count can be smaller than the inventory's even though the
    // rewrite kept those bytes. The rewritten pieces include the removed unmatched `Q`s.
    let operations = match &rewritten {
        Some(data) => data.iter().map(|bytes| pdfcraft_content::parse(bytes).ops.len()).sum(),
        None => streams.iter().map(|stream| pdfcraft_content::parse(&stream.data).ops.len()).sum(),
    };
    Ok(RewrittenContent { data: rewritten, peak, operations })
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

/// Whether `dict` is an added item's stream dictionary: the marked kind whose metadata a
/// transform changes and whose decoded bytes it therefore has to read.
fn is_added_dict(dict: &Dict) -> bool {
    dict.name(b"PCMark") == Some(&b"Added"[..]) && dict.get(b"PCAdded").is_some()
}

/// The matrix under `key` in `d`, or `None` when it is not six finite numbers.
fn stored_matrix(doc: &Document, d: &Dict, key: &[u8]) -> Option<[f64; 6]> {
    let m = <[f64; 6]>::try_from(numbers_of(doc, d.get(key)?)?).ok()?;
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// The box stored under `key` in `d`, or `None` when it is not four finite numbers.
fn stored_rect(doc: &Document, d: &Dict, key: &[u8]) -> Option<[f64; 4]> {
    let r = <[f64; 4]>::try_from(numbers_of(doc, d.get(key)?)?).ok()?;
    r.iter().all(|v| v.is_finite()).then_some(r)
}

/// `o`'s four corners through `m`, as the axis-aligned box around them. Both the box and `m` are
/// in the item's recorded display frame.
fn mapped_box(doc: &Document, o: &Object, m: [f64; 6]) -> Option<Object> {
    let [x0, y0, x1, y1] = <[f64; 4]>::try_from(numbers_of(doc, o)?).ok()?;
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]));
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
/// The `/PCAdded` of an added item after `m`: its box moved in the unit it was recorded in (an
/// item written while the page had a different `/UserUnit` stores its coordinates in that unit,
/// and the display-space move has to be converted to and from it), and the placement the wrapper
/// now applies recorded so regenerating its stream later keeps the item at that box. `Err` when
/// the record cannot be read or moved, so the caller can leave the whole page as it was rather
/// than write a placement that does not describe it.
fn placed_added_item(
    doc: &Document,
    params: &Dict,
    stream_basis: Option<[f64; 6]>,
    view: [f64; 6],
    m: [f64; 6],
    unit: f64,
) -> Result<Dict, EditError> {
    let mut params = params.clone();
    // The record is in the display space of its own view, which is kept even when the page's
    // `/UserUnit`, `/Rotate` or crop has changed since: the matrix maps the stored coordinates to
    // user space directly, so no separate unit scaling is applied to the box.
    let basis = crate::added::record_basis(doc, &params, stream_basis, view, unit);
    let basis = if inverted(basis).is_some() { basis } else { view };
    let Some(inverse) = inverted(basis) else {
        return Err(EditError::Invalid("an added item's recorded view cannot be inverted, so its box cannot be moved with the page".into()));
    };
    let box_matrix = followed(followed(basis, m), inverse);
    let old_rect =
        stored_rect(doc, &params, b"Rect").ok_or_else(|| EditError::Invalid("an added item has no recorded box to move with the page".into()))?;
    let already = stored_matrix(doc, &params, b"PCPlacement");
    // The item's own box before any page placement. Deriving the stored box from it through the
    // whole composed placement keeps a shear and its undo exact: mapping the previous `/Rect`
    // instead would grow it to the axis-aligned bounds after each step and never shrink back.
    // A record written before `/SourceRect` existed can recover its pre-placement box by undoing
    // the placement it already records, but the inverse affine's bounding box is the exact axis-
    // aligned source only when the forward map sends that recovered box back to the recorded
    // box. Algebraically `F(bbox(F⁻¹(R))) == R` means the linear part of `F` maps this axis-
    // aligned box to an axis-aligned one without slack: true for quarter turns, axis-aligned
    // scales and translations, false for a shear (whose inverse box's forward bounds are
    // strictly larger). Saving an inflated inverse box as exact source geometry would make later
    // transforms drift from the drawing, so when the check fails keep the old behaviour: map
    // `/Rect` by this step's matrix and leave `/SourceRect` absent.
    let existing = crate::added::source_rect(doc, &params);
    let source = match existing {
        Some(source) => Some(source),
        None => match already {
            Some(old) => {
                let previous = followed(followed(basis, old), inverse);
                inverted(previous).map(|undo| Matrix(undo).bbox(old_rect)).filter(|source| {
                    let mapped = Matrix(previous).bbox(*source);
                    mapped.iter().zip(old_rect).all(|(x, y)| (x - y).abs() <= 1e-6 * (1.0 + x.abs().max(y.abs())))
                })
            }
            None => Some(old_rect),
        },
    };
    let placement = already.map_or(m, |old| followed(old, m));
    if !placement.iter().all(|v| v.is_finite()) {
        return Err(EditError::Invalid("an added item's placement cannot be represented".into()));
    }
    // A second transform composes on top of the record already there. Each matrix can be
    // invertible on its own while the composition cancels in f64 (for example
    // `[1,1,1,1.00000001,0,0]` applied twice); storing that would make the next regeneration or
    // move fail on the recorded placement, so refuse this transform before writing anything and
    // leave the previous record as it was.
    if inverted(placement).is_none() {
        return Err(EditError::Invalid("an added item's composed placement would have a singular linear part".into()));
    }
    let rect = match source {
        Some(source) => {
            let rect = Matrix(followed(followed(basis, placement), inverse)).bbox(source);
            if !rect.iter().all(|v| v.is_finite()) {
                return Err(EditError::Invalid("an added item's recorded box could not be placed with the page".into()));
            }
            params.set(b"SourceRect".to_vec(), Object::Array(source.iter().map(|v| Object::Real(*v)).collect()));
            Object::Array(rect.iter().map(|v| Object::Real(*v)).collect())
        }
        None => mapped_box(
            doc,
            params.get(b"Rect").ok_or_else(|| EditError::Invalid("an added item has no recorded box to move with the page".into()))?,
            box_matrix,
        )
        .ok_or_else(|| EditError::Invalid("an added item's recorded box could not be read or placed with the page".into()))?,
    };
    params.set(b"Rect".to_vec(), rect);
    // Record the view this record is now in, so a later list reads the same frame the box was
    // just moved in. An item that recorded one already keeps it.
    params.set(b"DrawBasis".to_vec(), Object::Array(basis.iter().map(|v| Object::Real(*v)).collect()));
    params.set(b"PCPlacement".to_vec(), Object::Array(placement.iter().map(|v| Object::Real(*v)).collect()));
    // The mixed-object inventory refuses a page whose added record, or the box that record is
    // listed at in user space, falls outside the coordinate range it can represent. Refuse the
    // whole placement before anything is written, as the singular-matrix and annotation-range
    // checks do, rather than leave a wrapped page whose items can no longer be selected.
    let recorded = stored_rect(doc, &params, b"Rect").ok_or_else(|| EditError::Invalid("an added item's moved box could not be read back".into()))?;
    let listed = Matrix(basis).bbox(recorded);
    if !crate::objects::valid_rect(recorded) || !crate::objects::valid_rect(listed) {
        return Err(EditError::Invalid(
            "the page transform would move an added item's box outside the coordinate range the object list supports".into(),
        ));
    }
    Ok(params)
}
