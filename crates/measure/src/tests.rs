use super::*;
use pdfcraft_cos::{SaveOptions, write_full};
use pdfcraft_testkit::Pdf;
use std::sync::Arc;
fn fixture(content: &str, attrs: &str, extra: &[&str]) -> Document {
    fixture_with("4 0 R", content, attrs, extra)
}
fn fixture_with(contents: &str, content: &str, attrs: &str, extra: &[&str]) -> Document {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents {contents} /Resources << /XObject << /Nested 5 0 R >> >> {attrs} >>"))
        .stream("", content)
        .objs(extra);
    Document::open(Arc::new(pdf.build())).unwrap()
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-8, "{a} != {b}");
}
fn new(kind: Kind, points: Vec<Point>) -> NewMeasurement {
    NewMeasurement {
        page: 0,
        kind,
        points,
        scale: Scale::new(2.0, "m", 3).unwrap(),
        style: Style { color: [0.0, 0.47, 0.84], ..Style::default() },
        label: "Room 1".into(),
        author: "A".into(),
    }
}
#[test]
fn calibrated_lengths_concave_areas_and_axis_scales() {
    let scale = Scale::calibrate([20.0, 30.0], [23.0, 34.0], 10.0, "m", 3).unwrap();
    let distance = reading(Kind::Distance, &[[20.0, 30.0], [23.0, 34.0]], &scale).unwrap();
    close(distance.value, 10.0);
    close(distance.delta_x, 6.0);
    close(distance.delta_y, 8.0);
    assert_eq!(distance.label, "10.000 m");
    let path = [[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [0.0, 0.0]];
    close(reading(Kind::Perimeter, &path, &scale).unwrap().value, 24.0);
    let concave = [[1e8, 1e8], [1e8 + 3.0, 1e8], [1e8 + 3.0, 1e8 + 1.0], [1e8 + 1.0, 1e8 + 1.0], [1e8 + 1.0, 1e8 + 3.0], [1e8, 1e8 + 3.0]];
    close(reading(Kind::Area, &concave, &scale).unwrap().value, 20.0);
    let reversed: Vec<_> = concave.into_iter().rev().collect();
    close(reading(Kind::Area, &reversed, &scale).unwrap().value, 20.0);
    let anisotropic = Scale { y: 3.0, ..Scale::new(2.0, "m", 2).unwrap() };
    close(reading(Kind::Distance, &[[0.0, 0.0], [3.0, 4.0]], &anisotropic).unwrap().value, 180f64.sqrt());
    close(reading(Kind::Area, &[[0.0, 0.0], [3.0, 0.0], [3.0, 4.0]], &anisotropic).unwrap().value, 36.0);
}
#[test]
fn viewport_precedence_first_point_user_unit_and_roundtrip() {
    let mut d = fixture("", "/UserUnit 2 /Rotate 90 /CropBox [10 20 210 320]", &[]);
    close(scale_at(&d, 0, [50.0, 50.0]).unwrap().x, 2.0 / 72.0);
    set_scale(&mut d, 0, [10.0, 20.0, 210.0, 320.0], "large", &Scale::new(1.0, "m", 2).unwrap()).unwrap();
    set_scale(&mut d, 0, [20.0, 30.0, 50.0, 60.0], "detail", &Scale::new(10.0, "m", 4).unwrap()).unwrap();
    close(scale_at(&d, 0, [25.0, 35.0]).unwrap().x, 10.0);
    close(scale_at(&d, 0, [100.0, 100.0]).unwrap().x, 1.0);
    // An annotation carries the chosen scale even when its second point leaves the viewport.
    let mut m = new(Kind::Distance, vec![[25.0, 35.0], [100.0, 35.0]]);
    m.scale = scale_at(&d, 0, m.points[0]).unwrap();
    add(&mut d, &m, &Meta { date: None, id: "measure".into() }).unwrap();
    let bytes = write_full(&d, &SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(bytes)).unwrap();
    let measurements = list(&reopened).measurements;
    close(measurements[0].reading.value, 750.0);
    assert_eq!(measurements[0].id, "measure");
    assert_eq!(scale_at(&reopened, 0, [25.0, 35.0]).unwrap().precision, 4);
}
#[test]
fn standard_annotations_captions_restyle_move_and_unknown_keys() {
    let mut d = fixture("", "", &[]);
    let meta = Meta { date: None, id: String::new() };
    for m in [
        new(Kind::Distance, vec![[0.0, 0.0], [3.0, 4.0]]),
        new(Kind::Perimeter, vec![[20.0, 0.0], [23.0, 0.0], [23.0, 4.0]]),
        new(Kind::Area, vec![[40.0, 0.0], [43.0, 0.0], [43.0, 4.0]]),
    ] {
        add(&mut d, &m, &meta).unwrap();
    }
    assert_eq!(list(&d).measurements.iter().map(|m| m.reading.value).collect::<Vec<_>>(), vec![10.0, 14.0, 24.0]);
    let (r, dict) = annot(&d, 0, 0).unwrap();
    assert_eq!(dict.name(b"IT"), Some(&b"LineDimension"[..]));
    d.update_dict(r, |d| d.set(b"VendorKey".to_vec(), Object::Int(42))).unwrap();
    pdfcraft_annot::set_style(&mut d, 0, 0, pdfcraft_annot::StyleChange::new(Some([1.0, 0.0, 0.0]), None, Some(2.0), None), &meta).unwrap();
    let (_, dict) = annot(&d, 0, 0).unwrap();
    assert_eq!(dict.int(b"VendorKey"), Some(42));
    let ap = d.resolve(dict.get(b"AP").unwrap());
    let normal = d.resolve(ap.as_dict().unwrap().get(b"N").unwrap());
    let Object::Stream(stream) = normal.as_ref() else { panic!("appearance missing") };
    let stream = String::from_utf8(stream.decoded().unwrap()).unwrap();
    assert!(stream.contains("(10.000 m) Tj"), "{stream}");
    pdfcraft_annot::move_annotation(&mut d, 0, 0, 50.0, 60.0, &meta).unwrap();
    assert_eq!(list(&d).measurements[0].points, vec![[50.0, 60.0], [53.0, 64.0]]);
    close(list(&d).measurements[0].reading.value, 10.0);
}
#[test]
fn rejects_invalid_geometry_and_unsupported_scales() {
    let mut d = fixture("", "", &[]);
    for points in [vec![[f64::NAN, 0.0], [2.0, 0.0]], vec![[0.0, 0.0]; 2], vec![[0.0, 0.0], [1e10, 0.0]]] {
        assert!(add(&mut d, &new(Kind::Distance, points), &Meta::default()).is_err());
    }
    assert!(add(&mut d, &new(Kind::Area, vec![[0.0, 0.0], [2.0, 2.0], [0.0, 2.0], [2.0, 0.0]]), &Meta::default()).is_err());
    assert!(Scale::new(f64::INFINITY, "m", 2).is_err());
    assert!(Scale::new(1.0, "m", 7).is_err());
    assert!(Scale::calibrate([0.0; 2], [0.0; 2], 1.0, "m", 2).is_err());
    let mut dict = Scale::default().dictionary().unwrap();
    dict.set(b"Subtype".to_vec(), Object::name("GEO"));
    assert!(Scale::read(&d, &Object::Dict(dict)).unwrap_err().to_string().contains("rectilinear"));
    assert!(set_scale(&mut d, 0, [0.0; 4], "bad", &Scale::default()).is_err());
}
#[test]
fn filled_open_triangle_snaps_to_closing_edge() {
    for (op, closed) in [("f", true), ("F", true), ("f*", true), ("B", true), ("B*", true), ("h f", true), ("S", false)] {
        let d = fixture(&format!("40 50 m 160 50 l 100 170 l {op}"), "", &[]);
        let paths = snap::geometry(&d, 0).unwrap();
        assert_eq!(paths.segment_count(), if closed { 3 } else { 2 }, "{op}");
        let hit = paths.snap([70.0, 110.0], 5.0, snap::SnapOptions::default()).unwrap();
        assert_eq!(hit.is_some(), closed, "{op}");
    }
}
#[test]
fn snap_paths_endpoints_midpoints_and_intersections() {
    let d = fixture("10 20 m 110 20 l S 60 0 m 60 80 l S 10 100 100 40 re S", "", &[]);
    let paths = snap::geometry(&d, 0).unwrap();
    assert_eq!(paths.segment_count(), 6);
    let opts = snap::SnapOptions::default();
    let hit = paths.snap([11.0, 20.0], 3.0, opts).unwrap().unwrap();
    assert_eq!(hit.kind, snap::SnapKind::Endpoint);
    assert_eq!(hit.point, [10.0, 20.0]);
    let hit = paths.snap([60.0, 41.0], 3.0, opts).unwrap().unwrap();
    assert_eq!(hit.kind, snap::SnapKind::Midpoint);
    assert_eq!(hit.point, [60.0, 40.0]);
    let hit = paths.snap([59.0, 21.0], 3.0, snap::SnapOptions { midpoints: false, ..opts }).unwrap().unwrap();
    assert_eq!(hit.kind, snap::SnapKind::Intersection);
    assert_eq!(hit.point, [60.0, 20.0]);
    let hit = paths.snap([32.0, 22.0], 3.0, opts).unwrap().unwrap();
    assert_eq!(hit.kind, snap::SnapKind::Path);
    assert_eq!(hit.point, [32.0, 20.0]);
    assert!(paths.snap([200.0, 200.0], 3.0, opts).unwrap().is_none());
    assert!(paths.snap([f64::NAN, 0.0], 3.0, opts).is_err());
}
#[test]
fn filled_open_subpath_offers_the_same_snap_edges_as_explicit_close() {
    let open = fixture("40 50 m 160 50 l 100 170 l f", "", &[]);
    let closed = fixture("40 50 m 160 50 l 100 170 l h f", "", &[]);
    let stroke = fixture("40 50 m 160 50 l 100 170 l S", "", &[]);
    let filled = snap::geometry(&open, 0).unwrap();
    let explicit = snap::geometry(&closed, 0).unwrap();
    let stroked = snap::geometry(&stroke, 0).unwrap();

    assert!(filled.segments().eq(explicit.segments()));
    assert_eq!(filled.segment_count(), 3);
    assert_eq!(stroked.segment_count(), 2);
    let paths_only = snap::SnapOptions { endpoints: false, midpoints: false, intersections: false, paths: true };
    let hit = filled.snap([55.0, 80.0], 5.0, paths_only).unwrap().unwrap();
    assert_eq!(hit.kind, snap::SnapKind::Path);
    assert_eq!(hit.point, [55.0, 80.0]);
    assert!(stroked.snap([55.0, 80.0], 5.0, paths_only).unwrap().is_none());
}

#[test]
fn fills_close_all_open_subpaths_but_strokes_do_not() {
    let triangles = "0 0 m 20 0 l 10 20 l 40 0 m 60 0 l 50 20 l";
    for paint in ["f", "F", "f*", "B", "B*", "b", "b*"] {
        let doc = fixture(&format!("{triangles} {paint}"), "", &[]);
        let geometry = snap::geometry(&doc, 0).unwrap();
        assert_eq!(geometry.segment_count(), 6, "{paint}");
        assert!(geometry.segments().any(|s| s == [[10.0, 20.0], [0.0, 0.0]]), "{paint}");
        assert!(geometry.segments().any(|s| s == [[50.0, 20.0], [40.0, 0.0]]), "{paint}");
    }
    let stroked = fixture(&format!("{triangles} S"), "", &[]);
    assert_eq!(snap::geometry(&stroked, 0).unwrap().segment_count(), 4);
}

/// The y of each horizontal line that can be snapped to while the objects in `hidden` are off: the
/// content draws one line at each y.
fn lines_shown(d: &Document, hidden: &[u32]) -> Vec<f64> {
    let hidden = hidden.iter().map(|n| ObjRef::new(*n, 0)).collect();
    snap::geometry_shown(d, 0, snap::Limits::DEFAULT, &hidden).unwrap().segments().map(|[a, _]| a[1]).collect()
}
/// A page whose `/Properties` name the layers 5 and 6 (`/A`, `/B`) and a membership dictionary (`/M`).
fn layered(content: &str, membership: &str) -> Document {
    let form = |attrs: &str, y: u32| {
        let body = format!("0 {y} m 50 {y} l S");
        format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] {attrs} /Length {} >>\nstream\n{body}\nendstream", body.len())
    };
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj(
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /A 5 0 R /B 6 0 R /M 7 0 R >> \
             /XObject << /Plain 8 0 R /OnA 9 0 R >> >> >>",
        )
        .stream("", content)
        .obj("<< /Type /OCG /Name (A) >>")
        .obj("<< /Type /OCG /Name (B) >>")
        .obj(membership)
        .obj(form("", 80))
        .obj(form("/OC 5 0 R", 90));
    Document::open(Arc::new(pdf.build())).unwrap()
}
#[test]
fn nothing_on_a_hidden_layer_can_be_snapped_to() {
    let line = |y: u32| format!("0 {y} m 50 {y} l S");
    let content = format!(
        "{} /OC /A BDC {} /Span << /MCID 0 >> BDC {} EMC {} /OC /B BDC {} EMC /Plain Do EMC {} /OC /B BDC {} EMC /Artifact BMC {} EMC /Plain Do /OnA Do",
        line(1),
        line(2),
        line(3),
        line(4),
        line(5),
        line(6),
        line(7),
        line(8)
    );
    let d = layered(&content, "null");
    let all = [1.0, 2.0, 3.0, 4.0, 5.0, 80.0, 6.0, 7.0, 8.0, 80.0, 90.0];
    assert_eq!(lines_shown(&d, &[]), all);
    assert!(snap::geometry(&d, 0).unwrap().segments().map(|[a, _]| a[1]).eq(all));
    // The whole block goes, blocks inside it and forms drawn in it too, and nothing after it.
    assert_eq!(lines_shown(&d, &[5]), [1.0, 6.0, 7.0, 8.0, 80.0]);
    assert_eq!(lines_shown(&d, &[6]), [1.0, 2.0, 3.0, 4.0, 80.0, 6.0, 8.0, 80.0, 90.0]);
    // What moves the drawing still does so on a hidden layer.
    let d = layered("/OC /A BDC 1 0 0 1 0 10 cm 0 2 m 50 2 l S EMC 0 3 m 50 3 l S", "null");
    assert_eq!(lines_shown(&d, &[5]), [13.0]);
    // A stray end closes nothing.
    let d = layered("EMC /OC /A BDC 0 2 m 50 2 l S EMC EMC 0 3 m 50 3 l S", "null");
    assert_eq!(lines_shown(&d, &[5]), [3.0]);
}
/// The renderer hides a marked block by its property list, whatever its tag.
#[test]
fn a_layer_mark_counts_under_any_tag_and_as_a_dictionary() {
    for (mark, shown) in [
        ("/Span /A BDC", false),
        ("/Span << /OC 5 0 R >> BDC", false),
        ("/OC << /OC 7 0 R >> BDC", false),
        ("/Span /B BDC", true),
        ("/Span << /OC 6 0 R >> BDC", true),
        ("/Span << /MCID 0 >> BDC", true),
    ] {
        let d = layered(&format!("{mark} 0 3 m 50 3 l S EMC"), "<< /Type /OCMD /OCGs [5 0 R] >>");
        assert_eq!(!lines_shown(&d, &[5]).is_empty(), shown, "{mark}");
    }
}
/// A form can hold its membership dictionary in place.
#[test]
fn a_form_with_a_membership_dictionary_in_place_follows_it() {
    let form =
        |oc: &str| format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /OC {oc} /Length 16 >>\nstream\n0 3 m 50 3 l S   \nendstream");
    for (oc, shown) in [
        ("<< /Type /OCMD /OCGs [5 0 R] >>", false),
        ("<< /OCGs 5 0 R >>", false),
        ("<< /Type /OCMD /OCGs [5 0 R] /P /AllOff >>", true),
        ("<< /Type /OCMD /VE [/Not 5 0 R] >>", true),
    ] {
        let pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << >> >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /F 6 0 R >> >> >>")
            .stream("", "/F Do /F Do")
            .obj("<< /Type /OCG /Name (A) >>")
            .obj(form(oc));
        let d = Document::open(Arc::new(pdf.build())).unwrap();
        assert_eq!(lines_shown(&d, &[5]).len(), if shown { 2 } else { 0 }, "{oc}");
    }
}
/// The renderer skips a `BMC` or `BDC` without its operands, so the next `EMC` closes the layer.
#[test]
fn a_mark_without_its_operands_opens_nothing() {
    for (mark, shown) in [
        ("42 BMC", true),
        ("BMC", true),
        ("/P BDC", true),
        ("(x) << >> BDC", true),
        ("/P BMC", false),
        ("(x) /P BMC", false),
        ("/P << >> BDC", false),
        ("(x) /P /Q BDC", false),
    ] {
        let d = layered(&format!("/OC /A BDC {mark} EMC 0 3 m 50 3 l S"), "null");
        assert_eq!(!lines_shown(&d, &[5]).is_empty(), shown, "{mark}");
    }
}
#[test]
fn a_membership_dictionary_hides_what_its_policy_says() {
    // Shown with: neither layer off, A off, both off.
    for (policy, shown) in [
        ("", [true, true, false]),
        ("/P /AnyOn", [true, true, false]),
        ("/P /AllOn", [true, false, false]),
        ("/P /AnyOff", [false, true, true]),
        ("/P /AllOff", [false, false, true]),
        ("/P /Unknown", [true, true, false]),
        // A visibility expression decides, unless it can't be read.
        ("/VE [/Not 5 0 R]", [false, true, true]),
        ("/VE [/And [/Not 5 0 R] 6 0 R]", [false, true, false]),
        ("/P /AllOn /VE [/Or 5 0 R 6 0 R]", [true, true, false]),
        ("/VE null", [true, true, false]),
        ("/VE [/Or]", [true, true, false]),
        ("/VE [/Xor 5 0 R]", [true, true, false]),
        ("/VE [/Not 5 0 R 6 0 R]", [true, true, false]),
        ("/VE [/Not 4 0 R]", [true, true, false]),
    ] {
        let d = layered("/OC /M BDC 0 2 m 50 2 l S EMC", &format!("<< /Type /OCMD /OCGs [5 0 R 6 0 R] {policy} >>"));
        for (hidden, shown) in [&[][..], &[5], &[5, 6]].into_iter().zip(shown) {
            assert_eq!(!lines_shown(&d, hidden).is_empty(), shown, "{policy:?} with {hidden:?} off");
        }
    }
    let d = layered("/OC /M BDC 0 2 m 50 2 l S EMC", "<< /Type /OCMD /OCGs 5 0 R >>");
    assert!(lines_shown(&d, &[5]).is_empty(), "one group, not in an array");
}
/// Membership dictionaries can share one list of groups, which is read once: each still follows its own policy.
#[test]
fn membership_dictionaries_sharing_their_groups_keep_their_policies() {
    let line = |mark: &str, y: u32| format!("/OC /{mark} BDC 0 {y} m 50 {y} l S EMC ");
    let shared = |policy: &str| format!("<< /Type /OCMD /OCGs 9 0 R /P /{policy} >>");
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 100 100] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /Any 7 0 R /All 8 0 R /None 10 0 R >> >> >>")
        .stream("", line("Any", 1) + &line("All", 2) + &line("None", 3))
        .obj("<< /Type /OCG /Name (A) >>")
        .obj("<< /Type /OCG /Name (B) >>")
        .obj(shared("AnyOn"))
        .obj(shared("AllOn"))
        .obj("[5 0 R 6 0 R]")
        .obj("<< /Type /OCMD /OCGs 11 0 R /P /AnyOn >>")
        .obj("[]");
    let d = Document::open(Arc::new(pdf.build())).unwrap();
    assert_eq!(lines_shown(&d, &[]), [1.0, 2.0, 3.0]);
    assert_eq!(lines_shown(&d, &[5]), [1.0, 3.0]);
    assert_eq!(lines_shown(&d, &[5, 6]), [3.0], "a list without a group hides nothing");
}
#[test]
fn nested_forms_transforms_curves_and_cycles_are_bounded() {
    let body = "0 0 m 10 0 l S 0 0 m 0 10 10 10 10 0 c S /Nested Do";
    let form = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 10 10] /Matrix [2 0 0 3 0 0] /Resources << /XObject << /Nested 5 0 R >> >> /Length {} >>\nstream\n{body}\nendstream",
        body.len()
    );
    let d = fixture("q 1 0 0 1 100 200 cm /Nested Do Q", "", &[&form]);
    let geometry = snap::geometry(&d, 0).unwrap();
    assert_eq!(geometry.segments().next(), Some([[100.0, 200.0], [120.0, 200.0]]));
    assert!(geometry.endpoints().any(|p| p == [120.0, 200.0]));
    assert!(geometry.midpoints().any(|p| p == [110.0, 222.5]));
    assert!(geometry.segment_count() > 4 && geometry.segment_count() < 200);
    let d = fixture(&"0 0 m 1 1 l S ".repeat(20_001), "", &[]);
    assert!(snap::geometry_with_limits(&d, 0, SMALL).unwrap().truncated);
}
#[test]
fn measurement_csv_quotes_newlines_and_blocks_formula_cells() {
    let mut d = fixture("", "", &[]);
    let mut m = new(Kind::Distance, vec![[0.0, 0.0], [3.0, 4.0]]);
    m.label = "=SUM(1,2)\n\"room\"".into();
    m.author = "  @cmd".into();
    add(&mut d, &m, &Meta::default()).unwrap();
    let csv = csv(&list(&d).measurements);
    assert!(csv.contains("\"'=SUM(1,2)\n\"\"room\"\"\""));
    assert!(csv.contains("\"'  @cmd\""));
    assert!(csv.starts_with("Page,Index,Type,Value"));
}

#[test]
fn coordinates_roundtrip_for_crop_rotation_and_user_unit() {
    for rotation in [0, 90, 180, 270] {
        let d = fixture("", &format!("/UserUnit 2 /Rotate {rotation} /CropBox [10 20 210 320]"), &[]);
        for view in [[0.0, 0.0], [37.125, 81.375], [123.0, 175.0]] {
            let user = view_to_user(&d, 0, view).unwrap();
            let actual = user_to_view(&d, 0, user).unwrap();
            close(actual[0], view[0]);
            close(actual[1], view[1]);
        }
        let a = view_to_user(&d, 0, [10.0, 20.0]).unwrap();
        let b = view_to_user(&d, 0, [70.0, 100.0]).unwrap();
        let scale = scale_at(&d, 0, a).unwrap();
        close(reading(Kind::Distance, &[a, b], &scale).unwrap().value, 100.0 / 72.0);
    }
}

#[test]
fn zero_decimal_scale_uses_standard_rounding_format() {
    let d = fixture("", "", &[]);
    let scale = Scale::new(1.0, "m", 0).unwrap();
    let dict = scale.dictionary().unwrap();
    let first = dict.get(b"D").unwrap().as_array().unwrap()[0].as_dict().unwrap();
    assert_eq!(first.name(b"F"), Some(&b"R"[..]));
    assert_eq!(Scale::read(&d, &Object::Dict(dict)).unwrap(), scale);
}

#[test]
fn imported_measurement_appearance_is_not_silently_replaced() {
    let mut d = fixture("", "", &[]);
    add(&mut d, &new(Kind::Distance, vec![[10.0, 20.0], [40.0, 60.0]]), &Meta::default()).unwrap();
    let (r, dict) = annot(&d, 0, 0).unwrap();
    let original = dict.get(b"AP").unwrap().clone();
    d.update_dict(r, |d| {
        d.remove(b"PCMeasureValue");
    })
    .unwrap();
    assert!(pdfcraft_annot::set_appearance(&mut d, r).is_err());
    assert_eq!(annot(&d, 0, 0).unwrap().1.get(b"AP"), Some(&original));
    close(list(&d).measurements[0].reading.value, 100.0);
}

/// The limits snapping had before heavy sheets, which the cap tests below were written for.
const SMALL: snap::Limits = snap::Limits { segments: 20_000, targets: 40_000, bytes: 16 << 20 };

#[test]
fn degenerate_and_dense_paths_keep_snap_targets_bounded() {
    // Rejected (zero-length) segments record no endpoints or midpoints at all.
    let d = fixture(&"0 0 0 0 re f ".repeat(100_000), "", &[]);
    let g = snap::geometry_with_limits(&d, 0, SMALL).unwrap();
    assert!(g.segment_count() == 0 && g.endpoints().next().is_none() && g.midpoints().next().is_none());
    // Every paint drains into the page geometry; the page-wide target cap still holds.
    let d = fixture(&"0 0 1 1 re f ".repeat(30_000), "", &[]);
    let g = snap::geometry_with_limits(&d, 0, SMALL).unwrap();
    assert!(g.truncated);
    let targets = g.endpoints().count() + g.midpoints().count();
    assert!(targets <= 40_000 + 12, "{targets}");
    assert!(g.segment_count() <= 20_000 + 4);
    // Unpainted curves and lines are capped too.
    let d = fixture(&"0 0 m 5 9 1 9 7 0 c 0 3 l ".repeat(30_000), "", &[]);
    let g = snap::geometry_with_limits(&d, 0, SMALL).unwrap();
    assert!(g.truncated && g.endpoints().next().is_none());
}
#[test]
fn deep_graphics_state_and_unreadable_streams_are_skipped_not_fatal() {
    let d = fixture(&format!("0 0 m 10 0 l S {}", "q ".repeat(300)), "", &[]);
    let g = snap::geometry(&d, 0).unwrap();
    assert!(g.truncated);
    assert_eq!(g.segment_count(), 1);
    // An unsupported filter cannot be decoded at all (corrupt Flate is decoded tolerantly).
    let broken = "<< /Length 10 /Filter /NoSuchDecode >>\nstream\nnot-zlib!!\nendstream";
    let d = fixture_with("[4 0 R 5 0 R]", "0 0 m 10 0 l S", "", &[broken]);
    let g = snap::geometry(&d, 0).unwrap();
    assert_eq!(g.unreadable, 1);
    assert_eq!(g.segment_count(), 1);
    let d = fixture_with("5 0 R", "", "", &[broken]);
    assert_eq!(snap::geometry(&d, 0).unwrap().unreadable, 1);
}
#[test]
fn unsupported_measurements_are_reported_not_fatal() {
    let mut d = fixture("", "", &[]);
    add(&mut d, &new(Kind::Distance, vec![[0.0, 0.0], [3.0, 4.0]]), &Meta::default()).unwrap();
    add(&mut d, &new(Kind::Distance, vec![[10.0, 0.0], [13.0, 4.0]]), &Meta::default()).unwrap();
    // An imported format this crate can't show (an unknown /F).
    let (r, _) = annot(&d, 0, 1).unwrap();
    let format = |unit: &str, c: f64| {
        let mut f = Dict::new();
        f.set(b"Type".to_vec(), Object::name("NumberFormat"));
        f.set(b"U".to_vec(), PdfString::text(unit));
        f.set(b"C".to_vec(), Object::Real(c));
        f.set(b"F".to_vec(), Object::name("X"));
        Object::Dict(f)
    };
    d.update_dict(r, |a| {
        let mut m = Scale::default().dictionary().unwrap();
        m.set(b"D".to_vec(), Object::Array(vec![format("ft", 1.0 / 864.0), format("in", 12.0)]));
        a.set(b"Measure".to_vec(), Object::Dict(m));
    })
    .unwrap();
    let listing = list(&d);
    assert_eq!(listing.measurements.len(), 1);
    assert_eq!(listing.unsupported.len(), 1);
    assert_eq!((listing.unsupported[0].page, listing.unsupported[0].index), (0, 1));
    assert_eq!(listing.unsupported[0].reason, "unknown measurement number format");
    // Invalid geometry on an imported annotation is reported the same way.
    let (r, _) = annot(&d, 0, 0).unwrap();
    d.update_dict(r, |a| a.set(b"L".to_vec(), nums([0.0, 0.0, f64::NAN, 1.0]))).unwrap();
    let listing = list(&d);
    assert!(listing.measurements.is_empty());
    assert_eq!(listing.unsupported.len(), 2);
}
#[test]
fn non_ascii_units_roundtrip_and_render_in_win_ansi() {
    let mut d = fixture("", "", &[]);
    let mut m = new(Kind::Area, vec![[0.0, 0.0], [3.0, 0.0], [3.0, 4.0]]);
    m.scale = Scale { area_unit: "m²".into(), ..Scale::new(2.0, "m", 1).unwrap() };
    add(&mut d, &m, &Meta::default()).unwrap();
    let bytes = write_full(&d, &SaveOptions::default()).unwrap();
    let d = Document::open(Arc::new(bytes)).unwrap();
    let listing = list(&d);
    assert!(listing.unsupported.is_empty(), "{:?}", listing.unsupported);
    assert_eq!(listing.measurements[0].scale.area_unit, "m²");
    assert_eq!(listing.measurements[0].reading.label, "24.0 m²");
    let (_, dict) = annot(&d, 0, 0).unwrap();
    let ap = d.resolve(dict.get(b"AP").unwrap());
    let normal = d.resolve(ap.as_dict().unwrap().get(b"N").unwrap());
    let Object::Stream(stream) = normal.as_ref() else { panic!("appearance missing") };
    let data = stream.decoded().unwrap();
    // "²" is WinAnsi 0xB2, written as a raw byte rather than a UTF-8 replacement character.
    assert!(data.windows(5).any(|w| w == b"0 m\xb2)"), "{}", String::from_utf8_lossy(&data));
    assert!(!data.windows(3).any(|w| w == "\u{fffd}".as_bytes()));
    assert!(Scale::new(1.0, "m\n", 2).is_err());
    assert!(Scale::new(1.0, &"x".repeat(25), 2).is_err());
}
#[test]
fn closed_polygon_with_repeated_first_vertex_is_not_self_intersecting() {
    let mut d = fixture("", "", &[]);
    let points = vec![[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [0.0, 4.0], [0.0, 0.0]];
    add(&mut d, &new(Kind::Area, points.clone()), &Meta::default()).unwrap();
    let listing = list(&d);
    assert!(listing.unsupported.is_empty(), "{:?}", listing.unsupported);
    close(listing.measurements[0].reading.value, 48.0);
    assert_eq!(listing.measurements[0].points, points);
    // A closing duplicate doesn't turn too few vertices into a polygon.
    assert!(add(&mut d, &new(Kind::Area, vec![[0.0, 0.0], [3.0, 0.0], [0.0, 0.0]]), &Meta::default()).is_err());
}
#[test]
fn indirect_viewport_array_stays_indirect() {
    let mut d = fixture("", "/VP 5 0 R", &["[]"]);
    set_scale(&mut d, 0, [0.0, 0.0, 100.0, 100.0], "plan", &Scale::new(1.0, "m", 2).unwrap()).unwrap();
    let page = crate::page(&d, 0).unwrap();
    let r = page.dict.get(b"VP").and_then(Object::as_ref).expect("VP stays a reference");
    assert_eq!(d.get(r).as_array().map(Vec::len), Some(1));
    close(scale_at(&d, 0, [50.0, 50.0]).unwrap().x, 1.0);
}

#[test]
fn user_unit_is_read_as_acrobat_reads_it() {
    // Values below 1 and values that aren't numbers count as 1, values over 75,000 as 75,000.
    for (attrs, unit) in [("/UserUnit 0", 1.0), ("/UserUnit 0.5", 1.0), ("/UserUnit (2)", 1.0), ("/UserUnit 100000", 75_000.0)] {
        let d = fixture("", attrs, &[]);
        close(scale_at(&d, 0, [50.0, 50.0]).unwrap().x, unit / 72.0);
        let user = view_to_user(&d, 0, [36.0, 72.0]).unwrap();
        let view = user_to_view(&d, 0, user).unwrap();
        close(view[0], 36.0);
        close(view[1], 72.0);
    }
}

/// #7680: the true-size scale of a `/UserUnit 2` page stores twice the factor per user-space
/// unit, but a point on the page is still 1/72 in and the ratio says so.
#[test]
fn the_ratio_of_a_scale_is_worded_per_point_on_a_user_unit_page() {
    let (plain, doubled) = (fixture("", "", &[]), fixture("", "/UserUnit 2", &[]));
    let (one, two) = (scale_at(&plain, 0, [50.0, 50.0]).unwrap(), scale_at(&doubled, 0, [50.0, 50.0]).unwrap());
    close(two.x, 2.0 * one.x);
    assert_eq!(one.ratio, format!("1 pt = {} in", 1.0 / 72.0));
    assert_eq!(two.ratio, one.ratio);
    let scale = Scale::new(4.0, "in", 2).unwrap();
    let worded = scale.clone().worded_per_point(2.0).unwrap();
    assert_eq!(worded.ratio, "1 pt = 2 in");
    assert_eq!(Scale { ratio: scale.ratio.clone(), ..worded }, scale, "only the wording changes");
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(scale.clone().worded_per_point(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_scale_ratio_converts_its_page_side_to_points() {
    // #2752: a plan drawn at 1:50 is "1 mm = 50 mm", so a line 10 mm long on the page is 500 mm.
    // The page side used to be points: 1 pt = 50 mm read the line as 1417 mm (50 × 72 / 25.4).
    let mm = 72.0 / 25.4;
    let line = [[20.0, 30.0], [20.0 + 10.0 * mm, 30.0]];
    let scale = Scale::ratio([0.0, 0.0], [1.0, 0.0], 1.0, PageUnit::Mm, 50.0, "mm", 2).unwrap();
    close(reading(Kind::Distance, &line, &scale).unwrap().value, 500.0);
    assert_eq!(reading(Kind::Distance, &line, &scale).unwrap().label, "500.00 mm");
    assert_eq!(scale.ratio, "1 mm = 50 mm");
    // The PDF stores the factors per point (ISO 32000-2 §12.9): X converts user units to mm.
    let dict = scale.dictionary().unwrap();
    let x = dict.get(b"X").unwrap().as_array().unwrap()[0].as_dict().unwrap();
    close(x.get(b"C").and_then(Object::as_f64).unwrap(), 50.0 / mm);
    assert_eq!(Scale::read(&fixture("", "", &[]), &Object::Dict(dict)).unwrap(), scale);
    // Every page unit converts: one of it on the page is one metre.
    for (unit, points) in [(PageUnit::Pt, 1.0), (PageUnit::In, 72.0), (PageUnit::Mm, mm), (PageUnit::Cm, 10.0 * mm)] {
        assert_eq!(PageUnit::from_label(unit.label()), Some(unit));
        let scale = Scale::ratio([0.0, 0.0], [1.0, 0.0], 2.0, unit, 2.0, "m", 3).unwrap();
        close(reading(Kind::Distance, &[[0.0, 0.0], [0.0, 3.0 * points]], &scale).unwrap().value, 3.0);
        assert_eq!(scale.ratio, format!("2 {} = 2 m", unit.label()));
    }
    assert_eq!(PageUnit::from_label("ft"), None);
    // On a UserUnit 2 page one display point spans half a user unit; the ratio still holds on screen.
    let mut d = fixture("", "/UserUnit 2", &[]);
    let (a, b) = (view_to_user(&d, 0, [0.0, 0.0]).unwrap(), view_to_user(&d, 0, [1.0, 0.0]).unwrap());
    let scale = Scale::ratio(a, b, 1.0, PageUnit::Cm, 0.5, "m", 2).unwrap();
    let ends = [view_to_user(&d, 0, [10.0, 10.0]).unwrap(), view_to_user(&d, 0, [10.0 + 4.0 * 10.0 * mm, 10.0]).unwrap()];
    close(reading(Kind::Distance, &ends, &scale).unwrap().value, 2.0);
    // Saved and reopened, the viewport keeps the factors and the ratio as written.
    set_scale(&mut d, 0, [0.0, 0.0, 612.0, 792.0], "plan", &scale).unwrap();
    let d = Document::open(Arc::new(write_full(&d, &SaveOptions::default()).unwrap())).unwrap();
    assert_eq!(scale_at(&d, 0, ends[0]).unwrap(), scale);
    // Points per unit keep meaning points, and both sides must be finite and positive.
    assert_eq!(Scale::calibrate([0.0, 0.0], [1.0, 0.0], 50.0, "mm", 2).unwrap().ratio, "1 pt = 50 mm");
    for (page, real) in [(0.0, 1.0), (-1.0, 1.0), (f64::NAN, 1.0), (f64::INFINITY, 1.0), (1.0, 0.0), (1.0, f64::NAN), (1e-300, 1e300)] {
        assert!(Scale::ratio([0.0, 0.0], [1.0, 0.0], page, PageUnit::Mm, real, "mm", 2).is_err(), "{page} {real}");
    }
}
/// A content stream reads its `/XObject` resources once, not again (as a copy of a direct
/// dictionary) for every `Do`.
#[test]
fn xobject_resources_are_read_once_per_stream() {
    let d = fixture(&"/Missing Do\n".repeat(10_000), "", &[]);
    snap::XOBJECT_DICT_READS.with(|c| c.set(0));
    let paths = snap::geometry(&d, 0).unwrap();
    assert_eq!(paths.segment_count(), 0);
    let reads = snap::XOBJECT_DICT_READS.with(std::cell::Cell::get);
    assert!(reads <= 1, "{reads} reads of the page's XObject resources");
}
/// Finding the scale under a point reads only well-formed viewport boxes, and only as many
/// viewports as a page can be given, however many a file lists or however long their boxes.
#[test]
fn scale_lookup_reads_viewports_within_bounds() {
    let vp = vec!["5 0 R"; 5_000].join(" ");
    let long_box = vec!["0"; 2_000].join(" ");
    let d = fixture("", &format!("/VP [{vp}]"), &["<< /Type /Viewport /BBox 6 0 R >>", &format!("[{long_box}]")]);
    VIEWPORT_NUMBERS_READ.with(|c| c.set(0));
    let scale = scale_at(&d, 0, [10.0, 10.0]).unwrap();
    assert_eq!(scale.unit, "in");
    let read = VIEWPORT_NUMBERS_READ.with(std::cell::Cell::get);
    assert!(read <= 4 * 1024, "{read} viewport numbers read");
}

#[test]
fn listing_skips_repeated_refs_and_caps_what_it_keeps() {
    let mut d = fixture("", "", &[]);
    let points: Vec<Point> = (0..MAX_POINTS).map(|i| [i as f64 * 0.1, 0.0]).collect();
    add(&mut d, &new(Kind::Perimeter, points), &Meta::default()).unwrap();
    let (r, mut annotation) = annot(&d, 0, 0).unwrap();
    let page = pdfcraft_model::pages(&d)[0].obj;
    let set_annots = |d: &mut Document, list: Vec<Object>| d.update_dict(page, |p| p.set(b"Annots".to_vec(), Object::Array(list))).unwrap();
    // One annotation referenced 1000 times is one measurement.
    set_annots(&mut d, vec![Object::Ref(r); 1000]);
    assert_eq!(list(&d).measurements.len(), 1);
    // Many small annotations sharing one 2048-point vertex array stop at the retained budget.
    let vertices = d.add(annotation.get(b"Vertices").unwrap().clone());
    annotation.set(b"Vertices".to_vec(), Object::Ref(vertices));
    set_annots(&mut d, vec![Object::Dict(annotation); 1200]);
    let listing = list(&d);
    assert!(listing.truncated);
    assert!(listing.measurements.iter().map(retained).sum::<usize>() <= MAX_LISTED_BYTES);
    assert!(!listing.measurements.is_empty());
}
#[test]
fn ortho_holds_a_vertex_level_or_plumb_with_the_last() {
    let last = [10.0, 20.0];
    assert_eq!(snap::ortho(last, [50.0, 27.0]), [50.0, 20.0], "mostly across: level");
    assert_eq!(snap::ortho(last, [-30.0, 13.0]), [-30.0, 20.0], "to the left too");
    assert_eq!(snap::ortho(last, [14.0, 80.0]), [10.0, 80.0], "mostly up: plumb");
    assert_eq!(snap::ortho(last, [8.0, -40.0]), [10.0, -40.0], "and down");
    assert_eq!(snap::ortho(last, [30.0, 40.0]), [30.0, 20.0], "a tie stays level");
    assert_eq!(snap::ortho(last, last), last);
}
#[test]
fn a_stream_over_the_byte_budget_uses_it_up_once() {
    // 50 references to one Flate stream that inflates past the 16 MiB budget decode once.
    let big = pdfcraft_cos::Stream::flate(Dict::new(), &vec![b' '; 17 << 20]);
    let hex: String = big.raw.iter().map(|b| format!("{b:02x}")).collect();
    let bomb = String::from_utf8(pdfcraft_testkit::stream_obj("/Filter [/ASCIIHexDecode /FlateDecode]", hex)).unwrap();
    let contents = format!("[4 0 R{}]", " 5 0 R".repeat(50));
    let d = fixture_with(&contents, "0 0 m 10 0 l S", "", &[bomb.as_str()]);
    let g = snap::geometry_with_limits(&d, 0, SMALL).unwrap();
    assert_eq!(g.unreadable, 1);
    assert!(g.truncated);
    assert_eq!(g.segment_count(), 1, "the parts before it still snap");
}

/// A content stream drawn again and again pays for every filter stage's output each time, not
/// only for what the last stage leaves: `/ASCIIHexDecode /RunLengthDecode` turns 4 MiB of hex
/// into 2 MiB and then 1 MiB, and eight draws of it are 24 MiB of decoding against a 16 MiB bound.
#[test]
fn repeated_content_pays_for_every_filter_stage() {
    let hex = "0058".repeat(1 << 20);
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents [4 0 R 4 0 R 4 0 R 4 0 R 4 0 R 4 0 R 4 0 R 4 0 R] >>")
        .stream("/Filter [/ASCIIHexDecode /RunLengthDecode]", &hex);
    let d = Document::open(Arc::new(pdf.build())).unwrap();
    let g = snap::geometry_with_limits(&d, 0, SMALL).unwrap();
    assert!(g.truncated, "eight draws decode past the page's bound");
}

/// One scale shared by many measurements is read once, and the self-intersection check of many
/// areas is charged against one work bound rather than run in full for each.
#[test]
fn listing_reads_a_shared_scale_once_and_bounds_boundary_checks() {
    let measure = "<< /Type /Measure /Subtype /RL /R (1 pt = 1 pt) /X [<< /Type /NumberFormat /U (pt) /C 1 /D 100 >>] /D [<< /Type /NumberFormat /U (pt) /C 1 /D 100 >>] /A [<< /Type /NumberFormat /U (pt) /C 1 /D 100 >>] >>";
    // A convex 2,048-gon: every one of its edges is checked against every other.
    let n = MAX_POINTS;
    let verts: Vec<String> = (0..n)
        .map(|i| {
            let a = i as f64 / n as f64 * std::f64::consts::TAU;
            format!("{:.3} {:.3}", 300.0 + 100.0 * a.cos(), 400.0 + 100.0 * a.sin())
        })
        .collect();
    let verts = verts.join(" ");
    let areas = 40;
    let annots: Vec<String> = (0..areas).map(|i| format!("{} 0 R", 6 + i)).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [{}] >>", annots.join(" ")))
        .stream("", "")
        .obj(measure);
    for _ in 0..areas {
        pdf = pdf.obj(format!("<< /Type /Annot /Subtype /Polygon /IT /PolygonDimension /Rect [0 0 612 792] /Vertices [{verts}] /Measure 5 0 R >>"));
    }
    let d = Document::open(Arc::new(pdf.build())).unwrap();
    let l = list(&d);
    // 40 areas of 2,048 vertices are 168 million pairs: the listing stops at its bound, with the
    // areas before it listed.
    assert!(l.truncated, "{} listed", l.measurements.len());
    assert!((5..areas).contains(&l.measurements.len()), "{} listed", l.measurements.len());
    assert!(l.unsupported.is_empty(), "{:?}", l.unsupported);
}

/// Perimeters and distances read their vertices once: only areas pay for the pairwise boundary
/// check, so many maximal perimeters list in full.
#[test]
fn perimeters_are_charged_linear_work() {
    let measure = "<< /Type /Measure /Subtype /RL /R (1 pt = 1 pt) /X [<< /Type /NumberFormat /U (pt) /C 1 /D 100 >>] /D [<< /Type /NumberFormat /U (pt) /C 1 /D 100 >>] /A [<< /Type /NumberFormat /U (pt) /C 1 /D 100 >>] >>";
    let verts: Vec<String> = (0..MAX_POINTS).map(|i| format!("{} {}", 10 + i % 500, 10 + i / 500 * 3 + (i % 2))).collect();
    let verts = verts.join(" ");
    let lines = 40;
    let annots: Vec<String> = (0..lines).map(|i| format!("{} 0 R", 6 + i)).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [{}] >>", annots.join(" ")))
        .stream("", "")
        .obj(measure);
    for _ in 0..lines {
        pdf = pdf.obj(format!("<< /Type /Annot /Subtype /PolyLine /IT /PolyLineDimension /Rect [0 0 612 792] /Vertices [{verts}] /Measure 5 0 R >>"));
    }
    let d = Document::open(Arc::new(pdf.build())).unwrap();
    let l = list(&d);
    assert!(!l.truncated, "{} listed", l.measurements.len());
    assert_eq!(l.measurements.len() + l.unsupported.len(), lines, "{:?}", l.unsupported.first());
}

#[test]
fn indirect_scale_fields_and_closed_area_edges_are_handled() {
    let mut d = fixture("", "", &[]);
    let mut m = new(Kind::Area, vec![[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [0.0, 4.0]]);
    m.scale = Scale { y: 3.0, ..Scale::new(2.0, "m", 2).unwrap() };
    add(&mut d, &m, &Meta { date: None, id: "area-1".into() }).unwrap();

    // Open and closed vertex lists for the same rectangle produce identical readings (including perimeter length).
    let open = reading(Kind::Area, &[[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [0.0, 4.0]], &m.scale).unwrap();
    let closed = reading(Kind::Area, &[[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [0.0, 4.0], [0.0, 0.0]], &m.scale).unwrap();
    close(open.length, 36.0);
    close(closed.length, 36.0);

    // A doubled closing vertex leaves a zero-length closing edge after stripping one closing duplicate,
    // and an area with fewer than 3 distinct vertices or a NaN coordinate is also rejected.
    assert!(add(&mut d, &new(Kind::Area, vec![[0.0, 0.0], [3.0, 0.0], [3.0, 4.0], [0.0, 0.0], [0.0, 0.0]]), &Meta::default()).is_err());
    assert!(add(&mut d, &new(Kind::Area, vec![[0.0, 0.0], [3.0, 0.0], [0.0, 0.0]]), &Meta::default()).is_err());
    assert!(add(&mut d, &new(Kind::Area, vec![[0.0, 0.0], [3.0, 0.0], [f64::NAN, 4.0]]), &Meta::default()).is_err());
    assert!(reading(Kind::Area, &[[0.0, 0.0], [3.0, 0.0], [f64::NAN, 4.0]], &m.scale).is_err());

    // Indirect PDF objects inside /Measure, /NumberFormat, and the annotation dictionary still resolve cleanly.
    let (r, mut annot_dict) = annot(&d, 0, 0).unwrap();
    let it_ref = d.add(Object::name("PolygonDimension"));
    let nm_ref = d.add(PdfString::text("area-indirect"));
    let author_ref = d.add(PdfString::text("Architect"));
    let label_ref = d.add(PdfString::text("Floor Plan"));
    let rl_ref = d.add(Object::name("RL"));
    let ratio_ref = d.add(PdfString::text("1 pt = 2 m"));
    let cyx_ref = d.add(Object::Real(1.5));
    let unit_ref = d.add(PdfString::text("m"));
    let area_unit_ref = d.add(PdfString::text("m^2"));
    let factor_x_ref = d.add(Object::Real(2.0));
    let factor_y_ref = d.add(Object::Real(2.0));
    let factor_d_ref = d.add(Object::Real(1.0));
    let factor_a_ref = d.add(Object::Real(1.0));
    let fmt_d_ref = d.add(Object::name("D"));
    let denom_ref = d.add(Object::Int(1000));

    let nf = |u: ObjRef, c: ObjRef| {
        let mut f = Dict::new();
        f.set(b"Type".to_vec(), Object::name("NumberFormat"));
        f.set(b"U".to_vec(), Object::Ref(u));
        f.set(b"C".to_vec(), Object::Ref(c));
        f.set(b"F".to_vec(), Object::Ref(fmt_d_ref));
        f.set(b"D".to_vec(), Object::Ref(denom_ref));
        Object::Array(vec![Object::Dict(f)])
    };
    let mut measure = Dict::new();
    measure.set(b"Type".to_vec(), Object::name("Measure"));
    measure.set(b"Subtype".to_vec(), Object::Ref(rl_ref));
    measure.set(b"R".to_vec(), Object::Ref(ratio_ref));
    measure.set(b"CYX".to_vec(), Object::Ref(cyx_ref));
    measure.set(b"X".to_vec(), nf(unit_ref, factor_x_ref));
    measure.set(b"Y".to_vec(), nf(unit_ref, factor_y_ref));
    measure.set(b"D".to_vec(), nf(unit_ref, factor_d_ref));
    measure.set(b"A".to_vec(), nf(area_unit_ref, factor_a_ref));

    annot_dict.set(b"IT".to_vec(), Object::Ref(it_ref));
    annot_dict.set(b"NM".to_vec(), Object::Ref(nm_ref));
    annot_dict.set(b"T".to_vec(), Object::Ref(author_ref));
    annot_dict.set(b"PCMeasureLabel".to_vec(), Object::Ref(label_ref));
    annot_dict.set(b"Measure".to_vec(), Object::Dict(measure.clone()));
    d.update_dict(r, |target| *target = annot_dict).unwrap();

    // Non-RL indirect subtypes and numeric subtypes are rejected by Scale::read.
    let geo_ref = d.add(Object::name("GEO"));
    let mut bad_geo = measure.clone();
    bad_geo.set(b"Subtype".to_vec(), Object::Ref(geo_ref));
    assert!(Scale::read(&d, &Object::Dict(bad_geo)).is_err());
    let mut bad_num = measure;
    bad_num.set(b"Subtype".to_vec(), Object::Int(42));
    assert!(Scale::read(&d, &Object::Dict(bad_num)).is_err());

    let listing = list(&d);
    assert!(listing.unsupported.is_empty(), "{:?}", listing.unsupported);
    assert_eq!(listing.measurements.len(), 1);
    let item = &listing.measurements[0];
    assert_eq!(item.id, "area-indirect");
    assert_eq!(item.author, "Architect");
    assert_eq!(item.label, "Floor Plan");
    assert_eq!(item.scale, Scale { y: 3.0, ..Scale::new(2.0, "m", 3).unwrap() });
}

/// An Acrobat-style drawing scale of 1 in = 1 ft whose distances show in feet and sixteenths of
/// inches (ISO 32000-2 §12.9.2): a viewport and a saved measurement using it read, are labelled
/// in feet and inches, and a measurement added inside the viewport keeps the formats.
#[test]
fn compound_and_fractional_scales_read_label_and_carry_into_new_measurements() {
    let feet_inches = "[<< /Type /NumberFormat /U (ft) /C 0.0138888888888889 /D 100 >> << /U (in) /C 12 /F /F /D 16 >>]";
    let measure = format!(
        "<< /Type /Measure /Subtype /RL /R (1 in = 1 ft) /X {feet_inches} /D [<< /U (ft) /C 1 >> << /U (in) /C 12 /F /F /D 16 >>] /A [<< /U (sq ft) /C 1 /F /T >>] >>"
    );
    let mut d = fixture("", &format!("/VP [<< /Type /Viewport /BBox [0 0 612 792] /Measure {measure} >>]"), &[]);
    let scale = scale_at(&d, 0, [10.0, 10.0]).unwrap();
    assert_eq!((scale.unit.as_str(), scale.area_unit.as_str(), scale.precision), ("ft", "sq ft", 0));
    close(scale.x, 1.0 / 72.0);
    let formats = scale.formats.as_ref().unwrap();
    assert_eq!(formats.distance.len(), 2);
    // 3 ft 6 1/2 in at 1 in = 1 ft is 3 in and 6.5 / 12 in on the page: 216 + 39 points.
    let distance = reading(Kind::Distance, &[[0.0, 0.0], [0.0, 255.0]], &scale).unwrap();
    close(distance.value, 255.0 / 72.0);
    assert_eq!(distance.label, "3 ft 6 1/2 in");
    // Just short of 2 ft carries into the feet; an area of 2.9 sq ft is cut off to 2.
    assert_eq!(reading(Kind::Distance, &[[0.0, 0.0], [143.99, 0.0]], &scale).unwrap().label, "2 ft 0 in");
    let side = (2.9f64).sqrt() * 72.0;
    assert_eq!(reading(Kind::Area, &[[0.0, 0.0], [side, 0.0], [side, side], [0.0, side]], &scale).unwrap().label, "2 sq ft");

    // Added inside the viewport, as the Measure tool and measure_distance do, the measurement
    // keeps the compound formats and reads the same after a save.
    let mut m = new(Kind::Distance, vec![[0.0, 0.0], [0.0, 255.0]]);
    m.scale = scale.clone();
    add(&mut d, &m, &Meta { date: None, id: "plan".into() }).unwrap();
    let (_, dict) = annot(&d, 0, 0).unwrap();
    assert_eq!(text(&d, &dict, b"Contents"), "3 ft 6 1/2 in");
    let saved = d.resolve(dict.get(b"Measure").unwrap());
    let saved_d = d.resolve(saved.as_dict().unwrap().get(b"D").unwrap());
    let inches = saved_d.as_array().unwrap()[1].as_dict().unwrap().clone();
    assert_eq!(inches.get(b"F").and_then(Object::as_name), Some(b"F".as_slice()));
    assert_eq!(inches.get(b"D").and_then(Object::as_int), Some(16));
    let reopened = Document::open(Arc::new(write_full(&d, &SaveOptions::default()).unwrap())).unwrap();
    let listing = list(&reopened);
    assert!(listing.unsupported.is_empty(), "{:?}", listing.unsupported);
    assert_eq!(listing.measurements[0].reading.label, "3 ft 6 1/2 in");
    close(listing.measurements[0].scale.x, scale.x);
    assert_eq!(listing.measurements[0].scale.formats.as_ref().map(|f| (f.x.len(), f.distance.len(), f.area.len())), Some((2, 2, 1)));
    // A plain decimal scale keeps no formats and labels as before.
    assert_eq!(Scale::read(&d, &Object::Dict(Scale::new(2.0, "m", 3).unwrap().dictionary().unwrap())).unwrap().formats, None);
}

/// A compound Y in units of its own (metres and centimetres against feet and inches) is written
/// back as read, with its CYX, so a viewer showing y coordinates reads the same units.
#[test]
fn a_compound_y_keeps_its_units_and_cyx() {
    let x = "[<< /U (ft) /C 0.0138888888888889 >> << /U (in) /C 12 /F /F /D 16 >>]";
    let y = "[<< /U (m) /C 0.000352778 >> << /U (cm) /C 100 /D 10 >>]";
    let measure = format!("<< /Type /Measure /Subtype /RL /X {x} /Y {y} /CYX 3.28084 /D {x} /A [<< /U (sq ft) /C 1 >>] >>");
    let d = fixture("", &format!("/VP [<< /Type /Viewport /BBox [0 0 612 792] /Measure {measure} >>]"), &[]);
    let scale = scale_at(&d, 0, [10.0, 10.0]).unwrap();
    close(scale.y, 0.000352778 * 3.28084);
    let written = scale.dictionary().unwrap();
    close(written.get(b"CYX").and_then(Object::as_f64).unwrap(), 3.28084);
    let ys = written.get(b"Y").and_then(Object::as_array).unwrap();
    let first = ys[0].as_dict().unwrap();
    assert_eq!(text(&d, first, b"U"), "m");
    close(first.get(b"C").and_then(Object::as_f64).unwrap(), 0.000352778);
    assert_eq!(text(&d, ys[1].as_dict().unwrap(), b"U"), "cm");
    let again = Scale::read(&d, &Object::Dict(written)).unwrap();
    close(again.y, scale.y);
    let formats = again.formats.unwrap();
    assert_eq!((formats.y.unwrap()[1].factor, formats.cyx), (100.0, 3.28084));
    // If `Scale.y` is mutated so `self.y / cyx` exceeds the factor bound, `dictionary()` refuses it.
    let mut overflow_y = scale;
    if let Some(f) = &mut overflow_y.formats {
        f.cyx = 1e-12;
    }
    overflow_y.y = 2.0;
    assert!(overflow_y.dictionary().is_err());
}
#[test]
fn an_angle_is_read_the_short_way_in_either_order_and_ignores_the_scale() {
    let scale = Scale::new(2.0, "m", 3).unwrap();
    let plan = Scale::new(50.0, "mm", 1).unwrap();
    let right = reading(Kind::Angle, &[[20.0, 10.0], [10.0, 10.0], [10.0, 30.0]], &scale).unwrap();
    close(right.value, 90.0);
    assert!(right.label.ends_with('\u{b0}'), "{}", right.label);
    // Swapping the arms or changing the scale changes nothing.
    for (points, s) in [([[10.0, 30.0], [10.0, 10.0], [20.0, 10.0]], &scale), ([[20.0, 10.0], [10.0, 10.0], [10.0, 30.0]], &plan)] {
        close(reading(Kind::Angle, &points, s).unwrap().value, right.value);
    }
    // Arms either side of the -x axis: the wedge between them is narrow, not the reflex angle.
    let narrow = reading(Kind::Angle, &[[-10.0, 1.0], [0.0, 0.0], [-10.0, -1.0]], &scale).unwrap();
    assert!(narrow.value < 20.0, "{}", narrow.value);
    assert!(reading(Kind::Angle, &[[20.0, 10.0], [10.0, 10.0]], &scale).is_err());
}
#[test]
fn an_angle_path_draws_both_arms_and_an_arc_inside_the_wedge() {
    let apex = [0.0, 0.0];
    // Arms either side of the -x axis, where the raw atan2 difference is the long way round.
    let (a, b) = ([-100.0, 10.0], [-100.0, -10.0]);
    for points in [vec![a, apex, b], vec![a, apex, b, [-30.0, 0.0]], vec![a, apex, b, [-150.0, 0.0]]] {
        let path = angle::path(&points).unwrap();
        assert_eq!(path[..3], points[..3]);
        let r = angle::radius(&points).unwrap();
        let wedge = angle::degrees(&points).unwrap();
        // Every arc vertex is on one circle, between the two arms.
        let arc: Vec<Point> = path[3..].iter().copied().filter(|p| (distance(apex, *p) - r).abs() < 1e-6).collect();
        assert!(arc.len() > 2, "{path:?}");
        for p in &arc {
            let to_a = angle::degrees(&[a, apex, *p]).unwrap();
            let to_b = angle::degrees(&[*p, apex, b]).unwrap();
            assert!((to_a + to_b - wedge).abs() < 1e-6, "{p:?} is outside the wedge");
        }
        // An arc beyond the arms ends back on arm a's end, so the arm reaches the arc.
        if r > distance(apex, a) {
            assert_eq!(path.last(), Some(&a));
        }
    }
}
#[test]
fn an_angle_too_small_to_label_is_refused_by_name() {
    let mut d = fixture("", "", &[]);
    let meta = Meta { date: None, id: "angle".into() };
    // About 0.029°, which one decimal would show as 0.0°.
    let tiny = add(&mut d, &new(Kind::Angle, vec![[1100.0, 100.0], [100.0, 100.0], [1100.0, 100.5]]), &meta);
    assert!(matches!(tiny, Err(MeasureError::AngleTooSmall { degrees, .. }) if degrees > 0.0 && degrees < angle::MIN_DEGREES), "{tiny:?}");
    // About 0.086°, labelled 0.1°, is kept.
    add(&mut d, &new(Kind::Angle, vec![[1100.0, 100.0], [100.0, 100.0], [1100.0, 101.5]]), &meta).unwrap();
}
#[test]
fn an_angle_saves_reopens_and_lists_with_its_three_points() {
    let mut d = fixture("", "", &[]);
    let meta = Meta { date: None, id: "angle".into() };
    let points = vec![[200.0, 100.0], [100.0, 100.0], [100.0, 200.0]];
    add(&mut d, &new(Kind::Angle, points.clone()), &meta).unwrap();
    let (_, dict) = annot(&d, 0, 0).unwrap();
    assert_eq!(dict.name(b"Subtype"), Some(&b"PolyLine"[..]));
    assert_eq!(dict.get(b"IT"), None);
    let ap = d.resolve(dict.get(b"AP").unwrap());
    let normal = d.resolve(ap.as_dict().unwrap().get(b"N").unwrap());
    let Object::Stream(stream) = normal.as_ref() else { panic!("appearance missing") };
    assert!(String::from_utf8_lossy(&stream.decoded().unwrap()).contains("(90.0"));
    let bytes = write_full(&d, &SaveOptions::default()).unwrap();
    let reopened = Document::open(Arc::new(bytes)).unwrap();
    let listing = list(&reopened);
    assert_eq!(listing.unsupported, vec![]);
    let [m] = &listing.measurements[..] else { panic!("{listing:?}") };
    assert_eq!((m.reading.kind, &m.points), (Kind::Angle, &points));
    close(m.reading.value, 90.0);
    // Arms along each other measure nothing.
    let mut d = fixture("", "", &[]);
    assert!(add(&mut d, &new(Kind::Angle, vec![[200.0, 100.0], [100.0, 100.0], [300.0, 100.0]]), &meta).is_err());
    assert!(add(&mut d, &new(Kind::Angle, vec![[200.0, 100.0], [100.0, 100.0], [100.0, 200.0], [100.0, 100.0]]), &meta).is_err());
    assert!(list(&d).measurements.is_empty());
}

#[test]
fn an_angle_is_saved_without_a_scale() {
    let mut d = fixture("", "", &[]);
    let meta = Meta { date: None, id: "angle".into() };
    add(&mut d, &new(Kind::Angle, vec![[200.0, 100.0], [100.0, 100.0], [100.0, 200.0]]), &meta).unwrap();
    let (_, dict) = annot(&d, 0, 0).unwrap();
    assert_eq!((dict.get(b"Measure"), dict.name(b"PCMeasureKind")), (None, Some(&b"Angle"[..])));
}

#[test]
fn an_angle_saved_without_a_scale_reads_back_in_degrees() {
    // A polyline marked as an angle and carrying no `/Measure`, as another writer saves one.
    let angle =
        "<< /Type /Annot /Subtype /PolyLine /Rect [90 90 210 210] /PCMeasureKind /Angle /Vertices [200 100 100 100 100 200 120 100 100 120] >>";
    let d = fixture("", "/Annots [5 0 R]", &[angle]);
    let listing = list(&d);
    assert_eq!(listing.unsupported, vec![]);
    let [m] = &listing.measurements[..] else { panic!("{listing:?}") };
    assert_eq!((m.reading.kind, &m.points), (Kind::Angle, &vec![[200.0, 100.0], [100.0, 100.0], [100.0, 200.0]]));
    close(m.reading.value, 90.0);
}

#[test]
fn an_angle_saved_without_a_scale_keeps_its_points() {
    let mut d = fixture("", "", &[]);
    let meta = Meta { date: None, id: "angle".into() };
    add(&mut d, &new(Kind::Angle, vec![[200.0, 100.0], [100.0, 100.0], [100.0, 200.0]]), &meta).unwrap();
    let moved = pdfcraft_annot::set_points(&mut d, 0, 0, &[[0.0, 0.0], [10.0, 10.0]], &meta);
    assert!(moved.is_err(), "{moved:?}");
    close(list(&d).measurements[0].reading.value, 90.0);
}

#[test]
fn an_angle_saved_without_a_scale_takes_the_decimal_mark_of_the_viewport_at_its_first_point() {
    // A two-unit format keeps its separators, so the viewport's comma reaches the angle.
    let m_cm = "[<< /U (m) /C 0.000352778 /RD (,) >> << /U (cm) /C 100 /D 10 /RD (,) >>]";
    let measure = format!("<< /Type /Measure /Subtype /RL /R (1:1) /X {m_cm} /D {m_cm} /A [<< /U (sq m) /C 1 /RD (,) >>] >>");
    let viewport = format!("/VP [<< /Type /Viewport /BBox [0 0 300 300] /Measure {measure} >>]");
    let angle = "<< /Type /Annot /Subtype /PolyLine /Rect [90 90 210 210] /PCMeasureKind /Angle /Vertices [200 100 100 100 100 200] >>";
    let inside = fixture("", &format!("/Annots [5 0 R] {viewport}"), &[angle]);
    let listing = list(&inside);
    let [m] = &listing.measurements[..] else { panic!("{listing:?}") };
    assert_eq!(m.reading.label, "90,0\u{b0}");
    let outside = fixture("", "/Annots [5 0 R]", &[angle]);
    assert_eq!(list(&outside).measurements[0].reading.label, "90.0\u{b0}");
}

#[test]
fn a_single_unit_scale_with_a_decimal_comma_labels_angles_and_lengths_with_it() {
    let x = "[<< /U (m) /C 0.000352778 /D 100 /RD (,) >>]";
    let measure =
        format!("<< /Type /Measure /Subtype /RL /R (1:1) /X {x} /D [<< /U (m) /C 1 /D 100 /RD (,) >>] /A [<< /U (sq m) /C 1 /RD (,) >>] >>");
    let viewport = format!("/VP [<< /Type /Viewport /BBox [0 0 300 300] /Measure {measure} >>]");
    let angle = "<< /Type /Annot /Subtype /PolyLine /Rect [90 90 210 210] /PCMeasureKind /Angle /Vertices [200 100 100 100 100 200] >>";
    let d = fixture("", &format!("/Annots [5 0 R] {viewport}"), &[angle]);
    let listing = list(&d);
    let [m] = &listing.measurements[..] else { panic!("{listing:?}") };
    assert_eq!(m.reading.label, "90,0\u{b0}");
    let scale = scale_at(&d, 0, [100.0, 100.0]).unwrap();
    let line = reading(Kind::Distance, &[[0.0, 0.0], [720.0, 0.0]], &scale).unwrap();
    assert!(line.label.starts_with("0,25"), "{line:?}");
}

#[test]
fn listing_angles_without_a_scale_walks_the_page_tree_once() {
    let angle = |n: u32| {
        format!("<< /Type /Annot /Subtype /PolyLine /Rect [90 90 210 210] /PCMeasureKind /Angle /NM (a{n}) /Vertices [200 100 100 100 100 200] >>")
    };
    let angles = [angle(1), angle(2), angle(3)];
    let d = fixture("", "/Annots [5 0 R 6 0 R 7 0 R]", &angles.iter().map(String::as_str).collect::<Vec<_>>());
    PAGE_LOOKUPS.with(|c| c.set(0));
    let listing = list(&d);
    assert_eq!(listing.measurements.len(), 3, "{listing:?}");
    assert_eq!(PAGE_LOOKUPS.with(std::cell::Cell::get), 0);
    // The public lookup still finds its page.
    assert_eq!(scale_at(&d, 0, [100.0, 100.0]).unwrap().unit, "in");
}
