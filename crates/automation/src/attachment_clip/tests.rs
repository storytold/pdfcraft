use super::*;
use crate::Content;

fn tool(auto: &mut Automation, name: &str, args: Value) -> Value {
    match auto.call(name, &args).unwrap().remove(0) {
        Content::Json(value) => value,
        other => panic!("expected JSON: {other:?}"),
    }
}

fn held(auto: &mut Automation, doc: u64) -> usize {
    tool(auto, "doc_info", json!({ "doc": doc }))["attachments"].as_array().map_or(0, Vec::len)
}

/// A cut whose paste worked but whose removal failed: the error names the pasted key and the
/// source, the target keeps the file and so does the source.
#[test]
fn a_cut_whose_removal_fails_after_the_paste_says_so_and_keeps_both_copies() {
    let dir = tempfile::tempdir().unwrap();
    let session = pdfcraft_engine::Session::new();
    for name in ["a.pdf", "b.pdf"] {
        std::fs::write(dir.path().join(name), session.create_blank(300.0, 400.0, 1).unwrap().as_slice()).unwrap();
    }
    std::fs::write(dir.path().join("note.txt"), b"bytes").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let a = tool(&mut auto, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let b = tool(&mut auto, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    tool(&mut auto, "attachment_add", json!({ "doc": a, "path": "note.txt" }));
    tool(&mut auto, "attachment_add", json!({ "doc": b, "path": "note.txt" }));

    let args = json!({ "doc": b, "from": a, "name": "note.txt", "cut": true });
    let refuse = |_: &mut pdfcraft_engine::Session, _: DocId, _: &str| Err(pdfcraft_engine::EditError::Invalid("refused for the test".into()));
    let why = auto.attachment_copy_with(&Args(&args), refuse).unwrap_err().to_string();
    assert!(why.contains("note.txt (2)") && why.contains(&format!("document {a}")) && why.contains("refused for the test"), "{why}");
    assert_eq!(held(&mut auto, b), 2, "the pasted copy stays in the target");
    assert_eq!(held(&mut auto, a), 1, "the source still holds the file");
}
