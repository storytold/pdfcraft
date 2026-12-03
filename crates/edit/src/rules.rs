//! A page's ruled lines: the horizontal and vertical strokes (and thin filled bars) its content
//! draws, so exports can tell a ruled table from text that merely lines up (#5149).

use pdfcraft_content::Matrix;
use pdfcraft_cos::Document;

use crate::background::cmyk;
use crate::colour::{Space, set_colour, set_space};
use crate::{EditError, Rgb};

/// How deep `q` may nest (deeper saves are not tracked).
const MAX_SAVES: usize = 64;

/// At most this many rules are returned, and a path keeps at most this many segments, so a
/// hostile page stays bounded.
pub const MAX_RULES: usize = 4096;

/// A segment whose ends differ by at most this much across its run (points) is horizontal or
/// vertical; a filled rectangle at most this thick is a bar drawn as a rule.
pub(crate) const THIN: f64 = 2.0;

/// The page's ruled lines, each as its box `[x0, y0, x1, y1]` in default user space (`x0 <= x1`,
/// `y0 <= y1`; a stroke has zero thickness): horizontal and vertical straight segments of stroked
/// paths (rectangle edges included) and filled rectangles at most two points thick (also when
/// `B` or `b` strokes them, which gives both records). Curves,
/// slanted lines and paths that are only clipped are left out, and so are the contents of forms.
/// At most [`MAX_RULES`] rules, in content order.
pub fn page_rules(doc: &Document, page: usize) -> Result<Vec<[f64; 4]>, EditError> {
    Ok(painted_rules(doc, page)?.into_iter().map(|r| r.rect).collect())
}

/// A ruled line ([`painted_rules`]): its box, the colour it is painted in, and how thick it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintedRule {
    /// `[x0, y0, x1, y1]` in default user space; a stroke's box has zero thickness.
    pub rect: [f64; 4],
    /// sRGB components in 0..=1; `None` in a colour space with no plain colour (a pattern).
    pub color: Option<Rgb>,
    /// The line's thickness in points: a stroke's line width (`w`) on the page, a bar's own
    /// thickness. 0 is the thinnest line the device can draw.
    pub width: f64,
}

/// The longest line width read (points): wider is a filled area, not a line.
pub(crate) const MAX_WIDTH: f64 = 72.0;

/// A colour space and the colour set in it (`None`: not a plain colour).
type Paint = (Space, Option<Rgb>);

/// [`page_rules`], each with the colour it is painted in (a stroke's stroking colour, a bar's
/// fill colour) as sRGB components in 0..=1, black until the content sets another and `None` in
/// a colour space with no plain colour (a pattern), and its thickness: a stroke's line width
/// (`w` or a graphics state's `LW`, 1 until set, saved and restored with the colours) scaled by
/// the transform in force. Strokes made fully transparent (`CA` 0) paint nothing and are left out.
pub fn painted_rules(doc: &Document, page: usize) -> Result<Vec<PaintedRule>, EditError> {
    let pages = pdfcraft_model::pages(doc);
    painted_rules_of(doc, pages.get(page).ok_or(EditError::NoSuchPage(page))?)
}

/// [`painted_rules`] of page `p` of `doc`.
///
/// Reading every page of a document one after another hands each page in from one walk of the
/// page tree ([`pdfcraft_model::pages`]): looking a page up by its index walks the tree up to it,
/// which over a long document's pages takes time in the square of their count.
pub fn painted_rules_of(doc: &Document, p: &pdfcraft_model::Page) -> Result<Vec<PaintedRule>, EditError> {
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let cs_res = resources.get(b"ColorSpace").map(|c| doc.resolve(c)).and_then(|c| c.as_dict().cloned()).unwrap_or_default();
    let gstates = resources.get(b"ExtGState").map(|g| doc.resolve(g)).and_then(|g| g.as_dict().cloned()).unwrap_or_default();
    let streams = crate::text::content_streams(doc, &p.dict)?;
    // Unread content can change the graphics state used by every later stream.
    if streams.iter().any(|stream| stream.read != crate::text::Read::Whole) {
        return Err(EditError::Invalid("page content could not be completely decoded; cannot extract its ruled lines safely".into()));
    }
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;

    let mut out: Vec<PaintedRule> = Vec::new();
    let mut ctm = Matrix::IDENTITY;
    // The stroking and filling colour spaces and colours, saved with the matrix.
    let black = Some([0.0; 3]);
    let (mut stroke, mut fill): (Paint, Paint) = ((Space::Gray, black), (Space::Gray, black));
    // The line width in user space units, and the stroking opacity (`CA`): a stroke fully
    // transparent paints nothing.
    let mut line_width = 1.0f64;
    let mut stroke_alpha = 1.0f64;
    let mut saved: Vec<(Matrix, Paint, Paint, f64, f64)> = Vec::new();
    let mut lost_saves = 0usize;
    // The current path in page space: its straight segments, its rectangles, the current point
    // and where the current subpath started.
    let mut segments: Vec<[(f64, f64); 2]> = Vec::new();
    let mut rects: Vec<[(f64, f64); 4]> = Vec::new();
    let mut at: Option<(f64, f64)> = None;
    let mut start: Option<(f64, f64)> = None;
    for op in &ops {
        if out.len() >= MAX_RULES {
            break;
        }
        match op.op.as_slice() {
            b"q" => {
                if saved.len() < MAX_SAVES {
                    saved.push((ctm, stroke.clone(), fill.clone(), line_width, stroke_alpha));
                } else {
                    lost_saves = lost_saves.saturating_add(1);
                }
            }
            b"Q" => {
                if lost_saves > 0 {
                    lost_saves -= 1;
                } else if let Some(state) = saved.pop() {
                    (ctm, stroke, fill, line_width, stroke_alpha) = state;
                }
            }
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    ctm = m.then(&ctm);
                }
            }
            b"w" => {
                if let Some([w]) = op.nums::<1>().filter(|[w]| w.is_finite() && *w >= 0.0) {
                    line_width = w;
                }
            }
            // A graphics state dictionary sets the line width (`LW`) and opacity (`CA`) too.
            b"gs" => {
                let gstate = op.name(0).and_then(|n| gstates.get(n)).map(|g| doc.resolve(g));
                let value = |key: &[u8]| gstate.as_ref().and_then(|g| g.as_dict()?.get(key).map(|v| doc.resolve(v).as_f64())).flatten();
                if let Some(w) = value(b"LW").filter(|w| w.is_finite() && *w >= 0.0) {
                    line_width = w;
                }
                if let Some(a) = value(b"CA") {
                    stroke_alpha = if a.is_finite() { a } else { 0.0 };
                }
            }
            b"G" => stroke = (Space::Gray, op.nums::<1>().map(|[g]| [g; 3])),
            b"RG" => stroke = (Space::Rgb, op.nums::<3>()),
            b"K" => stroke = (Space::Cmyk, op.nums::<4>().map(cmyk)),
            b"g" => fill = (Space::Gray, op.nums::<1>().map(|[g]| [g; 3])),
            b"rg" => fill = (Space::Rgb, op.nums::<3>()),
            b"k" => fill = (Space::Cmyk, op.nums::<4>().map(cmyk)),
            // Named spaces (an ICC profile, Indexed, Separation, Lab) through the resources; a
            // space starts at its initial colour.
            b"CS" => stroke = set_space(doc, op, &cs_res),
            b"cs" => fill = set_space(doc, op, &cs_res),
            b"SC" | b"SCN" => stroke.1 = set_colour(&stroke.0, op),
            b"sc" | b"scn" => fill.1 = set_colour(&fill.0, op),
            b"m" => {
                let p = op.nums::<2>().map(|[x, y]| ctm.apply(x, y));
                (at, start) = (p, p);
            }
            b"l" => {
                let p = op.nums::<2>().map(|[x, y]| ctm.apply(x, y));
                if let (Some(a), Some(b)) = (at, p)
                    && segments.len() < MAX_RULES
                {
                    segments.push([a, b]);
                }
                at = p;
            }
            b"c" => at = op.nums::<6>().map(|[.., x, y]| ctm.apply(x, y)),
            b"v" | b"y" => at = op.nums::<4>().map(|[.., x, y]| ctm.apply(x, y)),
            b"h" => {
                if let (Some(a), Some(b)) = (at, start)
                    && segments.len() < MAX_RULES
                {
                    segments.push([a, b]);
                }
                at = start;
            }
            b"re" => {
                if let Some([x, y, w, h]) = op.nums::<4>() {
                    let q = [ctm.apply(x, y), ctm.apply(x + w, y), ctm.apply(x + w, y + h), ctm.apply(x, y + h)];
                    if rects.len() < MAX_RULES {
                        rects.push(q);
                    }
                    (at, start) = (Some(q[0]), Some(q[0]));
                }
            }
            b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" => {
                let closes = matches!(op.op.as_slice(), b"s" | b"b" | b"b*");
                if closes && let (Some(a), Some(b)) = (at, start) {
                    segments.push([a, b]);
                }
                // `B` and `b` fill the path before they stroke it: a thin bar's fill is a rule too.
                if matches!(op.op.as_slice(), b"B" | b"B*" | b"b" | b"b*") {
                    out.extend(rects.iter().filter_map(thin_bar).map(|rect| bar(rect, fill.1)));
                }
                let edges = rects.iter().flat_map(|q| [[q[0], q[1]], [q[1], q[2]], [q[2], q[3]], [q[3], q[0]]]);
                if stroke_alpha > 0.0 {
                    out.extend(
                        segments
                            .iter()
                            .copied()
                            .chain(edges)
                            .filter_map(|s| Some(PaintedRule { rect: axis_aligned(s)?, color: stroke.1, width: stroke_width(&ctm, line_width, s) })),
                    );
                }
                (segments, rects, at, start) = (Vec::new(), Vec::new(), None, None);
            }
            b"f" | b"F" | b"f*" => {
                out.extend(rects.iter().filter_map(thin_bar).map(|rect| bar(rect, fill.1)));
                (segments, rects, at, start) = (Vec::new(), Vec::new(), None, None);
            }
            b"n" => (segments, rects, at, start) = (Vec::new(), Vec::new(), None, None),
            _ => {}
        }
    }
    out.truncate(MAX_RULES);
    Ok(out)
}

/// The rule a thin filled bar with box `rect` makes, in `color`: as thick as the bar.
fn bar(rect: [f64; 4], color: Option<Rgb>) -> PaintedRule {
    PaintedRule { rect, color, width: (rect[2] - rect[0]).min(rect[3] - rect[1]) }
}

/// How thick a line `line_width` wide in user space, stroked under `ctm`, is across the segment
/// `[a, b]` on the page: the transform stretches the line's width by how far it moves a step
/// across the segment's direction (the pen is a circle in user space, ISO 32000-2 §8.4.3.2).
/// Clamped to [`MAX_WIDTH`]; 1 when not finite.
fn stroke_width(ctm: &Matrix, line_width: f64, [a, b]: [(f64, f64); 2]) -> f64 {
    let (o, x, y) = (ctm.apply(0.0, 0.0), ctm.apply(1.0, 0.0), ctm.apply(0.0, 1.0));
    let ([m00, m10], [m01, m11]) = ([x.0 - o.0, x.1 - o.1], [y.0 - o.0, y.1 - o.1]);
    let (ux, uy) = (b.0 - a.0, b.1 - a.1);
    let len = ux.hypot(uy);
    // For the page direction u, the user-space direction is M⁻¹u; the width across it on the
    // page is |det M| · |M⁻¹u| / |u| = |adj(M) u| / |u|.
    let across = (m11 * ux - m01 * uy).hypot(m00 * uy - m10 * ux) / len;
    let width = (line_width * across).clamp(0.0, MAX_WIDTH);
    if width.is_finite() { width } else { 1.0 }
}

/// The box of a horizontal or vertical segment, or `None` for a slanted, tiny or non-finite one.
fn axis_aligned([a, b]: [(f64, f64); 2]) -> Option<[f64; 4]> {
    let r = [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)];
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    (r.iter().all(|v| v.is_finite()) && w.min(h) <= THIN && w.max(h) > THIN).then_some(r)
}

/// The box of a filled rectangle drawn as a rule: upright, at most [`THIN`] thick and longer than that.
fn thin_bar(q: &[(f64, f64); 4]) -> Option<[f64; 4]> {
    let upright = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 0.01 || (a.1 - b.1).abs() <= 0.01;
    if !(upright(q[0], q[1]) && upright(q[1], q[2])) {
        return None;
    }
    let xs = q.map(|p| p.0);
    let ys = q.map(|p| p.1);
    let r = [
        xs.iter().copied().fold(f64::INFINITY, f64::min),
        ys.iter().copied().fold(f64::INFINITY, f64::min),
        xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    ];
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    (r.iter().all(|v| v.is_finite()) && w.min(h) <= THIN && w.max(h) > THIN).then_some(r)
}
