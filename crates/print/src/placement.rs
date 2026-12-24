// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! Where a page sits on the paper: displacements the user chose from where the layout places a page
//! of a one-page-per-sheet print (Fit, Actual size, Shrink or a custom scale), so that a page printed
//! too large for its sheet can be moved to choose what is cut off.

use std::collections::BTreeMap;

use crate::PrintError;
use crate::sheets::Placement;

/// Below this many points either way, a displacement is not one.
const SETTLED: f64 = 0.01;

/// The largest displacement either way, in points: the largest side a page can be displayed at
/// (14 400 pt times the largest `/UserUnit`, ISO 32000-2 Annex C) moves any page's
/// edge onto or off any sheet.
pub const MAX_SHIFT: f64 = 14_400.0 * pdfcraft_model::MAX_USER_UNIT;

/// A displacement from the layout's placement, in paper points: `dx` rightward, `dy` downward.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Offset {
    pub dx: f64,
    pub dy: f64,
}

impl Offset {
    fn settled(self) -> bool {
        self.dx.abs() < SETTLED && self.dy.abs() < SETTLED
    }
}

/// One axis of a displacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Left to right.
    Across,
    /// Top to bottom.
    Down,
}

/// The displacement of each moved page, keyed by the page's index in the document. A page that
/// is not listed keeps the layout's placement. Empty by default, which prints as before.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Positions {
    moved: BTreeMap<usize, Offset>,
}

impl Positions {
    /// This page's displacement, zero when it was not moved.
    pub fn of(&self, page: usize) -> Offset {
        self.moved.get(&page).copied().unwrap_or_default()
    }

    pub fn is_moved(&self, page: usize) -> bool {
        self.moved.contains_key(&page)
    }

    /// How many pages carry a displacement.
    pub fn moved_count(&self) -> usize {
        self.moved.len()
    }

    pub fn any(&self) -> bool {
        !self.moved.is_empty()
    }

    /// Set this page's displacement; a settled one removes the entry.
    pub fn set(&mut self, page: usize, offset: Offset) {
        if offset.settled() {
            self.moved.remove(&page);
        } else {
            self.moved.insert(page, offset);
        }
    }

    /// Move this page a further `dx`, `dy` points (rightward, downward). Dragging and the arrow
    /// keys both come here.
    pub fn nudge(&mut self, page: usize, dx: f64, dy: f64) {
        let was = self.of(page);
        self.set(page, Offset { dx: was.dx + dx, dy: was.dy + dy });
    }

    /// Set one axis to `value` points, leaving the other alone. Setting an axis to 0 puts the page
    /// back that way.
    pub fn set_axis(&mut self, page: usize, axis: Axis, value: f64) {
        let mut next = self.of(page);
        match axis {
            Axis::Across => next.dx = value,
            Axis::Down => next.dy = value,
        }
        self.set(page, next);
    }

    /// Put this page back where the layout placed it.
    pub fn reset(&mut self, page: usize) {
        self.moved.remove(&page);
    }

    /// Put every page back where the layout placed it.
    pub fn reset_all(&mut self) {
        self.moved.clear();
    }

    /// The same displacements under new page indices; pages `map` drops are dropped.
    pub fn remap(&self, map: impl Fn(usize) -> Option<usize>) -> Positions {
        Positions { moved: self.moved.iter().filter_map(|(&p, &o)| map(p).map(|q| (q, o))).collect() }
    }

    /// Refuse a displacement that is not a finite number of points within [`MAX_SHIFT`].
    pub(crate) fn check(&self) -> Result<(), PrintError> {
        let fine = |v: f64| v.is_finite() && v.abs() <= MAX_SHIFT;
        if self.moved.values().all(|o| fine(o.dx) && fine(o.dy)) {
            Ok(())
        } else {
            Err(PrintError::Invalid(format!("a page can move at most {MAX_SHIFT} points each way")))
        }
    }

    /// `placed` moved by its page's displacement (sheet space is y up, so down lowers it).
    pub(crate) fn displace(&self, mut placed: Placement) -> Placement {
        if let Some(o) = self.moved.get(&placed.page) {
            placed.matrix.0[4] += o.dx;
            placed.matrix.0[5] -= o.dy;
        }
        placed
    }
}

/// How far a placed page reaches past each edge of its sheet, in points; never negative, and infinite when the placement overflowed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cropped {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

impl Cropped {
    /// Whether every edge is within half a point of the paper.
    pub fn fits(self) -> bool {
        [self.left, self.right, self.top, self.bottom].iter().all(|&v| v <= 0.5)
    }
}

/// How far the visible part of `placed` reaches past a sheet of `size` (points), edge by edge.
pub fn cropped(placed: &Placement, size: (f64, f64)) -> Cropped {
    let [x0, y0, x1, y1] = placed.clip;
    let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| placed.matrix.apply(x, y));
    let (mut lo, mut hi) = ((f64::INFINITY, f64::INFINITY), (f64::NEG_INFINITY, f64::NEG_INFINITY));
    for (x, y) in corners {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    // Geometry that overflowed to infinity or NaN can't be placed on any paper: it doesn't fit.
    if corners.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
        return Cropped { left: f64::INFINITY, right: f64::INFINITY, top: f64::INFINITY, bottom: f64::INFINITY };
    }
    let past = |v: f64| v.max(0.0);
    Cropped { left: past(-lo.0), right: past(hi.0 - size.0), top: past(hi.1 - size.1), bottom: past(-lo.1) }
}
