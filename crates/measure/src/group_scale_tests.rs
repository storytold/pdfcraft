use super::*;
use crate::groups::{At, DEFAULT_GROUP, GroupEdit, apply, groups};
use crate::{MAX_POINTS, NewMeasurement, add, list};
use pdfcraft_annot::Style;
use pdfcraft_cos::{SaveOptions, write_full};
use pdfcraft_testkit::Pdf;
use std::sync::Arc;

fn doc(page_extra: &str) -> Document {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R {page_extra} >>"))
        .stream("", "");
    Document::open(Arc::new(pdf.build())).unwrap()
}
fn meta() -> Meta {
    Meta { date: Some("D:20261202120000Z".into()), id: "m".into() }
}
/// A 90-point vertical line at `x`, measured at 2 m per point.
fn measure(d: &mut Document, x: f64) -> At {
    let m = NewMeasurement {
        page: 0,
        kind: Kind::Distance,
        points: vec![[x, 10.0], [x, 100.0]],
        scale: Scale::new(2.0, "m", 2).unwrap(),
        style: Style::default(),
        label: String::new(),
        author: "A".into(),
    };
    At { page: 0, index: add(d, &m, &meta()).unwrap() }
}
fn group(d: &mut Document, name: &str, members: Vec<At>) -> u32 {
    let g = apply(d, &GroupEdit::Add { name: name.into() }, &meta()).unwrap();
    if !members.is_empty() {
        apply(d, &GroupEdit::Assign { group: g, members }, &meta()).unwrap();
    }
    g
}
fn annot(d: &Document, at: At) -> (ObjRef, Dict) {
    crate::annot(d, at.page, at.index).unwrap()
}
fn value(d: &Document, at: At) -> (f64, String) {
    let m = list(d).measurements.into_iter().find(|m| m.page == at.page && m.index == at.index).unwrap();
    (m.reading.value, m.scale.unit)
}
fn text(d: &Document, at: At, key: &[u8]) -> String {
    crate::text(d, &annot(d, at).1, key)
}
fn appearance(d: &Document, at: At) -> Option<Object> {
    annot(d, at).1.get(b"AP").cloned()
}
fn set(d: &mut Document, group: u32, scale: GroupScale) {
    apply(d, &GroupEdit::SetScale { group, scale }, &meta()).unwrap();
}
fn calibrated(per_point: f64, unit: Unit) -> GroupScale {
    GroupScale { state: ScaleState::Calibrated { per_point }, ..GroupScale::default().with_unit(unit) }
}
fn reopen(d: &Document) -> Document {
    Document::open(Arc::new(write_full(d, &SaveOptions::default()).unwrap())).unwrap()
}
fn listed(d: &Document, id: u32) -> crate::groups::GroupListing {
    groups(d).groups.into_iter().find(|g| g.id == id).unwrap()
}

#[test]
fn a_group_scale_measures_every_member_again_and_no_one_else() {
    let mut d = doc("");
    let (a, b, other, elsewhere) = (measure(&mut d, 10.0), measure(&mut d, 20.0), measure(&mut d, 30.0), measure(&mut d, 40.0));
    let g = group(&mut d, "Plan", vec![a, b]);
    let site = group(&mut d, "Site", vec![elsewhere]);
    set(&mut d, site, calibrated(0.25, Unit::Metre));
    let (before, ap_before) = (text(&d, a, b"PCMeasureValue"), appearance(&d, a));
    let (other_before, elsewhere_before) = (annot(&d, other).1, annot(&d, elsewhere).1);
    let later = Meta { date: Some("D:20261203120000Z".into()), ..meta() };
    apply(&mut d, &GroupEdit::SetScale { group: g, scale: calibrated(0.5, Unit::Metre) }, &later).unwrap();
    for m in [a, b] {
        let (v, unit) = value(&d, m);
        assert!((v - 45.0).abs() < 1e-9 && unit == "m", "90 pt at 0.5 m per point");
        assert_eq!(text(&d, m, b"Contents"), text(&d, m, b"PCMeasureValue"), "the shown value follows");
    }
    assert_ne!(text(&d, a, b"PCMeasureValue"), before);
    assert_ne!(appearance(&d, a), ap_before, "the drawn value is redrawn");
    assert_eq!(annot(&d, other).1, other_before, "a measurement in the default group is untouched");
    assert_eq!(annot(&d, elsewhere).1, elsewhere_before, "a measurement in another scaled group is untouched");
}

#[test]
fn a_unit_change_keeps_every_real_length() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    let metres = calibrated(0.5, Unit::Metre);
    set(&mut d, g, metres);
    let (m, _) = value(&d, a);
    set(&mut d, g, metres.with_unit(Unit::Millimetre));
    let (mm, unit) = value(&d, a);
    assert_eq!(unit, "mm");
    assert!((mm - m * 1000.0).abs() < 1e-6, "{mm} mm is not {m} m");
}

#[test]
fn true_size_measures_the_paper() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    set(&mut d, g, GroupScale { state: ScaleState::One, ..GroupScale::default().with_unit(Unit::Inch) });
    let (v, _) = value(&d, a);
    assert!((v - 1.25).abs() < 1e-9, "90 pt is 1.25 in, got {v}");
}

#[test]
fn calibrating_from_a_known_length_makes_that_line_read_it() {
    for (extra, user_unit) in [("", 1.0), ("/UserUnit 2", 2.0)] {
        let mut d = doc(extra);
        let (a, b) = (measure(&mut d, 10.0), measure(&mut d, 20.0));
        let g = group(&mut d, "Plan", vec![a, b]);
        let entry = ScaleEntry::Length { page: 0, from: [0.0, 0.0], to: [0.0, 45.0], length: 3.0, unit: Unit::Foot };
        apply(&mut d, &GroupEdit::Calibrate { group: g, entry }, &meta()).unwrap();
        let (v, unit) = value(&d, a);
        assert_eq!(unit, "ft");
        assert!((v - 6.0).abs() < 1e-9, "a line twice the calibrated one reads twice its length at UserUnit {user_unit}");
        let per_point = listed(&d, g).scale.unwrap().per_point().unwrap();
        assert!((per_point * 45.0 * user_unit - 3.0).abs() < 1e-9, "the stored scale is per point of paper");
    }
}

#[test]
fn calibrating_from_a_ratio() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    let entry = ScaleEntry::Ratio { paper: 1.0, real: 100.0, unit: Unit::Millimetre };
    assert_eq!(preview(entry, 1.0).unwrap().label, "1:100");
    apply(&mut d, &GroupEdit::Calibrate { group: g, entry }, &meta()).unwrap();
    let (v, _) = value(&d, a);
    assert!((v - 90.0 / 72.0 * 25.4 * 100.0).abs() < 1e-6, "90 pt at 1:100 is 3175 mm, got {v}");
}

#[test]
fn degenerate_calibrations_are_refused_and_change_nothing() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    let before = annot(&d, a).1;
    for entry in [
        ScaleEntry::Length { page: 0, from: [5.0, 5.0], to: [5.0, 5.0], length: 1.0, unit: Unit::Metre },
        ScaleEntry::Length { page: 0, from: [0.0, 0.0], to: [0.0, 10.0], length: 0.0, unit: Unit::Metre },
        ScaleEntry::Length { page: 7, from: [0.0, 0.0], to: [0.0, 10.0], length: 1.0, unit: Unit::Metre },
        ScaleEntry::Ratio { paper: 0.0, real: 1.0, unit: Unit::Metre },
        ScaleEntry::Ratio { paper: 1.0, real: f64::NAN, unit: Unit::Metre },
    ] {
        assert!(apply(&mut d, &GroupEdit::Calibrate { group: g, entry }, &meta()).is_err(), "{entry:?}");
    }
    assert_eq!(annot(&d, a).1, before);
}

#[test]
fn moving_a_measurement_measures_it_with_its_new_group() {
    let mut d = doc("");
    let (a, b) = (measure(&mut d, 10.0), measure(&mut d, 20.0));
    let plan = group(&mut d, "Plan", vec![]);
    set(&mut d, plan, calibrated(0.5, Unit::Metre));
    let unset = group(&mut d, "Unset", vec![]);
    apply(&mut d, &GroupEdit::Assign { group: plan, members: vec![a] }, &meta()).unwrap();
    assert!((value(&d, a).0 - 45.0).abs() < 1e-9);
    let kept = value(&d, a);
    apply(&mut d, &GroupEdit::Assign { group: unset, members: vec![a] }, &meta()).unwrap();
    assert_eq!(value(&d, a), kept, "a group with no scale leaves its members' own");
    // Deleting a group moves its members, and they take the scale of the group they land in.
    apply(&mut d, &GroupEdit::Assign { group: unset, members: vec![b] }, &meta()).unwrap();
    apply(&mut d, &GroupEdit::Delete { group: unset, move_to: Some(plan) }, &meta()).unwrap();
    assert!((value(&d, b).0 - 45.0).abs() < 1e-9);
}

#[test]
fn a_measurement_another_application_drew_keeps_its_value_and_is_reported() {
    let mut d = doc("");
    let (a, foreign) = (measure(&mut d, 10.0), measure(&mut d, 20.0));
    let r = annot(&d, foreign).0;
    d.update_dict(r, |x| {
        x.remove(b"PCMeasureValue");
    })
    .unwrap();
    let before = annot(&d, foreign).1;
    let g = group(&mut d, "Plan", vec![a, foreign]);
    set(&mut d, g, calibrated(0.5, Unit::Metre));
    assert_eq!(annot(&d, foreign).1, before);
    assert_eq!(listed(&d, g).kept, 1);
    assert_eq!(listed(&d, DEFAULT_GROUP).kept, 0);
}

#[test]
fn text_a_user_wrote_in_the_note_is_kept() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let r = annot(&d, a).0;
    d.update_dict(r, |x| x.set(b"Contents".to_vec(), PdfString::text("north wall"))).unwrap();
    let g = group(&mut d, "Plan", vec![a]);
    set(&mut d, g, calibrated(0.5, Unit::Metre));
    assert_eq!(text(&d, a, b"Contents"), "north wall");
}

#[test]
fn an_empty_note_shows_the_new_value() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let r = annot(&d, a).0;
    d.update_dict(r, |x| x.set(b"Contents".to_vec(), PdfString::text(""))).unwrap();
    let g = group(&mut d, "Plan", vec![a]);
    set(&mut d, g, calibrated(0.5, Unit::Metre));
    assert_eq!(text(&d, a, b"Contents"), text(&d, a, b"PCMeasureValue"));
}

#[test]
fn a_rectangle_held_as_its_own_object_still_widens_for_a_longer_value() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let r = annot(&d, a).0;
    let rect = annot(&d, a).1.get(b"Rect").cloned().unwrap();
    let held = d.add(rect.clone());
    d.update_dict(r, |x| x.set(b"Rect".to_vec(), Object::Ref(held))).unwrap();
    let g = group(&mut d, "Plan", vec![a]);
    set(&mut d, g, calibrated(1234.5678, Unit::Kilometre));
    let width = |o: &Object| o.as_array().map(|v| v[2].as_f64().unwrap() - v[0].as_f64().unwrap()).unwrap();
    let after = d.resolve(annot(&d, a).1.get(b"Rect").unwrap());
    assert!(width(&after) > width(&rect), "the longer value gets a wider box");
}

#[test]
fn a_fraction_group_is_written_without_decimal_places() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    set(&mut d, g, GroupScale { fraction: Fraction::Fraction { denominator: 16, reduce: true }, ..calibrated(0.25, Unit::Inch) });
    // Any later edit rewrites every group's entry.
    apply(&mut d, &GroupEdit::Add { name: "Site".into() }, &meta()).unwrap();
    let d = reopen(&d);
    let catalog = d.get(d.root().unwrap());
    let pieces = d.resolve(catalog.as_dict().unwrap().get(b"PieceInfo").unwrap());
    let piece = d.resolve(pieces.as_dict().unwrap().get(crate::groups::PIECE).unwrap());
    let private = d.resolve(piece.as_dict().unwrap().get(b"Private").unwrap());
    let list = d.resolve(private.as_dict().unwrap().get(b"Groups").unwrap());
    let entries = list.as_array().unwrap().iter().map(|o| d.resolve(o).as_dict().unwrap().clone());
    let entry = entries.into_iter().find(|e| e.get(b"Id").and_then(Object::as_int) == Some(i64::from(g))).unwrap();
    assert!(entry.get(b"Denom").is_some() && entry.get(b"Places").is_none(), "{entry:?}");
}

#[test]
fn fractions_feet_and_inches_and_a_decimal_comma_show_in_the_value() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    // 90 pt at 1/48 ft per point is 1.875 ft: 1 ft 10 1/2 in.
    set(&mut d, g, GroupScale { state: ScaleState::Calibrated { per_point: 1.0 / 48.0 }, ..GroupScale::default().with_unit(Unit::FeetInches) });
    let shown = text(&d, a, b"PCMeasureValue");
    assert!(shown.contains("ft") && shown.contains("in") && shown.contains("1/2"), "{shown}");
    // 90 pt at 0.505 m per point is 45.45 m.
    set(&mut d, g, GroupScale { comma: true, ..calibrated(0.505, Unit::Metre) });
    assert!(text(&d, a, b"PCMeasureValue").contains("45,45"), "{}", text(&d, a, b"PCMeasureValue"));
}

#[test]
fn the_scale_is_saved_in_the_shared_record_layout() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    let scale = GroupScale { fraction: Fraction::Fraction { denominator: 16, reduce: false }, ..calibrated(0.25, Unit::Inch) };
    set(&mut d, g, scale);
    let d = reopen(&d);
    assert_eq!(listed(&d, g).scale, Some(scale));
    let mut d = d;
    set(&mut d, g, GroupScale { state: ScaleState::One, ..scale });
    assert_eq!(listed(&reopen(&d), g).scale.map(|s| s.state), Some(ScaleState::One), "the new state replaces the old one");
}

#[test]
fn a_scale_that_cant_be_shown_is_refused() {
    let mut d = doc("");
    let g = group(&mut d, "Plan", vec![]);
    for bad in [
        calibrated(0.0, Unit::Metre),
        calibrated(f64::INFINITY, Unit::Metre),
        GroupScale { fraction: Fraction::Decimal { places: MAX_PLACES + 1 }, ..GroupScale::default() },
        GroupScale { fraction: Fraction::Fraction { denominator: 0, reduce: true }, ..GroupScale::default() },
    ] {
        assert!(apply(&mut d, &GroupEdit::SetScale { group: g, scale: bad }, &meta()).is_err(), "{bad:?}");
    }
    let too_small = ScaleEntry::Ratio { paper: 1.0, real: 1e-20, unit: Unit::Metre };
    assert!(preview(too_small, 1.0).is_err(), "a preview refuses what setting would refuse");
    assert_eq!(listed(&d, g).scale, Some(GroupScale::default()));
}

#[test]
fn a_stored_scale_that_cant_be_read_is_none_so_nothing_is_measured_with_a_guess() {
    let d = doc("");
    let mut calibrated_without_value = Dict::new();
    calibrated_without_value.set(b"Scale".to_vec(), Object::name("calibrated"));
    let mut unknown_unit = Dict::new();
    unknown_unit.set(b"Unit".to_vec(), PdfString::text("furlong"));
    let mut unknown_state = Dict::new();
    unknown_state.set(b"Scale".to_vec(), Object::name("sometimes"));
    let mut too_many_places = Dict::new();
    too_many_places.set(b"Places".to_vec(), Object::Int(i64::from(MAX_PLACES) + 1));
    let mut unknown_format = Dict::new();
    unknown_format.set(b"Frac".to_vec(), Object::name("roman"));
    for stored in [calibrated_without_value, unknown_unit, unknown_state, unknown_format, too_many_places] {
        assert_eq!(GroupScale::read(&d, &stored), None, "{stored:?}");
    }
}

#[test]
fn turning_a_setting_off_is_saved() {
    let mut d = doc("");
    let g = group(&mut d, "Plan", vec![]);
    let fraction = GroupScale { comma: true, fraction: Fraction::Fraction { denominator: 8, reduce: true }, ..calibrated(0.25, Unit::Inch) };
    set(&mut d, g, fraction);
    let mut d = reopen(&d);
    let plain = GroupScale { comma: false, fraction: Fraction::Decimal { places: 3 }, ..fraction };
    set(&mut d, g, plain);
    assert_eq!(listed(&reopen(&d), g).scale, Some(plain), "the comma and the fraction are gone from the saved record");
}

#[test]
fn a_member_the_scale_cant_measure_refuses_the_edit_and_is_named() {
    let mut d = doc("/UserUnit 2");
    let a = measure(&mut d, 10.0);
    let g = group(&mut d, "Plan", vec![a]);
    // Usable per point of paper, but past the scale limit once the page's UserUnit applies.
    let huge = calibrated(1e12, Unit::Metre);
    let refused = apply(&mut d, &GroupEdit::SetScale { group: g, scale: huge }, &meta());
    let message = refused.map(|_| String::new()).unwrap_or_else(|e| e.to_string());
    assert!(message.contains("measurement 1 on page 1"), "{message}");
}

#[test]
fn a_kept_member_does_not_refuse_a_scale_its_page_cant_hold() {
    let mut d = doc("/UserUnit 2");
    let foreign = measure(&mut d, 10.0);
    let r = annot(&d, foreign).0;
    d.update_dict(r, |x| {
        x.remove(b"PCMeasureValue");
    })
    .unwrap();
    let before = annot(&d, foreign).1;
    let g = group(&mut d, "Plan", vec![foreign]);
    // Past the scale limit on this page, but nothing in the group is measured with it.
    apply(&mut d, &GroupEdit::SetScale { group: g, scale: calibrated(1e12, Unit::Metre) }, &meta()).unwrap();
    assert_eq!(annot(&d, foreign).1, before);
    assert_eq!(listed(&d, g).kept, 1);
}

#[test]
fn a_stored_setting_of_the_wrong_type_is_unreadable_not_defaulted() {
    let d = doc("");
    let mut places_as_name = Dict::new();
    places_as_name.set(b"Places".to_vec(), Object::name("three"));
    let mut denominator_as_text = Dict::new();
    denominator_as_text.set(b"Frac".to_vec(), Object::name("fraction"));
    denominator_as_text.set(b"Denom".to_vec(), PdfString::text("8"));
    let mut format_as_text = Dict::new();
    format_as_text.set(b"Frac".to_vec(), PdfString::text("fraction"));
    let mut state_as_number = Dict::new();
    state_as_number.set(b"Scale".to_vec(), Object::Int(1));
    for stored in [places_as_name, denominator_as_text, format_as_text, state_as_number] {
        assert_eq!(GroupScale::read(&d, &stored), None, "{stored:?}");
    }
    let mut absent = Dict::new();
    absent.set(b"Frac".to_vec(), Object::name("fraction"));
    assert!(GroupScale::read(&d, &absent).is_some(), "an absent setting still takes its default");
}

#[test]
fn a_locked_member_refuses_the_scale_and_is_named() {
    let mut d = doc("");
    let (a, locked) = (measure(&mut d, 10.0), measure(&mut d, 20.0));
    let r = annot(&d, locked).0;
    d.update_dict(r, |x| x.set(b"F".to_vec(), Object::Int(4 | 128))).unwrap();
    let g = group(&mut d, "Plan", vec![a, locked]);
    let before = annot(&d, locked).1;
    let refused = apply(&mut d, &GroupEdit::SetScale { group: g, scale: calibrated(0.5, Unit::Metre) }, &meta());
    let message = refused.map(|_| String::new()).unwrap_or_else(|e| e.to_string());
    assert!(message.contains("measurement 2 on page 1") && message.contains("locked"), "{message}");
    assert_eq!(annot(&d, locked).1, before, "the locked measurement is not rewritten");
}

/// A convex `MAX_POINTS`-gon area measured on page 1: its boundary check costs every pair of edges.
fn big_area(d: &mut Document) -> At {
    let n = MAX_POINTS;
    let points = (0..n)
        .map(|i| {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            [300.0 + 100.0 * a.cos(), 400.0 + 100.0 * a.sin()]
        })
        .collect();
    let m = NewMeasurement {
        page: 0,
        kind: Kind::Area,
        points,
        scale: Scale::new(2.0, "m", 2).unwrap(),
        style: Style::default(),
        label: String::new(),
        author: "A".into(),
    };
    At { page: 0, index: add(d, &m, &meta()).unwrap() }
}

/// 13 maximal areas are 54 million edge pairs: past the listing's bound, so the kept count stops
/// and says so, and a scale that would check them all is refused.
#[test]
fn the_kept_count_and_a_scale_change_are_bounded_by_the_work_they_do() {
    let mut d = doc("");
    let areas: Vec<At> = (0..13).map(|_| big_area(&mut d)).collect();
    let g = group(&mut d, "Plan", areas.clone());
    let listed_groups = groups(&d);
    assert!(listed_groups.kept_incomplete);
    let plan = listed_groups.groups.into_iter().find(|l| l.id == g).unwrap();
    assert_eq!(plan.members.len(), areas.len(), "every member is still listed");
    assert_eq!(plan.kept, 0);
    let refused = apply(&mut d, &GroupEdit::SetScale { group: g, scale: calibrated(0.5, Unit::Metre) }, &meta());
    assert!(refused.is_err());
    let mut few = doc("");
    let one = big_area(&mut few);
    let small = group(&mut few, "Plan", vec![one]);
    assert!(!groups(&few).kept_incomplete, "one area is well inside the bound");
    set(&mut few, small, calibrated(0.5, Unit::Metre));
}

/// A group without a scale changes no member: moving maximal areas into it and setting it to never
/// check none of their geometry, so no work bound can be reached.
#[test]
fn a_group_without_a_scale_checks_no_member_geometry() {
    let mut d = doc("");
    let areas: Vec<At> = (0..3).map(|_| big_area(&mut d)).collect();
    CHECKED.with(|c| c.set(0));
    let g = group(&mut d, "Plan", areas);
    set(&mut d, g, GroupScale::default());
    assert_eq!(CHECKED.with(std::cell::Cell::get), 0);
}

/// Work is charged before a member's geometry is checked, so members kept as drawn because that
/// check fails still count: 13 maximal areas whose vertices can't be read refuse a scale change.
#[test]
fn members_kept_as_drawn_count_toward_the_work_bound() {
    let mut d = doc("");
    let areas: Vec<At> = (0..13).map(|_| big_area(&mut d)).collect();
    let g = group(&mut d, "Plan", areas.clone());
    for &at in &areas {
        let r = annot(&d, at).0;
        d.update_dict(r, |x| {
            if let Some(Object::Array(v)) = x.get(b"Vertices").cloned() {
                x.set(b"Vertices".to_vec(), Object::Array(v.into_iter().skip(1).collect()));
            }
        })
        .unwrap();
        assert_eq!(redrawable(&d, r), Member::Kept, "an odd vertex count is kept as drawn");
    }
    let refused = apply(&mut d, &GroupEdit::SetScale { group: g, scale: calibrated(0.5, Unit::Metre) }, &meta());
    assert!(refused.is_err(), "{refused:?}");
}

fn shape(d: &mut Document, kind: Kind, points: Vec<Point>) -> At {
    let m = NewMeasurement {
        page: 0,
        kind,
        points,
        scale: Scale::new(2.0, "m", 2).unwrap(),
        style: Style::default(),
        label: String::new(),
        author: "A".into(),
    };
    At { page: 0, index: add(d, &m, &meta()).unwrap() }
}

#[test]
fn a_radius_and_a_diameter_take_the_group_scale_and_an_angle_keeps_its_value() {
    let mut d = doc("");
    let rim = vec![[350.0, 400.0], [300.0, 450.0], [250.0, 400.0]];
    let (radius, diameter) = (shape(&mut d, Kind::Radius, rim.clone()), shape(&mut d, Kind::Diameter, rim));
    let angle = shape(&mut d, Kind::Angle, vec![[100.0, 100.0], [50.0, 50.0], [150.0, 50.0]]);
    let (r_before, a_before) = (value(&d, radius).0, value(&d, angle).0);
    let angle_before = annot(&d, angle).1;
    let g = group(&mut d, "Plan", vec![radius, diameter, angle]);
    set(&mut d, g, calibrated(0.5, Unit::Metre));
    let (r, dia) = (value(&d, radius), value(&d, diameter));
    assert!((r.0 - r_before * 0.25).abs() < 1e-6 && r.1 == "m", "a radius is a length: 2 m per point became 0.5");
    assert!((dia.0 - 2.0 * r.0).abs() < 1e-6, "a diameter is twice its radius at the new scale");
    for m in [radius, diameter] {
        assert_eq!(text(&d, m, b"Contents"), text(&d, m, b"PCMeasureValue"), "the shown value follows");
        let prefix = if m == radius { "R " } else { "\u{d8} " };
        assert!(text(&d, m, b"PCMeasureValue").starts_with(prefix), "still labelled as a radius or diameter");
        assert!(list(&d).measurements.iter().any(|x| x.index == m.index && crate::circle::is_circular(x.reading.kind)), "still a circle");
    }
    assert_eq!(annot(&d, angle).1, angle_before, "an angle has no length, so the scale leaves it untouched");
    assert!((value(&d, angle).0 - a_before).abs() < 1e-9);
    assert_eq!(listed(&d, g).kept, 0, "an angle is not reported as kept as drawn");
    let d = reopen(&d);
    assert!((value(&d, radius).0 - r.0).abs() < 1e-9 && (value(&d, angle).0 - a_before).abs() < 1e-9);
}

#[test]
fn a_damaged_group_record_refuses_a_scale_and_changes_nothing() {
    let mut d = doc("");
    let a = measure(&mut d, 10.0);
    let mut private = Dict::new();
    private.set(b"Groups".to_vec(), Object::Int(5));
    let mut piece = Dict::new();
    piece.set(b"LastModified".to_vec(), Object::String(PdfString::text("D:2026")));
    piece.set(b"Private".to_vec(), Object::Dict(private));
    let mut pieces = Dict::new();
    pieces.set(crate::groups::PIECE.to_vec(), Object::Dict(piece));
    let root = d.root().unwrap();
    d.update_dict(root, |c| c.set(b"PieceInfo".to_vec(), Object::Dict(pieces))).unwrap();
    assert!(groups(&d).read_only);
    let before = (d.get(root), annot(&d, a).1, value(&d, a));
    let scale = apply(&mut d, &GroupEdit::SetScale { group: DEFAULT_GROUP, scale: calibrated(4.0, Unit::Metre) }, &meta());
    assert!(scale.is_err());
    let ratio = ScaleEntry::Ratio { paper: 1.0, real: 50.0, unit: Unit::Millimetre };
    assert!(apply(&mut d, &GroupEdit::Calibrate { group: DEFAULT_GROUP, entry: ratio }, &meta()).is_err());
    assert_eq!((d.get(root), annot(&d, a).1, value(&d, a)), before, "the record and the measurement are as they were");
}
