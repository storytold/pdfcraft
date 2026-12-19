use super::device::{DIRECTION_TOLERANCE, Drawn, WORD_GAP};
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

/// A stack of upright CJK glyphs drawn one per baseline (a horizontal font placing each character
/// on its own, the way OCR text layers and some converters write vertical Chinese and Japanese)
/// reads as one vertical line when consecutive boxes overlap this much horizontally and drop no
/// more than this fraction of their height (#3712).
const VERTICAL_COLUMN_OVERLAP: f32 = 0.6;
const VERTICAL_COLUMN_DROP: f32 = 0.6;
/// How much taller or shorter a glyph may be than the one above it in a vertical column.
const VERTICAL_COLUMN_HEIGHT: f32 = 0.35;
/// How near two glyphs' centres must sit to read as one baseline, as a fraction of the taller
/// glyph's height. Two glyphs of a vertical column, one per baseline, are at least half a glyph
/// height apart even when their boxes nearly touch.
const SAME_BASELINE_CENTRE: f32 = 0.35;

/// Whether `g` is blank: its text is only whitespace (U+3000 and other spaces). A blank has no
/// shape to stack, so it starts no column and joins none.
fn is_blank(g: &TextGlyph) -> bool {
    g.text.trim().is_empty()
}

/// Whether `a` and `b` sit on one baseline, their centres within [`SAME_BASELINE_CENTRE`] of the
/// taller glyph's height.
fn on_one_baseline(a: &TextGlyph, b: &TextGlyph) -> bool {
    let h = (a.rect[3] - a.rect[1]).max(b.rect[3] - b.rect[1]).max(0.1);
    let cy = |g: &TextGlyph| (g.rect[1] + g.rect[3]) / 2.0;
    (cy(a) - cy(b)).abs() < h * SAME_BASELINE_CENTRE
}

/// Whether glyph `i` has a neighbour beside it on its own baseline, either the glyph before it or
/// the one after it in content order. A horizontal line's glyphs have one; a column's glyphs, one
/// per baseline, have the glyphs before and after them above or below, not beside.
fn has_beside(glyphs: &[&TextGlyph], i: usize) -> bool {
    let g = glyphs[i];
    [i.checked_sub(1), i.checked_add(1)].into_iter().flatten().filter_map(|k| glyphs.get(k)).any(|o| on_one_baseline(g, o))
}

/// Whether `lower` continues the vertical column `upper` starts: both upright CJK glyphs (kana,
/// kanji and their punctuation) of similar height, `lower`'s box overlapping `upper`'s horizontally
/// and touching it, or nearly touching, from below. A horizontal font placing one character per
/// baseline (OCR text layers and some converters write vertical text this way) makes such stacks,
/// and nothing else does (#3712). A blank joins no column (#3892 review).
pub(super) fn stacks_vertically(upper: &TextGlyph, lower: &TextGlyph) -> bool {
    let cjk = |g: &TextGlyph| g.text.chars().any(is_cjk);
    if is_blank(upper) || is_blank(lower) || !cjk(upper) || !cjk(lower) {
        return false;
    }
    let (hu, hl) = ((upper.rect[3] - upper.rect[1]).max(0.1), (lower.rect[3] - lower.rect[1]).max(0.1));
    let (wu, wl) = (upper.rect[2] - upper.rect[0], lower.rect[2] - lower.rect[0]);
    if wu <= 0.0 || wl <= 0.0 || (hu / hl - 1.0).abs() > VERTICAL_COLUMN_HEIGHT {
        return false;
    }
    let overlap = upper.rect[2].min(lower.rect[2]) - upper.rect[0].max(lower.rect[0]);
    if overlap < VERTICAL_COLUMN_OVERLAP * wu.min(wl) {
        return false;
    }
    // y grows downward: `lower`'s top is below `upper`'s bottom.
    let drop = lower.rect[1] - upper.rect[3];
    let h = hu.min(hl);
    drop <= VERTICAL_COLUMN_DROP * h && drop >= -0.5 * h
}

/// Reading-order layout. Glyphs are reordered so that `glyphs` is in reading order, lines are
/// numbered in that order, and word gaps are inferred per line.
///
/// Heuristics (documented so they can be tuned and tested; plan/architecture.md §8):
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
    if glyphs.is_empty() {
        return Default::default();
    }
    // Steps 1 to 4 of the reading order, each one pass over the page: segments, blocks, the order
    // blocks are read in, and the glyphs emitted in that order.
    let (segs, anchor) = segments(&glyphs);
    let mut segs = without_redrawn_runs(segs, &glyphs);
    mark_barcode_rows(&mut segs);
    merge_segments(&glyphs, &mut segs);
    let blocks = build_blocks(&segs);
    let block_order = block_order(&blocks, &segs);
    let (order, line_of, space_before) = emit(&glyphs, &segs, &blocks, &block_order, anchor);
    (order.into_iter().map(|i| kept[i]).collect(), line_of, space_before)
}

/// For each glyph, the end of the vertical column of upright CJK glyphs drawn one per baseline that starts
/// at it: each stack of two or more consecutive glyphs that continues downward with the same x is one
/// vertical line, so the horizontal segments and their same-baseline merge cannot join the rows the columns
/// make across the page (#3712).
fn vertical_stacks(glyphs: &[&TextGlyph]) -> Vec<Option<usize>> {
    let n = glyphs.len();
    let mut stacks: Vec<Option<usize>> = vec![None; n];
    let mut start: Option<usize> = None;
    for i in 1..n {
        // A column glyph is alone on its baseline. If either glyph of the pair has a neighbour
        // beside it, the pair is a horizontal line's last glyph followed by the next line's first
        // glyph, which content order puts one after the other (#3892 review).
        let alone = !has_beside(glyphs, i - 1) && !has_beside(glyphs, i);
        if alone && stacks_vertically(glyphs[i - 1], glyphs[i]) {
            start.get_or_insert(i - 1);
        } else if let Some(s) = start.take()
            && i - s >= 2
        {
            stacks[s] = Some(i);
        }
    }
    if let Some(s) = start
        && n - s >= 2
    {
        stacks[s] = Some(n);
    }
    stacks
}

/// The vertical segment over the stack of glyphs `start..end`, top glyph first.
fn vertical_segment(glyphs: &[&TextGlyph], start: usize, end: usize) -> Seg {
    let mut bbox = glyphs[start].rect;
    let mut h = 0.0f32;
    let mut ink = f32::NEG_INFINITY;
    for glyph in &glyphs[start..end] {
        union(&mut bbox, &glyph.rect);
        h = h.max((glyph.rect[3] - glyph.rect[1]).max(0.1));
        ink = ink.max(ink_of(glyph));
    }
    Seg::vertical(Run { start, end }, bbox, h, ink)
}

/// Whether glyph `i` continues the last segment `s` drawn before it in content order: on its line, or
/// riding on it as a superscript, a subscript or a combining mark (see [`layout`]'s step 1).
fn continues_segment(glyphs: &[&TextGlyph], anchor: &[usize], s: &Seg, i: usize) -> bool {
    if s.vertical {
        return false;
    }
    let Some(last) = s.first.end.checked_sub(1) else { return false };
    let height = |k: usize| (glyphs[k].rect[3] - glyphs[k].rect[1]).max(0.1);
    let cy = |k: usize| (glyphs[k].rect[1] + glyphs[k].rect[3]) / 2.0;
    let g = glyphs[i].rect;
    let hi = height(i);
    // A glyph after a combining mark continues from the mark's letter, and a mark on that letter's cluster
    // stays on its line even when drawn raised or lowered by up to an em (`MARK_RISE`).
    let p = anchor.get(last).copied().unwrap_or(last);
    if rides_on_cluster(glyphs, last, p, glyphs[i]) && (cy(i) - cy(p)).abs() < height(p) * MARK_RISE {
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
}

/// Step 1: segments in content order. Every run is a range of consecutive glyphs; a vertical column is one
/// segment over its stack. Returns the segments and, for each glyph, the glyph a combining mark rides on
/// (the first glyph of its cluster), or the glyph itself.
fn segments(glyphs: &[&TextGlyph]) -> (Vec<Seg>, Vec<usize>) {
    let n = glyphs.len();
    let stacks = vertical_stacks(glyphs);
    let height = |i: usize| (glyphs[i].rect[3] - glyphs[i].rect[1]).max(0.1);
    let mut segs: Vec<Seg> = Vec::new();
    let mut anchor: Vec<usize> = (0..n).collect();
    let mut run_start_x = 0.0;
    let mut furthest_progress = 0.0;
    let mut i = 0;
    while i < n {
        if let Some(end) = stacks[i] {
            let seg = vertical_segment(glyphs, i, end);
            run_start_x = seg.bbox[0];
            furthest_progress = 0.0;
            segs.push(seg);
            i = end;
            continue;
        }
        let g = glyphs[i].rect;
        let hi = height(i);
        let cont = segs.last().is_some_and(|s| continues_segment(glyphs, &anchor, s, i));
        let reset = cont && segs.last().is_some_and(|s| restarts_run(glyphs, s.first.start, i, furthest_progress));
        if cont
            && !reset
            && let Some(s) = segs.last_mut()
        {
            attach_mark(glyphs, &mut anchor, i);
            s.first.end = i + 1;
            s.extend_box(&g, hi);
            s.ink = s.ink.max(ink_of(glyphs[i]));
            furthest_progress = furthest_progress.max((g[0] - run_start_x).abs()).max((g[2] - run_start_x).abs());
        } else {
            segs.push(Seg::new(Run { start: i, end: i + 1 }, g, hi, ink_of(glyphs[i])));
            run_start_x = g[0];
            furthest_progress = 0.0;
        }
        i += 1;
    }
    (segs, anchor)
}

/// Step 1b: a run that redraws an earlier run at the same place (doubled or shadowed text) is dropped, as
/// a doubled glyph is above. Runs are keyed by a fingerprint of their glyph texts and a grid cell a fifth
/// of a line high. A key leads to the latest retained run with it, and `older[k]` links each retained run
/// to the previous one with the same key, so the earlier candidates are checked newest first, up to
/// [`REDRAW_CANDIDATES`].
fn without_redrawn_runs(mut segs: Vec<Seg>, glyphs: &[&TextGlyph]) -> Vec<Seg> {
    let candidates = segs.iter().filter(|s| s.first.len() >= 2).count();
    let mut latest: HashMap<(u64, i32, i32), usize> = HashMap::with_capacity(candidates);
    let mut older = vec![NONE; segs.len()];
    let mut kept = 0;
    for i in 0..segs.len() {
        let run = segs[i].first;
        if run.len() >= 2 {
            let tol = 0.2 * segs[i].h;
            let (cx, cy) = ((glyphs[run.start].rect[0] / tol).floor() as i32, (glyphs[run.start].rect[1] / tol).floor() as i32);
            let fp = fingerprint(glyphs, run);
            if redrawn(&segs, glyphs, &latest, &older, (fp, cx, cy), run) {
                continue;
            }
            older[kept] = latest.insert((fp, cx, cy), kept).unwrap_or(NONE);
        }
        segs.swap(kept, i);
        kept += 1;
    }
    segs.truncate(kept);
    segs
}

/// Whether `run`, in the grid cell `key`, redraws a run kept earlier in that cell or one of the eight
/// around it. The candidates of each key are checked newest first, up to [`REDRAW_CANDIDATES`] in all.
fn redrawn(segs: &[Seg], glyphs: &[&TextGlyph], latest: &HashMap<(u64, i32, i32), usize>, older: &[usize], key: (u64, i32, i32), run: Run) -> bool {
    let (fp, cx, cy) = key;
    let mut checks = REDRAW_CANDIDATES;
    (-1..=1i32).any(|dx| {
        (-1..=1i32).any(|dy| {
            let mut link = latest.get(&(fp, cx.saturating_add(dx), cy.saturating_add(dy))).copied();
            while let Some(k) = link {
                let Some(prev) = segs.get(k) else { break };
                if checks == 0 {
                    return false;
                }
                checks -= 1;
                if redraws(glyphs, prev.first, run) {
                    return true;
                }
                link = older.get(k).copied().filter(|&o| o != NONE);
            }
            false
        })
    })
}

/// Merge same-baseline segments that nearly touch, and a padded cell with the next of its row, then attach
/// any remaining superscript or subscript segments to the closest host line segment they sit on, until
/// neither joins anything.
fn merge_segments(glyphs: &[&TextGlyph], segs: &mut Vec<Seg>) {
    let mut merged = true;
    while merged {
        merged = merge_touching(segs);
        if !merged {
            merged = attach_scripts(glyphs, segs);
        }
    }
}

/// Merge one pair of same-baseline segments that nearly touch, or a padded table cell with the next cell of
/// its row. Returns whether a pair merged.
fn merge_touching(segs: &mut Vec<Seg>) -> bool {
    for a in 0..segs.len() {
        for b in 0..segs.len() {
            if a == b {
                continue;
            }
            let (sa, sb) = (&segs[a], &segs[b]);
            if sa.vertical || sb.vertical {
                continue;
            }
            let h = sa.h.min(sb.h);
            let gap = (sb.bbox[0] - sa.bbox[2]).max(sa.bbox[0] - sb.bbox[2]);
            let joined = (gap < h * 1.2 || sa.padded_towards(sb, h)) && sa.barcode == sb.barcode;
            if (sa.cy() - sb.cy()).abs() < h * 0.3 && (sa.h / sb.h - 1.0).abs() < 0.35 && joined {
                let sb = segs.remove(b);
                let a = if b < a { a - 1 } else { a };
                segs[a].merge(sb);
                return true;
            }
        }
    }
    false
}

/// Attach the remaining superscript and subscript segments to the closest host line segment they sit on.
/// Returns whether one attached.
fn attach_scripts(glyphs: &[&TextGlyph], segs: &mut Vec<Seg>) -> bool {
    let mut merged = false;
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
                    // Last, as it scans the host's glyphs: only pairs that pass the geometry checks pay for it.
                    && sa.covered(glyphs, sb.bbox[0], sb.bbox[2]) <= (sb.bbox[2] - sb.bbox[0]) * 0.5
            })
            .min_by(|&a1, &a2| (segs[a1].cy() - sb.cy()).abs().total_cmp(&(segs[a2].cy() - sb.cy()).abs()));
        if let Some(a) = best_host {
            let sb = segs.remove(b);
            let a = if b < a { a - 1 } else { a };
            segs[a].attach(sb);
            merged = true;
        } else {
            b += 1;
        }
    }
    merged
}

/// A block: its segments in reading order within the block, and its box.
type Block = (Vec<usize>, [f32; 4]);

/// Step 2: blocks: segments stacked with line-sized gaps and overlapping horizontally.
fn build_blocks(segs: &[Seg]) -> Vec<Block> {
    let mut by_top: Vec<usize> = (0..segs.len()).collect();
    by_top.sort_by(|a, b| segs[*a].bbox[1].total_cmp(&segs[*b].bbox[1]));
    let mut blocks: Vec<Block> = Vec::new();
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

/// Whether a block with box `lb` sits to the left of one with box `cb`, sharing at least half the height of
/// the shorter one: it reads first.
fn beside_left(cb: &[f32; 4], lb: &[f32; 4]) -> bool {
    let v = lb[3].min(cb[3]) - lb[1].max(cb[1]);
    lb[2] <= cb[0] + 1.0 && v > 0.5 * (lb[3] - lb[1]).min(cb[3] - cb[1])
}

/// The box of a block's first line. Every block is created with one segment, so the block's own box is a
/// fallback that is never used.
fn first_line(blocks: &[Block], segs: &[Seg], b: usize) -> [f32; 4] {
    blocks[b].0.first().and_then(|&s| segs.get(s)).map_or(blocks[b].1, |s| s.bbox)
}

/// Whether block `b` is one vertical column of upright CJK glyphs (#3712).
fn is_column(blocks: &[Block], segs: &[Seg], b: usize) -> bool {
    blocks[b].0.len() == 1 && blocks[b].0.first().is_some_and(|&s| segs.get(s).is_some_and(|s| s.vertical))
}

/// The block a walk starts from: the topmost remaining block, or the rightmost column of the group of
/// vertical columns that starts at that height (#3712).
fn top_block(blocks: &[Block], segs: &[Seg], remaining: &[usize]) -> Option<usize> {
    let top = remaining.iter().copied().min_by(|a, b| blocks[*a].1[1].total_cmp(&blocks[*b].1[1]))?;
    if !is_column(blocks, segs, top) {
        return Some(top);
    }
    let top_of = blocks[top].1[1];
    remaining
        .iter()
        .copied()
        .filter(|c| is_column(blocks, segs, *c) && (blocks[*c].1[1] - top_of).abs() <= 1.0)
        .max_by(|a, b| blocks[*a].1[0].total_cmp(&blocks[*b].1[0]))
        .or(Some(top))
}

/// The remaining block beside `cb` on its left, rightmost first: the next column when walking a group of
/// vertical columns right to left (#3712).
fn column_left_of(blocks: &[Block], cb: &[f32; 4], remaining: &[usize]) -> Option<usize> {
    remaining.iter().copied().filter(|c| beside_left(cb, &blocks[*c].1)).max_by(|a, b| blocks[*a].1[0].total_cmp(&blocks[*b].1[0]))
}

/// The remaining block beside `cb` on its left, nearest first, or `fallback` when none is left.
fn beside_left_nearest(blocks: &[Block], cb: &[f32; 4], remaining: &[usize], fallback: usize) -> usize {
    remaining
        .iter()
        .copied()
        .filter(|c| beside_left(cb, &blocks[*c].1))
        .min_by(|a, b| blocks[*a].1[0].total_cmp(&blocks[*b].1[0]))
        .unwrap_or(fallback)
}

/// The block that continues the column of `prev`, the block read last: the nearest remaining block below it
/// that overlaps it horizontally comes next, when the gap above it is at most two and a half heights of the
/// last line read (a footer, a footnote or a caption under a figure is further) and no other unread block
/// sits above it in its own horizontal span (the rest of a column above a full-width heading or footnote),
/// is beside it on its left, or shares its first line (a table or form row, which reads across, even with
/// labels and values in different sizes or on shifted baselines) (see [`layout`]'s step 3).
fn next_in_column(blocks: &[Block], segs: &[Seg], prev: Option<usize>, remaining: &[usize]) -> Option<usize> {
    let prev = prev?;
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
    let cl = first_line(blocks, segs, c);
    let blocked = remaining.iter().copied().any(|r| {
        if r == c {
            return false;
        }
        let rb = blocks[r].1;
        let rl = first_line(blocks, segs, r);
        let shared = rl[3].min(cl[3]) - rl[1].max(cl[1]);
        let row = shared > 0.3 * (rl[3] - rl[1]).max(cl[3] - cl[1]);
        (rb[1] < cb[1] && rb[2].min(cb[2]) > rb[0].max(cb[0])) || beside_left(&cb, &rb) || row
    });
    (!blocked).then_some(c)
}

/// Step 3: the order the blocks are read in. A barcode drawn with a font is a picture, not text to read: it
/// comes after the page's text and does not hold up the column beside it.
fn block_order(blocks: &[Block], segs: &[Seg]) -> Vec<usize> {
    let (mut remaining, barcodes): (Vec<usize>, Vec<usize>) =
        (0..blocks.len()).partition(|&b| blocks[b].0.first().and_then(|&s| segs.get(s)).is_none_or(|s| !s.barcode));
    let mut order: Vec<usize> = Vec::with_capacity(blocks.len());
    // While walking a group of vertical columns right to left, the next column is chosen from the one just
    // taken, not from the top of the page again (#3712).
    let mut focus: Option<usize> = None;
    while !remaining.is_empty() {
        // A focused column has already been taken, so it only anchors the next pick: the column nearest on
        // its left that shares vertical space with it. When no column is left of it, its group has ended and
        // selection resumes from the remaining blocks; taking the finished column again would leave
        // `remaining` unchanged, so it would be pushed into `order` forever.
        let next = focus.and_then(|f| column_left_of(blocks, &blocks[f].1, &remaining));
        let continuing = next.is_some();
        let Some(top) = next.or_else(|| top_block(blocks, segs, &remaining)) else { break };
        let tb = blocks[top].1;
        let vertical_top = is_column(blocks, segs, top);
        // The first column of a vertical group is taken as it is (its rightmost); then each next one is its
        // nearest column on the left (#3712). Any other block goes on past a paragraph gap (#3658) (see
        // [`next_in_column`]).
        let pick = if continuing || vertical_top {
            top
        } else {
            next_in_column(blocks, segs, order.last().copied(), &remaining).unwrap_or_else(|| beside_left_nearest(blocks, &tb, &remaining, top))
        };
        remaining.retain(|r| *r != pick);
        order.push(pick);
        // A column anchors the next pick whether or not it continued a walk, so a column that starts lower
        // than the ones to its right is still read in its turn, not after them.
        focus = vertical_top.then_some(pick);
    }
    order.extend(barcodes);
    order
}

/// The typical letter gap of the segment in `sc`: a third of the way up the gaps between its glyphs, which
/// handles tracking. Long runs of repeated punctuation belong to leaders, not letter tracking: a TOC leader
/// must not raise the threshold above the word gaps in its title (#3086).
fn typical_gap(glyphs: &[&TextGlyph], sc: &mut Scratch) -> f32 {
    let (placed, cluster_gap) = (&sc.placed, &sc.cluster_gap);
    sc.gaps.clear();
    sc.gaps.extend(placed.windows(2).enumerate().filter_map(|(w, pair)| {
        let &[p, c] = pair else { return None };
        let gap = (*cluster_gap.get(w + 1)?)?;
        let (p, c) = (glyphs.get(p)?, glyphs.get(c)?);
        if p.text == c.text && p.text.chars().all(|ch| !ch.is_alphanumeric() && !ch.is_whitespace()) {
            // Keep short tracked punctuation, including an ellipsis with a final period.
            // Treat five or more matching glyphs as a leader. Three neighbours on each
            // side suffice to classify this pair, bounding work even on long runs.
            let same = |&&i: &&usize| glyphs.get(i).is_some_and(|g| g.text == p.text);
            let before = placed.get(..w).unwrap_or_default().iter().rev().take(3).take_while(same).count();
            let after = placed.get(w.saturating_add(2)..).unwrap_or_default().iter().take(3).take_while(same).count();
            if before + after >= 3 {
                return None;
            }
        }
        Some(gap)
    }));
    sc.gaps.sort_by(f32::total_cmp);
    sc.gaps.get(sc.gaps.len() / 3).copied().unwrap_or(0.0).max(0.0)
}

/// Mark, for each glyph of the segment in `sc`, whether a word gap comes before it: by position on the line,
/// not drawing order (#1062).
fn mark_word_gaps(glyphs: &[&TextGlyph], sc: &Scratch, spaces: &mut Vec<bool>, h: f32, typical: f32, threshold: f32) {
    // The text of the cluster that glyph `i` belongs to: its base's.
    let cluster_text = |i: usize| sc.anchor.get(i).and_then(|&a| glyphs.get(a)).map_or("", |g| g.text.as_str());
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
}

/// Step 4: emit each segment in block order. Its glyphs are placed here, into scratch that every segment
/// reuses, and appended straight to the output. Blocks and their order use only segment boxes, so placement
/// can wait until now.
fn emit(glyphs: &[&TextGlyph], segs: &[Seg], blocks: &[Block], block_order: &[usize], anchor: Vec<usize>) -> (Vec<usize>, Vec<u32>, Vec<bool>) {
    let height = |i: usize| (glyphs[i].rect[3] - glyphs[i].rect[1]).max(0.1);
    let mut order: Vec<usize> = Vec::with_capacity(glyphs.len());
    let mut line_of: Vec<u32> = Vec::with_capacity(glyphs.len());
    let mut space_before: Vec<bool> = Vec::with_capacity(glyphs.len());
    let mut line = 0u32;
    let mut sc = Scratch { anchor, ..Default::default() };
    // `spaces[w]`: a word gap left of the w-th glyph of the segment, by position on the line, not by drawing
    // order (#1062). Reused by every segment.
    let mut spaces: Vec<bool> = Vec::new();
    // The segment emitted last, whether it had right-to-left text, and whether its block is that one line.
    let mut last: Option<(usize, bool, bool)> = None;
    for &b in block_order {
        for (k, &si) in blocks[b].0.iter().enumerate() {
            place_glyphs(glyphs, &height, &segs[si], &mut sc);
            let h = segs[si].h;
            measure_cluster_gaps(glyphs, &mut sc);
            let typical = typical_gap(glyphs, &mut sc);
            let threshold = (typical + h * WORD_GAP).max(h * WORD_GAP);
            mark_word_gaps(glyphs, &sc, &mut spaces, h, typical, threshold);
            // Right-to-left spans are reversed (visual → logical) with their gaps, and only then is a second
            // copy made.
            let has_rtl = sc.placed.iter().any(|&i| glyphs[i].text.chars().any(is_rtl));
            if has_rtl {
                sc.logical.clear();
                sc.logical.extend_from_slice(&sc.placed);
                reverse_rtl(glyphs, &sc.anchor, &mut sc.logical, &mut spaces);
            }
            let idx: &[usize] = if has_rtl { &sc.logical } else { &sc.placed };
            let joined = joins_line(segs, last, si, k == 0, blocks[b].0.len() > 1, has_rtl);
            let start = order.len();
            order.extend_from_slice(idx);
            // `spaces[0]` stays false: the first glyph of a segment never takes a space, unless it joins a line.
            space_before.extend(spaces.iter().take(idx.len()));
            space_before.resize(order.len(), false);
            line = put_on_line(&mut line_of, &mut space_before, start..order.len(), line, &segs[si], joined);
            last = Some((si, has_rtl, blocks[b].0.len() == 1));
        }
    }
    (order, line_of, space_before)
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
    (same_line(p, s) && (!paragraph || label) && p.barcode == s.barcode).then_some(p)
}
