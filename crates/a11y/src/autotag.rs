//! Create a valid, reviewable structure tree for untagged PDFs.
//!
//! Each text object becomes a paragraph, or a heading when its size or weight sets it apart from
//! the body text ([`crate::autotag_roles`]); either can be retagged with the existing tag-property
//! tool after human review. Each image outside a text object (an image XObject or an inline
//! image) becomes a `Figure` with its own marked content and no alternate text, in content order,
//! so the figures-alt-text check lists it until a person describes it or marks it decorative.
//! The figure carries a Layout `/BBox` where the image's visible place is known ([`Placement`]).
//! Painted paths and shadings are wrapped in `/Artifact BMC … EMC` so the resulting page passes
//! the tagged-content check.

use std::collections::{HashMap, HashSet};

use pdfcraft_content::{Matrix, Op, Pieces, serialize_ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object, Stream};

use crate::autotag_roles::{self, Evidence};

const MAX_PAGES: usize = 1_000;
const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_OPERATORS: usize = 100_000;
/// What all pages together may decode and keep: pages can share one stream, so the per-page limits
/// alone let a small file retain a plan for every page. Real documents stay far under these.
const MAX_TOTAL_BYTES: usize = 128 * 1024 * 1024;
const MAX_TOTAL_OPERATORS: usize = 2_000_000;
const MAX_TEXT_OBJECTS: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoTagResult {
    pub pages: usize,
    pub paragraphs: usize,
    pub headings: usize,
    /// Images tagged `Figure` without alternate text, for a person to describe.
    pub figures: usize,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum AutoTagError {
    #[error("the document already has a structure tree; review its existing tags instead")]
    AlreadyTagged,
    #[error("the document has no text objects to tag")]
    NoText,
    #[error("the document has too many pages to auto-tag in one edit (maximum {MAX_PAGES})")]
    TooManyPages,
    #[error("page {page}: {reason}")]
    Unsupported { page: usize, reason: String },
    #[error("the PDF has no document catalog")]
    NoCatalog,
    #[error(transparent)]
    Cos(#[from] pdfcraft_cos::CosError),
}

struct Plan {
    page: ObjRef,
    ops: Vec<Op>,
    spans: Vec<(usize, usize)>,
    evidence: Vec<Evidence>,
    /// Each image painted outside a text object, in content order: its operator index and the
    /// box of what is visible of it, when that is known ([`Placement::image_box`]).
    figures: Vec<(usize, Option<[f64; 4]>)>,
    artifacts: HashMap<usize, usize>,
}

/// The part of the graphics state that places an image: what `q` saves and `Q` restores.
#[derive(Clone, Copy, PartialEq)]
struct Placed {
    ctm: Matrix,
    /// How far a viewer's value of each entry of `ctm` may be from ours ([`drift`]).
    drifts: [f64; 6],
    /// A box that holds everything the page and the clipping paths so far leave visible, as
    /// left, bottom, right, top. It can be empty (right at or before left).
    clip: [f64; 4],
    /// False once the matrix cannot be followed, until an earlier state is restored.
    known: bool,
    /// The text rendering mode may be one that adds the text shown to the clip (4 to 7).
    text_clips: bool,
    /// Text has been added to the clip. Glyph shapes are not followed, so nothing bounds what
    /// is left of an image: it gets no box until an earlier state is restored.
    glyph_clip: bool,
}

/// Where images outside text objects are visible, in default user space: the matrix and clip
/// that `q`, `Q`, `cm` and clipping paths set. Content that viewers place differently is not
/// followed (each case is noted where it is handled): the matrix becomes unknown, which gives
/// no box until an earlier state is restored, or the path is left out of the clip, which makes
/// the box larger. A box is meant never to be smaller than what shows, or displaced, by more
/// than [`MAX_DRIFT`]. Text that clips (ISO 32000-2 §9.3.6) is not followed either, and has no
/// box to stand in for it: images under it get no box.
struct Placement {
    /// The state at the start of the page.
    start: Placed,
    /// The largest size of a coordinate of the page's visible region.
    extent: f64,
    now: Placed,
    saved: Vec<Placed>,
    /// `q` past [`autotag_roles::MAX_SAVED`] saves nothing, so its `Q` restores nothing. A `cm`
    /// in between makes the matrix unknown; a clip in between is not applied.
    unsaved: usize,
    /// The box of the points of the path under construction, placed by the matrix in force at
    /// each; `None` before the first point.
    path: Option<[f64; 4]>,
    /// The path is not one every viewer reads alike, or has a point that could not be read or
    /// placed: it is not applied as a clip.
    path_unknown: bool,
    /// `W` or `W*` was given: the path becomes part of the clip when it ends.
    clipping: bool,
    /// The text object being read has shown text in a mode that may clip: it joins the clip at `ET`.
    clip_text: bool,
}

impl Placement {
    /// `visible` is the page's visible region, which clips everything on it.
    fn new(visible: [f64; 4]) -> Self {
        let start = Placed { ctm: Matrix::IDENTITY, drifts: [0.0; 6], clip: visible, known: true, text_clips: false, glyph_clip: false };
        let extent = visible.iter().fold(0.0, |far: f64, v| far.max(v.abs()));
        Placement { start, extent, now: start, saved: Vec::new(), unsaved: 0, path: None, path_unknown: false, clipping: false, clip_text: false }
    }

    /// Adds a path operator's points. `begins` is whether the operator may begin a path (`m`,
    /// `re`); the others need a current point, and viewers differ on a path without one.
    fn points<const N: usize>(&mut self, op: &Op, begins: bool, corners: impl Fn([f64; N]) -> Vec<(f64, f64)>) {
        self.path_unknown |= !begins && self.path.is_none();
        let Some(numbers) = exactly::<N>(op) else {
            self.path_unknown = true;
            return;
        };
        for (x, y) in corners(numbers) {
            let Some((x, y)) = place(&self.now.ctm, self.now.drifts, x, y) else {
                self.path_unknown = true;
                return;
            };
            let b = self.path.unwrap_or([x, y, x, y]);
            self.path = Some([b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]);
        }
    }

    fn step(&mut self, op: &Op) {
        // `q`, `Q` and `cm` are not allowed inside a path, and viewers differ on what the path
        // is afterwards: a path that one of them interrupts is not applied.
        if matches!(op.op.as_slice(), b"q" | b"Q" | b"cm") {
            self.path_unknown |= self.path.is_some();
        }
        match op.op.as_slice() {
            b"q" if self.saved.len() < autotag_roles::MAX_SAVED => self.saved.push(self.now),
            b"q" => self.unsaved = self.unsaved.saturating_add(1),
            b"Q" if self.unsaved > 0 => self.unsaved -= 1,
            b"Q" => match self.saved.pop() {
                Some(saved) => self.now = saved,
                // Nothing to restore: some viewers ignore the `Q`, others go back to the state
                // at the start of the page. Unless those are the same, the state is unknown.
                None => self.now.known &= self.now == self.start,
            },
            b"cm" => match exactly::<6>(op) {
                Some(m) if self.unsaved == 0 => (self.now.ctm, self.now.drifts) = compose(m, &self.now.ctm, self.now.drifts, self.extent),
                _ => self.now.known = false,
            },
            b"m" => self.points(op, true, |[x, y]: [f64; 2]| vec![(x, y)]),
            b"l" => self.points(op, false, |[x, y]: [f64; 2]| vec![(x, y)]),
            b"v" | b"y" => self.points(op, false, |[x1, y1, x2, y2]: [f64; 4]| vec![(x1, y1), (x2, y2)]),
            b"c" => self.points(op, false, |[x1, y1, x2, y2, x3, y3]: [f64; 6]| vec![(x1, y1), (x2, y2), (x3, y3)]),
            b"re" => self.points(op, true, |[x, y, w, h]: [f64; 4]| vec![(x, y), (x + w, y), (x, y + h), (x + w, y + h)]),
            // A `W` before the path has a point has no path to mark; whether it still clips with
            // the path that follows is not something to rely on.
            b"W" | b"W*" => (self.clipping, self.path_unknown) = (true, self.path_unknown || self.path.is_none()),
            // The path ends: a curve stays inside the box of its control points, so the box of
            // the points holds the clipping path, whatever its shape or winding rule.
            name if name == b"n" || is_path_paint(name) => {
                if let (true, false, 0, Some(path)) = (self.clipping, self.path_unknown, self.unsaved, self.path) {
                    let clip = self.now.clip;
                    self.now.clip = [clip[0].max(path[0]), clip[1].max(path[1]), clip[2].min(path[2]), clip[3].min(path[3])];
                }
                (self.path, self.path_unknown, self.clipping) = (None, false, false);
            }
            b"Tr" => {
                // A mode viewers may read differently (not one whole number from 0 to 7) may
                // clip. One set inside a `q` that saved nothing is undone by its `Q`, which
                // brings back the mode from before: that one may be in force later too.
                let clips = !matches!(exactly::<1>(op), Some([mode]) if [0.0, 1.0, 2.0, 3.0].contains(&mode));
                self.now.text_clips = clips || (self.unsaved > 0 && self.now.text_clips);
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => self.clip_text |= self.now.text_clips,
            // The text shown in a clipping mode joins the clip when its text object ends. Text
            // that shows no glyph may clip nothing or everything, by viewer.
            b"ET" => self.now.glyph_clip |= std::mem::take(&mut self.clip_text),
            _ => {}
        }
    }

    /// The box of what is visible of an image painted now, for its `/BBox`: the unit square an
    /// image is painted into (ISO 32000-2 §8.9.4) through the matrix, cut to the clip. A turned
    /// or skewed image is cut as the four-sided shape it is, not as the box of its corners.
    /// `None` when the matrix is unknown, text has clipped, a viewer may put a corner somewhere
    /// else, or nothing with area is left.
    fn image_box(&self) -> Option<[f64; 4]> {
        if !self.now.known || self.now.glyph_clip {
            return None;
        }
        let mut shape = Vec::with_capacity(4);
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            shape.push(place(&self.now.ctm, self.now.drifts, x, y)?);
        }
        let [left, bottom, right, top] = self.now.clip;
        for (across, edge, above) in [(true, left, true), (false, bottom, true), (true, right, false), (false, top, false)] {
            shape = cut(&shape, across, edge, above);
        }
        // Twice the area, by the corners in order, measured from the first so that distance from
        // the origin costs no precision.
        let from = shape.first().copied().unwrap_or_default();
        let rel: Vec<(f64, f64)> = shape.iter().map(|p| (p.0 - from.0, p.1 - from.1)).collect();
        let area: f64 = rel.iter().zip(rel.iter().skip(1)).map(|(p, q)| p.0 * q.1 - q.0 * p.1).sum();
        let b = shape.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, &(x, y)| {
            [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
        });
        // A shape flattened onto a slanted line has a box but no area of its own, up to rounding.
        let flat = area.abs() <= FLAT * (b[2] - b[0]) * (b[3] - b[1]);
        (!flat && b[0] < b[2] && b[1] < b[3]).then_some(b)
    }
}

/// The part of a convex shape, given by its corners in order, on one side of a line: where x
/// (`across`) or y is at least `edge` (`above`) or at most it. A corner made by the cut has
/// exactly `edge` for that coordinate.
fn cut(shape: &[(f64, f64)], across: bool, edge: f64, above: bool) -> Vec<(f64, f64)> {
    let along = |p: (f64, f64)| if across { p.0 } else { p.1 };
    let kept = |p: (f64, f64)| if above { along(p) >= edge } else { along(p) <= edge };
    let mut out = Vec::with_capacity(shape.len() + 1);
    for (&p, &q) in shape.iter().zip(shape.iter().cycle().skip(1)) {
        if kept(p) != kept(q) {
            // One end is on each side, so the two differ in this coordinate.
            let part = (edge - along(p)) / (along(q) - along(p));
            out.push(if across { (edge, p.1 + part * (q.1 - p.1)) } else { (p.0 + part * (q.0 - p.0), edge) });
        }
        if kept(q) {
            out.push(q);
        }
    }
    out
}

/// What gets a tag: a text object, or an image with the box of its visible part when known.
#[derive(Clone, Copy)]
enum Item {
    Text,
    Image(Option<[f64; 4]>),
}

fn unsupported(page: usize, reason: impl Into<String>) -> AutoTagError {
    AutoTagError::Unsupported { page: page + 1, reason: reason.into() }
}

fn content_pieces(doc: &Document, page: &pdfcraft_model::Page, index: usize) -> Result<Pieces, AutoTagError> {
    let Some(contents) = page.dict.get(b"Contents") else { return Ok(Pieces::join::<&[u8]>(&[])) };
    let resolved = doc.resolve(contents);
    let items: Vec<Object> = match &*resolved {
        Object::Array(items) => items.clone(),
        Object::Stream(_) => vec![contents.clone()],
        _ => return Err(unsupported(index, "contents are not a stream or array of streams")),
    };
    let mut pieces = Vec::with_capacity(items.len());
    let mut total = 0usize;
    for item in items {
        let value = doc.resolve(&item);
        let Object::Stream(stream) = &*value else { return Err(unsupported(index, "contents include a non-stream object")) };
        let remaining = MAX_PAGE_BYTES.saturating_sub(total.saturating_add(1));
        if remaining == 0 {
            return Err(unsupported(index, "decoding the content takes more than 16 MiB"));
        }
        // Strictly, and with `/DecodeParms` given by reference: the content is written back from it.
        let mut budget = DecodeBudget::new(remaining, 0);
        let decoded = budget.decode_strict(doc, stream).map_err(|e| {
            // The allowance counts what every filter stage decodes, as a page's does.
            if budget.remaining() == 0 {
                unsupported(index, "decoding the content takes more than 16 MiB")
            } else {
                // The decoder's own reason: `CosError::Filter`'s text would say again that the data
                // couldn't be decoded.
                let why = match e {
                    pdfcraft_cos::CosError::Filter(why) => why,
                    other => other.to_string(),
                };
                unsupported(index, format!("content cannot be decoded strictly: {why}"))
            }
        })?;
        total = total.saturating_add(decoded.len()).saturating_add(1);
        pieces.push(decoded);
    }
    Ok(Pieces::join(&pieces))
}

fn page_xobjects(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|r| r.get(b"XObject").map(|x| doc.resolve(x))))
        .and_then(|x| x.as_dict().cloned())
        .unwrap_or_default()
}

fn page_fonts(doc: &Document, page: &Dict) -> Dict {
    page.get(b"Resources")
        .map(|r| doc.resolve(r))
        .and_then(|r| r.as_dict().and_then(|r| r.get(b"Font").map(|x| doc.resolve(x))))
        .and_then(|x| x.as_dict().cloned())
        .unwrap_or_default()
}

fn harmless_outside(op: &[u8]) -> bool {
    matches!(
        op,
        b"q" | b"Q"
            | b"cm"
            | b"w"
            | b"J"
            | b"j"
            | b"M"
            | b"d"
            | b"ri"
            | b"i"
            | b"gs"
            | b"G"
            | b"g"
            | b"RG"
            | b"rg"
            | b"K"
            | b"k"
            | b"CS"
            | b"cs"
            | b"SC"
            | b"sc"
            | b"SCN"
            | b"scn"
            | b"m"
            | b"l"
            | b"c"
            | b"v"
            | b"y"
            | b"h"
            | b"re"
            | b"W"
            | b"W*"
            | b"n"
    )
}

/// The share of a sum's terms that single-precision arithmetic, which viewers place content
/// with, can lose: about four roundings of 2⁻²⁴ each, for the operands read and the products
/// added.
const ROUNDING: f64 = 1.0 / 4_194_304.0;
/// About how far, in points, a viewer's place for a point may be from ours before we stop
/// saying where it is.
const MAX_DRIFT: f64 = 0.05;
/// Nonzero numbers outside this range are not read or held alike by viewers: larger ones
/// overflow the integers some read numbers into, smaller ones are below what single
/// precision holds in full.
const HELD_ALIKE: std::ops::Range<f64> = 1.2e-38..2_147_483_648.0;

/// A shape with less than this share of its box's area is a line: rounding alone gives a
/// flattened image about 10⁻¹⁶ of it, and a visible sliver across a page has far more.
const FLAT: f64 = 1e-9;

/// How far a viewer's `x·t1 + y·t2 + t3` may be from ours through rounding of numbers this
/// size, when its `t`s may be `d`s from ours. Infinite when a number in the sum is outside
/// [`HELD_ALIKE`].
fn drift(x: f64, y: f64, [t1, t2, t3]: [f64; 3], [d1, d2, d3]: [f64; 3]) -> f64 {
    let terms = [x * t1, y * t2, t3];
    if [x, y].iter().chain(&terms).any(|v| *v != 0.0 && !HELD_ALIKE.contains(&v.abs())) {
        return f64::INFINITY;
    }
    x.abs() * d1 + y.abs() * d2 + d3 + ROUNDING * terms.iter().map(|t| t.abs()).sum::<f64>()
}

/// [`drift`] for a matrix entry that has no translation in it. One that a `1 0` or `0 1` (or
/// their negatives) only copies or negates, as a translation, an axis flip and a quarter turn
/// do, is rounded by no viewer: moving the origin costs the scale nothing.
fn scale_drift(x: f64, y: f64, [t1, t2]: [f64; 2], [d1, d2]: [f64; 2]) -> f64 {
    match (x.abs(), y.abs()) {
        (1.0, 0.0) => d1,
        (0.0, 1.0) => d2,
        _ => drift(x, y, [t1, t2, 0.0], [d1, d2, 0.0]),
    }
}

/// `first` then `ctm`, and the drift of each entry of the result given `ctm`'s. `extent` is
/// the page's farthest coordinate: a viewer keeps the origin in device space, that far from
/// zero, so it rounds each new origin at that size however small the move is.
fn compose(first: [f64; 6], ctm: &Matrix, drifts: [f64; 6], extent: f64) -> (Matrix, [f64; 6]) {
    let ([a, b, c, d, e, f], [a2, b2, c2, d2, e2, f2], [da, db, dc, dd, de, df]) = (first, ctm.0, drifts);
    let moved = ROUNDING * extent;
    let drifts = [
        scale_drift(a, b, [a2, c2], [da, dc]),
        scale_drift(a, b, [b2, d2], [db, dd]),
        scale_drift(c, d, [a2, c2], [da, dc]),
        scale_drift(c, d, [b2, d2], [db, dd]),
        drift(e, f, [a2, c2, e2], [da, dc, de]) + moved,
        drift(e, f, [b2, d2, f2], [db, dd, df]) + moved,
    ];
    (Matrix(first).then(ctm), drifts)
}

/// A point through `ctm`, when a viewer's rounding leaves it within about [`MAX_DRIFT`] of the
/// same place: not when large numbers cancel, rounding has piled up, or a number is outside
/// [`HELD_ALIKE`] or not finite.
fn place(ctm: &Matrix, drifts: [f64; 6], x: f64, y: f64) -> Option<(f64, f64)> {
    let ([a, b, c, d, e, f], [da, db, dc, dd, de, df]) = (ctm.0, drifts);
    let near = drift(x, y, [a, c, e], [da, dc, de]) <= MAX_DRIFT && drift(x, y, [b, d, f], [db, dd, df]) <= MAX_DRIFT;
    near.then(|| ctm.apply(x, y))
}

/// An operator's `N` numbers when it has exactly `N` operands: with more, viewers differ on which
/// ones it takes.
fn exactly<const N: usize>(op: &Op) -> Option<[f64; N]> {
    op.nums::<N>().filter(|_| op.operands.len() == N)
}

/// The operators that paint the current path and end it.
fn is_path_paint(op: &[u8]) -> bool {
    matches!(op, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s")
}

/// Painted paths and shadings, which become artifacts.
fn painted_outside(op: &[u8]) -> bool {
    is_path_paint(op) || op == b"sh"
}

/// An inline image, or an image XObject, which becomes a figure. A `Do` with more than its one
/// operand is neither: viewers differ on which XObject it paints.
fn image_outside(doc: &Document, xobjects: &Dict, op: &Op) -> bool {
    match op.op.as_slice() {
        b"BI" => true,
        b"Do" if op.operands.len() == 1 => op
            .name(0)
            .and_then(|n| xobjects.get(n))
            .map(|o| doc.resolve(o))
            .and_then(|o| match &*o {
                Object::Stream(s) => s.dict.name(b"Subtype").map(<[u8]>::to_vec),
                _ => None,
            })
            .is_some_and(|st| st == b"Image"),
        _ => false,
    }
}

fn harmless_inside(op: &[u8]) -> bool {
    matches!(
        op,
        b"Tf"
            | b"Tc"
            | b"Tw"
            | b"Tz"
            | b"TL"
            | b"Tr"
            | b"Ts"
            | b"Td"
            | b"TD"
            | b"Tm"
            | b"T*"
            | b"G"
            | b"g"
            | b"RG"
            | b"rg"
            | b"K"
            | b"k"
            | b"CS"
            | b"cs"
            | b"SC"
            | b"sc"
            | b"SCN"
            | b"scn"
    )
}

/// `totals` is the decoded bytes and operators of the pages planned so far, bounded by
/// `MAX_TOTAL_BYTES` and `MAX_TOTAL_OPERATORS`.
fn plan_page(
    doc: &Document,
    page: &pdfcraft_model::Page,
    index: usize,
    totals: &mut (usize, usize),
    fonts: &mut autotag_roles::Fonts,
) -> Result<Plan, AutoTagError> {
    if page.dict.contains(b"StructParents") {
        return Err(unsupported(index, "page already has a structure parent key"));
    }
    if page.dict.get(b"Annots").is_some_and(|a| match &*doc.resolve(a) {
        Object::Array(items) => !items.is_empty(),
        _ => true,
    }) {
        return Err(unsupported(index, "annotations need separate structure tags"));
    }
    let pieces = content_pieces(doc, page, index)?;
    totals.0 = totals.0.saturating_add(pieces.data().len());
    let parsed = pieces.parse();
    if parsed.skipped > 0 || parsed.ambiguous_images > 0 || parsed.ops.len() > MAX_OPERATORS {
        return Err(unsupported(index, "content has malformed or too many operators"));
    }
    totals.1 = totals.1.saturating_add(parsed.ops.len());
    if totals.0 > MAX_TOTAL_BYTES || totals.1 > MAX_TOTAL_OPERATORS {
        return Err(unsupported(index, "the document has too much content to auto-tag in one edit"));
    }
    let xobjects = page_xobjects(doc, &page.dict);
    let (mut start, mut has_text, mut spans, mut figures, mut artifacts) = (None, false, Vec::new(), Vec::new(), HashMap::new());
    let mut placement = Placement::new(page.crop(doc));
    // Marked-content boundaries must enclose the whole path, not just its paint operator.
    let mut path = None;
    for (at, op) in parsed.ops.iter().enumerate() {
        if path.is_some() && matches!(op.op.as_slice(), b"BT" | b"Do" | b"BI" | b"sh") {
            return Err(unsupported(index, "painted content interrupts an unfinished path"));
        }
        // `q`, `Q`, `cm` and paths are refused inside a text object, so the placement is the one
        // outside it.
        placement.step(op);
        match op.op.as_slice() {
            b"BT" if start.is_none() => (start, has_text) = (Some(at), false),
            b"ET" => {
                let Some(first) = start.take() else { return Err(unsupported(index, "unmatched ET operator")) };
                if has_text {
                    spans.push((first, at));
                    if spans.len().saturating_add(figures.len()) > MAX_TEXT_OBJECTS {
                        return Err(unsupported(index, "too many text objects and images (maximum 4096)"));
                    }
                }
            }
            b"Tj" | b"TJ" | b"'" | b"\"" if start.is_some() => has_text = true,
            name if start.is_some() && harmless_inside(name) => {}
            name if start.is_none() && harmless_outside(name) => match name {
                b"m" | b"re" => {
                    path.get_or_insert(at);
                }
                b"n" => path = None,
                _ => {}
            },
            _ if start.is_none() && image_outside(doc, &xobjects, op) => {
                figures.push((at, placement.image_box()));
                if spans.len().saturating_add(figures.len()) > MAX_TEXT_OBJECTS {
                    return Err(unsupported(index, "too many text objects and images (maximum 4096)"));
                }
            }
            name if start.is_none() && painted_outside(name) => {
                let first = if name == b"sh" { at } else { path.take().unwrap_or(at) };
                artifacts.insert(first, at);
            }
            _ => return Err(unsupported(index, format!("unsupported or painted operator {}", String::from_utf8_lossy(&op.op)))),
        }
    }
    if start.is_some() {
        return Err(unsupported(index, "unterminated BT text object"));
    }
    if path.is_some() {
        return Err(unsupported(index, "unterminated path object"));
    }
    let resources = page_fonts(doc, &page.dict);
    let evidence = autotag_roles::evidence(doc, fonts, &resources, &parsed.ops, &spans);
    Ok(Plan { page: page.obj, ops: parsed.ops, spans, evidence, figures, artifacts })
}

fn plan(doc: &Document) -> Result<Vec<Plan>, AutoTagError> {
    let root = doc.root().ok_or(AutoTagError::NoCatalog)?;
    let catalog = doc.get(root);
    let catalog = catalog.as_dict().ok_or(AutoTagError::NoCatalog)?;
    if catalog.contains(b"StructTreeRoot") {
        return Err(AutoTagError::AlreadyTagged);
    }
    if catalog.contains(b"AcroForm") {
        return Err(unsupported(0, "form fields need their own tags; this text-only action cannot tag them"));
    }
    let pages = pdfcraft_model::pages(doc);
    if pages.len() > MAX_PAGES {
        return Err(AutoTagError::TooManyPages);
    }
    let mut out = Vec::with_capacity(pages.len());
    let mut total = 0usize;
    let mut totals = (0usize, 0usize);
    let mut fonts = autotag_roles::Fonts::default();
    for (index, page) in pages.iter().enumerate() {
        let planned = plan_page(doc, page, index, &mut totals, &mut fonts)?;
        total = total.saturating_add(planned.spans.len());
        out.push(planned);
    }
    if total == 0 {
        return Err(AutoTagError::NoText);
    }
    Ok(out)
}

fn mark_ops(
    ops: Vec<Op>,
    starts: &HashMap<usize, (usize, &'static str)>,
    ends: &HashSet<usize>,
    artifacts: &HashMap<usize, usize>,
) -> Result<Vec<Op>, AutoTagError> {
    let artifact_ends: HashSet<usize> = artifacts.values().copied().collect();
    let extra = starts.len().saturating_add(artifacts.len()).saturating_mul(2);
    let mut marked = Vec::with_capacity(ops.len().saturating_add(extra));
    for (at, op) in ops.into_iter().enumerate() {
        let is_artifact = artifacts.contains_key(&at);
        if let Some(&(mcid, role)) = starts.get(&at) {
            let mut properties = Dict::new();
            properties.set(b"MCID".to_vec(), Object::Int(i64::try_from(mcid).map_err(|_| AutoTagError::TooManyPages)?));
            marked.push(Op::new("BDC", vec![Object::name(role), Object::Dict(properties)]));
        } else if is_artifact {
            marked.push(Op::new("BMC", vec![Object::name("Artifact")]));
        }
        marked.push(op);
        if ends.contains(&at) || artifact_ends.contains(&at) {
            marked.push(Op::new("EMC", Vec::new()));
        }
    }
    Ok(marked)
}

fn write_structure(
    next: &mut Document,
    catalog: ObjRef,
    root: ObjRef,
    document: ObjRef,
    children: Vec<Object>,
    numbers: Vec<Object>,
    tagged_pages: usize,
) -> Result<(), AutoTagError> {
    let mut tree = Dict::new();
    tree.set(b"Nums".to_vec(), Object::Array(numbers));
    let parent_tree = next.add(tree);
    let mut doc_element = Dict::new();
    doc_element.set(b"Type".to_vec(), Object::name("StructElem"));
    doc_element.set(b"S".to_vec(), Object::name("Document"));
    doc_element.set(b"P".to_vec(), Object::Ref(root));
    doc_element.set(b"K".to_vec(), Object::Array(children));
    next.set(document, doc_element);
    let mut structure = Dict::new();
    structure.set(b"Type".to_vec(), Object::name("StructTreeRoot"));
    structure.set(b"K".to_vec(), Object::Ref(document));
    structure.set(b"ParentTree".to_vec(), Object::Ref(parent_tree));
    structure.set(b"ParentTreeNextKey".to_vec(), Object::Int(i64::try_from(tagged_pages).map_err(|_| AutoTagError::TooManyPages)?));
    next.set(root, structure);
    let mark_info = next.get(catalog).as_dict().and_then(|d| d.get(b"MarkInfo")).map(|m| next.resolve(m)).and_then(|m| m.as_dict().cloned());
    let mut mark_info = mark_info.unwrap_or_default();
    mark_info.set(b"Marked".to_vec(), Object::Bool(true));
    next.update_dict(catalog, |d| {
        d.set(b"StructTreeRoot".to_vec(), Object::Ref(root));
        d.set(b"MarkInfo".to_vec(), Object::Dict(mark_info));
    })?;
    Ok(())
}

/// Tag every text object in an untagged PDF as a paragraph or a heading, tag every image outside a
/// text object as a figure without alternate text, and mark painted paths and shadings as
/// artifacts. A figure gets a Layout `/BBox` when the visible place of its image is known.
/// Marked-content IDs and the Document's children follow content order. The full structure tree,
/// parent tree and marked-content IDs are written together. Unsupported operators are refused
/// before any mutation. On success the caller can use tag-property edits to correct the roles after review.
pub fn autotag_text(doc: &mut Document) -> Result<AutoTagResult, AutoTagError> {
    let plans = plan(doc)?;
    let all: Vec<Evidence> = plans.iter().flat_map(|p| p.evidence.iter().copied()).collect();
    let mut roles = autotag_roles::roles(&all).into_iter();
    let mut next = doc.clone();
    let catalog = next.root().ok_or(AutoTagError::NoCatalog)?;
    let (root, document) = (next.add(Object::Null), next.add(Object::Null));
    let (mut children, mut numbers, mut tagged_pages) = (Vec::new(), Vec::new(), 0usize);
    let (mut paragraphs, mut headings, mut figures) = (0usize, 0usize, 0usize);
    for page in plans {
        if page.spans.is_empty() && page.figures.is_empty() && page.artifacts.is_empty() {
            continue;
        }
        // Text objects and images in content order, each with its first and last operator.
        let mut items: Vec<(usize, usize, Item)> = page.spans.iter().map(|&(first, last)| (first, last, Item::Text)).collect();
        items.extend(page.figures.iter().map(|&(at, visible)| (at, at, Item::Image(visible))));
        items.sort_unstable_by_key(|&(first, _, _)| first);
        let (mut starts, mut ends) = (HashMap::new(), HashSet::new());
        if !items.is_empty() {
            let key = i64::try_from(tagged_pages).map_err(|_| AutoTagError::TooManyPages)?;
            let mut parents = Vec::with_capacity(items.len());
            for (mcid, (first, last, item)) in items.into_iter().enumerate() {
                let role = if matches!(item, Item::Text) { roles.next().unwrap_or("P") } else { "Figure" };
                let mut element = Dict::new();
                element.set(b"Type".to_vec(), Object::name("StructElem"));
                element.set(b"S".to_vec(), Object::name(role));
                element.set(b"P".to_vec(), Object::Ref(document));
                element.set(b"Pg".to_vec(), Object::Ref(page.page));
                element.set(b"K".to_vec(), Object::Int(i64::try_from(mcid).map_err(|_| AutoTagError::TooManyPages)?));
                if let Item::Image(Some(visible)) = item {
                    // ISO 32000-1 §14.8.5.4.3, Table 344: left, bottom, right, top in default user space.
                    let mut layout = Dict::new();
                    layout.set(b"O".to_vec(), Object::name("Layout"));
                    layout.set(b"BBox".to_vec(), Object::Array(visible.iter().map(|v| Object::Real(*v)).collect()));
                    element.set(b"A".to_vec(), Object::Dict(layout));
                }
                let reference = next.add(element);
                parents.push(Object::Ref(reference));
                children.push(Object::Ref(reference));
                starts.insert(first, (mcid, role));
                ends.insert(last);
                let count = match (item, role) {
                    (Item::Image(_), _) => &mut figures,
                    (Item::Text, "P") => &mut paragraphs,
                    (Item::Text, _) => &mut headings,
                };
                *count = count.saturating_add(1);
            }
            next.update_dict(page.page, |d| d.set(b"StructParents".to_vec(), Object::Int(key)))?;
            numbers.extend([Object::Int(key), Object::Array(parents)]);
            tagged_pages += 1;
        }
        let marked = mark_ops(page.ops, &starts, &ends, &page.artifacts)?;
        let stream = next.add(Stream::flate(Dict::new(), &serialize_ops(&marked)));
        next.update_dict(page.page, |d| d.set(b"Contents".to_vec(), Object::Ref(stream)))?;
    }
    write_structure(&mut next, catalog, root, document, children, numbers, tagged_pages)?;
    *doc = next;
    Ok(AutoTagResult { pages: tagged_pages, paragraphs, headings, figures })
}
