//! A removed measurement must not stay reachable from the measurement-group record.

use std::sync::Arc;

use crate::measure::{Kind, NewMeasurement, Scale, groups::GroupEdit};
use crate::{DocId, Edit, Session};
use pdfcraft_annot::{NewAnnotation, Shape, Style, rect_quad};
use pdfcraft_cos::{Document, Object};

const AUTHOR: &str = "Zorblax Measurer";

fn page() -> Vec<u8> {
    let objs =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>", "<< /Type /Page /Parent 2 0 R >>"];
    let mut out = b"%PDF-1.7
"
    .to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(
            format!(
                "{} 0 obj
{o}
endobj
",
                i + 1
            )
            .as_bytes(),
        );
    }
    let xref = out.len();
    out.extend_from_slice(
        format!(
            "xref
0 {}
0000000000 65535 f 
",
            objs.len() + 1
        )
        .as_bytes(),
    );
    for o in offsets {
        out.extend_from_slice(
            format!(
                "{o:010} 00000 n 
"
            )
            .as_bytes(),
        );
    }
    out.extend_from_slice(
        format!(
            "trailer
<< /Size {} /Root 1 0 R >>
startxref
{xref}
%%EOF
",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// A session holding one measurement by [`AUTHOR`] at (10,20)-(40,60), in a named group.
fn with_grouped_measurement() -> (Session, DocId) {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("m.pdf", None, Arc::new(page()), None).unwrap();
    let m = NewMeasurement {
        page: 0,
        kind: Kind::Distance,
        points: vec![[10.0, 20.0], [40.0, 60.0]],
        scale: Scale::new(0.1, "m", 2).unwrap(),
        style: Style::default(),
        label: "Wall".into(),
        author: AUTHOR.into(),
        leader_length: 0.0,
    };
    s.apply(id, Edit::AddMeasurement(m)).unwrap();
    s.apply(id, Edit::MeasurementGroup(GroupEdit::Add { name: "Plan".into() })).unwrap();
    (s, id)
}

/// Whether the saved file still holds an annotation by [`AUTHOR`], however it is reached.
fn holds_the_author(saved: &Arc<Vec<u8>>) -> bool {
    let d = Document::open(saved.clone()).unwrap();
    d.scan_objects().any(|(_, o)| o.as_dict().and_then(|x| x.get(b"T")).is_some_and(|t| matches!(t, Object::String(s) if s.to_text() == AUTHOR)))
}

#[test]
fn a_redacted_measurement_is_not_kept_by_its_group_entry() {
    let (mut s, id) = with_grouped_measurement();
    assert!(holds_the_author(&s.save_full_bytes(id).unwrap()), "the measurement is in the file before redaction");
    let shape = Shape::Redact { quads: vec![rect_quad([0.0, 0.0, 100.0, 100.0])], overlay: String::new(), look: Default::default() };
    let mark =
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: "Ada".into() });
    s.apply(id, mark).unwrap();
    s.apply(id, Edit::ApplyRedactions { pages: None }).unwrap();
    assert!(s.get(id).unwrap().measurements().unwrap().measurements.is_empty());
    assert!(!holds_the_author(&s.save_full_bytes(id).unwrap()), "the saved file still holds the redacted measurement");
}

#[test]
fn a_deleted_measurement_is_not_kept_by_its_group_entry() {
    let (mut s, id) = with_grouped_measurement();
    s.apply(id, Edit::DeleteAnnotation { page: 0, index: 0 }).unwrap();
    assert!(!holds_the_author(&s.save_full_bytes(id).unwrap()), "the saved file still holds the deleted measurement");
}

#[test]
fn deleting_the_page_drops_its_measurements_from_the_record() {
    let (mut s, id) = with_grouped_measurement();
    // A second page so the first can go.
    s.apply(id, Edit::InsertBlankPage { at: 1, width: 100.0, height: 100.0 }).unwrap();
    s.apply(id, Edit::DeletePages { pages: vec![0] }).unwrap();
    assert!(!holds_the_author(&s.save_full_bytes(id).unwrap()), "the saved file still holds a measurement of the deleted page");
}
