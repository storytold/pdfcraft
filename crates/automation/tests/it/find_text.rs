//! `text_find` on a ligature glyph named in the encoding and on a word divided by a hyphen at a
//! line end, and `redact_mark` on a name written with either apostrophe.

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

/// A fresh directory for one test.
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-find-text-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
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

/// One page: `of<fi>ce` in a Helvetica whose code 128 is named `/fi`, and `exam-` at the end of
/// one line with `ple` starting the next.
fn find_pdf() -> Vec<u8> {
    page_pdf("BT /F2 14 Tf 90 700 Td (of\\200ce) Tj ET\nBT /F1 14 Tf 90 650 Td (exam-) Tj 0 -16 Td (ple) Tj ET\n")
}

/// One page drawing `body`, with `/F1` a WinAnsi Helvetica and `/F2` the same with `/fi` at 128.
fn page_pdf(body: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [128 /fi] >> >>"
            .to_string(),
    ];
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

/// "office" finds the ligature, and "example" both halves of the divided word, highlighted line by
/// line; the hyphenated form is still found as written.
#[test]
fn text_find_matches_ligatures_and_words_divided_at_a_line_end() {
    let dir = tmp("forms");
    std::fs::write(dir.join("find.pdf"), find_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "find.pdf" }))["doc"].as_u64().unwrap();
    let find = |a: &mut Automation, q: &str| ok(a, "text_find", json!({ "doc": doc, "query": q }));

    let office = find(&mut a, "office");
    assert_eq!(office["count"], 1, "{office}");
    let rects = office["matches"][0]["rects"].as_array().unwrap();
    assert_eq!(rects.len(), 1);
    assert!((rects[0][0].as_f64().unwrap() - 90.0).abs() < 0.5, "from the left edge of the o: {rects:?}");

    let example = find(&mut a, "example");
    assert_eq!(example["count"], 1, "{example}");
    assert_eq!(example["matches"][0]["text"], "exam-\nple");
    let rects = example["matches"][0]["rects"].as_array().unwrap();
    assert_eq!(rects.len(), 2, "one highlight on each line: {rects:?}");
    let top = |k: usize| rects[k][1].as_f64().unwrap();
    assert!(top(1) > top(0) + 10.0, "the second on the next line down: {rects:?}");

    for q in ["exam-ple", "Exam- ple", "exam-"] {
        assert_eq!(find(&mut a, q)["count"], 1, "{q}");
    }
    assert_eq!(find(&mut a, "examples")["count"], 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A name typed with the keyboard's apostrophe is marked wherever the page has it, also where a
/// word processor wrote U+2019 (WinAnsi 0x92): a mark missed there would leave the name readable
/// in a document that had some of its marks applied.
#[test]
fn a_name_is_redacted_with_either_apostrophe() {
    let dir = tmp("apostrophe");
    let body = "BT /F1 14 Tf 90 700 Td (Paid to d\\222Artagnan) Tj 0 -40 Td (Signed by d'Artagnan) Tj ET\n";
    std::fs::write(dir.join("name.pdf"), page_pdf(body)).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "name.pdf" }))["doc"].as_u64().unwrap();
    let marks = ok(&mut a, "redact_mark", json!({ "doc": doc, "words": ["d'Artagnan"] }));
    assert_eq!(marks["marked"], 2, "{marks}");
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = ok(&mut a, "text_extract", json!({ "doc": doc }))["pages"][0]["text"].as_str().unwrap().to_owned();
    assert!(!text.contains("Artagnan"), "{text}");
    assert!(text.contains("Paid to") && text.contains("Signed by"), "the rest stays: {text}");
    let _ = std::fs::remove_dir_all(&dir);
}
