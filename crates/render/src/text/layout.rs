use super::device::{DIRECTION_TOLERANCE, Drawn, WORD_GAP};
use super::order::{
    CELL_WIDTH, FULL_LINE, NONE, PROSE_WIDTH, REDRAW_CANDIDATES, ROW_CELLS, Run, SAME_LINE_GAP, Scratch, Seg, fingerprint, ink_of, is_script_on,
    mark_barcode_rows, measure_cluster_gaps, place_glyphs, redraws, restarts_run, reverse_rtl, same_baseline, same_line,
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
pub(super) fn arrange_flow(glyphs: &[Drawn], ids: Vec<usize>, rects: Vec<[f32; 4]>, quarter: Option<u8>) -> Flow {
    let top = ids.iter().filter_map(|&i| glyphs.get(i)).map(|g| g.2.rect[1]).fold(f32::INFINITY, f32::min);
    let framed: Vec<TextGlyph> = ids.iter().zip(rects).filter_map(|(&i, rect)| glyphs.get(i).map(|g| TextGlyph { rect, ..g.2.clone() })).collect();
    let (order, line_of, space_before) = arrange(&framed);
    let ids = order.into_iter().filter_map(|k| ids.get(k).copied()).collect();
    Flow { top, quarter, ids, line_of, space_before }
}

/// Boxes for a run of glyphs set along a curve: each glyph's box along its own direction, placed
/// where the pen moved in the previous glyph's direction. The path straightened out.
pub(super) fn unrolled<'g>(run: impl Iterator<Item = &'g Drawn>) -> Vec<[f32; 4]> {
    let mut pen = [0.0, 0.0];
    let mut previous: Option<([f64; 2], [f64; 4])> = None;
    run.map(|(_, u, g)| {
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
/// 1. *Segments:* consecutive glyphs (content order) on one baseline with no column-sized gap.
///    A smaller glyph right next to the previous one (a sub- or superscript) stays in the segment.
///    Segments on the same baseline that nearly touch are merged (text drawn out of order), and so
///    is a table cell padded with spaces with the next cell of its row (`PADDED_FIELD`). A segment
///    of spaces alone marks out no cell: it joins the nearest segment on its baseline within a
///    line's gap, bridging the row's chain for it, or is left out when none is near.
/// 2. *Blocks:* segments stacked with line-sized gaps and overlapping horizontally. A segment
///    reaching under [`UNDER_ROW`] or more segments of one line stacks under none of them (a table
///    row is not a heading over the row below it). The cells of a table row, [`ROW_CELLS`] or more segments on
///    one baseline each within [`SAME_LINE_GAP`] of the next and mostly cells, narrower than
///    [`CELL_WIDTH`] and not lines of a column of prose (a block whose lines fill it, see
///    [`PROSE_WIDTH`]), leave the blocks they stacked in and stand alone (#8534): the row is read
///    across in step 3 and the cells join one line in step 4, where a column of cells had read top
///    to bottom like a paragraph. Two aligned segments keep their blocks: a label and its value
///    read as a line anyway, and two columns of prose whose lines share a baseline stay columns.
///    A barcode's rows are never cells.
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
    let (order, line_of, space_before) = arrange(&glyphs);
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
fn arrange(glyphs: &[TextGlyph]) -> (Vec<usize>, Vec<u32>, Vec<bool>) {
    let keep = glyphs_without_redraws(glyphs);
    let kept: Vec<usize> = (0..glyphs.len()).filter(|i| keep[*i]).collect();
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
    // Merge same-baseline segments that nearly touch, and a padded cell with the next of its row, then attach any remaining superscript or
    // subscript segments to the closest host line segment they sit on.
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for a in 0..segs.len() {
            for b in 0..segs.len() {
                if a == b {
                    continue;
                }
                let (sa, sb) = (&segs[a], &segs[b]);
                let h = sa.h.min(sb.h);
                let gap = (sb.bbox[0] - sa.bbox[2]).max(sa.bbox[0] - sb.bbox[2]);
                let joined = (gap < h * 1.2 || sa.padded_towards(sb, h)) && sa.barcode == sb.barcode;
                if (sa.cy() - sb.cy()).abs() < h * 0.3 && (sa.h / sb.h - 1.0).abs() < 0.35 && joined {
                    let sb = segs.remove(b);
                    let a = if b < a { a - 1 } else { a };
                    segs[a].merge(sb);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            let mut b = 0;
            while b < segs.len() {
                let sb = &segs[b];
                let best_host = (0..segs.len())
                    .filter(|&a| {
                        if a == b {
                            return false;
                        }
                        let sa = &segs[a];
                        let gap = (sb.bbox[0] - sa.bbox[2]).max(sa.bbox[0] - sb.bbox[2]);
                        sa.bbox[2] - sa.bbox[0] > sb.bbox[2] - sb.bbox[0]
                            && gap < sa.h * 1.2
                            && sa.barcode == sb.barcode
                            && is_script_on(&sa.bbox, sa.h, &sb.bbox, sb.h)
                    })
                    .min_by(|&a1, &a2| (segs[a1].cy() - sb.cy()).abs().total_cmp(&(segs[a2].cy() - sb.cy()).abs()));
                if let Some(a) = best_host {
                    let sb = segs.remove(b);
                    let a = if b < a { a - 1 } else { a };
                    segs[a].merge(sb);
                    merged = true;
                } else {
                    b += 1;
                }
            }
        }
    }

    attach_blank_segments(&mut segs);

    // 2. Blocks.
    let lines = Lines::new(&segs);
    let mut blocks = stack_blocks(&segs, &lines);
    // A cell of a table row stacked in a block with the cells above and below it, as the lines of a
    // paragraph, and the table read column by column (#8534); it leaves that block and stands alone,
    // so the row is read across in step 3 and its cells join one line in step 4.
    let (row_of, bridged) = row_cells(&segs, &lines.members, &prose_members(&segs, &blocks));
    let row_cell: Vec<bool> = row_of.iter().map(Option::is_some).collect();
    if row_cell.iter().any(|&c| c) {
        blocks = split_at_cells(&segs, blocks, &row_cell);
    }

    // 3. Block order.
    // A barcode drawn with a font is a picture, not text to read: it comes after the page's text
    // and does not hold up the column beside it.
    let (mut remaining, barcodes): (Vec<usize>, Vec<usize>) =
        (0..blocks.len()).partition(|&b| blocks[b].0.first().and_then(|&s| segs.get(s)).is_none_or(|s| !s.barcode));
    let mut block_order: Vec<usize> = Vec::with_capacity(blocks.len());
    // A block to the left of `cb` that shares at least half the height of the shorter one: it reads first.
    let beside_left = |cb: &[f32; 4], lb: &[f32; 4]| {
        let v = lb[3].min(cb[3]) - lb[1].max(cb[1]);
        lb[2] <= cb[0] + 1.0 && v > 0.5 * (lb[3] - lb[1]).min(cb[3] - cb[1])
    };
    // The box of a block's first line. Every block is created with one segment, so the block's own box is a fallback
    // that is never used.
    let first_line = |b: usize| blocks[b].0.first().and_then(|&s| segs.get(s)).map_or(blocks[b].1, |s| s.bbox);
    while let Some(&top) = remaining.iter().min_by(|a, b| blocks[**a].1[1].total_cmp(&blocks[**b].1[1])) {
        // A column goes on past a paragraph gap (#3658): the nearest block below the one just read that overlaps it
        // horizontally comes next, if the gap above it is at most two and a half heights of the last line read (a
        // footer, a footnote or a caption under a figure is further) and no other unread block
        // - sits above it in its own horizontal span (the rest of a column above a full-width heading or footnote),
        // - is beside it on its left, or
        // - shares its first line: their first lines overlap by at least 30% of the taller one (a table or form row,
        //   which reads across, even with labels and values in different sizes or on shifted baselines; a line that
        //   only touches it, or a small superscript or footnote marker, is not a row).
        // A cell of a table row (`row_of`) goes on along its row before down its column: the nearest unread cell of
        // its own row to its right comes next. A smaller line under a description (a heat number, a part number) was
        // read before the rest of the row, between the description and its length and price. Only the cells of one
        // row chain: a table beside it on the same baselines has rows of its own (review on #8638).
        let row_of_cell = |b: usize| match blocks[b].0.as_slice() {
            &[s] => row_of.get(s).copied().flatten(),
            _ => None,
        };
        let next_in_row = block_order.last().and_then(|&prev| {
            let l = row_of_cell(prev)?;
            let x = blocks[prev].1[0];
            remaining
                .iter()
                .copied()
                .filter(|&r| row_of_cell(r) == Some(l) && blocks[r].1[0] > x)
                .min_by(|a, b| blocks[*a].1[0].total_cmp(&blocks[*b].1[0]))
        });
        let next_in_column = next_in_row.or_else(|| {
            block_order.last().and_then(|&prev| {
                let pb = blocks[prev].1;
                // The gap is measured in the height of the block's last line, which borders it.
                let pl = blocks[prev].0.last().and_then(|&s| segs.get(s)).map_or(pb, |s| s.bbox);
                let tol = (pl[3] - pl[1]).max(0.1) * 0.5;
                let c = remaining
                    .iter()
                    .copied()
                    .filter(|&c| {
                        let cb = blocks[c].1;
                        let overlap = cb[2].min(pb[2]) - cb[0].max(pb[0]);
                        let minw = (cb[2] - cb[0]).min(pb[2] - pb[0]).max(1.0);
                        cb[1] >= pb[3] - tol && overlap > minw * 0.3
                    })
                    .min_by(|a, b| blocks[*a].1[1].total_cmp(&blocks[*b].1[1]))?;
                let cb = blocks[c].1;
                if cb[1] - pb[3] >= tol * 5.0 {
                    return None;
                }
                let cl = first_line(c);
                let blocked = remaining.iter().any(|&r| {
                    if r == c {
                        return false;
                    }
                    let rb = blocks[r].1;
                    let rl = first_line(r);
                    let shared = rl[3].min(cl[3]) - rl[1].max(cl[1]);
                    let row = shared > 0.3 * (rl[3] - rl[1]).max(cl[3] - cl[1]);
                    (rb[1] < cb[1] && rb[2].min(cb[2]) > rb[0].max(cb[0])) || beside_left(&cb, &rb) || row
                });
                (!blocked).then_some(c)
            })
        });
        let pick = next_in_column.unwrap_or_else(|| {
            let tb = blocks[top].1;
            remaining
                .iter()
                .copied()
                .filter(|c| beside_left(&tb, &blocks[*c].1))
                .min_by(|a, b| blocks[*a].1[0].total_cmp(&blocks[*b].1[0]))
                .unwrap_or(top)
        });
        remaining.retain(|r| *r != pick);
        block_order.push(pick);
    }
    block_order.extend(barcodes);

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
        for (k, &si) in blocks[b].0.iter().enumerate() {
            place_glyphs(&glyphs, &height, &segs[si], &mut sc);
            let h = segs[si].h;
            measure_cluster_gaps(&glyphs, &mut sc);
            // The text of the cluster that glyph `i` belongs to: its base's.
            let cluster_text = |i: usize| sc.anchor.get(i).and_then(|&a| glyphs.get(a)).map_or("", |g| g.text.as_str());
            // Word gaps relative to this line's typical letter gap (handles tracking).
            // Long runs of repeated punctuation belong to leaders, not letter tracking: a TOC leader
            // must not raise the threshold above the word gaps in its title (#3086). The gaps beside
            // a run of spaces alone (a blank cell joined to the segment) say nothing about its
            // letters either: a blank cell a few heights off had raised the typical gap to the gap
            // between two one-letter headings, and `R I` read `RI` (review on #8638).
            let blank_runs = segs[si].blank_runs(&glyphs);
            sc.gaps.clear();
            sc.gaps.extend(sc.placed.windows(2).enumerate().filter_map(|(w, pair)| {
                let &[p, c] = pair else { return None };
                if blank_runs.iter().any(|r| (r.start..r.end).contains(&p) || (r.start..r.end).contains(&c)) {
                    return None;
                }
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
            let joined = joins_line(&segs, last, si, k == 0, blocks[b].0.len() > 1, has_rtl, &bridged);
            let start = order.len();
            order.extend_from_slice(idx);
            // `spaces[0]` stays false: the first glyph of a segment never takes a space, unless it joins a line.
            space_before.extend(spaces.iter().take(idx.len()));
            space_before.resize(order.len(), false);
            line = put_on_line(&mut line_of, &mut space_before, start..order.len(), line, &segs[si], joined);
            last = Some((si, has_rtl, blocks[b].0.len() == 1));
        }
    }
    (order.into_iter().map(|i| kept[i]).collect(), line_of, space_before)
}

/// A segment of spaces alone (a blank padded cell of a report, drawn as a run of its own) has no
/// ink and marks out no cell. One within a line's gap ([`SAME_LINE_GAP`]) of a segment on its
/// baseline (as [`same_line`] reads it) joins the nearest ([`Seg::take_blank`]): its spaces are placed with that segment's
/// glyphs and its box widens that segment's reach, not its box, so the row's chain still runs
/// through the blank as it did when the blank stood alone, and the blank is no cell of its own. One
/// with no such neighbour is left out of the reading order. Standing alone, it stacked under the
/// cell above it as a line of that column and was read next after it, which left a price standing
/// alone and the rest of its row after a blank line (#8534); joined to a segment a page's width
/// away, its spaces came before that segment's text and its gaps went into the segment's word-gap
/// measure, which closed the gaps between single-letter column headings (review on #8638, where a
/// blank between two values had also been the bridge of their row's chain). A line of spaces alone
/// says nothing.
fn attach_blank_segments(segs: &mut Vec<Seg>) {
    // Until no blank joins: a blank beyond a segment's reach may be within it once the blank
    // between them has joined.
    loop {
        let mut joined = false;
        let mut b = 0;
        while b < segs.len() {
            let sb = &segs[b];
            if sb.ink.is_finite() {
                b += 1;
                continue;
            }
            let gap = |a: &Seg| (sb.bbox[0] - a.reach[1]).max(a.reach[0] - sb.bbox[2]);
            let host = (0..segs.len())
                .filter(|&a| {
                    let sa = &segs[a];
                    a != b
                        && sa.ink.is_finite()
                        && sa.barcode == sb.barcode
                        && same_baseline(sa, sb)
                        && (sa.h / sb.h - 1.0).abs() < 0.35
                        && gap(sa) < SAME_LINE_GAP * sa.h.max(sb.h)
                })
                .min_by(|&x, &y| gap(&segs[x]).total_cmp(&gap(&segs[y])));
            match host {
                Some(a) => {
                    let sb = segs.remove(b);
                    let a = if b < a { a - 1 } else { a };
                    segs[a].take_blank(sb);
                    joined = true;
                }
                None => b += 1,
            }
        }
        if !joined {
            break;
        }
    }
    segs.retain(|s| s.ink.is_finite());
}

/// The segments on each baseline, within a fifth of a height of the one before as [`same_line`]
/// reads it.
struct Lines {
    /// The line of each segment.
    of_seg: Vec<usize>,
    /// Each line's segments, by their left edge.
    members: Vec<Vec<usize>>,
    /// Each line's segments' right edges, in order. With `members`, how many segments of a line
    /// reach over a span is two binary searches, not a scan of the line, which a page of thousands
    /// of segments on one baseline cannot afford.
    rights: Vec<Vec<f32>>,
}

/// A segment reaching under this many other segments of the line above it lies under a row of
/// cells, not under a heading, and stacks under none of them (#8534). Under one, it may be the
/// second line of a cell whose text runs under the next column.
const UNDER_ROW: usize = 2;

impl Lines {
    fn new(segs: &[Seg]) -> Lines {
        let baseline = |s: &Seg| s.bbox[3] - 0.2 * s.h;
        let mut by_base: Vec<usize> = (0..segs.len()).collect();
        by_base.sort_by(|a, b| baseline(&segs[*a]).total_cmp(&baseline(&segs[*b])));
        let mut of_seg = vec![0usize; segs.len()];
        let mut members: Vec<Vec<usize>> = Vec::new();
        let near = |a: usize, b: usize| same_baseline(&segs[a], &segs[b]);
        // A segment is on the line of the one sorted just before it, or of the line's first: a
        // small glyph (a footnote mark, a margin note in a smaller size) whose baseline sorts
        // between two cells of a row is within its own fifth of the first cell, and the second
        // cell beyond that fifth, though within the first cell's (review on #8638).
        let mut first = None;
        for (k, &si) in by_base.iter().enumerate() {
            let prev = k.checked_sub(1).and_then(|p| by_base.get(p)).copied();
            let continues = prev.is_some_and(|p| near(p, si)) || first.is_some_and(|f| near(f, si));
            if !continues {
                members.push(Vec::new());
                first = Some(si);
            }
            if let Some(slot) = of_seg.get_mut(si) {
                *slot = members.len().saturating_sub(1);
            }
            if let Some(line) = members.last_mut() {
                line.push(si);
            }
        }
        let mut rights = Vec::with_capacity(members.len());
        for line in &mut members {
            line.sort_by(|a, b| segs[*a].bbox[0].total_cmp(&segs[*b].bbox[0]));
            let mut ends: Vec<f32> = line.iter().map(|&m| segs[m].bbox[2]).collect();
            ends.sort_by(f32::total_cmp);
            rights.push(ends);
        }
        Lines { of_seg, members, rights }
    }

    /// How many segments of `last`'s line other than `last` sit over `s`: they start before the
    /// ink of `s` ends (its box may run on with trailing spaces) and reach past where `s` starts.
    fn mates_over(&self, segs: &[Seg], last: usize, s: &Seg) -> usize {
        let Some((members, rights)) = self.of_seg.get(last).and_then(|&l| self.members.get(l).zip(self.rights.get(l))) else { return 0 };
        let right = if s.ink.is_finite() { s.ink } else { s.bbox[2] };
        // Every segment that ends before `s` starts also starts before `s` ends, so the ones over
        // `s` are the first count less the second.
        let starting_before = members.partition_point(|&m| segs[m].bbox[0] < right);
        let ending_before = rights.partition_point(|&r| r <= s.bbox[0]);
        let over = starting_before.saturating_sub(ending_before);
        let l = &segs[last];
        over.saturating_sub(usize::from(l.bbox[0] < right && l.bbox[2] > s.bbox[0]))
    }
}

/// The blocks: segments stacked with line-sized gaps and overlapping horizontally, each as its
/// segments in top-down order and its box. A segment reaching under [`UNDER_ROW`] or more other
/// segments of the block's last line (its line-mates in `lines`) stacks under none of them: it lies
/// under a row of cells, not under a heading. Without this the first cell of a table row adopted a
/// whole row below it as a heading adopts its paragraph, that block swallowed the column, and the
/// row's other cells were read after the table (#8534).
fn stack_blocks(segs: &[Seg], lines: &Lines) -> Vec<(Vec<usize>, [f32; 4])> {
    let mut by_top: Vec<usize> = (0..segs.len()).collect();
    by_top.sort_by(|a, b| segs[*a].bbox[1].total_cmp(&segs[*b].bbox[1]));
    let mut blocks: Vec<(Vec<usize>, [f32; 4])> = Vec::new();
    for si in by_top {
        let s = &segs[si];
        let target = blocks.iter().position(|(members, bb)| {
            let Some(&m) = members.last() else { return false };
            let last = &segs[m];
            let vgap = s.bbox[1] - last.bbox[3];
            let overlap = s.bbox[2].min(bb[2]) - s.bbox[0].max(bb[0]);
            let minw = (s.bbox[2] - s.bbox[0]).min(bb[2] - bb[0]).max(1.0);
            vgap > -last.h * 0.5
                && vgap < last.h.max(s.h) * 1.1
                && overlap > minw * 0.3
                && (last.h / s.h - 1.0).abs() < 0.6
                && last.barcode == s.barcode
                && lines.mates_over(segs, m, s) < UNDER_ROW
        });
        match target {
            Some(b) => {
                blocks[b].0.push(si);
                let bb = s.bbox;
                union(&mut blocks[b].1, &bb);
            }
            None => blocks.push((vec![si], s.bbox)),
        }
    }
    blocks
}

/// For each of `n` segments, whether its block (in `blocks`) is a column of prose: two or more
/// lines, the widest at least [`PROSE_WIDTH`] heights, and its lines but the last filling the
/// column, at least [`FULL_LINE`] of the widest, with at most a quarter of them short (the last
/// line of a paragraph is short, so is an indented first line); a block of two is judged by both
/// its lines, or a heading over one short cell would pass, and an accounting report's column of
/// account headings and totals with the dates of their entries under them is half wide lines and
/// half dates, no prose. Body
/// text set in three columns runs 13 to 16 heights a line, narrower than a cell may be, and read
/// across where its columns shared a baseline grid (review on #8548, seven public pages); a table
/// column's cells are ragged, a part number under a description under a quantity, or narrower than
/// prose, a column of dates or amounts, and a quote's line number under a full-width rule and the
/// description's second line is in a ragged block too.
fn prose_members(segs: &[Seg], blocks: &[(Vec<usize>, [f32; 4])]) -> Vec<bool> {
    let mut prose = vec![false; segs.len()];
    for (members, _) in blocks {
        if !fills_its_column(segs, members) {
            continue;
        }
        for &m in members {
            if let Some(slot) = prose.get_mut(m) {
                *slot = true;
            }
        }
    }
    prose
}

/// Whether the block of `members` is a column of prose, as [`prose_members`] defines one. Two
/// lines are thin evidence: a pair of padded descriptions or a two-line address fill their column
/// alike, so a block of two is prose only when it is wider than a cell may be ([`CELL_WIDTH`]).
/// A line is as wide as its ink: a padded cell's box runs on with spaces.
fn fills_its_column(segs: &[Seg], members: &[usize]) -> bool {
    let width = |c: usize| (if segs[c].ink.is_finite() { segs[c].ink } else { segs[c].bbox[2] }) - segs[c].bbox[0];
    let Some((_, body)) = members.split_last() else { return false };
    let body = if body.len() >= 2 { body } else { members };
    if body.len() < 2 {
        return false;
    }
    let widest = members.iter().map(|&m| width(m)).fold(0.0_f32, f32::max);
    let height = members.iter().map(|&m| segs[m].h).fold(0.0_f32, f32::max);
    let min_width = if members.len() >= 3 { PROSE_WIDTH } else { CELL_WIDTH };
    let full = body.iter().filter(|&&m| width(m) >= FULL_LINE * widest).count();
    widest >= min_width * height && full + body.len() / 4 >= body.len()
}

/// Which segments are the cells of a table row: [`ROW_CELLS`] or more segments of one of `lines`
/// (each line's segments by their left edge), each within [`SAME_LINE_GAP`] of the next, more than
/// half of them cells, narrower than [`CELL_WIDTH`] heights (#8534; the cases are the tests
/// `table_rows_of_cells_drawn_one_by_one_read_across` and `columns_of_prose_are_no_table_rows`),
/// the blank cells joined to them ([`Seg::blanks`]) counted as cells.
/// A chain that holds a line of
/// a column of prose (`prose`, from [`prose_members`]) is no row, whatever is beside the line: the
/// line stays in its paragraph and the short segments beside it (line numbers, margin notes) read
/// after the column. The rows of a barcode drawn with a font join no chain and are never cells:
/// they join no other text (see [`mark_barcode_rows`]).
///
/// A column gap one row bridges, every row bridges: two neighbours on one baseline further apart
/// than [`SAME_LINE_GAP`] still chain when they start, within half a height, at the left edges of
/// two neighbouring cells of a row found in the first pass. Descriptions of different lengths end
/// at different distances from the next column, and the row whose description was a few points
/// shorter fell apart while the one above it read across. Two tables side by side stay apart: no
/// row bridges the gap between them. Only two cells ([`CELL_WIDTH`]) side by side make a
/// boundary: a full line of a column of prose that ends near a table beside it is no cell, and
/// had it made one, every heading and short last line of the column, starting at its margin
/// twenty heights from the table, joined the table's rows. Returns, for each segment, the row it is a cell of (a number of
/// its own for each row chain, so two tables side by side on one baseline keep their rows apart) and whether it chains
/// to the one before it across such a gap ([`joins_line`] puts it on that line).
fn row_cells(segs: &[Seg], lines: &[Vec<usize>], prose: &[bool]) -> (Vec<Option<u32>>, Vec<bool>) {
    let cell = |c: usize| segs[c].bbox[2] - segs[c].bbox[0] < CELL_WIDTH * segs[c].h;
    let is_prose = |c: usize| prose.get(c).copied().unwrap_or(false);
    // The left edges of two neighbouring cells of a row, by the first.
    let mut bridges: Vec<[f32; 2]> = Vec::new();
    let mut row_of: Vec<Option<u32>> = vec![None; segs.len()];
    let mut rows: u32 = 0;
    let mut bridged = vec![false; segs.len()];
    for pass in 0..2 {
        let mut known = std::mem::take(&mut bridges);
        known.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let aligned = |p: &Seg, n: &Seg| {
            let tol = 0.5 * p.h.min(n.h);
            let from = known.partition_point(|b| b[0] <= p.bbox[0] - tol);
            known.get(from..).unwrap_or_default().iter().take_while(|b| b[0] < p.bbox[0] + tol).any(|b| (n.bbox[0] - b[1]).abs() < tol)
        };
        for line in lines {
            let mut start = 0;
            let mut over_gap: Vec<usize> = Vec::new();
            for k in 1..=line.len() {
                let pair = line.get(k).zip(k.checked_sub(1).and_then(|p| line.get(p)));
                let near = pair.is_some_and(|(&n, &p)| segs[p].barcode == segs[n].barcode && same_line(&segs[p], &segs[n]));
                let across = !near
                    && pass > 0
                    && pair.is_some_and(|(&n, &p)| {
                        let (p, n) = (&segs[p], &segs[n]);
                        p.barcode == n.barcode && same_baseline(p, n) && n.reach[0] > p.reach[1] && aligned(p, n)
                    });
                if across && let Some((&n, _)) = pair {
                    over_gap.push(n);
                }
                if near || across {
                    continue;
                }
                let chain = line.get(start..k).unwrap_or_default();
                // A blank cell joined to a segment counts as a cell of the chain, as it did standing
                // alone: a blank, an amount and a second amount are a row (review on #8638).
                let blanks: usize = chain.iter().map(|&c| segs[c].blanks).sum();
                let members = chain.len() + blanks;
                let cells = chain.iter().filter(|&&c| cell(c)).count() + blanks;
                if members >= ROW_CELLS && cells * 2 > members && chain.iter().all(|&c| !segs[c].barcode && !is_prose(c)) {
                    for &c in chain {
                        if let Some(row) = row_of.get_mut(c) {
                            *row = Some(rows);
                        }
                    }
                    rows = rows.saturating_add(1);
                    bridges.extend(chain.windows(2).filter(|w| cell(w[0]) && cell(w[1])).map(|w| [segs[w[0]].bbox[0], segs[w[1]].bbox[0]]));
                    for &n in &over_gap {
                        if let Some(b) = bridged.get_mut(n) {
                            *b = true;
                        }
                    }
                }
                over_gap.clear();
                start = k;
            }
        }
        if pass == 0 && bridges.is_empty() {
            break;
        }
    }
    (row_of, bridged)
}

/// `blocks` with every segment that is a cell of a table row (`row_cell`) as a block of its own,
/// and the segments between two cells as one; each block's box is that of its segments.
fn split_at_cells(segs: &[Seg], blocks: Vec<(Vec<usize>, [f32; 4])>, row_cell: &[bool]) -> Vec<(Vec<usize>, [f32; 4])> {
    let boxed = |members: Vec<usize>| {
        let bb = members.iter().skip(1).fold(members.first().map_or([0.0; 4], |&m| segs[m].bbox), |mut bb, &m| {
            union(&mut bb, &segs[m].bbox);
            bb
        });
        (members, bb)
    };
    let mut split: Vec<(Vec<usize>, [f32; 4])> = Vec::with_capacity(blocks.len());
    for (members, _) in blocks {
        let mut run: Vec<usize> = Vec::new();
        for m in members {
            if row_cell.get(m).copied().unwrap_or(false) {
                if !run.is_empty() {
                    split.push(boxed(std::mem::take(&mut run)));
                }
                split.push(boxed(vec![m]));
            } else {
                run.push(m);
            }
        }
        if !run.is_empty() {
            split.push(boxed(run));
        }
    }
    split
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
fn joins_line<'a>(
    segs: &'a [Seg],
    last: Option<(usize, bool, bool)>,
    si: usize,
    first: bool,
    paragraph: bool,
    has_rtl: bool,
    bridged: &[bool],
) -> Option<&'a Seg> {
    let (p, p_rtl, p_alone) = last?;
    if !first || p_rtl || has_rtl {
        return None;
    }
    let (p, s) = (segs.get(p)?, segs.get(si)?);
    let label = p_alone && p.bbox[2] - p.bbox[0] < SAME_LINE_GAP * p.h;
    let across = bridged.get(si).copied().unwrap_or(false) && same_baseline(p, s) && s.reach[0] > p.reach[1];
    ((same_line(p, s) || across) && (!paragraph || label) && p.barcode == s.barcode).then_some(p)
}
