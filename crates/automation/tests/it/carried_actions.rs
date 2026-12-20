//! page_insert_file and doc_combine say which scripts and launch actions the copied pages
//! brought with them (#9785).

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

/// One page with `extra` in its dictionary, and the objects after it (from 4 on).
fn page_pdf(extra: &str, objs: &[&str]) -> Vec<u8> {
    let mut all: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {extra} >>"),
    ];
    all.extend(objs.iter().map(|o| o.to_string()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in all.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", all.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", all.len() + 1).as_bytes());
    out
}

/// The fixture of #9785: a page-open script, a JavaScript link, a Launch link and a square
/// comment with a page-visible script.
fn scripted() -> Vec<u8> {
    page_pdf(
        "/AA << /O << /S /JavaScript /JS (1;) >> >> /Annots [4 0 R 5 0 R 6 0 R]",
        &[
            "<< /Type /Annot /Subtype /Link /Rect [72 650 300 680] /A << /S /JavaScript /JS (2;) >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [72 600 300 630] /A << /S /Launch /F (run.exe) >> >>",
            "<< /Type /Annot /Subtype /Square /Rect [350 600 450 680] /AA << /PV << /S /JavaScript /JS (3;) >> >> >>",
        ],
    )
}

#[test]
fn insert_and_combine_results_count_the_actions_the_pages_brought() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-carried-actions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dst.pdf"), page_pdf("", &[])).unwrap();
    std::fs::write(dir.join("scripted.pdf"), scripted()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = tool(&mut a, "doc_open", json!({ "path": "dst.pdf" }))["doc"].as_u64().unwrap();

    let plain = tool(&mut a, "page_insert_file", json!({ "doc": doc, "path": "dst.pdf", "at": 2 }));
    assert!(plain.get("actions_carried").is_none(), "a plain file brings none: {plain}");

    let inserted = tool(&mut a, "page_insert_file", json!({ "doc": doc, "path": "scripted.pdf", "at": 3 }));
    let carried = &inserted["actions_carried"];
    assert_eq!(carried["types"], json!({ "JavaScript": 3, "Launch": 1 }), "{inserted}");
    assert_eq!(carried["total"], 4, "{inserted}");
    let warned = inserted["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|w| w.contains("Launch"));
    assert!(warned, "the warnings say so too: {inserted}");

    let combined = tool(&mut a, "doc_combine", json!({ "paths": ["dst.pdf", "scripted.pdf", "dst.pdf"], "out": "out.pdf" }));
    let carried = &combined["actions_carried"];
    assert_eq!(carried["total"], 4, "{combined}");
    let files = carried["files"].as_array().unwrap_or_else(|| panic!("{combined}"));
    let named: Vec<&str> = files.iter().filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(named, ["scripted"], "only the file that brought actions is listed: {combined}");
    assert_eq!(files[0]["types"], carried["types"], "{combined}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// doc_create_multiple (mode "combine") says what the files' pages brought, as doc_combine does.
#[test]
fn create_multiple_counts_the_actions_the_pages_brought() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-carried-actions-multiple-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plain.pdf"), page_pdf("", &[])).unwrap();
    std::fs::write(dir.join("scripted.pdf"), scripted()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let plain = tool(&mut a, "doc_create_multiple", json!({ "paths": ["plain.pdf", "plain.pdf"], "out": "plain-out.pdf" }));
    assert!(plain.get("actions_carried").is_none(), "plain files bring none: {plain}");
    let created = tool(&mut a, "doc_create_multiple", json!({ "paths": ["plain.pdf", "scripted.pdf"], "out": "out.pdf" }));
    let carried = &created["actions_carried"];
    assert_eq!(carried["types"], json!({ "JavaScript": 3, "Launch": 1 }), "{created}");
    let named: Vec<&str> = carried["files"].as_array().into_iter().flatten().filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(named, ["scripted"], "{created}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two files may share a name, so each file a combine lists says where it is in `paths`: its
/// place, or for a file split around others, its first entry's (review of #10112).
#[test]
fn a_combines_files_are_told_apart_by_their_place_in_paths() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-carried-actions-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("a/report.pdf"), page_pdf("", &[])).unwrap();
    std::fs::write(dir.join("b/report.pdf"), scripted()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let listed = |result: &Value| -> Vec<(String, u64)> {
        let files = result["actions_carried"]["files"].as_array().unwrap_or_else(|| panic!("{result}"));
        files.iter().map(|f| (f["name"].as_str().unwrap_or_default().to_string(), f["index"].as_u64().unwrap_or(0))).collect()
    };
    let combined = tool(&mut a, "doc_combine", json!({ "paths": ["a/report.pdf", "b/report.pdf"], "out": "out.pdf" }));
    assert_eq!(listed(&combined), [("report".to_string(), 2)], "the second file, not the first of the name: {combined}");
    // A file split around another is one source, named by its first entry.
    let grouped = tool(
        &mut a,
        "doc_combine",
        json!({ "paths": ["a/report.pdf", "b/report.pdf", "a/report.pdf"], "groups": [7, null, 7], "out": "grouped.pdf" }),
    );
    assert_eq!(listed(&grouped), [("report".to_string(), 2)], "{grouped}");
    let grouped = tool(
        &mut a,
        "doc_combine",
        json!({ "paths": ["a/report.pdf", "b/report.pdf", "a/report.pdf", "b/report.pdf"], "groups": [null, 3, null, 3], "out": "split.pdf" }),
    );
    assert_eq!(listed(&grouped), [("report".to_string(), 2)], "{grouped}");
    let created = tool(&mut a, "doc_create_multiple", json!({ "paths": ["a/report.pdf", "b/report.pdf"], "out": "created.pdf" }));
    assert_eq!(listed(&created), [("report".to_string(), 2)], "{created}");
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}
