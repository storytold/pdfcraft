//! `doc_print` with `layout: "booklet"` rejects unrecognized `binding` values instead of silently
//! falling back to left binding.

use pdfcraft_automation::{Automation, Content, ToolError};
use pdfcraft_engine::Session;
use serde_json::{Value, json};

fn tool(a: &mut Automation, name: &str, args: Value) -> Value {
    match a.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

#[test]
fn doc_print_rejects_unknown_booklet_binding_and_accepts_left_right_or_omitted() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = Session::new().create_blank(300.0, 400.0, 4).unwrap();
    std::fs::write(dir.path().join("a.pdf"), bytes.as_slice()).unwrap();

    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let doc = tool(&mut auto, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();

    for invalid in ["top", "Right", ""] {
        let reply = auto.call("doc_print", &json!({ "doc": doc, "layout": "booklet", "binding": invalid, "path": "rejected.pdf" }));
        match reply {
            Err(ToolError::InvalidArgs(message)) => {
                assert!(message.contains("binding"), "invalid binding {invalid:?}: {message}");
            }
            other => panic!("expected InvalidArgs for binding {invalid:?}, got {other:?}"),
        }
    }
    assert!(!dir.path().join("rejected.pdf").exists(), "rejected calls must not write an output file");

    for (file, args) in [
        ("default.pdf", json!({ "doc": doc, "layout": "booklet", "path": "default.pdf" })),
        ("left.pdf", json!({ "doc": doc, "layout": "booklet", "binding": "left", "path": "left.pdf" })),
        ("right.pdf", json!({ "doc": doc, "layout": "booklet", "binding": "right", "path": "right.pdf" })),
    ] {
        let printed = tool(&mut auto, "doc_print", args);
        assert_eq!(printed["sheets"].as_u64(), Some(2), "{file}: {printed}");
        assert!(dir.path().join(file).exists(), "{file} should be written");
    }
}
