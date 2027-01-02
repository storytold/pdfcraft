//! Folders and moving in the Layers panel through the tools: the changes are edits to the file,
//! which a save keeps and the rows read on reopening agree with.

use std::path::{Path, PathBuf};

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

/// One page with layers Walls, Doors and Roof.
fn fixture() -> Vec<u8> {
    fixture_with("[4 0 R 5 0 R 6 0 R]")
}

/// One page with layers Walls, Doors and Roof (and Floor when `order` names it), and this `/Order`.
fn fixture_with(order: &str) -> Vec<u8> {
    let listed = if order.contains("7 0 R") { "4 0 R 5 0 R 6 0 R 7 0 R" } else { "4 0 R 5 0 R 6 0 R" };
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{listed}] /D << /Order {order} /Locked [5 0 R] >> >> >>");
    let objs: Vec<Vec<u8>> = vec![
        catalog.into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] >>".to_vec(),
        b"<< /Type /OCG /Name (Walls) >>".to_vec(),
        b"<< /Type /OCG /Name (Doors) >>".to_vec(),
        b"<< /Type /OCG /Name (Roof) >>".to_vec(),
        b"<< /Type /OCG /Name (Floor) >>".to_vec(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-layer-order-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layers.pdf"), fixture()).unwrap();
    dir
}

fn workdir_with(name: &str, order: &str) -> PathBuf {
    let dir = workdir(name);
    std::fs::write(dir.join("layers.pdf"), fixture_with(order)).unwrap();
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

/// The panel rows as text: depth dashes then the folder label or layer name.
fn rows(a: &mut Automation, doc: u64) -> Vec<String> {
    let info = ok(a, "doc_info", json!({ "doc": doc }));
    let names: Vec<String> = info["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap_or("").to_string()).collect();
    info["layer_order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let dashes = "-".repeat(r["depth"].as_u64().unwrap() as usize);
            match r["label"].as_str() {
                Some(l) => format!("{dashes}[{l}]"),
                None => format!("{dashes}{}", names[r["layer"].as_u64().unwrap() as usize - 1]),
            }
        })
        .collect()
}

#[test]
fn folders_and_moves_are_saved_and_the_reopened_rows_agree() {
    let dir = workdir("save");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    assert_eq!(rows(&mut a, doc), ["Walls", "Doors", "Roof"]);
    ok(&mut a, "layer_folder", json!({ "doc": doc, "action": "add", "label": "Openings" }));
    ok(&mut a, "layer_move", json!({ "doc": doc, "row": 2, "into": 4 }));
    ok(&mut a, "layer_move", json!({ "doc": doc, "row": 2, "before": 1 }));
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(true), "{list}");
    let expected = rows(&mut a, doc);
    assert_eq!(expected, ["Roof", "Walls", "[Openings]", "-Doors"]);
    ok(&mut a, "layer_folder", json!({ "doc": doc, "action": "rename", "row": 3, "label": "Doors and windows" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));

    let mut b = auto(&dir);
    let saved = open(&mut b, "saved.pdf");
    assert_eq!(rows(&mut b, saved), ["Roof", "Walls", "[Doors and windows]", "-Doors"]);
    let locked = ok(&mut b, "layer_properties", json!({ "doc": saved, "layer": "Doors" }));
    assert_eq!(locked["layers"][0]["locked"], json!(true), "arranging leaves the lock as it was: {locked}");

    ok(&mut b, "layer_folder", json!({ "doc": saved, "action": "remove", "row": 3 }));
    assert_eq!(rows(&mut b, saved), ["Roof", "Walls", "Doors"]);
    ok(&mut b, "edit_undo", json!({ "doc": saved }));
    assert_eq!(rows(&mut b, saved), ["Roof", "Walls", "[Doors and windows]", "-Doors"], "undo is one step");
}

#[test]
fn a_move_that_changes_nothing_leaves_the_document_clean() {
    let dir = workdir("noop");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    ok(&mut a, "layer_move", json!({ "doc": doc, "row": 1, "before": 2 }));
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(false), "{list}");
    assert_eq!(rows(&mut a, doc), ["Walls", "Doors", "Roof"]);
}

#[test]
fn a_move_into_a_folder_that_reads_the_same_is_still_a_move() {
    let dir = workdir_with("joins", "[4 0 R [(F) 5 0 R] [6 0 R 7 0 R]]");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    let before = rows(&mut a, doc);
    assert_eq!(before, ["Walls", "[F]", "-Doors", "-Roof", "-Floor"]);
    ok(&mut a, "layer_move", json!({ "doc": doc, "row": 4, "into": 2 }));
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(true), "Roof joined the folder, so the file changed: {list}");
    assert_eq!(rows(&mut a, doc), before);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "joined.pdf" }));
    let members = folder_members(&dir.join("joined.pdf"), "F");
    assert!(members.contains(&(6, 0)), "Roof (6 0 R) is not in the stored /Order array of F: {members:?}");
    let unmoved = folder_members(&dir.join("layers.pdf"), "F");
    assert!(!unmoved.contains(&(6, 0)), "Roof was already in F before the move: {unmoved:?}");
}

/// The layers (object, generation) in the stored `/Order` array whose first element is the label `label`.
fn folder_members(path: &Path, label: &str) -> Vec<(u32, u16)> {
    use pdfcraft_cos::{Document, Object};
    fn find(doc: &Document, o: &Object, label: &str, depth: usize) -> Option<Vec<(u32, u16)>> {
        let o = doc.resolve(o);
        let items = o.as_array().filter(|_| depth < 16)?;
        if items.first().and_then(Object::as_string).is_some_and(|s| s.to_text() == label) {
            return Some(items.iter().filter_map(Object::as_ref).map(|r| (r.num, r.generation)).collect());
        }
        items.iter().find_map(|i| find(doc, i, label, depth + 1))
    }
    let doc = Document::open(std::sync::Arc::new(std::fs::read(path).unwrap())).unwrap();
    let catalog = doc.get(doc.root().unwrap());
    let ocp = doc.resolve(catalog.as_dict().unwrap().get(b"OCProperties").unwrap());
    let d = doc.resolve(ocp.as_dict().unwrap().get(b"D").unwrap());
    find(&doc, d.as_dict().unwrap().get(b"Order").unwrap(), label, 0).unwrap_or_default()
}

#[test]
fn layer_order_arguments_are_checked() {
    let dir = workdir("args");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    for (tool, args, what) in [
        ("layer_folder", json!({ "doc": doc, "action": "polish" }), "an unknown action"),
        ("layer_folder", json!({ "doc": doc, "action": "add" }), "a folder without a label"),
        ("layer_folder", json!({ "doc": doc, "action": "remove", "row": 0 }), "row 0"),
        ("layer_move", json!({ "doc": doc, "row": 1, "before": 2, "into": 3 }), "both before and into"),
    ] {
        assert!(matches!(a.call(tool, &args), Err(ToolError::InvalidArgs(_))), "{what} must be refused");
    }
    for (tool, args, what) in [
        ("layer_move", json!({ "doc": doc, "row": 9 }), "a row that isn't there"),
        ("layer_move", json!({ "doc": doc, "row": 1, "into": 2 }), "moving into a layer"),
        ("layer_folder", json!({ "doc": doc, "action": "rename", "row": 1, "label": "x" }), "renaming a layer"),
        ("layer_folder", json!({ "doc": doc, "action": "add", "label": "" }), "an empty label"),
    ] {
        assert!(a.call(tool, &args).is_err(), "{what} must be refused");
    }
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(false), "refused changes leave the document clean: {list}");
}
