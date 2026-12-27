//! Snapshot area ▸ Save as PDF…: the marked area becomes a one-page PDF, with a message for each
//! way it can not.

use std::path::PathBuf;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-snap-pdf-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// One document `bytes`, opened as `path`, with Snapshot chosen and `files` answering the pickers.
fn harness(files: Arc<ScriptedFiles>, bytes: Vec<u8>, path: Option<String>) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(crate::support::host_with_files(files));
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "a.pdf", path, bytes).unwrap();
            app
        }
    });
    crate::support::settle(&mut h);
    h
}

/// Mark `area` of page 1 as the Snapshot tool does at the end of a drag.
fn mark(h: &mut Harness<'static, PdfCraftApp>, area: [f32; 4]) {
    assert!(h.execute("edit.snapshot"));
    h.run_steps(2);
    h.snapshot(0, 0, area).expect("a snapshot");
    h.state_mut().views[0].session.area_pick = Some((0, area));
    h.run_steps(2);
}

fn page_size(bytes: Vec<u8>) -> (usize, (f64, f64)) {
    let doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
    let pages = pdfcraft_model::pages(&doc);
    (pages.len(), pages.first().map(|p| p.display_size(&doc)).unwrap_or_default())
}

#[test]
fn the_bar_saves_the_marked_area_as_a_one_page_pdf_of_its_size() {
    let out = PathBuf::from("/areas/area.pdf");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out.clone()])]));
    let mut h = harness(files.clone(), crate::support::fixtures::pdf_pages(2), None);
    mark(&mut h, [10.0, 30.0, 160.0, 80.0]);
    h.get_by_label("Save as PDF…").click();
    assert!(crate::support::step_until(&mut h, |_| files.file(&out).is_some()), "the PDF is written");
    let (n, (w, hgt)) = page_size(files.file(&out).unwrap());
    assert_eq!(n, 1);
    assert!((w - 150.0).abs() < 1.0 && (hgt - 50.0).abs() < 1.0, "{w} x {hgt}");
    assert!(h.state().views[0].session.area_pick.is_some(), "the area stays marked");
}

#[test]
fn the_menu_command_saves_the_same_area() {
    let out = PathBuf::from("/areas/menu.pdf");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out.clone()])]));
    let mut h = harness(files.clone(), crate::support::fixtures::pdf_pages(1), None);
    mark(&mut h, [0.0, 0.0, 100.0, 40.0]);
    assert!(h.execute("edit.snapshot_area_pdf"));
    assert!(crate::support::step_until(&mut h, |_| files.file(&out).is_some()));
    assert_eq!(page_size(files.file(&out).unwrap()).0, 1);
}

#[test]
fn with_nothing_marked_the_command_says_so_and_asks_for_no_file() {
    let files = Arc::new(ScriptedFiles::new());
    let mut h = harness(files, crate::support::fixtures::pdf_pages(1), None);
    h.execute("edit.snapshot_area_pdf");
    h.run_steps(3);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.starts_with("Nothing is marked"), "{notice}");
}

#[test]
fn cancelling_the_save_writes_nothing_and_keeps_the_area() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Cancelled]));
    let mut h = harness(files, crate::support::fixtures::pdf_pages(1), None);
    mark(&mut h, [0.0, 0.0, 100.0, 40.0]);
    h.get_by_label("Save as PDF…").click();
    h.run_steps(4);
    assert!(h.state().views[0].session.area_pick.is_some());
    assert!(crate::support::shown_notice(&h).is_none_or(|n| !n.starts_with("Saved")));
}

#[test]
fn a_document_that_forbids_copying_is_refused_with_the_reason() {
    let locked = crate::editing::encrypted(crate::support::fixtures::pdf_pages(1), pdfcraft_cos::Algorithm::Aes256, "", "owner", -1 ^ 0b1_0000);
    let mut h = harness(Arc::new(ScriptedFiles::new()), locked, None);
    assert!(!h.execute("edit.snapshot_area_pdf"), "the command is not available");
    h.run_steps(3);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("don't allow copying"), "{notice}");
}

#[test]
fn saving_over_the_open_document_is_refused_and_leaves_it_alone() {
    let d = dir("over");
    let open = d.join("a.pdf");
    let original = crate::support::fixtures::pdf_pages(1);
    std::fs::write(&open, &original).unwrap();
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![open.clone()])]));
    let mut h = harness(files, original.clone(), Some(open.display().to_string()));
    mark(&mut h, [0.0, 0.0, 100.0, 40.0]);
    h.get_by_label("Save as PDF…").click();
    h.run_steps(6);
    assert_eq!(std::fs::read(&open).unwrap(), original, "the document is untouched");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.starts_with("Choose another file"), "{notice}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_document_renamed_while_the_picker_waits_is_still_not_overwritten() {
    let d = dir("renamed");
    let open = d.join("a.pdf");
    let original = crate::support::fixtures::pdf_pages(1);
    std::fs::write(&open, &original).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut h = harness(files.clone(), original, Some(open.display().to_string()));
    mark(&mut h, [0.0, 0.0, 100.0, 40.0]);
    h.get_by_label("Save as PDF…").click();
    h.run_steps(3);
    let id = h.state().views[0].id;
    let moved = h.state_mut().session.rename_file(id, "b.pdf").expect("the open document is renamed while the picker is open");
    assert!(files.answer(Picked::Paths(vec![PathBuf::from(&moved)])).is_some(), "the picker was waiting");
    h.run_steps(6);
    assert!(files.written().is_empty(), "nothing is written over the document now at {moved}");
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.starts_with("Choose another file"), "{notice}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_comment_that_could_not_be_drawn_in_is_named_in_the_message() {
    let out = PathBuf::from("/areas/c.pdf");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![out.clone()])]));
    let bytes = pdfcraft_testkit::Pdf::new()
        .obj("<< /Type /Catalog /Pages 2 0 R >>")
        .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>")
        .obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << >> /Annots [5 0 R] >>")
        .stream("", " ")
        .obj("<< /Type /Annot /Subtype /FreeText /Rect [30 30 150 60] /DA (0 g /Helv 12 Tf) /Contents <FEFF6B228FCE> /F 4 >>")
        .build();
    let mut h = harness(files.clone(), bytes, None);
    mark(&mut h, [10.0, 100.0, 200.0, 190.0]);
    h.get_by_label("Save as PDF…").click();
    assert!(crate::support::step_until(&mut h, |_| files.file(&out).is_some()));
    h.run_steps(3);
    let notice = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(notice.contains("not in the new page") && notice.contains("U+6B22"), "{notice}");
}

#[test]
fn in_the_browser_the_area_goes_through_the_save_service_not_the_save_picker() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Downloaded("a area.pdf".into())]).in_browser());
    let mut h = harness(files.clone(), crate::support::fixtures::pdf_pages(1), None);
    mark(&mut h, [0.0, 0.0, 100.0, 40.0]);
    h.get_by_label("Save as PDF…").click();
    let said = crate::support::step_until(&mut h, |h| crate::support::shown_notice(h).is_some_and(|n| n.starts_with("Downloaded a area.pdf")));
    assert!(said, "{:?}", crate::support::shown_notice(&h));
    assert!(files.requests().iter().all(|r| r.file_name.as_deref() == Some("a area.pdf")), "one save, named for the document");
    assert!(files.requests().iter().all(|r| r.save_as), "the host is asked for a new file, not an ordinary save");
}
