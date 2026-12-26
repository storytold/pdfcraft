//! `view_simulation_profile`: `page_render` shows the page through an ICC profile, from a file or
//! the document's output intent, and only the view changes.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use craft_cms::Builtin;
use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

/// A red 40 × 40 page, with a grey output intent when `intent` is set.
fn red_page(intent: bool) -> Vec<u8> {
    let content = "1 0 0 rg 0 0 40 40 re f";
    let catalog =
        if intent { "/OutputIntents[<</Type/OutputIntent/S/GTS_PDFX/OutputConditionIdentifier(grey)/DestOutputProfile 5 0 R>>]" } else { "" };
    let mut hex = String::new();
    for byte in Builtin::SGray.profile().to_bytes().iter() {
        let _ = write!(hex, "{byte:02x}");
    }
    format!(
        "%PDF-1.7\n1 0 obj<</Type/Catalog/Pages 2 0 R{catalog}>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 40 40]>>endobj\n\
         3 0 obj<</Type/Page/Parent 2 0 R/Contents 4 0 R>>endobj\n4 0 obj<</Length {}>>stream\n{content}\nendstream endobj\n\
         5 0 obj<</N 1/Filter/ASCIIHexDecode/Length {}>>stream\n{hex}>\nendstream endobj\ntrailer<</Root 1 0 R>>\n%%EOF",
        content.len(),
        hex.len() + 1,
    )
    .into_bytes()
}

/// A directory per call site: tests run as threads of one process.
#[track_caller]
fn workdir() -> PathBuf {
    let caller = std::panic::Location::caller().line();
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-simulation-{}-{caller}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plain.pdf"), red_page(false)).unwrap();
    std::fs::write(dir.join("intent.pdf"), red_page(true)).unwrap();
    std::fs::write(dir.join("press.icc"), Builtin::CoatedCmyk.profile().to_bytes().as_slice()).unwrap();
    std::fs::write(dir.join("broken.icc"), b"not a profile").unwrap();
    dir
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args).unwrap_or_else(|e| panic!("{tool} {args}: {e}")).remove(0) {
        Content::Json(v) => v,
        other => panic!("{tool}: expected JSON, got {other:?}"),
    }
}

fn refused(a: &mut Automation, args: Value, why: &str) {
    let e = a.call("view_simulation_profile", &args).unwrap_err().to_string();
    assert!(e.contains(why), "{args}: {e}");
}

fn first_pixel(a: &mut Automation, doc: u64) -> [u8; 4] {
    let (_, _, rgba) = a.render_pixels(doc, 1, 1.0).unwrap();
    rgba[..4].try_into().unwrap()
}

fn open(a: &mut Automation, path: &str) -> u64 {
    ok(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap()
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap()
}

#[test]
fn a_profile_changes_only_the_view_and_none_restores_it() {
    let dir = workdir();
    let mut a = auto(&dir);
    let doc = open(&mut a, "plain.pdf");
    let render = |a: &mut Automation| a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let png = |c: &[Content]| match &c[0] {
        Content::Png { data, .. } => data.clone(),
        other => panic!("{other:?}"),
    };
    let off = png(&render(&mut a));
    let own = first_pixel(&mut a, doc);

    let echo = ok(&mut a, "view_simulation_profile", json!({ "doc": doc, "profile": "press.icc" }));
    assert_eq!(echo["profile"], "file");
    let shown = first_pixel(&mut a, doc);
    assert_ne!(shown, own, "screen red is out of a press's gamut");
    assert!(shown[0] > shown[1] && shown[0] > shown[2], "and still red: {shown:?}");
    assert_ne!(png(&render(&mut a)), off);
    assert_eq!(ok(&mut a, "doc_list", json!({}))["documents"][0]["dirty"], json!(false));

    ok(&mut a, "view_simulation_profile", json!({ "doc": doc, "profile": "none" }));
    assert_eq!(png(&render(&mut a)), off, "byte for byte as before");
}

#[test]
fn the_output_intent_is_simulated_when_the_document_has_one() {
    let dir = workdir();
    let mut a = auto(&dir);
    let doc = open(&mut a, "intent.pdf");
    let echo = ok(&mut a, "view_simulation_profile", json!({ "doc": doc, "profile": "output-intent" }));
    assert_eq!(echo["profile"], "output-intent");
    let [r, g, b, _] = first_pixel(&mut a, doc);
    assert!(r.abs_diff(g) <= 1 && g.abs_diff(b) <= 1, "a grey intent shows red as grey: {r} {g} {b}");

    let plain = open(&mut a, "plain.pdf");
    refused(&mut a, json!({ "doc": plain, "profile": "output-intent" }), "no output intent");
}

#[test]
fn a_bad_or_unreachable_profile_is_refused_and_nothing_changes() {
    let dir = workdir();
    let mut a = auto(&dir);
    let doc = open(&mut a, "plain.pdf");
    let own = first_pixel(&mut a, doc);
    refused(&mut a, json!({ "doc": doc, "profile": "broken.icc" }), "ICC");
    refused(&mut a, json!({ "doc": doc, "profile": "missing.icc" }), "missing.icc");
    refused(&mut a, json!({ "doc": doc, "profile": "../outside.icc" }), "outside");
    assert_eq!(first_pixel(&mut a, doc), own);
}

#[test]
fn each_test_gets_its_own_directory() {
    let first = workdir();
    let second = workdir();
    assert_ne!(first, second);
    assert!(first.join("press.icc").exists(), "one test's set-up leaves another's files");
}

#[test]
fn the_view_menu_commands_run_headless() {
    let mut a = Automation::new();
    let dir = workdir();
    let doc = ok(&mut a, "doc_open", json!({ "path": dir.join("intent.pdf") }))["doc"].clone();
    for (id, profile) in [("view.simulation.output_intent", "output-intent"), ("view.simulation.none", "none")] {
        let got = ok(&mut a, "command_run", json!({ "id": id, "params": { "doc": doc, "profile": profile } }));
        assert_eq!(got["profile"], profile, "{got}");
        let approximate = got["note"].as_str().is_some_and(|n| n.starts_with("Approximate"));
        assert_eq!(approximate, profile != "none", "{got}");
    }
}

#[test]
fn simulation_command_aliases_reject_other_profiles() {
    let dir = workdir();
    let mut a = auto(&dir);
    let doc = open(&mut a, "intent.pdf");
    for (id, selector, other) in [("view.simulation.none", "none", "output-intent"), ("view.simulation.output_intent", "output-intent", "none")] {
        for profile in [other, "press.icc"] {
            let result = a.call("command_run", &json!({ "id": id, "params": { "doc": doc, "profile": profile } }));
            let error = result.unwrap_err().to_string();
            assert!(error.contains(&format!("params.profile to be {selector:?}")), "{id} with {profile}: {error}");
        }
        let matching = ok(&mut a, "command_run", json!({ "id": id, "params": { "doc": doc, "profile": selector } }));
        assert_eq!(matching["profile"], selector);
    }
    let file = ok(
        &mut a,
        "command_run",
        json!({
            "id": "view.simulation.file",
            "params": { "doc": doc, "profile": "press.icc" }
        }),
    );
    assert_eq!(file["profile"], "file");
}
