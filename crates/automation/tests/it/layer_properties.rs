//! Layer properties and new layers through the tools: the changes are edits to the file, which a
//! save keeps and the layer list read on reopening agrees with.

use std::path::{Path, PathBuf};

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

/// One page with two layers, Walls and Doors, each drawing a square.
fn fixture() -> Vec<u8> {
    let content = b"/OC /W BDC 1 0 0 rg 10 10 30 30 re f EMC /OC /D BDC 0 0 1 rg 60 10 30 30 re f EMC";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R] /D << /Order [5 0 R 6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] /Contents 4 0 R /Resources << /Properties << /W 5 0 R /D 6 0 R >> >> >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
        b"<< /Type /OCG /Name (Walls) >>".to_vec(),
        b"<< /Type /OCG /Name (Doors) >>".to_vec(),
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

/// A folder of its own per test: the tests of this binary run at the same time.
fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-layer-properties-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("layers.pdf"), fixture()).unwrap();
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

fn read(a: &mut Automation, doc: u64, layer: &str) -> Value {
    ok(a, "layer_properties", json!({ "doc": doc, "layer": layer }))["layers"][0].clone()
}

#[test]
fn layer_properties_are_saved_and_the_reopened_layer_list_agrees() {
    let dir = workdir("save");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    let walls = read(&mut a, doc, "Walls");
    let doors = read(&mut a, doc, "Doors");

    let changed = ok(
        &mut a,
        "layer_properties",
        json!({ "doc": doc, "layer": "Walls", "name": "Outer walls", "visible": false, "locked": true, "print": "never" }),
    );
    assert_ne!(changed["layers"][0], walls, "the tool reports the changed properties");
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(true), "a property change is an edit to the file: {list}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));

    let mut b = auto(&dir);
    let saved = open(&mut b, "saved.pdf");
    let after = read(&mut b, saved, "Outer walls");
    assert_eq!(after, changed["layers"][0], "the saved file states what the tool reported");
    assert_ne!(after["visible"], walls["visible"]);
    assert_ne!(after["locked"], walls["locked"]);
    assert_ne!(after["print"], walls["print"]);
    assert_eq!(read(&mut b, saved, "Doors"), doors, "the other layer is unchanged");
    let info = ok(&mut b, "doc_info", json!({ "doc": saved }));
    let listed = info["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Outer walls").cloned().unwrap();
    assert_eq!(listed["initial"], after["visible"], "the layer list opens the layer as its default state says: {info}");
}

#[test]
fn a_new_layer_is_listed_with_the_others() {
    let dir = workdir("add");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    let before = ok(&mut a, "doc_info", json!({ "doc": doc }))["layers"].as_array().unwrap().len();
    ok(&mut a, "layer_add", json!({ "doc": doc, "name": "Notes", "visible": false }));
    let layers = ok(&mut a, "doc_info", json!({ "doc": doc }))["layers"].clone();
    let names: Vec<&str> = layers.as_array().unwrap().iter().filter_map(|l| l["name"].as_str()).collect();
    assert!(names.len() > before && ["Walls", "Doors", "Notes"].iter().all(|n| names.contains(n)), "{layers}");
    assert_eq!(read(&mut a, doc, "Notes")["visible"], json!(false));
}

#[test]
fn layer_property_arguments_are_checked() {
    let dir = workdir("args");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    for (tool, args, what) in [
        ("layer_properties", json!({ "doc": doc, "layer": "Roof", "locked": true }), "an unknown layer"),
        ("layer_properties", json!({ "doc": doc, "layer": "Walls", "print": "sometimes" }), "an unknown print state"),
        ("layer_add", json!({ "doc": doc }), "a new layer without a name"),
    ] {
        assert!(matches!(a.call(tool, &args), Err(ToolError::InvalidArgs(_))), "{what} must be refused");
    }
    for (tool, args, what) in [
        ("layer_properties", json!({ "doc": doc, "layer": "Walls", "name": "" }), "an empty name"),
        ("layer_add", json!({ "doc": doc, "name": "" }), "a new layer with an empty name"),
    ] {
        assert!(a.call(tool, &args).is_err(), "{what} must be refused");
    }
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(false), "refused changes leave the document clean: {list}");
}

#[test]
fn undo_puts_a_layer_back_as_it_was() {
    let dir = workdir("undo");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    let walls = read(&mut a, doc, "Walls");
    ok(&mut a, "layer_properties", json!({ "doc": doc, "layer": "Walls", "visible": false, "print": "never" }));
    assert_ne!(read(&mut a, doc, "Walls"), walls);
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(read(&mut a, doc, "Walls"), walls, "undo restores every property");
}

/// A file whose `/Order` lists `n` layers and nothing else.
fn crowded(n: usize) -> Vec<u8> {
    let list: String = (0..n).map(|i| format!("{} 0 R ", i + 4)).collect();
    let mut objs: Vec<Vec<u8>> = vec![
        format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{list}] /D << /Order [{list}] >> >> >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 50] >>".to_vec(),
    ];
    objs.extend((0..n).map(|i| format!("<< /Type /OCG /Name (L{i}) >>").into_bytes()));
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

#[test]
fn a_layer_past_the_rows_the_panel_lists_is_refused_through_the_tool() {
    let dir = workdir("rows");
    std::fs::write(dir.join("crowded.pdf"), crowded(4095)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "crowded.pdf");
    ok(&mut a, "layer_add", json!({ "doc": doc, "name": "last" }));
    let err = a.call("layer_add", &json!({ "doc": doc, "name": "one too many" })).unwrap_err();
    assert!(err.to_string().contains("4096"), "the refusal names the limit: {err}");
    let layers = ok(&mut a, "doc_info", json!({ "doc": doc }))["layers"].as_array().unwrap().len();
    assert_eq!(layers, 4096, "the refused layer was not added");
}
