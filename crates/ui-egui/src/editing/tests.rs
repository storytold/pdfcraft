use super::{SaveTarget, unredacted_file_name};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::host::{AppInfo, Host, ManualJobs, Picked, ScriptedFiles, Wake};
use egui_kittest::Harness;

#[test]
fn restored_content_is_not_proposed_under_the_redacted_name() {
    assert_eq!(unredacted_file_name("contract_Redacted.pdf"), "contract.pdf");
    assert_eq!(unredacted_file_name("SCAN_Redacted.PDF"), "SCAN.PDF");
    assert_eq!(unredacted_file_name("Untitled_Redacted"), "Untitled");
    assert_eq!(unredacted_file_name("contract.pdf"), "contract.pdf");
    assert_eq!(unredacted_file_name("_Redacted.pdf"), "_Redacted.pdf");
}

/// A fresh, empty folder for one save test.
fn staging_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ui-staging-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The app on a host whose picks wait until the test answers them, in a window: the save flow
/// takes a pick's answer on a pass, as it does for the user.
fn shown_with_picks() -> (Harness<'static, crate::PdfCraftApp>, Arc<ScriptedFiles>, Arc<ManualJobs>) {
    let files = Arc::new(ScriptedFiles::held());
    let jobs = Arc::new(ManualJobs::new());
    let info = AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };
    let host = Host::builder(info).jobs(jobs.clone()).files(files.clone()).build();
    let (intake, _) = craft::platform::open::FileIntake::new(Wake::none());
    let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::EventClipboard::new(|| 0, |_| Ok(0)));
    let watch = craft::platform::watch::FileWatch::new(Wake::none()).inline();
    let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, watch);
    let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_eframe(move |cc| {
        crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
        {
            let mut app = crate::PdfCraftApp::with_host(Arc::new(host), services);
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            app
        }
    });
    h.run_steps(2);
    (h, files, jobs)
}

/// Answers the open Save picker with `path`, and lets the app take the answer on later passes and run the
/// jobs it starts for the write.
fn answer_save(h: &mut Harness<'static, crate::PdfCraftApp>, files: &ScriptedFiles, jobs: &ManualJobs, path: &Path) {
    assert!(files.answer(Picked::Saved { path: path.to_path_buf(), file_type: None }).is_some(), "a Save picker was open");
    for _ in 0..6 {
        jobs.run_all();
        h.run_steps(1);
    }
}

/// A one-page document with a proper xref table.
fn one_page_pdf() -> Vec<u8> {
    let objs =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>", "<< /Type /Page /Parent 2 0 R >>"];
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

/// #9005: a pathless host document sends the changed PDF to the page and keeps no invented path.
#[test]
fn host_save_delivers_pathless_document_and_preserves_failures() {
    use std::sync::Mutex;
    let mut app = crate::PdfCraftApp::for_unit_tests();
    let ctx = egui::Context::default();
    app.open_bytes(&ctx, "sample.pdf", None, one_page_pdf()).unwrap();
    let id = app.views[0].id;
    app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
    assert!(app.session.get(id).unwrap().dirty);
    assert_eq!(app.save_to_host(&ctx, id, "sample.pdf", SaveTarget::InPlace), None, "unhosted saves still use the browser picker");
    app.host_save = Some(Box::new(|_, _, _| Err("host rejected".into())));
    assert_eq!(app.save_to_host(&ctx, id, "sample.pdf", SaveTarget::InPlace), Some(false));
    assert!(app.session.get(id).unwrap().dirty, "a failed delivery does not mark the document saved");
    let received = Arc::new(Mutex::new(Vec::<(String, Vec<u8>, bool)>::new()));
    let sink = received.clone();
    app.host_save = Some(Box::new(move |name, bytes, as_copy| {
        sink.lock().unwrap().push((name.to_owned(), bytes.to_vec(), as_copy));
        Ok(())
    }));
    assert_eq!(app.save_to_host(&ctx, id, "sample.pdf", SaveTarget::InPlace), Some(true));
    assert!(!app.session.get(id).unwrap().dirty);
    assert!(app.session.get(id).unwrap().path.is_none(), "host delivery does not create a filesystem path");
    assert_eq!(app.save_to_host(&ctx, id, "sample.pdf", SaveTarget::As), Some(true));
    app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 });
    assert_eq!(app.save_to_host(&ctx, id, "sample.pdf", SaveTarget::Copy), Some(true));
    assert!(app.session.get(id).unwrap().dirty, "saving a copy does not mark the original saved");
    let saved = received.lock().unwrap();
    assert_eq!(saved.len(), 3);
    assert_eq!((saved[0].0.as_str(), saved[0].2, saved[1].2, saved[2].2), ("sample.pdf", false, true, true));
    let mut reopened = pdfcraft_engine::Session::new();
    let opened = reopened.open("saved.pdf", None, Arc::new(saved[0].1.clone()), None).unwrap();
    assert_eq!(reopened.get(opened).unwrap().info.pages[0].rotation, 90);
}

/// #10856: an attachment's tab asks the page where to save, even under the opened file's name.
#[test]
fn host_save_of_an_attachment_tab_asks_where_to_go() {
    use std::sync::Mutex;
    let mut app = crate::PdfCraftApp::for_unit_tests();
    let ctx = egui::Context::default();
    app.open_bytes(&ctx, "report.pdf", None, one_page_pdf()).unwrap();
    let outer = app.views[0].id;
    let mime = Some("application/pdf".to_string());
    app.apply_edit(&ctx, pdfcraft_engine::Edit::AddAttachment { name: "report.pdf".into(), bytes: one_page_pdf(), description: None, mime });
    let source = app.session.get(outer).unwrap().info.attachments[0].source.clone();
    let asked = Arc::new(Mutex::new(Vec::<bool>::new()));
    let sink = asked.clone();
    app.host_save = Some(Box::new(move |_, _, save_as| {
        sink.lock().unwrap().push(save_as);
        Ok(())
    }));

    app.attachment_action(&ctx, outer, 0, true);
    app.open_embedded_link(&ctx, outer, source, pdfcraft_render::RemoteDestination::Named("start".into()));
    assert_eq!(app.views.len(), 3);
    for index in [1, 2] {
        let id = app.views[index].id;
        assert_eq!(app.save_to_host(&ctx, id, "report.pdf", SaveTarget::InPlace), Some(true));
    }
    assert_eq!(app.save_to_host(&ctx, outer, "report.pdf", SaveTarget::InPlace), Some(true));
    assert_eq!(*asked.lock().unwrap(), [true, true, false]);
}

/// `one_page_pdf`, opening without a password, whose permissions refuse changes.
fn no_changes_pdf() -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(one_page_pdf())).unwrap();
    let encryption = pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 8,
        encrypt_metadata: true,
        seed: [4; 32],
    };
    doc.set_encryption(&encryption).unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

/// `one_page_pdf`, opening without a password, whose permissions allow changes but refuse copying.
fn no_copying_pdf() -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(std::sync::Arc::new(one_page_pdf())).unwrap();
    let encryption = pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "",
        owner_password: "owner",
        permissions: -1 ^ 16,
        encrypt_metadata: true,
        seed: [4; 32],
    };
    doc.set_encryption(&encryption).unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

/// #9832: a disabled Export comments or Export form data says why while a document is open:
/// changes or copying refused, or nothing to export, never "Open a document first".
#[test]
fn a_disabled_export_says_why_while_a_document_is_open() {
    let reasons = |pdf: Option<Vec<u8>>| {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        if let Some(pdf) = pdf {
            app.open_bytes(&egui::Context::default(), "a.pdf", None, pdf).unwrap();
        }
        ["comment.export", "form.export_data"].map(|id| app.disabled_reason(pdfcraft_engine::commands::command(id).unwrap()))
    };
    assert_eq!(reasons(None), ["Open a document first"; 2]);
    assert_eq!(reasons(Some(one_page_pdf())), ["This document has no comments to export", "This document has no form fields to export"]);
    assert_eq!(reasons(Some(no_copying_pdf())), [crate::copy_refused().to_string(), crate::copy_refused().to_string()]);
    assert_eq!(reasons(Some(no_changes_pdf())), ["The document's security settings don't allow this change"; 2]);
}

/// Undo with a new text box open on a document that refuses changes: the box is put back as
/// it was. Finishing it had asked for the new item to be selected, and that request stayed
/// behind once the add was refused.
#[test]
fn a_refused_text_box_is_put_back_whole() {
    let mut app = crate::PdfCraftApp::for_unit_tests();
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app.open_bytes(&egui::Context::default(), "a.pdf", None, no_changes_pdf()).unwrap();
    let style = crate::content_ui::default_style();
    app.views[0].session.content.draft = Some(crate::content_ui::TextDraft::new(0, None, [20.0, 20.0, 120.0, 40.0], "Typed".into(), style));
    app.undo(&egui::Context::default());
    let content = &app.views[0].session.content;
    assert_eq!(content.draft.as_ref().map(|d| d.text.as_str()), Some("Typed"), "the refused box stays open");
    assert_eq!(content.select_added, None, "nothing was added to select");
}

/// The queue can be replaced by another page control, or dropped after a split-pane edit.
#[test]
fn queued_added_text_is_restored_when_its_edit_is_missing_or_replaced() {
    for replacement in [None, Some(pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 })] {
        let ctx = egui::Context::default();
        let mut app = crate::PdfCraftApp::for_unit_tests();
        app.open_bytes(&ctx, "text.pdf", None, one_page_pdf()).unwrap();
        let mut draft = crate::content_ui::TextDraft::new(0, None, [20.0, 100.0, 180.0, 130.0], "Typed".into(), crate::content_ui::default_style());
        draft.focus = true;
        let session = &mut app.views[0].session;
        session.content.draft = Some(draft.clone());
        assert!(session.content.queue_draft(&[]).is_some());
        session.pending_edit = replacement;
        assert!(!app.process_pending_edits(&ctx), "an unrelated accepted edit does not accept the typing");
        assert_eq!(app.views[0].session.content.draft.as_ref(), Some(&draft));
        assert_eq!(app.views[0].session.content.select_added, None);
        assert!(app.session.get(app.views[0].id).unwrap().added().is_empty());
    }
}

/// Accepting the text in a nested batch must not restore it or overwrite a newer editor.
#[test]
fn queued_added_text_in_an_accepted_batch_preserves_the_next_draft() {
    let ctx = egui::Context::default();
    let mut app = crate::PdfCraftApp::for_unit_tests();
    app.open_bytes(&ctx, "text.pdf", None, one_page_pdf()).unwrap();
    let draft = |text: &str| crate::content_ui::TextDraft::new(0, None, [20.0, 100.0, 180.0, 130.0], text.into(), crate::content_ui::default_style());
    let next = draft("Next");
    let session = &mut app.views[0].session;
    session.content.draft = Some(draft("First"));
    let edit = session.content.queue_draft(&[]).unwrap();
    session.content.draft = Some(next.clone());
    session.pending_edit = Some(pdfcraft_engine::Edit::Batch {
        label: "Page edits".into(),
        edits: vec![pdfcraft_engine::Edit::Batch { label: "Typed text".into(), edits: vec![edit] }],
    });
    assert!(app.process_pending_edits(&ctx));
    assert_eq!(app.views[0].session.content.draft.as_ref(), Some(&next));
    let saved = app.session.get(app.views[0].id).unwrap().added();
    assert!(matches!(saved, [item] if matches!(&item.content, pdfcraft_engine::AddedContent::Text(t) if t.text == "First")));
}

/// Save commits the open text box before anything is written, even when it then asks where.
#[test]
fn save_commits_the_open_text_box() {
    let dir = staging_dir("open-text-box");
    let dest = dir.join("out.pdf");
    let (mut h, files, jobs) = shown_with_picks();
    let app = h.state_mut();
    app.open_bytes(&egui::Context::default(), "a.pdf", None, one_page_pdf()).unwrap();
    let style = crate::content_ui::default_style();
    let mut draft = crate::content_ui::TextDraft::new(0, None, [20.0, 20.0, 120.0, 40.0], "Typed text".into(), style);
    draft.focus = true;
    app.views[0].session.content.draft = Some(draft);

    assert!(!app.save_active(&egui::Context::default(), SaveTarget::InPlace), "a new document asks where to save");
    let id = app.views[0].id;
    let added = app.session.get(id).unwrap().added();
    assert_eq!(added.len(), 1, "the open text box was committed before the save");
    assert!(app.views[0].session.content.draft.is_none());
    answer_save(&mut h, &files, &jobs, &dest);
    assert!(files.file(&dest).unwrap_or_default().starts_with(b"%PDF"), "the document with its text went where the user chose");
    assert!(!h.state().session.get(id).unwrap().dirty);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Moving pages cancels a drawing whose page index would now name another page; rotating the
/// page keeps it.
#[test]
fn moving_pages_cancels_an_in_progress_drawing() {
    use craft::review::ui::AnnotateTool;
    use craft::review::{AnnotationKind, AnnotationTool};
    use craft::ui::testing::{ToolFixture, pointer};

    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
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

    // A polygon being clicked out on page 0, two points so far, drawn through the tool's pointer
    // input; each click waits past the double-click time, so none ends the drawing. The view puts the page's (0, 0) at
    // the canvas's top left corner at zoom 1, so the clicks land on the page.
    let view = |room: egui::Rect| {
        craft::behavior::CanvasView::new(room, craft::behavior::kurbo::Point::new(f64::from(room.width()) / 2.0, f64::from(room.height()) / 2.0), 1.0)
    };
    let tool = AnnotateTool::new(AnnotationTool::Draw(AnnotationKind::Polygon), 0);
    let mut rig = ToolFixture::with_view("Document", tool, view, |_, _| {});
    for (x, y) in [(50.0, 50.0), (150.0, 50.0)] {
        let at = rig.canvas().rect.min + egui::vec2(x, y);
        let fixture = rig.fixture();
        fixture.frame(vec![pointer::moved(at)]);
        fixture.frame(vec![pointer::press(at)]);
        fixture.frame(vec![pointer::release(at)]);
        fixture.idle(20);
    }
    let tool = std::mem::take(&mut *rig.tool_mut());
    assert_eq!(tool.drawing().len(), 2, "the drawing is under way");

    let mut app = crate::PdfCraftApp::for_unit_tests();
    app.set_option(&egui::Context::default(), "language", "en").unwrap();
    app.open_bytes(&egui::Context::default(), "a.pdf", None, pdf).unwrap();
    app.views[0].session.comments.tool = tool;
    assert!(app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    assert_eq!(app.views[0].session.comments.tool.drawing().len(), 2, "rotating the page keeps the drawing on it");
    assert!(app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::MovePages { pages: vec![1], to: 0 }));
    assert!(app.views[0].session.comments.tool.drawing().is_empty(), "the drawing's page index would now be a different page");
}

/// Saving two documents from the same input folder reuses the chosen output folder,
/// with each document's own name. A removed output folder falls back to the source.
#[test]
fn save_as_remembers_the_destination_across_documents() {
    use craft::dialogs::{Answer, service::FileService, ui::FileChooser};
    use craft::ui::dialog::StackDialog;

    let source = staging_dir("save-as-folders");
    let output = source.join("output");
    std::fs::create_dir(&output).unwrap();
    let first = output.join("renamed.pdf");
    let fallback = || Answer::Unavailable("show the in-app chooser".into());
    let (files, mut panels) = FileService::scripted(Wake::none(), [Answer::Saved { path: first.clone(), filter: None }, fallback(), fallback()]);
    // The panel's name joining is off: this test is about the remembered folder (#10265 has its own).
    let files = crate::confined_files::ConfinedFiles::with_save_panel(Arc::new(files), false);
    let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
    let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
    let ctx = egui::Context::default();
    for name in ["first.pdf", "second.pdf"] {
        let path = source.join(name);
        let bytes = one_page_pdf();
        std::fs::write(&path, &bytes).unwrap();
        app.open_bytes(&ctx, name, Some(path.to_string_lossy().into_owned()), bytes).unwrap();
        app.save_active(&ctx, SaveTarget::As);
        panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
        app.save_flow_pass(&ctx);
    }
    assert!(first.is_file());
    let fields = app.dialogs.get::<FileChooser>().unwrap().json_fields().unwrap();
    assert_eq!(fields["folder"].as_str(), output.to_str());
    assert_eq!(fields["name"], "second.pdf");

    app.dialogs.cancel::<FileChooser>(&ctx);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);
    std::fs::remove_dir_all(&output).unwrap();
    app.save_active(&ctx, SaveTarget::As);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    let fields = app.dialogs.get::<FileChooser>().unwrap().json_fields().unwrap();
    assert_eq!(fields["folder"].as_str(), source.to_str());
    assert_eq!(fields["name"], "second.pdf");
    std::fs::remove_dir_all(source).unwrap();
}

/// #10265: a document saved under its own name (here after a Fill & Sign signature was
/// locked into it) is Save-As'd. rfd 0.17.2's macOS save panel appends the suggested name to
/// the starting folder and gives NSSavePanel the result as a folder; when that file exists,
/// macOS shows "The operation couldn't be completed. Not a directory" and saves nothing.
#[test]
fn saving_as_after_locking_a_signature_writes_the_chosen_file() {
    use craft::dialogs::{Answer, service::FileService};
    use craft::host::PickKind;

    let dir = staging_dir("save-as-locked");
    let source = dir.join("contract.pdf");
    let chosen = dir.join("contract copy.pdf");
    let bytes = one_page_pdf();
    std::fs::write(&source, &bytes).unwrap();
    let (service, mut panels) = FileService::scripted(Wake::none(), Vec::<Answer>::new());
    // What the macOS panel does: it gets the folder with the suggested name appended.
    let files = crate::confined_files::ConfinedFiles::with_save_panel(Arc::new(service), true);
    let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
    let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
    let ctx = egui::Context::default();
    app.open_bytes(&ctx, "contract.pdf", Some(source.to_string_lossy().into_owned()), bytes).unwrap();
    let id = app.views[0].id;

    // A Fill & Sign signature is placed: the save offers to lock it into the page (#2149).
    let shape = pdfcraft_engine::Shape::Typewriter { rect: [20.0, 40.0, 140.0, 60.0], font_size: 10.0 };
    let mark = pdfcraft_engine::NewAnnotation {
        page: 0,
        style: pdfcraft_engine::Style::default_for(&shape),
        shape,
        contents: "Ada Lovelace".into(),
        author: String::new(),
    };
    assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::AddAnnotation(mark)));
    app.placed_signatures.insert(id);

    // File › Save As asks to lock first; Lock and save is the default answer.
    assert!(!app.save_active(&ctx, SaveTarget::As), "the lock question holds the save");
    let lock = app.prompts.lock_signatures.expect("the lock question is open");
    assert!(app.dialogs.confirm_by_id(&ctx, lock), "Lock and save can be answered");
    app.prompts_pass(&ctx);
    assert!(app.pending_lock.is_none(), "the question was answered");

    // The save panel's request: the document's folder, without the name that is a file there.
    let pending = app.host.files().pending_pick().expect("the Save As picker is open");
    assert_eq!(pending.request.kind, PickKind::Save);
    assert_eq!(pending.request.directory.as_deref(), Some(dir.as_path()), "the panel starts beside the document");
    assert_eq!(pending.request.file_name, None, "contract.pdf exists, so NSSavePanel must not be told it is a folder");

    // The same name first: the panel answers the document's own file, which is written and
    // stays clean.
    let before = std::fs::read(&source).unwrap();
    app.host.files().answer_next(Picked::Saved { path: source.clone(), file_type: None }).unwrap();
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);
    assert_ne!(std::fs::read(&source).unwrap(), before, "the Save As wrote the document's own file");
    {
        let doc = app.session.get(id).unwrap();
        assert!(!doc.dirty, "the document stays clean after being saved over itself");
        let source_text = source.to_string_lossy().into_owned();
        assert_eq!(doc.path.as_deref(), Some(source_text.as_str()));
    }

    // Then a new name: another edit makes the document dirty, and Save As asks again.
    assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    assert!(!app.save_active(&ctx, SaveTarget::As), "the picker holds the second Save As");

    // The panel answers the chosen path: the save writes it and the document takes it.
    app.host.files().answer_next(Picked::Saved { path: chosen.clone(), file_type: None }).unwrap();
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);
    assert!(chosen.is_file(), "the Save As wrote the chosen file");
    let chosen_text = chosen.to_string_lossy().into_owned();
    let (dirty, path_now) = {
        let doc = app.session.get(id).unwrap();
        (doc.dirty, doc.path.clone())
    };
    assert!(!dirty);
    assert_eq!(path_now.as_deref(), Some(chosen_text.as_str()));
    let said = crate::notices::texts(&mut app, &ctx).join("; ");
    assert!(said.contains("Saved"), "{said}");
    assert!(!said.contains("Not a directory"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_asks_where_to_keep_an_email_attachment_and_leaves_the_temporary_copy_alone() {
    let dir = staging_dir("mail-temp");
    let cache = dir.join("INetCache").join("Content.Outlook").join("AB12CD34");
    std::fs::create_dir_all(&cache).unwrap();
    let attachment = cache.join("Quote.pdf");
    let original = one_page_pdf();
    std::fs::write(&attachment, &original).unwrap();
    let kept = dir.join("Quote.pdf");

    let (mut h, files, jobs) = shown_with_picks();
    let app = h.state_mut();
    app.open_bytes(&egui::Context::default(), "Quote.pdf", Some(attachment.to_string_lossy().into_owned()), original.clone()).unwrap();
    assert!(app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));

    assert!(!app.save_active(&egui::Context::default(), SaveTarget::InPlace), "Save asks instead of writing the temporary copy");
    answer_save(&mut h, &files, &jobs, &kept);
    assert_eq!(std::fs::read(&attachment).unwrap(), original, "the attachment's copy is untouched");
    assert!(files.file(&kept).unwrap_or_default().starts_with(b"%PDF"), "the document went where the user chose");

    // The chosen file is the document's file now: the next Save writes it without asking.
    let app = h.state_mut();
    assert!(app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    assert!(app.save_active(&egui::Context::default(), SaveTarget::InPlace));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #10241: Save that opens the picker because the file is an email attachment's temporary copy
/// says why, as the picker opens; a document with no file, which opens the same picker, and an
/// ordinary file saved in place say nothing of the kind.
#[test]
fn save_says_why_it_asks_where_to_keep_an_email_attachment() {
    let mail_notice = || craft::ui::notices::PostedNotice::new(super::save::mail_copy_notice());
    let dir = staging_dir("mail-temp-notice");
    let cache = dir.join("INetCache").join("Content.Outlook").join("AB12CD34");
    std::fs::create_dir_all(&cache).unwrap();
    let attachment = cache.join("Quote.pdf");
    std::fs::write(&attachment, one_page_pdf()).unwrap();
    let ordinary = dir.join("Kept.pdf");
    std::fs::write(&ordinary, one_page_pdf()).unwrap();
    let ctx = egui::Context::default();

    // The attachment's copy: the picker opens and a notice says why.
    let (mut h, files, _jobs) = shown_with_picks();
    let app = h.state_mut();
    app.open_bytes(&ctx, "Quote.pdf", Some(attachment.to_string_lossy().into_owned()), one_page_pdf()).unwrap();
    assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    app.posted_notices.clear();
    let picks = files.requests().len();
    assert!(!app.save_active(&ctx, SaveTarget::InPlace));
    assert!(files.requests().len() > picks, "the picker opened");
    assert!(app.posted_notices.contains(&mail_notice()), "Save said why it asks: {:?}", app.posted_notices);

    // A document with no file opens the same picker without that notice.
    let (mut h, files, _jobs) = shown_with_picks();
    let app = h.state_mut();
    app.open_bytes(&ctx, "Untitled.pdf", None, one_page_pdf()).unwrap();
    assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    app.posted_notices.clear();
    let picks = files.requests().len();
    assert!(!app.save_active(&ctx, SaveTarget::InPlace));
    assert!(files.requests().len() > picks, "the picker opened");
    assert!(!app.posted_notices.contains(&mail_notice()), "a new document is no email attachment: {:?}", app.posted_notices);

    // An ordinary file saves in place without it.
    let (mut h, _files, _jobs) = shown_with_picks();
    let app = h.state_mut();
    app.open_bytes(&ctx, "Kept.pdf", Some(ordinary.to_string_lossy().into_owned()), one_page_pdf()).unwrap();
    assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::RotatePages { pages: vec![0], degrees: 90 }));
    app.posted_notices.clear();
    assert!(app.save_active(&ctx, SaveTarget::InPlace), "an ordinary file is written in place");
    assert!(!app.posted_notices.contains(&mail_notice()), "an ordinary file is no email attachment: {:?}", app.posted_notices);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #6440: recolouring gray or CMYK text in its open box drops the ink at once. Finishing the box
/// then adds no empty Undo step (the draft equals the item the page reads back), picking the
/// ink's own look again in the same box paints RGB rather than bringing the ink back, and new
/// boxes don't take the ink.
#[test]
fn recolouring_print_ink_text_in_its_box_drops_the_ink_without_an_empty_step() {
    // 100 K text, open in its box.
    let open = || {
        let mut app = crate::PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        app.open_bytes(&egui::Context::default(), "a.pdf", None, one_page_pdf()).unwrap();
        let mut text = pdfcraft_engine::AddedText { rect: [20.0, 200.0, 180.0, 220.0], text: "Proof".into(), ..Default::default() };
        text.set_ink(Some(pdfcraft_engine::TextInk::Cmyk([0.0, 0.0, 0.0, 1.0])));
        assert!(app.apply_edit(&egui::Context::default(), pdfcraft_engine::Edit::AddText { page: 0, text }));
        let stored = item(&app);
        assert!(stored.painted_ink().is_some());
        let mut draft = crate::content_ui::TextDraft::new(0, Some(0), stored.rect, stored.text.clone(), stored);
        draft.focus = true;
        app.views[0].session.content.draft = Some(draft);
        app
    };
    fn item(app: &crate::PdfCraftApp) -> pdfcraft_engine::AddedText {
        match &app.session.get(app.views[0].id).unwrap().added()[0].content {
            pdfcraft_engine::AddedContent::Text(t) => t.clone(),
            other => panic!("{other:?}"),
        }
    }
    // The box's style with another colour, set as the Format panel hands it over.
    let recolour = |app: &mut crate::PdfCraftApp, color: [f64; 3]| {
        let style = app.views[0].session.content.draft.as_ref().map(|d| d.style.clone()).unwrap();
        app.restyle_draft(&egui::Context::default(), 0, pdfcraft_engine::AddedText { color, ..style });
    };
    let finish = |app: &mut crate::PdfCraftApp| {
        let added = app.session.get(app.views[0].id).unwrap().added().to_vec();
        app.views[0].session.content.finish_draft(&added)
    };

    // Red, then Done.
    let mut app = open();
    recolour(&mut app, [1.0, 0.0, 0.0]);
    assert_eq!(item(&app).ink, None, "the page paints red in RGB");
    let finished = finish(&mut app);
    assert!(finished.is_none(), "an empty Undo step: {finished:?}");
    assert_eq!(app.text_style.ink, None, "new boxes don't take the ink");

    // Red, then black in the same box: RGB black, not the 100 K back.
    let mut app = open();
    recolour(&mut app, [1.0, 0.0, 0.0]);
    recolour(&mut app, [0.0; 3]);
    let now = item(&app);
    assert_eq!((now.ink, now.color), (None, [0.0; 3]));
    assert_eq!(app.text_style.ink, None);
    let finished = finish(&mut app);
    assert!(finished.is_none(), "an empty Undo step: {finished:?}");
}

/// One page with a text field `qty` (value 4) whose validate action (ISO 32000-2 Table 199
/// `/V`) rejects anything over 100.
fn validated_form() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 300 400] >>",
        "<< /Type /Page /Parent 2 0 R /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (qty) /V (4) /Rect [20 350 280 372] /P 3 0 R /F 4 /AA << /V << /S /JavaScript /JS (if (event.value > 100) { app.alert('At most 100'); event.rc = false; }) >> >> >>",
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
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

/// #4498: a toolbar Save (Organize ▸ Save pages) queued in the frame whose typed value the
/// validate action rejects does not run behind the refusal, just as a ⌘S pressed with it does not.
#[test]
fn a_save_action_queued_with_a_rejected_value_does_not_run() {
    let (mut h, files, jobs) = shown_with_picks();
    let ctx = egui::Context::default();
    let app = h.state_mut();
    app.open_bytes(&ctx, "order.pdf", None, validated_form()).unwrap();
    app.active = Some(0);
    let view = &mut app.views[0];
    view.session.forms.committed = Some(crate::forms_ui::Focus {
        name: "qty".into(),
        obj: None,
        widget: 0,
        text: "4500".into(),
        picked: Vec::new(),
        selection: Default::default(),
        list_open: false,
        calendar_open: false,
    });
    view.session.pending_edit =
        Some(pdfcraft_engine::Edit::SetFieldValue { name: "qty".into(), value: pdfcraft_engine::FieldValue::Text("4500".into()) });
    view.pending_action = Some(crate::canvas::ViewAction::Save);
    assert!(!app.process_pending_edits(&ctx), "the validate action rejects 4500");
    assert!(app.views[0].pending_action.is_none(), "the queued Save is not left to run later");
    for _ in 0..4 {
        jobs.run_all();
        h.run_steps(1);
    }
    assert!(files.requests().is_empty(), "the queued Save does not run behind the refusal: {:?}", files.requests());
    let doc = h.state().session.get(h.state().views[0].id).unwrap();
    assert_eq!(doc.form.iter().find(|f| f.name == "qty").map(|f| f.value.clone()), Some(vec!["4".to_string()]), "qty keeps its value");
}

/// An XFA form whose check box `more` opens the attached `Guide.pdf` when it is clicked.
const OPENS_GUIDE: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<xdp:xdp xmlns:xdp="http://ns.adobe.com/xdp/">
<template xmlns="http://www.xfa.org/schema/xfa-template/3.3/">
<subform name="form" layout="tb">
 <pageSet><pageArea name="front"><contentArea x="0.5in" y="0.5in" w="7.5in" h="10in"/><medium short="8.5in" long="11in"/></pageArea></pageSet>
 <field name="more" w="0.3in" h="0.3in"><ui><checkButton/></ui><items><integer>1</integer><integer>0</integer></items><value><integer>0</integer></value>
  <event activity="click"><script contentType="application/x-javascript">event.target.exportDataObject({cName: "Guide.pdf", nLaunch: 2});</script></event></field>
</subform>
</template>
</xdp:xdp>
"##;

/// #10970: committing the form can run a script that opens an attached PDF in front. The text
/// open in the form's tab stays in its box, and never lands in the attachment.
#[test]
fn a_text_box_is_not_applied_to_an_attachment_the_form_commit_opened() {
    use pdfcraft_engine::{Edit, FieldValue};
    for fill_sign in [false, true] {
        let ctx = egui::Context::default();
        let mut app = crate::PdfCraftApp::for_unit_tests();
        app.open_bytes(&ctx, "form.pdf", None, pdfcraft_xfa::fixtures::shell(OPENS_GUIDE)).unwrap();
        let source = app.views[0].id;
        let mime = Some("application/pdf".to_string());
        assert!(app.apply_edit(&ctx, Edit::AddAttachment { name: "Guide.pdf".into(), bytes: one_page_pdf(), description: None, mime }));
        let more = app.session.get(source).unwrap().form.iter().find(|f| f.name.contains("more")).unwrap().name.clone();

        let session = &mut app.views[0].session;
        session.pending_edit = Some(Edit::SetFieldValue { name: more, value: FieldValue::Check(true) });
        if fill_sign {
            session.fill_text = Some(crate::fill_sign::TypeBox {
                page: 0,
                at: [30.0, 100.0],
                text: "Typed text".into(),
                size: 10.0,
                color: [0.0; 3],
                border: crate::fill_sign::TextBorder::NONE,
                focus: false,
            });
        } else {
            let rect = [20.0, 20.0, 120.0, 40.0];
            session.content.draft = Some(crate::content_ui::TextDraft::new(0, None, rect, "Typed text".into(), crate::content_ui::default_style()));
        }
        let (draft, fill_text) = (session.content.draft.clone(), session.fill_text.clone());

        assert!(!app.commit_typing_in(&ctx, source), "the caller stops: the text is not in the document");
        assert_eq!(app.views.len(), 2, "the click opened the attachment");
        let guide = app.session.get(app.views[1].id).unwrap();
        assert!(!guide.dirty && guide.added().is_empty() && guide.info.annotations.is_empty(), "the attachment is left alone");
        assert_eq!((&app.views[0].session.content.draft, &app.views[0].session.fill_text), (&draft, &fill_text), "the text stays in its box");
        assert_eq!(app.active_ids(), Some((0, source)), "the box is shown again");
        let notices = crate::notices::texts(&mut app, &ctx);
        assert!(notices.iter().any(|n| n.contains("still in its box")), "the user is told: {notices:?}");

        // Nothing switches documents the second time: the text goes in its own document.
        assert!(app.commit_typing_in(&ctx, source));
        let doc = app.session.get(source).unwrap();
        let marks = doc.info.annotations.iter().filter(|a| a.contents.as_deref() == Some("Typed text")).count();
        assert_eq!((marks, doc.added().len()), if fill_sign { (1, 0) } else { (0, 1) }, "the text is in its own document");
        assert!(!app.session.get(app.views[1].id).unwrap().dirty);
    }
}

/// A page with the added texts "A", "B" and "C", open in two views: the app and the tabs, in the
/// order their typing is committed.
fn three_texts_in_two_views(ctx: &egui::Context) -> (crate::PdfCraftApp, usize, usize) {
    let mut app = crate::PdfCraftApp::for_unit_tests();
    app.open_bytes(ctx, "a.pdf", None, one_page_pdf()).unwrap();
    for (text, y) in [("A", 200.0), ("B", 150.0), ("C", 100.0)] {
        let text = pdfcraft_engine::AddedText { rect: [20.0, y, 180.0, y + 20.0], text: text.into(), ..crate::content_ui::default_style() };
        assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::AddText { page: 0, text }));
    }
    app.split_tab(ctx, 0, false);
    assert_eq!((app.views.len(), app.views[0].id), (2, app.views[1].id));
    (app, 0, 1)
}

/// Opens added text `index` of page 1 in tab `tab` and types `text` over it.
fn retype(app: &mut crate::PdfCraftApp, tab: usize, index: usize, text: &str) {
    let doc = app.session.get(app.views[tab].id).unwrap();
    let item = &doc.added()[index];
    let pdfcraft_engine::AddedContent::Text(old) = &item.content else { panic!("{item:?}") };
    let mut draft = crate::content_ui::TextDraft::of_item(0, index, item.obj, old).on_page_of(doc);
    draft.text = text.into();
    app.views[tab].session.content.draft = Some(draft);
}

fn added_texts(app: &crate::PdfCraftApp) -> Vec<String> {
    let text = |a: &pdfcraft_engine::Added| match &a.content {
        pdfcraft_engine::AddedContent::Text(t) => t.text.clone(),
        other => panic!("{other:?}"),
    };
    app.session.get(app.views[0].id).unwrap().added().iter().map(text).collect()
}

/// #10971: one view's commit deletes an item, which moves the items after it. The text typed in the
/// other view still goes in its own item, not in the one that took its index.
#[test]
fn a_text_box_follows_its_item_when_another_view_deletes_an_earlier_one() {
    let ctx = egui::Context::default();
    for (index, expected) in [(1, ["B typed", "C"]), (2, ["B", "C typed"])] {
        let (mut app, first, second) = three_texts_in_two_views(&ctx);
        retype(&mut app, first, 0, "");
        retype(&mut app, second, index, if index == 1 { "B typed" } else { "C typed" });
        let id = app.views[first].id;
        assert!(app.commit_typing_in(&ctx, id));
        assert_eq!(added_texts(&app), expected);
        assert!(app.views.iter().all(|v| v.session.content.draft.is_none()), "both boxes are applied");
    }
}

/// #10971: the other view's commit deleted or retyped the very text a box holds. The commit stops,
/// the typing stays in its box and the user is told; trying again applies it.
#[test]
fn a_text_box_is_kept_when_another_view_deleted_or_retyped_its_text() {
    for (other, stopped, retried, notice) in [
        ("", vec!["A", "C"], vec!["A", "C", "Mine"], "was removed in another view"),
        ("Theirs", vec!["A", "Theirs", "C"], vec!["A", "Mine", "C"], "was changed in another view"),
    ] {
        let ctx = egui::Context::default();
        let (mut app, first, second) = three_texts_in_two_views(&ctx);
        retype(&mut app, first, 1, other);
        retype(&mut app, second, 1, "Mine");
        let id = app.views[first].id;
        assert!(!app.commit_typing_in(&ctx, id), "the caller stops: the text is not in the document");
        assert_eq!(added_texts(&app), stopped);
        assert_eq!(app.views[second].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Mine"), "the typing stays in its box");
        assert_eq!(app.active, Some(second), "the box is shown");
        let notices = crate::notices::texts(&mut app, &ctx);
        assert!(notices.iter().any(|n| n.contains(notice)), "the user is told: {notices:?}");

        assert!(app.commit_typing_in(&ctx, id));
        assert_eq!(added_texts(&app), retried);
    }
}

/// A box opened on the same text with nothing typed in it does not put the old text back.
#[test]
fn an_untouched_text_box_does_not_undo_another_views_typing() {
    let ctx = egui::Context::default();
    for (other, expected) in [("", vec!["A", "C"]), ("Theirs", vec!["A", "Theirs", "C"])] {
        let (mut app, first, second) = three_texts_in_two_views(&ctx);
        retype(&mut app, first, 1, other);
        retype(&mut app, second, 1, "B");
        let id = app.views[first].id;
        assert!(app.commit_typing_in(&ctx, id), "there is no typing to lose");
        assert_eq!(added_texts(&app), expected);
    }
}

/// Added text `index` of page 1.
fn added_text(app: &crate::PdfCraftApp, index: usize) -> pdfcraft_engine::AddedText {
    match &app.session.get(app.views[0].id).unwrap().added()[index].content {
        pdfcraft_engine::AddedContent::Text(text) => text.clone(),
        other => panic!("{other:?}"),
    }
}

/// Makes added text `index` of page 1 `text` through tab `tab`, as the Format panel does.
fn update_text(app: &mut crate::PdfCraftApp, ctx: &egui::Context, tab: usize, index: usize, text: pdfcraft_engine::AddedText) {
    app.active = Some(tab);
    let content = pdfcraft_engine::AddedContent::Text(text);
    assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::UpdateContent { page: 0, index, content }));
    app.settle_panes(ctx);
}

/// The other view restyles and moves the text a box holds, retyping it too or not: applying the box
/// changes the words alone.
#[test]
fn a_text_box_takes_over_the_look_and_place_another_view_gave_its_text() {
    use pdfcraft_engine::{AddedText, FontFamily, TextAlign};
    for text in ["B", "Theirs"] {
        let ctx = egui::Context::default();
        let (mut app, tab, other) = three_texts_in_two_views(&ctx);
        retype(&mut app, other, 1, "Mine");
        let look = AddedText { family: FontFamily::Times, size: 20.0, color: [1.0, 0.0, 0.0], align: TextAlign::Center, ..added_text(&app, 1) };
        // One line, 1.2 times the size high.
        update_text(&mut app, &ctx, tab, 1, AddedText { text: text.into(), rect: [40.0, 100.0, 190.0, 124.0], ..look });
        let theirs = added_text(&app, 1);
        assert_eq!((theirs.text.as_str(), theirs.size), (text, 20.0));

        let id = app.views[other].id;
        assert_eq!(app.commit_typing_in(&ctx, id), text == "B", "words typed there stop the first try");
        assert!(app.commit_typing_in(&ctx, id));
        let now = added_text(&app, 1);
        assert!(now.rect.iter().zip(theirs.rect).all(|(a, b)| (a - b).abs() < 1.0e-3), "{:?} is not {:?}", now.rect, theirs.rect);
        assert_eq!(now, AddedText { text: "Mine".into(), rect: now.rect, ..theirs });
    }
}

/// Rows with alignments of their own: typing in the other view leaves the box's rows as they are, and an
/// alignment picked there reaches them, whichever rows were typed in.
#[test]
fn a_text_box_keeps_its_rows_alignments_unless_another_view_picked_others() {
    use pdfcraft_engine::{AddedText, TextAlign};
    let (left, center, right) = (TextAlign::Left, Some(TextAlign::Center), Some(TextAlign::Right));
    // The item and its rows, the box's typing and rows, then what the other view makes of the item, and the rows expected.
    for (text, rows, mine, my_rows, theirs, align, their_rows, expected) in [
        // Typing there, with the box's rows as many or one more.
        ("A\nB", vec![None, right], "A\nB typed", vec![None, right], "A2\nB", left, vec![None, right], vec![None, right]),
        ("A\nB", vec![None, right], "Ax\nBy\nC", vec![None, right, right], "A2\nB", left, vec![None, right], vec![None, right, right]),
        // An alignment picked there, for all rows or for the first.
        ("A\nB\nC", vec![None, None, right], "Ax\nB\nCy", vec![None, None, right], "A\nB\nC", TextAlign::Center, vec![], vec![]),
        ("A\nB", vec![None, right], "Ax\nBy", vec![None, right], "A\nB", left, vec![center, right], vec![center, right]),
    ] {
        let ctx = egui::Context::default();
        let (mut app, tab, other) = three_texts_in_two_views(&ctx);
        let item = AddedText { text: text.into(), aligns: rows, ..added_text(&app, 1) };
        update_text(&mut app, &ctx, tab, 1, item.clone());
        assert_eq!(added_text(&app, 1).aligns, item.aligns);
        retype(&mut app, other, 1, mine);
        app.views[other].session.content.draft.as_mut().unwrap().style.aligns = my_rows;
        update_text(&mut app, &ctx, tab, 1, AddedText { text: theirs.into(), align, aligns: their_rows, ..item });

        let id = app.views[other].id;
        assert_eq!(app.commit_typing_in(&ctx, id), theirs == text, "words typed there stop the first try");
        assert!(app.commit_typing_in(&ctx, id));
        let now = added_text(&app, 1);
        assert_eq!((now.text.as_str(), now.align, now.aligns), (mine, align, expected));
    }
}

/// A look picked in a box whose text can't be written yet is not on the page. It is kept when the
/// other view restyles the text, whose other changes the box takes over.
#[test]
fn a_look_set_in_a_refused_text_box_outlives_another_views_restyle() {
    use pdfcraft_engine::{AddedText, TextAlign};
    let ctx = egui::Context::default();
    let (mut app, tab, other) = three_texts_in_two_views(&ctx);
    retype(&mut app, other, 1, "\u{4e2d}");
    app.active = Some(other);
    let style = AddedText { size: 30.0, align: TextAlign::Right, ..added_text(&app, 1) };
    app.restyle_draft(&ctx, other, style);
    assert_eq!(added_text(&app, 1).size, 12.0, "the character can't be drawn, so nothing is written");

    let theirs = AddedText { size: 20.0, color: [1.0, 0.0, 0.0], align: TextAlign::Center, ..added_text(&app, 1) };
    update_text(&mut app, &ctx, tab, 1, theirs);
    let style = &app.views[other].session.content.draft.as_ref().expect("the box stays open").style;
    assert_eq!((style.size, style.align, style.color), (30.0, TextAlign::Right, [1.0, 0.0, 0.0]));

    // Corrected to the very words the other view then types, the box still has its look to apply.
    app.views[other].session.content.draft.as_mut().unwrap().text = "Same".into();
    let theirs = AddedText { text: "Same".into(), ..added_text(&app, 1) };
    update_text(&mut app, &ctx, tab, 1, theirs);
    assert!(app.asks_before_closing(other));
    let id = app.views[other].id;
    assert!(app.commit_typing_in(&ctx, id));
    let now = added_text(&app, 1);
    assert_eq!((now.text.as_str(), now.size, now.align), ("Same", 30.0, TextAlign::Right));
}

/// An alignment picked in a box whose text can't be written, and which the page has too, is no longer the
/// box's own: the one the other view picks after it wins.
#[test]
fn an_alignment_the_page_has_too_gives_way_to_a_later_one() {
    use pdfcraft_engine::{AddedText, TextAlign};
    let (left, center, right) = (TextAlign::Left, TextAlign::Center, TextAlign::Right);
    // Picked there too, or put back in the box to what the page has.
    for (picked, theirs) in [(vec![right], vec![right, center]), (vec![right, left], vec![center])] {
        let ctx = egui::Context::default();
        let (mut app, tab, other) = three_texts_in_two_views(&ctx);
        retype(&mut app, other, 1, "\u{4e2d}");
        for align in picked {
            let style = AddedText { align, ..added_text(&app, 1) };
            app.restyle_draft(&ctx, other, style);
        }
        for align in theirs {
            let text = AddedText { align, ..added_text(&app, 1) };
            update_text(&mut app, &ctx, tab, 1, text);
        }
        app.views[other].session.content.draft.as_mut().expect("the box stays open").text = "Mine".into();
        let id = app.views[other].id;
        assert!(app.commit_typing_in(&ctx, id));
        assert_eq!((added_text(&app, 1).text.as_str(), added_text(&app, 1).align), ("Mine", center));
    }
}

/// Undo in a box takes back its typing, not the alignment another view gave its rows meanwhile.
#[test]
fn undo_in_a_text_box_keeps_the_alignment_another_view_picked() {
    use craft::text::ui::editor::EditKind;
    use pdfcraft_engine::{AddedText, TextAlign};
    let ctx = egui::Context::default();
    let (mut app, tab, other) = three_texts_in_two_views(&ctx);
    let item = AddedText { text: "A\nB".into(), aligns: vec![None, Some(TextAlign::Right)], ..added_text(&app, 1) };
    update_text(&mut app, &ctx, tab, 1, item.clone());
    retype(&mut app, other, 1, "A\nB");
    let edit = |app: &mut crate::PdfCraftApp, kind: EditKind, text: &str| {
        let draft = app.views[other].session.content.draft.as_mut().unwrap();
        draft.text = text.into();
        draft.history.record(kind, crate::edit_text_ui::Typed::of(text.into(), None, draft.style.aligns.clone()));
    };
    edit(&mut app, EditKind::Typed, "A\nBx");
    let centred = vec![None, Some(TextAlign::Center)];
    update_text(&mut app, &ctx, tab, 1, AddedText { aligns: centred.clone(), ..item });
    edit(&mut app, EditKind::Pasted, "A\nBxy");

    app.active = Some(other);
    for text in ["A\nBx", "A\nB"] {
        app.undo(&ctx);
        let draft = app.views[other].session.content.draft.as_ref().expect("the box stays open");
        assert_eq!((draft.text.as_str(), &draft.style.aligns), (text, &centred));
    }
}

/// A size picked in the box and written to the page is the page's: the size the other view picks after
/// it wins.
#[test]
fn a_look_the_text_box_wrote_gives_way_to_a_later_one() {
    use pdfcraft_engine::AddedText;
    let ctx = egui::Context::default();
    let (mut app, tab, other) = three_texts_in_two_views(&ctx);
    retype(&mut app, other, 1, "Mine");
    app.active = Some(other);
    let style = AddedText { size: 30.0, ..added_text(&app, 1) };
    app.restyle_draft(&ctx, other, style);
    app.settle_panes(&ctx);
    assert_eq!((added_text(&app, 1).text.as_str(), added_text(&app, 1).size), ("Mine", 30.0));
    app.views[other].session.content.draft.as_mut().expect("the box stays open").text = "Mine again".into();

    let theirs = AddedText { size: 20.0, ..added_text(&app, 1) };
    update_text(&mut app, &ctx, tab, 1, theirs);
    let id = app.views[other].id;
    assert!(app.commit_typing_in(&ctx, id));
    assert_eq!((added_text(&app, 1).text.as_str(), added_text(&app, 1).size), ("Mine again", 20.0));
}

/// The other view types what a box already holds: nothing is left to apply, so closing the box's view
/// does not ask about it.
#[test]
fn typing_the_other_view_put_on_the_page_no_longer_counts_as_unsaved() {
    let ctx = egui::Context::default();
    for typed in ["Same", "Same "] {
        let (mut app, tab, other) = three_texts_in_two_views(&ctx);
        retype(&mut app, other, 1, typed);
        assert!(app.asks_before_closing(other));
        let theirs = pdfcraft_engine::AddedText { text: "Same".into(), ..added_text(&app, 1) };
        update_text(&mut app, &ctx, tab, 1, theirs);
        assert!(!app.asks_before_closing(other), "{typed:?}");
        assert_eq!(added_texts(&app), ["A", "Same", "C"]);
    }
}

/// An edit made through one view starts the other afresh: the text typed in a box open there stays
/// in the box, which still names its own item. Revert discards it, as it does all typing.
#[test]
fn text_typed_in_the_other_view_outlives_an_edit_made_in_this_one() {
    let ctx = egui::Context::default();
    let (mut app, tab, other) = three_texts_in_two_views(&ctx);
    retype(&mut app, other, 2, "C typed");
    app.active = Some(tab);
    assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::DeleteContent { page: 0, index: 0 }));
    app.settle_panes(&ctx);
    let draft = app.views[other].session.content.draft.as_ref().expect("the box stays open");
    assert_eq!((draft.index, draft.text.as_str()), (Some(1), "C typed"));

    app.revert_active(&ctx);
    app.settle_panes(&ctx);
    assert_eq!(app.views[other].session.content.draft, None);
}

/// The other pane's queued edit goes in while a box is open in this one: the box follows its item.
#[test]
fn an_open_text_box_follows_its_item_past_the_other_panes_queued_delete() {
    let ctx = egui::Context::default();
    let (mut app, other, tab) = three_texts_in_two_views(&ctx);
    app.active = Some(tab);
    retype(&mut app, tab, 2, "C typed");
    app.views[other].session.pending_edit = Some(pdfcraft_engine::Edit::DeleteContent { page: 0, index: 0 });
    assert!(app.process_pending_edits(&ctx));
    assert_eq!(added_texts(&app), ["B", "C"]);
    let draft = app.views[tab].session.content.draft.as_ref().unwrap();
    assert_eq!((draft.index, draft.text.as_str()), (Some(1), "C typed"));
}

/// The other pane's queued edit retypes the text open in this one's box: a Save queued with it does
/// not go on to replace that edit with the typing.
#[test]
fn a_queued_save_stops_when_the_other_pane_retyped_the_open_text() {
    let ctx = egui::Context::default();
    let (mut app, other, tab) = three_texts_in_two_views(&ctx);
    app.active = Some(tab);
    retype(&mut app, tab, 2, "Mine");
    let mut content = app.session.get(app.views[tab].id).unwrap().added()[2].content.clone();
    if let pdfcraft_engine::AddedContent::Text(text) = &mut content {
        text.text = "Theirs".into();
    }
    app.views[other].session.pending_edit = Some(pdfcraft_engine::Edit::UpdateContent { page: 0, index: 2, content });
    app.views[tab].pending_action = Some(crate::canvas::ViewAction::Save);
    assert!(!app.process_pending_edits(&ctx));
    assert_eq!(added_texts(&app), ["A", "B", "Theirs"]);
    assert_eq!(app.views[tab].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Mine"));
    assert_eq!(app.active, Some(tab), "the box stays in front");
    let id = app.views[tab].id;
    assert!(app.commit_typing_in(&ctx, id), "that Save was the one that stops");
    assert_eq!(added_texts(&app), ["A", "B", "Mine"]);
}

/// Another view's typing on the text of an open box is found as the views are brought up to date. Save, a click
/// away or putting the tool down then stops once and says so, as when it is found while saving.
#[test]
fn a_box_stops_once_for_words_another_view_typed_before_it_was_applied() {
    use pdfcraft_engine::{AddedContent, AddedText, Edit};
    let ctx = egui::Context::default();
    for way in ["save", "click away", "tool put down"] {
        for queued in [false, true] {
            let (mut app, other, tab) = three_texts_in_two_views(&ctx);
            retype(&mut app, tab, 1, "Mine");
            let theirs = AddedText { text: "Theirs".into(), ..added_text(&app, 1) };
            if queued {
                app.active = Some(tab);
                app.views[other].session.pending_edit = Some(Edit::UpdateContent { page: 0, index: 1, content: AddedContent::Text(theirs) });
                assert!(app.process_pending_edits(&ctx), "no Save waits for it");
            } else {
                update_text(&mut app, &ctx, other, 1, theirs);
            }
            assert!(!app.posted_notices.is_empty(), "the user is told at once");
            app.posted_notices.clear();
            app.settle_panes(&ctx);
            assert!(app.posted_notices.is_empty(), "and not again while nothing is applied");

            app.active = Some(tab);
            let id = app.views[tab].id;
            for (applied, text) in [(false, "Theirs"), (true, "Mine")] {
                let went_in = match way {
                    "save" => app.commit_typing_in(&ctx, id),
                    "click away" => {
                        let added = app.session.get(id).unwrap().added().to_vec();
                        let session = &mut app.views[tab].session;
                        session.pending_edit = session.content.queue_draft(&added);
                        app.process_pending_edits(&ctx)
                    }
                    _ => app.close_text_editors(&ctx, tab, id),
                };
                assert_eq!(went_in, applied, "{way}, queued: {queued}");
                assert_eq!(added_texts(&app), ["A", text, "C"], "{way}, queued: {queued}");
                assert_eq!(app.posted_notices.is_empty(), applied, "the stop says why");
                let left = app.views[tab].session.content.draft.as_ref().map(|d| d.text.as_str());
                assert_eq!(left, (!applied).then_some("Mine"));
                app.posted_notices.clear();
            }
        }
    }
}

/// A comment saved by the click that closes the box goes in, even when the box's text stops.
#[test]
fn a_comment_queued_with_a_text_that_stops_is_kept() {
    use pdfcraft_engine::{AddedText, Edit, NewAnnotation, Shape, Style, rect_quad};
    let ctx = egui::Context::default();
    let (mut app, other, tab) = three_texts_in_two_views(&ctx);
    retype(&mut app, tab, 1, "Mine");
    let theirs = AddedText { text: "Theirs".into(), ..added_text(&app, 1) };
    update_text(&mut app, &ctx, other, 1, theirs);
    app.active = Some(tab);
    let id = app.views[tab].id;
    let added = app.session.get(id).unwrap().added().to_vec();
    let shape = Shape::Redact { quads: vec![rect_quad([10.0, 140.0, 90.0, 180.0])], overlay: String::new(), look: Default::default() };
    let comment = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() };
    let session = &mut app.views[tab].session;
    let text = session.content.queue_draft(&added).unwrap();
    session.pending_edit = Some(Edit::Batch { label: "Edit comment".into(), edits: vec![text, Edit::AddAnnotation(comment)] });
    assert!(!app.process_pending_edits(&ctx), "the text stops");
    assert_eq!(added_texts(&app), ["A", "Theirs", "C"]);
    assert_eq!(app.session.get(id).unwrap().redaction_marks(), 1, "the comment is in the document");
    assert_eq!(app.views[tab].session.content.draft.as_ref().map(|d| d.text.as_str()), Some("Mine"));
    assert!(app.commit_typing_in(&ctx, id));
    assert_eq!(added_texts(&app), ["A", "Mine", "C"]);
}

/// Words the other view typed and took back before the box is applied are no reason to stop.
#[test]
fn a_box_does_not_stop_for_words_the_other_view_took_back() {
    use pdfcraft_engine::AddedText;
    let ctx = egui::Context::default();
    let (mut app, other, tab) = three_texts_in_two_views(&ctx);
    let item = added_text(&app, 1);
    retype(&mut app, tab, 1, "Mine");
    for text in ["Theirs", "Theirs too"] {
        update_text(&mut app, &ctx, other, 1, AddedText { text: text.into(), ..item.clone() });
    }
    app.posted_notices.clear();
    update_text(&mut app, &ctx, other, 1, item);
    assert!(app.posted_notices.is_empty(), "nothing to tell");
    let id = app.views[tab].id;
    assert!(app.commit_typing_in(&ctx, id));
    assert_eq!(added_texts(&app), ["A", "Mine", "C"]);
}

/// Words typed as the other view has them leave nothing to apply: the box closes when that view takes them back.
#[test]
fn a_box_with_the_other_views_words_closes_when_that_view_takes_them_back() {
    use pdfcraft_engine::AddedText;
    let ctx = egui::Context::default();
    let (mut app, other, tab) = three_texts_in_two_views(&ctx);
    let item = added_text(&app, 1);
    retype(&mut app, tab, 1, "Mine");
    update_text(&mut app, &ctx, other, 1, AddedText { text: "Theirs".into(), ..item.clone() });
    app.views[tab].session.content.draft.as_mut().expect("the box stays open").text = "Theirs".into();
    update_text(&mut app, &ctx, other, 1, item);
    assert_eq!(app.views[tab].session.content.draft, None);
    let id = app.views[tab].id;
    assert!(app.commit_typing_in(&ctx, id));
    assert_eq!(added_texts(&app), ["A", "B", "C"]);
}

/// Undo in one view goes past a save that numbered the objects again, and brings back a page before the one a box is on in
/// the other view. A box on an added text goes with it. When its place can't be told, for new text or a text that
/// two pages have, the user is told, the box stops once, and then its words go in as new text: no other text is replaced.
#[test]
fn a_text_box_finds_its_place_or_stops_when_another_view_undoes_past_a_full_save() {
    use pdfcraft_engine::{AddedText, Edit};
    for (texts, new_text, stops, expected) in [
        (vec!["A", "B"], false, false, vec!["A", "Mine"]),
        (vec!["B", "B"], false, true, vec!["B", "Mine", "B"]),
        (vec!["A", "B", "B"], false, true, vec!["A", "Mine", "B", "B"]),
        (vec!["A", "B"], true, true, vec!["A", "Mine", "B"]),
    ] {
        let ctx = egui::Context::default();
        let mut app = crate::PdfCraftApp::for_unit_tests();
        app.open_bytes(&ctx, "a.pdf", None, one_page_pdf()).unwrap();
        // The last page is the oldest object. A full save numbers the pages in their order.
        for height in [330.0, 320.0, 310.0] {
            assert!(app.apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 200.0, height }));
        }
        assert!(app.apply_edit(&ctx, Edit::DeletePages { pages: vec![0] }));
        for (page, text) in texts.iter().enumerate() {
            let text = AddedText { rect: [20.0, 200.0, 180.0, 220.0], text: text.to_string(), ..crate::content_ui::default_style() };
            assert!(app.apply_edit(&ctx, Edit::AddText { page, text }));
        }
        assert!(app.apply_edit(&ctx, Edit::DeletePages { pages: vec![0] }));
        app.split_tab(&ctx, 0, false);
        app.active = Some(0);
        let id = app.views[0].id;
        app.host_save = Some(Box::new(|_, _, _| Ok(())));
        assert_eq!(app.save_to_host(&ctx, id, "copy.pdf", crate::SaveTarget::As), Some(true));
        app.settle_panes(&ctx);
        let pages = |app: &crate::PdfCraftApp| app.session.get(id).unwrap().page_objects().unwrap();
        let saved = pages(&app);
        if new_text {
            let draft = crate::content_ui::TextDraft::new(0, None, [20.0, 50.0, 180.0, 70.0], "Mine".into(), crate::content_ui::default_style());
            app.views[1].session.content.draft = Some(draft.on_page_of(app.session.get(id).unwrap()));
        } else {
            retype(&mut app, 1, 0, "Mine");
        }
        app.undo(&ctx);
        assert_ne!(pages(&app)[1..], saved[..], "the save numbered the pages again");
        app.settle_panes(&ctx);
        let notices = crate::notices::texts(&mut app, &ctx);
        assert_eq!(notices.iter().any(|n| n.contains("may be on another page now")), stops, "told at once: {notices:?}");
        assert!(!notices.iter().any(|n| n.contains("in another view")), "the other view changed no text: {notices:?}");

        assert_eq!(app.commit_typing_in(&ctx, id), !stops, "{texts:?}, new text: {new_text}");
        if stops {
            assert_eq!(added_texts(&app), texts, "nothing is applied yet");
            assert!(app.commit_typing_in(&ctx, id));
        }
        assert_eq!(added_texts(&app), expected, "{texts:?}, new text: {new_text}");
    }
}

/// Undo in one view goes past a full save and takes away the text a box in the other view is open on. With nothing typed
/// in it, the box closes: the next Save does not stop, put the text back or drop the Redo.
#[test]
fn an_untouched_box_closes_when_undo_past_a_full_save_takes_its_text_away() {
    let ctx = egui::Context::default();
    let (mut app, tab, other) = three_texts_in_two_views(&ctx);
    app.active = Some(tab);
    let id = app.views[tab].id;
    app.host_save = Some(Box::new(|_, _, _| Ok(())));
    assert_eq!(app.save_to_host(&ctx, id, "copy.pdf", crate::SaveTarget::As), Some(true));
    app.settle_panes(&ctx);
    retype(&mut app, other, 2, "C");
    app.undo(&ctx);
    app.settle_panes(&ctx);
    assert_eq!(app.views[other].session.content.draft, None);
    let notices = crate::notices::texts(&mut app, &ctx);
    assert!(!notices.iter().any(|n| n.contains("may be on another page now")), "nothing to tell: {notices:?}");
    assert!(app.commit_typing_in(&ctx, id));
    assert_eq!(added_texts(&app), ["A", "B"]);
    assert!(app.session.get(id).unwrap().can_redo().is_some());
}

/// Added text retyped or emptied in its box is asked about before its view closes.
#[test]
fn an_added_text_retyped_in_its_box_counts_as_unsaved_typing() {
    let ctx = egui::Context::default();
    let (mut app, _, other) = three_texts_in_two_views(&ctx);
    for (typed, asks) in [("C", false), ("C typed", true), ("", true)] {
        retype(&mut app, other, 2, typed);
        assert_eq!(app.asks_before_closing(other), asks, "{typed:?}");
    }
}

/// A box, on an added text or new, goes with its page when the other view moves it. When that page is
/// deleted, the typing stays in the box and the user is told it is on another page now.
#[test]
fn a_text_box_follows_its_page_when_the_other_view_moves_or_deletes_it() {
    use pdfcraft_engine::Edit;
    for new_text in [false, true] {
        let ctx = egui::Context::default();
        let (mut app, tab, other) = three_texts_in_two_views(&ctx);
        app.active = Some(tab);
        assert!(app.apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }));
        app.settle_panes(&ctx);
        let id = app.views[tab].id;
        if new_text {
            let style = crate::content_ui::default_style();
            let draft = crate::content_ui::TextDraft::new(0, None, [20.0, 50.0, 180.0, 70.0], "Typed".into(), style);
            app.views[other].session.content.draft = Some(draft.on_page_of(app.session.get(id).unwrap()));
        } else {
            retype(&mut app, other, 2, "Typed");
        }
        let place = |app: &crate::PdfCraftApp| app.views[other].session.content.draft.as_ref().map(|d| (d.page, d.index, d.text.clone()));

        assert!(app.apply_edit(&ctx, Edit::MovePages { pages: vec![0], to: 1 }));
        app.settle_panes(&ctx);
        assert_eq!(place(&app), Some((1, (!new_text).then_some(2), "Typed".into())));

        // The last page, then: its index names no page any more.
        assert!(app.apply_edit(&ctx, Edit::DeletePages { pages: vec![1] }));
        app.settle_panes(&ctx);
        assert_eq!(place(&app), Some((0, None, "Typed".into())));
        let notices = crate::notices::texts(&mut app, &ctx);
        assert!(notices.iter().any(|n| n.contains("The page you were typing on was removed")), "the user is told: {notices:?}");
        assert!(!app.commit_typing_in(&ctx, id), "the first try stops");
        assert!(app.commit_typing_in(&ctx, id));
        assert_eq!(added_texts(&app), ["Typed"]);
    }
}

/// The other view deletes a box's page together with an earlier one: the box goes to the page that took
/// its page's place, not to the one that has its old number.
#[test]
fn a_text_box_goes_to_the_next_page_when_an_earlier_one_is_deleted_with_its_own() {
    use pdfcraft_engine::Edit;
    let ctx = egui::Context::default();
    let (mut app, tab, other) = three_texts_in_two_views(&ctx);
    app.active = Some(tab);
    for at in 1..6 {
        assert!(app.apply_edit(&ctx, Edit::InsertBlankPage { at, width: 200.0, height: 300.0 }));
    }
    app.settle_panes(&ctx);
    let doc = app.session.get(app.views[tab].id).unwrap();
    let next = doc.page_objects().unwrap()[4];
    let draft = crate::content_ui::TextDraft::new(3, None, [20.0, 50.0, 180.0, 70.0], "Typed".into(), crate::content_ui::default_style());
    app.views[other].session.content.draft = Some(draft.on_page_of(doc));

    assert!(app.apply_edit(&ctx, Edit::DeletePages { pages: vec![1, 3] }));
    app.settle_panes(&ctx);
    let page = app.views[other].session.content.draft.as_ref().expect("the box stays open").page;
    assert_eq!(page, 2);
    assert_eq!(app.session.get(app.views[tab].id).unwrap().page_objects().unwrap()[page], next);
}

/// Marks the text "B" of [`three_texts_in_two_views`] for redaction, through the first view.
fn mark_b(app: &mut crate::PdfCraftApp, ctx: &egui::Context) {
    mark_b_up_to(app, ctx, 190.0);
}

/// [`mark_b`], the mark ending at `right` (the text starts at 20).
fn mark_b_up_to(app: &mut crate::PdfCraftApp, ctx: &egui::Context, right: f64) {
    use pdfcraft_engine::{NewAnnotation, Shape, Style, rect_quad};
    let shape = Shape::Redact { quads: vec![rect_quad([10.0, 140.0, right, 180.0])], overlay: String::new(), look: Default::default() };
    let mark = NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() };
    app.active = Some(0);
    assert!(app.apply_edit(ctx, pdfcraft_engine::Edit::AddAnnotation(mark)));
    app.settle_panes(ctx);
}

/// Apply redactions first adds what is typed in the other view, and stops for the user to check the marks.
/// Applied again, text under a mark is removed with the rest instead of coming back with the next Save,
/// and text beside the marks is kept.
#[test]
fn applying_redactions_covers_the_text_typed_in_the_other_view() {
    let ctx = egui::Context::default();
    for (index, expected) in [(Some(1), vec!["A", "C"]), (None, vec!["A", "C"]), (Some(2), vec!["A", "Typed"])] {
        let (mut app, _, other) = three_texts_in_two_views(&ctx);
        mark_b(&mut app, &ctx);
        match index {
            Some(index) => retype(&mut app, other, index, "Typed"),
            None => {
                let style = crate::content_ui::default_style();
                let draft = crate::content_ui::TextDraft::new(0, None, [20.0, 150.0, 180.0, 170.0], "Typed".into(), style);
                app.views[other].session.content.draft = Some(draft);
            }
        }
        let id = app.views[other].id;
        crate::redact_ui::finish_apply(&ctx, &mut app);
        app.settle_panes(&ctx);
        assert_eq!(app.session.get(id).unwrap().redaction_marks(), 1, "nothing is redacted yet");
        assert!(added_texts(&app).iter().any(|t| t == "Typed"), "the typing is on the page");
        crate::redact_ui::finish_apply(&ctx, &mut app);
        app.settle_panes(&ctx);
        assert_eq!(app.session.get(id).unwrap().redaction_marks(), 0);
        // As Save does.
        assert!(app.commit_typing_in(&ctx, id));
        assert_eq!(added_texts(&app), expected);
    }
}

/// How often "SECRET" is found in the document as Save writes it: on its pages, and in the source text
/// its added items keep.
fn secrets_saved(app: &crate::PdfCraftApp, ctx: &egui::Context) -> usize {
    let bytes = app.session.save_bytes(app.views[0].id).unwrap();
    let mut saved = crate::PdfCraftApp::for_unit_tests();
    saved.open_bytes(ctx, "saved.pdf", None, bytes.as_ref().clone()).unwrap();
    let kept = added_texts(&saved).iter().filter(|t| t.contains("SECRET")).count();
    saved.redact_search.text = "SECRET".into();
    saved.redact_search(ctx) + kept
}

/// Words typed in the other view before a marked one push it out from under its mark. Apply redactions
/// says so instead of reporting success, and once the marks cover the word it is not in the file.
#[test]
fn applying_redactions_stops_when_typing_moved_the_text_under_a_mark() {
    let ctx = egui::Context::default();
    let (mut app, first, other) = three_texts_in_two_views(&ctx);
    retype(&mut app, first, 1, "SECRET");
    let id = app.views[first].id;
    assert!(app.commit_typing_in(&ctx, id));
    app.settle_panes(&ctx);
    mark_b_up_to(&mut app, &ctx, 75.0);
    retype(&mut app, other, 1, "Some words SECRET");

    crate::redact_ui::finish_apply(&ctx, &mut app);
    app.settle_panes(&ctx);
    assert_eq!(app.session.get(id).unwrap().redaction_marks(), 1);
    assert_eq!(added_texts(&app), ["A", "Some words SECRET", "C"]);
    let notices = crate::notices::texts(&mut app, &ctx);
    assert!(notices.iter().any(|n| n.contains("Check that the marks cover")), "the user is told: {notices:?}");
    assert!(secrets_saved(&app, &ctx) > 0, "the search finds what is there");

    // The user marks the word where it is now.
    mark_b(&mut app, &ctx);
    crate::redact_ui::finish_apply(&ctx, &mut app);
    app.settle_panes(&ctx);
    assert_eq!(app.session.get(id).unwrap().redaction_marks(), 0);
    assert!(app.commit_typing_in(&ctx, id));
    assert_eq!(secrets_saved(&app, &ctx), 0);
}

/// Typing that can't go in stops Apply redactions, which says so: the marks stay, and so does the text
/// in its box. When the first view's typing did go in, the user is told to check the marks too, since
/// once the refused text is discarded nothing stops the redactions.
#[test]
fn applying_redactions_waits_for_typing_that_was_not_applied() {
    // No font here draws "\u{4e2d}", so a box holding it is refused.
    for (theirs, mine, notice) in
        [(Some("Theirs"), "Mine", "check that the marks cover"), (None, "\u{4e2d}", "something typed could not be added to the document")]
    {
        let ctx = egui::Context::default();
        let (mut app, first, second) = three_texts_in_two_views(&ctx);
        mark_b(&mut app, &ctx);
        if let Some(theirs) = theirs {
            retype(&mut app, first, 1, theirs);
        }
        retype(&mut app, second, 1, mine);
        let id = app.views[second].id;
        crate::redact_ui::finish_apply(&ctx, &mut app);
        assert_eq!(app.session.get(id).unwrap().redaction_marks(), 1);
        assert_eq!(app.views[second].session.content.draft.as_ref().map(|d| d.text.as_str()), Some(mine));
        let notices = crate::notices::texts(&mut app, &ctx);
        assert!(notices.iter().any(|n| n.contains(notice)), "the user is told: {notices:?}");

        app.settle_panes(&ctx);
        app.views[second].session.content.draft = None;
        crate::redact_ui::finish_apply(&ctx, &mut app);
        assert_eq!(app.session.get(id).unwrap().redaction_marks(), 0);
        assert_eq!(added_texts(&app), ["A", "C"]);
    }
}

/// A box refused for a character no font draws still follows its item past what the other view's commit
/// deleted: once corrected and clicked away from, its text goes in its own item, not in the next one.
#[test]
fn a_refused_text_box_follows_its_item_too() {
    let ctx = egui::Context::default();
    let (mut app, first, second) = three_texts_in_two_views(&ctx);
    retype(&mut app, first, 0, "");
    retype(&mut app, second, 1, "\u{4e2d}");
    let id = app.views[first].id;
    // As Save does.
    assert!(!app.commit_typing_in(&ctx, id), "the character can't be drawn");
    assert_eq!(added_texts(&app), ["B", "C"]);
    assert_eq!(app.active, Some(second), "the box is shown");
    app.settle_panes(&ctx);

    let added = app.session.get(id).unwrap().added().to_vec();
    let session = &mut app.views[second].session;
    session.content.draft.as_mut().expect("the box stays open").text = "Typed".into();
    // As a click away from the box does.
    session.pending_edit = session.content.queue_draft(&added);
    assert!(app.process_pending_edits(&ctx));
    assert_eq!(added_texts(&app), ["Typed", "C"]);
}

/// The other view's queued edit deletes the last page while a refused box is open on it: Apply redactions
/// stops, and the text is still in its box.
#[test]
fn applying_redactions_keeps_a_refused_box_whose_page_is_deleted() {
    use pdfcraft_engine::Edit;
    let ctx = egui::Context::default();
    let (mut app, first, second) = three_texts_in_two_views(&ctx);
    mark_b(&mut app, &ctx);
    assert!(app.apply_edit(&ctx, Edit::InsertBlankPage { at: 1, width: 200.0, height: 300.0 }));
    app.settle_panes(&ctx);
    let id = app.views[first].id;
    let style = crate::content_ui::default_style();
    let draft = crate::content_ui::TextDraft::new(1, None, [20.0, 50.0, 180.0, 70.0], "\u{4e2d}".into(), style);
    app.views[second].session.content.draft = Some(draft.on_page_of(app.session.get(id).unwrap()));
    app.views[first].session.pending_edit = Some(Edit::DeletePages { pages: vec![1] });
    crate::redact_ui::finish_apply(&ctx, &mut app);
    app.settle_panes(&ctx);
    let doc = app.session.get(id).unwrap();
    assert_eq!((doc.info.pages.len(), doc.redaction_marks()), (1, 1));
    let draft = app.views[second].session.content.draft.as_ref().expect("the box stays open");
    assert_eq!((draft.page, draft.text.as_str()), (0, "\u{4e2d}"));
}

/// Redo of Apply redactions would leave out text typed in the other view since the Undo: it is refused,
/// and neither the text nor the Redo is lost.
#[test]
fn redactions_are_not_redone_under_text_typed_in_the_other_view() {
    let ctx = egui::Context::default();
    let (mut app, first, other) = three_texts_in_two_views(&ctx);
    mark_b(&mut app, &ctx);
    crate::redact_ui::finish_apply(&ctx, &mut app);
    app.undo(&ctx);
    app.settle_panes(&ctx);
    retype(&mut app, other, 1, "Typed");
    app.redo(&ctx);
    let id = app.views[first].id;
    assert_eq!(app.session.get(id).unwrap().redaction_marks(), 1);
    assert!(app.views[other].session.content.draft.is_some());
    app.views[other].session.content.draft = None;
    app.redo(&ctx);
    assert_eq!(app.session.get(id).unwrap().redaction_marks(), 0);
}
