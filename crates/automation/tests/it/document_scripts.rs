//! page_insert_file, doc_combine and doc_create_multiple say which document-level scripts came
//! along with the pages (#8731).

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap_or_else(|e| panic!("{name}: {e:?}")).remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

/// Two pages, the second with a script of its own, and `names` in the catalog's `/Names`.
fn pdf(names: &str) -> Vec<u8> {
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R /Names << {names} >> >>"),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /AA << /O << /S /JavaScript /JS (hello\\(\\);) >> >> >>".into(),
        "<< /S /JavaScript /JS (function hello\\(\\) {}) >>".into(),
    ];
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

fn setup(test: &str) -> (PathBuf, Automation) {
    let dir = std::env::temp_dir().join(format!("pdfcraft-document-scripts-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plain.pdf"), pdf("")).unwrap();
    std::fs::write(dir.join("scripted.pdf"), pdf("/JavaScript << /Names [(init) 5 0 R (lib) 5 0 R] >>")).unwrap();
    let a = Automation::new().with_root(&dir).unwrap();
    (dir, a)
}

fn script_names(a: &mut Automation, doc: u64) -> Vec<String> {
    let listed = tool(a, "js_document_scripts", json!({ "doc": doc }));
    listed["scripts"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect()
}

#[test]
fn an_insert_says_which_document_scripts_came_along() {
    let (dir, mut a) = setup("insert");
    let doc = tool(&mut a, "doc_open", json!({ "path": "scripted.pdf" }))["doc"].as_u64().unwrap();
    let plain = tool(&mut a, "page_insert_file", json!({ "doc": doc, "path": "plain.pdf", "at": 1 }));
    assert!(plain.get("document_scripts").is_none(), "a file without document scripts brings none: {plain}");

    let inserted = tool(&mut a, "page_insert_file", json!({ "doc": doc, "path": "scripted.pdf", "at": 1 }));
    let said = &inserted["document_scripts"];
    assert_eq!(said["carried"], 2, "{inserted}");
    let renamed: Vec<(String, String)> = serde_json::from_value(said["renamed"].clone()).unwrap();
    assert_eq!(renamed.iter().map(|(old, _)| old.as_str()).collect::<Vec<_>>(), ["init", "lib"], "{inserted}");
    let warned = inserted["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).any(|w| w.contains("scripted.pdf"));
    assert!(warned, "the warnings name the file they came from: {inserted}");

    let names = script_names(&mut a, doc);
    assert_eq!(names.len(), 4, "the document's scripts and the file's: {names:?}");
    assert!(renamed.iter().all(|(old, new)| old != new && names.contains(old) && names.contains(new)), "{names:?} {renamed:?}");
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Some of a file's pages bring its document scripts only when one of those pages has a script
/// that could call them: a plain page must not bring code along.
#[test]
fn some_pages_bring_document_scripts_only_when_they_have_scripts() {
    let (dir, mut a) = setup("pages");
    let doc = tool(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    let inserted = tool(&mut a, "page_insert_file", json!({ "doc": doc, "path": "scripted.pdf", "at": 1, "pages": [1] }));
    assert_eq!((&inserted["document_scripts"]["carried"], &inserted["document_scripts"]["left_behind"]), (&json!(0), &json!(2)), "{inserted}");
    assert!(script_names(&mut a, doc).is_empty(), "the page has no script");
    let inserted = tool(&mut a, "page_insert_file", json!({ "doc": doc, "path": "scripted.pdf", "at": 1, "pages": [2] }));
    assert_eq!((&inserted["document_scripts"]["carried"], &inserted["document_scripts"]["left_behind"]), (&json!(2), &json!(0)), "{inserted}");
    assert_eq!(script_names(&mut a, doc), ["init", "lib"]);

    for (pages, carried) in [("1", 0), ("2", 2), ("1-2", 2)] {
        for groups in [Value::Null, json!([4, 5])] {
            let args = json!({ "paths": ["plain.pdf", "scripted.pdf"], "pages": [null, pages], "groups": groups, "out": "out.pdf" });
            let combined = tool(&mut a, "doc_combine", args);
            assert_eq!(combined["document_scripts"]["carried"], carried, "pages {pages}: {combined}");
        }
    }
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn combining_says_which_file_brought_document_scripts() {
    let (dir, mut a) = setup("combine");
    let quiet = tool(&mut a, "doc_combine", json!({ "paths": ["plain.pdf", "plain.pdf"], "out": "quiet.pdf" }));
    assert!(quiet.get("document_scripts").is_none(), "{quiet}");
    let paths = json!(["scripted.pdf", "plain.pdf", "scripted.pdf"]);
    for (name, args, files) in [
        ("doc_combine", json!({ "paths": paths, "out": "a.pdf" }), vec![(1, 0), (3, 2)]),
        // The first and last are one file split around the other: its scripts come once.
        ("doc_combine", json!({ "paths": ["plain.pdf", "scripted.pdf", "scripted.pdf"], "groups": [null, 7, 7], "out": "b.pdf" }), vec![(2, 0)]),
        ("doc_create_multiple", json!({ "paths": paths, "out": "c.pdf" }), vec![(1, 0), (3, 2)]),
    ] {
        let combined = tool(&mut a, name, args);
        let said = combined["document_scripts"]["files"].as_array().unwrap_or_else(|| panic!("{combined}"));
        let listed: Vec<(u64, usize)> = said.iter().map(|f| (f["index"].as_u64().unwrap(), f["renamed"].as_array().unwrap().len())).collect();
        assert_eq!(listed, files, "each file's place in paths and its renamed scripts: {combined}");
        assert!(said.iter().all(|f| f["carried"] == 2 && f["name"] == "scripted"), "{combined}");
    }
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}
