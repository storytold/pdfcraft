//! Native file pickers never block the frame. A blocking picker ran a nested run loop inside
//! winit's event handler on macOS, which crashed the app when the user clicked File ▸ Open (or
//! any other open, save or folder picker). Commands now return at once, and the chosen files are
//! used on a later frame. The host's `ScriptedFiles` stands in for the native panel and, like it,
//! answers on a later frame.

use crate::support;

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{AppInfo, Host, ManualJobs, PickKind, Picked, ScriptedFiles, Wake};
use craft::platform::clipboard::{Clipboard, EventClipboard};
use craft::platform::open::{FileIntake, IntakeSender};
use craft::platform::watch::FileWatch;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_render::{PageRenderer, RenderRequest, RequestKind};
use pdfcraft_ui_egui::{AppServices, PdfCraftApp};

/// An `n`-page document with a proper xref table.
fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", i + 1);
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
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

fn pages(app: &PdfCraftApp, view: usize) -> usize {
    let doc = app.session.get(app.views[view].id).unwrap();
    PageRenderer::new(doc.bytes.clone(), Default::default()).page_count()
}

/// The app on a host whose files are scripted and whose jobs wait for the test, with the sender
/// of its file intake (what the OS and the browser deliver opens through).
struct Rig {
    h: Harness<'static, PdfCraftApp>,
    files: Arc<ScriptedFiles>,
    jobs: Arc<ManualJobs>,
    intake: IntakeSender,
}

impl Deref for Rig {
    type Target = Harness<'static, PdfCraftApp>;
    fn deref(&self) -> &Self::Target {
        &self.h
    }
}

impl DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.h
    }
}

impl Rig {
    /// `n` frames, running the jobs the app has queued before each one.
    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.jobs.run_all();
            self.h.run_steps(1);
        }
    }

    /// Answers the open pick and lets the app use the answer on later frames.
    fn answer(&mut self, picked: Picked) {
        assert!(self.files.answer(picked).is_some(), "a pick was open to answer");
        self.steps(2);
    }

    /// Hands the app a file that arrived as bytes, as a startup URL or a browser read does.
    fn deliver(&self, name: &str, bytes: Vec<u8>) {
        self.intake.open_bytes(name.into(), Arc::from(bytes));
    }
}

/// A shell with `docs` open, each the given number of pages, whose picks stay open until the
/// test answers them.
fn harness(docs: &[usize]) -> Rig {
    rig(docs, ScriptedFiles::held())
}

fn rig(docs: &[usize], files: ScriptedFiles) -> Rig {
    let files = Arc::new(files);
    rig_with_file_service(docs, files.clone(), files)
}

fn rig_with_file_service(docs: &[usize], files: Arc<ScriptedFiles>, file_service: Arc<dyn craft::host::Files>) -> Rig {
    let jobs = Arc::new(ManualJobs::new());
    let host = Arc::new(Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" }).jobs(jobs.clone()).files(file_service).build());

    let (intake, sender) = FileIntake::new(Wake::none());
    let services = AppServices::new(
        Wake::none(),
        Clipboard::new(EventClipboard::new(|| 0, |_| Ok(0))),
        None,
        None,
        intake,
        FileWatch::new(Wake::none()).inline(),
    );

    let docs = docs.to_vec();
    let run = jobs.clone();
    let h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        {
            let mut app = PdfCraftApp::with_host(host, services);
            app.set_option(&egui::Context::default(), "language", "en").unwrap();
            for (i, n) in docs.iter().enumerate() {
                app.open_bytes(&egui::Context::default(), &format!("doc{i}.pdf"), None, fixture(*n)).unwrap();
            }
            run.run_all();
            app
        }
    });
    let mut rig = Rig { h, files, jobs, intake: sender };
    rig.steps(2);
    rig
}

/// Runs frames, and the jobs between them, until `ready` holds.
fn settle(r: &mut Rig, what: &str, ready: impl Fn(&PdfCraftApp) -> bool) {
    for _ in 0..500 {
        r.steps(1);
        if ready(r.state()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

/// The unsaved-changes question's "save it" answer, in production's words on every platform.
fn save_answer() -> String {
    "Save".to_string()
}

/// The unsaved-changes question's "don't save" answer, in production's words on every platform.
fn dont_save_answer() -> String {
    "Don't Save".to_string()
}

/// Presses the button called `label` of the dialog on top (the last such node drawn).
fn press(r: &mut Rig, label: &str) {
    r.get_all_by_label(label).last().unwrap_or_else(|| panic!("no {label:?} button on screen")).click();
    r.steps(2);
}

#[test]
fn file_open_returns_at_once_and_opens_the_pick_when_preparation_finishes() {
    let dir = scratch("open");
    let file = dir.join("picked.pdf");
    std::fs::write(&file, fixture(2)).unwrap();

    let mut h = harness(&[]);
    assert!(h.execute("file.open"));
    assert!(h.state().views.is_empty(), "the command must not wait for the picker");
    assert!(matches!(h.files.requests().first().map(|r| r.kind), Some(PickKind::Open | PickKind::OpenMany)));
    h.answer(Picked::Paths(vec![file.clone()]));
    settle(&mut h, "picked document", |app| app.views.len() == 1 && app.password_prompt.is_none());
    assert_eq!(h.state().views.len(), 1, "the picked file opens on a later frame");
    assert_eq!(pages(h.state(), 0), 2);
    let (_, id) = h.state().active_ids().unwrap();
    let doc = h.state().session.get(id).unwrap();
    assert_eq!(doc.path.as_deref(), Some(file.to_string_lossy().as_ref()));
    assert_eq!(doc.bytes.as_slice(), fixture(2).as_slice());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn insert_from_file_uses_the_pick_on_the_next_frame() {
    let dir = scratch("insert");
    let file = dir.join("more.pdf");
    std::fs::write(&file, fixture(2)).unwrap();

    let mut h = harness(&[3]);
    assert!(h.execute("page.insert"));
    h.steps(2);
    assert_eq!(pages(h.state(), 0), 3, "nothing is inserted until the pick arrives");
    h.answer(Picked::Paths(vec![file]));
    assert_eq!(pages(h.state(), 0), 5);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pick_for_a_document_that_is_no_longer_active_is_dropped() {
    let dir = scratch("switch");
    let file = dir.join("more.pdf");
    std::fs::write(&file, fixture(2)).unwrap();

    let mut h = harness(&[3, 4]);
    h.state_mut().active = Some(0);
    assert!(h.execute("page.insert"));
    // The user switches tabs before the pick arrives.
    h.state_mut().active = Some(1);
    h.answer(Picked::Paths(vec![file]));
    assert_eq!(pages(h.state(), 0), 3, "the document the pick was for is unchanged");
    assert_eq!(pages(h.state(), 1), 4, "the newly active document is unchanged");
    assert!(support::shown_notice(&h).is_some(), "the user is told why nothing happened");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A scratch folder for one test, of its own for each call: the tests share one process and run
/// in parallel, so two that picked the same name would delete each other's folder (#4186).
fn scratch(name: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("pdfcraft-pickers-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn page_count(bytes: Vec<u8>) -> usize {
    PageRenderer::new(std::sync::Arc::new(bytes), Default::default()).page_count()
}

fn dirty(app: &PdfCraftApp, view: usize) -> bool {
    app.session.get(app.views[view].id).is_some_and(|d| d.dirty)
}

fn rotate_first_page(app: &mut PdfCraftApp) {
    app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
}

#[test]
fn save_as_writes_on_a_later_frame_including_edits_made_meanwhile() {
    let dir = scratch("save-as");
    let out = dir.join("saved.pdf");
    let mut h = harness(&[3]);
    assert!(h.execute("file.save_as"));
    h.steps(2);
    assert!(h.files.file(&out).is_none(), "the command must not wait for the picker");
    assert_eq!(h.files.open(), 1, "the Save picker is open");
    // The user keeps working while the panel is open.
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::DeletePages { pages: vec![0] });
    h.answer(Picked::Saved { path: out.clone(), file_type: None });
    assert_eq!(page_count(h.files.file(&out).unwrap()), 2, "the edit made while choosing is saved too");
    assert!(!dirty(h.state(), 0));
    assert!(matches!(h.files.requests().first().map(|r| r.kind), Some(PickKind::Save)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_on_close_closes_the_tab_only_once_the_file_is_written() {
    let dir = scratch("save-close");
    let out = dir.join("closed.pdf");
    let mut h = harness(&[2]);
    rotate_first_page(h.state_mut());
    assert!(h.execute("file.close"));
    h.steps(2);
    assert_eq!(h.state().views.len(), 1, "a dirty document asks first");
    press(&mut h, &save_answer());
    assert_eq!(h.state().views.len(), 1, "the tab stays open until the save is written");
    assert_eq!(h.files.open(), 1, "the Save picker is open");
    h.answer(Picked::Saved { path: out.clone(), file_type: None });
    assert!(h.files.file(&out).is_some());
    assert!(h.state().views.is_empty(), "then it closes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cancelled_save_on_close_keeps_the_tab_open() {
    let mut h = harness(&[2]);
    rotate_first_page(h.state_mut());
    assert!(h.execute("file.close"));
    h.steps(2);
    press(&mut h, &save_answer());
    h.answer(Picked::Cancelled); // the user cancels the save panel
    assert_eq!(h.state().views.len(), 1);
    assert!(dirty(h.state(), 0), "nothing was saved or lost");
}

#[test]
fn close_all_saves_each_untitled_document_in_turn() {
    let dir = scratch("close-all");
    let mut h = harness(&[2, 3]);
    for i in 0..2 {
        h.state_mut().active = Some(i);
        rotate_first_page(h.state_mut());
    }
    assert!(h.execute("file.close_all"));
    h.steps(2);
    for (n, name) in ["first.pdf", "second.pdf"].iter().enumerate() {
        press(&mut h, &save_answer());
        assert_eq!(h.files.open(), 1, "one Save pick for document {n}");
        h.answer(Picked::Saved { path: dir.join(name), file_type: None });
    }
    assert!(h.state().views.is_empty());
    let asked = h.files.requests();
    assert_eq!(asked.len(), 2, "one Save pick per untitled document");
    assert!(asked.iter().all(|r| r.kind == PickKind::Save));
    assert_eq!(page_count(h.files.file(&dir.join("first.pdf")).unwrap()), 2);
    assert_eq!(page_count(h.files.file(&dir.join("second.pdf")).unwrap()), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sets the checkbox called `label` of the open dialog to `want`.
fn set_checked(r: &mut Rig, label: &str, want: bool) {
    let on = r.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    if on != want {
        r.get_by_label(label).click();
        r.steps(2);
    }
}

/// Replaces what the text field called `label` holds with `text`.
fn type_into(r: &mut Rig, label: &str, text: &str) {
    r.get_by_role_and_label(egui::accesskit::Role::TextInput, label).click();
    r.steps(1);
    r.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    r.event(egui::Event::Text(text.into()));
    r.steps(2);
}

/// What the Extract dialog is filled with; `None` leaves a field as the dialog opened it.
#[derive(Default)]
struct Extract<'a> {
    name: Option<&'a str>,
    pages: Option<&'a str>,
    separate: bool,
    delete: bool,
}

/// Opens Extract pages through its command and fills it in; leaves the dialog open.
fn open_extract(r: &mut Rig, e: Extract) {
    assert!(r.execute("page.extract"));
    r.steps(2);
    if let Some(pages) = e.pages {
        type_into(r, "Pages", pages);
    }
    if let Some(name) = e.name {
        type_into(r, "File name", name);
    }
    set_checked(r, "Extract pages as separate files", e.separate);
    set_checked(r, "Delete pages after extracting", e.delete);
}

/// The dialog's Extract button.
fn confirm_extract(r: &mut Rig) {
    press(r, "Extract");
}

/// The tab name of the active document.
fn active_name(app: &PdfCraftApp) -> Option<String> {
    app.active.and_then(|i| app.views.get(i)).and_then(|v| app.session.get(v.id)).map(|d| d.name.clone())
}

#[test]
fn extract_and_delete_deletes_the_pages_only_after_their_files_are_written() {
    let dir = scratch("extract");
    let mut h = harness(&[3]);
    open_extract(&mut h, Extract { separate: true, delete: true, ..Default::default() });
    confirm_extract(&mut h);
    assert_eq!(h.files.open(), 1, "the folder picker is open");
    assert_eq!(pages(h.state(), 0), 3, "nothing is deleted while the folder picker is open");
    h.answer(Picked::Paths(vec![dir.clone()]));
    assert!(h.files.file(&dir.join("doc0 (page 1).pdf")).is_some());
    assert_eq!(pages(h.state(), 0), 2, "the extracted page is deleted once written");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Once a page is extracted and deleted, the next page has its number, so a second run gives its
/// file the same name. The first file is then the only place its page is left: it is kept.
#[test]
fn extract_and_delete_keeps_the_file_an_earlier_run_wrote() {
    // Looking for a free name reads the real disk too, so the folder is one of the test's own.
    let dir = scratch("extract-again");
    let mut h = harness(&[3]);
    for left in [2, 1] {
        open_extract(&mut h, Extract { pages: Some("1"), separate: true, delete: true, ..Default::default() });
        confirm_extract(&mut h);
        h.answer(Picked::Paths(vec![dir.clone()]));
        assert_eq!(pages(h.state(), 0), left, "the extracted page is deleted");
    }
    let text = |path: &std::path::Path| {
        let request = RenderRequest { page: 0, kind: RequestKind::Text, scale: 1.0, ..Default::default() };
        let bytes = h.files.file(path).expect("the file is written");
        PageRenderer::new(Arc::new(bytes), Default::default()).render(request).text.unwrap().plain_text().trim().to_string()
    };
    let texts: Vec<String> = files_written(&h).iter().map(|path| text(path)).collect();
    assert_eq!(texts.len(), 2, "each run has a file of its own");
    assert!(texts.contains(&"Page 1".to_string()) && texts.contains(&"Page 2".to_string()), "both pages are kept: {texts:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #737: Extract pages names the files after the name typed in the dialog, which starts out
/// as the document's name; left as it was (or with nothing usable in it), the names are the
/// ones Extract always used.
#[test]
fn extract_pages_saves_under_the_file_name_typed_in_the_dialog() {
    let dir = scratch("extract-named");
    let mut h = harness(&[3]);
    let separate = |name| Extract { name, separate: true, ..Default::default() };

    // The dialog starts with the document's name, which gives the usual names.
    open_extract(&mut h, separate(None));
    assert_eq!(
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "File name").value().as_deref(),
        Some("doc0"),
        "the dialog starts with the document's name"
    );
    confirm_extract(&mut h);
    h.answer(Picked::Paths(vec![dir.clone()]));
    let written = |h: &Rig, name: &str| h.files.file(&dir.join(name)).is_some();
    assert!(written(&h, "doc0 (page 1).pdf"));
    // A name with nothing usable falls back to the document's.
    h.state_mut().views[0].select_pages(&[1]);
    open_extract(&mut h, separate(Some("  ..  ")));
    confirm_extract(&mut h);
    h.answer(Picked::Paths(vec![dir.clone()]));
    assert!(written(&h, "doc0 (page 2).pdf"));
    // Several pages as separate files: each is "<name> (page N).pdf".
    h.state_mut().views[0].select_pages(&[0, 2]);
    open_extract(&mut h, separate(Some("Invoices.pdf")));
    confirm_extract(&mut h);
    h.answer(Picked::Paths(vec![dir.clone()]));
    assert!(written(&h, "Invoices (page 1).pdf") && written(&h, "Invoices (page 3).pdf"));
    // One renamed page as a separate file is saved under exactly that name; characters a file
    // name can't hold become "_".
    h.state_mut().views[0].select_pages(&[1]);
    open_extract(&mut h, separate(Some(" March: 2026/receipt ")));
    confirm_extract(&mut h);
    h.answer(Picked::Paths(vec![dir.clone()]));
    assert!(written(&h, "March_ 2026_receipt.pdf"));
    // The writes go through the host's file service, not to disk.
    let names: std::collections::BTreeSet<_> = h.files.written().into_iter().filter(|p| p.starts_with(&dir)).collect();
    assert_eq!(names.len(), 5, "nothing written outside those names: {names:?}");
    // Into a new tab: the tab, and so Save As, has the typed name.
    open_extract(&mut h, Extract { name: Some("Chapter 2"), ..Default::default() });
    confirm_extract(&mut h);
    assert_eq!(active_name(h.state()).as_deref(), Some("Chapter 2.pdf"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The text of each page of document `view`.
fn texts_of(app: &PdfCraftApp, view: usize) -> Vec<String> {
    let doc = app.session.get(app.views[view].id).unwrap();
    let mut r = PageRenderer::new(doc.bytes.clone(), Default::default());
    (0..r.page_count())
        .map(|p| {
            let out = r.render(RenderRequest { page: p, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
            out.text.map(|t| t.plain_text().trim().to_string()).unwrap_or_default()
        })
        .collect()
}

/// A text box being typed on page `page` (0-based) of the first document.
fn type_text_box(r: &mut Rig, page: usize) {
    let draft = pdfcraft_ui_egui::TextDraft::new(page, None, [20.0, 200.0, 180.0, 220.0], "Typed".into(), Default::default());
    r.state_mut().views[0].session.content.draft = Some(draft);
}

/// A text box still being typed is in what Split, Extract and the export to HTML make. Extract
/// can delete the pages it took, so there the text would be gone from both documents.
#[test]
fn split_extract_and_office_export_include_the_text_box_still_being_typed() {
    let by_page = pdfcraft_ui_egui::SplitPlan::By(pdfcraft_engine::SplitBy::PageCount(1));

    let mut h = harness(&[2]);
    let ctx = h.ctx.clone();
    type_text_box(&mut h, 0);
    h.state_mut().split_active(&ctx, &by_page);
    h.answer(Picked::Paths(vec!["/out".into()]));
    let part = h.files.file(std::path::Path::new("/out/doc0 (page 1).pdf")).expect("the first part is written");
    let request = RenderRequest { page: 0, kind: RequestKind::Text, scale: 1.0, ..Default::default() };
    let text = PageRenderer::new(Arc::new(part), Default::default()).render(request).text.unwrap().plain_text();
    assert!(text.contains("Typed"), "Split: {text}");

    let mut h = harness(&[2]);
    let ctx = h.ctx.clone();
    type_text_box(&mut h, 0);
    h.state_mut().extract_selection(&ctx, pdfcraft_ui_egui::ExtractOptions { delete: true, ..Default::default() });
    assert_eq!(pages(h.state(), 0), 1, "the extracted page is deleted");
    assert!(texts_of(h.state(), 1)[0].contains("Typed"), "Extract");

    let mut h = harness(&[2]);
    let ctx = h.ctx.clone();
    type_text_box(&mut h, 0);
    h.state_mut().export_office_dialog(&ctx, pdfcraft_engine::compare::OfficeFormat::Html);
    h.answer(Picked::Paths(vec!["/out/doc0.html".into()]));
    let html = h.files.file(std::path::Path::new("/out/doc0.html")).expect("the HTML is written");
    assert!(String::from_utf8_lossy(&html).contains("Typed"), "HTML");
}

/// Text the document refuses stops Split before it asks for a folder, and stays in its box.
#[test]
fn split_stops_over_refused_text_and_keeps_it() {
    let mut h = harness(&[2]);
    let ctx = h.ctx.clone();
    // The document has two pages, so text for a tenth page is refused.
    type_text_box(&mut h, 9);
    h.state_mut().split_active(&ctx, &pdfcraft_ui_egui::SplitPlan::By(pdfcraft_engine::SplitBy::PageCount(1)));
    assert_eq!(h.files.open(), 0, "no folder is asked for");
    let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
    assert_eq!(draft.as_deref(), Some("Typed"), "the typed text is kept");
}

/// #3593: Extract pages takes page ranges typed in its Pages field, in the order typed, each page
/// once; left empty, it takes the selected pages as before. A range it can't use is refused, with
/// the Extract button off.
#[test]
fn extract_pages_takes_the_page_ranges_typed_in_the_dialog() {
    let mut h = harness(&[6]);
    h.state_mut().views[0].select_pages(&[1]);
    assert!(h.execute("page.extract"));
    h.steps(2);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Pages").value().unwrap_or_default().is_empty(), "opens on the selection");
    press(&mut h, "Cancel");
    // Ranges, a backward one and a repeat: in that order, each page once.
    open_extract(&mut h, Extract { pages: Some("5-6, 3-2, 6"), ..Default::default() });
    confirm_extract(&mut h);
    assert_eq!(h.state().views.len(), 2, "the pages open in a new tab");
    assert_eq!(texts_of(h.state(), 1), ["Page 5", "Page 6", "Page 3", "Page 2"]);
    // A page that isn't there: Extract is off and extracts nothing.
    h.state_mut().active = Some(0);
    open_extract(&mut h, Extract { pages: Some("2, 9"), ..Default::default() });
    assert!(h.get_all_by_label("Extract").last().unwrap().accesskit_node().is_disabled(), "Extract is off");
    assert!(h.query_all_by_label("page 9 is out of range (1–6)").next().is_some(), "the invalid range is explained");
    press(&mut h, "Cancel");
    assert_eq!(h.state().views.len(), 2, "nothing extracted");
    // Extract and delete takes the typed pages out of the document.
    h.state_mut().active = Some(0);
    open_extract(&mut h, Extract { pages: Some("6, 1-2"), delete: true, ..Default::default() });
    confirm_extract(&mut h);
    assert_eq!(texts_of(h.state(), 2), ["Page 6", "Page 1", "Page 2"]);
    assert_eq!(texts_of(h.state(), 0), ["Page 3", "Page 4", "Page 5"]);
}

/// Extract filters physical page numbers after the typed range is expanded.
#[test]
fn extract_pages_filters_the_typed_range_by_physical_page_number() {
    let mut h = harness(&[6]);
    open_extract(&mut h, Extract { pages: Some("2-4, 6"), ..Default::default() });
    h.get_by_label("Subset");
    let ctx = h.ctx.clone();
    let dialog = craft::ui::dialog::dialog_id("page.extract");
    h.state_mut().dialogs.set_json_field(&ctx, dialog, "subset", serde_json::json!("odd")).unwrap();
    h.steps(2);
    h.get_by_label("1 page selected.");
    confirm_extract(&mut h);
    assert_eq!(texts_of(h.state(), 1), ["Page 3"]);
    assert_eq!(pages(h.state(), 0), 6);
}

#[test]
fn a_cancelled_folder_pick_extracts_and_deletes_nothing() {
    let mut h = harness(&[3]);
    open_extract(&mut h, Extract { separate: true, delete: true, ..Default::default() });
    confirm_extract(&mut h);
    h.answer(Picked::Cancelled);
    assert_eq!(pages(h.state(), 0), 3);
}

#[test]
fn import_comments_takes_the_comments_of_another_pdf() {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Contents (from the review) /P 3 0 R >>",
    ];
    let mut review = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(review.len());
        review.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = review.len();
    review.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        review.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    review.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    let dir = scratch("import-pdf-comments");
    let path = dir.join("review.pdf");
    // The import reads the picked file through the host's file service.
    let mut h = rig(&[1], ScriptedFiles::held().with_file(&path, review));
    assert!(h.execute("comment.import"));
    h.steps(2);
    h.answer(Picked::Paths(vec![path]));
    let comments = |app: &PdfCraftApp| -> Vec<Option<String>> {
        app.session.get(app.views[0].id).unwrap().info.annotations.iter().map(|a| a.contents.clone()).collect()
    };
    assert_eq!(comments(h.state()), [Some("from the review".to_string())], "the review's comment is imported once");
    assert!(h.execute("edit.undo"));
    h.steps(1);
    assert!(comments(h.state()).is_empty(), "the import undoes in one step");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file whose values the form takes only in part says which field kept its value.
#[test]
fn import_data_says_which_values_the_form_refused() {
    let (whole, partial) = (std::path::PathBuf::from("/scripted/whole.csv"), std::path::PathBuf::from("/scripted/partial.csv"));
    // `country` is a list of Canada (ca) and France (fr).
    let files =
        ScriptedFiles::held().with_file(&whole, b"name,country\nAda,fr\n".to_vec()).with_file(&partial, b"name,country\nGrace,Spain\n".to_vec());
    let mut h = rig(&[], files);
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "form.pdf", None, include_bytes!("../data/form.pdf").to_vec()).unwrap();
    h.steps(2);
    let import = |h: &mut Rig, path: &std::path::Path| {
        assert!(h.execute("form.import_data"));
        h.steps(2);
        h.answer(Picked::Paths(vec![path.to_path_buf()]));
    };
    let value = |h: &Rig, name: &str| -> Vec<String> {
        let app = h.state();
        app.session.get(app.views[0].id).unwrap().form.iter().find(|f| f.name == name).unwrap().value.clone()
    };
    let refusals = |h: &Rig| support::shown_notices(h).into_iter().filter(|n| n.contains("refused")).collect::<Vec<_>>();

    import(&mut h, &whole);
    assert_eq!((value(&h, "name"), value(&h, "country")), (vec!["Ada".to_string()], vec!["fr".to_string()]));
    assert!(refusals(&h).is_empty(), "every value was taken");

    import(&mut h, &partial);
    assert_eq!((value(&h, "name"), value(&h, "country")), (vec!["Grace".to_string()], vec!["fr".to_string()]));
    let said = refusals(&h);
    assert!(said.len() == 1 && said[0].contains("\"country\"") && !said[0].contains("\"name\""), "{said:?}");
}

#[test]
fn extracted_pages_are_not_deleted_if_the_document_was_edited_while_choosing_the_folder() {
    let dir = scratch("extract-edited");
    let mut h = harness(&[3]);
    open_extract(&mut h, Extract { separate: true, delete: true, ..Default::default() });
    confirm_extract(&mut h);
    // While the folder picker is open the user deletes page 1 themselves: the page that would
    // now be deleted is the original page 2, which was never written out.
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, pdfcraft_engine::Edit::DeletePages { pages: vec![0] });
    h.answer(Picked::Paths(vec![dir.clone()]));
    assert!(h.files.file(&dir.join("doc0 (page 1).pdf")).is_some(), "the extracted file is still written");
    assert_eq!(pages(h.state(), 0), 2, "nothing more is deleted");
    assert!(support::shown_notice(&h).is_some(), "the user is told");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Text in a box opened while the folder picker is up is applied before the pages are deleted, so
/// they are kept with it. Text the document refuses keeps them too, and stays in its box.
#[test]
fn extracted_pages_are_not_deleted_under_a_text_box_typed_while_choosing_the_folder() {
    // The document has three pages, so text for a tenth page is refused.
    for (page, refused) in [(0, false), (9, true)] {
        let dir = scratch("extract-typed");
        let mut h = harness(&[3]);
        open_extract(&mut h, Extract { separate: true, delete: true, ..Default::default() });
        confirm_extract(&mut h);
        type_text_box(&mut h, page);
        h.answer(Picked::Paths(vec![dir.clone()]));
        assert!(h.files.file(&dir.join("doc0 (page 1).pdf")).is_some(), "the extracted file is still written");
        assert_eq!(pages(h.state(), 0), 3, "no page is deleted");
        // "Wrote 1 file" and, if the text is refused, the refusal come before the message about
        // the pages, so the newest card alone doesn't show that all of them are there.
        let notices = support::shown_notices(&h);
        let kept = |n: &&String| n.contains("extracted but not deleted");
        assert_eq!(notices.iter().filter(kept).count(), 1, "the user is told the pages are kept: {notices:?}");
        let others = notices.iter().filter(|n| !n.contains("Wrote 1 file") && !kept(n)).count();
        assert_eq!(others, usize::from(refused), "the refusal is shown when the text is refused, and only then: {notices:?}");
        if refused {
            let draft = h.state().views[0].session.content.draft.as_ref().map(|d| d.text.clone());
            assert_eq!(draft.as_deref(), Some("Typed"), "the typed text is kept");
        } else {
            assert!(texts_of(h.state(), 0)[0].contains("Typed"), "the text is in the document");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_close_prompt_still_means_its_own_document_after_a_pending_save_closes_another_tab() {
    let dir = scratch("close-shift");
    let mut h = harness(&[1, 2, 3]);
    for i in 0..3 {
        h.state_mut().active = Some(i);
        rotate_first_page(h.state_mut());
    }
    let (b, c) = (h.state().views[1].id, h.state().views[2].id);
    // Save-and-close the first tab; its save panel is still open...
    h.state_mut().active = Some(0);
    assert!(h.execute("file.close"));
    h.steps(2);
    press(&mut h, &save_answer());
    assert_eq!(h.files.open(), 1, "the first tab's save panel is open");
    // ...when the user asks to close the second one.
    h.state_mut().active = Some(1);
    assert!(h.execute("file.close"));
    h.steps(2);
    h.answer(Picked::Saved { path: dir.join("a.pdf"), file_type: None });
    assert_eq!(h.state().views.len(), 2, "the first tab closed once saved");
    // Don't Save: the prompt was about the second document, which is now the first tab.
    press(&mut h, &dont_save_answer());
    let open: Vec<_> = h.state().views.iter().map(|v| v.id).collect();
    assert_eq!(open, vec![c], "the second document closed, not the third: {b:?} vs {c:?}");
    assert!(dirty(h.state(), 0), "the third document keeps its unsaved changes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_watermark_file_from_browse_lands_only_in_the_dialog_that_asked() {
    let dir = scratch("browse");
    let file = dir.join("mark.pdf");
    for keep_open in [true, false] {
        // The dialog reads the picked file through the host's file service.
        let mut h = rig(&[1], ScriptedFiles::held().with_file(&file, fixture(1)));
        assert!(h.execute("edit.watermark"));
        h.steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "File").click();
        h.steps(2);
        h.get_by_label("Browse…").click();
        h.steps(1);
        assert_eq!(h.files.open(), 1, "Browse opened the picker");
        if !keep_open {
            h.key_press(egui::Key::Escape); // closed before the pick arrives
            h.steps(2);
            assert!(h.query_by_label("Browse…").is_none(), "the dialog is closed");
        }
        h.answer(Picked::Paths(vec![file.clone()]));
        // The picked file is the File box's text.
        let file_box = |h: &Rig| {
            h.query_all_by(|n| n.role() == egui::accesskit::Role::TextInput && n.value().is_some_and(|v| v.contains("mark.pdf"))).next().is_some()
        };
        if keep_open {
            assert!(file_box(&h), "the open dialog gets the file");
        } else {
            assert!(!file_box(&h), "a closed dialog's pick is dropped");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_browser_insert_that_arrives_after_switching_documents_changes_neither() {
    // Issue #167: insert into A, open C before the file is read: the pages went into C.
    let mut h = harness(&[3, 1]);
    h.state_mut().active = Some(0);
    assert!(h.execute("page.insert"));
    h.steps(2);
    h.state_mut().active = Some(1);
    h.answer(Picked::Contents(vec![("b.pdf".into(), fixture(1))]));
    assert_eq!(pages(h.state(), 0), 3, "A is unchanged");
    assert_eq!(pages(h.state(), 1), 1, "C is unchanged");
    assert!(support::shown_notice(&h).is_some(), "the user is told why nothing happened");
}

#[test]
fn replace_pages_applies_only_to_the_document_its_dialog_was_opened_on() {
    let dir = scratch("replace");
    let file = dir.join("r.pdf");
    std::fs::write(&file, fixture(1)).unwrap();
    for switch in [false, true] {
        let mut h = harness(&[3, 3]);
        h.state_mut().active = Some(0);
        assert!(h.execute("page.replace"));
        h.steps(2);
        h.answer(Picked::Paths(vec![file.clone()]));
        h.get_by_role_and_label(egui::accesskit::Role::Dialog, "Replace Pages");
        if switch {
            // A file opened meanwhile (a browser read finishing) becomes the active document.
            h.state_mut().active = Some(1);
            h.steps(2);
        }
        press(&mut h, "OK");
        if switch {
            assert!(!dirty(h.state(), 0) && !dirty(h.state(), 1), "neither document is changed");
            assert!(support::shown_notice(&h).is_some(), "the user is told why");
        } else {
            assert!(dirty(h.state(), 0) && !dirty(h.state(), 1), "the first document's page is replaced");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that fails to arrive usably (the browser's `?file=` URL answering with an error page)
/// is reported in the app on the next frame, not only in the console (#173).
#[test]
fn a_failed_startup_url_is_reported_in_the_app() {
    let mut h = harness(&[]);
    h.deliver("missing.pdf", b"HTTP 404".to_vec());
    h.steps(2);
    assert!(support::shown_notice(&h).is_some(), "the failure is reported");
    assert!(h.state().views.is_empty(), "no document was opened");
}

#[test]
fn a_startup_url_opens_in_front_when_the_user_has_not_started_working() {
    let mut h = harness(&[]);
    h.deliver("startup.pdf", fixture(2));
    h.steps(2);
    assert_eq!(h.state().active, Some(0));
    assert_eq!(pages(h.state(), 0), 2);
    h.steps(2);
    assert_eq!(h.state().views.len(), 1, "the arrival opens once");
}

#[test]
fn a_late_startup_url_preserves_the_current_edit_workspace_and_save_target() {
    use pdfcraft_engine::{Edit, InitialView, Magnification, Navigation, Session};
    use pdfcraft_ui_egui::{LeftPanel, Mode, QuickTool, RightPanel};

    // A downloaded PDF can ask to show a different panel and magnification. Its own view
    // should honour those settings without taking the user's workspace away.
    let mut s = Session::new();
    let id = s.open("late.pdf", None, std::sync::Arc::new(fixture(1)), None).unwrap();
    let initial = InitialView { navigation: Navigation::Bookmarks, magnification: Magnification::Percent(175.0), ..Default::default() };
    s.apply(id, Edit::SetInitialView(Box::new(initial))).unwrap();
    let late = s.save_bytes(id).unwrap().as_ref().clone();

    let mut h = harness(&[3]);
    let active = h.state().active_ids().unwrap().1;
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::DeletePages { pages: vec![1] });
    h.state_mut().mode = Mode::Edit;
    h.set_option("panel", "pages").unwrap();
    h.state_mut().left = LeftPanel::AllTools;
    h.state_mut().set_left_open(false);
    h.state_mut().quick_tool = QuickTool::Hand;
    h.deliver("late.pdf", late);
    h.steps(2);

    assert_eq!(h.state().active_ids().unwrap().1, active, "Save still targets the user's document");
    assert_eq!(h.state().mode, Mode::Edit);
    assert_eq!(crate::support::right(h.state()), Some(RightPanel::Pages));
    assert_eq!(h.state().left, LeftPanel::AllTools);
    assert!(!h.state().left_open());
    assert_eq!(h.state().quick_tool, QuickTool::Hand);
    assert!(dirty(h.state(), 0));
    assert_eq!(h.state().views.len(), 2, "the startup file remains available in its own tab");
    assert_eq!(h.state().views[1].zoom(), 1.75);

    let dir = scratch("startup-save");
    let path = dir.join("saved.pdf");
    assert!(h.execute("file.save"));
    h.steps(2);
    h.answer(Picked::Saved { path: path.clone(), file_type: None });
    let saved = PageRenderer::new(std::sync::Arc::new(h.files.file(&path).unwrap()), Default::default());
    assert_eq!(saved.page_count(), 2, "the saved file contains the local deletion");
    assert!(!dirty(h.state(), 0), "the local document was saved, not the startup document");

    h.get_by_label("late.pdf").click();
    h.steps(2);
    assert_eq!(h.state().active, Some(1), "the user can choose the downloaded tab");
    h.get_by_label("saved.pdf").click();
    h.steps(2);
    assert_eq!(pages(h.state(), 0), 2, "the edit survives switching back");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_late_startup_url_preserves_home_even_after_all_other_tabs_are_closed() {
    for close in [false, true] {
        let mut h = harness(&[3]);
        if close {
            h.state_mut().close_tab(0);
        } else {
            h.get_by_label("Home").click();
            h.steps(2);
        }
        assert_eq!(h.state().active, None);
        h.deliver("late.pdf", fixture(1));
        h.steps(2);
        assert_eq!(h.state().active, None, "Home stays selected (closed tabs: {close})");
        h.get_by_label_contains("Welcome to PdfCraft");
        h.get_by_label("late.pdf").click();
        h.steps(2);
        assert!(h.state().active.is_some());
    }
}

#[test]
fn deliberate_browser_file_opens_still_activate_the_new_tab() {
    let dir = scratch("deliberate");
    let picked = dir.join("picked.pdf");
    std::fs::write(&picked, fixture(2)).unwrap();
    let mut h = harness(&[3]);
    // The user's own Open, answered on the same frame the startup file arrives.
    assert!(h.execute("file.open"));
    h.deliver("late.pdf", fixture(1));
    h.answer(Picked::Paths(vec![picked]));
    settle(&mut h, "both files", |app| app.views.len() == 3);
    assert_eq!(h.state().active, Some(1), "a deliberate Open wins even on the same frame");
    assert_eq!(pages(h.state(), 1), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_a_file_picker_supersedes_the_startup_url_even_if_the_picker_is_cancelled() {
    let mut h = harness(&[]);
    h.execute("file.open");
    h.deliver("late.pdf", fixture(1));
    h.answer(Picked::Cancelled);
    assert_eq!(h.state().active, None, "the startup file doesn't replace the user's newer Open action");
    assert_eq!(h.state().views.len(), 1, "it is still available as a background tab");
}

#[test]
fn a_broken_late_startup_file_reports_its_error_without_changing_the_active_document() {
    let mut h = harness(&[3]);
    h.deliver("broken.pdf", b"not a PDF".to_vec());
    h.steps(2);
    assert_eq!(h.state().active, Some(0));
    assert_eq!(h.state().views.len(), 1);
    let notice = support::shown_notice(&h).expect("the failure is reported");
    assert!(notice.contains("broken.pdf"), "{notice}");
}

fn encrypted_fixture() -> Vec<u8> {
    use pdfcraft_engine::{Edit, Protection, Session};
    let mut s = Session::new();
    let id = s.open("encrypted.pdf", None, std::sync::Arc::new(fixture(1)), None).unwrap();
    s.apply(id, Edit::Protect(Protection { open_password: Some("test-password".into()), ..Default::default() })).unwrap();
    s.save_bytes(id).unwrap().as_ref().clone()
}

#[test]
fn a_startup_url_does_not_replace_another_documents_password_prompt() {
    for cancel in [false, true] {
        let mut h = harness(&[]);
        let local_bytes = encrypted_fixture();
        let late_bytes = fixture(2);
        let ctx_h = h.ctx.clone();
        h.state_mut().open_bytes(&ctx_h, "local-encrypted.pdf", None, local_bytes.clone()).unwrap();
        h.deliver("late.pdf", late_bytes.clone());
        h.steps(2);
        assert_eq!(h.state().password_prompt.as_ref().unwrap().name, "local-encrypted.pdf");
        assert!(h.state().views.is_empty());
        assert!(h.query_by_label("late.pdf").is_none(), "the startup file waits for the prompt");
        h.submit_password((!cancel).then(|| "test-password".into()));
        settle(&mut h, "local password completion and startup open", |app| {
            app.password_prompt.is_none() && app.views.len() == if cancel { 1 } else { 2 }
        });
        assert!(h.state().password_prompt.is_none());
        let app = h.state();
        let late: Vec<_> = app.session.docs().iter().filter(|doc| doc.name == "late.pdf").collect();
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].bytes.as_slice(), late_bytes.as_slice());
        assert_eq!(late[0].info.pages.len(), 2);
        if cancel {
            assert_eq!(app.active, None);
            assert_eq!(app.session.docs().len(), 1);
            assert!(!app.session.docs().iter().any(|doc| doc.name == "local-encrypted.pdf"));
        } else {
            let (_, id) = app.active_ids().expect("the authenticated local document is active");
            let local = app.session.get(id).unwrap();
            assert_eq!(local.name, "local-encrypted.pdf");
            assert_eq!(local.bytes.as_slice(), local_bytes.as_slice());
            assert_eq!(local.info.pages.len(), 1);
            assert_eq!(app.session.docs().len(), 2);
        }
        assert_eq!(h.state().views.len(), if cancel { 1 } else { 2 });
    }
}

#[test]
fn unlocking_a_late_startup_url_keeps_it_in_the_background() {
    let mut h = harness(&[3]);
    let original = h.state().views[0].id;
    let late_bytes = encrypted_fixture();
    h.deliver("late-encrypted.pdf", late_bytes.clone());
    h.steps(2);
    assert_eq!(h.state().active, Some(0));
    assert_eq!(h.state().password_prompt.as_ref().unwrap().name, "late-encrypted.pdf");
    h.submit_password(Some("wrong-password".into()));
    settle(&mut h, "startup wrong-password reply", |app| {
        app.password_prompt.as_ref().is_some_and(|p| p.name == "late-encrypted.pdf" && p.error.as_deref() == Some("Incorrect password. Try again."))
    });
    assert!(h.state().password_prompt.as_ref().unwrap().error.is_some());
    assert_eq!(h.state().active, Some(0));
    h.submit_password(Some("test-password".into()));
    settle(&mut h, "unlocked startup document", |app| app.password_prompt.is_none() && app.views.len() == 2);
    assert!(h.state().password_prompt.is_none());
    assert_eq!(h.state().active, Some(0));
    assert_eq!(h.state().views.len(), 2);
    assert_eq!(h.state().active_ids().map(|(_, id)| id), Some(original));
    assert_eq!(h.state().session.get(original).unwrap().bytes.as_slice(), fixture(3).as_slice());
    let late = h.state().session.docs().iter().find(|doc| doc.name == "late-encrypted.pdf").unwrap();
    assert_eq!(late.bytes.as_slice(), late_bytes.as_slice());
    h.get_by_label("late-encrypted.pdf").click();
    h.steps(2);
    assert_eq!(h.state().active, Some(1));
}

#[test]
fn a_late_startup_url_preserves_the_combine_files_tab() {
    let mut h = harness(&[]);
    h.state_mut().open_combine_tab();
    h.steps(2);
    h.deliver("late.pdf", fixture(1));
    h.steps(2);
    assert!(h.state().combine_showing());
    assert_eq!(h.state().active, None);
    assert_eq!(h.state().views.len(), 1);
}

#[test]
fn a_late_startup_url_waits_for_an_existing_dialog_to_close() {
    let mut h = harness(&[3]);
    assert!(h.execute("app.preferences"));
    h.steps(2);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Dialog, "Preferences").is_some(), "the dialog is open");
    h.deliver("late.pdf", fixture(1));
    h.steps(2);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Dialog, "Preferences").is_some(), "the dialog is still open");
    assert_eq!(h.state().views.len(), 1);
    h.key_press(egui::Key::Escape);
    h.steps(2);
    assert_eq!(h.state().active, Some(0));
    assert_eq!(h.state().views.len(), 2);
}

#[test]
fn a_late_startup_text_file_is_still_converted_without_stealing_focus() {
    let mut h = harness(&[3]);
    h.deliver("late.txt", b"A downloaded text file".to_vec());
    h.steps(2);
    assert_eq!(h.state().active, Some(0));
    assert_eq!(h.state().views.len(), 2);
    assert_eq!(pages(h.state(), 1), 1);
}

#[test]
fn a_background_startup_forms_script_notice_waits_until_its_tab_is_selected() {
    let template = pdfcraft_xfa::fixtures::scripted_template()
        .replace("if (qty.rawValue === null) qty.rawValue = 2;", r#"xfa.host.messageBox("Late form opened");"#);
    let mut h = harness(&[3]);
    h.deliver("late-form.pdf", pdfcraft_xfa::fixtures::shell(&template));
    h.steps(2);
    assert_eq!(h.state().active, Some(0));
    assert!(support::shown_notice(&h).is_none(), "the background form must not interrupt the current document");
    h.get_by_label("late-form.pdf").click();
    h.steps(2);
    let notice = support::shown_notice(&h).expect("the form's message shows once its tab is selected");
    assert!(notice.contains("Late form opened"), "{notice}");
}

/// A form opened behind the current document that turns field highlighting on gets it at
/// once, and so does the next document: only requests that act on the current document (a
/// print, a save, a message) wait for its tab.
#[test]
fn a_background_forms_highlight_request_applies_at_once() {
    let mut h = harness(&[3]);
    // Highlighting is on by default: start from a user who turned it off.
    h.state_mut().apply_settings(&pdfcraft_ui_egui::settings::import_json(r#"{"highlight_fields": false}"#).0);
    h.state_mut().views[0].session.highlight_fields = false;
    h.steps(1);
    h.deliver("late-form.pdf", pdfcraft_xfa::fixtures::shell(&pdfcraft_xfa::fixtures::layout_ready_template()));
    h.steps(2);
    assert_eq!(h.state().active, Some(0), "it opened behind the current document");
    assert!(h.state().views[1].session.highlight_fields, "the background form is highlighted");
    assert!(!h.state().views[0].session.highlight_fields, "the current document is left as it was");
    assert_eq!(h.state().settings_snapshot().behavior.highlight_fields, Some(true), "the next document opens highlighted");
}

/// Embedded bytes and the PDF's original /UF name stay independent of the Save suggestion.
fn attachment_fixture() -> Vec<u8> {
    attachment_pdf("invoice\u{202e}fdp.exe", b"hello notes")
}

/// A one-page PDF with one embedded file whose /UF name is `name`.
fn attachment_pdf(name: &str, data: &[u8]) -> Vec<u8> {
    attachment_pdf_with("", name, data)
}

/// [`attachment_pdf`] with `catalog` (say a `/Collection`) added to its catalog; the embedded
/// file's key in the name tree is `notes.txt`.
fn attachment_pdf_with(catalog: &str, name: &str, data: &[u8]) -> Vec<u8> {
    let uf = std::iter::once(0xfeffu16).chain(name.encode_utf16()).map(|c| format!("{c:04X}")).collect::<String>();
    let objs: [Vec<u8>; 5] = [
        format!("<< /Type /Catalog /Pages 2 0 R {catalog} /Names << /EmbeddedFiles << /Names [(notes.txt) 5 0 R] >> >> >>").into_bytes(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> >>".to_vec(),
        [format!("<< /Type /EmbeddedFile /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat(),
        format!("<< /Type /Filespec /F (notes.txt) /UF <{uf}> /EF << /F 4 0 R >> >>").into_bytes(),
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
    out.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    out
}

struct AttachmentDir(std::path::PathBuf);

impl AttachmentDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let path = std::env::temp_dir().join(format!("pdfcraft-attachment-save-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("creating attachment Save test directory: {error}"),
            }
        }
        panic!("no unused attachment Save test directory after 128 attempts");
    }
}

impl Drop for AttachmentDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn attachment_save_preserves_bytes_metadata_and_selected_destination() {
    if crate::support::skip_without_glyphs("attachment_save_preserves_bytes_metadata_and_selected_destination", "en", "user chosen 資料.bin") {
        return;
    }
    let dir = AttachmentDir::new();
    let chosen = dir.0.join("user chosen 資料.bin");
    let original = attachment_fixture();
    let mut h = harness(&[]);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "attachment.pdf", None, original.clone()).unwrap();
    h.steps(2);
    let id = h.state().views[0].id;
    let raw_name = "invoice\u{202e}fdp.exe";
    let index = h.state().session.get(id).unwrap().info.attachments.iter().position(|a| a.name == raw_name).unwrap();
    let ctx_h = h.ctx.clone();
    h.state_mut().attachment_action(&ctx_h, id, index, false);
    h.answer(Picked::Paths(vec![chosen.clone()]));
    assert_eq!(h.files.file(&chosen).as_deref(), Some(b"hello notes".as_slice()));
    let doc = h.state().session.get(id).unwrap();
    assert_eq!(doc.info.attachments[index].name, raw_name);
    assert_eq!(doc.bytes.as_ref(), &original);
    assert_eq!(h.files.written(), vec![chosen.clone()], "only the chosen destination was written");
    let ctx_h = h.ctx.clone();
    h.state_mut().attachment_action(&ctx_h, id, index, false);
    h.answer(Picked::Cancelled);
    assert_eq!(h.files.written(), vec![chosen], "cancel did not write anything");
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0, "the scripted file service must not fall back to native writes");
    let doc = h.state().session.get(id).unwrap();
    assert_eq!(doc.info.attachments[index].name, raw_name);
    assert_eq!(doc.bytes.as_ref(), &original);
}

/// Holds the native picker at the host boundary but writes through the real filesystem, so the
/// production callbacks can attach an actual NTFS alternate data stream.
#[cfg(windows)]
struct DiskWrites(Arc<ScriptedFiles>);

#[cfg(windows)]
impl craft::host::Files for DiskWrites {
    fn pick(&self, request: craft::host::PickRequest) -> craft::host::PickId {
        self.0.pick(request)
    }

    fn save(&self, request: craft::host::PickRequest, bytes: Vec<u8>) -> craft::host::PickId {
        self.0.save(request, bytes)
    }

    fn can_pick(&self) -> bool {
        self.0.can_pick()
    }

    fn browser_saves(&self) -> bool {
        self.0.browser_saves()
    }

    fn take_answer(&self, id: craft::host::PickId) -> Option<Picked> {
        self.0.take_answer(id)
    }

    fn forget(&self, id: craft::host::PickId) {
        self.0.forget(id);
    }

    fn pending_pick(&self) -> Option<craft::host::PendingPick> {
        self.0.pending_pick()
    }

    fn read(&self, path: &std::path::Path) -> Result<Vec<u8>, craft::host::FileError> {
        craft::host::NoPickFiles::default().read(path)
    }

    fn write(&self, path: &std::path::Path, bytes: &[u8], intent: craft::host::WriteIntent) -> Result<bool, craft::host::FileError> {
        craft::host::NoPickFiles::default().write(path, bytes, intent)
    }

    fn last_folder(&self, purpose: &str) -> Option<std::path::PathBuf> {
        self.0.last_folder(purpose)
    }
}

/// Windows: `path`'s `Zone.Identifier` stream, when it has one.
#[cfg(windows)]
fn zone_of(path: &std::path::Path) -> Option<Vec<u8>> {
    std::fs::read(format!("{}:Zone.Identifier", path.display())).ok()
}

/// Windows: a saved attachment keeps the Mark-of-the-Web of the PDF it came from, and gets the
/// Internet zone when that PDF has none or isn't a file (#3990).
#[cfg(windows)]
#[test]
fn a_saved_attachment_carries_the_documents_zone() {
    let dir = AttachmentDir::new();
    let mail = dir.0.join("from mail.pdf");
    std::fs::write(&mail, attachment_fixture()).unwrap();
    let zone = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://mail.example/invoice.pdf\r\n";
    std::fs::write(format!("{}:Zone.Identifier", mail.display()), zone).unwrap();
    let local = dir.0.join("local.pdf");
    std::fs::write(&local, attachment_fixture()).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut h = rig_with_file_service(&[], files.clone(), Arc::new(DiskWrites(files)));
    let ctx = h.ctx.clone();
    let opened = [(Some(&mail), zone), (Some(&local), pdfcraft_platform::zone::INTERNET_ZONE), (None, pdfcraft_platform::zone::INTERNET_ZONE)];
    for (i, (path, expected)) in opened.into_iter().enumerate() {
        h.state_mut().open_bytes(&ctx, &format!("doc{i}.pdf"), path.map(|p| p.to_string_lossy().into_owned()), attachment_fixture()).unwrap();
        h.steps(2);
        let id = h.state().views.last().unwrap().id;
        let chosen = dir.0.join(format!("saved{i}.exe"));
        h.state_mut().attachment_action(&ctx, id, 0, false);
        h.answer(Picked::Paths(vec![chosen.clone()]));
        assert_eq!(std::fs::read(&chosen).unwrap(), b"hello notes");
        assert_eq!(zone_of(&chosen).as_deref(), Some(expected.as_bytes()), "document {i}");
    }
}

/// Windows: a PDF attachment opened in a tab, by the reader or as the document a portfolio
/// presents first, keeps the Mark-of-the-Web of the document it came from, so what Split, Extract
/// and Save As write from that tab carries it, or the Internet zone when the document has none
/// (#7888).
#[cfg(windows)]
#[test]
fn files_written_from_an_attachments_tab_carry_the_documents_zone() {
    let dir = AttachmentDir::new();
    let zone = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://mail.example/outer.pdf\r\n";
    let outer = attachment_pdf("inner.pdf", &fixture(2));
    let mail = dir.0.join("from mail.pdf");
    std::fs::write(&mail, &outer).unwrap();
    std::fs::write(format!("{}:Zone.Identifier", mail.display()), zone).unwrap();
    let local = dir.0.join("local.pdf");
    std::fs::write(&local, &outer).unwrap();
    // A portfolio opens the document its `/Collection /D` names in a tab on its own.
    let portfolio = attachment_pdf_with("/Collection << /D (notes.txt) >>", "inner.pdf", &fixture(2));
    let mailed_portfolio = dir.0.join("portfolio from mail.pdf");
    std::fs::write(&mailed_portfolio, &portfolio).unwrap();
    std::fs::write(format!("{}:Zone.Identifier", mailed_portfolio.display()), zone).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut h = rig_with_file_service(&[], files.clone(), Arc::new(DiskWrites(files)));
    let parents =
        [(&mail, &outer, zone, false), (&local, &outer, pdfcraft_platform::zone::INTERNET_ZONE, false), (&mailed_portfolio, &portfolio, zone, true)];
    for (i, (parent, bytes, expected, presents)) in parents.into_iter().enumerate() {
        let ctx = h.ctx.clone();
        let tabs = h.state().views.len();
        h.state_mut().open_bytes(&ctx, &format!("outer{i}.pdf"), Some(parent.to_string_lossy().into_owned()), bytes.clone()).unwrap();
        h.steps(4);
        if !presents {
            let parent_id = h.state().views.last().unwrap().id;
            h.state_mut().attachment_action(&ctx, parent_id, 0, true);
            h.steps(2);
        }
        assert_eq!(h.state().views.len(), tabs + 2, "parent {i}: the attachment opens as a tab");
        assert_eq!(h.state().active, Some(tabs + 1), "parent {i}: the attachment's tab is in front");
        let written_into = |folder: &std::path::Path| std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>();

        let split = dir.0.join(format!("split{i}"));
        std::fs::create_dir(&split).unwrap();
        h.state_mut().split_active(&ctx, &pdfcraft_ui_egui::SplitPlan::By(pdfcraft_engine::SplitBy::PageCount(1)));
        h.answer(Picked::Paths(vec![split.clone()]));
        let parts = written_into(&split);
        assert_eq!(parts.len(), 2, "parent {i}: two split parts, got {parts:?}");
        for part in &parts {
            assert_eq!(zone_of(part).as_deref(), Some(expected.as_bytes()), "parent {i}: Split wrote {part:?}");
        }

        let extract = dir.0.join(format!("extract{i}"));
        std::fs::create_dir(&extract).unwrap();
        open_extract(&mut h, Extract { separate: true, ..Default::default() });
        confirm_extract(&mut h);
        h.answer(Picked::Paths(vec![extract.clone()]));
        let pages = written_into(&extract);
        assert!(!pages.is_empty(), "parent {i}: Extract wrote nothing");
        for page in &pages {
            assert_eq!(zone_of(page).as_deref(), Some(expected.as_bytes()), "parent {i}: Extract wrote {page:?}");
        }

        // The tab has no file of its own, so its first save asks where.
        let saved = dir.0.join(format!("inner-saved{i}.pdf"));
        assert!(!h.state_mut().save_active(&ctx, pdfcraft_ui_egui::SaveTarget::As), "parent {i}: Save As awaits the picker");
        h.answer(Picked::Saved { path: saved.clone(), file_type: None });
        assert!(saved.is_file(), "parent {i}: Save As wrote the tab");
        assert_eq!(zone_of(&saved).as_deref(), Some(expected.as_bytes()), "parent {i}: Save As");
    }
}

/// Windows: the zone an attachment's tab recorded goes when the tab closes its document, so the
/// record doesn't outlive it (#7888).
#[cfg(windows)]
#[test]
fn closing_an_attachments_tab_forgets_its_zone() {
    let mut h = harness(&[]);
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "outer.pdf", None, attachment_pdf("inner.pdf", &fixture(1))).unwrap();
    h.steps(4);
    let parent = h.state().views.last().unwrap().id;
    h.state_mut().attachment_action(&ctx, parent, 0, true);
    h.steps(2);
    let tab = h.state().views.len() - 1;
    let inner = h.state().views[tab].id;
    assert_ne!(inner, parent, "the attachment opens as a tab of its own");
    assert!(h.state().attachment_zone(inner).is_some(), "the attachment's tab records a zone");

    h.state_mut().close_tab(tab);
    h.steps(1);
    assert!(h.state().session.get(inner).is_none(), "closing the tab closes its document");
    assert!(h.state().attachment_zone(inner).is_none(), "the closed document's zone is forgotten");
}

/// Windows: the folder picker doesn't stop the app, so an attachment's tab can close while Split
/// or Extract waits for its folder; the files then written still carry the tab's zone (#7888).
#[cfg(windows)]
#[test]
fn files_written_after_an_attachments_tab_closes_carry_its_zone() {
    let dir = AttachmentDir::new();
    let zone = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://mail.example/outer.pdf\r\n";
    let outer = attachment_pdf("inner.pdf", &fixture(2));
    let mail = dir.0.join("from mail.pdf");
    std::fs::write(&mail, &outer).unwrap();
    std::fs::write(format!("{}:Zone.Identifier", mail.display()), zone).unwrap();
    let files = Arc::new(ScriptedFiles::held());
    let mut h = rig_with_file_service(&[], files.clone(), Arc::new(DiskWrites(files)));
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "outer.pdf", Some(mail.to_string_lossy().into_owned()), outer).unwrap();
    h.steps(4);
    let parent = h.state().views.last().unwrap().id;
    for writer in ["split", "extract"] {
        h.state_mut().attachment_action(&ctx, parent, 0, true);
        h.steps(2);
        let tab = h.state().active.unwrap();
        assert_ne!(h.state().views[tab].id, parent, "{writer}: the attachment's tab is in front");
        if writer == "split" {
            h.state_mut().split_active(&ctx, &pdfcraft_ui_egui::SplitPlan::By(pdfcraft_engine::SplitBy::PageCount(1)));
        } else {
            open_extract(&mut h, Extract { separate: true, ..Default::default() });
            confirm_extract(&mut h);
        }
        h.state_mut().close_tab(tab);
        h.steps(1);
        assert!(h.state().views.iter().all(|v| v.id == parent), "{writer}: only the parent's tab is left");

        let folder = dir.0.join(writer);
        std::fs::create_dir(&folder).unwrap();
        h.answer(Picked::Paths(vec![folder.clone()]));
        let written = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>();
        assert!(!written.is_empty(), "{writer}: the pick still writes once the tab is closed");
        for file in &written {
            assert_eq!(zone_of(file).as_deref(), Some(zone.as_bytes()), "{writer} wrote {file:?}");
        }
    }
}

/// Every file the host's file service wrote anywhere, once each, sorted: the writes go through it, not to disk.
fn files_written(h: &Rig) -> Vec<std::path::PathBuf> {
    let mut out = h.files.written();
    out.sort();
    out.dedup();
    out
}

#[test]
fn files_written_from_an_attachment_tab_stay_inside_the_chosen_folder() {
    let dir = AttachmentDir::new();
    let absolute = dir.0.join("elsewhere").join("x.pdf").to_string_lossy().into_owned();
    for name in ["../../x.pdf", absolute.as_str()] {
        let out = dir.0.join("a").join("b").join("out");
        std::fs::create_dir_all(&out).unwrap();
        let mut h = harness(&[]);
        let ctx_h = h.ctx.clone();
        h.state_mut().open_bytes(&ctx_h, "outer.pdf", None, attachment_pdf(name, &fixture(2))).unwrap();
        h.steps(2);
        let id = h.state().views[0].id;
        let ctx_h = h.ctx.clone();
        h.state_mut().attachment_action(&ctx_h, id, 0, true);
        h.steps(2);
        assert_eq!(h.state().views.len(), 2, "{name}: the attachment opens as a tab");
        let ctx_h = h.ctx.clone();
        h.state_mut().split_active(&ctx_h, &pdfcraft_ui_egui::SplitPlan::By(pdfcraft_engine::SplitBy::PageCount(1)));
        h.answer(Picked::Paths(vec![out.clone()]));
        let written = files_written(&h);
        assert_eq!(written.len(), 2, "{name}: two split parts, got {written:?}");
        assert!(written.iter().all(|p| p.parent() == Some(out.as_path())), "{name}: {written:?}");
        // Extract writes page 1 under the name Split gave it.
        open_extract(&mut h, Extract { separate: true, ..Default::default() });
        confirm_extract(&mut h);
        h.answer(Picked::Paths(vec![out.clone()]));
        assert!(support::shown_notice(&h).is_some(), "{name}: Extract reports what it wrote");
        assert_eq!(files_written(&h), written, "{name}");
        std::fs::remove_dir_all(dir.0.join("a")).unwrap();
    }
}

fn emf_le(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn emf_record(out: &mut Vec<u8>, kind: u32, fields: &[u8]) {
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&u32::try_from(8 + fields.len()).unwrap().to_le_bytes());
    out.extend_from_slice(fields);
}

/// A synthetic EMF, 100 x 50 mm, holding a red rectangle and then `extra` records.
fn synthetic_emf(extra: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    emf_record(&mut body, 0x27, &emf_le(&[1, 0, 0x0000_00FF, 0]));
    emf_record(&mut body, 0x25, &emf_le(&[1]));
    emf_record(&mut body, 0x2B, &emf_le(&[100, 100, 500, 300]));
    for (kind, fields) in extra {
        emf_record(&mut body, *kind, fields);
    }
    let mut h = emf_le(&[0, 0, 999, 499, 0, 0, 9_999, 4_999]);
    h.extend_from_slice(b" EMF");
    h.extend_from_slice(&0x0001_0000u32.to_le_bytes());
    h.extend_from_slice(&u32::try_from(108 + body.len() + 20).unwrap().to_le_bytes());
    h.extend_from_slice(&(3 + u32::try_from(extra.len()).unwrap()).to_le_bytes());
    h.extend_from_slice(&[8, 0, 0, 0]);
    h.extend_from_slice(&[0; 12]);
    for v in [1000u32, 1000, 100, 100, 0, 0, 0, 100_000, 100_000] {
        h.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::new();
    emf_record(&mut out, 1, &h);
    out.extend_from_slice(&body);
    emf_record(&mut out, 0x0E, &emf_le(&[0, 16, 20]));
    out
}

fn emf_doc_bytes(app: &PdfCraftApp) -> Vec<u8> {
    let (_, id) = app.active_ids().unwrap();
    app.session.get(id).unwrap().bytes.to_vec()
}

fn emf_undo_label(app: &PdfCraftApp) -> Option<String> {
    let (_, id) = app.active_ids().unwrap();
    app.session.get(id).unwrap().can_undo().map(|l| l.to_string())
}

/// Run `command`, answer its picker with a file called `name` that `write` fills, and give back
/// the rig, with the scratch folder the file was in.
fn pick_emf_with(command: &str, name: &str, write: impl FnOnce(&std::path::Path)) -> (Rig, std::path::PathBuf) {
    let dir = scratch("emf");
    let file = dir.join(name);
    write(&file);
    let mut h = harness(&[3]);
    assert!(h.execute(command));
    h.steps(2);
    h.answer(Picked::Paths(vec![file]));
    (h, dir)
}

fn pick_emf(command: &str, name: &str, bytes: &[u8]) -> (Rig, std::path::PathBuf) {
    pick_emf_with(command, name, |f| std::fs::write(f, bytes).unwrap())
}

#[test]
fn add_emf_draws_on_the_current_page_in_one_undo_step() {
    let before = emf_doc_bytes(harness(&[3]).state());
    let (mut h, dir) = pick_emf("edit.emf", "mark.emf", &synthetic_emf(&[]));
    assert!(emf_doc_bytes(h.state()).len() > before.len(), "the drawing is in the document");
    assert_eq!(pages(h.state(), 0), 3, "a drawing on a page adds no page");
    assert_eq!(emf_undo_label(h.state()).as_deref(), Some("Add EMF drawing"));
    let said = support::shown_notice(&h).expect("the user is told it was added");
    assert!(said.contains("mark.emf") && said.contains("page 1") && !said.contains("Not drawn"), "{said}");
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    assert_ne!(emf_undo_label(h.state()).as_deref(), Some("Add EMF drawing"), "one undo takes the whole drawing back");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn insert_emf_adds_a_page_the_size_of_the_drawing_after_the_current_page() {
    let (mut h, dir) = pick_emf("page.insert_emf", "mark.emf", &synthetic_emf(&[]));
    assert_eq!(pages(h.state(), 0), 4);
    let (_, id) = h.state().active_ids().unwrap();
    let info = &h.state().session.get(id).unwrap().info;
    assert!(info.pages[1].width > info.pages[0].width && info.pages[1].height < info.pages[0].height, "page 2 is the drawing's own size");
    assert_eq!(emf_undo_label(h.state()).as_deref(), Some("Insert EMF page"));
    assert!(support::shown_notice(&h).is_some_and(|s| s.contains("as page 2")));
    let ctx = h.ctx.clone();
    h.state_mut().undo(&ctx);
    assert_eq!(pages(h.state(), 0), 3);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn undoing_and_redoing_an_emf_drawing_restores_the_document_exactly() {
    let mut h = harness(&[3]);
    let before = emf_doc_bytes(h.state());
    let dir = scratch("emf-undo");
    let file = dir.join("mark.emf");
    std::fs::write(&file, synthetic_emf(&[])).unwrap();
    for command in ["edit.emf", "page.insert_emf"] {
        assert!(h.execute(command));
        h.steps(2);
        h.answer(Picked::Paths(vec![file.clone()]));
        let after = emf_doc_bytes(h.state());
        assert_ne!(after, before, "{command}: the drawing is in the document");
        let ctx = h.ctx.clone();
        h.state_mut().undo(&ctx);
        assert_eq!(emf_doc_bytes(h.state()), before, "{command}: undo gives back the document byte for byte");
        h.state_mut().redo(&ctx);
        assert_eq!(emf_doc_bytes(h.state()), after, "{command}: redo draws it again");
        h.state_mut().undo(&ctx);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_drawing_with_unknown_records_still_goes_in_and_says_what_was_left_out() {
    let emf = synthetic_emf(&[(0x4000, vec![0; 8]), (0x4001, vec![0; 8])]);
    let (h, dir) = pick_emf("edit.emf", "odd.emf", &emf);
    assert_eq!(emf_undo_label(h.state()).as_deref(), Some("Add EMF drawing"), "the rest of the drawing is added");
    let said = support::shown_notice(&h).expect("the user is told");
    assert!(said.contains("odd.emf") && said.contains("Not drawn") && said.contains("(2)"), "{said}: names what was left out and how many");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_emf_picked_in_the_browser_is_used_from_its_bytes() {
    let mut h = harness(&[3]);
    assert!(h.execute("page.insert_emf"));
    h.steps(2);
    h.answer(Picked::Contents(vec![("web.emf".into(), synthetic_emf(&[]))]));
    assert_eq!(pages(h.state(), 0), 4);
    let mut h = harness(&[3]);
    assert!(h.execute("edit.emf"));
    h.steps(2);
    h.answer(Picked::Contents(vec![("web.emf".into(), b"not a drawing".to_vec())]));
    assert_eq!(emf_undo_label(h.state()), None);
    assert!(support::shown_notice(&h).is_some_and(|s| s.contains("web.emf")));
}

#[test]
fn an_empty_broken_or_huge_emf_changes_nothing_and_says_why() {
    for name in ["empty.emf", "broken.emf", "huge.emf", "cut-short.emf"] {
        let (h, dir) = pick_emf_with("edit.emf", name, |f| match name {
            "broken.emf" => std::fs::write(f, b"this is not a metafile at all").unwrap(),
            // Starts like an EMF and stops in the header.
            "cut-short.emf" => std::fs::write(f, &synthetic_emf(&[])[..60]).unwrap(),
            // A sparse file past the limit: refused unread.
            "huge.emf" => std::fs::File::create(f).unwrap().set_len(65 << 20).unwrap(),
            _ => std::fs::write(f, b"").unwrap(),
        });
        assert_eq!(emf_undo_label(h.state()), None, "{name}: the document is unchanged");
        assert_eq!(pages(h.state(), 0), 3, "{name}: no page was added");
        let said = support::shown_notice(&h).unwrap_or_default();
        let words = match name {
            "empty.emf" => "is empty",
            "huge.emf" => "too large",
            _ => "not a readable EMF drawing",
        };
        assert!(said.contains(name) && said.contains(words), "{name}: the user is told why, in plain words: {said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn an_emf_missing_its_end_record_is_added_and_the_message_says_it_is_cut_short() {
    let whole = synthetic_emf(&[]);
    // The last record is the 20-byte end of file: without it the file stops after its shape.
    let (h, dir) = pick_emf("edit.emf", "partial.emf", &whole[..whole.len() - 20]);
    assert_eq!(emf_undo_label(h.state()).as_deref(), Some("Add EMF drawing"));
    let said = support::shown_notice(&h).unwrap_or_default();
    assert!(said.contains("partial.emf") && said.contains("cut short"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_broken_emf_is_refused_as_a_page_too() {
    let (h, dir) = pick_emf("page.insert_emf", "broken.emf", b"nothing here");
    assert_eq!(pages(h.state(), 0), 3);
    assert_eq!(emf_undo_label(h.state()), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancelling_the_emf_picker_changes_nothing() {
    let mut h = harness(&[3]);
    for command in ["edit.emf", "page.insert_emf"] {
        assert!(h.execute(command));
        h.steps(2);
        h.answer(Picked::Cancelled);
        assert_eq!(emf_undo_label(h.state()), None, "{command}");
    }
}

#[test]
fn a_document_that_forbids_changes_refuses_an_emf_drawing() {
    let dir = scratch("emf-locked");
    let file = dir.join("mark.emf");
    std::fs::write(&file, synthetic_emf(&[])).unwrap();
    let mut h = harness(&[]);
    let mut doc = pdfcraft_cos::Document::open(Arc::new(fixture(3))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: 0b0100,
        encrypt_metadata: true,
        seed: [5; 32],
    })
    .unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, "locked.pdf", None, pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()).unwrap();
    h.steps(2);
    for command in ["edit.emf", "page.insert_emf"] {
        if h.execute(command) {
            h.steps(2);
            h.answer(Picked::Paths(vec![file.clone()]));
            let said = support::shown_notice(&h).unwrap_or_default();
            assert!(!said.is_empty() && !said.starts_with("Added"), "{command}: a refused drawing says so and is not reported as added: {said:?}");
        }
        assert_eq!(pages(h.state(), 0), 3, "{command}: no page was added");
        assert_eq!(emf_undo_label(h.state()), None, "{command}: nothing was drawn");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
