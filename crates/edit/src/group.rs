// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! Edit a PDF ▸ Group: draw several Image or Form artwork items as one Form XObject.
//!
//! Each member's own `q … Q` scope moves into a new form drawn where the members were, so the group
//! is one selectable item that moves, resizes and deletes as a whole and can be ungrouped again.
//! Nothing may be drawn between the members, so no member changes its place in the paint order and
//! every member keeps the graphics and text state it inherits. Members inside marked content that
//! carries properties (other than layers and artifacts), the way tagged content does, are refused,
//! because a form cuts that link. Members painted with a pattern colour are refused too: a pattern
//! is placed in the default space of the stream that paints it, and the new form's space differs.

use std::collections::BTreeSet;
use std::ops::Range;

use pdfcraft_content::{Matrix, Op, Pieces};
use pdfcraft_cos::{Dict, Document, Object, Stream};

use crate::EditError;
use crate::images::{ImageChange, PageImage, balanced_arrange_span, change_image, image_scopes, page_images, page_of};
use crate::objects::{MAX_MOVE_OBJECTS, ObjectKind, ObjectTarget, editable_objects};
use crate::text::{ContentStream, content_streams, first_op_after_damage, joined, rewritten_contents};

/// Room the form's box leaves around its members, in points, so an antialiased edge is not cut.
const BOX_MARGIN: f64 = 1.0;
const MAX_NAME_TRIES: usize = 10_000;
const MAX_COORDINATE: f64 = 1e9;

fn refuse(why: &str) -> EditError {
    EditError::Invalid(format!("cannot group these objects: {why}"))
}

/// One member's `q … Q` scope in the page's joined operators.
struct Member {
    first: usize,
    last: usize,
    rect: [f64; 4],
}

/// Group the Image or Form artwork `targets` (at least two, from [`editable_objects`]) of `page`
/// into one Form, and return its reference. Nothing changes when this refuses.
pub fn group_objects(doc: &mut Document, page: usize, targets: &[ObjectTarget]) -> Result<ObjectTarget, EditError> {
    if targets.len() < 2 || targets.len() > MAX_MOVE_OBJECTS {
        return Err(EditError::Invalid("select between 2 and 1000 objects to group".into()));
    }
    if targets.iter().any(|t| t.kind != ObjectKind::Image) {
        return Err(refuse("only Image and Form artwork can be grouped"));
    }
    if targets.iter().collect::<BTreeSet<_>>().len() != targets.len() {
        return Err(EditError::Invalid("an object was selected more than once".into()));
    }
    let inventory = editable_objects(doc, page)?;
    if targets.iter().any(|t| !inventory.iter().any(|o| o.target == *t)) {
        return Err(EditError::Invalid("a selected object no longer exists; select the objects again".into()));
    }
    let mut work = doc.clone();
    let form = group_in(&mut work, page, targets)?;
    let grouped = page_images(&work, page)?
        .iter()
        .position(|i| i.is_form && i.object == Some(form))
        .ok_or_else(|| refuse("the group could not be read back"))?;
    editable_objects(&work, page)?;
    // Ungrouping has its own limits (sizes, resource counts, what is open where the form is drawn).
    change_image(&mut work.clone(), page, grouped, &ImageChange::Ungroup)
        .map_err(|e| refuse(&format!("the group could not be taken apart again ({e})")))?;
    *doc = work;
    Ok(ObjectTarget { kind: ObjectKind::Image, index: grouped })
}

fn group_in(doc: &mut Document, page: usize, targets: &[ObjectTarget]) -> Result<pdfcraft_cos::ObjRef, EditError> {
    let p = page_of(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let parsed = pieces.parse();
    if parsed.skipped > 0 || parsed.ambiguous_images > 0 {
        return Err(refuse("the page has content that can't be read exactly, so the paint order can't be kept"));
    }
    let ops = parsed.ops;
    let hidden = first_op_after_damage(&streams, &pieces, &ops);
    let images = page_images(doc, page)?;
    let mut chosen = Vec::with_capacity(targets.len());
    for t in targets {
        chosen.push(images.get(t.index).ok_or_else(|| EditError::Invalid("a selected image no longer exists; select the objects again".into()))?);
    }
    let (members, ctm) = member_scopes(&ops, &chosen, hidden)?;
    check_between(&ops, &members)?;
    check_streams(doc, &streams, &pieces, &ops, &members)?;
    check_untagged(doc, &ops, &members, &chosen)?;

    let data = pieces.data();
    let mut body = Vec::new();
    for m in &members {
        let span = scope_bytes(&ops, m)?;
        body.extend_from_slice(data.get(span).ok_or_else(|| refuse("a member's content could not be read"))?);
        body.push(b'\n');
    }
    let bbox = form_box(&members, ctm)?;
    let mut resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut xobjects = resources.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
    check_no_pattern(doc, &resources, &ops, &members)?;
    let name = free_name(&xobjects)?;

    let mut dict = Dict::new();
    dict.set(b"Type".to_vec(), Object::name("XObject"));
    dict.set(b"Subtype".to_vec(), Object::name("Form"));
    dict.set(b"BBox".to_vec(), Object::Array(bbox.map(Object::Real).to_vec()));
    dict.set(b"Resources".to_vec(), Object::Dict(resources.clone()));
    let form = doc.add(Object::Stream(Stream::flate(dict, &body)));
    xobjects.set(name.clone().into_bytes(), Object::Ref(form));
    resources.set(b"XObject".to_vec(), Object::Dict(xobjects));

    let mut edits = Vec::with_capacity(members.len());
    for (i, m) in members.iter().enumerate() {
        let replacement = if i == 0 { format!("\n/{name} Do\n").into_bytes() } else { b"\n".to_vec() };
        edits.push((scope_bytes(&ops, m)?, replacement));
    }
    let changed = pieces.splice(edits);
    let contents = rewritten_contents(doc, &streams, changed)?;
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), contents);
        d.set(b"Resources".to_vec(), Object::Dict(resources));
    })?;
    Ok(form)
}

/// Refuse members that span several content streams when any of them is a PdfCraft mark (watermark,
/// background, header or footer): removing the mark would delete the group or leave part of it.
/// The whole range from the first member's first stream to the last member's last one is checked,
/// so a mark stream lying between the members counts too.
fn check_streams(doc: &Document, streams: &[ContentStream], pieces: &Pieces, ops: &[Op], members: &[Member]) -> Result<(), EditError> {
    let first = members.iter().filter_map(|m| ops.get(m.first)).map(|o| pieces.pieces_of(o).0).min();
    let last = members.iter().filter_map(|m| ops.get(m.last)).map(|o| pieces.pieces_of(o).1).max();
    let (Some(first), Some(last)) = (first, last) else { return Ok(()) };
    if first == last {
        return Ok(());
    }
    let marked = streams.iter().skip(first).take(last - first + 1).any(|s| crate::place::stream_tag(doc, &s.entry).is_some());
    if marked {
        return Err(refuse(
            "the objects are in different layers of the page's content, one of them a watermark, background, header or footer; group objects from the same layer",
        ));
    }
    Ok(())
}

fn scope_bytes(ops: &[Op], m: &Member) -> Result<Range<usize>, EditError> {
    let start = ops.get(m.first).map(|o| o.span.start);
    let end = ops.get(m.last).map(|o| o.span.end);
    start.zip(end).map(|(s, e)| s..e).ok_or_else(|| refuse("a member's content could not be located"))
}

/// Each member's isolated scope in document order, and the CTM they are all drawn in. They must
/// be disjoint and balanced; that they share one parent scope follows from [`check_between`].
fn member_scopes(ops: &[Op], chosen: &[&PageImage], hidden: usize) -> Result<(Vec<Member>, Matrix), EditError> {
    let mut members = Vec::with_capacity(chosen.len());
    let mut ctm = None;
    for image in chosen {
        let Some((first, last, matrix)) = image_scopes(ops, image.op, "grouped", hidden)?.isolated else {
            return Err(refuse("an object is clipped by shared content or paints together with other content"));
        };
        if !balanced_arrange_span(ops, first..last.saturating_add(1)) {
            return Err(refuse("an object crosses a graphics or marked-content boundary"));
        }
        if ops.get(first..last.saturating_add(1)).is_none_or(leaves_path_open) {
            return Err(refuse("an object leaves a path open, which the next painting operator would paint"));
        }
        // The renderer draws a `Do`'s last operand and the placement is read from its first.
        if ops.get(image.op).is_none_or(|op| op.operands.len() != 1) {
            return Err(refuse("an object is drawn with an operand too many"));
        }
        if ctm.is_some_and(|m: Matrix| m.0 != matrix.0) {
            return Err(refuse("the objects are drawn in different coordinate systems"));
        }
        ctm = Some(matrix);
        members.push(Member { first, last, rect: image.rect });
    }
    members.sort_by_key(|m| m.first);
    if members.windows(2).any(|w| w[0].last >= w[1].first) {
        return Err(refuse("one object is drawn inside another's graphics state"));
    }
    Ok((members, ctm.ok_or_else(|| refuse("nothing to group"))?))
}

/// Whether the operators end with a path begun and not painted or discarded. The current path is
/// not part of the graphics state, so a `Q` does not close it: whatever paints next would paint it.
fn leaves_path_open(ops: &[Op]) -> bool {
    let mut open = false;
    for op in ops {
        match op.op.as_slice() {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => open = true,
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => open = false,
            _ => {}
        }
    }
    open
}

/// Nothing but a marked-content point may lie between the first and last member, so the group
/// takes the members' place in the paint order and they inherit the state they had.
fn check_between(ops: &[Op], members: &[Member]) -> Result<(), EditError> {
    let (Some(head), Some(tail)) = (members.first(), members.last()) else { return Ok(()) };
    let mut next = 0usize;
    for at in head.first..=tail.last {
        if let Some(m) = members.get(next).filter(|m| at >= m.first) {
            if at == m.last {
                next = next.saturating_add(1);
            }
            continue;
        }
        let op = ops.get(at).ok_or_else(|| refuse("the content could not be read"))?;
        if !op.is("MP") {
            return Err(refuse(&format!(
                "something is drawn between them (`{}`); bring the objects next to each other first, for example with Bring to Front, then group them",
                String::from_utf8_lossy(&op.op)
            )));
        }
    }
    Ok(())
}

/// Any `BDC` with properties other than a layer (`OC`) or `Artifact` is treated as tagged content,
/// whether or not it carries an MCID; an MCID is what the structure tree points at, and moved
/// into a form it would lose that link. The tag is the operand before the properties, counted from
/// the end as the renderer does, so a surplus operand before it is ignored.
fn is_structure_open(op: &Op) -> bool {
    let tag = op.operands.iter().rev().nth(1).and_then(Object::as_name);
    op.is("BDC") && !matches!(tag, Some(b"OC" | b"Artifact"))
}

/// Refuse a member that is, or sits inside, tagged content, or is itself a tagged form.
fn check_untagged(doc: &Document, ops: &[Op], members: &[Member], chosen: &[&PageImage]) -> Result<(), EditError> {
    let why = || refuse("an object is tagged content (Tags panel); group a copy without tags");
    let (Some(head), Some(tail)) = (members.first(), members.last()) else { return Ok(()) };
    let mut open: Vec<bool> = Vec::new();
    let mut next = 0usize;
    for (at, op) in ops.iter().enumerate().take(tail.last.saturating_add(1)) {
        while members.get(next).is_some_and(|m| at > m.last) {
            next = next.saturating_add(1);
        }
        let inside = members.get(next).is_some_and(|m| at >= m.first);
        if op.is("BDC") || op.is("BMC") {
            if inside && is_structure_open(op) {
                return Err(why());
            }
            open.push(is_structure_open(op));
        } else if op.is("EMC") {
            open.pop();
        }
        if at >= head.first && members.get(next).is_some_and(|m| at == m.first) && open.iter().any(|tagged| *tagged) {
            return Err(why());
        }
    }
    for image in chosen {
        let tagged = image
            .object
            .map(|o| doc.resolve(&Object::Ref(o)))
            .map(|o| matches!(o.as_ref(), Object::Stream(s) if s.dict.contains(b"StructParent") || s.dict.contains(b"StructParents")));
        if tagged == Some(true) {
            return Err(why());
        }
    }
    Ok(())
}

/// Refuse when a pattern is the fill or stroke colour space anywhere in a member, including one
/// inherited from before it. A pattern's matrix maps to the default space of the stream that paints
/// it; inside the new form that space is the form's, so the pattern would change scale or place.
/// Shadings painted with `sh` do not reach here: they are drawn between or beside members, which
/// [`check_between`] already refuses.
fn check_no_pattern(doc: &Document, resources: &Dict, ops: &[Op], members: &[Member]) -> Result<(), EditError> {
    let (Some(head), Some(tail)) = (members.first(), members.last()) else { return Ok(()) };
    let spaces = resources.get(b"ColorSpace").map(|c| doc.resolve(c)).and_then(|c| c.as_dict().cloned()).unwrap_or_default();
    let (mut fill, mut stroke) = (false, false);
    let mut saved: Vec<(bool, bool)> = Vec::new();
    for (at, op) in ops.iter().enumerate().take(tail.last.saturating_add(1)) {
        let named = || is_pattern_space(doc, &spaces, op.operands.last());
        if op.is("q") {
            saved.push((fill, stroke));
        } else if op.is("Q") {
            (fill, stroke) = saved.pop().unwrap_or((fill, stroke));
        } else if op.is("cs") {
            fill = named();
        } else if op.is("CS") {
            stroke = named();
        } else if op.is("scn") && names_a_pattern(op) {
            fill = true;
        } else if op.is("SCN") && names_a_pattern(op) {
            stroke = true;
        } else if sets_device_colour(op, ["g", "rg", "k"]) {
            fill = false;
        } else if sets_device_colour(op, ["G", "RG", "K"]) {
            stroke = false;
        }
        if (fill || stroke) && at >= head.first && members.iter().any(|m| at >= m.first && at <= m.last) {
            return Err(refuse(
                "an object is painted with a pattern, which would change scale or place in a group; group copies without the pattern",
            ));
        }
    }
    Ok(())
}

/// Whether a `scn` or `SCN` picks a pattern by name. The renderer paints with it even when the colour
/// space in force is not a pattern space.
fn names_a_pattern(op: &Op) -> bool {
    op.operands.iter().any(|o| o.as_name().is_some())
}

/// Whether `op` is one of the gray, RGB and CMYK operators `names` and ends with the numbers it
/// needs. One without them may be skipped by a renderer, which leaves an earlier pattern in force.
fn sets_device_colour(op: &Op, names: [&str; 3]) -> bool {
    let number = |o: &&Object| matches!(o, Object::Int(_) | Object::Real(_));
    names.into_iter().zip([1, 3, 4]).any(|(name, needs)| op.is(name) && op.operands.iter().rev().take(needs).filter(number).count() == needs)
}

/// A colour space name is a pattern space unless it is a device space or a named space that is
/// found and whose family is not `Pattern`; a name that is not in the resources, or a space whose family
/// is missing or not a name, counts as a pattern so the refusal errs safe.
fn is_pattern_space(doc: &Document, spaces: &Dict, operand: Option<&Object>) -> bool {
    let Some(name) = operand.and_then(Object::as_name) else { return true };
    if matches!(name, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") {
        return false;
    }
    if name == b"Pattern" {
        return true;
    }
    let Some(space) = spaces.get(name).map(|s| doc.resolve(s)) else { return true };
    let family = match space.as_ref() {
        Object::Array(a) => a.first().map(|h| doc.resolve(h)),
        _ => Some(space.clone()),
    };
    // Anything that is not a name (a missing or unreadable object, a dictionary) counts as a pattern.
    family.is_none_or(|f| f.as_name().is_none_or(|n| n == b"Pattern".as_slice()))
}

/// The members' union, with a margin, in the space they are drawn in (`ctm` maps it to the page).
fn form_box(members: &[Member], ctm: Matrix) -> Result<[f64; 4], EditError> {
    let inverse = ctm.invert().ok_or_else(|| refuse("the coordinate system they are drawn in has no area"))?;
    let [a, b, c, d, e, f] = inverse.0;
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for m in members {
        let [x0, y0, x1, y1] = m.rect;
        for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
            let (u, v) = (a * x + c * y + e, b * x + d * y + f);
            out = [out[0].min(u), out[1].min(v), out[2].max(u), out[3].max(v)];
        }
    }
    // The margin is about a point; the form's space is scaled by the CTM, which may be skewed.
    let [ca, cb, cc, cd, ..] = ctm.0;
    let scale = (ca * cd - cb * cc).abs().sqrt();
    let margin = if scale.is_finite() && scale > 0.0 { BOX_MARGIN / scale } else { BOX_MARGIN };
    let out = [out[0] - margin, out[1] - margin, out[2] + margin, out[3] + margin];
    if !out.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) || out[2] <= out[0] || out[3] <= out[1] {
        return Err(refuse("the objects have no usable area"));
    }
    Ok(out)
}

fn free_name(xobjects: &Dict) -> Result<String, EditError> {
    (1..=MAX_NAME_TRIES)
        .map(|n| format!("PCGroup{n}"))
        .find(|name| !xobjects.contains(name.as_bytes()))
        .ok_or_else(|| refuse("the page has too many groups"))
}
