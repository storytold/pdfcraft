//! Geospatial registration of page viewports: where a point on a map page is on the Earth.
//!
//! ISO 32000-2 §12.9 defines a geospatial measure dictionary (`/Subtype /GEO`) that a viewport
//! carries. It pairs points in the viewport's unit square (`/LPTS`) with points in the coordinate
//! system that `/GCS` names, by EPSG code or well-known text (WKT). Only the area inside `/Bounds`
//! is registered.
//!
//! What is read is a subset of the standard, shaped by the files map producers write: `/GPTS` is
//! always read as latitudes and longitudes, also for a projected system (where the standard has
//! eastings and northings); a missing `/LPTS`, which the standard's errata require, defaults to
//! `/Bounds`; and a `/GCS` must give an EPSG code or WKT.
//!
//! A projected coordinate system is handled as the model intends: the control points are projected,
//! page space is fitted to the projected plane, and a page point is fitted and then unprojected.
//! Transverse Mercator (UTM and its national variants), Lambert Conformal Conic (one or two standard
//! parallels) and Web Mercator are implemented from their published formulas. For a geographic
//! system page space is fitted to latitude and longitude directly. For any other projection the
//! latitudes and longitudes are fitted directly too, and the result is marked approximate.
//!
//! Every input is untrusted: arrays, text and nesting are bounded, and a viewport that can't be
//! read is reported with a reason, never a panic. The PDF data is only read.
use super::{Kind, MAX_VIEWPORTS, Point, Result, check_points, invalid, open_polygon, page};
use pdfcraft_cos::{Dict, Document, Object, PdfString};
use serde::Serialize;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

/// Most control points (and `/Bounds` vertices) read from one geospatial measure dictionary.
const MAX_GEO_POINTS: usize = 256;
/// Longest WKT one coordinate system may have.
const MAX_WKT: usize = 64 * 1024;
/// WKT bytes one page reads in all, however many viewports name a coordinate system.
const MAX_PAGE_WKT: usize = 4 * 1024 * 1024;
/// Most bytes of a viewport's `/Name` decoded: 256 characters of four bytes and a byte-order mark.
const MAX_NAME_BYTES: usize = 1028;
/// Deepest WKT nesting read.
const MAX_WKT_DEPTH: usize = 32;
/// Most WKT nodes read from one text.
const MAX_WKT_NODES: usize = 4096;

/// How page space is related to the Earth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    /// Fitted to latitude and longitude of a geographic coordinate system.
    Geographic,
    /// Fitted in the plane of a projection PdfCraft implements, then unprojected.
    Projected,
    /// The projection isn't one PdfCraft implements: latitude and longitude are fitted directly,
    /// which is close over a small map and drifts over a large one.
    Approximate,
}

/// The coordinate system a viewport is registered in.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Crs {
    /// Its name in the WKT, else `EPSG:n`.
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epsg: Option<i64>,
    /// A projected coordinate system (`PROJCS`) rather than a geographic one (`GEOGCS`).
    pub projected: bool,
}

/// A point on the Earth found from a point on the page.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Location {
    /// Degrees north, -90 to 90.
    pub lat: f64,
    /// Degrees east, -180 to 180.
    pub lon: f64,
    /// `34.136750, -118.125028`.
    pub decimal: String,
    /// `34°08'12.3"N 118°07'30.1"W`.
    pub dms: String,
    pub crs: Crs,
    pub method: Method,
    /// The `/Name` of the viewport that registered the point, if it has one.
    pub viewport: String,
}

/// A distance, perimeter or area measured on the Earth between points on a map page.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GeoMeasure {
    pub kind: Kind,
    /// The path's length on the ellipsoid in metres (an area's perimeter).
    pub metres: f64,
    /// An area's size on the ellipsoid in square metres; 0 for a distance or perimeter.
    pub square_metres: f64,
    /// The length (or area) in `unit`: the map's preferred unit, else metres or kilometres.
    pub value: f64,
    pub unit: String,
    /// `value` and `unit` to two decimals.
    pub label: String,
    pub crs: Crs,
    pub method: Method,
    pub viewport: String,
}

/// The units a map asks distances and areas to be shown in: `/PDU`, an array of a linear unit
/// name, an area unit name and an angle unit name (ISO 32000-2 §12.9).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Units {
    /// The unit's label and metres per unit.
    linear: Option<(&'static str, f64)>,
    /// The unit's label and square metres per unit.
    area: Option<(&'static str, f64)>,
}
impl Units {
    fn read(doc: &Document, d: &Dict) -> Self {
        let Some(list) = d.get(b"PDU").map(|o| doc.resolve(o)) else { return Self::default() };
        let Some(list) = list.as_array() else { return Self::default() };
        let name = |i: usize| list.get(i).map(|n| doc.resolve(n)).and_then(|n| n.as_name().map(<[u8]>::to_vec)).unwrap_or_default();
        let linear = match name(0).as_slice() {
            b"M" => Some(("m", 1.0)),
            b"KM" => Some(("km", 1000.0)),
            b"FT" => Some(("ft", 0.3048)),
            b"USFT" => Some(("US ft", 1200.0 / 3937.0)),
            b"MI" => Some(("mi", 1609.344)),
            b"NM" => Some(("nmi", 1852.0)),
            _ => None,
        };
        let area = match name(1).as_slice() {
            b"SQM" => Some(("m²", 1.0)),
            b"HA" => Some(("ha", 10_000.0)),
            b"SQKM" => Some(("km²", 1e6)),
            b"SQFT" => Some(("ft²", 0.3048 * 0.3048)),
            b"A" => Some(("acres", 4_046.856_422_4)),
            b"SQMI" => Some(("mi²", 1609.344 * 1609.344)),
            _ => None,
        };
        Self { linear, area }
    }
    /// A length in metres in the preferred unit, else metres below a kilometre and kilometres above.
    fn linear(self, metres: f64) -> (f64, &'static str) {
        match self.linear {
            Some((label, per)) => (metres / per, label),
            None if metres < 1000.0 => (metres, "m"),
            None => (metres / 1000.0, "km"),
        }
    }
    /// An area in square metres in the preferred unit, else square metres below a square kilometre
    /// and square kilometres above.
    fn area(self, square_metres: f64) -> (f64, &'static str) {
        match self.area {
            Some((label, per)) => (square_metres / per, label),
            None if square_metres < 1e6 => (square_metres, "m²"),
            None => (square_metres / 1e6, "km²"),
        }
    }
}

/// An ellipsoid by its semi-major axis (metres) and flattening.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ellipsoid {
    a: f64,
    f: f64,
}
const WGS84: Ellipsoid = Ellipsoid { a: 6_378_137.0, f: 1.0 / 298.257_223_563 };
const GRS80: Ellipsoid = Ellipsoid { a: 6_378_137.0, f: 1.0 / 298.257_222_101 };
const CLARKE_1866: Ellipsoid = Ellipsoid { a: 6_378_206.4, f: 1.0 / 294.978_698_214 };
const INTERNATIONAL_1924: Ellipsoid = Ellipsoid { a: 6_378_388.0, f: 1.0 / 297.0 };
const AIRY_1830: Ellipsoid = Ellipsoid { a: 6_377_563.396, f: 1.0 / 299.324_964_6 };
impl Ellipsoid {
    fn new(a: f64, inverse_flattening: f64) -> Option<Self> {
        let f = if inverse_flattening == 0.0 { 0.0 } else { 1.0 / inverse_flattening };
        (a.is_finite() && (1e5..=1e8).contains(&a) && f.is_finite() && (0.0..0.1).contains(&f)).then_some(Self { a, f })
    }
    fn e(self) -> f64 {
        (self.f * (2.0 - self.f)).sqrt()
    }
}

/// A map projection between geodetic latitude/longitude (radians) and a plane. The plane's
/// units are those of its false origin; the page fit absorbs them, and constant offsets cancel.
#[derive(Clone, Debug, PartialEq)]
enum Projection {
    TransverseMercator(TransverseMercator),
    Lambert(Lambert),
    WebMercator { r: f64 },
}
impl Projection {
    fn forward(&self, lat: f64, lon: f64) -> Option<[f64; 2]> {
        let out = match self {
            Self::TransverseMercator(p) => p.forward(lat, lon),
            Self::Lambert(p) => p.forward(lat, lon),
            Self::WebMercator { r } => {
                if lat.abs() >= FRAC_PI_2 {
                    return None;
                }
                [r * lon, r * (FRAC_PI_4 + lat / 2.0).tan().ln()]
            }
        };
        out.iter().all(|v| v.is_finite()).then_some(out)
    }
    fn inverse(&self, at: [f64; 2]) -> Option<(f64, f64)> {
        let (lat, lon) = match self {
            Self::TransverseMercator(p) => p.inverse(at),
            Self::Lambert(p) => p.inverse(at)?,
            Self::WebMercator { r } => (2.0 * (at[1] / r).exp().atan() - FRAC_PI_2, at[0] / r),
        };
        (lat.is_finite() && lon.is_finite()).then_some((lat, lon))
    }
}

/// Wrap an angle in radians to -π..π.
fn wrap(angle: f64) -> f64 {
    let a = (angle + PI).rem_euclid(2.0 * PI) - PI;
    if a.is_finite() { a } else { angle }
}

/// Where a projection is centred, its scale there and its false origin (plane units).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Origin {
    lat: f64,
    lon: f64,
    k0: f64,
    east: f64,
    north: f64,
}
impl Origin {
    fn valid(self) -> bool {
        self.k0.is_finite() && self.k0 > 0.0 && self.lat.abs() < FRAC_PI_2 && [self.lon, self.east, self.north].iter().all(|v| v.is_finite())
    }
}

/// Transverse Mercator by Krüger's series in the third flattening, to fourth order (Karney, 2011):
/// well within a millimetre across a UTM zone.
#[derive(Clone, Debug, PartialEq)]
struct TransverseMercator {
    e: f64,
    /// The rectifying radius, `A`.
    radius: f64,
    alpha: [f64; 4],
    beta: [f64; 4],
    delta: [f64; 4],
    k0: f64,
    lon0: f64,
    false_easting: f64,
    false_northing: f64,
    /// The rectifying latitude of the origin, in units of `radius`.
    xi0: f64,
}
impl TransverseMercator {
    fn new(ellipsoid: Ellipsoid, o: Origin) -> Option<Self> {
        if !o.valid() {
            return None;
        }
        let n = ellipsoid.f / (2.0 - ellipsoid.f);
        let (n2, n3, n4) = (n * n, n * n * n, n * n * n * n);
        let mut tm = Self {
            e: ellipsoid.e(),
            radius: ellipsoid.a / (1.0 + n) * (1.0 + n2 / 4.0 + n2 * n2 / 64.0),
            alpha: [
                n / 2.0 - 2.0 * n2 / 3.0 + 5.0 * n3 / 16.0 + 41.0 * n4 / 180.0,
                13.0 * n2 / 48.0 - 3.0 * n3 / 5.0 + 557.0 * n4 / 1440.0,
                61.0 * n3 / 240.0 - 103.0 * n4 / 140.0,
                49561.0 * n4 / 161_280.0,
            ],
            beta: [
                n / 2.0 - 2.0 * n2 / 3.0 + 37.0 * n3 / 96.0 - n4 / 360.0,
                n2 / 48.0 + n3 / 15.0 - 437.0 * n4 / 1440.0,
                17.0 * n3 / 480.0 - 37.0 * n4 / 840.0,
                4397.0 * n4 / 161_280.0,
            ],
            delta: [
                2.0 * n - 2.0 * n2 / 3.0 - 2.0 * n3 + 116.0 * n4 / 45.0,
                7.0 * n2 / 3.0 - 8.0 * n3 / 5.0 - 227.0 * n4 / 45.0,
                56.0 * n3 / 15.0 - 136.0 * n4 / 35.0,
                4279.0 * n4 / 630.0,
            ],
            k0: o.k0,
            lon0: o.lon,
            false_easting: o.east,
            false_northing: o.north,
            xi0: 0.0,
        };
        tm.xi0 = tm.series(o.lat, 0.0)[0];
        tm.xi0.is_finite().then_some(tm)
    }
    /// ξ and η of a point `dlon` from the central meridian.
    fn series(&self, lat: f64, dlon: f64) -> [f64; 2] {
        let s = lat.sin();
        let t = (s.atanh() - self.e * (self.e * s).atanh()).sinh();
        let xi_p = t.atan2(dlon.cos());
        let eta_p = (dlon.sin() / (1.0 + t * t).sqrt()).atanh();
        let (mut xi, mut eta) = (xi_p, eta_p);
        for (j, a) in (1..).zip(self.alpha) {
            let k = 2.0 * f64::from(j);
            xi += a * (k * xi_p).sin() * (k * eta_p).cosh();
            eta += a * (k * xi_p).cos() * (k * eta_p).sinh();
        }
        [xi, eta]
    }
    fn forward(&self, lat: f64, lon: f64) -> [f64; 2] {
        let [xi, eta] = self.series(lat, wrap(lon - self.lon0));
        [self.false_easting + self.k0 * self.radius * eta, self.false_northing + self.k0 * self.radius * (xi - self.xi0)]
    }
    fn inverse(&self, at: [f64; 2]) -> (f64, f64) {
        let xi = (at[1] - self.false_northing) / (self.k0 * self.radius) + self.xi0;
        let eta = (at[0] - self.false_easting) / (self.k0 * self.radius);
        let (mut xi_p, mut eta_p) = (xi, eta);
        for (j, b) in (1..).zip(self.beta) {
            let k = 2.0 * f64::from(j);
            xi_p -= b * (k * xi).sin() * (k * eta).cosh();
            eta_p -= b * (k * xi).cos() * (k * eta).sinh();
        }
        let chi = (xi_p.sin() / eta_p.cosh()).clamp(-1.0, 1.0).asin();
        let mut lat = chi;
        for (j, d) in (1..).zip(self.delta) {
            lat += d * (2.0 * f64::from(j) * chi).sin();
        }
        (lat, wrap(self.lon0 + eta_p.sinh().atan2(xi_p.cos())))
    }
}

/// Lambert Conformal Conic on the ellipsoid (Snyder, *Map Projections: A Working Manual*, §15).
#[derive(Clone, Debug, PartialEq)]
struct Lambert {
    e: f64,
    n: f64,
    /// `a·F·k0`, signed as `n` is.
    af: f64,
    rho0: f64,
    lon0: f64,
    false_easting: f64,
    false_northing: f64,
}
impl Lambert {
    fn t(e: f64, lat: f64) -> f64 {
        let s = lat.sin();
        (FRAC_PI_4 - lat / 2.0).tan() / ((1.0 - e * s) / (1.0 + e * s)).powf(e / 2.0)
    }
    fn m(e: f64, lat: f64) -> f64 {
        let s = lat.sin();
        lat.cos() / (1.0 - e * e * s * s).sqrt()
    }
    /// Two standard parallels `sp1` and `sp2` (scale 1 on them), or one, `sp1` = the origin's
    /// latitude, with `sp2` `None` and scale `o.k0` on it.
    fn new(ellipsoid: Ellipsoid, o: Origin, sp1: f64, sp2: Option<f64>) -> Option<Self> {
        // With two standard parallels the false origin may be at the cone's pole (Belgian Lambert
        // 72 puts it at 90°N), where the radius is zero; with one it is the standard parallel.
        // 90 in degrees can convert to a hair over π/2, so the pole is taken exactly.
        let polar = sp2.is_some() && (o.lat.abs() - FRAC_PI_2).abs() < 1e-12;
        let o = if polar { Origin { lat: FRAC_PI_2.copysign(o.lat), ..o } } else { o };
        if !(o.valid() || polar && Origin { lat: 0.0, ..o }.valid()) || sp1.abs() >= FRAC_PI_2 || sp2.is_some_and(|p| p.abs() >= FRAC_PI_2) {
            return None;
        }
        let k0 = if sp2.is_some() { 1.0 } else { o.k0 };
        let e = ellipsoid.e();
        let (m1, t1) = (Self::m(e, sp1), Self::t(e, sp1));
        let n = match sp2 {
            Some(sp2) if (sp1 - sp2).abs() > 1e-10 => (m1.ln() - Self::m(e, sp2).ln()) / (t1.ln() - Self::t(e, sp2).ln()),
            _ => sp1.sin(),
        };
        if !n.is_finite() || n.abs() < 1e-9 {
            return None;
        }
        let af = ellipsoid.a * k0 * m1 / (n * t1.powf(n));
        let rho0 = af * Self::t(e, o.lat).powf(n);
        let out = Self { e, n, af, rho0, lon0: o.lon, false_easting: o.east, false_northing: o.north };
        [af, rho0].iter().all(|v| v.is_finite()).then_some(out)
    }
    fn forward(&self, lat: f64, lon: f64) -> [f64; 2] {
        let rho = self.af * Self::t(self.e, lat).powf(self.n);
        let theta = self.n * wrap(lon - self.lon0);
        [self.false_easting + rho * theta.sin(), self.false_northing + self.rho0 - rho * theta.cos()]
    }
    fn inverse(&self, at: [f64; 2]) -> Option<(f64, f64)> {
        let sign = self.n.signum();
        let dx = at[0] - self.false_easting;
        let dy = self.rho0 - (at[1] - self.false_northing);
        let rho = sign * dx.hypot(dy);
        let theta = (sign * dx).atan2(sign * dy);
        let t = (rho / self.af).powf(1.0 / self.n);
        let mut lat = FRAC_PI_2 - 2.0 * t.atan();
        // Converges to well below a micro-arc-second in a handful of steps.
        for _ in 0..16 {
            let s = lat.sin();
            let next = FRAC_PI_2 - 2.0 * (t * ((1.0 - self.e * s) / (1.0 + self.e * s)).powf(self.e / 2.0)).atan();
            let done = (next - lat).abs() < 1e-13;
            lat = next;
            if done {
                break;
            }
        }
        Some((lat, wrap(theta / self.n + self.lon0)))
    }
}

/// A UTM zone (1 to 60) of `ellipsoid`, north or south.
fn utm(ellipsoid: Ellipsoid, zone: i64, south: bool) -> Option<Projection> {
    if !(1..=60).contains(&zone) {
        return None;
    }
    let lon0 = (zone as f64 * 6.0 - 183.0).to_radians();
    let false_northing = if south { 10_000_000.0 } else { 0.0 };
    TransverseMercator::new(ellipsoid, Origin { lat: 0.0, lon: lon0, k0: 0.9996, east: 500_000.0, north: false_northing })
        .map(Projection::TransverseMercator)
}

/// A coordinate system PdfCraft knows: geographic, or projected with the projection if it is one
/// PdfCraft implements.
#[derive(Debug)]
struct Known {
    name: String,
    projected: bool,
    projection: Option<Projection>,
    /// Degrees from Greenwich to the meridian its longitudes count from.
    prime_meridian: f64,
    /// The ellipsoid distances and areas are measured on.
    ellipsoid: Ellipsoid,
}

/// The common EPSG codes of map PDFs: geographic systems, UTM zones of the usual datums, and Web
/// Mercator. Anything else needs WKT.
fn epsg(code: i64) -> Option<Known> {
    let geographic = |name: &str, ellipsoid| Some(Known { name: name.into(), projected: false, projection: None, prime_meridian: 0.0, ellipsoid });
    let projected =
        |name: String, ellipsoid, projection: Option<Projection>| Some(Known { name, projected: true, projection, prime_meridian: 0.0, ellipsoid });
    match code {
        4326 => geographic("WGS 84", WGS84),
        4269 => geographic("NAD83", GRS80),
        4267 => geographic("NAD27", CLARKE_1866),
        4258 => geographic("ETRS89", GRS80),
        4283 => geographic("GDA94", GRS80),
        7844 => geographic("GDA2020", GRS80),
        4617 => geographic("NAD83(CSRS)", GRS80),
        4230 => geographic("ED50", INTERNATIONAL_1924),
        4277 => geographic("OSGB 1936", AIRY_1830),
        32601..=32660 => projected(format!("WGS 84 / UTM zone {}N", code - 32600), WGS84, utm(WGS84, code - 32600, false)),
        32701..=32760 => projected(format!("WGS 84 / UTM zone {}S", code - 32700), WGS84, utm(WGS84, code - 32700, true)),
        26901..=26923 => projected(format!("NAD83 / UTM zone {}N", code - 26900), GRS80, utm(GRS80, code - 26900, false)),
        26701..=26722 => projected(format!("NAD27 / UTM zone {}N", code - 26700), CLARKE_1866, utm(CLARKE_1866, code - 26700, false)),
        25828..=25838 => projected(format!("ETRS89 / UTM zone {}N", code - 25800), GRS80, utm(GRS80, code - 25800, false)),
        28348..=28358 => projected(format!("GDA94 / MGA zone {}", code - 28300), GRS80, utm(GRS80, code - 28300, true)),
        3857 | 900_913 | 3785 | 102_100 | 102_113 => {
            projected("WGS 84 / Pseudo-Mercator".into(), WGS84, Some(Projection::WebMercator { r: WGS84.a }))
        }
        _ => None,
    }
}

/// One WKT node: `NAME[ "text", 1.5, CHILD[...], KEYWORD ]` (or with parentheses).
#[derive(Debug, Default)]
struct Node {
    name: String,
    strings: Vec<String>,
    numbers: Vec<f64>,
    children: Vec<Node>,
}
impl Node {
    /// The first node, depth first (this one included), with one of `names`.
    fn find(&self, names: &[&str]) -> Option<&Node> {
        if names.contains(&self.name.as_str()) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(names))
    }
    fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        if self.name == name {
            out.push(self);
        }
        for c in &self.children {
            c.all(name, out);
        }
    }
    fn label(&self) -> Option<&str> {
        self.strings.first().map(String::as_str)
    }
    /// The angular unit this node gives itself, in radians per unit.
    fn radians_per(&self) -> Option<f64> {
        self.children
            .iter()
            .find(|c| matches!(c.name.as_str(), "ANGLEUNIT" | "UNIT"))
            .and_then(|u| u.numbers.first().copied())
            .filter(|r| r.is_finite() && *r > 0.0)
    }
}

/// A bounded parser for WKT (OGC 01-009 and ISO 19162): just the structure, which every version
/// shares.
struct Wkt<'a> {
    s: &'a [u8],
    at: usize,
    nodes: usize,
}
impl Wkt<'_> {
    fn parse(text: &str) -> std::result::Result<Node, String> {
        if text.len() > MAX_WKT {
            return Err("its WKT is too long".into());
        }
        let mut p = Wkt { s: text.as_bytes(), at: 0, nodes: 0 };
        let (root, bracketed) = p.node(0)?;
        // A bare keyword (`GEOGCS`) names a kind of system but defines none.
        if !bracketed {
            return Err("its WKT has no bracketed coordinate system definition".into());
        }
        p.space();
        if p.at < p.s.len() {
            return Err("its WKT has text after the coordinate system".into());
        }
        Ok(root)
    }
    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }
    fn space(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
    }
    fn word(&mut self) -> String {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_') {
            self.at += 1;
        }
        self.s.get(start..self.at).map(|w| String::from_utf8_lossy(w).to_ascii_uppercase()).unwrap_or_default()
    }
    /// A node, and whether it had brackets (a bare keyword such as `EAST` has none).
    fn node(&mut self, depth: usize) -> std::result::Result<(Node, bool), String> {
        let bad = || "its WKT can't be read".to_string();
        if depth >= MAX_WKT_DEPTH {
            return Err("its WKT is nested too deeply".into());
        }
        self.nodes += 1;
        if self.nodes > MAX_WKT_NODES {
            return Err("its WKT is too long".into());
        }
        self.space();
        let name = self.word();
        if name.is_empty() {
            return Err(bad());
        }
        self.space();
        let close = match self.peek() {
            Some(b'[') => b']',
            Some(b'(') => b')',
            _ => return Ok((Node { name, ..Node::default() }, false)),
        };
        self.at += 1;
        let mut node = Node { name, ..Node::default() };
        let mut first = true;
        loop {
            self.space();
            match self.peek() {
                Some(c) if c == close && first => {
                    self.at += 1;
                    return Ok((node, true));
                }
                Some(b'"') => node.strings.push(self.string()?),
                Some(c) if c == b'-' || c == b'+' || c == b'.' || c.is_ascii_digit() => node.numbers.push(self.number()?),
                Some(c) if c.is_ascii_alphabetic() || c == b'_' => {
                    // A bare keyword (AXIS["x", EAST]) is kept as text.
                    match self.node(depth + 1)? {
                        (child, true) => node.children.push(child),
                        (child, false) => node.strings.push(child.name),
                    }
                }
                _ => return Err(bad()),
            }
            first = false;
            self.space();
            match self.peek() {
                Some(b',') => {
                    self.at += 1;
                    // An item must follow a comma.
                    self.space();
                    if self.peek() == Some(close) {
                        return Err(bad());
                    }
                }
                Some(c) if c == close => {
                    self.at += 1;
                    return Ok((node, true));
                }
                _ => return Err(bad()),
            }
        }
    }
    fn string(&mut self) -> std::result::Result<String, String> {
        self.at += 1;
        let mut out = Vec::new();
        loop {
            match self.peek() {
                None => return Err("its WKT has an unterminated string".into()),
                Some(b'"') if self.s.get(self.at + 1) == Some(&b'"') => {
                    out.push(b'"');
                    self.at += 2;
                }
                Some(b'"') => {
                    self.at += 1;
                    return Ok(String::from_utf8_lossy(&out).into_owned());
                }
                Some(c) => {
                    out.push(c);
                    self.at += 1;
                }
            }
        }
    }
    fn number(&mut self) -> std::result::Result<f64, String> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.at += 1;
        }
        let text = self.s.get(start..self.at).and_then(|w| std::str::from_utf8(w).ok()).unwrap_or("");
        text.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| "its WKT has an invalid number".to_string())
    }
}

/// Lowercase letters and digits only: `Latitude of natural origin` and `latitude_of_origin` alike.
fn squash(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// A coordinate system from its WKT: geographic, or projected with the projection when it is one
/// PdfCraft implements (`Err` naming it when it isn't).
fn from_wkt(text: &str) -> std::result::Result<(Known, std::result::Result<(), String>), String> {
    let mut root = Wkt::parse(text)?;
    // A compound system (horizontal + vertical) is located by its horizontal part.
    if matches!(root.name.as_str(), "COMPD_CS" | "COMPOUNDCRS") {
        let horizontal = root.children.into_iter().find(|c| {
            matches!(c.name.as_str(), "PROJCS" | "PROJCRS" | "PROJECTEDCRS" | "GEOGCS" | "GEOGCRS" | "GEODCRS" | "GEOGRAPHICCRS" | "GEODETICCRS")
        });
        root = horizontal.ok_or("its compound coordinate system has no horizontal part")?;
    }
    if root.strings.is_empty() && root.numbers.is_empty() && root.children.is_empty() {
        return Err("its WKT has an empty coordinate system definition".into());
    }
    let name = root.label().unwrap_or("").chars().filter(|c| !c.is_control()).take(128).collect::<String>();
    let ellipsoid = root.find(&["SPHEROID", "ELLIPSOID"]).and_then(|n| match n.numbers.as_slice() {
        [a, inverse_flattening, ..] => Ellipsoid::new(*a, *inverse_flattening),
        _ => None,
    });
    // Its longitude is in degrees unless it has a unit of its own, whatever the system's unit is:
    // that is how WKT 1 is written in practice (Paris is 2.33722917 beside a unit of grads).
    let prime_meridian = root
        .find(&["PRIMEM", "PRIMEMERIDIAN"])
        .and_then(|n| n.numbers.first().map(|at| n.radians_per().map_or(*at, |unit| (at * unit).to_degrees())))
        .filter(|degrees| degrees.abs() <= 180.0)
        .unwrap_or(0.0);
    match root.name.as_str() {
        "GEOGCS" | "GEOGCRS" | "GEODCRS" | "GEOGRAPHICCRS" | "GEODETICCRS" => {
            Ok((Known { name, projected: false, projection: None, prime_meridian, ellipsoid: ellipsoid.unwrap_or(WGS84) }, Ok(())))
        }
        "PROJCS" | "PROJCRS" | "PROJECTEDCRS" => {
            let ellipsoid = ellipsoid.unwrap_or(WGS84);
            let projection = projection(&root, ellipsoid);
            let (projection, why) = match projection {
                Ok(p) => (Some(p), Ok(())),
                Err(e) => (None, Err(e)),
            };
            Ok((Known { name, projected: true, projection, prime_meridian, ellipsoid }, why))
        }
        other => Err(format!("its WKT describes a {other}, not a horizontal coordinate system")),
    }
}

/// The projection of a projected coordinate system's WKT.
fn projection(root: &Node, ellipsoid: Ellipsoid) -> std::result::Result<Projection, String> {
    let method = root.find(&["PROJECTION", "METHOD"]).and_then(Node::label).unwrap_or("");
    let mut params = Vec::new();
    root.all("PARAMETER", &mut params);
    // A parameter's value by any of its names; angles in radians.
    let value = |names: &[&str]| {
        params.iter().find(|p| p.label().is_some_and(|l| names.contains(&squash(l).as_str()))).and_then(|p| p.numbers.first().copied())
    };
    // A parameter without a unit of its own is in the base geographic system's angular unit
    // (OGC 01-009 §7; ISO 19162 §9.3), in radians per unit; degrees when that names none.
    let base = root.find(&["GEOGCS", "BASEGEOGCRS", "BASEGEODCRS"]).and_then(Node::radians_per).unwrap_or(1f64.to_radians());
    let angle = |names: &[&str]| -> Option<f64> {
        let p = params.iter().find(|p| p.label().is_some_and(|l| names.contains(&squash(l).as_str())))?;
        let v = p.numbers.first().copied()?;
        Some(v * p.radians_per().unwrap_or(base))
    };
    let lat = angle(&["latitudeoforigin", "latitudeofnaturalorigin", "latitudeoffalseorigin", "latitudeofcenter", "latitudeofprojectioncentre"])
        .unwrap_or(0.0);
    let lon =
        angle(&["centralmeridian", "longitudeofnaturalorigin", "longitudeoffalseorigin", "longitudeoforigin", "longitudeofcenter"]).unwrap_or(0.0);
    let k0 = value(&["scalefactor", "scalefactoratnaturalorigin"]).unwrap_or(1.0);
    let east = value(&["falseeasting", "eastingatfalseorigin"]).unwrap_or(0.0);
    let north = value(&["falsenorthing", "northingatfalseorigin"]).unwrap_or(0.0);
    let origin = Origin { lat, lon, k0, east, north };
    let sp1 = angle(&["standardparallel1", "latitudeof1ststandardparallel"]);
    let sp2 = angle(&["standardparallel2", "latitudeof2ndstandardparallel"]);
    let kind = squash(method);
    let unsupported = || format!("the {} projection is not supported yet", if method.is_empty() { "unnamed" } else { method });
    let out = if (kind.contains("transversemercator") && !kind.contains("south")) || kind.contains("gausskruger") {
        TransverseMercator::new(ellipsoid, origin).map(Projection::TransverseMercator)
    } else if kind.contains("lambertconformalconic") || kind.contains("lambertconicconformal") {
        let one = kind.contains("1sp") || (!kind.contains("2sp") && sp1.is_none());
        if one {
            Lambert::new(ellipsoid, origin, lat, None)
        } else {
            Lambert::new(ellipsoid, origin, sp1.unwrap_or(lat), Some(sp2.or(sp1).unwrap_or(lat)))
        }
        .map(Projection::Lambert)
    } else if kind.contains("pseudomercator") || kind.contains("mercatorauxiliarysphere") {
        Some(Projection::WebMercator { r: ellipsoid.a })
    } else {
        return Err(unsupported());
    };
    out.ok_or_else(|| format!("the {method} projection has invalid parameters"))
}

/// A viewport's registration: a least-squares affine fit from page user space to the model plane
/// (projected coordinates, or longitude and latitude in degrees).
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub crs: Crs,
    pub method: Method,
    /// Why the projection isn't implemented, when `method` is [`Method::Approximate`].
    pub note: Option<String>,
    projection: Option<Projection>,
    /// Degrees from Greenwich to the meridian the control points' longitudes count from.
    prime_meridian: f64,
    /// The ellipsoid distances and areas are measured on.
    ellipsoid: Ellipsoid,
    /// The units the map asks distances and areas to be shown in (`/PDU`).
    units: Units,
    /// The registered area in user space.
    bounds: Vec<Point>,
    /// User space to the model plane, `[a b c d e f]`: `x' = a·x + b·y + c`, `y' = d·x + e·y + f`.
    fit: [f64; 6],
    /// The model plane to user space.
    unfit: [f64; 6],
}

/// `bbox` as `[x0 y0 x1 y1]` with x0 < x1 and y0 < y1.
fn normalized(b: [f64; 4]) -> [f64; 4] {
    [b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])]
}

/// The numbers of an array of at most `max` numbers, or what is wrong with it.
fn numbers(doc: &Document, o: &Object, max: usize) -> std::result::Result<Vec<f64>, String> {
    let o = doc.resolve(o);
    let a = o.as_array().ok_or("is not an array")?;
    if a.len() > max {
        return Err("has too many numbers".into());
    }
    a.iter().map(|v| doc.resolve(v).as_f64().filter(|v| v.is_finite()).ok_or_else(|| "holds something other than a number".to_string())).collect()
}

/// Pairs of an array of numbers: at least three, at most [`MAX_GEO_POINTS`].
fn pairs(doc: &Document, d: &Dict, key: &str) -> Result<Option<Vec<Point>>> {
    let Some(o) = d.get(key.as_bytes()) else { return Ok(None) };
    let v = numbers(doc, o, MAX_GEO_POINTS * 2).map_err(|e| invalid(&format!("its /{key} {e}")))?;
    if v.len() % 2 != 0 || v.len() < 6 {
        return Err(invalid(&format!("its /{key} needs at least three pairs of numbers")));
    }
    Ok(Some(v.as_chunks::<2>().0.to_vec()))
}

/// Least squares `q ≈ a·x + b·y + c` over `points`, centred for precision. `None` when the points
/// are (nearly) on one line.
fn fit_axis(points: &[(Point, f64)]) -> Option<[f64; 3]> {
    let n = points.len() as f64;
    if points.len() < 3 {
        return None;
    }
    let (mx, my, mq) = points.iter().fold((0.0, 0.0, 0.0), |(x, y, q), (p, v)| (x + p[0] / n, y + p[1] / n, q + v / n));
    let (mut sxx, mut sxy, mut syy, mut sxq, mut syq) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (p, v) in points {
        let (x, y, q) = (p[0] - mx, p[1] - my, v - mq);
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
        sxq += x * q;
        syq += y * q;
    }
    // On a line along an axis the spread across it is only what rounding leaves, which the test
    // relative to the spreads below can't tell from a real one.
    let flat = |spread: f64, i: usize| {
        let reach = points.iter().map(|(p, _)| p[i].abs()).fold(0.0, f64::max);
        spread <= n * (1e-12 * reach) * (1e-12 * reach)
    };
    if flat(sxx, 0) || flat(syy, 1) {
        return None;
    }
    let det = sxx * syy - sxy * sxy;
    if !det.is_finite() || det <= 1e-9 * sxx * syy || det == 0.0 {
        return None;
    }
    let a = (sxq * syy - syq * sxy) / det;
    let b = (syq * sxx - sxq * sxy) / det;
    let out = [a, b, mq - a * mx - b * my];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

fn apply(m: [f64; 6], p: Point) -> Point {
    [m[0] * p[0] + m[1] * p[1] + m[2], m[3] * p[0] + m[4] * p[1] + m[5]]
}

fn invert(m: [f64; 6]) -> Option<[f64; 6]> {
    let det = m[0] * m[4] - m[1] * m[3];
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let (a, b, d, e) = (m[4] / det, -m[1] / det, -m[3] / det, m[0] / det);
    let out = [a, b, -(a * m[2] + b * m[5]), d, e, -(d * m[2] + e * m[5])];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Whether `p` is on the segment `a`–`b`, within a billionth of its length.
fn on_segment(a: Point, b: Point, p: Point) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let length = dx.hypot(dy);
    if length == 0.0 {
        return (p[0] - a[0]).hypot(p[1] - a[1]) <= 1e-9;
    }
    let t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (length * length);
    let (qx, qy) = (a[0] + t * dx, a[1] + t * dy);
    (-1e-12..=1.0 + 1e-12).contains(&t) && (p[0] - qx).hypot(p[1] - qy) <= 1e-9 * length.max(1.0)
}

/// Even-odd point in polygon, its edges included.
fn inside(polygon: &[Point], p: Point) -> bool {
    let mut odd = false;
    for (a, b) in polygon.iter().zip(polygon.iter().cycle().skip(1)).take(polygon.len()) {
        if on_segment(*a, *b, p) {
            return true;
        }
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if p[0] < x {
                odd = !odd;
            }
        }
    }
    odd
}

/// The affine fit from `user` to the model plane of the control points `geo` (latitude,
/// longitude), its inverse, and its largest miss at a control point relative to the model's
/// extent. `wrap` writes longitudes from 0 to 360.
fn registration_fit(geo: &[Point], user: &[Point], projection: Option<&Projection>, wrap: bool) -> Result<([f64; 6], [f64; 6], f64)> {
    let mut model = Vec::with_capacity(geo.len());
    for g in geo {
        let lon = if wrap { g[1].rem_euclid(360.0) } else { g[1] };
        let m = match projection {
            Some(p) => p.forward(g[0].to_radians(), lon.to_radians()).ok_or_else(|| invalid("a control point lies outside its projection"))?,
            None => [lon, g[0]],
        };
        model.push(m);
    }
    let axis = |i: usize| -> Option<[f64; 3]> {
        let pts: Vec<(Point, f64)> = user.iter().zip(&model).filter_map(|(u, m)| m.get(i).map(|v| (*u, *v))).collect();
        fit_axis(&pts)
    };
    let (Some([a, b, c]), Some([dd, e, f])) = (axis(0), axis(1)) else {
        return Err(invalid("its control points lie on one line"));
    };
    let fit = [a, b, c, dd, e, f];
    let unfit = invert(fit).ok_or_else(|| invalid("its control points lie on one line"))?;
    let (lo, hi) = model
        .iter()
        .fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(lo, hi), m| ([lo[0].min(m[0]), lo[1].min(m[1])], [hi[0].max(m[0]), hi[1].max(m[1])]));
    let extent = (hi[0] - lo[0]).hypot(hi[1] - lo[1]).max(f64::MIN_POSITIVE);
    let miss = user.iter().zip(&model).map(|(u, m)| {
        let p = apply(fit, *u);
        (p[0] - m[0]).hypot(p[1] - m[1])
    });
    Ok((fit, unfit, miss.fold(0.0, f64::max) / extent))
}

impl Registration {
    /// Read a geospatial measure dictionary of a viewport with `bbox` (user space).
    pub(crate) fn read(doc: &Document, bbox: [f64; 4], measure: &Object, budget: &mut usize) -> Result<Self> {
        let o = doc.resolve(measure);
        let d = o.as_dict().ok_or_else(|| invalid("its measure dictionary is invalid"))?;
        if d.get(b"Subtype").map(|o| doc.resolve(o)).as_deref().and_then(Object::as_name) != Some(b"GEO".as_slice()) {
            return Err(invalid("it is not a geospatial measure dictionary"));
        }
        let [x0, y0, x1, y1] = normalized(bbox);
        if !(x1 - x0 > 1e-6 && y1 - y0 > 1e-6) {
            return Err(invalid("its viewport has no area"));
        }
        let geo = pairs(doc, d, "GPTS")?.ok_or_else(|| invalid("it has no /GPTS (latitudes and longitudes)"))?;
        let square = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]].to_vec();
        let bounds = pairs(doc, d, "Bounds")?.unwrap_or(square);
        // A collapsed ring covers nothing: its shoelace area is nothing beside its own size, however
        // small a ring with an area is.
        let origin = bounds.first().copied().unwrap_or_default();
        let ring = bounds.iter().map(|p| [p[0] - origin[0], p[1] - origin[1]]).collect::<Vec<Point>>();
        let area = ring.iter().zip(ring.iter().cycle().skip(1)).map(|(p, q)| p[0] * q[1] - q[0] * p[1]).sum::<f64>() / 2.0;
        let reach = ring.iter().map(|p| p[0].hypot(p[1])).fold(0.0, f64::max);
        if area.abs() <= 1e-9 * reach * reach {
            return Err(invalid("its /Bounds has no area"));
        }
        let local = pairs(doc, d, "LPTS")?.unwrap_or_else(|| bounds.clone());
        if local.len() != geo.len() {
            return Err(invalid("its /LPTS and /GPTS have different numbers of points"));
        }
        if geo.iter().any(|g| g[0].abs() > 90.0 || g[1].abs() > 360.0) {
            return Err(invalid("its /GPTS holds a latitude or longitude out of range"));
        }
        if local.iter().chain(&bounds).flatten().any(|v| v.abs() > 1e6) {
            return Err(invalid("its unit-square points are out of range"));
        }
        let to_user = |u: &Point| [x0 + u[0] * (x1 - x0), y0 + u[1] * (y1 - y0)];
        let System { crs, projection, prime_meridian, ellipsoid, note } = crs(doc, d, budget)?;
        let units = Units::read(doc, d);
        let method = match (&projection, crs.projected) {
            (Some(_), _) => Method::Projected,
            (None, false) => Method::Geographic,
            (None, true) => Method::Approximate,
        };
        // Longitudes are fitted as written (242 stays 242, a world map keeps -180 and 180), except
        // a map written -180..180 across the antimeridian (170 and -170), whose longitudes are
        // fitted from 0 to 360 so they stay continuous: for latitude/longitude fits and for Web
        // Mercator alike (the other projections wrap about their own central meridian).
        let span = |lons: &mut dyn Iterator<Item = f64>| lons.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), l| (lo.min(l), hi.max(l)));
        let (lo, hi) = span(&mut geo.iter().map(|g| g[1]));
        let (elo, ehi) = span(&mut geo.iter().map(|g| g[1].rem_euclid(360.0)));
        // A full turn (-180 to 180) is a world map written continuously: -180 and 180 are its
        // opposite edges, which wrapping would fold together.
        let narrower = lo >= -180.0 && hi <= 180.0 && hi - lo < 360.0 && hi - lo > 180.0 && ehi - elo > 0.0 && ehi - elo < hi - lo;
        let user: Vec<Point> = local.iter().map(to_user).collect();
        check_points(&user).map_err(|_| invalid("its control points are out of range"))?;
        let fitted = |wrap: bool| registration_fit(&geo, &user, projection.as_ref(), wrap);
        // The narrower span suggests a crossing, but a wide map can have controls inside it
        // (-170, 0 and 170): keep the longitudes as written when they fit the control points
        // clearly better, and wrap them when both fit alike (as three points always do).
        let (fit, unfit) = if narrower {
            match (fitted(false), fitted(true)) {
                (Ok(written), Ok(wrapped)) if written.2 < wrapped.2 && wrapped.2 > 1e-6 => (written.0, written.1),
                (_, Ok(wrapped)) => (wrapped.0, wrapped.1),
                (Ok(written), Err(_)) => (written.0, written.1),
                (Err(_), Err(why)) => return Err(why),
            }
        } else {
            let (fit, unfit, _) = fitted(false)?;
            (fit, unfit)
        };
        Ok(Self { crs, method, note, projection, prime_meridian, ellipsoid, units, bounds: bounds.iter().map(to_user).collect(), fit, unfit })
    }

    /// The latitude and longitude (degrees) of a user-space point, if it is in the registered area.
    pub fn locate(&self, at: Point) -> Option<(f64, f64)> {
        if !inside(&self.bounds, at) {
            return None;
        }
        let m = apply(self.fit, at);
        let (lat, lon) = match &self.projection {
            Some(p) => {
                let (lat, lon) = p.inverse(m)?;
                (lat.to_degrees(), lon.to_degrees())
            }
            None => (m[1], m[0]),
        };
        if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 + 1e-9 {
            return None;
        }
        let lon = (lon + self.prime_meridian + 180.0).rem_euclid(360.0) - 180.0;
        Some((lat.clamp(-90.0, 90.0), if lon.is_finite() { lon } else { 0.0 }))
    }

    /// The user-space point of a latitude and longitude (degrees), if it is in the registered area.
    pub fn find(&self, lat: f64, lon: f64) -> Option<Point> {
        self.candidates(lat, lon).next()
    }

    /// Every user-space point of a latitude and longitude in the registered area: a map written
    /// 0..360 shows Greenwich on both edges. The longitude as -180..180, then a turn either way
    /// (control longitudes may be written 0..360, or continue across the antimeridian).
    fn candidates(&self, lat: f64, lon: f64) -> impl Iterator<Item = Point> + '_ {
        let usable = lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0;
        let lon = (lon - self.prime_meridian + 180.0).rem_euclid(360.0) - 180.0;
        usable.then_some([lon, lon + 360.0, lon - 360.0]).into_iter().flatten().filter_map(move |lon| {
            let m = match &self.projection {
                Some(p) => p.forward(lat.to_radians(), lon.to_radians())?,
                None => [lon, lat],
            };
            let p = apply(self.unfit, m);
            (p.iter().all(|v| v.is_finite()) && inside(&self.bounds, p)).then_some(p)
        })
    }
}

/// What a geospatial measure dictionary's `/GCS` says.
struct System {
    crs: Crs,
    /// Its projection, when PdfCraft implements it.
    projection: Option<Projection>,
    /// Degrees from Greenwich to the meridian its longitudes count from.
    prime_meridian: f64,
    ellipsoid: Ellipsoid,
    /// Why it is approximated, when it is.
    note: Option<String>,
}

/// The coordinate system of a geospatial measure dictionary.
fn crs(doc: &Document, d: &Dict, budget: &mut usize) -> Result<System> {
    let g = d.get(b"GCS").map(|o| doc.resolve(o)).ok_or_else(|| invalid("it has no /GCS (coordinate system)"))?;
    let g = g.as_dict().ok_or_else(|| invalid("its /GCS is not a dictionary"))?;
    let kind = g.get(b"Type").map(|o| doc.resolve(o)).and_then(|o| o.as_name().map(<[u8]>::to_vec));
    let code = g.get(b"EPSG").and_then(|o| doc.resolve(o).as_int());
    let wkt = match g.get(b"WKT").map(|o| doc.resolve(o)) {
        Some(o) => match o.as_string() {
            Some(s) if s.bytes.len() > MAX_WKT => Err("its coordinate system WKT is too long".to_string()),
            Some(s) => match budget.checked_sub(s.bytes.len()) {
                Some(left) => {
                    *budget = left;
                    Ok(Some(s.to_text()))
                }
                None => Err("the page holds too much coordinate system text".to_string()),
            },
            None => Ok(None),
        },
        None => Ok(None),
    };
    let from_text = wkt.and_then(|wkt| match wkt.as_deref().filter(|w| !w.trim().is_empty()) {
        Some(w) => from_wkt(w).map(Some).map_err(|e| format!("its coordinate system can't be read: {e}")),
        None => Ok(None),
    });
    let known = code.and_then(epsg);
    // WKT that can't be read takes nothing away from an EPSG code that says it all.
    let from_text = match from_text {
        Ok(read) => read,
        Err(_) if known.is_some() => None,
        Err(why) => return Err(invalid(&why)),
    };
    let named = |k: &Known| if k.name.is_empty() { code.map_or_else(|| "Unnamed".into(), |c| format!("EPSG:{c}")) } else { k.name.clone() };
    Ok(match (from_text, known) {
        // The WKT's projection, else the EPSG code's when the WKT's isn't implemented.
        (Some((k, Ok(()))), _) => System {
            crs: Crs { name: named(&k), epsg: code, projected: k.projected },
            projection: k.projection,
            prime_meridian: k.prime_meridian,
            ellipsoid: k.ellipsoid,
            note: None,
        },
        (Some((k, Err(_))), Some(e)) if e.projected && e.projection.is_some() => System {
            crs: Crs { name: named(&k), epsg: code, projected: true },
            projection: e.projection,
            prime_meridian: e.prime_meridian,
            ellipsoid: k.ellipsoid,
            note: None,
        },
        (Some((k, Err(why))), _) => System {
            crs: Crs { name: named(&k), epsg: code, projected: true },
            projection: None,
            prime_meridian: k.prime_meridian,
            ellipsoid: k.ellipsoid,
            note: Some(why),
        },
        (None, Some(k)) => System {
            crs: Crs { name: k.name.clone(), epsg: code, projected: k.projected },
            projection: k.projection,
            prime_meridian: k.prime_meridian,
            ellipsoid: k.ellipsoid,
            note: None,
        },
        // Neither an EPSG code nor WKT: the coordinate system isn't defined.
        (None, None) => {
            let c = code.ok_or_else(|| invalid("its /GCS names no coordinate system (an EPSG code or WKT)"))?;
            let geographic = match kind.as_deref() {
                Some(b"GEOGCS") => true,
                Some(b"PROJCS") => false,
                _ => (4000..5000).contains(&c),
            };
            let note = (!geographic).then(|| "the projection of this coordinate system is not supported yet".to_string());
            System {
                crs: Crs { name: format!("EPSG:{c}"), epsg: code, projected: !geographic },
                projection: None,
                prime_meridian: 0.0,
                ellipsoid: WGS84,
                note,
            }
        }
    })
}

/// What a page viewport holds.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewportKind {
    Geo(Box<Registration>),
    /// A geospatial measure dictionary that can't be used, and why.
    Unsupported(String),
    /// Another measure dictionary (a drawing scale).
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeoViewport {
    pub name: String,
    /// User space, normalized.
    pub bbox: [f64; 4],
    pub kind: ViewportKind,
}

/// The measured viewports of a page in drawing order, read once for many lookups.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GeoPage {
    pub viewports: Vec<GeoViewport>,
}

impl GeoPage {
    /// The viewports of page `page_index` that carry a measure dictionary. The last
    /// [`MAX_VIEWPORTS`] are read, as for [`super::scale_at`].
    pub fn read(doc: &Document, page_index: usize) -> Result<Self> {
        let p = page(doc, page_index)?;
        let Some(vp) = p.dict.get(b"VP") else { return Ok(Self::default()) };
        let vp = doc.resolve(vp);
        let list = vp.as_array().ok_or_else(|| invalid("invalid page viewports"))?;
        let mut budget = MAX_PAGE_WKT;
        let mut viewports = Vec::new();
        for v in list.iter().skip(list.len().saturating_sub(MAX_VIEWPORTS)) {
            let v = doc.resolve(v);
            let Some(d) = v.as_dict() else { continue };
            // A /Measure that isn't a dictionary measures nothing, so it doesn't cover what is below.
            let Some(measure) = d.get(b"Measure") else { continue };
            let resolved = doc.resolve(measure);
            let Some(m) = resolved.as_dict() else { continue };
            let Some(bbox) = d.get(b"BBox").and_then(|b| numbers(doc, b, 4).ok()).and_then(|b| <[f64; 4]>::try_from(b).ok()) else { continue };
            let geo = m.get(b"Subtype").map(|s| doc.resolve(s)).as_deref().and_then(Object::as_name) == Some(b"GEO".as_slice());
            let kind = if geo {
                match Registration::read(doc, bbox, measure, &mut budget) {
                    Ok(r) => ViewportKind::Geo(Box::new(r)),
                    Err(e) => ViewportKind::Unsupported(e.to_string()),
                }
            } else {
                ViewportKind::Other
            };
            viewports.push(GeoViewport { name: name(doc, d), bbox: normalized(bbox), kind });
        }
        Ok(Self { viewports })
    }

    /// Whether any viewport is geospatially registered.
    pub fn georeferenced(&self) -> bool {
        self.viewports.iter().any(|v| matches!(v.kind, ViewportKind::Geo(_)))
    }

    /// Where a user-space point is on the Earth. The last viewport containing it decides (as for
    /// drawing scales): none when it isn't a usable geospatial one, or the point is outside its
    /// registered area.
    pub fn locate(&self, at: Point) -> Option<Location> {
        if !at.iter().all(|v| v.is_finite()) {
            return None;
        }
        let v = self.viewports.get(self.top(at)?)?;
        let ViewportKind::Geo(r) = &v.kind else { return None };
        let (lat, lon) = r.locate(at)?;
        Some(Location {
            lat,
            lon,
            decimal: format!("{lat:.6}, {lon:.6}"),
            dms: dms(lat, lon),
            crs: r.crs.clone(),
            method: r.method,
            viewport: v.name.clone(),
        })
    }

    /// The user-space point of a latitude and longitude: the topmost registered viewport that
    /// holds it, if any, and only where that viewport is the one the page shows (not covered by a
    /// later viewport).
    pub fn find(&self, lat: f64, lon: f64) -> Option<Point> {
        self.viewports.iter().enumerate().rev().find_map(|(i, v)| match &v.kind {
            ViewportKind::Geo(r) => r.candidates(lat, lon).find(|p| self.top(*p) == Some(i)),
            _ => None,
        })
    }

    /// A distance, perimeter or area measured on the Earth: `None` when the first point isn't on a
    /// usable map, `Err` (why) when the points aren't all on the same one. A perimeter's path is
    /// open, as for [`super::reading`]; an area's closes.
    pub fn measure(&self, kind: Kind, points: &[Point]) -> Option<std::result::Result<GeoMeasure, String>> {
        // Angles and fitted circles have no length or area on the Earth.
        if !matches!(kind, Kind::Distance | Kind::Perimeter | Kind::Area) {
            return None;
        }
        check_points(points).ok()?;
        let points = if kind == Kind::Area { open_polygon(points) } else { points };
        let first = *points.first()?;
        let i = self.top(first)?;
        let v = self.viewports.get(i)?;
        let ViewportKind::Geo(r) = &v.kind else { return None };
        r.locate(first)?;
        let mut at = Vec::with_capacity(points.len());
        for p in points {
            if self.top(*p) != Some(i) {
                return Some(Err("the points aren't all on the same map".into()));
            }
            let Some((lat, lon)) = r.locate(*p) else { return Some(Err("a point is outside the map's registered area".into())) };
            at.push((lat.to_radians(), lon.to_radians()));
        }
        let mut length: f64 = at
            .windows(2)
            .filter_map(|w| match w {
                [a, b] => Some(geodesic::distance(r.ellipsoid, *a, *b)),
                _ => None,
            })
            .sum();
        let (area, value, unit) = if kind == Kind::Area {
            if let (Some(a), Some(b)) = (at.last(), at.first())
                && at.len() >= 3
            {
                length += geodesic::distance(r.ellipsoid, *a, *b);
            }
            let area = geodesic::area(r.ellipsoid, &at);
            let (value, unit) = r.units.area(area);
            (area, value, unit)
        } else {
            let (value, unit) = r.units.linear(length);
            (0.0, value, unit)
        };
        if !value.is_finite() || !length.is_finite() {
            return Some(Err("the measurement is out of range".into()));
        }
        Some(Ok(GeoMeasure {
            kind,
            metres: length,
            square_metres: area,
            value,
            unit: unit.into(),
            label: format!("{value:.2} {unit}"),
            crs: r.crs.clone(),
            method: r.method,
            viewport: v.name.clone(),
        }))
    }

    /// The index of the last viewport containing a user-space point: the one that decides there. Its
    /// edges are in it within a billionth of its size, as for the registered area ([`inside`]): a
    /// point found from a latitude and longitude on a map's edge can round to just outside.
    fn top(&self, at: Point) -> Option<usize> {
        self.viewports.iter().rposition(|v| {
            let [x0, y0, x1, y1] = v.bbox;
            let (dx, dy) = (1e-9 * (x1 - x0).max(1.0), 1e-9 * (y1 - y0).max(1.0));
            at[0] >= x0 - dx && at[0] <= x1 + dx && at[1] >= y0 - dy && at[1] <= y1 + dy
        })
    }
}

/// A viewport's `/Name`, at most 256 characters. Only the string's first [`MAX_NAME_BYTES`] are
/// decoded, however long it is: enough for 256 characters in any PDF text encoding.
fn name(doc: &Document, d: &Dict) -> String {
    let Some(o) = d.get(b"Name") else { return String::new() };
    let o = doc.resolve(o);
    let Some(s) = o.as_string() else { return String::new() };
    let text = match s.bytes.get(..MAX_NAME_BYTES) {
        Some(head) if s.bytes.len() > MAX_NAME_BYTES => PdfString::literal(head.to_vec()).to_text(),
        _ => s.to_text(),
    };
    text.chars().filter(|c| !c.is_control()).take(256).collect()
}

/// `34°08'12.3"N 118°07'30.1"W`, rounded to a tenth of a second.
pub fn dms(lat: f64, lon: f64) -> String {
    let part = |v: f64, positive: char, negative: char| {
        // At most 180° · 36 000 tenths of a second: well within u64.
        let tenths = (v.abs().min(360.0) * 36_000.0).round() as u64;
        let (d, m, s) = (tenths / 36_000, tenths % 36_000 / 600, tenths % 600);
        format!("{d}°{m:02}'{:02}.{}\"{}", s / 10, s % 10, if v < 0.0 { negative } else { positive })
    };
    format!("{} {}", part(lat, 'N', 'S'), part(lon, 'E', 'W'))
}

mod geodesic;

#[cfg(test)]
mod tests;
