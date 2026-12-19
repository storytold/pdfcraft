//! Edit a PDF ▸ vector paths: lines, rectangles and curves the page's own content streams paint
//! (ISO 32000-2 §8.5). A path object is its construction operators (`m l c v y h re`) and the
//! painting operator that ends it. Moving one shifts the coordinates of its construction
//! operators in place, so repeated moves add no operators and every other byte is kept.

use std::collections::{BTreeMap, BTreeSet};

use kurbo::{BezPath, ParamCurveNearest, PathEl, Point, Shape};
use pdfcraft_content::{Matrix, Op};
use pdfcraft_cos::{Document, ObjRef, Object};

use crate::EditError;
use crate::text::{ContentStream, content_streams, joined};

/// Paths one page's inventory lists at most. A page that paints more (a detailed drawing) is
/// still shown, printed and edited otherwise; only its paths are not offered one by one.
pub(crate) const MAX_PAGE_PATHS: usize = 5_000;
const MAX_STATE_DEPTH: usize = 4_096;
const MAX_PATH_ELEMENTS: usize = 16_384;
const MAX_COORDINATE: f64 = 1e9;
/// Half the width of the thinnest stroke a click can still find (user-space points).
const MIN_STROKE_HALF: f64 = 0.5;

/// A path a page paints.
#[derive(Clone, Debug, PartialEq)]
pub struct PagePath {
    /// Its painted box in user space, half the stroke width included.
    pub rect: [f64; 4],
    pub stroked: bool,
    pub filled: bool,
    /// The content stream its first operator is in, and the joined-stream indexes ([`Pieces`])
    /// of its first construction operator and of its painting operator.
    stream: usize,
    first: usize,
    paint: usize,
    /// The CTM it is drawn in.
    matrix: Matrix,
    /// Its outline in user space, for hit testing.
    outline: BezPath,
    even_odd: bool,
    stroke_half: f64,
}

impl PagePath {
    /// Whether user-space `point` is on its stroke or inside its fill, within `tolerance`.
    pub fn contains(&self, point: [f64; 2], tolerance: f64) -> bool {
        let tolerance = if tolerance.is_finite() { tolerance.clamp(0.0, 1e6) } else { 0.0 };
        if !point.iter().all(|v| v.is_finite()) {
            return false;
        }
        let reach = tolerance + if self.stroked { self.stroke_half } else { 0.0 };
        let [x0, y0, x1, y1] = self.rect;
        if point[0] < x0 - reach || point[0] > x1 + reach || point[1] < y0 - reach || point[1] > y1 + reach {
            return false;
        }
        let p = Point::new(point[0], point[1]);
        if self.filled {
            let winding = self.outline.winding(p);
            if if self.even_odd { winding % 2 != 0 } else { winding != 0 } {
                return true;
            }
        }
        // A fill's edge counts too, so a thin filled bar can be picked up near it.
        let reach_sq = reach * reach;
        self.outline.segments().any(|seg| seg.nearest(p, 1e-3).distance_sq <= reach_sq)
    }

    /// The box of its geometry in user space, without the stroke: where resize handles go.
    pub fn bounds(&self) -> [f64; 4] {
        let b = self.outline.bounding_box();
        [b.x0, b.y0, b.x1, b.y1]
    }

    /// Where it is painted among the operators of the page's streams joined, as
    /// [`PageImage::paint_index`](crate::PageImage::paint_index) counts them: the larger is drawn over the other.
    pub fn paint_index(&self) -> usize {
        self.paint
    }

    /// Its two ends in user space when it is one straight segment (`m` then `l`), as a drawn line is.
    pub fn line(&self) -> Option<[[f64; 2]; 2]> {
        match self.outline.elements() {
            [PathEl::MoveTo(a), PathEl::LineTo(b)] if a != b => Some([[a.x, a.y], [b.x, b.y]]),
            _ => None,
        }
    }
}

fn page_of(doc: &Document, page: usize) -> Result<pdfcraft_model::Page, EditError> {
    pdfcraft_model::pages(doc).into_iter().nth(page).ok_or(EditError::NoSuchPage(page))
}

fn is_construction(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re")
}

fn is_paint(op: &Op) -> bool {
    matches!(op.op.as_slice(), b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*")
}

/// The path being built: from its first construction operator up to its painting operator.
struct Building {
    stream: usize,
    first: usize,
    matrix: Matrix,
    outline: BezPath,
    /// False once something makes moving its coordinates alone unsafe: a transform or graphics
    /// state change inside it, an out-of-range coordinate, or being inside a text object.
    movable: bool,
}

impl Building {
    fn point(&self, x: f64, y: f64) -> Option<Point> {
        let (x, y) = self.matrix.apply(x, y);
        (x.is_finite() && y.is_finite()).then(|| Point::new(x, y))
    }

    fn add(&mut self, op: &Op) {
        let in_range = op.operands.iter().all(|v| v.as_f64().is_none_or(|v| v.is_finite() && v.abs() <= MAX_COORDINATE));
        if !in_range || self.outline.elements().len() > MAX_PATH_ELEMENTS {
            self.movable = false;
            return;
        }
        // BezPath's line_to and friends need a subpath to extend; a segment before any `m`
        // draws nothing (#3581).
        let open = self.outline.elements().last().is_some();
        match op.op.as_slice() {
            b"m" => {
                if let Some([x, y]) = op.nums::<2>()
                    && let Some(p) = self.point(x, y)
                {
                    self.outline.move_to(p);
                }
            }
            b"l" => {
                if let Some([x, y]) = op.nums::<2>()
                    && let Some(p) = self.point(x, y)
                    && open
                {
                    self.outline.line_to(p);
                }
            }
            b"c" => {
                if let Some([x1, y1, x2, y2, x3, y3]) = op.nums::<6>()
                    && let (Some(a), Some(b), Some(c)) = (self.point(x1, y1), self.point(x2, y2), self.point(x3, y3))
                    && open
                {
                    self.outline.curve_to(a, b, c);
                }
            }
            b"v" => {
                if let Some([x2, y2, x3, y3]) = op.nums::<4>()
                    && let Some(current) = self.outline.elements().last().and_then(|e| e.end_point())
                    && let (Some(b), Some(c)) = (self.point(x2, y2), self.point(x3, y3))
                {
                    self.outline.curve_to(current, b, c);
                }
            }
            b"y" => {
                if let Some([x1, y1, x3, y3]) = op.nums::<4>()
                    && let (Some(a), Some(c)) = (self.point(x1, y1), self.point(x3, y3))
                    && open
                {
                    self.outline.curve_to(a, c, c);
                }
            }
            b"h" => {
                if open {
                    self.outline.close_path();
                }
            }
            b"re" => {
                if let Some([x, y, w, h]) = op.nums::<4>()
                    && let (Some(a), Some(b), Some(c), Some(d)) =
                        (self.point(x, y), self.point(x + w, y), self.point(x + w, y + h), self.point(x, y + h))
                {
                    self.outline.move_to(a);
                    self.outline.line_to(b);
                    self.outline.line_to(c);
                    self.outline.line_to(d);
                    self.outline.close_path();
                }
            }
            _ => {}
        }
    }
}

/// The paths page `page` (0-based) paints in its own content streams, in drawing order. Paths
/// inside Form XObjects belong to that grouped artwork (see [`crate::images`]); clipping paths
/// and paths that paint nothing (`n`) are not listed.
pub fn page_paths(doc: &Document, page: usize) -> Result<Vec<PagePath>, EditError> {
    let p = page_of(doc, page)?;
    let pieces = joined(&content_streams(doc, &p.dict)?);
    let mut out = Vec::new();
    let mut matrix = Matrix::IDENTITY;
    let mut line_width = 1.0_f64;
    let mut stack: Vec<(Matrix, f64)> = Vec::new();
    let mut in_text = false;
    let mut clip = false;
    let mut building: Option<Building> = None;
    for (i, op) in pieces.parse().ops.iter().enumerate() {
        if is_construction(op) {
            let b = building.get_or_insert_with(|| Building {
                stream: pieces.pieces_of(op).0,
                first: i,
                matrix,
                outline: BezPath::new(),
                movable: !in_text,
            });
            b.add(op);
            continue;
        }
        if is_paint(op) {
            if let Some(b) = building.take()
                && b.movable
                && !clip
                && !op.is("n")
                && let Some(path) = finished(b, i, op, line_width)
            {
                if out.len() >= MAX_PAGE_PATHS {
                    // Listing only some of a drawing's paths would leave the rest unreachable
                    // for no visible reason; offer none.
                    return Ok(Vec::new());
                }
                out.push(path);
            }
            clip = false;
            continue;
        }
        match op.op.as_slice() {
            b"q" => {
                if stack.len() >= MAX_STATE_DEPTH {
                    return Err(EditError::Invalid("the page's graphics state is too deeply nested".into()));
                }
                stack.push((matrix, line_width));
            }
            b"Q" => {
                if let Some((m, w)) = stack.pop() {
                    (matrix, line_width) = (m, w);
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    matrix = Matrix(m).then(&matrix);
                }
            }
            b"w" => {
                if let Some(w) = op.num(0).filter(|w| w.is_finite() && *w >= 0.0) {
                    line_width = w;
                }
            }
            b"BT" => in_text = true,
            b"ET" => in_text = false,
            b"W" | b"W*" => clip = true,
            _ => {}
        }
        // A transform or saved state inside a path object changes how its later points are
        // read; its coordinates can't be shifted by one offset.
        if matches!(op.op.as_slice(), b"q" | b"Q" | b"cm")
            && let Some(b) = building.as_mut()
        {
            b.movable = false;
        }
    }
    Ok(out)
}

/// The listed path for `b`, painted by `op` (at `paint`); `None` when it shows nothing.
fn finished(b: Building, paint: usize, op: &Op, line_width: f64) -> Option<PagePath> {
    let stroked = matches!(op.op.as_slice(), b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
    let filled = matches!(op.op.as_slice(), b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*");
    let even_odd = matches!(op.op.as_slice(), b"f*" | b"B*" | b"b*");
    if b.outline.elements().is_empty() {
        return None;
    }
    let bounds = b.outline.bounding_box();
    // The CTM's largest stretch (its linear part's largest singular value), so a stroke drawn
    // under a non-uniform scale is found everywhere it shows, and one drawn unscaled keeps its
    // own width.
    let [a, bb, c, d, _, _] = b.matrix.0;
    let half_sum = (a * a + bb * bb + c * c + d * d) / 2.0;
    let det = a * d - bb * c;
    let scale = (half_sum + (half_sum * half_sum - det * det).max(0.0).sqrt()).sqrt();
    let stroke_half = if stroked { (line_width * scale / 2.0).max(MIN_STROKE_HALF) } else { 0.0 };
    if !stroked && (bounds.width() <= 0.0 || bounds.height() <= 0.0) {
        // A fill with no area paints nothing.
        return None;
    }
    let rect = [bounds.x0 - stroke_half, bounds.y0 - stroke_half, bounds.x1 + stroke_half, bounds.y1 + stroke_half];
    if !rect.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) || rect[2] <= rect[0] || rect[3] <= rect[1] {
        return None;
    }
    Some(PagePath { rect, stroked, filled, stream: b.stream, first: b.first, paint, matrix: b.matrix, outline: b.outline, even_odd, stroke_half })
}

/// The paths of `page` that Edit a PDF offers, each with its [`page_paths`] index (the
/// [`ObjectKind::Path`](crate::ObjectKind::Path) index): those in the streams of added content,
/// `excluded` (that item's own drawing), are left out.
pub fn selectable_paths(doc: &Document, page: usize, excluded: &BTreeSet<ObjRef>) -> Result<Vec<(usize, PagePath)>, EditError> {
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    Ok(page_paths(doc, page)?
        .into_iter()
        .enumerate()
        .filter(|(_, path)| !all.get(path.stream).and_then(|s| s.entry.as_ref()).is_some_and(|r| excluded.contains(&r)))
        .collect())
}

/// The topmost path among `paths` (from [`selectable_paths`]) at user-space `point`, within
/// `tolerance` points of its stroke or inside its fill: its [`page_paths`] index.
pub fn topmost_path_at(paths: &[(usize, PagePath)], point: [f64; 2], tolerance: f64) -> Option<usize> {
    paths.iter().rev().find(|(_, path)| path.contains(point, tolerance)).map(|(i, _)| *i)
}

/// The topmost listed path (its [`page_paths`] index) at user-space `point`, within
/// `tolerance` points of its stroke or inside its fill. This reads which streams are added
/// content from the whole document; a caller that already knows them uses [`selectable_paths`]
/// and [`topmost_path_at`].
pub fn path_at(doc: &Document, page: usize, point: [f64; 2], tolerance: f64) -> Result<Option<usize>, EditError> {
    let excluded = crate::list_added(doc).into_iter().filter(|a| a.page == page).map(|a| a.obj).collect();
    Ok(topmost_path_at(&selectable_paths(doc, page, &excluded)?, point, tolerance))
}

/// The joined-stream indexes ([`joined`]) of the painting operators of paths `indexes` (from
/// [`page_paths`]): what a copy keeps of them, their construction coming along with each.
pub(crate) fn paint_ops(doc: &Document, page: usize, indexes: &[usize]) -> Result<BTreeSet<usize>, EditError> {
    if indexes.is_empty() {
        return Ok(BTreeSet::new());
    }
    let paths = page_paths(doc, page)?;
    indexes
        .iter()
        .map(|i| {
            paths.get(*i).map(|p| p.paint).ok_or_else(|| EditError::Invalid("a selected path no longer exists; select the objects again".into()))
        })
        .collect()
}

/// A coordinate a path is still read with ([`Building::add`]).
fn fits(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORDINATE
}

/// `op` with its points shifted by `d` (in the path's own coordinates); `None` for an operator with no
/// points (`h`) or whose operands don't read, which drew nothing either. Refused when a value written
/// would leave the range a path is read in, so a moved path can't drop out of the page's paths and
/// renumber those after it.
fn shifted(op: &Op, d: [f64; 2]) -> Result<Option<Op>, EditError> {
    let too_large = || EditError::Invalid("the path move is too large".into());
    let point_count = match op.op.as_slice() {
        b"m" | b"l" => 1,
        b"v" | b"y" => 2,
        b"c" => 3,
        b"re" => {
            let Some([x, y, w, h]) = op.nums::<4>() else { return Ok(None) };
            let (x, y) = (x + d[0], y + d[1]);
            if ![x, y, x + w, y + h].into_iter().all(fits) {
                return Err(too_large());
            }
            return Ok(Some(Op::new("re", [x, y, w, h].map(Object::Real).to_vec())));
        }
        _ => return Ok(None),
    };
    let values = op
        .operands
        .len()
        .checked_sub(point_count * 2)
        .and_then(|start| op.operands.get(start..))
        .and_then(|values| values.iter().map(Object::as_f64).collect::<Option<Vec<_>>>());
    let Some(values) = values else { return Ok(None) };
    let moved: Vec<f64> = values.iter().enumerate().map(|(k, v)| v + d[k % 2]).collect();
    if !moved.iter().copied().all(fits) {
        return Err(too_large());
    }
    Ok(Some(Op { op: op.op.clone(), operands: moved.into_iter().map(Object::Real).collect(), inline: None, span: 0..0 }))
}

/// Move paths `indexes` (from [`page_paths`]) by user-space `offset`. Plans every change before
/// writing; only the selected paths' construction operators are rewritten.
pub(crate) fn translate_paths(doc: &mut Document, page: usize, indexes: &[usize], offset: [f64; 2]) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    let (p, all, paths) = read(doc, page)?;
    let pieces = joined(&all);
    let ops = pieces.parse().ops;
    let mut plans: BTreeMap<usize, Op> = BTreeMap::new();
    for index in indexes {
        let path = paths.get(*index).ok_or_else(|| EditError::Invalid("a selected path no longer exists".into()))?;
        if !ops.get(path.paint).is_some_and(is_paint) {
            return Err(EditError::Invalid("a selected path operation is missing".into()));
        }
        let inverse = path.matrix.invert().ok_or_else(|| EditError::Invalid("a selected path has no area".into()))?;
        let [a, b, c, d, _, _] = inverse.0;
        let local = [a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]];
        if !local.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
            return Err(EditError::Invalid("the path move is too large".into()));
        }
        for i in path.first..path.paint {
            let Some(op) = ops.get(i) else { continue };
            // `h` has no points; an operator whose operands don't read was not drawn either.
            if let Some(moved) = shifted(op, local)? {
                plans.insert(i, moved);
            }
        }
    }
    let data = crate::text::splice(&pieces, &ops, |index| match plans.remove(&index) {
        Some(op) => (vec![op], false),
        None => (Vec::new(), true),
    });
    let contents = crate::text::rewritten_contents(doc, &all, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// `op` with its points mapped by `local` (in the path's own coordinates): one operator, or for a
/// rectangle the map turns or skews, its four sides.
fn mapped(op: &Op, local: &Matrix) -> Option<Vec<Op>> {
    let num = |v: f64| Object::Real(v);
    let at = |x: f64, y: f64| {
        let (x, y) = local.apply(x, y);
        (fits(x) && fits(y)).then_some([x, y])
    };
    if op.is("re") {
        let [x, y, w, h] = op.nums::<4>()?;
        let [a, b, c, d, _, _] = local.0;
        if b == 0.0 && c == 0.0 {
            // Its far corner, and the size written, must read again as its origin does.
            let (origin, _, size) = (at(x, y)?, at(x + w, y + h)?, [w * a, h * d]);
            if !size.into_iter().all(fits) {
                return None;
            }
            return Some(vec![Op::new("re", vec![num(origin[0]), num(origin[1]), num(size[0]), num(size[1])])]);
        }
        let corners = [at(x, y)?, at(x + w, y)?, at(x + w, y + h)?, at(x, y + h)?];
        let mut ops = vec![Op::new("m", corners[0].map(num).to_vec())];
        ops.extend(corners[1..].iter().map(|p| Op::new("l", p.map(num).to_vec())));
        ops.push(Op::new("h", Vec::new()));
        return Some(ops);
    }
    let point_count = match op.op.as_slice() {
        b"m" | b"l" => 1,
        b"v" | b"y" => 2,
        b"c" => 3,
        _ => return None,
    };
    let start = op.operands.len().checked_sub(point_count * 2)?;
    let values = op.operands.get(start..)?.iter().map(Object::as_f64).collect::<Option<Vec<_>>>()?;
    let mut operands = Vec::with_capacity(values.len());
    for &[x, y] in values.as_chunks::<2>().0 {
        operands.extend(at(x, y)?.map(num));
    }
    Some(vec![Op { op: op.op.clone(), operands, inline: None, span: 0..0 }])
}

/// Map path `index` (from [`page_paths`]) by the user-space affine `map` (`[a b c d e f]`, ISO
/// 32000-2 §8.3.3): a resize maps its box to another, a line's end drag turns and stretches it
/// about its other end. Only its points change, so its stroke keeps its width and its colours
/// stay. A rectangle (`re`) stays one while the map keeps it upright; otherwise it is drawn as
/// its four sides. Refused, changing nothing, for a map that flattens it or sends it out of range.
pub fn transform_path(doc: &mut Document, page: usize, index: usize, map: [f64; 6]) -> Result<(), EditError> {
    if !map.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) || Matrix(map).invert().is_none() {
        return Err(EditError::Invalid("the path change must keep it a shape".into()));
    }
    let (p, all, paths) = read(doc, page)?;
    let path = paths.get(index).ok_or_else(|| EditError::Invalid("the selected path no longer exists".into()))?;
    let pieces = joined(&all);
    let ops = pieces.parse().ops;
    if !ops.get(path.paint).is_some_and(is_paint) {
        return Err(EditError::Invalid("the selected path operation is missing".into()));
    }
    let inverse = path.matrix.invert().ok_or_else(|| EditError::Invalid("the selected path has no area".into()))?;
    let local = path.matrix.then(&Matrix(map)).then(&inverse);
    let mut plans: BTreeMap<usize, Vec<Op>> = BTreeMap::new();
    for i in path.first..path.paint {
        let Some(op) = ops.get(i).filter(|op| is_construction(op) && !op.is("h")) else { continue };
        let moved = mapped(op, &local).ok_or_else(|| EditError::Invalid("the path change is too large".into()))?;
        plans.insert(i, moved);
    }
    let data = crate::text::splice(&pieces, &ops, |index| match plans.remove(&index) {
        Some(ops) => (ops, false),
        None => (Vec::new(), true),
    });
    let contents = crate::text::rewritten_contents(doc, &all, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The page, its content streams and its paths.
fn read(doc: &Document, page: usize) -> Result<(pdfcraft_model::Page, Vec<ContentStream>, Vec<PagePath>), EditError> {
    let paths = page_paths(doc, page)?;
    let p = page_of(doc, page)?;
    let all = content_streams(doc, &p.dict)?;
    Ok((p, all, paths))
}

/// Remove paths `indexes` (from [`page_paths`]): their construction operators and the operator
/// that paints them. Any other operator among them (a colour set inside the path object, which
/// readers tolerate) stays, so what is drawn after them is drawn as before. Plans every removal
/// before writing.
pub fn delete_paths(doc: &mut Document, page: usize, indexes: &[usize]) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    let (p, all, paths) = read(doc, page)?;
    let pieces = joined(&all);
    let ops = pieces.parse().ops;
    let mut removed = BTreeSet::new();
    for index in indexes {
        let path = paths.get(*index).ok_or_else(|| EditError::Invalid("a selected path no longer exists".into()))?;
        if !ops.get(path.paint).is_some_and(is_paint) {
            return Err(EditError::Invalid("a selected path operation is missing".into()));
        }
        removed.extend((path.first..path.paint).filter(|i| ops.get(*i).is_some_and(is_construction)));
        removed.insert(path.paint);
    }
    let data = crate::text::splice(&pieces, &ops, |index| (Vec::new(), !removed.contains(&index)));
    let contents = crate::text::rewritten_contents(doc, &all, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}
