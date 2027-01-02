//! Text extraction (bootstrap for `pdfcraft-text`, architecture §8).
//!
//! A hayro `Device` that ignores paint and records every glyph: its Unicode value (ToUnicode →
//! encoding → glyph name fallbacks, handled by hayro) and its box in *page view space*, i.e.
//! points with the origin at the top-left of the displayed page, rotation applied, y down. The UI
//! maps view space to the screen with a single scale.
//!
//! On top of the glyph list: line grouping (baseline clustering), word gaps, plain-text output,
//! case-insensitive search and reading-order selection.

use craft_pdf::interpret::font::Glyph;
use craft_pdf::interpret::{
    BlendMode, ClipPath, Context, Device, GlyphDrawMode, Image, InterpreterCache, InterpreterSettings, InterpreterWarning, Paint, PathDrawMode,
    SoftMask, interpret_page,
};
use craft_pdf::syntax::Pdf;
use kurbo::{Affine, BezPath, Rect, Shape};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Semantic exclusions for statistics. Untagged text is retained; no layout guess is made.
#[derive(Clone, Debug, Default)]
pub struct TextFilter {
    pub tables: bool,
    pub code: bool,
    /// Exclude Figure-marked text and invisible text layers, including OCR.
    pub images: bool,
    /// Exclude `/ActualText` that marks no glyph, whose words are drawn as outlines or pictures:
    /// a page's own text, for deciding whether it still needs reading from its pixels.
    pub painted: bool,
    /// Page-local MCIDs whose structure ancestors match the selected exclusions.
    pub mcids: HashSet<i32>,
}

impl TextFilter {
    fn excludes(&self, tag: &[u8], mcid: Option<i32>) -> bool {
        (self.tables && matches!(tag, b"Table" | b"TR" | b"TH" | b"TD" | b"THead" | b"TBody" | b"TFoot"))
            || (self.code && tag == b"Code")
            || (self.images && tag == b"Figure")
            || mcid.is_some_and(|id| self.mcids.contains(&id))
    }
}

mod search;

/// Whether `(x, y)` lies in or on the convex quadrilateral `quad`, whichever way it winds. A
/// quad with a NaN corner, or no area, holds nothing.
fn quad_contains(quad: &[[f32; 2]; 4], x: f32, y: f32) -> bool {
    let (mut positive, mut negative) = (false, false);
    for (k, a) in quad.iter().enumerate() {
        let b = quad[(k + 1) % 4];
        let cross = (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]);
        positive |= cross > 0.0;
        negative |= cross < 0.0;
        if cross.is_nan() {
            return false;
        }
    }
    positive != negative
}

/// Whether glyph `b`'s text runs across glyph `a`'s lines: turned more than half a quarter turn
/// from them, either way, as a stamp set up the gutter or margin is beside upright columns.
/// Upside-down text runs along the same lines.
fn runs_across(a: &TextGlyph, b: &TextGlyph) -> bool {
    let along = a.direction[0] * b.direction[0] + a.direction[1] * b.direction[1];
    let across = a.direction[0] * b.direction[1] - a.direction[1] * b.direction[0];
    across.abs() > along.abs()
}

/// One glyph on the page.
#[derive(Clone, Debug, PartialEq)]
pub struct TextGlyph {
    /// The glyph's Unicode text: one character, or several for a ligature.
    pub text: String,
    /// Box in page view space (points, y down): [x0, y0, x1, y1]. The bounding box of `quad`.
    pub rect: [f32; 4],
    /// The glyph's em box in page view space, as it is drawn (rotated, skewed or mirrored): the
    /// start and end of its edge towards the next line, then the end and start of the opposite
    /// edge. `quad[0]` → `quad[1]` runs in the writing direction.
    pub quad: [[f32; 2]; 4],
    /// Unit vector of the writing direction in page view space (`[1, 0]`: left to right).
    pub direction: [f32; 2],
}

impl TextGlyph {
    /// Whether the glyph's centre lies above the selection's footer margin.
    /// An infinite cutoff keeps the original unfiltered text layer.
    pub fn above(&self, bottom: f32) -> bool {
        bottom == f32::INFINITY || self.rect[1].midpoint(self.rect[3]) < bottom
    }
}

/// `s` folded for case-insensitive search, one character for one character.
///
/// The dotted and dotless i of Turkish and Azerbaijani (`İ` U+0130, `ı` U+0131) and the Latin
/// `I`/`i` all fold to `i`. `str::to_lowercase` follows no locale: it turns `İ` into `i` plus a
/// combining dot (two characters) and leaves `ı` alone, so neither `İSTANBUL` nor `IRMAK` could
/// be found by typing `istanbul` or `ırmak`. Search can't know the document's language, so the
/// four are treated as one letter; this only adds matches where an `ı` or `İ` is involved.
/// Greek sigma's normal and word-final forms (`σ`/`ς`) both fold to `σ`, as does `Σ`.
pub fn fold_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'I' | 'i' | '\u{130}' | '\u{131}' => out.push('i'),
            'Σ' | 'σ' | 'ς' => out.push('σ'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// Byte ranges in `text` where `needle` occurs, with the find bar's rules ([`PageText::find_opts`]):
/// case folded unless `case_sensitive`, any run of whitespace matching one space, and with
/// `whole_words` only where no letter or digit adjoins the match. At most `limit` ranges, in order
/// and not overlapping. Find and replace matches a paragraph's text with it, so what the find bar
/// highlights is what gets replaced.
pub fn find_in_text(text: &str, needle: &str, case_sensitive: bool, whole_words: bool, limit: usize) -> Vec<std::ops::Range<usize>> {
    search::find_in_text(text, needle, case_sensitive, whole_words, limit)
}

/// `text`'s lines and runs of white space as one line, a query for [`PageText::find`]: a line
/// break is a single space, except where the page search reads none (between two Chinese or
/// Japanese characters, after a soft hyphen), where a space would stop the query matching.
pub fn query_of_lines(text: &str) -> String {
    search::query_of_lines(text)
}

/// The text of one page, in content order, with line structure.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageText {
    pub glyphs: Vec<TextGlyph>,
    /// For each glyph: its line index (lines are in reading order, top to bottom).
    pub line_of: Vec<u32>,
    /// `true` when a word break precedes the glyph on the same line.
    pub space_before: Vec<bool>,
    /// The page's content was cut at the renderer's limits (#623), so this text is incomplete:
    /// whatever the cut part drew is missing, and a search over it can miss.
    pub truncated: bool,
}

impl PageText {
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// Text of glyphs `range` with spaces and line breaks reconstructed.
    pub fn text_of(&self, range: std::ops::Range<usize>) -> String {
        self.text_above(range, f32::INFINITY)
    }

    /// Reading-order text above a horizontal cutoff in the page's top-left-origin view space.
    /// Glyph indices continue to refer to the unfiltered text layer.
    pub fn text_above(&self, range: std::ops::Range<usize>, bottom: f32) -> String {
        let mut s = String::new();
        let mut prev_line = None;
        for i in range {
            let Some(g) = self.glyphs.get(i) else { break };
            if !g.above(bottom) {
                continue;
            }
            if prev_line.is_some() {
                if prev_line != Some(self.line_of[i]) {
                    s.push('\n');
                } else if self.space_before[i] {
                    s.push(' ');
                }
            }
            s.push_str(&g.text);
            prev_line = Some(self.line_of[i]);
        }
        s
    }

    pub fn plain_text(&self) -> String {
        self.text_of(0..self.glyphs.len())
    }

    /// Case-insensitive search. Returns glyph ranges of every match (words may span line breaks,
    /// which count as a single space, or as nothing where the line runs on between two Chinese or
    /// Japanese characters or ends in a soft hyphen: there a query with a space across the break
    /// doesn't match, and one without does; a ligature matches its letters, and a word divided by a
    /// hyphen at a line end matches whole as well as with the hyphen).
    pub fn find(&self, needle: &str) -> Vec<std::ops::Range<usize>> {
        self.find_opts(needle, false, false)
    }

    /// Search with Acrobat's find options: case-sensitive, whole words only.
    pub fn find_opts(&self, needle: &str, case_sensitive: bool, whole_words: bool) -> Vec<std::ops::Range<usize>> {
        self.find_opts_limited(needle, case_sensitive, whole_words, usize::MAX)
    }

    /// Search with Acrobat's find options, returning at most `limit` glyph ranges.
    pub fn find_opts_limited(&self, needle: &str, case_sensitive: bool, whole_words: bool, limit: usize) -> Vec<std::ops::Range<usize>> {
        search::find(self, needle, case_sensitive, whole_words, limit)
    }

    /// Glyph ranges of the matches a character matcher finds in the page text (words and lines
    /// separated by one space, original case). Used for pattern search (Search & Redact).
    pub fn find_with(&self, matcher: impl Fn(&[char]) -> Vec<std::ops::Range<usize>>) -> Vec<std::ops::Range<usize>> {
        let mut chars: Vec<char> = Vec::new();
        // `None` is a word or line separator inserted between glyphs. It is not part of either
        // glyph, so a match that starts or ends on it must not take the neighbouring glyph.
        let mut owner: Vec<Option<usize>> = Vec::new();
        for (i, g) in self.glyphs.iter().enumerate() {
            let gap = self.space_before.get(i).copied().unwrap_or(false) || self.line_of.get(i) != self.line_of.get(i.saturating_sub(1));
            if i > 0 && gap && chars.last().is_some_and(|c| *c != ' ') {
                chars.push(' ');
                owner.push(None);
            }
            for c in g.text.chars() {
                chars.push(if c.is_whitespace() { ' ' } else { c });
                owner.push(Some(i));
            }
        }
        matcher(&chars)
            .into_iter()
            .filter_map(|r| {
                if r.start >= r.end || r.end > chars.len() {
                    return None;
                }
                let glyphs = owner.get(r.start..r.end)?;
                let start = glyphs.iter().find_map(|g| *g)?;
                let end = glyphs.iter().rev().find_map(|g| *g)?.checked_add(1)?;
                (start < end).then_some(start..end)
            })
            .collect()
    }

    /// Index of the first glyph whose box holds a view-space point: the text under the pointer.
    pub fn glyph_at(&self, x: f32, y: f32) -> Option<usize> {
        self.glyphs.iter().position(|g| x >= g.rect[0] && x <= g.rect[2] && y >= g.rect[1] && y <= g.rect[3])
    }

    /// Index of the glyph nearest to a view-space point (for selection anchors).
    ///
    /// A glyph whose drawn em box (`quad`) holds the point wins. Skewed or turned text has bounding
    /// boxes wider than the glyphs, so the box of the letter before overlaps this one and would
    /// otherwise be found first (#3693). Failing that, the nearest bounding box wins, vertical
    /// distance weighing more, and a tie goes to the glyph whose centre is closer. A point level
    /// with some text prefers the nearest glyph of that row, so past the end of a short table cell
    /// a longer cell in the next row does not win; but a point in the leading right beside another
    /// line, parted by a gutter (see [`Self::gutter_between`]) from the row level with it, takes
    /// that line: between two lines of one column, it is not taken by another column's line that
    /// different baselines put level. Nor is a point beside a barcode drawn with a font taken by
    /// the code's row level with it, nor by text that runs across the nearest text's lines: a
    /// stamp set up the gutter is level with every line beside it, and is no row of theirs.
    pub fn nearest(&self, x: f32, y: f32) -> Option<usize> {
        self.nearest_where(x, y, |_| true)
    }

    /// The nearest selectable glyph, using the same hit testing as [`Self::nearest`].
    pub fn nearest_above(&self, x: f32, y: f32, bottom: f32) -> Option<usize> {
        self.nearest_where(x, y, |g| g.above(bottom))
    }

    /// [`Self::nearest`], of the glyphs `keep` passes.
    fn nearest_where(&self, x: f32, y: f32, keep: impl Fn(&TextGlyph) -> bool) -> Option<usize> {
        let centre_distance = |g: &TextGlyph| {
            let (cx, cy) = (g.quad.iter().map(|q| q[0]).sum::<f32>() / 4.0, g.quad.iter().map(|q| q[1]).sum::<f32>() / 4.0);
            (cx - x).powi(2) + (cy - y).powi(2)
        };
        let inside = self
            .glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| keep(g) && quad_contains(&g.quad, x, y))
            .min_by(|a, b| centre_distance(a.1).total_cmp(&centre_distance(b.1)))
            .map(|(i, _)| i);
        if inside.is_some() {
            return inside;
        }
        let found = match self.closest(x, y, |_, g| keep(g)) {
            // Text set across the nearest text's lines has a glyph level with any height along it.
            (Some((r, _, _)), Some((i, _, _))) if self.glyphs.get(r).zip(self.glyphs.get(i)).is_some_and(|(g, n)| runs_across(n, g)) => {
                self.closest(x, y, |k, g| keep(g) && self.glyphs.get(i).is_none_or(|n| k == i || !runs_across(n, g)))
            }
            found => found,
        };
        match found {
            // The point sits in the leading right beside another line (within half its height), and
            // a gutter parts it from the row level with it: that row is another column's.
            (Some((r, _, _)), Some((i, _, _))) if r != i => {
                let (Some(g), Some(n)) = (self.glyphs.get(r), self.glyphs.get(i)) else { return Some(r) };
                let beside = (n.rect[1] - y).max(y - n.rect[3]) <= (n.rect[3] - n.rect[1]) * 0.5;
                let h = g.rect[3] - g.rect[1];
                // From the far end of the row's line, so its column's shorter lines count too.
                let toward_right = x > g.rect[2];
                let from = self.line_span(r).map_or(if toward_right { g.rect[2] } else { g.rect[0] }, |(l0, l1)| if toward_right { l0 } else { l1 });
                let reach = h * GUTTER_ROWS;
                // A barcode drawn with a font has a row at every height beside it; the point is only
                // on one of them when it is over the code.
                let off_barcode = self.line_span(r).is_some_and(|(r0, r1)| !(r0..=r1).contains(&x))
                    && self.line_of.get(r).is_some_and(|l| self.barcode_lines().contains(l));
                Some(if off_barcode || (beside && self.gutter_between(g, from, x, y - reach, y + reach, h)) { i } else { r })
            }
            (on_row, any) => on_row.or(any).map(|(i, _, _)| i),
        }
    }

    /// Of the glyphs `keep` passes, the one nearest to a view-space point in the row level with it,
    /// and the nearest in any row, vertical distance weighing more: each as (glyph, distance,
    /// centre distance), a tie going to the glyph whose centre is closer.
    fn closest(&self, x: f32, y: f32, keep: impl Fn(usize, &TextGlyph) -> bool) -> (Option<Closest>, Option<Closest>) {
        // `total_cmp` ranks NaN last, so a glyph with a broken box never wins over a real one.
        let mut on_row: Option<Closest> = None;
        let mut any: Option<Closest> = None;
        let closer = |best: Option<Closest>, d: f32, c: f32| best.is_none_or(|(_, b, bc)| d.total_cmp(&b).then(c.total_cmp(&bc)).is_lt());
        for (i, g) in self.glyphs.iter().enumerate().filter(|(i, g)| keep(*i, g)) {
            let dx = if x < g.rect[0] {
                g.rect[0] - x
            } else if x > g.rect[2] {
                x - g.rect[2]
            } else {
                0.0
            };
            let dy = if y < g.rect[1] {
                g.rect[1] - y
            } else if y > g.rect[3] {
                y - g.rect[3]
            } else {
                0.0
            };
            let (cx, cy) = (g.quad.iter().map(|q| q[0]).sum::<f32>() / 4.0, g.quad.iter().map(|q| q[1]).sum::<f32>() / 4.0);
            let c = (cx - x).powi(2) + (cy - y).powi(2);
            if dy == 0.0 && closer(on_row, dx, c) {
                on_row = Some((i, dx, c));
            }
            // Prefer the same line: vertical distance weighs more.
            let d = dx + dy * 3.0;
            if closer(any, d, c) {
                any = Some((i, d, c));
            }
        }
        (on_row, any)
    }

    /// Index of the glyph that a drag from glyph `anchor` reaches at a view-space point: the
    /// nearest one ([`Self::nearest`]), except where that is across the gutter between the
    /// anchor's column and the next column of running text and the pointer has not crossed that
    /// gutter. Then it is the nearest glyph of the anchor's column: past the end of a line, below
    /// a paragraph or beside a figure the pointer is still in its column, and in the gutter it
    /// has not left it, until it is over the next column. The next column's line is often the
    /// nearer text there, in the half of a gutter a few points wide and beside a line that falls
    /// short of it, and would otherwise take the drag across (#2387). Between the cells of a
    /// table the nearest glyph stays. Nor is the drag taken by text set up the side of the
    /// anchor's lines ([`Self::up_the_side`]), a stamp in the gutter or margin: the pointer over
    /// it is beside those lines still, and reaches the nearest glyph that runs their way.
    pub fn nearest_from(&self, anchor: usize, x: f32, y: f32) -> Option<usize> {
        self.nearest_from_above(anchor, x, y, f32::INFINITY)
    }

    /// [`Self::nearest_from`], of the selectable glyphs ([`Self::nearest_above`]).
    pub fn nearest_from_above(&self, anchor: usize, x: f32, y: f32, bottom: f32) -> Option<usize> {
        let hit = self.nearest_above(x, y, bottom)?;
        let hit = match self.glyphs.get(anchor) {
            Some(a) if self.up_the_side(a, hit) => self.nearest_where(x, y, |g| g.above(bottom) && !runs_across(a, g))?,
            _ => hit,
        };
        Some(self.kept_in_column(anchor, hit, (x, y), bottom).unwrap_or(hit))
    }

    /// Whether a drag's pointer at a view-space point, beside the line of its head glyph `hit`, is
    /// beside that line's column still: in the white after the line, or in the gutter between
    /// its column and the next column of running text ([`gutter_in`]), which it has not crossed.
    /// There the drag ends at its head. Between the columns of a table, whose cells show no such
    /// gutter, the pointer has gone on into the rows ([`Self::visual_between`]), and beside text
    /// with nothing beyond it there is no column to go into.
    pub fn beside_column(&self, hit: usize, x: f32, y: f32) -> bool {
        let Some((h, (h0, h1))) = self.glyphs.get(hit).zip(self.line_span(hit)) else { return false };
        if (h0..=h1).contains(&x) {
            return false;
        }
        let Some(height) = self.text_height_near(y, (h.rect[3] - h.rect[1]) * GUTTER_ROWS) else { return false };
        let lines = self.line_boxes(h);
        let barcodes = self.barcode_lines();
        let pieces = lines.iter().filter(|(l, _)| !barcodes.contains(l)).map(|(_, r)| Piece { x0: r[0], ink: r[2], cy: (r[1] + r[3]) / 2.0 });
        // Where the text beyond the pointer begins, on the lines around it: the next column's edge.
        let near = pieces.clone().filter(|p| (p.cy - y).abs() <= height * COLUMN_ROWS);
        let after = x > h1;
        let beyond = if after {
            near.filter(|p| p.x0 >= x).map(|p| p.x0).min_by(f32::total_cmp)
        } else {
            near.filter(|p| p.ink <= x).map(|p| p.ink).max_by(f32::total_cmp)
        };
        let Some(beyond) = beyond else { return false };
        // The line's own start is where its column's lines reach to; before the line, any column ends there.
        let (start, gap) = if after { (h0, (h1, beyond)) } else { (f32::NEG_INFINITY, (beyond, h0)) };
        let mut work = usize::MAX;
        gutter_in(pieces, start, gap, y, height, &mut work).is_some_and(|(g0, g1)| if after { x <= g1 } else { x >= g0 })
    }

    /// Whether glyph `hit` is on a line set up the side of the lines that run glyph `a`'s way: it
    /// runs across them, level with [`COLUMN_LINES`] of them or more, as a stamp up the gutter or
    /// margin is. The turned headings over a table's columns are level with a line or two.
    fn up_the_side(&self, a: &TextGlyph, hit: usize) -> bool {
        let Some(line) = self.line_at(hit).and_then(|(first, last)| self.glyphs.get(first..=last)) else { return false };
        if !line.iter().all(|g| runs_across(a, g)) {
            return false;
        }
        let (top, bottom) = line.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(y0, y1), g| (y0.min(g.rect[1]), y1.max(g.rect[3])));
        self.line_boxes(a).iter().filter(|(_, r)| (top..=bottom).contains(&((r[1] + r[3]) / 2.0))).take(COLUMN_LINES).count() >= COLUMN_LINES
    }

    /// The glyph of the anchor's column nearest to a point that has not crossed the gutter beside
    /// that column, when [`Self::nearest`] found `hit` across it (see [`Self::nearest_from`]).
    fn kept_in_column(&self, anchor: usize, hit: usize, (x, y): (f32, f32), bottom: f32) -> Option<usize> {
        let (a, h) = (self.glyphs.get(anchor)?, self.glyphs.get(hit)?);
        // Over the next column's text the drag has gone there. The space that ends a line reaches
        // into the gutter, and is not text to be over.
        if quad_contains(&h.quad, x, y) && !h.text.trim().is_empty() {
            return None;
        }
        // The hit's line lies wholly right or left of the anchor's: another column.
        let ((a0, a1), (h0, h1)) = (self.line_span(anchor)?, self.line_span(hit)?);
        let leftward = h0 >= a1;
        if !leftward && h1 > a0 {
            return None;
        }
        let (start, gap) = if leftward { (a0, (a1, h0)) } else { (h0, (h1, a0)) };
        // The gutter between them, as the layout finds it ([`gutter_in`]) from the lines around the
        // pointer or, where a figure, a formula or the end of a column leaves too few there, from
        // those around where the drag began.
        let lines = self.line_boxes(a);
        let barcodes = self.barcode_lines();
        let pieces = lines.iter().filter(|(l, _)| !barcodes.contains(l)).map(|(_, r)| Piece { x0: r[0], ink: r[2], cy: (r[1] + r[3]) / 2.0 });
        // Measured by the text around each place: a page's larger print elsewhere, or a heading the drag
        // began on, is not the measure of the columns.
        let mut work = usize::MAX;
        let places = [(y, h.rect[3] - h.rect[1]), ((a.rect[1] + a.rect[3]) / 2.0, a.rect[3] - a.rect[1])];
        let (g0, g1) = places.into_iter().find_map(|(cy, own)| {
            let height = self.text_height_near(cy, own * GUTTER_ROWS)?;
            gutter_in(pieces.clone(), start, gap, cy, height, &mut work)
        })?;
        // Past the gutter the pointer is in the next column, beside its text there too.
        let crossed = if leftward { x > g1 } else { x < g0 };
        if crossed {
            return None;
        }
        // The anchor's column: the glyphs on its side of the gutter, but for the lines that end
        // before the anchor's line starts (or start after it ends), which are a column further on.
        let middle = (g0 + g1) / 2.0;
        let spans: HashMap<u32, (f32, f32)> = lines.iter().map(|&(l, r)| (l, (r[0], r[2]))).collect();
        let in_column = |i: usize, g: &TextGlyph| {
            g.above(bottom)
                && ((g.rect[0] + g.rect[2]) / 2.0 < middle) == leftward
                && !runs_across(a, g)
                && self.line_of.get(i).and_then(|l| spans.get(l)).is_none_or(|&(l0, l1)| if leftward { l1 > a0 } else { l0 < a1 })
        };
        let (on_row, any) = self.closest(if leftward { x.min(g0) } else { x.max(g1) }, y, in_column);
        on_row.or(any).map(|(i, _, _)| i)
    }

    /// Each line's visible text, in reading order: the line and the box around its ink. Only the
    /// lines that run glyph `of`'s way: text set across them is not one of their lines.
    fn line_boxes(&self, of: &TextGlyph) -> Vec<(u32, [f32; 4])> {
        let mut lines: Vec<(u32, [f32; 4])> = Vec::new();
        for (g, &l) in self.glyphs.iter().zip(&self.line_of).filter(|(g, _)| !g.text.trim().is_empty() && !runs_across(of, g)) {
            match lines.last_mut() {
                Some((id, bb)) if *id == l => union(bb, &g.rect),
                _ => lines.push((l, g.rect)),
            }
        }
        lines
    }

    /// The height of the text around height `cy`: the median height of the visible glyphs whose
    /// centres lie within `reach` of it. A heading or a superscript is not the measure of the
    /// lines around it.
    fn text_height_near(&self, cy: f32, reach: f32) -> Option<f32> {
        let near = |g: &&TextGlyph| !g.text.trim().is_empty() && ((g.rect[1] + g.rect[3]) / 2.0 - cy).abs() <= reach;
        let mut heights: Vec<f32> = self.glyphs.iter().filter(near).map(|g| g.rect[3] - g.rect[1]).filter(|h| *h > 0.0).collect();
        heights.sort_by(f32::total_cmp);
        heights.get(heights.len() / 2).copied()
    }

    /// The word around glyph `i` as its first and last glyph (double-click): it stops at word
    /// gaps, blank glyphs and line ends.
    pub fn word_at(&self, i: usize) -> Option<(usize, usize)> {
        self.glyphs.get(i)?;
        let blank = |k: usize| self.glyphs.get(k).is_none_or(|g| g.text.trim().is_empty());
        // Glyph `k` (≥ 1) follows glyph `k - 1` with no word gap or line break between them.
        let joined = |k: usize| !self.space_before.get(k).copied().unwrap_or(true) && self.line_of.get(k - 1) == self.line_of.get(k);
        let mut first = i;
        while first > 0 && joined(first) && !blank(first - 1) {
            first -= 1;
        }
        let mut last = i;
        while joined(last + 1) && !blank(last + 1) {
            last += 1;
        }
        Some((first, last))
    }

    /// The line around glyph `i` as its first and last glyph (triple-click). A line's glyphs are
    /// consecutive.
    pub fn line_at(&self, i: usize) -> Option<(usize, usize)> {
        self.glyphs.get(i)?;
        let line = self.line_of.get(i)?;
        let same = |k: usize| self.line_of.get(k) == Some(line);
        let mut first = i;
        while first > 0 && same(first - 1) {
            first -= 1;
        }
        let mut last = i;
        while same(last + 1) {
            last += 1;
        }
        Some((first, last))
    }

    /// Merge the boxes of `range` into one rectangle per line (for highlighting).
    pub fn line_rects(&self, range: std::ops::Range<usize>) -> Vec<[f32; 4]> {
        self.merged_rects(range)
    }

    /// Highlight rectangles of the selected glyphs above the footer margin.
    pub fn line_rects_above(&self, range: std::ops::Range<usize>, bottom: f32) -> Vec<[f32; 4]> {
        if bottom == f32::INFINITY {
            return self.line_rects(range);
        }
        let indices = range.start..range.end.min(self.glyphs.len());
        self.merged_rects(indices.filter(|&i| self.glyphs[i].above(bottom)))
    }

    /// One rectangle per run of consecutive glyphs on one line, for glyph indices in ascending
    /// order (a reading-order range, or [`Self::glyphs_in`]). A run stops at a skipped glyph, so
    /// the rectangle never covers text that is not selected.
    pub fn glyph_rects(&self, glyphs: &[usize]) -> Vec<[f32; 4]> {
        self.merged_rects(glyphs.iter().copied())
    }

    fn merged_rects(&self, glyphs: impl IntoIterator<Item = usize>) -> Vec<[f32; 4]> {
        let mut out: Vec<(u32, usize, [f32; 4])> = Vec::new();
        for i in glyphs {
            let (Some(g), Some(&line)) = (self.glyphs.get(i), self.line_of.get(i)) else { break };
            match out.last_mut() {
                Some((l, last, r)) if *l == line && last.checked_add(1) == Some(i) => {
                    *last = i;
                    union(r, &g.rect);
                }
                _ => out.push((line, i, g.rect)),
            }
        }
        out.into_iter().map(|(_, _, r)| r).collect()
    }

    /// The anchor and head for [`Self::visual_between`] that take two units (words or lines, each
    /// as its first and last glyph in reading order) whole, from `unit` to `to`: the earlier
    /// unit's left end and the later one's right end, earlier meaning on a higher row, or on the
    /// same row and to the left. Reading order may have them the other way round (a drag from a
    /// right-hand cell down into a left-hand one), and a right-to-left word reads from its right
    /// end, so the ends are taken by position.
    pub fn row_ends(&self, unit: (usize, usize), to: (usize, usize)) -> (usize, usize) {
        // A unit's outer glyphs: its leftmost and rightmost, whatever its reading order.
        let outer = |(i, j): (usize, usize)| match (self.glyphs.get(i), self.glyphs.get(j)) {
            (Some(g), Some(h)) if h.rect[0] < g.rect[0] => (j, i),
            _ => (i, j),
        };
        let ((unit_left, unit_right), (to_left, to_right)) = (outer(unit), outer(to));
        let later = match (self.glyphs.get(unit_left), self.glyphs.get(to_left)) {
            (Some(a), Some(b)) => {
                let dy = (b.rect[1] + b.rect[3] - a.rect[1] - a.rect[3]) / 2.0;
                let h = (a.rect[3] - a.rect[1]).min(b.rect[3] - b.rect[1]);
                if dy.abs() > h / 2.0 { dy > 0.0 } else { b.rect[0] > a.rect[0] }
            }
            _ => to.0 > unit.0,
        };
        if later { (unit_left, to_right) } else { (unit_right, to_left) }
    }

    /// What a drag from glyph `anchor` to glyph `head` selects by visual rows, as Preview selects
    /// it, where reading order between them would not follow the rows: on one row, the row's
    /// glyphs from one end to the other, as [`Self::glyphs_in`] takes them; over several, the rest
    /// of the top row from the upper end, the rows between and the bottom row up to the lower end.
    ///
    /// A table reads column by column, so a drag across its columns would take the first column
    /// down to the drag's end and the next ones from the top, and a row whose cells came apart
    /// reads its last cells after the table. Rows are used when reading order strays above or
    /// below the rows the drag covers, or when the drag ends in another column than it started
    /// in: the two glyphs' lines don't overlap side by side, or the pointer, at `head_x` (view
    /// space) when known, ended past the end of both of them. `None` otherwise
    /// (running text, a drag down one article or table column): the reading-order range is the
    /// answer.
    pub fn visual_between(&self, anchor: usize, head: usize, head_x: Option<f32>) -> Option<Vec<usize>> {
        let (a, h) = (self.glyphs.get(anchor)?, self.glyphs.get(head)?);
        if self.line_of.get(anchor)? == self.line_of.get(head)? {
            return None;
        }
        // Rows mean nothing in vertical writing or turned text: two vertical columns at one
        // height are not a row. Right-to-left rows are still rows.
        let horizontal = |g: &TextGlyph| g.direction[1].abs() <= WORD_GAP;
        if !horizontal(a) || !horizontal(h) {
            return None;
        }
        let centre = |g: &TextGlyph| (g.rect[1] + g.rect[3]) / 2.0;
        let (upper, lower) = if centre(a) <= centre(h) { (a, h) } else { (h, a) };
        let (top, bottom) = (upper.rect[1].min(lower.rect[1]), upper.rect[3].max(lower.rect[3]));
        let range = self.glyphs.get(anchor.min(head)..=anchor.max(head))?;
        let strays = !range.iter().all(|g| (top..=bottom).contains(&centre(g)));
        // One row: each one's centre lies within the other's height.
        let within = |y: f32, g: &TextGlyph| (g.rect[1]..=g.rect[3]).contains(&y);
        let one_row = within(centre(upper), lower) && within(centre(lower), upper);
        let spans = self.line_span(anchor).zip(self.line_span(head));
        // From the anchor to where the pointer ended (or the head glyph), across a gutter no text
        // of these rows crosses: another column. Word gaps in a column, however wide a justified
        // line spreads them, are crossed by the other rows' text.
        // From the far end of the anchor's line, so its column's other lines count wherever along
        // the line the drag started.
        let to_x = head_x.unwrap_or((h.rect[0] + h.rect[2]) / 2.0);
        let a_x = (a.rect[0] + a.rect[2]) / 2.0;
        let from = spans.map_or(a_x, |((a0, a1), _)| if to_x >= a_x { a0 } else { a1 });
        let strip = self.gutter_strip(a, from, to_x, top, bottom, a.rect[3] - a.rect[1]);
        let other_column = strip.is_some();
        if !strays && (one_row || !other_column) {
            return None;
        }
        // From one column of running text into the next, reading order carries the text on (the
        // rest of one column, then the start of the next); rows would interleave the columns. One
        // row shows too little of the columns, so a drag along one looks at the rows around it.
        let lh = a.rect[3] - a.rect[1];
        let (near_top, near_bottom) = if one_row { (top - lh * GUTTER_ROWS, bottom + lh * GUTTER_ROWS) } else { (top, bottom) };
        let strip = if one_row { self.gutter_strip(a, from, to_x, near_top, near_bottom, lh) } else { strip };
        if let Some(strip) = strip
            && self.running_text_beside(strip, from.min(to_x), from.max(to_x), near_top, near_bottom)
        {
            return None;
        }
        // Rows are of the text that runs the anchor's way: a stamp set up the gutter beside them is none of theirs.
        let picked = if one_row {
            let mut row = self.glyphs_in([a.rect[0].min(h.rect[0]), top, a.rect[2].max(h.rect[2]), bottom]);
            row.retain(|&i| self.glyphs.get(i).is_some_and(|g| !runs_across(a, g)));
            row
        } else {
            // Rows run left to right from the upper end; other writing keeps reading order.
            let ltr = |g: &TextGlyph| g.direction[0] > 0.0 && g.direction[1].abs() <= WORD_GAP && !g.text.chars().any(is_rtl);
            if !ltr(upper) || !ltr(lower) {
                return None;
            }
            // The rows take only lines reaching into the columns the drag went through: none left
            // of everywhere it has been (the column beside a right-hand one), and, when it stayed
            // in one column (reading order only strayed, as when a justified line's last word is
            // read late), none right of it either. Across columns, rows run on to their end.
            let ((a0, a1), (b0, b1)) = spans?;
            let pointer = head_x.filter(|x| x.is_finite());
            let left = a0.min(b0).min(pointer.unwrap_or(f32::INFINITY));
            let right = if other_column { f32::INFINITY } else { a1.max(b1).max(pointer.unwrap_or(f32::NEG_INFINITY)) };
            let mut lines: BTreeMap<u32, (f32, f32)> = BTreeMap::new();
            for (g, &l) in self.glyphs.iter().zip(&self.line_of) {
                if (top..=bottom).contains(&centre(g)) && !g.text.trim().is_empty() {
                    let span = lines.entry(l).or_insert((f32::INFINITY, f32::NEG_INFINITY));
                    *span = (span.0.min(g.rect[0]), span.1.max(g.rect[2]));
                }
            }
            let in_column = |l: u32| lines.get(&l).is_some_and(|&(l0, l1)| l0.max(left) < l1.min(right));
            // Across columns, nearly every row of a table has cells side by side; a column of
            // running text beside a sidebar or a figure caption has many rows with nothing beside
            // them. Rows would interleave the two, so reading order is kept. The whole rows of the
            // band within the columns, not just the glyphs picked: the bottom row is cut off at the
            // pointer and may show a single cell, and text left of the drag is no part of the rows.
            if other_column {
                let band: Vec<usize> = (0..self.glyphs.len())
                    .filter(|&i| self.glyphs.get(i).is_some_and(|g| (top..=bottom).contains(&centre(g))))
                    .filter(|&i| self.line_of.get(i).is_some_and(|&l| in_column(l)))
                    .collect();
                let (multi, rows) = self.cell_rows(&band);
                if (multi as f32) < rows as f32 * ROW_CELLS {
                    return None;
                }
            }
            let wanted = |(g, &l): (&TextGlyph, &u32)| {
                let (cx, cy) = ((g.rect[0] + g.rect[2]) / 2.0, centre(g));
                let on_top_row = cy <= upper.rect[3];
                let on_bottom_row = cy >= lower.rect[1];
                (top..=bottom).contains(&cy)
                    && (!on_top_row || cx >= upper.rect[0])
                    && (!on_bottom_row || cx <= lower.rect[2])
                    && in_column(l)
                    && !runs_across(a, g)
            };
            self.glyphs.iter().zip(&self.line_of).enumerate().filter(|(_, gl)| wanted(*gl)).map(|(i, _)| i).collect()
        };
        // The same glyphs as reading order, in running text: its text is the better copy. In a
        // table (pieces side by side on a row) the rows give the copy its row-by-row order.
        let (lo, hi) = (anchor.min(head), anchor.max(head));
        let same = picked.first() == Some(&lo) && picked.last() == Some(&hi) && picked.len() == hi - lo + 1;
        if same && !self.side_by_side(&picked) {
            return None;
        }
        (!picked.is_empty()).then_some(picked)
    }

    /// Whether two of the lines `glyphs` fall on sit side by side on one row, as table cells do.
    /// Only the first [`SIDE_BY_SIDE_LINES`] lines are compared.
    fn side_by_side(&self, glyphs: &[usize]) -> bool {
        let mut lines: Vec<(u32, [f32; 4])> = Vec::new();
        for &i in glyphs {
            let (Some(g), Some(&l)) = (self.glyphs.get(i), self.line_of.get(i)) else { continue };
            if let Some((last, bb)) = lines.last_mut()
                && *last == l
            {
                union(bb, &g.rect);
            } else if lines.len() >= SIDE_BY_SIDE_LINES {
                break;
            } else {
                lines.push((l, g.rect));
            }
        }
        lines.iter().enumerate().any(|(k, (_, a))| {
            lines.iter().skip(k + 1).any(|(_, b)| {
                let (ca, cb) = ((a[1] + a[3]) / 2.0, (b[1] + b[3]) / 2.0);
                (b[1]..=b[3]).contains(&ca) && (a[1]..=a[3]).contains(&cb)
            })
        })
    }

    /// The visual rows of the visible glyphs `glyphs` (by vertical position, whichever lines they
    /// belong to), as how many have two or more cells (a gap of [`ROW_CELL_GAP`] line heights between
    /// glyphs) and how many there are. A statement row written as one long line with wide gaps
    /// counts as cells, as a table row of separate lines does.
    fn cell_rows(&self, glyphs: &[usize]) -> (usize, usize) {
        let mut ink: Vec<(f32, f32, f32, f32)> = glyphs
            .iter()
            .filter_map(|&i| self.glyphs.get(i))
            .filter(|g| !g.text.trim().is_empty())
            .map(|g| ((g.rect[1] + g.rect[3]) / 2.0, g.rect[0], g.rect[2], g.rect[3] - g.rect[1]))
            .collect();
        ink.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut rows, mut multi) = (0usize, 0usize);
        let mut start = 0;
        while start < ink.len() {
            // A row runs while the centres stay within 0.6 line heights of the row's first glyph.
            let (cy0, h0) = (ink[start].0, ink[start].3.max(0.1));
            let end = start + ink[start..].iter().take_while(|g| (g.0 - cy0).abs() <= h0 * 0.6).count().max(1);
            let mut row: Vec<(f32, f32)> = ink[start..end].iter().map(|g| (g.1, g.2)).collect();
            row.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut reach = f32::NEG_INFINITY;
            let gap = row.iter().any(|&(x0, x1)| {
                let wide = reach.is_finite() && x0 - reach > h0 * ROW_CELL_GAP;
                reach = reach.max(x1);
                wide
            });
            rows += 1;
            multi += usize::from(gap);
            start = end;
        }
        (multi, rows)
    }

    /// Whether a column gutter lies between `x0` and `x1` (either order) in the rows whose
    /// centres lie between `top` and `bottom`, whose text is `width` high: a vertical strip at
    /// least [`GUTTER_MIN`] heights wide that no glyph of those rows crosses, but for the spaces
    /// that end a line, which reach into the gutter. At least two lines of text stand on each
    /// side of it between `x0` and `x1`, or beyond either when the strip reaches it (columns'
    /// baselines need not line up). The gap a justified line leaves between two words has only
    /// that line beyond it, and a strip narrower than `width` has fewer lines with words on both
    /// sides of it than lines ending before it or starting after it: two lines of a justified
    /// paragraph may leave such a gap in the same place. The rows
    /// are those of the text that runs glyph `of`'s way: a stamp set up the gutter, across them,
    /// is not text of theirs in it.
    fn gutter_between(&self, of: &TextGlyph, x0: f32, x1: f32, top: f32, bottom: f32, width: f32) -> bool {
        self.gutter_strip(of, x0, x1, top, bottom, width).is_some()
    }

    /// [`Self::gutter_between`]'s gutter, as its left and right edges.
    fn gutter_strip(&self, of: &TextGlyph, x0: f32, x1: f32, top: f32, bottom: f32, width: f32) -> Option<(f32, f32)> {
        let (lo, hi) = (x0.min(x1), x0.max(x1));
        // The narrowest strip that is a gutter: columns set close together are less than a line height apart (#2387).
        let narrowest = width * GUTTER_MIN;
        if !(hi - lo >= narrowest && width > 0.0) {
            return None;
        }
        let centre = |g: &TextGlyph| (g.rect[1] + g.rect[3]) / 2.0;
        // The rows' glyphs as (centre, left, right), top to bottom, without the spaces that start or end a line:
        // the space between two words is part of its line, the one after its last word reaches into the gutter.
        let mut rows: Vec<(f32, f32, f32)> = Vec::new();
        // Each line's ink in those rows, from its left end to its right.
        let mut inks: Vec<(f32, f32)> = Vec::new();
        let mut i = 0;
        while let Some(&line) = self.line_of.get(i) {
            let end = i + self.line_of.get(i..).map_or(1, |rest| rest.iter().take_while(|l| **l == line).count()).max(1);
            let glyphs = self.glyphs.get(i..end).unwrap_or_default();
            let visible = |g: &TextGlyph| !g.text.trim().is_empty() && !runs_across(of, g);
            if let (Some(first), Some(last)) = (glyphs.iter().position(visible), glyphs.iter().rposition(visible)) {
                let inner = glyphs.get(first..=last).unwrap_or_default();
                let before = rows.len();
                rows.extend(inner.iter().filter(|g| (top..=bottom).contains(&centre(g))).map(|g| (centre(g), g.rect[0], g.rect[2])));
                if let Some(ink) = rows.get(before..).filter(|added| !added.is_empty()) {
                    inks.push(ink.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(l, r), &(_, a, b)| (l.min(a), r.max(b))));
                }
            }
            i = end;
        }
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Two lines of text on each side of the strip g0..g1: glyphs whose centres lie within half
        // a width of the previous one's (rows is sorted by centre) are on its line.
        let lines_beside = |side: &dyn Fn(f32, f32) -> bool| {
            let (mut lines, mut last) = (0usize, f32::NEG_INFINITY);
            for &(cy, _, _) in rows.iter().filter(|&&(_, a, b)| side(a, b)) {
                if cy - last > width * 0.5 {
                    lines += 1;
                }
                last = cy;
            }
            lines
        };
        // Text within lo..hi counts, so a column beyond the span parts nothing inside it; but a
        // strip running on to either end, where the point is out in a gap, is a gutter if a
        // column lies beyond it.
        let parted = |g0: f32, g1: f32| {
            let left = if g0 <= lo { f32::NEG_INFINITY } else { lo };
            let right = if g1 >= hi { f32::INFINITY } else { hi };
            lines_beside(&|_, b| (left..=g0).contains(&b)) >= 2 && lines_beside(&|a, _| (g1..=right).contains(&a)) >= 2
        };
        let mut spans: Vec<(f32, f32)> = rows.iter().filter(|&&(_, a, b)| b > lo && a < hi).map(|&(_, a, b)| (a, b)).collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        // A strip narrower than a line is high is a gutter between lines: the layout joins no line across
        // the gutter of two columns. With as many lines' words on both sides of it as lines end before it
        // or start after it, it is a word gap, which two lines of a justified paragraph may leave in the
        // same place. One that ends at `x1`, where the pointer is, is the white beside a line: the pointer is
        // in it, not past it. A line's height past the line's end the pointer is out in a gap, as it was before
        // narrower strips were looked for: where no running text shows a gutter (beside a formula, as between
        // the cells of a table's row), nothing tells the white beside a line from the gap between two cells,
        // and a drag that ends between two cells takes their rows. So the part of a gutter further than a
        // line's height from the line counts as crossed there.
        let wide_enough = |g0: f32, g1: f32| {
            let count = |side: &dyn Fn(f32, f32) -> bool| inks.iter().filter(|&&(l, r)| side(l, r)).count();
            let (across, before, after) = (count(&|l, r| l < g0 && r > g1), count(&|_, r| r <= g0), count(&|l, _| l >= g1));
            let passed = if x1 > x0 { g1 < hi } else { g0 > lo };
            g1 - g0 >= width || (g1 - g0 >= narrowest && passed && across < before.min(after))
        };
        let mut covered = lo;
        for (s0, s1) in spans {
            if wide_enough(covered, s0) && parted(covered, s0) {
                return Some((covered, s0));
            }
            covered = covered.max(s1);
        }
        (wide_enough(covered, hi) && parted(covered, hi)).then_some((covered, hi))
    }

    /// Whether the lines between `top` and `bottom` on each side of the gutter `g0..g1` are
    /// running text: one column a side (no two lines side by side), most of its lines (at least
    /// half: paragraphs' first and last lines fall short) starting and ending at about the same
    /// place, at least half as wide as the gutter and [`RUNNING_TEXT_EMS`] line heights wide.
    /// Table cells, terms and form labels are short or ragged beside a wide gap, or sit several
    /// to a row. Only the lines ending after `lo` on the left, and starting before `hi`
    /// (or right after the gutter) on the right, count.
    fn running_text_beside(&self, (g0, g1): (f32, f32), lo: f32, hi: f32, top: f32, bottom: f32) -> bool {
        let mut lines: BTreeMap<u32, [f32; 4]> = BTreeMap::new();
        for (g, &l) in self.glyphs.iter().zip(&self.line_of) {
            if (top..=bottom).contains(&((g.rect[1] + g.rect[3]) / 2.0)) && !g.text.trim().is_empty() {
                lines.entry(l).and_modify(|r| union(r, &g.rect)).or_insert(g.rect);
            }
        }
        let gutter = g1 - g0;
        let column = |side: Vec<[f32; 4]>| {
            let n = side.len();
            if n < 2 {
                return false;
            }
            let (x0, x1) = side.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), r| (a.min(r[0]), b.max(r[2])));
            let w = x1 - x0;
            let one_a_row = side.iter().enumerate().all(|(k, a)| {
                side.iter().skip(k + 1).all(|b| {
                    let (ca, cb) = ((a[1] + a[3]) / 2.0, (b[1] + b[3]) / 2.0);
                    !((b[1]..=b[3]).contains(&ca) || (a[1]..=a[3]).contains(&cb))
                })
            });
            let starts = side.iter().filter(|r| r[0] <= x0 + w * RUNNING_TEXT_RAG).count();
            let ends = side.iter().filter(|r| r[2] >= x1 - w * RUNNING_TEXT_RAG).count();
            let tallest = side.iter().map(|r| r[3] - r[1]).fold(0.0f32, f32::max);
            one_a_row && w >= gutter * 0.5 && w >= tallest * RUNNING_TEXT_EMS && starts * 2 >= n && ends * 2 >= n
        };
        let reach = hi.max(g1 + gutter);
        let left: Vec<[f32; 4]> = lines.values().filter(|r| r[2] <= g0 && r[2] >= lo).copied().collect();
        let right: Vec<[f32; 4]> = lines.values().filter(|r| r[0] >= g1 && r[0] <= reach).copied().collect();
        left.len() <= SIDE_BY_SIDE_LINES && right.len() <= SIDE_BY_SIDE_LINES && column(left) && column(right)
    }

    /// The lines that are rows of a barcode drawn with a font (a QR or Aztec code), as the layout
    /// finds them: such rows read after all other text.
    fn barcode_lines(&self) -> HashSet<u32> {
        let mut lines: Vec<(u32, usize, [f32; 4])> = Vec::new();
        for (g, &l) in self.glyphs.iter().zip(&self.line_of) {
            match lines.last_mut() {
                Some((id, n, bb)) if *id == l => {
                    *n += 1;
                    union(bb, &g.rect);
                }
                _ => lines.push((l, 1, g.rect)),
            }
        }
        let rows: Vec<(usize, [f32; 4])> = lines.iter().map(|&(_, n, bb)| (n, bb)).collect();
        lines.iter().zip(barcode_rows(&rows)).filter(|(_, barcode)| *barcode).map(|((l, _, _), _)| *l).collect()
    }

    /// The left and right edges of the ink of the line glyph `i` is on: spaces padding it out (a
    /// heading indented with spaces past a barcode beside it) are not where its text is. A line of
    /// spaces only spans its spaces.
    fn line_span(&self, i: usize) -> Option<(f32, f32)> {
        let (first, last) = self.line_at(i)?;
        let line = self.glyphs.get(first..=last)?;
        let span = |inked: bool| {
            line.iter()
                .filter(|g| !inked || !g.text.trim().is_empty())
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(x0, x1), g| (x0.min(g.rect[0]), x1.max(g.rect[2])))
        };
        Some(Some(span(true)).filter(|(x0, x1)| x0 <= x1).unwrap_or_else(|| span(false)))
    }

    /// The glyphs whose centre lies inside `rect` (view space, corners in either order), in
    /// reading order: what a column selection covers (Alt/Option-drag, Acrobat's column select).
    /// A glyph only partly inside counts when its centre is, so a rectangle drawn a little into
    /// the next column does not pick up the edge of its text.
    pub fn glyphs_in(&self, rect: [f32; 4]) -> Vec<usize> {
        let (x0, x1) = (rect[0].min(rect[2]), rect[0].max(rect[2]));
        let (y0, y1) = (rect[1].min(rect[3]), rect[1].max(rect[3]));
        let inside = |g: &TextGlyph| {
            let (cx, cy) = ((g.rect[0] + g.rect[2]) / 2.0, (g.rect[1] + g.rect[3]) / 2.0);
            (x0..=x1).contains(&cx) && (y0..=y1).contains(&cy)
        };
        self.glyphs.iter().enumerate().filter(|(_, g)| inside(g)).map(|(i, _)| i).collect()
    }

    /// The text of a column selection ([`Self::glyphs_in`]) as it looks on the page: one row per
    /// visual line, top to bottom. Pieces of different lines that sit side by side (table cells,
    /// newspaper columns) share a row and are separated by a tab, so a pasted table lands in
    /// spreadsheet cells. Rows of right-to-left text put their pieces right to left. When any
    /// selected glyph does not run horizontally (CJK vertical writing, turned text, a page shown
    /// turned by `/Rotate`) rows mean nothing, and the lines come out one per row in reading order
    /// instead.
    pub fn column_text(&self, glyphs: &[usize]) -> String {
        // The selected glyphs of each line, with their box: (glyphs, bbox). A line is cut where a gap wider than one run
        // of text can hold separates two glyphs (`arrange` joins runs on one baseline into a line, as table cells are), so
        // cells keep their tab.
        let mut lines: Vec<(Vec<usize>, [f32; 4])> = Vec::new();
        let mut line_ids: Vec<u32> = Vec::new();
        let mut previous: Option<&TextGlyph> = None;
        for &i in glyphs {
            let (Some(g), Some(&line)) = (self.glyphs.get(i), self.line_of.get(i)) else { continue };
            let apart = previous.is_some_and(|p| {
                let h = (p.rect[3] - p.rect[1]).max(g.rect[3] - g.rect[1]);
                g.rect[0] - p.rect[2] >= CELL_GAP * h
            });
            previous = Some(g);
            match (lines.last_mut(), line_ids.last()) {
                (Some((members, bb)), Some(&l)) if l == line && !apart => {
                    members.push(i);
                    union(bb, &g.rect);
                }
                _ => {
                    lines.push((vec![i], g.rect));
                    line_ids.push(line);
                }
            }
        }
        // Within the layout's own tolerance for reading a glyph as unturned.
        let vertical = glyphs.iter().any(|&i| self.glyphs.get(i).is_some_and(|g| g.direction[1].abs() > WORD_GAP));
        let piece = |members: &[usize]| {
            let mut s = String::new();
            let mut prev: Option<usize> = None;
            for &i in members {
                let Some(g) = self.glyphs.get(i) else { continue };
                let gap = self.space_before.get(i).copied().unwrap_or(false) || prev.and_then(|p| p.checked_add(1)) != Some(i);
                if prev.is_some() && gap {
                    s.push(' ');
                }
                s.push_str(&g.text);
                prev = Some(i);
            }
            s
        };
        if vertical {
            return lines.iter().map(|(members, _)| piece(members)).collect::<Vec<_>>().join("\n");
        }
        // Rows: a line joins the row whose first line its vertical centre falls within.
        let mut order: Vec<usize> = (0..lines.len()).collect();
        order.sort_by(|a, b| {
            let cy = |k: usize| lines.get(k).map_or(0.0, |(_, bb)| (bb[1] + bb[3]) / 2.0);
            cy(*a).total_cmp(&cy(*b))
        });
        let mut rows: Vec<(f32, f32, Vec<usize>)> = Vec::new();
        for k in order {
            let Some((_, bb)) = lines.get(k) else { continue };
            let cy = (bb[1] + bb[3]) / 2.0;
            match rows.last_mut() {
                Some((top, bottom, members)) if cy >= *top && cy <= *bottom => members.push(k),
                _ => rows.push((bb[1], bb[3], vec![k])),
            }
        }
        let rtl = |members: &[usize]| members.iter().any(|&i| self.glyphs.get(i).is_some_and(|g| g.text.chars().any(is_rtl)));
        let mut out = Vec::with_capacity(rows.len());
        for (_, _, mut members) in rows {
            let right_to_left = members.iter().all(|&k| lines.get(k).is_some_and(|(m, _)| rtl(m)));
            members.sort_by(|a, b| {
                let x = |k: usize| lines.get(k).map_or(0.0, |(_, bb)| bb[0]);
                if right_to_left { x(*b).total_cmp(&x(*a)) } else { x(*a).total_cmp(&x(*b)) }
            });
            let cells: Vec<String> = members.iter().filter_map(|&k| lines.get(k)).map(|(m, _)| piece(m)).collect();
            out.push(cells.join("\t"));
        }
        out.join("\n")
    }
}

/// A glyph near a point (`PageText::closest`): its index, its distance and its centre's distance.
type Closest = (usize, f32, f32);

/// Line heights above and below a point (or a one-row drag) looked over for a gutter.
const GUTTER_ROWS: f32 = 4.0;
/// The share of a row selection's visual rows that must have cells side by side for the rows to be
/// a table's: a column of running text beside a sidebar has such cells on only some of its rows.
const ROW_CELLS: f32 = 0.75;
/// A gap of this many line heights between two glyphs of a row parts two cells (a word gap is
/// about a third of a line height).
const ROW_CELL_GAP: f32 = 2.0;
/// Running text is at least this many line heights wide; terms, labels and narrow cells are not.
const RUNNING_TEXT_EMS: f32 = 8.0;
/// The share of a column's width its running text's lines may fall short of its edges by.
const RUNNING_TEXT_RAG: f32 = 0.2;
/// Lines a selection compares pairwise to tell a table from running text.
const SIDE_BY_SIDE_LINES: usize = 256;

use craft_pdf::interpret::TransformExt;

mod device;
mod layout;
mod order;

use device::{CELL_GAP, WORD_GAP};
#[cfg(test)]
use device::{MAX_REDRAW_TEXT, REDRAW_TEXT_BYTES, Replaced, TextDevice, ligature_letters};
pub(crate) use device::{extract_page, extract_page_filtered};
pub use layout::layout;
#[cfg(test)]
use layout::{from_upright, to_upright};
use layout::{is_rtl, union};
use order::{COLUMN_LINES, COLUMN_ROWS, GUTTER_MIN, Piece, barcode_rows, gutter_in};
#[cfg(test)]
use order::{Run, Scratch, Seg, collide, restarts_run};

#[cfg(test)]
mod tests;
