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
    assert!(fit(&[[1e300, 1e300], [-1e300, 1e300], [0.0, -1e300]]).is_none_or(|c| c.radius.is_finite()));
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
        taubin_sum += fit(&points).unwrap().radius;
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
    // Moved off its points (as dragging the comment moves `/L` only), the diameter is a plain
    // distance along its line: the same length, no longer claimed as a circle.
    let (r, mut d) = crate::annot(&doc, 0, 1).unwrap();
    d.set(b"L".to_vec(), crate::nums([160.0, 320.0, 240.0, 320.0]));
    doc.update_dict(r, |t| *t = d).unwrap();
    let moved = list(&doc);
    let m = moved.measurements.get(1).unwrap();
    assert_eq!(m.reading.kind, Kind::Distance);
    assert!((m.reading.value - listed.measurements.get(1).unwrap().reading.value).abs() < 1e-9);
}
