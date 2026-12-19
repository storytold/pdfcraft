//! `guides_snap` end to end: a box moved near a paragraph, an added item, a comment or a field
//! lands on it and names it, `ignore` leaves boxes out, a resize moves only the dragged edge, and a
//! rotated page snaps as it is shown.

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

/// One 200 × 300 pt page with one line of text near its top right.
fn fixture() -> Vec<u8> {
    fixture_with("4 0 R")
}

/// [`fixture`] with the page's `/Contents` set to `contents`.
fn fixture_with(contents: &str) -> Vec<u8> {
    let content = "BT /F1 12 Tf 120 250 Td (Hello) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents {contents} /Resources << /Font << /F1 5 0 R >> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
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

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

/// The fixture opened in its own folder, with an added text item at `added`.
fn setup(tag: &str, added: [f64; 4]) -> (Automation, u64) {
    let dir: PathBuf = std::env::temp_dir().join(format!("pdfcraft-guides-snap-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.pdf"), fixture()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({"doc": doc, "page": 1, "text": "Label", "rect": added}));
    (a, doc)
}

fn rect(v: &Value) -> [f64; 4] {
    let r: Vec<f64> = v.as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect();
    [r[0], r[1], r[2], r[3]]
}

/// The rect object_list gives the object of `kind`.
fn object(a: &mut Automation, doc: u64, kind: &str) -> [f64; 4] {
    let list = ok(a, "object_list", json!({"doc": doc, "page": 1}));
    rect(&list["objects"].as_array().unwrap().iter().find(|o| o["kind"] == kind).unwrap()["rect"])
}

/// A box one point wide whose left edge is `dx` right of `r`'s, as tall as `r`: its right edge and
/// centre are farther from `r`'s lines than its left edge, so only left-to-left wins, whatever the
/// rounding of listed rectangles.
fn probe(r: [f64; 4], dx: f64) -> [f64; 4] {
    [r[0] + dx, r[1], r[0] + dx + 1.0, r[3]]
}

/// Whether `snap` has a vertical guide from the moved box's left edge to `target`'s left edge.
fn left_guide_to(snap: &Value, target: &Value) -> bool {
    snap["guides"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["orientation"] == "vertical" && g["edge"] == "left" && g["target_edge"] == "left" && g["target"] == *target)
}

/// A probe 2 points right of a paragraph, an added item, a comment or a field lands on its left
/// edge, and the guide names that box as comment_list, object_list and form_fields number it.
/// Each case leaves the other boxes out, so only that box and the page are in reach.
#[test]
fn a_moved_box_lands_on_each_kind_of_box_and_names_it() {
    let (mut a, doc) = setup("kinds", [24.0, 120.0, 96.0, 140.0]);
    ok(&mut a, "comment_add", json!({"doc": doc, "page": 1, "type": "rectangle", "rect": [130, 60, 170, 90]}));
    ok(&mut a, "form_add_field", json!({"doc": doc, "page": 1, "type": "text", "name": "who", "rect": [44, 200, 164, 230]}));
    let comment = rect(&ok(&mut a, "comment_list", json!({"doc": doc}))["comments"][0]["rect"]);
    let field = rect(&ok(&mut a, "form_fields", json!({"doc": doc}))["fields"][0]["rect"]);
    let targets = [
        (object(&mut a, doc, "text"), json!({"kind": "text", "index": 1})),
        (object(&mut a, doc, "added"), json!({"kind": "added", "index": 1})),
        (comment, json!({"kind": "comment", "index": 1})),
        (field, json!({"kind": "field", "name": "who", "widget": 1})),
    ];
    for (r, id) in &targets {
        let others: Vec<&Value> = targets.iter().map(|(_, other)| other).filter(|other| *other != id).collect();
        let moved = probe(*r, 2.0);
        let s = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": moved, "ignore": others}));
        assert_eq!(s["snapped"]["x"], true, "{id}: {s}");
        assert!((rect(&s["rect"])[0] - r[0]).abs() <= 0.02, "{id} at {r:?}: {s}");
        assert!(left_guide_to(&s, id), "{id}: {s}");
    }
}

/// A box left out with ignore is no target, and an entry naming nothing is refused.
#[test]
fn ignored_boxes_are_no_targets_and_unknown_ones_are_refused() {
    let (mut a, doc) = setup("ignore", [24.0, 120.0, 96.0, 140.0]);
    let added = object(&mut a, doc, "added");
    let moved = probe(added, 0.5);
    let near = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": moved, "tolerance": 1}));
    assert!(left_guide_to(&near, &json!({"kind": "added", "index": 1})), "{near}");
    let left_out =
        ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": moved, "tolerance": 1, "ignore": [{"kind": "added", "index": 1}]}));
    assert!(left_out["guides"].as_array().unwrap().iter().all(|g| g["target"]["kind"] != "added"), "{left_out}");
    assert!(rect(&left_out["rect"])[0] != added[0], "{left_out}");
    let unknown = a.call("guides_snap", &json!({"doc": doc, "page": 1, "rect": moved, "ignore": [{"kind": "comment", "index": 9}]}));
    assert!(matches!(unknown, Err(ToolError::Failed(_))), "{unknown:?}");
}

/// When the page's objects can't be read, an object ignore names can't be checked either: the
/// snap still runs on the rest, and a warning says which entries went unchecked.
#[test]
fn unreadable_objects_leave_object_ignores_unchecked_and_say_so() {
    let dir: PathBuf = std::env::temp_dir().join(format!("pdfcraft-guides-snap-unread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The second content entry is the catalog, not a stream, so the page's objects can't be read.
    std::fs::write(dir.join("a.pdf"), fixture_with("[4 0 R 1 0 R]")).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    let warnings = |s: &Value| s["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let plain = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": [2, 40, 50, 60]}));
    assert_eq!(plain["snapped"]["x"], true, "the page still snaps: {plain}");
    assert!(!warnings(&plain).is_empty() && warnings(&plain).iter().all(|w| !w.contains("checked")), "{plain}");
    let ignored = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": [2, 40, 50, 60], "ignore": [{"kind": "text", "index": 7}]}));
    assert!(warnings(&ignored).iter().any(|w| w.contains("could not be checked") && w.contains("\"index\":7")), "{ignored}");
}

/// A hidden field widget is no target, yet ignore may name it, alone or as the whole field, as
/// form_fields numbers it; a widget the field doesn't have is still refused.
#[test]
fn hidden_widgets_are_no_targets_but_ignore_may_name_them() {
    let (mut a, doc) = setup("hidden", [24.0, 120.0, 96.0, 140.0]);
    for (export, y) in [("One", 200.0), ("Two", 240.0)] {
        ok(
            &mut a,
            "form_add_field",
            json!({"doc": doc, "page": 1, "type": "radio", "group": "two", "export": export, "rect": [44, y, 60, y + 16.0]}),
        );
    }
    let field = rect(&ok(&mut a, "form_fields", json!({"doc": doc}))["fields"][0]["rect"]);
    let moved = probe(field, 0.5);
    let near = json!({"doc": doc, "page": 1, "rect": moved, "tolerance": 1, "ignore": [{"kind": "text", "index": 1}]});
    let shown = ok(&mut a, "guides_snap", near.clone());
    assert!(left_guide_to(&shown, &json!({"kind": "field", "name": "two", "widget": 1})), "{shown}");
    let out = ok(&mut a, "js_run", json!({"doc": doc, "script": "getField('two').display = display.hidden;"}));
    assert!(out["error"].is_null(), "{out}");
    let hidden = ok(&mut a, "guides_snap", near);
    assert!(hidden["guides"].as_array().unwrap().iter().all(|g| g["target"]["kind"] != "field"), "a hidden widget is no target: {hidden}");
    for entry in [json!({"kind": "field", "name": "two", "widget": 2}), json!({"kind": "field", "name": "two"})] {
        let s = a.call("guides_snap", &json!({"doc": doc, "page": 1, "rect": moved, "ignore": [entry]}));
        assert!(s.is_ok(), "{entry}: {s:?}");
    }
    let missing = a.call("guides_snap", &json!({"doc": doc, "page": 1, "rect": moved, "ignore": [{"kind": "field", "name": "two", "widget": 3}]}));
    assert!(matches!(missing, Err(ToolError::Failed(_))), "{missing:?}");
}

/// A resize by the right edge lands that edge on the added item's right edge and leaves the left
/// edge where it was; a resize naming two edges across x is refused.
#[test]
fn a_resize_moves_only_the_dragged_edge() {
    let (mut a, doc) = setup("resize", [24.0, 120.0, 96.0, 140.0]);
    let added = object(&mut a, doc, "added");
    let paragraph = json!({"kind": "text", "index": 1});
    let moved = [10.0, added[1], added[2] + 1.5, added[3]];
    let s = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": moved, "resize": ["right"], "ignore": [paragraph]}));
    let landed = rect(&s["rect"]);
    assert_eq!(landed[0], 10.0, "the left edge stays: {s}");
    assert!((landed[2] - added[2]).abs() <= 0.02, "the right edge lands on the label's: {s}");
    assert!(s["guides"].as_array().unwrap().iter().all(|g| g["edge"] == "right"), "{s}");
    let both = a.call("guides_snap", &json!({"doc": doc, "page": 1, "rect": moved, "resize": ["left", "right"]}));
    assert!(matches!(both, Err(ToolError::InvalidArgs(_))), "{both:?}");
}

/// On a page turned a quarter, boxes snap as the page is shown: to an object where object_list
/// now shows it, and to the shown page's right edge, which is the page's height.
#[test]
fn a_rotated_page_snaps_as_it_is_shown() {
    let (mut a, doc) = setup("rotated", [24.0, 120.0, 96.0, 140.0]);
    let upright = object(&mut a, doc, "added");
    ok(&mut a, "page_rotate", json!({"doc": doc, "pages": [1], "degrees": 90}));
    let turned = object(&mut a, doc, "added");
    assert!((turned[2] - turned[0]) < (upright[2] - upright[0]), "the label stands on its side: {upright:?} -> {turned:?}");
    let paragraph = json!({"kind": "text", "index": 1});
    let moved = probe(turned, 2.0);
    let s = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": moved, "ignore": [paragraph]}));
    assert!((rect(&s["rect"])[0] - turned[0]).abs() <= 0.02, "{s}");
    assert!(left_guide_to(&s, &json!({"kind": "added", "index": 1})), "{s}");
    let only_page = json!([paragraph, {"kind": "added", "index": 1}]);
    let s = ok(&mut a, "guides_snap", json!({"doc": doc, "page": 1, "rect": [250, 10, 297, 20], "ignore": only_page}));
    assert_eq!(rect(&s["rect"])[2], 300.0, "{s}");
    assert!(
        s["guides"].as_array().unwrap().iter().any(|g| g["target"]["kind"] == "page" && g["edge"] == "right" && g["target_edge"] == "right"),
        "{s}"
    );
}
