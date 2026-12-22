//! XPS geometry: `<PathGeometry>` and the other geometry elements, their `Figures` attribute
//! and the abbreviated geometry syntax (§11.2), as a list of figures that can be written as
//! PDF path operators.

use craft_xml::El;

use super::Matrix;

/// A point in XPS page units (1/96 inch, y down).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    fn parse(s: &str) -> Result<Point, String> {
        let values = numbers(s);
        match values.as_slice() {
            [x, y] => Ok(Point::new(*x, *y)),
            _ => Err(format!("expected a point \"x,y\", found {s:?}")),
        }
    }

    pub fn apply(self, m: Matrix) -> Point {
        Point::new(self.x * m.a + self.y * m.c + m.e, self.x * m.b + self.y * m.d + m.f)
    }
}

/// How overlapping areas of a geometry fill (§11.2.1.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    #[default]
    EvenOdd,
    NonZero,
}

impl FillRule {
    fn parse(s: &str) -> Result<FillRule, String> {
        match s {
            "EvenOdd" | "0" => Ok(FillRule::EvenOdd),
            "NonZero" | "1" => Ok(FillRule::NonZero),
            other => Err(format!("unknown FillRule {other:?}")),
        }
    }

    /// The PDF operator that fills with this rule.
    pub fn fill(self) -> &'static str {
        match self {
            FillRule::EvenOdd => "f*",
            FillRule::NonZero => "f",
        }
    }
}

/// One segment of a figure, in XPS coordinates. The flag is `IsStroked`: a segment with it
/// false still bounds the fill and clip, but breaks the stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line(Point, bool),
    Cubic([Point; 3], bool),
}

impl Segment {
    fn stroked(self) -> bool {
        match self {
            Segment::Line(_, stroked) | Segment::Cubic(_, stroked) => stroked,
        }
    }

    fn end(self) -> Point {
        match self {
            Segment::Line(p, _) => p,
            Segment::Cubic(controls, _) => controls.get(2).copied().unwrap_or_default(),
        }
    }
}

/// One path figure.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Figure {
    pub start: Point,
    pub segments: Vec<Segment>,
    pub closed: bool,
    /// Whether the figure takes part in filling (`IsFilled`, true by default).
    pub filled: bool,
}

impl Figure {
    fn end(&self) -> Point {
        self.segments.last().map(|segment| segment.end()).unwrap_or(self.start)
    }

    /// The path operators for this figure as a fill or clip boundary: every segment, stroked or
    /// not, in one subpath.
    fn emit_area(&self, out: &mut String) {
        move_to(out, self.start);
        for segment in &self.segments {
            draw(out, *segment);
        }
        if self.closed {
            out.push_str("h\n");
        }
    }

    /// The path operators for this figure as a stroke: an `IsStroked="false"` segment breaks the
    /// subpath (a move to its end) instead of drawing it.
    ///
    /// A closed figure's closing edge is always stroked (§11.2.1.3), whatever its last segment.
    /// When a gap breaks a closed figure, `h` would close to the break, not to the start, so the
    /// subpath starts after the last gap instead and runs through the closing edge and on from
    /// `StartPoint`: the two runs meeting there are one subpath and keep their join.
    fn emit_stroke(&self, out: &mut String) {
        let last_gap = self.segments.iter().rposition(|segment| !segment.stroked());
        let (true, Some(gap)) = (self.closed, last_gap) else {
            move_to(out, self.start);
            for segment in &self.segments {
                stroke_or_move(out, *segment);
            }
            if self.closed {
                out.push_str("h\n");
            }
            return;
        };
        move_to(out, self.segments.get(gap).map_or(self.start, |segment| segment.end()));
        for segment in self.segments.iter().skip(gap + 1) {
            draw(out, *segment);
        }
        if self.end() != self.start {
            draw(out, Segment::Line(self.start, true));
        }
        for segment in self.segments.iter().take(gap) {
            stroke_or_move(out, *segment);
        }
    }
}

fn move_to(out: &mut String, p: Point) {
    out.push_str(&format!("{} {} m\n", num(p.x), num(p.y)));
}

/// Draw `segment` from the current point.
fn draw(out: &mut String, segment: Segment) {
    match segment {
        Segment::Line(p, _) => out.push_str(&format!("{} {} l\n", num(p.x), num(p.y))),
        Segment::Cubic([c1, c2, p], _) => {
            out.push_str(&format!("{} {} {} {} {} {} c\n", num(c1.x), num(c1.y), num(c2.x), num(c2.y), num(p.x), num(p.y)))
        }
    }
}

/// Draw `segment` if it is stroked, otherwise move to its end.
fn stroke_or_move(out: &mut String, segment: Segment) {
    if segment.stroked() { draw(out, segment) } else { move_to(out, segment.end()) }
}

/// A parsed XPS geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    pub figures: Vec<Figure>,
    pub fill_rule: FillRule,
}

impl Geometry {
    /// The geometry of the `<Path.Data>`/`<Path.Fill>` property element or attribute value `el`
    /// or `value`: a `PathGeometry`, `RectangleGeometry`, `EllipseGeometry`, `LineGeometry` or
    /// `GeometryGroup`, an abbreviated geometry string, or a `{StaticResource}` reference
    /// resolved by `resolve`.
    pub fn from_data(el: Option<&El>, value: Option<&str>, resolve: &mut dyn FnMut(&str) -> Option<El>) -> Result<Geometry, String> {
        Geometry::from_data_at(el, value, resolve, 0, &mut Budget(MAX_GEOMETRY_WORK))
    }

    /// [`Geometry::from_data`] inside `depth` resource references: a reference past
    /// [`MAX_RESOURCE_DEPTH`] is refused (a resource that refers to itself), however many
    /// siblings each make one. `budget` is shared by the whole geometry: groups whose siblings
    /// refer to further groups multiply at every level, long before they are deep.
    fn from_data_at(
        el: Option<&El>,
        value: Option<&str>,
        resolve: &mut dyn FnMut(&str) -> Option<El>,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<Geometry, String> {
        budget.spend(depth, 1)?;
        if let Some(value) = value {
            return match resource_key(value) {
                Some(key) => {
                    let el = resolve_nested(key, resolve, depth)?;
                    Geometry::from_data_at(Some(&el), None, resolve, depth + 1, budget)
                }
                None => parse_abbreviated(value),
            };
        }
        let Some(el) = el else {
            return Ok(Geometry::default());
        };
        match el.local() {
            "PathGeometry" => parse_path_geometry(el, resolve, depth, budget),
            "RectangleGeometry" => parse_rectangle(el),
            "EllipseGeometry" => {
                let center = el.attr("Center").map(Point::parse).transpose()?.unwrap_or_default();
                let rx = number_attr(el, "RadiusX")?.unwrap_or(0.0);
                let ry = number_attr(el, "RadiusY")?.unwrap_or(0.0);
                Ok(ellipse(center, rx, ry))
            }
            "LineGeometry" => {
                let start = el.attr("StartPoint").map(Point::parse).transpose()?.unwrap_or_default();
                let end = el.attr("EndPoint").map(Point::parse).transpose()?.unwrap_or_default();
                Ok(Geometry {
                    figures: vec![Figure { start, segments: vec![Segment::Line(end, true)], closed: false, filled: true }],
                    fill_rule: FillRule::EvenOdd,
                })
            }
            "GeometryGroup" => {
                let fill_rule = el.attr("FillRule").map(FillRule::parse).transpose()?.unwrap_or_default();
                let mut figures = Vec::new();
                for child in el.elements().filter(|e| e.local().ends_with("Geometry") || e.local() == "GeometryGroup") {
                    figures.extend(Geometry::from_data_at(Some(child), None, resolve, depth, budget)?.figures);
                }
                let mut geometry = Geometry { figures, fill_rule };
                if let Some(transform) = el.attr("Transform") {
                    geometry.transform(Matrix::parse(transform)?);
                }
                Ok(geometry)
            }
            other => Err(format!("<{other}> is not a geometry")),
        }
    }

    /// The path operators for these figures, with or without the figures that are
    /// `IsFilled="false"` (they never take part in a fill).
    pub fn path_ops(&self, for_fill: bool) -> String {
        let mut out = String::new();
        for figure in &self.figures {
            match for_fill {
                true if figure.filled => figure.emit_area(&mut out),
                true => {}
                false => figure.emit_stroke(&mut out),
            }
        }
        out
    }

    /// The path operators for these figures as a clip boundary: the geometry's area, like a
    /// fill. An `IsFilled="false"` figure is not part of the area (§11.2.1.3) and is left out;
    /// an unstroked segment of a filled figure still bounds it. Empty when no figure is filled.
    pub fn clip_ops(&self) -> String {
        self.path_ops(true)
    }

    /// Whether every figure takes part in filling (so one path can fill and stroke).
    pub fn all_filled(&self) -> bool {
        self.figures.iter().all(|f| f.filled)
    }

    /// Whether every segment is stroked (so one path can fill and stroke at once).
    pub fn all_stroked(&self) -> bool {
        self.figures.iter().all(|figure| figure.segments.iter().all(|segment| segment.stroked()))
    }

    /// The tight bounds of the geometry `(x0, y0, x1, y1)`, if it has any drawing.
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut bounds: Option<(f64, f64, f64, f64)> = None;
        let mut include = |p: Point| {
            bounds = Some(match bounds {
                None => (p.x, p.y, p.x, p.y),
                Some((x0, y0, x1, y1)) => (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y)),
            });
        };
        for figure in &self.figures {
            include(figure.start);
            let mut from = figure.start;
            for segment in &figure.segments {
                match segment {
                    Segment::Line(p, _) => include(*p),
                    Segment::Cubic([c1, c2, p], _) => {
                        for t in extrema(from, *c1, *c2, *p) {
                            include(cubic_at(from, *c1, *c2, *p, t));
                        }
                        include(*p);
                    }
                }
                from = segment.end();
            }
        }
        bounds
    }

    /// Apply `m` to every point.
    fn transform(&mut self, m: Matrix) {
        for figure in &mut self.figures {
            figure.start = figure.start.apply(m);
            for segment in &mut figure.segments {
                match segment {
                    Segment::Line(p, _) => *p = p.apply(m),
                    Segment::Cubic(points, _) => {
                        for p in points {
                            *p = p.apply(m);
                        }
                    }
                }
            }
        }
    }
}

/// The parameters in (0, 1) where a cubic Bézier has a horizontal or vertical tangent, per
/// axis: the roots of its derivative.
fn extrema(p0: Point, p1: Point, p2: Point, p3: Point) -> Vec<f64> {
    let mut out = Vec::new();
    for (a0, a1, a2, a3) in [(p0.x, p1.x, p2.x, p3.x), (p0.y, p1.y, p2.y, p3.y)] {
        // The derivative over 3 is a·t² + b·t + c.
        let a = -a0 + 3.0 * a1 - 3.0 * a2 + a3;
        let b = 2.0 * (a0 - 2.0 * a1 + a2);
        let c = a1 - a0;
        let epsilon = 1e-12;
        if a.abs() < epsilon {
            if b.abs() > epsilon {
                let t = -c / b;
                if t > 0.0 && t < 1.0 {
                    out.push(t);
                }
            }
        } else {
            let discriminant = b * b - 4.0 * a * c;
            if discriminant >= 0.0 {
                let root = discriminant.sqrt();
                for t in [(-b + root) / (2.0 * a), (-b - root) / (2.0 * a)] {
                    if t > 0.0 && t < 1.0 {
                        out.push(t);
                    }
                }
            }
        }
    }
    out
}

/// A point on the cubic `p0, p1, p2, p3` at `t`.
fn cubic_at(p0: Point, p1: Point, p2: Point, p3: Point, t: f64) -> Point {
    let mix = |a: f64, b: f64| a + (b - a) * t;
    let (a, b, c) = (mix(p0.x, p1.x), mix(p1.x, p2.x), mix(p2.x, p3.x));
    let (d, e) = (mix(a, b), mix(b, c));
    let (ya, yb, yc) = (mix(p0.y, p1.y), mix(p1.y, p2.y), mix(p2.y, p3.y));
    let (yd, ye) = (mix(ya, yb), mix(yb, yc));
    Point::new(mix(d, e), mix(yd, ye))
}

/// The key of a `{StaticResource key}` reference, or `None` for a plain value.
pub fn resource_key(value: &str) -> Option<&str> {
    let value = value.trim();
    let inner = value.strip_prefix("{StaticResource")?.strip_suffix('}')?;
    Some(inner.trim())
}

/// How deep geometry resources may refer to one another.
const MAX_RESOURCE_DEPTH: usize = 16;

/// The most work the resource references of one geometry may ask for: the elements, figures and
/// segments they reach, each counted every time a reference repeats it.
const MAX_GEOMETRY_WORK: usize = 1_000_000;

/// What is left of [`MAX_GEOMETRY_WORK`].
struct Budget(usize);

impl Budget {
    /// Count `work` done inside `depth` references. What the page writes out itself (`depth` 0) is
    /// as long as its source and isn't counted.
    fn spend(&mut self, depth: usize, work: usize) -> Result<(), String> {
        if depth == 0 {
            return Ok(());
        }
        self.0 = self.0.checked_sub(work).ok_or("the geometry's resources repeat too many figures")?;
        Ok(())
    }
}

/// The figures and segments of `figures`, as [`Budget`] counts them.
fn work_of(figures: &[Figure]) -> usize {
    figures.iter().map(|figure| 1 + figure.segments.len()).sum()
}

/// The geometry resource `key`, looked up from inside `depth` other references.
fn resolve_nested(key: &str, resolve: &mut dyn FnMut(&str) -> Option<El>, depth: usize) -> Result<El, String> {
    if depth >= MAX_RESOURCE_DEPTH {
        return Err(format!("the geometry resource {key:?} is reached through more than {MAX_RESOURCE_DEPTH} other resources"));
    }
    resolve(key).ok_or_else(|| format!("the geometry resource {key:?} is not defined"))
}

/// `<PathGeometry>`: its `Figures` attribute or `<PathFigure>` children, `FillRule` and
/// `Transform` (§11.2.1.1).
fn parse_path_geometry(el: &El, resolve: &mut dyn FnMut(&str) -> Option<El>, depth: usize, budget: &mut Budget) -> Result<Geometry, String> {
    let mut geometry = if let Some(figures) = el.attr("Figures") {
        match resource_key(figures) {
            Some(key) => {
                let target = resolve_nested(key, resolve, depth)?;
                Geometry::from_data_at(Some(&target), None, resolve, depth + 1, budget)?
            }
            None => {
                let geometry = parse_figures(figures)?;
                budget.spend(depth, work_of(&geometry.figures))?;
                geometry
            }
        }
    } else {
        let mut geometry = Geometry::default();
        for child in el.children("PathFigure") {
            let figure = parse_figure(child)?;
            budget.spend(depth, work_of(std::slice::from_ref(&figure)))?;
            geometry.figures.push(figure);
        }
        geometry
    };
    geometry.fill_rule = el.attr("FillRule").map(FillRule::parse).transpose()?.unwrap_or_default();
    if let Some(transform) = el.attr("Transform") {
        geometry.transform(Matrix::parse(transform)?);
    }
    if let Some(transform) = super::property(el, "Transform") {
        let matrix = transform.elements().next().ok_or("a PathGeometry.Transform has no transform")?;
        if matrix.local() != "MatrixTransform" {
            return Err(format!("<{}> is not a matrix", matrix.local()));
        }
        geometry.transform(Matrix::parse(matrix.attr("Matrix").unwrap_or("1,0,0,1,0,0"))?);
    }
    Ok(geometry)
}

/// `<PathFigure>`: `StartPoint`, `IsClosed`, `IsFilled` and its segment children.
fn parse_figure(el: &El) -> Result<Figure, String> {
    let start = match el.attr("StartPoint") {
        Some(s) => Point::parse(s)?,
        None => return Err("a PathFigure has no StartPoint".into()),
    };
    let mut figure =
        Figure { start, segments: Vec::new(), closed: el.attr_bool("IsClosed").unwrap_or(false), filled: el.attr_bool("IsFilled").unwrap_or(true) };
    for child in el.elements() {
        parse_segment(child, &mut figure)?;
    }
    Ok(figure)
}

/// Append one segment element to `figure`.
fn parse_segment(el: &El, figure: &mut Figure) -> Result<(), String> {
    let points = |attr: &str| -> Result<Vec<Point>, String> {
        let text = el.attr(attr).ok_or_else(|| format!("<{}> has no {attr}", el.local()))?;
        points(text)
    };
    // One point, for a `Point`-like attribute: a list of more is malformed, not cut short.
    let one = |attr: &str| -> Result<Point, String> {
        match points(attr)?.as_slice() {
            [p] => Ok(*p),
            other => Err(format!("<{}> {attr} needs one point, found {}", el.local(), other.len())),
        }
    };
    // Points in groups of `n`, for a `Points` list: a part group left over is malformed.
    let groups = |n: usize| -> Result<Vec<Point>, String> {
        let values = points("Points")?;
        if values.is_empty() || !values.len().is_multiple_of(n) {
            return Err(format!("<{}> Points needs a multiple of {n} points, found {}", el.local(), values.len()));
        }
        Ok(values)
    };
    // IsStroked affects only the stroke; a false segment stays in the fill and clip.
    let stroked = el.attr_bool("IsStroked").unwrap_or(true);
    match el.local() {
        "LineSegment" => figure.segments.push(Segment::Line(one("Point")?, stroked)),
        "PolyLineSegment" => figure.segments.extend(points("Points")?.into_iter().map(|p| Segment::Line(p, stroked))),
        "BezierSegment" => figure.segments.push(Segment::Cubic([one("Point1")?, one("Point2")?, one("Point3")?], stroked)),
        "PolyBezierSegment" => {
            let values = groups(3)?;
            for [p, q, r] in values.as_chunks::<3>().0 {
                figure.segments.push(Segment::Cubic([*p, *q, *r], stroked));
            }
        }
        "QuadraticBezierSegment" => {
            let (p, q) = (one("Point1")?, one("Point2")?);
            let from = figure.end();
            figure.segments.push(quadratic(from, p, q, stroked));
        }
        "PolyQuadraticBezierSegment" => {
            let values = groups(2)?;
            for [p, q] in values.as_chunks::<2>().0 {
                let from = figure.end();
                figure.segments.push(quadratic(from, *p, *q, stroked));
            }
        }
        "ArcSegment" => {
            let size = el.attr("Size").map(Point::parse).transpose()?.unwrap_or_default();
            let rotation = number_attr(el, "RotationAngle")?.unwrap_or(0.0);
            let large = el.attr_bool("IsLargeArc").unwrap_or(false);
            let sweep = match el.attr("SweepDirection").unwrap_or("Counterclockwise") {
                "Clockwise" => true,
                "Counterclockwise" | "" => false,
                other => return Err(format!("unknown SweepDirection {other:?}")),
            };
            let to = el.attr("Point").map(Point::parse).transpose()?.ok_or("an ArcSegment has no Point")?;
            arc(figure, size, rotation, large, sweep, to, stroked);
        }
        other => return Err(format!("<{other}> is not a segment")),
    }
    Ok(())
}

/// A quadratic Bézier as the equivalent cubic from `from`.
fn quadratic(from: Point, control: Point, to: Point, stroked: bool) -> Segment {
    let c1 = Point::new(from.x + 2.0 / 3.0 * (control.x - from.x), from.y + 2.0 / 3.0 * (control.y - from.y));
    let c2 = Point::new(to.x + 2.0 / 3.0 * (control.x - to.x), to.y + 2.0 / 3.0 * (control.y - to.y));
    Segment::Cubic([c1, c2, to], stroked)
}

/// Append an elliptical arc from the figure's current point to `to`, as cubic segments
/// (§11.2.2.2). The endpoint parameterization is the one SVG uses, with the same sweep
/// meaning (positive angle in a y-down space, so visually clockwise for `sweep`).
fn arc(figure: &mut Figure, size: Point, rotation_degrees: f64, large: bool, sweep: bool, to: Point, stroked: bool) {
    let from = figure.end();
    let (mut rx, mut ry) = (size.x.abs(), size.y.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        if from != to {
            figure.segments.push(Segment::Line(to, stroked));
        }
        return;
    }
    let phi = rotation_degrees.to_radians();
    let (sin, cos) = phi.sin_cos();
    let dx = (from.x - to.x) / 2.0;
    let dy = (from.y - to.y) / 2.0;
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    rx = rx.abs();
    ry = ry.abs();
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }
    let sign = if large == sweep { -1.0 } else { 1.0 };
    let numerator = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let factor = if denominator > 0.0 { sign * (numerator / denominator).sqrt() } else { 0.0 };
    let cx1 = factor * rx * y1 / ry;
    let cy1 = -factor * ry * x1 / rx;
    let cx = cos * cx1 - sin * cy1 + (from.x + to.x) / 2.0;
    let cy = sin * cx1 + cos * cy1 + (from.y + to.y) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let start = angle(1.0, 0.0, (x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut sweep_angle = angle((x1 - cx1) / rx, (y1 - cy1) / ry, (-x1 - cx1) / rx, (-y1 - cy1) / ry);
    if !sweep && sweep_angle > 0.0 {
        sweep_angle -= std::f64::consts::TAU;
    } else if sweep && sweep_angle < 0.0 {
        sweep_angle += std::f64::consts::TAU;
    }
    let segments = (sweep_angle.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0);
    let delta = sweep_angle / segments;
    let k = 4.0 / 3.0 * (delta / 4.0).tan();
    let point = |t: f64| Point::new(cos * rx * t.cos() - sin * ry * t.sin() + cx, sin * rx * t.cos() + cos * ry * t.sin() + cy);
    let derivative = |t: f64| Point::new(-cos * rx * t.sin() - sin * ry * t.cos(), -sin * rx * t.sin() + cos * ry * t.cos());
    let mut t = start;
    for _ in 0..(segments as usize) {
        let next = t + delta;
        let (p0, p1) = (point(t), point(next));
        let (d0, d1) = (derivative(t), derivative(next));
        figure
            .segments
            .push(Segment::Cubic([Point::new(p0.x + k * d0.x, p0.y + k * d0.y), Point::new(p1.x - k * d1.x, p1.y - k * d1.y), p1], stroked));
        t = next;
    }
}

/// `<RectangleGeometry Rect="x,y,width,height" RadiusX RadiusY>`.
fn parse_rectangle(el: &El) -> Result<Geometry, String> {
    let rect = el.attr("Rect").map(numbers).unwrap_or_else(|| vec![0.0, 0.0, 0.0, 0.0]);
    let [x, y, w, h] = rect.as_slice() else {
        return Err(format!("a Rect needs 4 numbers, found {}", rect.len()));
    };
    let (x, y, w, h) = (*x, *y, *w, *h);
    if w < 0.0 || h < 0.0 {
        return Err(format!("a Rect's width and height can't be negative, found {w} by {h}"));
    }
    let rx = number_attr(el, "RadiusX")?.unwrap_or(0.0).abs().min(w / 2.0);
    let ry = number_attr(el, "RadiusY")?.unwrap_or(0.0).abs().min(h / 2.0);
    let mut figure = Figure { start: Point::new(x, y), segments: Vec::new(), closed: true, filled: true };
    if rx == 0.0 || ry == 0.0 {
        figure.segments.push(Segment::Line(Point::new(x + w, y), true));
        figure.segments.push(Segment::Line(Point::new(x + w, y + h), true));
        figure.segments.push(Segment::Line(Point::new(x, y + h), true));
    } else {
        use std::f64::consts::{FRAC_PI_2, PI};
        figure.start = Point::new(x + rx, y);
        figure.segments.push(Segment::Line(Point::new(x + w - rx, y), true));
        figure.segments.push(quarter(Point::new(x + w - rx, y + ry), rx, ry, -FRAC_PI_2, 0.0));
        figure.segments.push(Segment::Line(Point::new(x + w, y + h - ry), true));
        figure.segments.push(quarter(Point::new(x + w - rx, y + h - ry), rx, ry, 0.0, FRAC_PI_2));
        figure.segments.push(Segment::Line(Point::new(x + rx, y + h), true));
        figure.segments.push(quarter(Point::new(x + rx, y + h - ry), rx, ry, FRAC_PI_2, PI));
        figure.segments.push(Segment::Line(Point::new(x, y + ry), true));
        figure.segments.push(quarter(Point::new(x + rx, y + ry), rx, ry, PI, PI + FRAC_PI_2));
    }
    Ok(Geometry { figures: vec![figure], fill_rule: FillRule::EvenOdd })
}

/// A quarter of an ellipse around `center`, from angle `from` to `to`, as one cubic segment
/// with its controls on the tangents at each end.
fn quarter(center: Point, rx: f64, ry: f64, from: f64, to: f64) -> Segment {
    let k = 4.0 / 3.0 * ((to - from) / 4.0).tan();
    let point = |angle: f64| Point::new(center.x + rx * angle.cos(), center.y + ry * angle.sin());
    let derivative = |angle: f64| Point::new(-rx * angle.sin(), ry * angle.cos());
    let (p0, p1) = (point(from), point(to));
    let (d0, d1) = (derivative(from), derivative(to));
    Segment::Cubic([Point::new(p0.x + k * d0.x, p0.y + k * d0.y), Point::new(p1.x - k * d1.x, p1.y - k * d1.y), p1], true)
}

/// An ellipse as four cubic segments.
fn ellipse(center: Point, rx: f64, ry: f64) -> Geometry {
    if rx <= 0.0 || ry <= 0.0 {
        return Geometry::default();
    }
    let k = 0.552_284_749_830_793_4;
    let (cx, cy) = (center.x, center.y);
    let (kx, ky) = (rx * k, ry * k);
    let right = Point::new(cx + rx, cy);
    let bottom = Point::new(cx, cy + ry);
    let left = Point::new(cx - rx, cy);
    let top = Point::new(cx, cy - ry);
    let figure = Figure {
        start: right,
        segments: vec![
            Segment::Cubic([Point::new(cx + rx, cy + ky), Point::new(cx + kx, cy + ry), bottom], true),
            Segment::Cubic([Point::new(cx - kx, cy + ry), Point::new(cx - rx, cy + ky), left], true),
            Segment::Cubic([Point::new(cx - rx, cy - ky), Point::new(cx - kx, cy - ry), top], true),
            Segment::Cubic([Point::new(cx + kx, cy - ry), Point::new(cx + rx, cy - ky), right], true),
        ],
        closed: true,
        filled: true,
    };
    Geometry { figures: vec![figure], fill_rule: FillRule::EvenOdd }
}

/// `<PathGeometry Figures="...">`: abbreviated syntax without a FillRule command.
fn parse_figures(text: &str) -> Result<Geometry, String> {
    let geometry = parse_abbreviated(text)?;
    if geometry.fill_rule != FillRule::EvenOdd {
        return Err("a FillRule command is not allowed in a PathGeometry Figures attribute".into());
    }
    Ok(geometry)
}

/// Parse abbreviated geometry syntax (§11.2.3), with the optional leading `F` fill rule.
pub fn parse_abbreviated(text: &str) -> Result<Geometry, String> {
    let tokens = tokenize(text)?;
    let mut parser = Parser { tokens: &tokens, at: 0 };
    let mut builder = Builder::default();
    if let Some('F' | 'f') = parser.command() {
        parser.advance();
        let rule = parser.number()?;
        builder.fill_rule = FillRule::parse(&num(rule))?;
    }
    let mut previous: Option<(char, Point)> = None;
    while let Some(command) = parser.command() {
        parser.advance();
        match command {
            'M' | 'm' => {
                let mut first = true;
                while parser.number_ahead() {
                    let mut p = parser.point()?;
                    if command == 'm' {
                        p = builder.current_point().map_or(p, |current| Point::new(current.x + p.x, current.y + p.y));
                    }
                    if first {
                        builder.move_to(p);
                        first = false;
                    } else {
                        builder.line_to(p);
                    }
                    previous = Some(('L', p));
                }
            }
            'L' | 'l' => {
                while parser.number_ahead() {
                    let mut p = parser.point()?;
                    if command == 'l' {
                        p = builder.current_point().map_or(p, |current| Point::new(current.x + p.x, current.y + p.y));
                    }
                    builder.line_to(p);
                    previous = Some(('L', p));
                }
            }
            'H' | 'h' => {
                while parser.number_ahead() {
                    let x = parser.number()?;
                    let current = builder.current_point().unwrap_or_default();
                    let p = Point::new(if command == 'h' { current.x + x } else { x }, current.y);
                    builder.line_to(p);
                    previous = Some(('L', p));
                }
            }
            'V' | 'v' => {
                while parser.number_ahead() {
                    let y = parser.number()?;
                    let current = builder.current_point().unwrap_or_default();
                    let p = Point::new(current.x, if command == 'v' { current.y + y } else { y });
                    builder.line_to(p);
                    previous = Some(('L', p));
                }
            }
            'C' | 'c' => {
                while parser.number_ahead() {
                    let mut c1 = parser.point()?;
                    let mut c2 = parser.point()?;
                    let mut p = parser.point()?;
                    if command == 'c' {
                        let current = builder.current_point().unwrap_or_default();
                        c1 = Point::new(current.x + c1.x, current.y + c1.y);
                        c2 = Point::new(current.x + c2.x, current.y + c2.y);
                        p = Point::new(current.x + p.x, current.y + p.y);
                    }
                    builder.cubic_to(c1, c2, p);
                    previous = Some(('C', c2));
                    let _ = p;
                }
            }
            'S' | 's' => {
                while parser.number_ahead() {
                    let mut c2 = parser.point()?;
                    let mut p = parser.point()?;
                    if command == 's' {
                        let current = builder.current_point().unwrap_or_default();
                        c2 = Point::new(current.x + c2.x, current.y + c2.y);
                        p = Point::new(current.x + p.x, current.y + p.y);
                    }
                    let current = builder.current_point().unwrap_or_default();
                    let c1 = match previous {
                        Some(('C', control)) => Point::new(2.0 * current.x - control.x, 2.0 * current.y - control.y),
                        _ => current,
                    };
                    builder.cubic_to(c1, c2, p);
                    previous = Some(('C', c2));
                }
            }
            'Q' | 'q' => {
                while parser.number_ahead() {
                    let mut control = parser.point()?;
                    let mut p = parser.point()?;
                    if command == 'q' {
                        let current = builder.current_point().unwrap_or_default();
                        control = Point::new(current.x + control.x, current.y + control.y);
                        p = Point::new(current.x + p.x, current.y + p.y);
                    }
                    let from = builder.current_point().unwrap_or_default();
                    if let Segment::Cubic(points, _) = quadratic(from, control, p, true) {
                        builder.cubic_to(points[0], points[1], points[2]);
                    }
                    previous = Some(('Q', control));
                }
            }
            'A' | 'a' => {
                while parser.number_ahead() {
                    let size = Point::new(parser.number()?, parser.number()?);
                    let rotation = parser.number()?;
                    let large = parser.number()? != 0.0;
                    let sweep = parser.number()? != 0.0;
                    let mut to = parser.point()?;
                    if command == 'a' {
                        to = builder.current_point().map_or(to, |current| Point::new(current.x + to.x, current.y + to.y));
                    }
                    builder.arc_to(size, rotation, large, sweep, to);
                    previous = Some(('A', to));
                }
            }
            'Z' | 'z' => {
                builder.close();
                previous = None;
            }
            other => return Err(format!("unknown geometry command {other:?}")),
        }
    }
    Ok(builder.finish())
}

/// Builds a [`Geometry`] from parsed commands.
#[derive(Default)]
struct Builder {
    figures: Vec<Figure>,
    current: Option<Figure>,
    point: Option<Point>,
    fill_rule: FillRule,
}

impl Builder {
    fn current_point(&self) -> Option<Point> {
        self.current.as_ref().map(Figure::end).or(self.point)
    }

    fn move_to(&mut self, p: Point) {
        self.finish_figure();
        self.current = Some(Figure { start: p, segments: Vec::new(), closed: false, filled: true });
        self.point = Some(p);
    }

    fn ensure(&mut self) -> &mut Figure {
        let start = self.point.unwrap_or_default();
        self.current.get_or_insert_with(|| Figure { start, segments: Vec::new(), closed: false, filled: true })
    }

    fn line_to(&mut self, p: Point) {
        self.ensure().segments.push(Segment::Line(p, true));
        self.point = Some(p);
    }

    fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) {
        self.ensure().segments.push(Segment::Cubic([c1, c2, p], true));
        self.point = Some(p);
    }

    fn arc_to(&mut self, size: Point, rotation: f64, large: bool, sweep: bool, to: Point) {
        let from = self.current_point().unwrap_or_default();
        if self.current.is_none() {
            self.move_to(from);
        }
        if let Some(figure) = &mut self.current {
            arc(figure, size, rotation, large, sweep, to, true);
        }
        self.point = Some(to);
    }

    fn close(&mut self) {
        if let Some(mut figure) = self.current.take() {
            figure.closed = true;
            self.point = Some(figure.start);
            self.figures.push(figure);
        }
    }

    fn finish_figure(&mut self) {
        if let Some(figure) = self.current.take() {
            self.figures.push(figure);
        }
    }

    fn finish(mut self) -> Geometry {
        self.finish_figure();
        Geometry { figures: self.figures, fill_rule: self.fill_rule }
    }
}

/// The tokens of an abbreviated geometry string.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    Command(char),
    Number(f64),
}

/// Split an abbreviated geometry string into commands and numbers.
fn tokenize(text: &str) -> Result<Vec<Token>, String> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0usize;
    while let Some(&byte) = bytes.get(at) {
        if byte.is_ascii_whitespace() || byte == b',' {
            at += 1;
        } else if byte.is_ascii_alphabetic() {
            tokens.push(Token::Command(byte as char));
            at += 1;
        } else {
            let start = at;
            if matches!(bytes.get(at), Some(b'+' | b'-')) {
                at += 1;
            }
            let mut digits = false;
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
                digits = true;
            }
            if bytes.get(at) == Some(&b'.') {
                at += 1;
                while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                    at += 1;
                    digits = true;
                }
            }
            if !digits {
                return Err(format!("expected a number at byte {start} of {text:?}"));
            }
            if matches!(bytes.get(at), Some(b'e' | b'E')) {
                at += 1;
                if matches!(bytes.get(at), Some(b'+' | b'-')) {
                    at += 1;
                }
                let mut exponent = false;
                while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                    at += 1;
                    exponent = true;
                }
                if !exponent {
                    return Err(format!("expected an exponent at byte {start} of {text:?}"));
                }
            }
            let number = text.get(start..at).ok_or("a number ends inside a character")?.parse::<f64>().map_err(|e| format!("{e} in {text:?}"))?;
            if !number.is_finite() {
                return Err(format!("the number at byte {start} of {text:?} is not finite"));
            }
            tokens.push(Token::Number(number));
        }
    }
    Ok(tokens)
}

/// Reads tokens from an abbreviated geometry string.
struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn advance(&mut self) {
        self.at = self.at.saturating_add(1);
    }

    fn command(&self) -> Option<char> {
        match self.peek() {
            Some(Token::Command(c)) => Some(*c),
            _ => None,
        }
    }

    fn number_ahead(&self) -> bool {
        matches!(self.peek(), Some(Token::Number(_)))
    }

    fn number(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(Token::Number(n)) => {
                let n = *n;
                self.advance();
                Ok(n)
            }
            _ => Err("expected a number".into()),
        }
    }

    fn point(&mut self) -> Result<Point, String> {
        Ok(Point::new(self.number()?, self.number()?))
    }
}

/// Parse `"x,y x,y"` into points.
fn points(text: &str) -> Result<Vec<Point>, String> {
    let values = numbers(text);
    if !values.len().is_multiple_of(2) {
        return Err(format!("a point list needs pairs of numbers, found {} in {text:?}", values.len()));
    }
    Ok(values.as_chunks::<2>().0.iter().map(|[x, y]| Point::new(*x, *y)).collect())
}

/// Every number in `text`, separated by whitespace and/or commas. A part that is not a finite
/// number is left out.
pub fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| c.is_whitespace() || c == ',').filter_map(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite()).collect()
}

/// A numeric attribute of `el`, if present.
fn number_attr(el: &El, name: &str) -> Result<Option<f64>, String> {
    match el.attr(name) {
        Some(text) => match numbers(text).as_slice() {
            [n] => Ok(Some(*n)),
            _ => Err(format!("{}={text:?} is not a number", name)),
        },
        None => Ok(None),
    }
}

/// A number as a PDF operand: trimmed, never `-0`, never `NaN` or infinite, with no exponent
/// notation (PDF numbers have none). Four decimals, or more for a value below 1 until it keeps
/// five significant digits, so a small matrix coefficient keeps its size, not only its sign.
/// Below PDF's smallest real (about 1.2e-38) a reader takes it as 0 anyway.
pub fn num(value: f64) -> String {
    if !value.is_finite() || value == 0.0 {
        return "0".into();
    }
    let mut precision = 4;
    loop {
        let text = format!("{value:.precision$}");
        let close = text.parse::<f64>().is_ok_and(|parsed| value.abs() >= 1.0 || (parsed - value).abs() <= value.abs() * 1e-5);
        if close || precision >= 48 {
            return trim(text);
        }
        precision += 1;
    }
}

/// `text` without trailing zeros after the decimal point.
fn trim(mut text: String) -> String {
    while text.ends_with('0') && text.contains('.') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" { "0".into() } else { text }
}
