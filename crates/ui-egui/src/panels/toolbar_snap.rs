//! Where the floating toolbar stands in the page area: an edge it was dropped by holds it, so it stays there as the
//! panels beside the page open and close and the window is resized.

use egui::{Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};

/// The room between the toolbar and the edge of the page area that holds it.
const MARGIN: f32 = 10.0;
/// The room the page's scroll bars take at the right and bottom edges.
const SCROLL_BAR: f32 = 10.0;
/// How far from a place it would be held at the toolbar may be dropped and still go there.
const REACH: f32 = 36.0;

/// A place along one axis of the page area.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Hold {
    Low,
    Middle,
    High,
}

/// What holds the toolbar, on each axis; `None` where it stands free.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Snap {
    x: Option<Hold>,
    y: Option<Hold>,
}

/// The positions a toolbar `size` long may take from `low` to `high`, its margins kept.
fn travel(low: f32, high: f32, size: f32) -> (f32, f32) {
    let first = low + MARGIN;
    (first, (high - MARGIN - SCROLL_BAR - size).max(first))
}

fn at(hold: Hold, (first, last): (f32, f32)) -> f32 {
    match hold {
        Hold::Low => first,
        Hold::Middle => f32::midpoint(first, last),
        Hold::High => last,
    }
}

/// The nearest of `holds` to `position` within reach; past an end is at that end.
fn nearest(position: f32, travel: (f32, f32), holds: &[Hold]) -> Option<Hold> {
    let position = position.clamp(travel.0, travel.1);
    let distance = |hold: &Hold| (at(*hold, travel) - position).abs();
    holds.iter().copied().filter(|hold| distance(hold) <= REACH).min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

impl Snap {
    /// The top left corner of the page area, where a new toolbar stands.
    pub(crate) const CORNER: Self = Self { x: Some(Hold::Low), y: Some(Hold::Low) };

    /// The top right corner.
    pub(crate) const FAR_CORNER: Self = Self { x: Some(Hold::High), y: Some(Hold::Low) };

    /// What holds a toolbar dropped at `toolbar` in `page`. A side holds it upright; the top, away from the sides, lays
    /// it across the page's middle.
    pub(crate) fn of(toolbar: Rect, page: Rect) -> Self {
        let x = nearest(toolbar.left(), travel(page.left(), page.right(), toolbar.width()), &[Hold::Low, Hold::High]);
        // Only a toolbar by a side stands by the middle or the foot of it.
        let holds: &[Hold] = if x.is_some() { &[Hold::Low, Hold::Middle, Hold::High] } else { &[Hold::Low] };
        let y = nearest(toolbar.top(), travel(page.top(), page.bottom(), toolbar.height()), holds);
        let top = (toolbar.top() - page.top() - MARGIN) <= REACH;
        if x.is_none() && top { Self { x: Some(Hold::Middle), y: Some(Hold::Low) } } else { Self { x, y } }
    }

    /// Whether the toolbar lies across the top: its tools stand in a row.
    pub(crate) fn lies(self) -> bool {
        self.x == Some(Hold::Middle)
    }

    /// Where a toolbar of `size` at `position` stands in `page`: by what holds it, and inside the page area.
    pub(crate) fn place(self, position: Pos2, size: Vec2, page: Rect) -> Pos2 {
        let along =
            |hold: Option<Hold>, position: f32, travel: (f32, f32)| hold.map_or_else(|| position.clamp(travel.0, travel.1), |hold| at(hold, travel));
        Pos2::new(
            along(self.x, position.x, travel(page.left(), page.right(), size.x)),
            along(self.y, position.y, travel(page.top(), page.bottom(), size.y)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Vec2 = Vec2::new(44.0, 300.0);

    fn page(left: f32, width: f32) -> Rect {
        Rect::from_min_size(Pos2::new(left, 80.0), Vec2::new(width, 700.0))
    }

    fn dropped(at: Pos2, page: Rect) -> (Snap, Pos2) {
        let snap = Snap::of(Rect::from_min_size(at, SIZE), page);
        (snap, snap.place(at, SIZE, page))
    }

    /// Dropped near an edge the toolbar goes to it and follows it; dropped clear of the edges it stays where it is.
    #[test]
    fn a_drop_near_an_edge_is_held_there() {
        let wide = page(270.0, 1000.0);
        let (right, place) = dropped(Pos2::new(1190.0, 300.0), wide);
        assert!(wide.contains_rect(Rect::from_min_size(place, SIZE)));
        let narrow = page(270.0, 700.0);
        let moved = right.place(place, SIZE, narrow);
        assert_eq!(wide.right() - place.x, narrow.right() - moved.x, "it follows the edge that holds it");
        let free = Pos2::new(700.0, 180.0);
        assert_eq!(dropped(free, wide).1, free);
        // Away from the sides, the middle of the page area holds nothing: a taller one leaves it where it is.
        let middle = Pos2::new(700.0, 275.0);
        let (snap, place) = dropped(middle, wide);
        let taller = Rect::from_min_size(wide.min, Vec2::new(1000.0, 900.0));
        assert_eq!(snap.place(place, SIZE, taller), place);
    }

    /// The top lays the toolbar across the page, in its middle; a side, and the corner of both, stands it upright.
    #[test]
    fn the_top_lays_the_toolbar_and_a_side_stands_it() {
        let page = page(270.0, 1000.0);
        let (top, place) = dropped(Pos2::new(600.0, 95.0), page);
        assert!(top.lies() && place.y < 120.0);
        for at in [Pos2::new(285.0, 95.0), Pos2::new(285.0, 400.0), Pos2::new(1200.0, 95.0), Pos2::new(700.0, 180.0)] {
            assert!(!dropped(at, page).0.lies(), "{at:?}");
        }
    }

    /// Dropped over a panel, or left outside a page area that shrank, the toolbar comes back inside.
    #[test]
    fn the_toolbar_stays_inside_the_page_area() {
        let wide = page(270.0, 1000.0);
        for at in [Pos2::new(0.0, 0.0), Pos2::new(5000.0, 5000.0), Pos2::new(700.0, 400.0)] {
            let (snap, _) = dropped(at, wide);
            let small = page(270.0, 300.0);
            assert!(small.contains_rect(Rect::from_min_size(snap.place(at, SIZE, small), SIZE)));
        }
    }
}
