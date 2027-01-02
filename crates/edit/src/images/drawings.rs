//! Office export cannot carry arbitrary paths. Look for likely drawings while the image
//! reader already has the transformed path, clip and enclosing forms (#11364).
use std::collections::{HashMap, HashSet};

use kurbo::{PathEl, Point, Shape};
use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::{ImageState, Op, intersection};
use crate::TextBlock;

/// A typical bullet or list ornament fits in a six-point square.
const SMALL_MARK_PT: f64 = 6.0;
/// A few bullets are normal. A run of dots can be the whole data series of a chart.
const MARKS_PER_SERIES: usize = 8;
/// Thin filled bars are also used as rules (see page_rules).
const RULE_PT: f64 = 2.0;
/// A word background can extend a few points above and below the measured glyphs.
const HIGHLIGHT_PAD_PT: f64 = 4.0;
/// Chrome rounds the sides of a highlight independently of the text run.
const SIDE_PAD_PT: f64 = 1.0;
/// Bound repeated comparisons of paths against text and complex ancestor clips, per page.
const MAX_CHECKS: usize = 200_000;

fn spend(remaining: &mut usize, work: usize) -> bool {
    *remaining = remaining.saturating_sub(work);
    *remaining != 0
}

/// Search nearby words in a grid with cells about one line high. A matching
/// text block must intersect the rectangle, so they share at least one cell.
fn cells([l, b, r, t]: [f64; 4], unit: f64) -> (usize, impl Iterator<Item = (i32, i32)>) {
    let index = |n: f64| (n * unit / 16.0).floor() as i32;
    let [l, b, r, t] = [l, b, r, t].map(index);
    let span = |a: i32, b: i32| (a.abs_diff(b) as usize).saturating_add(1);
    let count = span(l, r).saturating_mul(span(b, t));
    let xs = l.min(r)..=l.max(r);
    (count, (b.min(t)..=b.max(t)).flat_map(move |y| xs.clone().map(move |x| (x, y))))
}

/// A page's missing-drawing check. Text and path geometry are both in PDF user space.
/// Retain positive evidence even if a later operation stops the image reader.
pub struct DrawingCheck<'a> {
    text: &'a [TextBlock],
    hidden: &'a HashSet<ObjRef>,
    unit: f64,
    marks: usize,
    cells: HashMap<(i32, i32), Vec<&'a TextBlock>>,
    remaining: usize,
    found: bool,
    pub(super) incomplete: bool,
    pub(super) crop: [f64; 4],
}

impl<'a> DrawingCheck<'a> {
    pub fn new(text: &'a [TextBlock], hidden: &'a HashSet<ObjRef>, unit: f64) -> Self {
        Self { text, hidden, unit, marks: 0, cells: HashMap::new(), remaining: MAX_CHECKS, found: false, incomplete: false, crop: [0.0; 4] }
    }

    /// A visible drawing was detected. This is a heuristic, not a fidelity guarantee.
    pub fn found(&self) -> bool {
        self.found
    }

    /// A limit or damaged stream prevented a full check.
    pub fn incomplete(&self) -> bool {
        self.incomplete || self.remaining == 0
    }

    fn inspect(&mut self, state: &ImageState, bounds: [f64; 4], rectangle: bool, shading: bool) {
        let Some(visible) = intersection(state.placement.clip, bounds) else { return };
        let [x0, y0, x1, y1] = visible;
        let width = (x1 - x0) * self.unit;
        let height = (y1 - y0) * self.unit;
        if rectangle && (visible == self.crop || width.min(height) <= RULE_PT) {
            return;
        }
        // A bounding rectangle alone includes the empty corners and holes of a clip.
        // Sample the overlap, conservatively skipping uncertain slivers.
        for clip in &state.placement.clips {
            if !spend(&mut self.remaining, clip.path.elements().len().saturating_mul(5)) {
                return;
            }
            if ![(0.5, 0.5), (0.1, 0.1), (0.1, 0.9), (0.9, 0.1), (0.9, 0.9)].iter().any(|&(u, v)| {
                let winding = clip.path.winding(Point::new(x0 + (x1 - x0) * u, y0 + (y1 - y0) * v));
                if clip.even_odd { winding % 2 != 0 } else { winding != 0 }
            }) {
                return;
            }
        }
        if rectangle && !shading && !self.text.is_empty() {
            let matches = |block: &TextBlock| {
                let [l, b, r, t] = block.rect;
                let box_around_text = l >= x0 && b >= y0 && r <= x1 && t <= y1;
                let behind_words = (l - x0) * self.unit <= SIDE_PAD_PT
                    && (x1 - r) * self.unit <= SIDE_PAD_PT
                    && x0 < r
                    && x1 > l
                    && y1 > b
                    && y0 < t
                    && (b - y0) * self.unit <= HIGHLIGHT_PAD_PT
                    && (y1 - t) * self.unit <= HIGHLIGHT_PAD_PT;
                (box_around_text || behind_words) && !block.text.trim().is_empty()
            };
            // Scan sparse text directly for large boxes. For thousands of small
            // word backgrounds, build the grid once under the same page budget.
            let (count, query) = cells(visible, self.unit);
            if count >= self.text.len() {
                for block in self.text {
                    if !spend(&mut self.remaining, 1) || matches(block) {
                        return;
                    }
                }
            } else {
                if self.cells.is_empty() {
                    for block in self.text {
                        for cell in cells(block.rect, self.unit).1 {
                            if !spend(&mut self.remaining, 1) {
                                return;
                            }
                            self.cells.entry(cell).or_default().push(block);
                        }
                    }
                }
                for cell in query {
                    if !spend(&mut self.remaining, 1) {
                        return;
                    }
                    let Some(blocks) = self.cells.get(&cell) else { continue };
                    for block in blocks {
                        if !spend(&mut self.remaining, 1) || matches(block) {
                            return;
                        }
                    }
                }
            }
        }
        if width.max(height) <= SMALL_MARK_PT {
            self.marks = self.marks.saturating_add(1);
            if self.marks < MARKS_PER_SERIES {
                return;
            }
        }
        self.found = true;
    }

    fn path(&mut self, state: &ImageState, stroke: bool) {
        // A single paint operation can fill a whole bar chart or scatter plot.
        let mut rest = state.path.elements();
        while let [_, tail @ ..] = rest {
            let len = tail.iter().position(|el| matches!(el, PathEl::MoveTo(_))).map_or(rest.len(), |n| n.saturating_add(1));
            let Some((part, next)) = rest.split_at_checked(len) else { break };
            rest = next;
            let path = part.strip_suffix(&[PathEl::ClosePath]).unwrap_or(part);
            if path.len() < 2 || (!stroke && matches!(path, [_, PathEl::LineTo(_)])) {
                continue;
            }
            let rect = path.bounding_box();
            // Ignore horizontal and vertical rules, including table and heading lines.
            if rect.width() <= 0.0 || rect.height() <= 0.0 {
                continue;
            }
            // Some writers draw back to the first corner explicitly before closing.
            let corners = match path {
                [PathEl::MoveTo(first), _, _, _, PathEl::LineTo(last)] if first == last => path.split_last().map_or(path, |(_, rest)| rest),
                _ => path,
            };
            let rectangle = match corners {
                [PathEl::MoveTo(a), PathEl::LineTo(b), PathEl::LineTo(c), PathEl::LineTo(d)] => {
                    (a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y) || (a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x)
                }
                _ => false,
            };
            self.inspect(state, [rect.x0, rect.y0, rect.x1, rect.y1], rectangle, false);
            if self.found || self.remaining == 0 {
                break;
            }
        }
    }
}

/// Direct sh ignores Background (ISO 32000-1, Table 78). Without extension
/// the two endpoint discs bound every intermediate circle of a radial
/// shading, even when the centres differ.
fn radial_bounds(doc: &Document, shading: &Dict) -> Option<[f64; 4]> {
    if doc.resolve(shading.get(b"ShadingType")?).as_int()? != 3 {
        return None;
    }
    if let Some(extend) = shading.get(b"Extend") {
        let flags = doc.resolve(extend);
        let [start, end] = flags.as_array()?.as_slice() else { return None };
        if ![start, end].iter().all(|flag| matches!(&*doc.resolve(flag), Object::Bool(false))) {
            return None;
        }
    }
    let coords = doc.resolve(shading.get(b"Coords")?);
    let [x, y, r, u, v, s] = coords.as_array()?.as_slice() else { return None };
    let number = |value| doc.resolve(value).as_f64().filter(|n| n.is_finite());
    let (x, y, r, u, v, s) = (number(x)?, number(y)?, number(r)?, number(u)?, number(v)?, number(s)?);
    if r < 0.0 || s < 0.0 {
        return None;
    }
    Some([(x - r).min(u - s), (y - r).min(v - s), (x + r).max(u + s), (y + r).max(v + s)])
}

#[derive(Clone, Copy, Default)]
pub(super) struct Paint {
    clear_fill: bool,
    clear_stroke: bool,
    hidden: bool,
}

/// Graphics state is saved by q/Q, marked content by BMC/BDC/EMC. A form inherits
/// visibility at the call site, with its own local stacks.
#[derive(Default)]
pub(super) struct Scope {
    paint: Paint,
    saved: Vec<Paint>,
    hidden_depth: usize,
}

impl Scope {
    pub(super) fn new(paint: Paint) -> Self {
        Self { paint, ..Self::default() }
    }

    pub(super) fn form(&self, check: &DrawingCheck<'_>, dict: &Dict) -> Paint {
        let hidden =
            self.paint.hidden || self.hidden_depth > 0 || dict.get(b"OC").and_then(Object::as_ref).is_some_and(|id| check.hidden.contains(&id));
        Paint { hidden, ..self.paint }
    }

    pub(super) fn observe(&mut self, check: &mut DrawingCheck<'_>, doc: &Document, resources: &Dict, st: &ImageState, op: &Op) {
        if check.found || check.remaining == 0 || self.paint.hidden {
            return;
        }
        let mut held = None;
        match op.op.as_slice() {
            b"q" => self.saved.push(self.paint),
            b"Q" => {
                if let Some(paint) = self.saved.pop() {
                    self.paint = paint;
                }
            }
            b"gs" => {
                if let Some(name) = op.name(0)
                    && let Some(entry) = crate::text::resource_dict(doc, resources, b"ExtGState", &mut held).and_then(|d| d.get(name))
                    && let Some(gs) = doc.resolve(entry).as_dict()
                {
                    if let Some(alpha) = gs.get(b"ca").and_then(|a| doc.resolve(a).as_f64()) {
                        self.paint.clear_fill = alpha <= 0.0;
                    }
                    if let Some(alpha) = gs.get(b"CA").and_then(|a| doc.resolve(a).as_f64()) {
                        self.paint.clear_stroke = alpha <= 0.0;
                    }
                }
            }
            b"BDC" | b"BMC" => {
                if self.hidden_depth > 0
                    || (op.name(0) == Some(b"OC")
                        && op
                            .name(1)
                            .and_then(|name| crate::text::resource_dict(doc, resources, b"Properties", &mut held)?.get(name)?.as_ref())
                            .is_some_and(|id| check.hidden.contains(&id)))
                {
                    self.hidden_depth = self.hidden_depth.saturating_add(1);
                }
            }
            b"EMC" => self.hidden_depth = self.hidden_depth.saturating_sub(1),
            _ if self.hidden_depth > 0 => {}
            b"sh" if !self.paint.clear_fill => {
                if let Some(name) = op.name(0)
                    && let Some(entry) = crate::text::resource_dict(doc, resources, b"Shading", &mut held).and_then(|d| d.get(name))
                    && let Some(shading) = doc.resolve(entry).as_dict()
                {
                    let bbox = shading.get(b"BBox").and_then(|v| {
                        let array = doc.resolve(v);
                        let [a, b, c, d] = array.as_array()?.as_slice() else { return None };
                        Some(st.placement.matrix.bbox([
                            doc.resolve(a).as_f64()?,
                            doc.resolve(b).as_f64()?,
                            doc.resolve(c).as_f64()?,
                            doc.resolve(d).as_f64()?,
                        ]))
                    });
                    let bounds = bbox.or_else(|| radial_bounds(doc, shading).map(|rect| st.placement.matrix.bbox(rect)));
                    check.inspect(st, bounds.unwrap_or(st.placement.clip), true, true);
                }
            }
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                let stroke = !self.paint.clear_stroke && !matches!(op.op.as_slice(), b"f" | b"f*" | b"F");
                let fill = !self.paint.clear_fill && !matches!(op.op.as_slice(), b"S" | b"s");
                if stroke || fill {
                    check.path(st, stroke);
                }
            }
            _ => {}
        }
    }
}
