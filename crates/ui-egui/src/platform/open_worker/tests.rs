//! The open pipeline through the app: every open runs as a job on a `ManualJobs` queue, so a test
//! holds a document's preparation, looks at the window while it waits, and releases it with
//! `run_next`. Pickers are held `ScriptedFiles` picks answered as a user would, and prompts are
//! found on screen by their buttons.
//!
//! PLAN: the password dialog's labels ("Password", "Open", "Cancel") and the link prompt's "Allow"
//! are assumed.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use craft::automation::{ControlChannel, ControlRequest};
use craft::host::{AppInfo, Host, ManualJobs, Picked, ScriptedFiles, Wake};
use craft::platform::clipboard::{Clipboard, SystemClipboard};
use craft::platform::open::{FileIntake, IntakeSender};
use craft::platform::watch::FileWatch;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

use crate::canvas::PageDisplay;
use crate::{AppServices, PdfCraftApp};

fn fixture(pages: usize) -> Vec<u8> {
    fixture_with(pages, "")
}

/// [`fixture`] with more entries in its catalog.
fn fixture_with(pages: usize, catalog: &str) -> Vec<u8> {
    let mut objects = vec![format!("<< /Type /Catalog /Pages 2 0 R {catalog} >>")];
    let kids = (0..pages).map(|page| format!("{} 0 R", 4 + 2 * page)).collect::<Vec<_>>().join(" ");
    objects.push(format!("<< /Type /Pages /Kids [{kids}] /Count {pages} /MediaBox [0 0 200 300] >>"));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for page in 0..pages {
        objects.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * page));
        let body = format!("BT /F1 24 Tf 20 150 Td (Page {}) Tj ET", page + 1);
        objects.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()));
    }
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
    bytes
}

fn encrypted_fixture() -> Vec<u8> {
    let mut session = pdfcraft_engine::Session::new();
    let id = session.open("secret.pdf", None, Arc::new(fixture(2)), None).expect("open the synthetic PDF");
    session
        .apply(id, pdfcraft_engine::Edit::Protect(pdfcraft_engine::Protection { open_password: Some("tool-password".into()), ..Default::default() }))
        .expect("encrypt the synthetic PDF");
    session.save_bytes(id).expect("write the encrypted synthetic PDF").as_ref().clone()
}

/// A synthetic input file in the temp folder, removed on drop.
struct TempFile(std::path::PathBuf);

impl TempFile {
    fn new(case: &str, extension: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("pdfcraft-open-tool-{}-{case}.{extension}", std::process::id()));
        std::fs::write(&path, bytes).expect("write the synthetic input");
        Self(path)
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }

    fn name(&self) -> String {
        self.0.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The app in a window, with its held jobs and picks, the OS intake and the control channel.
struct Rig {
    h: Harness<'static, PdfCraftApp>,
    jobs: Arc<ManualJobs>,
    files: Arc<ScriptedFiles>,
    intake: IntakeSender,
    control: Sender<ControlRequest>,
}

impl Rig {
    /// The app with `existing.pdf` (three pages) open.
    fn new() -> Self {
        let jobs = Arc::new(ManualJobs::new());
        let files = Arc::new(ScriptedFiles::held());
        let (control, rx) = std::sync::mpsc::channel();
        let (intake, sender) = FileIntake::new(Wake::none());
        let parts = Mutex::new(Some((rx, intake)));
        let (host_jobs, host_files) = (jobs.clone(), files.clone());
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            {
                let (rx, intake) = parts.lock().expect("setup slot").take().expect("built once");
                let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "0" })
                    .jobs(host_jobs.clone())
                    .files(host_files.clone())
                    .build();
                let clipboard = Clipboard::new(SystemClipboard::new());
                let services = AppServices::new(Wake::none(), clipboard, None, None, intake, FileWatch::new(Wake::none()).inline());
                let mut app = PdfCraftApp::with_host(Arc::new(host), services);
                app.set_option(&cc.egui_ctx, "language", "en").expect("language preference");
                app.attach_control(ControlChannel::new(rx), None);
                app.open_bytes(&egui::Context::default(), "existing.pdf", None, fixture(3)).expect("existing document");
                app
            }
        });
        h.run_steps(3);
        // The host's queue also carries the page text layers the window asks for; they finish first, so that the
        // oldest waiting job in a test is the open it holds.
        for _ in 0..2 {
            jobs.run_all();
            h.run_steps(2);
        }
        Self { h, jobs, files, intake: sender, control }
    }

    /// The app with no document open.
    fn empty() -> Self {
        let mut rig = Self::new();
        rig.h.state_mut().close_tab(0);
        rig.h.run_steps(2);
        rig
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let (request, reply) = ControlRequest::new(method, params);
        self.control.send(request).expect("the control channel is open");
        for _ in 0..5 {
            self.h.step();
            if let Ok(reply) = reply.try_recv() {
                return reply.get("result").cloned().unwrap_or(reply);
            }
        }
        panic!("{method} was not answered while a job was held");
    }

    /// Runs the next open, including any unrelated host jobs queued ahead of it, and shows its result.
    fn release(&mut self) {
        let finished = self.h.state().opens.counts().finished;
        for _ in 0..100 {
            assert!(self.jobs.run_next(), "an open job is waiting");
            if self.h.state().opens.counts().finished > finished {
                self.h.run_steps(2);
                return;
            }
        }
        panic!("the open job did not finish");
    }

    fn tabs(&self) -> usize {
        self.h.state().views.len()
    }

    fn has_doc(&self, name: &str) -> bool {
        self.h.state().session.docs().iter().any(|doc| doc.name == name)
    }

    fn active_name(&self) -> Option<String> {
        let app = self.h.state();
        app.active_ids().and_then(|(_, id)| app.session.get(id)).map(|doc| doc.name.clone())
    }

    fn export_open(&self) -> bool {
        crate::export_ui::open_kind(self.h.state()).is_some()
    }

    /// Whether a notice on screen says `text`.
    fn notice_says(&self, text: &str) -> bool {
        use egui_kittest::kittest::NodeT as _;
        self.h.query_all_by_label_contains(text).any(|node| {
            let card = node.accesskit_node();
            matches!(card.role(), egui::accesskit::Role::Label | egui::accesskit::Role::Status | egui::accesskit::Role::Alert)
                && card.children().next().is_some()
        })
    }

    fn password_dialog(&self) -> bool {
        self.h.query_all_by_label("Password").next().is_some()
    }

    fn press(&mut self, label: &str) {
        self.h.get_all_by_label(label).last().unwrap_or_else(|| panic!("no {label} button on screen")).click();
        self.h.run_steps(2);
    }

    /// Types `password` into the dialog and presses Open; the retry waits for `release`.
    fn enter_password(&mut self, password: &str) {
        self.h.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Password").focus();
        self.h.run_steps(1);
        self.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        self.h.run_steps(1);
        self.h.get_by_role_and_label(egui::accesskit::Role::PasswordInput, "Password").type_text(password);
        self.h.run_steps(1);
        self.press("Open");
    }

    /// Picks the tool `command`, which asks for its file, and answers the picker with `file`.
    fn choose(&mut self, command: &str, file: &TempFile) {
        let ctx = self.h.ctx.clone();
        self.h.state_mut().run_command(&ctx, command);
        self.h.run_steps(2);
        assert!(self.files.answer(Picked::Paths(vec![file.0.clone()])).is_some(), "the picker is open");
        self.h.run_steps(2);
    }

    fn layout_of(&self, name: &str) -> Option<(PageDisplay, bool)> {
        let app = self.h.state();
        app.views.iter().find(|v| app.session.get(v.id).is_some_and(|d| d.name == name)).map(|v| (v.view.display, v.view.continuous))
    }
}

#[test]
fn open_prepare_keeps_control_and_existing_tabs_live_until_atomic_commit() {
    let mut rig = Rig::new();
    let file = TempFile::new("control", "pdf", &fixture(2));
    let reply = rig.request("ui.open", json!({ "path": file.path() }));
    assert_eq!(reply["pending"], true);
    assert_eq!(rig.jobs.waiting(), 1);
    let opening_label = format!("Opening {}…", file.name());
    assert_eq!(rig.h.state().opening_notice.as_ref().map(|notice| notice.label.as_str()), Some(opening_label.as_str()));
    rig.h.run_steps(1);
    assert!(rig.notice_says(&opening_label));
    if crate::i18n::needs_catalogs() {
        let language = std::mem::replace(&mut rig.h.state_mut().language, "ja".into());
        rig.h.run_steps(1);
        let japanese_label = format!("{} を開いています…", file.name());
        assert_eq!(rig.h.state().opening_notice.as_ref().map(|notice| notice.label.as_str()), Some(japanese_label.as_str()));
        rig.h.state_mut().language = language;
        rig.h.run_steps(1);
    }
    assert_eq!(rig.h.state().opening_notice.as_ref().map(|notice| notice.label.as_str()), Some(opening_label.as_str()));

    let state = rig.request("ui.state", json!({}));
    assert_eq!(state["documents"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["documents"][0]["name"], "existing.pdf");
    assert_eq!(state["pending_opens"].as_array().map(Vec::len), Some(1));
    rig.request("ui.command", json!({ "id": "page.insert_blank" }));
    let app = rig.h.state();
    assert_eq!(app.session.get(app.views[0].id).expect("existing tab").info.pages.len(), 4);
    assert_eq!(rig.tabs(), 1, "prepared state is not visible in the session");

    rig.release();
    let app = rig.h.state();
    assert_eq!(app.views.len(), 2, "one prepared document commits exactly once");
    assert_eq!(app.session.get(app.views[1].id).expect("new tab").info.pages.len(), 2);
    assert_eq!(app.active, Some(1));
    assert!(app.opening_notice.is_none(), "the opening notice clears after commit");
    assert!(!rig.notice_says(&opening_label), "the opening notice is no longer visible");
}

/// Picking a file for a tool must carry the tool through native preparation; another file
/// opened while it is pending must not become the tool's source.
fn chosen_tool_runs_after_preparation(extension: &str, bytes: Vec<u8>) {
    let mut rig = Rig::empty();
    let file = TempFile::new("pending", extension, &bytes);
    rig.choose("export.text", &file);
    assert_eq!(rig.tabs(), 0);
    assert!(!rig.export_open(), "the tool cannot run before its document exists");
    let ctx_h = rig.h.ctx.clone();
    rig.h.state_mut().open_bytes(&ctx_h, "other.pdf", None, fixture(3)).expect("another document opens while preparation is held");
    let other = rig.h.state().active_ids().expect("the other document is active").1;
    rig.release();
    let app = rig.h.state();
    let source = app.active_ids().expect("the chosen file becomes active").1;
    assert_ne!(source, other);
    assert_eq!(app.views.len(), 2, "the chosen file commits once and retains the other document");
    assert_eq!(app.session.get(other).expect("the other document is retained").info.pages.len(), 3);
    assert!(!app.session.get(other).expect("the other document is retained").dirty);
    let chosen = app.session.get(source).expect("the tool's source exists");
    if extension == "pdf" {
        assert_eq!(chosen.path.as_deref(), Some(file.path().as_str()));
        assert_eq!(chosen.info.pages.len(), 2);
        assert_eq!(chosen.bytes.as_slice(), bytes.as_slice(), "the selected PDF's contents are retained");
    } else {
        assert!(chosen.dirty && chosen.path.is_none(), "conversion produces a new unsaved PDF");
        assert_eq!(chosen.info.pages.len(), 1);
    }
    assert!(rig.export_open(), "the chosen Export tool runs after its source commits");
    assert!(rig.h.state().session.docs().len() == 2);
}

#[test]
fn a_chosen_tool_runs_on_its_file_only_after_native_preparation_commits() {
    chosen_tool_runs_after_preparation("pdf", fixture(2));
}

#[test]
fn a_chosen_tool_runs_on_converted_text_only_after_native_preparation_commits() {
    chosen_tool_runs_after_preparation("txt", b"Synthetic text input for the selected export tool".to_vec());
}

#[test]
fn a_chosen_tool_survives_wrong_password_retry_and_runs_after_unlock() {
    let mut rig = Rig::empty();
    let file = TempFile::new("encrypted-retry", "pdf", &encrypted_fixture());
    rig.choose("export.text", &file);
    rig.release();
    assert!(rig.password_dialog());
    assert!(rig.tabs() == 0 && !rig.export_open());

    rig.enter_password("wrong-password");
    assert!(!rig.export_open(), "the tool waits for authentication to succeed");
    rig.release();
    assert!(rig.password_dialog(), "the wrong password is reported by the dialog coming back");
    assert!(rig.h.query_by_label_contains("Incorrect password").is_some());
    assert!(rig.tabs() == 0 && !rig.export_open());

    rig.enter_password("tool-password");
    assert!(!rig.export_open());
    rig.release();
    assert!(!rig.password_dialog());
    assert_eq!(rig.tabs(), 1);
    assert_eq!(rig.active_name(), Some(file.name()));
    assert!(rig.export_open(), "the chosen tool survives the wrong-password retry");
}

#[test]
fn cancelling_a_chosen_tools_picker_or_password_never_runs_it_on_another_document() {
    let mut rig = Rig::empty();
    let ctx = rig.h.ctx.clone();
    rig.h.state_mut().run_command(&ctx, "export.text");
    rig.h.run_steps(2);
    assert!(rig.files.answer(Picked::Cancelled).is_some());
    rig.h.run_steps(2);
    assert_eq!(rig.jobs.waiting(), 0);
    assert!(rig.tabs() == 0 && !rig.export_open());

    let file = TempFile::new("encrypted-cancel", "pdf", &encrypted_fixture());
    rig.choose("export.text", &file);
    rig.release();
    assert!(rig.password_dialog());
    rig.press("Cancel");
    let ctx_h = rig.h.ctx.clone();
    rig.h.state_mut().open_bytes(&ctx_h, "other.pdf", None, fixture(3)).expect("a different document opens after cancellation");
    rig.h.run_steps(3);
    assert!(!rig.password_dialog());
    assert_eq!(rig.tabs(), 1);
    assert_eq!(rig.active_name().as_deref(), Some("other.pdf"));
    assert!(!rig.export_open(), "cancelling discards the chosen tool's continuation");
}

#[test]
fn a_chosen_tool_does_not_run_when_native_preparation_rejects_the_file() {
    let mut rig = Rig::empty();
    let file = TempFile::new("invalid", "pdf", b"%PDF-1.7\nnot a PDF object graph");
    rig.choose("export.text", &file);
    rig.release();
    assert_eq!(rig.tabs(), 0);
    assert!(!rig.export_open() && !rig.password_dialog());
    // The notice's wording is the app's; only that an open failure is shown is asserted.
    assert!(rig.notice_says("Couldn't open"), "the open failure is reported");
}

#[test]
fn startup_intake_waits_for_local_authentication_and_keeps_its_own_background_password_prompt() {
    let mut rig = Rig::new();
    let ctx_h = rig.h.ctx.clone();
    rig.h.state_mut().open_bytes(&ctx_h, "local-secret.pdf", None, encrypted_fixture()).expect("the local PDF asks for its password");
    rig.h.run_steps(2);
    rig.intake.open_bytes("startup-secret.pdf".into(), Arc::from(encrypted_fixture()));
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 1, "startup bytes wait while the local prompt is answered");
    assert!(rig.password_dialog());

    rig.enter_password("tool-password");
    rig.release();
    assert_eq!(rig.active_name().as_deref(), Some("local-secret.pdf"));
    // The startup file now asks for its own password, in the background.
    rig.h.run_steps(2);
    assert!(rig.password_dialog(), "the startup file has its own prompt");
    rig.enter_password("tool-password");
    rig.release();
    assert_eq!(rig.tabs(), 3);
    assert_eq!(rig.active_name().as_deref(), Some("local-secret.pdf"), "the startup document does not take the focus");
}

#[test]
fn startup_intake_waits_through_wrong_password_retry_and_cancel_preserves_the_existing_document() {
    let mut rig = Rig::new();
    let ctx_h = rig.h.ctx.clone();
    rig.h.state_mut().open_bytes(&ctx_h, "local-secret.pdf", None, encrypted_fixture()).expect("the local PDF asks for its password");
    rig.h.run_steps(2);
    rig.enter_password("wrong-password");
    rig.intake.open_bytes("startup.pdf".into(), Arc::from(fixture(1)));
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 1, "startup bytes wait while the password is checked");

    rig.release();
    assert!(rig.password_dialog());
    assert!(rig.h.query_by_label_contains("Incorrect password").is_some());
    assert_eq!(rig.tabs(), 1, "startup bytes also wait for the user's retry or cancellation");
    rig.press("Cancel");
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 2);
    assert_eq!(rig.active_name().as_deref(), Some("existing.pdf"), "cancelling the local open leaves the startup PDF in the background");
    assert!(!rig.has_doc("local-secret.pdf"));
    assert!(rig.has_doc("startup.pdf"));
}

fn tool_runs_after_background_open(extension: &str, bytes: Vec<u8>, pages: usize) {
    let mut rig = Rig::empty();
    let file = TempFile::new("home", extension, &bytes);
    rig.choose("export.text", &file);
    assert!(rig.h.state().active.is_none());
    assert!(!rig.export_open(), "the tool waits for its document");
    rig.release();
    let app = rig.h.state();
    assert_eq!(app.views.len(), 1, "the chosen document opens once");
    assert_eq!(app.session.get(app.views[0].id).expect("chosen document").info.pages.len(), pages);
    assert!(rig.export_open(), "the chosen tool runs after preparation");
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 1);
    assert_eq!(std::fs::read(&file.0).expect("read unchanged input"), bytes);
}

#[test]
fn tool_from_home_runs_after_pdf_preparation() {
    tool_runs_after_background_open("pdf", fixture(2), 2);
}

#[test]
fn tool_from_home_runs_after_text_conversion() {
    tool_runs_after_background_open("txt", b"Synthetic document for a chosen tool".to_vec(), 1);
}

#[test]
fn a_startup_document_waits_for_an_active_document_to_prepare() {
    let mut rig = Rig::empty();
    let file = TempFile::new("startup-order", "pdf", &fixture(2));
    rig.h.state_mut().open_path(&file.path());
    rig.intake.open_bytes("startup.pdf".into(), Arc::from(fixture(1)));
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 0, "startup bytes wait for the pending active open");
    rig.release();
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 2);
    assert_eq!(rig.active_name(), Some(file.name()), "the chosen document keeps the focus");
}

#[test]
fn tool_modal_keeps_picked_recipient_when_other_open_is_ready() {
    // Both results ready in one frame, then one after the other.
    for together in [true, false] {
        let mut rig = Rig::empty();
        let (a, b) = (TempFile::new("modal-a", "pdf", &fixture(2)), TempFile::new("modal-b", "pdf", &fixture(1)));
        rig.choose("export.text", &a);
        rig.h.state_mut().open_path(&b.path());
        if together {
            rig.jobs.run_all();
            rig.h.run_steps(2);
        } else {
            rig.release();
            rig.release();
        }
        assert!(rig.export_open(), "the tool's dialog is on screen for the picked document");
        assert_eq!(rig.tabs(), 1, "the other file waits while the tool modal is open");
        assert_eq!(rig.active_name(), Some(a.name()));
        rig.press("Cancel");
        rig.h.run_steps(2);
        assert_eq!(rig.tabs(), 2, "the other file is admitted once, after Cancel");
        assert_eq!(rig.h.state().session.docs().iter().filter(|doc| doc.name == b.name()).count(), 1);
        assert!(!rig.export_open(), "the tool does not run again");
    }
}

#[test]
fn tool_password_prompt_retains_other_ready_open_through_retry() {
    let mut rig = Rig::empty();
    let (a, b) = (TempFile::new("retain-a", "pdf", &encrypted_fixture()), TempFile::new("retain-b", "pdf", &fixture(1)));
    rig.choose("export.text", &a);
    rig.h.state_mut().open_path(&b.path());
    rig.jobs.run_all();
    rig.h.run_steps(2);
    assert!(rig.password_dialog());
    assert_eq!(rig.tabs(), 0, "the other open cannot replace the visible prompt");

    rig.enter_password("wrong-password");
    rig.release();
    assert!(rig.password_dialog(), "the prompt for the picked file comes back with its error");
    assert!(!rig.has_doc(&a.name()));

    rig.enter_password("tool-password");
    rig.release();
    assert!(rig.has_doc(&a.name()));
    assert!(rig.export_open(), "the picked document gets the tool");
    rig.press("Cancel");
    rig.h.run_steps(2);
    assert_eq!(rig.h.state().session.docs().iter().filter(|doc| doc.name == b.name()).count(), 1, "the other tab is admitted once");
}

#[test]
fn tool_picker_keeps_picked_recipient_when_other_open_is_ready() {
    for cancel in [true, false] {
        let mut rig = Rig::new();
        let inserted = TempFile::new("picker-insert", "pdf", &fixture(1));
        let other = TempFile::new("picker-other", "pdf", &fixture(1));
        // The tool's second picker is out while another file finishes opening.
        rig.h.state_mut().pick_files(crate::FilePurpose::InsertPages, true);
        rig.h.run_steps(2);
        rig.h.state_mut().open_path(&other.path());
        rig.release();
        assert_eq!(rig.tabs(), 1, "a ready open waits while the picker is open");
        let answer = if cancel { Picked::Cancelled } else { Picked::Paths(vec![inserted.0.clone()]) };
        assert!(rig.files.answer(answer).is_some());
        rig.h.run_steps(3);
        assert_eq!(rig.tabs(), 2, "the other file is admitted once");
        let app = rig.h.state();
        let pages = app.session.get(app.views[0].id).expect("the picked document").info.pages.len();
        assert_eq!(pages, if cancel { 3 } else { 4 }, "the picker's answer went to the document it was asked for");
    }
}

/// A tool chosen for a file opens with it whether the file is a PDF, text, or locked.
#[test]
fn inline_tool_open_keeps_its_command_for_pdf_conversion_and_password_retry() {
    for (extension, bytes, locked) in
        [("pdf", fixture(2), false), ("txt", b"Synthetic text for the tool".to_vec(), false), ("pdf", encrypted_fixture(), true)]
    {
        let mut rig = Rig::empty();
        let file = TempFile::new("table", extension, &bytes);
        rig.choose("export.text", &file);
        rig.release();
        if locked {
            rig.enter_password("tool-password");
            rig.release();
        }
        assert_eq!(rig.tabs(), 1, "{extension} locked={locked}");
        assert!(rig.export_open(), "{extension} locked={locked}");
    }
}

#[test]
fn startup_files_wait_for_absolute_link_consent_and_preparation() {
    let target = TempFile::new("link-target", "pdf", &fixture(2));
    let escaped_target = target.path().replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
    let source = format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Annots [4 0 R] >> endobj\n\
         4 0 obj << /Type /Annot /Subtype /Link /Rect [0 0 200 300] /Border [0 0 0] /A << /S /GoToR /F ({escaped_target}) /D [0 /Fit] >> >> endobj\n\
         trailer << /Root 1 0 R >>\n%%EOF",
    );
    let mut rig = Rig::empty();
    let ctx_h = rig.h.ctx.clone();
    rig.h.state_mut().open_bytes(&ctx_h, "source.pdf", None, source.into_bytes()).expect("the source document");
    rig.h.run_steps(3);
    let page = rig.h.state().views[0].page_screen_rect(0).expect("the page is on screen");
    rig.h.event(egui::Event::PointerMoved(page.center()));
    for pressed in [true, false] {
        rig.h.event(egui::Event::PointerButton {
            pos: page.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    rig.h.run_steps(3);
    assert!(rig.h.query_by_label("Allow").is_some(), "the link asks before the file is touched");

    rig.intake.open_bytes("startup.pdf".into(), Arc::from(fixture(1)));
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 1, "startup bytes cannot replace the consent prompt");
    // The prompt defaults to Cancel, so it is approved with its own button.
    rig.press("Allow");
    assert_eq!(rig.tabs(), 1, "the approved file is still being prepared");
    rig.release();
    rig.h.run_steps(3);
    assert_eq!(rig.tabs(), 3, "the linked file opens, then the startup file");
    assert!(rig.has_doc(&target.name()));
}

#[test]
fn launch_layout_waits_for_cli_opens_and_preserves_restored_tabs() {
    // The explicit `--layout` is set before the flagged opens, or after them.
    for layout_first in [true, false] {
        let mut rig = Rig::new();
        let restored = rig.layout_of("existing.pdf").expect("the restored tab");
        let (a, b) = (TempFile::new("layout-a", "pdf", &fixture(1)), TempFile::new("layout-b", "pdf", &fixture(1)));
        if layout_first {
            rig.h.state_mut().set_launch_layout("two-page").expect("a layout");
        }
        rig.h.state_mut().open_path_with_display(&a.path(), PageDisplay::Single, false);
        rig.h.state_mut().open_path_with_display(&b.path(), PageDisplay::Single, false);
        if !layout_first {
            rig.h.state_mut().set_launch_layout("two-page").expect("a layout");
        }
        rig.release();
        assert_eq!(rig.layout_of("existing.pdf"), Some(restored), "the restored tab is not targeted");
        assert_ne!(rig.layout_of(&b.name()), Some((PageDisplay::TwoUp, false)), "the layout waits for the last flagged open");
        rig.release();
        assert_eq!(rig.layout_of(&b.name()), Some((PageDisplay::TwoUp, false)), "the last settled open gets the layout");
        assert_eq!(rig.layout_of(&a.name()), Some((PageDisplay::Single, false)));
        assert_eq!(rig.layout_of("existing.pdf"), Some(restored));
        // A later open does not inherit it.
        let c = TempFile::new("layout-c", "pdf", &fixture(1));
        rig.h.state_mut().open_path(&c.path());
        rig.release();
        assert_ne!(rig.layout_of(&c.name()), Some((PageDisplay::TwoUp, false)));
    }
}

/// A launch open that settles in full screen sets the display that leaving it brings back. Full screen that fills the
/// screen keeps its fitted page meanwhile; one that keeps the page display shows the launch's.
#[test]
fn launch_view_settled_in_full_screen_is_the_one_leaving_it_shows() {
    use craft::pages::Fit;
    let shown = |rig: &Rig, name: &str| {
        let app = rig.h.state();
        let view = app.views.iter().find(|v| app.session.get(v.id).is_some_and(|d| d.name == name)).expect("the launch tab");
        (view.view.display, view.continuous(), view.fit(), view.zoom())
    };
    let launched = (PageDisplay::Single, true, Fit::None, 1.25);
    for fill in [true, false] {
        // The file opens in full screen, or is open there already.
        for already_open in [false, true] {
            let case = format!("fill {fill}, already open {already_open}");
            let mut rig = Rig::new();
            let file = TempFile::new("launch-full-screen", "pdf", &fixture(3));
            if already_open {
                rig.h.state_mut().open_path(&file.path());
                rig.release();
            }
            let restored = rig.layout_of("existing.pdf").expect("the restored tab");
            rig.h.state_mut().full_screen_fill = fill;
            rig.h.state_mut().set_full_screen(true);
            rig.h.run_steps(2);
            rig.h.state_mut().open_launch_path(&file.path(), Some((PageDisplay::TwoUp, false)), Some(1.25));
            rig.h.state_mut().set_launch_layout("continuous").expect("a layout");
            if !already_open {
                rig.release();
            }
            rig.h.run_steps(2);
            assert!(rig.h.state().views.iter().all(|v| v.presenting()), "{case}");
            let live = shown(&rig, &file.name());
            if fill {
                assert_eq!((live.0, live.1, live.2), (PageDisplay::Single, false, Fit::Page), "{case}: the page still fills the screen");
                assert_ne!(live.3, 1.25, "{case}");
            } else {
                assert_eq!(live, launched, "{case}: full screen keeps the launch's display");
            }
            rig.h.state_mut().set_full_screen(false);
            rig.h.run_steps(2);
            assert_eq!(shown(&rig, &file.name()), launched, "{case}: after full screen");
            assert_eq!(rig.layout_of("existing.pdf"), Some(restored), "{case}: the other tab");
        }
    }
}

/// A launch naming a place in a document that is open already looks the name up after the launch zoom settles: the
/// place is shown, at the launch's zoom rather than the destination's own (#3425).
#[test]
fn launch_zoom_wins_over_a_named_destination_looked_up_later() {
    use craft::pages::Fit;
    // Page 3 is object 8. Its pages are 200 by 300 points.
    let dests = "/Dests << /point [8 0 R /XYZ 0 150 4] /area [8 0 R /FitR 60 100 140 180] /page [8 0 R /Fit] >>";
    let file = TempFile::new("launch-named", "pdf", &fixture_with(5, dests));
    let opened = || {
        let mut rig = Rig::empty();
        rig.h.state_mut().open_path(&file.path());
        rig.release();
        rig
    };
    let launch = |rig: &mut Rig, fragment: &str, zoom: Option<f32>| {
        rig.h.state_mut().open_launch_path(&format!("{}#{fragment}", file.path()), Some((PageDisplay::Single, true)), zoom);
    };
    let look_up = |rig: &mut Rig| {
        rig.jobs.run_all();
        rig.h.run_steps(4);
    };
    // The place on page 3, as fractions of it, and whether it goes to the window's middle or its top.
    for (fragment, place) in [("point", Some((0.5, false))), ("area", Some((160.0 / 300.0, true))), ("page", Some((0.0, false))), ("missing", None)] {
        for zoom in [Some(3.0), None] {
            let case = format!("{fragment}, zoom {zoom:?}");
            let mut rig = opened();
            launch(&mut rig, fragment, zoom);
            rig.h.run_steps(2);
            let view = &rig.h.state().views[0];
            assert_eq!(view.current(), 0, "{case}: the name is still being looked up");
            if zoom.is_some() {
                assert_eq!((view.fit(), view.zoom()), (Fit::None, 3.0), "{case}: the zoom doesn't wait");
            }
            look_up(&mut rig);
            let view = &rig.h.state().views[0];
            assert_eq!(view.current(), if place.is_some() { 2 } else { 0 }, "{case}");
            if zoom.is_none() {
                match fragment {
                    "point" => assert_eq!((view.fit(), view.zoom()), (Fit::None, 4.0), "{case}"),
                    "area" => assert!(view.zoom() > 3.0, "{case}: the area is fitted"),
                    "page" => assert_eq!(view.fit(), Fit::Page, "{case}"),
                    _ => assert_eq!(view.fit(), Fit::Width, "{case}"),
                }
                continue;
            }
            assert_eq!((view.fit(), view.zoom()), (Fit::None, 3.0), "{case}");
            if let Some((down, middle)) = place {
                let page = view.page_screen_rect(2).expect("page 3 on screen");
                let window = view.viewport_rect();
                let expected = if middle { window.center().y } else { window.top() };
                let at = page.top() + page.height() * down;
                // A page shown from its top keeps the gap above it.
                assert!((at - expected).abs() < 20.0, "{case}: {at} vs {expected}");
            }
        }
    }

    // A later request for another place replaces the lookup, and takes its own zoom.
    let mut rig = opened();
    launch(&mut rig, "area", Some(3.0));
    rig.h.run_steps(2);
    rig.h.state_mut().open_path(&format!("{}#point", file.path()));
    look_up(&mut rig);
    let view = &rig.h.state().views[0];
    assert_eq!((view.current(), view.zoom()), (2, 4.0), "the later request is not the launch's");

    // A zoom chosen while the name is looked up stays; the place is still shown.
    let mut rig = opened();
    launch(&mut rig, "area", Some(3.0));
    rig.h.run_steps(2);
    let ctx = rig.h.ctx.clone();
    rig.h.state_mut().set_option(&ctx, "zoom", "150").expect("a zoom");
    look_up(&mut rig);
    let view = &rig.h.state().views[0];
    assert_eq!((view.current(), view.fit(), view.zoom()), (2, Fit::None, 1.5), "the later zoom stays");

    // The tab closed meanwhile: the document opened next is left alone.
    let mut rig = opened();
    launch(&mut rig, "area", Some(3.0));
    rig.h.run_steps(2);
    rig.h.state_mut().close_tab(0);
    let other = TempFile::new("launch-named-other", "pdf", &fixture(3));
    rig.h.state_mut().open_path(&other.path());
    look_up(&mut rig);
    look_up(&mut rig);
    let view = &rig.h.state().views[0];
    assert_eq!((view.current(), view.fit()), (0, Fit::Width), "a cancelled launch changes no other tab");
}

/// Each launch file takes the launch zoom once, as it opens: it shows its place at that zoom while the others are still
/// opening, and a zoom chosen since stays however they end, in whatever order.
#[test]
fn launch_zoom_applies_to_each_file_as_it_opens() {
    use craft::host::queue::Priority;
    use craft::pages::Fit;
    let dests = "/Dests << /point [8 0 R /XYZ 0 150 4] /area [8 0 R /FitR 60 100 140 180] >>";
    let first = TempFile::new("launch-each-first", "pdf", &fixture_with(5, dests));
    let second = TempFile::new("launch-each-second", "pdf", &fixture_with(5, dests));
    let missing = std::env::temp_dir().join(format!("pdfcraft-launch-each-missing-{}.pdf", std::process::id())).to_string_lossy().into_owned();
    let placed = |rig: &Rig, name: &str, down: f32, middle: bool| {
        let app = rig.h.state();
        let view = app.views.iter().find(|v| app.session.get(v.id).is_some_and(|d| d.name == name)).expect("the launch tab");
        assert_eq!((view.current(), view.fit(), view.zoom()), (2, Fit::None, 3.0), "{name}");
        let page = view.page_screen_rect(2).expect("page 3 on screen");
        let window = view.viewport_rect();
        let (at, expected) = (page.top() + page.height() * down, if middle { window.center().y } else { window.top() });
        assert!((at - expected).abs() < 12.0, "{name}: {at} vs {expected}");
    };
    let zoom_of = |rig: &Rig, name: &str| {
        let app = rig.h.state();
        app.views.iter().find(|v| app.session.get(v.id).is_some_and(|d| d.name == name)).map(|v| (v.fit(), v.zoom()))
    };
    // The other file opens or fails, after the one with a place in it or before it.
    for fails in [false, true] {
        for reversed in [false, true] {
            for chosen in [false, true] {
                let case = format!("fails {fails}, reversed {reversed}, zoom chosen {chosen}");
                let mut rig = Rig::new();
                let restored = zoom_of(&rig, "existing.pdf");
                let other = if fails { missing.clone() } else { format!("{}#area", second.path()) };
                for path in [format!("{}#point", first.path()), other] {
                    rig.h.state_mut().open_launch_path(&path, Some((PageDisplay::Single, true)), Some(3.0));
                }
                if reversed {
                    let last = rig.h.state().pending_opens[1].token;
                    rig.h.state_mut().opens.reprioritize(|token, _| Some(if *token == last { Priority::VISIBLE } else { Priority::BACKGROUND }));
                }
                rig.release();
                rig.h.run_steps(2);
                assert_eq!(rig.h.state().pending_opens.len(), 1, "{case}: one is still opening");
                assert_eq!(rig.has_doc(&first.name()), !reversed, "{case}");
                if !reversed {
                    placed(&rig, &first.name(), 0.5, false);
                } else if !fails {
                    placed(&rig, &second.name(), 160.0 / 300.0, true);
                }
                let shown = if !reversed { Some(first.name()) } else { (!fails).then(|| second.name()) };
                if chosen && shown.is_some() {
                    let ctx = rig.h.ctx.clone();
                    rig.h.state_mut().set_option(&ctx, "zoom", "150").expect("a zoom");
                    rig.h.run_steps(2);
                }
                rig.release();
                rig.h.run_steps(2);
                assert_eq!(rig.tabs(), if fails { 2 } else { 3 }, "{case}");
                for name in [first.name(), second.name()].iter().filter(|name| rig.has_doc(name)) {
                    let expected = if chosen && shown.as_ref() == Some(name) { 1.5 } else { 3.0 };
                    assert_eq!(zoom_of(&rig, name), Some((Fit::None, expected)), "{case}: {name}");
                }
                if !chosen && (fails || reversed) {
                    placed(&rig, &first.name(), 0.5, false);
                } else if !chosen {
                    placed(&rig, &second.name(), 160.0 / 300.0, true);
                }
                assert_eq!(zoom_of(&rig, "existing.pdf"), restored, "{case}: the restored tab");
            }
        }
    }
}

#[test]
fn launch_layout_failed_or_cancelled_opens_do_not_target_existing_documents() {
    let mut rig = Rig::new();
    let restored = rig.layout_of("existing.pdf").expect("the restored tab");
    rig.h.state_mut().set_launch_layout("two-up").expect("a layout");
    // A read that fails.
    let missing = std::env::temp_dir().join(format!("pdfcraft-missing-{}.pdf", std::process::id()));
    rig.h.state_mut().open_path_with_display(&missing.to_string_lossy(), PageDisplay::Single, false);
    rig.release();
    assert_eq!(rig.layout_of("existing.pdf"), Some(restored));
    // A password prompt that is cancelled.
    rig.h.state_mut().set_launch_layout("two-up").expect("a layout");
    let locked = TempFile::new("layout-locked", "pdf", &encrypted_fixture());
    rig.h.state_mut().open_path_with_display(&locked.path(), PageDisplay::Single, false);
    rig.release();
    assert!(rig.password_dialog());
    rig.press("Cancel");
    assert_eq!(rig.layout_of("existing.pdf"), Some(restored), "a cancelled open never targets an existing document");
    // A later open is not affected.
    let next = TempFile::new("layout-next", "pdf", &fixture(1));
    rig.h.state_mut().open_path(&next.path());
    rig.release();
    assert_ne!(rig.layout_of(&next.name()), Some((PageDisplay::TwoUp, false)));
}

#[test]
fn flagged_startup_opens_wait_for_password_ownership_before_the_first_frame() {
    let mut rig = Rig::empty();
    rig.h.state_mut().set_launch_layout("two-page").expect("a layout");
    let locked = TempFile::new("flag-locked", "pdf", &encrypted_fixture());
    let plain = TempFile::new("flag-plain", "pdf", &fixture(1));
    rig.h.state_mut().open_path_with_display(&locked.path(), PageDisplay::Single, false);
    // Naming the locked file again joins its open instead of queuing a second one.
    rig.h.state_mut().open_path_with_display(&locked.path(), PageDisplay::Single, false);
    rig.h.state_mut().open_path_with_display(&plain.path(), PageDisplay::Single, false);
    assert_eq!(rig.h.state().pending_opens.len(), 2);
    rig.release();
    assert!(rig.password_dialog());
    rig.release();
    assert_eq!(rig.tabs(), 0, "the flagged open waits for the password's owner");

    rig.enter_password("wrong-password");
    rig.release();
    assert!(rig.h.query_by_label_contains("Incorrect password").is_some());
    rig.enter_password("tool-password");
    rig.release();
    rig.h.run_steps(2);
    assert_eq!(rig.tabs(), 2);
    assert!(!rig.password_dialog(), "no second prompt appears");
    assert_eq!(rig.layout_of(&locked.name()), Some((PageDisplay::Single, false)));
    assert_eq!(rig.layout_of(&plain.name()), Some((PageDisplay::TwoUp, false)), "the layout lands on the last settled open");
}

#[test]
fn a_new_file_from_the_os_brings_the_window_forward_before_it_is_prepared() {
    let mut rig = Rig::new();
    let file = TempFile::new("os-open", "pdf", &fixture(2));
    rig.intake.open(vec![file.0.clone()]);
    rig.h.step();
    let commands: Vec<egui::ViewportCommand> = rig.h.output().viewport_output.values().flat_map(|output| output.commands.clone()).collect();
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)), "{commands:?}");
    #[cfg(not(target_os = "windows"))]
    assert!(commands.contains(&egui::ViewportCommand::Focus), "{commands:?}");
    #[cfg(target_os = "windows")]
    {
        assert!(!commands.contains(&egui::ViewportCommand::Focus), "{commands:?}");
        assert!(commands.contains(&egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational)), "{commands:?}");
    }
    assert_eq!(rig.tabs(), 1, "the file is still being prepared");
    rig.release();
    assert_eq!(rig.tabs(), 2);
    assert_eq!(rig.active_name(), Some(file.name()), "the new document is the selected tab");
}

/// On Windows the app raises its own window for a file from the OS: the focus command would have
/// winit press Left Alt for the whole system and fire other programs' shortcuts (#10340).
/// If the raiser misses the window, request attention without synthesizing a key.
#[cfg(target_os = "windows")]
#[test]
fn a_file_from_the_os_raises_the_window_without_the_focus_command() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for found in [true, false] {
        let mut rig = Rig::new();
        let raised = Arc::new(AtomicUsize::new(0));
        let counter = raised.clone();
        rig.h.state_mut().raise_window = Some(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            found
        }));
        let file = TempFile::new("os-raise", "pdf", &fixture(2));
        rig.intake.open(vec![file.0.clone()]);
        rig.h.step();
        let commands: Vec<egui::ViewportCommand> = rig.h.output().viewport_output.values().flat_map(|output| output.commands.clone()).collect();
        assert_eq!(raised.load(Ordering::SeqCst), 1, "the app raises its window once");
        assert!(commands.contains(&egui::ViewportCommand::Minimized(false)), "{commands:?}");
        assert!(!commands.contains(&egui::ViewportCommand::Focus), "found {found}: {commands:?}");
        let attention = egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational);
        assert_eq!(commands.contains(&attention), !found, "found {found}: {commands:?}");
    }
}

#[test]
fn a_repeated_waiting_open_keeps_the_tool_it_brings() {
    let mut rig = Rig::empty();
    let file = TempFile::new("repeat", "pdf", &fixture(2));
    let ctx = rig.h.ctx.clone();
    rig.h.state_mut().open_path_then(&ctx, &file.path(), Some("export.text"));
    rig.h.state_mut().open_path_then(&ctx, &file.path(), None);
    assert_eq!(rig.jobs.waiting(), 1, "the file opens once");
    rig.release();
    assert_eq!(rig.tabs(), 1);
    assert!(rig.export_open(), "the second open keeps the tool the first one brought");
}

/// File ▸ Open of a Word document: LibreOffice runs as a queue job, never on the frame thread,
/// and the result opens as a new, unsaved PDF. Without LibreOffice the user is told it is needed,
/// rather than that the file is a broken PDF.
#[test]
fn file_open_converts_an_office_document_on_the_worker() {
    let mut rig = Rig::empty();
    let file = TempFile::new("office", "docx", &synthetic_docx());
    rig.choose("file.open", &file);
    assert_eq!(rig.tabs(), 0, "nothing opens before the conversion finishes");
    rig.release();
    let app = rig.h.state();
    if let Some(view) = app.views.first() {
        let doc = app.session.get(view.id).expect("the converted document");
        // Named after the Word file: `<stem>.docx` opens as `<stem>.pdf`.
        assert_eq!(doc.name, format!("pdfcraft-open-tool-{}-office.pdf", std::process::id()));
        assert!(doc.path.is_none(), "the converted PDF is new and unsaved, not the .docx on disk");
    } else {
        assert!(rig.notice_says("LibreOffice, which isn't installed"), "the failure names the missing dependency");
    }
}

#[test]
fn a_command_joining_a_background_open_edits_its_pdf_and_plain_restores_stay_backgrounded() {
    for (encrypted, join_prompt, command, restore_again) in [
        (false, false, None, false),
        (false, false, Some("page.insert_blank"), false),
        (true, false, Some("page.insert_blank"), false),
        (true, true, Some("page.insert_blank"), false),
        (false, false, Some("page.insert_blank"), true),
    ] {
        let mut rig = Rig::new();
        let original = rig.h.state().active_ids().expect("existing PDF is active").1;
        let original_pages = rig.h.state().session.get(original).unwrap().info.pages.len();
        let bytes = if encrypted { encrypted_fixture() } else { fixture(2) };
        let file = TempFile::new("background-command", "pdf", &bytes);
        let destination = pdfcraft_render::RemoteDestination::Page { page: 0, view: pdfcraft_render::DestView::Top };
        rig.h.state_mut().reopen_path(&file.path(), destination, false, None);
        if join_prompt {
            rig.release();
            assert!(rig.password_dialog());
        }
        let ctx = rig.h.ctx.clone();
        if command.is_some() {
            rig.h.state_mut().open_path_then(&ctx, &file.path(), command);
        } else {
            let destination = pdfcraft_render::RemoteDestination::Page { page: 0, view: pdfcraft_render::DestView::Top };
            rig.h.state_mut().reopen_path(&file.path(), destination, false, None);
        }
        if restore_again {
            let destination = pdfcraft_render::RemoteDestination::Page { page: 0, view: pdfcraft_render::DestView::Top };
            rig.h.state_mut().reopen_path(&file.path(), destination, false, None);
        }
        if !join_prompt {
            rig.release();
        }
        if encrypted {
            assert!(rig.password_dialog());
            rig.enter_password("tool-password");
            rig.release();
        }
        let app = rig.h.state();
        let opened = app.views.iter().find(|view| app.session.get(view.id).unwrap().path.as_deref() == Some(file.path().as_str())).unwrap().id;
        let original_doc = app.session.get(original).unwrap();
        assert_eq!(original_doc.info.pages.len(), original_pages, "the existing PDF must not receive the new file's command");
        assert!(!original_doc.dirty, "the existing PDF remains unchanged");
        if command.is_some() {
            assert_eq!(app.active_ids().unwrap().1, opened, "the requested PDF becomes active before the edit");
            assert!(app.session.get(opened).unwrap().dirty, "the command edits the requested PDF");
        } else {
            assert_eq!(app.active_ids().unwrap().1, original, "command-free session restore stays in the background");
            assert!(!app.session.get(opened).unwrap().dirty);
        }
    }
}

#[test]
fn a_remote_link_joins_an_encrypted_open_and_keeps_its_destination() {
    let mut rig = Rig::empty();
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.pdf").to_string_lossy().into_owned();
    let target = dir.path().join("linked.pdf");
    std::fs::write(&target, encrypted_fixture()).unwrap();
    let ctx = rig.h.ctx.clone();
    let app = rig.h.state_mut();
    app.open_bytes(&ctx, "source.pdf", Some(source), fixture(1)).unwrap();
    let parent = app.active_ids().unwrap().1;
    // The target enters the group before a trailing unrelated tab.
    let group = app.create_tab_group("Related".into(), crate::tab_group::TabGroupColor::Blue);
    app.add_tab_to_group(0, group);
    app.open_bytes(&ctx, "unrelated.pdf", None, fixture(3)).unwrap();
    let other = app.active_ids().unwrap().1;
    app.active = Some(0);
    app.open_path_in_group(&target.to_string_lossy(), Some((group, crate::panes::Place::Main)));
    app.open_remote_link(
        parent,
        target.to_string_lossy().into_owned(),
        pdfcraft_render::RemoteDestination::Page { page: 1, view: pdfcraft_render::DestView::Top },
    );
    assert!(app.pending_remote_link.is_some());
    app.resolve_pending_remote_link(true);
    assert_eq!(app.pending_opens.len(), 1);
    rig.release();
    assert!(rig.password_dialog());
    rig.enter_password("tool-password");
    rig.release();
    let app = rig.h.state();
    assert_eq!(app.views.len(), 3);
    assert_eq!(app.active, Some(1));
    assert_eq!(app.views[1].current(), 1);
    assert_eq!(app.views[2].id, other);
    assert_eq!(app.views[2].current(), 0);
    assert!(app.pending_opens.is_empty());
}

#[test]
fn a_remote_link_still_checks_the_target_when_the_original_open_disappears() {
    let mut rig = Rig::empty();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("folder.pdf");
    std::fs::create_dir(&path).unwrap();
    let source = dir.path().join("source.pdf").to_string_lossy().into_owned();
    let ctx = rig.h.ctx.clone();
    let app = rig.h.state_mut();
    app.open_bytes(&ctx, "source.pdf", Some(source), fixture(1)).unwrap();
    let parent = app.active_ids().unwrap().1;
    app.managed_windows = true;
    // The path is reserved in another window, which cancels before the host routes this request.
    assert!(app.window_open_paths.reserve(&path.to_string_lossy()));
    app.open_remote_link(parent, path.to_string_lossy().into_owned(), pdfcraft_render::RemoteDestination::Default);
    assert!(app.pending_remote_link.is_some());
    app.resolve_pending_remote_link(true);
    let request = app.window_open_requests.pop().unwrap();
    app.accept_window_open(&ctx, request);
    rig.release();
    assert_eq!(rig.tabs(), 1);
    assert!(rig.notice_says("not a regular file"), "the fallback still uses the linked-PDF reader");
}

#[test]
fn a_portfolio_and_an_embedded_link_share_the_password_wait_and_live_edits() {
    let mut rig = Rig::new();
    let ctx = rig.h.ctx.clone();
    let app = rig.h.state_mut();
    let parent = app.active_ids().unwrap().1;
    let name = "initial.pdf".to_string();
    app.session
        .apply(parent, pdfcraft_engine::Edit::AddAttachment { name: name.clone(), bytes: encrypted_fixture(), description: None, mime: None })
        .unwrap();
    let source = app.session.get(parent).unwrap().info.attachments[0].source.clone();
    let zone = b"[ZoneTransfer]\r\nZoneId=3\r\n".to_vec();
    app.attachment_zones.insert(parent, zone.clone());
    app.portfolio_initial = Some((parent, name));
    app.present_portfolios(&ctx);
    assert!(app.password_prompt.is_some());
    app.submit_password(&ctx, Some("wrong-test-password".into()));
    let destination = pdfcraft_render::RemoteDestination::Page { page: 1, view: pdfcraft_render::DestView::Top };
    app.open_embedded_link(&ctx, parent, source.clone(), destination);
    assert!(app.password_prompt.is_none(), "a second request joins the password retry");
    rig.release();
    assert!(rig.password_dialog());
    rig.enter_password("tool-password");
    rig.release();
    let app = rig.h.state_mut();
    let (index, child) = app.active_ids().unwrap();
    assert_eq!(app.views[index].current(), 1);
    assert_eq!(app.attachment_zone(child), Some(zone.as_slice()));
    app.session.apply(child, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }).unwrap();
    app.active = Some(0);
    app.open_embedded_link(&ctx, parent, source, pdfcraft_render::RemoteDestination::Page { page: 0, view: pdfcraft_render::DestView::Top });
    assert_eq!(app.active_ids().unwrap().1, child);
    assert_eq!(app.views[index].current(), 0);
    app.active = Some(0);
    app.attachment_action(&ctx, parent, 0, true);
    assert_eq!(app.active_ids().unwrap().1, child);
    assert!(app.password_prompt.is_none());
    assert!(app.session.get(child).unwrap().dirty);
    assert_eq!(app.views.len(), 2);
}

#[test]
fn an_encrypted_attachment_keeps_its_origin_through_password_retries() {
    let mut rig = Rig::new();
    let ctx = rig.h.ctx.clone();
    let app = rig.h.state_mut();
    let parent = app.active_ids().unwrap().1;
    let bytes = encrypted_fixture();
    app.session
        .apply(parent, pdfcraft_engine::Edit::AddAttachment { name: "secret.pdf".into(), bytes: bytes.clone(), description: None, mime: None })
        .unwrap();

    app.attachment_action(&ctx, parent, 0, true);
    assert!(app.password_prompt.is_some());
    app.submit_password(&ctx, None);
    assert!(app.password_prompt.is_none());
    assert!(app.views.iter().all(|view| view.from_attachment.is_none()));

    // Opening the same bytes independently after a cancelled attachment open has no parent.
    app.open_bytes(&ctx, "independent.pdf", None, bytes).unwrap();
    app.submit_password(&ctx, Some("tool-password".into()));
    rig.release();
    let app = rig.h.state_mut();
    assert!(app.views.iter().all(|view| view.from_attachment.is_none()));
    let before = app.views.len();

    app.attachment_action(&ctx, parent, 0, true);
    app.submit_password(&ctx, Some("wrong-test-password".into()));
    rig.release();
    assert!(rig.password_dialog());
    assert_eq!(rig.tabs(), before);
    rig.enter_password("tool-password");
    rig.release();
    let app = rig.h.state_mut();
    let child = app.active_ids().unwrap().1;
    assert_eq!(app.views.len(), before + 1);
    app.attachment_action(&ctx, parent, 0, true);
    assert_eq!(app.active_ids().unwrap().1, child, "reopening the attachment focuses its existing tab");
    assert!(app.password_prompt.is_none(), "the attachment need not be unlocked again");
}

#[test]
fn commands_joining_an_open_keep_their_order_through_password_retries() {
    for (encrypted, join_prompt) in [(false, false), (true, false), (true, true)] {
        let mut rig = Rig::new();
        let original = rig.h.state().active_ids().unwrap().1;
        let original_pages = rig.h.state().session.get(original).unwrap().info.pages.len();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("queued-commands.pdf");
        let bytes = if encrypted { encrypted_fixture() } else { fixture(2) };
        let mut input = pdfcraft_engine::Session::new();
        let input_id = input.open("input.pdf", None, Arc::new(bytes.clone()), encrypted.then_some("tool-password")).unwrap();
        let input_pages = input.get(input_id).unwrap().info.pages.len();
        std::fs::write(&path, bytes).unwrap();
        let path = path.to_string_lossy().into_owned();
        let ctx = rig.h.ctx.clone();
        rig.h.state_mut().open_path_then(&ctx, &path, Some("page.insert_blank"));
        if join_prompt {
            rig.release();
            assert!(rig.password_dialog());
        }
        rig.h.state_mut().open_path_then(&ctx, &path, Some("page.insert_blank"));
        rig.h.state_mut().open_path(&path);
        rig.h.state_mut().open_path_then(&ctx, &path, Some("edit.undo"));
        if !join_prompt {
            rig.release();
        }
        if encrypted {
            assert!(rig.password_dialog());
            rig.enter_password("wrong-test-password");
            rig.release();
            assert!(rig.password_dialog(), "a wrong password keeps the requested command sequence");
            rig.enter_password("tool-password");
            rig.release();
        }
        let app = rig.h.state();
        let doc = app.session.docs().iter().find(|doc| doc.path.as_deref() == Some(path.as_str())).unwrap();
        assert_eq!(doc.info.pages.len(), input_pages + 1, "both insertions run before Undo removes only the second");
        assert!(doc.dirty);
        let original_doc = app.session.get(original).unwrap();
        assert_eq!(original_doc.info.pages.len(), original_pages);
        assert!(!original_doc.dirty, "the queued commands stay on their requested PDF");
        let opened = doc.id;
        assert!(rig.h.state_mut().execute(&ctx, "edit.redo"));
        assert_eq!(
            rig.h.state().session.get(opened).unwrap().info.pages.len(),
            input_pages + 2,
            "Redo restores the second insertion; a later edit would have cleared it"
        );
    }
}

#[test]
fn open_commands_wait_for_their_dialog_or_picker_before_closing_the_pdf() {
    for first in ["export.text", "file.open"] {
        let mut rig = Rig::new();
        let original = rig.h.state().active_ids().unwrap().1;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("operation-owner.pdf");
        std::fs::write(&path, fixture(2)).unwrap();
        let path = path.to_string_lossy().into_owned();
        let ctx = rig.h.ctx.clone();
        rig.h.state_mut().open_path_then(&ctx, &path, Some(first));
        rig.h.state_mut().open_path_then(&ctx, &path, Some("file.close"));
        rig.release();
        let owner = rig.h.state().active_ids().unwrap().1;
        assert_ne!(owner, original);
        assert!(rig.h.state().session.get(owner).is_some(), "Close must wait while the first operation owns the PDF");
        if first == "export.text" {
            assert!(rig.export_open());
            rig.press("Cancel");
        } else {
            assert!(rig.h.state().picks_pending());
            assert!(rig.files.answer(Picked::Cancelled).is_some());
        }
        rig.h.run_steps(3);
        assert!(rig.h.state().session.get(owner).is_none(), "the retained Close resumes after the operation finishes");
        assert!(rig.h.state().session.get(original).is_some(), "the other PDF remains open");
        assert!(rig.h.state().open_commands.is_empty());
    }
}

fn synthetic_docx() -> Vec<u8> {
    let mut writer = craft::zip::Writer::new();
    {
        // The package relationship tells the importer which part is the main document.
        for (name, body) in [
            (
                "[Content_Types].xml",
                "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
            ),
            (
                "_rels/.rels",
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>",
            ),
            (
                "word/document.xml",
                "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>Synthetic</w:t></w:r></w:p></w:body></w:document>",
            ),
        ] {
            writer.add(name, body.as_bytes(), craft::zip::Compression::Deflated).expect("add zip entry");
        }
    }
    writer.finish().expect("finish zip")
}

#[test]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
fn a_relative_link_is_parked_for_consent_without_being_read() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-open-relative-consent-{}", std::process::id()));
    let up_two = dir.parent().and_then(std::path::Path::parent).expect("the temp folder is at least two levels deep");
    // A rooted spec without a drive lands on the source's own root: `/` on Unix, its drive on Windows.
    let root = dir.ancestors().last().expect("an absolute temp folder has a root");
    let cases = [
        ("sub/../target.pdf", dir.join("target.pdf")),
        ("../../secret.pdf", up_two.join("secret.pdf")),
        (r"\Users\v\x.pdf", root.join("Users").join("v").join("x.pdf")),
    ];
    for (spec, resolved) in cases {
        let ctx = egui::Context::default();
        let mut app = PdfCraftApp::new(&ctx);
        app.open_bytes(&ctx, "source.pdf", Some(dir.join("source.pdf").to_string_lossy().into_owned()), fixture(1)).expect("source document");
        let source = app.views[0].id;
        app.open_remote_link(source, spec.into(), pdfcraft_render::RemoteDestination::Default);
        // `schedule_open` queues on this same call, so a read at click time would already show here.
        assert!(app.pending_opens.is_empty(), "{spec}: nothing is read before the user answers");
        assert!(app.posted_notices.is_empty(), "{spec}: the spec is not refused before the prompt");
        let pending = app.pending_remote_link.as_ref().unwrap_or_else(|| panic!("{spec}: a relative target asks first"));
        assert_eq!(pending.path, resolved, "{spec}");
    }
}

/// `C:x.pdf` is relative to the current folder of drive C. Windows resolves it next to a source on
/// that drive, so it asks first like any relative spec; elsewhere it is not a local path at all.
#[test]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
fn a_drive_relative_link_is_never_opened_without_consent() {
    let dir = std::env::temp_dir().join(format!("pdfcraft-open-drive-relative-consent-{}", std::process::id()));
    let ctx = egui::Context::default();
    let mut app = PdfCraftApp::new(&ctx);
    app.open_bytes(&ctx, "source.pdf", Some(dir.join("source.pdf").to_string_lossy().into_owned()), fixture(1)).expect("source document");
    let source = app.views[0].id;
    let drive = if cfg!(windows) { dir.to_string_lossy().chars().next().expect("a drive letter") } else { 'C' };
    app.open_remote_link(source, format!("{drive}:x.pdf"), pdfcraft_render::RemoteDestination::Default);
    assert!(app.pending_opens.is_empty(), "nothing is read before the user answers");
    #[cfg(windows)]
    assert_eq!(app.pending_remote_link.as_ref().expect("a drive-relative target asks first").path, dir.join("x.pdf"));
    #[cfg(not(windows))]
    {
        assert!(app.pending_remote_link.is_none());
        assert_eq!(app.posted_notices.len(), 1, "the spec is refused");
        let toast = format!("{:?}", app.posted_notices);
        assert!(toast.contains("only local document paths are supported"), "{toast}");
    }
}
