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

/// A plain Save that has to ask where (a recovered document, a redaction not yet saved to a file)
/// opens the picker in the document's own folder, not where the last Save As went (#9995).
#[test]
fn a_save_that_asks_where_starts_in_the_documents_folder() {
    use craft::dialogs::{Answer, service::FileService, ui::FileChooser};
    use craft::ui::dialog::StackDialog;

    let source = staging_dir("save-asks-folder");
    let output = source.join("output");
    std::fs::create_dir(&output).unwrap();
    let copy = output.join("copy.pdf");
    let fallback = || Answer::Unavailable("show the in-app chooser".into());
    let answers = [
        Answer::Saved { path: copy.clone(), filter: None },
        fallback(),
        fallback(),
        Answer::Saved { path: source.join("again.pdf"), filter: None },
        fallback(),
    ];
    let (files, mut panels) = FileService::scripted(Wake::none(), answers);
    let files = crate::confined_files::ConfinedFiles::new(Arc::new(files));
    let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
    let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
    let ctx = egui::Context::default();
    // A Save As into `output` makes it the folder the next Save As starts in.
    for name in ["first.pdf", "second.pdf"] {
        let bytes = one_page_pdf();
        std::fs::write(source.join(name), &bytes).unwrap();
        app.open_bytes(&ctx, name, Some(source.join(name).to_string_lossy().into_owned()), bytes).unwrap();
    }
    app.active = Some(0);
    app.save_active(&ctx, SaveTarget::As);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);
    assert!(copy.is_file());

    app.active = Some(1);
    let id = app.views[1].id;
    app.recovered_paths.insert(id);
    app.save_active(&ctx, SaveTarget::InPlace);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    let fields = app.dialogs.get::<FileChooser>().unwrap().json_fields().unwrap();
    assert_eq!(fields["folder"].as_str(), source.to_str(), "a recovered document's Save asks in its own folder");

    app.dialogs.cancel::<FileChooser>(&ctx);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);
    app.recovered_paths.remove(&id);
    app.views[1].redactions_applied = 1;
    app.save_active(&ctx, SaveTarget::InPlace);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    let fields = app.dialogs.get::<FileChooser>().unwrap().json_fields().unwrap();
    assert_eq!(fields["folder"].as_str(), source.to_str(), "so does the Save after Apply redactions");

    // Undoing the redaction while that picker is open asks again, still in the document's folder.
    app.dialogs.cancel::<FileChooser>(&ctx);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);
    app.save_active(&ctx, SaveTarget::InPlace);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.views[1].redactions_applied = 0;
    app.save_flow_pass(&ctx);
    assert!(!source.join("again.pdf").exists(), "the name proposed for the redacted content is not written");
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    let fields = app.dialogs.get::<FileChooser>().unwrap().json_fields().unwrap();
    assert_eq!(fields["folder"].as_str(), source.to_str(), "asking again keeps the document's folder");
    std::fs::remove_dir_all(source).unwrap();
}

/// A plain Save asked again after its redactions changed still starts in the document's folder when
/// the Lock signatures question comes up in between, answered without remembering it (#9995).
#[test]
fn a_save_asked_again_through_the_lock_question_keeps_the_documents_folder() {
    use craft::dialogs::{Answer, service::FileService, ui::FileChooser};
    use craft::ui::dialog::StackDialog;

    let source = staging_dir("save-again-lock");
    let output = source.join("output");
    std::fs::create_dir(&output).unwrap();
    let answers = [
        Answer::Saved { path: output.join("copy.pdf"), filter: None },
        Answer::Saved { path: source.join("again.pdf"), filter: None },
        Answer::Unavailable("show the in-app chooser".into()),
    ];
    let (files, mut panels) = FileService::scripted(Wake::none(), answers);
    let files = crate::confined_files::ConfinedFiles::new(Arc::new(files));
    let host = Host::builder(crate::APP_INFO).files(Arc::new(files)).build();
    let mut app = crate::PdfCraftApp::for_unit_tests_on(Arc::new(host));
    let ctx = egui::Context::default();
    for name in ["first.pdf", "second.pdf"] {
        let bytes = one_page_pdf();
        std::fs::write(source.join(name), &bytes).unwrap();
        app.open_bytes(&ctx, name, Some(source.join(name).to_string_lossy().into_owned()), bytes).unwrap();
    }
    // A Save As into `output` makes it the folder the next Save As starts in.
    app.active = Some(0);
    app.save_active(&ctx, SaveTarget::As);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.save_flow_pass(&ctx);

    app.active = Some(1);
    let id = app.views[1].id;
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
    app.views[1].redactions_applied = 1;
    app.save_active(&ctx, SaveTarget::InPlace);
    assert!(app.pending_lock.is_some(), "the save asks about the signature");
    app.answer_lock_signatures(&ctx, false, false);

    // Undoing the redaction while the picker is open asks again, so the signature question does too.
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    app.views[1].redactions_applied = 0;
    app.save_flow_pass(&ctx);
    assert!(app.pending_lock.is_some(), "the save asked again asks about the signature again");
    app.answer_lock_signatures(&ctx, false, false);
    panels.pump_with::<eframe::Frame>(&mut app.dialogs, None);
    let fields = app.dialogs.get::<FileChooser>().unwrap().json_fields().unwrap();
    assert_eq!(fields["folder"].as_str(), source.to_str(), "the answered save keeps the document's folder");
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
    let (service, mut panels) = FileService::scripted(
        Wake::none(),
        [Answer::Saved { path: source.clone(), filter: None }, Answer::Saved { path: chosen.clone(), filter: None }],
    );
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

    let original = std::fs::read(&source).unwrap();
    let guard: crate::agent_scope::Guard = Arc::new(|_, _| Ok(()));
    assert!(!crate::agent_scope::confine(Some(&guard), || app.save_active(&ctx, SaveTarget::As)));
    assert!(app.pending_lock.is_none() && app.prompts.lock_signatures.is_none(), "agents cannot start save questions");
    assert_eq!(std::fs::read(&source).unwrap(), original, "the refused save changes no file");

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
