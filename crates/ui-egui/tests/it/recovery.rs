//! Autosave and crash recovery: a session is "crashed" by dropping the app without a clean
//! quit, and a new session must offer, recover or discard what was autosaved.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{AppInfo, Host, ManualJobs, Picked, ScriptedFiles, Wake};
use craft::platform::autosave::RecoveryStore;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use pdfcraft_engine::{Edit, NewAnnotation, NoteIcon, Shape, Style};
use pdfcraft_ui_egui::{AppServices, ExtractOptions, FilePurpose, PdfCraftApp};

fn fixture(n: usize) -> Vec<u8> {
    let mut objs: Vec<String> = vec!["<< /Type /Catalog /Pages 2 0 R >>".into()];
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 4 + 2 * i)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")));
    objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
    for i in 0..n {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        let body = format!("BT /F1 24 Tf 20 150 Td (Confidential {}) Tj ET", i + 1);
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

/// A recovery folder of this test's own, empty.
fn folder(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-recovery-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Snapshot files (the copy and its sidecar), not the running instances' lock files.
fn files_in(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|d| d.flatten().filter(|e| e.path().extension().and_then(std::ffi::OsStr::to_str) != Some("lock")).count())
        .unwrap_or(0)
}

/// The path of the file with `extension` in `dir`.
fn file_with(dir: &Path, extension: &str) -> PathBuf {
    std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().and_then(|x| x.to_str()) == Some(extension)).unwrap()
}

/// What the harness drives: the app's host services.
struct Rig {
    files: Arc<ScriptedFiles>,
    jobs: Arc<ManualJobs>,
}

/// An app with recovery in `dir`, built through the host the way the application builds it.
fn new_app(dir: &Path) -> (PdfCraftApp, Rig) {
    new_app_copying(dir, craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::SystemClipboard::new()))
}

/// [`new_app`] over `clipboard`.
fn new_app_copying(dir: &Path, clipboard: craft::platform::clipboard::Clipboard) -> (PdfCraftApp, Rig) {
    let files = Arc::new(ScriptedFiles::new());
    let jobs = Arc::new(ManualJobs::new());
    let info = AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };
    let host = Host::builder(info).jobs(jobs.clone()).files(files.clone()).build();
    let wake = Wake::none();
    let (intake, _) = craft::platform::open::FileIntake::new(wake.clone());
    let watch = craft::platform::watch::FileWatch::new(wake.clone());
    // A recovery folder turns autosave and recovery on.
    let services = AppServices::new(wake, clipboard, Some(dir.to_path_buf()), None, intake, watch);
    let mut app = PdfCraftApp::with_host(Arc::new(host), services);
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    (app, Rig { files, jobs })
}

fn harness_of(app: PdfCraftApp) -> Harness<'static, PdfCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        app
    });
    h.run_steps(4);
    h
}

/// Steps the harness, running the background jobs, until `done` holds.
fn settle(h: &mut Harness<'static, PdfCraftApp>, rig: &Rig, what: &str, done: impl Fn(&PdfCraftApp) -> bool) {
    for _ in 0..400 {
        rig.jobs.run_all();
        h.step();
        if done(h.state()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{what} never happened");
}

/// A session that edits a document, autosaves, and then "crashes" (is dropped).
fn crashed_session(dir: &Path, bytes: Vec<u8>, password: Option<&str>, path: Option<&str>) {
    let (app, rig) = new_app(dir);
    let mut h = harness_of(app);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "work.pdf", path.map(str::to_string), bytes).unwrap();
    if let Some(pw) = password {
        // The open is queued: the prompt comes when the worker finds the document locked.
        settle(&mut h, &rig, "the password prompt", |app| app.password_prompt.is_some());
        h.submit_password(Some(pw.to_string()));
    }
    settle(&mut h, &rig, "the document opening", |app| app.views.len() == 1);
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::DeletePages { pages: vec![0] }));
    h.state_mut().autosave_now();
    // Dropped without a clean quit: the recovery entry stays.
}

/// What a store opened after the crash lists.
fn leftovers(dir: &Path) -> Vec<craft::platform::autosave::RecoveryEntry> {
    RecoveryStore::open(dir).unwrap().leftovers()
}

/// The label of the question's "don't save" button on this platform.
fn dont_save() -> &'static str {
    // craft-libs fixes the buttons' words on every platform (`DialogWords::unsaved_dont_save`); literal here as the catalog's English.
    "Don't Save"
}

#[test]
fn a_crashed_session_is_offered_and_recovered_unsaved() {
    let dir = folder("recover");
    crashed_session(&dir, fixture(3), None, Some("/docs/work.pdf"));
    assert_eq!(leftovers(&dir).len(), 1);
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    h.get_by_role_and_label(Role::Dialog, "Recover Unsaved Work");
    h.get_by_label_contains("work.pdf");
    h.get_by_label("Recover").click();
    settle(&mut h, &rig, "recovered document", |app| app.views.len() == 1);
    let app = h.state();
    let doc = app.session.get(app.views[0].id).unwrap();
    assert!(doc.dirty, "recovered changes are unsaved");
    assert_eq!(doc.path.as_deref(), Some("/docs/work.pdf"), "the original path is kept, as what Save offers (#3923)");
    assert_eq!(doc.info.pages.len(), 2, "the edit survived the crash");
    assert_eq!(files_in(&dir), 2, "the entry stays until the document is saved or closed");
}

#[test]
fn discarding_removes_the_autosaves() {
    let dir = folder("discard");
    crashed_session(&dir, fixture(2), None, None);
    let (app, _rig) = new_app(&dir);
    let mut h = harness_of(app);
    h.get_by_label("Discard").click();
    h.run_steps(3);
    assert!(h.state().views.is_empty());
    assert_eq!(files_in(&dir), 0);
}

#[test]
fn saving_or_closing_clears_the_entry_and_nothing_is_written_for_clean_documents() {
    let dir = folder("save");
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "a.pdf", None, fixture(2)).unwrap();
    settle(&mut h, &rig, "the document opening", |app| app.views.len() == 1);
    h.state_mut().autosave_now();
    assert_eq!(files_in(&dir), 0, "no changes, no autosave");
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.state_mut().autosave_now();
    assert_eq!(files_in(&dir), 2);
    let out = std::env::temp_dir().join(format!("pdfcraft-recovery-saved-{}.pdf", std::process::id()));
    rig.files.queue(Picked::Saved { path: out.clone(), file_type: None });
    let ctx_h = h.ctx.clone();
    h.state_mut().save_active(&ctx_h, pdfcraft_ui_egui::SaveTarget::InPlace);
    settle(&mut h, &rig, "the save clearing the entry", |_| files_in(&dir) == 0);
    // Edit again, autosave, then close and discard.
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.state_mut().autosave_now();
    assert_eq!(files_in(&dir), 2);
    h.state_mut().close_tab(0);
    assert_eq!(files_in(&dir), 0, "closed: nothing to recover");
    let _ = std::fs::remove_file(out);
}

/// Whether any recovery snapshot in `dir` holds `text`, in its bytes or in a decoded stream.
fn snapshot_holds(dir: &Path, text: &[u8]) -> bool {
    let found = |data: &[u8]| data.windows(text.len()).any(|w| w == text);
    let copies = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "pdf"));
    copies.filter_map(|p| std::fs::read(p).ok()).any(|bytes| {
        found(&bytes)
            || pdfcraft_cos::Document::open(Arc::new(bytes)).is_ok_and(|doc| {
                doc.scan_objects().any(|(_, o)| matches!(&*o, pdfcraft_cos::Object::Stream(st) if st.decoded().is_ok_and(|d| found(&d))))
            })
    })
}

/// Applying redactions replaces the recovery snapshot at once: the one autosaved before still holds
/// what the marks covered, until the next autosave, and for good after a crash.
#[test]
fn applying_redactions_replaces_the_recovery_snapshot_at_once() {
    let dir = folder("redact");
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "a.pdf", None, fixture(1)).unwrap();
    settle(&mut h, &rig, "the document opening", |app| app.views.len() == 1);
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: 90 }));
    h.state_mut().autosave_now();
    assert!(snapshot_holds(&dir, b"Confidential"), "the autosave before the redaction holds the page's text");
    // Redact pages: the current page, then apply.
    assert!(h.execute("redact.mark"));
    h.run_steps(2);
    h.execute("redact.pages");
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    h.execute("redact.apply");
    h.run_steps(2);
    h.get_by_label("Apply").click();
    h.run_steps(4);
    assert!(!snapshot_holds(&dir, b"Confidential"), "a recovery snapshot still holds the redacted text");
    assert_eq!(files_in(&dir), 2, "the redacted document is autosaved in its place");
}

/// An autosave that could not be written leaves the document due, so the next one writes it.
/// Renewing the snapshot after a redaction removes the old one first, so nothing else is left.
#[cfg(unix)]
#[test]
fn a_failed_autosave_is_written_by_the_next_one() {
    let dir = folder("retry");
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    let ctx_h = h.ctx.clone();
    h.state_mut().open_bytes(&ctx_h, "a.pdf", None, fixture(1)).unwrap();
    settle(&mut h, &rig, "the document opening", |app| app.views.len() == 1);
    let ctx_h = h.ctx.clone();
    assert!(h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: 90 }));
    // A file where the folder belongs: the folder can't be made, so nothing can be written.
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, b"").unwrap();
    h.state_mut().autosave_now();
    assert!(dir.is_file(), "the folder can't be made");
    std::fs::remove_file(&dir).unwrap();
    h.state_mut().autosave_now();
    assert_eq!(files_in(&dir), 2, "the snapshot that failed is written by the next autosave");
}

#[test]
fn quitting_cleanly_leaves_nothing_behind() {
    let dir = folder("quit");
    let (mut app, rig) = new_app(&dir);
    app.open_bytes(&egui::Context::default(), "q.pdf", None, fixture(2)).unwrap();
    let mut h = harness_of(app);
    settle(&mut h, &rig, "the document opening", |app| app.views.len() == 1);
    let ctx_h = h.ctx.clone();
    h.state_mut().apply_edit(&ctx_h, Edit::RotatePages { pages: vec![0], degrees: 90 });
    h.state_mut().autosave_now();
    assert_eq!(files_in(&dir), 2);
    // The window's close → the question → "Don't Save" → the app closes and the autosave is removed.
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    h.run_steps(2);
    h.get_by_label(dont_save()).click();
    h.run_steps(6);
    assert!(h.state().views.is_empty());
    assert_eq!(files_in(&dir), 0);
}

/// `bytes` protected with an open password (AES-256).
fn encrypted(bytes: Vec<u8>, password: &str) -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(bytes)).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: password,
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: true,
        seed: [2; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

/// Types `password` into the password prompt and submits it.
fn type_password(h: &mut Harness<'static, PdfCraftApp>, password: &str) {
    // The prompt is laid out in the pass after the one that set it.
    for _ in 0..10 {
        if h.query_by_role_and_label(Role::PasswordInput, "Password").is_some() {
            break;
        }
        h.run_steps(1);
    }
    let field = h.get_by_role_and_label(Role::PasswordInput, "Password");
    field.focus();
    field.type_text(password);
    h.run_steps(2);
    h.key_press(Key::Enter);
}

/// Check that an encrypted document is autosaved without plaintext and recovered only after the
/// password is entered.
#[test]
fn encrypted_documents_are_autosaved_encrypted_and_recovered_with_the_password() {
    let dir = folder("encrypted");
    crashed_session(&dir, encrypted(fixture(2), "pw"), Some("pw"), None);
    let entry = leftovers(&dir).remove(0);
    assert!(entry.meta.protected);
    let saved = std::fs::read(&entry.path).unwrap();
    assert!(!String::from_utf8_lossy(&saved).contains("Confidential"), "no plaintext on disk");
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    h.get_by_label_contains("Password-protected");
    h.get_by_label("Recover").click();
    settle(&mut h, &rig, "recovery password prompt", |app| app.password_prompt.is_some());
    type_password(&mut h, "pw");
    settle(&mut h, &rig, "unlocked recovery", |app| app.views.len() == 1);
    let app = h.state();
    let d = app.session.get(app.views[0].id).unwrap();
    assert!(d.dirty);
    assert_eq!(d.info.pages.len(), 1);
}

/// #813: cancelling the password prompt of a recovered snapshot must not hand its path and
/// recovery entry to the next encrypted document that is unlocked (Save would then overwrite
/// the snapshot's original file and delete the snapshot).
#[test]
fn a_cancelled_recovery_password_does_not_attach_to_the_next_unlocked_document() {
    let dir = folder("cancelled");
    crashed_session(&dir, encrypted(fixture(2), "pw-a"), Some("pw-a"), Some("/docs/A.pdf"));
    assert_eq!(leftovers(&dir).len(), 1);
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    h.get_by_label("Recover").click();
    settle(&mut h, &rig, "recovery password prompt", |app| app.password_prompt.is_some());
    // The new modal registers its layer before its controls become interactive.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.query_by_label("Cancel").is_none_or(|node| node.accesskit_node().is_disabled()) {
        h.step();
        assert!(std::time::Instant::now() < deadline, "the password Cancel button did not become enabled");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert!(h.state().password_prompt.is_none());
    assert!(h.state().views.is_empty());

    let app = h.state_mut();
    app.open_bytes(&egui::Context::default(), "B.pdf", Some("/docs/B.pdf".into()), encrypted(fixture(1), "pw-b")).unwrap();
    settle(&mut h, &rig, "B's password prompt", |app| app.password_prompt.is_some());
    h.submit_password(Some("pw-b".into()));
    settle(&mut h, &rig, "unlocked B", |app| app.views.len() == 1);
    let app = h.state();
    let b = app.session.get(app.views[0].id).unwrap();
    assert_eq!(b.path.as_deref(), Some("/docs/B.pdf"), "B keeps its own path");
    assert!(!b.dirty, "B is clean: it is not the recovered document");
    assert_eq!(files_in(&dir), 2, "A's snapshot is still in the store");
    h.run_steps(3);
    assert!(h.query_by_label("Recover").is_some(), "and on offer again");

    // Closing B (clean, so no prompt) must not remove A's snapshot either.
    h.execute("file.close");
    h.run_steps(3);
    assert!(h.state().views.is_empty());
    assert_eq!(files_in(&dir), 2, "A's snapshot survives closing B");
}

#[test]
fn missing_or_corrupt_metadata_recovers_the_snapshot_without_an_original_path() {
    for case in ["missing", "corrupt"] {
        let dir = folder(case);
        crashed_session(&dir, fixture(3), None, Some("original.pdf"));
        let entry = leftovers(&dir).remove(0);
        let saved = std::fs::read(&entry.path).unwrap();
        let sidecar = file_with(&dir, "json");
        match case {
            "missing" => std::fs::remove_file(&sidecar).unwrap(),
            _ => std::fs::write(&sidecar, b"{ not json").unwrap(),
        }
        let (app, rig) = new_app(&dir);
        let mut h = harness_of(app);
        h.get_by_label("Recover").click();
        settle(&mut h, &rig, "recovery without valid metadata", |app| app.views.len() == 1);
        let app = h.state();
        let doc = app.session.get(app.views[0].id).unwrap();
        assert!(doc.dirty);
        assert_eq!(doc.path, None, "{case}");
        assert_eq!(doc.info.pages.len(), 2, "the edit survived missing metadata: {case}");
        assert_eq!(std::fs::read(&entry.path).unwrap(), saved, "{case}");
        // The damaged sidecar was replaced with metadata for the recovered snapshot.
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(file_with(&dir, "json")).unwrap()).unwrap();
        assert!(json.get("original").is_none_or(serde_json::Value::is_null), "{case}");
        assert!(json.get("name").is_some(), "{case}");
    }
}

/// Check that an encrypted snapshot without metadata still asks for its password and is recovered without
/// rewriting its bytes.
#[test]
fn an_encrypted_snapshot_without_metadata_still_requires_its_password() {
    let dir = folder("encrypted-orphan");
    crashed_session(&dir, encrypted(fixture(2), "pw"), Some("pw"), Some("original.pdf"));
    let entry = leftovers(&dir).remove(0);
    let saved = std::fs::read(&entry.path).unwrap();
    std::fs::remove_file(file_with(&dir, "json")).unwrap();
    let (app, rig) = new_app(&dir);
    let mut h = harness_of(app);
    h.get_by_label("Recover").click();
    settle(&mut h, &rig, "orphan recovery password prompt", |app| app.password_prompt.is_some());
    assert!(h.state().views.is_empty());
    type_password(&mut h, "pw");
    settle(&mut h, &rig, "unlocked orphan recovery", |app| app.views.len() == 1);
    let app = h.state();
    let doc = app.session.get(app.views[0].id).unwrap();
    assert!(doc.dirty);
    assert_eq!(doc.path, None);
    assert_eq!(doc.info.pages.len(), 1);
    assert_eq!(std::fs::read(&entry.path).unwrap(), saved, "recovery must not rewrite encrypted bytes");
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(file_with(&dir, "json")).unwrap()).unwrap();
    assert_eq!(json["protected"], true, "the replacement metadata records that the snapshot is encrypted");
}

/// Open `bytes` in a tab of their own, with `password` when they ask for one.
fn open(h: &mut Harness<'static, PdfCraftApp>, rig: &Rig, name: &str, bytes: Vec<u8>, password: Option<&str>) {
    let tabs = h.state().views.len();
    let ctx = h.ctx.clone();
    h.state_mut().open_bytes(&ctx, name, None, bytes).unwrap();
    if let Some(password) = password {
        settle(h, rig, "the password prompt", |app| app.password_prompt.is_some());
        h.submit_password(Some(password.into()));
    }
    settle(h, rig, "the document opening", |app| app.views.len() > tabs);
}

/// A clipboard of this test's own, not the system's.
fn own_clipboard() -> craft::platform::clipboard::Clipboard {
    craft::platform::clipboard::Clipboard::new(crate::support::RecordingClipboard::default())
}

/// A session autosaving into `dir`, with a clipboard of its own and `secret.pdf` open: opened with
/// its password when `protected`.
fn session_with_source(dir: &Path, protected: bool) -> (Harness<'static, PdfCraftApp>, Rig) {
    let (app, rig) = new_app_copying(dir, own_clipboard());
    let mut h = harness_of(app);
    let source = if protected { encrypted(fixture(1), "pw") } else { fixture(1) };
    open(&mut h, &rig, "secret.pdf", source, protected.then_some("pw"));
    crate::support::settle_held(&mut h, &rig.jobs);
    (h, rig)
}

/// Autosave, crash, and list what the session left: each document's name, and whether its copy
/// needs a password.
fn autosaved(mut h: Harness<'static, PdfCraftApp>, dir: &Path) -> Vec<(String, bool)> {
    h.state_mut().autosave_now();
    drop(h);
    let names = leftovers(dir).into_iter().map(|e| (e.meta.name, e.meta.protected)).collect();
    let _ = std::fs::remove_dir_all(dir);
    names
}

/// Whether `name` is among `names`, in plain text.
fn plain(names: &[(String, bool)], name: &str) -> bool {
    names.iter().any(|(n, protected)| n == name && !protected)
}

/// Add a note to tab `i`'s first page, active from now on, and select it.
fn add_note(h: &mut Harness<'static, PdfCraftApp>, i: usize) {
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.active = Some(i);
    let shape = Shape::Note { at: [100.0, 100.0], icon: NoteIcon::Comment };
    let style = Style::default_for(&shape);
    let note = NewAnnotation { page: 0, shape, style, contents: format!("Note {i}"), author: String::new() };
    assert!(app.apply_edit(&ctx, Edit::AddAnnotation(note)));
    app.views[i].session.comments.select_only((0, 0));
}

/// [`add_note`], and copy it.
fn copy_note(h: &mut Harness<'static, PdfCraftApp>, i: usize) {
    add_note(h, i);
    assert!(h.state_mut().copy_selected_comments(i));
}

/// How many comments tab `i`'s document has.
fn comments_in(h: &Harness<'static, PdfCraftApp>, i: usize) -> usize {
    h.state().session.get(h.state().views[i].id).unwrap().info.annotations.len()
}

/// Content of a PDF opened or unlocked with a non-empty password isn't encrypted once it leaves
/// that document: Extract pages (also from such an extract or after the permissions password),
/// Summarize comments, Combine, an attachment opened in its own tab, pages pasted elsewhere after
/// their tab closed, a PDF created from copied pages, comments pasted into another document. None
/// of these is autosaved. From an unprotected PDF, each is. An edited plain document in the same
/// store is autosaved every time, so an empty store can't pass for an exclusion.
#[test]
fn content_of_a_protected_pdf_is_not_autosaved_in_plain_text() {
    let mut leaks = Vec::new();
    for protected in [true, false] {
        for how in ["extract", "summary", "combine", "re-extract", "unlock", "attachment", "paste", "clipboard", "comments"] {
            let tag = format!("{how}-{protected}");
            let dir = folder(&format!("made-{tag}"));
            let (app, rig) = new_app_copying(&dir, own_clipboard());
            let mut h = harness_of(app);
            let ctx = h.ctx.clone();
            // No open password; the permissions password is entered once it is open.
            let by_owner = matches!(how, "unlock" | "paste");
            let open_password = if by_owner { "" } else { "pw" };
            let source = if protected { encrypted(fixture(2), open_password) } else { fixture(2) };
            if how == "combine" {
                let files = vec![("secret.pdf".into(), source), ("plain.pdf".into(), fixture(1))];
                h.state_mut().use_files(&ctx, FilePurpose::Combine, files);
                if protected {
                    assert!(h.state_mut().combine_unlock_rows(&[0], "pw"), "{tag}");
                }
                h.state_mut().combine_staged(&ctx);
            } else {
                open(&mut h, &rig, "secret.pdf", source, (protected && !by_owner).then_some("pw"));
                let id = h.state().views[0].id;
                if protected && by_owner {
                    h.state_mut().session.unlock(id, "owner").unwrap();
                }
                match how {
                    "summary" => {
                        add_note(&mut h, 0);
                        h.state_mut().summarize_comments();
                    }
                    "attachment" => {
                        let app = h.state_mut();
                        let inner = Edit::AddAttachment { name: "inner.pdf".into(), bytes: fixture(1), description: None, mime: None };
                        assert!(app.apply_edit(&ctx, inner), "{tag}");
                        app.attachment_action(&ctx, id, 0, true);
                        settle(&mut h, &rig, "the attachment opening", |app| app.views.len() == 2);
                        assert!(h.state_mut().apply_edit(&ctx, Edit::RotatePages { pages: vec![0], degrees: 90 }), "{tag}");
                    }
                    "paste" => {
                        h.state_mut().copy_pages(&ctx, false);
                        h.state_mut().close_tab(0);
                        open(&mut h, &rig, "plain.pdf", fixture(1), None);
                        h.state_mut().paste_pages(&ctx);
                    }
                    "clipboard" => {
                        h.state_mut().copy_pages(&ctx, false);
                        h.execute("create.clipboard");
                    }
                    "comments" => {
                        copy_note(&mut h, 0);
                        open(&mut h, &rig, "plain.pdf", fixture(1), None);
                        assert!(h.state_mut().paste_comments(&ctx, 1, None, Some((0, [100.0, 100.0]))), "{tag}");
                    }
                    _ => h.state_mut().extract_selection(&ctx, ExtractOptions::default()),
                }
                if how == "re-extract" {
                    h.state_mut().extract_selection(&ctx, ExtractOptions::default());
                    assert_eq!(h.state().views.len(), 3, "{tag}: the second extract opened");
                }
            }
            let app = h.state();
            let (name, dirty) = app.views.last().and_then(|v| app.session.get(v.id)).map(|d| (d.name.clone(), d.dirty)).unwrap_or_default();
            assert!(dirty && name != "secret.pdf", "{tag}: the document holding the content is open and unsaved ({name})");
            open(&mut h, &rig, "control.pdf", fixture(1), None);
            assert!(h.state_mut().apply_edit(&ctx, Edit::RotatePages { pages: vec![0], degrees: 90 }), "{tag}");
            let names = autosaved(h, &dir);
            assert!(plain(&names, "control.pdf"), "{tag}: the control document has no snapshot");
            if protected {
                leaks.extend(names.iter().filter(|(n, encrypted)| !encrypted && n != "control.pdf").map(|(n, _)| format!("{tag}: {n}")));
            } else {
                assert!(plain(&names, &name), "{tag}: {name} has no snapshot");
            }
        }
    }
    assert!(leaks.is_empty(), "autosaved in plain text: {leaks:?}");
}

/// Text copied in Edit a PDF from a PDF opened with its password and pasted into another document:
/// that document is not autosaved. From an unprotected PDF, it is.
#[test]
fn objects_pasted_from_a_protected_pdf_are_not_autosaved_in_plain_text() {
    for protected in [true, false] {
        let dir = folder(&format!("objects-{protected}"));
        let (mut h, rig) = session_with_source(&dir, protected);
        assert!(h.execute("edit.edit_text"));
        h.run_steps(4);
        for key in [Key::A, Key::C] {
            h.key_press_modifiers(Modifiers::COMMAND, key);
            h.run_steps(4);
        }
        let copied = h.state().object_clipboard.as_ref().expect("the objects are copied").clip().text();
        open(&mut h, &rig, "plain.pdf", fixture(1), None);
        h.state_mut().quick_tool = pdfcraft_ui_egui::QuickTool::EditText;
        crate::support::settle_held(&mut h, &rig.jobs);
        h.event(egui::Event::Paste(copied));
        h.run_steps(4);
        let app = h.state();
        assert!(app.session.get(app.views[1].id).is_some_and(|d| d.dirty), "{protected}: the objects are pasted into plain.pdf");
        let names = autosaved(h, &dir);
        assert_eq!(plain(&names, "plain.pdf"), !protected, "{protected}: {names:?}");
    }
}

/// Click the middle of tab `i`'s first page, where comments hanging on the pointer are placed.
fn click_first_page(h: &mut Harness<'static, PdfCraftApp>, i: usize) {
    let p = h.state().views[i].page_screen_rect(0).unwrap().center();
    h.hover_at(p);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Comments copied from a PDF opened with its password and hanging on the pointer in another
/// document keep their protection when other comments are copied before a click places them: the
/// document they land in is not autosaved. From an unprotected PDF, it is.
#[test]
fn comments_placed_from_a_protected_pdf_after_another_copy_are_not_autosaved() {
    for protected in [true, false] {
        let dir = folder(&format!("placed-{protected}"));
        let (mut h, rig) = session_with_source(&dir, protected);
        for name in ["plain.pdf", "other.pdf"] {
            open(&mut h, &rig, name, fixture(1), None);
            // A tab that isn't active renders nothing, so each is drawn before the next opens.
            crate::support::settle_held(&mut h, &rig.jobs);
        }
        copy_note(&mut h, 0);
        h.state_mut().active = Some(1);
        let ctx = h.ctx.clone();
        assert!(h.state_mut().paste_comments(&ctx, 1, None, None), "{protected}: the comments hang on the pointer");
        // Another document's comments are copied before the click.
        copy_note(&mut h, 2);
        h.state_mut().active = Some(1);
        crate::support::settle_held(&mut h, &rig.jobs);
        click_first_page(&mut h, 1);
        assert_eq!(comments_in(&h, 1), 1, "{protected}: the comment is placed");
        let names = autosaved(h, &dir);
        assert_eq!(plain(&names, "plain.pdf"), !protected, "{protected}: {names:?}");
        assert!(plain(&names, "other.pdf"), "{protected}: the other document is autosaved: {names:?}");
    }
}

/// Comments copied from a PDF opened with its password can come back from the system clipboard
/// with other line endings and a trailing line break: the document they are pasted into is still
/// not autosaved. From an unprotected PDF, it is.
#[test]
fn comments_pasted_back_with_other_line_endings_are_not_autosaved() {
    for protected in [true, false] {
        let dir = folder(&format!("line-endings-{protected}"));
        let (mut h, rig) = session_with_source(&dir, protected);
        open(&mut h, &rig, "plain.pdf", fixture(1), None);
        copy_note(&mut h, 0);
        let text = h.state().comment_clipboard.as_ref().map(|c| c.xfdf.replace('\n', "\r\n") + "\r\n").unwrap_or_default();
        h.state_mut().active = Some(1);
        crate::support::settle_held(&mut h, &rig.jobs);
        h.event(egui::Event::Paste(text));
        h.run_steps(3);
        if comments_in(&h, 1) == 0 {
            click_first_page(&mut h, 1);
        }
        assert_eq!(comments_in(&h, 1), 1, "{protected}: the comment is placed");
        let names = autosaved(h, &dir);
        assert_eq!(plain(&names, "plain.pdf"), !protected, "{protected}: {names:?}");
    }
}

/// Paste comments from a menu of a tab that isn't the active one (the old file's half of a
/// side-by-side comparison) pastes into that tab's document, the one the menu was allowed for, and
/// keeps it out of autosave when they come from a PDF opened with its password. From an unprotected
/// PDF, it is autosaved.
#[test]
fn comments_pasted_from_the_menu_of_another_tab_are_not_autosaved() {
    for protected in [true, false] {
        let dir = folder(&format!("menu-{protected}"));
        let (mut h, rig) = session_with_source(&dir, protected);
        for name in ["plain.pdf", "other.pdf"] {
            open(&mut h, &rig, name, fixture(1), None);
        }
        copy_note(&mut h, 0);
        let ctx = h.ctx.clone();
        h.state_mut().active = Some(2);
        assert!(h.state_mut().paste_comments(&ctx, 1, None, Some((0, [100.0, 100.0]))), "{protected}");
        assert_eq!(comments_in(&h, 1), 1, "{protected}: pasted where the menu was");
        let names = autosaved(h, &dir);
        assert!(!plain(&names, "other.pdf"), "{protected}: other.pdf took the paste: {names:?}");
        assert_eq!(plain(&names, "plain.pdf"), !protected, "{protected}: {names:?}");
    }
}

/// Comments copied from a PDF opened with its password and pasted into another PDF opened with its
/// own: that one is still autosaved, encrypted. Into one that opens without a password (its
/// permissions password entered), it is not, as its snapshot would open without one too.
#[test]
fn comments_pasted_into_a_pdf_opened_with_its_password_are_autosaved_encrypted() {
    for open_password in ["pw2", ""] {
        let dir = folder(&format!("into-protected-{}", open_password.len()));
        let (mut h, rig) = session_with_source(&dir, true);
        let asked = (!open_password.is_empty()).then_some(open_password);
        open(&mut h, &rig, "dest.pdf", encrypted(fixture(2), open_password), asked);
        if open_password.is_empty() {
            let id = h.state().views[1].id;
            h.state_mut().session.unlock(id, "owner").unwrap();
        }
        copy_note(&mut h, 0);
        let ctx = h.ctx.clone();
        h.state_mut().active = Some(1);
        assert!(h.state_mut().paste_comments(&ctx, 1, None, Some((0, [100.0, 100.0]))), "{open_password:?}");
        let names = autosaved(h, &dir);
        assert!(names.iter().all(|(_, encrypted)| *encrypted), "{open_password:?}: autosaved in plain text: {names:?}");
        let dest = names.iter().any(|(name, _)| name == "dest.pdf");
        assert_eq!(dest, !open_password.is_empty(), "{open_password:?}: dest.pdf autosaved: {names:?}");
    }
}
