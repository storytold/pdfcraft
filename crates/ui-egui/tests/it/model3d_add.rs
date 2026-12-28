//! Add 3D model: pick a U3D or PRC file, drag the box on the page, then name it and choose its poster and
//! start condition in one window. One edit, so one Undo; refusals stay in the window and add nothing.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{FieldValue, HostedParamDialog};
use egui::{Pos2, pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{PdfCraftApp, QuickTool};

use crate::support;
use crate::support::AppHarness as _;

const PAGE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

/// A two-page poster PDF.
const POSTER_PDF: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 80 40] >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 40 80] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

struct Files {
    dir: PathBuf,
}

impl Files {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pdfcraft-model3d-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files = Self { dir };
        files.write("part.prc", &[b"PRC".as_slice(), &[7; 64]].concat());
        files.write("shape.u3d", &[b"U3D\0".as_slice(), &[7; 64]].concat());
        files.write("notes.u3d", b"just some words, no model in here");
        files.write("poster.png", &png());
        files.write("poster.pdf", POSTER_PDF);
        files.write("broken.png", b"not a picture at all");
        files
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.dir.join(name), bytes).unwrap();
    }

    fn at(&self, name: &str) -> Picked {
        Picked::Contents(vec![(name.to_string(), std::fs::read(self.dir.join(name)).unwrap_or_default())])
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A 4 × 2 grey PNG.
fn png() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        let mut crc = 0xFFFF_FFFFu32;
        for byte in &body {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        out.extend_from_slice(&body);
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    let mut raw = Vec::new();
    for _ in 0..2 {
        raw.push(0);
        raw.extend_from_slice(&[0x40, 0x80, 0xC0, 0xFF]);
    }
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    zlib.write_all(&raw).unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &[0, 0, 0, 4, 0, 0, 0, 2, 8, 0, 0, 0, 0]);
    chunk(&mut out, b"IDAT", &zlib.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

fn harness(pdf: Vec<u8>) -> (Harness<'static, PdfCraftApp>, Arc<ScriptedFiles>) {
    let files = Arc::new(ScriptedFiles::held());
    let pick = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::app_with_files(pick);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "page.pdf", None, pdf).expect("opens");
        app.set_option(&egui::Context::default(), "left", "closed").unwrap();
        app
    });
    h.run_steps(6);
    (h, files)
}

fn at(h: &Harness<'static, PdfCraftApp>, x: f32, y: f32) -> Pos2 {
    let r = h.state().views[0].page_screen_rect(0).expect("page 1 on screen");
    pos2(r.left() + x / 300.0 * r.width(), r.top() + (200.0 - y) / 200.0 * r.height())
}

fn drag(h: &mut Harness<'static, PdfCraftApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run_steps(1);
    h.drag_at(from);
    h.run_steps(1);
    for k in 1..=4 {
        h.hover_at(from + (to - from) * (k as f32 / 4.0));
        h.run_steps(1);
    }
    h.drop_at(to);
    h.run_steps(3);
}

/// Runs the command, answers the file pick, and draws the default box: the window is then open.
fn open_window(h: &mut Harness<'static, PdfCraftApp>, files: &ScriptedFiles, picked: Picked) {
    assert!(h.execute("edit.model3d"));
    h.run_steps(2);
    assert!(files.answer(picked).is_some(), "the model picker was open");
    h.run_steps(3);
    assert_eq!(h.state().quick_tool, QuickTool::Model3d, "the box tool follows the pick");
    let (a, b) = (at(h, 40.0, 150.0), at(h, 220.0, 40.0));
    drag(h, a, b);
}

fn window_open(h: &Harness<'static, PdfCraftApp>) -> bool {
    h.state().dialogs.get_by_id::<HostedParamDialog>(dialog_id("model3d.add")).is_some()
}

fn set(h: &mut Harness<'static, PdfCraftApp>, key: &str, value: impl Into<FieldValue>) {
    h.state_mut().dialogs.get_mut_by_id::<HostedParamDialog>(dialog_id("model3d.add")).expect("the window is open").set_field(key, value.into());
    h.run_steps(2);
}

fn ok(h: &mut Harness<'static, PdfCraftApp>) {
    h.get_all_by_label("OK").last().expect("an OK button").click();
    h.run_steps(4);
    support::settle(h);
}

/// Runs `f` on every annotation of page 1 in the document as it would be saved.
fn each_annotation<R>(h: &Harness<'static, PdfCraftApp>, mut f: impl FnMut(&pdfcraft_cos::Document, &pdfcraft_cos::Dict) -> R) -> Vec<R> {
    let doc = pdfcraft_cos::Document::open(saved(h)).expect("the saved bytes open");
    let page = pdfcraft_model::pages(&doc).into_iter().next().expect("one page");
    let Some(annots) = page.dict.get(b"Annots") else { return Vec::new() };
    let annots = doc.resolve(annots);
    let list = annots.as_array().cloned().unwrap_or_default();
    list.iter().filter_map(|a| doc.resolve(a).as_dict().map(|d| f(&doc, d))).collect()
}

fn annotations(h: &Harness<'static, PdfCraftApp>) -> Vec<(String, Option<String>)> {
    each_annotation(h, |doc, d| {
        let subtype = d.name(b"Subtype").map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        let contents = d.get(b"Contents").and_then(|c| doc.resolve(c).as_string().map(|s| s.to_text()));
        (subtype, contents)
    })
}

/// The `/A` of the model's activation dictionary.
fn activation(h: &Harness<'static, PdfCraftApp>) -> Vec<String> {
    each_annotation(h, |doc, d| {
        let act = d.get(b"3DA").map(|a| doc.resolve(a));
        act.and_then(|a| a.as_dict().and_then(|a| a.name(b"A").map(|n| String::from_utf8_lossy(n).into_owned()))).unwrap_or_default()
    })
}

/// Whether the model's poster draws a picture (as opposed to the labelled frame).
fn poster_draws_picture(h: &Harness<'static, PdfCraftApp>) -> bool {
    each_annotation(h, |doc, d| {
        let ap = doc.resolve(d.get(b"AP")?);
        let normal = doc.get(ap.as_dict()?.reference(b"N")?);
        let pdfcraft_cos::Object::Stream(stream) = normal.as_ref() else { return None };
        let resources = doc.resolve(stream.dict.get(b"Resources")?);
        let xobjects = doc.resolve(resources.as_dict()?.get(b"XObject")?);
        Some(xobjects.as_dict()?.get(b"Pic").is_some())
    })
    .into_iter()
    .any(|drawn| drawn == Some(true))
}

/// Clicks the window's Choose… button (the accessibility tree names it after its row, Poster file).
fn choose(h: &mut Harness<'static, PdfCraftApp>) {
    h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Poster file").last().expect("the Choose… button").click();
}

fn saved(h: &Harness<'static, PdfCraftApp>) -> Arc<Vec<u8>> {
    let state = h.state();
    state.session.save_bytes(state.views[0].id).expect("saves")
}

#[test]
fn a_picked_model_and_a_drawn_box_add_one_model_that_one_undo_removes() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    open_window(&mut h, &picks, files.at("part.prc"));
    assert!(window_open(&h), "the box opens the window");
    assert!(annotations(&h).is_empty(), "nothing is added before OK");
    ok(&mut h);
    assert_eq!(annotations(&h), [("3D".to_string(), Some("part".to_string()))], "named from the file by default");
    assert!(!window_open(&h), "the window closes once the model is added");
    assert!(h.execute("edit.undo"));
    h.run_steps(3);
    assert!(annotations(&h).is_empty(), "one Undo takes the whole model back");
    assert!(h.execute("edit.redo"));
    h.run_steps(3);
    assert_eq!(annotations(&h).len(), 1);
}

#[test]
fn the_name_typed_in_the_window_is_the_models_description() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    open_window(&mut h, &picks, files.at("shape.u3d"));
    set(&mut h, "name", FieldValue::Text("Bracket, rev B".into()));
    ok(&mut h);
    assert_eq!(annotations(&h), [("3D".to_string(), Some("Bracket, rev B".to_string()))]);
}

#[test]
fn each_start_condition_is_written_to_the_model() {
    for (choice, name) in [("click", "XA"), ("page_open", "PO"), ("page_visible", "PV")] {
        let (mut h, picks) = harness(PAGE.to_vec());
        let files = Files::new();
        open_window(&mut h, &picks, files.at("part.prc"));
        set(&mut h, "start", FieldValue::Text(choice.into()));
        ok(&mut h);
        assert_eq!(activation(&h), [name], "{choice}: the 3D activation");
    }
}

#[test]
fn each_poster_kind_is_used() {
    // (poster kind, file chosen, page, whether the poster draws a picture)
    for (kind, file, page, picture) in [("frame", None, 1, false), ("image", Some("poster.png"), 1, true), ("page", Some("poster.pdf"), 2, true)] {
        let (mut h, picks) = harness(PAGE.to_vec());
        let files = Files::new();
        open_window(&mut h, &picks, files.at("part.prc"));
        set(&mut h, "poster", FieldValue::Text(kind.into()));
        if let Some(file) = file {
            choose(&mut h);
            h.run_steps(3);
            assert!(picks.answer(files.at(file)).is_some(), "{kind}: the poster picker opened");
            h.run_steps(3);
            set(&mut h, "poster_page", FieldValue::Int(page));
        }
        ok(&mut h);
        assert_eq!(annotations(&h).len(), 1, "{kind}: the model was added");
        assert_eq!(poster_draws_picture(&h), picture, "{kind}: the poster {}", if picture { "draws the picture" } else { "is a labelled frame" });
    }
}

#[test]
fn a_file_that_is_not_a_model_is_refused_before_a_box_is_drawn() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    assert!(h.execute("edit.model3d"));
    h.run_steps(2);
    assert!(picks.answer(files.at("notes.u3d")).is_some());
    h.run_steps(3);
    assert_ne!(h.state().quick_tool, QuickTool::Model3d, "no box is asked for");
    let notice = support::shown_notice(&h).expect("the user is told");
    assert!(notice.contains("notes.u3d") && notice.contains("not a U3D or PRC"), "{notice}");
    assert!(!window_open(&h));
    assert!(annotations(&h).is_empty());
}

#[test]
fn a_poster_that_cannot_be_read_keeps_the_window_open_and_adds_nothing() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    open_window(&mut h, &picks, files.at("part.prc"));
    for (kind, file, why) in [("image", "broken.png", "not an image"), ("image", "poster.pdf", "is a PDF"), ("page", "poster.png", "not a PDF")] {
        set(&mut h, "poster", FieldValue::Text(kind.into()));
        choose(&mut h);
        h.run_steps(3);
        assert!(picks.answer(files.at(file)).is_some());
        h.run_steps(3);
        ok(&mut h);
        assert!(window_open(&h), "{file} as {kind}: the window stays open");
        assert!(h.query_by_label_contains(why).is_some(), "{file} as {kind}: the window says why ({why})");
        assert!(annotations(&h).is_empty(), "{file} as {kind}: nothing was added");
    }
}

#[test]
fn a_poster_page_that_does_not_exist_is_refused_in_the_window() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    open_window(&mut h, &picks, files.at("part.prc"));
    set(&mut h, "poster", FieldValue::Text("page".into()));
    choose(&mut h);
    h.run_steps(3);
    assert!(picks.answer(files.at("poster.pdf")).is_some());
    h.run_steps(3);
    set(&mut h, "poster_page", FieldValue::Int(3));
    ok(&mut h);
    assert!(window_open(&h));
    assert!(h.query_by_label_contains("has 2 pages").is_some(), "the window names the page count");
    assert!(annotations(&h).is_empty());
    // The same window then takes a page that exists.
    set(&mut h, "poster_page", FieldValue::Int(2));
    ok(&mut h);
    assert_eq!(annotations(&h).len(), 1);
}

/// [`PAGE`] opened without its owner password, allowing only what `permissions` (the `/P` bits) allow.
fn restricted(permissions: i32) -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(PAGE.to_vec())).expect("fixture parses");
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions,
        encrypt_metadata: true,
        seed: [5; 32],
    })
    .expect("encrypts");
    pdfcraft_cos::write_full(&doc, &Default::default()).expect("writes")
}

#[test]
fn a_document_that_allows_comments_but_not_changes_takes_a_model() {
    let (mut h, picks) = harness(restricted(0b10_0100));
    let files = Files::new();
    open_window(&mut h, &picks, files.at("part.prc"));
    ok(&mut h);
    assert!(!window_open(&h), "the model was taken");
    assert_eq!(annotations(&h), [("3D".to_string(), Some("part".to_string()))]);
}

#[test]
fn a_box_drawn_on_the_old_file_of_a_comparison_adds_nothing() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    h.state_mut().open_bytes(&egui::Context::default(), "new.pdf", None, PAGE.to_vec()).expect("opens");
    h.run_steps(3);
    assert!(h.execute("doc.compare"));
    h.run_steps(2);
    h.get_by_label("Compare").click();
    h.run_steps(4);
    support::settle(&mut h);
    h.run_steps(20);
    let compared = h.state().compare.as_ref().expect("compared");
    assert!(compared.side_by_side, "both files are on screen");
    assert_eq!(compared.old, h.state().views[0].id, "the first view is the old file");
    // A click makes the old file's half the active one, as a user going there does.
    let corner = at(&h, 280.0, 20.0);
    drag(&mut h, corner, corner);
    open_window(&mut h, &picks, files.at("part.prc"));
    assert!(!window_open(&h), "a box on the old file is not a box on the new one");
    let notices = support::shown_notices(&h);
    assert!(notices.iter().any(|n| n.contains("another document")), "the user is told why: {notices:?}");
    assert_eq!(h.state().quick_tool, QuickTool::Select);
}

#[test]
fn hiding_comments_while_the_box_is_drawn_does_not_lose_the_model() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    assert!(h.execute("edit.model3d"));
    h.run_steps(2);
    assert!(picks.answer(files.at("part.prc")).is_some());
    h.run_steps(3);
    let id = h.state().views[0].id;
    assert!(h.state_mut().session.set_hide_comments(id, true));
    h.run_steps(3);
    let (a, b) = (at(&h, 40.0, 150.0), at(&h, 220.0, 40.0));
    drag(&mut h, a, b);
    assert!(window_open(&h), "the pages did not change, so the model is still good");
}

#[test]
fn a_box_too_small_for_a_model_keeps_the_box_tool_for_another() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    assert!(h.execute("edit.model3d"));
    h.run_steps(2);
    assert!(picks.answer(files.at("part.prc")).is_some());
    h.run_steps(3);
    h.set_option("zoom", "3200").unwrap();
    h.run_steps(4);
    let middle = h.state().views[0].viewport_rect().center();
    drag(&mut h, middle, middle + egui::vec2(20.0, 20.0));
    assert!(!window_open(&h), "less than a point wide");
    assert_eq!(h.state().quick_tool, QuickTool::Model3d, "the tool stays for another box");
    assert!(support::shown_notices(&h).iter().any(|n| n.contains("too small")), "the user is told why");
    drag(&mut h, middle, middle + egui::vec2(120.0, 120.0));
    assert!(window_open(&h), "the model was kept");
}

#[test]
fn a_model_whose_box_was_given_up_is_not_added_by_a_later_box() {
    for other_document in [false, true] {
        let (mut h, picks) = harness(PAGE.to_vec());
        let files = Files::new();
        assert!(h.execute("edit.model3d"));
        h.run_steps(2);
        assert!(picks.answer(files.at("part.prc")).is_some());
        h.run_steps(3);
        assert_eq!(h.state().quick_tool, QuickTool::Model3d);
        if other_document {
            h.state_mut().open_bytes(&egui::Context::default(), "other.pdf", None, PAGE.to_vec()).expect("opens");
            h.run_steps(3);
            h.state_mut().active = Some(0);
        } else {
            h.key_press(egui::Key::Escape);
        }
        h.run_steps(3);
        assert_eq!(h.state().quick_tool, QuickTool::Select, "other document: {other_document}");
        let told = support::shown_notices(&h).iter().any(|n| n.contains("Another document is open now"));
        assert_eq!(told, other_document, "only the switch to another document is explained");
        h.state_mut().quick_tool = QuickTool::Model3d;
        h.run_steps(2);
        let (a, b) = (at(&h, 40.0, 150.0), at(&h, 220.0, 40.0));
        drag(&mut h, a, b);
        assert!(!window_open(&h), "other document: {other_document}: the model given up stays given up");
    }
}

#[test]
fn a_document_that_forbids_comments_takes_no_model() {
    let (mut h, picks) = harness(restricted(0b1100));
    assert!(!h.execute("edit.model3d"));
    h.run_steps(3);
    assert!(picks.answer(Picked::Paths(Vec::new())).is_none(), "no picker opened for a document that takes no model");
    assert!(support::shown_notice(&h).is_some_and(|n| n.contains("security settings")), "the user is told why");
    assert!(annotations(&h).is_empty());
}

#[test]
fn cancelling_the_window_adds_nothing_and_a_new_command_starts_over() {
    let (mut h, picks) = harness(PAGE.to_vec());
    let files = Files::new();
    open_window(&mut h, &picks, files.at("part.prc"));
    h.get_all_by_label("Cancel").last().expect("a Cancel button").click();
    h.run_steps(3);
    assert!(!window_open(&h));
    assert!(annotations(&h).is_empty());
    open_window(&mut h, &picks, files.at("shape.u3d"));
    ok(&mut h);
    assert_eq!(annotations(&h), [("3D".to_string(), Some("shape".to_string()))]);
}
