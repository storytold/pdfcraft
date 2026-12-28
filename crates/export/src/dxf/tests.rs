use std::sync::Arc;

use craft_dxf::model::{Document as Dxf, Entity, EntityKind};
use pdfcraft_cos::Document;
use pdfcraft_testkit::Pdf;

use super::{DxfError, DxfLimits, DxfOptions, DxfOutcome, DxfUnits, DxfVersion, dxf, dxf_within};

/// A one-page document drawing `content`, with `attrs` in the page dictionary and `extra`
/// objects from 5 on (the form `/F` is object 5).
fn page(content: &str, attrs: &str, extra: &[&str]) -> Document {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> {attrs} >>"))
        .stream("", content)
        .objs(extra);
    Document::open(Arc::new(pdf.build())).unwrap()
}

fn form(body: &str, dict: &str) -> String {
    format!("<< /Type /XObject /Subtype /Form /BBox [0 0 1000 1000] {dict} /Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn export(content: &str, opts: &DxfOptions) -> (Vec<u8>, DxfOutcome) {
    dxf(&page(content, "", &[]), 0, opts).unwrap()
}

/// The typed entities of a DXF file, which must parse.
fn entities(file: &[u8]) -> Vec<EntityKind> {
    let tags = craft_dxf::parse(file).unwrap();
    Dxf::read(&tags).entities.iter().map(|e| Entity::read(e).kind).collect()
}

/// A circle drawn as producers draw one: four cubics with the kappa control offset.
fn circle(cx: f64, cy: f64, r: f64) -> String {
    let k = 0.552_284_75 * r;
    format!(
        "{} {cy} m {} {} {} {} {cx} {} c {} {} {} {} {} {cy} c {} {} {} {} {cx} {} c {} {} {} {} {} {cy} c h S",
        cx + r,
        cx + r,
        cy + k,
        cx + k,
        cy + r,
        cy + r,
        cx - k,
        cy + r,
        cx - r,
        cy + k,
        cx - r,
        cx - r,
        cy - k,
        cx - k,
        cy - r,
        cy - r,
        cx + k,
        cy - r,
        cx + r,
        cy - k,
        cx + r,
    )
}

const R2000: DxfOptions =
    DxfOptions { units: DxfUnits::Millimetres, scale: 1.0, origin: [0.0, 0.0], fit_arcs: true, tolerance: 0.05, version: DxfVersion::R2000 };

#[test]
fn a_pdf_circle_becomes_one_circle_entity() {
    let (file, outcome) = export(&circle(100.0, 200.0, 36.0), &DxfOptions { units: DxfUnits::Inches, ..R2000 });
    let found = entities(&file);
    assert_eq!(found.len(), 1, "{found:?}");
    let EntityKind::Circle { center, radius } = found[0] else { panic!("not a circle: {found:?}") };
    // 36 pt is half an inch.
    assert!((radius - 0.5).abs() < 1e-3, "{radius}");
    assert!((center[0] - 100.0 / 72.0).abs() < 1e-3 && (center[1] - 200.0 / 72.0).abs() < 1e-3, "{center:?}");
    assert_eq!((outcome.circles, outcome.splines, outcome.polylines), (1, 0, 0));
}

#[test]
fn without_arc_fitting_the_same_circle_becomes_splines() {
    let (file, outcome) = export(&circle(100.0, 200.0, 36.0), &DxfOptions { fit_arcs: false, ..R2000 });
    let found = entities(&file);
    assert!(found.iter().all(|k| matches!(k, EntityKind::Spline(_))), "{found:?}");
    assert_eq!((outcome.circles, outcome.splines), (0, 4));
}

/// A rounded rectangle has four circular corners about four centres: not a circle.
#[test]
fn four_arcs_at_different_centres_are_not_a_circle() {
    let k = 0.552_284_75 * 10.0;
    let content = format!(
        "110 0 m 200 0 l {} 0 210 {} 210 10 c 210 100 l 210 {} {} 110 200 110 c 10 110 l {} 110 0 {} 0 100 c 0 10 l 0 {} {} 0 10 0 c h S",
        200.0 + k,
        10.0 - k,
        100.0 + k,
        200.0 + k,
        10.0 - k,
        100.0 + k,
        10.0 - k,
        10.0 - k,
    );
    let (file, outcome) = export(&content, &R2000);
    let found = entities(&file);
    assert_eq!(outcome.circles, 0);
    assert_eq!(found.iter().filter(|k| matches!(k, EntityKind::Arc { .. })).count(), 4, "{found:?}");
}

/// Two quarters out and the same two back close on their start with a quarter-turn sum of
/// 360°, but they cover half the circle twice: arcs, not a circle. A whole circle drawn
/// clockwise is still one.
#[test]
fn arcs_that_turn_back_are_not_a_circle() {
    let k = 0.552_284_75 * 50.0;
    let (a, b) = (150.0 + k, 150.0 - k);
    let out_and_back =
        format!("200 150 m 200 {a} {a} 200 150 200 c {b} 200 100 {a} 100 150 c 100 {a} {b} 200 150 200 c {a} 200 200 {a} 200 150 c h S");
    let (_, outcome) = export(&out_and_back, &R2000);
    assert_eq!((outcome.circles, outcome.arcs), (0, 4));
    let clockwise = format!("200 150 m 200 {b} {a} 100 150 100 c {b} 100 100 {b} 100 150 c 100 {a} {b} 200 150 200 c {a} 200 200 {a} 200 150 c h S");
    let (_, outcome) = export(&clockwise, &R2000);
    assert_eq!((outcome.circles, outcome.arcs), (1, 0));
}

/// DXF draws an ARC counter-clockwise from its start angle: a clockwise PDF arc must be
/// written from its end, or the file holds the other three quarters of the circle.
#[test]
fn a_clockwise_quarter_arc_keeps_its_quarter() {
    let k = 0.552_284_75 * 50.0;
    // From the bottom of the circle about (150, 150) clockwise to its left.
    let content = format!("150 100 m {} 100 100 {} 100 150 c S", 150.0 - k, 150.0 - k);
    let (file, outcome) = export(&content, &DxfOptions { units: DxfUnits::Inches, scale: 72.0, ..R2000 });
    assert_eq!(outcome.arcs, 1);
    let found = entities(&file);
    let EntityKind::Arc { center, radius, start_angle, end_angle } = found[0] else { panic!("{found:?}") };
    assert!((center[0] - 150.0).abs() < 0.1 && (center[1] - 150.0).abs() < 0.1 && (radius - 50.0).abs() < 0.1);
    // The drawn quarter lies between 180° and 270° (below-left of the centre).
    let sweep = (end_angle - start_angle).rem_euclid(360.0);
    assert!((sweep - 90.0).abs() < 0.5, "{start_angle} to {end_angle}");
    let mid = (start_angle + sweep / 2.0).rem_euclid(360.0);
    assert!(mid > 180.0 && mid < 270.0, "{start_angle} to {end_angle}");
}

#[test]
fn a_cubic_that_is_not_an_arc_is_an_exact_spline() {
    let (file, outcome) = export("0 0 m 50 200 150 -200 200 0 c S", &R2000);
    let found = entities(&file);
    let [EntityKind::Spline(s)] = found.as_slice() else { panic!("{found:?}") };
    assert_eq!((s.degree, s.control.len()), (3, 4));
    assert_eq!(outcome.splines, 1);
}

/// A curve that doubles back, or one too short to tell its way round, has end angles that
/// DXF would draw as nearly the whole circle: it is a spline, not an arc.
#[test]
fn a_curve_that_doubles_back_or_is_tiny_is_not_an_arc() {
    for content in ["100 100 m 130 100.01 100 100 90 100.01 c S", "100.28 100.29 m 100.43 100.45 100.29 100.24 100.16 100.1 c S"] {
        let (file, outcome) = export(content, &R2000);
        assert_eq!((outcome.arcs, outcome.circles), (0, 0), "{content}");
        for kind in entities(&file) {
            if let EntityKind::Arc { start_angle, end_angle, .. } = kind {
                let sweep = (end_angle - start_angle).rem_euclid(360.0);
                assert!(sweep < 180.0, "{content}: {sweep}");
            }
        }
    }
}

/// A page whose catalog holds `ocprops`, drawing `content` with layer 5 as `/L` in its
/// properties and the form 6 as `/F`; `extra` are objects from 5 on.
fn layered(content: &str, ocprops: &str, extra: &[&str]) -> Document {
    let pdf = Pdf::new()
        .obj(format!("<< /Type /Catalog /Pages 2 0 R /OCProperties {ocprops} >>"))
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /L 5 0 R >> /XObject << /F 6 0 R >> >> >>")
        .stream("", content)
        .objs(extra);
    Document::open(Arc::new(pdf.build())).unwrap()
}

const OFF_LAYER: &str = "<< /OCGs [5 0 R] /D << /OFF [5 0 R] >> >>";
const LAYER: &str = "<< /Type /OCG /Name (L) >>";

/// Switched-off layers are not drawn: a marked section, a form and an inner section are
/// left out and counted; a layer that is on, or none, is written as before.
#[test]
fn content_in_a_layer_that_is_off_is_left_out_and_counted() {
    let opts = &R2000;
    let content = "0 0 10 10 re S /OC /L BDC 20 0 10 10 re S /Span BMC 40 0 10 10 re S EMC EMC 60 0 10 10 re S";
    let doc = layered(content, OFF_LAYER, &[LAYER]);
    let (file, outcome) = dxf(&doc, 0, opts).unwrap();
    assert_eq!((entities(&file).len(), outcome.skipped_hidden), (2, 2));
    let on = layered(content, "<< /OCGs [5 0 R] /D << >> >>", &[LAYER]);
    let (file, outcome) = dxf(&on, 0, opts).unwrap();
    assert_eq!((entities(&file).len(), outcome.skipped_hidden), (4, 0));
    // A base state of OFF with the group listed ON shows it; without, hides it.
    let base_off = "<< /OCGs [5 0 R] /D << /BaseState /OFF /ON [5 0 R] >> >>";
    assert_eq!(dxf(&layered(content, base_off, &[LAYER]), 0, opts).unwrap().1.skipped_hidden, 0);
    let all_off = "<< /OCGs [5 0 R] /D << /BaseState /OFF >> >>";
    assert_eq!(dxf(&layered(content, all_off, &[LAYER]), 0, opts).unwrap().1.skipped_hidden, 2);
}

#[test]
fn a_form_or_membership_dictionary_in_an_off_layer_is_left_out() {
    let form_off = form("0 0 5 5 re S", "/OC 5 0 R");
    let doc = layered("/F Do 20 0 10 10 re S", OFF_LAYER, &[LAYER, &form_off]);
    let (file, outcome) = dxf(&doc, 0, &R2000).unwrap();
    assert_eq!((entities(&file).len(), outcome.skipped_hidden), (1, 1));
    // An OCMD of all-off policy over the off group hides; AnyOn over it hides; AllOff shows.
    let ocmd = |p: &str| format!("<< /Type /OCMD /OCGs [5 0 R] /P /{p} >>");
    for (policy, hidden) in [("AnyOn", 1), ("AllOn", 1), ("AllOff", 0), ("AnyOff", 0)] {
        let ocmd = ocmd(policy);
        let marked = form("0 0 5 5 re S", "/OC 7 0 R");
        let doc = layered("/F Do", OFF_LAYER, &[LAYER, &marked, &ocmd]);
        let (_, outcome) = dxf(&doc, 0, &R2000).unwrap();
        assert_eq!(outcome.skipped_hidden, hidden, "{policy}");
    }
}

/// A membership dictionary naming one group by reference hides with it; one naming none, or
/// naming groups by an indirect array, follows the spec's reading.
#[test]
fn membership_dictionaries_read_single_empty_and_indirect_group_lists() {
    let marked = form("0 0 5 5 re S", "/OC 7 0 R");
    for (ocmd, hidden) in [
        ("<< /Type /OCMD /OCGs 5 0 R >>", 1),
        ("<< /Type /OCMD /OCGs 8 0 R >>", 1),
        ("<< /Type /OCMD /OCGs [] /P /AnyOff >>", 0),
        ("<< /Type /OCMD /OCGs [] >>", 0),
    ] {
        let doc = layered("/F Do", OFF_LAYER, &[LAYER, &marked, ocmd, "[5 0 R]"]);
        assert_eq!(dxf(&doc, 0, &R2000).unwrap().1.skipped_hidden, hidden, "{ocmd}");
    }
}

/// Groups 5 and 8 with 5 off or both on; the form `/F` (6) is marked by the membership
/// dictionary 7 holding `ocmd`'s tail.
fn membership(config: &str, ocmd: &str) -> DxfOutcome {
    let props = format!("<< /OCGs [5 0 R 8 0 R] /D << {config} >> >>");
    let marked = form("0 0 5 5 re S", "/OC 7 0 R");
    let doc = layered("/F Do", &props, &[LAYER, &marked, ocmd, LAYER]);
    dxf(&doc, 0, &R2000).unwrap().1
}

/// Every policy is evaluated whatever the group states, so a policy over groups that are all on
/// can hide (AnyOff, AllOff) and one over groups that are partly off can show.
#[test]
fn membership_policies_are_evaluated_over_groups_that_are_all_on_or_partly_off() {
    let ocmd = |p: &str| format!("<< /Type /OCMD /OCGs [5 0 R 8 0 R] /P /{p} >>");
    // (policy, hidden with both on, hidden with 5 off)
    for (policy, all_on, some_off) in [("AllOn", 0, 1), ("AnyOn", 0, 0), ("AnyOff", 1, 0), ("AllOff", 1, 1)] {
        assert_eq!(membership("", &ocmd(policy)).skipped_hidden, all_on, "{policy} all on");
        assert_eq!(membership("/OFF [5 0 R]", &ocmd(policy)).skipped_hidden, some_off, "{policy} some off");
    }
    assert_eq!(membership("", "<< /Type /OCMD /OCGs [5 0 R 8 0 R] >>").skipped_hidden, 0, "default AnyOn");
}

/// A visibility expression decides, ahead of `/OCGs` and `/P`.
#[test]
fn a_visibility_expression_is_evaluated_and_takes_precedence() {
    // Group 5 is off, 8 is on.
    for (ve, hidden) in [
        ("[/Not 5 0 R]", 0),
        ("[/Not 8 0 R]", 1),
        ("[/And 5 0 R 8 0 R]", 1),
        ("[/And 8 0 R 8 0 R]", 0),
        ("[/Or 5 0 R 8 0 R]", 0),
        ("[/Or 5 0 R 5 0 R]", 1),
        ("[/Or 5 0 R [/And 8 0 R [/Not 5 0 R]]]", 0),
        ("[/And 8 0 R [/Not [/Or 5 0 R 8 0 R]]]", 1),
    ] {
        let ocmd = format!("<< /Type /OCMD /VE {ve} /OCGs [5 0 R] /P /AllOn >>");
        let outcome = membership("/OFF [5 0 R]", &ocmd);
        assert_eq!((outcome.skipped_hidden, outcome.unreadable_visibility), (hidden, 0), "{ve}");
    }
}

/// A malformed or over-cap expression is counted, then the groups and policy decide: here group
/// 5 is off and the policy is AllOn, so what it marks is left out.
#[test]
fn a_malformed_or_oversized_visibility_expression_is_counted_and_falls_back_to_the_groups() {
    let deep = format!("{}8 0 R{}", "[/Not ".repeat(40), "]".repeat(40));
    let wide = format!("[/Or {}]", "8 0 R ".repeat(5000));
    for ve in [
        "[/Xor 8 0 R]",
        "[/Not 5 0 R 8 0 R]",
        "[/And]",
        "[]",
        "8 0 R",
        "[/Not 9 0 R]",
        "[/Not 3 0 R]",
        "[/Not << /Type /OCG >>]",
        deep.as_str(),
        wide.as_str(),
    ] {
        let ocmd = format!("<< /Type /OCMD /VE {ve} /OCGs [5 0 R] /P /AllOn >>");
        let outcome = membership("/OFF [5 0 R]", &ocmd);
        assert_eq!((outcome.skipped_hidden, outcome.unreadable_visibility), (1, 1), "{}", &ve[..ve.len().min(40)]);
        // With the groups all on the same fallback shows it.
        let outcome = membership("", &ocmd);
        assert_eq!((outcome.skipped_hidden, outcome.unreadable_visibility), (0, 1), "{}", &ve[..ve.len().min(40)]);
    }
    // Within the caps, nesting 33 arrays deep (depth 32) is read, and a deeper one is not.
    let nested = |n: usize| format!("{}8 0 R{}", "[/Not ".repeat(n), "]".repeat(n));
    let outcome = membership("/OFF [5 0 R]", &format!("<< /Type /OCMD /VE {} >>", nested(33)));
    assert_eq!((outcome.skipped_hidden, outcome.unreadable_visibility), (1, 0));
    let outcome = membership("/OFF [5 0 R]", &format!("<< /Type /OCMD /VE {} /OCGs [5 0 R] >>", nested(34)));
    assert_eq!((outcome.skipped_hidden, outcome.unreadable_visibility), (1, 1));
}

/// `/Type`, `/P` and `/VE` given by reference are read as if direct.
#[test]
fn indirect_type_policy_and_expression_are_read() {
    let with = |ocmd: &str, tail: &str| {
        let props = "<< /OCGs [5 0 R 8 0 R] /D << >> >>";
        let marked = form("0 0 5 5 re S", "/OC 7 0 R");
        let doc = layered("/F Do", props, &[LAYER, &marked, ocmd, LAYER, tail]);
        dxf(&doc, 0, &R2000).unwrap().1
    };
    // Both groups are on: AllOff hides, the default AnyOn shows.
    let o = with("<< /Type /OCMD /OCGs [5 0 R 8 0 R] /P 9 0 R >>", "/AllOff");
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (1, 0));
    let o = with("<< /Type 9 0 R /OCGs [5 0 R 8 0 R] /P /AllOff >>", "/OCMD");
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (1, 0));
    let o = with("<< /Type /OCMD /VE 9 0 R >>", "[/Not 8 0 R]");
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (1, 0));
}

/// An entry used again is answered from what was found the first time, so reading it costs
/// once however often it marks content; and the whole export shares one budget, past which an
/// entry is counted and drawn.
#[test]
fn optional_content_work_is_cached_by_reference_and_budgeted_for_the_export() {
    let groups = "5 0 R ".repeat(80_000);
    let build = |entries: usize, uses: usize| {
        let mut pdf = Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>");
        let props: String = (0..entries).map(|i| format!("/P{i} {} 0 R ", 6 + i)).collect();
        let content: String = (0..uses).map(|i| format!("/OC /P{} BDC 0 0 5 5 re S EMC ", i % entries)).collect();
        pdf = pdf
            .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << {props} >> >> >>"))
            .stream("", content)
            .obj(LAYER);
        for _ in 0..entries {
            pdf = pdf.obj(format!("<< /Type /OCMD /OCGs [{groups}] >>"));
        }
        dxf(&Document::open(Arc::new(pdf.build())).unwrap(), 0, &R2000).unwrap().1
    };
    // One entry used 100 times: read once, so every use hides and none is unreadable.
    let o = build(1, 100);
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (100, 0));
    // Thirteen different entries of 80,000 groups each are more than the budget holds.
    let o = build(13, 13);
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (12, 1));
}

/// Null and dangling entries name no group, so a membership dictionary of nothing shows.
#[test]
fn null_and_dangling_group_entries_name_nothing() {
    for ocgs in ["[null]", "[99 0 R]", "99 0 R", "null"] {
        let outcome = membership("/OFF [5 0 R]", &format!("<< /Type /OCMD /OCGs {ocgs} /P /AllOff >>"));
        assert_eq!((outcome.skipped_hidden, outcome.unreadable_visibility), (0, 0), "{ocgs}");
    }
}

/// Patterns, shadings and annotations are counted where they would have drawn.
#[test]
fn patterns_shadings_and_annotations_are_counted() {
    let content = "/Pattern cs /P1 scn 0 0 10 10 re f /Pattern CS /P1 SCN 20 0 10 10 re S 0 g 40 0 10 10 re f \
                   q /Pattern cs /P1 scn 60 0 10 10 re f Q 80 0 10 10 re f 100 0 10 10 re B";
    let (file, outcome) = export(content, &R2000);
    assert_eq!((outcome.skipped_patterns, outcome.skipped_shadings, entities(&file).len()), (4, 0, 6));
    // A form drawn under a pattern fill inherits it; a plain fill does not.
    let inner = form("0 0 5 5 re f", "");
    let (_, outcome) = dxf(&page("/Pattern cs /P1 scn /F Do 0 g /F Do", "", &[&inner]), 0, &R2000).unwrap();
    assert_eq!(outcome.skipped_patterns, 1);
    let (_, outcome) = export("/S1 sh 0 0 5 5 re S /S1 sh", &R2000);
    assert_eq!(outcome.skipped_shadings, 2);
    // Inside a switched-off layer they are left out and counted as hidden only.
    let doc = layered("/OC /L BDC /S1 sh /Pattern cs /P1 scn 0 0 5 5 re f EMC", OFF_LAYER, &[LAYER]);
    let outcome = dxf(&doc, 0, &R2000).unwrap().1;
    assert_eq!((outcome.skipped_shadings, outcome.skipped_patterns, outcome.skipped_hidden), (0, 0, 2));
}

#[test]
fn annotations_that_would_show_are_counted() {
    let ap = "/AP << /N 5 0 R >>";
    let square = |extra: &str| format!("<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] {extra} >>");
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R] >>")
        .stream("", "")
        .obj(form("0 0 5 5 re S", ""))
        .obj(LAYER)
        .obj(square(ap))
        .obj(square(&format!("{ap} /F 2")))
        .obj(square(&format!("{ap} /F 32")))
        .obj(format!("<< /Type /Annot /Subtype /Popup /Rect [0 0 1 1] {ap} >>"))
        .obj(square(""))
        .obj(square(&format!("{ap} /OC 6 0 R")))
        .obj(square(&format!("{ap} /F 4")))
        .obj(square(&format!("{ap} /OC 99 0 R")));
    let doc = Document::open(Arc::new(pdf.build())).unwrap();
    let outcome = dxf(&doc, 0, &R2000).unwrap().1;
    // Shown: 7, 13 and 14 (the dangling /OC is null, not unreadable).
    assert_eq!((outcome.skipped_annotations, outcome.unreadable_visibility), (3, 0));
}

#[test]
fn a_closed_rectangle_is_one_polyline_with_the_close_flag() {
    for content in ["10 10 100 50 re S", "10 10 m 110 10 l 110 60 l 10 60 l h S", "10 10 m 110 10 l 110 60 l 10 60 l f"] {
        let (file, outcome) = export(content, &R2000);
        let found = entities(&file);
        let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{content}: {found:?}") };
        assert!(p.closed, "{content}");
        // The close is the flag: the first vertex is not repeated.
        assert_eq!(p.vertices.len(), 4, "{content}");
        assert_eq!(outcome.polylines, 1);
    }
}

#[test]
fn an_open_stroke_stays_open_and_n_draws_nothing() {
    let (file, _) = export("10 10 m 100 10 l 100 100 l S 0 0 m 50 50 l n", &R2000);
    let found = entities(&file);
    let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
    assert!(!p.closed);
    assert_eq!(p.vertices.len(), 3);
}

#[test]
fn units_are_declared_and_the_coordinates_agree() {
    for (units, code, inch) in [(DxfUnits::Millimetres, 4, 25.4), (DxfUnits::Metres, 6, 0.0254), (DxfUnits::Inches, 1, 1.0)] {
        let (file, _) = export("0 0 m 72 0 l S", &DxfOptions { units, ..R2000 });
        let tags = craft_dxf::parse(&file).unwrap();
        assert_eq!(Dxf::read(&tags).header.insunits(), code);
        let found = entities(&file);
        let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
        // 72 pt is one inch.
        assert!((p.vertices[1].x - p.vertices[0].x - inch).abs() < 1e-9, "{units:?}: {p:?}");
    }
}

#[test]
fn the_drawing_scale_multiplies_through_to_the_coordinates() {
    let width = |scale: f64| {
        let (file, _) = export(&circle(100.0, 100.0, 20.0), &DxfOptions { scale, ..R2000 });
        match entities(&file).first() {
            Some(EntityKind::Circle { radius, .. }) => *radius,
            other => panic!("{other:?}"),
        }
    };
    assert!((width(2.0) / width(1.0) - 2.0).abs() < 1e-9);
    assert_eq!(dxf(&page("", "", &[]), 0, &DxfOptions { scale: 0.0, ..R2000 }), Err(DxfError::BadOptions));
    assert_eq!(dxf(&page("", "", &[]), 0, &DxfOptions { scale: f64::NAN, ..R2000 }), Err(DxfError::BadOptions));
    // A tolerance of zero or less cannot be met by chords, and is not swapped for a looser one.
    for tolerance in [0.0, -0.0, -1.0] {
        let opts = DxfOptions { tolerance, version: DxfVersion::R12, ..R2000 };
        assert_eq!(dxf(&page("0 0 m 0 10 10 10 10 0 c S", "", &[]), 0, &opts), Err(DxfError::BadOptions), "{tolerance}");
    }
    assert_eq!(dxf(&page("", "", &[]), 1, &R2000), Err(DxfError::NoPage));
}

/// Both refuse the whole file in older CAD readers that cutting tables still run.
#[test]
fn the_output_carries_no_material_objects_and_no_group_94() {
    let content = format!("10 10 m 100 10 l 100 100 l h S {} 0 0 m 50 200 150 -200 200 0 c S", circle(300.0, 300.0, 20.0));
    for version in [DxfVersion::R12, DxfVersion::R2000, DxfVersion::R2004] {
        let (file, _) = export(&content, &DxfOptions { version, ..R2000 });
        for t in craft_dxf::parse(&file).unwrap() {
            assert_ne!(t.code, 94, "{version:?}");
            if t.code == 0 {
                let kind = t.str();
                assert!(kind != "MATERIAL" && kind != "MLEADERSTYLE", "{version:?}: {kind}");
            }
        }
    }
}

#[test]
fn r12_writes_classic_entities_and_counts_the_flattened_curves() {
    let content = format!("{} 0 0 m 50 200 150 -200 200 0 c S 10 10 50 50 re S", circle(300.0, 300.0, 20.0));
    let (file, outcome) = export(&content, &DxfOptions { version: DxfVersion::R12, ..R2000 });
    let tags = craft_dxf::parse(&file).unwrap();
    assert_eq!(Dxf::read(&tags).header.acadver().as_deref(), Some("AC1009"));
    let found = entities(&file);
    assert!(found.iter().all(|k| !matches!(k, EntityKind::Spline(_) | EntityKind::LwPolyline(_))), "{found:?}");
    assert_eq!(found.iter().filter(|k| matches!(k, EntityKind::Polyline(_))).count(), 2, "{found:?}");
    assert_eq!((outcome.circles, outcome.splines, outcome.splines_flattened), (1, 0, 1));
}

#[test]
fn text_and_images_are_counted_not_written() {
    let image =
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n\x00\nendstream";
    let d = page("BT /F1 12 Tf (a) Tj ET BT (b) Tj ET /F Do BI /W 1 /H 1 /CS /G /BPC 8 ID \x00 EI 0 0 m 10 0 l S", "", &[image]);
    let (file, outcome) = dxf(&d, 0, &R2000).unwrap();
    assert_eq!((outcome.skipped_text, outcome.skipped_images), (2, 2));
    assert_eq!(entities(&file).len(), 1);
}

#[test]
fn an_empty_page_still_produces_a_loadable_file() {
    for version in [DxfVersion::R12, DxfVersion::R2000, DxfVersion::R2018] {
        let (file, outcome) = export("", &DxfOptions { version, ..R2000 });
        let tags = craft_dxf::parse(&file).unwrap();
        let read = Dxf::read(&tags);
        assert!(read.sections > 0 && read.entities.is_empty(), "{version:?}");
        assert_eq!(outcome, DxfOutcome::default());
    }
}

/// A form is drawn under its own matrix and the `cm` before it; one that draws itself is
/// entered once.
#[test]
fn forms_are_drawn_where_the_page_puts_them_and_cycles_end() {
    let f = form("0 0 m 10 0 l S /F Do", "/Matrix [2 0 0 2 0 0] /Resources << /XObject << /F 5 0 R >> >>");
    let d = page("q 1 0 0 1 100 200 cm /F Do Q", "", &[&f]);
    let (file, outcome) = dxf(&d, 0, &DxfOptions { units: DxfUnits::Inches, scale: 72.0, ..R2000 }).unwrap();
    let found = entities(&file);
    let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
    let ends = [(p.vertices[0].x, p.vertices[0].y), (p.vertices[1].x, p.vertices[1].y)];
    assert_eq!(ends, [(100.0, 200.0), (120.0, 200.0)]);
    assert!(!outcome.truncated);
}

/// A rotated page exports as it is shown: a line along the top of the page is still along a
/// page edge, inside the displayed page.
#[test]
fn a_rotated_page_exports_as_shown() {
    let d = page("0 700 m 600 700 l S", "/Rotate 90", &[]);
    let (file, _) = dxf(&d, 0, &DxfOptions { units: DxfUnits::Inches, scale: 72.0, ..R2000 }).unwrap();
    let found = entities(&file);
    let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
    let (a, b) = (p.vertices[0], p.vertices[1]);
    // Shown turned, the page is 792 wide and 612 high, and the line runs up it.
    assert!((a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() > 500.0, "{p:?}");
    for v in [a, b] {
        assert!((0.0..=792.0).contains(&v.x) && (0.0..=612.0).contains(&v.y), "{p:?}");
    }
}

fn within(content: &str, opts: &DxfOptions, limits: DxfLimits) -> (Vec<u8>, DxfOutcome) {
    dxf_within(&page(content, "", &[]), 0, opts, limits).unwrap()
}

/// Every vertex, centre and control point written, with one more for each entity: what the
/// point cap counts.
fn points(file: &[u8]) -> usize {
    entities(file)
        .iter()
        .map(|k| match k {
            EntityKind::LwPolyline(p) => p.vertices.len(),
            EntityKind::Polyline(p) => p.vertices.len(),
            EntityKind::Spline(s) => s.control.len(),
            _ => 1,
        } + 1)
        .sum()
}

#[test]
fn more_segments_than_the_cap_end_the_walk_and_say_so() {
    let limits = DxfLimits { segments: 100, ..DxfLimits::default() };
    let (file, outcome) = within(&"0 0 m 1 1 l S ".repeat(500), &R2000, limits);
    assert!(outcome.truncated);
    let found = entities(&file);
    assert!(!found.is_empty() && found.len() <= 100, "{}", found.len());
}

/// On R12 every cubic becomes chords (about 95 each here): the points written are capped, not
/// only the segments read.
#[test]
fn chords_past_the_point_cap_are_not_written_and_say_so() {
    let content = "0 0 m 50 200 150 -200 200 0 c S ".repeat(50);
    let opts = DxfOptions { version: DxfVersion::R12, tolerance: 0.05, ..R2000 };
    let (file, outcome) = within(&content, &opts, DxfLimits { points: 300, ..DxfLimits::default() });
    assert!(outcome.truncated);
    let written = points(&file);
    assert!(written > 0 && written <= 300, "{written}");
    // One subpath of chained cubics: the chords that fit are written, and the run stops there
    // rather than growing past the cap.
    let chained = format!("0 0 m {}S", "50 200 150 -200 200 0 c ".repeat(50));
    let (file, outcome) = within(&chained, &opts, DxfLimits { points: 300, ..DxfLimits::default() });
    assert!(outcome.truncated);
    let written = points(&file);
    assert!(written > 100 && written <= 300, "{written}");
    // Under the default cap the same page is written whole, far past 300 points.
    let (file, outcome) = within(&content, &opts, DxfLimits::default());
    assert!(!outcome.truncated && points(&file) > 1000, "{}", points(&file));
}

#[test]
fn splines_count_against_the_point_cap() {
    let content = "0 0 m 50 200 150 -200 200 0 c S ".repeat(50);
    let (file, outcome) = within(&content, &R2000, DxfLimits { points: 52, ..DxfLimits::default() });
    assert!(outcome.truncated);
    // Four control points and the entity: ten splines fit in 52.
    assert_eq!((outcome.splines, entities(&file).len()), (10, 10));
}

/// `q` nested past the stack bound ends the walk: a path painted under it is not read.
#[test]
fn q_nested_past_the_bound_ends_the_walk() {
    let (file, outcome) = export(&format!("0 0 m 10 0 l S {} 0 0 m 0 10 l S", "q ".repeat(1000)), &R2000);
    assert!(outcome.truncated);
    let found = entities(&file);
    let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
    assert_eq!(p.vertices[1].y, 0.0);
    // Nesting within the bound is followed to the end.
    let (file, outcome) = export(&format!("{} 0 0 m 10 0 l S", "q ".repeat(200)), &R2000);
    assert!(!outcome.truncated && entities(&file).len() == 1);
}

/// `1.0e999` reads as an infinite real: a point it puts out of reach is skipped, and the path
/// after it is drawn.
#[test]
fn a_non_finite_operand_skips_its_operator_only() {
    let (file, outcome) = export("1.0e999 0 m 10 10 l S 0 0 m 10 0 l 10 1.0e999 l 20 0 l S", &R2000);
    assert!(!outcome.truncated);
    let found = entities(&file);
    let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
    let mm = 25.4 / 72.0;
    assert_eq!(p.vertices.len(), 3, "{p:?}");
    for (v, x) in p.vertices.iter().zip([0.0, 10.0, 20.0]) {
        assert!((v.x - x * mm).abs() < 1e-9 && v.y.abs() < 1e-9, "{p:?}");
    }
}

/// An operator short of operands, or a curve with no current point, is skipped.
#[test]
fn missing_operands_skip_their_operator_only() {
    let (file, outcome) = export("5 m 1 2 3 4 5 6 c S 0 0 m 5 l 10 0 l 1 2 c 20 0 l S", &R2000);
    assert!(!outcome.truncated);
    let found = entities(&file);
    let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
    assert_eq!(p.vertices.len(), 3, "{p:?}");
}

#[test]
fn a_scale_that_makes_the_page_infinite_is_refused() {
    let d = page("0 0 m 10 0 l S", "/MediaBox [0 0 1.0e300 1.0e300]", &[]);
    assert_eq!(dxf(&d, 0, &DxfOptions { scale: 1e10, ..R2000 }), Err(DxfError::BadOptions));
    assert!(dxf(&d, 0, &R2000).is_ok());
    assert_eq!(dxf(&page("", "", &[]), 0, &DxfOptions { scale: f64::MAX, ..R2000 }), Err(DxfError::BadOptions));
}

/// A point that is finite on the page but not once scaled is refused, not written as infinity.
#[test]
fn a_drawing_that_scales_past_finite_is_refused() {
    let d = page("1.0e300 0 m 0 0 l S", "", &[]);
    assert_eq!(dxf(&d, 0, &DxfOptions { scale: 1e10, ..R2000 }), Err(DxfError::BadOptions));
    assert!(dxf(&d, 0, &R2000).is_ok());
}

/// A shallow arc whose centre is far outside its points: at a scale where the points stay
/// finite but the centre does not, it is written another way, never with an infinite centre.
#[test]
fn an_arc_whose_centre_scales_past_finite_is_not_written_as_an_arc() {
    let (r, c) = (1.0e6, [500.0, 500.0 - 1.0e6]);
    let half = (500.0_f64 / r).asin();
    let (a0, a1) = (std::f64::consts::FRAC_PI_2 + half, std::f64::consts::FRAC_PI_2 - half);
    let k = 4.0 / 3.0 * ((a1 - a0) / 4.0).tan() * r;
    let at = |a: f64| [c[0] + r * a.cos(), c[1] + r * a.sin()];
    let (p0, p3) = (at(a0), at(a1));
    let p1 = [p0[0] - k * a0.sin(), p0[1] + k * a0.cos()];
    let p2 = [p3[0] + k * a1.sin(), p3[1] - k * a1.cos()];
    let content = format!("{} {} m {} {} {} {} {} {} c S", p0[0], p0[1], p1[0], p1[1], p2[0], p2[1], p3[0], p3[1]);
    // At scale 1 it is an arc.
    let (file, _) = export(&content, &POINTS);
    assert!(matches!(entities(&file).as_slice(), [EntityKind::Arc { .. }]), "{:?}", entities(&file));
    let big = DxfOptions { scale: 72.0e305, ..POINTS };
    let (file, _) = export(&content, &big);
    let found = entities(&file);
    let [EntityKind::Spline(sp)] = found.as_slice() else { panic!("{found:?}") };
    assert!(sp.control.iter().flatten().all(|v| v.is_finite()), "{sp:?}");
}

/// A loose circle whose points stay finite at a scale where its radius does not: it is written
/// as one curve per quarter, never as a CIRCLE with an infinite radius.
#[test]
fn a_circle_whose_radius_scales_past_finite_is_not_written_as_a_circle() {
    let (r, h) = (1000.0_f64, 10.0);
    let at = |a: f64| [r * a.cos(), r * a.sin()];
    let mut content = String::new();
    for i in 0..4 {
        let (a0, a1) = (
            std::f64::consts::FRAC_PI_4 + f64::from(i) * std::f64::consts::FRAC_PI_2,
            std::f64::consts::FRAC_PI_4 + f64::from(i + 1) * std::f64::consts::FRAC_PI_2,
        );
        let (p0, p3) = (at(a0), at(a1));
        if i == 0 {
            content.push_str(&format!("{} {} m ", p0[0], p0[1]));
        }
        let p1 = [p0[0] - h * a0.sin(), p0[1] + h * a0.cos()];
        let p2 = [p3[0] + h * a1.sin(), p3[1] - h * a1.cos()];
        content.push_str(&format!("{} {} {} {} {} {} c ", p1[0], p1[1], p2[0], p2[1], p3[0], p3[1]));
    }
    content.push_str("h S");
    let loose = DxfOptions { tolerance: r, ..POINTS };
    let (file, _) = export(&content, &loose);
    assert!(matches!(entities(&file).as_slice(), [EntityKind::Circle { .. }]), "{:?}", entities(&file));
    // Points and page reach 717 and 792 times the scale; the radius 1000 times it.
    let big = DxfOptions { scale: 72.0 * 1.9e305, ..loose };
    let (file, outcome) = export(&content, &big);
    let found = entities(&file);
    assert_eq!(outcome.circles, 0, "{found:?}");
    assert_eq!(found.iter().filter(|k| matches!(k, EntityKind::Spline(_))).count(), 4, "{found:?}");
    for k in &found {
        if let EntityKind::Spline(sp) = k {
            assert!(sp.control.iter().flatten().all(|v| v.is_finite()), "{sp:?}");
        }
    }
}

/// Content whose predictor parameters are given by reference decodes as with them given
/// directly: the line is drawn, not lost to a predictor tag read as part of an operand.
#[test]
fn content_with_decode_parameters_by_reference_is_read_with_them() {
    use pdfcraft_cos::{Dict, ObjRef, Object, Stream};
    let row = b"0 0 m 10 0 l S";
    // One PNG Up row: its tag, then the row, which above nothing is itself.
    let data = [b"\x02".as_slice(), row].concat();
    let mut parms = Dict::new();
    parms.set(b"Predictor".to_vec(), Object::Int(12));
    parms.set(b"Columns".to_vec(), Object::Int(i64::try_from(row.len()).unwrap()));
    let drawn = |by_ref: bool| {
        let mut doc = page("", "", &[]);
        let p = if by_ref { Object::Ref(doc.add(Object::Dict(parms.clone()))) } else { Object::Dict(parms.clone()) };
        let mut s = Stream::flate(Dict::new(), &data);
        s.dict.set(b"DecodeParms".to_vec(), p);
        let c = doc.add(Object::Stream(s));
        doc.update_dict(ObjRef { num: 3, generation: 0 }, |d| d.set(b"Contents".to_vec(), Object::Ref(c))).unwrap();
        let (file, outcome) = dxf(&doc, 0, &R2000).unwrap();
        (entities(&file), outcome.unreadable_streams)
    };
    let (direct, by_ref) = (drawn(false), drawn(true));
    assert!(matches!(direct.0.as_slice(), [EntityKind::LwPolyline(_)]), "{direct:?}");
    assert_eq!(by_ref, direct);
}

#[test]
fn a_form_drawing_itself_under_two_names_is_entered_once() {
    let f = form("0 0 m 1 0 l S /F Do /G Do", "/Resources << /XObject << /F 5 0 R /G 5 0 R >> >>");
    let (file, outcome) = dxf(&page("/F Do", "", &[&f]), 0, &R2000).unwrap();
    assert!(!outcome.truncated);
    assert_eq!(entities(&file).len(), 1);
}

/// The straight edges of the polylines in a file, as `(from, to)` in drawing units.
fn edges(file: &[u8]) -> Vec<([f64; 2], [f64; 2])> {
    let mut out = Vec::new();
    for k in entities(file) {
        let EntityKind::LwPolyline(p) = k else { continue };
        let v: Vec<[f64; 2]> = p.vertices.iter().map(|v| [v.x, v.y]).collect();
        out.extend(v.windows(2).map(|w| (w[0], w[1])));
        if p.closed
            && let (Some(a), Some(b)) = (v.last(), v.first())
        {
            out.push((*a, *b));
        }
    }
    out
}

const POINTS: DxfOptions = DxfOptions { units: DxfUnits::Inches, scale: 72.0, ..R2000 };

/// A closed subpath whose curve is written as a SPLINE still has its closing edge, from where
/// the curve ends back to the start, and not one closing only the straight run after it.
#[test]
fn a_closed_path_split_by_a_curve_keeps_its_closing_edge() {
    let (file, outcome) = export("0 0 m 0 100 100 100 100 0 c h S", &POINTS);
    assert_eq!(outcome.splines, 1);
    assert_eq!(edges(&file), [([100.0, 0.0], [0.0, 0.0])]);
    let (file, _) = export("0 0 m 0 100 100 100 100 0 c 100 -50 l h S", &POINTS);
    assert_eq!(edges(&file), [([100.0, 0.0], [100.0, -50.0]), ([100.0, -50.0], [0.0, 0.0])]);
    // Ending on its start, it needs no edge of its own.
    let (file, _) = export("0 0 m 0 100 100 100 100 0 c 0 0 l h S", &POINTS);
    assert_eq!(edges(&file), [([100.0, 0.0], [0.0, 0.0])]);
}

/// R13 and R14 have SPLINE: a cubic that is not an arc stays exact.
#[test]
fn r13_and_r14_keep_cubics_as_splines() {
    for version in [DxfVersion::R13, DxfVersion::R14] {
        let (file, outcome) = export("0 0 m 50 200 150 -200 200 0 c S", &DxfOptions { version, ..R2000 });
        assert_eq!((outcome.splines, outcome.splines_flattened), (1, 0), "{version:?}");
        assert!(matches!(entities(&file).as_slice(), [EntityKind::Spline(_)]), "{version:?}");
    }
}

fn cubic_point(q: [[f64; 2]; 4], t: f64) -> [f64; 2] {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    [0, 1].map(|a| (0..4).map(|i| w[i] * q[i][a]).sum())
}

fn to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

/// A form that draws itself at the depth limit is skipped as a cycle, not taken for a limit
/// reached: the walk goes on to the page content after it.
#[test]
fn a_cycle_at_the_depth_limit_does_not_end_the_walk() {
    // Forms 5 to 36 nest 32 deep; the last one draws itself.
    let forms: Vec<String> = (5..37)
        .map(|n| {
            let next = if n == 36 { n } else { n + 1 };
            let body = if n == 36 { "0 0 m 10 0 l S /F Do" } else { "/F Do" };
            form(body, &format!("/Resources << /XObject << /F {next} 0 R >> >>"))
        })
        .collect();
    let extra: Vec<&str> = forms.iter().map(String::as_str).collect();
    let d = page("/F Do 500 500 m 600 500 l S", "", &extra);
    let (file, outcome) = dxf(&d, 0, &R2000).unwrap();
    assert!(!outcome.truncated);
    let found = entities(&file);
    let tops: Vec<f64> = found
        .iter()
        .filter_map(|k| match k {
            EntityKind::LwPolyline(p) => p.vertices.first().map(|v| v.y),
            _ => None,
        })
        .collect();
    assert!(tops.iter().any(|y| *y > 100.0), "the page's own line after the form is drawn: {found:?}");
}

/// R12 chords stay within the tolerance however many it takes; one the point cap can't hold
/// ends the export as truncated rather than being written coarser.
#[test]
fn r12_chords_keep_the_tolerance_or_say_they_cannot() {
    let q = [[0.0, 0.0], [0.0, 1000.0], [1000.0, 1000.0], [1000.0, 0.0]];
    let content = "0 0 m 0 1000 1000 1000 1000 0 c S";
    let opts = DxfOptions { version: DxfVersion::R12, tolerance: 0.001, ..POINTS };
    let (file, outcome) = export(content, &opts);
    assert!(!outcome.truncated);
    let found = entities(&file);
    let [EntityKind::Polyline(p)] = found.as_slice() else { panic!("{found:?}") };
    let v: Vec<[f64; 2]> = p.vertices.iter().map(|v| [v.location[0], v.location[1]]).collect();
    let n = v.len() - 1;
    assert!(n > 1000, "{n}");
    for (i, w) in v.windows(2).enumerate() {
        let mid = cubic_point(q, (i as f64 + 0.5) / n as f64);
        let off = to_segment(mid, w[0], w[1]);
        assert!(off <= 0.001, "chord {i} strays {off}");
    }
    // A tolerance no point cap can hold is not met by fewer chords.
    let (file, outcome) = export(content, &DxfOptions { tolerance: 1e-30, ..opts });
    assert!(outcome.truncated && outcome.splines_flattened == 0);
    assert!(entities(&file).is_empty());
}

/// A cubic whose bound is not a finite number gives no chords at all.
#[test]
fn a_cubic_with_no_finite_bound_gives_no_chords() {
    let nan = f64::NAN;
    let inf = f64::INFINITY;
    let p = |x: f64, y: f64| super::fit::Pt { x, y };
    let ok = [p(0.0, 0.0), p(0.0, 10.0), p(10.0, 10.0), p(10.0, 0.0)];
    assert!(super::fit::flatten(ok, 0.05, 1000).is_some());
    for tol in [0.0, -0.05, f64::NAN] {
        assert!(super::fit::flatten(ok, tol, 1000).is_none(), "{tol}");
    }
    // One bad control point: a NaN in either second difference, alone or beside a finite one.
    for bad in [p(nan, 0.0), p(0.0, nan), p(inf, 0.0)] {
        for at in 0..4 {
            let mut q = ok;
            q[at] = bad;
            assert!(super::fit::flatten(q, 0.05, 1000).is_none(), "{at} {bad:?}");
        }
    }
}

/// A segment cap counts the unpainted path a form is drawn inside, as well as the form's own.
#[test]
fn the_segment_cap_counts_the_path_a_form_is_drawn_inside() {
    let f = form("5 5 m 6 5 l 7 5 l S", "");
    let d = page("0 0 m 1 0 l 2 0 l /F Do S", "", &[&f]);
    let segs = |file: &[u8]| edges(file).len();
    let (file, outcome) = dxf_within(&d, 0, &POINTS, DxfLimits { segments: 3, ..DxfLimits::default() }).unwrap();
    assert!(outcome.truncated);
    assert!(segs(&file) <= 3, "{}", segs(&file));
    let (file, outcome) = dxf_within(&d, 0, &POINTS, DxfLimits { segments: 4, ..DxfLimits::default() }).unwrap();
    assert!(!outcome.truncated);
    assert_eq!(segs(&file), 4);
}

/// A page whose `/Contents` is the streams `parts`, walked within `bytes` decoded bytes.
fn walk_parts(parts: &[&str], bytes: usize) -> super::walk::Walked {
    let refs: Vec<String> = (0..parts.len()).map(|i| format!("{} 0 R", i + 4)).collect();
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents [{}] >>", refs.join(" ")));
    for part in parts {
        pdf = pdf.stream("", part);
    }
    let doc = Document::open(Arc::new(pdf.build())).unwrap();
    let page = pdfcraft_model::page_at(&doc, 0).unwrap();
    let contents = page.dict.get(b"Contents").unwrap().clone();
    super::walk::walk(
        &doc,
        &contents,
        &pdfcraft_cos::Dict::new(),
        pdfcraft_content::Matrix::default(),
        1000,
        pdfcraft_cos::DecodeBudget::new(bytes, 10),
        &mut super::layers::Layers::read(&doc),
    )
}

/// The decode budget running out partway through `/Contents` keeps the paths decoded before
/// it, and says the walk was cut short; a budget used up to the byte cuts nothing short.
#[test]
fn a_decode_budget_spent_partway_keeps_what_came_before_and_says_so() {
    let first = "0 0 m 10 0 l S";
    let second = "0 0 m 0 10 l S 0 0 m 0 20 l S 0 0 m 0 30 l S";
    // Spent by the first stream exactly: the second is refused.
    let w = walk_parts(&[first, second], first.len());
    assert_eq!((w.subpaths.len(), w.truncated, w.unreadable), (1, true, 0));
    // Run out within the second.
    let w = walk_parts(&[first, second], first.len() + 5);
    assert_eq!((w.subpaths.len(), w.truncated, w.unreadable), (1, true, 0));
    // Both fit to the byte.
    let w = walk_parts(&[first, second], first.len() + second.len());
    assert_eq!((w.subpaths.len(), w.truncated, w.unreadable), (4, false, 0));
}

/// A path that ends on its start without `h` is drawn closed: a circle is one CIRCLE, a
/// polyline closes by its flag without the first vertex again.
#[test]
fn a_path_ending_on_its_start_is_written_closed() {
    let open_circle = circle(100.0, 200.0, 36.0).replace(" h S", " S");
    let (file, outcome) = export(&open_circle, &POINTS);
    assert!(matches!(entities(&file).as_slice(), [EntityKind::Circle { .. }]), "{:?}", entities(&file));
    assert_eq!(outcome.circles, 1);
    for (end, paint) in [("10 10", "S"), ("10.03 10", "S"), ("10 10", "f"), ("10 10", "s")] {
        let (file, _) = export(&format!("10 10 m 110 10 l 110 60 l {end} l {paint}"), &POINTS);
        assert_eq!(edges(&file).len(), 3, "{end} {paint}");
        let found = entities(&file);
        let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{found:?}") };
        assert!(p.closed && p.vertices.len() == 3, "{end} {paint}: {p:?}");
    }
}

/// A path that ends farther than the tolerance from its start, or that only goes out and back
/// along a line, stays open.
#[test]
fn a_path_with_a_gap_or_out_and_back_stays_open() {
    for (path, vertices) in
        [("10 10 m 110 10 l 110 60 l 10.1 10 l S", 4), ("10 10 m 110 10 l 10 10 l S", 3), ("10 10 m 60 10 l 110 10 l 60 10 l 10 10 l S", 5)]
    {
        let (file, _) = export(path, &POINTS);
        let found = entities(&file);
        let [EntityKind::LwPolyline(p)] = found.as_slice() else { panic!("{path}: {found:?}") };
        assert!(!p.closed && p.vertices.len() == vertices, "{path}: {p:?}");
    }
}

/// The origin moves every kind of entity, in drawing units, after the scale.
#[test]
fn the_origin_moves_the_whole_drawing() {
    let content =
        format!("0 0 m 72 144 l S {} 150 100 m 150 127.6 127.6 150 100 150 c S 0 0 m 50 200 150 -200 200 0 c S", circle(100.0, 200.0, 36.0));
    let at = |origin: [f64; 2]| {
        let opts = DxfOptions { units: DxfUnits::Metres, scale: 500.0, origin, ..R2000 };
        export(&content, &opts).0
    };
    let place = |file: &[u8]| -> Vec<[f64; 2]> {
        entities(file)
            .iter()
            .flat_map(|k| match k {
                EntityKind::LwPolyline(p) => p.vertices.iter().map(|v| [v.x, v.y]).collect(),
                EntityKind::Circle { center, .. } | EntityKind::Arc { center, .. } => vec![[center[0], center[1]]],
                EntityKind::Spline(sp) => sp.control.iter().map(|c| [c[0], c[1]]).collect(),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    let (plain, moved) = (place(&at([0.0, 0.0])), place(&at([350_000.5, 6_789_000.25])));
    assert_eq!((plain.len(), moved.len()), (8, 8), "{plain:?}");
    for (a, b) in plain.iter().zip(&moved) {
        assert!((b[0] - a[0] - 350_000.5).abs() < 1e-6 && (b[1] - a[1] - 6_789_000.25).abs() < 1e-6, "{a:?} to {b:?}");
    }
    // One inch by two on paper at 1:500, in metres.
    assert!((plain[1][0] - 12.7).abs() < 1e-6 && (plain[1][1] - 25.4).abs() < 1e-6, "{plain:?}");
    for bad in [[f64::NAN, 0.0], [0.0, f64::INFINITY]] {
        assert_eq!(dxf(&page("", "", &[]), 0, &DxfOptions { origin: bad, ..R2000 }), Err(DxfError::BadOptions));
    }
}

/// Only an appearance a viewer would draw counts: a stream, or the state stream the annotation's
/// `/AS` names. Replies and Invisible annotations of types the standard does not define do not.
#[test]
fn annotations_count_only_with_a_drawable_appearance_and_not_as_replies() {
    let annot = |sub: &str, extra: &str| format!("<< /Type /Annot /Subtype /{sub} /Rect [0 0 10 10] {extra} >>");
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R] >>")
        .stream("", "")
        .obj(form("0 0 5 5 re S", ""))
        .obj(LAYER)
        // Unchecked box: no stream under its state.
        .obj(annot("Widget", "/AS /Off /AP << /N << /Yes 5 0 R >> >>"))
        // Checked box.
        .obj(annot("Widget", "/AS /Yes /AP << /N << /Yes 5 0 R >> >>"))
        // States without an /AS.
        .obj(annot("Widget", "/AP << /N << /Yes 5 0 R >> >>"))
        // A reply (no /RT is the default, R).
        .obj(annot("Text", "/IRT 8 0 R /AP << /N 5 0 R >>"))
        // A reply in a group is shown with the one it answers.
        .obj(annot("Text", "/IRT 8 0 R /RT /Group /AP << /N 5 0 R >>"))
        // Invisible, of a type the standard does not define.
        .obj(annot("Vendor", "/F 1 /AP << /N 5 0 R >>"))
        // Invisible only matters for those; a defined type with the flag shows.
        .obj(annot("Square", "/F 1 /AP << /N 5 0 R >>"));
    let doc = Document::open(Arc::new(pdf.obj(annot("Square", "/AP << /N 6 0 R >>")).build())).unwrap();
    // 8, 11 and 13 show; 14's /N is a dictionary of no streams (the group) and is not an appearance.
    assert_eq!(dxf(&doc, 0, &R2000).unwrap().1.skipped_annotations, 3);
}

/// An annotation list or optional-content list past its cap is read in part and says so.
#[test]
fn lists_past_their_caps_say_the_export_is_truncated() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Annots [{}] >>", "null ".repeat(100_001)))
        .stream("", "");
    let doc = Document::open(Arc::new(pdf.build())).unwrap();
    assert!(dxf(&doc, 0, &R2000).unwrap().1.truncated);
    let long = "99 0 R ".repeat(100_001);
    let doc = layered("", &format!("<< /OCGs [5 0 R] /D << /OFF [{long}] >> >>"), &[LAYER]);
    assert!(dxf(&doc, 0, &R2000).unwrap().1.truncated);
    let doc = layered("", OFF_LAYER, &[LAYER]);
    assert!(!dxf(&doc, 0, &R2000).unwrap().1.truncated);
}

/// `Do`, `cm` and `BDC` read their operands from the end, as the renderer does: surplus
/// operands in front are ignored.
#[test]
fn operands_are_read_from_the_end() {
    let f = form("0 0 5 5 re S", "");
    let (file, _) = dxf(&page("(x) /F Do", "", &[&f]), 0, &R2000).unwrap();
    assert_eq!(entities(&file).len(), 1);
    let (file, _) = export("9 1 0 0 1 10 0 cm 0 0 m 5 0 l S", &POINTS);
    assert_eq!(edges(&file), vec![([10.0, 0.0], [15.0, 0.0])]);
    let doc = layered("/Junk /OC /L BDC 0 0 5 5 re S EMC", OFF_LAYER, &[LAYER]);
    assert_eq!(dxf(&doc, 0, &R2000).unwrap().1.skipped_hidden, 1);
}

/// A stream damaged partway is read as far as it decodes and counted.
#[test]
fn a_damaged_content_stream_is_counted_and_what_decoded_is_drawn() {
    use pdfcraft_cos::{Dict, Stream};
    let content = "0 0 m 1 0 l S ".repeat(50_000);
    let whole = Stream::flate(Dict::new(), content.as_bytes());
    let cut = whole.raw.get(..whole.raw.len() / 2).unwrap_or_default().to_vec();
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
        .stream("/Filter /FlateDecode", cut);
    let doc = Document::open(Arc::new(pdf.build())).unwrap();
    let (file, outcome) = dxf(&doc, 0, &R2000).unwrap();
    assert_eq!(outcome.unreadable_streams, 1);
    assert!(!entities(&file).is_empty());
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>")
        .stream("/Filter /FlateDecode", &whole.raw);
    let doc = Document::open(Arc::new(pdf.build())).unwrap();
    assert_eq!(dxf(&doc, 0, &R2000).unwrap().1.unreadable_streams, 0);
}

/// `/BaseState /OFF` switches off every listed group but those in `/ON`; `/OFF` then wins for a
/// group in both lists.
#[test]
fn base_state_off_applies_the_on_list_and_then_the_off_list() {
    let hidden = |config: &str| {
        let doc = layered("/OC /L BDC 0 0 5 5 re S EMC", &format!("<< /OCGs [5 0 R 8 0 R] /D << {config} >> >>"), &[LAYER]);
        dxf(&doc, 0, &R2000).unwrap().1.skipped_hidden
    };
    assert_eq!(hidden("/BaseState /OFF"), 1);
    assert_eq!(hidden("/BaseState /OFF /ON [5 0 R]"), 0);
    assert_eq!(hidden("/BaseState /OFF /ON [5 0 R] /OFF [5 0 R]"), 1);
    assert_eq!(hidden("/BaseState /ON /ON [5 0 R]"), 0);
}

/// With no `/OCProperties` the file's optional content is ignored: nothing is hidden or counted,
/// whatever a membership dictionary's policy says.
#[test]
fn without_optional_content_properties_everything_shows() {
    let marked = form("0 0 5 5 re S", "/OC 7 0 R");
    let ocmd = "<< /Type /OCMD /OCGs [5 0 R] /P /AllOff >>";
    let doc = layered("/F Do /OC /L BDC 0 0 5 5 re S EMC", "null", &[LAYER, &marked, ocmd]);
    let o = dxf(&doc, 0, &R2000).unwrap().1;
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (0, 0));
    // The same file with its properties hides the form.
    let doc = layered("/F Do", "<< /OCGs [5 0 R] /D << >> >>", &[LAYER, &marked, ocmd]);
    assert_eq!(dxf(&doc, 0, &R2000).unwrap().1.skipped_hidden, 1);
}

/// Subpaths are kept at their exact length, which the memory figures in the module docs rely on.
#[test]
fn subpaths_are_held_at_their_exact_length_and_the_sizes_are_as_documented() {
    use super::fit::{Seg, Subpath};
    assert_eq!((std::mem::size_of::<Seg>(), std::mem::size_of::<Subpath>()), (56, 48));
    let walked = walk_parts(&["0 0 m 5 0 l 10 0 m 15 0 l 20 0 l 0 0 5 5 re S"], 1 << 20);
    assert!(walked.subpaths.len() >= 3);
    for sp in &walked.subpaths {
        assert_eq!(sp.segs.capacity(), sp.segs.len(), "{sp:?}");
    }
}

/// A page whose `/Properties` hold `props` written in place, drawing `content`; group 5 is off.
fn direct_properties(props: &str, content: &str) -> DxfOutcome {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >> >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << {props} >> >> >>"))
        .stream("", content)
        .obj(LAYER);
    dxf(&Document::open(Arc::new(pdf.build())).unwrap(), 0, &R2000).unwrap().1
}

/// A direct value is borrowed, never copied, so reading it costs nothing beyond what the budget
/// charges for.
#[test]
fn a_direct_value_is_borrowed_not_copied() {
    use pdfcraft_cos::Object;

    use super::layers::{Seen, see};
    let doc = page("", "", &[]);
    let direct = Object::Array(vec![Object::Null; 4]);
    let seen = see(&doc, &direct);
    assert!(matches!(seen, Seen::Direct(_)) && std::ptr::eq(&*seen, &direct));
}

/// A membership dictionary written in place is charged for every use, group array and
/// expression nodes alike, since nothing caches it: the budget (1,000,000) lets twelve uses of
/// an 80,000-group array through, and 333 of an expression of 3,001 nodes.
#[test]
fn a_direct_membership_dictionary_is_charged_on_every_use() {
    let groups = "5 0 R ".repeat(80_000);
    let props = format!("/D << /Type /OCMD /OCGs [{groups}] >>");
    let o = direct_properties(&props, &"/OC /D BDC 0 0 5 5 re S EMC ".repeat(100));
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (12, 88));
    let operands = "5 0 R ".repeat(3000);
    let props = format!("/D << /Type /OCMD /VE [/Or {operands}] >>");
    let o = direct_properties(&props, &"/OC /D BDC 0 0 5 5 re S EMC ".repeat(400));
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (333, 67));
}

/// A group array past its cap still costs what it holds, so a hostile page cannot go on asking
/// for free: once the budget is spent a direct entry that would be cheap is not judged either.
#[test]
fn an_oversize_direct_group_array_spends_before_it_is_refused() {
    let groups = "5 0 R ".repeat(100_001);
    let props = format!("/Big << /Type /OCMD /OCGs [{groups}] >> /Small << /Type /OCMD /OCGs [5 0 R] >>");
    let content = format!("{}/OC /Small BDC 0 0 5 5 re S EMC", "/OC /Big BDC EMC ".repeat(11));
    let o = direct_properties(&props, &content);
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (0, 12));
}

/// A `BDC` `/OC` whose property list is not a name found in `/Properties` cannot be judged: it
/// is drawn and counted.
#[test]
fn an_oc_property_list_that_cannot_be_found_is_counted() {
    let draw = |content: &str| direct_properties("/L 5 0 R", content);
    let o = draw("/OC /Missing BDC 0 0 5 5 re S EMC /OC << /Type /OCMD /OCGs [5 0 R] >> BDC 20 0 5 5 re S EMC");
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (0, 2));
    // A name that is there, and other tags, are as before.
    let o = draw("/OC /L BDC 0 0 5 5 re S EMC /Span /Missing BDC 20 0 5 5 re S EMC");
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (1, 0));
}

/// An image in a layer that is off is left out and counted as hidden, not as an image.
#[test]
fn an_image_in_an_off_layer_is_hidden_not_counted() {
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /OC 5 0 R /Length 1 >>\nstream\n\x00\nendstream";
    let doc = Document::open(Arc::new(
        Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >> >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
            .obj("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /I 6 0 R >> >> >>")
            .stream("", "/I Do")
            .obj(LAYER)
            .obj(image)
            .build(),
    ))
    .unwrap();
    let o = dxf(&doc, 0, &R2000).unwrap().1;
    assert_eq!((o.skipped_hidden, o.skipped_images), (1, 0));
}

/// A pattern colour set before a form reaches the forms it draws, however deep, until one sets
/// a plain colour.
#[test]
fn a_pattern_colour_reaches_forms_drawn_by_forms() {
    let inner = form("0 0 5 5 re f", "");
    let outer = |body: &str| form(body, "/Resources << /XObject << /G 6 0 R >> >>");
    let count = |outer_body: &str| {
        let outer = outer(outer_body);
        dxf(&page("/Pattern cs /P1 scn /F Do", "", &[&outer, &inner]), 0, &R2000).unwrap().1.skipped_patterns
    };
    assert_eq!(count("/G Do"), 1);
    assert_eq!(count("0 g /G Do"), 0);
}

/// A `Q` with nothing to restore returns to the state its stream started in: the matrix a form
/// was drawn under, not the page's.
#[test]
fn an_unmatched_q_restores_the_start_of_its_own_stream() {
    let (file, _) = export("1 0 0 1 10 0 cm Q 0 0 m 5 0 l S", &POINTS);
    assert_eq!(edges(&file), vec![([0.0, 0.0], [5.0, 0.0])]);
    let f = form("Q 0 0 m 5 0 l S", "");
    let (file, _) = dxf(&page("1 0 0 1 100 0 cm /F Do", "", &[&f]), 0, &POINTS).unwrap();
    assert_eq!(edges(&file), vec![([100.0, 0.0], [105.0, 0.0])]);
}

/// A nested expression given by reference is malformed, as it is to the page renderer: the
/// expression is counted and replaced by the groups and policy.
#[test]
fn a_nested_expression_given_by_reference_is_malformed() {
    let marked = form("0 0 5 5 re S", "/OC 7 0 R");
    let ocmd = "<< /Type /OCMD /OCGs [5 0 R] /VE [/Not 9 0 R] >>";
    let listed = "<< /OCGs [5 0 R 8 0 R] /D << /OFF [5 0 R] >> >>";
    let doc = layered("/F Do", listed, &[LAYER, &marked, ocmd, LAYER, "[/Or 8 0 R]"]);
    let o = dxf(&doc, 0, &R2000).unwrap().1;
    assert_eq!((o.skipped_hidden, o.unreadable_visibility), (1, 1));
}
