//! `doc_save` with `linearize`: a Fast Web View file, end to end through the tool.

use std::path::{Path, PathBuf};

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

/// `n` pages of 200 × 300 pt, page i saying "Page i".
fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    pdf_of(&objs)
}

/// A one-page file with a signed signature field.
fn signed() -> Vec<u8> {
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Annots [4 0 R] >>".into(),
        "<< /Type /Annot /Subtype /Widget /FT /Sig /T (Sig1) /V 5 0 R /Rect [20 20 180 60] /P 3 0 R >>".into(),
        "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 1 2 1] /Contents <00> >>".into(),
    ])
}

fn pdf_of(objs: &[String]) -> Vec<u8> {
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
    out
}

/// What a linearized file declares as its length in its first object (ISO 32000-2 F.3.3).
fn declared_length(bytes: &[u8]) -> Option<usize> {
    let head = &bytes[..bytes.len().min(1024)];
    let at = head.windows(11).position(|w| w == b"/Linearized")?;
    let rest = &head[at..];
    let l = rest.windows(3).position(|w| w == b"/L ")?;
    let digits: Vec<u8> = rest[l + 3..].iter().copied().skip_while(|b| *b == b' ').take_while(u8::is_ascii_digit).collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

fn is_linearized(bytes: &[u8]) -> bool {
    declared_length(bytes) == Some(bytes.len())
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-linearized-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap()
}

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, ToolError> {
    a.call(tool, &args).map(|mut c| match c.remove(0) {
        Content::Json(v) => v,
        other => panic!("{tool}: expected JSON, got {other:?}"),
    })
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    call(a, tool, args.clone()).unwrap_or_else(|e| panic!("{tool} {args}: {e}"))
}

fn open(a: &mut Automation, path: &str) -> u64 {
    ok(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap()
}

fn texts(a: &mut Automation, doc: u64) -> Vec<String> {
    ok(a, "text_extract", json!({ "doc": doc }))["pages"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap().trim().to_string()).collect()
}

#[test]
fn saving_with_linearize_writes_a_fast_web_view_file_that_reopens_the_same() {
    let dir = workdir("save-as");
    std::fs::write(dir.join("in.pdf"), fixture(3)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "in.pdf");
    let before = texts(&mut a, doc);
    let out = ok(&mut a, "doc_save", json!({ "doc": doc, "path": "fast.pdf", "linearize": true }));
    assert_eq!(out["linearized"], json!(true));
    assert_eq!(out["incremental"], json!(false));
    let written = std::fs::read(dir.join("fast.pdf")).unwrap();
    assert!(is_linearized(&written), "declared length {:?}, file length {}", declared_length(&written), written.len());
    assert_eq!(out["bytes"], json!(written.len()));
    let again = open(&mut a, "fast.pdf");
    assert_eq!(texts(&mut a, again), before);
    assert_eq!(before, ["Page 1", "Page 2", "Page 3"]);
}

#[test]
fn saving_without_linearize_is_not_linearized_and_does_not_say_so() {
    let dir = workdir("plain");
    std::fs::write(dir.join("in.pdf"), fixture(2)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "in.pdf");
    let out = ok(&mut a, "doc_save", json!({ "doc": doc, "path": "plain.pdf" }));
    assert!(out.get("linearized").is_none(), "{out}");
    assert!(!is_linearized(&std::fs::read(dir.join("plain.pdf")).unwrap()));
}

#[test]
fn a_one_page_file_and_an_in_place_save_both_linearize() {
    let dir = workdir("one-page");
    std::fs::write(dir.join("one.pdf"), fixture(1)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "one.pdf");
    let out = ok(&mut a, "doc_save", json!({ "doc": doc, "linearize": true }));
    assert_eq!(out["incremental"], json!(false), "in place, but a full rewrite");
    let written = std::fs::read(dir.join("one.pdf")).unwrap();
    assert!(is_linearized(&written));
    let again = open(&mut a, "one.pdf");
    assert_eq!(texts(&mut a, again), ["Page 1"]);
}

#[test]
fn unsaved_edits_are_in_the_linearized_file() {
    let dir = workdir("edits");
    std::fs::write(dir.join("in.pdf"), fixture(3)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "in.pdf");
    ok(&mut a, "page_delete", json!({ "doc": doc, "pages": [2] }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "fast.pdf", "linearize": true }));
    let written = std::fs::read(dir.join("fast.pdf")).unwrap();
    assert!(is_linearized(&written));
    let again = open(&mut a, "fast.pdf");
    assert_eq!(texts(&mut a, again), ["Page 1", "Page 3"]);
}

#[test]
fn a_later_save_in_place_appends_and_the_file_no_longer_claims_to_be_linearized() {
    let dir = workdir("append");
    std::fs::write(dir.join("in.pdf"), fixture(3)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "in.pdf");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "fast.pdf", "linearize": true }));
    let linear = std::fs::read(dir.join("fast.pdf")).unwrap();
    assert!(is_linearized(&linear));
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Edited" }));
    let out = ok(&mut a, "doc_save", json!({ "doc": doc }));
    assert_eq!(out["incremental"], json!(true));
    assert!(out.get("linearized").is_none(), "{out}");
    let updated = std::fs::read(dir.join("fast.pdf")).unwrap();
    assert!(updated.starts_with(&linear) && updated.len() > linear.len());
    assert!(!is_linearized(&updated), "the first object names a length the file no longer has");
    let again = open(&mut a, "fast.pdf");
    assert_eq!(texts(&mut a, again), ["Page 1", "Page 2", "Page 3"]);
    // Linearizing again restores it.
    ok(&mut a, "doc_save", json!({ "doc": doc, "linearize": true }));
    assert!(is_linearized(&std::fs::read(dir.join("fast.pdf")).unwrap()));
}

#[test]
fn linearize_cannot_be_an_incremental_update() {
    let dir = workdir("conflict");
    std::fs::write(dir.join("in.pdf"), fixture(1)).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "in.pdf");
    let err = call(&mut a, "doc_save", json!({ "doc": doc, "path": "x.pdf", "linearize": true, "full": false })).unwrap_err();
    assert!(err.to_string().contains("full rewrite"), "{err}");
    assert!(!dir.join("x.pdf").exists());
}

#[test]
fn a_document_the_writer_refuses_leaves_the_file_and_the_edit() {
    let dir = workdir("refused");
    // The same page listed twice: the linearized writer refuses it.
    let twice = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 3 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] >>".into(),
    ]);
    std::fs::write(dir.join("twice.pdf"), &twice).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "twice.pdf");
    assert!(call(&mut a, "doc_save", json!({ "doc": doc, "path": "fast.pdf", "linearize": true })).is_err());
    assert!(!dir.join("fast.pdf").exists());
    assert_eq!(std::fs::read(dir.join("twice.pdf")).unwrap(), twice);
}

#[test]
fn a_signed_document_is_refused_and_nothing_is_written() {
    let dir = workdir("signed");
    std::fs::write(dir.join("signed.pdf"), signed()).unwrap();
    let mut a = auto(&dir);
    let doc = open(&mut a, "signed.pdf");
    assert!(call(&mut a, "doc_save", json!({ "doc": doc, "path": "fast.pdf", "linearize": true })).is_err());
    assert!(!dir.join("fast.pdf").exists());
    assert!(call(&mut a, "doc_save", json!({ "doc": doc, "linearize": true })).is_err(), "not in place either");
    assert_eq!(std::fs::read(dir.join("signed.pdf")).unwrap(), signed(), "the signed file is as it was");
}
