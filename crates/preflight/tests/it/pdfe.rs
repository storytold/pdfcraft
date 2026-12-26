use pdfcraft_cos::Document;
use pdfcraft_preflight::pdfe::{CheckId, Status, verify};

const OBJECTS: [&str; 3] =
    ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>"];
const VALID_ID: &str = "/ID [(permanent) (changing)]";

fn build(header: &[u8], objects: &[&str], trailer: &str, live: usize) -> Document {
    let mut out = header.to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", live + 1).as_bytes());
    for offset in offsets.into_iter().take(live) {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R {trailer} >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    Document::open(std::sync::Arc::new(out)).unwrap()
}

fn sound(trailer: &str) -> Document {
    build(b"%PDF-1.7\n", &OBJECTS, trailer, OBJECTS.len())
}

fn check(report: &pdfcraft_preflight::pdfe::Report, id: CheckId) -> Status {
    report.checks.iter().find(|check| check.id == id).unwrap().status
}

#[test]
fn header_offset_is_checked() {
    let valid = sound(VALID_ID);
    let valid_report = verify(&valid);
    assert_eq!(check(&valid_report, CheckId::HeaderOffset), Status::Passed);

    let shifted = build(b"prefix\n%PDF-1.7\n", &OBJECTS, VALID_ID, OBJECTS.len());
    let shifted_report = verify(&shifted);
    assert_eq!(check(&shifted_report, CheckId::HeaderOffset), Status::Failed);
    assert!(shifted_report.violations.iter().any(|v| v.check == CheckId::HeaderOffset && v.object.is_none()));

    let headerless = build(b"", &OBJECTS, VALID_ID, OBJECTS.len());
    assert_eq!(headerless.header_offset(), 0);

    let mut delayed_header = vec![b' '; 1025];
    delayed_header.extend_from_slice(b"%PDF-1.7\n");
    let delayed = build(&delayed_header, &OBJECTS, VALID_ID, OBJECTS.len());
    assert_eq!(delayed.header_offset(), 0);
    assert_eq!(
        (check(&verify(&headerless), CheckId::HeaderOffset), check(&verify(&delayed), CheckId::HeaderOffset),),
        (Status::Failed, Status::Failed),
    );
}

#[test]
fn file_identifier_requires_two_non_empty_strings() {
    assert_eq!(check(&verify(&sound(VALID_ID)), CheckId::TrailerId), Status::Passed);
    for trailer in
        ["", "/ID null", "/ID (not-an-array)", "/ID [(one)]", "/ID [(one) (two) (three)]", "/ID [(one) 42]", "/ID [() (two)]", "/ID [(one) ()]"]
    {
        let report = verify(&sound(trailer));
        assert_eq!(check(&report, CheckId::TrailerId), Status::Failed, "{trailer}");
        assert!(report.violations.iter().any(|v| v.check == CheckId::TrailerId), "{trailer}");
    }
}

fn with_stream(extra: &str) -> Document {
    let stream = format!("<< /Length 0 {extra} >>\nstream\n\nendstream");
    let objects = [OBJECTS[0], OBJECTS[1], "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>", &stream];
    build(b"%PDF-1.7\n", &objects, VALID_ID, objects.len())
}

#[test]
fn external_stream_keys_are_rejected_even_when_null() {
    for key in ["F", "FFilter", "FDecodeParams", "FDecodeParms"] {
        let report = verify(&with_stream(&format!("/{key} null")));
        assert_eq!(check(&report, CheckId::ExternalStream), Status::Failed, "{key}");
        let violation = report.violations.iter().find(|v| v.check == CheckId::ExternalStream).unwrap();
        assert_eq!(violation.object, Some(pdfcraft_cos::ObjRef::new(4, 0)), "{key}");
    }
    assert_eq!(check(&verify(&with_stream("/Filter /FlateDecode /DecodeParms null")), CheckId::ExternalStream), Status::Passed);
}

#[test]
fn external_stream_check_excludes_objects_absent_from_xref() {
    let objects = [OBJECTS[0], OBJECTS[1], OBJECTS[2], "<< /Length 0 /F (orphan) >>\nstream\n\nendstream"];
    let doc = build(b"%PDF-1.7\n", &objects, VALID_ID, 3);
    let report = verify(&doc);
    assert_eq!(check(&report, CheckId::ExternalStream), Status::Passed);
    assert!(report.violations.iter().all(|v| v.check != CheckId::ExternalStream));
}

#[test]
fn reconstructed_xref_makes_external_stream_coverage_unavailable() {
    let objects = [OBJECTS[0], OBJECTS[1], OBJECTS[2], "<< /Length 0 /F (orphan) >>\nstream\n\nendstream"];
    let valid = build(b"%PDF-1.7\n", &objects, VALID_ID, 3);
    let mut damaged = valid.bytes().as_ref().clone();
    let startxref = damaged.windows(b"startxref\n".len()).rposition(|window| window == b"startxref\n").unwrap();
    damaged[startxref + b"startxref\n".len()] = b'!';
    let reconstructed = Document::open(std::sync::Arc::new(damaged)).unwrap();
    assert!(reconstructed.reconstructed());

    let report = verify(&reconstructed);
    assert_eq!(check(&report, CheckId::ExternalStream), Status::Unavailable);
    assert!(report.violations.iter().all(|v| v.check != CheckId::ExternalStream));
}

#[test]
fn unreadable_objects_make_stream_coverage_unavailable_without_hiding_findings() {
    let objects = [
        OBJECTS[0],
        OBJECTS[1],
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>",
        "<< /Length 0 /F null >>\nstream\n\nendstream",
        "<< /Title (broken) /Author ) >>",
    ];
    let doc = build(b"%PDF-1.7\n", &objects, VALID_ID, objects.len());
    let report = verify(&doc);
    assert_eq!(check(&report, CheckId::ExternalStream), Status::Unavailable);
    assert!(report.violations.iter().any(|v| v.check == CheckId::ExternalStream && v.object == Some(pdfcraft_cos::ObjRef::new(4, 0))));
    assert_eq!(check(&report, CheckId::HeaderOffset), Status::Passed);
    assert_eq!(check(&report, CheckId::TrailerId), Status::Passed);
}
