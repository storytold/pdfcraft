//! Restack a page object: bring it to the front, raise or lower it one level, or send it to the
//! back.
//!
//! A PDF paints its content in stream order, so an object's level is where its own drawing
//! operators sit. Restacking takes the operators of one object — a paragraph, an image or Form,
//! or an added item — out of their place and draws them again at the
//! new level:
//!
//! * a paragraph, image or graphic painted inside a `q … Q` scope (or the `BT … ET` text object
//!   of a paragraph) that holds nothing else moves as a whole, so its clip box and nested state
//!   travel with it;
//! * content painted in a scope shared with other objects moves its own operators, wrapped in
//!   `q`, the paint state it inherited and a `cm` that restores its page-space transform at the
//!   new level, then `Q`, so nothing else on the page changes;
//! * an added item is one content stream with its own `/PCAdded` parameters, so its stream entry
//!   moves whole (with `q cm … Q` around it) and stays editable.
//!
//! The page's other content is copied byte for byte, in the same order: only the moved drawing
//! changes place. Every edit is refused as a whole when the object shares its drawing with
//! content that would have to move with it, or when the level can't be expressed (for example
//! text whose `BT … ET` holds another paragraph).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::rc::Rc;

use pdfcraft_content::{Matrix, Op, Pieces, serialize_ops};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::EditError;
use crate::objects::{ObjectKind, ObjectTarget};
use crate::text::{Read, content_streams, drawn_before_damage, selectable_paragraphs};

/// The most operators a page may have for restacking.
const MAX_OPERATIONS: usize = 100_000;
/// The deepest `q`, `BT` and marked-content nesting one page may have.
const MAX_SCOPES: usize = 4_096;
/// The most gs operators a moved object restates.
const MAX_RESTATED: usize = 256;
/// The most clips, and clip path operators, a moved object is drawn under again.
const MAX_CLIPS: usize = 256;
const MAX_CLIP_OPS: usize = 4_096;
/// The most inherited operator bytes a restack may replay for moved objects.
pub(crate) const MAX_REPLAY_BYTES: usize = 8 * 1024 * 1024;
/// The most operator ranges one object may move as.
const MAX_RANGES: usize = 1_000;
const MAX_COORDINATE: f64 = 1e12;

/// Where an object goes in the page's painting order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restack {
    /// Above every other object on the page.
    Front,
    /// One level up, above the object painted just after it.
    Forward,
    /// One level down, below the object painted just before it.
    Backward,
    /// Below every other object on the page (but above a background or watermark already there).
    Back,
}

/// What one object's level consists of.
#[derive(Clone, Debug)]
enum Unit {
    /// Balanced operator ranges in the page's streams joined, each one a whole `q … Q` scope,
    /// `BT … ET` text object or self-contained paint.
    Ops(Vec<Range<usize>>),
    /// One `/Contents` entry drawn by its own stream (an added item).
    Entry(usize),
    /// The object's drawing is the whole page: there is no other level to move it to.
    Only,
    /// The object can't be restacked (its text shares a `BT … ET` with other text, say); the
    /// other objects around it still can. The level keeps the bounds of its own operators.
    Blocked(String),
}

#[derive(Clone, Debug)]
struct Level {
    target: ObjectTarget,
    /// Whether `target` names a selectable object; synthetic neighbors use a placeholder target.
    selectable: bool,
    /// The first and last operator (end exclusive) the level occupies.
    first: usize,
    end: usize,
    unit: Unit,
    /// Paint operators that belong to this level, even when another object's paint lies inside
    /// its bounds or the level is blocked.
    paints: Vec<usize>,
}

/// Whether `op` puts paint on the page, as opposed to setting state or building a path.
fn is_paint(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"Do" | b"sh" | b"BI" | b"Tj" | b"TJ" | b"'" | b"\"")
}

/// Whether `data` is the opening replay stream restack writes: `q` and graphics-state,
/// clip-path and paint-state operators only, with no painting operator. When a kept path is
/// already open, an opener that touches the current path would consume it and must not be
/// treated as removable. Generated clip replay is still allowed when no path is open.
pub(crate) fn replay_opening_valid(data: &[u8], incoming_path: bool) -> bool {
    if in_comment_before(data, data.len()) {
        return false;
    }
    fn state_op(op: &Op) -> bool {
        matches!(
            op.op.as_slice(),
            b"cm"
                | b"gs"
                | b"m"
                | b"l"
                | b"c"
                | b"v"
                | b"y"
                | b"h"
                | b"re"
                | b"W"
                | b"W*"
                | b"n"
                | b"CS"
                | b"cs"
                | b"G"
                | b"g"
                | b"RG"
                | b"rg"
                | b"K"
                | b"k"
                | b"SC"
                | b"sc"
                | b"SCN"
                | b"scn"
                | b"w"
                | b"J"
                | b"j"
                | b"M"
                | b"d"
                | b"ri"
                | b"i"
                | b"Tf"
                | b"Tc"
                | b"Tw"
                | b"Tz"
                | b"TL"
                | b"Ts"
                | b"Tr"
        )
    }
    let pieces = Pieces::join(&[data]);
    let parsed = pieces.parse();
    if parsed.skipped > 0 {
        return false;
    }
    let ops = parsed.ops;
    let mut ops = ops.iter();
    if !ops.next().is_some_and(|op| op.is("q")) {
        return false;
    }
    let mut path_open = false;
    for op in ops {
        if !state_op(op) {
            return false;
        }
        if incoming_path && matches!(op.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" | b"n") {
            return false;
        }
        match op.op.as_slice() {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => path_open = true,
            b"n" => path_open = false,
            b"W" | b"W*" if !path_open => return false,
            _ => {}
        }
    }
    !path_open
}

/// Whether `data` is the closing replay stream restack writes: a lone `Q`.
pub(crate) fn replay_closing_valid(data: &[u8]) -> bool {
    data.iter().copied().filter(|b| !b.is_ascii_whitespace()).eq(b"Q".iter().copied())
}

/// Whether a path is open before each content entry, across the joined page stream.
pub(crate) fn entry_path_open(ops: &[Op], pieces: &Pieces, entry_count: usize) -> Vec<bool> {
    let mut entry_path_open = vec![false; entry_count];
    let Some(last) = entry_count.checked_sub(1) else { return entry_path_open };
    let mut path_open = false;
    let mut next_entry = 0usize;
    for op in ops {
        let e = pieces.pieces_of(op).0.min(last);
        while next_entry <= e && next_entry < entry_count {
            entry_path_open[next_entry] = path_open;
            next_entry += 1;
        }
        match op.op.as_slice() {
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => path_open = true,
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => path_open = false,
            _ => {}
        }
    }
    while next_entry < entry_count {
        entry_path_open[next_entry] = path_open;
        next_entry += 1;
    }
    entry_path_open
}

/// The start of the outermost compatibility section (`BX ... EX`) that is open at `pos`, if any.
fn compat_section_before(ops: &[Op], pos: usize) -> Option<usize> {
    let mut open = Vec::new();
    for (i, op) in ops.iter().take(pos.min(ops.len())).enumerate() {
        if op.is("BX") {
            open.push(i);
        } else if op.is("EX") {
            open.pop();
        }
    }
    open.first().copied()
}

/// The first operator index after the compatibility section (`BX ... EX`) that contains `pos`,
/// or `pos` itself when it is outside every section.
fn past_compat_section(ops: &[Op], pos: usize) -> usize {
    let mut open = 0usize;
    for op in ops.iter().take(pos.min(ops.len())) {
        if op.is("BX") {
            open += 1;
        } else if op.is("EX") {
            open = open.saturating_sub(1);
        }
    }
    if open == 0 {
        return pos;
    }
    for (i, op) in ops.iter().enumerate().skip(pos) {
        if op.is("BX") {
            open += 1;
        } else if op.is("EX") {
            open = open.saturating_sub(1);
            if open == 0 {
                return i + 1;
            }
        }
    }
    ops.len()
}

/// What a content entry is as a replay wrapper: its owner, the occurrence of the owner it wraps
/// (when known), and whether it opens and whether it closes the replay.
pub(crate) type ReplayWrapper = Option<(pdfcraft_cos::ObjRef, Option<usize>, bool, bool)>;

/// Resolve the content-entry occurrence a replay wrapper at `pos` belongs to. The saved occurrence
/// is trusted only while the wrapper is paired with the opposite wrapper around that occurrence;
/// with repeated references, a stale occurrence is recovered only when one verified pair surrounds
/// a single occurrence.
pub(crate) fn replay_owner_at(entries: &[Option<pdfcraft_cos::ObjRef>], wrappers: &[ReplayWrapper], pos: usize) -> Option<usize> {
    let (owner, _, opening, closing) = wrappers.get(pos).copied().flatten()?;
    let occurrence = if opening && !closing {
        pos.checked_add(1)?
    } else if closing && !opening {
        pos.checked_sub(1)?
    } else {
        return None;
    };
    if entries.get(occurrence).copied().flatten() != Some(owner) {
        return None;
    }
    let (open, close) = if opening { (pos, pos.checked_add(2)?) } else { (pos.checked_sub(2)?, pos) };
    if open >= wrappers.len() || close >= wrappers.len() {
        return None;
    }
    if !wrappers[open].is_some_and(|(o, _, opening, _)| o == owner && opening) {
        return None;
    }
    if !wrappers[close].is_some_and(|(o, _, _, closing)| o == owner && closing) {
        return None;
    }
    Some(occurrence)
}

/// Entry starts and joined scope analysis, computed once and reused for every replay wrapper
/// pair considered on the same joined content.
pub(crate) struct JoinedReplay<'a> {
    ops: &'a [Op],
    starts: Vec<Option<usize>>,
    scopes: Option<Scopes>,
}

impl<'a> JoinedReplay<'a> {
    pub(crate) fn new(ops: &'a [Op], pieces: &Pieces, entries: usize) -> Self {
        let mut starts = vec![None; entries];
        for (i, op) in ops.iter().enumerate() {
            let entry = pieces.pieces_of(op).0;
            if let Some(slot) = starts.get_mut(entry) {
                slot.get_or_insert(i);
            }
        }
        Self { ops, starts, scopes: Scopes::new(ops, &BTreeSet::new(), MAX_SCOPES).ok() }
    }

    /// Whether the replay wrappers at `open` and `close` execute as one matched `q`/`Q`
    /// graphics scope in the joined content, so removing them leaves retained content's state
    /// intact.
    pub(crate) fn pair_is_joined(&self, open: usize, close: usize) -> bool {
        if open >= close || close >= self.starts.len() {
            return false;
        }
        let (Some(q), Some(end)) = (self.starts.get(open).copied().flatten(), self.starts.get(close).copied().flatten()) else { return false };
        if q >= end || !self.ops.get(q).is_some_and(|op| op.is("q")) || !self.ops.get(end).is_some_and(|op| op.is("Q")) {
            return false;
        }
        let Some(scopes) = self.scopes.as_ref() else { return false };
        let Some(scope) = scopes.of.get(q).copied().flatten() else { return false };
        scopes.of.get(end).copied().flatten() == Some(scope) && scopes.list.get(scope).is_some_and(|s| s.closed && s.start == q && s.end == end + 1)
    }
}

/// Whether the replay wrappers at `open` and `close` execute as one matched `q`/`Q` graphics
/// scope in the joined content, so removing them leaves retained content's state intact.
pub(crate) fn replay_pair_joined(ops: &[Op], pieces: &Pieces, entries: usize, open: usize, close: usize) -> bool {
    JoinedReplay::new(ops, pieces, entries).pair_is_joined(open, close)
}

/// Whether `op` builds or consumes the current path.
fn is_path_op(op: &Op) -> bool {
    matches!(
        op.op.as_slice(),
        b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n"
    )
}

/// A balanced enclosing scope: a `q … Q` or a `BT … ET` text object.
#[derive(Clone, Debug)]
struct Scope {
    start: usize,
    end: usize,
    parent: Option<usize>,
    closed: bool,
}

/// A marked-content sequence: `BMC` or `BDC` up to its `EMC`.
#[derive(Clone, Debug)]
struct Marked {
    start: usize,
    end: usize,
    parent: Option<usize>,
    closed: bool,
    /// An optional-content sequence (`/OC … BDC`): splitting it changes what a viewer hides.
    oc: bool,
    /// A structure-bearing or artifact sequence (`/Figure << /MCID … >> BDC`, `/Artifact BMC`):
    /// moving part of it would detach that artwork from its structure element or tag.
    structure: bool,
}

/// Whether each marked range closes every `q` and `BT` it opens, and closes none it did not open.
fn marked_balances(ops: &[Op], marked: &[Marked]) -> Vec<bool> {
    let n = ops.len();
    let mut q = vec![0i32; n + 1];
    let mut text = vec![0i32; n + 1];
    for (i, op) in ops.iter().enumerate() {
        q[i + 1] = q[i]
            + match op.op.as_slice() {
                b"q" => 1,
                b"Q" => -1,
                _ => 0,
            };
        text[i + 1] = text[i]
            + match op.op.as_slice() {
                b"BT" => 1,
                b"ET" => -1,
                _ => 0,
            };
    }
    let size = (n + 1).next_power_of_two();
    let mut q_min = vec![i32::MAX; 2 * size];
    let mut text_min = vec![i32::MAX; 2 * size];
    q_min[size..=size + n].copy_from_slice(&q[..=n]);
    text_min[size..=size + n].copy_from_slice(&text[..=n]);
    for i in (1..size).rev() {
        q_min[i] = q_min[2 * i].min(q_min[2 * i + 1]);
        text_min[i] = text_min[2 * i].min(text_min[2 * i + 1]);
    }
    let range_min = |tree: &[i32], l: usize, r: usize| {
        let (mut l, mut r, mut out) = (l + size, r + size, i32::MAX);
        while l < r {
            if l & 1 == 1 {
                out = out.min(tree[l]);
                l += 1;
            }
            if r & 1 == 1 {
                r -= 1;
                out = out.min(tree[r]);
            }
            l /= 2;
            r /= 2;
        }
        out
    };
    marked
        .iter()
        .map(|m| {
            if !m.closed || m.end > n || m.end < m.start {
                return false;
            }
            let (s, e) = (m.start, m.end);
            q[e] == q[s] && range_min(&q_min, s + 1, e + 1) >= q[s] && text[e] == text[s] && range_min(&text_min, s + 1, e + 1) >= text[s]
        })
        .collect()
}

/// The scopes of a page, and the innermost one holding each operator.
struct Scopes {
    list: Vec<Scope>,
    of: Vec<Option<usize>>,
    marked: Vec<Marked>,
    /// The innermost marked-content sequence holding each operator.
    marked_of: Vec<Option<usize>>,
    /// Whether each marked-content range is balanced in `q`/`BT` scopes.
    marked_balanced: Vec<bool>,
    /// For each operator index `i`, the furthest end of an optional-content sequence starting
    /// before `i` (an unclosed sequence ends one past the last operator).
    marked_oc_max: Vec<usize>,
    /// The same for structure-bearing or artifact sequences.
    marked_structure_max: Vec<usize>,
}

impl Scopes {
    /// The page's scopes. Nesting depth is limited; the number of scopes is bounded by the
    /// operators the sheet accepts.
    fn new(ops: &[Op], props_with_structure: &std::collections::BTreeSet<Vec<u8>>, max_depth: usize) -> Result<Self, EditError> {
        let too_deep = || EditError::Invalid("the page content is nested too deeply to restack an object".into());
        let mut list: Vec<Scope> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut of = vec![None; ops.len()];
        let mut marked: Vec<Marked> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let mut marked_of = vec![None; ops.len()];
        for (i, op) in ops.iter().enumerate() {
            if op.is("BMC") || op.is("BDC") {
                if open.len() >= max_depth {
                    return Err(too_deep());
                }
                let index = marked.len();
                let tag_index = if op.is("BDC") { op.operands.len().checked_sub(2) } else { op.operands.len().checked_sub(1) };
                let tag = tag_index.and_then(|i| op.operands.get(i)).and_then(Object::as_name);
                let oc = op.is("BDC") && tag == Some(b"OC".as_slice());
                let artifact = tag == Some(b"Artifact".as_slice());
                let structure_props = op.is("BDC")
                    && match op.operands.last() {
                        Some(Object::Dict(d)) => {
                            d.get(b"MCID").is_some()
                                || d.get(b"ActualText").is_some()
                                || d.get(b"Lang").is_some()
                                || d.get(b"Alt").is_some()
                                || d.get(b"E").is_some()
                        }
                        Some(Object::Name(n)) => props_with_structure.contains(n.as_slice()),
                        _ => false,
                    };
                let structure = artifact || structure_props;
                marked.push(Marked { start: i, end: ops.len(), parent: open.last().copied(), closed: false, oc, structure });
                open.push(index);
                marked_of[i] = Some(index);
            } else if op.is("EMC") {
                let index = open.pop();
                if let Some(m) = index.and_then(|index| marked.get_mut(index)) {
                    m.end = i + 1;
                    m.closed = true;
                }
                marked_of[i] = index;
            } else {
                marked_of[i] = open.last().copied();
            }
            if op.is("q") || op.is("BT") {
                if stack.len() >= max_depth {
                    return Err(too_deep());
                }
                let parent = stack.last().copied();
                let index = list.len();
                list.push(Scope { start: i, end: ops.len(), parent, closed: false });
                stack.push(index);
                of[i] = Some(index);
            } else if op.is("Q") || op.is("ET") {
                let open = stack.pop();
                if let Some(index) = open
                    && let Some(scope) = list.get_mut(index)
                {
                    scope.end = i + 1;
                    scope.closed = true;
                }
                of[i] = open;
            } else {
                of[i] = stack.last().copied();
            }
        }
        let marked_balanced = marked_balances(ops, &marked);
        let mut marked_oc_max = vec![0usize; ops.len() + 1];
        let mut marked_structure_max = vec![0usize; ops.len() + 1];
        for m in &marked {
            let end = if m.closed { m.end } else { ops.len() + 1 };
            if m.start < ops.len() {
                if m.oc {
                    marked_oc_max[m.start + 1] = marked_oc_max[m.start + 1].max(end);
                }
                if m.structure {
                    marked_structure_max[m.start + 1] = marked_structure_max[m.start + 1].max(end);
                }
            }
        }
        for i in 1..=ops.len() {
            marked_oc_max[i] = marked_oc_max[i].max(marked_oc_max[i - 1]);
            marked_structure_max[i] = marked_structure_max[i].max(marked_structure_max[i - 1]);
        }
        Ok(Self { list, of, marked, marked_of, marked_balanced, marked_oc_max, marked_structure_max })
    }

    /// The innermost scope holding all of `min..=max`.
    fn common(&self, min: usize, max: usize) -> Option<usize> {
        let mut s = self.of.get(min).copied().flatten();
        while let Some(i) = s {
            let scope = &self.list[i];
            if scope.start <= min && scope.end > max {
                return Some(i);
            }
            s = scope.parent;
        }
        None
    }

    /// The nearest enclosing `BT … ET` scope of operator `i`.
    fn text_scope(&self, ops: &[Op], i: usize) -> Option<usize> {
        let mut s = self.of.get(i).copied().flatten();
        while let Some(id) = s {
            if ops.get(self.list[id].start).is_some_and(|op| op.is("BT")) {
                return Some(id);
            }
            s = self.list[id].parent;
        }
        None
    }
}

/// A colour space and the colour set in it, as the operators that set them. `cs` resets the
/// colour to the space's initial one, so a restated colour is written after its space.
#[derive(Clone, Default)]
struct Colour {
    space: Option<Rc<Op>>,
    color: Option<Rc<Op>>,
}

impl Colour {
    fn ops(&self, default_space: Op, default: Op) -> Vec<Rc<Op>> {
        if self.space.is_none() && self.color.is_none() {
            return vec![Rc::new(default)];
        }
        // A colour set with `sc`/`SC` and no `cs`/`CS` was in the initial DeviceGray space; at the
        // new level the same operands would be read in whatever space is current there.
        let space = self.space.clone().unwrap_or_else(|| Rc::new(default_space));
        let mut ops = vec![space];
        if let Some(color) = &self.color {
            ops.push(Rc::clone(color));
        }
        ops
    }
}

/// The paint state an object inherits where it is drawn, restated before it at its new level so
/// moving it can't change its colour, line, text state or transparency.
#[derive(Clone, Default)]
struct PaintState {
    fill: Colour,
    stroke: Colour,
    /// Each line parameter with the sequence number of its last setter, so a `gs` and an explicit
    /// `w`/`J`/... restate in the order that decides which one wins.
    line: BTreeMap<&'static str, (u64, Rc<Op>)>,
    text: BTreeMap<&'static str, Rc<Op>>,
    /// The font, ordered against `gs`: an ExtGState can select a font too.
    font: Option<(u64, Rc<Op>)>,
    /// The `gs` operators in effect, the last per resource name, in the order they last applied.
    ///
    /// A soft mask is placed by the transform in force at its `gs` (ISO 32000-2 §11.6.5.2), so a
    /// masked state keeps that transform with it.
    gs: Vec<(u64, Rc<Op>, Option<Matrix>)>,
    /// More `gs` resources than a moved object restates.
    too_many: bool,
    /// Advances with every line setter and `gs`, ordering them against each other.
    order: u64,
}

/// A clip path an object was drawn under: its operators and the transform they were written in.
struct Clip {
    ctm: Matrix,
    path: Vec<Op>,
    even_odd: bool,
    /// The path was built under more than one CTM, so one transform cannot replay it verbatim.
    bad: bool,
}

fn same_clip(a: &Clip, b: &Clip) -> bool {
    a.even_odd == b.even_odd
        && a.ctm.0 == b.ctm.0
        && a.bad == b.bad
        && a.path.len() == b.path.len()
        && a.path.iter().zip(&b.path).all(|(x, y)| same_op(x, y))
}

/// The clips of `frame` not already active in `insert`; only those need replaying.
fn replayed_clips<'a>(frame: &'a Frame, insert: &Frame) -> Vec<&'a Rc<Clip>> {
    frame.clips.iter().filter(|clip| !insert.clips.iter().any(|active| same_clip(clip, active))).collect()
}

/// Whether two operators are the same setter (their source positions do not matter).
fn same_op(a: &Op, b: &Op) -> bool {
    a.op == b.op && a.operands == b.operands && a.inline == b.inline
}

/// Everything that holds where an operator is drawn.
#[derive(Clone)]
struct Frame {
    ctm: Matrix,
    paint: PaintState,
    clips: Vec<Rc<Clip>>,
    /// A clip comes from text (`Tr` 4–7), or from more paths than a moved object restates.
    unsupported: Option<&'static str>,
    /// An earlier `cm` had unreadable operands: the frame inherits an unreadable transform.
    bad_matrix: bool,
}

impl Frame {
    /// Roughly what a saved copy of this frame holds. Operators and clips are shared, so only
    /// the lists and maps that point at them count.
    fn saved_bytes(&self) -> usize {
        // A map allocates a whole node for its first entry.
        const MAP_NODE: usize = 512;
        let maps = [self.paint.line.is_empty(), self.paint.text.is_empty()].iter().filter(|empty| !**empty).count();
        size_of::<Frame>() + size_of_val(self.paint.gs.as_slice()) + size_of_val(self.clips.as_slice()) + maps * MAP_NODE
    }

    /// Whether `other` draws exactly as this frame does: the same transform, clips and paint state
    /// (soft-mask transforms included), so a range moves between them with no restating.
    fn same_as(&self, other: &Frame) -> bool {
        let (mine, theirs) = (self.paint.ops(), other.paint.ops());
        self.ctm.0 == other.ctm.0
            && self.clips.len() == other.clips.len()
            && self.clips.iter().zip(&other.clips).all(|(a, b)| same_clip(a, b))
            && mine.len() == theirs.len()
            && mine.iter().zip(&theirs).all(|((a, x), (b, y))| (Rc::ptr_eq(a, b) || same_op(a, b)) && x.map(|m| m.0) == y.map(|m| m.0))
    }
}

fn colour_space(name: &str, stroke: bool) -> Op {
    Op::new(if stroke { "CS" } else { "cs" }, vec![Object::name(name)])
}

/// Whether the trailing `count` operands are all finite numbers: the renderer reads an
/// operator's operands from the end and ignores any surplus leading operands.
fn trailing_finite(op: &Op, count: usize) -> bool {
    op.operands.len() >= count && op.operands[op.operands.len() - count..].iter().all(|o| o.as_f64().is_some_and(f64::is_finite))
}

/// The `k`-th operand from the end as a finite number.
fn numeric_back(op: &Op, k: usize) -> Option<f64> {
    op.back(k).and_then(Object::as_f64).filter(|v| v.is_finite())
}

/// `op` with only its trailing `count` operands, the ones the renderer reads.
fn trailing_op(op: &Op, count: usize) -> Op {
    let mut out = op.clone();
    let keep = out.operands.len().saturating_sub(count);
    out.operands.drain(..keep);
    out
}

/// A numeric operand without `num`'s four-decimal rounding of real values.
fn number_object(value: f64) -> Object {
    if value.fract() == 0.0 && value.abs() < 1e15 { Object::Int(value as i64) } else { Object::Real(value) }
}

/// Whether an ExtGState entry has the value form the interpreter applies. Invalid entries are
/// ignored by the interpreter, so they must not clear an earlier dependency.
fn gs_entry_valid(doc: &Document, key: &[u8], value: &Object) -> bool {
    let value = doc.resolve(value);
    match key {
        b"LW" | b"ML" | b"FL" => value.as_f64().is_some_and(f64::is_finite),
        b"LC" | b"LJ" => value.as_int().is_some_and(|v| (0..=2).contains(&v)),
        b"RI" => value.as_name().is_some(),
        b"D" => value.as_array().is_some_and(|array| {
            array.len() >= 2
                && doc
                    .resolve(&array[0])
                    .as_array()
                    .is_some_and(|items| items.iter().all(|item| doc.resolve(item).as_f64().is_some_and(f64::is_finite)))
                && doc.resolve(&array[1]).as_f64().is_some_and(f64::is_finite)
        }),
        b"Font" => value.as_array().is_some_and(|array| {
            array.len() >= 2 && doc.resolve(&array[0]).as_dict().is_some() && doc.resolve(&array[1]).as_f64().is_some_and(f64::is_finite)
        }),
        _ => true,
    }
}

fn colour_operand_count(keyword: &[u8]) -> usize {
    match keyword {
        b"g" | b"G" => 1,
        b"rg" | b"RG" => 3,
        b"k" | b"K" => 4,
        b"cs" | b"CS" => 1,
        _ => 0,
    }
}

/// Whether `op` is a complete colour setter in `space`, so an incomplete or malformed setter
/// leaves the previous colour and its dependency untouched.
fn colour_setter_valid(op: &Op, space: Option<&[u8]>) -> bool {
    let numeric = |count: usize| trailing_finite(op, count);
    match op.op.as_slice() {
        b"g" | b"G" => numeric(1),
        b"rg" | b"RG" => numeric(3),
        b"k" | b"K" => numeric(4),
        b"cs" | b"CS" => op.back(0).and_then(Object::as_name).is_some(),
        b"sc" | b"SC" | b"scn" | b"SCN" => {
            let components = match space {
                Some(b"DeviceGray" | b"G" | b"Gray") => Some(1),
                Some(b"DeviceRGB" | b"RGB") => Some(3),
                Some(b"DeviceCMYK" | b"CMYK") => Some(4),
                _ => None,
            };
            let numbers_only =
                !op.operands.is_empty() && op.operands.iter().all(|o| o.as_f64().is_some()) && components.is_none_or(|n| op.operands.len() == n);
            // `scn`/`SCN` in a pattern space can name a pattern after any base-colour numbers.
            let pattern = matches!(op.op.as_slice(), b"scn" | b"SCN")
                && components.is_none()
                && op.operands.last().and_then(Object::as_name).is_some()
                && op.operands[..op.operands.len().saturating_sub(1)].iter().all(|o| o.as_f64().is_some());
            numbers_only || pattern
        }
        _ => true,
    }
}

/// The effective line width `op` sets: the renderer reads the trailing numeric operand and clamps
/// a negative width to zero. A malformed setter is ignored instead of replacing the width and its
/// dependency.
fn line_width(op: &Op) -> Option<f64> {
    op.back(0).and_then(Object::as_f64).filter(|width| width.is_finite()).map(|width| width.max(0.0))
}

fn line_width_valid(op: &Op) -> bool {
    line_width(op).is_some()
}

/// Whether `op` sets a font with a trailing name and a finite numeric size. The renderer ignores a
/// malformed `Tf`, so it must not replace the recorded font or its dependency.
fn font_setter_valid(op: &Op) -> bool {
    op.back(1).and_then(Object::as_name).is_some() && numeric_back(op, 0).is_some()
}

/// Whether a moved range draws text or a Form while no font has been selected in that range:
/// it would then inherit the frame's font. Text that selects its own `Tf` first, and images,
/// do not depend on the inherited font.
fn range_needs_inherited_font(
    xobjects: &BTreeMap<Vec<u8>, XObjectKind>,
    gs_fonts: &BTreeMap<Vec<u8>, bool>,
    ops: &[Op],
    range: Range<usize>,
) -> bool {
    let mut font = false;
    let mut stack = Vec::new();
    for op in &ops[range] {
        match op.op.as_slice() {
            b"q" => stack.push(font),
            b"Q" => {
                if let Some(previous) = stack.pop() {
                    font = previous;
                }
            }
            b"Tf" if font_setter_valid(op) => font = true,
            b"gs" if op.back(0).and_then(Object::as_name).is_some_and(|name| gs_fonts.contains_key(name)) => font = true,
            b"Tj" | b"TJ" | b"'" | b"\"" if !font => return true,
            b"Do" if !font => {
                if let Some(name) = op.back(0).and_then(Object::as_name)
                    && matches!(xobjects.get(name), Some(XObjectKind::Form))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// The effective line setter `op` writes, or `None` when the renderer ignores it: trailing operands
/// decide, with the renderer's normalisation of line caps, joins and dash patterns.
fn line_setter_effective(op: &Op) -> Option<Op> {
    match op.op.as_slice() {
        b"w" => line_width(op).map(|width| Op::new("w", vec![number_object(width)])),
        b"J" => numeric_back(op, 0).map(|v| {
            Op::new(
                "J",
                vec![Object::Int(match v as i64 {
                    0..=2 => v as i64,
                    _ => 0,
                })],
            )
        }),
        b"j" => numeric_back(op, 0).map(|v| {
            Op::new(
                "j",
                vec![Object::Int(match v as i64 {
                    0..=2 => v as i64,
                    _ => 0,
                })],
            )
        }),
        b"M" => numeric_back(op, 0).map(|_| trailing_op(op, 1)),
        b"d" => dash_valid(op).then(|| trailing_op(op, 2)),
        b"ri" => op.back(0).and_then(Object::as_name).map(|_| trailing_op(op, 1)),
        b"i" => numeric_back(op, 0).map(|_| trailing_op(op, 1)),
        _ => None,
    }
}

/// The renderer reads `d`'s trailing array and dash offset; a malformed setter is ignored.
fn dash_valid(op: &Op) -> bool {
    numeric_back(op, 0).is_some() && op.back(1).and_then(Object::as_array).is_some()
}

/// The renderer's text rendering mode: modes 0 to 7, anything else is Fill (0).
fn text_rendering_mode(op: &Op) -> Option<u8> {
    let mode = numeric_back(op, 0)? as i64;
    Some(match mode {
        0..=7 => mode as u8,
        _ => 0,
    })
}

/// The effective text-state setter `op` writes, or `None` when its trailing operands are unusable.
fn text_setter_effective(op: &Op) -> Option<Op> {
    match op.op.as_slice() {
        b"Tf" => font_setter_valid(op).then(|| trailing_op(op, 2)),
        b"Tr" => text_rendering_mode(op).map(|mode| Op::new("Tr", vec![Object::Int(i64::from(mode))])),
        b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Ts" => numeric_back(op, 0).map(|_| trailing_op(op, 1)),
        _ => None,
    }
}

/// `"` takes two trailing numbers and a string; only then does it set spacing and show text.
fn double_quote_valid(op: &Op) -> bool {
    numeric_back(op, 2).is_some() && numeric_back(op, 1).is_some() && op.back(0).and_then(Object::as_string).is_some()
}

/// `tx ty TD` sets the leading to `-ty`; surplus operands before the trailing pair are ignored.
fn td_leading(op: &Op) -> Option<Op> {
    let ty = numeric_back(op, 0)?;
    numeric_back(op, 1)?;
    Some(Op::new("TL", vec![number_object(-ty)]))
}

impl PaintState {
    fn apply(&mut self, op: &Op) {
        let keyword = op.op.as_slice();
        let colour_setter = matches!(keyword, b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"scn" | b"SC" | b"SCN");
        if colour_setter {
            let stroke = matches!(keyword, b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN");
            let space = if stroke { &self.stroke } else { &self.fill }.space.as_ref().and_then(|space| space.back(0)).and_then(Object::as_name);
            if !colour_setter_valid(op, space) {
                return;
            }
        }
        let (stroke, device) = match keyword {
            b"g" => (false, Some("DeviceGray")),
            b"rg" => (false, Some("DeviceRGB")),
            b"k" => (false, Some("DeviceCMYK")),
            b"G" => (true, Some("DeviceGray")),
            b"RG" => (true, Some("DeviceRGB")),
            b"K" => (true, Some("DeviceCMYK")),
            _ => (matches!(keyword, b"CS" | b"SC" | b"SCN"), None),
        };
        if let Some(name) = device {
            let count = colour_operand_count(keyword);
            let colour = Colour { space: Some(Rc::new(colour_space(name, stroke))), color: Some(Rc::new(trailing_op(op, count))) };
            if stroke { self.stroke = colour } else { self.fill = colour }
        } else if matches!(keyword, b"cs" | b"CS") {
            let colour = Colour { space: Some(Rc::new(trailing_op(op, 1))), color: None };
            if stroke { self.stroke = colour } else { self.fill = colour }
        } else if matches!(keyword, b"sc" | b"scn" | b"SC" | b"SCN") {
            let colour = if stroke { &mut self.stroke } else { &mut self.fill };
            colour.color = Some(Rc::new(op.clone()));
        } else if let Some(name) = line_name(keyword) {
            let Some(stored) = line_setter_effective(op) else { return };
            self.order += 1;
            self.line.insert(name, (self.order, Rc::new(stored)));
        } else if keyword == b"TD" {
            if let Some(leading) = td_leading(op) {
                self.text.insert("TL", Rc::new(leading));
            }
        } else if let Some(name) = text_name(keyword) {
            let Some(stored) = text_setter_effective(op) else { return };
            if name == "Tf" {
                self.order += 1;
                self.font = Some((self.order, Rc::new(stored)));
            } else {
                self.text.insert(name, Rc::new(stored));
            }
        }
    }

    /// A `gs` operator; `anchor` is the transform in force when it is a soft mask.
    fn apply_gs(&mut self, op: &Op, anchor: Option<Matrix>) {
        let key = op.back(0).and_then(Object::as_name);
        self.order += 1;
        // Past the cap the frame can't be replayed (see `frames_at`) and `Q` restores a bounded
        // one, so stop retaining and scanning instead of doing quadratic work.
        if self.too_many {
            return;
        }
        self.gs.retain(|(_, g, _)| g.back(0).and_then(Object::as_name) != key);
        self.gs.push((self.order, Rc::new(op.clone()), anchor));
        self.too_many = self.gs.len() > MAX_RESTATED;
    }

    /// The operators that restate it, defaults included so nothing leaks in from the level it
    /// moves to.
    fn ops(&self) -> Vec<(Rc<Op>, Option<Matrix>)> {
        let device = |stroke| Op::new(if stroke { "CS" } else { "cs" }, vec![Object::name("DeviceGray")]);
        let mut ops = self.fill.ops(device(false), Op::new("g", vec![Object::Int(0)]));
        ops.extend(self.stroke.ops(device(true), Op::new("G", vec![Object::Int(0)])));
        // Defaults for every line parameter first, then the setters and `gs` operators in the order
        // they took effect: a `gs` that sets a line parameter is not overwritten by the default,
        // and an explicit operator after it still wins. An explicit operator before a `gs` loses
        // to it, as it did where the object was drawn.
        for default in [
            Op::new("w", vec![Object::Int(1)]),
            Op::new("J", vec![Object::Int(0)]),
            Op::new("j", vec![Object::Int(0)]),
            Op::new("M", vec![Object::Int(10)]),
            Op::new("d", vec![Object::Array(Vec::new()), Object::Int(0)]),
            Op::new("ri", vec![Object::name("RelativeColorimetric")]),
            // The initial flatness is 1.0 (table "Device-dependent graphics state parameters"); `0 i`
            // would mean the device's own default instead.
            Op::new("i", vec![Object::Int(1)]),
        ] {
            ops.push(Rc::new(default));
        }
        let mut ops: Vec<(Rc<Op>, Option<Matrix>)> = ops.into_iter().map(|op| (op, None)).collect();
        let mut events: Vec<(u64, &Rc<Op>, Option<Matrix>)> = self
            .gs
            .iter()
            .map(|(order, op, anchor)| (*order, op, *anchor))
            .chain(self.line.values().map(|(order, op)| (*order, op, None)))
            .chain(self.font.iter().map(|(order, op)| (*order, op, None)))
            .collect();
        events.sort_by_key(|(order, ..)| *order);
        ops.extend(events.into_iter().map(|(_, op, anchor)| (Rc::clone(op), anchor)));
        for (name, default) in [
            ("Tc", Op::new("Tc", vec![Object::Int(0)])),
            ("Tw", Op::new("Tw", vec![Object::Int(0)])),
            ("Tz", Op::new("Tz", vec![Object::Int(100)])),
            ("TL", Op::new("TL", vec![Object::Int(0)])),
            ("Ts", Op::new("Ts", vec![Object::Int(0)])),
            ("Tr", Op::new("Tr", vec![Object::Int(0)])),
        ] {
            ops.push((self.text.get(name).cloned().unwrap_or_else(|| Rc::new(default)), None));
        }
        ops
    }
}

/// The most the graphics states saved by open `q` operators may hold. Every `q` copies the frame,
/// so deep nesting under many `gs` resources would otherwise allocate gigabytes.
const MAX_SAVED_BYTES: usize = 64 << 20;

/// The frame at each of `positions` (operator indexes, `ops.len()` meaning after the last),
/// from one pass over the operators: the transform, the paint state and the clips in effect
/// before that operator. `masked` names the page's ExtGStates that set a soft mask.
fn frames_at(ops: &[Op], positions: &BTreeSet<usize>, masked: &BTreeSet<Vec<u8>>) -> Result<BTreeMap<usize, Frame>, EditError> {
    let unreadable = || EditError::Invalid("the page's content has a transform that can't be read".into());
    let Some(&last) = positions.last() else { return Ok(BTreeMap::new()) };
    let mut out = BTreeMap::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut saved = 0usize;
    let mut now = Frame { ctm: Matrix::IDENTITY, paint: PaintState::default(), clips: Vec::new(), unsupported: None, bad_matrix: false };
    let mut path: Vec<Op> = Vec::new();
    let mut path_ctm: Option<Matrix> = None;
    let mut path_bad = false;
    let mut path_overflow = false;
    let mut pending_clips: Vec<(Matrix, bool, bool)> = Vec::new();
    let mut in_text = false;
    for i in 0..=last.min(ops.len()) {
        if positions.contains(&i) {
            if now.bad_matrix {
                return Err(unreadable());
            }
            if now.paint.too_many {
                return Err(EditError::Invalid("the object is drawn under too many graphics states to restack".into()));
            }
            if now.clips.iter().any(|c| c.bad) {
                return Err(EditError::Invalid("the object is drawn under a clip path that can't be restacked".into()));
            }
            if let Some(why) = now.unsupported {
                return Err(EditError::Invalid(why.into()));
            }
            out.insert(i, now.clone());
        }
        let Some(op) = ops.get(i) else { break };
        match op.op.as_slice() {
            b"q" => {
                saved = saved.saturating_add(now.saved_bytes());
                if saved > MAX_SAVED_BYTES {
                    return Err(EditError::Invalid("the page saves too many graphics states to restack an object".into()));
                }
                stack.push(now.clone());
            }
            b"Q" => {
                if let Some(frame) = stack.pop() {
                    saved = saved.saturating_sub(frame.saved_bytes());
                    now = frame;
                }
            }
            b"cm" => match op.nums::<6>() {
                Some(m) if m.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) => now.ctm = Matrix(m).then(&now.ctm),
                _ => now.bad_matrix = true,
            },
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" => {
                match path_ctm {
                    Some(ctm) if ctm.0 != now.ctm.0 => path_bad = true,
                    Some(_) => {}
                    None => path_ctm = Some(now.ctm),
                }
                if path.len() < MAX_CLIP_OPS {
                    path.push(op.clone());
                } else {
                    path_overflow = true;
                }
            }
            b"W" | b"W*" => {
                // A clip path includes subpaths added after `W` and before the painting operator,
                // so remember the pending clip and build it when that operator arrives.
                let total: usize = now.clips.iter().map(|c| c.path.len()).sum::<usize>() + path.len();
                if path_overflow || now.clips.len() + pending_clips.len() >= MAX_CLIPS || total > MAX_CLIP_OPS {
                    now.unsupported = Some("the object is drawn under too many clip paths to restack");
                } else {
                    // Replay it with the CTM that was in force at `W`, before any later `Q`.
                    let ctm = path_ctm.unwrap_or(now.ctm);
                    pending_clips.push((ctm, op.is("W*"), path_bad));
                }
            }
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                for (ctm, even_odd, bad) in pending_clips.drain(..) {
                    let total: usize = now.clips.iter().map(|c| c.path.len()).sum::<usize>() + path.len();
                    if path_overflow || now.clips.len() >= MAX_CLIPS || total > MAX_CLIP_OPS {
                        now.unsupported = Some("the object is drawn under too many clip paths to restack");
                    } else {
                        now.clips.push(Rc::new(Clip { ctm, path: path.clone(), even_odd, bad: bad || path_bad }));
                    }
                }
                path.clear();
                path_ctm = None;
                path_bad = false;
                path_overflow = false;
            }
            b"BT" => in_text = true,
            b"ET" => in_text = false,
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                let mode = now.paint.text.get("Tr").and_then(|tr| tr.back(0)).and_then(Object::as_f64).unwrap_or(0.0);
                if in_text && mode >= 4.0 {
                    now.unsupported = Some("the object is drawn under a clip made by text, which can't be restacked");
                }
                // `aw ac string "` sets the word and character spacing before it shows.
                if op.is("\"")
                    && double_quote_valid(op)
                    && let (Some(word), Some(character)) = (op.back(2), op.back(1))
                {
                    now.paint.text.insert("Tw", Rc::new(Op::new("Tw", vec![word.clone()])));
                    now.paint.text.insert("Tc", Rc::new(Op::new("Tc", vec![character.clone()])));
                }
            }
            b"gs" => {
                let soft = op.back(0).and_then(Object::as_name).is_some_and(|name| masked.contains(name));
                now.paint.apply_gs(op, soft.then_some(now.ctm));
            }
            _ => now.paint.apply(op),
        }
    }
    Ok(out)
}

fn line_name(keyword: &[u8]) -> Option<&'static str> {
    match keyword {
        b"w" => Some("w"),
        b"J" => Some("J"),
        b"j" => Some("j"),
        b"M" => Some("M"),
        b"d" => Some("d"),
        b"ri" => Some("ri"),
        b"i" => Some("i"),
        _ => None,
    }
}

fn text_name(keyword: &[u8]) -> Option<&'static str> {
    match keyword {
        b"Tf" => Some("Tf"),
        b"Tc" => Some("Tc"),
        b"Tw" => Some("Tw"),
        b"Tz" => Some("Tz"),
        b"TL" => Some("TL"),
        b"Ts" => Some("Ts"),
        b"Tr" => Some("Tr"),
        _ => None,
    }
}

/// A page's content, ready to be rebuilt around a moved level.
/// What an unselected `Do` operand paints, as far as the inherited paint state goes.
#[derive(Clone, Copy)]
enum XObjectKind {
    /// A Form XObject inherits the invoking state, so every paint state can matter.
    Form,
    /// An ordinary image paints its own samples; it does not use the fill, stroke or line state.
    /// Without its own `/Intent` it still takes the rendering intent from the graphics state.
    Image { own_intent: bool },
    /// An image mask paints with the nonstroking colour.
    ImageMask,
}

/// Which inherited state an unselected paint operator reads.
#[derive(Clone, Copy, Default)]
struct PaintUse {
    /// Paints with the nonstroking colour.
    fills: bool,
    /// Paints with the stroking colour and the line parameters.
    strokes: bool,
    /// Shows text, so it reads the font and the text state.
    text: bool,
    /// Converts colour, so the rendering intent applies.
    colour: bool,
    /// Paints a path, so the flatness applies.
    path: bool,
    /// Reads the whole state (a Form XObject).
    all: bool,
}

struct Sheet {
    page: pdfcraft_model::Page,
    /// The page's XObject resources by name, classified for the dependency check.
    xobjects: BTreeMap<Vec<u8>, XObjectKind>,
    /// The page's font resources by name: whether each is a Type 3 font, whose glyphs can stroke.
    type3_fonts: BTreeMap<Vec<u8>, bool>,
    /// The page's ExtGState resources that set a soft mask (`/SMask` is a dictionary, not `/None`).
    masked_gs: BTreeSet<Vec<u8>>,
    /// ExtGState resources that select a font (`/Font`), classified as Type 3 or not.
    gs_fonts: BTreeMap<Vec<u8>, bool>,
    /// Tracked state parameters each ExtGState resource defines, as a bit mask in the order
    /// `/LW`, `/LC`, `/LJ`, `/ML`, `/D`, `/RI`, `/FL`, `/Font`.
    gs_params: BTreeMap<Vec<u8>, u8>,
    streams: Vec<crate::text::ContentStream>,
    pieces: Pieces,
    ops: Vec<Op>,
    entries: Vec<Object>,
    /// Per entry: the content stream must stay whole (`/PCMark`, `/PCAdded`, `/PCWrap`).
    tagged: Vec<bool>,
    /// Per entry: a plain content stream that may be split and rewritten.
    base: Vec<bool>,
    /// Per entry: for a restack wrapper stream, the index of the Added entry it wraps.
    wrapper_of: Vec<Option<usize>>,
    /// Byte offset of each entry in the joined data.
    starts: Vec<usize>,
    /// The entry each operator comes from.
    op_entry: Vec<usize>,
    /// The first operator of each entry, and `ops.len()` past the last.
    entry_ops: Vec<usize>,
    /// Per entry: whether the entry ends inside an open `%` comment in the joined data.
    entry_ends_in_comment: Vec<bool>,
    paint_ops: usize,
    /// Operator indexes of every paint operator, in order.
    paint_positions: Vec<usize>,
    scopes: Scopes,
}

/// The page's resource dictionary under `key`, resolved, when it is a dictionary.
fn page_resource_dict(doc: &Document, page: &Dict, key: &[u8]) -> Option<Dict> {
    let resources = page.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned())?;
    resources.get(key).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned())
}

/// What each XObject in the page's resources is, by name.
fn page_xobject_kinds(doc: &Document, page: &Dict) -> BTreeMap<Vec<u8>, XObjectKind> {
    let mut xobjects = BTreeMap::new();
    if let Some(dict) = page_resource_dict(doc, page, b"XObject") {
        for (name, object) in dict.iter() {
            let kind = match doc.resolve(object).as_ref() {
                Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") => {
                    if s.dict.get(b"ImageMask").is_some_and(|m| matches!(*doc.resolve(m), Object::Bool(true))) {
                        XObjectKind::ImageMask
                    } else {
                        // A null entry, or a reference to a null, is absent: the image uses
                        // the rendering intent in force.
                        XObjectKind::Image { own_intent: s.dict.get(b"Intent").is_some_and(|i| !matches!(*doc.resolve(i), Object::Null)) }
                    }
                }
                Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Form") => XObjectKind::Form,
                // An unknown resource is treated conservatively, like a Form.
                _ => XObjectKind::Form,
            };
            xobjects.insert(name.clone(), kind);
        }
    }
    xobjects
}

/// Whether each font in the page's resources is a Type3 font, by name.
fn page_type3_fonts(doc: &Document, page: &Dict) -> BTreeMap<Vec<u8>, bool> {
    let mut type3_fonts = BTreeMap::new();
    if let Some(dict) = page_resource_dict(doc, page, b"Font") {
        for (name, object) in dict.iter() {
            let type3 =
                doc.resolve(object).as_dict().and_then(|d| d.get(b"Subtype")).is_some_and(|subtype| doc.resolve(subtype).as_name() == Some(b"Type3"));
            type3_fonts.insert(name.clone(), type3);
        }
    }
    type3_fonts
}

/// What the graphics states in a page's resources set.
struct GraphicsStates {
    /// The names of the states with a soft mask.
    masked: BTreeSet<Vec<u8>>,
    /// The valid parameter bits by name.
    params: BTreeMap<Vec<u8>, u8>,
    /// Whether the font each state sets is a Type3 font, by name.
    fonts: BTreeMap<Vec<u8>, bool>,
}

/// The graphics states in the page's resources.
fn page_ext_gstates(doc: &Document, page: &Dict) -> GraphicsStates {
    let mut masked_gs = BTreeSet::new();
    let mut gs_fonts = BTreeMap::new();
    let mut gs_params = BTreeMap::new();
    if let Some(dict) = page_resource_dict(doc, page, b"ExtGState") {
        for (name, object) in dict.iter() {
            let state = doc.resolve(object);
            let soft = state.as_dict().and_then(|s| s.get(b"SMask")).is_some_and(|m| doc.resolve(m).as_dict().is_some());
            if soft {
                masked_gs.insert(name.clone());
            }
            let params = state.as_dict().map_or(0u8, |s| {
                const KEYS: [&[u8]; 8] = [b"LW", b"LC", b"LJ", b"ML", b"D", b"RI", b"FL", b"Font"];
                KEYS.iter().enumerate().fold(
                    0u8,
                    |mask, (bit, key)| {
                        if s.get(key).is_some_and(|v| gs_entry_valid(doc, key, v)) { mask | (1 << bit) } else { mask }
                    },
                )
            });
            if params != 0 {
                gs_params.insert(name.clone(), params);
            }
            if let Some(font) = state.as_dict().and_then(|s| s.get(b"Font")).filter(|f| gs_entry_valid(doc, b"Font", f)) {
                let type3 = doc.resolve(font).as_array().and_then(|a| a.first().cloned()).is_some_and(|font| {
                    doc.resolve(&font)
                        .as_dict()
                        .and_then(|d| d.get(b"Subtype"))
                        .is_some_and(|subtype| doc.resolve(subtype).as_name() == Some(b"Type3"))
                });
                gs_fonts.insert(name.clone(), type3);
            }
        }
    }
    GraphicsStates { masked: masked_gs, params: gs_params, fonts: gs_fonts }
}

/// The names of the property lists in the page's resources that carry structure information.
fn page_structured_properties(doc: &Document, page: &Dict) -> BTreeSet<Vec<u8>> {
    let mut props_with_structure = BTreeSet::new();
    if let Some(dict) = page_resource_dict(doc, page, b"Properties") {
        for (name, object) in dict.iter() {
            if doc.resolve(object).as_dict().is_some_and(|d| {
                d.get(b"MCID").is_some()
                    || d.get(b"ActualText").is_some()
                    || d.get(b"Lang").is_some()
                    || d.get(b"Alt").is_some()
                    || d.get(b"E").is_some()
            }) {
                props_with_structure.insert(name.clone());
            }
        }
    }
    props_with_structure
}

// The slots of the last setter of each kind that is still in force. Each line parameter and each
// text state parameter keeps its own provenance: setting the line cap does not reset the line
// width, and setting a font does not reset character spacing. A colour space and the colour in it
// are separate: `sc` sets only the colour and relies on the space set before. `q`/`Q` save and
// restore them, and the rendering mode decides whether text also strokes.
const FILL: usize = 0;
const STROKE: usize = 1;
const FILL_SPACE: usize = 2;
const STROKE_SPACE: usize = 3;
const LINE: [usize; 5] = [4, 5, 6, 7, 8];
const INTENT: usize = 9;
const FLATNESS: usize = 10;
const FONT: usize = 11;
const TEXT: [usize; 6] = [12, 13, 14, 15, 16, 17];
const SLOTS: usize = 18;

/// The slots an operator sets when it is valid, and none when it is not.
fn slots_when(valid: bool, slots: &'static [usize]) -> &'static [usize] {
    if valid { slots } else { &[] }
}

/// The state that `q` saves and `Q` restores while checking for a state leak.
#[derive(Clone)]
struct LeakState<'a> {
    /// The last setter of each kind that is still in force.
    setters: [Option<usize>; SLOTS],
    text_mode: u8,
    /// An ExtGState sets only its own entries, so each one that a moved operator applied stays
    /// a dependency until the same resource is applied again by an operator that stays.
    moved_gs: BTreeSet<&'a [u8]>,
    /// More moved resources than are tracked: every later paint in this saved state counts as
    /// dependent, and `Q` restores the bounded set.
    gs_overflow: bool,
    /// A moved operator added to the clipping path (`W`, or text drawn in a clipping mode).
    /// Modes 4-7 add the glyph outlines at `ET` and the clip lasts until the enclosing `Q`
    /// (ISO 32000-2 §9.3.6), so all later paint in the saved state depends on it.
    moved_clip: bool,
    /// A moved `cm` multiplies into the current matrix and stays in force until the enclosing
    /// `Q`; a later kept `cm` does not undo it.
    moved_ctm: bool,
    font_is_type3: bool,
}

impl Default for LeakState<'_> {
    fn default() -> Self {
        LeakState {
            setters: [None; SLOTS],
            text_mode: 0,
            moved_gs: BTreeSet::new(),
            gs_overflow: false,
            moved_clip: false,
            moved_ctm: false,
            font_is_type3: false,
        }
    }
}

/// The walk over a page's operators that finds whether unselected paint inherits a state set
/// inside the selected ranges.
struct LeakScan<'a> {
    sheet: &'a Sheet,
    /// Per operator: whether it is inside a selected range.
    mask: Vec<bool>,
    state: LeakState<'a>,
    saved: Vec<LeakState<'a>>,
}

impl<'a> LeakScan<'a> {
    fn selected(&self, i: usize) -> bool {
        self.mask.get(i).copied().unwrap_or(false)
    }

    /// Whether the setter in `slot` is inside a selected range.
    fn in_force(&self, slot: usize) -> bool {
        self.state.setters[slot].is_some_and(|i| self.selected(i))
    }

    /// The name of the colour space that the setter in `slot` selected.
    fn space_of(&self, slot: usize) -> Option<&'a [u8]> {
        let sheet: &'a Sheet = self.sheet;
        self.state.setters[slot].and_then(|i| sheet.ops.get(i)).and_then(|op| op.back(0)).and_then(Object::as_name)
    }

    /// Whether the operator at `i`, applied to the state, leaves a dependency on a moved range
    /// for unselected paint.
    fn leaks_at(&mut self, i: usize, op: &'a Op) -> bool {
        // An operator that changes no tracked slot (or handles its own state) ends here.
        let Some(slots) = self.apply_state_operator(i, op) else { return false };
        if !slots.is_empty() {
            for slot in slots {
                self.state.setters[*slot] = Some(i);
            }
            return false;
        }
        // `aw ac string "` sets the word and character spacing as well as showing the string.
        let spacing = op.is("\"") && double_quote_valid(op);
        if self.selected(i) {
            self.note_moved(i, op, spacing);
            return false;
        }
        // Path construction consumes the CTM at the operator, while `Q` restores only the
        // graphics state and keeps the path: a kept path built under a moved `cm` would move.
        if matches!(op.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re") && self.state.moved_ctm {
            return true;
        }
        // `T*` moves to the next line with the current leading before any show runs.
        if op.is("T*") {
            return self.in_force(TEXT[3]);
        }
        let Some(paint) = self.paint_use(op) else { return false };
        // `aw ac string "` sets the word and character spacing before it shows the string, so
        // an unselected one does not inherit spacing set inside a moved range.
        if spacing {
            self.state.setters[TEXT[0]] = Some(i);
            self.state.setters[TEXT[1]] = Some(i);
        }
        self.paint_leaks(&paint)
    }

    /// Records what a selected operator leaves behind: a clip, and the spacing of `"`.
    fn note_moved(&mut self, i: usize, op: &Op, spacing: bool) {
        if matches!(op.op.as_slice(), b"W" | b"W*") || (self.state.text_mode >= 4 && matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"")) {
            self.state.moved_clip = true;
        }
        if spacing {
            self.state.setters[TEXT[0]] = Some(i);
            self.state.setters[TEXT[1]] = Some(i);
        }
    }

    /// The slots that `op` sets, or `None` when the operator is fully handled here (it saves or
    /// restores the state, applies a graphics state, or moves the matrix).
    fn apply_state_operator(&mut self, i: usize, op: &'a Op) -> Option<&'static [usize]> {
        let slots: &'static [usize] = match op.op.as_slice() {
            b"cs" | b"g" | b"rg" | b"k" => slots_when(colour_setter_valid(op, self.space_of(FILL_SPACE)), &[FILL, FILL_SPACE]),
            b"sc" | b"scn" => slots_when(colour_setter_valid(op, self.space_of(FILL_SPACE)), &[FILL]),
            b"CS" | b"G" | b"RG" | b"K" => slots_when(colour_setter_valid(op, self.space_of(STROKE_SPACE)), &[STROKE, STROKE_SPACE]),
            b"SC" | b"SCN" => slots_when(colour_setter_valid(op, self.space_of(STROKE_SPACE)), &[STROKE]),
            b"gs" => {
                self.apply_graphics_state(i, op);
                return None;
            }
            b"w" => slots_when(line_width_valid(op), &[LINE[0]]),
            b"J" => slots_when(numeric_back(op, 0).is_some(), &[LINE[1]]),
            b"j" => slots_when(numeric_back(op, 0).is_some(), &[LINE[2]]),
            b"M" => slots_when(numeric_back(op, 0).is_some(), &[LINE[3]]),
            b"d" => slots_when(dash_valid(op), &[LINE[4]]),
            b"ri" => slots_when(op.back(0).and_then(Object::as_name).is_some(), &[INTENT]),
            b"i" => slots_when(numeric_back(op, 0).is_some(), &[FLATNESS]),
            b"Tf" => {
                if !font_setter_valid(op) {
                    &[]
                } else {
                    self.state.font_is_type3 =
                        op.back(1).and_then(Object::as_name).and_then(|name| self.sheet.type3_fonts.get(name).copied()).unwrap_or(false);
                    &[FONT]
                }
            }
            b"cm" => {
                if self.selected(i) {
                    self.state.moved_ctm = true;
                }
                return None;
            }
            b"Tc" => slots_when(numeric_back(op, 0).is_some(), &[TEXT[0]]),
            b"Tw" => slots_when(numeric_back(op, 0).is_some(), &[TEXT[1]]),
            b"Tz" => slots_when(numeric_back(op, 0).is_some(), &[TEXT[2]]),
            b"TL" => slots_when(numeric_back(op, 0).is_some(), &[TEXT[3]]),
            // `TD` also sets the leading, from its trailing `tx ty` pair.
            b"TD" => slots_when(numeric_back(op, 0).is_some() && numeric_back(op, 1).is_some(), &[TEXT[3]]),
            b"Ts" => slots_when(numeric_back(op, 0).is_some(), &[TEXT[4]]),
            b"Tr" => match text_rendering_mode(op) {
                Some(mode) => {
                    self.state.text_mode = mode;
                    &[TEXT[5]]
                }
                None => &[],
            },
            b"q" => {
                self.saved.push(self.state.clone());
                return None;
            }
            b"Q" => {
                if let Some(previous) = self.saved.pop() {
                    self.state = previous;
                }
                return None;
            }
            _ => &[],
        };
        Some(slots)
    }

    /// Applies `gs`: a selected one stays a dependency, an unselected one sets its own entries.
    fn apply_graphics_state(&mut self, i: usize, op: &'a Op) {
        let name = op.back(0).and_then(Object::as_name).unwrap_or(b"");
        if self.selected(i) {
            if !self.state.gs_overflow {
                self.state.moved_gs.insert(name);
                self.state.gs_overflow = self.state.moved_gs.len() > MAX_RESTATED;
            }
        } else {
            if !self.state.gs_overflow {
                self.state.moved_gs.remove(name);
            }
            if let Some(type3) = self.sheet.gs_fonts.get(name) {
                self.state.font_is_type3 = *type3;
            }
            let params = self.sheet.gs_params.get(name).copied().unwrap_or(0);
            for (bit, slot) in [(1u8, LINE[0]), (2, LINE[1]), (4, LINE[2]), (8, LINE[3]), (16, LINE[4]), (32, INTENT), (64, FLATNESS), (128, FONT)] {
                if params & bit != 0 {
                    self.state.setters[slot] = Some(i);
                }
            }
        }
    }

    /// What an unselected operator paints with, or `None` when it paints nothing.
    fn paint_use(&self, op: &Op) -> Option<PaintUse> {
        let paint = PaintUse::default();
        Some(match op.op.as_slice() {
            b"f" | b"F" | b"f*" => PaintUse { fills: true, colour: true, path: true, ..paint },
            b"S" | b"s" => PaintUse { strokes: true, colour: true, path: true, ..paint },
            b"B" | b"B*" | b"b" | b"b*" => PaintUse { fills: true, strokes: true, colour: true, path: true, ..paint },
            // Rendering modes 1, 2, 5 and 6 stroke text with the stroke colour and width.
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                // Type 3 glyphs run with the current graphics state, so they can stroke even in
                // a non-stroking text mode.
                PaintUse {
                    fills: true,
                    strokes: matches!(self.state.text_mode, 1 | 2 | 5 | 6) || self.state.font_is_type3,
                    path: self.state.font_is_type3,
                    text: true,
                    colour: true,
                    ..paint
                }
            }
            b"Do" => self.xobject_paint_use(op),
            b"sh" => PaintUse { colour: true, ..paint },
            b"BI" => inline_image_paint_use(op),
            _ => return None,
        })
    }

    /// What a `Do` paints with. A Form XObject inherits the whole graphics state, the text state
    /// included; without reading it, every state is a dependency of an unselected `Do`. An
    /// ordinary image paints its own samples and uses none of the paint state, but without its
    /// own `/Intent` it takes the rendering intent from the graphics state. An image mask paints
    /// with the fill colour.
    fn xobject_paint_use(&self, op: &Op) -> PaintUse {
        let mut paint = PaintUse::default();
        match op.back(0).and_then(|o| o.as_name()).and_then(|name| self.sheet.xobjects.get(name)) {
            Some(XObjectKind::Image { own_intent }) => paint.colour = !own_intent,
            Some(XObjectKind::ImageMask) => paint = PaintUse { fills: true, colour: true, ..paint },
            _ => paint.all = true,
        }
        paint
    }

    /// Whether the paint depends on a state set inside a selected range.
    fn paint_leaks(&self, paint: &PaintUse) -> bool {
        let state = &self.state;
        // A transform left behind would move every later paint in this saved state.
        if state.gs_overflow || state.moved_clip || !state.moved_gs.is_empty() || state.moved_ctm {
            return true;
        }
        let line = LINE.iter().any(|slot| self.in_force(*slot));
        let text_state = TEXT.iter().any(|slot| self.in_force(*slot));
        (paint.fills && (self.in_force(FILL) || self.in_force(FILL_SPACE)))
            || (paint.strokes && (self.in_force(STROKE) || self.in_force(STROKE_SPACE) || line))
            || (paint.text && (self.in_force(FONT) || text_state))
            // The rendering intent governs every colour conversion; flatness only paths.
            || (paint.colour && self.in_force(INTENT))
            || (paint.path && self.in_force(FLATNESS))
            || (paint.all && self.whole_state_leaks(line, text_state))
    }

    /// Whether any tracked state is set inside a selected range.
    fn whole_state_leaks(&self, line: bool, text_state: bool) -> bool {
        [FILL, FILL_SPACE, STROKE, STROKE_SPACE, INTENT, FLATNESS, FONT].iter().any(|slot| self.in_force(*slot)) || line || text_state
    }
}

/// What an inline image paints with. An inline image mask paints with the fill colour; one with
/// its own `/Intent` does not use the current rendering intent.
fn inline_image_paint_use(op: &Op) -> PaintUse {
    let (mask, own_intent) = op.inline.as_ref().map_or((false, false), |(dict, _)| {
        let mask = ["IM", "ImageMask"].iter().any(|key| matches!(dict.get(key.as_bytes()), Some(Object::Bool(true))));
        (mask, dict.get(b"Intent").is_some_and(|intent| !matches!(intent, Object::Null)))
    });
    PaintUse { fills: mask, colour: mask || !own_intent, ..PaintUse::default() }
}

impl Sheet {
    fn open(doc: &Document, index: usize) -> Result<Self, EditError> {
        Self::open_with_limits(doc, index, MAX_OPERATIONS, MAX_SCOPES)
    }

    fn open_with_limits(doc: &Document, index: usize, max_ops: usize, max_scopes: usize) -> Result<Self, EditError> {
        let page = pdfcraft_model::pages(doc).into_iter().nth(index).ok_or(EditError::NoSuchPage(index))?;
        let xobjects = page_xobject_kinds(doc, &page.dict);
        let type3_fonts = page_type3_fonts(doc, &page.dict);
        let GraphicsStates { masked: masked_gs, params: gs_params, fonts: gs_fonts } = page_ext_gstates(doc, &page.dict);
        let props_with_structure = page_structured_properties(doc, &page.dict);
        let streams = content_streams(doc, &page.dict)?;
        if streams.len() > max_ops {
            return Err(EditError::Invalid("this page has too many content streams to restack an object".into()));
        }
        let pieces = crate::text::joined(&streams);
        let parsed = pieces.parse();
        if parsed.skipped > 0 {
            return Err(EditError::Invalid("the page's content has an unreadable tail that can't be restacked safely".into()));
        }
        let ops = parsed.ops;
        if ops.len() > max_ops {
            return Err(EditError::Invalid("this page has too many operators to restack an object".into()));
        }
        let entries: Vec<Object> = match page.dict.get(b"Contents") {
            None => Vec::new(),
            Some(c) => match &*doc.resolve(c) {
                Object::Array(a) => a.clone(),
                _ => vec![c.clone()],
            },
        };
        if entries.len() != streams.len() {
            return Err(EditError::Invalid("the page's content streams could not be read".into()));
        }
        let mut starts = Vec::with_capacity(streams.len());
        let mut at = 0usize;
        for stream in &streams {
            starts.push(at);
            at = at.saturating_add(stream.data.len()).saturating_add(1);
        }
        let mut op_entry = Vec::with_capacity(ops.len());
        for op in &ops {
            op_entry.push(pieces.pieces_of(op).0.min(entries.len().saturating_sub(1)));
        }
        let mut entry_ops = vec![ops.len(); entries.len() + 1];
        for (i, e) in op_entry.iter().enumerate() {
            if entry_ops[*e] == ops.len() {
                entry_ops[*e] = i;
            }
        }
        for e in (0..entries.len()).rev() {
            if entry_ops[e] == ops.len() {
                entry_ops[e] = entry_ops[e + 1];
            }
        }
        let mut comment_scan = CommentScan::with_ops(pieces.data(), &ops);
        let entry_ends_in_comment: Vec<bool> = (0..entries.len())
            .map(|e| {
                let end = starts.get(e).copied().unwrap_or(0).saturating_add(streams.get(e).map_or(0, |s| s.data.len()));
                comment_scan.at(end)
            })
            .collect();
        let entry_path_open = entry_path_open(&ops, &pieces, entries.len());
        let scopes = Scopes::new(&ops, &props_with_structure, max_scopes)?;
        let entry_first_op = |e: usize| {
            let start = entry_ops.get(e).copied().unwrap_or(ops.len());
            let end = entry_ops.get(e + 1).copied().unwrap_or(ops.len());
            (start < end && start < ops.len() && pieces.pieces_of(&ops[start]).0 == e).then_some(start)
        };
        let wrapper_meta: Vec<Option<(Object, Option<usize>)>> = entries
            .iter()
            .map(|entry| {
                let resolved = doc.resolve(entry);
                let dict = resolved.as_dict()?;
                dict.get(b"PCWrap")?;
                let owner = dict.get(b"PCOwner")?.clone();
                if !matches!(&owner, Object::Ref(_)) {
                    return None;
                }
                let occurrence = dict.get(b"PCOccurrence").and_then(|v| v.as_int()).and_then(|i| usize::try_from(i).ok());
                Some((owner, occurrence))
            })
            .collect();
        let is_opening = |i: usize| {
            streams.get(i).is_some_and(|s| {
                s.read == Read::Whole
                    && replay_opening_valid(&s.data, entry_path_open[i])
                    && entry_first_op(i).is_some_and(|at| ops.get(at).is_some_and(|op| op.is("q")))
            })
        };
        let is_closing = |i: usize| {
            streams.get(i).is_some_and(|s| {
                s.read == Read::Whole && replay_closing_valid(&s.data) && entry_first_op(i).is_some_and(|at| ops.get(at).is_some_and(|op| op.is("Q")))
            })
        };
        let entry_refs: Vec<Option<pdfcraft_cos::ObjRef>> = entries
            .iter()
            .map(|entry| match entry {
                Object::Ref(id) => Some(*id),
                _ => None,
            })
            .collect();
        let mut wrappers: Vec<ReplayWrapper> = wrapper_meta
            .iter()
            .enumerate()
            .map(|(i, meta)| {
                let (owner, occurrence) = meta.as_ref()?;
                let Object::Ref(id) = owner else { return None };
                Some((*id, *occurrence, is_opening(i), is_closing(i)))
            })
            .collect();
        // A wrapper pair is removable only when its `q` and `Q` execute as a matched graphics
        // scope in the joined page content. A preceding comment or string can hide an opener,
        // and its lone closer would then pop an older scope around retained content.
        let mut paired = vec![false; entries.len()];
        for i in 0..entries.len() {
            let Some((owner, occurrence, true, false)) = wrappers[i] else { continue };
            let Some(j) = i.checked_add(2).filter(|j| *j < entries.len()) else { continue };
            let Some((close_owner, close_occurrence, false, true)) = wrappers[j] else { continue };
            if owner != close_owner || occurrence != close_occurrence {
                continue;
            }
            let (Some(q), Some(close)) = (entry_first_op(i), entry_first_op(j)) else { continue };
            if !ops.get(q).is_some_and(|op| op.is("q")) || !ops.get(close).is_some_and(|op| op.is("Q")) {
                continue;
            }
            let Some(scope) = scopes.of.get(q).copied().flatten() else { continue };
            if scopes.of.get(close).copied().flatten() == Some(scope)
                && scopes.list.get(scope).is_some_and(|s| s.closed && s.start == q && s.end == close + 1)
            {
                paired[i] = true;
                paired[j] = true;
            }
        }
        for (i, wrapper) in wrappers.iter_mut().enumerate() {
            if let Some((_, _, opening, closing)) = wrapper
                && !paired[i]
            {
                *opening = false;
                *closing = false;
            }
        }
        let mut tagged = Vec::with_capacity(entries.len());
        let mut base = Vec::with_capacity(entries.len());
        let mut wrapper_of = Vec::with_capacity(entries.len());
        for (pos, (entry, stream)) in entries.iter().zip(&streams).enumerate() {
            let wrap = wrapper_meta[pos].is_some();
            let owner = replay_owner_at(&entry_refs, &wrappers, pos);
            wrapper_of.push(owner);
            let tag = crate::place::stream_tag(doc, entry);
            let whole = wrap || tag.is_some_and(|tag| tag != "Edited") || doc.resolve(entry).as_dict().is_some_and(|d| d.get(b"PCAdded").is_some());
            tagged.push(whole);
            // A stream not read whole is kept as it is: rewriting it would lose what didn't decode.
            base.push(!whole && stream.read == Read::Whole);
        }
        let paint_positions: Vec<usize> = ops.iter().enumerate().filter_map(|(i, op)| is_paint(op).then_some(i)).collect();
        let paint_ops = paint_positions.len();
        Ok(Self {
            page,
            xobjects,
            type3_fonts,
            masked_gs,
            gs_fonts,
            gs_params,
            streams,
            pieces,
            ops,
            entries,
            tagged,
            base,
            wrapper_of,
            starts,
            op_entry,
            entry_ops,
            entry_ends_in_comment,
            paint_ops,
            paint_positions,
            scopes,
        })
    }

    fn data(&self) -> &[u8] {
        self.pieces.data()
    }

    fn entry_range(&self, e: usize) -> Range<usize> {
        let start = self.starts.get(e).copied().unwrap_or(0);
        start..start.saturating_add(self.streams.get(e).map_or(0, |s| s.data.len()))
    }

    /// The wrapper entries generated for Added entry `e`.
    fn wrappers_of(&self, e: usize) -> Vec<usize> {
        self.wrapper_of.iter().enumerate().filter_map(|(w, owner)| (*owner == Some(e)).then_some(w)).collect()
    }

    /// Wrapper entries discarded with the selected Added entries.
    fn discarded_wrappers(&self, levels: &[&Level]) -> BTreeSet<usize> {
        levels
            .iter()
            .filter_map(|level| match &level.unit {
                Unit::Entry(e) => Some(self.wrappers_of(*e)),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// Whether a byte position lies strictly inside an operator's source span, so cutting or
    /// inserting there would split that operator.
    fn split_operator_at(&self, at: usize) -> bool {
        let i = self.ops.partition_point(|op| op.span.start < at);
        i > 0 && {
            let op = &self.ops[i - 1];
            op.span.start < at && at < op.span.end
        }
    }

    /// Every scope active at the position before operator `pos`, outermost first.
    fn active(&self, pos: usize) -> Vec<usize> {
        let mut list: Vec<usize> = self
            .scopes
            .list
            .iter()
            .enumerate()
            .filter(|(_, s)| s.start < pos && (pos < s.end || (pos == s.end && !s.closed)))
            .map(|(i, _)| i)
            .collect();
        list.sort_by_key(|i| self.scopes.list[*i].start);
        list
    }

    /// Whether scope `id` clips its content before `pos`.
    fn clipped(&self, id: usize, pos: usize) -> bool {
        let scope = &self.scopes.list[id];
        (scope.start..pos.min(scope.end))
            .any(|i| self.ops.get(i).is_some_and(|op| op.is("W") || op.is("W*")) && self.scopes.of.get(i) == Some(&Some(id)))
    }

    /// Whether operator `op` is inside a graphics or text scope that is never closed.
    fn in_unclosed_scope(&self, op: usize) -> bool {
        let mut scope = self.scopes.of.get(op).copied().flatten();
        while let Some(id) = scope {
            if !self.scopes.list[id].closed {
                return true;
            }
            scope = self.scopes.list[id].parent;
        }
        false
    }

    /// Whether the only paint inside `scope` is `owned`.
    fn clean(&self, scope: usize, owned: &BTreeSet<usize>) -> bool {
        let s = &self.scopes.list[scope];
        self.clean_range(s.start..s.end, owned)
    }

    fn clean_range(&self, range: Range<usize>, owned: &BTreeSet<usize>) -> bool {
        let end = range.end.min(self.ops.len());
        let start = self.paint_positions.partition_point(|&i| i < range.start.min(end));
        let end = self.paint_positions.partition_point(|&i| i < end);
        self.paint_positions[start..end].iter().all(|i| owned.contains(i))
    }

    fn paints_in(&self, range: Range<usize>) -> Vec<usize> {
        let end = range.end.min(self.ops.len());
        let start = self.paint_positions.partition_point(|&i| i < range.start.min(end));
        let end = self.paint_positions.partition_point(|&i| i < end);
        self.paint_positions[start..end].to_vec()
    }

    /// Whether `range` closes every `q` and `BT` it opens and closes none it did not open.
    fn balanced(&self, range: &Range<usize>) -> bool {
        let (mut q, mut text) = (0usize, 0usize);
        for op in self.ops.get(range.clone()).unwrap_or_default() {
            let (depth, open) = match op.op.as_slice() {
                b"q" => (&mut q, true),
                b"Q" => (&mut q, false),
                b"BT" => (&mut text, true),
                b"ET" => (&mut text, false),
                _ => continue,
            };
            if open {
                *depth += 1;
            } else if let Some(less) = depth.checked_sub(1) {
                *depth = less;
            } else {
                return false;
            }
        }
        q == 0 && text == 0
    }

    /// Whether `range` is whole `q … Q` scopes, at most with marked-content delimiters between and
    /// around them: it sets nothing that outlives it, so it can move as it is.
    fn self_contained(&self, range: &Range<usize>) -> bool {
        let mut depth = 0usize;
        let mut scopes = 0usize;
        for op in self.ops.get(range.clone()).unwrap_or_default() {
            match op.op.as_slice() {
                b"q" => {
                    if depth == 0 {
                        scopes += 1;
                    }
                    depth += 1;
                }
                b"Q" => match depth.checked_sub(1) {
                    Some(less) => depth = less,
                    None => return false,
                },
                b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" => {}
                _ if depth > 0 => {}
                _ => return false,
            }
        }
        depth == 0 && scopes > 0
    }

    /// Whether `range` holds one end of a marked-content sequence but not the other.
    fn splits_marked_content(&self, range: &Range<usize>) -> bool {
        (range.start..range.end.min(self.ops.len())).any(|i| {
            let Some(m) = self.scopes.marked_of.get(i).copied().flatten().map(|id| &self.scopes.marked[id]) else { return false };
            let own = self.ops[i].is("BMC") || self.ops[i].is("BDC") || self.ops[i].is("EMC");
            own && (m.start < range.start || m.end > range.end || !m.closed)
        })
    }

    /// Whether operators in `range` inherit an optional-content layer opened or closed outside it.
    fn inherits_optional_content(&self, range: &Range<usize>) -> bool {
        self.inherits_marked(range, &self.scopes.marked_oc_max)
    }

    /// Whether operators in `range` inherit a structure or artifact sequence opened or closed
    /// outside it.
    fn inherits_structure(&self, range: &Range<usize>) -> bool {
        self.inherits_marked(range, &self.scopes.marked_structure_max)
    }

    fn inherits_marked(&self, range: &Range<usize>, max_end: &[usize]) -> bool {
        let len = self.ops.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return false;
        }
        max_end.get(start).is_some_and(|&e| e > start) || max_end.get(end).is_some_and(|&e| e > end)
    }

    /// Whether unselected paint would inherit a state set inside `ranges`. `BT`/`ET` reset the
    /// text matrices but not `/F1`, the colour, the named graphics state or the line parameters,
    /// so removing a range that sets them changes what is painted after it.
    fn state_leak(&self, ranges: &[Range<usize>]) -> bool {
        let mut mask = vec![false; self.ops.len()];
        for range in ranges {
            if let Some(chosen) = mask.get_mut(range.start.min(range.end)..range.end.min(self.ops.len())) {
                chosen.fill(true);
            }
        }
        let mut scan = LeakScan { sheet: self, mask, state: LeakState::default(), saved: Vec::new() };
        self.ops.iter().enumerate().any(|(i, op)| scan.leaks_at(i, op))
    }

    /// Whether moving `ranges` would separate a path from what consumes it. The current path is not
    /// part of the graphics state: `Q` does not restore it, so it is tracked apart from the `q … Q`
    /// scopes. A path built on one side of a moved range's boundary and painted (or ended by `n`,
    /// after `W`) on the other would paint a different shape, or nothing. A moved range that leaves
    /// a path open would extend the next path where it lands.
    fn splits_path(&self, ranges: &[Range<usize>]) -> bool {
        let mut mask = vec![false; self.ops.len()];
        for range in ranges {
            if let Some(chosen) = mask.get_mut(range.start.min(range.end)..range.end.min(self.ops.len())) {
                chosen.fill(true);
            }
        }
        // Which sides (moved, kept) have touched the path that is open now.
        let (mut moved, mut kept) = (false, false);
        let mut previous = false;
        for (i, op) in self.ops.iter().enumerate() {
            let side = mask[i];
            match op.op.as_slice() {
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => {
                    if side {
                        moved = true;
                    } else {
                        kept = true;
                    }
                }
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    if side {
                        moved = true;
                    } else {
                        kept = true;
                    }
                    if moved && kept {
                        return true;
                    }
                    (moved, kept) = (false, false);
                }
                _ => {
                    // A range boundary with a moved path still open: it would join the next path.
                    if side != previous && moved {
                        return true;
                    }
                }
            }
            previous = side;
        }
        moved
    }

    /// Whether an open path built by one of `ranges` is still open when a later range begins.
    fn path_across_ranges(&self, ranges: &[Range<usize>]) -> bool {
        let mut owner: Vec<Option<usize>> = vec![None; self.ops.len()];
        for (ri, range) in ranges.iter().enumerate() {
            if let Some(slot) = owner.get_mut(range.start.min(range.end)..range.end.min(self.ops.len())) {
                slot.fill(Some(ri));
            }
        }
        let mut open = false;
        let mut open_from: Option<usize> = None;
        for (i, op) in self.ops.iter().enumerate() {
            if open
                && let (Some(ri), Some(from)) = (owner[i], open_from)
                && ri != from
            {
                return true;
            }
            match op.op.as_slice() {
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => {
                    open = true;
                    open_from = owner[i];
                }
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    open = false;
                    open_from = None;
                }
                _ => {}
            }
        }
        false
    }

    /// Whether a path built by the operators of this sheet that are not in `ranges` is still open
    /// just before operator `at`.
    fn kept_path_open_before(&self, ranges: &[Range<usize>], at: usize) -> bool {
        let mut mask = vec![false; self.ops.len()];
        for range in ranges {
            if let Some(slot) = mask.get_mut(range.start.min(range.end)..range.end.min(self.ops.len())) {
                slot.fill(true);
            }
        }
        let mut open = false;
        for (i, op) in self.ops.iter().enumerate().take(at) {
            if mask.get(i).copied().unwrap_or(false) {
                continue;
            }
            match op.op.as_slice() {
                b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" | b"W" | b"W*" => open = true,
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => open = false,
                _ => {}
            }
        }
        open
    }

    /// `ranges` widened to the marked-content sequences around them whose only paint is `owned`,
    /// so the object travels with its tag. An optional-content sequence that can't be taken whole
    /// is refused: moving part of it would change what a viewer shows or hides with its layer.
    fn widened(&self, ranges: Vec<Range<usize>>, owned: &BTreeSet<usize>) -> Result<Vec<Range<usize>>, EditError> {
        let mut out: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
        for mut range in ranges {
            let mut at = self.scopes.marked_of.get(range.start).copied().flatten();
            while let Some(id) = at {
                let m = &self.scopes.marked[id];
                at = m.parent;
                if m.start == range.start && m.end == range.end {
                    continue;
                }
                let encloses = m.closed && m.start <= range.start && m.end >= range.end;
                let whole = encloses && self.scopes.marked_balanced.get(id).copied().unwrap_or(false) && self.clean_range(m.start..m.end, owned);
                if whole {
                    range = m.start..m.end;
                } else if m.oc {
                    return Err(EditError::Invalid("the object is drawn in an optional-content layer shared with other content".into()));
                } else if m.structure {
                    return Err(EditError::Invalid("the object is drawn in a structure sequence shared with other content".into()));
                }
                // A shared non-optional sequence stops the widening, but an optional-content
                // ancestor above it still has to be checked: its delimiters may lie outside.
                continue;
            }
            out.push(range);
        }
        out.sort_by_key(|r| (r.start, r.end));
        let mut kept: Vec<Range<usize>> = Vec::with_capacity(out.len());
        for range in out {
            if kept.last().is_some_and(|last| range.end <= last.end) {
                continue;
            }
            kept.push(range);
        }
        Ok(kept)
    }

    /// The level of an isolated `unit`; `own` are the bounds of the object's own operators, used
    /// when the unit has none.
    fn isolated(&self, unit: Unit, own: (usize, usize), owned: &BTreeSet<usize>) -> Result<(usize, usize, Unit), EditError> {
        match unit {
            Unit::Ops(ranges) => self.ops_level(ranges, owned),
            other => {
                let (first, end) = self.bounds(&other).unwrap_or(own);
                Ok((first, end, other))
            }
        }
    }

    /// A level of operator `ranges` (widened to the marked content around them).
    fn ops_level(&self, ranges: Vec<Range<usize>>, owned: &BTreeSet<usize>) -> Result<(usize, usize, Unit), EditError> {
        if ranges.len() > MAX_RANGES {
            return Err(EditError::Invalid("an object has too many separate parts to restack".into()));
        }
        let ranges = self.widened(ranges, owned)?;
        if ranges.iter().any(|r| self.splits_marked_content(r)) {
            return Err(EditError::Invalid(
                "the object holds only part of a marked-content sequence shared with other content, which can't be restacked".into(),
            ));
        }
        let first = ranges.first().map_or(0, |r| r.start);
        let end = ranges.last().map_or(0, |r| r.end);
        Ok((first, end, Unit::Ops(ranges)))
    }

    fn only_paint(&self, owned: &BTreeSet<usize>) -> bool {
        let owned_paint = owned.iter().filter(|i| self.ops.get(**i).is_some_and(is_paint)).count();
        owned_paint == self.paint_ops
    }

    /// The page-space transform a unit must see at the insertion point `pos`, chosen so that no
    /// clip the unit did not inherit where it was drawn applies to it.
    fn place_after(&self, mut pos: usize, keep: &BTreeSet<usize>) -> Result<usize, EditError> {
        for _ in 0..=MAX_SCOPES {
            let culprit = self.active(pos).into_iter().find(|id| self.blocks_insertion(*id, pos, keep));
            if let Some(id) = culprit {
                let end = self.scopes.list[id].end;
                if end <= pos {
                    return Err(EditError::Invalid("the page's content is nested too deeply to restack an object".into()));
                }
                pos = end;
                continue;
            }
            match self.inside_marked(pos) {
                Some(m) if self.scopes.marked[m].closed => pos = self.scopes.marked[m].end,
                Some(_) => return Err(EditError::Invalid("the object would land inside marked content that is never closed".into())),
                None => return Ok(pos),
            }
        }
        Err(EditError::Invalid("the page's content is nested too deeply to restack an object".into()))
    }

    /// [`Sheet::place_after`], for an object placed before the content at `pos`.
    fn place_before(&self, mut pos: usize, keep: &BTreeSet<usize>) -> Result<usize, EditError> {
        for _ in 0..=MAX_SCOPES {
            let culprit = self.active(pos).into_iter().find(|id| self.blocks_insertion(*id, pos, keep));
            if let Some(id) = culprit {
                let start = self.scopes.list[id].start;
                if start >= pos {
                    return Err(EditError::Invalid("the page's content is nested too deeply to restack an object".into()));
                }
                pos = start;
                continue;
            }
            match self.inside_marked(pos) {
                Some(m) => pos = self.scopes.marked[m].start,
                None => return Ok(pos),
            }
        }
        Err(EditError::Invalid("the page's content is nested too deeply to restack an object".into()))
    }

    /// Whether scope `id` rules out an insertion at `pos`: inside a text object, or under a clip
    /// the moved object was not drawn under.
    fn blocks_insertion(&self, id: usize, pos: usize, keep: &BTreeSet<usize>) -> bool {
        let text = self.ops.get(self.scopes.list[id].start).is_some_and(|op| op.is("BT"));
        text || (!keep.contains(&id) && self.clipped(id, pos))
    }

    /// The outermost marked-content sequence an insertion before operator `pos` would land in.
    fn inside_marked(&self, pos: usize) -> Option<usize> {
        let mut found = None;
        let mut at = self.scopes.marked_of.get(pos).copied().flatten();
        // The operator at `pos` belongs to a sequence that started before it.
        while let Some(id) = at {
            let m = &self.scopes.marked[id];
            if m.start < pos && (pos < m.end || !m.closed) {
                found = Some(id);
            }
            at = m.parent;
        }
        found
    }

    /// The clean scope holding every operator in `owned`, `Only` when that is the whole page,
    /// or `None` when other content shares the narrowest scope.
    fn isolate(&self, owned: &BTreeSet<usize>) -> Option<Result<Unit, ()>> {
        let min = *owned.iter().next()?;
        let max = *owned.iter().next_back()?;
        let Some(lca) = self.scopes.common(min, max) else {
            return Some(if self.only_paint(owned) { Ok(Unit::Only) } else { Err(()) });
        };
        // A scope that is never closed can't be moved whole: its end is the page's.
        if !self.scopes.list[lca].closed || !self.clean(lca, owned) {
            return Some(Err(()));
        }
        let mut best = lca;
        let mut next = self.scopes.list[lca].parent;
        while let Some(parent) = next {
            if self.scopes.list[parent].closed && self.clean(parent, owned) {
                best = parent;
                next = self.scopes.list[parent].parent;
            } else {
                break;
            }
        }
        let scope = &self.scopes.list[best];
        Some(Ok(Unit::Ops(std::iter::once(scope.start..scope.end).collect())))
    }

    /// The operator bounds of `unit` in the page's content. A unit that takes a whole scope (its
    /// `BT … ET`, or a `q … Q` around artwork) starts and ends with that scope, not with its
    /// paint operators: inserting between the paint operators would land inside the object.
    fn bounds(&self, unit: &Unit) -> Option<(usize, usize)> {
        match unit {
            Unit::Entry(entry) => Some((*self.entry_ops.get(*entry)?, self.entry_ops.get(entry + 1).copied().unwrap_or(self.ops.len()))),
            Unit::Ops(ranges) => Some((ranges.first()?.start, ranges.last()?.end)),
            Unit::Only | Unit::Blocked(_) => None,
        }
    }

    fn levels(&self, doc: &Document, index: usize, layers: Layers) -> Result<Vec<Level>, EditError> {
        let added: Vec<_> = crate::list_added(doc).into_iter().filter(|a| a.page == index).collect();
        let excluded: BTreeSet<_> = added.iter().map(|a| a.obj).collect();
        let mut levels = Vec::new();
        let mut occurrences: std::collections::HashMap<pdfcraft_cos::ObjRef, std::collections::VecDeque<usize>> = std::collections::HashMap::new();
        for (e, entry) in self.entries.iter().enumerate() {
            if let Object::Ref(id) = entry {
                occurrences.entry(*id).or_default().push_back(e);
            }
        }
        for (i, a) in added.into_iter().enumerate() {
            // The same added stream can be listed more than once; each item takes its own
            // occurrence in page order so a restack never duplicates or drops one.
            let entry = occurrences
                .get_mut(&a.obj)
                .and_then(std::collections::VecDeque::pop_front)
                .ok_or_else(|| EditError::Invalid("an added item is not one of the page's content streams".into()))?;
            let first = self.entry_ops[entry];
            let end = self.entry_ops.get(entry + 1).copied().unwrap_or(self.ops.len());
            let unit = if (first..end).any(|op| self.in_unclosed_scope(op)) {
                Unit::Blocked("the added item is drawn in a saved state that is never closed".into())
            } else if self.inherits_optional_content(&(first..end)) {
                Unit::Blocked("the added item is drawn in an optional-content layer shared with other content".into())
            } else if self.inherits_structure(&(first..end)) {
                Unit::Blocked("the added item is drawn in a structure or artifact sequence shared with other content".into())
            } else if self.splits_marked_content(&(first..end)) {
                Unit::Blocked("the added item holds only part of a marked-content sequence shared with other content".into())
            } else if !self.balanced(&(first..end)) {
                Unit::Blocked("the added item's drawing opens or closes a saved state it does not hold".into())
            } else {
                Unit::Entry(entry)
            };
            let paints = self.paints_in(first..end);
            levels.push(Level { target: ObjectTarget { kind: ObjectKind::Added, index: i }, selectable: true, first, end, unit, paints });
        }
        for (real, _, show_ops) in selectable_paragraphs(doc, index, &excluded)? {
            let owned: BTreeSet<usize> = show_ops.iter().copied().collect();
            let own_bounds = (owned.iter().next().copied().unwrap_or(0), owned.iter().next_back().map_or(0, |m| m + 1));
            let found = match self.isolate(&owned) {
                _ if owned.iter().any(|&op| self.in_unclosed_scope(op)) => {
                    Err(EditError::Invalid("the paragraph is drawn in a saved state that is never closed".into()))
                }
                Some(Ok(unit)) if show_ops.iter().all(|&op| self.scopes.text_scope(&self.ops, op).is_none_or(|t| self.clean(t, &owned))) => {
                    self.isolated(unit, own_bounds, &owned)
                }
                Some(Ok(_)) | Some(Err(())) => self.text_ranges(&owned, &show_ops).and_then(|ranges| self.ops_level(ranges, &owned)),
                None => Err(EditError::Invalid("the paragraph has no text to restack".into())),
            };
            // A paragraph that can't be moved stays a level of its own: the page's other objects
            // are still restacked around it.
            let (first, end, unit) = found.unwrap_or_else(|e| (own_bounds.0, own_bounds.1, Unit::Blocked(e.to_string())));
            let paints: Vec<usize> = owned.iter().copied().filter(|i| self.ops.get(*i).is_some_and(is_paint)).collect();
            levels.push(Level { target: ObjectTarget { kind: ObjectKind::Text, index: real }, selectable: true, first, end, unit, paints });
        }
        for (real, image) in crate::images::selectable_images(doc, index, &excluded)? {
            let op = image.paint_op();
            let owned = BTreeSet::from([op]);
            let found = match self.isolate(&owned) {
                _ if self.in_unclosed_scope(op) => Err(EditError::Invalid("the object is drawn in a saved state that is never closed".into())),
                Some(Ok(unit)) => self.isolated(unit, (op, op.saturating_add(1)), &owned),
                Some(Err(())) | None => self.ops_level(std::iter::once(op..op.saturating_add(1)).collect(), &owned),
            };
            // An image that can't move stays a level of its own: the others around it can still
            // be restacked, and asking to move it still fails.
            let (first, end, unit) = found.unwrap_or_else(|e| (op, op.saturating_add(1), Unit::Blocked(e.to_string())));
            levels.push(Level {
                target: ObjectTarget { kind: ObjectKind::Image, index: real },
                selectable: true,
                first,
                end,
                unit,
                paints: vec![op],
            });
        }
        // The listed vector graphics, under the indexes a selection names them by. A page whose
        // graphics can't be listed still restacks its text and pictures.
        for (real, graphic) in crate::graphics::page_graphics_with_layers(doc, index, layers).unwrap_or_default().into_iter().enumerate() {
            let ranges = graphic.op_ranges();
            let owned: BTreeSet<usize> = ranges.iter().flat_map(Clone::clone).filter(|i| self.ops.get(*i).is_some_and(is_paint)).collect();
            let Some(own) = ranges.first().zip(ranges.last()).map(|(a, b)| (a.start, b.end)) else { continue };
            let found = match self.isolate(&owned) {
                _ if owned.iter().any(|&op| self.in_unclosed_scope(op)) => {
                    Err(EditError::Invalid("the object is drawn in a saved state that is never closed".into()))
                }
                Some(Ok(unit)) => self.isolated(unit, own, &owned),
                Some(Err(())) | None => self.ops_level(ranges, &owned),
            };
            let (first, end, unit) = found.unwrap_or_else(|e| (own.0, own.1, Unit::Blocked(e.to_string())));
            levels.push(Level {
                target: ObjectTarget { kind: ObjectKind::Graphic, index: real },
                selectable: true,
                first,
                end,
                unit,
                paints: owned.into_iter().collect(),
            });
        }
        // Index the paint operators each level actually owns once, not each level's outer bounds:
        // a paragraph's separate drawing ranges may surround an unrelated inline image.
        let covered: BTreeSet<usize> = levels.iter().flat_map(|level| level.paints.iter().copied()).collect();
        for (op, paint) in self.ops.iter().enumerate() {
            if paint.is("BI") && !covered.contains(&op) {
                levels.push(Level {
                    target: ObjectTarget { kind: ObjectKind::Image, index: usize::MAX.saturating_sub(op) },
                    selectable: false,
                    first: op,
                    end: op.saturating_add(1),
                    unit: Unit::Blocked("an inline image can't be restacked on its own".into()),
                    paints: vec![op],
                });
            } else if !paint.is("BI") && is_paint(paint) && !covered.contains(&op) {
                levels.push(Level {
                    target: ObjectTarget { kind: ObjectKind::Image, index: usize::MAX.saturating_sub(op) },
                    selectable: false,
                    first: op,
                    end: op.saturating_add(1),
                    unit: Unit::Blocked("a vector graphic can't be restacked on its own".into()),
                    paints: vec![op],
                });
            }
        }
        levels.sort_by_key(|l| (l.first, l.end));
        Ok(levels)
    }

    /// The `BT … ET` scopes of a paragraph whose wider scope holds other content, each one
    /// holding only this paragraph's text.
    fn text_ranges(&self, owned: &BTreeSet<usize>, show_ops: &[usize]) -> Result<Vec<Range<usize>>, EditError> {
        let mut scopes = BTreeSet::new();
        for op in show_ops {
            if !self.ops.get(*op).is_some_and(|o| o.is("Tj") || o.is("TJ") || o.is("'") || o.is("\"")) {
                continue;
            }
            let scope = self
                .scopes
                .text_scope(&self.ops, *op)
                .ok_or_else(|| EditError::Invalid("this paragraph's text has no text object to move".into()))?;
            scopes.insert(scope);
        }
        if scopes.is_empty() {
            return Err(EditError::Invalid("the paragraph has no text to restack".into()));
        }
        let mut ranges = Vec::with_capacity(scopes.len());
        for id in scopes {
            if !self.clean(id, owned) {
                return Err(EditError::Invalid("this paragraph shares its text object with other text; it can't be moved above or below it".into()));
            }
            let scope = &self.scopes.list[id];
            if !scope.closed {
                return Err(EditError::Invalid("this paragraph's text object is never closed".into()));
            }
            ranges.push(scope.start..scope.end);
        }
        Ok(ranges)
    }
}

fn object_size(object: &Object) -> usize {
    match object {
        Object::Null => 4,
        Object::Bool(_) => 5,
        Object::Int(i) => i.to_string().len(),
        Object::Real(r) => r.to_string().len(),
        Object::String(s) => s.bytes.len().saturating_mul(4).saturating_add(8),
        Object::Name(n) => n.len().saturating_mul(3).saturating_add(2),
        Object::Array(a) => a.iter().fold(a.len().saturating_mul(2).saturating_add(2), |sum, o| sum.saturating_add(object_size(o))),
        Object::Dict(d) => d
            .iter()
            .fold(4usize, |sum, (key, value)| sum.saturating_add(key.len().saturating_mul(3)).saturating_add(object_size(value)).saturating_add(4)),
        Object::Ref(_) => 16,
        Object::Stream(_) => 64,
    }
}

fn op_size(op: &Op) -> usize {
    op.operands.iter().fold(op.op.len().saturating_add(op.operands.len()).saturating_add(1), |sum, o| sum.saturating_add(object_size(o)))
}

/// A place in the rebuilt content.
#[derive(Clone, Debug)]
enum Place {
    /// Between whole `/Contents` entries, before entry `e`.
    Before(usize),
    /// At a byte offset in the page's joined content.
    Offset(usize),
}

#[derive(Clone, Debug)]
enum Part {
    Bytes(Vec<u8>),
    OwnedBytes { bytes: Vec<u8>, owner: Object, owner_entry: usize },
    Entry(usize),
}

impl Sheet {
    /// The operator ranges to remove, as joined byte ranges (merged, in order).
    fn removals(&self, units: &[&Unit]) -> Result<Vec<Range<usize>>, EditError> {
        let damaged = self.streams.iter().position(|s| s.read != Read::Whole);
        let check_damage = |e: usize| -> Result<(), EditError> {
            if damaged.is_some_and(|first| e > first) {
                drawn_before_damage(&self.streams, e)?;
            }
            Ok(())
        };
        let mut bytes = Vec::new();
        for unit in units {
            let ranges = match unit {
                Unit::Ops(ranges) => ranges,
                Unit::Entry(e) => {
                    check_damage(*e)?;
                    continue;
                }
                Unit::Only => continue,
                Unit::Blocked(why) => return Err(EditError::Invalid(why.clone())),
            };
            for range in ranges {
                if !self.balanced(range) {
                    return Err(EditError::Invalid("the object's drawing opens or closes a saved state it does not hold".into()));
                }
                let first = self.ops.get(range.start).ok_or_else(|| EditError::Invalid("the object's drawing is missing".into()))?;
                let last = self.ops.get(range.end.saturating_sub(1)).ok_or_else(|| EditError::Invalid("the object's drawing is missing".into()))?;
                if range.end <= range.start || first.span.start >= last.span.end {
                    return Err(EditError::Invalid("the object's drawing is missing".into()));
                }
                bytes.push(first.span.start..last.span.end);
            }
        }
        bytes.sort_by_key(|r| (r.start, r.end));
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(bytes.len());
        for range in bytes {
            match merged.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => merged.push(range),
            }
        }
        let data_len = self.data().len();
        let mut first = 0usize;
        for range in &merged {
            if range.start >= range.end || range.end > data_len {
                return Err(EditError::Invalid("the object's drawing is missing".into()));
            }
            while first < self.entries.len() && self.entry_range(first).end <= range.start {
                first += 1;
            }
            for e in first..self.entries.len() {
                let entry = self.entry_range(e);
                if entry.start >= range.end {
                    break;
                }
                if self.tagged[e] {
                    return Err(EditError::Invalid("the object's drawing shares a content stream with content that can't move with it".into()));
                }
                if self.streams[e].read != Read::Whole {
                    return Err(EditError::Invalid("the object's drawing is in a content stream that can't be rewritten whole".into()));
                }
                check_damage(e)?;
            }
        }
        Ok(merged)
    }

    /// What opens a moved object at its new level: `q`, the clips it was drawn under, its paint
    /// state and the `cm` that restores its page-space transform from `insert` (the transform
    /// at the new level).
    fn opening(&self, frame: &Frame, insert: &Frame) -> Result<Vec<u8>, EditError> {
        let degenerate = || EditError::Invalid("the page's content has a transform that can't be restacked".into());
        let mut bytes = b"q\n".to_vec();
        let mut current = insert.ctm;
        let cm = |from: Matrix, to: Matrix| -> Result<Vec<u8>, EditError> {
            // Only equal transforms need no step: a tolerance on the step would drop a small local
            // offset under a large scale, which is a real shift on the page.
            if from.0 == to.0 {
                return Ok(Vec::new());
            }
            let step = to.then(&from.invert().ok_or_else(degenerate)?);
            if !step.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
                return Err(EditError::Invalid("the object can't be restacked there: its transform is out of range".into()));
            }
            Ok(serialize_ops(&[Op::new("cm", step.0.map(Object::Real).to_vec())]))
        };
        for clip in replayed_clips(frame, insert) {
            bytes.extend(cm(current, clip.ctm)?);
            bytes.extend(serialize_ops(&clip.path));
            bytes.extend(serialize_ops(&[Op::new(if clip.even_odd { "W*" } else { "W" }, vec![]), Op::new("n", vec![])]));
            current = clip.ctm;
        }
        for (op, anchor) in frame.paint.ops() {
            // A soft mask is placed by the transform in force at its `gs`: replay it there.
            if let Some(anchor) = anchor {
                bytes.extend(cm(current, anchor)?);
                current = anchor;
            }
            bytes.extend(serialize_ops(std::slice::from_ref(op.as_ref())));
        }
        bytes.extend(cm(current, frame.ctm)?);
        Ok(bytes)
    }

    /// One moved range, drawn at `insert` (the transform at its new level).
    ///
    /// With `bare`, a range that is whole `q … Q` scopes and lands where the same transform, clips
    /// and paint state are in force moves as it is, without another wrapper around it.
    fn wrap(&self, range: &Range<usize>, insert: &Frame, bare: bool, frames: &BTreeMap<usize, Frame>) -> Result<Vec<u8>, EditError> {
        let frame = frames.get(&range.start).ok_or_else(|| EditError::Invalid("the page's content has a transform that can't be read".into()))?;
        let data = self.data();
        let start = self.ops.get(range.start).map_or(0, |op| op.span.start);
        let end = self.ops.get(range.end.saturating_sub(1)).map_or(0, |op| op.span.end);
        if start >= end || end > data.len() {
            return Err(EditError::Invalid("the object's drawing is missing".into()));
        }
        if bare && frame.same_as(insert) {
            let mut bytes = data[start..end].to_vec();
            bytes.push(b'\n');
            return Ok(bytes);
        }
        let mut bytes = self.opening(frame, insert)?;
        bytes.extend_from_slice(&data[start..end]);
        bytes.extend_from_slice(b"\nQ\n");
        Ok(bytes)
    }

    /// How many operators [`Self::opening`] adds for `frame`.
    fn opening_ops(&self, frame: &Frame, insert: &Frame) -> usize {
        let mut count = 1usize;
        let mut current = insert.ctm;
        for clip in replayed_clips(frame, insert) {
            if current.0 != clip.ctm.0 {
                count += 1;
            }
            count += clip.path.len() + 2;
            current = clip.ctm;
        }
        for (_, anchor) in frame.paint.ops() {
            if let Some(anchor) = anchor {
                if current.0 != anchor.0 {
                    count += 1;
                }
                current = anchor;
            }
            count += 1;
        }
        if current.0 != frame.ctm.0 {
            count += 1;
        }
        count
    }

    /// Estimate the bytes [`Self::opening`] writes for `frame`, without serializing them.
    fn opening_bytes(&self, frame: &Frame, insert: &Frame) -> usize {
        let mut bytes = 4usize;
        let mut current = insert.ctm;
        for clip in replayed_clips(frame, insert) {
            if current.0 != clip.ctm.0 {
                bytes = bytes.saturating_add(128);
            }
            for op in &clip.path {
                bytes = bytes.saturating_add(op_size(op));
            }
            bytes = bytes.saturating_add(4);
            current = clip.ctm;
        }
        for (op, anchor) in frame.paint.ops() {
            if let Some(anchor) = anchor {
                if current.0 != anchor.0 {
                    bytes = bytes.saturating_add(128);
                }
                current = anchor;
            }
            bytes = bytes.saturating_add(op_size(op.as_ref()));
        }
        if current.0 != frame.ctm.0 {
            bytes = bytes.saturating_add(128);
        }
        bytes
    }

    /// The parts that draw the moved objects at their new level, in their original stream order:
    /// a range of a paragraph that lies after an image must stay after it when both move.
    fn moved_parts(
        &self,
        levels: &[&Level],
        insert: &Frame,
        frames: &BTreeMap<usize, Frame>,
        discarded_wrappers: &BTreeSet<usize>,
    ) -> Result<Vec<Part>, EditError> {
        // The insert frame is read from the original operators, so it still holds what a moved
        // `BT … ET` or loose operator sets: only a selection made wholly of self-contained scopes
        // leaves the destination as the insert frame says.
        let bare = levels.iter().all(|level| matches!(&level.unit, Unit::Ops(ranges) if ranges.iter().all(|r| self.self_contained(r))));
        let mut order: Vec<(usize, Vec<Part>)> = Vec::new();
        let replaced_wrapper_ops: usize = discarded_wrappers
            .iter()
            .map(|w| {
                let first = self.entry_ops[*w];
                let end = self.entry_ops.get(w + 1).copied().unwrap_or(self.ops.len());
                end.saturating_sub(first)
            })
            .sum();
        let mut output_ops = self.ops.len().saturating_sub(replaced_wrapper_ops);
        let too_many = || EditError::Invalid("the restacked page would have too many operators".into());
        let too_big = || EditError::Invalid("the restacked page would replay too many inherited operators".into());
        let mut replay_bytes = 0usize;
        for level in levels {
            match &level.unit {
                Unit::Entry(e) => {
                    let first = self.entry_ops[*e];
                    let end = self.entry_ops.get(e + 1).copied().unwrap_or(self.ops.len());
                    let frame =
                        frames.get(&first).ok_or_else(|| EditError::Invalid("the page's content has a transform that can't be read".into()))?;
                    let bare = frame.same_as(insert) && self.self_contained(&(first..end));
                    if !bare {
                        replay_bytes = replay_bytes.saturating_add(self.opening_bytes(frame, insert)).saturating_add(3);
                        if replay_bytes > MAX_REPLAY_BYTES {
                            return Err(too_big());
                        }
                    }
                }
                Unit::Ops(ranges) => {
                    for range in ranges {
                        let frame = frames
                            .get(&range.start)
                            .ok_or_else(|| EditError::Invalid("the page's content has a transform that can't be read".into()))?;
                        if !(bare && frame.same_as(insert)) {
                            replay_bytes = replay_bytes.saturating_add(self.opening_bytes(frame, insert)).saturating_add(3);
                            if replay_bytes > MAX_REPLAY_BYTES {
                                return Err(too_big());
                            }
                        }
                    }
                }
                Unit::Only => {}
                Unit::Blocked(why) => return Err(EditError::Invalid(why.clone())),
            }
        }
        for level in levels {
            match &level.unit {
                Unit::Entry(e) => {
                    let first = self.entry_ops[*e];
                    let end = self.entry_ops.get(e + 1).copied().unwrap_or(self.ops.len());
                    let frame =
                        frames.get(&first).ok_or_else(|| EditError::Invalid("the page's content has a transform that can't be read".into()))?;
                    let bare = frame.same_as(insert) && self.self_contained(&(first..end));
                    if !bare {
                        output_ops = output_ops.saturating_add(self.opening_ops(frame, insert).saturating_add(1));
                        if output_ops > MAX_OPERATIONS {
                            return Err(too_many());
                        }
                    }
                    let parts = if bare {
                        vec![Part::Entry(*e)]
                    } else {
                        let opening = self.opening(frame, insert)?;
                        match self.entries.get(*e).filter(|entry| matches!(entry, Object::Ref(_))).cloned() {
                            Some(owner) => vec![
                                Part::OwnedBytes { bytes: opening, owner: owner.clone(), owner_entry: *e },
                                Part::Entry(*e),
                                Part::OwnedBytes { bytes: b"\nQ\n".to_vec(), owner, owner_entry: *e },
                            ],
                            None => vec![Part::Bytes(opening), Part::Entry(*e), Part::Bytes(b"\nQ\n".to_vec())],
                        }
                    };
                    order.push((first, parts));
                }
                Unit::Ops(ranges) => {
                    for range in ranges {
                        let frame = frames
                            .get(&range.start)
                            .ok_or_else(|| EditError::Invalid("the page's content has a transform that can't be read".into()))?;
                        if !(bare && frame.same_as(insert)) {
                            output_ops = output_ops.saturating_add(self.opening_ops(frame, insert).saturating_add(1));
                            if output_ops > MAX_OPERATIONS {
                                return Err(too_many());
                            }
                        }
                        order.push((range.start, vec![Part::Bytes(self.wrap(range, insert, bare, frames)?)]));
                    }
                }
                Unit::Only => {}
                Unit::Blocked(why) => return Err(EditError::Invalid(why.clone())),
            }
        }
        order.sort_by_key(|(start, _)| *start);
        let mut out: Vec<Part> = Vec::new();
        for (_, parts) in order {
            for part in parts {
                if out.last().is_some_and(|previous| self.part_ends_in_comment(previous)) {
                    // Originally adjacent entries keep the bytes joined, so drawing a moved entry
                    // left inside the previous entry's comment stays inside it.
                    let original_successor = matches!((out.last(), &part), (Some(Part::Entry(a)), Part::Entry(b)) if *b == a + 1);
                    if !original_successor {
                        out.push(Part::Bytes(b"\n".to_vec()));
                    }
                }
                out.push(part);
            }
        }
        if out.last().is_some_and(|part| self.part_ends_in_comment(part)) {
            out.push(Part::Bytes(b"\n".to_vec()));
        }
        Ok(out)
    }

    /// The operator positions whose frames moving `levels` needs.
    fn frame_positions(&self, levels: &[&Level]) -> BTreeSet<usize> {
        let mut positions = BTreeSet::new();
        for level in levels {
            match &level.unit {
                Unit::Entry(e) => {
                    positions.insert(self.entry_ops[*e]);
                }
                Unit::Ops(ranges) => positions.extend(ranges.iter().map(|r| r.start)),
                Unit::Only | Unit::Blocked(_) => {}
            }
        }
        positions
    }

    /// Whether this part ends inside an open comment.
    fn part_ends_in_comment(&self, part: &Part) -> bool {
        match part {
            Part::Bytes(bytes) | Part::OwnedBytes { bytes, .. } => in_comment_before(bytes, bytes.len()),
            Part::Entry(e) => self.entry_ends_in_comment.get(*e).copied().unwrap_or(false),
        }
    }

    /// Whether the last part retained in `out` ends inside an open comment.
    fn ends_in_comment(&self, out: &[Part]) -> bool {
        out.last().is_some_and(|part| self.part_ends_in_comment(part))
    }

    /// Rebuild the page with `levels` moved to `place`, removing them from where they were.
    fn rebuild(
        &self,
        doc: &mut Document,
        levels: &[&Level],
        place: Place,
        insert: &Frame,
        frames: &BTreeMap<usize, Frame>,
        discarded_wrappers: &BTreeSet<usize>,
    ) -> Result<(), EditError> {
        let units: Vec<&Unit> = levels.iter().map(|l| &l.unit).collect();
        let removals = self.removals(&units)?;
        let mut removed_entries: BTreeSet<usize> = discarded_wrappers.clone();
        removed_entries.extend(levels.iter().filter_map(|level| match &level.unit {
            Unit::Entry(e) => Some(*e),
            _ => None,
        }));
        let mut pending = Some((place, self.moved_parts(levels, insert, frames, discarded_wrappers)?));
        let mut out: Vec<Part> = Vec::new();
        let mut buf: Vec<u8> = Vec::new();
        // At a confirmed cut, a new line ends any open comment so it can't swallow the inserted
        // drawing. At an untouched boundary the original bytes stay as they are.
        let flush = |buf: &mut Vec<u8>, out: &mut Vec<Part>| {
            if !buf.is_empty() {
                if !buf.ends_with(b"\n") {
                    buf.push(b'\n');
                }
                out.push(Part::Bytes(std::mem::take(buf)));
            }
        };
        let flush_raw = |buf: &mut Vec<u8>, out: &mut Vec<Part>| {
            if !buf.is_empty() {
                out.push(Part::Bytes(std::mem::take(buf)));
            }
        };
        // Streams are joined with a separator when a cut removes bytes between them, so two
        // entries' bytes must not run together (`re f` + `q` would read `re fq`). Bytes that were
        // already adjacent stay adjacent. A separator inside a comment must stay one: turning it
        // into a line break would end the comment and reveal what it hid.
        let append = |buf: &mut Vec<u8>, bytes: &[u8], in_comment: bool, adjacent: bool, join_space: bool| {
            if !bytes.is_empty() && !buf.is_empty() && !adjacent {
                if join_space {
                    buf.push(b' ');
                } else if !buf.ends_with(b"\n") {
                    buf.push(if in_comment { b' ' } else { b'\n' });
                }
            }
            buf.extend_from_slice(bytes);
        };
        let data = self.data();
        let mut comment_scan = CommentScan::with_ops(data, &self.ops);
        let mut last_end: Option<usize> = None;
        let mut removal_index = 0usize;

        for e in 0..self.entries.len() {
            // A cut in an earlier entry whose bytes were all removed belongs before this entry.
            if let Some((Place::Offset(at), parts)) = &pending
                && *at < self.entry_range(e).start
            {
                flush(&mut buf, &mut out);
                if self.ends_in_comment(&out) {
                    out.push(Part::Bytes(b"\n".to_vec()));
                }
                out.extend(parts.iter().cloned());
                last_end = None;
                pending = None;
            }
            // A pending insertion goes before this entry even when the entry itself is removed:
            // skipping it would fall through to the append at the end of the page.
            if let Some((Place::Before(at), parts)) = &pending
                && *at == e
            {
                flush(&mut buf, &mut out);
                if self.ends_in_comment(&out) {
                    out.push(Part::Bytes(b"\n".to_vec()));
                }
                out.extend(parts.iter().cloned());
                last_end = None;
                pending = None;
            }
            if removed_entries.contains(&e) {
                continue;
            }
            if !self.base[e] {
                flush_raw(&mut buf, &mut out);
                out.push(Part::Entry(e));
                last_end = None;
                continue;
            }
            let entry = self.entry_range(e);
            // Removals are sorted and merged: walk them once against this entry's bounds instead
            // of rescanning every fragment a previous removal added. Carry the cursor across base
            // streams so earlier streams' removals are not visited again for every later entry.
            while removal_index < removals.len() && removals[removal_index].end <= entry.start {
                removal_index += 1;
            }
            let mut segments = Vec::new();
            let mut at = entry.start;
            for removal in &removals[removal_index..] {
                if removal.end <= at {
                    continue;
                }
                if removal.start >= entry.end {
                    break;
                }
                if removal.start > at {
                    segments.push(at..removal.start.min(entry.end));
                }
                at = at.max(removal.end);
                if at >= entry.end {
                    break;
                }
            }
            if at < entry.end {
                segments.push(at..entry.end);
            }
            for seg in segments {
                let join_space = seg.start == entry.start && entry.start > 0 && last_end == Some(entry.start - 1);
                match &pending {
                    // The cut can fall inside a removed range: then it is before the next retained
                    // segment, not at the end of the page.
                    Some((Place::Offset(at), parts)) if *at <= seg.end => {
                        // The cut may lie inside a removed range before this retained segment:
                        // clamp it here so removed bytes are not copied back before the group.
                        let at = (*at).max(seg.start);
                        if seg.start < at {
                            append(&mut buf, &data[seg.start..at], comment_scan.at(seg.start), last_end == Some(seg.start), join_space);
                        }
                        flush(&mut buf, &mut out);
                        if self.ends_in_comment(&out) {
                            out.push(Part::Bytes(b"\n".to_vec()));
                        }
                        out.extend(parts.iter().cloned());
                        last_end = None;
                        pending = None;
                        if at < seg.end {
                            append(&mut buf, &data[at..seg.end], false, false, false);
                            last_end = Some(seg.end);
                        }
                    }
                    _ => {
                        append(&mut buf, &data[seg.start..seg.end], comment_scan.at(seg.start), last_end == Some(seg.start), join_space);
                        last_end = Some(seg.end);
                    }
                }
            }
        }
        // An insertion after all content.
        if let Some((_, parts)) = pending.take() {
            flush(&mut buf, &mut out);
            if self.ends_in_comment(&out) {
                out.push(Part::Bytes(b"\n".to_vec()));
            }
            out.extend(parts);
        }
        flush_raw(&mut buf, &mut out);

        self.write_contents(doc, out)
    }

    /// Writes the retained parts as the page's contents: new streams for the bytes, and the
    /// original entries where they were kept.
    fn write_contents(&self, doc: &mut Document, out: Vec<Part>) -> Result<(), EditError> {
        let mut entry_positions = BTreeMap::new();
        let mut position = 0usize;
        for part in &out {
            match part {
                Part::Bytes(bytes) if !bytes.is_empty() => position += 1,
                Part::OwnedBytes { bytes, .. } if !bytes.is_empty() => position += 1,
                Part::Bytes(_) | Part::OwnedBytes { .. } => {}
                Part::Entry(e) => {
                    entry_positions.insert(*e, position);
                    position += 1;
                }
            }
        }
        let mut contents: Vec<Object> = Vec::with_capacity(out.len());
        for part in out {
            match part {
                Part::Bytes(bytes) if !bytes.is_empty() => {
                    contents.push(Object::Ref(doc.add(Object::Stream(Stream::flate(Dict::new(), &bytes)))));
                }
                Part::OwnedBytes { bytes, owner, owner_entry } if !bytes.is_empty() => {
                    let occurrence = owner_occurrence(&entry_positions, owner_entry)?;
                    let mut dict = Dict::new();
                    dict.set(b"PCWrap".to_vec(), Object::Bool(true));
                    dict.set(b"PCOwner".to_vec(), owner);
                    dict.set(b"PCOccurrence".to_vec(), Object::Int(occurrence));
                    contents.push(Object::Ref(doc.add(Object::Stream(Stream::flate(dict, &bytes)))));
                }
                Part::Bytes(_) | Part::OwnedBytes { .. } => {}
                Part::Entry(e) => contents.push(self.retained_entry(doc, e, &entry_positions)?),
            }
        }
        let contents = match <[Object; 1]>::try_from(contents) {
            Ok([one]) => one,
            Err(many) => Object::Array(many),
        };
        doc.update_dict(self.page.obj, |d| d.set(b"Contents".to_vec(), contents))?;
        Ok(())
    }

    /// The entry `e` kept as it is, or re-written with the position of its owner when it is a
    /// replay wrapper.
    fn retained_entry(&self, doc: &mut Document, e: usize, entry_positions: &BTreeMap<usize, usize>) -> Result<Object, EditError> {
        let entry = self.entries.get(e).cloned().ok_or_else(|| EditError::Invalid("the page's content streams changed while restacking".into()))?;
        let Some(owner_entry) = self.wrapper_of.get(e).copied().flatten() else { return Ok(entry) };
        let occurrence = owner_occurrence(entry_positions, owner_entry)?;
        let mut dict =
            doc.resolve(&entry).as_dict().cloned().ok_or_else(|| EditError::Invalid("the restacked page's wrapper is not a stream".into()))?;
        dict.remove(b"Length");
        dict.remove(b"Filter");
        dict.remove(b"DecodeParms");
        dict.set(b"PCOccurrence".to_vec(), Object::Int(occurrence));
        let bytes = self.streams.get(e).map(|s| s.data.clone()).unwrap_or_default();
        Ok(Object::Ref(doc.add(Object::Stream(Stream::flate(dict, &bytes)))))
    }
}

/// The position of the owner entry in the rebuilt contents, as a wrapper's occurrence.
fn owner_occurrence(entry_positions: &BTreeMap<usize, usize>, owner_entry: usize) -> Result<i64, EditError> {
    entry_positions
        .get(&owner_entry)
        .copied()
        .and_then(|i| i64::try_from(i).ok())
        .ok_or_else(|| EditError::Invalid("the restacked page's wrapper has no owner entry".into()))
}

/// Progressive scanner for whether byte offsets of `data` lie inside an open `%` comment. Queries
/// in increasing order scan each byte once; a query behind the cursor falls back to a fresh scan.
struct CommentScan<'a> {
    data: &'a [u8],
    at: usize,
    depth: usize,
    hex: bool,
    escape: bool,
    comment: bool,
    /// Spans of inline-image operators: their sample bytes are data, not PDF syntax.
    inline: Vec<(usize, usize)>,
    next_inline: usize,
}

impl<'a> CommentScan<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0, depth: 0, hex: false, escape: false, comment: false, inline: Vec::new(), next_inline: 0 }
    }

    fn with_ops(data: &'a [u8], ops: &[Op]) -> Self {
        let mut scan = Self::new(data);
        scan.inline = ops.iter().filter(|op| op.inline.is_some()).map(|op| (op.span.start, op.span.end)).collect();
        scan
    }

    fn at(&mut self, at: usize) -> bool {
        let at = at.min(self.data.len());
        if at < self.at {
            self.at = 0;
            self.depth = 0;
            self.hex = false;
            self.escape = false;
            self.comment = false;
            self.next_inline = 0;
        }
        while self.at < at {
            if let Some(&(start, end)) = self.inline.get(self.next_inline) {
                if end <= self.at {
                    self.next_inline += 1;
                    continue;
                }
                if self.at >= start {
                    if at <= end {
                        self.at = end;
                        self.next_inline += 1;
                        return false;
                    }
                    self.at = end;
                    self.next_inline += 1;
                    continue;
                }
            }
            let b = self.data[self.at];
            self.at += 1;
            if self.comment {
                if b == b'\n' || b == b'\r' {
                    self.comment = false;
                }
            } else if self.depth > 0 {
                if self.escape {
                    self.escape = false;
                } else if b == b'\\' {
                    self.escape = true;
                } else if b == b'(' {
                    self.depth += 1;
                } else if b == b')' {
                    self.depth -= 1;
                }
            } else if self.hex {
                if b == b'>' {
                    self.hex = false;
                }
            } else if b == b'(' {
                self.depth = 1;
            } else if b == b'<' {
                if self.data.get(self.at) == Some(&b'<') {
                    self.at += 1;
                } else {
                    self.hex = true;
                }
            } else if b == b'%' {
                self.comment = true;
            }
        }
        self.comment
    }
}

/// Whether byte `at` of `data` is inside an open comment. String literals and hex strings are
/// skipped; their state can span line breaks, so the scan starts at the beginning of `data`.
fn in_comment_before(data: &[u8], at: usize) -> bool {
    let at = at.min(data.len());
    let mut depth = 0usize;
    let mut hex = false;
    let mut escape = false;
    let mut comment = false;
    let mut i = 0;
    while i < at {
        let b = data[i];
        if comment {
            if b == b'\n' || b == b'\r' {
                comment = false;
            }
        } else if depth > 0 {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'(' {
                depth += 1;
            } else if b == b')' {
                depth -= 1;
            }
        } else if hex {
            if b == b'>' {
                hex = false;
            }
        } else if b == b'(' {
            depth = 1;
        } else if b == b'<' {
            if data.get(i + 1) == Some(&b'<') {
                i += 1;
            } else {
                hex = true;
            }
        } else if b == b'%' {
            comment = true;
        }
        i += 1;
    }
    comment
}

/// Replay header for an Added item's preview, reconstructed from the effective frame before its
/// occurrence and applied from the page's initial state. `Some(empty)` means no header is needed.
pub(crate) fn added_preview_opening(doc: &Document, page: usize, index: usize) -> Result<Option<Vec<u8>>, EditError> {
    // Resolve only this added item's occurrence: a full inventory would also count unrelated
    // paragraphs and images that the preview does not need.
    let added: Vec<_> = crate::list_added(doc).into_iter().filter(|a| a.page == page).collect();
    let Some(target) = added.get(index) else { return Ok(None) };
    let occurrence = added[..index].iter().filter(|a| a.obj == target.obj).count();
    // An item with no replay wrapper around its occurrence needs no opening state, and must not
    // force the whole page through the decode budget just to draw its preview.
    let page_dict = pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))?.dict;
    let entries: Vec<Object> = match page_dict.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    let position = entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| match entry {
            Object::Ref(id) if *id == target.obj => Some(i),
            _ => None,
        })
        .nth(occurrence);
    let wrapped = position.is_some_and(|pos| {
        [pos.checked_sub(1), pos.checked_add(1)]
            .into_iter()
            .flatten()
            .any(|j| entries.get(j).is_some_and(|entry| crate::added::wrapper_owned_by(doc, entry, target.obj)))
    });
    if !wrapped {
        return Ok(Some(Vec::new()));
    }
    // Placement accepts up to a million operators and deeper nesting; a preview must not fail
    // at the lower restack limits on a page that never moves anything.
    let sheet = Sheet::open_with_limits(doc, page, usize::MAX, usize::MAX)?;
    let entry = sheet
        .entries
        .iter()
        .enumerate()
        .filter_map(|(e, entry)| match entry {
            Object::Ref(id) if *id == target.obj => Some(e),
            _ => None,
        })
        .nth(occurrence)
        .ok_or_else(|| EditError::Invalid("an added item is not one of the page's content streams".into()))?;
    let pos = sheet.entry_ops[entry];
    let end = sheet.entry_ops.get(entry + 1).copied().unwrap_or(sheet.ops.len());
    if sheet.inherits_optional_content(&(pos..end))
        || sheet.inherits_structure(&(pos..end))
        || sheet.splits_marked_content(&(pos..end))
        || !sheet.balanced(&(pos..end))
    {
        return Ok(None);
    }
    let mut positions = BTreeSet::new();
    positions.insert(pos);
    let frames = frames_at(&sheet.ops, &positions, &sheet.masked_gs)?;
    let Some(frame) = frames.get(&pos) else { return Ok(None) };
    let initial = Frame { ctm: Matrix::IDENTITY, paint: PaintState::default(), clips: Vec::new(), unsupported: None, bad_matrix: false };
    if frame.same_as(&initial) {
        return Ok(Some(Vec::new()));
    }
    Ok(Some(sheet.opening(frame, &initial)?))
}

/// Whether added item `index` on `page` has no paint operators after it. A move preview that
/// draws the item alone over the page without it shows it in front of later artwork otherwise.
pub fn added_is_topmost(doc: &Document, page: usize, index: usize) -> Result<bool, EditError> {
    // An added item that is the page's last content entry paints last by construction, even on
    // a page too large to open for restacking: no operator scan is needed.
    let pages = crate::page_list(doc);
    if let Some(page_doc) = pages.get(page) {
        let added = crate::added::list_added(doc);
        let on_page: Vec<_> = added.iter().filter(|a| a.page == page).collect();
        if let Some(target) = on_page.get(index) {
            let entries: Vec<Object> = match page_doc.dict.get(b"Contents") {
                Some(Object::Ref(r)) => match doc.get(*r).as_array() {
                    Some(a) => a.clone(),
                    None => vec![Object::Ref(*r)],
                },
                Some(Object::Array(a)) => a.clone(),
                Some(other) => vec![other.clone()],
                None => Vec::new(),
            };
            let occurrence = on_page[..index].iter().filter(|a| a.obj == target.obj).count();
            let selected = entries.iter().enumerate().filter_map(|(i, entry)| (entry.as_ref() == Some(target.obj)).then_some(i)).nth(occurrence);
            if selected.is_some_and(|i| i + 1 == entries.len()) {
                return Ok(true);
            }
        }
    }
    let sheet = Sheet::open(doc, page)?;
    let levels = sheet.levels(doc, page, &[])?;
    let target = ObjectTarget { kind: ObjectKind::Added, index };
    let Some(level) = levels.iter().find(|level| level.selectable && level.target == target) else {
        return Ok(false);
    };
    if sheet.streams.iter().any(|s| s.read != Read::Whole) {
        return Ok(false);
    }
    Ok(!sheet.ops.iter().enumerate().skip(level.end).any(|(_, op)| is_paint(op)))
}

/// Restack objects on `page` (0-based) as one undoable rewrite. The group keeps its own paint
/// order and moves above or below the object it is next to, or to the page's front or back.
/// Returns whether anything moved: an object already at the end it is sent to changes nothing.
pub fn restack_objects(doc: &mut Document, page: usize, targets: &[ObjectTarget], direction: Restack) -> Result<bool, EditError> {
    restack_inner(doc, page, targets, direction, false, &[]).map(|(moved, _)| moved)
}

/// The viewer's layer visibility overrides: the vector graphic indexes of a selection count the
/// graphics those leave listed.
type Layers<'a> = &'a [(ObjRef, bool)];

/// [`restack_objects`] with the viewer layer overrides the targets were listed with.
pub fn restack_objects_with_layers(
    doc: &mut Document,
    page: usize,
    targets: &[ObjectTarget],
    direction: Restack,
    layers: &[(ObjRef, bool)],
) -> Result<bool, EditError> {
    restack_inner(doc, page, targets, direction, false, layers).map(|(moved, _)| moved)
}

/// [`restack_objects`], and where each of `targets` is listed afterwards, as `(before, after)`
/// pairs, for a caller that keeps a selection on the objects it moved. Objects that look alike
/// (two pictures in one box) are told apart by this, not by their geometry. The mapping comes from
/// the restack itself, so it can't differ from what was done; nothing moved gives no pairs.
pub fn restack_objects_mapped(
    doc: &mut Document,
    page: usize,
    targets: &[ObjectTarget],
    direction: Restack,
) -> Result<(bool, Vec<(ObjectTarget, ObjectTarget)>), EditError> {
    restack_inner(doc, page, targets, direction, true, &[])
}

/// [`restack_objects_mapped`] with the viewer layer overrides the targets were listed with.
pub fn restack_objects_mapped_with_layers(
    doc: &mut Document,
    page: usize,
    targets: &[ObjectTarget],
    direction: Restack,
    layers: &[(ObjRef, bool)],
) -> Result<(bool, Vec<(ObjectTarget, ObjectTarget)>), EditError> {
    restack_inner(doc, page, targets, direction, true, layers)
}

/// The error for a page whose content can't be read whole.
fn damage_error() -> EditError {
    EditError::Invalid("the page has a content stream that is damaged or can't be decoded, so the object can't be restacked alone".into())
}

/// The error for a move that would cross more than one level.
fn too_far() -> EditError {
    EditError::Invalid(
        "the object can't move just one level here: the next object is drawn together with another one; bring it to the front or send it to the back instead"
            .into(),
    )
}

/// Whether `error` refused a restack only because it would cross more than one level: the front
/// and the back may still be reachable.
pub fn restack_refused_one_level(error: &EditError) -> bool {
    error.to_string() == too_far().to_string()
}

/// The error for a cut that would land inside a compatibility section.
fn compat_cut_error() -> EditError {
    EditError::Invalid("the object can't be inserted outside a compatibility section; it can't be restacked alone".into())
}

/// The error for a move that would separate a path from the operator that paints it.
fn path_split_error() -> EditError {
    EditError::Invalid("moving this object would separate a path from the operator that paints it; it can't be restacked alone".into())
}

/// The error for a page transform that can't be read.
fn transform_error() -> EditError {
    EditError::Invalid("the page's content has a transform that can't be read".into())
}

/// The sorted indexes of the levels that `targets` select.
fn selected_indexes(levels: &[Level], targets: &[ObjectTarget]) -> Result<Vec<usize>, EditError> {
    let mut indexes = Vec::with_capacity(targets.len());
    for target in targets {
        let index = levels
            .iter()
            .position(|l| l.selectable && l.target == *target)
            .ok_or_else(|| EditError::Invalid("a selected object no longer exists; select the object again".into()))?;
        if !indexes.contains(&index) {
            indexes.push(index);
        }
    }
    if indexes.is_empty() {
        return Err(EditError::Invalid("no object is selected".into()));
    }
    indexes.sort_unstable();
    Ok(indexes)
}

/// The operator ranges that the selected levels cover.
fn moved_ranges_of(selected: &[&Level]) -> Vec<Range<usize>> {
    selected
        .iter()
        .flat_map(|level| match &level.unit {
            Unit::Ops(ranges) => ranges.clone(),
            Unit::Entry(_) => std::iter::once(level.first..level.end).collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// Whether an unread stream lies on the side of the page that `direction` moves towards.
fn endpoint_blocked(sheet: &Sheet, selected: &[&Level], direction: Restack) -> bool {
    let min_start = selected.iter().map(|l| l.first).min().unwrap_or(0);
    let max_end = selected.iter().map(|l| l.end).max().unwrap_or(0);
    let first_entry = sheet.op_entry.get(min_start).copied().unwrap_or(sheet.entries.len());
    let last_entry = sheet.op_entry.get(max_end.saturating_sub(1)).copied().unwrap_or(sheet.entries.len());
    let unread_before = sheet.streams.iter().enumerate().take(first_entry.saturating_add(1)).any(|(_, s)| s.read != Read::Whole);
    let unread_after = sheet.streams.iter().enumerate().skip(last_entry).any(|(_, s)| s.read != Read::Whole);
    match direction {
        Restack::Front | Restack::Forward => unread_after,
        Restack::Back | Restack::Backward => unread_before,
    }
}

/// Whether unselectable paint lies between the members of the selection. Unselectable paint
/// between two members is crossed by moving the group as one; paint of a selected blocked level
/// is still part of the selection for this endpoint check.
fn paint_between(sheet: &Sheet, selected: &[&Level], min_start: usize, max_end: usize) -> bool {
    let mut selected_paint_mask = vec![false; sheet.ops.len()];
    for level in selected {
        for &i in &level.paints {
            if let Some(chosen) = selected_paint_mask.get_mut(i) {
                *chosen = true;
            }
        }
    }
    let selected_paint = |i: usize| selected_paint_mask.get(i).copied().unwrap_or(false);
    (min_start..max_end).any(|i| !selected_paint(i) && sheet.ops.get(i).is_some_and(is_paint))
}

/// Per operator: whether it is removed from where it was, as a moved operator or a wrapper that
/// goes with the selection.
fn discarded_mask(sheet: &Sheet, moved_ranges: &[Range<usize>], discarded_wrappers: &BTreeSet<usize>) -> Vec<bool> {
    let mut moved_mask = vec![false; sheet.ops.len()];
    for range in moved_ranges {
        if let Some(chosen) = moved_mask.get_mut(range.start.min(range.end)..range.end.min(sheet.ops.len())) {
            chosen.fill(true);
        }
    }
    let mut wrapper_mask = vec![false; sheet.ops.len()];
    for w in discarded_wrappers {
        let first = sheet.entry_ops[*w];
        let end = sheet.entry_ops.get(w + 1).copied().unwrap_or(sheet.ops.len());
        if let Some(chosen) = wrapper_mask.get_mut(first.min(end)..end.min(sheet.ops.len())) {
            chosen.fill(true);
        }
    }
    moved_mask.iter().zip(&wrapper_mask).map(|(moved, wrapper)| *moved || *wrapper).collect()
}

/// The names of the graphics states a frame has applied.
fn gs_names(frame: &Frame) -> BTreeSet<Vec<u8>> {
    frame.paint.gs.iter().filter_map(|(_, op, _)| op.back(0).and_then(Object::as_name).map(<[u8]>::to_vec)).collect()
}

/// What a restack of a selection needs to know about the page, worked out once.
struct Plan<'a> {
    sheet: &'a Sheet,
    levels: &'a [Level],
    direction: Restack,
    selected: Vec<&'a Level>,
    selected_level: Vec<bool>,
    moved_ranges: Vec<Range<usize>>,
    discarded_wrappers: BTreeSet<usize>,
    /// Per operator: whether it is removed from where it was.
    discarded: Vec<bool>,
    /// The first and the last selected level.
    first: usize,
    last: usize,
    /// Whether the selected levels are contiguous.
    contiguous: bool,
    min_start: usize,
    max_end: usize,
    /// Back sits above the backgrounds and watermarks already at the start.
    back_floor: usize,
    paint_between: bool,
    endpoint_blocked: bool,
    /// The text object each level's first operator is in.
    text_scopes: Vec<Option<usize>>,
}

impl<'a> Plan<'a> {
    fn new(doc: &Document, sheet: &'a Sheet, levels: &'a [Level], direction: Restack, indexes: &[usize]) -> Self {
        let mut selected_level = vec![false; levels.len()];
        for i in indexes {
            if let Some(chosen) = selected_level.get_mut(*i) {
                *chosen = true;
            }
        }
        let selected: Vec<&Level> = indexes.iter().filter_map(|i| levels.get(*i)).collect();
        let moved_ranges = moved_ranges_of(&selected);
        let discarded_wrappers = sheet.discarded_wrappers(&selected);
        let (first, last) = (indexes[0], indexes[indexes.len() - 1]);
        // A group only counts as already at an end when its members are contiguous there: with
        // `A, B, C` selected as `A, C`, `B` lies between them and must still be crossed.
        let contiguous = (first..=last).all(|i| selected_level[i]);
        // Back sits above the backgrounds and watermarks already at the start, as it always has.
        let behind = [crate::marks::MarkKind::Background.tag(), crate::marks::MarkKind::Watermark.tag()];
        let back_after = sheet.entries.iter().take_while(|e| crate::place::stream_tag(doc, e).is_some_and(|t| behind.contains(&t.as_str()))).count();
        let back_floor = sheet.entry_ops.get(back_after).copied().unwrap_or(sheet.ops.len());
        let min_start = selected.iter().map(|l| l.first).min().unwrap_or(0);
        let max_end = selected.iter().map(|l| l.end).max().unwrap_or(0);
        let paint_between = paint_between(sheet, &selected, min_start, max_end);
        let endpoint_blocked = endpoint_blocked(sheet, &selected, direction);
        let discarded = discarded_mask(sheet, &moved_ranges, &discarded_wrappers);
        // Paragraphs that share one text object are a single drawing, crossed together.
        let text_scopes = levels.iter().map(|l| sheet.scopes.text_scope(&sheet.ops, l.first)).collect();
        Plan {
            sheet,
            levels,
            direction,
            selected,
            selected_level,
            moved_ranges,
            discarded_wrappers,
            discarded,
            first,
            last,
            contiguous,
            min_start,
            max_end,
            back_floor,
            paint_between,
            endpoint_blocked,
            text_scopes,
        }
    }

    fn discarded_op(&self, i: usize) -> bool {
        self.discarded.get(i).copied().unwrap_or(false)
    }

    fn paint_after(&self, end: usize) -> bool {
        self.sheet.ops.iter().enumerate().skip(end).any(|(_, op)| is_paint(op))
    }

    fn paint_before(&self, start: usize) -> bool {
        self.sheet.ops.iter().enumerate().take(start).skip(self.back_floor).any(|(_, op)| is_paint(op))
    }

    /// Whether the selection is already at the end `direction` sends it to.
    fn nothing_to_do(&self) -> bool {
        let above_back_floor = self.levels[..self.first].iter().all(|level| level.end <= self.back_floor);
        match self.direction {
            Restack::Front => self.contiguous && self.last + 1 >= self.levels.len() && !self.paint_between && !self.paint_after(self.max_end),
            Restack::Back => self.contiguous && above_back_floor && !self.paint_between && !self.paint_before(self.min_start),
            // A group with an unselected level between its members is not at an end: the member on the
            // edge still has to cross that level. A paragraph interleaved with the selection can
            // still paint after it even when its first operator sorts before it.
            Restack::Forward => self.contiguous && self.last + 1 >= self.levels.len() && !self.paint_between && !self.paint_after(self.max_end),
            Restack::Backward => self.contiguous && self.first == 0 && !self.paint_between,
        }
    }

    /// Whether a level that is not selected still lies above the selection.
    fn unselected_above(&self) -> bool {
        self.levels.iter().enumerate().any(|(i, l)| !self.selected_level[i] && l.end > self.max_end)
    }

    /// Checks a Forward request that has no destination above the last level. Interleaved levels
    /// below still make the one-level move ambiguous.
    fn check_top_settled(&self) -> Result<(), EditError> {
        if !self.contiguous || self.paint_between || self.unselected_above() {
            return Err(too_far());
        }
        if self.endpoint_blocked {
            return Err(damage_error());
        }
        Ok(())
    }

    /// Checks that moving the ranges keeps the state and the path they leave behind intact.
    fn check_leaks(&self) -> Result<(), EditError> {
        // A following text object can inherit a font this move would take away; the check is after the
        // no-op branch so a request that changes nothing is still reported as unchanged.
        if self.sheet.state_leak(&self.moved_ranges) {
            return Err(EditError::Invalid(
                "moving this object would take away a font, colour or graphics state that later paint inherits; it can't be restacked alone".into(),
            ));
        }
        // The current path outlives `Q`: a path built on one side of a moved range and consumed on the
        // other would paint a different shape, or nothing.
        if self.sheet.splits_path(&self.moved_ranges) {
            return Err(path_split_error());
        }
        Ok(())
    }

    /// The operators that stay active where the selection is cut out.
    fn keep(&self) -> BTreeSet<usize> {
        let mut keep = BTreeSet::new();
        for level in &self.selected {
            keep.extend(self.sheet.active(level.first));
        }
        keep
    }

    fn same_text(&self, a: usize, b: usize) -> bool {
        matches!((self.text_scopes[a], self.text_scopes[b]), (Some(x), Some(y)) if x == y)
    }

    /// Whether landing at `op` would make a move cross a level in `unchecked` that the move from
    /// `base` did not.
    fn crosses_unselected(&self, op: usize, base: usize, unchecked: &[&Level]) -> bool {
        let group = self.selected.len() > 1;
        let cross = |range: &std::ops::Range<usize>, occupied: std::ops::Range<usize>, at: usize| -> bool {
            let old_before = range.end <= occupied.start;
            let old_after = range.start >= occupied.end;
            let new_before = occupied.start >= at;
            let new_after = occupied.end <= at;
            if !(old_before || old_after) || !(new_before || new_after) {
                return true;
            }
            (old_before && new_after) || (old_after && new_before)
        };
        let crossed_any =
            |occupied: &std::ops::Range<usize>, at: usize| -> bool { self.moved_ranges.iter().any(|range| cross(range, occupied.clone(), at)) };
        unchecked.iter().any(|level| {
            let check = |occupied: &std::ops::Range<usize>| -> bool {
                if !crossed_any(occupied, op) {
                    return false;
                }
                if !crossed_any(occupied, base) {
                    return true;
                }
                // Crossings already present at the initial cut are allowed only to gather a
                // group's members, inside the group's original paint span.
                !(group && occupied.start >= self.min_start && occupied.end <= self.max_end)
            };
            if level.paints.is_empty() {
                match &level.unit {
                    Unit::Ops(ranges) => ranges.iter().any(&check),
                    _ => check(&(level.first..level.end)),
                }
            } else {
                level.paints.iter().any(|&paint| check(&(paint..paint.saturating_add(1))))
            }
        })
    }

    /// The levels that are not selected, with their indexes.
    fn unselected_levels(&self) -> Vec<(usize, &'a Level)> {
        self.levels.iter().enumerate().filter(|(i, _)| !self.selected_level[*i]).collect()
    }

    /// The cut and the insertion point for the direction, or `None` when nothing moves.
    fn destination_cut(&self, keep: &BTreeSet<usize>) -> Result<Option<(usize, usize)>, EditError> {
        let sheet = self.sheet;
        Ok(match self.direction {
            Restack::Front => Some((sheet.ops.len(), sheet.ops.len())),
            Restack::Back => {
                // Above backgrounds and watermarks already at the start, below everything else.
                let op = sheet.place_before(self.back_floor, keep)?;
                if op < self.back_floor {
                    return Err(EditError::Invalid(
                        "the object can't move behind the background without changing its clip; it can't be restacked alone".into(),
                    ));
                }
                Some((op, op))
            }
            Restack::Forward => self.forward_cut(keep)?.map(|op| (op, op)),
            Restack::Backward => self.backward_cut(keep)?.map(|op| (op, op)),
        })
    }

    /// The cut for a move up one level, or `None` when the selection is already at the top.
    fn forward_cut(&self, keep: &BTreeSet<usize>) -> Result<Option<usize>, EditError> {
        // A blocked neighbour (a paragraph sharing its text object, say) is crossed like any
        // other: `place_after` leaves its `BT … ET` and marked content. A group whose top
        // member is already last goes to the front.
        match self.levels.get(self.last + 1) {
            Some(anchor) => self.forward_cut_above(anchor, keep).map(Some),
            None => {
                // No neighbour above: a contiguous group already at the top stays put; an
                // interleaved selection cannot move exactly one level.
                self.check_top_settled()?;
                Ok(None)
            }
        }
    }

    /// The cut above the level `anchor`, just after the selection.
    fn forward_cut_above(&self, anchor: &Level, keep: &BTreeSet<usize>) -> Result<usize, EditError> {
        let sheet = self.sheet;
        let anchor_index = self.last + 1;
        let cut = match &anchor.unit {
            Unit::Entry(e) => sheet
                .wrappers_of(*e)
                .into_iter()
                .filter(|w| *w > *e)
                .max()
                .map_or(anchor.end, |w| sheet.entry_ops.get(w + 1).copied().unwrap_or(sheet.ops.len())),
            _ => anchor.end,
        };
        let cut = past_compat_section(&sheet.ops, cut);
        let mut op = sheet.place_after(cut, keep)?;
        // `place_after` can move the cut past a clip or marked-content scope into a
        // compatibility section: resolve it outside and re-place until stable.
        for _ in 0..=MAX_SCOPES {
            let Some(start) = compat_section_before(&sheet.ops, op) else { break };
            let next = past_compat_section(&sheet.ops, start.max(op));
            if next <= op {
                return Err(compat_cut_error());
            }
            op = sheet.place_after(next, keep)?;
        }
        if compat_section_before(&sheet.ops, op).is_some() {
            return Err(compat_cut_error());
        }
        // One level means the neighbour only: a cut moved past a shared sequence or
        // clipped scope would also cross another independent level.
        let unchecked: Vec<&Level> = self
            .unselected_levels()
            .iter()
            .filter(|(i, level)| *i != anchor_index && !self.same_text(anchor_index, *i) && level.end > self.min_start)
            .map(|(_, level)| *level)
            .collect();
        if self.crosses_unselected(op, anchor.end, &unchecked) {
            return Err(too_far());
        }
        Ok(op)
    }

    /// The cut for a move down one level, or `None` when the selection is already at the back.
    fn backward_cut(&self, keep: &BTreeSet<usize>) -> Result<Option<usize>, EditError> {
        match self.first.checked_sub(1).and_then(|i| self.levels.get(i)) {
            Some(anchor) => self.backward_cut_below(anchor, keep).map(Some),
            None => {
                // No neighbour below: a contiguous group already at the back stays put; an
                // interleaved selection or paragraph cannot move exactly one level.
                if !self.contiguous || self.paint_between {
                    return Err(too_far());
                }
                if self.endpoint_blocked {
                    return Err(damage_error());
                }
                Ok(None)
            }
        }
    }

    /// The cut below the level `anchor`, just before the selection.
    fn backward_cut_below(&self, anchor: &Level, keep: &BTreeSet<usize>) -> Result<usize, EditError> {
        let sheet = self.sheet;
        let anchor_index = self.first - 1;
        // An Added item's opening `q`/`cm` replay wrapper is the entry before its
        // content entry: land below the wrapper, not inside the anchor's transform.
        let wrapper_start = match &anchor.unit {
            Unit::Entry(e) => sheet.wrappers_of(*e).into_iter().filter(|w| *w < *e).min().map(|w| sheet.entry_ops[w]),
            _ => None,
        };
        let mut cut = wrapper_start.unwrap_or(anchor.first);
        // Inserting before the neighbour inside a compatibility section would split
        // it: resolve the cut before `BX`, then the crossing check refuses if that
        // also crosses another level.
        if let Some(bx) = compat_section_before(&sheet.ops, cut) {
            cut = bx;
        }
        let op = sheet.place_before(cut, keep)?;
        if wrapper_start.is_some() && op != cut {
            return Err(too_far());
        }
        if compat_section_before(&sheet.ops, op).is_some() {
            return Err(compat_cut_error());
        }
        let unchecked: Vec<&Level> = self
            .unselected_levels()
            .iter()
            .filter(|(i, level)| *i != anchor_index && !self.same_text(anchor_index, *i) && level.end > op && level.first < self.max_end)
            .map(|(_, level)| *level)
            .collect();
        if self.crosses_unselected(op, anchor.first, &unchecked) {
            return Err(too_far());
        }
        Ok(op)
    }

    /// Checks that the cut at `pos` lands outside every scope and section that would swallow it.
    fn check_cut(&self, pos: usize) -> Result<(), EditError> {
        let sheet = self.sheet;
        // The final cut must stay outside every compatibility section, including an unclosed one at
        // EOF for a Front move, so later moves never inherit part of a section.
        if compat_section_before(&sheet.ops, pos).is_some() {
            return Err(compat_cut_error());
        }
        // An insertion cut inside a graphics or text scope that is never closed would inherit that scope.
        if sheet.scopes.list.iter().any(|s| !s.closed && s.start < pos) {
            return Err(EditError::Invalid("the object would land inside a scope that is never closed; it can't be restacked alone".into()));
        }
        self.check_compat_sections()?;
        // The end of the page lies inside any sequence that is never closed: whatever direction put the
        // object there, it would take the visibility of that layer.
        if pos >= sheet.ops.len() && sheet.scopes.marked.iter().any(|m| !m.closed) {
            return Err(EditError::Invalid("the object would land inside marked content that is never closed".into()));
        }
        Ok(())
    }

    /// A compatibility section (`BX … EX`) protects unrecognized operators from readers that reject
    /// them. A move that has a destination must keep the section whole or refuse.
    fn check_compat_sections(&self) -> Result<(), EditError> {
        let sheet = self.sheet;
        let moved_ranges = &self.moved_ranges;
        let mut compat: Vec<Range<usize>> = Vec::new();
        let mut bx_open: Vec<usize> = Vec::new();
        for (i, op) in sheet.ops.iter().enumerate() {
            if op.is("BX") {
                bx_open.push(i);
            } else if op.is("EX")
                && let Some(start) = bx_open.pop()
            {
                compat.push(start..i + 1);
            }
        }
        for start in bx_open {
            if moved_ranges.iter().any(|r| r.start <= start && r.end > start) {
                return Err(EditError::Invalid(
                    "moving this object would move an unmatched compatibility section; it can't be restacked alone".into(),
                ));
            }
            compat.push(start..sheet.ops.len());
        }
        if compat.iter().any(|section| {
            moved_ranges.iter().any(|r| r.start < section.end && r.end > section.start)
                && !moved_ranges.iter().any(|r| r.start <= section.start && r.end >= section.end)
        }) {
            return Err(EditError::Invalid(
                "moving this object would separate an operator from its compatibility section; it can't be restacked alone".into(),
            ));
        }
        Ok(())
    }

    /// Where the moved block lands: the place, the entry it is in, and the cut among the original
    /// operators.
    fn landing(&self, pos: usize, insert_op: usize) -> Result<(Place, usize, usize), EditError> {
        let sheet = self.sheet;
        let (place, at_entry) = if pos >= sheet.ops.len() {
            (Place::Offset(sheet.data().len()), sheet.entries.len())
        } else {
            let entry = sheet.op_entry[pos];
            // An added stream moves whole: a cut inside it is placed before the whole stream instead,
            // below the content it has to go above, so the requested order can't be kept.
            if !sheet.base[entry] && insert_op != sheet.entry_ops[entry] {
                return Err(EditError::Invalid(
                    "the object can't be moved above this content: its stream is moved whole, so it would land below it".into(),
                ));
            }
            if !sheet.base[entry] && CommentScan::with_ops(sheet.data(), &sheet.ops).at(sheet.starts[entry]) {
                return Err(EditError::Invalid(
                    "the object can't be moved before a stream whose start splits a comment; it can't be restacked alone".into(),
                ));
            }
            (if sheet.base[entry] { Place::Offset(sheet.ops[pos].span.start) } else { Place::Before(entry) }, entry)
        };
        if let Place::Before(e) = &place
            && sheet.split_operator_at(sheet.entry_range(*e).start)
        {
            return Err(EditError::Invalid("the object can't be inserted before this stream without splitting one of its operators".into()));
        }
        // Where the moved block is inserted among the original operators.
        let cut = match &place {
            Place::Before(e) => sheet.entry_ops.get(*e).copied().unwrap_or(sheet.ops.len()),
            Place::Offset(_) => pos.min(sheet.ops.len()),
        };
        // What isn't read whole hides what the content after it is drawn in.
        if sheet.scopes.list.iter().any(|scope| !scope.closed && scope.start < cut) {
            return Err(EditError::Invalid("the object would land inside a content scope that is never closed".into()));
        }
        drawn_before_damage(&sheet.streams, at_entry)?;
        Ok((place, at_entry, cut))
    }

    /// The frames of the destination, read from the operators that remain at the cut, and the
    /// position of the cut among them. The selected operators are removed before the moved block
    /// is inserted, so their transforms must not shift the block when it lands.
    fn destination_frames(&self, cut: usize) -> Result<(BTreeMap<usize, Frame>, usize), EditError> {
        let sheet = self.sheet;
        let kept_cut = (0..cut).filter(|i| !self.discarded_op(*i)).count();
        let remaining: Vec<Op> = sheet.ops.iter().enumerate().take(cut).filter(|(i, _)| !self.discarded_op(*i)).map(|(_, op)| op.clone()).collect();
        let destination_positions = BTreeSet::from([kept_cut]);
        let destination = frames_at(&remaining, &destination_positions, &sheet.masked_gs)?;
        Ok((destination, kept_cut))
    }

    /// A whole Added entry can move only when neither end splits an operator, and inserting before
    /// a whole entry must not land inside one either. A comment boundary between entries that stay
    /// adjacent in the moved output is internal to one intact moved block, so only the block's
    /// outer boundaries are checked against the comment scanner.
    fn check_moved_entries(&self, moved: &[Part]) -> Result<(), EditError> {
        let sheet = self.sheet;
        let mut adjacent_entries = BTreeSet::new();
        for pair in moved.windows(2) {
            if let [Part::Entry(a), Part::Entry(b)] = pair
                && *b == *a + 1
            {
                adjacent_entries.insert((*a, *b));
            }
        }
        let moved_entries: BTreeSet<usize> = self
            .selected
            .iter()
            .filter_map(|level| match &level.unit {
                Unit::Entry(e) => Some(*e),
                _ => None,
            })
            .collect();
        let mut retained_suffix = vec![false; sheet.entries.len() + 1];
        for e in (0..sheet.entries.len()).rev() {
            retained_suffix[e] = retained_suffix[e + 1] || (!moved_entries.contains(&e) && !self.discarded_wrappers.contains(&e));
        }
        let mut source_comments = CommentScan::with_ops(sheet.data(), &sheet.ops);
        for level in &self.selected {
            if let Unit::Entry(e) = &level.unit {
                let range = sheet.entry_range(*e);
                if sheet.split_operator_at(range.start) || sheet.split_operator_at(range.end) {
                    return Err(EditError::Invalid(
                        "the added item shares an operator with content in another stream; it can't be restacked alone".into(),
                    ));
                }
                let joins_previous = e.checked_sub(1).is_some_and(|previous| adjacent_entries.contains(&(previous, *e)));
                let joins_next = adjacent_entries.contains(&(*e, *e + 1));
                if !joins_previous && source_comments.at(sheet.starts[*e]) {
                    return Err(EditError::Invalid(
                        "the added item starts inside a comment from the content before it; it can't be restacked alone".into(),
                    ));
                }
                if !joins_next && source_comments.at(range.end) && retained_suffix.get(*e + 1).copied().unwrap_or(false) {
                    return Err(EditError::Invalid(
                        "the added item ends inside a comment that continues into the content after it; it can't be restacked alone".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whether every selected level can land with a path left open at the destination untouched.
    /// A path left open where the object lands is consumed by the clip or paint the moved block
    /// brings. Only a range that travels bare (same frame at its start as at the destination) and
    /// has no path operator leaves the open path alone.
    fn leaves_path_alone(&self, frames: &BTreeMap<usize, Frame>, insert_frame: &Frame, group_bare: bool) -> bool {
        let sheet = self.sheet;
        self.selected.iter().all(|level| match &level.unit {
            Unit::Ops(ranges) => ranges.iter().all(|r| {
                !sheet.ops[r.clone()].iter().any(is_path_op)
                    && frames
                        .get(&r.start)
                        .is_some_and(|frame| (group_bare && frame.same_as(insert_frame)) || replayed_clips(frame, insert_frame).is_empty())
            }),
            Unit::Entry(e) => {
                let first = sheet.entry_ops[*e];
                let end = sheet.entry_ops.get(e + 1).copied().unwrap_or(sheet.ops.len());
                frames.get(&first).is_some_and(|frame| {
                    (frame.same_as(insert_frame) && sheet.self_contained(&(first..end))) || replayed_clips(frame, insert_frame).is_empty()
                }) && !sheet.ops[first..end.min(sheet.ops.len())].iter().any(is_path_op)
            }
            _ => false,
        })
    }

    /// Whether the move would replay clips over a path that stays open across the moved ranges.
    fn breaks_path(&self, frames: &BTreeMap<usize, Frame>, insert_frame: &Frame, group_bare: bool) -> bool {
        let sheet = self.sheet;
        self.selected.iter().any(|level| match &level.unit {
            Unit::Ops(ranges) => ranges.iter().any(|r| {
                frames
                    .get(&r.start)
                    .is_some_and(|frame| !(group_bare && frame.same_as(insert_frame)) && !replayed_clips(frame, insert_frame).is_empty())
            }),
            Unit::Entry(e) => {
                let first = sheet.entry_ops[*e];
                let end = sheet.entry_ops.get(e + 1).copied().unwrap_or(sheet.ops.len());
                frames.get(&first).is_some_and(|frame| {
                    !(frame.same_as(insert_frame) && sheet.self_contained(&(first..end))) && !replayed_clips(frame, insert_frame).is_empty()
                })
            }
            _ => false,
        })
    }

    /// Checks that the moved block does not separate a path from the operator that consumes it.
    fn check_paths(&self, frames: &BTreeMap<usize, Frame>, insert_frame: &Frame, insert_op: usize) -> Result<(), EditError> {
        let sheet = self.sheet;
        let group_bare = self.selected.iter().all(|level| matches!(&level.unit, Unit::Ops(ranges) if ranges.iter().all(|r| sheet.self_contained(r))));
        let leaves_path_alone = self.leaves_path_alone(frames, insert_frame, group_bare);
        if sheet.path_across_ranges(&self.moved_ranges) && self.breaks_path(frames, insert_frame, group_bare) {
            return Err(path_split_error());
        }
        if !leaves_path_alone && sheet.kept_path_open_before(&self.moved_ranges, insert_op) {
            return Err(path_split_error());
        }
        Ok(())
    }

    /// Whether the moved text would draw with a font it does not set while the destination has one.
    /// A destination font cannot be unset by restating a source frame that had none: a moved
    /// Form or text that inherits the source font would draw with the destination font instead.
    fn inherited_font_needed(&self, frames: &BTreeMap<usize, Frame>) -> bool {
        let sheet = self.sheet;
        self.selected.iter().any(|level| match &level.unit {
            Unit::Ops(ranges) => ranges.iter().any(|range| {
                frames.get(&range.start).is_some_and(|frame| frame.paint.font.is_none())
                    && range_needs_inherited_font(&sheet.xobjects, &sheet.gs_fonts, &sheet.ops, range.clone())
            }),
            Unit::Entry(entry) => {
                let first = sheet.entry_ops[*entry];
                let end = sheet.entry_ops.get(entry + 1).copied().unwrap_or(sheet.ops.len());
                frames.get(&first).is_some_and(|frame| frame.paint.font.is_none())
                    && range_needs_inherited_font(&sheet.xobjects, &sheet.gs_fonts, &sheet.ops, first..end)
            }
            _ => false,
        })
    }

    /// Checks that the font, clips and graphics states at the destination don't change the moved
    /// object.
    fn check_destination_state(&self, frames: &BTreeMap<usize, Frame>, insert_frame: &Frame) -> Result<(), EditError> {
        let destination_gs = gs_names(insert_frame);
        if insert_frame.paint.font.is_some() && self.inherited_font_needed(frames) {
            return Err(EditError::Invalid("the moved object draws text with no font selected; it can't be restacked above a font".into()));
        }
        let starts: Vec<usize> = self
            .selected
            .iter()
            .flat_map(|level| match &level.unit {
                Unit::Ops(ranges) => ranges.iter().map(|r| r.start).collect(),
                _ => vec![level.first],
            })
            .collect();
        for start in starts {
            let source = frames.get(&start).ok_or_else(transform_error)?;
            // A clip added between where the object was and where it lands would cut it differently.
            if insert_frame.clips.iter().any(|c| !source.clips.iter().any(|s| same_clip(c, s))) {
                return Err(EditError::Invalid("a clip at the new level would cut the moved object; it can't be restacked there".into()));
            }
            // A graphics state at the destination that the source did not have (opacity, say) can't
            // be reset to its default by restating the source state: refuse rather than change it.
            let source_gs = gs_names(source);
            if destination_gs.iter().any(|name| !source_gs.contains(name)) {
                return Err(EditError::Invalid(
                    "a graphics state at the new level can't be reset for the moved object; it can't be restacked there".into(),
                ));
            }
        }
        Ok(())
    }

    /// Where each selected object landed in `work`, as `(before, after)` pairs. Nothing is
    /// returned when the rebuilt page can't be compared with the old one.
    fn landed_mapping(
        &self,
        doc: &Document,
        work: &Document,
        page: usize,
        cut: usize,
        layers: Layers,
    ) -> Result<Vec<(ObjectTarget, ObjectTarget)>, EditError> {
        let sheet = self.sheet;
        let after = Sheet::open(work, page)?;
        let now = after.levels(work, page, layers)?;
        let old_inventory = crate::objects::object_inventory_with_layers(doc, page, layers)?.objects;
        let new_inventory = crate::objects::object_inventory_with_layers(work, page, layers)?.objects;
        let kept_before = (0..cut).filter(|i| !self.discarded_op(*i)).count();
        let kept = (0..sheet.ops.len()).filter(|i| !self.discarded_op(*i)).count();
        let Some(len) = after.ops.len().checked_sub(kept) else { return Ok(Vec::new()) };
        let block = kept_before..kept_before + len;
        // A level fully inside the moved block is one object that stayed distinct; a
        // paragraph merged with an unselected one spans beyond it and is left unmapped.
        let landed: Vec<&Level> = now.iter().filter(|l| l.selectable && l.first >= block.start && l.end <= block.end).collect();
        let matched = self.match_landed(&landed, &old_inventory, &new_inventory);
        let selected = &self.selected;
        if selected.iter().any(|old| old.target.kind == ObjectKind::Text && !matched.iter().any(|(from, _)| *from == old.target)) {
            return Err(EditError::Invalid("moving this paragraph would merge it with other text; it can't be restacked alone".into()));
        }
        if selected.iter().any(|old| old.target.kind == ObjectKind::Image && !matched.iter().any(|(from, _)| *from == old.target)) {
            return Err(EditError::Invalid("moving this image would drop it from the page; it can't be restacked alone".into()));
        }
        Ok(matched)
    }

    /// Pairs each selected object with the landed level that looks like it.
    fn match_landed(
        &self,
        landed: &[&Level],
        old_inventory: &[crate::objects::EditableObject],
        new_inventory: &[crate::objects::EditableObject],
    ) -> Vec<(ObjectTarget, ObjectTarget)> {
        let old_by_target: std::collections::HashMap<ObjectTarget, &crate::objects::EditableObject> =
            old_inventory.iter().map(|o| (o.target, o)).collect();
        let new_by_target: std::collections::HashMap<ObjectTarget, &crate::objects::EditableObject> =
            new_inventory.iter().map(|o| (o.target, o)).collect();
        let mut buckets: std::collections::HashMap<(ObjectKind, &'static str, Option<String>), Vec<usize>> = std::collections::HashMap::new();
        for (i, new) in landed.iter().enumerate() {
            if let Some(record) = new_by_target.get(&new.target) {
                buckets.entry((new.target.kind, record.content_type, record.text.clone())).or_default().push(i);
            }
        }
        let mut used = vec![false; landed.len()];
        let mut matched = Vec::new();
        for old in &self.selected {
            let Some(old_record) = old_by_target.get(&old.target) else { continue };
            let key = (old.target.kind, old_record.content_type, old_record.text.clone());
            let found = buckets.get(&key).and_then(|candidates| {
                candidates.iter().copied().find(|&i| {
                    if used[i] {
                        return false;
                    }
                    let kind = landed[i].target.kind;
                    let Some(new_record) = new_by_target.get(&landed[i].target) else { return false };
                    kind == old.target.kind
                        && new_record.content_type == old_record.content_type
                        && new_record.text == old_record.text
                        && old_record.rect.iter().zip(new_record.rect).all(|(a, b)| (a - b).abs() < 0.01)
                })
            });
            if let Some(pos) = found {
                used[pos] = true;
                matched.push((old.target, landed[pos].target));
            }
        }
        matched
    }
}

fn restack_inner(
    doc: &mut Document,
    page: usize,
    targets: &[ObjectTarget],
    direction: Restack,
    want_mapping: bool,
    layers: Layers,
) -> Result<(bool, Vec<(ObjectTarget, ObjectTarget)>), EditError> {
    let sheet = Sheet::open(doc, page)?;
    let levels = sheet.levels(doc, page, layers)?;
    let indexes = selected_indexes(&levels, targets)?;
    let plan = Plan::new(doc, &sheet, &levels, direction, &indexes);
    if plan.selected.iter().any(|level| matches!(level.unit, Unit::Only)) {
        if sheet.streams.iter().any(|s| s.read != Read::Whole) {
            return Err(damage_error());
        }
        return Ok((false, Vec::new()));
    }
    if let Some(Unit::Blocked(why)) = plan.selected.iter().map(|level| &level.unit).find(|unit| matches!(unit, Unit::Blocked(_))) {
        return Err(EditError::Invalid(why.clone()));
    }
    if plan.nothing_to_do() {
        if plan.endpoint_blocked {
            return Err(damage_error());
        }
        return Ok((false, Vec::new()));
    }
    // Forward has no destination above the last level: resolve that before checks that only apply
    // to a move. Interleaved levels below still make the one-level move ambiguous.
    if matches!(direction, Restack::Forward) && plan.last + 1 >= levels.len() {
        plan.check_top_settled()?;
        return Ok((false, Vec::new()));
    }
    plan.check_leaks()?;
    let keep = plan.keep();
    let Some((pos, insert_op)) = plan.destination_cut(&keep)? else { return Ok((false, Vec::new())) };
    plan.check_cut(pos)?;
    let (place, _, cut) = plan.landing(pos, insert_op)?;
    let frames = frames_at(&sheet.ops, &sheet.frame_positions(&plan.selected), &sheet.masked_gs)?;
    let (destination, kept_cut) = plan.destination_frames(cut)?;
    let insert_frame = destination.get(&kept_cut).ok_or_else(transform_error)?;
    let moved = sheet.moved_parts(&plan.selected, insert_frame, &frames, &plan.discarded_wrappers)?;
    plan.check_moved_entries(&moved)?;
    plan.check_paths(&frames, insert_frame, insert_op)?;
    plan.check_destination_state(&frames, insert_frame)?;
    let mut work = doc.clone();
    sheet.rebuild(&mut work, &plan.selected, place, insert_frame, &frames, &plan.discarded_wrappers)?;
    // The moved object adds its wrapper operators: refuse before committing a page the next
    // restack or the object inventory could no longer read. `Sheet::open` checks the operator
    // count; the inventory also enforces its nesting and object limits.
    Sheet::open(&work, page)?;
    crate::objects::editable_objects(&work, page)?;
    // The rebuilt page is the unselected operators, verbatim and in order, with the moved parts as
    // one block where they were inserted: the levels starting in that block are the moved objects,
    // in their own order, however the page's paragraphs group afterwards.
    let matched = plan.landed_mapping(doc, &work, page, cut, layers)?;
    let mapping = if want_mapping { matched } else { Vec::new() };
    *doc = work;
    Ok((true, mapping))
}

/// Restack one object on `page` (0-based) as one undoable rewrite; whether it moved.
pub fn restack_object(doc: &mut Document, page: usize, target: ObjectTarget, direction: Restack) -> Result<bool, EditError> {
    restack_objects(doc, page, &[target], direction)
}
