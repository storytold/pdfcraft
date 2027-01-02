//! `page_render` and `doc_compare_overlay` report the renderer's warnings next to the PNG, so a
//! headless caller can tell that a picture is incomplete or approximate, as `pdfcraft-cli render`
//! can (#4340).

use std::path::PathBuf;

use pdfcraft_automation::{Automation, Content};
use serde_json::{Value, json};

/// The warning a colour that falls back gives, worded as `pdfcraft-cli render` prints it.
const FALLBACK: &str = "a colour that could not be computed was painted in a fallback colour";

/// A one-page 200 × 200 pt PDF that draws `content`, with the colour space `CS1` defined as
/// `[/DeviceN [/Spot1 /Spot2] /DeviceRGB 5 0 R]` and object 5 a calculator function `program`.
fn devicen_pdf(content: &str, program: &str) -> Vec<u8> {
    format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /ColorSpace << /CS1 [/DeviceN [/Spot1 /Spot2] /DeviceRGB 5 0 R] >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /FunctionType 4 /Domain [0 1 0 1] /Range [0 1 0 1 0 1] /Length {} >> stream\n{program}\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len(),
        program.len()
    )
    .into_bytes()
}

/// A page whose colour falls back: the tint transform pops more than it is given, so it can't be
/// evaluated (the renderer's own test of the warning uses the same function).
fn fallback_pdf() -> Vec<u8> {
    devicen_pdf("/CS1 cs 0.5 0.5 scn 0 0 100 100 re f", "{ pop pop pop }")
}

/// The same page with a tint transform that works: nothing to warn about.
fn clean_pdf() -> Vec<u8> {
    devicen_pdf("/CS1 cs 0.5 0.5 scn 0 0 100 100 re f", "{ pop pop 0 0 0 }")
}

/// A fresh folder holding `fallback.pdf` and `clean.pdf`, and an automation rooted there.
fn setup(test: &str) -> (PathBuf, Automation) {
    let dir = std::env::temp_dir().join(format!("pdfcraft-render-warnings-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fallback.pdf"), fallback_pdf()).unwrap();
    std::fs::write(dir.join("clean.pdf"), clean_pdf()).unwrap();
    let a = Automation::new().with_root(&dir).unwrap();
    (dir, a)
}

fn open(a: &mut Automation, path: &str) -> u64 {
    match a.call("doc_open", &json!({ "path": path })).unwrap().remove(0) {
        Content::Json(v) => v["doc"].as_u64().unwrap(),
        other => panic!("expected JSON: {other:?}"),
    }
}

#[test]
fn page_render_lists_the_warnings_after_the_png() {
    let (dir, mut a) = setup("fallback");
    let doc = open(&mut a, "fallback.pdf");
    let out = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    assert_eq!(out.len(), 2, "the PNG and the warnings: {out:?}");
    assert!(matches!(out[0], Content::Png { width: 200, height: 200, .. }), "the image comes first, as before");
    let Content::Json(report) = &out[1] else { panic!("expected the warnings as JSON: {:?}", out[1]) };
    assert_eq!(report["page"], 1, "the page is 1-based, like the argument");
    assert_eq!(report["warnings"], json!([FALLBACK]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn render_preview_lists_the_warnings_after_the_png_too() {
    let (dir, mut a) = setup("preview");
    let doc = open(&mut a, "fallback.pdf");
    let out = a.call("render_preview", &json!({ "doc": doc, "max_side": 64 })).unwrap();
    assert!(matches!(out.first(), Some(Content::Png { width: 64, height: 64, .. })), "{out:?}");
    let Some(Content::Json(report)) = out.get(1) else { panic!("expected the warnings as JSON: {out:?}") };
    assert_eq!(report["page"], 1, "the page defaults to the first");
    assert_eq!(report["warnings"], json!([FALLBACK]));
    let clean = open(&mut a, "clean.pdf");
    assert_eq!(a.call("render_preview", &json!({ "doc": clean })).unwrap().len(), 1, "a clean page gives the PNG alone");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_clean_page_renders_to_the_png_alone() {
    let (dir, mut a) = setup("clean");
    let fallback = open(&mut a, "fallback.pdf");
    let clean = open(&mut a, "clean.pdf");
    // The warning of one render doesn't carry over to the next, nor to another document.
    a.call("page_render", &json!({ "doc": fallback, "page": 1, "dpi": 72 })).unwrap();
    let out = a.call("page_render", &json!({ "doc": clean, "page": 1, "dpi": 72 })).unwrap();
    assert_eq!(out.len(), 1, "no warnings, no extra part: {out:?}");
    assert!(matches!(out[0], Content::Png { .. }));
    let again = a.call("page_render", &json!({ "doc": fallback, "page": 1, "dpi": 72 })).unwrap();
    assert_eq!(again.len(), 2, "a cached renderer still reports the page's warning: {again:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// An image whose Indexed lookup table is too short (ISO 32000-2 §8.6.6.3) is drawn recovered, and
/// `page_render` says so in the words `pdfcraft-cli render` prints.
#[test]
fn page_render_reports_a_recovered_malformed_indexed_image() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-render-warnings-indexed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let content = "q 200 0 0 200 0 0 cm /Im Do Q";
    // hival 7 over DeviceRGB needs 24 bytes; the table holds 6.
    let pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /XObject /Subtype /Image /Width 2 /Height 1 /BitsPerComponent 8 /ColorSpace [/Indexed /DeviceRGB 7 <FF0000 00FF00>] /Filter /ASCIIHexDecode /Length 5 >> stream\n0001>\nendstream endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
        content.len()
    );
    std::fs::write(dir.join("indexed.pdf"), pdf).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = open(&mut a, "indexed.pdf");
    let out = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Some(Content::Json(report)) = out.get(1) else { panic!("expected the warnings as JSON: {out:?}") };
    assert_eq!(report["warnings"], json!(["an image with a malformed Indexed colour table may be drawn wrongly or not at all"]));
    let _ = std::fs::remove_dir_all(dir);
}

/// The warning a page left incomplete gives, worded as `pdfcraft-cli render` prints it.
const INCOMPLETE: &str =
    "content past the page's safety budget, or a JBIG2 image or mask past a decoder limit with the picture it masks, was skipped";

/// A PDF with the pages `kids`: object 3 draws a picture whose JBIG2 soft mask is past one of the
/// decoder's limits, so it is left out (#6722), and object 7 is blank.
fn incomplete_pdf(kids: &str) -> Vec<u8> {
    // One JBIG2 segment (ISO 14492 §7.4.8): the information of a page 65,536 columns wide, a
    // column past the decoder's bound on a side, as the mask's dictionary says too.
    let mut mask = vec![0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19];
    mask.extend_from_slice(&65536u32.to_be_bytes());
    mask.extend_from_slice(&2u32.to_be_bytes());
    mask.extend_from_slice(&[0; 11]); // resolution, flags, striping
    let content = "q 200 0 0 200 0 0 cm /Im Do Q";
    let mut pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [{kids}] /Count {} >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /SMask 6 0 R /Length 1 >> stream\n\0\nendstream endobj\n\
         7 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >> endobj\n\
         6 0 obj << /Type /XObject /Subtype /Image /Width 65536 /Height 2 /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /JBIG2Decode /Length {} >> stream\n",
        kids.matches('R').count(),
        content.len(),
        mask.len()
    )
    .into_bytes();
    pdf.extend_from_slice(&mask);
    pdf.extend_from_slice(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF");
    pdf
}

/// A picture left out for its JBIG2 mask is said by `page_render`, in the words
/// `pdfcraft-cli render` prints.
#[test]
fn page_render_says_a_picture_was_left_out_for_its_jbig2_mask() {
    let (dir, mut a) = setup("jbig2-mask");
    std::fs::write(dir.join("mask.pdf"), incomplete_pdf("3 0 R")).unwrap();
    let doc = open(&mut a, "mask.pdf");
    let out = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Some(Content::Json(report)) = out.get(1) else { panic!("expected the warnings as JSON: {out:?}") };
    assert_eq!(
        report["warnings"],
        json!(["content past the page's safety budget, or a JBIG2 image or mask past a decoder limit with the picture it masks, was skipped"])
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A JBIG2 image drawn on its own that one of the decoder's limits refuses isn't drawn, and
/// `page_render` says the page is incomplete rather than returning a white page with nothing said
/// (PDFBOX-6263's page drew white so, with no warning).
#[test]
fn page_render_says_a_jbig2_image_past_a_decoder_limit_was_left_out() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-render-warnings-jbig2-image-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // One JBIG2 segment (ISO 14492 §7.4.8): the information of a page 65,536 columns wide, a
    // column past the decoder's bound on a side, as the image's dictionary says too.
    let mut image = vec![0, 0, 0, 0, 48, 0, 1, 0, 0, 0, 19];
    image.extend_from_slice(&65536u32.to_be_bytes());
    image.extend_from_slice(&2u32.to_be_bytes());
    image.extend_from_slice(&[0; 11]); // resolution, flags, striping
    let content = "q 200 0 0 200 0 0 cm /Im Do Q";
    let mut pdf = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
         2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << /XObject << /Im 5 0 R >> >> /Contents 4 0 R >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /XObject /Subtype /Image /Width 65536 /Height 2 /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /JBIG2Decode /Length {} >> stream\n",
        content.len(),
        image.len()
    )
    .into_bytes();
    pdf.extend_from_slice(&image);
    pdf.extend_from_slice(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF");
    std::fs::write(dir.join("image.pdf"), pdf).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = open(&mut a, "image.pdf");
    let out = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Some(Content::Json(report)) = out.get(1) else { panic!("expected the warnings as JSON: {out:?}") };
    assert_eq!(
        report["warnings"],
        json!(["content past the page's safety budget, or a JBIG2 image or mask past a decoder limit with the picture it masks, was skipped"])
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// An overlay with a page drawn incomplete says which revision and which page, since what is
/// missing from one revision reads as a change.
#[test]
fn doc_compare_overlay_names_the_revision_and_page_drawn_incomplete() {
    let (dir, mut a) = setup("overlay-incomplete");
    std::fs::write(dir.join("mask.pdf"), incomplete_pdf("7 0 R 3 0 R")).unwrap();
    let mask = open(&mut a, "mask.pdf");
    let clean = open(&mut a, "clean.pdf");
    let mut warnings = |new: u64, page: u64, old: u64, other_page: u64| {
        let args = json!({ "doc": new, "page": page, "other": old, "other_page": other_page, "dpi": 72 });
        let mut out = a.call("doc_compare_overlay", &args).unwrap();
        let Some(Content::Json(report)) = out.pop() else { panic!("expected the report as JSON") };
        assert!(matches!(out.first(), Some(Content::Png { .. })), "the image still comes");
        report["warnings"].clone()
    };
    assert_eq!(warnings(clean, 1, mask, 2), json!([format!("old file, page 2: {INCOMPLETE}")]));
    assert_eq!(warnings(mask, 2, clean, 1), json!([format!("new file, page 2: {INCOMPLETE}")]));
    assert_eq!(warnings(clean, 1, mask, 1), json!([]), "a page drawn whole has nothing to say");
    let _ = std::fs::remove_dir_all(dir);
}

/// Over MCP the warnings are a text block after the image and the call's `structuredContent`.
#[cfg(feature = "mcp")]
#[test]
fn mcp_page_render_carries_the_warnings_as_structured_content() {
    use pdfcraft_automation::mcp::McpServer;
    let (dir, a) = setup("mcp");
    let mut s = McpServer::new(a);
    let mut rpc = |id: u64, method: &str, params: Value| -> Value {
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
        serde_json::from_str(&s.handle_line(&line).expect("a reply")).unwrap()
    };
    rpc(1, "initialize", json!({}));
    rpc(2, "tools/call", json!({ "name": "doc_open", "arguments": { "path": "fallback.pdf" } }));
    let reply = rpc(3, "tools/call", json!({ "name": "page_render", "arguments": { "doc": 1, "page": 1 } }));
    let result = &reply["result"];
    assert_eq!(result["isError"], false, "{reply}");
    assert_eq!(result["content"][0]["type"], "image");
    assert_eq!(result["content"][1]["type"], "text");
    assert_eq!(result["structuredContent"]["warnings"], json!([FALLBACK]));
    let _ = std::fs::remove_dir_all(dir);
}
