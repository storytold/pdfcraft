//! Named destinations in a PDF whose cross-reference table needs repair.

use std::path::Path;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

fn pdf() -> Vec<u8> {
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R /Names << /Dests 6 0 R >> >>".as_slice(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".as_slice(),
        b"<< /Type /Page /Parent 2 0 R >>".as_slice(),
        b"<< /Type /Page /Parent 2 0 R >>".as_slice(),
        b"<< /Type /Unused >>".as_slice(),
        b"<< /Names [(chapter) [4 0 R /Fit]] >>".as_slice(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    bytes
}

fn shifted_xref(mut bytes: Vec<u8>) -> Vec<u8> {
    let after_catalog = bytes.windows(b"endobj\n".len()).position(|w| w == b"endobj\n").map(|i| i + b"endobj\n".len()).unwrap_or(bytes.len());
    bytes.splice(after_catalog..after_catalog, b"%%%%%%%\n".iter().copied());
    bytes
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000)
}

#[test]
fn doc_open_uses_the_repaired_object_graph_for_named_destinations() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-doc-open-named-destinations-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let valid = pdf();
    let shifted = shifted_xref(valid.clone());
    std::fs::write(dir.join("valid.pdf"), &valid).unwrap();
    std::fs::write(dir.join("shifted.pdf"), &shifted).unwrap();

    let mut session = pdfcraft_engine::Session::new();
    let id = session.open("shifted.pdf", None, std::sync::Arc::new(shifted), None).unwrap();
    let editor = session.get(id).unwrap();
    assert_eq!(editor.named_destination("chapter").map(|(page, _)| page), Some(1));

    let mut a = auto(&dir);
    let control = tool(&mut a, "doc_open", json!({ "path": "valid.pdf#nameddest=chapter" }));
    assert_eq!(control["destination_applied"], true, "valid xref path remains unchanged: {control}");
    assert_eq!(control["destination"]["page"], 2, "the control still opens on page 2: {control}");

    let repaired = tool(&mut a, "doc_open", json!({ "path": "shifted.pdf#nameddest=chapter" }));
    assert_eq!(repaired["destination_applied"], true, "the repaired graph supplies the destination: {repaired}");
    assert_eq!(repaired["destination"]["page"], 2, "the repaired graph targets page 2: {repaired}");

    let missing = tool(&mut a, "doc_open", json!({ "path": "shifted.pdf#nameddest=missing" }));
    assert_eq!(missing["destination_applied"], false, "a missing name is not reported as applied: {missing}");

    let _ = std::fs::remove_dir_all(&dir);
}
