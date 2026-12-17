//! How a page is shown: the part of user space its crop box shows, turned by its `/Rotate`, at
//! its shown size. Maps points between PDF user space (y up) and the shown page (points from its
//! top-left corner, y down).

use crate::Rotation;

/// How a page is shown: which part of user space it shows, turned how far, and how large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageFrame {
    /// The crop box in user space, `[x0, y0, x1, y1]`.
    pub crop: [f64; 4],
    /// The page's `/Rotate`, clockwise.
    pub rotation: Rotation,
    /// The shown width and height in points, after `/Rotate` and `/UserUnit`.
    pub size: [f64; 2],
}

impl PageFrame {
    /// The shortest crop box side and shown side the maps use as they are, in points: a shorter
    /// one counts as this long.
    pub const MIN_SIDE: f64 = 1e-3;

    /// A user-space point where the page shows it: points from its top-left corner, y down. A crop
    /// box side shorter than [`Self::MIN_SIDE`] counts as that long.
    pub fn to_view(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [cx0, cy0, cx1, cy1] = self.crop;
        let (u, v) = ((x - cx0) / (cx1 - cx0).max(Self::MIN_SIDE), (cy1 - y) / (cy1 - cy0).max(Self::MIN_SIDE));
        let (a, b) = match self.rotation {
            Rotation::R90 => (1.0 - v, u),
            Rotation::R180 => (1.0 - u, 1.0 - v),
            Rotation::R270 => (v, 1.0 - u),
            Rotation::R0 => (u, v),
        };
        [a * self.size[0], b * self.size[1]]
    }

    /// A shown point back in user space: the inverse of [`Self::to_view`]. A shown side shorter
    /// than [`Self::MIN_SIDE`] counts as that long.
    pub fn to_user(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [cx0, cy0, cx1, cy1] = self.crop;
        let (a, b) = (x / self.size[0].max(Self::MIN_SIDE), y / self.size[1].max(Self::MIN_SIDE));
        let (u, v) = match self.rotation {
            Rotation::R90 => (b, 1.0 - a),
            Rotation::R180 => (1.0 - a, 1.0 - b),
            Rotation::R270 => (1.0 - b, a),
            Rotation::R0 => (a, b),
        };
        [cx0 + u * (cx1 - cx0), cy1 - v * (cy1 - cy0)]
    }
}
