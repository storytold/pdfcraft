//! Calibrated 2D measurements in PDF user space (ISO 32000-2 §12.9, measurement properties).
//! Viewports and annotations carry standard rectilinear /Measure dictionaries; the
//! annotations use the measurement intents of line, polygon and polyline annotations (§12.5.6).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod angle;
pub mod circle;
pub mod group_scale;
pub mod groups;
pub mod length;
pub mod number_format;
pub mod snap;
use number_format::{Formats, NumberFormat};
use pdfcraft_annot::{Meta, NewAnnotation, Shape, Style};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use serde::Serialize;

pub type Point = [f64; 2];
pub const MAX_POINTS: usize = 2048;
pub(crate) const MAX_COORD: f64 = 1e9;
/// Overhang of distance dimension extension lines past the offset dimension line (points).
pub const DEFAULT_LEADER_EXTENSION: f64 = 4.0;
/// Maximum absolute leader-line offset (`/LL`) matching the renderer's limit (points).
pub use pdfcraft_annot::MAX_LINE_EXTENT as MAX_LEADER_LENGTH;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum MeasureError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Annotation(#[from] pdfcraft_annot::AnnotError),
    /// An angle smaller than [`angle::MIN_DEGREES`], which its label would show as 0.0°.
    #[error("an angle of {degrees:.3}° is under {min}° and would be labelled 0.0°")]
    AngleTooSmall { degrees: f64, min: f64 },
}
type Result<T> = std::result::Result<T, MeasureError>;
fn invalid(s: &str) -> MeasureError {
    MeasureError::Invalid(s.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Distance,
    Perimeter,
    Area,
    Angle,
    /// Radius of the circle fitted to three or more points on it.
    Radius,
    /// Diameter of the circle fitted to three or more points on it.
    Diameter,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Distance => "distance",
            Self::Perimeter => "perimeter",
            Self::Area => "area",
            Self::Angle => "angle",
            Self::Radius => "radius",
            Self::Diameter => "diameter",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "distance" => Some(Self::Distance),
            "perimeter" => Some(Self::Perimeter),
            "area" => Some(Self::Area),
            "angle" => Some(Self::Angle),
            "radius" => Some(Self::Radius),
            "diameter" => Some(Self::Diameter),
            _ => None,
        }
    }
    /// The standard `/IT`; ISO 32000-2 names none for an angle.
    fn intent(self) -> Option<&'static str> {
        match self {
            Self::Distance | Self::Radius | Self::Diameter => Some("LineDimension"),
            Self::Perimeter => Some("PolyLineDimension"),
            Self::Area => Some("PolygonDimension"),
            Self::Angle => None,
        }
    }
}

/// Conversion from PDF user units to real-world units. Y can use a different scale.
/// Distance and area conversion factors are relative to X (the rectilinear measure
/// dictionary, ISO 32000-2 §12.9).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Scale {
    pub x: f64,
    pub y: f64,
    pub unit: String,
    pub distance_factor: f64,
    pub area_factor: f64,
    pub area_unit: String,
    /// Decimal places of a distance. With [`Scale::formats`], those of the last distance unit
    /// when it shows decimals (0 otherwise); the formats, not this, label the readings.
    pub precision: u8,
    pub ratio: String,
    /// The number format arrays of an imported scale whose units are compound (feet and inches)
    /// or whose values show as fractions or cut off to whole units (ISO 32000-2 §12.9.2):
    /// readings are labelled with them, and a measurement added with this scale writes them
    /// back. `unit`, `area_unit` and the factors are their first units'. `None` for single-unit
    /// decimal scales with a decimal point, which `unit`, `area_unit` and `precision` describe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formats: Option<Formats>,
}
impl Default for Scale {
    fn default() -> Self {
        Self {
            x: 1.0 / 72.0,
            y: 1.0 / 72.0,
            unit: "in".into(),
            distance_factor: 1.0,
            area_factor: 1.0,
            area_unit: "in^2".into(),
            precision: 2,
            ratio: "1 in = 1 in".into(),
            formats: None,
        }
    }
}
impl Scale {
    pub fn new(units_per_user_unit: f64, unit: &str, precision: u8) -> Result<Self> {
        let out = Self {
            x: units_per_user_unit,
            y: units_per_user_unit,
            unit: unit.into(),
            distance_factor: 1.0,
            area_factor: 1.0,
            area_unit: format!("{unit}^2"),
            precision,
            ratio: format!("1 pt = {units_per_user_unit} {unit}"),
            formats: None,
        };
        out.validate()?;
        Ok(out)
    }
    pub fn calibrate(a: Point, b: Point, real_distance: f64, unit: &str, precision: u8) -> Result<Self> {
        check_points(&[a, b])?;
        if !real_distance.is_finite() || real_distance <= 0.0 {
            return Err(invalid("calibration distance must be finite and positive"));
        }
        let length = distance(a, b);
        if length < 1e-6 {
            return Err(invalid("calibration needs two distinct points"));
        }
        Self::new(real_distance / length, unit, precision)
    }
    /// A scale as a plan writes it: `page` `page_unit` on the page is `real` `unit` in the real
    /// world ("1 mm = 50 mm" at 1:50). `a` and `b` are the user-space ends of one display point,
    /// as for [`Scale::calibrate`]. The page side is converted to points, so the stored factors
    /// stay per user-space unit; the ratio string keeps the units as entered.
    pub fn ratio(a: Point, b: Point, page: f64, page_unit: PageUnit, real: f64, unit: &str, precision: u8) -> Result<Self> {
        if !page.is_finite() || page <= 0.0 || !real.is_finite() || real <= 0.0 {
            return Err(invalid("both sides of a scale ratio must be finite and positive"));
        }
        let mut out = Self::calibrate(a, b, real / (page * page_unit.points()), unit, precision)?;
        out.ratio = format!("{} {} = {} {unit}", ratio_number(page), page_unit.label(), ratio_number(real));
        out.validate()?;
        Ok(out)
    }
    /// This scale with its ratio worded per display point: one point on the page stands for
    /// `per_point` of the unit. [`Scale::new`] and [`Scale::calibrate`] take the factor per
    /// user-space unit and word it as that, which reads `/UserUnit` times too big on a page
    /// whose user-space unit is not a point. The stored factors do not change.
    pub fn worded_per_point(mut self, per_point: f64) -> Result<Self> {
        if !per_point.is_finite() || per_point <= 0.0 {
            return Err(invalid("a scale needs a finite, positive length per point"));
        }
        self.ratio = format!("1 pt = {per_point} {}", self.unit);
        self.validate()?;
        Ok(self)
    }
    pub fn validate(&self) -> Result<()> {
        for f in [self.x, self.y, self.distance_factor, self.area_factor] {
            if !f.is_finite() || !(1e-12..=1e12).contains(&f) {
                return Err(invalid("scale factors must be finite and between 1e-12 and 1e12"));
            }
        }
        if self.precision > 6 {
            return Err(invalid("precision must be between 0 and 6 decimal places"));
        }
        // Units are text strings, so non-ASCII labels such as "m²" are allowed.
        for s in [&self.unit, &self.area_unit] {
            let n = s.chars().count();
            if s.trim().is_empty() || n > 24 || s.chars().any(char::is_control) {
                return Err(invalid("unit labels must be 1 to 24 printable characters"));
            }
        }
        if self.ratio.len() > 256 || self.ratio.chars().any(char::is_control) {
            return Err(invalid("invalid scale ratio"));
        }
        if let Some(formats) = &self.formats {
            formats.validate().map_err(invalid)?;
            if formats.y.is_some() {
                let yf = self.y / formats.cyx;
                if !yf.is_finite() || !(1e-12..=1e12).contains(&yf) {
                    return Err(invalid("scale factors must be finite and between 1e-12 and 1e12"));
                }
            }
        }
        Ok(())
    }
    pub fn dictionary(&self) -> Result<Dict> {
        self.validate()?;
        let format = |unit: &str, factor: f64| {
            let mut d = Dict::new();
            d.set(b"Type".to_vec(), Object::name("NumberFormat"));
            d.set(b"U".to_vec(), PdfString::text(unit));
            d.set(b"C".to_vec(), Object::Real(factor));
            d.set(b"F".to_vec(), Object::name(if self.precision == 0 { "R" } else { "D" }));
            if self.precision > 0 {
                d.set(b"D".to_vec(), Object::Int(10_i64.pow(u32::from(self.precision))));
            }
            d.set(b"FD".to_vec(), Object::Bool(true));
            d.set(b"SS".to_vec(), PdfString::text(""));
            Object::Array(vec![Object::Dict(d)])
        };
        // An imported array is written as read, its first unit given this scale's label and factor.
        let imported = |formats: &[NumberFormat], unit: &str, factor: f64| {
            let first = formats.first().map(|f| NumberFormat { unit: unit.into(), factor, ..f.clone() });
            Object::Array(first.iter().chain(formats.iter().skip(1)).map(NumberFormat::dictionary).collect())
        };
        let mut d = Dict::new();
        d.set(b"Type".to_vec(), Object::name("Measure"));
        d.set(b"Subtype".to_vec(), Object::name("RL"));
        d.set(b"R".to_vec(), PdfString::text(&self.ratio));
        if let Some(f) = &self.formats {
            d.set(b"X".to_vec(), imported(&f.x, &self.unit, self.x));
            match &f.y {
                // Y keeps its own units, and the CYX that converts them to X's.
                Some(ys) => {
                    let unit = ys.first().map_or(self.unit.as_str(), |f| f.unit.as_str());
                    d.set(b"Y".to_vec(), imported(ys, unit, self.y / f.cyx));
                    d.set(b"CYX".to_vec(), Object::Real(f.cyx));
                }
                None if self.x != self.y => {
                    d.set(b"Y".to_vec(), imported(&f.x, &self.unit, self.y));
                    d.set(b"CYX".to_vec(), Object::Real(1.0));
                }
                None => {}
            }
            d.set(b"D".to_vec(), imported(&f.distance, &self.unit, self.distance_factor));
            d.set(b"A".to_vec(), imported(&f.area, &self.area_unit, self.area_factor));
            return Ok(d);
        }
        d.set(b"X".to_vec(), format(&self.unit, self.x));
        if self.x != self.y {
            d.set(b"Y".to_vec(), format(&self.unit, self.y));
            d.set(b"CYX".to_vec(), Object::Real(1.0));
        }
        d.set(b"D".to_vec(), format(&self.unit, self.distance_factor));
        d.set(b"A".to_vec(), format(&self.area_unit, self.area_factor));
        Ok(d)
    }
    /// Single-unit decimal scales are editable. Compound units (feet and inches), fractions and
    /// values cut off to whole units read too, keeping their number format arrays in
    /// [`Scale::formats`] (ISO 32000-2 §12.9.2). Non-rectilinear scales and formats that can't be
    /// shown are refused explicitly; their dictionaries and appearance remain untouched.
    pub fn read(doc: &Document, object: &Object) -> Result<Self> {
        let o = doc.resolve(object);
        let d = o.as_dict().ok_or_else(|| invalid("invalid measure dictionary"))?;
        if d.get(b"Subtype").map(|o| doc.resolve(o)).is_some_and(|o| !matches!(*o, Object::Null) && o.as_name() != Some(b"RL")) {
            return Err(invalid("only rectilinear measurement scales are supported"));
        }
        let format = |key: &[u8]| -> Result<Vec<NumberFormat>> {
            let a = d.get(key).ok_or_else(|| invalid("measurement scale lacks a number format"))?;
            number_format::read(doc, a).map_err(invalid)
        };
        // The unit and factor a number format array converts to first.
        let first = |a: &[NumberFormat]| a.first().map(|f| (f.unit.clone(), f.factor)).ok_or_else(|| invalid("empty number format"));
        let xs = format(b"X")?;
        let (unit, x) = first(&xs)?;
        let ys = if d.contains(b"Y") { Some(format(b"Y")?) } else { None };
        let (y, cyx) = match &ys {
            Some(ys) => {
                let cyx = d.get(b"CYX").and_then(|o| doc.resolve(o).as_f64()).ok_or_else(|| invalid("Y scale requires CYX for lengths and areas"))?;
                (first(ys)?.1 * cyx, cyx)
            }
            None => (x, 1.0),
        };
        let distances = format(b"D")?;
        let (distance_unit, distance_factor) = first(&distances)?;
        if unit != distance_unit {
            return Err(invalid("different coordinate and distance units are not supported yet"));
        }
        let areas = format(b"A")?;
        let (area_unit, area_factor) = first(&areas)?;
        // A decimal mark other than the point is kept with the formats, so readings and angles show it.
        let plain = [&xs, &distances, &areas]
            .into_iter()
            .chain(ys.as_ref())
            .all(|a| number_format::plain_precision(a).is_some() && a.iter().all(|f| f.decimal == "."));
        // The decimals a distance shows: of its only unit, or of its last one when compound.
        let precision = number_format::plain_precision(&distances)
            .or_else(|| {
                distances
                    .last()
                    .filter(|f| f.remainder == number_format::Remainder::Decimal)
                    .and_then(|f| u8::try_from(f.denominator.max(1).ilog10()).ok())
            })
            .unwrap_or(0);
        let formats = (!plain).then_some(Formats { x: xs, y: ys, cyx, distance: distances, area: areas });
        let out = Self { x, y, unit, distance_factor, area_factor, area_unit, precision, ratio: text(doc, d, b"R"), formats };
        out.validate()?;
        Ok(out)
    }
}
/// The unit of the page side of a scale ratio. The PDF keeps scales per user-space unit
/// (ISO 32000-2 §12.9), so a ratio given in one of these is converted to points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageUnit {
    Pt,
    In,
    Mm,
    Cm,
}
impl PageUnit {
    pub const ALL: [Self; 4] = [Self::Pt, Self::In, Self::Mm, Self::Cm];
    pub fn label(self) -> &'static str {
        match self {
            Self::Pt => "pt",
            Self::In => "in",
            Self::Mm => "mm",
            Self::Cm => "cm",
        }
    }
    pub fn from_label(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.label() == s.trim())
    }
    /// Points in one of this unit.
    pub fn points(self) -> f64 {
        match self {
            Self::Pt => 1.0,
            Self::In => 72.0,
            Self::Mm => 72.0 / 25.4,
            Self::Cm => 72.0 / 2.54,
        }
    }
}
/// A side of a scale ratio as people write it: at most six decimals, no trailing zeros.
fn ratio_number(v: f64) -> String {
    let fixed = format!("{v:.6}");
    let short = fixed.trim_end_matches('0').trim_end_matches('.');
    if short == "0" || short.len() > 24 { format!("{v:e}") } else { short.into() }
}
pub(crate) fn check_points(points: &[Point]) -> Result<()> {
    if points.len() > MAX_POINTS || points.iter().flatten().any(|v| !v.is_finite() || v.abs() > MAX_COORD) {
        return Err(invalid("measurement geometry must be finite, within 1e9 user units, and have at most 2048 vertices"));
    }
    Ok(())
}
pub fn distance(a: Point, b: Point) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}
/// Signed perpendicular offset from the segment `a -> b` to `p` in PDF user space, clamped to
/// `±MAX_LEADER_LENGTH`. Positive lies on the left of travel from `a` to `b`, matching PDF's `/LL`
/// entry (ISO 32000-2 Table 178).
pub fn leader_offset(a: Point, b: Point, p: Point) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy);
    if !len.is_finite() || len < 1e-6 {
        return 0.0;
    }
    let off = (p[0] - a[0]) * (-dy / len) + (p[1] - a[1]) * (dx / len);
    if off.is_finite() { off.clamp(-MAX_LEADER_LENGTH, MAX_LEADER_LENGTH) } else { 0.0 }
}
fn pad_caption_rect(v: [f64; 4], label: &str) -> [f64; 4] {
    let width = (label.len() as f64 * 6.0).max(40.0);
    let cx = (v[0] + v[2]) * 0.5;
    [v[0].min(cx - width / 2.0), v[1], v[2].max(cx + width / 2.0), v[3] + 16.0]
}
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reading {
    pub kind: Kind,
    pub value: f64,
    pub unit: String,
    pub label: String,
    pub delta_x: f64,
    pub delta_y: f64,
    pub angle: f64,
    pub length: f64,
    pub area: f64,
    /// The fitted circle of a radius or diameter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub circle: Option<circle::Circle>,
}
/// Live reading allows incomplete paths; adding a saved annotation validates its vertex count.
pub fn reading(kind: Kind, points: &[Point], scale: &Scale) -> Result<Reading> {
    check_points(points)?;
    scale.validate()?;
    if kind == Kind::Angle {
        return angle::reading(points, scale);
    }
    if circle::is_circular(kind) {
        return circle::reading(kind, points, scale);
    }
    let points = if kind == Kind::Area { open_polygon(points) } else { points };
    let mut length = 0.0;
    for w in points.windows(2) {
        if let [a, b] = w {
            length += ((b[0] - a[0]) * scale.x).hypot((b[1] - a[1]) * scale.y);
        }
    }
    if kind == Kind::Area
        && points.len() >= 3
        && let (Some(a), Some(b)) = (points.last(), points.first())
    {
        length += ((b[0] - a[0]) * scale.x).hypot((b[1] - a[1]) * scale.y);
    }
    let area = if points.len() >= 3 {
        let origin = points.first().copied().unwrap_or_default();
        points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .take(points.len())
            .map(|(a, b)| ((a[0] - origin[0]) * (b[1] - origin[1]) - (b[0] - origin[0]) * (a[1] - origin[1])) * 0.5)
            .sum::<f64>()
            .abs()
            * scale.x
            * scale.y
            * scale.area_factor
    } else {
        0.0
    };
    let delta = match (points.first(), points.last()) {
        (Some(a), Some(b)) => [(b[0] - a[0]) * scale.x, (b[1] - a[1]) * scale.y],
        _ => [0.0; 2],
    };
    length *= scale.distance_factor;
    let value = if kind == Kind::Area { area } else { length };
    let unit = if kind == Kind::Area { scale.area_unit.clone() } else { scale.unit.clone() };
    if !value.is_finite() {
        return Err(invalid("measurement overflows its scale"));
    }
    let label = format_value(scale, value, kind == Kind::Area);
    Ok(Reading {
        kind,
        value,
        unit,
        label,
        delta_x: delta[0],
        delta_y: delta[1],
        angle: delta[1].atan2(delta[0]).to_degrees(),
        length,
        area,
        circle: None,
    })
}
/// A value in the scale's distance (or area) format.
fn format_value(scale: &Scale, value: f64, area: bool) -> String {
    match &scale.formats {
        Some(f) => number_format::format(value, if area { &f.area } else { &f.distance }),
        None => {
            let unit = if area { &scale.area_unit } else { &scale.unit };
            format!("{value:.precision$} {unit}", precision = usize::from(scale.precision))
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct NewMeasurement {
    pub page: usize,
    pub kind: Kind,
    pub points: Vec<Point>,
    pub scale: Scale,
    pub style: Style,
    pub label: String,
    pub author: String,
    /// Signed perpendicular leader-line offset (`/LL`) for `Kind::Distance` dimensions.
    /// Zero places the dimension line directly on the measured endpoints.
    pub leader_length: f64,
}
/// An area's vertices without a repeated closing vertex (last == first), which some
/// writers include; the closing edge is implicit.
pub fn open_polygon(points: &[Point]) -> &[Point] {
    match points {
        [first, rest @ .., last] if rest.len() >= 2 && distance(*first, *last) < 1e-6 => points.get(..points.len() - 1).unwrap_or(points),
        _ => points,
    }
}
fn validate_geometry(kind: Kind, points: &[Point]) -> Result<()> {
    if kind == Kind::Angle {
        return angle::validate(points);
    }
    check_points(points)?;
    if circle::is_circular(kind) {
        return circle::fit_or_err(points).map(|_| ());
    }
    let points = if kind == Kind::Area { open_polygon(points) } else { points };
    match kind {
        Kind::Distance if points.len() != 2 => return Err(invalid("distance needs exactly two points")),
        Kind::Perimeter if points.len() < 2 => return Err(invalid("perimeter needs at least two points")),
        Kind::Area if points.len() < 3 => return Err(invalid("area needs at least three points")),
        _ => {}
    }
    if points.windows(2).any(|p| matches!(p, [a, b] if distance(*a, *b) < 1e-6))
        || (kind == Kind::Area && matches!((points.first(), points.last()), (Some(a), Some(b)) if distance(*a, *b) < 1e-6))
    {
        return Err(invalid("adjacent measurement vertices must be distinct"));
    }
    if kind == Kind::Area {
        for (i, (a, b)) in points.iter().zip(points.iter().cycle().skip(1)).take(points.len()).enumerate() {
            for (j, (c, d)) in points.iter().zip(points.iter().cycle().skip(1)).take(points.len()).enumerate().skip(i + 2) {
                if i == 0 && j + 1 == points.len() {
                    continue;
                }
                if snap::intersection(*a, *b, *c, *d).is_some() {
                    return Err(invalid("area boundary must not intersect itself"));
                }
            }
        }
    }
    Ok(())
}
fn text(doc: &Document, d: &Dict, k: &[u8]) -> String {
    d.get(k).and_then(|o| doc.resolve(o).as_string().map(PdfString::to_text)).unwrap_or_default()
}
fn nums(v: impl IntoIterator<Item = f64>) -> Object {
    Object::Array(v.into_iter().map(Object::Real).collect())
}
fn page(doc: &Document, index: usize) -> Result<pdfcraft_model::Page> {
    #[cfg(test)]
    PAGE_LOOKUPS.with(|n| n.set(n.get() + 1));
    pdfcraft_model::pages(doc).get(index).cloned().ok_or_else(|| invalid("measurement page does not exist"))
}
fn annot(doc: &Document, page_index: usize, index: usize) -> Result<(ObjRef, Dict)> {
    let p = page(doc, page_index)?;
    let list = doc.resolve(p.dict.get(b"Annots").ok_or_else(|| invalid("page has no annotations"))?);
    let o = list.as_array().and_then(|a| a.get(index)).ok_or_else(|| invalid("measurement annotation does not exist"))?;
    let r = o.as_ref().ok_or_else(|| invalid("inline measurement annotations cannot be edited yet"))?;
    let o = doc.get(r);
    Ok((r, o.as_dict().cloned().ok_or_else(|| invalid("invalid annotation dictionary"))?))
}
pub fn add(doc: &mut Document, new: &NewMeasurement, meta: &Meta) -> Result<usize> {
    validate_geometry(new.kind, &new.points)?;
    let info = reading(new.kind, &new.points, &new.scale)?;
    if new.kind == Kind::Angle && info.value < angle::MIN_DEGREES {
        return Err(MeasureError::AngleTooSmall { degrees: info.value, min: angle::MIN_DEGREES });
    }
    if info.value <= 0.0 {
        return Err(invalid("measurement must have a positive length or area"));
    }
    if new.label.len() > 512 || new.author.len() > 512 {
        return Err(invalid("measurement label and author must be at most 512 bytes"));
    }
    if new.kind == Kind::Distance && new.leader_length != 0.0 && (!new.leader_length.is_finite() || new.leader_length.abs() > MAX_LEADER_LENGTH) {
        return Err(invalid("leader line offset must be finite and within 14400 points"));
    }
    let shape = match new.kind {
        Kind::Radius | Kind::Diameter => {
            let (from, to) = circle::leader(new.kind, &circle::fit_or_err(&new.points)?);
            Shape::Line { from, to, start: pdfcraft_annot::LineEnding::None, end: pdfcraft_annot::LineEnding::OpenArrow }
        }
        Kind::Distance => Shape::Line {
            from: new.points.first().copied().ok_or_else(|| invalid("missing start"))?,
            to: new.points.last().copied().ok_or_else(|| invalid("missing end"))?,
            start: pdfcraft_annot::LineEnding::None,
            end: pdfcraft_annot::LineEnding::OpenArrow,
        },
        Kind::Perimeter => {
            Shape::PolyLine { vertices: new.points.clone(), start: pdfcraft_annot::LineEnding::None, end: pdfcraft_annot::LineEnding::None }
        }
        Kind::Area => Shape::Polygon { vertices: new.points.clone(), cloud: false },
        Kind::Angle => {
            Shape::PolyLine { vertices: angle::path(&new.points)?, start: pdfcraft_annot::LineEnding::None, end: pdfcraft_annot::LineEnding::None }
        }
    };
    let index = pdfcraft_annot::add_annotation(
        doc,
        &NewAnnotation { page: new.page, shape, style: new.style.clone(), contents: info.label.clone(), author: new.author.clone() },
        meta,
    )?;
    let (r, mut d) = annot(doc, new.page, index)?;
    match new.kind.intent() {
        Some(it) => d.set(b"IT".to_vec(), Object::name(it)),
        None => d.set(angle::KIND_KEY.to_vec(), Object::name(angle::KIND_VALUE)),
    }
    // An angle has no length, so it carries no scale: a reader applying one to its vertices would
    // show a length.
    if new.kind != Kind::Angle {
        d.set(b"Measure".to_vec(), Object::Dict(new.scale.dictionary()?));
    }
    d.set(b"Subj".to_vec(), PdfString::text(new.kind.name()));
    d.set(b"PCMeasureLabel".to_vec(), PdfString::text(&new.label));
    d.set(b"PCMeasureValue".to_vec(), PdfString::text(&info.label));
    if matches!(new.kind, Kind::Distance | Kind::Radius | Kind::Diameter) {
        // A radius points at the rim only; a distance and a diameter at both ends.
        let start = if new.kind == Kind::Radius { "None" } else { "OpenArrow" };
        d.set(b"LE".to_vec(), Object::Array(vec![Object::name(start), Object::name("OpenArrow")]));
        d.set(b"Cap".to_vec(), Object::Bool(true));
        d.set(b"CP".to_vec(), Object::name("Top"));
    }
    if new.kind == Kind::Distance && new.leader_length != 0.0 {
        d.set(b"LL".to_vec(), Object::Real(new.leader_length));
        d.set(b"LLE".to_vec(), Object::Real(DEFAULT_LEADER_EXTENSION));
    }
    if circle::is_circular(new.kind) {
        d.set(b"PCMeasurePoints".to_vec(), circle::points_object(&new.points));
    }
    // Leave room for the readable numeric caption above the geometry.
    // Offset distance dimensions place their caption along the offset line via `line_layout`,
    // whose bounds `set_appearance` already adds to `/Rect`.
    if !(new.kind == Kind::Distance && new.leader_length != 0.0)
        && let Some(rect) = d.get(b"Rect").and_then(Object::as_array)
    {
        let values: Option<Vec<f64>> = rect.iter().map(Object::as_f64).collect();
        if let Some(v) = values.filter(|v| v.len() == 4) {
            d.set(b"Rect".to_vec(), nums(pad_caption_rect([v[0], v[1], v[2], v[3]], &info.label)));
        }
    }
    doc.update_dict(r, |target| *target = d).map_err(|e| invalid(&e.to_string()))?;
    pdfcraft_annot::set_appearance(doc, r)?;
    Ok(index)
}
/// Adjust the leader-line offset (`/LL`) of a saved distance measurement without moving its
/// endpoints (`/L`) or changing its measured length.
pub fn set_leader_length(doc: &mut Document, page_index: usize, index: usize, leader_length: f64) -> Result<()> {
    if !leader_length.is_finite() || leader_length.abs() > MAX_LEADER_LENGTH {
        return Err(invalid("leader line offset must be finite and within 14400 points"));
    }
    let (r, mut d) = annot(doc, page_index, index)?;
    if pdfcraft_annot::is_locked(doc, &d) {
        return Err(invalid("the measurement is locked"));
    }
    if claimed_kind(doc, &d) != Some(Kind::Distance) {
        return Err(invalid("only distance measurements have a dimension line offset"));
    }
    let original = d.clone();
    if leader_length == 0.0 {
        d.remove(b"LL");
        d.remove(b"LLE");
        if let Ok(pts) = vertices(doc, &d, Kind::Distance)
            && let [a, b] = pts.as_slice()
        {
            let w = match d.get(b"BS").and_then(|o| doc.resolve(o).as_dict().cloned()) {
                Some(bs) => bs.get(b"W").and_then(|o| doc.resolve(o).as_f64()),
                None => d.get(b"Border").and_then(|o| doc.resolve(o).as_array().and_then(|b| b.get(2)).and_then(|o| doc.resolve(o).as_f64())),
            }
            .filter(|w| w.is_finite() && *w >= 0.0)
            .unwrap_or(1.0);
            let has_ending = d
                .get(b"LE")
                .and_then(|o| doc.resolve(o).as_array().cloned())
                .is_some_and(|arr| arr.iter().any(|e| doc.resolve(e).as_name().is_some_and(|n| n != b"None")));
            let pad = w / 2.0 + if has_ending { pdfcraft_annot::appearance::arrow_size(w) } else { 0.0 } + 1.0;
            let base = [a[0].min(b[0]) - pad, a[1].min(b[1]) - pad, a[0].max(b[0]) + pad, a[1].max(b[1]) + pad];
            let label = text(doc, &d, b"PCMeasureValue");
            d.set(b"Rect".to_vec(), nums(pad_caption_rect(base, &label)));
        }
    } else {
        d.set(b"LL".to_vec(), Object::Real(leader_length));
        if !d.contains(b"LLE") {
            d.set(b"LLE".to_vec(), Object::Real(DEFAULT_LEADER_EXTENSION));
        }
    }
    doc.update_dict(r, |target| *target = d).map_err(|e| invalid(&e.to_string()))?;
    if let Err(e) = pdfcraft_annot::set_appearance(doc, r) {
        let _ = doc.update_dict(r, |target| *target = original);
        return Err(e.into());
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Measurement {
    pub page: usize,
    pub index: usize,
    pub id: String,
    pub author: String,
    pub label: String,
    pub points: Vec<Point>,
    pub scale: Scale,
    pub reading: Reading,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub leader_length: f64,
}
/// A measurement annotation that couldn't be read (unsupported scale format, invalid
/// geometry). Its PDF data is left untouched.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Unsupported {
    pub page: usize,
    pub index: usize,
    pub reason: String,
}
/// Saved measurements plus the ones that were skipped.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Listing {
    pub measurements: Vec<Measurement>,
    pub unsupported: Vec<Unsupported>,
    /// The annotation or retained-size limit stopped enumeration early.
    pub truncated: bool,
}
const MAX_ANNOTATIONS: usize = 100_000;
/// Work one listing does in all, counted in vertex pairs compared for self-intersection and in
/// points passed over by circle fits: an area's boundary check is quadratic in its vertices, a fit
/// makes many passes, and many annotations (or many sharing one indirect array) must not multiply
/// that into a stall.
const MAX_LISTED_WORK: usize = 50_000_000;
/// Scales already read by one listing, by the indirect `/Measure` object: one scale shared by
/// many annotations is read (and its ratio decoded) once, failures included.
type Scales = std::collections::HashMap<ObjRef, std::result::Result<Scale, String>>;
/// Points and text one listing keeps, as counted by [`retained`]: about a thousand
/// measurements of [`MAX_POINTS`] points each.
const MAX_LISTED_BYTES: usize = 32 << 20;
/// The bytes a listed measurement keeps in points and text.
fn retained(m: &Measurement) -> usize {
    let s = &m.scale;
    [m.id.len(), m.author.len(), m.label.len(), s.unit.len(), s.area_unit.len(), s.ratio.len(), s.formats.as_ref().map_or(0, Formats::held_bytes)]
        .into_iter()
        .fold(m.points.len().saturating_mul(std::mem::size_of::<Point>()), usize::saturating_add)
}
/// The scale a measurement annotation reads with, through the listing's cache: a scale given by
/// reference is read once, and its error kept, however many annotations name it.
fn scale_of(doc: &Document, d: &Dict, scales: &mut Scales) -> Result<Scale> {
    let measure = d.get(b"Measure").ok_or_else(|| invalid("measurement has no scale"))?;
    match measure.as_ref() {
        Some(r) => scales.entry(r).or_insert_with(|| Scale::read(doc, measure).map_err(|e| e.to_string())).clone().map_err(|e| invalid(&e)),
        None => Scale::read(doc, measure),
    }
}

/// Where a saved measurement keeps the points it measures.
fn vertex_key(kind: Kind) -> &'static [u8] {
    match kind {
        Kind::Distance => b"L",
        Kind::Radius | Kind::Diameter => b"PCMeasurePoints",
        Kind::Perimeter | Kind::Area | Kind::Angle => b"Vertices",
    }
}
fn read_measurement(
    doc: &Document,
    d: &Dict,
    kind: Kind,
    (page, p): (usize, &pdfcraft_model::Page),
    index: usize,
    scales: &mut Scales,
) -> Result<Measurement> {
    // An angle saved without `/Measure` takes its decimal mark from the scale in force at its first
    // point when it is read, which a viewport added since can change.
    let saved = if kind == Kind::Angle && !d.contains(b"Measure") { None } else { Some(scale_of(doc, d, scales)?) };
    let points = vertices(doc, d, kind)?;
    let scale = match saved {
        Some(scale) => scale,
        None => points.first().and_then(|at| scale_on(doc, p, *at, 1.0 / 72.0, "in").ok()).unwrap_or_default(),
    };
    let reading = reading(kind, &points, &scale)?;
    let leader_length = if kind == Kind::Distance {
        d.get(b"LL").and_then(|o| doc.resolve(o).as_f64()).filter(|v| v.is_finite()).map_or(0.0, |v| v.clamp(-MAX_LEADER_LENGTH, MAX_LEADER_LENGTH))
    } else {
        0.0
    };
    Ok(Measurement {
        page,
        index,
        id: text(doc, d, b"NM"),
        author: text(doc, d, b"T"),
        label: text(doc, d, b"PCMeasureLabel"),
        points,
        scale,
        reading,
        leader_length,
    })
}
/// A saved measurement's points, checked: a line's `/L` ends, a path's `/Vertices`, the points a
/// circle was fitted to, or an angle's arm, apex and arm.
fn vertices(doc: &Document, d: &Dict, kind: Kind) -> Result<Vec<Point>> {
    let o = doc.resolve(d.get(vertex_key(kind)).ok_or_else(|| invalid("measurement has no vertices"))?);
    let a = o.as_array().ok_or_else(|| invalid("invalid measurement vertices"))?;
    if a.len() % 2 != 0 || a.len() > MAX_POINTS * 2 {
        return Err(invalid("invalid measurement vertex count"));
    }
    let v: Vec<f64> = a.iter().map(|n| doc.resolve(n).as_f64().ok_or_else(|| invalid("invalid vertex"))).collect::<Result<_>>()?;
    let mut points: Vec<Point> = v.as_chunks::<2>().0.to_vec();
    // A saved angle's first three vertices are the measured points; the rest draw its arc.
    if kind == Kind::Angle {
        points.truncate(3);
    }
    validate_geometry(kind, &points)?;
    Ok(points)
}
/// A saved measurement's kind as its keys claim it, or `None` for any other annotation: a line
/// dimension whose subject names a radius or diameter is taken at its word, without fitting its
/// points. [`saved_kind`] checks the claim.
pub(crate) fn claimed_kind(doc: &Document, d: &Dict) -> Option<Kind> {
    let it = d.get(b"IT").map(|o| doc.resolve(o));
    match it.as_deref().and_then(Object::as_name) {
        Some(b"LineDimension") => {
            let subject = d.get(b"Subj").and_then(|o| doc.resolve(o).as_string().map(|s| s.to_text()));
            Some(subject.and_then(|s| Kind::from_name(&s)).filter(|k| circle::is_circular(*k)).unwrap_or(Kind::Distance))
        }
        Some(b"PolyLineDimension") => Some(Kind::Perimeter),
        Some(b"PolygonDimension") => Some(Kind::Area),
        _ if d.get(angle::KIND_KEY).map(|o| doc.resolve(o)).as_deref().and_then(Object::as_name) == Some(angle::KIND_VALUE.as_bytes()) => {
            Some(Kind::Angle)
        }
        _ => None,
    }
}
/// A saved measurement's kind, or `None` for any other annotation: a line dimension is a radius
/// or diameter only while its fitted points still put its leader where it is, and otherwise a
/// distance. The fit is charged to `work` first; `None` too once `work` would pass `limit`.
pub(crate) fn saved_kind(doc: &Document, d: &Dict, fits: &mut circle::Fits, work: &mut usize, limit: usize) -> Option<Kind> {
    let kind = claimed_kind(doc, d)?;
    if !circle::is_circular(kind) {
        return Some(kind);
    }
    let fitted = circle::saved_kind(doc, d, fits, work, limit);
    (*work <= limit).then(|| fitted.unwrap_or(Kind::Distance))
}
/// The work reading `d` as a measurement does, charged before it runs: an area's boundary check
/// compares every pair of edges; a radius or diameter fits its points twice (checking, then
/// measuring); an angle without `/Measure` looks up its scale among the page's viewports; other
/// kinds read their vertices once.
pub(crate) fn geometry_work(doc: &Document, d: &Dict, kind: Kind) -> usize {
    let vertices = d.get(vertex_key(kind)).map(|v| doc.resolve(v));
    let n = vertices.as_deref().and_then(Object::as_array).map_or(0, |a| a.len() / 2).min(MAX_POINTS);
    match kind {
        Kind::Area => n.saturating_mul(n),
        Kind::Radius | Kind::Diameter => circle::fit_work(n.max(1)).saturating_mul(2),
        Kind::Angle if !d.contains(b"Measure") => n.max(1).saturating_add(MAX_VIEWPORTS),
        _ => n.max(1),
    }
}
/// Every measurement annotation. One that can't be read is reported in `unsupported`
/// rather than failing the whole list.
pub fn list(doc: &Document) -> Listing {
    let mut out = Listing::default();
    let mut count = 0usize;
    let mut kept = 0usize;
    let mut work = 0usize;
    let mut seen = std::collections::HashSet::new();
    let mut scales = Scales::new();
    let mut fits = circle::Fits::new();
    for (page, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        let Some(o) = p.dict.get(b"Annots") else { continue };
        let o = doc.resolve(o);
        let Some(arr) = o.as_array() else { continue };
        for (index, a) in arr.iter().enumerate() {
            count = count.saturating_add(1);
            if count > MAX_ANNOTATIONS {
                out.truncated = true;
                return out;
            }
            // One annotation object under several entries or pages is one measurement.
            if let Some(r) = a.as_ref()
                && !seen.insert(r)
            {
                continue;
            }
            let o = doc.resolve(a);
            let Some(d) = o.as_dict() else { continue };
            let Some(kind) = saved_kind(doc, d, &mut fits, &mut work, MAX_LISTED_WORK) else {
                if work > MAX_LISTED_WORK {
                    out.truncated = true;
                    return out;
                }
                continue;
            };
            // An area's boundary check compares every pair of edges: charge it before reading the
            // vertices, so a listing stops at its work bound rather than at a stall. The scale is
            // resolved first, as `read_measurement` reads it: one that is rejected reads nothing at
            // all, so it must not spend the work that later, valid measurements need.
            if kind == Kind::Area
                && let Err(e) = scale_of(doc, d, &mut scales)
            {
                out.unsupported.push(Unsupported { page, index, reason: e.to_string() });
                continue;
            }
            work = work.saturating_add(geometry_work(doc, d, kind));
            if work > MAX_LISTED_WORK {
                out.truncated = true;
                return out;
            }
            match read_measurement(doc, d, kind, (page, p), index, &mut scales) {
                Ok(m) => {
                    kept = kept.saturating_add(retained(&m));
                    if kept > MAX_LISTED_BYTES {
                        out.truncated = true;
                        return out;
                    }
                    out.measurements.push(m);
                }
                Err(e) => out.unsupported.push(Unsupported { page, index, reason: e.to_string() }),
            }
        }
    }
    out
}
/// Most viewports [`set_scale`] gives a page, and most [`scale_at`] reads.
const MAX_VIEWPORTS: usize = 1024;

#[cfg(test)]
thread_local! {
    /// Numbers read from viewport `/BBox` arrays.
    pub(crate) static VIEWPORT_NUMBERS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Page trees walked to find one page.
    pub(crate) static PAGE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Last containing viewport wins, using the first point of the measurement (ISO 32000-2 §12.9).
/// Outside every viewport the page measures true size in inches.
pub fn scale_at(doc: &Document, page_index: usize, at: Point) -> Result<Scale> {
    scale_at_or(doc, page_index, at, 1.0 / 72.0, "in")
}
/// [`scale_at`], but outside every viewport the page measures true size in `unit`, of which there
/// are `per_point` in a PDF point (25.4 / 72 for millimetres).
pub fn scale_at_or(doc: &Document, page_index: usize, at: Point, per_point: f64, unit: &str) -> Result<Scale> {
    check_points(&[at])?;
    scale_on(doc, &page(doc, page_index)?, at, per_point, unit)
}
/// [`scale_at_or`] on a page already found, so a listing walks the page tree once.
fn scale_on(doc: &Document, p: &pdfcraft_model::Page, at: Point, per_point: f64, unit: &str) -> Result<Scale> {
    if let Some(o) = p.dict.get(b"VP") {
        let o = doc.resolve(o);
        let arr = o.as_array().ok_or_else(|| invalid("invalid page viewports"))?;
        // The last viewports win; a page holds at most MAX_VIEWPORTS of its own.
        for viewport in arr.iter().rev().take(MAX_VIEWPORTS) {
            let o = doc.resolve(viewport);
            let Some(d) = o.as_dict() else { continue };
            if let Some(bbox) = d.get(b"BBox") {
                let o = doc.resolve(bbox);
                let b: Option<Vec<f64>> = o.as_array().filter(|a| a.len() == 4).and_then(|a| {
                    #[cfg(test)]
                    VIEWPORT_NUMBERS_READ.with(|n| n.set(n.get() + a.len()));
                    a.iter().map(|v| doc.resolve(v).as_f64()).collect()
                });
                if let Some(b) = b.filter(|b| b.len() == 4 && b.iter().all(|v| v.is_finite()))
                    && at[0] >= b[0].min(b[2])
                    && at[0] <= b[0].max(b[2])
                    && at[1] >= b[1].min(b[3])
                    && at[1] <= b[1].max(b[3])
                {
                    return Scale::read(doc, d.get(b"Measure").ok_or_else(|| invalid("viewport has no measurement scale"))?);
                }
            }
        }
    }
    Scale::new(p.user_unit(doc) * per_point, unit, 2)?.worded_per_point(per_point)
}
/// Add a named rectangular viewport. Existing viewports are preserved in drawing order.
pub fn set_scale(doc: &mut Document, page_index: usize, bbox: [f64; 4], name: &str, scale: &Scale) -> Result<()> {
    check_points(&[[bbox[0], bbox[1]], [bbox[2], bbox[3]]])?;
    if bbox[2] <= bbox[0] || bbox[3] <= bbox[1] || name.len() > 256 {
        return Err(invalid("viewport needs a positive rectangle and a name of at most 256 bytes"));
    }
    let p = page(doc, page_index)?;
    let vp = p.dict.get(b"VP");
    let mut list = match vp {
        Some(o) => doc.resolve(o).as_array().cloned().ok_or_else(|| invalid("invalid page viewports"))?,
        None => Vec::new(),
    };
    if list.len() >= MAX_VIEWPORTS {
        return Err(invalid("page has too many measurement viewports"));
    }
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Viewport"));
    d.set(b"BBox".to_vec(), nums(bbox));
    d.set(b"Name".to_vec(), PdfString::text(name));
    d.set(b"Measure".to_vec(), Object::Dict(scale.dictionary()?));
    list.push(Object::Dict(d));
    // An indirect /VP array stays indirect (it may be shared); otherwise the page holds it.
    match vp.and_then(Object::as_ref) {
        Some(r) => doc.set(r, Object::Array(list)),
        None => doc.update_dict(p.obj, |d| d.set(b"VP".to_vec(), Object::Array(list))).map_err(|e| invalid(&e.to_string()))?,
    }
    Ok(())
}
pub fn csv(measurements: &[Measurement]) -> String {
    // Prefix spreadsheet formula triggers; quoting alone does not prevent evaluation.
    let field = |s: &str| {
        let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) || s.starts_with(['\t', '\r']) { "'" } else { "" };
        format!("\"{prefix}{}\"", s.replace('"', "\"\""))
    };
    let mut out = "Page,Index,Type,Value,Unit,Label,Author,Scale\r\n".to_string();
    for m in measurements {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\r\n",
            m.page.saturating_add(1),
            m.index.saturating_add(1),
            m.reading.kind.name(),
            m.reading.value,
            field(&m.reading.unit),
            field(&m.label),
            field(&m.author),
            field(&m.scale.ratio)
        ));
    }
    out
}

#[cfg(test)]
mod tests;

/// Display points (top-left, y down, after Rotate/UserUnit) to PDF user space.
pub fn view_to_user(doc: &Document, page_index: usize, at: Point) -> Result<Point> {
    check_points(&[at])?;
    let page = page(doc, page_index)?;
    let (_, height) = page.display_size(doc);
    let m = pdfcraft_content::Matrix(page.view_matrix(doc));
    let (x, y) = m.apply(at[0], height - at[1]);
    check_points(&[[x, y]])?;
    Ok([x, y])
}
pub fn user_to_view(doc: &Document, page_index: usize, at: Point) -> Result<Point> {
    check_points(&[at])?;
    let page = page(doc, page_index)?;
    let (_, height) = page.display_size(doc);
    let m = pdfcraft_content::Matrix(page.view_matrix(doc)).invert().ok_or_else(|| invalid("invalid page transform"))?;
    let (x, y) = m.apply(at[0], at[1]);
    Ok([x, height - y])
}
