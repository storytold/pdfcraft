use super::*;
use crate::{NewMeasurement, add, list};
use pdfcraft_annot::{Meta, Style};
use pdfcraft_testkit::Pdf;
use std::f64::consts::TAU;
use std::sync::Arc;

/// Points exactly on a circle, over the arc `[0, sweep]` radians.
fn arc(center: Point, radius: f64, sweep: f64, n: usize) -> Vec<Point> {
    (0..n)
        .map(|i| {
            let t = sweep * i as f64 / (n.max(2) - 1) as f64;
            [center[0] + radius * t.cos(), center[1] + radius * t.sin()]
        })
        .collect()
}

#[test]
fn whole_and_short_arcs_recover_the_circle() {
    for (center, radius, sweep, n) in [([12.0, -7.0], 20.0, TAU * 0.999, 60), ([0.0, 0.0], 100.0, TAU / 12.0, 8)] {
        let c = fit(&arc(center, radius, sweep, n)).unwrap();
        assert!(distance(c.center, center) < 1e-6, "{c:?}");
        assert!((c.radius - radius).abs() < 1e-6, "{c:?}");
        assert!(c.residual < 1e-6);
    }
}

#[test]
fn an_outlier_shows_in_the_residual() {
    let mut points = arc([0.0, 0.0], 50.0, TAU * 0.9, 20);
    let clean = fit(&points).unwrap().residual;
    points.push([5.0, 0.0]);
    assert!(fit(&points).unwrap().residual > clean + 0.5);
}

#[test]
fn degenerate_points_fit_nothing() {
    assert!(fit(&[]).is_none());
    assert!(fit(&[[0.0, 0.0], [1.0, 1.0]]).is_none());
    assert!(fit(&[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]]).is_none(), "collinear");
    assert!(fit(&[[f64::NAN, 0.0], [f64::INFINITY, 0.0], [1.0, 1.0]]).is_none(), "too few finite points");
    assert!(fit(&[[1e300, 1e300], [-1e300, 1e300], [0.0, -1e300]]).is_none(), "a circle past the coordinate bound");
}

/// Every pick may be in bounds while the circle they fit is not: its leader would be written past
/// the coordinates any measurement may hold.
#[test]
fn a_circle_reaching_past_the_coordinate_bound_is_refused() {
    let picks = [[6e8, 6e8], [0.0, 0.0], [6e8, -6e8]];
    assert!(crate::check_points(&picks).is_ok(), "the picks themselves are in bounds");
    assert!(fit(&picks).is_none());
    let scale = Scale::new(1.0, "pt", 2).unwrap();
    assert!(crate::reading(Kind::Diameter, &picks, &scale).is_err());
    // Half the size, the same shape fits.
    assert!(fit(&picks.map(|[x, y]| [x / 2.0, y / 2.0])).is_some());
}

#[test]
fn noisy_picks_along_a_line_at_large_scale_fit_nothing() {
    let picks: Vec<Point> = (0..21).map(|i| [-1e6 + 1e5 * f64::from(i), if i % 2 == 0 { 0.5 } else { -0.5 }]).collect();
    assert!(fit(&picks).is_none(), "{:?}", fit(&picks));
}

#[test]
fn a_tiny_circle_fits_as_well_as_a_large_one() {
    let (center, radius) = ([100.0, 100.0], 1e-4);
    let c = fit(&arc(center, radius, TAU * 0.9, 8)).unwrap();
    assert!((c.radius - radius).abs() < radius * 1e-6 && distance(c.center, center) < radius * 1e-6, "{c:?}");
}

#[test]
fn refinement_fits_a_noisy_arc_closer_than_the_algebraic_fit() {
    let mut points = arc([3.0, 4.0], 15.0, TAU * 0.5, 25);
    for (i, p) in points.iter_mut().enumerate() {
        let s = if i % 2 == 0 { 0.2 } else { -0.2 };
        *p = [p[0] + s, p[1] - s];
    }
    let (center, radius) = taubin(&points).unwrap();
    assert!(fit(&points).unwrap().residual < rms(&points, center, radius).unwrap());
}

/// Kåsa's fit, the plain algebraic one Taubin's improves on.
fn kasa(points: &[Point]) -> Option<f64> {
    let m = moments(points)?;
    let det = m.uu * m.vv - m.uv * m.uv;
    let (bx, by) = (m.uz / 2.0, m.vz / 2.0);
    let (uc, vc) = ((bx * m.vv - by * m.uv) / det, (m.uu * by - m.uv * bx) / det);
    Some((uc * uc + vc * vc + m.uu + m.vv).sqrt())
}

/// A deterministic LCG with Box-Muller, so the bias comparison is reproducible.
struct Lcg(u64);
impl Lcg {
    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        let u = self.uniform().max(1e-12);
        (-2.0 * u.ln()).sqrt() * (TAU * self.uniform()).cos()
    }
}

#[test]
fn taubin_is_less_biased_than_kasa_on_a_quarter_arc() {
    let (truth, center, sweep, n, trials) = (100.0, [40.0, 55.0], TAU / 4.0, 24, 1200);
    let mut rng = Lcg(0x1234_5678_9abc_def0);
    let (mut taubin_sum, mut kasa_sum) = (0.0, 0.0);
    for _ in 0..trials {
        let points: Vec<Point> = (0..n)
            .map(|i| {
                let t = sweep * i as f64 / (n - 1) as f64;
                let r = truth + 1.5 * rng.gauss();
                [center[0] + r * t.cos(), center[1] + r * t.sin()]
            })
            .collect();
        taubin_sum += taubin(&points).unwrap().1;
        kasa_sum += kasa(&points).unwrap();
    }
    let (taubin_bias, kasa_bias) = ((taubin_sum / f64::from(trials) - truth).abs(), (kasa_sum / f64::from(trials) - truth).abs());
    assert!(kasa_sum / f64::from(trials) < truth, "Kåsa shrinks a short arc");
    assert!(taubin_bias < truth * 0.015 && taubin_bias < kasa_bias, "taubin {taubin_bias}, kasa {kasa_bias}");
}

#[test]
fn readings_scale_the_fitted_radius_and_refuse_what_is_not_a_circle() {
    let scale = Scale::new(0.5, "m", 2).unwrap();
    let points = arc([30.0, 40.0], 20.0, TAU / 3.0, 5);
    let r = crate::reading(Kind::Radius, &points, &scale).unwrap();
    let d = crate::reading(Kind::Diameter, &points, &scale).unwrap();
    assert!((r.value - 20.0 * 0.5).abs() < 1e-9 && (d.value - 2.0 * r.value).abs() < 1e-9);
    assert!(r.label.starts_with("R ") && d.label.starts_with('\u{d8}'), "{} / {}", r.label, d.label);
    assert!(r.circle.is_some_and(|c| distance(c.center, [30.0, 40.0]) < 1e-6));
    assert!(crate::reading(Kind::Radius, &[[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]], &scale).is_err());
    let stretched = Scale { y: scale.x * 2.0, ..scale };
    assert!(crate::reading(Kind::Diameter, &points, &stretched).is_err(), "a circle needs one scale on both axes");
}

fn page() -> Document {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R >>");
    Document::open(Arc::new(pdf.build())).unwrap()
}

fn new(kind: Kind, points: Vec<Point>) -> NewMeasurement {
    NewMeasurement {
        page: 0,
        kind,
        points,
        scale: Scale::new(0.5, "m", 2).unwrap(),
        style: Style::default(),
        label: String::new(),
        author: "A".into(),
    }
}

#[test]
fn saved_radius_and_diameter_list_as_themselves_until_their_line_moves() {
    let mut doc = page();
    let points = arc([200.0, 300.0], 40.0, TAU / 2.0, 4);
    add(&mut doc, &new(Kind::Radius, points.clone()), &Meta::default()).unwrap();
    add(&mut doc, &new(Kind::Diameter, points.clone()), &Meta::default()).unwrap();
    let listed = list(&doc);
    let kinds: Vec<Kind> = listed.measurements.iter().map(|m| m.reading.kind).collect();
    assert_eq!(kinds, [Kind::Radius, Kind::Diameter]);
    for m in &listed.measurements {
        assert_eq!(m.points, points, "the picked points come back, not the drawn line");
    }
    let (_, radius) = crate::annot(&doc, 0, 0).unwrap();
    let [from, to] = numbers(&doc, &radius, b"L").unwrap()[..] else { panic!("a radius is one line") };
    assert!(distance(from, [200.0, 300.0]) < 1e-6 && distance(to, [240.0, 300.0]) < 1e-6, "centre to rim: {from:?} {to:?}");
    // When another editor moves only the line off its points, the diameter is a plain
    // distance along its line: the same length, no longer claimed as a circle.
    let (r, mut d) = crate::annot(&doc, 0, 1).unwrap();
    d.set(b"L".to_vec(), crate::nums([160.0, 320.0, 240.0, 320.0]));
    doc.update_dict(r, |t| *t = d).unwrap();
    let moved = list(&doc);
    let m = moved.measurements.get(1).unwrap();
    assert_eq!(m.reading.kind, Kind::Distance);
    assert!((m.reading.value - listed.measurements.get(1).unwrap().reading.value).abs() < 1e-9);
}

#[test]
fn moving_a_circle_measurement_keeps_its_kind_and_moves_only_its_own_points() {
    let mut doc = page();
    let points = arc([200.0, 300.0], 40.0, TAU / 2.0, 4);
    let meta = Meta::default();
    for kind in [Kind::Radius, Kind::Diameter, Kind::Radius] {
        add(&mut doc, &new(kind, points.clone()), &meta).unwrap();
    }
    let shared = doc.add(points_object(&points));
    for index in [0, 2] {
        let (r, _) = crate::annot(&doc, 0, index).unwrap();
        doc.update_dict(r, |d| d.set(b"PCMeasurePoints".to_vec(), Object::Ref(shared))).unwrap();
    }
    let before = list(&doc);
    for index in [0, 1] {
        pdfcraft_annot::move_annotation(&mut doc, 0, index, 15.0, -10.0, &meta).unwrap();
    }
    let after = list(&doc);
    assert_eq!(after.measurements.len(), before.measurements.len());
    for (index, (old, moved)) in before.measurements.iter().zip(&after.measurements).enumerate() {
        assert_eq!(moved.reading.kind, old.reading.kind);
        assert!((moved.reading.value - old.reading.value).abs() < 1e-9);
        let offset = if index == 2 { [0.0, 0.0] } else { [15.0, -10.0] };
        assert_eq!(moved.points.len(), old.points.len());
        for (p, q) in old.points.iter().zip(&moved.points) {
            assert!(distance(*q, [p[0] + offset[0], p[1] + offset[1]]) < 1e-9);
        }
    }
}

/// Many annotations sharing one maximal `/PCMeasurePoints` array: the array is fitted once to
/// decide what each annotation is, and the fits that read each one are charged against the
/// listing's work bound, so the listing stops rather than fitting 2,048 points for every copy.
#[test]
fn many_radii_sharing_one_point_array_fit_within_the_work_bound() {
    let mut doc = page();
    let points = arc([300.0, 400.0], 100.0, TAU * 0.99, crate::MAX_POINTS);
    add(&mut doc, &new(Kind::Radius, points), &Meta::default()).unwrap();
    let (_, mut radius) = crate::annot(&doc, 0, 0).unwrap();
    let shared = doc.add(radius.get(b"PCMeasurePoints").unwrap().clone());
    radius.set(b"PCMeasurePoints".to_vec(), Object::Ref(shared));
    let page_ref = pdfcraft_model::pages(&doc)[0].obj;
    doc.update_dict(page_ref, |p| p.set(b"Annots".to_vec(), Object::Array(vec![Object::Dict(radius); 600]))).unwrap();
    FITS_RUN.with(|n| n.set(0));
    let listing = list(&doc);
    let fits = FITS_RUN.with(std::cell::Cell::get);
    assert!(listing.truncated, "{} listed", listing.measurements.len());
    assert!(fits <= crate::MAX_LISTED_WORK / fit_work(crate::MAX_POINTS) + 2, "{fits} fits");
    assert!(!listing.measurements.is_empty() && listing.measurements.iter().all(|m| m.reading.kind == Kind::Radius));
}
