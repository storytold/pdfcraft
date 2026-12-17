use std::sync::Arc;

use craft_dxf::model::{Entity, EntityKind};
use pdfcraft_cos::Document;
use pdfcraft_testkit::Pdf;

use super::{DxfError, DxfLimits, DxfOptions, DxfUnits, DxfVersion, VectorExtractOptions, dxf, dxf_within, extract_vectors};

fn single_page_pdf(content: &[u8], extra_objs: &[&str], page_attrs: &str) -> Document {
    let mut pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R {page_attrs} >>"))
        .stream("", content);
    for obj in extra_objs {
        pdf = pdf.obj(*obj);
    }
    Document::open(Arc::new(pdf.build())).expect("valid synthetic PDF")
}

fn parsed_dxf(bytes: &[u8]) -> (Vec<String>, Vec<Entity>) {
    let tags = craft_dxf::parse(bytes).expect("parse written DXF");
    let doc = craft_dxf::model::Document::read(&tags);
    let layers = doc.layers().into_iter().map(|l| l.name).collect();
    let entities = doc.entities.iter().map(Entity::read).collect();
    (layers, entities)
}

#[test]
fn rectangle_exports_to_closed_lwpolyline_in_mm_and_inches() {
    let doc = single_page_pdf(b"0 0 0 RG 10 10 72 36 re S", &[], "");
    let mm = dxf(&doc, 0, &DxfOptions::default()).expect("mm export");
    assert_eq!(mm.outcome.polylines, 1);
    assert_eq!(mm.outcome.entities, 1);
    assert!((mm.width - 200.0 * 25.4 / 72.0).abs() < 1e-6);

    let (_, entities) = parsed_dxf(&mm.bytes);
    assert!(entities.iter().any(|e| matches!(&e.kind, EntityKind::LwPolyline(p) if p.closed && p.vertices.len() == 4)));

    let inches = dxf(&doc, 0, &DxfOptions { units: DxfUnits::Inches, ..DxfOptions::default() }).expect("in export");
    assert!((inches.width - 200.0 / 72.0).abs() < 1e-6);
    let (_, entities_in) = parsed_dxf(&inches.bytes);
    let Some(EntityKind::LwPolyline(p)) = entities_in.into_iter().next().map(|e| e.kind) else {
        panic!("expected lwpolyline");
    };
    let dx = (p.vertices[1].x - p.vertices[0].x).abs();
    assert!((dx - 1.0).abs() < 1e-6, "72pt horizontal edge should measure 1 inch, got {dx}");
}

#[test]
fn four_quarter_cubics_fit_into_one_circle() {
    // Classic 4-Bezier approximation of circle centered at (50, 50), radius 20.
    let k = 20.0 * 0.552_284_749_8;
    let stream = format!(
        "70 50 m 70 {} {} 70 50 70 c {} 70 30 {} 30 50 c 30 {} {} 30 50 30 c {} 30 70 {} 70 50 c h S",
        50.0 + k,
        50.0 + k,
        50.0 - k,
        50.0 + k,
        50.0 - k,
        50.0 - k,
        50.0 + k,
        50.0 - k
    );
    let doc = single_page_pdf(stream.as_bytes(), &[], "");
    let exported = dxf(&doc, 0, &DxfOptions::default()).expect("circle export");
    assert_eq!(exported.outcome.circles, 1);
    assert_eq!(exported.outcome.arcs, 0);
}

#[test]
fn back_and_forth_quarter_arcs_do_not_collapse_into_circle() {
    // Out along quarter-circle CW/CCW and back onto the start: net signed sweep is 0, not 360.
    let k = 20.0 * 0.552_284_749_8;
    let stream = format!(
        "70 50 m \
         70 {} {} 70 50 70 c \
         {} 70 30 {} 30 50 c \
         30 {} {} 70 50 70 c \
         {} 70 70 {} 70 50 c h S",
        50.0 + k,
        50.0 + k,
        50.0 - k,
        50.0 + k,
        50.0 + k,
        50.0 - k,
        50.0 + k,
        50.0 + k
    );
    let doc = single_page_pdf(stream.as_bytes(), &[], "");
    let exported = dxf(&doc, 0, &DxfOptions::default()).expect("export");
    assert_eq!(exported.outcome.circles, 0, "reversing quarter arcs must not become a full CIRCLE");
    assert_eq!(exported.outcome.arcs, 4);
}

#[test]
fn ocg_layers_and_colors_are_preserved_in_dxf_table_and_entities() {
    let stream = b"/OC /MC0 BDC 1 0 0 RG 10 10 m 50 10 l S EMC /OC /MC1 BDC 0 0 1 RG 10 20 m 50 20 l S EMC";
    let page_attrs = "/Resources << /Properties << /MC0 5 0 R /MC1 6 0 R >> >>";
    let doc = single_page_pdf(stream, &["<< /Type /OCG /Name (S-BEAM) >>", "<< /Type /OCG /Name (S-REIN) >>"], page_attrs);
    let exported = dxf(&doc, 0, &DxfOptions::default()).expect("layer export");
    assert!(exported.outcome.layers.contains(&"S-BEAM".to_string()));
    assert!(exported.outcome.layers.contains(&"S-REIN".to_string()));

    let (layer_names, entities) = parsed_dxf(&exported.bytes);
    assert!(layer_names.contains(&"S-BEAM".to_string()));
    assert!(layer_names.contains(&"S-REIN".to_string()));

    assert_eq!(entities.len(), 2);
    assert!(entities.iter().any(|e| e.common.layer == "S-BEAM"));
    assert!(entities.iter().any(|e| e.common.layer == "S-REIN"));
}

#[test]
fn optional_text_entities_are_emitted_when_enabled() {
    let stream = b"/OC /MC0 BDC BT /F1 12 Tf 20 30 Td (B1 200x400) Tj ET EMC 10 10 m 80 10 l S";
    let page_attrs = "/Resources << /Font << /F1 5 0 R >> /Properties << /MC0 6 0 R >> >>";
    let doc =
        single_page_pdf(stream, &["<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>", "<< /Type /OCG /Name (S-ANNO-DIMS) >>"], page_attrs);
    let without_text = dxf(&doc, 0, &DxfOptions { include_text: false, ..DxfOptions::default() }).expect("no text");
    assert_eq!(without_text.outcome.text_entities, 0);
    assert_eq!(without_text.outcome.skipped_text, 1);

    let with_text = dxf(&doc, 0, &DxfOptions { include_text: true, ..DxfOptions::default() }).expect("with text");
    assert_eq!(with_text.outcome.text_entities, 1);
    assert_eq!(with_text.outcome.skipped_text, 0);
    let (_, entities) = parsed_dxf(&with_text.bytes);
    assert!(entities.iter().any(|e| matches!(&e.kind, EntityKind::Text(t) if t.value == "B1 200x400" && e.common.layer == "S-ANNO-DIMS")));
}

#[test]
fn invalid_scale_zero_tolerance_and_arc_center_overflow_are_refused() {
    let doc = single_page_pdf(b"10 10 m 40 10 l S", &[], "");
    assert!(matches!(dxf(&doc, 0, &DxfOptions { tolerance: 0.0, ..DxfOptions::default() }), Err(DxfError::BadOptions(_))));
    assert!(matches!(dxf(&doc, 0, &DxfOptions { scale: f64::NAN, ..DxfOptions::default() }), Err(DxfError::BadOptions(_))));
    assert!(matches!(dxf(&doc, 0, &DxfOptions { scale: 1e308, ..DxfOptions::default() }), Err(DxfError::BadOptions(_))));

    // Shallow circular cubic whose circumcircle center sits far from endpoints, overflowing when scaled.
    let shallow_arc = single_page_pdf(b"0 0 m 50 0.001 100 0.001 150 0 c S", &[], "");
    let huge_scale = 1e305;
    let res = dxf(&shallow_arc, 0, &DxfOptions { scale: huge_scale, version: DxfVersion::R2000, ..DxfOptions::default() });
    assert!(matches!(res, Err(DxfError::BadOptions(_))), "expected BadOptions overflow error, got {res:?}");
}

#[test]
fn r12_flattens_non_circular_cubics_within_point_cap() {
    let doc = single_page_pdf(b"10 10 m 30 80 70 -20 100 50 c S", &[], "");
    let exported = dxf(&doc, 0, &DxfOptions { version: DxfVersion::R12, arc_fitting: false, ..DxfOptions::default() }).expect("r12 export");
    assert_eq!(exported.outcome.splines, 0);
    assert_eq!(exported.outcome.flattened_cubics, 1);
    assert_eq!(exported.outcome.polylines, 1);
    assert!(!exported.outcome.truncated);

    // Too tight point cap must truncate without emitting coarser chords.
    let tight = dxf_within(
        &doc,
        0,
        &DxfOptions { version: DxfVersion::R12, arc_fitting: false, ..DxfOptions::default() },
        DxfLimits { segments: 100, points: 3 },
    )
    .expect("tight r12");
    assert!(tight.outcome.truncated);
    assert_eq!(tight.outcome.polylines, 0);
}

#[test]
fn cyclic_form_xobject_is_skipped_without_marking_truncated() {
    let pdf = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /XObject << /F 5 0 R >> >> >>")
        .stream("", b"/F Do 10 10 m 40 10 l S")
        .stream("/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /F 5 0 R >> >>", b"/F Do 20 20 m 30 20 l S");
    let doc = Document::open(Arc::new(pdf.build())).expect("cyclic pdf");
    let exported = dxf(&doc, 0, &DxfOptions::default()).expect("cycle skip");
    assert!(!exported.outcome.truncated, "self-referencing form cycle should skip cleanly without truncated");
    assert_eq!(exported.outcome.polylines, 2);
}

#[test]
fn extract_vectors_returns_layers_and_summary() {
    let stream = b"/OC /MC0 BDC 10 10 m 50 10 l S EMC BT /F1 10 Tf 10 40 Td (AXIS A) Tj ET";
    let page_attrs = "/Resources << /Font << /F1 5 0 R >> /Properties << /MC0 6 0 R >> >>";
    let doc = single_page_pdf(stream, &["<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>", "<< /Type /OCG /Name (GRID) >>"], page_attrs);
    let summary = extract_vectors(&doc, 0, &VectorExtractOptions { summary_only: true, ..VectorExtractOptions::default() }).expect("summary");
    assert_eq!(summary.polylines, 1);
    assert_eq!(summary.text_runs, 1);
    assert!(summary.primitives.is_empty());
    assert!(summary.layers.iter().any(|l| l.name == "GRID" && l.entities == 1));

    let full = extract_vectors(&doc, 0, &VectorExtractOptions::default()).expect("full");
    assert_eq!(full.primitives.len(), 2);
}
