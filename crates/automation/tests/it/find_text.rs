//! `text_find` on a ligature glyph named in the encoding and on a word divided by a hyphen at a
//! line end.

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
    let body = "BT /F2 14 Tf 90 700 Td (of\\200ce) Tj ET\nBT /F1 14 Tf 90 650 Td (exam-) Tj 0 -16 Td (ple) Tj ET\n";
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

/// Two pages: "red apple green pear" on the first, "red apple" on the second.
fn two_page_pdf() -> Vec<u8> {
    let bodies = ["BT /F1 14 Tf 90 700 Td (red apple green pear) Tj ET\n", "BT /F1 14 Tf 90 700 Td (red apple) Tj ET\n"];
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_string(),
    ];
    objs.extend(bodies.iter().map(|body| format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len())));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string());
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

/// `match_mode` picks a phrase (the default), any word or all words; all words match only the page
/// that has every one of them, and an unknown mode names the ones there are.
#[test]
fn text_find_match_mode_phrase_any_word_all_words() {
    let dir = tmp("modes");
    std::fs::write(dir.join("two.pdf"), two_page_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "two.pdf" }))["doc"].as_u64().unwrap();
    let pages = |found: &Value| found["matches"].as_array().unwrap().iter().map(|m| m["page"].as_u64().unwrap()).collect::<Vec<_>>();
    let texts = |found: &Value| found["matches"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let find = |a: &mut Automation, q: &str, mode: Option<&str>| {
        let mut args = json!({ "doc": doc, "query": q });
        if let Some(mode) = mode {
            args["match_mode"] = json!(mode);
        }
        ok(a, "text_find", args)
    };

    let default = find(&mut a, "red apple", None);
    assert_eq!(pages(&default), vec![1, 2], "{default}");
    let phrase = find(&mut a, "red apple", Some("phrase"));
    assert_eq!(texts(&phrase), texts(&default));
    assert_eq!(find(&mut a, "apple pear", None)["count"], 0, "the phrase needs the words together");

    let any = find(&mut a, "pear apple", Some("any_word"));
    assert_eq!(pages(&any), vec![1, 1, 2], "{any}");
    assert_eq!(texts(&any), ["apple", "pear", "apple"]);

    let all = find(&mut a, "apple pear", Some("all_words"));
    assert_eq!(pages(&all), vec![1, 1], "only page 1 has both words: {all}");
    assert_eq!(texts(&all), ["apple", "pear"]);
    assert_eq!(find(&mut a, "apple kiwi", Some("all_words"))["count"], 0);
    assert_eq!(find(&mut a, "apple kiwi", Some("any_word"))["count"], 2);
    assert_eq!(pages(&find(&mut a, "apple", Some("all_words"))), vec![1, 2], "one word reads as a phrase");

    let message = |a: &mut Automation, args: Value| a.call("text_find", &args).expect_err("rejected").to_string();
    let bad = message(&mut a, json!({ "doc": doc, "query": "apple pear", "match_mode": "fuzzy" }));
    for allowed in ["phrase", "any_word", "all_words"] {
        assert!(bad.contains(allowed), "{bad}");
    }
    let long = vec!["a"; 100].join(" ");
    let bad = message(&mut a, json!({ "doc": doc, "query": long, "match_mode": "any_word" }));
    assert!(bad.contains("words"), "{bad}");
    assert_eq!(find(&mut a, &long, None)["count"], 0, "a phrase has no word cap");
    let _ = std::fs::remove_dir_all(&dir);
}

/// One page: `\u{FB03} f`, a ligature glyph whose two letters "f" match one glyph range twice,
/// then a lone "f".
fn ligature_pdf() -> Vec<u8> {
    let body = "BT /F2 14 Tf 90 700 Td (\\200 f) Tj ET\n";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F2 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [128 /ffi] >> >>"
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

/// A glyph that matches a word twice (the ligature's two "f") is one match: it must not use up
/// the limit, so with two distinct matches and a limit of one the result says there is more.
#[test]
fn text_find_word_modes_limit_counts_distinct_matches() {
    let dir = tmp("distinct");
    std::fs::write(dir.join("lig.pdf"), ligature_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "lig.pdf" }))["doc"].as_u64().unwrap();
    for mode in ["any_word", "all_words"] {
        let query = if mode == "any_word" { "f z" } else { "f ffi" };
        let find = |a: &mut Automation, limit: u64| ok(a, "text_find", json!({ "doc": doc, "query": query, "match_mode": mode, "limit": limit }));
        let one = find(&mut a, 1);
        assert_eq!(one["count"], 1, "{mode} {one}");
        assert_eq!(one["complete"], false, "{mode} {one}");
        assert!(one.get("next").is_some(), "{mode} {one}");
        let two = find(&mut a, 2);
        assert_eq!(two["count"], 2, "{mode} {two}");
        assert_eq!(two["complete"], true, "{mode} {two}");
        assert!(two.get("next").is_none(), "{mode} {two}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn text_find_word_modes_resume_with_the_returned_cursor() {
    let dir = tmp("word-cursor");
    std::fs::write(dir.join("lig.pdf"), ligature_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "lig.pdf" }))["doc"].as_u64().unwrap();
    for mode in ["any_word", "all_words"] {
        let query = "f ffi";
        let all = ok(&mut a, "text_find", json!({ "doc": doc, "query": query, "match_mode": mode }));
        assert_eq!(all["count"], 2);
        for stop in [false, true] {
            let first = ok(&mut a, "text_find", json!({ "doc": doc, "query": query, "match_mode": mode, "limit": 1, "stop_at_limit": stop }));
            let mut resume = first["next"].clone();
            resume["doc"] = json!(doc);
            resume["query"] = json!(query);
            let rest = ok(&mut a, "text_find", resume);
            assert_eq!(first["count"], 1);
            assert_eq!(rest["matches"], json!(all["matches"].as_array().unwrap()[1..]));
            assert_eq!(first["next"]["match_mode"], mode);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
