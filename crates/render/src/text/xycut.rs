//! Page regions in reading order, by XY-Cut++ (Shuai Liu, Youmeng Li, Jizeng Wei, "XY-Cut++: Advanced Layout
//! Ordering via Hierarchical Mask Mechanism on a Novel Benchmark", arXiv:2504.10258) over the recursive XY cut it
//! builds on (Ha, Phillips, Haralick, "Recursive X-Y cut using bounding boxes of connected components", ICDAR 1995).
//! Written from the two papers; the reinsertion is Taix-layout's (`taix.rs`).
//!
//! The paper orders boxes a layout model has found and labelled; here the boxes are pieces of the page's lines,
//! taken before same-baseline segments are merged and parted at any gap a gutter could fill, so a gutter narrower
//! than the merges' reach, or one a run was drawn across, still parts two columns (#2387). From the paper, adapted:
//! 1. *Pre-mask* (§4.2, eqs. 1–2): a box longer than `β` = 1.3 times the median box that overlaps, along the line,
//!    at least two others is cross-layout (a heading, a pull quote, a footer across the columns). Here those it
//!    overlaps must be shorter lines of running text in two columns beside it, two or more on each side of a valley:
//!    two pieces of one line, labels on a map, or the columns of another article further down are no columns.
//!    Masked boxes take no part in finding a gutter. A block of them set closer to the text below it than to the text
//!    above it ([`HEADING_SPACE`]), or with no column running on beside it, parts the text above it from the text below
//!    it, as a heading or a title across the page. It is deferred, a region of its own placed at step 3. Its band
//!    break parts the columns it spans, even across a narrow break. A column beside it can run on across the break.
//!    Any other (a pull quote, a note across some columns) stays in the cut and goes with the column on its left.
//! 2. *Segmentation* (§4.2, eqs. 4–5): each region is cut recursively at its widest whitespace valley. Eq. 5 cuts
//!    along x first (vertical priority) when the cross-layout density τ_d is at most θ_v = 0.9, which holds once the
//!    masked boxes are out. The paper's model labels the figures that part an article from the one above it; without
//!    them, a horizontal valley wider than the gutter beside it ([`BAND_GAP`]) is cut first, except for a heading
//!    spanning one side of that gutter. A gutter separates two columns of running text, level with each other: on each
//!    side [`PROSE_LINES`] rows of [`PROSE_WIDTH`] heights or more, mostly letters, the two columns alike in width
//!    and their lines filling them ([`ALIKE`], [`UNEVEN`]). Labels and values, a table's cells or figures, the fields
//!    of a report, or one row of spaced words are no such columns and are left to `layout.rs`, which reads them as
//!    rows. Gutters are looked for in the body text, then in text of each other size that no body line spans
//!    ([`SIZES`]): a caption or a note set across a gutter takes no part, and two columns of small print beside the
//!    body still part. A box across the gutter goes with the column on its left, unless it lies below or above all of
//!    them (a note under the columns): the band break beside it is cut first.
//! 3. *Reinsertion* (§4.3): the deferred headings are placed in the order of step 2 by Taix-layout's cross-modal
//!    matching, each next to its best-scoring anchor: a heading across the columns before the article below it.
//!
//! A run of blanks, or a superscript hung into a gutter after its line, takes no part in finding regions
//! ([`Item::blank`], [`Item::host`]). A superscript painted later can still follow its line if the bounded search
//! in vertical order finds its host. Regions read left to right even on right-to-left pages. Only spacing and
//! the columns beside a heading distinguish it from a pull quote.

use std::cell::Cell;

use super::taix;

/// A box to place: a piece of a line and its line height.
#[derive(Clone, Copy)]
pub(super) struct Item {
    pub(super) bbox: [f32; 4],
    pub(super) h: f32,
    /// Blanks only: no ink, so it takes no room; read on the side of each cut its middle lies on.
    pub(super) blank: bool,
    /// The item this one is read with (a superscript after its line): it takes no part, and reads in its region.
    pub(super) host: Option<usize>,
    /// Its letters and its characters: running text is mostly letters, a table of figures is not, however full its rows.
    pub(super) letters: (u32, u32),
}

/// The narrowest gutter, in line heights: wider than the word gaps of loosely justified text. A line is parted into
/// items at gaps this wide.
pub(super) const GUTTER: f32 = 0.6;
/// How many of the rows of a column, as a fraction, may run on past the gutter beyond it (a caption or a heading across
/// that gutter): the column still ends there.
const CROSSING: usize = 10;
/// Eq. 1's `β`: how many times the median item length a cross-layout item is longer than.
const CROSS_LENGTH: f32 = 1.3;
/// The narrowest horizontal valley that parts a region into bands, in median line heights: wider than a paragraph gap.
pub(super) const BAND_GAP: f32 = 2.0;
/// The paragraph gap a column goes on past in `layout.rs` (#3658), in line heights: a band break narrower than this
/// parts a region only where the text below it spans as wide as the text above it ([`SPAN`]), another article, not
/// one column going on past a picture beside it.
const CONTINUED: f32 = 2.5;
/// Fraction of the region width a heading or a new section must cover to span it.
const SPAN: f32 = 0.8;
/// How far, as a fraction of a size, a line's height may stray and still be text of that size.
const BODY_SIZE: f32 = 0.1;
/// The narrowest horizontal valley that parts two column grids, in median line heights: wider than the leading
/// between two lines.
const GRID_GAP: f32 = 0.5;
/// How many of the widest valleys are tried as a gutter, a grid break or the columns under a cross-layout item, which
/// bounds the work on a page of many small columns.
const TRIES: usize = 8;
/// How many text sizes besides the body's are looked at for a gutter, most used first.
const SIZES: usize = 4;
/// Rows of running text on each side of a gutter ...
const PROSE_LINES: usize = 3;
/// ... each mostly letters and at least this many line heights long.
const PROSE_WIDTH: f32 = 8.0;
/// Columns alike: the narrower at least this fraction of the wider one's width ...
const ALIKE: f32 = 0.85;
/// ... with the median line of each filling at least this fraction of it: running text, ragged or justified. Labels
/// beside their values, or the fields of a report padded to their width, fill less on one side ...
const FILLED: f32 = 0.7;
/// ... or, beyond a gutter wider than [`WIDE`] heights, which no word gap is, this fraction: lists of short entries ...
const FILLED_WIDE: f32 = 0.55;
/// The gutter beyond which [`FILLED_WIDE`] applies, in line heights: the reach of the merges of same-baseline segments.
const WIDE: f32 = 1.2;
/// ... or columns unlike, the narrower at least this fraction of the wider one (a sidebar beside a main column of two
/// widths) ...
const UNEVEN: f32 = 0.45;
/// ... both full of running text, which a table's cells beside their descriptions rarely are.
const FULL: f32 = 0.85;
/// How many times farther from the text above it than from the text below it a heading is set at least.
pub(super) const HEADING_SPACE: f32 = 1.5;
/// How far from the text above it, in its line heights, a title with no column beside it is set at least: more than a
/// line's leading, which is all that parts a paragraph's last line set across the columns from the line above it.
const APART: f32 = 0.5;
/// The deepest recursion: every cut parts at least one item off, and a page needs a few levels.
const MAX_DEPTH: u32 = 48;
/// How far above or below a cross-layout item, in its line heights, the columns it spans stand at most.
const NEAR: f32 = 2.0;
/// Item pairs the pre-mask compares at most; a hostile page with more is ordered without a mask.
const MASK_BUDGET: usize = 20_000_000;
/// Pieces the gutter search looks at, over all the valleys it tries, at most; on a hostile page with more (thousands
/// of word columns stacked in dozens of bands), the rest of the page is cut at its band breaks only.
const GUTTER_BUDGET: usize = 4_000_000;

/// The region each of `items` is read in, numbered in reading order.
pub(super) fn regions(items: &[Item]) -> Vec<u32> {
    let masked = cross_layout(items);
    // Of the blocks of cross-layout items, a heading is deferred; any other (a pull quote, a note across the columns)
    // stays in the cut, takes no part in finding a gutter, and reads in the column on its left at its height.
    let (headings, quotes): (Vec<Vec<usize>>, Vec<Vec<usize>>) =
        blocks(items, (0..items.len()).filter(|&i| masked[i]).collect()).into_iter().partition(|block| parts(items, &masked, block));
    let mut quoted = vec![false; items.len()];
    quotes.iter().flatten().for_each(|&i| quoted[i] = true);
    let mut deferred = vec![false; items.len()];
    headings.iter().flatten().for_each(|&i| deferred[i] = true);
    let parting = headings.iter().filter_map(|block| bounds(items, block)).collect();
    let mut cx = Cutter { items, quoted: &quoted, parting, spent: Cell::new(0), region: vec![0; items.len()], next: 0 };
    cx.cut((0..items.len()).filter(|&i| items[i].host.is_none() && !deferred[i]).collect(), 0);
    let leaves = cx.next as usize;
    for block in &headings {
        cx.leaf(block);
    }
    let mut region = cx.region;
    let count = cx.next as usize;
    if count > leaves {
        // Step 3: the deferred blocks placed among the leaves, read in the order of the cut. A leaf's box is that of
        // its column text: a pull quote or a blank set across a gutter with the column on its left would stretch it
        // over the next column, under a heading placed there.
        let mut text: Vec<Option<[f32; 4]>> = vec![None; count];
        let mut loose = text.clone();
        for (i, it) in items.iter().enumerate().filter(|(_, it)| it.host.is_none()) {
            let boxes = if it.blank || quoted[i] { &mut loose } else { &mut text };
            if let Some(b) = boxes.get_mut(region[i] as usize) {
                *b = Some(grown(*b, &it.bbox));
            }
        }
        let boxes: Vec<Option<[f32; 4]>> = text.iter().zip(&loose).map(|(t, l)| t.or(*l)).collect();
        let places: Vec<taix::Region> = boxes.iter().map(|b| taix::Region::of(b.unwrap_or_default())).collect();
        let mut heights: Vec<f32> = items.iter().map(|it| it.h).collect();
        let mut order = taix::merge(&places, (0..leaves).collect(), (leaves..count).collect(), median(&mut heights).unwrap_or(1.0));
        // Taix-layout anchors a heading to the column it scores best against, which may be a later column that starts
        // higher: a heading goes before the first, in the order of the cut, of the columns it introduces (under it,
        // and along it).
        for d in leaves..count {
            let (Some(head), Some(at)) = (boxes[d], order.iter().position(|&r| r == d)) else { continue };
            let introduced = |r: usize| r < leaves && boxes[r].is_some_and(|b| b[1] >= head[1] && b[0] < head[2] && b[2] > head[0]);
            if let Some(first) = order.iter().position(|&r| introduced(r)) {
                order.remove(at);
                order.insert(first - usize::from(at < first), d);
            }
        }
        let mut rank = vec![0; count];
        for (k, &r) in order.iter().enumerate() {
            if let Some(slot) = rank.get_mut(r) {
                *slot = k as u32;
            }
        }
        for r in &mut region {
            *r = rank.get(*r as usize).copied().unwrap_or(*r);
        }
    }
    // A superscript can itself have a superscript. Resolve the chain independently
    // of draw order, bounding the walk even on malformed or cyclic input.
    for (i, it) in items.iter().enumerate() {
        let Some(mut host) = it.host else { continue };
        for _ in 0..32 {
            let Some(parent) = items.get(host) else { break };
            let Some(next) = parent.host else {
                region[i] = region[host];
                break;
            };
            host = next;
        }
    }
    region
}

/// Eqs. 1–2: which of `items` are cross-layout.
fn cross_layout(items: &[Item]) -> Vec<bool> {
    let mut masked = vec![false; items.len()];
    let width = |b: &[f32; 4]| b[2] - b[0];
    let ink = |it: &Item| !it.blank && it.host.is_none();
    let mut widths: Vec<f32> = items.iter().filter(|it| ink(it)).map(|it| width(&it.bbox)).collect();
    let Some(mid) = median(&mut widths) else { return masked };

    let is_long: Vec<bool> = items.iter().map(|it| ink(it) && width(&it.bbox) > CROSS_LENGTH * mid).collect();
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
                ink(o) && !l && near && o.bbox[0] < b[2] && o.bbox[2] > b[0] && width(&o.bbox) >= PROSE_WIDTH * o.h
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

/// Whether the cross-layout block `block` parts the text above it from the text below it, as a heading: set closer to
/// the text below it than to the text above it, as a heading is to the article it starts (a pull quote stands as far
/// from both), or with no text above it; or set apart from the text above it with no column running on beside it, as a
/// title across a whole page of columns. A pull quote has a column beside it that it leaves alone.
fn parts(items: &[Item], masked: &[bool], block: &[usize]) -> bool {
    let Some(b) = bounds(items, block) else { return false };
    let (mut above, mut below, mut beside) = (f32::INFINITY, f32::INFINITY, false);
    for (_, o) in items.iter().enumerate().filter(|&(i, o)| !masked[i] && !o.blank && o.host.is_none()) {
        let o = o.bbox;
        if o[0] >= b[2] || o[2] <= b[0] {
            beside |= o[1] < b[3] && o[3] > b[1];
        } else if o[3] <= b[1] {
            above = above.min(b[1] - o[3]);
        } else if o[1] >= b[3] {
            below = below.min(o[1] - b[3]);
        }
    }
    let h = block.iter().map(|&i| items[i].h).fold(0.0, f32::max);
    below.is_finite() && (above >= HEADING_SPACE * below || (!beside && above >= APART * h))
}

/// `ids` grouped into blocks: items that overlap along the line and stand less than a line height apart, and the
/// blocks a line joins (the lines of one heading, the first of them in two pieces).
fn blocks(items: &[Item], mut ids: Vec<usize>) -> Vec<Vec<usize>> {
    ids.sort_by(|&a, &b| items[a].bbox[1].total_cmp(&items[b].bbox[1]));
    let mut out: Vec<(Vec<usize>, [f32; 4])> = Vec::new();
    for i in ids {
        let b = items[i].bbox;
        let near = |o: &[f32; 4]| b[0] < o[2] && b[2] > o[0] && b[1] - o[3] < items[i].h;
        let joined: Vec<usize> = (0..out.len()).filter(|&k| near(&out[k].1)).collect();
        let Some((&first, rest)) = joined.split_first() else {
            out.push((vec![i], b));
            continue;
        };
        for &k in rest.iter().rev() {
            let (members, o) = out.remove(k);
            out[first].0.extend(members);
            super::layout::union(&mut out[first].1, &o);
        }
        out[first].0.push(i);
        super::layout::union(&mut out[first].1, &b);
    }
    out.into_iter().map(|(members, _)| members).collect()
}

/// The box of the items `ids`, if any.
fn bounds(items: &[Item], ids: &[usize]) -> Option<[f32; 4]> {
    ids.iter().map(|&i| items[i].bbox).reduce(|b, r| grown(Some(b), &r))
}

/// `b` grown to hold `r`.
fn grown(b: Option<[f32; 4]>, r: &[f32; 4]) -> [f32; 4] {
    b.map_or(*r, |mut b| {
        super::layout::union(&mut b, r);
        b
    })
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

/// The stretches of the line that at most `k` of intervals `spans` cover, as `(start, end)`, left to right, the margins
/// before the first and after the last unbounded: the valleys a few lines may run through.
fn thin(spans: impl Iterator<Item = (f32, f32)>, k: usize) -> Vec<(f32, f32)> {
    let mut events: Vec<(f32, i32)> = spans.filter(|(lo, hi)| lo < hi).flat_map(|(lo, hi)| [(lo, 1), (hi, -1)]).collect();
    // At one x, intervals end before others start: touching intervals leave no stretch between them.
    events.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (mut out, mut depth, mut open) = (Vec::new(), 0usize, Some(f32::NEG_INFINITY));
    for (x, step) in events {
        depth = depth.saturating_add_signed(step as isize);
        if depth > k {
            if let Some(s) = open.take()
                && x > s
            {
                out.push((s, x));
            }
        } else if open.is_none() {
            open = Some(x);
        }
    }
    out.extend(open.map(|s| (s, f32::INFINITY)));
    out
}

#[test]
fn a_zero_width_interval_does_not_cover_the_rest_of_the_page() {
    assert_eq!(thin([(0., 10.), (12., 12.), (20., 30.)].into_iter(), 0), thin([(0., 10.), (20., 30.)].into_iter(), 0));
}

/// How many rows the boxes `boxes`, top to bottom, of text `h` high make: a box whose middle is a line height or more
/// below the one before it starts a row.
fn row_count<'b>(boxes: impl Iterator<Item = &'b [f32; 4]>, h: f32) -> usize {
    let mut last = f32::NEG_INFINITY;
    boxes
        .filter(|r| {
            let starts = r[1] + r[3] - last >= h;
            last = r[1] + r[3];
            starts
        })
        .count()
}

/// The column on one side of a valley: of each row of text there, the line nearest the valley.
struct Column {
    /// The widest line.
    width: f32,
    /// The median line's share of `width`.
    fill: f32,
    /// Every running line reaches the gutter edge within a word space.
    flush: bool,
    /// The top and bottom of its rows of running text.
    span: (f32, f32),
    /// Vertical spans of its rows of running text, top to bottom.
    rows: Vec<(f32, f32)>,
}

struct Cutter<'a> {
    items: &'a [Item],
    /// Cross-layout items left in the cut: they take no part in finding a gutter.
    quoted: &'a [bool],
    /// The boxes of the deferred headings: each parts the articles above and below it.
    parting: Vec<[f32; 4]>,
    /// The pieces the gutter search has looked at so far ([`GUTTER_BUDGET`]).
    spent: Cell<usize>,
    region: Vec<u32>,
    /// The next region number.
    next: u32,
}

impl Cutter<'_> {
    /// The column of the items `rows` of size `h`, top to bottom ([`Cutter::by_row`]), beside the valley edge `at`, on
    /// its left with `left`, up to the next valley a gutter could fill; `None` without [`PROSE_LINES`] rows of running
    /// text.
    fn column(&self, rows: &[usize], at: f32, left: bool, h: f32) -> Option<Column> {
        let mut side: Vec<([f32; 4], (u32, u32))> =
            rows.iter().map(|&i| (self.items[i].bbox, self.items[i].letters)).filter(|(r, _)| if left { r[2] <= at } else { r[0] >= at }).collect();
        self.spent.set(self.spent.get().saturating_add(rows.len()));
        if side.len() < PROSE_LINES {
            return None;
        }
        let rows = row_count(side.iter().map(|(r, _)| r), h);
        // The column ends at the side's nearest valley, through which a [`CROSSING`]th of the rows at most run (a
        // caption or a heading across the next gutter): a word gap wide enough to part a line into pieces is no valley,
        // since the lines above and below fill it. A piece of the column starts before that valley (or, on the left,
        // ends after it) and does not run past it: one that does is the next column's.
        let mut edges = thin(side.iter().map(|(r, _)| (r[0], r[2])), rows / CROSSING).into_iter().filter(|v| v.1 - v.0 >= GUTTER * h);
        if left {
            let (s, e) = edges.rfind(|v| v.1.is_finite()).unwrap_or((f32::NEG_INFINITY, f32::NEG_INFINITY));
            side.retain(|(r, _)| r[2] > e - GUTTER * h && r[0] >= s);
        } else {
            let (s, e) = edges.find(|v| v.0.is_finite()).unwrap_or((f32::INFINITY, f32::INFINITY));
            side.retain(|(r, _)| r[0] < s + GUTTER * h && r[2] <= e);
        }
        // Rows: the pieces whose middles are less than half a line apart, joined, with their letters and characters
        // summed; one row counts once, and is running text if mostly letters all along.
        let mut rows: Vec<([f32; 4], (u32, u32))> = Vec::new();
        for (r, (letters, chars)) in side {
            match rows.last_mut() {
                Some((row, (l, c))) if (row[1] + row[3]) - (r[1] + r[3]) > -h => {
                    super::layout::union(row, &r);
                    (*l, *c) = (l.saturating_add(letters), c.saturating_add(chars));
                }
                _ => rows.push((r, (letters, chars))),
            }
        }
        let prose: Vec<&[f32; 4]> =
            rows.iter().filter(|(r, (l, c))| u64::from(*l) * 2 > u64::from(*c) && r[2] - r[0] >= PROSE_WIDTH * h).map(|(r, _)| r).collect();
        if prose.len() < PROSE_LINES {
            return None;
        }
        let span = prose.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), r| (lo.min(r[1]), hi.max(r[3])));
        let prose_rows = prose.iter().map(|r| (r[1], r[3])).collect();
        let mut widths: Vec<f32> = rows.iter().map(|(r, _)| r[2] - r[0]).collect();
        let width = widths.iter().copied().fold(0.0, f32::max);
        let fill = median(&mut widths).unwrap_or(0.0) / width.max(f32::MIN_POSITIVE);
        let flush = prose.iter().all(|r| (r[if left { 2 } else { 0 }] - at).abs() < GUTTER * h);
        Some(Column { width, fill, flush, span, rows: prose_rows })
    }

    /// Whether the vertical valley `(a, b)` among the items `ids` of size `h`, top to bottom, is a gutter: two columns of
    /// running text beside it, level, alike or both full.
    fn is_gutter(&self, ink: &[usize], ids: &[usize], (a, b): (f32, f32), h: f32, sidebar: bool) -> bool {
        let Some(l) = self.column(ids, a, true, h) else { return false };
        let Some(r) = self.column(ids, b, false, h) else { return false };
        // Level: running text on both sides along the same stretch, [`PROSE_LINES`] rows of each in it. A form's
        // labels joined into rows above a table touch the rows of its cells beside them, but do not run on with them.
        let (top, bottom) = (l.span.0.max(r.span.0), l.span.1.min(r.span.1));
        let beside =
            |c: &Column| c.rows.iter().filter(|&&(a, b)| b.min(bottom) - a.max(top) >= (b - a) * 0.25).take(PROSE_LINES).count() >= PROSE_LINES;
        let level = beside(&l) && beside(&r);
        let fill = l.fill.min(r.fill);
        let ratio = |a: f32, b: f32| a.min(b) / a.max(b).max(f32::MIN_POSITIVE);
        let columns = if sidebar {
            // Compare widths in ems only for full columns in clearly different type sizes.
            let height = |c: &Column| c.rows.iter().map(|(a, b)| b - a).sum::<f32>() / c.rows.len() as f32;
            let (lh, rh) = (height(&l), height(&r));
            fill >= FULL && ratio(lh, rh) < 1.0 - BODY_SIZE && ratio(l.width / lh, r.width / rh) >= UNEVEN
        } else {
            let width = ratio(l.width, r.width);
            // Right-aligned credits facing left-aligned ones can be ragged on
            // both outer edges. Require both inner edges to reach the gutter.
            let filled = if b - a < WIDE * h {
                FILLED
            } else if l.flush && r.flush {
                0.5
            } else {
                FILLED_WIDE
            };
            (width >= ALIKE && fill >= filled) || (width >= UNEVEN && fill >= FULL)
        };
        level && columns && !self.occupied(ink, (a, b), h, (top, bottom))
    }

    /// `ids` top to bottom, by the middle of their boxes.
    fn by_row(&self, ids: &[usize]) -> Vec<usize> {
        let mid = |i: usize| self.items[i].bbox[1] + self.items[i].bbox[3];
        let mut rows = ids.to_vec();
        rows.sort_by(|&a, &b| mid(a).total_cmp(&mid(b)));
        rows
    }

    /// The gutters in the text `sized` of size `h`, widest first: valleys no line runs through, at least [`GUTTER`]
    /// heights wide.
    fn gutters(&self, ink: &[usize], sized: &[usize], h: f32, sidebar: bool) -> Vec<(f32, f32)> {
        if self.spent.get() > GUTTER_BUDGET {
            return Vec::new();
        }
        let rows = self.by_row(sized);
        valleys(sized.iter().map(|&i| (self.items[i].bbox[0], self.items[i].bbox[2])).collect())
            .into_iter()
            .filter(|v| v.1 - v.0 >= GUTTER * h)
            .take(TRIES)
            .filter(|&v| self.is_gutter(ink, &rows, v, h, sidebar))
            .collect()
    }

    /// Of `gutters`, the widest one that neither an item of region `ink` nor a deferred heading spans, else the widest
    /// one: the columns beside a heading over some of them part first, so that the band break around it parts them.
    fn pick(&self, ink: &[usize], gutters: &[(f32, f32)]) -> Option<(f32, f32)> {
        let headed = |(a, b): (f32, f32)| self.parting.iter().any(|p| p[0] < a && p[2] > b);
        gutters.iter().copied().find(|&v| !self.straddled(ink, v) && !headed(v)).or(gutters.first().copied())
    }

    /// The widest gutter in the text `sized` of size `h` of region `ink` that no item of the region spans, else the
    /// widest one. A valley of the text of one size that text of another fills ([`Cutter::occupied`]) is no gutter.
    fn gutter(&self, ink: &[usize], sized: &[usize], h: f32) -> Option<(f32, f32)> {
        self.pick(ink, &self.gutters(ink, sized, h, false))
    }

    /// Whether [`PROSE_LINES`] rows or more of the items `ink` lie inside the valley `(a, b)`: a column of text of
    /// another size stands there (a contents list in smaller print between two columns of body text), and a cut there
    /// would part its lines by where their middles fall.
    fn occupied(&self, ink: &[usize], (a, b): (f32, f32), h: f32, (top, bottom): (f32, f32)) -> bool {
        let mut inside: Vec<[f32; 4]> = ink
            .iter()
            .map(|&i| self.items[i].bbox)
            .filter(|r| r[3] > top && r[1] < bottom && r[0] >= a - GUTTER * h && r[2] <= b + GUTTER * h && r[2].min(b) > r[0].max(a))
            .collect();
        if inside.len() < PROSE_LINES {
            return false;
        }
        inside.sort_by(|p, q| (p[1] + p[3]).total_cmp(&(q[1] + q[3])));
        let mut heights: Vec<_> = inside.iter().map(|r| (r[3] - r[1]).max(0.1)).collect();
        row_count(inside.iter(), median(&mut heights).unwrap_or(h)) >= PROSE_LINES
    }

    /// Short headings centred on a repeated gutter can share the body size.
    /// Require both columns to run flush along it. A single aligned word gap
    /// or a wider line crossing the gutter is not enough.
    fn headed_gutter(&self, ink: &[usize], sized: &[usize], h: f32) -> Option<(f32, f32)> {
        let wide = |&i: &usize| self.items[i].bbox[2] - self.items[i].bbox[0] >= PROSE_WIDTH * h;
        let lines: Vec<_> = sized.iter().copied().filter(wide).collect();
        if lines.len() == sized.len() || lines.len() < CROSSING {
            return None;
        }
        let rows = self.by_row(&lines);
        let gap = self.gutters(ink, &lines, h, false).into_iter().find(|&(a, b)| {
            let mut heads = 0;
            for r in sized.iter().map(|&i| self.items[i].bbox).filter(|r| r[0] < b && r[2] > a) {
                if r[0] >= a || r[2] <= b || !(a..=b).contains(&((r[0] + r[2]) * 0.5)) {
                    return false;
                }
                heads += 1;
            }
            heads > 0
                && heads <= rows.len() / CROSSING
                && self.column(&rows, a, true, h).is_some_and(|c| c.flush)
                && self.column(&rows, b, false, h).is_some_and(|c| c.flush)
        })?;
        // Separate a neighbouring article before cutting this block. It may
        // bridge the break between two different grids stacked beside it.
        let block = bounds(self.items, &lines)?;
        let all = self.by_row(ink);
        let outer = valleys(ink.iter().map(|&i| (self.items[i].bbox[0], self.items[i].bbox[2])).collect());
        Some(
            outer
                .into_iter()
                .take(TRIES)
                .find(|&(a, b)| {
                    b - a >= GUTTER * h
                        && (b <= block[0] || a >= block[2])
                        && self.column(&all, if b <= block[0] { a } else { b }, b <= block[0], h).is_some_and(|c| c.fill >= FULL)
                })
                .unwrap_or(gap),
        )
    }

    /// The widest gutter of region `ink`, whose body text `body` is of size `h`: in the body text, else in the text of
    /// the next most used size that no line of the body spans, so two columns of small print beside the body still
    /// part, and a table in small print under a paragraph does not part its lines.
    fn any_gutter(&self, ink: &[usize], body: &[usize], h: f32, width: f32) -> Option<(f32, f32)> {
        self.gutter(ink, body, h)
            .or_else(|| self.headed_gutter(ink, body, h))
            .or_else(|| {
                // A single short caption in the body face can cross an otherwise clear gutter.
                // Require full columns and only one crossing, leaving the caption on its left.
                if body.len() < 2 * PROSE_LINES + 1 {
                    return None;
                }
                let width = |i: usize| self.items[i].bbox[2] - self.items[i].bbox[0];
                let mut widths: Vec<_> = body.iter().map(|&i| width(i)).collect();
                let min = median(&mut widths)? * FILLED;
                let long: Vec<_> = body.iter().copied().filter(|&i| width(i) >= min).collect();
                if long.len() == body.len() {
                    return None;
                }
                self.gutters(ink, &long, h, false).into_iter().find(|&(a, b)| {
                    let mut crossing = body.iter().filter(|&&i| self.items[i].bbox[0] < a && self.items[i].bbox[2] > b);
                    let Some(&i) = crossing.next() else { return false };
                    let caption = self.items[i].bbox;
                    width(i) >= PROSE_WIDTH * h
                        && crossing.next().is_none()
                        && long.iter().any(|&j| self.items[j].bbox[3] <= caption[1])
                        && long.iter().any(|&j| self.items[j].bbox[1] >= caption[3])
                })
            })
            .or_else(|| {
                let mut heights: Vec<f32> =
                    ink.iter().filter(|&&i| !self.quoted[i]).map(|&i| self.items[i].h).filter(|&s| (s - h).abs() > BODY_SIZE * h).collect();
                heights.sort_by(f32::total_cmp);
                // Sizes: runs of heights within twice the tolerance of their smallest, most used first. Each is tried at
                // its median height, then at its smallest, whose text the median's tolerance may leave out.
                let mut sizes: Vec<(usize, f32, f32)> = Vec::new();
                let mut rest = heights.as_mut_slice();
                while let Some(&low) = rest.first() {
                    let end = rest.partition_point(|&s| s <= low * (1.0 + 2.0 * BODY_SIZE));
                    let (run, tail) = rest.split_at_mut(end);
                    sizes.push((run.len(), median(run).unwrap_or(low), low));
                    rest = tail;
                }
                sizes.sort_by_key(|&(n, ..)| std::cmp::Reverse(n));
                let tried = sizes.into_iter().filter(|&(n, ..)| n >= 2 * PROSE_LINES).take(SIZES);
                tried.flat_map(|(_, mid, low)| [Some(mid), ((mid - low).abs() > BODY_SIZE * mid).then_some(low)]).flatten().find_map(|s| {
                    let sized: Vec<usize> =
                        ink.iter().copied().filter(|&i| !self.quoted[i] && (self.items[i].h - s).abs() <= BODY_SIZE * s).collect();
                    let clear: Vec<(f32, f32)> = self.gutters(ink, &sized, s, false).into_iter().filter(|&v| !self.straddled(body, v)).collect();
                    self.pick(ink, &clear).or_else(|| self.headed_gutter(ink, &sized, s).filter(|&v| !self.straddled(body, v)))
                })
            })
            // A smaller sidebar may have no peer in its type size. Look between
            // full lines of prose, excluding page-wide headings and footers.
            .or_else(|| {
                if body.len() < PROSE_LINES || ink.len() < body.len() + PROSE_LINES {
                    return None;
                }
                let local = |&i: &usize| !self.quoted[i] && self.items[i].bbox[2] - self.items[i].bbox[0] < SPAN * width;
                let lines: Vec<_> = ink.iter().copied().filter(local).collect();
                self.pick(ink, &self.gutters(ink, &lines, h, true))
            })
    }

    /// Whether an item of `ids` spans the valley `(a, b)` of the body text.
    fn straddled(&self, ids: &[usize], (a, b): (f32, f32)) -> bool {
        ids.iter().any(|&i| self.items[i].bbox[0] < a && self.items[i].bbox[2] > b)
    }

    /// Eqs. 4–5: cuts the region `ids` at its widest valley, recursively, and numbers the leaves in reading order.
    fn cut(&mut self, ids: Vec<usize>, depth: u32) {
        // Blanks take no room: they follow the cuts the ink makes.
        let ink: Vec<usize> = ids.iter().copied().filter(|&i| !self.items[i].blank).collect();
        let mut heights: Vec<f32> = ink.iter().map(|&i| self.items[i].h.max(0.1)).collect();
        let (Some(h), true) = (median(&mut heights), ink.len() >= 2 && depth < MAX_DEPTH) else { return self.leaf(&ids) };
        let bands = valleys(ink.iter().map(|&i| (self.items[i].bbox[1], self.items[i].bbox[3])).collect());
        // A deferred heading parts the articles above and below it, however narrow the break.
        let (x0, x1) =
            ink.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &i| (lo.min(self.items[i].bbox[0]), hi.max(self.items[i].bbox[2])));
        let parted = bands.iter().copied().find(|v| self.parting.iter().any(|p| p[1] >= v.0 && p[3] <= v.1 && p[0] < x1 && p[2] > x0));
        // Gutters are found in text of one size: captions, notes or headings set in another may be set across one.
        let body: Vec<usize> = ink.iter().copied().filter(|&i| !self.quoted[i] && (self.items[i].h - h).abs() <= BODY_SIZE * h).collect();
        // A shared band of whitespace can also run through an unrelated
        // column. Separate it first if the heading does not cross its gutter.
        let gutter = self
            .any_gutter(&ink, &body, h, x1 - x0)
            .filter(|&(a, b)| parted.is_none_or(|(top, bottom)| !self.parting.iter().any(|p| p[1] >= top && p[3] <= bottom && p[0] < a && p[2] > b)));
        // A band break; else, where the region has no gutter, a narrower horizontal valley that parts two column
        // grids, one at least of which shows a gutter of its own (a box of three columns under a page of two).
        let band = parted
            .or_else(|| bands.first().copied().filter(|&v| v.1 - v.0 >= CONTINUED * h || (v.1 - v.0 >= BAND_GAP * h && self.spans(&ink, v))))
            .or_else(|| {
                gutter.is_none().then(|| {
                    bands.iter().take(TRIES).copied().filter(|v| v.1 - v.0 >= GRID_GAP * h).find(|&(_, at)| {
                        let (above, below): (Vec<usize>, Vec<usize>) = body.iter().partition(|&&i| self.items[i].bbox[3] <= at);
                        self.gutter(&above, &above, h).is_some() || self.gutter(&below, &below, h).is_some()
                    })
                })?
            });
        // A heading spanning the columns on one side of a gutter parts just
        // those columns. A short title in a page-wide break can introduce
        // the whole next article, so keep the usual width comparison there.
        let beside_heading = |(a, b): (f32, f32)| {
            parted.is_some_and(|(top, bottom)| {
                self.parting.iter().any(|p| {
                    let spans = |lo: f32, hi: f32| p[2].min(hi) - p[0].max(lo) >= SPAN * (hi - lo);
                    p[1] >= top && p[3] <= bottom && (spans(x0, a) || spans(b, x1))
                })
            })
        };
        let split = match (gutter, band) {
            (Some(g), Some(b)) if b.1 - b.0 > g.1 - g.0 && !beside_heading(g) => Some((1, b)),
            (Some(g), _) => Some(self.beyond(&ink, g, &bands).map_or((0, g), |b| (1, b))),
            (None, Some(b)) => Some((1, b)),
            (None, None) => self.section_break(&ink, &body, &bands, h),
        };
        let Some((axis, (lo, hi))) = split else { return self.leaf(&ids) };
        // A box set across the gutter, starting in the left column, goes with it.
        let first_side = |i: usize| {
            let b = self.items[i].bbox;
            (b[axis] + b[axis + 2]) / 2.0 <= (lo + hi) / 2.0 || (axis == 0 && b[0] < lo)
        };
        let (first, second): (Vec<usize>, Vec<usize>) = ids.into_iter().partition(|&i| first_side(i));
        self.cut(first, depth + 1);
        self.cut(second, depth + 1);
    }

    /// A headed gutter can end at another section in the same type size.
    /// Use its evidence only to isolate the section along actual whitespace.
    /// The recursive cut still has to establish the gutter in the whole child.
    fn section_break(&self, ink: &[usize], body: &[usize], bands: &[(f32, f32)], h: f32) -> Option<(usize, (f32, f32))> {
        if body.len() <= CROSSING || self.spent.get() > GUTTER_BUDGET {
            return None;
        }
        let rows = self.by_row(body);
        let sections = rows.chunk_by(|&a, &b| self.items[b].bbox[1] - self.items[a].bbox[3] < GRID_GAP * h);
        for section in sections.filter(|s| s.len() > CROSSING && s.len() < rows.len()).take(TRIES) {
            let Some(gap) = self.headed_gutter(ink, section, h) else { continue };
            if !self.straddled(ink, gap) {
                return Some((0, gap));
            }
            let [_, top, _, bottom] = bounds(self.items, section)?;
            // Smaller labels can border both sides of the clear band.
            // Stay between this section and the next body text on either side.
            let above = body.iter().map(|&i| self.items[i].bbox[3]).filter(|&y| y <= top).max_by(f32::total_cmp);
            let below = body.iter().map(|&i| self.items[i].bbox[1]).filter(|&y| y >= bottom).min_by(f32::total_cmp);
            if let Some(&band) = bands.iter().find(|&&(a, b)| {
                b - a >= GRID_GAP * h
                    && (b == top || a == bottom || (b < top && above.is_some_and(|y| y <= a)) || (a > bottom && below.is_some_and(|y| y >= b)))
            }) {
                return Some((1, band));
            }
        }
        None
    }

    /// The band break of `bands` that parts the boxes of `ink` set across the gutter `(a, b)` below all the text beside
    /// it from that text, or those above all of it: a note or a table under the columns, a deck over them, belongs to
    /// neither and reads after them both, or before.
    fn beyond(&self, ink: &[usize], (a, b): (f32, f32), bands: &[(f32, f32)]) -> Option<(f32, f32)> {
        let (mut top, mut bottom) = (f32::INFINITY, f32::NEG_INFINITY);
        // The lowest top and the highest bottom of the boxes across the gutter.
        let (mut low, mut high) = (f32::NEG_INFINITY, f32::INFINITY);
        for r in ink.iter().map(|&i| self.items[i].bbox) {
            if r[0] < a && r[2] > b {
                (low, high) = (low.max(r[1]), high.min(r[3]));
            } else {
                (top, bottom) = (top.min(r[1]), bottom.max(r[3]));
            }
        }
        bands.iter().copied().find(|v| (v.0 >= bottom && v.1 <= low) || (v.1 <= top && v.0 >= high))
    }

    /// Whether the text of `ink` below the band break `(top, bottom)` spans as wide as the text above it.
    fn spans(&self, ink: &[usize], (top, bottom): (f32, f32)) -> bool {
        let extent = |above: bool| {
            let (lo, hi) = ink
                .iter()
                .map(|&i| self.items[i].bbox)
                .filter(|r| if above { r[3] <= top } else { r[1] >= bottom })
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), r| (lo.min(r[0]), hi.max(r[2])));
            (hi - lo).max(0.0)
        };
        extent(false) >= SPAN * extent(true)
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
