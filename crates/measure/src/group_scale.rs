// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer).
// Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.
//! A measurement group's scale and number format, and re-measuring its members with them.
//!
//! Stored on the group's entry in the measurement record (see [`crate::groups`]) with the shared
//! dimension-record keys: `/Scale` is `/never`, `/one` (true size) or `/calibrated` with
//! `/ScaleValue`, real units per point of paper; `/Unit` is one of the [`Unit`] tokens; `/Frac` is
//! `/decimal` with `/Places`, or `/fraction` with `/Denom` and `/Reduce`; `/DecimalMarker /comma`
//! writes a decimal comma. A group whose scale was never set leaves each member's own `/Measure`
//! alone. A set scale is written to each member as a standard rectilinear `/Measure`
//! (ISO 32000-2 §12.9), so other readers show the same value.
use super::number_format::{Formats, NumberFormat, Remainder};
use super::{Kind, MeasureError, Point, Result, Scale, circle, invalid, nums, reading, vertices};
use pdfcraft_annot::Meta;
use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString};
use serde::Serialize;

/// Most decimal places a group shows: what a number format dictionary can say (§12.9.2).
pub const MAX_PLACES: u8 = 6;
/// Largest fraction denominator a group shows, as for an imported number format.
pub const MAX_DENOMINATOR: u32 = 1 << 16;

/// A group's display unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Unit {
    #[serde(rename = "mm")]
    Millimetre,
    #[serde(rename = "cm")]
    Centimetre,
    #[serde(rename = "m")]
    Metre,
    #[serde(rename = "km")]
    Kilometre,
    #[serde(rename = "in")]
    Inch,
    #[serde(rename = "ft")]
    Foot,
    /// Feet and inches: whole feet, then inches.
    #[serde(rename = "ft-in")]
    FeetInches,
    #[serde(rename = "yd")]
    Yard,
    #[serde(rename = "mi")]
    Mile,
}

impl Unit {
    pub const ALL: [Self; 9] =
        [Self::Millimetre, Self::Centimetre, Self::Metre, Self::Kilometre, Self::Inch, Self::Foot, Self::FeetInches, Self::Yard, Self::Mile];
    /// The token stored in the record and taken by the automation tools.
    pub fn token(self) -> &'static str {
        match self {
            Self::Millimetre => "mm",
            Self::Centimetre => "cm",
            Self::Metre => "m",
            Self::Kilometre => "km",
            Self::Inch => "in",
            Self::Foot => "ft",
            Self::FeetInches => "ft-in",
            Self::Yard => "yd",
            Self::Mile => "mi",
        }
    }
    pub fn from_token(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.token() == s.trim())
    }
    /// The label shown after a value; feet and inches show their feet as `ft`.
    pub fn label(self) -> &'static str {
        match self {
            Self::FeetInches => "ft",
            u => u.token(),
        }
    }
    /// This unit in one point (1/72 in, the international inch of 25.4 mm): the true-size scale.
    pub fn per_point(self) -> f64 {
        let inch = 1.0 / 72.0;
        match self {
            Self::Millimetre => inch * 25.4,
            Self::Centimetre => inch * 2.54,
            Self::Metre => inch * 0.0254,
            Self::Kilometre => inch * 0.0254 / 1000.0,
            Self::Inch => inch,
            Self::Foot | Self::FeetInches => inch / 12.0,
            Self::Yard => inch / 36.0,
            Self::Mile => inch / 63_360.0,
        }
    }
    /// The format a group gets when it changes to this unit: more decimals for larger units, so
    /// the step on paper stays small; feet and inches in eighths.
    fn default_fraction(self) -> Fraction {
        match self {
            Self::Metre | Self::Yard => Fraction::Decimal { places: 3 },
            Self::Kilometre | Self::Mile => Fraction::Decimal { places: 4 },
            Self::FeetInches => Fraction::Fraction { denominator: 8, reduce: true },
            _ => Fraction::Decimal { places: 2 },
        }
    }
}

/// Whether a group has a scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum ScaleState {
    /// Never set: members keep their own scales.
    Never,
    /// True size: a point on paper is a point in the real world.
    One,
    /// `per_point` of the group's unit in one point on paper.
    Calibrated { per_point: f64 },
}

/// How the part below a whole unit shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Fraction {
    Decimal {
        places: u8,
    },
    /// In `denominator`ths, in lowest terms when `reduce`.
    Fraction {
        denominator: u32,
        reduce: bool,
    },
}

/// A group's scale and number format.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct GroupScale {
    pub state: ScaleState,
    pub unit: Unit,
    pub fraction: Fraction,
    /// A decimal comma, with a space between thousands.
    pub comma: bool,
}

impl Default for GroupScale {
    fn default() -> Self {
        Self { state: ScaleState::Never, unit: Unit::Millimetre, fraction: Fraction::Decimal { places: 2 }, comma: false }
    }
}

impl GroupScale {
    /// The scale stored on a group's record entry. Absent keys take the defaults a new group is
    /// written with; `None` when a key is there but can't be read, so nothing is re-measured with
    /// a guess.
    pub fn read(doc: &Document, d: &Dict) -> Option<Self> {
        let get = |k: &[u8]| d.get(k).map(|v| doc.resolve(v));
        // An absent setting takes its default; one that is there but of the wrong type is unreadable.
        let name = |k: &[u8]| get(k).map_or(Some(None), |v| v.as_name().map(|n| Some(n.to_vec())));
        let int = |k: &[u8], default: i64| get(k).map_or(Some(default), |v| v.as_int());
        let mut out = Self::default();
        if let Some(u) = get(b"Unit") {
            out.unit = Unit::from_token(&u.as_string()?.to_text())?;
        }
        out.state = match name(b"Scale")?.as_deref() {
            None | Some(b"never") => ScaleState::Never,
            Some(b"one") => ScaleState::One,
            Some(b"calibrated") => ScaleState::Calibrated { per_point: get(b"ScaleValue")?.as_f64().filter(|v| usable(*v))? },
            Some(_) => return None,
        };
        out.fraction = match name(b"Frac")?.as_deref() {
            None | Some(b"decimal") => Fraction::Decimal { places: u8::try_from(int(b"Places", 2)?).ok().filter(|p| *p <= MAX_PLACES)? },
            Some(b"fraction") => {
                let denominator = u32::try_from(int(b"Denom", 16)?).ok().filter(|v| (1..=MAX_DENOMINATOR).contains(v))?;
                Fraction::Fraction { denominator, reduce: matches!(get(b"Reduce").as_deref(), Some(Object::Bool(true))) }
            }
            Some(_) => return None,
        };
        out.comma = name(b"DecimalMarker")?.as_deref() == Some(b"comma");
        Some(out)
    }

    /// Write this scale onto a group's record entry, removing the keys the other states use.
    pub(crate) fn write(&self, d: &mut Dict) {
        let state = match self.state {
            ScaleState::Never => "never",
            ScaleState::One => "one",
            ScaleState::Calibrated { .. } => "calibrated",
        };
        d.set(b"Scale".to_vec(), Object::name(state));
        match self.state {
            ScaleState::Calibrated { per_point } => d.set(b"ScaleValue".to_vec(), Object::Real(per_point)),
            _ => {
                d.remove(b"ScaleValue");
            }
        }
        d.set(b"Unit".to_vec(), Object::String(PdfString::text(self.unit.token())));
        match self.fraction {
            Fraction::Decimal { places } => {
                d.set(b"Frac".to_vec(), Object::name("decimal"));
                d.set(b"Places".to_vec(), Object::Int(i64::from(places)));
                d.remove(b"Denom");
                d.remove(b"Reduce");
            }
            Fraction::Fraction { denominator, reduce } => {
                d.set(b"Frac".to_vec(), Object::name("fraction"));
                d.set(b"Denom".to_vec(), Object::Int(i64::from(denominator)));
                d.set(b"Reduce".to_vec(), Object::Bool(reduce));
                d.remove(b"Places");
            }
        }
        if self.comma {
            d.set(b"DecimalMarker".to_vec(), Object::name("comma"));
        } else {
            d.remove(b"DecimalMarker");
        }
    }

    pub fn validate(&self) -> Result<()> {
        if let ScaleState::Calibrated { per_point } = self.state
            && !usable(per_point)
        {
            return Err(invalid("a group's scale must be finite and between 1e-12 and 1e12 units per point"));
        }
        match self.fraction {
            Fraction::Decimal { places } if places > MAX_PLACES => Err(invalid("a group shows at most 6 decimal places")),
            Fraction::Fraction { denominator, .. } if !(1..=MAX_DENOMINATOR).contains(&denominator) => {
                Err(invalid("a fraction denominator must be between 1 and 65536"))
            }
            _ => Ok(()),
        }
    }

    /// The same group shown in `unit`: a calibrated scale is converted so every member keeps its
    /// real length; a fraction is kept for inches and feet-and-inches, otherwise the unit's own
    /// format is used.
    pub fn with_unit(self, unit: Unit) -> Self {
        let state = match self.state {
            ScaleState::Calibrated { per_point } => ScaleState::Calibrated { per_point: per_point * unit.per_point() / self.unit.per_point() },
            s => s,
        };
        let fraction = match self.fraction {
            kept @ Fraction::Fraction { .. } if matches!(unit, Unit::Inch | Unit::FeetInches) => kept,
            _ => unit.default_fraction(),
        };
        Self { state, unit, fraction, comma: self.comma }
    }

    /// The real units in one point on paper, or `None` when the scale was never set.
    pub fn per_point(&self) -> Option<f64> {
        match self.state {
            ScaleState::Never => None,
            ScaleState::One => Some(self.unit.per_point()),
            ScaleState::Calibrated { per_point } => Some(per_point),
        }
    }

    /// The measurement scale members on a page with `/UserUnit` `user_unit` are measured with,
    /// or `None` when the group has none.
    pub fn scale(&self, user_unit: f64) -> Result<Option<Scale>> {
        self.validate()?;
        let Some(per_point) = self.per_point() else { return Ok(None) };
        let x = per_point * user_unit;
        let label = self.unit.label();
        let area_unit = format!("{label}\u{b2}");
        let places = match self.fraction {
            Fraction::Decimal { places } => places,
            Fraction::Fraction { .. } => 0,
        };
        let plain = !self.comma && matches!(self.fraction, Fraction::Decimal { .. });
        let formats = (!plain).then(|| {
            let distance = self.distance_formats();
            let area_places = if let Fraction::Decimal { places } = self.fraction { places } else { 2 };
            let area = vec![self.element(&area_unit, 1.0, Remainder::Decimal, 10_i64.pow(u32::from(area_places)), false)];
            Formats { x: distance.clone(), y: None, cyx: 1.0, distance, area }
        });
        let out = Scale {
            x,
            y: x,
            unit: label.into(),
            distance_factor: 1.0,
            area_factor: 1.0,
            area_unit,
            precision: places,
            ratio: format!("1 pt = {per_point} {label}"),
            formats,
        };
        out.validate()?;
        Ok(Some(out))
    }

    /// The distance number format array; its first factor is replaced when it is written.
    fn distance_formats(&self) -> Vec<NumberFormat> {
        let label = self.unit.label();
        match (self.unit, self.fraction) {
            (Unit::FeetInches, Fraction::Fraction { denominator, reduce }) => vec![
                self.element(label, 1.0, Remainder::Decimal, 1, false),
                self.element("in", 12.0, Remainder::Fraction, i64::from(denominator), !reduce),
            ],
            (_, Fraction::Fraction { denominator, reduce }) => vec![self.element(label, 1.0, Remainder::Fraction, i64::from(denominator), !reduce)],
            (_, Fraction::Decimal { places }) => vec![self.element(label, 1.0, Remainder::Decimal, 10_i64.pow(u32::from(places)), false)],
        }
    }

    fn element(&self, unit: &str, factor: f64, remainder: Remainder, denominator: i64, exact: bool) -> NumberFormat {
        NumberFormat {
            unit: unit.into(),
            factor,
            remainder,
            denominator,
            exact,
            thousands: if self.comma { " ".into() } else { String::new() },
            decimal: if self.comma { ",".into() } else { ".".into() },
            before: " ".into(),
            after: " ".into(),
            prefix: false,
        }
    }
}

fn usable(v: f64) -> bool {
    v.is_finite() && (1e-12..=1e12).contains(&v)
}

/// How a group's scale is entered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScaleEntry {
    /// The line from `from` to `to`, in the user space of page `page` (0-based), is `length`
    /// `unit` long.
    Length { page: usize, from: Point, to: Point, length: f64, unit: Unit },
    /// `paper` on paper is `real` in the world, both in `unit`: 1:100 is `paper` 1, `real` 100.
    Ratio { paper: f64, real: f64, unit: Unit },
}

/// The scale an entry sets, before it is set.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preview {
    /// `unit` in one point on paper.
    pub per_point: f64,
    pub unit: Unit,
    /// The entry as a ratio: "25 ft = 42.3 pt", or "1:100".
    pub label: String,
}

/// The scale `entry` sets. `user_unit` is the `/UserUnit` of a length's page. A length goes
/// through [`Scale::calibrate`], so it is checked as a calibration is.
pub fn preview(entry: ScaleEntry, user_unit: f64) -> Result<Preview> {
    let (per_point, unit, label) = match entry {
        ScaleEntry::Length { from, to, length, unit, .. } => {
            let per_user_unit = Scale::calibrate(from, to, length, unit.label(), 2)?.x;
            let drawn = super::distance(from, to) * user_unit;
            (per_user_unit / user_unit, unit, format!("{} {} = {} pt", trimmed(length), unit.label(), trimmed(drawn)))
        }
        ScaleEntry::Ratio { paper, real, unit } => {
            if !paper.is_finite() || paper <= 0.0 || !real.is_finite() || real <= 0.0 {
                return Err(invalid("both sides of a scale ratio must be finite and positive"));
            }
            (real / paper * unit.per_point(), unit, format!("{}:{}", trimmed(paper), trimmed(real)))
        }
    };
    if !usable(per_point) {
        return Err(invalid("scale factors must be finite and between 1e-12 and 1e12"));
    }
    Ok(Preview { per_point, unit, label })
}

/// A whole number without decimals, otherwise two.
fn trimmed(v: f64) -> String {
    if v.fract().abs() < 1e-9 { format!("{v:.0}") } else { format!("{v:.2}") }
}

/// An upper bound on the work [`redrawable`] and then [`remeasure`] do on `r`, charged before they
/// run (see [`crate::geometry_work`]). It over-charges rather than matching the work done: a radius
/// or diameter is charged a second fit for telling it from a distance. An angle is never measured
/// with a group's scale, so it costs one check.
pub(crate) fn redraw_work(doc: &Document, r: ObjRef) -> usize {
    let o = doc.get(r);
    let Some(d) = o.as_dict().filter(|d| d.contains(b"PCMeasureValue")) else { return 1 };
    match crate::claimed_kind(doc, d) {
        None | Some(Kind::Angle) => 1,
        Some(k) => super::geometry_work(doc, d, k).saturating_mul(if circle::is_circular(k) { 2 } else { 1 }),
    }
}

#[cfg(test)]
thread_local! {
    /// How many times [`redrawable`] has checked a member's geometry on this thread.
    pub(crate) static CHECKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What a group's scale does to a member.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Member {
    /// PdfCraft drew it and draws it again with the scale, from this kind and these points.
    Redraw(Kind, Vec<Point>),
    /// Another application's measurement, or one whose geometry can't be read: it keeps its own
    /// scale, value and appearance.
    Kept,
    /// An angle: it has no length, so a scale doesn't change it.
    Unscaled,
}

/// What a group's scale does to `r`. Radius and diameter are lengths and are measured again; an
/// angle is left as it is.
pub(crate) fn redrawable(doc: &Document, r: ObjRef) -> Member {
    #[cfg(test)]
    CHECKED.with(|c| c.set(c.get().saturating_add(1)));
    let o = doc.get(r);
    let Some(d) = o.as_dict() else { return Member::Kept };
    match crate::claimed_kind(doc, d) {
        Some(Kind::Angle) => return Member::Unscaled,
        Some(_) if d.contains(b"PCMeasureValue") => {}
        _ => return Member::Kept,
    }
    // Unbounded here is safe only because every caller charges [`redraw_work`] for `r` first.
    let kind = crate::saved_kind(doc, d, &mut circle::Fits::new(), &mut 0, usize::MAX);
    kind.and_then(|kind| Some(Member::Redraw(kind, vertices(doc, d, kind).ok()?))).unwrap_or(Member::Kept)
}

/// The annotation flag that forbids changing or deleting an annotation (ISO 32000-2 §12.5.3).
const FLAG_LOCKED: i64 = 1 << 7;

/// What [`remeasure`] did with a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Remeasured {
    Done,
    /// Locked: nothing was changed, and the caller refuses the edit.
    Locked,
}

/// Measure `r`, of `kind` with `points` as [`redrawable`] read them, again with `scale`: its
/// `/Measure`, its value, its `/Contents` when that was the value, and its appearance. Changes
/// nothing when it is locked.
pub(crate) fn remeasure(doc: &mut Document, r: ObjRef, (kind, points): (Kind, &[Point]), scale: &Scale, meta: &Meta) -> Result<Remeasured> {
    let o = doc.get(r);
    let Some(mut d) = o.as_dict().cloned() else { return Err(invalid("the measurement is no longer there")) };
    let flags = d.get(b"F").and_then(|f| doc.resolve(f).as_int()).unwrap_or(0);
    if flags & FLAG_LOCKED != 0 {
        return Ok(Remeasured::Locked);
    }
    let label = reading(kind, points, scale)?.label;
    let old = d.get(b"PCMeasureValue").map(|v| doc.resolve(v));
    let contents = d.get(b"Contents").map(|v| doc.resolve(v));
    let empty = contents.as_deref().and_then(Object::as_string).is_some_and(|s| s.to_text().is_empty());
    if contents.is_none() || empty || contents == old {
        d.set(b"Contents".to_vec(), PdfString::text(&label));
    }
    d.set(b"Measure".to_vec(), Object::Dict(scale.dictionary()?));
    d.set(b"PCMeasureValue".to_vec(), PdfString::text(&label));
    if let Some(date) = &meta.date {
        d.set(b"M".to_vec(), PdfString::text(date));
    }
    widen_for(doc, &mut d, &label);
    doc.update_dict(r, |target| *target = d).map_err(|e| invalid(&e.to_string()))?;
    pdfcraft_annot::set_appearance(doc, r).map_err(MeasureError::from)?;
    Ok(Remeasured::Done)
}

/// Widen `/Rect` so a longer value still fits above the geometry, as [`crate::add`] sizes it.
fn widen_for(doc: &Document, d: &mut Dict, label: &str) {
    let rect = d.get(b"Rect").map(|r| doc.resolve(r));
    let Some(v) = rect.as_deref().and_then(Object::as_array).and_then(|r| r.iter().map(|n| doc.resolve(n).as_f64()).collect::<Option<Vec<f64>>>())
    else {
        return;
    };
    let [x0, y0, x1, y1] = v.as_slice() else { return };
    let width = (label.chars().count() as f64 * 6.0).max(40.0);
    let cx = (x0 + x1) * 0.5;
    d.set(b"Rect".to_vec(), nums([x0.min(cx - width / 2.0), *y0, x1.max(cx + width / 2.0), *y1]));
}

#[cfg(test)]
#[path = "group_scale_tests.rs"]
mod tests;
