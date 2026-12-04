//! Page regions in reading order, by XY-Cut++ (Shuai Liu, Youmeng Li, Jizeng Wei, "XY-Cut++: Advanced Layout
//! Ordering via Hierarchical Mask Mechanism on a Novel Benchmark", arXiv:2504.10258) over the recursive XY cut it
//! builds on (Ha, Phillips, Haralick, "Recursive X-Y cut using bounding boxes of connected components", ICDAR 1995).
//! Written from the two papers.
//!
//! The paper orders boxes a layout model has found and labelled; here the boxes are pieces of the page's lines,
//! taken before same-baseline segments are merged and parted at any gap a gutter could fill, so a gutter narrower
//! than the merges' reach, or one a run was drawn across, still parts two columns (#2387). From the paper, adapted:
//! 1. *Pre-mask* (§4.2, eqs. 1–2): a box longer than `β` = 1.3 times the median box that overlaps, along the line,
//!    at least two others is cross-layout (a heading, a pull quote, a footer across the columns). Here those it
//!    overlaps must be shorter lines of running text in two columns beside it, two or more on each side of a valley:
//!    two pieces of one line, labels on a map, or the columns of another article further down are no columns.
//!    Masked boxes take no part in finding a gutter, nor does text in another size than the body (a caption or an
//!    author's note set across the gutter).
//! 2. *Segmentation* (§4.2, eqs. 4–5): each region is cut recursively at its widest whitespace valley. Eq. 5 cuts
//!    along x first (vertical priority) when the cross-layout density τ_d is at most θ_v = 0.9, which holds once the
//!    masked boxes are out. The paper's model labels the figures that part an article from the one above it; without
//!    them, a horizontal valley wider than the gutter beside it ([`BAND_GAP`]) is cut first, as the recursive XY cut
//!    does. A vertical valley is a gutter only between running text: [`PROSE_LINES`] lines of [`PROSE_WIDTH`]
//!    heights or more on each side, level with each other; table cells, labels and values are left to `layout.rs`.
//! 3. *Reinsertion* (§4.3): a masked box goes with the side of a cut it lies on. One set across the gutter (a pull
//!    quote, a caption or an author's note over two columns) goes with the column on its left, where `layout.rs`
//!    reads it at its height, as cross-modal matching places a cross-layout box by its nearest anchor and its top
//!    edge: each column still reads down past it before the next.
//!
//! Known limits: regions read left to right (right-to-left pages too, as the block order does), and a heading across
//! the columns that starts a new article less than [`BAND_GAP`] below the last one is read in its left column.

/// A box to place: a piece of a line and its line height.
pub(super) struct Item {
    pub(super) bbox: [f32; 4],
    pub(super) h: f32,
}

/// The narrowest gutter, in line heights: wider than the word gaps of loosely justified text. A line is parted into
/// items at gaps this wide.
pub(super) const GUTTER: f32 = 0.6;
/// Eq. 1's `β`: how many times the median item length a cross-layout item is longer than.
const CROSS_LENGTH: f32 = 1.3;
/// The narrowest horizontal valley that parts a region into bands, in median line heights: wider than a paragraph
/// gap, so a column is never parted from its continuation.
const BAND_GAP: f32 = 2.0;
/// How far, as a fraction of the median line height, a line's height may stray and still be body text.
const BODY_SIZE: f32 = 0.1;
/// The narrowest horizontal valley that parts two column grids, in median line heights: wider than the leading
/// between two lines.
const GRID_GAP: f32 = 0.5;
/// How many of the widest valleys are tried as a gutter, a grid break or the columns under a cross-layout item, which
/// bounds the work on a page of many small columns.
const TRIES: usize = 8;
/// Lines of running text on each side of a gutter ...
const PROSE_LINES: usize = 3;
/// ... each at least this many median line heights long.
const PROSE_WIDTH: f32 = 8.0;
/// The deepest recursion: every cut parts at least one item off, and a page needs a few levels.
const MAX_DEPTH: u32 = 48;
/// How far above or below a cross-layout item, in its line heights, the columns it spans stand at most.
const NEAR: f32 = 2.0;
/// Item pairs the pre-mask compares at most; a hostile page with more is ordered without a mask.
const MASK_BUDGET: usize = 20_000_000;

/// The region each of `items` is read in, numbered in reading order.
pub(super) fn regions(items: &[Item]) -> Vec<u32> {
    let masked = cross_layout(items);
    let mut cx = Cutter { items, masked: &masked, region: vec![0; items.len()], next: 0 };
    cx.cut((0..items.len()).collect(), 0);
    cx.region
}

/// Eqs. 1–2: which of `items` are cross-layout.
fn cross_layout(items: &[Item]) -> Vec<bool> {
    let mut masked = vec![false; items.len()];
    let width = |b: &[f32; 4]| b[2] - b[0];
    let mut widths: Vec<f32> = items.iter().map(|it| width(&it.bbox)).collect();
    let Some(mid) = median(&mut widths) else { return masked };

    let is_long: Vec<bool> = items.iter().map(|it| width(&it.bbox) > CROSS_LENGTH * mid).collect();
    let long: Vec<usize> = (0..items.len()).filter(|&i| is_long[i]).collect();
    if long.len().saturating_mul(items.len()) > MASK_BUDGET {
        return masked;
    }
    for &i in &long {
        let b = items[i].bbox;
        // The columns are told by the shorter lines of running text beside it: the other lines of a heading or quote
        // span the gutter too, labels (on a map, say) make no column, and columns further down the page are another
        // article's.
        let under: Vec<(f32, f32)> = items
            .iter()
            .zip(&is_long)
            .filter(|&(o, &l)| {
                let near = (o.bbox[1] - b[3]).max(b[1] - o.bbox[3]) <= NEAR * items[i].h;
                !l && near && o.bbox[0] < b[2] && o.bbox[2] > b[0] && width(&o.bbox) >= PROSE_WIDTH * o.h
            })
            .map(|(o, _)| (o.bbox[0], o.bbox[2]))
            .collect();
        masked[i] = valleys(under.clone())
            .iter()
            .take(TRIES)
            .any(|&(lo, hi)| under.iter().filter(|s| s.1 <= lo).count() >= 2 && under.iter().filter(|s| s.0 >= hi).count() >= 2);
    }
    masked
}

fn median(v: &mut [f32]) -> Option<f32> {
    let m = v.len() / 2;
    (!v.is_empty()).then(|| *v.select_nth_unstable_by(m, f32::total_cmp).1)
}

/// The whitespace valleys of intervals `spans`, as `(start, end)`, widest first.
fn valleys(mut spans: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut reach = f32::NEG_INFINITY;
    for (lo, hi) in spans {
        if reach.is_finite() && lo > reach {
            out.push((reach, lo));
        }
        reach = reach.max(hi);
    }
    out.sort_by(|a, b| (b.1 - b.0).total_cmp(&(a.1 - a.0)));
    out
}

struct Cutter<'a> {
    items: &'a [Item],
    masked: &'a [bool],
    region: Vec<u32>,
    /// The next region number.
    next: u32,
}

impl Cutter<'_> {
    /// Whether the vertical valley `(a, b)` among the body-text items `ids` is a gutter: running text on both sides,
    /// level.
    fn is_gutter(&self, ids: &[usize], (a, b): (f32, f32), h: f32) -> bool {
        let prose = |left: bool| {
            let lines: Vec<[f32; 4]> = ids
                .iter()
                .map(|&i| self.items[i].bbox)
                .filter(|r| (if left { r[2] <= a } else { r[0] >= b }) && r[2] - r[0] >= PROSE_WIDTH * h)
                .collect();
            (lines.len() >= PROSE_LINES).then(|| lines.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), r| (lo.min(r[1]), hi.max(r[3]))))
        };
        let (Some(left), Some(right)) = (prose(true), prose(false)) else { return false };
        left.1.min(right.1) > left.0.max(right.0)
    }

    /// The widest gutter in the body text `body` of region `ids` that no other item spans, else the widest one.
    fn gutter(&self, ids: &[usize], body: &[usize], h: f32) -> Option<(f32, f32)> {
        let gutters: Vec<(f32, f32)> = valleys(body.iter().map(|&i| (self.items[i].bbox[0], self.items[i].bbox[2])).collect())
            .into_iter()
            .take(TRIES)
            .filter(|v| v.1 - v.0 >= GUTTER * h && self.is_gutter(body, *v, h))
            .collect();
        gutters.iter().copied().find(|&v| !self.straddled(ids, v)).or(gutters.first().copied())
    }

    /// Whether an item of `ids` spans the valley `(a, b)` of the body text.
    fn straddled(&self, ids: &[usize], (a, b): (f32, f32)) -> bool {
        ids.iter().any(|&i| self.items[i].bbox[0] < a && self.items[i].bbox[2] > b)
    }

    /// Eqs. 4–5: cuts the region `ids` at its widest valley, recursively, and numbers the leaves in reading order.
    fn cut(&mut self, ids: Vec<usize>, depth: u32) {
        let mut heights: Vec<f32> = ids.iter().map(|&i| self.items[i].h.max(0.1)).collect();
        let (Some(h), true) = (median(&mut heights), ids.len() >= 2 && depth < MAX_DEPTH) else { return self.leaf(&ids) };
        // Gutters are found in the body text: masked items, and captions, notes or headings set in another size, may be
        // set across one.
        let body: Vec<usize> = ids.iter().copied().filter(|&i| !self.masked[i] && (self.items[i].h - h).abs() <= BODY_SIZE * h).collect();
        let gutter = self.gutter(&ids, &body, h);
        let bands = valleys(ids.iter().map(|&i| (self.items[i].bbox[1], self.items[i].bbox[3])).collect());
        // A band break; else, where the region has no gutter, a narrower horizontal valley that parts two column
        // grids, one at least of which shows a gutter of its own (a box of three columns under a page of two).
        let band = bands.first().copied().filter(|v| v.1 - v.0 >= BAND_GAP * h).or_else(|| {
            gutter.is_none().then(|| {
                bands.iter().take(TRIES).copied().filter(|v| v.1 - v.0 >= GRID_GAP * h).find(|&(_, at)| {
                    let (above, below): (Vec<usize>, Vec<usize>) = body.iter().partition(|&&i| self.items[i].bbox[3] <= at);
                    self.gutter(&above, &above, h).is_some() || self.gutter(&below, &below, h).is_some()
                })
            })?
        });
        // Vertical priority (eq. 5), unless a band break is wider than the gutter.
        let (axis, (lo, hi)) = match (gutter, band) {
            (Some(g), Some(b)) if b.1 - b.0 > g.1 - g.0 => (1, b),
            (Some(g), _) => (0, g),
            (None, Some(b)) => (1, b),
            (None, None) => return self.leaf(&ids),
        };
        // A box set across the gutter, starting in the left column, goes with it (reinsertion).
        let first_side = |i: usize| {
            let b = self.items[i].bbox;
            (b[axis] + b[axis + 2]) / 2.0 <= (lo + hi) / 2.0 || (axis == 0 && b[0] < lo)
        };
        let (first, second): (Vec<usize>, Vec<usize>) = ids.into_iter().partition(|&i| first_side(i));
        self.cut(first, depth + 1);
        self.cut(second, depth + 1);
    }

    /// Places `ids` in a region of their own.
    fn leaf(&mut self, ids: &[usize]) {
        for &i in ids {
            if let Some(r) = self.region.get_mut(i) {
                *r = self.next;
            }
        }
        self.next = self.next.saturating_add(1);
    }
}
