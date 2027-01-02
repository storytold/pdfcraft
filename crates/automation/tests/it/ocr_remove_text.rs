// Portions adapted from pdfcer (https://github.com/KenM76/pdfcer). Copyright (c) 2026 Ken Mantle (KenM76). MIT License; the permission notice is in LICENSE-MIT.

//! `ocr_remove_text` end to end on synthetic scans: the layer comes off the chosen pages, the
//! picture stays, a page that cannot be cleared is named, undo puts it back, and a document that
//! forbids changes is refused.

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-ocr-remove-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

/// Four scan pages: 1 with a layer marked as this app marks it, 2 with another program's
/// unmarked layer, 3 with no text, 4 with invisible text in the same text object as text that
/// shows (it cannot come off without moving what shows).
fn scans_pdf() -> Vec<u8> {
    let picture = "q 200 0 0 100 0 0 cm /Im1 Do Q\n";
    let contents = [
        format!("{picture}/OCR BMC BT /F1 12 Tf 3 Tr 20 20 Td (marked words) Tj ET EMC\n"),
        format!("{picture}BT /F1 12 Tf 3 Tr 20 20 Td (other words) Tj ET\n"),
        picture.to_string(),
        format!("{picture}BT /F1 12 Tf 3 Tr 20 20 Td (hidden) Tj 0 Tr (shown) Tj ET\n"),
    ];
    let mut objs: Vec<String> =
        vec!["<< /Type /Catalog /Pages 2 0 R >>".into(), "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 >>".into()];
    for k in 0..4 {
        objs.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {} 0 R /Resources << /Font << /F1 11 0 R >> /XObject << /Im1 12 0 R >> >> >>",
            7 + k
        ));
    }
    for c in &contents {
        objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
    }
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    objs.push(
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n0\nendstream".into(),
    );
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn open_scans(name: &str) -> (Automation, u64) {
    let dir = tmp(name);
    std::fs::write(dir.join("scans.pdf"), scans_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = ok(&mut a, "doc_open", json!({ "path": "scans.pdf" }))["doc"].as_u64().unwrap();
    (a, doc)
}

fn statuses(r: &Value) -> Vec<String> {
    r["pages"].as_array().unwrap().iter().map(|p| p["status"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn a_check_reports_every_page_and_changes_nothing() {
    let (mut a, doc) = open_scans("check");
    let r = ok(&mut a, "ocr_remove_text", json!({ "doc": doc, "check": true }));
    assert_eq!(statuses(&r), ["would_remove", "would_remove", "no_recognized_text", "refused"]);
    assert_eq!(r["pages"][0]["layer"], "this app");
    assert_eq!(r["pages"][1]["layer"], "another program");
    assert!(r["pages"][3]["reason"].is_string(), "{r}");
    assert_eq!(r["refused"], json!([4]));
    let again = ok(&mut a, "ocr_remove_text", json!({ "doc": doc, "check": true }));
    assert_eq!(statuses(&again), statuses(&r));
}

#[test]
fn the_chosen_pages_lose_their_layer_and_keep_the_scan_and_undo_restores_it() {
    let (mut a, doc) = open_scans("remove");
    let r = ok(&mut a, "ocr_remove_text", json!({ "doc": doc, "pages": [2] }));
    assert_eq!((r["removed"].as_u64(), statuses(&r)), (Some(1), vec!["removed".to_owned()]));
    let now = ok(&mut a, "ocr_remove_text", json!({ "doc": doc, "check": true }));
    assert_eq!(statuses(&now), ["would_remove", "no_recognized_text", "no_recognized_text", "refused"], "page 1 was not chosen");
    for page in 1..=4 {
        let images = ok(&mut a, "page_images", json!({ "doc": doc, "page": page }));
        assert_eq!(images["images"].as_array().map(Vec::len), Some(1), "page {page}: {images}");
    }
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    let back = ok(&mut a, "ocr_remove_text", json!({ "doc": doc, "check": true }));
    assert_eq!(statuses(&back), ["would_remove", "would_remove", "no_recognized_text", "refused"]);
}

#[test]
fn a_page_that_cannot_be_cleared_is_reported_while_the_others_are_done() {
    let (mut a, doc) = open_scans("refused");
    let r = ok(&mut a, "ocr_remove_text", json!({ "doc": doc }));
    assert_eq!(r["removed"], 2);
    assert_eq!(r["refused"], json!([4]));
    assert!(r["warnings"][0].as_str().unwrap().contains('4'), "{r}");
    assert_eq!(statuses(&r), ["removed", "removed", "no_recognized_text", "refused"]);
    // Only that page named: nothing could be done, so the call fails rather than reporting success.
    match a.call("ocr_remove_text", &json!({ "doc": doc, "pages": [4] })) {
        Err(ToolError::Failed(m)) => assert!(m.contains('4') && m.contains("nothing was removed"), "{m}"),
        other => panic!("a refused page alone is a failure: {other:?}"),
    }
}

#[test]
fn a_page_past_the_end_is_refused() {
    let (mut a, doc) = open_scans("range");
    assert!(matches!(a.call("ocr_remove_text", &json!({ "doc": doc, "pages": [1, 5] })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn a_document_that_forbids_changes_is_refused() {
    let (mut a, doc) = open_scans("protected");
    ok(&mut a, "doc_protect", json!({ "doc": doc, "open_password": "open", "permissions_password": "boss", "changes": "none" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "locked.pdf" }));
    let locked = ok(&mut a, "doc_open", json!({ "path": "locked.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    match a.call("ocr_remove_text", &json!({ "doc": locked })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("not permit") || m.contains("changes"), "{m}"),
        other => panic!("a protected document must refuse: {other:?}"),
    }
    // Even a page with nothing to remove is refused: the document is the thing that forbids it.
    assert!(matches!(a.call("ocr_remove_text", &json!({ "doc": locked, "pages": [3] })), Err(ToolError::Failed(_))));
    let check = ok(&mut a, "ocr_remove_text", json!({ "doc": locked, "check": true }));
    assert_eq!(statuses(&check)[0], "would_remove", "a check changes nothing, so it still answers");
}

#[test]
fn a_check_on_a_document_that_forbids_changes_says_nothing_would_be_removed() {
    let (mut a, doc) = open_scans("protected-check");
    ok(&mut a, "doc_protect", json!({ "doc": doc, "open_password": "open", "permissions_password": "boss", "changes": "none" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "locked-check.pdf" }));
    let locked = ok(&mut a, "doc_open", json!({ "path": "locked-check.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    let check = ok(&mut a, "ocr_remove_text", json!({ "doc": locked, "check": true }));
    let said = check["warnings"].as_array().is_some_and(|w| w.iter().any(|x| x.as_str().is_some_and(|s| s.contains("nothing would be removed"))));
    assert!(said, "{check}");
}
