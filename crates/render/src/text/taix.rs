//! Reinsertion of headings into a reading order, adapted from Taix-layout 0.2.0 (MIT): its `attachments.rs` and the
//! row sort of its `regions.rs`. Taix-layout is the work of the author of this change, who contributes this adaptation
//! under this repository's licence. It is XY-Cut++'s cross-modal matching (§4.3): each deferred region is placed next
//! to the anchor its geometry scores best.
//!
//! Every deferred region here is a heading across a gutter, so only Taix-layout's heading placement is kept, scored in
//! `f64`: its overlap term is the square of the heading's length, beside which an `f32` loses the pull to the left
//! that puts a heading before the first column under it. Taix-layout's whitespace cut is not used: on stacked articles
//! it reads the first column of each before the second of the first, so `xycut.rs` finds the main order, with its own
//! tests for which valleys are gutters.

/// A rectangle in page coordinates, y growing downwards.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

/// A region to order: its box, and the point that groups it into rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Region {
    bounds: Rect,
    center: [f64; 2],
}

impl Region {
    pub(super) fn of(b: [f32; 4]) -> Self {
        let [left, top, right, bottom] = b.map(f64::from);
        Region { bounds: Rect { left, top, right, bottom }, center: [(left + right) / 2.0, (top + bottom) / 2.0] }
    }
}

/// `order`, indices into `items` in reading order, with the headings `deferred` placed in it top to bottom (rows of
/// centres less than `row_band` apart left to right): each one next to the anchor it scores best against, before it
/// or, when the anchor ends above it, after it.
pub(super) fn merge(items: &[Region], mut order: Vec<usize>, mut deferred: Vec<usize>, row_band: f32) -> Vec<usize> {
    order.reserve(deferred.len());
    sort_rows(items, &mut deferred, f64::from(row_band));
    for index in deferred {
        let position = locate(&order, items, items[index].bounds);
        order.insert(position, index);
    }
    order
}

/// Sorts `indexes` by centre, top to bottom, then each row (centres less than `row_band` below its first) left to
/// right.
fn sort_rows(items: &[Region], indexes: &mut [usize], row_band: f64) {
    indexes.sort_by(|&a, &b| {
        let (p, q) = (items[a].center, items[b].center);
        p[1].total_cmp(&q[1]).then_with(|| p[0].total_cmp(&q[0]))
    });
    let mut remainder = indexes;
    while let Some(&first) = remainder.first() {
        let baseline = items[first].center[1];
        let row_end = remainder[1..]
            .iter()
            .position(|&index| !matches!((items[index].center[1] - baseline).partial_cmp(&row_band), Some(std::cmp::Ordering::Less)))
            .map_or(remainder.len(), |offset| offset + 1);
        let (row, rest) = remainder.split_at_mut(row_end);
        row.sort_by(|&a, &b| {
            let (p, q) = (items[a].center, items[b].center);
            p[0].total_cmp(&q[0]).then_with(|| p[1].total_cmp(&q[1]))
        });
        remainder = rest;
    }
}

/// The placement score of a heading `subject` next to an anchor, with Taix-layout's heading weights: overlap first,
/// then a pull to the left, and the distance and how far the anchor stands below it (ten times as much when it does
/// not) at a tenth; lower is better. A tall heading (set sideways) weighs overlap less and height more.
struct Cost {
    subject: Rect,
    overlap_weight: f64,
    distance_weight: f64,
    vertical_weight: f64,
    left_weight: f64,
}

impl Cost {
    fn prepare(area: Rect) -> Self {
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let extent = width.max(height);
        let scale = if extent > 0.0 { extent } else { 1.0 };
        let (overlap, distance, vertical) = if width > height { (1.0, 0.1, 0.1) } else { (0.2, 0.1, 1.0) };
        Self {
            subject: area,
            overlap_weight: scale * scale * overlap,
            distance_weight: scale * distance,
            vertical_weight: vertical,
            left_weight: 1.0 / scale,
        }
    }

    fn score(&self, target: Rect) -> f64 {
        let area = self.subject;
        let intersects = area.left < target.right && area.right > target.left && area.top < target.bottom && area.bottom > target.top;
        let overlap = if intersects { 0.0 } else { 100.0 };
        let proximity = distance(area.left, area.right, target.left, target.right).min(distance(area.top, area.bottom, target.top, target.bottom));
        let vertical = if target.top >= area.bottom { target.top - area.top } else { (area.bottom - target.top) * 10.0 };
        self.overlap_weight * overlap + self.distance_weight * proximity + self.vertical_weight * vertical + self.left_weight * target.left
    }
}

/// The gap between two intervals, 0 where they overlap.
fn distance(low: f64, high: f64, other_low: f64, other_high: f64) -> f64 {
    if high < other_low {
        other_low - high
    } else if low > other_high {
        low - other_high
    } else {
        0.0
    }
}

/// Where in `order` the heading `area` goes: next to the anchor with the best score, after it when it ends above the
/// heading. The first of equal scores wins.
fn locate(order: &[usize], items: &[Region], area: Rect) -> usize {
    let cost = Cost::prepare(area);
    let mut position = order.len();
    let mut best = f64::INFINITY;
    for (offset, &index) in order.iter().enumerate() {
        let target = items[index].bounds;
        let score = cost.score(target);
        if score < best {
            best = score;
            position = offset + usize::from(target.bottom <= area.top);
        }
    }
    position
}
