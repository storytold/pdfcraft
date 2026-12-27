//! Exercise actual CLI processes, not just the shared session API.
use pdfcraft_cos::{Document, Object};
use serde_json::json;
use std::process::Command;
use std::sync::Arc;

#[test]
fn redaction_cli_round_trip() {
    let root = std::env::temp_dir().join(format!("bdf-cli-redact-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let cli = env!("CARGO_BIN_EXE_bdf-cli");
    let run = |steps: serde_json::Value| {
        let script = root.join("steps.json");
        std::fs::write(&script, steps.to_string()).unwrap();
        Command::new(cli).arg("run").arg("--script").arg(script).arg("--root").arg(&root).output().unwrap()
    };
    std::fs::write(root.join("input.txt"), "FIELD0047\nPublic line").unwrap();
    let create = run(json!([
        {"tool":"doc_create","args":{"from":"text","path":"input.txt"}},
        {"tool":"doc_save","args":{"doc":1,"path":"source.pdf"}}
    ]));
    assert!(create.status.success(), "{}", String::from_utf8_lossy(&create.stderr));
    let original = std::fs::read(root.join("source.pdf")).unwrap();
    let out = run(json!([
        {"tool":"doc_open","args":{"path":"source.pdf"}},
        {"tool":"redact_mark","args":{"doc":1,"find":"FIELD0047"}},
        {"tool":"redact_apply","args":{"doc":1}},
        {"tool":"doc_save","args":{"doc":1,"path":"clean.pdf","full":false}}
    ]));
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let path = root.join("clean.pdf");
    let text = Command::new(cli).arg("text").arg(&path).output().unwrap();
    assert!(text.status.success());
    assert_eq!(String::from_utf8(text.stdout).unwrap().trim(), "Public line");
    let bytes = std::fs::read(path).unwrap();
    assert!(!bytes.windows(9).any(|v| v == b"FIELD0047"));
    let saved = Document::open(Arc::new(bytes)).unwrap();
    assert_eq!(saved.revisions().len(), 1);
    for (_, o) in saved.scan_objects_checked() {
        if let Object::Stream(s) = &*o.unwrap() {
            assert!(!s.decoded().unwrap().windows(9).any(|v| v == b"FIELD0047"));
        }
    }
    let refused = run(json!([
        {"tool":"doc_open","args":{"path":"source.pdf"}},
        {"tool":"redact_mark","args":{"doc":1,"find":"FIELD0047"}},
        {"tool":"redact_mark","args":{"doc":1,"page":1,"rect":[10000,10000,10020,10020]}},
        {"tool":"redact_apply","args":{"doc":1}},
        {"tool":"doc_save","args":{"doc":1}}
    ]));
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("step 4 (redact_apply)"), "{error}");
    assert_eq!(std::fs::read(root.join("source.pdf")).unwrap(), original);
    eprintln!("CLI test directory: {}", root.display());
}
