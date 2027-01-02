use super::text_cache::TextSource;
use super::*;

/// `n` pages, page i showing "Page i".
fn numbered_pages(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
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

fn json(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args).map(|mut c| c.remove(0)) {
        Ok(Content::Json(v)) => v,
        other => panic!("{tool} {args}: {other:?}"),
    }
}

fn search_document(a: &mut Automation, pages: usize) -> DocId {
    a.session.open("synthetic.pdf", None, Arc::new(numbered_pages(pages)), None).unwrap()
}

#[test]
fn form_fill_cannot_print_but_js_run_can() {
    let mut a = Automation::new();
    let doc = search_document(&mut a, 1);
    json(&mut a, "form_add_field", json!({ "doc": doc.0, "page": 1, "type": "text", "rect": [20, 20, 180, 42], "name": "Qty" }));
    json(
        &mut a,
        "form_set_script",
        json!({ "doc": doc.0, "field": "Qty", "event": "validate", "script": "this.print(); console.println('validated');" }),
    );
    json(&mut a, "form_fill", json!({ "doc": doc.0, "values": { "Qty": "4" } }));
    let output = a.session.take_js_output(doc);
    assert!(output.requests.is_empty(), "{output:?}");
    assert!(output.console.contains(&"validated".to_string()), "{output:?}");
    assert!(output.console.iter().any(|line| line.contains("Print") && line.contains("ignored")), "{output:?}");
    assert!(output.errors.is_empty(), "{output:?}");
    let fields = json(&mut a, "form_fields", json!({ "doc": doc.0 }));
    let qty = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "Qty").unwrap();
    assert_eq!(qty["value"], "4");
    let explicit = json(&mut a, "js_run", json!({ "doc": doc.0, "script": "this.print();" }));
    assert_eq!(explicit["requests"], json!([{ "print": true }]));
}

#[test]
fn search_cache_stays_bounded_reextracts_and_follows_edits_and_close() {
    let mut a = Automation::new();
    a.texts = TextCache::new(16 * 1024);
    let first = search_document(&mut a, 200);
    let second = search_document(&mut a, 200);
    for id in [first, second] {
        let result = json(&mut a, "text_find", json!({ "doc": id.0, "query": "absent" }));
        assert_eq!(result["complete"], true);
        assert!(a.texts.bytes() <= 16 * 1024);
        assert!(a.texts.len() < 200, "an exhaustive search must not retain every page");
        let found = json(&mut a, "text_find", json!({ "doc": id.0, "query": "Page", "limit": 1000 }));
        assert_eq!(found["count"], 200, "eviction inside a batch must not discard its matches");
        eprintln!("200 pages searched: {} resident pages, {} estimated bytes (budget 16384)", a.texts.len(), a.texts.bytes());
    }
    assert!(a.texts.get(first, 0, TextSource::Stored).is_none());
    let text = a.page_texts(first, &[0]).unwrap().remove(0);
    assert_eq!(text.plain_text(), "Page 1");
    let again = a.page_texts(first, &[0]).unwrap().remove(0);
    assert!(Arc::ptr_eq(&text, &again), "cache hits reuse glyph storage");
    assert!(a.texts.bytes() <= 16 * 1024);
    json(&mut a, "page_delete", json!({ "doc": first.0, "pages": [1] }));
    let edited = a.page_texts(first, &[0]).unwrap().remove(0);
    assert_eq!(edited.plain_text(), "Page 2");
    assert!(!Arc::ptr_eq(&text, &edited));
    json(&mut a, "doc_close", json!({ "doc": first.0, "discard_changes": true }));
    json(&mut a, "doc_close", json!({ "doc": second.0 }));
    assert_eq!((a.texts.bytes(), a.texts.len()), (0, 0));
}

#[test]
fn strict_text_collection_refuses_partial_results_but_keeps_successful_pages() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 3);
    let error = a.page_texts(id, &[0, 3, 1]).unwrap_err();
    assert!(error.to_string().contains("page 4: page is out of range"));
    assert!(a.texts.get(id, 0, TextSource::Stored).is_some());
    assert!(a.texts.get(id, 1, TextSource::Stored).is_some(), "successful extraction after the failed entry is retained");
    let results = a.page_text_results(id, &[2], &mut |_, _, _| vec![]).unwrap();
    assert!(results[0].1.is_err(), "a missing worker result must not become an empty page");
}

#[test]
fn search_keeps_matches_around_failed_pages_and_continuations() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 16);
    let mut extract = |bytes: &Arc<Vec<u8>>, password, pages: &[usize]| {
        extract_parallel(bytes, password, pages)
            .into_iter()
            .map(|(p, result)| (p, if [2, 6].contains(&p) { Err(format!("synthetic page {} failure", p + 1)) } else { result }))
            .collect()
    };
    let all = a.text_find_with(&Args(&json!({ "doc": id.0, "query": "Page" })), &mut extract).unwrap();
    assert_eq!(all["count"], 14);
    assert_eq!(all["complete"], false);
    assert_eq!(all["warning_count"], 2);
    assert_eq!(all["warnings"][0]["page"], 3);
    assert_eq!(all["warnings"][1]["page"], 7);
    assert!(all.get("next").is_none());
    assert_eq!(all["matches"][13]["page"], 16);
    assert!(a.texts.get(id, 7, TextSource::Stored).is_some(), "success after a failure in the same batch is cached");
    let mut args = json!({ "doc": id.0, "query": "Page", "limit": 4 });
    let mut matches = Vec::new();
    let mut warned = Vec::new();
    loop {
        let part = a.text_find_with(&Args(&args), &mut extract).unwrap();
        matches.extend(part["matches"].as_array().unwrap().iter().cloned());
        warned.extend(part["warnings"].as_array().unwrap().iter().map(|w| w["page"].clone()));
        if !part["warnings"].as_array().unwrap().is_empty() {
            assert_eq!(part["complete"], false);
        }
        let Some(next) = part.get("next") else { break };
        args["start_page"] = next["start_page"].clone();
        args["skip"] = next["skip"].clone();
    }
    assert_eq!(matches, *all["matches"].as_array().unwrap(), "no readable match is lost or repeated");
    assert_eq!(warned, vec![json!(3), json!(7)]);
}

#[test]
fn search_bounds_warning_volume_and_does_not_reach_distant_failures() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 200);
    let first = a
        .text_find_with(&Args(&json!({ "doc": id.0, "query": "Page", "limit": 1 })), &mut |bytes, password, pages| {
            assert!(pages.iter().all(|p| *p < FIND_FIRST_BATCH), "a bounded search must not reach the bad page at the end");
            extract_parallel(bytes, password, pages)
        })
        .unwrap();
    assert_eq!(first["count"], 1);
    assert_eq!(first["warning_count"], 0);
    assert_eq!(first["next"], json!({ "start_page": 2, "skip": 0 }));
    a.texts.remove(&id);
    let failures = a
        .text_find_with(&Args(&json!({ "doc": id.0, "query": "Page" })), &mut |_, _, pages| {
            pages.iter().map(|p| (*p, Err("界".repeat(2000)))).collect()
        })
        .unwrap();
    assert_eq!(failures["count"], 0);
    assert_eq!(failures["complete"], false);
    assert!(failures.get("next").is_none());
    assert_eq!(failures["warning_count"], 200);
    assert_eq!(failures["warnings_truncated"], true);
    let warnings = failures["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), FIND_MAX_WARNINGS);
    assert!(warnings.iter().all(|w| w["error"].as_str().unwrap().len() <= FIND_MAX_WARNING_BYTES && w["error_truncated"] == true));
}

#[test]
fn stop_at_limit_ends_at_a_lone_match_without_reading_the_distant_tail() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 200);
    // #5328: "Page 1" is only on page 1 (every other readable page reads "Page 2"), and the last
    // page fails, so only a search that runs on to the end hears about it.
    let requested = std::cell::RefCell::new(Vec::new());
    let mut extract = |bytes: &Arc<Vec<u8>>, password: Option<Arc<str>>, pages: &[usize]| {
        requested.borrow_mut().extend_from_slice(pages);
        let filler = extract_parallel(bytes, password.clone(), &[1]).remove(0).1;
        let first = extract_parallel(bytes, password, &[0]).remove(0).1;
        pages
            .iter()
            .map(|&p| {
                (
                    p,
                    match p {
                        0 => first.clone(),
                        199 => Err("synthetic page 200 failure".into()),
                        _ => filler.clone(),
                    },
                )
            })
            .collect::<Vec<_>>()
    };
    let looked_ahead = a.text_find_with(&Args(&json!({ "doc": id.0, "query": "Page 1", "limit": 1 })), &mut extract).unwrap();
    assert_eq!((looked_ahead["count"].clone(), looked_ahead["warning_count"].clone()), (json!(1), json!(1)), "{looked_ahead}");
    assert!(looked_ahead.get("next").is_none() && looked_ahead.get("stopped_at_limit").is_none());

    a.texts.remove(&id);
    requested.borrow_mut().clear();
    let args = json!({ "doc": id.0, "query": "Page 1", "limit": 1, "stop_at_limit": true });
    let stopped = a.text_find_with(&Args(&args), &mut extract).unwrap();
    assert_eq!(stopped["matches"][0]["page"], 1);
    assert_eq!((stopped["count"].clone(), stopped["warning_count"].clone()), (json!(1), json!(0)), "{stopped}");
    assert_eq!((stopped["complete"].clone(), stopped["stopped_at_limit"].clone()), (json!(false), json!(true)));
    assert_eq!(stopped["next"], json!({ "start_page": 1, "skip": 1 }));
    assert_eq!(*requested.borrow(), [0], "a match on the first page reads only that page");

    // Resuming finds nothing more and reaches the failing page, which it now reports.
    let mut resume = args.clone();
    resume["start_page"] = stopped["next"]["start_page"].clone();
    resume["skip"] = stopped["next"]["skip"].clone();
    let rest = a.text_find_with(&Args(&resume), &mut extract).unwrap();
    assert_eq!((rest["count"].clone(), rest["stopped_at_limit"].clone(), rest["complete"].clone()), (json!(0), json!(false), json!(false)));
    assert_eq!(rest["warnings"][0]["page"], 200);
    assert!(rest.get("next").is_none());
}

#[test]
fn stop_at_limit_continuations_return_every_match_once_and_end_complete() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 120);
    let all = json(&mut a, "text_find", json!({ "doc": id.0, "query": "1", "limit": 10_000 }));
    assert_eq!(all["complete"], true);
    // "1" appears twice on pages like 11 and 111, so resuming has to skip within a page.
    for limit in [1, 2, 3] {
        let mut args = json!({ "doc": id.0, "query": "1", "limit": limit, "stop_at_limit": true });
        let mut pieced = Vec::new();
        for _ in 0..=all["count"].as_u64().unwrap() {
            let part = json(&mut a, "text_find", args.clone());
            assert_eq!(part["warning_count"], 0);
            pieced.extend(part["matches"].as_array().unwrap().iter().cloned());
            if part["stopped_at_limit"] == false {
                assert_eq!(part["complete"], true);
                assert!(part.get("next").is_none());
                break;
            }
            assert_eq!((part["count"].clone(), part["complete"].clone()), (json!(limit), json!(false)));
            args["start_page"] = part["next"]["start_page"].clone();
            args["skip"] = part["next"]["skip"].clone();
        }
        assert_eq!(pieced, *all["matches"].as_array().unwrap(), "limit {limit}: no match lost or repeated");
    }
    let none = json(&mut a, "text_find", json!({ "doc": id.0, "query": "absent", "limit": 1, "stop_at_limit": true }));
    assert_eq!((none["count"].clone(), none["complete"].clone(), none["stopped_at_limit"].clone()), (json!(0), json!(true), json!(false)));
}

#[test]
fn a_bounded_text_find_reads_only_the_pages_it_needs_and_says_it_stopped() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-find-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("long.pdf"), numbered_pages(200)).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = json(&mut a, "doc_open", json!({ "path": "long.pdf" }))["doc"].clone();
    let extracted = |a: &Automation| a.texts.len();

    // #971: the first match is on page 1 and the next on page 10, so the rest of the 200 pages
    // aren't extracted or cached.
    let first = json(&mut a, "text_find", json!({ "doc": doc, "query": "Page 1", "limit": 1 }));
    assert_eq!(first["count"], 1);
    assert_eq!(first["matches"][0]["page"], 1);
    assert_eq!(first["complete"], false, "{first}");
    assert_eq!(first["next"], json!({ "start_page": 10, "skip": 0 }));
    assert!(extracted(&a) <= 3 * FIND_FIRST_BATCH, "{} pages extracted for one match", extracted(&a));

    // Following `next` returns every match exactly once, in order, and then says it's complete.
    // "1" appears twice on pages like 11 and 101, so continuing has to skip within a page.
    let all = json(&mut a, "text_find", json!({ "doc": doc, "query": "1", "limit": 10_000 }));
    assert_eq!(all["complete"], true);
    assert!(all.get("next").is_none());
    let mut pieced = Vec::new();
    let mut args = json!({ "doc": doc, "query": "1", "limit": 3 });
    loop {
        let found = json(&mut a, "text_find", args.clone());
        pieced.extend(found["matches"].as_array().unwrap().iter().map(|m| (m["page"].clone(), m["rects"].clone())));
        if found["complete"] == true {
            break;
        }
        args["start_page"] = found["next"]["start_page"].clone();
        args["skip"] = found["next"]["skip"].clone();
    }
    let expected: Vec<_> = all["matches"].as_array().unwrap().iter().map(|m| (m["page"].clone(), m["rects"].clone())).collect();
    assert_eq!(all["count"], expected.len());
    assert_eq!(pieced, expected);

    // A search that runs to the end below its limit is complete; a start page past the end is refused.
    let few = json(&mut a, "text_find", json!({ "doc": doc, "query": "Page 200", "start_page": 150 }));
    assert_eq!((few["count"].clone(), few["complete"].clone()), (json!(1), json!(true)));
    assert!(a.call("text_find", &json!({ "doc": doc, "query": "x", "start_page": 201 })).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_save_without_a_path_stays_inside_the_root() {
    let base = std::env::temp_dir().join(format!("pdfcraft-automation-save-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("root");
    let outside = base.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let mut a = Automation::new().with_root(&root).unwrap();
    let bytes = Arc::new(numbered_pages(1));
    // Remembered path inside the root: still saves.
    let inside = root.canonicalize().unwrap().join("in.pdf");
    let id = a.session.open("in.pdf", Some(inside.to_string_lossy().into_owned()), bytes.clone(), None).unwrap();
    json(&mut a, "doc_save", json!({ "doc": id.0 }));
    assert!(inside.exists());
    // Remembered path outside the root: refused, and nothing is written there.
    let escaped = outside.join("out.pdf");
    let id = a.session.open("out.pdf", Some(escaped.to_string_lossy().into_owned()), bytes, None).unwrap();
    let error = a.call("doc_save", &json!({ "doc": id.0 })).unwrap_err();
    assert!(error.to_string().contains("outside the allowed directory"), "{error}");
    assert!(!escaped.exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn dot_dot_resolves_by_name_and_never_climbs_above_the_start() {
    let base = std::env::temp_dir();
    let l = |rel: &str| lexical(&base.join(rel));
    assert_eq!(l("a/./b/../c"), Some(base.join("a").join("c")));
    assert_eq!(l("missing/../../x"), lexical(&base.join("..").join("x")));
    assert_eq!(l("a/.."), Some(lexical(&base).unwrap()));
    let deep = "../".repeat(base.components().count() + 1);
    assert_eq!(lexical(&base.join(&deep)), None);
    assert_eq!(lexical(Path::new("..")), None);
}

#[test]
fn names_from_documents_become_one_plain_file_name() {
    let dir = std::env::temp_dir().join("out");
    for name in ["../../x.png", "/abs/x.png", r"..\..\x.png", "C:x.png", r"\\host\share\x.png", "a:stream", "..", ".", "", "tab\there", "ok.png"] {
        let p = child(&dir, name);
        assert_eq!(p.parent(), Some(dir.as_path()), "{name:?} -> {}", p.display());
        assert_eq!(p.components().count(), dir.components().count() + 1, "{name:?} -> {}", p.display());
    }
    assert_eq!(child(&dir, "ok.png"), dir.join("ok.png"));
    assert_eq!(child(&dir, "../x.png"), dir.join(".._x.png"));
}

#[cfg(windows)]
#[test]
fn other_shares_and_device_paths_are_refused_by_name() {
    use crate::file_access::foreign_share;
    let local = Path::new(r"\\?\C:\work\root");
    for p in [
        r"\\host\share\x.pdf",
        "//host/share/x.pdf",
        r"\/host/share/x.pdf",
        r"\\?\UNC\host\share\x.pdf",
        r"\\.\pipe\x",
        r"\\.\C:\work\root\x.pdf",
        r"\\?\GLOBALROOT\Device\x",
    ] {
        assert!(foreign_share(Path::new(p), local), "{p}");
    }
    for p in [r"C:\work\root\x.pdf", r"c:\elsewhere\x.pdf", r"\\?\C:\work\root\x.pdf", r"D:\x.pdf", r"C:x.pdf"] {
        assert!(!foreign_share(Path::new(p), local), "{p}");
    }
    // A root on a share accepts that share, however it is spelled, and nothing else.
    let shared = Path::new(r"\\?\UNC\Server\Docs\root");
    assert!(!foreign_share(Path::new(r"\\server\docs\root\x.pdf"), shared));
    assert!(!foreign_share(Path::new(r"\\?\UNC\SERVER\DOCS\x.pdf"), shared));
    assert!(foreign_share(Path::new(r"\\server\other\x.pdf"), shared));
    assert!(foreign_share(Path::new(r"\\attacker\docs\x.pdf"), shared));
}

/// Windows drops a trailing dot from a folder name when it opens a path (`root.` is `root`), so
/// with a root, a path that names the root or a folder above it that way still reaches the file
/// inside. A dotted name outside stays outside.
#[cfg(windows)]
#[test]
fn a_trailing_dot_on_the_root_or_above_it_names_the_folder_windows_opens() {
    let base = std::env::temp_dir().join(format!("pdfcraft-automation-dot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("root")).unwrap();
    std::fs::create_dir_all(base.join("outside")).unwrap();
    std::fs::write(base.join("root").join("a.pdf"), b"x").unwrap();
    std::fs::write(base.join("outside").join("b.pdf"), b"x").unwrap();
    let a = Automation::new().with_root(base.join("root")).unwrap();
    let shown = base.to_string_lossy().into_owned();
    for p in [format!(r"{shown}\root.\a.pdf"), format!(r"{shown}.\root\a.pdf")] {
        let resolved = a.resolve(&p, false);
        assert!(resolved.is_ok(), "{p}: {resolved:?}");
    }
    assert!(a.resolve(&format!(r"{shown}\outside.\b.pdf"), false).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

/// A fresh, empty folder for one staging test.
fn staging_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-staging-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn invalid_save_bytes_never_reach_publication_or_mark_saved() {
    let dir = staging_dir("invalid-save-bytes");
    let target = dir.join("out.pdf");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({"doc": id.0, "path": "out.pdf"}));
    let old = std::fs::read(&target).unwrap();
    json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
    let before = summary(a.session.get(id).unwrap());
    // Exercise both parse failure and a valid PDF that loses a page. This does not
    // depend on a malformed input remaining unrepaired by future reader improvements.
    for bytes in [b"not a PDF".to_vec(), numbered_pages(1)] {
        let mut published = false;
        let result = a.publish_save(id, &target, Arc::new(bytes), false, |_, _| {
            published = true;
            Ok(())
        });
        assert!(result.is_err(), "invalid output must be refused");
        assert!(result.unwrap_err().to_string().contains("could not be reopened"));
        assert!(!published, "validation must precede the writer");
        assert_eq!(summary(a.session.get(id).unwrap()), before, "failed validation must preserve document state");
        assert_eq!(std::fs::read(&target).unwrap(), old);
        assert_eq!(listing(&dir), ["out.pdf"]);
    }
    json(&mut a, "doc_save", json!({"doc": id.0}));
    assert!(!a.session.get(id).unwrap().dirty);
    assert_ne!(std::fs::read(&target).unwrap(), old);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn doc_rename_moves_the_file_and_refuses_with_reasons() {
    let dir = staging_dir("rename");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    let err = |a: &mut Automation, args: Value| a.call("doc_rename", &args).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(err(&mut a, json!({"doc": id.0, "name": "x"})).contains("no file yet"), "never saved");
    json(&mut a, "doc_save", json!({"doc": id.0, "path": "first.pdf"}));
    std::fs::write(dir.join("taken.pdf"), b"other").unwrap();
    assert!(err(&mut a, json!({"doc": id.0, "name": "taken"})).contains("already exists"));
    assert!(err(&mut a, json!({"doc": id.0, "name": "CON"})).contains("reserves"));
    assert!(err(&mut a, json!({"doc": id.0, "name": "a/b"})).contains("can't contain"));
    let out = json(&mut a, "doc_rename", json!({"doc": id.0, "name": "Second"}));
    assert_eq!(out["name"], "Second.pdf");
    assert!(dir.join("Second.pdf").exists() && !dir.join("first.pdf").exists());
    assert_eq!(listing(&dir), ["Second.pdf", "taken.pdf"]);
    // Unsaved changes are never left behind in a renamed file.
    json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
    assert!(err(&mut a, json!({"doc": id.0, "name": "third"})).contains("unsaved changes"));
    json(&mut a, "doc_save", json!({"doc": id.0}));
    json(&mut a, "doc_rename", json!({"doc": id.0, "name": "third.pdf"}));
    assert_eq!(
        a.session.get(id).unwrap().path.as_deref().map(Path::new).and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).as_deref(),
        Some("third.pdf")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_save_sync_keeps_the_document_dirty_and_can_be_retried() {
    let dir = staging_dir("sync-dirty");
    let target = dir.join("out.pdf");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({"doc": id.0, "path": "out.pdf"}));
    let old = std::fs::read(&target).unwrap();
    json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
    let args = json!({"doc": id.0});
    let before = summary(a.doc(&Args(&args)).unwrap());
    // The writer refuses as a storage whose flush fails does: nothing reaches the file.
    let result = a.doc_save_with(&Args(&args), |_, _, _| Err(failed("injected storage sync failure".to_string())));
    let error = result.unwrap_err().to_string();
    assert!(error.contains("injected storage sync failure") && error.contains("Save As"), "the refusal says how to keep the work: {error}");
    let doc = a.doc(&Args(&args)).unwrap();
    assert!(doc.dirty);
    assert_eq!(summary(doc), before, "failed save must not reset history or saved state");
    assert_eq!(std::fs::read(&target).unwrap(), old);
    assert_eq!(listing(&dir), ["out.pdf"]);
    json(&mut a, "doc_save", args.clone());
    assert!(!a.doc(&Args(&args)).unwrap().dirty);
    assert_ne!(std::fs::read(&target).unwrap(), old);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_derived_name_export_refuses_a_taken_name_and_writes_nothing() {
    let dir = staging_dir("export-taken");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    let args = json!({"doc": id.0, "folder": "out", "pages": [1], "dpi": 36});
    let first = json(&mut a, "doc_export_images", args.clone());
    let png = std::path::PathBuf::from(first["files"][0].as_str().unwrap());
    std::fs::write(&png, b"keep").unwrap();
    let before = listing(&dir.join("out"));
    let error = a.call("doc_export_images", &args).unwrap_err().to_string();
    assert!(error.contains("already taken") && error.contains("_page_1"), "the refusal names the file: {error}");
    assert_eq!(std::fs::read(&png).unwrap(), b"keep", "the existing file is unchanged");
    assert_eq!(listing(&dir.join("out")), before, "no other file is written");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_derived_name_export_planning_one_name_twice_writes_nothing() {
    let dir = staging_dir("export-planned-twice");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    // Two entries of the list give the same file name, so the second would replace the first.
    let args = json!({"doc": id.0, "folder": "out", "pages": [1, 1], "dpi": 36});
    let error = a.call("doc_export_images", &args).unwrap_err().to_string();
    assert!(error.contains("planned twice") && error.contains("_page_1"), "the refusal names the file: {error}");
    assert!(listing(&dir.join("out")).is_empty(), "no file is written");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_separate_extraction_whose_page_name_is_taken_writes_nothing() {
    let dir = staging_dir("extract-separate-taken");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(dir.join("out").join("synthetic-page2.pdf"), b"edited copy").unwrap();
    let args = json!({"doc": id.0, "pages": [1, 2], "separate": true, "out_dir": "out"});
    let error = a.call("page_extract", &args).unwrap_err().to_string();
    assert!(error.contains("synthetic-page2.pdf"), "the refusal names the file: {error}");
    assert_eq!(listing(&dir.join("out")), ["synthetic-page2.pdf"], "page 1 is not written either");
    assert_eq!(std::fs::read(dir.join("out").join("synthetic-page2.pdf")).unwrap(), b"edited copy");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A page export that fails on a later page keeps the pages it already wrote and says which page
/// failed: the receipt names the page kept, the page that failed and the reason, and no page left
/// untried. A retry into the same folder is refused for the name kept; a retry into a new folder
/// writes its page. The stem makes page 1's name exactly 255 bytes, the longest a file name may be,
/// so page 10's name, one byte longer, cannot be written.
#[cfg(unix)]
#[test]
fn a_page_export_that_fails_part_way_keeps_its_pages_and_reports_them() {
    let dir = staging_dir("export-pages-partial");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let name = format!("{}.pdf", "a".repeat(244));
    let id = a.session.open(name.as_str(), None, Arc::new(numbered_pages(10)), None).unwrap();
    let args = json!({"doc": id.0, "folder": "out", "pages": [1, 10], "dpi": 36});
    let receipt = match a.call("doc_export_images", &args).unwrap_err() {
        ToolError::Partial { receipt, .. } => receipt,
        other => panic!("a receipt is expected: {other:?}"),
    };
    assert!(receipt["completed"][0].as_str().unwrap().ends_with("_page_1.png"), "{receipt}");
    assert!(receipt["failed"]["path"].as_str().unwrap().ends_with("_page_10.png"), "{receipt}");
    assert_eq!(receipt["not_attempted"], json!([]), "{receipt}");
    assert_eq!(listing(&dir.join("out")).len(), 1, "page 1, written before it, is kept");
    let retry = a.call("doc_export_images", &json!({"doc": id.0, "folder": "out", "pages": [1], "dpi": 36})).unwrap_err().to_string();
    assert!(retry.contains("already taken"), "{retry}");
    assert_eq!(listing(&dir.join("out")).len(), 1, "the refused retry writes nothing");
    let again = json(&mut a, "doc_export_images", json!({"doc": id.0, "folder": "elsewhere", "pages": [1], "dpi": 36}));
    assert_eq!(again["count"].as_u64(), Some(1));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A separate extraction whose later page cannot be written keeps the page files before it and
/// reports them: the receipt names the page that failed and the reason, and no page is left untried.
/// The stem makes page 1's name exactly 255 bytes, so page 10's name cannot be written.
#[cfg(unix)]
#[test]
fn a_separate_extraction_that_fails_on_a_later_page_keeps_the_pages_before_it() {
    let dir = staging_dir("extract-separate-partial");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let stem = "a".repeat(245);
    let name = format!("{stem}.pdf");
    let id = a.session.open(name.as_str(), None, Arc::new(numbered_pages(10)), None).unwrap();
    let args = json!({"doc": id.0, "pages": [1, 10], "separate": true, "out_dir": "out"});
    let receipt = match a.call("page_extract", &args).unwrap_err() {
        ToolError::Partial { receipt, .. } => receipt,
        other => panic!("a receipt is expected: {other:?}"),
    };
    assert!(receipt["completed"][0].as_str().unwrap().ends_with("-page1.pdf"), "{receipt}");
    assert!(receipt["failed"]["path"].as_str().unwrap().ends_with("-page10.pdf"), "{receipt}");
    assert_eq!(receipt["not_attempted"], json!([]), "{receipt}");
    assert_eq!(listing(&dir.join("out")), [format!("{stem}-page1.pdf")], "page 1's file is kept");
    std::fs::remove_dir_all(dir).unwrap();
}

/// With `delete`, a page whose name is taken gets a number. When that numbered name cannot be
/// written, the failure names the numbered candidate, not the taken name, and the taken file keeps
/// its bytes. The stem makes the base name exactly 255 bytes, so the numbered one is too long.
#[cfg(unix)]
#[test]
fn a_numbered_extraction_name_that_cannot_be_written_is_the_one_reported() {
    let dir = staging_dir("extract-numbered-failure");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let stem = "a".repeat(245);
    let id = a.session.open(format!("{stem}.pdf").as_str(), None, Arc::new(numbered_pages(2)), None).unwrap();
    std::fs::create_dir(dir.join("out")).unwrap();
    std::fs::write(dir.join("out").join(format!("{stem}-page1.pdf")), b"keep me").unwrap();
    let args = json!({"doc": id.0, "pages": [1], "separate": true, "out_dir": "out", "delete": true});
    let error = a.call("page_extract", &args).unwrap_err().to_string();
    assert!(error.contains(&format!("{stem}-page1 (2).pdf")), "{error}");
    assert!(!error.contains(&format!("{stem}-page1.pdf")), "the taken name is not the one that failed: {error}");
    assert_eq!(std::fs::read(dir.join("out").join(format!("{stem}-page1.pdf"))).unwrap(), b"keep me");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A single-file extract to an `out` name that is already there is refused before anything is
/// extracted, and the file keeps its bytes.
#[test]
fn a_page_extract_to_a_taken_out_name_refuses_and_keeps_the_file() {
    let dir = staging_dir("extract-out-taken");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    std::fs::write(dir.join("taken.pdf"), b"keep me").unwrap();
    let args = json!({"doc": id.0, "pages": [1], "out": "taken.pdf", "open": false});
    let error = a.call("page_extract", &args).unwrap_err().to_string();
    assert!(error.contains("already taken"), "{error}");
    assert_eq!(std::fs::read(dir.join("taken.pdf")).unwrap(), b"keep me");
    assert_eq!(listing(&dir), ["taken.pdf"], "nothing else is written");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A separate extraction whose page name is another hard link to a file is refused like any taken
/// name: the link's file keeps its bytes, and no page is written.
#[test]
fn a_separate_extraction_into_a_hard_link_refuses_and_writes_nothing() {
    let dir = staging_dir("extract-separate-hardlink");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(dir.join("keep.pdf"), b"keep me").unwrap();
    std::fs::hard_link(dir.join("keep.pdf"), dir.join("out").join("synthetic-page1.pdf")).unwrap();
    let args = json!({"doc": id.0, "pages": [1, 2], "separate": true, "out_dir": "out"});
    let error = a.call("page_extract", &args).unwrap_err().to_string();
    assert!(error.contains("synthetic-page1.pdf"), "{error}");
    assert_eq!(listing(&dir.join("out")), ["synthetic-page1.pdf"], "page 2 is not written either");
    assert_eq!(std::fs::read(dir.join("keep.pdf")).unwrap(), b"keep me");
    assert_eq!(std::fs::read(dir.join("out").join("synthetic-page1.pdf")).unwrap(), b"keep me");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An open document whose file was opened by a relative spelling and then removed from disk is still
/// that file: a save of another document to the absolute spelling of the same name is refused, and
/// nothing is written there.
#[test]
fn a_save_to_the_absolute_spelling_of_a_removed_relative_document_is_refused() {
    let cwd = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir_in(&cwd).unwrap();
    let file = dir.path().join("open.pdf");
    std::fs::write(&file, numbered_pages(2)).unwrap();
    let relative = file.strip_prefix(&cwd).unwrap().to_string_lossy().into_owned();
    let mut a = Automation::new();
    json(&mut a, "doc_open", json!({ "path": relative }));
    std::fs::remove_file(&file).unwrap();
    let other = search_document(&mut a, 2);
    let error = a.call("doc_save", &json!({ "doc": other.0, "path": file.to_string_lossy() })).unwrap_err().to_string();
    assert!(error.contains("another open document"), "{error}");
    assert!(!file.exists(), "nothing is written under the removed name");
}

#[test]
fn a_save_refuses_a_file_changed_on_disk_and_leaves_that_version_intact() {
    let dir = staging_dir("save-changed-on-disk");
    std::fs::write(dir.join("in.pdf"), numbered_pages(2)).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = json(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].clone();
    // Another program replaces the file after the document was opened.
    std::fs::write(dir.join("in.pdf"), b"another version").unwrap();
    json(&mut a, "page_rotate", json!({ "doc": doc, "pages": [1], "degrees": 90 }));
    let error = a.call("doc_save", &json!({ "doc": doc })).unwrap_err().to_string();
    assert!(error.contains("changed on disk"), "the refusal says why: {error}");
    assert_eq!(std::fs::read(dir.join("in.pdf")).unwrap(), b"another version");
    // The edit can still be kept, as a new file, and the other version stays as it is.
    json(&mut a, "doc_save", json!({ "doc": doc, "path": "copy.pdf" }));
    assert_eq!(std::fs::read(dir.join("in.pdf")).unwrap(), b"another version");
    assert!(dir.join("copy.pdf").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A save onto a named pipe is refused without opening it: opening a pipe with no writer waits, so a
/// save that read the target first would never return. The pipe is left as it was.
#[cfg(unix)]
#[test]
fn a_save_onto_a_named_pipe_is_refused_without_opening_it() {
    let dir = staging_dir("save-onto-fifo");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    let pipe = dir.join("pipe.pdf");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().is_ok_and(|s| s.success()), "mkfifo makes the pipe");
    let error = a.call("doc_save", &json!({ "doc": id.0, "path": pipe.to_string_lossy() })).unwrap_err().to_string();
    assert!(error.contains("not overwritten"), "{error}");
    assert!(std::os::unix::fs::FileTypeExt::is_fifo(&std::fs::symlink_metadata(&pipe).unwrap().file_type()), "the pipe is not replaced");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_save_never_writes_over_another_open_document() {
    let dir = staging_dir("save-open-elsewhere");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let first = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({ "doc": first.0, "path": "one.pdf" }));
    let before = std::fs::read(dir.join("one.pdf")).unwrap();
    let second = search_document(&mut a, 2);
    let error = a.call("doc_save", &json!({ "doc": second.0, "path": "one.pdf" })).unwrap_err().to_string();
    assert!(error.contains("another open document"), "{error}");
    assert_eq!(std::fs::read(dir.join("one.pdf")).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A document saved to a new path owns that file: its next save to the same path writes the new
/// bytes, and the recorded path stays where it was saved.
#[test]
fn a_document_saved_to_a_new_path_saves_to_that_path_again() {
    let dir = staging_dir("save-own-new-path");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({ "doc": id.0, "path": "own.pdf" }));
    let first = std::fs::read(dir.join("own.pdf")).unwrap();
    json(&mut a, "page_rotate", json!({ "doc": id.0, "pages": [1], "degrees": 90 }));
    let out = json(&mut a, "doc_save", json!({ "doc": id.0, "path": "own.pdf" }));
    assert_ne!(std::fs::read(dir.join("own.pdf")).unwrap(), first, "the second save writes the document's new bytes");
    assert!(out["path"].as_str().unwrap().ends_with("own.pdf"), "{out}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A save over a file another open document holds is refused even when the file on disk is the bytes
/// this document itself last wrote: the holder would change under the write. Neither document's save
/// replaces the file, and the bytes stay as they were.
#[test]
fn a_save_over_its_own_last_save_is_refused_while_another_document_holds_the_file() {
    let dir = staging_dir("save-own-bytes-held");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let writer = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({ "doc": writer.0, "path": "held.pdf" }));
    let holder = json(&mut a, "doc_open", json!({ "path": "held.pdf" }))["doc"].as_u64().unwrap();
    let before = std::fs::read(dir.join("held.pdf")).unwrap();
    json(&mut a, "page_rotate", json!({ "doc": writer.0, "pages": [1], "degrees": 90 }));
    let error = a.call("doc_save", &json!({ "doc": writer.0 })).unwrap_err().to_string();
    assert!(error.contains("another open document"), "{error}");
    assert_eq!(std::fs::read(dir.join("held.pdf")).unwrap(), before, "the writer does not replace the file its holder has open");
    let error = a.call("doc_save", &json!({ "doc": holder })).unwrap_err().to_string();
    assert!(error.contains("another open document"), "{error}");
    assert_eq!(std::fs::read(dir.join("held.pdf")).unwrap(), before, "the holder does not replace it either");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A document under another name with the same bytes is no exception: the file is still open in its
/// own document, so a save to it is refused and its bytes are left alone.
#[test]
fn a_save_over_a_file_another_document_holds_is_refused_even_when_an_open_copy_has_the_same_bytes() {
    let dir = staging_dir("save-identical-elsewhere");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let holder = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({ "doc": holder.0, "path": "x.pdf" }));
    std::fs::copy(dir.join("x.pdf"), dir.join("y.pdf")).unwrap();
    let before = std::fs::read(dir.join("x.pdf")).unwrap();
    let other = json(&mut a, "doc_open", json!({ "path": "y.pdf" }))["doc"].as_u64().unwrap();
    let error = a.call("doc_save", &json!({ "doc": other, "path": "x.pdf" })).unwrap_err().to_string();
    assert!(error.contains("another open document"), "{error}");
    assert_eq!(std::fs::read(dir.join("x.pdf")).unwrap(), before, "the file its document holds keeps its bytes");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A save over a file another open document holds is refused once the file has diverged from what
/// this document last wrote too: another program changed it, and the holder's copy is left alone.
#[test]
fn a_save_over_a_held_file_that_diverged_from_its_last_save_is_refused() {
    let dir = staging_dir("save-diverged-held");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let writer = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({ "doc": writer.0, "path": "held.pdf" }));
    json(&mut a, "doc_open", json!({ "path": "held.pdf" }));
    std::fs::write(dir.join("held.pdf"), b"another program's version").unwrap();
    json(&mut a, "page_rotate", json!({ "doc": writer.0, "pages": [1], "degrees": 90 }));
    let error = a.call("doc_save", &json!({ "doc": writer.0 })).unwrap_err().to_string();
    assert!(error.contains("another open document"), "{error}");
    assert_eq!(std::fs::read(dir.join("held.pdf")).unwrap(), b"another program's version");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A folder is refused as a folder, even one with subfolders: its link count is above one, which is
/// the hard-link refusal for a file. Nothing is written in it.
#[test]
fn a_folder_with_subfolders_is_refused_as_a_folder_not_as_a_hard_linked_file() {
    let dir = staging_dir("save-folder-links");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    let error = a.call("doc_save", &json!({ "doc": id.0, "path": "." })).unwrap_err().to_string();
    assert!(error.contains("is a folder"), "{error}");
    assert_eq!(listing(&dir), ["sub"], "nothing is written in the folder");
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_save_through_a_link_to_the_document_file_keeps_the_link_and_the_path() {
    let dir = staging_dir("save-through-link");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({ "doc": id.0, "path": "own.pdf" }));
    std::os::unix::fs::symlink(dir.join("own.pdf"), dir.join("link.pdf")).unwrap();
    json(&mut a, "page_rotate", json!({ "doc": id.0, "pages": [1], "degrees": 90 }));
    let before = std::fs::read(dir.join("own.pdf")).unwrap();
    let out = json(&mut a, "doc_save", json!({ "doc": id.0, "path": "link.pdf" }));
    assert!(std::fs::symlink_metadata(dir.join("link.pdf")).unwrap().file_type().is_symlink(), "the link is kept");
    assert_ne!(std::fs::read(dir.join("own.pdf")).unwrap(), before, "the document's own file is the one written");
    assert!(out["path"].as_str().unwrap().ends_with("own.pdf"), "the recorded path does not move to the link: {out}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A save to a name that was free at the preflight, and that another writer creates before the
/// publish, is refused: the other writer's file keeps its bytes (a controlled race through the
/// publish seam, which has the check of the real publish).
#[test]
fn a_save_to_a_name_created_after_the_check_is_refused_and_keeps_the_file() {
    let dir = staging_dir("save-race-new");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    let args = json!({"doc": id.0, "path": "race.pdf"});
    let result = a.doc_save_with(&Args(&args), |path, bytes, check| {
        // Another writer creates the name after the preflight found it free.
        std::fs::write(path, b"other writer").map_err(failed)?;
        super::paths::publish_output(path, bytes, check)
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("appeared after it was checked"), "{error}");
    assert_eq!(std::fs::read(dir.join("race.pdf")).unwrap(), b"other writer");
    assert_eq!(listing(&dir), ["race.pdf"], "no staging file is left behind");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A save over the document's own file is checked again at the rename: a file another writer
/// changes after the preflight is not replaced.
#[test]
fn a_save_over_a_file_changed_after_the_check_is_refused_and_keeps_the_other_bytes() {
    let dir = staging_dir("save-race-replace");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({"doc": id.0, "path": "out.pdf"}));
    json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
    let args = json!({"doc": id.0});
    let result = a.doc_save_with(&Args(&args), |path, bytes, check| {
        std::fs::write(path, b"another version").map_err(failed)?;
        super::paths::publish_output(path, bytes, check)
    });
    let error = result.unwrap_err().to_string();
    assert!(error.contains("changed on disk"), "{error}");
    assert_eq!(std::fs::read(dir.join("out.pdf")).unwrap(), b"another version");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A file with another hard link is not saved over: the save is refused, and the other name keeps
/// the bytes it had (replacing the file would have detached it).
#[cfg(unix)]
#[test]
fn a_save_over_a_file_with_other_hard_links_is_refused_and_the_links_keep_their_bytes() {
    let dir = staging_dir("save-hardlinked");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({"doc": id.0, "path": "own.pdf"}));
    std::fs::hard_link(dir.join("own.pdf"), dir.join("alias.pdf")).unwrap();
    let before = std::fs::read(dir.join("alias.pdf")).unwrap();
    json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
    let error = a.call("doc_save", &json!({"doc": id.0})).unwrap_err().to_string();
    assert!(error.contains("hard links"), "{error}");
    assert_eq!(std::fs::read(dir.join("alias.pdf")).unwrap(), before, "the alias keeps its bytes");
    assert_eq!(std::fs::read(dir.join("own.pdf")).unwrap(), before, "the document's file is not replaced either");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A hard link to the document's file, named as the save target, is refused rather than redirected
/// to the own name: nothing is written through either name.
#[cfg(unix)]
#[test]
fn a_hard_link_to_the_document_file_is_refused_as_a_save_target() {
    let dir = staging_dir("save-hardlink-target");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_save", json!({"doc": id.0, "path": "own.pdf"}));
    std::fs::hard_link(dir.join("own.pdf"), dir.join("alias.pdf")).unwrap();
    let before = std::fs::read(dir.join("own.pdf")).unwrap();
    json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
    let error = a.call("doc_save", &json!({"doc": id.0, "path": "alias.pdf"})).unwrap_err().to_string();
    assert!(error.contains("another hard link"), "{error}");
    assert_eq!(std::fs::read(dir.join("alias.pdf")).unwrap(), before);
    assert_eq!(std::fs::read(dir.join("own.pdf")).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A name that cannot be inspected is not a free name: a save to a path under a regular file fails
/// (only a name that is absent counts as free), and the file and the folder keep what they had.
#[test]
fn a_save_to_a_name_under_a_file_is_refused_and_writes_nothing() {
    let dir = staging_dir("save-under-file");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    std::fs::write(dir.join("blocker"), b"keep me").unwrap();
    let result = a.call("doc_save", &json!({"doc": id.0, "path": "blocker/out.pdf"}));
    assert!(result.is_err(), "a save under a file is refused");
    assert_eq!(std::fs::read(dir.join("blocker")).unwrap(), b"keep me");
    assert_eq!(listing(&dir), ["blocker"], "nothing is written");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A split into a folder that already holds its part names is refused before any part is written:
/// the files there keep their bytes and no part is added.
#[test]
fn a_split_whose_part_names_are_taken_writes_nothing() {
    let dir = staging_dir("split-taken");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let id = search_document(&mut a, 2);
    json(&mut a, "doc_split", json!({"doc": id.0, "every": 1, "out_dir": "parts"}));
    let before = listing(&dir.join("parts"));
    let contents: Vec<Vec<u8>> = before.iter().map(|name| std::fs::read(dir.join("parts").join(name)).unwrap()).collect();
    let error = a.call("doc_split", &json!({"doc": id.0, "every": 1, "out_dir": "parts"})).unwrap_err().to_string();
    assert!(error.contains("already taken"), "{error}");
    assert_eq!(listing(&dir.join("parts")), before, "no part is added");
    let after: Vec<Vec<u8>> = before.iter().map(|name| std::fs::read(dir.join("parts").join(name)).unwrap()).collect();
    assert_eq!(after, contents, "the existing parts keep their bytes");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The names in a folder: what a test can see was left behind.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// A recovered document, or a new one, rotated and then undone still has never been saved:
/// `doc_close` refuses it unless told to discard it (#2346 review).
#[test]
fn closing_a_recovered_or_new_document_after_undo_is_refused() {
    let mut a = Automation::new();
    let recovered = a.session.open("Report.pdf", None, Arc::new(numbered_pages(2)), None).unwrap();
    a.session.mark_recovered(recovered, Some("Report.pdf".into()));
    let new = a.session.open_new("Combined.pdf", Arc::new(numbered_pages(2))).unwrap();
    for id in [recovered, new] {
        json(&mut a, "page_rotate", json!({"doc": id.0, "pages": [1], "degrees": 90}));
        json(&mut a, "edit_undo", json!({"doc": id.0}));
        let refused = a.call("doc_close", &json!({"doc": id.0}));
        assert!(matches!(&refused, Err(e) if e.to_string().contains("unsaved changes")), "{id:?}: {refused:?}");
        assert!(a.session.get(id).is_some(), "still open");
        json(&mut a, "doc_close", json!({"doc": id.0, "discard_changes": true}));
        assert!(a.session.get(id).is_none());
    }
}

#[test]
fn tool_file_reads_refuse_inputs_exceeding_512_mib() {
    let dir = staging_dir("capped-read");
    let huge = dir.join("huge.bin");
    let file = std::fs::File::create(&huge).unwrap();
    file.set_len(MAX_INPUT + 1).unwrap();
    drop(file);
    let huge_str = huge.to_string_lossy().into_owned();

    let mut a = Automation::new();
    let id = a.session.open("a.pdf", None, Arc::new(numbered_pages(2)), None).unwrap().0;
    for (tool, args) in [
        ("doc_open", json!({ "path": huge_str })),
        ("page_insert_file", json!({ "doc": id, "at": 1, "path": huge_str })),
        ("page_replace", json!({ "doc": id, "pages": [1], "path": huge_str })),
        ("page_add_image", json!({ "doc": id, "page": 1, "path": huge_str })),
        ("doc_import_data", json!({ "doc": id, "path": huge_str })),
        ("doc_create", json!({ "from": "text", "path": huge_str })),
        ("doc_create", json!({ "from": "images", "paths": [huge_str] })),
        ("doc_combine", json!({ "paths": [huge_str, huge_str] })),
        ("form_merge_data", json!({ "paths": [huge_str], "path": dir.join("out.csv").to_string_lossy() })),
        ("comment_add", json!({ "doc": id, "page": 1, "type": "attachment", "at": [72.0, 72.0], "path": huge_str })),
        ("stamp_custom", json!({ "doc": id, "page": 1, "at": [72.0, 72.0], "path": huge_str })),
        ("sign_trust", json!({ "paths": [huge_str] })),
        ("attachment_add", json!({ "doc": id, "path": huge_str })),
    ] {
        let err = a.call(tool, &args).unwrap_err().to_string();
        assert!(err.contains("input exceeds 512 MiB"), "{tool}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_match_text_is_clipped_at_a_character_boundary() {
    use crate::pages::{FIND_MAX_MATCH_TEXT_BYTES, clip_match_text};
    assert_eq!(clip_match_text("short".into()), ("short".into(), false));
    // A multi-byte character straddling the limit is dropped whole.
    let long = format!("{}é", "a".repeat(FIND_MAX_MATCH_TEXT_BYTES - 1));
    let (clipped, cut) = clip_match_text(long);
    assert!(cut && clipped.len() == FIND_MAX_MATCH_TEXT_BYTES - 1);
}

#[test]
fn text_extract_html_has_one_budget_across_pages() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 3);
    let args = json!({ "doc": id.0, "format": "html" });
    let full = a.text_extract(&Args(&args)).unwrap();
    assert_eq!(full["html_truncated"], false);
    let sizes: Vec<usize> = full["pages"].as_array().unwrap().iter().map(|p| p["html"].as_str().unwrap().len()).collect();
    assert!(sizes.iter().all(|n| *n > 0), "{full}");
    // Room for two pages: the third gets no HTML, and the call says so.
    let capped = a.text_extract_within(&Args(&args), sizes[0] + sizes[1] + sizes[2] - 1).unwrap();
    let pages = capped["pages"].as_array().unwrap();
    assert_eq!(capped["html_truncated"], true);
    assert_eq!(pages[1]["html"], full["pages"][1]["html"]);
    assert_eq!(pages[2]["html"], "");
    assert_eq!(pages[2]["styles_incomplete"], true);
    assert_eq!(pages[2]["text"], "Page 3", "the plain text is not capped by the HTML budget");
    // Plain text alone says nothing about HTML.
    assert!(a.text_extract(&Args(&json!({ "doc": id.0 }))).unwrap().get("html_truncated").is_none());
    // A smaller page after the one that overflowed still gets none: "Page 1" fits what "Page 10"
    // did not.
    let id = search_document(&mut a, 10);
    let args = json!({ "doc": id.0, "pages": [10, 1], "format": "html" });
    let full = a.text_extract(&Args(&args)).unwrap();
    let (ten, one) = (full["pages"][0]["html"].as_str().unwrap().len(), full["pages"][1]["html"].as_str().unwrap().len());
    assert!(one < ten, "{full}");
    let capped = a.text_extract_within(&Args(&args), ten - 1).unwrap();
    assert_eq!(capped["pages"][0]["html"], "");
    assert_eq!(capped["pages"][1]["html"], "", "no HTML after the budget ran out: {capped}");
    assert_eq!(capped["pages"][1]["styles_incomplete"], true);
}

/// Replace through the tool when a page's text can't be read for the find bar: the page is named
/// and counted as refused, in the result, and the readable pages are still replaced.
#[test]
fn replace_all_reports_a_page_whose_text_cannot_be_read() {
    let mut a = Automation::new();
    let id = search_document(&mut a, 3);
    let mut extract = |bytes: &Arc<Vec<u8>>, password, pages: &[usize]| {
        extract_parallel(bytes, password, pages)
            .into_iter()
            .map(|(p, result)| (p, if p == 1 { Err("synthetic page 2 failure".to_owned()) } else { result }))
            .collect()
    };
    let r = a.text_replace_with(&Args(&json!({ "doc": id.0, "find": "Page", "replace": "Sheet" })), &mut extract).unwrap();
    assert_eq!(r["replaced"], 3, "{r}");
    assert_eq!((r["skipped"].clone(), r["skipped_by"]["refused"].clone()), (json!(1), json!(1)), "{r}");
    let why = r["refusals"][0].as_str().unwrap();
    assert!(why.starts_with("page 2:") && why.contains("synthetic page 2 failure"), "{why}");
    // Replacing the first match stops at an unreadable page before it: nothing is replaced.
    let r =
        a.text_replace_with(&Args(&json!({ "doc": id.0, "find": "Page", "replace": "Sheet", "all": false, "pages": [2, 3] })), &mut extract).unwrap();
    assert_eq!((r["replaced"].clone(), r["changed"].clone(), r["skipped_by"]["refused"].clone()), (json!(0), json!(false), json!(1)), "{r}");
    assert!(r["refusals"][0].as_str().unwrap().starts_with("page 2:"), "{r}");
}

/// A stronger `target_bytes` step whose smaller copy does not reopen ends the attempts, and the
/// smallest copy that did reopen is kept, not dropped with it.
#[test]
fn a_target_step_that_does_not_reopen_keeps_the_copy_that_did() {
    use crate::documents::climb;
    let copy = |n: usize| std::sync::Arc::new(vec![0u8; n]);
    let settings = pdfcraft_engine::optimize::Settings::default();
    let mut sizes = [800, 600, 400].into_iter();
    let mut checked = Vec::new();
    let climbed = climb(
        100,
        &settings,
        (copy(1000), ()),
        |_| Ok((copy(sizes.next().unwrap()), ())),
        // The second step's copy (600 bytes) does not reopen.
        |b| {
            checked.push(b.len());
            b.len() != 600
        },
    )
    .unwrap();
    assert_eq!(climbed.bytes.len(), 800, "the first step's copy, which reopened, is kept");
    assert_eq!(climbed.step, 1);
    assert_eq!(climbed.attempts, 3, "the attempts stop at the copy that did not reopen");
    assert_eq!(checked, [800, 600], "no step runs after it");

    // A step whose copy isn't smaller is not kept, so it needs no check and ends nothing.
    let mut sizes = [1200, 900].into_iter();
    let mut checked = Vec::new();
    let climbed = climb(
        100,
        &settings,
        (copy(1000), ()),
        |_| Ok((copy(sizes.next().unwrap_or(950)), ())),
        |b| {
            checked.push(b.len());
            true
        },
    )
    .unwrap();
    assert_eq!(checked.first(), Some(&900), "the larger copy was not checked: {checked:?}");
    assert_eq!(climbed.bytes.len(), 900);
}
