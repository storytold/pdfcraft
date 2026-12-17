//! Smart-guide snapping properties over generated pages: the nearest line wins, the axes are
//! independent, a landed box stays put, a page snaps as it is shown whatever its rotation, and no
//! input panics.

use pdfcraft_geom::Rotation;
use pdfcraft_geom::snap::{Axis, Edge, MAX_CANDIDATES, Motion, PageFrame, SnapRequest, UserSnapRequest, ViewRect, snap, snap_user};
use proptest::prelude::*;

const PAGE: ViewRect = ViewRect { x0: 0.0, y0: 0.0, x1: 600.0, y1: 800.0 };

/// The two edges and the centre of `r` along `axis`.
fn lines(r: &ViewRect, axis: Axis) -> [f64; 3] {
    let (lo, hi) = match axis {
        Axis::X => (r.x0, r.x1),
        Axis::Y => (r.y0, r.y1),
    };
    [lo, hi, lo + (hi - lo) / 2.0]
}

/// The smallest distance from a line of `moving` to a line of the page or a target along `axis`.
fn nearest(moving: &ViewRect, targets: &[ViewRect], axis: Axis) -> f64 {
    let mut best = f64::INFINITY;
    for t in targets.iter().chain([&PAGE]) {
        for m in lines(moving, axis) {
            for l in lines(t, axis) {
                best = best.min((l - m).abs());
            }
        }
    }
    best
}

/// `d` in whole millionths of a point, as `snap` compares distances with its reach.
fn steps(d: f64) -> f64 {
    (d.abs() / 1e-6).round()
}

/// A snapped axis moves by the nearest distance within the tolerance and lands on a reported
/// line; an axis with nothing in reach doesn't move.
fn check_nearest_line_wins(moving: ViewRect, targets: &[ViewRect], tolerance_px: f64) -> Result<(), String> {
    let mut q = SnapRequest::new(moving, PAGE, targets);
    q.tolerance_px = tolerance_px;
    let s = snap(&q).map_err(|e| e.to_string())?;
    for (i, axis) in [Axis::X, Axis::Y].into_iter().enumerate() {
        let (offset, snapped) = (s.offset[i], s.snapped[i]);
        let want = nearest(&moving, targets, axis);
        if snapped != (steps(want) <= steps(tolerance_px)) {
            return Err(format!("{axis:?}: snapped {snapped} with the nearest line {want} away"));
        }
        if (offset.abs() - if snapped { want } else { 0.0 }).abs() > 1e-9 {
            return Err(format!("{axis:?}: moved {offset}, the nearest line is {want} away"));
        }
        let landed = lines(&s.rect, axis);
        let on_line = s.guides.iter().filter(|g| g.axis == axis).any(|g| landed.iter().any(|m| (m - g.position).abs() <= 1e-6));
        if snapped && !on_line {
            return Err(format!("{axis:?}: snapped but no guide runs along the landed box"));
        }
    }
    Ok(())
}

/// How far x snaps doesn't depend on where the box is in y, and the other way round.
fn check_axes_are_independent(moving: ViewRect, targets: &[ViewRect], dx: f64, dy: f64) -> Result<(), String> {
    let at = |r: ViewRect| snap(&SnapRequest::new(r, PAGE, targets)).map_err(|e| e.to_string());
    let (here, down, right) = (at(moving)?, at(moving.translated([0.0, dy]))?, at(moving.translated([dx, 0.0]))?);
    if here.snapped[0] != down.snapped[0] || (here.offset[0].abs() - down.offset[0].abs()).abs() > 1e-9 {
        return Err(format!("moving down by {dy} changed the x snap: {:?} -> {:?}", here.offset, down.offset));
    }
    if here.snapped[1] != right.snapped[1] || (here.offset[1].abs() - right.offset[1].abs()).abs() > 1e-9 {
        return Err(format!("moving right by {dx} changed the y snap: {:?} -> {:?}", here.offset, right.offset));
    }
    Ok(())
}

/// A box that has landed snaps again where it is.
fn check_a_landed_box_stays(moving: ViewRect, targets: &[ViewRect]) -> Result<(), String> {
    let first = snap(&SnapRequest::new(moving, PAGE, targets)).map_err(|e| e.to_string())?;
    let again = snap(&SnapRequest::new(first.rect, PAGE, targets)).map_err(|e| e.to_string())?;
    if again.offset.iter().any(|d| d.abs() > 1e-6) {
        return Err(format!("landed at {:?}, then moved {:?}", first.rect, again.offset));
    }
    Ok(())
}

/// Any numbers at all are refused or give a finite landing within reach.
fn check_any_numbers(v: [f64; 8], tolerance_px: f64, zoom: f64) -> Result<(), String> {
    let [a, b, c, d, e, f, g, h] = v;
    let targets = [ViewRect { x0: e, y0: f, x1: g, y1: h }, ViewRect::new(e, f, g, h), ViewRect::new(10.0, 10.0, 20.0, 20.0)];
    let mut q = SnapRequest::new(ViewRect { x0: a, y0: b, x1: c, y1: d }, ViewRect::new(0.0, 0.0, e.abs(), f.abs()), &targets);
    q.tolerance_px = tolerance_px;
    q.zoom = zoom;
    q.pointer = Some([g, h]);
    q.visible = Some(ViewRect::new(a, b, g, h));
    let Ok(s) = snap(&q) else { return Ok(()) };
    // Distances count to the nearest millionth of a point, so a snap reaches half of one further.
    let reach = tolerance_px / zoom + 0.5e-6;
    if s.offset.iter().any(|o| !o.is_finite() || o.abs() > reach) {
        return Err(format!("offset {:?} with reach {reach}", s.offset));
    }
    if ![s.rect.x0, s.rect.y0, s.rect.x1, s.rect.y1].iter().all(|v| v.is_finite()) || s.considered > MAX_CANDIDATES {
        return Err(format!("landed at {:?} after {} targets", s.rect, s.considered));
    }
    Ok(())
}

/// The same boxes given in user space on a page that shows them as `shown`, through `rotation`, a
/// crop box at `origin` and a `/UserUnit` of `unit`, snap exactly as `shown` does, and the landed
/// box maps back to the shown one. Sizes are powers of two and boxes sit on a quarter-point grid,
/// so the maps are exact and even ties must come out the same.
fn check_rotation_shows_the_same_snap(moving: ViewRect, targets: &[ViewRect], rotation: Rotation, origin: [f64; 2], unit: f64) -> Result<(), String> {
    let size = [512.0, 1024.0];
    let (w, h) = if rotation.swaps_axes() { (size[1], size[0]) } else { (size[0], size[1]) };
    let frame = PageFrame { crop: [origin[0], origin[1], origin[0] + w / unit, origin[1] + h / unit], rotation, size };
    let shown = snap(&SnapRequest::new(moving, frame.page(), targets)).map_err(|e| e.to_string())?;
    let user: Vec<[f64; 4]> = targets.iter().map(|t| frame.rect_to_user(t)).collect();
    let s = snap_user(&UserSnapRequest::new(frame.rect_to_user(&moving), frame, &user)).map_err(|e| e.to_string())?;
    if s.shown != shown {
        return Err(format!("{rotation:?}: user space gave {:?}, shown gave {shown:?}", s.shown));
    }
    if frame.rect_to_view(s.rect) != shown.rect {
        return Err(format!("{rotation:?}: landed at {:?} in user space, shown at {:?}", s.rect, shown.rect));
    }
    let origin = frame.to_user([0.0, 0.0]);
    let moved = frame.to_view([origin[0] + s.offset[0], origin[1] + s.offset[1]]);
    if moved != shown.offset {
        return Err(format!("{rotation:?}: user-space offset {:?} shows as {moved:?}, not {:?}", s.offset, shown.offset));
    }
    for (user, g) in s.guides.iter().zip(&shown.guides) {
        let ends = match g.axis {
            Axis::X => [[g.position, g.from], [g.position, g.to]],
            Axis::Y => [[g.from, g.position], [g.to, g.position]],
        };
        if [frame.to_view(user.from), frame.to_view(user.to)] != ends || user.moving != g.moving || user.target_edge != g.target_edge {
            return Err(format!("{rotation:?}: guide {user:?} doesn't show as {g:?}"));
        }
    }
    Ok(())
}

/// A resize moves only its dragged edges, never past the opposite edge, and each axis that snaps
/// reports a guide from its dragged edge; an axis without one doesn't snap.
fn check_a_resize_moves_only_its_dragged_edges(moving: ViewRect, targets: &[ViewRect], x: Option<Edge>, y: Option<Edge>) -> Result<(), String> {
    let mut q = SnapRequest::new(moving, PAGE, targets);
    q.motion = Motion::Resize { x, y };
    let s = snap(&q).map_err(|e| e.to_string())?;
    let edges = [
        (x == Some(Edge::Left), s.rect.x0, moving.x0),
        (x == Some(Edge::Right), s.rect.x1, moving.x1),
        (y == Some(Edge::Top), s.rect.y0, moving.y0),
        (y == Some(Edge::Bottom), s.rect.y1, moving.y1),
    ];
    if edges.iter().any(|(dragged, now, before)| !dragged && now != before) {
        return Err(format!("{x:?}/{y:?}: an edge not dragged moved: {moving:?} -> {:?}", s.rect));
    }
    for (i, (axis, edge)) in [(Axis::X, x), (Axis::Y, y)].into_iter().enumerate() {
        let reported = s.guides.iter().any(|g| g.axis == axis && Some(g.moving) == edge);
        if s.snapped[i] && (edge.is_none() || !reported) {
            return Err(format!("{axis:?} snapped with dragged edge {edge:?} and guides {:?}", s.guides));
        }
    }
    Ok(())
}

/// A box from a corner and a size, on or near the page, on a quarter-point grid so ties happen.
fn boxes() -> impl Strategy<Value = ViewRect> {
    (-200i32..2800, -200i32..3600, 0i32..1200, 0i32..800).prop_map(|(x, y, w, h)| {
        let q = |v: i32| f64::from(v) / 4.0;
        ViewRect::new(q(x), q(y), q(x + w), q(y + h))
    })
}

/// A box at most 10 points wide or tall, so a line in reach can lie past its opposite edge.
fn narrow_boxes() -> impl Strategy<Value = ViewRect> {
    (-200i32..2800, -200i32..3600, 0i32..40, 0i32..40).prop_map(|(x, y, w, h)| {
        let q = |v: i32| f64::from(v) / 4.0;
        ViewRect::new(q(x), q(y), q(x + w), q(y + h))
    })
}

/// Reach counts in millionths of a point: a line 3 points away is in reach of a tolerance that
/// rounds to 3 points in those steps, and out of reach of one a step short of it.
#[test]
fn reach_is_compared_in_millionths_of_a_point() {
    let target = [ViewRect::new(104.0, 500.0, 200.0, 700.0)];
    for tolerance in [2.999_999_7, 2.999_999_4] {
        assert_eq!(check_nearest_line_wins(ViewRect::new(100.0, 100.0, 101.0, 101.0), &target, tolerance), Ok(()), "{tolerance}");
    }
}

proptest! {
    #[test]
    fn the_nearest_line_within_reach_wins(moving in boxes(), targets in prop::collection::vec(boxes(), 0..24), tolerance in 0.0f64..12.0) {
        prop_assert_eq!(check_nearest_line_wins(moving, &targets, tolerance), Ok(()));
    }

    #[test]
    fn each_axis_snaps_on_its_own(moving in boxes(), targets in prop::collection::vec(boxes(), 0..24), dx in -400.0f64..400.0, dy in -400.0f64..400.0) {
        prop_assert_eq!(check_axes_are_independent(moving, &targets, dx, dy), Ok(()));
    }

    #[test]
    fn a_landed_box_stays_where_it_landed(moving in boxes(), targets in prop::collection::vec(boxes(), 0..24)) {
        prop_assert_eq!(check_a_landed_box_stays(moving, &targets), Ok(()));
    }

    #[test]
    fn a_page_snaps_as_it_is_shown_whatever_its_rotation(
        moving in boxes(),
        targets in prop::collection::vec(boxes(), 0..24),
        rotation in prop::sample::select(vec![Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270]),
        origin in (-400i32..400, -400i32..400),
        unit in prop::sample::select(vec![0.5, 1.0, 2.0]),
    ) {
        let origin = [f64::from(origin.0) / 4.0, f64::from(origin.1) / 4.0];
        prop_assert_eq!(check_rotation_shows_the_same_snap(moving, &targets, rotation, origin, unit), Ok(()));
    }

    #[test]
    fn a_resize_moves_only_its_dragged_edges(
        moving in prop_oneof![boxes(), narrow_boxes()],
        targets in prop::collection::vec(boxes(), 0..24),
        x in prop::sample::select(vec![None, Some(Edge::Left), Some(Edge::Right)]),
        y in prop::sample::select(vec![None, Some(Edge::Top), Some(Edge::Bottom)]),
    ) {
        prop_assert_eq!(check_a_resize_moves_only_its_dragged_edges(moving, &targets, x, y), Ok(()));
    }

    #[test]
    fn any_numbers_are_refused_or_land_within_reach(v in prop::array::uniform8(any::<f64>()), tolerance in any::<f64>(), zoom in any::<f64>()) {
        prop_assert_eq!(check_any_numbers(v, tolerance, zoom), Ok(()));
    }
}
