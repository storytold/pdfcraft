//! Edit a PDF ▸ select and delete vector artwork painted directly by the page's content
//! streams. Chrome/Skia prints, for example, draw menu and toolbar icons as inline paths, not as
//! images or Form XObjects, so the image inventory cannot see them.
//!
//! A graphic is either a whole `q … Q` scope that paints only paths (its nested pure scopes
//! included), or, for paths painted in a scope shared with text, images or other content, one
//! painted path. Deleting a whole scope removes its saved graphics state with it; deleting a
//! path run removes only its construction and painting operators, never the colour, clip or
//! text state between them, which also belongs to the content that follows. A path that also
//! sets a clip (`re W f`) keeps its path and clip when deleted, only its paint becomes `n`, and
//! it can't be moved or resized, because that would move or scale the clip of the content after
//! it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use pdfcraft_content::{Matrix, Op, serialize_ops};
use pdfcraft_cos::{Document, ObjRef, Object};

use crate::EditError;
use crate::text::content_streams;

/// The most graphics one page's inventory lists, like [`crate::images::MAX_PAGE_IMAGES`].
pub const MAX_PAGE_GRAPHICS: usize = 100_000;
const MAX_OPERATIONS: usize = 100_000;
const MAX_DEPTH: usize = 1_024;
const MAX_COORDINATE: f64 = 1e12;
/// A shape covering this much of the page is background artwork, not an object to click.
const BACKGROUND_SHARE: f64 = 0.9;
/// A zero-width line is the thinnest the device renders (ISO 32000-1 §8.4.3.2), about one pixel:
/// half a point either side, in page space, so a flat hairline is still a selectable object.
const HAIRLINE_REACH: f64 = 0.5;
/// How far a flattened Bézier curve may lie from the curve, in page points.
const CURVE_TOLERANCE: f64 = 0.1;
/// The most pieces one curve may be split into: a bound on hostile input, far past
/// [`CURVE_TOLERANCE`] for any curve inside [`MAX_COORDINATE`].
const MAX_CURVE_DEPTH: u32 = 20;
/// The most edges the non-rectangular clips in effect hold together: a memory bound. Flattened
/// to [`CURVE_TOLERANCE`] it still leaves room for a detailed outline.
const MAX_CLIP_EDGES: usize = 100_000;
/// The most edge tests one page's graphics may need to find what its clips hide. Without it,
/// graphics times clip edges is quadratic on hostile input.
const MAX_CLIP_WORK: usize = 20_000_000;
/// The most dash entries one page's graphics scan retains across all ExtGState aliases.
const MAX_DASH_ENTRIES: usize = 100_000;
/// A path is listed when its box comes this close to a clip's outline: a flattened curve's chord
/// lies inside the arc, so the test errs toward listing.
const CLIP_SLACK: f64 = 0.5;

/// A visible piece of vector artwork on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct PageGraphic {
    /// Its visible box in user space, clipped to the page and the active clips.
    pub rect: [f64; 4],
    /// The painted box including the stroke width, before clipping to the crop or a clip.
    painted_rect: [f64; 4],
    /// The painted path's box without the stroke width, for a resize that must move the path.
    path_rect: [f64; 4],
    /// The operators it occupies in the page's joined streams (zero-based, end exclusive).
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// The clip in effect where the graphic is painted (page space), intersected with the page crop.
    /// A direct path rewrite cannot move a clip set before it, so a resize checks this against the
    /// page box.
    clip: [f64; 4],
    /// The clip in effect before it is intersected with the page crop: moving an own clip shifts
    /// this, then intersects the shifted box with the crop.
    clip_before_crop: [f64; 4],
    /// The clip bounds that stay fixed when the graphic moves, including the page crop.
    fixed_clip: [f64; 4],
    /// The clip bounds that move with the graphic's own scope, when it has one.
    moving_clip: Option<[f64; 4]>,
    /// The page crop this graphic was listed against.
    crop: [f64; 4],
    /// A whole `q … Q` scope (rather than a path painted in a shared scope).
    whole_scope: bool,
    /// The painted paths it groups, as operator ranges (zero-based, end exclusive) and the
    /// transform that maps their local coordinates to page user space.
    runs: Vec<(usize, usize, Matrix)>,
    /// Every painted path of a whole scope, including ones the crop or a clip hides: a stroked
    /// resize rewrites all of them so no part of the geometry is left behind.
    members: Vec<(usize, usize, Matrix)>,
    /// Each run's path box and stroke-expanded painted box, in the same order as `runs`: a
    /// resize fits every run's own reach, so the run that determines an outer edge can change.
    run_boxes: Vec<([f64; 4], [f64; 4])>,
    /// Each run's dash pattern, phase and stroke reach, when it paints a dashed stroke only.
    run_dashes: Vec<Option<(Arc<[f64]>, f64, [f64; 2])>>,
    /// The transform in effect just before `start`, so a whole scope can be wrapped by a `cm`
    /// that acts in page user space (as an image's own scope is transformed).
    matrix: Matrix,
    /// A non-rectangular clip is in effect, so `rect` is not the visible region's bounds.
    outline: bool,
    /// The clip was set inside this graphic's own scope, so it moves with the graphic.
    own_clip: bool,
    /// A copied member outside the visible runs extends beyond the page crop.
    members_cut: bool,
}

fn page_of(doc: &Document, page: usize) -> Result<pdfcraft_model::Page, EditError> {
    pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))
}

fn rect_cut_by_crop(rect: [f64; 4], crop: [f64; 4]) -> bool {
    let eps = 1e-9;
    rect[0] < crop[0] - eps || rect[1] < crop[1] - eps || rect[2] > crop[2] + eps || rect[3] > crop[3] + eps
}

impl PageGraphic {
    /// Whether the page crop cuts this graphic's painted geometry, so a copy must keep the crop.
    pub(crate) fn cut_by(&self, crop: [f64; 4]) -> bool {
        self.members_cut || rect_cut_by_crop(self.painted_rect, crop)
    }

    /// Whether this graphic is `old` translated by `offset`, with the same clip and shape kind.
    pub(crate) fn matches_move_of(&self, old: &PageGraphic, offset: [f64; 2]) -> bool {
        let near = |a: [f64; 4], b: [f64; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.01);
        let shifted = |r: [f64; 4]| [r[0] + offset[0], r[1] + offset[1], r[2] + offset[0], r[3] + offset[1]];
        // Fixed clips stay put; only the graphic's own clip moves, then the two are intersected.
        let old_clip = match old.moving_clip {
            Some(moving) => intersection(shifted(moving), old.fixed_clip).unwrap_or([0.0; 4]),
            None => old.fixed_clip,
        };
        near(self.painted_rect, shifted(old.painted_rect))
            && near(self.path_rect, shifted(old.path_rect))
            && near(self.clip, old_clip)
            && self.whole_scope == old.whole_scope
            && self.outline == old.outline
    }
}

fn intersection(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let r = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    (r.iter().all(|v| v.is_finite()) && r[2] > r[0] && r[3] > r[1]).then_some(r)
}

fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// A path's bounding box in user space, extended as its operators are read.
#[derive(Clone, Copy)]
struct Bounds {
    min: [f64; 2],
    max: [f64; 2],
    any: bool,
}

impl Bounds {
    fn new() -> Self {
        Self { min: [f64::INFINITY; 2], max: [f64::NEG_INFINITY; 2], any: false }
    }

    fn add(&mut self, x: f64, y: f64) {
        if x.is_finite() && y.is_finite() && x.abs() <= MAX_COORDINATE && y.abs() <= MAX_COORDINATE {
            self.any = true;
            self.min[0] = self.min[0].min(x);
            self.min[1] = self.min[1].min(y);
            self.max[0] = self.max[0].max(x);
            self.max[1] = self.max[1].max(y);
        }
    }

    fn rect(&self) -> Option<[f64; 4]> {
        let r = [self.min[0], self.min[1], self.max[0], self.max[1]];
        (self.any && r[2] > r[0] && r[3] > r[1]).then_some(r)
    }

    /// The box as read, even with no area: a horizontal or vertical line has a real extent on
    /// one axis, which its stroke makes visible.
    fn any_rect(&self) -> Option<[f64; 4]> {
        self.any.then_some([self.min[0], self.min[1], self.max[0], self.max[1]])
    }

    /// Like [`Self::rect`], grown by `margin` on each axis so a stroked line with no area of its
    /// own is still a selectable object.
    fn stroked_rect(&self, margin: [f64; 2]) -> Option<[f64; 4]> {
        if !self.any || margin.iter().any(|m| !m.is_finite() || *m < 0.0) {
            return None;
        }
        let r = [self.min[0] - margin[0], self.min[1] - margin[1], self.max[0] + margin[0], self.max[1] + margin[1]];
        (r[2] > r[0] && r[3] > r[1]).then_some(r)
    }
}

/// A painted path (or, while parsing, the path being built).
struct Run {
    start: usize,
    end: usize,
    rect: [f64; 4],
    /// The stroke-expanded box before clipping.
    painted_rect: [f64; 4],
    /// The path box without a stroke's width.
    path_rect: [f64; 4],
    scope: usize,
    /// The transform in effect when the path started (local coordinates to page user space).
    matrix: Matrix,
    /// The clip in effect where the path is painted.
    clip: [f64; 4],
    /// The clip in effect before intersecting the page crop.
    clip_before_crop: Option<[f64; 4]>,
    /// Each clip rectangle in effect and the operator that set it (or `usize::MAX` for the crop).
    clip_layers: Vec<(usize, [f64; 4])>,
    /// The operator that set the clip in effect where the path is painted.
    clip_origin: Option<usize>,
    /// The dash pattern and phase of a dashed stroke-only path.
    dash: Option<(Arc<[f64]>, f64)>,
    /// The page-space stroke reach on each axis.
    reach: [f64; 2],
    /// A filled rectangle covering the page: background artwork, not an object to click.
    background: bool,
    /// A non-rectangular clip is in effect: its box is not the visible region's bounds.
    outline: bool,
}

/// A saved graphics state (`q`) and the purity of its contents.
struct Scope {
    start: usize,
    end: usize,
    /// The transform in effect just before its `q`.
    matrix: Matrix,
    parent: Option<usize>,
    /// A `q`, not the page's implicit outer scope; only these can be deleted as a whole.
    real: bool,
    /// It directly contains something other than path painting (text, an image, a Form, …).
    other: bool,
    /// A nested scope contains something other than graphics state and path operators.
    impure_child: bool,
    /// It (or a nested pure scope) paints a visible path.
    painted: bool,
    /// It contains a paint hidden by optional content; a scope mixing hidden and visible paint
    /// cannot be selected or deleted as a whole.
    hidden_paint: bool,
    /// The app's own `Wrap` isolation stream: it keeps graphics state separate, not authored
    /// artwork together.
    wrap: bool,
    closed: bool,
}

impl Scope {
    fn pure(&self) -> bool {
        self.real && self.closed && self.painted && !self.other && !self.impure_child && !self.wrap
    }
}

struct Saved {
    matrix: Matrix,
    matrix_ok: bool,
    clip: [f64; 4],
    clip_before_crop: Option<[f64; 4]>,
    clip_layers_len: usize,
    clip_origin: Option<usize>,
    stroke_width: f64,
    dash: Arc<[f64]>,
    dash_phase: f64,
    /// The newest non-rectangular clip in effect, how many edges the ones in effect hold, and how
    /// many shapes existed: the ones made inside the scope go with it.
    shape_head: Option<usize>,
    clip_edges: usize,
    shapes: usize,
}

type P = (f64, f64);

/// One segment of the path being built, in page space.
#[derive(Clone, Copy)]
enum Seg {
    Move(P),
    Line(P),
    Curve(P, P, P),
    Close,
}

/// The path being built, in page space, for the outline of a clip. `bad` is set when a point
/// could not be placed.
#[derive(Default)]
struct PathSegs {
    segs: Vec<Seg>,
    current: Option<P>,
    start: Option<P>,
    bad: bool,
}

impl PathSegs {
    fn clear(&mut self) {
        self.segs.clear();
        self.current = None;
        self.start = None;
        self.bad = false;
    }

    /// Record a path operator. Malformed operands are flagged by the caller's own scan.
    fn record(&mut self, op: &Op, keyword: &[u8], matrix: &Matrix) {
        let place = |this: &mut Self, x: f64, y: f64| -> P {
            let (x, y) = matrix.apply(x, y);
            if !(x.is_finite() && y.is_finite() && x.abs() <= MAX_COORDINATE && y.abs() <= MAX_COORDINATE) {
                this.bad = true;
            }
            (x, y)
        };
        match keyword {
            b"m" => {
                if let Some([x, y]) = op.nums::<2>() {
                    let p = place(self, x, y);
                    self.segs.push(Seg::Move(p));
                    self.current = Some(p);
                    self.start = Some(p);
                }
            }
            b"l" => {
                if let Some([x, y]) = op.nums::<2>() {
                    let p = place(self, x, y);
                    self.segs.push(Seg::Line(p));
                    self.current = Some(p);
                }
            }
            b"c" => {
                if let Some([x1, y1, x2, y2, x3, y3]) = op.nums::<6>() {
                    let (p1, p2, p3) = (place(self, x1, y1), place(self, x2, y2), place(self, x3, y3));
                    self.segs.push(Seg::Curve(p1, p2, p3));
                    self.current = Some(p3);
                }
            }
            b"v" => {
                if let Some([x2, y2, x3, y3]) = op.nums::<4>() {
                    let (p2, p3) = (place(self, x2, y2), place(self, x3, y3));
                    self.segs.push(Seg::Curve(self.current.unwrap_or(p2), p2, p3));
                    self.current = Some(p3);
                }
            }
            b"y" => {
                if let Some([x1, y1, x3, y3]) = op.nums::<4>() {
                    let (p1, p3) = (place(self, x1, y1), place(self, x3, y3));
                    self.segs.push(Seg::Curve(p1, p3, p3));
                    self.current = Some(p3);
                }
            }
            b"h" => {
                self.segs.push(Seg::Close);
                self.current = self.start;
            }
            b"re" => {
                if let Some([x, y, w, h]) = op.nums::<4>() {
                    let a = place(self, x, y);
                    let b = place(self, x + w, y);
                    let c = place(self, x + w, y + h);
                    let d = place(self, x, y + h);
                    self.segs.extend([Seg::Move(a), Seg::Line(b), Seg::Line(c), Seg::Line(d), Seg::Close]);
                    self.current = Some(a);
                    self.start = Some(a);
                }
            }
            _ => {}
        }
    }
}

/// The most points every path of a page may flatten to. Past it the outline can't be read, so the
/// page's graphics are omitted rather than guessed at.
const MAX_PATH_POINTS: usize = 400_000;

/// The closed polygons of a path, curves flattened within [`CURVE_TOLERANCE`] of the curve in page
/// space. A fill and a clip close every subpath; after a close, the next segment starts a new one
/// where the last began. `None` once the outline holds more than [`MAX_PATH_POINTS`] pieces.
fn subpaths(segs: &[Seg], points: &mut usize) -> Option<Vec<Vec<P>>> {
    subpaths_with_tolerance(segs, points, CURVE_TOLERANCE)
}

fn polygons_bounds(polygons: &[Vec<P>]) -> Option<[f64; 4]> {
    let b = polygons.iter().flatten().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
        [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
    });
    (b[2] > b[0] && b[3] > b[1]).then_some(b)
}

fn subpaths_with_tolerance(segs: &[Seg], points: &mut usize, tolerance: f64) -> Option<Vec<Vec<P>>> {
    let mut out = Vec::new();
    let mut poly: Vec<P> = Vec::new();
    let mut start: Option<P> = None;
    let over = |points: &mut usize| {
        *points += 1;
        *points <= MAX_PATH_POINTS
    };
    fn flush(out: &mut Vec<Vec<P>>, poly: &mut Vec<P>) {
        if poly.len() >= 2 {
            out.push(std::mem::take(poly));
        } else {
            poly.clear();
        }
    }
    for seg in segs {
        match *seg {
            Seg::Move(p) => {
                flush(&mut out, &mut poly);
                if !over(points) {
                    return None;
                }
                poly.push(p);
                start = Some(p);
            }
            Seg::Line(p) => {
                if poly.is_empty() {
                    poly.push(start.unwrap_or(p));
                    start = start.or(Some(p));
                }
                if !over(points) {
                    return None;
                }
                poly.push(p);
            }
            Seg::Curve(p1, p2, p3) => {
                if poly.is_empty() {
                    poly.push(start.unwrap_or(p1));
                    start = start.or(Some(p1));
                }
                let from = poly.last().copied().unwrap_or(p1);
                flatten_curve(from, p1, p2, p3, &mut poly, 0, points, tolerance)?;
            }
            Seg::Close => flush(&mut out, &mut poly),
        }
    }
    flush(&mut out, &mut poly);
    Some(out)
}

/// Add the points of a cubic Bézier from `p0` through `p1` and `p2` to `p3`, subdividing until every
/// chord lies within [`CURVE_TOLERANCE`] of the curve in page space. `None` past
/// [`MAX_PATH_POINTS`] points.
fn flatten_curve(p0: P, p1: P, p2: P, p3: P, out: &mut Vec<P>, depth: u32, points: &mut usize, tolerance: f64) -> Option<()> {
    // The distance of each control point from the chord segment bounds the curve's own
    // distance, including overshoot past either end of the chord.
    let (dx, dy) = (p3.0 - p0.0, p3.1 - p0.1);
    let length_sq = dx * dx + dy * dy;
    let off = |p: P| {
        let (px, py) = (p.0 - p0.0, p.1 - p0.1);
        let t = if length_sq == 0.0 { 0.0 } else { ((px * dx + py * dy) / length_sq).clamp(0.0, 1.0) };
        (px - t * dx).hypot(py - t * dy)
    };
    let flat = off(p1).max(off(p2)) <= tolerance;
    if flat {
        if !(*points <= MAX_PATH_POINTS) {
            return None;
        }
        *points += 1;
        out.push(p3);
        return Some(());
    }
    if depth >= MAX_CURVE_DEPTH {
        return None;
    }
    // de Casteljau at the midpoint, each half flattened on its own.
    let mid = |a: P, b: P| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let (ab, bc, cd) = (mid(p0, p1), mid(p1, p2), mid(p2, p3));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let centre = mid(abc, bcd);
    flatten_curve(p0, ab, abc, centre, out, depth + 1, points, tolerance)?;
    flatten_curve(centre, bcd, cd, p3, out, depth + 1, points, tolerance)
}

/// The box of a polygon that is an axis-aligned rectangle (four vertices, every edge horizontal
/// or vertical), which a plain box clip describes exactly.
fn axis_rect(poly: &[P]) -> Option<[f64; 4]> {
    let mut points = poly;
    if points.len() > 1 && points.first() == points.last() {
        points = &points[..points.len() - 1];
    }
    if points.len() != 4 {
        return None;
    }
    // Four distinct corners in perimeter order, enclosing an area: a retraced or self-crossing
    // path passes the axis test but leaves nothing visible.
    let distinct = (0..4).all(|i| (i + 1..4).all(|j| points[i] != points[j]));
    let straight = (0..4).all(|i| {
        let (a, b) = (points[i], points[(i + 1) % 4]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        (dx == 0.0) != (dy == 0.0)
    });
    let (ox, oy) = points[0];
    let area = (0..4)
        .map(|i| {
            let (ax, ay) = (points[i].0 - ox, points[i].1 - oy);
            let (bx, by) = (points[(i + 1) % 4].0 - ox, points[(i + 1) % 4].1 - oy);
            ax * by - bx * ay
        })
        .sum::<f64>()
        / 2.0;
    (distinct && straight && area != 0.0).then(|| {
        let xs = points.iter().map(|p| p.0);
        let ys = points.iter().map(|p| p.1);
        [
            xs.clone().fold(f64::INFINITY, f64::min),
            ys.clone().fold(f64::INFINITY, f64::min),
            xs.fold(f64::NEG_INFINITY, f64::max),
            ys.fold(f64::NEG_INFINITY, f64::max),
        ]
    })
}

/// A clip that is not one axis-aligned rectangle: its closed outline in page space, which a path's
/// box is tested against. `parent` is the shape in effect before it.
struct ClipShape {
    edges: Vec<[f64; 4]>,
    even_odd: bool,
    bbox: [f64; 4],
    parent: Option<usize>,
}

impl ClipShape {
    /// Whether the filled region this clip leaves visible reaches `b`. A box near an edge is not
    /// enough: the edge must enclose a surviving visible region inside the box. When the scan
    /// cannot establish that within its budget, `None` reports that the visibility is unknown.
    fn meets(&self, b: [f64; 4], work: &mut usize) -> Option<bool> {
        if b[2] < self.bbox[0] || b[0] > self.bbox[2] || b[3] < self.bbox[1] || b[1] > self.bbox[3] {
            return Some(false);
        }
        *work += self.edges.len();
        for i in 1..=5 {
            let x = b[0] + (b[2] - b[0]) * i as f64 / 6.0;
            for j in 1..=5 {
                let y = b[1] + (b[3] - b[1]) * j as f64 / 6.0;
                if self.contains((x, y), work) {
                    return Some(true);
                }
                if *work > MAX_CLIP_WORK {
                    return None;
                }
            }
        }
        if self.edges.iter().any(|e| segment_meets_box(*e, b)) {
            return None;
        }
        Some(self.contains(((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0), work))
    }

    /// Whether the region this clip leaves visible holds `p`, under its fill rule.
    fn contains(&self, (cx, cy): P, work: &mut usize) -> bool {
        *work += self.edges.len();
        let mut winding = 0i32;
        let mut crossings = 0u32;
        for e in &self.edges {
            let [x0, y0, x1, y1] = *e;
            let left_of_edge = || (x1 - x0) * (cy - y0) - (cx - x0) * (y1 - y0);
            if y0 <= cy && y1 > cy {
                if left_of_edge() > 0.0 {
                    winding += 1;
                    crossings += 1;
                }
            } else if y1 <= cy && y0 > cy && left_of_edge() < 0.0 {
                winding -= 1;
                crossings += 1;
            }
        }
        if self.even_odd { crossings % 2 == 1 } else { winding != 0 }
    }
}

/// One filled region for the scanline area check: its closed polygon edges and fill rule.
struct RegionShape<'a> {
    edges: &'a [[f64; 4]],
    even_odd: bool,
}

/// The y coordinate where segments `a` and `b` cross, when they cross at an interior point.
fn segment_intersection_y(a: [f64; 4], b: [f64; 4]) -> Option<f64> {
    let (x1, y1, x2, y2) = (a[0], a[1], a[2], a[3]);
    let (x3, y3, x4, y4) = (b[0], b[1], b[2], b[3]);
    let (dx1, dy1, dx2, dy2) = (x2 - x1, y2 - y1, x4 - x3, y4 - y3);
    let denom = dx1 * dy2 - dy1 * dx2;
    if denom == 0.0 || !denom.is_finite() {
        return None;
    }
    let (qx, qy) = (x3 - x1, y3 - y1);
    let t = (qx * dy2 - qy * dx2) / denom;
    let u = (qx * dy1 - qy * dx1) / denom;
    (t > 0.0 && t < 1.0 && u > 0.0 && u < 1.0).then_some(y1 + t * dy1)
}

/// The x intervals where a shape is inside at scanline `y`, clipped to `rect`'s x range.
fn scanline_inside(edges: &[[f64; 4]], even_odd: bool, y: f64, rect: [f64; 4], work: &mut usize) -> Option<Vec<(f64, f64)>> {
    let mut events: Vec<(f64, i32)> = Vec::new();
    for e in edges {
        *work += 1;
        if *work > MAX_CLIP_WORK {
            return None;
        }
        let [x0, y0, x1, y1] = *e;
        if (y0 <= y && y < y1) || (y1 <= y && y < y0) {
            let x = x0 + (x1 - x0) * (y - y0) / (y1 - y0);
            events.push((x, if y1 > y0 { 1 } else { -1 }));
        }
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    if even_odd {
        let mut i = 0;
        while i + 1 < events.len() {
            let a = events[i].0.max(rect[0]);
            let b = events[i + 1].0.min(rect[2]);
            if b > a {
                out.push((a, b));
            }
            i += 2;
        }
    } else {
        let mut winding = 0i32;
        let mut start = 0.0;
        for (x, delta) in events {
            let was = winding != 0;
            winding += delta;
            let now = winding != 0;
            if !was && now {
                start = x;
            } else if was && !now {
                let a = start.max(rect[0]);
                let b = x.min(rect[2]);
                if b > a {
                    out.push((a, b));
                }
            }
        }
    }
    Some(out)
}

fn intersect_intervals(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let lo = a[i].0.max(b[j].0);
        let hi = a[i].1.min(b[j].1);
        if hi > lo {
            out.push((lo, hi));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Whether the common area of every shape in `shapes` inside `rect` is positive. Scanlines at
/// every critical y (vertices, edge/rect crossings, and edge crossings) find regions a grid misses;
/// `None` when the work budget cannot settle it.
fn region_has_area(shapes: &[RegionShape<'_>], rect: [f64; 4], work: &mut usize) -> Option<bool> {
    if shapes.is_empty() {
        return Some(false);
    }
    let mut ys = vec![rect[1], rect[3]];
    let mut all_edges: Vec<[f64; 4]> = Vec::new();
    for shape in shapes {
        *work += 1;
        if *work > MAX_CLIP_WORK {
            return None;
        }
        all_edges.extend_from_slice(shape.edges);
        for e in shape.edges {
            let [x0, y0, x1, y1] = *e;
            for y in [y0, y1] {
                if y > rect[1] && y < rect[3] {
                    ys.push(y);
                }
            }
            let dx = x1 - x0;
            if dx != 0.0 {
                for xb in [rect[0], rect[2]] {
                    let t = (xb - x0) / dx;
                    if t > 0.0 && t < 1.0 {
                        let y = y0 + (y1 - y0) * t;
                        if y > rect[1] && y < rect[3] {
                            ys.push(y);
                        }
                    }
                }
            }
        }
    }
    for i in 0..all_edges.len() {
        let a = all_edges[i];
        let (ax0, ax1) = (a[0].min(a[2]), a[0].max(a[2]));
        let (ay0, ay1) = (a[1].min(a[3]), a[1].max(a[3]));
        for b in &all_edges[i + 1..] {
            *work += 1;
            if *work > MAX_CLIP_WORK {
                return None;
            }
            if b[0].max(b[2]) < ax0 || b[0].min(b[2]) > ax1 || b[1].max(b[3]) < ay0 || b[1].min(b[3]) > ay1 {
                continue;
            }
            if let Some(y) = segment_intersection_y(a, *b)
                && y > rect[1]
                && y < rect[3]
            {
                ys.push(y);
            }
        }
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup();
    for band in ys.windows(2) {
        let (lo, hi) = (band[0], band[1]);
        if hi <= lo {
            continue;
        }
        let y = (lo + hi) / 2.0;
        let mut common = vec![(rect[0], rect[2])];
        for shape in shapes {
            let intervals = scanline_inside(shape.edges, shape.even_odd, y, rect, work)?;
            common = intersect_intervals(&common, &intervals);
            if common.is_empty() {
                break;
            }
        }
        if common.iter().any(|(a, b)| b > a) {
            return Some(true);
        }
    }
    Some(false)
}

/// Refine curved fill bounds until the flattened approximation is tight enough for a resize.
fn visible_fill_bounds_for(
    segments: &PathSegs,
    even_odd: bool,
    shapes: &[ClipShape],
    head: Option<usize>,
    rect: [f64; 4],
    points: &mut usize,
    work: &mut usize,
) -> Result<(Option<[f64; 4]>, Vec<Vec<P>>), EditError> {
    let has_curves = segments.segs.iter().any(|seg| matches!(seg, Seg::Curve(..)));
    let mut tolerance = CURVE_TOLERANCE;
    let mut polys = subpaths_with_tolerance(&segments.segs, points, tolerance)
        .ok_or_else(|| EditError::Invalid("a path on this page is too detailed to tell what it paints, so its graphics can't be listed".into()))?;
    loop {
        let Some(bounds) = visible_fill_bounds(&polys, even_odd, shapes, head, rect, !has_curves, work) else {
            return Err(EditError::Invalid("a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into()));
        };
        if !has_curves || tolerance <= 1e-5 {
            return Ok((bounds, polys));
        }
        tolerance /= 16.0;
        polys = subpaths_with_tolerance(&segments.segs, points, tolerance).ok_or_else(|| {
            EditError::Invalid("a path on this page is too detailed to tell what it paints, so its graphics can't be listed".into())
        })?;
    }
}

/// The bounds of the filled region that the fill polygons and all active clips leave visible
/// inside `rect`; `Some(None)` when nothing is visible, and `None` when the work budget cannot
/// establish the bounds.
fn visible_fill_bounds(
    polygons: &[Vec<P>],
    even_odd: bool,
    shapes: &[ClipShape],
    head: Option<usize>,
    rect: [f64; 4],
    rect_fast: bool,
    work: &mut usize,
) -> Option<Option<[f64; 4]>> {
    let edges: Vec<[f64; 4]> =
        polygons.iter().flat_map(|poly| (0..poly.len()).map(|i| (poly[i], poly[(i + 1) % poly.len()]))).map(|(a, b)| [a.0, a.1, b.0, b.1]).collect();
    if edges.is_empty() {
        return Some(None);
    }
    let fill = ClipShape { edges, even_odd, bbox: rect, parent: None };
    let mut active = Vec::new();
    let mut at = head;
    while let Some(i) = at {
        active.push(i);
        at = shapes[i].parent;
    }
    // A single filled rectangle under a rectangular clip keeps its box fast path.
    if active.is_empty()
        && rect_fast
        && polygons.len() == 1
        && let Some(fill_rect) = axis_rect(&polygons[0])
    {
        return Some(intersection(fill_rect, rect));
    }
    let mut regions: Vec<RegionShape<'_>> = active.iter().map(|i| RegionShape { edges: &shapes[*i].edges, even_odd: shapes[*i].even_odd }).collect();
    regions.push(RegionShape { edges: &fill.edges, even_odd });
    let mut ys = vec![rect[1], rect[3]];
    let mut all_edges: Vec<[f64; 4]> = Vec::new();
    for shape in &regions {
        *work += 1;
        if *work > MAX_CLIP_WORK {
            return None;
        }
        all_edges.extend_from_slice(shape.edges);
        for e in shape.edges {
            let [x0, y0, x1, y1] = *e;
            for y in [y0, y1] {
                if y > rect[1] && y < rect[3] {
                    ys.push(y);
                }
            }
            let dx = x1 - x0;
            if dx != 0.0 {
                for xb in [rect[0], rect[2]] {
                    let t = (xb - x0) / dx;
                    if t > 0.0 && t < 1.0 {
                        let y = y0 + (y1 - y0) * t;
                        if y > rect[1] && y < rect[3] {
                            ys.push(y);
                        }
                    }
                }
            }
        }
    }
    for i in 0..all_edges.len() {
        let a = all_edges[i];
        let (ax0, ax1) = (a[0].min(a[2]), a[0].max(a[2]));
        let (ay0, ay1) = (a[1].min(a[3]), a[1].max(a[3]));
        for b in &all_edges[i + 1..] {
            *work += 1;
            if *work > MAX_CLIP_WORK {
                return None;
            }
            if b[0].max(b[2]) < ax0 || b[0].min(b[2]) > ax1 || b[1].max(b[3]) < ay0 || b[1].min(b[3]) > ay1 {
                continue;
            }
            if let Some(y) = segment_intersection_y(a, *b)
                && y > rect[1]
                && y < rect[3]
            {
                ys.push(y);
            }
        }
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup();
    let intervals_at = |y: f64, work: &mut usize| -> Option<Vec<(f64, f64)>> {
        let mut common = vec![(rect[0], rect[2])];
        for shape in &regions {
            let intervals = scanline_inside(shape.edges, shape.even_odd, y, rect, work)?;
            common = intersect_intervals(&common, &intervals);
            if common.is_empty() {
                break;
            }
        }
        Some(common)
    };
    let mut bounds: Option<[f64; 4]> = None;
    for band in ys.windows(2) {
        let (lo, hi) = (band[0], band[1]);
        if hi <= lo {
            continue;
        }
        let y1 = lo + (hi - lo) * 0.25;
        let y2 = lo + (hi - lo) * 0.75;
        let first = intervals_at(y1, work)?;
        let second = intervals_at(y2, work)?;
        if first.is_empty() && second.is_empty() {
            continue;
        }
        if first.len() != second.len() {
            return None;
        }
        for ((a0, a1), (b0, b1)) in first.into_iter().zip(second) {
            let (d0, d1) = ((b0 - a0) / (y2 - y1), (b1 - a1) / (y2 - y1));
            let (l0, l1) = (a0 - d0 * (y1 - lo), b0 + d0 * (hi - y2));
            let (r0, r1) = (a1 - d1 * (y1 - lo), b1 + d1 * (hi - y2));
            let xmin = l0.min(l1);
            let xmax = r0.max(r1);
            if xmax <= xmin {
                continue;
            }
            bounds = Some(match bounds {
                Some(b) => [b[0].min(xmin), b[1].min(lo), b[2].max(xmax), b[3].max(hi)],
                None => [xmin, lo, xmax, hi],
            });
        }
    }
    Some(bounds)
}

/// Liang-Barsky: whether the segment `e` touches the box `b`.
fn segment_meets_box(e: [f64; 4], b: [f64; 4]) -> bool {
    let (dx, dy) = (e[2] - e[0], e[3] - e[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, e[0] - b[0]), (dx, b[2] - e[0]), (-dy, e[1] - b[1]), (dy, b[3] - e[1])] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return false;
                }
                t0 = t0.max(r);
            } else {
                if r < t0 {
                    return false;
                }
                t1 = t1.min(r);
            }
        }
    }
    true
}

/// How many points across each axis the common region of nested non-rectangular clips is sampled at.
const CLIP_SAMPLES: usize = 12;

/// Whether the region every non-rectangular clip in effect leaves visible reaches `rect`. One clip
/// is tested directly; nested ones are tested on a grid of the common region, since a box can meet
/// each outline on its own while no point survives both.
fn shapes_meet(shapes: &[ClipShape], head: Option<usize>, rect: [f64; 4], work: &mut usize) -> Option<bool> {
    let grown = [rect[0] - CLIP_SLACK, rect[1] - CLIP_SLACK, rect[2] + CLIP_SLACK, rect[3] + CLIP_SLACK];
    let mut active = Vec::new();
    let mut at = head;
    while let Some(i) = at {
        *work += 1;
        active.push(i);
        at = shapes[i].parent;
    }
    if active.len() == 1 {
        return shapes[active[0]].meets(grown, work);
    }
    for i in 0..=CLIP_SAMPLES {
        let x = grown[0] + (grown[2] - grown[0]) * i as f64 / CLIP_SAMPLES as f64;
        for j in 0..=CLIP_SAMPLES {
            let y = grown[1] + (grown[3] - grown[1]) * j as f64 / CLIP_SAMPLES as f64;
            if active.iter().all(|a| shapes[*a].contains((x, y), work)) {
                return Some(true);
            }
            if *work > MAX_CLIP_WORK {
                return None;
            }
        }
    }
    let active: Vec<RegionShape<'_>> = active.iter().map(|i| RegionShape { edges: &shapes[*i].edges, even_odd: shapes[*i].even_odd }).collect();
    region_has_area(&active, grown, work)
}

/// Whether `op` only affects the graphics state or paints paths, so a scope holding just these
/// can be removed (or kept) as one piece of artwork.
fn graphics_operator(op: &[u8]) -> bool {
    matches!(
        op,
        b"q" | b"Q"
            | b"cm"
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
            | b"W"
            | b"W*"
            | b"m"
            | b"l"
            | b"c"
            | b"v"
            | b"y"
            | b"h"
            | b"re"
            | b"S"
            | b"s"
            | b"f"
            | b"F"
            | b"f*"
            | b"B"
            | b"B*"
            | b"b"
            | b"b*"
            | b"n"
            | b"MP"
            | b"DP"
            | b"BMC"
            | b"BDC"
            | b"EMC"
            | b"BX"
            | b"EX"
    )
}

fn path_operator(op: &[u8]) -> bool {
    matches!(op, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re")
}

fn paint_operator(op: &[u8]) -> bool {
    matches!(op, b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*")
}

/// Concatenates a `cm` operator's matrix onto the current one, flagging a malformed or absurd
/// matrix so the paths it would place are not painted.
fn apply_matrix(matrix: &mut Matrix, matrix_ok: &mut bool, op: &Op) {
    match op.nums::<6>() {
        Some(m) if m.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) => *matrix = Matrix(m).then(matrix),
        _ => *matrix_ok = false,
    }
}

/// Adds a path operator's points to the path being built, in user space. Returns whether the
/// operator's numbers were malformed, so the path is not painted.
fn add_path_points(op: &Op, keyword: &[u8], add: &mut impl FnMut(f64, f64)) -> bool {
    match keyword {
        b"m" | b"l" => match op.nums::<2>() {
            Some([x, y]) => {
                add(x, y);
                false
            }
            None => true,
        },
        b"c" => match op.nums::<6>() {
            Some([x1, y1, x2, y2, x3, y3]) => {
                for (x, y) in [(x1, y1), (x2, y2), (x3, y3)] {
                    add(x, y);
                }
                false
            }
            None => true,
        },
        b"v" | b"y" => match op.nums::<4>() {
            Some([x1, y1, x2, y2]) => {
                for (x, y) in [(x1, y1), (x2, y2)] {
                    add(x, y);
                }
                false
            }
            None => true,
        },
        b"re" => match op.nums::<4>() {
            Some([x, y, w, h]) => {
                for (x, y) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                    add(x, y);
                }
                false
            }
            None => true,
        },
        _ => false,
    }
}

fn marked_content_operator(op: &[u8]) -> bool {
    matches!(op, b"MP" | b"DP" | b"BMC" | b"BDC" | b"EMC")
}

/// Refuse content that was not completely decoded: unread or damaged content can change the
/// transform and clip every later stream is drawn in.
fn complete(streams: &[crate::text::ContentStream]) -> Result<(), EditError> {
    if streams.iter().any(|s| s.read != crate::text::Read::Whole) {
        return Err(EditError::Invalid("the page content could not be completely decoded, so its graphics can't be listed".into()));
    }
    Ok(())
}

/// The page's `/ExtGState` resources, which `gs` names.
fn extgstates(doc: &Document, page: &pdfcraft_cos::Dict) -> Option<pdfcraft_cos::Dict> {
    let resources = doc.resolve(page.get(b"Resources")?);
    doc.resolve(resources.as_dict()?.get(b"ExtGState")?).as_dict().cloned()
}

/// Optional-content groups hidden by the document's default configuration (`/OCProperties /D`).
#[derive(Clone, Debug, Default)]
struct OcConfig {
    off: BTreeSet<ObjRef>,
    on: BTreeSet<ObjRef>,
    base_off: bool,
    unsupported: bool,
}

fn oc_unknown() -> EditError {
    EditError::Invalid("optional content on this page can't be resolved, so its graphics can't be listed".into())
}

fn oc_config(doc: &Document, layers: &[(ObjRef, bool)]) -> OcConfig {
    let mut cfg = OcConfig::default();
    let default_config = doc
        .root()
        .and_then(|r| doc.get(r).as_dict())
        .and_then(|catalog| catalog.get(b"OCProperties"))
        .and_then(|raw| {
            let props = doc.resolve(raw).as_dict().cloned();
            if props.is_none() {
                cfg.unsupported = true;
            }
            props
        })
        .map(|props| {
            if let Some(raw_d) = props.get(b"D") {
                let parsed = doc.resolve(raw_d).as_dict().cloned();
                if parsed.is_none() {
                    cfg.unsupported = true;
                }
                parsed
            } else {
                None
            }
        })
        .flatten();
    if let Some(d) = default_config {
        if d.get(b"AS").map(|a| doc.resolve(a)).and_then(|a| a.as_array()).is_some_and(|a| !a.is_empty()) {
            cfg.unsupported = true;
        }
        match d.get(b"BaseState").map(|b| doc.resolve(b)).and_then(|b| b.as_name()) {
            Some(b"OFF") => cfg.base_off = true,
            Some(b"ON") | None => {}
            Some(_) => cfg.unsupported = true,
        }
        for (key, off) in [(b"OFF".as_slice(), true), (b"ON".as_slice(), false)] {
            if let Some(raw_list) = d.get(key) {
                let Some(list) = doc.resolve(raw_list).as_array() else {
                    cfg.unsupported = true;
                    continue;
                };
                for item in list {
                    if let Object::Ref(r) = item {
                        if off {
                            cfg.off.insert(*r);
                        } else {
                            cfg.on.insert(*r);
                        }
                    } else {
                        cfg.unsupported = true;
                    }
                }
            }
        }
    }
    for &(layer, visible) in layers {
        if visible {
            cfg.off.remove(&layer);
            cfg.on.insert(layer);
        } else {
            cfg.on.remove(&layer);
            cfg.off.insert(layer);
        }
    }
    cfg
}

fn oc_listed_state(cfg: &OcConfig, r: &ObjRef) -> bool {
    if cfg.off.contains(r) {
        false
    } else if cfg.on.contains(r) {
        true
    } else {
        !cfg.base_off
    }
}

fn oc_visible_of(doc: &Document, cfg: &OcConfig, obj: &Object, layers: &[(ObjRef, bool)]) -> Result<bool, EditError> {
    if cfg.unsupported {
        return Err(oc_unknown());
    }
    match obj {
        Object::Ref(r) => {
            if let Some(d) = doc.resolve(obj).as_dict() {
                let is_membership =
                    d.get(b"OCGs").is_some() || d.get(b"Type").map(|t| doc.resolve(t)).and_then(|t| t.as_name()) == Some(b"OCMD".as_slice());
                if is_membership {
                    return Err(oc_unknown());
                }
            }
            Ok(oc_listed_state(cfg, r))
        }
        Object::Dict(d) => {
            if let Some(inner) = d.get(b"OC") {
                return oc_visible_of(doc, cfg, inner, layers);
            }
            let kind = d.get(b"Type").map(|t| doc.resolve(t)).and_then(|t| t.as_name());
            if kind == Some(b"OCG".as_slice()) {
                return Ok(true);
            }
            if d.get(b"OCGs").is_some() || kind == Some(b"OCMD".as_slice()) {
                return Err(oc_unknown());
            }
            // An ordinary property list (for example `/Lang`) is not optional-content membership.
            Ok(true)
        }
        _ => Err(oc_unknown()),
    }
}

fn oc_visible_operand(
    doc: &Document,
    page: &pdfcraft_cos::Dict,
    cfg: &OcConfig,
    operand: &Object,
    layers: &[(ObjRef, bool)],
) -> Result<bool, EditError> {
    if cfg.unsupported {
        return Err(oc_unknown());
    }
    match operand {
        Object::Name(name) => {
            let properties = page
                .get(b"Resources")
                .map(|r| doc.resolve(r))
                .and_then(|r| r.as_dict())
                .and_then(|d| d.get(b"Properties"))
                .map(|p| doc.resolve(p))
                .and_then(|p| p.as_dict())
                .ok_or_else(oc_unknown)?;
            let value = properties.get(name).ok_or_else(oc_unknown)?;
            oc_visible_of(doc, cfg, value, layers)
        }
        Object::Ref(_) | Object::Dict(_) => oc_visible_of(doc, cfg, operand, layers),
        _ => Err(oc_unknown()),
    }
}

/// The line width `w` sets, or the one a `gs` operator's ExtGState gives (its `/LW`, ISO 32000-1
/// Table 58), when it is usable.
fn line_width_operator(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, op: &Op) -> Option<f64> {
    let width = if op.is("w") {
        op.nums::<1>().map(|n| n[0])
    } else {
        let Some(Object::Name(name)) = op.operands.first() else { return None };
        crate::hairlines::line_width_of(doc, gstates, name.as_slice())
    };
    width.filter(|w| w.is_finite() && *w >= 0.0 && w.abs() <= MAX_COORDINATE)
}

/// How far a stroke paints beyond its path on each page axis. A stroke paints a pen of radius
/// `w / 2` in user space; its page-space reach on each axis is that circle's extent under the
/// transform, so a stretch along one axis does not widen the other. A zero width is a hairline of
/// [`HAIRLINE_REACH`].
/// A `d` operator's dash array and phase, when both are valid non-negative numbers.
fn dash_operator(op: &Op) -> Option<(Vec<f64>, f64)> {
    let Object::Array(array) = op.operands.first()? else { return None };
    let mut dash = Vec::with_capacity(array.len());
    for value in array.iter() {
        let v = value.as_f64()?;
        if !v.is_finite() || v < 0.0 || v > MAX_COORDINATE {
            return None;
        }
        dash.push(v);
    }
    let phase = op.operands.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
    if dash.iter().all(|v| *v == 0.0) {
        dash.clear();
    }
    (phase.is_finite() && phase >= 0.0 && phase <= MAX_COORDINATE).then_some((dash, phase))
}

/// A `gs` operator's `/D` dash array and phase, when the named ExtGState sets a valid dash pattern.
fn dash_state_operator(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, op: &Op) -> Option<(Vec<f64>, f64)> {
    if !op.is("gs") {
        return None;
    }
    let Object::Name(name) = op.operands.first()? else { return None };
    let raw = gstates?.get(name.as_slice())?;
    let dict = doc.resolve(raw);
    let dash_entry = doc.resolve(dict.as_dict()?.get(b"D")?).as_ref().clone();
    let Object::Array(items) = dash_entry else { return None };
    let mut dash = Vec::new();
    let mut phase = 0.0;
    if let Some(first) = items.first() {
        let resolved = doc.resolve(first);
        if let Object::Array(array) = resolved.as_ref() {
            for value in array.iter() {
                let v = doc.resolve(value).as_f64()?;
                if !v.is_finite() || v < 0.0 || v > MAX_COORDINATE {
                    return None;
                }
                dash.push(v);
            }
            if let Some(v) = items.get(1) {
                phase = doc.resolve(v).as_f64().unwrap_or(0.0);
            }
        } else {
            for value in items.iter() {
                let v = doc.resolve(value).as_f64()?;
                if !v.is_finite() || v < 0.0 || v > MAX_COORDINATE {
                    return None;
                }
                dash.push(v);
            }
        }
    }
    if dash.iter().all(|v| *v == 0.0) {
        dash.clear();
    }
    (phase.is_finite() && phase >= 0.0 && phase <= MAX_COORDINATE).then_some((dash, phase))
}

/// Whether a path's stroke ink meets the visible clip region inside `rect`. `dash` is `None`
/// for a solid stroke; otherwise its dash array and phase. Curves are tested by their end chord,
/// and a non-rectangular clip is sampled; when visibility cannot be confirmed it answers `None`
/// so the inventory reports omission rather than guessing. `closed` adds the implicit closing
/// edge of `s`, `b` and `b*`.
#[allow(clippy::too_many_arguments)]
fn stroke_meets(
    segs: &[Seg],
    dash: Option<(&[f64], f64)>,
    closed: bool,
    reach: [f64; 2],
    matrix: &Matrix,
    rect: [f64; 4],
    shapes: &[ClipShape],
    head: Option<usize>,
    work: &mut usize,
) -> Option<bool> {
    let inverse = matrix.invert()?;
    let mut active = Vec::new();
    let mut at = head;
    while let Some(i) = at {
        active.push(i);
        at = shapes[i].parent;
    }
    let grown_rect = [rect[0] - reach[0], rect[1] - reach[1], rect[2] + reach[0], rect[3] + reach[1]];
    let meets_ink = |a: P, b: P, work: &mut usize| -> Option<bool> {
        *work = work.saturating_add(1);
        if *work > MAX_CLIP_WORK {
            return None;
        }
        if active.is_empty() {
            return Some(segment_meets_box([a.0, a.1, b.0, b.1], grown_rect));
        }
        let seg_rect = [a.0.min(b.0) - reach[0], a.1.min(b.1) - reach[1], a.0.max(b.0) + reach[0], a.1.max(b.1) + reach[1]];
        if active.iter().any(|i| {
            let b = shapes[*i].bbox;
            seg_rect[2] < b[0] || seg_rect[0] > b[2] || seg_rect[3] < b[1] || seg_rect[1] > b[3]
        }) {
            return Some(false);
        }
        // Sample along the segment and on the stroke's reach in both axes, so a clip touched
        // only by the stroke's ink is still found without treating the whole bounding box as ink.
        for k in 0..=8 {
            let t = k as f64 / 8.0;
            let x = a.0 + (b.0 - a.0) * t;
            let y = a.1 + (b.1 - a.1) * t;
            for (dx, dy) in [(0.0, 0.0), (reach[0], 0.0), (-reach[0], 0.0), (0.0, reach[1]), (0.0, -reach[1])] {
                let p = (x + dx, y + dy);
                if p.0 >= grown_rect[0]
                    && p.0 <= grown_rect[2]
                    && p.1 >= grown_rect[1]
                    && p.1 <= grown_rect[3]
                    && active.iter().all(|i| shapes[*i].contains(p, work))
                {
                    return Some(true);
                }
                if *work > MAX_CLIP_WORK {
                    return None;
                }
            }
        }
        // The samples did not find ink, but they cannot rule out a narrow clip or a curve
        // between them: report uncertainty instead of claiming the stroke is hidden.
        None
    };
    let closing = |current: Option<P>, start: Option<P>, work: &mut usize| -> Option<bool> {
        if !closed {
            return Some(false);
        }
        match (current, start) {
            (Some(from), Some(to)) if from != to => meets_ink(from, to, work),
            _ => Some(false),
        }
    };
    let Some((raw_dash, phase)) = dash else {
        let mut unknown = false;
        let mut curve_points = 0usize;
        let (mut current, mut start) = (None, None);
        for seg in segs {
            if *work > MAX_CLIP_WORK {
                return None;
            }
            match *seg {
                Seg::Move(p) => {
                    current = Some(p);
                    start = Some(p);
                }
                Seg::Line(p) => {
                    if let Some(from) = current {
                        match meets_ink(from, p, work) {
                            Some(true) => return Some(true),
                            None if *work > MAX_CLIP_WORK => return None,
                            None => unknown = true,
                            Some(false) => {}
                        }
                    }
                    current = Some(p);
                }
                Seg::Curve(p1, p2, p3) => {
                    if let Some(from) = current {
                        let mut poly = vec![from];
                        let before = curve_points;
                        let flat = flatten_curve(from, p1, p2, p3, &mut poly, 0, &mut curve_points, CURVE_TOLERANCE);
                        *work = work.saturating_add(curve_points.saturating_sub(before));
                        if *work > MAX_CLIP_WORK || flat.is_none() {
                            return None;
                        }
                        for edge in poly.windows(2) {
                            match meets_ink(edge[0], edge[1], work) {
                                Some(true) => return Some(true),
                                None if *work > MAX_CLIP_WORK => return None,
                                None => unknown = true,
                                Some(false) => {}
                            }
                        }
                    }
                    current = Some(p3);
                }
                Seg::Close => {
                    if let (Some(from), Some(to)) = (current, start) {
                        match meets_ink(from, to, work) {
                            Some(true) => return Some(true),
                            None if *work > MAX_CLIP_WORK => return None,
                            None => unknown = true,
                            Some(false) => {}
                        }
                    }
                    current = start;
                }
            }
        }
        match closing(current, start, work) {
            Some(true) => return Some(true),
            None if *work > MAX_CLIP_WORK => return None,
            None => unknown = true,
            Some(false) => {}
        }
        return if unknown { None } else { Some(false) };
    };
    // An odd dash array repeats to its effective even-length cycle, as the PDF dash operator
    // does before the phase is applied.
    let doubled: Option<Vec<f64>> = (raw_dash.len() % 2 == 1).then(|| raw_dash.iter().chain(raw_dash).copied().collect());
    let dash: &[f64] = doubled.as_deref().unwrap_or(raw_dash);
    let total: f64 = dash.iter().sum();
    if total <= 0.0 {
        return Some(true);
    }
    let n = dash.len();
    let mut unknown = false;
    let mut idx = 0usize;
    let mut rem_start = phase.rem_euclid(total);
    while rem_start > 0.0 {
        *work = work.saturating_add(1);
        if *work > MAX_CLIP_WORK {
            return None;
        }
        if dash[idx] <= 0.0 {
            idx = (idx + 1) % n;
        } else if rem_start >= dash[idx] {
            rem_start -= dash[idx];
            idx = (idx + 1) % n;
        } else {
            break;
        }
    }
    let initial_idx = idx;
    let initial_remaining = if dash[idx] <= 0.0 { 0.0 } else { dash[idx] - rem_start };
    let initial_on = idx % 2 == 0;
    let mut remaining = initial_remaining;
    let mut on = initial_on;
    let mut current: Option<P> = None;
    let mut start: Option<P> = None;
    let edge = |from: P, to: P, idx: &mut usize, remaining: &mut f64, on: &mut bool, work: &mut usize| -> Option<bool> {
        let (la, lb) = (inverse.apply(from.0, from.1), inverse.apply(to.0, to.1));
        let length = (lb.0 - la.0).hypot(lb.1 - la.1);
        if !length.is_finite() || length <= 0.0 {
            return Some(false);
        }
        let dir = ((lb.0 - la.0) / length, (lb.1 - la.1) / length);
        let mut used = 0.0;
        let mut uncertain = false;
        while used < length - 1e-12 {
            *work = work.saturating_add(1);
            if *work > MAX_CLIP_WORK {
                return None;
            }
            let step = remaining.min(length - used).max(0.0);
            if step <= 1e-12 && *remaining > 1e-12 {
                return None;
            }
            if *on && step > 1e-12 {
                let t0 = used;
                let t1 = used + step;
                let a = (la.0 + dir.0 * t0, la.1 + dir.1 * t0);
                let b = (la.0 + dir.0 * t1, la.1 + dir.1 * t1);
                let (pa, pb) = (matrix.apply(a.0, a.1), matrix.apply(b.0, b.1));
                match meets_ink(pa, pb, work) {
                    Some(true) => return Some(true),
                    None if *work > MAX_CLIP_WORK => return None,
                    None => uncertain = true,
                    Some(false) => {}
                }
            }
            used += step;
            *remaining -= step;
            if *remaining <= 1e-12 {
                let mut moved = 0;
                loop {
                    *work = work.saturating_add(1);
                    if *work > MAX_CLIP_WORK {
                        return None;
                    }
                    *idx = (*idx + 1) % n;
                    *on = *idx % 2 == 0;
                    *remaining = dash[*idx].max(0.0);
                    moved += 1;
                    if *remaining > 1e-12 || moved > n {
                        break;
                    }
                }
            }
        }
        if uncertain { None } else { Some(false) }
    };
    let mut curve_points = 0usize;
    for seg in segs {
        if *work > MAX_CLIP_WORK {
            return None;
        }
        match *seg {
            Seg::Move(p) => {
                current = Some(p);
                start = Some(p);
                idx = initial_idx;
                remaining = initial_remaining;
                on = initial_on;
            }
            Seg::Line(p) => {
                if let Some(from) = current {
                    match edge(from, p, &mut idx, &mut remaining, &mut on, work) {
                        Some(true) => return Some(true),
                        None if *work > MAX_CLIP_WORK => return None,
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                current = Some(p);
            }
            Seg::Curve(p1, p2, p3) => {
                if let Some(from) = current {
                    let mut poly = vec![from];
                    let before = curve_points;
                    let flat = flatten_curve(from, p1, p2, p3, &mut poly, 0, &mut curve_points, CURVE_TOLERANCE);
                    *work = work.saturating_add(curve_points.saturating_sub(before));
                    if *work > MAX_CLIP_WORK || flat.is_none() {
                        return None;
                    }
                    for pair in poly.windows(2) {
                        match edge(pair[0], pair[1], &mut idx, &mut remaining, &mut on, work) {
                            Some(true) => return Some(true),
                            None if *work > MAX_CLIP_WORK => return None,
                            None => unknown = true,
                            Some(false) => {}
                        }
                    }
                }
                current = Some(p3);
            }
            Seg::Close => {
                if let (Some(from), Some(to)) = (current, start) {
                    match edge(from, to, &mut idx, &mut remaining, &mut on, work) {
                        Some(true) => return Some(true),
                        None if *work > MAX_CLIP_WORK => return None,
                        None => unknown = true,
                        Some(false) => {}
                    }
                }
                current = start;
            }
        }
    }
    if closed
        && let (Some(from), Some(to)) = (current, start)
        && from != to
    {
        match edge(from, to, &mut idx, &mut remaining, &mut on, work) {
            Some(true) => return Some(true),
            None if *work > MAX_CLIP_WORK => return None,
            None => unknown = true,
            Some(false) => {}
        }
    }
    if unknown { None } else { Some(false) }
}

#[allow(clippy::too_many_arguments)]
fn dashed_stroke_meets(
    segs: &[Seg],
    dash: &[f64],
    phase: f64,
    closed: bool,
    reach: [f64; 2],
    matrix: &Matrix,
    rect: [f64; 4],
    shapes: &[ClipShape],
    head: Option<usize>,
    work: &mut usize,
) -> Option<bool> {
    stroke_meets(segs, Some((dash, phase)), closed, reach, matrix, rect, shapes, head, work)
}

/// The painted extent of an unclipped dashed stroke, or `None` when the work budget cannot settle
/// it. `Some(None)` means no dash paints an interval.
#[allow(clippy::too_many_arguments)]
fn dashed_stroke_bounds(
    segs: &[Seg],
    raw_dash: &[f64],
    phase: f64,
    closed: bool,
    reach: [f64; 2],
    matrix: &Matrix,
    work: &mut usize,
) -> Option<Option<[f64; 4]>> {
    let inverse = matrix.invert()?;
    let doubled: Option<Vec<f64>> = (raw_dash.len() % 2 == 1).then(|| raw_dash.iter().chain(raw_dash).copied().collect());
    let dash: &[f64] = doubled.as_deref().unwrap_or(raw_dash);
    let total: f64 = dash.iter().sum();
    if !(total > 0.0) {
        return None;
    }
    let n = dash.len();
    let mut idx = 0usize;
    let mut rem_start = phase.rem_euclid(total);
    while rem_start > 0.0 {
        *work = work.saturating_add(1);
        if *work > MAX_CLIP_WORK {
            return None;
        }
        if dash[idx] <= 0.0 {
            idx = (idx + 1) % n;
        } else if rem_start >= dash[idx] {
            rem_start -= dash[idx];
            idx = (idx + 1) % n;
        } else {
            break;
        }
    }
    let initial_idx = idx;
    let initial_remaining = if dash[idx] <= 0.0 { 0.0 } else { dash[idx] - rem_start };
    let initial_on = idx % 2 == 0;
    let mut remaining = initial_remaining;
    let mut on = initial_on;
    let mut bounds: Option<[f64; 4]> = None;
    let include = |a: P, b: P, bounds: &mut Option<[f64; 4]>| -> bool {
        let (pa, pb) = (matrix.apply(a.0, a.1), matrix.apply(b.0, b.1));
        let r = [pa.0.min(pb.0) - reach[0], pa.1.min(pb.1) - reach[1], pa.0.max(pb.0) + reach[0], pa.1.max(pb.1) + reach[1]];
        if !r.iter().all(|v| v.is_finite()) {
            return false;
        }
        *bounds = Some(match *bounds {
            Some(old) => [old[0].min(r[0]), old[1].min(r[1]), old[2].max(r[2]), old[3].max(r[3])],
            None => r,
        });
        true
    };
    let edge = |from: P, to: P, idx: &mut usize, remaining: &mut f64, on: &mut bool, work: &mut usize, bounds: &mut Option<[f64; 4]>| -> Option<()> {
        let (la, lb) = (inverse.apply(from.0, from.1), inverse.apply(to.0, to.1));
        let length = (lb.0 - la.0).hypot(lb.1 - la.1);
        if !length.is_finite() || length <= 0.0 {
            return Some(());
        }
        let dir = ((lb.0 - la.0) / length, (lb.1 - la.1) / length);
        let mut used = 0.0;
        while used < length - 1e-12 {
            *work = work.saturating_add(1);
            if *work > MAX_CLIP_WORK {
                return None;
            }
            let step = remaining.min(length - used).max(0.0);
            if step <= 1e-12 && *remaining > 1e-12 {
                return None;
            }
            if *on && step > 1e-12 {
                let a = (la.0 + dir.0 * used, la.1 + dir.1 * used);
                let b = (la.0 + dir.0 * (used + step), la.1 + dir.1 * (used + step));
                if !include(a, b, bounds) {
                    return None;
                }
            }
            used += step;
            *remaining -= step;
            if *remaining <= 1e-12 {
                let mut moved = 0;
                loop {
                    *work = work.saturating_add(1);
                    if *work > MAX_CLIP_WORK {
                        return None;
                    }
                    *idx = (*idx + 1) % n;
                    *on = *idx % 2 == 0;
                    *remaining = dash[*idx].max(0.0);
                    moved += 1;
                    if *remaining > 1e-12 || moved > n {
                        break;
                    }
                }
            }
        }
        Some(())
    };
    let mut current: Option<P> = None;
    let mut start: Option<P> = None;
    let mut curve_points = 0usize;
    for seg in segs {
        if *work > MAX_CLIP_WORK {
            return None;
        }
        match *seg {
            Seg::Move(p) => {
                current = Some(p);
                start = Some(p);
                idx = initial_idx;
                remaining = initial_remaining;
                on = initial_on;
            }
            Seg::Line(p) => {
                if let Some(from) = current {
                    edge(from, p, &mut idx, &mut remaining, &mut on, work, &mut bounds)?;
                }
                current = Some(p);
            }
            Seg::Curve(p1, p2, p3) => {
                if let Some(from) = current {
                    let mut poly = vec![from];
                    let before = curve_points;
                    let flat = flatten_curve(from, p1, p2, p3, &mut poly, 0, &mut curve_points, CURVE_TOLERANCE);
                    *work = work.saturating_add(curve_points.saturating_sub(before));
                    if *work > MAX_CLIP_WORK || flat.is_none() {
                        return None;
                    }
                    for pair in poly.windows(2) {
                        edge(pair[0], pair[1], &mut idx, &mut remaining, &mut on, work, &mut bounds)?;
                    }
                }
                current = Some(p3);
            }
            Seg::Close => {
                if let (Some(from), Some(to)) = (current, start) {
                    edge(from, to, &mut idx, &mut remaining, &mut on, work, &mut bounds)?;
                }
                current = start;
            }
        }
    }
    if closed
        && let (Some(from), Some(to)) = (current, start)
        && from != to
    {
        edge(from, to, &mut idx, &mut remaining, &mut on, work, &mut bounds)?;
    }
    Some(bounds)
}

#[allow(clippy::too_many_arguments)]
fn solid_stroke_meets(
    segs: &[Seg],
    closed: bool,
    reach: [f64; 2],
    matrix: &Matrix,
    rect: [f64; 4],
    shapes: &[ClipShape],
    head: Option<usize>,
    work: &mut usize,
) -> Option<bool> {
    stroke_meets(segs, None, closed, reach, matrix, rect, shapes, head, work)
}

fn stroke_reach(width: f64, matrix: &Matrix) -> [f64; 2] {
    if width == 0.0 {
        return [HAIRLINE_REACH; 2];
    }
    let (ox, oy) = matrix.apply(0.0, 0.0);
    let (ux, uy) = matrix.apply(1.0, 0.0);
    let (vx, vy) = matrix.apply(0.0, 1.0);
    let r = width / 2.0;
    [r * (ux - ox).hypot(vx - ox), r * (uy - oy).hypot(vy - oy)]
}

/// Close the innermost scope at the `Q` at `index`: its end and purity feed the scope around it.
/// Returns the graphics state its `q` saved, for the caller to restore.
fn close_scope(scopes: &mut [Scope], stack: &mut Vec<usize>, saved: &mut Vec<Saved>, index: usize) -> Option<Saved> {
    let state = saved.pop();
    if let Some(id) = stack.pop().filter(|id| *id != 0) {
        let (painted, graphics_only, parent) = {
            let scope = &mut scopes[id];
            scope.end = index + 1;
            scope.closed = true;
            (scope.painted, !scope.other && !scope.impure_child, scope.parent)
        };
        if let Some(parent) = parent {
            if painted {
                scopes[parent].painted = true;
            }
            // A nested scope that only sets a clip paints nothing, and its clip ends at its own
            // `Q`: it does not affect its siblings, so it keeps the parent whole.
            if !graphics_only {
                scopes[parent].impure_child = true;
            }
        }
    }
    state
}

/// The page's visible vector artwork, in drawing order. A whole pure-graphics `q … Q` scope is
/// one item, including the separate fill operators of a multi-part icon; paths painted in a
/// scope shared with text, images or Forms are one item each. Clip-only paths and filled
/// page-sized rectangles are left out. A page whose content can't be completely decoded is refused:
/// the part that is unread could change the transform and clip everything after it is drawn in.
pub fn page_graphics(doc: &Document, page: usize) -> Result<Vec<PageGraphic>, EditError> {
    page_graphics_with_layers(doc, page, &[])
}

/// [`page_graphics`] with viewer layer visibility overrides; layers not listed keep the document's
/// default configuration.
pub fn page_graphics_with_layers(doc: &Document, page: usize, layers: &[(ObjRef, bool)]) -> Result<Vec<PageGraphic>, EditError> {
    let p = page_of(doc, page)?;
    let crop = p.crop(doc);
    let streams = content_streams(doc, &p.dict)?;
    complete(&streams)?;
    let wrap_streams: Vec<bool> = streams.iter().map(|s| crate::place::wrapper_role(doc, &s.entry) == Some(true)).collect();
    let paste_streams: Vec<bool> = streams.iter().map(|s| crate::place::stream_tag(doc, &s.entry).as_deref() == Some("Pasted")).collect();
    let mut paste_opened = vec![false; streams.len()];
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    if ops.len() > MAX_OPERATIONS {
        return Err(EditError::Invalid("this page has too many content operations for object selection".into()));
    }
    let mut scopes = vec![Scope {
        start: 0,
        end: ops.len(),
        matrix: Matrix::IDENTITY,
        parent: None,
        real: false,
        other: false,
        impure_child: false,
        painted: false,
        hidden_paint: false,
        wrap: false,
        closed: false,
    }];
    let mut stack = vec![0usize];
    let mut saved: Vec<Saved> = Vec::new();
    let mut matrix = Matrix::IDENTITY;
    let mut matrix_ok = true;
    let mut clip = crop;
    let mut clip_before_crop: Option<[f64; 4]> = None;
    let mut clip_layers: Vec<(usize, [f64; 4])> = vec![(usize::MAX, crop)];
    let mut clip_origin: Option<usize> = None;
    let mut stroke_width = 1.0f64;
    let mut dash: Arc<[f64]> = Arc::from([]);
    let mut dash_phase = 0.0f64;
    let mut dash_cache: HashMap<Vec<u8>, Option<(Arc<[f64]>, f64)>> = HashMap::new();
    let mut dash_entries = 0usize;
    let gstates = extgstates(doc, &p.dict);
    let oc_cfg = oc_config(doc, layers);
    let mut hidden_oc = 0usize;
    let mut path = Bounds::new();
    let mut path_start: Option<usize> = None;
    let mut path_matrix = Matrix::IDENTITY;
    let mut path_bad = false;
    let mut path_ctm_bad = false;
    let mut pending_clip = false;
    let mut pending_even_odd = false;
    let mut segments = PathSegs::default();
    let mut shapes: Vec<ClipShape> = Vec::new();
    let mut shape_head: Option<usize> = None;
    let mut clip_edges = 0usize;
    let mut work = 0usize;
    // Path points flattened so far on the page: separate from the clip-edge work, so a complex
    // clip does not use up the detail a later path may hold (and the other way round).
    let mut points = 0usize;
    let mut in_text = false;
    let mut runs: Vec<Run> = Vec::new();
    // Every painted path with its scope and painted box, visible or not, for whole-scope resizes and copies.
    let mut all_paths: Vec<(usize, usize, Matrix, usize, [f64; 4])> = Vec::new();
    let current = |stack: &[usize]| stack.last().copied().unwrap_or(0);

    for (index, op) in ops.iter().enumerate() {
        let keyword = op.op.as_slice();
        match keyword {
            b"q" => {
                if saved.len() >= MAX_DEPTH {
                    return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
                }
                let parent = current(&stack);
                let piece = pieces.pieces_of(op).0;
                let wrap = if paste_streams.get(piece).copied().unwrap_or(false) {
                    let first = !paste_opened[piece];
                    paste_opened[piece] = true;
                    first
                } else {
                    wrap_streams.get(piece).copied().unwrap_or(false)
                };
                scopes.push(Scope {
                    start: index,
                    end: ops.len(),
                    matrix,
                    parent: Some(parent),
                    real: true,
                    other: false,
                    impure_child: false,
                    painted: false,
                    hidden_paint: false,
                    wrap,
                    closed: false,
                });
                let id = scopes.len() - 1;
                if path_start.is_some() {
                    // Do not remove a `q` with the path it happens to contain.
                    path_bad = true;
                }
                saved.push(Saved {
                    matrix,
                    matrix_ok,
                    clip,
                    clip_before_crop,
                    clip_layers_len: clip_layers.len(),
                    clip_origin,
                    stroke_width,
                    dash: Arc::clone(&dash),
                    dash_phase,
                    shape_head,
                    clip_edges,
                    shapes: shapes.len(),
                });
                stack.push(id);
                continue;
            }
            b"Q" => {
                let state = close_scope(&mut scopes, &mut stack, &mut saved, index);
                if let Some(s) = state {
                    matrix = s.matrix;
                    matrix_ok = s.matrix_ok;
                    clip = s.clip;
                    clip_before_crop = s.clip_before_crop;
                    clip_layers.truncate(s.clip_layers_len);
                    clip_origin = s.clip_origin;
                    stroke_width = s.stroke_width;
                    dash = s.dash;
                    dash_phase = s.dash_phase;
                    shape_head = s.shape_head;
                    clip_edges = s.clip_edges;
                    shapes.truncate(s.shapes);
                }
                if path_start.is_some() {
                    path_bad = true;
                }
                continue;
            }
            _ => {}
        }
        if keyword == b"BT" {
            in_text = true;
            scopes[current(&stack)].other = true;
            if path_start.is_some() {
                path_bad = true;
            }
        } else if keyword == b"ET" {
            in_text = false;
            scopes[current(&stack)].other = true;
        } else if path_operator(keyword) {
            if path_start.is_none() {
                path_start = Some(index);
                path_matrix = matrix;
            }
            let mut add = |x: f64, y: f64| {
                if matrix_ok {
                    let (x, y) = matrix.apply(x, y);
                    path.add(x, y);
                }
            };
            path_bad |= add_path_points(op, keyword, &mut add);
            if matrix_ok {
                segments.record(op, keyword, &matrix);
            } else {
                path_ctm_bad = true;
            }
        } else if keyword == b"W" || keyword == b"W*" {
            pending_clip = true;
            pending_even_odd = keyword == b"W*";
        } else if matches!(keyword, b"BMC" | b"BDC" | b"EMC") {
            match keyword {
                b"BMC" => {
                    if hidden_oc > 0 {
                        hidden_oc += 1;
                    }
                }
                b"BDC" => {
                    let hidden = if hidden_oc == 0 && op.name(0) == Some(b"OC") {
                        let operand = op.operands.get(1).ok_or_else(oc_unknown)?;
                        !oc_visible_operand(doc, &p.dict, &oc_cfg, operand, layers)?
                    } else {
                        false
                    };
                    if hidden || hidden_oc > 0 {
                        hidden_oc += 1;
                    }
                }
                b"EMC" => hidden_oc = hidden_oc.saturating_sub(1),
                _ => {}
            }
        } else if keyword == b"w" || keyword == b"gs" {
            stroke_width = line_width_operator(doc, gstates.as_ref(), op).unwrap_or(stroke_width);
            if keyword == b"gs" {
                let name = match op.operands.first() {
                    Some(Object::Name(name)) => Some(name.as_slice().to_vec()),
                    _ => None,
                };
                let cached = if let Some(key) = name {
                    if let Some(entry) = dash_cache.get(&key) {
                        Some(entry.clone())
                    } else {
                        let parsed = dash_state_operator(doc, gstates.as_ref(), op).map(|(array, phase)| (Arc::<[f64]>::from(array), phase));
                        if let Some((array, _)) = &parsed {
                            dash_entries = dash_entries.saturating_add(array.len());
                            if dash_entries > MAX_DASH_ENTRIES {
                                return Err(EditError::Invalid("the page uses too many dash entries, so its graphics can't be listed".into()));
                            }
                        }
                        dash_cache.insert(key, parsed.clone());
                        Some(parsed)
                    }
                } else {
                    None
                };
                if let Some(Some((array, phase))) = cached {
                    dash = array;
                    dash_phase = phase;
                }
            }
        } else if keyword == b"d" {
            if let Some((array, phase)) = dash_operator(op) {
                dash = Arc::from(array);
                dash_phase = phase;
            }
        } else if keyword == b"cm" {
            apply_matrix(&mut matrix, &mut matrix_ok, op);
            if path_start.is_some() && !matrix_ok {
                path_ctm_bad = true;
            }
        } else if keyword == b"n" || paint_operator(keyword) {
            if paint_operator(keyword) && !in_text && path_ctm_bad {
                return Err(EditError::Invalid("a path on this page uses a transform that can't be read, so its graphics can't be listed".into()));
            }
            let painted = paint_operator(keyword) && !in_text && !path_bad;
            if painted && segments.bad {
                return Err(EditError::Invalid("a path on this page can't be read, so its graphics can't be listed".into()));
            }
            let stroking = matches!(keyword, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
            let reach = if stroking { stroke_reach(stroke_width, &matrix) } else { [0.0; 2] };
            let path_box = path.rect();
            let bounds = if stroking { path.stroked_rect(reach) } else { path_box };
            if let Some(bounds) = bounds {
                let scope = current(&stack);
                if painted {
                    all_paths.push((path_start.unwrap_or(index), index + 1, path_matrix, scope, bounds));
                }
                if hidden_oc > 0 && paint_operator(keyword) {
                    for &id in &stack {
                        scopes[id].hidden_paint = true;
                    }
                }
                // A path can paint and set a clip in the same operator (`re W f`): include it in
                // the inventory when it paints, while still applying its clip. A stroked line has
                // no area of its own, so its own box (possibly flat) comes from `path`.
                let visible = if painted
                    && hidden_oc == 0
                    && let Some(rect) = intersection(bounds, clip)
                {
                    match shapes_meet(&shapes, shape_head, rect, &mut work) {
                        Some(true) if stroking && (shape_head.is_some() || bounds != rect) => {
                            let closed = matches!(keyword, b"s" | b"b" | b"b*");
                            let clipped = shape_head.is_some() || bounds != rect;
                            let stroke_visible = if clipped {
                                if dash.is_empty() {
                                    solid_stroke_meets(&segments.segs, closed, reach, &path_matrix, rect, &shapes, shape_head, &mut work)
                                } else {
                                    dashed_stroke_meets(
                                        &segments.segs,
                                        &dash,
                                        dash_phase,
                                        closed,
                                        reach,
                                        &path_matrix,
                                        rect,
                                        &shapes,
                                        shape_head,
                                        &mut work,
                                    )
                                }
                            } else {
                                Some(true)
                            };
                            let combined = matches!(keyword, b"B" | b"B*" | b"b" | b"b*");
                            if combined && stroke_visible != Some(true) {
                                if stroke_visible.is_none() {
                                    return Err(EditError::Invalid(
                                        "a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into(),
                                    ));
                                }
                                visible_fill_bounds_for(
                                    &segments,
                                    matches!(keyword, b"B*" | b"b*"),
                                    &shapes,
                                    shape_head,
                                    rect,
                                    &mut points,
                                    &mut work,
                                )?
                                .0
                            } else {
                                match stroke_visible {
                                    Some(true) => Some(rect),
                                    Some(false) => None,
                                    None => {
                                        return Err(EditError::Invalid(
                                            "a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into(),
                                        ));
                                    }
                                }
                            }
                        }
                        Some(true) => Some(rect),
                        Some(false) => None,
                        None => {
                            return Err(EditError::Invalid(
                                "a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into(),
                            ));
                        }
                    }
                } else {
                    None
                };
                if let Some(rect) = visible {
                    let fills = matches!(keyword, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*");
                    let combined = matches!(keyword, b"B" | b"B*" | b"b" | b"b*");
                    let fill_only = painted && !stroking;
                    // A non-rectangular clip's bounding box spans more than the region it leaves
                    // visible, so only a rectangular clip can make a fill the page's background.
                    let background_candidate = fills && shape_head.is_none() && covers_page(clip, crop, rect);
                    let mut polygons = None;
                    let mut listed_fill = true;
                    let mut visible_rect = rect;
                    let mut stroke_extent = None;
                    if painted && stroking {
                        let extent = if dash.is_empty() {
                            Some(rect)
                        } else {
                            let Some(extent) = dashed_stroke_bounds(
                                &segments.segs,
                                &dash,
                                dash_phase,
                                matches!(keyword, b"s" | b"b" | b"b*"),
                                reach,
                                &path_matrix,
                                &mut work,
                            ) else {
                                return Err(EditError::Invalid(
                                    "a dashed stroke on this page can't be measured, so its graphics can't be listed".into(),
                                ));
                            };
                            extent.and_then(|extent| intersection(extent, rect))
                        };
                        if combined {
                            stroke_extent = extent;
                        } else {
                            match extent {
                                Some(extent) => visible_rect = extent,
                                None => listed_fill = false,
                            }
                        }
                    }
                    if listed_fill && (fill_only || combined || background_candidate) {
                        let mut polys = Vec::new();
                        let fill_bounds = if fill_only || combined {
                            let (bounds, refined) = visible_fill_bounds_for(
                                &segments,
                                matches!(keyword, b"f*" | b"B*" | b"b*"),
                                &shapes,
                                shape_head,
                                rect,
                                &mut points,
                                &mut work,
                            )?;
                            polys = refined;
                            Some(bounds)
                        } else {
                            None
                        };
                        if let Some(bounds) = fill_bounds {
                            if combined {
                                match (bounds, stroke_extent) {
                                    (Some(fill), Some(stroke)) => visible_rect = union(fill, stroke),
                                    (Some(fill), None) => visible_rect = fill,
                                    (None, Some(stroke)) => visible_rect = stroke,
                                    (None, None) => listed_fill = false,
                                }
                            } else {
                                match bounds {
                                    Some(bounds) => visible_rect = bounds,
                                    None => listed_fill = false,
                                }
                            }
                        }
                        let full_fill = polygons_bounds(&polys);
                        polygons = Some(polys);
                        if listed_fill {
                            if runs.len() >= MAX_PAGE_GRAPHICS {
                                return Err(EditError::Invalid(format!("the page paints more than {MAX_PAGE_GRAPHICS} graphics")));
                            }
                            let path_rect = path_box.or_else(|| path.any_rect()).unwrap_or(bounds);
                            let painted_rect = if fill_only { full_fill.unwrap_or(bounds) } else { bounds };
                            scopes[scope].painted = true;
                            // Only one filled rectangle is the shortcut: under either fill rule, an
                            // outline with a cutout paints less than its box covers.
                            let background = background_candidate
                                && polygons
                                    .as_ref()
                                    .is_some_and(|polys| polys.len() == 1 && axis_rect(&polys[0]).is_some_and(|r| covers_page(clip, crop, r)));
                            runs.push(Run {
                                start: path_start.unwrap_or(index),
                                end: index + 1,
                                rect: visible_rect,
                                painted_rect,
                                path_rect,
                                scope,
                                matrix: path_matrix,
                                clip,
                                clip_before_crop,
                                clip_layers: clip_layers.clone(),
                                clip_origin,
                                dash: (stroking && !fills && !dash.is_empty()).then(|| (Arc::clone(&dash), dash_phase)),
                                reach,
                                background,
                                outline: shape_head.is_some(),
                            });
                        }
                    }
                    if listed_fill && polygons.is_none() {
                        if runs.len() >= MAX_PAGE_GRAPHICS {
                            return Err(EditError::Invalid(format!("the page paints more than {MAX_PAGE_GRAPHICS} graphics")));
                        }
                        let path_rect = path_box.or_else(|| path.any_rect()).unwrap_or(bounds);
                        scopes[scope].painted = true;
                        let background = background_candidate;
                        runs.push(Run {
                            start: path_start.unwrap_or(index),
                            end: index + 1,
                            rect: visible_rect,
                            painted_rect: bounds,
                            path_rect,
                            scope,
                            matrix: path_matrix,
                            clip,
                            clip_before_crop,
                            clip_layers: clip_layers.clone(),
                            clip_origin,
                            dash: (stroking && !fills && !dash.is_empty()).then(|| (Arc::clone(&dash), dash_phase)),
                            reach,
                            background,
                            outline: shape_head.is_some(),
                        });
                    }
                }
                if work > MAX_CLIP_WORK {
                    return Err(EditError::Invalid(
                        "a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into(),
                    ));
                }
                // A clip is the path, not the area a stroke paints over it.
                if pending_clip {
                    if path_bad || segments.bad || path_ctm_bad {
                        return Err(EditError::Invalid("a clip on this page can't be read, so its graphics can't be listed".into()));
                    }
                    // Anything but one axis-aligned rectangle is also kept as an outline, so what
                    // it hides is not listed.
                    let polygons = subpaths(&segments.segs, &mut points).ok_or_else(|| {
                        EditError::Invalid("a clip on this page is too detailed to tell what it hides, so its graphics can't be listed".into())
                    })?;
                    let axis = if polygons.len() == 1 { axis_rect(&polygons[0]) } else { None };
                    let raw_clip = axis.or(path_box);
                    if let Some(rect) = axis {
                        clip = intersection(clip, rect).unwrap_or([0.0; 4]);
                    } else {
                        clip = path_box.and_then(|path| intersection(clip, path)).unwrap_or([0.0; 4]);
                        let edges: Vec<[f64; 4]> = polygons
                            .iter()
                            .flat_map(|poly| (0..poly.len()).map(|i| (poly[i], poly[(i + 1) % poly.len()])))
                            .map(|(a, b)| [a.0, a.1, b.0, b.1])
                            .collect();
                        clip_edges += edges.len();
                        if clip_edges > MAX_CLIP_EDGES {
                            return Err(EditError::Invalid(
                                "a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into(),
                            ));
                        }
                        let bbox = polygons.iter().flatten().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
                            [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
                        });
                        shapes.push(ClipShape { edges, even_odd: pending_even_odd, bbox, parent: shape_head });
                        shape_head = Some(shapes.len() - 1);
                    }
                    clip_before_crop = Some(match (clip_before_crop, raw_clip) {
                        (Some(old), Some(rect)) => intersection(old, rect).unwrap_or([0.0; 4]),
                        (None, Some(rect)) => rect,
                        _ => [0.0; 4],
                    });
                    clip_layers.push((index, raw_clip.unwrap_or([0.0; 4])));
                }
            } else if pending_clip {
                if path_bad || segments.bad || path_ctm_bad {
                    return Err(EditError::Invalid("a clip on this page can't be read, so its graphics can't be listed".into()));
                }
                clip = [0.0; 4];
                clip_before_crop = Some([0.0; 4]);
                clip_layers.push((index, [0.0; 4]));
            }
            if pending_clip {
                clip_origin = Some(index);
            }
            pending_clip = false;
            path = Bounds::new();
            path_start = None;
            path_bad = false;
            path_ctm_bad = false;
            segments.clear();
        } else if keyword == b"Do" || keyword == b"sh" || keyword == b"BI" {
            // The parser reads an inline image as one `BI` operator (data included), like a `Do`.
            scopes[current(&stack)].other = true;
            pending_clip = false;
            path = Bounds::new();
            path_start = None;
            path_bad = false;
            path_ctm_bad = false;
            segments.clear();
        } else if !graphics_operator(keyword) {
            scopes[current(&stack)].other = true;
            if path_start.is_some() {
                path_bad = true;
            }
        }
    }

    let mut out = collect_graphics(&ops, &runs, &scopes, crop, &all_paths);
    out.sort_by_key(|g| (g.start, g.end));
    out.dedup_by(|a, b| (a.start, a.end) == (b.start, b.end));
    Ok(out)
}

/// One graphic per outermost pure scope, its runs merged; runs outside any pure scope stay
/// separate. Page-spanning artwork is split back into its paths so the icons printed into it
/// stay selectable, while its background path is skipped.
fn collect_graphics(
    ops: &[Op],
    runs: &[Run],
    scopes: &[Scope],
    crop: [f64; 4],
    all_paths: &[(usize, usize, Matrix, usize, [f64; 4])],
) -> Vec<PageGraphic> {
    let ctms = ctm_states(ops);
    // all_paths is recorded in operator order, so its path ranges are already sorted: a scope's
    // members are the painted paths whose start lies between the scope's own start and end.
    let scope_members = |scope: usize| -> Vec<(usize, usize, Matrix)> {
        let s = &scopes[scope];
        let lo = all_paths.partition_point(|(start, ..)| *start < s.start);
        let hi = all_paths.partition_point(|(start, ..)| *start < s.end);
        all_paths[lo..hi].iter().map(|(start, end, matrix, ..)| (*start, *end, *matrix)).collect()
    };
    let scope_members_cut = |scope: usize| -> bool {
        let s = &scopes[scope];
        let lo = all_paths.partition_point(|(start, ..)| *start < s.start);
        let hi = all_paths.partition_point(|(start, ..)| *start < s.end);
        all_paths[lo..hi].iter().any(|(.., bounds)| rect_cut_by_crop(*bounds, crop))
    };
    // A run belongs to the outermost pure scope around it; its siblings then stay one icon or
    // logo rather than one object per filled bar. Runs outside any pure scope stay separate.
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut singles = Vec::new();
    for (index, run) in runs.iter().enumerate() {
        let mut id = Some(run.scope);
        let mut outer = None;
        while let Some(scope) = id {
            let s = &scopes[scope];
            if s.pure() && !s.hidden_paint {
                outer = Some(scope);
            }
            id = s.parent;
        }
        match outer {
            Some(scope) => groups.entry(scope).or_default().push(index),
            None => singles.push(index),
        }
    }
    let mut out = Vec::new();
    for (scope, members) in groups {
        let rect = members.iter().map(|i| runs[*i].rect).reduce(union);
        let Some(rect) = rect else { continue };
        if spans_page(rect, crop) {
            // Artwork spanning the page is split back into its paths, so the icons printed into
            // a full-page graphic can still be selected; the background path itself is skipped.
            for i in members {
                if !runs[i].background {
                    out.push(PageGraphic {
                        rect: runs[i].rect,
                        painted_rect: runs[i].painted_rect,
                        path_rect: runs[i].path_rect,
                        start: runs[i].start,
                        end: runs[i].end,
                        clip: runs[i].clip,
                        clip_before_crop: runs[i].clip_before_crop.unwrap_or(runs[i].clip),
                        fixed_clip: runs[i].clip,
                        moving_clip: None,
                        crop,
                        whole_scope: false,
                        runs: vec![(runs[i].start, runs[i].end, runs[i].matrix)],
                        members: vec![(runs[i].start, runs[i].end, runs[i].matrix)],
                        run_boxes: vec![(runs[i].path_rect, runs[i].painted_rect)],
                        run_dashes: vec![runs[i].dash.clone().map(|(dash, phase)| (dash, phase, runs[i].reach))],
                        matrix: runs[i].matrix,
                        outline: runs[i].outline,
                        own_clip: false,
                        members_cut: false,
                    });
                }
            }
        } else {
            let s = &scopes[scope];
            let paths = members.iter().map(|i| (runs[*i].start, runs[*i].end, runs[*i].matrix)).collect();
            let run_boxes = members.iter().map(|i| (runs[*i].path_rect, runs[*i].painted_rect)).collect();
            let run_dashes = members.iter().map(|i| runs[*i].dash.clone().map(|(dash, phase)| (dash, phase, runs[*i].reach))).collect();
            let path_rect = members.iter().fold(runs[members[0]].path_rect, |u, i| union(u, runs[*i].path_rect));
            let painted_rect = members.iter().fold(runs[members[0]].painted_rect, |u, i| union(u, runs[*i].painted_rect));
            let tight = transformed_own_clip(ops, s.start, rect, Matrix::IDENTITY, &ctms);
            let own_clip = runs[members[0]].clip_origin.is_some_and(|origin| s.start <= origin && origin < s.end) || tight.is_some();
            let (fixed_clip, moving_clip) = if own_clip {
                let moving_origin = |origin: usize| {
                    (s.start <= origin && origin < s.end)
                        || tight.as_ref().is_some_and(|(first, end, _)| origin >= *first && origin <= end.saturating_add(1))
                };
                let mut fixed = crop;
                let mut moving: Option<[f64; 4]> = None;
                for &(origin, layer) in &runs[members[0]].clip_layers {
                    if moving_origin(origin) {
                        moving = Some(match moving {
                            Some(old) => intersection(old, layer).unwrap_or([0.0; 4]),
                            None => layer,
                        });
                    } else {
                        fixed = intersection(fixed, layer).unwrap_or([0.0; 4]);
                    }
                }
                (fixed, moving)
            } else {
                (runs[members[0]].clip, None)
            };
            out.push(PageGraphic {
                rect,
                painted_rect,
                path_rect,
                start: s.start,
                end: s.end,
                clip: runs[members[0]].clip,
                clip_before_crop: runs[members[0]].clip_before_crop.unwrap_or(runs[members[0]].clip),
                fixed_clip,
                moving_clip,
                crop,
                whole_scope: true,
                runs: paths,
                members: scope_members(scope),
                run_boxes,
                run_dashes,
                matrix: s.matrix,
                outline: members.iter().any(|i| runs[*i].outline),
                own_clip,
                members_cut: scope_members_cut(scope),
            });
        }
    }
    for i in singles {
        if !runs[i].background {
            out.push(PageGraphic {
                rect: runs[i].rect,
                painted_rect: runs[i].painted_rect,
                path_rect: runs[i].path_rect,
                start: runs[i].start,
                end: runs[i].end,
                clip: runs[i].clip,
                clip_before_crop: runs[i].clip_before_crop.unwrap_or(runs[i].clip),
                fixed_clip: runs[i].clip,
                moving_clip: None,
                crop,
                whole_scope: false,
                runs: vec![(runs[i].start, runs[i].end, runs[i].matrix)],
                members: vec![(runs[i].start, runs[i].end, runs[i].matrix)],
                run_boxes: vec![(runs[i].path_rect, runs[i].painted_rect)],
                run_dashes: vec![runs[i].dash.clone().map(|(dash, phase)| (dash, phase, runs[i].reach))],
                matrix: runs[i].matrix,
                outline: runs[i].outline,
                own_clip: false,
                members_cut: false,
            });
        }
    }
    out
}

/// Fit one scale and the transformed path origin so that the union of the runs' painted boxes,
/// grown by each run's own unchanged stroke reach, spans exactly `start..start + span` on the
/// axis `lo..hi`. Fitting each run separately lets a different run determine an outer edge after
/// the coordinates change; the aggregate reach would keep the old edge.
fn fit_stroke_extent(
    boxes: &[([f64; 4], [f64; 4])],
    lo_axis: usize,
    hi_axis: usize,
    origin: f64,
    start: f64,
    span: f64,
) -> Result<(f64, f64), EditError> {
    let span_at = |s: f64| {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for (path, painted) in boxes {
            let (p0, p1) = (path[lo_axis], path[hi_axis]);
            let (q0, q1) = (painted[lo_axis], painted[hi_axis]);
            min = min.min(s * (p0 - origin) - (p0 - q0));
            max = max.max(s * (p1 - origin) + (q1 - p1));
        }
        max - min
    };
    let min_at =
        |s: f64| boxes.iter().map(|(path, painted)| s * (path[lo_axis] - origin) - (path[lo_axis] - painted[lo_axis])).fold(f64::INFINITY, f64::min);
    if !span.is_finite() || span <= 0.0 {
        return Err(EditError::Invalid("the graphic is too small for its stroke width".into()));
    }
    // At scale 0 only the stroke reach is left. A span below it cannot carry a visible path. A span
    // equal to it is still reachable at a positive scale when the runs with the largest reach are
    // flat on this axis at one coordinate and the others stay within that reach of it: the extent
    // then stays at its minimum up to a limit. Only a minimum reached at scale 0 alone is refused,
    // for the path would vanish.
    let base = span_at(0.0);
    if span <= base {
        let too_small = || EditError::Invalid("the graphic is too small for its stroke width".into());
        if base - span > 1e-6 * span.max(1.0) {
            return Err(too_small());
        }
        // Reaches are symmetric per run on an axis (a stroke's w/2, a hairline's, a fill's 0).
        // The tolerance follows the relative distances and reach the fit uses, not the origin's
        // absolute magnitude, so a graphic far from the page origin fits the same way.
        let relative = boxes
            .iter()
            .flat_map(|(p, q)| {
                [(p[lo_axis] - origin).abs(), (p[hi_axis] - origin).abs(), (p[lo_axis] - q[lo_axis]).abs(), (q[hi_axis] - p[hi_axis]).abs()]
            })
            .fold(base, f64::max);
        let eps = 1e-9 * relative.max(1.0);
        let reach = |p: &[f64; 4], q: &[f64; 4]| (p[lo_axis] - q[lo_axis]).max(q[hi_axis] - p[hi_axis]);
        let r = boxes.iter().map(|(p, q)| reach(p, q)).fold(f64::NEG_INFINITY, f64::max);
        // Compare reaches with the precision of the reach values themselves, not the distance
        // between paths: two different stroke widths must not be treated as one widest reach.
        let reach_eps = 1e-9 * r.max(1.0);
        let widest: Vec<_> = boxes.iter().filter(|(p, q)| r - reach(p, q) <= reach_eps).collect();
        let c = widest.first().map_or(0.0, |(p, _)| p[lo_axis] - origin);
        let held = widest.iter().all(|(p, _)| (p[hi_axis] - p[lo_axis]).abs() <= eps && (p[lo_axis] - origin - c).abs() <= eps);
        let mut limit = f64::INFINITY;
        for (p, q) in boxes {
            let rise = p[hi_axis] - origin - c;
            let drop = c - (p[lo_axis] - origin);
            let room = |own: f64| {
                let room = r - own;
                if room <= reach_eps { 0.0 } else { room }
            };
            if rise > eps {
                limit = limit.min(room(q[hi_axis] - p[hi_axis]) / rise);
            }
            if drop > eps {
                limit = limit.min(room(p[lo_axis] - q[lo_axis]) / drop);
            }
        }
        let scale = if held { limit.min(1.0) } else { 0.0 };
        if scale > 0.0 && (span_at(scale) - span).abs() <= 1e-6 * span.max(1.0) {
            return Ok((scale, start - min_at(scale)));
        }
        return Err(too_small());
    }
    // The painted extent grows monotonically with the scale: double until it covers the span, then
    // bisect. Clamp the bracket to the coordinate bound instead of overshooting it, so a scale
    // just below the bound (a tiny path grown to normal size) stays reachable.
    let mut hi = 1.0;
    loop {
        if span_at(hi) >= span {
            break;
        }
        if hi >= MAX_COORDINATE {
            return Err(EditError::Invalid("the graphic resize is out of range".into()));
        }
        hi = (hi * 2.0).min(MAX_COORDINATE);
    }
    let mut lo = 0.0;
    for _ in 0..80 {
        let mid = (lo + hi) / 2.0;
        if span_at(mid) < span {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let scale = (lo + hi) / 2.0;
    if scale <= 0.0 || (span_at(scale) - span).abs() > 1e-6 * span.max(1.0) {
        return Err(EditError::Invalid("the graphic resize is out of range".into()));
    }
    Ok((scale, start - min_at(scale)))
}

/// The group's union spans the page: split it into its paths so the icons in it stay selectable.
/// This drops nothing; [`Run::background`] decides what is left out.
fn spans_page(rect: [f64; 4], crop: [f64; 4]) -> bool {
    let Some(r) = intersection(rect, crop) else { return false };
    let page = (crop[2] - crop[0]) * (crop[3] - crop[1]);
    let area = (r[2] - r[0]) * (r[3] - r[1]);
    page > 0.0 && area >= page * BACKGROUND_SHARE
}

/// Whether `rect`, cut to `clip`, covers [`BACKGROUND_SHARE`] of the page.
fn covers_page(clip: [f64; 4], crop: [f64; 4], rect: [f64; 4]) -> bool {
    let Some(r) = intersection(rect, clip) else { return false };
    let page = (crop[2] - crop[0]) * (crop[3] - crop[1]);
    page > 0.0 && (r[2] - r[0]) * (r[3] - r[1]) >= page * BACKGROUND_SHARE
}

/// Delete graphic `index` (from [`page_graphics`]) from `page`. A whole pure scope goes with its
/// saved graphics state; a path painted in a shared scope loses only its path operators and
/// paint, so the colour, clip and text state around it stays as it was. A path that also sets a
/// clip keeps its path and clip, and only its paint becomes `n`. Marked-content operators stay
/// too, keeping the page's tags balanced.
pub fn delete_graphic(doc: &mut Document, page: usize, index: usize) -> Result<(), EditError> {
    delete_graphic_with_layers(doc, page, index, &[])
}

/// [`delete_graphic`] resolving the index against the same layer visibility as the listing.
pub fn delete_graphic_with_layers(doc: &mut Document, page: usize, index: usize, layers: &[(ObjRef, bool)]) -> Result<(), EditError> {
    delete_graphics_with_layers(doc, page, &[index], layers)
}

/// Delete several graphics as one rewrite. All the ranges are resolved against the same original
/// content first, so deleting one cannot regroup the paths and move the index of the next.
pub fn delete_graphics(doc: &mut Document, page: usize, indexes: &[usize]) -> Result<(), EditError> {
    delete_graphics_with_layers(doc, page, indexes, &[])
}

/// [`delete_graphics`] resolving indexes against the same layer visibility as the listing.
pub fn delete_graphics_with_layers(doc: &mut Document, page: usize, indexes: &[usize], layers: &[(ObjRef, bool)]) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    let graphics = page_graphics_with_layers(doc, page, layers)?;
    let mut spans = Vec::with_capacity(indexes.len());
    for index in indexes {
        let graphic =
            graphics.get(*index).ok_or_else(|| EditError::Invalid(format!("page {} has no graphic {}", page + 1, index.saturating_add(1))))?;
        if graphic.start >= graphic.end {
            return Err(EditError::Invalid("the graphic operation could not be located".into()));
        }
        spans.push((graphic.start, graphic.end, graphic.whole_scope));
    }
    spans.sort_unstable();
    spans.dedup();
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    let pieces = crate::text::joined(&all);
    let ops = pieces.parse().ops;
    if spans.iter().any(|(_, end, _)| *end > ops.len()) {
        return Err(EditError::Invalid("a graphic operation could not be located".into()));
    }
    // Whether each range sets a clip is read once here, not again for every operator in it.
    let spans: Vec<_> = spans.into_iter().map(|(start, end, whole)| (start, end, whole, !whole && sets_clip(&ops, start, end))).collect();
    // Spans are sorted by start; when none overlaps, the one holding operator `i` is the last
    // that starts at or before it, found by bisection instead of a scan per operator.
    let disjoint = spans.windows(2).all(|w| w[0].1 <= w[1].0);
    let data = crate::text::splice(&pieces, &ops, |i| {
        let found = if disjoint {
            let k = spans.partition_point(|(start, ..)| *start <= i);
            k.checked_sub(1).and_then(|k| spans.get(k)).filter(|(_, end, ..)| i < *end)
        } else {
            spans.iter().find(|(start, end, ..)| i >= *start && i < *end)
        };
        let Some((_, _, whole, clips)) = found else {
            return (Vec::new(), true);
        };
        let Some(op) = ops.get(i) else { return (Vec::new(), true) };
        if marked_content_operator(op.op.as_slice()) {
            return (Vec::new(), true);
        }
        if *whole {
            return (Vec::new(), false);
        }
        // A path that also clips keeps its path and `W`: the clip applies to the content after
        // it, so only the paint goes, replaced by `n` (end the path without painting it).
        if *clips {
            return if paint_operator(op.op.as_slice()) { (vec![Op::new("n", Vec::new())], false) } else { (Vec::new(), true) };
        }
        let removes = path_operator(op.op.as_slice()) || paint_operator(op.op.as_slice());
        (Vec::new(), !removes)
    });
    let contents = crate::text::rewritten_contents(doc, &all, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The transform in effect just before each operation, from the stream's `q`, `Q` and `cm`.
fn ctm_states(ops: &[Op]) -> Vec<Option<Matrix>> {
    let mut out = Vec::with_capacity(ops.len());
    let mut stack = Vec::new();
    let mut state = Some(Matrix::IDENTITY);
    for op in ops {
        out.push(state);
        match op.op.as_slice() {
            b"q" => stack.push(state),
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    state = saved;
                }
            }
            b"cm" => {
                state = state.and_then(|matrix| {
                    let m = op.nums::<6>()?;
                    if !m.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
                        return None;
                    }
                    Some(Matrix(m).then(&matrix))
                });
            }
            _ => {}
        }
    }
    out
}

/// The box of a clip path in page space, with its curve control points (a close bound).
fn path_bounds(ops: &[Op], matrix: &Matrix) -> Option<[f64; 4]> {
    let mut b = Bounds::new();
    for op in ops {
        let mut add = |x: f64, y: f64| {
            let (x, y) = matrix.apply(x, y);
            b.add(x, y);
        };
        match op.op.as_slice() {
            b"m" | b"l" => {
                let [x, y] = op.nums::<2>()?;
                add(x, y);
            }
            b"c" => {
                let [x1, y1, x2, y2, x3, y3] = op.nums::<6>()?;
                for (x, y) in [(x1, y1), (x2, y2), (x3, y3)] {
                    add(x, y);
                }
            }
            b"v" | b"y" => {
                let [x1, y1, x2, y2] = op.nums::<4>()?;
                for (x, y) in [(x1, y1), (x2, y2)] {
                    add(x, y);
                }
            }
            b"re" => {
                let [x, y, w, h] = op.nums::<4>()?;
                for (x, y) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                    add(x, y);
                }
            }
            _ => {}
        }
    }
    b.rect()
}

/// A path operator with its points moved by `local` (the transform of the path's own
/// coordinates). A rectangle becomes its four corners, for a transformed one is not
/// necessarily axis-aligned. `None` for an operator that is not a path operator or is malformed.
pub(crate) fn transform_path_op(op: &Op, local: &Matrix) -> Option<Vec<Op>> {
    let point = |x: f64, y: f64| {
        let (x, y) = local.apply(x, y);
        vec![Object::Real(x), Object::Real(y)]
    };
    Some(match op.op.as_slice() {
        b"m" | b"l" => {
            let [x, y] = op.nums::<2>()?;
            vec![Op::new(if op.is("m") { "m" } else { "l" }, point(x, y))]
        }
        b"c" => {
            let [x1, y1, x2, y2, x3, y3] = op.nums::<6>()?;
            let mut operands = point(x1, y1);
            operands.extend(point(x2, y2));
            operands.extend(point(x3, y3));
            vec![Op::new("c", operands)]
        }
        b"v" | b"y" => {
            let [x1, y1, x2, y2] = op.nums::<4>()?;
            let mut operands = point(x1, y1);
            operands.extend(point(x2, y2));
            vec![Op::new(if op.is("v") { "v" } else { "y" }, operands)]
        }
        b"re" => {
            let [x, y, w, h] = op.nums::<4>()?;
            vec![
                Op::new("m", point(x, y)),
                Op::new("l", point(x + w, y)),
                Op::new("l", point(x + w, y + h)),
                Op::new("l", point(x, y + h)),
                Op::new("h", vec![]),
            ]
        }
        b"h" => vec![Op::new("h", vec![])],
        _ => return None,
    })
}

/// Whether the clip set just before the `q … Q` scope that starts at `start` clips nothing but the `q … Q` scope that starts
/// else: no other content is painted after that scope in the saved state holding the clip.
/// Rewriting a clip shared with a badge, a label or a later icon would move or resize theirs.
fn clip_serves_only(ops: &[Op], start: usize) -> bool {
    let painting = |op: &Op| paint_operator(op.op.as_slice()) || matches!(op.op.as_slice(), b"Do" | b"sh" | b"BI" | b"Tj" | b"TJ" | b"'" | b"\"");
    // The graphic's own `Q`.
    let mut depth = 0usize;
    let mut after = None;
    for (i, op) in ops.iter().enumerate().skip(start) {
        match op.op.as_slice() {
            b"q" => depth += 1,
            b"Q" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    after = Some(i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(after) = after else { return false };
    // What is painted from there to the `Q` that closes the clip's saved state (or the end).
    let mut open = 0usize;
    for op in ops.iter().skip(after) {
        match op.op.as_slice() {
            b"q" => open += 1,
            b"Q" => match open.checked_sub(1) {
                Some(less) => open = less,
                None => return true,
            },
            _ if painting(op) => return false,
            _ => {}
        }
    }
    // The clip was set outside every saved state: it holds to the end of the page.
    true
}

/// A graphic's own clip: the path clipped just before its `q … Q` scope, when that box is tight
/// around the artwork. Pasted or exported artwork is often wrapped as `re W n q … Q` with the
/// same box as the artwork; moving or scaling only the paths would leave that clip behind, so
/// the object would be cut off, or vanish when moved out of it. A section or page clip is much
/// larger than the graphic and is left alone.
fn transformed_own_clip(ops: &[Op], start: usize, rect: [f64; 4], change: Matrix, ctms: &[Option<Matrix>]) -> Option<(usize, usize, Vec<Op>)> {
    if !ops.get(start).is_some_and(|op| op.is("q")) {
        return None;
    }
    if !ops.get(start.checked_sub(1)?).is_some_and(|op| op.is("n")) {
        return None;
    }
    let end = start.checked_sub(2)?;
    if !matches!(ops.get(end)?.op.as_slice(), b"W" | b"W*") {
        return None;
    }
    let mut first = end;
    while first > 0 && (path_operator(ops[first - 1].op.as_slice()) || ops[first - 1].is("h")) {
        first -= 1;
    }
    if first == end {
        return None;
    }
    if !clip_serves_only(ops, start) {
        return None;
    }
    let ctm = ctms.get(first)?.clone()?;
    let clip = path_bounds(&ops[first..end], &ctm)?;
    // The clip may be a little larger than the painted paths (a box with a margin), but not a
    // section or page clip shared with other content.
    if clip[0] > rect[0] + 0.5 || clip[1] > rect[1] + 0.5 || clip[2] < rect[2] - 0.5 || clip[3] < rect[3] - 0.5 {
        return None;
    }
    let tolerance = (0.25 * (rect[2] - rect[0]).min(rect[3] - rect[1])).max(2.0);
    if [rect[0] - clip[0], rect[1] - clip[1], clip[2] - rect[2], clip[3] - rect[3]].iter().any(|gap| *gap > tolerance) {
        return None;
    }
    let local = ctm.then(&change).then(&ctm.invert()?);
    if !local.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
        return None;
    }
    let mut out = Vec::with_capacity(end - first + 1);
    for op in &ops[first..end] {
        out.extend(transform_path_op(op, &local)?);
    }
    Some((first, end, out))
}

/// The parts of graphics a transform acts on.
#[derive(Default)]
struct Targets {
    /// Painted paths changed by a `cm` around them (operator ranges, local-to-user transforms).
    runs: Vec<(usize, usize, Matrix)>,
    /// Painted paths whose coordinates are rewritten instead, so the line width and dashes they
    /// are stroked with keep their size.
    direct: Vec<(usize, usize, Matrix)>,
    /// Whole `q … Q` scopes: start, end, the transform before them and their box.
    scopes: Vec<(usize, usize, Matrix, [f64; 4])>,
}

/// The change `change` conjugated into the coordinates of `matrix`, or an error when the transform
/// cannot be inverted, leaves the numeric range, or loses precision through the conjugation.
fn conjugated(matrix: &Matrix, change: &Matrix) -> Result<Matrix, EditError> {
    let inverse = matrix.invert().ok_or_else(|| EditError::Invalid("the graphic transform is degenerate".into()))?;
    let local = matrix.then(change).then(&inverse);
    if !local.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
        return Err(EditError::Invalid("the graphic transform is out of range".into()));
    }
    let applied = local.then(matrix);
    let expected = matrix.then(change);
    let scale = expected.0.iter().chain(change.0.iter()).chain(local.0.iter()).fold(1.0, |m, v| m.max(v.abs()));
    if applied.0.iter().zip(&expected.0).any(|(a, b)| !a.is_finite() || !b.is_finite() || (a - b).abs() > 1e-9 * scale) {
        return Err(EditError::Invalid("the graphic transform loses precision".into()));
    }
    Ok(local)
}

/// Apply the page-user-space affine `change` to `targets` from [`page_graphics`] as one content
/// rewrite. A run's first operator gains the change expressed in its own coordinates
/// (`local · change · local⁻¹`) and the operator after its paint gains its inverse: the newest
/// `cm` composes last, so the change acts on the run's rendering in user space, and the inverse
/// hands the graphics state back untouched — the page's own text, images, clips and neighbouring
/// artwork keep their place. Where one operator closes a scope, ends a run and opens the next
/// one, the closers come first and the openers last, so no change leaks into what follows.
fn transform_runs(doc: &mut Document, page: usize, targets: &Targets, change: Matrix) -> Result<(), EditError> {
    if change.0.iter().any(|v| !v.is_finite() || v.abs() > MAX_COORDINATE) {
        return Err(EditError::Invalid("the graphic transform is out of range".into()));
    }
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    let pieces = crate::text::joined(&all);
    let ops = pieces.parse().ops;
    // Full precision, as an image's own `cm` is written: rounding the operands to four decimals
    // would move a graphic with large local coordinates by more than the resize check allows.
    let cm = |m: Matrix| Op::new("cm", m.0.iter().copied().map(Object::Real).collect());
    // A whole graphics scope is transformed as one piece, `q cm <scope> Q`, the way an image's
    // own scope is: its clip paths and any nested state scale and move with the artwork instead
    // of cutting it off at its old box. A scope that already starts with a `cm` takes the change
    // into it, so repeated edits don't nest deeper. A clip set just outside that scope (some
    // producers wrap pasted artwork as `re W n q … Q`) is rewritten too.
    let mut replaces: BTreeMap<usize, Vec<Op>> = BTreeMap::new();
    let mut drops: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let mut scope_opens: BTreeMap<usize, Vec<Op>> = BTreeMap::new();
    let mut scope_closes: BTreeMap<usize, Vec<Op>> = BTreeMap::new();
    let ctms = if targets.scopes.is_empty() { Vec::new() } else { ctm_states(&ops) };
    for &(start, end, matrix, rect) in &targets.scopes {
        let local = conjugated(&matrix, &change)?;
        let leading = ops.get(start + 1).filter(|op| op.is("cm")).and_then(|op| op.nums::<6>());
        if let Some(old) = leading.filter(|m| m.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE)) {
            let folded = Matrix(old).then(&local);
            if folded.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
                replaces.insert(start + 1, vec![cm(folded)]);
            } else {
                return Err(EditError::Invalid("the graphic transform is out of range".into()));
            }
        } else {
            let open = scope_opens.entry(start).or_default();
            open.push(Op::new("q", vec![]));
            open.push(cm(local));
            scope_closes.entry(end).or_default().push(Op::new("Q", vec![]));
        }
        if let Some((first, clip_end, path)) = transformed_own_clip(&ops, start, rect, change, &ctms) {
            replaces.insert(first, path);
            drops.extend(first + 1..clip_end);
        }
    }
    // Each run in its own coordinates: open at its start, close after its paint.
    let mut prepared = Vec::with_capacity(targets.runs.len());
    for &(start, end, local) in &targets.runs {
        if end > ops.len() || start >= end || !local.0.iter().all(|v| v.is_finite()) {
            return Err(EditError::Invalid("the graphic operation could not be located".into()));
        }
        let open = conjugated(&local, &change)?;
        let close = open.invert().ok_or_else(|| EditError::Invalid("the graphic transform is degenerate".into()))?;
        // Fold into a matching `cm` pair an earlier move put directly around this run, so
        // repeated nudges reuse the pair instead of adding operators each time.
        let old_open = start.checked_sub(1).and_then(|i| ops.get(i)).filter(|op| op.is("cm")).and_then(|op| op.nums::<6>()).map(Matrix);
        let old_close = ops.get(end).filter(|op| op.is("cm")).and_then(|op| op.nums::<6>()).map(Matrix);
        if let (Some(old_open), Some(old_close)) = (old_open, old_close)
            && old_open.invert() == Some(old_close)
            && !replaces.contains_key(&(start - 1))
            && !replaces.contains_key(&end)
            && let Some(folded_open) = Some(open.then(&old_open)).filter(|m| m.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE))
            && let Some(folded_close) = folded_open.invert().filter(|m| m.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE))
        {
            replaces.insert(start - 1, vec![cm(folded_open)]);
            replaces.insert(end, vec![cm(folded_close)]);
            continue;
        }
        prepared.push((start, end, open, close));
    }
    let mut opens: BTreeMap<usize, Vec<Matrix>> = BTreeMap::new();
    let mut closes: BTreeMap<usize, Vec<Matrix>> = BTreeMap::new();
    for (start, end, open, close) in prepared {
        opens.entry(start).or_default().push(open);
        closes.entry(end).or_default().push(close);
    }
    // Where one run's close meets the next run's open of the same transform, the pair is
    // `open⁻¹` then `open`: together they change nothing, so neither is written and an icon's
    // separate bars keep one compact pair of `cm`s.
    let mut inserts: BTreeMap<usize, Vec<Matrix>> = BTreeMap::new();
    for (i, open) in opens {
        let mut close = closes.remove(&i).unwrap_or_default();
        if let ([was_open], [next]) = (close.as_slice(), open.as_slice())
            && was_open.invert() == Some(*next)
        {
            continue;
        }
        close.extend(open);
        inserts.insert(i, close);
    }
    inserts.extend(closes);
    // Paths whose coordinates change: the path operators are replaced, the paint stays.
    for &(start, end, local) in &targets.direct {
        if end > ops.len() || start >= end {
            return Err(EditError::Invalid("the graphic operation could not be located".into()));
        }
        let moved = conjugated(&local, &change)?;
        for (i, op) in ops.iter().enumerate().take(end).skip(start) {
            if path_operator(op.op.as_slice()) {
                replaces.insert(i, transform_path_op(op, &moved).ok_or_else(|| EditError::Invalid("the graphic path is malformed".into()))?);
            }
        }
    }
    let mut data = crate::text::splice(&pieces, &ops, |i| {
        // Scopes end, runs end, runs start, scopes start: the order the content nests in.
        let mut out = scope_closes.remove(&i).unwrap_or_default();
        out.extend(inserts.remove(&i).unwrap_or_default().into_iter().map(cm));
        out.extend(scope_opens.remove(&i).unwrap_or_default());
        let replaced = replaces.remove(&i);
        let keep = replaced.is_none() && !drops.contains(&i);
        out.extend(replaced.unwrap_or_default());
        (out, keep)
    });
    // What closes at the end of the content has no operator after it to hang on: it goes last.
    let mut tail = scope_closes.remove(&ops.len()).unwrap_or_default();
    tail.extend(inserts.remove(&ops.len()).unwrap_or_default().into_iter().map(cm));
    if !tail.is_empty()
        && let Some(last) = data.last_mut()
    {
        last.push(b'\n');
        last.extend(serialize_ops(&tail));
    }
    let contents = crate::text::rewritten_contents(doc, &all, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

pub(crate) fn translate_graphics_with_layers(
    doc: &mut Document,
    page: usize,
    indexes: &[usize],
    offset: [f64; 2],
    layers: &[(ObjRef, bool)],
) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    if !offset.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
        return Err(EditError::Invalid("the object move is out of range".into()));
    }
    let graphics = page_graphics_with_layers(doc, page, layers)?;
    let mut targets = Targets::default();
    // The page is parsed at most once, when the first path in a shared scope needs it, not once
    // per selected path.
    let mut ops: Option<Vec<Op>> = None;
    for index in indexes {
        let graphic =
            graphics.get(*index).ok_or_else(|| EditError::Invalid(format!("page {} has no graphic {}", page + 1, index.saturating_add(1))))?;
        if graphic.whole_scope {
            targets.scopes.push((graphic.start, graphic.end, graphic.matrix, graphic.rect));
        } else {
            if ops.is_none() {
                ops = Some(page_ops(doc, page)?);
            }
            if sets_clip(ops.as_deref().unwrap_or_default(), graphic.start, graphic.end) {
                return Err(EditError::Invalid("a graphic that also clips the content after it can't be moved".into()));
            }
            targets.runs.extend_from_slice(&graphic.runs);
        }
    }
    transform_runs(doc, page, &targets, Matrix::translate(offset[0], offset[1]))
}

/// The page's operators.
fn page_ops(doc: &Document, page: usize) -> Result<Vec<Op>, EditError> {
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    Ok(crate::text::joined(&all).parse().ops)
}

/// Whether any path of `graphic` is stroked, including members that do not paint visibly.
fn stroked(ops: &[Op], graphic: &PageGraphic) -> bool {
    graphic
        .members
        .iter()
        .any(|(_, end, _)| ops.get(end.saturating_sub(1)).is_some_and(|op| matches!(op.op.as_slice(), b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*")))
}

/// Whether the operators `start..end` set a clip.
fn sets_clip(ops: &[Op], start: usize, end: usize) -> bool {
    ops.get(start..end).unwrap_or_default().iter().any(|op| op.is("W") || op.is("W*"))
}

/// A dashed stroke run kept for fitting a resize against its painted dash extent.
struct DashedRunGeometry {
    segs: Vec<Seg>,
    dash: Arc<[f64]>,
    phase: f64,
    closed: bool,
    reach: [f64; 2],
    matrix: Matrix,
}

fn transform_seg(seg: &Seg, sx: f64, sy: f64, tx: f64, ty: f64) -> Seg {
    let point = |p: P| (sx * p.0 + tx, sy * p.1 + ty);
    match *seg {
        Seg::Move(a) => Seg::Move(point(a)),
        Seg::Line(a) => Seg::Line(point(a)),
        Seg::Curve(a, b, c) => Seg::Curve(point(a), point(b), point(c)),
        Seg::Close => Seg::Close,
    }
}

/// The page-space segments and painting state of each visible dashed run of `graphic`.
fn dashed_run_geometries(ops: &[Op], graphic: &PageGraphic) -> Result<Vec<Option<DashedRunGeometry>>, EditError> {
    let invalid = || EditError::Invalid("a dashed stroke on this page can't be measured".into());
    let mut out = Vec::with_capacity(graphic.run_dashes.len());
    for (i, dash) in graphic.run_dashes.iter().enumerate() {
        let Some((dash, phase, reach)) = dash else {
            out.push(None);
            continue;
        };
        let Some((start, end, matrix)) = graphic.runs.get(i).copied() else { return Err(invalid()) };
        let range = ops.get(start..end).ok_or_else(invalid)?;
        let mut path = PathSegs::default();
        for op in range {
            let keyword = op.op.as_slice();
            if matches!(keyword, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re") {
                path.record(op, keyword, &matrix);
            }
        }
        if path.bad {
            return Err(invalid());
        }
        let closed = range.last().is_some_and(|op| matches!(op.op.as_slice(), b"s" | b"b" | b"b*"));
        out.push(Some(DashedRunGeometry { segs: path.segs, dash: dash.clone(), phase: *phase, closed, reach: *reach, matrix }));
    }
    Ok(out)
}

/// The union of the visible runs' painted boxes under the affine transform `(sx, sy, tx, ty)`,
/// evaluating each dashed run's real painted dash extent.
fn transformed_dashed_bounds(
    runs: &[Option<DashedRunGeometry>],
    boxes: &[([f64; 4], [f64; 4])],
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
    work: &std::cell::Cell<usize>,
) -> Result<Option<[f64; 4]>, EditError> {
    let mut out: Option<[f64; 4]> = None;
    for (i, run) in runs.iter().enumerate() {
        let b = if let Some(run) = run {
            let segs: Vec<Seg> = run.segs.iter().map(|seg| transform_seg(seg, sx, sy, tx, ty)).collect();
            let mut local = work.get();
            let measured = dashed_stroke_bounds(&segs, &run.dash, run.phase, run.closed, run.reach, &run.matrix, &mut local);
            work.set(local);
            if local > MAX_CLIP_WORK {
                return Err(EditError::Invalid("a dashed stroke on this page can't be measured".into()));
            }
            match measured {
                Some(Some(bounds)) => bounds,
                Some(None) => continue,
                None => return Err(EditError::Invalid("a dashed stroke on this page can't be measured".into())),
            }
        } else {
            let Some((path, painted)) = boxes.get(i).copied() else {
                return Err(EditError::Invalid("a dashed stroke on this page can't be measured".into()));
            };
            let (rlo, rhi) = ([path[0] - painted[0], path[1] - painted[1]], [painted[2] - path[2], painted[3] - path[3]]);
            [sx * path[0] + tx + rlo[0], sy * path[1] + ty + rlo[1], sx * path[2] + tx + rhi[0], sy * path[3] + ty + rhi[1]]
        };
        out = Some(match out {
            Some(old) => union(old, b),
            None => b,
        });
    }
    Ok(out)
}

/// Solve one axis' scale so the painted dashed extent (with no translation) equals `target`.
fn fit_dashed_scale(mut extent: impl FnMut(f64) -> Result<f64, EditError>, target: f64, guess: f64) -> Result<f64, EditError> {
    let tol = 1e-6 * target.max(1.0);
    let at_guess = extent(guess)?;
    if (at_guess - target).abs() <= tol {
        return Ok(guess);
    }
    let mut hi = guess.max(1e-6);
    let mut hi_width = at_guess;
    let mut tries = 0usize;
    while hi_width < target - tol {
        if tries >= 80 || hi >= MAX_COORDINATE {
            return Err(EditError::Invalid("the graphic resize is out of range".into()));
        }
        hi = (hi * 2.0).min(MAX_COORDINATE);
        hi_width = extent(hi)?;
        tries += 1;
    }
    let mut lo = 0.0;
    for _ in 0..100 {
        let mid = (lo + hi) / 2.0;
        let w = extent(mid)?;
        if w < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let scale = (lo + hi) / 2.0;
    let got = extent(scale)?;
    if (got - target).abs() <= 1e-4 * target.max(1.0) {
        Ok(scale)
    } else {
        Err(EditError::Invalid("the dashed graphic can't reach the requested box".into()))
    }
}

/// Resize graphic `index` (from [`page_graphics`]) so its box becomes `rect` (user space): the
/// paths are scaled and moved to fill `rect`, so a point keeps its relative position inside the
/// box. Stroke widths, dashes and colours keep their size; only the drawn geometry scales. A graphic that is stroked has its path coordinates
/// rewritten (a `cm` around a stroke would scale its width, unevenly when the box changes shape),
/// which a clip inside it can't follow, so that case is refused. A box entirely off the page is
/// refused, and so is one that a fixed clip keeps the graphic from filling. A box partly off the
/// page is accepted, and the graphic is listed cut to the page. Where the crop box cuts the
/// graphic, its whole painted box is what scales. One content rewrite, one undo step in the caller.
pub fn resize_graphic(doc: &mut Document, page: usize, index: usize, rect: [f64; 4]) -> Result<(), EditError> {
    resize_graphic_with_layers(doc, page, index, rect, &[])
}

/// [`resize_graphic`] resolving the index and validating the result with the same layer visibility.
pub fn resize_graphic_with_layers(doc: &mut Document, page: usize, index: usize, rect: [f64; 4], layers: &[(ObjRef, bool)]) -> Result<(), EditError> {
    if !rect.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) || rect[2] <= rect[0] || rect[3] <= rect[1] {
        return Err(EditError::Invalid("the graphic rectangle must be finite with positive width and height".into()));
    }
    let graphics = page_graphics_with_layers(doc, page, layers)?;
    let graphic = graphics.get(index).ok_or_else(|| EditError::Invalid(format!("page {} has no graphic {}", page + 1, index.saturating_add(1))))?;
    let crop = page_of(doc, page)?.crop(doc);
    // A non-rectangular clip cuts the graphic to a region the scan knows only as "still visible",
    // not as bounds, so a resize cannot be checked against what the page will list.
    if graphic.outline {
        return Err(EditError::Invalid("a clip on this page limits the graphic's visible box, so it can't be resized".into()));
    }
    // The part of the requested box that lies on the page is what the page will list.
    let Some(expected) = intersection(rect, crop) else {
        return Err(EditError::Invalid("the resized graphic would be entirely off the page".into()));
    };
    if (0..4).all(|i| (rect[i] - graphic.rect[i]).abs() <= 1e-9) {
        return Err(EditError::Invalid("the graphic already has this size and place".into()));
    }
    let ops = page_ops(doc, page)?;
    let is_stroked = stroked(&ops, graphic);
    // Scaling the stroke-expanded box would shrink the path by the line's reach; a stroke keeps
    // its width, so its coordinates scale from the path's own box. A stroke need not reach equally
    // on either side, and after the rewrite a different run can determine an outer edge, so each
    // run's own reach is fitted instead of one aggregate value.
    let (sx, sy, change) = if is_stroked {
        let (x0, y0) = (graphic.path_rect[0], graphic.path_rect[1]);
        let (fit_sx, left) = fit_stroke_extent(&graphic.run_boxes, 0, 2, x0, rect[0], rect[2] - rect[0])?;
        let (fit_sy, bottom) = fit_stroke_extent(&graphic.run_boxes, 1, 3, y0, rect[1], rect[3] - rect[1])?;
        let fast = Matrix([fit_sx, 0.0, 0.0, fit_sy, left - fit_sx * x0, bottom - fit_sy * y0]);
        if graphic.run_dashes.iter().any(Option::is_some) {
            let dashed = dashed_run_geometries(&ops, graphic)?;
            let work = std::cell::Cell::new(0usize);
            let bounds_at = |sx: f64, sy: f64, tx: f64, ty: f64| transformed_dashed_bounds(&dashed, &graphic.run_boxes, sx, sy, tx, ty, &work);
            let (mut sx, mut sy) = (fit_sx, fit_sy);
            let (target_w, target_h) = (rect[2] - rect[0], rect[3] - rect[1]);
            let mut fitted = (sx, sy, fast);
            for _ in 0..4 {
                let current = bounds_at(sx, sy, 0.0, 0.0)?;
                let width = current.map_or(0.0, |b| b[2] - b[0]);
                if (width - target_w).abs() > 1e-6 * target_w.max(1.0) {
                    let mut eval = |s: f64| Ok(bounds_at(s, sy, 0.0, 0.0)?.map_or(0.0, |b| b[2] - b[0]));
                    sx = fit_dashed_scale(&mut eval, target_w, sx)?;
                }
                let current = bounds_at(sx, sy, 0.0, 0.0)?;
                let height = current.map_or(0.0, |b| b[3] - b[1]);
                if (height - target_h).abs() > 1e-6 * target_h.max(1.0) {
                    let mut eval = |s: f64| Ok(bounds_at(sx, s, 0.0, 0.0)?.map_or(0.0, |b| b[3] - b[1]));
                    sy = fit_dashed_scale(&mut eval, target_h, sy)?;
                }
                let Some(b) = bounds_at(sx, sy, 0.0, 0.0)? else {
                    return Err(EditError::Invalid("a dashed stroke on this page can't be measured".into()));
                };
                fitted = (sx, sy, Matrix([sx, 0.0, 0.0, sy, rect[0] - b[0], rect[1] - b[1]]));
                if (b[2] - b[0] - target_w).abs() <= 1e-4 * target_w.max(1.0) && (b[3] - b[1] - target_h).abs() <= 1e-4 * target_h.max(1.0) {
                    break;
                }
            }
            fitted
        } else {
            (fit_sx, fit_sy, fast)
        }
    } else {
        // The transform moves the whole painted geometry, not the part fixed boundaries show:
        // where the crop or a clip that stays put cuts the graphic, fit its painted edge. A clip
        // that moves with the artwork, like the scope's own clip, keeps using its visible edge.
        let ctms = ctm_states(&ops);
        let moving_clip = graphic.whole_scope
            && (graphic.own_clip || transformed_own_clip(&ops, graphic.start, graphic.rect, Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), &ctms).is_some());
        let mut fit = graphic.rect;
        if !moving_clip {
            for i in 0..4 {
                for boundary in [crop, graphic.clip] {
                    let beyond = if i < 2 { graphic.painted_rect[i] < boundary[i] } else { graphic.painted_rect[i] > boundary[i] };
                    if graphic.rect[i] == boundary[i] && beyond {
                        fit[i] = graphic.painted_rect[i];
                    }
                }
            }
        }
        let [x0, y0, x1, y1] = fit;
        let (sx, sy) = ((rect[2] - rect[0]) / (x1 - x0), (rect[3] - rect[1]) / (y1 - y0));
        (sx, sy, Matrix([sx, 0.0, 0.0, sy, rect[0] - sx * x0, rect[1] - sy * y0]))
    };
    if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 || sx.abs() > MAX_COORDINATE || sy.abs() > MAX_COORDINATE {
        return Err(EditError::Invalid("the graphic resize is out of range".into()));
    }
    if sx == 1.0 && sy == 1.0 && change.0[4] == 0.0 && change.0[5] == 0.0 {
        return Err(EditError::Invalid("the graphic already has this size and place".into()));
    }
    let mut work = doc.clone();
    let mut targets = Targets::default();
    if is_stroked {
        if sets_clip(&ops, graphic.start, graphic.end) {
            return Err(EditError::Invalid("a stroked graphic with a clip of its own can't be resized without changing its line widths".into()));
        }
        // A fixed clip set before the graphic stays unchanged: allow the rewrite when the
        // requested result fits inside it, and refuse when the clip would cut it short.
        let inside = |clip: [f64; 4], rect: [f64; 4]| {
            rect[0] >= clip[0] - 1e-9 && rect[1] >= clip[1] - 1e-9 && rect[2] <= clip[2] + 1e-9 && rect[3] <= clip[3] + 1e-9
        };
        if graphic.clip != crop && !inside(graphic.clip, expected) {
            return Err(EditError::Invalid("a stroked graphic inside a clip can't be resized without changing the clip".into()));
        }
        targets.direct = graphic.members.clone();
    } else if graphic.whole_scope {
        targets.scopes.push((graphic.start, graphic.end, graphic.matrix, graphic.rect));
    } else {
        if sets_clip(&ops, graphic.start, graphic.end) {
            return Err(EditError::Invalid("a graphic that also clips the content after it can't be resized".into()));
        }
        targets.runs = graphic.runs.clone();
    }
    transform_runs(&mut work, page, &targets, change)?;
    // A resize that leaves geometry the object inventory cannot use is refused before swapping.
    let inventory = crate::object_inventory_with_layers(&work, page, layers)?;
    if inventory.graphics_omitted {
        return Err(EditError::Invalid("the resized graphic can't be listed with the page's objects".into()));
    }
    // The edited graphic must still be the one listed, by identity: the rewrite keeps every
    // graphic's order, so it is still at `index` unless it split, merged or left the page, and
    // then the count differs. A resize that does that is refused, not matched to another graphic.
    let after = page_graphics_with_layers(&work, page, layers)?;
    let Some(result) = after.get(index).filter(|_| after.len() == graphics.len()) else {
        return Err(EditError::Invalid("the resized graphic can no longer be listed as one object".into()));
    };
    // Only rounding separates the result from the request; a clip or the page edge it can't move
    // cuts it short. A fixed clip that shortens a requested edge is refused even within tolerance.
    let clipped_short = graphic.clip != crop
        && (0..4).any(|i| {
            if i < 2 {
                expected[i] < graphic.clip[i] - 1e-9 && result.rect[i] > expected[i] + 1e-9
            } else {
                expected[i] > graphic.clip[i] + 1e-9 && result.rect[i] < expected[i] - 1e-9
            }
        });
    if clipped_short || !(0..4).all(|i| (result.rect[i] - expected[i]).abs() <= 0.01) {
        return Err(EditError::Invalid("a clip keeps the resized graphic from having the requested box".into()));
    }
    *doc = work;
    Ok(())
}
