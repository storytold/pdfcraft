//! Smart guides: where a box being moved lines up with the other boxes on its page, and the guide
//! lines to draw while it does.
//!
//! Pure geometry without a UI toolkit, so the canvas, the CLI and MCP get one answer. [`snap`]
//! works in displayed page points: from the top-left corner of the page as shown, after `/Rotate`
//! and `/UserUnit`, y down. That is the frame the user sees, so "left" and "top" mean what they
//! look like on a rotated page too. [`snap_user`] takes PDF user space and the page's crop box,
//! rotation and shown size ([`PageFrame`]), and gives the offset, the landed box and the guides
//! back in user space.
//!
//! A box can move whole ([`Motion::Move`]) or by a resize handle ([`Motion::Resize`]), where only
//! the dragged edges snap and move.
//!
//! The moving box's left, centre and right are matched against every target's left, centre and
//! right, and its top, middle and bottom against theirs, each axis on its own, so x can snap while
//! y moves freely. The nearest match within the tolerance wins. Ties go to two edges, then an edge
//! and a centre, then two centres; then to the target nearer the pointer (or the box), objects
//! before the page; then to the moving box's left (top), right (bottom) and centre, in that order.
//! The same input always gives the same answer.

use std::cmp::Ordering;
use std::fmt;

mod user_space;
pub use user_space::{PageFrame, UserGuide, UserSnap, UserSnapRequest, snap_user};

/// Screen pixels within which a box snaps, at any zoom, when the caller gives no tolerance.
pub const DEFAULT_TOLERANCE_PX: f64 = 6.0;

/// Most targets one snap considers. A page can hold thousands of objects; the ones on screen and
/// nearest the pointer are kept.
pub const MAX_CANDIDATES: usize = 256;

/// Most guides reported for one axis.
pub const MAX_GUIDES_PER_AXIS: usize = 8;

/// Largest coordinate accepted, in points: far past any page, small enough that sums stay exact
/// to well under a thousandth of a point.
pub const MAX_COORDINATE: f64 = 1e9;

/// Positions closer than this, in points, are the same line, and distances are compared in steps
/// of it: rounding in a page transform (a 612-point page maps most quarter points with an error in
/// the last bit) must not decide a tie the rules decide.
const SAME: f64 = 1e-6;

/// `d` in whole [`SAME`] steps, for comparing distances.
fn steps(d: f64) -> f64 {
    (d.abs() / SAME).round()
}

/// A rectangle in displayed page points: top-left origin, y down.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ViewRect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl ViewRect {
    /// The rectangle between two corners given in either order. A NaN is kept (a comparison with
    /// it is false, so the pair swaps), so [`Self::is_valid`] still sees it.
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        let (x0, x1) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let (y0, y1) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        Self { x0, y0, x1, y1 }
    }

    /// This rectangle moved right by `dx` and down by `dy`.
    pub fn translated(self, [dx, dy]: [f64; 2]) -> Self {
        Self { x0: self.x0 + dx, y0: self.y0 + dy, x1: self.x1 + dx, y1: self.y1 + dy }
    }

    /// Finite, ordered and within [`MAX_COORDINATE`]. A zero width or height is fine: a rule is a
    /// box too.
    pub fn is_valid(&self) -> bool {
        [self.x0, self.y0, self.x1, self.y1].iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) && self.x0 <= self.x1 && self.y0 <= self.y1
    }

    /// The low and high coordinate along `axis`.
    fn span(&self, axis: Axis) -> (f64, f64) {
        match axis {
            Axis::X => (self.x0, self.x1),
            Axis::Y => (self.y0, self.y1),
        }
    }

    fn overlaps(&self, other: &ViewRect) -> bool {
        self.x0 <= other.x1 && other.x0 <= self.x1 && self.y0 <= other.y1 && other.y0 <= self.y1
    }

    /// Squared distance from `p` to the nearest point of this rectangle; 0 inside it.
    fn distance_sq(&self, [px, py]: [f64; 2]) -> f64 {
        let dx = (self.x0 - px).max(0.0).max(px - self.x1);
        let dy = (self.y0 - py).max(0.0).max(py - self.y1);
        dx * dx + dy * dy
    }

    fn centre(&self) -> [f64; 2] {
        [self.x0 + (self.x1 - self.x0) / 2.0, self.y0 + (self.y1 - self.y0) / 2.0]
    }
}

/// The axis a position is on: `X` for left, centre and right (a vertical guide), `Y` for top,
/// middle and bottom (a horizontal guide).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    X,
    Y,
}

/// An edge or centre line of a box, as it looks on the displayed page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Edge {
    Left,
    Centre,
    Right,
    Top,
    Middle,
    Bottom,
}

impl Edge {
    /// Whether this is a centre line rather than an edge.
    pub fn is_centre(self) -> bool {
        matches!(self, Edge::Centre | Edge::Middle)
    }

    /// The lower-case English name tools report.
    pub fn name(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Centre => "centre",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Middle => "middle",
            Edge::Bottom => "bottom",
        }
    }
}

/// How the box moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Motion {
    /// The whole box moves; any of its edges and centres can snap.
    #[default]
    Move,
    /// A resize handle is dragged: `x` is the edge it drags across x (`Left` or `Right`), `y` the
    /// edge it drags across y (`Top` or `Bottom`). Only those edges snap and move, never past the
    /// opposite edge; an axis without one stays where it is.
    Resize { x: Option<Edge>, y: Option<Edge> },
}

impl Motion {
    /// Whether `anchor` of the moving box moves, and so snaps, along `axis`.
    fn moves(self, axis: Axis, anchor: Edge) -> bool {
        match (self, axis) {
            (Motion::Move, _) => true,
            (Motion::Resize { x, .. }, Axis::X) => x == Some(anchor),
            (Motion::Resize { y, .. }, Axis::Y) => y == Some(anchor),
        }
    }

    fn is_valid(self) -> bool {
        match self {
            Motion::Move => true,
            Motion::Resize { x, y } => {
                x.is_none_or(|e| matches!(e, Edge::Left | Edge::Right)) && y.is_none_or(|e| matches!(e, Edge::Top | Edge::Bottom))
            }
        }
    }

    /// Whether moving `anchor` by `d` along `axis` keeps a resized box's dragged edge on its own side
    /// of the opposite edge. A move always does.
    fn keeps_order(self, axis: Axis, anchor: Edge, d: f64, moving: &ViewRect) -> bool {
        if self == Motion::Move {
            return true;
        }
        let (lo, hi) = moving.span(axis);
        match anchor {
            Edge::Left | Edge::Top => lo + d <= hi,
            Edge::Right | Edge::Bottom => hi + d >= lo,
            Edge::Centre | Edge::Middle => true,
        }
    }

    /// `moving` with the offset applied: moved whole, or with its dragged edges moved.
    fn land(self, moving: ViewRect, [dx, dy]: [f64; 2]) -> ViewRect {
        let Motion::Resize { x, y } = self else { return moving.translated([dx, dy]) };
        let mut r = moving;
        match x {
            Some(Edge::Left) => r.x0 += dx,
            Some(Edge::Right) => r.x1 += dx,
            _ => {}
        }
        match y {
            Some(Edge::Top) => r.y0 += dy,
            Some(Edge::Bottom) => r.y1 += dy,
            _ => {}
        }
        ViewRect::new(r.x0, r.y0, r.x1, r.y1)
    }
}

/// What a guide lines up with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// The target at this index of [`SnapRequest::targets`].
    Object(usize),
    /// The page itself.
    Page,
}

/// A guide to draw: a vertical line (`axis` X) or a horizontal one (`axis` Y).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub axis: Axis,
    /// Where the line is: its x for a vertical line, its y for a horizontal one.
    pub position: f64,
    /// Where the line starts and ends along its length: from the nearer to the farther end of the
    /// two boxes, or across the whole page for a page guide.
    pub from: f64,
    pub to: f64,
    /// The moved box's edge or centre on the line.
    pub moving: Edge,
    pub target: Target,
    /// The target's edge or centre on the line.
    pub target_edge: Edge,
}

/// One snap: a box being moved over a page with other boxes on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapRequest<'a> {
    /// Where the box would be without snapping.
    pub moving: ViewRect,
    /// The displayed page, usually `[0, 0, width, height]`. Its edges and centre are targets.
    pub page: ViewRect,
    /// The other boxes, without the one being moved. Invalid ones are skipped.
    pub targets: &'a [ViewRect],
    /// How near, in screen pixels, a line must be to snap. Distances count to the nearest millionth
    /// of a point, so 0 snaps only to lines within half of one.
    pub tolerance_px: f64,
    /// Screen pixels per displayed point, so the tolerance feels the same at every zoom.
    pub zoom: f64,
    /// The part of the page on screen. Targets in it are preferred when there are more than
    /// [`MAX_CANDIDATES`].
    pub visible: Option<ViewRect>,
    /// The pointer. Targets nearer it are preferred and win ties; without one, the box's centre.
    pub pointer: Option<[f64; 2]>,
    /// Whether the box moves whole or is resized.
    pub motion: Motion,
}

impl<'a> SnapRequest<'a> {
    /// A request with the default tolerance at 100 % zoom, the whole page visible and no pointer.
    pub fn new(moving: ViewRect, page: ViewRect, targets: &'a [ViewRect]) -> Self {
        Self { moving, page, targets, tolerance_px: DEFAULT_TOLERANCE_PX, zoom: 1.0, visible: None, pointer: None, motion: Motion::Move }
    }
}

/// Where the box lands and what it lines up with.
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    /// How far snapping moved the box, or its dragged edges, `[dx, dy]` in displayed points
    /// (right and down).
    pub offset: [f64; 2],
    /// The box where it lands: [`SnapRequest::moving`] moved, or resized, by `offset`.
    pub rect: ViewRect,
    /// Whether x and y snapped. An axis that didn't moves freely.
    pub snapped: [bool; 2],
    /// Every line the landed box shares with a considered target, those of the winning match
    /// first, at most [`MAX_GUIDES_PER_AXIS`] per axis.
    pub guides: Vec<Guide>,
    /// How many of the caller's targets were considered.
    pub considered: usize,
    /// Whether valid targets were left out to keep within [`MAX_CANDIDATES`].
    pub truncated: bool,
}

/// Why a request can't snap. A request that is fine but finds nothing to snap to is not an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapError {
    Moving,
    Page,
    Visible,
    Pointer,
    Tolerance,
    Zoom,
    Motion,
}

impl fmt::Display for SnapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self {
            SnapError::Moving => "the moving rectangle must be finite and within 1e9 points",
            SnapError::Page => "the page rectangle must be finite and within 1e9 points",
            SnapError::Visible => "the visible rectangle must be finite and within 1e9 points",
            SnapError::Pointer => "the pointer must be finite and within 1e9 points",
            SnapError::Tolerance => "the tolerance must be a finite number of pixels, 0 or more",
            SnapError::Zoom => "the zoom must be a finite number above 0",
            SnapError::Motion => "a resize drags left or right across x and top or bottom across y",
        };
        f.write_str(what)
    }
}

impl std::error::Error for SnapError {}

/// Snap `request.moving` to the page and the targets. See the module documentation for the rules.
pub fn snap(request: &SnapRequest<'_>) -> Result<Snap, SnapError> {
    check(request)?;
    // Positive and finite over positive and finite; a tiny zoom can make it infinite, which only
    // means every line is in reach.
    let tolerance = request.tolerance_px / request.zoom;
    let (candidates, truncated) = candidates(request);
    let motion = request.motion;
    let dx = best_offset(&request.moving, &candidates, Axis::X, tolerance, motion);
    let dy = best_offset(&request.moving, &candidates, Axis::Y, tolerance, motion);
    let offset = [dx.map_or(0.0, |(d, _)| d), dy.map_or(0.0, |(d, _)| d)];
    let snapped = [dx.is_some(), dy.is_some()];
    let rect = motion.land(request.moving, offset);
    let mut guides = Vec::new();
    for (axis, best) in [(Axis::X, dx), (Axis::Y, dy)] {
        if let Some((_, winner)) = best {
            guides.extend(guides_on(&rect, &candidates, axis, motion, winner));
        }
    }
    Ok(Snap { offset, rect, snapped, guides, considered: candidates.len().saturating_sub(1), truncated })
}

fn check(request: &SnapRequest<'_>) -> Result<(), SnapError> {
    if !request.moving.is_valid() {
        return Err(SnapError::Moving);
    }
    if !request.page.is_valid() {
        return Err(SnapError::Page);
    }
    if request.visible.is_some_and(|v| !v.is_valid()) {
        return Err(SnapError::Visible);
    }
    if request.pointer.is_some_and(|p| !p.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE)) {
        return Err(SnapError::Pointer);
    }
    let tolerance_ok = request.tolerance_px.is_finite() && request.tolerance_px >= 0.0;
    if !tolerance_ok {
        return Err(SnapError::Tolerance);
    }
    let zoom_ok = request.zoom.is_finite() && request.zoom > 0.0;
    if !zoom_ok {
        return Err(SnapError::Zoom);
    }
    if !request.motion.is_valid() {
        return Err(SnapError::Motion);
    }
    Ok(())
}

/// The targets one snap considers, in tie-break order (nearest the pointer or the box, then the
/// caller's order), the page last; and whether valid targets were dropped. Past the cap, those on
/// screen are kept first; being on screen doesn't decide ties.
fn candidates(request: &SnapRequest<'_>) -> (Vec<(Target, ViewRect)>, bool) {
    let focus = request.pointer.unwrap_or_else(|| request.moving.centre());
    let mut ranked: Vec<(bool, f64, usize, ViewRect)> = request
        .targets
        .iter()
        .enumerate()
        .filter(|(_, r)| r.is_valid())
        .map(|(i, r)| (request.visible.is_some_and(|v| !v.overlaps(r)), steps(r.distance_sq(focus).sqrt()), i, *r))
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    let truncated = ranked.len() > MAX_CANDIDATES;
    ranked.truncate(MAX_CANDIDATES);
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)));
    let mut out: Vec<(Target, ViewRect)> = ranked.into_iter().map(|(_, _, i, r)| (Target::Object(i), r)).collect();
    out.push((Target::Page, request.page));
    (out, truncated)
}

/// A box's two edges and its centre along `axis`, edges first.
fn anchors(r: &ViewRect, axis: Axis) -> [(Edge, f64); 3] {
    let (lo, hi) = r.span(axis);
    let (low, high, centre) = match axis {
        Axis::X => (Edge::Left, Edge::Right, Edge::Centre),
        Axis::Y => (Edge::Top, Edge::Bottom, Edge::Middle),
    };
    [(low, lo), (high, hi), (centre, lo + (hi - lo) / 2.0)]
}

/// How a match ranks: nearer first (in [`SAME`] steps), then fewer centres, then the target's rank, then the moving
/// box's anchor, then the target's anchor. Every match has a different key.
type Rank = (f64, u8, usize, usize, usize);

fn order(a: &Rank, b: &Rank) -> Ordering {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)).then(a.4.cmp(&b.4))
}

/// Which match won: the target's rank, the moving box's anchor and the target's anchor.
type Winner = (usize, usize, usize);

/// The offset along `axis` of the best match within `tolerance`, and that match, if any.
fn best_offset(moving: &ViewRect, candidates: &[(Target, ViewRect)], axis: Axis, tolerance: f64, motion: Motion) -> Option<(f64, Winner)> {
    let reach = steps(tolerance);
    let mut best: Option<(Rank, f64)> = None;
    for (rank, (_, target)) in candidates.iter().enumerate() {
        for (mi, (me, mp)) in anchors(moving, axis).into_iter().enumerate().filter(|(_, (e, _))| motion.moves(axis, *e)) {
            for (ti, (te, tp)) in anchors(target, axis).into_iter().enumerate() {
                // Both positions are finite, so `d` is too.
                let d = tp - mp;
                if steps(d) > reach || !motion.keeps_order(axis, me, d, moving) {
                    continue;
                }
                let key = (steps(d), u8::from(me.is_centre()) + u8::from(te.is_centre()), rank, mi, ti);
                if best.as_ref().is_none_or(|(b, _)| order(&key, b).is_lt()) {
                    best = Some((key, d));
                }
            }
        }
    }
    best.map(|((_, _, rank, mi, ti), d)| (d, (rank, mi, ti)))
}

/// Every line the landed box shares with a candidate along `axis`: the winning match's first, then
/// fewest centres first, then in candidate order.
fn guides_on(landed: &ViewRect, candidates: &[(Target, ViewRect)], axis: Axis, motion: Motion, winner: Winner) -> Vec<Guide> {
    let across = match axis {
        Axis::X => Axis::Y,
        Axis::Y => Axis::X,
    };
    let mut found: Vec<(Rank, Guide)> = Vec::new();
    for (rank, (target, rect)) in candidates.iter().enumerate() {
        let (from, to) = match target {
            Target::Page => rect.span(across),
            Target::Object(_) => {
                let (a, b) = (landed.span(across), rect.span(across));
                (a.0.min(b.0), a.1.max(b.1))
            }
        };
        for (mi, (me, mp)) in anchors(landed, axis).into_iter().enumerate().filter(|(_, (e, _))| motion.moves(axis, *e)) {
            for (ti, (te, tp)) in anchors(rect, axis).into_iter().enumerate() {
                if (tp - mp).abs() <= SAME {
                    let first = if (rank, mi, ti) == winner { 0.0 } else { 1.0 };
                    let key = (first, u8::from(me.is_centre()) + u8::from(te.is_centre()), rank, mi, ti);
                    found.push((key, Guide { axis, position: tp, from, to, moving: me, target: *target, target_edge: te }));
                }
            }
        }
    }
    found.sort_by(|a, b| order(&a.0, &b.0));
    found.into_iter().take(MAX_GUIDES_PER_AXIS).map(|(_, g)| g).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: ViewRect = ViewRect { x0: 0.0, y0: 0.0, x1: 600.0, y1: 800.0 };

    fn r(x0: f64, y0: f64, x1: f64, y1: f64) -> ViewRect {
        ViewRect::new(x0, y0, x1, y1)
    }

    fn snap_ok(moving: ViewRect, targets: &[ViewRect]) -> Snap {
        snap(&SnapRequest::new(moving, PAGE, targets)).unwrap()
    }

    /// A box near another box's left edge lands on it and reports that edge of that box; y, with
    /// nothing in reach, moves freely.
    #[test]
    fn an_edge_snaps_to_a_nearby_edge_and_names_it() {
        let targets = [r(100.0, 100.0, 300.0, 140.0)];
        let s = snap_ok(r(103.0, 300.0, 203.0, 330.0), &targets);
        assert_eq!(s.rect.x0, 100.0);
        assert_eq!(s.snapped, [true, false]);
        assert_eq!(s.rect.y0, 300.0, "y moves freely");
        let g = s.guides.first().unwrap();
        assert_eq!((g.axis, g.moving, g.target, g.target_edge), (Axis::X, Edge::Left, Target::Object(0), Edge::Left));
        assert!(g.from <= 100.0 && g.to >= 330.0, "the guide reaches both boxes: {g:?}");
    }

    /// Centres line up with centres, and an edge with a centre.
    #[test]
    fn centres_snap_to_centres_and_edges_to_centres() {
        let targets = [r(100.0, 100.0, 300.0, 140.0)];
        let centre = snap_ok(r(152.0, 400.0, 252.0, 420.0), &targets);
        assert_eq!(centre.rect.centre()[0], 200.0);
        assert_eq!(centre.guides.first().map(|g| (g.moving, g.target_edge)), Some((Edge::Centre, Edge::Centre)));
        let edge = snap_ok(r(203.0, 400.0, 260.0, 420.0), &targets);
        assert_eq!(edge.rect.x0, 200.0);
        assert_eq!(edge.guides.first().map(|g| (g.moving, g.target_edge)), Some((Edge::Left, Edge::Centre)));
    }

    /// The page's edges and centre are targets when no object is in reach.
    #[test]
    fn the_page_edges_and_centre_are_targets() {
        let s = snap_ok(r(4.0, 397.0, 100.0, 407.0), &[]);
        assert_eq!((s.rect.x0, s.rect.centre()[1]), (0.0, 400.0));
        assert!(s.guides.iter().all(|g| g.target == Target::Page));
        let g = s.guides.iter().find(|g| g.axis == Axis::X).unwrap();
        assert_eq!((g.from, g.to), (0.0, 800.0), "a page guide crosses the page");
    }

    /// A line exactly at the tolerance snaps and one just past it doesn't; the tolerance is in
    /// screen pixels, so zooming in shrinks it in points.
    #[test]
    fn the_tolerance_is_inclusive_and_in_screen_pixels() {
        let (left, tolerance) = (100.0, DEFAULT_TOLERANCE_PX);
        let targets = [r(left, 100.0, 300.0, 140.0)];
        let at = |x: f64, zoom: f64| {
            let mut q = SnapRequest::new(r(x, 300.0, x + 50.0, 330.0), PAGE, &targets);
            q.zoom = zoom;
            snap(&q).unwrap().snapped[0]
        };
        assert!(at(left + tolerance, 1.0));
        assert!(!at(left + tolerance + 0.001, 1.0));
        // At 200 % the reach is half as many points, and still inclusive.
        assert!(at(left + tolerance / 2.0, 2.0));
        assert!(!at(left + tolerance / 2.0 + 0.001, 2.0));
    }

    /// At equal distance two edges win over an edge and a centre.
    #[test]
    fn edges_win_a_tie_against_centres() {
        // Left edge 2 from the target's left; centre 2 from the target's centre the other way.
        let targets = [r(100.0, 100.0, 140.0, 140.0)];
        let s = snap_ok(r(102.0, 300.0, 134.0, 330.0), &targets);
        assert_eq!(s.guides.first().map(|g| (g.moving, g.target_edge)), Some((Edge::Left, Edge::Left)));
        assert_eq!(s.rect.x0, 100.0);
    }

    /// At equal distance and kind, the target nearer the pointer wins, and any object wins over the
    /// page.
    #[test]
    fn nearer_targets_and_objects_win_ties() {
        // Both targets' left edges are 2 points from the box's left edge, on either side.
        let near = r(98.0, 200.0, 300.0, 220.0);
        let far = r(102.0, 700.0, 302.0, 720.0);
        let mut q = SnapRequest::new(r(100.0, 250.0, 150.0, 260.0), PAGE, &[]);
        let targets = [far, near];
        q.targets = &targets;
        assert_eq!(snap(&q).unwrap().guides.first().map(|g| g.target), Some(Target::Object(1)));
        q.pointer = Some([150.0, 710.0]);
        assert_eq!(snap(&q).unwrap().guides.first().map(|g| g.target), Some(Target::Object(0)), "the pointer decides nearness");
        q.pointer = Some([150.0, 210.0]);
        q.visible = Some(r(0.0, 690.0, 600.0, 730.0));
        let s = snap(&q).unwrap();
        assert_eq!(s.guides.first().map(|g| g.target), Some(Target::Object(1)), "being on screen doesn't decide a tie");
        assert!(s.offset[0] < 0.0);
        let s = snap_ok(r(2.0, 300.0, 50.0, 310.0), &[r(4.0, 500.0, 60.0, 520.0)]);
        assert_eq!(s.guides.first().map(|g| g.target), Some(Target::Object(0)));
    }

    /// The winning match's guide comes first and survives the per-axis cap, even when lines a hair
    /// off it, which lost, come earlier in candidate order.
    #[test]
    fn the_winning_guide_survives_the_cap() {
        let hair = |x: f64| r(x, 100.0, x, 140.0);
        let targets = [hair(100.000_000_6), hair(100.000_000_6), hair(100.000_000_6), hair(100.000_000_6), hair(100.000_000_4)];
        let s = snap_ok(r(100.0, 300.0, 150.0, 330.0), &targets);
        assert_eq!(s.rect.x0, 100.000_000_4);
        let x: Vec<&Guide> = s.guides.iter().filter(|g| g.axis == Axis::X).collect();
        assert_eq!(x.len(), MAX_GUIDES_PER_AXIS, "the lines a hair off still show");
        assert_eq!(x.first().map(|g| g.target), Some(Target::Object(4)));
    }

    /// Past the cap, targets on screen are kept and those off it dropped, even when an off-screen
    /// one would snap.
    #[test]
    fn the_cap_keeps_targets_on_screen() {
        let mut targets: Vec<ViewRect> = (0..MAX_CANDIDATES).map(|i| r(400.0, i as f64, 410.0, i as f64 + 0.5)).collect();
        targets.push(r(52.0, 2000.0, 90.0, 2010.0));
        let mut q = SnapRequest::new(r(50.0, 2100.0, 80.0, 2110.0), r(0.0, 0.0, 600.0, 3000.0), &targets);
        q.visible = Some(r(0.0, 0.0, 600.0, 500.0));
        let s = snap(&q).unwrap();
        assert!(s.truncated);
        assert_eq!(s.considered, MAX_CANDIDATES);
        assert!(s.guides.iter().all(|g| g.target != Target::Object(MAX_CANDIDATES)));
        q.visible = None;
        assert!(snap(&q).unwrap().guides.iter().any(|g| g.target == Target::Object(MAX_CANDIDATES)), "nearest the box is kept without a screen");
    }

    /// A resize snaps and moves only the dragged edge: the opposite edge stays, a nearer centre
    /// match is ignored, and an axis without a dragged edge stays put even with a line in reach.
    #[test]
    fn a_resize_snaps_only_the_dragged_edge() {
        // The right edge is 3 from the first target's left edge; the centre (76.5) is 0.5 from the
        // second target's left edge; the top is 3 from the page's middle (400).
        let targets = [r(100.0, 100.0, 300.0, 140.0), r(77.0, 500.0, 90.0, 520.0)];
        let moving = r(50.0, 397.0, 103.0, 410.0);
        let mut q = SnapRequest::new(moving, PAGE, &targets);
        q.motion = Motion::Resize { x: Some(Edge::Right), y: None };
        let s = snap(&q).unwrap();
        assert_eq!((s.rect.x0, s.rect.x1), (50.0, 100.0), "only the right edge moves: {s:?}");
        assert_eq!(s.snapped, [true, false], "y has no dragged edge");
        assert_eq!((s.rect.y0, s.rect.y1), (397.0, 410.0));
        assert!(s.guides.iter().all(|g| g.moving == Edge::Right), "{s:?}");
        let mut whole = q;
        whole.motion = Motion::Move;
        let moved = snap(&whole).unwrap();
        assert!(moved.rect.x0 != 50.0 && moved.snapped == [true, true], "moving whole snaps the centre and the top: {moved:?}");
        q.motion = Motion::Resize { x: Some(Edge::Top), y: None };
        assert_eq!(snap(&q), Err(SnapError::Motion));
    }

    /// With no tolerance a box snaps only to a line within half a millionth of a point: rounding
    /// noise, not a visible gap.
    #[test]
    fn a_zero_tolerance_snaps_only_within_half_a_millionth_of_a_point() {
        let at = |x0: f64| {
            let mut q = SnapRequest::new(r(x0, 300.0, 20.0, 330.0), PAGE, &[]);
            q.tolerance_px = 0.0;
            snap(&q).unwrap()
        };
        assert!(at(4e-7).snapped[0] && at(3.5e-296).snapped[0]);
        assert!(!at(2e-6).snapped[0]);
    }

    /// A resized edge stops at the opposite edge instead of jumping past it: a line in reach only
    /// beyond the other edge is no snap.
    #[test]
    fn a_resize_never_drags_an_edge_past_the_opposite_one() {
        let targets = [r(105.0, 300.0, 200.0, 310.0)];
        let mut q = SnapRequest::new(r(100.0, 0.0, 102.0, 10.0), PAGE, &targets);
        q.motion = Motion::Resize { x: Some(Edge::Left), y: None };
        let s = snap(&q).unwrap();
        assert_eq!((s.snapped[0], s.rect.x0, s.rect.x1), (false, 100.0, 102.0), "{s:?}");
    }

    /// Non-finite input and a zoom of 0 or less are refused; a damaged target is skipped and the
    /// others still snap.
    #[test]
    fn hostile_input_is_refused_or_skipped() {
        let bad = [f64::NAN, f64::INFINITY, -f64::INFINITY, 2e9];
        for v in bad {
            assert_eq!(snap(&SnapRequest::new(r(v, 0.0, 10.0, 10.0), PAGE, &[])), Err(SnapError::Moving));
            assert_eq!(snap(&SnapRequest::new(r(0.0, 0.0, 10.0, 10.0), r(0.0, 0.0, v, 10.0), &[])), Err(SnapError::Page));
            let mut q = SnapRequest::new(r(0.0, 0.0, 10.0, 10.0), PAGE, &[]);
            q.zoom = v;
            assert!(v.is_finite() || snap(&q) == Err(SnapError::Zoom));
            q.zoom = 1.0;
            q.tolerance_px = v;
            assert!(v.is_finite() || snap(&q) == Err(SnapError::Tolerance));
        }
        for zoom in [0.0, -1.0] {
            let mut q = SnapRequest::new(r(0.0, 0.0, 10.0, 10.0), PAGE, &[]);
            q.zoom = zoom;
            assert_eq!(snap(&q), Err(SnapError::Zoom));
        }
        let targets = [r(f64::NAN, 0.0, 1.0, 1.0), ViewRect { x0: 5.0, y0: 0.0, x1: 1.0, y1: 1.0 }, r(100.0, 100.0, 200.0, 200.0)];
        let s = snap_ok(r(102.0, 300.0, 150.0, 330.0), &targets);
        assert_eq!(s.considered, 1);
        assert_eq!(s.guides.first().map(|g| g.target), Some(Target::Object(2)));
    }
}
