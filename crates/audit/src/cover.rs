//! Walk page content streams and collect the opaque filled rectangles they draw.
//!
//! This is the geometric half of the faux-redaction audit: a rectangle filled with an opaque
//! color (`re` + `f`) is the classic way a "redaction" is faked. A closed `m`/`l` subpath whose
//! four corners form an axis-aligned rectangle in user space is the same shape and counts too
//! (#1510). A fill paints every subpath of its path, so each rectangular subpath counts, with
//! the holes the even-odd rule or opposite windings cut out of overlapping ones; other subpaths
//! in the same path are not read and cut no holes. A single `m`/`l` segment along an axis,
//! stroked (`S`) wide enough to blot the text out ("marker" style), counts as the rectangle the
//! stroke paints (#2385). Operands are taken from the end of the operand list, as the renderer
//! takes them. Graphics state tracked here is deliberately small: the CTM stack (`q`/`Q`/`cm`),
//! the colors and each side's colour space (`g`/`rg`/`k`/`cs`/`sc`/`scn` for fills and
//! `G`/`RG`/`K`/`CS`/`SC`/`SCN` for strokes, #10235), the line width (`w`) and what ExtGState
//! sets of them (`gs` reading `/ca`, `/CA` and `/LW`), rectangular and glyph clipping,
//! form bounds, and default-off optional-content groups. Rotated rectangles are conservatively
//! bounded in user space. If only the source of a glyph clip is known, the audit excludes fills
//! of that text object from its own cover findings and retains potential covers on independently
//! drawn text. Form XObjects are followed read-only with a depth and decode budget. Other filled
//! paths, slanted or bent strokes, shadings and patterns remain out of scope.
//!
//! Paint order: a page's content streams are one stream in pieces (ISO 32000-2 §7.8.2), so they
//! are parsed joined and walked once with a single graphics state — state set in an earlier
//! stream (a `cm`, a fill color) is still in force in the later ones. Each rectangle records the
//! position of the fill operator that painted it, as `(content-stream index, operator index in
//! the joined stream)`; rectangles inside a form XObject carry the `Do` operator's position.
//! Positions compare lexicographically in paint order.

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, Range};
use std::rc::Rc;
use std::sync::Arc;

use pdfcraft_content::{Matrix, Op, Pieces, ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};

use crate::AuditError;

/// Maximum form-XObject nesting followed. Deeper nesting (including a cycle) fails the audit: a
/// cover drawn below the cut could otherwise go unseen and the page be reported clean.
const MAX_DEPTH: usize = 32;
/// Bound on total operators walked per page, so a hostile stream cannot spin forever.
/// Hitting it fails the audit: a truncated walk must never report "clean".
const MAX_OPS: usize = 2_000_000;

/// One opaque filled rectangle (or a stroke that paints one), in page user space.
#[derive(Clone, Debug, PartialEq)]
pub struct FilledRect {
    /// `[x0, y0, x1, y1]`, normalized so `x0 <= x1` and `y0 <= y1`.
    pub rect: [f64; 4],
    /// The paint color as sRGB-ish `[r, g, b]` (CMYK is converted approximately).
    pub rgb: [f64; 3],
    /// Paint position: `(content-stream index, operator index in the joined stream)`.
    /// Rectangles inside a form XObject carry the `Do` operator's position.
    pub pos: (usize, usize),
    /// Page operators of the text object whose own glyphs this paint fills.
    pub glyph_source: Option<GlyphSource>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphSource {
    pub operators: Range<usize>,
    pub painted: bool,
}

#[derive(Clone, Copy)]
enum Clip {
    Unbounded,
    Rect([f64; 4]),
    Empty,
}

impl Clip {
    fn visible_rect(self, rect: [f64; 4]) -> Option<[f64; 4]> {
        match self {
            Self::Unbounded => Some(rect),
            Self::Rect(clip) => {
                let intersection = [rect[0].max(clip[0]), rect[1].max(clip[1]), rect[2].min(clip[2]), rect[3].min(clip[3])];
                (intersection[0] < intersection[2] && intersection[1] < intersection[3]).then_some(intersection)
            }
            Self::Empty => None,
        }
    }

    fn intersect_rect(&mut self, rect: [f64; 4]) {
        *self = self.visible_rect(rect).map_or(Self::Empty, Self::Rect);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BaseSpace {
    Gray,
    Rgb,
    Cmyk,
}

impl BaseSpace {
    fn stride(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }
}

#[derive(Clone)]
enum ColorSpace {
    Base(BaseSpace),
    Indexed { base: BaseSpace, hival: usize, table: Rc<[u8]> },
    Unsupported,
}

#[derive(Clone)]
struct Gs {
    ctm: Matrix,
    /// The non-stroking colour space (`cs`), which `sc`/`scn` read.
    cs: ColorSpace,
    /// The stroking colour space (`CS`), which `SC`/`SCN` read.
    stroke_cs: ColorSpace,
    fill: [f64; 3],
    alpha: f64,
    stroke: [f64; 3],
    stroke_alpha: f64,
    clip: Clip,
    text_render_mode: u8,
    glyph_source: Option<GlyphSource>,
    /// Line width, in the space the path is drawn in.
    width: f64,
    /// Line cap (`J`, `/LC`): 0 butt, 1 round, 2 projecting square.
    cap: i64,
    /// A clipping path that `Clip` cannot represent as an axis-aligned rectangle (polygon, curve,
    /// multi-subpath, skewed rect, or glyph clip) is active.
    clip_unmodeled: bool,
    /// Non-Normal blend mode (`/BM` other than `/Normal` or `/Compatible`) is active.
    non_normal_blend: bool,
    /// A soft mask (`/SMask` other than `/None` or `null`) is active.
    has_smask: bool,
    /// A non-empty stroke dash pattern (`d` or `/D`) is active.
    dashed: bool,
}

/// Most subpaths in one path whose painted region is worked out exactly when the fill rule can
/// leave holes (even-odd, or windings that disagree). Past it every rectangular subpath counts
/// as painted: the audit may then flag text in a hole, but never misses a cover.
const MAX_EXACT_SUBPATHS: usize = 32;
/// Bound on the grid cells times subpaths [`painted`] examines per page.
const MAX_PATH_WORK: usize = 100_000_000;
/// Most rectangular subpaths one path holds, and most filled rectangles one page's walk keeps: past
/// either the page has more covers than the audit compares, so the audit says so before the
/// buffers grow (a page of two million `re` operators and one fill would otherwise keep them all).
const MAX_PATH_RECTS: usize = 1 << 16;
const MAX_PAGE_RECTS: usize = 1 << 20;

/// Most rectangles one fill paints that [`join_pairs`] looks for neighbours among.
const MAX_PAIRWISE: usize = 64;

/// Most rounds of [`sweep_join`] (a row sweep and a column sweep each). Covers join in one or two;
/// only a staircase built to defeat the join needs more, and what is left then is reported
/// rectangle by rectangle, as it was before rectangles were joined at all.
const MAX_JOIN_ROUNDS: usize = 64;

/// A round of [`sweep_join`] that joins fewer than one rectangle in this many of those it sorted
/// is the last: the rounds then sort fewer rectangles each time, so a fill's total work stays a
/// small multiple of one sort however a page is built to prolong the join.
const MIN_JOIN_SHARE: usize = 8;

/// Gap, in points, still counted as touching: the right edge of one strip is `x + w` in floating
/// point while the next strip's left edge is parsed from the file, so the two differ by rounding
/// noise (the same tolerance [`lines_rect`] allows).
const TOUCH_EPS: f64 = 1e-6;

/// `rects` with those that touch along a whole edge (same extent on the other axis) joined into
/// one: a fill of four rectangles side by side over a word hides it as one, and each alone covers
/// too little of it to be a cover. Up to [`MAX_PAIRWISE`] rectangles join pair by pair. A fill of
/// more, such as a cover drawn as a hundred thin strips (#9418), is first swept into rows and
/// columns, and joined pair by pair as well once that leaves few enough.
pub(crate) fn join_touching(rects: Vec<[f64; 4]>) -> Vec<[f64; 4]> {
    let rects = if rects.len() > MAX_PAIRWISE { sweep_join(rects) } else { rects };
    join_pairs(rects)
}

/// Joins any two touching rectangles until no two touch; left as they are past [`MAX_PAIRWISE`],
/// as every pair is compared.
fn join_pairs(mut rects: Vec<[f64; 4]>) -> Vec<[f64; 4]> {
    if rects.len() < 2 || rects.len() > MAX_PAIRWISE {
        return rects;
    }
    let mut again = true;
    while again {
        again = false;
        'pairs: for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let (a, b) = (rects[i], rects[j]);
                let beside = a[1] == b[1] && a[3] == b[3] && a[0] <= b[2] + TOUCH_EPS && b[0] <= a[2] + TOUCH_EPS;
                let above = a[0] == b[0] && a[2] == b[2] && a[1] <= b[3] + TOUCH_EPS && b[1] <= a[3] + TOUCH_EPS;
                if beside || above {
                    rects[i] = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
                    rects.swap_remove(j);
                    again = true;
                    break 'pairs;
                }
            }
        }
    }
    rects
}

/// Strips of one height that touch or overlap join into a row, then rows of one width into a
/// column, and again until nothing joins. Each sweep sorts once, so thousands of strips join as
/// quickly as four.
fn sweep_join(mut rects: Vec<[f64; 4]>) -> Vec<[f64; 4]> {
    for _ in 0..MAX_JOIN_ROUNDS {
        let before = rects.len();
        if before < 2 {
            break;
        }
        rects = join_along(rects, 0);
        rects = join_along(rects, 1);
        if rects.len() == before || before - rects.len() < before / MIN_JOIN_SHARE {
            break;
        }
    }
    rects
}

/// One sweep of [`sweep_join`] along `axis` (0: x, joining rectangles of the same y extent; 1:
/// y, joining those of the same x extent). Sorted by the other axis's extent and then by start, a
/// rectangle joins the one before it when it starts at or before that one's end.
fn join_along(mut rects: Vec<[f64; 4]>, axis: usize) -> Vec<[f64; 4]> {
    let (lo, hi, across_lo, across_hi) = if axis == 0 { (0, 2, 1, 3) } else { (1, 3, 0, 2) };
    rects.sort_by(|a, b| a[across_lo].total_cmp(&b[across_lo]).then(a[across_hi].total_cmp(&b[across_hi])).then(a[lo].total_cmp(&b[lo])));
    let mut out: Vec<[f64; 4]> = Vec::with_capacity(rects.len());
    for r in rects {
        match out.last_mut() {
            Some(last) if last[across_lo] == r[across_lo] && last[across_hi] == r[across_hi] && r[lo] <= last[hi] + TOUCH_EPS => {
                last[hi] = last[hi].max(r[hi]);
            }
            _ => out.push(r),
        }
    }
    out
}

/// A rectangle in user space with its winding direction (+1 counterclockwise, -1 clockwise).
type WoundRect = ([f64; 4], i8);

/// The path under construction, as far as the audit cares about it: every closed rectangular
/// subpath it holds, so a fill paints all of them (ISO 32000-2 §8.5.3.3), not just the last.
#[derive(Default)]
struct Path {
    /// Rectangular subpaths so far, in user space, each with its winding direction (+1
    /// counterclockwise, -1 clockwise).
    rects: Vec<([f64; 4], i8)>,
    /// The `m`/`l` subpath being built, corners already mapped to user space; `true` once closed
    /// by `h`. `None` when there is none, or when it can no longer be a rectangle.
    lines: Option<(Vec<[f64; 2]>, bool)>,
    /// More rectangular subpaths than [`MAX_PATH_RECTS`]: the rest are not kept, and a fill that
    /// would paint them fails the audit ([`Path::finish`]).
    too_many: bool,
    /// Any path-construction operator has been seen.
    touched: bool,
    /// More than one subpath has been started: no single rectangle or segment describes it.
    multiple: bool,
    /// A CTM change mid-path: the path is not read at all.
    unreadable: bool,
    /// A `re` drawn under a CTM that is not axis-aligned: it is kept as its bounding box, so a
    /// hole cut from that box can reach past the real inner shape.
    skewed: bool,
    /// A subpath that encloses an area but is no rectangle (a polygon with an extra corner, a
    /// curve): it is not kept, yet a fill paints it, over any hole the rectangles leave (#9421).
    unread_area: bool,
}

impl Path {
    fn is_empty(&self) -> bool {
        !self.touched
    }

    /// Starts a subpath of its own (`m`, `re`): any `m`/`l` subpath before it ends, and a path
    /// that already had content now holds more than one subpath.
    fn start_subpath(&mut self) {
        self.multiple |= self.touched;
        self.touched = true;
        self.close_lines();
    }

    /// Ends the `m`/`l` subpath being built, keeping it when it is a rectangle.
    fn close_lines(&mut self) {
        if let Some((pts, _)) = self.lines.take() {
            match lines_rect(&pts) {
                Some(r) => self.keep(r),
                // Corners on one line, or fewer than three, enclose nothing.
                None => self.unread_area |= encloses_area(&pts),
            }
        }
    }

    /// Adds a rectangular subpath, unless the path already holds [`MAX_PATH_RECTS`] of them.
    fn keep(&mut self, r: ([f64; 4], i8)) {
        if self.rects.len() >= MAX_PATH_RECTS {
            self.too_many = true;
        } else {
            self.rects.push(r);
        }
    }

    /// A segment or curve after `h` starts a new subpath, so the closed one is complete: keep it
    /// when it is a rectangle. Either way the subpath now being built is no rectangle.
    fn leave_subpath(&mut self) {
        if matches!(self.lines, Some((_, true))) {
            self.close_lines();
        }
        self.lines = None;
        self.unread_area = true;
    }

    /// The rectangular subpaths a fill of this path paints, in user space, and whether a fill
    /// paints all of them whole: no hole can be worked out, because a rectangle was skewed or a
    /// subpath that is no rectangle paints too. Read after the last subpath is closed, so a
    /// polygon that ends the path counts as one that starts it (#9421). A path with more
    /// rectangles than the audit keeps fails it, as a fill would paint covers it never compared;
    /// a path that is clipped (not read) or never filled costs nothing.
    fn finish(mut self) -> Result<(Vec<WoundRect>, bool, bool), AuditError> {
        self.close_lines();
        let whole = self.skewed || self.unread_area;
        let unmodeled = self.unread_area || (self.unreadable && self.touched);
        if self.unreadable {
            Ok((Vec::new(), whole, unmodeled))
        } else if self.too_many {
            Err(AuditError::TooManyComparisons)
        } else {
            Ok((self.rects, whole, unmodeled))
        }
    }

    /// The rectangle a fill of this path paints, if the path is that one rectangle alone.
    fn rect(&self) -> Option<[f64; 4]> {
        if self.unreadable || self.unread_area {
            return None;
        }
        match (self.rects.as_slice(), &self.lines) {
            ([(r, _)], None) => Some(*r),
            ([], Some((pts, _))) => lines_rect(pts).map(|(r, _)| r),
            _ => None,
        }
    }

    /// The rectangle a stroke of this path paints, if the path is one segment along an axis: the
    /// segment widened by half the line width each side, and lengthened by as much at each end
    /// under a round or projecting square cap (a round cap is counted by its box). Both are
    /// measured after the CTM: the pen is a disc of the line width in the space the path is
    /// drawn in, and its extent along a page direction is that direction's length under the
    /// transposed matrix, so a non-uniform scale widens only the strokes it stretches across.
    fn stroked_rect(&self, gs: &Gs) -> Option<[f64; 4]> {
        const EPS: f64 = 1e-6;
        if self.unreadable || self.multiple {
            return None;
        }
        let (pts, _) = self.lines.as_ref()?;
        let [a, b] = <[[f64; 2]; 2]>::try_from(pts.as_slice()).ok()?;
        let [m0, m1, m2, m3, ..] = gs.ctm.0;
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx.hypot(dy);
        let half = gs.width * (m3 * dx - m2 * dy).hypot(m0 * dy - m1 * dx) / len / 2.0;
        if half.is_nan() || half <= EPS {
            return None;
        }
        let cap = if gs.cap == 0 { 0.0 } else { gs.width * (m0 * dx + m1 * dy).hypot(m2 * dx + m3 * dy) / len / 2.0 };
        if cap.is_nan() {
            return None;
        }
        if (a[1] - b[1]).abs() <= EPS && (a[0] - b[0]).abs() > EPS {
            Some([a[0].min(b[0]) - cap, a[1] - half, a[0].max(b[0]) + cap, a[1] + half])
        } else if (a[0] - b[0]).abs() <= EPS && (a[1] - b[1]).abs() > EPS {
            Some([a[0] - half, a[1].min(b[1]) - cap, a[0] + half, a[1].max(b[1]) + cap])
        } else {
            None
        }
    }
}

/// The bounding box of a closed polygon that is an axis-aligned rectangle, with its winding
/// direction, or `None`. A repeated start point is dropped first; the remaining four corners
/// must alternate horizontal and vertical edges.
/// Most corners of one `m`/`l` subpath kept to tell whether it encloses an area.
const MAX_POLYGON_CORNERS: usize = 4096;

/// Whether the closed polygon through `pts` encloses an area: three or more corners not all on
/// one line (within a millionth of a point, for CTM rounding). A signed area would not do: the
/// two lobes of a figure eight cancel, though both are painted.
pub(crate) fn encloses_area(pts: &[[f64; 2]]) -> bool {
    const EPS: f64 = 1e-6;
    let Some(&a) = pts.first() else { return false };
    let Some(&b) = pts.iter().find(|p| (p[0] - a[0]).hypot(p[1] - a[1]) > EPS) else { return false };
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy);
    // A distance that is not a number counts as off the line: the audit would rather report than miss.
    pts.iter().any(|p| {
        let off = ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / len;
        off.is_nan() || off > EPS
    })
}

fn lines_rect(pts: &[[f64; 2]]) -> Option<([f64; 4], i8)> {
    // CTM products leave rounding noise, so corners compare with a tolerance (in points).
    const EPS: f64 = 1e-6;
    let same = |a: f64, b: f64| (a - b).abs() <= EPS;
    let pts = if pts.len() == 5 && same(pts[0][0], pts[4][0]) && same(pts[0][1], pts[4][1]) { &pts[..4] } else { pts };
    let [a, b, c, d] = <[[f64; 2]; 4]>::try_from(pts).ok()?;
    let fits = |first_horizontal: bool| {
        [(a, b), (b, c), (c, d), (d, a)]
            .iter()
            .enumerate()
            .all(|(i, (p, q))| if (i % 2 == 0) == first_horizontal { same(p[1], q[1]) } else { same(p[0], q[0]) })
    };
    if !(fits(true) || fits(false)) {
        return None;
    }
    let (xs, ys) = ([a[0], b[0], c[0], d[0]], [a[1], b[1], c[1], d[1]]);
    let r = [
        xs.into_iter().fold(f64::INFINITY, f64::min),
        ys.into_iter().fold(f64::INFINITY, f64::min),
        xs.into_iter().fold(f64::NEG_INFINITY, f64::max),
        ys.into_iter().fold(f64::NEG_INFINITY, f64::max),
    ];
    // Shoelace: twice the signed area, positive when the corners run counterclockwise.
    let twice_area: f64 = [(a, b), (b, c), (c, d), (d, a)].iter().map(|(p, q)| p[0] * q[1] - q[0] * p[1]).sum();
    let winding = if twice_area < 0.0 { -1 } else { 1 };
    (r[2] - r[0] > EPS && r[3] - r[1] > EPS).then_some((r, winding))
}

/// The region a fill paints from rectangular subpaths `rects`, as rectangles. Under the nonzero
/// rule, subpaths that all wind the same way paint their union, so each is painted whole.
/// Otherwise overlaps can cancel (an even-odd frame is an outer rectangle with an inner hole), so
/// the region is worked out on the grid the rectangles' edges make, charging the cells examined
/// to `work`.
pub(crate) fn painted(rects: Vec<([f64; 4], i8)>, even_odd: bool, work: &mut usize) -> Result<Vec<[f64; 4]>, AuditError> {
    painted_by(rects, if even_odd { Rule::EvenOdd } else { Rule::NonZero }, work)
}

/// How a fill decides which parts of its rectangles it paints.
#[derive(Clone, Copy, PartialEq)]
enum Rule {
    EvenOdd,
    NonZero,
    /// Every part any rectangle covers, with no hole: for a fill that also paints a subpath the
    /// audit cannot read, which may cover any hole the rectangles leave (#9421).
    Union,
}

fn inside(a: &[f64; 4], b: &[f64; 4]) -> bool {
    b[0] <= a[0] && b[1] <= a[1] && a[2] <= b[2] && a[3] <= b[3]
}

/// A rectangle contained in another adds nothing to the union. Keep the first of equal ones.
fn outer_rects(rects: &[[f64; 4]]) -> Vec<[f64; 4]> {
    rects
        .iter()
        .enumerate()
        .filter(|(i, r)| !rects.iter().enumerate().any(|(j, o)| j != *i && inside(r, o) && (!inside(o, r) || j < *i)))
        .map(|(_, r)| *r)
        .collect()
}

/// [`painted`] for a fill that paints every part of its rectangles, holes included: their union,
/// so rectangles of different heights side by side still cover a word together.
pub(crate) fn painted_whole(rects: Vec<([f64; 4], i8)>, work: &mut usize) -> Result<Vec<[f64; 4]>, AuditError> {
    // Past the subpaths whose region is worked out, the union is the rectangles themselves.
    if rects.len() <= 1 || rects.len() > MAX_EXACT_SUBPATHS {
        return Ok(rects.into_iter().map(|(r, _)| r).collect());
    }
    let mut own: Vec<_> = rects.iter().map(|(r, _)| *r).collect();
    // The union's pieces can cut a rectangle into bands, each too thin for a word it covers whole.
    // Keep the original rectangles, including a contained one that can join a neighbour (#10034).
    let mut pieces = painted_by(rects, Rule::Union, work)?;
    pieces.retain(|p| !own.iter().any(|r| inside(p, r)));
    own.extend(pieces);
    Ok(own)
}

fn painted_by(rects: Vec<([f64; 4], i8)>, rule: Rule, work: &mut usize) -> Result<Vec<[f64; 4]>, AuditError> {
    let same_winding = rects.windows(2).all(|w| w[0].1 == w[1].1);
    if rects.len() <= 1 || rects.len() > MAX_EXACT_SUBPATHS {
        return Ok(rects.into_iter().map(|(r, _)| r).collect());
    }
    if rule == Rule::NonZero && same_winding {
        let boxes: Vec<_> = rects.into_iter().map(|(r, _)| r).collect();
        return Ok(outer_rects(&boxes));
    }
    let edges = |lo: usize, hi: usize| {
        let mut v: Vec<f64> = rects.iter().flat_map(|(r, _)| [r[lo], r[hi]]).collect();
        v.sort_by(f64::total_cmp);
        v.dedup();
        v
    };
    let (xs, ys) = (edges(0, 2), edges(1, 3));
    let cells = xs.len().saturating_sub(1).saturating_mul(ys.len().saturating_sub(1));
    let spent = work.saturating_add(cells.saturating_mul(rects.len()));
    if rule == Rule::Union {
        // The union only refines covers every rectangle already gives, so a page that has used up
        // its share of the allowance keeps the rectangles as they are rather than failing. The
        // caller counts whole fills in a counter of their own, so they never use the allowance
        // the other fills need.
        if spent > MAX_PATH_WORK / 2 {
            return Ok(rects.into_iter().map(|(r, _)| r).collect());
        }
    } else if spent > MAX_PATH_WORK {
        return Err(AuditError::TooMuchPathWork);
    }
    *work = spent;
    let filled = |cx: f64, cy: f64| {
        let inside = rects.iter().filter(|(r, _)| r[0] < cx && cx < r[2] && r[1] < cy && cy < r[3]);
        match rule {
            Rule::EvenOdd => inside.count() % 2 == 1,
            Rule::NonZero => inside.map(|(_, w)| i64::from(*w)).sum::<i64>() != 0,
            Rule::Union => inside.count() > 0,
        }
    };
    // Filled cells, merged into horizontal runs per grid row, and runs with the same span in
    // adjacent rows merged into one rectangle.
    let mut out: Vec<[f64; 4]> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for row in ys.windows(2) {
        let (y0, y1) = (row[0], row[1]);
        let mut runs: Vec<(f64, f64)> = Vec::new();
        for col in xs.windows(2) {
            // Halve each edge before adding: both can sit near 1e308, where the sum is infinite.
            let (cx, cy) = (col[0] / 2.0 + col[1] / 2.0, y0 / 2.0 + y1 / 2.0);
            // A cell too narrow for a representable interior point holds nothing a stroke can be
            // attributed to. Testing one of its edges instead would flip the parity of every rect
            // whose boundary it is, dropping the whole strip the cell belongs to.
            if !(col[0] < cx && cx < col[1] && y0 < cy && cy < y1) || !filled(cx, cy) {
                continue;
            }
            match runs.last_mut() {
                Some(run) if run.1 == col[0] => run.1 = col[1],
                _ => runs.push((col[0], col[1])),
            }
        }
        let mut next_open = Vec::with_capacity(runs.len());
        for (x0, x1) in runs {
            let grown = open.iter().copied().find(|&i| out.get(i).is_some_and(|r| r[0] == x0 && r[2] == x1 && r[3] == y0));
            match grown.and_then(|i| out.get_mut(i).map(|r| (i, r))) {
                Some((i, r)) => {
                    r[3] = y1;
                    next_open.push(i);
                }
                None => {
                    out.push([x0, y0, x1, y1]);
                    next_open.push(out.len().saturating_sub(1));
                }
            }
        }
        open = next_open;
    }
    Ok(out)
}

impl Default for Gs {
    fn default() -> Self {
        Gs {
            ctm: Matrix::IDENTITY,
            cs: ColorSpace::Base(BaseSpace::Gray),
            stroke_cs: ColorSpace::Base(BaseSpace::Gray),
            fill: [0.0, 0.0, 0.0],
            alpha: 1.0,
            stroke: [0.0, 0.0, 0.0],
            stroke_alpha: 1.0,
            clip: Clip::Unbounded,
            text_render_mode: 0,
            glyph_source: None,
            width: 1.0,
            cap: 0,
            clip_unmodeled: false,
            non_normal_blend: false,
            has_smask: false,
            dashed: false,
        }
    }
}

struct Walker<'a> {
    doc: &'a Document,
    pieces: &'a Pieces,
    out: Vec<FilledRect>,
    ops_seen: usize,
    /// Grid cells times subpaths examined working out what compound paths paint ([`painted`]).
    path_work: usize,
    /// The same for whole fills ([`painted_whole`]), counted apart so they never lower what the
    /// other fills have left of `path_work`.
    whole_work: usize,
    /// Decoded bytes and form entries left for the page, its forms included: spending either
    /// fails the audit.
    budget: DecodeBudget,
    off_layers: HashSet<ObjRef>,
    blank_clips: &'a HashSet<usize>,
    /// Indexed lookup streams already decoded, by object: at most the bytes a table can use
    /// ([`MAX_INDEXED_TABLE`]), or `None` when the stream cannot be decoded. A `cs` repeated
    /// thousands of times must not decode or copy the same stream each time.
    lookups: HashMap<ObjRef, Option<Rc<[u8]>>>,
    /// When walking a `/Square` normal appearance stream, the annotation's `/Rect` in page user
    /// space (used as the clip bound for unmodeled opaque paint). `None` for page content walks.
    appearance_rect: Option<[f64; 4]>,
    /// Opaque paints recorded in paint order for a `/Square` normal appearance stream. Empty for
    /// page content walks.
    appearance_paints: Vec<AppearancePaint>,
}

/// Most bytes an Indexed lookup table uses: 256 entries of a four-component base.
const MAX_INDEXED_TABLE: usize = 256 * 4;

/// Maximum pieces kept while splitting earlier rectangles around later exact fills.
const MAX_VISIBLE_PIECES: usize = 512;
/// Maximum rectangle-against-rectangle subtraction checks per appearance stream.
const MAX_OCCLUSION_WORK: usize = 64_000;

/// An object read through [`held`]: borrowed when it is direct, shared when it was a reference.
enum Held<'a> {
    Direct(&'a Object),
    Shared(Arc<Object>),
}

impl Deref for Held<'_> {
    type Target = Object;

    fn deref(&self) -> &Object {
        match self {
            Self::Direct(o) => o,
            Self::Shared(o) => o,
        }
    }
}

/// `o` with a reference followed. [`Document::resolve`] copies a direct object, so a large direct
/// string or array would be copied at every lookup; this borrows it instead.
fn held<'a>(doc: &Document, o: &'a Object) -> Held<'a> {
    if matches!(o, Object::Ref(_)) { Held::Shared(doc.resolve(o)) } else { Held::Direct(o) }
}

/// Follows indirect references (up to 32 hops), preserving load errors instead of turning them
/// into `Null` as [`Document::resolve`] does. Undefined, freed, or generation-mismatched
/// references resolve to `Ok(Object::Null)`, matching ISO 32000-2 §7.3.10.
fn try_held<'a>(doc: &Document, o: &'a Object) -> Result<Held<'a>, ()> {
    let &Object::Ref(mut r) = o else {
        return Ok(Held::Direct(o));
    };
    for _ in 0..32 {
        if !doc.accepted_generations(r.num).contains(&r.generation) {
            return Ok(Held::Shared(Arc::new(Object::Null)));
        }
        let resolved = doc.try_get(r.num).map_err(|_| ())?;
        match &*resolved {
            Object::Ref(next) => r = *next,
            _ => return Ok(Held::Shared(resolved)),
        }
    }
    Err(())
}

/// Largest singular value of the 2x2 linear part of `ctm`: the maximum factor by which `ctm`
/// stretches a stroke's line width in any direction.
fn ctm_max_scale(ctm: &Matrix) -> f64 {
    let [m0, m1, m2, m3, ..] = ctm.0;
    let scale = m0.abs().max(m1.abs()).max(m2.abs()).max(m3.abs());
    if !scale.is_finite() || scale == 0.0 {
        return scale;
    }
    let (a, b, c, d) = (m0 / scale, m1 / scale, m2 / scale, m3 / scale);
    let f2 = a * a + b * b + c * c + d * d;
    let det = (a * d - b * c).abs();
    scale * ((f2 + (f2 * f2 - 4.0 * det * det).max(0.0).sqrt()) / 2.0).sqrt()
}

/// Bounding box of `pts` expanded by `pad` on every side, or `None` when empty or non-finite.
fn points_bbox(pts: &[[f64; 2]], pad: f64) -> Option<[f64; 4]> {
    let &[first, ..] = pts else { return None };
    let (mut x0, mut y0, mut x1, mut y1) = (first[0], first[1], first[0], first[1]);
    for &[x, y] in pts {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    let r = [x0 - pad, y0 - pad, x1 + pad, y1 + pad];
    r.iter().all(|v| v.is_finite()).then_some(r)
}

impl<'a> Walker<'a> {
    fn bump(&mut self) -> Result<(), AuditError> {
        self.ops_seen += 1;
        if self.ops_seen > MAX_OPS {
            return Err(AuditError::TooManyOps);
        }
        Ok(())
    }

    fn push_cover(&mut self, rect: Option<[f64; 4]>, gs: &Gs, stroke: bool, pos: (usize, usize)) {
        let (alpha, rgb) = if stroke { (gs.stroke_alpha, gs.stroke) } else { (gs.alpha, gs.fill) };
        if alpha >= 1.0
            && let Some(rect) = rect.and_then(|rect| gs.clip.visible_rect(rect))
        {
            self.out.push(FilledRect { rect, rgb, pos, glyph_source: gs.glyph_source.clone() });
        }
    }

    fn push_appearance_paint(&mut self, paint: AppearancePaint) -> Result<(), AuditError> {
        if self.appearance_paints.len() >= MAX_PAGE_RECTS {
            return Err(AuditError::TooManyComparisons);
        }
        self.appearance_paints.push(paint);
        Ok(())
    }

    /// Four disjoint border strips (or one solid rectangle when the stroke fills the interior)
    /// for a single stroked axis-aligned rectangle in an appearance stream.
    fn stroke_rect_strips(box_r: [f64; 4], annot_rect: [f64; 4], gs: &Gs) -> Vec<AppearancePaint> {
        const EPS: f64 = 1e-6;
        let [x0, y0, x1, y1] = box_r;
        let [m0, m1, m2, m3, ..] = gs.ctm.0;
        let hx = gs.width * m0.hypot(m2) / 2.0;
        let hy = gs.width * m1.hypot(m3) / 2.0;
        if !hx.is_finite() || !hy.is_finite() {
            return gs
                .clip
                .visible_rect(annot_rect)
                .map(|rect| AppearancePaint { rect, rgb: Some(gs.stroke), exact: false, stroke_width: None })
                .into_iter()
                .collect();
        }
        if hx <= EPS && hy <= EPS {
            return Vec::new();
        }
        let strips: Vec<[f64; 4]> = if y0 + hy >= y1 - hy || x0 + hx >= x1 - hx {
            vec![[x0 - hx, y0 - hy, x1 + hx, y1 + hy]]
        } else {
            vec![
                [x0 - hx, y0 - hy, x1 + hx, y0 + hy],
                [x0 - hx, y1 - hy, x1 + hx, y1 + hy],
                [x0 - hx, y0 + hy, x0 + hx, y1 - hy],
                [x1 - hx, y0 + hy, x1 + hx, y1 - hy],
            ]
        };
        let exact = gs.exact_occlusion(true);
        strips
            .into_iter()
            .filter_map(|strip| gs.clip.visible_rect(strip))
            .map(|rect| AppearancePaint { rect, rgb: Some(gs.stroke), exact, stroke_width: None })
            .collect()
    }

    /// Computes appearance-stream paint entries for an opaque stroke of `path`.
    fn compute_appearance_stroke(&self, path: &Path, operator: &[u8], stroked: Option<[f64; 4]>, gs: &Gs) -> Vec<AppearancePaint> {
        const EPS: f64 = 1e-6;
        let Some(annot_rect) = self.appearance_rect else { return Vec::new() };
        if gs.stroke_alpha < 1.0 || path.is_empty() || matches!(gs.clip, Clip::Empty) {
            return Vec::new();
        }
        let exact = gs.exact_occlusion(true);
        if let Some(r) = stroked {
            return gs
                .clip
                .visible_rect(r)
                .map(|rect| AppearancePaint { rect, rgb: Some(gs.stroke), exact, stroke_width: None })
                .into_iter()
                .collect();
        }
        let closed = !path.rects.is_empty()
            || matches!(operator, b"s" | b"b" | b"b*")
            || matches!(&path.lines, Some((pts, closed)) if *closed || pts.len() == 5);
        if closed
            && !path.multiple
            && !path.unreadable
            && !path.skewed
            && let Some(box_r) = path.rect()
        {
            return Self::stroke_rect_strips(box_r, annot_rect, gs);
        }
        let width = gs.width * ctm_max_scale(&gs.ctm);
        if width.is_finite() && width <= EPS {
            return Vec::new();
        }
        let bbox = if width.is_finite()
            && !path.unreadable
            && !path.multiple
            && path.rects.is_empty()
            && let Some((pts, _)) = &path.lines
        {
            points_bbox(pts, width).unwrap_or(annot_rect)
        } else {
            annot_rect
        };
        gs.clip
            .visible_rect(bbox)
            .map(|rect| AppearancePaint { rect, rgb: Some(gs.stroke), exact: false, stroke_width: width.is_finite().then_some(width) })
            .into_iter()
            .collect()
    }

    fn paint_path(&mut self, path: Path, operator: &[u8], gs: &Gs, pos: (usize, usize)) -> Result<(), AuditError> {
        let strokes = matches!(operator, b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s");
        let fills = !matches!(operator, b"S" | b"s" | b"n") && gs.alpha >= 1.0;
        let (stroked, stroke_paints) = if strokes {
            let s = path.stroked_rect(gs);
            let ap = self.compute_appearance_stroke(&path, operator, s, gs);
            (s, ap)
        } else {
            (None, Vec::new())
        };
        // Fill before stroke to match PDF paint order for `B`/`B*`/`b`/`b*` (ISO 32000-2 Table 60).
        if fills {
            let even_odd = operator.ends_with(b"*");
            let (rects, whole, unmodeled) = path.finish()?;
            // A translucent or zero-alpha stroke on `B`/`B*`/`b`/`b*` knocks out the fill beneath
            // the stroke band (ISO 32000-2 §11.7.4.4) so earlier paint shows through; keep such
            // fills approximate so they cannot erase earlier layers.
            let translucent_stroke = strokes && gs.stroke_alpha < 1.0 && gs.width != 0.0;
            let exact_fill = !whole
                && !translucent_stroke
                && gs.exact_occlusion(false)
                && (rects.len() <= MAX_EXACT_SUBPATHS || (!even_odd && rects.windows(2).all(|w| w[0].1 == w[1].1)));
            // A skewed rectangle's box overstates any hole it cuts, and a subpath that is no
            // rectangle paints over holes unseen (#9421): the fill paints the union of its
            // rectangles, holes and all.
            let exact_whole = whole && rects.len() <= MAX_EXACT_SUBPATHS;
            let painted = if whole { painted_whole(rects, &mut self.whole_work)? } else { painted(rects, even_odd, &mut self.path_work)? };
            let mut painted = join_touching(painted);
            // Only now is a contained cover redundant. The union may have added many bands,
            // so bound the pairwise comparison on the joined result too.
            if exact_whole && (2..=MAX_PAIRWISE).contains(&painted.len()) {
                painted = outer_rects(&painted);
            }
            if self.out.len().saturating_add(painted.len()) > MAX_PAGE_RECTS {
                return Err(AuditError::TooManyComparisons);
            }
            for r in painted {
                self.push_cover(Some(r), gs, false, pos);
                if self.appearance_rect.is_some()
                    && let Some(rect) = gs.clip.visible_rect(r)
                {
                    self.push_appearance_paint(AppearancePaint { rect, rgb: Some(gs.fill), exact: exact_fill, stroke_width: None })?;
                }
            }
            if unmodeled
                && let Some(annot_rect) = self.appearance_rect
                && let Some(rect) = gs.clip.visible_rect(annot_rect)
            {
                self.push_appearance_paint(AppearancePaint { rect, rgb: Some(gs.fill), exact: false, stroke_width: None })?;
            }
        }
        if strokes {
            self.push_cover(stroked, gs, true, pos);
            for paint in stroke_paints {
                self.push_appearance_paint(paint)?;
            }
        }
        Ok(())
    }

    /// Walk one stream's operators, read one at a time (a stream of millions of short operators
    /// is never held whole), with the given graphics state. `at_do` is the `Do` position to
    /// stamp on rectangles found inside a form XObject, or `None` at page level (where each
    /// fill operator's own position is used).
    fn walk_ops(
        &mut self,
        ops: impl Iterator<Item = Op>,
        gs: &mut Gs,
        stack: &mut Vec<Gs>,
        resources: &Dict,
        depth: usize,
        at_do: Option<(usize, usize)>,
    ) -> Result<(), AuditError> {
        let mut path = Path::default();
        let mut clip_next = false;
        let mut glyph_clip_pending = false;
        let mut glyph_only_text = false;
        let mut glyph_source_painted = false;
        let mut text_start = 0;
        let mut hidden_depth = 0usize;
        for (i, op) in ops.enumerate() {
            self.bump()?;
            let op = &op;
            // Paint position of this operator: its own `(piece, joined index)` at page level,
            // the enclosing `Do`'s position inside a form XObject.
            let pos = match at_do {
                Some(p) => p,
                None => (self.pieces.pieces_of(op).0, i),
            };
            match op.op.as_slice() {
                b"q" => stack.push(gs.clone()),
                b"Q" => {
                    // The current path is not graphics state (ISO 32000-2 §8.4.1): `re Q f` still
                    // fills the rectangle, whose corners are already in user space.
                    if let Some(g) = stack.pop() {
                        *gs = g;
                    }
                }
                b"cm" => {
                    let before = gs.ctm;
                    if let Some(m) = op.nums::<6>().map(Matrix)
                        && m.0.iter().all(|v| v.is_finite())
                    {
                        gs.ctm = m.then(&gs.ctm);
                    }
                    // A `cm` that leaves the CTM unchanged (an identity matrix) cannot move the
                    // pending path, so keep it for the fill (#1333).
                    if gs.ctm != before && !path.is_empty() {
                        path.unreadable = true;
                    }
                }
                b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN" => {
                    self.apply_color_op(op, gs, resources);
                }
                b"w" => {
                    if let Some(v) = op.num(0).filter(|v| v.is_finite() && *v >= 0.0) {
                        gs.width = v;
                    }
                }
                b"J" => {
                    if let Some(v) = op.num(0).filter(|v| [0.0, 1.0, 2.0].contains(v)) {
                        gs.cap = v as i64;
                    }
                }
                b"d" => {
                    if let Some(Object::Array(pattern)) = op.operands.iter().rev().nth(1) {
                        gs.dashed = !pattern.is_empty();
                    }
                }
                b"gs" => {
                    if let Some(name) = op.last_name() {
                        ext_state(self.doc, resources, name, gs);
                    }
                }
                b"re" => {
                    // `re` is a complete subpath of its own: it ends any `m`/`l` subpath and
                    // joins the rectangles already in the path, which one fill paints together.
                    path.start_subpath();
                    let rect = op.nums::<4>().and_then(|[x, y, w, h]| {
                        if [x, y, w, h].iter().all(|v| v.is_finite()) && w != 0.0 && h != 0.0 {
                            let r = gs.ctm.bbox([x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)]);
                            let [a, b, c, d, ..] = gs.ctm.0;
                            path.skewed |= !((b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0));
                            // Counterclockwise in pattern space when `w` and `h` share a sign;
                            // a mirroring CTM turns it around.
                            let winding = if (w * h).signum() * (a * d - b * c).signum() < 0.0 { -1 } else { 1 };
                            (r[2] > r[0] && r[3] > r[1]).then_some((r, winding))
                        } else {
                            None
                        }
                    });
                    if let Some(r) = rect {
                        path.keep(r);
                    }
                }
                b"m" => {
                    path.start_subpath();
                    path.lines = user_point(gs, op).map(|p| (vec![p], false));
                }
                b"l" => {
                    path.touched = true;
                    // A segment after `h` starts a new subpath; the closed one stands.
                    if matches!(path.lines, Some((_, true))) {
                        path.close_lines();
                    }
                    path.lines = match (path.lines.take(), user_point(gs, op)) {
                        // Corners are kept past the five a rectangle can have, so a polygon's
                        // area can be told from a line drawn back and forth (#9421).
                        (Some((mut pts, false)), Some(p)) if pts.len() < MAX_POLYGON_CORNERS => {
                            pts.push(p);
                            Some((pts, false))
                        }
                        // A corner the audit cannot place, or more than it keeps: the subpath
                        // may enclose anything it reaches.
                        (Some((_, false)), _) => {
                            path.unread_area = true;
                            None
                        }
                        _ => None,
                    };
                }
                b"h" => {
                    // `re` already closed its subpath, so a further `h` changes nothing.
                    if let Some((_, closed)) = &mut path.lines {
                        *closed = true;
                    }
                }
                b"W" | b"W*" => clip_next = true,
                // `b`/`b*` close the path before filling it, which the fill does anyway.
                b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"n" => {
                    let done = std::mem::take(&mut path);
                    // A clipping operator takes effect after the path-ending paint.
                    let clip = if clip_next && !done.multiple && !done.skewed { done.rect() } else { None };
                    if hidden_depth == 0 {
                        self.paint_path(done, op.op.as_slice(), gs, pos)?;
                    }
                    if clip_next {
                        match clip {
                            Some(rect) => gs.clip.intersect_rect(rect),
                            None => gs.clip_unmodeled = true,
                        }
                    }
                    clip_next = false;
                }
                // A curve leaves the subpath being built no rectangle; other subpaths stand,
                // a closed one included.
                b"c" | b"v" | b"y" => {
                    path.touched = true;
                    path.leave_subpath();
                }
                b"BT" => {
                    glyph_clip_pending = false;
                    glyph_only_text = true;
                    glyph_source_painted = false;
                    text_start = i;
                }
                b"Tr" => {
                    if let Some(mode) = op.num(0).filter(|v| (0.0..=7.0).contains(v) && v.fract() == 0.0) {
                        gs.text_render_mode = mode as u8;
                    }
                }
                b"Tj" | b"TJ" | b"'" | b"\"" if shows_glyphs(op) => {
                    let clips = gs.text_render_mode >= 4;
                    glyph_clip_pending |= clips && (at_do.is_some() || !self.blank_clips.contains(&i));
                    glyph_only_text &= clips;
                    glyph_source_painted |= hidden_depth == 0
                        && ((matches!(gs.text_render_mode, 4 | 6) && gs.alpha > 0.0)
                            || (matches!(gs.text_render_mode, 5 | 6) && gs.stroke_alpha > 0.0));
                }
                b"ET" => {
                    if std::mem::take(&mut glyph_clip_pending) {
                        // Without glyph outlines, retain the rectangular bound as a conservative
                        // estimate. Paint through the clip can still cover independently drawn text.
                        gs.clip_unmodeled = true;
                        gs.glyph_source =
                            (glyph_only_text && at_do.is_none()).then_some(GlyphSource { operators: text_start..i, painted: glyph_source_painted });
                    }
                }
                b"BDC" => {
                    if hidden_depth > 0 || (op.name(0) == Some(b"OC") && self.layer_is_off(resources, op.operands.get(1))) {
                        hidden_depth += 1;
                    }
                }
                b"BMC" if hidden_depth > 0 => hidden_depth += 1,
                b"EMC" => hidden_depth = hidden_depth.saturating_sub(1),
                // An image or a shading paints what no rectangle here stands for.
                b"sh" | b"BI" => {
                    if hidden_depth == 0
                        && gs.alpha >= 1.0
                        && let Some(rect) = self.appearance_rect.and_then(|r| gs.clip.visible_rect(r))
                    {
                        self.push_appearance_paint(AppearancePaint { rect, rgb: None, exact: false, stroke_width: None })?;
                    }
                }
                b"Do" => {
                    if let Some(name) = op.last_name().filter(|_| hidden_depth == 0) {
                        if depth >= MAX_DEPTH {
                            return Err(AuditError::TooDeep);
                        }
                        self.walk_xobject(name, gs, resources, depth, pos)?;
                    }
                    path = Path::default();
                    clip_next = false;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn layer_is_off(&self, resources: &Dict, property: Option<&Object>) -> bool {
        let Object::Name(name) = property.unwrap_or(&Object::Null) else {
            return matches!(property, Some(Object::Ref(id)) if self.off_layers.contains(id));
        };
        let props = resources.get(b"Properties").map(|value| self.doc.resolve(value));
        let layer = props.as_deref().and_then(Object::as_dict).and_then(|dict| dict.get(name));
        matches!(layer, Some(Object::Ref(id)) if self.off_layers.contains(id))
    }

    /// Follow a form XObject read-only, composing its matrix onto the current CTM. State
    /// changes inside never leak out; every rectangle found is stamped with the `Do`
    /// position `pos`.
    fn walk_xobject(&mut self, name: &[u8], gs: &Gs, resources: &Dict, depth: usize, pos: (usize, usize)) -> Result<(), AuditError> {
        // Borrowed, not copied: a `Do` must not cost the size of the whole XObject table.
        let xobjects = resources.get(b"XObject").map(|o| self.doc.resolve(o));
        let Some(entry) = xobjects.as_deref().and_then(Object::as_dict).and_then(|d| d.get(name)) else { return Ok(()) };
        let resolved = self.doc.resolve(entry);
        let Object::Stream(stream) = &*resolved else { return Ok(()) };
        let dict = &stream.dict;
        if crate::subtype(self.doc, dict)?.as_deref() != Some(b"Form") {
            if gs.alpha >= 1.0
                && let Some(rect) = self.appearance_rect.and_then(|r| gs.clip.visible_rect(r))
            {
                self.push_appearance_paint(AppearancePaint { rect, rgb: None, exact: false, stroke_width: None })?;
            }
            return Ok(());
        }
        if matches!(dict.get(b"OC"), Some(Object::Ref(id)) if self.off_layers.contains(id)) {
            return Ok(());
        }
        let matrix = dict
            .get(b"Matrix")
            .map(|o| self.doc.resolve(o))
            .and_then(|o| o.as_array().map(|a| a.to_vec()))
            .and_then(|a| {
                let v: Vec<f64> = a.iter().filter_map(|o| self.doc.resolve(o).as_f64()).collect();
                (v.len() == 6 && v.iter().all(|x| x.is_finite())).then(|| Matrix([v[0], v[1], v[2], v[3], v[4], v[5]]))
            })
            .unwrap_or(Matrix::IDENTITY);
        let sub_resources = dict.get(b"Resources").map(|o| self.doc.resolve(o));
        let sub_resources = sub_resources.as_deref().and_then(Object::as_dict).unwrap_or(resources);
        if !self.budget.enter_form() {
            return Err(AuditError::TooManyForms);
        }
        // A form stream that cannot be decoded fails the audit: it might hide a cover.
        let data = self.budget.decode_strict(self.doc, stream)?;
        // The XObject matrix maps form space into the user space active at `Do`.
        let mut sub_gs = gs.clone();
        sub_gs.ctm = matrix.then(&gs.ctm);
        let bbox = dict.get(b"BBox").map(|value| self.doc.resolve(value));
        if let Some([x0, y0, x1, y1]) =
            bbox.as_deref().and_then(Object::as_array).and_then(|operands| <&[Object; 4]>::try_from(operands.as_slice()).ok()).and_then(|values| {
                let [x0, y0, x1, y1] = values.each_ref().map(|value| self.doc.resolve(value).as_f64());
                Some([x0?, y0?, x1?, y1?]).filter(|values| values.iter().all(|v| v.is_finite()))
            })
        {
            let bounds = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
            let bbox = sub_gs.ctm.bbox(bounds);
            if bbox.iter().all(|v| v.is_finite()) {
                sub_gs.clip.intersect_rect(bbox);
            }
            let [a, b, c, d, ..] = sub_gs.ctm.0;
            if !((b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0)) {
                sub_gs.clip_unmodeled = true;
            }
        }
        let mut sub_stack = Vec::new();
        self.walk_ops(ops(&data), &mut sub_gs, &mut sub_stack, sub_resources, depth + 1, Some(pos))
    }

    /// Updates the fill or stroke colour, and that side's colour space, for one colour operator:
    /// the upper-case operators set the stroking side, the lower-case ones the non-stroking side.
    fn apply_color_op(&mut self, op: &Op, gs: &mut Gs, resources: &Dict) {
        let stroking = op.op.first().is_some_and(u8::is_ascii_uppercase);
        match op.op.as_slice() {
            b"g" | b"G" => {
                // The renderer takes operands from the end and ignores any surplus before
                // them, so the gray level is the last operand, as for `rg` and `k`.
                if let Some([v]) = op.nums::<1>().filter(|v| v[0].is_finite()) {
                    let v = v.clamp(0.0, 1.0);
                    gs.set_color(stroking, ColorSpace::Base(BaseSpace::Gray), [v, v, v]);
                }
            }
            b"rg" | b"RG" => {
                if let Some([r, g, b]) = op.nums::<3>()
                    && [r, g, b].iter().all(|v| v.is_finite())
                {
                    gs.set_color(stroking, ColorSpace::Base(BaseSpace::Rgb), [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]);
                }
            }
            b"k" | b"K" => {
                if let Some([c, m, y, k]) = op.nums::<4>()
                    && [c, m, y, k].iter().all(|v| v.is_finite())
                {
                    // Naive CMYK -> RGB; good enough to tell black from white.
                    let (c, m, y, k) = (c.clamp(0.0, 1.0), m.clamp(0.0, 1.0), y.clamp(0.0, 1.0), k.clamp(0.0, 1.0));
                    let rgb = [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)];
                    gs.set_color(stroking, ColorSpace::Base(BaseSpace::Cmyk), rgb);
                }
            }
            b"cs" | b"CS" => {
                let space = self.resolve_color_space(&op.operands, resources);
                let rgb = initial_rgb(&space);
                gs.set_color(stroking, space, rgb);
            }
            // A colour that cannot be worked out is taken as black, never left as an earlier,
            // perhaps light, one: a dark cover painted that way must not go unreported.
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                let rgb = sc_rgb(gs.space(stroking), op).unwrap_or([0.0; 3]);
                *gs.color(stroking) = rgb;
            }
            _ => {}
        }
    }

    /// Resolves a colour-space operand list (`cs`) against the page/form `/ColorSpace` resource dictionary.
    fn resolve_color_space(&mut self, operands: &[Object], resources: &Dict) -> ColorSpace {
        if let [Object::Name(name)] = operands
            && let Some(b) = base_space(name)
        {
            return ColorSpace::Base(b);
        }
        let doc = self.doc;
        let cs_obj = resources.get(b"ColorSpace").map(|o| held(doc, o));
        let cs_dict = cs_obj.as_deref().and_then(Object::as_dict);
        match operands {
            [Object::Name(name)] => {
                let Some(entry) = cs_dict.and_then(|d| d.get(name)) else {
                    return ColorSpace::Unsupported;
                };
                let resolved = held(doc, entry);
                match &*resolved {
                    Object::Name(n) => base_space(n).map_or(ColorSpace::Unsupported, ColorSpace::Base),
                    Object::Array(arr) => self.resolve_cs_array(arr, cs_dict),
                    _ => ColorSpace::Unsupported,
                }
            }
            [Object::Array(arr)] => self.resolve_cs_array(arr, cs_dict),
            arr if arr.len() == 4 => self.resolve_cs_array(arr, cs_dict),
            _ => ColorSpace::Unsupported,
        }
    }

    /// Resolves a colour-space array: a device, ICC-based or CIE-based (`CalGray`, `CalRGB`) space
    /// by its components, or `[/Indexed base hival lookup]`. Others (`Separation`, `DeviceN`,
    /// `Lab`, `Pattern`) are not read.
    fn resolve_cs_array(&mut self, arr: &[Object], cs_dict: Option<&Dict>) -> ColorSpace {
        let doc = self.doc;
        let Some(first) = arr.first().map(|o| held(doc, o)) else {
            return ColorSpace::Unsupported;
        };
        if first.as_name() != Some(b"Indexed") {
            return array_base(doc, arr).map_or(ColorSpace::Unsupported, ColorSpace::Base);
        }
        if arr.len() != 4 {
            return ColorSpace::Unsupported;
        }
        let Some(base) = named_base(doc, &arr[1], cs_dict) else {
            return ColorSpace::Unsupported;
        };
        let Some(hival) = held(doc, &arr[2]).as_int().filter(|&h| (0..=255).contains(&h)) else {
            return ColorSpace::Unsupported;
        };
        let hival = hival as usize;
        let need = (hival + 1) * base.stride();
        let lookup = held(doc, &arr[3]);
        let table: Rc<[u8]> = match &*lookup {
            // Only the bytes the table uses are copied, however long the string is.
            Object::String(s) => Rc::from(&s.bytes[..s.bytes.len().min(need)]),
            Object::Stream(stream) => {
                let cached = match &arr[3] {
                    Object::Ref(id) => self.lookups.get(id).cloned(),
                    _ => None,
                };
                let decoded = match cached {
                    Some(decoded) => decoded,
                    None => {
                        let decoded =
                            self.budget.decode_strict(doc, stream).ok().map(|bytes| Rc::<[u8]>::from(&bytes[..bytes.len().min(MAX_INDEXED_TABLE)]));
                        if let Object::Ref(id) = &arr[3] {
                            self.lookups.insert(*id, decoded.clone());
                        }
                        decoded
                    }
                };
                match decoded {
                    Some(bytes) if bytes.len() <= need => bytes,
                    Some(bytes) => Rc::from(&bytes[..need]),
                    None => return ColorSpace::Unsupported,
                }
            }
            _ => return ColorSpace::Unsupported,
        };
        ColorSpace::Indexed { base, hival, table }
    }
}

/// The device space `o` names, or, when `o` names an entry of the `/ColorSpace` resources, the
/// space that entry is. An Indexed space's base may be either.
fn named_base(doc: &Document, o: &Object, cs_dict: Option<&Dict>) -> Option<BaseSpace> {
    let o = held(doc, o);
    match &*o {
        Object::Name(n) => base_space(n).or_else(|| {
            let entry = held(doc, cs_dict?.get(n)?);
            match &*entry {
                Object::Name(bn) => base_space(bn),
                Object::Array(ba) => array_base(doc, ba),
                _ => None,
            }
        }),
        Object::Array(ba) => array_base(doc, ba),
        _ => None,
    }
}

/// The components of a colour-space array that is not Indexed: `[/DeviceRGB]`, `[/CalGray ..]`
/// and `[/CalRGB ..]` by their names, `[/ICCBased stream]` by the stream's `/N`, or, when that is
/// not 1, 3 or 4, by its `/Alternate`.
fn array_base(doc: &Document, arr: &[Object]) -> Option<BaseSpace> {
    let first = held(doc, arr.first()?);
    match (first.as_name()?, arr.len()) {
        (b"CalGray", 2) => Some(BaseSpace::Gray),
        (b"CalRGB", 2) => Some(BaseSpace::Rgb),
        (b"ICCBased", 2) => {
            let profile = held(doc, &arr[1]);
            let Object::Stream(stream) = &*profile else { return None };
            let by_n = stream.dict.get(b"N").and_then(|n| held(doc, n).as_int()).and_then(|n| match n {
                1 => Some(BaseSpace::Gray),
                3 => Some(BaseSpace::Rgb),
                4 => Some(BaseSpace::Cmyk),
                _ => None,
            });
            by_n.or_else(|| {
                let alternate = held(doc, stream.dict.get(b"Alternate")?);
                match &*alternate {
                    Object::Name(n) => base_space(n),
                    Object::Array(a) if a.len() == 1 => held(doc, &a[0]).as_name().and_then(base_space),
                    _ => None,
                }
            })
        }
        (name, 1) => base_space(name),
        _ => None,
    }
}

/// Maps a device colour-space name to [`BaseSpace`].
fn base_space(name: &[u8]) -> Option<BaseSpace> {
    match name {
        b"DeviceGray" => Some(BaseSpace::Gray),
        b"DeviceRGB" => Some(BaseSpace::Rgb),
        b"DeviceCMYK" => Some(BaseSpace::Cmyk),
        _ => None,
    }
}

/// Converts finite colour components in `base` into `[r, g, b]`.
fn base_rgb(base: BaseSpace, values: &[f64]) -> Option<[f64; 3]> {
    if !values.iter().all(|v| v.is_finite()) {
        return None;
    }
    match (base, values) {
        (BaseSpace::Gray, &[g]) => Some([g.clamp(0.0, 1.0); 3]),
        (BaseSpace::Rgb, &[r, g, b]) => Some([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]),
        (BaseSpace::Cmyk, &[c, m, y, k]) => {
            let (c, m, y, k) = (c.clamp(0.0, 1.0), m.clamp(0.0, 1.0), y.clamp(0.0, 1.0), k.clamp(0.0, 1.0));
            Some([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)])
        }
        _ => None,
    }
}

/// Evaluates an indexed lookup entry at `idx`.
fn indexed_rgb(base: BaseSpace, hival: usize, table: &[u8], idx: f64) -> Option<[f64; 3]> {
    let i = (idx.round().max(0.0) as usize).min(hival);
    let stride = base.stride();
    let start = i.checked_mul(stride)?;
    let bytes = table.get(start..start.checked_add(stride)?)?;
    let comps: Vec<f64> = bytes.iter().map(|&b| f64::from(b) / 255.0).collect();
    base_rgb(base, &comps)
}

/// Initial fill colour installed by `cs` (ISO 32000-2 §8.6.3 / §8.6.5 / §8.6.6.3): black for a
/// device space, entry 0 for an Indexed one. A space that is not read gets black, as an earlier
/// light fill must not stand for a colour that is not known.
fn initial_rgb(cs: &ColorSpace) -> [f64; 3] {
    match cs {
        ColorSpace::Indexed { base, hival, table } => indexed_rgb(*base, *hival, table, 0.0).unwrap_or([0.0; 3]),
        ColorSpace::Base(_) | ColorSpace::Unsupported => [0.0; 3],
    }
}

/// Evaluates `sc`/`scn` (or `SC`/`SCN`) operands against the non-stroking (or stroking)
/// [`ColorSpace`] in force.
fn sc_rgb(cs: &ColorSpace, op: &Op) -> Option<[f64; 3]> {
    let values: Vec<f64> = op.operands.iter().map(Object::as_f64).collect::<Option<_>>()?;
    if !values.iter().all(|v| v.is_finite()) {
        return None;
    }
    match cs {
        ColorSpace::Base(base) => base_rgb(*base, &values),
        ColorSpace::Indexed { base, hival, table } => {
            let &[idx] = values.as_slice() else { return None };
            indexed_rgb(*base, *hival, table, idx)
        }
        ColorSpace::Unsupported => None,
    }
}

/// The `x y` operands of `m`/`l`, mapped to user space.
fn user_point(gs: &Gs, op: &Op) -> Option<[f64; 2]> {
    let [x, y] = op.nums::<2>().filter(|v| v.iter().all(|n| n.is_finite()))?;
    let (x, y) = gs.ctm.apply(x, y);
    Some([x, y])
}

impl Gs {
    /// The stroking or the non-stroking color.
    fn color(&mut self, stroking: bool) -> &mut [f64; 3] {
        if stroking { &mut self.stroke } else { &mut self.fill }
    }

    /// The stroking or the non-stroking colour space.
    fn space(&self, stroking: bool) -> &ColorSpace {
        if stroking { &self.stroke_cs } else { &self.cs }
    }

    /// Sets one side's colour space and its colour in it, as `G`/`g`, `RG`/`rg`, `K`/`k` and
    /// `CS`/`cs` do.
    fn set_color(&mut self, stroking: bool, space: ColorSpace, rgb: [f64; 3]) {
        if stroking {
            self.stroke_cs = space;
        } else {
            self.cs = space;
        }
        *self.color(stroking) = rgb;
    }

    /// Whether an opaque rect/strip painted in this state may exactly occlude earlier layers.
    fn exact_occlusion(&self, for_stroke: bool) -> bool {
        !self.clip_unmodeled && !self.non_normal_blend && !self.has_smask && (!for_stroke || !self.dashed)
    }
}

fn is_normal_blend(doc: &Document, obj: &Object) -> bool {
    let resolved = held(doc, obj);
    match &*resolved {
        Object::Name(n) => matches!(n.as_slice(), b"Normal" | b"Compatible"),
        Object::Array(items) => items.first().and_then(|o| held(doc, o).as_name().map(|n| matches!(n, b"Normal" | b"Compatible"))).unwrap_or(false),
        _ => false,
    }
}

/// Apply what a named ExtGState sets of the state tracked here: the non-stroking and stroking
/// alphas (`/ca`, `/CA`), the line width (`/LW`), the line cap (`/LC`), the dash pattern (`/D`),
/// the blend mode (`/BM`) and the soft mask (`/SMask`). A key it leaves out keeps its value.
fn ext_state(doc: &Document, resources: &Dict, name: &[u8], gs: &mut Gs) {
    // Borrowed, not copied: a `gs` must not cost the size of the whole ExtGState table.
    let states = resources.get(b"ExtGState").map(|o| doc.resolve(o));
    let state = states.as_deref().and_then(Object::as_dict).and_then(|d| d.get(name)).map(|o| doc.resolve(o));
    let Some(state) = state.as_deref().and_then(Object::as_dict) else { return };
    let num = |key: &[u8]| state.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_f64()).filter(|v| v.is_finite());
    if let Some(a) = num(b"ca") {
        gs.alpha = a.clamp(0.0, 1.0);
    }
    if let Some(a) = num(b"CA") {
        gs.stroke_alpha = a.clamp(0.0, 1.0);
    }
    if let Some(w) = num(b"LW").filter(|w| *w >= 0.0) {
        gs.width = w;
    }
    if let Some(c) = num(b"LC").filter(|c| [0.0, 1.0, 2.0].contains(c)) {
        gs.cap = c as i64;
    }
    if let Some(bm) = state.get(b"BM") {
        gs.non_normal_blend = !is_normal_blend(doc, bm);
    }
    if let Some(smask) = state.get(b"SMask") {
        let sm = held(doc, smask);
        gs.has_smask = !matches!(&*sm, Object::Null) && sm.as_name() != Some(b"None");
    }
    if let Some(dash) = state.get(b"D")
        && let Object::Array(pair) = &*held(doc, dash)
        && let Some(first) = pair.first()
        && let Object::Array(pattern) = &*held(doc, first)
    {
        gs.dashed = !pattern.is_empty();
    }
}

/// Empty shows and TJ positioning adjustments contribute no outline to a text clip.
fn shows_glyphs(op: &Op) -> bool {
    let nonempty = |value: &Object| matches!(value, Object::String(text) if !text.bytes.is_empty());
    match op.operands.last() {
        Some(Object::Array(items)) if op.is("TJ") => items.iter().any(nonempty),
        Some(value) if !op.is("TJ") => nonempty(value),
        _ => false,
    }
}

/// Only explicit groups in `/D /OFF` suppress covers. `/BaseState`, `/ON` and
/// optional-content membership dictionaries stay visible to the audit.
fn off_layers(doc: &Document) -> HashSet<ObjRef> {
    let Some(root) = doc.trailer().get(b"Root").map(|value| doc.resolve(value)) else { return HashSet::new() };
    let props = root.as_dict().and_then(|dict| dict.get(b"OCProperties")).map(|value| doc.resolve(value));
    let configuration = props.as_deref().and_then(Object::as_dict).and_then(|dict| dict.get(b"D")).map(|value| doc.resolve(value));
    let off = configuration.as_deref().and_then(Object::as_dict).and_then(|dict| dict.get(b"OFF")).map(|value| doc.resolve(value));
    off.as_deref()
        .and_then(Object::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| if let Object::Ref(id) = value { Some(*id) } else { None })
        .collect()
}

/// Every opaque filled rectangle drawn by a page's content (and its form XObjects), with paint
/// positions. A page's content streams are walked once, joined, with one graphics state, so
/// state set in an earlier stream is still in force in the later ones. Any content stream that
/// cannot be decoded, or content and forms that decode or enter past one page's [`DecodeBudget`]
/// in all, is an audit failure, never an empty result.
pub fn filled_rects(doc: &Document, page: &Dict, blank_clips: &HashSet<usize>) -> Result<Vec<FilledRect>, AuditError> {
    let resources = page.get(b"Resources").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let contents: Vec<Object> = match page.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    let mut budget = DecodeBudget::page();
    let mut streams = Vec::with_capacity(contents.len());
    for c in &contents {
        if let Object::Stream(s) = &*doc.resolve(c) {
            streams.push(budget.decode_strict(doc, s)?);
        }
    }
    let pieces = Pieces::join(&streams);
    let mut w = Walker {
        doc,
        pieces: &pieces,
        out: Vec::new(),
        ops_seen: 0,
        path_work: 0,
        whole_work: 0,
        budget,
        off_layers: off_layers(doc),
        blank_clips,
        lookups: HashMap::new(),
        appearance_rect: None,
        appearance_paints: Vec::new(),
    };
    let mut gs = Gs::default();
    let mut stack = Vec::new();
    // Read one operator at a time: the joined stream can hold millions of them within the
    // decode budget, and the walk only ever needs the current one.
    w.walk_ops(ops(pieces.data()), &mut gs, &mut stack, &resources, 0, None)?;
    Ok(w.out)
}

/// One opaque painted region from a `/Square` normal appearance stream, in page user space
/// (clipped to the annotation's `/Rect`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AppearancePaint {
    /// `[x0, y0, x1, y1]`, normalized and finite.
    pub rect: [f64; 4],
    /// Paint colour as sRGB-ish `[r, g, b]`, or `None` for unknown opaque paint (image, shading).
    pub rgb: Option<[f64; 3]>,
    /// True when `rect` is the exact painted region (axis-aligned filled rect or exact stroked
    /// rect), so later layers of this kind occlude earlier paint beneath them. False for
    /// conservative bounding boxes (skewed rect, curved fill, unmodeled stroke, image, shading).
    pub exact: bool,
    /// Page-space stroke width for an unmodeled opaque stroke (diagonal, curved, multi-segment);
    /// `None` for fills, exact stroked rects, images, and shadings.
    pub stroke_width: Option<f64>,
}

/// Visible opaque paints of one normal appearance stream, after later exact fills have occluded
/// earlier paint beneath them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PaintedStream {
    /// Pairwise-disjoint exact painted rectangles remaining visible.
    pub exact: Vec<AppearancePaint>,
    /// Conservative approximate paints (curved fills, unmodeled strokes, skewed rects, images,
    /// shadings, or paints under unmodeled clip/blend/mask/dash state) remaining visible after
    /// subtracting later exact fills.
    pub approx: Vec<AppearancePaint>,
}

impl PaintedStream {
    pub(crate) fn paint_count(&self) -> usize {
        self.exact.len().saturating_add(self.approx.len())
    }
}

/// What a `/Square` annotation's normal appearance stream (`/AP /N`) paints.
pub(crate) enum SquareAppearance {
    /// No normal appearance stream (`/AP` absent or `null`, or `/AP` dict with `/N` absent or
    /// `null`): the viewer synthesizes the annotation from `/IC`, `/ca` and `/CA`.
    Absent,
    /// A readable normal appearance stream that paints no opaque fill, stroke or other shape.
    Transparent,
    /// One or more readable normal appearance streams (one for a single `/N` stream or a selected
    /// `/AS` state; several for an `/N` state subdictionary with no `/AS`) that paint opaque
    /// geometry in page space.
    Painted(Vec<PaintedStream>),
    /// A malformed or unloadable `/AP` or `/N`, an undecodable or budget-exceeding stream, or
    /// opaque paint whose `/BBox`/`/Matrix` cannot be mapped cleanly to `/Rect`: fail closed as
    /// an opaque cover over `/Rect`.
    UnknownOpaque,
}

fn try_nums<const N: usize>(doc: &Document, obj: &Object) -> Result<Option<[f64; N]>, ()> {
    let resolved = try_held(doc, obj)?;
    let Some(arr) = resolved.as_array() else { return Ok(None) };
    if arr.len() != N {
        return Ok(None);
    }
    let mut out = [0.0; N];
    for (slot, item) in out.iter_mut().zip(arr) {
        let item = try_held(doc, item)?;
        let Some(v) = item.as_f64().filter(|v| v.is_finite()) else { return Ok(None) };
        *slot = v;
    }
    Ok(Some(out))
}

/// Maps an annotation appearance stream's form space into page user space (ISO 32000-2 §12.5.5):
/// transforms `/BBox` by `/Matrix` (default identity), then scales and translates that box onto
/// `annot_rect`. Returns `Err` on an unloadable indirect reference, `Ok(None)` when `/BBox` is
/// missing or degenerate or the transform is non-finite.
fn appearance_matrix(doc: &Document, stream_dict: &Dict, annot_rect: [f64; 4]) -> Result<Option<Matrix>, ()> {
    let Some(bbox_obj) = stream_dict.get(b"BBox") else { return Ok(None) };
    let Some([bx0, by0, bx1, by1]) = try_nums::<4>(doc, bbox_obj)? else { return Ok(None) };
    let matrix = match stream_dict.get(b"Matrix") {
        None => Matrix::IDENTITY,
        Some(m_obj) => {
            let m_resolved = try_held(doc, m_obj)?;
            if matches!(*m_resolved, Object::Null) {
                Matrix::IDENTITY
            } else if let Some(m) = try_nums::<6>(doc, &m_resolved)? {
                Matrix(m)
            } else {
                return Ok(None);
            }
        }
    };
    let norm_bbox = [bx0.min(bx1), by0.min(by1), bx0.max(bx1), by0.max(by1)];
    let t = matrix.bbox(norm_bbox);
    let (tw, th) = (t[2] - t[0], t[3] - t[1]);
    let (rw, rh) = (annot_rect[2] - annot_rect[0], annot_rect[3] - annot_rect[1]);
    if !(t.iter().all(|v| v.is_finite()) && tw.is_finite() && th.is_finite() && tw > 0.0 && th > 0.0 && rw > 0.0 && rh > 0.0) {
        return Ok(None);
    }
    let (sx, sy) = (rw / tw, rh / th);
    let align = Matrix([sx, 0.0, 0.0, sy, annot_rect[0] - t[0] * sx, annot_rect[1] - t[1] * sy]);
    let total = matrix.then(&align);
    Ok(total.0.iter().all(|v| v.is_finite()).then_some(total))
}

/// `a \ b` as up to four pairwise-disjoint non-empty rectangles.
fn subtract_rect(a: [f64; 4], b: [f64; 4], out: &mut Vec<[f64; 4]>) {
    let ix0 = a[0].max(b[0]);
    let iy0 = a[1].max(b[1]);
    let ix1 = a[2].min(b[2]);
    let iy1 = a[3].min(b[3]);
    if ix0 >= ix1 || iy0 >= iy1 {
        out.push(a);
        return;
    }
    if a[0] < ix0 {
        out.push([a[0], a[1], ix0, a[3]]);
    }
    if ix1 < a[2] {
        out.push([ix1, a[1], a[2], a[3]]);
    }
    if a[1] < iy0 {
        out.push([ix0, a[1], ix1, iy0]);
    }
    if iy1 < a[3] {
        out.push([ix0, iy1, ix1, a[3]]);
    }
}

fn subtract_layer(list: &mut Vec<AppearancePaint>, cutter: [f64; 4], work: &mut usize) -> bool {
    if list.is_empty() {
        return true;
    }
    if *work >= MAX_OCCLUSION_WORK {
        return false;
    }
    let mut next = Vec::with_capacity(list.len().min(MAX_VISIBLE_PIECES));
    let mut pieces = Vec::with_capacity(4);
    for item in list.iter() {
        *work = work.saturating_add(1);
        if *work > MAX_OCCLUSION_WORK {
            return false;
        }
        if inside(&item.rect, &cutter) {
            continue;
        }
        if next.len().saturating_add(4) > MAX_VISIBLE_PIECES {
            return false;
        }
        pieces.clear();
        subtract_rect(item.rect, cutter, &mut pieces);
        for &rect in &pieces {
            next.push(AppearancePaint { rect, ..*item });
        }
    }
    *list = next;
    true
}

/// A colour (`None` when it is not known) and the rectangles painted in it.
type ColorRects = (Option<[f64; 3]>, Vec<[f64; 4]>);

/// Joins touching or overlapping exact rectangles that share the exact same colour, keeping
/// deterministic order.
fn merge_exact_same_color(exact: Vec<AppearancePaint>) -> Vec<AppearancePaint> {
    if exact.len() < 2 {
        return exact;
    }
    let mut by_color: Vec<ColorRects> = Vec::new();
    let mut index: HashMap<Option<[u64; 3]>, usize> = HashMap::new();
    for paint in exact {
        let key = paint.rgb.map(|c| c.map(f64::to_bits));
        let slot = *index.entry(key).or_insert_with(|| {
            let i = by_color.len();
            by_color.push((paint.rgb, Vec::new()));
            i
        });
        by_color[slot].1.push(paint.rect);
    }
    let mut out = Vec::new();
    for (rgb, rects) in by_color {
        for rect in join_touching(rects) {
            out.push(AppearancePaint { rect, rgb, exact: true, stroke_width: None });
        }
    }
    out
}

/// Resolves paint order for one appearance stream: later exact opaque rectangles occlude earlier
/// paint underneath them, while approximate bounds add coverage without erasing earlier layers.
/// Returns `None` if either the occlusion work budget or the piece cap is exceeded so the caller
/// fails closed to [`SquareAppearance::UnknownOpaque`].
fn visible_paints(paints: Vec<AppearancePaint>) -> Option<PaintedStream> {
    let mut exact: Vec<AppearancePaint> = Vec::new();
    let mut approx: Vec<AppearancePaint> = Vec::new();
    let mut work = 0usize;
    for paint in paints {
        if paint.exact {
            if !subtract_layer(&mut exact, paint.rect, &mut work) || !subtract_layer(&mut approx, paint.rect, &mut work) {
                return None;
            }
            if exact.len() >= MAX_VISIBLE_PIECES {
                return None;
            }
            exact.push(paint);
        } else {
            if approx.len() >= MAX_VISIBLE_PIECES {
                return None;
            }
            approx.push(paint);
        }
    }
    let exact = merge_exact_same_color(exact);
    Some(PaintedStream { exact, approx })
}

/// Reads what the appearance streams of annotations paint, with one decode allowance for the
/// page they are on.
pub(crate) struct AppearanceCheck {
    budget: DecodeBudget,
    off_layers: HashSet<ObjRef>,
}

impl AppearanceCheck {
    pub(crate) fn new(doc: &Document) -> Self {
        Self { budget: DecodeBudget::page(), off_layers: off_layers(doc) }
    }

    /// Inspects the normal appearance of the annotation `annot` with the opacity its own graphics
    /// state gives: the annotation's `/ca` and `/CA` do not apply to what an appearance stream
    /// paints. Absent or `null` `/AP` or `/AP /N` reports [`SquareAppearance::Absent`] so callers
    /// fall back to `/IC` and `/ca`/`/CA`; malformed or unloadable entries and undecodable streams
    /// report [`SquareAppearance::UnknownOpaque`] so the audit fails closed.
    pub(crate) fn check(&mut self, doc: &Document, annot: &Dict, annot_rect: [f64; 4]) -> SquareAppearance {
        let Some(ap_obj) = annot.get(b"AP") else {
            return SquareAppearance::Absent;
        };
        let Ok(ap) = try_held(doc, ap_obj) else {
            return SquareAppearance::UnknownOpaque;
        };
        let ap_dict = match &*ap {
            Object::Null => return SquareAppearance::Absent,
            Object::Dict(d) => d,
            _ => return SquareAppearance::UnknownOpaque,
        };
        let Some(normal_obj) = ap_dict.get(b"N") else {
            return SquareAppearance::Absent;
        };
        let Ok(normal) = try_held(doc, normal_obj) else {
            return SquareAppearance::UnknownOpaque;
        };
        match &*normal {
            Object::Null => SquareAppearance::Absent,
            Object::Stream(stream) => self.check_stream(doc, stream, annot_rect),
            // A set of states: the one `/AS` names, or any of them when it names none.
            Object::Dict(states) => self.check_states(doc, annot, states, annot_rect),
            _ => SquareAppearance::UnknownOpaque,
        }
    }

    fn check_states(&mut self, doc: &Document, annot: &Dict, states: &Dict, annot_rect: [f64; 4]) -> SquareAppearance {
        if let Some(as_obj) = annot.get(b"AS") {
            let Ok(current) = try_held(doc, as_obj) else {
                return SquareAppearance::UnknownOpaque;
            };
            match &*current {
                Object::Null => {}
                Object::Name(name) => {
                    let Some(entry) = states.get(name) else {
                        return SquareAppearance::Transparent;
                    };
                    let Ok(state) = try_held(doc, entry) else {
                        return SquareAppearance::UnknownOpaque;
                    };
                    return self.check_state(doc, &state, annot_rect);
                }
                _ => return SquareAppearance::UnknownOpaque,
            }
        }
        let mut painted = Vec::new();
        for (_, o) in states.iter() {
            let Ok(state) = try_held(doc, o) else {
                return SquareAppearance::UnknownOpaque;
            };
            match self.check_state(doc, &state, annot_rect) {
                SquareAppearance::UnknownOpaque => return SquareAppearance::UnknownOpaque,
                SquareAppearance::Painted(streams) => painted.extend(streams),
                SquareAppearance::Absent | SquareAppearance::Transparent => {}
            }
        }
        if painted.is_empty() { SquareAppearance::Transparent } else { SquareAppearance::Painted(painted) }
    }

    fn check_state(&mut self, doc: &Document, state: &Object, annot_rect: [f64; 4]) -> SquareAppearance {
        match state {
            Object::Stream(stream) => self.check_stream(doc, stream, annot_rect),
            Object::Null => SquareAppearance::Transparent,
            _ => SquareAppearance::UnknownOpaque,
        }
    }

    fn check_stream(&mut self, doc: &Document, stream: &pdfcraft_cos::Stream, annot_rect: [f64; 4]) -> SquareAppearance {
        let Ok(mapping) = appearance_matrix(doc, &stream.dict, annot_rect) else {
            return SquareAppearance::UnknownOpaque;
        };
        let resources = match stream.dict.get(b"Resources") {
            None => None,
            Some(o) => match try_held(doc, o) {
                Ok(r) => Some(r),
                Err(()) => return SquareAppearance::UnknownOpaque,
            },
        };
        let empty = Dict::new();
        let resources = resources.as_deref().and_then(Object::as_dict).unwrap_or(&empty);
        let streams: Vec<Vec<u8>> = Vec::new();
        let pieces = Pieces::join(&streams);
        let blank_clips = HashSet::new();
        let mut w = Walker {
            doc,
            pieces: &pieces,
            out: Vec::new(),
            ops_seen: 0,
            path_work: 0,
            whole_work: 0,
            budget: std::mem::replace(&mut self.budget, DecodeBudget::new(0, 0)),
            off_layers: std::mem::take(&mut self.off_layers),
            blank_clips: &blank_clips,
            lookups: HashMap::new(),
            appearance_rect: Some(annot_rect),
            appearance_paints: Vec::new(),
        };
        let walked = w.budget.decode_strict(doc, stream).map_err(AuditError::from).and_then(|data| {
            let mut gs = Gs::default();
            if let Some(ctm) = mapping {
                gs.ctm = ctm;
                gs.clip = Clip::Rect(annot_rect);
                let [a, b, c, d, ..] = ctm.0;
                if !((b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0)) {
                    gs.clip_unmodeled = true;
                }
            }
            w.walk_ops(ops(&data), &mut gs, &mut Vec::new(), resources, 1, Some((0, 0)))
        });
        let appearance = if walked.is_err() {
            SquareAppearance::UnknownOpaque
        } else if w.appearance_paints.is_empty() {
            SquareAppearance::Transparent
        } else if mapping.is_none() {
            // Opaque paint exists, but `/BBox` or `/Matrix` could not map it to `/Rect`: fail closed.
            SquareAppearance::UnknownOpaque
        } else {
            visible_paints(w.appearance_paints).map_or(SquareAppearance::UnknownOpaque, |ps| SquareAppearance::Painted(vec![ps]))
        };
        self.budget = w.budget;
        self.off_layers = w.off_layers;
        appearance
    }
}
