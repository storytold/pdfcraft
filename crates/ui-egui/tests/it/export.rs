//! Export a PDF ▸ Image and Text from the real shell (egui_kittest).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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

#[test]
fn simulated_scan_previews_and_exports_without_replacing_the_document() {
    let files = export_scan(false, false);
    let scan = files.file(Path::new("/out/scan.pdf")).expect("a new file is written");
    let doc = pdfcraft_render::PageRenderer::new(Arc::new(scan), Default::default());
    assert_eq!(doc.page_count(), 2);
}

#[test]
fn simulated_scan_preserves_a_destination_opened_during_rendering() {
    let files = export_scan(true, false);
    assert_eq!(files.file(Path::new("/out/scan.pdf")).as_deref(), Some(FIXTURE));
}

#[test]
fn simulated_scan_preserves_a_file_created_during_rendering() {
    let files = export_scan(false, true);
    assert_eq!(files.file(Path::new("/out/scan.pdf")).as_deref(), Some(FIXTURE));
}

fn export_scan(open_destination: bool, create_destination: bool) -> Arc<ScriptedFiles> {
    let mut files = ScriptedFiles::answering([Picked::Paths(vec!["/out/scan.pdf".into()])]);
    if open_destination {
        files = files.with_file("/out/scan.pdf", FIXTURE);
    }
    let files = Arc::new(files);
    let jobs = Arc::new(ManualJobs::new());
    let host = crate::support::host_with(jobs.clone(), files.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "doc.pdf", None, FIXTURE.to_vec()).unwrap();
        app
    });
    h.run_steps(4);
    let id = h.state().views[0].id;
    let before = h.state().session.get(id).unwrap().bytes.clone();
    assert!(h.execute("export.scan"));
    h.run_steps(3);
    h.get_by_label("Scan preview of the current page");
    h.get_by_role_and_label(egui::accesskit::Role::Slider, "Intensity");
    h.get_by_label("Export").click();
    h.run_steps(4);
    if create_destination {
        use craft::host::{Files, WriteIntent};
        files.write(Path::new("/out/scan.pdf"), FIXTURE, WriteIntent::SaveAs).unwrap();
    }
    if open_destination {
        h.state_mut().open_bytes(&egui::Context::default(), "scan.pdf", Some("/out/scan.pdf".into()), FIXTURE.to_vec()).unwrap();
    }
    jobs.run_all();
    h.run_steps(4);
    assert_eq!(h.state().session.get(id).unwrap().bytes, before);
    files
}

#[test]
fn export_dialogs_write_images_and_text() {
    let files = Arc::new(ScriptedFiles::answering((0..4).map(|_| Picked::Paths(vec!["/out".into()]))));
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
    // #2208: ten images on one page are numbered to the image count's two digits, not the page
    // count's one.
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "ten.pdf", None, one_page_with_images(10)).unwrap();
    h.run_steps(4);
    assert!(h.execute("export.all_images"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    h.get_by_label_contains("Exported 10 images");
    for k in ["01", "02", "09", "10"] {
        assert!(files.file(Path::new(&format!("/out/ten_Page_1_Image_{k}.png"))).is_some(), "Image_{k}");
    }
    assert!(files.file(Path::new("/out/ten_Page_1_Image_1.png")).is_none());
}

/// A one-page PDF drawing `n` distinct 1×1 gray images side by side, for exports whose names
/// pad the image number to the image count.
fn one_page_with_images(n: usize) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} 20] /Contents 4 0 R /Resources << /XObject << {} >> >> >>",
            20 * n,
            (0..n).map(|k| format!("/Im{k} {} 0 R", 5 + k)).collect::<String>()
        ),
    ];
    let content: String = (0..n).map(|k| format!("q 10 0 0 10 {} 5 cm /Im{k} Do Q ", 20 * k + 5)).collect();
    objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).bytes());
    }
    for k in 0..n {
        offsets.push(out.len());
        out.extend(
            format!(
                "{} 0 obj\n<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>\nstream\n",
                5 + k
            )
            .bytes(),
        );
        out.push((k * 20) as u8);
        out.extend(b"\nendstream\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).bytes());
    for o in &offsets {
        out.extend(format!("{o:010} 00000 n \n").bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).bytes());
    out
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pdfcraft-it-export-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test folder");
        Self(dir)
    }

    fn subdir(&self, name: &str) -> PathBuf {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir).expect("create test subfolder");
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn export_to_image_proposes_the_documents_folder_and_remembers_per_document_in_session() {
    let root = TempDir::new("propose-folder");
    let doc_a_dir = root.subdir("doc_a");
    let doc_a_moved_dir = root.subdir("doc_a_moved");
    let doc_b_dir = root.subdir("doc_b");
    let picked_dir = root.subdir("picked");
    let doc_a_path = doc_a_dir.join("a.pdf").to_string_lossy().into_owned();
    let doc_a_moved_path = doc_a_moved_dir.join("a_copy.pdf");
    let doc_a_moved_path_str = doc_a_moved_path.to_string_lossy().into_owned();
    let doc_b_path = doc_b_dir.join("b.pdf").to_string_lossy().into_owned();

    let files = Arc::new(ScriptedFiles::answering([
        Picked::Paths(vec![picked_dir.clone()]),
        Picked::Paths(vec![picked_dir.clone()]),
        Picked::Saved { path: doc_a_moved_path.clone(), file_type: None },
        Picked::Paths(vec![picked_dir.clone()]),
        Picked::Paths(vec![doc_b_dir.clone()]),
    ]));
    let jobs = Arc::new(ManualJobs::new());
    let host = crate::support::host_with(jobs.clone(), files.clone());
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "a.pdf", Some(doc_a_path), FIXTURE.to_vec()).unwrap();
        app
    });
    h.run_steps(4);

    // First export of doc A proposes doc A's folder; user picks `picked_dir`.
    assert!(h.execute("export.image"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert_eq!(files.requests()[0].directory, Some(doc_a_dir));

    // Second export of doc A in the same run proposes the folder picked for doc A.
    assert!(h.execute("export.image"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert_eq!(files.requests()[1].directory, Some(picked_dir.clone()));

    // Save As moves doc A to another folder; exporting again still proposes `picked_dir`.
    assert!(h.execute("file.save_as"));
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert!(files.file(&doc_a_moved_path).is_some(), "Save As wrote the moved file");
    assert_eq!(h.state().session.get(h.state().views[0].id).and_then(|d| d.path.as_deref()), Some(doc_a_moved_path_str.as_str()));
    assert!(h.execute("export.image"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert_eq!(files.requests()[3].directory, Some(picked_dir));

    // Opening doc B and exporting proposes doc B's folder, not doc A's session pick.
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "b.pdf", Some(doc_b_path), FIXTURE.to_vec()).unwrap();
    h.run_steps(4);
    assert!(h.execute("export.image"));
    h.run_steps(2);
    h.get_by_label("Export").click();
    h.run_steps(4);
    jobs.run_all();
    h.run_steps(4);
    assert_eq!(files.requests()[4].directory, Some(doc_b_dir));
}
