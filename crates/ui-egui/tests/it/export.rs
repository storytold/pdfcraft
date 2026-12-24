//! Export a PDF ▸ Image and Text from the real shell (egui_kittest).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::support::AppHarness as _;
use craft::host::{ManualJobs, Picked, ScriptedFiles};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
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

/// The app with a document open, every folder pick answered with /out.
struct Rig {
    h: Harness<'static, PdfCraftApp>,
    files: Arc<ScriptedFiles>,
    jobs: Arc<ManualJobs>,
}

impl Rig {
    fn new(pdf: Vec<u8>) -> Self {
        let files = Arc::new(ScriptedFiles::answering((0..8).map(|_| Picked::Paths(vec!["/out".into()]))));
        let jobs = Arc::new(ManualJobs::new());
        let host = crate::support::host_with(jobs.clone(), files.clone());
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
            crate::support::install_runtime(&cc.egui_ctx);
            let mut app = crate::support::test_app(host);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            app.open_bytes(&egui::Context::default(), "doc.pdf", None, pdf).unwrap();
            app
        });
        h.run_steps(4);
        Self { h, files, jobs }
    }

    fn open(&mut self, command: &str) {
        assert!(self.h.execute(command));
        self.h.run_steps(2);
    }

    fn click(&mut self, role: Role, label: &str) {
        self.h.get_by_role_and_label(role, label).click();
        self.h.run_steps(2);
    }

    /// Turns the page list on or off from the keyboard.
    fn toggle_list(&mut self) {
        self.h.get_by_role_and_label(Role::CheckBox, "Specify multiple page ranges").focus();
        self.h.run_steps(1);
        self.h.key_press(egui::Key::Space);
        self.h.run_steps(2);
    }

    /// Types `text` over what the list holds.
    fn type_list(&mut self, text: &str) {
        self.click(Role::TextInput, "Page ranges");
        self.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        self.h.event(egui::Event::Text(text.into()));
        self.h.run_steps(2);
    }

    /// Puts `edit` over what the list holds and presses Enter in one pass, as input queued behind a slow frame comes.
    fn enter_with(&mut self, edit: egui::Event) {
        self.click(Role::TextInput, "Page ranges");
        self.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        self.h.run_steps(1);
        let enter =
            |pressed| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        self.h.input_mut().events.extend([edit, enter(true), enter(false)]);
        self.h.run_steps(4);
    }

    fn holds_export(&self) -> bool {
        self.h.get_by_role_and_label(Role::Button, "Export").accesskit_node().is_disabled()
    }

    fn says(&self, text: &str) -> bool {
        self.h.query_all_by_label_contains(text).next().is_some()
    }

    /// Presses Enter, and returns the page numbers in the names of the files written, in order.
    fn export(&mut self) -> Vec<usize> {
        let before = self.files.written().len();
        self.h.key_press(egui::Key::Enter);
        self.h.run_steps(4);
        self.jobs.run_all();
        self.h.run_steps(4);
        // "doc_page_2" for a page, "doc_Page_2_Image_1" for an image on it.
        let page = |p: &PathBuf| p.file_stem()?.to_str()?.to_lowercase().strip_prefix("doc_page_")?.split('_').next()?.parse().ok();
        self.files.written().iter().skip(before).filter_map(page).collect()
    }
}

/// Nine pages with an image each, labelled i, ii, iii, 1, 2… 6, so a page's number and its label differ.
fn labelled_pages() -> Vec<u8> {
    let kids: String = (3..12).map(|n| format!("{n} 0 R ")).collect();
    let page = |n| format!("{n} 0 obj << /Type /Page /Parent 2 0 R /Resources << /XObject << /Im {} 0 R >> >> >> endobj\n", n + 9);
    let pages: String = (3..12).map(page).collect();
    let image = "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 1 >>";
    let images: String = (12..21).map(|n| format!("{n} 0 obj {image} stream\nA\nendstream endobj\n")).collect();
    format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R /PageLabels << /Nums [0 << /S /r >> 3 << /S /D >>] >> >> endobj\n\
         2 0 obj << /Type /Pages /Kids [{kids}] /Count 9 /MediaBox [0 0 200 100] >> endobj\n{pages}{images}trailer << /Root 1 0 R >>\n%%EOF"
    )
    .into_bytes()
}

/// #10723: a typed list takes pages by number, as From and To do, whatever the document labels them.
#[test]
fn export_to_image_takes_a_typed_page_list() {
    let mut rig = Rig::new(labelled_pages());
    rig.open("export.image");
    rig.toggle_list();
    for refused in ["", "2, 12", "0", "2, x"] {
        rig.type_list(refused);
        assert!(rig.holds_export() && rig.says("Enter valid page numbers"), "{refused:?} says why it can't export");
        assert!(rig.export().is_empty() && rig.files.requests().is_empty(), "{refused:?} exports nothing");
    }
    // The other choice doesn't read the list, which is kept.
    rig.toggle_list();
    assert!(!rig.holds_export() && !rig.says("Enter valid page numbers"));
    rig.toggle_list();
    assert!(rig.holds_export());
    rig.type_list("2, 4, 9-6, 4");
    assert_eq!(rig.export(), [2, 4, 6, 7, 8, 9]);
    // The next export starts from the range again.
    rig.open("export.image");
    assert_eq!(rig.export(), (1..=9).collect::<Vec<_>>());
}

/// Enter in the same pass as the edit that leaves no pages keeps the dialog open with its reason, and asks for no folder.
#[test]
fn enter_with_a_page_list_that_has_no_pages_keeps_the_export_dialog_open() {
    let mut rig = Rig::new(labelled_pages());
    for command in ["export.image", "export.text", "export.all_images"] {
        rig.open(command);
        rig.toggle_list();
        for refused in [egui::Event::Text("0".into()), egui::Event::Paste("2, 12".into())] {
            rig.type_list("2");
            assert!(!rig.holds_export());
            rig.enter_with(refused.clone());
            assert!(rig.files.requests().is_empty(), "{command}: {refused:?} opens the folder picker");
            assert!(rig.holds_export() && rig.says("Enter valid page numbers"), "{command}: {refused:?} says why it can't export");
        }
        rig.h.key_press(egui::Key::Escape);
        rig.h.run_steps(4);
    }
    // A list with pages is exported from the same pass.
    rig.open("export.image");
    rig.toggle_list();
    rig.type_list("2");
    rig.enter_with(egui::Event::Paste("4".into()));
    rig.jobs.run_all();
    rig.h.run_steps(4);
    assert_eq!(rig.files.written(), [PathBuf::from("/out/doc_page_4.png")]);
}

/// #10723: every Export dialog opens on the selected pages and takes all of them, whatever subset was used last.
#[test]
fn export_takes_the_pages_selected_in_the_pages_panel() {
    let mut rig = Rig::new(labelled_pages());
    rig.h.state_mut().export_draft.range.subset = craft::pages::Subset::Even;
    rig.open("export.image");
    assert!(rig.h.query_by_label("Selected pages").is_none(), "nothing is selected to offer");
    assert_eq!(rig.export(), [2, 4, 6, 8]);
    rig.h.state_mut().views[0].select_pages(&[7, 0, 4]);
    rig.open("export.image");
    assert_eq!(rig.export(), [1, 5, 8]);
    rig.open("export.text");
    rig.export();
    assert!(rig.says("Exported the text of 3 pages"));
    rig.open("export.all_images");
    rig.h.get_by_role_and_label(Role::RadioButton, "Selected pages");
    assert_eq!(rig.export(), [1, 5, 8], "the images of the selected pages");
    // With nothing selected any more, the dialog opens on every page.
    rig.h.state_mut().views[0].select_pages(&[]);
    rig.open("export.image");
    assert_eq!(rig.export().len(), 9);
}
