//! Distances and areas on an ellipsoid, between latitudes and longitudes in radians.
//!
//! Distance is the geodesic by Vincenty's inverse method (*Survey Review* 23(176), 1975), to a
//! hundredth of a millimetre. Vincenty's iteration fails to converge for nearly antipodal points; there
//! the great-circle distance on a sphere of the ellipsoid's mean radius is used, which is within
//! about half a percent. Area is the spherical excess of the polygon on the authalic sphere (the sphere
//! of the ellipsoid's area), with latitudes mapped to authalic latitudes, so a region keeps its area;
//! its edges are taken as great circles there, which for map-sized polygons is far below a map's
//! own accuracy.
use super::Ellipsoid;
use std::f64::consts::PI;

/// Most iterations of Vincenty's inverse method.
const MAX_ITERATIONS: usize = 200;

/// `angle` as -π..π.
fn signed(angle: f64) -> f64 {
    let a = (angle + PI).rem_euclid(2.0 * PI) - PI;
    if a.is_finite() { a } else { 0.0 }
}

/// The geodesic distance in metres between two points.
pub(super) fn distance(e: Ellipsoid, (lat1, lon1): (f64, f64), (lat2, lon2): (f64, f64)) -> f64 {
    vincenty(e, lat1, lat2, signed(lon2 - lon1)).unwrap_or_else(|| great_circle(e, lat1, lat2, signed(lon2 - lon1)))
}

fn vincenty(e: Ellipsoid, lat1: f64, lat2: f64, l: f64) -> Option<f64> {
    let (a, f) = (e.a, e.f);
    let b = a * (1.0 - f);
    let u1 = ((1.0 - f) * lat1.tan()).atan();
    let u2 = ((1.0 - f) * lat2.tan()).atan();
    let (sin_u1, cos_u1) = u1.sin_cos();
    let (sin_u2, cos_u2) = u2.sin_cos();
    let mut lambda = l;
    for _ in 0..MAX_ITERATIONS {
        let (sin_l, cos_l) = lambda.sin_cos();
        let sin_sigma = (cos_u2 * sin_l).hypot(cos_u1 * sin_u2 - sin_u1 * cos_u2 * cos_l);
        if sin_sigma == 0.0 {
            return Some(0.0);
        }
        let cos_sigma = sin_u1 * sin_u2 + cos_u1 * cos_u2 * cos_l;
        let sigma = sin_sigma.atan2(cos_sigma);
        let sin_alpha = cos_u1 * cos_u2 * sin_l / sin_sigma;
        let cos2_alpha = 1.0 - sin_alpha * sin_alpha;
        // On the equator cos²α is 0 and the term vanishes.
        let cos_2sm = if cos2_alpha == 0.0 { 0.0 } else { cos_sigma - 2.0 * sin_u1 * sin_u2 / cos2_alpha };
        let c = f / 16.0 * cos2_alpha * (4.0 + f * (4.0 - 3.0 * cos2_alpha));
        let previous = lambda;
        lambda = l + (1.0 - c) * f * sin_alpha * (sigma + c * sin_sigma * (cos_2sm + c * cos_sigma * (-1.0 + 2.0 * cos_2sm * cos_2sm)));
        if !lambda.is_finite() || lambda.abs() > PI {
            return None;
        }
        if (lambda - previous).abs() < 1e-12 {
            let u2sq = cos2_alpha * (a * a - b * b) / (b * b);
            let big_a = 1.0 + u2sq / 16384.0 * (4096.0 + u2sq * (-768.0 + u2sq * (320.0 - 175.0 * u2sq)));
            let big_b = u2sq / 1024.0 * (256.0 + u2sq * (-128.0 + u2sq * (74.0 - 47.0 * u2sq)));
            let delta = big_b
                * sin_sigma
                * (cos_2sm
                    + big_b / 4.0
                        * (cos_sigma * (-1.0 + 2.0 * cos_2sm * cos_2sm)
                            - big_b / 6.0 * cos_2sm * (-3.0 + 4.0 * sin_sigma * sin_sigma) * (-3.0 + 4.0 * cos_2sm * cos_2sm)));
            let s = b * big_a * (sigma - delta);
            return s.is_finite().then_some(s);
        }
    }
    None
}

/// The great-circle distance on the sphere of the ellipsoid's mean radius, (2a + b) / 3.
fn great_circle(e: Ellipsoid, lat1: f64, lat2: f64, dlon: f64) -> f64 {
    let r = e.a * (3.0 - e.f) / 3.0;
    let h = ((lat2 - lat1) / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * r * h.clamp(0.0, 1.0).sqrt().asin()
}

/// The authalic sphere: its radius, and the authalic latitude of a geodetic one.
struct Authalic {
    e: f64,
    qp: f64,
    radius: f64,
}
impl Authalic {
    fn new(el: Ellipsoid) -> Self {
        let e = el.e();
        let qp = q(e, 1.0);
        Self { e, qp, radius: el.a * (qp / 2.0).sqrt() }
    }
    fn latitude(&self, lat: f64) -> f64 {
        if self.e == 0.0 { lat } else { (q(self.e, lat.sin()) / self.qp).clamp(-1.0, 1.0).asin() }
    }
}

/// Snyder's q (*Map Projections: A Working Manual*, eq. 3-12) of sin φ: 2 sin φ on a sphere.
fn q(e: f64, sin: f64) -> f64 {
    if e == 0.0 {
        return 2.0 * sin;
    }
    let es = e * sin;
    (1.0 - e * e) * (sin / (1.0 - es * es) - (1.0 / (2.0 * e)) * ((1.0 - es) / (1.0 + es)).ln())
}

/// The area in square metres of a polygon given by its vertices (not repeating the first), as
/// (latitude, longitude). Of the two parts of the Earth it separates, the smaller.
pub(super) fn area(e: Ellipsoid, vertices: &[(f64, f64)]) -> f64 {
    if vertices.len() < 3 {
        return 0.0;
    }
    let sphere = Authalic::new(e);
    // Each edge's excess with the equator: 2·atan(tan(Δλ/2)·(t1 + t2) / (1 + t1·t2)), t = tan(β/2).
    let (excess, turn) = vertices
        .iter()
        .zip(vertices.iter().cycle().skip(1))
        .take(vertices.len())
        .map(|((lat1, lon1), (lat2, lon2))| {
            let t1 = (sphere.latitude(*lat1) / 2.0).tan();
            let t2 = (sphere.latitude(*lat2) / 2.0).tan();
            let dlon = signed(lon2 - lon1);
            (2.0 * ((dlon / 2.0).tan() * (t1 + t2)).atan2(1.0 + t1 * t2), dlon)
        })
        .fold((0.0, 0.0), |(excess, turn), (e, d)| (excess + e, turn + d));
    // A ring that goes all the way around encloses a pole: the edges' excess is then of the band
    // between it and the equator, and the pole's side is the rest of the hemisphere.
    let excess: f64 = if turn.abs() > PI { 2.0 * PI - excess.abs() } else { excess };
    let total = 4.0 * PI * sphere.radius * sphere.radius;
    // A polygon taken the other way round would be the rest of the Earth; take the smaller.
    let a = (excess.abs() * sphere.radius * sphere.radius).min(total);
    a.min(total - a).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::super::{GRS80, WGS84};
    use super::*;

    fn dms(d: f64, m: f64, s: f64) -> f64 {
        (d.signum() * (d.abs() + m / 60.0 + s / 3600.0)).to_radians()
    }

    #[test]
    fn the_flinders_peak_to_buninyong_line_matches_its_published_length() {
        // Geoscience Australia's worked example of Vincenty's formulae on GRS80: 54 972.271 m.
        let flinders = (dms(-37.0, 57.0, 3.72030), dms(144.0, 25.0, 29.52440));
        let buninyong = (dms(-37.0, 39.0, 10.15610), dms(143.0, 55.0, 35.38390));
        assert!((distance(GRS80, flinders, buninyong) - 54_972.271).abs() < 0.001);
    }

    #[test]
    fn nearly_antipodal_points_still_have_a_distance() {
        // Vincenty doesn't converge here; the fallback gives about half the circumference.
        let d = distance(WGS84, (0.0, 0.0), (0.5f64.to_radians(), 179.7f64.to_radians()));
        assert!(d.is_finite() && (19_900_000.0..20_100_000.0).contains(&d), "{d}");
    }

    #[test]
    fn a_small_cell_has_the_area_of_its_ellipsoidal_zone() {
        // A 0.01° cell at 45°N: the zone between two parallels, per radian of longitude, is
        // a²·(q(φ2) − q(φ1)) / 2; over so small a cell, great-circle edges don't matter.
        let (lat1, lat2, dlon) = (45f64.to_radians(), 45.01f64.to_radians(), 0.01f64.to_radians());
        let e = WGS84.e();
        let zone = WGS84.a * WGS84.a * (q(e, lat2.sin()) - q(e, lat1.sin())) / 2.0 * dlon;
        let cell = area(WGS84, &[(lat1, 0.0), (lat2, 0.0), (lat2, dlon), (lat1, dlon)]);
        assert!(((cell - zone) / zone).abs() < 1e-5, "{cell} vs {zone}");
    }

    #[test]
    fn an_area_across_the_antimeridian_is_the_small_one() {
        let one = 1f64.to_radians();
        let across =
            area(WGS84, &[(0.0, 179.5f64.to_radians()), (one, 179.5f64.to_radians()), (one, -179.5f64.to_radians()), (0.0, -179.5f64.to_radians())]);
        let here = area(WGS84, &[(0.0, 0.0), (one, 0.0), (one, one), (0.0, one)]);
        assert!(((across - here) / here).abs() < 1e-9, "{across} vs {here}");
    }

    #[test]
    fn an_area_around_a_pole_is_the_cap_inside_it() {
        // The cap beyond a parallel is 2π·a²·(q(90°) − q(φ)) / 2; a ring of close points nearly
        // follows the parallel.
        let e = WGS84.e();
        for lat in [85f64, 60.0, -85.0] {
            let cap = PI * WGS84.a * WGS84.a * (q(e, 1.0) - q(e, lat.to_radians().sin().abs()));
            let mut ring: Vec<_> = (0..720).map(|i| (lat.to_radians(), (f64::from(i) / 2.0 - 180.0).to_radians())).collect();
            for _ in 0..2 {
                let around = area(WGS84, &ring);
                assert!(((around - cap) / cap).abs() < 1e-3, "{lat}: {around} vs {cap}");
                ring.reverse();
            }
        }
        // An edge that crosses the pole, with the third point on either side of it.
        let at = |lat: f64, lon: f64| (lat.to_radians(), lon.to_radians());
        let (east, west) =
            (area(WGS84, &[at(80.0, 0.0), at(80.0, 180.0), at(80.0, 90.0)]), area(WGS84, &[at(80.0, 0.0), at(80.0, 180.0), at(80.0, -90.0)]));
        let half = PI * WGS84.a * WGS84.a * (q(e, 1.0) - q(e, 80f64.to_radians().sin())) / 2.0;
        assert!(((east - west) / east).abs() < 1e-9 && east < half, "{east} vs {west}, half the cap is {half}");
    }
}
