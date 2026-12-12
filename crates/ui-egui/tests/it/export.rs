//! Export a PDF ▸ Image and Text from the real shell (egui_kittest).

use std::path::Path;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{ManualJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 100] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

fn export_harness(files: ScriptedFiles) -> (Harness<'static, pdfcraft_ui_egui::PdfCraftApp>, Arc<ManualJobs>, Arc<ScriptedFiles>) {
    let files = Arc::new(files);
    let jobs = Arc::new(ManualJobs::new());
    let host = crate::support::host_with(jobs.clone(), files.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::support::test_app(host);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
            app
        }
    });
    h.run_steps(4);
    (h, jobs, files)
}

#[test]
fn export_dialogs_write_images_and_text() {
    let (mut h, jobs, files) = export_harness(ScriptedFiles::answering((0..3).map(|_| Picked::Paths(vec!["/out".into()]))));
    assert!(h.execute("export.image"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Export to Image");
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    let first = files.file(Path::new("/out/doc_page_1.png")).expect("page 1 written");
    let second = files.file(Path::new("/out/doc_page_2.png")).expect("page 2 written");
    assert_ne!(first, second, "one file per page");
    h.get_by_label_contains("Exported 2 images");
    assert!(h.execute("export.text"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert!(files.file(Path::new("/out/doc.txt")).is_some());
    // Export all images: this document has none, and says so.
    assert!(h.execute("export.all_images"));
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Export All Images");
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    h.get_by_label_contains("Exported 0 images");
}

#[test]
fn single_image_save_as_uses_the_chosen_path_and_cancel_writes_nothing() {
    use craft::host::PickKind;
    let chosen = Path::new("/out/Assembly diagram.jpg");
    let (mut h, jobs, files) = export_harness(ScriptedFiles::answering([Picked::Cancelled, Picked::Paths(vec![chosen.into()])]));
    h.state_mut().export_draft.range = craft::pages::PageRange { scope: craft::pages::PageScope::Range, from: 2, to: Some(2), ..Default::default() };
    h.state_mut().export_draft.format = pdfcraft_engine::export::ImageFormat::Jpeg { quality: 85 };
    for cancel in [true, false] {
        assert!(h.execute("export.image"));
        h.run_steps(2);
        h.get_by_label("Export").click();
        h.run_steps(4);
        jobs.run_all();
        h.run_steps(4);
        let asked = files.requests();
        let request = asked.last().unwrap();
        assert_eq!(request.kind, PickKind::Save);
        assert_eq!(request.file_name.as_deref(), Some("doc_page_2.jpg"));
        if cancel {
            assert!(files.written().is_empty());
        } else {
            assert_eq!(files.written(), [chosen.to_path_buf()]);
            assert!(files.file(chosen).unwrap().starts_with(&[0xff, 0xd8]));
        }
    }
}

#[test]
fn single_image_browser_export_uses_the_edited_download_name() {
    use craft::ui::dialog::dialog_id;
    let (mut h, jobs, files) = export_harness(ScriptedFiles::new().in_browser());
    h.state_mut().export_draft.range.scope = craft::pages::PageScope::Current;
    assert!(h.execute("export.image"));
    h.run_steps(2);
    let ctx = h.ctx.clone();
    let id = dialog_id("export.image");
    h.state_mut().dialogs.set_json_field(&ctx, id, "filename", serde_json::json!("folder/plan")).unwrap();
    h.run_steps(2);
    h.get_by_label("Enter a file name without folder separators or reserved characters.");
    h.state_mut().dialogs.set_json_field(&ctx, id, "filename", serde_json::json!("Site plan")).unwrap();
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert!(files.requests().is_empty());
    assert!(files.file(Path::new("Site plan.png")).unwrap().starts_with(b"\x89PNG"));
}
