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

/// A tree that holds two files under one key gets the older duplicate renamed on write; the
/// report names the file that was added, not that rename.
#[test]
fn a_pasted_or_added_file_is_named_even_when_older_attachments_share_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let session = pdfcraft_engine::Session::new();
    let file = |n: u32, body: &str| {
        format!(
            "{n} 0 obj << /Type /Filespec /F (a.txt) /UF (a.txt) /EF << /F {} 0 R >> >> endobj\n{} 0 obj << /Type /EmbeddedFile /Length 2 >> stream\n{body}\nendstream endobj\n",
            n + 2,
            n + 2
        )
    };
    let twin = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(a.txt) 5 0 R (a.txt) 6 0 R] >> >> >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >> endobj\n{}{}trailer << /Root 1 0 R >>\n%%EOF",
        file(5, "hi"),
        file(6, "yo")
    );
    std::fs::write(dir.path().join("twin.pdf"), twin).unwrap();
    std::fs::write(dir.path().join("b.pdf"), session.create_blank(300.0, 400.0, 1).unwrap().as_slice()).unwrap();
    std::fs::write(dir.path().join("z.txt"), b"zed").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let twin = tool(&mut auto, "doc_open", json!({ "path": "twin.pdf" }))["doc"].as_u64().unwrap();
    let b = tool(&mut auto, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    tool(&mut auto, "attachment_add", json!({ "doc": b, "path": "z.txt" }));
    let pasted = tool(&mut auto, "attachment_copy", json!({ "doc": twin, "from": b, "name": "z.txt" }));
    assert_eq!(pasted["name"], "z.txt");
    let added = tool(&mut auto, "attachment_add", json!({ "doc": twin, "path": "z.txt" }));
    assert_eq!(added["name"], "z.txt (2)");
    assert_eq!(held(&mut auto, twin), 4);
}
