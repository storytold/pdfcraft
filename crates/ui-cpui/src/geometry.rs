//! Turning page coordinates.
//!
//! The viewer may turn a page by quarter turns, and everything drawn over a page (the selection,
//! search hits, links, the shape being drawn) has to follow the turned raster. Points are in
//! points from the page's top-left corner, y down: the text layer's view space.

/// The size of a width x height page after turns quarter turns clockwise.
pub fn turned_size(width: f32, height: f32, turns: u8) -> (f32, f32) {
    if turns % 2 == 1 { (height, width) } else { (width, height) }
}

/// Where the point (x, y) of the unturned page lands once the page is turned by turns quarter
/// turns clockwise. size is the unturned page's size.
pub fn turn_point(x: f32, y: f32, size: (f32, f32), turns: u8) -> (f32, f32) {
    let (w, h) = size;
    match turns % 4 {
        0 => (x, y),
        1 => (h - y, x),
        2 => (w - x, h - y),
        _ => (y, w - x),
    }
}

/// The inverse of turn_point: a point of the turned page, in the unturned page's coordinates.
pub fn unturn_point(x: f32, y: f32, size: (f32, f32), turns: u8) -> (f32, f32) {
    let (w, h) = size;
    match turns % 4 {
        0 => (x, y),
        1 => (y, h - x),
        2 => (w - x, h - y),
        _ => (w - y, x),
    }
}

/// turn_point for a rectangle [x0, y0, x1, y1].
pub fn turn_rect(rect: [f32; 4], size: (f32, f32), turns: u8) -> [f32; 4] {
    corners(turn_point(rect[0], rect[1], size, turns), turn_point(rect[2], rect[3], size, turns))
}

/// The bounding box of two opposite corners.
fn corners(a: (f32, f32), b: (f32, f32)) -> [f32; 4] {
    [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarter_turn_swaps_the_size() {
        assert_eq!(turned_size(612.0, 792.0, 1), (792.0, 612.0));
        assert_eq!(turned_size(612.0, 792.0, 2), (612.0, 792.0));
    }

    #[test]
    fn turning_and_unturning_give_the_point_back() {
        let size = (612.0, 792.0);
        for turns in 0..4 {
            let (x, y) = (123.0, 456.0);
            let (tx, ty) = turn_point(x, y, size, turns);
            let (ux, uy) = unturn_point(tx, ty, size, turns);
            assert!((ux - x).abs() < 0.001 && (uy - y).abs() < 0.001, "turns {turns}");
        }
    }

    #[test]
    fn a_quarter_turn_moves_the_top_left_corner_to_the_top_right() {
        assert_eq!(turn_point(0.0, 0.0, (612.0, 792.0), 1), (792.0, 0.0));
        assert_eq!(turn_point(612.0, 0.0, (612.0, 792.0), 1), (792.0, 612.0));
    }

    #[test]
    fn a_rectangle_stays_a_rectangle() {
        assert_eq!(turn_rect([10.0, 20.0, 30.0, 50.0], (100.0, 200.0), 1), [150.0, 10.0, 180.0, 30.0]);
    }
}
