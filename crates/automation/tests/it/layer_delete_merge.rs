//! Deleting and merging layers through the tools: the saved file loses the layers, keeps or
//! drops what they drew, and undo brings them back.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_automation::{Automation, Content};
use pdfcraft_cos::{Document, Object};
use serde_json::{Value, json};

/// One page with layers Walls and Doors, each drawing a square.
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

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-layer-delete-{}-{name}", std::process::id()));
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

fn layer_names(a: &mut Automation, doc: u64) -> Vec<String> {
    let info = ok(a, "doc_info", json!({ "doc": doc }));
    info["layers"].as_array().unwrap().iter().filter_map(|l| l["name"].as_str().map(str::to_string)).collect()
}

/// The first page's content, whitespace squeezed, read back from the saved file.
fn saved_content(dir: &Path, name: &str) -> String {
    let doc = Document::open(Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
    let page = pdfcraft_model::pages(&doc).remove(0);
    let contents = doc.resolve(page.dict.get(b"Contents").unwrap());
    let stream = match &*contents {
        Object::Stream(s) => s.clone(),
        _ => panic!("one content stream"),
    };
    let text = String::from_utf8(stream.decoded().unwrap().to_vec()).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn deleting_a_layer_keeps_or_removes_what_it_drew() {
    let dir = workdir("delete");
    let mut a = auto(&dir);
    let kept = open(&mut a, "layers.pdf");
    ok(&mut a, "layer_delete", json!({ "doc": kept, "layer": "Walls" }));
    assert_eq!(layer_names(&mut a, kept), vec!["Doors"]);
    ok(&mut a, "doc_save", json!({ "doc": kept, "path": "kept.pdf" }));
    let c = saved_content(&dir, "kept.pdf");
    assert!(!c.contains("/W") && c.contains("10 10 30 30 re f") && c.contains("/D BDC"), "{c}");

    let removed = open(&mut a, "layers.pdf");
    ok(&mut a, "layer_delete", json!({ "doc": removed, "layer": "Walls", "content": "remove" }));
    ok(&mut a, "doc_save", json!({ "doc": removed, "path": "removed.pdf" }));
    let c = saved_content(&dir, "removed.pdf");
    assert!(c.contains("10 10 30 30 re n") && c.contains("60 10 30 30 re f"), "{c}");

    ok(&mut a, "edit_undo", json!({ "doc": removed }));
    assert_eq!(layer_names(&mut a, removed).len(), 2, "undo brings the layer back");
}

#[test]
fn merging_layers_leaves_one_and_content_follows_it() {
    let dir = workdir("merge");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    ok(&mut a, "layer_merge", json!({ "doc": doc, "layer": "Doors", "into": "Walls" }));
    assert_eq!(layer_names(&mut a, doc), vec!["Walls"]);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "merged.pdf" }));
    let saved = Document::open(Arc::new(std::fs::read(dir.join("merged.pdf")).unwrap())).unwrap();
    let page = pdfcraft_model::pages(&saved).remove(0);
    let res = saved.resolve(page.dict.get(b"Resources").unwrap()).as_dict().cloned().unwrap();
    let props = saved.resolve(res.get(b"Properties").unwrap()).as_dict().cloned().unwrap();
    assert_eq!(props.get(b"D").and_then(Object::as_ref), props.get(b"W").and_then(Object::as_ref), "both names now bind the one layer");
}

#[test]
fn delete_and_merge_arguments_are_checked() {
    let dir = workdir("args");
    let mut a = auto(&dir);
    let doc = open(&mut a, "layers.pdf");
    for (tool, args, what) in [
        ("layer_delete", json!({ "doc": doc, "layer": "Roof" }), "an unknown layer"),
        ("layer_delete", json!({ "doc": doc, "layer": "Walls", "content": "burn" }), "an unknown content policy"),
        ("layer_merge", json!({ "doc": doc, "layer": "Doors" }), "a merge with no layer to merge into"),
        ("layer_merge", json!({ "doc": doc, "layer": "Doors", "into": "Doors" }), "a layer merged into itself"),
    ] {
        assert!(a.call(tool, &args).is_err(), "{what} must be refused");
    }
    assert_eq!(layer_names(&mut a, doc).len(), 2);
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(false), "{list}");
}

#[test]
fn delete_and_merge_advertise_that_they_are_destructive() {
    let tools = pdfcraft_automation::tools();
    for name in ["layer_delete", "layer_merge"] {
        let tool = tools.iter().find(|t| t.name == name).unwrap();
        assert!(tool.destructive && !tool.read_only, "{name} removes layers");
    }
}
