//! Remove Bates numbering through the tools: only the headers and footers that draw Bates
//! numbers go, other headers stay, and the numbers are told apart after a save and reopen.

use std::path::{Path, PathBuf};

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

/// Two 200 × 300 pt pages, each saying "Body".
fn fixture() -> Vec<u8> {
    let text = "BT /F1 12 Tf 20 150 Td (Body) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let x = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A folder of its own per test: the tests of this binary run at the same time.
fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-bates-remove-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.pdf"), fixture()).unwrap();
    dir
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap()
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

fn open(a: &mut Automation, path: &str) -> u64 {
    ok(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap()
}

fn texts(a: &mut Automation, doc: u64) -> Vec<String> {
    ok(a, "text_extract", json!({ "doc": doc }))["pages"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap().to_string()).collect()
}

fn remove_bates(a: &mut Automation, doc: u64) -> Result<Vec<Content>, ToolError> {
    a.call("doc_remove_marks", &json!({ "doc": doc, "kind": "bates" }))
}

#[test]
fn removing_bates_numbers_keeps_the_other_header_and_survives_a_save() {
    let dir = workdir("keeps-header");
    let mut a = auto(&dir);
    let doc = open(&mut a, "a.pdf");
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "header_center": "CONFIDENTIAL" }));
    // A header without Bates numbers is not one: nothing to remove, and it stays.
    assert!(matches!(remove_bates(&mut a, doc), Err(ToolError::Failed(_))), "a plain header is not a Bates number");
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "footer_right": "<<Bates Number#6#7#ABC-#>>" }));
    let numbered = texts(&mut a, doc);
    assert!(numbered[0].contains("ABC-000007") && numbered[1].contains("ABC-000008"), "{numbered:?}");

    remove_bates(&mut a, doc).unwrap();
    for page in texts(&mut a, doc) {
        assert!(!page.contains("ABC-"), "the Bates number is gone: {page:?}");
        assert!(page.contains("CONFIDENTIAL") && page.contains("Body"), "the header and page stay: {page:?}");
    }
    match remove_bates(&mut a, doc) {
        Err(ToolError::Failed(why)) => assert!(
            why.contains("marked Bates numbers") && why.contains("added as headers and footers") && why.contains("Remove header & footer"),
            "{why}"
        ),
        other => panic!("nothing left to remove: {other:?}"),
    }

    // Undo brings the numbers back; once saved, the reopened file still tells them apart.
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert!(texts(&mut a, doc)[1].contains("ABC-000008"));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "numbered.pdf" }));
    let copy = open(&mut a, "numbered.pdf");
    remove_bates(&mut a, copy).unwrap();
    let after = texts(&mut a, copy);
    assert!(after.iter().all(|p| !p.contains("ABC-") && p.contains("CONFIDENTIAL")), "{after:?}");
}

#[test]
fn numbers_the_multi_file_tool_added_are_removed_from_its_output() {
    let dir = workdir("multi");
    let mut a = auto(&dir);
    ok(&mut a, "doc_bates_multi", json!({ "files": [{ "input": "a.pdf", "output": "a-numbered.pdf" }], "start_number": 41, "prefix": "CASE-" }));
    let doc = open(&mut a, "a-numbered.pdf");
    assert!(texts(&mut a, doc)[0].contains("CASE-000041"));
    remove_bates(&mut a, doc).unwrap();
    let after = texts(&mut a, doc);
    assert!(after.iter().all(|p| !p.contains("CASE-") && p.contains("Body")), "{after:?}");
}

#[test]
fn one_header_footer_call_with_bates_and_other_text_loses_only_the_numbers() {
    let dir = workdir("mixed");
    let mut a = auto(&dir);
    let doc = open(&mut a, "a.pdf");
    let args = json!({ "doc": doc, "header_center": "CONFIDENTIAL", "footer_right": "<<Bates Number#6#1#ABC-#>>", "shrink": true });
    ok(&mut a, "doc_header_footer", args);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "mixed.pdf" }));
    let copy = open(&mut a, "mixed.pdf");
    remove_bates(&mut a, copy).unwrap();
    let after = texts(&mut a, copy);
    assert!(after.iter().all(|p| !p.contains("ABC-") && p.contains("CONFIDENTIAL") && p.contains("Body")), "{after:?}");
}
