use std::path::Path;

use pdfcraft_automation::{Automation, Content};
use pdfcraft_engine::Session;
use serde_json::{Value, json};

/// A one-page PDF holding `text`, made in a fresh session.
fn pdf(text: &str) -> Vec<u8> {
    Session::new().create_from_text("Doc", text).unwrap().as_ref().clone()
}

/// Runs `sign_batch` with `args` and returns its report, or the error text.
fn call(auto: &mut Automation, args: Value) -> Result<Value, String> {
    match auto.call("sign_batch", &args).map_err(|e| e.to_string())?.remove(0) {
        Content::Json(value) => Ok(value),
        _ => panic!("expected a report"),
    }
}

/// A folder with a test digital ID (a low key derivation count keeps opening it fast) and some PDFs.
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let id = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sign/tests/data/ec-p256.p12");
    std::fs::copy(id, dir.path().join("id.p12")).unwrap();
    std::fs::create_dir_all(dir.path().join("in/sub")).unwrap();
    std::fs::write(dir.path().join("in/a.pdf"), pdf("first")).unwrap();
    std::fs::write(dir.path().join("in/sub/b.PDF"), pdf("second")).unwrap();
    std::fs::write(dir.path().join("in/notes.txt"), "not a pdf").unwrap();
    dir
}

/// The arguments of a recursive run over `in` into `out` with the test ID, plus `extra`.
fn args(extra: Value) -> Value {
    let mut base = json!({"paths": ["in"], "out_dir": "out", "id": "id.p12", "password": "test", "recursive": true});
    base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    base
}

/// The signatures of a written file, validated by opening it in a fresh session.
fn signatures(auto: &mut Automation, path: &Path) -> Vec<Value> {
    let opened = auto.call("doc_open", &json!({"path": path.to_str().unwrap()})).unwrap().remove(0);
    let Content::Json(opened) = opened else { panic!("expected json") };
    let doc = opened["doc"].clone();
    let Content::Json(list) = auto.call("sign_list", &json!({"doc": doc})).unwrap().remove(0) else { panic!("expected json") };
    auto.call("doc_close", &json!({"doc": doc, "discard_changes": true})).unwrap();
    list["signatures"].as_array().unwrap().clone()
}

#[test]
fn signs_every_pdf_keeping_paths_and_leaving_sources_alone() {
    let dir = workspace();
    let before = std::fs::read(dir.path().join("in/a.pdf")).unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let report = call(&mut auto, args(json!({"reason": "Aprovado", "location": "Brasília"}))).unwrap();
    assert_eq!((report["completed"].clone(), report["failed"].clone(), report["skipped"].clone()), (json!(2), json!(0), json!(1)), "{report}");
    assert_eq!(std::fs::read(dir.path().join("in/a.pdf")).unwrap(), before, "the source must not change");
    assert!(auto.session().docs().is_empty(), "a batch must not touch the caller's tabs");
    for name in ["a.pdf", "sub/b.pdf"] {
        let sigs = signatures(&mut auto, &dir.path().join("out").join(name));
        assert_eq!(sigs.len(), 1, "{name}: {sigs:?}");
        assert_eq!(sigs[0]["signed"], true);
        assert_eq!(sigs[0]["reason"], "Aprovado");
        assert_eq!(sigs[0]["location"], "Brasília");
        assert_eq!(sigs[0]["sub_filter"], "ETSI.CAdES.detached");
        assert_ne!(sigs[0]["status"], "invalid", "{name}: {sigs:?}");
    }
    assert!(!dir.path().join("out/notes.pdf").exists());
}

#[test]
fn never_replaces_an_existing_output_and_a_rerun_signs_the_sources_again() {
    let dir = workspace();
    std::fs::create_dir_all(dir.path().join("out")).unwrap();
    std::fs::write(dir.path().join("out/a.pdf"), b"precious").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let report = call(&mut auto, args(json!({"paths": ["in/a.pdf"]}))).unwrap();
    assert_eq!(report["completed"], 1, "{report}");
    assert_eq!(std::fs::read(dir.path().join("out/a.pdf")).unwrap(), b"precious");
    assert_eq!(signatures(&mut auto, &dir.path().join("out/a (2).pdf")).len(), 1);
}

#[test]
fn a_broken_file_fails_alone_unless_stop_on_error_is_set() {
    let dir = workspace();
    std::fs::write(dir.path().join("in/0-broken.pdf"), b"not really a pdf").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let report = call(&mut auto, args(json!({}))).unwrap();
    assert_eq!((report["completed"].clone(), report["failed"].clone()), (json!(2), json!(1)), "{report}");
    assert!(!dir.path().join("out/0-broken.pdf").exists());

    let stopped = call(&mut auto, args(json!({"out_dir": "out2", "stop_on_error": true}))).unwrap();
    assert_eq!((stopped["completed"].clone(), stopped["failed"].clone(), stopped["stopped"].clone()), (json!(0), json!(1), json!(true)), "{stopped}");
    assert!(!dir.path().join("out2/a.pdf").exists(), "files after the error are not signed");
}

#[test]
fn a_wrong_password_signs_nothing() {
    let dir = workspace();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let error = call(&mut auto, args(json!({"password": "wrong"}))).unwrap_err();
    assert!(error.contains("password"), "{error}");
    assert!(!dir.path().join("out").exists());
}

#[test]
fn a_rectangle_makes_visible_signatures_and_a_bad_one_is_refused_per_file() {
    let dir = workspace();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let report = call(&mut auto, args(json!({"rect": [50, 50, 250, 110], "page": 9}))).unwrap();
    assert_eq!(report["completed"], 2, "a page past the end falls back to the last page: {report}");
    for name in ["a.pdf", "sub/b.pdf"] {
        let sigs = signatures(&mut auto, &dir.path().join("out").join(name));
        assert_eq!(sigs[0]["visible"], true, "{sigs:?}");
    }
    for rect in [json!([10, 10, 11, 11]), json!([1e300, 0.0, 1.1e300, 100.0])] {
        let refused = call(&mut auto, args(json!({"out_dir": "out2", "rect": rect}))).unwrap();
        assert_eq!((refused["completed"].clone(), refused["failed"].clone()), (json!(0), json!(2)), "{refused}");
    }
}

#[test]
fn certify_levels_and_input_checks() {
    let dir = workspace();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let report = call(&mut auto, args(json!({"certify": "form_fill", "paths": ["in/a.pdf"]}))).unwrap();
    assert_eq!(report["completed"], 1, "{report}");
    assert_eq!(signatures(&mut auto, &dir.path().join("out/a.pdf"))[0]["certify"], 2);
    assert!(call(&mut auto, args(json!({"certify": "everything"}))).is_err());
    assert!(call(&mut auto, args(json!({"paths": []}))).is_err());
    assert!(call(&mut auto, args(json!({"paths": ["../outside"]}))).is_err());
    assert!(call(&mut auto, args(json!({"out_dir": "../outside"}))).is_err());
    assert!(call(&mut auto, args(json!({"id": "missing.p12"}))).is_err());
}

#[test]
fn a_step_with_a_failed_file_fails_the_command_batch() {
    let dir = workspace();
    std::fs::write(dir.path().join("in/0-broken.pdf"), b"not really a pdf").unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let step = |out: &str| json!({"id": "sign.digital", "params": args(json!({"out_dir": out}))});
    let Content::Json(report) = auto.call("command_batch", &json!({"steps": [step("out"), step("out2")]})).unwrap().remove(0) else {
        panic!("expected json")
    };
    assert_eq!((report["completed"].clone(), report["failed"].clone()), (json!(0), json!(1)), "{report}");
    assert!(!dir.path().join("out2").exists(), "the next step does not run");
}

#[cfg(unix)]
#[test]
fn a_linked_folder_under_out_dir_is_not_written_through() {
    let dir = workspace();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("out")).unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("out/sub")).unwrap();
    // No root: the containment in out_dir is all that holds the output.
    let mut auto = Automation::new();
    let path = |p: &str| dir.path().join(p).to_str().unwrap().to_string();
    let report = call(&mut auto, args(json!({"paths": [path("in")], "out_dir": path("out"), "id": path("id.p12")}))).unwrap();
    assert_eq!((report["completed"].clone(), report["failed"].clone()), (json!(1), json!(1)), "{report}");
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_colon_in_an_input_name_does_not_reach_the_output_name() {
    let dir = workspace();
    std::fs::write(dir.path().join("in/c:d.pdf"), pdf("colon")).unwrap();
    let mut auto = Automation::new().with_root(dir.path()).unwrap();
    let report = call(&mut auto, args(json!({"paths": ["in/c:d.pdf"]}))).unwrap();
    assert_eq!(report["completed"], 1, "{report}");
    assert!(dir.path().join("out/c_d.pdf").is_file(), "{report}");
    assert!(!dir.path().join("out/c:d.pdf").exists());
}

#[cfg(unix)]
#[test]
fn a_doc_batch_preview_refuses_what_the_run_would_refuse() {
    let dir = workspace();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("out")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), dir.path().join("out/sub")).unwrap();
    let mut auto = Automation::new();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
    let preview = json!({"paths": [path("in")], "out_dir": path("out"), "recursive": true, "dry_run": true, "steps": ["optimize"]});
    let Content::Json(report) = auto.call("doc_batch", &preview).unwrap().remove(0) else { panic!("expected json") };
    assert_eq!(report["failed"], 1, "{report}");
}
