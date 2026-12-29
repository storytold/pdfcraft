//! Keeping one rectangle of a page: everything not wholly inside it is under the cut.
//!
//! Ordinary redaction asks what lies under a mark and gives neighbours that only touch it the
//! benefit of the doubt. Keeping an area asks the opposite: what is certainly inside. Each
//! position is the one the interpreter's own matrices give, so it doesn't matter how the content
//! spelled it.

use std::collections::HashSet;

use pdfcraft_content::{Matrix, Op, contains, num, overlaps};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ImageBudget, ObjRef, Object};

use super::{MAX_DEPTH, Mode, Piece, Scope, Walk, cutpath, process, res_dict};
use crate::{RedactError, Report};

/// How far the cut strips reach. What an image draws past this can't be cleared pixel by pixel.
pub(crate) const FAR: f64 = 1e15;

/// Most soft masks (each at each place it is set) one page may have checked.
const MAX_MASKS: usize = 256;

/// The four strips that cover everything around `keep`.
pub(crate) fn strips(keep: [f64; 4]) -> [[f64; 4]; 4] {
    let [x0, y0, x1, y1] = keep;
    [[-FAR, -FAR, FAR, y0], [-FAR, y1, FAR, FAR], [-FAR, y0, x0, y1], [x1, y0, FAR, y1]]
}

/// Whether `b` is a box that can be placed: finite, and not inverted (as the box of points that
/// are not numbers is).
fn placed(b: [f64; 4]) -> bool {
    b.iter().all(|v| v.is_finite()) && b[0] <= b[2] && b[1] <= b[3]
}

/// Whether any of `b` may lie outside `keep`.
pub(super) fn leaves(keep: [f64; 4], b: [f64; 4]) -> bool {
    !(placed(b) && contains(keep, b, 0.0))
}

/// Whether nothing of `b` is known to be inside `keep`, or it reaches too far to be cleared.
pub(super) fn apart(keep: [f64; 4], b: [f64; 4]) -> bool {
    !(placed(b) && contains([-FAR, -FAR, FAR, FAR], b, 0.0) && overlaps(keep, b, 0.0))
}

/// The strips a glyph with box `b` is under, by index: none when it is wholly inside `keep`. One
/// that no strip overlaps (it has no area, or no place) counts as under the first.
pub(super) fn strips_under(keep: [f64; 4], strips: &[[f64; 4]], b: [f64; 4]) -> Vec<usize> {
    if !leaves(keep, b) {
        return Vec::new();
    }
    let under: Vec<usize> = strips.iter().enumerate().filter(|(_, r)| overlaps(**r, b, 0.0)).map(|(i, _)| i).collect();
    if under.is_empty() { vec![0] } else { under }
}

/// Whether the operand a text operator reads (its last) has a character to show.
fn holds_text(operand: &Object) -> bool {
    let shows = |o: &Object| o.as_string().is_some_and(|s| !s.bytes.is_empty());
    shows(operand) || operand.as_array().is_some_and(|items| items.iter().any(shows))
}

/// The marked content (and marked points) nothing is painted in, by where each starts. A block
/// that is never closed counts as one unless something is painted after it.
pub(super) fn undrawn_blocks(ops: &[Op]) -> HashSet<usize> {
    let (mut open, mut undrawn) = (Vec::new(), HashSet::new());
    // Whether there is a current point, and whether the path has a segment: a path that only moves
    // paints nothing, unless what paints it closes it first. An operator short of numbers draws
    // nothing.
    let (mut moved, mut path) = (false, false);
    for op in ops {
        match op.op.as_slice() {
            b"m" => moved |= op.nums::<2>().is_some(),
            b"l" => path |= moved && op.nums::<2>().is_some(),
            b"c" => path |= moved && op.nums::<6>().is_some(),
            b"v" | b"y" => path |= moved && op.nums::<4>().is_some(),
            b"h" => path |= moved,
            b"re" if op.nums::<4>().is_some() => (moved, path) = (true, true),
            b"n" => (moved, path) = (false, false),
            b"s" | b"b" | b"b*" if !(std::mem::take(&mut path) | std::mem::take(&mut moved)) => {}
            b"S" | b"f" | b"F" | b"f*" | b"B" | b"B*" if !(std::mem::take(&mut path) & std::mem::take(&mut moved)) => {}
            b"BDC" | b"BMC" => {
                open.push(op.span.start);
                undrawn.insert(op.span.start);
            }
            b"DP" => {
                undrawn.insert(op.span.start);
            }
            b"EMC" => {
                open.pop();
            }
            b"Tj" | b"TJ" | b"'" | b"\"" if !op.operands.last().is_some_and(holds_text) => {}
            b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"sh" | b"BI" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                // Around a block already painted in, so are the rest: deep nesting stays linear.
                for start in open.iter().rev() {
                    if !undrawn.remove(start) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    undrawn
}

/// A path met by its painting operator.
pub(super) struct Painted {
    pub(super) op: Op,
    pub(super) body: Vec<Op>,
    /// State operators met inside the path, which outlive it.
    pub(super) pending: Vec<Op>,
    /// What painting it covers.
    pub(super) reach: Option<[f64; 4]>,
    pub(super) clips: bool,
}

/// What became of a path met while keeping an area.
pub(super) enum Cut {
    /// Nothing of it is outside: it stays as it is.
    Intact(Box<Painted>),
    /// The part inside was written in its place, with a fill and a stroke where those survive.
    Rewritten { fills: bool, strokes: bool },
    /// It could not be cut safely, so its paint was removed whole.
    Removed,
}

/// Writes what is left of a path that isn't wholly inside `keep`: the part of each fill and
/// stroke inside, and a clip cut to the area. A path that can't be cut safely loses its paint,
/// and a clip it sets becomes an empty clip.
pub(super) fn cut_path(keep: [f64; 4], ctm: &Matrix, path: Painted, report: &mut Report, piece: &mut Piece, points: &mut usize) -> Cut {
    if !path.reach.is_some_and(|b| leaves(keep, b)) {
        return Cut::Intact(Box::new(path));
    }
    let cut = cutpath::cut(keep, ctm, &path.body, &path.op, path.clips, points);
    if let Some(cut) = cut {
        if !cut.changed {
            return Cut::Intact(Box::new(path));
        }
        piece.changed = true;
        report.paths_clipped += 1;
        piece.ops.extend(path.pending);
        piece.ops.extend(cut.ops);
        return Cut::Rewritten { fills: cut.fills, strokes: cut.strokes };
    }
    piece.changed = true;
    report.paths_removed += 1;
    piece.ops.extend(path.pending);
    if path.clips {
        // Moving without drawing gives the clip no area, so nothing it limited is drawn.
        piece.ops.push(cutpath::anchor(keep, ctm).unwrap_or_else(|| Op::new("m", vec![num(0.0); 2])));
        piece.ops.push(Op::new("W", vec![]));
        piece.ops.push(Op::new("n", vec![]));
    }
    Cut::Removed
}

/// Whether the shading `op` names is a mesh (types 4 to 7) with a corner outside `keep`: its data
/// is a drawing of its own, which a clip would hide and not remove.
fn mesh_leaves(doc: &Document, resources: &Dict, op: &Op, ctm: &Matrix, keep: [f64; 4]) -> bool {
    let shadings = res_dict(doc, resources, b"Shading");
    let Some(shading) = op.last_name().and_then(|n| shadings.get(n)).map(|s| doc.resolve(s)) else { return false };
    let Object::Stream(s) = &*shading else { return false };
    let kind = s.dict.get(b"ShadingType").and_then(|t| doc.resolve(t).as_f64());
    if kind.is_some_and(|k| k < 4.0) {
        return false;
    }
    let decode: Vec<f64> = s
        .dict
        .get(b"Decode")
        .and_then(|d| doc.resolve(d).as_array().map(|a| a.iter().take(4).filter_map(|v| doc.resolve(v).as_f64()).collect()))
        .unwrap_or_default();
    let [x0, x1, y0, y1] = decode.as_slice() else { return true };
    leaves(keep, ctm.bbox([*x0, *y0, *x1, *y1]))
}

/// `sh` when keeping an area: painted through a clip to it, or removed when a clip isn't enough.
pub(super) fn cut_shading(doc: &Document, resources: &Dict, ctm: &Matrix, keep: [f64; 4], op: Op, report: &mut Report, piece: &mut Piece) {
    piece.changed = true;
    let clip = if mesh_leaves(doc, resources, &op, ctm, keep) { None } else { cutpath::clip_ops(keep, ctm) };
    let Some(clip) = clip else {
        report.paths_removed += 1;
        return;
    };
    report.paths_clipped += 1;
    piece.ops.push(Op::new("q", vec![]));
    piece.ops.extend(clip);
    piece.ops.push(op);
    piece.ops.push(Op::new("Q", vec![]));
}

/// The soft masks already found to hold nothing outside the area: the group and where it was set.
pub(super) type CheckedMasks = HashSet<(ObjRef, [u64; 6])>;

/// `gs` when keeping an area: a soft-mask group is content too, but it is drawn through the
/// graphics state and can't be rewritten in place. One that holds text or pictures outside the
/// area, or that can't be read, refuses the cut.
pub(super) fn check_soft_mask(walk: &mut Walk, doc: &Document, scope: &mut Scope<'_>, resources: &Dict, op: &Op) {
    let Some(state) = op.last_name().and_then(|n| walk.lists.ext_gstates.get(n)).map(|s| doc.resolve(s)) else { return };
    let Some(mask) = state.as_dict().and_then(|d| d.get(b"SMask")).map(|m| doc.resolve(m)) else { return };
    let Some(mask) = mask.as_dict() else { return };
    let why = match mask.get(b"G").and_then(Object::as_ref) {
        Some(group) => {
            let place = (group, walk.gs.ctm.0.map(f64::to_bits));
            if scope.masks.contains(&place) {
                return;
            }
            if scope.masks.len() >= MAX_MASKS {
                Some("the page sets too many soft masks to check")
            } else {
                scope.masks.insert(place);
                mask_problem(doc, scope, resources, group, &walk.gs.ctm)
            }
        }
        None => Some("a soft mask can't be read"),
    };
    if let Some(why) = why {
        walk.out.error.get_or_insert_with(|| RedactError::Refused(why.into()));
    }
}

fn mask_problem(doc: &Document, scope: &mut Scope<'_>, resources: &Dict, group: ObjRef, ctm: &Matrix) -> Option<&'static str> {
    const UNREADABLE: Option<&str> = Some("a soft mask can't be read");
    let object = doc.get(group);
    let Object::Stream(s) = &*object else { return UNREADABLE };
    let Ok(matrix) = crate::verify::matrix_of(doc, &s.dict) else { return UNREADABLE };
    if scope.depth >= MAX_DEPTH || !scope.budget.enter_form() {
        return UNREADABLE;
    }
    let Ok(data) = scope.budget.decode_strict(doc, s) else { return UNREADABLE };
    let own = s.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned());
    let (mut scratch, mut report, mut images) = (doc.clone(), Report::default(), ImageBudget::with_work(0));
    // The group spends the page's allowance, and gives back what it leaves.
    let budget = std::mem::replace(&mut scope.budget, DecodeBudget::new(0, 0));
    let mut inner = Scope::new(scope.rects, Mode::Apply, &mut report, budget, &mut images).keeping(scope.keep);
    inner.depth = scope.depth + 1;
    inner.masks = std::mem::take(&mut scope.masks);
    let out = process(&mut scratch, &mut inner, &[data], own.as_ref().unwrap_or(resources), matrix.then(ctm));
    scope.masks = std::mem::take(&mut inner.masks);
    scope.budget = inner.into_budget();
    if out.error.is_some() || out.vertical || out.dropped_codes || out.ambiguous || out.unparsed {
        return UNREADABLE;
    }
    // Text standing in for what is drawn stays in the group as it is, so it can't be left unplaced.
    let cut = report.glyphs + report.images_removed + report.images_cleared + report.forms_removed + report.replacement_text;
    (cut > 0).then_some("a soft mask draws text or pictures outside the area, or holds text standing in for them, which can't be cut out of it")
}
