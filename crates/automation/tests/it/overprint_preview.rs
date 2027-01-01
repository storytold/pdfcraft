//! `view_overprint_preview`: `page_render` draws the page ink by ink, so an ink set to overprint
//! mixes with the one under it instead of knocking it out (ISO 32000-2 §8.6.7), and files that
//! declare PDF/X (§14.11.5) open with the preview on once the default is `pdfx`.

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

/// A 200 pt page in cyan with a magenta square in the middle that overprints it (`/OPM 1`, so
/// the square's zero cyan leaves the cyan under it), and `catalog` added to the catalog.
fn overprint_pdf(catalog: &str) -> Vec<u8> {
    let content = "1 0 0 0 k 0 0 200 200 re f /GS1 gs 0 1 0 0 k 50 50 100 100 re f";
    format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R {catalog} >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ExtGState << /GS1 << /OP true /op true /OPM 1 >> >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    )
    .into_bytes()
}

const PDFX: &str = "/OutputIntents [<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier (Synthetic) >>]";

fn setup(test: &str) -> (PathBuf, Automation) {
    let dir = std::env::temp_dir().join(format!("pdfcraft-overprint-preview-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plain.pdf"), overprint_pdf("")).unwrap();
    std::fs::write(dir.join("pdfx.pdf"), overprint_pdf(PDFX)).unwrap();
    let a = Automation::new().with_root(&dir).unwrap();
    (dir, a)
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args).unwrap().remove(0) {
        Content::Json(v) => v,
        other => panic!("{tool}: expected JSON, got {other:?}"),
    }
}

/// The RGB of the page's middle, inside the magenta square, at 72 dpi.
fn middle(a: &mut Automation, doc: u64) -> [i32; 3] {
    let out = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Some(Content::Png { data, .. }) = out.first() else { panic!("expected a PNG: {out:?}") };
    let img = craft_image_codecs::decode(data).unwrap();
    let (w, rgba) = (img.width(), img.to_rgba8());
    let at = ((100 * w + 100) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2]].map(i32::from)
}

#[test]
fn the_preview_mixes_overprinting_inks_and_switching_it_redraws_the_page() {
    let (dir, mut a) = setup("switch");
    let doc = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    let state = ok(&mut a, "view_overprint_preview", json!({ "doc": doc }));
    assert_eq!(state["on"], false, "a file without a PDF/X output intent opens without it: {state}");
    assert_eq!(state["pdfx"], false);
    let knocked_out = middle(&mut a, doc);
    assert_eq!(ok(&mut a, "view_overprint_preview", json!({ "doc": doc, "on": true }))["on"], true);
    let mixed = middle(&mut a, doc);
    // Magenta alone is bright in red; with the cyan under it kept, the middle prints blue.
    assert!(mixed[0] + 60 < knocked_out[0], "the cyan under the square shows: {knocked_out:?} -> {mixed:?}");
    assert!(mixed[2] > mixed[0] + 60, "cyan and magenta make blue: {mixed:?}");
    ok(&mut a, "view_overprint_preview", json!({ "doc": doc, "on": false }));
    assert_eq!(middle(&mut a, doc), knocked_out, "switching it off draws the page as before");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_switch_is_reachable_as_the_command_view_overprint_preview() {
    let (dir, mut a) = setup("command");
    let doc = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "command_run", json!({ "id": "view.overprint_preview", "params": { "doc": doc, "on": true } }));
    assert_eq!(ok(&mut a, "view_overprint_preview", json!({ "doc": doc }))["on"], true);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pdfx_files_open_with_the_preview_only_once_the_default_says_pdfx() {
    let (dir, mut a) = setup("pdfx");
    let first = ok(&mut a, "doc_open", json!({ "path": "pdfx.pdf" }))["doc"].as_u64().unwrap();
    let state = ok(&mut a, "view_overprint_preview", json!({ "doc": first }));
    assert_eq!((state["on"].clone(), state["pdfx"].clone(), state["default"].clone()), (json!(false), json!(true), json!("never")), "{state}");
    ok(&mut a, "view_overprint_preview", json!({ "doc": first, "default": "pdfx" }));
    let pdfx = ok(&mut a, "doc_open", json!({ "path": "pdfx.pdf" }))["doc"].as_u64().unwrap();
    let state = ok(&mut a, "view_overprint_preview", json!({ "doc": pdfx }));
    assert_eq!((state["on"].clone(), state["pdfx"].clone()), (json!(true), json!(true)), "{state}");
    let plain = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    assert!(middle(&mut a, pdfx)[0] + 60 < middle(&mut a, plain)[0], "only the PDF/X file mixes its inks");
    ok(&mut a, "view_overprint_preview", json!({ "doc": plain, "default": "never" }));
    std::fs::write(dir.join("later.pdf"), overprint_pdf(PDFX)).unwrap();
    let again = ok(&mut a, "doc_open", json!({ "path": "later.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "view_overprint_preview", json!({ "doc": again }))["on"], false, "the default reaches files opened after it");
    let bad = a.call("view_overprint_preview", &json!({ "doc": plain, "default": "sometimes" }));
    assert!(bad.is_err_and(|e| e.to_string().contains("pdfx, always, never")), "a bad default names the good ones");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_rejected_call_changes_neither_setting() {
    let (dir, mut a) = setup("rejected");
    let doc = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    assert!(a.call("view_overprint_preview", &json!({ "doc": doc, "default": "never", "on": "bad" })).is_err());
    let state = ok(&mut a, "view_overprint_preview", json!({ "doc": doc }));
    assert_eq!((state["default"].clone(), state["on"].clone()), (json!("never"), json!(false)), "{state}");
    let _ = std::fs::remove_dir_all(dir);
}
