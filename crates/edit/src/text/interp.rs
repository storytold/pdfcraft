use super::fallback::is_type3_fallback;
use super::rewrite::vertical_advance;
use super::{Dict, Document, EditError, HashMap, Matrix, Metrics, Object, Op, Rc};
use crate::optional_content::Visibility;

/// Text and graphics state captured for rewriting.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TextState {
    pub(crate) font: Option<(String, f64)>,
    pub(crate) char_spacing: f64,
    pub(crate) word_spacing: f64,
    pub(crate) scale: f64,
    pub(super) leading: f64,
    pub(crate) rise: f64,
    pub(crate) fill: Vec<Op>,
    /// The text rendering mode (`Tr`); 3 is invisible text, as in an OCR layer over a scan.
    pub(crate) render_mode: i64,
    /// The stroke colour operators, the line width and the ExtGStates selected (see [`Ts`]):
    /// graphics state the text was painted with that [`TextState::ops`] doesn't restate.
    pub(super) stroke: Vec<Op>,
    pub(super) line_width: Option<f64>,
    ext_gstate: Vec<GsSelection>,
    /// The dash pattern and line cap in force (see [`Ts`]): compared, not restated.
    pub(super) dash: Dash,
    pub(super) line_cap: i64,
}

impl TextState {
    /// The state a page's content starts in (ISO 32000-2 §8.4.1, §9.3.1): what is in force on
    /// top of the page, after its content wrapped in `q`/`Q`.
    pub(crate) fn initial() -> Self {
        TextState {
            font: None,
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            fill: Vec::new(),
            render_mode: 0,
            stroke: Vec::new(),
            line_width: None,
            ext_gstate: Vec::new(),
            dash: (Vec::new(), 0.0),
            line_cap: 0,
        }
    }

    pub(super) fn of(ts: &Ts) -> Self {
        TextState {
            font: ts.font.as_ref().map(|(n, _)| (String::from_utf8_lossy(n).into_owned(), ts.size)),
            char_spacing: ts.char_spacing,
            word_spacing: ts.word_spacing,
            scale: ts.scale,
            leading: ts.leading,
            rise: ts.rise,
            fill: ts.fill.clone(),
            render_mode: ts.render_mode,
            stroke: ts.stroke.clone(),
            line_width: ts.line_width,
            ext_gstate: ts.ext_gstate.clone(),
            dash: ts.dash.clone(),
            line_cap: ts.line_cap,
        }
    }

    /// Operators that change how text is painted from `current` (the state where they run) to
    /// this one: the ExtGStates, stroke colour, line width and a visible rendering mode. A
    /// rewritten paragraph is drawn before its text object, so whatever that object set before
    /// its first show (`/GS1 gs`, `1 Tr 1 0 0 RG 2 w` inside `BT`, #3508/#3509) must be stated
    /// again. Empty when nothing differs.
    ///
    /// Only fill, stroke and fill-then-stroke (`Tr` 0–2) are restated: invisible text is revealed
    /// by [`reveal_ops`] and clipping text is refused, so neither is ever drawn this way.
    ///
    /// A `gs` has no inverse, so a selection `current` has and this state doesn't stays in force:
    /// run these inside a `q`/`Q` that starts from `current`, one per state drawn.
    ///
    /// `ctm` is the CTM where they run. A soft mask is placed by the CTM its `gs` ran at
    /// (ISO 32000-2 §11.6.5.2), so one selected at another CTM is selected there and the CTM
    /// set back.
    pub(crate) fn paint_ops(&self, current: &TextState, ctm: [f64; 6]) -> Vec<Op> {
        let n = pdfcraft_content::num;
        let mut v = Vec::new();
        // The selections both share stay in force; the ones after them are selected again in order.
        let shared = self.ext_gstate.iter().zip(&current.ext_gstate).take_while(|(a, b)| a == b).count();
        for sel in self.ext_gstate.iter().skip(shared) {
            sel.push_ops(&mut v, ctm);
        }
        // A reselected ExtGState may set `/LW`, so the width (already the effective one) follows it.
        let reselected = !v.is_empty();
        if self.stroke != current.stroke {
            if self.stroke.is_empty() {
                // The initial stroke colour: black in DeviceGray.
                v.push(Op::new("G", vec![n(0.0)]));
            } else {
                v.extend(self.stroke.iter().cloned());
            }
        }
        let width = self.line_width.unwrap_or(1.0);
        if reselected || width != current.line_width.unwrap_or(1.0) {
            v.push(Op::new("w", vec![n(width)]));
        }
        if (0..=2).contains(&self.render_mode) && self.render_mode != current.render_mode {
            v.push(Op::new("Tr", vec![Object::Int(self.render_mode)]));
        }
        v
    }

    /// Operators that set this state (inside a text object).
    pub(crate) fn ops(&self) -> Vec<Op> {
        let n = pdfcraft_content::num;
        let mut v = Vec::new();
        if let Some((f, size)) = &self.font {
            v.push(Op::new("Tf", vec![Object::name(f), n(*size)]));
        }
        v.push(Op::new("Tc", vec![n(self.char_spacing)]));
        v.push(Op::new("Tw", vec![n(self.word_spacing)]));
        v.push(Op::new("Tz", vec![n(self.scale * 100.0)]));
        v.push(Op::new("TL", vec![n(self.leading)]));
        v.push(Op::new("Ts", vec![n(self.rise)]));
        v.extend(self.fill.iter().cloned());
        v
    }
}

/// What a run is drawn in beyond its text state: the optional content groups of the `/OC`
/// marked-content sequences around it, and the effective graphics state parameters (`gs`) in
/// force. A rewrite writes a paragraph in its first run's place, so runs that differ here are
/// never joined: one in a hidden layer or at another opacity would lose it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Paint {
    layers: Vec<Vec<u8>>,
    gs: Gs,
    /// The clipping paths in force; text in different clips (table cells) is never one paragraph.
    shape: Rc<Shape>,
}

/// One point of a clipping path: the byte of the operator that added it (`m`, `l`, `c`, `v`, `y`, `re`
/// as `r`), so a curve never equals line segments through the same points, and its page-space position.
type Pt = (u8, f64, f64);

/// The most points one clip shape keeps. Past this a path is left out and only the bounds keep
/// telling clips apart, so a stream that builds huge paths cannot grow every run it shows.
const MAX_SHAPE_POINTS: usize = 1024;

/// The clipping paths (`W`/`W*`) in force: their intersected page-space bounding box, and each path's
/// fill rule and points. Two shapes are the same cell only when every path agrees, since equal bounds
/// can still show different parts of a cell. Beside [`Clip`], which only decides what is visible.
#[derive(Clone, Debug, Default)]
pub(super) struct Shape {
    bounds: Option<[f64; 4]>,
    paths: Vec<(bool, Vec<Pt>)>,
}

/// Whether two numbers are the same clip coordinate. The same clip computes the same numbers, so
/// only rounding noise is tolerated: a wider tolerance would join clips that are slivers apart.
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// Whether two clipping paths have the same fill rule and the same points.
fn same_path(a: &(bool, Vec<Pt>), b: &(bool, Vec<Pt>)) -> bool {
    a.0 == b.0 && a.1.len() == b.1.len() && a.1.iter().zip(&b.1).all(|(p, q)| p.0 == q.0 && near(p.1, q.1) && near(p.2, q.2))
}

impl PartialEq for Shape {
    fn eq(&self, other: &Shape) -> bool {
        let same_bounds = match (self.bounds, other.bounds) {
            (None, None) => true,
            (Some(a), Some(b)) => a.iter().zip(&b).all(|(x, y)| near(*x, *y)),
            _ => false,
        };
        same_bounds && self.paths.len() == other.paths.len() && self.paths.iter().zip(&other.paths).all(|(a, b)| same_path(a, b))
    }
}

/// The points a path-construction operator adds, in page space.
fn path_points(op: &Op, ctm: &Matrix) -> Vec<Pt> {
    let tag = if op.op.as_slice() == b"re" { b'r' } else { op.op.first().copied().unwrap_or(0) };
    let pts: Vec<(f64, f64)> = match op.op.as_slice() {
        b"re" => match op.nums::<4>() {
            Some([x, y, w, h]) => vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)],
            None => Vec::new(),
        },
        b"c" => op.nums::<6>().map_or_else(Vec::new, |[a, b, c, d, e, f]| vec![(a, b), (c, d), (e, f)]),
        b"v" | b"y" => op.nums::<4>().map_or_else(Vec::new, |[a, b, c, d]| vec![(a, b), (c, d)]),
        _ => op.nums::<2>().map_or_else(Vec::new, |[x, y]| vec![(x, y)]),
    };
    pts.into_iter().map(|(x, y)| ctm.apply(x, y)).map(|(x, y)| (tag, x, y)).collect()
}

/// The transparency parameters of the graphics state: what the `gs` operators have set, resolved,
/// so a repeated `gs` or two names with the same settings leave it as it was.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Gs {
    /// `ca`, the fill opacity.
    fill_alpha: f64,
    /// `CA`, the stroke opacity.
    stroke_alpha: f64,
    /// `BM`, the blend mode (`Compatible` is `Normal`).
    blend: Vec<u8>,
    /// `SMask`, when it is not `None`: the reference of an indirect soft mask, else the dictionary.
    soft_mask: Option<Object>,
}

impl Default for Gs {
    fn default() -> Self {
        Gs { fill_alpha: 1.0, stroke_alpha: 1.0, blend: b"Normal".to_vec(), soft_mask: None }
    }
}

impl Gs {
    /// Applies the parameters a graphics state parameter dictionary sets; the others stay.
    fn apply(&mut self, doc: &Document, params: &Dict) {
        let num = |key: &[u8]| params.get(key).and_then(|o| doc.resolve(o).as_f64()).filter(|v| v.is_finite());
        if let Some(v) = num(b"ca") {
            self.fill_alpha = v;
        }
        if let Some(v) = num(b"CA") {
            self.stroke_alpha = v;
        }
        if let Some(bm) = params.get(b"BM").map(|o| doc.resolve(o)) {
            let first = bm
                .as_name()
                .map(<[u8]>::to_vec)
                .or_else(|| bm.as_array().and_then(|a| a.iter().find_map(|o| doc.resolve(o).as_name().map(<[u8]>::to_vec))));
            if let Some(name) = first {
                self.blend = if name == b"Compatible" { b"Normal".to_vec() } else { name };
            }
        }
        if let Some(mask) = params.get(b"SMask") {
            self.soft_mask = match (mask.as_ref(), &*doc.resolve(mask)) {
                (_, Object::Name(_)) => None,
                (Some(r), _) => Some(Object::Ref(r)),
                (None, Object::Dict(d)) => Some(Object::Dict(d.clone())),
                (None, _) => None,
            };
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Origin {
    pub(crate) tm: [f64; 6],
    /// The text line matrix there (where the next line's Td/T* starts from).
    pub(crate) tlm: [f64; 6],
    /// Text-space units → user space (the scale of the text rendering matrix's y axis).
    pub(crate) k: f64,
    /// The CTM there (current space → page space), for moving the paragraph in page space.
    pub(crate) ctm: [f64; 6],
    pub(crate) baseline: f64,
    pub(crate) x: f64,
    pub(crate) state: TextState,
    pub(crate) bt_op: usize,
    pub(crate) bt_state: TextState,
}

/// The unit x axis of a text rendering matrix in user space (`(1, 0)` when it is degenerate).
pub(super) fn direction(m: &Matrix) -> (f64, f64) {
    let (x, y) = (m.0[0], m.0[1]);
    let length = x.hypot(y);
    if length.is_finite() && length > 1e-9 { (x / length, y / length) } else { (1.0, 0.0) }
}

/// User-space point `p` as `(along, across)` a baseline running in unit direction `dir`. Upright
/// text (`dir` = `(1, 0)`) keeps its coordinates, so lines and rows of turned text are found the
/// same way (#1443).
pub(super) fn to_frame(dir: (f64, f64), p: (f64, f64)) -> (f64, f64) {
    (p.0 * dir.0 + p.1 * dir.1, p.1 * dir.0 - p.0 * dir.1)
}

/// The box covering both `[x0, y0, x1, y1]` boxes.
pub(crate) fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// A convex part of the page, in page space: the corners of a convex polygon, in order. With fewer
/// than three corners it covers nothing.
pub(super) type Region = Vec<[f64; 2]>;

/// A clip, as the union of the convex regions it leaves visible: one for each rectangle of its
/// path. With no parts it leaves nothing visible.
pub(super) type Clip = Vec<Region>;

/// The most corners a clip region keeps. Each intersection with a four-cornered clip can add
/// corners, so past this a region becomes its bounding box: still all it held, and a stream that
/// sets clip after clip stays bounded.
const MAX_REGION_CORNERS: usize = 32;

/// The most parts a clip keeps. Clips intersect part by part, so past this its parts become one,
/// the box around them: still all they held, and the work stays bounded.
const MAX_CLIP_PARTS: usize = 16;

/// `r` (`[x0, y0, x1, y1]`, either way round) under `m`, keeping its shape when `m` turns or
/// skews it. A rectangle of no area is a region that covers nothing, however thin a rectangle
/// with area is; `None` when a corner, or its measure, is not finite.
pub(super) fn region(m: &Matrix, r: [f64; 4]) -> Option<Region> {
    let corners: Region = [(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])]
        .into_iter()
        .map(|(x, y)| {
            let (x, y) = m.apply(x, y);
            [x, y]
        })
        .collect();
    let finite = corners.iter().flatten().all(|v| v.is_finite()) && twice_area(&corners).is_finite() && perimeter(&corners).is_finite();
    finite.then(|| if encloses_area(&corners) { corners } else { Vec::new() })
}

/// The polygon's signed area, doubled: positive when its corners run anticlockwise (y up).
/// Measured from its first corner, so that far from the origin it keeps its precision.
fn twice_area(p: &[[f64; 2]]) -> f64 {
    let Some(o) = p.first() else { return 0.0 };
    p.iter().zip(p.iter().cycle().skip(1)).map(|(a, b)| (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1])).sum()
}

fn perimeter(p: &[[f64; 2]]) -> f64 {
    p.iter().zip(p.iter().cycle().skip(1)).map(|(a, b)| (b[0] - a[0]).hypot(b[1] - a[1])).sum()
}

/// Whether the polygon encloses any area: its area against the square of its perimeter, so the
/// answer is the same at any scale and a thin box still has one.
fn encloses_area(p: &[[f64; 2]]) -> bool {
    let around = perimeter(p);
    p.len() >= 3 && twice_area(p).abs() > 1e-12 * around * around
}

/// The four corners of the box around `points`.
fn bounding<'a>(points: impl Iterator<Item = &'a [f64; 2]>) -> Region {
    let b = points.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    vec![[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]
}

/// The part of `a` inside `b`, both convex (Sutherland-Hodgman: `a` cut by each edge of `b`). Clips
/// in force intersect, so text shows only where all of them let it through. Regions that share no
/// area (apart, or meeting only along an edge) leave an empty one, as does an empty `a` or `b`.
pub(super) fn intersect(a: &Region, b: &Region) -> Region {
    if a.len() < 3 || b.len() < 3 {
        return Vec::new();
    }
    let turn = twice_area(b).signum();
    let mut out = a.clone();
    for (p, q) in b.iter().zip(b.iter().cycle().skip(1)) {
        // Positive on the side of the edge `p` → `q` that `b` lies on.
        let inside = |v: &[f64; 2]| turn * ((q[0] - p[0]) * (v[1] - p[1]) - (q[1] - p[1]) * (v[0] - p[0]));
        let cut = std::mem::take(&mut out);
        for (s, e) in cut.iter().zip(cut.iter().cycle().skip(1)) {
            let (ds, de) = (inside(s), inside(e));
            if ds >= 0.0 {
                out.push(*s);
            }
            // The edge crosses the line: `ds - de` is not zero, as one is negative and one is not.
            if (ds >= 0.0) != (de >= 0.0) {
                let t = ds / (ds - de);
                out.push([s[0] + t * (e[0] - s[0]), s[1] + t * (e[1] - s[1])]);
            }
        }
    }
    if !encloses_area(&out) {
        return Vec::new();
    }
    if out.len() > MAX_REGION_CORNERS {
        out = bounding(out.iter());
    }
    out
}

/// The clip that leaves visible only what both `a` and `b` do: each part of one intersected with
/// each part of the other.
pub(super) fn clip_within(a: &Clip, b: &Clip) -> Clip {
    let mut out: Clip = a.iter().flat_map(|p| b.iter().map(move |q| intersect(p, q))).filter(|r| !r.is_empty()).collect();
    if out.len() > MAX_CLIP_PARTS {
        out = vec![bounding(out.iter().flatten())];
    }
    out
}

/// Whether the box `r` shows through `clip`: through any of its parts.
pub(super) fn clip_shows(r: [f64; 4], clip: &Clip) -> bool {
    clip.iter().any(|part| shows(r, part))
}

/// Whether the box `r` (`[x0, y0, x1, y1]`) and `region` share some area, by the separating axis
/// test: two convex shapes are apart exactly when their shadows on some axis, one of the box's or
/// a normal of one of the region's edges, do not overlap. Touching is not sharing.
pub(super) fn shows(r: [f64; 4], region: &Region) -> bool {
    if region.len() < 3 {
        return false;
    }
    let corners = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]];
    let apart = |axis: [f64; 2]| {
        let shadow = |points: &[[f64; 2]]| {
            points.iter().map(|p| p[0] * axis[0] + p[1] * axis[1]).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)))
        };
        let ((a0, a1), (b0, b1)) = (shadow(&corners), shadow(region));
        a1 <= b0 || b1 <= a0
    };
    // An edge of no length (two corners in one place) has no normal to test.
    let normals = region.iter().zip(region.iter().cycle().skip(1)).map(|(p, q)| [p[1] - q[1], q[0] - p[0]]).filter(|n| n[0] != 0.0 || n[1] != 0.0);
    !([[1.0, 0.0], [0.0, 1.0]].into_iter().chain(normals).any(apart))
}

#[derive(Clone)]
pub(super) struct Ts {
    pub(super) ctm: Matrix,
    /// The shapes of the clipping paths in force, which keep text of different table cells apart.
    pub(super) shape: Rc<Shape>,
    /// The clip in force, if any, as what it leaves visible: the intersection of every
    /// rectangular content-stream clip (`re` `W`/`W*` `n`, ISO 32000-2 §8.5.4) and every enclosing
    /// form's `/BBox` ([`super::lines`]), each in the shape its matrix gives it. `q`/`Q` save and
    /// restore it along with the rest of `Ts`.
    pub(super) clip: Option<Clip>,
    /// The operators that set the current fill colour (`g`, `rg`, `k`, or `cs` + `sc`/`scn`).
    pub(super) fill: Vec<Op>,
    pub(super) font: Option<(Vec<u8>, Rc<Metrics>)>,
    /// The Japanese or Hebrew fallback face the font subsets, when the font is one (see [`is_type3_fallback`]).
    pub(super) face: Option<String>,
    pub(super) size: f64,
    pub(super) char_spacing: f64,
    pub(super) word_spacing: f64,
    pub(super) scale: f64,
    pub(super) leading: f64,
    pub(super) rise: f64,
    pub(super) render_mode: i64,
    /// The transparency parameters the `gs` operators have set so far (see [`Paint`]).
    pub(super) gs: Gs,
    /// The font's vertical advance per unit of font size (`/DW2`'s w1, normally −1) when its
    /// CMap writes vertically (`WMode 1`, §9.7.4.3): each glyph then moves the pen down, not right.
    pub(super) vertical: Option<f64>,
    /// Why the font's writing mode couldn't be read (a broken or cyclic CMap). Its text is then
    /// listed as horizontal, but the lines in it are refused for editing.
    pub(super) unreadable: Option<Rc<str>>,
    /// The operators that set the current stroke colour (`G`, `RG`, `K`, or `CS` + `SC`/`SCN`).
    pub(super) stroke: Vec<Op>,
    /// The line width a `w` or an ExtGState's `/LW` set (`None`: the initial 1.0).
    pub(super) line_width: Option<f64>,
    /// The ExtGState resources selected with `gs`, oldest first (see [`select_gs`]).
    pub(super) ext_gstate: Vec<GsSelection>,
    /// The dash pattern a `d` or an ExtGState's `/D` set (initially solid: `[] 0`).
    pub(super) dash: Dash,
    /// The line cap a `J` or an ExtGState's `/LC` set (initially 0, butt).
    pub(super) line_cap: i64,
}

/// A dash pattern (ISO 32000-2 §8.4.3.6): the dash array and the phase.
type Dash = (Vec<f64>, f64);

/// The most dash array entries a pattern keeps; a longer one is ignored, as is a malformed one.
const MAX_DASH: usize = 32;

/// The dash pattern `array phase`, as `d` takes it and an ExtGState's `/D` holds it.
fn dash_pattern(doc: &Document, array: Option<&Object>, phase: Option<&Object>) -> Option<Dash> {
    let array = doc.resolve(array?);
    let items = array.as_array().filter(|a| a.len() <= MAX_DASH)?;
    let finite = |o: &Object| doc.resolve(o).as_f64().filter(|v| v.is_finite());
    Some((items.iter().map(finite).collect::<Option<Vec<_>>>()?, finite(phase?)?))
}

/// A line cap style, as `J` takes it and an ExtGState's `/LC` holds it: 0, 1 or 2.
fn line_cap(doc: &Document, cap: Option<&Object>) -> Option<i64> {
    doc.resolve(cap?).as_int().filter(|c| (0..=2).contains(c))
}

/// The most `gs` selections a state remembers. Repeating a selection moves it to the end, so
/// this bounds the distinct ExtGStates in force, not the operators a hostile stream repeats.
const MAX_GS: usize = 32;

/// Record `gs /name` in `list`. A `gs` sets every parameter its dictionary names to an absolute
/// value, so a later selection of the same dictionary overrides the earlier one completely: the
/// earlier entry goes, which keeps replaying the list equivalent to replaying the stream.
fn select_gs(list: &mut Vec<GsSelection>, name: &[u8], anchor: Option<[f64; 6]>) {
    list.retain(|s| s.name != name);
    if list.len() >= MAX_GS {
        list.remove(0);
    }
    list.push(GsSelection { name: name.to_vec(), anchor });
}

/// One `gs` selection: the ExtGState's resource name, and the CTM it ran at when the dictionary
/// has a soft mask, which that CTM places (ISO 32000-2 §11.6.5.2).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GsSelection {
    name: Vec<u8>,
    anchor: Option<[f64; 6]>,
}

impl GsSelection {
    /// Select this ExtGState from where the CTM is `ctm`: at its anchor, then back to `ctm`. Both
    /// moves need an invertible matrix; without one it is selected where it runs.
    fn push_ops(&self, v: &mut Vec<Op>, ctm: [f64; 6]) {
        let gs = Op::new("gs", vec![Object::Name(self.name.clone())]);
        let moves = self.anchor.filter(|a| *a != ctm).and_then(|a| {
            let (anchor, here) = (Matrix(a), Matrix(ctm));
            Some((anchor.then(&here.invert()?), here.then(&anchor.invert()?)))
        });
        let Some((to, back)) = moves else {
            v.push(gs);
            return;
        };
        let cm = |m: Matrix| Op::new("cm", m.0.iter().map(|x| pdfcraft_content::num(*x)).collect());
        v.extend([cm(to), gs, cm(back)]);
    }
}

/// The text-showing operators of one stream with their text, font, box and baseline.
pub(super) struct Shown {
    pub(super) op: usize,
    pub(super) extra_ops: Vec<usize>,
    /// Encoded glyphs, not bytes or Unicode characters (a ligature can represent several).
    pub(super) glyph_count: usize,
    /// A glyph has an outline, or its font could not establish that it is empty.
    pub(super) may_draw_outline: bool,
    /// Advance in text space, including spacing and TJ adjustments.
    pub(super) advance: f64,
    pub(super) tracking: f64,
    /// The text matrix where it starts (text space), and the state there and at its `BT`.
    pub(super) tm: Matrix,
    pub(super) tlm: Matrix,
    pub(super) state: Ts,
    pub(super) bt_op: usize,
    pub(super) bt_state: Ts,
    pub(super) text: String,
    pub(super) rect: [f64; 4],
    /// Its box along and across its baseline (see [`TextLine::frame`]).
    pub(super) frame: [f64; 4],
    /// The boxes of its words (see [`TextLine::ink`]).
    pub(super) ink: Vec<[f64; 4]>,
    pub(super) baseline: f64,
    pub(super) start_x: f64,
    end_x: f64,
    end_y: f64,
    pub(super) bt: usize,
    pub(super) font: Vec<u8>,
    pub(super) base_font: String,
    pub(super) face: Option<String>,
    pub(super) size: f64,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) slanted: bool,
    pub(super) visual_order: bool,
    pub(super) decodable: bool,
    pub(super) scope: Option<usize>,
    pub(super) paint: Paint,
    pub(super) containers: Vec<usize>,
    pub(super) logical_order: bool,
    pub(super) actual_text: bool,
    /// Set when a `/PCSoft` or `/PCHard` marker was seen since the previous text line.
    pub(super) soft_break: bool,
    pub(super) hard_break: bool,
    /// The `/N` a `/PCSoft` marker carried: how many separator characters the wrap consumed (0
    /// for a Chinese/Japanese word split). Meaningless unless `soft_break` is set; 1 for a
    /// `/PCSoft` with no `/N` (a file saved before this was tracked, or by another writer),
    /// matching the single space a rejoin always used before #2529.
    pub(super) soft_gap: usize,
    pub(super) edited: Option<usize>,
}

impl Shown {
    /// The unit direction of its baseline, where it starts and ends along it, and the baseline's
    /// offset across it (for upright text: the user-space x, x and y). A vertical run goes along
    /// its column instead, the way the pen moves: for upright text down, with the column's x
    /// across.
    fn span(&self) -> ((f64, f64), f64, f64, f64) {
        let m = self.tm.then(&self.state.ctm);
        let dir = match self.state.vertical {
            Some(w1) => direction(&Matrix([m.0[2] * w1.signum(), m.0[3] * w1.signum(), 0.0, 0.0, 0.0, 0.0])),
            None => direction(&m),
        };
        let (start, across) = to_frame(dir, (self.start_x, self.baseline));
        (dir, start, to_frame(dir, (self.end_x, self.end_y)).0, across)
    }
}

/// Where the previous run of a line ended: its text object, baseline direction, offset across
/// the baseline, end along it and size.
#[derive(Clone, Copy)]
pub(super) struct Pen {
    pub(super) bt: usize,
    dir: (f64, f64),
    across: f64,
    end: f64,
    pub(super) size: f64,
    vertical: bool,
}

impl Pen {
    pub(super) fn after(s: &Shown) -> Self {
        let (dir, _, end, across) = s.span();
        Pen { bt: s.bt, dir, across, end, size: s.size.max(1.0), vertical: s.state.vertical.is_some() }
    }

    /// Whether `s` could continue the same line on geometry alone: on the same baseline, starting
    /// at most a word gap (`reach` sizes) after it. Also the gap along the baseline.
    pub(super) fn continues(&self, s: &Shown, reach: f64) -> (bool, f64) {
        let (dir, start, _, across) = s.span();
        let gap = start - self.end;
        let same_dir = (dir.0 - self.dir.0).abs() < 1e-3 && (dir.1 - self.dir.1).abs() < 1e-3;
        // A column continues a column (along which the pen moves), a baseline a baseline.
        let same_dir = same_dir && self.vertical == s.state.vertical.is_some();
        (same_dir && (across - self.across).abs() < self.size * 0.3 && gap > -self.size && gap < self.size * reach, gap)
    }
}

/// Use the lower third of letter gaps, not word gaps. A pair of isolated labels is not
/// evidence of tracking; unadjusted neighbours inside a string contribute zero too.
/// The tracking a run of glyphs was set with: the lower third of its gaps, when that is at
/// most half an em (`limit`). A wider "tracking" is word or cell spacing between one-glyph
/// words (`a b c`, a column of digits or Y/N ticks), which must keep its spaces.
fn typical_tracking(gaps: &mut [f64], limit: f64) -> f64 {
    if gaps.len() < 3 {
        return 0.0;
    }
    let at = gaps.len() / 3;
    gaps.select_nth_unstable_by(at, f64::total_cmp);
    gaps.get(at).copied().filter(|n| n.is_finite() && *n <= limit).unwrap_or(0.0).max(0.0)
}

/// The tracking of one string or TJ array: its letter gaps are `spacing` (the positive `Tc`, see
/// [`show_text`]) plus the TJ adjustments. `Tc` alone is tracking however wide it is or however
/// few letters it spaces; only adjustments that take it back show a gap of `Tc` as a word space.
fn tj_tracking(pieces: &[Object], metrics: &Metrics, size: f64, scale: f64, spacing: f64) -> f64 {
    let mut gaps = Vec::new();
    let mut previous = false;
    let mut gap = 0.0;
    for piece in pieces {
        if let Object::String(s) = piece {
            for (code, len) in metrics.codes(&s.bytes) {
                let blank = metrics.is_space(code, len) || metrics.text_of(code).is_some_and(|t| !t.is_empty() && t.chars().all(char::is_whitespace));
                if previous && !blank {
                    gaps.push(gap);
                }
                previous = !blank;
                gap = spacing;
            }
        } else if let Some(n) = piece.as_f64() {
            gap += -n / 1000.0 * size * scale;
        }
    }
    if spacing > 0.0 && gaps.len() < 3 {
        return gaps.iter().copied().fold(spacing, f64::min).max(0.0);
    }
    typical_tracking(&mut gaps, size * scale.abs() * 0.5 + spacing)
}

/// Reads a gap wide enough to show as a space: adds the space unless the text ends in one, and
/// says whether it did.
fn push_gap_space(text: &mut String, wide: bool) -> bool {
    let add = wide && !text.ends_with(char::is_whitespace);
    if add {
        text.push(' ');
    }
    add
}

fn positioned_tracking(shown: &mut [Shown]) {
    let mut start = 0;
    while start < shown.len() {
        let mut end = start.saturating_add(1);
        while let (Some(prev), Some(next)) = (shown.get(end.saturating_sub(1)), shown.get(end)) {
            if prev.glyph_count != 1
                || next.glyph_count != 1
                || prev.font != next.font
                || prev.scope != next.scope
                || (prev.size - next.size).abs() > 0.01
                || prev.state.char_spacing != next.state.char_spacing
                || prev.state.scale != next.state.scale
                || !Pen::after(prev).continues(next, 1.5).0
            {
                break;
            }
            end = end.saturating_add(1);
        }
        if let Some(run) = shown.get_mut(start..end) {
            let mut gaps: Vec<f64> = run
                .windows(2)
                .filter_map(|pair| {
                    let [prev, next] = pair else { return None };
                    (!prev.text.trim().is_empty() && !next.text.trim().is_empty()).then(|| Pen::after(prev).continues(next, 0.0).1)
                })
                .collect();
            let limit = run.first().map_or(0.0, |s| s.size * s.state.scale.abs() * 0.5);
            let tracking = typical_tracking(&mut gaps, limit);
            for s in run.iter_mut().skip(1) {
                s.tracking = tracking;
            }
        }
        start = end;
    }
}

/// The graphics state carried from one of a page's content streams to the next: the streams
/// are one stream in pieces (§7.8.2), so a `cm` (AutoCAD scales the whole page in the first
/// stream), an unbalanced `q`, the font and the colour still apply in the streams after it.
pub(super) struct Carry {
    pub(super) ts: Ts,
    /// Each saved state with the text and text line matrices: inside a text object `q`/`Q`
    /// save and restore them too (ISO 32000-2 §9.4.1, as corrected by the PDF Association's
    /// errata, issue 368), as the renderer does.
    pub(super) stack: Vec<(Ts, Matrix, Matrix)>,
    pub(super) marked: Vec<Option<usize>>,
    /// For each open marked-content sequence, its optional content group when it is `/OC`.
    pub(super) layers: Vec<Option<Vec<u8>>>,
    pub(super) visibility: Option<Visibility>,
    /// Bytes of glyph text the rest of the page may still produce (see [`MAX_PAGE_TEXT`]).
    pub(super) text_left: usize,
    pub(super) containers: Rc<super::containers::Containers>,
    /// The operator indices of the `Do`s, from the page down, that draw these operators.
    pub(super) at: Vec<usize>,
    /// Whether the last run ended in a space read from a gap, with the next operator a `Tj` or
    /// `TJ` that may start with the space glyph that gap widened.
    pub(super) gap_space: bool,
}

/// The most glyph text one page's extraction produces, in bytes. A ToUnicode destination is
/// copied for every glyph showing its code, so a small page can otherwise expand into gigabytes;
/// real pages hold far less (a whole novel is about 1 MB).
const MAX_PAGE_TEXT: usize = 16 << 20;

impl Carry {
    pub(super) fn new() -> Self {
        let ts = Ts {
            ctm: Matrix::IDENTITY,
            clip: None,
            shape: Rc::default(),
            fill: Vec::new(),
            font: None,
            face: None,
            size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            render_mode: 0,
            gs: Gs::default(),
            vertical: None,
            unreadable: None,
            stroke: Vec::new(),
            line_width: None,
            ext_gstate: Vec::new(),
            dash: (Vec::new(), 0.0),
            line_cap: 0,
        };
        Carry {
            ts,
            stack: Vec::new(),
            marked: Vec::new(),
            layers: Vec::new(),
            visibility: None,
            text_left: MAX_PAGE_TEXT,
            containers: Rc::default(),
            at: Vec::new(),
            gap_space: false,
        }
    }
}

/// A font resource's metrics, fallback face and vertical advance (see [`Ts`]), read once per page.
/// The advance is an error message when the font's writing mode can't be read.
type CachedFont = (Rc<Metrics>, Option<String>, Result<Option<f64>, String>);

#[cfg(test)]
thread_local! {
    /// Font metrics built by [`interpret`] on this thread, for the test that keeps font aliases
    /// sharing one set.
    pub(crate) static METRICS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A `Do` met while interpreting: its operator index, XObject name and the state there.
type Invocation = (usize, Vec<u8>, Ts);

#[derive(Default)]
struct MarkedContent {
    regions: Vec<Option<usize>>,
    layers: Vec<Option<Vec<u8>>>,
    // The `/PCEdLine` sequences around the text (a replacement mixing fonts), innermost last.
    edited: Vec<Option<usize>>,
    actual_text: Vec<Option<(usize, usize, usize, String)>>,
    actual_text_generation: usize,
    // Only replacements from the current generation can still emit logical text.
    active_actual_text: usize,
}

impl MarkedContent {
    /// Advance the visibility scope and discard logical replacements that may contain hidden text.
    fn update_visibility(
        &mut self,
        visibility: Option<&mut Visibility>,
        doc: &Document,
        resources: &Dict,
        xobjects: Option<&Dict>,
        op: &Op,
        reads_actual_text: bool,
    ) -> Result<bool, EditError> {
        let Some(visibility) = visibility else { return Ok(true) };
        let draw = op.is("Do");
        let (draws_form, draws_non_text) = if draw {
            op.name(0).and_then(|name| xobjects.and_then(|objects| objects.get(name))).map_or((false, false), |object| {
                let mut held = None;
                match crate::optional_content::resolve_in_place(doc, object, &mut held) {
                    Object::Stream(stream) => {
                        let mut subtype = None;
                        let name = crate::optional_content::resolved_name(doc, &stream.dict, b"Subtype", &mut subtype);
                        (name == Some(b"Form"), matches!(name, Some(b"Image" | b"PS")))
                    }
                    _ => (false, false),
                }
            })
        } else {
            (false, false)
        };
        // Images and legacy PostScript XObjects contribute no glyphs to this
        // text reader. It never enters either. In a visible enclosing scope retain
        // the line-continuation boundary, but only spend membership work on them
        // when an active logical replacement can supply text. Forms and unknown
        // XObjects retain visibility checks.
        let skip_non_text = draws_non_text && self.active_actual_text == 0;
        visibility.apply(doc, resources, op);
        let visible =
            visibility.visible() && (!draw || skip_non_text || op.name(0).is_none_or(|name| visibility.xobject_visible(doc, xobjects, name)));
        visibility.check_budget()?;
        let nonempty = |o: &Object| matches!(o, Object::String(s) if !s.bytes.is_empty());
        // A numeric-only TJ changes position, not the glyphs covered by ActualText.
        let shows_text = !visible
            && match op.op.as_slice() {
                b"Tj" | b"'" | b"\"" => op.operands.last().is_some_and(nonempty),
                b"TJ" => op.operands.last().and_then(Object::as_array).is_some_and(|items| items.iter().any(nonempty)),
                _ => false,
            };
        // A form can contain hidden text that a logical replacement would otherwise restore.
        if (reads_actual_text && draws_form) || (!visible && (shows_text || draw)) {
            self.actual_text_generation += 1;
            self.active_actual_text = 0;
        }
        Ok(visible)
    }

    fn begin(&mut self, doc: &Document, op: &Op, index: usize, logical_text: Option<&Dict>, shown_count: usize) {
        // Marked text paragraphs/headings are authoritative boundaries. Ignore artifacts and
        // inner spans, which inherit their enclosing region.
        let region = matches!(op.name(0), Some(b"P" | b"H" | b"H1" | b"H2" | b"H3" | b"H4" | b"H5" | b"H6" | b"LI" | b"TD" | b"TH"));
        self.regions.push(if region { Some(index) } else { self.regions.last().copied().flatten() });
        // A layer named in the resources is told apart by its name, an inline one by where it opens.
        let layer = op.is("BDC") && op.name(0) == Some(b"OC".as_slice());
        self.layers
            .push(layer.then(|| op.operands.get(1).and_then(Object::as_name).map_or_else(|| format!("@{index}").into_bytes(), <[u8]>::to_vec)));
        self.edited.push(if op.name(0) == Some(b"PCEdLine") { Some(index) } else { self.edited.last().copied().flatten() });
        // The property list is inline or named in the resources' /Properties (§14.6.2).
        let mut held = None;
        let list = logical_text.and_then(|properties| match op.operands.get(1) {
            Some(Object::Name(name)) => properties.get(name).and_then(|object| super::dict_in_place(doc, object, &mut held)),
            other => other.and_then(Object::as_dict),
        });
        let logical = list.and_then(|dict| dict.get(b"ActualText")).and_then(|value| match value {
            Object::String(value) if value.bytes.len() <= 4_000_000 => Some(value.to_text()),
            _ => None,
        });
        if logical.is_some() {
            self.active_actual_text += 1;
        }
        self.actual_text.push(logical.map(|text| (shown_count, index, self.actual_text_generation, text)));
    }

    fn end(&mut self, index: usize, shown: &mut Vec<Shown>) {
        self.regions.pop();
        self.layers.pop();
        self.edited.pop();
        let logical = self.actual_text.pop().flatten();
        if let Some((start, open, generation, logical)) = logical
            && generation == self.actual_text_generation
        {
            self.active_actual_text -= 1;
            let tail = shown.split_off(start.min(shown.len()));
            if tail.iter().any(|s| s.glyph_count > 0) {
                let mut items = tail.into_iter();
                if let Some(mut first) = items.next() {
                    for item in items {
                        first.glyph_count = first.glyph_count.saturating_add(item.glyph_count);
                        first.extra_ops.push(item.op);
                        first.extra_ops.extend(item.extra_ops);
                        first.rect = [
                            first.rect[0].min(item.rect[0]),
                            first.rect[1].min(item.rect[1]),
                            first.rect[2].max(item.rect[2]),
                            first.rect[3].max(item.rect[3]),
                        ];
                        first.frame = union(first.frame, item.frame);
                        first.ink.extend(item.ink);
                    }
                    first.extra_ops.extend([open, index]);
                    // Only right-to-left ActualText is already in typing order and must stay out of
                    // bidi recovery. Word and Chrome also wrap Latin ligatures mid-word.
                    first.logical_order = logical.chars().any(crate::bidi::is_rtl);
                    first.actual_text = true;
                    first.text = logical;
                    first.start_x = first.rect[0];
                    first.end_x = first.rect[2];
                    first.end_y = first.baseline;
                    first.advance = (first.end_x - first.start_x) / first.tm.then(&first.state.ctm).0[0].abs().max(1e-6);
                    shown.push(first);
                }
            }
        }
    }
}

struct TextRunState<'a> {
    ts: &'a mut Ts,
    tm: &'a mut Matrix,
    tlm: &'a mut Matrix,
    at_bt: &'a (usize, Ts),
    bt: usize,
    marked: &'a MarkedContent,
    carry: &'a mut Carry,
    out: &'a mut Vec<Shown>,
    soft_break: bool,
    hard_break: bool,
    soft_gap: usize,
}

fn show_visible_text(op: &Op, i: usize, state: &mut TextRunState<'_>, visible: bool) -> Result<bool, EditError> {
    let before = state.out.len();
    show_text(op, i, state)?;
    if !visible {
        // Advance the pen as usual, but never emit a hidden show into the read result.
        state.out.truncate(before);
        state.carry.gap_space = false;
    }
    Ok(state.out.len() > before)
}

fn show_text(op: &Op, i: usize, state: &mut TextRunState<'_>) -> Result<(), EditError> {
    let ts = &mut *state.ts;
    let tm = &mut *state.tm;
    let tlm = &mut *state.tlm;
    let at_bt = state.at_bt;
    let bt = state.bt;
    let marked = state.marked;
    let carry = &mut *state.carry;
    let out = &mut *state.out;
    if matches!(op.op.as_slice(), b"'" | b"\"") {
        if op.is("\"") {
            ts.word_spacing = op.num(0).unwrap_or(ts.word_spacing);
            ts.char_spacing = op.num(1).unwrap_or(ts.char_spacing);
        }
        *tlm = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, -ts.leading]).then(tlm);
        *tm = *tlm;
    }
    let Some((name, m)) = ts.font.clone() else { return Ok(()) };
    // Pieces: strings, and TJ number adjustments.
    let pieces: Vec<Object> = match op.op.as_slice() {
        // A surplus array (`[(A)] [(B)] TJ`) is malformed, but the operator still
        // takes the one immediately before it, as the renderer and every other
        // reader here do (#3569) -- not the first, which a reader counting operands
        // from the front of a surplus list would otherwise take.
        b"TJ" => op.operands.last().and_then(Object::as_array).cloned().unwrap_or_default(),
        _ => op.operands.last().cloned().into_iter().collect(),
    };
    // The gap `Tc` opens after each glyph (§9.3.2), in text space. A negative `Tc` tightens the
    // letters but never closes a word gap the adjustments open, so it counts as none, whichever
    // way `Tz` runs the glyphs.
    let char_gap = if ts.vertical.is_some() || ts.char_spacing <= 0.0 { 0.0 } else { (ts.char_spacing * ts.scale).max(0.0) };
    let tracking = tj_tracking(&pieces, &m, ts.size, ts.scale, char_gap);
    // A gap before the first glyph or after the last has no `Tc` in it, so only the
    // adjustments' part of the tracking comes off it.
    let edge_tracking = (tracking - char_gap).max(0.0);
    let word_gap = (ts.size * ts.scale).abs() * 0.2;
    let trm0 = tm.then(&ts.ctm);
    let start = trm0.apply(0.0, ts.rise);
    let mut text = String::new();
    let mut decodable = true;
    let mut x_text = 0.0;
    // Vertical text (§9.4.4): the pen moves along y instead, and each glyph is centred
    // on it horizontally; `half` is half the widest glyph.
    let vertical = ts.vertical;
    let (mut y_text, mut half) = (0.0, 0.0_f64);
    // Where each word's glyphs start and end along the run (text space), and whether
    // the next glyph continues the last word.
    let mut words: Vec<(f64, f64)> = Vec::new();
    let mut in_word = false;
    // Whether the text ends in a space read from a gap rather than from a glyph. The run just
    // before may have ended in one: a justified line can be split over `TJ` and `Tj`.
    let mut gap_space = std::mem::take(&mut carry.gap_space);
    let mut glyph_count = 0_usize;
    // Since the last glyph: whether there was one (its `Tc` starts the gap to the next), and the
    // TJ adjustments, summed as `tj_tracking` sums them.
    let mut after_glyph = false;
    let mut adjust = 0.0;
    let mut may_draw_outline = false;
    for p in &pieces {
        match p {
            Object::String(s) => {
                for (code, len) in m.codes(&s.bytes) {
                    glyph_count = glyph_count.saturating_add(1);
                    if (4..=7).contains(&ts.render_mode) && ts.size != 0.0 && ts.scale != 0.0 {
                        may_draw_outline |= m.past_allowance || m.codespaces_dropped || m.has_outline(code) != Some(false);
                    }
                    let shown = m.text_of(code);
                    let blank = m.is_space(code, len) || shown.as_deref().is_some_and(|t| !t.is_empty() && t.chars().all(char::is_whitespace));
                    // A large gap inside TJ reads as a space, and so does `Tc` alone between two
                    // words of one string: letter-spaced small caps (TeX's `\textsc`, `[(As) 378
                    // (e) 378 (c)…] TJ` under a wide `Tc`) leave nothing else there.
                    let (gap, tracked) = if after_glyph { (adjust + char_gap, tracking) } else { (adjust, edge_tracking) };
                    if !blank {
                        let wide = gap - tracked > word_gap;
                        push_gap_space(&mut text, wide);
                        // Tracking and kerning keep a word together; a larger jump
                        // ends it (whatever the sign of the size or `Tz`).
                        if wide || gap < -word_gap {
                            in_word = false;
                        }
                    }
                    after_glyph = true;
                    adjust = 0.0;
                    // A space glyph right after a gap that read as a space is that space:
                    // LibreOffice stretches a justified line on both sides of each space glyph.
                    let after_gap = std::mem::take(&mut gap_space);
                    match shown {
                        Some(shown) => {
                            let t: &str = if after_gap { shown.strip_prefix(' ').unwrap_or(&shown) } else { &shown };
                            carry.text_left = carry
                                .text_left
                                .checked_sub(t.len())
                                .ok_or_else(|| EditError::Invalid("the page's text is too large to read".into()))?;
                            text.push_str(t);
                        }
                        None => decodable = false,
                    }
                    let spacing = ts.char_spacing + if m.is_space(code, len) { ts.word_spacing } else { 0.0 };
                    if let Some(w1) = vertical {
                        half = half.max((m.width(code) * ts.size * ts.scale).abs() / 2.0);
                        if !blank {
                            let ink_end = y_text + w1 * ts.size;
                            let (lo, hi) = (y_text.min(ink_end), y_text.max(ink_end));
                            match words.last_mut() {
                                Some(word) if in_word => *word = (word.0.min(lo), word.1.max(hi)),
                                _ => words.push((lo, hi)),
                            }
                        }
                        in_word = !blank;
                        y_text += w1 * ts.size + spacing;
                        continue;
                    }
                    if !blank {
                        let ink_end = x_text + m.width(code) * ts.size * ts.scale;
                        // A negative font size or `Tz` runs the glyphs backwards:
                        // the word is the union of its glyphs, whichever way they go.
                        let (lo, hi) = (x_text.min(ink_end), x_text.max(ink_end));
                        match words.last_mut() {
                            Some(word) if in_word => *word = (word.0.min(lo), word.1.max(hi)),
                            _ => words.push((lo, hi)),
                        }
                    }
                    in_word = !blank;
                    let w = m.width(code) * ts.size + ts.char_spacing + if m.is_space(code, len) { ts.word_spacing } else { 0.0 };
                    x_text += w * ts.scale;
                }
            }
            other => {
                if let Some(n) = other.as_f64() {
                    if vertical.is_some() {
                        // Down by n/1000 em, not scaled by `Tz`.
                        let dy = -n / 1000.0 * ts.size;
                        if -dy > ts.size * 0.2 && !text.ends_with(' ') {
                            text.push(' ');
                            gap_space = true;
                        }
                        if dy.abs() > ts.size.abs() * 0.2 {
                            in_word = false;
                        }
                        y_text += dy;
                        continue;
                    }
                    let dx = -n / 1000.0 * ts.size * ts.scale;
                    adjust += dx;
                    x_text += dx;
                }
            }
        }
    }
    // A large adjustment after the last glyph still reads as a space; its `Tc` alone doesn't.
    gap_space |= push_gap_space(&mut text, adjust - edge_tracking > word_gap);
    *tm = Matrix([1.0, 0.0, 0.0, 1.0, x_text, y_text]).then(tm);
    let end = tm.then(&ts.ctm).apply(0.0, ts.rise);
    // The box from `a` to `b` along the run: from descent to ascent across it, or for
    // vertical text, the widest glyph's width centred on the pen.
    let span = |a: f64, b: f64| match vertical {
        Some(_) => [trm0.apply(-half, ts.rise + a), trm0.apply(half, ts.rise + a), trm0.apply(-half, ts.rise + b), trm0.apply(half, ts.rise + b)],
        None => [
            trm0.apply(a, ts.rise + m.descent * ts.size),
            trm0.apply(b, ts.rise + m.descent * ts.size),
            trm0.apply(a, ts.rise + m.ascent * ts.size),
            trm0.apply(b, ts.rise + m.ascent * ts.size),
        ],
    };
    let corners = span(0.0, if vertical.is_some() { y_text } else { x_text });
    let rect = corners.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]);
    // The same corners along and across the baseline: the run's own box, not its
    // upright bounding box turned (which is wider by the box's height on a slant).
    let dir = direction(&trm0);
    let frame = corners
        .iter()
        .map(|&p| to_frame(dir, p))
        .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)]);
    let ink = words
        .iter()
        .map(|&(a, b)| {
            span(a, b).iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |r, p| [r[0].min(p.0), r[1].min(p.1), r[2].max(p.0), r[3].max(p.1)])
        })
        .collect();
    let size_user = (trm0.0[2].powi(2) + trm0.0[3].powi(2)).sqrt() * ts.size;
    // A numeric-only TJ adjusts the current text matrix but paints no glyphs.
    // Outside an `/ActualText` replacement it must not create a phantom editable
    // line or enlarge its neighbours' boxes; inside one (such as a space gap in a
    // subset font without a space glyph, #4229) it is part of the span's box and
    // operators when the span also paints glyphs.
    if !marked.actual_text.iter().any(Option::is_some) && !pieces.iter().any(|p| matches!(p, Object::String(s) if !s.bytes.is_empty())) {
        return Ok(());
    }
    out.push(Shown {
        op: i,
        extra_ops: Vec::new(),
        glyph_count,
        may_draw_outline,
        // Vertical text: the TJ adjustment that undoes the run is n = -1000 y / size; the
        // preview divides by size × `Tz`, so `Tz` is put back here.
        advance: if vertical.is_some() { y_text * ts.scale } else { x_text },
        tracking: 0.0,
        tm: Matrix([
            tm.0[0],
            tm.0[1],
            tm.0[2],
            tm.0[3],
            tm.0[4] - x_text * tm.0[0] - y_text * tm.0[2],
            tm.0[5] - x_text * tm.0[1] - y_text * tm.0[3],
        ]),
        state: ts.clone(),
        tlm: *tlm,
        bt_op: at_bt.0,
        bt_state: at_bt.1.clone(),
        text,
        rect,
        frame,
        ink,
        baseline: start.1,
        start_x: start.0,
        end_x: end.0,
        end_y: end.1,
        bt,
        font: name,
        base_font: m.base_font.clone(),
        face: ts.face.clone(),
        size: if size_user > 0.0 { size_user } else { ts.size },
        bold: m.bold,
        italic: m.italic,
        slanted: m.slanted,
        visual_order: m.visual_order,
        decodable,
        scope: marked.regions.last().copied().flatten(),
        paint: Paint { layers: marked.layers.iter().flatten().cloned().collect(), gs: ts.gs.clone(), shape: ts.shape.clone() },
        containers: Vec::new(),
        logical_order: false,
        actual_text: false,
        soft_break: state.soft_break,
        hard_break: state.hard_break,
        soft_gap: state.soft_gap,
        edited: marked.edited.last().copied().flatten(),
    });
    carry.gap_space = gap_space;
    Ok(())
}

fn collect_visible_invocation(invoked: Option<&mut Vec<Invocation>>, i: usize, op: &Op, ts: &Ts, visible: bool) {
    if visible && let (Some(list), Some(name)) = (invoked, op.name(0)) {
        list.push((i, name.to_vec(), ts.clone()));
    }
}

pub(super) fn interpret(
    doc: &Document,
    ops: &[Op],
    resources: &Dict,
    cache: &mut HashMap<Vec<u8>, CachedFont>,
    carry: &mut Carry,
    mut invoked: Option<&mut Vec<Invocation>>,
    // `Some(properties)`: read `/ActualText`, looking named property lists up in `properties`.
    logical_text: Option<&Dict>,
) -> Result<Vec<Shown>, EditError> {
    if let Some(visibility) = &carry.visibility {
        visibility.check_budget()?;
    }
    let (mut held_fonts, mut held_states, mut held_xobjects, none) = (None, None, None, Dict::new());
    let fonts_res = super::resource_dict(doc, resources, b"Font", &mut held_fonts).unwrap_or(&none);
    let states = super::resource_dict(doc, resources, b"ExtGState", &mut held_states).unwrap_or(&none);
    let xobjects = carry.visibility.as_ref().and_then(|_| super::resource_dict(doc, resources, b"XObject", &mut held_xobjects));
    let mut out: Vec<Shown> = Vec::new();
    let mut by_font: HashMap<pdfcraft_cos::ObjRef, CachedFont> = HashMap::new();
    let mut ts = carry.ts.clone();
    let mut at_bt = (0usize, ts.clone());
    let mut stack: Vec<(Ts, Matrix, Matrix)> = std::mem::take(&mut carry.stack);
    let (mut tm, mut tlm) = (Matrix::IDENTITY, Matrix::IDENTITY);
    let mut bt = 0usize;
    // The path under construction (bounding box and points), and the fill rule when `W`/`W*` made it the next clip.
    let mut path_box: Option<[f64; 4]> = None;
    let mut path_pts: Vec<Pt> = Vec::new();
    let mut shape_pending: Option<bool> = None;
    let mut marked =
        MarkedContent { regions: std::mem::take(&mut carry.marked), layers: std::mem::take(&mut carry.layers), ..MarkedContent::default() };
    // A rewrite names a wrap (`/PCSoft`) or a break it kept (`/PCHard`) in an empty marker
    // before the next line. Neither name is a paragraph region, so it does not change scope.
    let mut soft_break = false;
    let mut hard_break = false;
    // `/PCSoft`'s `/N` property: how many separator characters the wrap consumed. A `/PCSoft`
    // with no properties dict (a file saved before this was tracked, or by another writer) reads
    // as 1, the single space a rejoin always used before #2529.
    let mut soft_gap = 1usize;
    // A pending path of `x y w h re`s, and whether a `W`/`W*` has marked it as the path that `n`
    // turns into the new clip (ISO 32000-2 §8.5.4) -- the common "set a rectangular clip" idiom.
    // The path is `Some(None)` once one of its rectangles can't be read, and then clips nothing.
    // Each rectangle is a part of the clip; a path of more than `MAX_CLIP_PARTS` keeps the box
    // around them, which still holds them all. Any other operator between `re` and `n` ends the
    // idiom: the clip is not read then.
    let mut pending_clip: Option<Option<Vec<[f64; 4]>>> = None;
    let mut clip_pending = false;
    for (i, op) in ops.iter().enumerate() {
        let visible = marked.update_visibility(carry.visibility.as_mut(), doc, resources, xobjects, op, logical_text.is_some())?;

        // A gap's space carries only into a `Tj` or `TJ` right after it.
        if !matches!(op.op.as_slice(), b"Tj" | b"TJ") {
            carry.gap_space = false;
        }
        match op.op.as_slice() {
            b"re" => {
                let rect = op.nums::<4>().map(|[x, y, w, h]| [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)]);
                pending_clip = Some(match (pending_clip.take(), rect) {
                    (None, Some(rect)) => Some(vec![rect]),
                    (Some(Some(mut path)), Some(rect)) => {
                        if path.len() >= MAX_CLIP_PARTS {
                            path = vec![path.iter().fold(rect, |all, r| union(all, *r))];
                        } else {
                            path.push(rect);
                        }
                        Some(path)
                    }
                    _ => None,
                });
            }
            b"W" | b"W*" => clip_pending = pending_clip.is_some(),
            b"n" => {
                if clip_pending && let Some(Some(path)) = pending_clip.take() {
                    // A rectangle past what a matrix can hold leaves the clip unread. One of no
                    // area is a part that shows nothing, so a clip of no area hides everything.
                    let parts: Option<Clip> = path.iter().map(|r| region(&ts.ctm, *r)).collect();
                    if let Some(parts) = parts {
                        let new: Clip = parts.into_iter().filter(|part| !part.is_empty()).collect();
                        ts.clip = Some(match &ts.clip {
                            Some(old) => clip_within(old, &new),
                            None => new,
                        });
                    }
                }
                pending_clip = None;
                clip_pending = false;
            }
            _ => {
                pending_clip = None;
                clip_pending = false;
            }
        }
        match op.op.as_slice() {
            // No depth cap: every `EMC` pops, so a capped push would pair it with the enclosing
            // sequence (#3573). Both stacks stay bounded by the number of operators.
            b"BMC" | b"BDC" => {
                if op.name(0) == Some(b"PCSoft") {
                    soft_break = true;
                    hard_break = false;
                    soft_gap = op
                        .operands
                        .get(1)
                        .and_then(Object::as_dict)
                        .and_then(|d| d.get(b"N"))
                        .and_then(Object::as_int)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(1);
                    // The marker is untrusted and later expands into spaces during reflow.
                    // Charge it to the same page-wide budget as glyph text, so many individually
                    // small markers cannot multiply the allocation past the limit either.
                    carry.text_left =
                        carry.text_left.checked_sub(soft_gap).ok_or_else(|| EditError::Invalid("the page's text is too large to read".into()))?;
                } else if op.name(0) == Some(b"PCHard") {
                    hard_break = true;
                    soft_break = false;
                }
                marked.begin(doc, op, i, logical_text.filter(|_| visible), out.len());
            }
            b"EMC" => {
                marked.end(i, &mut out);
            }
            b"q" => stack.push((ts.clone(), tm, tlm)),
            b"Q" => {
                if let Some(saved) = stack.pop() {
                    (ts, tm, tlm) = saved;
                }
            }
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    ts.ctm = Matrix(m).then(&ts.ctm);
                }
            }
            b"m" | b"l" | b"re" | b"c" | b"v" | b"y" => {
                for (tag, x, y) in path_points(op, &ts.ctm) {
                    path_box = Some(path_box.map_or([x, y, x, y], |b| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]));
                    if path_pts.len() < MAX_SHAPE_POINTS {
                        path_pts.push((tag, x, y));
                    }
                }
            }
            b"W" => shape_pending = Some(false),
            b"W*" => shape_pending = Some(true),
            b"n" | b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" => {
                if let (Some(even_odd), Some(b)) = (shape_pending, path_box) {
                    let shape = Rc::make_mut(&mut ts.shape);
                    shape.bounds = Some(shape.bounds.map_or(b, |c| [c[0].max(b[0]), c[1].max(b[1]), c[2].min(b[2]), c[3].min(b[3])]));
                    // A path already in force cannot change the clip, so setting it again keeps the shape.
                    let new_path = (even_odd, std::mem::take(&mut path_pts));
                    let known = shape.paths.iter().any(|p| same_path(p, &new_path));
                    if !known && shape.paths.iter().map(|(_, pts)| pts.len()).sum::<usize>() + new_path.1.len() <= MAX_SHAPE_POINTS {
                        shape.paths.push(new_path);
                    }
                }
                path_box = None;
                path_pts.clear();
                shape_pending = None;
            }
            b"BT" => {
                tm = Matrix::IDENTITY;
                tlm = Matrix::IDENTITY;
                bt += 1;
                at_bt = (i, ts.clone());
            }
            b"g" | b"rg" | b"k" | b"cs" => ts.fill = vec![op.clone()],
            b"sc" | b"scn" => {
                ts.fill.retain(|o| o.is("cs"));
                ts.fill.push(op.clone());
            }
            b"G" | b"RG" | b"K" | b"CS" => ts.stroke = vec![op.clone()],
            b"SC" | b"SCN" => {
                ts.stroke.retain(|o| o.is("CS"));
                ts.stroke.push(op.clone());
            }
            b"w" => ts.line_width = op.num(0).filter(|w| w.is_finite()).or(ts.line_width),
            b"d" => ts.dash = dash_pattern(doc, op.operands.first(), op.operands.get(1)).unwrap_or_else(|| ts.dash.clone()),
            b"J" => ts.line_cap = line_cap(doc, op.operands.first()).unwrap_or(ts.line_cap),
            b"Tf" => {
                ts.size = op.num(1).unwrap_or(ts.size);
                if let Some(name) = op.name(0) {
                    let (m, face, vertical) = cache.entry(name.to_vec()).or_insert_with(|| {
                        // Names that refer to one font object share what was built for it: a
                        // thousand aliases of one font are one set of metrics, not a thousand.
                        let font = fonts_res.get(name).and_then(Object::as_ref);
                        if let Some(built) = font.and_then(|r| by_font.get(&r)) {
                            return built.clone();
                        }
                        #[cfg(test)]
                        METRICS_BUILT.with(|n| n.set(n.get() + 1));
                        let dict = fonts_res.get(name).and_then(|f| doc.resolve(f).as_dict().cloned());
                        let metrics = dict.as_ref().map_or_else(Metrics::fallback, |d| Metrics::from_dict(doc, d));
                        let vertical = dict.as_ref().map_or(Ok(None), |d| vertical_advance(doc, d).map_err(|e| e.to_string()));
                        let face = dict.filter(is_type3_fallback).map(|_| metrics.base_font.clone());
                        let built: CachedFont = (Rc::new(metrics), face, vertical);
                        if let Some(r) = font {
                            by_font.insert(r, built.clone());
                        }
                        built
                    });
                    ts.font = Some((name.to_vec(), m.clone()));
                    ts.face = face.clone();
                    // Which way the glyphs advance is unknown (§9.7.4.3): list the font's text as
                    // horizontal and record why, so editing its lines is refused (not the page).
                    match vertical {
                        Ok(v) => (ts.vertical, ts.unreadable) = (*v, None),
                        Err(e) => (ts.vertical, ts.unreadable) = (None, Some(Rc::from(e.as_str()))),
                    }
                }
            }
            b"Tc" => ts.char_spacing = op.num(0).unwrap_or(0.0),
            b"Tw" => ts.word_spacing = op.num(0).unwrap_or(0.0),
            b"Tz" => ts.scale = op.num(0).unwrap_or(100.0) / 100.0,
            b"TL" => ts.leading = op.num(0).unwrap_or(0.0),
            b"Ts" => ts.rise = op.num(0).unwrap_or(0.0),
            b"Tr" => ts.render_mode = op.operands.first().and_then(Object::as_int).unwrap_or(-1),
            b"gs" => {
                let mut held = None;
                let params = match op.name(0).and_then(|name| states.get(name)) {
                    Some(p) => super::dict_in_place(doc, p, &mut held),
                    None => None,
                };
                if let Some(name) = op.name(0) {
                    let masked = params.and_then(|p| p.get(b"SMask")).is_some_and(|m| doc.resolve(m).as_dict().is_some());
                    select_gs(&mut ts.ext_gstate, name, masked.then_some(ts.ctm.0));
                }
                if let Some(params) = params {
                    ts.gs.apply(doc, params);
                    // `/LW` sets the line width as `w` does (ISO 32000-2 §8.4.5).
                    let lw = params.get(b"LW").and_then(|w| doc.resolve(w).as_f64()).filter(|w| w.is_finite());
                    ts.line_width = lw.or(ts.line_width);
                    let dash = params.get(b"D").map(|d| doc.resolve(d));
                    let dash = dash.as_deref().and_then(Object::as_array);
                    if let Some(d) = dash.and_then(|d| dash_pattern(doc, d.first(), d.get(1))) {
                        ts.dash = d;
                    }
                    ts.line_cap = line_cap(doc, params.get(b"LC")).unwrap_or(ts.line_cap);
                }
            }
            b"Do" => collect_visible_invocation(invoked.as_deref_mut(), i, op, &ts, visible),
            b"Td" | b"TD" => {
                if let Some([x, y]) = op.nums::<2>() {
                    if op.is("TD") {
                        ts.leading = -y;
                    }
                    tlm = Matrix([1.0, 0.0, 0.0, 1.0, x, y]).then(&tlm);
                    tm = tlm;
                }
            }
            b"Tm" => {
                if let Some(m) = op.nums::<6>() {
                    tlm = Matrix(m);
                    tm = tlm;
                }
            }
            b"T*" => {
                tlm = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, -ts.leading]).then(&tlm);
                tm = tlm;
            }
            b"Tj" | b"TJ" | b"'" | b"\"" => {
                let mut state = TextRunState {
                    ts: &mut ts,
                    tm: &mut tm,
                    tlm: &mut tlm,
                    at_bt: &at_bt,
                    bt,
                    marked: &marked,
                    carry,
                    out: &mut out,
                    soft_break,
                    hard_break,
                    soft_gap,
                };
                // A numeric-only TJ adjustment shows no glyphs and pushes nothing: the break
                // belongs to whichever text-showing operator comes next.
                if show_visible_text(op, i, &mut state, visible)? {
                    soft_break = false;
                    hard_break = false;
                    soft_gap = 1;
                }
            }
            _ => {}
        }
    }
    carry.ts = ts;
    carry.stack = stack;
    carry.marked = marked.regions;
    carry.layers = marked.layers;
    out.retain(|s| s.glyph_count > 0 || s.actual_text);
    positioned_tracking(&mut out);
    assign_containers(&mut out, carry);
    Ok(out)
}

/// The filled panels each piece of text sits in: its `membership`, less a box a highlight's
/// height that only part of the text or of its line is in.
fn assign_containers(out: &mut [Shown], carry: &Carry) {
    for shown in out.iter_mut() {
        shown.containers = carry.containers.membership(shown.rect, &[carry.at.as_slice(), &[shown.op]].concat());
    }
    // A box a highlight's height that does not reach across the text is a highlight behind part
    // of it, as when one `Tj` draws the whole line.
    for shown in out.iter_mut() {
        let rect = shown.rect;
        shown.containers.retain(|panel| carry.containers.spans(*panel, rect) || !carry.containers.hugs(*panel, rect));
    }
    // Text that runs on along its line keeps a box only part of it is in when the box is a
    // panel's height: a highlight padded around one word of the line is not a panel.
    let mut start = 0;
    while start < out.len() {
        let mut end = start + 1;
        while out.get(end).is_some_and(|next| runs_on(&out[end - 1].rect, &next.rect)) {
            end += 1;
        }
        if end - start > 1 {
            // How many of the run's pieces each box holds (`membership` lists a box once per piece),
            // counted in one pass: a hostile page can chain thousands of runs into one line.
            let mut held: HashMap<usize, usize> = HashMap::new();
            for shown in &out[start..end] {
                for panel in &shown.containers {
                    *held.entry(*panel).or_default() += 1;
                }
            }
            for shown in &mut out[start..end] {
                let rect = shown.rect;
                shown.containers.retain(|panel| held.get(panel) == Some(&(end - start)) || !carry.containers.hugs(*panel, rect));
            }
        }
        start = end;
    }
}

/// Whether text in `next` continues `previous` along its line: about the same height across it,
/// and starting at or after it with less than a line's height between them.
fn runs_on(previous: &[f64; 4], next: &[f64; 4]) -> bool {
    let height = (previous[3] - previous[1]).max(next[3] - next[1]);
    let centre = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    (centre(previous) - centre(next)).abs() < height / 2.0 && next[0] >= previous[0] && next[0] - previous[2] < height
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hidden glyphs have already discarded the outer logical replacement.
    /// The unrelated image must not make the remaining ordinary text unreadable.
    #[test]
    fn discarded_actual_text_does_not_require_image_membership() {
        let mut doc = crate::paragraph_spacing_tests::page("");
        let mut group = Dict::new();
        group.set(b"Type".to_vec(), Object::name("OCG"));
        let hidden = doc.add(Object::Dict(group.clone()));
        let image_group = doc.add(Object::Dict(group));
        let mut config = Dict::new();
        config.set(b"OFF".to_vec(), Object::Array(vec![Object::Ref(hidden)]));
        let mut oc = Dict::new();
        oc.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(hidden), Object::Ref(image_group)]));
        oc.set(b"D".to_vec(), Object::Dict(config));
        let root = doc.trailer().get(b"Root").and_then(Object::as_ref).unwrap();
        doc.update_dict(root, |d| d.set(b"OCProperties".to_vec(), Object::Dict(oc))).unwrap();
        let mut image = Dict::new();
        image.set(b"Type".to_vec(), Object::name("XObject"));
        image.set(b"Subtype".to_vec(), Object::name("Image"));
        image.set(b"Width".to_vec(), Object::Int(1));
        image.set(b"Height".to_vec(), Object::Int(1));
        image.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        image.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        image.set(b"OC".to_vec(), Object::Ref(image_group));
        let image = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(image, &[128])));
        let mut objects = Dict::new();
        objects.set(b"Im".to_vec(), Object::Ref(image));
        let page = pdfcraft_model::pages(&doc)[0].obj;
        let mut resources = doc.dict(&Object::Ref(page)).unwrap().get(b"Resources").and_then(|o| doc.dict(o)).unwrap();
        resources.set(b"XObject".to_vec(), Object::Dict(objects));
        let mut properties = Dict::new();
        properties.set(b"Hidden".to_vec(), Object::Ref(hidden));
        resources.set(b"Properties".to_vec(), Object::Dict(properties.clone()));
        let read = |content: &[u8]| {
            let mut carry = Carry::new();
            carry.visibility = Some(Visibility::with_test_work(&doc, 1));
            let ops = pdfcraft_content::parse(content).ops;
            interpret(&doc, &ops, &resources, &mut HashMap::new(), &mut carry, None, Some(&properties))
        };
        let shown = read(b"/Span <</ActualText (Logical)>> BDC /OC /Hidden BDC BT /F1 12 Tf 40 700 Td (Hidden) Tj ET EMC /Im Do BT /F1 12 Tf 40 680 Td (Visible) Tj ET EMC").unwrap();
        assert_eq!(shown.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["Visible"]);
        // The newer replacement can emit logical text, then close; the old
        // parent remains discarded and the subsequent image is unrelated.
        let shown = read(b"/Span <</ActualText (Logical)>> BDC /OC /Hidden BDC BT /F1 12 Tf 40 700 Td (Hidden) Tj ET EMC /Span <</ActualText (New)>> BDC BT /F1 12 Tf 40 680 Td (Visible) Tj ET EMC /Im Do BT /F1 12 Tf 40 660 Td (More) Tj ET EMC").unwrap();
        assert_eq!(shown.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["New", "More"]);
        // A newly opened replacement remains eligible inside the invalidated
        // parent and therefore still requires membership for its image.
        assert!(read(b"/Span <</ActualText (Logical)>> BDC /OC /Hidden BDC BT /F1 12 Tf 40 700 Td (Hidden) Tj ET EMC /Span <</ActualText (New)>> BDC /Im Do BT /F1 12 Tf 40 680 Td (Visible) Tj ET EMC EMC").is_err());
    }

    /// Original one-pixel image, empty legacy PostScript and ordinary text, using a
    /// tiny injected work allowance. Their membership cannot affect text outside ActualText.
    #[test]
    fn unrelated_non_text_membership_does_not_refuse_text_read() {
        let mut doc = Document::new_empty();
        let mut group = Dict::new();
        group.set(b"Type".to_vec(), Object::name("OCG"));
        let group = doc.add(Object::Dict(group));
        let mut image = Dict::new();
        image.set(b"Type".to_vec(), Object::name("XObject"));
        image.set(b"Subtype".to_vec(), Object::name("Image"));
        image.set(b"Width".to_vec(), Object::Int(1));
        image.set(b"Height".to_vec(), Object::Int(1));
        image.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
        image.set(b"BitsPerComponent".to_vec(), Object::Int(8));
        image.set(b"OC".to_vec(), Object::Ref(group));
        let image = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(image, &[128])));
        // Empty legacy PostScript and unrecognized XObjects. Neither body is executed or read.
        let mut objects = Dict::new();
        objects.set(b"Im".to_vec(), Object::Ref(image));
        for (resource, subtype) in [("Ps", "PS"), ("Unknown", "Unknown")] {
            let mut unused = Dict::new();
            unused.set(b"Type".to_vec(), Object::name("XObject"));
            unused.set(b"Subtype".to_vec(), Object::name(subtype));
            unused.set(b"OC".to_vec(), Object::Ref(group));
            let unused = doc.add(Object::Stream(pdfcraft_cos::Stream::flate(unused, &[])));
            objects.set(resource.as_bytes().to_vec(), Object::Ref(unused));
        }
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name("Helvetica"));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        let mut fonts = Dict::new();
        fonts.set(b"F1".to_vec(), Object::Dict(font));
        let mut resources = Dict::new();
        resources.set(b"Font".to_vec(), Object::Dict(fonts));
        resources.set(b"XObject".to_vec(), Object::Dict(objects));
        let properties = Dict::new();
        let read = |content: &[u8]| {
            let mut carry = Carry::new();
            carry.visibility = Some(Visibility::with_test_work(&doc, 0));
            let ops = pdfcraft_content::parse(content).ops;
            interpret(&doc, &ops, &resources, &mut HashMap::new(), &mut carry, None, Some(&properties))
        };
        let shown = read(b"/Im Do BT /F1 12 Tf 40 700 Td (Visible) Tj ET").unwrap();
        assert_eq!(shown.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["Visible"]);
        // An image within ActualText may contribute logical text; retain the
        // visibility requirement rather than silently reporting that span.
        assert!(read(b"/Span <</ActualText (Logical)>> BDC /Im Do BT /F1 12 Tf 40 700 Td (Visible) Tj ET EMC").is_err());
        // PostScript is a known, unconsumed subtype. The text walk can read
        // surrounding ordinary text without deciding its membership.
        let shown = read(b"/Ps Do BT /F1 12 Tf 40 700 Td (Visible) Tj ET").unwrap();
        assert_eq!(shown.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["Visible"]);
        // Retain refusal for ActualText and arbitrary, unrecognized subtypes.
        assert!(read(b"/Span <</ActualText (Logical)>> BDC /Ps Do BT /F1 12 Tf 40 700 Td (Visible) Tj ET EMC").is_err());
        assert!(read(b"/Unknown Do BT /F1 12 Tf 40 700 Td (Visible) Tj ET").is_err());
    }
}
