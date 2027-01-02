use super::*;
use pdfcraft_cos::{SaveOptions, write_full};
use pdfcraft_testkit::Pdf;
use std::sync::Arc;

fn doc() -> Document {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
        .stream("", "");
    Document::open(Arc::new(pdf.build())).unwrap()
}
fn line(sx: f64, sy: f64, ex: f64, ey: f64) -> PickedLine {
    PickedLine::new([sx, sy], [ex, ey], None)
}
fn reopen(d: &Document) -> Document {
    Document::open(Arc::new(write_full(d, &SaveOptions::default()).unwrap())).unwrap()
}
fn annot_dict(d: &Document, index: usize) -> Dict {
    crate::annot(d, 0, index).unwrap().1
}
fn strokes(d: &Document, dict: &Dict) -> Vec<Vec<f64>> {
    let ink = d.resolve(dict.get(b"InkList").unwrap());
    ink.as_array().unwrap().iter().map(|s| d.resolve(s).as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect()).collect()
}
fn close(a: Point, b: Point) -> bool {
    distance(a, b) < 1e-9
}

#[test]
fn parallel_lines_get_a_midline_over_their_overlap_plus_the_overshoot() {
    let (a, b) = (line(100.0, 100.0, 300.0, 100.0), line(150.0, 140.0, 350.0, 140.0));
    let fit = centre_line(&a, &b, ParallelPolicy::default(), DEFAULT_OVERSHOOT).unwrap();
    // Midway between, along the lines, spanning only the stretch both cover.
    assert!(close(fit.from, [150.0 - DEFAULT_OVERSHOOT, 120.0]), "{fit:?}");
    assert!(close(fit.to, [300.0 + DEFAULT_OVERSHOOT, 120.0]), "{fit:?}");
    assert!((fit.overlap - 150.0).abs() < 1e-9);
    assert!(matches!(fit.relation, Relation::Parallel { .. }) && !fit.forced_parallel);
}

#[test]
fn crossing_lines_get_the_bisector_of_the_picked_angle_from_the_apex() {
    let fit = centre_line(&line(0.0, 0.0, 100.0, 0.0), &line(0.0, 0.0, 0.0, 100.0), ParallelPolicy::default(), 9.0).unwrap();
    let heading = (fit.to[1] - fit.from[1]).atan2(fit.to[0] - fit.from[0]).to_degrees();
    assert!((heading - 45.0).abs() < 1e-9, "{heading}");
    // Starts at the apex rather than overshooting back into the opposite angle.
    assert!(close(fit.from, [0.0, 0.0]), "{fit:?}");
    assert!(distance([0.0, 0.0], fit.to) > 100.0 * std::f64::consts::FRAC_1_SQRT_2);
    // Picking the other side of one line picks the other angle, and its bisector.
    let left = PickedLine::new([-100.0, 0.0], [100.0, 0.0], Some([-50.0, 0.0]));
    let other = centre_line(&left, &line(0.0, 0.0, 0.0, 100.0), ParallelPolicy::default(), 9.0).unwrap();
    assert!(other.to[0] < 0.0 && other.to[1] > 0.0, "{other:?}");
}

#[test]
fn forcing_parallel_still_reports_the_measured_angle() {
    let (a, b) = (line(0.0, 0.0, 200.0, 0.0), line(0.0, 40.0, 200.0, 44.0));
    let forced = centre_line(&a, &b, ParallelPolicy { force_parallel: true, ..ParallelPolicy::default() }, 9.0).unwrap();
    assert!(forced.forced_parallel && matches!(forced.relation, Relation::Parallel { .. }));
    assert!(forced.measured_angle_degrees.unwrap() > DEFAULT_PARALLEL_DEGREES);
    // Without forcing, the same pair is a crossing; a looser tolerance makes it parallel.
    assert!(matches!(classify(&a, &b, ParallelPolicy::default()), Some(Relation::Angled { .. })));
    assert!(matches!(classify(&a, &b, ParallelPolicy { epsilon_degrees: 2.0, force_parallel: false }), Some(Relation::Parallel { .. })));
}

#[test]
fn the_refusals_are_named() {
    let r = |a, b, o| centre_line(&a, &b, ParallelPolicy::default(), o).unwrap_err();
    assert_eq!(r(line(0.0, 0.0, 100.0, 0.0), line(150.0, 0.0, 250.0, 0.0), 9.0), Refusal::Collinear);
    assert_eq!(r(line(0.0, 0.0, 100.0, 0.0), line(200.0, 40.0, 300.0, 40.0), 9.0), Refusal::NoOverlap);
    assert_eq!(r(line(5.0, 5.0, 5.0, 5.0), line(0.0, 40.0, 100.0, 40.0), 9.0), Refusal::Degenerate);
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(r(line(0.0, 0.0, 100.0, 0.0), line(0.0, 40.0, 100.0, 40.0), bad), Refusal::BadOvershoot);
    }
}

#[test]
fn a_fitted_dash_starts_and_ends_on_a_long_dash() {
    let nominal = Standard::Ansi.centre_dash(DEFAULT_WIDTH, 1.0);
    for length in [100.0, 168.0, 1000.0, 1234.5] {
        let (runs, fit) = fit_dash(&nominal, length, MIN_DASH_CYCLE);
        assert_ne!(fit, DashFit::SolidTooShort);
        let cycle: f64 = runs.iter().sum();
        let cycles = ((length - runs[0]) / cycle).round();
        // Whole cycles plus one closing long dash cover the line exactly.
        assert!((cycles.mul_add(cycle, runs[0]) - length).abs() < 1e-9, "{length}: {runs:?}");
        assert!((runs[0] / runs[1] - nominal[0] / nominal[1]).abs() < 1e-9);
    }
    assert_eq!(fit_dash(&nominal, 60.0, MIN_DASH_CYCLE), (Vec::new(), DashFit::SolidTooShort));
    // An odd pattern repeats twice per cycle (§8.4.3.6), so it is doubled before fitting.
    let (runs, _) = fit_dash(&[10.0, 5.0, 5.0], 100.0, MIN_DASH_CYCLE);
    assert_eq!(runs.len(), 6);
}

#[test]
fn iso_dashes_follow_the_width_and_ansi_dashes_do_not() {
    let (thin, thick) = (Standard::Iso.centre_dash(0.5, 1.0), Standard::Iso.centre_dash(1.0, 1.0));
    assert!(thick[0] > thin[0] && thick[1] > thin[1]);
    assert_eq!(Standard::Ansi.centre_dash(0.5, 1.0), Standard::Ansi.centre_dash(1.0, 1.0));
    assert!(Standard::Ansi.centre_dash(0.5, 2.0)[0] > Standard::Ansi.centre_dash(0.5, 1.0)[0]);
    assert!(Standard::Iso.centre_dash(f64::NAN, 1.0).is_empty());
}

#[test]
fn a_centre_line_saves_dashed_reopens_and_lists_with_no_measurement() {
    let mut d = doc();
    let fit = centre_line(&line(100.0, 100.0, 300.0, 100.0), &line(150.0, 140.0, 350.0, 140.0), ParallelPolicy::default(), 9.0).unwrap();
    let i = add(&mut d, &NewCentre::new(0, Geometry::Line { from: fit.from, to: fit.to }), &Meta::default()).unwrap();
    let d = reopen(&d);
    let dict = annot_dict(&d, i);
    assert_eq!(dict.name(b"Subtype"), Some(b"Line".as_slice()));
    assert!(dict.get(b"IT").is_none() && dict.get(b"Measure").is_none());
    let bs = d.resolve(dict.get(b"BS").unwrap());
    assert_eq!(bs.as_dict().unwrap().name(b"S"), Some(b"D".as_slice()));
    let (saved, truncated) = list(&d);
    assert!(!truncated);
    let [s] = saved.as_slice() else { panic!("{saved:?}") };
    assert_eq!(s.kind, Kind::CentreLine);
    assert!(close(s.points[0], fit.from) && close(s.points[1], fit.to));
    assert!(crate::list(&d).measurements.is_empty());
    // Too short for one dash cycle: drawn solid, still a centre line.
    let mut d = doc();
    add(&mut d, &NewCentre::new(0, Geometry::Line { from: [10.0, 10.0], to: [40.0, 10.0] }), &Meta::default()).unwrap();
    assert!(annot_dict(&d, 0).get(b"BS").and_then(|b| d.resolve(b).as_dict().and_then(|b| b.name(b"S").map(<[u8]>::to_vec))) != Some(b"D".to_vec()));
    assert_eq!(list(&d).0.len(), 1);
}

#[test]
fn a_centre_mark_is_an_ink_cross_that_reads_back() {
    let mut d = doc();
    let mark = Mark::new([200.0, 200.0], 50.0).turned(30.0);
    let i = add(&mut d, &NewCentre::new(0, Geometry::Mark(mark)), &Meta::default()).unwrap();
    let d = reopen(&d);
    let dict = annot_dict(&d, i);
    assert_eq!(dict.name(b"Subtype"), Some(b"Ink".as_slice()));
    assert_eq!(strokes(&d, &dict).len(), 2);
    let (saved, _) = list(&d);
    let [s] = saved.as_slice() else { panic!("{saved:?}") };
    assert_eq!(s.kind, Kind::CentreMark);
    assert!(close(s.points[0], mark.centre));
    assert!((s.arm.unwrap() - MarkSize::default().arm(DEFAULT_TEXT_HEIGHT)).abs() < 1e-9);
    assert!((s.angle.unwrap() - 30.0).abs() < 1e-9);
}

#[test]
fn extension_lines_are_off_by_default_and_run_past_the_rim_when_on() {
    let bare = Mark::new([200.0, 200.0], 50.0);
    assert_eq!(bare.segments(DEFAULT_TEXT_HEIGHT).len(), 2);
    let on = Mark { extension_lines: true, ..bare };
    let segments = on.segments(DEFAULT_TEXT_HEIGHT);
    assert_eq!(segments.len(), 6);
    let arm = MarkSize::default().arm(DEFAULT_TEXT_HEIGHT);
    for (p, q) in &segments[2..] {
        // Each starts past the arm's end, after the gap, and ends beyond the rim.
        assert!(distance(on.centre, *p) > arm && distance(on.centre, *q) > on.radius, "{p:?} {q:?}");
    }
    // A gap reaching past the rim plus the extension leaves no room: no extension lines.
    let crowded = Mark { gap: Some(MarkSize::Fixed(100.0)), ..on };
    assert_eq!(crowded.segments(DEFAULT_TEXT_HEIGHT).len(), 2);
}

#[test]
fn line_font_extension_lines_are_cut_into_dashes_and_the_arms_stay_whole() {
    let mut d = doc();
    // Arms long enough that the dash would cut them too, if it were applied to them.
    let mark = Mark {
        size: MarkSize::Fixed(60.0),
        extension_lines: true,
        extension: Some(MarkSize::Fixed(200.0)),
        line_font: true,
        ..Mark::new([300.0, 400.0], 100.0)
    };
    add(&mut d, &NewCentre::new(0, Geometry::Mark(mark)), &Meta::default()).unwrap();
    let drawn = strokes(&d, &annot_dict(&d, 0));
    assert!(drawn.len() > 6, "{}", drawn.len());
    let segments = mark.segments(DEFAULT_TEXT_HEIGHT);
    let whole = |s: &[f64], (p, q): &(Point, Point)| close([s[0], s[1]], *p) && close([s[2], s[3]], *q);
    assert!(whole(&drawn[0], &segments[0]) && whole(&drawn[1], &segments[1]));
    // Every piece lies along an extension line, starting at one's start and ending at one's end.
    let ext = &segments[2..];
    assert!(ext.iter().all(|(p, _)| drawn.iter().any(|s| close([s[0], s[1]], *p))));
    assert!(ext.iter().all(|(_, q)| drawn.iter().any(|s| close([s[2], s[3]], *q))));
    assert_eq!(list(&d).0.len(), 1);
}

#[test]
fn without_the_line_font_the_same_extension_lines_are_drawn_whole() {
    let mut d = doc();
    let mark =
        Mark { size: MarkSize::Fixed(60.0), extension_lines: true, extension: Some(MarkSize::Fixed(200.0)), ..Mark::new([300.0, 400.0], 100.0) };
    add(&mut d, &NewCentre::new(0, Geometry::Mark(mark)), &Meta::default()).unwrap();
    let drawn = strokes(&d, &annot_dict(&d, 0));
    assert_eq!(drawn.len(), 6);
    for (s, (p, q)) in drawn.iter().zip(mark.segments(DEFAULT_TEXT_HEIGHT)) {
        assert!(close([s[0], s[1]], p) && close([s[2], s[3]], q), "{s:?}");
    }
}

#[test]
fn a_line_font_extension_too_fine_to_cut_in_512_pieces_is_drawn_whole() {
    let mut d = doc();
    // A 1.0125 pt cycle: just above the minimum, so about 490 pt of extension line needs more
    // than 512 pieces.
    let mark = Mark { extension_lines: true, extension: Some(MarkSize::Fixed(400.0)), line_font: true, ..Mark::new([300.0, 400.0], 100.0) };
    let new = NewCentre { line_type_scale: 0.0125, ..NewCentre::new(0, Geometry::Mark(mark)) };
    add(&mut d, &new, &Meta::default()).unwrap();
    let drawn = strokes(&d, &annot_dict(&d, 0));
    assert_eq!(drawn.len(), 6);
    for (s, (p, q)) in drawn.iter().zip(mark.segments(DEFAULT_TEXT_HEIGHT)) {
        assert!(close([s[0], s[1]], p) && close([s[2], s[3]], q), "{s:?}");
    }
}

#[test]
fn a_dash_cycle_under_one_point_is_refused_by_name() {
    let mut d = doc();
    let p = [10.0, 10.0];
    let line = |scale: f64, width: f64, standard: Standard| NewCentre {
        line_type_scale: scale,
        standard,
        style: Style { width, ..NewCentre::new(0, Geometry::Line { from: p, to: [300.0, 10.0] }).style },
        ..NewCentre::new(0, Geometry::Line { from: p, to: [300.0, 10.0] })
    };
    let fine_mark = Mark { extension_lines: true, line_font: true, ..Mark::new([200.0, 200.0], 50.0) };
    for new in [
        line(0.01, DEFAULT_WIDTH, Standard::Ansi),
        line(1.0, 0.02, Standard::Iso),
        NewCentre { line_type_scale: 0.01, ..NewCentre::new(0, Geometry::Mark(fine_mark)) },
    ] {
        assert_eq!(add(&mut d, &new, &Meta::default()), Err(Refusal::DashTooFine.into()), "{new:?}");
    }
    assert!(list(&d).0.is_empty());
    // A mark without the line font draws no dash, so its scale is not checked against it.
    let plain = NewCentre { line_type_scale: 0.01, ..NewCentre::new(0, Geometry::Mark(Mark::new([200.0, 200.0], 50.0))) };
    add(&mut d, &plain, &Meta::default()).unwrap();
    // Just above the minimum is drawn.
    add(&mut d, &line(1.0 / 80.0, DEFAULT_WIDTH, Standard::Ansi), &Meta::default()).unwrap();
}

#[test]
fn degenerate_or_absurd_centre_geometry_is_refused_before_anything_is_written() {
    let mut d = doc();
    let p = [10.0, 10.0];
    let flat = Mark::new([200.0, 200.0], 0.0);
    let bad = [
        NewCentre::new(0, Geometry::Line { from: p, to: p }),
        NewCentre::new(0, Geometry::Mark(flat)),
        NewCentre::new(0, Geometry::Mark(Mark { size: MarkSize::Fixed(f64::NAN), ..Mark::new(p, 5.0) })),
        NewCentre::new(0, Geometry::Line { from: p, to: [2e9, 10.0] }),
        NewCentre { line_type_scale: 0.0, ..NewCentre::new(0, Geometry::Line { from: p, to: [200.0, 10.0] }) },
        NewCentre { text_height: f64::INFINITY, ..NewCentre::new(0, Geometry::Mark(Mark::new(p, 5.0))) },
    ];
    for new in bad {
        assert!(add(&mut d, &new, &Meta::default()).is_err(), "{new:?}");
    }
    assert!(add(&mut d, &NewCentre::new(0, Geometry::Line { from: p, to: p }), &Meta::default()) == Err(Refusal::Degenerate.into()));
    assert!(list(&d).0.is_empty());
}

#[test]
fn mark_sizes_parse_their_own_tokens_and_refuse_undrawable_ones() {
    for size in [MarkSize::TextHeight(0.5), MarkSize::Fixed(9.0)] {
        assert_eq!(MarkSize::parse(&size.token()), Some(size));
    }
    for bad in ["fixed:-1", "text:0", "text:nan", "huge:3", "9"] {
        assert_eq!(MarkSize::parse(bad), None, "{bad}");
    }
}

#[test]
fn crossing_segments_through_the_apex_keep_to_the_picked_angle() {
    let a = PickedLine::new([-100.0, 0.0], [100.0, 0.0], Some([50.0, 0.0]));
    let b = PickedLine::new([0.0, -100.0], [0.0, 100.0], Some([0.0, 50.0]));
    let fit = centre_line(&a, &b, ParallelPolicy::default(), 9.0).unwrap();
    // Both segments run on past the apex; the line still starts there, in the picked angle.
    assert!(close(fit.from, [0.0, 0.0]), "{fit:?}");
    assert!(fit.to[0] > 0.0 && fit.to[1] > 0.0, "{fit:?}");
    assert!((fit.overlap - 100.0 * std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9, "{fit:?}");
}

#[test]
fn apex_picks_bisect_the_smaller_angle_whichever_way_a_line_runs() {
    // Both midpoints, the default picks, are the apex: no side was picked.
    let a = line(-100.0, 0.0, 100.0, 0.0);
    let heading = |b: PickedLine| {
        let fit = centre_line(&a, &b, ParallelPolicy::default(), 9.0).unwrap();
        assert!(matches!(fit.relation, Relation::Angled { degrees, .. } if (degrees - 45.0).abs() < 1e-9), "{fit:?}");
        unit(sub(fit.to, fit.from)).unwrap()
    };
    let (forward, reversed) = (heading(line(100.0, -100.0, -100.0, 100.0)), heading(line(-100.0, 100.0, 100.0, -100.0)));
    assert!(close(forward, reversed), "{forward:?} {reversed:?}");
    // Half the 45-degree angle from each line.
    let from_line = |d: Point| dot(forward, d).abs().clamp(-1.0, 1.0).acos().to_degrees();
    assert!((from_line([1.0, 0.0]) - 22.5).abs() < 1e-9, "{forward:?}");
    assert!((from_line([std::f64::consts::FRAC_1_SQRT_2, -std::f64::consts::FRAC_1_SQRT_2]) - 22.5).abs() < 1e-9, "{forward:?}");
}

#[test]
fn a_v_picked_at_its_apex_is_bisected_whichever_way_each_side_was_drawn() {
    let apex = Some([0.0, 0.0]);
    let side = |x: f64, y: f64, reversed: bool| {
        let (s, e) = if reversed { ([x, y], [0.0, 0.0]) } else { ([0.0, 0.0], [x, y]) };
        PickedLine::new(s, e, apex)
    };
    for (ra, rb) in [(false, false), (true, false), (false, true), (true, true)] {
        let fit = centre_line(&side(100.0, 0.0, ra), &side(80.0, 60.0, rb), ParallelPolicy::default(), 0.0).unwrap();
        let heading = unit(sub(fit.to, fit.from)).unwrap();
        assert!(close(heading, unit([180.0, 60.0]).unwrap()), "{ra} {rb}: {heading:?}");
    }
    // A side running a little past the apex still counts by its longer part.
    let past = PickedLine::new([100.0, 0.0], [-10.0, 0.0], apex);
    assert!(centre_line(&past, &side(80.0, 60.0, true), ParallelPolicy::default(), 0.0).is_ok());
}

#[test]
fn a_dash_fitted_under_the_minimum_cycle_is_drawn_solid() {
    // A 1-point nominal cycle passes the check, but on a 1.2-point line it would shrink to 0.72.
    let new = NewCentre { line_type_scale: 1.0 / 81.0, ..NewCentre::new(0, Geometry::Line { from: [10.0, 10.0], to: [11.2, 10.0] }) };
    assert!((new.nominal_dash().iter().sum::<f64>() - MIN_DASH_CYCLE).abs() < 1e-9);
    assert_eq!(new.fitted_dash(1.2), (Vec::new(), DashFit::SolidTooShort));
    let mut d = doc();
    let i = add(&mut d, &new, &Meta::default()).unwrap();
    let bs = annot_dict(&d, i).get(b"BS").map(|b| d.resolve(b).clone());
    assert!(bs.as_ref().and_then(|b| b.as_dict()).is_none_or(|b| b.get(b"D").is_none()), "{bs:?}");
}

#[test]
fn on_a_user_unit_page_the_text_height_limit_is_in_points() {
    let mark = |text_height: f64| NewCentre { user_unit: 2.0, text_height, ..NewCentre::new(0, Geometry::Mark(Mark::new([100.0, 100.0], 20.0))) };
    let mut d = doc();
    // 600 units are 1200 points on a /UserUnit 2 page, past the 1000-point limit.
    assert!(add(&mut d, &mark(600.0), &Meta::default()).is_err());
    assert!(add(&mut d, &mark(400.0), &Meta::default()).is_ok());
}

#[test]
fn on_a_user_unit_page_the_ansi_dash_and_its_minimum_stay_in_points() {
    let on = |user_unit: f64, line_type_scale: f64| NewCentre {
        user_unit,
        line_type_scale,
        ..NewCentre::new(0, Geometry::Line { from: [10.0, 10.0], to: [300.0, 10.0] })
    };
    assert_eq!(on(2.0, 1.0).nominal_dash(), vec![27.0, 4.5, 4.5, 4.5]);
    // A 1.5-point cycle is 0.75 units on a /UserUnit 2 page, and drawn.
    let mut d = doc();
    assert!(add(&mut d, &on(2.0, 1.5 / 81.0), &Meta::default()).is_ok());
    // A 0.9-point cycle is refused, though it is 1.8 units on a /UserUnit 0.5 page.
    assert_eq!(add(&mut d, &on(0.5, 0.9 / 81.0), &Meta::default()), Err(Refusal::DashTooFine.into()));
}

#[test]
fn a_pick_off_line_b_does_not_move_a_parallel_centre_line() {
    let a = line(100.0, 100.0, 300.0, 100.0);
    // Picked 3 points off line B, as a click usually lands.
    let b = PickedLine::new([150.0, 140.0], [350.0, 140.0], Some([250.0, 143.0]));
    let fit = centre_line(&a, &b, ParallelPolicy::default(), DEFAULT_OVERSHOOT).unwrap();
    assert!(close(fit.from, [150.0 - DEFAULT_OVERSHOOT, 120.0]) && close(fit.to, [300.0 + DEFAULT_OVERSHOOT, 120.0]), "{fit:?}");
    assert!(matches!(fit.relation, Relation::Parallel { distance } if (distance - 40.0).abs() < 1e-9), "{fit:?}");
    // Nor does it make collinear lines look parallel.
    let b = PickedLine::new([150.0, 0.0], [250.0, 0.0], Some([200.0, 2.0]));
    assert_eq!(centre_line(&line(0.0, 0.0, 100.0, 0.0), &b, ParallelPolicy::default(), 9.0), Err(Refusal::Collinear));
}

#[test]
fn a_fine_dash_is_not_refused_on_a_mark_whose_extension_lines_are_left_out() {
    let mut d = doc();
    // The gap reaches past the rim plus the extension, so no extension line, and no dash, is drawn.
    let crowded = Mark { extension_lines: true, line_font: true, gap: Some(MarkSize::Fixed(100.0)), ..Mark::new([200.0, 200.0], 50.0) };
    let new = NewCentre { line_type_scale: 0.01, ..NewCentre::new(0, Geometry::Mark(crowded)) };
    add(&mut d, &new, &Meta::default()).unwrap();
    assert_eq!(strokes(&d, &annot_dict(&d, 0)).len(), 2);
}

#[test]
fn a_pick_a_little_off_a_crossing_line_means_the_line_not_the_pick() {
    // Perpendicular lines, one pick 3pt off its line and 20pt from the crossing.
    let a = PickedLine::new([0.0, 0.0], [100.0, 0.0], Some([20.0, 3.0]));
    let b = PickedLine::new([0.0, 0.0], [0.0, 100.0], Some([0.0, 20.0]));
    let fit = centre_line(&a, &b, ParallelPolicy::default(), DEFAULT_OVERSHOOT).unwrap();
    assert!(matches!(fit.relation, Relation::Angled { degrees, .. } if (degrees - 90.0).abs() < 1e-9), "{fit:?}");
    let heading = (fit.to[1] - fit.from[1]).atan2(fit.to[0] - fit.from[0]).to_degrees();
    assert!((heading - 45.0).abs() < 1e-9, "the centre line is not tilted by the off-line pick: {heading}");
}

#[test]
fn a_rotated_square_corner_picked_at_its_apex_is_bisected_at_the_corner() {
    let (s, c) = 30f64.to_radians().sin_cos();
    let a = PickedLine::new([0.0, 0.0], [100.0 * c, 100.0 * s], Some([0.0, 0.0]));
    let b = PickedLine::new([0.0, 0.0], [-100.0 * s, 100.0 * c], Some([0.0, 0.0]));
    let fit = centre_line(&a, &b, ParallelPolicy::default(), DEFAULT_OVERSHOOT).unwrap();
    let heading = (fit.to[1] - fit.from[1]).atan2(fit.to[0] - fit.from[0]).to_degrees();
    assert!((heading - 75.0).abs() < 1e-6, "{heading}");
}

#[test]
fn a_saved_centre_line_with_an_absurd_coordinate_is_skipped_not_listed() {
    let mut d = doc();
    let p = [10.0, 10.0];
    add(&mut d, &NewCentre::new(0, Geometry::Line { from: p, to: [200.0, 10.0] }), &Meta::default()).unwrap();
    add(&mut d, &NewCentre::new(0, Geometry::Line { from: p, to: [10.0, 200.0] }), &Meta::default()).unwrap();
    let (annot_ref, _) = crate::annot(&d, 0, 0).unwrap();
    let bad = Object::Array([0.0, 0.0, 5e9, 0.0].map(Object::Real).to_vec());
    d.update_dict(annot_ref, |dict| dict.set(b"L".to_vec(), bad)).unwrap();
    let (listed, _) = list(&d);
    assert_eq!(listed.len(), 1, "only the sound line is listed: {listed:?}");
}
