use super::layout::{Flow, along_baseline, arrange_flow, compatible, continues, from_upright, to_upright, union, unrolled};
use super::{
    Affine, BezPath, BlendMode, ClipPath, Context, Device, Glyph, GlyphDrawMode, HashMap, Image, InterpreterCache, InterpreterSettings,
    InterpreterWarning, PageText, Paint, PathDrawMode, Pdf, Rect, Shape, SoftMask, TextFilter, TextGlyph, TransformExt, interpret_page,
};
use std::collections::HashSet;

/// Largest sine of the angle between a glyph's writing direction and a flow's for the glyph to be
/// laid out in that flow's frame. Turning an em box by θ moves its edges along the line by up to
/// h·sin θ, so below the layout's word-gap tolerance (`WORD_GAP` · h) the boxes still read as they
/// would unturned.
pub(super) const DIRECTION_TOLERANCE: f64 = WORD_GAP as f64;

/// A word gap is wider than the line's typical letter gap by this fraction of the line height.
pub(super) const WORD_GAP: f32 = 0.15;

/// A gap of this many heights between two glyphs of a line is wider than one run of text holds (`arrange` continues
/// a run across less than three heights), so it separates cells that share a baseline.
pub(super) const CELL_GAP: f32 = 3.0;

/// A glyph with its writing direction to the nearest quarter turn (right, down, left, up) and as
/// a unit vector.
pub(super) type Drawn = (usize, [f64; 2], TextGlyph);

pub(super) struct TextDevice {
    /// Every glyph in content order.
    pub(super) glyphs: Vec<Drawn>,
    /// How many marked content sequences are open.
    depth: usize,
    /// The outermost open `/ActualText` replacement: its depth, text and the glyphs drawn inside
    /// it (with no text of their own yet), and for each glyph whether it is a vertical one.
    pub(super) actual: Option<(usize, String, Vec<Drawn>, Vec<bool>)>,
    /// What the open `/ActualText` replacement paints besides glyphs (paths, images), as far as
    /// it can be seen: where its text reads when it marks no glyph (words drawn as outlines).
    painted: Option<Painted>,
    /// Whether the open `/ActualText` replacement paints anything an exclusion leaves out.
    paint_filtered: bool,
    /// Whether the open `/ActualText` replacement paints anything wholly outside the crop box.
    paint_cropped: bool,
    /// The bounding boxes of the clip paths in force (view space), innermost last, each cut to the
    /// one before it: an outer bound on what can show.
    clips: Vec<Rect>,
    /// Every `/ActualText` replacement made on the page.
    pub(super) replaced: Vec<Replaced>,
    /// Visible page bounds in view space (`intersected_crop_box` after `initial_transform`).
    page: Rect,
    filter: TextFilter,
    excluded_depth: Option<usize>,
    actual_filtered: bool,
    actual_cropped: bool,
    partial_replacement: bool,
    /// What is left of [`MAX_ACTUAL_TEXT`] for this page.
    actual_budget: usize,
    strokes: StrokePass,
}

/// Follows the stroke pass of text in rendering modes 2 and 6. The interpreter fills a whole
/// text-showing operation and then strokes it, so each stroked glyph repeats a filled one a whole
/// run later, past the few glyphs line layout looks back for a redraw (#9881).
///
/// A pass that repeats, in order, the fills drawn before it up to the last one is a repeat. Its
/// strokes stay among the glyphs until `TextDevice::finish` has matched the unmarked redraws of
/// `/ActualText` replacements, which may take them, and are left out then. A pass that breaks
/// off before the last fill is text of its own.
struct StrokePass {
    /// Whether the last glyph was not stroked, so a stroke now may begin a pass.
    after_fill: bool,
    /// The pass followed, if any.
    pass: Option<Pass>,
    /// Where the glyphs painted after the page's last `/ActualText` replacement begin. The glyph
    /// standing for a replacement is not painted text, so no stroke repeats it.
    from: usize,
    /// What is left of [`MAX_STROKE_WORK`] for this page.
    budget: usize,
    /// The strokes of each repeat among the page's glyphs (`TextDevice::glyphs`), in order.
    page: Vec<std::ops::Range<usize>>,
    /// The strokes of each repeat among the glyphs of the open `/ActualText` replacement.
    span: Vec<std::ops::Range<usize>>,
}

/// A stroke pass, by index in the glyphs drawn to: where its strokes begin, the fill its first
/// stroke repeats, the fill its next stroke would repeat, and the end of the fills before it.
struct Pass {
    strokes: usize,
    first: usize,
    next: usize,
    end: usize,
}

impl StrokePass {
    /// Adds stroked glyph `d` to `drawn`, the page's glyphs or (`span`) those of the open
    /// replacement, following its pass among the glyphs at or after `from`.
    fn stroke(&mut self, drawn: &mut Vec<Drawn>, from: usize, span: bool, d: Drawn) {
        let follows = self.pass.as_ref().is_some_and(|p| p.next < p.end && drawn.get(p.next).is_some_and(|f| f.2 == d.2));
        if follows {
            if let Some(p) = &mut self.pass {
                p.next = p.next.saturating_add(1);
            }
        } else {
            self.end(span);
            // The first stroke after a fill looks back for its fill, where the run begins; the
            // rest follow in order.
            if std::mem::take(&mut self.after_fill)
                && let Some(i) = self.find(drawn, from, &d.2)
            {
                self.pass = Some(Pass { strokes: drawn.len(), first: i, next: i.saturating_add(1), end: drawn.len() });
            }
        }
        drawn.push(d);
    }

    /// Ends the pass followed, in the page's glyphs or (`span`) those of the open replacement: a
    /// repeat if it got to the last fill before it.
    fn end(&mut self, span: bool) {
        if let Some(p) = self.pass.take()
            && p.next == p.end
        {
            let strokes = p.strokes..p.strokes.saturating_add(p.end.saturating_sub(p.first));
            if span { self.span.push(strokes) } else { self.page.push(strokes) }
        }
    }

    /// The last glyph in `drawn` at or after `from` that stroked `glyph` repeats: the same text in
    /// exactly the same box.
    fn find(&mut self, drawn: &[Drawn], from: usize, glyph: &TextGlyph) -> Option<usize> {
        let mut left = self.budget;
        let at = drawn.iter().enumerate().skip(from).rev().find_map(|(i, d)| match left.checked_sub(1) {
            Some(rest) => {
                left = rest;
                (d.2 == *glyph).then_some(Some(i))
            }
            None => Some(None),
        });
        self.budget = left;
        at.flatten()
    }
}

/// Which of `len` glyphs are the strokes of a repeat, given as `repeats`.
fn repeat_mask(len: usize, repeats: &[std::ops::Range<usize>]) -> Vec<bool> {
    let mut mask = vec![false; len];
    for r in repeats {
        if let Some(m) = mask.get_mut(r.clone()) {
            m.fill(true);
        }
    }
    mask
}

/// `glyphs`, or what is kept for each, without the strokes of repeats (`repeat`, from
/// [`repeat_mask`]).
fn without_repeats<T>(glyphs: Vec<T>, repeat: &[bool]) -> Vec<T> {
    glyphs.into_iter().zip(repeat.iter().copied().chain(std::iter::repeat(false))).filter_map(|(g, r)| (!r).then_some(g)).collect()
}

/// An `/ActualText` replacement: the glyph standing for it in `TextDevice::glyphs` (none for an
/// empty replacement), its text, and the text and box of each replaced glyph that has Unicode of
/// its own.
pub(super) struct Replaced {
    pub(super) at: Option<usize>,
    pub(super) text: String,
    pub(super) originals: Vec<(String, [f32; 4])>,
}

/// Grid cell size, in points, for finding the glyphs drawn at a place.
const CELL: f32 = 8.0;

/// Most grid cells searched around one place: a glyph so tall its tolerance spans more is skipped.
const MAX_CELLS: i64 = 4096;

/// Most work (grid cells visited plus glyphs compared) the redraw dedupe in `TextDevice::finish`
/// may do on one page. A hostile page stacking ~10^5 glyphs and ~10^5 replacements at one spot
/// would otherwise make ~10^10 comparisons; past the budget the remaining replacements keep
/// their unmarked redraws (the text reads twice, as it would without `/ActualText`).
const MAX_REDRAW_WORK: usize = 1 << 22;

/// Most glyphs one page compares to find where its stroke passes begin. A hostile page alternating
/// filled and stroked text that never match would otherwise search all its glyphs for each stroke;
/// past it a stroked glyph is kept, and only line layout drops redraws.
const MAX_STROKE_WORK: usize = 1 << 22;

/// Most `/ActualText` bytes one page decodes and keeps. A span keeps its replacement twice (in the
/// glyph standing for it and in `replaced`), and a named property can be reused by any number of
/// spans, so each one is charged both copies up front. Past it a span is read as if it had no
/// replacement: its glyphs keep their own Unicode.
pub(super) const MAX_ACTUAL_TEXT: usize = 32 << 20;

/// Most replacement text bytes the redraw dedupe in `TextDevice::finish` copies on one page.
pub(super) const MAX_REDRAW_TEXT: usize = 1 << 22;

#[cfg(test)]
thread_local! {
    /// Replacement text bytes given to redraws on this thread.
    pub(super) static REDRAW_TEXT_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn cell(v: f32) -> i64 {
    // Glyph boxes are finite (`draw_glyph` and `merge` drop the rest); `as` saturates.
    (v / CELL).floor() as i64
}

/// How far a redrawn glyph may sit from the one it redraws: a fifth of its height, as in `redraws`.
fn redraw_tolerance(rect: &[f32; 4]) -> f32 {
    0.2 * (rect[3] - rect[1]).max(0.1)
}

/// One glyph carrying `text`, boxed around the glyphs of `drawn` on the line of the first, in its
/// writing direction: those that keep its direction and sit on its line, wherever they come in the
/// sequence (a run on the next line between two of the first line's is skipped, not an end).
/// ActualText replaces the whole marked-content sequence (ISO 32000-2 §14.9.4), so a replacement
/// spanning several lines or writing directions still reads once, from its first line, and the
/// glyphs after that line stand for nothing of their own. One box over several lines would break
/// selection and line grouping. `None` when the first glyph's box isn't finite.
/// `vertical` says which glyphs are a vertical font's (missing ones are not).
fn merge(drawn: &[Drawn], vertical: &[bool], text: String) -> Option<Drawn> {
    merge_lines(drawn, vertical, text).map(|(glyph, _)| glyph)
}

/// [`merge`], and whether the box holds every glyph of `drawn` (none was left for another line
/// or writing direction).
fn merge_lines(drawn: &[Drawn], vertical: &[bool], text: String) -> Option<(Drawn, bool)> {
    let first = drawn.first()?;
    let (quarter, u) = (first.0, first.1);
    // Across the line: from the writing direction a quarter turn towards the line's bottom.
    let n = [-u[1], u[0]];
    let along = |p: &[f32; 2]| f64::from(p[0]) * u[0] + f64::from(p[1]) * u[1];
    let across = |p: &[f32; 2]| f64::from(p[0]) * n[0] + f64::from(p[1]) * n[1];
    let height = across(&first.2.quad[0]) - across(&first.2.quad[3]);
    // A glyph's line position across the line and its extent across it. A horizontal glyph's em
    // box starts a fifth of its height below the baseline (`draw_glyph`'s em box runs from -200
    // to 800). A vertical glyph is as wide across its column as its horizontal width, centred
    // on the column (ISO 32000-2 §9.7.4.3), so its position is the middle, whatever its width.
    let baseline = |i: usize, d: &Drawn| {
        let (near, far) = (across(&d.2.quad[0]), across(&d.2.quad[3]));
        let at = if vertical.get(i).copied().unwrap_or(false) { 0.5 } else { 0.2 };
        (near + at * (far - near), (near - far).abs())
    };
    let (line, line_height) = baseline(0, first);
    // A glyph's extent along the line.
    let span = |d: &Drawn| d.2.quad.iter().map(along).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    let first_span = span(first);
    // Baselines (with their glyph's extent) shown to be another line's; a few are enough, as only
    // a line within a raised glyph's reach of the first can be mistaken for one.
    let mut other_lines: Vec<(f64, f64)> = Vec::new();
    let (mut s0, mut s1, mut t0, mut t1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    let mut boxed = 0usize;
    for (i, d) in drawn.iter().enumerate() {
        // A glyph is on the first one's line when its baseline lies within half the taller
        // glyph's height of the first's, whatever its own height: a larger glyph on the same
        // baseline stays (and widens the box), the next line's doesn't, even where the glyph
        // boxes of lines set close together overlap. A smaller glyph raised or lowered on the
        // taller one's line (text rise, §9.3.7: a superscript or subscript) stays too. A NaN
        // baseline is on no line.
        let (at, h) = baseline(i, d);
        let horizontal = !vertical.first().copied().unwrap_or(false) && !vertical.get(i).copied().unwrap_or(false);
        if !compatible(u, d.1) {
            continue;
        }
        match line_of((line, line_height), (at, h), horizontal) {
            Line::Other => continue,
            Line::Same => {}
            // Raised or lowered off the first glyph's baseline: a superscript follows its base
            // along the line, while the next line starts back where the first did. A glyph over
            // the first one's place along the line is on another line, and so is every glyph on
            // that line's baseline (a small first line, then a larger one set close below it).
            Line::Shifted => {
                if other_lines.iter().any(|&(b, hb)| (at - b).abs() <= 0.5 * h.max(hb)) {
                    continue;
                }
                let g = span(d);
                let overlap = g.1.min(first_span.1) - g.0.max(first_span.0);
                if overlap > 0.5 * (g.1 - g.0).min(first_span.1 - first_span.0) {
                    if other_lines.len() < MAX_OTHER_LINES {
                        other_lines.push((at, h));
                    }
                    continue;
                }
            }
        }
        boxed += 1;
        for p in &d.2.quad {
            (s0, s1) = (s0.min(along(p)), s1.max(along(p)));
            (t0, t1) = (t0.min(across(p)), t1.max(across(p)));
        }
    }
    if !(s0.is_finite() && s1.is_finite() && t0.is_finite() && t1.is_finite()) {
        return None;
    }
    // The edge towards the next line is the one the first glyph's quad starts on.
    let (near, far) = if height >= 0.0 { (t1, t0) } else { (t0, t1) };
    let point = |s: f64, t: f64| [(s * u[0] + t * n[0]) as f32, (s * u[1] + t * n[1]) as f32];
    let quad = [point(s0, near), point(s1, near), point(s1, far), point(s0, far)];
    let rect = quad.iter().fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |r, p| {
        [r[0].min(p[0]), r[1].min(p[1]), r[2].max(p[0]), r[3].max(p[1])]
    });
    Some(((quarter, u, TextGlyph { text, rect, quad, direction: first.2.direction }), boxed == drawn.len()))
}

/// How many other lines' baselines [`merge`] keeps to tell raised glyphs from them.
const MAX_OTHER_LINES: usize = 8;

/// Where a glyph sits against the first glyph's line, by [`line_of`].
enum Line {
    /// On the same baseline.
    Same,
    /// Off the baseline by as much as text rise moves a smaller glyph (a superscript or a
    /// subscript), or the larger glyph is the one moved.
    Shifted,
    /// On another line.
    Other,
}

/// Where two glyphs, each at `(position across the line, extent across it)` as [`merge`]
/// measures them (larger is further down the line's across direction), sit against each other:
/// on one line when their baselines lie within half the taller one's extent of each other, or,
/// for `horizontal` glyphs, shifted when the smaller one (under 0.9 of the taller) sits on the
/// taller one's line raised by up to 0.8 of its extent, as far as its ascender, or lowered by up
/// to half of it. A vertical glyph's extent across its column is its width, not its height, so a
/// narrower one is no superscript.
fn line_of((a, ha): (f64, f64), (b, hb): (f64, f64), horizontal: bool) -> Line {
    let tall = ha.max(hb);
    if (a - b).abs() <= 0.5 * tall {
        return Line::Same;
    }
    if !horizontal {
        return Line::Other;
    }
    let ((big, big_h), (small, small_h)) = if ha >= hb { ((a, ha), (b, hb)) } else { ((b, hb), (a, ha)) };
    // Raised is towards the line's top: a smaller position across it.
    let rise = big - small;
    if small_h < 0.9 * big_h && (-0.5 * big_h..=0.8 * big_h).contains(&rise) { Line::Shifted } else { Line::Other }
}

/// The widest or tallest box (view-space points) a glyph, or the paint standing in for one, may
/// have and still be placed: anything bigger is damage, not text.
const MAX_GLYPH_EXTENT: f64 = 10_000.0;

/// The quarter turn of direction `(dx, dy)` (view space, y down): 0 right, 1 down, 2 left, 3 up.
fn quarter_turn(dx: f64, dy: f64) -> usize {
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 { 0 } else { 2 }
    } else if dy > 0.0 {
        1
    } else {
        3
    }
}

/// What an `/ActualText` replacement paints besides glyphs, measured as [`merge`] measures
/// glyphs: along the writing direction of the first of it (its transform's x axis, `u`) and
/// across it.
struct Painted {
    quarter: usize,
    u: [f64; 2],
    along: [f64; 2],
    across: [f64; 2],
}

impl Painted {
    fn new(transform: Affine) -> Self {
        let [a, b, ..] = transform.as_coeffs();
        let length = a.hypot(b);
        let u = if length.is_finite() && length > 0.0 { [a / length, b / length] } else { [1.0, 0.0] };
        let empty = [f64::INFINITY, f64::NEG_INFINITY];
        Painted { quarter: quarter_turn(u[0], u[1]), u, along: empty, across: empty }
    }

    /// Grow the measure by the view-space box `b`.
    fn add(&mut self, b: Rect) {
        let n = [-self.u[1], self.u[0]];
        for (x, y) in [(b.x0, b.y0), (b.x1, b.y0), (b.x1, b.y1), (b.x0, b.y1)] {
            let (s, t) = (x * self.u[0] + y * self.u[1], x * n[0] + y * n[1]);
            self.along = [self.along[0].min(s), self.along[1].max(s)];
            self.across = [self.across[0].min(t), self.across[1].max(t)];
        }
    }

    /// A stand-in glyph with no text of its own, boxed around what was painted and read along its
    /// direction; `None` when that is too big to be the place of words.
    fn glyph(self) -> Option<Drawn> {
        let ([s0, s1], [t0, t1]) = (self.along, self.across);
        // Too big to be the place of words, or NaN.
        if !(s1 - s0 <= MAX_GLYPH_EXTENT && t1 - t0 <= MAX_GLYPH_EXTENT) {
            return None;
        }
        let (u, n) = (self.u, [-self.u[1], self.u[0]]);
        let point = |s: f64, t: f64| [(s * u[0] + t * n[0]) as f32, (s * u[1] + t * n[1]) as f32];
        // The edge towards the next line starts the quad, as a glyph's em box does.
        let quad = [point(s0, t1), point(s1, t1), point(s1, t0), point(s0, t0)];
        let rect = quad.iter().fold([f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY], |r, p| {
            [r[0].min(p[0]), r[1].min(p[1]), r[2].max(p[0]), r[3].max(p[1])]
        });
        rect.iter()
            .all(|v| v.is_finite())
            .then(|| (self.quarter, u, TextGlyph { text: String::new(), rect, quad, direction: [u[0] as f32, u[1] as f32] }))
    }
}

/// The part of `b` inside `c`, or `None` when none of it is. A NaN edge of `c` (a damaged clip)
/// leaves that edge uncut.
fn cut(b: Rect, c: Rect) -> Option<Rect> {
    let (x0, y0, x1, y1) = (b.x0.max(c.x0), b.y0.max(c.y0), b.x1.min(c.x1), b.y1.min(c.y1));
    (x0 <= x1 && y0 <= y1).then(|| Rect::new(x0, y0, x1, y1))
}

/// The view-space box of `path` drawn with `transform`, from its control points (as redaction
/// measures a path), or `None` when it has no finite point.
fn control_box(path: &BezPath, transform: Affine) -> Option<Rect> {
    let mut b: Option<Rect> = None;
    let mut add = |p: kurbo::Point| {
        let q = transform * p;
        if q.is_finite() {
            b = Some(b.map_or_else(|| Rect::from_points(q, q), |r| r.union_pt(q)));
        }
    };
    for el in path.elements() {
        match *el {
            kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => add(p),
            kurbo::PathEl::QuadTo(p1, p2) => [p1, p2].into_iter().for_each(&mut add),
            kurbo::PathEl::CurveTo(p1, p2, p3) => [p1, p2, p3].into_iter().for_each(&mut add),
            kurbo::PathEl::ClosePath => {}
        }
    }
    b
}

impl TextDevice {
    pub(super) fn new() -> Self {
        TextDevice {
            glyphs: Vec::new(),
            depth: 0,
            actual: None,
            painted: None,
            paint_filtered: false,
            paint_cropped: false,
            clips: Vec::new(),
            replaced: Vec::new(),
            page: Rect::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY),
            filter: TextFilter::default(),
            excluded_depth: None,
            actual_filtered: false,
            actual_cropped: false,
            partial_replacement: false,
            actual_budget: MAX_ACTUAL_TEXT,
            strokes: StrokePass { after_fill: false, pass: None, from: 0, budget: MAX_STROKE_WORK, page: Vec::new(), span: Vec::new() },
        }
    }

    /// Ends the open `/ActualText` replacement (ISO 32000-2 §14.9.4): its glyphs become one glyph
    /// carrying the replacement text, boxed around them all. Chrome (Skia) writes one around
    /// each Thai, Indic or Arabic cluster whose shaped glyphs (a tone mark moved clear of a vowel,
    /// a ligature) have no Unicode of their own, so without it those marks are lost and the
    /// words can't be found.
    ///
    /// A replacement spanning several lines or writing directions reads once, at its first line
    /// (see [`merge`]). An empty one (a soft hyphen at a line break, say), or one of
    /// control characters only (a tab), stands for no text at all. One that marks no glyph reads where
    /// it paints, as far as that can be seen: words drawn as outlines or pictures.
    ///
    /// `closed` says the content ended the replacement (its `EMC`). One it never closed (the page
    /// or its content ended first, or an unclosed inner sequence used up its `EMC`) has no known
    /// extent: when its glyphs fall on several lines it would hide every later line of the page,
    /// so they keep their own text.
    fn end_actual_text(&mut self, closed: bool) {
        let Some((_, text, drawn, vertical)) = self.actual.take() else { return };
        // The replacement stands for the glyphs it marks, and a stroked copy of them adds nothing.
        self.strokes.end(true);
        let repeat = repeat_mask(drawn.len(), &std::mem::take(&mut self.strokes.span));
        let (mut drawn, mut vertical) = (without_repeats(drawn, &repeat), without_repeats(vertical, &repeat));
        let painted = self.painted.take();
        let paint_filtered = std::mem::take(&mut self.paint_filtered);
        let paint_cropped = std::mem::take(&mut self.paint_cropped);
        let cropped = std::mem::take(&mut self.actual_cropped);
        if std::mem::take(&mut self.actual_filtered) {
            // ActualText has no mapping from replacement words to individual glyphs. A mixed
            // span cannot be filtered honestly; a wholly excluded span can simply be omitted.
            self.partial_replacement |= !drawn.is_empty();
            return;
        }
        // Before the paint: a span whose glyphs the crop box took has none left, yet it marks
        // glyphs, so its paint doesn't place it.
        if cropped {
            self.glyphs.extend(drawn.into_iter().filter(|d| !d.2.text.chars().all(|c| c.is_control())));
            return;
        }
        if drawn.is_empty()
            && !self.filter.painted
            && let Some(stand_in) = painted.and_then(Painted::glyph)
        {
            // The paint places it, so paint left out mixes it as excluded glyphs would.
            if paint_filtered {
                self.partial_replacement = true;
                return;
            }
            // Its words may be among what the crop box hides, as with a glyph cropped away.
            if paint_cropped {
                return;
            }
            drawn.push(stand_in);
            vertical.push(false);
        }
        let Some(glyph) = merge_lines(&drawn, &vertical, text.clone()).filter(|(_, all)| closed || *all).map(|(glyph, _)| glyph) else {
            self.glyphs.extend(drawn.into_iter().filter(|d| !d.2.text.chars().all(char::is_control)));
            return;
        };
        let originals = drawn.iter().filter(|d| !d.2.text.chars().all(char::is_control)).map(|d| (d.2.text.clone(), d.2.rect)).collect();
        let at = if text.chars().all(char::is_control) {
            None
        } else {
            self.glyphs.push(glyph);
            self.strokes.from = self.glyphs.len();
            Some(self.glyphs.len() - 1)
        };
        self.replaced.push(Replaced { at, text, originals });
    }

    /// Record view-space box `b`, drawn with `transform`, as painted by the open `/ActualText`
    /// replacement, cut to the visible area (the crop box, and the clip in force); paint wholly
    /// outside the crop box, or that an exclusion leaves out (`excluded`), only marks the
    /// replacement.
    fn paint(&mut self, b: Rect, transform: Affine, excluded: bool) {
        // Wholly outside the crop box, as a glyph dropped there is: the replacement can't be read.
        let Some(on_page) = cut(b, self.page) else {
            self.paint_cropped = true;
            return;
        };
        // Clipped away entirely: nothing of it shows.
        let Some(seen) = self.clips.last().map_or(Some(on_page), |c| cut(on_page, *c)) else { return };
        if excluded {
            self.paint_filtered = true;
        } else {
            self.painted.get_or_insert_with(|| Painted::new(transform)).add(seen);
        }
    }

    /// Ends the page. Some producers draw text twice, the copy for an outline, shadow or
    /// glow, and mark only one drawing with `/ActualText` (Canva). The unmarked redraw of a
    /// replacement's glyphs (the same text at the same places, in content order) takes the same
    /// replacement, so the two read alike and line layout drops the copy as a redraw. A stroked
    /// copy of filled text (`StrokePass`) can be part of such a redraw, so it is left out only
    /// after them; and a redraw stroked glyph by glyph has its fills and strokes take turns, so
    /// such strokes may lie between a redraw's glyphs.
    pub(super) fn finish(&mut self) {
        self.end_actual_text(false);
        self.strokes.end(false);
        let repeat = repeat_mask(self.glyphs.len(), &std::mem::take(&mut self.strokes.page));
        if self.replaced.is_empty() {
            self.glyphs = without_repeats(std::mem::take(&mut self.glyphs), &repeat);
            return;
        }
        let mut taken = vec![false; self.glyphs.len()];
        for at in self.replaced.iter().filter_map(|r| r.at) {
            if let Some(t) = taken.get_mut(at) {
                *t = true;
            }
        }
        let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        for (i, g) in self.glyphs.iter().enumerate() {
            if !taken.get(i).copied().unwrap_or(true) {
                grid.entry((cell(g.2.rect[0]), cell(g.2.rect[1]))).or_default().push(i);
            }
        }
        // Redraws found: the glyphs, in order, and the replacement standing for them.
        let mut redraws: Vec<(Vec<usize>, usize)> = Vec::new();
        let mut budget = MAX_REDRAW_WORK;
        'replacements: for (k, r) in self.replaced.iter().enumerate() {
            let Some((_, rect)) = r.originals.first() else { continue };
            let tol = redraw_tolerance(rect);
            let (x0, x1, y0, y1) = (cell(rect[0] - tol), cell(rect[0] + tol), cell(rect[1] - tol), cell(rect[1] + tol));
            if x1.saturating_sub(x0).saturating_add(1).saturating_mul(y1.saturating_sub(y0).saturating_add(1)) > MAX_CELLS {
                continue;
            }
            // Places that lead to no redraw: a glyph and how many replaced glyphs were found before
            // it. Past the first glyph the way on from a place depends only on the glyphs still
            // free, so each is tried once until a redraw takes some.
            let mut dead: HashSet<(usize, usize)> = HashSet::new();
            for key in (x0..=x1).flat_map(|x| (y0..=y1).map(move |y| (x, y))) {
                let Some(rest) = budget.checked_sub(1) else { break 'replacements };
                budget = rest;
                for &i in grid.get(&key).map_or(&[][..], Vec::as_slice) {
                    // The redraw from `i`, in content order: a free glyph with the next replaced
                    // glyph's text at its place takes it. A stroke of a repeat that doesn't is
                    // passed over, so a redraw filled and stroked glyph by glyph is found by its
                    // fills and one that needs a stroke takes it; any other glyph ends the redraw.
                    // A stroke of a repeat that fits after the first glyph is passed over first,
                    // as it may also fit the glyph after; if that way ends, it is taken instead.
                    let mut run = Vec::new();
                    // The places walked, and for each stroke passed over, where it is among them.
                    let mut trail: Vec<(usize, usize)> = Vec::new();
                    let mut passed: Vec<(usize, usize, usize)> = Vec::new();
                    let mut j = i;
                    while let Some((text, o)) = r.originals.get(run.len()) {
                        let Some(rest) = budget.checked_sub(1) else { break 'replacements };
                        budget = rest;
                        let place = (j, run.len());
                        let fits = self.glyphs.get(j).is_some_and(|g| {
                            let tol = redraw_tolerance(o);
                            let free = !taken.get(j).copied().unwrap_or(true);
                            free && g.2.text == *text && (g.2.rect[0] - o[0]).abs() < tol && (g.2.rect[1] - o[1]).abs() < tol
                        });
                        let is_repeat = repeat.get(j).copied().unwrap_or(false);
                        let known_dead = place.1 > 0 && dead.contains(&place);
                        if !known_dead {
                            trail.push(place);
                        }
                        if known_dead || !(fits || is_repeat) || j >= self.glyphs.len() {
                            // A dead end: back to the last stroke passed over, which is taken.
                            // Every place walked since it leads nowhere.
                            let back = passed.pop();
                            let from = back.map_or(0, |(_, _, at)| at.saturating_add(1));
                            dead.extend(trail.drain(from..).filter(|p| p.1 > 0));
                            let Some((back, len, _)) = back else { break };
                            run.truncate(len);
                            run.push(back);
                            j = back;
                        } else if fits && is_repeat && j != i {
                            passed.push((j, run.len(), trail.len().saturating_sub(1)));
                        } else if fits {
                            run.push(j);
                        }
                        j = j.saturating_add(1);
                    }
                    if run.len() != r.originals.len() {
                        continue;
                    }
                    for &j in &run {
                        if let Some(t) = taken.get_mut(j) {
                            *t = true;
                        }
                    }
                    dead.clear();
                    redraws.push((run, k));
                }
            }
        }
        if redraws.is_empty() {
            self.glyphs = without_repeats(std::mem::take(&mut self.glyphs), &repeat);
            return;
        }
        let glyphs = std::mem::take(&mut self.glyphs);
        // The redraw each glyph belongs to; a redraw is read where its first glyph is.
        let mut owner = vec![None; glyphs.len()];
        for (n, (run, _)) in redraws.iter().enumerate() {
            for &j in run {
                if let Some(o) = owner.get_mut(j) {
                    *o = Some(n);
                }
            }
        }
        let mut text_left = MAX_REDRAW_TEXT;
        for (i, g) in glyphs.iter().enumerate() {
            let Some((run, k)) = owner.get(i).copied().flatten().and_then(|n| redraws.get(n)) else {
                if !repeat.get(i).copied().unwrap_or(false) {
                    self.glyphs.push(g.clone());
                }
                continue;
            };
            if run.first() != Some(&i) {
                continue;
            }
            // A redraw that keeps its glyphs keeps them without the strokes of repeats.
            let kept = run.iter().filter(|&&j| !repeat.get(j).copied().unwrap_or(false)).filter_map(|&j| glyphs.get(j).cloned());
            let replacement = self.replaced.get(*k).map_or("", |r| r.text.as_str());
            // Each redraw takes its own copy of the replacement, and one long replacement can
            // have many redraws: past the budget a redraw keeps its glyphs, as past the work budget.
            let Some(left) = text_left.checked_sub(replacement.len()) else {
                self.glyphs.extend(kept);
                continue;
            };
            text_left = left;
            let text = replacement.to_owned();
            #[cfg(test)]
            REDRAW_TEXT_BYTES.with(|c| c.set(c.get() + text.len()));
            if !text.chars().all(char::is_control) {
                let drawn: Vec<Drawn> = run.iter().filter_map(|&j| glyphs.get(j).cloned()).collect();
                match merge(&drawn, &[], text) {
                    Some(glyph) => self.glyphs.push(glyph),
                    None => self.glyphs.extend(kept),
                }
            }
        }
    }
}

/// `text` with each Latin compatibility ligature (U+FB00–U+FB06: ff, fi, fl, ffi, ffl, long s t,
/// st) written as the letters it stands for, their compatibility decomposition. A font whose
/// encoding names a ligature glyph (`/fi`) reads as the ligature character, and copied or searched
/// text wants the letters, as a ToUnicode map gives them (ISO 32000-2 §9.10.3 maps the ff, fi and
/// ffl glyphs to "LATIN SMALL LETTER F … I"). Nothing else is normalised. The glyph keeps its one
/// box: the PDF gives no position for the letters inside it.
pub(super) fn ligature_letters(text: String) -> String {
    let letters = |c: char| match c {
        '\u{FB00}' => Some("ff"),
        '\u{FB01}' => Some("fi"),
        '\u{FB02}' => Some("fl"),
        '\u{FB03}' => Some("ffi"),
        '\u{FB04}' => Some("ffl"),
        '\u{FB05}' | '\u{FB06}' => Some("st"),
        _ => None,
    };
    if !text.chars().any(|c| letters(c).is_some()) {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match letters(c) {
            Some(s) => out.push_str(s),
            None => out.push(c),
        }
    }
    out
}

/// Whether `PDFCRAFT_TEXT_DEBUG` is set. `draw_glyph` runs once per glyph and `getenv` scans the
/// whole environment under a lock, so read it once.
fn text_debug() -> bool {
    static DEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEBUG.get_or_init(|| std::env::var_os("PDFCRAFT_TEXT_DEBUG").is_some())
}

impl<'a> Device<'a> for TextDevice {
    fn set_soft_mask(&mut self, _: Option<SoftMask<'a>>) {}
    fn set_blend_mode(&mut self, _: BlendMode) {}
    fn draw_path(&mut self, path: &BezPath, transform: Affine, _: &Paint<'a>, _: &PathDrawMode) {
        // A path is no text, but it places an `/ActualText` replacement that marks no glyph.
        if self.actual.is_some()
            && let Some(b) = control_box(path, transform)
        {
            self.paint(b, transform, self.excluded_depth.is_some());
        }
    }
    fn push_clip_path(&mut self, clip: &ClipPath) {
        // Clip paths arrive in view space. NaN edges (a damaged clip) leave that edge unclipped.
        let b = clip.path.bounding_box();
        let visible = match self.clips.last() {
            Some(c) => Rect::new(c.x0.max(b.x0), c.y0.max(b.y0), c.x1.min(b.x1), c.y1.min(b.y1)),
            None => b,
        };
        self.clips.push(visible);
    }
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}
    fn draw_glyph(&mut self, glyph: &Glyph<'a>, transform: Affine, glyph_transform: Affine, _: &Paint<'a>, mode: &GlyphDrawMode) {
        if self.excluded_depth.is_some() || (self.filter.images && matches!(mode, GlyphDrawMode::Invisible)) {
            self.actual_filtered |= self.actual.is_some();
            return;
        }
        // Inside an `/ActualText` replacement only the glyph's box matters.
        let replaced = self.actual.is_some();
        let text = match glyph.as_unicode() {
            Some(craft_pdf::interpret::hayro_cmap::BfString::Char(c)) => c.to_string(),
            Some(craft_pdf::interpret::hayro_cmap::BfString::String(s)) => s,
            None if replaced => String::new(),
            None => {
                if text_debug() {
                    eprintln!(
                        "NOUNICODE {} {:?}",
                        if matches!(glyph, Glyph::Type3(_)) { "t3" } else { "ol" },
                        (transform * glyph_transform).as_coeffs()
                    );
                }
                return;
            }
        };
        if !replaced && text.chars().all(char::is_control) {
            return;
        }
        let text = ligature_letters(text);
        // Glyph space → view space. Glyph space uses 1000 units per em for outline glyphs; the em
        // box spans descender (−200) to ascender (800), the advance gives the width.
        let t = transform * glyph_transform;
        if text_debug() {
            let kind = if matches!(glyph, Glyph::Type3(_)) { "t3" } else { "ol" };
            eprintln!("{kind} {text:?} transform={:?} glyph_transform={:?}", transform.as_coeffs(), glyph_transform.as_coeffs());
        }
        let advance = match glyph {
            // A vertical font's advance runs down the column; across it, the glyph is as wide as
            // its horizontal width w0, centred on the column by default (ISO 32000-2 §9.7.4.3). Taking
            // the outline's width instead gave a column of Latin letters boxes of uneven widths,
            // off its centre, and a narrow letter cut the line's gap allowance below the spacing
            // of widely tracked text, so the column fell apart into lines.
            Glyph::Outline(g) => g
                .vertical_glyph_width()
                .or_else(|| g.advance_width())
                .filter(|a| a.is_finite() && *a > 0.0)
                .map(f64::from)
                .unwrap_or_else(|| g.outline().bounding_box().width().max(500.0)),
            Glyph::Type3(g) => g.advance_width().filter(|a| a.is_finite() && *a > 0.0).map(f64::from).unwrap_or(600.0),
        };
        // The baseline direction in view space (y down).
        let coefficients = t.as_coeffs();
        let upright = matches!(glyph, Glyph::Outline(g) if g.is_vertical());
        let (dx, dy) = if upright {
            // PDF vertical fonts advance along negative glyph-space y (WMode 1), while
            // keeping the glyph outline upright. Its x axis is not the writing direction.
            (-coefficients[2], -coefficients[3])
        } else {
            (coefficients[0], coefficients[1])
        };
        let dir = quarter_turn(dx, dy);
        let em = Rect::new(0.0, -200.0, advance, 800.0);
        let corners = if matches!(glyph, Glyph::Outline(g) if g.is_vertical()) {
            [(em.x0, em.y1), (em.x0, em.y0), (em.x1, em.y0), (em.x1, em.y1)]
        } else {
            [(em.x0, em.y0), (em.x1, em.y0), (em.x1, em.y1), (em.x0, em.y1)]
        }
        .map(|(x, y)| t * kurbo::Point::new(x, y));
        let b = corners.iter().fold(Rect::new(f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), |b, p| {
            Rect::new(b.x0.min(p.x), b.y0.min(p.y), b.x1.max(p.x), b.y1.max(p.y))
        });
        let outside_crop = b.x0.max(self.page.x0) >= b.x1.min(self.page.x1) || b.y0.max(self.page.y0) >= b.y1.min(self.page.y1);
        if !(b.x0.is_finite() && b.y0.is_finite() && b.x1.is_finite() && b.y1.is_finite())
            || b.width() > MAX_GLYPH_EXTENT
            || b.height() > MAX_GLYPH_EXTENT
            || outside_crop
        {
            self.actual_cropped |= replaced && outside_crop;
            return;
        }
        let length = dx.hypot(dy);
        let direction = if length.is_finite() && length > 0.0 { [dx / length, dy / length] } else { [1.0, 0.0] };
        // A glyph whose Unicode is several characters (a ligature such as "ffi") stays one glyph
        // with its own box: the PDF gives no position for the characters inside it.
        let glyph = TextGlyph {
            text,
            rect: [b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32],
            quad: corners.map(|p| [p.x as f32, p.y as f32]),
            direction: direction.map(|d| d as f32),
        };
        let stroke = matches!(mode, GlyphDrawMode::Stroke(_));
        if !stroke {
            self.strokes.end(self.actual.is_some());
            self.strokes.after_fill = true;
        }
        let d = (dir, direction, glyph);
        match &mut self.actual {
            Some((_, _, drawn, vertical)) => {
                // Each glyph drawn, a stroke too, keeps its place in both lists.
                vertical.push(upright);
                if stroke {
                    self.strokes.stroke(drawn, 0, true, d);
                } else {
                    drawn.push(d);
                }
            }
            None if stroke => {
                let from = self.strokes.from;
                self.strokes.stroke(&mut self.glyphs, from, false, d);
            }
            None => self.glyphs.push(d),
        }
    }
    fn draw_image(&mut self, image: Image<'a, '_>, transform: Affine) {
        // A picture of words, like an outline, places a replacement that marks no glyph; with
        // images excluded, it is not counted.
        if self.actual.is_none() {
            return;
        }
        // The transform places the picture's pixels, not a unit square.
        let (w, h) = (f64::from(image.width()), f64::from(image.height()));
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| transform * kurbo::Point::new(x, y));
        let [a, b, c, d] = corners;
        if corners.iter().all(|p| p.is_finite()) {
            self.paint(Rect::from_points(a, c).union_pt(b).union_pt(d), transform, self.excluded_depth.is_some() || self.filter.images);
        }
    }
    fn pop_clip_path(&mut self) {
        self.clips.pop();
    }
    fn pop_transparency_group(&mut self) {}
    fn begin_marked_content(&mut self, tag: &[u8], mcid: Option<i32>) {
        self.depth = self.depth.saturating_add(1);
        if self.excluded_depth.is_none() && self.filter.excludes(tag, mcid) {
            self.excluded_depth = Some(self.depth);
        }
    }
    fn actual_text(&mut self, text: &[u8]) {
        // A replacement nested in another is already covered by the outer one.
        if self.actual.is_none() && self.excluded_depth.is_none() && text.len() <= self.actual_budget {
            let raw = text.len();
            let text = pdfcraft_cos::PdfString::literal(text).to_text();
            // The raw bytes read, or the two copies kept, whichever is more (and never nothing).
            let charge = raw.max(text.len().saturating_mul(2)).max(1);
            if charge > self.actual_budget {
                // too much for what is left: no replacement is opened, and the bytes read are still spent
                self.actual_budget = self.actual_budget.saturating_sub(raw.max(1));
                return;
            }
            self.actual_budget -= charge;
            self.strokes.end(false);
            self.actual = Some((self.depth, text, Vec::new(), Vec::new()));
        }
    }
    fn end_marked_content(&mut self) {
        if self.actual.as_ref().is_some_and(|(depth, _, _, _)| *depth == self.depth) {
            self.end_actual_text(true);
        }
        if self.excluded_depth == Some(self.depth) {
            self.excluded_depth = None;
        }
        self.depth = self.depth.saturating_sub(1);
    }
    fn begin_annotations(&mut self) {
        // A replacement the page content never closed ends with it: the annotations drawn next
        // are not part of it.
        self.end_actual_text(false);
    }
}

/// Extract the text of one page. Panics inside the interpreter are the caller's to catch.
pub(crate) fn extract_page(pdf: &Pdf, page: usize, settings: &InterpreterSettings) -> Option<PageText> {
    extract_page_filtered(pdf, page, settings, TextFilter::default()).ok()
}

pub(crate) fn extract_page_filtered(pdf: &Pdf, page: usize, settings: &InterpreterSettings, filter: TextFilter) -> Result<PageText, String> {
    let pages = pdf.pages();
    let p = pages.get(page).ok_or("the page could not be read")?;
    let (w, h) = p.render_dimensions();
    let cache = InterpreterCache::new();
    // Annotation appearances are included: form-field values and comment text are searchable,
    // as in Acrobat, and match what other extractors report.
    // The interpreter says when the content was cut at its limits (#623): the text is then
    // marked incomplete, and the caller's own sink still hears it.
    let cut = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let settings = {
        let flag = cut.clone();
        let inner = settings.warning_sink.clone();
        InterpreterSettings {
            warning_sink: std::sync::Arc::new(move |warning| {
                if matches!(warning, InterpreterWarning::ContentTruncated) {
                    flag.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                inner(warning);
            }),
            ..settings.clone()
        }
    };
    let initial = p.initial_transform(true).to_kurbo();
    let c = p.intersected_crop_box();
    let mut ctx = Context::new(initial, Rect::new(0.0, 0.0, f64::from(w), f64::from(h)), &cache, p.xref(), settings);
    let mut dev = TextDevice::new();
    dev.page = initial.transform_rect_bbox(Rect::new(c.x0, c.y0, c.x1, c.y1));
    dev.filter = filter;
    interpret_page(p, &mut ctx, &mut dev);
    // A replacement the content never closed ends with the page.
    dev.finish();
    if dev.partial_replacement {
        return Err("a replacement text span mixes included and excluded content; disable the exclusions to count this page".into());
    }
    let glyphs = dev.glyphs;
    // Text on a curved path: glyphs that each continue the previous one's line while the
    // direction turns. Each such run is one line.
    let turned = |u: [f64; 2]| u[0].abs().min(u[1].abs()) > DIRECTION_TOLERANCE;
    let mut in_curve = vec![false; glyphs.len()];
    // Turned text: curved runs, and straight flows along one writing direction. The two are kept
    // apart so finding a glyph's direction scans only the directions (a few dozen at most: each
    // differs from the others by more than the tolerance), not every curved run.
    let mut curves: Vec<Vec<usize>> = Vec::new();
    let mut straight: Vec<([f64; 2], Vec<usize>)> = Vec::new();
    let mut start = 0;
    for end in 1..=glyphs.len() {
        if end < glyphs.len() && continues(&glyphs[end - 1], &glyphs[end]) {
            continue;
        }
        let run = &glyphs[start..end];
        if run.iter().any(|g| turned(g.1)) && run.iter().any(|g| !compatible(run[0].1, g.1)) {
            in_curve[start..end].fill(true);
            curves.push((start..end).collect());
        }
        start = end;
    }
    let mut quarters: [Vec<usize>; 4] = Default::default();
    for (i, (quarter, u, _)) in glyphs.iter().enumerate() {
        if in_curve[i] {
            continue;
        }
        if !turned(*u) {
            if let Some(q) = quarters.get_mut(*quarter) {
                q.push(i);
            }
        } else if let Some((_, ids)) = straight.iter_mut().find(|(d, _)| compatible(*d, *u)) {
            ids.push(i);
        } else {
            straight.push((*u, vec![i]));
        }
    }
    // A horizontal heading must not force a vertical body back into horizontal line grouping.
    // Group each writing direction independently, then join flows from their topmost position.
    let upright = |quarters: [Vec<usize>; 4]| {
        let mut flows: Vec<Flow> = quarters
            .into_iter()
            .enumerate()
            .filter(|(_, ids)| !ids.is_empty())
            .map(|(quarter, ids)| {
                let rects = ids.iter().map(|&i| to_upright(glyphs[i].2.rect, quarter as u8, w, h)).collect();
                arrange_flow(&glyphs, ids, rects, Some(quarter as u8))
            })
            .collect();
        flows.sort_by(|a, b| a.top.total_cmp(&b.top));
        flows
    };
    let mut flows = upright(quarters);
    let (main, mut inline, place) = turned_lines_in_place(&glyphs, &mut flows);
    let mut extra: Vec<Flow> = curves
        .into_iter()
        .map(|ids| (None, ids))
        .chain(straight.into_iter().map(|(u, ids)| (Some(u), ids)))
        .map(|(u, ids)| {
            let rects = match u {
                // Turned text is laid out along its own baseline.
                Some(u) => ids.iter().map(|&i| along_baseline(&glyphs[i].2.quad, u).map(|c| c as f32)).collect(),
                None => unrolled(ids.iter().map(|&i| &glyphs[i])),
            };
            arrange_flow(&glyphs, ids, rects, None)
        })
        .collect();
    // Turned text takes the place in the reading order where laying it out among the nearest
    // quarter turn's text puts its first glyph.
    let mut rank = Vec::new();
    if !extra.is_empty() {
        rank = vec![usize::MAX; glyphs.len()];
        let mut nearest: [Vec<usize>; 4] = Default::default();
        for (i, g) in glyphs.iter().enumerate() {
            if let Some(q) = nearest.get_mut(g.0) {
                q.push(i);
            }
        }
        for (r, i) in upright(nearest).into_iter().flat_map(|f| f.ids).enumerate() {
            rank[i] = r;
        }
    }
    let first = |ids: &[usize]| ids.iter().filter_map(|&i| rank.get(i).copied()).min().unwrap_or(usize::MAX);
    extra.sort_by_key(|f| first(&f.ids));
    let mut extra = extra.into_iter().peekable();
    let mut slots: Vec<Option<TextGlyph>> = glyphs.into_iter().map(|g| Some(g.2)).collect();
    let mut text = PageText::default();
    let mut emit = |text: &mut PageText, ids: &[usize], line_of: &[u32], space_before: &[bool], quarter: Option<u8>| {
        let offset = text.line_of.last().map_or(0, |line| line.saturating_add(1));
        for ((&i, &line), &space) in ids.iter().zip(line_of).zip(space_before) {
            let Some(mut g) = slots.get_mut(i).and_then(Option::take) else { continue };
            if let Some(quarter) = quarter {
                g.rect = from_upright(to_upright(g.rect, quarter, w, h), quarter, w, h);
            }
            text.glyphs.push(g);
            text.line_of.push(line.saturating_add(offset));
            text.space_before.push(space);
        }
    };
    let placed = |ids: &[usize]| ids.iter().filter_map(|&i| place.get(i).copied()).min().unwrap_or(usize::MAX);
    for (fi, flow) in flows.into_iter().enumerate() {
        let mut k = 0;
        while k < flow.ids.len() {
            let line = flow.line_of[k];
            let end = flow.line_of[k..].iter().position(|l| *l != line).map_or(flow.ids.len(), |n| k + n);
            let before = first(&flow.ids[k..end]);
            while let Some(f) = extra.next_if(|f| first(&f.ids) < before) {
                emit(&mut text, &f.ids, &f.line_of, &f.space_before, None);
            }
            if Some(fi) == main {
                let at = placed(&flow.ids[k..end]);
                while let Some(l) = inline.next_if(|l| l.at < at) {
                    emit(&mut text, &l.ids, &vec![0; l.ids.len()], &l.space_before, l.quarter);
                }
            }
            emit(&mut text, &flow.ids[k..end], &vec![0; end - k], &flow.space_before[k..end], flow.quarter);
            k = end;
        }
        if Some(fi) == main {
            for l in inline.by_ref() {
                emit(&mut text, &l.ids, &vec![0; l.ids.len()], &l.space_before, l.quarter);
            }
        }
    }
    for f in extra {
        emit(&mut text, &f.ids, &f.line_of, &f.space_before, None);
    }
    text.truncated = cut.load(std::sync::atomic::Ordering::Relaxed);
    Ok(text)
}

/// A line turned a quarter from the page's main text, read in place among it.
struct InPlace {
    /// Where laying it out with the main text puts its first glyph.
    at: usize,
    ids: Vec<usize>,
    space_before: Vec<bool>,
    /// The quarter turn of the flow it came from.
    quarter: Option<u8>,
}

/// Takes out of `flows` the lines that are turned a quarter from the page's main text (the unturned flow, when it
/// holds more glyphs than any other) and sit inside that text's area: a label set upwards beside a row, a turned
/// table heading. Each is placed where laying it out among the main text, by its box on the page, puts its first
/// glyph, rather than after all the main text. Lines outside the area (a stamp in the margin) and every other flow
/// keep their place, as does a page whose main text is vertical.
///
/// Returns the main flow's index, the lines in place order, and each glyph's place in that layout.
fn turned_lines_in_place(glyphs: &[Drawn], flows: &mut [Flow]) -> (Option<usize>, std::iter::Peekable<std::vec::IntoIter<InPlace>>, Vec<usize>) {
    let nothing = || (None, Vec::new().into_iter().peekable(), Vec::new());
    let Some((main, size)) = flows.iter().enumerate().find(|(_, f)| f.quarter == Some(0)).map(|(i, f)| (i, f.ids.len())) else { return nothing() };
    if flows.iter().enumerate().any(|(i, f)| i != main && f.ids.len() >= size) {
        return nothing();
    }
    let rect = |i: usize| glyphs.get(i).map_or([0.0; 4], |g| g.2.rect);
    let bounds = |ids: &[usize]| {
        let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        for &i in ids {
            union(&mut b, &rect(i));
        }
        b
    };
    let Some(area) = flows.get(main).map(|f| bounds(&f.ids)) else { return nothing() };
    let mut lines = Vec::new();
    for (fi, flow) in flows.iter_mut().enumerate() {
        // Upside-down text (a half turn) is not turned a quarter, and keeps its own flow.
        if fi == main || !matches!(flow.quarter, Some(1 | 3)) {
            continue;
        }
        let (mut ids, mut line_of, mut space_before) = (Vec::new(), Vec::new(), Vec::new());
        let mut k = 0;
        while let Some(&line) = flow.line_of.get(k) {
            let end = flow.line_of.get(k..).and_then(|rest| rest.iter().position(|l| *l != line)).map_or(flow.line_of.len(), |n| k + n);
            let (Some(line_ids), Some(line_spaces)) = (flow.ids.get(k..end), flow.space_before.get(k..end)) else { break };
            let b = bounds(line_ids);
            let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
            if (area[0]..=area[2]).contains(&cx) && (area[1]..=area[3]).contains(&cy) {
                lines.push(InPlace { at: usize::MAX, ids: line_ids.to_vec(), space_before: line_spaces.to_vec(), quarter: flow.quarter });
            } else {
                ids.extend_from_slice(line_ids);
                line_of.extend(std::iter::repeat_n(line, line_ids.len()));
                space_before.extend_from_slice(line_spaces);
            }
            k = end;
        }
        (flow.ids, flow.line_of, flow.space_before) = (ids, line_of, space_before);
    }
    if lines.is_empty() {
        return nothing();
    }
    let ids: Vec<usize> =
        flows.get(main).map_or(&[][..], |f| &f.ids[..]).iter().copied().chain(lines.iter().flat_map(|l| l.ids.iter().copied())).collect();
    let rects = ids.iter().map(|&i| rect(i)).collect();
    let mut place = vec![usize::MAX; glyphs.len()];
    for (r, i) in arrange_flow(glyphs, ids, rects, Some(0)).ids.into_iter().enumerate() {
        if let Some(p) = place.get_mut(i) {
            *p = r;
        }
    }
    for l in &mut lines {
        l.at = l.ids.iter().filter_map(|&i| place.get(i).copied()).min().unwrap_or(usize::MAX);
    }
    lines.sort_by_key(|l| l.at);
    (Some(main), lines.into_iter().peekable(), place)
}
