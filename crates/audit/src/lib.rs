//! Verification tooling: audit a document for faux redactions.
//!
//! [`audit_redactions`] finds *faux redactions* — opaque filled rectangles drawn over text
//! that is still extractable underneath — and redaction annotations that were marked but
//! never applied. A properly applied redaction removes the text, so it never flags.
//!
//! A rectangle counts as a cover only when it was painted strictly *after* the text it
//! overlaps, and only when it is dark enough against the text's color to make the text
//! unreadable (WCAG contrast below 3.0). Page backgrounds, table shading and highlight
//! marks are therefore not flagged. A white (or nearly white) opaque rectangle painted after
//! dark text hides it just as well, the way forms are "whited out"; that is reported as its
//! own kind, [`FindingKind::HiddenUnderWhite`], so callers can decide (#2385).
//!
//! Covers come from the page content — `re` rectangles and closed `m`/`l` subpaths whose
//! four corners form an axis-aligned rectangle in user space (#1510), every such subpath of a
//! filled path counting, with the holes the even-odd rule or opposite windings cut out of
//! overlapping ones, filled opaquely, and a
//! thick opaque stroke along one axis (a "marker" line, its round or square caps included) — and
//! from the annotations: an opaque `/Highlight` dark enough to hide the text under it (#2385), and
//! an opaque filled `/Square` likewise, or white (#2854). A `/Redact` mark is reported whatever its
//! flags: Hidden or NoView hides the mark, not the text.
//!
//! Detection limits (documented, not hidden): other filled paths, slanted or bent strokes,
//! shadings and patterns are not considered; a cover drawn with a translucent ExtGState
//! (`/ca`, `/CA < 1`) or a highlight or square with `/CA < 1` is not flagged; annotation rectangles are
//! compared in unrotated user space, so pages with `/Rotate` may misalign; covers inside form
//! XObjects are found, but only text drawn directly in the page content is checked under them,
//! so text inside a form XObject is not audited; a `/Highlight` is judged by its own
//! `/QuadPoints`, `/C` and `/CA`, never by its appearance stream (`/AP`), so a finding can differ
//! from what a viewer paints.
//!
//! The audit fails closed: any content that cannot be read (an undecodable content stream,
//! malformed annotations, form XObjects nested deeper than 32 or in a cycle) is an error, never
//! an empty finding list.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use pdfcraft_cos::{Dict, Document};
use pdfcraft_edit::TextLine;

mod cover;

#[cfg(test)]
mod tests;

/// What the audit found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindingKind {
    /// An opaque dark cover (a filled rectangle, a thick stroke, a highlight annotation) hides
    /// text that is still extractable.
    CoveredText,
    /// A `/Redact` annotation was placed but never applied: the text is untouched.
    UnappliedMark,
    /// A white (or nearly white) opaque rectangle painted after text, or a white filled square
    /// annotation over it, hides it: the text is invisible on the page and still extractable (a
    /// "whited out" form).
    HiddenUnderWhite,
}

impl FindingKind {
    /// The stable machine-readable ID for this finding class.
    ///
    /// These strings are the crate's public vocabulary: they appear in CLI output and are
    /// the IDs a future machine-readable format would serialize. Do not rename them;
    /// add a new variant instead.
    pub fn id(self) -> &'static str {
        match self {
            FindingKind::CoveredText => "covered-text",
            FindingKind::UnappliedMark => "unapplied-mark",
            FindingKind::HiddenUnderWhite => "hidden-under-white",
        }
    }
}

/// One audit finding.
#[derive(Clone, Debug, PartialEq)]
pub struct AuditFinding {
    /// 0-based page index.
    pub page: usize,
    pub kind: FindingKind,
    /// The covering rectangle (or the mark's rectangle), in page user space, normalized so
    /// `rect[0] <= rect[2]` and `rect[1] <= rect[3]`.
    pub rect: [f64; 4],
    /// The extractable text the cover hides, lines joined with single spaces and trimmed.
    /// Empty when the document's permissions withhold copying (see [`audit_redactions`]).
    pub covered_text: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    #[error("page {0}: {1}")]
    Text(usize, String),
    #[error("content walk exceeded the operator bound")]
    TooManyOps,
    #[error("filled paths overlap in more ways than the audit works out")]
    TooMuchPathWork,
    #[error("form XObjects nest deeper than the audit follows")]
    TooDeep,
    #[error("content walk entered more form XObjects than the audit follows")]
    TooManyForms,
    #[error("page has a malformed /Annots entry")]
    BadAnnots,
    #[error("page has more covers and text lines than the audit compares")]
    TooManyComparisons,
    #[error("covered text exceeds the audit's report budget")]
    TooMuchOutput,
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
    #[error(transparent)]
    Edit(#[from] pdfcraft_edit::EditError),
}

/// Fraction of a text line's ink (the area of its words), or of its box, that must lie under a
/// cover to count as hidden (see [`covers`]).
const COVER_FRACTION: f64 = 0.4;
/// Fraction of one word's area that must lie under a cover to count as hidden on its own, however
/// long the line around it (see [`covers`]).
const WORD_FRACTION: f64 = 0.5;
/// WCAG contrast ratio below which the text is unreadable against the cover.
const COVER_CONTRAST: f64 = 3.0;
/// Relative luminance from which an opaque cover counts as white (white is 1.0; `0.9 g`, the
/// kind of shading a table has, is 0.79): dark text under it is gone, not shaded.
const WHITE_LUMINANCE: f64 = 0.9;
/// Minimum unmodeled stroke width (pt) that may match a single narrow word rather than the whole
/// line's thickness, keeping standard 1–2 pt borders unflagged over narrow single-letter words.
const MIN_WORD_STROKE_WIDTH: f64 = 2.0;
/// Bytes of a hidden line's text read (copied or trimmed) that cost one comparison: a byte scan
/// is far cheaper than a box comparison, but a long padded line under many covers adds up.
const TEXT_BYTES_PER_COMPARISON: usize = 16;
/// Line boxes checked against a cover's area that cost one comparison: the check only finds the
/// lines near the cover, and is far cheaper than comparing it with a line's words.
const BOXES_PER_COMPARISON: usize = 16;

/// Audit every page for faux redactions and unapplied redaction marks. Fails closed: any
/// content that cannot be decoded, or that needs more work or report than the audit's bounds, is
/// returned as an error, never as an empty finding list.
///
/// When the document's permissions withhold copying (ISO 32000-2 Table 22, bit 5), findings are
/// still reported but their `covered_text` is empty: the audit hands out no text that copying
/// would refuse.
pub fn audit_redactions(doc: &Document) -> Result<Vec<AuditFinding>, AuditError> {
    audit(doc, Limits::DEFAULT)
}

/// Work and output bounds for one audit.
#[derive(Clone, Copy)]
struct Limits {
    /// Cover-against-line comparisons per page, for the lines near each cover, counting a line
    /// once per word box it has (at least once), since [`covers`] walks them, and a cover once
    /// per area it paints (a highlight's quads). Finding the lines near a cover costs one per
    /// [`BOXES_PER_COMPARISON`] lines.
    comparisons: usize,
    /// Bytes of covered text the findings report.
    covered_text: usize,
}

impl Limits {
    /// In the worst case every cover is near every line of its page, and each finding repeats the text
    /// it covers, so both grow with the square of the content: a few megabytes of covers over
    /// one long line would otherwise take hours and gigabytes.
    const DEFAULT: Limits = Limits { comparisons: 50_000_000, covered_text: 64 << 20 };
}

/// The work and report the audit has spent against its [`Limits`].
struct Budget {
    limits: Limits,
    comparisons: usize,
    /// For each line of the current page, the union of its boxes checked by `covers` (`None`:
    /// unusable, so every cover is near it) and what comparing one area of a cover with it costs.
    lines: Vec<(Option<[f64; 4]>, usize)>,
    /// Union of every box checked by `covers`. None disables the shortcut.
    text_bounds: Option<[f64; 4]>,
    covered_text: usize,
}

impl Budget {
    /// Resets the comparison count for a page with these `lines`. A line costs its word boxes
    /// or its runs, whichever are more (at least one): a cover check walks the boxes, and the
    /// covered text walks the runs, which can draw no words at all (`( ) Tj`).
    fn start_page(&mut self, lines: &[TextLine]) {
        self.comparisons = 0;
        // A word can reach beyond its line. If any coordinate is unusable, keep the
        // ordinary checks for its line so these filters cannot hide a finding.
        self.lines = lines.iter().map(|l| (bounds(std::iter::once(&l.rect).chain(&l.ink)), l.ink.len().max(l.runs().count()).max(1))).collect();
        self.text_bounds = bounds(lines.iter().flat_map(|l| std::iter::once(&l.rect).chain(&l.ink)));
    }

    /// The text `areas` hide in the `lines` that `hides` ([`covered_words`]), joined with single
    /// spaces, or `None` when they show no text. Without `copying` the text is empty and never
    /// assembled: one long line under many covers would otherwise be copied once per cover,
    /// outside both bounds. A cover wholly outside the text costs one box check per area.
    /// Otherwise only the lines one of its areas might touch are compared, and charged in full
    /// for all its areas: the others can't be hidden, as [`covers`] needs an overlap (#10677).
    fn hidden_text(
        &mut self,
        lines: &[TextLine],
        copying: bool,
        areas: &[[f64; 4]],
        hides: impl Fn(&TextLine) -> bool,
    ) -> Result<Option<String>, AuditError> {
        if lines.is_empty() || areas.is_empty() {
            return Ok(None);
        }
        if let Some(b) = self.text_bounds
            && areas.iter().all(|r| apart(r, &b))
        {
            self.spend(areas.len())?;
            return Ok(None);
        }
        self.spend(lines.len().saturating_mul(areas.len()).div_ceil(BOXES_PER_COMPARISON))?;
        let mut near = Vec::new();
        let mut cost = 0usize;
        for (line, (bounds, line_cost)) in lines.iter().zip(&self.lines) {
            if bounds.is_none_or(|b| areas.iter().any(|r| !apart(r, &b))) {
                near.push(line);
                cost = cost.saturating_add(*line_cost);
            }
        }
        self.spend(cost.saturating_mul(areas.len()))?;
        if !copying {
            let mut hidden = false;
            for line in near.into_iter().filter(|l| hides(l)) {
                // Trimming walks the line's text (padding and all): it costs its bytes.
                self.spend(line.text.len() / TEXT_BYTES_PER_COMPARISON)?;
                if !line.text.trim().is_empty() {
                    hidden = true;
                    break;
                }
            }
            return Ok(hidden.then(String::new));
        }
        let mut covered = String::new();
        for line in near.into_iter().filter(|l| hides(l)) {
            // Copying and trimming the line walks its text once per cover: a long padded
            // line under many covers would otherwise be read far more than its runs suggest.
            self.spend(line.text.len() / TEXT_BYTES_PER_COMPARISON)?;
            if !covered.is_empty() {
                covered.push(' ');
            }
            covered_words(areas, line, &mut covered);
        }
        Ok((!covered.trim().is_empty()).then_some(covered))
    }

    /// Lines in `lines` whose boxes may overlap `areas`, charging both the coarse scan and the
    /// per-line comparison budget (`work_per_line` per line box/run).
    fn near_lines<'a>(&mut self, lines: &'a [TextLine], areas: &[[f64; 4]], work_per_line: usize) -> Result<Vec<&'a TextLine>, AuditError> {
        if lines.is_empty() || areas.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(b) = self.text_bounds
            && areas.iter().all(|r| apart(r, &b))
        {
            self.spend(areas.len())?;
            return Ok(Vec::new());
        }
        self.spend(lines.len().saturating_mul(areas.len()).div_ceil(BOXES_PER_COMPARISON))?;
        let mut near = Vec::new();
        let mut cost = 0usize;
        for (line, (bounds, line_cost)) in lines.iter().zip(&self.lines) {
            if bounds.is_none_or(|b| areas.iter().any(|r| !apart(r, &b))) {
                near.push(line);
                cost = cost.saturating_add(*line_cost);
            }
        }
        self.spend(cost.saturating_mul(work_per_line))?;
        Ok(near)
    }

    /// Classifies whether `mark` hides any non-blank text in `lines` and, when `copying` is
    /// allowed, collects the covered words. The returned [`LineCover`] is identical whether
    /// `copying` is allowed or withheld and regardless of line order, while never assembling
    /// protected text when `copying` is false.
    fn hidden_mark(&mut self, lines: &[TextLine], copying: bool, mark: &Annot) -> Result<Option<(LineCover, String)>, AuditError> {
        let work_per_line = match &mark.kind {
            Mark::Square(SquareCover::Painted(streams)) => streams
                .iter()
                .map(|s| {
                    let n = s.paint_count();
                    n.saturating_mul(n)
                })
                .sum::<usize>()
                .max(1),
            _ => mark.areas.len(),
        };
        let near = self.near_lines(lines, &mark.areas, work_per_line)?;
        if near.is_empty() {
            return Ok(None);
        }
        if copying { self.hidden_mark_copied(&near, mark) } else { self.hidden_mark_withheld(&near, mark) }
    }

    fn hidden_mark_withheld(&mut self, near: &[&TextLine], mark: &Annot) -> Result<Option<(LineCover, String)>, AuditError> {
        let mut found = LineCover::None;
        let mut unused = Vec::new();
        for &line in near {
            let cover = mark_line_cover(mark, line, &mut unused, false);
            if cover == LineCover::None || (cover == LineCover::White && found == LineCover::White) {
                continue;
            }
            // Trimming walks the line's text (padding and all): it costs its bytes.
            self.spend(line.text.len() / TEXT_BYTES_PER_COMPARISON)?;
            if !line.text.trim().is_empty() {
                found = found.merge(cover);
                if found == LineCover::Dark {
                    break;
                }
            }
        }
        Ok((found != LineCover::None).then(|| (found, String::new())))
    }

    fn hidden_mark_copied(&mut self, near: &[&TextLine], mark: &Annot) -> Result<Option<(LineCover, String)>, AuditError> {
        let mut found = LineCover::None;
        let mut covered = String::new();
        let mut hiding_rects = Vec::new();
        for &line in near {
            hiding_rects.clear();
            let cover = mark_line_cover(mark, line, &mut hiding_rects, true);
            if cover == LineCover::None {
                continue;
            }
            self.spend(line.text.len() / TEXT_BYTES_PER_COMPARISON)?;
            if !line.text.trim().is_empty() {
                found = found.merge(cover);
                if !covered.is_empty() {
                    covered.push(' ');
                }
                let word_areas = if hiding_rects.is_empty() { mark.areas.as_slice() } else { hiding_rects.as_slice() };
                covered_words(word_areas, line, &mut covered);
            }
        }
        Ok((found != LineCover::None).then_some((found, covered)))
    }

    /// `n` units of work done against the comparison bound.
    fn spend(&mut self, n: usize) -> Result<(), AuditError> {
        self.comparisons = self.comparisons.saturating_add(n);
        if self.comparisons > self.limits.comparisons {
            return Err(AuditError::TooManyComparisons);
        }
        Ok(())
    }

    /// The text a finding reports for `covered`: none when copying is withheld. Charges what it
    /// reports, and the finding's own record, against the output bound: a finding with no text
    /// (copying withheld, or a shared annotation list on many pages) still takes memory.
    fn report_text(&mut self, covered: String, copying: bool) -> Result<String, AuditError> {
        let reported = if copying { covered } else { String::new() };
        self.covered_text = self.covered_text.saturating_add(reported.len()).saturating_add(std::mem::size_of::<AuditFinding>());
        if self.covered_text > self.limits.covered_text {
            return Err(AuditError::TooMuchOutput);
        }
        Ok(reported)
    }
}

fn audit(doc: &Document, limits: Limits) -> Result<Vec<AuditFinding>, AuditError> {
    let copying = doc.permissions().is_none_or(|p| p.copy());
    let mut budget = Budget { limits, comparisons: 0, lines: Vec::new(), text_bounds: None, covered_text: 0 };
    let mut out = Vec::new();
    for (n, page) in pdfcraft_model::pages(doc).iter().enumerate() {
        let crop = page.crop(doc);
        // The glyphs themselves: `/ActualText` is the file's own claim about them, and an empty
        // or substitute one must not hide text a cover sits on.
        let mut blank_clips = std::collections::HashSet::new();
        let lines = pdfcraft_edit::glyph_text_lines_with_blank_clips(doc, page, &mut blank_clips).map_err(|e| AuditError::Text(n, e.to_string()))?;
        budget.start_page(&lines);
        // 1. Opaque rectangles (filled, or painted by a thick stroke) over extractable text.
        for r in cover::filled_rects(doc, &page.dict, &blank_clips)? {
            if let Some(covered) = budget.hidden_text(&lines, copying, std::slice::from_ref(&r.rect), |line| hides(&r, line))? {
                let covered_text = budget.report_text(covered, copying)?;
                out.push(AuditFinding { page: n, kind: rect_kind(&r), rect: reported(r.rect, crop), covered_text });
            }
        }
        // 2. Redact annotations that were never applied, and highlights and filled squares that
        // hide the text under them (annotations are drawn over the page's content): dark enough
        // against it, or, for a square, white, like a white rectangle in the content.
        for mark in annots(doc, &page.dict)? {
            if let Some((cover, covered)) = budget.hidden_mark(&lines, copying, &mark)? {
                let kind = match (&mark.kind, cover) {
                    (Mark::Redact, _) => FindingKind::UnappliedMark,
                    (Mark::Square(_), LineCover::White) => FindingKind::HiddenUnderWhite,
                    _ => FindingKind::CoveredText,
                };
                let covered_text = budget.report_text(covered, copying)?;
                out.push(AuditFinding { page: n, kind, rect: mark.rect, covered_text });
            }
        }
    }
    Ok(out)
}

/// The rectangle a finding reports for a cover at `rect`: an edge that overflowed to infinity (a fill under a huge
/// scale), or is finite but too large to survive the consumers' f32 narrowing and x100 rounding, is the page's `crop`
/// edge on that side, so the finding keeps numbers JSON can carry (#9530, #9975). Which text the cover hides is still
/// decided on `rect` itself.
fn reported(rect: [f64; 4], crop: [f64; 4]) -> [f64; 4] {
    // An unusable low edge becomes the crop's low edge, but no higher than the usable high edge (a cover wholly left
    // of or below the page); an unusable high edge likewise no lower than the usable low edge. The box stays ordered.
    let fits = |v: f64| {
        let f = v as f32;
        f.is_finite() && (f * 100.0).is_finite()
    };
    let low = |lo: f64, hi: f64, c: f64| {
        if fits(lo) {
            lo
        } else if fits(hi) {
            c.min(hi)
        } else {
            c
        }
    };
    let high = |lo: f64, hi: f64, c: f64| {
        if fits(hi) {
            hi
        } else if fits(lo) {
            c.max(lo)
        } else {
            c
        }
    };
    [low(rect[0], rect[2], crop[0]), low(rect[1], rect[3], crop[1]), high(rect[0], rect[2], crop[2]), high(rect[1], rect[3], crop[3])]
}

/// A filled rectangle is a faux-redaction cover for a text line iff it was painted strictly
/// after the start of the line, overlaps it substantially, and is dark enough against the line's
/// color to make the text unreadable. Light covers (table shading, highlights) over dark text fail
/// the contrast check and are not flagged. A line can join runs painted before and after the
/// cover; the later ones are drawn on it in the same low-contrast color, so they are unreadable
/// too.
fn is_cover(rect: &cover::FilledRect, line: &TextLine) -> bool {
    rect.pos > line.first_paint_pos() && covers(&rect.rect, line) && contrast(line.color, rect.rgb) < COVER_CONTRAST
}

/// What a painted rectangle does to the text under it: white or nearly so, it whites the text out
/// whatever its color; otherwise it is a cover, and only hides text it is dark enough against.
fn rect_kind(rect: &cover::FilledRect) -> FindingKind {
    if luminance(rect.rgb) >= WHITE_LUMINANCE { FindingKind::HiddenUnderWhite } else { FindingKind::CoveredText }
}

/// Does `rect` hide `line`: painted after the start of the line and over it, and white or a cover
/// ([`is_cover`]). Light covers in between (table shading) are not flagged.
fn hides(rect: &cover::FilledRect, line: &TextLine) -> bool {
    let kind = rect_kind(rect);
    let hides = match kind {
        FindingKind::HiddenUnderWhite => rect.pos > line.first_paint_pos() && covers(&rect.rect, line),
        _ => is_cover(rect, line),
    };
    hides
        && !rect
            .glyph_source
            .as_ref()
            .is_some_and(|source| line.drawn_within(&source.operators) && !(source.painted && kind == FindingKind::HiddenUnderWhite))
}

/// Exact area of the union of `rects` intersected with box `b`, via an x-slab sweep. Pre-sorts
/// clipped rectangles once by `y0` so each slab merges y-intervals in linear time without inner
/// allocations or sorts ($O(k^2)$ total), handling both disjoint and overlapping rectangles.
fn union_area_in(rects: &[[f64; 4]], b: &[f64; 4]) -> f64 {
    let mut clipped: Vec<[f64; 4]> = Vec::new();
    let mut xs: Vec<f64> = Vec::new();
    for c in rects {
        let r = [c[0].max(b[0]), c[1].max(b[1]), c[2].min(b[2]), c[3].min(b[3])];
        if r[2] > r[0] && r[3] > r[1] {
            clipped.push(r);
            xs.push(r[0]);
            xs.push(r[2]);
        }
    }
    if clipped.is_empty() {
        return 0.0;
    }
    if clipped.len() == 1 {
        return area(&clipped[0]);
    }
    clipped.sort_by(|a, b| a[1].total_cmp(&b[1]));
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    let mut total = 0.0;
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 <= x0 {
            continue;
        }
        let mut active: Option<(f64, f64)> = None;
        let mut covered_y = 0.0;
        for r in &clipped {
            if r[0] <= x0 && r[2] >= x1 {
                match active {
                    Some((cur0, cur1)) if r[1] <= cur1 => active = Some((cur0, cur1.max(r[3]))),
                    Some((cur0, cur1)) => {
                        covered_y += cur1 - cur0;
                        active = Some((r[1], r[3]));
                    }
                    None => active = Some((r[1], r[3])),
                }
            }
        }
        if let Some((cur0, cur1)) = active {
            covered_y += cur1 - cur0;
        }
        total += (x1 - x0) * covered_y;
    }
    total
}

/// Does the union of `rects` (disjoint or overlapping) hide a substantial part of what `line`
/// draws? Three ways, any is enough:
///
/// - Half of one word lies under the cover. A box over one number in a long line hides a few
///   percent of the line, and the number all the same (#2662).
///
/// - 40% of the area of the line's words (its `ink`) lies under the cover. Measured on the words,
///   not the box: an applied redaction leaves a gap that draws nothing (a `TJ` adjustment where
///   the text was), and the box still spans it, so a redaction box at the end of a line used to
///   cover most of the box and flag the words left beside it.
/// - 40% of the line's box lies under the cover (the measure used before `ink`) and intersects the ink
///   of a word still drawn. This keeps a cover over a short value after a long label
///   flagged, while a cover over the gap alone, with no word under it, stops counting.
///
/// A line without word boxes is measured on its box alone.
fn covers_union(rects: &[[f64; 4]], line: &TextLine) -> bool {
    if rects.is_empty() {
        return false;
    }
    let mut ink_total = 0.0;
    let mut ink_hidden = 0.0;
    let mut word_intersects = false;
    for w in &line.ink {
        let wa = area(w);
        if wa <= 0.0 {
            continue;
        }
        ink_total += wa;
        let h = union_area_in(rects, w);
        if h / wa >= WORD_FRACTION {
            return true;
        }
        if h > 0.0 {
            word_intersects = true;
            ink_hidden += h;
        }
    }
    if ink_total > 0.0 && ink_hidden / ink_total >= COVER_FRACTION {
        return true;
    }
    let box_area = area(&line.rect);
    let boxed = box_area > 0.0 && union_area_in(rects, &line.rect) / box_area >= COVER_FRACTION;
    boxed && (line.ink.is_empty() || word_intersects)
}

/// Whether a single cover rectangle hides a substantial part of `line` (see [`covers_union`]).
fn covers(cover: &[f64; 4], line: &TextLine) -> bool {
    covers_union(std::slice::from_ref(cover), line)
}

/// Appends the text of `line` that `areas` lie on to `out`: the runs whose words one of them
/// overlaps (#4164; a highlight's quads are several areas, #2385), so the words of the line painted beside the cover, which stay visible, are not
/// reported as hidden. Neighbouring runs are joined as the line joins them, so a word split
/// across runs stays one word; runs with others left out between them are spaced. The whole
/// line when its runs can't say: a single run, a line whose text was reordered for reading, or
/// a cover that overlaps the line's box but none of its words.
fn covered_words(areas: &[[f64; 4]], line: &TextLine, out: &mut String) {
    let overlaps = |w: &[f64; 4]| areas.iter().any(|c| area(&[c[0].max(w[0]), c[1].max(w[1]), c[2].min(w[2]), c[3].min(w[3])]) > 0.0);
    let mut words = String::new();
    let mut last = None;
    for (i, (text, ink, spaced)) in line.runs().enumerate() {
        if text.trim().is_empty() || !ink.iter().any(overlaps) {
            continue;
        }
        let apart = last.is_some_and(|l: usize| l.saturating_add(1) != i || spaced);
        if apart && !words.ends_with(char::is_whitespace) && !text.starts_with(char::is_whitespace) {
            words.push(' ');
        }
        words.push_str(text);
        last = Some(i);
    }
    if line.runs().nth(1).is_none() || last.is_none() {
        out.push_str(line.text.trim());
    } else {
        out.push_str(words.trim());
    }
}

/// The box around `rects`, or `None` when one of their coordinates is not finite.
fn bounds<'a>(mut rects: impl Iterator<Item = &'a [f64; 4]>) -> Option<[f64; 4]> {
    rects.try_fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, r| {
        r.iter().all(|v| v.is_finite()).then(|| [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])])
    })
}

/// Do `a` and `b` share no area? False when a coordinate can't say (NaN).
fn apart(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[2] <= b[0] || a[3] <= b[1] || a[0] >= b[2] || a[1] >= b[3]
}

/// The area of a rectangle, 0 when it is empty or inverted.
fn area(r: &[f64; 4]) -> f64 {
    (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0)
}

/// WCAG 2.x relative luminance of an sRGB triple.
fn luminance(rgb: [f64; 3]) -> f64 {
    let lin = rgb.map(|c| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]
}

/// WCAG contrast ratio between two sRGB colors: 1.0 (identical) to 21.0 (black on white).
fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (l1, l2) = (luminance(a), luminance(b));
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// How a mark hides a single text line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LineCover {
    None,
    White,
    Dark,
}

impl LineCover {
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Dark, _) | (_, Self::Dark) => Self::Dark,
            (Self::White, _) | (_, Self::White) => Self::White,
            (Self::None, Self::None) => Self::None,
        }
    }
}

/// Classifies one opaque paint colour against `text_color` (`None` is unknown opaque paint).
fn paint_cover(rgb: Option<[f64; 3]>, text_color: [f64; 3]) -> LineCover {
    let Some(rgb) = rgb else {
        return LineCover::Dark;
    };
    if luminance(rgb) >= WHITE_LUMINANCE {
        LineCover::White
    } else if contrast(text_color, rgb) < COVER_CONTRAST {
        LineCover::Dark
    } else {
        LineCover::None
    }
}

/// Whether an unmodeled stroke of page-space `width` is thick enough to hide `line` under the
/// same fraction rules as [`covers`].
fn stroke_wide_enough(width: f64, line: &TextLine) -> bool {
    if !width.is_finite() {
        return true;
    }
    let line_dim = (line.rect[2] - line.rect[0]).max(0.0).min((line.rect[3] - line.rect[1]).max(0.0));
    if line_dim > 0.0 && width >= COVER_FRACTION * line_dim {
        return true;
    }
    width > MIN_WORD_STROKE_WIDTH
        && line.ink.iter().any(|w| {
            let dim = (w[2] - w[0]).max(0.0).min((w[3] - w[1]).max(0.0));
            dim > 0.0 && width >= WORD_FRACTION * dim
        })
}

fn stream_cover(stream: &cover::PaintedStream, line: &TextLine, hiding_rects: &mut Vec<[f64; 4]>, collect_rects: bool) -> LineCover {
    let mut dark = Vec::new();
    let mut white = Vec::new();
    for p in stream.exact.iter().chain(stream.approx.iter()) {
        if p.stroke_width.is_some_and(|w| !stroke_wide_enough(w, line)) {
            continue;
        }
        let kind = paint_cover(p.rgb, line.color);
        if kind == LineCover::None {
            continue;
        }
        if collect_rects {
            hiding_rects.push(p.rect);
        }
        match kind {
            LineCover::Dark => dark.push(p.rect),
            LineCover::White => white.push(p.rect),
            LineCover::None => {}
        }
    }
    if covers_union(&dark, line) {
        return LineCover::Dark;
    }
    if covers_union(&white, line) {
        return LineCover::White;
    }
    if !dark.is_empty() && !white.is_empty() {
        dark.extend_from_slice(&white);
        if covers_union(&dark, line) {
            return LineCover::Dark;
        }
    }
    LineCover::None
}

fn mark_line_cover(mark: &Annot, line: &TextLine, hiding_rects: &mut Vec<[f64; 4]>, collect_rects: bool) -> LineCover {
    match &mark.kind {
        Mark::Redact | Mark::Square(SquareCover::Unknown) => {
            if mark.areas.iter().any(|a| covers(a, line)) {
                LineCover::Dark
            } else {
                LineCover::None
            }
        }
        Mark::Highlight(rgb) => {
            if contrast(line.color, *rgb) < COVER_CONTRAST && mark.areas.iter().any(|a| covers(a, line)) {
                LineCover::Dark
            } else {
                LineCover::None
            }
        }
        Mark::Square(SquareCover::Color(rgb)) => {
            let cover = paint_cover(Some(*rgb), line.color);
            if cover != LineCover::None && mark.areas.iter().any(|a| covers(a, line)) { cover } else { LineCover::None }
        }
        Mark::Square(SquareCover::Painted(streams)) => {
            let mut best = LineCover::None;
            for stream in streams {
                best = best.merge(stream_cover(stream, line, hiding_rects, collect_rects));
                if best == LineCover::Dark && !collect_rects {
                    break;
                }
            }
            best
        }
    }
}

/// How an opaque `/Square` annotation covers the text under it.
enum SquareCover {
    /// Synthesized from `/IC` when no normal appearance exists (covers all of `/Rect`).
    Color([f64; 3]),
    /// Opaque geometry painted by `/AP /N` (one entry per appearance stream checked), mapped to
    /// page user space and clipped to `/Rect`.
    Painted(Vec<cover::PaintedStream>),
    /// Malformed, unloadable, undecodable, or unmappable `/Square` appearance: fail closed as a
    /// dark cover over any text under `/Rect`.
    Unknown,
}

/// An annotation the audit looks at.
enum Mark {
    Redact,
    /// An opaque highlight, with its color.
    Highlight([f64; 3]),
    /// An opaque filled square, judged by its normal appearance or `/IC`.
    Square(SquareCover),
}

struct Annot {
    /// `/Rect`, normalized, in unrotated user space.
    rect: [f64; 4],
    /// What the annotation paints: a highlight's `/QuadPoints`, each as its bounding box, or else
    /// the `/Rect`.
    areas: Vec<[f64; 4]>,
    kind: Mark,
}

/// The `/Redact` annotations on a page, and the `/Highlight` and filled `/Square` ones shown
/// opaque with a color (unrotated user space). A missing `/Annots` means no marks; a malformed
/// one fails the audit rather than silently passing.
fn annots(doc: &Document, page: &Dict) -> Result<Vec<Annot>, AuditError> {
    let Some(a) = page.get(b"Annots") else { return Ok(Vec::new()) };
    let resolved = doc.resolve(a);
    // A missing /Annots means no marks; a malformed one fails the audit.
    let Some(items) = resolved.as_array() else { return Err(AuditError::BadAnnots) };
    let mut out = Vec::new();
    // Made on the first appearance stream that has to be read, for the whole page.
    let mut appearances: Option<cover::AppearanceCheck> = None;
    for a in items {
        // Borrowed from the resolved object: one large dictionary listed many times is not
        // copied once per listing.
        let resolved = doc.resolve(a);
        let Some(dict) = resolved.as_dict() else { continue };
        let nums = |key: &[u8]| -> Vec<f64> {
            dict.get(key)
                .map(|r| doc.resolve(r))
                .and_then(|r| r.as_array().map(|arr| arr.iter().filter_map(|o| doc.resolve(o).as_f64()).collect()))
                .unwrap_or_default()
        };
        // Hidden or NoView: not drawn, so a cover hides nothing. A `/Redact` mark is audited
        // whatever its flags: hiding the mark does not apply the redaction.
        let flags = dict.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
        let drawn = flags & (2 | 32) == 0;
        // The color the annotation paints opaquely: a highlight's `/C`, a square's interior `/IC`.
        // `None`: no color (drawn transparent), or `alpha` below 1.
        let opaque = |key: &[u8], alpha: f64| -> Option<[f64; 3]> {
            let rgb = match nums(key).as_slice() {
                [g] => [*g, *g, *g],
                [r, g, b] => [*r, *g, *b],
                [c, m, y, k] => [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)],
                _ => return None,
            };
            if alpha.is_nan() || alpha < 1.0 || rgb.iter().any(|v| !v.is_finite()) {
                return None;
            }
            Some(rgb.map(|v| v.clamp(0.0, 1.0)))
        };
        let st = subtype(doc, dict)?;
        let v = nums(b"Rect");
        if !(v.len() == 4 && v.iter().all(|x| x.is_finite())) {
            continue;
        }
        let rect = [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])];
        let kind = match st.as_deref() {
            Some(b"Redact") => Mark::Redact,
            Some(b"Highlight") => match opaque(b"C", annot_alpha(doc, dict, b"CA").unwrap_or(1.0)) {
                Some(rgb) if drawn => Mark::Highlight(rgb),
                _ => continue,
            },
            Some(b"Square") if drawn => {
                let Some(cover) = square_cover(doc, dict, rect, &mut appearances, |a| opaque(b"IC", a)) else { continue };
                Mark::Square(cover)
            }
            _ => continue,
        };
        // Only a highlight paints quads, and only a whole number of them is read: the length
        // is checked before any number is collected.
        let quads = if matches!(kind, Mark::Highlight(_)) { dict.get(b"QuadPoints").map(|q| doc.resolve(q)) } else { None };
        let q: Vec<f64> = quads
            .as_ref()
            .and_then(|q| q.as_array())
            .filter(|arr| !arr.is_empty() && arr.len() % 8 == 0)
            .and_then(|arr| arr.iter().map(|o| doc.resolve(o).as_f64()).collect())
            .unwrap_or_default();
        let areas = if !q.is_empty() && q.iter().all(|x| x.is_finite()) {
            q.chunks(8)
                .map(|c| {
                    [
                        c[0].min(c[2]).min(c[4]).min(c[6]),
                        c[1].min(c[3]).min(c[5]).min(c[7]),
                        c[0].max(c[2]).max(c[4]).max(c[6]),
                        c[1].max(c[3]).max(c[5]).max(c[7]),
                    ]
                })
                .collect()
        } else {
            vec![rect]
        };
        out.push(Annot { rect, areas, kind });
    }
    Ok(out)
}

fn annot_alpha(doc: &Document, dict: &Dict, key: &[u8]) -> Option<f64> {
    dict.get(key).and_then(|a| doc.resolve(a).as_f64())
}

/// What a drawn `/Square` annotation covers: with a normal appearance stream, what that stream
/// paints (its own opacity and painted colours, ignoring `/IC`, `/ca` and `/CA`); without one
/// (`/AP` absent or `null`, or `/AP` dict without `/N` or with `/N null`), `/IC` with `/ca`
/// (falling back to `/CA` when `/ca` is absent, as pdfcraft-annot reads the pair).
fn square_cover(
    doc: &Document,
    dict: &Dict,
    rect: [f64; 4],
    appearances: &mut Option<cover::AppearanceCheck>,
    fallback_ic: impl FnOnce(f64) -> Option<[f64; 3]>,
) -> Option<SquareCover> {
    let appearance = if dict.get(b"AP").is_some() {
        appearances.get_or_insert_with(|| cover::AppearanceCheck::new(doc)).check(doc, dict, rect)
    } else {
        cover::SquareAppearance::Absent
    };
    match appearance {
        cover::SquareAppearance::Absent => {
            let fill_alpha = annot_alpha(doc, dict, b"ca").or_else(|| annot_alpha(doc, dict, b"CA")).unwrap_or(1.0);
            fallback_ic(fill_alpha).map(SquareCover::Color)
        }
        cover::SquareAppearance::Transparent => None,
        cover::SquareAppearance::Painted(streams) => Some(SquareCover::Painted(streams)),
        cover::SquareAppearance::UnknownOpaque => Some(SquareCover::Unknown),
    }
}

/// The `/Subtype` name of `dict`, following an indirect reference. A reference that cannot be
/// loaded fails the audit: the subtype decides whether the object is checked at all.
fn subtype(doc: &Document, dict: &Dict) -> Result<Option<Vec<u8>>, AuditError> {
    let name = match dict.get(b"Subtype") {
        Some(pdfcraft_cos::Object::Ref(r)) => doc.try_get(r.num)?.as_name().map(<[u8]>::to_vec),
        other => other.and_then(pdfcraft_cos::Object::as_name).map(<[u8]>::to_vec),
    };
    Ok(name)
}
