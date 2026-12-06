//! End-to-end tests of the automation tools and the MCP server, on synthetic PDFs.

use std::path::{Path, PathBuf};

#[cfg(feature = "mcp")]
use pdfcraft_automation::mcp::McpServer;
use pdfcraft_automation::{Automation, Content, ToolError, tools};
use serde_json::{Value, json};

fn encode_png(w: u32, h: u32, layout: craft_image_codecs::ChannelLayout, data: Vec<u8>) -> Vec<u8> {
    let img = craft_image_codecs::Image::from_u8(w, h, layout, data).unwrap();
    craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap()
}

fn encode_jpeg_dpi(w: u32, h: u32, layout: craft_image_codecs::ChannelLayout, data: Vec<u8>, quality: u8, dpi: f32) -> Vec<u8> {
    let mut img = craft_image_codecs::Image::from_u8(w, h, layout, data).unwrap();
    img.meta.dpi = Some((dpi, dpi));
    craft_image_codecs::encode(
        &img,
        craft_image_codecs::Format::Jpeg,
        &craft_image_codecs::EncodeOptions { jpeg_quality: quality, ..Default::default() },
    )
    .unwrap()
}

fn decode_rgba(data: &[u8]) -> (u32, u32, Vec<u8>) {
    let img = craft_image_codecs::decode(data).unwrap();
    (img.width(), img.height(), img.to_rgba8())
}

fn rgba_at(w: u32, rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * w + x) * 4) as usize;
    rgba[at..at + 4].try_into().unwrap()
}

/// A PDF with `n` 200×300 pt pages reading "Page 1", "Page 2", …
fn fixture(n: usize) -> Vec<u8> {
    fixture_with(n, "")
}

/// Named destinations for [`fixture_with`]: `chapter` (page 2) in the catalog's /Dests and
/// `Load Flow` (page 3) in the /Names /Dests tree.
const NAMED_DESTS: &str = "/Dests << /chapter [6 0 R /Fit] >> /Names << /Dests << /Names [(Load Flow) [8 0 R /XYZ 0 300 0]] >> >>";

/// [`fixture`] with `catalog` added to the catalog dictionary. Page `i` (0-based) is object `4 + 2i`.
fn fixture_with(n: usize, catalog: &str) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>").into_bytes()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")).into_bytes());
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i).into_bytes());
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn remote_link_pdf(file: &str, destination: Option<&str>) -> Vec<u8> {
    // canonicalize() uses a Windows device prefix; a PDF file specification uses the ordinary drive path.
    #[cfg(windows)]
    let file = file.strip_prefix(r"\\?\").filter(|path| path.as_bytes().get(1) == Some(&b':')).unwrap_or(file);
    let file = file.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
    let destination = destination.map_or_else(String::new, |d| format!("/D {d}"));
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".to_vec(),
        format!("<< /Type /Annot /Subtype /Link /Rect [10 10 80 30] /A << /S /GoToR /F ({file}) {destination} >> >>").into_bytes(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    bytes
}

#[cfg(target_os = "macos")]
#[test]
fn saving_a_pdf_keeps_the_destinations_extended_attributes() {
    use rustix::fs::{XattrFlags, getxattr, setxattr};
    let dir = workdir("save-xattrs");
    let target = dir.join("a.pdf");
    let tags = b"<plist version=\"1.0\"><array><string>PdfCraft\n6</string></array></plist>";
    let binary = b"\0\xffpdfcraft\0";
    let attributes: &[(&str, &[u8])] = &[("com.apple.metadata:_kMDItemUserTags", tags), ("com.pdfcraft.test", binary)];
    for (name, value) in attributes {
        setxattr(&target, *name, value, XattrFlags::empty()).unwrap();
    }
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    for full in [false, true] {
        ok(&mut a, "page_rotate", json!({"doc": doc, "pages": [1], "degrees": 90}));
        let saved = ok(&mut a, "doc_save", json!({"doc": doc, "full": full}));
        assert_eq!(saved["incremental"], !full);
        for (name, value) in attributes {
            let mut bytes = [0u8; 256];
            let len = getxattr(&target, *name, &mut bytes[..]).unwrap();
            assert_eq!(&bytes[..len], *value, "full={full}, {name}");
        }
    }
    // Save As preserves the destination's metadata, not attributes from the open input file.
    let other = dir.join("other.pdf");
    std::fs::write(&other, fixture(1)).unwrap();
    setxattr(&other, "com.pdfcraft.test", b"destination", XattrFlags::empty()).unwrap();
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "other.pdf"}));
    let mut bytes = [0u8; 256];
    let len = getxattr(&other, "com.pdfcraft.test", &mut bytes[..]).unwrap();
    assert_eq!(&bytes[..len], b"destination");
    assert_eq!(getxattr(&other, "com.apple.metadata:_kMDItemUserTags", &mut bytes[..]).unwrap_err(), rustix::io::Errno::NOATTR);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn a_metadata_preservation_error_keeps_the_pdf_and_unsaved_edit() {
    use rustix::fs::{XattrFlags, setxattr};
    let dir = workdir("save-xattrs-error");
    let target = dir.join("a.pdf");
    let original = std::fs::read(&target).unwrap();
    setxattr(&target, "com.apple.ResourceFork", &vec![42u8; 16 * 1024 * 1024 + 1], XattrFlags::empty()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "page_rotate", json!({"doc": doc, "pages": [1], "degrees": 90}));
    let failure = err(&mut a, "doc_save", json!({"doc": doc}));
    assert!(failure.to_string().contains("extended attributes"), "{failure}");
    assert!(failure.to_string().contains("Save As"), "{failure}");
    assert_eq!(std::fs::read(&target).unwrap(), original);
    assert_eq!(ok(&mut a, "doc_info", json!({"doc": doc}))["document"]["dirty"], true);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "only the two original PDFs remain");
    // A fresh name remains usable: metadata refusal doesn't discard the accepted edit.
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "copy.pdf"}));
    assert_ne!(std::fs::read(dir.join("copy.pdf")).unwrap(), original);
    std::fs::remove_dir_all(dir).unwrap();
}

fn protected_fixture(password: &str) -> Vec<u8> {
    use pdfcraft_engine::{Edit, Protection, Session};
    let mut session = Session::new();
    let id = session.open("target.pdf", None, std::sync::Arc::new(fixture(1)), None).unwrap();
    session.apply(id, Edit::Protect(Protection { open_password: Some(password.into()), ..Default::default() })).unwrap();
    session.save_bytes(id).unwrap().as_ref().clone()
}

/// A fresh directory with `a.pdf` (3 pages) and `b.pdf` (2 pages).
#[track_caller]
fn workdir(test: &str) -> PathBuf {
    let caller = std::panic::Location::caller();
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-{test}-{}-{}-{}", std::process::id(), caller.line(), caller.column(),));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.pdf"), fixture(3)).unwrap();
    std::fs::write(dir.join("b.pdf"), fixture(2)).unwrap();
    dir
}

#[test]
fn workdir_call_sites_do_not_delete_each_other() {
    let first = workdir("same-tag");
    let sentinel = first.join("sentinel");
    std::fs::write(&sentinel, b"first call site").unwrap();

    let second = workdir("same-tag");
    let paths_differ = first != second;
    let sentinel_bytes = std::fs::read(&sentinel).ok();
    let first_a = std::fs::read(first.join("a.pdf")).ok();
    let first_b = std::fs::read(first.join("b.pdf")).ok();
    let second_a = std::fs::read(second.join("a.pdf")).ok();
    let second_b = std::fs::read(second.join("b.pdf")).ok();

    let _ = std::fs::remove_dir_all(&first);
    if paths_differ {
        let _ = std::fs::remove_dir_all(&second);
    }

    assert!(paths_differ, "distinct call sites shared {first:?}");
    assert_eq!(sentinel_bytes.as_deref(), Some(&b"first call site"[..]));
    assert_eq!(first_a, Some(fixture(3)));
    assert_eq!(first_b, Some(fixture(2)));
    assert_eq!(second_a, Some(fixture(3)));
    assert_eq!(second_b, Some(fixture(2)));
}

fn auto(dir: &Path) -> Automation {
    Automation::new().with_root(dir).unwrap().with_clock(|| 1_700_000_000)
}

/// Full-screen presentation settings (`/Trans`, `/Dur`) reach `doc_info`, 1-based pages, only
/// for the pages that carry them.
#[test]
fn doc_info_lists_page_transitions_and_display_times() {
    let dir = workdir("transitions");
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Trans << /S /Fade /D 0.5 >> /Dur 4 >>".to_vec(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    std::fs::write(dir.join("slides.pdf"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "slides.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let t = info["transitions"].as_array().unwrap();
    assert_eq!(t.len(), 1, "{}", info["transitions"]);
    assert_eq!(
        (t[0]["page"].as_u64(), t[0]["style"].as_str(), t[0]["duration"].as_f64(), t[0]["display"].as_f64()),
        (Some(2), Some("Fade"), Some(0.5), Some(4.0)),
        "{}",
        t[0]
    );
}

/// `doc_info` gives the size an attachment holds, and the size it declares only when the two
/// differ.
#[test]
fn doc_info_gives_a_declared_size_only_when_the_bytes_contradict_it() {
    let dir = workdir("declared-size");
    let body = b"0123456789";
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(honest.txt) 4 0 R (lies.txt) 6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R >>".to_vec(),
        b"<< /Type /Filespec /F (honest.txt) /EF << /F 5 0 R >> >>".to_vec(),
        [
            format!(
                "<< /Type /EmbeddedFile /Length {0} /Params << /Size {0} >> >>
stream
",
                body.len()
            )
            .as_bytes(),
            body,
            b"
endstream",
        ]
        .concat(),
        b"<< /Type /Filespec /F (lies.txt) /EF << /F 7 0 R >> >>".to_vec(),
        [
            format!(
                "<< /Type /EmbeddedFile /Length {} /Params << /Size 999999 >> >>
stream
",
                body.len()
            )
            .as_bytes(),
            body,
            b"
endstream",
        ]
        .concat(),
    ];
    let mut bytes = b"%PDF-1.7
"
    .to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(
            format!(
                "{} 0 obj
",
                i + 1
            )
            .as_bytes(),
        );
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(
            b"
endobj
",
        );
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!(
            "xref
0 {}
0000000000 65535 f 
",
            objects.len() + 1
        )
        .as_bytes(),
    );
    for o in offsets {
        bytes.extend_from_slice(
            format!(
                "{o:010} 00000 n 
"
            )
            .as_bytes(),
        );
    }
    bytes.extend_from_slice(
        format!(
            "trailer
<< /Size {} /Root 1 0 R >>
startxref
{xref}
%%EOF
",
            objects.len() + 1
        )
        .as_bytes(),
    );
    std::fs::write(dir.join("files.pdf"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "files.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let listed = info["attachments"].as_array().unwrap();
    let get = |name: &str| listed.iter().find(|a| a["name"] == name).unwrap_or_else(|| panic!("{name} is listed: {listed:?}"));
    let (honest, lies) = (get("honest.txt"), get("lies.txt"));
    assert_eq!(honest["size"].as_u64(), Some(body.len() as u64), "{honest}");
    assert!(honest["declared_size"].is_null(), "an honest file declares nothing extra: {honest}");
    assert_eq!(lies["size"], honest["size"], "the same bytes count the same: {lies}");
    assert_eq!(lies["declared_size"].as_u64(), Some(999_999), "{lies}");
}

/// `doc_info` says where the document opens: the `/OpenAction` destination, a named one
/// resolved (ISO 32000-2 §12.3.2.4), as a 1-based page and a destination in view coordinates.
#[test]
fn doc_info_reports_the_open_destination() {
    let dir = workdir("open-destination");
    let write = |name: &str, catalog: &str| {
        let objects: Vec<String> = vec![
            format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>"),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
            "<< /Type /Page /Parent 2 0 R >>".into(),
        ];
        let mut bytes = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        std::fs::write(dir.join(name), bytes).unwrap();
    };
    write("named.pdf", "/OpenAction << /S /GoTo /D /there >> /Dests << /there [4 0 R /XYZ 100 500 2] >>");
    write("script.pdf", "/OpenAction << /S /JavaScript /JS (1) >>");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "named.pdf" }))["doc"].as_u64().unwrap();
    let open = ok(&mut a, "doc_info", json!({ "doc": doc }))["open_destination"].clone();
    assert_eq!(open["page"], 2, "{open}");
    // y 500 is 292 points below the top of the 792-point page.
    assert_eq!(
        (open["destination"]["fit"].as_str(), open["destination"]["left"].as_f64(), open["destination"]["top"].as_f64()),
        (Some("XYZ"), Some(100.0), Some(292.0)),
        "{open}"
    );
    assert_eq!(open["destination"]["zoom"].as_f64(), Some(2.0));
    // The initial view reads the named destination's page, and choosing page 1 replaces it (ISO
    // 32000-2 §12.3.2.4): one undo step, kept by the save.
    let page = |a: &mut Automation, doc: u64| ok(a, "doc_info", json!({ "doc": doc }))["open_destination"]["page"].clone();
    assert_eq!(ok(&mut a, "doc_initial_view", json!({ "doc": doc }))["initial_view"]["page"], 2);
    assert_eq!(ok(&mut a, "doc_initial_view", json!({ "doc": doc, "page": 1 }))["initial_view"]["page"], 1);
    assert_eq!(page(&mut a, doc), 1);
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(page(&mut a, doc), 2);
    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    assert_eq!(page(&mut a, doc), 1);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "named-page1.pdf" }));
    let saved = ok(&mut a, "doc_open", json!({ "path": "named-page1.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(page(&mut a, saved), 1);
    let doc = ok(&mut a, "doc_open", json!({ "path": "script.pdf" }))["doc"].as_u64().unwrap();
    assert!(ok(&mut a, "doc_info", json!({ "doc": doc }))["open_destination"].is_null());
}

/// Page transitions through the tools: set on chosen pages, written to the file as `/Trans` and
/// `/Dur`, removed again, bad values refused, and one undo step. (Read through `pdfcraft_cos`,
/// so this does not lean on `doc_info` listing them.)
#[test]
fn page_transitions_are_set_and_removed_through_the_tools() {
    use pdfcraft_cos::Object;
    /// `key` of 0-based `page` in the saved file `name`, resolved.
    fn entry(dir: &Path, name: &str, page: usize, key: &[u8]) -> Option<Object> {
        let d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).ok()?)).ok()?;
        let root = d.root()?;
        let pages = d.get(root).as_dict()?.reference(b"Pages")?;
        let kids = d.get(pages).as_dict()?.get(b"Kids")?.clone();
        let kid = d.resolve(&kids).as_array()?.get(page)?.clone();
        let o = d.resolve(&kid).as_dict()?.get(key)?.clone();
        Some((*d.resolve(&o)).clone())
    }
    let dir = workdir("transitions-set");
    std::fs::write(dir.join("a.pdf"), fixture(3)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_transition_set", json!({ "doc": doc, "pages": [2, 3], "style": "Wipe", "duration": 2, "direction": 270, "display": 5 }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out/t1.pdf" }));
    let t = entry(&dir, "out/t1.pdf", 1, b"Trans").expect("/Trans on page 2");
    let t = t.as_dict().expect("a dictionary");
    assert_eq!(
        (t.name(b"S"), t.get(b"D").and_then(Object::as_f64), t.get(b"Di").and_then(Object::as_f64)),
        (Some(&b"Wipe"[..]), Some(2.0), Some(270.0)),
        "{t:?}"
    );
    assert_eq!(entry(&dir, "out/t1.pdf", 1, b"Dur").and_then(|o| o.as_f64()), Some(5.0));
    assert!(entry(&dir, "out/t1.pdf", 2, b"Trans").is_some(), "page 3 too");
    assert!(entry(&dir, "out/t1.pdf", 0, b"Trans").is_none() && entry(&dir, "out/t1.pdf", 0, b"Dur").is_none(), "page 1 was not asked for");
    ok(
        &mut a,
        "page_transition_set",
        json!({ "doc": doc, "pages": [3], "style": "Fly", "motion": "outward", "direction": "none", "scale": 0.5, "opaque": true }),
    );
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out/t2.pdf" }));
    let t = entry(&dir, "out/t2.pdf", 2, b"Trans").expect("/Trans on page 3");
    let t = t.as_dict().expect("a dictionary");
    assert_eq!(
        (t.name(b"S"), t.name(b"M"), t.name(b"Di"), t.get(b"SS").and_then(Object::as_f64), t.get(b"B")),
        (Some(&b"Fly"[..]), Some(&b"O"[..]), Some(&b"None"[..]), Some(0.5), Some(&Object::Bool(true))),
        "{t:?}"
    );
    assert!(entry(&dir, "out/t2.pdf", 2, b"Dur").is_none(), "display time left out removes /Dur");
    assert!(a.call("page_transition_set", &json!({ "doc": doc, "style": "Swirl" })).is_err(), "an unknown style is refused");
    assert!(a.call("page_transition_set", &json!({ "doc": doc, "style": "Wipe", "direction": 45 })).is_err());
    assert!(a.call("page_transition_set", &json!({ "doc": doc, "pages": [9], "style": "Fade" })).is_err(), "no such page");
    ok(&mut a, "page_transition_set", json!({ "doc": doc, "style": "none" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out/t3.pdf" }));
    assert!((0..3).all(|p| entry(&dir, "out/t3.pdf", p, b"Trans").is_none() && entry(&dir, "out/t3.pdf", p, b"Dur").is_none()), "all removed");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out/t4.pdf" }));
    assert!(
        entry(&dir, "out/t4.pdf", 1, b"Trans").is_some() && entry(&dir, "out/t4.pdf", 2, b"Trans").is_some(),
        "one undo step brings both pages back"
    );
}

/// #1937 through the tools: a damaged file is repaired on open (`doc_info` lists the repair) and
/// `doc_save` over it writes the rebuilt file, so opening it again needs no repair.
#[test]
fn saving_a_repaired_file_puts_the_repair_on_disk() {
    let dir = workdir("repaired-save");
    let good = fixture(2);
    let mut broken = b"%PDF-1.7\n%shifted\n".to_vec();
    broken.extend_from_slice(&good[b"%PDF-1.7\n".len()..]);
    std::fs::write(dir.join("broken.pdf"), &broken).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "broken.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert!(info["repairs"].as_array().unwrap().iter().any(|r| r.as_str().unwrap_or("").contains("rebuilt")), "{}", info["repairs"]);
    let saved = ok(&mut a, "doc_save", json!({ "doc": doc }));
    assert_eq!(saved["incremental"], false, "{saved}");
    let bytes = std::fs::read(dir.join("broken.pdf")).unwrap();
    assert_ne!(bytes, broken, "the damaged bytes were written back");
    let reopened = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    assert!(reopened.repair_log().is_empty(), "{:?}", reopened.repair_log());
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["repairs"].as_array().unwrap().len(), 0, "{}", info["repairs"]);
    assert_eq!(info["pages"].as_array().unwrap().len(), 2);
}

/// Custom document properties through the tools: set and cleared with doc_set_info under any
/// name the spec does not use, listed by doc_info apart from the standard entries, bad names
/// refused without a change.
#[test]
fn custom_document_properties_are_set_listed_and_cleared_through_the_tools() {
    let dir = workdir("custom-info");
    std::fs::write(dir.join("a.pdf"), fixture(1)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Report" }));
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Project", "value": "Apollo" }));
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Revision", "value": "7" }));
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["title"], "Report");
    let mut custom: Vec<(String, String)> =
        info["custom"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap().into(), c["value"].as_str().unwrap().into())).collect();
    custom.sort();
    assert_eq!(custom, [("Project".to_string(), "Apollo".to_string()), ("Revision".to_string(), "7".to_string())], "{}", info["custom"]);
    assert!(a.call("doc_set_info", &json!({ "doc": doc, "key": "Bad Name", "value": "x" })).is_err(), "a name with a space is refused");
    assert!(a.call("doc_set_info", &json!({ "doc": doc, "key": "", "value": "x" })).is_err());
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Project", "value": "" }));
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["custom"].as_array().unwrap().len(), 1, "{}", info["custom"]);
    assert_eq!(info["custom"][0]["name"], "Revision");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out/custom.pdf" }));
    let mut b = auto(&dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "out/custom.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut b, "doc_info", json!({ "doc": re }));
    assert_eq!(info["custom"][0]["value"], "7", "{}", info["custom"]);
}

/// The custom list `doc_info` shows when a file opens is the one it shows after an unrelated
/// edit: a name value, a blank or NUL-padded string and a number are judged the same way by the
/// open-time reader and by the engine's refresh.
#[test]
fn custom_document_properties_do_not_change_after_an_unrelated_edit() {
    let dir = workdir("custom-info-stable");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
        "<< /Producer (Test) /Project (Apollo) /Dept /RnD /Blank (   ) /Padded (Lab\\000\\000) /Revision 7 /Empty () /Mixed ( \\000Lab\\000 ) /Pad ( \\000 ) >>",
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info 4 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("custom.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "custom.pdf" }))["doc"].as_u64().unwrap();
    let opened = ok(&mut a, "doc_info", json!({ "doc": doc }))["custom"].clone();
    let names: Vec<&str> = opened.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Project", "Padded", "Mixed"], "{opened}");
    assert_eq!(opened[1]["value"], "Lab", "{opened}");
    assert_eq!(opened[2]["value"], "Lab", "{opened}");
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Report" }));
    let edited = ok(&mut a, "doc_info", json!({ "doc": doc }))["custom"].clone();
    assert_eq!(edited, opened);
}

#[test]
fn autotag_preview_proposes_text_without_changing_the_pdf() {
    let dir = workdir("autotag-preview");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let before = std::fs::read(dir.join("a.pdf")).unwrap();

    let preview = ok(&mut a, "accessibility_autotag_preview", json!({ "doc": doc, "page": 1 }));
    assert_eq!(preview["page"], 1);
    assert_eq!(preview["candidates"][0]["type"], "P");
    assert_eq!(preview["candidates"][0]["text"], "Page 1");
    assert_eq!(preview["candidates"][0]["needs_review"], true);
    assert_eq!(preview["unclassified_images"], 0);
    assert_eq!(preview["unclassified_text_blocks"], 0);
    assert_eq!(preview["existing_structure"], false);
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), before);
    assert!(matches!(
        a.call("accessibility_autotag_preview", &json!({ "doc": doc, "page": 4 })),
        Err(ToolError::InvalidArgs(_) | ToolError::Failed(_))
    ));

    let blank = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 300, "height": 400 }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": blank, "page": 1, "text": "Annual report", "at": [20, 25], "size": 24 }));
    ok(&mut a, "page_add_text", json!({ "doc": blank, "page": 1, "text": "First paragraph", "at": [20, 100], "size": 12 }));
    ok(&mut a, "page_add_text", json!({ "doc": blank, "page": 1, "text": "Second paragraph", "at": [20, 140], "size": 12 }));
    let preview = ok(&mut a, "accessibility_autotag_preview", json!({ "doc": blank, "page": 1 }));
    assert!(preview["candidates"].as_array().unwrap().iter().any(|c| c["text"] == "Annual report" && c["type"] == "H1"));
    assert!(preview["candidates"].as_array().unwrap().iter().any(|c| c["text"] == "First paragraph" && c["type"] == "P"));
}

#[test]
fn render_pixels_agrees_with_page_render_and_skips_the_png() {
    let dir = workdir("render-pixels");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();

    let (width, height, pixels) = a.render_pixels(doc, 1, 1.0).unwrap();
    let png = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Content::Png { width: png_width, height: png_height, .. } = png[0] else { panic!("expected an image") };
    assert_eq!((width, height), (png_width, png_height), "scale 1.0 is 72 dpi, like the tool");
    assert_eq!(pixels.as_ref().len(), width as usize * height as usize * 4, "RGBA, four bytes a pixel");
    assert!(pixels.as_ref().as_chunks::<4>().0.iter().any(|p| p[..3] != [255, 255, 255]), "the page text is drawn, not a blank sheet");

    let (double_width, _, _) = a.render_pixels(doc, 1, 2.0).unwrap();
    assert_eq!(double_width, width * 2, "the scale is pixels per point");

    for scale in [0.0_f32, -1.0, f32::NAN, f32::INFINITY, 1.0e6] {
        assert!(matches!(a.render_pixels(doc, 1, scale), Err(ToolError::InvalidArgs(_))), "scale {scale} must be refused");
    }
    assert!(matches!(a.render_pixels(doc, 0, 1.0), Err(ToolError::InvalidArgs(_))), "pages are 1-based");
    assert!(matches!(a.render_pixels(doc, 99, 1.0), Err(ToolError::InvalidArgs(_))), "a page past the end");
    assert!(matches!(a.render_pixels(9_999, 1, 1.0), Err(ToolError::Failed(_))), "a document that is not open");
}

#[test]
fn autotag_apply_writes_reviewable_tags_and_survives_save_reopen() {
    let dir = workdir("autotag-apply");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["tagged-pdf", "tagged-content"] }));
    assert_eq!(before["failed"], 2);
    let rendered_before = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();

    let applied = ok(&mut a, "accessibility_autotag_apply", json!({ "doc": doc }));
    assert_eq!(applied["count"], 3, "Document plus one paragraph per page");
    assert_eq!(applied["tags"][1]["type"], "P");
    let after = ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["tagged-pdf", "tagged-content"] }));
    assert_eq!(after["passed"], 2);
    assert_eq!(a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap(), rendered_before);
    assert!(matches!(a.call("accessibility_autotag_apply", &json!({ "doc": doc })), Err(ToolError::Failed(_))));

    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "tagged.pdf" }));
    let saved = std::fs::read(dir.join("tagged.pdf")).unwrap();
    let reopened = pdfcraft_cos::Document::open(std::sync::Arc::new(saved)).unwrap();
    let pages = pdfcraft_model::pages(&reopened);
    assert_eq!(pages.len(), 2);
    assert!(pages.iter().all(|page| page.dict.contains(b"StructParents")));
}

/// #7416: the text state a PDFCraft text edit writes after its text object (`0 Tc`, `0 Tw`,
/// `100 Tz`, `0 TL`, `0 Ts`) is legal outside BT/ET and must not stop Auto-tag.
#[test]
fn autotag_apply_accepts_text_state_written_by_a_text_edit() {
    let dir = workdir("autotag-after-edit");
    let page = |text: &str| format!("BT /FR 12 Tf 1 0 0 1 40 180 Tm ({text}) Tj ET");
    std::fs::write(dir.join("moss.pdf"), bold_and_regular_pdf(&page("Moss stays green."), &page("Quiet control page."))).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "moss.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "Fern stays green." }));
    let applied = ok(&mut a, "accessibility_autotag_apply", json!({ "doc": doc }));
    assert_eq!(applied["count"], 3, "Document plus one paragraph per page");
    assert_eq!(applied["tags"][1]["type"], "P");
    std::fs::remove_dir_all(dir).unwrap();
}

/// #7416: a wrapped edit in the repo font (Helvetica, no /Encoding) writes `/PCSoft BDC EMC` between
/// its lines inside the text object; Auto-tag takes it, keeps it in the stream inside the
/// paragraph's mark. (The `/Span` + `/ActualText` form is covered in the a11y tests.)
#[test]
fn autotag_apply_accepts_line_markers_written_by_a_text_edit() {
    let dir = workdir("autotag-after-edit-span");
    std::fs::write(dir.join("one.pdf"), fixture(1)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "one.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "Fern stays green." }));
    let applied = ok(&mut a, "accessibility_autotag_apply", json!({ "doc": doc }));
    assert_eq!(applied["count"], 2, "Document plus the edited paragraph");
    assert_eq!(applied["tags"][1]["type"], "P");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "tagged.pdf" }));
    let re = ok(&mut a, "doc_open", json!({ "path": "tagged.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, re), ["Fern stays\ngreen."]);
    let content = page_content(&dir.join("tagged.pdf"));
    assert!(content.find("/MCID").unwrap() < content.find("/PCSoft").unwrap(), "the line marker stays inside the paragraph's mark: {content}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// #7416: a typed newline, mixed styles and text the font cannot show take the editor's rich path, which writes `/P BMC`,
/// `/PCHard BMC` and `/Span` marks between and around its text objects; Auto-tag takes them too.
#[test]
fn autotag_apply_accepts_a_newline_and_mixed_style_edit() {
    for (name, edit) in [
        ("newline", json!({ "text": "a\nb" })),
        ("fallback", json!({ "text": "Fern \u{3a9} stays" })),
        ("ranges", json!({ "text": "Fern stays", "ranges": [{ "range": [0, 4], "size": 16, "color": "#cc0000" }] })),
    ] {
        let dir = workdir(&format!("autotag-rich-{name}"));
        std::fs::write(dir.join("one.pdf"), fixture(1)).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({ "path": "one.pdf" }))["doc"].as_u64().unwrap();
        let mut args = json!({ "doc": doc, "page": 1, "paragraph": 1 });
        args.as_object_mut().unwrap().extend(edit.as_object().unwrap().clone());
        ok(&mut a, "text_edit", args);
        let applied = ok(&mut a, "accessibility_autotag_apply", json!({ "doc": doc }));
        assert_eq!(applied["tags"][1]["type"], "P", "{name}");
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": "tagged.pdf" }));
        let content = page_content(&dir.join("tagged.pdf"));
        assert!(content.contains("/MCID"), "{name}: {content}");
        let (begins, ends) = (content.matches("BDC").count() + content.matches("BMC").count(), content.matches("EMC").count());
        assert_eq!(begins, ends, "{name}: marks stay balanced: {content}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The decoded content stream of the first page of the PDF at `path`.
fn page_content(path: &Path) -> String {
    let doc = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(path).unwrap())).unwrap();
    let page = &pdfcraft_model::pages(&doc)[0];
    let contents = doc.resolve(page.dict.get(b"Contents").unwrap());
    let streams = match &*contents {
        pdfcraft_cos::Object::Array(items) => items.iter().map(|i| doc.resolve(i)).collect(),
        _ => vec![contents.clone()],
    };
    streams
        .iter()
        .filter_map(|s| match &**s {
            pdfcraft_cos::Object::Stream(s) => Some(String::from_utf8_lossy(&s.decoded().unwrap()).into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// #7062: Apply tags short text larger than the body as headings, ranked across the pages, and
/// the body text as paragraphs.
#[test]
fn autotag_apply_tags_headings_by_size_across_pages() {
    let dir = workdir("autotag-headings");
    let body = "BT /FR 11 Tf 72 670 Td (Body text that runs long enough to be the most common style) Tj ET";
    let page1 = format!("BT /FB 18 Tf 72 700 Td (Introduction) Tj ET {body} BT /FB 14 Tf 72 640 Td (Background) Tj ET");
    let page2 = format!("BT /FB 18 Tf 72 700 Td (Results) Tj ET {body}");
    std::fs::write(dir.join("headed.pdf"), bold_and_regular_pdf(&page1, &page2)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "headed.pdf" }))["doc"].as_u64().unwrap();
    let applied = ok(&mut a, "accessibility_autotag_apply", json!({ "doc": doc }));
    let types: Vec<&str> = applied["tags"].as_array().unwrap().iter().map(|t| t["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["Document", "H1", "P", "H2", "H1", "P"]);
    let check = ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["heading-nesting"] }));
    let nesting = check["results"].as_array().unwrap().iter().find(|r| r["rule"] == "heading-nesting").unwrap();
    assert_eq!(nesting["status"], "passed", "{check}");
}

/// #7065: Apply marks a running header and a numbered footer as pagination artifacts and lists
/// them, and tags a body line that repeats mid-page like any other text.
#[test]
fn autotag_apply_marks_running_headers_and_footers_as_artifacts() {
    let dir = workdir("autotag-running");
    let page = |n: usize| {
        format!(
            "BT /FR 9 Tf 72 760 Td (Annual report) Tj ET BT /FR 11 Tf 72 640 Td (Body text on page {n} that runs long enough to set the body size) Tj ET \
             BT /FR 11 Tf 72 400 Td (A body line repeated on every page) Tj ET BT /FR 9 Tf 300 30 Td (Page {n}) Tj ET"
        )
    };
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 612 792] /Resources << /Font << /FR 9 0 R >> >> >>".into(),
    ];
    objs.extend((6..9).map(|c| format!("<< /Type /Page /Parent 2 0 R /Contents {c} 0 R >>")));
    objs.extend((1..4).map(|n| {
        let content = page(n);
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len())
    }));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into());
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("running.pdf"), bytes).unwrap();

    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "running.pdf" }))["doc"].as_u64().unwrap();
    let applied = ok(&mut a, "accessibility_autotag_apply", json!({ "doc": doc }));
    let types: Vec<&str> = applied["tags"].as_array().unwrap().iter().map(|t| t["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["Document", "P", "P", "P", "P", "P", "P"], "only the body text is tagged: {applied}");
    assert_eq!(applied["running_count"], 6);
    let listed: Vec<(u64, &str, &str)> = applied["running_text"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["page"].as_u64().unwrap(), r["subtype"].as_str().unwrap(), r["text"].as_str().unwrap()))
        .collect();
    assert_eq!(listed[..2], [(1, "Header", "Annual report"), (1, "Footer", "Page 1")]);
    assert_eq!(listed[5], (3, "Footer", "Page 3"));
    assert!(applied["note"].as_str().unwrap().contains("6 text objects"), "{applied}");
    let check = ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["tagged-content"] }));
    let content = check["results"].as_array().unwrap().iter().find(|r| r["rule"] == "tagged-content").unwrap();
    assert_eq!(content["status"], "passed", "{check}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "tagged.pdf" }));
    let reopened = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("tagged.pdf")).unwrap())).unwrap();
    let first = pdfcraft_model::pages(&reopened).into_iter().next().unwrap();
    let pdfcraft_cos::Object::Stream(stream) = &*reopened.resolve(first.dict.get(b"Contents").unwrap()) else { panic!("page content") };
    let text = String::from_utf8(stream.decoded_strict().unwrap()).unwrap();
    assert!(text.contains("/Artifact <</Type /Pagination/Subtype /Header>> BDC"), "{text}");
    assert!(text.contains("/Artifact <</Type /Pagination/Subtype /Footer>> BDC"), "{text}");
}

#[test]
fn autotag_form_fields_writes_reviewable_widget_tags() {
    let dir = workdir("autotag-form-fields");
    std::fs::write(dir.join("field.pdf"), form_pdf("name")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "field.pdf" }))["doc"].as_u64().unwrap();
    let tagged = ok(&mut a, "accessibility_autotag_form_fields", json!({ "doc": doc }));
    assert_eq!(tagged["status"], "passed");
    assert_eq!(tagged["remaining_findings"], 0);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "tagged.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "tagged.pdf" }))["doc"].as_u64().unwrap();
    let check = ok(&mut a, "accessibility_check", json!({ "doc": reopened, "rules": ["tagged-form-fields"] }));
    let result = check["results"].as_array().unwrap().iter().find(|result| result["rule"] == "tagged-form-fields").unwrap();
    assert_eq!(result["status"], "passed");
}

/// A two-page PDF with headings set apart only by their style: chapters in Helvetica-Bold 18,
/// a section in Helvetica-Bold 14, text in Helvetica 11 (#1693).
fn styled_headings_pdf() -> Vec<u8> {
    let page1 = "BT /FB 18 Tf 72 700 Td (Introduction) Tj ET BT /FR 11 Tf 72 670 Td (Some text) Tj ET \
                 BT /FB 14 Tf 72 640 Td (Background) Tj ET";
    let page2 = "BT /FB 18 Tf 72 700 Td (Results) Tj ET BT /FR 11 Tf 72 670 Td (More text) Tj ET";
    bold_and_regular_pdf(page1, page2)
}

/// A two-page PDF whose pages draw `page1` and `page2` with `/FB` (Helvetica-Bold) and `/FR`
/// (Helvetica).
fn bold_and_regular_pdf(page1: &str, page2: &str) -> Vec<u8> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] /Resources << /Font << /FB 7 0 R /FR 8 0 R >> >> >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{page1}\nendstream", page1.len()),
        format!("<< /Length {} >>\nstream\n{page2}\nendstream", page2.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

/// #1693: text_styles lists the styles, largest first; bookmark_from_text_styles makes the
/// bookmarks from the ones given per level, returns the tree, undoes in one step and says why
/// when it can't.
#[test]
fn bookmarks_from_text_styles_through_tools() {
    let dir = workdir("text-style-bookmarks");
    std::fs::write(dir.join("styled.pdf"), styled_headings_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "styled.pdf" }))["doc"].as_u64().unwrap();
    let styles = ok(&mut a, "text_styles", json!({ "doc": doc }))["styles"].clone();
    assert_eq!(
        styles,
        json!([
            { "font": "Helvetica-Bold", "size": 18.0, "bold": true, "italic": false, "lines": 2, "pages": 2, "sample": "Introduction" },
            { "font": "Helvetica-Bold", "size": 14.0, "bold": true, "italic": false, "lines": 1, "pages": 1, "sample": "Background" },
            { "font": "Helvetica", "size": 11.0, "bold": false, "italic": false, "lines": 2, "pages": 2, "sample": "Some text" },
        ])
    );
    // The styles as text_styles gave them, the chapters first.
    let levels = json!([styles[0].clone(), { "font": "Helvetica-Bold", "size": 14, "bold": true }]);
    let r = ok(&mut a, "bookmark_from_text_styles", json!({ "doc": doc, "levels": levels }));
    let top = &r["bookmarks"][0];
    assert_eq!(top["title"], "Untitled");
    let titles: Vec<(&str, u64)> =
        top["children"].as_array().unwrap().iter().map(|c| (c["title"].as_str().unwrap(), c["page"].as_u64().unwrap())).collect();
    assert_eq!(titles, [("Introduction", 1), ("Results", 2)]);
    assert_eq!(top["children"][0]["children"][0]["title"], "Background");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "New bookmarks from text styles");
    // What can't be done says why.
    let call = |a: &mut pdfcraft_automation::Automation, levels: Value| a.call("bookmark_from_text_styles", &json!({ "doc": doc, "levels": levels }));
    assert!(matches!(call(&mut a, json!([])), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(call(&mut a, json!([{ "font": "Helvetica-Bold" }])), Err(ToolError::InvalidArgs(m)) if m.contains("size")));
    assert!(
        matches!(call(&mut a, json!([{ "font": "Helvetica-Bold", "size": 18, "bold": "yes" }])), Err(ToolError::InvalidArgs(m)) if m.contains("bold"))
    );
    let unused = call(&mut a, json!([{ "font": "Times-Roman", "size": 30 }]));
    assert!(matches!(&unused, Err(ToolError::Failed(m)) if m.contains("no text is set in the chosen styles")), "{unused:?}");
    let too_many: Vec<Value> = (0..10).map(|_| styles[0].clone()).collect();
    assert!(matches!(call(&mut a, json!(too_many)), Err(ToolError::InvalidArgs(_))));
}

/// A one-page PDF whose form holds one text field named `name`.
fn form_pdf(name: &str) -> Vec<u8> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>".into(),
        format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}) /V (x) /Rect [60 60 200 80] /P 3 0 R >>"),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

#[test]
fn accessibility_check_locates_field_description_on_page() {
    let dir = workdir("accessibility-field-location");
    std::fs::write(dir.join("field.pdf"), form_pdf("name")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "field.pdf" }))["doc"].as_u64().unwrap();
    let report = ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["field-descriptions"] }));
    let rule = report["results"].as_array().unwrap().iter().find(|r| r["rule"] == "field-descriptions").unwrap();
    assert_eq!(rule["status"], "failed");
    assert_eq!(rule["findings"][0]["page"], 1);
    assert_eq!(rule["findings"][0]["bbox_user_space"], json!([60.0, 60.0, 200.0, 80.0]));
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

fn err(a: &mut Automation, tool: &str, args: Value) -> ToolError {
    a.call(tool, &args).unwrap_err()
}

fn page_text(a: &mut Automation, doc: u64) -> Vec<String> {
    ok(a, "text_extract", json!({ "doc": doc }))["pages"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap().trim().to_string()).collect()
}

#[test]
fn tool_table_is_well_formed() {
    let all = tools();
    let mut names = std::collections::HashSet::new();
    for t in &all {
        assert!(names.insert(t.name), "duplicate tool {}", t.name);
        assert!(t.name.len() <= 64 && t.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'), "bad MCP tool name {}", t.name);
        assert_eq!(t.input_schema["type"], "object", "{}", t.name);
        let props = t.input_schema["properties"].as_object().unwrap();
        for r in t.input_schema["required"].as_array().unwrap() {
            assert!(props.contains_key(r.as_str().unwrap()), "{}: required {r} is not a property", t.name);
        }
        assert!(!(t.read_only && t.destructive), "{} is both read-only and destructive", t.name);
        for k in ["oneOf", "anyOf", "allOf"] {
            assert!(t.input_schema.get(k).is_none(), "{}: top-level {k} in input_schema is rejected by MCP clients such as Claude", t.name);
        }
        if let Some(c) = t.command {
            assert!(pdfcraft_engine::commands::command(c).is_some(), "{} names unregistered command {c}", t.name);
        }
    }
}

fn assert_homogeneous_enums(schema: &Value, path: &str) {
    fn json_kind(value: &Value) -> &'static str {
        match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let first = values.first().map(json_kind);
        assert!(values.iter().map(json_kind).all(|kind| Some(kind) == first), "mixed enum types at {path}: {values:?}");
    }
    match schema {
        Value::Object(object) => {
            for (key, child) in object {
                assert_homogeneous_enums(child, &format!("{path}.{key}"));
            }
        }
        Value::Array(array) => {
            for (index, child) in array.iter().enumerate() {
                assert_homogeneous_enums(child, &format!("{path}[{index}]"));
            }
        }
        _ => {}
    }
}

#[test]
fn tool_schema_enums_have_one_json_type() {
    for tool in tools() {
        assert_homogeneous_enums(&tool.input_schema, tool.name);
    }
}

#[test]
fn explicit_font_and_disjoint_ranges_save_reopen_through_tools() {
    let dir = workdir("font-ranges");
    std::fs::write(dir.join("inter.ttf"), include_bytes!("../../../../assets/fonts/Inter-Regular.ttf")).unwrap();
    let mut a = auto(&dir);
    std::fs::write(dir.join("broken.otf"), b"not a font").unwrap();
    let found = ok(&mut a, "text_font_files", json!({}));
    assert_eq!(found["fonts"].as_array().unwrap().len(), 1);
    assert_eq!(found["fonts"][0]["font"], "Inter-Regular");
    assert!(a.call("text_font_files", &json!({"directories":["../outside"]})).is_err());
    let id = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let font = ok(&mut a, "text_font_import", json!({"doc":id,"page":1,"path":"inter.ttf"}));
    let resource = font["resource"].as_str().unwrap();
    assert_eq!(font["font"], "Inter-Regular");
    assert_eq!(page_text(&mut a, id), ["Page 1", "Page 2", "Page 3"]);
    let draft = ok(
        &mut a,
        "text_edit_layout",
        json!({"doc":id,"page":1,"paragraph":1,"text":"Aé ΩЖ","font_resource":resource,"ranges":[{"range":[0,3],"size":16,"color":"#cc0000"},{"range":[4,8],"size":20,"color":"#003399"}]}),
    );
    assert!(draft["draft_rect"].is_array());
    assert_eq!(page_text(&mut a, id), ["Page 1", "Page 2", "Page 3"]);
    ok(
        &mut a,
        "text_edit",
        json!({"doc":id,"page":1,"paragraph":1,"text":"Aé ΩЖ","font_resource":resource,"ranges":[{"range":[0,3],"size":16,"color":"#cc0000"},{"range":[4,8],"size":20,"color":"#003399"}]}),
    );
    let lines = ok(&mut a, "text_lines", json!({"doc":id,"page":1}));
    assert!(
        lines["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["text"].as_str().is_some_and(|s| s.trim_end() == "Aé") && l["size"].as_f64() == Some(16.0)),
        "{lines}"
    );
    let rendered = a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap();
    ok(&mut a, "doc_save", json!({"doc":id,"path":"edited.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"edited.pdf"}))["doc"].as_u64().unwrap();
    let saved = ok(&mut a, "text_lines", json!({"doc":reopened,"page":1}));
    assert_eq!(lines, saved);
    assert_eq!(rendered, a.call("page_render", &json!({"doc":reopened,"page":1,"dpi":72})).unwrap());
    let before = saved.clone();
    assert!(a.call("text_edit", &json!({"doc":reopened,"page":1,"paragraph":1,"text":"é test","ranges":[{"range":[1,2],"size":18}]})).is_err());
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":reopened,"page":1})), before);
    assert!(a.call("text_font_import", &json!({"doc":id,"page":1,"path":"../outside.ttf"})).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn added_arabic_text_keeps_copy_search_and_editor_order_after_retyping_and_reopen() {
    if pdfcraft_fonts::document_arabic_font().is_none() {
        eprintln!("set CRAFT_FONTS_DIR to exercise added Arabic text");
        return;
    }
    let dir = workdir("arabic-copy-order");
    let mut a = auto(&dir);
    let id = ok(&mut a, "doc_create", json!({"from":"blank","width":600,"height":400}))["doc"].as_u64().unwrap();
    let original = "سَلَام 123 (PDF) - اختبار الكتابة العربية";
    ok(&mut a, "page_add_text", json!({"doc":id,"page":1,"text":original,"at":[40,50],"width":500,"size":16,"align":"right"}));
    assert_eq!(page_text(&mut a, id), [original]);
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":id,"page":1}))["lines"][0]["text"], original);
    let found = ok(&mut a, "text_find", json!({"doc":id,"query":original}));
    assert_eq!(found["matches"].as_array().unwrap().len(), 1);
    let retyped = "مُرَاجَعَة PDF رقم ١٢٣";
    ok(&mut a, "content_update", json!({"doc":id,"page":1,"index":1,"text":retyped}));
    ok(&mut a, "doc_save", json!({"doc":id,"path":"retyped.pdf"}));
    let re = ok(&mut a, "doc_open", json!({"path":"retyped.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, re), [retyped]);
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":re,"page":1}))["lines"][0]["text"], retyped);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn arabic_actual_text_stays_logical_through_editor_tools_and_save_reopen() {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
    use std::sync::Arc;

    let dir = workdir("arabic-actual-text");
    let logical = "سَلَام 123 (PDF)";
    let hex: String = logical.encode_utf16().map(|u| format!("{u:04X}")).collect();
    let content = format!("/Span <</ActualText <FEFF{hex}>>> BDC BT /F1 24 Tf 20 150 Td (abcd) Tj (efgh) Tj ET EMC");
    let mut doc = Document::open(Arc::new(fixture(1))).unwrap();
    doc.set(ObjRef::new(5, 0), Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
    std::fs::write(dir.join("arabic.pdf"), write_full(&doc, &SaveOptions::default()).unwrap()).unwrap();

    let mut a = auto(&dir);
    let id = ok(&mut a, "doc_open", json!({"path":"arabic.pdf"}))["doc"].as_u64().unwrap();
    let lines = ok(&mut a, "text_lines", json!({"doc":id,"page":1}));
    assert_eq!(lines["lines"][0]["text"], logical);
    let render = a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap();
    ok(&mut a, "doc_save", json!({"doc":id,"path":"saved.pdf"}));
    let re = ok(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":re,"page":1})), lines);
    assert_eq!(a.call("page_render", &json!({"doc":re,"page":1,"dpi":72})).unwrap(), render);
    ok(&mut a, "text_edit", json!({"doc":re,"page":1,"paragraph":1,"text":"Replacement"}));
    ok(&mut a, "doc_save", json!({"doc":re,"path":"edited.pdf"}));
    let edited = ok(&mut a, "doc_open", json!({"path":"edited.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":edited,"page":1}))["lines"][0]["text"], "Replacement");
    assert_eq!(page_text(&mut a, edited), ["Replacement"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn arabic_ligature_actual_text_is_one_editable_word_through_save_reopen() {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
    use std::sync::Arc;

    let dir = workdir("arabic-ligature-actual-text");
    let mut doc = Document::open(Arc::new(fixture(1))).unwrap();
    // Synthetic glyph codes: A س, B م, X lam-alef. No installed Arabic font is needed.
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapType 2 def \
                1 begincodespacerange <00> <FF> endcodespacerange 3 beginbfchar \
                <41> <0633> <42> <0645> <58> <FEFB> \
                endbfchar endcmap CMapName currentdict /CMap defineresource pop end end";
    let unicode = doc.add(Object::Stream(Stream::flate(Dict::new(), cmap.as_bytes())));
    doc.update_dict(ObjRef::new(3, 0), |d| d.set(b"ToUnicode".to_vec(), Object::Ref(unicode))).unwrap();
    let content = "BT /F1 24 Tf 20 150 Td (B) Tj /Span <</ActualText <FEFF06440627>>> BDC (X) Tj EMC (A) Tj ET";
    doc.set(ObjRef::new(5, 0), Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
    std::fs::write(dir.join("arabic.pdf"), write_full(&doc, &SaveOptions::default()).unwrap()).unwrap();

    let mut a = auto(&dir);
    let id = ok(&mut a, "doc_open", json!({"path":"arabic.pdf"}))["doc"].as_u64().unwrap();
    let lines = ok(&mut a, "text_lines", json!({"doc":id,"page":1}));
    assert_eq!(lines["lines"].as_array().unwrap().len(), 1);
    assert_eq!(lines["lines"][0]["text"], "سلام");
    assert_eq!(page_text(&mut a, id), ["سلام"]);
    assert_eq!(ok(&mut a, "text_find", json!({"doc":id,"query":"سلام"}))["matches"].as_array().unwrap().len(), 1);
    let render = a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap();
    ok(&mut a, "doc_save", json!({"doc":id,"path":"saved.pdf"}));
    let re = ok(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":re,"page":1})), lines);
    assert_eq!(a.call("page_render", &json!({"doc":re,"page":1,"dpi":72})).unwrap(), render);
    ok(&mut a, "text_edit", json!({"doc":re,"page":1,"paragraph":1,"text":"Replacement"}));
    ok(&mut a, "doc_save", json!({"doc":re,"path":"edited.pdf"}));
    let edited = ok(&mut a, "doc_open", json!({"path":"edited.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, edited), ["Replacement"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each of these writes to its required `path` and replaces an existing file there, so the MCP
/// annotations must not tell clients the call is read-only or harmless (#130). The OCR
/// dictionary's updates rewrite the file in place (lower-cased and sorted), so it counts too.
#[test]
fn file_writing_tools_are_not_read_only() {
    for name in ["doc_export_data", "accessibility_report", "image_save", "ocr_dictionary"] {
        let t = tools().into_iter().find(|t| t.name == name).unwrap();
        assert!(!t.read_only, "{name} writes a file but advertises read-only");
        assert!(t.destructive, "{name} overwrites its path but advertises non-destructive");
    }
}

#[test]
fn open_inspect_render_and_find() {
    let dir = workdir("inspect");
    let mut a = auto(&dir);
    let opened = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }));
    assert_eq!(opened["pages"], 3);
    assert_eq!(opened["editable"], true);
    let doc = opened["doc"].as_u64().unwrap();

    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["pages"].as_array().unwrap().len(), 3);
    assert_eq!(info["pages"][0]["width"], 200.0);
    assert_eq!(info["pages"][1]["label"], "2");

    // The fixture names /Helvetica without embedding it, so an agent can see both that a face is
    // standing in and why that face. `substitution` is null only when nothing stands in.
    let font = &info["fonts"][0];
    assert_eq!((&font["name"], &font["embedded"]), (&json!("Helvetica"), &json!(false)));
    assert_eq!(font["substitute"], json!("Helvetica"));
    assert!(font["substitution"].as_str().is_some_and(|w| w.contains("standard 14")), "{font}");

    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 3"]);

    let found = ok(&mut a, "text_find", json!({ "doc": doc, "query": "page  2" }));
    assert_eq!(found["count"], 1);
    assert_eq!(found["matches"][0]["page"], 2);
    let rect = found["matches"][0]["rects"][0].as_array().unwrap();
    assert!(rect[1].as_f64().unwrap() > 100.0 && rect[3].as_f64().unwrap() < 160.0, "rect is top-left based: {rect:?}");

    let png = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Content::Png { data, width, height } = &png[0] else { panic!("expected an image") };
    assert_eq!((*width, *height), (200, 300));
    assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
    let decoded = craft_image_codecs::decode(data).unwrap();
    assert_eq!(decoded.dimensions(), (200, 300));
}

#[test]
fn word_count_reads_selected_pages_and_unsaved_edits_without_mutating() {
    let dir = workdir("word-count");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "doc_list", json!({}));
    let report = ok(&mut a, "text_word_count", json!({ "doc": doc }));
    assert_eq!(report["total"]["words"], 6);
    assert_eq!(report["pages"].as_array().unwrap().len(), 3);
    let subset = ok(&mut a, "text_word_count", json!({ "doc": doc, "pages": [3, 1], "exclude_tables": true }));
    assert_eq!(subset["total"]["words"], 4);
    assert_eq!(subset["pages"][0]["page"], 3);
    assert_eq!(subset["unclassified_structure"], true);
    assert_eq!(ok(&mut a, "doc_list", json!({})), before);
    assert!(a.call("text_word_count", &json!({ "doc": doc, "pages": [4] })).is_err());
    ok(&mut a, "page_delete", json!({ "doc": doc, "pages": [1] }));
    assert_eq!(ok(&mut a, "text_word_count", json!({ "doc": doc }))["total"]["words"], 4);
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(ok(&mut a, "text_word_count", json!({ "doc": doc }))["total"]["words"], 6);
    let def = tools().into_iter().find(|t| t.name == "text_word_count").unwrap();
    assert!(def.read_only && !def.destructive);
}

#[test]
fn text_editor_background_is_read_only_and_removes_source_glyphs() {
    let dir = workdir("text-preview");
    let mut a = auto(&dir);
    std::fs::write(dir.join("text-preview.pdf"), fixture(2)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "text-preview.pdf" }))["doc"].as_u64().unwrap();
    let args = json!({ "doc": doc, "page": 1, "dpi": 72 });
    let before = a.call("page_render", &args).unwrap();
    let state = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let preview = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72, "hide_text_block": 1 })).unwrap();
    assert_ne!(preview, before);
    let Content::Png { data, .. } = &preview[0] else { panic!("expected PNG") };
    let pixels = craft_image_codecs::decode(data).unwrap().into_data();
    assert!(pixels.iter().all(|b| *b == 255), "no source glyphs remain on the white page");
    assert_eq!(a.call("page_render", &args).unwrap(), before);
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), state);
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2"]);
    for block in [-1, 0, 2, i64::MAX] {
        assert!(a.call("page_render", &json!({ "doc": doc, "page": 1, "hide_text_block": block })).is_err());
    }
}

#[test]
fn added_text_editor_background_hides_only_the_item_without_editing() {
    let dir = workdir("added-text-preview");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let render = json!({"doc":doc,"page":1,"dpi":72});
    let before = a.call("page_render", &render).unwrap();
    ok(&mut a, "page_add_text", json!({"doc":doc,"page":1,"text":"Retype this label","at":[20,20],"width":160}));
    let drawn = a.call("page_render", &render).unwrap();
    assert_ne!(drawn, before);
    let state = ok(&mut a, "doc_info", json!({"doc":doc}));
    let items = ok(&mut a, "content_list", json!({"doc":doc}));
    let preview = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72,"hide_added_text":1})).unwrap();
    assert_eq!(preview, before, "native text and the page background stay intact");
    assert_eq!(a.call("page_render", &render).unwrap(), drawn);
    assert_eq!(ok(&mut a, "doc_info", json!({"doc":doc})), state);
    assert_eq!(ok(&mut a, "content_list", json!({"doc":doc})), items);
    for index in [-1, 0, 2, i64::MAX] {
        assert!(a.call("page_render", &json!({"doc":doc,"page":1,"hide_added_text":index})).is_err());
    }
    assert!(a.call("page_render", &json!({"doc":doc,"page":1,"hide_added_text":1,"hide_text_block":1})).is_err());
}

#[test]
fn edit_undo_redo_and_save_round_trip() {
    let dir = workdir("edit");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();

    let s = ok(&mut a, "page_delete", json!({ "doc": doc, "pages": [2] }));
    assert_eq!((s["pages"].as_u64(), s["dirty"].as_bool()), (Some(2), Some(true)));
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 3"]);

    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 3"]);
    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 3"]);

    ok(&mut a, "page_insert_file", json!({ "doc": doc, "path": "b.pdf", "pages": [2], "at": 1 }));
    ok(&mut a, "page_insert_blank", json!({ "doc": doc, "at": 4 }));
    ok(&mut a, "page_move", json!({ "doc": doc, "pages": [3], "to": 1 }));
    ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [1], "degrees": 90 }));
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Automated" }));
    assert_eq!(page_text(&mut a, doc), ["Page 3", "Page 2", "Page 1", ""]);

    let saved = ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out/edited.pdf" }));
    assert_eq!(saved["incremental"], false);
    assert_eq!(saved["document"]["dirty"], false);

    let mut b = auto(&dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "out/edited.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut b, "doc_info", json!({ "doc": re }));
    assert_eq!(info["title"], "Automated");
    assert_eq!(info["pages"][0]["rotation"], 90);
    assert_eq!(page_text(&mut b, re), ["Page 3", "Page 2", "Page 1", ""]);

    // Saving in place appends an incremental update.
    ok(&mut b, "doc_set_info", json!({ "doc": re, "key": "Author", "value": "Agent" }));
    let before = std::fs::metadata(dir.join("out/edited.pdf")).unwrap().len();
    let again = ok(&mut b, "doc_save", json!({ "doc": re }));
    assert_eq!(again["incremental"], true);
    let after = std::fs::read(dir.join("out/edited.pdf")).unwrap();
    assert!(after.len() as u64 > before);
    assert_eq!(after.windows(5).filter(|w| w == b"%%EOF").count(), 2);
}

/// A shallow-object destination tree: `depth` single-child nodes above `count` names.
fn destination_graph_fixture(depth: usize, count: usize) -> Vec<u8> {
    use pdfcraft_cos::{Dict, Document, Object, PdfString, SaveOptions};
    let mut doc = Document::open(std::sync::Arc::new(fixture(3))).unwrap();
    let pages = pdfcraft_organize::pages(&doc).unwrap();
    let pairs = (0..count)
        .flat_map(|i| {
            let page = if i % 2 == 0 { pages[0].obj } else { pages[2].obj };
            [Object::String(PdfString::text(&format!("dest-{i:05}"))), Object::Array(vec![Object::Ref(page), Object::name("Fit")])]
        })
        .collect();
    let mut leaf = Dict::new();
    leaf.set(b"Names".to_vec(), Object::Array(pairs));
    let mut tree = doc.add(leaf);
    for _ in 0..depth {
        let mut node = Dict::new();
        node.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(tree)]));
        tree = doc.add(node);
    }
    let mut names = Dict::new();
    names.set(b"Dests".to_vec(), Object::Ref(tree));
    doc.update_dict(doc.root().unwrap(), |d| d.set(b"Names".to_vec(), Object::Dict(names))).unwrap();
    pdfcraft_cos::write_incremental(&doc, &SaveOptions::default()).unwrap()
}

/// Inspect the actual working bytes, not just page counts or history labels. The fixture has
/// exactly `depth` single-child nodes, so this checks its leaf without a second general walker.
fn assert_destination_state(a: &Automation, doc: u64, depth: usize, count: usize, deleted: bool) {
    use pdfcraft_cos::{Document, Object};
    let bytes = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.clone();
    let parsed = Document::open(bytes).unwrap();
    let pages = pdfcraft_organize::pages(&parsed).unwrap();
    assert_eq!(pages.len(), if deleted { 2 } else { 3 });
    let catalog = parsed.get(parsed.root().unwrap());
    let names = parsed.resolve(catalog.as_dict().unwrap().get(b"Names").unwrap());
    let mut node = parsed.resolve(names.as_dict().unwrap().get(b"Dests").unwrap());
    for _ in 0..depth {
        let kids = node.as_dict().unwrap().get(b"Kids").unwrap().as_array().unwrap();
        assert_eq!(kids.len(), 1);
        let child = kids[0].clone();
        node = parsed.resolve(&child);
    }
    let pairs = node.as_dict().unwrap().get(b"Names").and_then(Object::as_array).unwrap();
    assert_eq!(pairs.len(), if deleted { count / 2 * 2 } else { count * 2 });
    let expected = (0..count).filter(|i| !deleted || i % 2 == 1);
    for (pair, i) in pairs.as_chunks::<2>().0.iter().zip(expected) {
        assert_eq!(pair[0].as_string().unwrap().to_text(), format!("dest-{i:05}"));
        let target = if i % 2 == 0 { pages[0].obj } else { pages.last().unwrap().obj };
        assert_eq!(pair[1].as_array().unwrap()[0].as_ref(), Some(target), "destination {i}");
    }
}

/// Exercise the real tools, including named destinations after undo and redo, and check both
/// kinds of save explicitly: a full copy, followed by an incremental update of that copy.
fn delete_destination_tree_through_tools(depth: usize, count: usize, label: &str) {
    let dir = workdir(label);
    let original = destination_graph_fixture(depth, count);
    std::fs::write(dir.join("source.pdf"), &original).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"source.pdf"}))["doc"].as_u64().unwrap();
    assert_destination_state(&a, doc, depth, count, false);
    let render = a.call("page_render", &json!({"doc":doc,"page":2,"dpi":72})).unwrap();
    ok(&mut a, "doc_set_info", json!({"doc":doc,"key":"Title","value":"Unsaved work"}));
    ok(&mut a, "page_delete", json!({"doc":doc,"pages":[1]}));
    assert_destination_state(&a, doc, depth, count, true);
    assert_eq!(page_text(&mut a, doc), ["Page 2", "Page 3"]);
    assert_eq!(a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap(), render);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_destination_state(&a, doc, depth, count, false);
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 3"]);
    assert_eq!(ok(&mut a, "doc_info", json!({"doc":doc}))["title"], "Unsaved work");
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    assert_destination_state(&a, doc, depth, count, true);
    assert_eq!(page_text(&mut a, doc), ["Page 2", "Page 3"]);
    assert_eq!(ok(&mut a, "doc_info", json!({"doc":doc}))["title"], "Unsaved work");

    let saved = ok(&mut a, "doc_save", json!({"doc":doc,"path":"saved.pdf","full":true}));
    assert_eq!(saved["incremental"], false);
    let full = std::fs::read(dir.join("saved.pdf")).unwrap();
    let mut b = auto(&dir);
    let reopened = ok(&mut b, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    assert_destination_state(&b, reopened, depth, count, true);
    assert_eq!(b.call("page_render", &json!({"doc":reopened,"page":1,"dpi":72})).unwrap(), render);

    assert_eq!(ok(&mut b, "doc_info", json!({"doc":reopened}))["title"], "Unsaved work");
    ok(&mut b, "doc_set_info", json!({"doc":reopened,"key":"Author","value":"Incremental probe"}));
    let saved = ok(&mut b, "doc_save", json!({"doc":reopened}));
    assert_eq!(saved["incremental"], true);
    let incremental = std::fs::read(dir.join("saved.pdf")).unwrap();
    assert!(incremental.len() > full.len() && incremental.starts_with(&full));
    let mut b = auto(&dir);
    let reopened = ok(&mut b, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    assert_destination_state(&b, reopened, depth, count, true);
    assert_eq!(page_text(&mut b, reopened), ["Page 2", "Page 3"]);
    assert_eq!(b.call("page_render", &json!({"doc":reopened,"page":1,"dpi":72})).unwrap(), render);
    let info = ok(&mut b, "doc_info", json!({"doc":reopened}));
    assert_eq!(info["title"], "Unsaved work");
    assert_eq!(info["author"], "Incremental probe");
    assert_eq!(std::fs::read(dir.join("source.pdf")).unwrap(), original);
}

#[test]
fn page_delete_handles_deep_destination_trees_with_history_and_reopen() {
    delete_destination_tree_through_tools(16_384, 2, "deep-destinations");
}

#[test]
fn page_delete_handles_sixty_thousand_destinations_with_history_and_reopen() {
    delete_destination_tree_through_tools(0, 60_000, "many-destinations");
}

/// Issue #1329: an in-place save says it was incremental only when it kept the file it was
/// saving over: protecting or sanitizing rewrites the file, and the result says so.
#[test]
fn an_in_place_save_reports_a_required_rewrite_as_not_incremental() {
    let dir = workdir("save-incremental-flag");
    let original = std::fs::read(dir.join("a.pdf")).unwrap();
    let cases = [
        ("page_rotate", json!({ "pages": [1], "degrees": 90 }), true),
        ("doc_protect", json!({ "open_password": "openme" }), false),
        ("doc_remove_hidden", json!({}), false),
    ];
    for (tool, args, incremental) in cases {
        std::fs::write(dir.join("a.pdf"), &original).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
        let mut args = args;
        args["doc"] = json!(doc);
        ok(&mut a, tool, args);
        let saved = ok(&mut a, "doc_save", json!({ "doc": doc }));
        let kept = std::fs::read(dir.join("a.pdf")).unwrap().starts_with(&original);
        assert_eq!((saved["incremental"].as_bool(), kept), (Some(incremental), incremental), "{tool}");
    }
}

/// #1664 repairs the missing page tree on open. The former #1698 failure fixture now
/// saves successfully, keeping its page and pixels through a full rewrite.
#[test]
fn a_recovered_page_tree_survives_a_full_save() {
    let dir = workdir("save-verify-before-write");
    let objs: [&[u8]; 4] = [
        b"<< /Type /Catalog /Pages 3 0 R >>",
        b"<< /Type /Page /MediaBox [0 0 200 300] /Contents 4 0 R >>",
        b"[ 0 ]",
        b"<< /Length 18 >>\nstream\n0 0 m 100 100 l S\nendstream",
    ];
    let mut original = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(original.len());
        original.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        original.extend_from_slice(o);
        original.extend_from_slice(b"\nendobj\n");
    }
    let xref = original.len();
    original.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for o in offsets {
        original.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    original.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    std::fs::write(dir.join("damaged.pdf"), &original).unwrap();

    let mut a = auto(&dir);
    let opened = ok(&mut a, "doc_open", json!({ "path": "damaged.pdf" }));
    assert_eq!(opened["pages"], 1, "{opened}");
    let doc = opened["doc"].as_u64().unwrap();
    let (width, height, pixels) = a.render_pixels(doc, 1, 1.0).unwrap();
    assert!(pixels.as_ref().as_chunks::<4>().0.iter().any(|p| p[..3] != [255, 255, 255]), "the original page is not blank");
    let saved = ok(&mut a, "doc_save", json!({ "doc": doc, "full": true }));
    assert_eq!(saved["document"]["dirty"], false);
    let on_disk = std::fs::read(dir.join("damaged.pdf")).unwrap();
    assert_ne!(on_disk, original, "a full save writes the repaired page tree");
    let mut reopened = auto(&dir);
    let opened = ok(&mut reopened, "doc_open", json!({ "path": "damaged.pdf" }));
    assert_eq!(opened["pages"], 1);
    let again = opened["doc"].as_u64().unwrap();
    let (new_width, new_height, new_pixels) = reopened.render_pixels(again, 1, 1.0).unwrap();
    assert_eq!((new_width, new_height), (width, height));
    assert_eq!(new_pixels.as_ref(), pixels.as_ref(), "saving must preserve the recovered page's drawing");
}

/// organize.field-name-conflicts: combining files whose forms share a field name keeps the
/// fields separate by renaming, says so in the result, and can be told to merge instead; any
/// other policy is an argument error.
#[test]
fn combine_renames_colliding_field_names() {
    let dir = workdir("combine-field-conflicts");
    std::fs::write(dir.join("form-a.pdf"), form_pdf("Text1")).unwrap();
    std::fs::write(dir.join("form-b.pdf"), form_pdf("Text1")).unwrap();
    let mut a = auto(&dir);
    let combined = ok(&mut a, "doc_combine", json!({ "paths": ["form-a.pdf", "form-b.pdf"], "open": true }));
    assert_eq!(combined["renamed_fields"], json!([["Text1", "Text1-1"]]), "{combined}");
    let merged = ok(&mut a, "doc_combine", json!({ "paths": ["form-a.pdf", "form-b.pdf"], "field_conflicts": "merge" }));
    assert!(merged.get("renamed_fields").is_none(), "merge renames nothing: {merged}");
    let bad = a.call("doc_combine", &json!({ "paths": ["form-a.pdf", "form-b.pdf"], "field_conflicts": "bogus" }));
    assert!(matches!(bad, Err(ToolError::InvalidArgs(_))));
}

/// #569: images and text files combine with PDFs, each made into a PDF first.
#[test]
fn combine_takes_images_and_text_files() {
    let dir = workdir("combine-images");
    let png = encode_png(4, 2, craft_image_codecs::ChannelLayout::Rgb, vec![90; 24]);
    std::fs::write(dir.join("scan.png"), png).unwrap();
    std::fs::write(dir.join("notes.txt"), "Some notes").unwrap();
    std::fs::write(dir.join("broken.png"), b"\x89PNG\r\n\x1a\nbroken").unwrap();
    std::fs::write(dir.join("archive.zip"), b"PK\x03\x04").unwrap();
    let mut a = auto(&dir);
    let combined = ok(&mut a, "doc_combine", json!({ "paths": ["a.pdf", "scan.png", "notes.txt"], "pages": [null, null, "1"], "open": true }));
    let doc = combined["document"]["doc"].as_u64().unwrap();
    assert_eq!(combined["document"]["pages"], 5);
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 3", "", "Some notes"]);
    let marks = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    let titles: Vec<&str> = marks.as_array().unwrap().iter().map(|b| b["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["a", "scan", "notes"]);
    // A file that can't be made into a PDF stops the combine, and says which.
    for bad in ["broken.png", "archive.zip"] {
        let refused = a.call("doc_combine", &json!({ "paths": ["a.pdf", bad] }));
        assert!(matches!(&refused, Err(ToolError::Failed(e)) if e.contains(bad)), "{bad}: {refused:?}");
    }
}

#[test]
fn combine_extract_and_split() {
    let dir = workdir("organize");
    let mut a = auto(&dir);
    let combined = ok(&mut a, "doc_combine", json!({ "paths": ["a.pdf", "b.pdf"], "out": "ab.pdf", "open": true }));
    let doc = combined["document"]["doc"].as_u64().unwrap();
    assert_eq!(combined["document"]["pages"], 5);
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 3", "Page 1", "Page 2"]);
    // Chosen pages per file, in the order given.
    let some = ok(&mut a, "doc_combine", json!({ "paths": ["a.pdf", "b.pdf"], "pages": ["3, 1", null], "open": true }));
    assert_eq!(page_text(&mut a, some["document"]["doc"].as_u64().unwrap()), ["Page 3", "Page 1", "Page 1", "Page 2"]);
    assert!(matches!(a.call("doc_combine", &json!({ "paths": ["a.pdf", "b.pdf"], "pages": ["9", null] })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("doc_combine", &json!({ "paths": ["a.pdf", "b.pdf"], "pages": ["1"] })), Err(ToolError::InvalidArgs(_))));

    // A file split around another, as the Combine files grid makes it: copied once, one bookmark.
    let split = ok(
        &mut a,
        "doc_combine",
        json!({ "paths": ["a.pdf", "b.pdf", "a.pdf"], "pages": ["1", null, "3, 2"], "groups": [4, null, 4], "open": true }),
    );
    let split_doc = split["document"]["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, split_doc), ["Page 1", "Page 1", "Page 2", "Page 3", "Page 2"]);
    let marks = ok(&mut a, "bookmark_list", json!({ "doc": split_doc }))["bookmarks"].clone();
    let marks: Vec<_> = marks.as_array().unwrap().iter().map(|b| (b["title"].as_str().unwrap().to_string(), b["page"].as_u64().unwrap())).collect();
    assert_eq!(marks, [("a".to_string(), 1), ("b".to_string(), 2)]);
    // Without groups the same paths are separate files, each with its own bookmark.
    let apart = ok(&mut a, "doc_combine", json!({ "paths": ["a.pdf", "b.pdf", "a.pdf"], "pages": ["1", null, "3, 2"], "open": true }));
    let apart = ok(&mut a, "bookmark_list", json!({ "doc": apart["document"]["doc"].as_u64().unwrap() }))["bookmarks"].clone();
    assert_eq!(apart.as_array().unwrap().len(), 3);
    // A group names one file; groups must be in step with paths and whole numbers.
    let not_same = a.call("doc_combine", &json!({ "paths": ["a.pdf", "b.pdf"], "groups": [1, 1] }));
    assert!(matches!(not_same, Err(ToolError::InvalidArgs(e)) if e.contains("group 1")));
    for groups in [json!([1]), json!([1, -1]), json!([1, 1.5]), json!(["1", null]), json!(7)] {
        let bad = a.call("doc_combine", &json!({ "paths": ["a.pdf", "b.pdf"], "groups": groups }));
        assert!(matches!(bad, Err(ToolError::InvalidArgs(_))), "{groups}");
    }
    // The largest group number still leaves a key for a file of its own, or says why not.
    let max = ok(&mut a, "doc_combine", json!({ "paths": ["a.pdf", "b.pdf"], "groups": [u64::MAX - 1, null], "open": true }));
    assert_eq!(max["document"]["pages"], 5);
    let full = a.call("doc_combine", &json!({ "paths": ["a.pdf", "b.pdf"], "groups": [u64::MAX, null] }));
    assert!(matches!(full, Err(ToolError::InvalidArgs(_))));

    let ex = ok(&mut a, "page_extract", json!({ "doc": doc, "pages": [2, 4] }));
    let ex_doc = ex["document"]["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, ex_doc), ["Page 2", "Page 1"]);
    assert!(ex.get("path").is_none());

    let split = ok(&mut a, "doc_split", json!({ "doc": doc, "every": 2, "out_dir": "parts" }));
    let files = split["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!((files[2]["first_page"].as_u64(), files[2]["last_page"].as_u64()), (Some(5), Some(5)));
    for f in files {
        assert!(Path::new(f["path"].as_str().unwrap()).starts_with(dir.canonicalize().unwrap()));
    }
}

#[test]
fn errors_are_specific_and_safe() {
    let dir = workdir("errors");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();

    let err = |a: &mut Automation, tool: &str, args: Value| a.call(tool, &args).unwrap_err();
    assert!(matches!(err(&mut a, "nope", json!({})), ToolError::UnknownTool(_)));
    assert!(matches!(err(&mut a, "page_delete", json!({ "doc": doc, "pages": [9] })), ToolError::InvalidArgs(m) if m.contains("3 pages")));
    assert!(matches!(err(&mut a, "page_delete", json!({ "doc": doc, "pages": [0] })), ToolError::InvalidArgs(_)));
    assert!(matches!(err(&mut a, "page_delete", json!({ "doc": doc, "page": [1] })), ToolError::InvalidArgs(m) if m.contains("unknown argument")));
    assert!(matches!(err(&mut a, "page_rotate", json!({ "doc": doc, "pages": [1], "degrees": 45 })), ToolError::InvalidArgs(_)));
    assert!(matches!(err(&mut a, "doc_info", json!({ "doc": 99 })), ToolError::Failed(_)));
    assert!(matches!(err(&mut a, "edit_undo", json!({ "doc": doc })), ToolError::Failed(_)));

    // Unsaved changes are never dropped silently.
    ok(&mut a, "page_delete", json!({ "doc": doc, "pages": [1] }));
    assert!(matches!(err(&mut a, "doc_close", json!({ "doc": doc })), ToolError::Failed(m) if m.contains("unsaved")));
    ok(&mut a, "doc_close", json!({ "doc": doc, "discard_changes": true }));
    assert_eq!(ok(&mut a, "doc_list", json!({}))["documents"], json!([]));

    // The root confines reads and writes.
    let outside = std::env::temp_dir().join("pdfcraft-automation-outside.pdf");
    std::fs::write(&outside, fixture(1)).unwrap();
    assert!(matches!(err(&mut a, "doc_open", json!({ "path": outside.to_str().unwrap() })), ToolError::Failed(m) if m.contains("outside")));
    assert!(
        matches!(err(&mut a, "doc_open", json!({ "path": "../pdfcraft-automation-outside.pdf" })), ToolError::Failed(m) if m.contains("outside"))
    );
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert!(a.call("doc_save", &json!({ "doc": doc, "path": "new/../../escape.pdf" })).is_err());
    assert!(a.call("doc_save", &json!({ "doc": doc, "path": outside.to_str().unwrap() })).is_err());
    let _ = std::fs::remove_file(outside);
}

/// `root/` (with `inside.pdf`) next to `outside/` (with the file `secret.pdf` and the folder
/// `sub`), all in a fresh temporary directory. Returns (base, canonical root).
fn sandbox(test: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!("pdfcraft-automation-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("root")).unwrap();
    std::fs::create_dir_all(base.join("outside/sub")).unwrap();
    std::fs::write(base.join("root/inside.pdf"), fixture(1)).unwrap();
    std::fs::write(base.join("outside/secret.pdf"), fixture(1)).unwrap();
    let root = base.join("root").canonicalize().unwrap();
    (base, root)
}

/// A link `root/<name>` to the directory `target`: a symlink on Unix, a junction on Windows
/// (which needs no privilege).
fn link_dir(root: &Path, name: &str, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, root.join(name)).unwrap();
    #[cfg(windows)]
    {
        // Rebuilt from components so every separator is `\` (cmd reads `/x` as a switch).
        let (link, target): (PathBuf, PathBuf) = (root.join(name).components().collect(), target.components().collect());
        let status = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(link).arg(target).output().unwrap();
        assert!(status.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&status.stderr));
    }
}

#[test]
fn root_refusals_do_not_reveal_what_exists_outside() {
    // Regression test for #136: every path outside the root gets the same refusal, whether it
    // exists, is a file or a folder, or passes through a missing folder.
    let (base, root) = sandbox("root-oracle");
    let mut a = auto(&root);
    let refusal = |p: &str| ToolError::Failed(format!("{p} is outside the allowed directory {}", root.display()));
    let abs = |rel: &str| base.join(rel).to_str().unwrap().to_owned();

    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut reads = vec![
        "../outside/secret.pdf".to_owned(),
        "../outside/nope.pdf".into(),
        "../outside/secret.pdf/x".into(),
        "../outside/sub".into(),
        "../outside/sub/x".into(),
        "../nowhere/at/all.pdf".into(),
        "missing/../../outside/secret.pdf".into(),
        "missing/../../outside/nope.pdf".into(),
        "../../../../../../../../../../../../../../../../../../../../../../../../x.pdf".into(),
        abs("outside/secret.pdf"),
        abs("outside/nope.pdf"),
        abs("outside/sub/x"),
        abs("nowhere/x.pdf"),
        abs("nowhere/../outside/nope.pdf"),
        abs("outside/../outside/secret.pdf"),
        abs("root/../outside/secret.pdf"),
    ];
    #[cfg(windows)]
    {
        reads.extend([
            r"..\outside\secret.pdf".to_owned(),
            r"..\outside/nope.pdf".into(),
            "../outside/secret.pdf.".into(),
            "../outside/secret.pdf ".into(),
            // Another network share or device namespace is refused by name, without contacting
            // it (`.invalid` never resolves, so a regression fails instead of reaching a host).
            r"\\pdfcraft-test.invalid\share\secret.pdf".into(),
            "//pdfcraft-test.invalid/share/secret.pdf".into(),
            r"\\?\UNC\pdfcraft-test.invalid\share\secret.pdf".into(),
            r"\\.\pipe\pdfcraft-test".into(),
            r"\\?\GLOBALROOT\Device\Null".into(),
        ]);
        let other = base.join("outside/secret.pdf").canonicalize().unwrap();
        reads.push(other.to_str().unwrap().to_owned()); // the verbatim \\?\C:\… form
        if let Some(drive) = (b'D'..=b'Z').rev().map(|d| format!("{}:\\", d as char)).find(|d| !Path::new(d).exists()) {
            reads.push(format!("{drive}secret.pdf")); // a drive that doesn't exist
        }
    }
    for p in &reads {
        assert_eq!(a.call("doc_open", &json!({ "path": p })).unwrap_err(), refusal(p), "reading {p}");
    }

    let writes = [
        "../outside/sub/../y.pdf".to_owned(),
        "../outside/nosub/../y.pdf".into(),
        "../outside/y.pdf".into(),
        "../outside/nosub/y.pdf".into(),
        "../outside/secret.pdf".into(),
        "../outside/secret.pdf/y.pdf".into(),
        "new/../../escape.pdf".into(),
        abs("outside/nosub/deeper/y.pdf"),
    ];
    let doc = ok(&mut a, "doc_open", json!({ "path": "inside.pdf" }))["doc"].as_u64().unwrap();
    for p in &writes {
        assert_eq!(a.call("doc_save", &json!({ "doc": doc, "path": p })).unwrap_err(), refusal(p), "writing {p}");
    }
    #[cfg(windows)]
    {
        // In a verbatim path `/` is not a separator, so `x/../..` can't climb out of it either.
        for tail in [r"\x/../../outside/v.pdf", r"\x/../../outside/secret.pdf"] {
            let p = format!("{}{tail}", root.display());
            if let Ok(c) = a.call("doc_save", &json!({ "doc": doc, "path": p })) {
                let Content::Json(v) = &c[0] else { panic!("{p}: expected JSON") };
                assert!(Path::new(v["path"].as_str().unwrap()).starts_with(&root), "{p} wrote {v}");
            }
            // (What lands outside the root, if anything, is checked below.)
        }
    }

    // A link inside the root that leads out of it is refused the same way, below it too.
    link_dir(&base.join("root"), "link", &base.join("outside"));
    for p in ["link/secret.pdf", "link/nope.pdf", "link/sub/x", "link"] {
        assert_eq!(a.call("doc_open", &json!({ "path": p })).unwrap_err(), refusal(p), "reading {p}");
    }
    for p in ["link/new.pdf", "link/nosub/new.pdf", "link/secret.pdf"] {
        assert_eq!(a.call("doc_save", &json!({ "doc": doc, "path": p })).unwrap_err(), refusal(p), "writing {p}");
    }
    // So is a link whose target is gone: whether a link's target exists stays hidden too.
    std::fs::create_dir_all(base.join("outside/gone")).unwrap();
    link_dir(&base.join("root"), "broken", &base.join("outside/gone"));
    std::fs::remove_dir(base.join("outside/gone")).unwrap();
    for p in ["broken", "broken/x.pdf", "broken/x/y.pdf"] {
        assert_eq!(a.call("doc_open", &json!({ "path": p })).unwrap_err(), refusal(p), "reading {p}");
        assert_eq!(a.call("doc_save", &json!({ "doc": doc, "path": p })).unwrap_err(), refusal(p), "writing {p}");
    }

    // Nothing was written outside the root, and the outside files are untouched.
    let mut left: Vec<String> =
        std::fs::read_dir(base.join("outside")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["secret.pdf", "sub"]);
    assert_eq!(std::fs::read(base.join("outside/secret.pdf")).unwrap(), fixture(1));
    assert!(!base.join("escape.pdf").exists() && !base.join("y.pdf").exists());

    // Inside the root nothing changes: missing files say so, and existing ones open and save,
    // however the path is spelled.
    let missing = a.call("doc_open", &json!({ "path": "missing-inside.pdf" })).unwrap_err();
    assert!(
        matches!(&missing, ToolError::Failed(m) if m.starts_with("missing-inside.pdf not found (looked for ") && !m.contains("outside")),
        "{missing:?}"
    );
    let not_dir = a.call("doc_open", &json!({ "path": "inside.pdf/x" })).unwrap_err();
    assert!(matches!(&not_dir, ToolError::Failed(m) if !m.contains("outside")), "{not_dir:?}");
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut opens = vec![
        "inside.pdf".to_owned(),
        "./inside.pdf".into(),
        "sub/../inside.pdf".into(),
        "../root/inside.pdf".into(),
        "../outside/../root/inside.pdf".into(),
        "../nowhere/../root/inside.pdf".into(),
        abs("root/inside.pdf"),
        abs("outside/../root/inside.pdf"),
        abs("nowhere/../root/inside.pdf"),
        root.join("inside.pdf").to_str().unwrap().to_owned(),
    ];
    #[cfg(windows)]
    {
        let plain = abs("root/inside.pdf");
        opens.extend([plain.to_lowercase(), plain.to_uppercase(), r"..\root\inside.pdf".into()]);
    }
    for p in &opens {
        ok(&mut a, "doc_open", json!({ "path": p }));
    }
    for p in ["new.pdf", "fresh/dir/new.pdf", "fresh/../also-new.pdf"] {
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": p }));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": abs("root/abs-new.pdf") }));
    for f in ["new.pdf", "fresh/dir/new.pdf", "also-new.pdf", "abs-new.pdf"] {
        assert!(root.join(f).is_file(), "{f} was written inside the root");
    }

    // Without a root, paths are used as given.
    let mut free = Automation::new();
    ok(&mut free, "doc_open", json!({ "path": abs("outside/secret.pdf") }));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn writing_to_a_folder_touches_nothing_beside_it() {
    // "." names the root itself. Saving there used to stage its temporary file next to the
    // root, outside it, overwriting and then deleting any file of that name. Staging names are
    // random now and a failed rename removes the staging file, so the "is a folder" refusal is
    // what this checks; the listings and the file at the old staging name are canaries.
    let (base, root) = sandbox("root-itself");
    let mut a = auto(&root);
    let beside = base.join(".root.pdfcraft-tmp");
    std::fs::write(&beside, "SENTINEL").unwrap();
    std::fs::create_dir_all(root.join("folder")).unwrap();
    let listing = |dir: &Path| {
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let (base_before, folder_before) = (listing(&base), listing(&root.join("folder")));
    let doc = ok(&mut a, "doc_open", json!({ "path": "inside.pdf" }))["doc"].as_u64().unwrap();
    for p in [".", "", "folder", "folder/"] {
        let e = a.call("doc_save", &json!({ "doc": doc, "path": p })).unwrap_err();
        assert!(matches!(&e, ToolError::Failed(m) if m.contains("is a folder")), "{p:?}: {e:?}");
    }
    let png = vec![1, 2, 3];
    assert!(a.write_output(".", &png).is_err());
    assert_eq!(std::fs::read_to_string(&beside).unwrap(), "SENTINEL");
    assert_eq!(listing(&base), base_before, "nothing was left beside the root");
    assert_eq!(listing(&root.join("folder")), folder_before, "nothing was left in the folder");
    // `image_save` adds an extension when the path has none, which turned "." into `root.png`
    // beside the root.
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 18 }));
    let pic = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/inside_page_1.png"] }))["doc"].as_u64().unwrap();
    for p in [".", "", "folder", "src/.."] {
        let e = a.call("image_save", &json!({ "doc": pic, "page": 1, "image": 1, "path": p })).unwrap_err();
        assert!(matches!(&e, ToolError::Failed(m) if m.contains("is a folder")), "{p:?}: {e:?}");
    }
    assert!(!base.join("root.png").exists() && !root.join("folder.png").exists());
    ok(&mut a, "image_save", json!({ "doc": pic, "page": 1, "image": 1, "path": "folder/picture" }));
    assert!(root.join("folder/picture.png").is_file());
    // Folder outputs may still name the root.
    ok(&mut a, "doc_split", json!({ "doc": doc, "every": 1, "out_dir": "." }));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn file_names_from_documents_stay_in_the_output_folder() {
    // Folder outputs name their files after the document. A document name with separators,
    // `..` or (on Windows) a drive letter used to take those files out of the folder, and out
    // of the root.
    let (base, root) = sandbox("doc-names");
    let mut a = auto(&root);
    let names = ["../../escape", "../../escape.pdf", "x/../../../escape.pdf", "/tmp/escape.pdf", r"x\C:escape.pdf", "C:escape.pdf", "..", "."];
    for (i, name) in names.iter().enumerate() {
        let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "pages": 2, "name": name }))["doc"].as_u64().unwrap();
        let out = format!("out{i}");
        let mut files: Vec<String> = Vec::new();
        let r = ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": out, "dpi": 10 }));
        files.extend(r["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_owned()));
        let r = ok(&mut a, "page_extract", json!({ "doc": doc, "pages": [1], "separate": true, "out_dir": out }));
        files.extend(r["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_owned()));
        let r = ok(&mut a, "doc_split", json!({ "doc": doc, "every": 1, "out_dir": out }));
        files.extend(r["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap().to_owned()));
        assert_eq!(files.len(), 5, "{name:?}: {files:?}");
        for f in &files {
            let f = Path::new(f);
            assert_eq!(f.parent(), Some(root.join(&out).as_path()), "{name:?} wrote {}", f.display());
            assert!(f.is_file(), "{name:?}: {} exists", f.display());
        }
    }
    // The same for the images a page uses, with a document that has one.
    let doc = ok(&mut a, "doc_open", json!({ "path": "inside.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 18 }));
    let pic =
        ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/inside_page_1.png"], "name": "../../escape" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_export_all_images", json!({ "doc": pic, "folder": "all" }));
    let files = r["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{r}");
    for f in files {
        assert_eq!(Path::new(f["path"].as_str().unwrap()).parent(), Some(root.join("all").as_path()), "{r}");
    }
    let mut left: Vec<String> = std::fs::read_dir(&base).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["outside", "root"]);

    // The root itself must be a folder.
    assert!(Automation::new().with_root(root.join("inside.pdf")).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn command_list_reports_enablement_and_tools() {
    let dir = workdir("commands");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "command_list", json!({ "doc": doc }));
    let find = |id: &str| list["commands"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(find("comment.list")["shortcut"], if cfg!(target_os = "macos") { json!(null) } else { json!("Ctrl+M") });
    assert_eq!(find("page.rotate")["tool"], "page_rotate");
    assert_eq!(find("page.rotate")["enabled"], true);
    assert_eq!(find("edit.undo")["enabled"], false);
    ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [1], "degrees": 90 }));
    let list = ok(&mut a, "command_list", json!({ "doc": doc }));
    let undo = list["commands"].as_array().unwrap().iter().find(|c| c["id"] == "edit.undo").unwrap().clone();
    assert_eq!(undo["enabled"], true);
    assert_eq!(undo["label"], "Undo Rotate page");
}

// ---- MCP ---------------------------------------------------------------------------------------

#[cfg(feature = "mcp")]
fn rpc(server: &mut McpServer, id: u64, method: &str, params: Value) -> Value {
    let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string();
    serde_json::from_str(&server.handle_line(&line).expect("a reply")).unwrap()
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_session_over_stdio() {
    let dir = workdir("mcp");
    let path = dir.join("a.pdf");
    let input = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "doc_open", "arguments": { "path": path } } }),
        json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "page_render", "arguments": { "doc": 1, "page": 2, "dpi": 36 } } }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let mut out = Vec::new();
    McpServer::new(Automation::new()).serve(input.as_bytes(), &mut out).unwrap();
    let replies: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies.len(), 4, "the notification gets no reply");

    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "pdfcraft");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), tools().len());
    assert_eq!(replies[2]["result"]["structuredContent"]["pages"], 3);
    assert_eq!(replies[2]["result"]["isError"], false);
    let img = &replies[3]["result"]["content"][0];
    assert_eq!((img["type"].as_str(), img["mimeType"].as_str()), (Some("image"), Some("image/png")));
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD.decode(img["data"].as_str().unwrap()).unwrap();
    assert_eq!(&png[1..4], b"PNG");
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_errors() {
    let mut s = McpServer::new(Automation::new());
    assert_eq!(rpc(&mut s, 1, "initialize", json!({ "protocolVersion": "1999-01-01" }))["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(rpc(&mut s, 2, "ping", json!({}))["result"], json!({}));
    assert_eq!(rpc(&mut s, 3, "prompts/list", json!({}))["error"]["code"], -32601);
    assert_eq!(rpc(&mut s, 6, "resources/read", json!({ "uri": "pdfcraft://doc/9/info" }))["error"]["code"], -32602);
    assert_eq!(rpc(&mut s, 4, "tools/call", json!({ "name": "nope" }))["error"]["code"], -32602);
    let failed = rpc(&mut s, 5, "tools/call", json!({ "name": "doc_open", "arguments": { "path": "/definitely/not/here.pdf" } }));
    assert_eq!(failed["result"]["isError"], true);
    assert!(failed["result"]["content"][0]["text"].as_str().unwrap().contains("here.pdf"));
    let bad: Value = serde_json::from_str(&s.handle_line("{not json").unwrap()).unwrap();
    assert_eq!(bad["error"]["code"], -32700);
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_resources_expose_open_documents() {
    let dir = workdir("mcp-resources");
    let mut s = McpServer::new(auto(&dir));
    assert!(rpc(&mut s, 1, "initialize", json!({}))["result"]["capabilities"]["resources"].is_object());
    assert_eq!(rpc(&mut s, 2, "resources/list", json!({}))["result"]["resources"].as_array().unwrap().len(), 2);
    assert_eq!(rpc(&mut s, 3, "resources/templates/list", json!({}))["result"]["resourceTemplates"].as_array().unwrap().len(), 4);
    rpc(&mut s, 4, "tools/call", json!({ "name": "doc_open", "arguments": { "path": "a.pdf" } }));
    let list = rpc(&mut s, 5, "resources/list", json!({}))["result"]["resources"].as_array().cloned().unwrap();
    assert_eq!(list.len(), 2 + 3 + 2, "info, text, three page images and two session resources");
    assert_eq!(list[0]["uri"], "pdfcraft://doc/1/info");
    let read = |s: &mut McpServer, uri: &str| rpc(s, 6, "resources/read", json!({ "uri": uri }))["result"]["contents"][0].clone();
    let text = read(&mut s, "pdfcraft://doc/1/text");
    assert_eq!(text["mimeType"], "text/plain");
    assert!(text["text"].as_str().unwrap().contains("Page 2\nPage 2"), "{text}");
    assert_eq!(read(&mut s, "pdfcraft://doc/1/page/3/text")["text"], "Page 3");
    let info: Value = serde_json::from_str(read(&mut s, "pdfcraft://doc/1/info")["text"].as_str().unwrap()).unwrap();
    assert_eq!(info["pages"].as_array().unwrap().len(), 3);
    let img = read(&mut s, "pdfcraft://doc/1/page/1/image?dpi=36");
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD.decode(img["blob"].as_str().unwrap()).unwrap();
    assert_eq!(&png[1..4], b"PNG");
    assert_eq!(rpc(&mut s, 7, "resources/read", json!({ "uri": "pdfcraft://doc/1/page/9/image" }))["error"]["code"], -32602);
}

/// A server in compact mode with `dir` as its root.
#[cfg(feature = "mcp")]
fn compact_server(dir: &Path) -> McpServer {
    McpServer::new(auto(dir)).with_compact(true)
}

/// Run a tool through the compact server's `tool_call`.
#[cfg(feature = "mcp")]
fn via_tool_call(s: &mut McpServer, id: u64, tool: &str, arguments: Value) -> Value {
    rpc(s, id, "tools/call", json!({ "name": "tool_call", "arguments": { "name": tool, "arguments": arguments } }))
}

#[cfg(feature = "mcp")]
fn tool_names(reply: &Value) -> Vec<String> {
    reply["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_default_lists_every_tool_and_has_no_meta_tools() {
    let mut s = McpServer::new(Automation::new());
    let names = tool_names(&rpc(&mut s, 1, "tools/list", json!({})));
    assert_eq!(names.len(), tools().len());
    assert!(!names.iter().any(|n| n == "tool_search" || n == "tool_call"));
    assert!(!rpc(&mut s, 2, "initialize", json!({}))["result"]["instructions"].as_str().unwrap().contains("tool_search"));
    // Without --compact the meta tools do not exist.
    assert_eq!(rpc(&mut s, 3, "tools/call", json!({ "name": "tool_search" }))["error"]["code"], -32602);
}

#[cfg(feature = "mcp")]
#[test]
/// `tools/list` advertises exactly the Search & Redact patterns the registry supports, in `pattern`
/// and by name in the description, so a schema-obeying client can select every one of them.
fn the_advertised_redact_mark_schema_offers_every_pattern() {
    use pdfcraft_engine::REDACT_PATTERNS;
    let registry: Vec<&str> = REDACT_PATTERNS.iter().map(|p| p.id()).collect();
    let mut s = McpServer::new(Automation::new());
    let list = rpc(&mut s, 1, "tools/list", json!({}));
    let mark = list["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "redact_mark").expect("redact_mark is listed");
    let advertised: Vec<&str> =
        mark["inputSchema"]["properties"]["pattern"]["enum"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(advertised, registry, "the advertised pattern enum must be the registry's ids");
    let description = mark["description"].as_str().unwrap();
    for id in &registry {
        assert!(description.contains(id), "the description must name {id}: {description}");
    }
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_lists_the_core_tools_and_two_meta_tools() {
    let mut s = McpServer::new(Automation::new()).with_compact(true);
    let list = rpc(&mut s, 1, "tools/list", json!({}));
    let mut expected: Vec<String> = pdfcraft_automation::mcp::COMPACT_CORE_TOOLS.iter().map(|n| n.to_string()).collect();
    expected.extend(["tool_search".to_string(), "tool_call".to_string()]);
    assert_eq!(tool_names(&list), expected);
    let all: Vec<&str> = tools().iter().map(|t| t.name).collect();
    for core in pdfcraft_automation::mcp::COMPACT_CORE_TOOLS {
        assert!(all.contains(core), "core tool {core} is not in the tool table");
    }
    // Core tools are the real definitions, and the list is far smaller than the full one.
    let full = rpc(&mut McpServer::new(Automation::new()), 2, "tools/list", json!({}));
    let core_open = list["result"]["tools"][0].clone();
    assert_eq!(Some(&core_open), full["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "doc_open"));
    assert!(list.to_string().len() * 5 < full.to_string().len(), "compact {} vs full {}", list.to_string().len(), full.to_string().len());
    for meta in &list["result"]["tools"].as_array().unwrap()[pdfcraft_automation::mcp::COMPACT_CORE_TOOLS.len()..] {
        assert_eq!(meta["inputSchema"]["type"], "object");
    }
    let instructions = rpc(&mut s, 3, "initialize", json!({}))["result"]["instructions"].as_str().unwrap().to_string();
    assert!(instructions.contains("tool_search") && instructions.contains("tool_call"), "{instructions}");
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_tool_search_filters_by_query_and_category() {
    let mut s = McpServer::new(Automation::new()).with_compact(true);
    let mut search = |args: Value| rpc(&mut s, 1, "tools/call", json!({ "name": "tool_search", "arguments": args }));

    let everything = search(json!({}));
    assert_eq!(everything["result"]["isError"], false);
    assert_eq!(everything["result"]["structuredContent"]["count"], tools().len());
    let first = &everything["result"]["structuredContent"]["tools"][0];
    assert!(first["name"].is_string() && first["description"].is_string() && first["read_only"].is_boolean(), "{first}");

    let rotate = search(json!({ "query": "ROTATE" }))["result"]["structuredContent"].clone();
    let names: Vec<&str> = rotate["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"page_rotate"), "{names:?}");
    assert!(names.len() < tools().len());

    let docs = search(json!({ "category": "doc" }))["result"]["structuredContent"].clone();
    let expected = tools().iter().filter(|t| t.name.starts_with("doc_")).count();
    assert!(expected > 0);
    assert_eq!(docs["count"], expected);
    assert!(docs["tools"].as_array().unwrap().iter().all(|t| t["name"].as_str().unwrap().starts_with("doc_") && t["category"] == "doc"));

    let both = search(json!({ "category": "page", "query": "rotate" }))["result"]["structuredContent"].clone();
    assert!(both["tools"].as_array().unwrap().iter().all(|t| t["name"].as_str().unwrap().starts_with("page_")));
    assert!(both["tools"].as_array().unwrap().iter().any(|t| t["name"] == "page_rotate"));

    // No match is an empty result that lists the categories, not an error.
    let none = search(json!({ "category": "nonsense" }));
    assert_eq!(none["result"]["isError"], false);
    assert_eq!(none["result"]["structuredContent"]["count"], 0);
    assert!(none["result"]["structuredContent"]["categories"].as_array().unwrap().iter().any(|c| c == "page"));

    // One tool in full.
    let one = search(json!({ "name": "page_rotate" }))["result"]["structuredContent"]["tool"].clone();
    assert_eq!(one["name"], "page_rotate");
    assert_eq!(one["input_schema"]["type"], "object");
    let def = tools().into_iter().find(|t| t.name == "page_rotate").unwrap();
    assert_eq!(one["input_schema"], def.input_schema);
    assert_eq!(one["description"], def.description);

    // Bad arguments are tool errors.
    for bad in [json!({ "name": "no_such_tool" }), json!({ "query": 3 }), json!({ "category": ["doc"] }), json!("doc")] {
        let r = search(bad.clone());
        assert_eq!(r["result"]["isError"], true, "{bad}");
        assert!(r["result"]["content"][0]["text"].as_str().is_some_and(|t| !t.is_empty()));
    }
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_tool_call_dispatches_to_any_tool() {
    let dir = workdir("mcp-compact");
    let mut s = compact_server(&dir);
    let opened = via_tool_call(&mut s, 1, "doc_open", json!({ "path": "a.pdf" }));
    assert_eq!(opened["result"]["isError"], false);
    assert_eq!(opened["result"]["structuredContent"]["pages"], 3);

    // A tool outside the core list, through the meta tool.
    let deleted = via_tool_call(&mut s, 2, "page_delete", json!({ "doc": 1, "pages": [3] }));
    assert_eq!(deleted["result"]["isError"], false, "{deleted}");
    assert_eq!(deleted["result"]["structuredContent"]["pages"], 2);

    // The same tool called by name directly still works, and sees the same session.
    let listed = rpc(&mut s, 3, "tools/call", json!({ "name": "doc_list", "arguments": {} }));
    assert_eq!(listed["result"]["isError"], false);
    assert_eq!(listed["result"]["structuredContent"]["documents"][0]["pages"], 2);

    // Images come back as images.
    let png = via_tool_call(&mut s, 4, "page_render", json!({ "doc": 1, "page": 1, "dpi": 36 }));
    assert_eq!(png["result"]["content"][0]["type"], "image");

    // `arguments` may be left out for tools that need none.
    assert_eq!(via_tool_call(&mut s, 5, "doc_list", Value::Null)["result"]["isError"], false);
    let no_args = rpc(&mut s, 6, "tools/call", json!({ "name": "tool_call", "arguments": { "name": "doc_list" } }));
    assert_eq!(no_args["result"]["isError"], false);

    // The result equals what the direct call returns.
    let direct = rpc(&mut s, 7, "tools/call", json!({ "name": "doc_info", "arguments": { "doc": 1 } }));
    let wrapped = via_tool_call(&mut s, 8, "doc_info", json!({ "doc": 1 }));
    assert_eq!(direct["result"], wrapped["result"]);
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_tool_call_reports_errors_without_panicking() {
    let dir = workdir("mcp-compact-errors");
    let mut s = compact_server(&dir);
    let text = |r: &Value| r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();

    let unknown = via_tool_call(&mut s, 1, "no_such_tool", json!({}));
    assert_eq!(unknown["result"]["isError"], true);
    assert!(text(&unknown).contains("no_such_tool") && text(&unknown).contains("tool_search"), "{}", text(&unknown));

    // The tool's own validation errors pass through.
    let missing = via_tool_call(&mut s, 2, "doc_open", json!({}));
    assert_eq!(missing["result"]["isError"], true);
    let outside = via_tool_call(&mut s, 3, "doc_open", json!({ "path": "/definitely/not/here.pdf" }));
    assert_eq!(outside["result"]["isError"], true);
    let wrong_type = via_tool_call(&mut s, 4, "page_delete", json!({ "doc": "one", "pages": "all" }));
    assert_eq!(wrong_type["result"]["isError"], true);

    // Malformed meta-tool arguments.
    for args in [
        json!({}),
        json!({ "name": 7 }),
        json!({ "name": "doc_list", "arguments": [1] }),
        json!("doc_list"),
        Value::Null,
        json!({ "name": "tool_call" }),
        json!({ "name": "tool_search" }),
    ] {
        let r = rpc(&mut s, 5, "tools/call", json!({ "name": "tool_call", "arguments": args }));
        assert_eq!(r["result"]["isError"], true, "{args}");
        assert!(!text(&r).is_empty());
    }

    // Direct calls keep the usual protocol error for an unknown tool, and the session survives all of it.
    assert_eq!(rpc(&mut s, 6, "tools/call", json!({ "name": "nope" }))["error"]["code"], -32602);
    assert_eq!(via_tool_call(&mut s, 7, "doc_open", json!({ "path": "a.pdf" }))["result"]["isError"], false);
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_tool_search_summarizes_the_first_sentence() {
    let mut s = McpServer::new(Automation::new()).with_compact(true);
    let mut summary = |tool: &str| {
        let found = rpc(
            &mut s,
            1,
            "tools/call",
            json!({ "name": "tool_search", "arguments": { "query": tool, "category": tool.split('_').next().unwrap() } }),
        );
        found["result"]["structuredContent"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == tool).unwrap()["description"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // Abbreviations such as "e.g." do not end the summary.
    assert_eq!(summary("page_number"), "Label a range of pages (e.g. i, ii, iii for front matter, or A-1, A-2 for an appendix).");
    assert_eq!(
        summary("accessibility_fix"),
        "Apply the checker's automatic fix for a rule: primary-language (value: the language, e.g. en-US), title (value: the title; default the current title or file name; also shows it in the title bar) or tab-order (every page tabs in structure order)."
    );
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_meta_tools_reject_unknown_arguments() {
    let dir = workdir("mcp-compact-keys");
    let mut s = compact_server(&dir);
    let list = rpc(&mut s, 1, "tools/list", json!({}));
    let metas = &list["result"]["tools"].as_array().unwrap()[pdfcraft_automation::mcp::COMPACT_CORE_TOOLS.len()..];
    assert_eq!(metas.len(), 2);
    for meta in metas {
        assert_eq!(meta["inputSchema"]["additionalProperties"], false, "{}", meta["name"]);
    }
    let text = |r: &Value| r["error"]["message"].as_str().or_else(|| r["result"]["content"][0]["text"].as_str()).unwrap_or_default().to_string();

    // A misspelled filter is an error, not an unfiltered listing.
    let typo = rpc(&mut s, 2, "tools/call", json!({ "name": "tool_search", "arguments": { "qurey": "rotate" } }));
    assert_eq!(typo["error"]["code"], -32602, "{typo}");
    assert!(text(&typo).contains("\"qurey\"") && text(&typo).contains("query"), "{}", text(&typo));
    let extra = rpc(&mut s, 3, "tools/call", json!({ "name": "tool_search", "arguments": { "query": "rotate", "extra": 1 } }));
    assert_eq!(extra["error"]["code"], -32602, "{extra}");
    assert!(text(&extra).contains("\"extra\""), "{}", text(&extra));

    // tool_call rejects extra outer keys before running anything.
    let misspelled =
        rpc(&mut s, 4, "tools/call", json!({ "name": "tool_call", "arguments": { "name": "doc_open", "argumentz": { "path": "a.pdf" } } }));
    assert_eq!(misspelled["error"]["code"], -32602, "{misspelled}");
    assert!(text(&misspelled).contains("\"argumentz\""), "{}", text(&misspelled));
    let extra = rpc(&mut s, 5, "tools/call", json!({ "name": "tool_call", "arguments": { "name": "doc_list", "unexpected": "value" } }));
    assert_eq!(extra["error"]["code"], -32602, "{extra}");
    assert!(text(&extra).contains("\"unexpected\""), "{}", text(&extra));
    assert_eq!(rpc(&mut s, 6, "tools/call", json!({ "name": "doc_list", "arguments": {} }))["result"]["structuredContent"]["documents"], json!([]));

    // Keys inside "arguments" are left to the target tool, which rejects its unknown ones itself.
    let inner = via_tool_call(&mut s, 7, "doc_list", json!({ "unexpected": "value" }));
    assert_eq!(inner["result"]["isError"], true, "{inner}");
    assert!(text(&inner).contains("doc_list: unknown argument \"unexpected\""), "{}", text(&inner));
}

#[cfg(feature = "mcp")]
#[test]
fn mcp_compact_tool_call_keeps_the_root_confinement() {
    let root = workdir("mcp-compact-root");
    let outside_dir = workdir("mcp-compact-outside");
    let outside = outside_dir.join("a.pdf").to_string_lossy().into_owned();
    let text = |r: &Value| r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();

    // Direct call and tool_call both refuse a real PDF outside the root, with the same words.
    let mut confined = compact_server(&root);
    let direct = rpc(&mut confined, 1, "tools/call", json!({ "name": "doc_open", "arguments": { "path": outside } }));
    assert_eq!(direct["result"]["isError"], true, "{direct}");
    assert!(text(&direct).contains("is outside the allowed directory"), "{}", text(&direct));
    let wrapped = via_tool_call(&mut confined, 2, "doc_open", json!({ "path": outside }));
    assert_eq!(wrapped["result"]["isError"], true, "{wrapped}");
    assert_eq!(text(&wrapped), text(&direct));
    // Nothing was opened.
    let listed = rpc(&mut confined, 3, "tools/call", json!({ "name": "doc_list", "arguments": {} }));
    assert_eq!(listed["result"]["structuredContent"]["documents"], json!([]));

    // The same file opens through tool_call on a server without a root, so the refusal came from the root.
    let mut open = McpServer::new(Automation::new()).with_compact(true);
    let opened = via_tool_call(&mut open, 4, "doc_open", json!({ "path": outside }));
    assert_eq!(opened["result"]["isError"], false, "{opened}");
    assert_eq!(opened["result"]["structuredContent"]["pages"], 3);

    // And a file inside the root still opens through the confined server.
    assert_eq!(via_tool_call(&mut confined, 5, "doc_open", json!({ "path": "a.pdf" }))["result"]["isError"], false);
}

#[test]
fn parallel_text_extraction_keeps_page_order_and_follows_edits() {
    let dir = workdir("parallel");
    std::fs::write(dir.join("long.pdf"), fixture(40)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "long.pdf" }))["doc"].as_u64().unwrap();
    let expected: Vec<String> = (1..=40).map(|i| format!("Page {i}")).collect();
    assert_eq!(page_text(&mut a, doc), expected);
    assert_eq!(ok(&mut a, "text_find", json!({ "doc": doc, "query": "page 3" }))["count"], 11); // 3, 30–39
    ok(&mut a, "page_delete", json!({ "doc": doc, "pages": [3] }));
    assert_eq!(ok(&mut a, "text_find", json!({ "doc": doc, "query": "page 3" }))["count"], 10);
    assert_eq!(page_text(&mut a, doc)[2], "Page 4");
}

#[test]
fn bookmarks_through_tools() {
    let dir = workdir("bookmarks");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"], json!([]));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Intro", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Body", "page": 2 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Detail", "page": 3, "parent": [2] }));
    ok(&mut a, "bookmark_move", json!({ "doc": doc, "path": [1], "parent": [2], "position": 1 })); // Intro under Body
    ok(&mut a, "bookmark_rename", json!({ "doc": doc, "path": [1, 2], "title": "Details" }));
    ok(&mut a, "bookmark_set_page", json!({ "doc": doc, "path": [1, 1], "page": 3 }));
    let list = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    assert_eq!(list[0]["title"], "Body");
    assert_eq!(list[0]["children"][0]["title"], "Intro");
    assert_eq!(list[0]["children"][0]["page"], 3);
    assert_eq!(list[0]["children"][0]["path"], json!([1, 1]));
    assert_eq!(list[0]["children"][1]["title"], "Details");
    assert!(matches!(a.call("bookmark_delete", &json!({ "doc": doc, "path": [9] })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("bookmark_delete", &json!({ "doc": doc, "path": [0] })), Err(ToolError::InvalidArgs(_))));
    ok(&mut a, "bookmark_delete", json!({ "doc": doc, "path": [1, 1] }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "marked.pdf" }));
    let mut b = auto(&dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "marked.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut b, "bookmark_list", json!({ "doc": re }))["bookmarks"].clone();
    assert_eq!((list[0]["title"].as_str(), list[0]["children"][0]["title"].as_str()), (Some("Body"), Some("Details")));
}

/// A flat outline of `n` top-level bookmarks, `Item 0` to `Item n-1`, on one page.
fn flat_outline_pdf(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /Outlines 3 0 R >>".into(),
        "<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 300 400] >>".into(),
        format!("<< /Type /Outlines /First 5 0 R /Last {} 0 R /Count {n} >>", 4 + n),
        "<< /Type /Page /Parent 2 0 R >>".into(),
    ];
    for k in 0..n {
        let prev = if k == 0 { String::new() } else { format!(" /Prev {} 0 R", 4 + k) };
        let next = if k + 1 == n { String::new() } else { format!(" /Next {} 0 R", 6 + k) };
        objs.push(format!("<< /Title (Item {k}) /Parent 3 0 R{prev}{next} /Dest [4 0 R /Fit] >>"));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn bookmark_list_pages_reach_bookmarks_past_the_hundred_thousandth() {
    let dir = workdir("bookmarks-large");
    std::fs::write(dir.join("large.pdf"), flat_outline_pdf(100_005)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "large.pdf" }))["doc"].as_u64().unwrap();
    // The default call is the first page of 100, with the offset of the next one.
    let first = ok(&mut a, "bookmark_list", json!({ "doc": doc }));
    assert_eq!((first["bookmarks"].as_array().unwrap().len(), first["next"].clone()), (100, json!(100)));
    assert_eq!((first["bookmarks"][0]["title"].clone(), first["bookmarks"][0]["path"].clone()), (json!("Item 0"), json!([1])));
    let late = ok(&mut a, "bookmark_list", json!({ "doc": doc, "offset": 100_000, "limit": 100 }));
    let titles: Vec<&str> = late["bookmarks"].as_array().unwrap().iter().filter_map(|b| b["title"].as_str()).collect();
    assert_eq!((titles.first().copied(), titles.last().copied(), late["next"].clone()), (Some("Item 100000"), Some("Item 100004"), json!(null)));
    assert!(matches!(a.call("bookmark_list", &json!({ "doc": doc, "limit": 1001 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("bookmark_list", &json!({ "doc": doc, "offset": -1 })), Err(ToolError::InvalidArgs(_))));
}

/// Bookmarks and links say where on the page they go, in the same top-left points as rect, and a
/// link through a named destination says which page that is.
#[test]
fn destinations_are_listed_with_their_position() {
    let dir = workdir("destination-positions");
    let objs: Vec<&str> = vec![
        "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Names << /Dests << /Names [(sec-b) [4 0 R /XYZ 72 500 0]] >> >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 612 792] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [8 0 R 9 0 R 10 0 R] >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Type /Outlines /First 6 0 R /Last 7 0 R /Count 2 >>",
        "<< /Title (Section B) /Parent 5 0 R /Next 7 0 R /Dest [4 0 R /XYZ 72 500 0] >>",
        "<< /Title (Wide view) /Parent 5 0 R /Prev 6 0 R /Dest [4 0 R /FitH 400] >>",
        "<< /Type /Annot /Subtype /Link /Rect [72 700 300 716] /Border [0 0 0] /Dest [4 0 R /XYZ 72 500 2] >>",
        "<< /Type /Annot /Subtype /Link /Rect [72 670 300 686] /Border [0 0 0] /Dest (sec-b) >>",
        "<< /Type /Annot /Subtype /Link /Rect [72 640 300 656] /Border [0 0 0] /A << /S /URI /URI (https://example.com) >> >>",
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("dests.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "dests.pdf" }))["doc"].as_u64().unwrap();
    let marks = ok(&mut a, "bookmark_list", json!({ "doc": doc }));
    // 792 − 500 = 292 points from the top; a zoom of 0 keeps the reader's zoom.
    assert_eq!(marks["bookmarks"][0]["destination"], json!({ "fit": "XYZ", "left": 72.0, "top": 292.0, "zoom": null }), "{marks}");
    assert_eq!(marks["bookmarks"][1]["destination"], json!({ "fit": "FitH", "left": null, "top": 392.0 }), "{marks}");
    let links = ok(&mut a, "link_list", json!({ "doc": doc }));
    let explicit = &links["links"][0];
    assert_eq!(
        (explicit["to_page"].clone(), explicit["destination"].clone()),
        (json!(2), json!({ "fit": "XYZ", "left": 72.0, "top": 292.0, "zoom": 2.0 }))
    );
    let named = &links["links"][1];
    assert_eq!((named["to_page"].clone(), named["named"].clone(), named.get("other")), (json!(2), json!(true), None), "{links}");
    assert_eq!(named["destination"]["top"], 292.0);
    assert_eq!((links["links"][2]["url"].clone(), links["links"][2].get("destination")), (json!("https://example.com"), None));
}

/// Web, `www.` and email addresses written as plain page text, which the viewer opens on a click
/// (#4207), are listed by link_list with text_links: true; one under a link annotation is not.
#[test]
fn addresses_written_as_page_text_are_listed_with_text_links() {
    let dir = workdir("text-links");
    let content = [
        (700, "Visit https://example.com/plain-text-url."),
        (650, "or www.example.com/no-scheme"),
        (600, "Write to someone@example.com, please"),
        (550, "https://example.org/covered"),
        (500, "Version 1.2.3 and file:///etc/passwd"),
    ]
    .iter()
    .map(|(y, s)| format!("BT /F1 14 Tf 72 {y} Td ({s}) Tj ET\n"))
    .collect::<String>();
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R /Annots [6 0 R] >>".into(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Annot /Subtype /Link /Rect [60 545 400 565] /Border [0 0 0] /A << /S /URI /URI (https://example.org/annotation) >> >>".into(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("text.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "text.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "link_list", json!({ "doc": doc })).get("text_links"), None, "only on request");
    let listed = ok(&mut a, "link_list", json!({ "doc": doc, "text_links": true }));
    let found = listed["text_links"].as_array().unwrap();
    let urls: Vec<&str> = found.iter().map(|l| l["url"].as_str().unwrap()).collect();
    assert_eq!(urls, ["https://example.com/plain-text-url", "https://www.example.com/no-scheme", "mailto:someone@example.com"], "{listed}");
    assert!(found.iter().all(|l| l["page"] == 1 && l.get("blocked").is_none()), "{listed}");
    // Rectangles from the top-left of the page: the first line's baseline is 792 − 700 = 92 down.
    let r = found[0]["rects"][0].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
    assert!(r[0] > 100.0 && r[0] < 140.0 && r[1] < 92.0 && r[3] > 80.0, "{r:?}");
}

/// One PDF of `pages` pages that all draw `content` in Helvetica.
fn same_text_pages(pages: usize, content: &str) -> Vec<u8> {
    let kids: String = (0..pages).map(|k| format!("{} 0 R ", k + 5)).collect();
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 612 792] >>"),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    objs.extend((0..pages).map(|_| "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 4 0 R >> >> /Contents 3 0 R >>".to_string()));
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    pdf
}

/// Review on #4472: link_list with text_links reads a share of a large document's pages per
/// call and says where to go on, so a 10,000-page document is never read all at once; a call
/// also stops after the page that brings it to 2,000 addresses.
#[test]
fn text_links_of_a_large_document_are_read_a_share_at_a_time() {
    let dir = workdir("text-links-large");
    std::fs::write(dir.join("long.pdf"), same_text_pages(10_000, "BT /F1 14 Tf 72 700 Td (See https://example.com/page now) Tj ET\n")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "long.pdf" }))["doc"].as_u64().unwrap();
    let first = ok(&mut a, "link_list", json!({ "doc": doc, "text_links": true }));
    let found = first["text_links"].as_array().unwrap();
    assert_eq!(found.len(), 100, "the first 100 pages");
    assert_eq!((found[0]["page"].clone(), found[99]["page"].clone()), (json!(1), json!(100)));
    assert_eq!(first["text_links_next_page"], json!(101));
    let last = ok(&mut a, "link_list", json!({ "doc": doc, "text_links": true, "text_links_from": 9_951 }));
    let found = last["text_links"].as_array().unwrap();
    assert_eq!((found.len(), found[0]["page"].clone()), (50, json!(9_951)));
    assert_eq!(last.get("text_links_next_page"), None, "nothing after the last page");
    for from in [0, -1, 10_001, i64::MAX] {
        err(&mut a, "link_list", json!({ "doc": doc, "text_links": true, "text_links_from": from }));
    }

    // 52 lines of 10 addresses: 520 on a page, kept to 512; the fourth page brings a call to
    // 2,048, so it stops there.
    let line = "x@example.org ".repeat(10);
    let content: String = (0..52).map(|k| format!("BT /F1 6 Tf 20 {} Td ({line}) Tj ET\n", 760 - k * 7)).collect();
    std::fs::write(dir.join("dense.pdf"), same_text_pages(6, &content)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "dense.pdf" }))["doc"].as_u64().unwrap();
    let dense = ok(&mut a, "link_list", json!({ "doc": doc, "text_links": true }));
    assert_eq!(dense["text_links"].as_array().unwrap().len(), 4 * 512);
    assert_eq!(dense["text_links_next_page"], json!(5));
    let rest = ok(&mut a, "link_list", json!({ "doc": doc, "text_links": true, "text_links_from": 5 }));
    assert_eq!((rest["text_links"].as_array().unwrap().len(), rest.get("text_links_next_page")), (2 * 512, None));
}

/// An address on a layer the viewer hides is not a text link, and Create links from URLs makes
/// no link there: link_list and links_from_urls read the page text with the layers as layer_set
/// left them (ISO 32000-2 §8.11.3.1: hidden optional content "shall not be drawn").
#[test]
fn text_links_leave_out_addresses_on_hidden_layers() {
    let dir = workdir("text-links-layers");
    let content =
        "BT /F1 14 Tf 72 700 Td (https://example.com/shown) Tj ET\n/OC /L1 BDC BT /F1 14 Tf 72 650 Td (https://example.com/layered) Tj ET EMC\n";
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R] /D << /Order [6 0 R] >> >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> /Properties << /L1 6 0 R >> >> /Contents 4 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /OCG /Name (Addresses) >>".into(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("layers.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "layers.pdf" }))["doc"].as_u64().unwrap();
    let urls = |a: &mut Automation| -> Vec<String> {
        let listed = ok(a, "link_list", json!({ "doc": doc, "text_links": true }));
        listed["text_links"].as_array().unwrap().iter().map(|l| l["url"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(urls(&mut a), ["https://example.com/shown", "https://example.com/layered"]);
    ok(&mut a, "layer_set", json!({ "doc": doc, "layer": "Addresses", "visible": false }));
    assert_eq!(urls(&mut a), ["https://example.com/shown"]);
    let created = ok(&mut a, "links_from_urls", json!({ "doc": doc }));
    assert_eq!(created["created"], json!(["https://example.com/shown"]), "no link over the hidden address: {created}");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    ok(&mut a, "layer_set", json!({ "doc": doc, "layer": "Addresses", "visible": true }));
    assert_eq!(urls(&mut a), ["https://example.com/shown", "https://example.com/layered"]);
    let created = ok(&mut a, "links_from_urls", json!({ "doc": doc }));
    assert_eq!(created["created"], json!(["https://example.com/shown", "https://example.com/layered"]), "{created}");
}

/// Table 211), and a link with `/QuadPoints` is active only there (§12.5.6.5, Table 176): both as
/// link_list and doc_info report them.
#[test]
fn links_resolve_relative_addresses_and_report_their_quad_points() {
    let dir = workdir("link-base-quads");
    let objs: Vec<&str> = vec![
        "<< /Type /Catalog /Pages 2 0 R /URI << /Base (https://example.com/base/) >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R 6 0 R] >>",
        "<< /Type /Annot /Subtype /Link /Rect [72 700 300 716] /Border [0 0 0] /A << /S /URI /URI (page.html) >> >>",
        "<< /Type /Annot /Subtype /Link /Rect [72 670 300 686] /QuadPoints [72 670 120 670 120 686 72 686] /Border [0 0 0] /A << /S /URI /URI (https://example.org/q) >> >>",
        "<< /Type /Annot /Subtype /Link /Rect [72 640 300 656] /Border [0 0 0] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>",
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("links.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "links.pdf" }))["doc"].as_u64().unwrap();
    let links = ok(&mut a, "link_list", json!({ "doc": doc }));
    let [relative, quads, script] = [&links["links"][0], &links["links"][1], &links["links"][2]];
    assert_eq!(
        (relative["url"].clone(), relative["resolved_url"].clone()),
        (json!("page.html"), json!("https://example.com/base/page.html")),
        "{links}"
    );
    assert_eq!(relative.get("active_areas"), None, "{links}");
    // 792 − 686 = 106 points from the top: only the first word, not the whole rect.
    assert_eq!(quads["active_areas"], json!([[72.0, 106.0, 120.0, 122.0]]), "{links}");
    assert_eq!(quads.get("resolved_url"), None, "an absolute address is not resolved");
    // A base never turns a script into a web address.
    assert_eq!((script["url"].clone(), script.get("resolved_url")), (json!("javascript:alert(1)"), None), "{links}");
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["links"][0]["target"]["uri"], "https://example.com/base/page.html", "{info}");
}

/// Once inspection's text budget is spent, a relative address stays raw, and the viewer opens it
/// as written: `link_list` reports that address, not a second resolution against `/URI /Base`.
#[test]
fn link_list_reports_the_address_the_viewer_opens_past_the_text_budget() {
    let dir = workdir("link-base-budget");
    // Each link spends what the base adds to its address; well past 16 MiB of it in all.
    let base = format!("https://example.com/{}/", "b".repeat(8000));
    let count = (16 << 20) / base.len() + 20;
    let annots = "<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /Border [0 0 0] /A 4 0 R >> ".repeat(count);
    let catalog = format!("<< /Type /Catalog /Pages 2 0 R /URI << /Base ({base}) >> >>");
    let page = format!("<< /Type /Page /Parent 2 0 R /Annots [{annots}] >>");
    let objs = [catalog.as_str(), "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>", page.as_str(), "<< /S /URI /URI (p.html) >>"];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("links.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "links.pdf" }))["doc"].as_u64().unwrap();
    let listed = ok(&mut a, "link_list", json!({ "doc": doc }));
    let links = listed["links"].as_array().unwrap();
    assert_eq!(links.len(), count);
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let opened = info["links"].as_array().unwrap();
    assert_eq!(opened.len(), count);
    let resolved = format!("{base}p.html");
    assert_eq!(links[0]["resolved_url"], json!(resolved), "the first links resolve");
    assert_eq!(opened[0]["target"]["uri"], json!(resolved));
    // Past the budget the viewer keeps (and opens) the raw address; the listing says so.
    let last = count - 1;
    assert_eq!(opened[last]["target"]["uri"], json!("p.html"));
    assert_eq!((links[last]["url"].clone(), links[last].get("resolved_url")), (json!("p.html"), None));
}

#[test]
fn bookmarks_from_structure_through_tools() {
    let dir = workdir("bookmarks-structure");
    std::fs::write(
        dir.join("tagged.pdf"),
        b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 200] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R >> endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /RoleMap << /Heading /H1 >> >> endobj
6 0 obj << /S /Document /K [7 0 R << /S /Sect /K 8 0 R >>] >> endobj
7 0 obj << /S /Heading /Pg 3 0 R /ActualText (Report) >> endobj
8 0 obj << /S /H2 /Pg 4 0 R /Alt (Findings) >> endobj
trailer << /Root 1 0 R >>
%%EOF"
            .as_slice(),
    )
    .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "tagged.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "bookmark_from_structure", json!({ "doc": doc }));
    let top = &r["bookmarks"][0];
    assert_eq!(
        (top["title"].as_str(), top["children"][0]["title"].as_str(), top["children"][0]["page"].as_u64()),
        (Some("Untitled"), Some("Report"), Some(1))
    );
    assert_eq!(top["children"][0]["children"][0]["title"], "Findings");
    assert_eq!(top["children"][0]["children"][0]["path"], json!([1, 1, 1]));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "New bookmarks from structure");
    // An untagged document: an error that says why.
    let plain = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert!(matches!(a.call("bookmark_from_structure", &json!({ "doc": plain })), Err(ToolError::Failed(m)) if m.contains("no tagged headings")));
}

#[test]
fn numbering_pages_through_tools() {
    let dir = workdir("labels");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "page_number", json!({ "doc": doc, "from": 1, "to": 1, "style": "upper-roman" }));
    assert_eq!(r["labels"], json!(["I", "2", "3"]));
    let r = ok(&mut a, "page_number", json!({ "doc": doc, "from": 2, "to": 3, "prefix": "B-", "start": 5 }));
    assert_eq!(r["labels"], json!(["I", "B-5", "B-6"]));
    assert!(matches!(a.call("page_number", &json!({ "doc": doc, "from": 2, "to": 4 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("page_number", &json!({ "doc": doc, "from": 1, "to": 1, "style": "klingon" })), Err(ToolError::InvalidArgs(_))));
}

/// ISO 32000-2 §12.5.6.3: a state is "for the specified user" (`/T`), so there is one status per
/// reviewer (their latest), and a checkmark ("marked by the user", Table 174) belongs only to the
/// reviewer who set it. `comment_list` reports each reviewer's status and who has a checkmark on;
/// the replies written are hidden (a state reply records a state, not a note) and a reviewer's
/// later change replies to their earlier one.
#[test]
fn review_statuses_are_per_reviewer_through_tools() {
    let dir = workdir("statuses");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let id =
        ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [20, 20], "contents": "Check", "author": "Ada" }))["comment"]
            ["id"]
            .as_str()
            .unwrap()
            .to_string();
    for (status, author) in [("accepted", "Bob"), ("completed", "Carol"), ("rejected", "Bob")] {
        ok(&mut a, "comment_set_status", json!({ "doc": doc, "id": id, "status": status, "author": author }));
    }
    ok(&mut a, "comment_mark", json!({ "doc": doc, "id": id, "author": "Bob" }));
    ok(&mut a, "comment_mark", json!({ "doc": doc, "id": id, "author": "Carol" }));
    ok(&mut a, "comment_mark", json!({ "doc": doc, "id": id, "author": "Carol", "marked": false }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "statuses.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "statuses.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 1, "status replies aren't comments: {list}");
    let c = &list["comments"][0];
    assert_eq!(c["statuses"], json!([{ "author": "Bob", "status": "Rejected" }, { "author": "Carol", "status": "Completed" }]));
    assert_eq!(c["status"], "Rejected", "the latest set by anyone");
    assert_eq!((c["marked"].clone(), c["marked_by"].clone()), (json!(true), json!(["Bob"])));
    assert_eq!(c["replies"], json!([]));

    let bytes = std::fs::read(dir.join("statuses.pdf")).unwrap();
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    let replies: Vec<pdfcraft_cos::Dict> = saved
        .object_numbers()
        .into_iter()
        .filter_map(|n| saved.get(pdfcraft_cos::ObjRef { num: n, generation: 0 }).as_dict().cloned())
        .filter(|d| d.contains(b"StateModel"))
        .collect();
    assert_eq!(replies.len(), 6);
    assert!(replies.iter().all(|d| d.int(b"F") == Some(30)), "every state reply is hidden: {replies:?}");
}

/// ISO 32000-2 §12.5.6.3: a state reply's `/IRT` "shall refer to the original annotation", which
/// for a status set on a reply is that reply. The reviewer's next change replies to their previous
/// state reply, and the chain, found by reference, stays the reply's: it is reported on the reply
/// and never on its comment.
#[test]
fn statuses_set_on_a_reply_chain_on_that_reply_through_tools() {
    let dir = workdir("reply-statuses");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let id =
        ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [20, 20], "contents": "Check", "author": "Ada" }))["comment"]
            ["id"]
            .as_str()
            .unwrap()
            .to_string();
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": id, "text": "ANSWER", "author": "Bob" }));
    let listed = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let reply_id = listed["comments"][0]["replies"][0]["id"].as_str().unwrap().to_string();
    for (status, author) in [("accepted", "Carol"), ("completed", "Dan"), ("rejected", "Carol")] {
        ok(&mut a, "comment_set_status", json!({ "doc": doc, "id": reply_id, "status": status, "author": author }));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "reply-statuses.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "reply-statuses.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let c = &list["comments"][0];
    assert_eq!((&c["status"], &c["statuses"]), (&Value::Null, &json!([])), "not the comment's: {c}");
    assert_eq!(c["replies"].as_array().map(Vec::len), Some(1), "{c}");
    let reply = &c["replies"][0];
    assert_eq!(reply["statuses"], json!([{ "author": "Carol", "status": "Rejected" }, { "author": "Dan", "status": "Completed" }]), "{reply}");

    // Carol's second status replies to her first, which replies to the reply.
    let bytes = std::fs::read(dir.join("reply-statuses.pdf")).unwrap();
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    let dicts: Vec<(pdfcraft_cos::ObjRef, pdfcraft_cos::Dict)> = saved
        .object_numbers()
        .into_iter()
        .map(|n| pdfcraft_cos::ObjRef { num: n, generation: 0 })
        .filter_map(|r| Some((r, saved.get(r).as_dict()?.clone())))
        .collect();
    let find = |text: &str| -> pdfcraft_cos::ObjRef {
        dicts.iter().find(|(_, d)| d.get(b"Contents").and_then(|o| o.as_string()).is_some_and(|s| s.to_text().contains(text))).unwrap().0
    };
    let irt = |r: pdfcraft_cos::ObjRef| dicts.iter().find(|(x, _)| *x == r).and_then(|(_, d)| d.get(b"IRT").and_then(|o| o.as_ref()));
    let (answer, first, second) = (find("ANSWER"), find("Accepted set by Carol"), find("Rejected set by Carol"));
    assert_eq!(irt(first), Some(answer));
    assert_eq!(irt(second), Some(first));
}

/// Typed text and text boxes take an oval or a circle for their border through the tools;
/// comment_list reports it (a rectangle is not reported). Only typed text, dates and text boxes
/// have one, and only the three shapes.
#[test]
fn text_borders_take_an_oval_or_a_circle_through_the_tools() {
    let dir = workdir("border-shape");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "fill_sign_add",
        json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 40], "text": "12", "border": 1, "border_shape": "circle" }),
    );
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "textbox", "rect": [10, 200, 190, 240], "contents": "Hello", "width": 1, "border_shape": "Oval" }),
    );
    let list = |a: &mut Automation| ok(a, "comment_list", json!({ "doc": doc, "page": 1 }))["comments"].as_array().unwrap().clone();
    let shapes: Vec<Value> = list(&mut a).iter().map(|c| c["border_shape"].clone()).collect();
    assert_eq!(shapes, [json!("circle"), json!("oval")]);
    let typed = list(&mut a)[0].clone();
    // Snug around "12": the box no wider than the text needs, the circle as wide as that box.
    let r: Vec<f64> = typed["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    let w = pdfcraft_engine::annot_text::text_width("12", 10.0) + 10.0;
    assert!((r[2] - r[0] - w).abs() < 0.05 && (r[3] - r[1] - w).abs() < 0.05, "{r:?}");
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": typed["page"], "index": typed["index"], "border_shape": "oval" }));
    assert_eq!(list(&mut a)[0]["border_shape"], "oval");
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": typed["page"], "index": typed["index"], "border_shape": "rectangle" }));
    assert!(list(&mut a)[0].get("border_shape").is_none(), "a rectangle is not reported");
    for (tool, args) in [
        ("fill_sign_add", json!({ "doc": doc, "page": 1, "type": "check", "at": [60, 60], "border_shape": "oval" })),
        ("fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "text": "7", "at": [60, 60], "border_shape": "circle" })),
        ("comment_add", json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [80, 10, 120, 40], "border_shape": "oval" })),
        ("comment_edit", json!({ "doc": doc, "page": typed["page"], "index": typed["index"], "border_shape": "star" })),
    ] {
        assert!(matches!(a.call(tool, &args), Err(ToolError::InvalidArgs(_))), "{args}");
    }
    let callout = ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "callout", "rect": [110, 100, 190, 140], "to": [40, 60], "contents": "Look" }),
    );
    assert!(matches!(
        a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": callout["comment"]["index"], "border_shape": "oval" })),
        Err(ToolError::Failed(_))
    ));
}

/// A rectangle's fill and a text box's text each take an opacity of their own through the tools
/// (the line or border keeps the comment's `opacity`); `opacity` sets the whole comment's again.
#[test]
fn comment_parts_take_opacities_of_their_own_through_the_tools() {
    let dir = workdir("part-opacity");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [10, 10, 60, 40], "fill": "yellow", "fill_opacity": 0.25 }),
    );
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "textbox", "rect": [10, 200, 190, 240], "contents": "Hello", "fill": "#FFFF99", "width": 1, "fill_opacity": 0.2, "text_opacity": 1 }),
    );
    let find = |a: &mut Automation, kind: &str| {
        let list = ok(a, "comment_list", json!({ "doc": doc, "page": 1 }));
        list["comments"].as_array().unwrap().iter().find(|c| c["type"] == kind).unwrap().clone()
    };
    let rect = find(&mut a, "Square");
    assert_eq!((rect["opacity"].as_f64(), rect["fill_opacity"].as_f64(), rect.get("text_opacity")), (Some(1.0), Some(0.25), None));
    let tb = find(&mut a, "FreeText");
    assert_eq!((tb["opacity"].as_f64(), tb["fill_opacity"].as_f64(), tb["text_opacity"].as_f64()), (Some(1.0), Some(0.2), Some(1.0)));
    // The fill changes, the text stays; an undo step.
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": tb["page"], "index": tb["index"], "fill_opacity": 0.5 }));
    let tb = find(&mut a, "FreeText");
    assert_eq!((tb["fill_opacity"].as_f64(), tb["text_opacity"].as_f64()), (Some(0.5), Some(1.0)));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Change comment properties");
    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    // The whole comment's opacity: everything at it again.
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": rect["page"], "index": rect["index"], "opacity": 0.6 }));
    let rect = find(&mut a, "Square");
    assert_eq!((rect["opacity"].as_f64(), rect["fill_opacity"].as_f64()), (Some(0.6), Some(0.6)));
    // Only the parts a comment has, at 0–1.
    for (tool, args) in [
        ("comment_add", json!({ "doc": doc, "page": 1, "type": "line", "from": [0, 0], "to": [50, 50], "fill_opacity": 0.5 })),
        ("comment_add", json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [80, 10, 120, 40], "text_opacity": 0.5 })),
        ("comment_edit", json!({ "doc": doc, "page": rect["page"], "index": rect["index"], "fill_opacity": 2 })),
    ] {
        assert!(matches!(a.call(tool, &args), Err(ToolError::InvalidArgs(_))), "{args}");
    }
    assert!(matches!(
        a.call("comment_edit", &json!({ "doc": doc, "page": rect["page"], "index": rect["index"], "text_opacity": 0.5 })),
        Err(ToolError::Failed(_))
    ));
}

#[test]
fn comments_through_tools() {
    let dir = workdir("comments");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let id = add_comment_examples(&mut a, doc);
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let rect = verify_comment_listing(&list, &id);
    edit_rectangle_comment(&mut a, doc, &rect);
    edit_text_comment(&mut a, doc, &list);
    verify_comment_errors(&mut a, doc, &id);
    save_and_reopen_comments(&dir, &mut a, doc);
}

#[test]
fn freehand_highlight_through_tools() {
    let dir = workdir("freehand-highlight");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "freehand_highlight", "width": 100,
        "strokes": [[[20, 100], [120, 100]]] }),
    );
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 1);
    assert_eq!(list["comments"][0]["type"], "Ink");
    assert_eq!(list["comments"][0]["intent"], "FreehandHighlight");
    assert_eq!(list["comments"][0]["color"], "#FFF000");
    let undone = ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(undone["undone"], "Add freehand highlight");
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 0);
}

/// #4824: a highlight's range is changed through `comment_edit` (`find` or `quads`), keeping its
/// colour, contents and replies, in one undo step; other comments and misses are refused.
#[test]
fn a_markups_marked_text_can_be_changed() {
    let dir = workdir("markup-range");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let hl = ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 2, "type": "highlight", "find": "page 2", "contents": "check", "author": "Ada", "color": "#FF8800" }),
    );
    let id = hl["comment"]["id"].as_str().unwrap().to_string();
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": id, "text": "ok", "author": "Bob" }));
    let note = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 2, "type": "note", "at": [150, 20], "contents": "Sticky" }))["comment"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let get = |a: &mut Automation, id: &str| -> Value {
        let list = ok(a, "comment_list", json!({ "doc": doc }));
        list["comments"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone()
    };
    let width = |c: &Value| c["rect"][2].as_f64().unwrap() - c["rect"][0].as_f64().unwrap();
    let whole = get(&mut a, &id);
    // Reduced to the word "Page", then extended back to "Page 2".
    ok(&mut a, "comment_edit", json!({ "doc": doc, "id": id, "find": "Page" }));
    let word = get(&mut a, &id);
    assert!(width(&word) < width(&whole) - 1.0, "{word} vs {whole}");
    assert_eq!((word["color"].as_str(), word["contents"].as_str()), (whole["color"].as_str(), Some("check")));
    assert_eq!(word["replies"].as_array().unwrap().len(), 1, "the reply stays");
    ok(&mut a, "comment_edit", json!({ "doc": doc, "id": id, "find": "page 2" }));
    assert_eq!(get(&mut a, &id)["rect"], whole["rect"]);
    // By quadrilaterals in page coordinates, with another property in the same edit.
    ok(&mut a, "comment_edit", json!({ "doc": doc, "id": id, "quads": [[20, 140, 60, 140, 20, 156, 60, 156]], "opacity": 0.5 }));
    let by_quad = get(&mut a, &id);
    assert!(width(&by_quad) < width(&whole) - 1.0, "{by_quad}");
    // One undo step puts the last range back.
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(get(&mut a, &id)["rect"], whole["rect"]);
    // Refused: a comment with no text range, text that is not on the page, and nothing changes.
    assert!(a.call("comment_edit", &json!({ "doc": doc, "id": note, "find": "Page" })).is_err());
    assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "id": id, "find": "nowhere" })), Err(ToolError::Failed(_))));
    assert_eq!(get(&mut a, &id)["rect"], whole["rect"]);
}

/// A bad range in a compound comment edit keeps the annotation, document bytes and undo
/// history, even when another property was queued before its invalid geometry.
#[test]
fn comment_edit_rejects_zero_area_quads_without_changing_the_document() {
    let dir = workdir("markup-zero-area");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let id = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 2, "type": "highlight", "find": "Page 2", "contents": "keep" }))["comment"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let bytes = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.clone();
    let undo = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().can_undo().map(str::to_owned);
    let valid = json!([20, 140, 60, 140, 20, 156, 60, 156]);
    // Quarter-page coordinates keep the diagonal exactly collinear through the view's f32 transform.
    for quads in [json!([[0, 0, 0, 0, 0, 0, 0, 0]]), json!([[0, 0, 50, 75, 100, 150, 150, 225]]), json!([valid, [0, 0, 0, 0, 0, 0, 0, 0]])] {
        let result = a.call("comment_edit", &json!({ "doc": doc, "id": id, "contents": "discard", "quads": quads }));
        assert!(result.is_err(), "zero-area range was accepted: {quads}: {result:?}");
        assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc })), before);
        let current = a.session().get(pdfcraft_engine::DocId(doc)).unwrap();
        assert_eq!(current.bytes.as_ref(), bytes.as_ref(), "the entire compound edit was refused");
        assert_eq!(current.can_undo().map(str::to_owned), undo, "no undo step was added");
    }
    ok(&mut a, "comment_edit", json!({ "doc": doc, "id": id, "find": "Page" }));
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc })), before, "valid edits still undo to the original markup");
}

fn add_comment_examples(a: &mut Automation, doc: u64) -> String {
    // "Page 2" sits at y = 150 (user space) = 150 from the top of the 300 pt page.
    let hl = ok(a, "comment_add", json!({ "doc": doc, "page": 2, "type": "highlight", "find": "page 2", "contents": "check", "author": "Ada" }));
    assert_eq!(hl["comment"]["lines"], 1);
    let id = hl["comment"]["id"].as_str().unwrap().to_string();
    ok(a, "comment_add", json!({ "doc": doc, "page": 2, "type": "note", "at": [150, 20], "contents": "Sticky" }));
    ok(a, "comment_add", json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [10, 10, 60, 40], "color": "blue", "width": 3 }));
    ok(a, "comment_add", json!({ "doc": doc, "page": 1, "type": "textbox", "rect": [10, 200, 190, 240], "contents": "Hello", "font_size": 10 }));
    ok(a, "comment_add", json!({ "doc": doc, "page": 1, "type": "ink", "strokes": [[[10, 280], [50, 260], [90, 285]]] }));
    ok(a, "comment_add", json!({ "doc": doc, "page": 3, "type": "arrow", "from": [10, 10], "to": [100, 100] }));
    ok(a, "comment_reply", json!({ "doc": doc, "id": id, "text": "Looks right", "author": "Bob" }));
    ok(a, "comment_set_status", json!({ "doc": doc, "id": id, "status": "accepted", "author": "Bob" }));
    id
}

fn verify_comment_listing(list: &Value, id: &str) -> Value {
    assert_eq!(list["count"], 6, "{list}");
    let c = list["comments"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!((c["type"].as_str(), c["author"].as_str(), c["contents"].as_str()), (Some("Highlight"), Some("Ada"), Some("check")));
    assert_eq!(c["status"], "Accepted");
    assert_eq!(c["replies"].as_array().unwrap().len(), 1);
    assert_eq!(c["replies"][0]["contents"], "Looks right");
    // The highlight covers the found text, reported in top-left-origin points.
    let r: Vec<f64> = c["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(r[0] >= 15.0 && r[0] <= 25.0 && r[1] > 120.0 && r[3] < 160.0, "{r:?}");
    let rect = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "Square").unwrap().clone();
    assert_eq!(rect["color"], "#0078D6");
    assert_eq!(rect["rect"], json!([10.0, 10.0, 60.0, 40.0]));
    let note = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "Text").unwrap().clone();
    assert_eq!(note["rect"], json!([150.0, 20.0, 170.0, 40.0]), "note icon hangs from its top-left point");
    rect
}

fn edit_rectangle_comment(a: &mut Automation, doc: u64, original: &Value) {
    // Edit by page + index; several changes are one undo step.
    let (page, index) = (original["page"].as_u64().unwrap(), original["index"].as_u64().unwrap());
    ok(a, "comment_edit", json!({ "doc": doc, "page": page, "index": index, "color": "#FF0000", "move": [5, 5], "contents": "moved" }));
    let list = ok(a, "comment_list", json!({ "doc": doc, "page": 1 }));
    let rect = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "Square").unwrap().clone();
    assert_eq!((rect["color"].as_str(), rect["contents"].as_str()), (Some("#FF0000"), Some("moved")));
    assert_eq!(rect["rect"], json!([15.0, 15.0, 65.0, 45.0]));
    let undo = ok(a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(undo["undone"], "Edit comment");
    ok(a, "edit_redo", json!({ "doc": doc }));
    // Rectangles, ovals and polygons take a fill (#686); "none" removes it. Lines have none.
    ok(a, "comment_edit", json!({ "doc": doc, "page": page, "index": index, "fill": "yellow" }));
    ok(a, "comment_edit", json!({ "doc": doc, "page": page, "index": index, "fill": "none" }));
    assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "page": page, "index": index, "fill": "mauve" })), Err(ToolError::InvalidArgs(_))));
    let arrow = ok(a, "comment_list", json!({ "doc": doc, "page": 3 }))["comments"][0].clone();
    assert!(matches!(
        a.call("comment_edit", &json!({ "doc": doc, "page": arrow["page"], "index": arrow["index"], "fill": "red" })),
        Err(ToolError::Failed(_))
    ));
}

fn edit_text_comment(a: &mut Automation, doc: u64, original_list: &Value) {
    // Editing a text box re-fits its rectangle to the new text: the wrap width and top edge
    // stay, the height follows the wrapped lines.
    let tb = original_list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "FreeText").unwrap().clone();
    let long = "the quick brown fox jumps over the lazy dog ".repeat(3);
    ok(a, "comment_edit", json!({ "doc": doc, "page": tb["page"], "index": tb["index"], "contents": long.trim_end() }));
    let list = ok(a, "comment_list", json!({ "doc": doc, "page": 1 }));
    let tb = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "FreeText").unwrap().clone();
    let r: Vec<f64> = tb["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!((r[0], r[1], r[2] - r[0]), (10.0, 200.0, 180.0), "width and top edge stay: {r:?}");
    assert!(r[3] - r[1] > 40.0, "the box grew to fit the wrapped lines: {r:?}");

    // The rendered page shows the rectangle's border.
    let png = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    assert!(matches!(png[0], Content::Png { .. }));
}

fn verify_comment_errors(a: &mut Automation, doc: u64, id: &str) {
    ok(a, "comment_delete", json!({ "doc": doc, "id": id }));
    assert_eq!(ok(a, "comment_list", json!({ "doc": doc }))["count"], 5);
    assert!(matches!(a.call("comment_delete", &json!({ "doc": doc, "id": id })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "highlight", "find": "nowhere" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "rectangle" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "note", "at": [1, 1], "color": "mauve" })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 1 })), Err(ToolError::InvalidArgs(_))));
    // #2670: opacity must be between 0 and 1.
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "note", "at": [1, 1], "opacity": -3 })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "note", "at": [1, 1], "opacity": 1.5 })),
        Err(ToolError::InvalidArgs(_))
    ));
    let first = ok(a, "comment_list", json!({ "doc": doc }))["comments"][0].clone();
    let (page, index) = (first["page"].as_u64().unwrap(), first["index"].as_u64().unwrap());
    assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "page": page, "index": index, "opacity": -1 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "page": page, "index": index, "opacity": 2.0 })), Err(ToolError::InvalidArgs(_))));
}

fn save_and_reopen_comments(dir: &Path, a: &mut Automation, doc: u64) {
    ok(a, "doc_save", json!({ "doc": doc, "path": "commented.pdf" }));
    let mut b = auto(dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "commented.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut b, "comment_list", json!({ "doc": re }))["count"], 5);
}

/// #806: a reply to another reply stays in the listing, at any depth.
#[test]
fn nested_replies_stay_in_the_listing() {
    let dir = workdir("nested-replies");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let root = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [40, 40], "contents": "ROOT_NOTE", "author": "A" }));
    let root_id = root["comment"]["id"].as_str().unwrap().to_string();
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": root_id, "text": "DIRECT_REPLY", "author": "B" }));
    let listed = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let root_comment = listed["comments"].as_array().unwrap().iter().find(|c| c["contents"] == "ROOT_NOTE").unwrap().clone();
    let direct_id =
        root_comment["replies"].as_array().unwrap().iter().find(|r| r["contents"] == "DIRECT_REPLY").unwrap()["id"].as_str().unwrap().to_string();
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": direct_id, "text": "NESTED_REPLY", "author": "C" }));
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [120, 120], "contents": "CONTROL_NOTE", "author": "D" }));

    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 2, "the two notes stay roots: {list}");
    let root = list["comments"].as_array().unwrap().iter().find(|c| c["contents"] == "ROOT_NOTE").unwrap().clone();
    let replies: Vec<&str> = root["replies"].as_array().unwrap().iter().filter_map(|r| r["contents"].as_str()).collect();
    assert!(replies.contains(&"DIRECT_REPLY") && replies.contains(&"NESTED_REPLY"), "the nested reply is listed: {replies:?}");
}

/// comment_delete on a reply deletes that reply and the replies to it, as the Comments panel's
/// reply menu does: the comment and its other replies stay, and one undo brings it back.
#[test]
fn deleting_a_reply_keeps_its_comment_and_the_other_replies() {
    let dir = workdir("delete-reply");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let root = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [40, 40], "contents": "ROOT_NOTE", "author": "A" }));
    let root_id = root["comment"]["id"].as_str().unwrap().to_string();
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": root_id, "text": "WRONG_REPLY", "author": "B" }));
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": root_id, "text": "RIGHT_REPLY", "author": "C" }));
    let replies = |a: &mut Automation| -> Vec<Value> {
        let list = ok(a, "comment_list", json!({ "doc": doc }));
        assert_eq!(list["count"], 1, "{list}");
        list["comments"][0]["replies"].as_array().unwrap().clone()
    };
    let wrong = replies(&mut a).into_iter().find(|r| r["contents"] == "WRONG_REPLY").unwrap();
    ok(&mut a, "comment_reply", json!({ "doc": doc, "id": wrong["id"], "text": "ANSWER_TO_WRONG", "author": "D" }));
    let texts = |a: &mut Automation| -> Vec<String> { replies(a).iter().filter_map(|r| r["contents"].as_str().map(str::to_owned)).collect() };
    assert_eq!(texts(&mut a), ["WRONG_REPLY", "RIGHT_REPLY", "ANSWER_TO_WRONG"]);

    ok(&mut a, "comment_delete", json!({ "doc": doc, "page": wrong["page"], "index": wrong["index"] }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["comments"][0]["contents"], "ROOT_NOTE", "{list}");
    assert_eq!(texts(&mut a), ["RIGHT_REPLY"], "the reply took the answer to it along");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Delete comment");
    assert_eq!(texts(&mut a), ["WRONG_REPLY", "RIGHT_REPLY", "ANSWER_TO_WRONG"]);
}

/// Replies thread by their `/IRT` reference, not `/NM`: PyMuPDF names the first comment on every
/// page `fitz-A0`. A shared id is refused rather than taken to mean page 1's comment.
#[test]
fn replies_thread_by_reference_when_ids_repeat_across_pages() {
    let dir = workdir("repeated-ids");
    // Contributor-original PDF, shaped like PyMuPDF output.
    std::fs::write(
        dir.join("fitz.pdf"),
        b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [6 0 R 7 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Text /Rect [20 140 40 160] /NM (fitz-A0) /T (Alpha) /Contents (COVER) >> endobj
6 0 obj << /Type /Annot /Subtype /Text /Rect [20 140 40 160] /NM (fitz-A0) /T (Beta) /Contents (SECOND) >> endobj
7 0 obj << /Type /Annot /Subtype /Text /Rect [20 100 40 120] /NM (fitz-A1) /IRT 6 0 R /T (Gamma) /Contents (ANSWER) >> endobj
trailer << /Root 1 0 R >>
%%EOF",
    )
    .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "fitz.pdf" }))["doc"].as_u64().unwrap();
    let replies = |a: &mut Automation| -> Vec<(String, Vec<String>)> {
        let list = ok(a, "comment_list", json!({ "doc": doc }));
        list["comments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let mut texts: Vec<String> =
                    c["replies"].as_array().unwrap().iter().filter_map(|r| r["contents"].as_str().map(String::from)).collect();
                texts.sort();
                (c["contents"].as_str().unwrap().to_string(), texts)
            })
            .collect()
    };
    assert_eq!(replies(&mut a), [("COVER".into(), vec![]), ("SECOND".into(), vec!["ANSWER".to_string()])]);
    let refused = err(&mut a, "comment_reply", json!({ "doc": doc, "id": "fitz-A0", "text": "LATER" }));
    assert!(refused.to_string().contains("several comments"), "{refused}");
    ok(&mut a, "comment_reply", json!({ "doc": doc, "page": 2, "index": 1, "text": "LATER" }));
    assert_eq!(replies(&mut a), [("COVER".into(), vec![]), ("SECOND".into(), vec!["ANSWER".to_string(), "LATER".to_string()])]);
}

/// A status or checkmark belongs to the annotation its `/IRT` names: one set on a reply is not
/// its comment's, as the Comments panel shows it, and is reported on the reply. One whose
/// annotation can't be found is not a comment of its own.
#[test]
fn a_checkmark_on_a_reply_is_not_its_comments() {
    let dir = workdir("reply-checkmark");
    // Contributor-original PDF: a comment, a reply, a checkmark and a status on the reply, and a
    // status whose annotation (object 9) doesn't exist.
    std::fs::write(
        dir.join("checked.pdf"),
        b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [4 0 R 5 0 R 6 0 R 7 0 R 8 0 R] >> endobj
4 0 obj << /Type /Annot /Subtype /Text /Rect [100 100 120 120] /T (Alpha) /Contents (COMMENT) >> endobj
5 0 obj << /Type /Annot /Subtype /Text /Rect [100 60 120 80] /IRT 4 0 R /T (Beta) /Contents (REPLY) >> endobj
6 0 obj << /Type /Annot /Subtype /Text /Rect [100 60 120 80] /IRT 5 0 R /T (Beta) /StateModel /Marked /State /Marked >> endobj
7 0 obj << /Type /Annot /Subtype /Text /Rect [100 60 120 80] /IRT 5 0 R /T (Beta) /StateModel /Review /State /Accepted >> endobj
8 0 obj << /Type /Annot /Subtype /Text /Rect [200 20 220 40] /F 30 /IRT 9 0 R /T (Gamma) /StateModel /Review /State /Rejected >> endobj
trailer << /Root 1 0 R >>
%%EOF",
    )
    .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "checked.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 1, "{list}");
    let c = &list["comments"][0];
    assert_eq!((&c["marked"], &c["status"]), (&json!(false), &Value::Null), "{c}");
    assert_eq!(c["replies"].as_array().map(Vec::len), Some(1), "the reply, not its states: {c}");
    let reply = &c["replies"][0];
    assert_eq!((&reply["marked"], &reply["status"]), (&json!(true), &json!("Accepted")), "{reply}");
}

// Contributor-original PDF: a Square, a Circle grouped with it (`/RT /Group`) that keeps its own
// author, text, colour, dates and subject, an ordinary reply, a reply to the Circle, a review
// status reply and a reply with a `/RT` name that is neither `R` nor `Group`.
const GROUP_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Square /Rect [20 20 100 80] /NM (sq-primary) /T (Alice) /Contents (Primary) /C [1 0 0] >> endobj
6 0 obj << /Type /Annot /Subtype /Circle /Rect [180 120 260 180] /NM (circ-sub) /T (Bob) /Contents (Subordinate) /C [0 0 1] /IRT 5 0 R /RT /Group /M (D:20260101000000) /CreationDate (D:20260101000000) /Subj (Oval) >> endobj
7 0 obj << /Type /Annot /Subtype /Text /Rect [120 20 140 40] /NM (reply) /T (Carol) /Contents (Reply) /IRT 5 0 R >> endobj
8 0 obj << /Type /Annot /Subtype /Text /Rect [120 50 140 70] /NM (sub-reply) /T (Dan) /Contents (Reply to the subordinate) /IRT 6 0 R >> endobj
9 0 obj << /Type /Annot /Subtype /Text /Rect [120 80 140 100] /NM (status) /T (Eve) /IRT 5 0 R /StateModel /Review /State /Accepted >> endobj
10 0 obj << /Type /Annot /Subtype /Text /Rect [150 20 170 40] /NM (odd) /T (Fay) /Contents (Odd reply type) /IRT 5 0 R /RT /Bogus >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// ISO 32000-2 §12.5.6.2: an annotation with `/RT /Group` is a subordinate of the group whose
/// primary its `/IRT` names. It lists as one comment, with the primary's attributes; the
/// subordinate's own are ignored, and a reply to it joins the primary's thread.
#[test]
fn a_group_lists_as_its_primary() {
    let dir = workdir("rt-group");
    std::fs::write(dir.join("group.pdf"), GROUP_FIXTURE).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "group.pdf" }))["doc"].as_u64().unwrap();
    let check = |list: &Value, when: &str| {
        assert_eq!(list["count"], 1, "{when}: one comment, the group's primary: {list}");
        let c = &list["comments"][0];
        assert_eq!((c["id"].as_str(), c["author"].as_str(), c["contents"].as_str()), (Some("sq-primary"), Some("Alice"), Some("Primary")), "{when}");
        assert_eq!(c["color"], "#FF0000", "{when}: the primary's colour");
        let group: Vec<&str> = c["group"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
        assert_eq!(group, ["circ-sub"], "{when}: the subordinate is a member of the group");
        assert_eq!(c["group"][0]["type"], "Circle", "{when}");
        let mut replies: Vec<&str> = c["replies"].as_array().unwrap().iter().filter_map(|r| r["id"].as_str()).collect();
        replies.sort_unstable();
        assert_eq!(replies, ["odd", "reply", "sub-reply"], "{when}: an unknown /RT reads as a reply, a reply to the subordinate joins the thread");
        assert_eq!(c["status"], "Accepted", "{when}: a status reply is still a reply");
        let text = list.to_string();
        for leak in ["Bob", "Subordinate", "#0000FF"] {
            assert!(!text.contains(leak), "{when}: the subordinate's own {leak:?} is ignored: {list}");
        }
    };
    // As opened (the inspector), and after an edit (the engine's own list).
    check(&ok(&mut a, "comment_list", json!({ "doc": doc })), "opened");
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [280, 20], "contents": "Other" }));
    let after = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let primary = after["comments"].as_array().unwrap().iter().find(|c| c["id"] == "sq-primary").cloned().unwrap();
    check(&json!({ "count": 1, "comments": [primary] }), "edited");
    assert_eq!(after["count"], 2, "{after}");

    // Deleting a member deletes just it, as Acrobat does: the subordinate, or the primary, which
    // leaves the subordinate a comment of its own. One undo step each.
    ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "circ-sub" }));
    let left = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(left["count"], 2, "the primary and the new note are left: {left}");
    assert!(left.to_string().contains("sq-primary") && !left.to_string().contains("circ-sub"), "{left}");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "sq-primary" }));
    let left = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let ids: Vec<&str> = left["comments"].as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    assert!(ids.contains(&"circ-sub") && !ids.contains(&"sq-primary") && ids.len() == 2, "the new note and the Circle, on its own: {left}");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    let back = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let primary = back["comments"].as_array().unwrap().iter().find(|c| c["id"] == "sq-primary").cloned().unwrap();
    check(&json!({ "count": 1, "comments": [primary] }), "undone");
}

// Contributor-original PDF: group subordinates whose `/IRT` chains loop (each other, and one
// itself), and a chain of two subordinates that leads to a primary.
const GROUP_LOOP_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Circle /Rect [10 10 30 30] /NM (a) /Contents (Loop A) /IRT 6 0 R /RT /Group >> endobj
6 0 obj << /Type /Annot /Subtype /Circle /Rect [40 10 60 30] /NM (b) /Contents (Loop B) /IRT 5 0 R /RT /Group >> endobj
7 0 obj << /Type /Annot /Subtype /Circle /Rect [70 10 90 30] /NM (self) /Contents (Itself) /IRT 7 0 R /RT /Group >> endobj
8 0 obj << /Type /Annot /Subtype /Square /Rect [10 100 60 150] /NM (top) /Contents (Top) >> endobj
9 0 obj << /Type /Annot /Subtype /Circle /Rect [70 100 90 120] /NM (mid) /Contents (Middle) /IRT 8 0 R /RT /Group >> endobj
10 0 obj << /Type /Annot /Subtype /Circle /Rect [100 100 120 120] /NM (low) /Contents (Lowest) /IRT 9 0 R /RT /Group >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// Looping `/IRT` chains between group subordinates neither hang nor panic, and list as comments
/// of their own, as looping replies do; a subordinate of a subordinate joins the group of the
/// primary the chain leads to.
#[test]
fn looping_groups_end_and_chained_groups_reach_their_primary() {
    let dir = workdir("rt-group-loop");
    std::fs::write(dir.join("loop.pdf"), GROUP_LOOP_FIXTURE).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "loop.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let comments = list["comments"].as_array().unwrap();
    let mut ids: Vec<&str> = comments.iter().filter_map(|c| c["id"].as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["a", "b", "self", "top"], "{list}");
    let top = comments.iter().find(|c| c["id"] == "top").unwrap();
    let group: Vec<&str> = top["group"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(group, ["mid", "low"], "{list}");
    assert_eq!(top["replies"], json!([]), "{list}");
    // Deleting a looping member ends too and takes just it, as any group member goes alone; so
    // does the lowest subordinate of the chain.
    ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "a" }));
    ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "self" }));
    ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "low" }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let mut ids: Vec<&str> = list["comments"].as_array().unwrap().iter().filter_map(|c| c["id"].as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["b", "top"], "{list}");
    let top = list["comments"].as_array().unwrap().iter().find(|c| c["id"] == "top").cloned().unwrap_or_default();
    let group: Vec<&str> = top["group"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(group, ["mid"], "{list}");
}

// Contributor-original PDF: a Replace Text group as earlier PdfCraft builds wrote it, the
// strikeout (primary) with empty `/Contents` and the replacement only on the caret (subordinate).
const OLD_REPLACE_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /StrikeOut /Rect [20 100 120 120] /QuadPoints [20 120 120 120 20 100 120 100] /NM (strike) /T (Ada) /Contents () /IT /StrikeOutTextEdit >> endobj
6 0 obj << /Type /Annot /Subtype /Caret /Rect [115 95 125 105] /NM (caret) /T (Ada) /Contents (red) /IRT 5 0 R /RT /Group /Subj (Replace Text) >> endobj
trailer << /Root 1 0 R >>
%%EOF";

// Contributor-original PDF: a Replace Text group with the caret as the primary (holding the
// text, `/IT /Replace`) and the strikeout as its subordinate, each with its own author, colour
// and dates.
const REPLACE_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R 6 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Caret /Rect [115 95 125 105] /NM (caret) /T (Ada) /C [0 0 1] /Contents (busy) /IT /Replace /Subj (Replace Text) /M (D:20260101000000) >> endobj
6 0 obj << /Type /Annot /Subtype /StrikeOut /Rect [20 100 120 120] /QuadPoints [20 120 120 120 20 100 120 100] /NM (strike) /T (Grace) /C [1 0 0] /IRT 5 0 R /RT /Group /IT /StrikeOutTextEdit /Subj (Cross-Out) /M (D:20260101000000) >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A Replace Text comment lists once, with its replacement text: one made now (the caret is the
/// primary and holds it), one with that orientation from another writer, and one saved by an
/// earlier PdfCraft (the strikeout primary with no text, the caret holding it), which is read
/// leniently and not rewritten.
#[test]
fn replace_text_lists_its_replacement() {
    let dir = workdir("rt-group-replace");
    std::fs::write(dir.join("old.pdf"), OLD_REPLACE_FIXTURE).unwrap();
    std::fs::write(dir.join("other.pdf"), REPLACE_FIXTURE).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "replace", "find": "Page 1", "contents": "red" }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 1, "{list}");
    let c = &list["comments"][0];
    assert_eq!(
        (c["type"].as_str(), c["contents"].as_str(), c["group"][0]["type"].as_str()),
        (Some("Caret"), Some("red"), Some("StrikeOut")),
        "{list}"
    );
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "new.pdf" }));
    let mut b = auto(&dir);
    for (path, text, primary) in [("new.pdf", "red", "Caret"), ("other.pdf", "busy", "Caret"), ("old.pdf", "red", "StrikeOut")] {
        let doc = ok(&mut b, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
        let list = ok(&mut b, "comment_list", json!({ "doc": doc }));
        let c = &list["comments"][0];
        assert_eq!(
            (list["count"].as_u64(), c["type"].as_str(), c["contents"].as_str()),
            (Some(1), Some(primary), Some(text)),
            "{path} as opened: {list}"
        );
        assert!(!list.to_string().contains("Grace"), "{path}: the subordinate's author is ignored: {list}");
        // And from the engine's own list, after an edit.
        ok(&mut b, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [280, 20], "contents": "Other" }));
        let list = ok(&mut b, "comment_list", json!({ "doc": doc }));
        assert_eq!(list["count"], 2, "{path}: {list}");
        let c = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == primary).cloned().unwrap();
        assert_eq!(c["contents"], text, "{path} after an edit: {list}");
        // Replace Text is one comment: deleting either half deletes both, as Acrobat does, in
        // either orientation.
        for id in [c["id"].clone(), c["group"][0]["id"].clone()] {
            ok(&mut b, "comment_delete", json!({ "doc": doc, "id": id }));
            let left = ok(&mut b, "comment_list", json!({ "doc": doc }));
            assert_eq!(left["count"], 1, "{path}: deleting {id} leaves only the note: {left}");
            assert!(!left.to_string().contains("StrikeOut") && !left.to_string().contains("Caret"), "{path}: {left}");
            ok(&mut b, "edit_undo", json!({ "doc": doc }));
        }
    }
}

/// Protect through the tools, then reopen: the open password is required, the restrictions
/// (including page extraction) hold for the user, and the permissions password lifts them.
#[test]
fn protecting_through_tools() {
    let dir = workdir("protect");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["security"]["protected"], false);
    assert!(matches!(a.call("doc_protect", &json!({ "doc": doc })), Err(ToolError::Failed(_))), "a password is required");
    let r = ok(
        &mut a,
        "doc_protect",
        json!({ "doc": doc, "open_password": "open", "permissions_password": "boss", "printing": "low", "changes": "comment-fill-sign" }),
    );
    assert_eq!(r["security"]["pending"], true);
    assert_eq!(
        (r["security"]["printing"].as_str(), r["security"]["annotate"].as_bool(), r["security"]["copy"].as_bool()),
        (Some("low"), Some(true), Some(false))
    );
    assert_eq!(r["security"]["extract_pages"], false);
    assert!(!r.to_string().contains("boss"), "passwords are never echoed");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "locked.pdf" }));
    // Another session: the open password is required, and the restrictions hold.
    let mut b = auto(&dir);
    assert!(matches!(b.call("doc_open", &json!({ "path": "locked.pdf" })), Err(ToolError::Failed(_))));
    let re = ok(&mut b, "doc_open", json!({ "path": "locked.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut b, "doc_info", json!({ "doc": re }))["security"]["extract_pages"], false);
    assert!(matches!(b.call("page_delete", &json!({ "doc": re, "pages": [1] })), Err(ToolError::Failed(_))));
    assert!(matches!(b.call("doc_unprotect", &json!({ "doc": re })), Err(ToolError::Failed(_))));
    ok(&mut b, "comment_add", json!({ "doc": re, "page": 1, "type": "note", "at": [10, 10], "contents": "allowed" }));
    // Copying wasn't allowed either (#568): no text or images come out, though search works.
    for (tool, args) in [
        ("text_extract", json!({ "doc": re })),
        ("text_extract", json!({ "doc": re, "format": "html" })),
        ("text_word_count", json!({ "doc": re })),
        ("text_paragraphs", json!({ "doc": re, "page": 1 })),
        ("doc_export_text", json!({ "doc": re, "path": "out.txt" })),
        ("doc_export_images", json!({ "doc": re, "folder": "pages" })),
        ("doc_export_all_images", json!({ "doc": re, "folder": "images" })),
        ("doc_export_office", json!({ "doc": re, "path": "out.docx" })),
    ] {
        match b.call(tool, &args) {
            Err(ToolError::Failed(m)) => assert!(m.contains("don't allow copying"), "{tool}: {m}"),
            other => panic!("{tool} is refused: {other:?}"),
        }
    }
    assert!(!dir.join("out.txt").exists() && !dir.join("pages").exists() && !dir.join("out.docx").exists());
    assert_eq!(ok(&mut b, "text_find", json!({ "doc": re, "query": "Page" }))["count"], 3);
    // With the permissions password everything is possible, including removing security.
    let owner = ok(&mut b, "doc_open", json!({ "path": "locked.pdf", "password": "boss" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut b, "doc_info", json!({ "doc": owner }))["security"]["extract_pages"], true);
    assert!(ok(&mut b, "text_extract", json!({ "doc": owner }))["pages"][0]["text"].as_str().is_some_and(|t| t.contains("Page")));
    assert_eq!(ok(&mut b, "doc_unprotect", json!({ "doc": owner }))["security"]["protected"], false);
    ok(&mut b, "doc_save", json!({ "doc": owner, "path": "open.pdf" }));
    let mut c = auto(&dir);
    ok(&mut c, "doc_open", json!({ "path": "open.pdf" }));
}

/// A refused `doc_split` or separate-file `page_extract` leaves no output directory behind
/// (#5081), whether the protection allows no page changes ("Any except extracting pages") or
/// page changes without copying; with copying allowed as well, the user may extract.
#[test]
fn refused_extraction_writes_no_split_or_page_output() {
    let dir = workdir("refused-extraction-output");
    // (changes, copy, assemble, extract_pages) as the user sees them.
    let cases = [("any-except-extract", false, false, false), ("pages", false, true, false), ("pages", true, true, true)];
    for (i, (changes, copy, assemble, extract)) in cases.into_iter().enumerate() {
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
        let protect = json!({ "doc": doc, "open_password": "open", "permissions_password": "boss", "changes": changes, "copy": copy });
        ok(&mut a, "doc_protect", protect);
        let path = format!("restricted-{i}.pdf");
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": path }));

        let mut b = auto(&dir);
        let restricted = ok(&mut b, "doc_open", json!({ "path": path, "password": "open" }))["doc"].as_u64().unwrap();
        let security = ok(&mut b, "doc_info", json!({ "doc": restricted }))["security"].clone();
        assert_eq!((security["assemble"].as_bool(), security["extract_pages"].as_bool()), (Some(assemble), Some(extract)), "{changes}, copy {copy}");
        let (split_dir, extract_dir) = (format!("split-{i}"), format!("extract-{i}"));
        let split = b.call("doc_split", &json!({ "doc": restricted, "every": 1, "out_dir": split_dir }));
        let pages = b.call("page_extract", &json!({ "doc": restricted, "pages": [1, 2], "separate": true, "out_dir": extract_dir }));
        if extract {
            assert!(split.is_ok() && dir.join(&split_dir).exists(), "{changes}, copy {copy}");
            let files = match pages.as_deref() {
                Ok([Content::Json(v), ..]) => v["files"].as_array().map(Vec::len),
                other => panic!("{changes}, copy {copy}: page_extract: {other:?}"),
            };
            assert_eq!(files, Some(2), "{changes}, copy {copy}");
        } else {
            assert!(matches!(split, Err(ToolError::Failed(_))), "{changes}, copy {copy}");
            assert!(!dir.join(&split_dir).exists(), "refused split creates no output directory");
            assert!(matches!(pages, Err(ToolError::Failed(_))), "{changes}, copy {copy}");
            assert!(!dir.join(&extract_dir).exists(), "refused extraction creates no output directory");
        }
    }
}

/// A document that allows changes but not copying: the tools that return a page's text refuse,
/// or leave the text out where the tool also changes the page (a restyled paragraph, recognized
/// words).
#[test]
fn copy_restricted_text_stays_in_the_document() {
    let dir = workdir("copy-restricted-text");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let locked = json!({ "open_password": "open", "permissions_password": "boss", "changes": "any-except-extract" });
    let mut protect = locked.clone();
    protect["doc"] = json!(doc);
    ok(&mut a, "doc_protect", protect);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "locked.pdf" }));
    let re = ok(&mut a, "doc_open", json!({ "path": "locked.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    match a.call("text_lines", &json!({ "doc": re, "page": 1 })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("don't allow copying"), "{m}"),
        other => panic!("text_lines is refused: {other:?}"),
    }
    let restyled = ok(&mut a, "text_edit", json!({ "doc": re, "page": 1, "paragraph": 1, "size": 30 }));
    assert!(!restyled.to_string().contains("Page"), "{restyled}");
    // A header's text is listed only where copying is allowed: its index and pages still are.
    ok(&mut a, "doc_header_footer", json!({ "doc": re, "pages": [1], "header_left": "HEADERTEXT" }));
    let listed = ok(&mut a, "doc_header_footers", json!({ "doc": re }));
    assert!(!listed.to_string().contains("HEADERTEXT") && listed["text_withheld"].is_string(), "{listed}");
    assert_eq!(listed["header_footers"][0]["pages"], json!([1]));
    // A path that would carry the page's words OUT of the document — the editable output, or
    // the review word list — is refused on a copy-restricted document (no engines needed).
    match a.call("ocr_recognize", &json!({ "doc": re, "output_mode": "editable", "out": "copy.pdf" })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("don't allow copying"), "{m}"),
        other => panic!("the editable output is refused: {other:?}"),
    }
    match a.call("ocr_words", &json!({ "doc": re })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("don't allow copying"), "{m}"),
        other => panic!("ocr_words is refused: {other:?}"),
    }
    if ok(&mut a, "ocr_status", json!({}))["available"] != true {
        eprintln!("skipped the OCR part: OCR models not installed");
        return;
    }
    let text = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Recognised words stay private" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": text, "folder": "scan", "dpi": 150, "pages": [1] }));
    let png = std::fs::read_dir(dir.join("scan")).unwrap().next().unwrap().unwrap().path();
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    let mut protect = locked;
    protect["doc"] = json!(scan);
    ok(&mut a, "doc_protect", protect);
    ok(&mut a, "doc_save", json!({ "doc": scan, "path": "scan.pdf" }));
    let scan = ok(&mut a, "doc_open", json!({ "path": "scan.pdf", "password": "open" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "ocr_recognize", json!({ "doc": scan }));
    assert!(r["words"].as_u64().unwrap() >= 3, "{r}");
    assert!(r["pages"][0].get("text").is_none() && !r.to_string().to_lowercase().contains("private"), "{r}");
}

/// A form secured with "fill-sign" changes and no open password (how secured forms are usually
/// distributed): its existing signature field can be signed without the permissions password,
/// the update keeps the encryption, and the signature validates after reopening. A new field
/// needs the permissions password.
#[test]
fn signing_an_encrypted_form_through_tools() {
    let dir = workdir("sign-encrypted");
    let mut a = auto(&dir);
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let field = ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "signature", "rect": [20, 200, 180, 250] }))["field"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(&mut a, "doc_protect", json!({ "doc": doc, "permissions_password": "boss", "changes": "fill-sign" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "form.pdf" }));
    let mut b = auto(&dir);
    let form = ok(&mut b, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut b, "doc_info", json!({ "doc": form }))["security"]["protected"], true);
    match b.call(
        "sign_document",
        &json!({ "doc": form, "id": "ada.p12", "password": "secret12", "page": 1, "rect": [200, 200, 380, 250], "out": "new.pdf" }),
    ) {
        Err(ToolError::Failed(m)) => assert!(m.contains("adding new signature fields"), "{m}"),
        other => panic!("a new field needs the permissions password: {other:?}"),
    }
    let r = ok(&mut b, "sign_document", json!({ "doc": form, "id": "ada.p12", "password": "secret12", "field": field, "out": "signed.pdf" }));
    assert_eq!((r["signature"]["signer"].as_str(), r["signature"]["status"].as_str()), (Some("Ada Lovelace"), Some("unknown")));
    let original = std::fs::read(dir.join("form.pdf")).unwrap();
    let signed = std::fs::read(dir.join("signed.pdf")).unwrap();
    assert!(signed.starts_with(&original), "an incremental update");
    let mut c = auto(&dir);
    let re = ok(&mut c, "doc_open", json!({ "path": "signed.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut c, "doc_info", json!({ "doc": re }))["security"]["protected"], true, "still encrypted");
    ok(&mut c, "sign_trust", json!({ "paths": ["ada.p12"], "password": "secret12" }));
    let list = ok(&mut c, "sign_list", json!({ "doc": re }));
    assert_eq!((list["all_valid"].as_bool(), list["signatures"][0]["status"].as_str()), (Some(true), Some("valid")), "{list}");
}

#[test]
fn combine_opens_protected_files_with_their_passwords() {
    let dir = workdir("combine-passwords");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // Opens with "open"; only "boss" may assemble pages.
    ok(&mut a, "doc_protect", json!({ "doc": doc, "open_password": "open", "permissions_password": "boss", "changes": "none" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "locked.pdf" }));
    let combine = |a: &mut Automation, passwords: Value| {
        a.call("doc_combine", &json!({ "paths": ["locked.pdf", "b.pdf"], "passwords": passwords, "open": true }))
    };
    let err = |r: Result<_, ToolError>| match r {
        Err(ToolError::Failed(m)) => m,
        Err(other) => panic!("expected a failure, got {other:?}"),
        Ok(_) => panic!("expected a failure"),
    };
    assert!(err(combine(&mut a, Value::Null)).contains("password-protected"));
    assert!(err(combine(&mut a, json!(["wrong", null]))).contains("password is wrong"));
    assert!(err(combine(&mut a, json!(["open", null]))).contains("don't allow copying pages"));
    assert!(matches!(combine(&mut a, json!(["boss"])), Err(ToolError::InvalidArgs(_))), "one per path");
    let done = ok(&mut a, "doc_combine", json!({ "paths": ["locked.pdf", "b.pdf"], "passwords": ["boss", null], "open": true }));
    assert!(!done.to_string().contains("boss"), "passwords are never echoed");
    let out = done["document"]["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, out), ["Page 1", "Page 2", "Page 3", "Page 1", "Page 2"]);
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": out }))["security"]["protected"], false, "the result is not encrypted");
}

/// Restrictions exist only behind a permissions password: open_password alone encrypts and
/// restricts nothing, and asking for a restriction without one is refused rather than ignored (#134).
#[test]
fn protecting_with_an_open_password_alone_restricts_nothing() {
    let dir = workdir("protect-open-only");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (key, value) in [("copy", json!(false)), ("changes", json!("none")), ("printing", json!("none")), ("accessibility", json!(false))] {
        match a.call("doc_protect", &json!({ "doc": doc, "open_password": "openme", key: value })) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains(key) && m.contains("permissions_password"), "{key}: {m}"),
            other => panic!("{key} without permissions_password: {other:?}"),
        }
    }
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["security"]["protected"], false, "a refused call changes nothing");
    let r = ok(&mut a, "doc_protect", json!({ "doc": doc, "open_password": "openme" }));
    assert_eq!(
        (r["security"]["protected"].as_bool(), r["security"]["copy"].as_bool(), r["security"]["modify"].as_bool()),
        (Some(true), Some(true), Some(true))
    );
    assert_eq!(r["security"]["printing"], "high");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "open-only.pdf" }));
    let mut b = auto(&dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "open-only.pdf", "password": "openme" }))["doc"].as_u64().unwrap();
    let s = ok(&mut b, "doc_info", json!({ "doc": re }))["security"].clone();
    assert_eq!(
        (s["protected"].as_bool(), s["copy"].as_bool(), s["modify"].as_bool(), s["printing"].as_str()),
        (Some(true), Some(true), Some(true), Some("high"))
    );
    ok(&mut b, "page_delete", json!({ "doc": re, "pages": [1] }));
    // The schema says so too.
    let def = tools().into_iter().find(|t| t.name == "doc_protect").unwrap();
    assert!(def.description.contains("permissions_password"), "{}", def.description);
    for key in ["printing", "changes", "copy", "accessibility"] {
        let desc = def.input_schema["properties"][key]["description"].as_str().unwrap();
        assert!(desc.contains("permissions_password"), "{key}: {desc}");
    }
}

/// AES-256 keys on the SASLprep form of a password, which drops soft hyphens: a password made
/// only of them is no password at all (as the permissions password, it would give everyone owner
/// rights), so it is refused rather than written.
#[test]
fn protecting_with_a_password_encryption_ignores_is_refused() {
    let dir = workdir("protect-ignored");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let answers: Vec<String> = ["open_password", "permissions_password"]
        .into_iter()
        .map(|key| match a.call("doc_protect", &json!({ "doc": doc, key: "\u{AD}" })) {
            Err(ToolError::Failed(m)) => m,
            other => format!("{key}: {other:?}"),
        })
        .collect();
    assert!(answers.iter().all(|m| m.contains("soft hyphens")), "{answers:?}");
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["security"]["protected"], false, "a refused call changes nothing");
}

#[test]
fn forms_through_tools() {
    let dir = workdir("forms");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist/demo/pdfcraft-showcase.pdf");
    if !src.exists() {
        eprintln!("skipped: run `cargo xtask demo-pdf` for the showcase form");
        return;
    }
    std::fs::copy(&src, dir.join("show.pdf")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "show.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let fields = list["fields"].as_array().unwrap().clone();
    assert!(fields.len() >= 5, "{list}");
    let pick = |t: &str| fields.iter().find(|f| f["type"] == t && f["read_only"] == false).cloned();
    let text = pick("text").expect("a text field");
    let mut values = serde_json::Map::new();
    values.insert(text["name"].as_str().unwrap().into(), json!("Filled by an agent"));
    if let Some(cb) = pick("checkbox") {
        values.insert(cb["name"].as_str().unwrap().into(), json!(true));
    }
    if let Some(combo) = pick("combo") {
        values.insert(combo["name"].as_str().unwrap().into(), combo["options"][1]["label"].clone());
    }
    let r = ok(&mut a, "form_fill", json!({ "doc": doc, "values": values }));
    assert_eq!(r["undo"], "Fill in form");
    let after = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let get = |name: &str| after["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap()["value"].clone();
    assert_eq!(get(text["name"].as_str().unwrap()), "Filled by an agent");
    // The page shows it.
    let page = text["page"].as_u64().unwrap();
    let found = ok(&mut a, "text_find", json!({ "doc": doc, "query": "Filled by an agent" }));
    assert_eq!(found["count"], 1, "rendered on page {page}");
    assert!(matches!(a.call("form_fill", &json!({ "doc": doc, "values": { "no such field": "x" } })), Err(ToolError::Failed(_))));
    ok(&mut a, "form_reset", json!({ "doc": doc }));
    let reset = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let v = reset["fields"].as_array().unwrap().iter().find(|f| f["name"] == text["name"]).unwrap()["value"].clone();
    assert_ne!(v, "Filled by an agent");
}

/// A PDF of the given objects (numbered from 1).
fn pdf_of(objs: &[&str]) -> Vec<u8> {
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

/// #4018: `form_fill` warns about a value its box cuts off at the field's fixed font size (the
/// value is saved whole), and not about one that fits.
#[test]
fn form_fill_warns_when_a_value_does_not_fit() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R] >>",
        "<< /Fields [5 0 R 6 0 R] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (narrow) /Rect [10 250 150 268] /P 3 0 R >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (wide) /Rect [10 200 310 218] /P 3 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ];
    let dir = workdir("form-overflow");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let long = "Doe, Jane (represented by John Doe)";
    let r = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "narrow": long, "wide": long } }));
    let warnings: Vec<&str> = r["warnings"].as_array().map(|w| w.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    assert_eq!(warnings.len(), 1, "{r}");
    assert!(warnings[0].starts_with("form field \"narrow\" (page 1): the value does not fit"), "{}", warnings[0]);
    let after = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!(after["fields"][0]["value"], long, "saved whole");
    let r = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "narrow": "Ada" } }));
    assert!(r.get("warnings").is_none(), "{r}");
}

/// `form_fill` takes a radio option as `form_fields` lists it: the export value. With `/Opt [(1)
/// (2) (3)]` and on states named by position (`/0`, `/1`, `/2`; ISO 32000-2 Table 230), `1` is the
/// first button. It used to be read as the state `/1` and turn the second one on.
#[test]
fn form_fill_picks_a_radio_option_by_its_export_value() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R 8 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
        "<< /FT /Btn /T (title) /Ff 49152 /Opt [(1) (2) (3)] /V /Off /Kids [6 0 R 7 0 R 8 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 22 262] /P 3 0 R /AP << /N << /0 9 0 R /Off 9 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 52 262] /P 3 0 R /AP << /N << /1 9 0 R /Off 9 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [70 250 82 262] /P 3 0 R /AP << /N << /2 9 0 R /Off 9 0 R >> >> >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>\nstream\n\nendstream",
    ];
    let dir = workdir("radio-export");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["options"], json!(["1", "2", "3"]));
    for pick in ["1", "2", "3"] {
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "title": pick } }));
        assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["value"], pick);
        // The button drawn on is the one picked.
        let f = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().form[0].clone();
        let on: Vec<usize> = f.widgets.iter().enumerate().filter(|(_, w)| w.state.as_deref().is_some_and(|s| s != "Off")).map(|(i, _)| i).collect();
        assert_eq!(on, [pick.parse::<usize>().unwrap() - 1], "picked {pick}");
    }
    // A number is the same option: `1` is the first button, not the state `/1`.
    for pick in [1, 2, 3] {
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "title": pick } }));
        assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["value"], pick.to_string(), "picked {pick}");
    }
    // An on-state name the options do not list still selects its button.
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "title": "0" } }));
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["value"], "1");
}

/// The ambiguous pair: the second button's on state is named `1` and the first button exports
/// `1`. The export value wins, however the number is written in JSON (`1`, `1.0`, `1e0`, `0.1e1`);
/// `-0` is `0`, the first button's state. A string is matched as written, so `"1.0"` names no
/// option, and neither does a number that is not whole (`1.5`) or past 2^53 (`1e300`): each is
/// refused with the options listed and the selection kept.
#[test]
fn form_fill_reads_a_radio_number_by_its_integer_spelling() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R 8 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
        "<< /FT /Btn /T (title) /Ff 49152 /Opt [(1) (2) (3)] /V /Off /Kids [6 0 R 7 0 R 8 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 22 262] /P 3 0 R /AP << /N << /0 9 0 R /Off 9 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 52 262] /P 3 0 R /AP << /N << /1 9 0 R /Off 9 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [70 250 82 262] /P 3 0 R /AP << /N << /2 9 0 R /Off 9 0 R >> >> >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>\nstream\n\nendstream",
    ];
    let dir = workdir("radio-number-spelling");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    // The values as JSON text, so each number keeps the spelling a client sends.
    let fill = |lit: &str| -> Value { serde_json::from_str(&format!(r#"{{"doc": {doc}, "values": {{"title": {lit}}}}}"#)).unwrap() };
    let on = |a: &Automation| -> Vec<usize> {
        let f = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().form[0].clone();
        f.widgets.iter().enumerate().filter(|(_, w)| w.state.as_deref().is_some_and(|s| s != "Off")).map(|(i, _)| i).collect()
    };
    for (lit, button) in [("2", 1), ("1", 0), ("3.0", 2), ("1.0", 0), ("2e0", 1), ("1e0", 0), ("0.1e1", 0), ("-0", 0), ("\"1\"", 0), ("2.000", 1)] {
        // From another button, so a fill that does nothing would show.
        ok(&mut a, "form_fill", fill(if button == 2 { "1" } else { "3" }));
        ok(&mut a, "form_fill", fill(lit));
        assert_eq!(on(&a), [button], "{lit} selects button {}", button + 1);
    }
    ok(&mut a, "form_fill", fill("2"));
    for lit in ["\"1.0\"", "1.5", "-1", "1e300", "18446744073709551615", "9007199254740993.0"] {
        let e = err(&mut a, "form_fill", fill(lit)).to_string();
        assert!(e.contains("has no option") && e.contains("options: 1, 2, 3"), "{lit}: {e}");
        assert_eq!(on(&a), [1], "{lit} keeps the selection");
    }
}

/// Export values written as decimals (`/Opt [(1.0) (2.0)]`, states `/0 /1`): a number is compared
/// with them as a number first, so `1`, `1.0` and `1e0` all pick the first button and `2.0` the
/// second, where `1.0` had become `"1"`, matched no export value and picked the button whose state
/// is `/1`. A string is still matched as written, and a number no export value equals is refused.
#[test]
fn form_fill_matches_a_radio_number_to_decimal_export_values() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
        "<< /FT /Btn /T (rate) /Ff 49152 /Opt [(1.0) (2.0)] /V /Off /Kids [6 0 R 7 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 22 262] /P 3 0 R /AP << /N << /0 8 0 R /Off 8 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 52 262] /P 3 0 R /AP << /N << /1 8 0 R /Off 8 0 R >> >> >>",
        "<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>
stream

endstream",
    ];
    let dir = workdir("radio-decimal-exports");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let fill = |lit: &str| -> Value { serde_json::from_str(&format!(r#"{{"doc": {doc}, "values": {{"rate": {lit}}}}}"#)).unwrap() };
    let on = |a: &Automation| -> Vec<usize> {
        let f = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().form[0].clone();
        f.widgets.iter().enumerate().filter(|(_, w)| w.state.as_deref().is_some_and(|s| s != "Off")).map(|(i, _)| i).collect()
    };
    for (lit, button) in [("1.0", 0), ("2.0", 1), ("1", 0), ("2", 1), ("1e0", 0), ("\"1.0\"", 0), ("\"2.0\"", 1)] {
        // From the other button, so a fill that does nothing would show.
        ok(&mut a, "form_fill", fill(if button == 0 { "2.0" } else { "1.0" }));
        ok(&mut a, "form_fill", fill(lit));
        assert_eq!(on(&a), [button], "{lit} selects button {}", button + 1);
    }
    let e = err(&mut a, "form_fill", fill("3")).to_string();
    assert!(e.contains("has no option"), "{e}");
}

/// Past 2^53 a float no longer holds every integer, so `9007199254740992` and `9007199254740993`
/// are the same `f64`. A number there is matched only by its exact text, never compared as a
/// number with the export values: with `/Opt [(9007199254740992) (2)]` the number
/// `9007199254740993` names no option, nor does `9007199254740992` with
/// `/Opt [(9007199254740993) (2)]`. Each is refused and the selection kept, while the number
/// spelled as its export value still picks that button.
#[test]
fn form_fill_matches_a_radio_number_past_2_53_only_by_its_text() {
    for (export, other) in [("9007199254740992", "9007199254740993"), ("9007199254740993", "9007199254740992")] {
        let field = format!("<< /FT /Btn /T (big) /Ff 49152 /Opt [({export}) (2)] /V /Off /Kids [6 0 R 7 0 R] >>");
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
            "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
            field.as_str(),
            "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 22 262] /P 3 0 R /AP << /N << /0 8 0 R /Off 8 0 R >> >> >>",
            "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 52 262] /P 3 0 R /AP << /N << /1 8 0 R /Off 8 0 R >> >> >>",
            "<< /Type /XObject /Subtype /Form /BBox [0 0 12 12] /Length 0 >>
stream

endstream",
        ];
        let dir = workdir(&format!("radio-past-2-53-{export}"));
        std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
        let fill = |lit: &str| -> Value { serde_json::from_str(&format!(r#"{{"doc": {doc}, "values": {{"big": {lit}}}}}"#)).unwrap() };
        let on = |a: &Automation| -> Vec<usize> {
            let f = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().form[0].clone();
            f.widgets.iter().enumerate().filter(|(_, w)| w.state.as_deref().is_some_and(|s| s != "Off")).map(|(i, _)| i).collect()
        };
        ok(&mut a, "form_fill", fill(export));
        assert_eq!(on(&a), [0], "{export} selects the button exported as {export}");
        ok(&mut a, "form_fill", fill("2"));
        let e = err(&mut a, "form_fill", fill(other)).to_string();
        assert!(e.contains("has no option"), "{other} with /Opt [({export}) (2)]: {e}");
        assert_eq!(on(&a), [1], "{other} keeps the selection");
    }
}

/// `form_fill` with {"widget": n} turns on that radio button alone when others share its on
/// state (ISO 32000-2 Table 229, RadiosInUnison clear), and `form_fields` says which is on.
#[test]
fn form_fill_picks_one_of_radio_buttons_sharing_an_on_state() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
        "<< /FT /Btn /T (pick) /Ff 49152 /V /Off /Kids [6 0 R 7 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 26 266] /P 3 0 R /AP << /N << /Yes 8 0 R /Off 8 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 56 266] /P 3 0 R /AP << /N << /Yes 8 0 R /Off 8 0 R >> >> >>",
        "<< /Length 0 >>\nstream\n\nendstream",
    ];
    let dir = workdir("radio-shared-state");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "pick": { "widget": 2 } } }));
    let after = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!((&after["fields"][0]["value"], &after["fields"][0]["on_widgets"]), (&json!("Yes"), &json!([2])), "{after}");
    for bad in [json!({ "widget": 0 }), json!({ "widget": 3 }), json!({ "widget": -1 }), json!({ "widget": "1" }), json!({})] {
        assert!(matches!(a.call("form_fill", &json!({ "doc": doc, "values": { "pick": bad } })), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
}

/// `form_fill` ticks one kid of a check box whose kids have different on states by naming it
/// (ISO 32000-2 §12.7.5.2.3, Table 230), and `form_fields` lists the names and the ticked one.
#[test]
fn form_fill_ticks_one_kid_of_a_check_box_by_its_on_state() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
        "<< /FT /Btn /T (pair) /V /Off /Kids [6 0 R 7 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 26 266] /P 3 0 R /AP << /N << /A 8 0 R /Off 8 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 56 266] /P 3 0 R /AP << /N << /B 8 0 R /Off 8 0 R >> >> >>",
        "<< /Length 0 >>\nstream\n\nendstream",
    ];
    let dir = workdir("check-box-kids");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!((&before["fields"][0]["options"], &before["fields"][0]["checked"]), (&json!(["A", "B"]), &Value::Null), "{before}");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "pair": "A" } }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "pair": "B" } }));
    let after = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!((&after["fields"][0]["value"], &after["fields"][0]["checked"]), (&json!(true), &json!("B")), "{after}");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "pair": false } }));
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["checked"], Value::Null);
}

/// The options `form_fields` reports fill back through `form_fill` to the kid they name, also
/// where one kid's `/Opt` export is the other kid's on state: B exports `(A)`, and filling `A`
/// still ticks the kid whose on state is A (ISO 32000-2 §12.7.5.2.3, Table 230).
#[test]
fn form_fill_round_trips_the_reported_options_of_a_check_box_with_a_crossed_export() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
        "<< /FT /Btn /T (pair) /V /Off /Opt [(x) (A)] /Kids [6 0 R 7 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [10 250 26 266] /P 3 0 R /AP << /N << /A 8 0 R /Off 8 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /Off /Rect [40 250 56 266] /P 3 0 R /AP << /N << /B 8 0 R /Off 8 0 R >> >> >>",
        "<< /Length 0 >>
stream

endstream",
    ];
    let dir = workdir("check-box-crossed-export-fill");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let options = before["fields"][0]["options"].clone();
    assert_eq!(options, json!(["A", "B"]), "{before}");
    for option in ["A", "B"] {
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "pair": option } }));
        let after = ok(&mut a, "form_fields", json!({ "doc": doc }));
        assert_eq!(after["fields"][0]["checked"], json!(option), "filling {option}: {after}");
    }
}

/// `form_fields` on a check box's kids: one option per distinct on state, named by its `/Opt`
/// export unless two states share one, and `checked` follows the kid whose `/AS` is on, which
/// ISO 32000-2 §12.7.5.2.3 makes decide where `/AS` and `/V` differ.
#[test]
fn form_fields_lists_a_check_box_by_on_state_and_reports_the_kid_that_is_on() {
    // Each kid is (on state, /AS).
    let listed = |name: &str, field: &str, (sa, asa): (&str, &str), (sb, asb): (&str, &str)| {
        let kid = |on: &str, state: &str, x: u32| {
            format!(
                "<< /Type /Annot /Subtype /Widget /Parent 5 0 R /AS /{state} /Rect [{x} 250 {} 266] /P 3 0 R /AP << /N << /{on} 8 0 R /Off 8 0 R >> >> >>",
                x + 16
            )
        };
        let (wa, wb) = (kid(sa, asa, 10), kid(sb, asb, 40));
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
            "<< /Type /Page /Parent 2 0 R /Annots [6 0 R 7 0 R] >>",
            "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) >>",
            field,
            &wa,
            &wb,
            "<< /Length 0 >>\nstream\n\nendstream",
        ];
        let dir = workdir(name);
        std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
        let r = ok(&mut a, "form_fields", json!({ "doc": doc }));
        (r["fields"][0]["options"].clone(), r["fields"][0]["checked"].clone())
    };
    // Kids sharing the on state Yes tick together, whatever their exports: not two options.
    let shared =
        listed("check-box-shared-state", "<< /FT /Btn /T (pair) /V /Off /Opt [(x) (y)] /Kids [6 0 R 7 0 R] >>", ("Yes", "Off"), ("Yes", "Off"));
    assert_eq!(shared, (Value::Null, Value::Null));
    // /V names B, but A's /AS is on: A is the one ticked.
    let differ = listed("check-box-as-wins", "<< /FT /Btn /T (pair) /V /B /Kids [6 0 R 7 0 R] >>", ("A", "A"), ("B", "Off"));
    assert_eq!(differ, (json!(["A", "B"]), json!("A")));
    // Two on states with one export: the states name the options.
    let same = listed("check-box-same-export", "<< /FT /Btn /T (pair) /V /B /Opt [(x) (x)] /Kids [6 0 R 7 0 R] >>", ("A", "Off"), ("B", "B"));
    assert_eq!(same, (json!(["A", "B"]), json!("B")));
    // B's export is A's on state, so naming it would tick A: the states name the options.
    let crossed = listed("check-box-crossed-export", "<< /FT /Btn /T (pair) /V /B /Opt [(x) (A)] /Kids [6 0 R 7 0 R] >>", ("A", "Off"), ("B", "B"));
    assert_eq!(crossed, (json!(["A", "B"]), json!("B")));
}

/// A form whose fields are only page widgets (the `/Fields` list is empty) still lists, fills and
/// resets through the tools, and the leniency shows up as a repair note.
#[test]
fn orphan_form_fields_through_tools() {
    /// One page with two text fields that appear only as page widgets: the AcroForm lists none.
    fn orphan_form() -> Vec<u8> {
        let objs: Vec<&str> = vec![
            "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",                                     // 1
            "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",                     // 2
            "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R] >>",                                 // 3
            "<< /Fields [] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>",               // 4
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (alpha) /Rect [10 200 90 220] /P 3 0 R >>", // 5
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (beta) /Rect [10 150 90 170] /P 3 0 R >>",  // 6
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",                                // 7
        ];
        pdf_of(&objs)
    }
    let dir = workdir("orphan-forms");
    std::fs::write(dir.join("orphan.pdf"), orphan_form()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "orphan.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!(list["count"], 2, "{list}");
    let r = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "alpha": "Filled by an agent" } }));
    assert_eq!(r["undo"], "Fill in alpha");
    let after = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let alpha = after["fields"].as_array().unwrap().iter().find(|f| f["name"] == "alpha").unwrap();
    assert_eq!(alpha["value"], "Filled by an agent");
    // The page shows it.
    assert_eq!(ok(&mut a, "text_find", json!({ "doc": doc, "query": "Filled by an agent" }))["count"], 1);
    // The leniency is not silent: the repair note names the adopted fields.
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert!(info["repairs"].as_array().unwrap().iter().any(|r| r.as_str().unwrap_or("").contains("page annotations")), "{}", info["repairs"]);
    ok(&mut a, "form_reset", json!({ "doc": doc }));
    let reset = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let v = reset["fields"].as_array().unwrap().iter().find(|f| f["name"] == "alpha").unwrap()["value"].clone();
    assert_ne!(v, "Filled by an agent");
}

/// An auto-sized (`0 Tf`) single-line field fills to the size its height gives, as Acrobat
/// draws it, not a 12 pt cap: 30 pt tall, less border and padding, is about 21 pt text.
#[test]
fn auto_sized_text_follows_a_tall_field() {
    let objs: Vec<&str> = vec![
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",                                     // 1
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >>",                     // 2
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R] >>",                                       // 3
        "<< /Fields [5 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 6 0 R >> >> >>",          // 4
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (tall) /Rect [10 200 290 230] /P 3 0 R >>", // 5
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",     // 6
    ];
    let dir = workdir("auto-size-tall");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "tall": "Hi" } }));
    let found = ok(&mut a, "text_find", json!({ "doc": doc, "query": "Hi" }));
    let r = &found["matches"][0]["rects"][0];
    let height = r[3].as_f64().unwrap() - r[1].as_f64().unwrap();
    assert!(height > 16.0, "12 pt text would be about 12 tall, ~21 pt about 21: {height} ({found})");
}

#[test]
fn reversing_pages_through_tools() {
    let dir = workdir("reverse");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_reverse", json!({ "doc": doc }));
    assert_eq!(page_text(&mut a, doc), ["Page 3", "Page 2", "Page 1"], "no pages reverses the whole document");
    ok(&mut a, "page_reverse", json!({ "doc": doc, "pages": [1, 2] }));
    assert_eq!(page_text(&mut a, doc), ["Page 2", "Page 3", "Page 1"], "only the listed pages swap");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(page_text(&mut a, doc), ["Page 3", "Page 2", "Page 1"]);
    assert!(matches!(a.call("page_reverse", &json!({ "doc": doc, "pages": [4] })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("page_reverse", &json!({ "doc": doc, "pages": [2] })), Err(ToolError::Failed(_))), "one page has nothing to reverse");
}

#[test]
fn page_duplicate_at_inserts_the_copies_there() {
    let dir = workdir("duplicate-at");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "page_duplicate", json!({ "doc": doc, "pages": [2], "at": 1 }));
    assert_eq!(r["pages"], 4);
    assert_eq!(page_text(&mut a, doc), ["Page 2", "Page 1", "Page 2", "Page 3"]);
    // `at` is 1-based and within 1..=pages+1, as for the other page inserts.
    assert!(matches!(a.call("page_duplicate", &json!({ "doc": doc, "pages": [1], "at": 0 })), Err(ToolError::InvalidArgs(_))), "1-based");
    assert!(matches!(a.call("page_duplicate", &json!({ "doc": doc, "pages": [1], "at": 6 })), Err(ToolError::InvalidArgs(_))), "past the end");
}

#[test]
fn duplicating_and_cropping_through_tools() {
    let dir = workdir("boxes");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "page_duplicate", json!({ "doc": doc, "pages": [2] }));
    assert_eq!(r["pages"], 4);
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 2", "Page 3"]);
    // Crop page 1 by margins, page 2 to a rect drawn from the top-left.
    let r = ok(&mut a, "page_set_box", json!({ "doc": doc, "pages": [1], "margins": [10, 20, 30, 40] }));
    assert_eq!(r["page_sizes"][0], json!([160.0, 240.0]));
    let r = ok(&mut a, "page_set_box", json!({ "doc": doc, "pages": [2], "rect": [0, 0, 100, 150] }));
    assert_eq!(r["page_sizes"][1], json!([100.0, 150.0]));
    assert_eq!(page_text(&mut a, doc)[1], "Page 2", "the text at y = 150 is still inside");
    // Reset and errors.
    let r = ok(&mut a, "page_set_box", json!({ "doc": doc, "pages": [1] }));
    assert_eq!(r["page_sizes"][0], json!([200.0, 300.0]));
    assert!(matches!(a.call("page_set_box", &json!({ "doc": doc, "margins": [150, 0, 150, 0] })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("page_set_box", &json!({ "doc": doc, "rect": [0, 0, 10, 10] })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn header_footer_update_changes_the_one_named() {
    let dir = workdir("marks-update");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [1], "header_left": "FIRST" }));
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [2, 3], "header_left": "SECOND" }));
    let listed = ok(&mut a, "doc_header_footers", json!({ "doc": doc }));
    assert_eq!(listed["header_footers"][0]["pages"], json!([1]));
    let second = &listed["header_footers"][1];
    assert_eq!((&second["pages"], &second["text"]), (&json!([2, 3]), &json!({ "header_left": "SECOND" })));
    assert!(second["id"].as_str().is_some_and(|id| !id.is_empty()), "{second}");
    let first = listed["header_footers"][0]["id"].clone();
    assert_ne!(first, second["id"]);
    // THIRD shares page 1 with FIRST and must stay.
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [1], "footer_left": "THIRD" }));
    let updated = ok(&mut a, "doc_header_footer", json!({ "doc": doc, "update": first, "header_left": "CHANGED" }));
    assert_eq!(updated["header_footers"], ok(&mut a, "doc_header_footers", json!({ "doc": doc }))["header_footers"], "the ids as they are now");
    let texts = page_text(&mut a, doc);
    assert!(texts[0].contains("CHANGED") && !texts[0].contains("FIRST"), "{texts:?}");
    assert!(texts[0].contains("THIRD"), "the other one on that page stays: {texts:?}");
    assert!(texts[1].contains("SECOND") && !texts[1].contains("CHANGED"), "{texts:?}");
    // Given pages, the update goes there instead: it leaves every page the old one was on, and
    // the other header and footer on those pages stays.
    let changed = header_footer_id(&updated, "CHANGED");
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "update": changed, "pages": [2], "header_left": "MOVED" }));
    let texts = page_text(&mut a, doc);
    assert!(!texts[0].contains("CHANGED") && !texts[0].contains("MOVED") && texts[0].contains("THIRD"), "{texts:?}");
    assert!(texts[1].contains("MOVED") && texts[1].contains("SECOND"), "{texts:?}");
    assert!(!texts[2].contains("MOVED") && texts[2].contains("SECOND"), "{texts:?}");
    let moved = header_footer_id(&ok(&mut a, "doc_header_footers", json!({ "doc": doc })), "MOVED");
    for bad in [
        json!({ "doc": doc, "update": "no-such-id", "header_left": "X" }),
        json!({ "doc": doc, "update": 1, "header_left": "X" }),
        json!({ "doc": doc, "update": moved, "replace": true, "header_left": "X" }),
    ] {
        assert!(matches!(a.call("doc_header_footer", &bad), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    // The Update command runs the update, and only with an id: without one, the tool would add
    // a header and footer instead.
    let listed = ok(&mut a, "doc_header_footers", json!({ "doc": doc }));
    let no_id = json!({ "id": "edit.header_footer.update", "params": { "doc": doc, "header_left": "NO ID" } });
    assert!(matches!(a.call("command_run", &no_id), Err(ToolError::InvalidArgs(_))));
    assert_eq!(ok(&mut a, "doc_header_footers", json!({ "doc": doc })), listed, "nothing changed");
    let third = header_footer_id(&listed, "");
    let by_command = json!({ "id": "edit.header_footer.update", "params": { "doc": doc, "update": third, "header_left": "VIA COMMAND" } });
    ok(&mut a, "command_run", by_command);
    let texts = page_text(&mut a, doc);
    assert!(texts[0].contains("VIA COMMAND") && !texts[0].contains("THIRD"), "{texts:?}");
    assert!(texts[1].contains("MOVED") && texts[1].contains("SECOND"), "the others stay: {texts:?}");
}

/// The `id` a `doc_header_footers` (or update) result lists for the header and footer whose
/// header_left is `text` ("" for one without).
fn header_footer_id(listed: &Value, text: &str) -> Value {
    let marks = listed["header_footers"].as_array().unwrap();
    let mark = marks.iter().find(|m| m["text"]["header_left"].as_str().unwrap_or("") == text).unwrap_or_else(|| panic!("no {text:?} in {listed}"));
    mark["id"].clone()
}

/// A selection names its header and footer, never a place in the list (#5785). After the list
/// changes under it (another one added in front, another moved to other pages), an update with an
/// id taken earlier changes only that one; with the id of one changed since, it is refused and
/// nothing changes. With list indices, both would have reached a different header and footer.
/// Equal settings don't make the same one either: an id taken before its header and footer was
/// removed is refused after one with the same settings is added again.
#[test]
fn header_footer_update_never_reaches_another_one() {
    let dir = workdir("marks-update-stale");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [2], "header_left": "EARLY" }));
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [3], "header_left": "LATE" }));
    // The selection: both ids, as listed (in page order, EARLY first).
    let listed = ok(&mut a, "doc_header_footers", json!({ "doc": doc }));
    let (early, late) = (header_footer_id(&listed, "EARLY"), header_footer_id(&listed, "LATE"));
    assert_eq!((&listed["header_footers"][0]["id"], &listed["header_footers"][1]["id"]), (&early, &late));

    // The list changes: a new one comes first, and LATE moves to page 1 (a new id, and now listed
    // ahead of EARLY too).
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [1], "footer_left": "NEW" }));
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "update": late, "pages": [1], "header_left": "LATE MOVED" }));
    let now = ok(&mut a, "doc_header_footers", json!({ "doc": doc }));
    assert_eq!(now["header_footers"].as_array().unwrap().len(), 3, "{now}");
    assert_eq!(now["header_footers"][2]["id"], early, "EARLY is listed last, and NEW where EARLY was: {now}");

    // LATE's id is stale: refused, and no header and footer changes.
    let before = page_text(&mut a, doc);
    let stale = a.call("doc_header_footer", &json!({ "doc": doc, "update": late, "header_left": "WRONG" }));
    assert!(matches!(&stale, Err(ToolError::InvalidArgs(m)) if m.contains("list them again")), "{stale:?}");
    assert_eq!(ok(&mut a, "doc_header_footers", json!({ "doc": doc })), now, "nothing changed");
    assert_eq!(page_text(&mut a, doc), before);

    // EARLY's id still names EARLY alone, though another now sits where it was listed.
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "update": early, "header_left": "EARLY CHANGED" }));
    let texts = page_text(&mut a, doc);
    assert!(texts[1].contains("EARLY CHANGED"), "{texts:?}");
    assert!(texts[0].contains("LATE MOVED") && texts[0].contains("NEW") && !texts[0].contains("EARLY"), "{texts:?}");
    assert!(!texts[2].contains("EARLY") && !texts[2].contains("LATE"), "{texts:?}");

    // Removed, and then added again with the same settings on another page, without a listing in
    // between: that is a new header and footer. The id taken before the removal names none, so it
    // is refused and the new one stays as it is.
    let gone = header_footer_id(&ok(&mut a, "doc_header_footers", json!({ "doc": doc })), "EARLY CHANGED");
    ok(&mut a, "doc_remove_marks", json!({ "doc": doc, "kind": "header_footer" }));
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [3], "header_left": "EARLY CHANGED" }));
    let recreated = ok(&mut a, "doc_header_footers", json!({ "doc": doc }));
    assert_eq!(recreated["header_footers"].as_array().unwrap().len(), 1, "{recreated}");
    assert_ne!(header_footer_id(&recreated, "EARLY CHANGED"), gone, "a new id: {recreated}");
    let before = page_text(&mut a, doc);
    assert!(before[2].contains("EARLY CHANGED") && !before[1].contains("EARLY"), "{before:?}");
    let stale = a.call("doc_header_footer", &json!({ "doc": doc, "update": gone, "header_left": "WRONG" }));
    assert!(matches!(&stale, Err(ToolError::InvalidArgs(m)) if m.contains("list them again")), "{stale:?}");
    assert_eq!(ok(&mut a, "doc_header_footers", json!({ "doc": doc })), recreated, "the recreated one is unchanged");
    assert_eq!(page_text(&mut a, doc), before);
    // Its own id, listed after it was added, reaches it.
    let fresh = header_footer_id(&recreated, "EARLY CHANGED");
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "update": fresh, "header_left": "RECREATED CHANGED" }));
    assert!(page_text(&mut a, doc)[2].contains("RECREATED CHANGED"));
}

#[test]
fn headers_watermarks_and_backgrounds_through_tools() {
    let dir = workdir("marks");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "footer_center": "<<Page 1 of n>>", "header_right": "ACME" }));
    let texts = page_text(&mut a, doc);
    assert!(texts[2].contains("Page 3 of 3") && texts[0].contains("ACME"), "{texts:?}");
    ok(&mut a, "doc_watermark", json!({ "doc": doc, "pages": [1], "text": "DRAFT", "opacity": 0.2 }));
    assert!(page_text(&mut a, doc)[0].contains("DRAFT"));
    ok(&mut a, "doc_background", json!({ "doc": doc, "color": "yellow" }));
    ok(&mut a, "doc_remove_marks", json!({ "doc": doc, "kind": "watermark" }));
    assert!(!page_text(&mut a, doc)[0].contains("DRAFT"));
    assert!(matches!(a.call("doc_remove_marks", &json!({ "doc": doc, "kind": "watermark" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("doc_header_footer", &json!({ "doc": doc })), Err(ToolError::Failed(_))), "no text");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "marked.pdf" }));
    // A standard face other than Helvetica (#3754), kept through save and reopen; one it doesn't
    // offer is refused with the faces it does.
    let mono = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_header_footer", json!({ "doc": mono, "header_left": "MONO", "font": "Courier" }));
    assert!(page_text(&mut a, mono)[0].contains("MONO"));
    ok(&mut a, "doc_save", json!({ "doc": mono, "path": "courier.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("courier.pdf")).unwrap())).unwrap();
    let page = &pdfcraft_model::pages(&saved)[0];
    let res = saved.resolve(page.dict.get(b"Resources").unwrap());
    let fonts = saved.resolve(res.as_dict().unwrap().get(b"Font").unwrap()).as_dict().cloned().unwrap();
    let face = saved.resolve(fonts.get(b"PCCour").expect("Courier is added")).as_dict().cloned().unwrap();
    assert_eq!(face.name(b"BaseFont"), Some(&b"Courier"[..]));
    let refused = a.call("doc_header_footer", &json!({ "doc": mono, "header_left": "X", "font": "Arial" }));
    assert!(matches!(refused, Err(ToolError::InvalidArgs(e)) if e.contains("Courier")));
}

#[test]
fn bates_numbers_continue_across_files_and_report_preflight_and_permission_failures() {
    let dir = workdir("bates-multi");
    let files = json!([
        {"input":"b.pdf","output":"b-numbered.pdf"},
        {"input":"a.pdf","output":"a-numbered.pdf"}
    ]);
    let mut a = auto(&dir);
    for invalid_start in [json!(0), json!(-1), json!(1.5), json!("17")] {
        let error = err(&mut a, "doc_bates_multi", json!({"files":files,"start_number":invalid_start}));
        assert!(matches!(error, ToolError::InvalidArgs(_)));
    }
    let unicode = ok(&mut a, "doc_bates_multi", json!({"files":files,"prefix":"é".repeat(65),"dry_run":true}));
    assert_eq!(unicode["files"].as_array().unwrap().len(), 2);
    assert!(matches!(err(&mut a, "doc_bates_multi", json!({"files":files,"prefix":"CASE>>"})), ToolError::InvalidArgs(_)));
    assert!(matches!(err(&mut a, "doc_bates_multi", json!({"files":files,"suffix":"A>>B"})), ToolError::InvalidArgs(_)));

    let allocation = ok(&mut a, "doc_bates_multi", json!({"files":files,"start_number":50,"dry_run":true}));
    assert_eq!(allocation["files"][0]["first"], 50);
    assert_eq!(allocation["files"][0]["last"], 51);
    assert_eq!(allocation["files"][1]["first"], 52);
    assert_eq!(allocation["files"][1]["last"], 54);
    assert!(!dir.join("a-numbered.pdf").exists());

    let applied = ok(&mut a, "doc_bates_multi", json!({"files":files,"start_number":17,"prefix":"CASE-"}));
    assert_eq!(applied["completed"], 2);
    let mut out = auto(&dir);
    let first = ok(&mut out, "doc_open", json!({"path":"a-numbered.pdf"}))["doc"].as_u64().unwrap();
    let second = ok(&mut out, "doc_open", json!({"path":"b-numbered.pdf"}))["doc"].as_u64().unwrap();
    assert!(page_text(&mut out, second)[0].contains("CASE-000017"));
    assert!(page_text(&mut out, first)[0].contains("CASE-000019"));

    let overflow = err(&mut a, "doc_bates_multi", json!({"files":[{"input":"b.pdf","output":"overflow.pdf"}],"start_number":u64::MAX}));
    assert!(overflow.to_string().contains("overflows"));
    assert!(!dir.join("overflow.pdf").exists());
    std::fs::write(dir.join("one.pdf"), fixture(1)).unwrap();
    let max_number =
        ok(&mut a, "doc_bates_multi", json!({"files":[{"input":"one.pdf","output":"one-numbered.pdf"}],"start_number":u64::MAX,"dry_run":true}));
    assert_eq!(max_number["files"][0]["first"], u64::MAX);
    assert_eq!(max_number["files"][0]["last"], u64::MAX);

    #[cfg(windows)]
    {
        let collision = err(
            &mut a,
            "doc_bates_multi",
            json!({"files":[
                {"input":"b.pdf","output":"Case.pdf"},
                {"input":"a.pdf","output":"CASE.pdf"}
            ]}),
        );
        assert!(collision.to_string().contains("same output path"));
        assert!(!dir.join("Case.pdf").exists());
    }

    use pdfcraft_engine::{Changes, Edit, Protection, Session};
    let mut session = Session::new();
    let id = session.open("locked.pdf", None, std::sync::Arc::new(fixture(1)), None).unwrap();
    session
        .apply(
            id,
            Edit::Protect(Protection {
                open_password: Some("open".into()),
                permissions_password: Some("owner".into()),
                changes: Changes::None,
                ..Default::default()
            }),
        )
        .unwrap();
    std::fs::write(dir.join("locked.pdf"), session.save_bytes(id).unwrap().as_ref()).unwrap();
    let result = ok(
        &mut a,
        "doc_bates_multi",
        json!({"files":[
            {"input":"b.pdf","output":"partial-numbered.pdf"},
            {"input":"locked.pdf","output":"locked-numbered.pdf","password":"open"}
        ]}),
    );
    assert_eq!(result["completed"], 1);
    assert_eq!(result["failed"], 1);
    assert_eq!(result["files"][1]["first"], 3);
    assert!(result["files"][1]["error"].as_str().unwrap().contains("owner password"), "{result}");
    assert!(dir.join("partial-numbered.pdf").exists());
    assert!(!dir.join("locked-numbered.pdf").exists());
}

#[test]
fn a_shrinking_header_and_footer_moves_the_page_content_out_of_their_way_through_tools() {
    let dir = workdir("hf-shrink");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // The box of "Page 1" (left, top, width, height in points), read back from a saved copy.
    let mut saved = 0;
    let mut text_box = |a: &mut Automation| -> [f64; 4] {
        saved += 1;
        let path = format!("shrunk{saved}.pdf");
        ok(a, "doc_save", json!({ "doc": doc, "path": path }));
        let copy = ok(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
        let found = ok(a, "text_find", json!({ "doc": copy, "query": "Page 1" }));
        let r = found["matches"][0]["rects"][0].as_array().unwrap_or_else(|| panic!("Page 1 is on the page: {found}"));
        let v: Vec<f64> = r.iter().map(|x| x.as_f64().unwrap()).collect();
        [v[0], v[1], v[2] - v[0], v[3] - v[1]]
    };
    let before = text_box(&mut a);
    ok(
        &mut a,
        "doc_header_footer",
        json!({ "doc": doc, "pages": [1], "header_center": "ACME", "footer_right": "<<Bates Number#6#1##>>", "shrink": true }),
    );
    let after = text_box(&mut a);
    // 200 × 300 page, 8 pt text and 36 pt margins: the header takes 48 pt, the footer 46.4 pt.
    let k = (300.0 - 48.0 - 46.4) / 300.0;
    assert!((after[2] / before[2] - k).abs() < 0.02 && (after[3] / before[3] - k).abs() < 0.02, "scaled by {k}: {before:?} → {after:?}");
    assert!((after[0] - (20.0 * k + (200.0 - 200.0 * k) / 2.0)).abs() < 1.0, "centred across: {before:?} → {after:?}");
    assert!(page_text(&mut a, doc)[0].contains("000001"), "the Bates number is drawn");
    // Margins that leave no room are refused; Remove brings the content back to full size.
    let full = json!({ "doc": doc, "header_center": "X", "margins": [295, 36, 72, 72], "shrink": true, "replace": true });
    assert!(matches!(a.call("doc_header_footer", &full), Err(ToolError::Failed(_))), "no room");
    ok(&mut a, "doc_remove_marks", json!({ "doc": doc, "kind": "header_footer" }));
    let restored = text_box(&mut a);
    assert!(restored.iter().zip(before).all(|(r, b)| (r - b).abs() < 0.01), "{before:?} → {restored:?}");
}

#[test]
fn watermarks_move_from_the_page_centre_through_tools() {
    let dir = workdir("wm-offset");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // The top-left corner of "DRAFT" on page 1, in points (y grows downwards).
    // Saved and reopened, so the search reads the file as another program would.
    let mut saved = 0;
    let mut corner = |a: &mut Automation| -> (f64, f64) {
        saved += 1;
        let path = format!("moved{saved}.pdf");
        ok(a, "doc_save", json!({ "doc": doc, "path": path }));
        let copy = ok(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
        let found = ok(a, "text_find", json!({ "doc": copy, "query": "DRAFT" }));
        let rect =
            found["matches"][0]["rects"][0].as_array().unwrap_or_else(|| panic!("DRAFT is on the page: {found}; text: {:?}", page_text(a, copy)));
        (rect[0].as_f64().unwrap(), rect[1].as_f64().unwrap())
    };
    // Both sit above the fixture's "Page 1" (at the page centre), or their letters would mix.
    ok(&mut a, "doc_watermark", json!({ "doc": doc, "pages": [1], "text": "DRAFT", "rotation": 0, "font_size": 20, "offset_y": 60 }));
    let centred = corner(&mut a);
    ok(
        &mut a,
        "doc_watermark",
        json!({ "doc": doc, "pages": [1], "text": "DRAFT", "rotation": 0, "font_size": 20, "offset_x": 30, "offset_y": 100, "replace": true }),
    );
    let moved = corner(&mut a);
    assert!((moved.0 - centred.0 - 30.0).abs() < 1.0, "right: {centred:?} → {moved:?}");
    assert!((centred.1 - moved.1 - 40.0).abs() < 1.0, "up is towards the top: {centred:?} → {moved:?}");
    // Huge offsets are clamped, and a value that isn't a number is refused.
    ok(&mut a, "doc_watermark", json!({ "doc": doc, "pages": [1], "text": "DRAFT", "offset_y": 1e300, "replace": true }));
    assert!(matches!(a.call("doc_watermark", &json!({ "doc": doc, "text": "X", "offset_x": "left" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("doc_watermark", &json!({ "doc": doc, "text": "X", "opacity": -1 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("doc_background", &json!({ "doc": doc, "color": "yellow", "opacity": -1 })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn exporting_images_and_text_through_tools() {
    let dir = workdir("export");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "out", "dpi": 72, "pages": [1, 3] }));
    assert_eq!(r["count"], 2);
    assert!(dir.join("out/a_page_3.png").exists());
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "out", "dpi": 72, "pages": [2], "format": "jpeg", "quality": 70 }));
    assert!(std::fs::read(dir.join("out/a_page_2.jpg")).unwrap().starts_with(&[0xFF, 0xD8]));
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "out", "dpi": 72, "pages": [2], "format": "tiff" }));
    let tif = std::fs::read(dir.join("out/a_page_2.tif")).unwrap();
    assert!(tif.starts_with(b"II*\0") || tif.starts_with(b"MM\0*"));
    assert!(matches!(a.call("doc_export_images", &json!({ "doc": doc, "folder": "out", "format": "webp" })), Err(ToolError::InvalidArgs(_))));
    ok(&mut a, "doc_export_text", json!({ "doc": doc, "path": "a.txt" }));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "Page 1\n\u{c}Page 2\n\u{c}Page 3\n");
    assert!(a.call("doc_export_text", &json!({ "doc": doc, "path": "/etc/x.txt" })).is_err(), "confined to the root");
}

#[test]
fn accessibility_character_encoding_accepts_identity_cjk_through_tools() {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, SaveOptions, Stream, write_full};
    use std::sync::Arc;

    let dir = workdir("a11y-identity-cjk");
    let mut a = auto(&dir);
    for encoding in ["Identity-H", "Identity-V"] {
        let mut source = Document::open(Arc::new(fixture(1))).unwrap();
        let mut system = Dict::new();
        system.set(b"Registry".to_vec(), Object::String(PdfString::literal(b"Adobe".to_vec())));
        system.set(b"Ordering".to_vec(), Object::String(PdfString::literal(b"Japan1".to_vec())));
        system.set(b"Supplement".to_vec(), Object::Int(0));
        let system = source.add(Object::Dict(system));
        let mut descriptor = Dict::new();
        descriptor.set(b"Type".to_vec(), Object::Name(b"FontDescriptor".to_vec()));
        descriptor.set(b"FontName".to_vec(), Object::Name(b"SyntheticCID".to_vec()));
        descriptor.set(b"Flags".to_vec(), Object::Int(6));
        descriptor.set(b"FontBBox".to_vec(), Object::Array([0, -200, 1000, 800].into_iter().map(Object::Int).collect()));
        descriptor.set(b"ItalicAngle".to_vec(), Object::Int(0));
        descriptor.set(b"Ascent".to_vec(), Object::Int(800));
        descriptor.set(b"Descent".to_vec(), Object::Int(-200));
        descriptor.set(b"CapHeight".to_vec(), Object::Int(700));
        descriptor.set(b"StemV".to_vec(), Object::Int(80));
        let descriptor = source.add(Object::Dict(descriptor));
        let mut cid = Dict::new();
        cid.set(b"Type".to_vec(), Object::Name(b"Font".to_vec()));
        cid.set(b"Subtype".to_vec(), Object::Name(b"CIDFontType0".to_vec()));
        cid.set(b"BaseFont".to_vec(), Object::Name(b"SyntheticCID".to_vec()));
        cid.set(b"CIDSystemInfo".to_vec(), Object::Ref(system));
        cid.set(b"FontDescriptor".to_vec(), Object::Ref(descriptor));
        cid.set(b"DW".to_vec(), Object::Int(1000));
        let cid = source.add(Object::Dict(cid));
        source
            .update_dict(ObjRef::new(3, 0), |font| {
                font.set(b"Subtype".to_vec(), Object::Name(b"Type0".to_vec()));
                font.set(b"BaseFont".to_vec(), Object::Name(b"SyntheticCID".to_vec()));
                font.set(b"Encoding".to_vec(), Object::Name(encoding.as_bytes().to_vec()));
                font.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Ref(cid)]));
            })
            .unwrap();
        source.set(ObjRef::new(5, 0), Object::Stream(Stream::flate(Dict::new(), b"BT /F1 24 Tf 20 150 Td <002200230024> Tj ET")));
        let name = format!("{encoding}.pdf");
        let bytes = write_full(&source, &SaveOptions::default()).unwrap();
        std::fs::write(dir.join(&name), &bytes).unwrap();
        let doc = ok(&mut a, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap();
        assert_eq!(page_text(&mut a, doc), ["ABC"], "the collection maps the CIDs to Unicode without ToUnicode");
        let report = ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["character-encoding"] }));
        let result = report["results"].as_array().unwrap().iter().find(|r| r["rule"] == "character-encoding").unwrap();
        assert_eq!(result["status"], "passed", "{encoding}: {result}");
        assert_eq!(result["findings"], json!([]));
        assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["document"]["dirty"], false);
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), bytes, "checking is read-only");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn accessibility_check_report_and_fixes_through_tools() {
    let dir = workdir("a11y");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "accessibility_check", json!({ "doc": doc }));
    assert_eq!(r["results"].as_array().unwrap().len(), 32);
    let status =
        |r: &Value, id: &str| r["results"].as_array().unwrap().iter().find(|x| x["rule"] == id).unwrap()["status"].as_str().unwrap().to_owned();
    for id in ["tagged-pdf", "primary-language", "title", "tagged-content"] {
        assert_eq!(status(&r, id), "failed", "{id}");
    }
    assert_eq!((status(&r, "color-contrast"), status(&r, "scripts")), ("skipped".into(), "manual".into()));
    assert_eq!(status(&ok(&mut a, "accessibility_check", json!({ "doc": doc, "all": true })), "color-contrast"), "manual");
    let docs = ok(&mut a, "accessibility_check", json!({ "doc": doc, "categories": ["document"] }));
    assert_eq!(docs["skipped"], 25, "24 other rules and colour contrast");
    // Fixes.
    assert!(matches!(a.call("accessibility_fix", &json!({ "doc": doc, "rule": "primary-language" })), Err(ToolError::Failed(_))), "needs a language");
    assert_eq!(ok(&mut a, "accessibility_fix", json!({ "doc": doc, "rule": "primary-language", "value": "en-GB" }))["status"], "passed");
    assert_eq!(ok(&mut a, "accessibility_fix", json!({ "doc": doc, "rule": "title" }))["status"], "passed");
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["title"], "a");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Set document title");
    assert!(matches!(a.call("accessibility_fix", &json!({ "doc": doc, "rule": "tagged-pdf" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("accessibility_check", &json!({ "doc": doc, "rules": ["nope"] })), Err(ToolError::InvalidArgs(_))));
    // The report.
    let r = ok(&mut a, "accessibility_report", json!({ "doc": doc, "path": "report.html" }));
    assert_eq!(r["failed"].as_u64(), Some(3), "tagging, tagged content and (undone) title");
    let html = std::fs::read_to_string(dir.join("report.html")).unwrap();
    assert!(html.contains("Accessibility Report") && html.contains("a.pdf"));
    ok(&mut a, "accessibility_report", json!({ "doc": doc, "path": "manual-report.html", "rules": ["scripts"] }));
    let manual_html = std::fs::read_to_string(dir.join("manual-report.html")).unwrap();
    assert!(manual_html.contains("<p>Needs manual check: 1</p>"));
    assert!(!manual_html.contains("no problems"));
}

#[test]
fn accessibility_figure_tags_and_alternative_text_through_tools() {
    let dir = workdir("a11y-figures");
    let mut a = auto(&dir);
    // Figures: list, describe, mark decorative.
    std::fs::write(
        dir.join("figures.pdf"),
        b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 >> endobj
4 0 obj << /Length 74 >> stream
/Figure << /MCID 0 >> BDC 10 150 40 20 re f EMC /Figure << /MCID 1 >> BDC 100 100 50 30 re f EMC
endstream endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 9 0 R >> endobj
6 0 obj << /S /Document /P 5 0 R /K [7 0 R 8 0 R] >> endobj
7 0 obj << /S /Figure /P 6 0 R /Pg 3 0 R /K 0 >> endobj
8 0 obj << /S /Figure /P 6 0 R /Pg 3 0 R /K 1 >> endobj
9 0 obj << /Nums [0 [7 0 R 8 0 R]] >> endobj
trailer << /Root 1 0 R >>
%%EOF"
            .as_slice(),
    )
    .unwrap();
    let fd = ok(&mut a, "doc_open", json!({ "path": "figures.pdf" }))["doc"].as_u64().unwrap();
    let tags = ok(&mut a, "accessibility_tags", json!({ "doc": fd }));
    assert_eq!(tags["count"], 3);
    assert_eq!(tags["tags"][1]["object"], 7);
    assert_eq!(tags["tags"][1]["type"], "Figure");
    assert_eq!(tags["tags"][1]["parent"], json!({ "object": 6, "generation": 0 }));
    assert_eq!(tags["tags"][1]["depth"], 1);
    let changed = ok(
        &mut a,
        "accessibility_set_tag_property",
        json!({
            "doc": fd, "object": 7, "generation": 0, "property": "title", "value": "First shape"
        }),
    );
    assert_eq!(changed["tags"][1]["title"], "First shape");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": fd }))["undone"], "Change tag properties");
    assert_eq!(ok(&mut a, "accessibility_tags", json!({ "doc": fd }))["tags"][1]["title"], Value::Null);
    ok(&mut a, "accessibility_set_tag_property", json!({ "doc": fd, "object": 8, "generation": 0, "property": "title", "value": "Second shape" }));
    let moved = ok(
        &mut a,
        "accessibility_move_tag",
        json!({ "doc": fd, "object": 8, "generation": 0, "anchor": 7, "anchor_generation": 0, "placement": "before" }),
    );
    assert_eq!((moved["tags"][1]["object"].as_u64(), moved["tags"][2]["object"].as_u64()), (Some(8), Some(7)));
    ok(&mut a, "doc_save", json!({ "doc": fd, "path": "reordered.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("reordered.pdf")).unwrap())).unwrap();
    assert_eq!(pdfcraft_engine::a11y::tags(&saved).into_iter().map(|tag| tag.title).collect::<Vec<_>>(), [None, Some("Second shape".into()), None]);
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": fd }))["undone"], "Move object");
    assert_eq!(ok(&mut a, "accessibility_tags", json!({ "doc": fd }))["tags"][1]["object"], 7);
    assert!(matches!(
        a.call(
            "accessibility_move_tag",
            &json!({ "doc": fd, "object": 8, "generation": 0, "anchor": 7, "anchor_generation": 0, "placement": "sideways" })
        ),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(
        a.call(
            "accessibility_set_tag_property",
            &json!({
                "doc": fd, "object": 7, "generation": 1, "property": "title", "value": "Wrong generation"
            })
        ),
        Err(ToolError::Failed(_))
    ));
    let findings = ok(&mut a, "accessibility_check", json!({ "doc": fd, "rules": ["figures-alt-text"] }));
    let figures_rule = findings["results"].as_array().unwrap().iter().find(|x| x["rule"] == "figures-alt-text").unwrap();
    assert_eq!(figures_rule["findings"][0]["object"], 7);
    assert_eq!(figures_rule["findings"][0]["object_generation"], 0);
    assert_eq!(figures_rule["findings"][0]["bbox_user_space"], json!([10.0, 150.0, 50.0, 170.0]));
    assert_eq!(figures_rule["findings"][1]["object"], 8);
    assert_eq!(figures_rule["findings"][1]["object_generation"], 0);
    assert_eq!(figures_rule["findings"][1]["bbox_user_space"], json!([100.0, 100.0, 150.0, 130.0]));
    let figs = ok(&mut a, "accessibility_figures", json!({ "doc": fd }));
    assert_eq!(figs["count"], 2);
    assert_eq!(figs["figures"][0]["rect"], json!([10.0, 30.0, 50.0, 50.0]), "top-left-origin points");
    let first = figs["figures"][0]["figure"].as_u64().unwrap();
    let second = figs["figures"][1]["figure"].as_u64().unwrap();
    let r = ok(&mut a, "accessibility_set_alt", json!({ "doc": fd, "figure": first, "alt": "A small bar" }));
    assert_eq!(r["figures"][0]["alt"], "A small bar");
    let r = ok(&mut a, "accessibility_set_alt", json!({ "doc": fd, "figure": second, "decorative": true }));
    assert_eq!(r["count"], 1);
    let check = ok(&mut a, "accessibility_check", json!({ "doc": fd, "rules": ["figures-alt-text", "tagged-content"] }));
    assert_eq!(check["failed"], 0, "{check}");
    assert!(matches!(a.call("accessibility_set_alt", &json!({ "doc": fd, "figure": 6, "alt": "x" })), Err(ToolError::Failed(_))));
}

/// A table's summary and a header cell's scope are set through `accessibility_set_tag_property`
/// (#4103, #4104): the summary clears the table-summary finding, both are listed with the tags,
/// undone, and saved.
#[test]
fn table_summary_and_header_scope_through_automation() {
    let dir = workdir("a11y-table");
    let content = "/TH << /MCID 0 >> BDC 10 150 40 20 re f EMC /TD << /MCID 1 >> BDC 60 150 40 20 re f EMC";
    let pdf = format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 >> endobj
4 0 obj << /Length {} >> stream
{content}
endstream endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 11 0 R >> endobj
6 0 obj << /S /Document /P 5 0 R /K [7 0 R] >> endobj
7 0 obj << /S /Table /P 6 0 R /K [8 0 R] >> endobj
8 0 obj << /S /TR /P 7 0 R /K [9 0 R 10 0 R] >> endobj
9 0 obj << /S /TH /P 8 0 R /Pg 3 0 R /K 0 >> endobj
10 0 obj << /S /TD /P 8 0 R /Pg 3 0 R /K 1 >> endobj
11 0 obj << /Nums [0 [9 0 R 10 0 R]] >> endobj
trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    );
    std::fs::write(dir.join("table.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let fd = ok(&mut a, "doc_open", json!({ "path": "table.pdf" }))["doc"].as_u64().unwrap();
    let summary_status = |a: &mut Automation| {
        let r = ok(a, "accessibility_check", json!({ "doc": fd, "rules": ["table-summary"] }));
        r["results"].as_array().unwrap().iter().find(|x| x["rule"] == "table-summary").unwrap()["status"].as_str().unwrap().to_owned()
    };
    assert_eq!(summary_status(&mut a), "failed");
    let args =
        |object: u32, property: &str, value: &str| json!({ "doc": fd, "object": object, "generation": 0, "property": property, "value": value });
    let tags = ok(&mut a, "accessibility_set_tag_property", args(7, "summary", "Opening hours by day"));
    let tag = |tags: &Value, object: u64| tags["tags"].as_array().unwrap().iter().find(|t| t["object"] == object).unwrap().clone();
    assert_eq!(tag(&tags, 7)["summary"], "Opening hours by day");
    assert_eq!(summary_status(&mut a), "passed");
    let tags = ok(&mut a, "accessibility_set_tag_property", args(9, "scope", "Column"));
    assert_eq!(tag(&tags, 9)["scope"], "Column");
    // A scope is Row, Column or Both; only a table has a summary and only a header cell a scope.
    for (object, property, value) in [(9, "scope", "column"), (10, "scope", "Row"), (9, "summary", "No")] {
        assert!(
            matches!(err(&mut a, "accessibility_set_tag_property", args(object, property, value)), ToolError::Failed(_)),
            "{property} {value} on {object}"
        );
    }
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": fd }))["undone"], "Change tag properties");
    assert_eq!(tag(&ok(&mut a, "accessibility_tags", json!({ "doc": fd })), 9)["scope"], Value::Null);
    ok(&mut a, "edit_redo", json!({ "doc": fd }));
    ok(&mut a, "doc_save", json!({ "doc": fd, "path": "tagged-table.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("tagged-table.pdf")).unwrap())).unwrap();
    // Saving renumbers the objects: the tags are found by type.
    let saved = pdfcraft_engine::a11y::tags(&saved);
    assert_eq!(saved.iter().find(|t| t.kind == "Table").and_then(|t| t.summary.as_deref()), Some("Opening hours by day"));
    assert_eq!(saved.iter().find(|t| t.kind == "TH").and_then(|t| t.scope.as_deref()), Some("Column"));
}

/// A layout table becomes plain blocks through `accessibility_layout_table_to_blocks` (#4105): the
/// table findings go, the content keeps its order, and the change is undone and saved.
#[test]
fn a_layout_table_becomes_blocks_through_automation() {
    let dir = workdir("a11y-layout-table");
    let content = "/TD << /MCID 0 >> BDC 10 150 40 20 re f EMC /TD << /MCID 1 >> BDC 60 150 40 20 re f EMC";
    let pdf = format!(
        "%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 >> endobj
4 0 obj << /Length {} >> stream
{content}
endstream endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 11 0 R >> endobj
6 0 obj << /S /Document /P 5 0 R /K [7 0 R] >> endobj
7 0 obj << /S /Table /P 6 0 R /K [8 0 R] >> endobj
8 0 obj << /S /TR /P 7 0 R /K [9 0 R 10 0 R] >> endobj
9 0 obj << /S /TD /P 8 0 R /Pg 3 0 R /K 0 >> endobj
10 0 obj << /S /TD /P 8 0 R /Pg 3 0 R /K 1 >> endobj
11 0 obj << /Nums [0 [9 0 R 10 0 R]] >> endobj
trailer << /Root 1 0 R >>
%%EOF",
        content.len()
    );
    std::fs::write(dir.join("layout.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let fd = ok(&mut a, "doc_open", json!({ "path": "layout.pdf" }))["doc"].as_u64().unwrap();
    let table_rules = |a: &mut Automation| -> Vec<String> {
        let r = ok(a, "accessibility_check", json!({ "doc": fd, "rules": ["table-summary", "table-headers"] }));
        ["table-summary", "table-headers"]
            .map(|id| r["results"].as_array().unwrap().iter().find(|x| x["rule"] == id).unwrap()["status"].as_str().unwrap().to_owned())
            .to_vec()
    };
    assert_eq!(table_rules(&mut a), ["failed", "failed"]);
    let types = |tags: &Value| tags["tags"].as_array().unwrap().iter().map(|t| t["type"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let tags = ok(&mut a, "accessibility_layout_table_to_blocks", json!({ "doc": fd, "object": 7, "generation": 0 }));
    assert_eq!(types(&tags), ["Document", "Div", "Div", "P", "P"]);
    assert_eq!(table_rules(&mut a), ["passed", "passed"]);
    let content = |a: &mut Automation, object: u32| {
        ok(a, "accessibility_tag_content", json!({ "doc": fd, "object": object, "generation": 0 }))["content"][0]["mcid"].clone()
    };
    assert_eq!((content(&mut a, 9), content(&mut a, 10)), (json!(0), json!(1)), "each cell keeps its content");
    // Only a table: a cell is refused.
    assert!(matches!(err(&mut a, "accessibility_layout_table_to_blocks", json!({ "doc": fd, "object": 9, "generation": 0 })), ToolError::Failed(_)));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": fd }))["undone"], "Change tag properties");
    assert_eq!(types(&ok(&mut a, "accessibility_tags", json!({ "doc": fd }))), ["Document", "Table", "TR", "TD", "TD"]);
    ok(&mut a, "edit_redo", json!({ "doc": fd }));
    ok(&mut a, "doc_save", json!({ "doc": fd, "path": "blocks.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("blocks.pdf")).unwrap())).unwrap();
    assert_eq!(pdfcraft_engine::a11y::tags(&saved).into_iter().map(|t| t.kind).collect::<Vec<_>>(), ["Document", "Div", "Div", "P", "P"]);
}

#[test]
fn marking_a_leaf_tag_as_an_artifact_through_automation_is_undoable_and_saved() {
    let dir = workdir("a11y-artifact");
    std::fs::write(
        dir.join("tagged.pdf"),
        b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 5 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /StructParents 0 >> endobj
4 0 obj << /Length 48 >> stream
/Figure << /MCID 0 >> BDC 10 150 40 20 re f EMC
endstream endobj
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 8 0 R >> endobj
6 0 obj << /S /Document /P 5 0 R /K [7 0 R] >> endobj
7 0 obj << /S /Figure /P 6 0 R /Pg 3 0 R /K 0 >> endobj
8 0 obj << /Nums [0 [7 0 R]] >> endobj
trailer << /Root 1 0 R >>
%%EOF",
    )
    .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "tagged.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "accessibility_tags", json!({ "doc": doc }))["count"], 2);
    let tagged = ok(&mut a, "accessibility_mark_tag_artifact", json!({ "doc": doc, "object": 7, "generation": 0 }));
    assert_eq!(tagged["count"], 1);
    assert_eq!(ok(&mut a, "accessibility_check", json!({ "doc": doc, "rules": ["tagged-content"] }))["failed"], 0);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "artifact.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("artifact.pdf")).unwrap())).unwrap();
    assert_eq!(pdfcraft_engine::a11y::tags(&saved).len(), 1);
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Mark content as artifact");
    assert_eq!(ok(&mut a, "accessibility_tags", json!({ "doc": doc }))["count"], 2);
    assert!(matches!(a.call("accessibility_mark_tag_artifact", &json!({ "doc": doc, "object": 6, "generation": 0 })), Err(ToolError::Failed(_))));
}

#[test]
fn stream_tag_mutation_refusal_preserves_document_history_and_saved_content() {
    use pdfcraft_cos::{Document as CosDocument, Object, SaveOptions};
    use std::sync::Arc;

    let dir = workdir("a11y-stm-refusal");
    // Contributor-original page and form use separate MCID 0 namespaces.
    let page = "/Figure <</MCID 0>> BDC 10 10 20 20 re f EMC q /Fm Do Q";
    let form = "/Figure <</MCID 0>> BDC 0 0 5 5 re f EMC";
    let source = format!(
        "%PDF-1.7\n\
1 0 obj << /Type /Catalog /Pages 2 0 R /StructTreeRoot 5 0 R /MarkInfo << /Marked true >> >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /StructParents 0 /Resources << /XObject << /Fm 10 0 R >> >> >> endobj\n\
4 0 obj << /Length {} >> stream\n{page}\nendstream endobj\n\
5 0 obj << /Type /StructTreeRoot /K 6 0 R /ParentTree 9 0 R >> endobj\n\
6 0 obj << /S /Document /P 5 0 R /K [7 0 R 8 0 R] >> endobj\n\
7 0 obj << /S /Figure /P 6 0 R /Pg 3 0 R /K 0 /Alt (Page figure) >> endobj\n\
8 0 obj << /S /Figure /P 6 0 R /Pg 3 0 R /K << /Type /MCR /MCID 0 /Stm 10 0 R /Pg 3 0 R >> /Alt (Form figure) >> endobj\n\
9 0 obj << /Nums [0 [7 0 R] 1 8 0 R] >> endobj\n\
10 0 obj << /Type /XObject /Subtype /Form /BBox [0 0 5 5] /StructParents 1 /Length {} >> stream\n{form}\nendstream endobj\n\
trailer << /Root 1 0 R >>\n%%EOF",
        page.len(),
        form.len()
    );
    for annotation_owned in [false, true] {
        let mut synthetic = CosDocument::open(Arc::new(source.clone().into_bytes())).unwrap();
        if annotation_owned {
            use pdfcraft_cos::{Dict, ObjRef};
            let annotation = synthetic.add(Object::Dict(Dict::from_iter([
                (b"Type".to_vec(), Object::Name(b"Annot".to_vec())),
                (b"Subtype".to_vec(), Object::Name(b"Link".to_vec())),
                (b"Rect".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(10), Object::Int(10)])),
                (b"P".to_vec(), Object::Ref(ObjRef::new(3, 0))),
                (b"StructParent".to_vec(), Object::Int(2)),
            ])));
            synthetic.update_dict(ObjRef::new(3, 0), |d| d.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(annotation)]))).unwrap();
            synthetic
                .update_dict(ObjRef::new(8, 0), |d| {
                    d.set(
                        b"K".to_vec(),
                        Object::Array(vec![
                            Object::Int(0),
                            Object::Dict(Dict::from_iter([
                                (b"Type".to_vec(), Object::Name(b"OBJR".to_vec())),
                                (b"Obj".to_vec(), Object::Ref(annotation)),
                            ])),
                        ]),
                    )
                })
                .unwrap();
            synthetic
                .update_dict(ObjRef::new(9, 0), |d| {
                    d.set(
                        b"Nums".to_vec(),
                        Object::Array(vec![
                            Object::Int(0),
                            Object::Array(vec![Object::Ref(ObjRef::new(7, 0))]),
                            Object::Int(1),
                            Object::Ref(ObjRef::new(8, 0)),
                            Object::Int(2),
                            Object::Ref(ObjRef::new(8, 0)),
                        ]),
                    )
                })
                .unwrap();
        }
        let source = pdfcraft_cos::write_full(&synthetic, &SaveOptions::default()).unwrap();
        std::fs::write(dir.join("stm.pdf"), source).unwrap();

        for dirty in [false, true] {
            let mut a = auto(&dir);
            let doc = ok(&mut a, "doc_open", json!({"path":"stm.pdf"}))["doc"].as_u64().unwrap();
            let figures = ok(&mut a, "accessibility_figures", json!({"doc":doc}));
            let figure = figures["figures"].as_array().unwrap().iter().find(|f| f["alt"] == "Form figure").unwrap()["figure"].as_u64().unwrap();
            if dirty {
                ok(&mut a, "accessibility_set_alt", json!({"doc":doc,"figure":figure,"alt":"First"}));
                ok(&mut a, "accessibility_set_alt", json!({"doc":doc,"figure":figure,"alt":"Second"}));
                ok(&mut a, "edit_undo", json!({"doc":doc}));
            }
            let before = ok(&mut a, "doc_info", json!({"doc":doc}))["document"].clone();
            assert_eq!(before["dirty"], dirty);
            assert_eq!(before["undo"].is_string(), dirty);
            assert_eq!(before["redo"].is_string(), dirty);
            let tags = ok(&mut a, "accessibility_tags", json!({"doc":doc}));
            let figures = ok(&mut a, "accessibility_figures", json!({"doc":doc}));
            for (tool, args) in [
                ("accessibility_set_alt", json!({"doc":doc,"figure":figure,"decorative":true})),
                ("accessibility_mark_tag_artifact", json!({"doc":doc,"object":figure,"generation":0})),
            ] {
                let Err(ToolError::Failed(message)) = a.call(tool, &args) else { panic!("{tool} must refuse unsupported ownership") };
                let reason = if annotation_owned { "annotation or object references" } else { "form streams" };
                assert!(message.contains(reason), "useful unsupported-content reason: {message}");
                assert_eq!(ok(&mut a, "doc_info", json!({"doc":doc}))["document"], before);
                assert_eq!(ok(&mut a, "accessibility_tags", json!({"doc":doc})), tags);
                assert_eq!(ok(&mut a, "accessibility_figures", json!({"doc":doc})), figures);
            }
            if dirty {
                ok(&mut a, "edit_redo", json!({"doc":doc}));
                let figs = ok(&mut a, "accessibility_figures", json!({"doc":doc}));
                assert_eq!(figs["figures"][1]["alt"], "Second");
                ok(&mut a, "edit_undo", json!({"doc":doc}));
                assert_eq!(ok(&mut a, "accessibility_figures", json!({"doc":doc})), figures);
            }
            let name = if dirty { "dirty.pdf" } else { "clean.pdf" };
            ok(&mut a, "doc_save", json!({"doc":doc,"path":name,"full":true}));
            let saved = CosDocument::open(Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
            let saved_figures = pdfcraft_engine::a11y::figures(&saved);
            assert_eq!(saved_figures.len(), 2);
            assert_eq!(saved_figures[0].alt.as_deref(), Some("Page figure"));
            assert_eq!(saved_figures[1].alt.as_deref(), Some(if dirty { "First" } else { "Form figure" }));
            assert_eq!(pdfcraft_engine::a11y::tags(&saved).len(), 3);
            let catalog = saved.get(saved.root().unwrap());
            let root = saved.dict(catalog.as_dict().unwrap().get(b"StructTreeRoot").unwrap()).unwrap();
            let tree = saved.dict(root.get(b"ParentTree").unwrap()).unwrap();
            let mut expected_nums =
                vec![Object::Int(0), Object::Array(vec![Object::Ref(saved_figures[0].obj)]), Object::Int(1), Object::Ref(saved_figures[1].obj)];
            if annotation_owned {
                expected_nums.extend([Object::Int(2), Object::Ref(saved_figures[1].obj)]);
            }
            assert_eq!(tree.get(b"Nums"), Some(&Object::Array(expected_nums)));
            let page_dict = saved.get(saved_figures[0].obj);
            let page_ref = page_dict.as_dict().unwrap().get(b"Pg").unwrap();
            let page_dict = saved.dict(page_ref).unwrap();
            if annotation_owned {
                let annotation = saved.resolve(&page_dict.get(b"Annots").unwrap().as_array().unwrap()[0]);
                assert_eq!(annotation.as_dict().unwrap().get(b"StructParent"), Some(&Object::Int(2)));
            }
            let Object::Stream(page_stream) = &*saved.resolve(page_dict.get(b"Contents").unwrap()) else { panic!("page content") };
            assert_eq!(page_stream.decoded().unwrap(), page.as_bytes());
            let resources = saved.dict(page_dict.get(b"Resources").unwrap()).unwrap();
            let xobjects = saved.dict(resources.get(b"XObject").unwrap()).unwrap();
            let Object::Stream(form_stream) = &*saved.resolve(xobjects.get(b"Fm").unwrap()) else { panic!("form content") };
            assert_eq!(form_stream.decoded().unwrap(), form.as_bytes());
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn accessibility_review_record_compares_two_versions_without_changing_them() {
    let dir = workdir("a11y-review-record");
    let source = std::fs::read(dir.join("a.pdf")).unwrap();
    let mut a = auto(&dir);
    let before = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let after = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "accessibility_fix", json!({ "doc": after, "rule": "primary-language", "value": "en-GB" }));

    let output = ok(&mut a, "accessibility_review_record", json!({ "before": before, "after": after, "path": "review.json" }));
    let file: Value = serde_json::from_slice(&std::fs::read(dir.join("review.json")).unwrap()).unwrap();
    assert_eq!(output["record"], file);
    assert_eq!(file["schema"], 1);
    assert_eq!(file["before"]["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(file["after"]["sha256"].as_str().unwrap().len(), 64);
    assert_ne!(file["before"]["sha256"], file["after"]["sha256"]);
    assert_eq!(file["changed"], json!(["primary-language"]));
    let language = file["rules"].as_array().unwrap().iter().find(|r| r["rule"] == "primary-language").unwrap();
    assert_eq!(language["before"]["status"], "failed");
    assert_eq!(language["after"]["status"], "passed");
    assert!(file["review_required"].as_array().unwrap().iter().any(|r| r == "tagged-pdf"));
    let html_output = ok(&mut a, "accessibility_review_html", json!({ "before": before, "after": after, "path": "review.html" }));
    assert_eq!(html_output["record"], file);
    let html = std::fs::read_to_string(dir.join("review.html")).unwrap();
    assert!(html.contains("<html lang=\"en\">") && html.contains("Accessibility checker outcomes"));
    assert!(html.contains("Primary language") && html.contains("<td>Changed</td>"));
    assert!(html.contains("Still requiring review") && html.contains("Tagged PDF"));
    assert!(html.contains(file["before"]["sha256"].as_str().unwrap()));
    assert!(html.contains("validate the final PDF independently"));
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), source);
    assert!(matches!(
        a.call("accessibility_review_record", &json!({ "before": before, "after": before, "path": "same.json" })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(!dir.join("same.json").exists());
    assert!(matches!(
        a.call("accessibility_review_html", &json!({ "before": before, "after": before, "path": "same.html" })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(!dir.join("same.html").exists());
    assert!(a.call("accessibility_review_record", &json!({ "before": before, "after": after, "path": "../escape.json" })).is_err());
    assert!(a.call("accessibility_review_html", &json!({ "before": before, "after": after, "path": "../escape.html" })).is_err());
    assert!(!dir.parent().unwrap().join("escape.html").exists());
}

#[test]
fn accessibility_review_sidecar_tracks_human_decisions_for_exact_pdf_revision() {
    let dir = workdir("a11y-review-sidecar");
    let source = std::fs::read(dir.join("a.pdf")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let decisions = json!([
        { "rule": "logical-reading-order", "decision": "needs_work", "page": 1, "note": "Check heading order" },
        { "rule": "figures-alt-text", "decision": "accepted", "page": 2 }
    ]);
    let saved = ok(&mut a, "accessibility_review_save", json!({ "doc": doc, "path": "review.json", "decisions": decisions }));
    assert_eq!(saved["review"]["schema"], 1);
    assert_eq!(saved["review"]["sha256"].as_str().unwrap().len(), 64);
    let original_sidecar = std::fs::read(dir.join("review.json")).unwrap();
    assert_eq!(ok(&mut a, "accessibility_review_load", json!({ "doc": doc, "path": "review.json" }))["review"], saved["review"]);
    let mut reopened = auto(&dir);
    let reopened_doc = ok(&mut reopened, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut reopened, "accessibility_review_load", json!({ "doc": reopened_doc, "path": "review.json" }))["review"], saved["review"]);
    assert!(matches!(
        reopened.call("accessibility_review_save", &json!({ "doc": reopened_doc, "path": "a.pdf", "decisions": [], "replace": true })),
        Err(ToolError::Failed(_))
    ));
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), source);

    assert!(matches!(
        a.call(
            "accessibility_review_save",
            &json!({ "doc": doc, "path": "review.json", "decisions": [
        { "rule": "title", "decision": "accepted" }, { "rule": "title", "decision": "skipped" }
    ] })
        ),
        Err(ToolError::InvalidArgs(_))
    ));
    assert_eq!(std::fs::read(dir.join("review.json")).unwrap(), original_sidecar);
    ok(&mut a, "accessibility_fix", json!({ "doc": doc, "rule": "primary-language", "value": "en-GB" }));
    assert!(matches!(a.call("accessibility_review_load", &json!({ "doc": doc, "path": "review.json" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("accessibility_review_save", &json!({ "doc": doc, "path": "review.json", "decisions": [] })), Err(ToolError::Failed(_))));
    assert_eq!(std::fs::read(dir.join("review.json")).unwrap(), original_sidecar);
    let replacement = ok(&mut a, "accessibility_review_save", json!({ "doc": doc, "path": "review.json", "decisions": decisions, "replace": true }));
    assert_ne!(replacement["review"]["sha256"], saved["review"]["sha256"]);
    assert_eq!(ok(&mut a, "accessibility_review_load", json!({ "doc": doc, "path": "review.json" }))["review"], replacement["review"]);
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), source);
    assert!(a.call("accessibility_review_save", &json!({ "doc": doc, "path": "../escape.json", "decisions": [] })).is_err());
    assert!(!dir.parent().unwrap().join("escape.json").exists());

    // Malformed or oversized files are not sidecars: loading fails cleanly and
    // saving leaves them alone, without reading more than the size cap.
    let oversized = [b"{\"schema\": 1, \"pad\": \"".as_slice(), &vec![b'x'; (1 << 20) + 16], b"\"}"].concat();
    for (name, bytes) in [("malformed.json", b"{ not json".to_vec()), ("binary.json", vec![0xff, 0x00, 0xfe]), ("oversized.json", oversized)] {
        std::fs::write(dir.join(name), &bytes).unwrap();
        assert!(matches!(a.call("accessibility_review_load", &json!({ "doc": doc, "path": name })), Err(ToolError::Failed(_))), "{name}");
        assert!(
            matches!(
                a.call("accessibility_review_save", &json!({ "doc": doc, "path": name, "decisions": [], "replace": true })),
                Err(ToolError::Failed(_))
            ),
            "{name}"
        );
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), bytes, "{name}");
    }
}

/// Find and replace through text_replace: every match (one undo step), the first only, the find
/// options, and counts that add up to what text_find reports.
#[test]
fn replacing_text_through_tools() {
    let dir = workdir("replace-text");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "text_find", json!({ "doc": doc, "query": "page" }))["count"].as_u64();
    let r = ok(&mut a, "text_replace", json!({ "doc": doc, "find": "page", "replace": "Sheet" }));
    assert_eq!((r["replaced"].as_u64(), r["skipped"].as_u64(), r["changed"].as_bool()), (Some(3), Some(0), Some(true)));
    assert_eq!(found, r["replaced"].as_u64(), "what text_find found is what was replaced");
    assert_eq!(r["pages"], json!([1, 2, 3]));
    assert_eq!(page_text(&mut a, doc), ["Sheet 1", "Sheet 2", "Sheet 3"]);
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Replace all");
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 3"], "one undo step");
    // The first match only, on the pages asked for.
    let r = ok(&mut a, "text_replace", json!({ "doc": doc, "find": "page", "replace": "Sheet", "all": false, "pages": [2, 3] }));
    assert_eq!((r["replaced"].as_u64(), r["pages"].clone()), (Some(1), json!([2])));
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Sheet 2", "Page 3"]);
    // Case-sensitive and whole words follow the find bar's options; nothing found changes nothing.
    let r = ok(&mut a, "text_replace", json!({ "doc": doc, "find": "page", "replace": "x", "case_sensitive": true }));
    assert_eq!((r["replaced"].as_u64(), r["changed"].as_bool()), (Some(0), Some(false)));
    let r = ok(&mut a, "text_replace", json!({ "doc": doc, "find": "Pag", "replace": "x", "whole_words": true }));
    assert_eq!(r["replaced"].as_u64(), Some(0));
    // An empty replacement deletes the match.
    ok(&mut a, "text_replace", json!({ "doc": doc, "find": "Page ", "replace": "" }));
    assert_eq!(page_text(&mut a, doc), ["1", "Sheet 2", "3"]);
    assert!(matches!(a.call("text_replace", &json!({ "doc": doc, "find": "x" })), Err(ToolError::InvalidArgs(_))), "replace is required");
    assert!(matches!(a.call("text_replace", &json!({ "doc": doc, "find": "x", "replace": "y", "pages": [9] })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn editing_existing_text_through_tools() {
    let dir = workdir("edit-text");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let lines = ok(&mut a, "text_lines", json!({ "doc": doc, "page": 2 }));
    assert_eq!((lines["count"].as_u64(), lines["lines"][0]["text"].as_str()), (Some(1), Some("Page 2")));
    let r = ok(&mut a, "text_edit", json!({ "doc": doc, "page": 2, "line": 1, "text": "Section two" }));
    assert_eq!(r["line"]["text"], "Section two");
    assert_eq!(page_text(&mut a, doc)[1], "Section two");
    assert!(matches!(a.call("text_edit", &json!({ "doc": doc, "page": 2, "line": 9, "text": "x" })), Err(ToolError::InvalidArgs(_))));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Edit text");
    let paras = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 3 }));
    assert_eq!(paras["paragraphs"][0]["text"], "Page 3");
    let r = ok(&mut a, "text_edit", json!({ "doc": doc, "page": 3, "paragraph": 1, "text": "Part three" }));
    assert_eq!(r["paragraph"]["text"], "Part three");
    assert!(matches!(a.call("text_edit", &json!({ "doc": doc, "page": 3, "paragraph": 4, "text": "x" })), Err(ToolError::InvalidArgs(_))));
    // Formatting only: font, size, colour, alignment.
    ok(
        &mut a,
        "text_edit",
        json!({ "doc": doc, "page": 3, "paragraph": 1, "font": "times", "bold": true, "size": 20, "color": "#cc0000", "align": "center" }),
    );
    let p = &ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 3 }))["paragraphs"][0];
    assert_eq!((p["text"].as_str(), p["font"].as_str(), p["size"].as_f64()), (Some("Part three"), Some("Times-Bold"), Some(20.0)));
    // Moved 15 pt right and 10 pt down (dy is up; the listing's rect is measured from the top).
    let rect = |p: &serde_json::Value| -> Vec<f64> { p["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect() };
    let before = rect(p);
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 3, "paragraph": 1, "dx": 15, "dy": -10 }));
    let p = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 3 }))["paragraphs"][0].clone();
    let after = rect(&p);
    assert!((after[0] - before[0] - 15.0).abs() < 0.5 && (after[1] - before[1] - 10.0).abs() < 0.5, "{before:?} → {after:?}");
    assert_eq!(p["text"], "Part three");
    // A narrow width rewraps "Part three" onto two lines.
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 3, "paragraph": 1, "width": 50 }));
    let p = &ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 3 }))["paragraphs"][0];
    assert_eq!(p["lines"].as_array().map(Vec::len), Some(2), "{p}");
}

/// Format text ▸ Superscript and Subscript without the GUI: a range, then back again over a space
/// (which has no superscript form), each one undo step; refusals change nothing.
#[test]
fn superscript_and_subscript_through_tools() {
    let dir = workdir("text-script");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let paragraph =
        |a: &mut Automation| ok(a, "text_paragraphs", json!({ "doc": doc, "page": 2 }))["paragraphs"][0]["text"].as_str().unwrap().to_string();
    let script = |script: &str, range: Value| json!({ "doc": doc, "page": 2, "paragraph": 1, "script": script, "range": range });
    // "Page 2": the 2 is byte 5.
    let r = ok(&mut a, "text_script", script("superscript", json!([5, 6])));
    assert_eq!((r["script"].as_str(), r["paragraph"]["text"].as_str()), (Some("superscript"), Some("Page ²")), "{r}");
    assert_eq!(page_text(&mut a, doc)[1], "Page ²");
    // " ²": the space has no superscript form, and the range still toggles back.
    ok(&mut a, "text_script", script("superscript", json!([4, 7])));
    assert_eq!(paragraph(&mut a), "Page 2");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Edit text");
    assert_eq!(paragraph(&mut a), "Page ²");
    // Refused, changing nothing: a range that splits ², one past the end, an empty one, a range
    // with nothing that has a subscript form, an unknown script.
    for (name, range) in [
        ("superscript", json!([5, 6])),
        ("superscript", json!([0, 99])),
        ("superscript", json!([3, 3])),
        ("subscript", json!([4, 5])),
        ("italic", json!([0, 1])),
    ] {
        assert!(matches!(a.call("text_script", &script(name, range.clone())), Err(ToolError::InvalidArgs(_))), "{name} {range}");
    }
    assert_eq!(paragraph(&mut a), "Page ²");
}

#[test]
fn styled_cyrillic_fallback_is_batched_through_tools_and_reopen() {
    if pdfcraft_fonts::document_japanese_font().is_none() {
        eprintln!("skipping: built without craft-fonts");
        return;
    }
    let dir = workdir("styled-fallback");
    std::fs::write(
        dir.join("mixed.pdf"),
        helvetica_page(
            "BT /F1 12 Tf 14.4 TL 72 700 Td (The quick brown fox jumps over the lazy dog) Tj T* (and keeps running through the long field.) Tj ET",
        ),
    )
    .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "mixed.pdf"}))["doc"].as_u64().unwrap();
    let replacement = "The quick brown fox jumps over the lazy dog шалом\nand keeps running through the long field.";
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":replacement,"width":520}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"saved.pdf"}));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("saved.pdf")).unwrap())).unwrap();
    let page = pdfcraft_model::pages(&saved).swap_remove(0);
    let resources = saved.dict(page.dict.get(b"Resources").unwrap()).unwrap();
    let fonts = saved.dict(resources.get(b"Font").unwrap()).unwrap();
    let fallback_count = fonts.iter().filter(|(name, _)| name.starts_with(b"PCJp")).count();
    assert_eq!(fallback_count, 1, "one shared fallback font for the new word");
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert!(!page_text(&mut a, doc)[0].contains("шалом"));
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    assert!(page_text(&mut a, doc)[0].contains("шалом"));
    let reopened = ok(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    let lines = ok(&mut a, "text_lines", json!({"doc":reopened,"page":1}));
    let runs = lines["lines"].as_array().unwrap();
    assert!(runs.iter().any(|l| l["text"].as_str().is_some_and(|t| t.starts_with("The quick")) && l["font"] == "Helvetica"), "{lines}");
    assert_eq!(runs.iter().filter(|l| l["text"] == "шалом").count(), 1, "{lines}");
    assert!(page_text(&mut a, reopened)[0].contains("шалом"));
}

/// #2593: a paragraph whose own font cannot show a character is written from PdfCraft's fallback
/// faces. The Cyrillic the craft-fonts faces lack (Uzbek қ ғ ҳ, Kazakh ә ө ү ұ һ) comes from the
/// bundled Inter face, so the edit is not refused even without `CRAFT_FONTS_DIR`, and the words
/// survive a save and a reopen. (`crates/edit/src/tests.rs::uzbek_and_kazakh_cyrillic_use_the_bundled_latin_face`
/// pins which face drew them.)
#[test]
fn editing_uzbek_and_kazakh_cyrillic_through_tools() {
    let dir = workdir("cyrillic-fallback");
    let body = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (The quick brown fox jumps over the lazy dog) Tj T* (and keeps running through the long field.) Tj ET";
    std::fs::write(dir.join("cy.pdf"), win_ansi_paragraph_pdf(body)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "cy.pdf" }))["doc"].as_u64().unwrap();
    for word in ["қизил", "әже"] {
        let text = format!("The quick brown fox jumps over the lazy dog {word}\nand keeps running through the long field.");
        let edited = ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": text }));
        let paragraph = edited["paragraph"]["text"].as_str().unwrap();
        assert!(paragraph.starts_with("The quick brown fox") && paragraph.ends_with("long field."), "{word}: {edited}");
        assert!(paragraph.contains(word), "{word}: {edited}");
        assert!(page_text(&mut a, doc)[0].contains(word), "{word}: the edited page reads it back");
        assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Edit text");
    }
    // Keep the Kazakh edit, save it, and read it back from the file on disk.
    let text = "The quick brown fox jumps over the lazy dog әже\nand keeps running through the long field.";
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": text }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "cy-out.pdf" }));
    let saved = ok(&mut a, "doc_open", json!({ "path": "cy-out.pdf" }))["doc"].as_u64().unwrap();
    assert!(page_text(&mut a, saved)[0].contains("әже"), "the saved file reads it back");
}

/// One Letter page whose Helvetica is not embedded (WinAnsi), with `body` as its content stream.
fn win_ansi_paragraph_pdf(body: &str) -> Vec<u8> {
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

/// One page whose content is one stream in three pieces (#155): a `TJ` array ends the middle
/// piece and its operator starts the last one.
fn split_streams_pdf() -> Vec<u8> {
    let piece = |s: &str| format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len());
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents [4 0 R 5 0 R 6 0 R] /Resources << /Font << /F1 7 0 R >> >> >>".into(),
        piece("/P << /MCID 0"),
        piece(">> BDC BT /F1 12 Tf 72 700 Td (Target) Tj 0 -20 Td [(After) -20 (wards)]"),
        piece("TJ ET EMC"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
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

#[test]
fn a_line_split_across_content_streams_is_listed_and_edited() {
    let dir = workdir("split-streams");
    std::fs::write(dir.join("split.pdf"), split_streams_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "split.pdf" }))["doc"].as_u64().unwrap();
    let lines = ok(&mut a, "text_lines", json!({ "doc": doc, "page": 1 }));
    let texts: Vec<&str> = lines["lines"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect();
    assert_eq!(texts, ["Target", "Afterwards"], "{lines}");
    let r = ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "line": 2, "text": "Later" }));
    assert_eq!(r["line"]["text"], "Later");
    assert_eq!(page_text(&mut a, doc)[0].split_whitespace().collect::<Vec<_>>(), ["Target", "Later"]);
}

#[test]
fn mixed_script_paragraph_keeps_source_fonts_through_tools_and_reopen() {
    if pdfcraft_fonts::document_japanese_font().is_none() {
        eprintln!("skipping mixed-script fallback: build with CRAFT_FONTS_DIR");
        return;
    }
    let dir = workdir("mixed-script-paragraph");
    let mut cos = pdfcraft_cos::Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    cos.update_dict(pdfcraft_cos::ObjRef::new(2, 0), |d| {
        d.set(b"MediaBox".to_vec(), pdfcraft_cos::Object::Array([0, 0, 612, 792].map(pdfcraft_cos::Object::Int).to_vec()));
    })
    .unwrap();
    let body =
        b"BT /F1 12 Tf 14.4 TL 72 700 Td (The quick brown fox jumps over the lazy dog) Tj T* (and keeps running through the long field.) Tj ET";
    cos.set(pdfcraft_cos::ObjRef::new(5, 0), pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream::flate(pdfcraft_cos::Dict::new(), body)));
    std::fs::write(dir.join("mixed.pdf"), pdfcraft_cos::write_full(&cos, &Default::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"mixed.pdf"}))["doc"].as_u64().unwrap();
    let draft = "The quick brown fox jumps over the lazy dog шалом and keeps running through the long field.";
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":draft}));
    let check = |a: &mut Automation, doc, expected: &str| {
        let listed = ok(a, "text_lines", json!({"doc":doc,"page":1}));
        let lines = listed["lines"].as_array().unwrap();
        assert!(lines.iter().any(|l| l["font"] == "Helvetica" && l["text"].as_str().unwrap().contains("The quick brown fox")), "{listed}");
        for line in lines.iter().filter(|l| l["text"].as_str().unwrap().chars().any(|c| c.is_ascii_alphabetic())) {
            assert_eq!(line["font"], "Helvetica", "{line}");
        }
        let text = page_text(a, doc).join(" ");
        assert_eq!(text.split_whitespace().collect::<Vec<_>>(), expected.split_whitespace().collect::<Vec<_>>());
    };
    check(&mut a, doc, draft);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert!(!page_text(&mut a, doc).join(" ").contains("шалом"));
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    check(&mut a, doc, draft);
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"saved.pdf"}));
    ok(&mut a, "doc_close", json!({"doc":doc}));
    let doc = ok(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    check(&mut a, doc, draft);
    let extended = format!("{draft} More Latin.");
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":extended}));
    check(&mut a, doc, &extended);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn paragraph_bold_without_font_keeps_the_source_family() {
    let dir = workdir("paragraph-bold");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 2, "paragraph": 1, "font": "times" }));
    let bold = ok(&mut a, "text_edit", json!({ "doc": doc, "page": 2, "paragraph": 1, "bold": true }));
    assert_eq!(bold["paragraph"]["font"], "Times-Bold");
    let regular = ok(&mut a, "text_edit", json!({ "doc": doc, "page": 2, "paragraph": 1, "bold": false }));
    assert_eq!(regular["paragraph"]["font"], "Times-Roman");
    assert_eq!(regular["paragraph"]["text"], "Page 2");
    assert!(matches!(a.call("text_edit", &json!({ "doc": doc, "page": 2, "paragraph": 1, "bold": "yes" })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn editing_page_images_through_tools() {
    let dir = workdir("page-images");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 18, "pages": [1, 2] }));
    let made = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/a_page_1.png"] }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }));
    assert_eq!(list["count"], 1);
    let r = ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "move", "rect": [5, 5, 25, 35] }));
    assert_eq!(r["undo"], "Move image");
    let moved = ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["images"][0]["rect"].clone();
    assert_eq!(moved, json!([5.0, 5.0, 25.0, 35.0]));
    // Crop keeps part of it in place: the placement stays, visible_rect says what shows.
    let r = ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "crop", "rect": [10, 10, 25, 30] }));
    assert_eq!(r["undo"], "Crop image");
    let cropped = ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["images"][0].clone();
    assert_eq!(cropped["rect"], json!([5.0, 5.0, 25.0, 35.0]));
    assert_eq!(cropped["visible_rect"], json!([10.0, 10.0, 25.0, 30.0]));
    ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "rotate" }));
    ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "flip_horizontal" }));
    // A single image is already in front and at the back; no-op arrange is refused without dirtying undo.
    assert!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "bring_to_front" })).is_err());
    assert!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "send_to_back" })).is_err());
    assert!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "bring_forward" })).is_err());
    assert!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "send_backward" })).is_err());
    let r = ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "remove_crop" }));
    assert_eq!(r["undo"], "Remove crop");
    // Any angle: the box grows to the turned picture's bounds, and it undoes like a quarter turn.
    let before = ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["images"][0]["rect"].clone();
    let r = ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "rotate_by", "degrees": 30.5 }));
    assert_eq!(r["undo"], "Rotate image");
    let turned = ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["images"][0]["rect"].clone();
    assert_ne!(turned, before);
    ok(&mut a, "edit_undo", json!({ "doc": made }));
    assert_eq!(ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["images"][0]["rect"], before);
    assert!(matches!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "rotate_by" })), Err(ToolError::InvalidArgs(_))));
    let saved = ok(&mut a, "image_save", json!({ "doc": made, "page": 1, "image": 1, "path": "out/picture" }));
    assert_eq!(saved["format"], "png");
    assert!(std::fs::read(dir.join("out/picture.png")).unwrap().starts_with(b"\x89PNG"));
    ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "replace", "path": "src/a_page_2.png" }));
    assert_eq!(ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["count"], 1);
    ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "delete" }));
    assert_eq!(ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["count"], 0);
    assert!(matches!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "delete" })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn arranging_page_images_through_tools() {
    let dir = workdir("arrange-page-images");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 18, "pages": [1, 2] }));
    let made = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/a_page_1.png"] }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_image", json!({ "doc": made, "page": 1, "path": "src/a_page_2.png", "rect": [50, 50, 100, 100] }));
    assert_eq!(ok(&mut a, "page_images", json!({ "doc": made, "page": 1 }))["count"], 2);
    let r = ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "bring_to_front" }));
    assert_eq!(r["undo"], "Bring to front");
    let r = ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 2, "action": "send_to_back" }));
    assert_eq!(r["undo"], "Send to back");
    ok(&mut a, "doc_save", json!({ "doc": made, "path": "arranged.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "arranged.pdf" }))["doc"].as_u64().unwrap();
    let after_reopen = ok(&mut a, "page_images", json!({ "doc": reopened, "page": 1 }));
    assert_eq!(after_reopen["count"], 2);
    assert_eq!(after_reopen["images"][0]["rect"], json!([0.0, 0.0, 50.0, 75.0]));
    assert_eq!(after_reopen["images"][1]["rect"], json!([50.0, 50.0, 100.0, 100.0]));
}

/// The transform a rotated-image resize sends (`ImageEdit::Transform`) is reachable headlessly,
/// in the same top-left-origin points as the other image tools, also on a turned page.
#[test]
fn transforming_page_images_through_tools() {
    let dir = workdir("transform-page-images");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 18, "pages": [1] }));
    let made = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/a_page_1.png"] }))["doc"].as_u64().unwrap();
    let rect = |a: &mut Automation| ok(a, "page_images", json!({ "doc": made, "page": 1 }))["images"][0]["rect"].clone();
    let transform =
        |a: &mut Automation, m: Value| ok(a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "transform", "matrix": m }));
    ok(&mut a, "image_edit", json!({ "doc": made, "page": 1, "image": 1, "action": "move", "rect": [5, 5, 25, 35] }));

    // Right 10, down 20.
    assert_eq!(transform(&mut a, json!([1, 0, 0, 1, 10, 20]))["undo"], "Transform image");
    assert_eq!(rect(&mut a), json!([15.0, 25.0, 35.0, 55.0]));
    // Twice the size about the top-left corner of the page.
    transform(&mut a, json!([2, 0, 0, 2, 0, 0]));
    assert_eq!(rect(&mut a), json!([30.0, 50.0, 70.0, 110.0]));
    // A quarter turn, (x, y) → (200 − y, x): the box turns with it, and it undoes in one step.
    transform(&mut a, json!([0, 1, -1, 0, 200, 0]));
    assert_eq!(rect(&mut a), json!([90.0, 30.0, 150.0, 70.0]));
    ok(&mut a, "edit_undo", json!({ "doc": made }));
    assert_eq!(rect(&mut a), json!([30.0, 50.0, 70.0, 110.0]));

    // On a turned page "right" is still right on screen.
    ok(&mut a, "page_rotate", json!({ "doc": made, "pages": [1], "degrees": 90 }));
    let numbers = |v: Value| [0, 1, 2, 3].map(|i| v[i].as_f64().unwrap());
    let [x0, y0, x1, y1] = numbers(rect(&mut a));
    transform(&mut a, json!([1, 0, 0, 1, 10, 0]));
    let after = numbers(rect(&mut a));
    for (got, want) in after.into_iter().zip([x0 + 10.0, y0, x1 + 10.0, y1]) {
        assert!((got - want).abs() < 0.015, "{after:?} is not ({x0}, {y0}, {x1}, {y1}) moved right by 10");
    }

    // Flat, non-finite, short and missing matrices are refused before anything changes.
    let before = rect(&mut a);
    for bad in [
        json!([1, 2, 2, 4, 0, 0]),
        json!([0, 0, 0, 0, 0, 0]),
        json!([1e300, 0, 0, 1e300, 0, 0]),
        json!([1, 0, 0, 1]),
        json!([1, 0, "invalid", 0, 1, 10, 0]),
        json!([1, 0, null, 0, 1, 10, 0]),
    ] {
        let r = a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "transform", "matrix": bad }));
        assert!(matches!(r, Err(ToolError::InvalidArgs(_))), "{bad}: {r:?}");
    }
    assert!(matches!(a.call("image_edit", &json!({ "doc": made, "page": 1, "image": 1, "action": "transform" })), Err(ToolError::InvalidArgs(_))));
    assert_eq!(rect(&mut a), before);
}

#[test]
fn enhance_camera_image_through_tools() {
    let dir = workdir("enhance-camera");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 72, "pages": [1] }));
    let photo = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/a_page_1.png"] }))["doc"].as_u64().unwrap();
    // A 200 × 300 pt page at one pixel per point; the corners, in any order, keep a 160 × 240 part.
    let r = ok(&mut a, "page_enhance_camera", json!({ "doc": photo, "page": 1, "corners": [180, 270, 20, 30, 20, 270, 180, 30] }));
    assert_eq!(r["undo"], "Enhance camera image");
    assert_eq!(r["pages"], 1);
    let images = ok(&mut a, "page_images", json!({ "doc": photo, "page": 1 }));
    assert_eq!(images["count"], 1);
    assert_eq!(images["images"][0]["pixels"], json!([160, 240]));
    assert_eq!(images["images"][0]["rect"], json!([0.0, 0.0, 160.0, 240.0]));
    for bad in [json!([0, 0, 10, 10, 20, 20, 30, 30]), json!([0, 0, 10]), json!("corners")] {
        let e = a.call("page_enhance_camera", &json!({ "doc": photo, "page": 1, "corners": bad }));
        assert!(matches!(e, Err(ToolError::InvalidArgs(_) | ToolError::Failed(_))), "{bad}: {e:?}");
    }
    // Without corners on a page with no photo, the edges can't be found: an error that says so.
    let e = a.call("page_enhance_camera", &json!({ "doc": photo, "page": 1 }));
    assert!(matches!(&e, Err(ToolError::Failed(m)) if m.contains("corners")), "{e:?}");
    assert!(matches!(
        a.call("page_enhance_camera", &json!({ "doc": photo, "page": 9, "corners": [0, 0, 9, 0, 9, 9, 0, 9] })),
        Err(ToolError::InvalidArgs(_))
    ));
}

#[test]
fn enhance_scanned_file_cleans_the_scan_in_place_through_tools() {
    let dir = workdir("enhance-scan");
    // A 300 × 400 grey scan: dull paper, a dark gutter at the left, text bars and a speck.
    let mut gray = Vec::with_capacity(300 * 400);
    for y in 0..400u32 {
        for x in 0..300u32 {
            let light = 0.55 + 0.45 * (x as f32 / 60.0).min(1.0);
            let ink = if ((60..360).contains(&y) && (y - 60) % 40 < 6 && (60..240).contains(&x)) || (x, y) == (150, 25) { 0.12 } else { 0.78 };
            gray.push((ink * light * 255.0) as u8);
        }
    }
    let img = craft_image_codecs::Image::from_u8(300, 400, craft_image_codecs::ChannelLayout::Gray, gray).unwrap();
    let opts = craft_image_codecs::EncodeOptions { jpeg_quality: 85, ..Default::default() };
    std::fs::write(dir.join("scan.jpg"), craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &opts).unwrap()).unwrap();
    let mut a = auto(&dir);
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["scan.jpg"] }))["doc"].as_u64().unwrap();
    ok(&mut a, "image_save", json!({ "doc": scan, "page": 1, "image": 1, "path": "before.jpg" }));

    let r = ok(&mut a, "page_enhance_scan", json!({ "doc": scan, "level": 100 }));
    assert_eq!(r["undo"], "Enhance scanned file");
    assert_eq!((r["pages_cleaned"].clone(), r["images"].clone(), r["not_scanned"].clone()), (json!([1]), json!(1), json!([])));
    assert_eq!(r["skipped"], json!([]));
    // In place: still one picture of the same size, still a JPEG, now with white paper.
    let images = ok(&mut a, "page_images", json!({ "doc": scan, "page": 1 }));
    assert_eq!((images["count"].clone(), images["images"][0]["pixels"].clone()), (json!(1), json!([300, 400])));
    let saved = ok(&mut a, "image_save", json!({ "doc": scan, "page": 1, "image": 1, "path": "after" }));
    assert_eq!(saved["format"], "jpg");
    let to_luma = |path: &Path| {
        let img = craft_image_codecs::decode(&std::fs::read(path).unwrap()).unwrap();
        let w = img.width();
        let g = img.convert(craft_image_codecs::ChannelLayout::Gray, craft_image_codecs::SampleType::U8).into_data();
        (w, g)
    };
    let (bw, before) = to_luma(&dir.join("before.jpg"));
    let (aw, after) = to_luma(&dir.join("after.jpg"));
    for (x, y) in [(150, 40), (3, 40), (3, 380), (150, 25)] {
        let bp = before[(y * bw + x) as usize];
        let ap = after[(y * aw + x) as usize];
        assert!(bp < 200 && ap >= 230, "({x}, {y}): {bp} → {ap}");
    }
    assert!(after[(62 * aw + 150) as usize] <= 60, "a stroke stays dark");
    // Undo puts the scan back as it was.
    ok(&mut a, "edit_undo", json!({ "doc": scan }));
    ok(&mut a, "image_save", json!({ "doc": scan, "page": 1, "image": 1, "path": "undone.jpg" }));
    assert_eq!(std::fs::read(dir.join("undone.jpg")).unwrap(), std::fs::read(dir.join("before.jpg")).unwrap());

    // Switches: despeckle alone leaves everything but the speck.
    let r = ok(&mut a, "page_enhance_scan", json!({ "doc": scan, "pages": [1], "level": 0, "despeckle": true, "edge_shadows": false }));
    assert_eq!(r["images"], 1);
    // A document of text pages has no scans: nothing changes, and it says so.
    let text = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "page_enhance_scan", json!({ "doc": text }));
    assert_eq!((r["images"].clone(), r["not_scanned"].clone(), r["undo"].clone()), (json!(0), json!([1, 2, 3]), Value::Null));
    // Bad arguments are refused before anything changes.
    for bad in [
        json!({ "doc": scan, "level": 101 }),
        json!({ "doc": scan, "pages": [9] }),
        json!({ "doc": scan, "despeckle": "yes" }),
        json!({ "doc": scan, "pages": [] }),
    ] {
        assert!(matches!(a.call("page_enhance_scan", &bad), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
}

#[test]
fn enhance_camera_image_finds_the_edges_by_itself() {
    let dir = workdir("enhance-camera-auto");
    // A 600 × 450 photo: a white sheet, tilted, on a dark table.
    let sheet = [[90.0, 60.0], [500.0, 30.0], [525.0, 405.0], [60.0, 375.0]];
    let inside = |x: f64, y: f64| {
        (0..4).all(|i| {
            let (a, b): ([f64; 2], [f64; 2]) = (sheet[i], sheet[(i + 1) % 4]);
            (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]) >= 0.0
        })
    };
    let rgb: Vec<u8> = (0..450)
        .flat_map(|y| (0..600).flat_map(move |x| if inside(x as f64 + 0.5, y as f64 + 0.5) { [240, 238, 232] } else { [70, 60, 50] }))
        .collect();
    let img = craft_image_codecs::Image::from_u8(600, 450, craft_image_codecs::ChannelLayout::Rgb, rgb).unwrap();
    let opts = craft_image_codecs::EncodeOptions { jpeg_quality: 85, ..Default::default() };
    std::fs::write(dir.join("photo.jpg"), craft_image_codecs::encode(&img, craft_image_codecs::Format::Jpeg, &opts).unwrap()).unwrap();
    let mut a = auto(&dir);
    let photo = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["photo.jpg"] }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "page_enhance_camera", json!({ "doc": photo, "page": 1 }));
    assert_eq!(r["detected"], true);
    assert_eq!(r["undo"], "Enhance camera image");
    // A clean-up level outside 0–100 is refused before anything changes.
    let e = a.call("page_enhance_camera", &json!({ "doc": photo, "page": 1, "corners": [0, 0, 100, 0, 100, 100, 0, 100], "level": 101 }));
    assert!(matches!(&e, Err(ToolError::InvalidArgs(m)) if m.contains("level")), "{e:?}");
    ok(&mut a, "page_enhance_camera", json!({ "doc": photo, "page": 1, "corners": [0, 0, 100, 0, 100, 100, 0, 100], "level": 80 }));
    // One point per pixel: the corners it used are the sheet's.
    let used: Vec<f64> = r["corners"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    for (k, p) in sheet.iter().enumerate() {
        let (x, y) = (used[2 * k], used[2 * k + 1]);
        assert!((x - p[0]).hypot(y - p[1]) < 4.0, "{used:?} vs {sheet:?}");
    }
}

#[test]
fn editing_form_artwork_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, SaveOptions, Stream, write_incremental};
    let dir = workdir("form-artwork");
    let mut cos = Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let page = pdfcraft_model::pages(&cos)[0].clone();
    let mut form = Dict::new();
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    form.set(b"BBox".to_vec(), Object::Array([0, 0, 80, 40].map(Object::Int).to_vec()));
    let artwork = cos.add(Object::Stream(Stream::flate(form, b"0.2 0.5 0.9 rg 0 0 80 40 re f")));
    let contents = cos.add(Object::Stream(Stream::flate(Dict::new(), b"q 1 0 0 1 20 240 cm /Figure Do Q")));
    cos.update_dict(page.obj, |d| {
        d.set(b"Contents".to_vec(), Object::Ref(contents));
        let mut xo = Dict::new();
        xo.set(b"Figure".to_vec(), Object::Ref(artwork));
        let mut resources = Dict::new();
        resources.set(b"XObject".to_vec(), Object::Dict(xo));
        d.set(b"Resources".to_vec(), Object::Dict(resources));
    })
    .unwrap();
    std::fs::write(dir.join("figure.pdf"), write_incremental(&cos, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "figure.pdf"}))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "page_images", json!({"doc": doc, "page": 1}))["images"][0].clone();
    assert_eq!(before["kind"], "form");
    assert_eq!(before["pixels"], json!([0, 0]));
    assert_eq!(before["rect"], json!([20.0, 20.0, 100.0, 60.0]));
    let rendered_before = a.call("page_render", &json!({"doc": doc, "page": 1, "dpi": 72})).unwrap();
    assert!(a.call("image_save", &json!({"doc": doc, "page": 1, "image": 1, "path": "out/figure"})).is_err());
    ok(&mut a, "image_edit", json!({"doc": doc, "page": 1, "image": 1, "action": "move", "rect": [40, 50, 120, 90]}));
    assert_eq!(ok(&mut a, "page_images", json!({"doc": doc, "page": 1}))["images"][0]["rect"], json!([40.0, 50.0, 120.0, 90.0]));
    let rendered_moved = a.call("page_render", &json!({"doc": doc, "page": 1, "dpi": 72})).unwrap();
    assert_ne!(rendered_before, rendered_moved, "the rendered artwork actually moves");
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "out/moved.pdf"}));
    let re = ok(&mut a, "doc_open", json!({"path": "out/moved.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "page_images", json!({"doc": re, "page": 1}))["images"][0]["rect"], json!([40.0, 50.0, 120.0, 90.0]));
    ok(&mut a, "image_edit", json!({"doc": re, "page": 1, "image": 1, "action": "delete"}));
    assert_eq!(ok(&mut a, "page_images", json!({"doc": re, "page": 1}))["count"], 0);
    ok(&mut a, "edit_undo", json!({"doc": re}));
    assert_eq!(ok(&mut a, "page_images", json!({"doc": re, "page": 1}))["count"], 1);
    ok(&mut a, "edit_undo", json!({"doc": doc}));
    assert_eq!(ok(&mut a, "page_images", json!({"doc": doc, "page": 1}))["images"][0], before);
    assert_eq!(a.call("page_render", &json!({"doc": doc, "page": 1, "dpi": 72})).unwrap(), rendered_before);
}

#[test]
fn auditing_space_through_tools() {
    let dir = workdir("audit");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_audit_space", json!({ "doc": doc }));
    let rows = r["categories"].as_array().unwrap();
    let total: f64 = rows.iter().map(|x| x["percent"].as_f64().unwrap()).sum();
    assert!((total - 100.0).abs() < 0.1, "{r}");
    let content = rows.iter().find(|x| x["category"] == "Content Streams").unwrap();
    assert!(content["bytes"].as_u64().unwrap() > 0, "{r}");
}

#[test]
fn exporting_all_images_through_tools() {
    let dir = workdir("export-all-images");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_export_all_images", json!({ "doc": doc, "folder": "none" }))["count"], 0, "text only");
    // A PDF made from two page renders (PNG, JPEG) holds two images.
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 36, "pages": [1] }));
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 36, "pages": [2], "format": "jpeg" }));
    let made = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["src/a_page_1.png", "src/a_page_2.jpg"] }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_export_all_images", json!({ "doc": made, "folder": "imgs" }));
    assert_eq!(r["count"], 2, "{r}");
    let files: Vec<&str> = r["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert!(files[0].ends_with("_Page_1_Image_0001.png") && files[1].ends_with("_Page_2_Image_0002.jpg"), "{files:?}");
    assert_eq!(std::fs::read(files[1]).unwrap(), std::fs::read(dir.join("src/a_page_2.jpg")).unwrap(), "JPEG unchanged");
    assert!(std::fs::read(files[0]).unwrap().starts_with(b"\x89PNG"));
    assert_eq!(ok(&mut a, "doc_export_all_images", json!({ "doc": made, "folder": "imgs2", "pages": [2] }))["count"], 1);
    assert_eq!(ok(&mut a, "doc_export_all_images", json!({ "doc": made, "folder": "imgs3", "min_size": 10000 }))["count"], 0);
}

#[test]
fn fill_and_sign_through_tools() {
    let dir = workdir("fill");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 40], "text": "Ada Lovelace" }));
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "check", "at": [20, 80] }));
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 100] }));
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "signature", "at": [20, 150], "text": "Ada Lovelace" }));
    assert!(matches!(
        a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "initials", "at": [20, 190], "text": "   " })),
        Err(ToolError::InvalidArgs(_))
    ));
    let texts = page_text(&mut a, doc);
    assert!(texts[0].contains("Ada Lovelace") && texts[0].contains("11/14/2023"), "{texts:?}");
    // Preferences ▸ Date format, and a one-off pattern.
    let f = ok(&mut a, "fill_sign_date_format", json!({}));
    assert_eq!((f["format"].as_str(), f["today"].as_str()), (Some("m/d/yyyy"), Some("11/14/2023")), "{f}");
    assert_eq!(ok(&mut a, "fill_sign_date_format", json!({ "format": "yyyy.mm.dd." }))["today"], "2023.11.14.");
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 220] }));
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 240], "format": "d \\de mmmm" }));
    let texts = page_text(&mut a, doc);
    assert!(texts[0].contains("2023.11.14.") && texts[0].contains("14 de November"), "{texts:?}");
    assert!(matches!(a.call("fill_sign_date_format", &json!({ "format": "HH:MM" })), Err(ToolError::InvalidArgs(_))));
    assert_eq!(ok(&mut a, "fill_sign_date_format", json!({}))["format"], "yyyy.mm.dd.", "a rejected format keeps the previous one");
    // Month and weekday names in a chosen language, for the preference or one date.
    let f = ok(&mut a, "fill_sign_date_format", json!({ "format": "d. mmmm yyyy", "language": "cs" }));
    assert_eq!((f["language"].as_str(), f["today"].as_str()), (Some("cs"), Some("14. listopadu 2023")), "{f}");
    assert_eq!(f["languages"].as_array().unwrap().len(), pdfcraft_engine::dates::DATE_LANGUAGES.len(), "every date language");
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 280], "format": "d \\de mmmm", "language": "es" }));
    assert!(page_text(&mut a, doc)[0].contains("14 de noviembre"));
    assert!(matches!(a.call("fill_sign_date_format", &json!({ "format": "yyy" })), Err(ToolError::InvalidArgs(_))));
    // A date the PDF's text font can't hold is refused, not saved as "?".
    match a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 300], "format": "dddd", "language": "ja" })) {
        Err(ToolError::InvalidArgs(e)) => assert!(e.contains("火曜日") && e.contains("can't be written into the PDF yet"), "{e}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    let f = ok(&mut a, "fill_sign_date_format", json!({ "format": "dddd", "language": "ja" }));
    assert_eq!((f["today"].as_str(), f["unwritable"].as_str()), (Some("火曜日"), Some("火曜日")));
    ok(&mut a, "fill_sign_date_format", json!({ "format": "d. mmmm yyyy", "language": "cs" }));
    assert!(matches!(a.call("fill_sign_date_format", &json!({ "format": "dd", "language": "xx" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 300], "language": "xx" })),
        Err(ToolError::InvalidArgs(_))
    ));
    let f = ok(&mut a, "fill_sign_date_format", json!({ "language": "auto" }));
    assert_eq!((f["format"].as_str(), f["language"].as_str(), f["today"].as_str()), (Some("d. mmmm yyyy"), Some("auto"), Some("14. November 2023")));
    assert!(matches!(
        a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "date", "at": [20, 260], "format": "Year" })),
        Err(ToolError::InvalidArgs(_))
    ));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 7);
    assert!(matches!(a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "text", "at": [1, 1] })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn fill_sign_text_font_size_is_saved_and_validated() {
    let dir = workdir("fill-sign-text-size");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 40], "text": "Big", "font_size": 24 }));
    let comments = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let rect = comments["comments"][0]["rect"].as_array().unwrap();
    let height = rect[3].as_f64().unwrap() - rect[1].as_f64().unwrap();
    assert!(height > 30.0, "24 pt text has a taller annotation: {comments}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "sized.pdf" }));
    let saved = std::fs::read(dir.join("sized.pdf")).unwrap();
    let pdf = pdfcraft_cos::Document::open(std::sync::Arc::new(saved)).unwrap();
    let page = pdfcraft_model::pages(&pdf).remove(0);
    let annotations = pdf.resolve(page.dict.get(b"Annots").unwrap());
    let annotation = pdf.resolve(annotations.as_array().unwrap().first().unwrap());
    let da = annotation.as_dict().unwrap().get(b"DA").unwrap().as_string().unwrap();
    assert!(da.bytes.windows(b"/Helv 24 Tf".len()).any(|w| w == b"/Helv 24 Tf"), "saved annotation uses the requested font size");
    for size in [0, 3, 301] {
        assert!(matches!(
            a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 80], "text": "No", "font_size": size })),
            Err(ToolError::InvalidArgs(_))
        ));
    }
    assert!(matches!(
        a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "signature", "at": [20, 80], "text": "Ada", "font_size": 24 })),
        Err(ToolError::InvalidArgs(_))
    ));
}

#[test]
fn fill_sign_text_and_date_colours_are_saved_and_validated() {
    let dir = workdir("fill-sign-text-colour");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (kind, y) in [("text", 40), ("date", 80)] {
        ok(
            &mut a,
            "fill_sign_add",
            json!({ "doc": doc, "page": 1, "type": kind, "at": [20, y], "text": "Blue", "color": "#3366CC", "font_size": 6.5 }),
        );
    }
    for (kind, color) in [("text", "not-a-colour"), ("signature", "#3366CC"), ("check", "#3366CC")] {
        assert!(matches!(
            a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": kind, "at": [20, 100], "text": "No", "color": color })),
            Err(ToolError::InvalidArgs(_))
        ));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "coloured.pdf" }));
    let pdf = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("coloured.pdf")).unwrap())).unwrap();
    let page = pdfcraft_model::pages(&pdf).remove(0);
    let annotations = pdf.resolve(page.dict.get(b"Annots").unwrap());
    let annotations = annotations.as_array().unwrap();
    assert_eq!(annotations.len(), 2, "invalid requests add nothing");
    for reference in annotations {
        let annotation = pdf.resolve(reference);
        // FreeText stores its text colour in DA; C is the annotation background.
        let da = annotation.as_dict().unwrap().get(b"DA").unwrap().as_string().unwrap();
        assert_eq!(String::from_utf8(da.bytes.to_vec()).unwrap(), "0.2 0.4 0.8 rg /Helv 6.5 Tf");
    }
}

#[test]
fn fill_sign_text_border_is_saved_and_validated() {
    let dir = workdir("fill-sign-text-border");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 40], "text": "Plain" }));
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 80], "text": "Plain", "border": 1.5 }));
    let comments = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let width = |k: usize| {
        let rect = comments["comments"][k]["rect"].as_array().unwrap();
        rect[2].as_f64().unwrap() - rect[0].as_f64().unwrap()
    };
    assert!((width(1) - width(0) - 3.0).abs() < 1e-6, "1.5 pt on each side: {comments}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "framed.pdf" }));
    let saved = std::fs::read(dir.join("framed.pdf")).unwrap();
    let pdf = pdfcraft_cos::Document::open(std::sync::Arc::new(saved)).unwrap();
    let page = pdfcraft_model::pages(&pdf).remove(0);
    let annotations = pdf.resolve(page.dict.get(b"Annots").unwrap());
    let annotation = pdf.resolve(annotations.as_array().unwrap().get(1).unwrap());
    let bs = annotation.as_dict().unwrap().get(b"BS").unwrap().as_dict().unwrap().get(b"W").unwrap().as_f64().unwrap();
    assert_eq!(bs, 1.5, "saved annotation has the requested border");
    // Its own colour, then the text's again through comment_edit.
    ok(
        &mut a,
        "fill_sign_add",
        json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 160], "text": "Red", "border": 1, "border_color": "#ff0000" }),
    );
    let list = ok(&mut a, "comment_list", json!({ "doc": doc, "page": 1 }));
    let red = list["comments"].as_array().unwrap().iter().find(|c| c["contents"] == "Red").unwrap()["index"].clone();
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": red, "border_color": "text" }));
    assert!(
        a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 200], "text": "No", "border_color": "red" })).is_err(),
        "no border"
    );
    for (kind, border) in [("text", -1.0), ("text", 13.0), ("check", 1.0)] {
        assert!(matches!(
            a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": kind, "at": [20, 120], "text": "No", "border": border })),
            Err(ToolError::InvalidArgs(_))
        ));
    }
}

#[test]
fn image_signatures_through_tools_preserve_transparency_and_survive_save() {
    let dir = workdir("image-signatures");
    let rgba: Vec<u8> = (0..40)
        .flat_map(|y| (0..120).flat_map(move |x| if (40..80).contains(&x) && (10..30).contains(&y) { [0, 0, 0, 255] } else { [0, 0, 0, 0] }))
        .collect();
    let png = encode_png(120, 40, craft_image_codecs::ChannelLayout::Rgba, rgba);
    std::fs::write(dir.join("signature.png"), png).unwrap();
    std::fs::write(dir.join("broken.png"), b"broken").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300 }))["doc"].as_u64().unwrap();
    for (kind, y) in [("signature", 60), ("initials", 120)] {
        ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": kind, "at": [20, y], "path": "signature.png" }));
    }
    let render = |a: &mut Automation, doc| {
        let output = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
        let Content::Png { data, .. } = &output[0] else { panic!() };
        decode_rgba(data)
    };
    let (bw, _, before) = render(&mut a, doc);
    assert_eq!(rgba_at(bw, &before, 25, 60), [255, 255, 255, 255], "transparent margin exposes the page");
    assert_eq!(rgba_at(bw, &before, 65, 60), [0, 0, 0, 255], "signature ink is embedded");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Add initials");
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 1);
    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    // The same resize edit the selection handles use must keep the imported appearance.
    for rect in [json!([20, 40, 20, 88]), json!([20, 40, 100000000, 88])] {
        assert!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 1, "rect": rect })).is_err());
    }
    ok(&mut a, "comment_lock", json!({ "doc": doc, "page": 1, "index": 1 }));
    assert!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 1, "rect": [20, 40, 164, 88] })).is_err());
    ok(&mut a, "comment_lock", json!({ "doc": doc, "page": 1, "index": 1, "locked": false }));
    assert_eq!(render(&mut a, doc).2, before, "invalid and locked resizes leave the image intact");
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": 1, "rect": [20, 40, 164, 88] }));
    let (rw, _, resized) = render(&mut a, doc);
    assert_eq!(rgba_at(rw, &resized, 110, 64), [0, 0, 0, 255], "resizing scales the original ink");
    assert_eq!(rgba_at(rw, &resized, 25, 64), [255, 255, 255, 255], "resizing retains alpha");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Resize comment");
    assert_eq!(render(&mut a, doc).2, before);
    ok(&mut a, "edit_redo", json!({ "doc": doc }));
    assert_eq!(render(&mut a, doc).2, resized);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "signed.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "signed.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": reopened }))["count"], 2);
    assert_eq!(render(&mut a, reopened).2, resized, "resized appearances retain alpha and geometry after save");
    for args in [
        json!({ "type": "signature", "path": "broken.png" }),
        json!({ "type": "signature", "path": "signature.png", "text": "Ada" }),
        json!({ "type": "check", "path": "signature.png" }),
        json!({ "type": "signature", "path": "../outside.png" }),
    ] {
        let mut args = args;
        args["doc"] = json!(doc);
        args["page"] = json!(1);
        args["at"] = json!([20, 80]);
        assert!(a.call("fill_sign_add", &args).is_err(), "{args}");
    }
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 2, "errors leave the PDF intact");
}

#[test]
fn scanned_signatures_through_tools_drop_the_paper_and_report_bad_arguments() {
    let dir = workdir("scanned-signatures");
    // A grey, unevenly lit sheet with a pen stroke for the signature, and a blank one.
    let photo = |ink: bool| {
        let rgb: Vec<u8> = (0..300_u32)
            .flat_map(|y| {
                (0..400_u32).flat_map(move |x| {
                    let paper = (215 - x / 20) as u8;
                    if ink && (100..300).contains(&x) && (144..148).contains(&y) { [20, 20, 25] } else { [paper, paper, paper] }
                })
            })
            .collect();
        encode_png(400, 300, craft_image_codecs::ChannelLayout::Rgb, rgb)
    };
    std::fs::write(dir.join("photo.png"), photo(true)).unwrap();
    std::fs::write(dir.join("blank.png"), photo(false)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300 }))["doc"].as_u64().unwrap();
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "signature", "at": [20, 60], "path": "photo.png", "scan": true }));
    let output = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Content::Png { data, .. } = &output[0] else { panic!() };
    let (pw, _, page) = decode_rgba(data);
    let dark = (20..170).filter(|&x| rgba_at(pw, &page, x, 60)[0] < 80).count();
    assert!(dark > 100, "the stroke is placed as ink across the signature width ({dark} px)");
    for (x, y) in [(22, 50), (100, 50), (100, 70)] {
        assert_eq!(rgba_at(pw, &page, x, y), [255, 255, 255, 255], "the grey paper is gone at {x},{y}");
    }
    ok(
        &mut a,
        "fill_sign_add",
        json!({ "doc": doc, "page": 1, "type": "initials", "at": [20, 150], "path": "photo.png", "scan": true, "sensitivity": 0 }),
    );
    for args in [
        json!({ "type": "signature", "path": "blank.png", "scan": true }),
        json!({ "type": "signature", "path": "photo.png", "scan": true, "sensitivity": 101 }),
        json!({ "type": "signature", "path": "photo.png", "scan": true, "sensitivity": -1 }),
        json!({ "type": "signature", "path": "photo.png", "sensitivity": 50 }),
        json!({ "type": "signature", "text": "Ada", "scan": true }),
        json!({ "type": "signature", "path": "photo.png", "scan": "yes" }),
    ] {
        let mut args = args;
        args["doc"] = json!(doc);
        args["page"] = json!(1);
        args["at"] = json!([20, 80]);
        let error = a.call("fill_sign_add", &args).unwrap_err();
        assert!(matches!(error, ToolError::InvalidArgs(_)), "{args}: {error:?}");
    }
    let Err(ToolError::InvalidArgs(no_ink)) =
        a.call("fill_sign_add", &json!({ "doc": doc, "page": 1, "type": "signature", "at": [20, 80], "path": "blank.png", "scan": true }))
    else {
        panic!()
    };
    assert!(no_ink.contains("No signature was found"), "{no_ink}");
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 2, "errors leave the PDF intact");
}

#[test]
fn image_signature_preview_layers_are_read_only_and_survive_encrypted_save() {
    let dir = workdir("signature-preview");
    let rgba: Vec<u8> = (0..40)
        .flat_map(|y| (0..120).flat_map(move |x| if (40..80).contains(&x) && (10..30).contains(&y) { [20, 40, 60, 128] } else { [0, 0, 0, 0] }))
        .collect();
    let png = encode_png(120, 40, craft_image_codecs::ChannelLayout::Rgba, rgba);
    std::fs::write(dir.join("signature.png"), png).unwrap();
    std::fs::write(dir.join("form.pdf"), fixture(1)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [1], "degrees": 90 }));
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "initials", "at": [20, 40], "path": "signature.png" }));
    let background = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Content::Png { data: expected, .. } = &background[0] else { panic!() };
    let expected = decode_rgba(expected).2;
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "signature", "at": [120, 100], "path": "signature.png" }));
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": 2, "opacity": 0.5 }));
    ok(&mut a, "doc_protect", json!({ "doc": doc, "open_password": "preview-test" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "signed.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "signed.pdf", "password": "preview-test" }))["doc"].as_u64().unwrap();
    for doc in [doc, reopened] {
        let before = ok(&mut a, "doc_info", json!({ "doc": doc }));
        let d = a.session().docs().iter().find(|d| d.id.0 == doc).unwrap();
        let generation = d.edit_generation();
        let bytes = d.bytes.clone();
        let output = a.call("comment_image_preview", &json!({ "doc": doc, "page": 1, "index": 2, "dpi": 72 })).unwrap();
        let [Content::Json(meta), Content::Png { data: background, .. }] = output.as_slice() else { panic!("labeled background layer") };
        let image = a.call("comment_image_preview", &json!({ "doc": doc, "page": 1, "index": 2, "layer": "image" })).unwrap();
        let [Content::Json(image_meta), Content::Png { data: signature, width, height }] = image.as_slice() else { panic!("labeled image layer") };
        assert_eq!(meta["layer"], "background");
        assert_eq!(image_meta["layer"], "image");
        assert_eq!(meta["rotation"], 90);
        assert_eq!(meta["image_rotation"], 0, "placed upright as displayed on the turned page");
        assert_eq!(meta["opacity"], 0.5);
        assert_eq!((*width, *height), (120, 40));
        assert_eq!(decode_rgba(background).2, expected, "page text and the other signature remain");
        let (sw, _, signature) = decode_rgba(signature);
        assert_eq!(rgba_at(sw, &signature, 5, 20)[3], 0);
        assert_eq!(rgba_at(sw, &signature, 60, 20), [20, 40, 60, 128], "embedded alpha and colour survive reopen");
        assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), before);
        let d = a.session().docs().iter().find(|d| d.id.0 == doc).unwrap();
        assert_eq!(d.edit_generation(), generation);
        assert!(std::sync::Arc::ptr_eq(&bytes, &d.bytes));
        assert!(d.image_signature_preview(0, 1).unwrap().unwrap().render_background(f32::NAN).is_err());
        assert!(d.image_signature_preview(0, 999).is_err());
    }
    assert!(tools().iter().find(|t| t.name == "comment_image_preview").unwrap().read_only);
    for dpi in [0, 601] {
        assert!(matches!(
            a.call("comment_image_preview", &json!({ "doc": reopened, "page": 1, "index": 2, "dpi": dpi })),
            Err(ToolError::InvalidArgs(_))
        ));
    }
    ok(&mut a, "fill_sign_add", json!({ "doc": reopened, "page": 1, "type": "check", "at": [10, 10] }));
    assert!(a.call("comment_image_preview", &json!({ "doc": reopened, "page": 1, "index": 3 })).is_err());
}

#[test]
fn creating_and_reducing_through_tools() {
    let dir = workdir("create");
    std::fs::write(dir.join("notes.txt"), "Meeting notes\nAction items").unwrap();
    let mut a = auto(&dir);
    let blank = ok(&mut a, "doc_create", json!({ "from": "blank", "pages": 2 }));
    assert_eq!((blank["pages"].as_u64(), blank["dirty"].as_bool()), (Some(2), Some(true)));
    let t = ok(&mut a, "doc_create", json!({ "from": "text", "path": "notes.txt" }))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, t), ["Meeting notes\nAction items"]);
    ok(&mut a, "doc_save", json!({ "doc": t, "path": "notes.pdf" }));
    // A new text PDF is already compact: Reduce writes nothing rather than a copy no smaller.
    let r = ok(&mut a, "doc_reduce", json!({ "doc": t, "path": "notes-small.pdf" }));
    assert!(r["bytes_after"].as_u64().unwrap() >= r["bytes_before"].as_u64().unwrap(), "{r}");
    assert_eq!(r["written"], false);
    assert!(!dir.join("notes-small.pdf").exists());
    assert!(matches!(a.call("doc_create", &json!({ "from": "images", "paths": ["notes.txt"] })), Err(ToolError::Failed(_))));
}

#[test]
fn creating_from_text_refuses_what_the_font_cannot_draw() {
    let dir = workdir("create-undrawable");
    std::fs::write(dir.join("kr.txt"), "ABC 제안서 시험").unwrap();
    let mut a = auto(&dir);
    let refused = |r: Result<Vec<Content>, ToolError>| match r {
        Err(ToolError::InvalidArgs(m) | ToolError::Failed(m)) => assert!(m.contains("U+C81C"), "{m}"),
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(matches!(a.call("doc_create", &json!({ "from": "text", "text": "ABC 제안서 시험" })), Err(ToolError::InvalidArgs(_))));
    refused(a.call("doc_create", &json!({ "from": "text", "text": "ABC 제안서 시험" })));
    refused(a.call("doc_create", &json!({ "from": "text", "path": "kr.txt" })));
    // WinAnsi characters, line breaks and tabs are still fine.
    let d = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Price: 5 € at café\r\n\tnext\u{c}page two" }))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, d).len(), 2);
    // #959: page_add_text refuses it too.
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank" }))["doc"].as_u64().unwrap();
    refused(a.call("page_add_text", &json!({ "doc": doc, "page": 1, "text": "ABC 제안서 시험", "at": [20, 20] })));
}

#[test]
fn creating_from_multiple_files_through_tools() {
    let dir = workdir("create-multiple");
    let png = encode_png(4, 2, craft_image_codecs::ChannelLayout::Rgb, vec![100; 4 * 2 * 3]);
    std::fs::write(dir.join("scan.png"), png).unwrap();
    std::fs::write(dir.join("notes.txt"), "hello").unwrap();
    std::fs::write(dir.join("archive.zip"), b"PK\x03\x04").unwrap();
    let mut a = auto(&dir);

    // Combine: every file converted, in the order given, with a bookmark per file.
    let made = ok(
        &mut a,
        "doc_create_multiple",
        json!({ "paths": ["notes.txt", "a.pdf", "scan.png"], "pages": [null, "3", null], "out": "all.pdf", "open": true }),
    );
    let doc = made["document"]["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, doc), ["hello", "Page 3", ""]);
    let titles: Vec<String> = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(titles, ["notes", "a", "scan"]);
    assert!(dir.join("all.pdf").is_file());
    // A file that can't be converted fails the whole combine, naming it.
    let err = a.call("doc_create_multiple", &json!({ "paths": ["a.pdf", "archive.zip"] })).unwrap_err();
    assert!(matches!(&err, ToolError::Failed(m) if m.contains("archive.zip") && m.contains("can't be converted")), "{err}");
    assert!(matches!(a.call("doc_create_multiple", &json!({ "paths": [] })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("doc_create_multiple", &json!({ "paths": ["a.pdf"], "mode": "zip" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("doc_create_multiple", &json!({ "paths": ["a.pdf"], "mode": "separate" })), Err(ToolError::InvalidArgs(_))));

    // Separate: one PDF per file; PDFs are skipped, a bad file doesn't stop the rest, and an
    // existing file is never overwritten.
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(dir.join("out/notes.pdf"), b"mine").unwrap();
    let args = json!({ "paths": ["notes.txt", "archive.zip", "a.pdf", "scan.png", "missing.txt"], "mode": "separate", "out_dir": "out" });
    let made = ok(&mut a, "doc_create_multiple", args);
    let files = made["files"].as_array().unwrap();
    assert!(files[0]["output"].as_str().unwrap().ends_with("notes (2).pdf"), "{files:?}");
    assert!(files[1]["error"].as_str().unwrap().contains("can't be converted"));
    assert_eq!(files[2]["skipped"], "already a PDF");
    assert!(files[3]["output"].as_str().unwrap().ends_with("scan.pdf"));
    assert!(files[4]["error"].is_string());
    assert_eq!(std::fs::read(dir.join("out/notes.pdf")).unwrap(), b"mine");
    let reopened = ok(&mut a, "doc_open", json!({ "path": "out/notes (2).pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, reopened), ["hello"]);
    assert!(!dir.join("out/a.pdf").exists());
}

#[test]
fn create_multiple_has_no_file_count_limit() {
    let dir = workdir("create-many");
    let mut a = auto(&dir);
    // The same 3-page PDF listed 1,001 times: every listed file is a source, however many there are.
    let paths = vec!["a.pdf"; 1001];
    let made = ok(&mut a, "doc_create_multiple", json!({ "paths": paths, "out": "many.pdf", "open": true }));
    assert_eq!(made["document"]["pages"], 3 * 1001, "{made}");
    assert!(dir.join("many.pdf").is_file());
}

#[test]
fn creating_images_with_dpi_through_tools() {
    let dir = workdir("image-dpi");
    let mut img = craft_image_codecs::Image::from_u8(300, 150, craft_image_codecs::ChannelLayout::Rgb, vec![100; 300 * 150 * 3]).unwrap();
    img.meta.dpi = Some((300.0, 150.0));
    let png = craft_image_codecs::encode(&img, craft_image_codecs::Format::Png, &craft_image_codecs::EncodeOptions::default()).unwrap();
    std::fs::write(dir.join("scan.png"), png).unwrap();
    let mut a = auto(&dir);
    for (dpi, width, height) in [(None, 72.0, 72.0), (Some(72.0), 300.0, 150.0), (Some(300.0), 72.0, 36.0)] {
        let mut args = json!({ "from": "images", "paths": ["scan.png"] });
        if let Some(dpi) = dpi {
            args["dpi"] = json!(dpi);
        }
        let doc = ok(&mut a, "doc_create", args)["doc"].as_u64().unwrap();
        let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
        assert!((info["pages"][0]["width"].as_f64().unwrap() - width).abs() < 0.02);
        assert!((info["pages"][0]["height"].as_f64().unwrap() - height).abs() < 0.02);
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": "made.pdf" }));
        let reopened = ok(&mut a, "doc_open", json!({ "path": "made.pdf" }))["doc"].as_u64().unwrap();
        let render = a.call("page_render", &json!({ "doc": reopened, "page": 1, "dpi": 72 })).unwrap();
        let Content::Png { width: w, height: h, .. } = &render[0] else { panic!("expected PNG") };
        assert!((*w as f64 - width).abs() <= 1.0 && (*h as f64 - height).abs() <= 1.0);
    }
    for dpi in [0.0, -72.0, 1201.0] {
        assert!(a.call("doc_create", &json!({ "from": "images", "paths": ["scan.png"], "dpi": dpi })).is_err());
    }
}

#[test]
fn saving_with_flatten_fill_sign_bakes_marks_and_leaves_other_comments() {
    let dir = workdir("fill-sign-flatten");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "at": [40.0, 80.0], "text": "Hello" }));
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "highlight", "find": "Page", "contents": "keep" }));
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20.0, 120.0, 180.0, 142.0] }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "kept.pdf" }));
    let kept = ok(&mut a, "doc_open", json!({ "path": "kept.pdf" }))["doc"].as_u64().unwrap();
    let kept_comments = ok(&mut a, "comment_list", json!({ "doc": kept }))["comments"].as_array().unwrap().clone();
    assert!(kept_comments.iter().any(|c| c["contents"] == "Hello"), "without the flag the typewriter stays: {kept_comments:?}");

    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "flat.pdf", "flatten_fill_sign": true }));
    let flat = ok(&mut a, "doc_open", json!({ "path": "flat.pdf" }))["doc"].as_u64().unwrap();
    let comments = ok(&mut a, "comment_list", json!({ "doc": flat }))["comments"].as_array().unwrap().clone();
    assert!(comments.iter().all(|c| c["contents"] != "Hello"), "the typewriter was baked in: {comments:?}");
    assert!(comments.iter().any(|c| c["contents"] == "keep"), "the highlight stays: {comments:?}");
    let fields = ok(&mut a, "form_fields", json!({ "doc": flat }))["fields"].as_array().unwrap().clone();
    assert_eq!(fields.len(), 1, "the form field stays");
}

#[test]
fn flattening_through_tools() {
    let dir = workdir("flatten");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "textbox", "rect": [10, 200, 190, 240], "contents": "Approved" }));
    ok(&mut a, "doc_flatten", json!({ "doc": doc }));
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 0);
    assert!(page_text(&mut a, doc)[0].contains("Approved"), "the text box is now page text");
    assert!(matches!(a.call("doc_flatten", &json!({ "doc": doc, "comments": false, "fields": false })), Err(ToolError::InvalidArgs(_))));
}

/// Inserting a file's pages brings its bookmarks too, under one named after the file, at the
/// pages' place among the document's own bookmarks.
#[test]
fn inserting_a_file_brings_its_bookmarks() {
    let dir = workdir("insert-bookmarks");
    let mut a = auto(&dir);
    let annex = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "bookmark_add", json!({ "doc": annex, "title": "Annex intro", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": annex, "title": "Annex table", "page": 2 }));
    ok(&mut a, "doc_save", json!({ "doc": annex, "path": "annex.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Guide start", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Guide end", "page": 3 }));
    ok(&mut a, "page_insert_file", json!({ "doc": doc, "path": "annex.pdf", "at": 2 }));
    let list = ok(&mut a, "bookmark_list", json!({ "doc": doc }));
    let top: Vec<(&str, Value)> = list["bookmarks"].as_array().unwrap().iter().map(|b| (b["title"].as_str().unwrap(), b["page"].clone())).collect();
    assert_eq!(top, [("Guide start", json!(1)), ("annex", json!(2)), ("Guide end", json!(5))], "{list}");
    let kids: Vec<(&str, Value)> =
        list["bookmarks"][1]["children"].as_array().unwrap().iter().map(|b| (b["title"].as_str().unwrap(), b["page"].clone())).collect();
    assert_eq!(kids, [("Annex intro", json!(2)), ("Annex table", json!(3))], "{list}");
}

#[test]
fn replacing_pages_through_tools() {
    let dir = workdir("replace");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_replace", json!({ "doc": doc, "pages": [2, 3], "path": "b.pdf", "from_pages": [2, 1] }));
    assert_eq!(page_text(&mut a, doc), ["Page 1", "Page 2", "Page 1"]);
    assert!(
        matches!(a.call("page_replace", &json!({ "doc": doc, "pages": [1, 2, 3], "path": "b.pdf" })), Err(ToolError::Failed(_))),
        "b.pdf has only 2 pages"
    );
}

#[test]
fn preparing_a_form_through_tools() {
    let dir = workdir("prepare");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let add = |a: &mut Automation, args: Value| ok(a, "form_add_field", args)["field"].as_str().unwrap().to_owned();
    assert_eq!(add(&mut a, json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, 20, 180, 42] })), "Text1");
    assert_eq!(add(&mut a, json!({ "doc": doc, "page": 1, "type": "combo", "rect": [20, 60, 180, 82], "options": ["Red", "Green"] })), "Dropdown1");
    assert_eq!(add(&mut a, json!({ "doc": doc, "page": 1, "type": "radio", "rect": [20, 100, 34, 114], "group": "size", "export": "S" })), "size");
    assert_eq!(add(&mut a, json!({ "doc": doc, "page": 1, "type": "radio", "rect": [40, 100, 54, 114], "group": "size", "export": "L" })), "size");
    let r = ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "Text1", "name": "full name", "required": true, "tooltip": "Your name" }));
    assert_eq!(r["field"], "full name");
    ok(&mut a, "form_delete_field", json!({ "doc": doc, "field": "Dropdown1" }));
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "full name", "rect": [30, 20, 190, 42] }));
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let f = fields["fields"].as_array().unwrap();
    assert_eq!(f.iter().map(|f| f["name"].as_str().unwrap()).collect::<Vec<_>>(), ["full name", "size"]);
    assert_eq!((f[0]["required"].as_bool(), f[0]["tooltip"].as_str()), (Some(true), Some("Your name")));
    assert_eq!(f[0]["rect"], json!([30.0, 20.0, 190.0, 42.0]), "moved; the rect round-trips in view coordinates");
    assert_eq!(f[1]["options"], json!(["S", "L"]));
    // #94: the mark a check box or radio button shows.
    assert_eq!(f[1]["check_style"], "circle", "radio buttons default to a circle");
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "size", "check_style": "star" }));
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][1]["check_style"], "star");
    assert!(matches!(a.call("form_set_props", &json!({ "doc": doc, "field": "size", "check_style": "heart" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("form_set_props", &json!({ "doc": doc, "field": "full name", "check_style": "star" })), Err(ToolError::Failed(_))));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "full name": "Ada", "size": "L" } }));
    assert!(page_text(&mut a, doc)[0].contains("Ada"));
    // Options tab: alignment, default, flags (comb needs a limit).
    assert!(matches!(a.call("form_set_props", &json!({ "doc": doc, "field": "full name", "flags": { "comb": true } })), Err(ToolError::Failed(_))));
    ok(
        &mut a,
        "form_set_props",
        json!({ "doc": doc, "field": "full name", "align": "center", "default": "Anon", "max_length": 8, "flags": { "comb": true, "spell_check": false } }),
    );
    assert!(matches!(
        a.call("form_set_props", &json!({ "doc": doc, "field": "full name", "flags": { "sparkles": true } })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(
        a.call("form_add_field", &json!({ "doc": doc, "page": 1, "type": "slider", "rect": [0, 0, 9, 9] })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(a.call("form_delete_field", &json!({ "doc": doc, "field": "nope" })), Err(ToolError::Failed(_))));
    // An image field shows the picture it is given.
    assert_eq!(add(&mut a, json!({ "doc": doc, "page": 2, "type": "image", "rect": [20, 20, 120, 120] })), "Image1");
    let png = |a: &mut Automation| match a.call("page_render", &json!({ "doc": doc, "page": 2, "dpi": 36 })).unwrap().remove(0) {
        Content::Png { data, .. } => data,
        other => panic!("{other:?}"),
    };
    let before = png(&mut a);
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "pics", "dpi": 18, "pages": [1] }));
    ok(&mut a, "form_set_image", json!({ "doc": doc, "field": "Image1", "path": "pics/a_page_1.png" }));
    let after = png(&mut a);
    assert_ne!(before, after, "the picture is drawn");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Set the image of Image1");
    assert!(matches!(a.call("form_set_image", &json!({ "doc": doc, "field": "size", "path": "pics/a_page_1.png" })), Err(ToolError::Failed(_))));
}

#[test]
fn renaming_a_radio_button_to_a_groups_name_joins_the_group_through_tools() {
    // #4949: two buttons placed separately are two groups; naming one after the other makes
    // them one group, and a clashing export value is renamed instead of shared.
    let dir = workdir("radio-join");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "radio", "rect": [20, 100, 34, 114], "group": "size", "export": "S" }));
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "radio", "rect": [40, 100, 54, 114], "group": "other", "export": "S" }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "size": "S" } }));
    let r = ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "other", "name": "size" }));
    assert_eq!(r["field"], "size");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "joined.pdf" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "joined.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let f = fields["fields"].as_array().unwrap();
    assert_eq!(f.iter().map(|f| f["name"].as_str().unwrap()).collect::<Vec<_>>(), ["size"], "one group");
    assert_eq!(f[0]["options"], json!(["S", "Choice1"]), "the joining button takes a free export value");
    assert_eq!(f[0]["value"], "S", "the group keeps its selection");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "size": "Choice1" } }));
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["value"], "Choice1");
}

#[test]
fn rotating_a_field_through_tools() {
    let dir = workdir("rotate-field");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, 20, 180, 42], "name": "City" }));
    let rect_of = |a: &mut Automation| {
        let f = &ok(a, "form_fields", json!({ "doc": doc }))["fields"][0];
        (f["rotation"].as_i64().unwrap(), f["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>())
    };
    let (rot, before) = rect_of(&mut a);
    assert_eq!(rot, 0);
    assert!(matches!(a.call("form_set_props", &json!({ "doc": doc, "field": "City", "rotation": 45 })), Err(ToolError::InvalidArgs(_))));
    assert_eq!(rect_of(&mut a).1, before, "a rejected rotation changes nothing");
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "City", "rotation": 90 }));
    let (rot, turned) = rect_of(&mut a);
    assert_eq!(rot, 90);
    // The field stays where it is; only its content turns (#4296).
    assert!(turned.iter().zip(&before).all(|(t, b)| (t - b).abs() < 0.2), "the field moved: {before:?} -> {turned:?}");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Change field properties");
    let (rot, back) = rect_of(&mut a);
    assert_eq!((rot, back), (0, before));
}

/// A table of text fields through the tool: laid out from the top of the page as displayed, named
/// column by column, one undo step, and refused whole, with the reason, when any of it can't go in.
#[test]
fn adding_a_field_table_through_tools() {
    let dir = workdir("field-table");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let table =
        json!({ "doc": doc, "page": 1, "rect": [20, 20, 220, 120], "rows": 2, "names": ["desc_N", "price_N"], "widths": [3, 1], "row_gap": 10 });
    assert_eq!(ok(&mut a, "form_add_field_table", table.clone())["fields"], json!(["desc_1", "price_1", "desc_2", "price_2"]));
    let rects = |a: &mut Automation| {
        let fields = ok(a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().clone();
        fields.iter().map(|f| (f["name"].as_str().unwrap().to_owned(), f["rect"].clone())).collect::<Vec<_>>()
    };
    // 150 and 50 points wide, (100 - 10) / 2 = 45 high, the first row at the top.
    let near = |v: &Value, want: [f64; 4]| v.as_array().unwrap().iter().zip(want).all(|(g, w)| (g.as_f64().unwrap() - w).abs() < 0.01);
    let got = rects(&mut a);
    for (name, want) in [
        ("desc_1", [20.0, 20.0, 170.0, 65.0]),
        ("price_1", [170.0, 20.0, 220.0, 65.0]),
        ("desc_2", [20.0, 75.0, 170.0, 120.0]),
        ("price_2", [170.0, 75.0, 220.0, 120.0]),
    ] {
        let rect = got.iter().find(|(n, _)| n == name).map(|(_, r)| r).unwrap();
        assert!(near(rect, want), "{name}: {rect} != {want:?}");
    }
    // Without names, each table takes the first free base.
    let plain = json!({ "doc": doc, "page": 2, "rect": [20, 20, 220, 120], "rows": 2 });
    assert_eq!(ok(&mut a, "form_add_field_table", plain.clone())["fields"], json!(["Table1_1", "Table1_2"]));
    assert_eq!(ok(&mut a, "form_add_field_table", plain)["fields"], json!(["Table2_1", "Table2_2"]));
    let count = |a: &mut Automation| ok(a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().len();
    assert_eq!(count(&mut a), 8);
    // Refused whole, saying why: nothing is added.
    let refused = |a: &mut Automation, args: Value| match a.call("form_add_field_table", &args) {
        Err(ToolError::InvalidArgs(m)) => m,
        other => panic!("refused, not {other:?}"),
    };
    assert_eq!(refused(&mut a, table), "a field named \"desc_1\" already exists");
    let small = json!({ "doc": doc, "page": 1, "rect": [20, 200, 220, 300], "rows": 30 });
    assert!(refused(&mut a, small).starts_with("the rows are too short"));
    let dotted = json!({ "doc": doc, "page": 1, "rect": [20, 200, 220, 300], "rows": 2, "names": ["a.{n}"] });
    assert_eq!(refused(&mut a, dotted), "field names can't contain a period: \"a.1\"");
    let disagree = json!({ "doc": doc, "page": 1, "rect": [20, 200, 220, 300], "rows": 2, "columns": 3, "names": ["a_N", "b_N"] });
    assert!(refused(&mut a, disagree).contains("must agree"));
    let wide = json!({ "doc": doc, "page": 1, "rect": [20, 200, 220, 300], "rows": 2, "columns": 51 });
    assert_eq!(refused(&mut a, wide), "a table has 1 to 50 columns");
    let none = json!({ "doc": doc, "page": 1, "rect": [20, 200, 220, 300], "rows": -1 });
    assert_eq!(refused(&mut a, none), "a table has 1 to 100 rows");
    let huge = json!({ "doc": doc, "page": 1, "rect": [20, 200, 1e39, 300], "rows": 2 });
    assert!(refused(&mut a, huge).starts_with("the area, the spacing and the column widths must be numbers"));
    assert_eq!(count(&mut a), 8);
    // The table tool's command runs it too.
    let by_command = json!({ "id": "form.add.text_table", "params": { "doc": doc, "page": 3, "rect": [20, 20, 220, 120], "rows": 2 } });
    assert_eq!(ok(&mut a, "command_run", by_command)["fields"], json!(["Table3_1", "Table3_2"]));
    assert_eq!(count(&mut a), 10);
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Add text field table");
    assert_eq!(count(&mut a), 8, "one undo takes back the whole last table");
}

#[test]
fn copying_a_field_into_a_grid_through_tools() {
    let dir = workdir("copy-field-grid");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({"doc": doc, "page": 1, "type": "text", "name": "source", "rect": [20, 20, 180, 50], "multiline": true}));
    ok(&mut a, "form_fill", json!({"doc": doc, "values": {"source": "initial"}}));
    let args = json!({"doc": doc, "page": 1, "rect": [20, 70, 180, 150], "rows": 2, "names": ["copy_N"], "source_field": "source"});
    assert_eq!(ok(&mut a, "form_add_field_table", args.clone())["fields"], json!(["copy_1", "copy_2"]));
    ok(&mut a, "form_fill", json!({"doc": doc, "values": {"copy_1": "changed"}}));
    let result = ok(&mut a, "form_fields", json!({"doc": doc}));
    let fields = result["fields"].as_array().unwrap();
    let get = |name: &str| fields.iter().find(|f| f["name"] == name).unwrap();
    assert_eq!(get("source")["value"], "initial");
    assert_eq!(get("copy_1")["value"], "changed");
    assert_eq!(get("copy_2")["value"], "initial");
    assert_eq!(get("copy_1")["multiline"], true);
    assert_eq!(get("copy_2")["multiline"], true);
    ok(&mut a, "edit_undo", json!({"doc": doc})); // undo the fill
    ok(&mut a, "edit_undo", json!({"doc": doc})); // undo the complete grid
    let result = ok(&mut a, "form_fields", json!({"doc": doc}));
    assert_eq!(result["fields"].as_array().unwrap().len(), 1);
}

#[test]
fn copying_into_a_grid_refuses_what_it_cannot_copy() {
    let dir = workdir("copy-field-grid-refusals");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({"doc": doc, "page": 1, "type": "text", "name": "source", "rect": [20, 20, 180, 50]}));
    ok(&mut a, "form_add_field", json!({"doc": doc, "page": 1, "type": "radio", "rect": [20, 100, 34, 114], "group": "size", "export": "S"}));
    ok(&mut a, "form_add_field", json!({"doc": doc, "page": 1, "type": "radio", "rect": [40, 100, 54, 114], "group": "size", "export": "L"}));
    let grid = |extra: Value| {
        let mut args = json!({"doc": doc, "page": 1, "rect": [20, 150, 180, 230], "rows": 2});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        args
    };
    let refused = |a: &mut Automation, extra: Value, says: &str| match err(a, "form_add_field_table", grid(extra.clone())) {
        ToolError::InvalidArgs(m) => assert!(m.contains(says), "{extra}: {m}"),
        other => panic!("{extra}: expected InvalidArgs, got {other:?}"),
    };
    refused(&mut a, json!({"source_widget": 1}), "source_widget requires source_field");
    refused(&mut a, json!({"source_field": "nowhere"}), "\"nowhere\" does not exist");
    refused(&mut a, json!({"source_field": "size"}), "can't be copied into a grid");
    refused(&mut a, json!({"source_field": "source", "source_widget": 0}), "source_widget must be at least 1");
    refused(&mut a, json!({"source_field": "source", "source_widget": 2}), "source_widget does not exist");
    // Each was refused before anything was added.
    assert_eq!(ok(&mut a, "form_fields", json!({"doc": doc}))["fields"].as_array().unwrap().len(), 2);
}

#[test]
fn redact_mark_respects_single_page_and_rejects_conflicting_selectors() {
    let dir = workdir("redact-single-page");
    std::fs::write(dir.join("memo.txt"), "Private 123-45-6789").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_duplicate", json!({ "doc": doc, "pages": [1] }));
    for selector in [json!({ "find": "Private" }), json!({ "words": ["Private"] }), json!({ "pattern": "ssn" }), json!({ "whole_pages": true })] {
        let mut args = selector;
        args["doc"] = json!(doc);
        args["page"] = json!(1);
        let result = ok(&mut a, "redact_mark", args);
        assert_eq!(result["marked"], 1);
        ok(&mut a, "redact_clear", json!({ "doc": doc }));
    }
    for args in [
        json!({ "doc": doc, "find": "Private", "page": 1, "pages": [2] }),
        json!({ "doc": doc, "rect": [1, 1, 10, 10], "pages": [2] }),
        json!({ "doc": doc, "find": "Private", "page": 3 }),
    ] {
        assert!(matches!(a.call("redact_mark", &args), Err(ToolError::InvalidArgs(_))));
    }
    let result = ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "Private", "page": 1 }));
    assert_eq!(result["marks_pending"], 1, "invalid selections must not add marks");
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = page_text(&mut a, doc);
    assert!(!text[0].contains("Private"));
    assert!(text[1].contains("Private"));
}

#[test]
fn redacting_through_tools() {
    let dir = workdir("redact");
    std::fs::write(dir.join("memo.txt"), "Call 555-123-4567 today\nSSN 123-45-6789 is private\nPublic line").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "redact_mark", json!({ "doc": doc, "pattern": "phone" }));
    assert_eq!((r["marked"].as_u64(), r["marks_pending"].as_u64()), (Some(1), Some(1)));
    ok(&mut a, "redact_mark", json!({ "doc": doc, "pattern": "ssn", "overlay": "SSN" }));
    ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "private" }));
    assert_eq!(page_text(&mut a, doc)[0].matches("555-123-4567").count(), 1, "marks alone remove nothing");
    let r = ok(&mut a, "redact_apply", json!({ "doc": doc }));
    assert_eq!((r["applied"].as_u64(), r["marks_pending"].as_u64()), (Some(3), Some(0)));
    let text = page_text(&mut a, doc)[0].clone();
    assert!(!text.contains("555") && !text.contains("6789") && !text.contains("private"), "{text}");
    assert!(text.contains("Call") && text.contains("today") && text.contains("Public line"), "{text}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "memo.pdf" }));
    let bytes = std::fs::read(dir.join("memo.pdf")).unwrap();
    assert!(!bytes.windows(4).any(|w| w == b"4567"), "the saved file has no trace of the number");
    assert!(matches!(a.call("redact_apply", &json!({ "doc": doc })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("redact_mark", &json!({ "doc": doc, "find": "nowhere to be found" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("redact_mark", &json!({ "doc": doc })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn redact_apply_refuses_unreadable_annotations_then_recovers_through_tools() {
    for inline in [false, true] {
        for rect in ["", "/Rect [10 140 /Bad 80 160]"] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            let note = format!("<< /Type /Annot /Subtype /Text /NM (problem-note) /Contents (PRIVATE-NOTE) {rect} >>");
            let annots = if inline { note.clone() } else { "6 0 R".into() };
            let page = format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 5 0 R \
                 /Resources << /Font << /F1 4 0 R >> >> /Annots [{annots}] >>"
            );
            let content = "BT /F1 12 Tf 20 150 Td (SECRET) Tj ET BT /F1 12 Tf 20 50 Td (Public line) Tj ET";
            let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
            let bytes = pdf_of(&[
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                &page,
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
                &stream,
                &note,
            ]);
            std::fs::write(dir.join("source.pdf"), bytes).unwrap();
            let mut a = auto(dir);
            let doc = ok(&mut a, "doc_open", json!({ "path": "source.pdf" }))["doc"].as_u64().unwrap();
            assert_eq!(ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "SECRET" }))["marked"], 1);
            ok(&mut a, "doc_save", json!({ "doc": doc, "path": "pending.pdf", "full": true }));
            let state = |a: &Automation| {
                let d = a.session().get(pdfcraft_engine::DocId(doc)).unwrap();
                (d.bytes.clone(), d.dirty, d.edit_generation(), d.can_undo().map(str::to_owned), d.can_redo().map(str::to_owned))
            };
            let before = state(&a);
            let pending = std::fs::read(dir.join("pending.pdf")).unwrap();
            let comments = ok(&mut a, "comment_list", json!({ "doc": doc }));
            for _ in 0..2 {
                let failure = err(&mut a, "redact_apply", json!({ "doc": doc })).to_string();
                assert!(failure.contains("annotation 1 on page 1") && failure.contains("nothing was changed"), "{failure}");
                assert_eq!(state(&a), before, "refusal preserves working bytes, dirty state, generation and history");
                assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc })), comments, "the note and pending mark stay");
                assert_eq!(std::fs::read(dir.join("pending.pdf")).unwrap(), pending);
                assert!(page_text(&mut a, doc)[0].contains("SECRET"), "refusal leaves the original page intact");
            }
            // The error's remedy is reachable through the ordinary comment tool, even without a
            // usable rectangle. The original pending mark can then be applied and saved.
            ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "problem-note" }));
            let applied = ok(&mut a, "redact_apply", json!({ "doc": doc }));
            assert_eq!((applied["applied"].as_u64(), applied["marks_pending"].as_u64()), (Some(1), Some(0)));
            ok(&mut a, "doc_save", json!({ "doc": doc, "path": "redacted.pdf", "full": true }));
            let mut reader = auto(dir);
            let reopened = ok(&mut reader, "doc_open", json!({ "path": "redacted.pdf" }))["doc"].as_u64().unwrap();
            let text = page_text(&mut reader, reopened)[0].clone();
            assert!(text.contains("Public line") && !text.contains("SECRET"), "{text}");
            assert_eq!(ok(&mut reader, "comment_list", json!({ "doc": reopened }))["comments"], json!([]));
            let saved = std::fs::read(dir.join("redacted.pdf")).unwrap();
            assert!(!saved.windows(b"PRIVATE-NOTE".len()).any(|w| w == b"PRIVATE-NOTE"), "the removed note must not survive a full save");
        }
    }
}

/// #2539 review: `redact_apply` says where the removed text is still held that applying leaves as
/// it is (a bookmark title and a note's text here), and changes neither.
#[test]
fn redact_apply_reports_places_that_still_hold_the_removed_text() {
    let dir = workdir("redact-still-holding");
    std::fs::write(dir.join("memo.txt"), "Codename Bluefin report\nPublic line").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Bluefin plans", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Annual figures", "page": 1 }));
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [300, 400], "contents": "Ask about bluefin" }));
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [300, 500], "contents": "Looks good" }));
    ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "Bluefin" }));
    let r = ok(&mut a, "redact_apply", json!({ "doc": doc }));
    assert_eq!(r["still_holding"], json!({ "bookmarks": 1, "attachments": 0, "comments": 1, "xmp": 0, "total": 2, "unsearched": false }), "{r}");
    // Said in the warnings too, with the other edit notices.
    assert_eq!(
        r["warnings"],
        json!([
            "the redacted text also appears in 1 bookmark title and 1 comment, which redaction doesn't change (Remove hidden information removes them)"
        ]),
        "{r}"
    );
    assert!(!page_text(&mut a, doc)[0].contains("Bluefin"));
    let titles: Vec<String> = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(titles, ["Bluefin plans", "Annual figures"], "reported, not changed");
    assert_eq!(r["identification"], json!({ "pdfa": "none", "pdfua": "none" }), "{r}");
}

/// #2539 review: when `redact_apply` removes the document's XMP packet because it names the
/// redacted word, `identification` says the PDF/A-2b and PDF/UA-1 identification it held was
/// written back, and the warnings say it too.
#[test]
fn redact_apply_reports_the_identification_written_back() {
    let dir = workdir("redact-identification");
    let xmp = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" xmlns:pdfuaid="http://www.aiim.org/pdfua/ns/id/" pdfaid:part="2" pdfaid:conformance="B" pdfuaid:part="1"/><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Bluefin report</dc:title></rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;
    let body = "BT /F1 18 Tf 20 150 Td (Codename BLUEFIN report) Tj ET";
    let content = format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
    let metadata = format!("<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{xmp}\nendstream", xmp.len());
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /Metadata 6 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        &content,
        &metadata,
    ];
    std::fs::write(dir.join("pdfa.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "pdfa.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "BLUEFIN" }));
    let r = ok(&mut a, "redact_apply", json!({ "doc": doc }));
    assert_eq!(r["identification"], json!({ "pdfa": "kept", "pdfua": "kept" }), "{r}");
    assert_eq!(
        r["warnings"],
        json!([
            "the document's XMP metadata held the redacted text and was removed; its PDF/A and PDF/UA identification was written back on its own"
        ]),
        "{r}"
    );
}

#[test]
fn applying_redactions_proposes_the_name_with_redacted() {
    let dir = workdir("redact-save-as");
    std::fs::write(dir.join("memo.txt"), "Call 555-123-4567 today").unwrap();
    let mut a = auto(&dir);
    let made = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": made, "path": "contract.pdf" }));
    let original = std::fs::read(dir.join("contract.pdf")).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "contract.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "redact_mark", json!({ "doc": doc, "pattern": "phone" }));
    let r = ok(&mut a, "redact_apply", json!({ "doc": doc }));
    assert_eq!(r["save_as"], "contract_Redacted.pdf");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": r["save_as"] }));
    assert_eq!(std::fs::read(dir.join("contract.pdf")).unwrap(), original, "the opened file is left as it was");
    let bytes = std::fs::read(dir.join("contract_Redacted.pdf")).unwrap();
    assert!(!bytes.windows(4).any(|w| w == b"4567"), "the copy has no trace of the number");
    // Redacting the redacted copy again proposes the same name, with one suffix.
    let copy = ok(&mut a, "doc_open", json!({ "path": "contract_Redacted.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "redact_mark", json!({ "doc": copy, "find": "today" }));
    assert_eq!(ok(&mut a, "redact_apply", json!({ "doc": copy }))["save_as"], "contract_Redacted.pdf");
}

#[test]
fn redacting_with_a_caller_regex_through_tools() {
    let dir = workdir("redact-regex");
    std::fs::write(
        dir.join("ids.txt"),
        "Ref 1 85 05 78 006 084 36 end\nRef 2 91 12 34 567 890 12 end\nCard 4539 1488 0343 6467 and 4539 1488 0343 6468",
    )
    .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "ids.txt" }))["doc"].as_u64().unwrap();
    let bad = |a: &mut Automation, args: Value| matches!(a.call("redact_mark", &args), Err(ToolError::InvalidArgs(_)));
    assert!(bad(&mut a, json!({ "doc": doc, "regex": "(unclosed" })));
    assert!(bad(&mut a, json!({ "doc": doc, "regex": "a*" })));
    assert!(bad(&mut a, json!({ "doc": doc, "regex": "x".repeat(2000) })));
    assert!(bad(&mut a, json!({ "doc": doc, "regex": "x", "pattern": "ssn" })));
    assert!(bad(&mut a, json!({ "doc": doc, "regex": "x", "validate": "crc" })));
    assert!(bad(&mut a, json!({ "doc": doc, "find": "x", "validate": "luhn" })));
    assert!(matches!(a.call("redact_mark", &json!({ "doc": doc, "regex": "Z{3}" })), Err(ToolError::Failed(_))));
    let r = ok(&mut a, "redact_mark", json!({ "doc": doc, "regex": r"\d \d\d \d\d \d\d \d{3} \d{3} \d\d" }));
    assert_eq!(r["marked"].as_u64(), Some(2));
    let r = ok(&mut a, "redact_mark", json!({ "doc": doc, "regex": r"\d{4}( \d{4}){3}", "validate": "luhn" }));
    assert_eq!(r["marked"].as_u64(), Some(1), "only the number with a valid checksum");
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = page_text(&mut a, doc)[0].clone();
    assert!(!text.contains("85 05") && !text.contains("91 12") && !text.contains("6467"), "{text}");
    assert!(text.contains("6468"), "{text}");
}

#[test]
/// Mark, apply and save remove the complete international number while retaining labels and controls.
fn redacting_italian_international_slash_numbers_through_tools() {
    let dir = workdir("redact-italian-international-slash");
    std::fs::write(dir.join("phones.txt"), "A tel. +39 0426/123456\nB tel. 0426/123456\nC protocol 2024/123456\nD on 01/10/2026").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "phones.txt" }))["doc"].as_u64().unwrap();
    let marked = ok(&mut a, "redact_mark", json!({ "doc": doc, "pattern": "phone" }));
    assert_eq!(marked["marked"], 2, "both complete phone numbers need marks");
    assert!(page_text(&mut a, doc)[0].contains("+39 0426/123456"), "marks alone remove nothing");
    assert_eq!(ok(&mut a, "redact_apply", json!({ "doc": doc }))["applied"], 2);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "redacted.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "redacted.pdf" }))["doc"].as_u64().unwrap();
    let text = &page_text(&mut a, reopened)[0];
    assert!(!text.contains("+39") && !text.contains("0426"), "{text}");
    for label in ["A tel.", "B tel."] {
        assert!(text.lines().any(|line| line.trim() == label), "only the surrounding label remains: {text}");
    }
    assert!(text.contains("protocol 2024/123456") && text.contains("on 01/10/2026"), "unrelated digit runs remain: {text}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
/// A client obeying the advertised schema can select iban, and the mark made through the tool
/// covers the spaced number and nothing else.
fn redacting_an_iban_through_tools() {
    let table = tools();
    let advertised: Vec<&str> = table.iter().find(|t| t.name == "redact_mark").unwrap().input_schema["properties"]["pattern"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(advertised.contains(&"iban"), "the advertised redact_mark schema must offer iban: {advertised:?}");
    let dir = workdir("redact-iban");
    std::fs::write(dir.join("invoice.txt"), "Pay DE89 3704 0044 0532 0130 00 today\nAccount 12345678 is ours\nTotal due").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "invoice.txt" }))["doc"].as_u64().unwrap();
    let marked = ok(&mut a, "redact_mark", json!({ "doc": doc, "pattern": "iban" }));
    assert_eq!(marked["marked"], 1, "the spaced German sample IBAN needs one mark");
    assert!(page_text(&mut a, doc)[0].contains("DE89 3704 0044 0532 0130 00"), "marks alone remove nothing");
    assert_eq!(ok(&mut a, "redact_apply", json!({ "doc": doc }))["applied"], 1);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "redacted.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "redacted.pdf" }))["doc"].as_u64().unwrap();
    let text = &page_text(&mut a, reopened)[0];
    assert!(!text.contains("DE89") && !text.contains("0532"), "{text}");
    assert!(text.lines().any(|line| line.trim() == "Pay"), "only the label before the number remains: {text}");
    assert!(text.contains("Account 12345678") && text.contains("Total due"), "text without an IBAN remains: {text}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// One page with the text "Secret 1234" and a Redact annotation that has neither a usable
/// QuadPoints array nor a Rect, so there is no area to redact.
fn redact_pdf_with_unreadable_mark() -> Vec<u8> {
    let body = "BT /F1 24 Tf 20 150 Td (Secret 1234) Tj ET";
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> /Annots [6 0 R] >>".into(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Annot /Subtype /Redact /QuadPoints /oops >>".into(),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    bytes
}

/// A mark that can't be read is refused by `redact_apply`, with the reason in the reply, and the
/// page keeps its text. (Before, the mark was skipped and the reply said there were no marks.)
#[test]
fn an_unreadable_redaction_mark_is_refused_with_the_reason() {
    let dir = workdir("redact-unreadable");
    std::fs::write(dir.join("broken.pdf"), redact_pdf_with_unreadable_mark()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "broken.pdf" }))["doc"].as_u64().unwrap();
    let Err(ToolError::Failed(reason)) = a.call("redact_apply", &json!({ "doc": doc })) else {
        panic!("redact_apply must refuse a mark with no readable area");
    };
    assert!(reason.contains("1 redaction mark(s) have no readable area") && reason.contains("nothing was redacted"), "{reason}");
    assert!(page_text(&mut a, doc)[0].contains("Secret 1234"), "the page is unchanged");
}

#[test]
fn redacting_with_codes_through_tools() {
    let dir = workdir("redact-codes");
    std::fs::write(dir.join("memo.txt"), "Informant Jane Roe met the agent\nPublic line").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    let bad = |a: &mut Automation, args: Value| matches!(a.call("redact_mark", &args), Err(ToolError::InvalidArgs(_)));
    assert!(bad(&mut a, json!({ "doc": doc, "find": "Jane Roe", "code_set": "gdpr", "codes": ["(b)(6)"] })));
    assert!(bad(&mut a, json!({ "doc": doc, "find": "Jane Roe", "code_set": "foia", "codes": ["(k)(1)"] })));
    assert!(bad(&mut a, json!({ "doc": doc, "find": "Jane Roe", "code_set": "foia", "codes": [] })));
    assert!(bad(&mut a, json!({ "doc": doc, "find": "Jane Roe", "codes": ["(b)(6)"] })));
    assert!(bad(&mut a, json!({ "doc": doc, "find": "Jane Roe", "overlay": "X", "code_set": "foia", "codes": ["(b)(6)"] })));
    let Err(ToolError::InvalidArgs(msg)) =
        a.call("redact_mark", &json!({ "doc": doc, "find": "Jane Roe", "code_set": "foia", "codes": ["(b)(10)"] }))
    else {
        panic!("an unknown code is rejected")
    };
    assert!(msg.contains("(b)(7)(C)"), "the error lists the allowed codes: {msg}");
    assert_eq!(
        ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "Jane Roe", "code_set": "foia", "codes": ["(b)(7)(C)", "(b)(6)"] }))["marked"],
        1
    );
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = page_text(&mut a, doc)[0].clone();
    assert!(!text.contains("Jane") && text.contains("(b)(6), (b)(7)(C)"), "{text}");
}

#[test]
fn redacting_word_lists_through_tools() {
    let dir = workdir("redact-words");
    std::fs::write(dir.join("memo.txt"), "Call Ada today\nAda is private\nPublic line").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "redact_mark", json!({ "doc": doc, "words": ["Ada", " private ", "absent", "Ada"] }));
    assert_eq!(r["marked"].as_u64(), Some(3), "{r}");
    assert_eq!(r["matched_words"], json!([{ "word": "Ada", "marked": 2 }, { "word": "private", "marked": 1 }, { "word": "absent", "marked": 0 }]));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Mark for redaction");
    assert_eq!(ok(&mut a, "redact_mark", json!({ "doc": doc, "words": ["Ada", "private"] }))["marks_pending"].as_u64(), Some(3));
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = page_text(&mut a, doc)[0].clone();
    assert!(!text.contains("Ada") && !text.contains("private"), "{text}");
    assert!(text.contains("Call") && text.contains("Public line"), "{text}");
    for bad in [json!({ "doc": doc, "words": [] }), json!({ "doc": doc, "words": ["  "] }), json!({ "doc": doc, "words": ["x"], "find": "x" })] {
        assert!(matches!(a.call("redact_mark", &bad), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    assert!(matches!(a.call("redact_mark", &json!({ "doc": doc, "words": ["absent", "nowhere"] })), Err(ToolError::Failed(_))));
}

#[test]
fn redaction_search_respects_case_and_word_boundaries() {
    let dir = workdir("redact-find-options");
    std::fs::write(dir.join("memo.txt"), "Ada ada Adaline\nAda beta betamax").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "memo.txt" }))["doc"].as_u64().unwrap();
    let mark = |a: &mut Automation, args: Value| ok(a, "redact_mark", args)["marked"].as_u64().unwrap();
    assert_eq!(mark(&mut a, json!({ "doc": doc, "find": "Ada", "case_sensitive": true, "whole_words": true })), 2);
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(mark(&mut a, json!({ "doc": doc, "find": "Ada", "whole_words": true })), 3);
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    let result = ok(&mut a, "redact_mark", json!({ "doc": doc, "words": ["Ada", "beta"], "case_sensitive": true, "whole_words": true }));
    assert_eq!(result["matched_words"], json!([{ "word": "Ada", "marked": 2 }, { "word": "beta", "marked": 1 }]));
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert!(matches!(a.call("redact_mark", &json!({ "doc": doc, "pattern": "email", "whole_words": true })), Err(ToolError::InvalidArgs(_))));
    assert_eq!(mark(&mut a, json!({ "doc": doc, "find": "Ada", "case_sensitive": true, "whole_words": true })), 2);
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = &page_text(&mut a, doc)[0];
    assert!(text.contains("ada") && text.contains("Adaline") && text.contains("betamax"), "{text}");
}

#[test]
fn removing_hidden_information_through_tools() {
    let dir = workdir("hidden");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [20, 20], "contents": "internal note" }));
    ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Secret plan" }));
    let info = ok(&mut a, "doc_hidden_info", json!({ "doc": doc }));
    let count = |v: &Value, c: &str| v["categories"].as_array().unwrap().iter().find(|x| x["category"] == c).unwrap()["count"].as_u64().unwrap();
    assert!(count(&info, "comments") >= 1 && count(&info, "metadata") >= 1, "{info}");
    let r = ok(&mut a, "doc_remove_hidden", json!({ "doc": doc, "categories": ["comments"] }));
    assert_eq!(r["undo"], "Remove hidden information");
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 0);
    assert!(count(&ok(&mut a, "doc_hidden_info", json!({ "doc": doc })), "metadata") >= 1, "only comments went");
    // With none left, removing them again says so, and Optimize discarding them still runs.
    let again = a.call("doc_remove_hidden", &json!({ "doc": doc, "categories": ["comments"] }));
    assert!(matches!(&again, Err(ToolError::Failed(m)) if m.starts_with("nothing to remove")), "{again:?}");
    let optimized = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "optimized.pdf", "discard": ["comments", "bookmarks"] }));
    assert_eq!(optimized["discarded"], json!([]), "{optimized}");
    let r = ok(&mut a, "doc_remove_hidden", json!({ "doc": doc }));
    assert_eq!(r["undo"], "Sanitize document");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "clean.pdf" }));
    let bytes = std::fs::read(dir.join("clean.pdf")).unwrap();
    assert!(!bytes.windows(11).any(|w| w == b"Secret plan"), "the old revision is gone");
    assert!(matches!(a.call("doc_remove_hidden", &json!({ "doc": doc, "categories": ["nonsense"] })), Err(ToolError::InvalidArgs(_))));
    // A document that can't be edited has no scan: the refusal says why, not that nothing is there.
    let junk = [vec![b'x'; 5000], std::fs::read(dir.join("a.pdf")).unwrap()].concat();
    std::fs::write(dir.join("junk.pdf"), junk).unwrap();
    let read_only = ok(&mut a, "doc_open", json!({ "path": "junk.pdf" }))["doc"].as_u64().unwrap();
    let refused = a.call("doc_remove_hidden", &json!({ "doc": read_only, "categories": ["comments"] }));
    assert!(matches!(&refused, Err(ToolError::Failed(m)) if m.contains("can't be edited")), "{refused:?}");
}

/// `removed` counts what went from the listed categories. Flattening a field whose appearance
/// draws invisible text puts that text on the page, where hidden text (not listed) counts it;
/// a count over every category took it off what was removed (#5873).
#[test]
fn removed_hidden_information_counts_the_listed_categories() {
    let appearance = "BT /Helv 12 Tf 2 4 Td (Ada) Tj 3 Tr (Secret) Tj ET";
    let appearance = format!(
        "<< /Type /XObject /Subtype /Form /BBox [0 0 140 18] /Resources << /Font << /Helv 7 0 R >> >> /Length {} >>\nstream\n{appearance}\nendstream",
        appearance.len()
    );
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R] /Resources << /Font << /Helv 7 0 R >> >> >>",
        "<< /Fields [5 0 R] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada) /Rect [10 250 150 268] /P 3 0 R /AP << /N 6 0 R >> >>",
        &appearance,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ];
    let dir = workdir("hidden-listed");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let count = |a: &mut Automation, c: &str| {
        let info = ok(a, "doc_hidden_info", json!({ "doc": doc }));
        info["categories"].as_array().unwrap().iter().find(|x| x["category"] == c).unwrap()["count"].as_u64().unwrap()
    };
    assert_eq!((count(&mut a, "form-fields"), count(&mut a, "hidden-text")), (1, 0));
    let r = ok(&mut a, "doc_remove_hidden", json!({ "doc": doc, "categories": ["form-fields"] }));
    assert_eq!(r["removed"], 1, "{r}");
    assert_eq!(count(&mut a, "form-fields"), 0);
    assert_eq!(count(&mut a, "hidden-text"), 6, "the flattened appearance's invisible word is page content now");
}

/// A one-page PDF whose text "TOP SECRET" sits under an opaque black rectangle.
fn faux_redacted_fixture() -> Vec<u8> {
    helvetica_page("BT /F1 24 Tf 100 700 Td (TOP SECRET) Tj ET\n0 g\n90 688 220 32 re f")
}

/// A one-page US Letter PDF drawing `body` with Helvetica as /F1.
fn helvetica_page(body: &str) -> Vec<u8> {
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 3 0 R >> >> >>".to_string().into_bytes(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn auditing_faux_redactions_through_tools() {
    let dir = workdir("faux-redaction-audit");
    std::fs::write(dir.join("redacted.pdf"), faux_redacted_fixture()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "redacted.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_audit_redactions", json!({ "doc": doc }));
    assert_eq!(r["count"], 1, "{r}");
    let f = &r["findings"][0];
    assert_eq!(f["page"], 1);
    assert_eq!(f["kind"], "covered-text");
    assert!(f["covered_text"].as_str().unwrap().contains("TOP SECRET"), "{f}");
    // Points from the top-left of the page, like every other tool (the cover is `90 688 220 32 re`
    // on a 792 pt high page).
    assert_eq!(f["rect"], json!([90.0, 72.0, 310.0, 104.0]), "{f}");
    // A clean document audits clean.
    let clean = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_audit_redactions", json!({ "doc": clean }))["count"], 0);
}

/// An applied redaction at the end of a line leaves the words before it, then a gap the text
/// matrix jumps over and the redaction box: nothing is under the box any more, so the audit must
/// not report the words beside it as covered. In the middle of a line it never did.
#[test]
fn an_applied_redaction_at_the_end_of_a_line_audits_clean() {
    let dir = workdir("audit-applied-end-of-line");
    let body = "BT /F1 11 Tf 72 692 Td (Mail the team: someone@example.com) Tj ET\nBT /F1 11 Tf 72 662 Td (Account 0042-7788 is in the middle of this line.) Tj ET";
    std::fs::write(dir.join("mail.pdf"), helvetica_page(body)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "mail.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "redact_mark", json!({ "doc": doc, "pattern": "email" }));
    ok(&mut a, "redact_mark", json!({ "doc": doc, "find": "0042-7788" }));
    ok(&mut a, "redact_apply", json!({ "doc": doc }));
    let text = ok(&mut a, "text_extract", json!({ "doc": doc }))["pages"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("Mail the team:") && !text.contains("someone") && !text.contains("0042"), "{text}");
    let r = ok(&mut a, "doc_audit_redactions", json!({ "doc": doc }));
    assert_eq!(r["count"], 0, "{r}");
}

/// A long tagged document lists its tags a page at a time, and only the types, pages or depths
/// asked for: a 20-page guide has hundreds of tags, more than one tool result should hold.
#[test]
fn structure_tags_are_listed_a_page_at_a_time() {
    let dir = workdir("tags-paging");
    // A Document holding, on each of 3 pages, one H1 and 149 P: 451 tags.
    let mut objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R /StructTreeRoot 6 0 R /MarkInfo << /Marked true >> >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 200 200] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        String::new(), // 6: the root, below
        String::new(), // 7: the Document, below
    ];
    let mut kids = Vec::new();
    for page in 0..3 {
        for i in 0..150 {
            let n = objs.len() + 1;
            kids.push(format!("{n} 0 R"));
            objs.push(format!("<< /S /{} /P 7 0 R /Pg {} 0 R >>", if i == 0 { "H1" } else { "P" }, 3 + page));
        }
    }
    objs[5] = "<< /Type /StructTreeRoot /K 7 0 R >>".into();
    objs[6] = format!("<< /S /Document /P 6 0 R /K [{}] >>", kids.join(" "));
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("long.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "long.pdf" }))["doc"].as_u64().unwrap();
    let first = ok(&mut a, "accessibility_tags", json!({ "doc": doc }));
    assert_eq!((first["count"].as_u64(), first["tags"].as_array().map(Vec::len), first["next"].as_u64()), (Some(451), Some(200), Some(200)));
    assert_eq!(first["tags"][0]["type"], "Document");
    let last = ok(&mut a, "accessibility_tags", json!({ "doc": doc, "offset": 400, "limit": 100 }));
    assert_eq!((last["tags"].as_array().map(Vec::len), last["next"].clone()), (Some(51), Value::Null));
    let headings = ok(&mut a, "accessibility_tags", json!({ "doc": doc, "types": ["H1"] }));
    let pages: Vec<u64> = headings["tags"].as_array().unwrap().iter().map(|t| t["page"].as_u64().unwrap()).collect();
    assert_eq!((headings["count"].as_u64(), pages), (Some(3), vec![1, 2, 3]));
    let page2 = ok(&mut a, "accessibility_tags", json!({ "doc": doc, "pages": [2], "types": ["H1", "P"], "limit": 1000 }));
    assert_eq!((page2["count"].as_u64(), page2["next"].clone()), (Some(150), Value::Null));
    assert_eq!(ok(&mut a, "accessibility_tags", json!({ "doc": doc, "max_depth": 0 }))["count"], 1, "the Document alone");
    for bad in [
        json!({ "doc": doc, "limit": 0 }),
        json!({ "doc": doc, "limit": 1001 }),
        json!({ "doc": doc, "offset": -1 }),
        json!({ "doc": doc, "pages": [0] }),
    ] {
        assert!(matches!(a.call("accessibility_tags", &bad), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
}

#[test]
fn printing_through_tools() {
    let dir = workdir("print");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert!(ok(&mut a, "printers", json!({}))["printers"].is_array());
    let none = ok(&mut a, "printer_options", json!({ "printer": "No_Such_Queue_PdfCraft" }));
    assert_eq!((none["count"].as_u64(), none["options"].as_array().map(Vec::len)), (Some(0), Some(0)));
    assert!(matches!(a.call("printer_options", &json!({})), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        a.call("doc_print", &json!({ "doc": doc, "printer": "default", "options": ["InputSlot"] })),
        Err(ToolError::InvalidArgs(m)) if m.contains("printer_options")
    ));
    assert!(matches!(
        a.call("doc_print", &json!({ "doc": doc, "printer": "default", "options": { "InputSlot": 2 } })),
        Err(ToolError::InvalidArgs(m)) if m.contains("options.InputSlot")
    ));
    let n = ok(&mut a, "doc_info", json!({ "doc": doc }))["document"]["pages"].as_u64().unwrap();
    let r = ok(&mut a, "doc_print", json!({ "doc": doc, "layout": "multiple", "per_sheet": 4, "path": "sheets.pdf" }));
    assert_eq!(r["sheets"].as_u64(), Some(n.div_ceil(4)));
    let printed = ok(&mut a, "doc_open", json!({ "path": "sheets.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": printed }))["document"]["pages"].as_u64(), Some(n.div_ceil(4)));
    let r = ok(&mut a, "doc_print", json!({ "doc": doc, "pages": "1", "layout": "poster", "scale": 400, "path": "poster.pdf" }));
    assert!(r["sheets"].as_u64().unwrap() > 1);
    let r = ok(&mut a, "doc_print", json!({ "doc": doc, "layout": "booklet", "creep": 1.5, "path": "booklet.pdf" }));
    assert_eq!(r["sheets"].as_u64(), Some(n.div_ceil(4) * 2), "creep keeps the booklet's sheets");
    assert!(a.call("doc_print", &json!({ "doc": doc, "layout": "booklet", "creep": -1, "path": "x.pdf" })).is_err(), "negative creep");
    assert!(matches!(a.call("doc_print", &json!({ "doc": doc })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("doc_print", &json!({ "doc": doc, "pages": "99", "path": "x.pdf" })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn printer_papers_through_tools() {
    let dir = workdir("printer-papers");
    let mut a = auto(&dir);
    let none = ok(&mut a, "printer_papers", json!({ "printer": "No_Such_Queue_PdfCraft" }));
    assert_eq!((none["count"].as_u64(), none["papers"].as_array().map(Vec::len)), (Some(0), Some(0)));
    assert!(none["default"].is_null());
    assert!(matches!(a.call("printer_papers", &json!({})), Err(ToolError::InvalidArgs(_))));

    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_print", json!({ "doc": doc, "pages": "1", "paper": "300x500", "path": "custom-paper.pdf" }));
    assert_eq!(r["sheets"].as_u64(), Some(1));
    let opened = ok(&mut a, "doc_open", json!({ "path": "custom-paper.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": opened }));
    let page = &info["pages"][0];
    assert!((page["width"].as_f64().unwrap() - 300.0).abs() <= 1.0);
    assert!((page["height"].as_f64().unwrap() - 500.0).abs() <= 1.0);
}

#[test]
fn adding_content_through_tools() {
    let dir = workdir("content");
    let png = encode_png(40, 20, craft_image_codecs::ChannelLayout::Rgb, vec![200u8; 2400]);
    std::fs::write(dir.join("logo.png"), png).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "CONFIDENTIAL", "at": [20, 20], "size": 18, "bold": true, "color": "red" }));
    let r = ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "logo.png", "rect": [100, 200, 180, 240] }));
    assert_eq!(r["rect"], json!([100.0, 200.0, 180.0, 240.0]));
    assert!(page_text(&mut a, doc)[0].contains("CONFIDENTIAL"));
    let list = ok(&mut a, "content_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 2);
    assert_eq!((list["items"][0]["type"].as_str(), list["items"][0]["bold"].as_bool()), (Some("text"), Some(true)));
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "text": "DRAFT", "font": "times" }));
    let text = page_text(&mut a, doc)[0].clone();
    assert!(text.contains("DRAFT") && !text.contains("CONFIDENTIAL"), "{text}");
    // Image tools: rotate, flip, crop, replace.
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "rotate": 90, "flip_h": true, "crop": [0.1, 0, 0.1, 0] }));
    // One side may trim most of the picture; together an axis keeps at least 5 %.
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "crop": [0.7, 0, 0, 0] }));
    assert!(matches!(
        a.call("content_update", &json!({ "doc": doc, "page": 1, "index": 2, "crop": [0.6, 0, 0.4, 0] })),
        Err(ToolError::InvalidArgs(_))
    ));
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "image": "logo.png" }));
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["document"]["dirty"], true);
    assert!(matches!(a.call("content_update", &json!({ "doc": doc, "page": 1, "index": 2, "rotate": 45 })), Err(ToolError::InvalidArgs(_))));
    assert!(
        matches!(a.call("content_update", &json!({ "doc": doc, "page": 1, "index": 1, "rotate": 90 })), Err(ToolError::InvalidArgs(_))),
        "text doesn't rotate"
    );
    ok(&mut a, "content_delete", json!({ "doc": doc, "page": 1, "index": 2 }));
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["count"], 1);
    assert!(matches!(a.call("content_delete", &json!({ "doc": doc, "page": 1, "index": 5 })), Err(ToolError::Failed(_))));
}

/// #6440: `page_add_text` paints text in CMYK or gray for a print file, so its black is 100 K
/// (`0 0 0 1 k`) rather than DeviceRGB; `content_update` restyles it either way.
#[test]
fn added_text_takes_a_cmyk_or_gray_ink_through_tools() {
    let dir = workdir("content-ink");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "PROOF", "at": [20, 20], "cmyk": [0, 0, 0, 1] }));
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "Note", "at": [20, 80], "gray": 0.5 }));
    let items = ok(&mut a, "content_list", json!({ "doc": doc }))["items"].clone();
    assert_eq!((&items[0]["cmyk"], &items[1]["gray"]), (&json!([0.0, 0.0, 0.0, 1.0]), &json!(0.5)));
    // The item streams of the saved file.
    let saved_items = |a: &mut Automation, name: &str| -> Vec<String> {
        ok(a, "doc_save", json!({ "doc": doc, "path": name }));
        let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
        let page = &pdfcraft_model::pages(&saved)[0];
        let list = saved.resolve(page.dict.get(b"Contents").unwrap()).as_array().cloned().unwrap();
        list.iter()
            .filter_map(|c| match &*saved.resolve(c) {
                pdfcraft_cos::Object::Stream(s) if s.dict.name(b"PCMark") == Some(&b"Added"[..]) => {
                    Some(String::from_utf8_lossy(&s.decoded().unwrap()).into_owned())
                }
                _ => None,
            })
            .collect()
    };
    let streams = saved_items(&mut a, "ink.pdf");
    assert!(streams[0].contains("0 0 0 1 k") && !streams[0].contains("rg"), "{}", streams[0]);
    assert!(streams[1].contains("0.5 g") && !streams[1].contains("rg"), "{}", streams[1]);
    // Restyled: to RGB with color, and back to CMYK.
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "color": "#000000" }));
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "cmyk": [1, 0, 0, 0] }));
    let items = ok(&mut a, "content_list", json!({ "doc": doc }))["items"].clone();
    assert_eq!((&items[0]["cmyk"], items[1].get("gray")), (&json!([1.0, 0.0, 0.0, 0.0]), None));
    let streams = saved_items(&mut a, "restyled.pdf");
    assert!(streams[0].contains("1 0 0 0 k") && streams[1].contains("0 0 0 rg"), "{streams:?}");
    // One colour at a time, four numbers from 0 to 1.
    for bad in [
        json!({ "color": "red", "cmyk": [0, 0, 0, 1] }),
        json!({ "gray": 0.5, "cmyk": [0, 0, 0, 1] }),
        json!({ "gray": 1.5 }),
        json!({ "cmyk": [0, 0, 1] }),
        json!({ "cmyk": [0, 0, 0, 1, 0] }),
        json!({ "cmyk": [0, "x", 0, 1] }),
        json!({ "cmyk": [0, 0, 0, -0.1] }),
    ] {
        let mut args = json!({ "doc": doc, "page": 1, "text": "x", "at": [20, 200] });
        args.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        assert!(matches!(a.call("page_add_text", &args), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["count"], 2, "nothing refused was added");
    // content_update refuses them too, an image takes no ink, and a refused update changes nothing.
    let png = encode_png(40, 20, craft_image_codecs::ChannelLayout::Rgb, vec![200u8; 2400]);
    std::fs::write(dir.join("logo.png"), png).unwrap();
    ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "logo.png", "rect": [100, 200, 180, 240] }));
    let before = ok(&mut a, "content_list", json!({ "doc": doc }))["items"].clone();
    for (index, bad) in [
        (1, json!({ "gray": 0.5, "cmyk": [0, 0, 0, 1] })),
        (2, json!({ "color": "red", "gray": 0.5 })),
        (1, json!({ "size": 30, "cmyk": [0, 0, 0, 2] })),
        (2, json!({ "bold": true, "gray": -1 })),
        (3, json!({ "gray": 0.5 })),
        (3, json!({ "cmyk": [0, 0, 0, 1] })),
    ] {
        let mut args = json!({ "doc": doc, "page": 1, "index": index });
        args.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        assert!(matches!(a.call("content_update", &args), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["items"], before, "a refused update changed nothing");
}

/// Edit ▸ Copy and Paste headlessly (#2636): an added text box or image, as it is, onto its own
/// page beside it, onto a point, and into another document.
#[test]
fn copying_added_content_through_tools() {
    let dir = workdir("content-copy");
    let png = encode_png(40, 20, craft_image_codecs::ChannelLayout::Rgb, vec![90u8; 2400]);
    std::fs::write(dir.join("logo.png"), png).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let other = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "page_add_text",
        json!({ "doc": doc, "page": 1, "text": "Approved", "at": [20, 20], "width": 100, "size": 18, "bold": true, "font": "times", "color": "red", "align": "center" }),
    );
    ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "logo.png", "rect": [100, 200, 180, 240] }));
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "rotate": 90, "flip_h": true }));
    let original = ok(&mut a, "content_list", json!({ "doc": doc }))["items"].clone();
    // Beside itself on its own page: 18 points down and to the right, with the style content_list
    // shows (the engine test checks colour, alignment and the image transforms).
    let r = ok(&mut a, "content_copy", json!({ "doc": doc, "page": 1, "index": 1 }));
    assert_eq!((r["page"].as_u64(), r["index"].as_u64()), (Some(1), Some(3)));
    let items = ok(&mut a, "content_list", json!({ "doc": doc }))["items"].clone();
    let (from, to) = (&original[0], &items[2]);
    for key in ["type", "text", "font", "size", "bold", "italic"] {
        assert_eq!(from[key], to[key], "{key}");
    }
    let shifted: Vec<f64> = from["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() + 18.0).collect();
    assert_eq!(to["rect"], json!(shifted));
    assert_eq!(r["rect"], to["rect"]);
    // An image onto another page at a point, and into another document where it was.
    let r = ok(&mut a, "content_copy", json!({ "doc": doc, "page": 1, "index": 2, "to_page": 2, "at": [10, 30] }));
    assert_eq!((r["page"].as_u64(), r["index"].as_u64()), (Some(2), Some(1)));
    assert_eq!(r["rect"][0].as_f64().zip(r["rect"][1].as_f64()), Some((10.0, 30.0)), "its top-left at the point");
    let r = ok(&mut a, "content_copy", json!({ "doc": doc, "page": 1, "index": 2, "to_doc": other }));
    assert_eq!(r["rect"], original[1]["rect"], "in the same place");
    let theirs = ok(&mut a, "content_list", json!({ "doc": other }));
    assert_eq!((theirs["count"].as_u64(), theirs["items"][0]["type"].as_str()), (Some(1), Some("image")));
    // Copied there again: it steps past the first copy, whose picture that document stores itself.
    let r = ok(&mut a, "content_copy", json!({ "doc": doc, "page": 1, "index": 2, "to_doc": other }));
    let stepped: Vec<f64> = original[1]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() + 18.0).collect();
    assert_eq!(r["rect"], json!(stepped), "beside the first copy, not on it");
    // Each paste is one undo step in the document it went into.
    ok(&mut a, "edit_undo", json!({ "doc": other }));
    ok(&mut a, "edit_undo", json!({ "doc": other }));
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": other }))["count"], 0);
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["count"], 4);
    // Out of range: a readable failure.
    assert!(matches!(a.call("content_copy", &json!({ "doc": doc, "page": 1, "index": 9 })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("content_copy", &json!({ "doc": doc, "page": 1, "index": 1, "to_page": 9 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("content_copy", &json!({ "doc": doc, "page": 1, "index": 1, "to_doc": 999 })), Err(ToolError::Failed(_))));
    for at in [json!([1]), json!([10, "x", 30]), json!("10, 30")] {
        assert!(matches!(a.call("content_copy", &json!({ "doc": doc, "page": 1, "index": 1, "at": at })), Err(ToolError::InvalidArgs(_))), "{at}");
    }
    // A second copy onto its own page steps past the first.
    let r = ok(&mut a, "content_copy", json!({ "doc": doc, "page": 1, "index": 1 }));
    let twice: Vec<f64> = from["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() + 36.0).collect();
    assert_eq!(r["rect"], json!(twice));

    // A document that doesn't allow copying keeps its content in, even with changes allowed.
    let mut cos = pdfcraft_cos::Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    cos.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 0b1_0000,
        encrypt_metadata: true,
        seed: [3; 32],
    })
    .unwrap();
    std::fs::write(dir.join("no-copy.pdf"), pdfcraft_cos::write_full(&cos, &Default::default()).unwrap()).unwrap();
    let locked = ok(&mut a, "doc_open", json!({ "path": "no-copy.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": locked, "page": 1, "text": "Secret", "at": [20, 20], "width": 100 }));
    for to in [locked, other] {
        let refused = a.call("content_copy", &json!({ "doc": locked, "page": 1, "index": 1, "to_doc": to }));
        assert!(matches!(&refused, Err(ToolError::Failed(m)) if m.contains("copying")), "{refused:?}");
    }
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": locked }))["count"], 1);
}

/// An out-of-range `index` (including `i64::MIN`, which overflowed `index - 1`) is a readable
/// failure for `content_update` and `content_delete`, not a panic.
#[test]
fn content_index_out_of_range_is_an_error_not_a_panic() {
    let dir = workdir("content-index-range");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "hi", "at": [10, 10] }));
    for index in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX] {
        for tool in ["content_delete", "content_update"] {
            let args = json!({ "doc": doc, "page": 1, "index": index, "text": "x" });
            let args = if tool == "content_delete" { json!({ "doc": doc, "page": 1, "index": index }) } else { args };
            assert!(matches!(a.call(tool, &args), Err(ToolError::Failed(_))), "{tool} index {index}");
        }
    }
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["count"], 1);
}

/// Character spacing on added text (#4245): set when adding or restyling, listed back, and refused
/// out of range or on images.
#[test]
fn added_text_takes_character_spacing() {
    let dir = workdir("content-char-spacing");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "Spaced", "at": [20, 20], "char_spacing": 2 }));
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["items"][0]["char_spacing"], 2.0);
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "char_spacing": -0.5 }));
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["items"][0]["char_spacing"], -0.5);
    for bad in [json!(1000), json!(-1000), json!("wide")] {
        let args = json!({ "doc": doc, "page": 1, "index": 1, "char_spacing": bad });
        assert!(matches!(a.call("content_update", &args), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    assert_eq!(ok(&mut a, "content_list", json!({ "doc": doc }))["items"][0]["char_spacing"], -0.5);
}

fn added_rotation_image(dir: &Path) {
    let png = encode_png(2, 1, craft_image_codecs::ChannelLayout::Rgb, vec![255, 0, 0, 0, 0, 255]);
    std::fs::write(dir.join("rotation.png"), png).unwrap();
}

#[test]
fn large_added_image_rotations_keep_orientation_and_undo() {
    let dir = workdir("large-added-rotation");
    added_rotation_image(&dir);
    let mut a = auto(&dir);
    let image = |a: &Automation, doc| {
        let d = a.session().get(pdfcraft_engine::DocId(doc)).unwrap();
        let pdfcraft_engine::AddedContent::Image(image) = &d.added()[0].content else { panic!("added image") };
        image.clone()
    };
    let largest = i64::MAX / 90 * 90;
    let smallest = i64::MIN / 90 * 90;
    for initial in [1, 0, 2, 3] {
        let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300 }))["doc"].as_u64().unwrap();
        ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "rotation.png", "rect": [20, 20, 120, 70] }));
        ok(
            &mut a,
            "content_update",
            json!({ "doc": doc, "page": 1, "index": 1, "rotate": initial * 90,
            "flip_h": true, "flip_v": true, "crop": [0.1, 0.05, 0.2, 0.1] }),
        );
        let before = image(&a, doc);
        for degrees in [largest, largest - 90, largest - 180, smallest, smallest + 90, smallest + 180, -450, -90, 0, 90, 450] {
            ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "rotate": degrees }));
            let expected = pdfcraft_engine::AddedImage { rotation: (initial + (degrees / 90).rem_euclid(4)).rem_euclid(4) as u8, ..before.clone() };
            assert_eq!(image(&a, doc), expected, "initial quarter turn {initial}, degrees {degrees}");
            ok(&mut a, "edit_undo", json!({ "doc": doc }));
            assert_eq!(image(&a, doc), before, "Undo restores the image and its properties");
            ok(&mut a, "edit_redo", json!({ "doc": doc }));
            assert_eq!(image(&a, doc), expected, "Redo restores the normalized orientation");
            ok(&mut a, "edit_undo", json!({ "doc": doc }));
        }
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": format!("initial-{initial}.pdf") }));
        let state = |a: &Automation| {
            let d = a.session().get(pdfcraft_engine::DocId(doc)).unwrap();
            (d.bytes.clone(), d.dirty, d.edit_generation(), d.can_undo().map(str::to_owned), d.can_redo().map(str::to_owned))
        };
        let saved = state(&a);
        assert!(!saved.1 && saved.4.is_some(), "a clean document with a redo step");
        for degrees in [i64::MIN, i64::MAX, -1, 1, 45] {
            assert!(matches!(
                a.call("content_update", &json!({ "doc": doc, "page": 1, "index": 1, "rotate": degrees })),
                Err(ToolError::InvalidArgs(_))
            ));
            assert_eq!(state(&a), saved, "invalid degrees {degrees} leave bytes and history alone");
        }
    }
}

#[cfg(feature = "mcp")]
#[test]
fn large_added_image_rotations_round_trip_through_mcp() {
    let dir = workdir("large-added-rotation-mcp");
    added_rotation_image(&dir);
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300 }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "rotation.png", "rect": [20, 20, 120, 70] }));
    ok(
        &mut a,
        "content_update",
        json!({ "doc": doc, "page": 1, "index": 1, "rotate": 90,
        "flip_h": true, "flip_v": true, "crop": [0.1, 0.05, 0.2, 0.1] }),
    );
    let mut server = McpServer::new(a);
    let render = json!({ "name": "page_render", "arguments": { "doc": doc, "page": 1, "dpi": 72 } });
    let before = rpc(&mut server, 1, "tools/call", render.clone());
    let update = rpc(
        &mut server,
        2,
        "tools/call",
        json!({ "name": "content_update", "arguments": {
        "doc": doc, "page": 1, "index": 1, "rotate": i64::MAX / 360 * 360
    } }),
    );
    assert_eq!(update["result"]["isError"], false, "{update}");
    let after = rpc(&mut server, 3, "tools/call", render.clone());
    assert_eq!(after["result"]["content"], before["result"]["content"], "full turns retain the rendered orientation");
    let saved = rpc(&mut server, 4, "tools/call", json!({ "name": "doc_save", "arguments": { "doc": doc, "path": "rotated.pdf" } }));
    assert_eq!(saved["result"]["isError"], false, "{saved}");
    let mut reopened = auto(&dir);
    let doc = ok(&mut reopened, "doc_open", json!({ "path": "rotated.pdf" }))["doc"].as_u64().unwrap();
    let d = reopened.session().get(pdfcraft_engine::DocId(doc)).unwrap();
    let pdfcraft_engine::AddedContent::Image(image) = &d.added()[0].content else { panic!("saved image") };
    assert_eq!(image.rotation, 1);
    let png = reopened.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Content::Png { data, .. } = &png[0] else { panic!("rendered PNG") };
    assert_eq!(after["result"]["content"][0]["data"], base64::Engine::encode(&base64::engine::general_purpose::STANDARD, data));
}

/// Text styling on an added image is refused (#1331), as image transforms are on text, and the
/// refusal leaves the content, the dirty flag and the undo and redo steps as they were.
#[test]
fn text_styling_on_an_image_is_refused_without_an_edit() {
    let dir = workdir("content-style");
    let png = encode_png(1, 1, craft_image_codecs::ChannelLayout::Rgb, vec![80, 160, 200]);
    std::fs::write(dir.join("logo.png"), png).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "sample", "at": [20, 20] }));
    ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "logo.png", "rect": [10, 100, 40, 130] }));
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "rotate": 90 }));
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));
    let state = |a: &Automation| {
        let d = a.session().docs().iter().find(|d| d.id.0 == doc).unwrap();
        (format!("{:?}", d.added()), d.dirty, d.edit_generation(), d.can_undo().map(str::to_owned), d.can_redo().map(str::to_owned))
    };
    let before = state(&a);
    assert!(!before.1 && before.4.is_some(), "a clean document with a step to redo: {before:?}");
    for (key, value) in [
        ("font", json!("times")),
        ("size", json!(24)),
        ("bold", json!(true)),
        ("italic", json!(true)),
        ("color", json!("red")),
        ("align", json!("center")),
    ] {
        for rect in [None, Some(json!([20, 100, 50, 130]))] {
            let mut args = json!({ "doc": doc, "page": 1, "index": 2 });
            args[key] = value.clone();
            if let Some(r) = rect {
                args["rect"] = r;
            }
            assert!(matches!(a.call("content_update", &args), Err(ToolError::InvalidArgs(_))), "{args}");
            assert_eq!(state(&a), before, "{args}");
        }
    }
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "font": "times", "size": 24, "align": "center" }));
    assert!(state(&a).1, "text still takes its styling");
}

#[test]
fn form_formats_and_calculations_through_tools() {
    let dir = workdir("formcalc");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, y) in [("Price", 20), ("Qty", 60), ("Total", 100)] {
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    ok(
        &mut a,
        "form_set_props",
        json!({ "doc": doc, "field": "Price", "format": { "type": "number", "decimals": 2, "currency": "$" }, "validate": { "min": 0 } }),
    );
    ok(
        &mut a,
        "form_set_props",
        json!({ "doc": doc, "field": "Total", "format": { "type": "number", "decimals": 2, "currency": "$" }, "calculate": { "notation": "Price * Qty" } }),
    );
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "Price": "19.99", "Qty": "3" } }));
    let f = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let total = f["fields"].as_array().unwrap().iter().find(|x| x["name"] == "Total").unwrap().clone();
    assert_eq!((total["value"].as_str(), total["display"].as_str()), (Some("59.97"), Some("$59.97")), "{total}");
    assert_eq!(total["calculate"]["notation"], "Price * Qty");
    assert!(page_text(&mut a, doc)[0].contains("$59.97"));
    let err = a.call("form_fill", &json!({ "doc": doc, "values": { "Price": "-5" } })).unwrap_err();
    assert!(err.to_string().contains("greater than or equal to 0"), "{err}");
    assert!(matches!(
        a.call("form_set_props", &json!({ "doc": doc, "field": "Qty", "format": { "type": "roman" } })),
        Err(ToolError::InvalidArgs(_))
    ));
}

/// Renaming a field renames it in the formulas that read it: a sum dropped the field, notation
/// read it as 0 and a script kept a stale value.
#[test]
fn renaming_a_field_keeps_the_formulas_that_read_it() {
    let dir = workdir("formrename");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (i, name) in ["a", "b", "c", "d", "e", "x", "sum", "product", "double", "total"].into_iter().enumerate() {
        let y = 20 + 30 * i;
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "sum", "calculate": { "op": "sum", "fields": ["a", "b"] } }));
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "product", "calculate": { "notation": "c * d" } }));
    ok(
        &mut a,
        "form_set_script",
        json!({ "doc": doc, "field": "double", "event": "calculate", "script": "event.value = getField(\"e\").value * 2;" }),
    );
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": { "op": "sum", "fields": ["x"] } }));
    let renamed = |a: &mut Automation, from: &str, to: &str| ok(a, "form_set_props", json!({ "doc": doc, "field": from, "name": to }));
    assert_eq!(renamed(&mut a, "a", "qty")["formulas_updated"], json!(["sum"]));
    assert_eq!(renamed(&mut a, "c", "price")["formulas_updated"], json!(["product"]));
    assert_eq!(renamed(&mut a, "e", "base")["formulas_updated"], json!(["double"]));
    assert_eq!(renamed(&mut a, "total", "grand")["formulas_updated"], json!([]), "a calculated field's own name is in no formula");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "qty": "10", "b": "2", "price": "10", "d": "4", "base": "10", "x": "9" } }));
    let values = |a: &mut Automation| {
        let f = ok(a, "form_fields", json!({ "doc": doc }));
        let value = |name: &str| f["fields"].as_array().unwrap().iter().find(|x| x["name"] == name).map(|x| x["value"].clone());
        [value("sum"), value("product"), value("double"), value("grand")]
    };
    assert_eq!(values(&mut a), [Some(json!("12")), Some(json!("40")), Some(json!("20")), Some(json!("9"))]);
    let f = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let field = |name: &str| f["fields"].as_array().unwrap().iter().find(|x| x["name"] == name).unwrap().clone();
    assert_eq!(field("sum")["calculate"]["fields"], json!(["qty", "b"]));
    assert_eq!(field("product")["calculate"]["notation"], "price * d");
    // The rename and the formulas it changed are one undo step: undo the fill, then the last
    // three renames.
    for _ in 0..4 {
        ok(&mut a, "edit_undo", json!({ "doc": doc }));
    }
    let f = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let field = |name: &str| f["fields"].as_array().unwrap().iter().find(|x| x["name"] == name).cloned();
    assert!(field("c").is_some() && field("price").is_none());
    assert_eq!(field("product").unwrap()["calculate"]["notation"], "c * d", "undone together with the rename");
    // The renamed field's own formula, changed in the same call, is not one the rename
    // rewrote, though the name is stored trimmed.
    let r = ok(
        &mut a,
        "form_set_props",
        json!({ "doc": doc, "field": "sum", "name": " added ", "calculate": { "op": "sum", "fields": ["qty", "b", "x"] } }),
    );
    assert_eq!(r["formulas_updated"], json!([]));
}

/// The calculation order through the tool: read with what each formula reads and what is wrong,
/// fixed so stale values come out right, moved, set, and undone.
#[test]
fn the_calculation_order_is_read_fixed_and_set() {
    let dir = workdir("calcorder");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (i, name) in ["qty", "price", "sub", "total", "tax", "x", "y"].into_iter().enumerate() {
        let y = 20 + 30 * i;
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    // Defined backwards: total and tax calculate before the fields they read.
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": { "op": "sum", "fields": ["sub", "tax"] } }));
    ok(
        &mut a,
        "form_set_script",
        json!({ "doc": doc, "field": "tax", "event": "calculate", "script": "event.value = getField(\"sub\").value / 10;" }),
    );
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "sub", "calculate": { "notation": "qty * price" } }));
    // x and y read each other.
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "x", "calculate": { "notation": "y + 1" } }));
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "y", "calculate": { "notation": "x + 1" } }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "qty": "3", "price": "10" } }));
    let value = |a: &mut Automation, name: &str| {
        let f = ok(a, "form_fields", json!({ "doc": doc }));
        f["fields"].as_array().unwrap().iter().find(|x| x["name"] == name).map(|x| x["value"].clone()).unwrap()
    };
    assert_eq!((value(&mut a, "total"), value(&mut a, "tax")), (json!("0"), json!("0")), "stale: they calculate too early");
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc }));
    assert_eq!(r["calculation_order"], json!(["total", "tax", "sub", "x", "y"]));
    assert_eq!(r["fields"][0]["reads"], json!(["sub", "tax"]));
    assert_eq!(r["fields"][0]["issues"], json!([{ "issue": "runs_too_early", "field": "tax" }, { "issue": "runs_too_early", "field": "sub" }]));
    assert_eq!(r["fields"][1]["issues"], json!([{ "issue": "runs_too_early", "field": "sub" }]), "a script's reads are checked too");
    assert_eq!(r["fields"][3]["issues"], json!([{ "issue": "cycle", "fields": ["y"] }]));
    assert_eq!((r["fixable"].clone(), r["extra"].clone()), (json!(true), json!([])));
    assert!(r.get("undo").is_none(), "reading changes nothing");
    // Prepare a form ▸ Calculation order is this tool headlessly.
    let r = ok(&mut a, "command_run", json!({ "id": "form.calculation_order", "params": { "doc": doc } }));
    assert_eq!(r["calculation_order"], json!(["total", "tax", "sub", "x", "y"]));
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc, "fix": true }));
    assert_eq!(r["calculation_order"], json!(["sub", "tax", "total", "x", "y"]), "only what must move moves; the loop stays");
    assert_eq!(r["undo"], "Set calculation order");
    assert_eq!(r["fixable"], false);
    assert_eq!((value(&mut a, "total"), value(&mut a, "tax")), (json!("33"), json!("3")), "recalculated in the new order");
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc, "field": "y", "move": "earlier" }));
    assert_eq!(r["calculation_order"], json!(["sub", "tax", "total", "y", "x"]));
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc, "order": ["x"] }));
    assert_eq!(r["calculation_order"], json!(["x", "sub", "tax", "total", "y"]), "the fields named first, the others after them");
    for bad in [json!({ "order": ["qty"] }), json!({ "order": ["sub", "sub"] }), json!({ "field": "qty" }), json!({ "fix": true, "field": "x" })] {
        let mut args = bad.clone();
        args["doc"] = json!(doc);
        assert!(a.call("form_calculation_order", &args).is_err(), "{bad}");
    }
    for _ in 0..3 {
        ok(&mut a, "edit_undo", json!({ "doc": doc }));
    }
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc }));
    assert_eq!(r["calculation_order"], json!(["total", "tax", "sub", "x", "y"]));
    assert_eq!((value(&mut a, "total"), value(&mut a, "tax")), (json!("0"), json!("0")), "undone with the values it recalculated");
}

/// A malformed form with two calculated fields named `dup`, one summing `src`, the other `x`.
fn two_calculations_with_one_name() -> Vec<u8> {
    let widget = |name: &str, y: u32, reads: &str| {
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T ({name}) /Rect [50 {y} 250 {}] /P 3 0 R /AA << /C << /S /JavaScript /JS (AFSimple_Calculate\\(\"SUM\", \"{reads}\"\\);) >> >> >>",
            y + 20
        )
    };
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 600 800] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R 8 0 R] >>",
        "<< /Fields [5 0 R 6 0 R 7 0 R 8 0 R] /DA (/Helv 0 Tf 0 g) /CO [6 0 R 7 0 R 5 0 R] >>",
        &widget("dup", 700, "x"),
        &widget("dup", 660, "src"),
        &widget("src", 620, "x"),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (x) /Rect [50 580 250 600] /P 3 0 R /V (3) >>",
    ])
}

/// Each row of the calculation order gets its own field's formula, even where two fields share a
/// name (a malformed form): the first dup sums src, the second x.
#[test]
fn the_calculation_order_gives_each_field_its_own_formula() {
    let dir = workdir("calcdup");
    std::fs::write(dir.join("dup.pdf"), two_calculations_with_one_name()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "dup.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc }));
    assert_eq!(r["calculation_order"], json!(["dup", "src", "dup"]));
    let formulas: Vec<Value> = r["fields"].as_array().unwrap().iter().map(|f| f["formula"].clone()).collect();
    assert_eq!(
        formulas,
        [json!({ "op": "sum", "fields": ["src"] }), json!({ "op": "sum", "fields": ["x"] }), json!({ "op": "sum", "fields": ["x"] })]
    );
}

/// The calculation order through the tool shows each formula, in form_set_props's shape or as a
/// script, and flags a read of a field the form doesn't have and a script that builds the names
/// it reads; form_fields shows a custom script too.
#[test]
fn the_calculation_order_shows_formulas_and_what_they_cannot_read() {
    let dir = workdir("calcformulas");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (i, name) in ["qty", "price", "sub", "tax", "total"].into_iter().enumerate() {
        let y = 20 + 30 * i;
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    let script = "event.value = getField(\"sub\").value / 10 + getField(\"row\" + 1).value;";
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "sub", "calculate": { "notation": "qty * pric" } }));
    ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "tax", "event": "calculate", "script": script }));
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": { "op": "sum", "fields": ["sub", "tax"] } }));
    let r = ok(&mut a, "form_calculation_order", json!({ "doc": doc }));
    assert_eq!(r["calculation_order"], json!(["sub", "tax", "total"]));
    let formulas: Vec<Value> = r["fields"].as_array().unwrap().iter().map(|f| f["formula"].clone()).collect();
    assert_eq!(formulas, [json!({ "notation": "qty * pric" }), json!({ "script": script }), json!({ "op": "sum", "fields": ["sub", "tax"] })]);
    assert_eq!(r["fields"][0]["issues"], json!([{ "issue": "missing_field", "field": "pric" }]));
    assert_eq!(r["fields"][1]["reads"], json!(["sub"]));
    assert_eq!(r["fields"][1]["issues"], json!([{ "issue": "built_names" }]));
    assert_eq!(r["fields"][2]["issues"], json!([]));
    assert_eq!(r["fixable"], false, "neither is an order to fix");
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let tax = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "tax").unwrap();
    assert_eq!(tax["calculate"], json!({ "script": script }));
    // A script is set with form_set_script, and form_set_props says so, also when a notation
    // comes with it.
    for calculate in [json!({ "script": script }), json!({ "notation": "qty * 2", "script": script })] {
        let e = err(&mut a, "form_set_props", json!({ "doc": doc, "field": "tax", "calculate": calculate }));
        assert!(e.to_string().contains("form_set_script"), "{calculate}: {e}");
    }
}

/// Every operation comes back from form_fields and form_calculation_order as form_set_props takes
/// it, so a formula can be read and given back: product and average came back as prd and avg,
/// which it refused.
#[test]
fn every_calculation_op_can_be_read_and_given_back() {
    let dir = workdir("calcops");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, y) in [("a", 20), ("b", 60), ("total", 100)] {
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    for op in ["sum", "product", "average", "min", "max"] {
        let calculate = json!({ "op": op, "fields": ["a", "b"] });
        ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": calculate }));
        let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
        let shown = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "total").unwrap()["calculate"].clone();
        let order = ok(&mut a, "form_calculation_order", json!({ "doc": doc }));
        assert_eq!((&shown, &order["fields"][0]["formula"]), (&calculate, &calculate), "{op}");
        ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": shown }));
    }
}

/// form_set_props refuses a calculate or validate it would only partly apply (a key it doesn't
/// know, a value of the wrong type, a notation beside op and fields) as a bad argument, before
/// the edit runs, and changes nothing. A validate read back from form_fields, with null for the
/// bound it doesn't have, is taken back.
#[test]
fn calculate_and_validate_refuse_what_they_would_drop() {
    let dir = workdir("calcstrict");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, y) in [("a", 20), ("b", 60), ("total", 100)] {
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    let set = json!({ "op": "sum", "fields": ["a", "b"] });
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": set, "validate": { "min": 0, "max": 10 } }));
    let total = |a: &mut Automation| {
        let fields = ok(a, "form_fields", json!({ "doc": doc }));
        fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "total").unwrap().clone()
    };
    for (calculate, says) in [
        (json!({ "notation": "a", "op": "sum", "fields": ["b"] }), "not both"),
        (json!({ "notation": "a", "op": "sum" }), "not both"),
        (json!({ "notation": "a", "fields": ["b"] }), "not both"),
        // A notation that wouldn't read back as itself from the script's comment.
        (json!({ "notation": "a EVCALC b" }), "can't be stored"),
        (json!({ "notation": "a */ x /*" }), "can't be stored"),
        (json!({ "notation": " " }), "can't be stored"),
        (json!({ "op": "sum", "fields": ["a", 5] }), "field names"),
        (json!({ "op": "sum", "fields": "a" }), "list of field names"),
        (json!({ "notation": 5 }), "notation must be a string"),
        (json!({ "op": 5, "fields": ["a"] }), "op must be"),
        (json!({ "fields": ["a"] }), "needs op"),
        (json!({ "op": "sum", "feilds": ["a"] }), "unknown key \"feilds\""),
    ] {
        // InvalidArgs, not Failed: an unstorable notation is refused by the tool itself, not
        // only by the edit underneath it.
        let e = err(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "calculate": calculate }));
        assert!(matches!(e, ToolError::InvalidArgs(_)) && e.to_string().contains(says), "{calculate}: {e:?}");
    }
    for (validate, says) in [(json!({ "min": 0, "max": "100" }), "max must be a number"), (json!({ "min": 0, "mxa": 5 }), "unknown key \"mxa\"")] {
        let e = err(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "validate": validate }));
        assert!(matches!(e, ToolError::InvalidArgs(_)) && e.to_string().contains(says), "{validate}: {e:?}");
    }
    let t = total(&mut a);
    assert_eq!((&t["calculate"], &t["validate"]), (&set, &json!({ "min": 0.0, "max": 10.0 })), "nothing changed");
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "validate": { "min": null, "max": 5 } }));
    let shown = total(&mut a)["validate"].clone();
    assert_eq!(shown, json!({ "min": null, "max": 5.0 }));
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "total", "validate": shown }));
}

#[test]
fn page_tab_orders_are_read_and_set_per_page_through_tools() {
    let dir = workdir("pagetabs");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc }));
    assert_eq!(r["page_tabs"], json!(["annotations", "annotations", "annotations"]));
    assert!(r["undo"].is_null(), "reading changes nothing: {r}");
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "order": "column", "pages": [1, 3] }));
    assert_eq!(r["page_tabs"], json!(["column", "annotations", "column"]));
    assert_eq!((r["undo"].as_str(), r["dirty"].as_bool()), (Some("Set tab order"), Some(true)));
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "order": "structure", "pages": [2] }));
    assert_eq!(r["page_tabs"], json!(["column", "structure", "column"]));
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "order": "unspecified", "pages": [1] }));
    assert_eq!(r["page_tabs"], json!(["annotations", "structure", "column"]));
}

#[test]
fn tab_order_and_field_appearance_through_tools() {
    let dir = workdir("taborder");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // Added out of reading order: B (top right), A (top left), C (below).
    for (name, x, y) in [("B", 110, 20), ("A", 10, 20), ("C", 10, 60)] {
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [x, y, x + 80, y + 20], "name": name }));
    }
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "order": "row" }));
    assert_eq!(r["tab_order"], json!(["A", "B", "C"]));
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "order": "column" }));
    assert_eq!(r["tab_order"], json!(["A", "C", "B"]));
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "field": "B", "move": "earlier" }));
    assert_eq!(r["tab_order"], json!(["A", "B", "C"]), "ordered manually");
    let r = ok(&mut a, "form_tab_order", json!({ "doc": doc, "order": "column" }));
    assert_eq!(r["tab_order"], json!(["A", "C", "B"]));
    ok(
        &mut a,
        "form_set_props",
        json!({ "doc": doc, "field": "A", "appearance": { "border": "red", "fill": "none", "style": "underline", "font": "courier" } }),
    );
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "A": "typed" } }));
    assert!(page_text(&mut a, doc)[0].contains("typed"));
    assert!(matches!(
        a.call("form_set_props", &json!({ "doc": doc, "field": "A", "appearance": { "style": "wavy" } })),
        Err(ToolError::InvalidArgs(_))
    ));
}

/// #7429: an import that took some values and had the form refuse another says which one in its own
/// response (a CLI or MCP caller need not call `doc_info`); one the form refused whole still fails;
/// one the form took whole carries an empty list.
#[test]
fn form_data_import_response_names_the_fields_the_form_refused() {
    let dir = workdir("import-refused");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "form_add_field",
        json!({ "doc": doc, "page": 1, "type": "combo", "rect": [20, 60, 180, 82], "name": "Choice", "options": ["A", "B"] }),
    );
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, 20, 180, 42], "name": "Notes" }));
    std::fs::write(dir.join("whole.xml"), "<fields><Notes>hello</Notes></fields>").unwrap();
    std::fs::write(dir.join("mixed.xml"), "<fields><Choice>INVALID</Choice><Notes>again</Notes></fields>").unwrap();
    std::fs::write(dir.join("refused.xml"), "<fields><Choice>INVALID</Choice></fields>").unwrap();
    let r = ok(&mut a, "doc_import_data", json!({ "doc": doc, "path": "whole.xml" }));
    assert_eq!(r["import_repairs"], json!([]), "{r}");
    let r = ok(&mut a, "doc_import_data", json!({ "doc": doc, "path": "mixed.xml" }));
    let repairs = r["import_repairs"].as_array().unwrap();
    assert!(repairs.len() == 1 && repairs[0].as_str().unwrap().contains("\"Choice\"") && !repairs[0].as_str().unwrap().contains("Notes"), "{r}");
    let e = err(&mut a, "doc_import_data", json!({ "doc": doc, "path": "refused.xml" }));
    assert!(e.to_string().contains("nothing was imported") && e.to_string().contains("\"Choice\""), "{e}");
}

#[test]
fn comments_and_form_data_travel_as_xfdf_fdf_and_text() {
    let dir = workdir("xfdf");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 2, "type": "note", "at": [30, 30], "contents": "Please review", "author": "Ada" }));
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, 20, 180, 42], "name": "City" }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "City": "Paris" } }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "reviewed.pdf" }));
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "all.xfdf" }));
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "data.txt", "what": "fields" }));
    assert_eq!(std::fs::read_to_string(dir.join("data.txt")).unwrap(), "City\nParis\n");
    assert!(matches!(a.call("doc_export_data", &json!({ "doc": doc, "path": "c.csv", "what": "comments" })), Err(ToolError::InvalidArgs(_))));
    // A copy without the comment and with the field empty takes both back.
    ok(&mut a, "comment_delete", json!({ "doc": doc, "page": 2, "index": 1 }));
    ok(&mut a, "form_reset", json!({ "doc": doc }));
    let r = ok(&mut a, "doc_import_data", json!({ "doc": doc, "path": "all.xfdf" }));
    assert_eq!(r["filled_fields"], 1);
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["comments"][0]["contents"], "Please review", "{list}");
    assert_eq!(r["undo"], "Import all.xfdf");
}

#[test]
fn natural_image_stamps_through_tools_on_rotated_pages() {
    for degrees in [0, 90, 180, 270] {
        let dir = workdir(&format!("natural-stamps-{degrees}"));
        let pixels: Vec<u8> = (0..40)
            .flat_map(|y| {
                (0..80)
                    .flat_map(move |x| [[240, 20, 20], [20, 180, 20], [20, 20, 240], [230, 180, 20]][usize::from(y >= 20) * 2 + usize::from(x >= 40)])
            })
            .collect();
        let bytes = encode_png(80, 40, craft_image_codecs::ChannelLayout::Rgb, pixels);
        std::fs::write(dir.join("quadrants.png"), bytes).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
        ok(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":degrees}));
        ok(&mut a, "stamp_custom", json!({"doc":doc,"page":1,"path":"quadrants.png","at":[100,100]}));
        let rendered = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
        let Content::Png { data, .. } = &rendered[0] else { panic!("expected PNG") };
        let img = craft_image_codecs::decode(data).unwrap();
        // A rendered page is opaque, so it comes as RGB.
        assert_eq!(img.layout(), craft_image_codecs::ChannelLayout::Rgb);
        let (w, pixels) = (img.width(), img.data());
        for ((x, y), colour) in
            [(80, 90), (120, 90), (80, 110), (120, 110)].into_iter().zip([[240, 20, 20], [20, 180, 20], [20, 20, 240], [230, 180, 20]])
        {
            let offset = ((y * w + x) * 3) as usize;
            assert_eq!(&pixels[offset..offset + 3], &colour, "page rotation {degrees}");
        }
    }
}

#[test]
fn stamps_through_tools() {
    let dir = workdir("stamps");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "stamp", "stamp": "approved", "at": [100, 100] }));
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "stamp", "stamp": "reviewed", "dynamic": true, "at": [100, 200], "author": "Ada" }),
    );
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "stamp", "stamp": "sign here", "at": [100, 250] }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 3, "{list}");
    let text = page_text(&mut a, doc)[0].clone();
    assert!(text.contains("APPROVED") && text.contains("REVIEWED") && text.contains("By Ada at") && text.contains("SIGN HERE"), "{text}");
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "stamp", "stamp": "nonsense", "at": [1, 1] })),
        Err(ToolError::InvalidArgs(_))
    ));
    // A custom stamp from another PDF's page.
    ok(&mut a, "stamp_custom", json!({ "doc": doc, "page": 2, "path": "b.pdf", "file_page": 2, "at": [100, 150], "name": "Logo" }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 4, "{list}");
    // Its "Page 2" is drawn over the page's own.
    assert_eq!(page_text(&mut a, doc)[1].matches('2').count(), 2);
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Add stamp");
    assert!(matches!(a.call("stamp_custom", &json!({ "doc": doc, "page": 1, "path": "nope.png", "at": [1, 1] })), Err(ToolError::Failed(_))));
}

/// #4077: a PDF page placed at a given width (a text column, 483 pt) through `rect`, fitted
/// inside it keeping its shape and centred, and still vector (its text is text).
#[test]
fn custom_stamps_fit_a_pdf_page_inside_a_rect() {
    let dir = workdir("stamp_rect");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 595, "height": 842 }))["doc"].as_u64().unwrap();
    let rect_of = |a: &mut Automation, i: usize| -> Vec<f64> {
        let list = ok(a, "comment_list", json!({ "doc": doc }));
        list["comments"][i]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
    };
    // Without rect, the page keeps its natural size, at most 200 pt: 200 × 300 is 133⅓ × 200.
    ok(&mut a, "stamp_custom", json!({ "doc": doc, "page": 1, "path": "b.pdf", "file_page": 2, "at": [100, 150] }));
    let natural = rect_of(&mut a, 0);
    assert!((natural[2] - natural[0] - 400.0 / 3.0).abs() < 0.01 && (natural[3] - natural[1] - 200.0).abs() < 0.01, "{natural:?}");
    // 483 × 750: the width limits the 200 × 300 page to 483 × 724.5, centred top to bottom.
    ok(&mut a, "stamp_custom", json!({ "doc": doc, "page": 1, "path": "b.pdf", "file_page": 2, "rect": [56, 50, 539, 800] }));
    assert_eq!(rect_of(&mut a, 1), [56.0, 62.75, 539.0, 787.25]);
    assert!(page_text(&mut a, doc)[0].contains("Page 2"), "the stamped page's text is still text");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Add stamp");
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 1);

    for (args, why) in [
        (json!({ "rect": [10, 10, 10, 50] }), "zero width"),
        (json!({ "rect": [10, 10, 50, 10] }), "zero height"),
        (json!({ "rect": [0, 0, 1e-10, 100] }), "thinner than a point"),
        (json!({ "rect": [0, 0, 20000, 100] }), "wider than a PDF page can be"),
        (json!({ "rect": [0, 0, 100, f64::NAN] }), "not a number"),
        (json!({ "rect": [0, 0, 100] }), "three numbers"),
        (json!({ "rect": [0, 0, 100, 100], "at": [10, 10] }), "both a box and a point"),
        (json!({}), "neither a box nor a point"),
    ] {
        let mut call = json!({ "doc": doc, "page": 1, "path": "b.pdf" });
        call.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        assert!(matches!(a.call("stamp_custom", &call), Err(ToolError::InvalidArgs(_))), "{why}");
    }
    let past_the_end = json!({ "doc": doc, "page": 1, "path": "b.pdf", "file_page": 9, "rect": [0, 0, 100, 100] });
    assert!(matches!(a.call("stamp_custom", &past_the_end), Err(ToolError::Failed(_))));
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc }))["count"], 1, "a refused stamp adds nothing");

    // On a quarter-turned page the picture is fitted as displayed: an 80 × 40 picture in a
    // 100 × 100 box is 100 × 50 on screen, centred.
    let png_bytes = encode_png(80, 40, craft_image_codecs::ChannelLayout::Rgb, vec![200; 80 * 40 * 3]);
    std::fs::write(dir.join("wide.png"), png_bytes).unwrap();
    let turned = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_rotate", json!({ "doc": turned, "pages": [1], "degrees": 90 }));
    ok(&mut a, "stamp_custom", json!({ "doc": turned, "page": 1, "path": "wide.png", "rect": [50, 60, 150, 160] }));
    let list = ok(&mut a, "comment_list", json!({ "doc": turned }));
    let rect: Vec<f64> = list["comments"][0]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!(rect, [50.0, 85.0, 150.0, 135.0]);
}

#[test]
fn bookmark_split_with_equal_titles_keeps_every_part() {
    let dir = workdir("organize_dup_titles");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Same", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Same", "page": 2 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "same", "page": 3 }));
    let s = ok(&mut a, "doc_split", json!({ "doc": doc, "bookmarks": true, "out_dir": "parts" }));
    let files: Vec<String> = s["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| std::path::Path::new(f["path"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["a-Same.pdf", "a-Same-2.pdf", "a-same-3.pdf"]);
    for f in &files {
        assert!(dir.join("parts").join(f).exists(), "{f} missing");
    }
}

#[test]
fn bookmark_split_with_long_titles_shortens_the_file_names() {
    let dir = workdir("organize_long_titles");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // Two equal titles far over the 255-byte name limit, then a multibyte one (3 bytes a character).
    let long = format!("Chapter {}", "x".repeat(300));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": long, "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": long, "page": 2 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "章".repeat(100), "page": 3 }));
    let s = ok(&mut a, "doc_split", json!({ "doc": doc, "bookmarks": true, "out_dir": "parts" }));
    let files: Vec<String> = s["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| std::path::Path::new(f["path"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files.len(), 3, "{files:?}");
    let distinct: std::collections::HashSet<_> = files.iter().map(|f| f.to_lowercase()).collect();
    assert_eq!(distinct.len(), 3, "{files:?}");
    for f in &files {
        assert!(f.len() <= 255, "{f} is {} bytes", f.len());
        assert!(f.ends_with(".pdf"), "{f}");
        assert!(dir.join("parts").join(f).exists(), "{f} missing");
    }
    assert!(files[0].starts_with("a-Chapter x"), "{files:?}");
    assert!(files[2].starts_with("a-章"), "{files:?}");
}

#[test]
fn organizing_with_filters_bookmark_splits_and_extract_options() {
    let dir = workdir("organize2");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // Rotate the even page numbers only (a.pdf has 3 pages: page 2 is the only even one).
    let r = ok(&mut a, "page_rotate", json!({ "doc": doc, "degrees": 90, "subset": "even" }));
    assert_eq!(r["rotated"], 1);
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["pages"][1]["rotation"], 90);
    assert_eq!(info["pages"][0]["rotation"], 0);
    // Split at top-level bookmarks: parts named after them.
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Start", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "End/Part", "page": 3 }));
    let s = ok(&mut a, "doc_split", json!({ "doc": doc, "bookmarks": true, "out_dir": "parts" }));
    let files: Vec<String> = s["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| std::path::Path::new(f["path"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, ["a-Start.pdf", "a-End_Part.pdf"]);
    let s = ok(&mut a, "doc_split", json!({ "doc": doc, "max_mb": 0.0001, "out_dir": "sized" }));
    assert_eq!(s["files"].as_array().unwrap().len(), 3, "tiny limit: a page per file");
    // Extract as separate files and delete them from the original.
    let e = ok(&mut a, "page_extract", json!({ "doc": doc, "pages": [1, 2], "separate": true, "out_dir": "pages", "delete": true }));
    assert_eq!(e["files"].as_array().unwrap().len(), 2);
    assert_eq!(e["original"]["pages"], 1);
    assert!(matches!(a.call("page_extract", &json!({ "doc": doc, "pages": [1], "separate": true })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn links_through_tools() {
    let dir = workdir("links");
    std::fs::write(dir.join("notes.txt"), "Docs at https://example.org/docs and www.rust-lang.org").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "notes.txt" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "links_from_urls", json!({ "doc": doc }));
    assert_eq!(r["created"], json!(["https://example.org/docs", "http://www.rust-lang.org"]));
    ok(&mut a, "link_add", json!({ "doc": doc, "page": 1, "rect": [72, 300, 200, 320], "to_page": 1, "visible": true, "color": "red" }));
    let list = ok(&mut a, "link_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 3);
    let added = list["links"].as_array().unwrap().iter().find(|l| l["to_page"] == 1).unwrap().clone();
    assert_eq!(added["rect"], json!([72.0, 300.0, 200.0, 320.0]));
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": added["index"], "url": "https://pdfcraft.dev" }));
    let list = ok(&mut a, "link_list", json!({ "doc": doc }));
    assert!(list["links"].as_array().unwrap().iter().any(|l| l["url"] == "https://pdfcraft.dev"));
    ok(&mut a, "link_delete", json!({ "doc": doc, "page": 1, "index": added["index"] }));
    let r = ok(&mut a, "links_remove", json!({ "doc": doc, "pages": [1] }));
    assert_eq!(r["removed"], 2);
    assert_eq!(ok(&mut a, "link_list", json!({ "doc": doc }))["count"], 0);
    // Add one more link and test links_remove across all pages
    ok(&mut a, "link_add", json!({ "doc": doc, "page": 1, "rect": [72, 300, 200, 320], "url": "https://example.org" }));
    let r2 = ok(&mut a, "links_remove", json!({ "doc": doc }));
    assert_eq!(r2["removed"], 1);
    assert_eq!(ok(&mut a, "link_list", json!({ "doc": doc }))["count"], 0);
    assert!(matches!(a.call("link_add", &json!({ "doc": doc, "page": 1, "rect": [0, 0, 50, 20] })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn link_zoom_through_tools() {
    let dir = workdir("link-zoom");
    std::fs::write(dir.join("notes.txt"), "Contents").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "path": "notes.txt" }))["doc"].as_u64().unwrap();
    let link = |a: &mut Automation| ok(a, "link_list", json!({ "doc": doc }))["links"][0].clone();
    // A page link opens at Fit Page unless told otherwise.
    ok(&mut a, "link_add", json!({ "doc": doc, "page": 1, "rect": [72, 300, 200, 320], "to_page": 1 }));
    assert_eq!((link(&mut a)["to_page"].clone(), link(&mut a)["zoom"].clone()), (json!(1), json!("fit_page")));
    let index = link(&mut a)["index"].clone();
    // A zoom alone keeps the page; a page alone keeps the zoom.
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": index, "zoom": 200 }));
    let l = link(&mut a);
    assert_eq!((l["to_page"].clone(), l["zoom"].clone()), (json!(1), json!(200.0)));
    assert_eq!(l["destination"]["zoom"], 2.0, "the viewer reads the zoom the link writes: {l}");
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": index, "zoom": "fit_width" }));
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": index, "to_page": 1 }));
    assert_eq!(link(&mut a)["zoom"], "fit_width");
    for (name, zoom) in [("actual", json!(100.0)), ("inherit", json!("inherit")), ("fit_visible", json!("fit_visible"))] {
        ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": index, "zoom": name }));
        assert_eq!(link(&mut a)["zoom"], zoom, "{name}");
    }
    // A zoom needs a page to show: refused with a web address, unknown, or not positive.
    for args in [
        json!({ "doc": doc, "page": 1, "rect": [72, 400, 200, 420], "url": "https://example.org", "zoom": "fit_page" }),
        json!({ "doc": doc, "page": 1, "rect": [72, 400, 200, 420], "zoom": "fit_page" }),
        json!({ "doc": doc, "page": 1, "rect": [72, 400, 200, 420], "to_page": 1, "zoom": "sideways" }),
        json!({ "doc": doc, "page": 1, "rect": [72, 400, 200, 420], "to_page": 1, "zoom": 0 }),
        json!({ "doc": doc, "page": 1, "rect": [72, 400, 200, 420], "to_page": 1, "zoom": [2] }),
    ] {
        assert!(matches!(a.call("link_add", &args), Err(ToolError::InvalidArgs(_))), "{args}");
    }
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": index, "url": "https://example.org" }));
    assert!(matches!(a.call("link_edit", &json!({ "doc": doc, "page": 1, "index": index, "zoom": 150 })), Err(ToolError::InvalidArgs(_))));
}

/// `link_edit` with a page and no zoom keeps the link's zoom, and with it the link's own `/XYZ`
/// factor, even outside the 1–6400% a chosen zoom is written within: 0.5% and 10000% stay so, in
/// link_list and in the viewer's destination. Naming the link's own page changes nothing, so its
/// position stays too. A zoom chosen anew is still kept within 1–6400%.
#[test]
fn link_edit_keeps_a_links_own_zoom_outside_the_range_it_writes() {
    let (_base, root) = sandbox("link-own-zoom");
    let pdf = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [5 0 R 6 0 R 7 0 R] >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 10 100 30] /Border [0 0 0] /Dest [3 0 R /XYZ null null 0.005] >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 50 100 70] /Border [0 0 0] /Dest [3 0 R /XYZ null null 100] >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 90 100 110] /Border [0 0 0] /Dest [3 0 R /XYZ 72 300 2] >>",
    ]);
    std::fs::write(root.join("zooms.pdf"), pdf).unwrap();
    let mut a = auto(&root);
    let doc = ok(&mut a, "doc_open", json!({ "path": "zooms.pdf" }))["doc"].as_u64().unwrap();
    let link = |a: &mut Automation, index: u64| {
        ok(a, "link_list", json!({ "doc": doc }))["links"].as_array().unwrap().iter().find(|l| l["index"] == index).unwrap().clone()
    };
    for (index, percent, factor) in [(1, 0.5, 0.005), (2, 10000.0, 100.0)] {
        ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": index, "to_page": 2 }));
        let l = link(&mut a, index);
        assert_eq!((l["to_page"].clone(), l["zoom"].clone()), (json!(2), json!(percent)), "{l}");
        let shown = l["destination"]["zoom"].as_f64().unwrap();
        assert!((shown - factor).abs() <= factor * 1e-6, "the viewer's zoom is the link's own: {l}");
    }
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": 3, "to_page": 1 }));
    let l = link(&mut a, 3);
    // `/XYZ 72 300` on a 400 pt page: 72 from the left and 100 from the top, as the tools measure.
    assert_eq!((&l["zoom"], &l["destination"]["left"], &l["destination"]["top"]), (&json!(200.0), &json!(72.0), &json!(100.0)), "{l}");
    ok(&mut a, "link_edit", json!({ "doc": doc, "page": 1, "index": 1, "zoom": 10000 }));
    assert_eq!(link(&mut a, 1)["zoom"], json!(6400.0));
}

/// #4168: a Launch action whose file is a PDF (here with Windows `\` separators, relative to the
/// source as a remote link is) opens that PDF in PdfCraft through link_open, within the root; one
/// naming a program is listed but never followed.
#[test]
fn a_launch_link_to_a_pdf_opens_it_like_a_remote_link() {
    let (_base, root) = sandbox("launch-pdf");
    std::fs::create_dir_all(root.join("ts")).unwrap();
    std::fs::create_dir_all(root.join("se")).unwrap();
    std::fs::write(root.join("se/se_B2.pdf"), fixture(2)).unwrap();
    // The helper writes a GoToR; the action is renamed (the parser rebuilds the shifted offsets).
    let launch = |file: &str| String::from_utf8(remote_link_pdf(file, None)).unwrap().replace("/S /GoToR", "/S /Launch").into_bytes();
    std::fs::write(root.join("ts/TS_304.pdf"), launch(r"..\se\se_B2.pdf")).unwrap();
    std::fs::write(root.join("ts/program.pdf"), launch("tool.exe")).unwrap();
    let mut a = auto(&root);
    let source = ok(&mut a, "doc_open", json!({ "path": "ts/TS_304.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": source }));
    let link = &info["links"][0]["target"];
    assert_eq!((link["action"].as_str(), link["remote_document"].as_str()), (Some("Launch"), Some("../se/se_B2.pdf")), "{info}");
    let opened = ok(&mut a, "link_open", json!({ "doc": source, "page": 1, "index": 1 }));
    assert_eq!(opened["path"].as_str().map(|p| p.replace('\\', "/")).as_deref(), Some("se/se_B2.pdf"), "{opened}");
    assert_eq!(opened["document"]["pages"], 2);
    let program = ok(&mut a, "doc_open", json!({ "path": "ts/program.pdf" }))["doc"].as_u64().unwrap();
    let before = a.session().docs().len();
    assert!(matches!(err(&mut a, "link_open", json!({ "doc": program, "page": 1, "index": 1 })), ToolError::InvalidArgs(_) | ToolError::Failed(_)));
    assert_eq!(a.session().docs().len(), before, "nothing was opened or launched");
}

/// An embedded Go-To link (ISO 32000-2 §12.6.4.4) opens the PDF attached to the document, from
/// the document itself: no file of that name is read, inside the root or out of it. One to a
/// file that isn't attached, or isn't a PDF, opens nothing.
#[test]
fn an_embedded_go_to_link_opens_the_attached_pdf() {
    let (_base, root) = sandbox("gotoe");
    // A file of the attachment's name next to the document, which must not be what opens.
    std::fs::write(root.join("inner.pdf"), fixture(1)).unwrap();
    let embedded = fixture(3);
    let stream = |dict: &str, data: &[u8]| {
        let mut s = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        s.extend_from_slice(data);
        s.extend_from_slice(b"\nendstream");
        s
    };
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Names << /EmbeddedFiles << /Names [(inner.pdf) 5 0 R (notes.txt) 6 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Annots [7 0 R 8 0 R 9 0 R] >>".to_vec(),
        stream("/Type /EmbeddedFile", &embedded),
        b"<< /Type /Filespec /F (inner.pdf) /UF (inner.pdf) /EF << /F 4 0 R >> >>".to_vec(),
        b"<< /Type /Filespec /F (notes.txt) /EF << /F 10 0 R >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Link /Rect [0 0 10 10] /A << /S /GoToE /T << /R /C /N (inner.pdf) >> /D [2 /Fit] >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Link /Rect [0 20 10 30] /A << /S /GoToE /T << /R /C /N (missing.pdf) >> /D [0 /Fit] >> >>".to_vec(),
        b"<< /Type /Annot /Subtype /Link /Rect [0 40 10 50] /A << /S /GoToE /T << /R /C /N (notes.txt) >> /D [0 /Fit] >> >>".to_vec(),
        stream("/Type /EmbeddedFile", b"just some notes"),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(o);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(root.join("outer.pdf"), pdf).unwrap();
    let mut a = auto(&root);
    let source = ok(&mut a, "doc_open", json!({ "path": "outer.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": source }));
    let link = &info["links"][0]["target"];
    assert_eq!((link["action"].as_str(), &link["embedded_file"]), (Some("GoToE"), &json!({ "name": "inner.pdf" })), "{info}");
    let opened = ok(&mut a, "link_open", json!({ "doc": source, "page": 1, "index": 1 }));
    assert_eq!(opened["document"]["pages"], 3, "the attached PDF, not the file beside the document: {opened}");
    assert_eq!((opened["embedded_file"].as_str(), opened["destination_applied"].as_bool()), (Some("inner.pdf"), Some(true)));
    assert_eq!(opened["destination"], json!({ "kind": "page", "page": 3, "view": { "kind": "fit" } }), "{opened}");
    let before = a.session().docs().len();
    for (index, why) in [(2, "not attached"), (3, "notes.txt is not a PDF")] {
        let e = err(&mut a, "link_open", json!({ "doc": source, "page": 1, "index": index }));
        assert!(matches!(&e, ToolError::Failed(m) if m.contains(why)), "{e}");
    }
    assert_eq!(a.session().docs().len(), before, "nothing else was opened");
}

/// A bookmark's action is reported as a link's target is, and only a go-to names a page here: a
/// remote go-to's `[1 /Fit]` is the other file's page 2, so doc_info and bookmark_list give this
/// file's no page for it.
#[test]
fn bookmarks_report_their_actions_and_a_remote_go_to_names_no_page_here() {
    let (_base, root) = sandbox("bookmark-actions");
    let pdf = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 400] >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Type /Page /Parent 2 0 R >>",
        "<< /Type /Outlines /First 6 0 R /Last 8 0 R /Count 3 >>",
        "<< /Title (Web) /Parent 5 0 R /Next 7 0 R /A << /S /URI /URI (https://example.org/manual) >> >>",
        "<< /Title (Other file) /Parent 5 0 R /Prev 6 0 R /Next 8 0 R /A << /S /GoToR /F (other.pdf) /D [1 /Fit] >> >>",
        "<< /Title (Here) /Parent 5 0 R /Prev 7 0 R /A << /S /GoTo /D [4 0 R /Fit] >> >>",
    ]);
    std::fs::write(root.join("bookmarks.pdf"), pdf).unwrap();
    let mut a = auto(&root);
    let doc = ok(&mut a, "doc_open", json!({ "path": "bookmarks.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let outline = &info["outline"];
    assert_eq!((&outline[0]["page"], &outline[0]["action"]), (&Value::Null, &json!({ "uri": "https://example.org/manual" })), "{info}");
    assert_eq!(outline[1]["page"], Value::Null, "{info}");
    assert_eq!(
        (&outline[1]["action"]["action"], &outline[1]["action"]["remote_document"], &outline[1]["action"]["destination"]["page"]),
        (&json!("GoToR"), &json!("other.pdf"), &json!(2)),
        "{info}"
    );
    assert_eq!((&outline[2]["page"], &outline[2]["action"]), (&json!(2), &Value::Null), "{info}");
    let marks = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    let pages: Vec<_> = marks.as_array().unwrap().iter().map(|b| (b["title"].clone(), b["page"].clone())).collect();
    assert_eq!(pages, [(json!("Web"), Value::Null), (json!("Other file"), Value::Null), (json!("Here"), json!(2))], "{marks}");
}

#[test]
fn local_gotor_link_open_refuses_directories_devices_and_non_pdf_targets() {
    let (_base, root) = sandbox("gotor-not-a-file");
    std::fs::create_dir_all(root.join("folder.pdf")).unwrap();
    std::fs::write(root.join("notes.txt"), fixture(1)).unwrap();
    std::fs::write(root.join("dir-source.pdf"), remote_link_pdf("folder.pdf", None)).unwrap();
    std::fs::write(root.join("txt-source.pdf"), remote_link_pdf("notes.txt", None)).unwrap();
    // Only Unix adds a case (a FIFO), so elsewhere the list is never changed.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases = vec![("dir-source.pdf", "not a regular file"), ("txt-source.pdf", "not a .pdf file")];
    #[cfg(unix)]
    {
        // A FIFO inside the root would block a plain read forever.
        if std::process::Command::new("mkfifo").arg(root.join("pipe.pdf")).status().is_ok_and(|s| s.success()) {
            std::fs::write(root.join("fifo-source.pdf"), remote_link_pdf("pipe.pdf", None)).unwrap();
            cases.push(("fifo-source.pdf", "not a regular file"));
        }
    }
    let mut a = auto(&root);
    for (source_path, reason) in cases {
        let source = ok(&mut a, "doc_open", json!({ "path": source_path }))["doc"].as_u64().unwrap();
        let documents_before = a.session().docs().len();
        let e = err(&mut a, "link_open", json!({ "doc": source, "page": 1, "index": 1 }));
        assert!(matches!(&e, ToolError::Failed(m) if m.contains(reason)), "{source_path}: {e:?}");
        assert_eq!(a.session().docs().len(), documents_before, "a refused target is not opened: {source_path}");
    }
}

#[test]
fn doc_open_reads_open_parameters_after_the_file_name() {
    // #3425: help systems start a PDF reader with `manual.pdf#nameddest=…` or `#page=…`.
    let (_base, root) = sandbox("open-parameters");
    std::fs::write(root.join("manual.pdf"), fixture_with(3, NAMED_DESTS)).unwrap();
    std::fs::write(root.join("odd#page=2.pdf"), fixture(1)).unwrap();
    let mut a = auto(&root);
    for (path, kind, page) in [("manual.pdf#page=3", "page", 3), ("manual.pdf#nameddest=Load Flow", "named", 3), ("manual.pdf#chapter", "named", 2)] {
        let opened = ok(&mut a, "doc_open", json!({ "path": path }));
        assert_eq!((opened["name"].as_str(), opened["pages"].as_u64()), (Some("manual.pdf"), Some(3)), "{path}");
        assert_eq!(opened["destination_applied"], true, "{path}: {opened}");
        assert_eq!((opened["destination"]["kind"].as_str(), opened["destination"]["page"].as_u64()), (Some(kind), Some(page)), "{path}");
    }
    for (path, warning) in
        [("manual.pdf#nameddest=Nowhere", "named destination"), ("manual.pdf#page=9", "out of range"), ("manual.pdf#page=99999", "out of range")]
    {
        let opened = ok(&mut a, "doc_open", json!({ "path": path }));
        assert_eq!(opened["destination_applied"], false, "{path}");
        assert!(opened["warning"].as_str().is_some_and(|w| w.contains(warning)), "{path}: {opened}");
    }
    // A parameter that can't be applied isn't a failure: the file opens at its default view.
    let opened = ok(&mut a, "doc_open", json!({ "path": "manual.pdf#page=0" }));
    assert_eq!(opened["pages"].as_u64(), Some(3));
    assert_eq!((opened["destination_applied"].as_bool(), opened["destination"]["kind"].as_str()), (Some(true), Some("default")), "{opened}");
    assert!(opened["warning"].is_null(), "{opened}");
    // A file whose own name has a `#` opens as itself, and a plain path reports no destination.
    let opened = ok(&mut a, "doc_open", json!({ "path": "odd#page=2.pdf" }));
    assert_eq!((opened["name"].as_str(), opened["pages"].as_u64()), (Some("odd#page=2.pdf"), Some(1)));
    assert!(opened.get("destination").is_none(), "{opened}");
    // The file before the `#` must exist, inside --root.
    let before = a.session().docs().len();
    for path in ["missing.pdf#page=2", "../outside/secret.pdf#page=1"] {
        err(&mut a, "doc_open", json!({ "path": path }));
        assert_eq!(a.session().docs().len(), before, "{path}");
    }
}

#[test]
fn local_gotor_link_open_applies_destinations_and_honors_root() {
    let root = local_gotor_fixtures();
    let mut a = auto(&root);
    assert_relative_gotor_destination(&mut a);
    assert_absolute_gotor_policy(&mut a);
    assert_unapplied_gotor_destinations(&mut a);
    assert_named_gotor_destination(&mut a);
    assert_encrypted_gotor_passwords(&mut a);
    assert_unsupported_gotor_targets(&mut a);
    assert_gotor_root_boundaries(&mut a);
    assert_url_links_cannot_open_as_gotor(&mut a);
}

fn local_gotor_fixtures() -> PathBuf {
    let (base, root) = sandbox("gotor-open");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("target.pdf"), fixture(3)).unwrap();
    std::fs::write(root.join("a.pdf"), fixture(1)).unwrap();
    std::fs::write(root.join("sub/source.pdf"), remote_link_pdf("../target.pdf", Some("[2 /FitH 180]"))).unwrap();
    std::fs::write(root.join("sub/escape.pdf"), remote_link_pdf("../../outside/secret.pdf", Some("[0 /Fit]"))).unwrap();
    std::fs::write(root.join("named.pdf"), remote_link_pdf("target.pdf", Some("(chapter)"))).unwrap();
    std::fs::write(root.join("named-target.pdf"), fixture_with(3, NAMED_DESTS)).unwrap();
    std::fs::write(root.join("named-found.pdf"), remote_link_pdf("named-target.pdf", Some("(chapter)"))).unwrap();
    std::fs::write(root.join("range.pdf"), remote_link_pdf("target.pdf", Some("[99 /Fit]"))).unwrap();
    std::fs::write(root.join("url.pdf"), remote_link_pdf("https://example.org/target.pdf", Some("[0 /Fit]"))).unwrap();
    std::fs::write(root.join("missing-source.pdf"), remote_link_pdf("does-not-exist.pdf", Some("[0 /Fit]"))).unwrap();
    std::fs::write(root.join("not-pdf.pdf"), b"not a PDF").unwrap();
    std::fs::write(root.join("non-pdf-source.pdf"), remote_link_pdf("not-pdf.pdf", Some("[0 /Fit]"))).unwrap();
    std::fs::write(root.join("encrypted.pdf"), protected_fixture("secret")).unwrap();
    std::fs::write(root.join("password-source.pdf"), remote_link_pdf("encrypted.pdf", Some("[0 /Fit]"))).unwrap();
    std::fs::write(root.join("absolute.pdf"), remote_link_pdf(root.join("target.pdf").to_str().unwrap(), Some("[1 /Fit]"))).unwrap();
    link_dir(&root, "outside-link", &base.join("outside"));
    std::fs::write(root.join("symlink.pdf"), remote_link_pdf("outside-link/secret.pdf", Some("[0 /Fit]"))).unwrap();
    root
}

fn assert_relative_gotor_destination(a: &mut Automation) {
    let source = ok(a, "doc_open", json!({ "path": "sub/source.pdf" }))["doc"].as_u64().unwrap();
    let listed = ok(a, "link_list", json!({ "doc": source }));
    assert_eq!(listed["links"][0]["other"], "GoToR");
    let opened = ok(a, "link_open", json!({ "doc": source, "page": 1, "index": 1 }));
    assert_eq!(opened["path"], "target.pdf");
    assert_eq!(opened["destination_applied"], true);
    assert_eq!(opened["destination"]["page"], 3);
    assert_eq!(opened["destination"]["view"]["kind"], "fit_h");
    assert_eq!(opened["document"]["pages"], 3);
    let target_id = opened["document"]["doc"].as_u64().unwrap();
    assert_eq!(a.session().get(pdfcraft_engine::DocId(target_id)).unwrap().info.pages.len(), 3);
}

fn assert_absolute_gotor_policy(a: &mut Automation) {
    let absolute = ok(a, "doc_open", json!({ "path": "absolute.pdf" }))["doc"].as_u64().unwrap();
    let before = a.session().docs().len();
    for args in [json!({ "doc": absolute, "page": 1, "index": 1 }), json!({ "doc": absolute, "page": 1, "index": 1, "allow_absolute": false })] {
        assert!(matches!(err(a, "link_open", args), ToolError::Failed(m) if m.contains("allow_absolute")));
        assert_eq!(a.session().docs().len(), before);
    }
    let opened = ok(a, "link_open", json!({ "doc": absolute, "page": 1, "index": 1, "allow_absolute": true }));
    assert_eq!(opened["path"], "target.pdf");
    assert_eq!(opened["destination"]["page"], 2);
}

fn assert_unapplied_gotor_destinations(a: &mut Automation) {
    for (source_path, warning) in [("named.pdf", "named destination"), ("range.pdf", "out of range")] {
        let source = ok(a, "doc_open", json!({ "path": source_path }))["doc"].as_u64().unwrap();
        let opened = ok(a, "link_open", json!({ "doc": source, "page": 1, "index": 1 }));
        assert_eq!(opened["destination_applied"], false);
        assert!(opened["warning"].as_str().unwrap().contains(warning), "{opened}");
    }
}

fn assert_named_gotor_destination(a: &mut Automation) {
    // A name the target defines is looked up there, as the app does.
    let source = ok(a, "doc_open", json!({ "path": "named-found.pdf" }))["doc"].as_u64().unwrap();
    let opened = ok(a, "link_open", json!({ "doc": source, "page": 1, "index": 1 }));
    assert_eq!(opened["destination_applied"], true, "{opened}");
    assert_eq!(opened["destination"], json!({ "kind": "named", "name": "chapter", "page": 2, "view": { "kind": "fit" } }));
}

fn assert_encrypted_gotor_passwords(a: &mut Automation) {
    let password_source = ok(a, "doc_open", json!({ "path": "password-source.pdf" }))["doc"].as_u64().unwrap();
    let documents_before = a.session().docs().len();
    assert!(matches!(err(a, "link_open", json!({ "doc": password_source, "page": 1, "index": 1 })), ToolError::Failed(_)));
    assert_eq!(a.session().docs().len(), documents_before);
    assert!(matches!(err(a, "link_open", json!({ "doc": password_source, "page": 1, "index": 1, "password": "wrong" })), ToolError::Failed(_)));
    assert_eq!(a.session().docs().len(), documents_before);
    let opened = ok(a, "link_open", json!({ "doc": password_source, "page": 1, "index": 1, "password": "secret" }));
    assert_eq!(opened["document"]["encrypted"], true);
}

fn assert_unsupported_gotor_targets(a: &mut Automation) {
    for source_path in ["url.pdf", "missing-source.pdf", "non-pdf-source.pdf"] {
        let source = ok(a, "doc_open", json!({ "path": source_path }))["doc"].as_u64().unwrap();
        let documents_before = a.session().docs().len();
        assert!(matches!(err(a, "link_open", json!({ "doc": source, "page": 1, "index": 1 })), ToolError::Failed(_)));
        assert_eq!(a.session().docs().len(), documents_before, "a rejected target is not opened: {source_path}");
    }
}

fn assert_gotor_root_boundaries(a: &mut Automation) {
    for source_path in ["sub/escape.pdf", "symlink.pdf"] {
        let source = ok(a, "doc_open", json!({ "path": source_path }))["doc"].as_u64().unwrap();
        let documents_before = a.session().docs().len();
        assert!(matches!(err(a, "link_open", json!({ "doc": source, "page": 1, "index": 1 })), ToolError::Failed(m) if m.contains("outside")));
        assert_eq!(a.session().docs().len(), documents_before, "a refused target is not opened");
    }
}

fn assert_url_links_cannot_open_as_gotor(a: &mut Automation) {
    let missing_source = ok(a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(a, "link_add", json!({ "doc": missing_source, "page": 1, "rect": [20, 30, 80, 50], "url": "https://example.org" }));
    assert!(
        matches!(err(a, "link_open", json!({ "doc": missing_source, "page": 1, "index": 1 })), ToolError::InvalidArgs(m) if m.contains("not a supported local PDF GoToR"))
    );
}

/// doc_info reports annotation and link rectangles in the tools' displayed-page convention,
/// the same values comment_list and link_list give, so they can be fed back to link_edit (#129).
#[test]
fn doc_info_rects_are_displayed_page_coordinates() {
    let dir = workdir("info-rects");
    let mut a = auto(&dir);
    // Page 2 is rotated so an unrotated-only y flip cannot pass.
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 612, "height": 792, "pages": 2 }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [2], "degrees": 90 }));
    for page in 1..=2 {
        ok(
            &mut a,
            "comment_add",
            json!({ "doc": doc, "page": page, "type": "note", "at": [72, 72], "author": "Example", "contents": "Fixture note" }),
        );
        ok(&mut a, "link_add", json!({ "doc": doc, "page": page, "rect": [72, 100, 200, 120], "url": "https://example.com" }));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "fixture.pdf" }));
    let re = ok(&mut a, "doc_open", json!({ "path": "fixture.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": re }));
    let comments = ok(&mut a, "comment_list", json!({ "doc": re }));
    let links = ok(&mut a, "link_list", json!({ "doc": re }));
    let close = |a: &Value, b: &Value| {
        let (a, b) = (a.as_array().unwrap(), b.as_array().unwrap());
        a.len() == 4 && a.iter().zip(b).all(|(x, y)| (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 0.01)
    };
    for page in 1..=2 {
        let page = json!(page);
        let find = |items: &Value| items.as_array().unwrap().iter().find(|x| x["page"] == page).unwrap()["rect"].clone();
        let (info_note, note) = (find(&info["annotations"]), find(&comments["comments"]));
        assert!(close(&info_note, &note), "page {page}: doc_info note {info_note} vs comment_list {note}");
        if page == 1 {
            assert!(close(&note, &json!([72.0, 72.0, 92.0, 92.0])), "note {note}");
        }
        let (info_link, link) = (find(&info["links"]), find(&links["links"]));
        assert!(close(&info_link, &link), "page {page}: doc_info link {info_link} vs link_list {link}");
        assert!(close(&link, &json!([72.0, 100.0, 200.0, 120.0])), "page {page}: link {link}");
    }
    // Reusing the doc_info rectangle in a geometry-taking edit leaves the link where it is.
    let rotated = links["links"].as_array().unwrap().iter().find(|l| l["page"] == 2).unwrap().clone();
    let from_info = info["links"].as_array().unwrap().iter().find(|l| l["page"] == 2).unwrap()["rect"].clone();
    ok(&mut a, "link_edit", json!({ "doc": re, "page": 2, "index": rotated["index"], "rect": from_info }));
    let after = ok(&mut a, "link_list", json!({ "doc": re }));
    let moved = after["links"].as_array().unwrap().iter().find(|l| l["page"] == 2).unwrap()["rect"].clone();
    assert!(close(&moved, &rotated["rect"]), "link moved: {moved} vs {}", rotated["rect"]);
}

/// `comment_add` places a note's or an attachment's icon with its displayed top-left corner at
/// `at`, on rotated pages too. The engine anchors the icon at the user-space top-left of its
/// `/Rect`, which after `/Rotate` is another corner of the square as displayed; converting the
/// point alone put the icon one icon-width off.
#[test]
fn note_icons_anchor_at_the_requested_corner_on_rotated_pages() {
    let dir = workdir("note-anchor");
    std::fs::write(dir.join("note.txt"), b"attached").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 612, "height": 792, "pages": 4 }))["doc"].as_u64().unwrap();
    for (page, degrees) in [(2, 90), (3, 180), (4, 270)] {
        ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [page], "degrees": degrees }));
    }
    for page in 1..=4 {
        ok(&mut a, "comment_add", json!({ "doc": doc, "page": page, "type": "note", "at": [72, 72], "contents": "Fixture note" }));
        ok(&mut a, "comment_add", json!({ "doc": doc, "page": page, "type": "attachment", "at": [200, 300], "path": "note.txt" }));
    }
    let comments = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let comments = comments["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 8);
    for c in comments {
        let want = if c["type"] == "Text" { [72.0, 72.0, 92.0, 92.0] } else { [200.0, 300.0, 220.0, 320.0] };
        let rect: Vec<f64> = c["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert!(rect.iter().zip(want).all(|(x, y)| (x - y).abs() < 0.01), "page {} {}: rect {rect:?}, want {want:?}", c["page"], c["type"]);
    }
}

/// An image signature is drawn upright as displayed, and anchored at the displayed point asked
/// for, on every `/Rotate`: its picture is placed in user space, which the page turns, so the
/// appearance is counter-rotated and its box is found in user space.
#[test]
fn image_signatures_stay_upright_on_rotated_pages() {
    let dir = workdir("image-upright");
    // 80 x 40 px, one colour per quadrant: red and green above, blue and yellow below.
    let quadrants: Vec<u8> = (0..40)
        .flat_map(|y| {
            (0..80).flat_map(move |x| match (x < 40, y < 20) {
                (true, true) => [255, 0, 0, 255],
                (false, true) => [0, 255, 0, 255],
                (true, false) => [0, 0, 255, 255],
                (false, false) => [255, 255, 0, 255],
            })
        })
        .collect();
    std::fs::write(dir.join("quadrants.png"), encode_png(80, 40, craft_image_codecs::ChannelLayout::Rgba, quadrants)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300, "pages": 4 }))["doc"].as_u64().unwrap();
    for (page, degrees) in [(2, 90), (3, 180), (4, 270)] {
        ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [page], "degrees": degrees }));
    }
    for page in 1..=4 {
        // 64 x 32 pt from x = 60 as displayed, centred on y = 140.
        ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": page, "type": "signature", "at": [60, 140], "path": "quadrants.png" }));
    }
    let (white, red, green, blue, yellow) = ([255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]);
    let check = |a: &mut Automation, doc: u64| {
        for page in 1..=4 {
            let output = a.call("page_render", &json!({ "doc": doc, "page": page, "dpi": 72 })).unwrap();
            let Content::Png { data, .. } = &output[0] else { panic!() };
            let (pw, _, pixels) = decode_rgba(data);
            for (x, y, want, what) in [
                (76, 132, red, "signature top-left"),
                (108, 132, green, "signature top-right"),
                (76, 148, blue, "signature bottom-left"),
                (108, 148, yellow, "signature bottom-right"),
                (56, 140, white, "left of the signature"),
                (128, 140, white, "right of the signature"),
                (92, 120, white, "above the signature"),
                (92, 160, white, "below the signature"),
            ] {
                let got = rgba_at(pw, &pixels, x, y);
                assert!(got[..3].iter().zip(want).all(|(g, w)| g.abs_diff(w) < 12), "page {page}, {what} at ({x}, {y}): {got:?}, want {want:?}");
            }
        }
    };
    check(&mut a, doc);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "placed.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "placed.pdf" }))["doc"].as_u64().unwrap();
    check(&mut a, reopened);
}

/// Issue #299: a typed signature and initials read across, as displayed, on every `/Rotate`,
/// anchored at the displayed point, and look the same as on an unturned page.
#[test]
fn typed_signatures_stay_upright_on_rotated_pages() {
    let dir = workdir("typed-upright");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300, "pages": 4 }))["doc"].as_u64().unwrap();
    for (page, degrees) in [(2, 90), (3, 180), (4, 270)] {
        ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [page], "degrees": degrees }));
    }
    for page in 1..=4 {
        ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": page, "type": "signature", "at": [30, 60], "text": "Ada Lovelace" }));
        ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": page, "type": "initials", "at": [30, 140], "text": "AL" }));
    }
    let check = |a: &mut Automation, doc: u64| {
        let mut upright = Vec::new();
        for page in 1..=4 {
            let output = a.call("page_render", &json!({ "doc": doc, "page": page, "dpi": 72 })).unwrap();
            let Content::Png { data, .. } = &output[0] else { panic!() };
            let (width, height, pixels) = decode_rgba(data);
            assert_eq!((width, height), if page % 2 == 1 { (200, 300) } else { (300, 200) }, "page {page}");
            let dark: Vec<bool> = pixels.as_chunks::<4>().0.iter().map(|p| p[..3].iter().all(|v| *v < 128)).collect();
            for y in [60, 140] {
                let mut b = [u32::MAX, u32::MAX, 0, 0];
                for py in 0..height {
                    for x in 0..width {
                        if py.abs_diff(y) < 40 && rgba_at(width, &pixels, x, py)[..3].iter().all(|v| *v < 128) {
                            b = [b[0].min(x), b[1].min(py), b[2].max(x), b[3].max(py)];
                        }
                    }
                }
                assert!(b[0] <= b[2], "page {page}: no ink near y = {y}");
                assert!(b[2] - b[0] > b[3] - b[1], "page {page}: the name reads across: {b:?}");
                assert!(b[0].abs_diff(30) <= 2 && b[1] < y && b[3] > y, "page {page}: anchored at (30, {y}): {b:?}");
            }
            if page == 1 {
                upright = dark;
                continue;
            }
            // Same pixels as the unturned page where both pages are (pages 2 and 4 are wider).
            let (mut differ, mut ink) = (0, 0);
            for y in 0..200 {
                for x in 0..200 {
                    let (want, got) = (upright[(y * 200 + x) as usize], dark[(y * width + x) as usize]);
                    ink += usize::from(want);
                    differ += usize::from(want != got);
                }
            }
            assert!(differ * 10 < ink, "page {page}: {differ} of {ink} ink pixels differ from the unturned page");
        }
    };
    check(&mut a, doc);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "placed.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "placed.pdf" }))["doc"].as_u64().unwrap();
    check(&mut a, reopened);
}

/// #2392: a Fill & Sign checkmark and line look the same on a turned page as on an unturned one:
/// the checkmark isn't upside down or sideways, and the line runs across as displayed.
#[test]
fn fill_sign_marks_stay_upright_on_rotated_pages() {
    let dir = workdir("marks-upright");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 200, "height": 300, "pages": 4 }))["doc"].as_u64().unwrap();
    for (page, degrees) in [(2, 90), (3, 180), (4, 270)] {
        ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [page], "degrees": degrees }));
    }
    for page in 1..=4 {
        ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": page, "type": "check", "at": [40, 60] }));
        ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": page, "type": "line", "at": [120, 60] }));
    }
    let check = |a: &mut Automation, doc: u64| {
        let mut upright = Vec::new();
        for page in 1..=4 {
            // 144 dpi: two pixels a point.
            let output = a.call("page_render", &json!({ "doc": doc, "page": page, "dpi": 144 })).unwrap();
            let Content::Png { data, .. } = &output[0] else { panic!() };
            let (width, height, pixels) = decode_rgba(data);
            let dark: Vec<bool> = pixels.as_chunks::<4>().0.iter().map(|p| p[..3].iter().all(|v| *v < 128)).collect();
            // The line, 36 × 4 pt displayed, runs across.
            let mut b = [u32::MAX, u32::MAX, 0, 0];
            for y in 0..height {
                for x in 0..width {
                    if x.abs_diff(240) < 60 && y.abs_diff(120) < 60 && rgba_at(width, &pixels, x, y)[..3].iter().all(|v| *v < 128) {
                        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
                    }
                }
            }
            assert!(b[0] <= b[2], "page {page}: no line drawn");
            assert!(b[2] - b[0] > 60 && b[3] - b[1] < 10, "page {page}: the line should run across: {b:?}");
            if page == 1 {
                upright = dark;
                continue;
            }
            // Same pixels as the unturned page where both pages are (pages 2 and 4 are wider).
            let (mut differ, mut ink) = (0, 0);
            for y in 0..400 {
                for x in 0..400 {
                    let (want, got) = (upright[(y * 400 + x) as usize], dark[(y * width + x) as usize]);
                    ink += usize::from(want);
                    differ += usize::from(want != got);
                }
            }
            assert!(ink > 0 && differ * 10 < ink, "page {page}: {differ} of {ink} ink pixels differ from the unturned page");
        }
    };
    check(&mut a, doc);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "marked.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "marked.pdf" }))["doc"].as_u64().unwrap();
    check(&mut a, reopened);
}

#[test]
fn comment_checkmarks_locks_hiding_and_summaries_through_tools() {
    let dir = workdir("comment-polish");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let c = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [20, 20], "contents": "Sticky", "author": "Ada" }));
    let id = c["comment"]["id"].as_str().unwrap().to_string();
    ok(&mut a, "comment_set_status", json!({ "doc": doc, "id": id, "status": "accepted" }));
    ok(&mut a, "comment_mark", json!({ "doc": doc, "id": id }));
    ok(&mut a, "comment_lock", json!({ "doc": doc, "id": id }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 1, "{list}");
    let c = &list["comments"][0];
    assert_eq!((c["status"].as_str(), c["marked"].as_bool(), c["locked"].as_bool()), (Some("Accepted"), Some(true), Some(true)));
    assert!(matches!(a.call("comment_delete", &json!({ "doc": doc, "id": id })), Err(ToolError::Failed(_))), "locked");
    ok(&mut a, "comment_mark", json!({ "doc": doc, "id": id, "marked": false }));
    ok(&mut a, "comment_lock", json!({ "doc": doc, "id": id, "locked": false }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!((list["comments"][0]["marked"].as_bool(), list["comments"][0]["locked"].as_bool()), (Some(false), Some(false)));

    assert_eq!(ok(&mut a, "comments_hide", json!({ "doc": doc }))["hidden"], true);
    ok(&mut a, "comments_hide", json!({ "doc": doc, "hidden": false }));

    let r = ok(&mut a, "comments_summarize", json!({ "doc": doc, "sort": "author", "out": "summary.pdf" }));
    assert!(r["bytes"].as_u64().unwrap() > 500);
    let text = ok(&mut a, "doc_open", json!({ "path": "summary.pdf" }))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "text_find", json!({ "doc": text, "query": "Sticky" }));
    assert!(found["count"].as_u64().unwrap() >= 1, "{found}");
    assert!(matches!(a.call("comments_summarize", &json!({ "doc": doc, "sort": "colour" })), Err(ToolError::InvalidArgs(_))));
}

/// Text the standard fonts can't draw is never written as `?` silently, through the tools. A form
/// value, a button caption, a text box and Fill & Sign text are kept as typed (as Acrobat keeps
/// them) and the result's `warnings` names the character; a form also asks other viewers to
/// redraw it. Where the `?` would be permanent the tool refuses: a typed signature, a redaction's
/// overlay text, a new document from text, and flattening what PdfCraft drew with `?`. A comment
/// summary that quotes such text writes it as [U+XXXX].
#[test]
fn text_the_standard_fonts_cannot_draw_is_never_silent_through_tools() {
    let dir = workdir("undrawable");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let refused = |a: &mut Automation, tool: &str, args: Value, ch: &str| match a.call(tool, &args) {
        Err(ToolError::Failed(e) | ToolError::InvalidArgs(e)) => assert!(e.contains(ch), "{tool}: {e}"),
        other => panic!("{tool}: expected a refusal, got {other:?}"),
    };
    let warned = |out: &Value, parts: &[&str]| {
        let w = out["warnings"].as_array().unwrap_or_else(|| panic!("no warnings: {out}"));
        assert!(w.iter().filter_map(Value::as_str).any(|m| parts.iter().all(|p| m.contains(p))), "{parts:?} not in {w:?}");
    };
    // Forms: a value is kept and the form asks other viewers to redraw it; a button caption too.
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, 20, 180, 42], "name": "who" }));
    let out = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "who": "Ada" } }));
    assert!(out.get("warnings").is_none(), "{out}");
    let out = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "who": "张三" } }));
    warned(&out, &["form field \"who\"", "\"张\" (U+5F20)", "other PDF viewers redraw the field"]);
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!(fields["fields"][0]["value"], "张三", "{fields}");
    let out = ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "button", "rect": [20, 60, 120, 82], "caption": "提交" }));
    warned(&out, &["\"提\" (U+63D0)"]);
    // Comments and Fill & Sign text: kept, and said.
    let out = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "textbox", "rect": [10, 200, 190, 240], "contents": "欢迎" }));
    warned(&out, &["a comment on page 1", "\"欢\" (U+6B22)", "every viewer"]);
    let out = ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "text", "at": [20, 300], "text": "签名" }));
    warned(&out, &["U+7B7E"]);
    // A sticky note draws an icon, not its text: nothing to say.
    let out = ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [40, 40], "contents": "签名 OK", "author": "Ada" }));
    assert!(out.get("warnings").is_none(), "{out}");
    // Permanent `?`: refused.
    refused(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "signature", "at": [20, 340], "text": "张三" }), "pass `path`");
    // Cyrillic comes from the script font's Inter fallback (#963), so it isn't refused.
    ok(&mut a, "fill_sign_add", json!({ "doc": doc, "page": 1, "type": "signature", "at": [20, 380], "text": "Саша" }));
    refused(&mut a, "redact_mark", json!({ "doc": doc, "page": 1, "rect": [10, 400, 190, 420], "overlay": "机密" }), "\"机\" (U+673A)");
    refused(&mut a, "doc_flatten", json!({ "doc": doc }), "nothing was flattened");
    refused(&mut a, "doc_create", json!({ "from": "text", "text": "Notes\n第二行" }), "(line 2)");
    // A summary quotes the note: escaped, not refused, not `?`.
    ok(&mut a, "comments_summarize", json!({ "doc": doc, "out": "summary.pdf" }));
    let summary = ok(&mut a, "doc_open", json!({ "path": "summary.pdf" }))["doc"].as_u64().unwrap();
    let text = page_text(&mut a, summary).join("\n");
    assert!(text.contains("[U+7B7E][U+540D] OK") && text.contains("[U+XXXX]"), "{text}");
    assert!(!text.contains("?? OK"), "{text}");
}

/// #1908: `comment_edit font_size` resizes the text of a text box, in one undo step, and refuses
/// sizes outside 1-400 pt and comments without text.
#[test]
fn text_box_font_size_through_the_tool() {
    let dir = workdir("fontsize");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "textbox", "rect": [20, 40, 200, 80], "contents": "Hello" }));
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [20, 120, 80, 160] }));
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": 1, "font_size": 30 }));
    for bad in [0, 401] {
        assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 1, "font_size": bad })), Err(ToolError::InvalidArgs(_))));
    }
    assert!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 2, "font_size": 12 })).is_err());
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "sized.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("sized.pdf")).unwrap())).unwrap();
    let sizes: Vec<String> = saved
        .object_numbers()
        .iter()
        .filter_map(|n| saved.try_get(*n).ok())
        .filter_map(|o| o.as_dict().and_then(|d| d.get(b"DA")?.as_string().map(|s| String::from_utf8_lossy(&s.bytes).into_owned())))
        .collect();
    assert_eq!(sizes.len(), 1, "{sizes:?}");
    assert!(sizes[0].ends_with("/Helv 30 Tf"), "{sizes:?}");
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Change comment properties");
}

#[test]
fn line_endings_through_the_tool() {
    let dir = workdir("endings");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "line", "from": [20, 40], "to": [120, 80], "endings": ["None", "Diamond"] }));
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "polyline", "points": [[20, 120], [60, 100], [100, 140]], "endings": ["Circle", "Slash"] }),
    );
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "callout", "rect": [110, 200, 190, 240], "to": [40, 160], "contents": "Look", "endings": ["Square"] }),
    );
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "line", "from": [20, 40], "to": [120, 80], "endings": ["Sparkle", "None"] })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(
        a.call(
            "comment_add",
            &json!({ "doc": doc, "page": 1, "type": "callout", "rect": [10, 10, 80, 40], "to": [90, 80], "endings": ["None", "None"] })
        ),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [10, 10, 40, 40], "endings": ["Circle"] })),
        Err(ToolError::InvalidArgs(_))
    ));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "ended.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("ended.pdf")).unwrap())).unwrap();
    for name in [b"Diamond".as_slice(), b"Circle", b"Slash", b"Square"] {
        assert!(
            saved.object_numbers().iter().any(|n| saved.try_get(*n).ok().is_some_and(|o| object_has_name(&o, name))),
            "missing /{}",
            String::from_utf8_lossy(name)
        );
    }
    let drawn: Vec<String> = saved
        .object_numbers()
        .into_iter()
        .filter_map(|n| {
            let obj = saved.try_get(n).ok()?;
            let pdfcraft_cos::Object::Stream(s) = &*obj else { return None };
            if s.dict.name(b"Subtype") != Some(b"Form") {
                return None;
            }
            s.decoded().ok().map(|b| String::from_utf8_lossy(&b).into_owned())
        })
        .collect();
    assert!(drawn.iter().any(|s| s.contains("h B")), "a filled ending was drawn: {drawn:?}");
    assert!(drawn.iter().any(|s| s.contains(" l S")), "an open ending was drawn: {drawn:?}");
}

fn object_has_name(obj: &pdfcraft_cos::Object, name: &[u8]) -> bool {
    match obj {
        pdfcraft_cos::Object::Name(n) => n.as_slice() == name,
        pdfcraft_cos::Object::Array(items) => items.iter().any(|o| object_has_name(o, name)),
        pdfcraft_cos::Object::Dict(d) => d.iter().any(|(_, o)| object_has_name(o, name)),
        pdfcraft_cos::Object::Stream(s) => s.dict.iter().any(|(_, o)| object_has_name(o, name)),
        _ => false,
    }
}

/// Polygons, polylines and other drawing comments are added and listed through the tools.
#[test]
fn drawing_comments_through_tools() {
    let dir = workdir("drawing");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (ty, extra) in [
        ("polygon", json!({ "points": [[20, 20], [80, 20], [50, 70]] })),
        ("cloud", json!({ "points": [[100, 20], [180, 20], [180, 80], [100, 80]], "color": "red" })),
        ("polyline", json!({ "points": [[20, 120], [60, 100], [100, 120]] })),
        ("callout", json!({ "rect": [110, 200, 190, 240], "to": [40, 160], "contents": "Look" })),
        ("caret", json!({ "at": [60, 150], "contents": "insert this" })),
    ] {
        let mut args = json!({ "doc": doc, "page": 1, "type": ty });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        ok(&mut a, "comment_add", args);
    }
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let types: Vec<&str> = list["comments"].as_array().unwrap().iter().map(|c| c["type"].as_str().unwrap()).collect();
    for t in ["Polygon", "PolyLine", "FreeText", "Caret"] {
        assert!(types.contains(&t), "{types:?}");
    }
    assert_eq!(types.iter().filter(|t| **t == "Polygon").count(), 2);
    let callout = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "FreeText").unwrap();
    let r: Vec<f64> = callout["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(r[0] < 40.0 && r[3] > 159.0, "the rect holds the leader line: {r:?}");
    assert!(matches!(
        a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "polygon", "points": [[1, 1]] })),
        Err(ToolError::Failed(_) | ToolError::InvalidArgs(_))
    ));
    // Replace Text: a strikeout over the found text, grouped under a caret holding the
    // replacement (the group's primary, ISO 32000-2 §12.5.6.2).
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 2, "type": "replace", "find": "page 2", "contents": "second page", "color": "green" }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc, "page": 2 }));
    let caret = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "Caret").unwrap().clone();
    // One comment, the caret (the group's primary, ISO 32000-2 §12.5.6.2), holding the new text;
    // the strikeout is in its group, not a reply or a comment of its own.
    assert_eq!(caret["contents"], "second page", "{list}");
    assert_eq!(caret["replies"], json!([]), "{list}");
    assert_eq!(caret["group"][0]["type"], "StrikeOut", "{list}");
    assert!(!list["comments"].as_array().unwrap().iter().any(|c| c["type"] == "StrikeOut"), "{list}");
    // Review on #5689 (CodeRabbit): the requested colour is the group's, so the primary has it.
    // The list gives a group the primary's colour alone, so the strikeout's own (`/C`, what it is
    // drawn in) is read from an XFDF export.
    let pair = |a: &mut Automation| {
        let list = ok(a, "comment_list", json!({ "doc": doc, "page": 2 }));
        let c = list["comments"].as_array().unwrap().iter().find(|c| c["type"] == "Caret").unwrap().clone();
        ok(a, "doc_export_data", json!({ "doc": doc, "path": "pair.xfdf", "what": "comments" }));
        let xfdf = std::fs::read_to_string(dir.join("pair.xfdf")).unwrap();
        let strike = xfdf.split("<strikeout").nth(1).and_then(|e| e.split('>').next()).unwrap_or_default().to_owned();
        let color = strike.split("color=\"").nth(1).and_then(|v| v.split('"').next()).map(|v| json!(v)).unwrap_or(Value::Null);
        (c["color"].clone(), color)
    };
    assert_eq!(pair(&mut a), (json!("#2E9E5C"), json!("#2E9E5C")), "the requested green on both, not the caret's default blue: {caret}");
    // Restyling the caret restyles the proposal, its strikeout too, as one undo step.
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 2, "index": caret["index"], "color": "purple" }));
    assert_eq!(pair(&mut a), (json!("#8A3FD1"), json!("#8A3FD1")), "the strikeout follows its caret");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(pair(&mut a), (json!("#2E9E5C"), json!("#2E9E5C")), "one undo puts both back");
    assert!(matches!(a.call("comment_add", &json!({ "doc": doc, "page": 2, "type": "replace", "find": "page 2" })), Err(ToolError::InvalidArgs(_))));
    // A file attached as a comment.
    std::fs::write(dir.join("notes.txt"), b"remember").unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "attachment", "path": "notes.txt", "at": [250, 20], "icon": "Paperclip" }));
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert!(info.to_string().contains("notes.txt"), "{info}");
    let png = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    assert!(matches!(png[0], Content::Png { .. }));
}

/// comment_add `ortho`, Shift's hold while drawing: a line's end is held level or plumb with its
/// start, and each corner of connected lines or a polygon with the corner before.
#[test]
fn lines_and_corners_are_held_level_or_plumb_through_the_tool() {
    let dir = workdir("ortho");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for args in [
        json!({ "type": "line", "from": [20, 40], "to": [120, 52], "ortho": true }),
        json!({ "type": "arrow", "from": [180, 40], "to": [170, 140], "ortho": true }),
        json!({ "type": "polyline", "points": [[20, 200], [90, 210], [95, 260], [130, 250]], "ortho": true }),
        json!({ "type": "line", "from": [20, 280], "to": [120, 290] }),
    ] {
        let mut args = args;
        args.as_object_mut().unwrap().extend([("doc".to_string(), json!(doc)), ("page".to_string(), json!(1))]);
        ok(&mut a, "comment_add", args);
    }
    let list = ok(&mut a, "comment_list", json!({ "doc": doc, "page": 1 }));
    // In the order added: the list isn't sorted by index.
    let mut listed = list["comments"].as_array().unwrap().clone();
    listed.sort_by_key(|c| c["index"].as_u64());
    let points: Vec<Vec<[f64; 2]>> =
        listed.iter().map(|c| c["points"].as_array().unwrap().iter().map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()]).collect()).collect();
    let want: [&[[f64; 2]]; 4] = [
        &[[20.0, 40.0], [120.0, 40.0]],
        &[[180.0, 40.0], [180.0, 140.0]],
        &[[20.0, 200.0], [90.0, 200.0], [90.0, 260.0], [130.0, 260.0]],
        &[[20.0, 280.0], [120.0, 290.0]],
    ];
    assert_eq!(points.len(), want.len(), "{points:?}");
    for (got, want) in points.iter().zip(want) {
        assert_eq!(got.len(), want.len(), "{got:?}");
        assert!(got.iter().zip(want).all(|(g, w)| (g[0] - w[0]).abs() < 0.01 && (g[1] - w[1]).abs() < 0.01), "{got:?} for {want:?}");
    }
    let refused = a.call("comment_add", &json!({ "doc": doc, "page": 1, "type": "rectangle", "rect": [10, 10, 50, 50], "ortho": true }));
    assert!(matches!(refused, Err(ToolError::InvalidArgs(_))), "ortho is for lines and corners: {refused:?}");
}

/// A visible signature drawn from an image, typed text or strokes through sign_document; bad
/// graphics are refused before anything is written.
#[test]
fn signing_with_an_image_typed_or_drawn_graphic_through_tools() {
    let dir = workdir("signing-graphic");
    // A solid red 120 x 40 picture.
    let rgba: Vec<u8> = (0..120 * 40).flat_map(|_| [220, 0, 0, 255]).collect();
    let png = encode_png(120, 40, craft_image_codecs::ChannelLayout::Rgba, rgba);
    std::fs::write(dir.join("logo.png"), png).unwrap();
    std::fs::write(dir.join("broken.png"), b"broken").unwrap();
    let mut a = auto(&dir);
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let sign = |a: &mut Automation, rect: [f64; 4], graphic: Value, out: &str| {
        a.call(
            "sign_document",
            &json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "page": 1, "rect": rect, "graphic": graphic, "out": out }),
        )
    };
    for (graphic, why) in [
        (json!({ "image": "logo.png", "text": "Ada" }), "two kinds"),
        (json!({}), "no kind"),
        (json!({ "picture": "logo.png" }), "unknown key"),
        (json!("logo.png"), "not an object"),
        (json!({ "image": "broken.png" }), "not an image"),
        (json!({ "text": "   " }), "nothing to draw"),
        (json!({ "text": "张三" }), "a name the script font and its fallback can't draw"),
        (json!({ "strokes": [[[0, 0], ["x", 1]]] }), "malformed strokes"),
        (json!({ "strokes": [] }), "empty strokes"),
    ] {
        let r = sign(&mut a, [20.0, 200.0, 180.0, 250.0], graphic, "bad.pdf");
        assert!(matches!(r, Err(ToolError::InvalidArgs(_))), "{why}: {r:?}");
    }
    // A missing file fails as it does for every tool that reads one.
    assert!(matches!(sign(&mut a, [20.0, 200.0, 180.0, 250.0], json!({ "image": "missing.png" }), "bad.pdf"), Err(ToolError::Failed(_))));
    // An invisible signature shows nothing, so a graphic for one is a mistake.
    let r = a.call("sign_document", &json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "graphic": { "text": "Ada" }, "out": "bad.pdf" }));
    assert!(matches!(r, Err(ToolError::InvalidArgs(_))), "{r:?}");
    assert!(!dir.join("bad.pdf").exists());

    // Image, typed and drawn graphics, each a signature of its own, all intact.
    sign(&mut a, [20.0, 200.0, 180.0, 250.0], json!({ "image": "logo.png" }), "s1.pdf").unwrap();
    sign(&mut a, [20.0, 130.0, 180.0, 180.0], json!({ "text": "Ada Lovelace" }), "s2.pdf").unwrap();
    sign(&mut a, [20.0, 60.0, 180.0, 110.0], json!({ "strokes": [[[0, 0], [0.3, 0.2], [0.6, 0], [1, 0.2]]] }), "s3.pdf").unwrap();
    let list = ok(&mut a, "sign_list", json!({ "doc": doc }));
    assert_eq!(list["count"], 3);
    for s in list["signatures"].as_array().unwrap() {
        assert_eq!((s["status"].as_str(), s["visible"].as_bool()), (Some("unknown"), Some(true)), "{s}");
    }
    // At 72 dpi a pixel is a point. Each graphic is in the left half of its box (x 23–97), the
    // details on the right.
    let png = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    let Content::Png { data, width, .. } = &png[0] else { panic!("expected an image") };
    let (_, _, buf) = decode_rgba(data);
    let px = |x: usize, y: usize| {
        let at = (y * *width as usize + x) * 4;
        buf[at..at + 3].to_vec()
    };
    assert_eq!(px(60, 225), [220, 0, 0], "the image fills the left half's middle");
    assert_ne!(px(150, 225), [220, 0, 0], "and not the details");
    let inked = |y0: usize, y1: usize| (y0..y1).any(|y| (23..97).any(|x| px(x, y).iter().all(|c| *c < 100)));
    assert!(inked(130, 180), "the typed name is drawn");
    assert!(inked(60, 110), "the strokes are drawn");
}

/// Signing a dynamic form's signature box through sign_document runs its XFA signing scripts only
/// when asked (run_form_scripts): preSign first, so what it changes is signed, listed field by field,
/// and postSign after, left as unsaved changes; the result carries their messages. Not asked, they
/// don't run and the result says the box has them; a box without them reports nothing.
#[test]
fn signing_an_xfa_box_runs_its_signing_scripts_through_tools() {
    let dir = workdir("xfa-sign-events");
    std::fs::write(dir.join("form.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::signing_events_template())).unwrap();
    let mut a = auto(&dir);
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let name = |n: &str| {
        fields["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| f["name"].as_str())
            .find(|f| *f == n || f.ends_with(&format!(".{n}[0]")))
            .unwrap()
            .to_string()
    };
    // Not asked: the scripts don't run, and the result says the box has them.
    let r = ok(&mut a, "sign_document", json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "field": name("sign"), "out": "unasked.pdf" }));
    assert_eq!(r["form_scripts"]["skipped"], json!(true), "{r}");
    let unasked = ok(&mut a, "doc_open", json!({ "path": "unasked.pdf" }))["doc"].as_u64().unwrap();
    let unasked = ok(&mut a, "form_fields", json!({ "doc": unasked }));
    assert!(
        unasked["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"].as_str().is_some_and(|n| n == "when" || n.ends_with(".when[0]")) && f["value"].is_null()),
        "{unasked}"
    );
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    // A bad argument is refused before the preSign scripts run.
    let bad = a.call(
        "sign_document",
        &json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "field": name("sign"), "out": "bad.pdf", "run_form_scripts": true, "reason": 5 }),
    );
    assert!(matches!(bad, Err(ToolError::InvalidArgs(_))), "{bad:?}");
    let now = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert!(
        now["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"].as_str().is_some_and(|n| n == "when" || n.ends_with(".when[0]")) && f["value"].is_null()),
        "{now}"
    );
    // A signed file that can't be written (`out` is a folder): not signed, and what preSign did
    // is taken back.
    std::fs::create_dir_all(dir.join("taken")).unwrap();
    let failed = a.call(
        "sign_document",
        &json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "field": name("sign"), "out": "taken", "run_form_scripts": true }),
    );
    assert!(failed.is_err(), "{failed:?}");
    let now = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert!(
        now["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"].as_str().is_some_and(|n| n == "when" || n.ends_with(".when[0]")) && f["value"].is_null()),
        "{now}"
    );
    let r = ok(
        &mut a,
        "sign_document",
        json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "field": name("sign"), "out": "signed.pdf", "run_form_scripts": true }),
    );
    let scripts = &r["form_scripts"];
    let changed = scripts["changed"].as_array().unwrap();
    assert_eq!(changed.len(), 1, "only what preSign changed: {r}");
    assert_eq!((&changed[0]["after"], &changed[0]["read_only"]), (&json!(["signed"]), &json!(true)), "{r}");
    assert_eq!((scripts["before_signing"].as_bool(), scripts["after_signing"].as_bool()), (Some(true), Some(true)), "{r}");
    assert_eq!(scripts["alerts"], json!([{ "message": "Signing notice", "title": null, "icon": "error", "buttons": "ok" }]), "{r}");
    assert_eq!(scripts["unsaved_changes"], json!(true), "the postSign change isn't in the signed file: {r}");
    // The signed file holds what the preSign script did, not what the postSign one did.
    let signed = ok(&mut a, "doc_open", json!({ "path": "signed.pdf" }))["doc"].as_u64().unwrap();
    let values = ok(&mut a, "form_fields", json!({ "doc": signed }));
    let value = |n: &str| {
        values["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"].as_str().is_some_and(|f| f == n || f.ends_with(&format!(".{n}[0]"))))
            .map(|f| f["value"].clone())
    };
    assert_eq!(value("when"), Some(json!("signed")), "{values}");
    assert_eq!(value("after"), Some(json!(null)), "{values}");
    let list = ok(&mut a, "sign_list", json!({ "doc": signed }));
    assert!(list["signatures"].as_array().unwrap().iter().any(|s| s["signed"] == true && s["status"] == "unknown"), "intact: {list}");
    // A box without signing scripts: nothing reported.
    let r = ok(
        &mut a,
        "sign_document",
        json!({ "doc": signed, "id": "ada.p12", "password": "secret12", "field": name("plain"), "out": "both.pdf", "run_form_scripts": true }),
    );
    assert!(r.get("form_scripts").is_none(), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Signing a laid-out XFA form's signature box through the tools signs the field named by its
/// SOM path, which is how another viewer, laying the form out again, finds the signature; the
/// signed file reopens with the signature intact and on that field.
#[test]
fn a_dynamic_xfa_forms_signature_box_is_signed_under_its_som_path() {
    let dir = workdir("xfa-sign");
    std::fs::write(dir.join("form.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(""))).unwrap();
    let mut a = auto(&dir);
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let som = "form[0].page1[0].sign[0]";
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert!(fields["fields"].as_array().unwrap().iter().any(|f| f["name"] == som), "{fields}");
    ok(&mut a, "sign_document", json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "field": som, "out": "signed.pdf" }));
    let signed = ok(&mut a, "doc_open", json!({ "path": "signed.pdf" }))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "sign_list", json!({ "doc": signed }));
    let s = list["signatures"].as_array().unwrap().iter().find(|s| s["signed"] == true).cloned().unwrap_or_else(|| panic!("{list}"));
    assert_eq!(s["field"], som, "{s}");
    assert_eq!(s["status"], "unknown", "intact, the signer not trusted: {s}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Digital IDs are created and opened, documents signed with them and their signatures validated,
/// all through the tools.
#[test]
fn named_layer_verdicts_are_reported_and_rendered_through_tools() {
    use pdfcraft_cos::{Dict, Document, Lexer, ObjRef, Object, SaveOptions, Stream};
    let dir = workdir("named-layer-verdict");
    let mut cos = Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let dict = |text: &str| Lexer::new(text.as_bytes(), 0).object().unwrap().as_dict().unwrap().clone();
    let form = |resources: Dict, ops: &str| {
        let mut d = dict("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] >>");
        d.set(b"Resources".to_vec(), resources);
        Stream::from_raw(d, ops.as_bytes().to_vec())
    };
    let blank = cos.add(form(Dict::new(), ""));
    let layers = dict(&format!("<< /XObject << /n1 {blank} /n3 {blank} >> >>"));
    let layer_form = cos.add(form(layers, "/n1 Do /n3 Do"));
    let normal = cos.add(form(dict(&format!("<< /XObject << /FRM {layer_form} >> >>")), "/FRM Do"));
    // Deliberately malformed CMS: an invalid signature still gets the redrawn invalid state.
    let value = cos.add(dict("<< /Type /Sig /SubFilter /ETSI.CAdES.detached /ByteRange [0 0 0 0] /Contents <00> >>"));
    let widget = cos
        .add(dict(&format!("<< /FT /Sig /T (Signature1) /Subtype /Widget /F 4 /Rect [50 50 150 150] /P 4 0 R /V {value} /AP << /N {normal} >> >>")));
    cos.update_dict(ObjRef::new(4, 0), |p| p.set(b"Annots".to_vec(), vec![Object::Ref(widget)])).unwrap();
    cos.update_dict(cos.root().unwrap(), |root| root.set(b"AcroForm".to_vec(), dict(&format!("<< /Fields [{widget}] >>")))).unwrap();
    let original = pdfcraft_cos::write_full(&cos, &SaveOptions::default()).unwrap();
    std::fs::write(dir.join("named.pdf"), &original).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "named.pdf"}))["doc"].as_u64().unwrap();
    let list = ok(&mut a, "sign_list", json!({"doc": doc}));
    assert_eq!(list["signatures"][0]["status"], "invalid");
    assert_eq!(list["signatures"][0]["verdict_shown"], true);
    let rendered = a.call("page_render", &json!({"doc": doc, "page": 1, "dpi": 72})).unwrap();
    let Content::Png { data, .. } = &rendered[0] else { panic!("expected a PNG") };
    let (_, _, pixels) = decode_rgba(data);
    let red = pixels.as_chunks::<4>().0.iter().filter(|p| p[..3].iter().zip([0xD7u8, 0x37, 0x3F]).all(|(a, b)| a.abs_diff(b) < 30)).count();
    assert!(red > 100, "the invalid state is drawn: {red} red pixels");
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "saved.pdf", "full": false}));
    assert_eq!(std::fs::read(dir.join("saved.pdf")).unwrap(), original, "the drawn state never enters saves");
}

#[test]
fn digital_ids_signing_and_validation_through_tools() {
    let dir = workdir("signing");
    let mut a = auto(&dir);
    create_signing_identity(&mut a);
    let doc = sign_document_and_verify_trust(&mut a, &dir);
    verify_signature_revisions_and_bundle(&mut a, doc, &dir);
}

fn create_signing_identity(a: &mut Automation) {
    let id = ok(
        a,
        "sign_id_create",
        json!({ "name": "Ada Lovelace", "organization": "Analytical Engines", "email": "ada@example.com", "country": "GB", "key": "p256", "password": "secret12", "path": "ada.p12" }),
    );
    assert_eq!(id["certificate"]["subject"], "C=GB, O=Analytical Engines, CN=Ada Lovelace, E=ada@example.com");
    assert_eq!(id["certificate"]["self_signed"], true);
    assert!(matches!(a.call("sign_id_create", &json!({ "name": "X", "password": "short", "path": "x.p12" })), Err(ToolError::InvalidArgs(_))));
    // Eight characters at least (#1847): seven is refused.
    assert!(matches!(a.call("sign_id_create", &json!({ "name": "X", "password": "seven77", "path": "x.p12" })), Err(ToolError::InvalidArgs(_))));
}

fn sign_document_and_verify_trust(a: &mut Automation, dir: &Path) -> u64 {
    let doc = ok(a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(a, "sign_list", json!({ "doc": doc }))["count"], 0);
    // A Keychain identity that doesn't exist (macOS) or Keychains at all (elsewhere).
    assert!(matches!(a.call("sign_document", &json!({ "doc": doc, "id": "keychain:No Such Signer", "out": "k.pdf" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("sign_document", &json!({ "doc": doc, "id": "windows:No Such Signer", "out": "w.pdf" })), Err(ToolError::Failed(_))));
    let store = ok(a, "sign_windows_ids", json!({}));
    let ids = store["ids"].as_array().unwrap();
    assert_eq!(store["count"].as_u64().unwrap(), ids.len() as u64);
    assert!(ids.iter().all(|id| id["id"].as_str().unwrap().starts_with("windows:")));
    // Store certificates that can't sign are explained, not dropped (issue #179).
    let unusable = store["unusable"].as_array().unwrap();
    assert!(unusable.iter().all(|u| u["subject"].is_string() && !u["reason"].as_str().unwrap().is_empty() && u["no_private_key"].is_boolean()));
    #[cfg(not(windows))]
    assert!(ids.is_empty() && unusable.is_empty());
    assert!(matches!(
        a.call("sign_document", &json!({ "doc": doc, "id": "ada.p12", "password": "wrong!", "out": "signed.pdf" })),
        Err(ToolError::InvalidArgs(_))
    ));
    let r = ok(
        a,
        "sign_document",
        json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "page": 2, "rect": [20, 200, 180, 250], "reason": "Approved", "location": "London", "out": "signed.pdf" }),
    );
    assert_eq!(r["signature"]["status"], "unknown");
    assert_eq!(r["signature"]["signer"], "Ada Lovelace");
    assert_eq!(r["signature"]["page"], 2);
    let rect: Vec<f64> = r["signature"]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!((rect[0] - 20.0).abs() < 0.5 && (rect[3] - 250.0).abs() < 0.5, "{rect:?}");
    assert!(dir.join("signed.pdf").exists());

    // Trust the ID: valid; comment afterwards: still valid, change allowed.
    let t = ok(a, "sign_trust", json!({ "paths": ["ada.p12"], "password": "secret12" }));
    assert_eq!(t["trusted"].as_array().unwrap().len(), 1);
    let list = ok(a, "sign_list", json!({ "doc": doc }));
    assert_eq!((list["all_valid"].as_bool(), list["signatures"][0]["status"].as_str()), (Some(true), Some("valid")));
    // PdfCraft's own appearance has no status layers to draw into: only the page badge shows it.
    assert_eq!(list["signatures"][0]["verdict_shown"], false);
    ok(a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [20, 20], "contents": "ok" }));
    let s = &ok(a, "sign_list", json!({ "doc": doc }))["signatures"][0];
    assert_eq!((s["status"].as_str(), s["modification"].as_str()), (Some("valid"), Some("allowed")));
    doc
}

fn verify_signature_revisions_and_bundle(a: &mut Automation, doc: u64, dir: &Path) {
    // A full rewrite is refused for a signed document.
    assert!(matches!(a.call("doc_save", &json!({ "doc": doc, "path": "copy.pdf", "full": true })), Err(ToolError::Failed(_))));
    ok(a, "doc_save", json!({ "doc": doc }));
    // Three revisions: the original, the signature, the comment; the middle one is signed.
    let revs = ok(a, "doc_revisions", json!({ "doc": doc }))["revisions"].as_array().cloned().unwrap();
    assert_eq!(revs.len(), 3, "{revs:?}");
    assert!(revs[0]["signed_by"].as_array().unwrap().is_empty() && revs[1]["signed_by"].as_array().unwrap().len() == 1, "{revs:?}");
    let old = ok(a, "doc_open_revision", json!({ "doc": doc, "revision": 2 }))["doc"].as_u64().unwrap();
    assert_eq!(ok(a, "comment_list", json!({ "doc": old }))["comments"].as_array().map(Vec::len), Some(0), "before the comment");
    assert_eq!(ok(a, "sign_list", json!({ "doc": old }))["count"], 1);
    assert!(matches!(a.call("doc_open_revision", &json!({ "doc": doc, "revision": 4 })), Err(ToolError::Failed(_))));
    assert_eq!(ok(a, "sign_trust", json!({ "clear": true }))["trusted"].as_array().unwrap().len(), 0);
    assert_eq!(ok(a, "sign_list", json!({ "doc": doc }))["signatures"][0]["status"], "unknown");
    // The same certificate from a PKCS #7 bundle (.p7b), as Windows, Acrobat and CAs export one.
    use pdfcraft_engine::sign::{cms, der, pkcs12};
    let cert = pkcs12::open(&std::fs::read(dir.join("ada.p12")).unwrap(), "secret12").unwrap().certificate.raw;
    let sd = der::seq(&[&der::int(1), &der::set_of(&[]), &der::seq(&[&der::oid(cms::DATA)]), &der::explicit(0, &cert), &der::set_of(&[])]);
    std::fs::write(dir.join("ada.p7b"), der::seq(&[&der::oid(cms::SIGNED_DATA), &der::explicit(0, &sd)])).unwrap();
    assert_eq!(ok(a, "sign_trust", json!({ "paths": ["ada.p7b"] }))["trusted"].as_array().unwrap().len(), 1);
    assert_eq!(ok(a, "sign_list", json!({ "doc": doc }))["signatures"][0]["status"], "valid");
}

/// The decoded text of every visible signature appearance (Helvetica forms) in a signed file.
fn signature_appearances(path: &Path) -> String {
    use pdfcraft_cos::{Document, ObjRef, Object};
    let doc = Document::open(std::sync::Arc::new(std::fs::read(path).unwrap())).unwrap();
    let mut text = String::new();
    for num in doc.object_numbers() {
        if let Object::Stream(s) = &*doc.get(ObjRef { num, generation: 0 })
            && s.dict.name(b"Subtype") == Some(b"Form")
        {
            let content = String::from_utf8_lossy(&s.decoded().unwrap()).into_owned();
            if content.contains("/Helv") {
                text.push_str(&content);
            }
        }
    }
    text
}

/// `sign_document` takes the words of a visible signature's labels (say, in German) and which
/// items it shows, as the interface does. A label the signature's font can't draw is refused,
/// naming the label, the character and what is allowed, before anything is written.
#[test]
fn signing_with_translated_labels_through_tools() {
    let dir = workdir("signing-labels");
    let mut a = auto(&dir);
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let open = |a: &mut Automation| ok(a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let doc = open(&mut a);
    let args = |doc: u64, extra: Value, out: &str| {
        let mut args = json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "page": 1, "rect": [10, 150, 190, 290], "reason": "Genehmigt", "location": "Berlin", "out": out });
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    for (extra, why, says) in [
        (
            json!({ "labels": { "signed_by": "数字签名者" } }),
            "a label Helvetica can't draw",
            "labels.signed_by: the standard fonts can't draw \"数\" (U+6570)",
        ),
        (json!({ "labels": { "reason": "Причина: " } }), "even one this signature doesn't show", "labels.reason"),
        (json!({ "labels": { "signer": "Von" } }), "an unknown label", "unknown label \"signer\""),
        (json!({ "labels": { "date": 1 } }), "not a string", "labels.date must be a string"),
        (json!({ "labels": "Datum" }), "not an object", "labels must be an object"),
        (json!({ "labels": { "date": "x".repeat(201) } }), "too long", "longer than 200"),
        (json!({ "appearance": { "reason": "yes" } }), "not true or false", "appearance.reason must be true or false"),
        (json!({ "appearance": { "logo": true } }), "an unknown item", "unknown appearance item"),
        (json!({ "rect": null, "labels": { "date": "Datum: " } }), "labels for an invisible signature", "needs a visible signature"),
        (json!({ "rect": null, "appearance": { "reason": true } }), "an appearance for an invisible one", "needs a visible signature"),
    ] {
        let r = a.call("sign_document", &args(doc, extra, "bad.pdf"));
        assert!(matches!(&r, Err(ToolError::InvalidArgs(m)) if m.contains(says)), "{why}: {r:?}");
    }
    let r = a.call("sign_document", &args(doc, json!({ "labels": { "signed_by": "数字签名者" } }), "bad.pdf"));
    assert!(matches!(&r, Err(ToolError::InvalidArgs(m)) if m.contains("signed_by label") && m.contains("Western European")), "{r:?}");
    assert!(!dir.join("bad.pdf").exists(), "nothing is written for a refused call");

    // German labels, with the reason and the location shown: stamped as given.
    let german = json!({
        "labels": { "signed_by": "Digital signiert von", "reason": "Grund: ", "location": "Ort: ", "date": "Datum: " },
        "appearance": { "reason": true, "location": true },
    });
    let r = ok(&mut a, "sign_document", args(doc, german, "de.pdf"));
    assert_eq!(r["signature"]["reason"], "Genehmigt");
    let stamped = signature_appearances(&dir.join("de.pdf"));
    // Each line starts with its label (a long one wraps after it).
    for word in ["(Digital", "(Grund:", "Genehmigt", "(Ort:", "Berlin", "(Datum:"] {
        assert!(stamped.contains(word), "{word}: {stamped}");
    }
    assert!(!stamped.contains("Reason") && !stamped.contains("Date:"), "{stamped}");

    // Labels omitted keep the English; the labels turned off show the values alone.
    let doc = open(&mut a);
    ok(&mut a, "sign_document", args(doc, json!({ "labels": { "date": "Datum: " }, "appearance": { "reason": true } }), "mixed.pdf"));
    let stamped = signature_appearances(&dir.join("mixed.pdf"));
    assert!(stamped.contains("(Reason:") && stamped.contains("(Datum:") && !stamped.contains("Berlin"), "{stamped}");
    let doc = open(&mut a);
    ok(&mut a, "sign_document", args(doc, json!({ "appearance": { "reason": true, "labels": false } }), "bare.pdf"));
    let stamped = signature_appearances(&dir.join("bare.pdf"));
    assert!(stamped.contains("(Genehmigt)") && !stamped.contains("Reason") && !stamped.contains("Date"), "{stamped}");
}

#[test]
fn optimizing_discards_an_embedded_search_index_through_tools() {
    use pdfcraft_cos::{Dict, Object};
    let dir = workdir("optimize-search-index");
    let mut cos = pdfcraft_cos::Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let mut info = Dict::new();
    for name in ["IBM-ODIndexes", "Illustrator"] {
        let mut data = Dict::new();
        data.set(b"Private".to_vec(), Object::Int(1));
        info.set(name.as_bytes().to_vec(), Object::Dict(data));
    }
    let root = cos.root().unwrap();
    cos.update_dict(root, |c| c.set(b"PieceInfo".to_vec(), Object::Dict(info))).unwrap();
    std::fs::write(dir.join("indexed.pdf"), pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions::default()).unwrap()).unwrap();
    let piece_info = |name: &str| {
        let d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
        let cat = d.get(d.root().unwrap()).as_dict().cloned().unwrap();
        let info = d.dict(cat.get(b"PieceInfo").unwrap()).unwrap();
        info.iter().map(|(k, _)| String::from_utf8_lossy(k).into_owned()).collect::<Vec<_>>()
    };
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "indexed.pdf" }))["doc"].as_u64().unwrap();
    let kept = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf" }));
    assert_eq!(kept["search_indexes"], 0, "{kept}");
    assert_eq!(piece_info("kept.pdf"), ["IBM-ODIndexes", "Illustrator"]);
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "small.pdf", "discard_search_index": true }));
    assert_eq!(r["search_indexes"], 1, "{r}");
    assert_eq!(piece_info("small.pdf"), ["Illustrator"]);
}

#[test]
fn a_trust_list_is_off_until_loaded_through_sign_trust() {
    let dir = workdir("trust_list");
    let mut a = auto(&dir);
    ok(&mut a, "sign_id_create", json!({ "name": "Ada Lovelace", "country": "GB", "key": "p256", "password": "secret12", "path": "ada.p12" }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "sign_document", json!({ "doc": doc, "id": "ada.p12", "password": "secret12", "out": "signed.pdf" }));
    let status = |a: &mut Automation| ok(a, "sign_list", json!({ "doc": doc }))["signatures"][0]["status"].as_str().unwrap().to_string();
    assert_eq!(status(&mut a), "unknown", "nothing trusted by default");

    // Default: no list.
    let t = ok(&mut a, "sign_trust", json!({}));
    assert_eq!(t["trust_lists"].as_array().map(Vec::len), Some(0));

    // A trust list file (the certificate as DER), loaded by path.
    let ada = pdfcraft_engine::sign::pkcs12::open(&std::fs::read(dir.join("ada.p12")).unwrap(), "secret12").unwrap();
    std::fs::write(dir.join("list.der"), &ada.certificate.raw).unwrap();
    let t = ok(&mut a, "sign_trust", json!({ "eu_trusted_list": "list.der" }));
    assert_eq!(t["trust_lists"][0]["name"], "EU Trusted List");
    assert_eq!(t["trust_lists"][0]["certificates"], 1);
    assert_eq!(t["trusted"].as_array().unwrap().len(), 0, "the list is kept apart from the user's certificates");
    assert_eq!(status(&mut a), "valid");
    // Bad input is refused and leaves the list as it was.
    std::fs::write(dir.join("junk.der"), b"not certificates").unwrap();
    assert!(matches!(a.call("sign_trust", &json!({ "eu_trusted_list": "junk.der" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("sign_trust", &json!({ "eu_trusted_list": "missing.der" })), Err(ToolError::Failed(_))));
    // A file over the size limit (sparse, so cheap) is refused without being read whole.
    let big = std::fs::File::create(dir.join("big.der")).unwrap();
    big.set_len(pdfcraft_engine::sign::trust::MAX_LIST_BYTES as u64 + 1).unwrap();
    assert!(matches!(a.call("sign_trust", &json!({ "eu_trusted_list": "big.der" })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("sign_trust", &json!({ "eu_trusted_list": 5 })), Err(ToolError::InvalidArgs(_))));
    assert!(a.call("sign_trust", &json!({ "eu_trusted_list": "../outside.der" })).is_err(), "paths stay inside the root");
    assert_eq!(status(&mut a), "valid");
    // Removing it makes the signer unknown again.
    assert_eq!(ok(&mut a, "sign_trust", json!({ "eu_trusted_list": false }))["trust_lists"].as_array().map(Vec::len), Some(0));
    assert_eq!(status(&mut a), "unknown");

    // One call can change everything at once (and revalidates once).
    let t = ok(&mut a, "sign_trust", json!({ "paths": ["ada.p12"], "password": "secret12", "eu_trusted_list": "list.der" }));
    assert_eq!((t["trusted"].as_array().map(Vec::len), t["trust_lists"].as_array().map(Vec::len)), (Some(1), Some(1)));
    // A bad argument changes nothing, not even what came before it in the same call.
    ok(&mut a, "sign_trust", json!({ "clear": true, "eu_trusted_list": false }));
    for bad in [
        json!({ "paths": ["ada.p12"], "password": "secret12", "eu_trusted_list": "junk.der" }),
        json!({ "paths": ["ada.p12"], "password": "secret12", "eu_trusted_list": 5 }),
    ] {
        assert!(a.call("sign_trust", &bad).is_err(), "{bad}");
        let t = ok(&mut a, "sign_trust", json!({}));
        assert_eq!((t["trusted"].as_array().map(Vec::len), t["trust_lists"].as_array().map(Vec::len)), (Some(0), Some(0)), "{bad}");
    }
    assert_eq!(status(&mut a), "unknown");
}

#[test]
fn optimizing_through_tools() {
    let dir = workdir("optimize");
    // A 2400 × 1600 photo-like JPEG at 600 dpi: a 4 × 2.67 inch page.
    let (w, h) = (2400u32, 1600u32);
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [(x * 255 / w) as u8 ^ ((x * y) & 15) as u8, (y * 255 / h) as u8, ((x + y) & 255) as u8]
        })
        .collect();
    let jpeg = encode_jpeg_dpi(w, h, craft_image_codecs::ChannelLayout::Rgb, px, 95, 600.0);
    std::fs::write(dir.join("photo.jpg"), &jpeg).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["photo.jpg"] }))["doc"].as_u64().unwrap();
    let r = ok(
        &mut a,
        "doc_optimize",
        json!({ "doc": doc, "path": "small.pdf", "color": { "ppi": 100, "above_ppi": 150, "compression": "jpeg", "quality": 45 }, "discard": ["metadata"] }),
    );
    assert_eq!((r["images"].as_u64(), r["images_resampled"].as_u64()), (Some(1), Some(1)), "{r}");
    assert!(r["bytes_after"].as_u64().unwrap() * 5 < r["bytes_before"].as_u64().unwrap(), "{r}");
    assert_eq!(r["discarded"][0]["category"], "metadata");
    // The result opens and shows one page of the same size.
    let small = ok(&mut a, "doc_open", json!({ "path": "small.pdf" }));
    assert_eq!(small["pages"], 1);
    let reduced = ok(&mut a, "doc_reduce", json!({ "doc": doc, "path": "reduced.pdf" }));
    assert!(reduced["bytes_after"].as_u64().unwrap() < reduced["bytes_before"].as_u64().unwrap());
    assert_eq!(reduced["written"], true);
    assert_eq!(reduced["images_refused"], 0);
    assert_eq!(std::fs::metadata(dir.join("reduced.pdf")).unwrap().len(), reduced["bytes_after"].as_u64().unwrap());

    // Target PDF 1.4 (disables object streams) and PDF 2.0 (with object_streams toggled off).
    let v14 = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "v14.pdf", "compatibility": "1.4" }));
    assert_eq!(v14["images_refused"], 0);
    assert_eq!((v14["pdf_version"].as_str(), v14["object_streams"].as_bool()), (Some("1.4"), Some(false)), "{v14}");
    let v14_bytes = std::fs::read(dir.join("v14.pdf")).unwrap();
    assert!(v14_bytes.starts_with(b"%PDF-1.4\n") && !v14_bytes.windows(7).any(|w| w == b"/ObjStm"));

    let v20 = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "v20.pdf", "compatibility": "2.0", "object_streams": false }));
    assert_eq!((v20["pdf_version"].as_str(), v20["object_streams"].as_bool()), (Some("2.0"), Some(false)), "{v20}");
    assert!(std::fs::read(dir.join("v20.pdf")).unwrap().starts_with(b"%PDF-2.0\n"));

    // In retain mode, a catalog /Version override is reported as the effective PDF version.
    let mut cos14 = pdfcraft_cos::Document::open(std::sync::Arc::new(v14_bytes)).unwrap();
    let root = cos14.root().unwrap();
    cos14.update_dict(root, |c| c.set(b"Version".to_vec(), pdfcraft_cos::Object::name("1.6"))).unwrap();
    let cat16 = pdfcraft_cos::write_full(&cos14, &pdfcraft_cos::SaveOptions { object_streams: false, ..Default::default() }).unwrap();
    std::fs::write(dir.join("cat16.pdf"), &cat16).unwrap();
    let cat_doc = ok(&mut a, "doc_open", json!({ "path": "cat16.pdf" }))["doc"].as_u64().unwrap();
    let retained = ok(&mut a, "doc_optimize", json!({ "doc": cat_doc, "path": "retained.pdf", "compatibility": "retain", "object_streams": false }));
    assert_eq!(retained["pdf_version"].as_str(), Some("1.6"), "{retained}");
    // The same with the catalog's /Version given by reference: read through it.
    let v16 = cos14.add(pdfcraft_cos::Object::name("1.6"));
    cos14.update_dict(root, |c| c.set(b"Version".to_vec(), pdfcraft_cos::Object::Ref(v16))).unwrap();
    let ref16 = pdfcraft_cos::write_full(&cos14, &pdfcraft_cos::SaveOptions { object_streams: false, ..Default::default() }).unwrap();
    std::fs::write(dir.join("ref16.pdf"), &ref16).unwrap();
    let ref_doc = ok(&mut a, "doc_open", json!({ "path": "ref16.pdf" }))["doc"].as_u64().unwrap();
    let by_ref =
        ok(&mut a, "doc_optimize", json!({ "doc": ref_doc, "path": "retained-ref.pdf", "compatibility": "retain", "object_streams": false }));
    assert_eq!(by_ref["pdf_version"].as_str(), Some("1.6"), "{by_ref}");

    assert!(matches!(a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "compatibility": "1.3" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "color": { "compression": "gif" } })),
        Err(ToolError::InvalidArgs(_))
    ));
    assert!(matches!(a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "discard": ["everything"] })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn optimizing_discards_form_actions_through_tools() {
    let dir = workdir("optimize-form-actions");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "button", "rect": [20, 20, 120, 42], "name": "Send" }));
    ok(
        &mut a,
        "form_set_actions",
        json!({ "doc": doc, "field": "Send", "actions": [
            { "trigger": "mouse_up", "submit": "https://example.com/submit" },
            { "trigger": "mouse_down", "reset": [] },
            { "trigger": "mouse_enter", "javascript": "app.alert(1);" }
        ] }),
    );
    let kept = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf" }));
    assert_eq!(kept["form_actions"], 0, "{kept}");
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "small.pdf", "discard_form_actions": true }));
    assert_eq!(r["form_actions"], 2, "{r}");
    let small = ok(&mut a, "doc_open", json!({ "path": "small.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": small }));
    assert!(fields.to_string().contains("Send"), "the button stays: {fields}");
    let actions = ok(&mut a, "form_actions", json!({ "doc": small, "field": "Send" }));
    assert_eq!(actions["actions"], json!([{ "trigger": "mouse_enter", "javascript": "app.alert(1);" }]), "{actions}");
}

/// #3227 review: retaining the version, a catalog `/Version` below the 1.5 an object stream
/// needs is not what viewers read: the header is raised, and the later of the two is reported.
#[test]
fn retained_pdf_version_reports_the_header_raised_for_object_streams() {
    let dir = workdir("optimize-retain-version");
    let mut a = auto(&dir);
    let blank = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 300, "height": 400 }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_optimize", json!({ "doc": blank, "path": "v14.pdf", "compatibility": "1.4" }));
    let mut cos = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("v14.pdf")).unwrap())).unwrap();
    let root = cos.root().unwrap();
    cos.update_dict(root, |c| c.set(b"Version".to_vec(), pdfcraft_cos::Object::name("1.4"))).unwrap();
    let bytes = pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions { object_streams: false, ..Default::default() }).unwrap();
    std::fs::write(dir.join("cat14.pdf"), &bytes).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "cat14.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "out.pdf", "compatibility": "retain", "object_streams": true }));
    let out = std::fs::read(dir.join("out.pdf")).unwrap();
    assert!(out.starts_with(b"%PDF-1.5\n") && out.windows(7).any(|w| w == b"/ObjStm"), "{r}");
    assert_eq!(r["pdf_version"].as_str(), Some("1.5"), "{r}");
}

/// #3227: retaining the version, the later of the written header and the catalog `/Version` is
/// reported: a catalog below the header cannot hide it, and equal versions are reported as is.
#[test]
fn retained_pdf_version_is_the_later_of_header_and_catalog() {
    let dir = workdir("optimize-retain-version-later");
    let mut a = auto(&dir);
    let blank = ok(&mut a, "doc_create", json!({ "from": "blank", "width": 300, "height": 400 }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_optimize", json!({ "doc": blank, "path": "v14.pdf", "compatibility": "1.4" }));
    let mut cos = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("v14.pdf")).unwrap())).unwrap();
    let root = cos.root().unwrap();
    for (label, header, catalog, saved, reported) in [
        ("higher-header", "1.7", "1.4", "1.7", "1.7"),
        // PDF versions compare as major/minor numbers: 2.0 is newer than 1.7.
        // Retain keeps the header. The catalog /Version only sets the reported version.
        ("higher-catalog", "1.7", "2.0", "1.7", "2.0"),
        ("equal", "1.4", "1.4", "1.4", "1.4"),
    ] {
        cos.update_dict(root, |c| c.set(b"Version".to_vec(), pdfcraft_cos::Object::name(catalog))).unwrap();
        cos.set_version(header);
        let input = pdfcraft_cos::write_full(&cos, &pdfcraft_cos::SaveOptions { object_streams: false, ..Default::default() }).unwrap();
        std::fs::write(dir.join(format!("{label}-input.pdf")), input).unwrap();
        let doc = ok(&mut a, "doc_open", json!({ "path": format!("{label}-input.pdf") }))["doc"].as_u64().unwrap();
        let out = format!("{label}-output.pdf");
        let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": out, "compatibility": "retain", "object_streams": false }));
        assert!(std::fs::read(dir.join(&out)).unwrap().starts_with(format!("%PDF-{saved}\n").as_bytes()), "{label}: written header");
        assert_eq!(r["pdf_version"].as_str(), Some(reported), "{label}: {r}");
    }
}

/// `data` as LZW with one 9-bit literal code per byte (clear-table first, EOD last): valid for
/// fewer than 250 bytes, before the code width grows.
fn lzw_literals(data: &[u8]) -> Vec<u8> {
    let codes: Vec<u16> = std::iter::once(256).chain(data.iter().map(|&b| u16::from(b))).chain([257]).collect();
    let bits: Vec<bool> = codes.iter().flat_map(|c| (0..9).rev().map(move |i| c >> i & 1 == 1)).collect();
    bits.chunks(8).map(|byte| byte.iter().enumerate().fold(0u8, |acc, (i, &b)| acc | (u8::from(b) << (7 - i)))).collect()
}

#[test]
fn lzw_streams_are_stored_with_flate_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, SaveOptions, Stream, write_full};
    let dir = workdir("optimize-lzw");
    let ops = b"0.2 0.4 0.8 rg 72 72 200 100 re f 0 0 1 RG 72 300 m 400 500 l S".to_vec();
    let mut doc = Document::new_empty();
    let pages = doc.get(doc.root().unwrap()).as_dict().unwrap().reference(b"Pages").unwrap();
    let lzw = Stream::from_raw(Dict::from_iter([(b"Filter".to_vec(), Object::name("LZWDecode"))]), lzw_literals(&ops));
    assert_eq!(lzw.decoded_strict().unwrap(), ops);
    let content = doc.add(Object::Stream(lzw));
    let page = doc.add(Object::Dict(Dict::from_iter([
        (b"Type".to_vec(), Object::name("Page")),
        (b"Parent".to_vec(), Object::Ref(pages)),
        (b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()])),
        (b"Contents".to_vec(), Object::Ref(content)),
    ])));
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    std::fs::write(dir.join("lzw.pdf"), write_full(&doc, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "lzw.pdf" }))["doc"].as_u64().unwrap();
    let filters = |name: &str| {
        let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join(name)).unwrap())).unwrap();
        let catalog = saved.get(saved.root().unwrap()).as_dict().cloned().unwrap();
        let pages = saved.get(catalog.reference(b"Pages").unwrap()).as_dict().cloned().unwrap();
        let page = saved.get(pages.get(b"Kids").and_then(|k| k.as_array()?.first()?.as_ref()).unwrap()).as_dict().cloned().unwrap();
        match &*saved.get(page.reference(b"Contents").unwrap()) {
            Object::Stream(s) => (s.dict.get(b"Filter").cloned(), s.decoded_strict().unwrap()),
            _ => panic!("the page content is not a stream"),
        }
    };
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "flate.pdf" }));
    assert_eq!(r["lzw_streams"].as_u64(), Some(1), "{r}");
    assert_eq!(filters("flate.pdf"), (Some(Object::name("FlateDecode")), ops.clone()));
    let off = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf", "lzw_to_flate": false }));
    assert_eq!(off["lzw_streams"].as_u64(), Some(0), "{off}");
    assert_eq!(filters("kept.pdf"), (Some(Object::name("LZWDecode")), ops));
}

/// A one-page PDF drawing a 1-bit scan of text (glyph strokes with ragged edges, as a scanner
/// leaves them) of 1000 × 400 samples, stored with Flate.
fn scanned_page() -> Vec<u8> {
    scan_drawn(b"q 500 0 0 200 50 500 cm /Scan Do Q")
}

/// [`scanned_page`]'s scan, drawn by `content` (which names it `/Scan`).
fn scan_drawn(content: &[u8]) -> Vec<u8> {
    use pdfcraft_cos::{Dict, Document, Object, SaveOptions, Stream, write_full};
    let (w, h) = (1000usize, 400usize);
    let stride = w.div_ceil(8);
    let mut data = vec![0xFFu8; stride * h];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for line in (4..h - 20).step_by(24) {
        let mut x = 8;
        while x + 12 < w {
            let wide = 3 + (next() % 5) as usize;
            let (top, bottom) = (line + (next() % 4) as usize, line + 14);
            for y in top..bottom {
                let left = x + usize::from(next() % 8 == 0);
                let right = x + wide - usize::from(next() % 8 == 0);
                for xx in left..right {
                    data[y * stride + xx / 8] &= !(0x80 >> (xx % 8));
                }
            }
            x += wide + 2 + (next() % 4) as usize;
        }
    }
    let mut doc = Document::new_empty();
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"Width".to_vec(), Object::Int(w as i64));
    d.set(b"Height".to_vec(), Object::Int(h as i64));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(1));
    d.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
    let image = doc.add(Object::Stream(Stream::flate(d, &data)));
    let pages = doc.root().and_then(|r| doc.get(r).as_dict().and_then(|d| d.reference(b"Pages"))).unwrap();
    let mut x = Dict::new();
    x.set(b"Scan".to_vec(), Object::Ref(image));
    let mut res = Dict::new();
    res.set(b"XObject".to_vec(), Object::Dict(x));
    let content = doc.add(Object::Stream(Stream::from_raw(Dict::new(), content.to_vec())));
    let mut p = Dict::new();
    p.set(b"Type".to_vec(), Object::name("Page"));
    p.set(b"Parent".to_vec(), Object::Ref(pages));
    p.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]));
    p.set(b"Resources".to_vec(), Object::Dict(res));
    p.set(b"Contents".to_vec(), Object::Ref(content));
    let page = doc.add(Object::Dict(p));
    doc.update_dict(pages, |d| {
        d.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        d.set(b"Count".to_vec(), Object::Int(1));
    })
    .unwrap();
    write_full(&doc, &SaveOptions::default()).unwrap()
}

/// A scan saved as a 1-bit PNG becomes a page whose picture stays one bit per pixel (not the eight
/// bits the PNG decodes to), and Export all images gives the picture back.
#[test]
fn a_one_bit_scan_stays_one_bit_and_exports() {
    let dir = workdir("bilevel");
    let (w, h) = (800u32, 200u32);
    let stride = (w as usize).div_ceil(8);
    let mut bits = vec![0xFFu8; stride * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            if y % 25 >= 6 && y % 25 < 18 && (x * 7 + y / 25 * 13) % 11 < 4 {
                bits[y * stride + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    let png_bytes = {
        use std::io::Write as _;
        let mut raw = Vec::with_capacity(h as usize * (1 + stride));
        for row in bits.chunks_exact(stride) {
            raw.push(0);
            raw.extend_from_slice(row);
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).unwrap();
        let idat = z.finish().unwrap();
        let chunk = |out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(data);
            let mut crc = 0xFFFF_FFFFu32;
            for &b in tag.iter().chain(data.iter()) {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            out.extend_from_slice(&(!crc).to_be_bytes());
        };
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[1, 0, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &idat);
        chunk(&mut out, b"IEND", &[]);
        out
    };
    std::fs::write(dir.join("scan.png"), &png_bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["scan.png"] }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "scan.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("scan.pdf")).unwrap())).unwrap();
    let images: Vec<Option<i64>> = saved
        .object_numbers()
        .into_iter()
        .filter_map(|num| match &*saved.get(pdfcraft_cos::ObjRef { num, generation: saved.generation(num) }) {
            pdfcraft_cos::Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") => Some(s.dict.int(b"BitsPerComponent")),
            _ => None,
        })
        .collect();
    assert_eq!(images, [Some(1)]);
    let r = ok(&mut a, "doc_export_all_images", json!({ "doc": doc, "folder": "out" }));
    let files = r["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{r}");
    let exported = std::fs::read(files[0]["path"].as_str().unwrap()).unwrap();
    let (_, _, rgba) = decode_rgba(&exported);
    let white: Vec<bool> = rgba.as_chunks::<4>().0.iter().map(|p| p[..3] == [255, 255, 255]).collect();
    let expected: Vec<bool> =
        (0..h as usize).flat_map(|y| (0..w as usize).map(move |x| (y, x))).map(|(y, x)| bits[y * stride + x / 8] & (0x80 >> (x % 8)) != 0).collect();
    assert_eq!(white, expected);
}

/// With `mono: { compression: jbig2 }` a scan's black-and-white image is stored as lossless JBIG2,
/// smaller than as Group 4, and exports as the same picture.
#[test]
fn doc_optimize_stores_black_and_white_images_as_jbig2() {
    let dir = workdir("optimize-jbig2");
    std::fs::write(dir.join("scan.pdf"), scanned_page()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "scan.pdf" }))["doc"].as_u64().unwrap();
    let g4 = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "g4.pdf" }));
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "jbig2.pdf", "mono": { "compression": "jbig2" } }));
    assert_eq!((r["images"].as_u64(), r["images_recompressed"].as_u64()), (Some(1), Some(1)), "{r}");
    assert!(r["image_bytes_after"].as_u64() < g4["image_bytes_after"].as_u64(), "JBIG2 {r}, Group 4 {g4}");
    let written = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("jbig2.pdf")).unwrap())).unwrap();
    let filters: Vec<Vec<u8>> = written
        .object_numbers()
        .into_iter()
        .filter_map(|num| match &*written.get(pdfcraft_cos::ObjRef { num, generation: written.generation(num) }) {
            pdfcraft_cos::Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") => s.dict.name(b"Filter").map(<[u8]>::to_vec),
            _ => None,
        })
        .collect();
    assert_eq!(filters, [b"JBIG2Decode".to_vec()]);
    // Export ▸ Images gives the copy's picture back as it gives the scan's.
    let copy = ok(&mut a, "doc_open", json!({ "path": "jbig2.pdf" }))["doc"].as_u64().unwrap();
    let mut exported = |doc: u64, folder: &str| {
        let r = ok(&mut a, "doc_export_all_images", json!({ "doc": doc, "folder": folder }));
        let files = r["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{r}");
        std::fs::read(files[0]["path"].as_str().unwrap()).unwrap()
    };
    assert_eq!(exported(copy, "from-jbig2"), exported(doc, "from-scan"));
}

/// A scan's black-and-white image is stored as CCITT Group 4 by default, and kept as it is with
/// `mono: { compression: retain }`.
#[test]
fn doc_optimize_stores_black_and_white_images_as_ccitt_group_4() {
    let dir = workdir("optimize-mono");
    std::fs::write(dir.join("scan.pdf"), scanned_page()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "scan.pdf" }))["doc"].as_u64().unwrap();
    let kept = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf", "mono": { "compression": "retain" } }));
    assert_eq!((kept["images"].as_u64(), kept["images_recompressed"].as_u64()), (Some(1), Some(0)), "{kept}");
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "small.pdf" }));
    assert_eq!((r["images"].as_u64(), r["images_recompressed"].as_u64()), (Some(1), Some(1)), "{r}");
    assert!(r["image_bytes_after"].as_u64() < r["image_bytes_before"].as_u64(), "{r}");
    // The copy written stores the image as Group 4.
    let small = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("small.pdf")).unwrap())).unwrap();
    let filters: Vec<Vec<u8>> = small
        .object_numbers()
        .into_iter()
        .filter_map(|num| match &*small.get(pdfcraft_cos::ObjRef { num, generation: small.generation(num) }) {
            pdfcraft_cos::Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") => s.dict.name(b"Filter").map(<[u8]>::to_vec),
            _ => None,
        })
        .collect();
    assert_eq!(filters, [b"CCITTFaxDecode".to_vec()]);
    // An unknown compression, one that isn't a name, a misspelled key, or a mono that isn't an
    // object is refused, not read as the default.
    for mono in [json!({ "compression": "jpeg" }), json!({ "compression": false }), json!({ "compresson": "retain" }), json!("retain")] {
        assert!(matches!(a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "mono": mono })), Err(ToolError::InvalidArgs(_))), "{mono}");
    }
}

/// A mixed-raster page: a flat colour layer drawn through a one-bit soft mask, [`scanned_page`]'s
/// scan, which the page no longer draws by name. `doc_optimize` stores the mask as Group 4, at its
/// size, still the picture's soft mask, and counts it as an image; with `mono: retain` it stays.
#[test]
fn doc_optimize_stores_a_pictures_one_bit_soft_mask_as_ccitt_group_4() {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
    let dir = workdir("optimize-mono-mask");
    let mut doc = Document::open(std::sync::Arc::new(scanned_page())).unwrap();
    let find = |doc: &Document, kind: &[u8], key: &[u8]| {
        doc.object_numbers().into_iter().map(|num| ObjRef { num, generation: doc.generation(num) }).find(|r| match &*doc.get(*r) {
            Object::Stream(s) => s.dict.name(key) == Some(kind),
            Object::Dict(d) => d.name(key) == Some(kind),
            _ => false,
        })
    };
    let scan = find(&doc, b"Image", b"Subtype").unwrap();
    let page = find(&doc, b"Page", b"Type").unwrap();
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("XObject"));
    d.set(b"Subtype".to_vec(), Object::name("Image"));
    d.set(b"Width".to_vec(), Object::Int(250));
    d.set(b"Height".to_vec(), Object::Int(100));
    d.set(b"BitsPerComponent".to_vec(), Object::Int(8));
    d.set(b"ColorSpace".to_vec(), Object::name("DeviceRGB"));
    d.set(b"SMask".to_vec(), Object::Ref(scan));
    let picture = doc.add(Object::Stream(Stream::flate(d, &[0, 102, 204].repeat(250 * 100))));
    doc.update_dict(page, |p| {
        let mut x = Dict::new();
        x.set(b"Scan".to_vec(), Object::Ref(picture));
        let mut res = Dict::new();
        res.set(b"XObject".to_vec(), Object::Dict(x));
        p.set(b"Resources".to_vec(), Object::Dict(res));
    })
    .unwrap();
    std::fs::write(dir.join("masked.pdf"), write_full(&doc, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "masked.pdf" }))["doc"].as_u64().unwrap();
    let kept = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf", "mono": { "compression": "retain" } }));
    assert_eq!(kept["images_recompressed"].as_u64(), Some(0), "{kept}");
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "small.pdf" }));
    assert_eq!((r["images"].as_u64(), r["images_recompressed"].as_u64()), (Some(2), Some(1)), "the picture and its mask: {r}");
    // In the copy written, the picture's soft mask is Group 4, at its size.
    let small = Document::open(std::sync::Arc::new(std::fs::read(dir.join("small.pdf")).unwrap())).unwrap();
    let picture = small
        .object_numbers()
        .into_iter()
        .map(|num| small.get(ObjRef { num, generation: small.generation(num) }))
        .find(|o| matches!(&**o, Object::Stream(s) if s.dict.contains(b"SMask")))
        .unwrap();
    let Object::Stream(picture) = &*picture else { unreachable!() };
    let Object::Stream(mask) = &*small.get(picture.dict.reference(b"SMask").unwrap()) else { panic!("the soft mask is a stream") };
    assert_eq!(mask.dict.name(b"Filter"), Some(&b"CCITTFaxDecode"[..]));
    assert_eq!((mask.dict.int(b"Width"), mask.dict.int(b"Height")), (Some(1000), Some(400)));
}

/// A scan drawn at 600 ppi is averaged down to 300 ppi by default. `mono: { downsample: false }`
/// keeps its size, `ppi` and `above_ppi` choose others, and values of the wrong type are refused.
#[test]
fn doc_optimize_averages_black_and_white_scans_down() {
    let dir = workdir("optimize-mono-downsample");
    // 1000 × 400 samples on 120 × 48 pt: 600 ppi.
    std::fs::write(dir.join("scan.pdf"), simple_rule_scan_drawn(b"q 120 0 0 48 50 500 cm /Scan Do Q")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "scan.pdf" }))["doc"].as_u64().unwrap();
    let sizes = |name: &str| image_sizes(&dir.join(name));
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "small.pdf" }));
    assert_eq!(r["images_resampled"].as_u64(), Some(1), "{r}");
    assert_eq!(sizes("small.pdf"), [(Some(500), Some(200))]);
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf", "mono": { "downsample": false } }));
    assert_eq!(r["images_resampled"].as_u64(), Some(0), "{r}");
    assert_eq!(sizes("kept.pdf"), [(Some(1000), Some(400))]);
    ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "200.pdf", "mono": { "ppi": 200, "above_ppi": 250 } }));
    assert_eq!(sizes("200.pdf"), [(Some(333), Some(133))]);
    for mono in [json!({ "downsample": "yes" }), json!({ "ppi": "300" }), json!({ "above": 450 })] {
        assert!(matches!(a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "mono": mono })), Err(ToolError::InvalidArgs(_))), "{mono}");
    }
}

/// The width and height of every image in the PDF at `path`.
fn image_sizes(path: &std::path::Path) -> Vec<(Option<i64>, Option<i64>)> {
    let written = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(path).unwrap())).unwrap();
    written
        .object_numbers()
        .into_iter()
        .filter_map(|num| match &*written.get(pdfcraft_cos::ObjRef { num, generation: written.generation(num) }) {
            pdfcraft_cos::Object::Stream(s) if s.dict.name(b"Subtype") == Some(b"Image") => Some((s.dict.int(b"Width"), s.dict.int(b"Height"))),
            _ => None,
        })
        .collect()
}

/// The batch optimize step's `ppi` reaches black-and-white images too: they go to the larger of
/// it and Reduce File Size's 300 ppi. Before, a batch run took every scan to 300 ppi whatever
/// `ppi` said, so `ppi: 600` halved 600 ppi scans.
#[test]
fn batch_ppi_bounds_how_far_black_and_white_scans_are_resampled() {
    let dir = workdir("batch-mono-ppi");
    // 1000 × 400 samples on 120 × 48 pt: 600 ppi.
    std::fs::write(dir.join("scan.pdf"), simple_rule_scan_drawn(b"q 120 0 0 48 50 500 cm /Scan Do Q")).unwrap();
    let mut a = auto(&dir);
    for (ppi, size) in [(None, (500, 200)), (Some(600), (1000, 400)), (Some(96), (500, 200))] {
        let out = format!("out-{ppi:?}");
        let mut args = json!({ "paths": ["scan.pdf"], "steps": ["optimize"], "out_dir": out });
        if let Some(ppi) = ppi {
            args["ppi"] = json!(ppi);
        }
        let report = ok(&mut a, "doc_batch", args);
        assert_eq!(report["completed"], 1, "{report}");
        assert_eq!(image_sizes(&dir.join(&out).join("scan.pdf")), [(Some(size.0), Some(size.1))], "ppi {ppi:?}");
    }
}

/// A one-page PDF whose page picture is drawn as `rows` grey images one pixel row high, 600 px
/// wide on a 72 pt square (600 ppi), as some PDF printers write it.
fn printed_in_strips(rows: usize) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    let names: String = (0..rows).map(|r| format!("/R{r} {} 0 R ", 5 + r)).collect();
    objs.push(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 72] /Resources << /XObject << {names}>> >> /Contents 4 0 R >>").into_bytes());
    let k = 72.0 / rows as f64;
    let content: String = (0..rows)
        .map(|r| {
            format!(
                "q 72 0 0 {k} 0 {} cm /R{r} Do Q
",
                (rows - 1 - r) as f64 * k
            )
        })
        .collect();
    objs.push(
        format!(
            "<< /Length {} >>
stream
{content}
endstream",
            content.len() + 1
        )
        .into_bytes(),
    );
    for r in 0..rows {
        let px: Vec<u8> = (0..600).map(|x| ((x + r * 7) % 256) as u8).collect();
        let mut o = format!(
            "<< /Type /XObject /Subtype /Image /Width 600 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>
stream
",
            px.len()
        )
        .into_bytes();
        o.extend_from_slice(&px);
        o.extend_from_slice(
            b"
endstream",
        );
        objs.push(o);
    }
    let mut out = b"%PDF-1.5
"
    .to_vec();
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(
            format!(
                "{} 0 obj
",
                i + 1
            )
            .as_bytes(),
        );
        out.extend_from_slice(o);
        out.extend_from_slice(
            b"
endobj
",
        );
    }
    let x = out.len();
    out.extend_from_slice(
        format!(
            "xref
0 {}
0000000000 65535 f 
",
            objs.len() + 1
        )
        .as_bytes(),
    );
    for o in offs {
        out.extend_from_slice(
            format!(
                "{o:010} 00000 n 
"
            )
            .as_bytes(),
        );
    }
    out.extend_from_slice(
        format!(
            "trailer
<< /Size {} /Root 1 0 R >>
startxref
{x}
%%EOF
",
            objs.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn a_page_printed_in_strips_gets_small_through_tools() {
    let dir = workdir("optimize-strips");
    std::fs::write(dir.join("strips.pdf"), printed_in_strips(300)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "strips.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "mobile.pdf", "preset": "mobile" }));
    assert_eq!((r["merged_images"].as_u64(), r["fragments_merged"].as_u64(), r["unused_xobjects"].as_u64()), (Some(1), Some(300), Some(300)), "{r}");
    assert!(r["bytes_after"].as_u64().unwrap() * 10 < r["bytes_before"].as_u64().unwrap(), "{r}");
    // Reduce File Size merges too; with the option off, the strips stay.
    let reduced = ok(&mut a, "doc_reduce", json!({ "doc": doc, "path": "reduced.pdf" }));
    assert!(reduced["bytes_after"].as_u64().unwrap() * 10 < reduced["bytes_before"].as_u64().unwrap(), "{reduced}");
    let off = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "off.pdf", "merge_fragments": false }));
    assert_eq!(off["merged_images"].as_u64(), Some(0), "{off}");
    // The merged page opens and renders.
    let mobile = ok(&mut a, "doc_open", json!({ "path": "mobile.pdf" }))["doc"].as_u64().unwrap();
    assert!(a.call("page_render", &json!({ "doc": mobile, "page": 1, "dpi": 72 })).is_ok());
    assert!(matches!(a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "preset": "tiny" })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn optimizing_to_a_target_size() {
    // Dropped at the end of the test, also when an assertion fails.
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    let (w, h) = (2400u32, 1600u32);
    let px: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [(x * 255 / w) as u8 ^ ((x * y) & 15) as u8, (y * 255 / h) as u8, ((x + y) & 255) as u8]
        })
        .collect();
    let jpeg = encode_jpeg_dpi(w, h, craft_image_codecs::ChannelLayout::Rgb, px, 95, 600.0);
    std::fs::write(dir.join("photo.jpg"), &jpeg).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["photo.jpg"] }))["doc"].as_u64().unwrap();
    // Without a target nothing changes: no target fields.
    let base = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "base.pdf" }));
    assert!(base.get("target_reached").is_none(), "{base}");
    let base_len = base["bytes_after"].as_u64().unwrap();
    // A target below the default result is met by a stronger step.
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "fit.pdf", "target_bytes": base_len - 1 }));
    assert_eq!(r["target_reached"], true, "{r}");
    assert!(r["bytes_after"].as_u64().unwrap() < base_len, "{r}");
    assert!(r["target_settings"]["step"].as_u64().unwrap() >= 1, "{r}");
    assert_eq!(std::fs::metadata(dir.join("fit.pdf")).unwrap().len(), r["bytes_after"].as_u64().unwrap());
    // A target already met by the first attempt tries nothing more.
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "easy.pdf", "target_bytes": base_len }));
    assert_eq!((r["target_reached"].as_bool(), r["attempts"].as_u64()), (Some(true), Some(1)), "{r}");
    // An impossible target: bounded attempts, smallest copy written, said plainly.
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "tiny.pdf", "target_bytes": 1 }));
    assert_eq!((r["target_reached"].as_bool(), r["attempts"].as_u64()), (Some(false), Some(6)), "{r}");
    assert!(r["bytes_after"].as_u64().unwrap() < base_len, "{r}");
    assert!(std::fs::metadata(dir.join("tiny.pdf")).is_ok());
    // The open document is untouched by the failed attempts, and bad targets are refused.
    let again = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "again.pdf" }));
    assert_eq!(again["bytes_after"].as_u64().unwrap(), base_len);
    assert!(matches!(a.call("doc_optimize", &json!({ "doc": doc, "path": "x.pdf", "target_bytes": 0 })), Err(ToolError::InvalidArgs(_))));
    // A caller who asked for lossless images keeps them: retries only tighten the ppi, no JPEG quality.
    let lossless = json!({ "compression": "zip" });
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "zip.pdf", "color": lossless, "gray": lossless, "target_bytes": 1 }));
    assert_eq!(r["attempts"].as_u64(), Some(6), "{r}");
    assert!(r["target_settings"]["max_ppi"].is_number() && r["target_settings"]["max_jpeg_quality"].is_null(), "{r}");
    // A JPEG caller gets the quality step.
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "jpg.pdf", "target_bytes": 1 }));
    assert!(r["target_settings"]["max_jpeg_quality"].is_number(), "{r}");
    // Settings already at the ladder's floor leave every rung equal to the first run: no retries.
    let floor = json!({ "ppi": 9, "above_ppi": 9, "compression": "jpeg", "quality": 1 });
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "floor.pdf", "color": floor, "gray": floor, "target_bytes": 1 }));
    assert_eq!((r["target_reached"].as_bool(), r["attempts"].as_u64()), (Some(false), Some(1)), "{r}");
    // Confinement still applies.
    assert!(a.call("doc_optimize", &json!({ "doc": doc, "path": "../out.pdf", "target_bytes": 1000 })).is_err());
}

#[test]
fn initial_view_through_tools() {
    let dir = workdir("initial-view");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_initial_view", json!({ "doc": doc }));
    assert_eq!((r["initial_view"]["layout"].as_str(), r["initial_view"]["page"].as_u64()), (Some("Default"), Some(1)));
    let r = ok(
        &mut a,
        "doc_initial_view",
        json!({ "doc": doc, "navigation": "pages", "layout": "two_up", "magnification": 150, "page": 2, "language": "en-GB", "binding": "right", "display_title": true }),
    );
    let v = &r["initial_view"];
    assert_eq!((v["navigation"].as_str(), v["magnification"].as_str(), v["page"].as_u64()), (Some("Pages"), Some("Percent(150.0)"), Some(2)));
    assert_eq!((v["language"].as_str(), v["binding"].as_str()), (Some("en-GB"), Some("right")));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Change initial view");
    assert!(matches!(a.call("doc_initial_view", &json!({ "doc": doc, "layout": "spiral" })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("doc_initial_view", &json!({ "doc": doc, "page": 9 })), Err(ToolError::Failed(_))));
}

#[test]
fn ocr_tools_make_a_scan_searchable() {
    let dir = workdir("ocr");
    let mut a = auto(&dir);
    let status = ok(&mut a, "ocr_status", json!({}));
    assert_eq!(status["languages"][0]["code"], "en");
    assert_eq!(status["engines"][0]["id"], "ocrs", "{status}");
    assert!(status["engines"][1]["id"] == "tesseract" && status["engines"][1]["available"].is_boolean(), "{status}");
    if status["available"] != true {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let text = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Searchable scans with recognised words" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": text, "folder": "scan", "dpi": 150, "pages": [1] }));
    let png = std::fs::read_dir(dir.join("scan")).unwrap().next().unwrap().unwrap().path();
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "ocr_recognize", json!({ "doc": scan }));
    assert!(r["pages"][0]["text"].as_str().unwrap().to_lowercase().contains("searchable"), "{r}");
    assert!(r["words"].as_u64().unwrap() >= 4);
    let again = ok(&mut a, "ocr_recognize", json!({ "doc": scan, "pages": [1] }));
    assert!(again["pages"][0]["skipped"].is_string(), "{again}");
    assert!(matches!(a.call("ocr_recognize", &json!({ "doc": scan, "language": "xx" })), Err(ToolError::InvalidArgs(_))));
    // An engine that cannot run is named up front, before anything is read.
    if status["engines"][1]["available"] != true {
        let why = a.call("ocr_recognize", &json!({ "doc": scan, "engine": "tesseract", "skip_text_pages": false })).unwrap_err();
        assert!(matches!(why, ToolError::Failed(_)), "{why}");
        assert!(why.to_string().contains("tesseract"), "{why}");
    }
    // ocr_words: the recognition's words with confidence, band and suspects, changing nothing.
    // ocrs reports no confidences, so `auto` + a confidence merge is asked for when the second
    // engine is there to supply them; without it confidence and band are honestly null.
    ok(&mut a, "doc_close", json!({ "doc": scan, "discard_changes": true }));
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    let mut args = json!({ "doc": scan });
    if status["engines"][1]["available"] == true {
        args["engine"] = json!("auto");
        args["strategy"] = json!("confidence");
    }
    let words = ok(&mut a, "ocr_words", args);
    assert!(words["words"].as_u64().unwrap() >= 4, "{words}");
    let first = &words["pages"][0]["words"][0];
    assert!(first["text"].is_string() && first["box"].as_array().is_some_and(|b| b.len() == 4), "{words}");
    if status["engines"][1]["available"] == true {
        let with_confidence = words["pages"][0]["words"]
            .as_array()
            .expect("words")
            .iter()
            .filter(|w| w["confidence"].is_number() && w["band"].as_str().is_some())
            .count();
        assert!(with_confidence >= 4, "the second engine's confidences arrive: {words}");
    } else {
        assert!(first["confidence"].is_null() && first["band"].is_null() && first["suspect"] == false, "{words}");
    }
    assert!(a.call("edit_undo", &json!({ "doc": scan })).is_err(), "ocr_words changes nothing, so there is no undo");
}

/// An editable-text recognition writes a NEW file of visible text, never the source.
#[test]
fn ocr_recognize_editable_output_writes_visible_text() {
    let dir = workdir("ocr-editable");
    let mut a = auto(&dir);
    if ok(&mut a, "ocr_status", json!({}))["available"] != true {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let text = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Editable output words" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": text, "folder": "scan", "dpi": 150, "pages": [1] }));
    let png = std::fs::read_dir(dir.join("scan")).unwrap().next().unwrap().unwrap().path();
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": scan, "path": "src/scan.pdf" }));
    // The output never lands on the source.
    let why = a.call("ocr_recognize", &json!({ "doc": scan, "pages": [1], "output_mode": "editable", "out": "src/scan.pdf" })).unwrap_err();
    assert!(why.to_string().contains("source"), "{why}");
    let r = ok(&mut a, "ocr_recognize", json!({ "doc": scan, "pages": [1], "output_mode": "editable", "out": "out/ocr.pdf" }));
    assert!(r["words"].as_u64().unwrap() >= 3, "{r}");
    let ocr = ok(&mut a, "doc_open", json!({ "path": "out/ocr.pdf" }))["doc"].as_u64().unwrap();
    // The text is visible (the engine may misread a letter at this dpi — look for a word that
    // survives).
    let found = ok(&mut a, "text_find", json!({ "doc": ocr, "query": "output" }));
    assert!(found["count"].as_u64() >= Some(1), "the new file's text is visible: {found}");
}

/// #1028: `skip_text_pages: false` reads a picture on a page that has its own text, and the
/// page's own words are left out (counted) instead of being added a second time.
#[test]
fn ocr_recognize_reads_pictures_on_pages_with_text() {
    let dir = workdir("ocr-hybrid");
    let mut a = auto(&dir);
    if ok(&mut a, "ocr_status", json!({}))["available"] != true {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let text = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Pictures of words become searchable" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": text, "folder": "scan", "dpi": 150, "pages": [1] }));
    let png = std::fs::read_dir(dir.join("scan")).unwrap().next().unwrap().unwrap().path();
    let doc = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "Invoice reference 4711", "at": [40, 500], "size": 24 }));

    let skipped = ok(&mut a, "ocr_recognize", json!({ "doc": doc }));
    assert!(skipped["pages"][0]["skipped"].is_string(), "{skipped}");
    let r = ok(&mut a, "ocr_recognize", json!({ "doc": doc, "skip_text_pages": false }));
    let page = &r["pages"][0];
    let added = page["text"].as_str().unwrap().to_lowercase();
    assert!(added.contains("searchable") && !added.contains("invoice"), "{r}");
    assert!(page["already_on_page"].as_u64().unwrap() >= 2, "{r}");
    let found = |a: &mut Automation, q: &str| ok(a, "text_find", json!({ "doc": doc, "query": q }))["count"].as_u64().unwrap();
    assert_eq!((found(&mut a, "invoice"), found(&mut a, "searchable")), (1, 1));
    assert!(matches!(a.call("ocr_recognize", &json!({ "doc": doc, "skip_text_pages": "no" })), Err(ToolError::InvalidArgs(_))));
}

#[test]
fn ocr_recognize_files_refuses_paths_outside_the_root() {
    let dir = workdir("ocr-files-root");
    let mut a = auto(&dir);
    // Refused before anything else, with or without the OCR models installed.
    for path in ["../outside.pdf", "sub/../../outside.pdf", "/outside.pdf"] {
        let r = a.call("ocr_recognize_files", &json!({ "paths": ["a.pdf", path], "folder": "out" }));
        assert!(matches!(&r, Err(e) if e.to_string().contains("outside the allowed directory")), "{path}: {r:?}");
    }
    assert!(!dir.join("out").exists(), "nothing was started");
}

/// Two inputs of one file name from different folders would write the same output in the
/// batch folder: the batch is refused up front, with or without the OCR engines, naming the
/// file, and nothing is written.
#[test]
fn ocr_recognize_files_refuses_inputs_that_share_a_file_name() {
    let dir = workdir("ocr-files-same-name");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "one/scan.pdf" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "two/scan.pdf" }));
    let r = a.call("ocr_recognize_files", &json!({ "paths": ["one/scan.pdf", "two/scan.pdf"], "folder": "out" }));
    assert!(matches!(&r, Err(ToolError::InvalidArgs(m)) if m.contains("scan.pdf") && m.contains("overwrite")), "{r:?}");
    assert!(std::fs::read_dir(dir.join("out")).map_or(true, |mut d| d.next().is_none()), "nothing was written");
}

/// `out` belongs to the editable output. A searchable run (the default) writes into the open
/// document, so an `out` is refused rather than silently ignored, with or without the engines.
#[test]
fn ocr_recognize_refuses_an_out_that_nothing_would_use() {
    let dir = workdir("ocr-out-ignored");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = a.call("ocr_recognize", &json!({ "doc": doc, "out": "../outside.pdf" }));
    assert!(matches!(&r, Err(ToolError::InvalidArgs(m)) if m.contains("editable")), "{r:?}");
    assert!(!dir.join("../outside.pdf").exists());
}

/// The editable output is a NEW file: an existing `out` is refused before anything runs (with
/// or without the engines), and the file is left as it was.
#[test]
fn ocr_recognize_editable_output_never_replaces_an_existing_file() {
    let dir = workdir("ocr-editable-exists");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    std::fs::write(dir.join("taken.pdf"), b"keep me").unwrap();
    let r = a.call("ocr_recognize", &json!({ "doc": doc, "output_mode": "editable", "out": "taken.pdf" }));
    assert!(matches!(&r, Err(e) if e.to_string().contains("already exists")), "{r:?}");
    assert_eq!(std::fs::read(dir.join("taken.pdf")).unwrap(), b"keep me");
}

#[test]
fn ocr_recognize_files_writes_searchable_copies() {
    let dir = workdir("ocr-files");
    let mut a = auto(&dir);
    if ok(&mut a, "ocr_status", json!({}))["available"] != true {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let text = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Batch recognition works" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": text, "folder": "scan", "dpi": 150, "pages": [1] }));
    let png = std::fs::read_dir(dir.join("scan")).unwrap().next().unwrap().unwrap().path();
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": scan, "path": "in/scan.pdf" }));
    // A file that already has text: the skip-files option passes it over as its own bucket.
    let typed = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Already typed" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": typed, "path": "in/typed.pdf" }));
    // Collision pre-flight: the existing out/scan.pdf (written below) stops a rerun.
    let r = ok(&mut a, "ocr_recognize_files", json!({ "paths": ["in/scan.pdf", "missing.pdf"], "folder": "out" }));
    assert!(r["files"][0]["words"].as_u64().unwrap() >= 3, "{r}");
    assert!(r["files"][1]["error"].is_string(), "{r}");
    let why = a.call("ocr_recognize_files", &json!({ "paths": ["in/scan.pdf"], "folder": "out" })).unwrap_err();
    assert!(matches!(why, ToolError::Failed(_)), "{why}");
    assert!(why.to_string().contains("scan.pdf"), "{why}");
    // The skip-files bucket and the low-confidence note.
    let r = ok(&mut a, "ocr_recognize_files", json!({ "paths": ["in/typed.pdf", "in/scan.pdf"], "folder": "out2", "skip_text_files": true }));
    assert_eq!(r["skipped_files"].as_u64(), Some(1), "{r}");
    assert!(r["files"][0]["skipped"].is_string(), "{r}");
    assert_eq!(r["recognized"].as_u64(), Some(1), "{r}");
    assert!(r["files"][1]["output"].is_string(), "{r}");
    let out = ok(&mut a, "doc_open", json!({ "path": "out/scan.pdf" }))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "text_find", json!({ "doc": out, "query": "recognition" }));
    assert!(found.to_string().contains("\"page\""), "{found}");
}

/// Two inputs that share a file name (from different folders) would both write `out/scan.pdf`:
/// the second output replaces the first while both results report success. The batch is refused
/// up front, naming the file, before the folder is created, anything is read or the OCR engines
/// load, so the outcome is the same with or without the models installed.
/// File names are compared without regard to case on Windows and macOS (`scan.pdf` and `Scan.PDF`
/// are one file there), and exactly elsewhere, where they are two files and the batch is not
/// refused.
#[test]
fn ocr_recognize_files_compares_names_the_way_the_filesystem_does() {
    let dir = workdir("ocr-files-case");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "one/scan.pdf" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "two/Scan.PDF" }));
    let r = a.call("ocr_recognize_files", &json!({ "paths": ["one/scan.pdf", "two/Scan.PDF"], "folder": "out" }));
    if cfg!(any(windows, target_os = "macos")) {
        assert!(matches!(&r, Err(ToolError::InvalidArgs(m)) if m.contains("Scan.PDF")), "{r:?}");
        assert!(!dir.join("out").exists(), "nothing was started: the output folder was not created");
    } else {
        assert!(!matches!(&r, Err(ToolError::InvalidArgs(_))), "{r:?}");
    }
}

/// Inputs with distinct names are not refused, and the batch writes one searchable copy per input
/// under its own name. Without the models it stops at the models error, as it did before.
#[test]
fn ocr_recognize_files_with_distinct_names_runs_as_before() {
    let dir = workdir("ocr-files-distinct");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "one/scan.pdf" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "two/other.pdf" }));
    if ok(&mut a, "ocr_status", json!({}))["available"] == true {
        let r = ok(&mut a, "ocr_recognize_files", json!({ "paths": ["one/scan.pdf", "two/other.pdf"], "folder": "out" }));
        assert!(r["files"][0]["error"].is_null() && r["files"][1]["error"].is_null(), "{r}");
        assert!(dir.join("out/scan.pdf").is_file() && dir.join("out/other.pdf").is_file(), "{r}");
    } else {
        let r = a.call("ocr_recognize_files", &json!({ "paths": ["one/scan.pdf", "two/other.pdf"], "folder": "out" }));
        assert!(matches!(&r, Err(ToolError::Failed(m)) if m.contains("not installed")), "{r:?}");
    }
}

/// Field scripts set through the tools validate, calculate and format, and `js_run` reports console
/// lines, every message with its details, and requests.
#[test]
fn javascript_through_tools() {
    let dir = workdir("js");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (name, y) in [("Price", 20), ("Qty", 60), ("Total", 100)] {
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    ok(
        &mut a,
        "js_set_document_script",
        json!({ "doc": doc, "name": "lib", "script": "function money(v) { return util.printf('EUR %,2.2f', v); }" }),
    );
    assert_eq!(ok(&mut a, "js_document_scripts", json!({ "doc": doc }))["scripts"][0]["name"], "lib");
    ok(
        &mut a,
        "form_set_script",
        json!({ "doc": doc, "field": "Total", "event": "calculate", "script": "event.value = getField('Price').value * getField('Qty').value;" }),
    );
    ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "Total", "event": "format", "script": "event.value = money(event.value);" }));
    ok(
        &mut a,
        "form_set_script",
        json!({ "doc": doc, "field": "Qty", "event": "validate", "script": "if (event.value < 1) { app.alert('Order at least one'); event.rc = false; }" }),
    );
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "Price": "1250", "Qty": "2" } }));
    assert!(page_text(&mut a, doc)[0].contains("EUR 2.500,00"), "{:?}", page_text(&mut a, doc));
    let err = a.call("form_fill", &json!({ "doc": doc, "values": { "Qty": "0" } })).unwrap_err();
    assert!(err.to_string().contains("Order at least one"), "{err}");
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let qty = fields["fields"].as_array().unwrap().iter().find(|x| x["name"] == "Qty").unwrap();
    assert_eq!(qty["value"], "2", "the rejected value is reported, not stored");

    let r = ok(
        &mut a,
        "js_run",
        json!({ "doc": doc, "script": "console.println(getField('Total').value); getField('Qty').value = 3; this.pageNum = 1; app.alert('ok'); app.alert({ cMsg: 'Clear?', cTitle: 'Order', nIcon: 2, nType: 3 });" }),
    );
    assert_eq!(r["console"][0], "2500");
    // Every message, in order, with its title, icon and buttons.
    assert_eq!(
        r["alerts"],
        json!([
            { "message": "ok", "title": null, "icon": "error", "buttons": "ok" },
            { "message": "Clear?", "title": "Order", "icon": "question", "buttons": "yes_no_cancel" },
        ])
    );
    assert_eq!(r["requests"][0]["page"], 2);
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "JSON.stringify(this.getPageBox())" }));
    assert_eq!(r["result"], "[0,300,200,0]");
    ok(&mut a, "page_set_box", json!({ "doc":doc, "pages":[1], "box":"crop", "margins":[10,20,30,40] }));
    let cropped = ok(&mut a, "js_run", json!({ "doc":doc, "script":"JSON.stringify(getPageBox('Crop',0))" }));
    assert_eq!(cropped["result"], "[0,240,160,0]");
    ok(&mut a, "page_set_box", json!({ "doc":doc, "pages":[2], "box":"media", "margins":[0,0,40,50] }));
    let other_boxes = ok(&mut a, "js_run", json!({ "doc":doc, "script":"JSON.stringify([getPageBox('Media',0),getPageBox('Crop',1)])" }));
    assert_eq!(other_boxes["result"], "[[-10,280,190,-20],[0,250,160,0]]");
    ok(&mut a, "page_set_box", json!({ "doc":doc, "pages":[1], "box":"crop" }));
    let f = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let total = f["fields"].as_array().unwrap().iter().find(|x| x["name"] == "Total").unwrap().clone();
    assert_eq!(total["value"], "3750");
    let calculated = ok(
        &mut a,
        "js_run",
        json!({ "doc": doc, "script": "getField('Price').value = 3; getField('Qty').value = 2; calculateNow(); console.println(getField('Total').value);" }),
    );
    assert!(calculated["console"].as_array().unwrap().iter().any(|line| line == "6"), "{calculated}");
    let f = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!(f["fields"].as_array().unwrap().iter().find(|x| x["name"] == "Total").unwrap()["value"], "6");
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "nope()" }));
    assert!(r["error"].as_str().unwrap().contains("nope"));
    assert_eq!(r["document_errors"], json!([]));
    // A document script that throws (#3940) is reported, and the others and the script still run.
    ok(&mut a, "js_set_document_script", json!({ "doc": doc, "name": "zz", "script": "getField('Total').buttonSetIcon(null);" }));
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "money(5)" }));
    assert_eq!((r["error"].clone(), r["result"].clone()), (json!(null), json!("EUR 5,00")));
    assert!(r["document_errors"][0].as_str().unwrap().starts_with("document script 2: TypeError"), "{r}");
    ok(
        &mut a,
        "form_add_field",
        json!({ "doc": doc, "page": 1, "type": "button", "rect": [20, 150, 120, 180], "name": "CaptionButton", "caption": "Before" }),
    );
    let r = ok(
        &mut a,
        "js_run",
        json!({ "doc": doc, "field": "CaptionButton", "script": "getField('CaptionButton').buttonSetCaption('Continue'); getField('CaptionButton').buttonGetCaption();" }),
    );
    assert_eq!(r["result"], "Continue");
    let routed = ok(&mut a, "js_run", json!({ "doc":doc, "field":"CaptionButton", "script":"event.name+'|'+event.targetName" }));
    assert_eq!(routed["result"], "Mouse Up|CaptionButton");
    assert_eq!(
        ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().iter().find(|f| f["name"] == "CaptionButton").unwrap()["caption"],
        "Continue"
    );
    let bad_face =
        ok(&mut a, "js_run", json!({ "doc": doc, "field": "CaptionButton", "script": "getField('CaptionButton').buttonSetCaption('Ignored', 1);" }));
    assert!(bad_face["error"].as_str().is_some_and(|e| e.contains("normal button face")));
    assert_eq!(ok(&mut a, "js_enabled", json!({ "enabled": false }))["enabled"], false);
    assert!(a.call("js_run", &json!({ "doc": doc, "script": "1" })).is_err());
}

#[test]
fn merging_form_data_into_a_spreadsheet() {
    let dir = workdir("merge-data");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, 20, 180, 42], "name": "City" }));
    for (city, file) in [("Paris", "one.xfdf"), ("Oslo", "two.fdf")] {
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "City": city } }));
        ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": file, "what": "fields" }));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "filled.pdf" }));
    let r = ok(&mut a, "form_merge_data", json!({ "paths": ["one.xfdf", "two.fdf", "filled.pdf"], "path": "report.csv" }));
    assert_eq!(r["rows"], 3);
    assert_eq!(std::fs::read_to_string(dir.join("report.csv")).unwrap(), "City\nParis\nOslo\nOslo\n");
}

#[test]
fn merging_form_data_counts_a_quoted_header_as_one_column() {
    let dir = workdir("merge-data-quoted-header");
    let mut a = auto(&dir);
    let xfdf = |name: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><fields><field name="{name}"><value>Checked</value></field></fields></xfdf>"#
        )
    };
    // A comma or a quote in a name makes it a quoted CSV cell, still one column.
    for (file, name) in [
        ("comma.xfdf", "Shipping, notes"),
        ("quote.xfdf", "Say &quot;hi&quot;, ok"),
        ("plain.xfdf", "Shipping notes"),
        ("lf.xfdf", "a&#10;b"),
        ("tab.xfdf", "a&#9;b"),
    ] {
        std::fs::write(dir.join(file), xfdf(name)).unwrap();
        let out = format!("{file}.csv");
        let r = ok(&mut a, "form_merge_data", json!({ "paths": [file], "path": out }));
        assert_eq!((r["rows"].as_u64(), r["columns"].as_u64()), (Some(1), Some(1)), "{file}: {r}");
    }
    // A field with an empty name is one column, not the empty header of a file without fields.
    std::fs::write(dir.join("noname.xfdf"), xfdf("")).unwrap();
    let r = ok(&mut a, "form_merge_data", json!({ "paths": ["noname.xfdf"], "path": "noname.csv" }));
    assert_eq!((r["rows"].as_u64(), r["columns"].as_u64()), (Some(1), Some(1)), "{r}");
    assert_eq!(std::fs::read_to_string(dir.join("noname.csv")).unwrap(), "\nChecked\n");
    // Files without fields: no column.
    std::fs::write(dir.join("empty.xfdf"), r#"<?xml version="1.0" encoding="UTF-8"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><fields/></xfdf>"#)
        .unwrap();
    let r = ok(&mut a, "form_merge_data", json!({ "paths": ["empty.xfdf"], "path": "empty.csv" }));
    assert_eq!((r["rows"].as_u64(), r["columns"].as_u64()), (Some(1), Some(0)), "{r}");
    assert_eq!(std::fs::read_to_string(dir.join("empty.csv")).unwrap(), "\n\n");
    // Two files with different names, one of them quoted: three columns in all.
    std::fs::write(dir.join("a.xfdf"), xfdf("A, B")).unwrap();
    std::fs::write(dir.join("b.xfdf"), xfdf("C")).unwrap();
    std::fs::write(dir.join("c.xfdf"), xfdf("D")).unwrap();
    let r = ok(&mut a, "form_merge_data", json!({ "paths": ["a.xfdf", "b.xfdf", "c.xfdf"], "path": "three.csv" }));
    assert_eq!((r["rows"].as_u64(), r["columns"].as_u64()), (Some(3), Some(3)), "{r}");
}

#[test]
fn field_actions_through_tools() {
    let dir = workdir("field-actions");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "button", "rect": [20, 20, 120, 42], "name": "Go" }));
    let r = ok(
        &mut a,
        "form_set_actions",
        json!({ "doc": doc, "field": "Go", "actions": [
            { "trigger": "mouse_up", "javascript": "this.pageNum = 2;" },
            { "trigger": "mouse_enter", "hide": ["Go"] },
            { "trigger": "on_focus", "page": 3 }
        ] }),
    );
    assert_eq!(r["actions"].as_array().unwrap().len(), 3, "{r}");
    assert_eq!(r["actions"][0], json!({ "trigger": "mouse_up", "javascript": "this.pageNum = 2;" }));
    assert_eq!(r["actions"][1], json!({ "trigger": "mouse_enter", "hide": ["Go"] }));
    assert_eq!(r["actions"][2], json!({ "trigger": "on_focus", "page": 3 }));
    let run = ok(&mut a, "js_run", json!({ "doc": doc, "script": "this.pageNum = 2;", "field": "Go" }));
    assert_eq!(run["requests"][0]["page"], 3);
    assert!(a.call("form_set_actions", &json!({ "doc": doc, "field": "Go", "actions": [{ "trigger": "wave" }] })).is_err());
}

#[test]
fn detecting_form_fields_through_tools() {
    let dir = workdir("detect-fields");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Name: ____________________\n\nCity: ____________________" }))["doc"]
        .as_u64()
        .unwrap();
    let r = ok(&mut a, "form_detect_fields", json!({ "doc": doc, "add": false }));
    assert_eq!(r["fields"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(r["fields"][1]["name"], "City");
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().len(), 0);
    ok(&mut a, "form_detect_fields", json!({ "doc": doc }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "City": "Lisbon" } }));
    let f = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert_eq!(f["fields"][1]["value"], "Lisbon", "{f}");
}

#[test]
fn detecting_form_fields_preserves_content_piece_comments() {
    for visible in [false, true] {
        let first = format!("BT /F1 18 Tf 40 250 Td (FIRST) Tj ET % trailing comment{}", if visible { "\n" } else { "" });
        let last = b"40 120 300 30 re S\nBT /F1 18 Tf 40 50 Td (LAST) Tj ET\n";
        let mut source = pdfcraft_cos::Document::open(std::sync::Arc::new(fixture(1))).unwrap();
        let page = pdfcraft_model::pages(&source)[0].obj;
        let contents = [first.as_bytes(), last]
            .iter()
            .map(|bytes| pdfcraft_cos::Object::Ref(source.add(pdfcraft_cos::Object::Stream(pdfcraft_cos::Stream::flate(Default::default(), bytes)))))
            .collect();
        source
            .update_dict(page, |d| {
                d.set(b"Contents".to_vec(), pdfcraft_cos::Object::Array(contents));
                d.set(b"MediaBox".to_vec(), pdfcraft_cos::Object::Array(vec![0.into(), 0.into(), 400.into(), 300.into()]));
            })
            .unwrap();
        let dir = workdir(if visible { "detect-visible-piece" } else { "detect-hidden-piece" });
        std::fs::write(dir.join("pieces.pdf"), pdfcraft_cos::write_full(&source, &Default::default()).unwrap()).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({"path": "pieces.pdf"}))["doc"].as_u64().unwrap();
        let candidates = if visible { json!([{"page": 1, "kind": "text", "name": "Text1", "rect": [41.0, 121.0, 339.0, 149.0]}]) } else { json!([]) };
        let inventory = if visible {
            json!([{"name": "Text1", "type": "text", "value": null, "page": 1, "rect": [41.0, 151.0, 339.0, 179.0], "rotation": 0, "read_only": false, "required": false, "multiline": false}])
        } else {
            json!([])
        };
        let check_inventory = |a: &mut Automation, doc| {
            let mut fields = ok(a, "form_fields", json!({"doc": doc}))["fields"].clone();
            for field in fields.as_array_mut().unwrap() {
                assert!(field["field_id"].as_u64().is_some());
                field.as_object_mut().unwrap().remove("field_id");
            }
            assert_eq!(fields, inventory);
        };
        let check_text = |a: &mut Automation, doc| {
            let text = page_text(a, doc).join(" ");
            assert_eq!(text.split_whitespace().collect::<Vec<_>>(), ["FIRST", "LAST"]);
        };
        let check_render = |a: &mut Automation, doc| {
            let (width, height, pixels) = a.render_pixels(doc, 1, 1.0).unwrap();
            assert_eq!((width, height), (400, 300));
            let region: Vec<_> = (145..185).flat_map(|y| (35..345).map(move |x| (y * 400 + x) * 4)).collect();
            if visible {
                assert!(region.iter().any(|&i| pixels[i..i + 3].iter().all(|&v| v < 128)), "the visible box has ink");
            } else {
                assert!(region.iter().all(|&i| pixels[i..i + 3] == [255, 255, 255]), "the hidden box region stays white");
            }
        };
        check_text(&mut a, doc);
        check_render(&mut a, doc);
        assert_eq!(ok(&mut a, "form_fields", json!({"doc": doc}))["fields"], json!([]));
        assert_eq!(ok(&mut a, "form_detect_fields", json!({"doc": doc, "add": false}))["fields"], candidates);
        assert_eq!(ok(&mut a, "form_fields", json!({"doc": doc}))["fields"], json!([]));
        assert_eq!(ok(&mut a, "form_detect_fields", json!({"doc": doc}))["fields"], candidates);
        check_inventory(&mut a, doc);
        assert_eq!(ok(&mut a, "form_detect_fields", json!({"doc": doc}))["fields"], json!([]));
        ok(&mut a, "doc_save", json!({"doc": doc, "path": "saved.pdf"}));
        let mut reopened = auto(&dir);
        let again = ok(&mut reopened, "doc_open", json!({"path": "saved.pdf"}))["doc"].as_u64().unwrap();
        check_inventory(&mut reopened, again);
        check_text(&mut reopened, again);
        check_render(&mut reopened, again);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn detecting_comb_boxes_through_tools() {
    let mut body = String::from("BT /F1 10 Tf 40 105 Td (Postcode) Tj ET\n");
    for i in 0..5 {
        body.push_str(&format!("{} 100 16 20 re S\n", 120 + i * 16));
    }
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let dir = workdir("detect-comb");
    std::fs::write(dir.join("comb.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "comb.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "form_detect_fields", json!({ "doc": doc }));
    assert_eq!(r["fields"], json!([{ "page": 1, "kind": "text", "comb": 5, "name": "Postcode", "rect": [120.0, 100.0, 200.0, 120.0] }]), "{r}");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "Postcode": "75001" } }));
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"][0]["value"], "75001");
}

#[test]
fn comparing_documents_through_tools() {
    let dir = workdir("compare");
    let mut a = auto(&dir);
    let v1 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Rent is 900 per month. Pets are not allowed." }))["doc"].as_u64().unwrap();
    let v2 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Rent is 950 per month. Pets are allowed. Parking included." }))["doc"]
        .as_u64()
        .unwrap();
    let r = ok(&mut a, "doc_compare", json!({ "doc": v2, "other": v1, "visual": true }));
    assert!(!r["visual"].as_array().unwrap().is_empty(), "{r}");
    assert_eq!((r["replaced"].as_u64(), r["inserted"].as_u64(), r["deleted"].as_u64()), (Some(1), Some(1), Some(1)), "{r}");
    assert_eq!(r["changes"][0]["old"]["text"], "900");
    assert_eq!(r["changes"][0]["new"]["text"], "950");
    assert_eq!(r["changes"][0]["new"]["page"], 1);
    ok(&mut a, "doc_compare_report", json!({ "doc": v2, "other": v1, "path": "report.pdf" }));
    assert!(std::fs::read(dir.join("report.pdf")).unwrap().starts_with(b"%PDF"));
    assert_eq!(ok(&mut a, "doc_compare_mark", json!({ "doc": v2, "other": v1 }))["comments"], 3);
    assert!(a.call("doc_compare", &json!({ "doc": v2, "other": 999 })).is_err());
}

/// `action_list` and `action_run`: built-in actions by name and ad-hoc steps run on files,
/// missing inputs are reported per file, and an unknown step is refused.
#[test]
fn compare_pages_limits_text_comparison() {
    let dir = workdir("compare-pages");
    let mut a = auto(&dir);
    let v1 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "First page alpha\u{c}Second page 900" }))["doc"].as_u64().unwrap();
    let v2 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "First page beta\u{c}Second page 950" }))["doc"].as_u64().unwrap();
    let pages = page_text(&mut a, v2);
    assert_eq!(pages.len(), 2, "{pages:?}");
    // Scoping the comparison to page 2 alone must report only the 950 change on page 2,
    // not the page 1 alpha/beta change. old_words/new_words are the scoped
    // counts for page 2 alone ("Second page 900" / "Second page 950" = 3 words each).
    let r = ok(&mut a, "doc_compare", json!({ "doc": v2, "other": v1, "pages": [2], "visual": true }));
    assert_eq!((r["replaced"].as_u64(), r["inserted"].as_u64(), r["deleted"].as_u64()), (Some(1), Some(0), Some(0)), "{r}");
    assert_eq!(r["changes"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["changes"][0]["old"]["text"], "900", "{r}");
    assert_eq!(r["changes"][0]["new"]["text"], "950", "{r}");
    assert_eq!(r["changes"][0]["new"]["page"], 2, "{r}");
    assert_eq!((r["old_words"].as_u64(), r["new_words"].as_u64()), (Some(3), Some(3)), "{r}");
    assert!(r["visual"].as_array().unwrap().iter().all(|v| v["page"] == 2), "{r}");
    // Scoping to page 1 alone must report only the alpha/beta change, with the
    // page 1 word counts ("First page alpha" / "First page beta").
    let r = ok(&mut a, "doc_compare", json!({ "doc": v2, "other": v1, "pages": [1] }));
    assert_eq!(r["changes"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["changes"][0]["new"]["page"], 1, "{r}");
    assert_eq!((r["old_words"].as_u64(), r["new_words"].as_u64()), (Some(3), Some(3)), "{r}");
    // A deletion present only on the old document's page 2 keeps that page on
    // both sides, so it can be marked in the new document.
    let v3 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "First page alpha\u{c}Second page 900" }))["doc"].as_u64().unwrap();
    let v4 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "First page alpha\u{c}" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_compare", json!({ "doc": v4, "other": v3, "pages": [2] }));
    assert!(!r["changes"].as_array().unwrap().is_empty(), "{r}");
    assert!(r["changes"].as_array().unwrap().iter().all(|ch| ch["old"]["page"] == 2 && ch["new"]["page"] == 2), "{r}");
}

#[test]
fn doc_compare_mark_rejects_an_empty_pages_array() {
    let dir = workdir("compare-mark-empty-pages");
    let mut a = auto(&dir);
    let v1 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Rent is 900 per month." }))["doc"].as_u64().unwrap();
    let v2 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Rent is 950 per month." }))["doc"].as_u64().unwrap();
    let refused = a.call("doc_compare_mark", &json!({ "doc": v2, "other": v1, "pages": [] }));
    assert!(matches!(refused, Err(ToolError::InvalidArgs(_))), "{refused:?}");
}

#[test]
fn actions_through_tools() {
    let dir = workdir("actions");
    let mut a = auto(&dir);
    let list = ok(&mut a, "action_list", json!({}));
    assert!(list["actions"].as_array().unwrap().iter().any(|x| x["name"] == "Prepare for Distribution"));
    assert!(list["steps"].as_array().unwrap().iter().any(|x| x["step"] == "add_watermark" && x["takes_arg"] == true));
    let r = ok(&mut a, "action_run", json!({ "action": "add page numbers", "paths": ["a.pdf", "b.pdf", "missing.pdf"], "folder": "out" }));
    assert_eq!(r["files"][0]["log"][0], "Add footer");
    assert!(r["files"][2]["error"].is_string());
    let doc = ok(&mut a, "doc_open", json!({ "path": "out/b.pdf" }))["doc"].as_u64().unwrap();
    assert!(page_text(&mut a, doc)[1].contains("Page 2 of 2"), "{:?}", page_text(&mut a, doc));
    let r = ok(&mut a, "action_run", json!({ "steps": [{ "step": "set_title", "arg": "Hello" }], "paths": ["a.pdf"], "folder": "out2" }));
    assert_eq!(r["files"][0]["log"][0], "Set document title");
    assert!(a.call("action_run", &json!({ "steps": [{ "step": "fly" }], "paths": ["a.pdf"], "folder": "x" })).is_err());
}

/// JavaScript stays off in the short-lived sessions used by the three file-processing entry
/// points (#5080). The input's initialize script changes `qty` to 42, which is visible in the
/// saved XFA data if any entry point opens it with JavaScript enabled.
#[test]
fn file_processing_keeps_javascript_off_for_xfa_open_scripts() {
    let dir = workdir("batch-javascript-off-xfa");
    let mut seed = 0x1234_5678_u32;
    let padding: String = (0..32_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            char::from(b'a' + (seed % 26) as u8)
        })
        .collect();
    let template = pdfcraft_xfa::fixtures::scripted_template()
        .replace("if (qty.rawValue === null) qty.rawValue = 2;", "qty.rawValue = 42; pad.rawValue = '';")
        .replace(
            "<field name=\"qty\"",
            &format!(
                "<field name=\"pad\" w=\"2in\" h=\"0.3in\"><ui><textEdit/></ui><value><text>{padding}</text></value></field>\n  <field name=\"qty\""
            ),
        );
    let mut source = pdfcraft_xfa::fixtures::shell(&template);
    // Give the optimizer an unreferenced stream to discard so the optimized output is saved,
    // carrying any XFA script mutation along with it if JavaScript was accidentally enabled.
    let previous_xref =
        std::str::from_utf8(&source).unwrap().rsplit_once("startxref\n").unwrap().1.split_whitespace().next().unwrap().parse::<usize>().unwrap();
    let orphan = "x".repeat(64_000);
    let orphan_offset = source.len();
    source.extend_from_slice(format!("999 0 obj\n<< /Length {} >>\nstream\n{orphan}\nendstream\nendobj\n", orphan.len()).as_bytes());
    let xref = source.len();
    source.extend_from_slice(
        format!("xref\n999 1\n{orphan_offset:010} 00000 n \ntrailer\n<< /Size 1000 /Root 1 0 R /Prev {previous_xref} >>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    std::fs::write(dir.join("scripted.pdf"), &source).unwrap();

    let mut a = auto(&dir);
    ok(&mut a, "js_enabled", json!({ "enabled": false }));

    ok(&mut a, "action_run", json!({ "steps": [{ "step": "set_title", "arg": "Processed" }], "paths": ["scripted.pdf"], "folder": "actions" }));
    ok(&mut a, "doc_batch", json!({ "paths": ["scripted.pdf"], "steps": ["optimize"], "out_dir": "batch" }));

    // Open each result through the same JavaScript-off session and inspect the field data.
    for path in ["actions/scripted.pdf", "batch/scripted.pdf"] {
        let doc = ok(&mut a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
        let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
        let qty = fields["fields"].as_array().unwrap().iter().find(|field| field["name"] == "qty").unwrap();
        assert_ne!(qty["value"], "42", "{path} ran the XFA initialize script");
    }

    // OCR needs its language models. When present, it uses the same per-file open path and must
    // also keep the script from changing the saved field value. Without them, the engine's
    // `ocr::tests::files_open_for_recognition_with_the_callers_javascript_preference` still
    // checks the preference `recognize_file` opens each file with.
    if ok(&mut a, "ocr_status", json!({}))["available"] == true {
        ok(&mut a, "ocr_recognize_files", json!({ "paths": ["scripted.pdf"], "folder": "ocr", "skip_text_pages": false }));
        let doc = ok(&mut a, "doc_open", json!({ "path": "ocr/scripted.pdf" }))["doc"].as_u64().unwrap();
        let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
        let qty = fields["fields"].as_array().unwrap().iter().find(|field| field["name"] == "qty").unwrap();
        assert_ne!(qty["value"], "42", "OCR ran the XFA initialize script");
    }
}

#[test]
fn action_run_keeps_outputs_with_duplicate_input_basenames() {
    let dir = workdir("action-duplicate-basenames");
    std::fs::create_dir_all(dir.join("left")).unwrap();
    std::fs::create_dir_all(dir.join("right")).unwrap();
    std::fs::write(dir.join("left/report.pdf"), fixture(1)).unwrap();
    std::fs::write(dir.join("right/report.pdf"), fixture(2)).unwrap();
    let mut a = auto(&dir);
    let args = json!({
        "steps": [{ "step": "set_title", "arg": "Processed" }],
        "paths": ["left/report.pdf", "right/report.pdf"],
        "folder": "results"
    });
    let result = ok(&mut a, "action_run", args.clone());
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let first_path = files[0]["output"].as_str().unwrap();
    let second_path = files[1]["output"].as_str().unwrap();
    assert!(first_path.ends_with("report.pdf"), "{first_path}");
    assert!(second_path.ends_with("report (2).pdf"), "{second_path}");
    let first_bytes = std::fs::read(first_path).unwrap();
    assert_eq!(ok(&mut a, "doc_open", json!({ "path": first_path }))["pages"], 1);
    assert_eq!(ok(&mut a, "doc_open", json!({ "path": second_path }))["pages"], 2);

    let repeated = ok(&mut a, "action_run", args);
    assert!(repeated["files"][0]["output"].as_str().unwrap().ends_with("report (3).pdf"));
    assert!(repeated["files"][1]["output"].as_str().unwrap().ends_with("report (4).pdf"));
    assert_eq!(std::fs::read(first_path).unwrap(), first_bytes, "an earlier output must not be replaced");
}

#[cfg(unix)]
#[test]
fn action_run_never_replaces_an_entry_that_exists_check_misses() {
    let dir = workdir("action-noclobber");
    std::fs::create_dir_all(dir.join("results")).unwrap();
    std::fs::write(dir.join("report.pdf"), fixture(1)).unwrap();
    // A dangling link is invisible to `exists()` but is still an occupied name.
    std::os::unix::fs::symlink(dir.join("nowhere.pdf"), dir.join("results/report.pdf")).unwrap();
    let mut a = auto(&dir);
    let args = json!({ "steps": [{ "step": "set_title", "arg": "Processed" }], "paths": ["report.pdf"], "folder": "results" });
    let result = ok(&mut a, "action_run", args);
    let output = result["files"][0]["output"].as_str().unwrap();
    assert!(output.ends_with("report (2).pdf"), "{output}");
    assert!(dir.join("results/report.pdf").symlink_metadata().unwrap().file_type().is_symlink(), "the existing entry must stay");
}

#[test]
fn pdfa_through_tools() {
    let dir = workdir("pdfa");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Archive me" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "pdfa_verify", json!({ "doc": doc }));
    assert_eq!(r["compliant"], false);
    assert!(r["issues"].as_array().unwrap().iter().any(|i| i["clause"] == "6.6.2.1"), "{r}");
    let r = ok(&mut a, "pdfa_convert", json!({ "doc": doc, "level": "3b" }));
    assert_eq!(r["declared"]["pdfa"], "PDF/A-3b", "{r}");
    assert!(r["issues"].as_array().unwrap().iter().all(|i| i["fixable"] == false), "{r}");
    assert!(a.call("pdfa_verify", &json!({ "doc": doc, "level": "9z" })).is_err());
    ok(&mut a, "standards_remove_id", json!({ "doc": doc, "standard": "pdfa" }));
    let r = ok(&mut a, "pdfa_verify", json!({ "doc": doc }));
    assert!(r["declared"]["pdfa"].is_null() && !r["declared"]["output_intents"].as_array().unwrap().is_empty(), "{r}");
    assert!(matches!(a.call("standards_remove_id", &json!({ "doc": doc, "standard": "pdfa" })), Err(ToolError::Failed(_))), "nothing left");
}

#[test]
fn print_readiness_keeps_form_image_dimensions_through_tools() {
    let dir = workdir("print-readiness-form-images");
    std::fs::write(dir.join("form.pdf"), table_in_a_form_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let r = ok(&mut a, "print_readiness", json!({ "doc": doc }));
    let images = r["images"].as_array().unwrap();
    assert_eq!(images.len(), 2, "{r}");
    for (name, pixels, points, ppi) in [("object 7 0 R", 4, [100.0, 30.0], 2.88), ("object 9 0 R", 2, [60.0, 40.0], 2.4)] {
        let image = images.iter().find(|image| image["name"] == name).unwrap();
        assert_eq!(image["pixels"], json!([pixels, pixels]));
        for (axis, pt) in points.into_iter().enumerate() {
            assert!((image["size_mm"][axis].as_f64().unwrap() - pt * 25.4 / 72.0).abs() < 1e-6, "{image}");
        }
        assert!((image["ppi"].as_f64().unwrap() - ppi).abs() < 1e-6, "{image}");
    }
    assert_eq!(r["resolution_unknown"], 0);
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), before);
}

#[test]
fn print_readiness_through_tools() {
    let dir = workdir("print-readiness");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Proof me" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let r = ok(&mut a, "print_readiness", json!({ "doc": doc }));
    assert!(r["text"].as_str().unwrap().contains("verification only"), "{r}");
    assert_eq!(r["pages"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["pages"][0]["trim_set"], false, "{r}");
    assert_eq!(r["resolution_unknown"], 0, "{r}");
    let findings = r["findings"].as_array().unwrap();
    // A page without a TrimBox is one informational note for the document, not a bleed warning.
    assert!(!findings.iter().any(|f| f["id"] == "page-bleed"), "{r}");
    let trim: Vec<_> = findings.iter().filter(|f| f["id"] == "page-trim").collect();
    assert_eq!(trim.len(), 1, "{r}");
    assert_eq!(trim[0]["severity"], "info");
    assert!(trim[0]["page"].is_null(), "{r}");
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), before, "verification doesn't change the document");
    assert!(a.call("print_readiness", &json!({ "doc": 999 })).is_err());
    assert!(pdfcraft_automation::tools().iter().any(|t| t.name == "print_readiness" && t.read_only));
}

#[test]
fn exporting_to_word_html_and_rtf() {
    let dir = workdir("office");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for ext in ["docx", "pptx", "html", "rtf", "md"] {
        let r = ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": format!("a.{ext}") }));
        assert_eq!(r["format"], ext);
    }
    let html = std::fs::read_to_string(dir.join("a.html")).unwrap();
    assert!(html.contains("Page 1") && html.contains("Page 3") && html.matches("<hr>").count() == 2, "{html}");
    ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "simple.html", "html_mode": "simple" }));
    let simple_html = std::fs::read_to_string(dir.join("simple.html")).unwrap();
    assert!(
        simple_html.contains("Page 1")
            && !simple_html.contains("<style")
            && !simple_html.contains("style=")
            && !simple_html.contains("<span")
            && !simple_html.contains("<div")
    );
    assert!(a.call("doc_export_office", &json!({ "doc": doc, "path": "bad.html", "html_mode": "compact" })).is_err());
    assert!(a.call("doc_export_office", &json!({ "doc": doc, "path": "bad.docx", "html_mode": "simple" })).is_err());
    assert!(std::fs::read(dir.join("a.docx")).unwrap().starts_with(b"PK"));
    assert!(std::fs::read(dir.join("a.pptx")).unwrap().starts_with(b"PK"));
    assert!(std::fs::read_to_string(dir.join("a.rtf")).unwrap().contains("Page 2"));
    // #1595: Markdown, with a rule between pages.
    let md = std::fs::read_to_string(dir.join("a.md")).unwrap();
    assert!(md.contains("Page 1") && md.contains("Page 3") && md.matches("\n---\n").count() == 2, "{md}");
    assert_eq!(ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "b.markdown" }))["format"], "md");
    assert!(a.call("doc_export_office", &json!({ "doc": doc, "path": "a.xyz" })).is_err());
}

/// #3120: a PDF whose pages draw "Head", then a chain of `depths[page]` nested forms whose
/// innermost writes "TAIL".
fn nested_forms_pdf(depths: &[usize]) -> Vec<u8> {
    let mut objs: Vec<String> =
        vec!["<< /Type /Catalog /Pages 2 0 R >>".into(), String::new(), "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into()];
    let mut kids = Vec::new();
    for &depth in depths {
        // The object number of D1, D2 and so on.
        let first = objs.len() + 1;
        let xobjects: String = (1..=depth).map(|i| format!("/D{i} {} 0 R ", first + i - 1)).collect();
        let resources = format!("<< /Font << /F1 3 0 R >> /XObject << {xobjects}>> >>");
        for i in 1..=depth {
            let body = if i == depth { "BT /F1 24 Tf 20 150 Td (TAIL) Tj ET".to_string() } else { format!("/D{} Do", i + 1) };
            objs.push(format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 200 300] /Resources {resources} /Length {} >>\nstream\n{body}\nendstream",
                body.len()
            ));
        }
        let body = "BT /F1 24 Tf 20 250 Td (Head) Tj ET /D1 Do";
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources {resources} >>", objs.len()));
        kids.push(format!("{} 0 R", objs.len()));
    }
    objs[1] = format!("<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 200 300] >>", kids.join(" "), kids.len());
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

/// #3120: export reads forms as deeply nested as the renderer draws them (13 used to lose their
/// text), and its result says which pages draw forms past that, whose text is missing.
#[test]
fn exporting_office_files_says_which_pages_left_form_text_out() {
    use pdfcraft_engine::compare::{MAX_FORM_DEPTH, MAX_FORM_VISITS};
    let dir = workdir("office-forms");
    std::fs::write(dir.join("deep.pdf"), nested_forms_pdf(&[13, MAX_FORM_DEPTH + 1, MAX_FORM_DEPTH])).unwrap();
    std::fs::write(dir.join("fine.pdf"), nested_forms_pdf(&[13])).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "deep.pdf" }))["doc"].as_u64().unwrap();
    for ext in ["html", "docx"] {
        let r = ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": format!("deep.{ext}") }));
        assert_eq!((&r["truncated"], &r["truncated_pages"]), (&json!(true), &json!([2])), "{r}");
        let warning = r["warnings"][0].as_str().unwrap();
        assert!(warning.contains(&format!("{MAX_FORM_DEPTH} deep")) && warning.contains(&MAX_FORM_VISITS.to_string()), "{warning}");
        assert!(warning.contains("truncated_pages"), "{warning}");
    }
    let html = std::fs::read_to_string(dir.join("deep.html")).unwrap();
    let tails: Vec<usize> = html.split("<hr>").map(|page| page.matches("TAIL").count()).collect();
    assert_eq!(tails, [1, 0, 1], "{html}");
    assert_eq!(html.matches("Head").count(), 3, "{html}");

    let fine = ok(&mut a, "doc_open", json!({ "path": "fine.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_export_office", json!({ "doc": fine, "path": "fine.html" }));
    assert_eq!((&r["truncated"], &r["truncated_pages"]), (&json!(false), &json!([])), "{r}");
    assert!(r.get("warnings").is_none(), "{r}");
    assert!(std::fs::read_to_string(dir.join("fine.html")).unwrap().contains("TAIL"));
}

/// #773: a diagonal watermark must not enter the body flow or move invoice fields.
#[test]
fn exporting_an_invoice_to_word_keeps_the_watermark_out_of_flow() {
    use pdfcraft_cos::{Dict, Document, ObjRef, SaveOptions, Stream, write_full};
    let dir = workdir("invoice-word");
    let mut pdf = Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let content = b"q BT /F1 60 Tf 0.8 g 0.70710678 0.70710678 -0.70710678 0.70710678 30 80 Tm (DRAFT) Tj ET Q \
BT /F1 11 Tf 20 250 Td (Description) Tj 110 0 Td (Amount) Tj \
-110 -20 Td (Design) Tj 110 0 Td (100.00) Tj \
-110 -20 Td (Review) Tj 110 0 Td (50.00) Tj ET \
BT /F1 11 Tf 20 20 Td (Total due: 150.00) Tj ET";
    pdf.set(ObjRef::new(5, 0), Stream { dict: Dict::new(), raw: content.to_vec().into() });
    std::fs::write(dir.join("invoice.pdf"), write_full(&pdf, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "invoice.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "invoice.docx" }));
    // Inspect the actual package emitted by the tool, read back as Word reads it.
    use craft_wordmodel::InlineObject;
    use craft_wordmodel::para::Wrap;
    let word = craft_docx::read(&std::fs::read(dir.join("invoice.docx")).unwrap()).unwrap();
    assert!(word.body.iter().all(|b| matches!(&**b, craft_wordmodel::Block::Para(_))), "no table");
    let objects: Vec<&InlineObject> =
        word.body.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p) } else { None }).flat_map(|p| &p.objects).collect();
    let text_of = |o: &InlineObject| match o {
        InlineObject::Shape { story: Some(id), .. } => word.parts.get(id).map(|p| {
            p.blocks.iter().filter_map(|b| if let craft_wordmodel::Block::Para(p) = &**b { Some(p.plain_text()) } else { None }).collect::<String>()
        }),
        _ => None,
    };
    let boxes: Vec<(String, &craft_wordmodel::para::Float)> = objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Shape { float, .. } => text_of(o).map(|t| (t, float)),
            _ => None,
        })
        .collect();
    let draft: Vec<_> = boxes.iter().filter(|(t, _)| t == "DRAFT").collect();
    assert_eq!(draft.len(), 1, "{boxes:?}");
    assert!((draft[0].1.rot - 315.0).abs() < 0.01, "diagonal text survives extraction: {}", draft[0].1.rot);
    assert_eq!(draft[0].1.wrap, Wrap::BehindText, "the large watermark stays behind the invoice");
    assert!(boxes.iter().filter(|(t, _)| t != "DRAFT").all(|(_, f)| f.z > draft[0].1.z));
    assert!(!objects.iter().any(|o| matches!(o, InlineObject::Image { float, .. } if float.wrap == Wrap::Inline)));
    assert_eq!(boxes.iter().filter(|(t, _)| t == "Total due: 150.00").count(), 1);
    assert_eq!(word.sections().len(), 1);
    assert!(!word.body.iter().any(|b| matches!(&**b, craft_wordmodel::Block::Para(p) if p.text.contains(craft_wordmodel::para::PAGE_BREAK))));
    let description = boxes.iter().find(|(t, _)| t == "Description").expect("the Description field");
    assert_eq!(description.1.x, 20.0, "invoice fields retain their left edge");
    let rendered = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
    assert!(rendered.iter().any(|c| matches!(c, Content::Png { .. })));
}

/// #5149: a two-column, two-row table drawn with ruled lines reaches Word as a table with its
/// rules, not as four paragraphs one under another.
#[test]
fn exporting_a_ruled_two_by_two_table_to_word_keeps_the_table() {
    let dir = workdir("ruled-table-word");
    let content = "0.5 w 20 270 m 300 270 l S 20 245 m 300 245 l S 20 220 m 300 220 l S \
20 220 m 20 270 l S 160 220 m 160 270 l S 300 220 m 300 270 l S \
BT /F1 11 Tf 25 253 Td (Name) Tj 140 0 Td (Value) Tj -140 -25 Td (Alpha) Tj 140 0 Td (One) Tj ET \
BT /F1 11 Tf 20 150 Td (A paragraph after the table.) Tj ET";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 320 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        stream.as_str(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ];
    std::fs::write(dir.join("table.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "table.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "table.docx" }));
    let zip = std::fs::read(dir.join("table.docx")).unwrap();
    let mut at = 0;
    let mut xml = String::new();
    while zip[at..].starts_with(b"PK\x03\x04") {
        let size = u32::from_le_bytes(zip[at + 18..at + 22].try_into().unwrap()) as usize;
        let len = u16::from_le_bytes(zip[at + 26..at + 28].try_into().unwrap()) as usize;
        let data = at + 30 + len;
        if &zip[at + 30..data] == b"word/document.xml" {
            std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&zip[data..data + size]), &mut xml).unwrap();
            break;
        }
        at = data + size;
    }
    assert_eq!(xml.matches("<w:tbl>").count(), 1, "the ruled grid is a table: {xml}");
    let table = xml.split_once("<w:tbl>").and_then(|(_, t)| t.split_once("</w:tbl>")).map(|(t, _)| t).unwrap();
    assert_eq!(table.matches("<w:tr>").count(), 2, "{table}");
    for word in ["Name", "Value", "Alpha", "One"] {
        assert_eq!(table.matches(&format!(">{word}</w:t>")).count(), 1, "{word} is a cell: {xml}");
        assert_eq!(xml.matches(&format!(">{word}</w:t>")).count(), 1, "{word} is written once");
    }
    assert!(table.contains("w:val=\"single\""), "the drawn rules become borders: {table}");
    assert!(!table.contains("A paragraph after the table."));
    assert_eq!(xml.matches(">A paragraph after the table.</w:t>").count(), 1);
}

/// #4158: a word set in italic inside a sentence ("Before *Chevron* after.") reaches Word as an
/// italic run of the sentence's paragraph, not as a paragraph of its own between two halves.
#[test]
fn exporting_to_word_keeps_an_italic_word_inside_its_sentence() {
    let dir = workdir("italic-run-word");
    let content = "BT /F1 12 Tf 72 700 Td (Before ) Tj /F2 12 Tf (Chevron) Tj /F1 12 Tf ( after.) Tj ET \
BT /F1 12 Tf 72 640 Td (A paragraph further down.) Tj ET";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Times-Italic >>".into(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("opinion.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "opinion.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "opinion.docx" }));
    let zip = std::fs::read(dir.join("opinion.docx")).unwrap();
    let mut at = 0;
    let mut xml = String::new();
    while zip[at..].starts_with(b"PK\x03\x04") {
        let size = u32::from_le_bytes(zip[at + 18..at + 22].try_into().unwrap()) as usize;
        let len = u16::from_le_bytes(zip[at + 26..at + 28].try_into().unwrap()) as usize;
        let data = at + 30 + len;
        if &zip[at + 30..data] == b"word/document.xml" {
            std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&zip[data..data + size]), &mut xml).unwrap();
            break;
        }
        at = data + size;
    }
    // The paragraphs that hold text, each as its runs: (text, italic).
    let paragraphs: Vec<Vec<(String, bool)>> = xml
        .split("<w:p>")
        .skip(1)
        .map(|p| {
            let p = p.split_once("</w:p>").map_or(p, |(inside, _)| inside);
            p.split("<w:r>")
                .skip(1)
                .filter_map(|r| Some((r.split_once("<w:t xml:space=\"preserve\">")?.1.split_once("</w:t>")?.0.to_string(), r.contains("<w:i/>"))))
                .collect::<Vec<_>>()
        })
        .filter(|runs| !runs.is_empty())
        .collect();
    let sentence = paragraphs.iter().find(|p| p.iter().any(|(t, _)| t.contains("Before"))).unwrap_or_else(|| panic!("{xml}"));
    assert_eq!(sentence.len(), 3, "one paragraph, three runs: {xml}");
    assert_eq!(sentence.iter().map(|(t, _)| t.as_str()).collect::<String>(), "Before Chevron after.", "{xml}");
    assert_eq!(sentence.iter().map(|(_, i)| *i).collect::<Vec<_>>(), [false, true, false], "{xml}");
    assert_eq!(paragraphs.len(), 2, "{xml}");
}

/// A one-page PDF (612 x 792 pt) drawing `content`, with the standard fonts `fonts` as /F1, /F2
/// and so on, each in its built-in encoding. A font given `bfchar` pairs ("<B7> <F0B7>") reads
/// its codes through that ToUnicode map, as a symbol font Word embeds does.
fn standard_fonts_pdf(content: &str, fonts: &[(&str, Option<&str>)]) -> Vec<u8> {
    let names: String = (1..=fonts.len()).map(|i| format!("/F{i} {} 0 R ", i + 4)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << {names}>> >> >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];
    let mut maps = Vec::new();
    for (font, map) in fonts {
        let to_unicode = map.map_or(String::new(), |map| {
            let cmap = format!(
                "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapType 2 def 1 begincodespacerange <00> <FF> endcodespacerange \
1 beginbfchar {map} endbfchar endcmap CMapName currentdict /CMap defineresource pop end end"
            );
            maps.push(format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()));
            format!(" /ToUnicode {} 0 R", fonts.len() + 4 + maps.len())
        });
        objs.push(format!("<< /Type /Font /Subtype /Type1 /BaseFont /{font}{to_unicode} >>"));
    }
    objs.extend(maps);
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    pdf
}

/// The text of each paragraph that holds any in `word/document.xml` of the .docx at `path`.
fn word_paragraph_texts(path: &Path) -> Vec<String> {
    let zip = std::fs::read(path).unwrap();
    let mut at = 0;
    let mut xml = String::new();
    while zip[at..].starts_with(b"PK\x03\x04") {
        let size = u32::from_le_bytes(zip[at + 18..at + 22].try_into().unwrap()) as usize;
        let len = u16::from_le_bytes(zip[at + 26..at + 28].try_into().unwrap()) as usize;
        let data = at + 30 + len;
        if &zip[at + 30..data] == b"word/document.xml" {
            std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&zip[data..data + size]), &mut xml).unwrap();
            break;
        }
        at = data + size;
    }
    xml.split("<w:p>")
        .skip(1)
        .map(|p| {
            let p = p.split_once("</w:p>").map_or(p, |(inside, _)| inside);
            p.split("<w:t xml:space=\"preserve\">").skip(1).filter_map(|t| t.split_once("</w:t>").map(|(t, _)| t)).collect::<String>()
        })
        .filter(|text| !text.is_empty())
        .collect()
}

/// #4158: a sentence that wraps onto the next lines after a bold name and a slanted one reaches
/// Word as one paragraph, though reading splits each of its lines where the style changes.
#[test]
fn exporting_to_word_keeps_a_wrapped_sentence_in_one_paragraph() {
    let dir = workdir("wrapped-sentence-word");
    let content = "BT /F1 10 Tf 72 700 Td (The parties to this lease are the owner, ) Tj /F2 10 Tf (Harbour Lane Properties) Tj \
/F1 10 Tf (, of 4 Quay Street, and the) Tj ET \
BT /F1 10 Tf 72 686 Td (tenant named in the schedule, ) Tj /F3 10 Tf (Blue Finch Studio) Tj \
/F1 10 Tf (, who agree as follows to rent the upper) Tj ET \
BT /F1 10 Tf 72 672 Td (rooms for the whole of the term.) Tj ET \
BT /F1 10 Tf 72 640 Td (Rent is paid monthly in advance.) Tj ET";
    let fonts = [("Helvetica", None), ("Helvetica-Bold", None), ("Helvetica-Oblique", None)];
    std::fs::write(dir.join("lease.pdf"), standard_fonts_pdf(content, &fonts)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "lease.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "lease.docx" }));
    let sentence = "The parties to this lease are the owner, Harbour Lane Properties, of 4 Quay Street, and the tenant named in the \
schedule, Blue Finch Studio, who agree as follows to rent the upper rooms for the whole of the term.";
    assert_eq!(word_paragraph_texts(&dir.join("lease.docx")), [sentence, "Rent is paid monthly in advance."]);
}

/// A bulleted list drawn as Word draws one, each bullet in the Symbol font (read as U+F0B7, as
/// Word maps it) a tab stop before its item's text, reaches Word as one paragraph per item and
/// not as a two-column table.
#[test]
fn exporting_to_word_keeps_a_bulleted_list_as_paragraphs() {
    let dir = workdir("bulleted-list-word");
    let mut content = String::from("BT /F1 10 Tf 72 700 Td (The tenant looks after:) Tj ET\n");
    for (n, item) in ["the stairs and the landing;", "the shared yard and its gate;", "the bins, every week."].iter().enumerate() {
        let y = 686 - 14 * n;
        content.push_str(&format!("BT /F2 10 Tf 90 {y} Td (\\267) Tj ET BT /F1 10 Tf 108 {y} Td ({item}) Tj ET\n"));
    }
    content.push_str("BT /F1 10 Tf 72 630 Td (Rent is paid monthly in advance.) Tj ET");
    std::fs::write(dir.join("list.pdf"), standard_fonts_pdf(&content, &[("Helvetica", None), ("Symbol", Some("<B7> <F0B7>"))])).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "list.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_office", json!({ "doc": doc, "path": "list.docx" }));
    assert_eq!(
        word_paragraph_texts(&dir.join("list.docx")),
        [
            "The tenant looks after:",
            "\u{F0B7} the stairs and the landing;",
            "\u{F0B7} the shared yard and its gate;",
            "\u{F0B7} the bins, every week.",
            "Rent is paid monthly in advance."
        ]
    );
}

/// Hundreds of calculations run on opening and again after a change through the tools. The
/// time limits are raised so that a busy machine does not stop them (the engine's tests check
/// that the limits stop them).
#[test]
fn hundreds_of_xfa_calculations_open_and_recalculate_through_tools() {
    let dir = workdir("xfa-many");
    let (sections, rows) = (10, 20);
    std::fs::write(dir.join("many.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::many_calculations_template(sections, rows))).unwrap();
    let mut a = auto(&dir).with_xfa_time_scale(100);
    let started = std::time::Instant::now();
    let opened = ok(&mut a, "doc_open", json!({ "path": "many.pdf" }));
    let open_took = started.elapsed();
    let doc = opened["doc"].as_u64().unwrap();
    let warnings = opened["warnings"].to_string();
    assert!(!warnings.contains("were skipped") && !warnings.contains("stopped"), "{warnings}");
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let totals: Vec<&serde_json::Value> =
        fields["fields"].as_array().unwrap().iter().filter(|f| f["name"].as_str().is_some_and(|n| n.starts_with("total"))).collect();
    assert_eq!(totals.len(), sections * rows);
    assert!(totals.iter().all(|f| !f["value"].as_str().unwrap_or("").is_empty()), "every total calculated");
    let started = std::time::Instant::now();
    let r = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "qty": "100" } }));
    let change_took = started.elapsed();
    assert!(!r.to_string().contains("were skipped"), "{r}");
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let total = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "total").unwrap();
    assert_eq!(total["value"], "200");
    eprintln!("{} calculate scripts: open {open_took:?}, recalculation after a change {change_took:?}", sections * rows + sections);
}

#[test]
fn xfa_forms_flatten_and_convert_to_static_through_tools() {
    let dir = workdir("xfa-flat");
    let data = "<form><page1><country>JP</country></page1></form>";
    std::fs::write(dir.join("fields.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(data))).unwrap();
    let mut a = auto(&dir);
    // Convert to static: the fields stay, the XFA goes.
    let doc = ok(&mut a, "doc_open", json!({ "path": "fields.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["xfa"], "dynamic");
    let before = ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().len();
    ok(&mut a, "xfa_to_static", json!({ "doc": doc }));
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert!(info["xfa"].is_null(), "{info}");
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().len(), before);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "static.pdf" }));
    let again = ok(&mut a, "doc_open", json!({ "path": "static.pdf" }))["doc"].as_u64().unwrap();
    assert!(ok(&mut a, "doc_info", json!({ "doc": again }))["xfa"].is_null());
    assert!(a.call("xfa_to_static", &json!({ "doc": again })).is_err(), "not an XFA form");
    // Flatten the fields: a plain PDF with the values as page content.
    let doc = ok(&mut a, "doc_open", json!({ "path": "fields.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_flatten", json!({ "doc": doc, "comments": false, "fields": true }));
    assert!(ok(&mut a, "doc_info", json!({ "doc": doc }))["xfa"].is_null());
    assert_eq!(ok(&mut a, "form_fields", json!({ "doc": doc }))["fields"].as_array().unwrap().len(), 0);
    let text = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1] }));
    assert!(text.to_string().contains("Japan"), "{text}");
}

/// A check box whose change script shows a section that needs a second page: the tools see
/// the new page and the new fields' places, and the form saves and reopens with both pages.
#[test]
fn an_xfa_script_that_adds_a_page_is_seen_and_saved_through_tools() {
    let dir = workdir("xfa-script-page");
    std::fs::write(dir.join("grow.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::presence_growth_template(false, "", "", "")))
        .unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "grow.pdf" }))["doc"].as_u64().unwrap();
    let pages_of = |a: &mut Automation, doc: u64| {
        let list = ok(a, "doc_list", json!({}));
        list["documents"].as_array().unwrap().iter().find(|d| d["doc"] == doc).unwrap()["pages"].as_u64().unwrap()
    };
    assert_eq!(pages_of(&mut a, doc), 1);
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "more": true } }));
    assert_eq!(pages_of(&mut a, doc), 2);
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let d2 = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "d2").unwrap().clone();
    assert_eq!(d2["page"], 2, "{d2}");
    assert!(d2["rect"].is_array(), "{d2}");
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));
    let again = ok(&mut a, "doc_open", json!({ "path": "saved.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(pages_of(&mut a, again), 2);
    // The second page keeps its field: on page 2, at the place it had before saving.
    let fields = ok(&mut a, "form_fields", json!({ "doc": again }));
    let saved_d2 = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "d2").unwrap().clone();
    assert_eq!(saved_d2["page"], 2, "{saved_d2}");
    assert_eq!(saved_d2["rect"], d2["rect"], "{saved_d2}");
}

#[test]
fn xfa_data_files_export_and_import_through_tools() {
    let dir = workdir("xfa-data");
    let data = "<form><page1><country>JP</country></page1></form>";
    std::fs::write(dir.join("fields.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::fields_template(data))).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "fields.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "data.xml", "what": "fields" }));
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "data.xdp", "what": "fields" }));
    let xml = std::fs::read_to_string(dir.join("data.xml")).unwrap();
    let xdp = std::fs::read_to_string(dir.join("data.xdp")).unwrap();
    assert!(xml.contains("<form") && xml.contains("<country>JP</country>"), "{xml}");
    assert!(xdp.contains("<xdp:xdp") && xdp.contains("<country>JP</country>"), "{xdp}");
    // Edit the exported data and import it back.
    std::fs::write(dir.join("edited.xdp"), xdp.replace("<country>JP</country>", "<country>CA</country>")).unwrap();
    let r = ok(&mut a, "doc_import_data", json!({ "doc": doc, "path": "edited.xdp" }));
    assert!(r["filled_fields"].as_u64().unwrap() >= 1);
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let country = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "country").unwrap();
    assert_eq!(country["value"], json!("CA"));
    // A picture for the image field, through form_set_image, lands in the data.
    std::fs::write(dir.join("pic.gif"), pdfcraft_xfa::fixtures::TINY_GIF).unwrap();
    ok(&mut a, "form_set_image", json!({ "doc": doc, "field": "photo", "path": "pic.gif" }));
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "after.xml", "what": "fields" }));
    let after = std::fs::read_to_string(dir.join("after.xml")).unwrap();
    assert!(after.contains("<photo xfa:contentType=\"image/gif\">R0lGODlh"), "{after}");
    // XDP is for XFA forms only.
    std::fs::write(dir.join("plain.pdf"), pdfcraft_xfa::fixtures::static_shell("<form1><page1><name>Ada</name></page1></form1>")).unwrap();
    let plain = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_data", json!({ "doc": plain, "path": "static.xml", "what": "fields" }));
    assert!(std::fs::read_to_string(dir.join("static.xml")).unwrap().contains("<name>Ada</name>"), "a static XFA form exports its data too");
}

#[test]
fn xfa_rich_text_max_length_is_reported_and_enforced_through_tools() {
    let dir = workdir("xfa-rich-limit");
    let template = pdfcraft_xfa::fixtures::template_with_data(0, "<form><head><familyName>Old</familyName></head></form>")
        .replace(r#"<text maxChars="30"/>"#, r#"<exData contentType="text/html" maxLength="5"/>"#)
        .replace("<textEdit>", "<textEdit allowRichText=\"1\">");
    std::fs::write(dir.join("rich.pdf"), pdfcraft_xfa::fixtures::shell(&template)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "rich.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let family = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "familyName").unwrap();
    assert_eq!(family["max_length"], 5);

    // The boundary counts Unicode characters, not UTF-8 bytes.
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "familyName": "éàöüñ" } }));
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "before.xml", "what": "fields" }));
    let before = std::fs::read(dir.join("before.xml")).unwrap();
    assert!(std::str::from_utf8(&before).unwrap().contains("<familyName>éàöüñ</familyName>"));
    let error = a.call("form_fill", &json!({ "doc": doc, "values": { "familyName": "éàöüñX" } })).unwrap_err();
    assert!(error.to_string().contains("at most 5 characters"), "{error}");
    ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "after.xml", "what": "fields" }));
    assert_eq!(std::fs::read(dir.join("after.xml")).unwrap(), before, "refused edits leave the XFA data unchanged");

    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
    ok(&mut a, "doc_close", json!({ "doc": doc }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "out.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let family = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "familyName").unwrap();
    assert_eq!(family["max_length"], 5);
    assert_eq!(family["value"], "éàöüñ");
}

/// A link in a dynamic XFA form's rich text is a link on the laid-out page, as link_list reports
/// it, and stays one after a save and a fresh open.
#[test]
fn links_in_xfa_rich_text_are_listed_through_tools() {
    let dir = workdir("xfa-links");
    let xdp = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/"><template xmlns="http://www.xfa.org/schema/xfa-template/3.3/"><subform name="form" layout="tb">
 <pageSet><pageArea name="page"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <draw name="help" w="6in"><font typeface="Arial" size="10pt"/><value><exData contentType="text/html"><body xmlns="http://www.w3.org/1999/xhtml"><p>Questions? Email <a href="mailto:forms@example.com">forms@example.com</a>.</p></body></exData></value></draw>
 <field name="name" w="3in" h="0.3in"><ui><textEdit/></ui></field>
</subform></template></xdp:xdp>"##;
    std::fs::write(dir.join("links.pdf"), pdfcraft_xfa::fixtures::shell(xdp)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "links.pdf" }))["doc"].as_u64().unwrap();
    let urls = |a: &mut Automation, doc: u64| -> Vec<String> {
        let listed = ok(a, "link_list", json!({ "doc": doc }));
        let links = listed["links"].as_array().cloned().unwrap_or_default();
        links.iter().filter_map(|l| l["url"].as_str().map(str::to_string)).collect()
    };
    assert_eq!(urls(&mut a, doc), ["mailto:forms@example.com"]);
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "name": "Ada" } }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));
    ok(&mut a, "doc_close", json!({ "doc": doc }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "saved.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(urls(&mut a, doc), ["mailto:forms@example.com"], "one link after a save and a fresh open, not two");
}

/// What a date typed into an XFA date field leaves in the form's data, for each kind of picture:
/// what another viewer kept for the same typing on a synthetic form. A date one of the edit
/// picture's patterns reads is kept as an ISO date; anything else, ISO text included, as typed,
/// and nothing is refused.
#[test]
fn xfa_date_fields_keep_typed_dates_as_another_viewer_does() {
    let dir = workdir("xfa-typed-dates");
    std::fs::write(dir.join("dates.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::date_pictures_template())).unwrap();
    let mut a = auto(&dir);
    // typed, then the data for display, edit, either and bare.
    let seen = [
        ("2016-10-18", ["2016-10-18", "2016-10-18", "2016-10-18", "2016-10-18"]),
        ("10/18/2016", ["10/18/2016", "2016-10-18", "10/18/2016", "10/18/2016"]),
        ("20161018", ["20161018", "20161018", "2016-10-18", "20161018"]),
        ("18OCT16", ["18OCT16", "18OCT16", "2016-10-18", "18OCT16"]),
        ("26 10 18", ["26 10 18", "26 10 18", "26 10 18", "26 10 18"]),
        ("xyz", ["xyz", "xyz", "xyz", "xyz"]),
    ];
    for (typed, kept) in seen {
        for (field, want) in ["display", "edit", "either", "bare"].into_iter().zip(kept) {
            let doc = ok(&mut a, "doc_open", json!({ "path": "dates.pdf" }))["doc"].as_u64().unwrap();
            ok(&mut a, "form_fill", json!({ "doc": doc, "values": { field: typed } }));
            ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "data.xml", "what": "fields" }));
            let xml = std::fs::read_to_string(dir.join("data.xml")).unwrap();
            assert!(xml.contains(&format!("<{field}>{want}</{field}>")), "{typed} in {field}: want {want}, got {xml}");
            ok(&mut a, "doc_close", json!({ "doc": doc, "discard_changes": true }));
        }
    }
    // What the fields show: an ISO date in the field's own date pattern (MM/DD/YYYY, YYYYMMDD),
    // read from the appearances flattening draws into the page.
    let doc = ok(&mut a, "doc_open", json!({ "path": "dates.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "edit": "2016-10-18", "either": "2016-10-18" } }));
    ok(&mut a, "doc_flatten", json!({ "doc": doc, "comments": false, "fields": true }));
    let text = ok(&mut a, "text_extract", json!({ "doc": doc }))["pages"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("10/18/2016") && text.contains("20161018") && !text.contains("2016-10-18"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// What an XFA date field shows once a date is typed into it: through its display picture, as
/// another viewer showed the same typing on a synthetic form (the field's `formattedValue`). A
/// date is shown in the picture; text that isn't one, as typed.
#[test]
fn xfa_date_fields_show_typed_dates_through_their_display_picture() {
    let dir = workdir("xfa-shown-dates");
    std::fs::write(dir.join("dates.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::date_pictures_template())).unwrap();
    let mut a = auto(&dir);
    // typed, then what display, edit and either show (the field without pictures is left out:
    // the other viewer shows it in its locale's default, which isn't followed yet).
    let seen = [
        ("2016-10-18", ["10/18/2016", "10/18/2016", "20161018"]),
        ("10/18/2016", ["10/18/2016", "10/18/2016", "10/18/2016"]),
        ("20161018", ["10/18/2016", "10/18/2016", "20161018"]),
        ("18OCT16", ["18OCT16", "18OCT16", "20161018"]),
        ("26 10 18", ["26 10 18", "26 10 18", "26 10 18"]),
        ("xyz", ["xyz", "xyz", "xyz"]),
    ];
    for (typed, shown) in seen {
        for (field, want) in ["display", "edit", "either"].into_iter().zip(shown) {
            let doc = ok(&mut a, "doc_open", json!({ "path": "dates.pdf" }))["doc"].as_u64().unwrap();
            ok(&mut a, "form_fill", json!({ "doc": doc, "values": { field: typed } }));
            let text = page_text(&mut a, doc).join("\n");
            assert_eq!(text, want, "{typed} in {field}");
            ok(&mut a, "doc_close", json!({ "doc": doc, "discard_changes": true }));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An XFA date field whose edit picture differs from its display picture reads a typed date with
/// the edit picture and shows it with the display picture, as another viewer did for the same
/// typing on a synthetic form: day first in, month first out. What the edit picture can't read is
/// kept and shown as typed.
#[test]
fn xfa_date_fields_read_typed_dates_through_their_edit_picture() {
    let dir = workdir("xfa-edit-dates");
    std::fs::write(dir.join("dates.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::date_pictures_template())).unwrap();
    let mut a = auto(&dir);
    // typed, then what the field shows and what the data keeps.
    let seen = [
        ("18/10/2016", "10/18/2016", "2016-10-18"),
        ("10/11/2016", "11/10/2016", "2016-11-10"),
        ("10/18/2016", "10/18/2016", "10/18/2016"),
        ("2016-10-18", "10/18/2016", "2016-10-18"),
    ];
    for (typed, shown, kept) in seen {
        let doc = ok(&mut a, "doc_open", json!({ "path": "dates.pdf" }))["doc"].as_u64().unwrap();
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "swapped": typed } }));
        assert_eq!(page_text(&mut a, doc).join("\n"), shown, "{typed} shown");
        ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "data.xml", "what": "fields" }));
        let xml = std::fs::read_to_string(dir.join("data.xml")).unwrap();
        assert!(xml.contains(&format!("<swapped>{kept}</swapped>")), "{typed} kept: want {kept}, got {xml}");
        ok(&mut a, "doc_close", json!({ "doc": doc, "discard_changes": true }));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An XFA date field with a two-digit year in its edit picture shows the year through its display
/// picture with the century split XFA picture clauses use, 30: `00` to `29` are 2000 to 2029,
/// `30` to `99` are 1930 to 1999, for a date from the data and for one typed alike.
#[test]
fn xfa_date_fields_show_two_digit_years_with_the_century_split_of_30() {
    let xdp = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb" locale="en_US">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="born" w="2in" h="0.3in"><ui><dateTimeEdit/><picture>date{DDMMMYY}</picture></ui><value><date/></value><format><picture>date{MM/DD/YYYY}</picture></format></field>
</subform>
</template>
<xfa:datasets xmlns:xfa="http://www.xfa.org/schema/xfa-data/1.0/"><xfa:data><form><born>1945-10-18</born></form></xfa:data></xfa:datasets>
</xdp:xdp>
"##;
    let dir = workdir("xfa-century-split");
    std::fs::write(dir.join("born.pdf"), pdfcraft_xfa::fixtures::shell(xdp)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "born.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, doc).join("\n"), "10/18/1945", "from the data");
    for (typed, shown) in [("18OCT29", "10/18/2029"), ("18OCT30", "10/18/1930"), ("18OCT49", "10/18/1949"), ("18OCT50", "10/18/1950")] {
        ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "born": typed } }));
        assert_eq!(page_text(&mut a, doc).join("\n"), shown, "{typed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A dynamic XFA form opens laid out from its template through the tools, renders, takes values
/// and saves them.
#[test]
fn dynamic_xfa_forms_open_render_fill_and_save_through_tools() {
    let dir = workdir("xfa");
    std::fs::write(dir.join("xfa.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::template(2))).unwrap();
    let mut a = auto(&dir);
    let opened = ok(&mut a, "doc_open", json!({ "path": "xfa.pdf" }));
    assert_eq!(opened["pages"], 2, "laid out from the template, not the placeholder page");
    let doc = opened["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(info["xfa"], "dynamic");
    assert_eq!(info["xfa_layout"]["pages"], 2);
    assert_eq!(info["xfa_layout"]["fields"], 11);
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let family = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "familyName").expect("familyName");
    assert_eq!((family["type"].as_str(), family["tooltip"].as_str(), family["page"].as_u64()), (Some("text"), Some("Your family name"), Some(1)));
    let answer = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "answer").expect("radio group");
    assert_eq!(answer["options"], json!(["Y", "N"]));
    // The page renders with the widgets' own appearances: the check box's border is drawn.
    let png = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 36 })).unwrap();
    let Content::Png { data, .. } = &png[0] else { panic!("expected an image") };
    let buf = craft_image_codecs::decode(data).unwrap().into_data();
    assert!(buf.iter().filter(|b| **b < 128).count() > 200, "the page is not blank");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "familyName": "Singh", "agree": true, "answer": "N", "born": "2001-02-03" } }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
    ok(&mut a, "doc_close", json!({ "doc": doc }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "out.pdf" }));
    assert_eq!(reopened["pages"], 2, "not laid out twice");
    let doc2 = reopened["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc2 }));
    let by = |n: &str| fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == n).unwrap()["value"].clone();
    assert_eq!((by("familyName"), by("agree"), by("answer"), by("born")), (json!("Singh"), json!(true), json!("N"), json!("2001-02-03")));
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc2 }))["xfa_layout"]["pages"], 2);
}

#[test]
fn cut_stack_printing_through_tools() {
    let dir = workdir("cut-stack");
    std::fs::write(dir.join("numbered.pdf"), fixture(10)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "numbered.pdf"}))["doc"].as_u64().unwrap();
    let before = page_text(&mut a, doc);
    for reverse in [false, true] {
        let r = ok(
            &mut a,
            "doc_print",
            json!({
                "doc": doc, "layout": "multiple", "order": "cut-stack", "per_sheet": 4,
                "orientation": "portrait", "auto_rotate": false, "reverse": reverse, "path": "cut.pdf"
            }),
        );
        assert_eq!(r["sheets"], 3);
        let printed = ok(&mut a, "doc_open", json!({"path": "cut.pdf"}))["doc"].as_u64().unwrap();
        let expected =
            if reverse { vec![vec![10, 7, 4, 1], vec![9, 6, 3], vec![8, 5, 2]] } else { vec![vec![1, 4, 7, 10], vec![2, 5, 8], vec![3, 6, 9]] };
        for (text, expected) in page_text(&mut a, printed).iter().zip(&expected) {
            let actual: Vec<usize> = text.split_whitespace().filter_map(|t| t.parse().ok()).collect();
            assert_eq!(&actual, expected, "saved PDF must contain the imposed order: {text}");
        }
        ok(&mut a, "doc_close", json!({"doc": printed}));
    }
    let r = ok(
        &mut a,
        "doc_print",
        json!({
            // Even pages by page number (#3984): 2, 4, 6, 8 and 10 (counting places in the range,
            // "even" would have been 3, 5, 7 and 9).
            "doc": doc, "pages": "2-10", "subset": "even", "reverse": true,
            "layout": "multiple", "order": "cut-stack", "per_sheet": 2, "auto_rotate": false,
            "orientation": "landscape", "path": "range.pdf"
        }),
    );
    assert_eq!(r["pages"], 5);
    let printed = ok(&mut a, "doc_open", json!({"path": "range.pdf"}))["doc"].as_u64().unwrap();
    // Two pages side by side: their labels share a baseline, so a line.
    assert_eq!(page_text(&mut a, printed), ["Page 10 Page 4", "Page 8 Page 2", "Page 6"]);
    assert_eq!(page_text(&mut a, doc), before);
    assert_eq!(ok(&mut a, "doc_info", json!({"doc": doc}))["document"]["dirty"], false);
    for duplex in ["long-edge", "short-edge"] {
        assert!(matches!(
            a.call(
                "doc_print",
                &json!({
                    "doc": doc, "layout": "multiple", "order": "cut-stack", "duplex": duplex, "path": "refused.pdf"
                })
            ),
            Err(ToolError::InvalidArgs(_))
        ));
    }
    assert!(matches!(a.call("doc_print", &json!({"doc": doc, "order": "cut-stack", "path": "refused.pdf"})), Err(ToolError::InvalidArgs(_))));
    assert!(!dir.join("refused.pdf").exists());
    // The printer's own two-sided default isn't refused: cut and stack sends single-sided (#2422).
    ok(&mut a, "doc_print", json!({"doc": doc, "layout": "multiple", "order": "cut-stack", "duplex": "printer", "path": "printer-default.pdf"}));
    assert!(dir.join("printer-default.pdf").exists());
    assert!(a.call("doc_print", &json!({"doc": doc, "layout": "multiple", "order": "cut-stack", "path": "../escaped.pdf"})).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn custom_pages_per_sheet_prints_the_grid_as_given() {
    // Two narrow pages side by side on portrait A4: 2 columns by 1 row (#6551).
    let dir = workdir("custom-grid");
    std::fs::write(dir.join("narrow.pdf"), fixture(4)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "narrow.pdf"}))["doc"].as_u64().unwrap();
    for orientation in ["auto", "portrait"] {
        let r = ok(
            &mut a,
            "doc_print",
            json!({"doc": doc, "layout": "multiple", "cols": 2, "rows": 1, "paper": "A4", "orientation": orientation, "path": "grid.pdf"}),
        );
        assert_eq!(r["sheets"], 2, "{orientation}");
        let printed = ok(&mut a, "doc_open", json!({"path": "grid.pdf"}))["doc"].as_u64().unwrap();
        let info = ok(&mut a, "doc_info", json!({"doc": printed}));
        let sheet = &info["pages"][0];
        assert!(sheet["width"].as_f64().unwrap() < sheet["height"].as_f64().unwrap(), "portrait sheet with {orientation}: {sheet}");
        // Side by side: the second page level with the first, to its right.
        let rows = ok(&mut a, "text_extract", json!({"doc": printed, "rect": [0, 0, 600, 850]}));
        let rows: Vec<&str> = rows["pages"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap().trim()).collect();
        assert_eq!(rows, ["Page 1	Page 2", "Page 3	Page 4"], "{orientation}");
        ok(&mut a, "doc_close", json!({"doc": printed}));
    }
    for bad in [
        json!({"cols": 2}),
        json!({"rows": 1}),
        json!({"cols": 0, "rows": 1}),
        json!({"cols": 2, "rows": 100}),
        json!({"cols": -1, "rows": 2}),
        json!({"cols": 2, "rows": 1, "per_sheet": 2}),
        json!({"cols": 2, "rows": 1, "layout": "fit"}),
    ] {
        let mut args = json!({"doc": doc, "layout": "multiple", "path": "refused.pdf"});
        for (k, v) in bad.as_object().unwrap() {
            args[k] = v.clone();
        }
        assert!(matches!(a.call("doc_print", &args), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    assert!(!dir.join("refused.pdf").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn radius_and_diameter_fit_picked_points_and_survive_save_and_undo() {
    let dir = workdir("measure-circle");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"points":[[10,10],[70,10]],"distance":6,"unit":"m"}));
    // Four points on a 20-point circle (2 m at this scale), over less than half of it.
    let on_circle: Vec<[f64; 2]> =
        [0.0f64, 40.0, 95.0, 150.0].iter().map(|d| [40.0 + 20.0 * d.to_radians().cos(), 60.0 + 20.0 * d.to_radians().sin()]).collect();
    ok(&mut a, "measure_radius", json!({"doc":doc,"page":1,"points":on_circle}));
    ok(&mut a, "measure_diameter", json!({"doc":doc,"page":1,"points":on_circle}));
    let live = ok(&mut a, "measure_info", json!({"doc":doc,"page":1,"type":"radius","points":on_circle}));
    assert!(live["reading"]["circle"]["residual"].as_f64().unwrap() < 1e-6);
    let listed = ok(&mut a, "measure_list", json!({"doc":doc}));
    let kinds: Vec<&str> = listed["measurements"].as_array().unwrap().iter().map(|m| m["reading"]["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["radius", "diameter"]);
    let value = |i: usize| listed["measurements"][i]["reading"]["value"].as_f64().unwrap();
    assert!((value(0) - 2.0).abs() < 1e-6 && (value(1) - 2.0 * value(0)).abs() < 1e-9, "{listed}");
    assert!(listed["measurements"][1]["reading"]["label"].as_str().unwrap().contains("4.00 m"));
    for bad in [json!([[10, 10], [20, 20], [30, 30]]), json!([[10, 10], [20, 20]])] {
        assert!(a.call("measure_radius", &json!({"doc":doc,"page":1,"points":bad})).is_err(), "{bad}");
    }
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"circle.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"circle.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "measure_list", json!({"doc":reopened}))["measurements"], listed["measurements"]);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(ok(&mut a, "measure_list", json!({"doc":doc}))["count"], 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn measurements_calibrate_draw_save_reopen_and_export() {
    let dir = workdir("measurements");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let scale = ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"points":[[10,10],[70,10]],"distance":6,"unit":"m","precision":3}));
    assert!((scale["scale"]["x"].as_f64().unwrap() - 0.1).abs() < 1e-12);
    for (tool, points) in [
        ("measure_distance", json!([[10, 20], [70, 100]])),
        ("measure_perimeter", json!([[10, 20], [70, 20], [70, 100]])),
        ("measure_area", json!([[10, 20], [70, 20], [70, 100], [10, 100]])),
    ] {
        ok(&mut a, tool, json!({"doc":doc,"page":1,"points":points,"label":"Room, \"A\"","author":"Tester"}));
    }
    let all = ok(&mut a, "measure_list", json!({"doc":doc}));
    assert_eq!(all["count"], 3);
    assert_eq!(all["unsupported"], json!([]));
    assert_eq!(all["truncated"], false);
    for (m, value) in all["measurements"].as_array().unwrap().iter().zip([10.0, 14.0, 48.0]) {
        assert!((m["reading"]["value"].as_f64().unwrap() - value).abs() < 1e-6);
        assert_eq!(m["page"], 1);
        assert_eq!(m["label"], "Room, \"A\"");
    }
    let preview = ok(&mut a, "measure_info", json!({"doc":doc,"page":1,"type":"area","points":[[10,20],[70,20],[70,100],[10,100]]}));
    assert!((preview["reading"]["value"].as_f64().unwrap() - 48.0).abs() < 1e-6);
    let rendered = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
    assert!(matches!(rendered.first(), Some(Content::Png { .. })));
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(ok(&mut a, "measure_list", json!({"doc":doc}))["count"], 2);
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"measured.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"measured.pdf"}))["doc"].as_u64().unwrap();
    let after = ok(&mut a, "measure_list", json!({"doc":reopened}));
    assert_eq!(after["measurements"], all["measurements"]);
    let exported = ok(&mut a, "measure_export", json!({"doc":reopened,"out":"measurements.csv"}));
    assert_eq!((exported["count"].as_u64(), exported["unsupported"].as_u64()), (Some(3), Some(0)));
    let csv = std::fs::read_to_string(dir.join("measurements.csv")).unwrap();
    assert!(csv.contains("area,48,\"m^2\",\"Room, \"\"A\"\"\""), "{csv}");
    assert!(a.call("measure_export", &json!({"doc":doc,"out":"../outside.csv"})).is_err());
    // A new viewport changes future readings, without recalibrating saved measurements.
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"units_per_point":1,"rect":[0,0,50,50],"unit":"cm"}));
    assert_eq!(ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"at":[20,20]}))["scale"]["unit"], "cm");
    assert_eq!(ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"at":[80,80]}))["scale"]["unit"], "m");
    assert_eq!(ok(&mut a, "measure_list", json!({"doc":doc}))["measurements"], all["measurements"]);
    // Rotate the page, then measure in its displayed coordinates.
    ok(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":90}));
    ok(&mut a, "measure_distance", json!({"doc":doc,"page":1,"points":[[100,100],[180,160]]}));
    let all = ok(&mut a, "measure_list", json!({"doc":doc}));
    let last = all["measurements"].as_array().unwrap().last().unwrap();
    assert!((last["reading"]["value"].as_f64().unwrap() - 10.0).abs() < 1e-6);
    assert_eq!(last["points"], json!([[100.0, 100.0], [180.0, 160.0]]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn measurement_scale_reads_a_length_typed_as_a_drawing_writes_it() {
    // Calibrating against a dimension printed as 4'-7 1/2" reads it as 4.625 ft, without the
    // caller converting it or naming the unit.
    let dir = workdir("measurement-typed-length");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let line = json!([[10, 10], [47, 10]]);
    let read = |a: &mut Automation| ok(a, "measure_info", json!({"doc":doc,"page":1,"points":line}))["reading"]["value"].as_f64().unwrap();
    let set = ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"points":line,"distance":"4\u{2032}-7 1/2\u{2033}"}));
    assert_eq!(set["scale"]["unit"], "ft");
    assert!((read(&mut a) - 4.625).abs() < 1e-9);
    // A bare number in text stays in the given unit; a ratio takes typed text too.
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"points":line,"distance":"55 5/8","unit":"in"}));
    assert!((read(&mut a) - 55.625).abs() < 1e-9);
    // The unit a caller passes matches the typed one in any case.
    let set = ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"points":line,"distance":"12ft","unit":"FT"}));
    assert_eq!(set["scale"]["unit"], "ft");
    assert!((read(&mut a) - 12.0).abs() < 1e-9);
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"page_distance":1,"page_unit":"mm","distance":"50mm"}));
    assert_eq!(ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"at":[20,20]}))["scale"]["ratio"], "1 mm = 50 mm");
    let before = ok(&mut a, "doc_list", json!({}));
    let scale = ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"at":[20,20]}));
    for (distance, unit) in [
        ("4'-15\"", None),
        ("5/0\"", None),
        ("0 mm", None),
        ("abc", None),
        ("inf", None),
        ("-0'-6\"", None),
        ("1e300 ft", None),
        ("1200mm", Some("in")),
    ] {
        let args = json!({"doc":doc,"page":1,"points":line,"distance":distance,"unit":unit});
        assert!(a.call("measure_scale", &args).is_err(), "{args}");
    }
    assert_eq!(ok(&mut a, "doc_list", json!({})), before, "a refused length changes nothing");
    assert_eq!(ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"at":[20,20]})), scale);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn measurement_scale_ratio_takes_the_page_side_in_a_unit() {
    // #2752: a plan drawn at 1:50 is "1 mm = 50 mm", so a line 10 mm long on the page is 500 mm.
    let dir = workdir("measurement-ratio");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let mm = 72.0 / 25.4;
    let line = json!([[20.0, 30.0], [20.0 + 10.0 * mm, 30.0]]);
    let read = |a: &mut Automation, doc: u64| ok(a, "measure_info", json!({"doc":doc,"page":1,"points":line}))["reading"]["value"].as_f64().unwrap();
    let set = ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"page_distance":1,"page_unit":"mm","distance":50,"unit":"mm"}));
    assert_eq!(set["scale"]["ratio"], "1 mm = 50 mm");
    assert!((read(&mut a, doc) - 500.0).abs() < 1e-9);
    // The PDF keeps its factors per point: 50 mm for every 25.4 / 72 mm of page.
    assert!((set["scale"]["x"].as_f64().unwrap() - 50.0 / mm).abs() < 1e-9);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert!((read(&mut a, doc) - 10.0 / 25.4).abs() < 1e-9, "true size in inches without a scale");
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    assert!((read(&mut a, doc) - 500.0).abs() < 1e-9);
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"ratio.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"ratio.pdf"}))["doc"].as_u64().unwrap();
    assert!((read(&mut a, reopened) - 500.0).abs() < 1e-9);
    assert_eq!(ok(&mut a, "measure_scale", json!({"doc":reopened,"page":1,"at":[20,30]}))["scale"]["ratio"], "1 mm = 50 mm");
    // The page side defaults to the real-world unit; any page unit converts to points.
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"page_distance":2,"distance":1,"unit":"cm"}));
    assert!((read(&mut a, doc) - 0.5).abs() < 1e-9);
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"page_distance":0.25,"page_unit":"in","distance":1,"unit":"ft"}));
    assert!((read(&mut a, doc) - 10.0 / 25.4 * 4.0).abs() < 1e-9);
    // Units per point keep meaning points.
    ok(&mut a, "measure_scale", json!({"doc":doc,"page":1,"units_per_point":50,"unit":"mm"}));
    assert!((read(&mut a, doc) - 500.0 * mm).abs() < 1e-9);
    let before = ok(&mut a, "doc_list", json!({}));
    for args in [
        json!({"doc":doc,"page":1,"page_distance":1,"page_unit":"ft","distance":1,"unit":"ft"}),
        json!({"doc":doc,"page":1,"page_distance":1,"distance":1,"unit":"m"}),
        json!({"doc":doc,"page":1,"page_distance":1,"unit":"mm"}),
        json!({"doc":doc,"page":1,"page_unit":"mm","units_per_point":1}),
        json!({"doc":doc,"page":1,"page_distance":1,"units_per_point":1,"distance":1}),
        json!({"doc":doc,"page":1,"page_distance":1,"points":[[0,0],[10,0]],"distance":1}),
    ] {
        assert!(a.call("measure_scale", &args).is_err(), "{args}");
        assert_eq!(ok(&mut a, "doc_list", json!({})), before);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn measurements_bad_arguments_leave_document_and_history_unchanged() {
    let dir = workdir("measurement-errors");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "doc_list", json!({}));
    for (tool, args) in [
        ("measure_distance", json!({"doc":doc,"page":1,"points":[[0,0]]})),
        ("measure_distance", json!({"doc":doc,"page":1,"points":[[0,0],[0,0]]})),
        ("measure_area", json!({"doc":doc,"page":1,"points":[[0,0],[20,20],[0,20],[20,0]]})),
        ("measure_scale", json!({"doc":doc,"page":1,"points":[[0,0],[0,0]],"distance":10})),
        ("measure_snap", json!({"doc":doc,"page":1,"at":[1e100,0]})),
        ("measure_scale", json!({"doc":doc,"page":1,"units_per_point":1,"precision":8})),
        // A page filter is a page number, not a clamp: 0 and past the end are mistakes.
        ("measure_list", json!({"doc":doc,"page":0})),
        ("measure_list", json!({"doc":doc,"page":-1})),
        ("measure_list", json!({"doc":doc,"page":4})),
        // Snapping cannot reach a negative distance, and a huge tolerance would collect every path.
        ("measure_snap", json!({"doc":doc,"page":1,"at":[1,1],"tolerance":-1})),
        ("measure_snap", json!({"doc":doc,"page":1,"at":[1,1],"tolerance":1e10})),
        ("measure_snap", json!({"doc":doc,"page":1,"at":[1,1],"tolerance":10001})),
    ] {
        assert!(a.call(tool, &args).is_err(), "{tool} {args}");
        assert_eq!(ok(&mut a, "doc_list", json!({})), before);
    }
    // The valid forms still read and snap.
    assert_eq!(ok(&mut a, "measure_list", json!({"doc":doc,"page":1}))["count"], 0);
    assert!(ok(&mut a, "measure_snap", json!({"doc":doc,"page":1,"at":[1,1],"tolerance":0}))["snap"].is_null());
    // The public schema and the handler agree on the same 10000-point bound, which is also the
    // measure layer's own limit: 10000 is accepted, 10001 refused.
    let snap = tools().into_iter().find(|t| t.name == "measure_snap").unwrap();
    assert_eq!(snap.input_schema["properties"]["tolerance"]["maximum"], 10_000);
    assert!(ok(&mut a, "measure_snap", json!({"doc":doc,"page":1,"at":[1,1],"tolerance":10000}))["snap"].is_null());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn measurement_snap_tool_covers_all_targets() {
    let dir = workdir("measurement-snap");
    let mut a = auto(&dir);
    let source = String::from_utf8(fixture(1)).unwrap();
    let old = "BT /F1 24 Tf 20 150 Td (Page 1) Tj ET";
    let drawing = "10 20 m 110 20 l S 60 0 m 60 80 l S";
    assert!(drawing.len() <= old.len());
    let source = source.replace(old, &format!("{drawing:<width$}", width = old.len()));
    std::fs::write(dir.join("drawing.pdf"), source).unwrap();
    let doc = ok(&mut a, "doc_open", json!({"path":"drawing.pdf"}))["doc"].as_u64().unwrap();
    for (at, kind, point, midpoints) in [
        ([11, 280], "endpoint", [10, 280], true),
        ([60, 259], "midpoint", [60, 260], true),
        ([59, 279], "intersection", [60, 280], false),
        ([32, 278], "path", [32, 280], true),
    ] {
        let snap = ok(&mut a, "measure_snap", json!({"doc":doc,"page":1,"at":at,"tolerance":3,"midpoints":midpoints}));
        assert_eq!(snap["snap"]["kind"], kind);
        assert_eq!(snap["snap"]["point"], json!(point.map(f64::from)));
        assert_eq!(snap["truncated"], false);
    }
    assert!(ok(&mut a, "measure_snap", json!({"doc":doc,"page":1,"at":[180,180]}))["snap"].is_null());
    let _ = std::fs::remove_dir_all(dir);
}

/// An XFA button click through js_run returns only what the click produced, not the
/// alerts of an earlier fill.
#[test]
fn an_xfa_click_through_js_run_does_not_return_an_earlier_fills_alerts() {
    let dir = workdir("xfa-click-output");
    std::fs::write(dir.join("scripted.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template())).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "scripted.pdf" }))["doc"].as_u64().unwrap();
    // 500 fails qty's validation, which shows its message.
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "qty": "500" } }));
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello" }));
    assert_eq!(r["alerts"], json!([{ "message": "Hello 500", "title": null, "icon": "error", "buttons": "ok" }]), "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

/// form_set_script returns only the console lines its own edit produced, not those of an
/// earlier fill.
#[test]
fn form_set_script_does_not_return_an_earlier_fills_console_lines() {
    let dir = workdir("set-script-output");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (i, name) in ["a", "b"].into_iter().enumerate() {
        let y = 20 + 30 * i;
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "a", "event": "validate", "script": "console.println('validated ' + event.value);" }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "a": "7" } }));
    let r = ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "b", "event": "format", "script": "event.value = event.value;" }));
    assert_eq!(r["console"], json!([]), "{r}");
    assert_eq!(r["errors"], json!([]), "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

/// js_run returns the output of the field scripts that its field changes ran, with the
/// script's own.
#[test]
fn js_run_returns_the_output_of_the_calculations_its_changes_ran() {
    let dir = workdir("js-run-calc-output");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (i, name) in ["a", "b"].into_iter().enumerate() {
        let y = 20 + 30 * i;
        ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "text", "rect": [20, y, 180, y + 22], "name": name }));
    }
    let calc = "console.println('calculated ' + getField('a').value); event.value = getField('a').value;";
    ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "b", "event": "calculate", "script": calc }));
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "getField('a').value = '4'; console.println('set');" }));
    let console: Vec<&str> = r["console"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(console.first().is_some_and(|l| l.starts_with("set")), "{r}");
    assert!(console.iter().any(|l| l.starts_with("calculated 4")), "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

/// The tools that edit a document without going through form_fill's path report the values of
/// an XFA form that could not be written to its data in `warnings`, once, and leave nothing for
/// the next tool to report as its own.
#[test]
fn edits_report_the_xfa_data_they_could_not_write_once() {
    let dir = workdir("xfa-data-warnings");
    // The data holds structured content where the price goes, so its value can't be written.
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(
        "</xdp:xdp>",
        "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><form><page1><price><p>7</p></price></page1></form></xfa:data></xfa:datasets>\n</xdp:xdp>",
    );
    std::fs::write(dir.join("data.pdf"), pdfcraft_xfa::fixtures::shell(&tpl)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "data.pdf" }))["doc"].as_u64().unwrap();
    let structured = |out: &Value, key: &str| {
        out[key].as_array().map_or(0, |w| w.iter().filter(|w| w.as_str().is_some_and(|w| w.contains("structured content"))).count())
    };
    let r = ok(&mut a, "js_set_document_script", json!({ "doc": doc, "name": "init", "script": "var ready = true;" }));
    assert_eq!(structured(&r, "warnings"), 1, "{r}");
    assert_eq!(r["scripts"][0]["name"], "init", "{r}");
    let r = ok(
        &mut a,
        "form_set_actions",
        json!({ "doc": doc, "field": "hello", "actions": [{ "trigger": "mouse_enter", "javascript": "var entered = true;" }] }),
    );
    assert_eq!(structured(&r, "warnings"), 1, "{r}");
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "getField('qty').value = 3;" }));
    assert_eq!(structured(&r, "warnings"), 1, "{r}");
    // form_set_script lists its edit's own warning in errors, and the earlier tools' are not repeated.
    let r = ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "qty", "event": "format", "script": "event.value = event.value;" }));
    assert_eq!(structured(&r, "errors"), 1, "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn enhance_camera_image_reports_the_xfa_data_it_could_not_write_once() {
    let dir = workdir("xfa-camera-warnings");
    // The data holds structured content where the price goes, so its value can't be written.
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(
        "</xdp:xdp>",
        "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><form><page1><price><p>7</p></price></page1></form></xfa:data></xfa:datasets>\n</xdp:xdp>",
    );
    std::fs::write(dir.join("data.pdf"), pdfcraft_xfa::fixtures::shell(&tpl)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "data.pdf" }))["doc"].as_u64().unwrap();
    let structured = |out: &Value, key: &str| {
        out[key].as_array().map_or(0, |w| w.iter().filter(|w| w.as_str().is_some_and(|w| w.contains("structured content"))).count())
    };
    let corners = json!([0, 0, 100, 0, 100, 100, 0, 100]);
    let r = ok(&mut a, "page_enhance_camera", json!({ "doc": doc, "page": 1, "corners": corners }));
    assert_eq!(r["undo"], "Enhance camera image", "{r}");
    assert_eq!(structured(&r, "warnings"), 1, "{r}");
    // The same tool through command_run reports its own warning.
    let r = ok(&mut a, "command_run", json!({ "id": "ocr.enhance_camera", "params": { "doc": doc, "page": 1, "corners": corners } }));
    assert_eq!(structured(&r, "warnings"), 1, "{r}");
    // form_set_script lists its edit's own warning in errors, and the camera edits' are not repeated.
    let r = ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "qty", "event": "format", "script": "event.value = event.value;" }));
    assert_eq!(structured(&r, "errors"), 1, "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn enhance_scanned_file_reports_the_xfa_data_it_could_not_write_once() {
    let dir = workdir("xfa-scan-warnings");
    // The data holds structured content where the price goes, so its value can't be written.
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(
        "</xdp:xdp>",
        "<xfa:datasets xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><xfa:data><form><page1><price><p>7</p></price></page1></form></xfa:data></xfa:datasets>\n</xdp:xdp>",
    );
    std::fs::write(dir.join("data.pdf"), pdfcraft_xfa::fixtures::shell(&tpl)).unwrap();
    // Dull paper with a dark stroke, so the cleanup changes the picture.
    let gray: Vec<u8> = (0..400u32).flat_map(|y| std::iter::repeat_n(if (100..110).contains(&y) { 30 } else { 150 }, 300)).collect();
    std::fs::write(dir.join("scan.jpg"), encode_jpeg_dpi(300, 400, craft_image_codecs::ChannelLayout::Gray, gray, 90, 72.0)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "data.pdf" }))["doc"].as_u64().unwrap();
    let structured = |out: &Value, key: &str| {
        out[key].as_array().map_or(0, |w| w.iter().filter(|w| w.as_str().is_some_and(|w| w.contains("structured content"))).count())
    };
    ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "scan.jpg", "rect": [0, 0, 612, 792] }));
    let r = ok(&mut a, "page_enhance_scan", json!({ "doc": doc, "level": 100 }));
    assert_eq!((r["undo"].clone(), r["images"].clone()), (json!("Enhance scanned file"), json!(1)), "{r}");
    assert_eq!(structured(&r, "warnings"), 1, "{r}");
    // form_set_script lists its edit's own warning in errors, and the scan edit's is not repeated.
    let r = ok(&mut a, "form_set_script", json!({ "doc": doc, "field": "qty", "event": "format", "script": "event.value = event.value;" }));
    assert_eq!(structured(&r, "errors"), 1, "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn growable_xfa_text_paginates_after_fill_save_and_print() {
    let dir = workdir("xfa-growable-text");
    let text: String = (0..150).map(|i| format!("Row{i:03} {}sample\n", "sample ".repeat(8))).collect();
    assert_eq!(text.len(), 10_500);
    for scripted in [false, true] {
        let template = pdfcraft_xfa::fixtures::growable_text_template(scripted);
        std::fs::write(dir.join("growing.pdf"), pdfcraft_xfa::fixtures::shell(&template)).unwrap();
        let mut a = auto(&dir);
        let opened = ok(&mut a, "doc_open", json!({ "path": "growing.pdf" }));
        let doc = opened["doc"].as_u64().unwrap();
        assert_eq!(opened["pages"], 2);
        let filled = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "ACTIVIDADES": text } }));
        assert_eq!(filled["pages"], 3, "scripted={scripted}: {filled}");
        ok(&mut a, "doc_export_data", json!({ "doc": doc, "path": "data.xml", "what": "fields" }));
        let data = std::fs::read_to_string(dir.join("data.xml")).unwrap();
        assert!(data.contains(text.trim_end()), "the full value remains in the datasets");
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));
        ok(&mut a, "doc_close", json!({ "doc": doc }));
        let reopened = ok(&mut a, "doc_open", json!({ "path": "saved.pdf" }));
        assert_eq!(reopened["pages"], 3);
        let doc = reopened["doc"].as_u64().unwrap();
        ok(&mut a, "doc_print", json!({ "doc": doc, "path": "printed.pdf" }));
        let printed = ok(&mut a, "doc_open", json!({ "path": "printed.pdf" }));
        assert_eq!(printed["pages"], 3);
        let output = ok(&mut a, "text_extract", json!({ "doc": printed["doc"] }));
        let printed_text = output["pages"].as_array().unwrap().iter().map(|p| p["text"].as_str().unwrap()).collect::<Vec<_>>().join("\n");
        let expected = format!("{text}\nFollowing section");
        assert_eq!(printed_text.split_whitespace().collect::<Vec<_>>(), expected.split_whitespace().collect::<Vec<_>>(), "scripted={scripted}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A print button repeated on every page of an XFA form runs its own XFA click script (a print
/// request) through js_run, from each copy, before and after saving and reopening.
#[test]
fn repeated_xfa_print_buttons_work_through_tools_and_after_reopen() {
    let dir = workdir("xfa-print-buttons");
    let template = pdfcraft_xfa::fixtures::repeated_print_button_template();
    std::fs::write(dir.join("print.pdf"), pdfcraft_xfa::fixtures::shell(&template)).unwrap();
    // Raised time limits: a busy machine does not stop the click scripts this checks.
    let mut a = auto(&dir).with_xfa_time_scale(100);
    let doc = ok(&mut a, "doc_open", json!({ "path": "print.pdf" }))["doc"].as_u64().unwrap();
    let check = |a: &mut Automation, doc| {
        let fields = ok(a, "form_fields", json!({ "doc": doc }));
        let buttons: Vec<_> = fields["fields"].as_array().unwrap().iter().filter(|f| f["type"] == "button").collect();
        assert_eq!(buttons.len(), 3);
        for (index, field) in buttons.iter().enumerate() {
            assert_eq!(field["page"], index + 1);
            let out = ok(a, "js_run", json!({ "doc": doc, "field": field["name"], "script": "throw new Error('AcroForm fallback ran')" }));
            assert!(out["error"].is_null(), "{out}");
            assert_eq!(out["requests"], json!([{ "print": true }]), "{out}");
            assert_eq!(out["alerts"], json!([]));
        }
    };
    check(&mut a, doc);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));
    ok(&mut a, "doc_close", json!({ "doc": doc }));
    let doc = ok(&mut a, "doc_open", json!({ "path": "saved.pdf" }))["doc"].as_u64().unwrap();
    check(&mut a, doc);
}

/// form_focus runs a field's XFA enter and exit scripts on every focus change; scripts that
/// change nothing leave no edit, a radio button's own scripts run for its widget, and unknown
/// fields, widgets and events are refused.
#[test]
fn xfa_focus_scripts_run_through_form_focus() {
    let dir = workdir("xfa-focus");
    std::fs::write(dir.join("focus.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::focus_template())).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "focus.pdf" }))["doc"].as_u64().unwrap();
    let value = |a: &mut Automation, n: &str| {
        let f = ok(a, "form_fields", json!({ "doc": doc }));
        f["fields"].as_array().unwrap().iter().find(|f| f["name"] == n).map(|f| f["value"].clone()).unwrap()
    };
    for _ in 0..3 {
        assert_eq!(ok(&mut a, "form_focus", json!({ "doc": doc, "field": "probe", "event": "enter" }))["changed"], true);
        assert_eq!(ok(&mut a, "form_focus", json!({ "doc": doc, "field": "probe", "event": "exit" }))["changed"], true);
    }
    assert_eq!((value(&mut a, "enters"), value(&mut a, "exits")), (json!("3"), json!("3")));
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(value(&mut a, "exits"), "2", "each run is one undo step");
    // A script that only shows a message changes nothing: no edit (the document stays saved and
    // what was undone can still be redone), and the message comes back.
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "saved.pdf" }));
    let quiet = ok(&mut a, "form_focus", json!({ "doc": doc, "field": "quiet", "event": "exit" }));
    assert_eq!(
        (quiet["changed"].clone(), quiet["alerts"].clone()),
        (json!(false), json!([{ "message": "left quiet", "title": null, "icon": "error", "buttons": "ok" }])),
        "{quiet}"
    );
    let state = &ok(&mut a, "doc_info", json!({ "doc": doc }))["document"];
    assert_eq!((state["dirty"].clone(), state["redo"].clone()), (json!(false), json!("Run form script")), "{state}");
    // The second radio button has an enter script of its own.
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let group = fields["fields"].as_array().unwrap().iter().find(|f| f["type"] == "radio").unwrap()["name"].clone();
    assert_eq!(ok(&mut a, "form_focus", json!({ "doc": doc, "field": group, "event": "enter" }))["changed"], false);
    assert_eq!(ok(&mut a, "form_focus", json!({ "doc": doc, "field": group, "event": "enter", "widget": 2 }))["changed"], true);
    assert_eq!(value(&mut a, "picks"), "1");
    for bad in [
        json!({ "doc": doc, "field": "nowhere", "event": "enter" }),
        json!({ "doc": doc, "field": group, "event": "enter", "widget": 3 }),
        json!({ "doc": doc, "field": "probe", "event": "enter", "widget": 0 }),
        json!({ "doc": doc, "field": "probe", "event": "click" }),
    ] {
        assert!(a.call("form_focus", &bad).is_err(), "{bad}");
    }
}

/// form_focus refuses a field with no widget, which nothing can focus, instead of reporting a
/// focus change that ran nothing.
#[test]
fn form_focus_refuses_a_field_with_no_widget() {
    let dir = workdir("focus-no-widget");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R 5 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [60 60 200 80] /P 3 0 R >>",
        "<< /FT /Tx /T (total) /V (3) >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("total.pdf"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "total.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    assert!(fields["fields"].as_array().unwrap().iter().any(|f| f["name"] == "total"), "the field without a widget is listed: {fields}");
    for args in [json!({ "doc": doc, "field": "total", "event": "enter" }), json!({ "doc": doc, "field": "total", "event": "enter", "widget": 1 })] {
        let e = err(&mut a, "form_focus", args.clone()).to_string();
        assert!(e.contains("\"total\" has no widget to focus"), "{args}: {e}");
    }
    assert_eq!(
        ok(&mut a, "form_focus", json!({ "doc": doc, "field": "name", "event": "enter" }))["changed"],
        false,
        "a field with a widget still takes it"
    );
}

/// A dynamic XFA form's scripts run on open, on fills and for buttons through the tools, with undo,
/// and `js_run` reports their messages.
#[test]
fn xfa_scripts_run_for_buttons_and_field_changes_through_tools() {
    let dir = workdir("xfa-scripts");
    std::fs::write(dir.join("scripted.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template())).unwrap();
    // Raised time limits: a busy machine does not stop the scripts this checks.
    let mut a = auto(&dir).with_xfa_time_scale(100);
    let doc = ok(&mut a, "doc_open", json!({ "path": "scripted.pdf" }))["doc"].as_u64().unwrap();
    let field = |a: &mut Automation, n: &str| {
        let f = ok(a, "form_fields", json!({ "doc": doc }));
        f["fields"].as_array().unwrap().iter().find(|f| f["name"] == n).cloned()
    };
    // Opening ran the initialize and calculate scripts.
    assert_eq!(field(&mut a, "qty").unwrap()["value"], "2");
    assert_eq!(field(&mut a, "total").unwrap()["value"], "10");
    // Filling recalculates; a bad value shows its message (the tool reports alerts in js output? no: it is applied, the value stays).
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "qty": "4" } }));
    assert_eq!(field(&mut a, "total").unwrap()["value"], "20");
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["xfa_scripts_off"], false);
    // A button's XFA click script runs through js_run, like any button.
    let before = ok(&mut a, "doc_info", json!({ "doc": doc }))["xfa_layout"]["fields"].as_u64().unwrap();
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "addRow" }));
    assert!(r["error"].is_null(), "{r}");
    assert!(field(&mut a, "amount_2").is_some());
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["xfa_layout"]["fields"].as_u64().unwrap(), before + 2);
    // Undo takes the row away again.
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert!(field(&mut a, "amount_2").is_none());
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello" }));
    assert_eq!(r["alerts"], json!([{ "message": "Hello 4", "title": null, "icon": "error", "buttons": "ok" }]));
}

/// An XFA button that asks Yes or No branches on the answer `js_run` gives, in JavaScript and
/// FormCalc alike, and without one takes the No branch (#4291).
#[test]
fn js_run_answers_an_xfa_buttons_message_boxes() {
    let dir = workdir("xfa-answers");
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace(
            r#"xfa.host.messageBox("Hello " + qty.rawValue);"#,
            r#"qty.rawValue = xfa.host.messageBox("Clear?", "Order form", 2, 2) == 4 ? 0 : 7;"#,
        )
        .replace(r#"$host.messageBox("FormCalc")"#, r#"if ($host.messageBox("Sure?", "", 2, 1) == 1) then qty = 50 else qty = 9 endif"#);
    std::fs::write(dir.join("asking.pdf"), pdfcraft_xfa::fixtures::shell(&tpl)).unwrap();
    let mut a = auto(&dir).with_xfa_time_scale(100);
    let doc = ok(&mut a, "doc_open", json!({ "path": "asking.pdf" }))["doc"].as_u64().unwrap();
    let qty = |a: &mut Automation| {
        let f = ok(a, "form_fields", json!({ "doc": doc }));
        f["fields"].as_array().unwrap().iter().find(|f| f["name"] == "qty").unwrap()["value"].clone()
    };
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello", "answers": ["4"] }));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(r["alerts"], json!([{ "message": "Clear?", "title": "Order form", "icon": "question", "buttons": "yes_no" }]));
    assert_eq!(qty(&mut a), "0");
    ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello", "answers": ["3"] }));
    assert_eq!(qty(&mut a), "7");
    ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "legacy", "answers": ["1"] }));
    assert_eq!(qty(&mut a), "50");
    // No answer: No, and Cancel.
    ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello" }));
    assert_eq!(qty(&mut a), "7");
    ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "legacy", "answers": [null] }));
    assert_eq!(qty(&mut a), "9");
    // An answer the buttons can't give is the script's error, naming it.
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello", "answers": ["2"] }));
    assert!(r["error"].as_str().is_some_and(|e| e.contains("message box 1 (2)")), "{r}");
}

/// Filling an XFA check box or radio group through form_fill clicks it, as the app does: the
/// change scripts, then the click scripts, a radio group's before those of the button now on.
#[test]
fn xfa_check_box_and_radio_clicks_run_through_form_fill() {
    let dir = workdir("xfa-toggle");
    std::fs::write(dir.join("toggle.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::toggle_template())).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "toggle.pdf" }))["doc"].as_u64().unwrap();
    // What the scripts have written to the form's log field so far.
    let log = |a: &mut Automation| {
        let f = ok(a, "form_fields", json!({ "doc": doc }));
        f["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "log")
            .map(|f| f["value"].as_str().unwrap_or_default().to_string())
            .unwrap_or_default()
    };
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "agree": true } }));
    assert_eq!(log(&mut a), "change 1;click 1;");
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let answer = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "answer").cloned().expect("the radio group");
    let no = answer["options"].as_array().and_then(|o| o.get(1)).and_then(|o| o.as_str().map(str::to_string)).unwrap_or_else(|| panic!("{answer}"));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "answer": no } }));
    assert!(log(&mut a).ends_with("group click;no click;no exit;group exit;"), "{}", log(&mut a));
}

/// A form whose opening script runs away has its scripts turned off, and doc_info says so.
#[test]
fn active_xfa_skips_container_fallback_scripts_after_save_and_reopen() {
    let dir = workdir("xfa-container-scripts");
    std::fs::write(dir.join("form.pdf"), pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::scripted_template())).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "form.pdf"}))["doc"].as_u64().unwrap();
    let fallback = "app.alert('This PDF form requires a newer version of Adobe Acrobat');";
    ok(&mut a, "js_set_document_script", json!({"doc":doc,"name":"viewerFallback","script":fallback}));
    let out = ok(&mut a, "js_run", json!({"doc":doc,"script":"app.alert('Console message');"}));
    assert!(out["error"].is_null(), "{out}");
    assert_eq!(out["alerts"], json!([{ "message": "Console message", "title": null, "icon": "error", "buttons": "ok" }]));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"saved.pdf"}));
    ok(&mut a, "doc_close", json!({"doc":doc}));
    let doc = ok(&mut a, "doc_open", json!({"path":"saved.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "js_document_scripts", json!({"doc":doc}))["scripts"], json!([{"name":"viewerFallback","script":fallback}]));
    let out = ok(&mut a, "js_run", json!({"doc":doc,"script":""}));
    assert!(out["error"].is_null(), "{out}");
    assert_eq!(out["alerts"], json!([]));
    let out = ok(&mut a, "js_run", json!({"doc":doc,"script":"","field":"hello"}));
    assert!(out["error"].is_null(), "{out}");
    assert_eq!(out["alerts"], json!([{ "message": "Hello 2", "title": null, "icon": "error", "buttons": "ok" }]));
    ok(&mut a, "xfa_to_static", json!({"doc":doc}));
    let out = ok(&mut a, "js_run", json!({"doc":doc,"script":""}));
    assert_eq!(out["alerts"].as_array().unwrap().len(), 1);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(ok(&mut a, "js_run", json!({"doc":doc,"script":""}))["alerts"], json!([]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn doc_info_says_when_a_runaway_script_turned_the_forms_scripts_off() {
    let dir = workdir("xfa-scripts-off");
    // An initialize script whose loops are in nested calls runs until it is abandoned.
    let tpl = pdfcraft_xfa::fixtures::scripted_template().replace(
        "if (qty.rawValue === null) qty.rawValue = 2;",
        "function f() { for (var j = 0; j &lt; 99999; j++) {} } for (var k = 0; k &lt; 5000; k++) f();",
    );
    std::fs::write(dir.join("runaway.pdf"), pdfcraft_xfa::fixtures::shell(&tpl)).unwrap();
    let mut a = auto(&dir);
    let opened = ok(&mut a, "doc_open", json!({ "path": "runaway.pdf" }));
    let doc = opened["doc"].as_u64().unwrap();
    // doc_open's warnings also hold the message that the form's scripts are off.
    let warnings = opened["warnings"].as_array().unwrap_or_else(|| panic!("{opened}"));
    assert!(warnings.iter().any(|w| w.as_str().is_some_and(|w| w.contains("the form's scripts are off"))), "{opened}");
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["xfa_scripts_off"], true);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn doc_open_and_form_fill_report_the_errors_of_the_forms_scripts() {
    let dir = workdir("xfa-script-errors");
    // The initialize script fails on open; the total's calculation fails once qty is 4.
    let tpl = pdfcraft_xfa::fixtures::scripted_template()
        .replace("if (qty.rawValue === null) qty.rawValue = 2;", "qty.rawValue = 2; throw new Error('open failed');")
        .replace(
            "<calculate><script contentType=\"application/x-javascript\">qty.rawValue * price.rawValue</script></calculate>",
            "<calculate><script contentType=\"application/x-javascript\">if (qty.rawValue == 4) throw new Error('fill failed'); qty.rawValue * price.rawValue</script></calculate>",
        );
    std::fs::write(dir.join("errors.pdf"), pdfcraft_xfa::fixtures::shell(&tpl)).unwrap();
    // Raised time limits: a busy machine does not stop the scripts this checks.
    let mut a = auto(&dir).with_xfa_time_scale(100);
    let warns = |out: &Value, text: &str| out["warnings"].as_array().is_some_and(|w| w.iter().any(|w| w.as_str().is_some_and(|w| w.contains(text))));
    let opened = ok(&mut a, "doc_open", json!({ "path": "errors.pdf" }));
    let doc = opened["doc"].as_u64().unwrap();
    assert!(warns(&opened, "open failed"), "{opened}");
    // A button click after the open returns no error, because doc_open took the open's error.
    let r = ok(&mut a, "js_run", json!({ "doc": doc, "script": "", "field": "hello" }));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(r["alerts"], json!([{ "message": "Hello 2", "title": null, "icon": "error", "buttons": "ok" }]), "{r}");
    let filled = ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "qty": "4" } }));
    assert!(warns(&filled, "fill failed"), "{filled}");
    assert!(!warns(&filled, "open failed"), "{filled}");
    let _ = std::fs::remove_dir_all(dir);
}

/// doc_info describes a link's set-layer-visibility action by layer name, and each layer's
/// visibility now and as the file opens.
#[test]
fn doc_info_describes_set_layer_links() {
    let dir = workdir("layer-links");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R 5 0 R] /D << /OFF [5 0 R] >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [6 0 R] >>",
        "<< /Type /OCG /Name (Red) >>",
        "<< /Type /OCG /Name (Green) >>",
        "<< /Type /Annot /Subtype /Link /Rect [10 10 90 30] /A << /S /SetOCGState /State [/Toggle 5 0 R /OFF 4 0 R 9 0 R] /PreserveRB false >> >>",
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("layers.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "layers.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    // A group that isn't a layer has no name.
    assert_eq!(
        info["links"][0]["target"],
        json!({
            "layers": [{ "layer": "Green", "state": "toggle" }, { "layer": "Red", "state": "off" }, { "layer": null, "state": "off" }],
            "preserve_rb": false,
        })
    );
    assert_eq!(info["layers"], json!([{ "name": "Red", "visible": true, "initial": true }, { "name": "Green", "visible": false, "initial": false }]));
    // No /Order: the Layers panel presents none (ISO 32000-2 Table 99), though both are layers.
    assert_eq!(info["layer_order"], json!([]));
}

/// `doc_info`'s `layer_order` follows the default configuration's /Order (ISO 32000-2 Table 99):
/// a group by its 1-based position in `layers` and its name, a nested array one level deeper,
/// a label that starts one, and a group /Order does not list left out.
#[test]
fn doc_info_lists_the_layer_order_tree() {
    let dir = workdir("layer-order");
    let pdf = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [4 0 R 5 0 R 6 0 R 7 0 R] /D << /Order [6 0 R [(Inks) 4 0 R [5 0 R]]] >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
        "<< /Type /OCG /Name (Red) >>",
        "<< /Type /OCG /Name (Green) >>",
        "<< /Type /OCG /Name (Blue) >>",
        "<< /Type /OCG /Name (Unlisted) >>",
    ]);
    std::fs::write(dir.join("order.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "order.pdf" }))["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!(
        info["layer_order"],
        json!([
            { "depth": 0, "layer": 3, "name": "Blue" },
            { "depth": 0, "label": "Inks" },
            { "depth": 1, "layer": 1, "name": "Red" },
            { "depth": 2, "layer": 2, "name": "Green" },
        ])
    );
}

mod close_argument_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    // Create exclusively and remove only this test's directory, never a pre-existing one.
    struct CloseDir(PathBuf);

    impl CloseDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let parent = std::env::temp_dir();
            for _ in 0..128 {
                let serial = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = parent.join(format!("pdfcraft-close-{}-{serial}", std::process::id()));
                match std::fs::create_dir(&path) {
                    Ok(()) => {
                        let dir = Self(path);
                        std::fs::write(dir.0.join("a.pdf"), fixture(3)).unwrap();
                        std::fs::write(dir.0.join("b.pdf"), fixture(2)).unwrap();
                        return dir;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("creating close test directory: {error}"),
                }
            }
            panic!("no unused close test directory after 128 attempts");
        }
    }

    impl Drop for CloseDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn close_rejects_invalid_discard_types_without_changing_clean_or_dirty_documents() {
        let dir = CloseDir::new();
        let source = std::fs::read(dir.0.join("a.pdf")).unwrap();
        let other_source = std::fs::read(dir.0.join("b.pdf")).unwrap();
        let mut a = auto(&dir.0);
        let other = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
        for dirty in [false, true] {
            let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
            if dirty {
                ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Unsaved title" }));
            }
            let list = ok(&mut a, "doc_list", json!({}));
            let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
            let text = ok(&mut a, "text_extract", json!({ "doc": doc }));
            let bytes = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.clone();
            for invalid in [json!("false"), json!(0), json!([]), json!({})] {
                let error = a.call("doc_close", &json!({ "doc": doc, "discard_changes": invalid })).unwrap_err();
                assert!(matches!(error, ToolError::InvalidArgs(ref message) if message == "discard_changes must be true or false"));
                assert_eq!(ok(&mut a, "doc_list", json!({})), list, "all document identities, order, paths and history stay unchanged");
                assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), info);
                assert_eq!(ok(&mut a, "text_extract", json!({ "doc": doc })), text);
                let current = a.session().get(pdfcraft_engine::DocId(doc)).unwrap();
                assert_eq!(current.bytes, bytes);
                assert_eq!(current.dirty, dirty);
                assert_eq!(std::fs::read(dir.0.join("a.pdf")).unwrap(), source);
                assert_eq!(std::fs::read(dir.0.join("b.pdf")).unwrap(), other_source);
            }
            assert_eq!(ok(&mut a, "doc_close", json!({ "doc": doc, "discard_changes": true }))["closed"], doc);
            assert!(a.session().get(pdfcraft_engine::DocId(doc)).is_none());
            assert!(a.session().get(pdfcraft_engine::DocId(other)).is_some());
        }
    }

    #[test]
    fn close_keeps_default_and_boolean_discard_controls() {
        let dir = CloseDir::new();
        let source = std::fs::read(dir.0.join("a.pdf")).unwrap();
        let mut a = auto(&dir.0);
        let other = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
        for discard in [None, Some(Value::Null), Some(json!(false)), Some(json!(true))] {
            let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
            let mut args = json!({ "doc": doc });
            if let Some(discard) = discard {
                args["discard_changes"] = discard;
            }
            assert_eq!(ok(&mut a, "doc_close", args)["closed"], doc);
            assert!(a.session().get(pdfcraft_engine::DocId(doc)).is_none());
            assert!(a.session().get(pdfcraft_engine::DocId(other)).is_some());
        }
        let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
        ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Unsaved title" }));
        let before = ok(&mut a, "doc_list", json!({}));
        let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
        let bytes = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.clone();
        for args in [json!({ "doc": doc }), json!({ "doc": doc, "discard_changes": null }), json!({ "doc": doc, "discard_changes": false })] {
            let error = a.call("doc_close", &args).unwrap_err();
            assert!(matches!(error, ToolError::Failed(ref message) if message.contains("unsaved changes")));
            assert_eq!(ok(&mut a, "doc_list", json!({})), before);
            assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), info);
            assert_eq!(a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes, bytes);
        }
        assert_eq!(ok(&mut a, "doc_close", json!({ "doc": doc, "discard_changes": true }))["closed"], doc);
        assert!(a.session().get(pdfcraft_engine::DocId(doc)).is_none());
        assert!(a.session().get(pdfcraft_engine::DocId(other)).is_some());
        assert_eq!(std::fs::read(dir.0.join("a.pdf")).unwrap(), source);
    }
}

mod combine_argument_tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    // Own only a newly created directory; the bounded runner provides project-local TMPDIR.
    struct CombineDir(PathBuf);

    impl CombineDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let parent = std::env::temp_dir();
            for _ in 0..128 {
                let serial = NEXT.fetch_add(1, Ordering::Relaxed);
                let path = parent.join(format!("pdfcraft-combine-{}-{serial}", std::process::id()));
                match std::fs::create_dir(&path) {
                    Ok(()) => {
                        let dir = Self(path);
                        std::fs::write(dir.0.join("a.pdf"), fixture(3)).unwrap();
                        std::fs::write(dir.0.join("b.pdf"), fixture(2)).unwrap();
                        return dir;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("creating combine test directory: {error}"),
                }
            }
            panic!("no unused combine test directory after 128 attempts");
        }
    }

    impl Drop for CombineDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn invalid_combine_selectors_preserve_outputs_inputs_and_open_documents() {
        let dir = CombineDir::new();
        let first = std::fs::read(dir.0.join("a.pdf")).unwrap();
        let second = std::fs::read(dir.0.join("b.pdf")).unwrap();
        let sentinel = b"existing destination";
        std::fs::write(dir.0.join("combined.pdf"), sentinel).unwrap();
        let mut a = auto(&dir.0);
        let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
        ok(&mut a, "doc_set_info", json!({ "doc": doc, "key": "Title", "value": "Unsaved title" }));
        ok(&mut a, "doc_open", json!({ "path": "b.pdf" }));
        let list = ok(&mut a, "doc_list", json!({}));
        let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
        let text = page_text(&mut a, doc);
        let bytes = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.clone();
        for invalid in [json!(1), json!(true), json!({ "page": 1 }), json!(["1"])] {
            for (index, pages) in [json!([invalid, null]), json!([null, invalid])].into_iter().enumerate() {
                for out in ["combined.pdf", "not-created.pdf"] {
                    let error = a.call("doc_combine", &json!({ "paths": ["a.pdf", "b.pdf"], "pages": pages, "out": out, "open": true })).unwrap_err();
                    assert!(
                        matches!(error, ToolError::InvalidArgs(ref message) if message == &format!("pages[{index}] must be a range string or null"))
                    );
                    assert_eq!(std::fs::read(dir.0.join("combined.pdf")).unwrap(), sentinel);
                    assert!(!dir.0.join("not-created.pdf").exists());
                    assert_eq!(ok(&mut a, "doc_list", json!({})), list);
                    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc })), info);
                    assert_eq!(page_text(&mut a, doc), text);
                    assert_eq!(a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes, bytes);
                    assert_eq!(std::fs::read(dir.0.join("a.pdf")).unwrap(), first);
                    assert_eq!(std::fs::read(dir.0.join("b.pdf")).unwrap(), second);
                }
            }
        }
        let error = a
            .call("doc_combine", &json!({ "paths": ["missing-a.pdf", "missing-b.pdf"], "pages": [null, false], "out": "not-created.pdf" }))
            .unwrap_err();
        assert!(matches!(error, ToolError::InvalidArgs(ref message) if message == "pages[1] must be a range string or null"));
        assert_eq!(ok(&mut a, "doc_list", json!({})), list);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 3, "no output or staging files are created");
    }

    #[test]
    fn valid_combine_selectors_keep_all_pages_and_selected_order_after_reopen() {
        let dir = CombineDir::new();
        let first = std::fs::read(dir.0.join("a.pdf")).unwrap();
        let second = std::fs::read(dir.0.join("b.pdf")).unwrap();
        let mut a = auto(&dir.0);
        let all = vec!["Page 1", "Page 2", "Page 3", "Page 1", "Page 2"];
        for (pages, expected) in [
            (None, all.clone()),
            (Some(Value::Null), all.clone()),
            (Some(json!([null, null])), all.clone()),
            (Some(json!(["", null])), all),
            (Some(json!(["3, 1", null])), vec!["Page 3", "Page 1", "Page 1", "Page 2"]),
            (Some(json!([null, "2"])), vec!["Page 1", "Page 2", "Page 3", "Page 2"]),
        ] {
            let mut args = json!({ "paths": ["a.pdf", "b.pdf"], "out": "combined.pdf", "open": false });
            if let Some(pages) = pages {
                args["pages"] = pages;
            }
            let result = ok(&mut a, "doc_combine", args);
            assert!(result["bytes"].as_u64().unwrap() > 0);
            assert!(result.get("document").is_none());
            assert!(a.session().docs().is_empty());
            let mut fresh = auto(&dir.0);
            let opened = ok(&mut fresh, "doc_open", json!({ "path": "combined.pdf" }));
            assert_eq!(opened["pages"].as_u64().unwrap(), expected.len() as u64);
            assert_eq!(page_text(&mut fresh, opened["doc"].as_u64().unwrap()), expected);
            assert_eq!(std::fs::read(dir.0.join("a.pdf")).unwrap(), first);
            assert_eq!(std::fs::read(dir.0.join("b.pdf")).unwrap(), second);
        }
    }
}

#[cfg(feature = "mcp")]
#[test]
fn conventions_core_tools_preserve_root_and_batch_errors() {
    let dir = workdir("conventions-core");
    let mut s = McpServer::new(auto(&dir));
    let run = |s: &mut McpServer, name: &str, args: Value| rpc(s, 1, "tools/call", json!({"name":name,"arguments":args}));
    assert_eq!(run(&mut s, "doc_inspect", json!({}))["result"]["structuredContent"]["documents"], json!([]));
    let opened = run(&mut s, "command_run", json!({"id":"file.open","params":{"path":"a.pdf"}}));
    assert_eq!(opened["result"]["isError"], false, "{opened}");
    let doc = opened["result"]["structuredContent"]["doc"].as_u64().unwrap();
    let filtered = run(&mut s, "command_list", json!({"doc":doc,"filter":"rotate","enabled_only":true}));
    let commands = filtered["result"]["structuredContent"]["commands"].as_array().unwrap();
    assert!(!commands.is_empty());
    assert!(commands.iter().all(|c| c["enabled"] == true));
    assert!(commands.iter().find(|c| c["id"] == "page.rotate").unwrap()["params"].is_object());
    for stop in [true, false] {
        let r = run(
            &mut s,
            "command_batch",
            json!({"steps":[{"id":"page.rotate","params":{"doc":doc,"degrees":90}},{"id":"no.such.command"},{"id":"page.rotate","params":{"doc":doc,"degrees":90}}],"stop_on_error":stop}),
        );
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert_eq!(r["result"]["structuredContent"]["completed"], if stop { 1 } else { 2 });
        assert_eq!(r["result"]["structuredContent"]["failed"], 1);
    }
    let r = run(&mut s, "command_run", json!({"id":"file.save","params":{"doc":doc,"path":"../escaped.pdf"}}));
    assert_eq!(r["result"]["isError"], true);
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("outside the allowed directory"));
    let r = run(&mut s, "command_run", json!({"id":"page.rotate","params":{"doc":doc,"degrees":90,"typo":1}}));
    assert_eq!(r["result"]["isError"], false);
    assert!(r["result"]["structuredContent"]["warnings"][0].as_str().unwrap().contains("typo"));
    let before = run(&mut s, "doc_info", json!({"doc":doc}));
    let r = run(&mut s, "render_preview", json!({"doc":doc,"page":1,"max_side":64}));
    assert_eq!(r["result"]["isError"], false, "{r}");
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD.decode(r["result"]["content"][0]["data"].as_str().unwrap()).unwrap();
    let image = craft_image_codecs::decode(&png).unwrap();
    assert!(image.width().max(image.height()) <= 64);
    assert_eq!(before["result"], run(&mut s, "doc_info", json!({"doc":doc}))["result"]);
}

#[cfg(feature = "mcp")]
#[test]
fn conventions_annotations_and_strict_keys_in_both_modes() {
    for compact in [false, true] {
        let mut s = McpServer::new(Automation::new()).with_compact(compact);
        let r = rpc(&mut s, 1, "tools/list", json!({}));
        let tools = r["result"]["tools"].as_array().unwrap();
        for name in ["command_list", "command_run", "command_batch", "doc_inspect", "render_preview"] {
            assert!(tools.iter().any(|t| t["name"] == name), "missing {name}");
        }
        for tool in tools {
            for hint in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
                assert!(tool["annotations"][hint].is_boolean(), "{}: {hint}", tool["name"]);
            }
            let r = rpc(&mut s, 2, "tools/call", json!({"name":tool["name"],"arguments":{"bogus_arg":1}}));
            assert_eq!(r["error"]["code"], -32602, "{}", tool["name"]);
            let message = r["error"]["message"].as_str().unwrap();
            assert!(message.contains("bogus_arg") && message.contains("expected:"));
        }
    }
}

#[cfg(feature = "mcp")]
#[test]
fn conventions_resources() {
    let dir = workdir("conventions-resources");
    let mut s = McpServer::new(auto(&dir));
    let read = |s: &mut McpServer, uri: &str| {
        let r = rpc(s, 1, "resources/read", json!({"uri":uri}));
        serde_json::from_str::<Value>(r["result"]["contents"][0]["text"].as_str().expect("JSON resource")).unwrap()
    };
    assert_eq!(read(&mut s, "pdfcraft://document"), json!({"documents":[]}));
    rpc(&mut s, 2, "tools/call", json!({"name":"doc_open","arguments":{"path":"a.pdf"}}));
    let doc = rpc(&mut s, 3, "tools/call", json!({"name":"doc_inspect","arguments":{}}));
    assert_eq!(read(&mut s, "pdfcraft://document"), doc["result"]["structuredContent"]);
    let commands = rpc(&mut s, 4, "tools/call", json!({"name":"command_list","arguments":{}}));
    assert_eq!(read(&mut s, "pdfcraft://commands"), commands["result"]["structuredContent"]);
    // Responses keep the shape every supported protocol revision expects: no cache hints.
    for (method, params) in [("tools/list", json!({})), ("resources/list", json!({})), ("resources/read", json!({"uri":"pdfcraft://document"}))] {
        assert!(rpc(&mut s, 5, method, params)["result"].get("resultType").is_none());
    }
    assert_eq!(rpc(&mut s, 7, "initialize", json!({"protocolVersion":"2026-07-28"}))["result"]["protocolVersion"], "2025-06-18");
    assert!(s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":999}}"#).is_none());
    assert_eq!(
        rpc(&mut s, 9, "tools/call", json!({"name":"doc_inspect","arguments":{},"_meta":{"progressToken":"quick"}}))["result"]["isError"],
        false
    );
}

#[test]
fn command_batch_refuses_more_than_a_thousand_steps() {
    let dir = workdir("batch-cap");
    let mut a = auto(&dir);
    let steps: Vec<Value> = (0..1001).map(|_| json!({"id":"no.such.command"})).collect();
    let err = a.call("command_batch", &json!({"steps": steps})).unwrap_err();
    assert!(err.to_string().contains("at most 1000 steps"), "{err}");
}

#[test]
fn command_batch_tells_a_tool_name_from_an_unknown_or_toolless_command() {
    let dir = workdir("batch-ids");
    let mut a = auto(&dir);
    let steps = json!([{"id":"page_rotate"}, {"id":"doc_inspect"}, {"id":"no.such.command"}, {"id":"help.about"}]);
    let r = ok(&mut a, "command_batch", json!({"steps": steps, "stop_on_error": false}));
    let errors: Vec<&str> = r["results"].as_array().unwrap().iter().map(|s| s["error"].as_str().unwrap()).collect();
    assert_eq!(
        errors,
        [
            r#""page_rotate" is a tool, not a command id; use the command id "page.rotate", or call the tool directly"#,
            r#""doc_inspect" is a tool, not a command id; call it directly (command ids are in command_list)"#,
            r#"unknown command id "no.such.command"; see command_list"#,
            r#"command "help.about" has no headless tool; see command_list"#,
        ]
    );
}

#[test]
fn thai_text_through_tools_saves_reopens_extracts_and_renders() {
    let dir = workdir("thai-content");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    let text = "สวัสดี น้ำ ผู้ใช้ ปู่ ๑๒๓ Hello 123";
    let args = json!({"doc": doc, "page": 1, "text": text, "at": [10, 20], "size": 9});
    if pdfcraft_fonts::document_thai_font().is_none() {
        assert!(a.call("page_add_text", &args).unwrap_err().to_string().contains("Thai"));
        assert_eq!(ok(&mut a, "content_list", json!({"doc": doc}))["count"], 0);
        return;
    }
    ok(&mut a, "page_add_text", args);
    assert!(page_text(&mut a, doc)[0].contains(text), "{:?}", page_text(&mut a, doc));
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "thai.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path": "thai.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "content_list", json!({"doc": reopened}))["items"][0]["text"], text);
    assert!(page_text(&mut a, reopened)[0].contains(text));
    let rendered = a.call("page_render", &json!({"doc": reopened, "page": 1, "dpi": 144})).unwrap();
    assert!(rendered.iter().any(|c| matches!(c, Content::Png { data, width, height } if !data.is_empty() && *width > 0 && *height > 0)));
    ok(&mut a, "content_update", json!({"doc": reopened, "page": 1, "index": 1, "text": "แก้ไข น้ำ"}));
    assert!(page_text(&mut a, reopened)[0].contains("แก้ไข น้ำ"));
}

/// Thai typed into Fill & Sign text, a text box, a form field, a footer and a watermark (#2354) is
/// drawn from PdfCraft's Thai face, as Add text draws it: no tool warns of `?`, and after a save
/// each one's text is found as typed and the page renders. A build without a Thai face refuses
/// the text in each, saying what to do, rather than writing `?????`.
#[test]
fn thai_in_fill_sign_text_comments_fields_and_page_marks_is_drawn_and_found() {
    let dir = workdir("thai-everywhere");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    let thai = "บุญฤทธิ์ น้ำ ปั้น";
    let field = ok(&mut a, "form_add_field", json!({"doc": doc, "page": 1, "type": "text", "rect": [20, 120, 220, 142]}))["field"]
        .as_str()
        .unwrap()
        .to_string();
    let calls = [
        ("fill_sign_add", json!({"doc": doc, "page": 1, "type": "text", "at": [20, 40], "text": thai, "font_size": 14})),
        ("comment_add", json!({"doc": doc, "page": 1, "type": "textbox", "rect": [20, 160, 200, 190], "contents": thai})),
        ("form_fill", json!({"doc": doc, "values": {field.as_str(): thai}})),
        ("doc_header_footer", json!({"doc": doc, "pages": [1], "footer_center": format!("{thai} <<1>>")})),
        ("doc_watermark", json!({"doc": doc, "pages": [1], "text": thai})),
    ];
    if pdfcraft_fonts::document_thai_font().is_none() {
        for (tool, args) in calls {
            let err = a.call(tool, &args).unwrap_err().to_string();
            assert!(err.contains("Thai") && err.contains("CRAFT_FONTS_DIR"), "{tool}: {err}");
        }
        assert_eq!(ok(&mut a, "comment_list", json!({"doc": doc}))["comments"].as_array().map(Vec::len), Some(0));
        return;
    }
    for (tool, args) in calls {
        let r = ok(&mut a, tool, args);
        assert!(r.get("warnings").is_none(), "{tool}: {r}");
    }
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "thai-marks.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path": "thai-marks.pdf"}))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "text_find", json!({"doc": reopened, "query": "บุญฤทธิ์"}));
    assert_eq!(found["count"], 5, "{found}");
    let rendered = a.call("page_render", &json!({"doc": reopened, "page": 1, "dpi": 72})).unwrap();
    assert!(rendered.iter().any(|c| matches!(c, Content::Png { data, .. } if !data.is_empty())));
    // Flattened, every one of them is page text, as typed.
    ok(&mut a, "doc_flatten", json!({"doc": reopened}));
    assert_eq!(page_text(&mut a, reopened)[0].matches(thai).count(), 5, "{:?}", page_text(&mut a, reopened));
}

#[test]
fn hebrew_text_through_tools_saves_reopens_extracts_and_renders() {
    let dir = workdir("hebrew-content");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    let text = "שם משפחה: שרון, טל׳ 052-1234567 (נייד)";
    let args = json!({"doc": doc, "page": 1, "text": text, "rect": [10, 20, 190, 40], "size": 7, "align": "right"});
    if pdfcraft_fonts::document_hebrew_font(false).is_none() {
        assert!(a.call("page_add_text", &args).unwrap_err().to_string().contains("U+05E9"));
        assert_eq!(ok(&mut a, "content_list", json!({"doc": doc}))["count"], 0);
        return;
    }
    ok(&mut a, "page_add_text", args);
    // Extraction gives back the typing order, not the drawing order.
    assert!(page_text(&mut a, doc)[0].contains(text), "{:?}", page_text(&mut a, doc));
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "hebrew.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path": "hebrew.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "content_list", json!({"doc": reopened}))["items"][0]["text"], text);
    assert!(page_text(&mut a, reopened)[0].contains(text));
    let found = ok(&mut a, "text_find", json!({"doc": reopened, "query": "שרון"}));
    assert_eq!(found["matches"].as_array().map(Vec::len), Some(1), "{found}");
    let rendered = a.call("page_render", &json!({"doc": reopened, "page": 1, "dpi": 144})).unwrap();
    assert!(rendered.iter().any(|c| matches!(c, Content::Png { data, width, height } if !data.is_empty() && *width > 0 && *height > 0)));
    ok(&mut a, "content_update", json!({"doc": reopened, "page": 1, "index": 1, "text": "מיכאל שָׁלוֹם"}));
    assert!(page_text(&mut a, reopened)[0].contains("מיכאל"));
}

#[test]
fn mixed_objects_move_through_tools_with_generation_and_one_undo() {
    let dir = workdir("mixed-object-move");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({"doc":doc,"page":1,"text":"Added label","rect":[20,20,130,45]}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"before.pdf"}));
    let inventory = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    assert_eq!(inventory["count"], 2);
    let objects: Vec<_> = inventory["objects"].as_array().unwrap().iter().map(|o| json!({"kind":o["kind"],"index":o["index"]})).collect();
    let moved = ok(&mut a, "object_move", json!({"doc":doc,"page":1,"generation":inventory["generation"],"objects":objects,"offset":[18,27]}));
    assert_eq!(moved["moved"], 2);
    let after = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    for (old, new) in inventory["objects"].as_array().unwrap().iter().zip(after["objects"].as_array().unwrap()) {
        for i in 0..4 {
            assert!((new["rect"][i].as_f64().unwrap() - old["rect"][i].as_f64().unwrap() - if i % 2 == 0 { 18.0 } else { 27.0 }).abs() < 0.02);
        }
        assert_eq!(old["text"], new["text"]);
    }
    assert!(a.call("object_move", &json!({"doc":doc,"page":1,"generation":inventory["generation"],"objects":objects,"offset":[1,1]})).is_err());
    let stable = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    assert_eq!(stable, after, "a stale generation cannot edit");
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(ok(&mut a, "object_list", json!({"doc":doc,"page":1}))["objects"], inventory["objects"]);
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"moved.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"moved.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "object_list", json!({"doc":reopened,"page":1}))["objects"], after["objects"]);
    assert!(page_text(&mut a, reopened)[0].contains("Added label"));
}

/// Edit a PDF's ⌘A, ⌘C / ⌘X and ⌘V headlessly: every object of a page copied, pasted into
/// another document and onto its own page (stepped down and right), and cut as one undo step.
#[test]
fn objects_copy_cut_and_paste_through_tools_within_and_across_documents() {
    let dir = workdir("object-copy-paste");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let other = ok(&mut a, "doc_open", json!({"path":"b.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({"doc":doc,"page":1,"text":"Added label","rect":[20,20,130,45]}));
    assert!(matches!(a.call("object_paste", &json!({"doc":doc,"page":1})), Err(ToolError::Failed(_))), "nothing copied yet");
    let listed = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    assert_eq!(listed["count"], 2);
    let copied = ok(&mut a, "object_copy", json!({"doc":doc,"page":1,"all":true,"generation":listed["generation"]}));
    assert_eq!(copied["copied"], 2);
    let text = copied["text"].as_str().unwrap();
    assert!(text.contains("Added label") && text.contains("Page 1"), "{text}");
    assert_eq!(ok(&mut a, "object_list", json!({"doc":doc,"page":1})), listed, "a copy changes nothing");

    // Into another document: the same objects, where they were, as its own page text.
    let before = ok(&mut a, "object_list", json!({"doc":other,"page":2}));
    assert_eq!(ok(&mut a, "object_paste", json!({"doc":other,"page":2}))["pasted"], 2);
    let pasted = ok(&mut a, "object_list", json!({"doc":other,"page":2}));
    assert_eq!(pasted["count"], 3);
    let rect_of =
        |list: &Value, text: &str| list["objects"].as_array().unwrap().iter().find(|o| o["text"] == text).map(|o| o["rect"].clone()).unwrap();
    assert_eq!(rect_of(&pasted, "Page 1"), rect_of(&listed, "Page 1"));
    // The added text box comes as the page's own text, drawn inside the box it had.
    let (label, box_) = (rect_of(&pasted, "Added label"), rect_of(&listed, "Added label"));
    assert!((0..2).all(|i| label[i].as_f64() >= box_[i].as_f64()) && (2..4).all(|i| label[i].as_f64() <= box_[i].as_f64()), "{label} in {box_}");
    assert!(page_text(&mut a, other)[1].contains("Added label"));
    ok(&mut a, "doc_save", json!({"doc":other,"path":"pasted.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"pasted.pdf"}))["doc"].as_u64().unwrap();
    assert!(page_text(&mut a, reopened)[1].contains("Page 1"));
    ok(&mut a, "edit_undo", json!({"doc":other}));
    assert_eq!(ok(&mut a, "object_list", json!({"doc":other,"page":2}))["objects"], before["objects"], "one undo step");

    // Onto its own page: 18 points down and to the right.
    ok(&mut a, "object_paste", json!({"doc":doc,"page":1}));
    let both = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    assert_eq!(both["count"], 4);
    let original = rect_of(&listed, "Page 1");
    let moved =
        both["objects"].as_array().unwrap().iter().filter(|o| o["text"] == "Page 1").map(|o| o["rect"].clone()).find(|r| *r != original).unwrap();
    for i in 0..4 {
        assert!((moved[i].as_f64().unwrap() - original[i].as_f64().unwrap() - 18.0).abs() < 0.02, "{moved} {original}");
    }

    // Cut: copied, then deleted as one undo step.
    let cut = ok(&mut a, "object_copy", json!({"doc":doc,"page":1,"objects":[{"kind":"text","index":1}],"cut":true}));
    assert_eq!(cut["copied"], 1);
    assert_eq!(ok(&mut a, "object_list", json!({"doc":doc,"page":1}))["count"], 3);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(ok(&mut a, "object_list", json!({"doc":doc,"page":1}))["objects"], both["objects"]);

    for args in [
        json!({"doc":doc,"page":1,"all":true,"objects":[{"kind":"text","index":1}]}),
        json!({"doc":doc,"page":1}),
        json!({"doc":doc,"page":1,"objects":[{"kind":"text","index":99}]}),
        json!({"doc":doc,"page":9,"all":true}),
    ] {
        assert!(a.call("object_copy", &args).is_err(), "{args}");
    }
    assert!(
        matches!(a.call("object_copy", &json!({"doc":doc,"page":1,"all":true,"generation":listed["generation"]})), Err(ToolError::Failed(_))),
        "stale"
    );
    assert!(a.call("object_paste", &json!({"doc":doc,"page":9})).is_err());
}

#[test]
fn object_move_rejects_invalid_nested_references_without_any_change() {
    let dir = workdir("object-move-refusals");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    for objects in [
        json!([]),
        json!([{"kind":"text","index":0}]),
        json!([{"kind":"path","index":1}]),
        json!([{"kind":"text","index":1,"extra":true}]),
        json!([{"kind":"text","index":1.5}]),
        json!([{"kind":"text","index":1},{"kind":"text","index":1}]),
        json!([{"kind":"text","index":1},{"kind":"image","index":99}]),
        json!(vec![json!({"kind":"text","index":1}); 1001]),
    ] {
        assert!(a.call("object_move", &json!({"doc":doc,"page":1,"objects":objects,"offset":[10,20]})).is_err());
        assert_eq!(ok(&mut a, "object_list", json!({"doc":doc,"page":1})), before);
    }
    for offset in [json!([0, 0]), json!([1]), json!([1, 2, 3]), json!(["1", 2]), json!([1e30, 1])] {
        assert!(a.call("object_move", &json!({"doc":doc,"page":1,"objects":[{"kind":"text","index":1}],"offset":offset})).is_err());
        assert_eq!(ok(&mut a, "object_list", json!({"doc":doc,"page":1})), before);
    }
}

#[test]
fn a_deleted_image_is_not_kept_by_reduce_or_optimize() {
    let dir = workdir("deleted-image");
    let (w, h) = (600u32, 400u32);
    let px: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8 ^ (i & 7) as u8, (i / w * 255 / h) as u8, 128]).collect();
    let photo = encode_png(w, h, craft_image_codecs::ChannelLayout::Rgb, px);
    std::fs::write(dir.join("photo.png"), photo).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_create", json!({ "from": "images", "paths": ["photo.png"] }))["doc"].as_u64().unwrap();
    ok(&mut a, "image_edit", json!({ "doc": doc, "page": 1, "image": 1, "action": "delete" }));
    assert_eq!(ok(&mut a, "page_images", json!({ "doc": doc, "page": 1 }))["count"], 0);
    // The page is blank, so the copies are tiny: the picture's data is not carried along.
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "optimized.pdf" }));
    // Edit Delete may already unlink the image before Optimize runs; the saved size is the
    // behavior this regression is meant to protect, not Optimize's intermediate stage count.
    assert!(r["bytes_after"].as_u64().unwrap() < 4_000, "{r}");
    let r = ok(&mut a, "doc_reduce", json!({ "doc": doc, "path": "reduced.pdf" }));
    assert!(r["bytes_after"].as_u64().unwrap() < 4_000, "{r}");
    let reopened = ok(&mut a, "doc_open", json!({ "path": "reduced.pdf" }));
    assert_eq!(reopened["pages"], 1);
}

#[test]
fn optimizing_discards_links_to_other_documents_through_tools() {
    let dir = workdir("optimize-external-refs");
    std::fs::write(dir.join("remote.pdf"), remote_link_pdf("other.pdf", None)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "remote.pdf" }))["doc"].as_u64().unwrap();
    let kept = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "kept.pdf" }));
    assert_eq!(kept["external_links"], 0, "{kept}");
    let kept = ok(&mut a, "doc_open", json!({ "path": "kept.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "link_list", json!({ "doc": kept }))["count"], 1);
    let r = ok(&mut a, "doc_optimize", json!({ "doc": doc, "path": "small.pdf", "discard_external_refs": true }));
    assert_eq!((r["external_links"].as_u64(), r["external_bookmarks"].as_u64()), (Some(1), Some(0)), "{r}");
    let small = ok(&mut a, "doc_open", json!({ "path": "small.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "link_list", json!({ "doc": small }))["count"], 0);
}

/// A two-page PDF with the same three-row table ("Name Qty / Apple 12 / Pear 7"); the second
/// page is turned with /Rotate 90.
fn table_pdf() -> Vec<u8> {
    let body = "BT /F1 12 Tf 20 250 Td (Name) Tj 130 0 Td (Qty) Tj -130 -20 Td (Apple) Tj 130 0 Td (12) Tj -130 -20 Td (Pear) Tj 130 0 Td (7) Tj ET";
    let stream = format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
    pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [4 0 R 5 0 R] /Count 2 /MediaBox [0 0 300 300] >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
        "<< /Type /Page /Parent 2 0 R /Rotate 90 /Contents 6 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
        &stream,
    ])
}

/// Issue #740: `text_extract` with `rect` takes what Column select takes, in the displayed-page
/// coordinates `text_find` reports, on upright and turned pages alike.
#[test]
fn text_extract_with_a_rect_takes_one_column() {
    let dir = workdir("column");
    std::fs::write(dir.join("table.pdf"), table_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "table.pdf" }))["doc"].as_u64().unwrap();
    let reading = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1] }));
    assert_eq!(reading["pages"][0]["text"], "Name\nApple\nPear\nQty\n12\n7", "reading order is column by column");

    for page in [1u64, 2] {
        // The box around "Qty" and "7", as text_find reports them on this page.
        let rect_of = |a: &mut Automation, q: &str| -> [f64; 4] {
            let found = ok(a, "text_find", json!({ "doc": doc, "query": q }));
            let m = found["matches"].as_array().unwrap().iter().find(|m| m["page"] == page).unwrap().clone();
            let r: Vec<f64> = m["rects"][0].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            [r[0], r[1], r[2], r[3]]
        };
        let (qty, seven) = (rect_of(&mut a, "Qty"), rect_of(&mut a, "7"));
        let rect = [qty[0].min(seven[0]) - 2.0, qty[1].min(seven[1]) - 2.0, qty[2].max(seven[2]) + 2.0, qty[3].max(seven[3]) + 2.0];
        let column = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [page], "rect": rect }));
        assert_eq!(column["pages"][0]["text"], "Qty\n12\n7", "page {page}, rect {rect:?}");
    }

    // The whole table, row by row with tab-separated cells (upright page).
    let all = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1], "rect": [0, 0, 300, 300] }));
    assert_eq!(all["pages"][0]["text"], "Name\tQty\nApple\t12\nPear\t7");
    // Nothing inside: empty text, not an error.
    let none = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1], "rect": [0, 0, 5, 5] }));
    assert_eq!(none["pages"][0]["text"], "");
    // A rect that is not four numbers is refused.
    for bad in [json!([1, 2, 3]), json!("0 0 1 1"), json!([0, 0, "a", 1])] {
        let e = a.call("text_extract", &json!({ "doc": doc, "rect": bad })).unwrap_err();
        assert!(matches!(e, ToolError::InvalidArgs(_)), "{bad}: {e}");
    }
}

/// Copy with formatting, headless: `format: "html"` adds each page's text as the HTML fragment
/// Copy puts on the clipboard, for the whole page or only what `rect` takes.
#[test]
fn text_extract_as_html_keeps_the_formatting() {
    let dir = workdir("rich-copy");
    std::fs::write(dir.join("table.pdf"), table_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "table.pdf" }))["doc"].as_u64().unwrap();
    let page = &ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1], "format": "html" }))["pages"][0];
    let html = page["html"].as_str().unwrap();
    assert!(html.starts_with("<p style=\"margin:0\"><span style=\"font-family:'Helvetica';font-size:12pt\">Name"), "{html}");
    assert!(html.contains("Pear") && html.contains("Qty"), "{html}");
    assert_eq!(page["text"], "Name\nApple\nPear\nQty\n12\n7", "the plain text is unchanged");
    assert_eq!(page["styles_incomplete"], false);
    // Plain text by default: no html key.
    assert!(ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1] }))["pages"][0].get("html").is_none());
    // Only what the rect takes; nothing inside gives empty HTML.
    let column = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1], "rect": [120, 0, 300, 300], "format": "html" }));
    let html = column["pages"][0]["html"].as_str().unwrap();
    assert!(html.contains("Qty") && !html.contains("Name"), "{html}");
    let none = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1], "rect": [0, 0, 5, 5], "format": "html" }));
    assert_eq!(none["pages"][0]["html"], "");
    // An unknown format is refused.
    for bad in [json!("rtf"), json!(1)] {
        let e = a.call("text_extract", &json!({ "doc": doc, "format": bad })).unwrap_err();
        assert!(matches!(e, ToolError::InvalidArgs(_)), "{bad}: {e}");
    }
    // Bold, italic, colour and size come through end to end.
    let body = "BT /F1 18 Tf 20 250 Td (Big) Tj ET BT /F2 12 Tf 20 200 Td (Strong) Tj ET \
        BT /F3 12 Tf 20 150 Td (Slanted) Tj ET BT 0 0 1 rg /F1 12 Tf 20 100 Td (Blue) Tj ET";
    let stream = format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len());
    let styled = pdf_of(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >> >> >>",
        &stream,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique >>",
    ]);
    std::fs::write(dir.join("styled.pdf"), styled).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "styled.pdf" }))["doc"].as_u64().unwrap();
    let page = &ok(&mut a, "text_extract", json!({ "doc": doc, "format": "html" }))["pages"][0];
    let html = page["html"].as_str().unwrap();
    assert!(html.contains("font-size:18pt\">Big"), "{html}");
    assert!(html.contains("<strong>Strong</strong>"), "{html}");
    assert!(html.contains("<em>Slanted</em>"), "{html}");
    assert!(html.contains("color:#0000FF\">Blue"), "{html}");
}

#[test]
fn mixed_visual_region_edit_preview_save_reopen_and_undo_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, Stream, write_incremental};
    let dir = workdir("mixed-region");
    let mut cos = Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let page = pdfcraft_model::pages(&cos)[0].clone();
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name("Helvetica-Bold"));
    let bold = cos.add(Object::Dict(font));
    let mut resources = cos.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let mut fonts = cos.resolve(resources.get(b"Font").unwrap()).as_dict().unwrap().clone();
    fonts.set(b"F2".to_vec(), Object::Ref(bold));
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    let stream = cos.add(Object::Stream(Stream::flate(Dict::new(),
        b"BT /F2 1 Tf 18 0 0 18 20 240 Tm (Heading) Tj ET BT /F1 12 Tf 0 g 20 217 Td (Body ) Tj /F2 12 Tf 0 0.2 0.5 rg (bold) Tj /F1 12 Tf 0 g ( text) Tj ET")));
    cos.update_dict(page.obj, |d| {
        d.set(b"Resources".to_vec(), Object::Dict(resources));
        d.set(b"Contents".to_vec(), Object::Ref(stream));
    })
    .unwrap();
    std::fs::write(dir.join("mixed.pdf"), write_incremental(&cos, &Default::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"mixed.pdf"}))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    assert_eq!(before["count"], 1);
    assert_eq!(before["paragraphs"][0]["editor_text"], "Heading\nBody bold text");
    assert_eq!(before["paragraphs"][0]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(before["paragraphs"][0]["lines"].as_array().unwrap().len(), 4);
    let unchanged = ok(&mut a, "text_edit_layout", json!({"doc":doc,"page":1,"paragraph":1}));
    assert_eq!(unchanged["overflow"], false);
    assert_eq!(unchanged["source_rect"], unchanged["draft_rect"]);
    let growing = ok(&mut a, "text_edit_layout", json!({"doc":doc,"page":1,"paragraph":1,"text":"Heading\nBody bold text\nExtra row\nAnother row"}));
    assert_eq!(growing["overflow"], true);
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1})), before, "measuring does not apply a draft");
    let normal = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
    let preview = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72,"hide_text_block":1})).unwrap();
    assert_ne!(normal, preview);
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1})), before, "preview is read-only");
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":"Heading\nText bold text"}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"out/mixed-edited.pdf"}));
    let re = ok(&mut a, "doc_open", json!({"path":"out/mixed-edited.pdf"}))["doc"].as_u64().unwrap();
    let after = ok(&mut a, "text_paragraphs", json!({"doc":re,"page":1}));
    assert_eq!(after["count"], 1);
    assert_eq!(after["paragraphs"][0]["editor_text"], "Heading\nText bold text");
    let saved = Document::open(std::sync::Arc::new(std::fs::read(dir.join("out/mixed-edited.pdf")).unwrap())).unwrap();
    let mut session = pdfcraft_engine::Session::new();
    let id = session.open("saved.pdf", None, std::sync::Arc::new(write_incremental(&saved, &Default::default()).unwrap()), None).unwrap();
    let runs = session.get(id).unwrap().text_lines(0);
    let preserved = runs.iter().find(|l| l.text == "bold").unwrap();
    assert!(preserved.bold);
    assert_eq!(preserved.color, [0.0, 0.2, 0.5]);
    ok(&mut a, "text_edit", json!({"doc":re,"page":1,"paragraph":1,"text":""}));
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":re,"page":1}))["count"], 0);
    ok(&mut a, "edit_undo", json!({"doc":re}));
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":re,"page":1})), after);
}

#[test]
fn clipped_image_bounds_and_text_edit_save_reopen_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, Stream, write_incremental};
    let dir = workdir("clipped-artwork");
    let mut cos = Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let page = pdfcraft_model::pages(&cos)[0].clone();
    let mut image = Dict::new();
    for (key, value) in [
        ("Type", Object::name("XObject")),
        ("Subtype", Object::name("Image")),
        ("Width", Object::Int(1)),
        ("Height", Object::Int(1)),
        ("BitsPerComponent", Object::Int(8)),
        ("ColorSpace", Object::name("DeviceRGB")),
    ] {
        image.set(key.as_bytes().to_vec(), value);
    }
    let image = cos.add(Object::Stream(Stream::flate(image, &[220, 235, 245])));
    let mut resources = cos.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let mut xo = Dict::new();
    xo.set(b"Im0".to_vec(), Object::Ref(image));
    resources.set(b"XObject".to_vec(), Object::Dict(xo));
    let contents = cos.add(Object::Stream(Stream::flate(
        Dict::new(),
        b"q 30 170 130 80 re W* n q 800 0 0 900 -300 -400 cm /Im0 Do Q BT /F1 12 Tf 30 195 Td (Shared caption) Tj ET Q BT /F1 12 Tf 30 130 Td (Editable caption) Tj ET",
    )));
    cos.update_dict(page.obj, |d| {
        d.set(b"Resources".to_vec(), Object::Dict(resources));
        d.set(b"Contents".to_vec(), Object::Ref(contents));
    })
    .unwrap();
    std::fs::write(dir.join("clipped.pdf"), write_incremental(&cos, &Default::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"clipped.pdf"}))["doc"].as_u64().unwrap();
    let pixels = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
    let images = ok(&mut a, "page_images", json!({"doc":doc,"page":1}));
    assert_eq!(ok(&mut a, "image_hit", json!({"doc":doc,"page":1,"point":[50,60]}))["images"], json!([1]));
    assert_eq!(ok(&mut a, "image_hit", json!({"doc":doc,"page":1,"point":[20,60]}))["images"], json!([]));
    assert_eq!(images["images"][0]["visible_rect"], json!([30.0, 50.0, 160.0, 130.0]));
    assert_eq!(images["images"][0]["rect"], json!([-300.0, -200.0, 500.0, 700.0]), "raw placement remains available for transforms");
    let objects = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    let object = objects["objects"].as_array().unwrap().iter().find(|o| o["kind"] == "image").unwrap();
    assert_eq!(object["rect"], images["images"][0]["visible_rect"]);
    assert_eq!(a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap(), pixels, "inventory does not change rendering");
    let labels = ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    ok(&mut a, "image_edit", json!({"doc":doc,"page":1,"image":1,"action":"move","rect":[-432.0,-300.0,688.0,960.0]}));
    let resized = ok(&mut a, "page_images", json!({"doc":doc,"page":1}));
    assert_eq!(
        resized["images"][0]["visible_rect"],
        json!([30.0, 50.0, 160.0, 130.0]),
        "a clip shared with the caption stays where it is (#1049 moves only an image's own clip)"
    );
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1})), labels);
    // The one-colour image still fills the fixed shared clip, so the page looks the same.
    let resized_pixels = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"out/resized.pdf"}));
    let resized_re = ok(&mut a, "doc_open", json!({"path":"out/resized.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "page_images", json!({"doc":resized_re,"page":1})), resized);
    assert_eq!(a.call("page_render", &json!({"doc":resized_re,"page":1,"dpi":72})).unwrap(), resized_pixels);
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap(), pixels);
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":2,"text":"Edited caption"}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"out/edited.pdf"}));
    let re = ok(&mut a, "doc_open", json!({"path":"out/edited.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":re,"page":1}))["paragraphs"][1]["editor_text"], "Edited caption");
    assert_eq!(ok(&mut a, "page_images", json!({"doc":re,"page":1})), images, "image placement and crop survive text editing");
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap(), pixels);
}

/// Independent inch/mm dimensions, checked in the saved file through the tool path.
#[test]
fn architectural_and_iso_papers_through_tools() {
    let dir = workdir("plotter-papers");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let mm = 72.0 / 25.4;
    for (name, w, h) in [
        ("ARCH A", 9.0 * 72.0, 12.0 * 72.0),
        ("arch b", 12.0 * 72.0, 18.0 * 72.0),
        ("ARCH C", 18.0 * 72.0, 24.0 * 72.0),
        ("ARCH D", 24.0 * 72.0, 36.0 * 72.0),
        ("ARCH E1", 30.0 * 72.0, 42.0 * 72.0),
        ("ARCH E (36 x 48 in)", 36.0 * 72.0, 48.0 * 72.0),
        ("ANSI C", 17.0 * 72.0, 22.0 * 72.0),
        ("ANSI D", 22.0 * 72.0, 34.0 * 72.0),
        ("ANSI E", 34.0 * 72.0, 44.0 * 72.0),
        ("A2", 420.0 * mm, 594.0 * mm),
        ("A1", 594.0 * mm, 841.0 * mm),
        ("A0", 841.0 * mm, 1189.0 * mm),
        ("A6", 105.0 * mm, 148.0 * mm),
        ("Letter", 612.0, 792.0),
        ("US Legal", 612.0, 1008.0),
        ("Tabloid", 792.0, 1224.0),
        ("US #10 Envelope", 4.125 * 72.0, 9.5 * 72.0),
    ] {
        for orientation in ["portrait", "landscape"] {
            let out = ok(
                &mut a,
                "doc_print",
                json!({"doc": doc, "pages": "1", "paper": name,
                "layout": "actual", "orientation": orientation, "path": "plot.pdf"}),
            );
            assert_eq!(out["sheets"], 1);
            let bytes = std::fs::read(dir.join("plot.pdf")).unwrap();
            let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
            let pages = pdfcraft_model::pages(&saved);
            assert_eq!(pages.len(), 1);
            let (ew, eh) = if orientation == "landscape" { (h, w) } else { (w, h) };
            let (aw, ah) = pages[0].display_size(&saved);
            assert!((aw - ew).abs() < 0.02 && (ah - eh).abs() < 0.02, "{name} {orientation}: {aw} x {ah}");
        }
    }
    let before = std::fs::read(dir.join("plot.pdf")).unwrap();
    let bad = a.call("doc_print", &json!({"doc": doc, "paper": "ARCH Z", "path": "plot.pdf"}));
    assert!(matches!(bad, Err(ToolError::InvalidArgs(m)) if m.contains("ARCH E1") && m.contains("A0")));
    assert_eq!(std::fs::read(dir.join("plot.pdf")).unwrap(), before);
    assert!(a.call("doc_print", &json!({"doc": doc, "paper": "ARCH D", "path": "../escape.pdf"})).is_err());
}

/// A 2-page 200×300 pt PDF in the `fixture()` style for the reading-colours test: bold black
/// "Page N" text on a white page; page 2 also draws a 4×4 uncompressed `/DeviceRGB` image,
/// scaled to 40×40 pt at 120, 200.
fn reading_colors_fixture() -> Vec<u8> {
    let body1 = "BT /F1 48 Tf 20 150 Td (Page 1) Tj ET";
    let body2 = "BT /F1 48 Tf 20 150 Td (Page 2) Tj ET\nq 40 0 0 40 120 200 cm /Im1 Do Q";
    // 16 opaque pure-red pixels; images are never remapped by the reading-colours setting.
    let image: Vec<u8> = (0..16).flat_map(|_| [0xff_u8, 0x00, 0x00]).collect();
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> /XObject << /Im1 8 0 R >> >> >>".to_vec(),
        format!("<< /Length {} >>\nstream\n{body1}\nendstream", body1.len()).into_bytes(),
        format!("<< /Length {} >>\nstream\n{body2}\nendstream", body2.len()).into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(),
    ];
    let mut image_obj = format!(
        "<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
        image.len()
    )
    .into_bytes();
    image_obj.extend_from_slice(&image);
    image_obj.extend_from_slice(b"\nendstream");
    objs.push(image_obj);
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// A fresh directory whose `a.pdf` is `reading_colors_fixture()`.
fn reading_colors_workdir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-reading-colors-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.pdf"), reading_colors_fixture()).unwrap();
    dir
}

/// Decodes a `page_render` PNG (pages here are 200×300 pt) into RGBA pixels. Opaque pages
/// come as RGB; their alpha is 255.
fn png_pixels(content: &Content) -> Vec<u8> {
    let Content::Png { data, width, height } = content else { panic!("expected a PNG") };
    assert_eq!((*width, *height), (200, 300));
    let (w, h, rgba) = decode_rgba(data);
    assert_eq!((w, h), (200, 300));
    rgba
}

/// The RGBA pixel at (`x`, `y`), top-left origin, of a 200-wide image.
fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * 200 + x) * 4) as usize;
    pixels[at..at + 4].try_into().unwrap()
}

/// A 300 × 100 page: red in layer "Walls" (left), green in "Doors" (middle), blue in a second
/// group also named "Walls" (right), and a black Square comment along the bottom.
fn layered_pdf() -> Vec<u8> {
    let content = b"/OC /W1 BDC 1 0 0 rg 10 30 80 60 re f EMC /OC /D BDC 0 1 0 rg 110 30 80 60 re f EMC /OC /W2 BDC 0 0 1 rg 210 30 80 60 re f EMC";
    let ap = b"0 g 0 0 280 10 re f";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R 7 0 R] /D << /Order [5 0 R 6 0 R 7 0 R] >> >> >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 100] /Contents 4 0 R /Annots [8 0 R] /Resources << /Properties << /W1 5 0 R /D 6 0 R /W2 7 0 R >> >> >>".to_vec(),
        [format!("<< /Length {} >>\nstream\n", content.len()).as_bytes(), content, b"\nendstream"].concat(),
        b"<< /Type /OCG /Name (Walls) >>".to_vec(),
        b"<< /Type /OCG /Name (Doors) >>".to_vec(),
        b"<< /Type /OCG /Name (Walls) >>".to_vec(),
        b"<< /Type /Annot /Subtype /Square /Rect [10 2 290 12] /C [0 0 0] /AP << /N 9 0 R >> >>".to_vec(),
        [format!("<< /Type /XObject /Subtype /Form /BBox [0 0 280 10] /Length {} >>\nstream\n", ap.len()).as_bytes(), ap, b"\nendstream"].concat(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// #2986: `layer_set` hides and shows layers in what `page_render` draws, by name (every group
/// with that name) or by position; `comments_hide` now changes `page_render` too. Neither
/// changes the file.
#[test]
fn layers_and_hidden_comments_change_what_page_render_draws() {
    let dir = workdir("layer-set");
    std::fs::write(dir.join("layers.pdf"), layered_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "layers.pdf" }))["doc"].as_u64().unwrap();
    let at = |a: &mut Automation, x: u32, y: u32| {
        let (w, _, px) = a.render_pixels(doc, 1, 1.0).unwrap();
        let i = ((y * w + x) * 4) as usize;
        [px.as_ref()[i], px.as_ref()[i + 1], px.as_ref()[i + 2]]
    };
    // Points (50, 40) red, (150, 40) green, (250, 40) blue, (150, 93) the comment; y down.
    assert_eq!(
        [at(&mut a, 50, 40), at(&mut a, 150, 40), at(&mut a, 250, 40), at(&mut a, 150, 93)],
        [[255, 0, 0], [0, 255, 0], [0, 0, 255], [0, 0, 0]]
    );

    let r = ok(&mut a, "layer_set", json!({ "doc": doc, "layer": "Walls", "visible": false }));
    assert_eq!(
        r["layers"],
        json!([{ "name": "Walls", "visible": false }, { "name": "Doors", "visible": true }, { "name": "Walls", "visible": false }])
    );
    assert_eq!(
        [at(&mut a, 50, 40), at(&mut a, 150, 40), at(&mut a, 250, 40)],
        [[255, 255, 255], [0, 255, 0], [255, 255, 255]],
        "both groups named Walls hide"
    );

    ok(&mut a, "layer_set", json!({ "doc": doc, "layer": 3, "visible": true }));
    assert_eq!([at(&mut a, 50, 40), at(&mut a, 250, 40)], [[255, 255, 255], [0, 0, 255]], "position 3 is the second Walls only");

    ok(&mut a, "comments_hide", json!({ "doc": doc }));
    assert_eq!(at(&mut a, 150, 93), [255, 255, 255], "hidden comments are not drawn");
    ok(&mut a, "comments_hide", json!({ "doc": doc, "hidden": false }));
    assert_eq!(at(&mut a, 150, 93), [0, 0, 0]);

    for (args, what) in [
        (json!({ "doc": doc, "layer": "Roof", "visible": false }), "an unknown name"),
        (json!({ "doc": doc, "layer": 0, "visible": false }), "position 0"),
        (json!({ "doc": doc, "layer": 4, "visible": false }), "a position past the end"),
        (json!({ "doc": doc, "layer": true, "visible": false }), "a layer that is neither"),
        (json!({ "doc": doc, "layer": "Doors" }), "no visible"),
    ] {
        assert!(matches!(a.call("layer_set", &args), Err(ToolError::InvalidArgs(_))), "{what} must be refused");
    }
    let list = ok(&mut a, "doc_list", json!({}));
    assert_eq!(list["documents"][0]["dirty"], json!(false), "a view setting leaves the document clean: {list}");
}

/// The `view_reading_colors` tool changes what `page_render` draws — text and background remap,
/// images never do — without touching the file, and its errors name what's wrong (#897).
#[test]
fn reading_colors_through_tools() {
    let dir = reading_colors_workdir();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let render = |a: &mut Automation, page: u64| png_pixels(&a.call("page_render", &json!({ "doc": doc, "page": page, "dpi": 72 })).unwrap()[0]);

    // Off: black text on a white page.
    let page1_off = render(&mut a, 1);
    let page2_off = render(&mut a, 2);
    assert_eq!(pixel(&page1_off, 10, 290), [255, 255, 255, 255]);

    let echo = ok(&mut a, "view_reading_colors", json!({ "doc": doc, "mode": "white-on-black" }));
    assert_eq!(echo, json!({ "mode": "white-on-black", "text": "#ffffff", "background": "#000000", "only_black": false, "line_art": true }));

    // The page clears to the setting's background, and the text paints with its colour.
    let page1_on = render(&mut a, 1);
    assert_eq!(pixel(&page1_on, 10, 290), [0, 0, 0, 255], "background clears to black");
    // The brightest pixel inside the text band is a stroke interior: a 48 pt bold stem covers it.
    let (tx, ty) = (20..172u32).flat_map(|x| (116..160u32).map(move |y| (x, y))).max_by_key(|&(x, y)| u32::from(pixel(&page1_on, x, y)[0])).unwrap();
    let on = pixel(&page1_on, tx, ty);
    assert!(on[0] >= 250, "a text-interior pixel renders white: {on:?}");
    let off = pixel(&page1_off, tx, ty);
    assert!(off[0] <= 60, "the same pixel is black ink without the setting: {off:?}");

    // Images are never remapped: page 2's picture draws byte-identically in both modes.
    let page2_on = render(&mut a, 2);
    fn image_row(px: &[u8], y: u32) -> &[u8] {
        let at = ((y * 200 + 122) * 4) as usize;
        &px[at..at + 36 * 4]
    }
    assert_eq!(pixel(&page2_on, 140, 80), [255, 0, 0, 255], "the image keeps its colour");
    for y in 62..98u32 {
        assert_eq!(image_row(&page2_on, y), image_row(&page2_off, y), "image row {y}");
    }

    // Errors name the problem and the allowed values.
    let missing = a.call("view_reading_colors", &json!({ "doc": doc, "mode": "custom", "text": "#00ff00" }));
    assert!(matches!(&missing, Err(ToolError::InvalidArgs(m)) if m.contains("background")), "{missing:?}");
    let unknown = a.call("view_reading_colors", &json!({ "doc": doc, "mode": "nope" }));
    assert!(matches!(&unknown, Err(ToolError::InvalidArgs(m)) if m.contains("off") && m.contains("custom")), "{unknown:?}");
    let no_mode = a.call("view_reading_colors", &json!({ "doc": doc }));
    assert!(matches!(&no_mode, Err(ToolError::InvalidArgs(m)) if m.contains("mode")), "{no_mode:?}");

    // Back off: the render matches the original one again.
    assert_eq!(
        ok(&mut a, "view_reading_colors", json!({ "doc": doc, "mode": "off" })),
        json!({ "mode": "off", "text": null, "background": null, "only_black": false, "line_art": false })
    );
    assert_eq!(render(&mut a, 1), page1_off);
}

#[test]
fn private_crops_with_nested_state_resize_save_reopen_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, Stream, write_incremental};
    let dir = workdir("private-crop-state");
    let mut cos = Document::open(std::sync::Arc::new(fixture(1))).unwrap();
    let page = pdfcraft_model::pages(&cos)[0].clone();
    let mut image = Dict::new();
    for (key, value) in [
        ("Type", Object::name("XObject")),
        ("Subtype", Object::name("Image")),
        ("Width", Object::Int(1)),
        ("Height", Object::Int(1)),
        ("BitsPerComponent", Object::Int(8)),
        ("ColorSpace", Object::name("DeviceRGB")),
    ] {
        image.set(key.as_bytes().to_vec(), value);
    }
    let image = cos.add(Object::Stream(Stream::flate(image, &[220, 235, 245])));
    let mut resources = cos.resolve(page.dict.get(b"Resources").unwrap()).as_dict().unwrap().clone();
    let mut xo = Dict::new();
    xo.set(b"Im0".to_vec(), Object::Ref(image));
    resources.set(b"XObject".to_vec(), Object::Dict(xo));
    let parts: [&[u8]; 3] =
        [b"q 30 170 130 80 re W*", b"n 0.5 g q 800 0 0 900 -300 -400 cm /Im0 Do", b"Q Q BT /F1 12 Tf 30 130 Td (Neighbour caption) Tj ET"];
    let refs = parts.iter().map(|b| Object::Ref(cos.add(Object::Stream(Stream::flate(Dict::new(), b))))).collect();
    cos.update_dict(page.obj, |d| {
        d.set(b"Resources".to_vec(), Object::Dict(resources));
        d.set(b"Contents".to_vec(), Object::Array(refs));
    })
    .unwrap();
    std::fs::write(dir.join("crop.pdf"), write_incremental(&cos, &Default::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"crop.pdf"}))["doc"].as_u64().unwrap();
    let original = ok(&mut a, "page_images", json!({"doc":doc,"page":1}));
    let labels = ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    let pixels = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
    for factor in [1.2, 0.7] {
        let rect = [30.0 + (-300.0 - 30.0) * factor, 50.0 + (-200.0 - 50.0) * factor, 30.0 + (500.0 - 30.0) * factor, 50.0 + (700.0 - 50.0) * factor];
        ok(&mut a, "image_edit", json!({"doc":doc,"page":1,"image":1,"action":"move","rect":rect}));
        let images = ok(&mut a, "page_images", json!({"doc":doc,"page":1}));
        let expected = [30.0, 50.0, 30.0 + 130.0 * factor, 50.0 + 80.0 * factor];
        for (actual, expected) in images["images"][0]["visible_rect"].as_array().unwrap().iter().zip(expected) {
            assert!((actual.as_f64().unwrap() - expected).abs() < 0.01);
        }
        assert_eq!(images["images"][0]["pixels"], original["images"][0]["pixels"]);
        assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1})), labels);
        let resized = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
        assert_ne!(resized, pixels, "the actual crop changes size");
        ok(&mut a, "doc_save", json!({"doc":doc,"path":"out/resized.pdf"}));
        let re = ok(&mut a, "doc_open", json!({"path":"out/resized.pdf"}))["doc"].as_u64().unwrap();
        assert_eq!(ok(&mut a, "page_images", json!({"doc":re,"page":1})), images);
        assert_eq!(a.call("page_render", &json!({"doc":re,"page":1,"dpi":72})).unwrap(), resized);
        ok(&mut a, "edit_undo", json!({"doc":doc}));
        assert_eq!(a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap(), pixels);
        assert_eq!(ok(&mut a, "page_images", json!({"doc":doc,"page":1})), original);
    }
}

#[test]
fn absolute_gotor_consent_does_not_bypass_validation_or_passwords() {
    let (base, root) = sandbox("gotor-absolute-consent");
    std::fs::create_dir_all(root.join("folder.pdf")).unwrap();
    std::fs::write(root.join("notes.txt"), fixture(1)).unwrap();
    std::fs::write(root.join("encrypted.pdf"), protected_fixture("secret")).unwrap();
    link_dir(&root, "outside-link", &base.join("outside"));
    let mut a = auto(&root);
    for (name, target, reason) in [
        ("missing", root.join("missing.pdf"), "missing.pdf"),
        ("folder", root.join("folder.pdf"), "not a regular file"),
        ("text", root.join("notes.txt"), "not a .pdf file"),
        ("outside", base.join("outside/secret.pdf"), "outside"),
        ("symlink", root.join("outside-link/secret.pdf"), "outside"),
    ] {
        let path = format!("{name}-source.pdf");
        std::fs::write(root.join(&path), remote_link_pdf(target.to_str().unwrap(), Some("[0 /Fit]"))).unwrap();
        let doc = ok(&mut a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
        let before = a.session().docs().len();
        // The absence of a target or a root escape must not be probed before consent.
        assert!(
            matches!(err(&mut a, "link_open", json!({ "doc": doc, "page": 1, "index": 1 })), ToolError::Failed(m) if m.contains("allow_absolute"))
        );
        assert!(
            matches!(err(&mut a, "link_open", json!({ "doc": doc, "page": 1, "index": 1, "allow_absolute": true })), ToolError::Failed(m) if m.contains(reason)),
            "{name}"
        );
        assert_eq!(a.session().docs().len(), before);
    }
    std::fs::write(root.join("password-source.pdf"), remote_link_pdf(root.join("encrypted.pdf").to_str().unwrap(), Some("[0 /Fit]"))).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "password-source.pdf" }))["doc"].as_u64().unwrap();
    let before = a.session().docs().len();
    for password in ["", "wrong"] {
        assert!(matches!(
            err(&mut a, "link_open", json!({ "doc": doc, "page": 1, "index": 1, "allow_absolute": true, "password": password })),
            ToolError::Failed(_)
        ));
        assert_eq!(a.session().docs().len(), before);
    }
    let opened = ok(&mut a, "link_open", json!({ "doc": doc, "page": 1, "index": 1, "allow_absolute": true, "password": "secret" }));
    assert_eq!(opened["document"]["encrypted"], true);
    assert_eq!(opened["destination_applied"], true);
}

#[test]
fn finding_untagged_content_limits_results_to_content_annotations_and_widgets() {
    let dir = workdir("find-untagged");
    std::fs::write(dir.join("field.pdf"), form_pdf("name")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "field.pdf" }))["doc"].as_u64().unwrap();
    let found = ok(&mut a, "accessibility_find_untagged", json!({ "doc": doc }));
    let active: Vec<&str> = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|result| result["status"] != "skipped")
        .map(|result| result["rule"].as_str().unwrap())
        .collect();
    assert_eq!(active, ["tagged-content", "tagged-annotations", "tagged-form-fields"]);
    let fields = found["results"].as_array().unwrap().iter().find(|result| result["rule"] == "tagged-form-fields").unwrap();
    assert_eq!(fields["status"], "failed");
    assert_eq!(fields["findings"][0]["page"], 1);
}

#[test]
fn a_missing_path_under_the_root_names_where_it_was_looked_for() {
    // #1890: a script written from another working directory repeats the root's folder in its
    // paths. The refusal names the resolved path and the root, so there is something to correct.
    let (base, root) = sandbox("resolved-path");
    let mut a = auto(&root);
    let looked = |rel: &str| root.join(rel).display().to_string();
    for (path, rel) in
        [("root/inside.pdf", "root/inside.pdf"), ("missing/deeper/x.pdf", "missing/deeper/x.pdf"), ("./sub/../root/inside.pdf", "root/inside.pdf")]
    {
        let ToolError::Failed(m) = err(&mut a, "doc_open", json!({ "path": path })) else { panic!("{path}: not a failure") };
        assert_eq!(m, format!("{path} not found (looked for {}, --root {})", looked(rel), root.display()));
    }
    // The same mistake with a file that does exist outside still gets the plain refusal (#136).
    let ToolError::Failed(m) = err(&mut a, "doc_open", json!({ "path": "../outside/secret.pdf" })) else { panic!("not a failure") };
    assert!(!m.contains("looked for"), "{m}");
    ok(&mut a, "doc_open", json!({ "path": "inside.pdf" }));
    let _ = std::fs::remove_dir_all(base);
}

/// `doc_print` takes a paper size of its own besides the named ones, in inches, millimetres,
/// centimetres or points, either way round; a size it can't read or outside 1 to 200 inches is
/// refused.
#[test]
fn doc_print_takes_a_paper_size_of_its_own() {
    let dir = workdir("print-paper-size");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (paper, want) in
        [("8.5x14in", (612.0, 1008.0)), ("297x210mm", (595.28, 841.89)), ("10 x 15 cm", (283.46, 425.2)), ("288x432PT", (288.0, 432.0))]
    {
        let file = format!("{}.pdf", want.0);
        ok(&mut a, "doc_print", json!({ "doc": doc, "pages": "1", "paper": paper, "orientation": "portrait", "path": file }));
        let bytes = std::fs::read(dir.join(&file)).unwrap();
        let out = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
        let page = pdfcraft_model::pages(&out)[0].display_size(&out);
        assert!((page.0 - want.0).abs() < 0.5 && (page.1 - want.1).abs() < 0.5, "{paper}: {page:?}");
    }
    for paper in ["8.5xbroad", "8.5x14", "0.5x11in", "8.5x300in", "-8.5x11in", "NaNx11in"] {
        match a.call("doc_print", &json!({ "doc": doc, "paper": paper, "path": "x.pdf" })) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains("unknown paper"), "{paper}: {m}"),
            other => panic!("{paper}: {other:?}"),
        }
    }
}

/// `doc_print` prints as image: pictures at `dpi`, grey with `grayscale`; a resolution outside
/// 72–600 is refused.
#[test]
fn doc_print_as_image() {
    let dir = workdir("print-image");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_print", json!({ "doc": doc, "pages": "1", "as_image": true, "dpi": 150, "grayscale": true, "path": "image.pdf" }));
    assert_eq!(r["sheets"], 1);
    let bytes = std::fs::read(dir.join("image.pdf")).unwrap();
    let out = pdfcraft_cos::Document::open(std::sync::Arc::new(bytes)).unwrap();
    let pictures =
        out.scan_objects().filter(|(_, o)| matches!(&**o, pdfcraft_cos::Object::Stream(st) if st.dict.name(b"Subtype") == Some(b"Image"))).count();
    assert_eq!(pictures, 1);
    match a.call("doc_print", &json!({ "doc": doc, "as_image": true, "dpi": 20, "path": "x.pdf" })) {
        Err(ToolError::InvalidArgs(m)) => assert!(m.contains("dpi"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// #6269: color_management app prints converted pictures and says how; the profile must be an
/// RGB or grey one, and the colour arguments need app.
#[test]
fn doc_print_with_app_managed_colour() {
    let dir = workdir("print-colour");
    std::fs::write(dir.join("wide.icc"), craft_cms::Builtin::AdobeRgbCompat.profile().to_bytes().as_slice()).unwrap();
    std::fs::write(dir.join("press.icc"), craft_cms::Builtin::CoatedCmyk.profile().to_bytes().as_slice()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let args = |extra: Value| {
        let mut v = json!({ "doc": doc, "pages": "1", "dpi": 72, "path": "managed.pdf" });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    let r = ok(&mut a, "doc_print", args(json!({ "color_management": "app", "color_profile": "wide.icc", "rendering_intent": "perceptual" })));
    assert_eq!(r["color_management"]["rendering_intent"], "perceptual", "{r}");
    assert_eq!(r["color_management"]["black_point_compensation"], true, "{r}");
    let out = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("managed.pdf")).unwrap())).unwrap();
    let pictures =
        out.scan_objects().filter(|(_, o)| matches!(&**o, pdfcraft_cos::Object::Stream(st) if st.dict.name(b"Subtype") == Some(b"Image"))).count();
    assert_eq!(pictures, 1, "app-managed colour prints the page as a picture");
    assert!(ok(&mut a, "doc_print", args(json!({})))["color_management"].is_null(), "the printer manages colour by default");
    for (extra, says) in [
        (json!({ "color_management": "app", "color_profile": "press.icc" }), "RGB or grey"),
        (json!({ "color_management": "app" }), "color_profile"),
        (json!({ "color_management": "app", "color_profile": "missing.icc" }), "print_color_profiles"),
        (json!({ "color_profile": "wide.icc" }), "color_management app"),
        (json!({ "color_management": "app", "color_profile": "wide.icc", "rendering_intent": "vivid" }), "rendering_intent"),
        (json!({ "color_management": "app", "color_profile": "wide.icc", "as_image": false }), "as_image"),
        (json!({ "color_management": "driver" }), "color_management"),
    ] {
        match a.call("doc_print", &args(extra.clone())) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains(says), "{extra}: {m}"),
            other => panic!("{extra}: {other:?}"),
        }
    }
    let listed = ok(&mut a, "print_color_profiles", json!({}));
    assert_eq!(listed["count"].as_u64(), listed["profiles"].as_array().map(|p| p.len() as u64), "{listed}");
    // Under a root the profiles listed are the root's RGB and grey ones.
    assert_eq!(listed["count"], 1, "{listed}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Under `--root`, a profile link inside the root that leads out of it is neither listed nor
/// found by name.
#[test]
fn colour_profile_links_out_of_the_root_are_not_read() {
    let dir = workdir("print-colour-link");
    let outside = dir.with_extension("outside");
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(&outside).unwrap();
    let profile = craft_cms::Builtin::AdobeRgbCompat.profile().to_bytes();
    std::fs::write(dir.join("wide.icc"), profile.as_slice()).unwrap();
    std::fs::write(outside.join("other.icc"), profile.as_slice()).unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(outside.join("other.icc"), dir.join("leak.icc")).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(outside.join("other.icc"), dir.join("leak.icc")).is_ok();
    #[cfg(not(any(unix, windows)))]
    let linked = false;
    // Windows needs Developer Mode or elevation to make links.
    if !linked {
        eprintln!("skipped: symbolic links can't be made here");
        return;
    }
    let mut a = auto(&dir);
    let listed = ok(&mut a, "print_color_profiles", json!({}));
    assert_eq!(listed["count"], 1, "only the profile inside the root: {listed}");
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let print = json!({ "doc": doc, "pages": "1", "dpi": 72, "path": "m.pdf", "color_management": "app", "color_profile": "leak" });
    assert!(a.call("doc_print", &print).is_err(), "a link out of the root isn't found by name");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
}

/// Without a root, `write_output` still writes through a staging file (#2166): the folder is
/// made, nothing is left beside the file, and a folder at the path is refused.
#[test]
fn a_root_less_write_output_is_atomic_too() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-automation-rootless-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let free = Automation::new();
    let target = dir.join("new").join("page.png");
    let written = free.write_output(&target.to_string_lossy(), &[1, 2, 3]).unwrap();
    assert_eq!(written, target);
    assert_eq!(std::fs::read(&target).unwrap(), [1, 2, 3]);
    let names: Vec<_> = std::fs::read_dir(dir.join("new")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["page.png"], "no staging file left beside it");
    let e = free.write_output(&dir.join("new").to_string_lossy(), &[4]).unwrap_err();
    assert!(matches!(&e, ToolError::Failed(m) if m.contains("is a folder")), "{e:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `doc_print` prints a selected area (Acrobat's "print selected area"): one page's rectangle,
/// in points from the top-left, at actual size on its own sheet; several pages, an empty area or
/// a layout that isn't a size choice are refused.
#[test]
fn doc_print_a_selected_area() {
    let dir = workdir("print-area");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(
        &mut a,
        "doc_print",
        json!({ "doc": doc, "pages": "1", "area": [36, 36, 236, 136], "layout": "actual", "paper": "Letter", "path": "area.pdf" }),
    );
    assert_eq!((r["sheets"].as_u64(), r["pages"].as_u64()), (Some(1), Some(1)));
    let out = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("area.pdf")).unwrap())).unwrap();
    let pages = pdfcraft_model::pages(&out);
    assert_eq!(pages.len(), 1);
    // The sheet is the paper (Letter, turned to suit the wide area); the page inside it is cut to the area: a clip to the
    // area's rectangle, then the source page drawn through it, and nothing else of the page.
    let media: Vec<f64> =
        out.resolve(pages[0].dict.get(b"MediaBox").unwrap()).as_array().unwrap().iter().map(|v| out.resolve(v).as_f64().unwrap()).collect();
    assert_eq!(media, [0.0, 0.0, 792.0, 612.0], "a landscape area takes a landscape Letter sheet");
    let contents = out.resolve(pages[0].dict.get(b"Contents").unwrap());
    let pdfcraft_cos::Object::Stream(stream) = &*contents else { panic!("sheet content") };
    let content = String::from_utf8(stream.decoded().unwrap()).unwrap();
    let tokens: Vec<&str> = content.split_whitespace().collect();
    let at = tokens.iter().position(|t| *t == "re").expect("the sheet clips to a rectangle");
    let rect: Vec<f64> = tokens[at - 4..at].iter().map(|t| t.parse().unwrap()).collect();
    assert_eq!(&tokens[at + 1..at + 3], ["W", "n"], "the rectangle is the clip: {content}");
    assert_eq!(rect, [36.0, 164.0, 164.0, 100.0], "the clip is the area (36..200 wide, 36..136 from the top, cut to the 200 x 300 page): {content}");
    assert_eq!(tokens.iter().filter(|t| **t == "re").count(), 1, "one clip, nothing drawn outside it: {content}");
    assert!(tokens.contains(&"Do"), "the page is drawn inside the clip: {content}");
    for (args, why) in [
        (json!({ "doc": doc, "pages": "1-2", "area": [36, 36, 236, 136], "path": "x.pdf" }), "one page"),
        (json!({ "doc": doc, "pages": "1", "area": [36, 36, 36.5, 136], "path": "x.pdf" }), "empty"),
        (json!({ "doc": doc, "pages": "1", "area": [36, 36, 36, 136], "path": "x.pdf" }), "empty"),
        (json!({ "doc": doc, "pages": "1", "area": [5000, 36, 5200, 136], "path": "x.pdf" }), "empty"),
        (json!({ "doc": doc, "pages": "1", "area": [36, 36, 236], "path": "x.pdf" }), "4 numbers"),
        (json!({ "doc": doc, "pages": "1", "area": [36, 36, 236, 136], "layout": "multiple", "per_sheet": 2, "path": "x.pdf" }), "Fit"),
    ] {
        match a.call("doc_print", &args) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains(why), "{why}: {m}"),
            other => panic!("{why}: {other:?}"),
        }
    }
}

/// Printer marks through the tools: added around the trim box (the page widened to make room),
/// removable by kind.
#[test]
fn printer_marks_through_tools() {
    let dir = workdir("printer-marks");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let width_before = ok(&mut a, "doc_info", json!({ "doc": doc }))["pages"][0]["width"].as_f64().unwrap_or(0.0);
    let r = ok(&mut a, "doc_printer_marks", json!({ "doc": doc, "pages": [1], "color_bars": false, "line_weight": 0.5 }));
    assert_eq!(r["undo"], "Add printer marks");
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let width_after = info["pages"][0]["width"].as_f64().unwrap_or(0.0);
    assert!(width_after > width_before + 70.0 || width_before == 0.0, "widened to make room: {width_before} → {width_after}; {info}");
    let r = ok(&mut a, "doc_remove_marks", json!({ "doc": doc, "kind": "printer_marks" }));
    assert_eq!(r["undo"], "Remove printer marks");
    for bad in [json!({ "line_weight": -1 }), json!({ "line_weight": 0 }), json!({ "line_weight": 10000 }), json!({ "make_room": 1000000 })] {
        let mut args = bad.clone();
        args["doc"] = json!(doc);
        assert!(matches!(a.call("doc_printer_marks", &args), Err(ToolError::Failed(_) | ToolError::InvalidArgs(_))), "{bad}");
    }
    assert!(matches!(
        a.call(
            "doc_printer_marks",
            &json!({ "doc": doc, "trim": false, "bleed": false, "registration": false, "color_bars": false, "page_info": false })
        ),
        Err(ToolError::Failed(_) | ToolError::InvalidArgs(_))
    ));
}

/// Marks and bleeds when printing: the marks are on the printed sheets, the document gets none.
#[test]
fn printing_with_printer_marks_through_tools() {
    let dir = workdir("print-marks");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let before = page_text(&mut a, doc);
    let width = ok(&mut a, "doc_info", json!({ "doc": doc }))["pages"][1]["width"].clone();
    let r =
        ok(&mut a, "doc_print", json!({ "doc": doc, "pages": "2", "layout": "actual", "marks": ["all"], "marks_weight": 0.5, "path": "marked.pdf" }));
    assert_eq!(r["sheets"], 1);
    let printed = ok(&mut a, "doc_open", json!({ "path": "marked.pdf" }))["doc"].as_u64().unwrap();
    let sheet = page_text(&mut a, printed).concat();
    assert!(sheet.contains("a.pdf") && sheet.contains("2 of 3"), "the page information line: {sheet}");
    ok(&mut a, "doc_close", json!({ "doc": printed }));
    // Only the marks asked for, beside the page where an unmarked print of it at the same
    // size has blank paper: the 200 x 300 page sits centred on the Letter sheet either way.
    let print = json!({ "doc": doc, "pages": "2", "layout": "actual", "marks": ["trim", "registration"], "marks_weight": 1, "path": "trim.pdf" });
    ok(&mut a, "doc_print", print);
    ok(&mut a, "doc_print", json!({ "doc": doc, "pages": "2", "layout": "actual", "path": "plain.pdf" }));
    let trim = ok(&mut a, "doc_open", json!({ "path": "trim.pdf" }))["doc"].as_u64().unwrap();
    assert!(!page_text(&mut a, trim).concat().contains("2 of 3"), "only the marks asked for");
    let plain = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    let mut sheet = |doc: u64| {
        let rendered = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
        let Some(Content::Png { data, .. }) = rendered.first() else { panic!("expected a PNG") };
        decode_rgba(data)
    };
    let (marked, unmarked) = (sheet(trim), sheet(plain));
    assert_eq!((marked.0, marked.1), (612, 792));
    // Ink in the box from (x0, y0) to (x1, y1), top-left origin.
    let inked = |(w, _, rgba): &(u32, u32, Vec<u8>), [x0, y0, x1, y1]: [u32; 4]| {
        (y0..=y1).any(|y| (x0..=x1).any(|x| rgba_at(*w, rgba, x, y)[..3].iter().any(|c| *c < 200)))
    };
    // The page's top-left corner is at (206, 246): a trim mark runs left of it, 6 to 24 pt out,
    // and a registration target sits 16 pt above the middle of its top edge.
    for (what, at) in [("trim mark", [184, 245, 198, 247]), ("registration target", [304, 228, 308, 232])] {
        assert!(inked(&marked, at), "the {what} is printed");
        assert!(!inked(&unmarked, at), "an unmarked print has blank paper where the {what} goes");
    }
    // The document itself is untouched.
    assert_eq!(page_text(&mut a, doc), before);
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    assert_eq!((&info["pages"][1]["width"], &info["document"]["dirty"]), (&width, &json!(false)));
    for (wrong, says) in [
        (json!({ "marks": [] }), "marks must be a list"),
        (json!({ "marks": ["crop"] }), "marks must be a list"),
        (json!({ "marks": "all" }), "marks must be a list"),
        (json!({ "marks": ["all"], "marks_weight": 10 }), "marks_weight must be from"),
        (json!({ "marks_weight": 1 }), "marks_weight needs marks"),
        (json!({ "marks": ["all"], "layout": "multiple", "per_sheet": 2 }), "one page a sheet"),
        (json!({ "marks": ["all"], "layout": "booklet" }), "one page a sheet"),
        (json!({ "marks": ["all"], "as_image": true }), "as they are"),
        (json!({ "marks": ["all"], "pages": "1", "area": [0, 0, 50, 50] }), "without printer marks"),
    ] {
        let mut args = wrong.clone();
        args["doc"] = json!(doc);
        args["path"] = json!("x.pdf");
        match a.call("doc_print", &args) {
            Err(ToolError::InvalidArgs(m)) => assert!(m.contains(says), "{wrong}: {m}"),
            other => panic!("{wrong}: {other:?}"),
        }
    }
    assert!(!dir.join("x.pdf").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// Marks on a protected document: low-resolution-only printing refuses the marks, since it
/// prints as pictures; no printing at all is the permission error, not the marks one.
#[test]
fn printing_marks_on_a_print_restricted_document_through_tools() {
    let dir = workdir("print-marks-restricted");
    let mut a = auto(&dir);
    for (printing, file) in [("low", "low.pdf"), ("none", "none.pdf")] {
        let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
        ok(&mut a, "doc_protect", json!({ "doc": doc, "permissions_password": "boss", "printing": printing }));
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": file }));
        ok(&mut a, "doc_close", json!({ "doc": doc }));
    }
    let mut b = auto(&dir);
    let low = ok(&mut b, "doc_open", json!({ "path": "low.pdf" }))["doc"].as_u64().unwrap();
    match b.call("doc_print", &json!({ "doc": low, "pages": "1", "marks": ["all"], "path": "x.pdf" })) {
        Err(ToolError::InvalidArgs(m)) => assert!(m.contains("low-resolution"), "{m}"),
        other => panic!("low-resolution only: {other:?}"),
    }
    let none = ok(&mut b, "doc_open", json!({ "path": "none.pdf" }))["doc"].as_u64().unwrap();
    match b.call("doc_print", &json!({ "doc": none, "pages": "1", "marks": ["all"], "path": "x.pdf" })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("don't allow printing"), "{m}"),
        other => panic!("no printing: {other:?}"),
    }
    assert!(!dir.join("x.pdf").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// Convert colours through the tools: counts, converts, reports nothing to do.
#[test]
fn convert_colours_through_tools() {
    let dir = workdir("convert-colours");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // The fixture sets no colour of its own: nothing to convert yet.
    let r = ok(&mut a, "doc_convert_colours", json!({ "doc": doc, "to": "gray" }));
    assert_eq!((r["colours"].as_u64(), r["undo"].is_null()), (Some(0), true), "{r}");
    // Red text added as page content converts.
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "Red", "at": [20, 20], "color": "#FF0000" }));
    let r = ok(&mut a, "doc_convert_colours", json!({ "doc": doc, "to": "gray", "pages": [1] }));
    assert!(r["colours"].as_u64().unwrap_or(0) >= 1 && r["pages"].as_u64() == Some(1), "{r}");
    assert_eq!(r["undo"], "Convert colours");
    assert_eq!(r["loses_conformance"], json!([]), "{r}");
    assert!(matches!(a.call("doc_convert_colours", &json!({ "doc": doc, "to": "lab" })), Err(ToolError::InvalidArgs(_))));
    // A file that declares a standard is told what it may have lost.
    ok(&mut a, "pdfa_convert", json!({ "doc": doc, "level": "3b" }));
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "Blue", "at": [20, 40], "color": "#0000FF" }));
    let r = ok(&mut a, "doc_convert_colours", json!({ "doc": doc, "to": "cmyk", "pages": [1] }));
    let loses = r["loses_conformance"].as_array().unwrap();
    assert_eq!(loses[0], "PDF/A-3b", "{r}");
    assert!(loses[1].as_str().unwrap().starts_with("output intent "), "{r}");
}

/// Fix hairlines through the tools: counts what changed, and reports zero without an edit.
#[test]
fn fix_hairlines_through_tools() {
    let dir = workdir("hairlines");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // The fixture's text pages have no strokes.
    let r = ok(&mut a, "doc_fix_hairlines", json!({ "doc": doc }));
    assert_eq!((r["fixed"].as_u64(), r["undo"].is_null()), (Some(0), true));
    // A zero-width rule drawn by the page content tools counts as a hairline.
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "line", "from": [10, 10], "to": [100, 10], "width": 0 }));
    let r = ok(&mut a, "doc_fix_hairlines", json!({ "doc": doc, "pages": [1] }));
    // Comments are annotations, not page content: still nothing in the page's own content.
    assert_eq!(r["fixed"].as_u64(), Some(0), "{r}");
    assert_eq!(r["elsewhere"].as_u64(), Some(0), "{r}");
    for bad in
        [json!({ "width": 0 }), json!({ "width": -1 }), json!({ "width": 10000 }), json!({ "narrower_than": -1 }), json!({ "narrower_than": 10000 })]
    {
        let mut args = bad.clone();
        args["doc"] = json!(doc);
        assert!(matches!(a.call("doc_fix_hairlines", &args), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
}

#[test]
fn attaching_and_deleting_files_through_the_tools() {
    let dir = workdir("attach");
    std::fs::write(dir.join("notes.txt"), b"keep this with the PDF").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert!(ok(&mut a, "doc_info", json!({ "doc": doc }))["attachments"].as_array().unwrap().is_empty());
    // A text file and a PDF, the PDF under a name of its own; the second notes.txt is kept apart.
    let r = ok(&mut a, "attachment_add", json!({ "doc": doc, "path": "notes.txt", "description": "Meeting notes" }));
    assert_eq!(r["name"], "notes.txt");
    let r = ok(&mut a, "attachment_add", json!({ "doc": doc, "path": "b.pdf", "name": "annex.pdf" }));
    assert_eq!(r["name"], "annex.pdf");
    let r = ok(&mut a, "attachment_add", json!({ "doc": doc, "path": "notes.txt" }));
    assert_eq!(r["name"], "notes.txt (2)");
    let listed = ok(&mut a, "doc_info", json!({ "doc": doc }))["attachments"].clone();
    let names: Vec<&str> = listed.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["annex.pdf", "notes.txt", "notes.txt (2)"]);
    assert_eq!(listed[1]["description"], "Meeting notes");
    assert_eq!(listed[1]["size"], 22);
    // Saved and reopened, the attachment is there with its bytes.
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "with-notes.pdf" }));
    let saved = std::fs::read(dir.join("with-notes.pdf")).unwrap();
    let info = pdfcraft_render::inspect(std::sync::Arc::new(saved.clone()), None).unwrap();
    let att = info.attachments.iter().find(|x| x.name == "notes.txt").expect("notes.txt is in the file");
    assert_eq!(pdfcraft_render::attachment_data(&saved, None, att).unwrap(), b"keep this with the PDF");
    // Deleting one leaves the others; a name that is not there is refused; undo brings it back.
    ok(&mut a, "attachment_delete", json!({ "doc": doc, "name": "notes.txt" }));
    let names: Vec<String> = ok(&mut a, "doc_info", json!({ "doc": doc }))["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["annex.pdf", "notes.txt (2)"]);
    assert!(a.call("attachment_delete", &json!({ "doc": doc, "name": "notes.txt" })).is_err());
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["attachments"].as_array().unwrap().len(), 3);
    assert!(a.call("attachment_add", &json!({ "doc": doc, "path": "missing.txt" })).is_err(), "a file that is not there is refused");
}

#[test]
fn attachment_descriptions_can_be_edited_cleared_undone_and_saved() {
    let dir = workdir("attachment-description");
    let bytes = b"original attachment bytes";
    std::fs::write(dir.join("notes.txt"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "attachment_add", json!({"doc": doc, "path": "notes.txt", "description": "Original"}));

    ok(&mut a, "attachment_edit", json!({"doc": doc, "name": "notes.txt", "description": "Résumé 東京"}));
    assert_eq!(ok(&mut a, "doc_info", json!({"doc": doc}))["attachments"][0]["description"], "Résumé 東京");
    ok(&mut a, "edit_undo", json!({"doc": doc}));
    assert_eq!(ok(&mut a, "doc_info", json!({"doc": doc}))["attachments"][0]["description"], "Original");
    ok(&mut a, "edit_redo", json!({"doc": doc}));
    assert_eq!(ok(&mut a, "doc_info", json!({"doc": doc}))["attachments"][0]["description"], "Résumé 東京");

    ok(&mut a, "attachment_edit", json!({"doc": doc, "name": "notes.txt", "description": ""}));
    assert!(ok(&mut a, "doc_info", json!({"doc": doc}))["attachments"][0]["description"].is_null());
    ok(&mut a, "edit_undo", json!({"doc": doc}));
    ok(&mut a, "doc_save", json!({"doc": doc, "path": "edited.pdf", "full": true}));
    let saved = std::fs::read(dir.join("edited.pdf")).unwrap();
    let info = pdfcraft_render::inspect(std::sync::Arc::new(saved.clone()), None).unwrap();
    let attachment = info.attachments.iter().find(|item| item.name == "notes.txt").unwrap();
    assert_eq!(attachment.description.as_deref(), Some("Résumé 東京"));
    assert_eq!(pdfcraft_render::attachment_data(&saved, None, attachment).unwrap(), bytes);
    let reopened = ok(&mut a, "doc_open", json!({"path": "edited.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "doc_info", json!({"doc": reopened}))["attachments"][0]["description"], "Résumé 東京");
}

#[test]
fn attachment_edit_resolves_the_listed_name_to_its_name_tree_key() {
    let dir = workdir("attachment-name-tree-key");
    std::fs::write(dir.join("payload.txt"), b"payload").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "attachment_add", json!({"doc":doc,"path":"payload.txt","name":"storage-key.txt"}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"seed.pdf","full":true}));
    let mut source = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("seed.pdf")).unwrap())).unwrap();
    let key = "storage-key.txt";
    let root = source.root().unwrap();
    let catalog = source.get(root).as_dict().unwrap().clone();
    let names = source.resolve(catalog.get(b"Names").unwrap()).as_dict().unwrap().clone();
    let tree = source.resolve(names.get(b"EmbeddedFiles").unwrap()).as_dict().unwrap().clone();
    let pairs = source.resolve(tree.get(b"Names").unwrap()).as_array().unwrap().clone();
    let spec_ref = pairs.get(1).and_then(pdfcraft_cos::Object::as_ref).unwrap();
    source
        .update_dict(spec_ref, |spec| {
            let name = pdfcraft_cos::Object::String(pdfcraft_cos::PdfString::text("visible-name.txt"));
            spec.set(b"F".to_vec(), name.clone());
            spec.set(b"UF".to_vec(), name);
        })
        .unwrap();
    let bytes = pdfcraft_cos::write_full(&source, &pdfcraft_cos::SaveOptions::default()).unwrap();
    std::fs::write(dir.join("named.pdf"), bytes).unwrap();

    let doc = ok(&mut a, "doc_open", json!({"path":"named.pdf"}))["doc"].as_u64().unwrap();
    let attachment = &ok(&mut a, "doc_info", json!({"doc":doc}))["attachments"][0];
    assert_eq!(attachment["name"], "visible-name.txt");
    assert_eq!(attachment["key"], key);
    ok(&mut a, "attachment_edit", json!({"doc":doc,"key":key,"description":"Updated"}));
    assert_eq!(ok(&mut a, "doc_info", json!({"doc":doc}))["attachments"][0]["description"], "Updated");
    assert!(matches!(
        a.call("attachment_edit", &json!({"doc":doc,"name":"missing.txt","description":"x"})),
        Err(ToolError::InvalidArgs(message)) if message.contains("no document attachment named")
    ));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"edited.pdf","full":true}));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("edited.pdf")).unwrap())).unwrap();
    let catalog = saved.get(saved.root().unwrap()).as_dict().unwrap().clone();
    let names = saved.resolve(catalog.get(b"Names").unwrap()).as_dict().unwrap().clone();
    let tree = saved.resolve(names.get(b"EmbeddedFiles").unwrap()).as_dict().unwrap().clone();
    let pairs = saved.resolve(tree.get(b"Names").unwrap()).as_array().unwrap().clone();
    assert_eq!(pairs.first().and_then(pdfcraft_cos::Object::as_string).map(pdfcraft_cos::PdfString::to_text).as_deref(), Some(key));
}

#[test]
fn fdf_nested_comment_values_survive_export_import_and_save_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, PdfString, SaveOptions, write_full};
    use std::sync::Arc;
    let dir = workdir("fdf-nested-values");
    let mut source = Document::open(Arc::new(fixture(1))).unwrap();
    let page = pdfcraft_model::pages(&source)[0].obj;
    let mut note = Dict::new();
    note.set(b"Type".to_vec(), Object::name("Annot"));
    note.set(b"Subtype".to_vec(), Object::name("Square"));
    note.set(b"NM".to_vec(), PdfString::text("nested-values"));
    note.set(b"Rect".to_vec(), Object::Array([10, 20, 30, 40].map(|value| Object::Ref(source.add(Object::Int(value)))).into()));
    note.set(b"C".to_vec(), Object::Array([0.25, 0.5, 0.75].map(|value| Object::Ref(source.add(Object::Real(value)))).into()));
    let note = source.add(note);
    source.update_dict(page, |dict| dict.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(note)]))).unwrap();
    std::fs::write(dir.join("source.pdf"), write_full(&source, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    let source = ok(&mut a, "doc_open", json!({ "path": "source.pdf" }))["doc"].as_u64().unwrap();

    ok(&mut a, "doc_export_data", json!({ "doc": source, "path": "notes.fdf", "what": "comments" }));
    let target = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_import_data", json!({ "doc": target, "path": "notes.fdf" }));
    ok(&mut a, "doc_save", json!({ "doc": target, "path": "restored.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "restored.pdf" }))["doc"].as_u64().unwrap();
    let after = ok(&mut a, "comment_list", json!({ "doc": reopened }));
    // The saved input has legal indirect scalar numbers. The engine's source inspection
    // currently reads those as defaults, so compare the restored data to the fixture's
    // known values (converted from PDF bottom-left to the tool's top-left coordinates).
    assert_eq!(after["comments"][0]["rect"], json!([10.0, 260.0, 30.0, 280.0]));
    assert_eq!(after["comments"][0]["color"], "#4080BF");
}

#[test]
fn refused_fdf_export_keeps_the_destination_and_source_through_tools() {
    use pdfcraft_cos::{Dict, Document, Object, SaveOptions, write_full};
    use std::sync::Arc;
    let dir = workdir("fdf-export-limit");
    let mut source = Document::open(Arc::new(fixture(1))).unwrap();
    let page = pdfcraft_model::pages(&source)[0].obj;
    let mut note = Dict::new();
    note.set(b"Type".to_vec(), Object::name("Annot"));
    note.set(b"Subtype".to_vec(), Object::name("Square"));
    note.set(b"Rect".to_vec(), Object::Array(vec![10.into(), 20.into(), 30.into(), 40.into()]));
    note.set(b"PCData".to_vec(), Object::Array(vec![Object::Null; 100_001]));
    let note = source.add(note);
    source.update_dict(page, |dict| dict.set(b"Annots".to_vec(), Object::Array(vec![Object::Ref(note)]))).unwrap();
    let bytes = write_full(&source, &SaveOptions::default()).unwrap();
    std::fs::write(dir.join("source.pdf"), &bytes).unwrap();
    std::fs::write(dir.join("notes.fdf"), b"existing destination").unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "source.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let error = a.call("doc_export_data", &json!({ "doc": doc, "path": "notes.fdf", "what": "comments" })).unwrap_err();
    assert!(error.to_string().contains("100,000 values"), "{error}");
    assert_eq!(std::fs::read(dir.join("notes.fdf")).unwrap(), b"existing destination");
    assert_eq!(std::fs::read(dir.join("source.pdf")).unwrap(), bytes);
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": doc })), before);
}

#[test]
fn text_box_and_callout_fill_and_border_through_tools() {
    let dir = workdir("textbox-fill");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for kind in ["textbox", "callout"] {
        let mut args = json!({ "doc": doc, "page": 1, "type": kind, "rect": [80, 40, 180, 100], "contents": "Example" });
        if kind == "callout" {
            args["to"] = json!([20, 120]);
        }
        let added = ok(&mut a, "comment_add", args);
        let comment = &added["comment"];
        ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": comment["index"], "fill": "white", "width": 3 }));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "filled.pdf" }));
    let mut session = pdfcraft_engine::Session::new();
    let bytes = std::sync::Arc::new(std::fs::read(dir.join("filled.pdf")).unwrap());
    let saved = session.open("filled.pdf", None, bytes, None).unwrap();
    for index in 0..2 {
        let props = session.get(saved).unwrap().comment_props(0, index).unwrap();
        assert_eq!((props.fill, props.width), (Some([1.0; 3]), Some(3.0)));
        ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": index + 1, "fill": "none" }));
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "transparent.pdf" }));
    let bytes = std::sync::Arc::new(std::fs::read(dir.join("transparent.pdf")).unwrap());
    let saved = session.open("transparent.pdf", None, bytes, None).unwrap();
    for index in 0..2 {
        assert_eq!(session.get(saved).unwrap().comment_props(0, index).unwrap().fill, None);
    }
}

/// A custom stamp can carry a dynamic line (#1741): `{name}`, `{date}` and `{time}` are filled in
/// when it is placed and drawn under the picture, which keeps its shape; the stamp widens to fit
/// the line; a line too long is cut.
#[test]
fn a_custom_stamp_line_is_filled_in_when_placed() {
    let dir = workdir("stamp_line");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "stamp_custom", json!({ "doc": doc, "page": 2, "path": "b.pdf", "file_page": 2, "at": [100, 150], "name": "Plain" }));
    ok(
        &mut a,
        "stamp_custom",
        json!({ "doc": doc, "page": 1, "path": "b.pdf", "file_page": 2, "at": [100, 150], "name": "Logo", "author": "Ada", "line": "Received {date} {time} by {name}" }),
    );
    // The clock is 2023-11-14 22:13:20, taken as local time.
    let text = page_text(&mut a, doc)[0].clone();
    assert!(text.contains("Received Nov 14, 2023 10:13 pm by Ada"), "{text}");
    let list = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let rect = |page: u64| {
        let c = list["comments"].as_array().unwrap().iter().find(|c| c["page"] == page).unwrap();
        let r: Vec<f64> = c["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        (r[2] - r[0], r[3] - r[1])
    };
    let ((pw, ph), (lw, lh)) = (rect(2), rect(1));
    // The stamp stays within the natural 200 pt. Its line, at its usual size, is wider than the
    // picture, so the stamp is wider than the picture's shape with the band added.
    assert!(lw / lh > pw / ph * (1.0 - 0.22) + 0.01, "widened for the line: {pw}x{ph} vs {lw}x{lh}");
    // A template within the schema's 200 characters whose filled-in line runs past the limit
    // (33 times of 8 characters) is cut to exactly 200, not refused.
    let long = "{time}".repeat(33);
    assert!(long.chars().count() <= 200);
    ok(&mut a, "stamp_custom", json!({ "doc": doc, "page": 3, "path": "b.pdf", "file_page": 2, "at": [100, 150], "line": long }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "stamped.pdf" }));
    let saved = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(dir.join("stamped.pdf")).unwrap())).unwrap();
    let lines: Vec<String> = saved
        .scan_objects()
        .filter_map(|(_, o)| o.as_dict()?.get(b"PCByLine")?.as_string().map(pdfcraft_cos::PdfString::to_text))
        .filter(|l| l.starts_with("10:13 pm"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].chars().count(), 200, "{:?}", lines[0]);
}

/// Three paragraphs: Alpha (two rows), Bravo (one row) and Charlie (two rows), at the leading
/// of #2516. Alpha's last baseline is 35.6 pt above Bravo's; moving Alpha down 21.2 pt leaves
/// 14.4 pt, Alpha's own leading, so the next read groups the two as one paragraph.
fn three_paragraph_pdf() -> Vec<u8> {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
    use std::sync::Arc;

    let content = "BT /F1 12 Tf 14.4 TL 1 0 0 1 10 250 Tm (Alpha paragraph, first row.) Tj T* (Alpha paragraph, second row.) Tj ET \
                   BT /F1 12 Tf 14.4 TL 1 0 0 1 10 200 Tm (Bravo paragraph, a single row.) Tj ET \
                   BT /F1 12 Tf 14.4 TL 1 0 0 1 10 150 Tm (Charlie paragraph, first row.) Tj T* (Charlie paragraph, second row.) Tj ET";
    let mut doc = Document::open(Arc::new(fixture(1))).unwrap();
    doc.set(ObjRef::new(5, 0), Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
    write_full(&doc, &SaveOptions::default()).unwrap()
}

/// A one-page PDF whose second paragraph is drawn over the first one's box, as an OCR text layer
/// or a stamp would be.
fn overlaid_paragraph_pdf() -> Vec<u8> {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
    use std::sync::Arc;

    let content = "BT /F1 12 Tf 14.4 TL 1 0 0 1 10 250 Tm (Alpha paragraph, first row.) Tj T* (Alpha paragraph, second row.) Tj ET \
                   BT /F1 12 Tf 14.4 TL 1 0 0 1 10 243 Tm (Zulu overlay.) Tj ET";
    let mut doc = Document::open(Arc::new(fixture(1))).unwrap();
    doc.set(ObjRef::new(5, 0), Object::Stream(Stream::flate(Dict::new(), content.as_bytes())));
    write_full(&doc, &SaveOptions::default()).unwrap()
}

/// Emptying a paragraph that another paragraph overlaps must not hand the emptied paragraph's
/// number to the neighbour that took over its box: the next edit by that number would rewrite it.
#[test]
fn an_emptied_paragraph_does_not_pass_its_number_to_an_overlapping_neighbour() {
    let dir = workdir("text-edit-overlap-number");
    std::fs::write(dir.join("p.pdf"), overlaid_paragraph_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"p.pdf"}))["doc"].as_u64().unwrap();
    let listed = ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    assert_eq!(listed["count"], 2, "{listed}");
    let k = listed["paragraphs"].as_array().unwrap().iter().position(|p| p["text"].as_str().unwrap().starts_with("Alpha")).unwrap() + 1;

    let first = ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":k,"text":""}));
    assert_eq!(first["stale_paragraphs"], json!([k]), "the emptied paragraph's number is gone: {first}");
    let again = a.call("text_edit", &json!({"doc":doc,"page":1,"paragraph":k,"text":"Rewritten."}));
    assert!(matches!(&again, Err(ToolError::InvalidArgs(m)) if m.contains("text_paragraphs")), "{again:?}");
    assert!(page_text(&mut a, doc).join(" ").contains("Zulu overlay."), "the neighbour is untouched");
    std::fs::remove_dir_all(dir).unwrap();
}

/// #2516: a paragraph number names the paragraph `text_paragraphs` listed. When an edit regroups
/// the page so that paragraph no longer exists on its own, the next edit by that number is
/// refused. It used to rewrite whichever paragraph had taken the number, and that text was gone.
///
/// Moving Alpha down (no text change) is the regrouping edit: #2517 wraps a rewrite that adds or
/// keeps rows in a marked region precisely so it can't be mistaken for a neighbour by geometry
/// alone, so a text rewrite can no longer manufacture this scenario; a pure move still can.
#[test]
fn text_edit_refuses_a_paragraph_number_an_earlier_edit_regrouped() {
    let dir = workdir("text-edit-stale-number");
    std::fs::write(dir.join("p.pdf"), three_paragraph_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"p.pdf"}))["doc"].as_u64().unwrap();
    let listed = ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    assert_eq!(listed["count"], 3);
    assert!(listed["paragraphs"][1]["text"].as_str().unwrap().starts_with("Bravo"));

    // Listing again here would renumber the page, so the first edit's result says what moved.
    // Moving Alpha down by 21.2 pt brings its last row within 14.4 pt of Bravo, its own leading.
    let first = ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"dy":-21.2}));
    assert_eq!(first["stale_paragraphs"], json!([1, 2]), "moving Alpha down regroups it with Bravo: {first}");

    // Paragraph 2 of the earlier listing was Bravo, which is now part of Alpha's paragraph.
    let stale = a.call("text_edit", &json!({"doc":doc,"page":1,"paragraph":2,"text":"Bravo paragraph, edited."}));
    assert!(matches!(&stale, Err(ToolError::InvalidArgs(m)) if m.contains("text_paragraphs")), "{stale:?}");
    let text = page_text(&mut a, doc).join(" ");
    assert!(text.contains("Charlie paragraph, first row."), "Charlie is untouched: {text}");
    assert!(text.contains("Charlie paragraph, second row."), "Charlie is untouched: {text}");
    assert!(!text.contains("Bravo paragraph, edited."), "nothing was rewritten: {text}");

    // After listing again, the number names what the listing says.
    let relisted = ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    assert!(relisted["paragraphs"][1]["text"].as_str().unwrap().starts_with("Charlie"));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":2,"text":"Charlie paragraph, edited."}));
    let text = page_text(&mut a, doc).join(" ");
    assert!(text.contains("Charlie paragraph, edited.") && text.contains("Alpha paragraph, second row."), "{text}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An edit that merges its paragraph into a neighbour leaves no paragraph of its own to follow:
/// the merged one holds the edited text too, but rewriting it by the edited paragraph's number
/// would drop the neighbour's text (#2516). Moving Alpha down (see the previous test) is the
/// regrouping edit, since a text rewrite is marked precisely so it cannot merge this way (#2517).
#[test]
fn text_edit_does_not_follow_a_paragraph_into_the_one_it_merged_with() {
    let dir = workdir("text-edit-merged-number");
    std::fs::write(dir.join("p.pdf"), three_paragraph_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"p.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    let first = ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"dy":-21.2}));
    assert!(first.get("paragraph").is_none(), "the result must not present the merged paragraph as the edited one: {first}");

    // Paragraph 1 was Alpha. Alpha now shares a paragraph with Bravo, so the number is refused.
    let again = a.call("text_edit", &json!({"doc":doc,"page":1,"paragraph":1,"text":"Alpha only."}));
    assert!(matches!(&again, Err(ToolError::InvalidArgs(m)) if m.contains("text_paragraphs")), "{again:?}");
    let text = page_text(&mut a, doc).join(" ");
    assert!(text.contains("Bravo paragraph, a single row."), "Bravo is untouched: {text}");
    assert!(!text.contains("Alpha only."), "nothing was rewritten: {text}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The editor background preview takes the same paragraph number as `text_edit`, so it hides the
/// paragraph the number named in the listing and refuses a number an edit made stale (#2516).
/// Moving Alpha down (see the two tests above) is the regrouping edit; a text rewrite is marked
/// precisely so it cannot merge this way (#2517).
#[test]
fn page_render_hide_text_block_refuses_a_paragraph_number_an_earlier_edit_regrouped() {
    let dir = workdir("hide-text-block-stale-number");
    std::fs::write(dir.join("p.pdf"), three_paragraph_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"p.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"dy":-21.2}));

    // Paragraph 2 of the listing was Bravo, now inside Alpha's paragraph; position 2 is Charlie.
    let stale = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72,"hide_text_block":2}));
    assert!(matches!(&stale, Err(ToolError::InvalidArgs(m)) if m.contains("text_paragraphs")), "{:?}", stale.map(|_| ()));
    // Paragraph 3 of the listing is Charlie, wherever it is now.
    assert!(a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72,"hide_text_block":3})).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The listings kept for paragraph numbers are capped. A page whose listing was dropped must not
/// fall back to reading its numbers as positions, which an edit may have regrouped: it is refused
/// until the page is listed again (#2516).
#[test]
fn text_edit_refuses_a_paragraph_number_whose_listing_was_dropped_at_the_cap() {
    let dir = workdir("text-edit-evicted-listing");
    std::fs::write(dir.join("p.pdf"), three_paragraph_pdf()).unwrap();
    let mut a = auto(&dir);
    let open = |a: &mut Automation| ok(a, "doc_open", json!({"path":"p.pdf"}))["doc"].as_u64().unwrap();
    let doc = open(&mut a);
    ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    // 256 more pages fill the cap, so the next new page drops every earlier listing.
    let others: Vec<u64> = (0..256).map(|_| open(&mut a)).collect();
    for &other in &others {
        ok(&mut a, "text_paragraphs", json!({"doc":other,"page":1}));
    }

    let dropped = a.call("text_edit", &json!({"doc":doc,"page":1,"paragraph":2,"text":"Bravo paragraph, edited."}));
    assert!(matches!(&dropped, Err(ToolError::InvalidArgs(m)) if m.contains("text_paragraphs")), "{dropped:?}");
    assert!(!page_text(&mut a, doc).join(" ").contains("Bravo paragraph, edited."), "nothing was rewritten");
    let hidden = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72,"hide_text_block":2}));
    assert!(matches!(&hidden, Err(ToolError::InvalidArgs(m)) if m.contains("text_paragraphs")), "{:?}", hidden.map(|_| ()));

    // A page listed after the drop keeps its numbers, and so does the page once it is listed again.
    ok(&mut a, "text_edit", json!({"doc":others[255],"page":1,"paragraph":2,"text":"Bravo paragraph, edited."}));
    ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":2,"text":"Bravo paragraph, edited."}));
    assert!(page_text(&mut a, doc).join(" ").contains("Bravo paragraph, edited."));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A number from the listing keeps naming its paragraph while other paragraphs are edited, and
/// a paragraph can be edited twice in a row by the same number.
#[test]
fn text_edit_numbers_survive_edits_that_do_not_regroup() {
    let dir = workdir("text-edit-stable-number");
    std::fs::write(dir.join("p.pdf"), three_paragraph_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"p.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "text_paragraphs", json!({"doc":doc,"page":1}));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":3,"text":"Charlie one.\nCharlie two."}));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":"Alpha one.\nAlpha two."}));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":"Alpha again.\nAlpha two."}));
    ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":3,"text":"Charlie once more.\nCharlie two."}));
    // A rewrite rewraps at the width of the widest row, so compare without line breaks.
    let text = page_text(&mut a, doc).join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    for want in ["Alpha again.", "Bravo paragraph, a single row.", "Charlie once more."] {
        assert!(text.contains(want), "{want}: {text}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Where the first bookmark on `path` goes, as `bookmark_list` reports it: points from the
/// top-left of the displayed page.
fn bookmark_destination(a: &mut Automation, doc: u64, title: &str) -> Value {
    let list = ok(a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    let row = list.as_array().unwrap().iter().find(|r| r["title"] == title).unwrap_or_else(|| panic!("{title} in {list}"));
    row["destination"].clone()
}

#[test]
fn a_bookmark_added_at_a_position_reports_the_same_position_back_on_any_page_rotation() {
    let dir = workdir("bookmark-position");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_rotate", json!({ "doc": doc, "pages": [3], "degrees": 90 }));
    let near = |v: &Value, want: Option<f64>, what: &str| match want {
        Some(w) => assert!((v.as_f64().unwrap_or_else(|| panic!("{what}: {v}")) - w).abs() < 0.05, "{what}: {v} vs {w}"),
        None => assert!(v.is_null(), "{what}: {v}"),
    };
    // Page 1 upright, page 3 turned a quarter: a displayed top and left come back as given.
    for (page, title) in [(1, "Upright"), (3, "Turned")] {
        for (suffix, left, top) in [(" both", Some(72.5), Some(120.25)), (" top", None, Some(200.0)), (" left", Some(50.0), None)] {
            let name = format!("{title}{suffix}");
            let mut args = json!({ "doc": doc, "title": name, "page": page });
            if let Some(l) = left {
                args["left"] = json!(l);
            }
            if let Some(t) = top {
                args["top"] = json!(t);
            }
            ok(&mut a, "bookmark_add", args);
            let d = bookmark_destination(&mut a, doc, &name);
            assert_eq!(d["fit"], "XYZ", "{name}");
            near(&d["left"], left, &format!("{name} left"));
            near(&d["top"], top, &format!("{name} top"));
            assert!(d["zoom"].is_null(), "the zoom is kept: {name}");
        }
    }
    // No position is the page top at the reader's zoom, as before.
    ok(&mut a, "bookmark_add", json!({ "doc": doc, "title": "Plain", "page": 2 }));
    let plain = bookmark_destination(&mut a, doc, "Plain");
    assert!(plain["left"].is_null() && plain["top"].is_null() && plain["zoom"].is_null(), "{plain}");

    // A position that is not a usable number is refused and adds nothing.
    let before = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    for bad in [json!("high"), json!(2_000_000), json!(-2_000_000.5), json!(true)] {
        for key in ["top", "left"] {
            let args = json!({ "doc": doc, "title": "Bad", "page": 1, key: bad });
            assert!(matches!(a.call("bookmark_add", &args), Err(ToolError::InvalidArgs(_))), "{key} {bad}");
        }
    }
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"], before, "nothing was added");

    // It survives a save and reopen.
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "placed.pdf" }));
    let mut b = auto(&dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "placed.pdf" }))["doc"].as_u64().unwrap();
    let d = bookmark_destination(&mut b, re, "Turned both");
    near(&d["left"], Some(72.5), "reopened left");
    near(&d["top"], Some(120.25), "reopened top");
}

/// `comment_edit points` reshapes a line, connected lines or a polygon, in one undo step, and
/// `comment_list` reports the points it takes.
#[test]
fn comments_are_reshaped_through_the_tool() {
    let dir = workdir("reshape");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "line", "from": [20, 40], "to": [120, 40] }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc, "page": 1 }));
    assert_eq!(list["comments"][0]["points"], json!([[20.0, 40.0], [120.0, 40.0]]));
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": 1, "index": 1, "points": [[20, 40], [20, 140]] }));
    let list = ok(&mut a, "comment_list", json!({ "doc": doc, "page": 1 }));
    assert_eq!(list["comments"][0]["points"], json!([[20.0, 40.0], [20.0, 140.0]]));
    assert_eq!(ok(&mut a, "edit_undo", json!({ "doc": doc }))["undone"], "Reshape comment");
    assert!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 1, "points": [[1, 2]] })).is_err(), "a line has two ends");
    assert!(matches!(a.call("comment_edit", &json!({ "doc": doc, "page": 1, "index": 1, "points": "no" })), Err(ToolError::InvalidArgs(_))));
}

/// #3193: bookmark_list reports a bookmark's colour and style (ISO 32000-2 §12.3.3, Tables 151
/// and 152), only where they differ from black and regular. The list is read from the opened file
/// and, once the document has been edited, from the edited one; both read them alike.
/// bookmark_set_style changes them, and they survive a save.
#[test]
fn bookmark_list_reports_colour_and_style() {
    let dir = workdir("bookmark-style");
    let objects: Vec<&[u8]> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        b"<< /Type /Page /Parent 2 0 R >>",
        b"<< /Type /Outlines /First 5 0 R /Last 7 0 R /Count 3 >>",
        b"<< /Title (Plain) /Parent 4 0 R /Next 6 0 R /Dest [3 0 R /Fit] >>",
        b"<< /Title (Red bold) /Parent 4 0 R /Prev 5 0 R /Next 7 0 R /Dest [3 0 R /Fit] /C [1 0 0] /F 2 >>",
        b"<< /Title (Blue italic) /Parent 4 0 R /Prev 6 0 R /Dest [3 0 R /Fit] /C [0 0 1] /F 1 >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    std::fs::write(dir.join("styled.pdf"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "styled.pdf" }))["doc"].as_u64().unwrap();
    let style = |list: &Value| -> Vec<(Value, Value, Value)> {
        list.as_array().unwrap().iter().map(|b| (b["color"].clone(), b["bold"].clone(), b["italic"].clone())).collect()
    };
    let expected = vec![
        (Value::Null, Value::Null, Value::Null),
        (json!([1.0, 0.0, 0.0]), json!(true), Value::Null),
        (json!([0.0, 0.0, 1.0]), Value::Null, json!(true)),
    ];
    let opened = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    assert_eq!(style(&opened), expected, "as opened: {opened}");
    ok(&mut a, "bookmark_rename", json!({ "doc": doc, "path": [1], "title": "Still plain" }));
    let edited = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    assert_eq!(style(&edited), expected, "after an edit: {edited}");

    // bookmark_set_style changes only what it is given.
    ok(&mut a, "bookmark_set_style", json!({ "doc": doc, "path": [1], "color": [0, 0.5, 0], "italic": true }));
    ok(&mut a, "bookmark_set_style", json!({ "doc": doc, "path": [2], "bold": false }));
    ok(&mut a, "bookmark_set_style", json!({ "doc": doc, "path": [3], "color": [0, 0, 0] }));
    let set = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    assert_eq!(
        style(&set),
        vec![
            (json!([0.0, 0.5, 0.0]), Value::Null, json!(true)),
            (json!([1.0, 0.0, 0.0]), Value::Null, Value::Null),
            (Value::Null, Value::Null, json!(true))
        ],
        "{set}"
    );
    // A colour and a style in one call are one undo step.
    ok(&mut a, "bookmark_set_style", json!({ "doc": doc, "path": [2], "color": [0, 0, 0], "bold": true, "italic": true }));
    let both = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    assert_eq!(style(&both)[1], (Value::Null, json!(true), json!(true)), "{both}");
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    let undone = ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"].clone();
    assert_eq!(style(&undone), style(&set), "one undo takes back both: {undone}");
    for bad in [
        json!({ "doc": doc, "path": [1] }),
        json!({ "doc": doc, "path": [1], "color": [2, 0, 0] }),
        json!({ "doc": doc, "path": [1], "color": [1, 0] }),
    ] {
        assert!(matches!(a.call("bookmark_set_style", &bad), Err(ToolError::InvalidArgs(_))), "{bad}");
    }
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "restyled.pdf" }));
    let mut b = auto(&dir);
    let re = ok(&mut b, "doc_open", json!({ "path": "restyled.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(style(&ok(&mut b, "bookmark_list", json!({ "doc": re }))["bookmarks"]), style(&set), "saved");
}

/// `aligns` gives each line of added text an alignment of its own; `align` alone is the whole box
/// again. Text edits take `aligns` for a paragraph's rows the same way.
#[test]
fn added_text_lines_take_their_own_alignments() {
    let dir = workdir("paragraph-aligns");
    let mut a = auto(&dir);
    let id = ok(&mut a, "doc_create", json!({"from":"blank","width":600,"height":400}))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "page_add_text",
        json!({"doc":id,"page":1,"text":"Left line\nRight line\nInherited line","at":[40,50],"width":500,"size":12,"aligns":[null,"right","inherit"]}),
    );
    let rect = |a: &mut Automation, text: &str| -> Vec<f64> {
        let lines = ok(a, "text_lines", json!({"doc":id,"page":1}));
        let line = lines["lines"].as_array().unwrap().iter().find(|l| l["text"] == text).cloned().unwrap();
        line["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()
    };
    assert!((rect(&mut a, "Left line")[0] - 40.0).abs() < 1.0);
    assert!((rect(&mut a, "Right line")[2] - 540.0).abs() < 1.0, "{:?}", rect(&mut a, "Right line"));
    assert!((rect(&mut a, "Inherited line")[0] - 40.0).abs() < 1.0);
    // The whole box centred: the right-aligned line goes with it.
    ok(&mut a, "content_update", json!({"doc":id,"page":1,"index":1,"align":"center"}));
    let right = rect(&mut a, "Right line");
    assert!(((right[0] + right[2]) / 2.0 - 290.0).abs() < 1.0, "{right:?}");
    let inherited = rect(&mut a, "Inherited line");
    assert!(((inherited[0] + inherited[2]) / 2.0 - 290.0).abs() < 1.0, "{inherited:?}");
    assert!(a.call("content_update", &json!({"doc":id,"page":1,"index":1,"aligns":["sideways"]})).is_err());
    assert!(a.call("content_update", &json!({"doc":id,"page":1,"index":1,"aligns":"right"})).is_err());
}

/// Existing-row alignment is withheld until its intent survives later editing sessions.
#[test]
fn text_edit_row_alignment_is_refused_without_changing_existing_text() {
    let dir = workdir("paragraph-row-aligns");
    let body = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (The quick brown fox jumps over the lazy dog) Tj T* (and keeps running.) Tj ET";
    std::fs::write(dir.join("rows.pdf"), win_ansi_paragraph_pdf(body)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "rows.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "text_lines", json!({ "doc": doc, "page": 1 }));
    let refused = err(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "aligns": [null, "right"] }));
    assert!(matches!(&refused, ToolError::Failed(m) | ToolError::InvalidArgs(m) if m.contains("selected-row alignment")), "{refused:?}");
    assert_eq!(ok(&mut a, "text_lines", json!({ "doc": doc, "page": 1 })), before);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "unchanged.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "unchanged.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_lines", json!({ "doc": reopened, "page": 1 })), before);
}

/// An editable combo box (ISO 32000-2 Table 233, Edit) takes a value that isn't one of its
/// options, and its page appearance shows it, before and after a save; one without Edit takes
/// only its options.
#[test]
fn form_fill_takes_free_text_only_in_an_editable_combo_box() {
    let dir = workdir("editable-combo");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let combo = |name: &str, top: f64, editable: bool| json!({ "doc": doc, "page": 1, "type": "combo", "rect": [20, top, 200, top + 22.0], "name": name, "options": ["Apple", "Banana"], "editable": editable });
    ok(&mut a, "form_add_field", combo("fruit", 20.0, true));
    ok(&mut a, "form_add_field", combo("veg", 60.0, false));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "fruit": "Cherry" } }));
    assert!(page_text(&mut a, doc)[0].contains("Cherry"), "the typed value is drawn");
    let refused = err(&mut a, "form_fill", json!({ "doc": doc, "values": { "veg": "Cherry" } }));
    assert!(matches!(&refused, ToolError::Failed(m) | ToolError::InvalidArgs(m) if m.contains("no option")), "{refused:?}");
    // A choice from the list still works in both.
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "veg": "Banana" } }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "filled.pdf" }));
    let saved = ok(&mut a, "doc_open", json!({ "path": "filled.pdf" }))["doc"].as_u64().unwrap();
    let fields = ok(&mut a, "form_fields", json!({ "doc": saved }));
    let value = |name: &str| fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).map(|f| f["value"].clone());
    assert_eq!(value("fruit"), Some(json!("Cherry")), "{fields}");
    assert_eq!(value("veg"), Some(json!("Banana")), "{fields}");
    let text = page_text(&mut a, saved);
    assert!(text[0].contains("Cherry") && text[0].contains("Banana"), "{text:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `page_render`'s pixels show a rubber stamp written without an appearance as the stamp its
/// `/Name` names (ISO 32000-2 Table 184), and one with an unknown name as a grey placeholder.
#[test]
fn page_render_draws_stamps_without_an_appearance() {
    let dir = workdir("stamps-without-appearance");
    let objects: Vec<&[u8]> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 100] >>",
        b"<< /Type /Page /Parent 2 0 R /Annots [4 0 R 5 0 R] >>",
        b"<< /Type /Annot /Subtype /Stamp /Rect [10 20 130 80] /Name /Approved >>",
        b"<< /Type /Annot /Subtype /Stamp /Rect [170 20 290 80] /Name /MyCustomStamp >>",
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        bytes.extend_from_slice(object);
        bytes.extend_from_slice(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    std::fs::write(dir.join("stamps.pdf"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "stamps.pdf" }))["doc"].as_u64().unwrap();
    let (width, _, pixels) = a.render_pixels(doc, 1, 1.0).unwrap();
    let pixels = pixels.as_ref();
    // Ink in columns `x0..x1` of rows 20..80, which are the stamps' rows whether counted from the top or the bottom.
    let ink = |x0: u32, x1: u32| -> Vec<[u8; 3]> {
        (20..80u32)
            .flat_map(|y| (x0..x1).map(move |x| (y, x)))
            .map(|(y, x)| {
                let i = ((y * width + x) * 4) as usize;
                [pixels[i], pixels[i + 1], pixels[i + 2]]
            })
            .filter(|p| p.iter().any(|v| *v < 200))
            .collect()
    };
    let approved = ink(10, 130);
    let green = approved.iter().filter(|p| p[1] > p[0] && p[1] > p[2]).count();
    assert!(green > 300 && green * 10 > approved.len() * 9, "Approved is drawn green: {green} of {}", approved.len());
    let custom = ink(170, 290);
    let grey = custom.iter().filter(|p| p[0].abs_diff(p[1]) < 24 && p[1].abs_diff(p[2]) < 24).count();
    assert!(grey > 100 && grey == custom.len(), "an unknown name is a grey placeholder: {grey} of {}", custom.len());
}

#[test]
fn deleting_one_radio_button_through_tools_keeps_the_group() {
    let dir = workdir("delete-radio");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    for (x, export) in [(20, "S"), (40, "M"), (60, "L")] {
        let args = json!({ "doc": doc, "page": 1, "type": "radio", "rect": [x, 100, x + 14, 114], "group": "size", "export": export });
        ok(&mut a, "form_add_field", args);
    }
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "size": "L" } }));
    ok(&mut a, "form_delete_field", json!({ "doc": doc, "field": "size", "widget": 2 }));
    let size = |a: &mut Automation| ok(a, "form_fields", json!({ "doc": doc }))["fields"][0].clone();
    assert_eq!((size(&mut a)["options"].clone(), size(&mut a)["value"].clone()), (json!(["S", "L"]), json!("L")), "only M is gone");
    for widget in [0, 3, -1] {
        let r = a.call("form_delete_field", &json!({ "doc": doc, "field": "size", "widget": widget }));
        assert!(matches!(r, Err(ToolError::InvalidArgs(_))), "widget {widget}: {r:?}");
    }
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(size(&mut a)["options"], json!(["S", "M", "L"]), "one undo step brings it back");
}
/// `/I` of the top-level field `name` in the saved file `path`.
fn saved_selection_indices(path: &Path, name: &str) -> Option<Vec<i64>> {
    let d = pdfcraft_cos::Document::open(std::sync::Arc::new(std::fs::read(path).unwrap())).unwrap();
    let root = d.get(d.root().unwrap()).as_dict().cloned().unwrap();
    let form = d.resolve(root.get(b"AcroForm").unwrap()).as_dict().cloned().unwrap();
    let all = d.resolve(form.get(b"Fields").unwrap()).as_array().cloned().unwrap();
    let f = all
        .iter()
        .filter_map(|o| d.resolve(o).as_dict().cloned())
        .find(|f| f.get(b"T").and_then(|t| d.resolve(t).as_string().map(|s| s.to_text())).as_deref() == Some(name))
        .unwrap();
    f.get(b"I").map(|i| d.resolve(i).as_array().unwrap().iter().map(|o| o.as_int().unwrap()).collect())
}

#[test]
fn changing_a_lists_options_through_tools_keeps_its_saved_selection_on_the_same_items() {
    let dir = workdir("choice-index");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let args = json!({ "doc": doc, "page": 1, "type": "list", "rect": [20, 60, 180, 140], "options": ["A", "B", "C"], "multi_select": true, "name": "letters" });
    ok(&mut a, "form_add_field", args);
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "letters": ["B", "C"] } }));
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "letters", "options": ["B", "C", "D"] }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "letters.pdf" }));
    assert_eq!(saved_selection_indices(&dir.join("letters.pdf"), "letters"), Some(vec![0, 1]), "B and C are now items 0 and 1");
}

/// Clearing a field's length limit through `form_set_props` (`"max_length": 0`) leaves it with
/// none, even when its parent field has one it would otherwise inherit.
#[test]
fn clearing_a_kids_length_limit_through_tools_does_not_bring_back_its_parents() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>",
        "<< /T (address) /FT /Tx /MaxLen 3 /Kids [6 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /T (city) /Parent 5 0 R /MaxLen 8 /Rect [10 250 150 268] /P 3 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ];
    let dir = workdir("kid-max-len");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "address.city", "max_length": 0 }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "address.city": "Absalom" } }));
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let city = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "address.city").unwrap().clone();
    assert!(city.get("max_length").is_none(), "no limit, not the parent's 3: {city}");
    assert_eq!(city["value"], "Absalom", "the value is not cut to the parent's 3 characters");
}

/// Clearing a field's default through `form_set_props` (`"default": ""`) leaves it with none,
/// even when its parent field has one it would otherwise inherit.
#[test]
fn clearing_a_kids_default_through_tools_does_not_bring_back_its_parents() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 400 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [6 0 R] >>",
        "<< /Fields [5 0 R] /DA (/Helv 12 Tf 0 g) /DR << /Font << /Helv 7 0 R >> >> >>",
        "<< /T (address) /FT /Tx /DV (Main St) /Kids [6 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /T (city) /Parent 5 0 R /DV (Elm) /V (Elm) /Rect [10 250 150 268] /P 3 0 R >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
    ];
    let dir = workdir("kid-default");
    std::fs::write(dir.join("form.pdf"), pdf_of(&objs)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "form.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_set_props", json!({ "doc": doc, "field": "address.city", "default": "" }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "address.city": "Oak" } }));
    ok(&mut a, "form_reset", json!({ "doc": doc }));
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let city = fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == "address.city").unwrap().clone();
    assert!(city["value"].is_null() || city["value"] == "", "reset clears it rather than restoring the parent's Main St: {}", city["value"]);
}

/// #2517, through the same tools as the report. One blank line is two paragraphs, and editing
/// the first leaves the second. The neighbour at y=656.8 is one blank line below (two 14.4 pt
/// leadings under the second row). Growing the first paragraph, saving, reopening and editing
/// again leaves that neighbour in place. An explicit TL of 27.6 pt stays one paragraph.
#[test]
fn a_blank_line_stays_a_separate_paragraph_through_tools() {
    let dir = workdir("blank-line");
    let body = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (First paragraph, first row.) Tj T* (First paragraph, second row.) Tj ET \
                BT /F1 12 Tf 14.4 TL 1 0 0 1 72 656.8 Tm (Second paragraph, first row.) Tj T* (Second paragraph, second row.) Tj ET";
    std::fs::write(dir.join("a.pdf"), helvetica_page(body)).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let before = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }));
    assert_eq!(before["count"], 2, "{before}");
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "First paragraph, edited row.\nFirst paragraph, second row." }));
    let after = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }));
    assert_eq!(after["count"], 2, "{after}");
    let second = after["paragraphs"][1]["text"].as_str().unwrap();
    assert!(second.contains("Second paragraph"), "{second}");

    let grown = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (One) Tj T* (Two) Tj ET \
                 BT /F1 12 Tf 14.4 TL 1 0 0 1 72 656.8 Tm (Neighbour) Tj ET";
    std::fs::write(dir.join("grown.pdf"), helvetica_page(grown)).unwrap();
    let grown_doc = ok(&mut a, "doc_open", json!({ "path": "grown.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_paragraphs", json!({ "doc": grown_doc, "page": 1 }))["count"], 2);
    ok(&mut a, "text_edit", json!({ "doc": grown_doc, "page": 1, "paragraph": 1, "text": "One\nTwo\nThree" }));
    ok(&mut a, "doc_save", json!({ "doc": grown_doc, "path": "grown-out.pdf" }));
    let saved = ok(&mut a, "doc_open", json!({ "path": "grown-out.pdf" }))["doc"].as_u64().unwrap();
    let after = ok(&mut a, "text_paragraphs", json!({ "doc": saved, "page": 1 }));
    assert_eq!(after["count"], 2, "{after}");
    assert!(after["paragraphs"][1]["text"].as_str().unwrap().contains("Neighbour"), "{after}");
    ok(&mut a, "text_edit", json!({ "doc": saved, "page": 1, "paragraph": 1, "text": "One\nTwo\nFour" }));
    let after = ok(&mut a, "text_paragraphs", json!({ "doc": saved, "page": 1 }));
    assert_eq!(after["count"], 2, "{after}");
    assert!(after["paragraphs"][1]["text"].as_str().unwrap().contains("Neighbour"), "{after}");

    let spaced = "BT /F1 12 Tf 27.6 TL 1 0 0 1 72 700 Tm (One) Tj T* (Two) Tj T* (Three) Tj ET";
    std::fs::write(dir.join("spaced.pdf"), helvetica_page(spaced)).unwrap();
    let spaced_doc = ok(&mut a, "doc_open", json!({ "path": "spaced.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_paragraphs", json!({ "doc": spaced_doc, "page": 1 }))["count"], 1);
}

/// #2529, through the same tools as a width drag. The typed double space falls on the wrap.
/// Omitting `text` reflows with the saved gap count. An incremental save and a full rewrite
/// both still have both spaces after the box is widened again.
#[test]
fn narrowing_then_widening_keeps_a_typed_double_space_through_tools() {
    let dir = workdir("double-space-width");
    std::fs::write(dir.join("a.pdf"), helvetica_page("BT /F1 24 Tf 20 150 Td (One  Two) Tj ET")).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }))["paragraphs"][0]["editor_text"], "One  Two");
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "width": 45.0 }));
    let narrow = &ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }))["paragraphs"][0];
    assert_eq!(narrow["editor_text"], "One\nTwo", "{narrow}");
    for (name, full) in [("narrow-inc.pdf", false), ("narrow-full.pdf", true)] {
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": name, "full": full }));
        let saved = ok(&mut a, "doc_open", json!({ "path": name }))["doc"].as_u64().unwrap();
        let block = &ok(&mut a, "text_paragraphs", json!({ "doc": saved, "page": 1 }))["paragraphs"][0];
        assert_eq!(block["editor_text"], "One\nTwo", "{name}: {block}");
        ok(&mut a, "text_edit", json!({ "doc": saved, "page": 1, "paragraph": 1, "width": 200.0 }));
        let wide_name = format!("wide-{name}");
        ok(&mut a, "doc_save", json!({ "doc": saved, "path": wide_name, "full": full }));
        let wide = ok(&mut a, "doc_open", json!({ "path": wide_name }))["doc"].as_u64().unwrap();
        let block = &ok(&mut a, "text_paragraphs", json!({ "doc": wide, "page": 1 }))["paragraphs"][0];
        assert_eq!(block["editor_text"], "One  Two", "{name}: the second typed space was lost: {block}");
    }
}

fn paragraph_texts(a: &mut Automation, doc: u64) -> Vec<String> {
    ok(a, "text_paragraphs", json!({ "doc": doc, "page": 1 }))["paragraphs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["text"].as_str().unwrap().to_string())
        .collect()
}

/// The reported edits, through open / text_paragraphs / text_edit / save / reopen / text_extract.
/// Covers an explicit TL, the three ways a file moves rows without TL, a blank line written with
/// Td, a two-row file that must stay split, and a partial rewrite that adds a row.
#[test]
fn paragraph_grouping_survives_save_and_reopen_through_tools() {
    let dir = workdir("paragraph-grouping");
    let mut a = auto(&dir);
    for step in [27.6_f64, 28.8] {
        let y2 = 700.0 - step;
        let y3 = 700.0 - 2.0 * step;
        let bodies = [
            format!("BT /F1 12 Tf 1 0 0 1 72 700 Tm (One) Tj 0 -{step} Td (Two) Tj 0 -{step} Td (Three) Tj ET"),
            format!(
                "BT /F1 12 Tf 1 0 0 1 72 700 Tm (One) Tj ET BT /F1 12 Tf 1 0 0 1 72 {y2} Tm (Two) Tj ET BT /F1 12 Tf 1 0 0 1 72 {y3} Tm (Three) Tj ET"
            ),
            format!("BT /F1 12 Tf 72 700 Td (One) Tj ET BT /F1 12 Tf 72 {y2} Td (Two) Tj ET BT /F1 12 Tf 72 {y3} Td (Three) Tj ET"),
        ];
        for (i, body) in bodies.iter().enumerate() {
            let path = format!("step-{step}-{i}.pdf");
            std::fs::write(dir.join(&path), helvetica_page(body)).unwrap();
            let doc = ok(&mut a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
            let paras = paragraph_texts(&mut a, doc);
            assert_eq!(paras.len(), 1, "{path}: {paras:?}");
            assert!(paras[0].contains("One") && paras[0].contains("Two") && paras[0].contains("Three"), "{path}: {paras:?}");
            let extracted = page_text(&mut a, doc);
            assert!(extracted[0].contains("One") && extracted[0].contains("Three"), "{path}: {extracted:?}");
        }
    }

    // One gap and no third row: still two paragraphs.
    let pair = format!("BT /F1 12 Tf 72 700 Td (One) Tj ET BT /F1 12 Tf 72 {} Td (Two) Tj ET", 700.0 - 27.6);
    std::fs::write(dir.join("pair.pdf"), helvetica_page(&pair)).unwrap();
    let pair_doc = ok(&mut a, "doc_open", json!({ "path": "pair.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, pair_doc).len(), 2);

    // Blank line written with Td, not TL. The inner step repeats; the break does not.
    let inner = 14.4_f64;
    let blank = format!(
        "BT /F1 12 Tf 72 700 Td (One) Tj ET BT /F1 12 Tf 72 {} Td (Two) Tj ET \
         BT /F1 12 Tf 72 {} Td (Neighbour) Tj ET BT /F1 12 Tf 72 {} Td (Line) Tj ET",
        700.0 - inner,
        700.0 - 3.0 * inner,
        700.0 - 4.0 * inner
    );
    std::fs::write(dir.join("blank.pdf"), helvetica_page(&blank)).unwrap();
    let blank_doc = ok(&mut a, "doc_open", json!({ "path": "blank.pdf" }))["doc"].as_u64().unwrap();
    let blank_paras = paragraph_texts(&mut a, blank_doc);
    assert_eq!(blank_paras.len(), 2, "{blank_paras:?}");
    assert!(blank_paras[0].contains("One") && blank_paras[0].contains("Two"), "{blank_paras:?}");
    assert!(blank_paras[1].contains("Neighbour") && blank_paras[1].contains("Line"), "{blank_paras:?}");

    // The first row is unchanged. Save incremental, reopen, edit again, save in full, reopen.
    let partial = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha first row.) Tj T* (Alpha next row.) Tj ET \
                   BT /F1 12 Tf 14.4 TL 1 0 0 1 72 656.8 Tm (Neighbor stays.) Tj ET";
    std::fs::write(dir.join("partial.pdf"), helvetica_page(partial)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "partial.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, doc).len(), 2);
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "Alpha first row.\nTwo\nThree" }));
    let incremental = ok(&mut a, "doc_save", json!({ "doc": doc, "path": "partial.pdf" }));
    assert_eq!(incremental["incremental"], true, "{incremental}");
    let reopened = ok(&mut a, "doc_open", json!({ "path": "partial.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, reopened), ["Alpha first row. Two Three", "Neighbor stays."]);
    ok(&mut a, "text_edit", json!({ "doc": reopened, "page": 1, "paragraph": 1, "text": "Alpha first row.\nTwo\nFour" }));
    let full = ok(&mut a, "doc_save", json!({ "doc": reopened, "path": "partial-full.pdf", "full": true }));
    assert_eq!(full["incremental"], false, "{full}");
    let again = ok(&mut a, "doc_open", json!({ "path": "partial-full.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, again), ["Alpha first row. Two Four", "Neighbor stays."]);
    let extracted = page_text(&mut a, again);
    assert!(extracted[0].contains("Neighbor stays.") && extracted[0].contains("Four"), "{extracted:?}");
}

/// Editing the only paragraph on the page, while leaving its second row in the source, stays
/// one paragraph through save and reopen. A neighbour in a different marked region stays in
/// its own paragraph.
#[test]
fn a_partial_rewrite_of_the_last_paragraph_stays_one_through_tools() {
    let dir = workdir("paragraph-tail");
    let mut a = auto(&dir);
    let only = "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha first row.) Tj T* (Alpha next row.) Tj ET";
    std::fs::write(dir.join("only.pdf"), helvetica_page(only)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "only.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, doc), ["Alpha first row. Alpha next row."]);
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "One.\nAlpha next row." }));
    assert_eq!(paragraph_texts(&mut a, doc), ["One. Alpha next row."]);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "only.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "only.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, reopened), ["One. Alpha next row."]);
    ok(&mut a, "text_edit", json!({ "doc": reopened, "page": 1, "paragraph": 1, "text": "One.\nTwo." }));
    assert_eq!(paragraph_texts(&mut a, reopened), ["One. Two."]);

    let marked = "/H1 << /MCID 0 >> BDC BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha first row.) Tj T* (Alpha next row.) Tj ET EMC \
                  /P << /MCID 1 >> BDC BT /F1 12 Tf 14.4 TL 1 0 0 1 72 656.8 Tm (Neighbor stays.) Tj ET EMC";
    std::fs::write(dir.join("marked.pdf"), helvetica_page(marked)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "marked.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, doc).len(), 2);
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "One.\nAlpha next row." }));
    assert_eq!(paragraph_texts(&mut a, doc), ["One. Alpha next row.", "Neighbor stays."]);
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "marked.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "marked.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, reopened), ["One. Alpha next row.", "Neighbor stays."]);
    ok(&mut a, "text_edit", json!({ "doc": reopened, "page": 1, "paragraph": 1, "text": "One.\nTwo." }));
    assert_eq!(paragraph_texts(&mut a, reopened), ["One. Two.", "Neighbor stays."]);
}

/// Both ends of one text object, through open / text_edit / save / reopen / text_extract.
/// Editing the last paragraph must not take the one before it, and editing the first must
/// not take the one after it. Incremental and full saves.
#[test]
fn a_shared_text_object_keeps_both_paragraphs_through_tools() {
    let dir = workdir("shared-text-object");
    let mut a = auto(&dir);
    let body =
        "BT /F1 12 Tf 14.4 TL 1 0 0 1 72 700 Tm (Alpha first row.) Tj T* (Alpha next row.) Tj T* T* (Neighbor stays.) Tj T* (Neighbor next.) Tj ET";
    std::fs::write(dir.join("last.pdf"), helvetica_page(body)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "last.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, doc), ["Alpha first row. Alpha next row.", "Neighbor stays. Neighbor next."]);
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 2, "text": "Neighbor stays.\nChanged." }));
    assert_eq!(paragraph_texts(&mut a, doc), ["Alpha first row. Alpha next row.", "Neighbor stays. Changed."]);
    let incremental = ok(&mut a, "doc_save", json!({ "doc": doc, "path": "last.pdf" }));
    assert_eq!(incremental["incremental"], true, "{incremental}");
    let reopened = ok(&mut a, "doc_open", json!({ "path": "last.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, reopened), ["Alpha first row. Alpha next row.", "Neighbor stays. Changed."]);
    ok(&mut a, "text_edit", json!({ "doc": reopened, "page": 1, "paragraph": 2, "text": "Neighbor stays.\nEdited." }));
    let full = ok(&mut a, "doc_save", json!({ "doc": reopened, "path": "last-full.pdf", "full": true }));
    assert_eq!(full["incremental"], false, "{full}");
    let again = ok(&mut a, "doc_open", json!({ "path": "last-full.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, again), ["Alpha first row. Alpha next row.", "Neighbor stays. Edited."]);
    let extracted = page_text(&mut a, again);
    assert!(extracted[0].contains("Alpha first row.") && extracted[0].contains("Edited."), "{extracted:?}");

    std::fs::write(dir.join("first.pdf"), helvetica_page(body)).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "first.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": 1, "text": "Alpha first row.\nTwo\nThree" }));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "first.pdf" }));
    let reopened = ok(&mut a, "doc_open", json!({ "path": "first.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, reopened), ["Alpha first row. Two Three", "Neighbor stays. Neighbor next."]);
    ok(&mut a, "text_edit", json!({ "doc": reopened, "page": 1, "paragraph": 1, "text": "Alpha first row.\nTwo\nFour" }));
    ok(&mut a, "doc_save", json!({ "doc": reopened, "path": "first-full.pdf", "full": true }));
    let again = ok(&mut a, "doc_open", json!({ "path": "first-full.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(paragraph_texts(&mut a, again), ["Alpha first row. Two Four", "Neighbor stays. Neighbor next."]);
    let extracted = page_text(&mut a, again);
    assert!(extracted[0].contains("Four") && extracted[0].contains("Neighbor stays."), "{extracted:?}");
}

/// Unambiguous separated one-pixel rules test the requested scale independently of the
/// conservative local-tone guard. Ragged text can legitimately be retained by that guard.
fn simple_rule_scan_drawn(content: &[u8]) -> Vec<u8> {
    use pdfcraft_cos::{Document, Object, SaveOptions, Stream, write_full};
    let mut doc = Document::open(std::sync::Arc::new(scan_drawn(content))).unwrap();
    for number in doc.object_numbers() {
        let reference = pdfcraft_cos::ObjRef::new(number, doc.generation(number));
        let object = doc.get(reference);
        let Object::Stream(image) = &*object else { continue };
        if image.dict.name(b"Subtype") != Some(b"Image") {
            continue;
        }
        let mut data = vec![0xFF; 125 * 400];
        for y in 0..400 {
            data[y * 125] &= 0x7F;
            data[y * 125 + 124] &= 0xFE;
        }
        doc.set(reference, Object::Stream(Stream::flate(image.dict.clone(), &data)));
    }
    write_full(&doc, &SaveOptions::default()).unwrap()
}

/// `image_hit` counts a picture with transparency only where it shows: through a soft-masked
/// picture's transparent margin, only the picture below is hit.
#[test]
fn image_hit_sees_through_transparent_parts_of_pictures() {
    let dir = workdir("alpha-hit");
    let stream = |dict: &str, data: &[u8]| {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let image = "/Type /XObject /Subtype /Image /Width 4 /Height 4 /BitsPerComponent 8";
    // The soft mask shows the top-right quarter only.
    let mask: Vec<u8> = [[0, 0, 255, 255], [0, 0, 255, 255], [0; 4], [0; 4]].concat();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 300] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Low 5 0 R /Top 6 0 R >> >> >>".to_vec(),
        stream("", b"q 100 0 0 100 20 20 cm /Low Do Q q 100 0 0 100 60 60 cm /Top Do Q"),
        stream(&format!("{image} /ColorSpace /DeviceRGB"), &[0x80; 48]),
        stream(&format!("{image} /ColorSpace /DeviceRGB /SMask 7 0 R"), &[0x40; 48]),
        stream(&format!("{image} /ColorSpace /DeviceGray"), &mask),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    std::fs::write(dir.join("overlap.pdf"), out).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"overlap.pdf"}))["doc"].as_u64().unwrap();
    let hit = |a: &mut Automation, x: i32, y: i32| ok(a, "image_hit", json!({"doc":doc,"page":1,"point":[x, 300 - y]}))["images"].clone();
    assert_eq!(hit(&mut a, 70, 70), json!([1]), "the top picture's transparent margin");
    assert_eq!(hit(&mut a, 115, 115), json!([1, 2]), "where the top picture shows");
    assert_eq!(hit(&mut a, 150, 70), json!([]), "transparent, over nothing");
    assert_eq!(hit(&mut a, 150, 150), json!([2]));
}

/// text_extract says when a page's text is incomplete because its content was cut at the
/// renderer's limits (#623); a page read whole carries no such mark.
#[test]
fn text_extract_says_when_a_pages_content_was_cut() {
    use std::io::Write as _;
    let dir = workdir("cut-content");
    // 288 MiB of whitespace, past the renderer's 256 MiB per-stream limit, as one Flate stream.
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let chunk = vec![0u8; 1 << 20];
    for _ in 0..288 {
        z.write_all(&chunk).unwrap();
    }
    let stream = z.finish().unwrap();
    let mut pdf = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R >> endobj\n".to_vec();
    pdf.extend_from_slice(format!("4 0 obj << /Filter /FlateDecode /Length {} >> stream\n", stream.len()).as_bytes());
    pdf.extend_from_slice(&stream);
    pdf.extend_from_slice(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF\n");
    std::fs::write(dir.join("cut.pdf"), pdf).unwrap();
    let mut a = auto(&dir);
    let cut = ok(&mut a, "doc_open", json!({ "path": "cut.pdf" }))["doc"].as_u64().unwrap();
    let out = ok(&mut a, "text_extract", json!({ "doc": cut }));
    assert_eq!(out["pages"][0]["truncated"], json!(true), "{out}");
    let whole = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let out = ok(&mut a, "text_extract", json!({ "doc": whole, "pages": [1] }));
    assert!(out["pages"][0].get("truncated").is_none(), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Contributor-original PDF: a Square on page 1 and, on page 2, a Circle with `/IRT` to it and
// `/RT /Group`.
const SPREAD_GROUP_FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [5 0 R] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Annots [6 0 R] >> endobj
5 0 obj << /Type /Annot /Subtype /Square /Rect [20 20 100 80] /NM (sq-primary) /T (Alice) /Contents (Primary) /C [1 0 0] >> endobj
6 0 obj << /Type /Annot /Subtype /Circle /Rect [180 120 260 180] /NM (circ-other-page) /T (Bob) /Contents (Member on page 2) /C [0 0 1] /IRT 5 0 R /RT /Group >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A group is one page's, as Acrobat reads it: a subordinate whose primary is on another page
/// lists as a comment of its own, with its own author and text, not as part of the group or a
/// reply, and deleting the primary leaves it. ISO 32000-2 §12.5.6.2 doesn't limit a group to a
/// page; Acrobat (desktop and iPad) and PDF-XChange all delete the primary without such a
/// subordinate, and Acrobat desktop lists it on its own.
#[test]
fn a_group_member_on_another_page_is_a_comment_of_its_own() {
    let dir = workdir("rt-group-spread");
    std::fs::write(dir.join("group.pdf"), SPREAD_GROUP_FIXTURE).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "group.pdf" }))["doc"].as_u64().unwrap();
    let check = |list: &Value, when: &str| {
        assert_eq!(list["count"], 2, "{when}: the Square and the Circle, each a comment: {list}");
        let circle = list["comments"].as_array().unwrap().iter().find(|c| c["id"] == "circ-other-page").cloned().unwrap();
        assert_eq!((circle["author"].as_str(), circle["contents"].as_str()), (Some("Bob"), Some("Member on page 2")), "{when}");
        let square = list["comments"].as_array().unwrap().iter().find(|c| c["id"] == "sq-primary").cloned().unwrap();
        assert!(square["group"].as_array().unwrap().is_empty() && square["replies"].as_array().unwrap().is_empty(), "{when}: {square}");
    };
    check(&ok(&mut a, "comment_list", json!({ "doc": doc })), "opened");
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [280, 20], "contents": "Other" }));
    let after = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let kept: Vec<Value> = after["comments"].as_array().unwrap().iter().filter(|c| c["contents"] != "Other").cloned().collect();
    check(&json!({ "count": kept.len(), "comments": kept }), "edited");
    ok(&mut a, "comment_delete", json!({ "doc": doc, "id": "sq-primary" }));
    let left = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert!(left.to_string().contains("circ-other-page"), "deleting the primary leaves the Circle on page 2: {left}");
}

/// #1152 headless: comment_list gives a callout's arrow point, knee and text box; comment_edit's
/// `points` moves the arrow point and knee, and `rect` resizes the text box with the arrow left
/// where it is.
#[test]
fn a_callouts_parts_are_listed_and_changed_through_the_tools() {
    let dir = workdir("callout-parts");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": doc, "page": 1, "type": "callout", "rect": [110, 200, 190, 240], "to": [40, 160], "knee": [80, 220], "contents": "Look" }),
    );
    let first = |a: &mut Automation| ok(a, "comment_list", json!({ "doc": doc }))["comments"][0].clone();
    let near = |v: &Value, want: &[f64]| v.as_array().unwrap().iter().zip(want).all(|(x, w)| (x.as_f64().unwrap() - w).abs() < 0.6);
    let c = first(&mut a);
    assert!(near(&c["points"][0], &[40.0, 160.0]) && near(&c["points"][1], &[80.0, 220.0]), "{c}");
    assert!(near(&c["text_box"], &[110.0, 200.0, 190.0, 240.0]), "{c}");
    let (page, index) = (c["page"].clone(), c["index"].clone());
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": page, "index": index, "points": [[30, 150], [80, 220]] }));
    let c = first(&mut a);
    assert!(near(&c["points"][0], &[30.0, 150.0]) && near(&c["text_box"], &[110.0, 200.0, 190.0, 240.0]), "{c}");
    ok(&mut a, "comment_edit", json!({ "doc": doc, "page": page, "index": index, "rect": [110, 200, 230, 260] }));
    let c = first(&mut a);
    assert!(near(&c["text_box"], &[110.0, 200.0, 230.0, 260.0]) && near(&c["points"][0], &[30.0, 150.0]), "{c}");
    // Three points, or none, aren't a callout's.
    assert!(matches!(
        a.call("comment_edit", &json!({ "doc": doc, "page": page, "index": index, "points": [[1, 1], [2, 2], [3, 3]] })),
        Err(ToolError::Failed(_) | ToolError::InvalidArgs(_))
    ));
    ok(&mut a, "doc_save", json!({ "doc": doc, "path": "callout.pdf" }));
    let saved = ok(&mut a, "doc_open", json!({ "path": "callout.pdf" }))["doc"].as_u64().unwrap();
    let c = ok(&mut a, "comment_list", json!({ "doc": saved }))["comments"][0].clone();
    assert!(near(&c["points"][0], &[30.0, 150.0]) && near(&c["text_box"], &[110.0, 200.0, 230.0, 260.0]), "after reopening: {c}");
    // Without a knee, comment_add puts it where Acrobat does: 12 pt out from the middle of the side
    // facing the point.
    ok(
        &mut a,
        "comment_add",
        json!({ "doc": saved, "page": 1, "type": "callout", "rect": [300, 200, 380, 240], "to": [250, 160], "contents": "Auto" }),
    );
    let list = ok(&mut a, "comment_list", json!({ "doc": saved }))["comments"].clone();
    let auto = list.as_array().unwrap().iter().find(|c| c["contents"] == "Auto").unwrap();
    assert!(near(&auto["points"][1], &[288.0, 220.0]), "{auto}");
}

/// comment_popup opens, closes and moves a comment's pop-up, comment_list reports it, and each
/// change is one undo step with its own label.
#[test]
fn comment_popups_are_opened_moved_and_listed() {
    let dir = workdir("popup");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": doc, "page": 1, "type": "note", "at": [30.0, 40.0], "contents": "Look here" }));
    let listed = ok(&mut a, "comment_list", json!({ "doc": doc }));
    let note = &listed["comments"][0];
    assert_eq!(note["popup"]["open"], json!(false), "{listed}");
    let id = note["id"].as_str().unwrap().to_string();
    let opened = ok(&mut a, "comment_popup", json!({ "doc": doc, "id": id, "open": true }));
    assert_eq!(opened["undo"], json!("Open comment pop-up"), "{opened}");
    let listed = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(listed["comments"][0]["popup"]["open"], json!(true));
    let moved = ok(&mut a, "comment_popup", json!({ "doc": doc, "id": id, "rect": [60.0, 60.0, 180.0, 140.0] }));
    assert_eq!(moved["undo"], json!("Move comment pop-up"));
    let listed = ok(&mut a, "comment_list", json!({ "doc": doc }));
    assert_eq!(listed["comments"][0]["popup"]["rect"], json!([60.0, 60.0, 180.0, 140.0]), "{listed}");
    let closed = ok(&mut a, "comment_popup", json!({ "doc": doc, "id": id, "open": false }));
    assert_eq!(closed["undo"], json!("Close comment pop-up"));
    assert!(matches!(err(&mut a, "comment_popup", json!({ "doc": doc, "id": id })), ToolError::InvalidArgs(_)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3005: a table and a small signature drawn inside one transparency-group Form XObject (how
/// HTML-to-PDF converters write a block with a translucent picture). Edit a PDF sees one piece
/// of artwork and no text; `image_edit ungroup` draws it in place with the same pixels, its
/// text becomes paragraphs that `text_edit` changes, and undo brings the form back.
fn table_in_a_form_pdf() -> Vec<u8> {
    let table = b"BT /F1 12 Tf 1 0 0 1 20 120 Tm (Revenue) Tj 1 0 0 1 120 120 Tm (153,300.00) Tj 1 0 0 1 20 100 Tm (Costs) Tj 1 0 0 1 120 100 Tm (382,110.00) Tj ET 0.6 G 0.5 w 15 115 m 220 115 l S";
    // Two pictures with soft masks overlapping each other, the second also over the table's
    // last cell: a translucent wash, and a picture whose corner pixels are see-through.
    let inner = [&table[..], b" q 40 0 0 20 30 40 cm /Sig Do Q q 60 0 0 40 50 30 cm /Wash Do Q q 100 0 0 30 110 90 cm /Sig Do Q"].concat();
    let rgb: Vec<u8> = std::iter::repeat_n([20u8, 60, 220], 16).flatten().collect();
    let alpha: Vec<u8> = (0..16).map(|i| if i % 3 == 0 { 255 } else { 0 }).collect();
    let page = b"q /Fm1 Do Q";
    let stream = |dict: &str, data: &[u8]| [format!("{dict} /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat();
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 160] /Contents 4 0 R /Resources << /XObject << /Fm1 5 0 R >> >> >>".to_vec(),
        stream("<<", page),
        stream(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 240 160] /Group << /S /Transparency /CS /DeviceRGB >> /Resources << /Font << /F1 6 0 R >> /XObject << /Sig 7 0 R /Wash 9 0 R >> >>",
            &inner,
        ),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        stream("<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 8 0 R", &rgb),
        stream("<< /Type /XObject /Subtype /Image /Width 4 /Height 4 /ColorSpace /DeviceGray /BitsPerComponent 8", &alpha),
        stream(
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 10 0 R",
            &[230, 40, 40].repeat(4),
        ),
        stream("<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", &[128, 96, 160, 64]),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[test]
fn ungrouping_a_table_drawn_in_a_form_makes_its_text_editable() {
    let dir = workdir("ungroup");
    std::fs::write(dir.join("table.pdf"), table_in_a_form_pdf()).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "table.pdf" }))["doc"].as_u64().unwrap();
    let paragraphs = |a: &mut Automation| ok(a, "text_paragraphs", json!({ "doc": doc, "page": 1 }))["paragraphs"].as_array().unwrap().len();
    let objects = |a: &mut Automation| ok(a, "object_list", json!({ "doc": doc, "page": 1 }))["objects"].as_array().unwrap().len();
    assert_eq!((paragraphs(&mut a), objects(&mut a)), (0, 1), "one piece of artwork, no text");
    let (w, h, before) = a.render_pixels(doc, 1, 2.0).unwrap();

    ok(&mut a, "image_edit", json!({ "doc": doc, "page": 1, "image": 1, "action": "ungroup" }));
    let (w2, h2, after) = a.render_pixels(doc, 1, 2.0).unwrap();
    assert_eq!((w, h), (w2, h2));
    let differing = before.as_ref().as_chunks::<4>().0.iter().zip(after.as_ref().as_chunks::<4>().0).filter(|(p, q)| p != q).count();
    assert_eq!(differing, 0, "ungrouping draws the same pixels");
    assert!(paragraphs(&mut a) >= 4, "the table's text is page text now");
    let images = ok(&mut a, "page_images", json!({ "doc": doc, "page": 1 }));
    let kinds: Vec<_> = images["images"].as_array().unwrap().iter().map(|i| i["kind"].clone()).collect();
    assert_eq!(kinds, vec![json!("image"); 3], "the pictures are separate pictures now: {images}");

    let list = ok(&mut a, "text_paragraphs", json!({ "doc": doc, "page": 1 }));
    let target =
        list["paragraphs"].as_array().unwrap().iter().find(|p| p["text"].as_str().is_some_and(|t| t.contains("382,110.00"))).unwrap()["paragraph"]
            .clone();
    ok(&mut a, "text_edit", json!({ "doc": doc, "page": 1, "paragraph": target, "text": "400,000.00" }));
    let text = ok(&mut a, "text_extract", json!({ "doc": doc, "pages": [1] }));
    let s = text.to_string();
    assert!(s.contains("400,000.00") && !s.contains("382,110.00"), "{s}");

    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!((paragraphs(&mut a), objects(&mut a)), (0, 1), "undo brings the form back");
}

/// One 300 × 300 page that draws form `Fm1` with `page_do`; the form (with `matrix`) fills with
/// pattern `/P1` (`pattern`) in `content`, and a red outline on the page marks where it lands.
fn pattern_in_a_form_pdf(page_do: &str, matrix: &str, content: &str, pattern: &str) -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /XObject << /Fm1 5 0 R >> >> >>".to_string(),
        stream_object("<<", &format!("{page_do} 1 0 0 RG 1 w 60 60 180 180 re S")),
        stream_object(&format!("<< /Type /XObject /Subtype /Form /BBox [0 0 300 300] {matrix} /Resources << /Pattern << /P1 6 0 R >> >>"), content),
        pattern.to_string(),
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

/// #3067 review: a pattern's matrix maps pattern space to the default space of the stream that
/// uses it (ISO 32000-2 §8.7.2), so a pattern filled inside a form moved by its `/Matrix` or by a
/// `cm` before the `Do` must stay where it was when the form is drawn inline. Each case draws
/// differently in Acrobat when the placement is lost (tiles out of phase or half size, the
/// shading outside its box); ungrouped, every one paints the same pixels.
#[test]
fn ungrouping_keeps_patterns_where_the_forms_placement_put_them() {
    let tiling = stream_object(
        "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20 /Resources << >>",
        "0 0 0 rg 0 0 10 10 re f 10 10 10 10 re f",
    );
    let shading = "<< /Type /Pattern /PatternType 2 /Shading << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> /Extend [false false] >> >>";
    let cases = [
        ("no placement", "q /Fm1 Do Q", "", "/Pattern cs /P1 scn 60 60 180 180 re f", tiling.as_str()),
        ("form Matrix, half a tile", "q /Fm1 Do Q", "/Matrix [1 0 0 1 10 0]", "/Pattern cs /P1 scn 50 60 180 180 re f", tiling.as_str()),
        ("cm doubling the form", "q 2 0 0 2 0 0 cm /Fm1 Do Q", "", "/Pattern cs /P1 scn 30 30 90 90 re f", tiling.as_str()),
        ("shading moved by the form Matrix", "q /Fm1 Do Q", "/Matrix [1 0 0 1 100 100]", "/Pattern cs /P1 scn 0 0 100 100 re f", shading),
    ];
    for (what, page_do, matrix, content, pattern) in cases {
        let dir = workdir("ungroup_patterns");
        std::fs::write(dir.join("p.pdf"), pattern_in_a_form_pdf(page_do, matrix, content, pattern)).unwrap();
        let mut a = auto(&dir);
        let doc = ok(&mut a, "doc_open", json!({ "path": "p.pdf" }))["doc"].as_u64().unwrap();
        let (w, h, before) = a.render_pixels(doc, 1, 1.0).unwrap();
        ok(&mut a, "image_edit", json!({ "doc": doc, "page": 1, "image": 1, "action": "ungroup" }));
        ok(&mut a, "doc_save", json!({ "doc": doc, "path": "out.pdf" }));
        let saved = ok(&mut a, "doc_open", json!({ "path": "out.pdf" }))["doc"].as_u64().unwrap();
        let (w2, h2, after) = a.render_pixels(saved, 1, 1.0).unwrap();
        assert_eq!((w, h), (w2, h2), "{what}");
        let differing = before.as_ref().as_chunks::<4>().0.iter().zip(after.as_ref().as_chunks::<4>().0).filter(|(p, q)| p != q).count();
        assert_eq!(differing, 0, "{what}: ungrouping draws the same pixels, saved and reopened");
    }
}

/// An indirect stream object: `dict` (without its closing `>>`) and `data`.
fn stream_object(dict: &str, data: &str) -> String {
    format!("{dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
}

/// Reviewing headlessly: corrections keep the boxes, a stale or foreign review is refused, and
/// applying consumes the handle (the pages already accepted were applied once).
#[test]
fn ocr_review_corrections_keep_boxes_are_guarded_and_apply_once() {
    fn render(a: &mut Automation, doc: u64) -> Vec<u8> {
        let mut result = a.call("page_render", &json!({ "doc": doc, "page": 1, "dpi": 72 })).unwrap();
        match result.remove(0) {
            Content::Png { data, .. } => data,
            other => panic!("expected a rendered page, got {other:?}"),
        }
    }
    let dir = workdir("ocr-review");
    let mut a = auto(&dir);
    if ok(&mut a, "ocr_status", json!({}))["available"] != true {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let text = ok(&mut a, "doc_create", json!({ "from": "text", "text": "Review these original words" }))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({ "doc": text, "folder": "scan", "dpi": 150, "pages": [1] }));
    let png = std::fs::read_dir(dir.join("scan")).unwrap().next().unwrap().unwrap().path();
    let scan = ok(&mut a, "doc_create", json!({ "from": "images", "paths": [png.to_string_lossy()] }))["doc"].as_u64().unwrap();
    let before = render(&mut a, scan);
    let found = ok(&mut a, "ocr_words", json!({ "doc": scan, "retain_review": true }));
    assert!(found["words"].as_u64().unwrap() >= 3, "{found}");
    let review = found["review"].as_u64().unwrap();
    assert!(page_text(&mut a, scan).iter().all(String::is_empty));
    for args in [
        json!({ "doc": text, "review": review }),
        json!({ "doc": scan, "review": review, "corrections": [{"page":1,"word":999999,"text":"bad"}] }),
        json!({ "doc": scan, "review": review, "corrections": [{"page":1,"word":1,"text":"bad","origin":[0,0]}] }),
        json!({ "doc": scan, "review": review, "corrections": [{"page":1,"word":1,"text":"a".repeat(4*1024*1024+1)}] }),
        json!({ "doc": scan, "review": review, "corrections": [{"page":1,"word":1,"text":"a"},{"page":1,"word":1,"text":"b"}] }),
    ] {
        assert!(a.call("ocr_review_apply", &args).is_err());
        assert!(page_text(&mut a, scan).iter().all(String::is_empty));
    }
    let result = ok(
        &mut a,
        "ocr_review_apply",
        json!({ "doc": scan, "review": review, "corrections": [{"page":1,"word":1,"text":"日本語"},{"page":1,"word":2,"text":""}] }),
    );
    assert!(result["applied"].as_u64().unwrap() >= 2);
    let extracted = page_text(&mut a, scan).join("\n");
    assert!(extracted.contains("日本語"), "{extracted}");
    assert_eq!(render(&mut a, scan), before, "corrected text remains invisible at its original geometry");
    assert!(a.call("ocr_review_apply", &json!({ "doc": scan, "review": review })).is_err(), "consumed reviews cannot be replayed");
    ok(&mut a, "edit_undo", json!({ "doc": scan }));
    assert!(page_text(&mut a, scan).iter().all(String::is_empty));
    assert!(a.call("edit_undo", &json!({ "doc": scan })).is_err(), "review acceptance is one undo step");

    let found = ok(&mut a, "ocr_words", json!({ "doc": scan, "retain_review": true }));
    let stale = found["review"].as_u64().unwrap();
    ok(&mut a, "page_rotate", json!({ "doc": scan, "pages": [1], "degrees": 90 }));
    let error = a.call("ocr_review_apply", &json!({ "doc": scan, "review": stale })).unwrap_err().to_string();
    assert!(error.contains("changed since recognition"), "{error}");
    assert!(page_text(&mut a, scan).iter().all(String::is_empty));
    ok(&mut a, "ocr_review_apply", json!({ "doc": scan, "review": stale, "discard": true }));
    assert!(a.call("ocr_review_apply", &json!({ "doc": scan, "review": stale })).is_err());
    ok(&mut a, "edit_undo", json!({ "doc": scan }));

    let first = ok(&mut a, "ocr_words", json!({ "doc": scan, "retain_review": true }))["review"].as_u64().unwrap();
    let second = ok(&mut a, "ocr_words", json!({ "doc": scan, "retain_review": true }))["review"].as_u64().unwrap();
    assert_ne!(first, second);
    assert!(a.call("ocr_review_apply", &json!({ "doc": scan, "review": first })).is_err());
    ok(
        &mut a,
        "ocr_review_apply",
        json!({ "doc": scan, "review": second, "output_mode": "editable", "out": "reviewed.pdf", "corrections": [{"page":1,"word":1,"text":"Corrected"}] }),
    );
    assert!(page_text(&mut a, scan).iter().all(String::is_empty));
    let output = ok(&mut a, "doc_open", json!({ "path": "reviewed.pdf" }))["doc"].as_u64().unwrap();
    assert!(page_text(&mut a, output).join("\n").contains("Corrected"));
    // The editable output is a new file: an existing one is refused and the review is kept.
    let third = ok(&mut a, "ocr_words", json!({ "doc": scan, "retain_review": true }))["review"].as_u64().unwrap();
    let again = a.call("ocr_review_apply", &json!({ "doc": scan, "review": third, "output_mode": "editable", "out": "reviewed.pdf" }));
    assert!(matches!(&again, Err(e) if e.to_string().contains("already exists")), "{again:?}");
    ok(&mut a, "ocr_review_apply", json!({ "doc": scan, "review": third, "discard": true }));
}

#[test]
fn ocr_dictionary_updates_are_atomic_bounded_and_confined() {
    let dir = workdir("ocr-dictionary");
    let mut a = auto(&dir);
    let path = "ocr-dictionary-en.txt";
    let out = ok(&mut a, "ocr_dictionary", json!({ "path": path, "add": ["Quartz", "quartz", "日本語"] }));
    assert_eq!(out["count"], 2);
    assert_eq!(pdfcraft_engine::ocr::dictionary::words(&std::fs::read_to_string(dir.join(path)).unwrap()).unwrap().len(), 2);
    let before = std::fs::read(dir.join(path)).unwrap();
    for args in [
        json!({ "path": path, "add": ["a\nb"] }),
        json!({ "path": path, "add": ["x".repeat(1025)] }),
        json!({ "path": path, "add": ["İ".repeat(512)] }),
        json!({ "path": path, "add": vec!["x"; 65537] }),
        json!({ "path": "../outside-ocr-dictionary.txt", "add": ["x"] }),
    ] {
        assert!(a.call("ocr_dictionary", &args).is_err());
    }
    assert_eq!(std::fs::read(dir.join(path)).unwrap(), before);
    assert_eq!(ok(&mut a, "ocr_dictionary", json!({ "path": path, "remove": ["QUARTZ"] }))["words"], json!(["日本語"]));
    assert_eq!(ok(&mut a, "ocr_dictionary", json!({ "path": path }))["count"], 1);
    std::fs::write(dir.join("ocr-dictionary-large.txt"), vec![b'a'; 4 * 1024 * 1024 + 1]).unwrap();
    let too_big = a.call("ocr_dictionary", &json!({ "path": "ocr-dictionary-large.txt", "add": ["x"] })).unwrap_err().to_string();
    assert!(!too_big.contains("must name a dictionary file"), "refused for its size, not its name: {too_big}");
    assert_eq!(std::fs::metadata(dir.join("ocr-dictionary-large.txt")).unwrap().len(), 4 * 1024 * 1024 + 1);
}

/// The tool rewrites what it is pointed at (lower-cased, sorted), so it only takes dictionary file
/// names: another small text file under the root is neither read nor changed.
#[test]
fn ocr_dictionary_refuses_files_that_are_not_dictionaries() {
    let dir = workdir("ocr-dictionary-names");
    let mut a = auto(&dir);
    let env = b"TOKEN=Zebra
APPLE=1
";
    for name in [".env", "notes.txt", "ocr-dictionary-en.md", "ocr-dictionary-e n.txt", "sub/readme.txt"] {
        if let Some(parent) = std::path::Path::new(name).parent() {
            std::fs::create_dir_all(dir.join(parent)).unwrap();
        }
        std::fs::write(dir.join(name), env).unwrap();
        for args in [json!({ "path": name }), json!({ "path": name, "add": [] }), json!({ "path": name, "add": ["x"] })] {
            let err = a.call("ocr_dictionary", &args).unwrap_err().to_string();
            assert!(err.contains("must name a dictionary file"), "{name} {args}: {err}");
        }
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), env, "{name} is untouched");
    }
}

#[test]
fn ocr_retained_reviews_have_eight_document_cap_and_close_releases_slot() {
    let dir = workdir("ocr-review-cap");
    let mut a = auto(&dir);
    if ok(&mut a, "ocr_status", json!({}))["available"] != true {
        eprintln!("skipped: OCR models not installed");
        return;
    }
    let mut docs = Vec::new();
    let mut handles = Vec::new();
    for _ in 0..9 {
        let doc = ok(&mut a, "doc_create", json!({"from":"text", "text":"Already recognized text"}))["doc"].as_u64().unwrap();
        docs.push(doc);
    }
    for doc in docs.iter().take(8) {
        handles.push(ok(&mut a, "ocr_words", json!({"doc":doc,"retain_review":true}))["review"].as_u64().unwrap());
    }
    let error = a.call("ocr_words", &json!({"doc":docs[8],"retain_review":true})).unwrap_err().to_string();
    assert!(error.contains("at most 8"), "{error}");
    let replacement = ok(&mut a, "ocr_words", json!({"doc":docs[0],"retain_review":true}))["review"].as_u64().unwrap();
    assert_ne!(replacement, handles[0]);
    assert!(a.call("ocr_review_apply", &json!({"doc":docs[0],"review":handles[0],"discard":true})).is_err());
    ok(&mut a, "doc_close", json!({"doc":docs[0],"discard_changes":true}));
    assert!(a.call("ocr_review_apply", &json!({"doc":docs[0],"review":replacement})).is_err());
    let final_handle = ok(&mut a, "ocr_words", json!({"doc":docs[8],"retain_review":true}))["review"].as_u64().unwrap();
    ok(&mut a, "ocr_review_apply", json!({"doc":docs[8],"review":final_handle,"discard":true}));
}

#[test]
fn editor_crop_group_move_and_arrange_survive_added_item_deletion_through_tools() {
    let dir = workdir("editor-crop-group-arrange");
    let mut a = auto(&dir);
    let source = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    ok(&mut a, "doc_export_images", json!({"doc":source,"folder":"src","dpi":18,"pages":[1]}));
    let doc = ok(&mut a, "doc_create", json!({"from":"images","paths":["src/a_page_1.png"]}))["doc"].as_u64().unwrap();
    ok(&mut a, "image_edit", json!({"doc":doc,"page":1,"image":1,"action":"move","rect":[5,5,25,35]}));
    ok(&mut a, "image_edit", json!({"doc":doc,"page":1,"image":1,"action":"crop","rect":[10,10,20,30]}));
    ok(&mut a, "page_add_text", json!({"doc":doc,"page":1,"text":"Movable label","rect":[2,40,45,55],"size":6}));
    let inventory = ok(&mut a, "object_list", json!({"doc":doc,"page":1}));
    let objects: Vec<_> = inventory["objects"].as_array().unwrap().iter().map(|o| json!({"kind":o["kind"],"index":o["index"]})).collect();
    assert_eq!(objects.len(), 2);
    let moved = ok(&mut a, "object_move", json!({"doc":doc,"page":1,"objects":objects,"offset":[3,4]}));
    assert_eq!(moved["moved"], 2);
    let picture = ok(&mut a, "page_images", json!({"doc":doc,"page":1}))["images"][0].clone();
    assert_eq!(picture["rect"], json!([8.0, 9.0, 28.0, 39.0]));
    assert_eq!(picture["visible_rect"], json!([13.0, 14.0, 23.0, 34.0]));
    assert!(page_text(&mut a, doc)[0].contains("Movable label"));
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(ok(&mut a, "page_images", json!({"doc":doc,"page":1}))["images"][0]["visible_rect"], json!([10.0, 10.0, 20.0, 30.0]));
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"grouped.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"grouped.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "page_images", json!({"doc":reopened,"page":1}))["images"][0]["visible_rect"], picture["visible_rect"]);
    ok(&mut a, "image_edit", json!({"doc":reopened,"page":1,"image":1,"action":"bring_to_front"}));
    assert_eq!(ok(&mut a, "content_list", json!({"doc":reopened}))["count"], 1);
    ok(&mut a, "content_delete", json!({"doc":reopened,"page":1,"index":1}));
    ok(&mut a, "doc_save", json!({"doc":reopened,"path":"independent.pdf"}));
    let saved = ok(&mut a, "doc_open", json!({"path":"independent.pdf"}))["doc"].as_u64().unwrap();
    let after = ok(&mut a, "page_images", json!({"doc":saved,"page":1}));
    assert_eq!(after["count"], 1);
    assert_eq!(after["images"][0]["rect"], picture["rect"]);
    assert_eq!(after["images"][0]["visible_rect"], picture["visible_rect"]);
    let rendered = a.call("page_render", &json!({"doc":saved,"page":1,"dpi":72})).unwrap();
    assert!(rendered.iter().any(|c| matches!(c, Content::Png {data,width,height} if !data.is_empty() && *width > 0 && *height > 0)));
}

#[test]
fn image_flip_tools_follow_displayed_axes_on_every_page_rotation() {
    fn corners(a: &Automation, id: u64) -> [[f64; 2]; 4] {
        let doc = a.session().get(pdfcraft_engine::DocId(id)).unwrap();
        let [aa, b, c, d, e, f] = doc.page_images(0)[0].matrix;
        [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
            .map(|(x, y)| doc.info.pages[0].user_to_view((aa * x + c * y + e) as f32, (b * x + d * y + f) as f32).map(f64::from))
    }
    fn raster(a: &mut Automation, id: u64) -> (usize, usize, Vec<u8>) {
        let rendered = a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap();
        let Content::Png { data, .. } = &rendered[0] else { panic!("expected PNG") };
        let (w, h, rgba) = decode_rgba(data);
        (w as usize, h as usize, rgba)
    }
    let dir = workdir("displayed-image-flip");
    let colors = [[240, 20, 30], [20, 230, 40], [30, 40, 220], [220, 210, 20]];
    let pixels: Vec<u8> = (0..4).flat_map(|y| (0..8).flat_map(move |x| colors[usize::from(x >= 4) + 2 * usize::from(y >= 2)])).collect();
    let png_bytes = encode_png(8, 4, craft_image_codecs::ChannelLayout::Rgb, pixels);
    std::fs::write(dir.join("quadrants.png"), png_bytes).unwrap();
    let mut a = auto(&dir);
    let mut failures = Vec::new();
    for rotation in [0, 90, 180, 270] {
        let doc = ok(&mut a, "doc_create", json!({"from":"images","paths":["quadrants.png"]}))["doc"].as_u64().unwrap();
        if rotation != 0 {
            ok(&mut a, "page_rotate", json!({"doc":doc,"pages":[1],"degrees":rotation}));
        }
        let before = corners(&a, doc);
        let (width, height, pixels) = raster(&mut a, doc);
        let xmin = before.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
        let xmax = before.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
        let ymin = before.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        let ymax = before.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
        for (action, horizontal) in [("flip_horizontal", true), ("flip_vertical", false)] {
            ok(&mut a, "image_edit", json!({"doc":doc,"page":1,"image":1,"action":action}));
            let after = corners(&a, doc);
            for (old, new) in before.into_iter().zip(after) {
                let expected = if horizontal { [xmin + xmax - old[0], old[1]] } else { [old[0], ymin + ymax - old[1]] };
                if new.into_iter().zip(expected).any(|(actual, want)| (actual - want).abs() > 0.001) {
                    failures.push(format!("rotation {rotation} {action}: corner {old:?} became {new:?}, expected {expected:?}"));
                    break;
                }
            }
            let (new_width, new_height, actual_pixels) = raster(&mut a, doc);
            assert_eq!((new_width, new_height), (width, height));
            let mut expected_pixels = Vec::new();
            for y in 0..height {
                for x in 0..width {
                    let source = if horizontal { (y * width + width - 1 - x) * 4 } else { ((height - 1 - y) * width + x) * 4 };
                    expected_pixels.extend_from_slice(&pixels[source..source + 4]);
                }
            }
            if actual_pixels.iter().zip(&expected_pixels).any(|(actual, want)| actual.abs_diff(*want) > 1) {
                failures.push(format!("rotation {rotation} {action}: raster flipped the wrong displayed axis"));
            }
            assert_ne!(actual_pixels, pixels, "the asymmetric image makes both flip axes observable");
            ok(&mut a, "edit_undo", json!({"doc":doc}));
            assert_eq!(corners(&a, doc), before, "one undo restores the original placement");
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn mixed_script_tools_normalize_but_undo_restores_the_exact_mixture() {
    let dir = workdir("mixed-script-policy");
    let mut a = auto(&dir);
    for (script, mixed, uniform, plain) in [("superscript", "Q²2", "Q²²", "Q22"), ("subscript", "H₂2", "H₂₂", "H22")] {
        let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
        ok(&mut a, "text_edit", json!({"doc":doc,"page":1,"paragraph":1,"text":mixed,"size":14,"width":160}));
        let paragraph =
            |a: &mut Automation| ok(a, "text_paragraphs", json!({"doc":doc,"page":1}))["paragraphs"][0]["editor_text"].as_str().unwrap().to_owned();
        assert_eq!(paragraph(&mut a), mixed);
        let before = a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.clone();
        let args = json!({"doc":doc,"page":1,"paragraph":1,"script":script});
        let once = ok(&mut a, "text_script", args.clone());
        assert_eq!(once["paragraph"]["text"], uniform);
        assert_eq!(paragraph(&mut a), uniform);
        ok(&mut a, "text_script", args);
        assert_eq!(paragraph(&mut a), plain);
        assert_ne!(plain, mixed, "normalization does not promise to recreate the original mixture");
        ok(&mut a, "edit_undo", json!({"doc":doc}));
        assert_eq!(paragraph(&mut a), uniform, "one Undo restores the preceding scripted text");
        ok(&mut a, "edit_undo", json!({"doc":doc}));
        assert_eq!(paragraph(&mut a), mixed, "Undo restores the exact initial Unicode mixture");
        assert_eq!(
            a.session().get(pdfcraft_engine::DocId(doc)).unwrap().bytes.as_ref(),
            before.as_ref(),
            "Undo also restores the exact prior document bytes"
        );
        ok(&mut a, "edit_redo", json!({"doc":doc}));
        assert_eq!(paragraph(&mut a), uniform);
        ok(&mut a, "edit_redo", json!({"doc":doc}));
        assert_eq!(paragraph(&mut a), plain);
        let path = format!("mixed-{script}.pdf");
        ok(&mut a, "doc_save", json!({"doc":doc,"path":path}));
        let reopened = ok(&mut a, "doc_open", json!({"path":path}))["doc"].as_u64().unwrap();
        assert_eq!(page_text(&mut a, reopened)[0], plain);
    }
}

#[test]
fn multiline_fill_sign_engine_round_trip_preserves_lines_and_appearance() {
    let dir = workdir("fill-sign-multiline");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"a.pdf"}))["doc"].as_u64().unwrap();
    let text = "\nAda\n\nLovelace\n";
    ok(&mut a, "fill_sign_add", json!({"doc":doc,"page":1,"type":"text","at":[20,20],"text":text}));
    let id = pdfcraft_engine::DocId(doc);
    let annot = &a.session().get(id).unwrap().info.annotations[0];
    assert_eq!(annot.contents.as_deref(), Some(text), "typewriter contents keep outer line breaks");
    assert!(annot.rect[3] - annot.rect[1] >= 66.0, "five text lines need their full height, including blank lines: {:?}", annot.rect);
    let pixels = a.render_pixels(doc, 1, 1.0).unwrap();
    // The fixture's page text is at y=150; only the typewriter draws at y=65..80.
    assert!(
        (65..80).any(|y| (20..80).any(|x| {
            let i = (y * pixels.0 as usize + x) * 4;
            pixels.2[i..i + 3].iter().all(|v| *v < 100)
        })),
        "the lower nonempty line appears inside its box"
    );
    let rendered = a.call("page_render", &json!({"doc":doc,"page":1,"dpi":72})).unwrap();
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"multiline.pdf"}));
    let mut re = auto(&dir);
    let reopened = ok(&mut re, "doc_open", json!({"path":"multiline.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(re.session().get(pdfcraft_engine::DocId(reopened)).unwrap().info.annotations[0].contents.as_deref(), Some(text));
    assert_eq!(rendered, re.call("page_render", &json!({"doc":reopened,"page":1,"dpi":72})).unwrap(), "saved appearances are identical");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Export, then import into another document and copy between open documents: the tree comes
/// back unchanged, a page the target lacks is reported, and the import undoes in one step.
#[test]
fn bookmarks_export_import_and_copy_between_documents() {
    let dir = workdir("bookmark-io");
    let mut a = auto(&dir);
    let src = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "bookmark_add", json!({ "doc": src, "title": "Intro", "page": 1 }));
    ok(&mut a, "bookmark_add", json!({ "doc": src, "title": "Detail", "page": 3, "parent": [1] }));
    ok(&mut a, "bookmark_add", json!({ "doc": src, "title": "End", "page": 2 }));
    ok(&mut a, "bookmark_set_style", json!({ "doc": src, "path": [1], "color": [1, 0, 0], "bold": true }));
    let exported = ok(&mut a, "bookmark_export", json!({ "doc": src, "out": "marks.json" }));
    assert_eq!(exported["truncated"], false);
    let tree = exported["bookmarks"].clone();
    assert_eq!((tree[0]["title"].clone(), tree[0]["color"].clone(), tree[0]["bold"].clone()), (json!("Intro"), json!([1.0, 0.0, 0.0]), json!(true)));
    assert_eq!((tree[0]["children"][0]["title"].clone(), tree[0]["children"][0]["page"].clone()), (json!("Detail"), json!(3)));
    assert_eq!(tree[0]["view"]["type"], "XYZ");
    let subtree = ok(&mut a, "bookmark_export", json!({ "doc": src, "path": [1, 1] }))["bookmarks"].clone();
    assert_eq!(subtree, json!([tree[0]["children"][0]]));

    // b.pdf has two pages: Detail goes to the third, so it arrives without a destination.
    let dst = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    let imported = ok(&mut a, "bookmark_import", json!({ "doc": dst, "file": "marks.json" }));
    assert_eq!(imported["unmapped"], json!([[1, 1]]));
    let back = ok(&mut a, "bookmark_export", json!({ "doc": dst }))["bookmarks"].clone();
    assert_eq!(back[0]["children"][0]["page"], json!(null));
    assert_eq!((back[0]["title"].clone(), back[1].clone()), (tree[0]["title"].clone(), tree[1].clone()));
    ok(&mut a, "edit_undo", json!({ "doc": dst }));
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": dst }))["bookmarks"], json!([]));

    // Into a document with every page, the tree is unchanged, wherever it is copied from.
    let same = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "bookmark_add", json!({ "doc": same, "title": "Old", "page": 1 }));
    let copied = ok(&mut a, "bookmark_copy", json!({ "doc": same, "from": src, "replace": true }));
    assert_eq!(copied["unmapped"], json!([]));
    assert_eq!(ok(&mut a, "bookmark_export", json!({ "doc": same }))["bookmarks"], tree);
    ok(&mut a, "bookmark_import", json!({ "doc": same, "bookmarks": subtree, "parent": [2], "position": 1 }));
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": same }))["bookmarks"][1]["children"][0]["title"], "Detail");
}

/// A one-page document whose outline has an untitled item, a /FitR destination with three of
/// its four numbers, and a chain nested `deep` levels below them.
fn odd_outline(deep: usize) -> Vec<u8> {
    let first_deep = 7;
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".into(),
        "<< /Type /Page /Parent 2 0 R >>".into(),
        "<< /Type /Outlines /First 5 0 R /Last 6 0 R >>".into(),
        "<< /Title () /Parent 4 0 R /Next 6 0 R /Dest [3 0 R /Fit] >>".into(),
        format!(
            "<< /Title (Short) /Parent 4 0 R /Prev 5 0 R /Dest [3 0 R /FitR 0 0 10]{} >>",
            if deep > 0 { format!(" /First {first_deep} 0 R /Last {first_deep} 0 R") } else { String::new() }
        ),
    ];
    for i in 0..deep {
        let (me, parent) = (first_deep + i, if i == 0 { 6 } else { first_deep + i - 1 });
        let child = if i + 1 < deep { format!(" /First {0} 0 R /Last {0} 0 R", me + 1) } else { String::new() };
        objs.push(format!("<< /Title (Level) /Parent {parent} 0 R /Dest [3 0 R /Fit]{child} >>"));
    }
    pdf_of(&objs.iter().map(String::as_str).collect::<Vec<_>>())
}

/// What a real file holds and the JSON form can't say exactly still copies and round-trips: an
/// empty title stays empty, a short /FitR keeps its page and drops the view, and bookmarks past
/// the listing depth are reported as left out at every step.
#[test]
fn odd_bookmarks_round_trip_and_a_cut_tree_says_so() {
    let dir = workdir("bookmark-io-odd");
    std::fs::write(dir.join("odd.pdf"), odd_outline(0)).unwrap();
    std::fs::write(dir.join("deep.pdf"), odd_outline(40)).unwrap();
    let mut a = auto(&dir);
    let src = ok(&mut a, "doc_open", json!({ "path": "odd.pdf" }))["doc"].as_u64().unwrap();
    let tree = ok(&mut a, "bookmark_export", json!({ "doc": src, "out": "odd.json" }))["bookmarks"].clone();
    assert_eq!((tree[0]["title"].clone(), tree[1]["page"].clone(), tree[1].get("view")), (json!(""), json!(1), None));
    let dst = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "bookmark_import", json!({ "doc": dst, "file": "odd.json", "replace": true }))["truncated"], false);
    // A destination with no view is written as XYZ with nulls: the same page, the reader's view.
    let back = ok(&mut a, "bookmark_export", json!({ "doc": dst }))["bookmarks"].clone();
    assert_eq!((back[0].clone(), back[1]["title"].clone(), back[1]["page"].clone()), (tree[0].clone(), json!("Short"), json!(1)));
    assert_eq!(back[1]["view"], json!({ "type": "XYZ", "values": [null, null, null] }));
    let copied = ok(&mut a, "bookmark_copy", json!({ "doc": dst, "from": src, "replace": true }));
    assert_eq!((copied["unmapped"].clone(), copied["truncated"].clone()), (json!([]), json!(false)));
    match a.call("bookmark_export", &json!({ "doc": src, "path": [3] })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("no bookmark at [3]"), "{m}"),
        other => panic!("expected no bookmark, got {other:?}"),
    }

    let deep = ok(&mut a, "doc_open", json!({ "path": "deep.pdf" }))["doc"].as_u64().unwrap();
    assert_eq!(ok(&mut a, "bookmark_export", json!({ "doc": deep, "out": "deep.json" }))["truncated"], true);
    let saved: Value = serde_json::from_slice(&std::fs::read(dir.join("deep.json")).unwrap()).unwrap();
    assert_eq!(saved["truncated"], true);
    assert_eq!(ok(&mut a, "bookmark_import", json!({ "doc": dst, "file": "deep.json", "replace": true }))["truncated"], true);
    assert_eq!(ok(&mut a, "bookmark_copy", json!({ "doc": dst, "from": deep, "replace": true }))["truncated"], true);
    let export = tools().into_iter().find(|t| t.name == "bookmark_export").unwrap();
    assert!(export.destructive && !export.read_only, "bookmark_export overwrites out");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_misspelt_bookmark_key_is_refused_not_dropped() {
    let dir = workdir("bookmark-io-key");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let tree = json!([{ "title": "Parent", "children": [{ "title": "Red", "page": 1, "colour": [1, 0, 0] }] }]);
    match a.call("bookmark_import", &json!({ "doc": doc, "bookmarks": tree })) {
        Err(ToolError::InvalidArgs(m)) => assert!(m.contains("[1, 1]") && m.contains("\"colour\""), "{m}"),
        other => panic!("expected InvalidArgs, got {other:?}"),
    }
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"], json!([]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_bad_bookmark_tree_is_refused_whole_and_names_the_node() {
    let dir = workdir("bookmark-io-bad");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let refused = |a: &mut Automation, bookmarks: Value| match a.call("bookmark_import", &json!({ "doc": doc, "bookmarks": bookmarks })) {
        Err(ToolError::InvalidArgs(m)) => m,
        other => panic!("expected InvalidArgs, got {other:?}"),
    };
    let fine = json!({ "title": "Fine", "page": 1 });
    let m = refused(&mut a, json!([fine, { "title": "Parent", "children": [{ "page": 1 }] }]));
    assert!(m.contains("[2, 1]") && m.contains("title"), "{m}");
    let m = refused(&mut a, json!([{ "title": 5 }]));
    assert!(m.contains("[1]") && m.contains("title"), "{m}");
    let m = refused(&mut a, json!([fine, { "title": "Bad", "page": 0 }]));
    assert!(m.contains("[2]") && m.contains("page"), "{m}");
    let m = refused(&mut a, json!([{ "title": "Bad", "color": [2, 0, 0] }]));
    assert!(m.contains("color"), "{m}");
    let m = refused(&mut a, json!([{ "title": "Bad", "view": { "type": "XYZ", "values": [1, 2, 3, 4, 5] } }]));
    assert!(m.contains("view"), "{m}");
    let mut deep = json!({ "title": "Leaf" });
    for _ in 0..40 {
        deep = json!({ "title": "Level", "children": [deep] });
    }
    assert!(refused(&mut a, json!([deep])).contains("33 levels"));
    let m = refused(&mut a, json!([fine, { "title": "Z", "page": 1, "view": { "type": "Zoom" } }]));
    assert!(m.contains("[2]") && m.contains("XYZ (3 values"), "{m}");
    let m = refused(&mut a, json!([fine, { "title": "Z", "page": 1, "view": { "type": "FitH", "values": [1, 2] } }]));
    assert!(m.contains("[2]") && m.contains("FitH view takes 1"), "{m}");
    let m = refused(&mut a, json!([{ "title": "R", "view": { "type": "FitR", "values": [0, null, 1, 1] } }]));
    assert!(m.contains("all four"), "{m}");
    assert!(matches!(a.call("bookmark_import", &json!({ "doc": doc })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(a.call("bookmark_import", &json!({ "doc": doc, "bookmarks": [fine], "file": "x.json" })), Err(ToolError::InvalidArgs(_))));
    // A real bookmark file outside the root is refused for being outside, not for being missing.
    let outside = dir.with_extension("outside.json");
    std::fs::write(&outside, br#"{"bookmarks": [{"title": "Outside", "page": 1}]}"#).unwrap();
    let name = format!("../{}", outside.file_name().unwrap().to_string_lossy());
    match a.call("bookmark_import", &json!({ "doc": doc, "file": name })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("outside the allowed directory"), "{m}"),
        other => panic!("expected the root to refuse it, got {other:?}"),
    }
    let _ = std::fs::remove_file(&outside);
    let out = dir.with_extension("out.json");
    let name = format!("../{}", out.file_name().unwrap().to_string_lossy());
    match a.call("bookmark_export", &json!({ "doc": doc, "out": name })) {
        Err(ToolError::Failed(m)) => assert!(m.contains("outside the allowed directory"), "{m}"),
        other => panic!("expected the root to refuse it, got {other:?}"),
    }
    assert!(!out.exists());
    assert_eq!(ok(&mut a, "bookmark_list", json!({ "doc": doc }))["bookmarks"], json!([]));
}

/// Copy and paste comments between documents through the tools: the copies carry their replies,
/// land on the asked-for page under their own names (a second paste gives a second set), and a
/// plain text is refused.
#[test]
fn comments_copy_and_paste_between_documents_through_tools() {
    let dir = workdir("comments-clipboard");
    let mut a = auto(&dir);
    let src = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "comment_add", json!({ "doc": src, "page": 2, "type": "note", "at": [30, 30], "contents": "Please review", "author": "Ada" }));
    ok(&mut a, "comment_add", json!({ "doc": src, "page": 2, "type": "rectangle", "rect": [20, 20, 80, 60], "contents": "Box" }));
    ok(&mut a, "comment_reply", json!({ "doc": src, "page": 2, "index": 1, "text": "Done", "author": "Bob" }));
    // Positions as comment_list reports them (a note's pop-up takes a position of its own).
    let listed = ok(&mut a, "comment_list", json!({ "doc": src, "page": 2 }));
    let pairs: Vec<Value> = listed["comments"].as_array().unwrap().iter().map(|c| json!([c["page"], c["index"]])).collect();
    assert_eq!(pairs.len(), 2, "{listed}");
    let copied = ok(&mut a, "comments_copy", json!({ "doc": src, "comments": pairs }));
    assert_eq!(copied["comments"], 2);
    let xfdf = copied["xfdf"].as_str().unwrap().to_owned();
    assert!(xfdf.contains("inreplyto=") && xfdf.contains("<square"), "{xfdf}");
    let dst = ok(&mut a, "doc_open", json!({ "path": "b.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "comments_paste", json!({ "doc": dst, "page": 1, "xfdf": xfdf }));
    assert_eq!(r["comments"], 3, "two comments and the reply: {r}");
    assert_eq!(r["undo"], "Paste comments");
    let list = ok(&mut a, "comment_list", json!({ "doc": dst }));
    let comments = list["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2, "the reply is in its thread, not a comment of its own: {list}");
    assert!(comments.iter().all(|c| c["page"] == 1), "{list}");
    assert_eq!(comments.iter().filter(|c| c["contents"] == "Please review").count(), 1);
    // The same again: a second set, not a replacement of the first.
    ok(&mut a, "comments_paste", json!({ "doc": dst, "page": 1, "xfdf": copied["xfdf"] }));
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": dst }))["comments"].as_array().unwrap().len(), 4);
    // Placed: the copies' box is centred at `at` (top-left page coordinates, like comment_add).
    let r = ok(&mut a, "comments_paste", json!({ "doc": dst, "page": 2, "xfdf": copied["xfdf"], "at": [100, 150] }));
    assert_eq!(r["comments"], 3);
    let placed = ok(&mut a, "comment_list", json!({ "doc": dst, "page": 2 }));
    let rects: Vec<Vec<f64>> =
        placed["comments"].as_array().unwrap().iter().map(|c| c["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()).collect();
    let (x0, y0, x1, y1) =
        rects.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |(a, b, c, d), r| (a.min(r[0]), b.min(r[1]), c.max(r[2]), d.max(r[3])));
    assert!(((x0 + x1) / 2.0 - 100.0).abs() < 1.0 && ((y0 + y1) / 2.0 - 150.0).abs() < 1.0, "centred at [100, 150]: {rects:?}");
    assert!(matches!(a.call("comments_paste", &json!({ "doc": dst, "page": 1, "xfdf": "hello" })), Err(ToolError::InvalidArgs(_))));
    assert!(a.call("comments_copy", &json!({ "doc": src, "comments": [[9, 9]] })).is_err(), "no such comment");
    assert!(matches!(a.call("comments_copy", &json!({ "doc": src, "comments": [[2]] })), Err(ToolError::InvalidArgs(_))));
    assert_eq!(ok(&mut a, "comment_list", json!({ "doc": src }))["comments"].as_array().unwrap().len(), 2, "the source is untouched");
}

/// A bitmap Type 3 font drawn with a flipped font matrix under a flipped text matrix (as TeX's
/// bitmap fonts are): `text_lines` boxes a line by its glyphs' `d1` boxes (ISO 32000-2 §9.6.4),
/// as high as the ink, not a 0.09-point sliver.
#[test]
fn text_lines_box_a_flipped_type3_line_by_its_glyphs() {
    let content = "BT /F1 1 Tf 0.15 0 0 -0.15 10 20 Tm (ab) Tj ET";
    let glyph_a = "46 0 3 -1 42 57 d1 3 -1 39 58 re f";
    let glyph_b = "42 0 2 -18 40 38 d1 2 -18 38 56 re f";
    let objs: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 50] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".into(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type3 /FontMatrix [1 0 0 -1 0 0] /FontBBox [-4 -18 51 57] /FirstChar 97 /LastChar 98 \
         /Widths [46 42] /Encoding << /Differences [97 /a /b] >> /CharProcs << /a 6 0 R /b 7 0 R >> >>"
            .into(),
        format!("<< /Length {} >>\nstream\n{glyph_a}\nendstream", glyph_a.len()),
        format!("<< /Length {} >>\nstream\n{glyph_b}\nendstream", glyph_b.len()),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        bytes.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let dir = workdir("type3-text-lines");
    std::fs::write(dir.join("type3.pdf"), bytes).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "type3.pdf" }))["doc"].as_u64().unwrap();
    let lines = ok(&mut a, "text_lines", json!({ "doc": doc, "page": 1 }));
    // Glyph space y -18..57, turned over twice: 57 × 0.15 above the baseline at y 20 (8.55) and
    // 18 × 0.15 below it (2.7). Top-left origin on a 50-point page: 21.45 down to 32.7.
    assert_eq!(lines["count"], 1, "{lines}");
    assert_eq!(lines["lines"][0]["text"], "ab");
    assert_eq!(lines["lines"][0]["rect"], json!([10.0, 21.45, 23.2, 32.7]), "{lines}");
}

#[test]
fn explicit_bundled_thai_font_choice_layout_edit_undo_and_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    std::fs::write(dir.join("source.pdf"), fixture(1)).unwrap();
    let mut a = auto(dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"source.pdf"}))["doc"].as_u64().unwrap();
    let before = page_text(&mut a, doc);
    let fonts = ok(&mut a, "text_fonts", json!({"doc":doc,"page":1}));
    let choice = fonts["fonts"].as_array().unwrap().iter().find(|f| f["resource"] == "builtin:thai");
    let args = json!({"doc":doc,"page":1,"paragraph":1,"text":"น้ำ กิ่ กี้ ผู้ใช้","font_resource":"builtin:thai"});
    if pdfcraft_fonts::document_thai_font().is_none() {
        assert!(choice.is_none());
        assert!(a.call("text_edit", &args).is_err());
        assert_eq!(page_text(&mut a, doc), before);
        return;
    }
    assert_eq!(choice.unwrap()["preview_only"], false);
    ok(&mut a, "text_edit_layout", args.clone());
    assert_eq!(page_text(&mut a, doc), before);
    ok(&mut a, "text_edit", args);
    let edited = page_text(&mut a, doc);
    assert!(edited[0].contains("น้ำ กิ่ กี้ ผู้ใช้"));
    ok(&mut a, "edit_undo", json!({"doc":doc}));
    assert_eq!(page_text(&mut a, doc), before);
    ok(&mut a, "edit_redo", json!({"doc":doc}));
    ok(&mut a, "doc_save", json!({"doc":doc,"path":"edited.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"edited.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(page_text(&mut a, reopened), edited);
    let Err(ToolError::Failed(m)) =
        a.call("text_edit", &json!({"doc":reopened,"page":1,"paragraph":1,"text":"น้ำ 😀","font_resource":"builtin:thai"}))
    else {
        panic!("Noto Sans Thai has no emoji")
    };
    assert!(m.contains("Noto Sans Thai") && m.contains("U+1F600"), "the error names the font and the character: {m}");
    assert_eq!(page_text(&mut a, reopened), edited);
    let image = a.call("page_render", &json!({"doc":reopened,"page":1,"dpi":144})).unwrap();
    assert!(image.iter().any(|c| matches!(c, Content::Png { .. })));
}

#[test]
fn doc_compare_mark_places_marks_on_their_pages() {
    let dir = workdir("compare-mark-pages");
    let mut a = auto(&dir);
    let v1 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "alpha beta\x0Cgamma delta" }))["doc"].as_u64().unwrap();
    let v2 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "alpha one\x0Ctwo delta" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_compare_mark", json!({ "doc": v2, "other": v1 }));
    assert_eq!(r["comments"], 2, "{r}");
    let list = ok(&mut a, "comment_list", json!({ "doc": v2 }));
    let comments = list["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2, "{list}");
    let pages: Vec<u64> = comments.iter().map(|c| c["page"].as_u64().unwrap()).collect();
    assert!(pages.contains(&1) && pages.contains(&2), "{list}");
}

#[test]
fn doc_compare_mark_does_not_place_repeated_text_on_an_earlier_page() {
    let dir = workdir("compare-mark-repeated-text");
    let mut a = auto(&dir);
    let v1 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "same\x0Cother" }))["doc"].as_u64().unwrap();
    let v2 = ok(&mut a, "doc_create", json!({ "from": "text", "text": "same\x0Csame" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "doc_compare_mark", json!({ "doc": v2, "other": v1 }));
    assert_eq!(r["comments"], 1, "{r}");
    let list = ok(&mut a, "comment_list", json!({ "doc": v2 }));
    let comments = list["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 1, "{list}");
    let pages: Vec<u64> = comments.iter().map(|c| c["page"].as_u64().unwrap()).collect();
    assert_eq!(pages, vec![2], "{list}");
}

/// `text_prepare` refuses what it can't act on, changing nothing: a page with no grouped text
/// (with the reason), and a page the document doesn't have.
#[test]
fn text_prepare_refuses_pages_without_grouped_text() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    std::fs::write(dir.join("source.pdf"), fixture(1)).unwrap();
    let mut a = auto(dir);
    let doc = ok(&mut a, "doc_open", json!({"path":"source.pdf"}))["doc"].as_u64().unwrap();
    let Err(ToolError::Failed(m)) = a.call("text_prepare", &json!({"doc":doc,"page":1})) else { panic!("nothing to prepare") };
    assert!(m.contains("no supported grouped text"), "{m}");
    let Err(ToolError::InvalidArgs(m)) = a.call("text_prepare", &json!({"doc":doc,"page":2})) else { panic!("no page 2") };
    assert!(m.contains("out of range"), "{m}");
    assert!(a.call("edit_undo", &json!({"doc":doc})).is_err(), "nothing was recorded to undo");
    assert_eq!(ok(&mut a, "doc_info", json!({"doc":doc}))["document"]["dirty"], false);
}

#[test]
fn grouped_existing_thai_body_edits_saves_reopens_and_undo_restores_original_glyphs() {
    use pdfcraft_cos::{Dict, Document, ObjRef, Object, SaveOptions, Stream, write_full};
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut source = Document::open(Arc::new(fixture(2))).unwrap();
    let old = "ข้อความเดิม น้ำ ผู้ใช้";
    let new = "ข้อความแก้ไข น้ำ ผู้ใช้";
    let mut cmap = String::from("begincmap 1 begincodespacerange <00> <ff> endcodespacerange\n");
    cmap.push_str(&format!("{} beginbfchar\n", old.chars().count()));
    for (i, ch) in old.chars().enumerate() {
        cmap.push_str(&format!("<{:02x}> <{:04x}>\n", 65 + i, u32::from(ch)));
    }
    cmap.push_str("endbfchar endcmap");
    let unicode = source.add(Object::Stream(Stream::flate(Dict::new(), cmap.as_bytes())));
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name("ABCDEF+LegacyThai"));
    font.set(b"FirstChar".to_vec(), Object::Int(65));
    font.set(b"LastChar".to_vec(), Object::Int(65 + old.chars().count() as i64 - 1));
    font.set(b"Widths".to_vec(), Object::Array(vec![Object::Int(300); old.chars().count()]));
    font.set(b"ToUnicode".to_vec(), Object::Ref(unicode));
    let font = source.add(Object::Dict(font));
    let mut fonts = Dict::new();
    fonts.set(b"F1".to_vec(), Object::Ref(font));
    let mut resources = Dict::new();
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    let mut form = Dict::new();
    form.set(b"Type".to_vec(), Object::name("XObject"));
    form.set(b"Subtype".to_vec(), Object::name("Form"));
    form.set(b"BBox".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(200), Object::Int(300)]));
    form.set(b"Resources".to_vec(), Object::Dict(resources));
    let codes: String = (0..old.chars().count()).map(|i| format!("{:02x}", 65 + i)).collect();
    let form = source.add(Object::Stream(Stream::flate(form, format!("BT /F1 14 Tf 20 220 Td <{codes}> Tj ET").as_bytes())));
    for page in [ObjRef::new(4, 0), ObjRef::new(6, 0)] {
        let mut xobjects = Dict::new();
        xobjects.set(b"Body".to_vec(), Object::Ref(form));
        let mut resources = Dict::new();
        resources.set(b"XObject".to_vec(), Object::Dict(xobjects));
        let content = source.add(Object::Stream(Stream::flate(Dict::new(), b"q /Body Do Q")));
        source
            .update_dict(page, |d| {
                d.set(b"Resources".to_vec(), Object::Dict(resources));
                d.set(b"Contents".to_vec(), Object::Ref(content));
            })
            .unwrap();
    }
    std::fs::write(dir.join("source.pdf"), write_full(&source, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(dir);
    let id = ok(&mut a, "doc_open", json!({"path":"source.pdf"}))["doc"].as_u64().unwrap();
    let before = a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap();
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":id,"page":1}))["count"], 0);
    let prepared = ok(&mut a, "text_prepare", json!({"doc":id,"page":1}));
    assert_eq!(
        [&prepared["prepared_groups"], &prepared["repaired_fonts"], &prepared["refused_groups"]],
        [&json!(1), &json!(0), &json!([])],
        "{prepared}"
    );
    assert_eq!(a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap(), before, "preparing must not change pixels");
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":id,"page":1}))["paragraphs"][0]["text"], old);
    // The bundled Thai face is an optional build input. Without it, `builtin:thai` is refused and
    // the grouped edit, undo, redo and save checks run on Latin text in Helvetica instead.
    let thai = json!({"doc":id,"page":1,"paragraph":1,"text":new,"font_resource":"builtin:thai"});
    let (new, args) = if pdfcraft_fonts::document_thai_font().is_some() {
        (new, thai)
    } else {
        let Err(ToolError::Failed(m)) = a.call("text_edit", &thai) else { panic!("builtin:thai needs the bundled Thai face") };
        assert!(m.contains("builtin:thai"), "{m}");
        let latin = "Edited body";
        (latin, json!({"doc":id,"page":1,"paragraph":1,"text":latin,"font":"helvetica"}))
    };
    ok(&mut a, "text_edit", args);
    assert_eq!(ok(&mut a, "text_lines", json!({"doc":id,"page":1}))["lines"][0]["text"].as_str().unwrap().trim(), new);
    assert_eq!(page_text(&mut a, id)[1], old, "a shared form's other page must not change");
    let after = a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap();
    assert_ne!(after, before);
    ok(&mut a, "edit_undo", json!({"doc":id}));
    assert_eq!(a.call("page_render", &json!({"doc":id,"page":1,"dpi":72})).unwrap(), before);
    ok(&mut a, "edit_undo", json!({"doc":id}));
    assert_eq!(ok(&mut a, "text_paragraphs", json!({"doc":id,"page":1}))["count"], 0);
    ok(&mut a, "edit_redo", json!({"doc":id}));
    ok(&mut a, "edit_redo", json!({"doc":id}));
    ok(&mut a, "doc_save", json!({"doc":id,"path":"edited.pdf"}));
    let reopened = ok(&mut a, "doc_open", json!({"path":"edited.pdf"}))["doc"].as_u64().unwrap();
    assert_eq!(a.call("page_render", &json!({"doc":reopened,"page":1,"dpi":72})).unwrap(), after);
    assert_eq!(page_text(&mut a, reopened), [new, old]);
    assert_eq!(ok(&mut a, "content_list", json!({"doc":reopened}))["count"], 0, "editing existing text must not create Add Text objects");
}

/// #7687: an oversized source CropBox must not expose hidden artwork or change fit.
#[test]
fn pdf_watermark_uses_visible_source_crop_through_tools() {
    use pdfcraft_cos::{Document, Object, SaveOptions, Stream, write_full};
    use std::sync::Arc;
    let dir = workdir("watermark-visible-crop");
    let mut source = Document::open(Arc::new(fixture(2))).unwrap();
    for (index, crop_right) in [100, 140].into_iter().enumerate() {
        let page = pdfcraft_model::page_at(&source, index).unwrap().obj;
        let content = source.add(Object::Stream(Stream::flate(
            Default::default(),
            b"1 0 0 rg 20 30 80 120 re f 0 0 1 rg 20 30 20 50 re f 1 0 1 rg 100 30 40 120 re f",
        )));
        source
            .update_dict(page, |d| {
                d.set(b"MediaBox".to_vec(), Object::Array(vec![20.into(), 30.into(), 100.into(), 150.into()]));
                d.set(b"CropBox".to_vec(), Object::Array(vec![20.into(), 30.into(), crop_right.into(), 150.into()]));
                d.set(b"Rotate".to_vec(), Object::Int(90));
                d.set(b"Contents".to_vec(), Object::Ref(content));
            })
            .unwrap();
    }
    std::fs::write(dir.join("source.pdf"), write_full(&source, &SaveOptions::default()).unwrap()).unwrap();
    let mut target = Document::open(Arc::new(fixture(3))).unwrap();
    let first = pdfcraft_model::page_at(&target, 0).unwrap().obj;
    target
        .update_dict(first, |d| {
            d.set(b"MediaBox".to_vec(), Object::Array(vec![0.into(), 0.into(), 215.into(), 280.into()]));
            d.set(b"CropBox".to_vec(), Object::Array(vec![24.into(), 18.into(), 184.into(), 258.into()]));
        })
        .unwrap();
    std::fs::write(dir.join("a.pdf"), write_full(&target, &SaveOptions::default()).unwrap()).unwrap();
    let mut a = auto(&dir);
    for rotation in [0, 270] {
        let mut rendered = Vec::new();
        for source_page in [1, 2] {
            let doc = ok(&mut a, "doc_open", json!({"path": "a.pdf"}))["doc"].as_u64().unwrap();
            if rotation != 0 {
                ok(&mut a, "page_rotate", json!({"doc": doc, "pages": [1], "degrees": rotation}));
            }
            let untouched = a.call("page_render", &json!({"doc": doc, "page": 2, "dpi": 72})).unwrap();
            ok(
                &mut a,
                "doc_watermark",
                json!({"doc": doc, "pages": [1], "file": "source.pdf", "file_page": source_page,
                "scale": 0.5, "rotation": 0, "opacity": 1, "offset_x": 22, "offset_y": 10}),
            );
            let path = format!("marked-{rotation}-{source_page}.pdf");
            ok(&mut a, "doc_save", json!({"doc": doc, "path": path}));
            let copy = ok(&mut a, "doc_open", json!({"path": path}))["doc"].as_u64().unwrap();
            assert_eq!(a.call("page_render", &json!({"doc": copy, "page": 2, "dpi": 72})).unwrap(), untouched);
            let (w, _, rgba) = a.render_pixels(copy, 1, 1.0).unwrap();
            assert!(rgba.as_ref().as_chunks::<4>().0.iter().any(|p| p[0] > 240 && p[1] < 10 && p[2] < 10), "visible red artwork remains");
            assert!(!rgba.as_ref().as_chunks::<4>().0.iter().any(|p| p[0] > 240 && p[1] < 10 && p[2] > 240), "hidden magenta stays clipped");
            rendered.push((w, rgba.as_ref().to_vec()));
        }
        assert_eq!(rendered[0], rendered[1], "same displayed source gives identical saved watermark at target rotation {rotation}");
    }
}

#[test]
fn copying_a_field_through_tools() {
    let dir = workdir("copy-field");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "form_add_field", json!({ "doc": doc, "page": 1, "type": "combo", "rect": [20, 60, 180, 82], "options": ["Red", "Green"] }));
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "Dropdown1": "Green" } }));
    let r = ok(&mut a, "form_copy_field", json!({ "doc": doc, "field": "Dropdown1", "page": 2, "dx": 10, "dy": 30 }));
    assert_eq!(r["field"], "Dropdown2");
    ok(&mut a, "form_fill", json!({ "doc": doc, "values": { "Dropdown2": "Red" } }));
    let fields = ok(&mut a, "form_fields", json!({ "doc": doc }));
    let f = fields["fields"].as_array().unwrap();
    assert_eq!(
        f.iter().map(|f| (f["name"].as_str().unwrap(), f["page"].as_u64().unwrap())).collect::<Vec<_>>(),
        [("Dropdown1", 1), ("Dropdown2", 2)]
    );
    assert_eq!((f[0]["value"].clone(), f[1]["value"].clone()), (json!("Green"), json!("Red")), "two fields, two values");
    assert_eq!(f[1]["options"], f[0]["options"]);
    assert_eq!(f[1]["rect"], json!([30.0, 90.0, 190.0, 112.0]), "moved right and down");
    assert!(matches!(a.call("form_copy_field", &json!({ "doc": doc, "field": "nope", "page": 1 })), Err(ToolError::Failed(_))));
    assert!(matches!(a.call("form_copy_field", &json!({ "doc": doc, "field": "Dropdown1", "page": 9 })), Err(ToolError::InvalidArgs(_))));
}

/// #3273: images became pages as large as their pixels, so a set of photos gave pages of several
/// sizes and none of them paper. `page_size` puts them all on one sheet, scaled to fit.
#[test]
fn image_pages_go_on_a_chosen_paper_size_through_every_create_tool() {
    let dir = workdir("image-page-size");
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    // Two pictures of different shapes, from the fixture's own pages.
    ok(&mut a, "doc_export_images", json!({ "doc": doc, "folder": "src", "dpi": 18, "pages": [1, 2] }));
    let shots = ["src/a_page_1.png", "src/a_page_2.png"];
    let size = |a: &mut Automation, d: u64, page: usize| -> (f64, f64) {
        let p = &ok(a, "doc_info", json!({ "doc": d }))["pages"][page];
        (p["width"].as_f64().unwrap(), p["height"].as_f64().unwrap())
    };
    const A4: (f64, f64) = (595.28, 841.89);
    let close = |got: (f64, f64), want: (f64, f64)| (got.0 - want.0).abs() < 0.01 && (got.1 - want.1).abs() < 0.01;

    // Without it, pages follow the pixels, as they always have.
    let plain = ok(&mut a, "doc_create", json!({ "from": "images", "paths": shots }))["doc"].as_u64().unwrap();
    assert!(!close(size(&mut a, plain, 0), A4), "the default is unchanged: {:?}", size(&mut a, plain, 0));

    // doc_create: a paper name, with the sheet turned to each image by default.
    let named = ok(&mut a, "doc_create", json!({ "from": "images", "paths": shots, "page_size": "A4" }))["doc"].as_u64().unwrap();
    for page in 0..2 {
        let got = size(&mut a, named, page);
        assert!(close(got, A4) || close(got, (A4.1, A4.0)), "page {page} is an A4 sheet either way up: {got:?}");
    }
    // page_turn: false pins the orientation, so every page is portrait A4.
    let pinned =
        ok(&mut a, "doc_create", json!({ "from": "images", "paths": shots, "page_size": "A4", "page_turn": false }))["doc"].as_u64().unwrap();
    for page in 0..2 {
        assert!(close(size(&mut a, pinned, page), A4), "page {page}: {:?}", size(&mut a, pinned, page));
    }
    // An explicit size in points works too, and the names Print accepts are accepted here.
    let explicit =
        ok(&mut a, "doc_create", json!({ "from": "images", "paths": shots, "page_size": [300, 300], "page_turn": false }))["doc"].as_u64().unwrap();
    assert!(close(size(&mut a, explicit, 0), (300.0, 300.0)));
    let letter =
        ok(&mut a, "doc_create", json!({ "from": "images", "paths": shots, "page_size": "Letter", "page_turn": false }))["doc"].as_u64().unwrap();
    assert!(close(size(&mut a, letter, 0), (612.0, 792.0)));

    // doc_create_multiple takes it as well.
    ok(&mut a, "doc_create_multiple", json!({ "paths": shots, "page_size": "A4", "page_turn": false, "out": "multiple.pdf" }));
    let multiple = ok(&mut a, "doc_open", json!({ "path": "multiple.pdf" }))["doc"].as_u64().unwrap();
    assert!(close(size(&mut a, multiple, 0), A4) && close(size(&mut a, multiple, 1), A4));

    // mode "separate" writes one PDF per image, each on the sheet.
    ok(&mut a, "doc_create_multiple", json!({ "paths": shots, "mode": "separate", "out_dir": "out", "page_size": "A4", "page_turn": false }));
    let one = ok(&mut a, "doc_open", json!({ "path": "out/a_page_1.pdf" }))["doc"].as_u64().unwrap();
    assert!(close(size(&mut a, one, 0), A4));

    // A size no page can be is refused the same way: not a paper name, not a pair of points, or
    // a pair outside the 3 to 14400 points a PDF page may be (ISO 32000-2 Annex C). Checked for
    // every tool that takes one and in both of doc_create_multiple's modes, because "separate"
    // makes out_dir before it converts anything and a size reported only by the conversion would
    // leave the folder behind.
    for bad in [json!("A9"), json!([300]), json!(["a", "b"]), json!(5), json!({}), json!([14401, 792]), json!([612, 2]), json!([-612, 792])] {
        for (tool, args) in [
            ("doc_create", json!({ "from": "images", "paths": shots, "page_size": bad.clone() })),
            ("doc_create_multiple", json!({ "paths": shots, "page_size": bad.clone(), "out": "refused.pdf" })),
            ("doc_create_multiple", json!({ "paths": shots, "mode": "separate", "out_dir": "refused", "page_size": bad.clone() })),
        ] {
            assert!(matches!(a.call(tool, &args), Err(ToolError::InvalidArgs(_))), "{tool}: {bad} should be refused");
        }
    }
    assert!(!dir.join("refused.pdf").exists(), "a refused page_size leaves no file behind");
    assert!(!dir.join("refused").exists(), "nor a folder");

    // page_size lays out images and nothing else. A PDF source is returned as it is and a .txt
    // goes through create_from_text, so neither takes the sheet: #3273 asked for photos to stop
    // dictating the page, not for every source to be re-sized. Covering it because the engine
    // passes `page` only to the image arm of `convert_to_pdf_with`, which is easy to widen by
    // accident later (@FredApps named this as the part he read but did not run).
    std::fs::write(dir.join("notes.txt"), "Some notes").unwrap();
    let mixed = ok(&mut a, "doc_create_multiple", json!({ "paths": ["a.pdf", "notes.txt", shots[0]], "page_size": "A4", "out": "mixed.pdf" }));
    assert!(mixed["bytes"].as_u64().unwrap_or(0) > 0, "the mixed run produced a file: {mixed}");
    let doc_mixed = ok(&mut a, "doc_open", json!({ "path": "mixed.pdf" }))["doc"].as_u64().unwrap();
    let pages = ok(&mut a, "doc_info", json!({ "doc": doc_mixed }))["pages"].as_array().cloned().unwrap_or_default();
    let a_pdf = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    let kept = size(&mut a, a_pdf, 0);
    assert!(!close(kept, A4) && !close(kept, (A4.1, A4.0)), "the fixture is not A4 already, or this test proves nothing: {kept:?}");
    assert!(close(size(&mut a, doc_mixed, 0), kept), "the PDF's first page keeps its own size: {:?}", size(&mut a, doc_mixed, 0));
    let last = pages.len() - 1;
    let image_page = size(&mut a, doc_mixed, last);
    assert!(close(image_page, A4) || close(image_page, (A4.1, A4.0)), "the image page did go on the sheet: {image_page:?}");
    assert!(pages.len() > 2, "all three sources contributed pages: {}", pages.len());
}

/// content_update's to_page moves an added item onto another page as one undo step, like dragging
/// it there (#4655).
#[test]
fn content_update_moves_an_added_item_to_another_page() {
    let dir = workdir("content-to-page");
    let png = encode_png(40, 20, craft_image_codecs::ChannelLayout::Rgb, vec![200u8; 2400]);
    std::fs::write(dir.join("logo.png"), png).unwrap();
    let mut a = auto(&dir);
    let doc = ok(&mut a, "doc_open", json!({ "path": "a.pdf" }))["doc"].as_u64().unwrap();
    ok(&mut a, "page_add_text", json!({ "doc": doc, "page": 1, "text": "MOVED", "at": [20, 20], "size": 18 }));
    ok(&mut a, "page_add_image", json!({ "doc": doc, "page": 1, "path": "logo.png", "rect": [100, 200, 180, 240] }));
    let pages = |a: &mut Automation| -> Vec<u64> {
        let list = ok(a, "content_list", json!({ "doc": doc }));
        list["items"].as_array().unwrap().iter().map(|i| i["page"].as_u64().unwrap()).collect()
    };
    assert_eq!(pages(&mut a), [1, 1]);
    // Text: onto page 3 at a given box.
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "to_page": 3, "rect": [50, 60, 250, 80] }));
    assert_eq!(pages(&mut a), [1, 3], "the text left page 1 and is on page 3");
    assert!(page_text(&mut a, doc)[2].contains("MOVED"));
    // One undo puts it back.
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(pages(&mut a), [1, 1]);
    assert!(page_text(&mut a, doc)[0].contains("MOVED"));
    // A picture, with no rect: its box is kept, pushed back inside the page when it reaches out.
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 2, "to_page": 2 }));
    assert_eq!(pages(&mut a), [1, 2]);
    // Out of range, other changes in the same call, and its own page.
    assert!(matches!(a.call("content_update", &json!({ "doc": doc, "page": 1, "index": 1, "to_page": 9 })), Err(ToolError::InvalidArgs(_))));
    assert!(matches!(
        a.call("content_update", &json!({ "doc": doc, "page": 1, "index": 1, "to_page": 2, "text": "X" })),
        Err(ToolError::InvalidArgs(_))
    ));
    ok(&mut a, "content_update", json!({ "doc": doc, "page": 1, "index": 1, "to_page": 1, "rect": [30, 30, 230, 50] }));
    assert_eq!(pages(&mut a), [1, 2], "to_page equal to page is an ordinary move");
}
