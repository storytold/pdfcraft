//! Snapping in PDF user space: rectangles as a PDF stores them (y up, before `/Rotate`), snapped
//! along the axes the page is shown with, and the answer given back in user space.

use super::{Axis, Edge, MAX_COORDINATE, Motion, Snap, SnapError, SnapRequest, Target, ViewRect, snap};
use crate::Rotation;

/// How a page is shown: which part of user space it shows, turned how far, and how large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageFrame {
    /// The crop box in user space, `[x0, y0, x1, y1]` with `x0 < x1` and `y0 < y1`.
    pub crop: [f64; 4],
    /// The page's `/Rotate`, clockwise.
    pub rotation: Rotation,
    /// The shown width and height in points, after `/Rotate` and `/UserUnit`.
    pub size: [f64; 2],
}

impl PageFrame {
    /// Finite, within [`MAX_COORDINATE`], with a crop box and a size larger than nothing.
    pub fn is_valid(&self) -> bool {
        let [x0, y0, x1, y1] = self.crop;
        let ok = |v: &f64| v.is_finite() && v.abs() <= MAX_COORDINATE;
        self.crop.iter().all(ok) && x1 > x0 && y1 > y0 && self.size.iter().all(|v| ok(v) && *v > 0.0)
    }

    /// A user-space point where the page shows it: points from its top-left corner, y down. The
    /// same map as the renderer's `PageInfo::user_to_view_f64`.
    pub fn to_view(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [cx0, cy0, cx1, cy1] = self.crop;
        let (u, v) = ((x - cx0) / (cx1 - cx0), (cy1 - y) / (cy1 - cy0));
        let (a, b) = match self.rotation {
            Rotation::R90 => (1.0 - v, u),
            Rotation::R180 => (1.0 - u, 1.0 - v),
            Rotation::R270 => (v, 1.0 - u),
            Rotation::R0 => (u, v),
        };
        [a * self.size[0], b * self.size[1]]
    }

    /// A shown point back in user space: the inverse of [`Self::to_view`].
    pub fn to_user(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [cx0, cy0, cx1, cy1] = self.crop;
        let (a, b) = (x / self.size[0], y / self.size[1]);
        let (u, v) = match self.rotation {
            Rotation::R90 => (b, 1.0 - a),
            Rotation::R180 => (1.0 - a, 1.0 - b),
            Rotation::R270 => (1.0 - b, a),
            Rotation::R0 => (a, b),
        };
        [cx0 + u * (cx1 - cx0), cy1 - v * (cy1 - cy0)]
    }

    /// A user-space rectangle `[x0, y0, x1, y1]` where the page shows it.
    pub fn rect_to_view(&self, r: [f64; 4]) -> ViewRect {
        let (a, b) = (self.to_view([r[0], r[1]]), self.to_view([r[2], r[3]]));
        ViewRect::new(a[0], a[1], b[0], b[1])
    }

    /// A shown rectangle in user space, `[x0, y0, x1, y1]` with the smaller corner first.
    pub fn rect_to_user(&self, r: &ViewRect) -> [f64; 4] {
        let (a, b) = (self.to_user([r.x0, r.y0]), self.to_user([r.x1, r.y1]));
        [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]
    }

    /// The whole page as shown.
    pub fn page(&self) -> ViewRect {
        ViewRect::new(0.0, 0.0, self.size[0], self.size[1])
    }
}

/// [`SnapRequest`] in user space. Edges and axes in [`Motion`] are as the page is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UserSnapRequest<'a> {
    /// Where the box would be without snapping, `[x0, y0, x1, y1]` in user space.
    pub moving: [f64; 4],
    /// How the page is shown; its edges and centre are targets.
    pub frame: PageFrame,
    /// The other boxes in user space, without the one being moved. Invalid ones are skipped.
    pub targets: &'a [[f64; 4]],
    pub tolerance_px: f64,
    pub zoom: f64,
    /// The part of the page on screen, in user space.
    pub visible: Option<[f64; 4]>,
    /// The pointer, in user space.
    pub pointer: Option<[f64; 2]>,
    pub motion: Motion,
}

impl<'a> UserSnapRequest<'a> {
    /// A request with the default tolerance at 100 % zoom, the whole page visible and no pointer.
    pub fn new(moving: [f64; 4], frame: PageFrame, targets: &'a [[f64; 4]]) -> Self {
        Self { moving, frame, targets, tolerance_px: super::DEFAULT_TOLERANCE_PX, zoom: 1.0, visible: None, pointer: None, motion: Motion::Move }
    }
}

/// A guide in user space: a straight segment from `from` to `to`. `axis` is as shown: `X` for a
/// line that looks vertical, which on a page turned a quarter is horizontal in user space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UserGuide {
    pub axis: Axis,
    pub from: [f64; 2],
    pub to: [f64; 2],
    pub moving: Edge,
    pub target: Target,
    pub target_edge: Edge,
}

/// Where the box lands, in user space, and the same answer as shown.
#[derive(Clone, Debug, PartialEq)]
pub struct UserSnap {
    /// How far snapping moved the box (or its dragged edges), as a user-space vector.
    pub offset: [f64; 2],
    /// The landed box in user space, smaller corner first.
    pub rect: [f64; 4],
    pub guides: Vec<UserGuide>,
    /// The snap as the page shows it, with `snapped`, `considered` and `truncated`.
    pub shown: Snap,
}

/// Snap a user-space box on a page shown through `request.frame`. The snapping happens along the
/// shown axes, so a page's `/Rotate` decides which user-space edge is its left.
pub fn snap_user(request: &UserSnapRequest<'_>) -> Result<UserSnap, SnapError> {
    let frame = request.frame;
    if !frame.is_valid() {
        return Err(SnapError::Page);
    }
    let targets: Vec<ViewRect> = request.targets.iter().map(|t| frame.rect_to_view(*t)).collect();
    let shown = snap(&SnapRequest {
        moving: frame.rect_to_view(request.moving),
        page: frame.page(),
        targets: &targets,
        tolerance_px: request.tolerance_px,
        zoom: request.zoom,
        visible: request.visible.map(|v| frame.rect_to_view(v)),
        pointer: request.pointer.map(|p| frame.to_view(p)),
        motion: request.motion,
    })?;
    let (origin, moved) = (frame.to_user([0.0, 0.0]), frame.to_user(shown.offset));
    let guides = shown
        .guides
        .iter()
        .map(|g| {
            let (from, to) = match g.axis {
                Axis::X => ([g.position, g.from], [g.position, g.to]),
                Axis::Y => ([g.from, g.position], [g.to, g.position]),
            };
            UserGuide {
                axis: g.axis,
                from: frame.to_user(from),
                to: frame.to_user(to),
                moving: g.moving,
                target: g.target,
                target_edge: g.target_edge,
            }
        })
        .collect();
    Ok(UserSnap { offset: [moved[0] - origin[0], moved[1] - origin[1]], rect: frame.rect_to_user(&shown.rect), guides, shown })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a page turned a quarter clockwise, user-space y runs left to right as shown: a box whose
    /// bottom edge (user space) is 3 points above a target's lands on it, moving only in y, and the
    /// guide is shown vertical but is a horizontal line in user space.
    #[test]
    fn a_quarter_turned_page_snaps_user_space_boxes_along_the_shown_axes() {
        let frame = PageFrame { crop: [0.0, 0.0, 200.0, 300.0], rotation: Rotation::R90, size: [300.0, 200.0] };
        let targets = [[50.0, 100.0, 80.0, 160.0]];
        let s = snap_user(&UserSnapRequest::new([120.0, 103.0, 140.0, 125.0], frame, &targets)).unwrap();
        assert!((s.offset[0]).abs() < 1e-9 && (s.offset[1] + 3.0).abs() < 1e-9, "{s:?}");
        assert!((s.rect[1] - 100.0).abs() < 1e-9, "{s:?}");
        let g = s.guides.first().unwrap();
        assert_eq!((g.axis, g.moving, g.target, g.target_edge), (Axis::X, Edge::Left, Target::Object(0), Edge::Left));
        assert!((g.from[1] - 100.0).abs() < 1e-9 && (g.to[1] - 100.0).abs() < 1e-9 && g.from[0] != g.to[0], "{g:?}");
    }

    /// On a US Letter page, mapping user space to the shown page leaves errors in the last bit of
    /// many quarter points. An exact tie between two edges and two centres still goes to the
    /// edges, so the box lands on the target's left edge.
    #[test]
    fn rounding_in_the_page_transform_does_not_decide_a_tie() {
        let frame = PageFrame { crop: [0.0, 0.0, 612.0, 792.0], rotation: Rotation::R0, size: [612.0, 792.0] };
        // Left edges 2 apart one way, centres (21 and 19) 2 apart the other way.
        let targets = [[7.0, 100.0, 35.0, 120.0]];
        let s = snap_user(&UserSnapRequest::new([9.0, 300.0, 29.0, 320.0], frame, &targets)).unwrap();
        let g = s.guides.first().unwrap();
        assert_eq!((g.moving, g.target_edge), (Edge::Left, Edge::Left), "{s:?}");
        assert!((s.rect[0] - 7.0).abs() < 1e-9, "{s:?}");
    }

    /// A crop box with no area, a zero size or a non-finite number is refused before snapping.
    #[test]
    fn an_unusable_frame_is_refused() {
        let ok = PageFrame { crop: [0.0, 0.0, 200.0, 300.0], rotation: Rotation::R0, size: [200.0, 300.0] };
        for frame in [
            PageFrame { crop: [0.0, 0.0, 0.0, 300.0], ..ok },
            PageFrame { size: [0.0, 300.0], ..ok },
            PageFrame { crop: [f64::NAN, 0.0, 200.0, 300.0], ..ok },
            PageFrame { size: [f64::INFINITY, 300.0], ..ok },
        ] {
            assert_eq!(snap_user(&UserSnapRequest::new([1.0, 1.0, 2.0, 2.0], frame, &[])), Err(SnapError::Page));
        }
    }
}
