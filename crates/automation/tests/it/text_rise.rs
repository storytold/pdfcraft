//! `text_script` raises or lowers a run by text rise: the characters and the font stay, so the
//! page's text still reads the plain word (#8588).

use std::path::{Path, PathBuf};

use pdfcraft_automation::{Automation, Content, ToolError};
use serde_json::{Value, json};

fn workdir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-text-rise-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000)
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

/// One page of Helvetica showing `body`.
fn page(body: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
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

fn text(a: &mut Automation, doc: u64) -> String {
    ok(a, "text_extract", json!({ "doc": doc }))["pages"][0]["text"].as_str().unwrap().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Each run of the page's first paragraph that shows `word`: its rise, size and font.
fn run(a: &Automation, doc: u64, word: &str) -> (f64, f64, String) {
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    let line = lines.iter().find(|l| l.text.contains(word)).unwrap_or_else(|| panic!("no run shows {word:?}"));
    (line.rise(), line.size, line.base_font.clone())
}

fn script(doc: u64, script: &str, range: [usize; 2]) -> Value {
    json!({ "doc": doc, "page": 1, "paragraph": 1, "script": script, "range": range })
}

/// Text drawn at size 0 has text, so it is not refused as having none.
#[test]
fn text_drawn_at_size_zero_is_not_refused_as_having_no_text() {
    let dir = workdir("size-zero");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 0 Tf 72 700 Td (Say hello world) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    match a.call("text_script", &script(doc, "superscript", [4, 9])) {
        Err(ToolError::InvalidArgs(m)) => assert!(!m.contains("has no text") && m.contains("size"), "{m}"),
        other => panic!("expected a refusal: {other:?}"),
    }
}

#[test]
fn text_too_small_to_raise_is_refused_as_too_small() {
    let dir = workdir("tiny");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 0.00005 Tf 72 700 Td (Say hello world) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let mut args = script(doc, "superscript", [4, 9]);
    args["superscript_rise"] = json!(pdfcraft_engine::text_script::MIN_SCRIPT_SHIFT);
    match a.call("text_script", &args) {
        Err(ToolError::InvalidArgs(m)) => assert!(m.contains("too small"), "{m}"),
        other => panic!("expected a refusal: {other:?}"),
    }
}

#[test]
fn superscript_raises_and_shrinks_the_run_and_keeps_its_characters_and_font() {
    let dir = workdir("super");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let (plain_rise, plain_size, font) = run(&a, doc, "hello");
    // "hello" is bytes 4..9 of the editor text.
    ok(&mut a, "text_script", script(doc, "superscript", [4, 9]));
    assert_eq!(text(&mut a, doc), "Say hello world", "find, copy and extraction still read the word");
    let paragraphs = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }));
    assert_eq!(paragraphs["paragraphs"].as_array().map(Vec::len), Some(1), "{paragraphs}");
    let (rise, size, raised_font) = run(&a, doc, "hello");
    let (after_rise, after_size, _) = run(&a, doc, "world");
    assert!(rise > plain_rise && size < plain_size, "raised and smaller: rise {rise}, size {size}");
    assert_eq!(raised_font, font, "the run keeps its font");
    assert!(after_rise.abs() < 1e-6 && (after_size - plain_size).abs() < 1e-6, "the text after it stays on the baseline");

    // Saved and opened again, it still reads as raised.
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "raised.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "raised.pdf" }))["doc"].as_u64().unwrap();
    let (saved_rise, saved_size, _) = run(&a, reopened, "hello");
    assert!((saved_rise - rise).abs() < 1e-3 && (saved_size - size).abs() < 1e-3);

    // Pressed again, it goes back to the baseline at the size around it.
    ok(&mut a, "text_script", script(doc, "superscript", [4, 9]));
    let (back_rise, back_size, _) = run(&a, doc, "hello");
    assert!(back_rise.abs() < 1e-6 && (back_size - plain_size).abs() < 1e-6, "rise {back_rise}, size {back_size}");
    assert_eq!(text(&mut a, doc), "Say hello world");
}

#[test]
fn subscript_lowers_the_run_less_than_superscript_raises_it() {
    let dir = workdir("sub");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (H2O and x2) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "text_script", script(doc, "subscript", [1, 2]));
    // Then the last 2 raised, in the same paragraph.
    let x = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }))["paragraphs"][0]["editor_text"].as_str().unwrap().to_owned();
    assert_eq!(x, "H2O and x2", "subscript keeps the characters");
    let end = x.len();
    ok(&mut a, "text_script", script(doc, "superscript", [end - 1, end]));
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    let rises: Vec<f64> = lines.iter().filter(|l| l.text.trim() == "2").map(|l| l.rise()).collect();
    let [lowered, raised] = rises.as_slice() else { panic!("two script runs, got {rises:?}") };
    assert!(*lowered < 0.0 && *raised > 0.0 && lowered.abs() < *raised, "{rises:?}");
    assert_eq!(text(&mut a, doc), "H2O and x2");
}

#[test]
fn characters_mode_keeps_the_unicode_conversion() {
    let dir = workdir("characters");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (x2) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let mut args = script(doc, "superscript", [1, 2]);
    args["mode"] = json!("characters");
    ok(&mut a, "text_script", args);
    assert_eq!(text(&mut a, doc), "x²");
    let mut wrong = script(doc, "superscript", [1, 2]);
    wrong["mode"] = json!("glyphs");
    assert!(a.call("text_script", &wrong).is_err());
}

#[test]
fn a_superscript_from_another_producer_reads_as_raised_and_goes_back_to_the_size_around_it() {
    let dir = workdir("foreign");
    // "E = mc" at 12 pt, then "2" at 7 pt raised 4 pt, as another program might write it.
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (E = mc) Tj /F1 7 Tf 4 Ts (2) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let editor_text = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }))["paragraphs"][0]["editor_text"].as_str().unwrap().to_owned();
    let two = editor_text.rfind('2').unwrap();
    let (rise, size, _) = run(&a, doc, "2");
    assert!(rise > 0.0 && size < 12.0, "the source superscript: rise {rise}, size {size}");
    // Already raised, so Superscript lowers it, to the 12 pt of the text before it.
    ok(&mut a, "text_script", script(doc, "superscript", [two, two + 1]));
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    let two = lines.iter().find(|l| l.text.trim() == "2" || l.text.ends_with('2')).unwrap();
    assert!(two.rise().abs() < 1e-6 && (two.size - 12.0).abs() < 1e-6, "rise {}, size {}", two.rise(), two.size);
    assert_eq!(text(&mut a, doc), "E = mc2");
}

/// Hidden text (`3 Tr`, as OCR layers are written) is not raised or converted: either rewrite would
/// draw it over the scan. The refusal leaves it as it was, so after save and reopen it is still found
/// by text extraction, still hidden and still on its baseline. `2` has a superscript character, so
/// mode characters would have changed it.
#[test]
fn superscript_on_hidden_text_leaves_it_hidden_and_searchable_after_save() {
    let dir = workdir("hidden");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 24 Tf 3 Tr 40 150 Td (Q Q2) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let hidden = |a: &Automation, doc: u64| {
        let blocks = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_blocks(0);
        !blocks.is_empty() && blocks.iter().all(|b| b.invisible)
    };
    assert!(hidden(&a, doc), "the fixture's text starts hidden");
    for name in ["superscript", "subscript"] {
        let error = a.call("text_script", &script(doc, name, [2, 4])).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("hidden text"), "{name}: {error}");
        let mut characters = script(doc, name, [2, 4]);
        characters["mode"] = json!("characters");
        let error = a.call("text_script", &characters).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("hidden text"), "{name} characters: {error}");
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "hidden.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "hidden.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(text(&mut a, reopened), "Q Q2", "still searchable");
    assert!(hidden(&a, reopened), "still hidden after save and reopen");
    let (rise, size, _) = run(&a, reopened, "Q2");
    assert!(rise.abs() < 1e-9 && (size - 24.0).abs() < 1e-9, "unchanged: rise {rise}, size {size}");
}

/// A visible run followed by hidden text on one baseline joins one line that starts visible, so
/// the paragraph is not hidden as a whole; its hidden run is still not drawn: `text_script` refuses
/// the paragraph in both modes and the page keeps its `3 Tr` run.
#[test]
fn a_paragraph_that_ends_in_hidden_text_is_refused_too() {
    let dir = workdir("mixed-hidden");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 24 Tf 40 150 Td 0 Tr (Q ) Tj 3 Tr (Q2) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let blocks = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_blocks(0);
    assert!(blocks.len() == 1 && !blocks[0].invisible, "the fixture is one paragraph that starts visible: {blocks:?}");
    for name in ["superscript", "subscript"] {
        let error = a.call("text_script", &script(doc, name, [2, 4])).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("hidden text"), "{name}: {error}");
        let mut characters = script(doc, name, [2, 4]);
        characters["mode"] = json!("characters");
        let error = a.call("text_script", &characters).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("hidden text"), "{name} characters: {error}");
    }
    assert_eq!(text(&mut a, doc), "Q Q2");
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().any(|l| l.hides()), "the hidden run is still hidden: {lines:?}");
}

#[test]
fn the_size_and_distance_are_settings() {
    let dir = workdir("ratios");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 10 Tf 72 700 Td (x2 and H2O) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let mut up = script(doc, "superscript", [1, 2]);
    up["size_ratio"] = json!(0.5);
    up["superscript_rise"] = json!(0.4);
    ok(&mut a, "text_script", up);
    let mut down = script(doc, "subscript", [8, 9]);
    down["size_ratio"] = json!(0.5);
    down["subscript_drop"] = json!(0.25);
    ok(&mut a, "text_script", down);
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    let twos: Vec<(f64, f64)> = lines.iter().filter(|l| l.text.trim() == "2").map(|l| (l.rise(), l.size)).collect();
    let [(raised, raised_size), (lowered, lowered_size)] = twos.as_slice() else { panic!("two script runs, got {twos:?}") };
    assert!((raised - 4.0).abs() < 1e-3 && (raised_size - 5.0).abs() < 1e-3, "{twos:?}");
    assert!((lowered + 2.5).abs() < 1e-3 && (lowered_size - 5.0).abs() < 1e-3, "{twos:?}");
    for (key, bad) in [("size_ratio", 0.0), ("size_ratio", 1.5), ("superscript_rise", -0.1), ("subscript_drop", 2.0)] {
        let mut args = script(doc, "superscript", [4, 7]);
        args[key] = json!(bad);
        assert!(a.call("text_script", &args).is_err(), "{key} {bad}");
    }
    assert_eq!(text(&mut a, doc), "x2 and H2O");
}

/// A range of only spaces has nothing to raise: `text_script` refuses it and the page is unchanged.
#[test]
fn a_range_of_only_spaces_is_no_edit() {
    let dir = workdir("spaces");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (Say hello world) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert!(a.call("text_script", &script(doc, "superscript", [3, 4])).is_err());
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().all(|l| l.rise().abs() < 1e-9 && (l.size - 12.0).abs() < 1e-9), "{lines:?}");
    assert_eq!(text(&mut a, doc), "Say hello world");
}

/// A paragraph drawn as more runs than one `text_edit` call can style (1,120 runs in two
/// alternating colours, as character-by-character producers write it) is raised whole: runs of
/// one size and rise go as one range.
#[test]
fn a_paragraph_of_more_runs_than_one_edit_styles_is_raised() {
    let dir = workdir("many-runs");
    let row = "1 0 0 rg (a) Tj 0 0 1 rg (b) Tj ".repeat(40);
    let body = format!("BT /F1 10 Tf 72 700 Td {} ET", vec![row; 14].join("0 -12 Td "));
    std::fs::write(dir.join("a.pdf"), page(&body)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.len() > 1024, "the fixture draws {} runs", lines.len());
    let before = text(&mut a, doc);
    let mut all = script(doc, "superscript", [0, 1]);
    all.as_object_mut().unwrap().remove("range");
    ok(&mut a, "text_script", all);
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().all(|l| l.text.trim().is_empty() || (l.rise() > 0.0 && l.size < 10.0)), "every run raised and smaller");
    assert_eq!(text(&mut a, doc), before);
}

/// With no distance for the script asked for, a run would only shrink and still read as on the
/// baseline, so the next call would shrink it again: that is refused. The other script, with its
/// own distance, still toggles.
#[test]
fn a_zero_distance_for_the_script_asked_for_is_refused() {
    let dir = workdir("zero-rise");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (x2 and H2O) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, key, range) in [("superscript", "superscript_rise", [1, 2]), ("subscript", "subscript_drop", [8, 9])] {
        for distance in [0.0, 1e-8, 0.009] {
            let mut args = script(doc, name, range);
            args[key] = json!(distance);
            let error = a.call("text_script", &args).map(|_| ()).unwrap_err().to_string();
            assert!(error.contains(key) && error.contains("at least 0.01"), "{name} {distance}: {error}");
        }
    }
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().all(|l| l.rise().abs() < 1e-9 && (l.size - 12.0).abs() < 1e-9), "unchanged: {lines:?}");
    let mut sub = script(doc, "subscript", [8, 9]);
    sub["superscript_rise"] = json!(0.0);
    ok(&mut a, "text_script", sub.clone());
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().any(|l| l.text.trim() == "2" && l.rise() < 0.0), "lowered by its own distance: {lines:?}");
    ok(&mut a, "text_script", sub);
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().all(|l| l.rise().abs() < 1e-9 && (l.size - 12.0).abs() < 1e-9), "back on the baseline: {lines:?}");
}

/// Clearing a script puts the text back on the baseline whatever distance is passed, since
/// clearing does not use the distance.
#[test]
fn a_script_is_cleared_with_a_distance_below_the_least() {
    let dir = workdir("clear-small");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 12 Tf 72 700 Td (x2 and H2O) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, key, range) in [("superscript", "superscript_rise", [1, 2]), ("subscript", "subscript_drop", [8, 9])] {
        ok(&mut a, "text_script", script(doc, name, range));
        let mut clear = script(doc, name, range);
        clear[key] = json!(0.0);
        ok(&mut a, "text_script", clear);
    }
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().all(|l| l.rise().abs() < 1e-9 && (l.size - 12.0).abs() < 1e-9), "back on the baseline: {lines:?}");
}

#[test]
fn text_too_small_to_move_off_the_baseline_is_refused() {
    let dir = workdir("tiny-size");
    std::fs::write(dir.join("a.pdf"), page("BT /F1 0.00005 Tf 72 700 Td (x2) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, key) in [("superscript", "superscript_rise"), ("subscript", "subscript_drop")] {
        let mut args = script(doc, name, [1, 2]);
        args[key] = json!(0.01);
        let error = a.call("text_script", &args).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("too small"), "{name}: {error}");
    }
    let lines = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().text_lines(0);
    assert!(lines.iter().all(|l| l.rise() == 0.0 && l.size == 0.00005), "unchanged: {lines:?}");
}
