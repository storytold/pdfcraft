//! Edit a PDF ▸ Copy, Cut and Paste of objects selected together (#5989): paragraphs, images,
//! Form artwork and added content, pasted as page content that draws the same.
//!
//! A copy is a content stream of its own that draws the objects and nothing else, in the page's
//! user space, with the resources it names. It replays every state operator of the page up to
//! the last object (transformations, clips, colours, ExtGStates, text state), so each object is
//! drawn in the state it had, and leaves out what paints anything else: other text, images,
//! shadings and paths (a path that clips is kept, without its paint). Each copied text-showing
//! operator is placed by its own text matrix, which is where its glyphs start, so the text
//! positioning between operators is left out. Marked content is left out too: a paste is
//! untagged and in no layer.
//!
//! A paste draws that stream on top of the page through Ungroup's merge ([`ungroup_ops`]): the
//! copy is read as Form artwork whose resources join the page's under names that don't clash,
//! moved by the offset, with the patterns it paints moved along. Its resources must already be
//! the target document's: the engine copies them over first when the copy came from another
//! document.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use pdfcraft_content::{Matrix, Op, serialize_ops};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

#[cfg(test)]
use super::editable_objects;
use super::{
    EditableObject, MAX_COORDINATE, MAX_MOVE_OBJECTS, ObjectKind, ObjectTarget, checked_streams, editable_objects_with_layers,
    object_inventory_with_layers, valid_rect,
};
use crate::EditError;
use crate::ungroup::{CATEGORIES, DEFAULT_SPACES, MAX_FORM_BYTES, Ungrouped, page_blend_space, resource_operand, ungroup_ops};

/// How deep the copied graphics state may nest (`q`), as the page's own may.
const MAX_NESTING: usize = 1024;
/// Total path operators converted across the fallback construction CTM candidates, bounded so a
/// path with many distinct transforms cannot make copying quadratic.
const MAX_FALLBACK_PATH_WORK: usize = 4_000_000;

/// Objects copied from one page: what [`paste_objects`] draws again.
#[derive(Clone, Debug, PartialEq)]
pub struct CopiedObjects {
    /// A content stream that draws the objects alone, in the source page's user space: its `q`
    /// and `Q` balance and its text objects close.
    pub content: Vec<u8>,
    /// The resources `content` names, as the source page has them: references are into the
    /// document the copy came from.
    pub resources: Dict,
    /// The union of the objects' boxes (user space of the source page).
    pub rect: [f64; 4],
    /// The objects as [`editable_objects`] listed them, in inventory order.
    pub objects: Vec<EditableObject>,
    /// The source page's crop box, which clips copied artwork.
    pub source_crop: [f64; 4],
}

impl CopiedObjects {
    /// The text of the copied paragraphs and text boxes, one per line: what the system clipboard
    /// gets for other applications.
    pub fn text(&self) -> String {
        self.objects.iter().filter_map(|o| o.text.as_deref()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
    }
}

/// Copy `targets` (references from one [`editable_objects`] inventory of `page`). The document
/// is not changed.
pub fn copy_objects(doc: &Document, page: usize, targets: &[ObjectTarget]) -> Result<CopiedObjects, EditError> {
    copy_objects_with_layers(doc, page, targets, &[])
}

/// [`copy_objects`] resolving targets and graphics with the same layer visibility as the listing.
pub fn copy_objects_with_layers(
    doc: &Document,
    page: usize,
    targets: &[ObjectTarget],
    layers: &[(pdfcraft_cos::ObjRef, bool)],
) -> Result<CopiedObjects, EditError> {
    if targets.is_empty() || targets.len() > MAX_MOVE_OBJECTS {
        return Err(EditError::Invalid("select between 1 and 10000 objects to copy".into()));
    }
    let mut inventory: BTreeMap<_, _> = editable_objects_with_layers(doc, page, layers)?.into_iter().map(|o| (o.target, o)).collect();
    let mut objects = Vec::with_capacity(targets.len());
    for target in targets.iter().collect::<BTreeSet<_>>() {
        objects
            .push(inventory.remove(target).ok_or_else(|| EditError::Invalid("a selected object no longer exists; select the objects again".into()))?);
    }
    if objects.len() != targets.len() {
        return Err(EditError::Invalid("an object was selected more than once".into()));
    }
    let indexes = |kind| objects.iter().filter(|o| o.target.kind == kind).map(|o| o.target.index).collect::<Vec<_>>();
    let streams = checked_streams(doc, page)?;
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    let mut keep = crate::text::paragraph_ops(doc, page, &indexes(ObjectKind::Text), false)?;
    keep.extend(crate::images::image_ops(doc, page, &indexes(ObjectKind::Image))?);
    // A graphic owns the path and paint operators of its range; replay keeps them as drawn. A
    // page the graphics scanner refuses must still copy its text and images, so scan only when a
    // graphic is actually selected.
    let graphic_indexes = indexes(ObjectKind::Graphic);
    let graphics = if graphic_indexes.is_empty() { Vec::new() } else { crate::graphics::page_graphics_with_layers(doc, page, layers)? };
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    let crop_box = p.crop(doc);
    let mut graphic_ranges = Vec::new();
    let mut cut_starts = BTreeSet::new();
    for index in graphic_indexes {
        let graphic =
            graphics.get(index).ok_or_else(|| EditError::Invalid("a selected graphic no longer exists; select the objects again".into()))?;
        keep.extend(graphic.start..graphic.end);
        graphic_ranges.push(graphic.start..graphic.end);
        if graphic.cut_by(crop_box) {
            cut_starts.insert(graphic.start);
        }
    }
    // Added content owns its stream: everything that stream paints is the item.
    let added: Vec<_> = crate::list_added(doc).into_iter().filter(|a| a.page == page).collect();
    let owned = indexes(ObjectKind::Added)
        .into_iter()
        .map(|i| {
            added.get(i).map(|a| a.obj).ok_or_else(|| EditError::Invalid("a selected added item no longer exists; select the objects again".into()))
        })
        .collect::<Result<BTreeSet<ObjRef>, _>>()?;
    if !owned.is_empty() {
        for (i, op) in ops.iter().enumerate() {
            let stream = streams.get(pieces.pieces_of(op).0).and_then(|s| s.entry.as_ref());
            if paints(op) && stream.is_some_and(|r| owned.contains(&r)) {
                keep.insert(i);
            }
        }
    }
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let shows = crate::text::show_starts(doc, &ops, &res)?;
    // A graphic cut by the page edge is copied clipped to the source page: the part the page hid
    // must not appear when the copy is pasted on a wider page. Only cut graphics get that crop;
    // images keep their own explicit source clips.
    let crop = (!cut_starts.is_empty()).then_some(crop_box);
    let drawn = replay(&ops, &keep, &shows, crop, &graphic_ranges, &cut_starts)?;
    let rect = objects.iter().map(|o| o.rect).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]).unwrap_or_default();
    Ok(CopiedObjects { resources: used_resources(doc, &res, &drawn), content: serialize_ops(&drawn), rect, objects, source_crop: crop_box })
}

/// Whether `op` paints (rather than sets state or builds a path).
fn paints(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"sh" | b"BI")
}

/// Whether `range` starts with a `q` and ends with its matching `Q`, so a crop can live inside it.
fn closes_own_scope(ops: &[Op], range: &std::ops::Range<usize>) -> bool {
    if range.start >= range.end || range.end > ops.len() || !ops[range.start].is("q") || !ops[range.end - 1].is("Q") {
        return false;
    }
    let mut depth = 0usize;
    for (i, op) in ops[range.clone()].iter().enumerate() {
        if op.is("q") {
            depth += 1;
        } else if op.is("Q") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return range.start + i + 1 == range.end;
            }
        }
    }
    false
}

/// A graphics-state operator whose effect survives its path and must be reapplied after a crop wrapper.
fn state_operator(op: &[u8]) -> bool {
    matches!(
        op,
        b"cm"
            | b"w"
            | b"J"
            | b"j"
            | b"M"
            | b"d"
            | b"ri"
            | b"i"
            | b"gs"
            | b"CS"
            | b"cs"
            | b"SC"
            | b"SCN"
            | b"sc"
            | b"scn"
            | b"G"
            | b"g"
            | b"RG"
            | b"rg"
            | b"K"
            | b"k"
            | b"Tf"
            | b"TL"
            | b"Tc"
            | b"Tw"
            | b"Tz"
            | b"Ts"
            | b"Tr"
    )
}

/// The largest path operand the content reader accepts when copying artwork.
const MAX_CONTENT_COORDINATE: f64 = 1e12;

/// Whether the source-page crop path fits in the content-coordinate limit under `ctm`.
fn crop_representable(ctm: Matrix, ctm_ok: bool, crop: [f64; 4]) -> bool {
    let Some(inverse) = ctm_ok.then(|| ctm.invert()).flatten() else {
        return false;
    };
    let [x0, y0, x1, y1] = crop;
    [inverse.apply(x0, y0), inverse.apply(x1, y0), inverse.apply(x1, y1), inverse.apply(x0, y1)]
        .iter()
        .all(|(x, y)| x.is_finite() && y.is_finite() && x.abs() <= MAX_CONTENT_COORDINATE && y.abs() <= MAX_CONTENT_COORDINATE)
}

/// Emit the source-page crop path in the coordinate system `ctm` (the wrapper's `q` is already out).
fn push_crop(out: &mut Vec<Op>, ctm: Matrix, ctm_ok: bool, crop: [f64; 4]) -> Result<(), EditError> {
    let Some(inverse) = ctm_ok.then(|| ctm.invert()).flatten() else {
        return Err(EditError::Invalid("the copied objects can't be clipped to the source page".into()));
    };
    let [x0, y0, x1, y1] = crop;
    let corners = [inverse.apply(x0, y0), inverse.apply(x1, y0), inverse.apply(x1, y1), inverse.apply(x0, y1)];
    if !corners.iter().all(|(x, y)| x.is_finite() && y.is_finite() && x.abs() <= MAX_CONTENT_COORDINATE && y.abs() <= MAX_CONTENT_COORDINATE) {
        return Err(EditError::Invalid("the copied objects can't be clipped to the source page".into()));
    }
    out.extend(corners.iter().enumerate().map(|(n, (x, y))| Op::new(if n == 0 { "m" } else { "l" }, vec![Object::Real(*x), Object::Real(*y)])));
    out.extend([Op::new("h", Vec::new()), Op::new("W", Vec::new()), Op::new("n", Vec::new())]);
    Ok(())
}

/// Convert buffered path operators to the coordinates of the current transform `ctm`, keeping
/// each operator's construction-time geometry when a transform intervened before its paint.
fn path_in_ctm(path: &[(Op, Option<Matrix>)], ctm: Option<Matrix>) -> Result<Vec<Op>, EditError> {
    let path_operator = |op: &Op| matches!(op.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h");
    let out_of_range = || EditError::Invalid("the copied objects can't be converted to the page coordinates".into());
    let mut out = Vec::with_capacity(path.len());
    for (op, from) in path {
        if path_operator(op)
            && let (Some(from), Some(to)) = (from, &ctm)
            && from.0 != to.0
        {
            let inverse = to.invert().ok_or_else(out_of_range)?;
            let local = from.then(&inverse);
            if !local.0.iter().all(|v| v.is_finite()) {
                return Err(out_of_range());
            }
            let transformed = crate::graphics::transform_path_op(op, &local).ok_or_else(out_of_range)?;
            if transformed
                .iter()
                .flat_map(|op| op.operands.iter())
                .filter_map(|operand| operand.as_f64())
                .any(|v| !v.is_finite() || v.abs() > MAX_CONTENT_COORDINATE)
            {
                return Err(out_of_range());
            }
            out.extend(transformed);
            continue;
        }
        out.push(op.clone());
    }
    Ok(out)
}

/// Matching saved-state scopes of the page's operators.
struct SavedScopes {
    /// Where each `q` is closed by its `Q`.
    ends: BTreeMap<usize, usize>,
    /// The `q` enclosing each `q`.
    parents: BTreeMap<usize, Option<usize>>,
}

/// The saved-state scopes of `ops`.
fn saved_scopes(ops: &[Op]) -> SavedScopes {
    let mut ends = BTreeMap::new();
    let mut parents = BTreeMap::new();
    let mut stack = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if op.is("q") {
            parents.insert(i, stack.last().copied());
            stack.push(i);
        } else if op.is("Q")
            && let Some(q) = stack.pop()
        {
            ends.insert(q, i);
        }
    }
    SavedScopes { ends, parents }
}

impl SavedScopes {
    /// Where the innermost of `open` (the open `q` starts, innermost last) is closed; past `last` when none is open.
    fn innermost_end(&self, open: &[usize], last: usize) -> usize {
        open.last().and_then(|q| self.ends.get(q).copied()).unwrap_or_else(|| last.saturating_add(1))
    }
}

/// Scopes enclosing several selected graphics stay state-only, so pasted icons don't merge into
/// one object.
fn state_only_scopes(scopes: &SavedScopes, graphics: &[std::ops::Range<usize>], last: usize) -> BTreeSet<usize> {
    let mut by_start: Vec<(usize, usize)> = graphics.iter().map(|r| (r.start, r.end)).collect();
    by_start.sort_unstable_by_key(|(start, _)| *start);
    let mut state_only = BTreeSet::new();
    for &q in scopes.parents.keys() {
        let end = scopes.ends.get(&q).copied().unwrap_or(last.saturating_add(1));
        let own_graphic = by_start.iter().any(|(start, _)| *start == q);
        let lo = by_start.partition_point(|(start, _)| *start <= q);
        let hi = by_start.partition_point(|(start, _)| *start <= end);
        let contained = by_start[lo..hi].iter().filter(|(_, range_end)| *range_end <= end.saturating_add(1)).take(2).count();
        if !own_graphic && contained >= 2 {
            state_only.insert(q);
        }
    }
    state_only
}

/// Where the source-page crop is applied around the copied graphics.
#[derive(Default)]
struct CropPlan {
    /// The graphics that start a crop, with the crop.
    starts: BTreeMap<usize, [f64; 4]>,
    /// Where the wrappers opened for the crops close.
    ends: BTreeSet<usize>,
    /// The crops that reuse an enclosing wrapper.
    reused_starts: BTreeSet<usize>,
    /// The crops applied inside the graphic's own scope.
    in_scope_starts: BTreeSet<usize>,
    in_scope_ranges: Vec<std::ops::Range<usize>>,
    wrapped_ranges: Vec<std::ops::Range<usize>>,
}

/// Where to apply `crop` around the `graphics` that are cut.
fn crop_plan(
    ops: &[Op],
    keep: &BTreeSet<usize>,
    crop: Option<[f64; 4]>,
    graphics: &[std::ops::Range<usize>],
    cut_starts: &BTreeSet<usize>,
    scopes: &SavedScopes,
    last: usize,
) -> CropPlan {
    let mut plan = CropPlan::default();
    let Some(crop) = crop else { return plan };
    for range in graphics.iter().filter(|range| cut_starts.contains(&range.start)) {
        if closes_own_scope(ops, range) {
            plan.in_scope_starts.insert(range.start);
            plan.starts.insert(range.start, crop);
            plan.in_scope_ranges.push(range.clone());
        } else {
            let enclosing = scopes
                .parents
                .keys()
                .copied()
                .filter(|&q| q < range.start && scopes.ends.get(&q).is_some_and(|end| *end >= range.end.saturating_sub(1)))
                .max();
            let reuse = enclosing.is_some_and(|q| {
                let end = scopes.ends.get(&q).copied().unwrap_or(last.saturating_add(1));
                !keep.range(q + 1..end).any(|i| !range.contains(i))
            });
            plan.starts.insert(range.start, crop);
            if reuse {
                plan.reused_starts.insert(range.start);
            } else {
                plan.ends.insert(range.end);
            }
            plan.wrapped_ranges.push(range.clone());
        }
    }
    plan
}

/// Where each text object (`BT`) ends (`ET`).
fn text_object_ends(ops: &[Op]) -> BTreeMap<usize, usize> {
    let mut ends = BTreeMap::new();
    let mut starts = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if op.is("BT") {
            starts.push(i);
        } else if op.is("ET")
            && let Some(start) = starts.pop()
        {
            ends.insert(start, i);
        }
    }
    ends
}

/// The operator after the `cm`s that follow the `q` at `q_index`, when the crop is representable
/// under the transform they build and not under the current one.
fn crop_deferral(ops: &[Op], q_index: usize, last: usize, ctm: Matrix, ctm_ok: bool, crop: [f64; 4]) -> Option<usize> {
    let (mut scan_ctm, mut scan_ok) = (ctm, ctm_ok);
    let mut at = q_index + 1;
    while at <= last
        && let Some(next) = ops.get(at)
        && next.is("cm")
        && let Some(m) = next.nums::<6>()
    {
        scan_ctm = Matrix(m).then(&scan_ctm);
        scan_ok &= scan_ctm.0.iter().all(|v| v.is_finite());
        at += 1;
    }
    (at <= last && crop_representable(scan_ctm, scan_ok, crop)).then_some(at)
}

/// The path being built, with the transforms held back until it is painted.
#[derive(Default)]
struct PathState {
    /// The path operators with the transform each was constructed under.
    path: Vec<(Op, Option<Matrix>)>,
    /// Whether a clip operator is among them.
    clips: bool,
    /// Singular transforms that followed the path.
    deferred_cms: Vec<Op>,
    /// The transform the path was built under, when `deferred_cms` holds some.
    base_ctm: Option<(Matrix, bool)>,
}

impl PathState {
    /// Emit the held-back transforms, before the operators that follow use the current CTM.
    fn flush_deferred(&mut self, out: &mut Vec<Op>) {
        if !self.deferred_cms.is_empty() {
            out.append(&mut self.deferred_cms);
            self.base_ctm = None;
        }
    }
}

/// A path ready to be painted, with the transforms wrapped around it.
struct PaintedPath {
    prefix: Vec<Op>,
    emitted: Vec<Op>,
    suffix: Vec<Op>,
    /// The transform the path was emitted under, when known.
    clip_ctm: Option<Matrix>,
}

/// A clip that outlives the crop wrapper of its graphic, replayed after the wrapper closes.
struct SurvivingClip {
    prefix: Vec<Op>,
    path: Vec<Op>,
    suffix: Vec<Op>,
    ctm: Option<Matrix>,
    depth: usize,
}

/// A singular base has no inverse to normalize the path into. Replay the interleaved
/// construction transforms in place and finish with the remaining deferred ones, so the
/// paint-time CTM stays unchanged.
fn path_with_singular_base(path: &[(Op, Option<Matrix>)], base: Matrix, deferred_cms: &mut Vec<Op>) -> Vec<Op> {
    let mut emitted = Vec::with_capacity(path.len());
    let mut current = base;
    let mut deferred = std::mem::take(deferred_cms).into_iter();
    for (op, from) in path {
        if let Some(from) = from
            && from.0 != current.0
        {
            for cm in deferred.by_ref() {
                if let Some(m) = cm.nums::<6>() {
                    current = Matrix(m).then(&current);
                }
                emitted.push(cm);
                if current.0 == from.0 {
                    break;
                }
            }
        }
        emitted.push(op.clone());
    }
    emitted.extend(deferred);
    emitted
}

/// A construction transform to emit a path under, with the transforms to and from the CTM it
/// must be painted under.
struct ConstructionFallback {
    ctm: Matrix,
    to_clip: Matrix,
    back: Matrix,
    changed: Vec<Op>,
}

/// A construction CTM the path can be emitted under when `ctm` is not representable at the operator.
fn construction_fallback(path: &[(Op, Option<Matrix>)], ctm: Matrix, ctm_ok: bool) -> Option<ConstructionFallback> {
    let inverse = ctm_ok.then(|| ctm.invert()).flatten()?;
    let within = |m: &Matrix| m.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_CONTENT_COORDINATE);
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    // Latest construction transform first: the reported fallback usually
    // matches the transform nearest the path.
    for clip_ctm in path.iter().rev().filter_map(|(_, from)| *from) {
        if seen.insert(clip_ctm.0.map(f64::to_bits)) {
            candidates.push(clip_ctm);
        }
    }
    let mut work = 0usize;
    for clip_ctm in candidates {
        if work >= MAX_FALLBACK_PATH_WORK {
            break;
        }
        work = work.saturating_add(path.len());
        let Ok(changed) = path_in_ctm(path, Some(clip_ctm)) else { continue };
        let to_clip = clip_ctm.then(&inverse);
        let Some(back) = to_clip.invert() else { continue };
        if within(&to_clip) && within(&back) {
            return Some(ConstructionFallback { ctm: clip_ctm, to_clip, back, changed });
        }
    }
    None
}

/// The buffered path of the painting operator `op`, in the coordinates it is painted under.
fn painted_path(state: &mut PathState, ctm: Matrix, ctm_ok: bool, kept: bool, op: &Op) -> Result<PaintedPath, EditError> {
    let mut painted = PaintedPath { prefix: Vec::new(), emitted: Vec::new(), suffix: Vec::new(), clip_ctm: None };
    if !state.deferred_cms.is_empty() {
        let Some((base, base_ok)) = state.base_ctm.take() else {
            return Err(EditError::Invalid("the copied objects can't be converted to the page coordinates".into()));
        };
        painted.clip_ctm = base_ok.then_some(base);
        painted.emitted = if base_ok && base.invert().is_none() {
            path_with_singular_base(&state.path, base, &mut state.deferred_cms)
        } else {
            path_in_ctm(&state.path, base_ok.then_some(base))?
        };
        return Ok(painted);
    }
    match path_in_ctm(&state.path, ctm_ok.then_some(ctm)) {
        Ok(emitted) => {
            painted.clip_ctm = ctm_ok.then_some(ctm);
            painted.emitted = emitted;
        }
        Err(err) if (state.clips && !kept) || (kept && matches!(op.op.as_slice(), b"f" | b"F" | b"f*")) => {
            // An active clip or selected fill made under a transform that is not
            // representable at the operator: emit the path under a construction CTM
            // that is, then restore the required CTM without closing the saved state
            // (a `Q` would remove the clip). Strokes keep the required CTM so their
            // line width is unchanged.
            let Some(fallback) = construction_fallback(&state.path, ctm, ctm_ok) else { return Err(err) };
            painted.clip_ctm = Some(fallback.ctm);
            painted.prefix.push(Op::new("cm", fallback.to_clip.0.map(Object::Real).to_vec()));
            painted.suffix.push(Op::new("cm", fallback.back.0.map(Object::Real).to_vec()));
            painted.emitted = fallback.changed;
        }
        Err(err) => return Err(err),
    }
    Ok(painted)
}

/// Where the glyphs of the clipping text shown inside a text object stop clipping: the end of the
/// innermost scope that encloses the show, or, when the text object ends after that scope, of the
/// innermost scope that encloses its `ET`.
fn text_clip_end(scopes: &SavedScopes, open: &[usize], last: usize, text_end: Option<usize>) -> usize {
    let scope_end = scopes.innermost_end(open, last);
    match text_end {
        Some(et) if et > scope_end => {
            scopes.ends.iter().rfind(|(q, end)| **q < et && **end >= et).map_or_else(|| last.saturating_add(1), |(_, end)| *end)
        }
        _ => scope_end,
    }
}

/// Replay the clips that outlive the crop wrapper that has just closed, at the graphics-state
/// depth they were made at, under the transform the wrapper was opened under.
fn reopen_surviving_clips(out: &mut Vec<Op>, surviving: Vec<SurvivingClip>, depth: usize, current: Option<Matrix>) {
    for clip in surviving {
        if clip.depth != depth {
            continue;
        }
        let (prefix, suffix) = match (clip.ctm, current) {
            (Some(target), Some(from)) if target.0 != from.0 => {
                let Some(inverse) = from.invert() else { continue };
                let to_clip = target.then(&inverse);
                let Some(back) = to_clip.invert() else { continue };
                (vec![Op::new("cm", to_clip.0.map(Object::Real).to_vec())], vec![Op::new("cm", back.0.map(Object::Real).to_vec())])
            }
            (Some(_), Some(_)) => (Vec::new(), Vec::new()),
            _ => (clip.prefix, clip.suffix),
        };
        out.extend(prefix);
        out.extend(clip.path);
        out.push(Op::new("n", Vec::new()));
        out.extend(suffix);
    }
}

/// `"` sets the spacing for what follows, shown or not.
fn push_show_spacing(out: &mut Vec<Op>, op: &Op) {
    if !op.is("\"") {
        return;
    }
    for (name, value) in ["Tw", "Tc"].into_iter().zip(op.operands.iter().take(2)) {
        if value.as_f64().is_some() {
            out.push(Op::new(name, vec![value.clone()]));
        }
    }
}

/// The current transform after the `cm` operator `op`, and whether it is still usable.
fn concat_ctm(op: &Op, ctm: Matrix, ctm_ok: bool) -> (Matrix, bool) {
    match op.nums::<6>() {
        Some(m) if m.iter().all(|v| v.is_finite()) => {
            let next = Matrix(m).then(&ctm);
            (next, ctm_ok && next.0.iter().all(|v| v.is_finite()))
        }
        _ => (ctm, false),
    }
}

/// The page's operators up to the last of `keep`, painting only `keep` (see the module docs).
/// `shows`: where each text-showing operator starts ([`crate::text::show_starts`]).
fn replay(
    ops: &[Op],
    keep: &BTreeSet<usize>,
    shows: &HashMap<usize, (Matrix, i64)>,
    crop: Option<[f64; 4]>,
    graphics: &[std::ops::Range<usize>],
    cut_starts: &BTreeSet<usize>,
) -> Result<Vec<Op>, EditError> {
    let Some(&last) = keep.last() else { return Err(EditError::Invalid("the selected objects draw nothing to copy".into())) };
    let scopes = saved_scopes(ops);
    let state_only_scopes = state_only_scopes(&scopes, graphics, last);
    let crops = crop_plan(ops, keep, crop, graphics, cut_starts, &scopes, last);
    let text_ends = text_object_ends(ops);
    let mut out = Vec::new();
    let (mut depth, mut crop_open, mut in_text) = (0usize, 0, false);
    let mut text_start = None;
    let mut paths = PathState::default();
    let mut matrix_stack = Vec::new();
    let mut scope_starts: Vec<usize> = Vec::new();
    let mut ctm = Matrix::IDENTITY;
    let mut ctm_ok = true;
    let mut surviving_clips: Vec<SurvivingClip> = Vec::new();
    let mut crop_open_ctms: Vec<(Matrix, bool)> = Vec::new();
    let mut deferred_crops: BTreeMap<usize, [f64; 4]> = BTreeMap::new();
    let mut state_log: Vec<(usize, Op)> = Vec::new();
    let mut logging = false;
    for (i, op) in ops.iter().enumerate().take(last.saturating_add(1)) {
        let kept = keep.contains(&i);
        if let Some(crop) = deferred_crops.remove(&i) {
            push_crop(&mut out, ctm, ctm_ok, crop)?;
        }
        if let Some(&crop) = crops.starts.get(&i)
            && !crops.in_scope_starts.contains(&i)
        {
            if crops.reused_starts.contains(&i) {
                push_crop(&mut out, ctm, ctm_ok, crop)?;
            } else {
                if depth.saturating_add(crop_open) >= MAX_NESTING {
                    return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
                }
                out.push(Op::new("q", Vec::new()));
                crop_open_ctms.push((ctm, ctm_ok));
                push_crop(&mut out, ctm, ctm_ok, crop)?;
                crop_open += 1;
                state_log.clear();
                logging = true;
            }
        }
        match op.op.as_slice() {
            b"q" => {
                paths.flush_deferred(&mut out);
                if depth >= MAX_NESTING {
                    return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
                }
                depth += 1;
                matrix_stack.push((ctm, ctm_ok));
                scope_starts.push(i);
                out.push(op.clone());
                if let Some(&crop) = crops.starts.get(&i)
                    && crops.in_scope_starts.contains(&i)
                {
                    if !crop_representable(ctm, ctm_ok, crop)
                        && let Some(at) = crop_deferral(ops, i, last, ctm, ctm_ok, crop)
                    {
                        deferred_crops.insert(at, crop);
                    } else {
                        push_crop(&mut out, ctm, ctm_ok, crop)?;
                    }
                }
                if state_only_scopes.contains(&i) && !in_text {
                    out.push(Op::new("BT", Vec::new()));
                    out.push(Op::new("ET", Vec::new()));
                }
            }
            // An unmatched `Q` restores nothing; the renderer ignores it too.
            b"Q" if depth > 0 => {
                paths.flush_deferred(&mut out);
                depth -= 1;
                scope_starts.pop();
                (ctm, ctm_ok) = matrix_stack.pop().unwrap_or((Matrix::IDENTITY, true));
                out.push(op.clone());
            }
            b"BT" if !in_text => {
                in_text = true;
                text_start = Some(i);
                out.push(op.clone());
            }
            b"ET" if in_text => {
                in_text = false;
                text_start = None;
                out.push(op.clone());
            }
            b"Q" | b"BT" | b"ET" => {}
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => paths.path.push((op.clone(), ctm_ok.then_some(ctm))),
            b"W" | b"W*" => {
                paths.clips = true;
                paths.path.push((op.clone(), None));
            }
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                let scope_end = scopes.innermost_end(&scope_starts, last);
                let clip_needed = (kept && !op.is("n")) || (paths.clips && keep.range(i.saturating_add(1)..scope_end).next().is_some());
                if clip_needed {
                    let use_deferred = !paths.deferred_cms.is_empty();
                    let mut painted = painted_path(&mut paths, ctm, ctm_ok, kept, op)?;
                    // A clip set by copied artwork may outlive the graphic's crop wrapper: replay
                    // it again after the wrapper when its original graphics-state scope still holds.
                    if kept
                        && paths.clips
                        && !crops.in_scope_ranges.iter().any(|r| r.contains(&i))
                        && crops.wrapped_ranges.iter().any(|r| r.contains(&i) && !crops.reused_starts.contains(&r.start))
                    {
                        surviving_clips.push(SurvivingClip {
                            prefix: painted.prefix.clone(),
                            path: painted.emitted.clone(),
                            suffix: painted.suffix.clone(),
                            ctm: painted.clip_ctm,
                            depth,
                        });
                    }
                    out.append(&mut painted.prefix);
                    out.append(&mut painted.emitted);
                    if use_deferred {
                        out.append(&mut paths.deferred_cms);
                    }
                    out.push(if kept { op.clone() } else { Op::new("n", Vec::new()) });
                    out.append(&mut painted.suffix);
                } else {
                    // The discarded path no longer holds the transform it was built under: replay
                    // the deferred `cm`s before the operators that follow use the current CTM.
                    paths.flush_deferred(&mut out);
                }
                paths.path.clear();
                paths.clips = false;
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                push_show_spacing(&mut out, op);
                match shows.get(&i) {
                    Some((tm, _)) if kept => {
                        out.push(Op::new("Tm", tm.0.map(Object::Real).to_vec()));
                        out.push(if op.is("TJ") { op.clone() } else { Op::new("Tj", op.operands.last().cloned().into_iter().collect()) });
                    }
                    // Its glyphs clip what follows, which leaving them out would not. A clip in a
                    // scope closed before the selected content has already been restored at `Q`.
                    // When `ET` comes after the innermost `Q`, the pending glyphs still clip in
                    // the innermost scope that encloses `ET` until that scope ends.
                    Some((_, mode)) if *mode >= 4 => {
                        let text_end = if in_text { text_start.and_then(|start| text_ends.get(&start).copied()) } else { None };
                        let scope_end = text_clip_end(&scopes, &scope_starts, last, text_end);
                        if keep.range(i.saturating_add(1)..scope_end).next().is_some() {
                            return Err(EditError::Invalid(
                                "text used as a clipping path is drawn before the selected objects, so they can't be copied".into(),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            // Each copied show sets its own text matrix; `TD` also sets the leading.
            b"TD" => {
                if let Some([_, y]) = op.nums::<2>() {
                    out.push(Op::new("TL", vec![Object::Real(-y)]));
                }
            }
            b"Td" | b"Tm" | b"T*" | b"BDC" | b"BMC" | b"EMC" | b"MP" | b"DP" => {}
            b"cm" => {
                let (previous, previous_ok) = (ctm, ctm_ok);
                (ctm, ctm_ok) = concat_ctm(op, ctm, ctm_ok);
                if logging && state_operator(&op.op) {
                    state_log.push((depth, op.clone()));
                }
                // A path already constructed keeps its construction-time geometry. Hold a
                // singular transform that follows it until the path is emitted and painted, so
                // the path is drawn under the transform that was active when it was built.
                if !paths.path.is_empty() && (!paths.deferred_cms.is_empty() || (ctm_ok && ctm.invert().is_none())) {
                    if paths.base_ctm.is_none() {
                        paths.base_ctm = Some((previous, previous_ok));
                    }
                    paths.deferred_cms.push(op.clone());
                } else {
                    out.push(op.clone());
                }
            }
            b"Do" | b"sh" | b"BI" => {
                if kept {
                    paths.flush_deferred(&mut out);
                    out.push(op.clone());
                }
            }
            _ => {
                if logging && state_operator(&op.op) {
                    state_log.push((depth, op.clone()));
                }
                out.push(op.clone());
            }
        }
        if crops.ends.contains(&(i + 1)) {
            out.push(Op::new("Q", Vec::new()));
            crop_open = crop_open.saturating_sub(1);
            let (before_ctm, before_ok) = crop_open_ctms.pop().unwrap_or((Matrix::IDENTITY, false));
            let persisted: Vec<Op> = if logging { state_log.drain(..).filter(|(d, _)| *d == depth).map(|(_, op)| op).collect() } else { Vec::new() };
            logging = false;
            reopen_surviving_clips(&mut out, std::mem::take(&mut surviving_clips), depth, before_ok.then_some(before_ctm));
            out.extend(persisted);
        }
    }
    if in_text {
        out.push(Op::new("ET", Vec::new()));
    }
    out.extend(std::iter::repeat_with(|| Op::new("Q", Vec::new())).take(depth));
    Ok(out)
}

/// The entries of the page's resources `res` that `ops` name, and the default colour spaces,
/// which remap the device colours they paint (ISO 32000-2 §8.6.5.6).
fn used_resources(doc: &Document, res: &Dict, ops: &[Op]) -> Dict {
    let mut used: BTreeMap<&[u8], BTreeSet<&[u8]>> = BTreeMap::new();
    for op in ops {
        if let Ok(Some((cat, i))) = resource_operand(op)
            && let Some(Object::Name(name)) = op.operands.get(i)
        {
            used.entry(cat).or_default().insert(name.as_slice());
        }
    }
    let mut out = Dict::new();
    for cat in CATEGORIES {
        let Some(all) = res.get(cat).map(|d| doc.resolve(d)).and_then(|d| d.as_dict().cloned()) else { continue };
        let mut mine = Dict::new();
        for (key, value) in all.iter() {
            if used.get(cat).is_some_and(|u| u.contains(key.as_slice())) || (cat == b"ColorSpace" && DEFAULT_SPACES.contains(&key.as_slice())) {
                mine.set(key.clone(), value.clone());
            }
        }
        if !mine.is_empty() {
            out.set(cat.to_vec(), Object::Dict(mine));
        }
    }
    out
}

/// Paste `copied` on top of `page`, moved by `offset` (user space), as one change: its content
/// and the page's resources merged with its own. Its resources must be this document's.
pub fn paste_objects(doc: &mut Document, page: usize, copied: &CopiedObjects, offset: [f64; 2]) -> Result<(), EditError> {
    paste_objects_with_layers(doc, page, copied, offset, &[])
}

/// [`paste_objects`] resolving graphics with the same layer visibility as the listing.
pub fn paste_objects_with_layers(
    doc: &mut Document,
    page: usize,
    copied: &CopiedObjects,
    offset: [f64; 2],
    layers: &[(ObjRef, bool)],
) -> Result<(), EditError> {
    let r = copied.rect;
    if !offset.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE)
        || !valid_rect([r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]])
    {
        return Err(EditError::Invalid("the paste position is out of range".into()));
    }
    let p = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?;
    crate::check_on_top(doc, &p)?;
    // Whether the page's graphics are listed now; a paste must not push them out of the inventory,
    // nor add graphics to a page that already omits them (they could never be selected).
    let before_inventory = object_inventory_with_layers(doc, page, layers);
    let listed = before_inventory.as_ref().is_ok_and(|inventory| !inventory.graphics_omitted);
    let has_graphics = copied.objects.iter().any(|o| o.target.kind == ObjectKind::Graphic);
    if has_graphics && before_inventory.as_ref().is_ok_and(|inventory| inventory.graphics_omitted) {
        return Err(EditError::Invalid("this page's vector graphics can't be listed as objects, so the copied graphics can't be pasted here".into()));
    }
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut xobjects = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
    let name = (1..=xobjects.len().saturating_add(1))
        .map(|n| format!("PCPaste{n}").into_bytes())
        .find(|n| xobjects.get(n).is_none())
        .ok_or_else(|| EditError::Invalid("the page has too many resources".into()))?;
    // The copy as Form artwork, to draw inline as Ungroup does: its resources merge into the
    // page's, and patterns move with it. The form itself is never added to the document.
    let number = |v: f64| Object::Real(v);
    let mut form = Dict::new();
    form.set(b"Type".to_vec(), Object::name("XObject"));
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    // Nothing of the copy is clipped: its glyphs and strokes may reach past its objects' boxes.
    form.set(b"BBox".to_vec(), Object::Array([-MAX_COORDINATE, -MAX_COORDINATE, MAX_COORDINATE, MAX_COORDINATE].map(number).to_vec()));
    form.set(b"Matrix".to_vec(), Object::Array(Matrix::translate(offset[0], offset[1]).0.map(number).to_vec()));
    form.set(b"Resources".to_vec(), Object::Dict(copied.resources.clone()));
    xobjects.set(name.clone(), Object::Stream(Stream::from_raw(form, copied.content.clone())));
    let mut with_copy = res;
    with_copy.set(b"XObject".to_vec(), Object::Dict(xobjects));
    let space = page_blend_space(doc, &p.dict);
    // Drawn by a `Do` of its own: not translucent, and in no path or text object.
    let draw = [Op::new("Do", vec![Object::Name(name.clone())])];
    let mut budget = pdfcraft_cos::DecodeBudget::new(MAX_FORM_BYTES, 0);
    let Ungrouped { ops, resources: mut merged, patterns, .. } =
        ungroup_ops(doc, &with_copy, &draw, 0, space.as_ref(), Matrix::translate(offset[0], offset[1]), &mut budget).map_err(|r| match r.error {
            EditError::Invalid(why) => {
                EditError::Invalid(why.replacen("this artwork can't be ungrouped", "the copied objects can't be pasted here", 1))
            }
            other => other,
        })?;
    let mut work = doc.clone();
    if let Some(mut x) = merged.get(b"XObject").and_then(Object::as_dict).cloned() {
        x.remove(&name);
        merged.set(b"XObject".to_vec(), Object::Dict(x));
    }
    if !patterns.is_empty() {
        let mut table = merged.get(b"Pattern").map(|x| work.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
        for (key, pattern) in patterns {
            table.set(key, Object::Ref(work.add(pattern)));
        }
        merged.set(b"Pattern".to_vec(), Object::Dict(table));
    }
    work.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(merged)))?;
    crate::place_tagged(&mut work, &p, "Pasted", serialize_ops(&ops), false)?;
    // Keep the page's objects selectable together, as a move does: a paste that would leave the
    // page's graphics out of the inventory is refused.
    let after = object_inventory_with_layers(&work, page, layers)?;
    if listed && after.graphics_omitted {
        return Err(EditError::Invalid("after this paste the page's graphics could no longer be listed as objects".into()));
    }
    if listed
        && let Ok(before) = &before_inventory
        && copied.objects.iter().any(|o| o.target.kind == ObjectKind::Graphic)
    {
        let loss =
            super::pasted_graphics_loss_objects(&before.objects, &after.objects, &copied.objects, offset, Some(p.crop(doc)), copied.source_crop);
        if loss.selection > loss.placement || loss.member_loss > 0 {
            return Err(EditError::Invalid("a pasted graphic would be classified as page background and could not be selected".into()));
        }
    }
    *doc = work;
    Ok(())
}

#[cfg(test)]
#[path = "clip_tests.rs"]
mod tests;
