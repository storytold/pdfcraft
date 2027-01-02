//! A comment shape smaller than a point can be drawn and resized through the tools, as it can
//! at 1600% zoom or more; a box that rounds to nothing in the file is still refused.

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

fn workdir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-small-shapes-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let objs =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>"];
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
    std::fs::write(dir.join("a.pdf"), out).unwrap();
    dir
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

fn span(rect: &Value) -> (f64, f64) {
    let r: Vec<f64> = rect.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    (r[2] - r[0], r[3] - r[1])
}

#[test]
fn a_shape_under_a_point_is_drawn_resized_and_saved_and_a_box_of_nothing_is_refused() {
    let dir = workdir("tiny");
    let mut a = Automation::new().with_root(&dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (kind, rect) in
        [("rectangle", [100.0, 100.0, 100.02, 100.02]), ("oval", [100.0, 200.0, 100.02, 200.02]), ("textbox", [100.0, 300.0, 100.02, 300.02])]
    {
        let mut args = json!({ "doc": doc, "page": 1, "type": kind, "rect": rect, "contents": "x", "author": "Ada", "width": 2 });
        if kind == "textbox" {
            args["font_size"] = json!(12);
        }
        let id = ok(&mut a, "comment_add", args)["comment"]["id"].as_str().unwrap().to_string();
        let edited = [rect[0], rect[1], rect[0] + 0.05, rect[1] + 0.05];
        ok(&mut a, "comment_edit", json!({ "doc": doc, "id": id, "rect": edited }));
    }
    let nothing = json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [100.0, 100.0, 100.0004, 100.0004], "author": "Ada" });
    assert!(a.call("comment_add", &nothing).is_err(), "a box that rounds to nothing is refused");

    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "out.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let comments = list["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 3, "{list}");
    for c in comments {
        let (w, h) = span(&c["rect"]);
        assert!(w > 0.0 && h > 0.0 && w < 1.0 && h < 1.0, "kept under a point: {c}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Adds two callouts to `doc`, one 0.5 and one 0.02 point across.
fn add_two_tiny_callouts(a: &mut Automation, doc: u64) {
    for (i, side) in [0.5, 0.02].into_iter().enumerate() {
        let y = 100.0 + 100.0 * i as f64;
        let args = json!({ "doc": doc, "page": 1, "type": "callout", "rect": [200.0, y, 200.0 + side, y + side], "to": [100.0, y], "contents": "x", "author": "Ada" });
        ok(a, "comment_add", args);
    }
}

/// Both callouts list a text box; those from `small` on are still under a point (an edit to
/// the text may grow the box of the one it changed).
fn assert_text_boxes_kept(list: &Value, small: usize) {
    let comments = list["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2, "{list}");
    for (i, c) in comments.iter().enumerate() {
        assert!(!c["text_box"].is_null(), "a callout under a point lists its text box: {c}");
        let (w, h) = span(&c["text_box"]);
        assert!(w > 0.0 && h > 0.0, "{c}");
        assert!(i < small || (w < 1.0 && h < 1.0), "{c}");
    }
}

/// A copy of `a.pdf` holding the two callouts, opened afresh: its comments are read from the file.
fn reopened_with_tiny_callouts(a: &mut Automation, name: &str) -> u64 {
    let doc = ok(a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    add_two_tiny_callouts(a, doc);
    ok(a, "doc_save", json!({ "doc": doc, "path": name }));
    ok(a, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap()
}

#[test]
fn comment_list_gives_a_callout_under_a_point_its_text_box() {
    let dir = workdir("callout-list");
    let mut a = Automation::new().with_root(&dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = reopened_with_tiny_callouts(&mut a, "out.pdf");
    assert_text_boxes_kept(&ok(&mut a, "comment_list", json!({ "doc": doc })), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_callout_under_a_point_keeps_its_text_box_through_an_edit_and_another_save() {
    let dir = workdir("callout-edit");
    let mut a = Automation::new().with_root(&dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = reopened_with_tiny_callouts(&mut a, "out.pdf");
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": 0, "contents": "y" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "again.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "again.pdf" }))["doc"].as_u64().unwrap();
    assert_text_boxes_kept(&ok(&mut a, "comment_list", json!({ "doc": doc })), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tiny_shapes_flatten_and_render_without_error() {
    let dir = workdir("flatten");
    let mut a = Automation::new().with_root(&dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (i, kind) in ["rectangle", "oval", "textbox"].into_iter().enumerate() {
        let y = 100.0 + 100.0 * i as f64;
        let mut args =
            json!({ "doc": doc, "page": 1, "type": kind, "rect": [100.0, y, 100.02, y + 0.02], "contents": "x", "author": "Ada", "width": 2 });
        if kind == "textbox" {
            args["font_size"] = json!(12);
        }
        ok(&mut a, "comment_add", args);
    }
    ok(&mut a, "doc_flatten", json!({ "doc": doc }));
    let png = a.call("page_render", &json!({ "doc": doc, "page": 1 })).expect("renders after flattening");
    assert!(matches!(png.first(), Some(Content::Png { .. })), "a picture: {png:?}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "flat.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "flat.pdf" }))["doc"].as_u64().unwrap();
    assert!(ok(&mut a, "comment_list", json!({ "doc": doc }))["comments"].as_array().unwrap().is_empty(), "flattened comments are gone");
    a.call("page_render", &json!({ "doc": doc, "page": 1 })).expect("the saved file renders");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A callout the writer accepts near the smallest span still lists its text box once saved and
/// reopened, whatever `f32` does to its numbers.
#[test]
fn a_callout_near_the_smallest_span_keeps_its_text_box_after_a_reopen() {
    let dir = workdir("callout-edge");
    let mut a = Automation::new().with_root(&dir).unwrap().with_clock(|| 1_700_000_000);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let mut added = 0;
    for i in 0..24 {
        let side = 0.001 + 0.000001 * f64::from(i) * 4.0;
        let (x, y) = (100.3 + 0.7 * f64::from(i), 100.0 + 20.0 * f64::from(i));
        let args = json!({ "doc": doc, "page": 1, "type": "callout", "rect": [x, y, x + side, y + side], "to": [x - 20.0, y - 20.0], "contents": "x", "author": "Ada" });
        if a.call("comment_add", &args).is_ok() {
            added += 1;
        }
    }
    assert!(added >= 12, "most are accepted: {added}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "edge.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "edge.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let comments = list["comments"].as_array().unwrap();
    assert_eq!(comments.len(), added, "{list}");
    for c in comments {
        assert!(!c["text_box"].is_null(), "an accepted callout lists its text box: {c}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
