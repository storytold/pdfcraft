//! Border-width changes on callouts: growing the border expands the text box and `/Rect` so text
//! and arrowheads are not clipped, while preserving the arrow point and knee.

use std::sync::Arc;

use pdfcraft_annot::{LineEnding, Meta, NewAnnotation, Shape, Style, StyleChange, add_annotation, appearance, set_style};
use pdfcraft_cos::{Dict, Document, Object};

use crate::support::fixture::{annot_entries, blank, dict_of, nums, pdf};

fn meta(id: &str) -> Meta {
    Meta { date: Some("D:20261001120000Z".into()), id: id.into() }
}

fn first_annot(doc: &Document) -> Dict {
    let entries = annot_entries(doc, 0);
    dict_of(doc, entries.first().expect("annotation present")).expect("annotation dictionary")
}

fn text_box_from_dict(doc: &Document, d: &Dict) -> ([f64; 4], [f64; 4], [f64; 4]) {
    let rect: [f64; 4] = nums(doc, d, b"Rect").expect("/Rect").try_into().expect("four numbers");
    let rd: [f64; 4] = nums(doc, d, b"RD").expect("/RD").try_into().expect("four numbers");
    let tb = [rect[0] + rd[0], rect[1] + rd[1], rect[2] - rd[2], rect[3] - rd[3]];
    (rect, rd, tb)
}

fn normal_appearance(doc: &Document, d: &Dict) -> String {
    let ap = doc.resolve(d.get(b"AP").expect("/AP"));
    let n_ref = ap.as_dict().expect("/AP dict").get(b"N").expect("/AP /N");
    let n_obj = doc.resolve(n_ref);
    let Object::Stream(stream) = &*n_obj else { panic!("/AP /N is not a stream") };
    String::from_utf8_lossy(&stream.decoded().expect("decodes /AP /N")).into_owned()
}

fn tm_baselines(stream: &str) -> Vec<f64> {
    let toks: Vec<&str> = stream.split_whitespace().collect();
    let mut ys = Vec::new();
    for (i, tok) in toks.iter().enumerate() {
        if *tok == "Tm"
            && i >= 6
            && let Ok(y) = toks[i - 1].parse::<f64>()
        {
            ys.push(y);
        }
    }
    ys
}

fn assert_box_near(got: [f64; 4], want: [f64; 4], label: &str) {
    for (a, b) in got.into_iter().zip(want) {
        assert!((a - b).abs() < 1e-6, "{label}: expected {want:?}, got {got:?}");
    }
}

fn assert_point_near(got: [f64; 2], want: [f64; 2], label: &str) {
    assert!((got[0] - want[0]).abs() < 1e-6 && (got[1] - want[1]).abs() < 1e-6, "{label}: expected {want:?}, got {got:?}");
}

fn assert_rect_contains(outer: [f64; 4], inner: [f64; 4], label: &str) {
    assert!(
        outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3],
        "{label}: {outer:?} does not contain {inner:?}"
    );
}

#[test]
fn thicker_callout_border_grows_text_box_and_keeps_text_unclipped() {
    let mut doc = blank(1);
    let init_tb = [200.0, 682.0, 280.0, 700.0];
    let knee = [188.0, 691.0];
    let point = [140.0, 691.0];
    add_annotation(
        &mut doc,
        &NewAnnotation {
            page: 0,
            shape: Shape::Callout { rect: init_tb, knee, point, font_size: 10.0, ending: LineEnding::OpenArrow },
            style: Style { width: 1.0, ..Style::default() },
            contents: "Check this".into(),
            author: "Ada".into(),
        },
        &meta("co-1"),
    )
    .expect("adds callout");

    let before_stream = normal_appearance(&doc, &first_annot(&doc));
    let before_ys = tm_baselines(&before_stream);
    assert!(before_stream.contains("(Check this)"), "initial appearance draws text");
    assert_eq!(before_ys.len(), 1, "initial text fits on one line");

    set_style(&mut doc, 0, 0, StyleChange::new(None, None, Some(8.0), None), &meta("co-2")).expect("thickens border");

    let d = first_annot(&doc);
    let (rect, rd, tb) = text_box_from_dict(&doc, &d);
    assert!(rd.iter().all(|v| *v >= 0.0), "/RD insets stay non-negative: {rd:?}");
    let by = 7.0;
    assert_box_near(tb, [init_tb[0] - by, init_tb[1] - by, init_tb[2] + by, init_tb[3] + by], "expanded text box");

    let after_stream = normal_appearance(&doc, &d);
    let after_ys = tm_baselines(&after_stream);
    assert!(after_stream.contains("(Check this)"), "appearance still draws full text");
    assert_eq!(after_ys.len(), 1, "text stays on one line");
    assert!(after_ys[0] > tb[1] + 8.0, "baseline {} must sit strictly above bottom border {}", after_ys[0], tb[1] + 8.0);
    assert!(after_ys[0] < tb[3] - 8.0, "baseline {} must sit strictly below top border {}", after_ys[0], tb[3] - 8.0);
    assert!((after_ys[0] - before_ys[0]).abs() < 1e-3, "text baseline stays put ({} vs {})", after_ys[0], before_ys[0]);

    let arrow_pad = 8.0 / 2.0 + appearance::arrow_size(8.0);
    assert_rect_contains(rect, tb, "/Rect contains expanded text box");
    assert_rect_contains(rect, [point[0] - arrow_pad, point[1] - arrow_pad, point[0] + arrow_pad, point[1] + arrow_pad], "/Rect holds arrowhead");

    let cl = nums(&doc, &d, b"CL").expect("/CL");
    assert_eq!(cl.len(), 6, "/CL keeps point, knee and attachment");
    assert_point_near([cl[0], cl[1]], point, "arrow point preserved");
    assert_point_near([cl[2], cl[3]], knee, "knee preserved");
    assert!((cl[4] - tb[0]).abs() < 1e-6 && cl[5] >= tb[1] && cl[5] <= tb[3], "attachment follows left edge: {cl:?}");

    // Thinning the border back down restores the text box without inverting /Rect or /RD.
    set_style(&mut doc, 0, 0, StyleChange::new(None, None, Some(1.0), None), &meta("co-3")).expect("thins border");
    let d_thin = first_annot(&doc);
    let (rect_thin, rd_thin, tb_thin) = text_box_from_dict(&doc, &d_thin);
    assert!(rd_thin.iter().all(|v| *v >= 0.0), "thinned /RD stays non-negative: {rd_thin:?}");
    assert_rect_contains(rect_thin, tb_thin, "thinned /Rect holds text box");
    assert_box_near(tb_thin, init_tb, "text box restored");
    let cl_thin = nums(&doc, &d_thin, b"CL").expect("/CL");
    assert_point_near([cl_thin[0], cl_thin[1]], point, "point preserved on thin");
    assert_point_near([cl_thin[2], cl_thin[3]], knee, "knee preserved on thin");
    assert!((cl_thin[4] - tb_thin[0]).abs() < 1e-6, "attachment re-tracks left edge");
    assert!(normal_appearance(&doc, &d_thin).contains("(Check this)"), "thinned appearance still draws text");
}

#[test]
fn callout_restyle_preserves_custom_knee_and_handles_edge_cases() {
    let init_tb = [200.0, 682.0, 280.0, 700.0];
    let custom_knee = [170.0, 725.0];
    let point = [140.0, 691.0];

    // 1) A user-positioned knee stays put when the border thickens.
    let mut doc = blank(1);
    add_annotation(
        &mut doc,
        &NewAnnotation {
            page: 0,
            shape: Shape::Callout { rect: init_tb, knee: custom_knee, point, font_size: 10.0, ending: LineEnding::OpenArrow },
            style: Style { width: 1.0, ..Style::default() },
            contents: "Check this".into(),
            author: "Ada".into(),
        },
        &meta("ck-1"),
    )
    .expect("adds callout");
    set_style(&mut doc, 0, 0, StyleChange::new(None, None, Some(8.0), None), &meta("ck-2")).expect("thickens border");
    let cl = nums(&doc, &first_annot(&doc), b"CL").expect("/CL");
    assert_point_near([cl[0], cl[1]], point, "point stays put");
    assert_point_near([cl[2], cl[3]], custom_knee, "custom knee stays put");

    // 2) Thinning a wide border on a short callout never inverts the text box or /RD.
    let mut doc_short = blank(1);
    let knee = [188.0, 691.0];
    add_annotation(
        &mut doc_short,
        &NewAnnotation {
            page: 0,
            shape: Shape::Callout { rect: init_tb, knee, point, font_size: 10.0, ending: LineEnding::OpenArrow },
            style: Style { width: 12.0, ..Style::default() },
            contents: "Check this".into(),
            author: "Ada".into(),
        },
        &meta("sh-1"),
    )
    .expect("adds thick short callout");
    set_style(&mut doc_short, 0, 0, StyleChange::new(None, None, Some(1.0), None), &meta("sh-2")).expect("thins thick short callout");
    let (rect_s, rd_s, tb_s) = text_box_from_dict(&doc_short, &first_annot(&doc_short));
    assert!(rd_s.iter().all(|v| *v >= 0.0), "/RD stays non-negative: {rd_s:?}");
    assert!(tb_s[2] - tb_s[0] >= 1.0 && tb_s[3] - tb_s[1] >= 1.0, "text box does not invert: {tb_s:?}");
    assert_rect_contains(rect_s, tb_s, "/Rect holds text box");

    // 3) Indirect /RD and absent /RD both expand cleanly on border increase.
    let cases: [&[&[u8]]; 2] = [
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>",
            b"<< /Type /Annot /Subtype /FreeText /IT /FreeTextCallout /Rect [129.5 680.5 280 701.5] /RD 5 0 R /CL [140 691 188 691 200 691] /LE /OpenArrow /BS << /W 1 /S /S >> /DA (0 0 0 rg /Helv 10 Tf) /Contents (Check this) >>",
            b"[70.5 1.5 0 1.5]",
        ],
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>",
            b"<< /Type /Annot /Subtype /FreeText /IT /FreeTextCallout /Rect [200 682 280 700] /CL [140 691 188 691 200 691] /LE /OpenArrow /BS << /W 1 /S /S >> /DA (0 0 0 rg /Helv 10 Tf) /Contents (Check this) >>",
        ],
    ];
    for objs in cases {
        let mut d_doc = Document::open(Arc::new(pdf(objs))).expect("opens");
        set_style(&mut d_doc, 0, 0, StyleChange::new(None, None, Some(6.0), None), &meta("rd-1")).expect("thickens border");
        let d = first_annot(&d_doc);
        let (_, rd, tb) = text_box_from_dict(&d_doc, &d);
        assert!(rd.iter().all(|v| *v >= 0.0), "/RD stays non-negative: {rd:?}");
        assert_box_near(tb, [195.0, 677.0, 285.0, 705.0], "text box grew by 5");
        let stream = normal_appearance(&d_doc, &d);
        let ys = tm_baselines(&stream);
        assert!(stream.contains("(Check this)") && ys.len() == 1 && ys[0] > tb[1] + 6.0, "text stays unclipped: {ys:?}");
    }
}

#[test]
fn border_width_change_ignores_callout_line_unless_intent_is_callout() {
    // Non-callout FreeText annotations carrying `/CL` (direct typewriter, indirect typewriter, or
    // omitted `/IT`) draw no leader line and must keep their `/Rect` without synthesizing `/RD`
    // when the border width changes.
    let non_callout_cases: [(&str, &str, &[u8]); 3] = [
        ("direct typewriter", "/IT /FreeTextTypeWriter", b"null"),
        ("indirect typewriter", "/IT 5 0 R", b"/FreeTextTypeWriter"),
        ("omitted intent", "", b"null"),
    ];
    for (label, it, indirect_it) in non_callout_cases {
        let annot = format!(
            "<< /Type /Annot /Subtype /FreeText {it} /Rect [100 300 250 400] /CL [50 50 300 600] /LE /OpenArrow /DA (0 g /Helv 10 Tf) /Contents (typed) >>"
        );
        let mut doc = Document::open(Arc::new(pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>",
            annot.as_bytes(),
            indirect_it,
        ])))
        .expect("opens");

        set_style(&mut doc, 0, 0, StyleChange::new(None, None, Some(2.0), None), &meta("nc-1")).expect("widens border");

        let d = first_annot(&doc);
        let rect: [f64; 4] = nums(&doc, &d, b"Rect").expect("/Rect").try_into().expect("four numbers");
        assert_box_near(rect, [100.0, 300.0, 250.0, 400.0], &format!("{label}: /Rect unchanged"));
        assert!(d.get(b"RD").is_none(), "{label}: /RD not added");
        let cl: [f64; 4] = nums(&doc, &d, b"CL").expect("/CL").try_into().expect("four numbers");
        assert_box_near(cl, [50.0, 50.0, 300.0, 600.0], &format!("{label}: /CL unchanged"));
        let stream = normal_appearance(&doc, &d);
        assert!(stream.contains("(typed)"), "{label}: appearance still draws text");
        assert!(!stream.contains("50 50 m"), "{label}: appearance draws no leader line");
    }

    // Conversely, a callout whose `/IT /FreeTextCallout` is given by indirect reference still
    // expands its text box cleanly when the border thickens.
    let mut indirect_callout = Document::open(Arc::new(pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [4 0 R] >>",
        b"<< /Type /Annot /Subtype /FreeText /IT 5 0 R /Rect [129.5 680.5 280 701.5] /RD [70.5 1.5 0 1.5] /CL [140 691 188 691 200 691] /LE /OpenArrow /BS << /W 1 /S /S >> /DA (0 0 0 rg /Helv 10 Tf) /Contents (Check this) >>",
        b"/FreeTextCallout",
    ])))
    .expect("opens");
    set_style(&mut indirect_callout, 0, 0, StyleChange::new(None, None, Some(6.0), None), &meta("ic-1")).expect("thickens border");
    let d = first_annot(&indirect_callout);
    let (_, rd, tb) = text_box_from_dict(&indirect_callout, &d);
    assert!(rd.iter().all(|v| *v >= 0.0), "indirect /IT callout /RD stays non-negative: {rd:?}");
    assert_box_near(tb, [195.0, 677.0, 285.0, 705.0], "indirect /IT callout text box grew by 5");
    let stream = normal_appearance(&indirect_callout, &d);
    let ys = tm_baselines(&stream);
    assert!(stream.contains("(Check this)") && ys.len() == 1 && ys[0] > tb[1] + 6.0, "text stays unclipped: {ys:?}");
}

#[test]
fn large_callout_border_widening_relays_out_leader_and_shrinking_clamps_per_axis() {
    let init_tb = [200.0, 682.0, 280.0, 700.0];
    let knee = [188.0, 691.0];
    let point = [140.0, 691.0];

    // 1) Widening from 1 pt to 14 pt grows the left edge past x = 188 (to 187), so the leader
    // lays out again instead of doubling back from inside the text box.
    let mut doc = blank(1);
    add_annotation(
        &mut doc,
        &NewAnnotation {
            page: 0,
            shape: Shape::Callout { rect: init_tb, knee, point, font_size: 10.0, ending: LineEnding::OpenArrow },
            style: Style { width: 1.0, ..Style::default() },
            contents: "Check this".into(),
            author: "Ada".into(),
        },
        &meta("lg-1"),
    )
    .expect("adds callout");
    set_style(&mut doc, 0, 0, StyleChange::new(None, None, Some(14.0), None), &meta("lg-2")).expect("widens to 14 pt");
    let d = first_annot(&doc);
    let (rect, rd, tb) = text_box_from_dict(&doc, &d);
    assert!(rd.iter().all(|v| *v >= 0.0), "/RD non-negative: {rd:?}");
    assert_rect_contains(rect, tb, "/Rect holds grown text box");
    let cl = nums(&doc, &d, b"CL").expect("/CL");
    assert_eq!(cl.len(), 6);
    assert_point_near([cl[0], cl[1]], point, "arrow point preserved");
    assert!(cl[2] < tb[0] - 1.0, "relaid knee sits outside grown left edge: knee={} tb={tb:?}", cl[2]);
    assert!((cl[4] - tb[0]).abs() < 1e-6, "attachment sits on grown left edge: end={} tb={tb:?}", cl[4]);

    // 2) Thinning a wide border on an 80x18 box clamps only the short y-axis to 1 pt while
    // shrinking the wide x-axis normally (avoiding thick -> thin -> thick upward ratchet on x).
    let mut doc_short = blank(1);
    add_annotation(
        &mut doc_short,
        &NewAnnotation {
            page: 0,
            shape: Shape::Callout { rect: init_tb, knee, point, font_size: 10.0, ending: LineEnding::OpenArrow },
            style: Style { width: 12.0, ..Style::default() },
            contents: "Check this".into(),
            author: "Ada".into(),
        },
        &meta("cl-1"),
    )
    .expect("adds thick short callout");
    set_style(&mut doc_short, 0, 0, StyleChange::new(None, None, Some(1.0), None), &meta("cl-2")).expect("thins to 1 pt");
    let (_, rd_thin, tb_thin) = text_box_from_dict(&doc_short, &first_annot(&doc_short));
    assert!(rd_thin.iter().all(|v| *v >= 0.0), "/RD non-negative: {rd_thin:?}");
    assert!((tb_thin[2] - tb_thin[0] - 58.0).abs() < 1e-6, "x axis shrinks by 11 per side: {tb_thin:?}");
    assert!((tb_thin[3] - tb_thin[1] - 1.0).abs() < 1e-6, "y axis clamps cleanly to 1 pt: {tb_thin:?}");
    set_style(&mut doc_short, 0, 0, StyleChange::new(None, None, Some(12.0), None), &meta("cl-3")).expect("widens back to 12 pt");
    let (_, _, tb_back) = text_box_from_dict(&doc_short, &first_annot(&doc_short));
    assert!((tb_back[2] - tb_back[0] - 80.0).abs() < 1e-6, "x width returns to 80 without ratcheting: {tb_back:?}");
}
