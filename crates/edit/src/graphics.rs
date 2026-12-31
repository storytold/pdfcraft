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

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use pdfcraft_content::{Matrix, Op, Pieces, serialize_ops};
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
/// The tighter flattening tolerance used for bounds that visibility scanning and resize fitting
/// rely on, so a flattened chord cannot set an inner edge of the painted extent.
const BOUNDS_CURVE_TOLERANCE: f64 = 1e-5;
/// The coarsest curve flattening whose fill bounds may stand for the finest when that one is too
/// costly to evaluate: the box is then off by well under a thousandth of a point.
const SETTLED_CURVE_TOLERANCE: f64 = 4e-4;
/// The difference between two boxes that is only floating-point rounding, in page points.
const EXACT_REACH: f64 = 1e-6;
/// The most pieces one curve may be split into: a bound on hostile input, far past
/// [`CURVE_TOLERANCE`] for any curve inside [`MAX_COORDINATE`].
const MAX_CURVE_DEPTH: u32 = 20;
/// The most edges the non-rectangular clips in effect hold together: a memory bound. Flattened
/// to [`CURVE_TOLERANCE`] it still leaves room for a detailed outline.
const MAX_CLIP_EDGES: usize = 100_000;
/// The most edge tests one page's graphics may need to find what its clips hide. Without it,
/// graphics times clip edges is quadratic on hostile input.
const MAX_CLIP_WORK: usize = 20_000_000;
/// The height, in points, below which a band between two edge heights is float rounding.
const MIN_BAND_HEIGHT: f64 = 1e-9;
/// The most dash entries the renderer keeps; a longer array strokes solid (`MAX_DASH_ENTRIES` in
/// the pinned renderer).
const RENDER_DASH_ENTRIES: usize = 256;
/// The most dash entries one page's graphics scan retains across all ExtGState aliases.
const MAX_DASH_ENTRIES: usize = 100_000;
/// The most clip history records one page's graphics scan copies into its visible runs.
const MAX_RETAINED_CLIP_RECORDS: usize = 1_000_000;
/// A path is listed when its box comes this close to a clip's outline: a flattened curve's chord
/// lies inside the arc, so the test errs toward listing.
const CLIP_SLACK: f64 = 0.5;

/// A dashed stroke: its dash pattern, phase, stroke reach, line cap and paint-time transform.
type DashedRun = (Arc<[f64]>, f64, [f64; 2], u8, Matrix);

/// The box a fill paints, if any, and the polygons it was worked out from.
type FillBounds = (Option<[f64; 4]>, Vec<Vec<P>>);

/// Stroke state of one painted path, kept so a resize can redraw its miter tips at each scale.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StrokeRun {
    width: f64,
    join: u8,
    limit: f64,
    closed: bool,
    reach: [f64; 2],
}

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
    /// Whether each member actually stroked when painted, with the alpha and operator in force.
    member_strokes: Vec<bool>,
    /// Each run's path box and stroke-expanded painted box, in the same order as `runs`: a
    /// resize fits every run's own reach, so the run that determines an outer edge can change.
    run_boxes: Vec<([f64; 4], [f64; 4])>,
    /// Each run's visible box, limited by its clip and the page crop, in the same order as `runs`.
    run_visible: Vec<[f64; 4]>,
    /// Each run's rectangular clip in force where it is painted, aligned with `run_boxes`.
    run_clips: Vec<[f64; 4]>,
    /// Each run's stroke state, aligned with `run_boxes`.
    run_strokes: Vec<Option<StrokeRun>>,
    /// Each run's dash pattern, phase, stroke reach and paint-time transform, when it paints a
    /// dashed stroke only.
    run_dashes: Vec<Option<DashedRun>>,
    /// Each run's dash state for paint queries, kept also when the run fills and strokes: the
    /// resize fitter tells stroke-only bounds from combined fill-and-stroke bounds by `run_dashes`.
    paint_dashes: Vec<Option<DashedRun>>,
    /// Each run's effective fill and stroke paint, aligned with `run_boxes`.
    run_fills: Vec<bool>,
    run_stroke_paints: Vec<bool>,
    /// Each dashed stroke-only run's actual painted extent before clipping, aligned with `run_boxes`.
    run_dashed_painted: Vec<Option<[f64; 4]>>,
    /// Each run's clip shape chain head in `clip_shapes`, aligned with `run_boxes`.
    run_clip_heads: Vec<Option<usize>>,
    /// The page's non-rectangular clip shapes, indexed by `run_clip_heads`.
    clip_shapes: Arc<Vec<ClipShape>>,
    /// The transform in effect just before `start`, so a whole scope can be wrapped by a `cm`
    /// that acts in page user space (as an image's own scope is transformed).
    matrix: Matrix,
    /// A non-rectangular clip is in effect, so `rect` is not the visible region's bounds.
    outline: bool,
    /// The clip was set inside this graphic's own scope, so it moves with the graphic.
    own_clip: bool,
    /// A fill or stroke selects a pattern with `scn`/`SCN`.
    patterned: bool,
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
    /// The painted boxes of the paths this graphic groups, in page space.
    pub(crate) fn member_rects(&self) -> Vec<[f64; 4]> {
        self.run_boxes.iter().map(|(_, painted)| *painted).collect()
    }

    /// Whether every non-rectangular clip over this graphic's paths holds all of `area`.
    fn clips_hold(&self, area: [f64; 4]) -> bool {
        // Edges along the box's own sides do not cut it.
        let inner = [area[0] + CLIP_SLACK, area[1] + CLIP_SLACK, area[2] - CLIP_SLACK, area[3] - CLIP_SLACK];
        if inner[0] > inner[2] || inner[1] > inner[3] {
            return false;
        }
        let centre = ((inner[0] + inner[2]) / 2.0, (inner[1] + inner[3]) / 2.0);
        let mut work = 0;
        self.run_clip_heads.iter().all(|head| {
            let mut at = *head;
            while let Some(shape) = at.and_then(|i| self.clip_shapes.get(i)) {
                if work > MAX_CLIP_WORK || !shape.contains(centre, &mut work) || shape.edges.iter().any(|e| segment_meets_box(*e, inner)) {
                    return false;
                }
                at = shape.parent;
            }
            true
        })
    }

    /// The operator ranges that draw this graphic: its whole scope, or each path it groups.
    pub(crate) fn op_ranges(&self) -> Vec<std::ops::Range<usize>> {
        if self.whole_scope {
            std::iter::once(self.start..self.end).collect()
        } else {
            self.runs.iter().map(|(start, end, _)| *start..*end).collect()
        }
    }

    /// The boxes a resize fits: each painted member limited by a clip that moves with the
    /// graphic, while a fixed crop or clip still keeps the full painted bounds.
    pub(crate) fn resize_rects(&self) -> Vec<[f64; 4]> {
        self.run_boxes
            .iter()
            .enumerate()
            .filter_map(|(i, (_, painted))| {
                let painted = self.run_dashed_painted.get(i).copied().flatten().unwrap_or(*painted);
                match self.moving_clip {
                    Some(moving) => intersection(painted, moving),
                    None => Some(painted),
                }
            })
            .collect()
    }

    /// The visible boxes of the paths this graphic groups, limited by their clips and the crop.
    pub(crate) fn visible_member_rects(&self) -> Vec<[f64; 4]> {
        self.run_visible.clone()
    }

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
    /// The transform in effect when the path is painted; dash lengths use this frame.
    dash_matrix: Matrix,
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
    /// The dash pattern and phase of any stroked path, whether or not it also fills.
    paint_dash: Option<(Arc<[f64]>, f64)>,
    /// The fill or stroke names a pattern, whose phase does not follow a moved transform.
    patterned: bool,
    /// The page-space stroke reach on each axis.
    reach: [f64; 2],
    /// The line cap in force when this path is painted.
    cap: u8,
    /// Stroke state when this path strokes, for a resize that refits its miter geometry.
    stroke: Option<StrokeRun>,
    /// Effective fill and stroke paint: alpha and colour space already applied.
    fills: bool,
    strokes: bool,
    /// The actual painted dashed extent before clipping, when this is a dashed stroke only.
    dashed_painted: Option<[f64; 4]>,
    /// The non-rectangular clip shape chain head in effect where the path is painted.
    clip_shape: Option<usize>,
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
    line_cap: u8,
    line_join: u8,
    miter_limit: f64,
    fill_alpha: f64,
    stroke_alpha: f64,
    fill_space_paints: bool,
    stroke_space_paints: bool,
    fill_pattern: bool,
    stroke_pattern: bool,
    dash: Arc<[f64]>,
    dash_phase: f64,
    /// The newest non-rectangular clip in effect.
    shape_head: Option<usize>,
    text_mode: i32,
    text_clip: bool,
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
    /// Exact bounds of the recorded path, including cubic curve extrema rather than control points.
    fn bounds(&self) -> Bounds {
        let mut b = Bounds::new();
        let mut current: Option<P> = None;
        let mut start: Option<P> = None;
        let mut pending_start: Option<P> = None;
        let mut drawn = false;
        let cubic_at = |p0: P, p1: P, p2: P, p3: P, t: f64| -> P {
            let u = 1.0 - t;
            let (x, y) = (
                u * u * u * p0.0 + 3.0 * u * u * t * p1.0 + 3.0 * u * t * t * p2.0 + t * t * t * p3.0,
                u * u * u * p0.1 + 3.0 * u * u * t * p1.1 + 3.0 * u * t * t * p2.1 + t * t * t * p3.1,
            );
            (x, y)
        };
        let cubic_extrema = |p0: f64, p1: f64, p2: f64, p3: f64, out: &mut Vec<f64>| {
            let a = 3.0 * (-p0 + 3.0 * p1 - 3.0 * p2 + p3);
            let b = 6.0 * (p0 - 2.0 * p1 + p2);
            let c = 3.0 * (p1 - p0);
            if a.abs() <= 1e-12 {
                if b.abs() > 1e-12 {
                    let t = -c / b;
                    if t > 0.0 && t < 1.0 {
                        out.push(t);
                    }
                }
            } else {
                let disc = b * b - 4.0 * a * c;
                if disc >= 0.0 {
                    let root = disc.sqrt();
                    let q = -0.5 * (b + root.copysign(b));
                    if q == 0.0 {
                        let t = -b / (2.0 * a);
                        if t > 0.0 && t < 1.0 {
                            out.push(t);
                        }
                    } else {
                        for t in [q / a, c / q] {
                            if t > 0.0 && t < 1.0 {
                                out.push(t);
                            }
                        }
                    }
                }
            }
        };
        for seg in &self.segs {
            match *seg {
                Seg::Move(p) => {
                    pending_start = Some(p);
                    current = Some(p);
                    start = Some(p);
                    drawn = false;
                }
                Seg::Line(p) => {
                    if !drawn {
                        if let Some(s) = pending_start.take() {
                            b.add(s.0, s.1);
                        }
                        drawn = true;
                    }
                    b.add(p.0, p.1);
                    current = Some(p);
                }
                Seg::Curve(p1, p2, p3) => {
                    let p0 = current.unwrap_or(p1);
                    if !drawn {
                        if let Some(s) = pending_start.take() {
                            b.add(s.0, s.1);
                        }
                        drawn = true;
                    }
                    b.add(p0.0, p0.1);
                    b.add(p3.0, p3.1);
                    let mut ts = Vec::new();
                    cubic_extrema(p0.0, p1.0, p2.0, p3.0, &mut ts);
                    cubic_extrema(p0.1, p1.1, p2.1, p3.1, &mut ts);
                    for t in ts {
                        let p = cubic_at(p0, p1, p2, p3, t);
                        b.add(p.0, p.1);
                    }
                    current = Some(p3);
                }
                Seg::Close => {
                    current = start;
                    pending_start = start;
                    drawn = false;
                }
            }
        }
        b
    }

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
                flatten_curve(from, p1, p2, p3, &mut poly, points, tolerance)?;
            }
            Seg::Close => flush(&mut out, &mut poly),
        }
    }
    flush(&mut out, &mut poly);
    Some(out)
}

/// Add the points of a cubic Bézier from `p0` through `p1` and `p2` to `p3`, subdividing until every
/// chord lies within `tolerance` of the curve in page space. `None` past
/// [`MAX_PATH_POINTS`] points or [`MAX_CURVE_DEPTH`].
fn flatten_curve(p0: P, p1: P, p2: P, p3: P, out: &mut Vec<P>, points: &mut usize, tolerance: f64) -> Option<()> {
    CurveFlattener { out, points, tolerance }.flatten(p0, p1, p2, p3, 0)
}

/// The output and limits of a [`flatten_curve`] run.
struct CurveFlattener<'a> {
    out: &'a mut Vec<P>,
    points: &'a mut usize,
    tolerance: f64,
}

impl CurveFlattener<'_> {
    /// Add the points of the cubic from `p0` through `p1` and `p2` to `p3`, `depth` levels deep.
    fn flatten(&mut self, p0: P, p1: P, p2: P, p3: P, depth: u32) -> Option<()> {
        // The distance of each control point from the chord segment bounds the curve's own
        // distance, including overshoot past either end of the chord.
        let (dx, dy) = (p3.0 - p0.0, p3.1 - p0.1);
        let length_sq = dx * dx + dy * dy;
        let off = |p: P| {
            let (px, py) = (p.0 - p0.0, p.1 - p0.1);
            let t = if length_sq == 0.0 { 0.0 } else { ((px * dx + py * dy) / length_sq).clamp(0.0, 1.0) };
            (px - t * dx).hypot(py - t * dy)
        };
        let flat = off(p1).max(off(p2)) <= self.tolerance;
        if flat {
            if *self.points > MAX_PATH_POINTS {
                return None;
            }
            *self.points += 1;
            self.out.push(p3);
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
        self.flatten(p0, ab, abc, centre, depth + 1)?;
        self.flatten(centre, bcd, cd, p3, depth + 1)
    }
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
#[derive(Clone, Debug, PartialEq)]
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
    crossing_heights(&mut all_edges, rect, &mut ys, work)?;
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup();
    let mut sweeps: Vec<EdgeSweep> = shapes.iter().map(|shape| EdgeSweep::new(shape.edges)).collect();
    for band in ys.windows(2) {
        let (lo, hi) = (band[0], band[1]);
        if hi <= lo {
            continue;
        }
        let y = (lo + hi) / 2.0;
        let mut common = vec![(rect[0], rect[2])];
        for (shape, sweep) in shapes.iter().zip(&mut sweeps) {
            let intervals = scanline_inside(sweep.at(shape.edges, y), shape.even_odd, y, rect, work)?;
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

/// Whether the closed polygon `poly` is verified to be simple: no two edges touch except
/// neighbours at their shared vertex, and no neighbour doubles back. Winding cancellation needs a
/// crossing or retraced contour, so a simple polygon's fill is exactly its box. `false` when the
/// check would take more than `MAX_SIMPLE_CHECK` edge pairs.
fn polygon_is_simple(poly: &[P]) -> bool {
    const MAX_SIMPLE_CHECK: usize = 4_000_000;
    // A closed path repeats its first point (and `h` after a line back to it repeats it twice):
    // the empty edges that leaves would read as two edges touching.
    let mut poly = poly.to_vec();
    poly.dedup();
    if poly.len() > 1 && poly.first() == poly.last() {
        poly.pop();
    }
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let edge = |i: usize| (poly[i], poly[(i + 1) % n]);
    let cross = |o: P, a: P, b: P| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    for i in 0..n {
        let (a, b) = edge(i);
        let (_, c) = edge((i + 1) % n);
        // A neighbour that continues back along the edge retraces it.
        if cross(a, b, c) == 0.0 && (b.0 - a.0) * (c.0 - b.0) + (b.1 - a.1) * (c.1 - b.1) < 0.0 {
            return false;
        }
    }
    let mut checked = 0usize;
    for i in 0..n {
        let (a, b) = edge(i);
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            checked += 1;
            if checked > MAX_SIMPLE_CHECK {
                return false;
            }
            let (c, d) = edge(j);
            if a.0.max(b.0) < c.0.min(d.0) || c.0.max(d.0) < a.0.min(b.0) || a.1.max(b.1) < c.1.min(d.1) || c.1.max(d.1) < a.1.min(b.1) {
                continue;
            }
            let (d1, d2, d3, d4) = (cross(a, b, c), cross(a, b, d), cross(c, d, a), cross(c, d, b));
            // Opposite sides (or touching) on both edges: the edges meet.
            if d1 * d2 <= 0.0 && d3 * d4 <= 0.0 {
                return false;
            }
        }
    }
    true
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
) -> Result<FillBounds, EditError> {
    let has_curves = segments.segs.iter().any(|seg| matches!(seg, Seg::Curve(..)));
    let mut tolerance = CURVE_TOLERANCE;
    let mut polys = subpaths_with_tolerance(&segments.segs, points, tolerance)
        .ok_or_else(|| EditError::Invalid("a path on this page is too detailed to tell what it paints, so its graphics can't be listed".into()))?;
    if has_curves && head.is_none() && !even_odd && polys.len() == 1 {
        // A simple filled path whose full box lies inside the clip is bounded exactly by its curve
        // extrema: no tightening pass or pairwise edge checks are needed. A path that crosses or
        // retraces itself can cancel under the winding rule, so it goes through the fill-rule pass.
        let path_bounds = segments.bounds().rect();
        if path_bounds.is_some() && path_bounds == Some(rect) && polygon_is_simple(&polys[0]) {
            return Ok((path_bounds, polys));
        }
    }
    // The last flattening whose bounds were settled finely enough to stand in for the finest one
    // when that exceeds the work budget (a retraced or self-crossing curve has many edge pairs).
    let mut settled: Option<FillBounds> = None;
    loop {
        let before = *work;
        let Some(bounds) = visible_fill_bounds(&polys, even_odd, shapes, head, rect, !has_curves, work) else {
            *work = before;
            return settled.ok_or_else(|| {
                EditError::Invalid("a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into())
            });
        };
        // The visible part lies inside `rect`, so a pass that already reaches all four sides
        // has nothing left to tighten, and the finer ones cost enough to use up the page's
        // budget on a few small curved icons. A settled pass must reach them within its own
        // tolerance; a coarser one exactly, and only when its polygons also reach the curves'
        // own extremes, since the painted box is measured from them.
        let reaches = |found: [f64; 4], to: [f64; 4], within: f64| (0..4).all(|i| (found[i] - to[i]).abs() <= within);
        let settled_fill = tolerance <= SETTLED_CURVE_TOLERANCE && bounds.is_some_and(|found| reaches(found, rect, tolerance));
        let exact_fill = bounds.is_some_and(|found| reaches(found, rect, EXACT_REACH))
            && polygons_bounds(&polys).zip(segments.bounds().rect()).is_some_and(|(flat, curve)| reaches(flat, curve, EXACT_REACH));
        if settled_fill || exact_fill {
            return Ok((Some(rect), polys));
        }
        if !has_curves || tolerance <= BOUNDS_CURVE_TOLERANCE {
            return Ok((bounds, polys));
        }
        let finer = tolerance / 16.0;
        let next = subpaths_with_tolerance(&segments.segs, points, finer);
        if tolerance <= SETTLED_CURVE_TOLERANCE {
            settled = Some((bounds, polys));
        }
        tolerance = finer;
        polys = match next {
            Some(next) => next,
            None => {
                return settled.ok_or_else(|| {
                    EditError::Invalid("a path on this page is too detailed to tell what it paints, so its graphics can't be listed".into())
                });
            }
        };
    }
}

/// The edges of one shape that a rising scanline can cross: an active edge list, so a band costs
/// the edges at its height rather than every edge of a detailed outline. The active edges keep
/// their order in the outline, so coincident crossings pair as they would over all of them.
struct EdgeSweep {
    /// Edge indices by ascending lower end.
    pending: Vec<(f64, usize)>,
    next: usize,
    indices: Vec<usize>,
    active: Vec<[f64; 4]>,
}

impl EdgeSweep {
    fn new(edges: &[[f64; 4]]) -> Self {
        let mut pending: Vec<(f64, usize)> = edges.iter().enumerate().map(|(i, e)| (e[1].min(e[3]), i)).collect();
        pending.sort_by(|a, b| a.0.total_cmp(&b.0));
        Self { pending, next: 0, indices: Vec::new(), active: Vec::new() }
    }

    /// The edges of `edges` (the ones given to `new`) crossing height `y`, which never falls.
    fn at(&mut self, edges: &[[f64; 4]], y: f64) -> &[[f64; 4]] {
        let held = self.indices.len();
        self.indices.retain(|i| edges[*i][1].max(edges[*i][3]) > y);
        let mut changed = held != self.indices.len();
        while let Some(&(low, i)) = self.pending.get(self.next) {
            if low > y {
                break;
            }
            self.next += 1;
            if edges[i][1].max(edges[i][3]) > y {
                self.indices.push(i);
                changed = true;
            }
        }
        if changed {
            self.indices.sort_unstable();
            self.active.clear();
            self.active.extend(self.indices.iter().map(|i| edges[*i]));
        }
        &self.active
    }
}

/// Add to `ys` the heights where two edges cross inside `rect`, comparing only edges whose x ranges
/// overlap. `None` past the work budget.
fn crossing_heights(edges: &mut [[f64; 4]], rect: [f64; 4], ys: &mut Vec<f64>, work: &mut usize) -> Option<()> {
    edges.sort_by(|a, b| a[0].min(a[2]).total_cmp(&b[0].min(b[2])));
    for (i, &a) in edges.iter().enumerate() {
        let ax1 = a[0].max(a[2]);
        let (ay0, ay1) = (a[1].min(a[3]), a[1].max(a[3]));
        for b in &edges[i + 1..] {
            if b[0].min(b[2]) > ax1 {
                break;
            }
            *work += 1;
            if *work > MAX_CLIP_WORK {
                return None;
            }
            if b[1].max(b[3]) < ay0 || b[1].min(b[3]) > ay1 {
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
    Some(())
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
    crossing_heights(&mut all_edges, rect, &mut ys, work)?;
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup();
    let mut sweeps: Vec<EdgeSweep> = regions.iter().map(|shape| EdgeSweep::new(shape.edges)).collect();
    let mut intervals_at = |y: f64, work: &mut usize| -> Option<Vec<(f64, f64)>> {
        let mut common = vec![(rect[0], rect[2])];
        for (shape, sweep) in regions.iter().zip(&mut sweeps) {
            let intervals = scanline_inside(sweep.at(shape.edges, y), shape.even_odd, y, rect, work)?;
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
        // Edges that meet at one height can differ by float rounding (518.199 - 210 is not
        // 308.199). Such a sliver paints nothing, and its two sample lines would disagree.
        if hi - lo < MIN_BAND_HEIGHT {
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

/// State and marked-content operators that do not end or paint the current path, so a clipping
/// path can span them without losing its earlier construction operators.
fn clip_path_state_operator(op: &[u8]) -> bool {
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
            | b"MP"
            | b"DP"
            | b"BMC"
            | b"BDC"
            | b"EMC"
            | b"BX"
            | b"EX"
    )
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

/// The page's `/ColorSpace` resources, which `cs`/`CS` name.
fn colour_spaces(doc: &Document, page: &pdfcraft_cos::Dict) -> Option<pdfcraft_cos::Dict> {
    let resources = doc.resolve(page.get(b"Resources")?);
    doc.resolve(resources.as_dict()?.get(b"ColorSpace")?).as_dict().cloned()
}

/// Whether a `cs`/`CS` colour space paints: a Separation or DeviceN space whose colourants are all
/// `/None` paints nothing (ISO 32000-2 §8.6.6.4); every other readable space paints. The colourant
/// traversal is charged to the shared clip work budget so a page cannot repeat large aliases.
fn colour_space_paints(doc: &Document, spaces: Option<&pdfcraft_cos::Dict>, name: &[u8], work: &mut usize) -> Option<bool> {
    *work = work.saturating_add(1);
    if *work > MAX_CLIP_WORK {
        return None;
    }
    let Some(space) = spaces.and_then(|s| s.get(name)).map(|v| doc.resolve(v)) else { return Some(true) };
    let Some(array) = space.as_array() else { return Some(true) };
    let family_obj = array.first().map(|v| doc.resolve(v));
    let family = family_obj.as_deref().and_then(Object::as_name).unwrap_or_default();
    if !matches!(family, b"Separation" | b"DeviceN") {
        return Some(true);
    }
    let Some(names) = array.get(1).map(|v| doc.resolve(v)) else { return Some(true) };
    let is_none = |o: &Object| doc.resolve(o).as_name() == Some(b"None");
    let none = if let Some(list) = names.as_array() {
        *work = work.saturating_add(list.len().saturating_add(1));
        if *work > MAX_CLIP_WORK {
            return None;
        }
        !list.is_empty() && list.iter().all(is_none)
    } else {
        *work = work.saturating_add(1);
        if *work > MAX_CLIP_WORK {
            return None;
        }
        is_none(&names)
    };
    Some(!none)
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
        .and_then(|r| doc.get(r).as_dict().cloned())
        .and_then(|catalog| catalog.get(b"OCProperties").cloned())
        .and_then(|raw| {
            let props = doc.resolve(&raw).as_dict().cloned();
            if props.is_none() {
                cfg.unsupported = true;
            }
            props
        })
        .and_then(|props| {
            if let Some(raw_d) = props.get(b"D") {
                let parsed = doc.resolve(raw_d).as_dict().cloned();
                if parsed.is_none() {
                    cfg.unsupported = true;
                }
                parsed
            } else {
                None
            }
        });
    if let Some(d) = default_config {
        if d.get(b"AS").map(|a| doc.resolve(a)).is_some_and(|a| a.as_array().is_some_and(|a| !a.is_empty())) {
            cfg.unsupported = true;
        }
        match d.get(b"BaseState").map(|b| doc.resolve(b)).and_then(|b| b.as_name().map(<[u8]>::to_vec)).as_deref() {
            Some(b"OFF") => cfg.base_off = true,
            Some(b"ON") | None => {}
            Some(_) => cfg.unsupported = true,
        }
        for (key, off) in [(b"OFF".as_slice(), true), (b"ON".as_slice(), false)] {
            if let Some(raw_list) = d.get(key) {
                let resolved = doc.resolve(raw_list);
                let Some(list) = resolved.as_array() else {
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

fn oc_visible_of(doc: &Document, cfg: &OcConfig, obj: &Object) -> Result<bool, EditError> {
    if cfg.unsupported {
        return Err(oc_unknown());
    }
    match obj {
        Object::Ref(r) => {
            if let Some(d) = doc.resolve(obj).as_dict() {
                let is_membership =
                    d.get(b"OCGs").is_some() || d.get(b"Type").map(|t| doc.resolve(t)).is_some_and(|t| t.as_name() == Some(b"OCMD".as_slice()));
                if is_membership {
                    return Err(oc_unknown());
                }
            }
            Ok(oc_listed_state(cfg, r))
        }
        Object::Dict(d) => {
            if let Some(inner) = d.get(b"OC") {
                return oc_visible_of(doc, cfg, inner);
            }
            let kind = d.get(b"Type").map(|t| doc.resolve(t));
            let kind = kind.as_ref().and_then(|t| t.as_name());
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

fn oc_visible_operand(doc: &Document, page: &pdfcraft_cos::Dict, cfg: &OcConfig, operand: &Object) -> Result<bool, EditError> {
    if cfg.unsupported {
        return Err(oc_unknown());
    }
    match operand {
        Object::Name(name) => {
            let resources = page.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).ok_or_else(oc_unknown)?;
            let properties = resources.get(b"Properties").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()).ok_or_else(oc_unknown)?;
            let value = properties.get(name).ok_or_else(oc_unknown)?;
            oc_visible_of(doc, cfg, value)
        }
        Object::Ref(_) | Object::Dict(_) => oc_visible_of(doc, cfg, operand),
        _ => Err(oc_unknown()),
    }
}

/// The line width `w` sets, or the one a `gs` operator's ExtGState gives (its `/LW`, ISO 32000-1
/// Table 58), when it is usable. A negative or non-finite width becomes the thinnest line (0), as
/// the renderer does (ISO 32000-2 §8.4.3.2); a valid positive one is kept, and one beyond the
/// coordinate bound is refused because the listing would not match the painted geometry.
fn line_width_operator(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, op: &Op) -> Result<Option<f64>, EditError> {
    let width = if op.is("w") {
        op.nums::<1>().map(|n| n[0])
    } else {
        let Some(Object::Name(name)) = op.operands.first() else { return Ok(None) };
        crate::hairlines::line_width_of(doc, gstates, name.as_slice())
    };
    width.map(normalized_line_width).transpose()
}

/// A line width as the renderer reads it: converted to f32 first, so `w` and `/LW` share the
/// renderer's rule. A negative, non-finite or overflowing width is 0 (the thinnest line); a valid
/// positive one is kept; between the coordinate bound and `f32::MAX` it is refused so the scan
/// omits the page's graphics.
fn normalized_line_width(width: f64) -> Result<f64, EditError> {
    let width = f64::from(width as f32);
    if !width.is_finite() || width < 0.0 {
        return Ok(0.0);
    }
    if width > MAX_COORDINATE {
        return Err(EditError::Invalid("a stroke width on the page is too large to list its graphics".into()));
    }
    Ok(width)
}

/// The line cap `J` sets, or the one a `gs` operator's ExtGState gives (its `/LC`), when valid.
fn line_cap_operator(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, op: &Op) -> Option<u8> {
    let value = if op.is("J") {
        op.nums::<1>().map(|n| n[0])
    } else if op.is("gs") {
        let Object::Name(name) = op.operands.first()? else { return None };
        let gs = doc.resolve(gstates?.get(name.as_slice())?);
        let gs = gs.as_dict()?;
        doc.resolve(gs.get(b"LC")?).as_f64()
    } else {
        None
    }?;
    (value.is_finite() && (0.0..=2.0).contains(&value) && value.fract() == 0.0).then_some(value as u8)
}

/// The line join `j` sets, or the one a `gs` operator's ExtGState gives (its `/LJ`), when valid.
fn line_join_operator(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, op: &Op) -> Option<u8> {
    let value = if op.is("j") {
        op.nums::<1>().map(|n| n[0])
    } else if op.is("gs") {
        let Object::Name(name) = op.operands.first()? else { return None };
        let gs = doc.resolve(gstates?.get(name.as_slice())?);
        let gs = gs.as_dict()?;
        doc.resolve(gs.get(b"LJ")?).as_f64()
    } else {
        None
    }?;
    (value.is_finite() && (0.0..=2.0).contains(&value) && value.fract() == 0.0).then_some(value as u8)
}

/// The miter limit `M` sets, or the one a `gs` operator's ExtGState gives (its `/ML`), when valid.
fn miter_limit_operator(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, op: &Op) -> Option<f64> {
    let value = if op.is("M") {
        op.nums::<1>().map(|n| n[0])
    } else if op.is("gs") {
        let Object::Name(name) = op.operands.first()? else { return None };
        let gs = doc.resolve(gstates?.get(name.as_slice())?);
        let gs = gs.as_dict()?;
        doc.resolve(gs.get(b"ML")?).as_f64()
    } else {
        None
    }?;
    (value.is_finite() && value >= 1.0).then_some(value.min(MAX_COORDINATE))
}

/// How far a stroke paints beyond its path on each page axis. A stroke paints a pen of radius
/// `w / 2` in user space; its page-space reach on each axis is that circle's extent under the
/// transform, so a stretch along one axis does not widen the other. A zero width is a hairline of
/// [`HAIRLINE_REACH`].
/// A `d` operator's dash array and phase, when both are valid non-negative numbers.
fn dash_operator(op: &Op) -> Option<(Vec<f64>, f64)> {
    let Object::Array(array) = op.operands.first()? else { return None };
    if array.len() > RENDER_DASH_ENTRIES {
        return None;
    }
    let mut dash = Vec::with_capacity(array.len());
    for value in array.iter() {
        let v = value.as_f64()?;
        // Mirror the renderer, which keeps every finite non-negative f32 entry regardless of size.
        let v = v as f32;
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        dash.push(f64::from(v));
    }
    let phase = op.operands.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
    if !phase.is_finite() || phase < 0.0 {
        return None;
    }
    let phase = f64::from(phase);
    if dash.iter().all(|v| *v == 0.0) {
        dash.clear();
    }
    Some((dash, phase))
}

/// The ExtGState fields this scanner reads, parsed once per resource name.
#[derive(Clone, Default)]
struct ParsedGState {
    line_width: Option<f64>,
    line_cap: Option<u8>,
    line_join: Option<u8>,
    miter_limit: Option<f64>,
    fill_alpha: Option<f64>,
    stroke_alpha: Option<f64>,
    dash: Option<(Arc<[f64]>, f64)>,
}

/// Parse every ExtGState field from one resolved dictionary. Each field keeps the same absent/
/// invalid semantics as its individual operator reader.
fn parse_gstate(doc: &Document, gstates: Option<&pdfcraft_cos::Dict>, name: &[u8], entries: &mut usize) -> Result<ParsedGState, EditError> {
    let Some(raw) = gstates.and_then(|g| g.get(name)) else { return Ok(ParsedGState::default()) };
    let state = matches!(raw, Object::Ref(_)).then(|| doc.resolve(raw));
    let Some(dict) = state.as_deref().unwrap_or(raw).as_dict() else { return Ok(ParsedGState::default()) };
    let number = |key: &[u8]| doc.resolve(dict.get(key)?).as_f64();
    let line_width = number(b"LW").map(normalized_line_width).transpose()?;
    let enabled = |key: &[u8]| number(key).filter(|v| v.is_finite() && (0.0..=2.0).contains(v) && v.fract() == 0.0).map(|v| v as u8);
    let alpha = |key: &[u8]| number(key).filter(|v| v.is_finite() && (0.0..=1.0).contains(v));
    let miter_limit = number(b"ML").filter(|v| v.is_finite() && *v >= 1.0).map(|v| v.min(MAX_COORDINATE));
    let dash = dash_state_from_dict(doc, dict, entries).map(|(array, phase)| (Arc::from(array), phase));
    Ok(ParsedGState {
        line_width,
        line_cap: enabled(b"LC"),
        line_join: enabled(b"LJ"),
        miter_limit,
        fill_alpha: alpha(b"ca"),
        stroke_alpha: alpha(b"CA"),
        dash,
    })
}

/// A `gs` operator's `/D` dash array and phase. An array with an invalid entry is a solid dash
/// pattern (`[]`), while a structurally invalid `/D` leaves the previous dash in place.
/// `entries` is charged for every dash entry examined, including entries before a rejected value.
fn dash_state_from_dict(doc: &Document, dict: &pdfcraft_cos::Dict, entries: &mut usize) -> Option<(Vec<f64>, f64)> {
    let dash_value = dict.get(b"D")?;
    let dash = matches!(dash_value, Object::Ref(_)).then(|| doc.resolve(dash_value));
    let Object::Array(items) = dash.as_deref().unwrap_or(dash_value) else { return None };
    let number = |value: &Object| match value {
        Object::Ref(_) => doc.resolve(value).as_f64(),
        other => other.as_f64(),
    };
    let mut dash = Vec::new();
    let mut phase = 0.0;
    let mut invalid = false;
    let mut charge = |value: &Object| -> Option<f64> {
        *entries = entries.saturating_add(1);
        if *entries > MAX_DASH_ENTRIES {
            return None;
        }
        let v = number(value)?;
        // Mirror the renderer, which keeps every finite non-negative f32 entry regardless of size.
        let v = v as f32;
        (v.is_finite() && v >= 0.0).then_some(f64::from(v))
    };
    if let Some(first) = items.first() {
        let resolved = matches!(first, Object::Ref(_)).then(|| doc.resolve(first));
        if let Object::Array(array) = resolved.as_deref().unwrap_or(first) {
            for value in array.iter() {
                if dash.len() >= RENDER_DASH_ENTRIES {
                    // The renderer strokes solid past its entry limit; stop reading the rest.
                    *entries = entries.saturating_add(1);
                    if *entries > MAX_DASH_ENTRIES {
                        return None;
                    }
                    invalid = true;
                    break;
                }
                match charge(value) {
                    Some(v) => dash.push(v),
                    None => {
                        invalid = true;
                        break;
                    }
                }
            }
            if !invalid && let Some(v) = items.get(1) {
                phase = number(v).unwrap_or(0.0);
            }
        } else {
            for value in items.iter() {
                match charge(value) {
                    Some(v) => dash.push(v),
                    None => {
                        invalid = true;
                        break;
                    }
                }
            }
        }
    }
    if *entries > MAX_DASH_ENTRIES {
        return None;
    }
    if invalid {
        return Some((Vec::new(), 0.0));
    }
    if dash.iter().all(|v| *v == 0.0) {
        dash.clear();
    }
    let phase = phase as f32;
    (phase.is_finite() && phase >= 0.0).then_some((dash, f64::from(phase)))
}

/// A stroked path to test against a clip region.
#[derive(Clone, Copy)]
struct StrokeGeometry<'a> {
    segs: &'a [Seg],
    /// Adds the implicit closing edge of `s`, `b` and `b*`.
    closed: bool,
    /// How far the stroke paints beyond its path on each page axis.
    reach: [f64; 2],
    /// Maps the path's coordinates to page space.
    matrix: &'a Matrix,
    /// The line cap: 0 butt, 1 round, 2 square.
    cap: u8,
}

/// The visible clip region a stroke is tested against.
#[derive(Clone, Copy)]
struct ClipRegion<'a> {
    rect: [f64; 4],
    shapes: &'a [ClipShape],
    head: Option<usize>,
}

/// Fold one ink test into `unknown`; `Err` carries the answer to stop with.
fn note_ink(result: Option<bool>, work: usize, unknown: &mut bool) -> Result<(), Option<bool>> {
    match result {
        Some(true) => Err(Some(true)),
        None if work > MAX_CLIP_WORK => Err(None),
        None => {
            *unknown = true;
            Ok(())
        }
        Some(false) => Ok(()),
    }
}

/// Fold the test of a flattened chord widened by the flattening tolerance into `unknown`.
fn note_tolerance_ink(result: Option<bool>, work: usize, unknown: &mut bool) -> Result<(), Option<bool>> {
    match result {
        Some(false) => Ok(()),
        Some(true) => {
            *unknown = true;
            Ok(())
        }
        None if work > MAX_CLIP_WORK => Err(None),
        None => {
            *unknown = true;
            Ok(())
        }
    }
}

/// Fold the first test `first` of a flattened chord from `a` to `b` into `unknown`. The chord can
/// lie up to CURVE_TOLERANCE from the curve, so a thin stroke may cross the clip between them:
/// when the chord misses, the widened chord is tested as a superset.
fn note_chord(first: Option<bool>, test: &InkTest, a: P, b: P, work: &mut usize, unknown: &mut bool) -> Result<(), Option<bool>> {
    match first {
        Some(false) => note_tolerance_ink(test.meets_with(a, b, CURVE_TOLERANCE, work), *work, unknown),
        other => note_ink(other, *work, unknown),
    }
}

/// Flatten the curve from `from` through `p1` and `p2` to `p3`, charging its points to `work`.
/// `None` past the work budget or the flattening limits.
fn flatten_charged(from: P, p1: P, p2: P, p3: P, curve_points: &mut usize, tolerance: f64, work: &mut usize) -> Option<Vec<P>> {
    let mut poly = vec![from];
    let before = *curve_points;
    let flat = flatten_curve(from, p1, p2, p3, &mut poly, curve_points, tolerance);
    *work = work.saturating_add(curve_points.saturating_sub(before));
    if *work > MAX_CLIP_WORK || flat.is_none() {
        return None;
    }
    Some(poly)
}

/// Tests whether a stroke's ink meets the visible clip region.
struct InkTest<'a> {
    reach: [f64; 2],
    closed: bool,
    rect: [f64; 4],
    shapes: &'a [ClipShape],
    /// The clip shape chain, innermost first.
    active: Vec<usize>,
}

impl<'a> InkTest<'a> {
    fn new(stroke: &StrokeGeometry, region: &ClipRegion<'a>) -> Self {
        let mut active = Vec::new();
        let mut at = region.head;
        while let Some(i) = at {
            active.push(i);
            at = region.shapes[i].parent;
        }
        InkTest { reach: stroke.reach, closed: stroke.closed, rect: region.rect, shapes: region.shapes, active }
    }

    /// Whether the segment from `a` to `b`, with its reach widened by `slack`, paints ink in the region.
    fn meets_with(&self, a: P, b: P, slack: f64, work: &mut usize) -> Option<bool> {
        *work = work.saturating_add(1);
        if *work > MAX_CLIP_WORK {
            return None;
        }
        let reach = [self.reach[0] + slack, self.reach[1] + slack];
        let rect = self.rect;
        let grown_rect = [rect[0] - reach[0], rect[1] - reach[1], rect[2] + reach[0], rect[3] + reach[1]];
        if self.active.is_empty() {
            return Some(segment_meets_box([a.0, a.1, b.0, b.1], grown_rect));
        }
        let seg_rect = [a.0.min(b.0) - reach[0], a.1.min(b.1) - reach[1], a.0.max(b.0) + reach[0], a.1.max(b.1) + reach[1]];
        if self.active.iter().any(|i| {
            let b = self.shapes[*i].bbox;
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
                    && self.active.iter().all(|i| self.shapes[*i].contains(p, work))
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
    }

    fn meets(&self, a: P, b: P, work: &mut usize) -> Option<bool> {
        self.meets_with(a, b, 0.0, work)
    }

    /// The implicit closing edge from `current` back to `start` of a closed paint.
    fn closing(&self, current: Option<P>, start: Option<P>, work: &mut usize) -> Option<bool> {
        if !self.closed {
            return Some(false);
        }
        match (current, start) {
            (Some(from), Some(to)) if from != to => self.meets(from, to, work),
            _ => Some(false),
        }
    }

    /// Whether a solid stroke along `segs` meets the region.
    fn solid_meets(&self, segs: &[Seg], work: &mut usize) -> Option<bool> {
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
                    if let Some(from) = current
                        && let Err(answer) = note_ink(self.meets(from, p, work), *work, &mut unknown)
                    {
                        return answer;
                    }
                    current = Some(p);
                }
                Seg::Curve(p1, p2, p3) => {
                    if let Some(from) = current {
                        let poly = flatten_charged(from, p1, p2, p3, &mut curve_points, CURVE_TOLERANCE, work)?;
                        for edge in poly.windows(2) {
                            if let Err(answer) = note_chord(self.meets(edge[0], edge[1], work), self, edge[0], edge[1], work, &mut unknown) {
                                return answer;
                            }
                        }
                    }
                    current = Some(p3);
                }
                Seg::Close => {
                    if let (Some(from), Some(to)) = (current, start)
                        && let Err(answer) = note_ink(self.meets(from, to, work), *work, &mut unknown)
                    {
                        return answer;
                    }
                    current = start;
                }
            }
        }
        if let Err(answer) = note_ink(self.closing(current, start, work), *work, &mut unknown) {
            return answer;
        }
        if unknown { None } else { Some(false) }
    }
}

/// Where a dash pattern stands along a subpath.
#[derive(Clone, Copy)]
struct DashCursor {
    idx: usize,
    remaining: f64,
    on: bool,
}

/// Why a dash pattern could not be set up.
enum DashSetup {
    /// The work budget ran out.
    OverBudget,
    /// The pattern has no length.
    Empty,
}

/// A dash pattern and where each subpath starts in it.
struct DashWalk<'a> {
    /// The effective even-length cycle.
    dash: Cow<'a, [f64]>,
    start: DashCursor,
}

impl<'a> DashWalk<'a> {
    /// The pattern `raw_dash` at `phase`.
    fn new(raw_dash: &'a [f64], phase: f64, work: &mut usize) -> Result<Self, DashSetup> {
        // Charge the dash setup before duplicating or traversing the array, so a huge pattern can't
        // bypass the work budget.
        *work = work.saturating_add(raw_dash.len());
        if *work > MAX_CLIP_WORK {
            return Err(DashSetup::OverBudget);
        }
        // An odd dash array repeats to its effective even-length cycle, as the PDF dash operator
        // does before the phase is applied.
        let dash: Cow<'a, [f64]> =
            if raw_dash.len() % 2 == 1 { Cow::Owned(raw_dash.iter().chain(raw_dash).copied().collect()) } else { Cow::Borrowed(raw_dash) };
        let total: f64 = dash.iter().sum();
        if total.is_nan() || total <= 0.0 {
            return Err(DashSetup::Empty);
        }
        let n = dash.len();
        let mut idx = 0usize;
        let mut rem_start = phase.rem_euclid(total);
        while rem_start > 0.0 {
            *work = work.saturating_add(1);
            if *work > MAX_CLIP_WORK {
                return Err(DashSetup::OverBudget);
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
        let remaining = if dash[idx] <= 0.0 { 0.0 } else { dash[idx] - rem_start };
        Ok(DashWalk { dash, start: DashCursor { idx, remaining, on: idx.is_multiple_of(2) } })
    }

    /// Move `cursor` on to the next dash with length once its current one is used up. `None` when
    /// the budget runs out or the pattern has no such dash.
    fn advance(&self, cursor: &mut DashCursor, work: &mut usize) -> Option<()> {
        if cursor.remaining <= 0.0 {
            let n = self.dash.len();
            let mut moved = 0;
            loop {
                *work = work.saturating_add(1);
                if *work > MAX_CLIP_WORK {
                    return None;
                }
                cursor.idx = (cursor.idx + 1) % n;
                cursor.on = cursor.idx.is_multiple_of(2);
                cursor.remaining = self.dash[cursor.idx].max(0.0);
                moved += 1;
                if cursor.remaining > 0.0 || moved > n {
                    break;
                }
            }
            if cursor.remaining <= 0.0 {
                return None;
            }
        }
        Some(())
    }
}

/// Tests whether a dashed stroke's ink meets the visible clip region.
struct DashedInk<'a> {
    test: InkTest<'a>,
    matrix: &'a Matrix,
    inverse: Matrix,
    cap: u8,
    walk: DashWalk<'a>,
}

impl DashedInk<'_> {
    /// Whether the dash piece of the local-space edge starting at `la` along `dir` and covering
    /// `used..used + step` meets the region.
    fn piece(&self, la: P, dir: P, used: f64, step: f64, work: &mut usize, uncertain: &mut bool) -> Result<(), Option<bool>> {
        let t0 = used;
        let t1 = used + step;
        let a = (la.0 + dir.0 * t0, la.1 + dir.1 * t0);
        let b = (la.0 + dir.0 * t1, la.1 + dir.1 * t1);
        let (pa, pb) = (self.matrix.apply(a.0, a.1), self.matrix.apply(b.0, b.1));
        note_ink(self.test.meets(pa, pb, work), *work, uncertain)
    }

    /// Whether the cap dot at `used` along the local-space edge starting at `la` meets the region.
    fn dot(&self, la: P, dir: P, used: f64, work: &mut usize, uncertain: &mut bool) -> Result<(), Option<bool>> {
        let p = (la.0 + dir.0 * used, la.1 + dir.1 * used);
        let p = self.matrix.apply(p.0, p.1);
        note_ink(self.test.meets(p, p, work), *work, uncertain)
    }

    /// Whether the dashes along the edge from `from` to `to` meet the region.
    fn edge(&self, from: P, to: P, cursor: &mut DashCursor, work: &mut usize) -> Option<bool> {
        let (la, lb) = (self.inverse.apply(from.0, from.1), self.inverse.apply(to.0, to.1));
        let length = (lb.0 - la.0).hypot(lb.1 - la.1);
        if !length.is_finite() {
            return Some(false);
        }
        // A zero-length subpath paints a dot only with a round cap while the dash is on.
        if length <= 0.0 {
            if cursor.on && self.cap == 1 {
                let p = self.matrix.apply(la.0, la.1);
                return self.test.meets(p, p, work);
            }
            return Some(false);
        }
        let dir = ((lb.0 - la.0) / length, (lb.1 - la.1) / length);
        let mut used = 0.0;
        let mut uncertain = false;
        while used < length {
            *work = work.saturating_add(1);
            if *work > MAX_CLIP_WORK {
                return None;
            }
            let step = cursor.remaining.min((length - used).max(0.0)).max(0.0);
            if step > 0.0 {
                if cursor.on
                    && let Err(answer) = self.piece(la, dir, used, step, work, &mut uncertain)
                {
                    return answer;
                }
                let next = used + step;
                if next <= used {
                    return None;
                }
                used = next.min(length);
                cursor.remaining -= step;
            } else if cursor.on
                && self.cap != 0
                && let Err(answer) = self.dot(la, dir, used, work, &mut uncertain)
            {
                return answer;
            }
            self.walk.advance(cursor, work)?;
        }
        if uncertain { None } else { Some(false) }
    }

    /// Whether the dashed stroke along `segs` meets the region.
    fn meets(&self, segs: &[Seg], work: &mut usize) -> Option<bool> {
        let mut unknown = false;
        let mut cursor = self.walk.start;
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
                    cursor = self.walk.start;
                }
                Seg::Line(p) => {
                    if let Some(from) = current
                        && let Err(answer) = note_ink(self.edge(from, p, &mut cursor, work), *work, &mut unknown)
                    {
                        return answer;
                    }
                    current = Some(p);
                }
                Seg::Curve(p1, p2, p3) => {
                    if let Some(from) = current {
                        let poly = flatten_charged(from, p1, p2, p3, &mut curve_points, CURVE_TOLERANCE, work)?;
                        for pair in poly.windows(2) {
                            // A dashed flattened chord can also differ from the curve by
                            // CURVE_TOLERANCE; the solid tolerance band is tested as a superset.
                            let first = self.edge(pair[0], pair[1], &mut cursor, work);
                            if let Err(answer) = note_chord(first, &self.test, pair[0], pair[1], work, &mut unknown) {
                                return answer;
                            }
                        }
                    }
                    current = Some(p3);
                }
                Seg::Close => {
                    if let (Some(from), Some(to)) = (current, start)
                        && let Err(answer) = note_ink(self.edge(from, to, &mut cursor, work), *work, &mut unknown)
                    {
                        return answer;
                    }
                    current = start;
                    // A segment after `h` begins a new subpath, and the dash pattern restarts on it.
                    cursor = self.walk.start;
                }
            }
        }
        if self.test.closed
            && let (Some(from), Some(to)) = (current, start)
            && from != to
            && let Err(answer) = note_ink(self.edge(from, to, &mut cursor, work), *work, &mut unknown)
        {
            return answer;
        }
        if unknown { None } else { Some(false) }
    }
}

/// Whether a path's stroke ink meets the visible clip region inside its `rect`. `dash` is `None`
/// for a solid stroke; otherwise its dash array and phase. Curves are tested by their end chord,
/// and a non-rectangular clip is sampled; when visibility cannot be confirmed it answers `None`
/// so the inventory reports omission rather than guessing.
fn stroke_meets(stroke: &StrokeGeometry, dash: Option<(&[f64], f64)>, region: &ClipRegion, work: &mut usize) -> Option<bool> {
    let inverse = stroke.matrix.invert()?;
    let test = InkTest::new(stroke, region);
    let Some((raw_dash, phase)) = dash else { return test.solid_meets(stroke.segs, work) };
    let walk = match DashWalk::new(raw_dash, phase, work) {
        Ok(walk) => walk,
        Err(DashSetup::OverBudget) => return None,
        Err(DashSetup::Empty) => return Some(true),
    };
    DashedInk { test, matrix: stroke.matrix, inverse, cap: stroke.cap, walk }.meets(stroke.segs, work)
}

fn dashed_stroke_meets(stroke: &StrokeGeometry, dash: &[f64], phase: f64, region: &ClipRegion, work: &mut usize) -> Option<bool> {
    stroke_meets(stroke, Some((dash, phase)), region, work)
}

/// The painted extent of a dashed stroke, accumulated piece by piece.
struct DashedBounds<'a> {
    matrix: &'a Matrix,
    inverse: Matrix,
    reach: [f64; 2],
    cap: u8,
    walk: DashWalk<'a>,
}

impl DashedBounds<'_> {
    /// Grow `bounds` by the segment from `a` to `b`; `false` when it has no finite extent.
    fn include(&self, a: P, b: P, bounds: &mut Option<[f64; 4]>) -> bool {
        let (pa, pb) = (self.matrix.apply(a.0, a.1), self.matrix.apply(b.0, b.1));
        let r = [pa.0.min(pb.0) - self.reach[0], pa.1.min(pb.1) - self.reach[1], pa.0.max(pb.0) + self.reach[0], pa.1.max(pb.1) + self.reach[1]];
        if !r.iter().all(|v| v.is_finite()) {
            return false;
        }
        *bounds = Some(match *bounds {
            Some(old) => [old[0].min(r[0]), old[1].min(r[1]), old[2].max(r[2]), old[3].max(r[3])],
            None => r,
        });
        true
    }

    /// Grow `bounds` by the dashes along the edge from `from` to `to`.
    fn edge(&self, from: P, to: P, cursor: &mut DashCursor, work: &mut usize, bounds: &mut Option<[f64; 4]>) -> Option<()> {
        let (la, lb) = (self.inverse.apply(from.0, from.1), self.inverse.apply(to.0, to.1));
        let length = (lb.0 - la.0).hypot(lb.1 - la.1);
        if !length.is_finite() {
            return Some(());
        }
        // A zero-length subpath paints a dot only with a round cap while the dash is on.
        if length <= 0.0 {
            if cursor.on && self.cap == 1 && !self.include(la, la, bounds) {
                return None;
            }
            return Some(());
        }
        let dir = ((lb.0 - la.0) / length, (lb.1 - la.1) / length);
        let mut used = 0.0;
        while used < length {
            *work = work.saturating_add(1);
            if *work > MAX_CLIP_WORK {
                return None;
            }
            let step = cursor.remaining.min((length - used).max(0.0)).max(0.0);
            if step > 0.0 {
                if cursor.on {
                    let a = (la.0 + dir.0 * used, la.1 + dir.1 * used);
                    let b = (la.0 + dir.0 * (used + step), la.1 + dir.1 * (used + step));
                    if !self.include(a, b, bounds) {
                        return None;
                    }
                }
                let next = used + step;
                if next <= used {
                    return None;
                }
                used = next.min(length);
                cursor.remaining -= step;
            } else if cursor.on && self.cap != 0 {
                let p = (la.0 + dir.0 * used, la.1 + dir.1 * used);
                if !self.include(p, p, bounds) {
                    return None;
                }
            }
            self.walk.advance(cursor, work)?;
        }
        Some(())
    }
}

/// The painted extent of an unclipped dashed stroke, or `None` when the work budget cannot settle
/// it. `Some(None)` means no dash paints an interval.
fn dashed_stroke_bounds(stroke: &StrokeGeometry, raw_dash: &[f64], phase: f64, work: &mut usize) -> Option<Option<[f64; 4]>> {
    let inverse = stroke.matrix.invert()?;
    let walk = DashWalk::new(raw_dash, phase, work).ok()?;
    let bounds_of = DashedBounds { matrix: stroke.matrix, inverse, reach: stroke.reach, cap: stroke.cap, walk };
    let mut cursor = bounds_of.walk.start;
    let mut bounds: Option<[f64; 4]> = None;
    let mut current: Option<P> = None;
    let mut start: Option<P> = None;
    let mut curve_points = 0usize;
    for seg in stroke.segs {
        if *work > MAX_CLIP_WORK {
            return None;
        }
        match *seg {
            Seg::Move(p) => {
                current = Some(p);
                start = Some(p);
                cursor = bounds_of.walk.start;
            }
            Seg::Line(p) => {
                if let Some(from) = current {
                    bounds_of.edge(from, p, &mut cursor, work, &mut bounds)?;
                }
                current = Some(p);
            }
            Seg::Curve(p1, p2, p3) => {
                if let Some(from) = current {
                    let poly = flatten_charged(from, p1, p2, p3, &mut curve_points, BOUNDS_CURVE_TOLERANCE, work)?;
                    for pair in poly.windows(2) {
                        bounds_of.edge(pair[0], pair[1], &mut cursor, work, &mut bounds)?;
                    }
                }
                current = Some(p3);
            }
            Seg::Close => {
                if let (Some(from), Some(to)) = (current, start) {
                    bounds_of.edge(from, to, &mut cursor, work, &mut bounds)?;
                }
                current = start;
                cursor = bounds_of.walk.start;
            }
        }
    }
    if stroke.closed
        && let (Some(from), Some(to)) = (current, start)
        && from != to
    {
        bounds_of.edge(from, to, &mut cursor, work, &mut bounds)?;
    }
    Some(bounds)
}

/// A solid stroke's join style, for the miter tips beyond its centre line.
struct MiterJoin {
    width: f64,
    join: u8,
    limit: f64,
}

fn solid_stroke_meets(stroke: &StrokeGeometry, miter: &MiterJoin, region: &ClipRegion, work: &mut usize) -> Option<bool> {
    let center = stroke_meets(stroke, None, region, work);
    if center == Some(true) {
        return Some(true);
    }
    let spans = miter_spans(stroke.segs, stroke.matrix, miter.width, stroke.closed, miter.join, miter.limit);
    if !spans.is_empty() {
        let mut join_segs = Vec::with_capacity(spans.len() * 2);
        for (vertex, tip) in spans {
            join_segs.push(Seg::Move(vertex));
            join_segs.push(Seg::Line(tip));
        }
        let joins = StrokeGeometry { segs: &join_segs, closed: false, ..*stroke };
        match stroke_meets(&joins, None, region, work) {
            Some(true) => return Some(true),
            None => return None,
            Some(false) => {}
        }
    }
    center
}

/// The page-space miter tips of a stroked path's joins, when the join is miter and each tip is
/// within the miter limit. Curves are joined by their endpoint tangents.
fn miter_points(segs: &[Seg], matrix: &Matrix, width: f64, closed_paint: bool, join: u8, limit: f64) -> Vec<P> {
    miter_spans(segs, matrix, width, closed_paint, join, limit).into_iter().map(|(_, tip)| tip).collect()
}

/// A vertex of a stroked subpath, in local coordinates, with the directions of the edges that meet there.
#[derive(Clone, Copy)]
struct Vertex {
    p: P,
    incoming: Option<P>,
    outgoing: Option<P>,
}

/// The page-space vertex and miter tip of the join at `v` for a pen of radius `r`, when both
/// edges have a direction, the join turns and the tip is within `limit`.
fn miter_tip(v: Vertex, r: f64, limit: f64, matrix: &Matrix) -> Option<(P, P)> {
    let (Some(in_vec), Some(out_vec)) = (v.incoming, v.outgoing) else { return None };
    let l1 = in_vec.0.hypot(in_vec.1);
    let l2 = out_vec.0.hypot(out_vec.1);
    if !l1.is_finite() || l1 == 0.0 || !l2.is_finite() || l2 == 0.0 {
        return None;
    }
    let d1 = (in_vec.0 / l1, in_vec.1 / l1);
    let d2 = (out_vec.0 / l2, out_vec.1 / l2);
    let cross = d1.0 * d2.1 - d1.1 * d2.0;
    if cross.abs() <= 1e-12 {
        return None;
    }
    let n1 = (-d1.1, d1.0);
    let n2 = (-d2.1, d2.0);
    let denom = 1.0 + d1.0 * d2.0 + d1.1 * d2.1;
    if denom <= 1e-12 || (2.0 / denom).sqrt() > limit {
        return None;
    }
    let sign = if cross > 0.0 { -1.0 } else { 1.0 };
    let mx = v.p.0 + sign * r * (n1.0 + n2.0) / denom;
    let my = v.p.1 + sign * r * (n1.1 + n2.1) / denom;
    let (px, py) = matrix.apply(mx, my);
    let (vx, vy) = matrix.apply(v.p.0, v.p.1);
    let within = |v: f64| v.is_finite() && v.abs() <= MAX_COORDINATE;
    (within(px) && within(py) && within(vx) && within(vy)).then_some(((vx, vy), (px, py)))
}

/// The page-space miter joins of a stroked path: each join vertex and its miter tip, when the join
/// is miter and the tip is within the miter limit. Curves are joined by their endpoint tangents.
fn miter_spans(segs: &[Seg], matrix: &Matrix, width: f64, closed_paint: bool, join: u8, limit: f64) -> Vec<(P, P)> {
    if join != 0 || width <= 0.0 || !width.is_finite() || !limit.is_finite() || limit < 1.0 {
        return Vec::new();
    }
    let Some(inverse) = matrix.invert() else { return Vec::new() };
    let vertex = |p: P| Vertex { p, incoming: None, outgoing: None };
    let local = |p: P| inverse.apply(p.0, p.1);
    let nonzero = |v: P| v.0 != 0.0 || v.1 != 0.0;
    let tangent = |primary: P, secondary: P, fallback: P| {
        if nonzero(primary) {
            primary
        } else if nonzero(secondary) {
            secondary
        } else {
            fallback
        }
    };
    let mut subpaths: Vec<(Vec<Vertex>, bool)> = Vec::new();
    let mut vertices: Vec<Vertex> = Vec::new();
    // A segment after `h` begins a new subpath at the closed subpath's start.
    let mut closed_start: Option<P> = None;
    let mut current: Option<P> = None;
    for seg in segs {
        match *seg {
            Seg::Move(p) => {
                if !vertices.is_empty() {
                    subpaths.push((std::mem::take(&mut vertices), false));
                }
                let p = local(p);
                vertices.push(vertex(p));
                current = Some(p);
                closed_start = None;
            }
            Seg::Line(p) => {
                let p = local(p);
                if vertices.is_empty()
                    && let Some(start) = closed_start.take()
                {
                    vertices.push(vertex(start));
                    current = Some(start);
                }
                if let Some(prev) = current {
                    // A zero-length line leaves the join on either side unchanged; skipping it keeps
                    // the miter tip that spans the repeated vertex.
                    if p == prev {
                        continue;
                    }
                    if vertices.is_empty() {
                        vertices.push(vertex(prev));
                    }
                    let direction = (p.0 - prev.0, p.1 - prev.1);
                    if let Some(last) = vertices.last_mut() {
                        last.outgoing = Some(direction);
                    }
                    vertices.push(Vertex { p, incoming: Some(direction), outgoing: None });
                } else {
                    vertices.push(vertex(p));
                }
                current = Some(p);
            }
            Seg::Curve(c1, c2, p) => {
                let (c1, c2, p) = (local(c1), local(c2), local(p));
                if vertices.is_empty()
                    && let Some(start) = closed_start.take()
                {
                    vertices.push(vertex(start));
                    current = Some(start);
                }
                if let Some(prev) = current {
                    if vertices.is_empty() {
                        vertices.push(vertex(prev));
                    }
                    let chord = (p.0 - prev.0, p.1 - prev.1);
                    let outgoing = tangent((c1.0 - prev.0, c1.1 - prev.1), (c2.0 - prev.0, c2.1 - prev.1), chord);
                    let incoming = tangent((p.0 - c2.0, p.1 - c2.1), (p.0 - c1.0, p.1 - c1.1), chord);
                    if let Some(last) = vertices.last_mut() {
                        last.outgoing = Some(outgoing);
                    }
                    vertices.push(Vertex { p, incoming: Some(incoming), outgoing: None });
                } else {
                    vertices.push(vertex(p));
                }
                current = Some(p);
            }
            Seg::Close => {
                if !vertices.is_empty() {
                    let start = vertices[0].p;
                    if vertices.last().is_some_and(|last| last.p != start) {
                        let closing = (start.0 - vertices[vertices.len() - 1].p.0, start.1 - vertices[vertices.len() - 1].p.1);
                        if let Some(last) = vertices.last_mut() {
                            last.outgoing = Some(closing);
                        }
                        vertices[0].incoming = Some(closing);
                    }
                    subpaths.push((std::mem::take(&mut vertices), true));
                    closed_start = Some(start);
                    current = Some(start);
                }
            }
        }
    }
    if !vertices.is_empty() {
        subpaths.push((vertices, false));
    }
    let r = width / 2.0;
    let mut out = Vec::new();
    let last = subpaths.len().saturating_sub(1);
    for (i, (mut vertices, closed)) in subpaths.into_iter().enumerate() {
        let closed = closed || (closed_paint && i == last);
        // A repeated final vertex at the start names the same join: normalize it away while keeping
        // the incoming tangent it carries, so the closing miter is calculated.
        if closed {
            while vertices.len() > 1
                && vertices[vertices.len() - 1].p == vertices[0].p
                && let Some(duplicate) = vertices.pop()
            {
                if vertices[0].incoming.is_none() {
                    vertices[0].incoming = duplicate.incoming;
                }
            }
        }
        let n = vertices.len();
        if n < 2 || (!closed && n < 3) {
            continue;
        }
        if closed && vertices[n - 1].p != vertices[0].p {
            let closing = (vertices[0].p.0 - vertices[n - 1].p.0, vertices[0].p.1 - vertices[n - 1].p.1);
            if vertices[n - 1].outgoing.is_none() {
                vertices[n - 1].outgoing = Some(closing);
            }
            if vertices[0].incoming.is_none() {
                vertices[0].incoming = Some(closing);
            }
        }
        let range = if closed { 0..n } else { 1..n - 1 };
        for i in range {
            out.extend(miter_tip(vertices[i], r, limit, matrix));
        }
    }
    out
}

fn stroke_reach(width: f64, matrix: &Matrix) -> [f64; 2] {
    if width == 0.0 {
        return [HAIRLINE_REACH; 2];
    }
    let [a, b, c, d, _, _] = matrix.0;
    let r = width / 2.0;
    [r * a.hypot(c), r * b.hypot(d)]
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
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    if ops.len() > MAX_OPERATIONS {
        return Err(EditError::Invalid("this page has too many content operations for object selection".into()));
    }
    let mut scan = PageScan {
        doc,
        page_dict: &p.dict,
        crop,
        pieces: &pieces,
        wrap_streams,
        paste_opened: vec![false; streams.len()],
        paste_streams,
        gstates: extgstates(doc, &p.dict),
        spaces: colour_spaces(doc, &p.dict),
        oc_cfg: oc_config(doc, layers),
        scopes: vec![Scope {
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
        }],
        stack: vec![0usize],
        saved: Vec::new(),
        gfx: GState::new(crop),
        retained_clip_records: 0,
        gstate_cache: HashMap::new(),
        space_cache: HashMap::new(),
        dash_entries: 0,
        hidden_oc: 0,
        path: Bounds::new(),
        path_start: None,
        path_matrix: Matrix::IDENTITY,
        path_bad: false,
        path_ctm_bad: false,
        pending_clip: false,
        pending_even_odd: false,
        segments: PathSegs::default(),
        shapes: Vec::new(),
        clip_edges: 0,
        work: 0,
        points: 0,
        in_text: false,
        runs: Vec::new(),
        all_paths: Vec::new(),
    };
    for (index, op) in ops.iter().enumerate() {
        scan.operator(index, op)?;
    }
    let mut out = collect_graphics(&ops, &scan.runs, &scan.scopes, crop, &scan.all_paths, Arc::new(scan.shapes))?;
    out.sort_by_key(|g| (g.start, g.end));
    out.dedup_by(|a, b| (a.start, a.end) == (b.start, b.end));
    Ok(out)
}

/// The graphics state the content stream sets, which `q` saves and `Q` restores.
struct GState {
    matrix: Matrix,
    matrix_ok: bool,
    clip: [f64; 4],
    clip_before_crop: Option<[f64; 4]>,
    clip_layers: Vec<(usize, [f64; 4])>,
    clip_origin: Option<usize>,
    stroke_width: f64,
    line_cap: u8,
    line_join: u8,
    miter_limit: f64,
    fill_alpha: f64,
    stroke_alpha: f64,
    fill_space_paints: bool,
    stroke_space_paints: bool,
    fill_pattern: bool,
    stroke_pattern: bool,
    dash: Arc<[f64]>,
    dash_phase: f64,
    /// The newest non-rectangular clip in effect.
    shape_head: Option<usize>,
    text_mode: i32,
    text_clip: bool,
}

impl GState {
    /// The initial state of a page with the crop box `crop`.
    fn new(crop: [f64; 4]) -> Self {
        GState {
            matrix: Matrix::IDENTITY,
            matrix_ok: true,
            clip: crop,
            clip_before_crop: None,
            clip_layers: vec![(usize::MAX, crop)],
            clip_origin: None,
            stroke_width: 1.0,
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.0,
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            fill_space_paints: true,
            stroke_space_paints: true,
            fill_pattern: false,
            stroke_pattern: false,
            dash: Arc::from([]),
            dash_phase: 0.0,
            shape_head: None,
            text_mode: 0,
            text_clip: false,
        }
    }

    /// What `q` saves.
    fn save(&self) -> Saved {
        Saved {
            matrix: self.matrix,
            matrix_ok: self.matrix_ok,
            clip: self.clip,
            clip_before_crop: self.clip_before_crop,
            clip_layers_len: self.clip_layers.len(),
            clip_origin: self.clip_origin,
            stroke_width: self.stroke_width,
            line_cap: self.line_cap,
            line_join: self.line_join,
            miter_limit: self.miter_limit,
            fill_alpha: self.fill_alpha,
            stroke_alpha: self.stroke_alpha,
            fill_space_paints: self.fill_space_paints,
            stroke_space_paints: self.stroke_space_paints,
            fill_pattern: self.fill_pattern,
            stroke_pattern: self.stroke_pattern,
            dash: Arc::clone(&self.dash),
            dash_phase: self.dash_phase,
            shape_head: self.shape_head,
            text_mode: self.text_mode,
            text_clip: self.text_clip,
        }
    }

    /// What `Q` restores.
    fn restore(&mut self, s: Saved) {
        self.matrix = s.matrix;
        self.matrix_ok = s.matrix_ok;
        self.clip = s.clip;
        self.clip_before_crop = s.clip_before_crop;
        self.clip_layers.truncate(s.clip_layers_len);
        self.clip_origin = s.clip_origin;
        self.stroke_width = s.stroke_width;
        self.line_cap = s.line_cap;
        self.line_join = s.line_join;
        self.miter_limit = s.miter_limit;
        self.fill_alpha = s.fill_alpha;
        self.stroke_alpha = s.stroke_alpha;
        self.fill_space_paints = s.fill_space_paints;
        self.stroke_space_paints = s.stroke_space_paints;
        self.fill_pattern = s.fill_pattern;
        self.stroke_pattern = s.stroke_pattern;
        self.dash = s.dash;
        self.dash_phase = s.dash_phase;
        self.shape_head = s.shape_head;
        self.text_mode = s.text_mode;
        self.text_clip = s.text_clip;
    }
}

/// A scan of a page's content operators for its vector graphics.
struct PageScan<'a> {
    doc: &'a Document,
    page_dict: &'a pdfcraft_cos::Dict,
    crop: [f64; 4],
    pieces: &'a Pieces,
    wrap_streams: Vec<bool>,
    paste_streams: Vec<bool>,
    paste_opened: Vec<bool>,
    gstates: Option<pdfcraft_cos::Dict>,
    spaces: Option<pdfcraft_cos::Dict>,
    oc_cfg: OcConfig,
    scopes: Vec<Scope>,
    stack: Vec<usize>,
    saved: Vec<Saved>,
    gfx: GState,
    retained_clip_records: usize,
    gstate_cache: HashMap<Vec<u8>, ParsedGState>,
    space_cache: HashMap<Vec<u8>, bool>,
    dash_entries: usize,
    hidden_oc: usize,
    path: Bounds,
    path_start: Option<usize>,
    path_matrix: Matrix,
    path_bad: bool,
    path_ctm_bad: bool,
    pending_clip: bool,
    pending_even_odd: bool,
    segments: PathSegs,
    shapes: Vec<ClipShape>,
    clip_edges: usize,
    work: usize,
    /// Path points flattened so far on the page: separate from the clip-edge work, so a complex
    /// clip does not use up the detail a later path may hold (and the other way round).
    points: usize,
    in_text: bool,
    runs: Vec<Run>,
    /// Every painted path with its scope and painted box, visible or not, for whole-scope resizes and copies.
    all_paths: Vec<PaintedPathRecord>,
}

/// What a painting operator paints, and where.
struct PaintInfo<'k> {
    index: usize,
    keyword: &'k [u8],
    stroke_paint: bool,
    fill_paint: bool,
    patterned: bool,
    painted: bool,
    stroking: bool,
    /// The stroke closes its path (`s`, `b`, `b*`).
    closed: bool,
    reach: [f64; 2],
    exact_path: Bounds,
    path_box: Option<[f64; 4]>,
}

impl PaintInfo<'_> {
    /// Both the fill and the stroke paint.
    fn combined(&self) -> bool {
        self.fill_paint && self.stroke_paint
    }

    /// The fill rule is even-odd (`f*`, `B*`, `b*`).
    fn even_odd(&self) -> bool {
        matches!(self.keyword, b"f*" | b"B*" | b"b*")
    }
}

/// How much of a painted path is visible, as the stroke and fill extents are worked out.
struct Extents {
    visible_rect: [f64; 4],
    listed_fill: bool,
    stroke_extent: Option<[f64; 4]>,
    dashed_painted: Option<[f64; 4]>,
}

/// What differs between the runs a painting operator lists.
struct RunShape {
    rect: [f64; 4],
    painted_rect: [f64; 4],
    path_rect: [f64; 4],
    background: bool,
}

fn clip_too_complex() -> EditError {
    EditError::Invalid("a clip on this page is too complex to tell what it hides, so its graphics can't be listed".into())
}

impl PageScan<'_> {
    /// The innermost open scope.
    fn current(&self) -> usize {
        self.stack.last().copied().unwrap_or(0)
    }

    /// Mark the current scope as holding something other than path painting, and break any path
    /// under construction when `breaks_path`.
    fn mark_other(&mut self, breaks_path: bool) {
        let current = self.current();
        self.scopes[current].other = true;
        if breaks_path && self.path_start.is_some() {
            self.path_bad = true;
        }
    }

    /// Take in one content operator.
    fn operator(&mut self, index: usize, op: &Op) -> Result<(), EditError> {
        match op.op.as_slice() {
            b"q" => self.open_scope(index, op),
            b"Q" => {
                self.close_current_scope(index);
                Ok(())
            }
            keyword => self.text_or_path_operator(index, op, keyword),
        }
    }

    fn open_scope(&mut self, index: usize, op: &Op) -> Result<(), EditError> {
        if self.saved.len() >= MAX_DEPTH {
            return Err(EditError::Invalid("the page graphics state is nested too deeply".into()));
        }
        let parent = self.current();
        let piece = self.pieces.pieces_of(op).0;
        let wrap = if self.paste_streams.get(piece).copied().unwrap_or(false) {
            let first = !self.paste_opened[piece];
            self.paste_opened[piece] = true;
            first
        } else {
            self.wrap_streams.get(piece).copied().unwrap_or(false)
        };
        self.scopes.push(Scope {
            start: index,
            end: self.scopes[0].end,
            matrix: self.gfx.matrix,
            parent: Some(parent),
            real: true,
            other: false,
            impure_child: false,
            painted: false,
            hidden_paint: false,
            wrap,
            closed: false,
        });
        let id = self.scopes.len() - 1;
        if self.path_start.is_some() {
            // Do not remove a `q` with the path it happens to contain; the incoming path
            // paints through this scope, so the scope is shared with it.
            self.path_bad = true;
            self.scopes[id].other = true;
        }
        self.saved.push(self.gfx.save());
        self.stack.push(id);
        Ok(())
    }

    fn close_current_scope(&mut self, index: usize) {
        if self.path_start.is_some() {
            let current = self.current();
            self.scopes[current].other = true;
        }
        if let Some(state) = close_scope(&mut self.scopes, &mut self.stack, &mut self.saved, index) {
            self.gfx.restore(state);
        }
        if self.path_start.is_some() {
            self.path_bad = true;
        }
    }

    fn text_or_path_operator(&mut self, index: usize, op: &Op, keyword: &[u8]) -> Result<(), EditError> {
        if keyword == b"BT" {
            self.in_text = true;
            self.mark_other(true);
        } else if keyword == b"ET" {
            self.in_text = false;
            self.mark_other(false);
        } else if keyword == b"Tr" {
            if let Some(mode) = op.operands.first().and_then(Object::as_f64) {
                self.gfx.text_mode = mode as i32;
            }
            self.mark_other(false);
        } else if matches!(keyword, b"Tj" | b"TJ" | b"'" | b"\"") {
            if self.in_text && (4..=7).contains(&self.gfx.text_mode) {
                self.gfx.text_clip = true;
            }
            self.mark_other(true);
        } else if path_operator(keyword) {
            self.path_construction(index, op, keyword);
        } else if keyword == b"W" || keyword == b"W*" {
            self.pending_clip = true;
            self.pending_even_odd = keyword == b"W*";
        } else if matches!(keyword, b"BMC" | b"BDC" | b"EMC") {
            self.marked_content(op, keyword)?;
        } else {
            return self.state_operator(index, op, keyword);
        }
        Ok(())
    }

    /// Take in a path construction operator.
    fn path_construction(&mut self, index: usize, op: &Op, keyword: &[u8]) {
        if matches!(keyword, b"l" | b"c" | b"v" | b"y") && self.segments.current.is_none() {
            return;
        }
        if self.path_start.is_none() {
            self.path_start = Some(index);
            self.path_matrix = self.gfx.matrix;
        }
        let (matrix, matrix_ok) = (self.gfx.matrix, self.gfx.matrix_ok);
        let path = &mut self.path;
        let mut add = |x: f64, y: f64| {
            if matrix_ok {
                let (x, y) = matrix.apply(x, y);
                path.add(x, y);
            }
        };
        self.path_bad |= add_path_points(op, keyword, &mut add);
        if matrix_ok {
            self.segments.record(op, keyword, &matrix);
        } else {
            self.path_ctm_bad = true;
        }
    }

    /// Take in a marked-content operator, which tracks optional content that is hidden.
    fn marked_content(&mut self, op: &Op, keyword: &[u8]) -> Result<(), EditError> {
        match keyword {
            b"BMC" => {
                if self.hidden_oc > 0 {
                    self.hidden_oc += 1;
                }
            }
            b"BDC" => {
                let hidden = if self.hidden_oc == 0 && op.name(0) == Some(b"OC") {
                    let operand = op.operands.get(1).ok_or_else(oc_unknown)?;
                    !oc_visible_operand(self.doc, self.page_dict, &self.oc_cfg, operand)?
                } else {
                    false
                };
                if hidden || self.hidden_oc > 0 {
                    self.hidden_oc += 1;
                }
            }
            b"EMC" => self.hidden_oc = self.hidden_oc.saturating_sub(1),
            _ => {}
        }
        Ok(())
    }

    fn state_operator(&mut self, index: usize, op: &Op, keyword: &[u8]) -> Result<(), EditError> {
        if keyword == b"w" {
            self.gfx.stroke_width = line_width_operator(self.doc, self.gstates.as_ref(), op)?.unwrap_or(self.gfx.stroke_width);
        } else if keyword == b"gs" {
            self.apply_gstate(op)?;
        } else if keyword == b"J" {
            self.gfx.line_cap = line_cap_operator(self.doc, None, op).unwrap_or(self.gfx.line_cap);
        } else if keyword == b"j" {
            self.gfx.line_join = line_join_operator(self.doc, None, op).unwrap_or(self.gfx.line_join);
        } else if keyword == b"M" {
            self.gfx.miter_limit = miter_limit_operator(self.doc, None, op).unwrap_or(self.gfx.miter_limit);
        } else if keyword == b"cs" || keyword == b"CS" {
            self.apply_colour_space(op, keyword)?;
        } else if matches!(keyword, b"g" | b"rg" | b"k") {
            self.gfx.fill_space_paints = true;
            self.gfx.fill_pattern = false;
        } else if matches!(keyword, b"G" | b"RG" | b"K") {
            self.gfx.stroke_space_paints = true;
            self.gfx.stroke_pattern = false;
        } else if keyword == b"scn" || keyword == b"SCN" {
            if op.operands.iter().any(|v| matches!(v, Object::Name(_))) {
                if keyword == b"scn" {
                    self.gfx.fill_pattern = true;
                } else {
                    self.gfx.stroke_pattern = true;
                }
            }
        } else if keyword == b"d" {
            self.apply_dash(op);
        } else if keyword == b"cm" {
            apply_matrix(&mut self.gfx.matrix, &mut self.gfx.matrix_ok, op);
            if self.path_start.is_some() && !self.gfx.matrix_ok {
                self.path_ctm_bad = true;
            }
        } else if keyword == b"n" || paint_operator(keyword) {
            self.paint(index, keyword)?;
        } else if keyword == b"Do" || keyword == b"sh" || keyword == b"BI" {
            // The parser reads an inline image as one `BI` operator (data included), like a `Do`.
            // These paint without ending the current path; a path that spans them can't be edited
            // independently, so keep it and its start, marked as not independently editable.
            self.mark_other(true);
        } else if !graphics_operator(keyword) {
            self.mark_other(true);
        }
        Ok(())
    }

    /// Take in a `gs` operator's ExtGState.
    fn apply_gstate(&mut self, op: &Op) -> Result<(), EditError> {
        let Some(Object::Name(name)) = op.operands.first() else { return Ok(()) };
        let key = name.to_vec();
        let state = if let Some(entry) = self.gstate_cache.get(&key) {
            entry.clone()
        } else {
            let parsed = parse_gstate(self.doc, self.gstates.as_ref(), &key, &mut self.dash_entries)?;
            if self.dash_entries > MAX_DASH_ENTRIES {
                return Err(EditError::Invalid("the page uses too many dash entries, so its graphics can't be listed".into()));
            }
            self.gstate_cache.insert(key, parsed.clone());
            parsed
        };
        let gfx = &mut self.gfx;
        gfx.stroke_width = state.line_width.unwrap_or(gfx.stroke_width);
        gfx.line_cap = state.line_cap.unwrap_or(gfx.line_cap);
        gfx.line_join = state.line_join.unwrap_or(gfx.line_join);
        gfx.miter_limit = state.miter_limit.unwrap_or(gfx.miter_limit);
        gfx.fill_alpha = state.fill_alpha.unwrap_or(gfx.fill_alpha);
        gfx.stroke_alpha = state.stroke_alpha.unwrap_or(gfx.stroke_alpha);
        if let Some((array, phase)) = state.dash {
            gfx.dash = array;
            gfx.dash_phase = phase;
        }
        Ok(())
    }

    /// Take in a `cs` or `CS` operator.
    fn apply_colour_space(&mut self, op: &Op, keyword: &[u8]) -> Result<(), EditError> {
        let paints = match op.name(0) {
            None => true,
            Some(name) => match self.space_cache.get(name) {
                Some(&paints) => paints,
                None => match colour_space_paints(self.doc, self.spaces.as_ref(), name, &mut self.work) {
                    Some(paints) => {
                        self.space_cache.insert(name.to_vec(), paints);
                        paints
                    }
                    None => {
                        return Err(EditError::Invalid(
                            "the page's colour spaces are too complex to tell what paints, so its graphics can't be listed".into(),
                        ));
                    }
                },
            },
        };
        if keyword == b"cs" {
            self.gfx.fill_space_paints = paints;
            self.gfx.fill_pattern = false;
        } else {
            self.gfx.stroke_space_paints = paints;
            self.gfx.stroke_pattern = false;
        }
        Ok(())
    }

    /// Take in a `d` operator.
    fn apply_dash(&mut self, op: &Op) {
        match dash_operator(op) {
            Some((array, phase)) => {
                self.gfx.dash = Arc::from(array);
                self.gfx.dash_phase = phase;
            }
            // An invalid dash array draws solid; only a malformed `d` leaves the old pattern.
            None if op.operands.first().is_some_and(|v| matches!(v, Object::Array(_))) => {
                self.gfx.dash = Arc::from([]);
                self.gfx.dash_phase = 0.0;
            }
            None => {}
        }
    }

    /// Take in a painting operator (or `n`), which ends the path under construction.
    fn paint(&mut self, index: usize, keyword: &[u8]) -> Result<(), EditError> {
        let info = self.paint_info(index, keyword)?;
        if let Some(bounds) = self.painted_bounds(&info) {
            if info.painted {
                self.all_paths.push(PaintedPathRecord {
                    start: self.path_start.unwrap_or(index),
                    end: index + 1,
                    matrix: self.path_matrix,
                    bounds,
                    stroke_paint: info.stroke_paint,
                    patterned: info.patterned,
                });
            }
            // A path can paint and set a clip in the same operator (`re W f`): include it in
            // the inventory when it paints, while still applying its clip. A stroked line has
            // no area of its own, so its own box (possibly flat) comes from `path`.
            if let Some(rect) = self.visible_rect_of(&info, bounds)? {
                self.list_visible(&info, bounds, rect)?;
            }
            if self.work > MAX_CLIP_WORK {
                return Err(clip_too_complex());
            }
            // A clip is the path, not the area a stroke paints over it.
            if self.pending_clip {
                self.apply_clip(index, info.path_box)?;
            }
        } else if self.pending_clip {
            self.apply_empty_clip(index)?;
        }
        if self.pending_clip {
            self.gfx.clip_origin = Some(index);
        }
        self.pending_clip = false;
        self.path = Bounds::new();
        self.path_start = None;
        self.path_bad = false;
        self.path_ctm_bad = false;
        self.segments.clear();
        Ok(())
    }

    /// What the painting operator `keyword` paints, refusing a page whose path can't be read.
    fn paint_info<'k>(&mut self, index: usize, keyword: &'k [u8]) -> Result<PaintInfo<'k>, EditError> {
        let paint_command = paint_operator(keyword) && !self.in_text;
        let gfx = &self.gfx;
        let stroke_paint = matches!(keyword, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*") && gfx.stroke_alpha > 0.0 && gfx.stroke_space_paints;
        let fill_paint = matches!(keyword, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*") && gfx.fill_alpha > 0.0 && gfx.fill_space_paints;
        let patterned = (fill_paint && gfx.fill_pattern) || (stroke_paint && gfx.stroke_pattern);
        let active_paint = paint_command && (stroke_paint || fill_paint);
        if self.hidden_oc == 0 && active_paint && self.path_ctm_bad {
            return Err(EditError::Invalid("a path on this page uses a transform that can't be read, so its graphics can't be listed".into()));
        }
        if self.hidden_oc == 0 && active_paint && self.path_bad {
            return Err(EditError::Invalid("a path on this page spans other operators, so its graphics can't be listed".into()));
        }
        if self.hidden_oc == 0 && active_paint && self.segments.bad {
            return Err(EditError::Invalid("a path on this page can't be read, so its graphics can't be listed".into()));
        }
        let painted = active_paint && !self.path_bad;
        if self.hidden_oc == 0 && painted && self.gfx.text_clip && self.path_start.is_some() {
            return Err(EditError::Invalid("text clipping on this page can't be resolved, so its graphics can't be listed".into()));
        }
        // A hidden paint still separates hidden and visible artwork even when its path could
        // not be listed.
        if self.hidden_oc > 0 && paint_operator(keyword) {
            for &id in &self.stack {
                self.scopes[id].hidden_paint = true;
            }
        }
        let stroking = stroke_paint;
        let reach = if stroking { stroke_reach(self.gfx.stroke_width, &self.gfx.matrix) } else { [0.0; 2] };
        let exact_path = self.segments.bounds();
        let path_box = exact_path.rect().or_else(|| self.path.rect());
        Ok(PaintInfo {
            index,
            keyword,
            stroke_paint,
            fill_paint,
            patterned,
            painted,
            stroking,
            closed: matches!(keyword, b"s" | b"b" | b"b*"),
            reach,
            exact_path,
            path_box,
        })
    }

    /// The box the painted path occupies, stroke included, when it paints anything.
    fn painted_bounds(&self, info: &PaintInfo) -> Option<[f64; 4]> {
        if !info.stroking {
            return info.path_box;
        }
        let gfx = &self.gfx;
        // A lone move or a solid point-only stroke with butt or projecting-square caps
        // paints nothing (only a round cap draws a dot).
        let has_segment = self.segments.segs.iter().any(|seg| !matches!(seg, Seg::Move(_)));
        let point_only = info.exact_path.any_rect().is_none_or(|r| r[0] == r[2] && r[1] == r[3]);
        if gfx.dash.is_empty() && (!has_segment || (point_only && gfx.line_cap != 1)) {
            return None;
        }
        let stroked = |reach: [f64; 2]| {
            info.exact_path.stroked_rect(reach).or_else(|| self.path.stroked_rect(reach)).map(|mut rect| {
                for (x, y) in miter_points(&self.segments.segs, &gfx.matrix, gfx.stroke_width, info.closed, gfx.line_join, gfx.miter_limit) {
                    rect[0] = rect[0].min(x);
                    rect[1] = rect[1].min(y);
                    rect[2] = rect[2].max(x);
                    rect[3] = rect[3].max(y);
                }
                rect
            })
        };
        // A positive width too small to grow the box in f64 still paints; keep a floor
        // reach so such a stroke is listed rather than silently skipped.
        stroked(info.reach).or_else(|| stroked([HAIRLINE_REACH; 2]))
    }

    /// The part of the painted path the clip leaves visible, if any.
    fn visible_rect_of(&mut self, info: &PaintInfo, bounds: [f64; 4]) -> Result<Option<[f64; 4]>, EditError> {
        if !info.painted || self.hidden_oc != 0 {
            return Ok(None);
        }
        let Some(rect) = intersection(bounds, self.gfx.clip) else { return Ok(None) };
        let shape_head = self.gfx.shape_head;
        match shapes_meet(&self.shapes, shape_head, rect, &mut self.work) {
            Some(true) if info.stroking && (shape_head.is_some() || bounds != rect) => self.clipped_stroke_rect(info, rect),
            Some(true) => Ok(Some(rect)),
            Some(false) => Ok(None),
            None if info.fill_paint => Ok(Some(rect)),
            None => Err(clip_too_complex()),
        }
    }

    /// Whether the stroke's ink meets the clip region inside `rect`.
    fn clipped_stroke_meets(&mut self, info: &PaintInfo, rect: [f64; 4]) -> Option<bool> {
        let gfx = &self.gfx;
        let region = ClipRegion { rect, shapes: &self.shapes, head: gfx.shape_head };
        if gfx.dash.is_empty() {
            let stroke = StrokeGeometry { segs: &self.segments.segs, closed: info.closed, reach: info.reach, matrix: &gfx.matrix, cap: 0 };
            let miter = MiterJoin { width: gfx.stroke_width, join: gfx.line_join, limit: gfx.miter_limit };
            solid_stroke_meets(&stroke, &miter, &region, &mut self.work)
        } else {
            let stroke = StrokeGeometry { segs: &self.segments.segs, closed: info.closed, reach: info.reach, matrix: &gfx.matrix, cap: gfx.line_cap };
            dashed_stroke_meets(&stroke, &gfx.dash, gfx.dash_phase, &region, &mut self.work)
        }
    }

    /// The visible part of a stroked path whose box `rect` meets the clip, when the clip is clipping it.
    fn clipped_stroke_rect(&mut self, info: &PaintInfo, rect: [f64; 4]) -> Result<Option<[f64; 4]>, EditError> {
        let stroke_visible = self.clipped_stroke_meets(info, rect);
        if info.combined() && stroke_visible != Some(true) {
            let (fill_visible, _) = visible_fill_bounds_for(
                &self.segments,
                matches!(info.keyword, b"B*" | b"b*"),
                &self.shapes,
                self.gfx.shape_head,
                rect,
                &mut self.points,
                &mut self.work,
            )?;
            if fill_visible.is_some() || stroke_visible == Some(false) {
                Ok(fill_visible)
            } else {
                // The fill does not establish visibility and the stroke cannot
                // be decided: keep that uncertainty instead of hiding the graphic.
                Err(clip_too_complex())
            }
        } else {
            match stroke_visible {
                Some(true) => Ok(Some(rect)),
                Some(false) => Ok(None),
                None => Err(clip_too_complex()),
            }
        }
    }

    /// List the visible part `rect` of the painted path.
    fn list_visible(&mut self, info: &PaintInfo, bounds: [f64; 4], rect: [f64; 4]) -> Result<(), EditError> {
        let combined = info.combined();
        let fill_only = info.painted && !info.stroking;
        // A non-rectangular clip's bounding box spans more than the region it leaves
        // visible, so only a rectangular clip can make a fill the page's background.
        let background_candidate = info.fill_paint && self.gfx.shape_head.is_none() && covers_page(self.gfx.clip, self.crop, rect);
        let mut extents = Extents { visible_rect: rect, listed_fill: true, stroke_extent: None, dashed_painted: None };
        if info.painted && info.stroking {
            self.stroke_extents(info, rect, &mut extents)?;
        }
        if extents.listed_fill && (fill_only || combined || background_candidate) {
            self.list_fill(info, bounds, rect, background_candidate, &mut extents)?;
        } else if extents.listed_fill {
            let path_rect = info.path_box.or_else(|| self.path.any_rect()).unwrap_or(bounds);
            let shape = RunShape { rect: extents.visible_rect, painted_rect: bounds, path_rect, background: background_candidate };
            self.push_run(info, shape, extents.dashed_painted)?;
        }
        Ok(())
    }

    /// Work out the extent of the visible stroke of the painted path inside `rect`.
    fn stroke_extents(&mut self, info: &PaintInfo, rect: [f64; 4], extents: &mut Extents) -> Result<(), EditError> {
        let combined = info.combined();
        let extent = if self.gfx.dash.is_empty() {
            Some(rect)
        } else {
            let stroke = StrokeGeometry {
                segs: &self.segments.segs,
                closed: info.closed,
                reach: info.reach,
                matrix: &self.gfx.matrix,
                cap: self.gfx.line_cap,
            };
            let Some(extent) = dashed_stroke_bounds(&stroke, &self.gfx.dash, self.gfx.dash_phase, &mut self.work) else {
                return Err(EditError::Invalid("a dashed stroke on this page can't be measured, so its graphics can't be listed".into()));
            };
            if !combined {
                extents.dashed_painted = extent;
            }
            extent.and_then(|extent| intersection(extent, rect))
        };
        if combined {
            extents.stroke_extent = extent;
        } else {
            match extent {
                Some(extent) => extents.visible_rect = extent,
                None => extents.listed_fill = false,
            }
        }
        Ok(())
    }

    /// List the visible fill of the painted path (or the page-covering rectangle it may be).
    fn list_fill(
        &mut self,
        info: &PaintInfo,
        bounds: [f64; 4],
        rect: [f64; 4],
        background_candidate: bool,
        extents: &mut Extents,
    ) -> Result<(), EditError> {
        let combined = info.combined();
        let fill_only = info.painted && !info.stroking;
        let mut polys = Vec::new();
        if fill_only || combined {
            let (fill_bounds, refined) =
                visible_fill_bounds_for(&self.segments, info.even_odd(), &self.shapes, self.gfx.shape_head, rect, &mut self.points, &mut self.work)?;
            polys = refined;
            if combined {
                match (fill_bounds, extents.stroke_extent) {
                    (Some(fill), Some(stroke)) => extents.visible_rect = union(fill, stroke),
                    (Some(fill), None) => extents.visible_rect = fill,
                    (None, Some(stroke)) => extents.visible_rect = stroke,
                    (None, None) => extents.listed_fill = false,
                }
            } else {
                match fill_bounds {
                    Some(fill) => extents.visible_rect = fill,
                    None => extents.listed_fill = false,
                }
            }
        }
        let even_odd_fill = info.even_odd();
        let full_fill = if fill_only && even_odd_fill && polys.len() > 1 {
            visible_fill_bounds(&polys, true, &[], None, [-MAX_COORDINATE, -MAX_COORDINATE, MAX_COORDINATE, MAX_COORDINATE], true, &mut self.work)
                .and_then(|b| b)
                .or_else(|| polygons_bounds(&polys))
        } else {
            polygons_bounds(&polys)
        };
        if !extents.listed_fill
            && fill_only
            && info.exact_path.rect().is_none()
            && info.exact_path.any_rect().is_some()
            && polys.iter().any(|poly| poly.len() >= 2)
        {
            return Err(EditError::Invalid("a zero-area filled path on this page can't be listed as a graphic".into()));
        }
        if !extents.listed_fill {
            return Ok(());
        }
        let raw_path_rect = info.path_box.or_else(|| self.path.any_rect()).unwrap_or(bounds);
        let painted_rect = if fill_only { full_fill.unwrap_or(bounds) } else { bounds };
        let path_rect = if fill_only && even_odd_fill { full_fill.unwrap_or(raw_path_rect) } else { raw_path_rect };
        // Only one filled rectangle is the shortcut: under either fill rule, an
        // outline with a cutout paints less than its box covers.
        let background = background_candidate && polys.len() == 1 && axis_rect(&polys[0]).is_some_and(|r| covers_page(self.gfx.clip, self.crop, r));
        let shape = RunShape { rect: extents.visible_rect, painted_rect, path_rect, background };
        self.push_run(info, shape, extents.dashed_painted)
    }

    /// List the painted path as a run, refusing a page with too many.
    fn push_run(&mut self, info: &PaintInfo, shape: RunShape, dashed_painted: Option<[f64; 4]>) -> Result<(), EditError> {
        if self.runs.len() >= MAX_PAGE_GRAPHICS {
            return Err(EditError::Invalid(format!("the page paints more than {MAX_PAGE_GRAPHICS} graphics")));
        }
        let scope = self.current();
        self.scopes[scope].painted = true;
        self.retained_clip_records = self.retained_clip_records.saturating_add(self.gfx.clip_layers.len());
        if self.retained_clip_records > MAX_RETAINED_CLIP_RECORDS {
            return Err(EditError::Invalid("this page has too many clip paths to list its graphics".into()));
        }
        let gfx = &self.gfx;
        self.runs.push(Run {
            start: self.path_start.unwrap_or(info.index),
            end: info.index + 1,
            rect: shape.rect,
            painted_rect: shape.painted_rect,
            path_rect: shape.path_rect,
            scope,
            matrix: self.path_matrix,
            dash_matrix: gfx.matrix,
            clip: gfx.clip,
            clip_before_crop: gfx.clip_before_crop,
            clip_layers: gfx.clip_layers.clone(),
            clip_origin: gfx.clip_origin,
            dash: (info.stroking && !info.fill_paint && !gfx.dash.is_empty()).then_some((Arc::clone(&gfx.dash), gfx.dash_phase)),
            paint_dash: (info.stroking && !gfx.dash.is_empty()).then_some((Arc::clone(&gfx.dash), gfx.dash_phase)),
            patterned: info.patterned,
            reach: info.reach,
            cap: gfx.line_cap,
            stroke: info.stroking.then_some(StrokeRun {
                width: gfx.stroke_width,
                join: gfx.line_join,
                limit: gfx.miter_limit,
                closed: info.closed,
                reach: info.reach,
            }),
            fills: info.fill_paint,
            strokes: info.stroke_paint,
            dashed_painted,
            clip_shape: gfx.shape_head,
            background: shape.background,
            outline: gfx.shape_head.is_some(),
        });
        Ok(())
    }

    /// Intersect the clip with the path just painted (or ended with `n`), whose box is `path_box`.
    fn apply_clip(&mut self, index: usize, path_box: Option<[f64; 4]>) -> Result<(), EditError> {
        if self.path_bad || self.segments.bad || self.path_ctm_bad {
            return Err(EditError::Invalid("a clip on this page can't be read, so its graphics can't be listed".into()));
        }
        // Anything but one axis-aligned rectangle is also kept as an outline, so what
        // it hides is not listed.
        let polygons = subpaths(&self.segments.segs, &mut self.points)
            .ok_or_else(|| EditError::Invalid("a clip on this page is too detailed to tell what it hides, so its graphics can't be listed".into()))?;
        let no_curves = !self.segments.segs.iter().any(|seg| matches!(seg, Seg::Curve(..)));
        let axis = if polygons.len() == 1 && no_curves { axis_rect(&polygons[0]) } else { None };
        let raw_clip = axis.or(path_box);
        if let Some(rect) = axis {
            self.gfx.clip = intersection(self.gfx.clip, rect).unwrap_or([0.0; 4]);
        } else {
            self.gfx.clip = path_box.and_then(|path| intersection(self.gfx.clip, path)).unwrap_or([0.0; 4]);
            self.add_clip_shape(&polygons)?;
        }
        self.gfx.clip_before_crop = Some(match (self.gfx.clip_before_crop, raw_clip) {
            (Some(old), Some(rect)) => intersection(old, rect).unwrap_or([0.0; 4]),
            (None, Some(rect)) => rect,
            _ => [0.0; 4],
        });
        self.gfx.clip_layers.push((index, raw_clip.unwrap_or([0.0; 4])));
        Ok(())
    }

    /// Keep the non-rectangular clip made of `polygons` as a shape, newest first.
    fn add_clip_shape(&mut self, polygons: &[Vec<P>]) -> Result<(), EditError> {
        let edges: Vec<[f64; 4]> = polygons
            .iter()
            .flat_map(|poly| (0..poly.len()).map(|i| (poly[i], poly[(i + 1) % poly.len()])))
            .map(|(a, b)| [a.0, a.1, b.0, b.1])
            .collect();
        self.clip_edges += edges.len();
        if self.clip_edges > MAX_CLIP_EDGES {
            return Err(clip_too_complex());
        }
        let bbox = polygons.iter().flatten().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
            [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
        });
        self.shapes.push(ClipShape { edges, even_odd: self.pending_even_odd, bbox, parent: self.gfx.shape_head });
        self.gfx.shape_head = Some(self.shapes.len() - 1);
        Ok(())
    }

    /// A clip made by a path that paints nothing and has no area.
    fn apply_empty_clip(&mut self, index: usize) -> Result<(), EditError> {
        if self.path_bad || self.segments.bad || self.path_ctm_bad {
            return Err(EditError::Invalid("a clip on this page can't be read, so its graphics can't be listed".into()));
        }
        // A zero-width or zero-height clip path still clips a pixel-wide region in the
        // renderer, which this scanner cannot measure; a genuinely empty path clips all.
        if self.segments.segs.iter().any(|seg| !matches!(seg, Seg::Move(_))) {
            return Err(EditError::Invalid("a degenerate clip on this page can't be measured, so its graphics can't be listed".into()));
        }
        self.gfx.clip = [0.0; 4];
        self.gfx.clip_before_crop = Some([0.0; 4]);
        self.gfx.clip_layers.push((index, [0.0; 4]));
        Ok(())
    }
}

/// A painted path: its operator range, the transform it was built under and what it paints.
struct PaintedPathRecord {
    start: usize,
    end: usize,
    matrix: Matrix,
    bounds: [f64; 4],
    stroke_paint: bool,
    patterned: bool,
}

/// The painted paths whose start lies within `scope`. `paths` is in operator order.
fn paths_within<'a>(paths: &'a [PaintedPathRecord], scope: &Scope) -> &'a [PaintedPathRecord] {
    let lo = paths.partition_point(|path| path.start < scope.start);
    let hi = paths.partition_point(|path| path.start < scope.end);
    &paths[lo..hi]
}

/// One graphic per outermost pure scope, its runs merged; runs outside any pure scope stay
/// separate. Page-spanning artwork is split back into its paths so the icons printed into it
/// stay selectable, while its background path is skipped.
fn collect_graphics(
    ops: &[Op],
    runs: &[Run],
    scopes: &[Scope],
    crop: [f64; 4],
    all_paths: &[PaintedPathRecord],
    shapes: Arc<Vec<ClipShape>>,
) -> Result<Vec<PageGraphic>, EditError> {
    let ctms = ctm_states(ops);
    // all_paths is recorded in operator order, so its path ranges are already sorted: a scope's
    // members are the painted paths whose start lies between the scope's own start and end.
    let scope_members = |scope: usize| -> Vec<(usize, usize, Matrix)> {
        let s = &scopes[scope];
        paths_within(all_paths, s).iter().map(|path| (path.start, path.end, path.matrix)).collect()
    };
    let scope_members_cut = |scope: usize| -> bool {
        let s = &scopes[scope];
        paths_within(all_paths, s).iter().any(|path| rect_cut_by_crop(path.bounds, crop))
    };
    let scope_strokes = |scope: usize| -> Vec<bool> {
        let s = &scopes[scope];
        paths_within(all_paths, s).iter().map(|path| path.stroke_paint).collect()
    };
    let scope_patterned = |scope: usize| -> bool {
        let s = &scopes[scope];
        paths_within(all_paths, s).iter().any(|path| path.patterned)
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
                        member_strokes: vec![runs[i].strokes],
                        run_boxes: vec![(runs[i].path_rect, runs[i].painted_rect)],
                        run_visible: vec![runs[i].rect],
                        run_clips: vec![runs[i].clip],
                        run_strokes: vec![runs[i].stroke],
                        run_dashes: vec![runs[i].dash.clone().map(|(dash, phase)| (dash, phase, runs[i].reach, runs[i].cap, runs[i].dash_matrix))],
                        paint_dashes: vec![
                            runs[i].paint_dash.clone().map(|(dash, phase)| (dash, phase, runs[i].reach, runs[i].cap, runs[i].dash_matrix)),
                        ],
                        run_fills: vec![runs[i].fills],
                        run_stroke_paints: vec![runs[i].strokes],
                        run_dashed_painted: vec![runs[i].dashed_painted],
                        run_clip_heads: vec![runs[i].clip_shape],
                        clip_shapes: Arc::clone(&shapes),
                        matrix: runs[i].matrix,
                        outline: runs[i].outline,
                        own_clip: false,
                        patterned: runs[i].patterned,
                        members_cut: false,
                    });
                }
            }
        } else {
            let s = &scopes[scope];
            let paths = members.iter().map(|i| (runs[*i].start, runs[*i].end, runs[*i].matrix)).collect();
            let run_boxes = members.iter().map(|i| (runs[*i].path_rect, runs[*i].painted_rect)).collect();
            let run_visible = members.iter().map(|i| runs[*i].rect).collect();
            let run_clips = members.iter().map(|i| runs[*i].clip).collect();
            let run_strokes = members.iter().map(|i| runs[*i].stroke).collect();
            let run_dashes = members
                .iter()
                .map(|i| runs[*i].dash.clone().map(|(dash, phase)| (dash, phase, runs[*i].reach, runs[*i].cap, runs[*i].dash_matrix)))
                .collect();
            let paint_dashes = members
                .iter()
                .map(|i| runs[*i].paint_dash.clone().map(|(dash, phase)| (dash, phase, runs[*i].reach, runs[*i].cap, runs[*i].dash_matrix)))
                .collect();
            let run_fills = members.iter().map(|i| runs[*i].fills).collect();
            let run_stroke_paints = members.iter().map(|i| runs[*i].strokes).collect();
            let run_dashed_painted = members.iter().map(|i| runs[*i].dashed_painted).collect();
            let run_clip_heads = members.iter().map(|i| runs[*i].clip_shape).collect();
            let path_rect = members.iter().fold(runs[members[0]].path_rect, |u, i| union(u, runs[*i].path_rect));
            let painted_rect = members.iter().fold(runs[members[0]].painted_rect, |u, i| union(u, runs[*i].painted_rect));
            let tight = transformed_own_clip(ops, s.start, rect, Matrix::IDENTITY, &ctms)?;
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
                member_strokes: scope_strokes(scope),
                run_boxes,
                run_visible,
                run_clips,
                run_strokes,
                run_dashes,
                paint_dashes,
                run_fills,
                run_stroke_paints,
                run_dashed_painted,
                run_clip_heads,
                clip_shapes: Arc::clone(&shapes),
                matrix: s.matrix,
                outline: members.iter().any(|i| runs[*i].outline),
                own_clip,
                patterned: scope_patterned(scope) || members.iter().any(|i| runs[*i].patterned),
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
                member_strokes: vec![runs[i].strokes],
                run_boxes: vec![(runs[i].path_rect, runs[i].painted_rect)],
                run_visible: vec![runs[i].rect],
                run_clips: vec![runs[i].clip],
                run_strokes: vec![runs[i].stroke],
                run_dashes: vec![runs[i].dash.clone().map(|(dash, phase)| (dash, phase, runs[i].reach, runs[i].cap, runs[i].dash_matrix))],
                paint_dashes: vec![runs[i].paint_dash.clone().map(|(dash, phase)| (dash, phase, runs[i].reach, runs[i].cap, runs[i].dash_matrix))],
                run_fills: vec![runs[i].fills],
                run_stroke_paints: vec![runs[i].strokes],
                run_dashed_painted: vec![runs[i].dashed_painted],
                run_clip_heads: vec![runs[i].clip_shape],
                clip_shapes: Arc::clone(&shapes),
                matrix: runs[i].matrix,
                outline: runs[i].outline,
                own_clip: false,
                patterned: runs[i].patterned,
                members_cut: false,
            });
        }
    }
    Ok(out)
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
    // At scale 0 only each run's stroke reach is left. A span below the reach cannot carry a
    // visible path, but miters can make the reaches of different runs asymmetric, so the union's
    // attainable minimum can lie at a positive scale. Find that minimum before refusing; a span
    // equal to it is still reachable when the paths with the largest reach stay flat and the
    // others within that reach, as before.
    let tol = 1e-6 * span.max(1.0);
    let base = span_at(0.0);
    if span <= base {
        let too_small = || EditError::Invalid("the graphic is too small for its stroke width".into());
        // `span_at` is convex: the union of the runs' affine extents. Its minimum can lie past
        // zero when opposing miter tips meet; bracket it and search the bracket.
        let mut probe = 1.0;
        while span_at(probe) < base && probe < MAX_COORDINATE {
            probe = (probe * 2.0).min(MAX_COORDINATE);
        }
        let (mut lo, mut hi) = (0.0, probe);
        for _ in 0..160 {
            let third = (hi - lo) / 3.0;
            let m1 = lo + third;
            let m2 = hi - third;
            if span_at(m1) < span_at(m2) {
                hi = m2;
            } else {
                lo = m1;
            }
        }
        let min_scale = (lo + hi) / 2.0;
        let min_span = span_at(min_scale);
        if min_span < base - tol {
            if min_span > span + tol {
                return Err(too_small());
            }
            if (min_span - span).abs() <= tol && min_scale > 0.0 {
                return Ok((min_scale, start - min_at(min_scale)));
            }
            let mut hi = min_scale.max(1.0);
            while span_at(hi) < span {
                if hi >= MAX_COORDINATE {
                    if min_scale > 0.0 && span < base - tol {
                        let mut lo = 0.0;
                        let mut hi = min_scale;
                        for _ in 0..80 {
                            let mid = (lo + hi) / 2.0;
                            if span_at(mid) > span {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        let scale = (lo + hi) / 2.0;
                        if scale > 0.0 && (span_at(scale) - span).abs() <= tol {
                            return Ok((scale, start - min_at(scale)));
                        }
                    }
                    return Err(too_small());
                }
                hi = (hi * 2.0).min(MAX_COORDINATE);
            }
            let mut lo = min_scale;
            for _ in 0..80 {
                let mid = (lo + hi) / 2.0;
                if span_at(mid) < span {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let scale = (lo + hi) / 2.0;
            if scale <= 0.0 || (span_at(scale) - span).abs() > tol {
                return Err(too_small());
            }
            return Ok((scale, start - min_at(scale)));
        }
        if base - span > tol {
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
        if scale > 0.0 && (span_at(scale) - span).abs() <= tol {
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
    reconcile_empty_marks(doc, &contents)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Drop `/PCMark` from a mark stream that no longer paints anything, so removing its graphics
/// does not leave a stale mark reported on the page.
fn reconcile_empty_marks(doc: &mut Document, contents: &Object) -> Result<(), EditError> {
    let entries: Vec<Object> = match contents {
        Object::Array(list) => list.clone(),
        other => vec![other.clone()],
    };
    let mut empty = Vec::new();
    for entry in entries {
        let Object::Ref(r) = entry else { continue };
        let resolved = doc.get(r);
        let Object::Stream(stream) = &*resolved else { continue };
        let Some(tag) = stream.dict.name(b"PCMark") else { continue };
        if tag == b"Wrap" {
            continue;
        }
        let limit = pdfcraft_cos::MAX_PAGE_DECODED.max(stream.raw.len().saturating_mul(16));
        let Ok(bytes) = stream.decoded_within(limit) else { continue };
        let pieces = pdfcraft_content::Pieces::join(&[bytes.as_slice()]);
        let ops = pieces.parse().ops;
        let paints = ops.iter().any(|op| {
            matches!(
                op.op.as_slice(),
                b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"Do" | b"sh" | b"BI" | b"Tj" | b"TJ" | b"'" | b"\""
            )
        });
        if !paints {
            empty.push(r);
        }
    }
    for r in empty {
        doc.update_dict(r, |d| {
            d.remove(b"PCMark");
        })?;
    }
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

/// The CTM in effect after the operators `start..end`, starting from the CTM at `start`.
fn ctm_after(ops: &[Op], ctms: &[Option<Matrix>], start: usize, end: usize) -> Option<Matrix> {
    let mut state = ctms.get(start).copied().flatten()?;
    let mut stack = Vec::new();
    for op in ops.get(start..end)? {
        match op.op.as_slice() {
            b"q" => stack.push(state),
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    state = saved;
                }
            }
            b"cm" => {
                let m = op.nums::<6>()?;
                if !m.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
                    return None;
                }
                state = Matrix(m).then(&state);
            }
            _ => {}
        }
    }
    Some(state)
}

/// The box of a clipping path in page space, with its curve control points (a close bound).
/// Each construction operator is mapped by the CTM in effect at that operator, so an intervening
/// `cm` is accounted for.
fn path_bounds(ops: &[Op], first: usize, end: usize, ctms: &[Option<Matrix>]) -> Option<[f64; 4]> {
    let mut b = Bounds::new();
    for (offset, op) in ops.get(first..end)?.iter().enumerate() {
        if !path_operator(op.op.as_slice()) || op.is("h") {
            continue;
        }
        let matrix = ctms.get(first + offset).copied().flatten()?;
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
fn transformed_own_clip(
    ops: &[Op],
    start: usize,
    rect: [f64; 4],
    change: Matrix,
    ctms: &[Option<Matrix>],
) -> Result<Option<(usize, usize, Vec<Op>)>, EditError> {
    if !ops.get(start).is_some_and(|op| op.is("q")) {
        return Ok(None);
    }
    let Some(before_n) = start.checked_sub(1) else { return Ok(None) };
    if !ops.get(before_n).is_some_and(|op| op.is("n")) {
        return Ok(None);
    }
    let Some(end) = start.checked_sub(2) else { return Ok(None) };
    if !ops.get(end).is_some_and(|op| matches!(op.op.as_slice(), b"W" | b"W*")) {
        return Ok(None);
    }
    let mut first = end;
    while first > 0 {
        let op = ops[first - 1].op.as_slice();
        if path_operator(op) || clip_path_state_operator(op) || matches!(op, b"W" | b"W*") {
            first -= 1;
        } else {
            break;
        }
    }
    if !ops[first..end].iter().any(|op| path_operator(op.op.as_slice())) {
        return Ok(None);
    }
    if !clip_serves_only(ops, start) {
        return Ok(None);
    }
    let unsafe_clip = || EditError::Invalid("the graphic's clipping path can't be transformed safely".into());
    let clip = path_bounds(ops, first, end, ctms).ok_or_else(unsafe_clip)?;
    // The clip may be a little larger than the painted paths (a box with a margin), but not a
    // section or page clip shared with other content.
    if clip[0] > rect[0] + 0.5 || clip[1] > rect[1] + 0.5 || clip[2] < rect[2] - 0.5 || clip[3] < rect[3] - 0.5 {
        return Ok(None);
    }
    let tolerance = (0.25 * (rect[2] - rect[0]).min(rect[3] - rect[1])).max(2.0);
    if [rect[0] - clip[0], rect[1] - clip[1], clip[2] - rect[2], clip[3] - rect[3]].iter().any(|gap| *gap > tolerance) {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(end - first + 1);
    for (offset, op) in ops[first..end].iter().enumerate() {
        if !path_operator(op.op.as_slice()) {
            out.push(op.clone());
            continue;
        }
        if op.is("h") {
            out.push(Op::new("h", vec![]));
            continue;
        }
        let ctm = ctms.get(first + offset).and_then(|ctm| *ctm).ok_or_else(unsafe_clip)?;
        let local = ctm.then(&change).then(&ctm.invert().ok_or_else(unsafe_clip)?);
        if !local.0.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
            return Err(unsafe_clip());
        }
        out.extend(transform_path_op(op, &local).ok_or_else(unsafe_clip)?);
    }
    Ok(Some((first, end, out)))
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
    let scale = expected.0.iter().chain(change.0.iter()).chain(local.0.iter()).fold(1.0_f64, |m, v| m.max(v.abs()));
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
    let ctms = if targets.scopes.is_empty() && targets.runs.is_empty() { Vec::new() } else { ctm_states(&ops) };
    let inverse_change = change.invert().ok_or_else(|| EditError::Invalid("the graphic transform is degenerate".into()))?;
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
        if let Some((first, clip_end, path)) = transformed_own_clip(&ops, start, rect, change, &ctms)? {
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
        // Wrapping the run with `cm` also changes the CTM under which an intervening `gs`
        // establishes CTM-dependent state (a soft mask, for one), and the closing `cm` does not
        // restore that state. Refuse this shared run instead of changing later artwork.
        if ops.get(start..end).is_some_and(|range| range.iter().any(|op| matches!(op.op.as_slice(), b"gs" | b"Do" | b"sh" | b"BI"))) {
            return Err(EditError::Invalid("a graphic that establishes CTM-dependent state can't be moved or resized".into()));
        }
        let open = conjugated(&local, &change)?;
        let end_ctm = if end < ops.len() {
            ctms.get(end).and_then(|ctm| *ctm).ok_or_else(|| EditError::Invalid("the graphic transform cannot be read".into()))?
        } else {
            ctm_after(&ops, &ctms, start, end).ok_or_else(|| EditError::Invalid("the graphic transform cannot be read".into()))?
        };
        let close = conjugated(&end_ctm, &inverse_change)?;
        // Fold into a matching `cm` pair an earlier move put directly around this run, so
        // repeated nudges reuse the pair instead of adding operators each time.
        let old_open = start.checked_sub(1).and_then(|i| ops.get(i)).filter(|op| op.is("cm")).and_then(|op| op.nums::<6>()).map(Matrix);
        let old_close = ops.get(end).filter(|op| op.is("cm")).and_then(|op| op.nums::<6>()).map(Matrix);
        if let (Some(old_open), Some(old_close)) = (old_open, old_close)
            && end_ctm == local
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
        // A path whose transform changes between its construction operators has no single local
        // coordinate system for a direct rewrite: refuse it rather than distort its middle part.
        if ops.get(start..end).is_some_and(|range| range.iter().any(|op| matches!(op.op.as_slice(), b"cm" | b"q" | b"Q"))) {
            return Err(EditError::Invalid("a graphic path with an intervening transform can't be resized".into()));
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
        if graphic.patterned {
            return Err(EditError::Invalid("a graphic painted with a pattern can't be moved".into()));
        }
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

/// Whether graphic `index` on `page`, moved by `offset`, paints any ink inside `rect`. Returns
/// `Ok(None)` when the painted check is unavailable and the caller should use its boxes.
pub fn graphic_paints_in_rect(doc: &Document, page: usize, index: usize, offset: [f64; 2], rect: [f64; 4]) -> Result<Option<bool>, EditError> {
    graphic_paints_in_rect_with_layers(doc, page, index, offset, rect, &[])
}

/// [`graphic_paints_in_rect_with_layers`] resolving the source graphic with the given viewer layer overrides.
pub fn graphic_paints_in_rect_with_layers(
    doc: &Document,
    page: usize,
    index: usize,
    offset: [f64; 2],
    rect: [f64; 4],
    layers: &[(ObjRef, bool)],
) -> Result<Option<bool>, EditError> {
    let Some(paints) = GraphicPaints::new(doc, page, layers) else { return Ok(None) };
    paints.paints_in_rect(index, offset, rect)
}

/// A source-page scan prepared once so several graphics of that page can be checked against
/// rectangles without discovering the page and rebuilding its transforms for each check.
pub struct GraphicPaints {
    graphics: Vec<PageGraphic>,
    source_crop: [f64; 4],
    ops: Vec<Op>,
    ctms: Vec<Option<Matrix>>,
}

impl GraphicPaints {
    /// Prepares the page's graphics, operators and transforms once; `None` when the painted check
    /// is unavailable for this page or layer set.
    pub fn new(doc: &Document, page: usize, layers: &[(ObjRef, bool)]) -> Option<Self> {
        let graphics = page_graphics_with_layers(doc, page, layers).ok()?;
        let p = page_of(doc, page).ok()?;
        let source_crop = p.crop(doc);
        let ops = page_ops(doc, page).ok()?;
        let ctms = ctm_states(&ops);
        Some(Self { graphics, source_crop, ops, ctms })
    }

    /// Whether graphic `index` on the prepared page, moved by `offset`, paints any ink inside
    /// `rect`. Returns `Ok(None)` when the painted check cannot decide.
    pub fn paints_in_rect(&self, index: usize, offset: [f64; 2], rect: [f64; 4]) -> Result<Option<bool>, EditError> {
        let Some(graphic) = self.graphics.get(index) else { return Ok(None) };
        let shifted = [rect[0] - offset[0], rect[1] - offset[1], rect[2] - offset[0], rect[3] - offset[1]];
        let Some(test) = intersection(shifted, self.source_crop) else { return Ok(Some(false)) };
        let ops = &self.ops;
        let ctms = &self.ctms;
        let mut work = 0usize;
        let mut points = 0usize;
        let mut known = true;
        let mut all = true;
        for (i, &(start, end, _matrix)) in graphic.runs.iter().enumerate() {
            let Some(range) = ops.get(start..end) else { return Ok(None) };
            let Some(paint) = range.last() else { continue };
            let keyword = paint.op.as_slice();
            let fills = graphic.run_fills.get(i).copied().unwrap_or(false);
            let strokes = graphic.run_stroke_paints.get(i).copied().unwrap_or(false);
            if !fills && !strokes {
                known = false;
                continue;
            }
            let run_clip = graphic.run_clips.get(i).copied().unwrap_or(graphic.crop);
            let Some(test) = intersection(test, run_clip) else {
                all = false;
                continue;
            };
            let mut path = PathSegs::default();
            for (op_index, op) in range.iter().enumerate() {
                let kw = op.op.as_slice();
                if matches!(kw, b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re") {
                    let Some(ctm) = ctms.get(start + op_index).copied().flatten() else { return Ok(None) };
                    path.record(op, kw, &ctm);
                }
            }
            if path.bad {
                return Ok(None);
            }
            let Some(paint_ctm) = ctms.get(end.saturating_sub(1)).copied().flatten() else { return Ok(None) };
            let shapes = &graphic.clip_shapes;
            let head = graphic.run_clip_heads.get(i).copied().flatten();
            let mut member_painted = false;
            let mut member_known = true;
            if fills {
                let even_odd = matches!(keyword, b"f*" | b"B*" | b"b*");
                let Some(polys) = subpaths_with_tolerance(&path.segs, &mut points, BOUNDS_CURVE_TOLERANCE) else { return Ok(None) };
                match visible_fill_bounds(&polys, even_odd, shapes, head, test, true, &mut work) {
                    Some(Some(_)) => member_painted = true,
                    Some(None) => {}
                    None => member_known = false,
                }
            }
            if !member_painted && strokes {
                let closed = matches!(keyword, b"s" | b"b" | b"b*");
                let result = if let Some(Some((dash, phase, reach, cap, dash_matrix))) = graphic.paint_dashes.get(i) {
                    let geometry = StrokeGeometry { segs: &path.segs, closed, reach: *reach, matrix: dash_matrix, cap: *cap };
                    dashed_stroke_meets(&geometry, dash, *phase, &ClipRegion { rect: test, shapes, head }, &mut work)
                } else if let Some(Some(stroke)) = graphic.run_strokes.get(i) {
                    let geometry = StrokeGeometry { segs: &path.segs, closed, reach: stroke.reach, matrix: &paint_ctm, cap: 0 };
                    let miter = MiterJoin { width: stroke.width, join: stroke.join, limit: stroke.limit };
                    solid_stroke_meets(&geometry, &miter, &ClipRegion { rect: test, shapes, head }, &mut work)
                } else {
                    None
                };
                match result {
                    Some(true) => member_painted = true,
                    Some(false) => {}
                    None => member_known = false,
                }
            }
            if !member_painted {
                if member_known {
                    all = false;
                } else {
                    known = false;
                }
            }
        }
        if !all {
            return Ok(Some(false));
        }
        Ok(if known { Some(true) } else { None })
    }
}

/// Whether any path of `graphic` actually strokes, including members hidden by a clip.
fn stroked(graphic: &PageGraphic) -> bool {
    graphic.member_strokes.iter().any(|strokes| *strokes)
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
    cap: u8,
    dash_matrix: Matrix,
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

/// One stroked run whose miter tips can change when its path is scaled nonuniformly.
struct MiterRunGeometry {
    segs: Vec<Seg>,
    matrix: Matrix,
    stroke: StrokeRun,
}

/// The page-space segments and stroke state of each miter-joined stroked run of `graphic`.
fn miter_run_geometries(ops: &[Op], graphic: &PageGraphic) -> Result<Vec<Option<MiterRunGeometry>>, EditError> {
    let invalid = || EditError::Invalid("a stroked graphic on this page can't be measured".into());
    let mut out = Vec::with_capacity(graphic.run_strokes.len());
    for (i, stroke) in graphic.run_strokes.iter().enumerate() {
        let Some(stroke) = *stroke else {
            out.push(None);
            continue;
        };
        if stroke.join != 0
            || stroke.width.is_nan()
            || stroke.width <= 0.0
            || !stroke.width.is_finite()
            || !stroke.limit.is_finite()
            || stroke.limit < 1.0
        {
            out.push(None);
            continue;
        }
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
        out.push(Some(MiterRunGeometry { segs: path.segs, matrix, stroke }));
    }
    Ok(out)
}

/// The union of the runs' painted boxes under `(sx, sy, tx, ty)`, recomputing miter tips from the
/// scaled path directions while strokes without a usable miter keep their constant reach.
fn transformed_miter_bounds(
    runs: &[Option<MiterRunGeometry>],
    boxes: &[([f64; 4], [f64; 4])],
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
    work: &std::cell::Cell<usize>,
) -> Result<Option<[f64; 4]>, EditError> {
    let mut out: Option<[f64; 4]> = None;
    for (i, run) in runs.iter().enumerate() {
        let Some((path, painted)) = boxes.get(i).copied() else {
            return Err(EditError::Invalid("a stroked graphic on this page can't be measured".into()));
        };
        let b = if let Some(run) = run {
            let charged = work.get().saturating_add(run.segs.len().max(1));
            work.set(charged);
            if charged > MAX_CLIP_WORK {
                return Err(EditError::Invalid("a stroked graphic on this page can't be measured".into()));
            }
            let reach = run.stroke.reach;
            let mut b = [sx * path[0] + tx - reach[0], sy * path[1] + ty - reach[1], sx * path[2] + tx + reach[0], sy * path[3] + ty + reach[1]];
            let segs: Vec<Seg> = run.segs.iter().map(|seg| transform_seg(seg, sx, sy, tx, ty)).collect();
            for (x, y) in miter_points(&segs, &run.matrix, run.stroke.width, run.stroke.closed, run.stroke.join, run.stroke.limit) {
                b[0] = b[0].min(x);
                b[1] = b[1].min(y);
                b[2] = b[2].max(x);
                b[3] = b[3].max(y);
            }
            b
        } else {
            let rlo = [path[0] - painted[0], path[1] - painted[1]];
            let rhi = [painted[2] - path[2], painted[3] - path[3]];
            [sx * path[0] + tx - rlo[0], sy * path[1] + ty - rlo[1], sx * path[2] + tx + rhi[0], sy * path[3] + ty + rhi[1]]
        };
        out = Some(match out {
            Some(old) => union(old, b),
            None => b,
        });
    }
    Ok(out)
}

/// Solve one axis' scale so the miter-aware extent (with no translation) equals `target`.
fn fit_stroke_scale(mut extent: impl FnMut(f64) -> Result<f64, EditError>, target: f64, guess: f64) -> Result<f64, EditError> {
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
    // A span reached only at scale zero needs a flat path and is not a resize.
    if scale <= 1e-12 {
        return Err(EditError::Invalid("the graphic can't reach the requested box".into()));
    }
    let got = extent(scale)?;
    if (got - target).abs() <= 1e-4 * target.max(1.0) {
        Ok(scale)
    } else {
        Err(EditError::Invalid("the graphic can't reach the requested box".into()))
    }
}

/// The page-space segments and painting state of each visible dashed run of `graphic`.
fn dashed_run_geometries(ops: &[Op], graphic: &PageGraphic) -> Result<Vec<Option<DashedRunGeometry>>, EditError> {
    let invalid = || EditError::Invalid("a dashed stroke on this page can't be measured".into());
    let mut out = Vec::with_capacity(graphic.run_dashes.len());
    for (i, dash) in graphic.run_dashes.iter().enumerate() {
        let Some((dash, phase, reach, cap, dash_matrix)) = dash else {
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
        out.push(Some(DashedRunGeometry {
            segs: path.segs,
            dash: dash.clone(),
            phase: *phase,
            closed,
            reach: *reach,
            cap: *cap,
            dash_matrix: *dash_matrix,
        }));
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
            // Charge the path traversal before allocating the transformed segments, so a long
            // path cannot be copied once per fitting pass without hitting the shared budget.
            let charged = work.get().saturating_add(run.segs.len());
            if charged > MAX_CLIP_WORK {
                return Err(EditError::Invalid("a dashed stroke on this page can't be measured".into()));
            }
            work.set(charged);
            let segs: Vec<Seg> = run.segs.iter().map(|seg| transform_seg(seg, sx, sy, tx, ty)).collect();
            let mut local = work.get();
            let stroke = StrokeGeometry { segs: &segs, closed: run.closed, reach: run.reach, matrix: &run.dash_matrix, cap: run.cap };
            let measured = dashed_stroke_bounds(&stroke, &run.dash, run.phase, &mut local);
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
            [sx * path[0] + tx - rlo[0], sy * path[1] + ty - rlo[1], sx * path[2] + tx + rhi[0], sy * path[3] + ty + rhi[1]]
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
    // A span reached only at effectively zero scale needs a flat path and is not a resize.
    if scale <= 1e-12 {
        return Err(EditError::Invalid("the graphic can't reach the requested box".into()));
    }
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
    if graphic.patterned {
        return Err(EditError::Invalid("a graphic painted with a pattern can't be resized".into()));
    }
    // A non-rectangular clip cuts the graphic to a region the scan knows only as "still visible",
    // not as bounds, so a resize cannot be checked against what the page will list.
    // One that holds the whole of the graphic and of the requested box cuts neither.
    if graphic.outline
        && !std::iter::once(graphic.resize_rects().into_iter().reduce(union).unwrap_or(graphic.rect))
            .chain(intersection(rect, crop))
            .all(|area| graphic.clips_hold(area))
    {
        return Err(EditError::Invalid("a clip on this page limits the graphic's visible box, so it can't be resized".into()));
    }
    // The part of the requested box that lies on the page is what the page will list.
    let Some(expected) = intersection(rect, crop) else {
        return Err(EditError::Invalid("the resized graphic would be entirely off the page".into()));
    };
    // Compare against the box the handles were drawn from: the painted members (limited by a
    // clip that moves with the graphic), not the visible box clipped to the page crop.
    let resize_box = graphic.resize_rects().into_iter().reduce(union).unwrap_or(graphic.rect);
    if (0..4).all(|i| (rect[i] - resize_box[i]).abs() <= 1e-9) {
        return Err(EditError::Invalid("the graphic already has this size and place".into()));
    }
    let ops = page_ops(doc, page)?;
    let is_stroked = stroked(graphic);
    // Scaling the stroke-expanded box would shrink the path by the line's reach; a stroke keeps
    // its width, so its coordinates scale from the path's own box. A stroke need not reach equally
    // on either side, and after the rewrite a different run can determine an outer edge, so each
    // run's own reach is fitted instead of one aggregate value.
    let mut miter_joint = false;
    let mut dashed_joint = false;
    let (mut sx, mut sy, mut change) = if is_stroked {
        let (x0, y0) = (graphic.path_rect[0], graphic.path_rect[1]);
        let fit_x = fit_stroke_extent(&graphic.run_boxes, 0, 2, x0, rect[0], rect[2] - rect[0]);
        let fit_y = fit_stroke_extent(&graphic.run_boxes, 1, 3, y0, rect[1], rect[3] - rect[1]);
        if graphic.run_dashes.iter().any(Option::is_some) {
            dashed_joint = true;
            let dashed = dashed_run_geometries(&ops, graphic)?;
            let work = std::cell::Cell::new(0usize);
            let bounds_at = |sx: f64, sy: f64, tx: f64, ty: f64| transformed_dashed_bounds(&dashed, &graphic.run_boxes, sx, sy, tx, ty, &work);
            let (target_w, target_h) = (rect[2] - rect[0], rect[3] - rect[1]);
            let (sx0, sy0) = (fit_x.as_ref().map(|(scale, _)| *scale).unwrap_or(1.0), fit_y.as_ref().map(|(scale, _)| *scale).unwrap_or(1.0));
            let mut fitted = None;
            // A dash pattern makes one axis' extent jump across its target, so an axis fit fails
            // at that other scale even though the box is reachable from another pair. Treat a
            // failed fit as a failed candidate pair and try other scales, as the miter fitter does.
            let seeds = [
                (sx0, sy0),
                (sx0, (sy0 * 0.5).min(MAX_COORDINATE)),
                (sx0, (sy0 * 2.0).min(MAX_COORDINATE)),
                ((sx0 * 0.5).min(MAX_COORDINATE), sy0),
                ((sx0 * 2.0).min(MAX_COORDINATE), sy0),
                (sx0, 1.0),
                (1.0, sy0),
                (1.0, 1.0),
            ];
            'seeds: for (mut sx, mut sy) in seeds {
                for _ in 0..16 {
                    let (old_sx, old_sy) = (sx, sy);
                    let current = bounds_at(sx, sy, 0.0, 0.0)?;
                    let width = current.map_or(0.0, |b| b[2] - b[0]);
                    if (width - target_w).abs() > 1e-6 * target_w.max(1.0) {
                        let mut eval = |s: f64| Ok(bounds_at(s, sy, 0.0, 0.0)?.map_or(0.0, |b| b[2] - b[0]));
                        if let Ok(scale) = fit_dashed_scale(&mut eval, target_w, sx) {
                            sx = scale;
                        }
                    }
                    let current = bounds_at(sx, sy, 0.0, 0.0)?;
                    let height = current.map_or(0.0, |b| b[3] - b[1]);
                    if (height - target_h).abs() > 1e-6 * target_h.max(1.0) {
                        let mut eval = |s: f64| Ok(bounds_at(sx, s, 0.0, 0.0)?.map_or(0.0, |b| b[3] - b[1]));
                        if let Ok(scale) = fit_dashed_scale(&mut eval, target_h, sy) {
                            sy = scale;
                        }
                    }
                    let Some(b) = bounds_at(sx, sy, 0.0, 0.0)? else {
                        return Err(EditError::Invalid("a dashed stroke on this page can't be measured".into()));
                    };
                    if (b[2] - b[0] - target_w).abs() <= 1e-4 * target_w.max(1.0) && (b[3] - b[1] - target_h).abs() <= 1e-4 * target_h.max(1.0) {
                        fitted = Some((sx, sy, Matrix([sx, 0.0, 0.0, sy, rect[0] - b[0], rect[1] - b[1]])));
                        break 'seeds;
                    }
                    if (sx - old_sx).abs() <= 1e-12 && (sy - old_sy).abs() <= 1e-12 {
                        break;
                    }
                }
            }
            match fitted {
                Some(fitted) => fitted,
                None => return Err(EditError::Invalid("the graphic can't reach the requested box".into())),
            }
        } else if graphic
            .run_strokes
            .iter()
            .any(|stroke| stroke.is_some_and(|s| s.join == 0 && s.width > 0.0 && s.width.is_finite() && s.limit >= 1.0 && s.limit.is_finite()))
        {
            // A miter's reach changes with the join angle under nonuniform scaling. Refit both
            // scales together, evaluating the miter tips at each candidate pair. The fixed-reach
            // fits only seed the joint fitter: a span below the old reaches can still be reached
            // once scaling changes the miter tips.
            miter_joint = true;
            let miter = miter_run_geometries(&ops, graphic)?;
            let work = std::cell::Cell::new(0usize);
            let (target_w, target_h) = (rect[2] - rect[0], rect[3] - rect[1]);
            let (sx0, sy0) = (fit_x.as_ref().map(|(scale, _)| *scale).unwrap_or(1.0), fit_y.as_ref().map(|(scale, _)| *scale).unwrap_or(1.0));
            let mut fitted = None;
            // A miter limit can make one axis' extent jump across its target, so an axis fit
            // fails at that other scale even though the box is reachable from another pair.
            // Treat a failed fit as a failed candidate pair and try both scales; the geometry
            // check below still accepts only a pair that reaches the box.
            let seeds = [
                (sx0, sy0),
                (sx0, (sy0 * 0.5).min(MAX_COORDINATE)),
                (sx0, (sy0 * 2.0).min(MAX_COORDINATE)),
                ((sx0 * 0.5).min(MAX_COORDINATE), sy0),
                ((sx0 * 2.0).min(MAX_COORDINATE), sy0),
                (sx0, 1.0),
                (1.0, sy0),
                (1.0, 1.0),
            ];
            'seeds: for (mut sx, mut sy) in seeds {
                for _ in 0..16 {
                    let (old_sx, old_sy) = (sx, sy);
                    let current = transformed_miter_bounds(&miter, &graphic.run_boxes, sx, sy, 0.0, 0.0, &work)?;
                    let width = current.map_or(0.0, |b| b[2] - b[0]);
                    if (width - target_w).abs() > 1e-6 * target_w.max(1.0) {
                        let mut eval =
                            |s: f64| Ok(transformed_miter_bounds(&miter, &graphic.run_boxes, s, sy, 0.0, 0.0, &work)?.map_or(0.0, |b| b[2] - b[0]));
                        if let Ok(scale) = fit_stroke_scale(&mut eval, target_w, sx) {
                            sx = scale;
                        }
                    }
                    let current = transformed_miter_bounds(&miter, &graphic.run_boxes, sx, sy, 0.0, 0.0, &work)?;
                    let height = current.map_or(0.0, |b| b[3] - b[1]);
                    if (height - target_h).abs() > 1e-6 * target_h.max(1.0) {
                        let mut eval =
                            |s: f64| Ok(transformed_miter_bounds(&miter, &graphic.run_boxes, sx, s, 0.0, 0.0, &work)?.map_or(0.0, |b| b[3] - b[1]));
                        if let Ok(scale) = fit_stroke_scale(&mut eval, target_h, sy) {
                            sy = scale;
                        }
                    }
                    let Some(b) = transformed_miter_bounds(&miter, &graphic.run_boxes, sx, sy, 0.0, 0.0, &work)? else {
                        return Err(EditError::Invalid("a stroked graphic on this page can't be measured".into()));
                    };
                    let transform = Matrix([sx, 0.0, 0.0, sy, rect[0] - b[0], rect[1] - b[1]]);
                    if (b[2] - b[0] - target_w).abs() <= 1e-4 * target_w.max(1.0) && (b[3] - b[1] - target_h).abs() <= 1e-4 * target_h.max(1.0) {
                        fitted = Some((sx, sy, transform));
                        break 'seeds;
                    }
                    if (sx - old_sx).abs() <= 1e-12 && (sy - old_sy).abs() <= 1e-12 {
                        break;
                    }
                }
            }
            match fitted {
                Some(fitted) => fitted,
                None => return Err(EditError::Invalid("the graphic can't reach the requested box".into())),
            }
        } else {
            let (fit_sx, left) = fit_x?;
            let (fit_sy, bottom) = fit_y?;
            (fit_sx, fit_sy, Matrix([fit_sx, 0.0, 0.0, fit_sy, left - fit_sx * x0, bottom - fit_sy * y0]))
        }
    } else {
        // The transform moves the whole painted geometry, not the part fixed boundaries show:
        // where the crop or a clip that stays put cuts the graphic, fit its painted edge on that
        // edge only. A clip that moves with the artwork limits the geometry before fixed
        // boundaries apply, so it stays in the fit box.
        let base_box = match graphic.moving_clip {
            Some(moving) => intersection(graphic.painted_rect, moving).unwrap_or(graphic.rect),
            None => graphic.painted_rect,
        };
        let mut fit = graphic.rect;
        for i in 0..4 {
            for boundary in [crop, graphic.fixed_clip] {
                let beyond = if i < 2 { base_box[i] < boundary[i] } else { base_box[i] > boundary[i] };
                if graphic.rect[i] == boundary[i] && beyond {
                    fit[i] = base_box[i];
                }
            }
        }
        let [x0, y0, x1, y1] = fit;
        let (sx, sy) = ((rect[2] - rect[0]) / (x1 - x0), (rect[3] - rect[1]) / (y1 - y0));
        (sx, sy, Matrix([sx, 0.0, 0.0, sy, rect[0] - sx * x0, rect[1] - sy * y0]))
    };
    // A side handle drags one axis while the requested box keeps the other at the bounds the
    // handles were drawn from: preserve that axis instead of fitting the whole painted extent.
    let unchanged = |edge: usize| (rect[edge] - resize_box[edge]).abs() <= 1e-3;
    if !miter_joint && !dashed_joint && unchanged(0) && unchanged(2) {
        sx = 1.0;
        change.0[0] = 1.0;
        change.0[4] = 0.0;
    }
    if !miter_joint && !dashed_joint && unchanged(1) && unchanged(3) {
        sy = 1.0;
        change.0[3] = 1.0;
        change.0[5] = 0.0;
    }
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
    let same_members = |result: &PageGraphic| result.whole_scope == graphic.whole_scope && result.members.len() == graphic.members.len();
    let Some(result) = after.get(index).filter(|result| after.len() == graphics.len() && same_members(result)) else {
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
