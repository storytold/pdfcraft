use super::device::{DIRECTION_TOLERANCE, Drawn, WORD_GAP};
use super::fragments::{group_blocks, join_fragments, join_grid_rows, order_blocks};
use super::order::{
    NONE, REDRAW_CANDIDATES, Run, SAME_LINE_GAP, Scratch, Seg, fingerprint, ink_of, is_script_on, mark_barcode_rows, measure_cluster_gaps,
    place_glyphs, redraws, restarts_run, reverse_rtl, same_line,
};
use super::{HashMap, PageText, TextGlyph};

/// Glyphs in reading order, as indices into the page's glyphs, with their lines and word gaps.
pub(super) struct Flow {
    /// The top of the flow's topmost glyph in view space.
    pub(super) top: f32,
    /// The quarter turn whose frame the flow was laid out in.
    pub(super) quarter: Option<u8>,
    pub(super) ids: Vec<usize>,
    pub(super) line_of: Vec<u32>,
    pub(super) space_before: Vec<bool>,
}

/// Lay out the page's glyphs `ids`, giving each the box at the same position in `rects`.
pub(super) fn arrange_flow(glyphs: &[Drawn], ids: Vec<usize>, rects: Vec<[f32; 4]>, quarter: Option<u8>, draw_zones: &[Option<usize>]) -> Flow {
    let top = ids.iter().filter_map(|&i| glyphs.get(i)).map(|g| g.2.rect[1]).fold(f32::INFINITY, f32::min);
    let framed: Vec<TextGlyph> = ids.iter().zip(rects).filter_map(|(&i, rect)| glyphs.get(i).map(|g| TextGlyph { rect, ..g.2.clone() })).collect();
    let zones: Vec<_> = if draw_zones.is_empty() { Vec::new() } else { ids.iter().map(|&i| draw_zones[i]).collect() };
    let (order, line_of, space_before) = arrange(&framed, &zones);
    let ids = order.into_iter().filter_map(|k| ids.get(k).copied()).collect();
    Flow { top, quarter, ids, line_of, space_before }
}

/// Boxes for a run of glyphs set along a curve: each glyph's box along its own direction, placed
/// where the pen moved in the previous glyph's direction. The path straightened out.
pub(super) fn unrolled<'g>(run: impl Iterator<Item = &'g Drawn>) -> Vec<[f32; 4]> {
    let mut pen = [0.0, 0.0];
    let mut previous: Option<([f64; 2], [f64; 4])> = None;
    run.map(|(_, u, g, _)| {
        let b = along_baseline(&g.quad, *u);
        if let Some((pu, pb)) = previous {
            let at = along_baseline(&g.quad, pu);
            pen = [pen[0] + at[0] - pb[0], pen[1] + (at[1] + at[3] - pb[1] - pb[3]) / 2.0];
        }
        previous = Some((*u, b));
        let half = (b[3] - b[1]) / 2.0;
        [pen[0], pen[1] - half, pen[0] + b[2] - b[0], pen[1] + half].map(|c| c as f32)
    })
    .collect()
}

/// View-space box → the frame where text runs left to right, for text running `quarter` × 90°
/// clockwise from that in a `w` × `h` view (1: text runs downwards).
pub(super) fn to_upright(r: [f32; 4], quarter: u8, w: f32, h: f32) -> [f32; 4] {
    let [x0, y0, x1, y1] = r;
    match quarter {
        1 => [y0, w - x1, y1, w - x0],
        2 => [w - x1, h - y1, w - x0, h - y0],
        3 => [h - y1, x0, h - y0, x1],
        _ => r,
    }
}

/// Whether two writing directions are close enough to share a frame ([`DIRECTION_TOLERANCE`]).
pub(super) fn compatible(a: [f64; 2], b: [f64; 2]) -> bool {
    a[0] * b[0] + a[1] * b[1] > 0.0 && (a[0] * b[1] - a[1] * b[0]).abs() <= DIRECTION_TOLERANCE
}

/// Whether glyph `g` continues the line of glyph `p` (content order), by the test `layout` uses
/// for consecutive glyphs, taken in `p`'s own frame. The direction may turn by less than half a
/// quarter turn, as text set along a curve does.
pub(super) fn continues(p: &Drawn, g: &Drawn) -> bool {
    let (pu, gu) = (p.1, g.1);
    if (pu[0] * gu[1] - pu[1] * gu[0]).abs() >= pu[0] * gu[0] + pu[1] * gu[1] {
        return false;
    }
    let (pb, gb, own) = (along_baseline(&p.2.quad, pu), along_baseline(&g.2.quad, pu), along_baseline(&g.2.quad, gu));
    let h = (pb[3] - pb[1]).min(own[3] - own[1]).max(0.1);
    let cy = |b: [f64; 4]| (b[1] + b[3]) / 2.0;
    (cy(gb) - cy(pb)).abs() < h * 0.5 && gb[0] - pb[2] < h * 3.0 && gb[0] > pb[0] - h * 2.0
}

/// A view-space quad → its box in the frame where `u` runs left to right and `u` turned a
/// quarter clockwise runs downwards. Along `u` it spans the middles of the quad's start and end
/// sides, so a skewed glyph is no wider than its advance; across, it spans every corner.
pub(super) fn along_baseline(quad: &[[f32; 2]; 4], u: [f64; 2]) -> [f64; 4] {
    let p = quad.map(|[x, y]| [f64::from(x) * u[0] + f64::from(y) * u[1], f64::from(y) * u[0] - f64::from(x) * u[1]]);
    let (a0, a1) = ((p[0][0] + p[3][0]) / 2.0, (p[1][0] + p[2][0]) / 2.0);
    let (c0, c1) = p.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), q| (lo.min(q[1]), hi.max(q[1])));
    [a0.min(a1), c0, a0.max(a1), c1]
}

/// The inverse of [`to_upright`].
pub(super) fn from_upright(r: [f32; 4], quarter: u8, w: f32, h: f32) -> [f32; 4] {
    let [u0, v0, u1, v1] = r;
    match quarter {
        1 => [w - v1, u0, w - v0, u1],
        2 => [w - u1, h - v1, w - u0, h - v0],
        3 => [v0, h - u1, v1, h - u0],
        _ => r,
    }
}

pub(super) fn is_rtl(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

/// Scripts written with explicit spaces whose combining signs can sit apart from their base
/// (Indic, Thai, Lao, Myanmar, Khmer): never infer a space next to such a sign in a tight cluster.
fn is_complex(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x0900..=0x0DFF | 0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF)
}

/// Hangul, which [`is_cjk`] counts as CJK: syllables, the two jamo blocks, the compatibility
/// jamo and the halfwidth jamo. Korean is written with spaces between its words (띄어쓰기), unlike Chinese and Japanese,
/// so a gap between two Korean syllables may be a word gap and is read as one from half a line
/// height upwards -- a document that writes its spaces as position rather than as space
/// characters would otherwise lose them (#3722 review).
fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7AF | 0xFFA0..=0xFFDC)
}

/// Whether `text` is only combining marks (Unicode Mn and Me, which take bidi class NSM) of a
/// left-to-right script: Thai tone marks and above or below vowels, Indic signs such as virama,
/// Latin combining accents. Right-to-left marks are ordered with their script by [`reverse_rtl`].
fn is_mark(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::NSM && !is_rtl(c))
}

/// How far from the glyph before it, as a fraction of its height, a combining mark may start and
/// still ride on it. A zero-advance mark starts at the pen after its base, give or take a small
/// mark-positioning offset, and its ink is drawn back over the base.
const MARK_REACH: f32 = 0.3;

/// Whether glyph `m`, drawn right after `p` in one run, is a combining mark on `p`: ISO 32000-2
/// §9.10 leaves extraction to the processor, and Unicode stores a mark after its base, as the
/// content stream draws it here. The mark then stays after `p` in reading order however far its
/// own box sits along the line; sorting by x alone moved a Thai tone mark that starts a hair past
/// its base's advance after the next letter (#6517).
fn rides_on(p: &TextGlyph, m: &TextGlyph) -> bool {
    let reach = MARK_REACH * (m.rect[3] - m.rect[1]).max(0.1);
    is_mark(&m.text)
        && p.text.chars().any(|c| !c.is_whitespace())
        && !p.text.chars().any(is_rtl)
        && m.rect[0] >= p.rect[0] - reach
        && m.rect[0] <= p.rect[2] + reach
}

/// How far, as a fraction of its letter's height, a combining mark's em box may sit above or below the letter's and
/// still ride on it. A tone mark lifted over an upper vowel can be drawn more than half an em higher, past where a
/// glyph of its own would start a new line.
const MARK_RISE: f32 = 1.0;

/// Whether glyph `m`, drawn right after glyph `p` (a letter, or a mark riding on letter `a`), rides on that cluster:
/// on `p` itself, or, for a mark stacked on another one, on its letter `a`.
fn rides_on_cluster(glyphs: &[&TextGlyph], p: usize, a: usize, m: &TextGlyph) -> bool {
    glyphs.get(p).is_some_and(|pg| rides_on(pg, m)) || (a != p && glyphs.get(a).is_some_and(|ag| rides_on(ag, m)))
}

/// Glyph `i` continues the run of glyph `i - 1`: when it is a combining mark on that glyph's cluster, it joins it.
fn attach_mark(glyphs: &[&TextGlyph], anchor: &mut [usize], i: usize) {
    let Some(p) = i.checked_sub(1) else { return };
    let Some(&a) = anchor.get(p) else { return };
    if let Some(mg) = glyphs.get(i)
        && rides_on_cluster(glyphs, p, a, mg)
        && let Some(slot) = anchor.get_mut(i)
    {
        *slot = a;
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF | 0x20000..=0x3134F | 0x1100..=0x11FF)
}

pub(super) fn union(a: &mut [f32; 4], b: &[f32; 4]) {
    a[0] = a[0].min(b[0]);
    a[1] = a[1].min(b[1]);
    a[2] = a[2].max(b[2]);
    a[3] = a[3].max(b[3]);
}

/// Reading-order layout. Glyphs are reordered so that `glyphs` is in reading order, lines are
/// numbered in that order, and word gaps are inferred per line.
///
/// Heuristics (documented so they can be tuned and tested; plan/architecture.md §8):
/// 0. *Regions:* the page is cut into regions read one after another, columns apart at their gutters, by XY-Cut++
///    (`xycut.rs`). No segment, block or line joins one of another region, so a gutter narrower than the reach of
///    the merges below still parts its columns (#2387).
/// 1. *Segments:* consecutive glyphs (content order) on one baseline with no column-sized gap.
///    A smaller glyph right next to the previous one (a sub- or superscript) stays in the segment.
///    Segments on the same baseline that nearly touch are merged (text drawn out of order), and so
///    is a table cell padded with spaces with the next cell of its row (`PADDED_FIELD`).
/// 2. *Blocks:* segments stacked with line-sized gaps and overlapping horizontally.
/// 3. *Block order:* repeatedly take the top-most remaining block, preferring a block to its left
///    that overlaps it vertically (so columns read left, then right). A column goes on first (#3658):
///    the nearest block below the last one, overlapping it horizontally and at most 2.5 heights of
///    its last line below it, comes next, unless an unread block sits above it in its own span, sits
///    beside it on its left, or shares its first line (the first lines overlap by at least 30% of the
///    taller one: a table or form row, which reads across, even with labels and values in different
///    sizes or on shifted baselines).
///    Known limit: when a paragraph in the next column starts on the same line as the continuation
///    (text on a baseline grid), it counts as a row and the top-most rule applies, so the column
///    order of #3658 is lost there. Telling prose from a row in that case needs more evidence.
///    The rows of a barcode drawn with a font (a QR or Aztec code) join no other text and are read
///    after everything else, top to bottom.
/// 4. Within a segment glyphs run left to right; runs of right-to-left script are reversed so the
///    text comes out in logical order. A block whose first line sits on the baseline of the line read
///    just before it, to its right and less than [`SAME_LINE_GAP`] heights away, continues that line
///    after a space (a label and its value, words drawn out of order or in another size). A block of
///    several lines does so only after a one-line block narrower than [`SAME_LINE_GAP`] heights (a
///    label): beside a wider one, or the last line of a column, it is the next column.
pub fn layout(glyphs: Vec<TextGlyph>) -> PageText {
    let (order, line_of, space_before) = arrange(&glyphs, &[]);
    let mut slots: Vec<Option<TextGlyph>> = glyphs.into_iter().map(Some).collect();
    // Each glyph is emitted exactly once.
    let glyphs = order.iter().filter_map(|i| slots.get_mut(*i).and_then(Option::take)).collect();
    PageText { glyphs, line_of, space_before, truncated: false }
}

/// The word-gap threshold between neighbouring glyphs `p` and `c` on a line whose threshold is `threshold`: it follows
/// the smaller of the two, not the tallest glyph of the line (#3172). A sub- or superscript keeps the line's threshold,
/// since its smaller height says nothing about the gap next to its host.
fn pair_threshold(p: &TextGlyph, c: &TextGlyph, typical: f32, threshold: f32) -> f32 {
    let height = |g: &TextGlyph| (g.rect[3] - g.rect[1]).max(0.1);
    let (hp, hc) = (height(p), height(c));
    // A glyph under the script test's size floor (a small `²`) is still a script when it sits off its neighbour's
    // baseline inside its line, unlike body text beside a big digit, which shares the digit's baseline.
    let off_baseline = |host: &[f32; 4], host_h: f32, s: &[f32; 4], s_h: f32| {
        s_h < host_h * 0.45 && (host[3] - s[3]).abs() >= host_h * 0.15 && s[3] > host[1] && s[1] < host[3]
    };
    if is_script_on(&p.rect, hp, &c.rect, hc)
        || is_script_on(&c.rect, hc, &p.rect, hp)
        || off_baseline(&p.rect, hp, &c.rect, hc)
        || off_baseline(&c.rect, hc, &p.rect, hp)
    {
        return threshold;
    }
    let h = hp.min(hc);
    (typical + h * WORD_GAP).max(h * WORD_GAP).min(threshold)
}

/// How many grid cells around a glyph the far redraw check looks at in each direction, however large the glyph is next to
/// the page's median glyph.
const MAX_REDRAW_REACH: i32 = 8;

/// A 64-bit FNV-1a hash of one glyph text.
fn text_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Marks glyphs retained after the bounded near and far redraw checks.
fn glyphs_without_redraws(glyphs: &[TextGlyph]) -> Vec<bool> {
    // Drop "fake bold" duplicates: the same character redrawn at (almost) the same place. A redraw
    // also overlaps most of its own width: a narrow letter in condensed text (80 Tz and below) sits
    // closer than a fifth of its height to its double, as the second "l" of "Alle" (#1467), and
    // OCR layers squeeze words to 20 Tz and below (#2457). Only a zero-width mark, which has no
    // width to overlap, is matched by its height alone.
    //
    // The twin is usually among the last few glyphs. A page drawn once per column clip also redraws the glyph on the clip
    // edge thousands of glyphs later: the last glyph of one run is the first of another (#3173). So a glyph that starts a
    // run is also checked against the kept glyphs of its text in the grid cells around it, if one of them ends a run. A
    // glyph inside a run stays for the redraw check on whole runs below, which keeps a run that only starts like an
    // earlier one. The grid has one cell size for the whole page (a fifth of the median glyph height), so equal places
    // land in equal cells whatever the glyph sizes. `older[k]` links each kept glyph to the previous one with the same
    // key, so the earlier candidates are checked newest first, up to `REDRAW_CANDIDATES`, as the runs are below.
    let mut keep = vec![true; glyphs.len()];
    // `q` continues the run of `p` as `arrange` joins glyphs into a segment: a sub- or superscript right next to
    // its glyph may sit off the line by up to half the taller one's height.
    let follows = |p: usize, q: usize| {
        let (a, b) = (&glyphs[p].rect, &glyphs[q].rect);
        let (ha, hb) = ((a[3] - a[1]).max(0.1), (b[3] - b[1]).max(0.1));
        let ph = ha.min(hb);
        let gap = b[0] - a[2];
        let centre_limit = if gap.abs() < ph { ha.max(hb) * 0.5 } else { ph * 0.5 };
        ((a[1] + a[3]) / 2.0 - (b[1] + b[3]) / 2.0).abs() < centre_limit && gap < ph * 3.0 && b[0] > a[0] - ph * 2.0
    };
    let mut heights: Vec<f32> = glyphs.iter().map(|g| (g.rect[3] - g.rect[1]).max(0.1)).collect();
    let cell = match heights.len() {
        0 => 0.02,
        n => 0.2 * *heights.select_nth_unstable_by(n / 2, f32::total_cmp).1,
    };
    let mut latest: HashMap<(u64, i32, i32), usize> = HashMap::new();
    let mut older = vec![NONE; glyphs.len()];
    // `next_kept[j]`: the kept glyph after kept glyph `j`, recorded when it is kept, so a dropped
    // fake-bold copy does not count and no lookup rescans the dropped glyphs in between.
    let mut next_kept = vec![NONE; glyphs.len()];
    let mut prev_kept: Option<usize> = None;
    for i in 0..glyphs.len() {
        let g = &glyphs[i];
        let h = (g.rect[3] - g.rect[1]).max(0.1);
        let w = g.rect[2] - g.rect[0];
        let dx = if w > 0.0 { (h * 0.2).min(w * 0.5) } else { h * 0.2 };
        let same = |j: usize| {
            let p = &glyphs[j];
            keep[j] && p.text == g.text && (p.rect[0] - g.rect[0]).abs() < dx && (p.rect[1] - g.rect[1]).abs() < h * 0.2
        };
        // The last kept glyph is checked too: copies of it drawn more than four times in a row
        // are all past the window, and the far check is skipped for a glyph that follows it.
        let near = (i.saturating_sub(4)..i).rev().any(&same) || prev_kept.is_some_and(&same);
        let (fp, cx, cy_) = (text_hash(&g.text), (g.rect[0] / cell).floor() as i32, (g.rect[1] / cell).floor() as i32);
        // The glyph after a kept one is the next kept glyph (or this one, while it has none).
        let next_of = |j: usize| next_kept.get(j).copied().filter(|&k| k != NONE).unwrap_or(i);
        let mut far = false;
        if prev_kept.is_none_or(|p| !follows(p, i)) {
            // `same` takes a horizontal offset below `dx` and a vertical one below a fifth of the height.
            let reach = ((dx.max(h * 0.2) / cell).ceil() as i32).clamp(1, MAX_REDRAW_REACH);
            let mut checks = REDRAW_CANDIDATES;
            'cells: for ox in -reach..=reach {
                for oy in -reach..=reach {
                    let mut link = latest.get(&(fp, cx.saturating_add(ox), cy_.saturating_add(oy))).copied();
                    while let Some(j) = link {
                        if checks == 0 {
                            break 'cells;
                        }
                        checks -= 1;
                        if same(j) && !follows(j, next_of(j)) {
                            far = true;
                            break 'cells;
                        }
                        link = older.get(j).copied().filter(|&o| o != NONE);
                    }
                }
            }
        }
        if near || far {
            keep[i] = false;
        } else {
            older[i] = latest.insert((fp, cx, cy_), i).unwrap_or(NONE);
            if let Some(slot) = prev_kept.and_then(|p| next_kept.get_mut(p)) {
                *slot = i;
            }
            prev_kept = Some(i);
        }
    }
    keep
}

/// [`layout`] as the reading order of indices into `glyphs`, with each one's line and word gap.
fn arrange(glyphs: &[TextGlyph], zones: &[Option<usize>]) -> (Vec<usize>, Vec<u32>, Vec<bool>) {
    let keep = glyphs_without_redraws(glyphs);
    let kept: Vec<usize> = (0..glyphs.len()).filter(|i| keep[*i]).collect();
    let zones: Vec<_> = if zones.is_empty() { Vec::new() } else { kept.iter().map(|&i| zones[i]).collect() };
    let glyphs: Vec<&TextGlyph> = kept.iter().map(|i| &glyphs[*i]).collect();
    let n = glyphs.len();
    if n == 0 {
        return Default::default();
    }
    let height = |i: usize| (glyphs[i].rect[3] - glyphs[i].rect[1]).max(0.1);
    let cy = |i: usize| (glyphs[i].rect[1] + glyphs[i].rect[3]) / 2.0;

    // 1. Segments in content order. Every run is a range of consecutive glyphs.
    let mut segs: Vec<Seg> = Vec::new();
    // `anchor[i]`: the glyph a combining mark rides on (the first glyph of its cluster), or `i`.
    let mut anchor: Vec<usize> = (0..n).collect();
    let mut run_start_x = 0.0;
    let mut furthest_progress = 0.0;
    for i in 0..n {
        let g = glyphs[i].rect;
        let hi = height(i);
        let cont = segs.last().is_some_and(|s| {
            let Some(last) = s.first.end.checked_sub(1) else { return false };
            // A glyph after a combining mark continues from the mark's letter, and a mark on that letter's cluster
            // stays on its line even when drawn raised or lowered by up to an em (`MARK_RISE`).
            let p = anchor.get(last).copied().unwrap_or(last);
            if rides_on_cluster(&glyphs, last, p, glyphs[i]) && (cy(i) - cy(p)).abs() < height(p) * MARK_RISE {
                return true;
            }
            let ph = height(p).min(hi);
            let sh = s.h.min(hi);
            let gap = g[0] - glyphs[p].rect[2];
            // A sub- or superscript is a smaller glyph on a shifted baseline: its em box centre sits off the line by
            // more than half its own height, but by less than half the height of the full-size glyph beside it.
            let centre_limit = if gap.abs() < ph { height(p).max(hi) * 0.5 } else { ph * 0.5 };
            let same_line = ((cy(i) - cy(p)).abs() < centre_limit && gap < ph * 3.0)
                || ((cy(i) - s.cy()).abs() < sh * 0.3 && (s.h / hi - 1.0).abs() < 0.35 && gap < sh * 3.0);
            let on_seg = gap < s.h * 1.2 && (is_script_on(&s.bbox, s.h, &g, hi) || is_script_on(&g, hi, &s.bbox, s.h));
            (same_line || on_seg) && g[0] > glyphs[p].rect[0] - sh * 2.0
        });
        let reset = cont && segs.last().is_some_and(|s| restarts_run(&glyphs, s.first.start, i, furthest_progress));
        if cont
            && !reset
            && let Some(s) = segs.last_mut()
        {
            attach_mark(&glyphs, &mut anchor, i);
            s.first.end = i + 1;
            s.extend_box(&g, hi);
            s.ink = s.ink.max(ink_of(glyphs[i]));
            furthest_progress = furthest_progress.max((g[0] - run_start_x).abs()).max((g[2] - run_start_x).abs());
        } else {
            segs.push(Seg::new(Run { start: i, end: i + 1 }, g, hi, ink_of(glyphs[i])));
            run_start_x = g[0];
            furthest_progress = 0.0;
        }
    }
    // A run that redraws an earlier run at the same place (doubled or shadowed text) is dropped, as a doubled glyph is
    // above. Runs are keyed by a fingerprint of their glyph texts and a grid cell a fifth of a line high. A key leads to
    // the latest retained run with it, and `older[k]` links each retained run to the previous one with the same key, so
    // the earlier candidates are checked newest first, up to `REDRAW_CANDIDATES`. Both exist only for this pass.
    let retained = {
        let candidates = segs.iter().filter(|s| s.first.len() >= 2).count();
        let mut latest: HashMap<(u64, i32, i32), usize> = HashMap::with_capacity(candidates);
        let mut older = vec![NONE; segs.len()];
        let mut kept_runs = 0;
        for i in 0..segs.len() {
            let run = segs[i].first;
            if run.len() >= 2 {
                let tol = 0.2 * segs[i].h;
                let (cx, cy_) = ((glyphs[run.start].rect[0] / tol).floor() as i32, (glyphs[run.start].rect[1] / tol).floor() as i32);
                let fp = fingerprint(&glyphs, run);
                let mut checks = REDRAW_CANDIDATES;
                let twin = (-1..=1i32).any(|dx| {
                    (-1..=1i32).any(|dy| {
                        let mut link = latest.get(&(fp, cx.saturating_add(dx), cy_.saturating_add(dy))).copied();
                        while let Some(k) = link {
                            let Some(prev) = segs.get(k) else { break };
                            if checks == 0 {
                                return false;
                            }
                            checks -= 1;
                            if redraws(&glyphs, prev.first, run) {
                                return true;
                            }
                            link = older.get(k).copied().filter(|&o| o != NONE);
                        }
                        false
                    })
                });
                if twin {
                    continue;
                }
                older[kept_runs] = latest.insert((fp, cx, cy_), kept_runs).unwrap_or(NONE);
            }
            segs.swap(kept_runs, i);
            kept_runs += 1;
        }
        kept_runs
    };
    segs.truncate(retained);
    mark_barcode_rows(&mut segs);
    let segs = join_grid_rows(&glyphs, join_fragments(&glyphs, placed_segments(&glyphs, &height, segs, &zones)));
    let blocks = group_blocks(&segs);
    let block_order = order_blocks(&segs, &blocks);

    // 4. Emit each segment in block order. Its glyphs are placed here, into scratch that every segment reuses, and
    // appended straight to the output. Blocks and their order use only segment boxes, so placement can wait until now.
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut line_of: Vec<u32> = Vec::with_capacity(n);
    let mut space_before: Vec<bool> = Vec::with_capacity(n);
    let mut line = 0u32;
    let mut sc = Scratch { anchor, ..Default::default() };
    // `spaces[w]`: a word gap left of the w-th glyph of the segment, by position on the line, not by drawing order
    // (#1062). Reused by every segment.
    let mut spaces: Vec<bool> = Vec::new();
    // The segment emitted last, whether it had right-to-left text, and whether its block is that one line.
    let mut last: Option<(usize, bool, bool)> = None;
    for b in block_order {
        for (k, &si) in blocks[b].lines.iter().enumerate() {
            place_glyphs(&glyphs, &height, &segs[si], &mut sc);
            let h = segs[si].h;
            measure_cluster_gaps(&glyphs, &mut sc);
            // The text of the cluster that glyph `i` belongs to: its base's.
            let cluster_text = |i: usize| sc.anchor.get(i).and_then(|&a| glyphs.get(a)).map_or("", |g| g.text.as_str());
            // Word gaps relative to this line's typical letter gap (handles tracking).
            // Long runs of repeated punctuation belong to leaders, not letter tracking: a TOC leader
            // must not raise the threshold above the word gaps in its title (#3086).
            sc.gaps.clear();
            sc.gaps.extend(sc.placed.windows(2).enumerate().filter_map(|(w, pair)| {
                let &[p, c] = pair else { return None };
                let gap = (*sc.cluster_gap.get(w + 1)?)?;
                let (p, c) = (glyphs.get(p)?, glyphs.get(c)?);
                if p.text == c.text && p.text.chars().all(|ch| !ch.is_alphanumeric() && !ch.is_whitespace()) {
                    // Keep short tracked punctuation, including an ellipsis with a final period.
                    // Treat five or more matching glyphs as a leader. Three neighbours on each
                    // side suffice to classify this pair, bounding work even on long runs.
                    let same = |&&i: &&usize| glyphs.get(i).is_some_and(|g| g.text == p.text);
                    let before = sc.placed.get(..w).unwrap_or_default().iter().rev().take(3).take_while(same).count();
                    let after = sc.placed.get(w.saturating_add(2)..).unwrap_or_default().iter().take(3).take_while(same).count();
                    if before + after >= 3 {
                        return None;
                    }
                }
                Some(gap)
            }));
            sc.gaps.sort_by(f32::total_cmp);
            let typical = sc.gaps.get(sc.gaps.len() / 3).copied().unwrap_or(0.0).max(0.0);
            let threshold = (typical + h * WORD_GAP).max(h * WORD_GAP);
            spaces.clear();
            spaces.resize(sc.placed.len(), false);
            for (w, pair) in sc.placed.windows(2).enumerate() {
                let &[p, c] = pair else { continue };
                let Some(&Some(gap)) = sc.cluster_gap.get(w + 1) else { continue };
                // A combining mark is measured by its cluster's base, as its text is: its own small box would lower the
                // threshold next to it.
                let base = |i: usize| glyphs.get(sc.anchor.get(i).copied().unwrap_or(i)).copied().unwrap_or(glyphs[i]);
                let pair_threshold = pair_threshold(base(p), base(c), typical, threshold);
                let (pt, ct) = (cluster_text(p), cluster_text(c));
                // Character spacing is added after every glyph of a show (`Tc`, ISO 32000-2 §9.3.2), so text spread to a
                // wider column -- a Chinese label on a form, 分散對齊 -- repeats one gap, while the gap between two cells
                // of a row stands on its own. A repeated gap is therefore spacing at any width. Chinese and Japanese
                // write no spaces between these characters, so a space inferred inside a label changes what Copy gives
                // and stops Find matching it (#3713). The whole-line typical gap cannot tell the two apart: on these
                // lines most gaps are the zero of the value beside the label.
                //
                // A gap of its own is read as spacing only below half a line height, the same width Hangul uses. A
                // whole line height swallowed the gap between two cells of a form row whenever it was under one em --
                // 9pt on a 12pt line -- so 姓名 followed by 王小明 copied as 姓名王小明 (noted in review). Repetition,
                // not width, is what tells spread text apart from two cells.
                // `cluster_gap[w + 1]` is this pair's gap, so the pairs beside it are at `w` and `w + 2`.
                let spread = |w: usize| {
                    let same = |other: Option<&Option<f32>>| other.copied().flatten().is_some_and(|o| (o - gap).abs() <= h * 0.02);
                    same(sc.cluster_gap.get(w)) || same(sc.cluster_gap.get(w + 2))
                };
                // Korean keeps the narrower tolerance and no repetition: its words are separated by spaces, which
                // a file may write as position rather than as space characters. Measured on three Korean words at
                // one em, drawn without space glyphs: with the Chinese rule they read as 안녕하세요여러분.
                let hangul = pt.chars().any(is_hangul) || ct.chars().any(is_hangul);
                let cjk = pt.chars().any(is_cjk) && ct.chars().any(is_cjk) && (gap < h * 0.5 || (!hangul && spread(w)));
                // A combining sign that rides on no glyph before it (drawn apart from its base, or in a run of its own)
                // may sit anywhere over its base, so it never takes a space next to it. Two base letters of these
                // scripts are measured like any others: a Thai or Indic word gap is narrower than half an em.
                let loose_sign = |t: &str| is_mark(t) && t.chars().any(is_complex);
                let tight_cluster = (loose_sign(pt) || loose_sign(ct)) && gap < h * 0.6;
                let run_start = sc.breaks.binary_search(&c).is_ok();
                if let Some(space) = spaces.get_mut(w + 1) {
                    *space = (gap > pair_threshold || run_start)
                        && !cjk
                        && !tight_cluster
                        && !pt.trim().is_empty()
                        && !ct.trim().is_empty()
                        && !pt.ends_with(char::is_whitespace)
                        && !ct.starts_with(char::is_whitespace);
                }
            }
            // Right-to-left spans are reversed (visual → logical) with their gaps, and only then is a second copy made.
            let has_rtl = sc.placed.iter().any(|&i| glyphs[i].text.chars().any(is_rtl));
            if has_rtl {
                sc.logical.clear();
                sc.logical.extend_from_slice(&sc.placed);
                reverse_rtl(&glyphs, &sc.anchor, &mut sc.logical, &mut spaces);
            }
            let idx: &[usize] = if has_rtl { &sc.logical } else { &sc.placed };
            let joined = joins_line(&segs, last, si, k == 0, blocks[b].lines.len() > 1, has_rtl);
            let start = order.len();
            order.extend_from_slice(idx);
            // `spaces[0]` stays false: the first glyph of a segment never takes a space, unless it joins a line.
            space_before.extend(spaces.iter().take(idx.len()));
            space_before.resize(order.len(), false);
            line = put_on_line(&mut line_of, &mut space_before, start..order.len(), line, &segs[si], joined);
            last = Some((si, has_rtl, blocks[b].lines.len() == 1));
        }
    }
    (order.into_iter().map(|i| kept[i]).collect(), line_of, space_before)
}

/// Places `segs` ([`super::xycut::regions`]): each segment's glyphs are parted at gaps a gutter could fill, the
/// pieces placed, and a segment whose pieces fall in different regions (a run drawn across a gutter) is parted there.
/// A barcode row is in no region. Called before any segments are merged, so each one is a single run.
fn placed_segments(glyphs: &[&TextGlyph], height: &impl Fn(usize) -> f32, segs: Vec<Seg>, zones: &[Option<usize>]) -> Vec<Seg> {
    use super::xycut::{GUTTER, Item};
    // (segment, first glyph) of each piece, with its box.
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    let mut piece_zones = Vec::new();
    let label = |i| zones.get(i).copied().flatten();
    let zone_of = |ink: &[usize]| {
        let first = ink.iter().find_map(|&i| label(i))?;
        let agreed = ink.iter().filter(|&&i| label(i) == Some(first)).count();
        (agreed >= ink.len() - ink.len() / 5).then_some(first)
    };
    // A piece of the ink glyphs `ink` of segment `s`. A run of blanks only (a space drawn on its own across the
    // gutter) takes no room, and a superscript or subscript right after the piece before it (content order), smaller
    // than it, reads with it, even hung into a gutter past its middle.
    let piece = |items: &[Item], s: &Seg, ink: &[usize]| {
        let Some(bbox) = piece_box(glyphs, ink) else {
            return Item { bbox: [s.bbox[0], s.bbox[1], s.bbox[0], s.bbox[3]], h: s.h, blank: true, host: None, letters: (0, 0) };
        };
        let h = ink.iter().map(|&i| height(i)).fold(0.0, f32::max);
        let host = items.len().checked_sub(1).filter(|&p| {
            let p = &items[p];
            let gap = bbox[0] - p.bbox[2];
            !p.blank && h < p.h * 0.9 && (0.0..p.h * 1.2).contains(&gap) && is_script_on(&p.bbox, p.h, &bbox, h)
        });
        let letters = ink
            .iter()
            .flat_map(|&i| glyphs[i].text.chars())
            .fold((0u32, 0u32), |(l, n), c| (l.saturating_add(u32::from(c.is_alphabetic())), n.saturating_add(1)));
        Item { bbox, h: s.h, blank: false, host: host.map(|p| items[p].host.unwrap_or(p)), letters }
    };
    for (si, s) in segs.iter().enumerate().filter(|(_, s)| !s.barcode) {
        // Measured by ink: a space glyph may be drawn across the gutter, and stays with the piece before it. `reach` is
        // the right edge of the piece's ink, `core` of its ink but punctuation hung into a gutter.
        let run = s.first;
        let (mut start, mut reach, mut core, mut ink) = (run.start, f32::NEG_INFINITY, f32::NEG_INFINITY, Vec::new());
        let mut after_hyphen = false;
        let mut previous_zone: Option<usize> = None;
        for (i, g) in glyphs.iter().enumerate().take(run.end).skip(run.start) {
            if g.text.trim().is_empty() {
                continue;
            }
            let gap = g.rect[0] - reach;
            // A gutter lies between the letters even where a hyphen ending the line before it hangs into it, leaving
            // less of it than a gutter but more than a word gap. (A comma or a full stop before a space leaves as much
            // between the letters, so only a hyphen counts.)
            let hung_gutter = after_hyphen && g.rect[0] - core >= GUTTER * s.h && gap > WORD_GAP * s.h;
            let zone = label(i);
            let semantic_gap =
                previous_zone.zip(zone).is_some_and(|(a, b)| a != b && (gap >= WORD_GAP * s.h || a.min(b) >= crate::vision::MAX_REGIONS));
            if !ink.is_empty() && (gap >= GUTTER * s.h || hung_gutter || semantic_gap) {
                pieces.push((si, start));
                items.push(piece(&items, s, &ink));
                piece_zones.push(zone_of(&ink));
                (start, reach, core) = (i, f32::NEG_INFINITY, f32::NEG_INFINITY);
                ink.clear();
                previous_zone = None;
            }
            previous_zone = zone.or(previous_zone);
            reach = reach.max(g.rect[2]);
            after_hyphen = matches!(g.text.as_str(), "-" | "\u{2010}" | "\u{2011}" | "\u{AD}");
            if !hung(g) {
                core = core.max(g.rect[2]);
            }
            ink.push(i);
        }
        pieces.push((si, start));
        items.push(piece(&items, s, &ink));
        piece_zones.push(zone_of(&ink));
    }
    let rails = ordinal_rails(glyphs, &segs, &pieces, &items);
    let regions = if rails.contains(&true) {
        let native: Vec<_> = items.iter().enumerate().filter(|(i, _)| !rails[*i]).map(|(i, _)| i).collect();
        let mut index = vec![None; items.len()];
        for (new, &old) in native.iter().enumerate() {
            index[old] = Some(new);
        }
        let native_items: Vec<_> = native.iter().map(|&i| Item { host: items[i].host.and_then(|host| index[host]), ..items[i] }).collect();
        let native_regions = piece_regions(&native_items);
        let rail_region = native_regions.iter().max().map_or(0, |id| id + 1);
        let mut regions = vec![rail_region; items.len()];
        for (i, region) in native.into_iter().zip(native_regions) {
            regions[i] = region;
        }
        regions
    } else {
        piece_regions(&items)
    };
    let mut out: Vec<Seg> = Vec::with_capacity(segs.len());
    let mut k = 0;
    for (si, mut s) in segs.into_iter().enumerate() {
        if s.barcode {
            s.region = u32::MAX;
            out.push(s);
            continue;
        }
        let end = s.first.end;
        let mut mine = Vec::new();
        while let Some(&(_, start)) = pieces.get(k).filter(|(owner, _)| *owner == si) {
            mine.push((start, (regions[k], piece_zones[k])));
            k += 1;
        }
        if mine.windows(2).all(|w| w[0].1 == w[1].1) {
            (s.region, s.zone) = mine.first().map_or((0, None), |m| m.1);
            out.push(s);
            continue;
        }
        // A run across a gutter: one segment per region, built as step 1 builds a run.
        let mut next = 0;
        for part in mine.chunk_by(|a, b| a.1 == b.1) {
            next += part.len();
            let (from, (region, zone)) = part[0];
            let to = mine.get(next).map_or(end, |m| m.0);
            let mut seg = Seg::new(Run { start: from, end: from + 1 }, glyphs[from].rect, height(from), ink_of(glyphs[from]));
            for (i, g) in glyphs.iter().enumerate().take(to).skip(from + 1) {
                seg.first.end = i + 1;
                seg.extend_box(&g.rect, height(i));
                seg.ink = seg.ink.max(ink_of(g));
            }
            seg.region = region;
            seg.zone = zone;
            out.push(seg);
        }
    }
    out
}

fn piece_regions(items: &[super::xycut::Item]) -> Vec<u32> {
    let (clusters, cluster_of) = clustered(items);
    let regions = super::xycut::regions(&clusters);
    cluster_of.iter().map(|&c| regions.get(c).copied().unwrap_or_default()).collect()
}

/// Consecutive line numbers in an outer margin follow their own lane. Keeping them out of the
/// cut lets the body form bands and columns even when the numbers bridge its paragraph gaps.
fn ordinal_rails(glyphs: &[&TextGlyph], segs: &[Seg], pieces: &[(usize, usize)], items: &[super::xycut::Item]) -> Vec<bool> {
    let (left, right) = items
        .iter()
        .filter(|item| item.bbox[2] - item.bbox[0] >= 8.0 * item.h && u64::from(item.letters.0) * 2 > u64::from(item.letters.1))
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), item| (left.min(item.bbox[0]), right.max(item.bbox[2])));
    let mut rails = vec![false; items.len()];
    if !left.is_finite() {
        return rails;
    }
    // A list label or a source line number has a partner on its baseline.
    // A detached margin rail also numbers the space between body paragraphs.
    let mut baselines: Vec<_> = items.iter().filter(|it| !it.blank && it.letters.0 > 0).map(|it| it.bbox[3]).collect();
    baselines.sort_by(f32::total_cmp);
    for from_left in [true, false] {
        let mut candidates = Vec::new();
        for (i, (&(owner, start), item)) in pieces.iter().zip(items).enumerate() {
            if item.blank || item.letters.0 != 0 || item.letters.1 > 3 {
                continue;
            }
            let [x0, _, x1, bottom] = item.bbox;
            let edge = if from_left && x1 + item.h < left {
                x1
            } else if !from_left && x0 - item.h > right {
                x0
            } else {
                continue;
            };
            let end = pieces.get(i + 1).filter(|&&(next, _)| owner == next).map_or(segs[owner].first.end, |&(_, at)| at);
            let number = glyphs[start..end]
                .iter()
                .flat_map(|g| g.text.trim().bytes())
                .try_fold(0u32, |n, digit| digit.is_ascii_digit().then(|| n * 10 + u32::from(digit - b'0')));
            if let Some(number) = number {
                candidates.push((i, edge, bottom, item.h, number));
            }
        }
        candidates.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut pending = candidates.as_mut_slice();
        while let Some(&(_, edge, _, h, _)) = pending.first() {
            let count = pending.partition_point(|entry| entry.1 <= edge + h);
            let (lane, tail) = pending.split_at_mut(count);
            lane.sort_by(|a, b| a.2.total_cmp(&b.2));
            let mut first = 0;
            while first < lane.len() {
                let mut end = first + 1;
                while end < lane.len() {
                    let [(_, _, top, upper_h, previous), (_, _, bottom, lower_h, current)] = [lane[end - 1], lane[end]];
                    let step = bottom - top;
                    if current != previous + 1 || !(0.8 * upper_h..=2.5 * upper_h).contains(&step) || (upper_h - lower_h).abs() > 0.15 * upper_h {
                        break;
                    }
                    end += 1;
                }
                let crosses_gap = || {
                    // A missing item does not detach a list whose labels are
                    // drawn directly before their descriptions.
                    let labels = &lane[first..end];
                    let leads_text = labels
                        .iter()
                        .any(|&(i, _, bottom, h, _)| items.get(i + 1).is_some_and(|it| it.letters.0 > 0 && (it.bbox[3] - bottom).abs() <= 0.35 * h));
                    labels
                        .iter()
                        .filter(|&&(_, _, bottom, h, _)| {
                            let at = baselines.partition_point(|&b| b < bottom - 0.35 * h);
                            baselines.get(at).is_none_or(|&b| b > bottom + 0.35 * h)
                        })
                        .nth(usize::from(leads_text))
                        .is_some()
                };
                if end - first >= 8 && crosses_gap() {
                    for &(i, ..) in &lane[first..end] {
                        rails[i] = true;
                    }
                }
                first = end;
            }
            pending = tail;
        }
    }
    rails
}

/// The pieces `items` as the cut sees them, with the one each piece is in: ink pieces on one baseline that less than
/// a gutter ([`super::xycut::GUTTER`]) parts are one, whatever order the content stream drew them in. A run is
/// parted into pieces only where a gutter could lie, so text drawn in order keeps its pieces; a heading drawn word
/// by word or glyph by glyph out of order is still one line across the gutter under it, not a word for each
/// column. Blanks and pieces read with a host stay as they are.
fn clustered(items: &[super::xycut::Item]) -> (Vec<super::xycut::Item>, Vec<usize>) {
    use super::xycut::{GUTTER, Item};
    let mid = |i: usize| (items[i].bbox[1] + items[i].bbox[3]) / 2.0;
    let mut ink: Vec<usize> = (0..items.len()).filter(|&i| !items[i].blank && items[i].host.is_none()).collect();
    ink.sort_by(|&a, &b| mid(a).total_cmp(&mid(b)).then(items[a].bbox[0].total_cmp(&items[b].bbox[0])));
    let mut cluster_of = vec![usize::MAX; items.len()];
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut start = 0;
    while let Some(&first) = ink.get(start) {
        // A row: the pieces whose middles lie within a third of a line of the first one's, of about its size.
        let h0 = items[first].h.max(0.1);
        let same_row = |&&i: &&usize| (mid(i) - mid(first)).abs() < 0.3 * h0.min(items[i].h);
        let end = start + ink[start..].iter().take_while(same_row).count().max(1);
        let mut row = ink[start..end].to_vec();
        row.sort_by(|&a, &b| items[a].bbox[0].total_cmp(&items[b].bbox[0]));
        let mut open: Option<usize> = None;
        // A Courier space is exactly 0.6 em. Compare edge positions so a
        // rounded advance need not split the same word gap in just one column.
        for i in row {
            let it = &items[i];
            match open.and_then(|c| out.get_mut(c)) {
                Some(c) if (it.h / c.h - 1.0).abs() < 0.35 && it.bbox[0] <= c.bbox[2] + GUTTER * c.h.min(it.h) => {
                    union(&mut c.bbox, &it.bbox);
                    c.h = c.h.max(it.h);
                    c.letters = (c.letters.0.saturating_add(it.letters.0), c.letters.1.saturating_add(it.letters.1));
                }
                _ => {
                    open = Some(out.len());
                    out.push(Item { bbox: it.bbox, h: it.h, blank: false, host: None, letters: it.letters });
                }
            }
            cluster_of[i] = out.len() - 1;
        }
        start = end;
    }
    for (i, it) in items.iter().enumerate() {
        if cluster_of[i] == usize::MAX {
            cluster_of[i] = out.len();
            out.push(Item { bbox: it.bbox, h: it.h, blank: it.blank, host: None, letters: it.letters });
        }
    }
    // A script can be painted after both columns. Look beside it in vertical
    // order before assigning a gutter, with a bounded search even on dense pages.
    for (rank, &i) in ink.iter().enumerate() {
        let s = &items[i];
        if s.bbox[2] - s.bbox[0] > 6. * s.h {
            continue;
        }
        let host = ink[rank.saturating_sub(16)..ink.len().min(rank + 17)]
            .iter()
            .copied()
            .filter(|&j| {
                let p = &items[j];
                s.h < p.h * 0.9 && (0.0..p.h * 1.2).contains(&(s.bbox[0] - p.bbox[2])) && is_script_on(&p.bbox, p.h, &s.bbox, s.h)
            })
            .max_by(|&a, &b| items[a].bbox[2].total_cmp(&items[b].bbox[2]));
        if let Some(host) = host
            && cluster_of[host] != cluster_of[i]
        {
            out[cluster_of[i]].host = Some(cluster_of[host]);
        }
    }
    // A piece read with its host is read with its host's cluster.
    for (i, it) in items.iter().enumerate() {
        if let (Some(h), Some(&c)) = (it.host, cluster_of.get(i))
            && let (Some(&hc), Some(slot)) = (cluster_of.get(h), out.get_mut(c))
        {
            slot.host = Some(hc);
        }
    }
    (out, cluster_of)
}

/// Whether `g` is punctuation a justified column may hang into its margins (a hyphen at the end of a line, a
/// quotation mark at its start), which narrows the gutter beside it to less than a word gap.
fn hung(g: &TextGlyph) -> bool {
    g.text.chars().all(|c| c.is_ascii_punctuation() || ('\u{2010}'..='\u{2027}').contains(&c))
}

/// The box of the ink glyphs `ink`, without the punctuation hung at either end ([`hung`]).
fn piece_box(glyphs: &[&TextGlyph], ink: &[usize]) -> Option<[f32; 4]> {
    let core = match (ink.iter().position(|&i| !hung(glyphs[i])), ink.iter().rposition(|&i| !hung(glyphs[i]))) {
        (Some(a), Some(b)) => &ink[a..=b],
        _ => ink,
    };
    core.iter().map(|&i| glyphs[i].rect).reduce(|mut b, r| {
        union(&mut b, &r);
        b
    })
}

/// Puts the reading-order glyphs `glyphs` of segment `seg` on their line: `line`, or the line
/// before it when `seg` continues the line of `joined` (see [`joins_line`]), with a space before
/// its first glyph when the two are a word gap apart. Returns the line the next segment starts on.
fn put_on_line(line_of: &mut Vec<u32>, space_before: &mut [bool], glyphs: std::ops::Range<usize>, line: u32, seg: &Seg, joined: Option<&Seg>) -> u32 {
    let Some(p) = joined else {
        line_of.resize(glyphs.end, line);
        return line.saturating_add(1);
    };
    line_of.resize(glyphs.end, line.saturating_sub(1));
    if let Some(space) = space_before.get_mut(glyphs.start) {
        *space = seg.bbox[0] - p.bbox[2] > WORD_GAP * p.h.min(seg.h);
    }
    line
}

/// The segment read just before (`last`, with whether it had right-to-left text) whose line segment
/// `si` goes on, when `si` is the first line of its block (`first`) and sits on that line's baseline
/// to its right (a label and its value, a word drawn out of order or set in another size).
/// Same-baseline segments are always in different blocks. A column of several lines is read after
/// the column to its left ends, so their lines don't meet. A paragraph of several lines that starts
/// beside a line as wide as [`SAME_LINE_GAP`] heights or more is the next column, not that line's
/// value, so it starts a line of its own; only a narrower line that is a block of its own (a label)
/// takes it: the short last line of a column of several lines is no label (review on #4468). One-line
/// paragraphs of two columns that share a baseline cannot be told from a table row, and are further
/// apart than [`same_line`] allows unless the left one fills its column. Right-to-left lines are
/// left alone: their blocks still read left first. A row of a barcode drawn with a font joins no
/// line of text, nor text a code row.
fn joins_line(segs: &[Seg], last: Option<(usize, bool, bool)>, si: usize, first: bool, paragraph: bool, has_rtl: bool) -> Option<&Seg> {
    let (p, p_rtl, p_alone) = last?;
    if !first || p_rtl || has_rtl {
        return None;
    }
    let (p, s) = (segs.get(p)?, segs.get(si)?);
    let label = p_alone && p.bbox[2] - p.bbox[0] < SAME_LINE_GAP * p.h;
    (same_line(p, s) && (!paragraph || label) && p.barcode == s.barcode && p.region == s.region && p.zone == s.zone).then_some(p)
}

#[test]
fn touching_addressed_tables_keep_distinct_lines() {
    let mut v = Vec::new();
    for i in 0..2 {
        let x = 10. * i as f32;
        v.push(TextGlyph {
            text: "A".into(),
            rect: [x, 0., x + 10., 10.],
            quad: [[x, 10.], [x + 10., 10.], [x + 10., 0.], [x, 0.]],
            direction: [1., 0.],
        });
    }
    let base = crate::vision::MAX_REGIONS;
    let (_, lines, _) = arrange(&v, &[Some(base), Some(base + 1)]);
    assert_ne!(lines[0], lines[1]);
}

#[test]
fn a_nested_script_uses_its_ultimate_hosts_column() {
    let ink = |bbox: [f32; 4]| super::xycut::Item { bbox, h: bbox[3] - bbox[1], blank: false, host: None, letters: (20, 20) };
    let mut items = Vec::new();
    for i in 0..8 {
        let y = 14. + 16. * i as f32;
        items.push(ink([0., y, 96., y + 12.]));
        items.push(ink([114., y, 210., y + 12.]));
    }
    items.push(ink([217., 13., 221., 21.]));
    items.push(ink([226., 12.5, 229., 17.5]));
    let (clusters, map) = clustered(&items);
    let columns = super::xycut::regions(&clusters);
    assert_ne!(columns[map[0]], columns[map[1]]);
    for i in [16, 17] {
        assert_eq!(columns[map[i]], columns[map[1]], "script {i}");
    }
}
