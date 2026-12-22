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

/// Bullets and dashes that open a list item, with the Symbol and Wingdings bullets Word writes (U+F0B7, U+F0A7). The
/// exporters count the same characters, and take a dash or a middle dot only when it opens its line; the first marker of a
/// list opens its line too ([`list_item_rows`]).
const LIST_BULLETS: [char; 16] = ['•', '◦', '▪', '‣', '⁃', '●', '○', '■', '□', '\u{F0B7}', '\u{F0A7}', '-', '\u{2013}', '\u{2014}', '·', '*'];

/// Whether `text`, the whole of a segment, is a list marker: a bullet or a dash; a number of one or two digits, or a
/// dotted number of such numbers such as `2.3`, bare, followed by `.` or `)`, or in parentheses; or one letter or a
/// roman numeral from `i` to `xxxix` in one case, followed by `.` or `)` or in parentheses, so a single initial with a
/// stop such as `J.` is one. A bare letter, a number of three digits or more such as an area code in brackets, a word, a
/// name, initials of two or more letters or an address line is not one. The editor and the exporters count list markers
/// the same way at the start of a line, where they want the `.` or `)` after a number too, since a bare number there can
/// start prose; here the marker is a segment of its own.
pub(super) fn is_list_marker(text: &str) -> bool {
    let t = text.trim();
    let mut chars = t.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && LIST_BULLETS.contains(&c)
    {
        return true;
    }
    let core = t.strip_prefix('(').and_then(|r| r.strip_suffix(')')).or_else(|| t.strip_suffix(['.', ')'])).unwrap_or(t);
    let number = |group: &str| (1..=2).contains(&group.len()) && group.bytes().all(|b| b.is_ascii_digit());
    let mut letters = core.chars();
    let one_letter = matches!((letters.next(), letters.next()), (Some(c), None) if c.is_alphabetic());
    let lower = core.to_ascii_lowercase();
    let tens = lower.bytes().take_while(|&b| b == b'x').count();
    let roman = (core == lower || core == core.to_ascii_uppercase())
        && tens <= 3
        && lower
            .get(tens..)
            .is_some_and(|units| ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix"].contains(&units) || (units.is_empty() && tens > 0));
    (core.split('.').count() <= 3 && core.split('.').all(number)) || (core.len() < t.len() && (one_letter || roman))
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
///    is a table cell padded with spaces with the next cell of its row (`PADDED_FIELD`).
/// 2. *Blocks:* segments stacked with line-sized gaps and overlapping horizontally. In a list item's
///    first row ([`list_item_rows`]) the marker, its text and the row's further cells each start a
///    block of its own, and nothing joins the marker's block (#9144). An item's lines run down to
///    the next item's row: no line joins a block across a list item's row.
/// 3. *Block order:* repeatedly take the top-most remaining block, preferring a block to its left
///    that overlaps it vertically (so columns read left, then right). A list item's row is read
///    across, marker, text and cells, then the item's own lines (under its marker or text, above the
///    next item's marker), and then comes the next item of its list. A column goes on first (#3658):
///    the nearest block below the last one, overlapping it horizontally and at most 2.5 heights of
///    its last line below it, comes next, unless an unread block sits above it in its own span, sits
///    beside it on its left, or shares its first line (the first lines overlap by at least 30% of the
///    taller one: a table or form row, which reads across, even with labels and values in different
///    sizes or on shifted baselines; a list item's row beside it does not count, as it is read with
///    its list). An unread list item, with what is above it, comes before what is below its marker.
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

/// The first rows of list items ([`list_item_rows`]).
struct ListRows {
    /// For a list item's marker, the segment its text starts with.
    text_of: Vec<Option<usize>>,
    /// Whether a segment is in a list item's first row: its marker, the start of its text or a further cell. Each starts a
    /// block of its own.
    in_row: Vec<bool>,
    /// For a list item's marker, the marker of the next item of its list, stacked under it.
    next_item: Vec<Option<usize>>,
    /// For the start of a list item's text and for each further cell of its row, the item's marker.
    marker_of: Vec<Option<usize>>,
    /// For the start of a list item's text and each further cell of its row, the next cell of the row.
    next_cell: Vec<Option<usize>>,
    /// The left edge of each segment, and for a list item's marker that of its column: the left-most of the markers that end
    /// at its right edge.
    left: Vec<f32>,
}

/// The first rows of list items. An item's marker ([`is_list_marker`]) is followed by its text, the nearest segment
/// continuing the marker's baseline to its right ([`same_line`]), as [`joins_line`] takes a label. A marker starts a list
/// when it opens its line (no segment with visible glyphs on its baseline starts left of it, as the exporters require of
/// a dash) and its text is a line, at least [`SAME_LINE_GAP`] heights wide, as the sentence after a paragraph number's
/// tab is (#9144), not a short cell. The markers stacked with it in its column, line under line as the block rule stacks
/// lines, are items of the same list whatever their text's width: a list treats its items alike. They need not open their
/// line: stacked under or over a marker that does, they stand at their column's edge, and what is left of them on the line
/// is another column. A row whose text is a short cell is a table's row: its further cells, each the next segment
/// continuing the line and also short, are read with it.
fn list_item_rows(segs: &[Seg], glyphs: &[&TextGlyph]) -> ListRows {
    let n = segs.len();
    // Segments on one baseline are next to each other by baseline, so each is compared only with those less than a
    // fifth of its height away.
    let baseline = |s: &Seg| s.bbox[3] - 0.2 * s.h;
    let mut by_baseline: Vec<usize> = (0..n).collect();
    by_baseline.sort_by(|a, b| baseline(&segs[*a]).total_cmp(&baseline(&segs[*b])));
    // The nearest segment continuing each segment's line; whether each segment with one is a marker; and whether it
    // opens its line.
    let mut next_on_line = vec![None; n];
    let mut marker = vec![false; n];
    let mut opens = vec![false; n];
    for (k, &si) in by_baseline.iter().enumerate() {
        let s = &segs[si];
        let near = |j: usize| by_baseline.get(j).is_some_and(|&sj| (baseline(&segs[sj]) - baseline(s)).abs() < 0.2 * s.h);
        let line = || (k + 1..).take_while(|&j| near(j)).chain((0..k).rev().take_while(|&j| near(j))).map(|j| by_baseline[j]);
        next_on_line[si] = line().filter(|&v| same_line(s, &segs[v])).min_by(|&a, &b| segs[a].bbox[0].total_cmp(&segs[b].bbox[0]));
        marker[si] = next_on_line[si].is_some() && is_list_marker(&s.text(glyphs));
        opens[si] = marker[si] && !line().any(|j| segs[j].ink.is_finite() && segs[j].bbox[0] < s.bbox[0]);
    }
    let mut rows = ListRows {
        text_of: vec![None; n],
        in_row: vec![false; n],
        next_item: vec![None; n],
        marker_of: vec![None; n],
        next_cell: vec![None; n],
        left: segs.iter().map(|s| s.bbox[0]).collect(),
    };
    let wide = |v: usize| segs[v].bbox[2] - segs[v].bbox[0] >= SAME_LINE_GAP * segs[v].h;
    let mut queue: Vec<usize> = (0..n).filter(|&m| opens[m] && next_on_line[m].is_some_and(wide)).collect();
    for &m in &queue {
        rows.text_of[m] = next_on_line[m];
    }
    // The markers by top, for the ones stacked with a list's marker.
    let mut markers: Vec<usize> = (0..n).filter(|&m| marker[m]).collect();
    markers.sort_by(|a, b| segs[*a].bbox[1].total_cmp(&segs[*b].bbox[1]));
    while let Some(m) = queue.pop() {
        let sm = &segs[m];
        // Heights differ by less than 60%, so a stacked marker's top is within four heights of this one's.
        let from = markers.partition_point(|&c| segs[c].bbox[1] < sm.bbox[1] - 4.0 * sm.h);
        let to = markers.partition_point(|&c| segs[c].bbox[1] <= sm.bbox[3] + 4.0 * sm.h);
        for &c in markers.get(from..to).unwrap_or_default() {
            let sc = &segs[c];
            let below = sc.bbox[1] > sm.bbox[1];
            if c == m || !(if below { stacked(sm, sc) } else { stacked(sc, sm) }) {
                continue;
            }
            if below && rows.next_item[m].is_none_or(|k| sc.bbox[1] < segs[k].bbox[1]) {
                rows.next_item[m] = Some(c);
            }
            if rows.text_of[c].is_none() {
                rows.text_of[c] = next_on_line[c];
                queue.push(c);
            }
        }
    }
    // Numerals set flush right start apart, and a line back at the left edge of the widest one can stand clear of a narrower
    // one above it: list items' markers that end at one edge, within a fifth of their height, are one column.
    let mut items: Vec<usize> = (0..n).filter(|&m| rows.text_of[m].is_some()).collect();
    items.sort_by(|a, b| segs[*a].bbox[2].total_cmp(&segs[*b].bbox[2]));
    for flush in items.chunk_by(|&a, &b| segs[b].bbox[2] - segs[a].bbox[2] < 0.2 * segs[a].h) {
        let left = flush.iter().map(|&m| segs[m].bbox[0]).fold(f32::INFINITY, f32::min);
        for &m in flush {
            rows.left[m] = left;
        }
    }
    for m in 0..n {
        let Some(v) = rows.text_of[m] else { continue };
        rows.in_row[m] = true;
        rows.in_row[v] = true;
        rows.marker_of[v] = Some(m);
    }
    for m in 0..n {
        let Some(mut cell) = rows.text_of[m].filter(|&v| !wide(v)) else { continue };
        while let Some(next) = next_on_line[cell].filter(|&x| !wide(x) && !rows.in_row[x] && segs[x].bbox[0] > segs[cell].bbox[0]) {
            rows.next_cell[cell] = Some(next);
            rows.in_row[next] = true;
            rows.marker_of[next] = Some(m);
            cell = next;
        }
    }
    rows
}

/// Whether the block rule would put segment `lower` under `upper`: less than 1.1 heights apart, overlapping horizontally
/// by 30% of the narrower, of nearly one height.
fn stacked(upper: &Seg, lower: &Seg) -> bool {
    under_block(upper, &upper.bbox, lower, lower.bbox[0])
}

/// [`stacked`] under a block spanning `bb` whose last line is `last`, as the block rule joins a line to a block, for a
/// segment `lower` taken from the left edge `left`: the gap and the heights are the last line's, the overlap is across the
/// whole block.
fn under_block(last: &Seg, bb: &[f32; 4], lower: &Seg, left: f32) -> bool {
    let vgap = lower.bbox[1] - last.bbox[3];
    vgap > -last.h * 0.5 && vgap < last.h.max(lower.h) * 1.1 && in_column(lower, left, bb) && (last.h / lower.h - 1.0).abs() < 0.6
}

/// Whether `seg`, taken from the left edge `left`, overlaps the box `bb` horizontally by 30% of the narrower of the two.
fn in_column(seg: &Seg, left: f32, bb: &[f32; 4]) -> bool {
    let overlap = seg.bbox[2].min(bb[2]) - left.max(bb[0]);
    let minw = (seg.bbox[2] - seg.bbox[0]).min(bb[2] - bb[0]).max(1.0);
    overlap > minw * 0.3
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
                            // Last, as it scans the host's glyphs: only pairs that pass the geometry checks pay for it.
                            && sa.covered(&glyphs, sb.bbox[0], sb.bbox[2]) <= (sb.bbox[2] - sb.bbox[0]) * 0.5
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
        }
    }

    // 2. Blocks.
    let mut by_top: Vec<usize> = (0..segs.len()).collect();
    by_top.sort_by(|a, b| segs[*a].bbox[1].total_cmp(&segs[*b].bbox[1]));
    let rtl_segments: Vec<bool> = segs.iter().map(|segment| segment.has_rtl(&glyphs)).collect();
    let rows = list_item_rows(&segs, &glyphs);
    let (row_value, in_row) = (&rows.text_of, &rows.in_row);
    // The segments of list items' first rows by top, and whether one of them is under the block spanning `bb` whose last
    // line is `last`, as a line joins that block, with `lower` starting lower than it in its column.
    let mut row_segs: Vec<usize> = (0..segs.len()).filter(|&i| in_row[i]).collect();
    row_segs.sort_by(|a, b| segs[*a].bbox[1].total_cmp(&segs[*b].bbox[1]));
    let across_row = |last: &Seg, bb: &[f32; 4], lower: &Seg| {
        let from = row_segs.partition_point(|&x| segs[x].bbox[1] <= last.bbox[1]);
        let to = row_segs.partition_point(|&x| segs[x].bbox[1] < lower.bbox[1]);
        let between = |&x: &usize| under_block(last, bb, &segs[x], rows.left[x]) && in_column(&segs[x], rows.left[x], &lower.bbox);
        row_segs.get(from..to).unwrap_or_default().iter().any(between)
    };
    let mut blocks: Vec<(Vec<usize>, [f32; 4])> = Vec::new();
    // The block each segment is in.
    let mut block_of = vec![0; segs.len()];
    for si in by_top {
        let s = &segs[si];
        // A list item's first row starts blocks of its own, one for the marker and one for its text, as a list item opens
        // a block of its own in text editing (#2564): joined to the block above, the marker came out with the text above
        // it and its sentence only after that whole block (#9144).
        let target = (!in_row[si])
            .then(|| {
                blocks.iter().position(|(members, bb)| {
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
                // Nothing joins a marker's block: the line under it is its text's continuation, set back at the
                // marker's edge, or a blank line, and read in the marker's block it would come between the marker
                // and its text.
                && row_value[m].is_none()
                // Nor does a line join a block across a list item's row, as lines set solid can: under that row it is
                // that item's line, and read in the block above it would come before the item.
                && !across_row(last, bb, s)
                })
            })
            .flatten();
        match target {
            Some(b) => {
                blocks[b].0.push(si);
                let bb = s.bbox;
                union(&mut blocks[b].1, &bb);
                block_of[si] = b;
            }
            None => {
                block_of[si] = blocks.len();
                blocks.push((vec![si], s.bbox));
            }
        }
    }
    // A list item's own lines: the blocks whose first line starts lower than its marker and higher than the next item's, in
    // the column of its marker or of its text. Blocks are made in order of their first line's top.
    let mut item_of_line: Vec<Option<usize>> = vec![None; blocks.len()];
    let first_top = |(members, bb): &(Vec<usize>, [f32; 4])| members.first().map_or(bb[1], |&f| segs[f].bbox[1]);
    for m in 0..segs.len() {
        let Some(k) = rows.next_item[m] else { continue };
        let from = blocks.partition_point(|b| first_top(b) <= segs[m].bbox[1]);
        let to = blocks.partition_point(|b| first_top(b) < segs[k].bbox[1]);
        for b in from..to {
            let Some(&f) = blocks[b].0.first() else { continue };
            let under = |r: usize| in_column(&segs[r], rows.left[r], &segs[f].bbox);
            if item_of_line[b].is_none() && !in_row[f] && (under(m) || row_value[m].is_some_and(under)) {
                item_of_line[b] = Some(m);
            }
        }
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
    // A value's continuation can extend underneath its label, so the whole block no longer
    // appears to the label's right. Prefer that lone label only when the existing LTR line-join
    // rule pairs it with the multiline block's first line; other column precedence is unchanged.
    let labels_first_line = |label: usize, value: usize| {
        let Some((&label_line, rest)) = blocks[label].0.split_first() else { return false };
        let Some(&value_line) = blocks[value].0.first() else { return false };
        rest.is_empty()
            && row_value[label_line].is_some()
            && blocks[value].0.len() > 1
            && joins_line(&segs, Some((label_line, rtl_segments[label_line], true)), value_line, true, true, rtl_segments[value_line]).is_some()
    };
    // What is read before block `b`: while a list item is unread whose text is `b`, or whose marker is above `b` in its column,
    // the top-most unread block above `b`. A line back at the left edge of the numerals can stand clear of the marker itself,
    // the widest numeral is left of the ones above it, and a text's block can reach back under its marker with the lines
    // below it.
    let before = |remaining: &[usize], b: usize| {
        let bb = blocks[b].1;
        let mut item_waits = false;
        let first = remaining
            .iter()
            .copied()
            .filter(|&r| {
                let rb = blocks[r].1;
                let item = blocks[r].0.first().and_then(|&m| row_value[m].map(|v| (rows.left[m], block_of[v])));
                let left = item.map_or(rb[0], |(left, _)| left);
                let above = rb[1] < bb[1] && rb[2].min(bb[2]) > left.max(bb[0]);
                let waits = above || item.is_some_and(|(_, text)| text == b);
                item_waits |= waits && item.is_some();
                waits
            })
            .min_by(|a, b| blocks[*a].1[1].total_cmp(&blocks[*b].1[1]));
        first.filter(|_| item_waits)
    };
    while let Some(&top) = remaining.iter().min_by(|a, b| blocks[**a].1[1].total_cmp(&blocks[**b].1[1])) {
        // A column goes on past a paragraph gap (#3658): the nearest block below the one just read that overlaps it
        // horizontally comes next, if the gap above it is at most two and a half heights of the last line read (a
        // footer, a footnote or a caption under a figure is further) and no other unread block
        // - sits above it in its own horizontal span (the rest of a column above a full-width heading or footnote),
        // - is beside it on its left, or
        // - shares its first line: their first lines overlap by at least 30% of the taller one (a table or form row,
        //   which reads across, even with labels and values in different sizes or on shifted baselines; a line that
        //   only touches it, or a small superscript or footnote marker, is not a row).
        let next_in_column = block_order.last().and_then(|&prev| {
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
            let list_block = |b: usize| blocks[b].0.first().is_some_and(|&f| in_row[f]);
            let blocked = remaining.iter().any(|&r| {
                if r == c {
                    return false;
                }
                let rb = blocks[r].1;
                let rl = first_line(r);
                let shared = rl[3].min(cl[3]) - rl[1].max(cl[1]);
                // A list item's row is read with its list, so beside a column it is not a row that column reads across.
                let row = shared > 0.3 * (rl[3] - rl[1]).max(cl[3] - cl[1]) && (list_block(c) || !list_block(r));
                (rb[1] < cb[1] && rb[2].min(cb[2]) > rb[0].max(cb[0])) || beside_left(&cb, &rb) || row
            });
            (!blocked).then_some(c)
        });
        // A marker read on its own is followed by the block its text starts: the two are one row.
        let marker_text = block_order
            .last()
            .and_then(|&prev| match blocks[prev].0.as_slice() {
                [m] => row_value[*m],
                _ => None,
            })
            .map(|v| block_of[v])
            .filter(|b| remaining.contains(b));
        // A list item's text or cell read, the next cell of its row comes next, and after the row the next item of its list,
        // unless one of the item's own lines is still unread: the top one of those comes first.
        let next_item = block_order
            .last()
            .and_then(|&prev| blocks[prev].0.first())
            .and_then(|&t| {
                let m = rows.marker_of[t]?;
                rows.next_cell[t]
                    .map(|c| block_of[c])
                    .filter(|b| remaining.contains(b))
                    .or_else(|| remaining.iter().copied().filter(|&b| item_of_line[b] == Some(m)).min())
                    .or_else(|| rows.next_item[m].map(|k| block_of[k]))
            })
            .filter(|b| remaining.contains(b));
        let next = next_in_column.unwrap_or_else(|| {
            let tb = blocks[top].1;
            remaining
                .iter()
                .copied()
                .filter(|&c| beside_left(&tb, &blocks[c].1) || labels_first_line(c, top))
                .min_by(|a, b| blocks[*a].1[0].total_cmp(&blocks[*b].1[0]))
                .unwrap_or(top)
        });
        let pick = marker_text.or(next_item).or_else(|| before(&remaining, next)).unwrap_or(next);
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
            let joined = joins_line(&segs, last, si, k == 0, blocks[b].0.len() > 1, has_rtl);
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
