//! Export a PDF ▸ Image and Text from the real shell (egui_kittest).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::support::AppHarness as _;
use craft::host::{FileError, Files, ManualJobs, PickId, PickKind, PickRequest, Picked, ScriptedFiles, WriteIntent};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::PdfCraftApp;

const FIXTURE: &[u8] = b"%PDF-1.7
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 100] >> endobj
3 0 obj << /Type /Page /Parent 2 0 R >> endobj
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] >> endobj
trailer << /Root 1 0 R >>
%%EOF";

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

const FORM_DATA: &str =
    r#"<?xml version="1.0"?><xfdf xmlns="http://ns.adobe.com/xfdf/"><fields><field name="route"><value>North</value></field></fields></xfdf>"#;

/// File service for export trials. In browser mode, only save can deliver bytes.
struct ExportFiles {
    picks: ScriptedFiles,
    downloads: Mutex<Vec<(String, Vec<u8>)>>,
    hold_saves: bool,
}

impl Default for ExportFiles {
    fn default() -> Self {
        Self { picks: ScriptedFiles::held().in_browser(), downloads: Mutex::default(), hold_saves: false }
    }
}

impl Files for ExportFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        if !self.browser_saves() {
            return self.picks.pick(request);
        }
        let answer = if request.kind == PickKind::Save {
            Picked::Unavailable("the browser saves through Files::save".into())
        } else {
            Picked::Contents(vec![("route.xfdf".into(), FORM_DATA.as_bytes().to_vec())])
        };
        let id = self.picks.pick(request);
        assert!(self.picks.answer_to(id, answer));
        id
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        self.picks.take_answer(id)
    }

    fn forget(&self, id: PickId) {
        self.picks.forget(id);
    }

    fn pick_pending(&self) -> bool {
        self.picks.pick_pending()
    }

    fn read(&self, _: &Path) -> Result<Vec<u8>, FileError> {
        Err(FileError::Unsupported)
    }

    fn write(&self, path: &Path, bytes: &[u8], intent: WriteIntent) -> Result<bool, FileError> {
        if self.browser_saves() { Err(FileError::Unsupported) } else { self.picks.write(path, bytes, intent) }
    }

    fn last_folder(&self, _: &str) -> Option<PathBuf> {
        None
    }

    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        let name = request.file_name.clone().expect("export has a file name");
        self.downloads.lock().unwrap().push((name.clone(), bytes));
        let id = self.picks.pick(request);
        if !self.hold_saves {
            assert!(self.picks.answer_to(id, Picked::Downloaded(name)));
        }
        id
    }

    fn can_pick(&self) -> bool {
        self.picks.can_pick()
    }

    fn browser_saves(&self) -> bool {
        self.picks.browser_saves()
    }
}

fn output_harness(
    files: Arc<ExportFiles>,
    jobs: Arc<ManualJobs>,
    setup: impl FnOnce(&mut PdfCraftApp, &egui::Context) + 'static,
) -> Harness<'static, PdfCraftApp> {
    let host = crate::support::host_with(jobs, files);
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(host);
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        setup(&mut app, &cc.egui_ctx);
        app
    });
    h.run_steps(4);
    h
}

fn open_fixture(app: &mut PdfCraftApp, ctx: &egui::Context) {
    app.open_bytes(ctx, "doc.pdf", None, FIXTURE.to_vec()).unwrap();
}

fn downloaded(h: &Harness<'static, PdfCraftApp>, files: &ExportFiles, name: &str) -> Vec<u8> {
    let mut downloads = files.downloads.lock().unwrap();
    let notice = crate::support::shown_notice(h);
    assert_eq!(downloads.len(), 1, "{name} should reach Files::save; notice={notice:?}");
    let notice = notice.expect("the save result is announced");
    assert!(notice.contains(name) && !notice.contains("Couldn't"), "{notice}");
    let (actual_name, bytes) = downloads.pop().unwrap();
    assert_eq!(actual_name, name);
    bytes
}

fn browser_export(label: &'static str, name: &str) -> Vec<u8> {
    let files = Arc::new(ExportFiles::default());
    let mut h = output_harness(files.clone(), Arc::new(ManualJobs::new()), move |app, ctx| {
        open_fixture(app, ctx);
        if label == "Export all to data file" {
            app.set_option(ctx, "panel", "comments").unwrap();
            use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
            let shape = Shape::Note { at: [100.0, 60.0], icon: NoteIcon::Comment };
            assert!(app.apply_edit(
                ctx,
                Edit::AddAnnotation(NewAnnotation {
                    page: 0,
                    style: Style::default_for(&shape),
                    shape,
                    contents: "Meet by the east gate".into(),
                    author: "Tester".into(),
                }),
            ));
        }
    });
    match label {
        "Export all to data file" => {
            h.get_by_label("More options").click();
            h.run_steps(2);
            h.get_by_label_contains(label).click();
        }
        "Merge data files into spreadsheet" => {
            // The registered command opens both pickers; the port's Forms panel has no row for it.
            assert!(h.execute("form.merge_data"));
        }
        _ => {
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
            h.run_steps(3);
            assert!(h.state().palette_open, "the Find tools and commands palette is open");
            crate::support::input::one_frame(&mut h, [egui::Event::Text(label.into())]);
            h.run_steps(2);
            h.get_by(|node| node.role() == egui::accesskit::Role::ListBoxOption && node.label().is_some_and(|name| name.starts_with(label))).click();
        }
    }
    h.run_steps(6);

    downloaded(&h, &files, name)
}

#[test]
fn office_export_downloads_through_the_browser_save_service() {
    let bytes = browser_export("Export to HTML", "doc.html");
    let html = std::str::from_utf8(&bytes).unwrap();
    assert!(html.contains("<html"), "the download contains HTML");
}

#[test]
fn merged_form_csv_downloads_through_the_browser_save_service() {
    assert_eq!(browser_export("Merge data files into spreadsheet", "report.csv"), b"route\nNorth\n");
}

#[test]
fn comment_xfdf_downloads_through_the_browser_save_service() {
    let bytes = browser_export("Export all to data file", "doc.xfdf");
    let xfdf = std::str::from_utf8(&bytes).unwrap();
    assert!(xfdf.contains("<xfdf") && xfdf.contains("Meet by the east gate"), "the download contains the exported note");
}

fn reduce_in_browser(files: Arc<ExportFiles>, name: &'static str, input: Vec<u8>) -> Harness<'static, PdfCraftApp> {
    let jobs = Arc::new(ManualJobs::new());
    let mut h = output_harness(files.clone(), jobs.clone(), move |app, ctx| {
        app.session = std::mem::take(&mut app.session).with_clock(|| 1_700_000_000);
        app.open_bytes(ctx, name, None, input).unwrap();
    });
    jobs.run_all();
    h.run_steps(2);
    assert!(h.execute("optimize.reduce"));
    assert!(files.downloads.lock().unwrap().is_empty(), "no save before the worker has produced bytes");
    for _ in 0..5 {
        jobs.run_all();
        h.step();
    }
    assert!(h.state().optimize_run.is_none());
    h
}

#[test]
fn a_reduced_pdf_downloads_through_the_browser_save_service() {
    let files = Arc::new(ExportFiles::default());
    let h = reduce_in_browser(files.clone(), "photo.png", super::create::reducible_photo());
    let bytes = downloaded(&h, &files, "photo (reduced).pdf");
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.len() < h.state().session.docs()[0].bytes.len());
    let notice = crate::support::shown_notice(&h).expect("Reduce announces the save");
    assert!(notice.contains("smaller") && notice.contains("photo (reduced).pdf"), "{notice}");
}

#[test]
fn a_reduced_pdf_retries_the_same_bytes_after_a_browser_save_fails() {
    let files = Arc::new(ExportFiles { hold_saves: true, ..Default::default() });
    let mut h = reduce_in_browser(files.clone(), "photo.png", super::create::reducible_photo());
    let name = "photo (reduced).pdf";
    let error = "the file could not be closed";
    assert!(files.picks.answer(Picked::Failed(error.into())).is_some());
    h.run_steps(3);
    let notice = crate::support::shown_notice(&h).expect("Reduce announces the failed save");
    assert!(notice.contains(name) && notice.contains(error), "{notice}");
    {
        let saves = files.downloads.lock().unwrap();
        assert_eq!(saves.len(), 2, "a failed save retries the existing copy");
        assert_eq!(saves[0].0, name);
        assert_eq!(saves[1].0, name);
        assert!(saves[0].1.starts_with(b"%PDF-"));
        assert!(saves[0].1 == saves[1].1, "retry sends the same PDF bytes");
    }
    assert!(files.picks.answer(Picked::Downloaded(name.into())).is_some());
    h.run_steps(3);
    let notice = crate::support::shown_notice(&h).expect("Reduce announces the successful save");
    assert!(notice.contains(name) && notice.contains("smaller"), "{notice}");
}

#[test]
fn an_optimized_pdf_download_announces_what_was_optimized() {
    let files = Arc::new(ExportFiles::default());
    let jobs = Arc::new(ManualJobs::new());
    let mut h = output_harness(files.clone(), jobs.clone(), |app, ctx| {
        app.open_bytes(ctx, "photo.png", None, super::create::reducible_photo()).unwrap();
    });
    assert!(h.execute("optimize.advanced"));
    h.run_steps(2);
    h.get_by_label("OK").click();
    for _ in 0..5 {
        jobs.run_all();
        h.step();
    }
    let name = "photo (optimized).pdf";
    assert!(downloaded(&h, &files, name).starts_with(b"%PDF-"));
    let notice = crate::support::shown_notice(&h).expect("Optimize announces the save");
    assert!(notice.contains("image optimized") && notice.contains(name), "{notice}");
}

#[test]
fn a_pdf_already_too_small_to_reduce_saves_no_browser_copy() {
    let files = Arc::new(ExportFiles::default());
    let h = reduce_in_browser(files.clone(), "notes.txt", "lorem ipsum ".repeat(500).into_bytes());
    assert!(files.downloads.lock().unwrap().is_empty(), "the small-file result produced no save");
    h.get_by_label_contains("No copy was saved");
}

#[test]
fn snapshot_png_downloads_through_the_browser_save_service() {
    let files = Arc::new(ExportFiles::default());
    let jobs = Arc::new(ManualJobs::new());
    let mut h = output_harness(files.clone(), jobs.clone(), open_fixture);
    jobs.run_all();
    h.run_steps(2);
    let r = h.state().views[0].page_screen_rect(0).unwrap();
    let a = r.min + r.size() * 0.2;
    let b = r.center();
    assert!(h.execute("edit.snapshot"));
    h.hover_at(a);
    h.step();
    h.drag_at(a);
    h.step();
    h.hover_at(b);
    h.step();
    h.drop_at(b);
    h.run_steps(3);
    h.get_by_label("Save as image…").click();
    h.run_steps(4);
    assert!(downloaded(&h, &files, "doc area.png").starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[test]
fn measurement_csv_downloads_through_the_browser_save_service() {
    let files = Arc::new(ExportFiles::default());
    let mut h = output_harness(files.clone(), Arc::new(ManualJobs::new()), |app, ctx| {
        use pdfcraft_engine::measure::{Kind, NewMeasurement, Scale};
        open_fixture(app, ctx);
        assert!(app.apply_edit(
            ctx,
            pdfcraft_engine::Edit::AddMeasurement(NewMeasurement {
                page: 0,
                kind: Kind::Distance,
                points: vec![[10.0, 20.0], [40.0, 60.0]],
                scale: Scale::new(0.1, "m", 2).unwrap(),
                style: Default::default(),
                label: "Wall".into(),
                author: "Tester".into(),
            })
        ));
    });
    assert!(h.execute("measure.export"));
    h.run_steps(4);
    let bytes = downloaded(&h, &files, "measurements.csv");
    let csv = std::str::from_utf8(&bytes).unwrap();
    assert!(csv.starts_with("Page,Index,Type,Value,Unit,Label,Author,Scale"));
    assert!(csv.contains("\"Wall\"") && csv.contains("\"m\""));
}

#[test]
fn native_office_export_writes_to_the_path_from_the_picker() {
    let path = PathBuf::from("/exports/chosen.html");
    let files = Arc::new(ExportFiles { picks: ScriptedFiles::answering([Picked::Paths(vec![path.clone()])]), ..ExportFiles::default() });
    let mut h = output_harness(files.clone(), Arc::new(ManualJobs::new()), open_fixture);
    assert!(h.execute("export.html"));
    h.run_steps(4);
    let bytes = files.picks.file(&path).expect("the bytes went to the chosen path");
    assert!(std::str::from_utf8(&bytes).unwrap().contains("<html"));
    assert!(files.downloads.lock().unwrap().is_empty(), "the native path did not use Files::save");
}
