//! `doc_print_presets` (ISO 32000-2 §12.2 Tables 147, 148): a document's print entries and what a
//! job uses once they sit under its own options.

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

/// A three-page PDF whose catalog carries `viewer_prefs`.
fn pdf(viewer_prefs: &str) -> Vec<u8> {
    let objs = [
        format!("<< /Type /Catalog /Pages 2 0 R /ViewerPreferences {viewer_prefs} >>"),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>".to_string(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (n, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", n + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn open(viewer_prefs: &str) -> (tempfile::TempDir, Automation, u64) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("p.pdf"), pdf(viewer_prefs)).unwrap();
    let mut a = Automation::new().with_root(dir.path()).unwrap();
    let doc = tool(&mut a, "doc_open", json!({ "path": "p.pdf" }))["doc"].as_u64().unwrap();
    (dir, a, doc)
}

#[test]
fn the_documents_presets_become_the_job() {
    let (_d, mut a, doc) = open("<< /PrintScaling /None /Duplex /DuplexFlipLongEdge /NumCopies 2 /PrintPageRange [2 9] /PickTrayByPDFSize true >>");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc }));
    assert_eq!(r["presets"]["actual_size"], true);
    assert_eq!(r["presets"]["page_ranges"], json!([[2, 9]]));
    let e = &r["effective"];
    assert_eq!((e["scale"].as_str(), e["pages"].as_str(), e["copies"].as_u64()), (Some("actual"), Some("(2)-(3)"), Some(2)));
    assert_eq!((e["duplex"].as_str(), e["pick_tray"].as_bool()), (Some("long_edge"), Some(true)));
}

#[test]
fn the_jobs_own_options_stand_unless_actual_size_is_enforced() {
    let (_d, mut a, doc) = open("<< /PrintScaling /None /NumCopies 5 >>");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc, "scale": "shrink", "copies": 1 }));
    assert_eq!((r["effective"]["scale"].as_str(), r["effective"]["copies"].as_u64()), (Some("shrink"), Some(1)));
    let (_d, mut a, doc) = open("<< /PrintScaling /None /Enforce [/PrintScaling] >>");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc, "scale": "shrink" }));
    assert_eq!(r["effective"]["scale"], "actual");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc, "scale": "shrink", "ignore_presets": true }));
    assert_eq!(r["effective"]["scale"], "shrink");
}

#[test]
fn a_chosen_percentage_survives_an_unenforced_actual_size() {
    let (_d, mut a, doc) = open("<< /PrintScaling /None >>");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc, "scale_percent": 50 }));
    assert_eq!((r["effective"]["scale"].as_str(), r["effective"]["scale_percent"].as_u64()), (Some("fit"), Some(50)));
}

#[test]
fn a_document_without_presets_changes_nothing_and_bad_arguments_are_refused() {
    let (_d, mut a, doc) = open("<< /HideToolbar true >>");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc }));
    assert_eq!(
        (r["effective"]["scale"].as_str(), r["effective"]["pages"].is_null(), r["effective"]["copies"].as_u64()),
        (Some("fit"), true, Some(1))
    );
    assert!(matches!(a.call("doc_print_presets", &json!({ "doc": doc, "duplex": "both" })), Err(ToolError::InvalidArgs(_))));
    for copies in [0, 1000, 5000] {
        assert!(matches!(a.call("doc_print_presets", &json!({ "doc": doc, "copies": copies })), Err(ToolError::InvalidArgs(_))), "{copies}");
    }
    assert!(a.call("doc_print_presets", &json!({ "doc": doc, "copies": 999 })).is_ok());
}

#[test]
fn an_explicit_no_pick_tray_is_kept_and_an_omitted_one_follows_the_document() {
    let (_d, mut a, doc) = open("<< /PickTrayByPDFSize true >>");
    let off = tool(&mut a, "doc_print_presets", json!({ "doc": doc, "pick_tray": false }));
    assert_eq!(off["effective"]["pick_tray"], false);
    assert_eq!(off["effective"]["notes"], json!([]));
    let unset = tool(&mut a, "doc_print_presets", json!({ "doc": doc }));
    assert_eq!(unset["effective"]["pick_tray"], true);
}

#[test]
fn a_malformed_enforce_is_reported_to_the_caller() {
    let (_d, mut a, doc) = open("<< /PrintScaling /None /Enforce 3 >>");
    let r = tool(&mut a, "doc_print_presets", json!({ "doc": doc }));
    assert_eq!(r["presets"]["enforced"], false);
    assert_eq!(r["presets"]["ignored"], json!(["Enforce: not an array"]));
}

#[test]
fn the_organize_selection_limit_is_the_print_limit() {
    assert_eq!(pdfcraft_organize::MAX_PRINT_SELECTED, pdfcraft_engine::print::range::MAX_SELECTED);
}

#[test]
fn an_empty_position_list_prints_every_page() {
    let (d, mut a, doc) = open("<< /NumCopies 2 >>");
    let eff = tool(&mut a, "doc_print_presets", json!({ "doc": doc }));
    assert_eq!(eff["effective"]["page_positions"], json!([]));
    let r = tool(&mut a, "doc_print", json!({ "doc": doc, "page_positions": [], "path": "all.pdf" }));
    assert_eq!(r["pages"].as_u64(), Some(3), "{r}");
    let _ = d;
}
