//! A page's filled rectangles and their colours: the bands, boxes and cell backgrounds its content
//! paints, so exports can shade the paragraphs and table cells drawn on them (`w:shd` in Word,
//! ECMA-376 Part 1 §17.3.1.31 and §17.4.33) instead of losing them, which leaves white text on
//! a dark band invisible. The same walk reports the other paths a page paints (curves, slanted
//! lines: pie slices, chart lines, arcs) by their bounds, so exports can tell where a drawing is.

use pdfcraft_content::{Matrix, Op, parse};
use pdfcraft_cos::{DecodeBudget, Dict, Document, ObjRef, Object};

use crate::background::cmyk;
use crate::colour::{Space, set_colour, set_space};
use crate::{EditError, Rgb};

/// How deep `q` may nest (deeper saves are not tracked).
const MAX_SAVES: usize = 64;

/// At most this many fills are returned, and a path keeps at most this many rectangles, so a
/// hostile page stays bounded.
pub const MAX_FILLS: usize = 4096;

/// A filled rectangle thinner than this (points) is a rule, which [`crate::page_rules`] reports.
const THIN: f64 = crate::rules::THIN;

/// At most this many painted paths are returned ([`page_paths`]), as many as fills.
pub const MAX_PATHS: usize = MAX_FILLS;

/// A painted path that is neither a box nor a ruled line: one with a curve, a slanted line or a
/// turned rectangle in it (a pie slice, a chart's line, an arc).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathMark {
    /// A box `[x0, y0, x1, y1]` in default user space that holds what it paints: its points and
    /// the control points of its curves (which hold the curve, ISO 32000-2 §8.5.2.2), widened by
    /// half the line width when it is stroked, and clipped to the boxes of the forms it is in.
    pub rect: [f64; 4],
    /// The colour it is painted in as sRGB components in 0..=1 (its fill colour when filled, else
    /// its stroking colour); `None` in a colour space with no plain colour (a pattern).
    pub color: Option<Rgb>,
}

/// An opaque filled rectangle on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    /// Its box `[x0, y0, x1, y1]` in default user space (`x0 < x1`, `y0 < y1`).
    pub rect: [f64; 4],
    /// Its colour as sRGB components in 0..=1.
    pub color: Rgb,
}

#[derive(Clone)]
struct State {
    ctm: Matrix,
    space: Space,
    fill: Option<Rgb>,
    stroke_space: Space,
    stroke: Option<Rgb>,
    /// The line width (`w`) in user space units.
    line_width: f64,
    /// The stroking opacity (`CA`); a path stroked fully transparent paints nothing.
    stroke_alpha: f64,
    /// The fill opacity (`ca`); a fill that isn't opaque is left out, as its colour on the page
    /// depends on what is under it.
    alpha: f64,
    /// A soft mask (`/SMask` in an ExtGState) is in force: what is painted shows only where the
    /// mask lets it, which may be nowhere, so a fill's colour on the page is unknown.
    masked: bool,
    /// The box the forms being read and the clipping paths in force (`W`, `W*`) clip what is
    /// painted to (on the page, intersected); `None` when nothing clips.
    clip: Option<[f64; 4]>,
    /// The clip is that box exactly. A clipping path that isn't one upright rectangle (a curve, a
    /// turned box) clips to less than its box, so a fill's painted area is unknown under it.
    clip_exact: bool,
}

/// The page's opaque filled rectangles, in content (painting) order: rectangles (`re`) of paths
/// filled with `f`, `F`, `f*`, `B`, `B*`, `b` or `b*` in a gray, RGB or CMYK colour, upright on the page and
/// more than two points thick both ways (thinner ones are rules), the page's own and those the
/// form XObjects it draws paint (ISO 32000-2 §8.10: a form's content is painted where `Do` draws
/// it, under its `/Matrix` and the graphics state in force), within the walk's limits on forms
/// ([`crate::MAX_FORM_DEPTH`], [`crate::MAX_FORM_VISITS`]). Curved and slanted paths, patterns,
/// shadings, translucent fills, fills under a soft mask and fills under a clipping path that isn't
/// one upright rectangle are left out; a rectangular clip cuts the fills it covers. At most
/// [`MAX_FILLS`].
pub fn page_fills(doc: &Document, page: usize) -> Result<Vec<Fill>, EditError> {
    Ok(page_fills_and_paths(doc, page)?.0)
}

/// The other paths the page paints ([`PathMark`]), in content order, the page's own and those of
/// the forms it draws, read as [`page_fills`] reads them: paths with a curve (`c`, `v`, `y`), a
/// line more than two points out of level and plumb (straighter ones are rules,
/// [`crate::page_rules`]), or a rectangle turned on the page, filled or stroked. Paths only
/// clipped (`n`), and fills or strokes fully transparent (`ca` or `CA` 0), paint nothing and are
/// left out. At most [`MAX_PATHS`].
pub fn page_paths(doc: &Document, page: usize) -> Result<Vec<PathMark>, EditError> {
    Ok(page_fills_and_paths(doc, page)?.1)
}

/// [`page_fills`] and [`page_paths`] in one reading of the page.
pub fn page_fills_and_paths(doc: &Document, page: usize) -> Result<(Vec<Fill>, Vec<PathMark>), EditError> {
    let pages = pdfcraft_model::pages(doc);
    page_fills_and_paths_of(doc, pages.get(page).ok_or(EditError::NoSuchPage(page))?)
}

/// [`page_fills_and_paths`] of page `p` of `doc`.
///
/// Reading every page of a document one after another hands each page in from one walk of the
/// page tree ([`pdfcraft_model::pages`]): looking a page up by its index walks the tree up to it,
/// which over a long document's pages takes time in the square of their count.
pub fn page_fills_and_paths_of(doc: &Document, p: &pdfcraft_model::Page) -> Result<(Vec<Fill>, Vec<PathMark>), EditError> {
    let resources = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut decode = DecodeBudget::page();
    let streams = crate::text::content_streams_within(doc, &p.dict, &mut decode)?;
    // Unread content can change the graphics state used by every later stream.
    if streams.iter().any(|stream| stream.read != crate::text::Read::Whole) {
        return Err(EditError::Invalid("page content could not be completely decoded; cannot extract its filled areas safely".into()));
    }
    let pieces = crate::text::joined(&streams);
    let ops = pieces.parse().ops;
    let mut out = Painted::default();
    let mut forms = Forms { path: Vec::new(), budget: crate::text::FormBudget::new(decode) };
    let st = State {
        ctm: Matrix::IDENTITY,
        space: Space::Gray,
        fill: Some([0.0; 3]),
        stroke_space: Space::Gray,
        stroke: Some([0.0; 3]),
        line_width: 1.0,
        stroke_alpha: 1.0,
        alpha: 1.0,
        masked: false,
        clip: None,
        clip_exact: true,
    };
    walk(doc, &ops, &resources, st, &mut forms, &mut out);
    out.fills.truncate(MAX_FILLS);
    out.paths.truncate(MAX_PATHS);
    Ok((out.fills, out.paths))
}

/// What a walk collects.
struct Painted {
    fills: Vec<Fill>,
    paths: Vec<PathMark>,
    /// How many more pairs of rectangles the walk may compare looking for holes ([`holed`]).
    hole_checks: usize,
}

impl Default for Painted {
    fn default() -> Self {
        Self { fills: Vec::new(), paths: Vec::new(), hole_checks: MAX_HOLE_CHECKS }
    }
}

/// Most pairs of rectangles one page's walk compares looking for holes: past them a path of
/// several rectangles is taken to have one, so a hostile page stays bounded.
const MAX_HOLE_CHECKS: usize = 1 << 22;

impl Painted {
    fn full(&self) -> bool {
        self.fills.len() >= MAX_FILLS && self.paths.len() >= MAX_PATHS
    }
}

/// The current path's extent and whether it is drawing rather than boxes and rules.
#[derive(Default)]
struct Trace {
    /// The box of its points and control points on the page.
    bounds: Option<[f64; 4]>,
    /// It has a curve, a slanted line or a turned rectangle.
    drawn: bool,
    /// The current point and where the current subpath started.
    at: Option<(f64, f64)>,
    start: Option<(f64, f64)>,
}

impl Trace {
    fn add(&mut self, p: (f64, f64)) {
        if !(p.0.is_finite() && p.1.is_finite()) {
            return;
        }
        let b = self.bounds.get_or_insert([p.0, p.1, p.0, p.1]);
        *b = [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)];
    }

    /// A straight segment from the current point to `b`: slanted past what [`crate::page_rules`]
    /// takes for a rule, it is drawing.
    fn line_to(&mut self, b: (f64, f64)) {
        self.add(b);
        if let Some(a) = self.at
            && (a.0 - b.0).abs().min((a.1 - b.1).abs()) > THIN
        {
            self.drawn = true;
        }
        self.at = Some(b);
    }

    /// Follows `op`, read in the graphics state `st`: path construction extends the trace, and
    /// painting the path (or only clipping to it, `n`) ends it, reporting it to `out` when it is
    /// drawing ([`path_mark`]).
    fn read(&mut self, op: &Op, st: &State, out: &mut Painted) {
        let o = op.op.as_slice();
        match o {
            b"m" => {
                if let Some([x, y]) = op.nums::<2>() {
                    let p = st.ctm.apply(x, y);
                    self.add(p);
                    (self.at, self.start) = (Some(p), Some(p));
                }
            }
            b"l" => {
                if let Some([x, y]) = op.nums::<2>() {
                    self.line_to(st.ctm.apply(x, y));
                }
            }
            b"re" => {
                if let Some([x, y, w, h]) = op.nums::<4>() {
                    let q = [st.ctm.apply(x, y), st.ctm.apply(x + w, y), st.ctm.apply(x + w, y + h), st.ctm.apply(x, y + h)];
                    (self.at, self.start) = (Some(q[0]), Some(q[0]));
                    self.add(q[0]);
                    for p in [q[1], q[2], q[3], q[0]] {
                        self.line_to(p);
                    }
                }
            }
            b"h" => {
                if let Some(b) = self.start {
                    self.line_to(b);
                }
            }
            b"c" | b"v" | b"y" => {
                // The curve lies in the hull of its control points (ISO 32000-2 §8.5.2.2).
                let nums: Vec<f64> = op.operands.iter().filter_map(|o| o.as_f64()).take(6).collect();
                for [x, y] in nums.as_chunks::<2>().0 {
                    let p = st.ctm.apply(*x, *y);
                    self.add(p);
                    self.at = Some(p);
                }
                self.drawn = true;
            }
            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" => {
                if matches!(o, b"b" | b"b*" | b"s")
                    && let Some(b) = self.start
                {
                    self.line_to(b);
                }
                let (filled, stroked) = (!matches!(o, b"S" | b"s"), matches!(o, b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s"));
                let painted = std::mem::take(self);
                if out.paths.len() < MAX_PATHS
                    && painted.drawn
                    && let Some(mark) = path_mark(st, painted.bounds, filled, stroked)
                {
                    out.paths.push(mark);
                }
            }
            b"n" => *self = Trace::default(),
            _ => {}
        }
    }
}

/// The form XObjects a page's walk is inside, and what it may still spend on them.
struct Forms {
    path: Vec<ObjRef>,
    budget: crate::text::FormBudget,
}

/// The fills `ops` paint, read with `resources` from the graphics state `st`, into `out`; a form
/// they draw is read in turn, as a `q … Q` around its content.
fn walk(doc: &Document, ops: &[Op], resources: &Dict, mut st: State, forms: &mut Forms, out: &mut Painted) {
    let (mut held_cs, mut held_gs, none) = (None, None, Dict::new());
    let cs_res = crate::text::resource_dict(doc, resources, b"ColorSpace", &mut held_cs).unwrap_or(&none);
    let gstates = crate::text::resource_dict(doc, resources, b"ExtGState", &mut held_gs).unwrap_or(&none);
    let mut saved: Vec<State> = Vec::new();
    let mut lost_saves = 0usize;
    // The current path's rectangles in page space, the straight-line subpath being drawn (its
    // corners), and whether the path has anything else (a curve, or a subpath that isn't a box).
    let mut rects: Vec<[(f64, f64); 4]> = Vec::new();
    let mut corners: Vec<(f64, f64)> = Vec::new();
    let mut other = false;
    let mut trace = Trace::default();
    // A `W` or `W*` waiting for the path to end: it clips what is painted after that.
    let mut clipping = false;
    for op in ops {
        if out.full() {
            break;
        }
        let o = op.op.as_slice();
        let ends_path = matches!(o, b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" | b"n");
        // The clip the path ending here makes (ISO 32000-2 §8.5.4): its box, exactly when the path
        // is one upright rectangle; it applies once the path is painted.
        let new_clip = (clipping && ends_path).then(|| path_clip(&corners, &rects, other, trace.bounds));
        if ends_path {
            clipping = false;
        }
        trace.read(op, &st, out);
        match o {
            b"W" | b"W*" => clipping = true,
            b"q" => {
                if saved.len() < MAX_SAVES {
                    saved.push(st.clone());
                } else {
                    lost_saves = lost_saves.saturating_add(1);
                }
            }
            b"Q" => {
                if lost_saves > 0 {
                    lost_saves -= 1;
                } else if let Some(s) = saved.pop() {
                    st = s;
                }
            }
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    st.ctm = m.then(&st.ctm);
                }
            }
            b"g" => (st.space, st.fill) = (Space::Gray, op.nums::<1>().map(|[g]| [g; 3])),
            b"rg" => (st.space, st.fill) = (Space::Rgb, op.nums::<3>()),
            b"k" => (st.space, st.fill) = (Space::Cmyk, op.nums::<4>().map(cmyk)),
            b"G" => (st.stroke_space, st.stroke) = (Space::Gray, op.nums::<1>().map(|[g]| [g; 3])),
            b"RG" => (st.stroke_space, st.stroke) = (Space::Rgb, op.nums::<3>()),
            b"K" => (st.stroke_space, st.stroke) = (Space::Cmyk, op.nums::<4>().map(cmyk)),
            // Named spaces (an ICC profile, Indexed, Separation, Lab) through the resources.
            b"cs" => (st.space, st.fill) = set_space(doc, op, cs_res),
            b"CS" => (st.stroke_space, st.stroke) = set_space(doc, op, cs_res),
            b"sc" | b"scn" => st.fill = set_colour(&st.space, op),
            b"SC" | b"SCN" => st.stroke = set_colour(&st.stroke_space, op),
            b"w" => {
                if let Some([w]) = op.nums::<1>().filter(|[w]| w.is_finite() && *w >= 0.0) {
                    st.line_width = w;
                }
            }
            b"gs" => {
                let mut held = None;
                let gstate = match op.name(0).and_then(|n| gstates.get(n)) {
                    Some(g) => crate::text::dict_in_place(doc, g, &mut held),
                    None => None,
                };
                if let Some(ca) = gstate.and_then(|g| g.get(b"ca")).and_then(|v| doc.resolve(v).as_f64()) {
                    st.alpha = if ca.is_finite() { ca } else { 0.0 };
                }
                if let Some(ca) = gstate.and_then(|g| g.get(b"CA")).and_then(|v| doc.resolve(v).as_f64()) {
                    st.stroke_alpha = if ca.is_finite() { ca } else { 0.0 };
                }
                // `/None` takes the mask away; anything else sets one (ISO 32000-2 §11.6.5.2).
                if let Some(mask) = gstate.and_then(|g| g.get(b"SMask")) {
                    st.masked = doc.resolve(mask).as_name() != Some(b"None");
                }
                if let Some(w) = gstate.and_then(|g| g.get(b"LW")).and_then(|v| doc.resolve(v).as_f64()).filter(|w| w.is_finite() && *w >= 0.0) {
                    st.line_width = w;
                }
            }
            b"re" => match op.nums::<4>() {
                Some([x, y, w, h]) => {
                    if rects.len() < MAX_FILLS {
                        rects.push([st.ctm.apply(x, y), st.ctm.apply(x + w, y), st.ctm.apply(x + w, y + h), st.ctm.apply(x, y + h)]);
                    }
                }
                None => other = true,
            },
            // Many writers (LibreOffice among them) draw a box as four lines, `m l l l (l) h`: a
            // subpath of four corners is a rectangle like `re`'s.
            b"m" => {
                other |= close_subpath(&mut corners, &mut rects);
                if let Some([x, y]) = op.nums::<2>() {
                    corners.push(st.ctm.apply(x, y));
                } else {
                    other = true;
                }
            }
            b"l" => match op.nums::<2>() {
                Some([x, y]) if !corners.is_empty() && corners.len() <= 5 => corners.push(st.ctm.apply(x, y)),
                _ => other = true,
            },
            b"h" => other |= close_subpath(&mut corners, &mut rects),
            b"c" | b"v" | b"y" => other = true,
            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                // Filling closes an open subpath. A path with curves or other shapes besides its
                // rectangles is artwork, not a box.
                other |= close_subpath(&mut corners, &mut rects);
                let even_odd = matches!(op.op.as_slice(), b"f*" | b"B*" | b"b*");
                if !other
                    && !holed(&rects, even_odd, &mut out.hole_checks)
                    && st.alpha >= 0.999
                    && !st.masked
                    && st.clip_exact
                    && let Some(color) = st.fill
                {
                    let color = color.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
                    let clipped = |r: [f64; 4]| match st.clip {
                        Some(c) => thick([r[0].max(c[0]), r[1].max(c[1]), r[2].min(c[2]), r[3].min(c[3])]),
                        None => Some(r),
                    };
                    let room = MAX_FILLS.saturating_sub(out.fills.len());
                    out.fills.extend(rects.iter().filter_map(upright_box).filter_map(clipped).map(|rect| Fill { rect, color }).take(room));
                }
                (rects, other) = (Vec::new(), false);
            }
            b"S" | b"s" | b"n" => (rects, corners, other) = (Vec::new(), Vec::new(), false),
            b"Do" => {
                let Some(name) = op.name(0) else { continue };
                if let Some(form) = crate::text::form_call(doc, resources, name, st.ctm, &forms.path, &mut forms.budget) {
                    if let Some(r) = form.obj {
                        forms.path.push(r);
                    }
                    // A form paints only inside its `/BBox` (ISO 32000-2 §8.10.1), on the page
                    // under its matrix; a box that is missing or not four numbers clips nothing.
                    let bbox = form_bbox(doc, resources, name).map(|b| form.ctm.bbox(b));
                    let clip = match (st.clip, bbox) {
                        (Some(c), Some(b)) => Some([c[0].max(b[0]), c[1].max(b[1]), c[2].min(b[2]), c[3].min(b[3])]),
                        (c, b) => c.or(b),
                    };
                    let inner = State { ctm: form.ctm, clip, ..st.clone() };
                    walk(doc, &parse(&form.data).ops, form.resources(resources), inner, forms, out);
                    if form.obj.is_some() {
                        forms.path.pop();
                    }
                }
            }
            _ => {}
        }
        if let Some((bounds, exact)) = new_clip {
            st.clip_to(bounds, exact);
        }
    }
}

/// The clip a path ending makes: its box, and whether that is the clip exactly (the path is one
/// upright rectangle). `corners`, `rects` and `other` are the path as [`walk`] keeps it, and
/// `bounds` the box of all its points.
fn path_clip(corners: &[(f64, f64)], rects: &[[(f64, f64); 4]], other: bool, bounds: Option<[f64; 4]>) -> (Option<[f64; 4]>, bool) {
    let (mut c, mut r) = (corners.to_vec(), rects.to_vec());
    let more = other | close_subpath(&mut c, &mut r);
    match r.as_slice() {
        [q] if !more => upright_rect(q).map_or((bounds, false), |b| (Some(b), true)),
        _ => (bounds, false),
    }
}

impl State {
    /// Clips what is painted from now on to `bounds` too (`None`: an empty path, which clips
    /// everything away), exactly or not.
    fn clip_to(&mut self, bounds: Option<[f64; 4]>, exact: bool) {
        let b = bounds.unwrap_or([0.0, 0.0, -1.0, -1.0]);
        self.clip = Some(match self.clip {
            Some(c) => [c[0].max(b[0]), c[1].max(b[1]), c[2].min(b[2]), c[3].min(b[3])],
            None => b,
        });
        self.clip_exact &= exact;
    }
}

/// The mark a drawn path with `bounds` leaves when painted in `st` (filled, stroked or both), or
/// `None` when it paints nothing: no points, every paint fully transparent, or all of it outside
/// the forms' boxes.
fn path_mark(st: &State, bounds: Option<[f64; 4]>, filled: bool, stroked: bool) -> Option<PathMark> {
    let (filled, stroked) = (filled && st.alpha > 0.0, stroked && st.stroke_alpha > 0.0);
    let mut r = bounds?;
    if !(filled || stroked) {
        return None;
    }
    if stroked {
        // Half the line on each side of the path, on the page: the pen, a circle of the line's
        // width in user space, is an ellipse there, as wide and as tall as the transform makes it
        // along each axis (ISO 32000-2 §8.4.3.2).
        let (o, x, y) = (st.ctm.apply(0.0, 0.0), st.ctm.apply(1.0, 0.0), st.ctm.apply(0.0, 1.0));
        let half = |reach: f64| (st.line_width / 2.0 * reach).min(MAX_HALF_WIDTH);
        let (across, up) = (half((x.0 - o.0).hypot(y.0 - o.0)), half((x.1 - o.1).hypot(y.1 - o.1)));
        if across.is_finite() && up.is_finite() {
            r = [r[0] - across, r[1] - up, r[2] + across, r[3] + up];
        }
    }
    if let Some(c) = st.clip {
        r = [r[0].max(c[0]), r[1].max(c[1]), r[2].min(c[2]), r[3].min(c[3])];
    }
    if !(r.iter().all(|v| v.is_finite()) && r[0] <= r[2] && r[1] <= r[3]) {
        return None;
    }
    let color = if filled { st.fill } else { st.stroke }.map(|c| c.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }));
    Some(PathMark { rect: r, color })
}

/// Half the widest line [`crate::painted_rules`] reads as a line (points): a wider stroke widens a
/// path's box no further.
const MAX_HALF_WIDTH: f64 = crate::rules::MAX_WIDTH / 2.0;

/// Ends the straight-line subpath in `corners`: four corners (a fifth back on the first is the
/// same box) go to `rects` as a rectangle. Returns whether it was something else, which makes the
/// path artwork. An empty subpath is nothing.
fn close_subpath(corners: &mut Vec<(f64, f64)>, rects: &mut Vec<[(f64, f64); 4]>) -> bool {
    let mut c = std::mem::take(corners);
    if c.is_empty() {
        return false;
    }
    let same = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 0.01 && (a.1 - b.1).abs() <= 0.01;
    if c.len() == 5 && c.first().zip(c.last()).is_some_and(|(a, b)| same(*a, *b)) {
        c.pop();
    }
    match c.as_slice() {
        [a, b, cc, d] if rects.len() < MAX_FILLS => {
            rects.push([*a, *b, *cc, *d]);
            false
        }
        _ => true,
    }
}

/// The `/BBox` of the form XObject `name` in `resources`, in its own space (normalised), when it
/// is four finite numbers.
fn form_bbox(doc: &Document, resources: &Dict, name: &[u8]) -> Option<[f64; 4]> {
    let mut held = None;
    let form = doc.resolve(crate::text::resource_dict(doc, resources, b"XObject", &mut held)?.get(name)?);
    let Object::Stream(s) = &*form else { return None };
    let b = doc.resolve(s.dict.get(b"BBox")?);
    let v: Vec<f64> = b.as_array()?.iter().map(|x| doc.resolve(x).as_f64().filter(|v| v.is_finite())).collect::<Option<_>>()?;
    let [x0, y0, x1, y1] = <[f64; 4]>::try_from(v).ok()?;
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

/// Whether the rectangles of one filled path leave an unpainted hole, which [`Fill`]s, each
/// painted whole, can't show (ISO 32000-2 §8.5.3.3): two of them overlap under the even-odd rule,
/// or two that run opposite ways round overlap under the nonzero winding rule. Rectangles side by
/// side, or running the same way round, paint all of their area. Compares at most `budget` more
/// pairs, and past it takes the path to have a hole.
fn holed(rects: &[[(f64, f64); 4]], even_odd: bool, budget: &mut usize) -> bool {
    const EPS: f64 = 0.01;
    if rects.len() < 2 {
        return false;
    }
    // Each one's box, and which way round it runs (the sign of its area).
    let mut boxes: Vec<([f64; 4], bool)> = rects
        .iter()
        .map(|q| {
            let b = q.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| {
                [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]
            });
            let twice_area: f64 = (0..4).map(|i| q[i].0 * q[(i + 1) % 4].1 - q[(i + 1) % 4].0 * q[i].1).sum();
            (b, twice_area > 0.0)
        })
        .filter(|(b, _)| b.iter().all(|v| v.is_finite()))
        .collect();
    if !even_odd && (boxes.iter().all(|b| b.1) || boxes.iter().all(|b| !b.1)) {
        return false;
    }
    boxes.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
    for (i, (a, a_way)) in boxes.iter().enumerate() {
        for (b, b_way) in boxes.get(i + 1..).unwrap_or_default() {
            // Sorted by left edge: the rest start right of this one.
            if b[0] >= a[2] - EPS {
                break;
            }
            let Some(left) = budget.checked_sub(1) else { return true };
            *budget = left;
            let overlap = a[2].min(b[2]) - b[0] > EPS && a[3].min(b[3]) - a[1].max(b[1]) > EPS;
            if overlap && (even_odd || a_way != b_way) {
                return true;
            }
        }
    }
    false
}

/// `r` when it is more than [`THIN`] thick both ways.
fn thick(r: [f64; 4]) -> Option<[f64; 4]> {
    (r[2] - r[0] > THIN && r[3] - r[1] > THIN).then_some(r)
}

/// The box of an upright rectangle more than [`THIN`] thick both ways, or `None` for a slanted,
/// thin or non-finite one.
fn upright_box(q: &[(f64, f64); 4]) -> Option<[f64; 4]> {
    upright_rect(q).filter(|r| r[2] - r[0] > THIN && r[3] - r[1] > THIN)
}

/// The box of an upright rectangle with four distinct corners, or `None` for a slanted, flat or
/// non-finite one.
fn upright_rect(q: &[(f64, f64); 4]) -> Option<[f64; 4]> {
    let upright = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 0.01 || (a.1 - b.1).abs() <= 0.01;
    if !(upright(q[0], q[1]) && upright(q[1], q[2]) && upright(q[2], q[3]) && upright(q[3], q[0])) {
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
    if !(r.iter().all(|v| v.is_finite()) && r[2] - r[0] > 0.02 && r[3] - r[1] > 0.02) {
        return None;
    }
    // Each point is a different corner of the box: a path that goes back along an edge it drew
    // (`0 0 m 20 0 l 20 20 l 20 0 l`) passes the tests above but encloses nothing.
    let near = |a: f64, b: f64| (a - b).abs() <= 0.01;
    let corner = |p: (f64, f64)| match ((near(p.0, r[0]), near(p.0, r[2])), (near(p.1, r[1]), near(p.1, r[3]))) {
        ((true, _), (true, _)) => Some(0u8),
        ((_, true), (true, _)) => Some(1),
        ((_, true), (_, true)) => Some(2),
        ((true, _), (_, true)) => Some(3),
        _ => None,
    };
    let mut seen = [false; 4];
    for p in q {
        let c = usize::from(corner(*p)?);
        if std::mem::replace(seen.get_mut(c)?, true) {
            return None;
        }
    }
    Some(r)
}
