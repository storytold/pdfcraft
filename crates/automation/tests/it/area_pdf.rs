//! `doc_export_area_pdf`: the saved file holds the area and nothing of what lay outside it.
use std::io::Write as _;
use std::sync::Arc;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use pdfcraft_automation::{Automation, Content};
use pdfcraft_cos::{Document, Object};
use pdfcraft_testkit::Pdf;
use serde_json::{Value, json};

const OUTSIDE_TEXT: &str = "OUTSIDETEXTMARKER";
const INSIDE_TEXT: &str = "INSIDETEXTMARKER";
const OUTSIDE_PIXELS: &[u8] = b"OUTSIDEIMGDATA!!";
const INSIDE_PIXELS: &[u8] = b"INSIDEIMGPIXELS!";

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

fn image(pixels: &[u8]) -> Vec<u8> {
    let data: Vec<u8> = pixels.iter().copied().cycle().take(64).collect();
    let packed = deflate(&data);
    pdfcraft_testkit::stream_obj(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode",
        packed,
    )
}

/// A 400 x 400 page: text, a block and an image inside the area `[20 20 200 380]`, and the same
/// three outside it, with the content, the images and the outside text all compressed.
fn source() -> Vec<u8> {
    let content = format!(
        "BT /F1 14 Tf 40 300 Td ({INSIDE_TEXT}) Tj ET\n\
         BT /F1 14 Tf 230 300 Td ({OUTSIDE_TEXT}) Tj ET\n\
         0.8 0 0 rg 40 150 60 40 re f\n\
         0 0 0.8 rg 250 150 60 40 re f\n\
         q 64 0 0 64 40 40 cm /ImIn Do Q\n\
         q 64 0 0 64 250 40 cm /ImOut Do Q\n"
    );
    Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> \
             /XObject << /ImIn 6 0 R /ImOut 7 0 R >> >> >>",
        )
        .obj(pdfcraft_testkit::stream_obj("/Filter /FlateDecode", deflate(content.as_bytes())))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .obj(image(INSIDE_PIXELS))
        .obj(image(OUTSIDE_PIXELS))
        .build()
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

fn workdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-area-pdf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("in.pdf"), source()).unwrap();
    dir
}

/// The file as stored plus every stream of it decoded: all a reader could recover.
fn recoverable(bytes: &[u8]) -> Vec<u8> {
    let mut all = bytes.to_vec();
    let doc = Document::open(Arc::new(bytes.to_vec())).unwrap();
    for (_, obj) in doc.scan_objects() {
        if let Object::Stream(s) = &*obj
            && let Ok(d) = s.decoded()
        {
            all.extend_from_slice(&d);
        }
    }
    all
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn pixels(a: &mut Automation, doc: u64) -> (usize, usize, Vec<u8>) {
    let (w, h, p) = a.render_pixels(doc, 1, 1.0).unwrap();
    (w as usize, h as usize, p.as_ref().to_vec())
}

#[test]
fn the_saved_area_holds_no_text_or_image_data_from_outside_it() {
    let dir = workdir("outside");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_export_area_pdf", json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": "area.pdf" }));
    assert!(r["glyphs_removed"].as_u64().unwrap() > 0 && r["images_cut"].as_u64().unwrap() > 0, "{r}");

    let source_all = recoverable(&std::fs::read(dir.join("in.pdf")).unwrap());
    for needle in [OUTSIDE_TEXT.as_bytes(), INSIDE_TEXT.as_bytes(), &OUTSIDE_PIXELS[..8], &INSIDE_PIXELS[..8]] {
        assert!(has(&source_all, needle), "the source holds {needle:?} once decoded");
    }
    let saved = recoverable(&std::fs::read(dir.join("area.pdf")).unwrap());
    assert!(!has(&saved, OUTSIDE_TEXT.as_bytes()), "outside text is gone from the saved bytes");
    assert!(!has(&saved, &OUTSIDE_PIXELS[..8]), "outside image data is gone from the saved bytes");
    assert!(has(&saved, INSIDE_TEXT.as_bytes()), "the text inside is still text");
    assert!(has(&saved, &INSIDE_PIXELS[..8]), "the image inside is kept");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_area_draws_as_it_did_on_the_page_and_the_source_is_unchanged() {
    let dir = workdir("render");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_area_pdf", json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": "area.pdf" }));
    let out = ok(&mut a, "doc_open", json!({ "path": "area.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": out }))["pages"].as_array().map(Vec::len), Some(1));

    let (sw, sh, src) = pixels(&mut a, doc);
    let (w, h, got) = pixels(&mut a, out);
    assert_eq!((sw, sh, w, h), (400, 400, 180, 360));
    let differing = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| src[((y + 20) * sw + x + 20) * 4..][..4] != got[(y * w + x) * 4..][..4])
        .count();
    assert_eq!(differing, 0, "the area is drawn as it was on the page");
    assert!(got.as_chunks::<4>().0.iter().any(|p| p[..3] != [255, 255, 255]), "something is drawn");
    assert_eq!(std::fs::read(dir.join("in.pdf")).unwrap(), source(), "the file on disk is unchanged");
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["pages"][0]["width"], 400.0, "the open document is unchanged");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_area_does_not_replace_the_open_document_under_any_name() {
    let dir = workdir("own");
    // Unconfined, a path is used as it was given: where letter case does not matter, or a folder
    // is named and left again, another name is the same file.
    std::fs::create_dir(dir.join("sub")).unwrap();
    let mut free = Automation::new();
    let opened = dir.join("in.pdf");
    let doc = ok(&mut free, "doc_open", json!({ "path": opened }))["doc"].as_u64().unwrap();
    for name in [opened.clone(), dir.join("IN.PDF"), dir.join("sub").join("..").join("in.pdf")].into_iter().filter(|n| n.exists()) {
        let own = free.call("doc_export_area_pdf", &json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": name }));
        assert!(own.is_err(), "{} is the open document's file", name.display());
        assert!(std::fs::read(&opened).unwrap() == source(), "an area does not replace the open document's file");
    }
    // A folder that is not there, named and left again, is created by the write and names the file.
    let missing = dir.join("new").join("..").join("in.pdf");
    let own = free.call("doc_export_area_pdf", &json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": missing }));
    assert!(own.is_err(), "{} is the open document's file", missing.display());
    assert!(!dir.join("new").exists(), "a refused path creates no folder");
    assert!(std::fs::read(&opened).unwrap() == source(), "an area does not replace the open document's file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_document_that_forbids_extraction_gives_no_area_and_bad_areas_are_refused() {
    let dir = workdir("refused");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    for rect in [json!([10, 10, 10, 90]), json!([500, 500, 600, 600]), json!([0, 0, 1]), json!([20, "x", 20, 200, 380]), json!([20, 20, 200, 380, 5])]
    {
        let e = a.call("doc_export_area_pdf", &json!({ "doc": doc, "page": 1, "rect": rect, "path": "bad.pdf" }));
        assert!(e.is_err(), "{rect}");
    }
    assert!(!dir.join("bad.pdf").exists(), "a refused area writes nothing");

    ok(
        &mut a,
        "doc_protect",
        json!({ "doc": doc, "open_password": "open", "permissions_password": "boss", "changes": "any-except-extract", "copy": false }),
    );
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "locked.pdf" }));
    let mut b = Automation::new().with_root(&dir).unwrap();
    let locked = ok(&mut b, "doc_open", json!({ "path": "locked.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    let e = b.call("doc_export_area_pdf", &json!({ "doc": locked, "page": 1, "rect": [20, 20, 200, 380], "path": "stolen.pdf" }));
    assert!(e.is_err(), "extraction is not allowed");
    assert!(!dir.join("stolen.pdf").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rotated_page_is_cut_where_the_rectangle_lies_on_the_displayed_page() {
    let content = "BT /F1 14 Tf 40 300 Td (KEEPMARK) Tj ET\nBT /F1 14 Tf 300 40 Td (DROPMARK) Tj ET\n";
    let rotated = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Rotate 90 /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>")
        .obj(pdfcraft_testkit::stream_obj("", content.as_bytes()))
        .obj("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
        .build();
    let dir = workdir("rotated");
    std::fs::write(dir.join("in.pdf"), rotated).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    // Turned 90 degrees clockwise, KEEPMARK shows at the top right and DROPMARK at the bottom left.
    ok(&mut a, "doc_export_area_pdf", json!({ "doc": doc, "page": 1, "rect": [250, 0, 400, 250], "path": "area.pdf" }));
    let saved = recoverable(&std::fs::read(dir.join("area.pdf")).unwrap());
    assert!(has(&saved, b"KEEPMARK"), "the text in the rectangle as displayed is kept");
    assert!(!has(&saved, b"DROPMARK"), "the text elsewhere on the displayed page is gone");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_comment_that_could_not_be_flattened_is_named_in_the_result() {
    let dir = workdir("unflattened");
    let with_comment = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> /Annots [5 0 R] >>")
        .stream("", " ")
        .obj("<< /Type /Annot /Subtype /FreeText /Rect [30 30 150 60] /DA (0 g /Helv 12 Tf) /Contents <FEFF6B228FCE> /F 4 >>")
        .build();
    std::fs::write(dir.join("in.pdf"), with_comment).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_export_area_pdf", json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": "area.pdf" }));
    assert!(r["flatten_error"].as_str().is_some_and(|e| e.contains("U+6B22")), "{r}");
    assert_eq!(r["comments_flattened"], 0, "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rectangle_with_an_element_that_is_not_a_number_is_refused_not_trimmed() {
    let dir = workdir("rect-types");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    // The first would be [20, 20, 200, 380] with the null dropped.
    for rect in [json!([20, 20, null, 200, 380]), json!([20, 20, "x", 200, 380]), json!([20, 20, 200, "380"]), json!("20 20 200 380")] {
        let e = a.call("doc_export_area_pdf", &json!({ "doc": doc, "page": 1, "rect": rect, "path": "bad.pdf" }));
        assert!(matches!(e, Err(pdfcraft_automation::ToolError::InvalidArgs(_))), "{rect}: {e:?}");
    }
    assert!(!dir.join("bad.pdf").exists(), "a refused rectangle writes nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_export_is_reached_as_the_command_and_published_as_destructive() {
    let dir = workdir("command");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "command_list", json!({ "doc": doc }));
    let cmd = list["commands"].as_array().unwrap().iter().find(|c| c["id"] == "edit.snapshot_area_pdf").unwrap().clone();
    assert_eq!(cmd["tool"], "doc_export_area_pdf", "{cmd}");
    let run = json!({ "id": "edit.snapshot_area_pdf", "params": { "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": "viacmd.pdf" } });
    ok(&mut a, "command_run", run);
    assert!(dir.join("viacmd.pdf").exists(), "the command wrote the area");
    let tools = pdfcraft_automation::tools();
    let t = tools.iter().find(|t| t.name == "doc_export_area_pdf").unwrap();
    assert!(t.destructive, "it replaces an existing file");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_client_is_told_that_saving_an_area_can_replace_a_file() {
    let dir = workdir("replaces");
    std::fs::write(dir.join("area.pdf"), "an earlier file").unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_area_pdf", json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": "area.pdf" }));
    assert!(std::fs::read(dir.join("area.pdf")).unwrap().starts_with(b"%PDF"), "the earlier file was replaced");
    let tool = pdfcraft_automation::tools().into_iter().find(|t| t.name == "doc_export_area_pdf").unwrap();
    assert!(tool.destructive, "so the tool says it can");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_shape_across_the_edge_is_cut_there_and_leaves_no_coordinate_from_outside() {
    // The block runs from x = 150 to 357.5, across the area's edge at 200; a stray move sits beyond it.
    let content = "0 0.6 0 rg 150 100 207.5 60 re f\n0 g 391.25 391.5 m 40 40 20 20 re f\n";
    let crossing = Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 400] /Contents 4 0 R /Resources << >> >>")
        .obj(pdfcraft_testkit::stream_obj("", content.as_bytes()))
        .build();
    let dir = workdir("crossing");
    std::fs::write(dir.join("in.pdf"), crossing).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "in.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_area_pdf", json!({ "doc": doc, "page": 1, "rect": [20, 20, 200, 380], "path": "area.pdf" }));
    let saved = recoverable(&std::fs::read(dir.join("area.pdf")).unwrap());
    for outside in [&b"357.5"[..], b"391.25", b"391.5"] {
        assert!(!has(&saved, outside), "{} is still in the saved file", String::from_utf8_lossy(outside));
    }
    let out = ok(&mut a, "doc_open", json!({ "path": "area.pdf" }))["doc"].as_u64().unwrap();
    let (sw, _, src) = pixels(&mut a, doc);
    let (w, h, got) = pixels(&mut a, out);
    let differing = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| src[((y + 20) * sw + x + 20) * 4..][..4] != got[(y * w + x) * 4..][..4])
        .count();
    assert_eq!(differing, 0, "the part inside is drawn as it was");
    assert!(got.as_chunks::<4>().0.iter().any(|p| p[..3] != [255, 255, 255]), "something is drawn");
    let _ = std::fs::remove_dir_all(&dir);
}
